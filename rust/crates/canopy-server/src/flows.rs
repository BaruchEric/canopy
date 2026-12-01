//! Flows in canopy-server (the flows hub of src/server/index.ts): the
//! engine (canopy-core `flow.rs`) on the server's runner (`flowrun.rs`),
//! its hooks, its frames on `/api/events`, its records under
//! `<config>/flows` and its routes.
//!
//! The runner's every change reaches the engine on the server's one
//! ordered hook task (`branches.rs`, `HookQueue`): the engine starts and
//! stops step runs with its lock held, and the runner tells of the change
//! inside that call, so the run is queued and handed to `Flows::on_run`
//! first of the hubs, in order, unless it came inside the engine's own
//! start of a step's run (`flowrun::inside_step_start`). Every route waits
//! for that task (`settled`) before it asks the engine anything. The
//! runner's `workflow` option (the verb a run starting in a checkout is
//! told it shares it with) reads the flows as their last frame left them
//! (`seen`), never the engine, so a start made with the engine's lock held
//! cannot wait on it.
//!
//! Hooks, as index.ts gives them: a change is a `flow` frame, the capacity
//! hub's touch and the trigger engine's `on_flow`; a flow let go is
//! `flow-gone`; a fleet's are `fleet` and `fleet-gone`. A check runs the
//! step's line in the repo through a login shell with `checkEnv()`
//! (canopy-core `check.rs`); `@gates` runs the repo's gates as a script,
//! and a step it checks may run each gate's line. Evidence, a fresh status
//! for the outcome, the tree's fingerprint before and after each run and a
//! branch's state are read here; a done flow on a branch hands its last
//! step's run to the landing queue (`LandingHub::hand_over`). A step's run
//! carries the flow's starter (`who`), and a flow with a loadout (`equip`)
//! gives each step its settings file, its `mcp.json` and servers and the
//! equip (`step_extras`, index.ts's `flowStepExtras`); those files, kept
//! under `flow-<id>` in `run-tools`, go once the flow is done, failed or
//! let go. The evaluator and the judge are the server's gateway (`jev.rs`)
//! where a gateway key is set and none where it is not, as index.ts hands
//! them out. A change also reaches the incubator (`keeper.rs`), which
//! follows its stages' flows; a seed's `@pick-check` asks it what it would
//! refuse, and a judge's evidence in a seed has its answers.md put back
//! from the incubator's own record. The coordinator's hub hears a flow's
//! change from the ordered hook task (`branches.rs`, `Change::Flow`), where
//! `on_change` queues it, since the engine calls `on_change` with its lock
//! held and a turn of the hub may be waiting for that lock (the hub starts
//! a card's flow inside one). The hub reads a flow from `seen`. Left out of
//! a change, since it does not run here: tailchan's card.
//!
//! Records are written through `FlowFiles` only while this server holds
//! the flows lock (`keep`, called from `AppState::keep_flows` once the lock
//! is taken), and the flows the last server left come back there, before
//! the trigger engine takes its events. An incubator seed's flow (a stage)
//! comes back with the others, its steps held to a stage's rule (yolo off,
//! no extra flags), and the incubator takes its sprouts back after them. A
//! flow with a loadout that is no live card's comes back as the Bun server
//! brings it back: a step that names no profile runs on Claude Code with
//! the loadout's model, effort and provider (`equip_agent`). The record on
//! disk does not say whose flow it was: the Bun server knows a card's flow
//! only by a live coordinator whose task names it, and no coordinator
//! outlives a restart, so `card_flow` finds none at a start and every flow
//! with a loadout comes back. A card's flow that a live coordinator names
//! would be left on disk untouched, and while one is, `GET /api/flows`
//! answers 501. A stop lets go of the records first (`detach`), then stops
//! every flow, as index.ts's stop does.
//!
//! Each route, and which way it goes:
//! - `GET /api/flows` and `/api/fleets`: the engine's lists (501 while a
//!   record is left, above). `DELETE /api/flows?id=` and `/api/fleet?id=`
//!   dismiss; `POST /api/flows/resume`, `/pickup`, `/stop` and
//!   `/api/fleet/stop` answer as there. A pickup's refusals read the
//!   landing queue's entry and record, whether a writer works on the
//!   branch (a live run, a flow, or a start `BranchStarts` reports) and
//!   whether the PR watch holds it (`BranchStarts::prs_holds`).
//! - `POST /api/repos/flow?id=` and `POST /api/fleet` start a workflow with
//!   the repo's committed modes, after the Bun server's refusals. A step
//!   runs on the harness its route names: Claude Code, codex or
//!   Antigravity (`runs.rs`). They answer 501 where a step needs a part
//!   canopy-server does not have: a modes file that is not JSON
//!   (JavaScriptCore's words are not copied).
//! - `GET /api/repos/workflows?id=`: the repo's workflows with each one's
//!   graph under its committed modes, 501 for a modes file that is not
//!   JSON.
//!
//! Everything the flows hub and the trigger engine need of runs on a
//! branch of their own goes through `BranchStarts`, named after the
//! TypeScript functions they stand for; canopy-server hands in
//! `branches.rs`'s `ServerStarts`. An implementation must:
//! - `unported(repo)`: the part of a branch start in `repo` this port does
//!   not have, or None. A trigger event's start asks it after every check
//!   the Bun server makes before its branch, and answers
//!   `StartOutcome::Waits` when it names one (the event stays queued,
//!   `/api/triggers` answers 501 while it does, and the landing hub stops
//!   answering, since the Bun server's would hold the run).
//! - `with_branch_start(repo_id, job)`: `withBranchStart` in index.ts: run
//!   `job` once every branch start queued before it on that repo is done,
//!   one at a time per repo, in the order asked, the same queue a group and
//!   a branch run's start take.
//! - `start_branch_run(args)`: `startBranchRun(state, repo, action, note,
//!   agent, by, pr, spec, extras, work, valid)`, all of it: the slot check,
//!   the governor, the work item, `cutBranch`, `valid()` before the start
//!   and again after the setup line, `runner.start`, and on a failure the
//!   item closed as dropped and the tree removed. A full repo answers
//!   `BranchRefusal::SlotsFull`, a held start `CapacityHeld`, an HttpError
//!   `Http(status, message)`, anything else `Error`. Ok is the run as JSON.
//! - `mint_work(work, repo_id)`: `state.work.mint({ ...work, repos:
//!   [repoId] })`, the new item's id. `close_work(id, end, text)`:
//!   `state.work.close`.
//! - `cut_branch(repo, note, pr, work, from)`: `cutBranch(repo, note, pr,
//!   work, state.warm, from)`: the branch and worktree made, answered as
//!   the flow engine's `BranchStart` (the branch as `RunBranch` JSON in the
//!   TypeScript's key order, the startup note, the setup line as
//!   `prepare`). Its HttpErrors as `Http(status, message)`.
//! - `branch_busy(origin)`: the part of `branchBusy` this hub cannot see: a
//!   start marked on the branch (`state.branchStarting`). The runs on it,
//!   live or being resumed by the stall watchdog (stalls.rs), and the flows
//!   on it are added here (`FlowsHub::branch_busy`, which is the server's
//!   one `branchBusy`).
//! - `prs_holds(origin)`: `state.prs.holds(origin)`.
//! - `start_branch_fix(rec, reason, note, queue_line, priority)`:
//!   `startingOn(state, rec.id, () => startBranchFix(state, rec, reason,
//!   note, queueLine, { priority }))`, the run as JSON.

use axum::Extension;
use axum::Router;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use canopy_core::actions::ActionSpec;
use canopy_core::builtincheck::{builtin_check, is_builtin_check};
use canopy_core::check::{gate_tools, gates_check, run_check};
use canopy_core::flow::{
    BoxFuture, BranchStart as FlowBranch, CheckResult, Flow, FlowChoice, FlowHooks, FlowWords,
    Flows, StartOpts, StepAgent, fleet_skip_reason, is_request_id,
};
use canopy_core::flowmodes::{MODES_NOT_JSON, apply_modes};
use canopy_core::flowstore::{FlowFiles, load_flow_records};
use canopy_core::gates::GATES_CHECK;
use canopy_core::js::truthy;
use canopy_core::pathx::join;
use canopy_core::route::{AgentScope, LaunchPick, Routing, resolve_agent, resolve_claude};
use canopy_core::runner::Runner;
use canopy_core::types::{Repo, is_flow_active};
use canopy_core::workflow::unattended_refusal;
use canopy_core::workflows::{bundled_dir, find_workflow, load_workflows, read_flow_modes};
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use tokio::sync::broadcast;

use crate::app::AppState;
use crate::gate::GateCaller;
use crate::routes::{BodyRefusal, bun_json, not_ported};
use crate::triggers::{StartOutcome, TriggerError, Triggers, Valid};

/* ---------- branch runs ---------- */

/// Why a branch start was refused, by the TypeScript's error class.
#[derive(Debug, Clone, PartialEq)]
pub enum BranchRefusal {
    /// `SlotsFullError`: the repo's branch slots are full; a trigger waits
    SlotsFull(String),
    /// `CapacityHeldError`: the governor holds it; a trigger waits
    CapacityHeld(String),
    /// an `HttpError` with its status
    Http(u16, String),
    /// any other error
    Error(String),
}

impl BranchRefusal {
    pub fn message(&self) -> String {
        match self {
            BranchRefusal::SlotsFull(m)
            | BranchRefusal::CapacityHeld(m)
            | BranchRefusal::Http(_, m)
            | BranchRefusal::Error(m) => m.clone(),
        }
    }
}

/// `startBranchRun`'s arguments, by name, for the implementation to read.
pub struct BranchRunArgs {
    pub repo: Repo,
    pub action: String,
    pub note: String,
    /// the run's settings (`AgentSettings` as JSON)
    pub agent: Value,
    pub by: Option<String>,
    pub pr: bool,
    pub spec: ActionSpec,
    /// `extras.priority`; None for interactive
    pub priority: Option<String>,
    /// `WorkStart`: `{ title, from }`
    pub work: Value,
    pub valid: Option<Valid>,
}

/// The job `with_branch_start` runs in its turn.
pub type BranchJob =
    Box<dyn FnOnce() -> BoxFuture<Result<StartOutcome, TriggerError>> + Send + 'static>;

/// What the flows hub and the trigger engine need of branch runs (the
/// module header says what an implementation must do).
pub trait BranchStarts: Send + Sync {
    fn unported(&self, repo: &Repo) -> Option<String>;
    fn with_branch_start(
        &self,
        repo_id: &str,
        job: BranchJob,
    ) -> BoxFuture<Result<StartOutcome, TriggerError>>;
    fn start_branch_run(&self, args: BranchRunArgs) -> BoxFuture<Result<Value, BranchRefusal>>;
    fn mint_work(&self, work: Value, repo_id: &str) -> Result<String, String>;
    fn close_work(&self, id: &str, end: &str, text: &str);
    fn cut_branch(
        &self,
        repo: Repo,
        note: String,
        pr: bool,
        work: String,
        from: Option<String>,
    ) -> BoxFuture<Result<FlowBranch, BranchRefusal>>;
    fn branch_busy(&self, origin: &str) -> bool;
    fn prs_holds(&self, origin: &str) -> bool;
    fn start_branch_fix(
        &self,
        rec: Value,
        reason: String,
        note: String,
        queue_line: bool,
        priority: Option<String>,
    ) -> BoxFuture<Result<Value, BranchRefusal>>;
}

/* ---------- the hub ---------- */

/// The flows as their last frame left them, in the order first seen: what
/// the runner's `workflow` option, the trigger engine and the branch starts
/// (`branches.rs`'s `FlowBranches`) read without the engine's lock, since
/// they are asked inside the engine's own hooks.
#[derive(Clone, Default)]
pub struct Seen(Arc<Mutex<Vec<Flow>>>);

impl Seen {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Flow>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn put(&self, flow: &Flow) {
        let id = flow.get("id").cloned();
        let mut all = self.lock();
        match all.iter_mut().find(|f| f.get("id") == id.as_ref()) {
            Some(slot) => *slot = flow.clone(),
            None => all.push(flow.clone()),
        }
    }
    /// a flow taken back without a change, unless a frame came first
    fn add(&self, flow: &Flow) {
        let id = flow.get("id").cloned();
        let mut all = self.lock();
        if !all.iter().any(|f| f.get("id") == id.as_ref()) {
            all.push(flow.clone());
        }
    }
    fn drop_id(&self, id: &str) {
        self.lock()
            .retain(|f| f.get("id").and_then(Value::as_str) != Some(id));
    }
    /// `activeFor(repoId)?.verb`: the flow going in the repo's checkout
    pub fn verb_for(&self, repo_id: &str) -> Option<String> {
        self.lock()
            .iter()
            .find(|f| {
                f.get("repoId").and_then(Value::as_str) == Some(repo_id)
                    && !f.contains_key("branch")
                    && is_flow_active(f)
            })
            .and_then(|f| f.get("verb").and_then(Value::as_str).map(String::from))
    }
    /// one flow as its last frame left it, for the coordinator hub's cards
    pub fn get(&self, id: &str) -> Option<Flow> {
        self.lock()
            .iter()
            .find(|f| f.get("id").and_then(Value::as_str) == Some(id))
            .cloned()
    }
    pub fn known(&self, id: &str) -> bool {
        self.lock()
            .iter()
            .any(|f| f.get("id").and_then(Value::as_str) == Some(id))
    }
    /// Whether a flow as last sent matches `pick`.
    pub fn any(&self, pick: impl Fn(&Flow) -> bool) -> bool {
        self.lock().iter().any(pick)
    }
}

/// The flows hub.
pub struct FlowsHub {
    pub flows: Flows,
    /// the server's one ordered hook task, which hands the engine every
    /// change of the runner's (`branches.rs`)
    pub hooks: Arc<crate::branches::HookQueue>,
    pub runner: Runner,
    pub seen: Seen,
    pub branches: Arc<dyn BranchStarts>,
    /// the stall watchdog, whose resumes count as writers on their branch
    pub stalls: OnceLock<Arc<crate::stalls::StallHub>>,
    files: Arc<Mutex<Option<FlowFiles>>>,
    /// records left on disk, not taken back (the header says which)
    left: Mutex<Vec<String>>,
    root: String,
    config_dir: String,
}

/// What the hub is made of.
pub struct FlowsSetup {
    pub root: String,
    pub config_dir: String,
    pub runner: Runner,
    pub events: broadcast::Sender<String>,
    pub triggers: Arc<Triggers>,
    pub landing: Arc<crate::landing::LandingHub>,
    pub me: Arc<OnceLock<Weak<AppState>>>,
    /// the ordered hook task the runner's changes reach the engine on
    pub hooks: Arc<crate::branches::HookQueue>,
    /// the branch starts (`branches::ServerStarts`)
    pub branches: Arc<dyn BranchStarts>,
    /// Jev where a gateway key is set: the verdict and judge gates' answers
    pub jev: Option<Arc<crate::jev::Gateway>>,
}

fn words() -> FlowWords {
    FlowWords {
        later_priority: |p| canopy_core::capacity::later_priority(p).to_string(),
        limited_words: |l, now| {
            canopy_core::capacity::limited_words(
                l.and_then(canopy_core::capacity::Limited::from_value)
                    .as_ref(),
                now as f64,
            )
        },
        capacity_held_error: canopy_core::capacity::CAPACITY_HELD_ERROR,
        run_title: |r| {
            let s = |k: &str| r.get(k).and_then(Value::as_str);
            canopy_core::runname::title_of(
                s("name"),
                s("note").unwrap_or(""),
                s("verb").unwrap_or(""),
            )
        },
    }
}

fn send(events: &broadcast::Sender<String>, frame: Value) {
    let _ = events.send(frame.to_string());
}

/// `checkEnv()` with the step's own limit: a step's check line in its repo.
/// A seed's shell check routes through `StageRuntime::run_seed_check` so it runs in
/// the stages container (or unisolated / away) and holds the seed busy.
async fn step_check(
    state: Option<Arc<AppState>>,
    repo: Repo,
    line: String,
    signal: canopy_core::exec::AbortSignal,
    timeout: Option<u64>,
) -> CheckResult {
    let Some(state) = state else {
        return CheckResult {
            exit: 1,
            output: "server stopped".into(),
            away: false,
        };
    };
    let mut command = line;
    if command == GATES_CHECK {
        match gates_check(&repo.path).await {
            Ok(script) => command = script,
            Err(r) => return r,
        }
    }
    if is_builtin_check(&command) {
        // a pick is asked of the incubator once its files pass: a host this
        // backend cannot deploy, a seed rebuilt for another source, or what
        // the forge says of the target or the license
        let seed = repo.path.clone();
        return builtin_check(&command, repo.path.as_ref(), |pick| async move {
            let keeper = &state.inc_keeper.inc;
            Ok(keeper
                .would_refuse(&seed, &pick.to_value())
                .await
                .flatten())
        })
        .await;
    }
    if canopy_core::scan::is_seed_path(&state.root, &repo.path) {
        return state
            .stages
            .run_seed_check(&repo.path, &command, signal, timeout)
            .await;
    }
    run_check(
        &repo.path,
        &command,
        false,
        crate::repohealth::check_env(),
        Some(signal),
        timeout,
    )
    .await
}

impl FlowsHub {
    /// The engine on the runner, with index.ts's hooks. Made inside the
    /// tokio runtime, before the server is served.
    pub fn new(s: FlowsSetup) -> Arc<FlowsHub> {
        let seen = Seen::default();
        let files: Arc<Mutex<Option<FlowFiles>>> = Arc::default();
        let (ev1, ev2, ev3, ev4) = (
            s.events.clone(),
            s.events.clone(),
            s.events.clone(),
            s.events.clone(),
        );
        let (seen1, seen2) = (seen.clone(), seen.clone());
        let triggers = s.triggers.clone();
        let me_touch = s.me.clone();
        let me_status = s.me.clone();
        let (save_files, forget_files) = (files.clone(), files.clone());
        let landing = s.landing.clone();
        let runner_for_end = s.runner.clone();
        let tools = crate::runtools::tools_dir(&s.config_dir);
        let (ended_tools, gone_tools, step_tools) = (tools.clone(), tools.clone(), tools);
        let coord_hooks = s.hooks.clone();
        let hooks = FlowHooks {
            on_change: Box::new(move |flow| {
                seen1.put(flow);
                send(&ev1, json!({ "type": "flow", "flow": flow }));
                // a flow's loadout files live until it ends for good; a
                // stopped one may be picked up
                if flow.get("equip").is_some()
                    && matches!(
                        flow.get("status").and_then(Value::as_str),
                        Some("done" | "failed")
                    )
                    && let Some(id) = flow.get("id").and_then(Value::as_str)
                {
                    drop_flow_tools(&ended_tools, id);
                }
                if let Some(st) = me_touch.get().and_then(Weak::upgrade) {
                    if let Some(cap) = st.capacity.get() {
                        cap.touch();
                    }
                    if let Some(repo_id) = flow.get("repoId").and_then(Value::as_str) {
                        st.groups.recheck(repo_id);
                    }
                    // a stage's flow moved: the incubator takes it in
                    st.inc_keeper.inc.on_flow(&Value::Object(flow.clone()));
                }
                triggers.on_flow(&Value::Object(flow.clone()));
                // the coordinator hub's cards, on the ordered task: this
                // hook runs with the engine's lock held
                coord_hooks.send(crate::branches::Change::Flow(Value::Object(flow.clone())));
            }),
            on_gone: Box::new(move |id| {
                seen2.drop_id(id);
                send(&ev2, json!({ "type": "flow-gone", "id": id }));
                drop_flow_tools(&gone_tools, id);
            }),
            on_fleet: Box::new(move |fleet| send(&ev3, json!({ "type": "fleet", "fleet": fleet }))),
            on_fleet_gone: Box::new(move |id| {
                send(&ev4, json!({ "type": "fleet-gone", "id": id }));
            }),
            check: Box::new({
                let me = s.me.clone();
                move |repo, line, signal, timeout| {
                    Box::pin(step_check(
                        me.get().and_then(Weak::upgrade),
                        repo.clone(),
                        line.to_string(),
                        signal,
                        timeout,
                    ))
                }
            }),
            check_tools: Some(Box::new(|repo, line| {
                if line != GATES_CHECK {
                    return None;
                }
                let path = repo.path.clone();
                Some(Box::pin(async move { Ok(gate_tools(&path).await) }))
            })),
            evaluator: s.jev.as_ref().map(|jev| jev.verdict_hook()),
            judge: s.jev.as_ref().map(|jev| jev.judge_hook()),
            // a seed's answers.md is canopy's record, built at the gate from
            // its own store; the seed's copy is a summary any stage could
            // have written over
            evidence: Some(Box::new({
                let me = s.me.clone();
                move |repo, paths| {
                    let (path, paths, me) = (repo.path.clone(), paths.to_vec(), me.clone());
                    Box::pin(async move {
                        let files = canopy_core::evidence::read_evidence(&path, &paths).await?;
                        let Some(st) = me.get().and_then(Weak::upgrade) else {
                            return Ok(files);
                        };
                        let answers = canopy_core::sprout::ANSWERS_FILE;
                        if !canopy_core::scan::is_seed_path(&st.root, &path)
                            || !paths.iter().any(|p| p == answers)
                        {
                            return Ok(files);
                        }
                        let stored = st.inc_keeper.inc.answers_evidence(&path).await?.flatten();
                        Ok(canopy_core::sprout::with_stored_answers(
                            files,
                            stored.as_deref(),
                        ))
                    })
                }
            })),
            status: Some(Box::new(move |repo_id| {
                let me = me_status.clone();
                let repo_id = repo_id.to_string();
                Box::pin(async move {
                    let Some(st) = me.get().and_then(Weak::upgrade) else {
                        return Ok(None);
                    };
                    let seed = st
                        .result
                        .read()
                        .await
                        .repos
                        .iter()
                        .find(|r| {
                            r.id == repo_id && canopy_core::scan::is_seed_path(&st.root, &r.path)
                        })
                        .map(|r| r.path.clone());
                    if let Some(path) = seed {
                        st.runs.runner.when_quiet(&path, None).await;
                    }
                    Ok(crate::runs::fresh_status(&st, &repo_id).await)
                })
            })),
            fingerprint: Some(Box::new(|repo| {
                let path = repo.path.clone();
                Box::pin(async move {
                    if canopy_core::seedgit::seed_busy(&path) {
                        return Ok(None);
                    }
                    let opts = canopy_core::git::StatusOptions::default();
                    Ok(canopy_core::git::get_status(&path, &opts)
                        .await
                        .ok()
                        .map(|st| canopy_core::types::status_fingerprint(Some(&st))))
                })
            })),
            now: None,
            stop_grace_ms: None,
            quiet_wait_ms: None,
            quiet_poll_ms: None,
            save: Some(Box::new(move |rec| {
                if let Some(f) = save_files
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                {
                    f.save(rec);
                }
            })),
            forget: Some(Box::new(move |id| {
                if let Some(f) = forget_files
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                {
                    f.forget(id);
                }
            })),
            branch_state: Some(Box::new(|b| {
                let b = Value::Object(b.clone());
                Box::pin(async move { Ok(crate::landing::state_of(&b).await.to_string()) })
            })),
            on_branch_end: Some(Box::new(move |flow, run_id, released| {
                let run = run_id
                    .and_then(|id| runner_for_end.get(id))
                    .and_then(|r| serde_json::to_value(r).ok())
                    .or_else(|| released.cloned());
                let (Some(mut run), Some(branch)) = (run, flow.get("branch").cloned()) else {
                    let id = flow.get("id").and_then(Value::as_str).unwrap_or("");
                    let on = flow
                        .get("branch")
                        .and_then(|b| b.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("no branch");
                    eprintln!("flows: {id} ended on {on} with no run to hand the branch over by");
                    return;
                };
                if let Some(m) = run.as_object_mut() {
                    m.insert("branch".into(), branch);
                }
                let landing = landing.clone();
                tokio::spawn(async move { landing.hand_over(&run).await });
            })),
            step_extras: Some(Box::new(move |flow, step, agent| {
                flow_step_extras(&step_tools, flow, step, agent)
            })),
        };
        let runner_dyn: Arc<dyn canopy_core::flow::FlowRunner> = Arc::new(s.runner.clone());
        let flows = Flows::new(runner_dyn, hooks, words());
        Arc::new(FlowsHub {
            flows,
            hooks: s.hooks,
            runner: s.runner,
            seen,
            branches: s.branches,
            stalls: OnceLock::new(),
            files,
            left: Mutex::new(vec![]),
            root: s.root,
            config_dir: s.config_dir,
        })
    }

    /// Takes the records for this server, now that it holds the flows lock:
    /// they are written from here on, and the flows the last server left
    /// come back, each step agent read from the config as it stands now.
    /// `raw` is that config, read by the server the way a fresh flow's is.
    pub async fn keep(&self, repos: Vec<Repo>, raw: Value) {
        let dir = join(&self.config_dir, "flows");
        *self.files.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(FlowFiles::new(&self.root, &dir));
        let (root, at) = (self.root.clone(), dir.clone());
        let records = tokio::task::spawn_blocking(move || load_flow_records(&root, &at))
            .await
            .unwrap_or_default();
        let mut back = vec![];
        let mut left = vec![];
        for rec in records {
            let id = rec["flow"]["id"].as_str().unwrap_or("").to_string();
            if card_flow(&self.runner.list(), &id) {
                left.push(id);
            } else {
                back.push(rec);
            }
        }
        *self.left.lock().unwrap_or_else(|e| e.into_inner()) = left;
        self.settled().await;
        self.flows.restore(
            back,
            &|path| repos.iter().find(|r| r.path == path).cloned(),
            // a seed's flow is an incubator stage, held to the same rule as
            // a fresh one
            &|repo, flow| {
                let agent = restored_step_agent(&raw, &repo.path, flow.get("equip"));
                if canopy_core::scan::is_seed_path(&self.root, &repo.path) {
                    crate::keeper::stage_agent(agent)
                } else {
                    agent
                }
            },
        );
        self.flows.when_started(None).await;
        for f in self.flows.list() {
            self.seen.add(&f);
        }
    }

    /// Once the ordered hook task has handed the engine every change of the
    /// runner's made so far, as the TypeScript's engine hears each inside
    /// the change.
    pub async fn settled(&self) {
        self.hooks.drained().await;
    }

    /// Stops writing records, as a server on its way down does before it
    /// stops every flow, so they keep what was running for the next server,
    /// and waits for the writes already asked for.
    pub async fn detach(&self) {
        self.flows.detach();
        let files = self.files.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(f) = files {
            f.idle().await;
        }
    }

    /// Whether a record is left on disk that this port does not take back.
    pub fn leaves_records(&self) -> bool {
        !self
            .left
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    /// `branchBusy(state, origin)`: a writer on the branch, or one about
    /// to start there.
    pub fn branch_busy(&self, origin: &str) -> bool {
        if self.branches.branch_busy(origin) {
            return true;
        }
        let resuming = |id: &str| self.stalls.get().is_some_and(|s| s.starting(id));
        if self.runner.list().iter().any(|r| {
            r.branch.as_ref().is_some_and(|b| b.origin == origin) && (r.active() || resuming(&r.id))
        }) {
            return true;
        }
        self.flows.list().iter().any(|f| {
            is_flow_active(f)
                && f.get("branch")
                    .and_then(|b| b.get("origin"))
                    .and_then(Value::as_str)
                    == Some(origin)
        })
    }

    /// `branchSlotsTaken`: the repo's branch runs outside a flow, and each
    /// branch flow from its start to its end, each origin once.
    pub fn branch_slots_taken(&self, repo_id: &str) -> usize {
        let mut origins: Vec<String> = self
            .runner
            .branch_runs_for(repo_id)
            .into_iter()
            .filter_map(|r| r.branch.filter(|b| !b.held).map(|b| b.origin))
            .collect();
        for f in self.flows.list() {
            if f.get("repoId").and_then(Value::as_str) == Some(repo_id)
                && is_flow_active(&f)
                && let Some(o) = f
                    .get("branch")
                    .and_then(|b| b.get("origin"))
                    .and_then(Value::as_str)
            {
                origins.push(o.to_string());
            }
        }
        origins.sort();
        origins.dedup();
        origins.len()
    }

    /// `flowPickupRefusal`: why a stopped branch flow may not be picked up
    /// now, or None.
    pub fn pickup_refusal(&self, landing: &crate::landing::LandingHub, id: &str) -> Option<String> {
        let flow = self.flows.get(id)?;
        let branch = flow.get("branch")?;
        if flow.get("status").and_then(Value::as_str) != Some("stopped") {
            return None;
        }
        let own = branch.get("origin").and_then(Value::as_str).unwrap_or("");
        let origin = landing
            .record(own)
            .and_then(|r| r.get("id").and_then(Value::as_str).map(String::from))
            .unwrap_or_else(|| own.to_string());
        let info = landing.info();
        let entry = info["entries"]
            .as_array()
            .and_then(|l| l.iter().find(|e| e["id"].as_str() == Some(origin.as_str())))
            .cloned();
        canopy_core::landing::pickup_refusal(
            entry.as_ref(),
            self.branch_busy(&origin),
            self.branches.prs_holds(&origin),
        )
    }
}

/* ---------- a flow with a loadout ---------- */

/// Whether a flow is a coordinator card's, which this port leaves on disk
/// for the coordinator's own port. The Bun server tells one only by a live
/// coordinator whose task names the flow (`CoordinatorHub.followFlow` reads
/// `tasks[].flow` off the coordinate run); the flow's record carries the
/// same `equip` as any other flow with a loadout and no word of its card.
/// No coordinator outlives a restart, so this answers false at a start.
pub fn card_flow(runs: &[canopy_core::runtypes::Run], flow_id: &str) -> bool {
    runs.iter().any(|r| {
        r.action == "coordinate"
            && r.tasks.as_ref().is_some_and(|tasks| {
                tasks
                    .iter()
                    .any(|t| t.get("flow").and_then(Value::as_str) == Some(flow_id))
            })
    })
}

/// `dropFlowTools`: removes a flow's settings file and `mcp.json`, kept
/// under `flow-<id>`; nothing for a flow that has none.
fn drop_flow_tools(dir: &str, flow_id: &str) {
    let id = crate::runtools::flow_tools_id(flow_id);
    let _ = crate::runtools::remove_mcp_config(&id, dir);
    let _ = crate::runtools::remove_run_settings(&id, dir);
}

/// `flowStepExtras`: what every step of a flow with a loadout starts with
/// (FR-065): the flow's own settings file, its `mcp.json` and servers when
/// the loadout has any, and the equip. A step that names a profile runs on
/// that profile's model and effort, so its equip reads them. Each step's
/// run is its flow's starter's (FR-074). Read off the flow and the step's
/// agent alone, so a restart's step and a pick-up's get them too.
pub fn flow_step_extras(
    dir: &str,
    flow: &Map<String, Value>,
    step: &Map<String, Value>,
    agent: &Value,
) -> Option<Map<String, Value>> {
    let mut m = Map::new();
    if let Some(who) = flow.get("who").and_then(Value::as_str).filter(|w| !w.is_empty()) {
        m.insert("who".into(), json!(who));
    }
    let Some(equip) = flow.get("equip").filter(|e| e.is_object()) else {
        return (!m.is_empty()).then_some(m);
    };
    let id = crate::runtools::flow_tools_id(flow.get("id").and_then(Value::as_str).unwrap_or(""));
    m.insert(
        "settings".into(),
        json!(crate::runtools::settings_path(&id, dir)),
    );
    let mut own = equip.clone();
    if canopy_core::js::truthy(step.get("profile")) {
        for key in ["model", "effort"] {
            match agent.get(key) {
                Some(v) => own[key] = v.clone(),
                None => {
                    own.as_object_mut().map(|o| o.remove(key));
                }
            }
        }
    }
    m.insert("equip".into(), own);
    let servers = equip.get("mcp").and_then(Value::as_array).cloned().unwrap_or_default();
    if !servers.is_empty() {
        m.insert(
            "mcpConfig".into(),
            json!(crate::runtools::mcp_config_path(&id, dir)),
        );
        m.insert("servers".into(), Value::Array(servers));
    }
    Some(m)
}

/// `equipAgent`: a step that names no profile in a flow with a loadout,
/// after a restart: the route's agent with the loadout's model and effort on
/// Claude Code, as the loadout's plan made it at the flow's start (the
/// route's provider dropped, and its extra flags when the route is on
/// another harness). The loadout's provider beats the route's (FR-069).
pub fn equip_agent(routed: &Value, equip: &Value) -> Value {
    let mut out = routed.as_object().cloned().unwrap_or_default();
    let claude = out.get("harness").and_then(Value::as_str) == Some("claude");
    if !claude {
        out.remove("provider");
        out.insert("extra".into(), json!(""));
    }
    out.insert("harness".into(), json!("claude"));
    for key in ["model", "effort"] {
        match equip.get(key) {
            Some(v) => out.insert(key.into(), v.clone()),
            None => out.remove(key),
        };
    }
    if let Some(p) = equip.get("provider").filter(|p| canopy_core::js::truthy(Some(p))) {
        out.insert("provider".into(), p.clone());
    }
    Value::Object(out)
}

/// Why a card's flow is Claude Code's, listed with a route layer it passes over.
const CARD_FLOW_CLAUDE: &str = "a card's flow needs Claude Code";

/// The step agent of a flow taken back at a start: `step_agent_for`, and for
/// a flow with a loadout the loadout's model on a step that names no
/// profile.
fn restored_step_agent(raw: &Value, path: &str, equip: Option<&Value>) -> StepAgent {
    let plain = step_agent_for(raw, path);
    let Some(equip) = equip.filter(|e| e.is_object()).cloned() else {
        return plain;
    };
    let routing = Routing::from_config(raw);
    let path = path.to_string();
    Arc::new(move |profile, workflow, role| {
        if profile.is_some_and(|p| !p.is_empty()) {
            return plain(profile, workflow, role);
        }
        let scope = (!workflow.is_empty()).then(|| AgentScope {
            kind: "workflow".into(),
            name: workflow.to_string(),
        });
        let routed = if role == "job" {
            claude_step_agent(&routing, &path, None, scope.as_ref(), CARD_FLOW_CLAUDE)
        } else {
            let role = if role.is_empty() { "flow" } else { role };
            resolve_agent(&routing, &path, role, None, scope.as_ref()).settings
        };
        Ok(equip_agent(&routed, &equip))
    })
}

/* ---------- step agents and starts ---------- */

/// `stepAgentFor(cfg, path, profile, workflow, role)`: the step's own
/// profile as the explicit pick, else the repo's flow route; a trigger's or
/// a card's flow (role `job`) is Claude Code's.
pub fn step_agent_for(raw: &Value, path: &str) -> StepAgent {
    let routing = Routing::from_config(raw);
    let path = path.to_string();
    Arc::new(move |profile, workflow, role| {
        let scope = (!workflow.is_empty()).then(|| AgentScope {
            kind: "workflow".into(),
            name: workflow.to_string(),
        });
        let pick = profile.map(|p| LaunchPick::Profile(p.to_string()));
        if role != "job" {
            return Ok(
                resolve_agent(&routing, &path, "flow", pick.as_ref(), scope.as_ref()).settings,
            );
        }
        let agent = claude_step_agent(
            &routing,
            &path,
            profile,
            scope.as_ref(),
            "a trigger workflow needs Claude Code",
        );
        let harness = agent
            .get("harness")
            .and_then(Value::as_str)
            .unwrap_or("claude");
        if harness != "claude" {
            return Err(format!(
                "profile {} runs {harness}; a trigger workflow needs Claude Code",
                profile.unwrap_or("")
            ));
        }
        Ok(agent)
    })
}

/// `claudeStepAgent`: a job-route step only Claude Code runs.
pub fn claude_step_agent(
    routing: &Routing,
    path: &str,
    profile: Option<&str>,
    scope: Option<&AgentScope>,
    why: &str,
) -> Value {
    match profile {
        Some(p) => {
            resolve_agent(
                routing,
                path,
                "job",
                Some(&LaunchPick::Profile(p.into())),
                scope,
            )
            .settings
        }
        None => resolve_claude(routing, path, "job", why, scope).settings,
    }
}

/// `hasProfile(agentRoutes(cfg).profiles, name)`
pub fn has_profile(raw: &Value, name: &str) -> bool {
    Routing::from_config(raw).routes()["profiles"]
        .as_object()
        .is_some_and(|p| p.contains_key(name))
}

/// `stepProfileRefusal`: a step naming a profile this backend has not got.
pub(crate) fn step_profile_refusal(raw: &Value, wf: &Value) -> Option<String> {
    let step = steps(wf).iter().find(|s| {
        s.get("agent")
            .and_then(Value::as_str)
            .is_some_and(|a| !a.is_empty() && !has_profile(raw, a))
    })?;
    Some(format!(
        "step {} of {} names agent profile {}, which this backend does not have",
        step["name"].as_str().unwrap_or(""),
        wf["name"].as_str().unwrap_or(""),
        step["agent"].as_str().unwrap_or("")
    ))
}

fn steps(wf: &Value) -> &[Value] {
    wf.get("steps")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// `harnessRefusal`: a harness this backend lacks, in the words the page
/// shows ("codex is not installed on mini"); none for a repo on another
/// host. The one check a run, a fix, a flow's steps and a trigger's make
/// (`needHarness`).
pub fn harness_refusal(s: &AppState, raw: &Value, harness: &str, path: &str) -> Option<String> {
    if canopy_core::host::parse_locator(path).host.is_some() {
        return None;
    }
    let installed = s.backend()["harnesses"]
        .as_array()
        .is_some_and(|a| a.iter().any(|h| h.as_str() == Some(harness)));
    if installed {
        return None;
    }
    let me = canopy_core::backends::self_name(
        canopy_core::backends::config_self(raw).as_deref(),
        &s.hostname,
    );
    Some(format!("{harness} is not installed on {me}"))
}

/// `needStepHarnesses`: every harness a workflow's steps would start on
/// for these repos is installed here.
pub(crate) fn step_harness_refusal(
    s: &AppState,
    raw: &Value,
    wf: &Value,
    paths: &[String],
) -> Option<String> {
    let name = wf["name"].as_str().unwrap_or("");
    let mut needed: Vec<(String, String)> = vec![];
    for path in paths {
        let agent = step_agent_for(raw, path);
        for st in steps(wf).iter().filter(|st| truthy(st.get("body"))) {
            let Ok(a) = agent(st.get("agent").and_then(Value::as_str), name, "flow") else {
                continue;
            };
            let h = a
                .get("harness")
                .and_then(Value::as_str)
                .unwrap_or("claude")
                .to_string();
            match needed.iter_mut().find(|(x, _)| *x == h) {
                Some(slot) => slot.1 = path.clone(),
                None => needed.push((h, path.clone())),
            }
        }
    }
    needed
        .iter()
        .find_map(|(h, path)| harness_refusal(s, raw, h, path))
}

/// `withRepoModes`: the repo's committed modes laid over the workflow; a
/// seed supplies none. Err is the 400's words.
pub async fn with_repo_modes(repo: &Repo, wf: &Value) -> Result<Value, String> {
    if canopy_core::trigger::is_seed_repo_id(&repo.id) {
        return Ok(wf.clone());
    }
    let modes = read_flow_modes(&repo.path).await?;
    let (workflow, warnings) = apply_modes(wf, &modes);
    for w in warnings {
        eprintln!("workflows: {}: {w}", repo.name);
    }
    Ok(workflow)
}

/* ---------- routes ---------- */

fn refuse(status: u16, error: impl Into<String>) -> Response {
    bun_json(
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        json!({ "error": error.into() }),
    )
}

fn part_refusal(what: &str) -> Response {
    refuse(501, format!("{what} is not in the Rust port yet"))
}

fn query(uri: &Uri, key: &str) -> Option<String> {
    form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

/// `req.json()` unchecked. A body that is not JSON is Bun's 500 in
/// JavaScriptCore's words, which are not copied: 501.
fn json_body(body: &[u8]) -> Result<Value, Box<Response>> {
    match canopy_core::jsjson::parse(&String::from_utf8_lossy(body)) {
        Ok(Some(v)) => Ok(v),
        Ok(None) => Err(Box::new(part_refusal(
            "a body that is not JSON (JavaScriptCore's words)",
        ))),
        Err(_) => Err(Box::new(part_refusal("a body serde cannot hold"))),
    }
}

fn field<'a>(b: &'a Value, k: &str) -> Option<&'a Value> {
    b.as_object().and_then(|m| m.get(k))
}

async fn repo_of(s: &AppState, uri: &Uri) -> Result<Repo, Box<Response>> {
    let id = query(uri, "id").unwrap_or_default();
    let found = s
        .result
        .read()
        .await
        .repos
        .iter()
        .find(|r| r.id == id)
        .cloned();
    found.ok_or_else(|| Box::new(refuse(404, format!("unknown repo: {id}"))))
}

fn priority_of(b: &Value) -> Result<Option<String>, Box<Response>> {
    match field(b, "priority") {
        None => Ok(None),
        Some(Value::String(p)) if ["interactive", "normal", "low"].contains(&p.as_str()) => {
            Ok(Some(p.clone()))
        }
        Some(_) => Err(Box::new(refuse(
            400,
            "priority must be interactive, normal or low",
        ))),
    }
}

fn hub_of(s: &AppState) -> &Arc<FlowsHub> {
    &s.flows
}

/// `GET /api/flows`, `DELETE /api/flows?id=`.
async fn flows_route(State(s): State<Arc<AppState>>, method: Method, uri: Uri) -> Response {
    let hub = hub_of(&s);
    hub.settled().await;
    match method {
        Method::GET => {
            if hub.leaves_records() {
                return not_ported(method, uri).await;
            }
            bun_json(StatusCode::OK, json!(hub.flows.list()))
        }
        Method::DELETE => match hub.flows.dismiss(&query(&uri, "id").unwrap_or_default()) {
            Ok(()) => bun_json(StatusCode::OK, json!({ "ok": true })),
            Err(e) => refuse(400, e),
        },
        _ => not_ported(method, uri).await,
    }
}

/// `POST /api/flows/resume`.
async fn resume_route(State(s): State<Arc<AppState>>, body: axum::body::Bytes) -> Response {
    let b = match json_body(&body) {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let id = field(&b, "id").and_then(Value::as_str);
    let choice = field(&b, "choice")
        .and_then(Value::as_str)
        .and_then(FlowChoice::parse);
    let (Some(id), Some(choice)) = (id, choice) else {
        return refuse(400, "missing flow id or choice");
    };
    let hub = hub_of(&s);
    hub.settled().await;
    match hub.flows.resume(id, choice) {
        Ok(f) => bun_json(StatusCode::OK, json!(f)),
        Err(e) => refuse(400, e),
    }
}

/// `POST /api/flows/pickup`.
async fn pickup_route(State(s): State<Arc<AppState>>, body: axum::body::Bytes) -> Response {
    let b = match crate::routes::object_body(&body) {
        Ok(b) => b,
        Err(BodyRefusal::Malformed) => return refuse(400, "malformed body"),
        Err(BodyRefusal::Unheld) => return part_refusal("a body serde cannot hold"),
    };
    let Some(id) = b.get("id").and_then(Value::as_str) else {
        return refuse(400, "missing flow id");
    };
    let hub = hub_of(&s);
    hub.settled().await;
    if let Some(refused) = hub.pickup_refusal(&s.landing, id) {
        return refuse(409, refused);
    }
    match hub.flows.pick_up(id) {
        Ok(f) => bun_json(StatusCode::OK, json!(f)),
        Err(e) => refuse(
            if e.starts_with("unknown flow") {
                404
            } else {
                409
            },
            e,
        ),
    }
}

/// `POST /api/flows/stop`.
async fn stop_route(State(s): State<Arc<AppState>>, body: axum::body::Bytes) -> Response {
    let b = match json_body(&body) {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let Some(id) = field(&b, "id").and_then(Value::as_str) else {
        return refuse(400, "missing flow id");
    };
    let hub = hub_of(&s);
    hub.settled().await;
    match hub.flows.stop(id) {
        Ok(f) => bun_json(StatusCode::OK, json!(f)),
        Err(e) => refuse(400, e),
    }
}

/// `GET /api/fleets`.
async fn fleets_route(State(s): State<Arc<AppState>>, method: Method, uri: Uri) -> Response {
    let hub = hub_of(&s);
    if hub.leaves_records() {
        return not_ported(method, uri).await;
    }
    bun_json(StatusCode::OK, json!(hub.flows.fleets()))
}

/// `POST /api/fleet`, `DELETE /api/fleet?id=`.
async fn fleet_route(
    State(s): State<Arc<AppState>>,
    method: Method,
    uri: Uri,
    body: axum::body::Bytes,
) -> Response {
    let hub = hub_of(&s).clone();
    hub.settled().await;
    if method == Method::DELETE {
        return match hub
            .flows
            .dismiss_fleet(&query(&uri, "id").unwrap_or_default())
        {
            Ok(()) => bun_json(StatusCode::OK, json!({ "ok": true })),
            Err(e) => refuse(400, e),
        };
    }
    if method != Method::POST {
        return not_ported(method, uri).await;
    }
    let b = match json_body(&body) {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let workflow = field(&b, "workflow").and_then(Value::as_str);
    let ids = field(&b, "ids").and_then(Value::as_array);
    let (Some(workflow), Some(ids)) = (workflow, ids) else {
        return refuse(400, "missing workflow or ids");
    };
    if !ids.iter().all(Value::is_string) {
        return refuse(400, "missing workflow or ids");
    }
    let request = match field(&b, "request") {
        None => None,
        Some(Value::String(r)) if is_request_id(r) => Some(r.clone()),
        Some(_) => return refuse(400, "request must be 32 hex digits"),
    };
    if let Some(r) = &request
        && let Some(again) = hub.flows.fleet_for_request(r)
    {
        for entry in again
            .get("repos")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(f) = entry["flowId"].as_str() {
                hub.flows.when_started(Some(f)).await;
            }
        }
        let id = again
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let now = hub.flows.get_fleet(&id).unwrap_or(again);
        return bun_json(StatusCode::OK, Value::Object(now));
    }
    let all = s.result.read().await.repos.clone();
    let repos: Vec<Repo> = ids
        .iter()
        .filter_map(|id| {
            all.iter()
                .find(|r| Some(r.id.as_str()) == id.as_str())
                .cloned()
        })
        .collect();
    if repos.is_empty() {
        return refuse(400, "no known repos in ids");
    }
    let (bundled, config_dir) = (bundled_dir(), s.config_dir.clone());
    let entries = tokio::task::spawn_blocking(move || load_workflows(&bundled, &config_dir, None))
        .await
        .unwrap_or_default();
    let Some(wf) = find_workflow(&entries, workflow).cloned() else {
        return refuse(400, format!("unknown workflow: {workflow}"));
    };
    if wf.get("listed") == Some(&Value::Bool(false)) {
        return refuse(
            400,
            format!(
                "{} runs only inside the incubator",
                wf["name"].as_str().unwrap_or("")
            ),
        );
    }
    let note = field(&b, "note")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if truthy(wf.get("noteRequired")) && canopy_core::pathx::js_trim(&note).is_empty() {
        return refuse(400, "this workflow needs a note");
    }
    let raw = match crate::routes::config(&s).await {
        Ok(raw) => raw,
        Err(e) => return e.into_response(),
    };
    if let Some(r) = step_profile_refusal(&raw, &wf) {
        return refuse(400, r);
    }
    let eligible: Vec<Repo> = repos
        .iter()
        .filter(|r| fleet_skip_reason(r, &wf).is_none())
        .cloned()
        .collect();
    let mut by_repo: Vec<(String, Result<Value, String>)> = vec![];
    for repo in &eligible {
        by_repo.push((repo.id.clone(), with_repo_modes(repo, &wf).await));
    }
    if by_repo.iter().any(|(_, r)| {
        r.as_ref()
            .err()
            .is_some_and(|e| e.starts_with(MODES_NOT_JSON))
    }) {
        return part_refusal("a modes file that is not JSON");
    }
    let runnable: Vec<String> = eligible
        .iter()
        .filter(|r| {
            let resolved = by_repo.iter().find(|(id, _)| *id == r.id).map(|(_, w)| w);
            match resolved {
                Some(Ok(w)) => unattended_refusal(w, "a fleet's run").is_none(),
                _ => false,
            }
        })
        .map(|r| r.path.clone())
        .collect();
    if let Some(why) = step_harness_refusal(&s, &raw, &wf, &runnable) {
        return refuse(400, why);
    }
    let fleet_raw = raw.clone();
    let wname = wf["name"].as_str().unwrap_or("").to_string();
    let agent_for: canopy_core::flow::FleetAgent = Arc::new(move |repo, profile| {
        step_agent_for(&fleet_raw, &repo.path)(profile, &wname, "flow")
    });
    let resolved = by_repo;
    let workflow_for: canopy_core::flow::WorkflowFor =
        Arc::new(
            move |repo| match resolved.iter().find(|(id, _)| *id == repo.id) {
                Some((_, Ok(w))) => Ok(w.clone()),
                Some((_, Err(e))) => Err(e.clone()),
                None => Err("not resolved".into()),
            },
        );
    let fleet = hub
        .flows
        .start_fleet(repos, wf, &note, agent_for, request, Some(workflow_for));
    for entry in fleet
        .get("repos")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(f) = entry["flowId"].as_str() {
            hub.flows.when_started(Some(f)).await;
        }
    }
    // the TypeScript answers its live fleet once its starts are made
    let id = fleet
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let now = hub.flows.get_fleet(&id).unwrap_or(fleet);
    bun_json(StatusCode::CREATED, Value::Object(now))
}

/// `POST /api/fleet/stop`.
async fn fleet_stop_route(State(s): State<Arc<AppState>>, body: axum::body::Bytes) -> Response {
    let b = match json_body(&body) {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let Some(id) = field(&b, "id").and_then(Value::as_str) else {
        return refuse(400, "missing fleet id");
    };
    let hub = hub_of(&s);
    hub.settled().await;
    match hub.flows.stop_fleet(id) {
        Ok(f) => bun_json(StatusCode::OK, Value::Object(f)),
        Err(e) => refuse(400, e),
    }
}

/// `byWhom`: the person a call is made by.
fn by_whom(c: &Option<Extension<GateCaller>>) -> String {
    c.as_ref()
        .and_then(|Extension(GateCaller(c, _))| c.as_ref())
        .and_then(|c| c.user.clone())
        .or_else(|| crate::actor::actor().map(|a| a.person))
        .unwrap_or_else(|| canopy_core::people::OWNER_ID.to_string())
}

/// `POST /api/repos/flow?id=`: a workflow on a repo's checkout.
async fn start_route(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
    body: axum::body::Bytes,
) -> Response {
    let repo = match repo_of(&s, &uri).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    if let Some(host) = &repo.host {
        return refuse(
            400,
            format!(
                "agent runs only work on this machine; {} is on {host}",
                repo.name
            ),
        );
    }
    let b = match json_body(&body) {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let Some(workflow) = field(&b, "workflow").and_then(Value::as_str) else {
        return refuse(400, "missing workflow");
    };
    let priority = match priority_of(&b) {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let request = match field(&b, "request") {
        None => None,
        Some(Value::String(r)) if is_request_id(r) => Some(r.clone()),
        Some(_) => return refuse(400, "request must be 32 hex digits"),
    };
    let hub = hub_of(&s).clone();
    hub.settled().await;
    if let Some(r) = &request
        && let Some(again) = hub.flows.for_request(r)
    {
        if again.get("repoId").and_then(Value::as_str) != Some(repo.id.as_str()) {
            return refuse(409, "that request started a flow on another repo");
        }
        let id = again
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        hub.flows.when_started(Some(&id)).await;
        return bun_json(
            StatusCode::OK,
            Value::Object(hub.flows.get(&id).unwrap_or(again)),
        );
    }
    let (bundled, config_dir, path) = (bundled_dir(), s.config_dir.clone(), repo.path.clone());
    let entries =
        tokio::task::spawn_blocking(move || load_workflows(&bundled, &config_dir, Some(&path)))
            .await
            .unwrap_or_default();
    let wf = find_workflow(&entries, workflow).cloned();
    if let Some(w) = &wf
        && w.get("listed") == Some(&Value::Bool(false))
    {
        return refuse(
            400,
            format!(
                "{} runs only inside the incubator",
                w["name"].as_str().unwrap_or("")
            ),
        );
    }
    let Some(wf) = wf else {
        let broken = entries
            .iter()
            .find(|e| !truthy(e.get("ok")) && canopy_core::workflows::entry_name(e) == workflow);
        return refuse(
            400,
            match broken {
                Some(e) => e["error"].as_str().unwrap_or("").to_string(),
                None => format!("unknown workflow: {workflow}"),
            },
        );
    };
    let note = field(&b, "note")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let raw = match crate::routes::config(&s).await {
        Ok(raw) => raw,
        Err(e) => return e.into_response(),
    };
    if let Some(r) = step_profile_refusal(&raw, &wf) {
        return refuse(400, r);
    }
    if let Some(why) = step_harness_refusal(&s, &raw, &wf, std::slice::from_ref(&repo.path)) {
        return refuse(400, why);
    }
    let modes = match with_repo_modes(&repo, &wf).await {
        Ok(w) => w,
        Err(e) if e.starts_with(MODES_NOT_JSON) => {
            return part_refusal("a modes file that is not JSON");
        }
        Err(e) => return refuse(400, e),
    };
    let agent = step_agent_for(&raw, &repo.path);
    let opts = StartOpts {
        request,
        priority,
        who: Some(by_whom(&caller)),
        ..StartOpts::default()
    };
    match hub.flows.start(repo, modes, &note, agent, opts) {
        Ok(flow) => {
            // the TypeScript answers its live flow once its start is made
            let id = flow
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            hub.flows.when_started(Some(&id)).await;
            let now = hub.flows.get(&id).unwrap_or(flow);
            bun_json(StatusCode::CREATED, Value::Object(now))
        }
        Err(e) => refuse(400, e),
    }
}

/// `GET /api/repos/workflows?id=`: each workflow with its graph under the
/// repo's committed modes, and each broken file's error.
async fn workflows_route(State(s): State<Arc<AppState>>, method: Method, uri: Uri) -> Response {
    if method != Method::GET {
        return not_ported(method, uri).await;
    }
    let repo = match repo_of(&s, &uri).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    let local = repo.host.is_none();
    let (bundled, config_dir, path) = (bundled_dir(), s.config_dir.clone(), repo.path.clone());
    let entries = tokio::task::spawn_blocking(move || {
        load_workflows(&bundled, &config_dir, local.then_some(path.as_str()))
    })
    .await
    .unwrap_or_default();
    let modes = if canopy_core::trigger::is_seed_repo_id(&repo.id)
        || repo.host.is_some()
        || truthy(repo.forge.as_ref())
    {
        canopy_core::flowgraph::ModesRead::Ok(json!({}))
    } else {
        match read_flow_modes(&repo.path).await {
            Ok(m) => canopy_core::flowgraph::ModesRead::Ok(m),
            Err(e) if e.starts_with(MODES_NOT_JSON) => {
                return part_refusal("a modes file that is not JSON");
            }
            Err(e) => canopy_core::flowgraph::ModesRead::Bad(e),
        }
    };
    let listed: Vec<Value> = entries
        .into_iter()
        .filter(|e| {
            !truthy(e.get("ok")) || e["workflow"].get("listed") != Some(&Value::Bool(false))
        })
        .map(|mut e| {
            if truthy(e.get("ok")) {
                let graph = canopy_core::flowgraph::workflow_graph(&e["workflow"], &modes);
                if let Some(m) = e.as_object_mut() {
                    m.insert("graph".into(), graph);
                }
            }
            e
        })
        .collect();
    bun_json(StatusCode::OK, json!(listed))
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/flows", any(flows_route))
        .route(
            "/api/flows/resume",
            axum::routing::post(resume_route).fallback(not_ported),
        )
        .route(
            "/api/flows/pickup",
            axum::routing::post(pickup_route).fallback(not_ported),
        )
        .route(
            "/api/flows/stop",
            axum::routing::post(stop_route).fallback(not_ported),
        )
        .route(
            "/api/fleets",
            axum::routing::get(fleets_route).fallback(not_ported),
        )
        .route("/api/fleet", any(fleet_route))
        .route(
            "/api/fleet/stop",
            axum::routing::post(fleet_stop_route).fallback(not_ported),
        )
        .route(
            "/api/repos/flow",
            axum::routing::post(start_route).fallback(not_ported),
        )
        .route("/api/repos/workflows", any(workflows_route))
}

#[cfg(test)]
mod tests;
