//! Branch runs and the runner's hooks in canopy-server (the branch half of
//! src/server/index.ts: `startBranchRun`, `cutBranch`, `startBranchFix`,
//! `startFixRun`, `startFollowup`, `branchBusy`, `runGoing`, `startingOn`,
//! `withBranchStart`, `branchSlotsTaken`, `needCapacity`, and the runner's
//! `onChange`, `onHeard`, `may` and `branchState`).
//!
//! A branch run works in a worktree of its own under the config dir's
//! trees root, `<config>/worktrees/<repo key>/<run id>`, on a new branch
//! `run/<work id>-<slug>` cut from the default branch's tip, after a work
//! item is minted for it (`work.rs`). The gates' setup line runs there
//! before the agent starts. When the run ends the runner reads what the
//! tree holds (`branch_state`, the landing hub's `state_of`), and the
//! landing hub keeps the record: the tree stays until the branch lands or
//! is dropped, and a dismissal of the ended run leaves it, as there.
//!
//! The functions are named after the TypeScript and take what it takes:
//! `cut_branch`, `start_branch_run`, `start_branch_fix`, `start_fix_run`,
//! `start_followup_run`, `branch_busy` (and its own part,
//! `branch_starting`), `run_going`, `starting_on`, `with_branch_start`,
//! `branch_slots_taken` and `need_capacity`. The flows hub and the trigger
//! engine reach them through flows.rs's `BranchStarts`, which `ServerStarts`
//! here answers. What they need of the flows (a flow active or stopped on a
//! branch, a flow on a work item) goes through `FlowBranches`, which the
//! flows hub answers (`Branches::flows`), and what they need of the stall
//! watchdog (a stopped run being resumed, the run that carries it on)
//! through `StallView`, which the stall hub answers (`Branches::stalls`).
//! `branch_busy` and `branch_slots_taken` are the flows hub's own, which
//! counts the runs, the stall hub's resumes and the flows on a branch.
//!
//! The runner's every change (`on_run_change`) goes out as the `run` frame
//! and to the capacity hub at once, then to one task that hears them in
//! order: the flows (unless the change came inside the flow engine's own
//! start of a step's run, which it does not hear), the landing hub, the
//! live collisions, the trigger engine, the coordinator hub, the work
//! ledger and the repos' checks, as index.ts calls them, and last what an
//! ended coordinate run leaves behind (`coordrunner.rs`'s `run_ended`). The
//! landing hub's frames and a repo's fresh status reach the collisions
//! through the same task, and so does a flow's change reach the coordinator
//! hub (`Change::Flow`, which the flow engine sends with its own lock
//! held). The landing queue's, the PR watch's and the groups' changes the
//! coordinator hub hears inside their broadcast, ahead of the work ledger
//! as in index.ts (`CoordinatorHub::recheck_now`), and through this task
//! (`Change::Recheck`) only when another thread is in the hub's turn. The
//! runner
//! calls its hooks under the run's own lock, and the flow engine starts and
//! stops runs with its own held, so the hooks cannot run in place as the
//! TypeScript's do; instead a start waits until that task has heard what
//! the start changed, each harness's driver waits after each line it
//! reads, and a flows route waits before it asks the engine anything
//! (`HookQueue::drained`), which leaves the hooks' effects where the
//! TypeScript puts them. A run's rate-limit reading reaches the capacity
//! hub (`on_heard`, for a run on the plan's own provider), and the
//! governor's answer is the capacity hub's (`may`). The capacity hub's held
//! starts, wake and "start anyway" cover the flows, the landing queue, the
//! trigger engine and the coordinator's cards (`wire_capacity`).
//!
//! What a branch start needs that this port does not have answers 501
//! before anything is written (`branch_refusal`): a dev task in the
//! worktree (the task hub), a warm worktree pool configured for the repo, a
//! gates file that is not JSON (its reason is JavaScriptCore's words), and
//! a note that opens with a GitHub issue in a repo with a remote (the issue
//! is read with gh). A trigger's start asks the same before it mints a work
//! item (`ServerStarts::unported`, without the note's issue, which a
//! trigger's start does not read). A branch that opens a PR once ready
//! opens through the PR hub (`prs.rs`), leaving a notice on failure. A fix or
//! follow-up on a branch that held canopy's tools gets a fresh token and
//! `mcp.json` (`runstart::run_tools`), and a session that starts fresh reads
//! the tools' brief again; one on a branch that ran with a loadout is fixed
//! with it, rebuilt from the run's equip (`runstart::with_loadout`).

use crate::routes::BunJson;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use canopy_core::actions::{ActionSpec, action_spec, branch_line, branch_prompt_with_notes};
use canopy_core::driver::BoxFut;
use canopy_core::flow::{BoxFuture, BranchStart as FlowBranch, Prepare};
use canopy_core::js::{field, str_at, truthy_at};
use canopy_core::route::{AgentScope, LaunchPick, Routing, resolve_agent};
use canopy_core::runner::{
    BRANCH_RUNS_PER_REPO, BranchStart, RunError, StartArgs, StartExtras, mint_run_id,
};
use canopy_core::runtypes::{Run, RunBranch, RunBranchState};
use canopy_core::types::Repo;
use canopy_core::work::{
    BranchFact, WorkFacts, WorkNote, handoff_fence, title_of, work_branch_name,
};
use canopy_core::worktree::{
    add_run_tree, default_branch, remove_run_tree, rev_of, run_tree_dir, worktrees_root,
};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use tokio::sync::mpsc;

use crate::app::AppState;
use crate::collisions::{CollisionDeps, CollisionHub, Fut};
use crate::flows::{BranchJob, BranchRefusal, BranchRunArgs, BranchStarts, FlowsHub};
use crate::triggers::{StartOutcome, TriggerError};
use crate::work::{WorkDeps, WorkHub};

/// The state a hook comes back to, once served.
pub type Me = Arc<OnceLock<Weak<AppState>>>;

fn upgrade(me: &Me) -> Option<Arc<AppState>> {
    me.get().and_then(Weak::upgrade)
}

tokio::task_local! {
    /// the person a request is made by (`byWhom`), for a start made deep in
    /// a hub's call, as index.ts reads its request's actor
    pub static WHO: Option<String>;
}

fn who_now() -> Option<String> {
    WHO.try_with(Clone::clone).ok().flatten()
}

/// A start refused: the Bun server's status and words, the repo's branch
/// slots full (`SlotsFullError`, a 409 to a route and a wait to a
/// trigger), a hold of the governor's (a 409 with `until`), or a part this
/// port does not have (501).
#[derive(Debug, Clone, PartialEq)]
pub enum StartError {
    Http(u16, String),
    SlotsFull(String),
    CapacityHeld { message: String, until: Option<f64> },
    NotPorted(String),
}

impl StartError {
    pub fn message(&self) -> String {
        match self {
            StartError::Http(_, m) | StartError::SlotsFull(m) => m.clone(),
            StartError::CapacityHeld { message, .. } => message.clone(),
            StartError::NotPorted(what) => format!("{what} is not in the Rust port yet"),
        }
    }

    /// What a route answers for it.
    pub fn response(&self) -> Response {
        match self {
            StartError::Http(status, m) => (
                StatusCode::from_u16(*status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                BunJson(json!({ "error": m })),
            )
                .into_response(),
            StartError::SlotsFull(m) => {
                (StatusCode::CONFLICT, BunJson(json!({ "error": m }))).into_response()
            }
            StartError::CapacityHeld { message, until } => (
                StatusCode::CONFLICT,
                BunJson(json!({ "error": message, "until": until })),
            )
                .into_response(),
            StartError::NotPorted(_) => (
                StatusCode::NOT_IMPLEMENTED,
                BunJson(json!({ "error": self.message() })),
            )
                .into_response(),
        }
    }

    /// As the landing hub's error, which carries a status: a hold has none
    /// in the TypeScript, so the landing routes answer it 500.
    pub fn land_error(&self) -> canopy_core::landing::LandError {
        let status = match self {
            StartError::Http(s, _) => *s,
            StartError::SlotsFull(_) => 409,
            StartError::CapacityHeld { .. } => 500,
            StartError::NotPorted(_) => 501,
        };
        canopy_core::landing::LandError::with(self.message(), status)
    }
}

/// What a branch start reads of the flows (the flows hub answers it).
pub trait FlowBranches: Send + Sync {
    /// whether an active flow works on the branch
    fn active_on(&self, origin: &str) -> bool;
    /// whether a stopped flow is kept on the branch
    fn stopped_on(&self, origin: &str) -> bool;
    /// whether an active flow carries the work item
    fn works_on(&self, work: &str) -> bool;
}

/// The ordered task's queue, with a count of what was sent and what was
/// heard, so a driver can wait after each line of its harness until every
/// change that line made has been through the hooks, as the TypeScript's
/// synchronous calls have it (each driver's `drained` option).
pub struct HookQueue {
    tx: mpsc::UnboundedSender<Change>,
    sent: std::sync::atomic::AtomicU64,
    heard: tokio::sync::watch::Sender<u64>,
}

impl HookQueue {
    pub fn send(&self, c: Change) {
        self.sent.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.tx.send(c).is_err() {
            self.heard.send_modify(|n| *n += 1);
        }
    }

    /// Once every change sent so far, and every change those made, has
    /// been heard; a hook task gone or stuck lets go after two seconds.
    pub async fn drained(&self) {
        loop {
            let target = self.sent.load(std::sync::atomic::Ordering::SeqCst);
            let mut rx = self.heard.subscribe();
            let waited = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                rx.wait_for(|n| *n >= target),
            )
            .await;
            if waited.is_err() || self.sent.load(std::sync::atomic::Ordering::SeqCst) == target {
                return;
            }
        }
    }

    /// `drained` as every driver takes it.
    pub fn drain_fn(me: &Arc<HookQueue>) -> canopy_core::driver::DrainFn {
        let q = me.clone();
        Arc::new(move || -> BoxFut<()> {
            let q = q.clone();
            Box::pin(async move { q.drained().await })
        })
    }
}

/// A change the one ordered task hears. A run's carries whether it came
/// inside the flow engine's own start of a step's run, which the flows do
/// not hear (`canopy_core::flowrun::inside_step_start`).
pub enum Change {
    Run(Value, bool),
    Landing(Value),
    Repo(Box<Repo>),
    /// a flow as it is now, for the coordinator hub's cards
    Flow(Value),
    /// the PR watch or a group changed what a card's state reads
    Recheck,
}

/// What a branch start reads of the stall watchdog (the stall hub answers
/// it): a run it stopped and is resuming, and the run that carries a
/// stopped one on.
pub trait StallView: Send + Sync {
    /// the run was stopped and its resumed run has not started yet
    fn starting(&self, id: &str) -> bool;
    /// the run that carries `id` on, followed to the newest, else `id`
    fn latest(&self, id: &str) -> String;
}

/// The branch side of the server: the ledger, the collisions, the starts
/// in flight, and the ordered hook task's queue.
pub struct Branches {
    pub work: Arc<WorkHub>,
    pub collisions: Arc<CollisionHub>,
    /// the stall watchdog, set once its hub is made (app.rs)
    pub stalls: OnceLock<Arc<dyn StallView>>,
    /// the flows' branches, set once the flows hub is made (app.rs)
    pub flows: OnceLock<Arc<dyn FlowBranches>>,
    /// `branchStarts`: one start at a time per repo, in the order asked
    starts: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// `branchStarting`: branches a later run is starting on
    starting: Mutex<HashSet<String>>,
    changes: Arc<HookQueue>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Branches {
    /// Built at the server's start, before the state it comes back to.
    pub fn new(
        me: Me,
        config_dir: &str,
        events: tokio::sync::broadcast::Sender<String>,
    ) -> Arc<Branches> {
        let (tx, rx) = mpsc::unbounded_channel();
        let changes = Arc::new(HookQueue {
            tx,
            sent: std::sync::atomic::AtomicU64::new(0),
            heard: tokio::sync::watch::channel(0).0,
        });
        let facts_me = me.clone();
        let item_me = me.clone();
        let mut deps = WorkDeps::new(
            canopy_core::workstore::work_dir(config_dir),
            Arc::new(move |v: Value| {
                let _ = events.send(crate::work::frame_text(&v));
            }),
            Arc::new(move |item: &Value| match upgrade(&facts_me) {
                Some(s) => work_facts(&s, item),
                None => WorkFacts::default(),
            }),
        );
        deps.run_item = Some(Arc::new(move |run: &str| {
            let s = upgrade(&item_me)?;
            s.runs.runner.get(run)?.branch?.work
        }));
        let work = WorkHub::new(deps);
        let collisions = CollisionHub::new(Arc::new(ServerCollisions { me: me.clone() }));
        tokio::spawn(hear(me, rx, changes.clone()));
        Arc::new(Branches {
            work,
            collisions,
            stalls: OnceLock::new(),
            flows: OnceLock::new(),
            starts: Mutex::new(HashMap::new()),
            starting: Mutex::new(HashSet::new()),
            changes,
        })
    }

    fn flows(&self) -> Option<&Arc<dyn FlowBranches>> {
        self.flows.get()
    }

    fn stall_starting(&self, id: &str) -> bool {
        self.stalls.get().is_some_and(|v| v.starting(id))
    }

    pub(crate) fn stall_latest(&self, id: &str) -> String {
        self.stalls
            .get()
            .map_or_else(|| id.to_string(), |v| v.latest(id))
    }

    /// Queues a change for the ordered task.
    pub fn changed(&self, c: Change) {
        self.changes.send(c);
    }

    pub fn queue(&self) -> Arc<HookQueue> {
        self.changes.clone()
    }
}

/// The ordered task: each change through the hubs in index.ts's order.
async fn hear(me: Me, mut rx: mpsc::UnboundedReceiver<Change>, q: Arc<HookQueue>) {
    while let Some(c) = rx.recv().await {
        hear_one(&me, c).await;
        q.heard.send_modify(|n| *n += 1);
    }
}

async fn hear_one(me: &Me, c: Change) {
    let Some(s) = upgrade(me) else { return };
    match c {
        Change::Run(run, inside_step_start) => {
            if !inside_step_start {
                s.flows.flows.on_run(&run);
            }
            if !canopy_core::runtypes::is_run_active(&run) {
                let state = s.clone();
                let id = field(&run, "id");
                tokio::spawn(async move { crate::ranger::deliver(&state, Some(&id)).await });
            }
            s.landing.on_run(&run).await;
            s.groups.on_run(&run);
            s.branches.collisions.on_run(&run).await;
            s.prs.on_run(&run);
            s.triggers.on_run(&run);
            s.coordinator.hub.on_run(&run);
            s.branches.work.on_run(&run);
            if let Some(h) = s.health.get() {
                h.repos.on_run(
                    &field(&run, "id"),
                    &field(&run, "repoId"),
                    str_at(&run, "status").unwrap_or(""),
                );
            }
            s.coordinator.run_ended(&run).await;
        }
        Change::Landing(info) => s.branches.collisions.on_landing(&info).await,
        Change::Repo(repo) => s.branches.collisions.on_repo(&repo),
        Change::Flow(flow) => s.coordinator.hub.on_flow(&flow),
        Change::Recheck => s.coordinator.hub.recheck(),
    }
}

/// The runner's `onChange`: the `run` frame, the capacity hub's reading,
/// then the ordered hooks.
pub fn on_run_change(
    me: &Me,
    events: &tokio::sync::broadcast::Sender<String>,
    changes: &HookQueue,
    run: &Run,
) {
    let _ = events.send(json!({ "type": "run", "run": run }).to_string());
    let v = serde_json::to_value(run).unwrap_or(Value::Null);
    if let Some(s) = upgrade(me) {
        s.costs.on_run(run);
        if let Some(c) = s.capacity.get() {
            c.on_run(&v);
        }
    }
    changes.send(Change::Run(v, canopy_core::flowrun::inside_step_start()));
}

/// The runner's `onHeard`: the harness's own count of the plan's windows,
/// for a run on the plan's provider.
pub fn on_heard(me: Me) -> canopy_core::runner::HeardFn {
    Arc::new(move |run: &Run, heard: &canopy_core::capacity::Heard| {
        let provider = run.agent_settings.as_ref().and_then(|a| a.provider.clone());
        if provider.as_deref().is_some_and(|p| p != "default") {
            return;
        }
        if let Some(c) = upgrade(&me).and_then(|s| s.capacity.get().cloned()) {
            c.on_heard(&run.harness, heard);
        }
    })
}

/// The runner's governor: the capacity hub's answer, in the hold's words.
/// Before the hub is set (the server's own start) nothing runs.
pub fn may(me: Me) -> canopy_core::runner::MayFn {
    Arc::new(move |harness: &str, priority: &str| {
        match upgrade(&me).and_then(|s| s.capacity.get().cloned()) {
            Some(c) => match c.may(harness, priority) {
                canopy_core::capacity::Decision::Go => canopy_core::runner::Decision::Go,
                canopy_core::capacity::Decision::Hold(h) => canopy_core::runner::Decision::Hold {
                    why: canopy_core::capacity::hold_words(&h),
                    until: h.until,
                },
            },
            None => canopy_core::runner::Decision::Go,
        }
    })
}

/// The runner's `branchState`: what a branch run's worktree holds.
pub fn branch_state() -> canopy_core::runner::BranchStateHook {
    Arc::new(|run: Run| -> BoxFut<Result<RunBranchState, String>> {
        Box::pin(async move {
            let Some(b) = run.branch else {
                return Ok(RunBranchState::Nothing);
            };
            let v = serde_json::to_value(&b).map_err(|e| e.to_string())?;
            let word = crate::landing::state_of(&v).await;
            serde_json::from_value(json!(word)).map_err(|e| e.to_string())
        })
    })
}

/// `needCapacity()`: the governor before a start cuts a branch or mints a
/// work item; an interactive start always goes.
pub fn need_capacity(s: &AppState, harness: &str, priority: &str) -> Result<(), StartError> {
    if priority == "interactive" {
        return Ok(());
    }
    let Some(c) = s.capacity.get() else {
        return Ok(());
    };
    match c.may(harness, priority) {
        canopy_core::capacity::Decision::Go => Ok(()),
        canopy_core::capacity::Decision::Hold(h) => Err(StartError::CapacityHeld {
            message: canopy_core::capacity::hold_words(&h),
            until: h.until,
        }),
    }
}

/// `branchSlotsTaken()`: the distinct branches a repo's branch runs and
/// active flows hold (the flows hub counts them).
pub fn branch_slots_taken(s: &AppState, repo_id: &str) -> usize {
    s.flows.branch_slots_taken(repo_id)
}

fn going_refusal(s: &AppState, repo: &Repo) -> Option<String> {
    let going = branch_slots_taken(s, &repo.id).max(s.runs.runner.branch_slots_for(&repo.id));
    (going >= BRANCH_RUNS_PER_REPO).then(|| {
        format!(
            "{} has {going} branch runs going; wait for one to end",
            repo.name
        )
    })
}

/// The route's slot check before a branch start (an HTTP 409 there).
pub fn slots_refusal(s: &AppState, repo: &Repo) -> Option<String> {
    going_refusal(s, repo)
}

/// Whether a later run is starting on the branch (`branchStarting`), the
/// part of `branchBusy` the branch starts own.
pub fn branch_starting(s: &AppState, origin: &str) -> bool {
    lock(&s.branches.starting).contains(origin)
}

/// `branchBusy()`: whether a writer works on the branch, or is about to:
/// a start marked on it (`branch_starting`, which the flows hub asks
/// through `BranchStarts`), a live run or one being resumed, or an active
/// flow (the flows hub counts those).
pub fn branch_busy(s: &AppState, origin: &str) -> bool {
    s.flows.branch_busy(origin)
}

/// `runGoing()`: whether run `id` still goes, as the landing queue reads
/// it: live, being resumed after a stall (followed to the run that resumed
/// it), on a branch a later run is starting on, or on a branch a flow
/// still works.
pub fn run_going(s: &AppState, id: &str) -> bool {
    let b = &s.branches;
    if b.stall_starting(id) {
        return true;
    }
    let run = s.runs.runner.get(&b.stall_latest(id));
    let origin = run
        .as_ref()
        .and_then(|r| r.branch.as_ref().map(|b| b.origin.clone()))
        .or_else(|| s.landing.record(id).map(|r| field(&r, "id")))
        .unwrap_or_else(|| id.to_string());
    if lock(&s.branches.starting).contains(&origin) {
        return true;
    }
    if s.branches.flows().is_some_and(|f| f.active_on(&origin)) {
        return true;
    }
    run.is_some_and(|r| r.active())
}

/// Lets go of a starting mark when the start is done, however it ends.
struct Starting<'a> {
    s: &'a AppState,
    origin: String,
}

impl Drop for Starting<'_> {
    fn drop(&mut self) {
        lock(&self.s.branches.starting).remove(&self.origin);
    }
}

/// `startingOn()`: a start on a branch with the branch marked as starting
/// meanwhile.
pub async fn starting_on<T, F: std::future::Future<Output = T>>(
    s: &AppState,
    origin: &str,
    start: F,
) -> T {
    lock(&s.branches.starting).insert(origin.to_string());
    let _mark = Starting {
        s,
        origin: origin.to_string(),
    };
    start.await
}

/// `withBranchStart()`: one branch start at a time per repo, in the order
/// they were asked for.
pub async fn with_branch_start<T, F: std::future::Future<Output = T>>(
    s: &AppState,
    repo_id: &str,
    start: F,
) -> T {
    let turn = lock(&s.branches.starts)
        .entry(repo_id.to_string())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone();
    let _held = turn.lock().await;
    start.await
}

/// `WorkStart`: what a branch's work item is minted from.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkStart {
    pub title: String,
    pub from: Value,
}

impl WorkStart {
    /// `{ title: titleOf(note), from: { kind: "note" } }`
    pub fn of_note(note: &str) -> WorkStart {
        WorkStart {
            title: title_of(note),
            from: json!({ "kind": "note" }),
        }
    }
}

/// The parts a branch start needs that this port does not have, checked
/// before anything is written. None when it can start one.
pub fn branch_refusal(_raw: &Value, repo: &Repo, _note: &str) -> Option<&'static str> {
    if let Err(e) = canopy_core::gates::read_gates(&repo.path)
        && e.unheld
    {
        return Some("a gates file that is not JSON");
    }
    None
}

/// What `cut` makes: the branch, an optional warm start note, and the setup
/// line as a prepare both the runner and the flow engine take.
struct Cut {
    branch: RunBranch,
    start_note: Option<String>,
    prepare: Prepare,
}

/// `cutBranch()`: a new branch off the default branch (or at `from`), its
/// worktree made (from the warm pool when ready), and the setup line to run
/// there before the first agent.
pub async fn cut_branch(
    s: &AppState,
    repo: &Repo,
    note: &str,
    pr: bool,
    work: &str,
    from: Option<&str>,
) -> Result<BranchStart, StartError> {
    let c = cut(s, repo, note, pr, work, from).await?;
    let prepare = c.prepare;
    Ok(BranchStart {
        branch: Some(c.branch),
        start_note: c.start_note,
        prepare: Some(Box::new(move |say| prepare(say))),
        ..Default::default()
    })
}

async fn cut(
    s: &AppState,
    repo: &Repo,
    note: &str,
    pr: bool,
    work: &str,
    from: Option<&str>,
) -> Result<Cut, StartError> {
    let target = default_branch(&repo.path).await;
    let tip = match &target {
        Some(t) => rev_of(&repo.path, &format!("refs/heads/{t}")).await,
        None => None,
    };
    let (Some(target), Some(tip)) = (target, tip) else {
        return Err(StartError::Http(
            400,
            format!(
                "{} has no main or master branch to cut a run's branch from",
                repo.name
            ),
        ));
    };
    let base = match from {
        None => tip.clone(),
        Some(f) if f == tip => tip.clone(),
        Some(f) => rev_of(&repo.path, f).await.ok_or_else(|| {
            StartError::Http(
                400,
                format!(
                    "the commit the original run started from, {f}, is gone from {}",
                    repo.name
                ),
            )
        })?,
    };
    let id = mint_run_id();
    let name = work_branch_name(work, note);
    let dir = run_tree_dir(&repo.path, &id, &worktrees_root(&s.config_dir));
    if std::path::Path::new(&dir).exists()
        || rev_of(&repo.path, &format!("refs/heads/{name}"))
            .await
            .is_some()
    {
        return Err(StartError::Http(
            409,
            "the run's branch or worktree exists already".into(),
        ));
    }
    // Check readiness before take: an unowned backend can still start cold.
    // A rejected take may have moved its destination, so it must never fall back.
    let take = if s.warm.ready() && base == tip {
        s.warm
            .take(&repo.path, &dir, &name, &base)
            .await
            .map_err(|e| StartError::Http(500, e))?
    } else {
        let wanted = (s.config)()
            .map(|c| canopy_core::warm::warm_for(&c.raw, &repo.path) > 0.0)
            .unwrap_or(false);
        crate::warm::Take::None { wanted }
    };
    let (took, setup_again, wanted) = match take {
        crate::warm::Take::Took { setup_again } => (true, setup_again, true),
        crate::warm::Take::None { wanted } => (false, false, wanted),
    };
    if !took
        && let Err(e) = add_run_tree(&repo.path, &dir, &name, &base).await
    {
        // git can leave the new tree or branch behind when a hook fails
        let _ = remove_run_tree(&repo.path, &dir, Some(&name), None).await;
        return Err(StartError::Http(
            500,
            format!("could not make the run's worktree: {e}"),
        ));
    }
    // read from the main checkout, so a run cannot change its own setup
    let (setup, gates_why) = match canopy_core::gates::read_gates(&repo.path) {
        Ok(g) => (
            g.get("setup").and_then(Value::as_str).map(String::from),
            None,
        ),
        Err(e) => (None, Some(e.message)),
    };
    let start_note = if took {
        Some("started in a warm worktree".to_string())
    } else if wanted {
        Some(if setup.is_some() {
            "no warm worktree; setup will run".to_string()
        } else {
            "no warm worktree".to_string()
        })
    } else {
        None
    };
    let run_setup = if took && !setup_again { None } else { setup };
    let tree = dir.clone();
    let prepare: Prepare = Arc::new(move |say: Arc<dyn Fn(&str) + Send + Sync>| {
        // what comes before the setup line's await is said at once, as the
        // TypeScript's async prepare says it
        if let Some(why) = &gates_why {
            say(&format!("no setup run: {why}"));
        }
        if let Some(setup) = &run_setup {
            say(&format!("$ {setup}"));
        }
        let (setup, tree) = (run_setup.clone(), tree.clone());
        Box::pin(async move {
            let Some(setup) = setup else { return Ok(()) };
            let r = crate::landing::run_gate(&tree, &setup).await;
            if r.exit != Some(0) {
                let exit = r
                    .exit
                    .map_or_else(|| "on a signal".to_string(), |c| c.to_string());
                let tail = if r.output.is_empty() {
                    String::new()
                } else {
                    let lines: Vec<&str> = r.output.split('\n').collect();
                    format!(": {}", lines[lines.len().saturating_sub(3)..].join(" "))
                };
                return Err(format!("{setup} exited {exit}{tail}"));
            }
            Ok(())
        })
    });
    Ok(Cut {
        branch: RunBranch {
            name,
            target,
            base,
            dir,
            state: RunBranchState::Working,
            origin: id,
            work: Some(work.to_string()),
            group: None,
            open_pr: pr,
            held: false,
        },
        start_note,
        prepare,
    })
}

/// `startBranchRun()`: a run on a branch of its own: a work item minted, a
/// branch and worktree cut, the run started there. A failed start drops
/// the item and takes the tree back. `valid` is a trigger's check that it
/// still holds the flows lock, asked again after each step.
#[allow(clippy::too_many_arguments)]
pub async fn start_branch_run(
    s: &AppState,
    repo: &Repo,
    action: &str,
    note: &str,
    agent: Value,
    by: Option<String>,
    pr: bool,
    spec: ActionSpec,
    extras: StartExtras,
    work: WorkStart,
    valid: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
) -> Result<Run, StartError> {
    let lost = || StartError::Http(400, "the trigger no longer holds the flows lock".into());
    let current = |v: &Option<Arc<dyn Fn() -> bool + Send + Sync>>| v.as_ref().is_none_or(|f| f());
    with_branch_start(s, &repo.id, async {
        if !current(&valid) {
            return Err(lost());
        }
        if let Some(full) = going_refusal(s, repo) {
            return Err(StartError::SlotsFull(full));
        }
        let harness = agent
            .get("harness")
            .and_then(Value::as_str)
            .unwrap_or("claude")
            .to_string();
        // before the work item and the branch, so a held start leaves neither
        need_capacity(
            s,
            &harness,
            extras.priority.as_deref().unwrap_or("interactive"),
        )?;
        let item = s
            .branches
            .work
            .mint(
                &work.title,
                work.from.clone(),
                std::slice::from_ref(&repo.id),
            )
            .map_err(|e| StartError::Http(500, e))?;
        let item_id = field(&item, "id");
        let mut made: Option<RunBranch> = None;
        let result = async {
            let mut start = cut_branch(s, repo, note, pr, &item_id, None).await?;
            made = start.branch.clone();
            if extras.dev_task
                && let Some(branch) = &start.branch
            {
                let tree = crate::task_logs::TaskTree {
                    id: branch.origin.clone(),
                    dir: branch.dir.clone(),
                    branch: branch.name.clone(),
                };
                let app = s.me.clone();
                let repo = repo.clone();
                let setup = start.prepare.take();
                start.prepare = Some(Box::new(move |say| {
                    let prepared = setup.map(|prepare| prepare(say.clone()));
                    Box::pin(async move {
                        if let Some(prepared) = prepared {
                            prepared.await?;
                        }
                        let Some(state) = app.get().and_then(|s| s.upgrade()) else {
                            return Ok(());
                        };
                        let mut hub = state.tasks.lock().await;
                        hub.start().await;
                        match hub
                            .act(&repo, "start", None, None, Some(&tree), &state.repo_owner())
                            .await
                        {
                            Ok(result) => {
                                let task = result
                                    .trees
                                    .iter()
                                    .flatten()
                                    .find(|t| t["tree"]["id"] == tree.id);
                                let name = task
                                    .and_then(|t| t["name"].as_str())
                                    .unwrap_or("the dev task");
                                let port = task
                                    .and_then(|t| t["port"].as_u64())
                                    .map(|p| format!(" on :{p}"))
                                    .unwrap_or_default();
                                say(&format!("{name} started in the worktree{port}"));
                                hub.tell(&state, &repo, &result);
                            }
                            Err(error) => {
                                say(&format!("the dev task did not start: {}", error.message))
                            }
                        }
                        Ok(())
                    })
                }));
            }
            if !current(&valid) {
                return Err(lost());
            }
            if let Some(v) = valid.clone() {
                let inner = start.prepare.take();
                start.prepare = Some(Box::new(move |say: Arc<dyn Fn(&str) + Send + Sync>| {
                    let first = inner.map(|p| p(say));
                    Box::pin(async move {
                        if let Some(f) = first {
                            f.await?;
                        }
                        if v() {
                            Ok(())
                        } else {
                            Err("the trigger no longer holds the flows lock".into())
                        }
                    })
                }));
            }
            let mut args = StartArgs::new(repo.clone(), action, spec, note, agent);
            args.by = by;
            args.branch = Some(start);
            args.extras = extras;
            let run = s
                .runs
                .runner
                .start(args)
                .map_err(|e| from_run_error(e, true))?;
            // the hooks hear the start's change before the caller goes on,
            // as the TypeScript calls them inside the start
            s.branches.changes.drained().await;
            Ok(run)
        }
        .await;
        match result {
            Ok(run) => Ok(run),
            Err(err) => {
                let message = err.message();
                s.branches.work.close(
                    &item_id,
                    "dropped",
                    &format!("the run did not start: {message}"),
                    "canopy",
                );
                if let Some(b) = &made {
                    let _ = remove_run_tree(&repo.path, &b.dir, Some(&b.name), None).await;
                }
                Err(match err {
                    // a refusal before the branch was cut keeps its own status
                    e @ StartError::Http(..) if made.is_none() => e,
                    e @ (StartError::SlotsFull(_)
                    | StartError::CapacityHeld { .. }
                    | StartError::NotPorted(_)) => e,
                    StartError::Http(status, m) if status == 409 || status == 503 => {
                        StartError::Http(status, m)
                    }
                    other => StartError::Http(400, other.message()),
                })
            }
        }
    })
    .await
}

/// `startGroup()`: fan-out a best-of-N group in one repo, rolling back every
/// tree, run, landing record, work item and group file if any member fails.
pub struct GroupStartArgs {
    pub repo: Repo,
    pub action: String,
    pub note: String,
    pub by: Option<String>,
    pub who: Option<String>,
    pub times: usize,
    pub profiles: Option<Value>,
    pub auto_land: bool,
    pub pr: bool,
    pub priority: String,
    pub reviewers: Option<u8>,
    /// a coordinator's card names itself as each member's parent, and the
    /// work item every member's is minted from (`GroupStart`), which also
    /// keeps the note as written: no GitHub issue is read for it
    pub parent: Option<String>,
    pub work: Option<WorkStart>,
    /// a coordinator card's loadout, applied to every member instead of a
    /// profile and never holding canopy's own tools
    pub loadout: Option<canopy_core::loadout::Loadout>,
    /// where an inherited coordinator loadout came from
    pub loadout_from: Option<Value>,
}

pub async fn start_group(s: &AppState, args: GroupStartArgs) -> Result<Value, StartError> {
    let GroupStartArgs {
        repo,
        action,
        note,
        by,
        who,
        times,
        profiles,
        auto_land,
        pr,
        priority,
        reviewers,
        parent,
        work: card_work,
        loadout,
        loadout_from,
    } = args;
    with_branch_start(s, &repo.id, async {
        if action == "compare" || action == "coordinate" {
            return Err(StartError::Http(
                400,
                "that action does not start a branch group".into(),
            ));
        }
        if repo.host.is_some() || repo.forge.is_some() {
            return Err(StartError::Http(
                400,
                "branch groups run only in local checkouts".into(),
            ));
        }
        if canopy_core::scan::is_seed_path(&s.root, &repo.path) {
            return Err(StartError::Http(
                400,
                "an incubator seed works in its seed, not in branch groups".into(),
            ));
        }
        let spec =
            action_spec(&action).ok_or_else(|| StartError::Http(400, "unknown action".into()))?;
        if spec.note_required && canopy_core::pathx::js_trim(&note).is_empty() {
            return Err(StartError::Http(
                400,
                "write what the agent should do first".into(),
            ));
        }
        let going = branch_slots_taken(s, &repo.id).max(s.runs.runner.branch_slots_for(&repo.id));
        if going + times > BRANCH_RUNS_PER_REPO {
            return Err(StartError::Http(
                409,
                format!(
                    "{} has {} free branch slots; this group needs {times}",
                    repo.name,
                    BRANCH_RUNS_PER_REPO.saturating_sub(going)
                ),
            ));
        }
        let raw = (s.config)()
            .map(|c| c.raw)
            .map_err(|e| StartError::Http(500, e))?;
        if s.groups.unsure() {
            return Err(StartError::NotPorted(
                "a group record serde cannot hold".into(),
            ));
        }
        let issue_note = if card_work.is_some() {
            ""
        } else {
            note.as_str()
        };
        if let Some(what) = branch_refusal(&raw, &repo, issue_note) {
            return Err(StartError::NotPorted(what.into()));
        }
        let routing = Routing::from_config(&raw);
        let scope = AgentScope {
            kind: "task".into(),
            name: action.clone(),
        };
        let profile_list = canopy_core::group::member_profiles(profiles.as_ref(), times);
        let mut lineup: Vec<(Option<String>, Value, String)> = Vec::with_capacity(times);
        for (i, item) in profile_list.as_array().into_iter().flatten().enumerate() {
            let profile = item.as_str().map(String::from);
            if let Some(p) = profile.as_deref()
                && !crate::flows::has_profile(&raw, p)
            {
                return Err(StartError::Http(400, format!("unknown agent profile {p}")));
            }
            let pick = profile
                .as_deref()
                .map(|p| LaunchPick::Profile(p.to_string()));
            let route = resolve_agent(&routing, &repo.path, "job", pick.as_ref(), Some(&scope));
            let harness = loadout
                .as_ref()
                .map(|l| l.harness.clone())
                .unwrap_or_else(|| {
                    route
                        .settings
                        .get("harness")
                        .and_then(Value::as_str)
                        .unwrap_or("claude")
                        .to_string()
                });
            if action == "propose" && harness != "claude" {
                return Err(StartError::Http(
                    400,
                    format!(
                        "plan, then build needs Claude Code; member {} runs {harness}",
                        i + 1
                    ),
                ));
            }
            lineup.push((profile, route.settings, harness));
        }
        let mut seen_harnesses = HashSet::new();
        for (_, _, harness) in &lineup {
            if !seen_harnesses.insert(harness.as_str()) {
                continue;
            }
            if let Some(why) = crate::flows::harness_refusal(s, &raw, harness, &repo.path) {
                return Err(StartError::Http(400, why));
            }
            need_capacity(s, harness, &priority)?;
        }
        let (run_note, resolved_work) = if let Some(work) = card_work {
            (note.clone(), work)
        } else {
            match crate::github::GitHub::new()
                .resolve_issue_note(&repo, &note)
                .await
            {
                Ok(Some(issue)) => (
                    issue.note,
                    WorkStart {
                        title: issue.title,
                        from: json!({
                            "kind": "issue",
                            "service": "github",
                            "key": format!("{}#{}", issue.slug, issue.number),
                            "link": issue.url,
                        }),
                    },
                ),
                Ok(None) => (note.clone(), WorkStart::of_note(&note)),
                Err(error) => return Err(StartError::Http(400, error)),
            }
        };
        let group = s
            .groups
            .create(crate::groups::CreateGroup {
                repo_id: repo.id.clone(),
                repo_path: repo.path.clone(),
                action: action.clone(),
                note: run_note.clone(),
                auto_land,
                expected_members: times,
                started_at: canopy_core::types::now_ms() as f64,
                pr,
                reviewers,
            })
            .await
            .map_err(|e| StartError::Http(e.status, e.message))?;
        let group_id = field(&group, "id");
        let mut cut_branches: Vec<RunBranch> = Vec::new();
        let mut items: Vec<String> = Vec::new();
        let mut runs: Vec<Run> = Vec::new();
        let mut held: Vec<crate::runstart::Held> = Vec::new();
        let res: Result<Value, StartError> = async {
            let mut cuts: Vec<BranchStart> = Vec::with_capacity(times);
            for _ in 0..times {
                let item = s
                    .branches
                    .work
                    .mint(
                        &resolved_work.title,
                        resolved_work.from.clone(),
                        std::slice::from_ref(&repo.id),
                    )
                    .map_err(|e| StartError::Http(500, e))?;
                let item_id = field(&item, "id");
                items.push(item_id.clone());
                let mut cut = cut_branch(s, &repo, &run_note, false, &item_id, None).await?;
                if let Some(b) = cut.branch.as_mut() {
                    b.group = Some(group_id.clone());
                    cut_branches.push(b.clone());
                }
                cuts.push(cut);
            }
            for (i, cut) in cuts.into_iter().enumerate() {
                let (profile, agent, _) = &lineup[i];
                let origin = cut
                    .branch
                    .as_ref()
                    .map(|b| b.origin.clone())
                    .unwrap_or_default();
                let mut start_args =
                    StartArgs::new(repo.clone(), &action, spec.clone(), &run_note, agent.clone());
                start_args.by = by.clone();
                start_args.branch = Some(cut);
                let base = StartExtras {
                    group: Some(group_id.clone()),
                    priority: Some(priority.clone()),
                    who: who.clone(),
                    parent: parent.clone(),
                    ..Default::default()
                };
                if let Some(loadout) = loadout.as_ref() {
                    let (selected, equipped) = crate::runstart::with_loadout(
                        s,
                        &repo,
                        &loadout.name,
                        Some(loadout),
                        agent,
                        base,
                        false,
                        loadout_from.clone(),
                    )
                    .await?;
                    start_args.agent = selected;
                    let (extras, h) = equipped.take();
                    start_args.extras = extras;
                    held.push(h);
                } else {
                    start_args.extras = base;
                }
                let run = s
                    .runs
                    .runner
                    .start(start_args)
                    .map_err(|e| from_run_error(e, true))?;
                let run_id = run.id.clone();
                runs.push(run);
                s.branches.changes.drained().await;
                s.groups
                    .add_member(
                        &group_id,
                        crate::groups::GroupMember {
                            run: run_id,
                            origin,
                            profile: profile.clone(),
                        },
                    )
                    .await
                    .map_err(|e| StartError::Http(e.status, e.message))?;
            }
            Ok(s.groups.get_public(&group_id).unwrap_or(group))
        }
        .await;
        match res {
            Ok(g) => Ok(g),
            Err(err) => {
                for h in &held {
                    h.release(s);
                }
                // Stop every member before removing any tree. Their final state events
                // must settle before records are forgotten, or they could resurrect one.
                let stops: Vec<_> = runs
                    .iter()
                    .map(|r| s.runs.runner.stop_and_wait(&r.id))
                    .collect();
                futures_util::future::join_all(stops).await;
                s.branches.changes.drained().await;
                s.landing.idle().await;
                for b in &cut_branches {
                    let _ = remove_run_tree(&repo.path, &b.dir, Some(&b.name), None).await;
                    s.landing.forget(&b.origin).await;
                }
                for run in &runs {
                    let _ = s.runs.runner.dismiss(&run.id);
                }
                let message = err.message();
                for id in &items {
                    s.branches.work.close(
                        id,
                        "dropped",
                        &format!("the group did not start: {message}"),
                        "canopy",
                    );
                }
                let _ = s.groups.remove(&group_id).await;
                Err(err)
            }
        }
    })
    .await
}

/// A runner's refusal as a start's. With `branch`, the runner's own
/// statuses (409 for full slots or a child refused, 503 away); plain ones
/// are 400 there.
pub(crate) fn from_run_error(e: RunError, _branch: bool) -> StartError {
    match e {
        RunError::StageAway(m) => StartError::Http(503, m),
        RunError::CapacityHeld { message, until } => StartError::CapacityHeld { message, until },
        RunError::BranchCap(m) => StartError::SlotsFull(m),
        RunError::ChildRefused(m) => StartError::Http(409, m),
        other => StartError::Http(400, other.message()),
    }
}

/// `FixStart`: who a fix on a branch goes as (FR-036), and the coordinator
/// a resumed child belongs to.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FixStart {
    pub priority: Option<String>,
    pub parent: Option<String>,
}

/// `startBranchFix()`: a later run on a branch: Claude resumes the branch's
/// last session with `reason`; anything else starts fresh with the run's
/// note and it. Same worktree, same branch. Every run through here is a
/// later run on its work item's branch, so the item's notes go ahead of a
/// resumed message as fenced data.
pub async fn start_branch_fix(
    s: &AppState,
    rec: &Value,
    reason: &str,
    note: &str,
    queue_line: bool,
    how: FixStart,
) -> Result<Run, StartError> {
    let repo_id = field(rec, "repoId");
    let repo = {
        let result = s.result.read().await;
        result.repos.iter().find(|r| r.id == repo_id).cloned()
    };
    let Some(repo) = repo else {
        return Err(StartError::Http(
            404,
            format!("{repo_id} is not in the tree"),
        ));
    };
    let raw = (s.config)()
        .map(|c| c.raw)
        .map_err(|e| StartError::Http(500, e))?;
    // a run that started with a loadout is fixed with it, rebuilt from its
    // equip, and runs the loadout's harness, which may not be the route's:
    // the harness and the governor are asked of that one
    let fix_loadout = match rec
        .get("equip")
        .filter(|e| canopy_core::js::truthy(Some(e)))
    {
        None => None,
        Some(e) => match serde_json::from_value::<canopy_core::runtypes::RunEquip>(e.clone()) {
            Ok(equip) => Some(canopy_core::loadout::loadout_of_equip(
                &equip,
                &field(rec, "harness"),
            )),
            Err(_) => return Err(StartError::NotPorted("a run's loadout".into())),
        },
    };
    let profile = s
        .groups
        .member_profile(rec)
        .filter(|p| crate::flows::has_profile(&raw, p));
    let agent = job_agent(
        s,
        &repo,
        &raw,
        profile.as_deref(),
        fix_loadout.as_ref().map(|l| l.harness.as_str()),
    )?;
    let harness = match &fix_loadout {
        Some(l) => l.harness.clone(),
        None => agent
            .get("harness")
            .and_then(Value::as_str)
            .unwrap_or("claude")
            .to_string(),
    };
    let priority = how.priority.clone().unwrap_or_else(|| {
        if truthy_at(rec, "group") {
            "low"
        } else {
            "interactive"
        }
        .to_string()
    });
    need_capacity(s, &harness, &priority)?;
    let work = str_at(rec, "work")
        .filter(|w| !w.is_empty())
        .map(String::from);
    let group = str_at(rec, "group")
        .filter(|g| !g.is_empty())
        .map(String::from);
    let b = RunBranch {
        name: field(rec, "branch"),
        target: field(rec, "target"),
        base: field(rec, "base"),
        dir: field(rec, "dir"),
        state: RunBranchState::Working,
        origin: field(rec, "id"),
        work: work.clone(),
        group: group.clone(),
        open_pr: false,
        held: false,
    };
    let resume = (harness == "claude" && str_at(rec, "harness") == Some("claude"))
        .then(|| {
            str_at(rec, "session")
                .filter(|x| !x.is_empty())
                .map(String::from)
        })
        .flatten();
    let notes: Vec<WorkNote> = work
        .as_deref()
        .and_then(|w| s.branches.work.get(w))
        .map(|item| {
            canopy_core::js::list_at(&item, "notes")
                .iter()
                .map(|n| WorkNote {
                    at: n.get("at").and_then(Value::as_f64).unwrap_or(0.0),
                    by: field(n, "by"),
                    text: field(n, "text"),
                })
                .collect()
        })
        .unwrap_or_default();
    let fence = handoff_fence(&notes);
    let resumed = if queue_line {
        format!(
            "{reason}\n\n{}",
            branch_line(&b.name, &b.dir, &b.target, b.work.as_deref())
        )
    } else {
        reason.to_string()
    };
    let spec = action_spec("ask").expect("ask is an action");
    // a resumed session read the brief when it began; a fresh one needs it again
    let holds_tools = rec.get("canopyTools").and_then(Value::as_bool) == Some(true)
        && crate::runstart::tools_refusal(s, &repo).is_none();
    let mut ask_spec = spec.clone();
    if holds_tools && resume.is_none() {
        ask_spec.brief = Some(crate::runtools::tools_brief(&s.config_dir));
    }
    let message = if resume.is_some() {
        if fence.is_empty() {
            resumed
        } else {
            format!("{fence}\n\n{resumed}")
        }
    } else {
        branch_prompt_with_notes(
            &repo,
            &ask_spec,
            &format!("{}\n\n{reason}", field(rec, "note")),
            &b,
            &notes,
        )
    };
    let parent = how.parent.clone().or_else(|| {
        str_at(rec, "parent")
            .filter(|p| !p.is_empty())
            .map(String::from)
    });
    let add_dirs: Vec<String> = canopy_core::js::list_at(rec, "addDirs")
        .iter()
        .filter_map(Value::as_str)
        .filter(|d| std::path::Path::new(d).exists())
        .map(String::from)
        .collect();
    let depth = rec.get("depth").and_then(Value::as_i64).filter(|d| *d != 0);
    let extras = StartExtras {
        group,
        priority: (priority != "interactive").then_some(priority),
        parent,
        depth,
        add_dirs: (!add_dirs.is_empty()).then_some(add_dirs),
        ..Default::default()
    };
    // a run that held tools gets a fresh token and mcp.json
    let (agent, tools) = match &fix_loadout {
        Some(l) => {
            crate::runstart::with_loadout(
                s,
                &repo,
                &l.name,
                Some(l),
                &agent,
                extras,
                holds_tools,
                None,
            )
            .await?
        }
        None if holds_tools => (
            agent,
            crate::runstart::run_tools(s, &repo, extras, &serde_json::Map::new())?,
        ),
        None => (agent, crate::runstart::Equipped::plain(extras)),
    };
    let (mut extras, held) = tools.take();
    extras.who = who_now();
    let mut args = StartArgs::new(repo, "ask", spec, note, agent);
    args.branch = Some(BranchStart {
        branch: Some(b),
        message: Some(message),
        resume,
        ..Default::default()
    });
    args.extras = extras;
    let run = s.runs.runner.start(args).map_err(|e| {
        held.release(s);
        match e {
            RunError::StageAway(m) => StartError::Http(503, m),
            RunError::CapacityHeld { message, until } => {
                StartError::CapacityHeld { message, until }
            }
            // full branch slots clear on their own: a 409 to a route, a wait to
            // a trigger
            RunError::BranchCap(m) => StartError::SlotsFull(m),
            other => StartError::Http(400, other.message()),
        }
    })?;
    s.branches.changes.drained().await;
    Ok(run)
}

/// The job route's agent for a fix (`agentFor(cfg, path, "job", ..., ask)`),
/// with `needHarness`'s refusal, asked of `runs` when the fix runs another
/// harness than the route's (a loadout's).
fn job_agent(
    s: &AppState,
    repo: &Repo,
    raw: &Value,
    profile: Option<&str>,
    runs: Option<&str>,
) -> Result<Value, StartError> {
    let routing = Routing::from_config(raw);
    let scope = AgentScope {
        kind: "task".into(),
        name: "ask".into(),
    };
    let pick = profile.map(|p| LaunchPick::Profile(p.to_owned()));
    let route = resolve_agent(&routing, &repo.path, "job", pick.as_ref(), Some(&scope));
    let harness = route
        .settings
        .get("harness")
        .and_then(Value::as_str)
        .unwrap_or("claude")
        .to_string();
    let harness = runs.map_or(harness, String::from);
    if let Some(why) = crate::flows::harness_refusal(s, raw, &harness, &repo.path) {
        return Err(StartError::Http(400, why));
    }
    Ok(route.settings)
}

/// `startFixRun()`: "fix it" on a branch the landing queue sent back.
pub async fn start_fix_run(
    s: &AppState,
    rec: &Value,
    entry: &Value,
    how: FixStart,
) -> Result<Run, StartError> {
    let one = [entry.clone()];
    start_branch_fix(
        s,
        rec,
        &canopy_core::landing::fix_prompt(entry),
        &format!("fix it: {}", canopy_core::landing::land_word(entry, &one)),
        true,
        how,
    )
    .await
}

/// The landing hub's `startFix`: never a second writer on the branch.
pub async fn landing_fix(
    s: &AppState,
    rec: &Value,
    entry: &Value,
    priority: Option<String>,
) -> Result<Run, StartError> {
    let origin = field(rec, "id");
    if branch_busy(s, &origin) {
        return Err(StartError::Http(
            409,
            canopy_core::landing::BRANCH_BUSY.into(),
        ));
    }
    let how = FixStart {
        priority,
        parent: None,
    };
    starting_on(s, &origin, start_fix_run(s, rec, entry, how)).await
}

/// `startFollowup()`'s start, past its refusals: a later run with Eric's
/// words as the reason, or with none to resume it.
pub async fn start_followup_run(s: &AppState, rec: &Value, said: &str) -> Result<Run, StartError> {
    let reason = if said.is_empty() {
        "Carry on with the task from where you stopped."
    } else {
        said
    };
    let note = if said.is_empty() {
        "resume"
    } else {
        "follow-up"
    };
    let origin = field(rec, "id");
    let how = FixStart {
        priority: Some("interactive".into()),
        parent: None,
    };
    starting_on(
        s,
        &origin,
        start_branch_fix(s, rec, reason, note, rec.get("pr").is_none(), how),
    )
    .await
}

/// What the work ledger reads of an item's runs and branches.
fn work_facts(s: &AppState, item: &Value) -> WorkFacts {
    let runs = canopy_core::js::list_at(item, "runs");
    let flows = s.branches.flows();
    let active = runs
        .iter()
        .filter_map(Value::as_str)
        .any(|id| s.runs.runner.get(id).is_some_and(|r| r.active()))
        || flows.is_some_and(|f| f.works_on(&field(item, "id")));
    let info = s.landing.info();
    let entries = canopy_core::js::list_at(&info, "entries");
    let prs = s.prs.info();
    let branches = canopy_core::js::list_at(item, "branches")
        .iter()
        .filter_map(Value::as_str)
        .filter_map(|id| {
            let rec = s.landing.record(id)?;
            let land = entries
                .iter()
                .find(|e| field(e, "id") == id)
                .map(|e| field(e, "state"));
            let pr = prs
                .iter()
                .find(|w| field(w, "id") == id)
                .and_then(|w| w.get("state").and_then(|st| str_at(st, "status")))
                .map(String::from);
            Some(BranchFact {
                state: field(&rec, "state"),
                land,
                pr,
            })
        })
        .collect();
    WorkFacts { active, branches }
}

/// `heldStarts()`: the starts the pumps hold for capacity, oldest first:
/// the trigger engine's events, the flows' parked steps, the coordinator's
/// cards, the PR watch's fixes and the landing queue's fixes.
pub fn held_starts(s: &AppState) -> Vec<Value> {
    let mut all = s.triggers.held_starts();
    all.extend(s.flows.flows.held_starts());
    all.extend(s.coordinator.hub.held_starts());
    all.extend(s.prs.held_starts());
    all.extend(s.landing.held_starts());
    let since = |v: &Value| v.get("since").and_then(Value::as_f64).unwrap_or(0.0);
    all.sort_by(|a, b| canopy_core::js::sort_order(since(a) - since(b)));
    all
}

/// `wakeForCapacity()`, for the pumps this port runs: each looks again at
/// what it holds. Trigger runs and fixes are Claude Code's; a flow's step
/// names its own harness.
pub fn wake_for_capacity(s: &AppState) {
    let go = |h: &str, p: &str| {
        s.capacity
            .get()
            .is_none_or(|c| matches!(c.may(h, p), canopy_core::capacity::Decision::Go))
    };
    s.flows.flows.resume_capacity_parks(go);
    s.triggers.wake(&|| go("claude", "low"));
    s.coordinator.hub.wake(&|| go("claude", "normal"));
    s.prs.wake();
    s.landing.wake(&|| go("claude", "normal"));
}

/// The capacity hub's ties to the pumps: the held starts it lists, the wake
/// when its readings change, and "start anyway" (`releaseHeld`).
pub fn wire_capacity(s: &Arc<AppState>, deps: &mut crate::capacity::CapacityDeps) {
    let me = Arc::downgrade(s);
    let held_me = me.clone();
    deps.held = Some(Arc::new(move || {
        held_me
            .upgrade()
            .map(|s| held_starts(&s))
            .unwrap_or_default()
    }));
    let wake_me = me.clone();
    deps.wake = Some(Arc::new(move || {
        if let Some(s) = wake_me.upgrade() {
            wake_for_capacity(&s);
        }
    }));
    deps.release = Some(Arc::new(move |id: String| {
        let me = me.clone();
        Box::pin(async move {
            let s = me.upgrade().ok_or("the server is stopping")?;
            let (kind, key) = id.split_once(':').unwrap_or((id.as_str(), ""));
            match kind {
                "trigger" => s
                    .triggers
                    .release(key)
                    .await
                    .map(|_| ())
                    .map_err(|e| e.message),
                "flow" => {
                    s.flows.settled().await;
                    s.flows
                        .flows
                        .resume(key, canopy_core::flow::FlowChoice::Continue)
                        .map(|_| ())
                }
                "card" => {
                    let mut parts = key.split(':');
                    let (coord, card) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
                    s.coordinator
                        .hub
                        .release(coord, card)
                        .await
                        .map_err(|e| e.message)
                }
                "pr" => s.prs.release(key).await,
                "fix" => s
                    .landing
                    .fix(key, crate::landing::FixHow::default())
                    .await
                    .map(|_| ())
                    .map_err(|e| e.message),
                _ => Err(format!("no held start {id}")),
            }
        })
    }));
}

/// The landing hub's broadcast beyond its frame: the groups, trigger engine,
/// the work ledger, the live collisions and the capacity frame hear it.
pub fn landing_heard(s: &AppState, info: &Value) {
    s.groups.on_landing(info.clone());
    let notices = canopy_core::js::list_at(info, "notices").to_vec();
    let entries = canopy_core::js::list_at(info, "entries").to_vec();
    s.triggers.on_landing(&notices, &entries);
    // the coordinator hub ahead of the work ledger, as index.ts tells them
    if !s.coordinator.hub.recheck_now() {
        s.branches.changed(Change::Recheck);
    }
    s.branches.work.recheck();
    s.branches.changed(Change::Landing(info.clone()));
    if let Some(c) = s.capacity.get() {
        c.touch();
    }
}

/* ---------- the flows hub's and the stall hub's views ---------- */

/// The flows hub's `BranchStarts`: this module's branch starts, by the
/// state the hooks come back to.
pub struct ServerStarts {
    pub me: Me,
}

impl ServerStarts {
    fn state(&self) -> Result<Arc<AppState>, String> {
        upgrade(&self.me).ok_or_else(|| "the server is stopping".to_string())
    }
}

/// A start's refusal as the flows hub and the trigger engine read it.
fn refusal_of(e: StartError) -> BranchRefusal {
    match e {
        StartError::SlotsFull(m) => BranchRefusal::SlotsFull(m),
        StartError::CapacityHeld { message, .. } => BranchRefusal::CapacityHeld(message),
        StartError::Http(status, m) => BranchRefusal::Http(status, m),
        e @ StartError::NotPorted(_) => BranchRefusal::Http(501, e.message()),
    }
}

fn run_json(run: &Run) -> Value {
    serde_json::to_value(run).unwrap_or(Value::Null)
}

impl BranchStarts for ServerStarts {
    fn unported(&self, repo: &Repo) -> Option<String> {
        let raw = (self.state().ok()?.config)().ok()?.raw;
        branch_refusal(&raw, repo, "").map(|what| format!("{what} is not in the Rust port yet"))
    }

    fn with_branch_start(
        &self,
        repo_id: &str,
        job: BranchJob,
    ) -> BoxFuture<Result<StartOutcome, TriggerError>> {
        let (got, repo_id) = (self.state(), repo_id.to_string());
        Box::pin(async move {
            let s = got.map_err(|e| TriggerError::with(500, e))?;
            with_branch_start(&s, &repo_id, job()).await
        })
    }

    fn start_branch_run(&self, a: BranchRunArgs) -> BoxFuture<Result<Value, BranchRefusal>> {
        let got = self.state();
        Box::pin(async move {
            let s = got.map_err(BranchRefusal::Error)?;
            let work = WorkStart {
                title: str_at(&a.work, "title").unwrap_or("").to_string(),
                from: a.work.get("from").cloned().unwrap_or(Value::Null),
            };
            let extras = StartExtras {
                priority: a.priority,
                ..Default::default()
            };
            start_branch_run(
                &s, &a.repo, &a.action, &a.note, a.agent, a.by, a.pr, a.spec, extras, work, a.valid,
            )
            .await
            .map(|run| run_json(&run))
            .map_err(refusal_of)
        })
    }

    fn mint_work(&self, work: Value, repo_id: &str) -> Result<String, String> {
        let s = self.state()?;
        let title = str_at(&work, "title").unwrap_or("");
        let from = work.get("from").cloned().unwrap_or(Value::Null);
        let item = s.branches.work.mint(title, from, &[repo_id.to_string()])?;
        Ok(field(&item, "id"))
    }

    fn close_work(&self, id: &str, end: &str, text: &str) {
        if let Ok(s) = self.state() {
            s.branches.work.close(id, end, text, "canopy");
        }
    }

    fn cut_branch(
        &self,
        repo: Repo,
        note: String,
        pr: bool,
        work: String,
        from: Option<String>,
    ) -> BoxFuture<Result<FlowBranch, BranchRefusal>> {
        let got = self.state();
        Box::pin(async move {
            let s = got.map_err(BranchRefusal::Error)?;
            let c = cut(&s, &repo, &note, pr, &work, from.as_deref())
                .await
                .map_err(refusal_of)?;
            let branch = match serde_json::to_value(&c.branch) {
                Ok(Value::Object(m)) => m,
                _ => Map::new(),
            };
            Ok(FlowBranch {
                branch,
                start_note: None,
                prepare: Some(c.prepare),
            })
        })
    }

    fn branch_busy(&self, origin: &str) -> bool {
        self.state().is_ok_and(|s| branch_starting(&s, origin))
    }

    fn prs_holds(&self, origin: &str) -> bool {
        self.state().is_ok_and(|s| s.prs.holds(origin))
    }

    fn start_branch_fix(
        &self,
        rec: Value,
        reason: String,
        note: String,
        queue_line: bool,
        priority: Option<String>,
    ) -> BoxFuture<Result<Value, BranchRefusal>> {
        let got = self.state();
        Box::pin(async move {
            let s = got.map_err(BranchRefusal::Error)?;
            let origin = field(&rec, "id");
            let how = FixStart {
                priority,
                ..FixStart::default()
            };
            starting_on(
                &s,
                &origin,
                start_branch_fix(&s, &rec, &reason, &note, queue_line, how),
            )
            .await
            .map(|run| run_json(&run))
            .map_err(refusal_of)
        })
    }
}

/// The flows on a branch, as a branch start reads them: as their last
/// frame left them (`Seen`), never the engine, since these are asked inside
/// the engine's own hooks (a flow's end tells the trigger engine, whose
/// note on the work item reads the item's facts here), and the engine's
/// lock is held there.
impl FlowBranches for FlowsHub {
    fn active_on(&self, origin: &str) -> bool {
        self.seen
            .any(|f| canopy_core::types::is_flow_active(f) && flow_origin(f) == Some(origin))
    }
    fn stopped_on(&self, origin: &str) -> bool {
        self.seen
            .any(|f| str_at_map(f, "status") == Some("stopped") && flow_origin(f) == Some(origin))
    }
    fn works_on(&self, work: &str) -> bool {
        self.seen.any(|f| {
            canopy_core::types::is_flow_active(f)
                && f.get("branch")
                    .and_then(|b| b.get("work"))
                    .and_then(Value::as_str)
                    == Some(work)
        })
    }
}

fn flow_origin(f: &Map<String, Value>) -> Option<&str> {
    f.get("branch")
        .and_then(|b| b.get("origin"))
        .and_then(Value::as_str)
}

fn str_at_map<'a>(f: &'a Map<String, Value>, k: &str) -> Option<&'a str> {
    f.get(k).and_then(Value::as_str)
}

/// The stall hub's resumes, as a branch start reads them.
impl StallView for crate::stalls::StallHub {
    fn starting(&self, id: &str) -> bool {
        crate::stalls::StallHub::starting(self, id)
    }
    fn latest(&self, id: &str) -> String {
        crate::stalls::StallHub::latest(self, id)
    }
}

/* ---------- the live collisions' deps ---------- */

struct ServerCollisions {
    me: Me,
}

impl CollisionDeps for ServerCollisions {
    fn runs(&self) -> Vec<Value> {
        upgrade(&self.me)
            .map(|s| {
                s.runs
                    .runner
                    .list()
                    .iter()
                    .filter_map(|r| serde_json::to_value(r).ok())
                    .collect()
            })
            .unwrap_or_default()
    }
    fn repo<'a>(&'a self, id: &'a str) -> Fut<'a, Option<Repo>> {
        Box::pin(async move {
            let s = upgrade(&self.me)?;
            let result = s.result.read().await;
            result.repos.iter().find(|r| r.id == id).cloned()
        })
    }
    fn landing(&self) -> Value {
        upgrade(&self.me)
            .map(|s| s.landing.info())
            .unwrap_or_else(|| json!({ "runs": [], "entries": [], "orphans": [] }))
    }
    fn note(&self, id: &str, text: &str) {
        if let Some(s) = upgrade(&self.me) {
            s.runs.runner.note(id, text);
        }
    }
    fn say(&self, id: &str, text: &str) -> Result<(), String> {
        let s = upgrade(&self.me).ok_or("the server is gone")?;
        s.runs
            .runner
            .say(id, text, false)
            .map(|_| ())
            .map_err(|e| e.message())
    }
    fn notify(&self, n: Map<String, Value>) {
        if let Some(s) = upgrade(&self.me) {
            s.landing.notice(n);
        }
    }
    fn publish(&self) {
        if let Some(s) = upgrade(&self.me) {
            s.landing.republish();
        }
    }
    fn remember_overlap(&self, origin: &str, with: &str, paths: &[String]) {
        if let Some(s) = upgrade(&self.me) {
            s.landing.remember_overlap(origin, with, paths);
        }
    }
    fn say_off<'a>(&'a self, repo_path: &'a str) -> Fut<'a, bool> {
        Box::pin(async move {
            let Some(s) = upgrade(&self.me) else {
                return false;
            };
            (s.config)().is_ok_and(|c| {
                c.raw
                    .get("agents")
                    .and_then(|a| a.get(repo_path))
                    .and_then(|a| a.get("collisionSay"))
                    == Some(&Value::Bool(false))
            })
        })
    }
    fn group_of(&self, run: &Value) -> Option<String> {
        run.get("group")
            .filter(|g| !g.is_null())
            .or_else(|| run.get("branch").and_then(|b| b.get("group")))
            .and_then(Value::as_str)
            .map(String::from)
    }
    fn now(&self) -> f64 {
        canopy_core::types::now_ms() as f64
    }
}

#[cfg(test)]
mod tests;
