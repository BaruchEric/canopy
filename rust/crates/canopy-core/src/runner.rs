//! Runs: one headless agent session per job (`src/core/runner.ts`).
//!
//! The runner keeps what every run shares whichever agent does the work:
//! the map of live runs, how many a repo's checkout takes at once (FR-073,
//! `CHECKOUT_RUNS_PER_REPO`, `checkout_refusal`), their names, a chat's
//! turn-taking, stops, pruning, and the git status read that says whether
//! a run changed anything. The wire is a `RunDriver` picked by the run's
//! harness; each run's half of the bookkeeping is a `RunCtx` (`driver.rs`),
//! and every change goes out whole through `on_change`. With a logger, each
//! run keeps its wire on disk (`runlog.rs`).
//!
//! A branch run works in a worktree of its own: the caller makes the branch
//! and the worktree first and hands them in as `BranchStart` (with a
//! `prepare` that runs in the worktree before the agent starts); the runner
//! counts distinct worktrees against `BRANCH_RUNS_PER_REPO` and reads the
//! worktree's state through `branch_state` when the run ends.
//!
//! The API the flow, landing and trigger engines build on:
//! - `Runner::start(StartArgs) -> Result<Run, RunError>` starts a run and
//!   hands back its first state. `StartExtras::flow_owner` (a token from
//!   `flow_owner()`) marks a flow's steps, which pass the checkout cap
//!   together and are never told they share the checkout with their own
//!   flow; `extras.id` picks the id ahead (a coordinator's token is minted
//!   for it), `priority` puts it under the governor (`RunnerOptions::may`).
//! - Watch it end: `RunnerHooks::on_change` hears every change of every run
//!   (a run has ended once `run.status.terminal()`), and
//!   `when_ended(id)` settles once the end is read whole: the status, the
//!   process, the transcript and, for a branch run, the worktree's state.
//!   `when_released(id)` settles once the work the run owns has stopped
//!   touching its folder, without waiting for the end's hooks.
//! - Stop it: `stop(id, by)` (a person's or a sweep's, said on the
//!   timeline), and `stop_and_wait(id)` for a rolled-back branch whose
//!   worktree goes next. `get`, `list`, `active_for`, `busy_for` and
//!   `branch_slots_for` answer what is going.
//!
//! Stage processes run through the configured runner. Their checkout stays
//! busy until the process exits and the stage runner reports it quiet.
//! Coordinator processes use a separate client when supplied. Server-side
//! coordinator wiring is pending. `remember_scope` is the scope check a
//! remembered rule goes through before the server keeps it.

use crate::actions::{
    ActionMode, ActionSpec, branch_prompt, build_prompt, busy_with, checkout_full, sharing_note,
};
use crate::agent::normalize_agent;
use crate::capacity::Heard;
use crate::claudedrive::{ClaudeDriver, ClaudeOptions, cli_args};
use crate::driver::{
    BoxFut, DriveSpec, Proc, RememberHook, RunCtx, RunCtxHooks, RunCtxInit, RunDriver, TrackFn,
    WireTap, answer_misfit,
};
use crate::runlog::{RunLog, RunLogger};
use crate::runname::{clean_name, name_from_words, run_title, unique_name};
use crate::runtools::{McpLaunch, child_refusal};
use crate::runtypes::{
    Env, FlowStepName, NameBy, NewStep, Outcome, Run, RunAgentSettings, RunAnswer, RunBranch,
    RunBranchState, RunEquip, RunFork, RunSide, RunStall, RunStatus, WireDir, WorkspaceScope,
};
use crate::sidequestion::{side_message, side_note, side_refusal};
use crate::stageclient::{QuietHold, StageClient, hold_quiet};
use crate::stagewire::STAGE_AWAY;
use crate::stall::{
    STALL_AFTER, StallStep, WRAP_UP_NOTE, no_wrap_up_note, stall_step, stall_stop_note,
    wrap_up_message,
};
use crate::types::{Repo, RepoStatus, now_ms, status_fingerprint};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use tokio::sync::watch;

/// At most this many distinct branch worktrees active in one repo.
pub const BRANCH_RUNS_PER_REPO: usize = 3;
/// At most this many runs share one repo's checkout (FR-073).
pub const CHECKOUT_RUNS_PER_REPO: usize = 8;
/// finished runs kept for late-joining browsers
pub const KEEP_FINISHED: usize = 60;
/// how long a stage run's end waits for the stage runner to call its seed
/// quiet (kept for the stage runner's port)
pub const QUIET_WAIT: u64 = 5_000;

/// Why a start, a message or a stop was refused, by the TypeScript's error
/// class: the routes read the kind for the status.
#[derive(Debug, Clone, PartialEq)]
pub enum RunError {
    /// `BranchCapError`: the repo has `BRANCH_RUNS_PER_REPO` going
    BranchCap(String),
    /// `ChildRefusedError`: the parent's limits refuse it (a 409)
    ChildRefused(String),
    /// `SteerError`: the run cannot take it as it stands (a 409)
    Steer(String),
    /// `UnknownRunError`: a run this runner does not hold (a 404)
    UnknownRun(String),
    /// `CapacityHeldError`: the governor holds the start (a 409 with until)
    CapacityHeld { message: String, until: Option<f64> },
    /// `StageAwayError` (a 503)
    StageAway(String),
    /// any other `Error` (a 500 where a route lets it through)
    Plain(String),
}

impl RunError {
    pub fn message(&self) -> String {
        match self {
            RunError::BranchCap(m)
            | RunError::ChildRefused(m)
            | RunError::Steer(m)
            | RunError::StageAway(m)
            | RunError::Plain(m) => m.clone(),
            RunError::UnknownRun(id) => format!("unknown run: {id}"),
            RunError::CapacityHeld { message, .. } => message.clone(),
        }
    }
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

/// The capacity governor's answer (FR-036): go, or a hold with its words.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Go,
    Hold { why: String, until: Option<f64> },
}

/// A one-shot flag several tasks can wait on.
#[derive(Clone)]
pub struct Latch(Arc<watch::Sender<bool>>);

impl Latch {
    pub fn new(set: bool) -> Latch {
        Latch(Arc::new(watch::channel(set).0))
    }
    pub fn set(&self) {
        self.0.send_replace(true);
    }
    pub fn is_set(&self) -> bool {
        *self.0.borrow()
    }
    pub async fn wait(&self) {
        let mut rx = self.0.subscribe();
        let _ = rx.wait_for(|v| *v).await;
    }
}

/// Runs in the worktree before the agent starts: the gates' setup line.
/// It is handed a way to add a note; an error fails the run.
pub type PrepareFn =
    Box<dyn FnOnce(Arc<dyn Fn(&str) + Send + Sync>) -> BoxFut<Result<(), String>> + Send>;
/// Runs once the run has ended, before it settles.
pub type CleanupFn = Box<dyn FnOnce() -> BoxFut<()> + Send>;

/// `BranchStart`: what a branch run starts with beyond a plain run's.
#[derive(Default)]
pub struct BranchStart {
    /// the branch and worktree, made before the run starts
    pub branch: Option<RunBranch>,
    /// the first startup note, before the branch's own
    pub start_note: Option<String>,
    pub prepare: Option<PrepareFn>,
    /// a Claude session to resume: a "fix it" run on a sent-back branch
    pub resume: Option<String>,
    pub fork: bool,
    /// the whole first message, in place of the built prompt
    pub message: Option<String>,
}

/// `StartExtras`: what a run the server sets up itself starts with.
#[derive(Default)]
pub struct StartExtras {
    pub who: Option<String>,
    pub dev_task: bool,
    /// a flow's own token (`Runner::flow_owner`)
    pub flow_owner: Option<u64>,
    pub group: Option<String>,
    pub name: Option<String>,
    /// `"interactive" | "normal" | "low"`
    pub priority: Option<String>,
    pub parent: Option<String>,
    pub child: bool,
    pub depth: Option<i64>,
    pub mcp_config: Option<String>,
    pub mcp_server: Option<McpLaunch>,
    pub brief: Option<String>,
    pub canopy: bool,
    pub settings: Option<String>,
    pub servers: Option<Vec<String>>,
    pub equip: Option<RunEquip>,
    pub id: Option<String>,
    pub env: Option<Env>,
    pub cwd: Option<String>,
    pub add_dirs: Option<Vec<String>>,
    pub plugin_dirs: Option<Vec<String>>,
    pub resume: Option<String>,
    pub fork_of: Option<RunFork>,
    pub cleanup: Option<CleanupFn>,
    pub fork: bool,
    pub side_of: Option<RunSide>,
    pub opening: Option<String>,
}

/// `start`'s arguments, the TypeScript's positional ones by name.
pub struct StartArgs {
    pub repo: Repo,
    pub action: String,
    pub spec: ActionSpec,
    pub note: String,
    /// `AgentSettings` as JSON; normalized here
    pub agent: Value,
    pub by: Option<String>,
    pub scope: Option<WorkspaceScope>,
    pub branch: Option<BranchStart>,
    pub extras: StartExtras,
}

impl StartArgs {
    pub fn new(repo: Repo, action: &str, spec: ActionSpec, note: &str, agent: Value) -> StartArgs {
        StartArgs {
            repo,
            action: action.to_string(),
            spec,
            note: note.to_string(),
            agent,
            by: None,
            scope: None,
            branch: None,
            extras: StartExtras::default(),
        }
    }
}

pub type ChangeHook = Arc<dyn Fn(&Run) + Send + Sync>;
pub type HeardFn = Arc<dyn Fn(&Run, &Heard) + Send + Sync>;
pub type StageFn = Arc<dyn Fn(&Repo) -> bool + Send + Sync>;
pub type MayFn = Arc<dyn Fn(&str, &str) -> Decision + Send + Sync>;
pub type WorkflowFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
pub type GoneHook = Arc<dyn Fn(&str) + Send + Sync>;
pub type StatusHook = Arc<dyn Fn(String) -> BoxFut<Option<RepoStatus>> + Send + Sync>;
pub type BranchStateHook = Arc<dyn Fn(Run) -> BoxFut<Result<RunBranchState, String>> + Send + Sync>;

/// `RunnerHooks`.
#[derive(Clone)]
pub struct RunnerHooks {
    pub on_change: ChangeHook,
    pub on_gone: GoneHook,
    /// a run's harness counted the plan's windows on its stream
    pub on_heard: Option<HeardFn>,
    /// a fresh git status for the repo, read when a run ends
    pub status: Option<StatusHook>,
    /// what a branch run's worktree holds once it ends
    pub branch_state: Option<BranchStateHook>,
}

pub type DriverFactory = Arc<dyn Fn(&str) -> Arc<dyn RunDriver> + Send + Sync>;
pub type RememberFactory =
    Arc<dyn Fn(Option<&FlowStepName>, &str) -> Arc<dyn RememberHook> + Send + Sync>;
pub type NamerFn = Arc<dyn Fn(String) -> BoxFut<Option<String>> + Send + Sync>;

/// What `stage_exec` answers for an incubator stage run or check:
/// - `Runner(client)`: run isolated through the stage runner
/// - `Away`: stage runner is unavailable, unfenced, or off (refuse as away)
/// - `Unisolated`: run locally without the stage runner
#[derive(Clone)]
pub enum StageExec {
    Runner(Arc<StageClient>),
    Away,
    Unisolated,
}

pub type StageExecFn = Arc<dyn Fn() -> StageExec + Send + Sync>;
pub type CoordExecFn = Arc<dyn Fn() -> Option<Arc<StageClient>> + Send + Sync>;
pub type AwayReasonFn = Arc<dyn Fn() -> String + Send + Sync>;

/// `RunnerOptions`.
#[derive(Default, Clone)]
pub struct RunnerOptions {
    /// opens each run's transcript; absent, wire lines are not kept
    pub log: Option<Arc<dyn RunLogger>>,
    /// makes the driver for a run's harness
    pub driver: Option<DriverFactory>,
    /// this backend's name, handed to every run as CANOPY_BACKEND
    pub backend: Option<String>,
    /// canopy's version
    pub version: Option<String>,
    /// whether a repo's runs are an incubator stage's
    pub stage: Option<StageFn>,
    /// the stage runner's client for a stage run; absent runs unisolated
    pub stage_exec: Option<StageExecFn>,
    /// why a stage run cannot start when `stage_exec` gives `StageExec::Away`
    pub stage_away: Option<AwayReasonFn>,
    /// the coordinator's runner, a second stage runner; absent or None refuses as away
    pub coord_exec: Option<CoordExecFn>,
    /// why a coordinate run cannot start when `coord_exec` gives None
    pub coord_away: Option<AwayReasonFn>,
    /// resolves once the hooks have heard every change sent so far. An
    /// ended run's log is settled after it: runner.ts's `onChange` runs its
    /// hooks inside the change, so what they write on the run at its end (a
    /// coordinator's cards dropped) is in the run.json the log keeps.
    pub heard: Option<crate::driver::DrainFn>,
    /// how long a stage run's end waits for the runner to call its seed quiet
    pub quiet_wait_ms: Option<u64>,
    /// the remembered rules' say over one run's permissions
    pub remembered: Option<RememberFactory>,
    /// the capacity governor: whether a start at this priority may go
    pub may: Option<MayFn>,
    /// a better name for a run than the one cut from its first message
    pub namer: Option<NamerFn>,
    /// the verb of the workflow going in a repo's checkout, if one is
    pub workflow: Option<WorkflowFn>,
}

/// Why a stage run cannot start through the stage runner, in the words the
/// browser shows: the runner's own list of harnesses is what counts.
fn stage_refusal(client: &StageClient, harness: &str) -> Result<Option<String>, RunError> {
    let Some(have) = client.harnesses_now() else {
        return Err(RunError::StageAway(STAGE_AWAY.into()));
    };
    if have.iter().any(|h| h == harness) {
        Ok(None)
    } else {
        Ok(Some(format!(
            "{harness} is not installed in the stages container"
        )))
    }
}

/// `defaultDriver`: the driver a harness gets when nothing is swapped in;
/// codex and Antigravity hear canopy's version "0" in their handshake.
pub fn default_driver(harness: &str) -> Arc<dyn RunDriver> {
    default_driver_at(harness, "0")
}

/// `defaultDriver(harness, version)`: codex and Antigravity hear `version`
/// in their handshake.
pub fn default_driver_at(harness: &str, version: &str) -> Arc<dyn RunDriver> {
    default_driver_with(harness, version, None)
}

/// `default_driver_at`, with each harness's driver waiting on `drained`
/// after each line it reads (the `drained` of `ClaudeOptions`,
/// `CodexOptions` and `AntigravityOptions`): the server's hooks hear what
/// a line changed before the next is read.
pub fn default_driver_with(
    harness: &str,
    version: &str,
    drained: Option<crate::driver::DrainFn>,
) -> Arc<dyn RunDriver> {
    let client = Some(crate::codexrun::ClientInfo::canopy(version));
    match harness {
        "antigravity" => Arc::new(crate::antigravity::AntigravityDriver::new(
            crate::antigravity::AntigravityOptions {
                client,
                drained,
                ..Default::default()
            },
        )),
        "codex" => Arc::new(crate::codexrun::CodexDriver::new(
            crate::codexrun::CodexOptions {
                client,
                drained,
                ..Default::default()
            },
        )),
        _ => Arc::new(ClaudeDriver::new(ClaudeOptions {
            drained,
            ..Default::default()
        })),
    }
}

/// `startArgv`: the command line each driver builds from these settings.
pub fn start_argv(harness: &str, spec: &DriveSpec, agent: &Value, stage: bool) -> Vec<String> {
    match harness {
        "antigravity" => {
            let yolo = agent.get("yolo").and_then(Value::as_bool) == Some(true);
            let mut out = vec!["agy".to_string()];
            out.extend(crate::antigravity::antigravity_args(spec, yolo));
            out
        }
        "claude" => {
            let mut out = vec!["claude".to_string()];
            out.extend(cli_args(spec, agent, stage));
            out
        }
        _ => {
            let extra = agent.get("extra").and_then(Value::as_str).unwrap_or("");
            let mut out = vec!["codex".to_string()];
            out.extend(crate::codexrun::app_server_args(
                extra,
                spec.mcp_server.as_ref(),
            ));
            out
        }
    }
}

/// `runEnv`: what every run's process gets on top of canopy's own env.
pub fn run_env(id: &str, repo_id: &str, backend: Option<&str>, extra: Option<&Env>) -> Env {
    let mut env: Env = vec![
        ("CANOPY_RUN".into(), id.into()),
        ("CANOPY_REPO".into(), repo_id.into()),
    ];
    if let Some(b) = backend.filter(|b| !b.is_empty()) {
        env.push(("CANOPY_BACKEND".into(), b.into()));
    }
    if let Some(extra) = extra {
        env = crate::runtypes::env_over(&env, extra);
    }
    env
}

fn is_coordinate(action: &str) -> bool {
    action == "coordinate"
}

/// A run's id: eight hex digits, as `crypto.randomUUID().slice(0, 8)`.
pub fn mint_run_id() -> String {
    let n: u32 = rand::random();
    format!("{n:08x}")
}

enum ProcState {
    Idle,
    Running(Latch),
    Exited,
}

struct LiveState {
    started: bool,
    branch: Option<BranchStart>,
    preparing: bool,
    preparation: Latch,
    cleanup: Option<CleanupFn>,
    /// each of a stage run's processes, settled once it has exited and its
    /// seed is quiet or `quiet_wait_ms` is up
    drains: Vec<Latch>,
    /// each of a stage run's processes, settled once `hold_quiet` has released
    releases: Vec<Latch>,
}

struct Live {
    ctx: Arc<RunCtx>,
    log: Option<Arc<RunLog>>,
    flow_owner: Option<u64>,
    driver: Arc<dyn RunDriver>,
    repo: Repo,
    spec: ActionSpec,
    scope: Option<WorkspaceScope>,
    before: String,
    stage: bool,
    st: Mutex<LiveState>,
    process: Arc<Mutex<ProcState>>,
    ended: Latch,
}

impl Live {
    fn st(&self) -> MutexGuard<'_, LiveState> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn id(&self) -> String {
        self.ctx.lock().run.id.clone()
    }
    /// the repos whose checkouts a run works in
    fn checkouts(&self) -> Vec<String> {
        let mut ids = vec![self.repo.id.clone()];
        if let Some(o) = self.scope.as_ref().and_then(|s| s.other_ids.as_ref()) {
            ids.extend(o.iter().cloned());
        }
        ids
    }
    fn running(&self) -> bool {
        matches!(
            *self.process.lock().unwrap_or_else(|e| e.into_inner()),
            ProcState::Running(_)
        )
    }
}

struct Inner {
    hooks: RunnerHooks,
    opts: RunnerOptions,
    live: Mutex<Vec<Arc<Live>>>,
    logged: Mutex<HashMap<String, Arc<Live>>>,
    owned: Mutex<HashMap<String, Arc<Live>>>,
    /// repo path -> how many stage processes are alive there
    procs: Mutex<HashMap<String, usize>>,
    /// coordinator folder -> how many of its processes are alive there
    coord_procs: Mutex<HashMap<String, usize>>,
    /// every seed a stage run left still busy, let go of on `stop_all`
    holds: Mutex<Vec<(u64, QuietHold)>>,
    next_hold: AtomicU64,
    /// held from a start's checks to its run being in the map
    starting: Mutex<()>,
    owners: AtomicU64,
}

/// `Runner`.
#[derive(Clone)]
pub struct Runner {
    me: Arc<Inner>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Runner {
    pub fn new(hooks: RunnerHooks, opts: RunnerOptions) -> Runner {
        Runner {
            me: Arc::new(Inner {
                hooks,
                opts,
                live: Mutex::new(vec![]),
                logged: Mutex::new(HashMap::new()),
                owned: Mutex::new(HashMap::new()),
                procs: Mutex::new(HashMap::new()),
                coord_procs: Mutex::new(HashMap::new()),
                holds: Mutex::new(vec![]),
                next_hold: AtomicU64::new(1),
                starting: Mutex::new(()),
                owners: AtomicU64::new(0),
            }),
        }
    }

    /// A new flow's token, for `StartExtras::flow_owner`.
    pub fn flow_owner(&self) -> u64 {
        self.me.owners.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn lives(&self) -> Vec<Arc<Live>> {
        lock(&self.me.live).clone()
    }

    fn live(&self, id: &str) -> Option<Arc<Live>> {
        self.lives().into_iter().find(|l| l.id() == id)
    }

    fn stage_of(&self, repo: &Repo) -> bool {
        self.me.opts.stage.as_ref().is_some_and(|f| f(repo))
    }

    /// `list`: every run held, as it is now.
    pub fn list(&self) -> Vec<Run> {
        self.lives().iter().map(|l| l.ctx.run()).collect()
    }

    /// `get`.
    pub fn get(&self, id: &str) -> Option<Run> {
        self.live(id).map(|l| l.ctx.run())
    }

    /// The run's ctx, for a caller that drives one directly (tests).
    pub fn ctx(&self, id: &str) -> Option<Arc<RunCtx>> {
        self.live(id).map(|l| l.ctx.clone())
    }

    /// The runs at work in the repo's checkout, oldest first.
    fn checkout_lives(&self, repo_id: &str) -> Vec<Arc<Live>> {
        self.lives()
            .into_iter()
            .filter(|l| {
                if !l.checkouts().iter().any(|c| c == repo_id) {
                    return false;
                }
                let st = l.ctx.lock();
                st.run.branch.is_none()
                    && !is_coordinate(&st.run.action)
                    && !st.ending
                    && st.run.active()
            })
            .collect()
    }

    /// `activeFor`: the run going in the repo's checkout.
    pub fn active_for(&self, repo_id: &str) -> Option<Run> {
        self.checkout_lives(repo_id).first().map(|l| l.ctx.run())
    }

    /// `activeRunsFor`: every run going in the repo's checkout.
    pub fn active_runs_for(&self, repo_id: &str) -> Vec<Run> {
        self.checkout_lives(repo_id)
            .iter()
            .map(|l| l.ctx.run())
            .collect()
    }

    /// `busyFor`: the run at work in the checkout, never a chat between turns.
    pub fn busy_for(&self, repo_id: &str) -> Option<Run> {
        self.active_runs_for(repo_id)
            .into_iter()
            .find(|r| r.status != RunStatus::Idle)
    }

    /// `checkoutRefusal`: why another run cannot start in the repo's
    /// checkout now, or None.
    pub fn checkout_refusal(&self, repo: &Repo, flow_owner: Option<u64>) -> Option<String> {
        let others: Vec<Arc<Live>> = self
            .checkout_lives(&repo.id)
            .into_iter()
            .filter(|l| flow_owner.is_none() || l.flow_owner != flow_owner)
            .collect();
        let first = others.first()?;
        if self.stage_of(repo) {
            return Some(busy_with(&repo.name, &first.ctx.lock().run.verb));
        }
        if flow_owner.is_some() {
            return None;
        }
        (others.len() >= CHECKOUT_RUNS_PER_REPO)
            .then(|| checkout_full(&repo.name, CHECKOUT_RUNS_PER_REPO))
    }

    /// `coordinatorFor`: the coordinator going at the repo.
    pub fn coordinator_for(&self, repo_id: &str) -> Option<Run> {
        self.lives()
            .iter()
            .map(|l| l.ctx.run())
            .find(|r| r.repo_id == repo_id && is_coordinate(&r.action) && r.active())
    }

    /// `branchRunsFor`: the branch runs going in the repo.
    pub fn branch_runs_for(&self, repo_id: &str) -> Vec<Run> {
        self.list()
            .into_iter()
            .filter(|r| r.repo_id == repo_id && r.branch.is_some() && r.active())
            .collect()
    }

    /// `branchSlotsFor`: active worktrees, each counted once.
    pub fn branch_slots_for(&self, repo_id: &str) -> usize {
        let mut origins: Vec<String> = self
            .branch_runs_for(repo_id)
            .into_iter()
            .filter_map(|r| r.branch.map(|b| b.origin))
            .collect();
        origins.sort();
        origins.dedup();
        origins.len()
    }

    /// `liveIn`: whether a stage run's process (or a coordinator's, by its
    /// folder) is alive at `path`.
    pub fn live_in(&self, path: &str) -> bool {
        lock(&self.me.procs).get(path).copied().unwrap_or(0) > 0
            || lock(&self.me.coord_procs).get(path).copied().unwrap_or(0) > 0
    }

    /// `liveAny`: a stage run that is active, or a stage process `live_in` some seed.
    pub fn live_any(&self) -> bool {
        if !lock(&self.me.procs).is_empty() {
            return true;
        }
        self.lives()
            .iter()
            .any(|l| l.stage && l.ctx.lock().run.active())
    }

    /// `sidesIn`: how many side questions still go in `dir`.
    pub fn sides_in(&self, dir: &str) -> usize {
        self.lives()
            .iter()
            .filter(|l| {
                let st = l.ctx.lock();
                st.run.side_of.is_some() && l.ctx.cwd == dir && !st.ending && st.run.active()
            })
            .count()
    }

    /// `stageAliveIn`: a stage run active on the repo at `path`, or a stage
    /// process `live_in` it.
    pub fn stage_alive_in(&self, path: &str) -> bool {
        if self.live_in(path) {
            return true;
        }
        self.lives()
            .iter()
            .any(|l| l.repo.path == path && l.stage && l.ctx.lock().run.active())
    }

    /// `whenQuiet`: settles once every stage process started in the repo at
    /// `path` has exited and the seed is quiet, or after `max_ms`.
    pub async fn when_quiet(&self, path: &str, max_ms: Option<u64>) {
        let drains: Vec<Latch> = self
            .lives()
            .into_iter()
            .filter(|l| l.repo.path == path)
            .flat_map(|l| l.st().drains.clone())
            .collect();
        if drains.is_empty() {
            return;
        }
        let limit = std::time::Duration::from_millis(max_ms.unwrap_or(2 * QUIET_WAIT));
        let _ = tokio::time::timeout(limit, async move {
            for d in drains {
                d.wait().await;
            }
        })
        .await;
    }

    /// `childRefusal`: why run `parent` may not start a child now.
    pub fn child_refusal(&self, parent: Option<&str>) -> Option<String> {
        let live = self
            .list()
            .iter()
            .filter(|r| r.parent.as_deref() == parent && r.active())
            .count();
        let p = parent.and_then(|id| self.get(id));
        child_refusal(p.as_ref(), live)
    }

    /// `start`: starts a run on the harness the settings name. A chat may
    /// start with nothing to say: it opens idle, with no process.
    pub fn start(&self, a: StartArgs) -> Result<Run, RunError> {
        let StartArgs {
            repo,
            action,
            spec,
            note,
            agent,
            by,
            scope,
            branch,
            mut extras,
        } = a;
        let settings = normalize_agent(&agent);
        let harness = settings
            .get("harness")
            .and_then(Value::as_str)
            .unwrap_or("claude")
            .to_string();
        let text = |k: &str| {
            settings
                .get(k)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let coordinate = is_coordinate(&action);
        let held = lock(&self.me.starting);
        if let Some(id) = &extras.id
            && self.live(id).is_some()
        {
            return Err(RunError::Plain(format!("a run {id} exists already")));
        }
        if extras.child
            && let Some(refused) = self.child_refusal(extras.parent.as_deref())
        {
            return Err(RunError::ChildRefused(refused));
        }
        let branch_run = branch.as_ref().and_then(|b| b.branch.clone());
        if coordinate {
            if scope.is_some() || branch_run.is_some() {
                return Err(RunError::Plain(
                    "a coordinator starts at a repo, not on a workspace or a branch".into(),
                ));
            }
            if !crate::coordinator::is_goal_anchor(&repo.id)
                && self.coordinator_for(&repo.id).is_some()
            {
                return Err(RunError::Plain(format!(
                    "{} already has a coordinator going",
                    repo.name
                )));
            }
        } else if let Some(b) = &branch_run {
            if scope.is_some() {
                return Err(RunError::Plain(
                    "a workspace run works in its folders, not on a branch".into(),
                ));
            }
            let sibling = extras.flow_owner.is_some()
                && self.lives().iter().any(|l| {
                    let r = l.ctx.lock();
                    l.flow_owner == extras.flow_owner
                        && l.repo.id == repo.id
                        && r.run.branch.as_ref().map(|x| &x.origin) == Some(&b.origin)
                        && r.run.active()
                });
            if !sibling && self.branch_slots_for(&repo.id) >= BRANCH_RUNS_PER_REPO {
                return Err(RunError::BranchCap(format!(
                    "{} has {BRANCH_RUNS_PER_REPO} branch runs going; wait for one to end",
                    repo.name
                )));
            }
        } else if let Some(refused) = self.checkout_refusal(&repo, extras.flow_owner) {
            return Err(RunError::Plain(refused));
        }
        let branch_message = branch.as_ref().and_then(|b| b.message.clone());
        if spec.note_required
            && crate::pathx::js_trim(&note).is_empty()
            && branch_message.is_none()
            && spec.message.is_none()
        {
            return Err(RunError::Plain(
                "write what the agent should do first".into(),
            ));
        }
        if let (Some(p), Some(may)) = (&extras.priority, &self.me.opts.may)
            && p != "interactive"
            && let Decision::Hold { why, until } = may(&harness, p)
        {
            return Err(RunError::CapacityHeld {
                message: why,
                until,
            });
        }
        let stage = self.stage_of(&repo);
        if stage && harness == "antigravity" {
            return Err(RunError::Plain(
                "Antigravity is not supported in the incubator stage runner".into(),
            ));
        }
        if branch_run.is_some() && stage {
            return Err(RunError::Plain(
                "an incubator stage works in its seed, not on a branch".into(),
            ));
        }
        let cwd = extras.cwd.clone().unwrap_or_else(|| match &branch_run {
            Some(b) => b.dir.clone(),
            None => repo.path.clone(),
        });
        // a coordinator runs through its own runner, never the stages'
        let client: Option<Arc<StageClient>> = if coordinate {
            match self.me.opts.coord_exec.as_ref().and_then(|f| f()) {
                Some(c) => Some(c),
                None => {
                    let why = self
                        .me
                        .opts
                        .coord_away
                        .as_ref()
                        .map_or_else(|| STAGE_AWAY.to_string(), |f| f());
                    return Err(RunError::StageAway(why));
                }
            }
        } else if stage {
            match self
                .me
                .opts
                .stage_exec
                .as_ref()
                .map_or(StageExec::Unisolated, |f| f())
            {
                StageExec::Runner(c) => Some(c),
                StageExec::Away => {
                    let why = self
                        .me
                        .opts
                        .stage_away
                        .as_ref()
                        .map_or_else(|| STAGE_AWAY.to_string(), |f| f());
                    return Err(RunError::StageAway(why));
                }
                StageExec::Unisolated => None,
            }
        } else {
            None
        };
        let driver = match &self.me.opts.driver {
            Some(make) => make(&harness),
            None => default_driver_at(&harness, self.me.opts.version.as_deref().unwrap_or("0")),
        };
        let missing = match &client {
            Some(c) => stage_refusal(c, &harness)?,
            None => driver.check(),
        };
        if let Some(missing) = missing {
            return Err(RunError::Plain(missing));
        }
        let chat = spec.mode == ActionMode::Chat;
        let note_t = crate::pathx::js_trim(&note).to_string();
        let mut run = Run {
            id: extras.id.clone().unwrap_or_else(mint_run_id),
            repo_id: repo.id.clone(),
            action: action.clone(),
            verb: spec.verb.clone(),
            progress: spec.progress.clone(),
            expects_change: spec.expects_change,
            chat,
            harness: harness.clone(),
            agent_settings: Some(RunAgentSettings {
                harness: harness.clone(),
                model: text("model"),
                effort: text("effort"),
                provider: settings
                    .get("provider")
                    .and_then(Value::as_str)
                    .map(String::from),
            }),
            note: if chat { String::new() } else { note_t.clone() },
            status: if chat && note_t.is_empty() {
                RunStatus::Idle
            } else {
                RunStatus::Working
            },
            started_at: now_ms(),
            steps: vec![],
            prompt: None,
            by: by.clone(),
            who: extras.who.clone(),
            parent: extras.parent.clone(),
            depth: None,
            canopy_tools: extras.canopy,
            add_dirs: extras.add_dirs.clone().filter(|d| !d.is_empty()),
            equip: extras.equip.clone(),
            unattended: spec.unattended.is_some(),
            group: None,
            priority: extras.priority.clone(),
            fork_of: extras.fork_of.clone(),
            side_of: extras.side_of.clone(),
            name: None,
            name_by: None,
            workspace: None,
            also_in: None,
            flow_step: None,
            branch: None,
            session: None,
            proposal: None,
            proposal_state: None,
            todos: None,
            result: None,
            error: None,
            ended_at: None,
            limited: None,
            outcome: None,
            stall: None,
            away: None,
            away_why: None,
            kept: false,
            held: false,
            tasks: None,
            next_card: None,
        };
        let depth = if extras.child {
            extras
                .parent
                .as_deref()
                .and_then(|p| self.get(p))
                .and_then(|p| p.depth)
                .unwrap_or(0)
                + 1
        } else {
            extras.depth.unwrap_or(0)
        };
        if depth > 0 {
            run.depth = Some(depth);
        }
        let group = extras
            .group
            .clone()
            .or_else(|| branch_run.as_ref().and_then(|b| b.group.clone()));
        run.group = group.clone();
        let named = !coordinate && !stage && spec.flow_step.is_none();
        let given = if named {
            extras.name.as_deref().map(clean_name).unwrap_or_default()
        } else {
            String::new()
        };
        let mut namer_text: Option<String> = None;
        if !given.is_empty() {
            run.name = Some(given);
            run.name_by = Some(NameBy::Hand);
        } else if named {
            let model = spec.unattended.is_none()
                && extras.group.is_none()
                && extras.parent.is_none()
                && extras.priority.as_deref() != Some("low");
            namer_text = self.name_words(&mut run, &note, model);
        }
        if let Some(s) = &scope {
            run.workspace = Some(s.workspace.clone());
            if let Some(o) = s.other_ids.as_ref().filter(|o| !o.is_empty()) {
                run.also_in = Some(o.clone());
            }
        }
        run.flow_step = spec.flow_step.clone();
        if let Some(b) = &branch_run {
            let mut b = b.clone();
            b.state = RunBranchState::Working;
            if group.is_some() {
                b.group = group.clone();
            }
            run.branch = Some(b);
        }
        let remember = if stage || coordinate {
            None
        } else {
            self.me
                .opts
                .remembered
                .as_ref()
                .map(|f| f(run.flow_step.as_ref(), &cwd))
        };
        let resume = branch
            .as_ref()
            .and_then(|b| b.resume.clone())
            .or_else(|| extras.resume.clone());
        let mut add_dirs: Vec<String> =
            scope.as_ref().map(|s| s.others.clone()).unwrap_or_default();
        add_dirs.extend(extras.add_dirs.clone().unwrap_or_default());
        let drive_spec = DriveSpec {
            allowed_tools: spec.allowed_tools.clone(),
            max_turns: spec.max_turns,
            add_dirs: (!add_dirs.is_empty()).then_some(add_dirs),
            plugin_dirs: extras.plugin_dirs.clone().filter(|d| !d.is_empty()),
            unattended: spec.unattended.clone(),
            permission_mode: spec.permission_mode.clone(),
            fork: resume.is_some() && (branch.as_ref().is_some_and(|b| b.fork) || extras.fork),
            // the spec's own resume rides along as `{ ...spec }` carries it
            resume: resume.or_else(|| spec.resume.clone()),
            mcp_config: extras.mcp_config.clone(),
            canopy: extras.mcp_config.is_some() && extras.canopy,
            mcp_server: extras.mcp_server.clone(),
            settings: extras.settings.clone(),
            servers: extras.servers.clone().filter(|s| !s.is_empty()),
        };
        let env = run_env(
            &run.id,
            &run.repo_id,
            self.me.opts.backend.as_deref(),
            extras.env.as_ref(),
        );
        // a transcript's failure, said on the timeline once the ctx exists
        let ctx_cell: Arc<OnceLock<Weak<RunCtx>>> = Arc::new(OnceLock::new());
        let log_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let on_error: crate::runlog::OnError = {
            let (cell, err) = (ctx_cell.clone(), log_error.clone());
            Arc::new(move |why: String| {
                let mut e = lock(&err);
                if e.is_some() {
                    return;
                }
                let text = format!("transcript stopped: {why}");
                *e = Some(text.clone());
                drop(e);
                if let Some(ctx) = cell.get().and_then(Weak::upgrade) {
                    ctx.note(&text);
                }
            })
        };
        let log = self.me.opts.log.as_ref().and_then(|logger| {
            logger.open(
                &run,
                &start_argv(&harness, &drive_spec, &settings, stage),
                &env,
                on_error.clone(),
            )
        });
        let process = Arc::new(Mutex::new(ProcState::Idle));
        let live_cell: Arc<OnceLock<Weak<Live>>> = Arc::new(OnceLock::new());
        let hooks = self.ctx_hooks(&process, &live_cell);
        let wire: Option<WireTap> = log
            .clone()
            .map(|l| -> WireTap { Arc::new(move |dir: WireDir, line: &str| l.wire(dir, line)) });
        let track: Option<TrackFn> = if stage {
            Some(self.make_track(live_cell.clone(), repo.path.clone(), client.clone(), false))
        } else if coordinate && client.is_some() {
            Some(self.make_track(live_cell.clone(), cwd.clone(), client.clone(), true))
        } else {
            None
        };
        let ctx = RunCtx::new(
            run,
            RunCtxInit {
                wire,
                cwd,
                agent: settings,
                spec: drive_spec,
                env,
                pass: extras.env.clone(),
                stage,
                spawn: client.as_ref().map(|c| c.spawn_fn()),
                track,
                label: driver.label().to_string(),
                remember,
            },
            hooks,
        );
        let _ = ctx_cell.set(Arc::downgrade(&ctx));
        let mut live_spec = spec.clone();
        if extras.brief.is_some() {
            live_spec.brief = extras.brief.clone();
        }
        let before = status_fingerprint(repo.status.as_ref());
        let start_note = branch.as_ref().and_then(|b| b.start_note.clone());
        let live = Arc::new(Live {
            ctx: ctx.clone(),
            log: log.clone(),
            flow_owner: extras.flow_owner,
            driver,
            repo: repo.clone(),
            spec: live_spec,
            scope: scope.clone(),
            before,
            stage,
            st: Mutex::new(LiveState {
                started: false,
                branch,
                preparing: false,
                preparation: Latch::new(true),
                cleanup: extras.cleanup.take(),
                drains: vec![],
                releases: vec![],
            }),
            process,
            ended: Latch::new(false),
        });
        let _ = live_cell.set(Arc::downgrade(&live));
        let id = ctx.lock().run.id.clone();
        lock(&self.me.live).push(live.clone());
        lock(&self.me.owned).insert(id.clone(), live.clone());
        if log.is_some() {
            lock(&self.me.logged).insert(id.clone(), live.clone());
        }
        drop(held);
        if let Some(n) = start_note {
            ctx.step(NewStep::note(n));
        }
        if let Some(e) = lock(&log_error).clone() {
            ctx.note(&e);
        }
        self.prune();
        if let Some(s) = scope.as_ref().filter(|s| !s.skipped.is_empty()) {
            ctx.step(NewStep::note(format!(
                "left out of this run: {}",
                s.skipped.join("; ")
            )));
        }
        if let Some(b) = &branch_run {
            ctx.step(NewStep::note(format!("on branch {} in {}", b.name, b.dir)));
        }
        if let Some(side) = &extras.side_of {
            ctx.step(NewStep::note(side_note(&side.title)));
        }
        let status = ctx.status();
        if status != RunStatus::Idle && extras.side_of.is_none() {
            self.note_beside(&live);
        }
        if let Some(t) = namer_text {
            self.ask_namer(&live, t);
        }
        if chat {
            if !note_t.is_empty() {
                ctx.step(NewStep::user(note_t.clone()));
            }
            let run = ctx.run();
            (self.me.hooks.on_change)(&run);
            if !note_t.is_empty() {
                let first = extras
                    .opening
                    .clone()
                    .unwrap_or_else(|| self.first_message(&live, &note));
                self.begin(&live, first);
            }
            return Ok(ctx.run());
        }
        let run = ctx.run();
        (self.me.hooks.on_change)(&run);
        let first = branch_message
            .or_else(|| spec.message.clone())
            .unwrap_or_else(|| self.first_message(&live, &run.note));
        self.begin(&live, first);
        Ok(ctx.run())
    }

    /// The ctx's hooks for one run: its changes go out, its end is read in
    /// a task of its own, its process's exit is marked.
    fn ctx_hooks(
        &self,
        process: &Arc<Mutex<ProcState>>,
        live_cell: &Arc<OnceLock<Weak<Live>>>,
    ) -> RunCtxHooks {
        let on_change = self.me.hooks.on_change.clone();
        let on_heard = self.me.hooks.on_heard.clone();
        let proc_state = process.clone();
        let me = Arc::downgrade(&self.me);
        let cell = live_cell.clone();
        RunCtxHooks {
            emit: Some(Arc::new(move |r: &Run| on_change(r))),
            heard: on_heard.map(|h| -> crate::driver::HeardHook {
                Arc::new(move |r: &Run, x: &Heard| h(r, x))
            }),
            ended: Some(Arc::new(move |_r: &Run| {
                let (Some(inner), Some(live)) = (me.upgrade(), cell.get().and_then(Weak::upgrade))
                else {
                    return;
                };
                let runner = Runner { me: inner };
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    rt.spawn(async move {
                        let (a, b) = (runner.clone(), live.clone());
                        tokio::join!(a.finish(&b), runner.release(&live));
                        let id = live.id();
                        lock(&runner.me.logged).remove(&id);
                        lock(&runner.me.owned).remove(&id);
                        live.ended.set();
                    });
                }
            })),
            exited: Some(Arc::new(move |_r: &Run| {
                let mut p = proc_state.lock().unwrap_or_else(|e| e.into_inner());
                if let ProcState::Running(latch) = std::mem::replace(&mut *p, ProcState::Exited) {
                    latch.set();
                }
            })),
        }
    }

    /// The workflows going in the checkouts `live` works in, by verb.
    fn workflows_beside(&self, live: &Live) -> Vec<String> {
        if live.flow_owner.is_some() {
            return vec![];
        }
        let Some(ask) = &self.me.opts.workflow else {
            return vec![];
        };
        let mut out: Vec<String> = vec![];
        for id in live.checkouts() {
            if let Some(v) = ask(&id)
                && !out.contains(&v)
            {
                out.push(v);
            }
        }
        out
    }

    /// The other runs going in the checkouts `live` works in, each once.
    fn runs_beside(&self, live: &Live) -> Vec<Run> {
        let me = live.id();
        let mut out: Vec<Run> = vec![];
        for id in live.checkouts() {
            for r in self.active_runs_for(&id) {
                if r.id != me && !out.iter().any(|o| o.id == r.id) {
                    out.push(r);
                }
            }
        }
        out
    }

    /// `noteBeside`: says what a run shares its checkout with.
    fn note_beside(&self, live: &Live) {
        {
            let st = live.ctx.lock();
            if st.run.branch.is_some() || is_coordinate(&st.run.action) {
                return;
            }
        }
        let flows = self.workflows_beside(live);
        let beside: Vec<String> = self
            .runs_beside(live)
            .iter()
            .filter(|r| !(!flows.is_empty() && r.flow_step.is_some()))
            .map(run_title)
            .collect();
        let place = live
            .scope
            .as_ref()
            .and_then(|s| s.other_ids.as_ref())
            .filter(|o| !o.is_empty())
            .map(|_| "its folders");
        if let Some(text) = sharing_note(&flows, &beside, place) {
            live.ctx.step(NewStep::note(text));
        }
    }

    /// `firstMessage`: the prompt a run's first message is wrapped in.
    fn first_message(&self, live: &Live, note: &str) -> String {
        // a CLI reads a command only as a message's first character, so a
        // chat opened on one sends it as typed, the framing beside it
        if live.ctx.chat()
            && !live.stage
            && !is_coordinate(&live.ctx.run().action)
            && crate::attach::is_command(note)
            && live.driver.frame(self.framed(live, ""))
        {
            return crate::pathx::js_trim(note).to_string();
        }
        self.framed(live, note)
    }

    /// The first message in canopy's framing: where the agent is, the rules
    /// it works by, and the user's words.
    fn framed(&self, live: &Live, note: &str) -> String {
        let branch = live.ctx.lock().run.branch.clone();
        if let Some(b) = branch {
            return branch_prompt(&live.repo, &live.spec, note, &b);
        }
        let shared = !self.workflows_beside(live).is_empty() || !self.runs_beside(live).is_empty();
        build_prompt(
            &live.repo,
            &live.spec,
            note,
            live.scope.as_ref(),
            live.stage,
            shared,
        )
    }

    /// `namesOn`: the names of the runs going on a repo, less `except`'s.
    fn names_on(&self, repo_id: &str, except: &str) -> Vec<String> {
        self.list()
            .into_iter()
            .filter(|r| r.repo_id == repo_id && r.id != except && r.active())
            .filter_map(|r| r.name)
            .collect()
    }

    /// The words' name for a run, and the text a namer should be asked
    /// about once the run is held (`nameFrom`'s two halves).
    fn name_words(&self, run: &mut Run, text: &str, model: bool) -> Option<String> {
        // a file's path is no name for a run
        let text = crate::attach::words_of(text);
        let words = name_from_words(&text);
        if words.is_empty() {
            return None;
        }
        run.name = Some(unique_name(&words, &self.names_on(&run.repo_id, &run.id)));
        run.name_by = Some(NameBy::Words);
        self.me.opts.namer.as_ref()?;
        if !model {
            return None;
        }
        if let Some(may) = &self.me.opts.may
            && may("claude", "low") != Decision::Go
        {
            return None;
        }
        Some(text)
    }

    /// Asks the namer, and takes its name while the run is going and nobody
    /// has renamed it.
    fn ask_namer(&self, live: &Arc<Live>, text: String) {
        let Some(namer) = self.me.opts.namer.clone() else {
            return;
        };
        let runner = self.clone();
        let live = live.clone();
        tokio::spawn(async move {
            let Some(name) = namer(text).await else {
                return;
            };
            let id = live.id();
            let held = runner.live(&id).is_some_and(|l| Arc::ptr_eq(&l, &live));
            let repo_id = live.repo.id.clone();
            let taken = runner.names_on(&repo_id, &id);
            let mut st = live.ctx.lock();
            if st.run.name_by != Some(NameBy::Words) || !st.run.active() || !held {
                return;
            }
            st.run.name = Some(unique_name(&name, &taken));
            st.run.name_by = Some(NameBy::Model);
            let run = st.run.clone();
            drop(st);
            (runner.me.hooks.on_change)(&run);
        });
    }

    /// `rename`: a person's name for a run that is still going.
    pub fn rename(&self, id: &str, name: &str) -> Result<Run, RunError> {
        let live = self
            .live(id)
            .ok_or_else(|| RunError::UnknownRun(id.to_string()))?;
        let mut st = live.ctx.lock();
        if !st.run.active() {
            return Err(RunError::Steer("the run has ended".into()));
        }
        let clean = clean_name(name);
        if clean.is_empty() {
            return Err(RunError::Steer("write a name first".into()));
        }
        st.run.name = Some(clean);
        st.run.name_by = Some(NameBy::Hand);
        let run = st.run.clone();
        drop(st);
        (self.me.hooks.on_change)(&run);
        Ok(run)
    }

    /// A coordinator's cards set on its run, as the TypeScript hub sets
    /// `coord.tasks` (and `coord.nextCard`, when given) on the runner's own
    /// object: the run as it is now, and no hook, since the hub sends the
    /// frame itself. None for a run the runner no longer holds.
    pub fn set_cards(&self, id: &str, tasks: Vec<Value>, next_card: Option<i64>) -> Option<Run> {
        let live = self.live(id)?;
        let mut st = live.ctx.lock();
        st.run.tasks = Some(tasks);
        if next_card.is_some() {
            st.run.next_card = next_card;
        }
        Some(st.run.clone())
    }

    /// A coordinator's hold set or lifted on its run (`coord.held`), the
    /// same way.
    pub fn set_held(&self, id: &str, held: bool) -> Option<Run> {
        let live = self.live(id)?;
        let mut st = live.ctx.lock();
        st.run.held = held;
        Some(st.run.clone())
    }

    /// `side`: a side question beside a live run, a chat forked from its
    /// session in the folder it works in.
    pub fn side(
        &self,
        id: &str,
        text: &str,
        agent: Value,
        by: Option<String>,
    ) -> Result<Run, RunError> {
        let live = self
            .live(id)
            .ok_or_else(|| RunError::UnknownRun(id.to_string()))?;
        let parent = live.ctx.run();
        let question = crate::pathx::js_trim(text).to_string();
        if question.is_empty() {
            return Err(RunError::Steer("write the question first".into()));
        }
        let refused = side_refusal(&parent)
            .or_else(|| {
                self.stage_of(&live.repo)
                    .then(|| "an incubator stage takes no side question".to_string())
            })
            .or_else(|| self.checkout_refusal(&live.repo, None));
        if let Some(r) = refused {
            return Err(RunError::Steer(r));
        }
        let mut add_dirs: Vec<String> = live
            .scope
            .as_ref()
            .map(|s| s.others.clone())
            .unwrap_or_default();
        add_dirs.extend(parent.add_dirs.clone().unwrap_or_default());
        let mut agent = agent;
        if let Some(m) = agent.as_object_mut() {
            m.insert("harness".into(), Value::String(parent.harness.clone()));
        }
        let spec = crate::actions::action_spec("chat").expect("chat is an action");
        let mut args = StartArgs::new(live.repo.clone(), "chat", spec, &question, agent);
        args.by = by;
        args.extras = StartExtras {
            resume: parent.session.clone(),
            fork: true,
            side_of: Some(RunSide {
                run: parent.id.clone(),
                title: run_title(&parent),
            }),
            opening: Some(side_message(&question)),
            cwd: (live.ctx.cwd != live.repo.path).then(|| live.ctx.cwd.clone()),
            add_dirs: (!add_dirs.is_empty()).then_some(add_dirs),
            ..Default::default()
        };
        self.start(args)
    }

    /// `remodel`: another model for a side question's later messages.
    pub async fn remodel(&self, id: &str, model: &str) -> Result<Run, RunError> {
        let live = self
            .live(id)
            .ok_or_else(|| RunError::UnknownRun(id.to_string()))?;
        let run = live.ctx.run();
        if run.side_of.is_none() {
            return Err(RunError::Steer(
                "only a side question changes its model once it has started".into(),
            ));
        }
        if !run.active() {
            return Err(RunError::Steer("the run has ended".into()));
        }
        if !crate::harness::takes_model(&run.harness, model) {
            let label =
                crate::harness::harness(&run.harness).map_or(run.harness.as_str(), |h| h.id);
            return Err(RunError::Steer(format!(
                "{label} takes no model named {model}"
            )));
        }
        if run.status != RunStatus::Idle {
            return Err(RunError::Steer(
                "it is mid-reply: pick the model once it has answered".into(),
            ));
        }
        if run.agent_settings.as_ref().map(|a| a.model.as_str()) == Some(model) {
            return Ok(run);
        }
        let why = if live.driver.caps().model {
            live.driver.model(model.to_string()).await
        } else {
            Some(format!(
                "{} changes no model mid-conversation",
                live.driver.label()
            ))
        };
        if let Some(why) = why {
            return Err(RunError::Steer(format!("the model stays as it was: {why}")));
        }
        if let Some(a) = live.ctx.lock().run.agent_settings.as_mut() {
            a.model = model.to_string();
        }
        live.ctx
            .note(&format!("model: {model}, from the next message on"));
        Ok(live.ctx.run())
    }

    /// `note`: a one-line remark on a live run's timeline.
    pub fn note(&self, id: &str, text: &str) {
        if let Some(live) = self.live(id)
            && live.ctx.status().active()
        {
            live.ctx.note(text);
        }
    }

    /// `say`: the user's next message in a chat; with `steer`, a person's
    /// message into any run that is working or waiting.
    pub fn say(&self, id: &str, text: &str, steer: bool) -> Result<Run, RunError> {
        let live = self
            .live(id)
            .ok_or_else(|| RunError::UnknownRun(id.to_string()))?;
        let message = crate::pathx::js_trim(text).to_string();
        let run = live.ctx.run();
        if run.chat && run.status == RunStatus::Idle {
            if message.is_empty() {
                return Err(RunError::Steer("say something first".into()));
            }
            let started = live.st().started;
            if !started {
                self.note_beside(&live);
            }
            let mut namer_text = None;
            {
                let mut st = live.ctx.lock();
                RunCtx::step_in(&mut st, NewStep::user(message.clone()));
                st.run.status = RunStatus::Working;
            }
            if run.name.is_none()
                && !is_coordinate(&run.action)
                && run.flow_step.is_none()
                && !live.stage
            {
                let model = !run.unattended
                    && run.group.is_none()
                    && run.parent.is_none()
                    && run.priority.as_deref() != Some("low");
                let mut r = live.ctx.run();
                namer_text = self.name_words(&mut r, &message, model);
                let mut st = live.ctx.lock();
                st.run.name = r.name;
                st.run.name_by = r.name_by;
            }
            (self.me.hooks.on_change)(&live.ctx.run());
            if let Some(t) = namer_text {
                self.ask_namer(&live, t);
            }
            if started {
                live.driver.say(message);
            } else {
                let first = self.first_message(&live, &message);
                self.begin(&live, first);
            }
            return Ok(live.ctx.run());
        }
        if !steer || !run.active() {
            if !run.chat {
                return Err(RunError::Steer(
                    if run.active() {
                        "only a chat takes messages"
                    } else {
                        "the run has ended"
                    }
                    .into(),
                ));
            }
            return Err(RunError::Steer(if run.active() {
                format!("{} is still replying", live.driver.label())
            } else {
                "the chat has ended".into()
            }));
        }
        if message.is_empty() {
            return Err(RunError::Steer("say something first".into()));
        }
        self.steer(&live, &message)?;
        let run = live.ctx.run();
        (self.me.hooks.on_change)(&run);
        Ok(run)
    }

    /// Whether a file can go with a message to a run (FR-092): one that is
    /// going, and whose agent can read this server's folder, which a stage
    /// and a coordinator in their containers cannot.
    pub fn takes_files(&self, id: &str) -> Result<(), RunError> {
        let live = self
            .live(id)
            .ok_or_else(|| RunError::UnknownRun(id.to_string()))?;
        let run = live.ctx.run();
        if !run.active() {
            return Err(RunError::Steer("the run has ended".into()));
        }
        if live.stage || is_coordinate(&run.action) {
            return Err(RunError::Steer(
                "this agent works where it cannot read a file sent from here".into(),
            ));
        }
        Ok(())
    }

    /// `interrupt`: stops the turn a run is on and keeps the run; with
    /// `text`, the message goes next.
    pub fn interrupt(&self, id: &str, text: Option<&str>) -> Result<Run, RunError> {
        let live = self
            .live(id)
            .ok_or_else(|| RunError::UnknownRun(id.to_string()))?;
        let run = live.ctx.run();
        if run.status != RunStatus::Working && run.status != RunStatus::Waiting {
            return Err(RunError::Steer(
                if run.active() {
                    "nothing to stop: it waits for your message"
                } else {
                    "the run has ended"
                }
                .into(),
            ));
        }
        let message = text.map(crate::pathx::js_trim).unwrap_or("").to_string();
        if message.is_empty() && !run.chat {
            return Err(RunError::Steer(
                "a job stops its turn only for a message to go on with; stop ends the run".into(),
            ));
        }
        self.can_steer(&live)?;
        if !live.driver.caps().interrupt {
            return Err(RunError::Steer(format!(
                "{} cannot be stopped mid-turn here",
                live.driver.label()
            )));
        }
        if !live.driver.interrupt() {
            return Err(RunError::Steer(
                "there is no turn running to stop (it may be starting, or waiting on its subagents)"
                    .into(),
            ));
        }
        live.ctx.note(if message.is_empty() {
            "you stopped the turn"
        } else {
            "you stopped the turn; your message goes next"
        });
        live.ctx.deny_all();
        if !message.is_empty() {
            self.steer(&live, &message)?;
        }
        let run = live.ctx.run();
        (self.me.hooks.on_change)(&run);
        Ok(run)
    }

    /// `canSteer`: why a person's message cannot go down this run's wire.
    fn can_steer(&self, live: &Live) -> Result<(), RunError> {
        if live.stage {
            return Err(RunError::Steer(
                "an incubator stage takes no messages mid-run; its questions are where you answer"
                    .into(),
            ));
        }
        if !live.st().started {
            return Err(RunError::Steer(
                "it has not started yet: send once it is at work".into(),
            ));
        }
        if !live.driver.caps().steer {
            return Err(RunError::Steer(format!(
                "{} takes no message mid-turn here",
                live.driver.label()
            )));
        }
        Ok(())
    }

    fn steer(&self, live: &Live, message: &str) -> Result<(), RunError> {
        self.can_steer(live)?;
        if !live.driver.steer(message) {
            return Err(RunError::Steer(
                "it cannot take a message just now: it is starting or ending".into(),
            ));
        }
        live.ctx.step(NewStep::user(message));
        Ok(())
    }

    /// `recheck`: every live run's waiting permissions a remembered rule
    /// now covers are let through.
    pub fn recheck(&self) {
        for live in self.lives() {
            live.ctx.recheck();
        }
    }

    /// `rememberScope`: what a remember on a waiting permission needs, the
    /// run's scope and the prompt's title, after checking that `rule` is one
    /// the page offered for that very prompt (`remember_offer`) and covers
    /// it. A stage's run, a prompt id that is no longer the one waiting, and
    /// any other rule are refused, in the words the route answers with.
    pub fn remember_scope(
        &self,
        id: &str,
        prompt_id: &str,
        rule: &str,
    ) -> Result<(crate::remember::RunScope, String), String> {
        let Some(live) = self.live(id) else {
            return Err(format!("unknown run: {id}"));
        };
        if live.stage {
            return Err("an incubator stage's run keeps no rule".into());
        }
        let Some((prompt, facts)) = live.ctx.waiting_permission(prompt_id) else {
            return Err("that permission is no longer waiting".into());
        };
        let offered = crate::offer::remember_offer(&prompt, Some(&live.repo.path))
            .is_some_and(|o| o.rules.iter().any(|r| r == rule));
        if !offered {
            return Err(format!("canopy does not offer {rule} for this request"));
        }
        if !crate::remember::rule_covers(rule, &prompt, &facts, &live.repo.path) {
            return Err(format!(
                "{rule} does not cover this request, so remembering it would not stop it asking"
            ));
        }
        let run = live.ctx.run();
        Ok((
            crate::remember::RunScope {
                path: live.repo.path.clone(),
                flow_step: run.flow_step,
            },
            prompt.title,
        ))
    }

    /// `asked`.
    pub fn asked(&self, id: &str, prompt_id: &str) -> bool {
        self.live(id).is_some_and(|l| l.ctx.asked(prompt_id))
    }

    /// `waiting`.
    pub fn waiting(&self, id: &str, prompt_id: &str) -> bool {
        self.live(id)
            .is_some_and(|l| l.ctx.waiting(prompt_id).is_some())
    }

    /// `misfit`.
    pub fn misfit(&self, id: &str, prompt_id: &str, answer: &RunAnswer) -> Option<String> {
        let w = self.live(id)?.ctx.waiting(prompt_id)?;
        answer_misfit(&w.ask, answer)
    }

    /// `answer`: settles the prompt the run is waiting on.
    pub fn answer(
        &self,
        id: &str,
        prompt_id: &str,
        answer: RunAnswer,
    ) -> Result<Run, crate::driver::AnswerError> {
        let Some(live) = self.live(id) else {
            return Err(crate::driver::AnswerError::Misfit(format!(
                "unknown run: {id}"
            )));
        };
        live.ctx.answer(prompt_id, answer)?;
        Ok(live.ctx.run())
    }

    /// `stop`: a chat between turns ends politely; anything else is stopped.
    /// `by` says who asked, as a note the run log keeps.
    pub fn stop(&self, id: &str, by: Option<&str>) -> Result<Run, RunError> {
        let live = self
            .live(id)
            .ok_or_else(|| RunError::Plain(format!("unknown run: {id}")))?;
        let run = live.ctx.run();
        if !run.active() {
            return Ok(run);
        }
        if let Some(by) = by {
            let verb = if run.status == RunStatus::Idle {
                "ended"
            } else {
                "stopped"
            };
            live.ctx.note(&format!("{verb} {by}"));
        }
        if live.st().preparing {
            live.ctx.finish(RunStatus::Stopped, None);
            return Ok(live.ctx.run());
        }
        if live.ctx.status() == RunStatus::Idle {
            if !live.st().started {
                live.ctx.finish(RunStatus::Done, None);
                return Ok(live.ctx.run());
            }
            live.ctx.lock().ending = true;
            live.driver.stop();
            return Ok(live.ctx.run());
        }
        live.ctx.lock().stopping = true;
        live.ctx.deny_all();
        live.driver.stop();
        Ok(live.ctx.run())
    }

    /// `watchdog`: one pass of the stall watchdog over the jobs going here.
    /// Returns the runs it stopped, whose ends are still to come.
    pub fn watchdog(&self, now: i64, after: i64) -> Vec<Run> {
        let mut stopped = vec![];
        for live in self.lives() {
            let run = live.ctx.run();
            if run.chat || is_coordinate(&run.action) || live.stage {
                continue;
            }
            let (stopping, ending) = {
                let st = live.ctx.lock();
                (st.stopping, st.ending)
            };
            if live.st().preparing || !live.running() || stopping || ending {
                continue;
            }
            if live.driver.holding() {
                continue;
            }
            match stall_step(&run, now, after) {
                Some(StallStep::Warn) => {
                    let told =
                        live.driver.caps().nudge && live.driver.nudge(&wrap_up_message(after));
                    live.ctx.lock().run.stall = Some(RunStall {
                        warned: now,
                        stopped: None,
                    });
                    live.ctx.note(&if told {
                        WRAP_UP_NOTE.to_string()
                    } else {
                        no_wrap_up_note(live.driver.label(), after)
                    });
                }
                Some(StallStep::Stop) => {
                    let warned = run.stall.map_or(now, |s| s.warned);
                    live.ctx.lock().run.stall = Some(RunStall {
                        warned,
                        stopped: Some(now),
                    });
                    live.ctx.note(&stall_stop_note(after));
                    let _ = self.stop(&run.id, None);
                    stopped.push(live.ctx.run());
                }
                None => {}
            }
        }
        stopped
    }

    /// `watchdog` with the TypeScript's defaults.
    pub fn watchdog_now(&self) -> Vec<Run> {
        self.watchdog(now_ms(), STALL_AFTER)
    }

    /// `whenEnded`: settles once a run has ended and its end is read.
    pub fn when_ended(&self, id: &str) -> Option<BoxFut<()>> {
        let live = lock(&self.me.owned)
            .get(id)
            .cloned()
            .or_else(|| self.live(id))?;
        Some(Box::pin(async move { live.ended.wait().await }))
    }

    /// `whenReleased`: settles once the work the run owns has stopped.
    pub fn when_released(&self, id: &str) -> Option<BoxFut<()>> {
        let live = lock(&self.me.owned).get(id).cloned()?;
        let runner = self.clone();
        Some(Box::pin(async move { runner.release(&live).await }))
    }

    async fn wait_drains_and_releases(&self, live: &Live) {
        let drains = live.st().drains.clone();
        for d in drains {
            d.wait().await;
        }
        let releases = live.st().releases.clone();
        for r in releases {
            r.wait().await;
        }
    }

    async fn release(&self, live: &Live) {
        let prep = live.st().preparation.clone();
        prep.wait().await;
        let latch = match &*live.process.lock().unwrap_or_else(|e| e.into_inner()) {
            ProcState::Running(l) => Some(l.clone()),
            _ => None,
        };
        if let Some(l) = latch {
            l.wait().await;
        }
        self.wait_drains_and_releases(live).await;
    }

    /// `stopAndWait`: stops a run and waits until its process, setup and
    /// final state no longer touch its folder.
    pub async fn stop_and_wait(&self, id: &str) {
        let Some(live) = self
            .live(id)
            .or_else(|| lock(&self.me.owned).get(id).cloned())
        else {
            return;
        };
        let active = live.ctx.status().active();
        if active {
            let _ = self.stop(id, None);
        }
        let latch = match &*live.process.lock().unwrap_or_else(|e| e.into_inner()) {
            ProcState::Running(l) => Some(l.clone()),
            _ => None,
        };
        if let Some(l) = latch {
            if !active {
                live.driver.stop();
            }
            l.wait().await;
        }
        let prep = live.st().preparation.clone();
        prep.wait().await;
        live.ended.wait().await;
        self.wait_drains_and_releases(&live).await;
        self.settle(&live).await;
    }

    /// `dismiss`: forgets a finished run.
    pub fn dismiss(&self, id: &str) -> Result<(), RunError> {
        let Some(live) = self.live(id) else {
            return Ok(());
        };
        if live.ctx.status().active() {
            return Err(RunError::Plain("stop the run before dismissing it".into()));
        }
        lock(&self.me.live).retain(|l| !Arc::ptr_eq(l, &live));
        (self.me.hooks.on_gone)(id);
        Ok(())
    }

    /// `pendingLogHolds`: owned wires and every alias, until final storage.
    pub fn pending_log_holds(&self) -> std::collections::HashSet<String> {
        let mut out = std::collections::HashSet::new();
        for live in lock(&self.me.logged).values() {
            let run = live.ctx.run();
            if let Some(b) = run.branch {
                out.insert(b.origin);
            }
            out.insert(run.id);
        }
        out
    }

    /// `stopLoggedAndWait`: drains owned transcripts.
    pub async fn stop_logged_and_wait(&self) {
        let ids: Vec<String> = lock(&self.me.logged).keys().cloned().collect();
        futures_util::future::join_all(ids.iter().map(|id| self.stop_and_wait(id))).await;
    }

    /// `stopAll`: stops everything, for server shutdown.
    pub fn stop_all(&self) {
        let holds: Vec<QuietHold> = lock(&self.me.holds).drain(..).map(|(_, h)| h).collect();
        for h in holds {
            h.cancel();
        }
        for live in self.lives() {
            if live.ctx.status().active() {
                let id = live.id();
                let _ = self.stop(&id, Some("when canopy stopped"));
            }
        }
    }

    /// `track`: holds the seed (or coordinator folder) busy for one process,
    /// checks fence refusals and runner disappearance on exit, and runs
    /// `hold_quiet` until the stage runner says nothing remains there.
    fn make_track(
        &self,
        live_cell: Arc<OnceLock<Weak<Live>>>,
        path: String,
        client: Option<Arc<StageClient>>,
        coord: bool,
    ) -> TrackFn {
        let me = Arc::downgrade(&self.me);
        Arc::new(move |proc: Proc| {
            let Some(inner) = me.upgrade() else {
                return proc;
            };
            let counts = if coord {
                &inner.coord_procs
            } else {
                &inner.procs
            };
            {
                let mut m = lock(counts);
                *m.entry(path.clone()).or_insert(0) += 1;
            }
            let drain_latch = Latch::new(false);
            if let Some(live) = live_cell.get().and_then(Weak::upgrade) {
                live.st().drains.push(drain_latch.clone());
            }

            let fence_slot = proc.fence_refusal.clone();
            let raw_exited = proc.exited;
            let path_c = path.clone();
            let client_c = client.clone();
            let live_c = live_cell.clone();
            let inner_c = inner.clone();
            let drain_c = drain_latch.clone();

            let exited: BoxFut<Option<i32>> = Box::pin(async move {
                let code = raw_exited.await;
                if let Some(live) = live_c.get().and_then(Weak::upgrade) {
                    let unfenced = fence_slot
                        .as_ref()
                        .and_then(|s| s.lock().unwrap_or_else(|e| e.into_inner()).clone());
                    if let Some(why) = unfenced {
                        let mut st = live.ctx.lock();
                        if !st.stopping {
                            st.away = true;
                            st.away_why = Some(why);
                        }
                    } else if (code.is_none() || code == Some(127))
                        && let Some(c) = &client_c
                    {
                        let stopping = live.ctx.lock().stopping;
                        if !stopping && c.away_confirmed().await {
                            live.ctx.lock().away = true;
                        }
                    }
                }

                let drop_count = {
                    let inner_d = inner_c.clone();
                    let path_d = path_c.clone();
                    move || {
                        let counts = if coord {
                            &inner_d.coord_procs
                        } else {
                            &inner_d.procs
                        };
                        let mut m = lock(counts);
                        if let Some(n) = m.get_mut(&path_d) {
                            if *n > 1 {
                                *n -= 1;
                            } else {
                                m.remove(&path_d);
                            }
                        }
                    }
                };

                if let Some(c) = client_c {
                    let wait_ms = inner_c.opts.quiet_wait_ms.unwrap_or(QUIET_WAIT);
                    let hold = hold_quiet(c, path_c, wait_ms, "runner", None, None);
                    let hold_id = inner_c.next_hold.fetch_add(1, Ordering::SeqCst);
                    lock(&inner_c.holds).push((hold_id, hold.clone()));
                    let rel_latch = Latch::new(false);
                    if let Some(live) = live_c.get().and_then(Weak::upgrade) {
                        live.st().releases.push(rel_latch.clone());
                    }
                    let hold_for_rel = hold.clone();
                    let inner_rel = inner_c.clone();
                    tokio::spawn(async move {
                        hold_for_rel.released().await;
                        lock(&inner_rel.holds).retain(|(id, _)| *id != hold_id);
                        drop_count();
                        rel_latch.set();
                    });
                    let _ = hold.settled().await;
                } else {
                    drop_count();
                }

                drain_c.set();
                code
            });

            Proc {
                stdin: proc.stdin,
                stdout: proc.stdout,
                stderr: proc.stderr,
                exited,
                kill: proc.kill,
                fence_refusal: proc.fence_refusal,
            }
        })
    }

    fn drive(&self, live: &Live, message: String) {
        *live.process.lock().unwrap_or_else(|e| e.into_inner()) =
            ProcState::Running(Latch::new(false));
        live.driver.start(live.ctx.clone(), message);
    }

    fn begin(&self, live: &Arc<Live>, message: String) {
        let prepare = {
            let mut st = live.st();
            st.started = true;
            st.branch.as_mut().and_then(|b| b.prepare.take())
        };
        let Some(prepare) = prepare else {
            self.drive(live, message);
            return;
        };
        let latch = Latch::new(false);
        {
            let mut st = live.st();
            st.preparing = true;
            st.preparation = latch.clone();
        }
        let ctx = live.ctx.clone();
        let say: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |t: &str| ctx.note(t));
        let runner = self.clone();
        let live = live.clone();
        // called here, as the TypeScript's async prepare runs to its first
        // await at once: what it says first is on the run the start answers
        let preparing = prepare(say);
        tokio::spawn(async move {
            let out = preparing.await;
            live.st().preparing = false;
            match out {
                Ok(()) => {
                    if live.ctx.status().active() {
                        runner.drive(&live, message);
                    }
                }
                Err(e) => {
                    if live.ctx.status().active() {
                        live.ctx
                            .finish(RunStatus::Failed, Some(format!("setup failed: {e}")));
                    }
                }
            }
            latch.set();
        });
    }

    fn prune(&self) {
        let mut finished: Vec<(i64, Arc<Live>)> = self
            .lives()
            .into_iter()
            .filter_map(|l| {
                let st = l.ctx.lock();
                (!st.run.active()).then(|| (st.run.ended_at.unwrap_or(0), l.clone()))
            })
            .collect();
        finished.sort_by_key(|(at, _)| *at);
        while finished.len() > KEEP_FINISHED {
            let (_, oldest) = finished.remove(0);
            let id = oldest.id();
            lock(&self.me.live).retain(|l| !Arc::ptr_eq(l, &oldest));
            (self.me.hooks.on_gone)(&id);
        }
    }

    /// `finish`: keeps the transcript open through preparation and the
    /// driver's exit, runs a fork's cleanup, then stores the final state.
    async fn finish(&self, live: &Live) {
        let cleanup = live.st().cleanup.take();
        if live.log.is_some() || cleanup.is_some() {
            self.release(live).await;
        }
        if let Some(c) = cleanup {
            c().await;
        }
        self.settle(live).await;
        if let Some(log) = live.log.clone() {
            if let Some(heard) = &self.me.opts.heard {
                heard().await;
            }
            let run = live.ctx.run();
            let _ = tokio::task::spawn_blocking(move || log.settle(&run)).await;
        }
    }

    /// `settle`: reads git status once the run is over and records whether
    /// it moved; a branch run reads its worktree instead.
    async fn settle(&self, live: &Live) {
        let run = live.ctx.run();
        if is_coordinate(&run.action) {
            return;
        }
        if let Some(b) = run.branch.clone() {
            let state = match &self.me.hooks.branch_state {
                Some(read) => read(run.clone()).await.unwrap_or(RunBranchState::Nothing),
                None => RunBranchState::Nothing,
            };
            let mut st = live.ctx.lock();
            if st.run.active() {
                return;
            }
            st.run.branch = Some(RunBranch { state, ..b });
            st.run.outcome = Some(if state == RunBranchState::Nothing {
                Outcome::Unchanged
            } else {
                Outcome::Changed
            });
            let run = st.run.clone();
            drop(st);
            (self.me.hooks.on_change)(&run);
            return;
        }
        let Some(read) = self.me.hooks.status.clone() else {
            return;
        };
        // a stage run's processes first: the seed is read only once it is quiet
        self.wait_drains_and_releases(live).await;
        let after = read(run.repo_id.clone())
            .await
            .map(|s| status_fingerprint(Some(&s)));
        let mut st = live.ctx.lock();
        let Some(after) = after else { return };
        if st.run.active() {
            return;
        }
        st.run.outcome = Some(if after == live.before {
            Outcome::Unchanged
        } else {
            Outcome::Changed
        });
        let run = st.run.clone();
        drop(st);
        (self.me.hooks.on_change)(&run);
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_more;
