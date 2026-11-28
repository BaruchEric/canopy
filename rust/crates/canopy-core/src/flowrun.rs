//! The real runner under the flow engine: `FlowRunner` (flow.rs) on
//! `Runner` (runner.rs), as flow.ts takes the TypeScript's `Runner`. A run
//! crosses as the JSON the runner's `Run` serializes to; a step's spec
//! comes in as flow.rs builds it (`step_spec`) and goes to the runner as an
//! `ActionSpec`; a refusal goes back with the TypeScript error class's name,
//! which the engine matches (the governor's `CapacityHeldError` parks the
//! step, `StageAwayError` waits for the stage runner, anything else fails
//! it).
//!
//! What a step's extras carry (the hook's `StepExtras` in flow.ts): `who`,
//! `settings`, `mcpConfig`, `servers` and `equip` go to the run's
//! `StartExtras` by those names.
//!
//! The engine calls every method here with its own lock held. None of them
//! calls back into the engine: the runner's `on_change` must hand a run to
//! `Flows::on_run` later (a `RunFeed` here and in the tests; canopy-server
//! hands it to its one ordered hook task, marked with `inside_step_start`,
//! in branches.rs), and its `workflow`
//! option must not ask `Flows` (a flow's own steps never ask it, since they
//! carry the flow's owner token).

use crate::actions::{ActionMode, ActionSpec};
use crate::flow::{BoxFuture, BranchStart as FlowBranch, FlowRunner, RunExtras, StartRefusal};
use crate::runner::{BranchStart, PrepareFn, RunError, Runner, StartArgs, StartExtras};
use crate::runtypes::{FlowStepName, RunBranch, RunEquip};
use crate::stagewire::STAGE_AWAY_ERROR;
use crate::types::Repo;
use serde_json::{Map, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

fn text(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

fn opt_text(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(String::from)
}

/// A step's spec as the engine builds it, as the runner takes it.
pub fn spec_of(v: &Value) -> ActionSpec {
    ActionSpec {
        label: text(v, "label"),
        verb: text(v, "verb"),
        blurb: text(v, "blurb"),
        note_placeholder: text(v, "notePlaceholder"),
        note_required: crate::js::truthy(v.get("noteRequired")),
        allowed_tools: v
            .get("allowedTools")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default(),
        max_turns: v.get("maxTurns").and_then(Value::as_f64).unwrap_or(0.0) as i64,
        progress: text(v, "progress"),
        expects_change: crate::js::truthy(v.get("expectsChange")),
        task: text(v, "task"),
        mode: match v.get("mode").and_then(Value::as_str) {
            Some("ask") => ActionMode::Ask,
            Some("chat") => ActionMode::Chat,
            _ => ActionMode::Job,
        },
        brief: opt_text(v, "brief"),
        unattended: opt_text(v, "unattended"),
        permission_mode: opt_text(v, "permissionMode"),
        flow_step: v
            .get("flowStep")
            .and_then(|s| serde_json::from_value::<FlowStepName>(s.clone()).ok()),
        resume: opt_text(v, "resume"),
        message: opt_text(v, "message"),
        detached: crate::js::truthy(v.get("detached")),
    }
}

/// A runner's refusal by the TypeScript error class's name.
pub fn refusal_of(e: &RunError) -> StartRefusal {
    let name = match e {
        RunError::CapacityHeld { .. } => crate::capacity::CAPACITY_HELD_ERROR,
        RunError::StageAway(_) => STAGE_AWAY_ERROR,
        RunError::BranchCap(_) => "BranchCapError",
        RunError::ChildRefused(_) => "ChildRefusedError",
        RunError::Steer(_) => "SteerError",
        RunError::UnknownRun(_) => "UnknownRunError",
        RunError::Plain(_) => "Error",
    };
    StartRefusal {
        name: name.into(),
        message: e.message(),
    }
}

/// A step's extras (a card's settings, tools and equip, the starter) and
/// the flow's owner token and priority, as the run's `StartExtras`.
pub fn extras_of(x: RunExtras) -> StartExtras {
    let m: &Map<String, Value> = &x.extras;
    StartExtras {
        who: m.get("who").and_then(Value::as_str).map(String::from),
        flow_owner: Some(x.flow_owner),
        priority: Some(x.priority),
        settings: m.get("settings").and_then(Value::as_str).map(String::from),
        mcp_config: m.get("mcpConfig").and_then(Value::as_str).map(String::from),
        servers: m.get("servers").and_then(Value::as_array).map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        }),
        equip: m
            .get("equip")
            .and_then(|e| serde_json::from_value::<RunEquip>(e.clone()).ok()),
        ..StartExtras::default()
    }
}

/// The flow's branch as the runner's: the branch, the first startup note
/// and the setup line.
pub fn branch_of(b: &FlowBranch) -> Result<BranchStart, String> {
    let branch: RunBranch = serde_json::from_value(Value::Object(b.branch.clone()))
        .map_err(|e| format!("the flow's branch does not read: {e}"))?;
    let prepare: Option<PrepareFn> = b.prepare.clone().map(|p| {
        let f: PrepareFn = Box::new(move |say| p(say));
        f
    });
    Ok(BranchStart {
        branch: Some(branch),
        start_note: b.start_note.clone(),
        prepare,
        ..BranchStart::default()
    })
}

fn json_of<T: serde::Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

/// The run's JSON, and whether the change came inside a flow step's own
/// start (`FlowRunner::start`), which the engine does not hear.
type Deliver = Box<dyn Fn(Value, bool) + Send + Sync>;

thread_local! {
    /// set while the engine's start of a step's run is inside the runner
    static IN_STEP_START: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the runner's change being told now came inside the engine's own
/// start of a step's run, which the TypeScript's engine hears before the
/// step holds the run's id and so does nothing with: a runner's `on_change`
/// reads it there and marks the change for whoever hands it to
/// `Flows::on_run` later (`RunFeed`, and canopy-server's ordered hook task).
pub fn inside_step_start() -> bool {
    IN_STEP_START.with(std::cell::Cell::get)
}

struct FeedInner {
    queue: Mutex<VecDeque<(Value, bool)>>,
    /// held while runs are handed over, so they go in the order they came
    draining: Mutex<()>,
    deliver: Deliver,
    rt: tokio::runtime::Handle,
}

/// The runner's changes on their way to the flow engine (and whoever else
/// hears them there). The TypeScript's runner calls `flows.onRun` inside
/// the change; here the engine may hold its lock inside that call (it
/// starts and stops runs with it held), so `push` only queues the run's
/// JSON and a task hands the queue over in order. A caller about to ask
/// the engine something from outside it (a route, a test) calls `drain`
/// first, so the engine has heard every change made before, as the
/// TypeScript's would have: a step's run that ended just before a stop is
/// then waited for, not taken as gone. A change made inside the engine's
/// own start of a step's run is handed over marked (`deliver`'s second
/// argument): the TypeScript's engine hears it before the step holds the
/// run's id, so it does nothing with it, and neither must this one.
#[derive(Clone)]
pub struct RunFeed {
    inner: Arc<FeedInner>,
}

impl RunFeed {
    /// Made inside a tokio runtime.
    pub fn new(deliver: impl Fn(Value, bool) + Send + Sync + 'static) -> RunFeed {
        RunFeed {
            inner: Arc::new(FeedInner {
                queue: Mutex::new(VecDeque::new()),
                draining: Mutex::new(()),
                deliver: Box::new(deliver),
                rt: tokio::runtime::Handle::current(),
            }),
        }
    }

    /// For the runner's `on_change`: queues the run, never delivers it here.
    pub fn push(&self, run: &crate::runtypes::Run) {
        self.inner
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back((json_of(run), inside_step_start()));
        let me = self.clone();
        self.inner.rt.spawn(async move { me.drain() });
    }

    /// Hands every queued run over now, in order. Never call it with the
    /// engine's lock held (from a hook or a runner call).
    pub fn drain(&self) {
        let _turn = self
            .inner
            .draining
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        loop {
            let next = self
                .inner
                .queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop_front();
            match next {
                Some((v, inside)) => (self.inner.deliver)(v, inside),
                None => break,
            }
        }
    }
}

impl FlowRunner for Runner {
    fn start(
        &self,
        repo: &Repo,
        action: &str,
        spec: &Value,
        note: &str,
        agent: &Value,
        branch: Option<&FlowBranch>,
        extras: RunExtras,
    ) -> Result<Value, StartRefusal> {
        let branch = match branch.map(branch_of).transpose() {
            Ok(b) => b,
            Err(message) => {
                return Err(StartRefusal {
                    name: "Error".into(),
                    message,
                });
            }
        };
        let mut args = StartArgs::new(repo.clone(), action, spec_of(spec), note, agent.clone());
        args.branch = branch;
        args.extras = extras_of(extras);
        // the TypeScript's runner tells the flows of the new run's first
        // state inside this call, before the step holds its id, which the
        // engine does not hear; the feed marks those changes so
        IN_STEP_START.with(|s| s.set(true));
        let started = Runner::start(self, args);
        IN_STEP_START.with(|s| s.set(false));
        started.map(|run| json_of(&run)).map_err(|e| refusal_of(&e))
    }

    fn get(&self, id: &str) -> Option<Value> {
        Runner::get(self, id).map(|r| json_of(&r))
    }

    fn busy_for(&self, repo_id: &str) -> Option<Value> {
        Runner::busy_for(self, repo_id).map(|r| json_of(&r))
    }

    fn active_runs_for(&self, repo_id: &str) -> Vec<Value> {
        Runner::active_runs_for(self, repo_id)
            .iter()
            .map(json_of)
            .collect()
    }

    fn stop(&self, id: &str) -> Result<Value, String> {
        Runner::stop(self, id, None)
            .map(|r| json_of(&r))
            .map_err(|e| e.message())
    }

    fn dismiss(&self, id: &str) -> Result<(), String> {
        Runner::dismiss(self, id).map_err(|e| e.message())
    }

    fn when_released(&self, id: &str) -> Option<BoxFuture<()>> {
        Runner::when_released(self, id)
    }
}

#[cfg(test)]
mod tests;
