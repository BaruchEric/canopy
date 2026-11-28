//! Flows (`src/core/flow.ts`): one workflow on one repo, as a graph of
//! steps. Every step is an ordinary run through the runner; ready steps
//! start together when all but one only read; between a run and its
//! dependants come the check and the gate. Fleets run one workflow over many
//! repos, three at a time.
//!
//! What the engine reaches outside itself, each named here so the next wave
//! wires it:
//! - `FlowRunner`: the runner (`runner.ts`, the runs port's), shaped after
//!   exactly what flow.ts takes from it: start a step's run, read a run,
//!   the run at work in a checkout, the runs going there, stop, dismiss, and
//!   `whenReleased`. A run is its JSON as the runner holds it.
//! - `FlowHooks`: the server's side: change, gone and fleet events, the
//!   check command (`@gates` and the rest, with an abort signal), the check
//!   line's extra tools, the gateway's evaluator and judge, evidence files,
//!   a repo's fresh status and tree fingerprint, a branch's state, the
//!   landing queue's handoff (`onBranchEnd`), a card's step extras, the
//!   record's save and forget, and the clock.
//! - `FlowWords`: pure helpers other ports own: `later_priority`,
//!   `limited_words` and the `CapacityHeldError` name (capacity.ts, the
//!   capacity port's `capacity.rs`), and `run_title` (runname.ts, the runs
//!   port's `runname.rs`).
//!
//! How the TypeScript's single thread maps here: the engine's state sits
//! behind one mutex, and every synchronous stretch of the TypeScript runs
//! under it, hooks and runner calls included, so a hook or the runner must
//! never call back into `Flows` from inside a call (spawn instead). Where the
//! TypeScript awaits, the engine calls the hook at once, as the TypeScript
//! does, and spawns the rest on the tokio runtime it was made in, which
//! takes the lock again: the same order, one stretch at a time. A run that
//! ends inside a runner call comes back as that call's answer: the engine
//! reads a run back after `start` (as the TypeScript does) and feeds a run
//! `stop` ended to `on_run` itself, since the runner cannot call it there.
//! A delivery of the same end later is a no-op.
//!
//! A flow, a step and a fleet are JSON objects whose keys are set and
//! deleted as the TypeScript sets and deletes them, so a record written here
//! (`FlowRecord`, JSON too) is the TypeScript's byte for byte, key order
//! included: `flow/tests/records.rs` runs the scenarios of
//! `scripts/flow-records.ts` on both engines and compares the files.
//!
//! Where it differs from the TypeScript: the runner and the real runner's
//! own end-to-end cases (flow-runner.test.ts) wait for the runner's port; a
//! continuation whose flow was dismissed or pruned while its await was out
//! stops there, where the TypeScript's would go on with an object no one
//! holds (every such path there checks and stops too, or changes nothing a
//! hook sees); `restore` returns the lines it printed for records it
//! skipped. Nothing here makes an HTTP route: `/api/flows` and its writes
//! are the next wave's.

use crate::actions::{busy_with, check_when};
use crate::exec::{AbortController, AbortSignal};
use crate::js::{number_string, slice_units, truthy};
use crate::pathx::{js_len, js_squash_ws, js_trim};
use crate::sprout::is_seed_id;
use crate::stagewire::{STAGE_AWAY, STAGE_AWAY_ERROR};
use crate::types::{Repo, RepoStatus, is_flow_active, is_run_active, now_ms, status_fingerprint};
use crate::verdict::{EvidenceFile, decide, decide_judge, judge_state, verdict_state};
use crate::workflow::{chained, read_only_step, unattended_refusal};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// A flow, as JSON in the TypeScript's key order (`Flow` in types.ts).
pub type Flow = Map<String, Value>;

/// how many repos of a fleet run at once
pub const FLEET_CONCURRENCY: usize = 3;
/// how many steps of one flow run at once
pub const FLOW_PARALLEL: usize = 3;
const KEEP_FINISHED: usize = 60;

pub const RESTART_NOTE: &str =
    "canopy restarted during this step; read the repo's state and finish the step";

/// The whole message that continues a step's Claude session after a restart.
pub const RESUME_NOTE: &str = "canopy restarted while you were working on this step, so your last turn may have been cut short. Read the repo's state and finish the step.";

/// The whole message that continues a step's session once the plan's usage
/// window has reset after the step's run hit it (FR-036).
pub const CAPACITY_NOTE: &str = "Your last turn on this step stopped at the plan's usage limit, which has now reset. Read the repo's state and finish the step.";

/// What a step is told when it runs again after its last run ended in an error.
pub const FAILED_RUN_NOTE: &str = "Your last run of this step ended in an error before the step was finished. Read the repo's state and finish the step.";

/// What a stopped flow's step is told when it is picked up again on its branch.
pub const PICKED_UP_NOTE: &str = "You were stopped partway through this step, and are now picked up again on the same branch. Read the repo's state and finish the step.";

/// How long a step's check waits for the runs mid-turn beside it (FR-073).
pub const CHECK_QUIET_WAIT: i64 = 10 * 60_000;
const CHECK_QUIET_POLL: u64 = 2_000;

/// how long a stop waits for an aborted check to exit before the flow ends anyway
pub const STOP_GRACE: u64 = 10_000;

/// how much of a refusing step's closing words go back with its no
const SAID_MAX: usize = 600;

/// `FLOW_ID`: a flow's id, the first group of a UUID, fit for a file name.
pub fn is_flow_id(s: &str) -> bool {
    s.len() == 8 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `isRequestId()`: what the browser mints for a flow or fleet start, 32 hex digits.
pub fn is_request_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `crypto.randomUUID().slice(0, 8)`
fn mint_id() -> String {
    use rand::Rng as _;
    let mut b = [0u8; 4];
    rand::rng().fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// `checkBeside()`: what a failed check's retry is told when other runs were
/// at work in the checkout while it ran (FR-073).
pub fn check_beside(names: &[String]) -> String {
    let who = if names.len() == 1 {
        "Another run was".to_string()
    } else {
        format!("{} other runs were", names.len())
    };
    format!(
        "{who} at work in this checkout while the check ran ({}), so the failure may come from changes of theirs that are not finished. Fix only what this workflow changed and leave their files as they are.",
        names.join(", ")
    )
}

/// `overBudget()`: which limit a flow has reached, as the park reason.
/// Budgets are checked before an agent run starts, so one long run can pass
/// the runs or hours budget; the flow parks before the next run.
pub fn over_budget(budget: Option<&Value>, runs: f64, work_ms: f64) -> Option<String> {
    let budget = budget.filter(|b| b.is_object())?;
    let b_runs = budget
        .get("runs")
        .and_then(Value::as_f64)
        .unwrap_or(f64::NAN);
    let hours = budget
        .get("hours")
        .and_then(Value::as_f64)
        .unwrap_or(f64::NAN);
    if runs >= b_runs {
        let word = if b_runs == 1.0 { "run" } else { "runs" };
        return Some(format!("budget spent: {} {word}", number_string(b_runs)));
    }
    if work_ms >= hours * 3_600_000.0 {
        return Some(format!("budget spent: {}h", number_string(hours)));
    }
    None
}

// ---------- JSON reads, as the TypeScript reads its objects ----------

fn st<'a>(m: &'a Map<String, Value>, k: &str) -> Option<&'a str> {
    m.get(k).and_then(Value::as_str)
}

fn num(m: &Map<String, Value>, k: &str) -> Option<f64> {
    m.get(k).and_then(Value::as_f64)
}

fn is(m: &Map<String, Value>, k: &str) -> bool {
    truthy(m.get(k))
}

/// `x ?? fallback` for a field: absent and null alike.
fn present<'a>(m: &'a Map<String, Value>, k: &str) -> Option<&'a Value> {
    m.get(k).filter(|v| !v.is_null())
}

fn steps_of(flow: &Flow) -> &[Value] {
    flow.get("steps")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn step_of(flow: &Flow, i: usize) -> Option<&Map<String, Value>> {
    steps_of(flow).get(i).and_then(Value::as_object)
}

fn step_mut(flow: &mut Flow, i: usize) -> Option<&mut Map<String, Value>> {
    flow.get_mut("steps")?
        .as_array_mut()?
        .get_mut(i)?
        .as_object_mut()
}

fn status_at(flow: &Flow, i: usize) -> &str {
    step_of(flow, i).and_then(|s| st(s, "status")).unwrap_or("")
}

fn defs(wf: &Value) -> &[Value] {
    wf.get("steps")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn def_at(wf: &Value, i: usize) -> Option<&Map<String, Value>> {
    defs(wf).get(i).and_then(Value::as_object)
}

fn words(d: &Map<String, Value>, k: &str) -> Vec<String> {
    d.get(k)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

fn name_of(m: &Map<String, Value>) -> &str {
    st(m, "name").unwrap_or("")
}

fn wf_str<'a>(wf: &'a Value, k: &str) -> &'a str {
    wf.get(k).and_then(Value::as_str).unwrap_or("")
}

/// The step's check when it has one: `step.check !== undefined`.
fn check_exit(s: &Map<String, Value>) -> Option<f64> {
    s.get("check")
        .and_then(Value::as_object)
        .map(|c| c.get("exit").and_then(Value::as_f64).unwrap_or(f64::NAN))
}

fn routes_check_failure(wf: &Value, name: &str) -> bool {
    defs(wf).iter().filter_map(Value::as_object).any(|s| {
        words(s, "after").iter().any(|a| a == name)
            && words(s, "when").iter().any(|w| w == "check fail")
    })
}

/// `settled()`: whether dependants may proceed, a check failure with a route included.
pub fn settled(flow: &Flow, workflow: &Value, i: usize) -> bool {
    let Some(step) = step_of(flow, i) else {
        return false;
    };
    match st(step, "status") {
        Some("passed" | "skipped") => true,
        Some("failed") => {
            check_exit(step).is_some_and(|e| e != 0.0)
                && routes_check_failure(workflow, name_of(step))
        }
        _ => false,
    }
}

fn go_is_false(s: &Map<String, Value>, k: &str) -> bool {
    s.get(k).and_then(|v| v.get("go")) == Some(&Value::Bool(false))
}

/// `whenHolds()`: whether any condition holds on any predecessor. Work that
/// could not be read counts as changed.
pub fn when_holds(flow: &Flow, workflow: &Value, i: usize) -> bool {
    let Some(d) = def_at(workflow, i) else {
        return false;
    };
    let after = words(d, "after");
    words(d, "when").iter().any(|condition| {
        condition == "always"
            || after.iter().any(|name| {
                let Some(step) = steps_of(flow)
                    .iter()
                    .filter_map(Value::as_object)
                    .find(|s| name_of(s) == name)
                else {
                    return false;
                };
                let status = st(step, "status").unwrap_or("");
                let changed = step.get("changed");
                let ran = is(step, "runId");
                if condition == "skipped" {
                    return status == "skipped";
                }
                if condition == "unchanged" {
                    return changed == Some(&Value::Bool(false)) || !ran;
                }
                if status == "skipped" {
                    return false;
                }
                let pick = |k: &str, q: &str| {
                    step.get(k)
                        .and_then(|v| v.get("answers"))
                        .and_then(|a| a.get(q))
                        .and_then(|o| o.get("choice"))
                        .and_then(Value::as_str)
                        .map(String::from)
                };
                match condition.as_str() {
                    "verdict done" => pick("verdict", "outcome").as_deref() == Some("done"),
                    "verdict partial" => pick("verdict", "outcome").as_deref() == Some("partial"),
                    "verdict blocked" => pick("verdict", "outcome").as_deref() == Some("blocked"),
                    "judge meets" => pick("judgment", "fit").as_deref() == Some("meets"),
                    "judge partly" => pick("judgment", "fit").as_deref() == Some("partly"),
                    "judge misses" => pick("judgment", "fit").as_deref() == Some("misses"),
                    "check pass" => check_exit(step) == Some(0.0),
                    "check fail" => check_exit(step).is_some_and(|e| e != 0.0),
                    "changed" => changed == Some(&Value::Bool(true)) || ran && changed.is_none(),
                    _ => false,
                }
            })
    })
}

/// `ready()`: pending steps whose predecessors have all settled, in heading order.
pub fn ready(flow: &Flow, workflow: &Value) -> Vec<usize> {
    let wsteps = defs(workflow);
    wsteps
        .iter()
        .enumerate()
        .filter_map(|(i, d)| {
            let d = d.as_object()?;
            let ok = status_at(flow, i) == "pending"
                && words(d, "after").iter().all(|name| {
                    wsteps
                        .iter()
                        .position(|s| s.get("name").and_then(Value::as_str) == Some(name))
                        .is_some_and(|p| settled(flow, workflow, p))
                });
            ok.then_some(i)
        })
        .collect()
}

/// `fleetSkipReason()`: why a fleet passes a repo over, or None when it may run.
pub fn fleet_skip_reason(repo: &Repo, workflow: &Value) -> Option<String> {
    if truthy(repo.forge.as_ref()) {
        return Some("a forge repo has no checkout".into());
    }
    if repo.error.as_deref().is_some_and(|e| !e.is_empty()) {
        return Some("not a readable repo".into());
    }
    if repo.host.as_deref().is_some_and(|h| !h.is_empty()) {
        return Some("agent runs only work on this machine".into());
    }
    check_when(repo, wf_str(workflow, "when")).err()
}

/// `summaryOf()`: the agent's closing words, the result, else the last text step.
pub fn summary_of(run: &Value) -> String {
    if let Some(t) = run
        .get("result")
        .and_then(|r| r.get("text"))
        .and_then(Value::as_str)
        && !t.is_empty()
    {
        return t.into();
    }
    let steps = run.get("steps").and_then(Value::as_array);
    for s in steps.into_iter().flatten().rev() {
        if s.get("kind").and_then(Value::as_str) == Some("text")
            && let Some(t) = s
                .get("text")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty())
        {
            return t.into();
        }
    }
    String::new()
}

/// `stepSpec()`: the spec for one step's run, the step's prompt behind what
/// earlier steps reported, framed as any job is. `opening` is the note it
/// opens with after a restart (`RESTART_NOTE`, or another in its place).
pub fn step_spec(
    wf: &Value,
    index: usize,
    summaries: &[(String, String)],
    retry_reason: Option<&str>,
    opening: Option<&str>,
) -> Result<Value, String> {
    let step =
        def_at(wf, index).ok_or_else(|| format!("{} has no step {index}", wf_str(wf, "name")))?;
    let earlier = if summaries.is_empty() {
        String::new()
    } else {
        let lines: Vec<String> = summaries
            .iter()
            .map(|(name, summary)| {
                let s = js_trim(summary);
                format!(
                    "- {name}: {}",
                    if s.is_empty() { "(no summary)" } else { s }
                )
            })
            .collect();
        format!(
            "Earlier steps of this workflow, already done:\n{}",
            lines.join("\n")
        )
    };
    let retry = match retry_reason.filter(|r| !r.is_empty()) {
        Some(r) => format!(
            "This step is being run again. The last try was not accepted because: {r}. Address that."
        ),
        None => String::new(),
    };
    let body = st(step, "body").unwrap_or("");
    let task: Vec<&str> = [opening.unwrap_or(""), &earlier, &retry, body]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect();
    let mut spec = Map::new();
    let verb = wf_str(wf, "verb");
    let name = name_of(step);
    spec.insert("label".into(), json!(name));
    spec.insert("verb".into(), json!(format!("{verb} · {name}")));
    spec.insert(
        "blurb".into(),
        wf.get("blurb").cloned().unwrap_or(Value::Null),
    );
    spec.insert(
        "notePlaceholder".into(),
        wf.get("notePlaceholder").cloned().unwrap_or(Value::Null),
    );
    spec.insert(
        "noteRequired".into(),
        wf.get("noteRequired").cloned().unwrap_or(Value::Null),
    );
    spec.insert(
        "allowedTools".into(),
        step.get("tools").cloned().unwrap_or(json!([])),
    );
    spec.insert(
        "maxTurns".into(),
        step.get("turns").cloned().unwrap_or(Value::Null),
    );
    spec.insert("progress".into(), json!(format!("{verb}: {name}")));
    spec.insert("expectsChange".into(), json!(false));
    spec.insert("task".into(), json!(task.join("\n\n")));
    if truthy(wf.get("unattended")) {
        spec.insert("unattended".into(), wf["unattended"].clone());
    }
    spec.insert(
        "flowStep".into(),
        json!({ "workflow": wf_str(wf, "name"), "step": name, "source": wf.get("source").cloned().unwrap_or(Value::Null) }),
    );
    spec.insert("mode".into(), json!("job"));
    Ok(Value::Object(spec))
}

/// The branch as a flow keeps it: in this state, never held (only its steps' runs are).
fn branch_of(b: &Map<String, Value>, state: &str) -> Map<String, Value> {
    let mut out = b.clone();
    out.shift_remove("held");
    out.insert("state".into(), json!(state));
    out
}

/// The end of a check's output, which is where a failure says what failed.
fn tail_of(s: &str) -> String {
    let n = 2000;
    let len = js_len(s);
    if len > n {
        slice_units(s, len - n, None)
    } else {
        s.to_string()
    }
}

// ---------- what the engine takes from outside ----------

/// What a step's check came back with. `away`: the check never ran, the
/// stage runner was not answering.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CheckResult {
    pub exit: i64,
    pub output: String,
    pub away: bool,
}

/// `say` in a branch's `prepare`: a note on the run's timeline.
pub type Say = Arc<dyn Fn(&str) + Send + Sync>;
/// `BranchStart.prepare`: the gates' setup line, run in the worktree before
/// the agent starts. The engine only hands it to the first step's start.
pub type Prepare = Arc<dyn Fn(Say) -> BoxFuture<Result<(), String>> + Send + Sync>;

/// `BranchStart` as a flow uses it: the branch (`RunBranch` JSON), and for
/// the first step only, the setup line and the first startup note.
#[derive(Clone, Default)]
pub struct BranchStart {
    pub branch: Map<String, Value>,
    pub start_note: Option<String>,
    pub prepare: Option<Prepare>,
}

/// What a step's run starts with beside the step's own: the hook's extras
/// (a card's `settings`, `mcpConfig`, `servers`, `equip`, `who`), the
/// flow's private owner token and the priority (`StartExtras`).
#[derive(Debug, Clone, PartialEq)]
pub struct RunExtras {
    pub extras: Map<String, Value>,
    pub flow_owner: u64,
    pub priority: String,
}

/// A start the runner refused: the thrown error's `name` and `message`. A
/// flow matches the name: the capacity governor's (`FlowWords`) parks the
/// step for capacity, `STAGE_AWAY_ERROR` for the stage runner; any other
/// fails the step with the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartRefusal {
    pub name: String,
    pub message: String,
}

/// What Flows needs from the runner. A run is the runner's JSON for it.
/// None of these may call back into `Flows`.
pub trait FlowRunner: Send + Sync {
    /// starts a step's run; a flow on a branch passes the branch. The
    /// arguments are `Runner.start`'s, in its order.
    #[allow(clippy::too_many_arguments)]
    fn start(
        &self,
        repo: &Repo,
        action: &str,
        spec: &Value,
        note: &str,
        agent: &Value,
        branch: Option<&BranchStart>,
        extras: RunExtras,
    ) -> Result<Value, StartRefusal>;
    fn get(&self, id: &str) -> Option<Value>;
    /// the run at work in the repo's checkout: mid-turn or waiting on a
    /// prompt, never a chat between turns
    fn busy_for(&self, repo_id: &str) -> Option<Value>;
    /// every run going in the repo's checkout, this flow's steps among them
    fn active_runs_for(&self, repo_id: &str) -> Vec<Value>;
    fn stop(&self, id: &str) -> Result<Value, String>;
    fn dismiss(&self, id: &str) -> Result<(), String>;
    /// setup, the driver's exit and owned drains; never stops the run.
    /// None for a run this runner does not own.
    fn when_released(&self, id: &str) -> Option<BoxFuture<()>>;
}

/// The settings a step's run starts with, given the profile the step names
/// (its `agent:` line), the workflow's name and its role ("flow" or "job").
pub type StepAgent = Arc<dyn Fn(Option<&str>, &str, &str) -> Result<Value, String> + Send + Sync>;

/// Settings handed over whole: every step starts on them.
pub fn fixed_agent(agent: Value) -> StepAgent {
    Arc::new(move |_, _, _| Ok(agent.clone()))
}

/// A fleet's settings for a repo's step, by the profile the step names.
pub type FleetAgent = Arc<dyn Fn(&Repo, Option<&str>) -> Result<Value, String> + Send + Sync>;
/// A fleet's workflow for a repo, its modes resolved; an Err skips the repo.
pub type WorkflowFor = Arc<dyn Fn(&Repo) -> Result<Value, String> + Send + Sync>;

/// A hook handed an id: a flow's or a fleet's.
pub type IdHook = Box<dyn Fn(&str) + Send + Sync>;
/// A hook handed a flow or a fleet as it is now.
pub type ObjectHook = Box<dyn Fn(&Map<String, Value>) + Send + Sync>;
/// `check(repo, command, signal, timeoutMs)`
pub type CheckHook =
    Box<dyn Fn(&Repo, &str, AbortSignal, Option<u64>) -> BoxFuture<CheckResult> + Send + Sync>;
/// `checkTools(repo, command)`: None, or the tools to wait for
pub type CheckToolsHook =
    Box<dyn Fn(&Repo, &str) -> Option<BoxFuture<Result<Vec<String>, String>>> + Send + Sync>;
/// the gateway's evaluator or judge: the state it reads to its answers
pub type AnswersHook = Box<dyn Fn(String) -> BoxFuture<Result<Value, String>> + Send + Sync>;
/// `evidence(repo, paths)`
pub type EvidenceHook =
    Box<dyn Fn(&Repo, &[String]) -> BoxFuture<Result<Vec<EvidenceFile>, String>> + Send + Sync>;
/// `status(repoId)`
pub type StatusHook =
    Box<dyn Fn(&str) -> BoxFuture<Result<Option<RepoStatus>, String>> + Send + Sync>;
/// `fingerprint(repo)`
pub type FingerprintHook =
    Box<dyn Fn(&Repo) -> BoxFuture<Result<Option<String>, String>> + Send + Sync>;
/// `now()`
pub type ClockHook = Box<dyn Fn() -> i64 + Send + Sync>;
/// `save(record)`
pub type SaveHook = Box<dyn Fn(&Value) + Send + Sync>;
/// `branchState(branch)`: what the branch's worktree holds
pub type BranchStateHook =
    Box<dyn Fn(&Map<String, Value>) -> BoxFuture<Result<String, String>> + Send + Sync>;
/// `onBranchEnd(flow, runId, releasedRun)`
pub type BranchEndHook = Box<dyn Fn(&Flow, Option<&str>, Option<&Value>) + Send + Sync>;
/// `stepExtras(flow, step, agent)`
pub type StepExtrasHook =
    Box<dyn Fn(&Flow, &Map<String, Value>, &Value) -> Option<Map<String, Value>> + Send + Sync>;

/// `FlowHooks`. Every hook is called with the engine locked.
pub struct FlowHooks {
    pub on_change: ObjectHook,
    pub on_gone: IdHook,
    pub on_fleet: ObjectHook,
    pub on_fleet_gone: IdHook,
    /// runs a step's check in the repo; the signal aborts when the flow is
    /// stopped. The last argument is the step's own limit in ms
    /// (`check-minutes:`), None for the runner's default.
    pub check: CheckHook,
    /// tools a step gets for its check line on top of its own; None, as for
    /// most lines, adds none and starts the run without waiting
    pub check_tools: Option<CheckToolsHook>,
    /// None when there is no gateway key: verdict gates then ask
    pub evaluator: Option<AnswersHook>,
    /// None when there is no gateway key: judge gates then ask
    pub judge: Option<AnswersHook>,
    /// reads a judge step's evidence files out of the repo
    pub evidence: Option<EvidenceHook>,
    /// a fresh status for the repo, for the outcome; None when unreadable
    pub status: Option<StatusHook>,
    /// the tree's state before and after each agent run
    pub fingerprint: Option<FingerprintHook>,
    /// the clock, for tests; `Date.now` otherwise
    pub now: Option<ClockHook>,
    pub stop_grace_ms: Option<u64>,
    pub quiet_wait_ms: Option<i64>,
    pub quiet_poll_ms: Option<u64>,
    /// keeps a flow on disk: the record, called on every change
    pub save: Option<SaveHook>,
    pub forget: Option<IdHook>,
    /// what a flow's branch holds, read from its worktree
    pub branch_state: Option<BranchStateHook>,
    /// a done flow on a branch hands its branch to the landing queue,
    /// through its last step run's id and the released record of that run
    pub on_branch_end: Option<BranchEndHook>,
    /// what each step's run starts with besides the step's own, asked at
    /// every step's start: the flow, the step and the step's settings
    pub step_extras: Option<StepExtrasHook>,
}

impl Default for FlowHooks {
    fn default() -> Self {
        FlowHooks {
            on_change: Box::new(|_| {}),
            on_gone: Box::new(|_| {}),
            on_fleet: Box::new(|_| {}),
            on_fleet_gone: Box::new(|_| {}),
            check: Box::new(|_, _, _, _| Box::pin(async { CheckResult::default() })),
            check_tools: None,
            evaluator: None,
            judge: None,
            evidence: None,
            status: None,
            fingerprint: None,
            now: None,
            stop_grace_ms: None,
            quiet_wait_ms: None,
            quiet_poll_ms: None,
            save: None,
            forget: None,
            branch_state: None,
            on_branch_end: None,
            step_extras: None,
        }
    }
}

/// Pure helpers the engine reads that other ports own, handed in so this
/// module keeps no copy: capacity.ts's `laterPriority`, `limitedWords`
/// (with `hitOfLimited` and `resetWord` behind it) and `CapacityHeldError`'s
/// name, and runname.ts's `runTitle`.
#[derive(Clone, Copy)]
pub struct FlowWords {
    pub later_priority: fn(&str) -> String,
    /// a limited end's mark (`run.limited`, or `{at, text}` from its error)
    /// and the time: "waiting for capacity (resets 15:00)"
    pub limited_words: fn(Option<&Value>, i64) -> String,
    pub capacity_held_error: &'static str,
    pub run_title: fn(&Value) -> String,
}

/// What a start takes besides the repo, the workflow, the note and the agent.
#[derive(Clone, Default)]
pub struct StartOpts {
    pub fleet_id: Option<String>,
    pub request: Option<String>,
    pub branch: Option<BranchStart>,
    pub priority: Option<String>,
    pub id: Option<String>,
    pub equip: Option<Value>,
    pub who: Option<String>,
}

/// `FlowChoice`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowChoice {
    Continue,
    Retry,
    Stop,
}

impl FlowChoice {
    pub fn parse(s: &str) -> Option<FlowChoice> {
        match s {
            "continue" => Some(FlowChoice::Continue),
            "retry" => Some(FlowChoice::Retry),
            "stop" => Some(FlowChoice::Stop),
            _ => None,
        }
    }
}

// ---------- the engine's state ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Failed,
    Stopped,
}

impl End {
    fn word(self) -> &'static str {
        match self {
            End::Failed => "failed",
            End::Stopped => "stopped",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Pending {
    Park(usize),
    End(End, Option<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParkCause {
    Gate,
    Budget,
    Capacity,
    /// a seed's step whose run ended in an error: the step waits to run again
    Failed,
    Stage {
        check: bool,
    },
}

impl ParkCause {
    fn kind(self) -> &'static str {
        match self {
            ParkCause::Gate => "gate",
            ParkCause::Budget => "budget",
            ParkCause::Capacity => "capacity",
            ParkCause::Failed => "failed",
            ParkCause::Stage { .. } => "stage",
        }
    }
    fn json(self) -> Value {
        match self {
            ParkCause::Stage { check } => json!({ "kind": "stage", "check": check }),
            other => json!({ "kind": other.kind() }),
        }
    }
}

/// A small map keyed by step that keeps insertion order, as a JS Map does.
#[derive(Debug, Clone)]
struct Ordered<V>(Vec<(usize, V)>);

impl<V> Default for Ordered<V> {
    fn default() -> Self {
        Ordered(Vec::new())
    }
}

impl<V> Ordered<V> {
    fn get(&self, k: usize) -> Option<&V> {
        self.0.iter().find(|(i, _)| *i == k).map(|(_, v)| v)
    }
    fn set(&mut self, k: usize, v: V) {
        match self.0.iter_mut().find(|(i, _)| *i == k) {
            Some(slot) => slot.1 = v,
            None => self.0.push((k, v)),
        }
    }
    fn delete(&mut self, k: usize) -> Option<V> {
        let at = self.0.iter().position(|(i, _)| *i == k)?;
        Some(self.0.remove(at).1)
    }
    fn keys(&self) -> Vec<usize> {
        self.0.iter().map(|(i, _)| *i).collect()
    }
    fn len(&self) -> usize {
        self.0.len()
    }
    fn clear(&mut self) {
        self.0.clear();
    }
}

struct Check {
    token: u64,
    ctl: AbortController,
}

struct Starting {
    token: u64,
    tx: tokio::sync::watch::Sender<bool>,
}

struct LiveFlow {
    /// the TypeScript object's identity
    serial: u64,
    flow: Flow,
    /// private dispatch ownership, never recorded
    owner: u64,
    repo: Repo,
    workflow: Value,
    agent: StepAgent,
    before: String,
    /// when the working clock last started; None while it is stopped
    since: Option<f64>,
    /// the runs that resume a step's session after a restart, while they go
    resuming: HashSet<String>,
    restarting: Vec<usize>,
    checking: Ordered<Check>,
    marks: HashMap<usize, String>,
    attempts: HashMap<usize, u64>,
    starting: Ordered<Starting>,
    releasing: HashMap<usize, u64>,
    /// a branch flow's done step runs until the final handoff, by token
    released_runs: Option<(u64, HashMap<String, Value>)>,
    lifecycle: u64,
    pending: Option<Pending>,
    parks: Ordered<ParkCause>,
    advancing: bool,
    advance_again: bool,
    stopping: Option<tokio::task::AbortHandle>,
    prepare: Option<Prepare>,
    start_note: Option<String>,
    picked_up: bool,
    capacity_resumed: bool,
    failed_resumed: bool,
    released: bool,
    held_since: Option<i64>,
}

impl LiveFlow {
    fn step(&self, i: usize) -> Option<&Map<String, Value>> {
        step_of(&self.flow, i)
    }
    fn step_mut(&mut self, i: usize) -> Option<&mut Map<String, Value>> {
        step_mut(&mut self.flow, i)
    }
    fn status(&self, i: usize) -> &str {
        status_at(&self.flow, i)
    }
    fn active(&self) -> bool {
        is_flow_active(&self.flow)
    }
    fn id(&self) -> String {
        st(&self.flow, "id").unwrap_or("").to_string()
    }
    fn ends(&self) -> bool {
        matches!(self.pending, Some(Pending::End(..)))
    }
    fn stopped_pending(&self) -> bool {
        matches!(self.pending, Some(Pending::End(End::Stopped, _)))
    }
    fn live_steps(&self) -> Vec<usize> {
        (0..steps_of(&self.flow).len())
            .filter(|&i| matches!(self.status(i), "running" | "checking"))
            .collect()
    }
    fn set_status(&mut self, i: usize, status: &str, reason: Option<&str>) {
        if let Some(s) = self.step_mut(i) {
            s.insert("status".into(), json!(status));
            if let Some(r) = reason {
                s.insert("reason".into(), json!(r));
            }
        }
    }
    fn restarting_add(&mut self, i: usize) {
        if !self.restarting.contains(&i) {
            self.restarting.push(i);
        }
    }
    fn restarting_delete(&mut self, i: usize) {
        self.restarting.retain(|x| *x != i);
    }
    fn work_repo(&self) -> Repo {
        match self.flow.get("branch").and_then(Value::as_object) {
            Some(b) => Repo {
                path: st(b, "dir").unwrap_or("").to_string(),
                ..self.repo.clone()
            },
            None => self.repo.clone(),
        }
    }
    fn branch(&self) -> Option<Map<String, Value>> {
        self.flow.get("branch").and_then(Value::as_object).cloned()
    }
}

struct LiveFleet {
    fleet: Map<String, Value>,
    note: String,
    pending: VecDeque<Repo>,
    agent_for: FleetAgent,
    workflow_for: WorkflowFor,
}

#[derive(Default)]
struct State {
    saving: bool,
    live: Vec<LiveFlow>,
    by_run: HashMap<String, String>,
    fleets: Vec<LiveFleet>,
    pumping: HashSet<String>,
    pump_again: HashSet<String>,
    next: u64,
}

struct Shared {
    st: Mutex<State>,
    runner: Arc<dyn FlowRunner>,
    hooks: FlowHooks,
    words: FlowWords,
    rt: tokio::runtime::Handle,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The engine (`Flows`). Cheap to clone; every clone is the same engine.
#[derive(Clone)]
pub struct Flows {
    sh: Arc<Shared>,
}

struct Core<'a> {
    st: &'a mut State,
    sh: &'a Arc<Shared>,
}

/// `lf!(core, serial)`: the live flow, or return when it is gone.
macro_rules! lf {
    ($c:expr, $k:expr) => {
        match $c.lf($k) {
            Some(l) => l,
            None => return,
        }
    };
    ($c:expr, $k:expr, $ret:expr) => {
        match $c.lf($k) {
            Some(l) => l,
            None => return $ret,
        }
    };
}

impl Flows {
    /// Made inside a tokio runtime, which runs the engine's awaits.
    pub fn new(runner: Arc<dyn FlowRunner>, hooks: FlowHooks, words: FlowWords) -> Flows {
        Flows {
            sh: Arc::new(Shared {
                st: Mutex::new(State {
                    saving: true,
                    ..State::default()
                }),
                runner,
                hooks,
                words,
                rt: tokio::runtime::Handle::current(),
            }),
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut Core) -> R) -> R {
        let mut g = self.sh.lock();
        let mut core = Core {
            st: &mut g,
            sh: &self.sh,
        };
        f(&mut core)
    }

    /// whether a verdict gate can evaluate; without one it behaves like ask
    pub fn has_evaluator(&self) -> bool {
        self.sh.hooks.evaluator.is_some()
    }

    pub fn list(&self) -> Vec<Flow> {
        self.with(|c| c.st.live.iter().map(|l| l.flow.clone()).collect())
    }

    /// Initial preparations only: never waits for an agent, a command or a gate.
    pub async fn when_started(&self, id: Option<&str>) {
        loop {
            let pending: Vec<tokio::sync::watch::Receiver<bool>> = self.with(|c| {
                c.st.live
                    .iter()
                    .filter(|l| id.is_none_or(|id| l.id() == id))
                    .flat_map(|l| l.starting.0.iter().map(|(_, s)| s.tx.subscribe()))
                    .collect()
            });
            if pending.is_empty() {
                return;
            }
            for mut rx in pending {
                let _ = rx.wait_for(|done| *done).await;
            }
        }
    }

    pub fn get(&self, id: &str) -> Option<Flow> {
        self.with(|c| c.live_by_id(id).map(|l| l.flow.clone()))
    }

    /// The flow going in the repo's checkout. A flow on a branch works in its
    /// own worktree and is not counted.
    pub fn active_for(&self, repo_id: &str) -> Option<Flow> {
        self.with(|c| c.active_for(repo_id))
    }

    /// The flow a start with this client-minted id made, while it is kept.
    pub fn for_request(&self, request: &str) -> Option<Flow> {
        self.with(|c| c.for_request(request))
    }

    /// Starts a workflow on a repo (`start`).
    pub fn start(
        &self,
        repo: Repo,
        workflow: Value,
        note: &str,
        agent: StepAgent,
        opts: StartOpts,
    ) -> Result<Flow, String> {
        self.with(|c| c.start(repo, workflow, note, agent, opts))
    }

    /// The runner's every change comes here; a step's run ending moves the flow.
    pub fn on_run(&self, run: &Value) {
        self.with(|c| c.on_run(run));
    }

    pub fn resume(&self, id: &str, choice: FlowChoice) -> Result<Flow, String> {
        self.with(|c| c.resume(id, choice))
    }

    /// Every flow parked for capacity whose step the governor now lets go,
    /// gone on (FR-036). `go` answers for the step's harness and priority.
    pub fn resume_capacity_parks(&self, go: impl Fn(&str, &str) -> bool) -> usize {
        self.with(|c| c.resume_capacity_parks(&go))
    }

    /// The flows parked for capacity, as the chip lists them.
    pub fn held_starts(&self) -> Vec<Value> {
        self.with(|c| c.held_starts())
    }

    /// Every flow parked for the stage runner, tried again now that a hello
    /// found it. Returns how many it resumed.
    pub fn resume_stage_parks(&self) -> usize {
        self.with(|c| {
            let ids: Vec<String> =
                c.st.live
                    .iter()
                    .filter(|l| {
                        st(&l.flow, "status") == Some("gated")
                            && st(&l.flow, "parkedFor") == Some("stage")
                    })
                    .map(LiveFlow::id)
                    .collect();
            ids.iter()
                .filter(|id| c.resume(id, FlowChoice::Continue).is_ok())
                .count()
        })
    }

    /// Picks a stopped flow on a branch up where it ended.
    pub fn pick_up(&self, id: &str) -> Result<Flow, String> {
        self.with(|c| c.pick_up(id))
    }

    pub fn stop(&self, id: &str) -> Result<Flow, String> {
        self.with(|c| c.stop(id))
    }

    pub fn dismiss(&self, id: &str) -> Result<(), String> {
        self.with(|c| c.dismiss(id))
    }

    /// Takes back the flows a stopped server left on disk (`restore`).
    /// `resolve` finds a repo by its path in the current scan; `agent_for`
    /// sees the flow too. A record the engine cannot take back is skipped
    /// with a line naming it on stderr, so one bad file never stops the
    /// server; the lines come back too.
    pub fn restore(
        &self,
        records: Vec<Value>,
        resolve: &dyn Fn(&str) -> Option<Repo>,
        agent_for: &dyn Fn(&Repo, &Flow) -> StepAgent,
    ) -> Vec<String> {
        self.with(|c| c.restore(records, resolve, agent_for))
    }

    pub fn stop_all(&self) {
        self.with(|c| {
            let fleets: Vec<String> =
                c.st.fleets
                    .iter()
                    .filter(|f| st(&f.fleet, "status") == Some("working"))
                    .map(|f| st(&f.fleet, "id").unwrap_or("").to_string())
                    .collect();
            for id in fleets {
                let _ = c.stop_fleet(&id);
            }
            let flows: Vec<String> =
                c.st.live
                    .iter()
                    .filter(|l| l.active())
                    .map(LiveFlow::id)
                    .collect();
            for id in flows {
                let _ = c.stop(&id);
            }
        });
    }

    pub fn fleets(&self) -> Vec<Map<String, Value>> {
        self.with(|c| c.st.fleets.iter().map(|f| f.fleet.clone()).collect())
    }

    pub fn get_fleet(&self, id: &str) -> Option<Map<String, Value>> {
        self.with(|c| c.fleet(id).map(|f| f.fleet.clone()))
    }

    pub fn fleet_for_request(&self, request: &str) -> Option<Map<String, Value>> {
        self.with(|c| c.fleet_for_request(request))
    }

    /// Starts a workflow over many repos (`startFleet`). `workflow_for`
    /// gives a repo's resolved modes; an Err skips that repo with its words.
    pub fn start_fleet(
        &self,
        repos: Vec<Repo>,
        workflow: Value,
        note: &str,
        agent_for: FleetAgent,
        request: Option<String>,
        workflow_for: Option<WorkflowFor>,
    ) -> Map<String, Value> {
        self.with(|c| c.start_fleet(repos, workflow, note, agent_for, request, workflow_for))
    }

    pub fn stop_fleet(&self, id: &str) -> Result<Map<String, Value>, String> {
        self.with(|c| c.stop_fleet(id))
    }

    pub fn dismiss_fleet(&self, id: &str) -> Result<(), String> {
        self.with(|c| c.dismiss_fleet(id))
    }

    /// Stops saving: the server calls it before stopping every flow on its
    /// way down, so the records keep what was running for the next server.
    pub fn detach(&self) {
        self.with(|c| c.st.saving = false);
    }
}

impl Core<'_> {
    fn lf(&mut self, k: u64) -> Option<&mut LiveFlow> {
        self.st.live.iter_mut().find(|l| l.serial == k)
    }

    fn live_by_id(&self, id: &str) -> Option<&LiveFlow> {
        self.st.live.iter().find(|l| st(&l.flow, "id") == Some(id))
    }

    fn serial_of(&self, id: &str) -> Option<u64> {
        self.live_by_id(id).map(|l| l.serial)
    }

    fn snap(&mut self, k: u64) -> Option<Flow> {
        self.lf(k).map(|l| l.flow.clone())
    }

    fn next(&mut self) -> u64 {
        self.st.next += 1;
        self.st.next
    }

    fn now(&self) -> i64 {
        self.sh.hooks.now.as_ref().map_or_else(now_ms, |f| f())
    }

    /// Runs `then` with the engine locked once `fut` is done, as the
    /// TypeScript's code after an `await` runs.
    fn later<T: Send + 'static>(
        &self,
        fut: BoxFuture<T>,
        then: impl FnOnce(&mut Core, T) + Send + 'static,
    ) {
        let sh = self.sh.clone();
        self.sh.rt.spawn(async move {
            let v = fut.await;
            let mut g = sh.lock();
            let mut core = Core {
                st: &mut g,
                sh: &sh,
            };
            then(&mut core, v);
        });
    }

    fn active_for(&self, repo_id: &str) -> Option<Flow> {
        self.st
            .live
            .iter()
            .find(|l| {
                st(&l.flow, "repoId") == Some(repo_id)
                    && !l.flow.contains_key("branch")
                    && l.active()
            })
            .map(|l| l.flow.clone())
    }

    fn for_request(&self, request: &str) -> Option<Flow> {
        self.st
            .live
            .iter()
            .find(|l| st(&l.flow, "request") == Some(request))
            .map(|l| l.flow.clone())
    }

    fn new_live(
        &mut self,
        flow: Flow,
        repo: Repo,
        workflow: Value,
        agent: StepAgent,
        before: String,
    ) -> LiveFlow {
        let serial = self.next();
        let owner = self.next();
        let lifecycle = self.next();
        LiveFlow {
            serial,
            flow,
            owner,
            repo,
            workflow,
            agent,
            before,
            since: None,
            resuming: HashSet::new(),
            restarting: Vec::new(),
            checking: Ordered::default(),
            marks: HashMap::new(),
            attempts: HashMap::new(),
            starting: Ordered::default(),
            releasing: HashMap::new(),
            released_runs: None,
            lifecycle,
            pending: None,
            parks: Ordered::default(),
            advancing: false,
            advance_again: false,
            stopping: None,
            prepare: None,
            start_note: None,
            picked_up: false,
            capacity_resumed: false,
            failed_resumed: false,
            released: false,
            held_since: None,
        }
    }

    fn start(
        &mut self,
        repo: Repo,
        workflow: Value,
        note: &str,
        agent: StepAgent,
        opts: StartOpts,
    ) -> Result<Flow, String> {
        if let Some(request) = &opts.request
            && let Some(again) = self.for_request(request)
        {
            if st(&again, "repoId") != Some(repo.id.as_str()) {
                return Err("that request started a flow on another repo".into());
            }
            return Ok(again);
        }
        if opts.branch.is_some() && opts.fleet_id.is_some() {
            return Err("a fleet's flows run in each repo's checkout, not on a branch".into());
        }
        if opts.branch.is_none() {
            if let Some(busy) = self.active_for(&repo.id) {
                return Err(format!(
                    "{} already has {} going",
                    repo.name,
                    st(&busy, "verb").unwrap_or("")
                ));
            }
            if is_seed_id(&repo.id)
                && let Some(run) = self.sh.runner.busy_for(&repo.id)
            {
                return Err(busy_with(
                    &repo.name,
                    run.get("verb").and_then(Value::as_str).unwrap_or(""),
                ));
            }
        }
        if truthy(workflow.get("noteRequired")) && js_trim(note).is_empty() {
            return Err("write what the agent should do first".into());
        }
        if let Some(id) = &opts.id {
            if !is_flow_id(id) {
                return Err(format!("{id} is not a flow id"));
            }
            if self.live_by_id(id).is_some() {
                return Err(format!("a flow {id} exists already"));
            }
        }
        let mut flow = Map::new();
        flow.insert("id".into(), json!(opts.id.clone().unwrap_or_else(mint_id)));
        flow.insert("repoId".into(), json!(repo.id));
        flow.insert("workflow".into(), json!(wf_str(&workflow, "name")));
        flow.insert("verb".into(), json!(wf_str(&workflow, "verb")));
        if let Some(f) = opts.fleet_id.as_ref().filter(|f| !f.is_empty()) {
            flow.insert("fleetId".into(), json!(f));
        }
        flow.insert("note".into(), json!(js_trim(note)));
        flow.insert("status".into(), json!("working"));
        let steps: Vec<Value> = defs(&workflow)
            .iter()
            .map(|s| {
                let mut step = Map::new();
                step.insert("name".into(), s.get("name").cloned().unwrap_or(Value::Null));
                step.insert("status".into(), json!("pending"));
                if truthy(s.get("agent")) {
                    step.insert("profile".into(), s["agent"].clone());
                }
                Value::Object(step)
            })
            .collect();
        flow.insert("steps".into(), Value::Array(steps));
        flow.insert("current".into(), json!(0));
        flow.insert("startedAt".into(), json!(now_ms()));
        if truthy(workflow.get("budget")) {
            flow.insert("budget".into(), workflow["budget"].clone());
        }
        flow.insert("spent".into(), json!({ "runs": 0, "workMs": 0 }));
        if let Some(r) = opts.request.as_ref().filter(|r| !r.is_empty()) {
            flow.insert("request".into(), json!(r));
        }
        if let Some(b) = &opts.branch {
            flow.insert(
                "branch".into(),
                Value::Object(branch_of(&b.branch, "working")),
            );
        }
        if let Some(p) = opts.priority.as_ref().filter(|p| !p.is_empty()) {
            flow.insert("priority".into(), json!(p));
        }
        if let Some(e) = opts.equip.as_ref().filter(|e| truthy(Some(e))) {
            flow.insert("equip".into(), e.clone());
        }
        if let Some(w) = opts.who.as_ref().filter(|w| !w.is_empty()) {
            flow.insert("who".into(), json!(w));
        }
        let before = status_fingerprint(repo.status.as_ref());
        let mut live = self.new_live(flow, repo, workflow, agent, before);
        if let Some(b) = &opts.branch {
            live.prepare = b.prepare.clone();
            live.start_note = b.start_note.clone().filter(|n| !n.is_empty());
        }
        let k = live.serial;
        let fallback = live.flow.clone();
        self.st.live.push(live);
        self.prune();
        self.advance(k);
        Ok(self.snap(k).unwrap_or(fallback))
    }

    fn on_run(&mut self, run: &Value) {
        let Some(run_id) = run.get("id").and_then(Value::as_str) else {
            return;
        };
        let Some(flow_id) = self.st.by_run.get(run_id).cloned() else {
            return;
        };
        let Some(k) = self.serial_of(&flow_id) else {
            return;
        };
        let l = lf!(self, k);
        let Some(i) = steps_of(&l.flow).iter().position(|s| {
            s.get("runId").and_then(Value::as_str) == Some(run_id)
                && s.get("status").and_then(Value::as_str) == Some("running")
        }) else {
            return;
        };
        if !l.active() {
            return;
        }
        let session = run
            .get("session")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let harness = run.get("harness").and_then(Value::as_str);
        if let Some(session) = session {
            let step = l.step(i).cloned().unwrap_or_default();
            if st(&step, "session") != Some(session) || st(&step, "harness") != harness {
                if let Some(s) = l.step_mut(i) {
                    s.insert("session".into(), json!(session));
                    match harness {
                        Some(h) => s.insert("harness".into(), json!(h)),
                        None => s.shift_remove("harness"),
                    };
                }
                self.emit(k);
            }
        }
        if is_run_active(run) {
            self.activity(k);
            self.emit(k);
            return;
        }
        self.st.by_run.remove(run_id);
        if let Some(release) = self.sh.runner.when_released(run_id) {
            let token = self.next();
            let l = lf!(self, k);
            let lifecycle = l.lifecycle;
            let attempt = l.attempts.get(&i).copied();
            l.releasing.insert(i, token);
            let run = run.clone();
            self.later(release, move |c, ()| {
                let l = lf!(c, k);
                if l.releasing.get(&i) != Some(&token) {
                    return;
                }
                l.releasing.remove(&i);
                let rid = run.get("id").and_then(Value::as_str);
                if l.lifecycle != lifecycle
                    || l.step(i).and_then(|s| st(s, "runId")) != rid
                    || l.status(i) != "running"
                    || !l.active()
                {
                    return;
                }
                // Stop invalidates the attempt but still owns the draining step.
                if !l.stopped_pending() && l.attempts.get(&i).copied() != attempt {
                    return;
                }
                c.released_run(k, i, &run);
            });
            return;
        }
        self.released_run(k, i, run);
    }

    fn released_run(&mut self, k: u64, i: usize, run: &Value) {
        let run_id = run
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let status = run.get("status").and_then(Value::as_str).unwrap_or("");
        let error = run.get("error").and_then(Value::as_str);
        let keeps = lf!(self, k).flow.contains_key("branch") && status == "done";
        if keeps {
            let t = self.next();
            let l = lf!(self, k);
            l.released_runs
                .get_or_insert_with(|| (t, HashMap::new()))
                .1
                .insert(run_id.clone(), run.clone());
        }
        let l = lf!(self, k);
        if l.step(i).is_none() {
            return;
        }
        if l.stopped_pending() {
            l.resuming.remove(&run_id);
            l.set_status(i, "failed", Some("stopped"));
            self.advance(k);
            return;
        }
        if status == "failed"
            && is_seed_id(&l.repo.id)
            && run.get("away") == Some(&Value::Bool(true))
        {
            // the stage runner went away under the run, as a hello confirmed:
            // the step waits for it. By the flag, never the error's words.
            let why = run
                .get("awayWhy")
                .and_then(Value::as_str)
                .unwrap_or(STAGE_AWAY)
                .to_string();
            self.park(k, i, &why, "gated", ParkCause::Stage { check: false });
            return;
        }
        let resumed = l.resuming.remove(&run_id);
        let turns = run
            .get("result")
            .and_then(|r| r.get("turns"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        if status == "failed" && resumed && turns == 0.0 {
            // The session could not be taken up: the step starts over, once,
            // with the restart note, the session forgotten.
            if l.ends() {
                l.set_status(i, "failed", Some(error.unwrap_or("the run failed")));
                self.advance(k);
                return;
            }
            self.reset_step(k, i, false);
            let l = lf!(self, k);
            l.flow.insert("restarted".into(), json!(true));
            l.restarting_add(i);
            self.resume_ready(k, i);
            return;
        }
        if status == "limited" {
            // the work is sound and waits for the reset; a second limited end
            // in a row fails, so a misread text cannot loop
            let row = l.step(i).and_then(|s| num(s, "limited")).unwrap_or(0.0) + 1.0;
            if row >= 2.0 {
                if let Some(s) = l.step_mut(i) {
                    s.shift_remove("limited");
                }
                let why = error
                    .unwrap_or("the plan's usage limit, twice in a row")
                    .to_string();
                self.fail(k, i, &why);
                return;
            }
            if let Some(s) = l.step_mut(i) {
                s.insert("limited".into(), crate::js::num(row));
            }
            let now = self.now();
            let mark = match run.get("limited").filter(|v| !v.is_null()) {
                Some(m) => Some(m.clone()),
                None => error
                    .filter(|e| !e.is_empty())
                    .map(|e| json!({ "at": now, "text": e })),
            };
            let words = (self.sh.words.limited_words)(mark.as_ref(), now);
            self.park(k, i, &words, "gated", ParkCause::Capacity);
            return;
        }
        if let Some(s) = l.step_mut(i) {
            s.shift_remove("limited");
        }
        if status == "failed" {
            let why = error.unwrap_or("the run failed").to_string();
            if is_seed_id(&l.repo.id) && !l.ends() {
                // A stage's run that ended in an error leaves the flow waiting
                // at its step: a retry runs that step again on what the steps
                // before it left.
                self.park(k, i, &why, "gated", ParkCause::Failed);
                return;
            }
            l.set_status(i, "failed", Some(&why));
            self.fail(k, i, &why);
            return;
        }
        if status == "stopped" {
            l.set_status(i, "failed", Some("stopped"));
            if !l.ends() {
                l.pending = Some(Pending::End(End::Stopped, None));
            }
            self.advance(k);
            return;
        }
        let summary = summary_of(run);
        if let Some(s) = l.step_mut(i) {
            s.insert("summary".into(), json!(summary));
        }
        if let Some(attempt) = l.attempts.get(&i).copied() {
            self.after_run(k, i, attempt);
        }
    }

    fn resume(&mut self, id: &str, choice: FlowChoice) -> Result<Flow, String> {
        let k = self
            .serial_of(id)
            .ok_or_else(|| format!("unknown flow: {id}"))?;
        let l = self.lf(k).ok_or_else(|| format!("unknown flow: {id}"))?;
        if st(&l.flow, "status") != Some("gated") {
            return Err("the flow is not waiting at a gate".into());
        }
        let i = num(&l.flow, "current").unwrap_or(0.0) as usize;
        let step = l.step(i).cloned().ok_or("no current step")?;
        let fallback = l.flow.clone();
        // read before anything below resets the step: where a retry by hand goes
        let back = if choice == FlowChoice::Retry {
            self.back_of(k, i)
        } else {
            None
        };
        let l = self.lf(k).ok_or("no current step")?;
        l.parks.delete(i);
        l.flow.shift_remove("backTo");
        let parked_for = st(&l.flow, "parkedFor").map(String::from);
        let stop = choice == FlowChoice::Stop;
        let done = |c: &mut Core| Ok(c.snap(k).unwrap_or(fallback.clone()));
        if parked_for.as_deref() == Some("failed") && !stop {
            // continue and retry both mean: run the step again, its session
            // taken up where the error cut it, as after a restart
            l.flow.shift_remove("parkedFor");
            let keep = step.contains_key("session");
            self.reset_step(k, i, keep);
            let l = self.lf(k).ok_or("gone")?;
            l.restarting_add(i);
            l.flow.insert("restarted".into(), json!(true));
            l.failed_resumed = true;
            self.resume_ready(k, i);
            return done(self);
        }
        if parked_for.as_deref() == Some("budget") && !stop {
            // allow one more step, and run the one that was waiting
            l.flow.shift_remove("parkedFor");
            let grace = num(&l.flow, "grace").unwrap_or(0.0) + 1.0;
            l.flow.insert("grace".into(), crate::js::num(grace));
            let keep = l.flow.get("restarted") == Some(&Value::Bool(true));
            self.reset_step(k, i, keep);
            self.resume_ready(k, i);
            return done(self);
        }
        if parked_for.as_deref() == Some("stage") && !stop {
            // try again; a check that found the runner away runs alone, so the
            // agent's work and its summary stand
            l.flow.shift_remove("parkedFor");
            if is(&l.flow, "stageCheck") {
                l.flow.shift_remove("stageCheck");
                if let Some(s) = l.step_mut(i) {
                    s.shift_remove("check");
                    s.shift_remove("reason");
                }
                self.clock(k, true);
                let l = self.lf(k).ok_or("gone")?;
                l.flow.insert("status".into(), json!("working"));
                let attempt = self.begin_attempt(k, i);
                self.check(k, i, attempt);
                return done(self);
            }
            let keep = l.flow.get("restarted") == Some(&Value::Bool(true));
            self.reset_step(k, i, keep);
            self.resume_ready(k, i);
            return done(self);
        }
        if parked_for.as_deref() == Some("capacity") && !stop {
            // continued by hand: "start anyway", this one start as interactive
            l.flow.shift_remove("parkedFor");
            l.released = true;
            self.capacity_go(k, i);
            return done(self);
        }
        l.flow.shift_remove("parkedFor");
        l.flow.shift_remove("stageCheck");
        if stop {
            l.set_status(i, "failed", Some("stopped at the gate"));
            self.finish(k, "stopped", None);
            return done(self);
        }
        if st(&step, "status") == Some("held") {
            self.run_step(k, i);
            return done(self);
        }
        if choice == FlowChoice::Retry {
            // a failed check's output goes with the reason
            let reason = st(&step, "reason").map(String::from);
            let why = match (check_exit(&step), &reason) {
                (Some(e), Some(r)) if e != 0.0 && !r.is_empty() => {
                    let output = step["check"]
                        .get("output")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    Some(format!("{r}:\n{}", tail_of(output)))
                }
                _ => reason,
            };
            if let Some(back) = back {
                // The gate said no to the work: back to the step that made it.
                let why = why.unwrap_or_else(|| "the gate said no".into());
                self.go_back(k, i, back, &why);
                return done(self);
            }
            if let Some(w) = why.filter(|w| !w.is_empty()) {
                let l = self.lf(k).ok_or("gone")?;
                l.flow.insert("retryReason".into(), json!(w));
            }
            self.reset_step(k, i, false);
            self.run_step(k, i);
            return done(self);
        }
        self.pass(k, i);
        done(self)
    }

    /// Operational retries keep the go already given to a manual step.
    fn resume_ready(&mut self, k: u64, i: usize) {
        let l = lf!(self, k);
        let manual = def_at(&l.workflow, i).and_then(|d| st(d, "mode")) == Some("manual");
        if manual {
            self.run_step(k, i);
        } else {
            self.advance(k);
        }
    }

    /// A capacity park goes on: a step whose run hit the limit resumes its
    /// session with `CAPACITY_NOTE`; one the governor held simply starts.
    fn capacity_go(&mut self, k: u64, i: usize) {
        let l = lf!(self, k);
        let resumes = l
            .step(i)
            .is_some_and(|s| num(s, "limited").unwrap_or(0.0) > 0.0 && s.contains_key("session"));
        l.held_since = None;
        self.reset_step(k, i, resumes);
        if resumes {
            let l = lf!(self, k);
            l.restarting_add(i);
            l.flow.insert("restarted".into(), json!(true));
            l.capacity_resumed = true;
        }
        self.resume_ready(k, i);
    }

    /// The priority step `i` starts at: the flow's own for its first agent
    /// step, `laterPriority` of it after; interactive once a capacity park
    /// was continued by hand.
    fn step_priority(&mut self, k: u64, i: usize) -> String {
        let later = self.sh.words.later_priority;
        let l = lf!(self, k, "interactive".into());
        if l.released {
            return "interactive".into();
        }
        let base = st(&l.flow, "priority").unwrap_or("interactive").to_string();
        let first = defs(&l.workflow).iter().position(|s| truthy(s.get("body")));
        if first.is_some_and(|f| i <= f) {
            base
        } else {
            later(&base)
        }
    }

    fn resume_capacity_parks(&mut self, go: &dyn Fn(&str, &str) -> bool) -> usize {
        let later = self.sh.words.later_priority;
        let serials: Vec<u64> = self.st.live.iter().map(|l| l.serial).collect();
        let mut n = 0;
        for k in serials {
            let Some(l) = self.lf(k) else { continue };
            if st(&l.flow, "status") != Some("gated")
                || st(&l.flow, "parkedFor") != Some("capacity")
            {
                continue;
            }
            let i = num(&l.flow, "current").unwrap_or(0.0) as usize;
            let (Some(step), Some(d)) = (l.step(i).cloned(), def_at(&l.workflow, i).cloned())
            else {
                continue;
            };
            let agent = l.agent.clone();
            let (wname, role) = (
                wf_str(&l.workflow, "name").to_string(),
                l.workflow
                    .get("agentRole")
                    .and_then(Value::as_str)
                    .unwrap_or("flow")
                    .to_string(),
            );
            let own = self.step_priority(k, i);
            let priority = if num(&step, "limited").unwrap_or(0.0) > 0.0 {
                later(&own)
            } else {
                own
            };
            let mut harness = st(&step, "harness").unwrap_or("claude").to_string();
            if let Ok(a) = agent(st(&d, "agent"), &wname, &role)
                && let Some(h) = a.get("harness").and_then(Value::as_str)
            {
                harness = h.into();
            }
            if !go(&harness, &priority) {
                continue;
            }
            let Some(l) = self.lf(k) else { continue };
            l.parks.delete(i);
            l.flow.shift_remove("parkedFor");
            self.capacity_go(k, i);
            n += 1;
        }
        n
    }

    fn held_starts(&mut self) -> Vec<Value> {
        let serials: Vec<u64> = self.st.live.iter().map(|l| l.serial).collect();
        let mut out = Vec::new();
        for k in serials {
            let Some(l) = self.lf(k) else { continue };
            if st(&l.flow, "status") != Some("gated")
                || st(&l.flow, "parkedFor") != Some("capacity")
            {
                continue;
            }
            let i = num(&l.flow, "current").unwrap_or(0.0) as usize;
            let step = l.step(i).cloned();
            let verb = st(&l.flow, "verb").unwrap_or("").to_string();
            let what = match &step {
                Some(s) => format!("{verb}: {}", name_of(s)),
                None => verb,
            };
            let id = l.id();
            let repo_id = l.flow.get("repoId").cloned().unwrap_or(Value::Null);
            let why = step
                .as_ref()
                .and_then(|s| present(s, "reason"))
                .cloned()
                .unwrap_or(json!("waiting for capacity"));
            let since = match l.held_since {
                Some(t) => json!(t),
                None => l.flow.get("startedAt").cloned().unwrap_or(Value::Null),
            };
            let priority = self.step_priority(k, i);
            out.push(json!({ "id": format!("flow:{id}"), "what": what, "repoId": repo_id, "priority": priority, "why": why, "since": since }));
        }
        out
    }

    fn pick_up(&mut self, id: &str) -> Result<Flow, String> {
        let k = self
            .serial_of(id)
            .ok_or_else(|| format!("unknown flow: {id}"))?;
        let lifecycle = self.next();
        let l = self.lf(k).ok_or_else(|| format!("unknown flow: {id}"))?;
        let Some(branch) = l.branch() else {
            return Err("only a flow on a branch can be picked up".into());
        };
        let status = st(&l.flow, "status").unwrap_or("").to_string();
        if status != "stopped" {
            return Err(format!("the flow is {status}, not stopped"));
        }
        let count = steps_of(&l.flow).len();
        for i in 0..count {
            if l.status(i) == "skipped" {
                l.set_status(i, "pending", None);
            }
        }
        for i in 0..count {
            let l = self.lf(k).ok_or("gone")?;
            let stopped = l.status(i) == "failed"
                && matches!(
                    l.step(i).and_then(|s| st(s, "reason")),
                    Some("stopped" | "stopped at the gate")
                );
            if stopped {
                self.reset_step(k, i, true);
                if let Some(l) = self.lf(k) {
                    l.restarting_add(i);
                }
            }
        }
        let l = self.lf(k).ok_or("gone")?;
        l.flow.insert("restarted".into(), json!(true));
        l.lifecycle = lifecycle;
        l.picked_up = true;
        l.flow.insert("status".into(), json!("working"));
        l.flow.insert(
            "branch".into(),
            Value::Object(branch_of(&branch, "working")),
        );
        l.flow.shift_remove("endedAt");
        l.flow.shift_remove("error");
        l.flow.shift_remove("outcome");
        let fallback = l.flow.clone();
        self.emit(k);
        self.advance(k);
        Ok(self.snap(k).unwrap_or(fallback))
    }

    fn stop(&mut self, id: &str) -> Result<Flow, String> {
        let k = self
            .serial_of(id)
            .ok_or_else(|| format!("unknown flow: {id}"))?;
        let l = self.lf(k).ok_or_else(|| format!("unknown flow: {id}"))?;
        if !l.active() {
            return Ok(l.flow.clone());
        }
        if st(&l.flow, "status") == Some("gated") {
            return self.resume(id, FlowChoice::Stop);
        }
        let l = self.lf(k).ok_or_else(|| format!("unknown flow: {id}"))?;
        if l.stopped_pending() {
            return Ok(l.flow.clone());
        }
        let fallback = l.flow.clone();
        l.pending = Some(Pending::End(End::Stopped, None));
        l.attempts.clear();
        let tokens: Vec<u64> = l.starting.0.iter().map(|(_, s)| s.token).collect();
        for t in tokens {
            self.finish_start(k, t);
        }
        let l = self.lf(k).ok_or("gone")?;
        let indices = l.live_steps();
        if l.checking.len() > 0 {
            let grace = self.sh.hooks.stop_grace_ms.unwrap_or(STOP_GRACE);
            let sh = self.sh.clone();
            let handle = self.sh.rt.spawn(async move {
                tokio::time::sleep(Duration::from_millis(grace)).await;
                let mut g = sh.lock();
                let mut c = Core {
                    st: &mut g,
                    sh: &sh,
                };
                let l = lf!(c, k);
                for i in l.checking.keys() {
                    l.set_status(i, "failed", Some("stopped"));
                }
                l.checking.clear();
                c.advance(k);
            });
            if let Some(l) = self.lf(k) {
                l.stopping = Some(handle.abort_handle());
            }
        }
        for i in indices {
            let Some(l) = self.lf(k) else { break };
            let run_id = l
                .step(i)
                .and_then(|s| st(s, "runId"))
                .filter(|r| !r.is_empty())
                .map(String::from);
            let run = run_id.as_deref().and_then(|r| self.sh.runner.get(r));
            if let Some(run) = run.filter(is_run_active) {
                let rid = run
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if let Ok(ended) = self.sh.runner.stop(&rid)
                    && !is_run_active(&ended)
                {
                    self.on_run(&ended);
                }
                continue;
            }
            let Some(l) = self.lf(k) else { break };
            if l.releasing.contains_key(&i) {
                continue;
            }
            if let Some(c) = l.checking.get(i) {
                c.ctl.abort();
                continue;
            }
            l.set_status(i, "failed", Some("stopped"));
        }
        self.advance(k);
        Ok(self.snap(k).unwrap_or(fallback))
    }

    fn dismiss(&mut self, id: &str) -> Result<(), String> {
        let Some(k) = self.serial_of(id) else {
            return Ok(());
        };
        let l = self.lf(k).ok_or("gone")?;
        if l.active() {
            return Err("stop the flow before dismissing it".into());
        }
        let runs: Vec<String> = steps_of(&l.flow)
            .iter()
            .filter_map(|s| s.get("runId").and_then(Value::as_str))
            .filter(|r| !r.is_empty())
            .map(String::from)
            .collect();
        for r in runs {
            let _ = self.sh.runner.dismiss(&r);
        }
        self.st.live.retain(|l| l.serial != k);
        if let Some(forget) = &self.sh.hooks.forget {
            forget(id);
        }
        (self.sh.hooks.on_gone)(id);
        Ok(())
    }

    fn restore(
        &mut self,
        records: Vec<Value>,
        resolve: &dyn Fn(&str) -> Option<Repo>,
        agent_for: &dyn Fn(&Repo, &Flow) -> StepAgent,
    ) -> Vec<String> {
        let mut skipped = Vec::new();
        for rec in records {
            let id = rec
                .get("flow")
                .and_then(|f| f.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if self.live_by_id(&id).is_some() {
                continue;
            }
            if let Err(e) = self.restore_one(rec, resolve, agent_for) {
                self.st
                    .live
                    .retain(|l| st(&l.flow, "id") != Some(id.as_str()));
                let line = format!("flows: skipping {id}, its record could not be taken back: {e}");
                eprintln!("{line}");
                skipped.push(line);
            }
        }
        self.prune();
        skipped
    }

    fn restore_one(
        &mut self,
        rec: Value,
        resolve: &dyn Fn(&str) -> Option<Repo>,
        agent_for: &dyn Fn(&Repo, &Flow) -> StepAgent,
    ) -> Result<(), String> {
        let pending_end = restored_end(rec.get("pendingEnd"))?;
        let mut flow = rec
            .get("flow")
            .and_then(Value::as_object)
            .cloned()
            .ok_or("invalid flow")?;
        let steps = flow
            .get("steps")
            .and_then(Value::as_array)
            .ok_or("invalid flow steps")?;
        if steps.iter().any(|s| !s.is_object()) {
            return Err("invalid flow steps".into());
        }
        let count = steps.len();
        flow.shift_remove("fleetId");
        let repo_path = rec
            .get("repoPath")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let repo = resolve(&repo_path);
        if let Some(r) = &repo {
            flow.insert("repoId".into(), json!(r.id));
        }
        let workflow = chained(rec.get("workflow").unwrap_or(&Value::Null));
        let agent: StepAgent = match &repo {
            Some(r) => agent_for(r, &flow),
            None => fixed_agent(crate::agent::default_agent()),
        };
        let parks = restored_parks(rec.get("parks"), count)?;
        let repo_id = st(&flow, "repoId").unwrap_or("").to_string();
        let fallback = Repo {
            id: repo_id.clone(),
            name: repo_id,
            path: repo_path,
            ..Repo::default()
        };
        let before = rec
            .get("before")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let has_parks = rec.get("parks").is_some_and(|p| !p.is_null());
        let found = repo.is_some();
        let mut live = self.new_live(flow, repo.unwrap_or(fallback), workflow, agent, before);
        live.parks = parks;
        let k = live.serial;
        self.st.live.push(live);
        let l = self.lf(k).ok_or("gone")?;
        if !l.active() {
            return Ok(());
        }
        let current = num(&l.flow, "current").unwrap_or(0.0) as usize;
        if !found {
            let why = "the repo is not in the scan any more";
            l.set_status(current, "failed", Some(why));
            self.finish(k, "failed", Some(why));
            return Ok(());
        }
        let parked_for = st(&l.flow, "parkedFor").map(String::from);
        if !has_parks
            && (st(&l.flow, "status") == Some("gated")
                || parked_for.as_deref().is_some_and(|p| !p.is_empty()))
        {
            let cause = match parked_for.as_deref() {
                Some("stage") => ParkCause::Stage {
                    check: l.flow.get("stageCheck") == Some(&Value::Bool(true)),
                },
                Some("budget") => ParkCause::Budget,
                Some("capacity") => ParkCause::Capacity,
                Some("failed") => ParkCause::Failed,
                _ => ParkCause::Gate,
            };
            l.parks.set(current, cause);
        }
        if let Some((end, error)) = pending_end {
            for i in 0..count {
                let Some(l) = self.lf(k) else { break };
                if matches!(l.status(i), "running" | "checking") {
                    if end == End::Stopped {
                        l.set_status(i, "failed", Some("stopped"));
                    } else {
                        self.reset_step(k, i, true);
                    }
                }
            }
            self.finish(k, end.word(), error.as_deref());
            return Ok(());
        }
        let l = self.lf(k).ok_or("gone")?;
        if st(&l.flow, "status") == Some("gated") {
            if is(&l.flow, "restarted") {
                l.restarting_add(current);
            }
            // A record written before backTo was kept has none: without this
            // its button reads "retry this step" while the retry goes back.
            self.say_back(k, current);
            return Ok(());
        }
        for i in 0..count {
            let Some(l) = self.lf(k) else { break };
            if matches!(l.status(i), "running" | "checking") {
                self.reset_step(k, i, true);
                if let Some(l) = self.lf(k) {
                    l.restarting_add(i);
                }
            }
        }
        let l = self.lf(k).ok_or("gone")?;
        l.flow.insert("restarted".into(), json!(true));
        l.flow.insert("status".into(), json!("working"));
        self.advance(k);
        Ok(())
    }

    fn fleet(&self, id: &str) -> Option<&LiveFleet> {
        self.st
            .fleets
            .iter()
            .find(|f| st(&f.fleet, "id") == Some(id))
    }

    fn fleet_mut(&mut self, id: &str) -> Option<&mut LiveFleet> {
        self.st
            .fleets
            .iter_mut()
            .find(|f| st(&f.fleet, "id") == Some(id))
    }

    fn fleet_for_request(&self, request: &str) -> Option<Map<String, Value>> {
        self.st
            .fleets
            .iter()
            .find(|f| st(&f.fleet, "request") == Some(request))
            .map(|f| f.fleet.clone())
    }

    fn start_fleet(
        &mut self,
        repos: Vec<Repo>,
        workflow: Value,
        note: &str,
        agent_for: FleetAgent,
        request: Option<String>,
        workflow_for: Option<WorkflowFor>,
    ) -> Map<String, Value> {
        if let Some(again) = request
            .as_deref()
            .filter(|r| !r.is_empty())
            .and_then(|r| self.fleet_for_request(r))
        {
            return again;
        }
        let id = mint_id();
        let mut fleet = Map::new();
        fleet.insert("id".into(), json!(id));
        fleet.insert("workflow".into(), json!(wf_str(&workflow, "name")));
        fleet.insert("verb".into(), json!(wf_str(&workflow, "verb")));
        fleet.insert("note".into(), json!(js_trim(note)));
        let entries: Vec<Value> = repos
            .iter()
            .map(|r| match fleet_skip_reason(r, &workflow) {
                Some(skipped) => json!({ "repoId": r.id, "skipped": skipped }),
                None => json!({ "repoId": r.id }),
            })
            .collect();
        fleet.insert("repos".into(), Value::Array(entries));
        fleet.insert("status".into(), json!("working"));
        fleet.insert("startedAt".into(), json!(now_ms()));
        if let Some(r) = request.filter(|r| !r.is_empty()) {
            fleet.insert("request".into(), json!(r));
        }
        let pending: VecDeque<Repo> = repos
            .into_iter()
            .filter(|r| fleet_skip_reason(r, &workflow).is_none())
            .collect();
        let workflow_for = workflow_for.unwrap_or_else(|| {
            let wf = workflow.clone();
            Arc::new(move |_| Ok(wf.clone()))
        });
        self.st.fleets.push(LiveFleet {
            fleet: fleet.clone(),
            note: note.to_string(),
            pending,
            agent_for,
            workflow_for,
        });
        self.pump(&id);
        self.fleet(&id).map_or(fleet, |f| f.fleet.clone())
    }

    fn stop_fleet(&mut self, id: &str) -> Result<Map<String, Value>, String> {
        let lf = self
            .fleet_mut(id)
            .ok_or_else(|| format!("unknown fleet: {id}"))?;
        if st(&lf.fleet, "status") != Some("working") || is(&lf.fleet, "stopping") {
            return Ok(lf.fleet.clone());
        }
        let pending: Vec<String> = lf.pending.drain(..).map(|r| r.id).collect();
        if let Some(entries) = lf.fleet.get_mut("repos").and_then(Value::as_array_mut) {
            for rid in pending {
                if let Some(e) = entries
                    .iter_mut()
                    .find(|x| x.get("repoId").and_then(Value::as_str) == Some(rid.as_str()))
                    .and_then(Value::as_object_mut)
                {
                    e.insert("skipped".into(), json!("stopped before it started"));
                }
            }
        }
        // Marked stopping before the flows are stopped, so the last flow's
        // end pumps the fleet into stopped, not done.
        lf.fleet.insert("stopping".into(), json!(true));
        let flows: Vec<String> = self
            .st
            .live
            .iter()
            .filter(|l| st(&l.flow, "fleetId") == Some(id) && l.active())
            .map(LiveFlow::id)
            .collect();
        for f in flows {
            let _ = self.stop(&f);
        }
        let working = self
            .fleet(id)
            .is_some_and(|f| st(&f.fleet, "status") == Some("working"));
        if working {
            if self.running(id) == 0 {
                self.finish_fleet(id, "stopped");
            } else if let Some(f) = self.fleet(id) {
                (self.sh.hooks.on_fleet)(&f.fleet);
            }
        }
        self.fleet(id)
            .map(|f| f.fleet.clone())
            .ok_or_else(|| format!("unknown fleet: {id}"))
    }

    fn dismiss_fleet(&mut self, id: &str) -> Result<(), String> {
        let Some(lf) = self.fleet(id) else {
            return Ok(());
        };
        if st(&lf.fleet, "status") == Some("working") {
            return Err("stop the fleet before dismissing it".into());
        }
        let flows: Vec<String> = lf
            .fleet
            .get("repos")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|r| r.get("flowId").and_then(Value::as_str))
            .filter(|f| !f.is_empty())
            .map(String::from)
            .collect();
        for f in flows {
            if self.live_by_id(&f).is_some() {
                // a flow still active stays; it can be dismissed on its own later
                let _ = self.dismiss(&f);
            }
        }
        self.st.fleets.retain(|f| st(&f.fleet, "id") != Some(id));
        (self.sh.hooks.on_fleet_gone)(id);
        Ok(())
    }

    fn running(&self, fleet_id: &str) -> usize {
        self.st
            .live
            .iter()
            .filter(|l| st(&l.flow, "fleetId") == Some(fleet_id) && l.active())
            .count()
    }

    /// Starts pending repos up to the cap; ends the fleet when nothing is
    /// left. A start can run a whole flow before the line after it records
    /// the flow's id, and that flow's end pumps again: a nested call only
    /// marks the fleet, and the outermost call keeps starting until a pass
    /// leaves nothing marked, then emits or finishes the fleet, once.
    fn pump(&mut self, fleet_id: &str) {
        if self.st.pumping.contains(fleet_id) {
            self.st.pump_again.insert(fleet_id.into());
            return;
        }
        self.st.pumping.insert(fleet_id.into());
        loop {
            self.st.pump_again.remove(fleet_id);
            self.start_pending(fleet_id);
            if !self.st.pump_again.contains(fleet_id) {
                break;
            }
        }
        self.st.pumping.remove(fleet_id);
        let Some(lf) = self.fleet(fleet_id) else {
            return;
        };
        if st(&lf.fleet, "status") != Some("working") {
            return;
        }
        if lf.pending.is_empty() && self.running(fleet_id) == 0 {
            let status = if is(&lf.fleet, "stopping") {
                "stopped"
            } else {
                "done"
            };
            self.finish_fleet(fleet_id, status);
            return;
        }
        (self.sh.hooks.on_fleet)(&lf.fleet);
    }

    fn start_pending(&mut self, fleet_id: &str) {
        loop {
            let Some(lf) = self.fleet(fleet_id) else {
                return;
            };
            if st(&lf.fleet, "status") != Some("working")
                || lf.pending.is_empty()
                || self.running(fleet_id) >= FLEET_CONCURRENCY
            {
                return;
            }
            let Some(lf) = self.fleet_mut(fleet_id) else {
                return;
            };
            let Some(repo) = lf.pending.pop_front() else {
                return;
            };
            let (agent_for, workflow_for, note) = (
                lf.agent_for.clone(),
                lf.workflow_for.clone(),
                lf.note.clone(),
            );
            let started = workflow_for(&repo).and_then(|workflow| {
                if let Some(refusal) = unattended_refusal(&workflow, "a fleet's run") {
                    return Err(refusal);
                }
                let r = repo.clone();
                let agent: StepAgent = Arc::new(move |profile, _, _| agent_for(&r, profile));
                self.start(
                    repo.clone(),
                    workflow,
                    &note,
                    agent,
                    StartOpts {
                        fleet_id: Some(fleet_id.into()),
                        ..StartOpts::default()
                    },
                )
            });
            let Some(lf) = self.fleet_mut(fleet_id) else {
                return;
            };
            let entry = lf
                .fleet
                .get_mut("repos")
                .and_then(Value::as_array_mut)
                .and_then(|a| {
                    a.iter_mut()
                        .find(|x| x.get("repoId").and_then(Value::as_str) == Some(repo.id.as_str()))
                })
                .and_then(Value::as_object_mut);
            if let Some(e) = entry {
                match started {
                    Ok(flow) => e.insert(
                        "flowId".into(),
                        flow.get("id").cloned().unwrap_or(Value::Null),
                    ),
                    Err(why) => e.insert("skipped".into(), json!(why)),
                };
            }
        }
    }

    fn finish_fleet(&mut self, id: &str, status: &str) {
        let Some(lf) = self.fleet_mut(id) else {
            return;
        };
        if st(&lf.fleet, "status") != Some("working") {
            return;
        }
        lf.fleet.insert("status".into(), json!(status));
        lf.fleet.shift_remove("stopping");
        lf.fleet.insert("endedAt".into(), json!(now_ms()));
        let fleet = lf.fleet.clone();
        (self.sh.hooks.on_fleet)(&fleet);
    }

    fn emit(&mut self, k: u64) {
        let sh = self.sh;
        let saving = self.st.saving;
        let Some(l) = self.st.live.iter().find(|l| l.serial == k) else {
            return;
        };
        (sh.hooks.on_change)(&l.flow);
        if saving && let Some(save) = &sh.hooks.save {
            let rec = self.record(k);
            save(&rec);
        }
    }

    /// What a flow leaves on disk (`FlowRecord`): the flow with its live
    /// working time, the repo's path, the workflow it started with, the
    /// status fingerprint its outcome is judged against, when, and the
    /// terminal intent and each parked step's cause where there are any.
    fn record(&mut self, k: u64) -> Value {
        let now = self.now();
        let l = lf!(self, k, Value::Null);
        let mut flow = l.flow.clone();
        let spent = spent_now(l, now);
        flow.insert("spent".into(), spent);
        let mut rec = Map::new();
        rec.insert("v".into(), json!(1));
        rec.insert("flow".into(), Value::Object(flow));
        rec.insert("repoPath".into(), json!(l.repo.path));
        rec.insert("workflow".into(), l.workflow.clone());
        rec.insert("before".into(), json!(l.before));
        rec.insert("savedAt".into(), json!(now));
        if let Some(Pending::End(end, error)) = &l.pending {
            let mut p = Map::new();
            p.insert("end".into(), json!(end.word()));
            if let Some(e) = error {
                p.insert("error".into(), json!(e));
            }
            rec.insert("pendingEnd".into(), Value::Object(p));
        }
        if l.parks.len() > 0 {
            let parks: Vec<Value> = l
                .parks
                .0
                .iter()
                .map(|(i, c)| json!({ "step": i, "cause": c.json() }))
                .collect();
            rec.insert("parks".into(), Value::Array(parks));
        }
        Value::Object(rec)
    }

    fn prune(&mut self) {
        let mut finished: Vec<(f64, u64, String)> = self
            .st
            .live
            .iter()
            .filter(|l| !l.active())
            .map(|l| (num(&l.flow, "endedAt").unwrap_or(0.0), l.serial, l.id()))
            .collect();
        finished.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        while finished.len() > KEEP_FINISHED {
            let (_, k, id) = finished.remove(0);
            self.st.live.retain(|l| l.serial != k);
            if let Some(forget) = &self.sh.hooks.forget {
                forget(&id);
            }
            (self.sh.hooks.on_gone)(&id);
        }
    }

    /// Working time runs while a step's run works or its check and gate
    /// run, and stops while the run waits on a prompt or the flow is parked.
    fn clock(&mut self, k: u64, on: bool) {
        let now = self.now() as f64;
        let l = lf!(self, k);
        if on {
            l.since.get_or_insert(now);
            return;
        }
        let Some(since) = l.since.take() else {
            return;
        };
        let spent = spent_of(&mut l.flow);
        let work = num(spent, "workMs").unwrap_or(0.0) + now - since;
        spent.insert("workMs".into(), crate::js::num(work));
    }

    fn begin_attempt(&mut self, k: u64, i: usize) -> u64 {
        let a = self.next();
        if let Some(l) = self.lf(k) {
            l.attempts.insert(i, a);
        }
        a
    }

    fn owns_attempt(&mut self, k: u64, i: usize, attempt: u64) -> bool {
        self.lf(k)
            .is_some_and(|l| l.active() && l.attempts.get(&i) == Some(&attempt))
    }

    /// A start's readiness settles: its entry goes when it is the step's own.
    fn finish_start(&mut self, k: u64, token: u64) {
        let Some(l) = self.lf(k) else {
            return;
        };
        if let Some(at) = l.starting.0.iter().position(|(_, s)| s.token == token) {
            let (_, s) = l.starting.0.remove(at);
            s.tx.send_replace(true);
        }
    }

    /// A reset cannot leave a gate pointing at a pending step. Terminal intent stays.
    fn reconcile_parks(&mut self, k: u64) {
        let l = lf!(self, k);
        let parked = |l: &LiveFlow, i: usize| matches!(l.status(i), "gated" | "held");
        for i in l.parks.keys() {
            if !parked(l, i) {
                l.parks.delete(i);
            }
        }
        if l.ends() {
            return;
        }
        if let Some(Pending::Park(p)) = l.pending
            && !parked(l, p)
        {
            l.pending = None;
        }
        let current = match l.pending {
            Some(Pending::Park(p)) => Some(p),
            _ => l.parks.keys().into_iter().find(|&i| parked(l, i)),
        };
        self.show_park(k, current);
    }

    /// Back to pending, its run dismissed and everything it said dropped;
    /// its session too unless `keep_session` (a restart, which resumes it).
    fn reset_step(&mut self, k: u64, i: usize, keep_session: bool) {
        let l = lf!(self, k);
        if l.step(i).is_none() {
            return;
        }
        l.attempts.remove(&i);
        let starting = l.starting.get(i).map(|s| s.token);
        if let Some(t) = starting {
            self.finish_start(k, t);
        }
        let l = lf!(self, k);
        l.marks.remove(&i);
        if let Some(run_id) = l
            .step(i)
            .and_then(|s| st(s, "runId"))
            .filter(|r| !r.is_empty())
            .map(String::from)
        {
            if let Some((_, runs)) = &mut l.released_runs {
                runs.remove(&run_id);
            }
            l.resuming.remove(&run_id);
            self.st.by_run.remove(&run_id);
            // still active or already gone
            let _ = self.sh.runner.dismiss(&run_id);
        }
        let l = lf!(self, k);
        if let Some(s) = l.step_mut(i) {
            for key in [
                "runId", "check", "verdict", "judgment", "summary", "changed", "reason",
            ] {
                s.shift_remove(key);
            }
            if !keep_session {
                s.shift_remove("session");
                s.shift_remove("harness");
            }
            s.insert("status".into(), json!("pending"));
        }
        l.parks.delete(i);
        self.reconcile_parks(k);
    }

    /// A check or gate said no: back to the step's `back` while it has
    /// retries left, else whatever it would have done without retries.
    fn refuse(&mut self, k: u64, i: usize, reason: &str, otherwise: impl FnOnce(&mut Self)) {
        if !self.rewind(k, i, reason) {
            otherwise(self);
        }
    }

    fn rewind(&mut self, k: u64, i: usize, reason: &str) -> bool {
        let l = lf!(self, k, false);
        let Some(d) = def_at(&l.workflow, i).cloned() else {
            return false;
        };
        let retries = num(&d, "retries").unwrap_or(0.0);
        if retries <= 0.0 {
            return false;
        }
        let name = name_of(&d).to_string();
        if !l.flow.get("tries").is_some_and(|t| !t.is_null()) {
            l.flow.insert("tries".into(), json!({}));
        }
        let Some(tries) = l.flow.get_mut("tries").and_then(Value::as_object_mut) else {
            return false;
        };
        let used = num(tries, &name).unwrap_or(0.0);
        if used >= retries {
            return false;
        }
        tries.insert(name, crate::js::num(used + 1.0));
        let back = st(&d, "back");
        let found = defs(&l.workflow)
            .iter()
            .position(|s| s.get("name").and_then(Value::as_str) == back);
        let to = match found {
            Some(f) if f <= i => f,
            _ => i,
        };
        self.go_back(k, i, to, reason);
        true
    }

    /// Steps `to` through `i` run again, the reason carried into the first
    /// one's prompt. A verdict's or a judge's no is one canned line, so the
    /// refusing step's own closing words go with it.
    fn go_back(&mut self, k: u64, i: usize, to: usize, reason: &str) {
        let now = self.now();
        let l = lf!(self, k);
        let Some(d) = def_at(&l.workflow, i).cloned() else {
            return;
        };
        let name = name_of(&d).to_string();
        let said = match l.step(i) {
            Some(was) if go_is_false(was, "verdict") || go_is_false(was, "judgment") => {
                js_trim(&js_squash_ws(st(was, "summary").unwrap_or(""))).to_string()
            }
            _ => String::new(),
        };
        for n in to..=i {
            let Some(l) = self.lf(k) else { return };
            if n == i || !l.live_steps().contains(&n) {
                self.reset_step(k, n, false);
            }
        }
        let l = lf!(self, k);
        let to_name = def_at(&l.workflow, to).map_or(name.clone(), |s| name_of(s).to_string());
        if !l.flow.get("rewinds").is_some_and(|r| !r.is_null()) {
            l.flow.insert("rewinds".into(), json!([]));
        }
        if let Some(r) = l.flow.get_mut("rewinds").and_then(Value::as_array_mut) {
            r.push(json!({ "from": name, "to": to_name, "reason": reason, "at": now }));
        }
        let words = if said.is_empty() {
            reason.to_string()
        } else {
            let cut = if js_len(&said) > SAID_MAX {
                format!("{}…", slice_units(&said, 0, Some(SAID_MAX)))
            } else {
                said
            };
            format!("{reason}. {name}'s closing words: {cut}")
        };
        let retry = if to == i {
            words
        } else {
            format!("the {name} step did not accept the work: {words}")
        };
        l.flow.insert("retryReason".into(), json!(retry));
        l.flow.insert("current".into(), json!(to));
        self.advance(k);
    }

    /// The step a retry by hand goes back to: the gate at `i` said no to the
    /// work and the step names an earlier one as its `back`.
    fn back_of(&mut self, k: u64, i: usize) -> Option<usize> {
        let l = self.lf(k)?;
        let d = def_at(&l.workflow, i)?;
        let step = l.step(i)?;
        if st(step, "status") != Some("gated") || l.parks.get(i) != Some(&ParkCause::Gate) {
            return None;
        }
        let refused = check_exit(step).is_some_and(|e| e != 0.0)
            || go_is_false(step, "verdict")
            || go_is_false(step, "judgment");
        if !refused {
            return None;
        }
        let back = st(d, "back");
        defs(&l.workflow)
            .iter()
            .position(|s| s.get("name").and_then(Value::as_str) == back)
            .filter(|&f| f < i)
    }

    fn summaries(l: &LiveFlow) -> Vec<(String, String)> {
        steps_of(&l.flow)
            .iter()
            .filter_map(Value::as_object)
            .filter(|s| st(s, "status") == Some("passed"))
            .map(|s| {
                (
                    name_of(s).to_string(),
                    st(s, "summary").unwrap_or("").to_string(),
                )
            })
            .collect()
    }

    fn run_step(&mut self, k: u64, i: usize) {
        let l = lf!(self, k);
        if l.step(i).is_none() || !l.active() {
            return;
        }
        if l.ends() {
            self.advance(k);
            return;
        }
        if matches!(l.status(i), "running" | "checking") {
            return;
        }
        let token = self.next();
        let l = lf!(self, k);
        l.starting.set(
            i,
            Starting {
                token,
                tx: tokio::sync::watch::channel(false).0,
            },
        );
        self.prepare_step(k, i, token);
    }

    fn prepare_step(&mut self, k: u64, i: usize, token: u64) {
        self.prepare_a(k, i, token);
        // a stretch that ended here, with nothing out, settles the start
    }

    fn prepare_a(&mut self, k: u64, i: usize, token: u64) {
        let sh = self.sh;
        let Some(l) = self.lf(k) else { return };
        let (Some(d), true) = (def_at(&l.workflow, i).cloned(), l.step(i).is_some()) else {
            return self.finish_start(k, token);
        };
        if !l.active() {
            return self.finish_start(k, token);
        }
        if l.ends() {
            self.advance(k);
            return self.finish_start(k, token);
        }
        if matches!(l.status(i), "running" | "checking") {
            return self.finish_start(k, token);
        }
        let attempt = self.begin_attempt(k, i);
        self.clock(k, true);
        let Some(l) = self.lf(k) else { return };
        let restarted = l.restarting.contains(&i);
        l.flow.insert("current".into(), json!(i));
        l.flow.insert("status".into(), json!("working"));
        if let Some(s) = l.step_mut(i) {
            s.shift_remove("reason");
            s.insert("status".into(), json!("running"));
        }
        if !is(&d, "body") {
            l.restarting_delete(i);
            if l.restarting.is_empty() {
                l.flow.shift_remove("restarted");
            }
            // check-only: no agent, straight to the command
            l.flow.insert("status".into(), json!("working"));
            self.check(k, i, attempt);
            return self.finish_start(k, token);
        }
        let role = l
            .workflow
            .get("agentRole")
            .and_then(Value::as_str)
            .unwrap_or("flow")
            .to_string();
        let agent = (l.agent)(st(&d, "agent"), wf_str(&l.workflow, "name"), &role);
        let agent = match agent {
            Ok(a) => a,
            Err(e) => {
                l.set_status(i, "failed", Some(&e));
                self.fail(k, i, &e);
                return self.finish_start(k, token);
            }
        };
        // A restart resumes the step's Claude session, which holds the prompt
        // and the work so far; anything else starts fresh with the restart note.
        let step = l.step(i).cloned().unwrap_or_default();
        let resume = (restarted
            && is(&step, "session")
            && st(&step, "harness") == Some("claude")
            && agent.get("harness").and_then(Value::as_str) == Some("claude"))
        .then(|| st(&step, "session").unwrap_or("").to_string());
        let opening = restarted.then_some(if l.failed_resumed {
            FAILED_RUN_NOTE
        } else {
            RESTART_NOTE
        });
        let retry_reason = st(&l.flow, "retryReason").map(String::from);
        let mut spec = match step_spec(
            &l.workflow,
            i,
            &Self::summaries(l),
            retry_reason.as_deref(),
            opening,
        ) {
            Ok(s) => s,
            Err(e) => {
                self.fail(k, i, &e);
                return self.finish_start(k, token);
            }
        };
        if let Some(r) = &resume {
            let message = if l.capacity_resumed {
                CAPACITY_NOTE
            } else if l.failed_resumed {
                FAILED_RUN_NOTE
            } else if l.picked_up {
                PICKED_UP_NOTE
            } else {
                RESUME_NOTE
            };
            if let Some(o) = spec.as_object_mut() {
                o.insert("resume".into(), json!(r));
                o.insert("message".into(), json!(message));
            }
        }
        let tools = match (
            st(&d, "check").filter(|c| !c.is_empty()),
            &sh.hooks.check_tools,
        ) {
            (Some(check), Some(hook)) => {
                let repo = l.repo.clone();
                hook(&repo, check)
            }
            _ => None,
        };
        let step_state = StepPrep {
            k,
            i,
            token,
            attempt,
            spec,
            agent,
            resume,
        };
        match tools {
            Some(fut) => self.later(fut, move |c, extra| {
                c.prepare_b(step_state, Some(extra.unwrap_or_default()))
            }),
            None => self.prepare_b(step_state, None),
        }
    }

    fn prepare_b(&mut self, mut p: StepPrep, extra: Option<Vec<String>>) {
        let (k, i) = (p.k, p.i);
        if let Some(extra) = extra {
            if !self.owns_attempt(k, i, p.attempt)
                || self.lf(k).is_none_or(|l| l.status(i) != "running")
            {
                return self.finish_start(k, p.token);
            }
            let l = lf!(self, k);
            if l.ends() {
                l.set_status(i, "pending", None);
                self.advance(k);
                return self.finish_start(k, p.token);
            }
            if !extra.is_empty()
                && let Some(o) = p.spec.as_object_mut()
            {
                let mut tools: Vec<Value> = o
                    .get("allowedTools")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for t in extra {
                    if !tools.iter().any(|x| x.as_str() == Some(t.as_str())) {
                        tools.push(json!(t));
                    }
                }
                o.insert("allowedTools".into(), Value::Array(tools));
            }
        }
        if self.sh.hooks.fingerprint.is_some() {
            let fut = self.fingerprint(k);
            self.later(fut, move |c, before| c.prepare_c(p, Some(before)));
        } else {
            self.prepare_c(p, None);
        }
    }

    fn prepare_c(&mut self, p: StepPrep, before: Option<Option<String>>) {
        let (k, i, token) = (p.k, p.i, p.token);
        if let Some(before) = before {
            if !self.owns_attempt(k, i, p.attempt)
                || self.lf(k).is_none_or(|l| l.status(i) != "running")
            {
                return self.finish_start(k, token);
            }
            let l = lf!(self, k);
            if l.ends() {
                l.set_status(i, "pending", None);
                self.advance(k);
                return self.finish_start(k, token);
            }
            match before {
                Some(b) => l.marks.insert(i, b),
                None => l.marks.remove(&i),
            };
        }
        let now = self.now();
        let l = lf!(self, k);
        let spent = spent_now(l, now);
        let over = over_budget(
            l.workflow.get("budget").filter(|b| !b.is_null()),
            spent["runs"].as_f64().unwrap_or(0.0),
            spent["workMs"].as_f64().unwrap_or(0.0),
        );
        if let Some(over) = over {
            let grace = num(&l.flow, "grace").unwrap_or(0.0);
            if grace > 0.0 {
                l.flow.insert("grace".into(), crate::js::num(grace - 1.0));
            } else {
                self.park(k, i, &over, "gated", ParkCause::Budget);
                return self.finish_start(k, token);
            }
        }
        let priority = self.step_priority(k, i);
        let sh = self.sh;
        let l = lf!(self, k);
        // every step runs on the flow's branch, held from the landing queue
        // until the flow is done; the setup line runs before the first only
        let on_branch = l.branch().map(|b| {
            let mut branch = branch_of(&b, "working");
            branch.insert("held".into(), json!(true));
            BranchStart {
                branch,
                start_note: l.start_note.clone(),
                prepare: l.prepare.clone(),
            }
        });
        let step = l.step(i).cloned().unwrap_or_default();
        let extras = sh
            .hooks
            .step_extras
            .as_ref()
            .and_then(|h| h(&l.flow, &step, &p.agent))
            .unwrap_or_default();
        let extras = RunExtras {
            extras,
            flow_owner: l.owner,
            priority,
        };
        let note = st(&l.flow, "note").unwrap_or("").to_string();
        let action = wf_str(&l.workflow, "name").to_string();
        let started = sh.runner.start(
            &l.repo,
            &action,
            &p.spec,
            &note,
            &p.agent,
            on_branch.as_ref(),
            extras,
        );
        let run = match started {
            Ok(run) => {
                let l = lf!(self, k);
                l.prepare = None;
                l.start_note = None;
                l.released = false;
                run
            }
            Err(e) => {
                // the governor held the step (FR-036): it waits, and goes on by
                // itself once the window allows. By name, as below.
                if e.name == sh.words.capacity_held_error {
                    self.park(k, i, &e.message, "gated", ParkCause::Capacity);
                    return self.finish_start(k, token);
                }
                // The stage runner is away: the step waits for it, and keeps
                // the restart note for when it runs.
                if e.name == STAGE_AWAY_ERROR {
                    self.park(k, i, &e.message, "gated", ParkCause::Stage { check: false });
                    return self.finish_start(k, token);
                }
                if let Some(l) = self.lf(k) {
                    l.set_status(i, "failed", Some(&e.message));
                }
                self.fail(k, i, &e.message);
                return self.finish_start(k, token);
            }
        };
        let run_id = run
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let l = lf!(self, k);
        l.restarting_delete(i);
        if l.restarting.is_empty() {
            l.flow.shift_remove("restarted");
            l.picked_up = false;
            l.capacity_resumed = false;
            l.failed_resumed = false;
        }
        if p.resume.is_some() {
            l.resuming.insert(run_id.clone());
        }
        if let Some(s) = l.step_mut(i) {
            s.insert("status".into(), json!("running"));
            s.insert("runId".into(), json!(run_id));
        }
        let spent = spent_of(&mut l.flow);
        let runs = num(spent, "runs").unwrap_or(0.0) + 1.0;
        spent.insert("runs".into(), crate::js::num(runs));
        l.flow.insert("status".into(), json!("working"));
        let flow_id = l.id();
        self.st.by_run.insert(run_id.clone(), flow_id);
        self.emit(k);
        // a run that already ended inside start() is fed through on_run here,
        // now that the step and by_run are in place to receive it
        if let Some(latest) = self.sh.runner.get(&run_id)
            && !is_run_active(&latest)
        {
            self.on_run(&latest);
        }
        self.finish_start(k, token);
    }

    fn after_run(&mut self, k: u64, i: usize, attempt: u64) {
        if !self.owns_attempt(k, i, attempt) {
            return;
        }
        let l = lf!(self, k);
        l.set_status(i, "checking", None);
        self.clock(k, true);
        if self.sh.hooks.fingerprint.is_some() {
            let fut = self.fingerprint(k);
            self.later(fut, move |c, after| {
                if !c.owns_attempt(k, i, attempt)
                    || c.lf(k).is_none_or(|l| l.status(i) != "checking")
                {
                    return;
                }
                let l = lf!(c, k);
                if let (Some(before), Some(after)) = (l.marks.get(&i).cloned(), after)
                    && let Some(s) = l.step_mut(i)
                {
                    s.insert("changed".into(), json!(before != after));
                }
                l.marks.remove(&i);
                c.check_or_gate(k, i, attempt);
            });
            return;
        }
        self.check_or_gate(k, i, attempt);
    }

    fn check_or_gate(&mut self, k: u64, i: usize, attempt: u64) {
        let l = lf!(self, k);
        let has_check = def_at(&l.workflow, i)
            .and_then(|d| st(d, "check"))
            .is_some_and(|c| !c.is_empty());
        if has_check {
            self.check(k, i, attempt);
        } else {
            self.gate(k, i, attempt);
        }
    }

    /// Runs the step's command; a non-zero exit ends the flow.
    fn check(&mut self, k: u64, i: usize, attempt: u64) {
        let l = lf!(self, k);
        let has_check = def_at(&l.workflow, i)
            .and_then(|d| st(d, "check"))
            .is_some_and(|c| !c.is_empty());
        if !has_check || l.step(i).is_none() || !self.owns_attempt(k, i, attempt) {
            return;
        }
        let token = self.next();
        let l = lf!(self, k);
        if let Some(s) = l.step_mut(i) {
            s.insert("status".into(), json!("checking"));
            // a wait a restart cut off: this attempt waits afresh, or not at all
            s.shift_remove("waits");
        }
        self.emit(k);
        let ctl = AbortController::new();
        let signal = ctl.signal();
        let l = lf!(self, k);
        l.checking.set(i, Check { token, ctl });
        // the runs mid-turn in the checkout first: the check reads the tree as
        // it is, and theirs is half made until the turn ends
        if self.quiet(k, i, attempt, token, signal.clone()) {
            return;
        }
        self.check_b(k, i, attempt, token, signal, false);
    }

    fn mine(&mut self, k: u64, i: usize, token: u64) -> bool {
        self.lf(k)
            .and_then(|l| l.checking.get(i))
            .is_some_and(|c| c.token == token)
    }

    fn check_b(
        &mut self,
        k: u64,
        i: usize,
        attempt: u64,
        token: u64,
        signal: AbortSignal,
        waited: bool,
    ) {
        if waited && !self.mine(k, i, token) {
            return;
        }
        if !signal.aborted() {
            let beside = self.at_work_beside(k);
            let l = lf!(self, k);
            let Some(d) = def_at(&l.workflow, i) else {
                return;
            };
            let command = st(d, "check").unwrap_or("").to_string();
            let limit = num(d, "checkMinutes").map(|m| (m * 60_000.0) as u64);
            let repo = l.work_repo();
            let fut = (self.sh.hooks.check)(&repo, &command, signal, limit);
            self.later(fut, move |c, r| {
                if !c.mine(k, i, token) {
                    return;
                }
                c.check_c(k, i, attempt, token, beside, Some(r));
            });
            return;
        }
        self.check_c(k, i, attempt, token, Vec::new(), None);
    }

    fn check_c(
        &mut self,
        k: u64,
        i: usize,
        attempt: u64,
        token: u64,
        beside_at_start: Vec<String>,
        r: Option<CheckResult>,
    ) {
        if self.mine(k, i, token)
            && let Some(l) = self.lf(k)
        {
            l.checking.delete(i);
        }
        let l = lf!(self, k);
        // stopped while it waited or ran: the check has exited now, so the stop lands
        if l.stopped_pending() {
            l.set_status(i, "failed", Some("stopped"));
            self.advance(k);
            return;
        }
        let Some(r) = r else { return };
        if !self.owns_attempt(k, i, attempt) || self.lf(k).is_none_or(|l| l.status(i) != "checking")
        {
            return;
        }
        let l = lf!(self, k);
        if r.away && is_seed_id(&l.repo.id) {
            // the check never ran: it waits for the stage runner, and no retry is spent
            let why = if r.output.is_empty() {
                STAGE_AWAY.to_string()
            } else {
                r.output.clone()
            };
            self.park(k, i, &why, "gated", ParkCause::Stage { check: true });
            return;
        }
        let Some(d) = def_at(&l.workflow, i).cloned() else {
            return;
        };
        let command = st(&d, "check").unwrap_or("").to_string();
        if let Some(s) = l.step_mut(i) {
            s.insert(
                "check".into(),
                json!({ "command": command, "exit": r.exit, "output": r.output }),
            );
        }
        if r.exit != 0 {
            // runs at work in the checkout when the check began or ended: it may
            // have read their unfinished changes, so the retry and the reader hear it
            let mut beside = beside_at_start;
            for n in self.at_work_beside(k) {
                if !beside.contains(&n) {
                    beside.push(n);
                }
            }
            let failed = format!("check failed with exit {}", r.exit);
            let reason = if beside.is_empty() {
                failed.clone()
            } else {
                let who = if beside.len() == 1 {
                    "another run".to_string()
                } else {
                    format!("{} other runs", beside.len())
                };
                format!("{failed}, with {who} at work in the checkout")
            };
            let told = format!(
                "{failed}:\n{}{}",
                tail_of(&r.output),
                if beside.is_empty() {
                    String::new()
                } else {
                    format!("\n\n{}", check_beside(&beside))
                }
            );
            let name = name_of(&d).to_string();
            let retries = num(&d, "retries").unwrap_or(0.0);
            self.refuse(k, i, &told, move |c| {
                // out of retries parks, so the sheet can show the output; no
                // retries fails as it always did
                let routes = c
                    .lf(k)
                    .is_some_and(|l| routes_check_failure(&l.workflow, &name));
                if routes {
                    let l = lf!(c, k);
                    l.set_status(i, "failed", Some(&reason));
                    c.advance(k);
                } else if retries > 0.0 {
                    c.park(k, i, &reason, "gated", ParkCause::Gate);
                } else {
                    let l = lf!(c, k);
                    l.set_status(i, "failed", Some(&reason));
                    c.fail(k, i, &reason);
                }
            });
            return;
        }
        self.gate(k, i, attempt);
    }

    /// The runs going in the flow's checkout that are not its own steps.
    /// None for a flow on a branch, whose worktree is its own.
    fn beside_runs(&mut self, k: u64) -> Vec<Value> {
        let sh = self.sh;
        let l = lf!(self, k, Vec::new());
        if l.flow.contains_key("branch") {
            return Vec::new();
        }
        let own: HashSet<String> = steps_of(&l.flow)
            .iter()
            .filter_map(|s| s.get("runId").and_then(Value::as_str))
            .map(String::from)
            .collect();
        sh.runner
            .active_runs_for(&l.repo.id)
            .into_iter()
            .filter(|r| {
                !r.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| own.contains(id))
            })
            .collect()
    }

    /// The names of the runs at work beside the flow: mid-turn, or waiting
    /// on a prompt with a turn half done.
    fn at_work_beside(&mut self, k: u64) -> Vec<String> {
        let title = self.sh.words.run_title;
        self.beside_runs(k)
            .iter()
            .filter(|r| r.get("status").and_then(Value::as_str) != Some("idle"))
            .map(title)
            .collect()
    }

    fn turning(&mut self, k: u64) -> Vec<String> {
        let title = self.sh.words.run_title;
        self.beside_runs(k)
            .iter()
            .filter(|r| r.get("status").and_then(Value::as_str) == Some("working"))
            .map(title)
            .collect()
    }

    /// Holds a step's check back while runs beside the flow are mid-turn
    /// (FR-073), listing them on the step as `waits` while it does. False
    /// when none is, so the check starts in the same stretch as before.
    fn quiet(&mut self, k: u64, i: usize, attempt: u64, token: u64, signal: AbortSignal) -> bool {
        let limit = self.sh.hooks.quiet_wait_ms.unwrap_or(CHECK_QUIET_WAIT);
        if limit <= 0 || self.turning(k).is_empty() {
            return false;
        }
        let until = self.now() + limit;
        self.clock(k, false);
        let poll = self.sh.hooks.quiet_poll_ms.unwrap_or(CHECK_QUIET_POLL);
        let holding = self.quiet_tick(k, i, token, &signal, until);
        let sh = self.sh.clone();
        self.sh.rt.spawn(async move {
            let mut holding = holding;
            while holding {
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_millis(poll)) => {}
                    () = signal.wait() => {}
                }
                let mut g = sh.lock();
                let mut c = Core {
                    st: &mut g,
                    sh: &sh,
                };
                holding = c.quiet_tick(k, i, token, &signal, until);
            }
            let mut g = sh.lock();
            let mut c = Core {
                st: &mut g,
                sh: &sh,
            };
            let l = lf!(c, k);
            if let Some(s) = l.step_mut(i) {
                s.shift_remove("waits");
            }
            if c.mine(k, i, token) && !signal.aborted() {
                c.clock(k, true);
            }
            c.emit(k);
            c.check_b(k, i, attempt, token, signal, true);
        });
        true
    }

    /// One look of the hold: whether to wait again, the step's `waits` kept
    /// to the runs still mid-turn.
    fn quiet_tick(
        &mut self,
        k: u64,
        i: usize,
        token: u64,
        signal: &AbortSignal,
        until: i64,
    ) -> bool {
        let names = self.turning(k);
        let go_on =
            !names.is_empty() && self.mine(k, i, token) && !signal.aborted() && self.now() < until;
        if !go_on {
            return false;
        }
        let l = lf!(self, k, false);
        let same = l
            .step(i)
            .and_then(|s| s.get("waits"))
            .and_then(Value::as_array)
            .is_some_and(|w| {
                w.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n")
                    == names.join("\n")
            });
        if !same {
            if let Some(s) = l.step_mut(i) {
                s.insert("waits".into(), json!(names));
            }
            self.emit(k);
        }
        true
    }

    fn gate(&mut self, k: u64, i: usize, attempt: u64) {
        let l = lf!(self, k);
        let Some(d) = def_at(&l.workflow, i).cloned() else {
            return;
        };
        if l.step(i).is_none() || !self.owns_attempt(k, i, attempt) {
            return;
        }
        match st(&d, "gate") {
            Some("continue") => self.pass(k, i),
            Some("ask") => self.park(
                k,
                i,
                "this step asks before the next one starts",
                "gated",
                ParkCause::Gate,
            ),
            Some("verdict") => self.verdict_gate(k, i, attempt),
            Some("judge") => self.judge_gate(k, i, &d, attempt),
            _ => {}
        }
    }

    fn verdict_gate(&mut self, k: u64, i: usize, attempt: u64) {
        let sh = self.sh;
        if sh.hooks.evaluator.is_none() {
            self.park(
                k,
                i,
                "no gateway key, so the verdict is yours",
                "gated",
                ParkCause::Gate,
            );
            return;
        }
        let l = lf!(self, k);
        if let Some(b) = l.branch() {
            let fut = self.read_branch(&b);
            self.later(fut, move |c, read| {
                c.verdict_ask(k, i, attempt, read.map(|r| r != "nothing"))
            });
            return;
        }
        if let Some(status) = &sh.hooks.status {
            let before = l.before.clone();
            let fut = status(st(&l.flow, "repoId").unwrap_or(""));
            self.later(fut, move |c, res| {
                let changed = match res {
                    Ok(Some(st)) => Some(status_fingerprint(Some(&st)) != before),
                    _ => None,
                };
                c.verdict_ask(k, i, attempt, changed);
            });
            return;
        }
        self.verdict_ask(k, i, attempt, None);
    }

    fn verdict_ask(&mut self, k: u64, i: usize, attempt: u64, changed: Option<bool>) {
        if !self.owns_attempt(k, i, attempt) {
            return;
        }
        let l = lf!(self, k);
        let step = l.step(i).cloned().unwrap_or_default();
        let check = step
            .get("check")
            .and_then(|c| c.get("output"))
            .and_then(Value::as_str);
        let state = verdict_state(st(&step, "summary").unwrap_or(""), check, changed);
        let Some(evaluator) = &self.sh.hooks.evaluator else {
            return;
        };
        let fut = evaluator(state);
        self.later(fut, move |c, res| {
            if !c.owns_attempt(k, i, attempt) || c.lf(k).is_none_or(|l| l.status(i) != "checking") {
                return;
            }
            match res {
                Ok(answers) => {
                    let v = decide(&answers);
                    let l = lf!(c, k);
                    if let Some(s) = l.step_mut(i) {
                        s.insert("verdict".into(), v.clone());
                    }
                    if v["go"] == true {
                        c.pass(k, i);
                    } else {
                        let reason = v["reason"]
                            .as_str()
                            .unwrap_or("the verdict said no")
                            .to_string();
                        c.refuse(k, i, &reason, |c| {
                            c.park(k, i, &reason, "gated", ParkCause::Gate)
                        });
                    }
                }
                Err(e) => c.park(
                    k,
                    i,
                    &format!("verdict unavailable: {e}"),
                    "gated",
                    ParkCause::Gate,
                ),
            }
        });
    }

    fn judge_gate(&mut self, k: u64, i: usize, d: &Map<String, Value>, attempt: u64) {
        if self.sh.hooks.judge.is_none() {
            self.park(
                k,
                i,
                "no gateway key, so the judgment is yours",
                "gated",
                ParkCause::Gate,
            );
            return;
        }
        let paths = words(d, "evidence");
        let missing: Vec<EvidenceFile> = paths
            .iter()
            .map(|p| EvidenceFile {
                path: p.clone(),
                text: None,
            })
            .collect();
        let task = st(d, "body").unwrap_or("").to_string();
        let sh = self.sh;
        if let (false, Some(evidence)) = (paths.is_empty(), &sh.hooks.evidence) {
            let l = lf!(self, k);
            let fut = evidence(&l.work_repo(), &paths);
            self.later(fut, move |c, res| {
                c.judge_ask(k, i, attempt, &task, res.unwrap_or(missing))
            });
            return;
        }
        self.judge_ask(k, i, attempt, &task, missing);
    }

    fn judge_ask(&mut self, k: u64, i: usize, attempt: u64, task: &str, files: Vec<EvidenceFile>) {
        if !self.owns_attempt(k, i, attempt) || self.lf(k).is_none_or(|l| l.status(i) != "checking")
        {
            return;
        }
        let l = lf!(self, k);
        let step = l.step(i).cloned().unwrap_or_default();
        let check = step
            .get("check")
            .and_then(|c| c.get("output"))
            .and_then(Value::as_str);
        let state = judge_state(task, st(&step, "summary").unwrap_or(""), check, &files);
        let Some(judge) = &self.sh.hooks.judge else {
            return;
        };
        let fut = judge(state);
        self.later(fut, move |c, res| {
            if !c.owns_attempt(k, i, attempt) || c.lf(k).is_none_or(|l| l.status(i) != "checking") {
                return;
            }
            match res {
                Ok(answers) => {
                    let j = decide_judge(&answers);
                    let l = lf!(c, k);
                    if let Some(s) = l.step_mut(i) {
                        s.insert("judgment".into(), j.clone());
                    }
                    if j["go"] == true {
                        c.pass(k, i);
                    } else if j["rejected"] == true {
                        let why = j["reason"]
                            .as_str()
                            .unwrap_or("the judge turned the work down")
                            .to_string();
                        c.park(k, i, &why, "gated", ParkCause::Gate);
                    } else {
                        let reason = j["reason"]
                            .as_str()
                            .unwrap_or("the judge said no")
                            .to_string();
                        c.refuse(k, i, &reason, |c| {
                            c.park(k, i, &reason, "gated", ParkCause::Gate)
                        });
                    }
                }
                Err(e) => c.park(
                    k,
                    i,
                    &format!("judgment unavailable: {e}"),
                    "gated",
                    ParkCause::Gate,
                ),
            }
        });
    }

    fn park(&mut self, k: u64, i: usize, reason: &str, status: &str, cause: ParkCause) {
        let now = self.now();
        let l = lf!(self, k);
        if l.step(i).is_none() {
            return;
        }
        l.set_status(i, status, Some(reason));
        l.parks.set(i, cause);
        if cause == ParkCause::Capacity {
            l.held_since = Some(now);
        }
        if l.pending.is_none() {
            l.pending = Some(Pending::Park(i));
            self.show_park(k, Some(i));
        }
        self.advance(k);
    }

    fn show_park(&mut self, k: u64, i: Option<usize>) {
        let l = lf!(self, k);
        let cause = i.and_then(|i| l.parks.get(i).copied());
        l.flow.shift_remove("parkedFor");
        l.flow.shift_remove("stageCheck");
        l.flow.shift_remove("backTo");
        if let Some(c) = cause.filter(|c| *c != ParkCause::Gate) {
            l.flow.insert("parkedFor".into(), json!(c.kind()));
        }
        if cause == Some(ParkCause::Stage { check: true }) {
            l.flow.insert("stageCheck".into(), json!(true));
        }
        if let Some(i) = i {
            self.say_back(k, i);
        }
    }

    /// Puts on the flow the step a retry at `i` goes back to, read the way
    /// `resume` reads it, so the page's word and what the retry does agree.
    fn say_back(&mut self, k: u64, i: usize) {
        let back = self.back_of(k, i);
        let l = lf!(self, k);
        l.flow.shift_remove("backTo");
        if let Some(to) = back
            .and_then(|b| def_at(&l.workflow, b))
            .map(|d| name_of(d).to_string())
            .filter(|n| !n.is_empty())
        {
            l.flow.insert("backTo".into(), json!(to));
        }
    }

    fn fail(&mut self, k: u64, i: usize, reason: &str) {
        let l = lf!(self, k);
        if l.step(i).is_none() {
            return;
        }
        l.set_status(i, "failed", Some(reason));
        // An end takes precedence over a park; an explicit stop wins over a failure.
        if !l.ends() {
            l.pending = Some(Pending::End(End::Failed, Some(reason.to_string())));
        }
        self.advance(k);
    }

    fn pass(&mut self, k: u64, i: usize) {
        let l = lf!(self, k);
        let Some(s) = l.step_mut(i) else { return };
        s.insert("status".into(), json!("passed"));
        s.shift_remove("reason");
        l.flow.shift_remove("retryReason");
        self.advance(k);
    }

    fn skip(&mut self, k: u64, i: usize) {
        let l = lf!(self, k);
        let Some(d) = def_at(&l.workflow, i) else {
            return;
        };
        let reason = format!(
            "none of its conditions held: {}",
            words(d, "when").join(", ")
        );
        l.set_status(i, "skipped", Some(&reason));
    }

    fn fingerprint(&mut self, k: u64) -> BoxFuture<Option<String>> {
        let repo = self.lf(k).map(|l| l.work_repo());
        match (&self.sh.hooks.fingerprint, repo) {
            (Some(hook), Some(repo)) => {
                let fut = hook(&repo);
                Box::pin(async move { fut.await.ok().flatten() })
            }
            _ => Box::pin(async { None }),
        }
    }

    /// What the branch's worktree holds, or None when it cannot be read.
    fn read_branch(&self, b: &Map<String, Value>) -> BoxFuture<Option<String>> {
        match &self.sh.hooks.branch_state {
            Some(hook) => {
                let fut = hook(b);
                Box::pin(async move { fut.await.ok() })
            }
            None => Box::pin(async { None }),
        }
    }

    fn activity(&mut self, k: u64) {
        let sh = self.sh;
        let l = lf!(self, k);
        let indices = l.live_steps();
        let mut waiting = false;
        let mut working = false;
        for i in indices {
            let run = l
                .step(i)
                .and_then(|s| st(s, "runId"))
                .filter(|r| !r.is_empty())
                .and_then(|r| sh.runner.get(r));
            let run_status = run
                .as_ref()
                .and_then(|r| r.get("status"))
                .and_then(Value::as_str);
            if run_status == Some("waiting") {
                waiting = true;
            }
            if l.status(i) == "checking" || run.is_none() || run_status != Some("waiting") {
                working = true;
            }
        }
        l.flow.insert(
            "status".into(),
            json!(if waiting { "waiting" } else { "working" }),
        );
        self.clock(k, working);
    }

    fn advance(&mut self, k: u64) {
        let l = lf!(self, k);
        if l.advancing {
            l.advance_again = true;
            return;
        }
        l.advancing = true;
        loop {
            let Some(l) = self.lf(k) else { return };
            l.advance_again = false;
            self.advance_once(k);
            match self.lf(k) {
                Some(l) if l.advance_again => {}
                _ => break,
            }
        }
        if let Some(l) = self.lf(k) {
            l.advancing = false;
        }
    }

    fn advance_once(&mut self, k: u64) {
        let l = lf!(self, k);
        if !l.active() {
            return;
        }
        if let Some(pending) = l.pending.clone() {
            if !l.live_steps().is_empty() {
                self.activity(k);
                self.emit(k);
                return;
            }
            l.pending = None;
            match pending {
                Pending::End(end, error) => {
                    self.finish(k, end.word(), error.as_deref());
                }
                Pending::Park(p) => {
                    l.flow.insert("current".into(), json!(p));
                    self.show_park(k, Some(p));
                    if let Some(l) = self.lf(k) {
                        l.flow.insert("status".into(), json!("gated"));
                    }
                    self.clock(k, false);
                    self.emit(k);
                }
            }
            return;
        }
        let count = steps_of(&l.flow).len();
        if let Some(parked) = (0..count).find(|&i| matches!(l.status(i), "gated" | "held")) {
            l.pending = Some(Pending::Park(parked));
            self.show_park(k, Some(parked));
            // A working record may have been saved while its park drained a
            // sibling. Only those interrupted siblings restart.
            let interrupted = self.lf(k).map(|l| l.restarting.clone()).unwrap_or_default();
            for i in interrupted {
                let Some(l) = self.lf(k) else { return };
                if l.status(i) != "pending" || !l.active() || l.ends() {
                    continue;
                }
                self.run_step(k, i);
            }
            if let Some(l) = self.lf(k) {
                l.advance_again = true;
            }
            return;
        }
        loop {
            let Some(l) = self.lf(k) else { return };
            let skips: Vec<usize> = ready(&l.flow, &l.workflow)
                .into_iter()
                .filter(|&i| !when_holds(&l.flow, &l.workflow, i))
                .collect();
            if skips.is_empty() {
                break;
            }
            for i in skips {
                self.skip(k, i);
            }
        }
        let l = lf!(self, k);
        for i in ready(&l.flow, &l.workflow) {
            let l = lf!(self, k);
            let live = l.live_steps();
            if live.len() >= FLOW_PARALLEL {
                break;
            }
            let Some(d) = def_at(&l.workflow, i).cloned() else {
                continue;
            };
            if l.step(i).is_none() {
                continue;
            }
            let writer = live
                .iter()
                .copied()
                .find(|&n| defs(&l.workflow).get(n).is_some_and(|o| !read_only_step(o)));
            if !read_only_step(&Value::Object(d.clone()))
                && let Some(w) = writer
            {
                let wname = def_at(&l.workflow, w).map_or("", name_of).to_string();
                if let Some(s) = l.step_mut(i) {
                    s.insert(
                        "reason".into(),
                        json!(format!("waits for {wname} (both change the tree)")),
                    );
                }
                continue;
            }
            if st(&d, "mode") == Some("manual") {
                self.park(
                    k,
                    i,
                    &format!("{} waits for your go", name_of(&d)),
                    "held",
                    ParkCause::Gate,
                );
                continue;
            }
            self.run_step(k, i);
            let l = lf!(self, k);
            if l.ends() || is(&l.flow, "parkedFor") {
                break;
            }
        }
        let l = lf!(self, k);
        if !l.active() {
            return;
        }
        if !l.live_steps().is_empty() {
            self.activity(k);
            self.emit(k);
            return;
        }
        if l.pending.is_some() {
            l.advance_again = true;
            return;
        }
        if (0..count).all(|i| !matches!(l.status(i), "pending" | "gated" | "held")) {
            self.finish(k, "done", None);
        }
    }

    fn finish(&mut self, k: u64, status: &str, error: Option<&str>) {
        let l = lf!(self, k);
        if !l.active() {
            return;
        }
        if let Some(h) = l.stopping.take() {
            h.abort();
        }
        l.attempts.clear();
        let tokens: Vec<u64> = l.starting.0.iter().map(|(_, s)| s.token).collect();
        for t in tokens {
            self.finish_start(k, t);
        }
        self.clock(k, false);
        let l = lf!(self, k);
        l.flow.insert("status".into(), json!(status));
        l.flow.shift_remove("retryReason");
        l.flow.insert("endedAt".into(), json!(now_ms()));
        if let Some(e) = error.filter(|e| !e.is_empty()) {
            l.flow.insert("error".into(), json!(e));
        }
        for i in 0..steps_of(&l.flow).len() {
            if l.status(i) == "pending" {
                l.set_status(i, "skipped", None);
            }
        }
        let released = l.released_runs.as_ref().map(|r| r.0);
        if status != "done" {
            l.released_runs = None;
        }
        let fleet = st(&l.flow, "fleetId")
            .filter(|f| !f.is_empty())
            .map(String::from);
        self.emit(k);
        if let Some(f) = fleet {
            self.pump(&f);
        }
        self.settle(k, released);
    }

    /// The settlement's end: the done flow's released runs go, unless a
    /// pick-up holds newer ones.
    fn settled(&mut self, k: u64, released: Option<u64>) {
        let l = lf!(self, k);
        if l.released_runs.as_ref().map(|r| r.0) == released {
            l.released_runs = None;
        }
    }

    fn settle(&mut self, k: u64, released: Option<u64>) {
        let sh = self.sh;
        let l = lf!(self, k);
        if let Some(b) = l.branch() {
            return self.settle_branch(k, b, released);
        }
        if !truthy(l.workflow.get("expectsChange")) {
            return self.settled(k, released);
        }
        let Some(status) = &sh.hooks.status else {
            return self.settled(k, released);
        };
        let lifecycle = l.lifecycle;
        let before = l.before.clone();
        let fut = status(st(&l.flow, "repoId").unwrap_or(""));
        self.later(fut, move |c, res| {
            let after = match res {
                Ok(Some(st)) => Some(status_fingerprint(Some(&st))),
                _ => None,
            };
            // dismissed or pruned while the read was out: saving it would bring it back
            let Some(l) = c.lf(k) else { return };
            if l.lifecycle != lifecycle {
                return c.settled(k, released);
            }
            if let Some(after) = after.filter(|_| !l.active()) {
                l.flow.insert(
                    "outcome".into(),
                    json!(if after == before {
                        "unchanged"
                    } else {
                        "changed"
                    }),
                );
                c.emit(k);
            }
            c.settled(k, released);
        });
    }

    /// A flow on a branch, ended: its worktree read into the branch's state
    /// and outcome, and a done flow's branch handed to the landing queue.
    fn settle_branch(&mut self, k: u64, b: Map<String, Value>, released: Option<u64>) {
        let l = lf!(self, k);
        let lifecycle = l.lifecycle;
        let runs: Vec<String> = steps_of(&l.flow)
            .iter()
            .filter_map(|s| s.get("runId").and_then(Value::as_str))
            .filter(|r| !r.is_empty())
            .map(String::from)
            .collect();
        let releases: Vec<BoxFuture<()>> = runs
            .iter()
            .filter_map(|r| self.sh.runner.when_released(r))
            .collect();
        if releases.is_empty() {
            return self.settle_branch_read(k, b, lifecycle, released);
        }
        let all: BoxFuture<()> = Box::pin(async move {
            for r in releases {
                r.await;
            }
        });
        self.later(all, move |c, ()| {
            c.settle_branch_read(k, b, lifecycle, released)
        });
    }

    fn settle_branch_read(
        &mut self,
        k: u64,
        b: Map<String, Value>,
        lifecycle: u64,
        released: Option<u64>,
    ) {
        let l = lf!(self, k);
        if l.lifecycle != lifecycle || l.active() {
            return self.settled(k, released);
        }
        let fut = self.read_branch(&b);
        self.later(fut, move |c, read| {
            let read = read.unwrap_or_else(|| "nothing".into());
            // dismissed or pruned while the read was out: saving it would bring it back
            let l = lf!(c, k);
            if l.lifecycle != lifecycle || l.active() {
                return c.settled(k, released);
            }
            l.flow
                .insert("branch".into(), Value::Object(branch_of(&b, &read)));
            l.flow.insert(
                "outcome".into(),
                json!(if read == "nothing" {
                    "unchanged"
                } else {
                    "changed"
                }),
            );
            c.emit(k);
            let sh = c.sh;
            let l = lf!(c, k);
            if st(&l.flow, "status") == Some("done") {
                let last = steps_of(&l.flow)
                    .iter()
                    .rev()
                    .find_map(|s| {
                        s.get("runId")
                            .and_then(Value::as_str)
                            .filter(|r| !r.is_empty())
                    })
                    .map(String::from);
                let run = last.as_deref().and_then(|id| {
                    l.released_runs
                        .as_ref()
                        .and_then(|(_, runs)| runs.get(id))
                        .cloned()
                });
                if let Some(hook) = &sh.hooks.on_branch_end {
                    hook(&l.flow, last.as_deref(), run.as_ref());
                }
            }
            c.settled(k, released);
        });
    }
}

/// What a step's preparation carries across its awaits.
struct StepPrep {
    k: u64,
    i: usize,
    token: u64,
    attempt: u64,
    spec: Value,
    agent: Value,
    resume: Option<String>,
}

/// `flow.spent ??= { runs: 0, workMs: 0 }`
fn spent_of(flow: &mut Flow) -> &mut Map<String, Value> {
    if !flow.get("spent").is_some_and(Value::is_object) {
        flow.insert("spent".into(), json!({ "runs": 0, "workMs": 0 }));
    }
    flow.get_mut("spent")
        .and_then(Value::as_object_mut)
        .expect("spent was just set")
}

/// The spent runs and working time, the time since the clock last started included.
fn spent_now(l: &mut LiveFlow, now: i64) -> Value {
    let since = l.since;
    let s = spent_of(&mut l.flow);
    let runs = num(s, "runs").unwrap_or(0.0);
    let work = num(s, "workMs").unwrap_or(0.0) + since.map_or(0.0, |t| now as f64 - t);
    json!({ "runs": crate::js::num(runs), "workMs": crate::js::num(work) })
}

/// `restoredEnd()`: the terminal intent a record kept, checked.
fn restored_end(v: Option<&Value>) -> Result<Option<(End, Option<String>)>, String> {
    let Some(v) = v else {
        return Ok(None);
    };
    let bad = || "invalid pending flow end".to_string();
    let o = v.as_object().ok_or_else(bad)?;
    let end = match o.get("end").and_then(Value::as_str) {
        Some("failed") => End::Failed,
        Some("stopped") => End::Stopped,
        _ => return Err(bad()),
    };
    let error = match o.get("error") {
        None => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err(bad()),
    };
    Ok(Some((end, error)))
}

/// `restoredParks()`: each parked step's cause a record kept, checked.
fn restored_parks(v: Option<&Value>, count: usize) -> Result<Ordered<ParkCause>, String> {
    let mut parks = Ordered::default();
    let Some(v) = v else {
        return Ok(parks);
    };
    let list = v.as_array().ok_or("invalid flow parks")?;
    for entry in list {
        let step = entry
            .get("step")
            .and_then(Value::as_f64)
            .filter(|n| n.fract() == 0.0 && *n >= 0.0 && (*n as usize) < count);
        let cause = entry
            .get("cause")
            .filter(|c| c.is_object() && c.get("kind").is_some());
        let (Some(step), Some(cause)) = (step, cause) else {
            return Err("invalid flow park".into());
        };
        let kind = cause.get("kind").and_then(Value::as_str);
        let c = match (kind, cause.get("check")) {
            (Some("stage"), Some(Value::Bool(check))) => ParkCause::Stage { check: *check },
            (Some("gate"), _) => ParkCause::Gate,
            (Some("budget"), _) => ParkCause::Budget,
            (Some("capacity"), _) => ParkCause::Capacity,
            (Some("failed"), _) => ParkCause::Failed,
            _ => return Err("invalid flow park cause".into()),
        };
        parks.set(step as usize, c);
    }
    Ok(parks)
}

#[cfg(test)]
mod tests;
