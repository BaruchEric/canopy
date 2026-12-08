//! `flow-runner.test.ts`: graph dispatch through the real `Runner`, only
//! the harness process replaced. The runner's changes reach the engine
//! through a `RunFeed`, as canopy-server delivers them, since the engine
//! may hold its lock inside the call that made the change; a case drains
//! it before it asks the engine anything, where the TypeScript's runner
//! would have told the engine inside the change.

use super::*;
use crate::agent::default_agent;
use crate::driver::{DriveExit, DriverCaps, RunCtx, RunDriver};
use crate::flow::{FlowHooks, FlowWords, Flows, StartOpts, StepAgent, fixed_agent};
use crate::runlog::{DiskRunLogger, DiskRunLoggerOpts, RunLogger};
use crate::runner::{RunnerHooks, RunnerOptions};
use crate::runtypes::{Run, RunBranchState, RunResult, RunStatus, StepKind};
use crate::workflow::{WorkflowMeta, parse_workflow};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

fn repo() -> Repo {
    Repo {
        id: "graph".into(),
        name: "graph".into(),
        path: "/scratch/graph".into(),
        group: String::new(),
        source: "root".into(),
        status: None,
        ..Repo::default()
    }
}

async fn flush() {
    tokio::time::sleep(Duration::from_millis(60)).await;
}

fn workflow(text: &str) -> Value {
    let e = parse_workflow(
        &format!("---\nblurb: b\n---\n\n{text}"),
        &WorkflowMeta {
            name: "graph".into(),
            source: "user".into(),
            file: "/graph.md".into(),
        },
    );
    assert_eq!(e["ok"], true, "{}", e["error"]);
    e["workflow"].clone()
}

fn fan() -> Value {
    workflow(
        "## Build\ntools: git-commit\n\nbuild\n\n## Lint\nafter: Build\ntools: read\n\nlint\n\n## Docs\nafter: Build\ntools: read\n\ndocs\n\n## Ship\nafter: Lint, Docs\nmode: manual\n\nship\n",
    )
}

fn branch_map(origin: &str) -> Map<String, Value> {
    json!({ "name": format!("run/{origin}"), "target": "main", "base": "base", "dir": format!("/scratch/{origin}"), "state": "working", "origin": origin, "work": "w-test2345" })
        .as_object()
        .unwrap()
        .clone()
}

fn flow_branch(origin: &str) -> FlowBranch {
    FlowBranch {
        branch: branch_map(origin),
        start_note: None,
        prepare: None,
    }
}

fn run_branch(origin: &str) -> BranchStart {
    BranchStart {
        branch: Some(serde_json::from_value(Value::Object(branch_map(origin))).unwrap()),
        ..BranchStart::default()
    }
}

fn agent() -> StepAgent {
    fixed_agent(default_agent())
}

fn words() -> FlowWords {
    FlowWords {
        later_priority: |p| crate::capacity::later_priority(p).to_string(),
        limited_words: |l, now| {
            crate::capacity::limited_words(
                l.and_then(crate::capacity::Limited::from_value).as_ref(),
                now as f64,
            )
        },
        capacity_held_error: crate::capacity::CAPACITY_HELD_ERROR,
        run_title: |r| {
            let s = |k: &str| r.get(k).and_then(Value::as_str);
            crate::runname::title_of(s("name"), s("note").unwrap_or(""), s("verb").unwrap_or(""))
        },
    }
}

/// The local graph test's driver: it keeps the ctx, names a session, and a
/// stop ends the process unless `stop_keeps`.
struct Driver {
    ctx: Mutex<Option<Arc<RunCtx>>>,
    stops: AtomicUsize,
    stop_keeps: bool,
}

impl Driver {
    fn ctx(&self) -> Option<Arc<RunCtx>> {
        self.ctx.lock().unwrap().clone()
    }
    fn run_id(&self) -> String {
        self.ctx()
            .and_then(|c| {
                c.env
                    .iter()
                    .find(|(k, _)| k == "CANOPY_RUN")
                    .map(|(_, v)| v.clone())
            })
            .unwrap_or_else(|| "missing".into())
    }
    fn result(&self, problem: Option<&str>) {
        let ctx = self.ctx().expect("driver not started");
        ctx.result(
            RunResult {
                text: "done".into(),
                duration_ms: 1.0,
                turns: 1.0,
                ..Default::default()
            },
            problem.map(String::from),
        );
    }
    fn exit(&self, code: i32) {
        if let Some(ctx) = self.ctx() {
            ctx.exited(DriveExit {
                code: Some(code),
                ..Default::default()
            });
        }
    }
    fn end(&self, problem: Option<&str>) {
        self.result(problem);
        self.exit(if problem.is_some() { 1 } else { 0 });
    }
    fn working(&self) -> bool {
        self.ctx().is_some_and(|c| c.status() == RunStatus::Working)
    }
}

impl RunDriver for Driver {
    fn harness(&self) -> &'static str {
        "claude"
    }
    fn label(&self) -> &'static str {
        "Local graph test"
    }
    fn caps(&self) -> DriverCaps {
        DriverCaps::default()
    }
    fn check(&self) -> Option<String> {
        None
    }
    fn start(&self, ctx: Arc<RunCtx>, _message: String) {
        let id = ctx
            .env
            .iter()
            .find(|(k, _)| k == "CANOPY_RUN")
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        *self.ctx.lock().unwrap() = Some(ctx.clone());
        ctx.session(&format!("session-{id}"));
    }
    fn say(&self, _text: String) {}
    fn stop(&self) {
        self.stops.fetch_add(1, Ordering::Relaxed);
        if !self.stop_keeps
            && let Some(ctx) = self.ctx()
        {
            ctx.exited(DriveExit::default());
        }
    }
}

type Drivers = Arc<Mutex<Vec<Arc<Driver>>>>;
/// each branch handoff: the run id and the released run
type Handed = Arc<Mutex<Vec<(String, Option<Value>)>>>;

struct Setup {
    feed: RunFeed,
    runner: Runner,
    flows: Flows,
    drivers: Drivers,
    saved: Arc<Mutex<Vec<Value>>>,
    reads: Arc<Mutex<Vec<String>>>,
    handed: Handed,
}

impl Setup {
    fn driver(&self, n: usize) -> Arc<Driver> {
        self.drivers.lock().unwrap()[n].clone()
    }
    fn count(&self) -> usize {
        self.drivers.lock().unwrap().len()
    }
    fn last(&self) -> Arc<Driver> {
        self.drivers.lock().unwrap().last().unwrap().clone()
    }
    fn active(&self) -> usize {
        self.drivers
            .lock()
            .unwrap()
            .iter()
            .filter(|d| d.working())
            .count()
    }
    fn flow(&self, id: &str) -> Map<String, Value> {
        self.flows.get(id).expect("the flow is kept")
    }
    fn statuses(&self, id: &str) -> Vec<String> {
        self.flow(id)["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["status"].as_str().unwrap_or("").to_string())
            .collect()
    }
    fn reads(&self) -> Vec<String> {
        self.reads.lock().unwrap().clone()
    }
}

/// `setup()`, or `releaseFixture()` with `release` set: a driver whose stop
/// does not end its process, hooks that note each read, and a logger when
/// `logged`.
fn setup_with(release: bool, logged: Option<String>) -> Setup {
    let drivers: Drivers = Arc::default();
    let slot: Arc<OnceLock<Flows>> = Arc::new(OnceLock::new());
    let feed_slot = slot.clone();
    let feed = RunFeed::new(move |run: Value, inside: bool| {
        if let Some(f) = feed_slot.get()
            && !inside
        {
            f.on_run(&run);
        }
    });
    let pushing = feed.clone();
    let state = if release {
        RunBranchState::Ready
    } else {
        RunBranchState::Nothing
    };
    let hooks = RunnerHooks {
        on_change: Arc::new(move |run: &Run| pushing.push(run)),
        on_gone: Arc::new(|_| {}),
        on_heard: None,
        status: None,
        branch_state: Some(Arc::new(move |_| Box::pin(async move { Ok(state) }))),
    };
    let made = drivers.clone();
    let log: Option<Arc<dyn RunLogger>> = logged.map(|dir| {
        let l: Arc<dyn RunLogger> = Arc::new(DiskRunLogger::new(DiskRunLoggerOpts {
            dir: Some(format!("{dir}/logs")),
            env: Some(Arc::new(Vec::new)),
            applied_file: Some(format!("{dir}/none")),
            ..Default::default()
        }));
        l
    });
    let runner = Runner::new(
        hooks,
        RunnerOptions {
            log,
            driver: Some(Arc::new(move |_h: &str| -> Arc<dyn RunDriver> {
                let d = Arc::new(Driver {
                    ctx: Mutex::new(None),
                    stops: AtomicUsize::new(0),
                    stop_keeps: release,
                });
                made.lock().unwrap().push(d.clone());
                d
            })),
            ..RunnerOptions::default()
        },
    );
    let saved: Arc<Mutex<Vec<Value>>> = Arc::default();
    let reads: Arc<Mutex<Vec<String>>> = Arc::default();
    let handed: Handed = Arc::default();
    let (s, r1, r2, r3, h) = (
        saved.clone(),
        reads.clone(),
        reads.clone(),
        reads.clone(),
        handed.clone(),
    );
    let mut hooks = FlowHooks {
        check: Box::new(move |_, _, _, _| {
            r1.lock().unwrap().push("check".into());
            Box::pin(async {
                crate::flow::CheckResult {
                    exit: 0,
                    output: "ok".into(),
                    away: false,
                }
            })
        }),
        save: Some(Box::new(move |rec| s.lock().unwrap().push(rec.clone()))),
        ..FlowHooks::default()
    };
    if release {
        hooks.fingerprint = Some(Box::new(move |_| {
            let mut r = r2.lock().unwrap();
            r.push("fingerprint".into());
            let n = r.len();
            Box::pin(async move { Ok(Some(n.to_string())) })
        }));
        hooks.branch_state = Some(Box::new(move |_| {
            r3.lock().unwrap().push("branch".into());
            Box::pin(async { Ok("ready".to_string()) })
        }));
        hooks.on_branch_end = Some(Box::new(move |_, run_id, run| {
            h.lock()
                .unwrap()
                .push((run_id.unwrap_or("missing").to_string(), run.cloned()));
        }));
    }
    let runner_dyn: Arc<dyn FlowRunner> = Arc::new(runner.clone());
    let flows = Flows::new(runner_dyn, hooks, words());
    let _ = slot.set(flows.clone());
    Setup {
        feed,
        runner,
        flows,
        drivers,
        saved,
        reads,
        handed,
    }
}

fn setup() -> Setup {
    setup_with(false, None)
}

fn start(s: &Setup, wf: Value, note: &str, branch: Option<FlowBranch>) -> String {
    let f = s
        .flows
        .start(
            repo(),
            wf,
            note,
            agent(),
            StartOpts {
                branch,
                ..StartOpts::default()
            },
        )
        .unwrap();
    f["id"].as_str().unwrap().to_string()
}

fn step_run(s: &Setup, id: &str, i: usize) -> String {
    s.flow(id)["steps"][i]["runId"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

fn ask(note: &str) -> StartArgs {
    StartArgs::new(
        repo(),
        "ask",
        crate::actions::action_spec("ask").unwrap(),
        note,
        default_agent(),
    )
}

#[tokio::test]
async fn checkout_siblings_coexist_the_checkout_stays_open_to_other_runs_and_held_ship_starts_only_on_continue()
 {
    let s = setup();
    let id = start(&s, fan(), "", None);
    s.driver(0).end(None);
    flush().await;
    assert_eq!(s.statuses(&id), ["passed", "running", "running", "pending"]);
    assert_eq!(s.active(), 2);
    // a plain run may start beside the steps (FR-073); a second workflow may not
    assert_eq!(s.runner.checkout_refusal(&repo(), None), None);
    let again = s
        .flows
        .start(repo(), fan(), "another flow", agent(), StartOpts::default());
    assert!(again.unwrap_err().contains("already has"));
    s.driver(1).end(None);
    flush().await;
    assert_eq!(s.statuses(&id)[3], "pending");
    s.driver(2).end(None);
    flush().await;
    assert_eq!(s.statuses(&id)[3], "held");
    s.flows
        .resume(&id, crate::flow::FlowChoice::Continue)
        .unwrap();
    assert_eq!(s.count(), 4);
    assert_eq!(s.statuses(&id)[3], "running");
    s.driver(3).end(None);
    flush().await;
    assert_eq!(s.flow(&id)["status"], "done");
}

#[tokio::test]
async fn a_workflow_starts_beside_a_run_at_work_and_a_chat_between_turns_and_runs_start_beside_it()
{
    let s = setup();
    let job = s.runner.start(ask("look around")).unwrap();
    let chat = s
        .runner
        .start(StartArgs::new(
            repo(),
            "chat",
            crate::actions::action_spec("chat").unwrap(),
            "",
            default_agent(),
        ))
        .unwrap();
    let id = start(&s, fan(), "", None);
    assert_eq!(s.statuses(&id)[0], "running");
    let going: Vec<String> = s
        .runner
        .active_runs_for("graph")
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert!(going.contains(&job.id) && going.contains(&chat.id));
    // one workflow at a time in a checkout
    let again = s
        .flows
        .start(repo(), fan(), "another flow", agent(), StartOpts::default());
    assert!(again.unwrap_err().contains("already has"));
    // a message into the chat mid-flow does not stop the flow's next steps
    let _ = s
        .runner
        .say(&chat.id, "what is this workflow doing?", false);
    // and another job starts while the flow's step is at work
    let late = s.runner.start(ask("one more look")).unwrap();
    assert_eq!(late.status, RunStatus::Working);
    let first = step_run(&s, &id, 0);
    let d = s
        .drivers
        .lock()
        .unwrap()
        .iter()
        .find(|d| d.run_id() == first)
        .cloned()
        .unwrap();
    d.end(None);
    flush().await;
    assert_eq!(s.statuses(&id), ["passed", "running", "running", "pending"]);
    s.flows.stop(&id).unwrap();
    flush().await;
    s.runner.stop_all();
}

#[tokio::test]
async fn the_real_runner_preserves_the_engines_three_step_cap_and_one_writer_queue() {
    let s = setup();
    let graph = workflow(
        "## A\n\na\n\n## B\nafter: A\ntools: git-commit\n\nb\n\n## C\nafter: A\ntools: read\n\nc\n\n## D\nafter: A\ntools: read\n\nd\n\n## E\nafter: A\ntools: git-commit\n\ne\n",
    );
    let id = start(&s, graph, "", None);
    s.driver(0).end(None);
    flush().await;
    assert_eq!(
        s.statuses(&id),
        ["passed", "running", "running", "running", "pending"]
    );
    assert_eq!(s.active(), 3);
    assert!(s.flow(&id)["steps"][4].get("reason").is_none());
    s.driver(2).end(None);
    flush().await;
    assert_eq!(
        s.flow(&id)["steps"][4]["reason"],
        "waits for B (both change the tree)"
    );
    s.driver(1).end(None);
    flush().await;
    assert_eq!(s.statuses(&id)[4], "running");
    assert_eq!(s.active(), 2);
    s.flows.stop(&id).unwrap();
    flush().await;
    assert_eq!(s.flow(&id)["status"], "stopped");
    assert_eq!(s.active(), 0);
}

#[tokio::test]
async fn branch_siblings_reuse_one_origin_slot_at_the_cap_and_stop_frees_only_their_slot() {
    let s = setup();
    let graph = workflow(
        "## Build\n\nbuild\n\n## A\nafter: Build\ntools: read\n\na\n\n## B\nafter: Build\ntools: read\n\nb\n\n## C\nafter: Build\ntools: read\n\nc\n",
    );
    for origin in ["other-a", "other-b"] {
        let mut a = ask(if origin == "other-a" {
            "first"
        } else {
            "second"
        });
        a.branch = Some(run_branch(origin));
        s.runner.start(a).unwrap();
    }
    let id = start(&s, graph, "", Some(flow_branch("flow-tree")));
    s.driver(2).end(None);
    flush().await;
    assert_eq!(s.statuses(&id), ["passed", "running", "running", "running"]);
    assert_eq!(s.runner.branch_runs_for("graph").len(), 5);
    assert_eq!(s.runner.branch_slots_for("graph"), 3);
    assert!(
        s.runner
            .branch_runs_for("graph")
            .iter()
            .filter(|r| r.branch.as_ref().is_some_and(|b| b.origin == "flow-tree"))
            .all(|r| r.branch.as_ref().unwrap().work.as_deref() == Some("w-test2345"))
    );
    let mut fourth = ask("new origin");
    fourth.branch = Some(run_branch("fourth"));
    assert!(matches!(
        s.runner.start(fourth),
        Err(RunError::BranchCap(_))
    ));
    s.flows.stop(&id).unwrap();
    flush().await;
    assert_eq!(s.flow(&id)["status"], "stopped");
    assert_eq!(s.runner.branch_slots_for("graph"), 2);
    let mut free = ask("free slot");
    free.branch = Some(run_branch("fourth"));
    assert!(s.runner.start(free).is_ok());
    s.runner.stop_all();
}

#[tokio::test]
async fn restored_interrupted_checkout_siblings_regain_one_private_owner_apart_from_unrelated_work_beside_them()
 {
    let a = setup();
    let id = start(&a, fan(), "", None);
    a.driver(0).end(None);
    flush().await;
    let record = a.saved.lock().unwrap().last().cloned().unwrap();
    let b = setup();
    b.flows
        .restore(vec![record], &|_| Some(repo()), &|_, _| agent());
    assert_eq!(b.statuses(&id), ["passed", "running", "running", "pending"]);
    assert_eq!(b.active(), 2);
    // unrelated work starts beside the restored steps (FR-073) and is not
    // the flow's: stopping the flow ends its steps and leaves that run going
    let other = b.runner.start(ask("unrelated")).unwrap();
    b.flows.stop(&id).unwrap();
    a.flows.stop(&id).unwrap();
    assert_eq!(b.active(), 1);
    assert_eq!(b.runner.get(&other.id).unwrap().status, RunStatus::Working);
    b.runner.stop_all();
}

#[tokio::test]
async fn a_real_branch_limit_drains_its_sibling_and_retries_on_the_same_worktree_and_work_item() {
    let s = setup();
    let id = start(&s, fan(), "", Some(flow_branch("limited")));
    s.driver(0).end(None);
    flush().await;
    let old = step_run(&s, &id, 1);
    s.driver(1).end(Some("You've hit your limit · resets 3pm"));
    flush().await;
    assert_eq!(s.flow(&id)["status"], "working");
    assert_eq!(s.runner.get(&old).unwrap().status, RunStatus::Limited);
    s.driver(2).end(None);
    flush().await;
    assert_eq!(s.flow(&id)["parkedFor"], "capacity");
    let before = s.flow(&id)["branch"].clone();
    s.flows
        .resume(&id, crate::flow::FlowChoice::Continue)
        .unwrap();
    flush().await;
    assert_ne!(step_run(&s, &id, 1), old);
    assert_eq!(s.flow(&id)["branch"], before);
    assert_eq!(s.last().ctx().unwrap().cwd, "/scratch/limited");
    assert_eq!(s.runner.branch_slots_for("graph"), 1);
    s.flows.stop(&id).unwrap();
}

fn notes_of(run: &Run) -> Vec<String> {
    run.steps
        .iter()
        .filter(|st| st.kind == StepKind::Note)
        .map(|st| st.text.clone().unwrap_or_default())
        .collect()
}

#[tokio::test]
async fn a_branch_flow_emits_its_startup_note_once_before_location_and_setup_in_its_first_run() {
    let s = setup();
    let graph = workflow("## First\n\nRead.\n\n## Second\n\nRead again.\n");
    let prepare: crate::flow::Prepare = Arc::new(|say| {
        say("$ setup");
        Box::pin(async { Ok(()) })
    });
    let b = FlowBranch {
        branch: branch_map("warm-flow"),
        start_note: Some("started in a warm worktree".into()),
        prepare: Some(prepare),
    };
    let id = start(&s, graph, "user task", Some(b));
    flush().await;
    let first = s.runner.get(&s.driver(0).run_id()).unwrap();
    assert_eq!(
        notes_of(&first),
        [
            "started in a warm worktree",
            "on branch run/warm-flow in /scratch/warm-flow",
            "$ setup"
        ]
    );
    assert_eq!(first.note, "user task");
    let fb = first.branch.clone().unwrap();
    assert_eq!(
        (fb.work.as_deref(), fb.origin.as_str()),
        (Some("w-test2345"), "warm-flow")
    );
    s.driver(0).end(None);
    flush().await;
    let second = s.runner.get(&s.driver(1).run_id()).unwrap();
    assert_eq!(
        notes_of(&second),
        ["on branch run/warm-flow in /scratch/warm-flow"]
    );
    assert_eq!(second.branch.unwrap().work, fb.work);
    s.flows.stop(&id).unwrap();
}

async fn release_case(logged: bool) {
    let dir = tempfile::tempdir().unwrap();
    let f = setup_with(
        true,
        logged.then(|| dir.path().to_string_lossy().into_owned()),
    );
    let graph = workflow("## First\ncheck: echo first\n\nwrite\n\n## Second\n\nwrite again\n");
    let id = start(&f, graph, "", Some(flow_branch("release")));
    f.flows.when_started(None).await;
    let first = step_run(&f, &id, 0);
    f.driver(0).result(None);
    flush().await;
    assert_eq!(f.runner.get(&first).unwrap().status, RunStatus::Done);
    assert_eq!(f.flow(&id)["status"], "working");
    assert_eq!(f.reads(), ["fingerprint"]);
    assert_eq!(f.count(), 1);
    assert_eq!(f.driver(0).stops.load(Ordering::Relaxed), 0);
    assert!(f.handed.lock().unwrap().is_empty());
    f.runner.dismiss(&first).unwrap();
    f.driver(0).exit(0);
    flush().await;
    assert_eq!(
        f.reads(),
        ["fingerprint", "fingerprint", "check", "fingerprint"]
    );
    assert_eq!(f.count(), 2);
    f.driver(1).result(None);
    flush().await;
    assert!(f.handed.lock().unwrap().is_empty());
    assert!(!f.reads().contains(&"branch".to_string()));
    let last = step_run(&f, &id, 1);
    f.runner.dismiss(&last).unwrap();
    f.driver(1).exit(0);
    flush().await;
    assert_eq!(f.flow(&id)["status"], "done");
    let handed = f.handed.lock().unwrap().clone();
    assert_eq!(handed.len(), 1);
    assert_eq!(handed[0].0, last);
    let run = handed[0].1.clone().unwrap();
    assert_eq!(run["id"], json!(last));
    assert_eq!(run["session"], json!(format!("session-{last}")));
    assert_eq!(run["branch"]["origin"], "release");
    assert_eq!(run["branch"]["held"], true);
    for i in 0..f.count() {
        f.driver(i).exit(0);
    }
    f.runner.stop_logged_and_wait().await;
}

#[tokio::test]
async fn a_result_stays_visible_while_fingerprint_check_next_writer_and_branch_handoff_wait_for_actual_exit_even_dismissed_logged()
 {
    release_case(true).await;
}

#[tokio::test]
async fn a_result_stays_visible_while_fingerprint_check_next_writer_and_branch_handoff_wait_for_actual_exit_even_dismissed_unlogged()
 {
    release_case(false).await;
}

#[tokio::test]
async fn stopping_an_active_driver_retains_the_checkout_reservation_until_actual_exit() {
    let dir = tempfile::tempdir().unwrap();
    let f = setup_with(true, Some(dir.path().to_string_lossy().into_owned()));
    let id = start(&f, workflow("## First\n\nwrite\n"), "", None);
    f.flows.when_started(None).await;
    f.flows.stop(&id).unwrap();
    flush().await;
    assert_eq!(f.flow(&id)["status"], "working");
    assert_eq!(f.flows.active_for("graph").unwrap()["id"], json!(id));
    let again = f
        .flows
        .start(repo(), fan(), "unrelated", agent(), StartOpts::default());
    assert!(again.unwrap_err().contains("already has"));
    assert_eq!(f.reads(), ["fingerprint"]);
    f.driver(0).exit(0);
    flush().await;
    assert_eq!(f.flow(&id)["status"], "stopped");
    assert!(f.flows.active_for("graph").is_none());
    f.runner.stop_logged_and_wait().await;
}

async fn stop_reserves(problem: Option<&str>) {
    let dir = tempfile::tempdir().unwrap();
    let f = setup_with(true, Some(dir.path().to_string_lossy().into_owned()));
    let id = start(
        &f,
        workflow("## First\n\nwrite\n"),
        "",
        Some(flow_branch("stopping")),
    );
    f.flows.when_started(None).await;
    let run = step_run(&f, &id, 0);
    f.driver(0).result(problem);
    f.runner.dismiss(&run).unwrap();
    f.feed.drain();
    f.flows.stop(&id).unwrap();
    flush().await;
    assert_eq!(f.flow(&id)["status"], "working");
    assert!(f.flows.dismiss(&id).unwrap_err().contains("stop the flow"));
    assert!(f.flows.pick_up(&id).unwrap_err().contains("not stopped"));
    assert_eq!(f.reads(), ["fingerprint"]);
    assert_eq!(f.count(), 1);
    f.driver(0).exit(0);
    flush().await;
    assert_eq!(f.flow(&id)["status"], "stopped");
    assert!(f.handed.lock().unwrap().is_empty());
    f.flows.pick_up(&id).unwrap();
    f.flows.when_started(None).await;
    assert_eq!(f.count(), 2);
    for i in 0..f.count() {
        f.driver(i).exit(0);
    }
    f.runner.stop_logged_and_wait().await;
}

#[tokio::test]
async fn stop_reserves_a_terminal_step_until_its_actual_exit_success() {
    stop_reserves(None).await;
}

#[tokio::test]
async fn stop_reserves_a_terminal_step_until_its_actual_exit_failed() {
    stop_reserves(Some("failed")).await;
}

#[tokio::test]
async fn stop_reserves_a_terminal_step_until_its_actual_exit_limit() {
    stop_reserves(Some("You've hit your limit · resets 3pm")).await;
}

#[tokio::test]
async fn capacity_retry_cannot_replace_its_writer_before_the_old_process_releases() {
    let dir = tempfile::tempdir().unwrap();
    let f = setup_with(true, Some(dir.path().to_string_lossy().into_owned()));
    let id = start(
        &f,
        workflow("## First\n\nwrite\n"),
        "",
        Some(flow_branch("retry")),
    );
    f.flows.when_started(None).await;
    f.driver(0)
        .result(Some("You've hit your limit · resets 3pm"));
    flush().await;
    assert_eq!(f.flow(&id)["status"], "working");
    let early = f.flows.resume(&id, crate::flow::FlowChoice::Retry);
    assert!(early.unwrap_err().contains("not waiting"));
    f.driver(0).exit(0);
    flush().await;
    assert_eq!(f.flow(&id)["parkedFor"], "capacity");
    f.flows.resume(&id, crate::flow::FlowChoice::Retry).unwrap();
    f.flows.when_started(None).await;
    assert_eq!(f.count(), 2);
    for i in 0..f.count() {
        f.driver(i).exit(0);
    }
    f.runner.stop_logged_and_wait().await;
}

#[tokio::test]
async fn stopping_during_branch_preparation_keeps_the_reservation_until_preparation_releases() {
    let dir = tempfile::tempdir().unwrap();
    let f = setup_with(true, Some(dir.path().to_string_lossy().into_owned()));
    let (tx, rx) = tokio::sync::watch::channel(false);
    let prepare: crate::flow::Prepare = Arc::new(move |_say| {
        let mut rx = rx.clone();
        Box::pin(async move {
            let _ = rx.wait_for(|v| *v).await;
            Ok(())
        })
    });
    let b = FlowBranch {
        branch: branch_map("preparing"),
        start_note: None,
        prepare: Some(prepare),
    };
    let id = start(&f, workflow("## First\n\nwrite\n"), "", Some(b));
    f.flows.when_started(None).await;
    f.flows.stop(&id).unwrap();
    flush().await;
    assert_eq!(f.flow(&id)["status"], "working");
    assert_eq!(f.reads(), ["fingerprint"]);
    tx.send_replace(true);
    flush().await;
    assert_eq!(f.flow(&id)["status"], "stopped");
    assert!(f.count() == 0 || f.driver(0).ctx().is_none());
    assert!(f.handed.lock().unwrap().is_empty());
    f.runner.stop_logged_and_wait().await;
}

#[tokio::test]
async fn driver_exit_still_waits_for_owned_process_drain_and_seed_release_before_checking() {
    use crate::runner::StageExec;
    use crate::stageclient::StageClient;
    use crate::stageclient::tests::{fenced_state, start_fake_runner};

    let tmp = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(tmp.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let root = format!("{dir}/_incubator");
    let seed = format!("{root}/graph");
    std::fs::create_dir_all(&seed).unwrap();
    let sock = format!("{dir}/flow-stage.sock");
    let (st, stop) = start_fake_runner(&sock, fenced_state(&root)).await;
    let client = StageClient::new(&sock);
    client.hello(None).await;

    let reads: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(vec![]));
    let proc_exit_tx = Arc::new(Mutex::new(
        None::<tokio::sync::oneshot::Sender<Option<i32>>>,
    ));

    struct StageDriver {
        ctx: Mutex<Option<Arc<RunCtx>>>,
        proc_exit_tx: Arc<Mutex<Option<tokio::sync::oneshot::Sender<Option<i32>>>>>,
    }

    impl RunDriver for StageDriver {
        fn harness(&self) -> &'static str {
            "claude"
        }
        fn label(&self) -> &'static str {
            "Stage flow test"
        }
        fn caps(&self) -> DriverCaps {
            DriverCaps::default()
        }
        fn check(&self) -> Option<String> {
            None
        }
        fn start(&self, ctx: Arc<RunCtx>, _message: String) {
            let id = ctx
                .env
                .iter()
                .find(|(k, _)| k == "CANOPY_RUN")
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            ctx.session(&format!("session-{id}"));
            let (tx, rx) = tokio::sync::oneshot::channel::<Option<i32>>();
            *self.proc_exit_tx.lock().unwrap() = Some(tx);
            let raw = crate::driver::Proc {
                stdin: None,
                stdout: None,
                stderr: None,
                exited: Box::pin(async move { rx.await.unwrap_or(None) }),
                kill: Arc::new(|| {}),
                fence_refusal: None,
            };
            let tracked = (ctx.track.as_ref().expect("missing seed tracker"))(raw);
            tokio::spawn(async move {
                let _ = tracked.exited.await;
            });
            *self.ctx.lock().unwrap() = Some(ctx);
        }
        fn say(&self, _text: String) {}
        fn stop(&self) {}
    }

    let drivers: Arc<Mutex<Vec<Arc<StageDriver>>>> = Arc::new(Mutex::new(vec![]));
    let cell: Arc<OnceLock<Flows>> = Arc::new(OnceLock::new());
    let feed = RunFeed::new({
        let cell = cell.clone();
        move |run, inside| {
            if !inside && let Some(flows) = cell.get() {
                flows.on_run(&run);
            }
        }
    });
    let drv_list = drivers.clone();
    let tx_slot = proc_exit_tx.clone();
    let c_for_runner = client.clone();
    let runner = Runner::new(
        RunnerHooks {
            on_change: Arc::new({
                let feed = feed.clone();
                move |r| feed.push(r)
            }),
            on_gone: Arc::new(|_| {}),
            on_heard: None,
            status: None,
            branch_state: None,
        },
        RunnerOptions {
            driver: Some(Arc::new(move |_| {
                let d = Arc::new(StageDriver {
                    ctx: Mutex::new(None),
                    proc_exit_tx: tx_slot.clone(),
                });
                drv_list.lock().unwrap().push(d.clone());
                d
            })),
            stage: Some(Arc::new(|_| true)),
            stage_exec: Some(Arc::new(move || StageExec::Runner(c_for_runner.clone()))),
            quiet_wait_ms: Some(20),
            ..RunnerOptions::default()
        },
    );

    let r_fp = reads.clone();
    let r_chk = reads.clone();
    let flows = Flows::new(
        Arc::new(runner.clone()),
        FlowHooks {
            on_change: Box::new(|_| {}),
            on_gone: Box::new(|_| {}),
            on_fleet: Box::new(|_| {}),
            on_fleet_gone: Box::new(|_| {}),
            fingerprint: Some(Box::new(move |_| {
                let r = r_fp.clone();
                Box::pin(async move {
                    let mut g = r.lock().unwrap();
                    g.push("fingerprint".into());
                    Ok(Some(g.len().to_string()))
                })
            })),
            check: Box::new(move |_, _, _, _| {
                let r = r_chk.clone();
                Box::pin(async move {
                    r.lock().unwrap().push("check".into());
                    crate::flow::CheckResult {
                        exit: 0,
                        output: "ok".into(),
                        away: false,
                    }
                })
            }),
            evaluator: None,
            ..FlowHooks::default()
        },
        words(),
    );
    let _ = cell.set(flows.clone());

    let mut stage_repo = repo();
    stage_repo.path = seed.clone();
    // Hold seed busy so hold_quiet stays active past quiet_wait_ms
    st.lock().unwrap().live_by_seed.insert(seed.clone(), 1);

    let flow = flows
        .start(
            stage_repo,
            workflow("## First\ncheck: echo first\n\nwrite\n"),
            "",
            agent(),
            StartOpts::default(),
        )
        .unwrap();
    let id = flow["id"].as_str().unwrap().to_string();
    flows.when_started(None).await;
    feed.drain();
    let run_id = flows.get(&id).unwrap()["steps"][0]["runId"]
        .as_str()
        .unwrap()
        .to_string();

    let ctx = drivers.lock().unwrap()[0]
        .ctx
        .lock()
        .unwrap()
        .clone()
        .unwrap();
    ctx.result(
        RunResult {
            text: "done".into(),
            cost_usd: None,
            duration_ms: 1.0,
            turns: 1.0,
            tokens: None,
            model: None,
            provider: None,
        },
        None,
    );
    ctx.exited(DriveExit {
        code: Some(0),
        stderr: String::new(),
        error: None,
    });
    flush().await;
    feed.drain();
    assert_eq!(*reads.lock().unwrap(), vec!["fingerprint"]);
    assert_eq!(flows.get(&id).unwrap()["status"], "working");

    // Process exits, but seed stays busy in runner -> flow still waits
    let tx = proc_exit_tx.lock().unwrap().take().unwrap();
    let _ = tx.send(Some(0));
    flush().await;
    feed.drain();
    assert!(runner.live_in(&seed));
    assert_eq!(*reads.lock().unwrap(), vec!["fingerprint"]);

    // Seed goes quiet -> hold_quiet releases -> run settles -> flow runs check and finishes
    st.lock().unwrap().live_by_seed.insert(seed.clone(), 0);
    runner.when_ended(&run_id).unwrap().await;
    flush().await;
    feed.drain();
    assert!(!runner.live_in(&seed));
    assert_eq!(
        *reads.lock().unwrap(),
        vec!["fingerprint", "fingerprint", "check"]
    );
    assert_eq!(flows.get(&id).unwrap()["status"], "done");

    let _ = stop.send(true);
}
