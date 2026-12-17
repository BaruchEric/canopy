//! runner-shared.test.ts, runner-side.test.ts, runner-steer.test.ts,
//! runner-stall.test.ts, runner-branch.test.ts and the Claude and stand-in
//! cases of runner-drivers.test.ts, test by test.
//!
//! Not ported from runner-drivers.test.ts: every stage-runner case (a
//! stage or coordinate run through `stageExec` or `coordExec`, `liveIn`,
//! `whenQuiet`, the real stage runner, a stage codex run by bare name),
//! the coordinate cases that need a coordinator's runner, and the
//! remembered rules on a stage: none of those parts is in the port. The
//! Codex job runs against the stand-in app-server
//! (`src/core/testdata/fake-codex-app-server.ts`) under a scratch HOME.

use super::tests::{agent, result, spec, until};
use super::*;
use crate::actions::{SHARED_CHECKOUT, action_spec};
use crate::driver::{DriveExit, DriverCaps, spawn_env};
use crate::runtypes::{PromptInput, RunQuestion, RunQuestionOption, RunResult, StepKind};
use crate::sidequestion::{side_message, side_note};
use crate::stall::{STALL_AFTER, WRAP_UP_NOTE, stall_stop_note, wrap_up_message};
use serde_json::json;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::time::Duration;

const SESSION: &str = "aaaaaaaa-0000-4000-8000-000000000001";

fn repo(id: &str) -> Repo {
    repo_at(id, &format!("/tmp/{id}"))
}

fn repo_at(id: &str, path: &str) -> Repo {
    Repo {
        id: id.into(),
        name: id.into(),
        path: path.into(),
        group: String::new(),
        source: "root".into(),
        ..Default::default()
    }
}

fn with(a: Value, k: &str, v: Value) -> Value {
    let mut a = a;
    a.as_object_mut().unwrap().insert(k.into(), v);
    a
}

fn codex() -> Value {
    with(agent(), "harness", json!("codex"))
}

async fn flush() {
    tokio::time::sleep(Duration::from_millis(40)).await;
}

/// What a stand-in driver does when it starts.
type OnStart = Arc<dyn Fn(&Arc<RunCtx>) + Send + Sync>;

/// A driver that runs nothing: the test plays the harness through its ctx.
struct Fake {
    harness: &'static str,
    label: &'static str,
    missing: Option<String>,
    caps: DriverCaps,
    ctx: StdMutex<Option<Arc<RunCtx>>>,
    started: StdMutex<Vec<String>>,
    said: StdMutex<Vec<String>>,
    steered: StdMutex<Vec<String>>,
    nudged: StdMutex<Vec<String>>,
    models: StdMutex<Vec<String>>,
    interrupts: AtomicUsize,
    stops: AtomicUsize,
    /// whether a steer goes down the wire
    takes: AtomicBool,
    /// whether an interrupt finds a turn to stop
    stoppable: AtomicBool,
    /// what `model` answers: None for yes
    model_answer: StdMutex<Option<String>>,
    holding: Option<Arc<AtomicBool>>,
    on_start: Option<OnStart>,
    /// a stop ends the process: at once (true), or a moment later
    stop_exits: Option<bool>,
    /// canopy's framing, when it came apart from the first message
    framings: StdMutex<Vec<String>>,
}

impl Fake {
    fn new(harness: &str) -> Fake {
        Fake {
            harness: if harness == "codex" {
                "codex"
            } else {
                "claude"
            },
            label: "Claude Code",
            missing: None,
            caps: DriverCaps::default(),
            ctx: StdMutex::new(None),
            started: StdMutex::new(vec![]),
            framings: StdMutex::new(vec![]),
            said: StdMutex::new(vec![]),
            steered: StdMutex::new(vec![]),
            nudged: StdMutex::new(vec![]),
            models: StdMutex::new(vec![]),
            interrupts: AtomicUsize::new(0),
            stops: AtomicUsize::new(0),
            takes: AtomicBool::new(true),
            stoppable: AtomicBool::new(true),
            model_answer: StdMutex::new(None),
            holding: None,
            on_start: None,
            stop_exits: None,
        }
    }
    fn ctx(&self) -> Arc<RunCtx> {
        self.ctx
            .lock()
            .unwrap()
            .clone()
            .expect("the driver was never started")
    }
    fn started(&self) -> Vec<String> {
        self.started.lock().unwrap().clone()
    }
    fn said(&self) -> Vec<String> {
        self.said.lock().unwrap().clone()
    }
    fn steered(&self) -> Vec<String> {
        self.steered.lock().unwrap().clone()
    }
}

impl RunDriver for Fake {
    fn harness(&self) -> &'static str {
        self.harness
    }
    fn label(&self) -> &'static str {
        self.label
    }
    fn caps(&self) -> DriverCaps {
        self.caps
    }
    fn check(&self) -> Option<String> {
        self.missing.clone()
    }
    fn start(&self, ctx: Arc<RunCtx>, message: String) {
        *self.ctx.lock().unwrap() = Some(ctx.clone());
        self.started.lock().unwrap().push(message);
        if let Some(f) = &self.on_start {
            f(&ctx);
        }
    }
    fn frame(&self, framing: String) -> bool {
        // as the real ones: Claude Code takes it, Codex does not
        if self.harness == "claude" {
            self.framings.lock().unwrap().push(framing);
        }
        self.harness == "claude"
    }
    fn say(&self, text: String) {
        self.said.lock().unwrap().push(text);
    }
    fn nudge(&self, text: &str) -> bool {
        self.nudged.lock().unwrap().push(text.into());
        true
    }
    fn steer(&self, text: &str) -> bool {
        let takes = self.takes.load(Ordering::Relaxed);
        if takes {
            self.steered.lock().unwrap().push(text.into());
        }
        takes
    }
    fn interrupt(&self) -> bool {
        let stops = self.stoppable.load(Ordering::Relaxed);
        if stops {
            self.interrupts.fetch_add(1, Ordering::Relaxed);
        }
        stops
    }
    fn holding(&self) -> bool {
        self.holding
            .as_ref()
            .is_some_and(|h| h.load(Ordering::Relaxed))
    }
    fn model(&self, model: String) -> BoxFut<Option<String>> {
        self.models.lock().unwrap().push(model);
        let answer = self.model_answer.lock().unwrap().clone();
        Box::pin(async move { answer })
    }
    fn stop(&self) {
        self.stops.fetch_add(1, Ordering::Relaxed);
        match self.stop_exits {
            Some(true) => {
                if let Some(c) = self.ctx.lock().unwrap().clone() {
                    c.exited(DriveExit {
                        code: Some(0),
                        ..Default::default()
                    });
                }
            }
            Some(false) => {
                if let Some(c) = self.ctx.lock().unwrap().clone() {
                    tokio::spawn(async move { c.exited(DriveExit::default()) });
                }
            }
            None => {}
        }
    }
}

type Made = Arc<StdMutex<Vec<Arc<Fake>>>>;

struct Setup {
    runner: Runner,
    made: Made,
    changes: Arc<StdMutex<Vec<Run>>>,
}

impl Setup {
    fn driver(&self, i: usize) -> Arc<Fake> {
        self.made.lock().unwrap()[i].clone()
    }
    fn ctx(&self, i: usize) -> Arc<RunCtx> {
        self.driver(i).ctx()
    }
    fn count(&self) -> usize {
        self.made.lock().unwrap().len()
    }
    fn get(&self, id: &str) -> Run {
        self.runner.get(id).expect("a run held")
    }
    /// ends the run the `i`th driver was made for
    fn end(&self, i: usize) {
        self.ctx(i).result(result("ok"), None);
    }
    fn changes(&self) -> Vec<Run> {
        self.changes.lock().unwrap().clone()
    }
    fn start(
        &self,
        r: Repo,
        action: &str,
        s: ActionSpec,
        note: &str,
        a: Value,
        f: impl FnOnce(&mut StartArgs),
    ) -> Result<Run, RunError> {
        let mut x = StartArgs::new(r, action, s, note, a);
        f(&mut x);
        self.runner.start(x)
    }
    fn ask(&self, id: &str, note: &str) -> Result<Run, RunError> {
        self.start(repo(id), "ask", spec("ask"), note, agent(), |_| {})
    }
    fn ask_with(
        &self,
        id: &str,
        note: &str,
        s: ActionSpec,
        f: impl FnOnce(&mut StartExtras),
    ) -> Result<Run, RunError> {
        self.start(repo(id), "ask", s, note, agent(), |x| f(&mut x.extras))
    }
    fn chat(&self, id: &str, note: &str) -> Run {
        self.start(repo(id), "chat", spec("chat"), note, agent(), |_| {})
            .unwrap()
    }
}

fn setup_with(
    opts: RunnerOptions,
    hooks: impl FnOnce(&mut RunnerHooks),
    make: impl Fn(&str) -> Fake + Send + Sync + 'static,
) -> Setup {
    let made: Made = Arc::new(StdMutex::new(vec![]));
    let changes = Arc::new(StdMutex::new(Vec::<Run>::new()));
    let (m, ch) = (made.clone(), changes.clone());
    let mut h = RunnerHooks {
        on_change: Arc::new(move |r: &Run| ch.lock().unwrap().push(r.clone())),
        on_gone: Arc::new(|_| {}),
        on_heard: None,
        status: None,
        branch_state: None,
    };
    hooks(&mut h);
    let runner = Runner::new(
        h,
        RunnerOptions {
            driver: Some(Arc::new(move |harness: &str| -> Arc<dyn RunDriver> {
                let d = Arc::new(make(harness));
                m.lock().unwrap().push(d.clone());
                d
            })),
            ..opts
        },
    );
    Setup {
        runner,
        made,
        changes,
    }
}

fn setup(opts: RunnerOptions) -> Setup {
    setup_with(opts, |_| {}, Fake::new)
}

fn stage_of(seed: &'static str) -> RunnerOptions {
    RunnerOptions {
        stage: Some(Arc::new(move |r: &Repo| r.id == seed)),
        ..Default::default()
    }
}

fn notes(run: &Run) -> Vec<String> {
    run.steps
        .iter()
        .filter(|s| s.kind == StepKind::Note)
        .filter_map(|s| s.text.clone())
        .collect()
}

fn first_text(run: &Run) -> String {
    run.steps
        .first()
        .and_then(|s| s.text.clone())
        .unwrap_or_default()
}

fn step_spec(verb: &str, workflow: &str, step: &str) -> ActionSpec {
    let mut s = spec("ask");
    s.verb = verb.into();
    s.flow_step = Some(FlowStepName {
        workflow: workflow.into(),
        step: step.into(),
        source: "bundled".into(),
    });
    s
}

fn steer_msg(e: RunError) -> String {
    match e {
        RunError::Steer(m) => m,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

// runs sharing a checkout

#[tokio::test]
async fn a_job_and_two_chats_start_on_one_repo_and_each_is_listed() {
    let s = setup(Default::default());
    let a = s.chat("r", "");
    let b = s.ask("r", "look at the build").unwrap();
    let c = s.chat("r", "and the tests");
    let ids: Vec<String> = s
        .runner
        .active_runs_for("r")
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(ids, vec![a.id.clone(), b.id, c.id]);
    assert_eq!(s.runner.active_for("r").map(|r| r.id), Some(a.id));
    assert!(s.runner.active_runs_for("other").is_empty());
}

#[tokio::test]
async fn a_chat_between_turns_is_not_at_work_a_job_and_a_chat_mid_turn_are() {
    let s = setup(Default::default());
    s.chat("r", "");
    assert!(s.runner.busy_for("r").is_none());
    let job = s.ask("r", "look").unwrap();
    assert_eq!(s.runner.busy_for("r").map(|r| r.id), Some(job.id));
    s.end(1);
    assert!(s.runner.busy_for("r").is_none());
    let talking = s.chat("r", "hello");
    assert_eq!(s.runner.busy_for("r").map(|r| r.id), Some(talking.id));
}

#[tokio::test]
async fn the_checkout_is_full_at_the_cap_and_a_runs_end_makes_room() {
    let s = setup(Default::default());
    for i in 0..CHECKOUT_RUNS_PER_REPO {
        s.ask("r", &format!("task {i}")).unwrap();
    }
    let full = checkout_full("r", CHECKOUT_RUNS_PER_REPO);
    assert_eq!(
        s.runner.checkout_refusal(&repo("r"), None),
        Some(full.clone())
    );
    assert_eq!(s.ask("r", "one more").unwrap_err().message(), full);
    assert!(s.ask("s", "elsewhere").is_ok());
    s.end(0);
    assert_eq!(s.runner.checkout_refusal(&repo("r"), None), None);
    assert!(s.ask("r", "one more").is_ok());
}

#[tokio::test]
async fn an_incubator_seed_keeps_one_run_at_a_time() {
    let s = setup(stage_of("seed"));
    let first = s.ask("seed", "step one").unwrap();
    let busy = busy_with("seed", &first.verb);
    assert_eq!(
        s.runner.checkout_refusal(&repo("seed"), None),
        Some(busy.clone())
    );
    assert_eq!(s.ask("seed", "step two").unwrap_err().message(), busy);
}

#[tokio::test]
async fn a_plain_run_starts_beside_a_workflows_step_at_work_which_counts_toward_the_cap() {
    let s = setup(Default::default());
    let flow = s.runner.flow_owner();
    let step = step_spec("ship · build", "ship", "build");
    s.ask_with("r", "build it", step.clone(), |e| e.flow_owner = Some(flow))
        .unwrap();
    assert_eq!(s.runner.checkout_refusal(&repo("r"), None), None);
    s.chat("r", "");
    s.ask_with("r", "test it", step.clone(), |e| e.flow_owner = Some(flow))
        .unwrap();
    for i in s.runner.active_runs_for("r").len()..CHECKOUT_RUNS_PER_REPO {
        s.ask("r", &format!("task {i}")).unwrap();
    }
    let refused = s.start(repo("r"), "chat", spec("chat"), "", agent(), |_| {});
    assert_eq!(
        refused.unwrap_err().message(),
        checkout_full("r", CHECKOUT_RUNS_PER_REPO)
    );
    assert_eq!(s.runner.checkout_refusal(&repo("r"), Some(flow)), None);
    assert!(
        s.ask_with("r", "ship it", step, |e| e.flow_owner = Some(flow))
            .is_ok()
    );
}

#[tokio::test]
async fn a_seeds_workflow_step_still_keeps_other_starts_out() {
    let s = setup(stage_of("seed"));
    let flow = s.runner.flow_owner();
    let one = s
        .ask_with(
            "seed",
            "build it",
            step_spec("grow · build", "grow", "build"),
            |e| e.flow_owner = Some(flow),
        )
        .unwrap();
    let busy = busy_with("seed", &one.verb);
    assert_eq!(
        s.runner.checkout_refusal(&repo("seed"), None),
        Some(busy.clone())
    );
    assert_eq!(s.ask("seed", "step two").unwrap_err().message(), busy);
}

#[tokio::test]
async fn a_workflows_step_starts_beside_a_chat_that_was_there_before_it() {
    let s = setup(Default::default());
    s.chat("r", "");
    let flow = s.runner.flow_owner();
    let mut st = spec("ask");
    st.flow_step = Some(FlowStepName {
        workflow: "ship".into(),
        step: "build".into(),
        source: "bundled".into(),
    });
    assert!(
        s.ask_with("r", "build it", st, |e| e.flow_owner = Some(flow))
            .is_ok()
    );
    assert_eq!(s.runner.active_runs_for("r").len(), 2);
}

// what a run is told about the others

#[tokio::test]
async fn only_a_run_that_starts_beside_others_gets_the_rule_and_the_note() {
    let s = setup(Default::default());
    let first = s.ask("r", "tidy the imports").unwrap();
    let second = s.ask("r", "fix the flaky test").unwrap();
    assert!(!s.driver(0).started()[0].contains(SHARED_CHECKOUT));
    assert!(s.driver(1).started()[0].contains(SHARED_CHECKOUT));
    assert!(notes(&first).is_empty());
    assert_eq!(second.steps[0].kind, StepKind::Note);
    assert_eq!(
        first_text(&second),
        "sharing the checkout with another run: tidy the imports"
    );
}

#[tokio::test]
async fn a_chat_opened_on_a_command_sends_it_as_typed_with_the_framing_beside_it() {
    let s = setup(Default::default());
    let idle = s.chat("r", "");
    let said = s.runner.say(&idle.id, " /commit the docs ", false).unwrap();
    assert_eq!(s.driver(0).started(), ["/commit the docs"]);
    let framing = s.driver(0).framings.lock().unwrap().clone();
    assert_eq!(framing.len(), 1);
    assert!(framing[0].starts_with("You are in the git repository r at"));
    assert!(!framing[0].contains("First message from the user:"));
    assert_eq!(
        said.steps.last().and_then(|x| x.text.as_deref()),
        Some("/commit the docs")
    );
    // the pre-flight's first message is one too; a path is not a command
    s.chat("r", "/review");
    assert_eq!(s.driver(1).started(), ["/review"]);
    s.chat("r", "/etc/hosts looks wrong");
    assert!(
        s.driver(2).started()[0].ends_with("First message from the user:\n/etc/hosts looks wrong")
    );
    assert!(s.driver(2).framings.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_chats_files_go_to_a_run_that_can_read_them_and_never_name_it() {
    let s = setup(Default::default());
    let idle = s.chat("r", "");
    assert_eq!(s.runner.takes_files(&idle.id), Ok(()));
    assert_eq!(
        s.runner.takes_files("nope"),
        Err(RunError::UnknownRun("nope".into()))
    );
    let photo = crate::attach::attach_text(&format!(
        "{}/{}-17-image.jpg",
        crate::paste::paste_dir(),
        idle.id
    ));
    let said = s.runner.say(&idle.id, &photo, false).unwrap();
    assert_eq!(said.name, None, "a photo alone names nothing");
    assert!(s.driver(0).started()[0].ends_with(&photo));
    let named = s.chat("r", &format!("align the header\n\n{photo}"));
    assert_eq!(named.name.as_deref(), Some("align the header"));
    s.runner.stop(&idle.id, None).unwrap();
    s.driver(0).ctx().exited(Default::default());
    assert_eq!(
        s.runner.takes_files(&idle.id),
        Err(RunError::Steer("the run has ended".into()))
    );
}

#[tokio::test]
async fn a_chat_opened_with_nothing_to_say_is_told_when_it_first_speaks() {
    let s = setup(Default::default());
    let idle = s.chat("r", "");
    assert!(idle.steps.is_empty());
    s.ask("r", "fix the flaky test").unwrap();
    let said = s.runner.say(&idle.id, "what changed today", false).unwrap();
    let first = &s.driver(0).started()[0];
    assert!(first.contains(SHARED_CHECKOUT));
    assert!(first.contains("First message from the user:\nwhat changed today"));
    let steps: Vec<(StepKind, Option<String>)> =
        said.steps.into_iter().map(|x| (x.kind, x.text)).collect();
    assert_eq!(
        steps,
        vec![
            (
                StepKind::Note,
                Some("sharing the checkout with another run: fix the flaky test".into())
            ),
            (StepKind::User, Some("what changed today".into())),
        ]
    );
    s.ctx(0).result(result("ok"), None);
    let again = s.runner.say(&idle.id, "and yesterday", false).unwrap();
    assert_eq!(notes(&again).len(), 1);
}

#[tokio::test]
async fn a_chat_on_a_repo_by_itself_is_told_nothing_of_it() {
    let s = setup(Default::default());
    let only = s.chat("r", "");
    let said = s.runner.say(&only.id, "hello", false).unwrap();
    assert!(!s.driver(0).started()[0].contains(SHARED_CHECKOUT));
    assert!(notes(&said).is_empty());
}

fn workflow_of(going: Arc<StdMutex<Option<String>>>, only: Option<&'static str>) -> RunnerOptions {
    RunnerOptions {
        workflow: Some(Arc::new(move |id: &str| {
            if only.is_some_and(|o| o != id) {
                return None;
            }
            going.lock().unwrap().clone()
        })),
        ..Default::default()
    }
}

#[tokio::test]
async fn a_run_that_starts_beside_a_workflow_is_told_of_the_workflow_by_its_verb_not_step_by_step()
{
    let going = Arc::new(StdMutex::new(Some("ship".to_string())));
    let s = setup(workflow_of(going.clone(), Some("r")));
    let flow = s.runner.flow_owner();
    let step = step_spec("ship · build", "ship", "build");
    let first = s
        .ask_with("r", "build it", step.clone(), |e| e.flow_owner = Some(flow))
        .unwrap();
    assert!(notes(&first).is_empty());
    assert!(!s.driver(0).started()[0].contains(SHARED_CHECKOUT));
    let job = s.ask("r", "tidy the imports").unwrap();
    assert_eq!(
        first_text(&job),
        "sharing the checkout with the ship workflow"
    );
    assert!(s.driver(1).started()[0].contains(SHARED_CHECKOUT));
    let talk = s.chat("r", "");
    let said = s
        .runner
        .say(&talk.id, "what is going on here", false)
        .unwrap();
    assert_eq!(
        first_text(&said),
        "sharing the checkout with the ship workflow and another run: tidy the imports"
    );
    let mut next_spec = step.clone();
    next_spec.verb = "ship · test".into();
    let next = s
        .ask_with("r", "test it", next_spec, |e| e.flow_owner = Some(flow))
        .unwrap();
    assert!(first_text(&next).starts_with("sharing the checkout with 3 other runs: "));
    let quiet = setup(workflow_of(going.clone(), None));
    assert_eq!(
        first_text(&quiet.ask("r", "look around").unwrap()),
        "sharing the checkout with the ship workflow"
    );
    assert!(quiet.driver(0).started()[0].contains(SHARED_CHECKOUT));
    *going.lock().unwrap() = None;
    let alone = setup(workflow_of(going, None));
    assert!(alone.ask("r", "look around").unwrap().steps.is_empty());
    assert!(!alone.driver(0).started()[0].contains(SHARED_CHECKOUT));
}

#[tokio::test]
async fn the_note_counts_the_runs_it_shares_with() {
    let s = setup(Default::default());
    s.ask("r", "tidy the imports").unwrap();
    s.chat("r", "peer sync");
    let third = s.ask("r", "third").unwrap();
    assert_eq!(
        first_text(&third),
        "sharing the checkout with 2 other runs: tidy the imports, peer sync"
    );
}

// a workspace run works in every member's checkout

fn scope(ids: bool) -> WorkspaceScope {
    WorkspaceScope {
        workspace: "trips".into(),
        primary: "/tmp/api".into(),
        others: vec!["/tmp/web".into()],
        other_ids: ids.then(|| vec!["web".to_string()]),
        skipped: vec![],
    }
}

fn across(s: &Setup, note: &str, over: WorkspaceScope) -> Run {
    s.start(repo("api"), "ask", spec("ask"), note, agent(), |x| {
        x.scope = Some(over)
    })
    .unwrap()
}

#[tokio::test]
async fn it_is_counted_in_a_members_checkout_and_a_run_that_starts_there_is_told_of_it() {
    let s = setup(Default::default());
    let ws = across(&s, "rename the route", scope(true));
    assert_eq!(ws.also_in, Some(vec!["web".to_string()]));
    let ids = |id: &str| {
        s.runner
            .active_runs_for(id)
            .into_iter()
            .map(|r| r.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids("api"), vec![ws.id.clone()]);
    assert_eq!(ids("web"), vec![ws.id.clone()]);
    assert_eq!(
        s.runner.active_for("web").map(|r| r.id),
        Some(ws.id.clone())
    );
    assert_eq!(s.runner.busy_for("web").map(|r| r.id), Some(ws.id.clone()));
    let job = s.ask("web", "tidy the imports").unwrap();
    assert_eq!(
        first_text(&job),
        "sharing the checkout with another run: rename the route"
    );
    assert!(s.driver(1).started()[0].contains(SHARED_CHECKOUT));
    assert!(s.ask("docs", "fix a typo").unwrap().steps.is_empty());
}

#[tokio::test]
async fn it_is_told_of_the_runs_and_the_workflows_in_each_member_as_it_starts() {
    let s = setup(RunnerOptions {
        workflow: Some(Arc::new(|id: &str| match id {
            "api" => Some("ship".into()),
            "web" => Some("tidy".into()),
            _ => None,
        })),
        ..Default::default()
    });
    s.ask("web", "fix the footer").unwrap();
    let ws = across(&s, "rename the route", scope(true));
    assert_eq!(
        first_text(&ws),
        "sharing its folders with the ship and tidy workflows and another run: fix the footer"
    );
    assert!(s.driver(1).started()[0].contains(SHARED_CHECKOUT));
    let quiet = setup(Default::default());
    assert!(
        across(&quiet, "rename the route", scope(true))
            .steps
            .is_empty()
    );
    assert!(!quiet.driver(0).started()[0].contains(SHARED_CHECKOUT));
}

#[tokio::test]
async fn it_takes_a_place_under_a_members_cap_and_frees_it_when_it_ends() {
    let s = setup(Default::default());
    across(&s, "rename the route", scope(true));
    for i in 1..CHECKOUT_RUNS_PER_REPO {
        s.ask("web", &format!("task {i}")).unwrap();
    }
    assert_eq!(
        s.runner.checkout_refusal(&repo("web"), None),
        Some(checkout_full("web", CHECKOUT_RUNS_PER_REPO))
    );
    s.end(0);
    assert_eq!(s.runner.checkout_refusal(&repo("web"), None), None);
}

#[tokio::test]
async fn a_scope_with_no_member_ids_counts_on_its_primary_alone() {
    let s = setup(Default::default());
    let ws = across(&s, "rename the route", scope(false));
    assert_eq!(ws.also_in, None);
    assert!(s.runner.active_runs_for("web").is_empty());
    assert!(s.ask("web", "tidy the imports").unwrap().steps.is_empty());
}

// a run's name

fn namer(f: impl Fn(String) -> BoxFut<Option<String>> + Send + Sync + 'static) -> RunnerOptions {
    RunnerOptions {
        namer: Some(Arc::new(f)),
        ..Default::default()
    }
}

#[tokio::test]
async fn is_cut_from_its_first_message_and_numbered_when_another_run_holds_it() {
    let s = setup(Default::default());
    let a = s.ask("r", "Please fix the top bar on a phone").unwrap();
    let b = s.chat("r", "fix the top bar on a phone");
    let elsewhere = s.ask("s", "fix the top bar on a phone").unwrap();
    assert_eq!(
        (a.name.as_deref(), a.name_by),
        (Some("fix the top bar on a phone"), Some(NameBy::Words))
    );
    assert_eq!(b.name.as_deref(), Some("fix the top bar on a phone 2"));
    assert_eq!(
        elsewhere.name.as_deref(),
        Some("fix the top bar on a phone")
    );
}

#[tokio::test]
async fn a_chat_opened_with_nothing_to_say_is_named_by_its_first_message() {
    let s = setup(Default::default());
    let run = s.chat("r", "");
    assert_eq!(run.name, None);
    s.runner
        .say(&run.id, "why is the build slow?", false)
        .unwrap();
    let now = s.get(&run.id);
    assert_eq!(
        (now.name.as_deref(), now.name_by),
        (Some("why is the build slow"), Some(NameBy::Words))
    );
    s.runner.ctx(&run.id).unwrap().lock().run.status = RunStatus::Idle;
    s.runner.say(&run.id, "and the tests", false).unwrap();
    assert_eq!(
        s.get(&run.id).name.as_deref(),
        Some("why is the build slow")
    );
}

#[tokio::test]
async fn a_name_the_caller_gives_is_kept_as_typed_and_never_asked_about() {
    let asked = Arc::new(AtomicUsize::new(0));
    let a = asked.clone();
    let s = setup(namer(move |_t| {
        a.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Some("a model's name".to_string()) })
    }));
    let run = s
        .ask_with("r", "do the thing", spec("ask"), |e| {
            e.name = Some("  \"Card 4: landing retries.\"  ".into())
        })
        .unwrap();
    assert_eq!(
        (run.name.as_deref(), run.name_by),
        (Some("Card 4: landing retries"), Some(NameBy::Hand))
    );
    flush().await;
    assert_eq!(asked.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn the_models_name_replaces_the_words_once_it_answers_and_the_page_hears_it() {
    let texts = Arc::new(StdMutex::new(Vec::<String>::new()));
    let t = texts.clone();
    let s = setup(namer(move |text| {
        t.lock().unwrap().push(text);
        Box::pin(async { Some("phone top bar overflow".to_string()) })
    }));
    let run = s
        .ask("r", "Please fix the top bar on a phone, it wraps")
        .unwrap();
    assert_eq!(run.name_by, Some(NameBy::Words));
    until(
        || s.get(&run.id).name_by == Some(NameBy::Model),
        "the model's name",
    )
    .await;
    assert_eq!(
        s.get(&run.id).name.as_deref(),
        Some("phone top bar overflow")
    );
    assert_eq!(
        *texts.lock().unwrap(),
        vec!["Please fix the top bar on a phone, it wraps".to_string()]
    );
    let last = s.changes().pop().unwrap();
    assert_eq!(
        (last.id, last.name.as_deref()),
        (run.id, Some("phone top bar overflow"))
    );
}

#[tokio::test]
async fn the_models_name_is_numbered_too_when_another_run_took_it_first() {
    let s = setup(namer(|_| Box::pin(async { Some("same name".to_string()) })));
    let a = s.ask("r", "first task").unwrap();
    let b = s.ask("r", "second task").unwrap();
    until(
        || {
            s.get(&a.id).name_by == Some(NameBy::Model)
                && s.get(&b.id).name_by == Some(NameBy::Model)
        },
        "both names",
    )
    .await;
    let mut names = vec![s.get(&a.id).name.unwrap(), s.get(&b.id).name.unwrap()];
    names.sort();
    assert_eq!(names, vec!["same name", "same name 2"]);
}

#[tokio::test]
async fn a_rename_the_runs_end_or_no_answer_keeps_what_the_run_has() {
    type Slot = Arc<StdMutex<Vec<tokio::sync::oneshot::Sender<Option<String>>>>>;
    let slots: Slot = Arc::new(StdMutex::new(vec![]));
    let sl = slots.clone();
    let s = setup(namer(move |_| {
        let (tx, rx) = tokio::sync::oneshot::channel();
        sl.lock().unwrap().push(tx);
        Box::pin(async move { rx.await.ok().flatten() })
    }));
    let next = || async {
        until(|| !slots.lock().unwrap().is_empty(), "the namer").await;
        slots.lock().unwrap().remove(0)
    };
    let renamed = s.ask("r", "first task").unwrap();
    let mine = next().await;
    s.runner.rename(&renamed.id, "mine").unwrap();
    let _ = mine.send(Some("the model's".into()));
    flush().await;
    let now = s.get(&renamed.id);
    assert_eq!(
        (now.name.as_deref(), now.name_by),
        (Some("mine"), Some(NameBy::Hand))
    );

    let ended = s.ask("r", "second task").unwrap();
    let late = next().await;
    s.end(1);
    let heard = s.changes().len();
    let _ = late.send(Some("too late".into()));
    flush().await;
    let now = s.get(&ended.id);
    assert_eq!(
        (now.name.as_deref(), now.name_by),
        (Some("second task"), Some(NameBy::Words))
    );
    assert_eq!(s.changes().len(), heard);

    let silent = s.ask("r", "third task").unwrap();
    let _ = next().await.send(None);
    flush().await;
    let now = s.get(&silent.id);
    assert_eq!(
        (now.name.as_deref(), now.name_by),
        (Some("third task"), Some(NameBy::Words))
    );
}

#[tokio::test]
async fn a_namer_that_throws_leaves_the_words_name() {
    // a namer that fails answers nothing, which is how a Rust namer throws
    let s = setup(namer(|_| Box::pin(async { None })));
    let run = s.ask("r", "first task").unwrap();
    flush().await;
    let now = s.get(&run.id);
    assert_eq!(
        (now.name.as_deref(), now.name_by),
        (Some("first task"), Some(NameBy::Words))
    );
}

#[tokio::test]
async fn the_model_is_asked_only_for_runs_a_person_started_and_not_while_low_work_is_held() {
    let asked = Arc::new(StdMutex::new(Vec::<String>::new()));
    let make = |asked: Arc<StdMutex<Vec<String>>>| -> NamerFn {
        Arc::new(move |text: String| -> BoxFut<Option<String>> {
            asked.lock().unwrap().push(text);
            Box::pin(async { None })
        })
    };
    let s = setup(RunnerOptions {
        namer: Some(make(asked.clone())),
        ..Default::default()
    });
    s.ask_with("r", "one of a group", spec("ask"), |e| {
        e.group = Some("g1".into())
    })
    .unwrap();
    s.ask_with("r", "a card's child", spec("ask"), |e| {
        e.parent = Some("co123456".into())
    })
    .unwrap();
    s.ask_with("r", "low work", spec("ask"), |e| {
        e.priority = Some("low".into())
    })
    .unwrap();
    let mut unattended = spec("ask");
    unattended.unattended = Some("No one answers this run.".into());
    s.ask_with("r", "no one watches", unattended, |_| {})
        .unwrap();
    s.ask("r", "mine").unwrap();
    flush().await;
    assert_eq!(*asked.lock().unwrap(), vec!["mine".to_string()]);

    let held = setup(RunnerOptions {
        namer: Some(make(asked.clone())),
        may: Some(Arc::new(|_h: &str, p: &str| {
            if p == "low" {
                Decision::Hold {
                    why: "the window is nearly spent".into(),
                    until: None,
                }
            } else {
                Decision::Go
            }
        })),
        ..Default::default()
    });
    let run = held.ask("r", "while held").unwrap();
    flush().await;
    assert_eq!(*asked.lock().unwrap(), vec!["mine".to_string()]);
    assert_eq!(held.get(&run.id).name_by, Some(NameBy::Words));
}

#[tokio::test]
async fn a_flows_step_an_incubator_stage_and_a_run_with_nothing_said_have_none() {
    let s = setup(stage_of("seed"));
    let flow = s.runner.flow_owner();
    let mut st = spec("ask");
    st.flow_step = Some(FlowStepName {
        workflow: "ship".into(),
        step: "build".into(),
        source: "bundled".into(),
    });
    assert_eq!(
        s.ask_with("r", "build it", st, |e| e.flow_owner = Some(flow))
            .unwrap()
            .name,
        None
    );
    assert_eq!(s.ask("seed", "a stage's step").unwrap().name, None);
    assert_eq!(s.chat("s", "").name, None);
}

#[tokio::test]
async fn renaming_cleans_the_name_and_refuses_nothing_an_ended_run_and_an_unknown_one() {
    let s = setup(Default::default());
    let run = s.ask("r", "first task").unwrap();
    let before = s.changes().len();
    let renamed = s
        .runner
        .rename(&run.id, "  the  landing   queue. ")
        .unwrap();
    assert_eq!(
        (renamed.name.as_deref(), renamed.name_by),
        (Some("the landing queue"), Some(NameBy::Hand))
    );
    assert_eq!(s.changes().len(), before + 1);
    assert_eq!(
        s.runner.rename(&run.id, "  ").unwrap_err(),
        RunError::Steer("write a name first".into())
    );
    assert!(matches!(
        s.runner.rename("nope", "x"),
        Err(RunError::UnknownRun(_))
    ));
    s.end(0);
    assert_eq!(
        s.runner.rename(&run.id, "later").unwrap_err(),
        RunError::Steer("the run has ended".into())
    );
    assert_eq!(s.get(&run.id).name.as_deref(), Some("the landing queue"));
}

// a side question

fn side_setup(opts: RunnerOptions) -> Setup {
    setup_with(
        opts,
        |_| {},
        |h| Fake {
            caps: DriverCaps {
                model: true,
                ..Default::default()
            },
            ..Fake::new(h)
        },
    )
}

/// a job at work in the checkout that has its session
fn job(s: &Setup, id: &str, note: &str, f: impl FnOnce(&mut StartExtras)) -> Run {
    let run = s.ask_with(id, note, spec("ask"), f).unwrap();
    s.ctx(s.count() - 1).session(SESSION);
    s.get(&run.id)
}

fn quiz() -> PromptInput {
    PromptInput::Question {
        questions: vec![RunQuestion {
            question: "which?".into(),
            header: "which".into(),
            options: vec![RunQuestionOption {
                label: "x".into(),
                description: "".into(),
            }],
            multi_select: false,
        }],
    }
}

#[tokio::test]
async fn starts_a_chat_on_the_parents_repo_forked_from_its_session_and_the_parent_hears_nothing() {
    let s = side_setup(Default::default());
    let parent = job(&s, "r", "migrate the billing checkout", |_| {});
    let before = serde_json::to_value(s.get(&parent.id)).unwrap();
    let heard = s.changes().iter().filter(|r| r.id == parent.id).count();
    let side = s
        .runner
        .side(
            &parent.id,
            "  what is the retry backoff default?  ",
            agent(),
            Some("the laptop".into()),
        )
        .unwrap();
    assert_eq!(side.repo_id, "r");
    assert_eq!(
        (side.action.as_str(), side.chat, side.status),
        ("chat", true, RunStatus::Working)
    );
    assert_eq!(
        (side.harness.as_str(), side.by.as_deref()),
        ("claude", Some("the laptop"))
    );
    let sof = side.side_of.clone().unwrap();
    assert_eq!(
        (sof.run.as_str(), sof.title.as_str()),
        (parent.id.as_str(), "migrate the billing checkout")
    );
    assert_eq!(
        (side.name.as_deref(), side.name_by),
        (
            Some("what is the retry backoff default"),
            Some(NameBy::Words)
        )
    );
    assert_ne!(side.id, parent.id);
    let steps: Vec<(StepKind, Option<String>)> = side
        .steps
        .iter()
        .map(|x| (x.kind, x.text.clone()))
        .collect();
    assert_eq!(
        steps,
        vec![
            (
                StepKind::Note,
                Some(side_note("migrate the billing checkout"))
            ),
            (
                StepKind::User,
                Some("what is the retry backoff default?".into())
            ),
        ]
    );
    assert_eq!(
        s.driver(1).started(),
        vec![side_message("what is the retry backoff default?")]
    );
    let c = s.ctx(1);
    assert_eq!(
        (c.spec.resume.as_deref(), c.spec.fork),
        (Some(SESSION), true)
    );
    assert_eq!(c.spec.allowed_tools, spec("chat").allowed_tools);
    assert_eq!(c.cwd, "/tmp/r");
    assert_eq!(serde_json::to_value(s.get(&parent.id)).unwrap(), before);
    assert!(s.driver(0).said().is_empty());
    assert_eq!(s.driver(0).started().len(), 1);
    assert_eq!(
        s.changes().iter().filter(|r| r.id == parent.id).count(),
        heard
    );
    let ids: Vec<String> = s
        .runner
        .active_runs_for("r")
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(ids, vec![parent.id, side.id]);
}

#[tokio::test]
async fn is_asked_of_a_run_mid_turn_waiting_on_a_prompt_or_a_chat_between_turns() {
    let s = side_setup(Default::default());
    let working = job(&s, "a", "migrate the billing checkout", |_| {});
    assert_eq!(working.status, RunStatus::Working);
    let one = s.runner.side(&working.id, "one", agent(), None).unwrap();
    assert_eq!(one.side_of.unwrap().run, working.id);

    let waiting = job(&s, "b", "migrate the billing checkout", |_| {});
    let _asked = s.ctx(2).ask(quiz(), "q-1", None);
    assert_eq!(s.get(&waiting.id).status, RunStatus::Waiting);
    let two = s.runner.side(&waiting.id, "two", agent(), None).unwrap();
    assert_eq!(two.side_of.unwrap().run, waiting.id);

    let chat = s.chat("c", "hello");
    s.ctx(4).session(SESSION);
    s.ctx(4).result(result("ok"), None);
    assert_eq!(s.get(&chat.id).status, RunStatus::Idle);
    let three = s.runner.side(&chat.id, "three", agent(), None).unwrap();
    assert_eq!(three.side_of.unwrap().run, chat.id);
}

#[tokio::test]
async fn runs_on_the_parents_harness_whose_session_it_forks_with_the_model_it_was_given() {
    let s = side_setup(Default::default());
    let parent = s
        .start(repo("r"), "ask", spec("ask"), "look", codex(), |_| {})
        .unwrap();
    s.ctx(0).session("thread-1");
    let side = s
        .runner
        .side(
            &parent.id,
            "what is the port",
            with(agent(), "model", json!("gpt-6-luna")),
            None,
        )
        .unwrap();
    assert_eq!(side.harness, "codex");
    let a = side.agent_settings.unwrap();
    assert_eq!(
        (a.harness.as_str(), a.model.as_str()),
        ("codex", "gpt-6-luna")
    );
    let c = s.ctx(1);
    assert_eq!(
        (c.spec.resume.as_deref(), c.spec.fork),
        (Some("thread-1"), true)
    );
    let claude = job(&s, "s", "migrate the billing checkout", |_| {});
    let a = s
        .runner
        .side(
            &claude.id,
            "and here",
            with(agent(), "model", json!("haiku")),
            None,
        )
        .unwrap()
        .agent_settings
        .unwrap();
    assert_eq!((a.harness.as_str(), a.model.as_str()), ("claude", "haiku"));
}

#[tokio::test]
async fn of_a_branch_run_starts_in_the_runs_worktree_where_its_session_is_filed() {
    let s = side_setup(Default::default());
    let parent = s
        .start(repo("r"), "ask", spec("ask"), "on a branch", agent(), |x| {
            x.branch = Some(BranchStart {
                branch: Some(RunBranch {
                    name: "run/b1".into(),
                    target: "main".into(),
                    base: "base".into(),
                    dir: "/scratch/b1".into(),
                    state: RunBranchState::Working,
                    origin: "b1".into(),
                    work: Some("w-test2345".into()),
                    group: None,
                    open_pr: false,
                    held: false,
                }),
                ..Default::default()
            })
        })
        .unwrap();
    s.ctx(0).session(SESSION);
    let side = s
        .runner
        .side(&parent.id, "which files did you touch", agent(), None)
        .unwrap();
    assert_eq!(s.ctx(1).cwd, "/scratch/b1");
    assert!(side.branch.is_none());
    assert_eq!(side.side_of.clone().unwrap().run, parent.id);
    assert_eq!(first_text(&side), side_note("on a branch"));
    assert_eq!(s.runner.sides_in("/scratch/b1"), 1);
    assert_eq!(s.runner.sides_in("/tmp/r"), 0);
    s.ctx(1).result(result("ok"), None);
    assert_eq!(s.runner.sides_in("/scratch/b1"), 1);
    s.runner.stop(&side.id, None).unwrap();
    assert_eq!(s.runner.sides_in("/scratch/b1"), 0);
}

#[tokio::test]
async fn keeps_the_folders_the_parents_session_reads_beside_its_own() {
    let s = side_setup(Default::default());
    let parent = job(&s, "r", "with files", |e| {
        e.add_dirs = Some(vec!["/goal/files".into()])
    });
    s.runner
        .side(&parent.id, "what is in the files", agent(), None)
        .unwrap();
    assert_eq!(
        s.ctx(1).spec.add_dirs,
        Some(vec!["/goal/files".to_string()])
    );
}

#[tokio::test]
async fn stays_open_when_its_parent_ends_and_ends_by_itself() {
    let s = side_setup(Default::default());
    let parent = job(&s, "r", "migrate the billing checkout", |_| {});
    let side = s
        .runner
        .side(&parent.id, "what is the port", agent(), None)
        .unwrap();
    s.ctx(0).result(result("ok"), None);
    assert_eq!(s.get(&parent.id).status, RunStatus::Done);
    assert_eq!(s.get(&side.id).status, RunStatus::Working);
    s.ctx(1).result(result("ok"), None);
    assert_eq!(s.get(&side.id).status, RunStatus::Idle);
    s.runner.say(&side.id, "and the host?", false).unwrap();
    let last = s.get(&side.id).steps.pop().unwrap();
    assert_eq!(
        (last.kind, last.text.as_deref()),
        (StepKind::User, Some("and the host?"))
    );
    s.runner.stop(&side.id, None).unwrap();
    assert!(
        !s.get(&parent.id)
            .steps
            .iter()
            .any(|x| x.kind == StepKind::User)
    );
}

// a side question refused

#[tokio::test]
async fn the_parent_is_gone() {
    let s = side_setup(Default::default());
    assert!(matches!(
        s.runner.side("nope1234", "what is the port", agent(), None),
        Err(RunError::UnknownRun(_))
    ));
}

#[tokio::test]
async fn the_parent_has_ended() {
    let s = side_setup(Default::default());
    let parent = job(&s, "r", "migrate the billing checkout", |_| {});
    s.ctx(0).result(result("ok"), None);
    let e = steer_msg(
        s.runner
            .side(&parent.id, "what is the port", agent(), None)
            .unwrap_err(),
    );
    assert!(e.contains("the run has ended"));
}

#[tokio::test]
async fn the_parent_has_no_session_yet() {
    let s = side_setup(Default::default());
    let opened = s.chat("r", "");
    assert_eq!(
        s.runner
            .side(&opened.id, "what is the port", agent(), None)
            .unwrap_err(),
        RunError::Steer("the run has no session to fork yet: ask once it has begun".into())
    );
    let begun = s.ask("s", "look").unwrap();
    let e = steer_msg(
        s.runner
            .side(&begun.id, "what is the port", agent(), None)
            .unwrap_err(),
    );
    assert!(e.contains("no session to fork yet"));
}

#[tokio::test]
async fn the_checkout_is_full() {
    let s = side_setup(Default::default());
    let parent = job(&s, "r", "migrate the billing checkout", |_| {});
    for i in 1..CHECKOUT_RUNS_PER_REPO {
        job(&s, "r", &format!("task {i}"), |_| {});
    }
    assert_eq!(
        s.runner
            .side(&parent.id, "what is the port", agent(), None)
            .unwrap_err(),
        RunError::Steer(checkout_full("r", CHECKOUT_RUNS_PER_REPO))
    );
    assert_eq!(s.runner.active_runs_for("r").len(), CHECKOUT_RUNS_PER_REPO);
}

#[tokio::test]
async fn nothing_was_asked_the_parent_is_a_side_question_itself_or_the_repo_is_an_incubator_seed() {
    let s = side_setup(stage_of("seed"));
    let parent = job(&s, "r", "migrate the billing checkout", |_| {});
    assert_eq!(
        s.runner.side(&parent.id, "   ", agent(), None).unwrap_err(),
        RunError::Steer("write the question first".into())
    );
    let side = s
        .runner
        .side(&parent.id, "what is the port", agent(), None)
        .unwrap();
    s.ctx(1).session("bbbbbbbb-0000-4000-8000-000000000002");
    let e = steer_msg(
        s.runner
            .side(&side.id, "and the host", agent(), None)
            .unwrap_err(),
    );
    assert!(e.contains("a side question already"));
    let staged = job(&s, "seed", "step one", |_| {});
    assert_eq!(
        s.runner
            .side(&staged.id, "what is the port", agent(), None)
            .unwrap_err(),
        RunError::Steer("an incubator stage takes no side question".into())
    );
}

// a side question's model

fn between() -> (Setup, Run, Run) {
    let s = side_setup(Default::default());
    let parent = job(&s, "r", "migrate the billing checkout", |_| {});
    let side = s
        .runner
        .side(
            &parent.id,
            "what is the port",
            with(agent(), "model", json!("haiku")),
            None,
        )
        .unwrap();
    s.ctx(1).session("bbbbbbbb-0000-4000-8000-000000000002");
    s.ctx(1).result(result("ok"), None);
    let side = s.get(&side.id);
    (s, parent, side)
}

#[tokio::test]
async fn changes_between_its_turns_the_harness_is_asked_the_run_says_so_and_its_timeline_notes_it()
{
    let (s, _parent, side) = between();
    assert_eq!(side.status, RunStatus::Idle);
    let after = s.runner.remodel(&side.id, "sonnet").await.unwrap();
    assert_eq!(
        *s.driver(1).models.lock().unwrap(),
        vec!["sonnet".to_string()]
    );
    let a = after.agent_settings.clone().unwrap();
    assert_eq!((a.harness.as_str(), a.model.as_str()), ("claude", "sonnet"));
    let last = after.steps.last().unwrap();
    assert_eq!(
        (last.kind, last.text.as_deref()),
        (
            StepKind::Note,
            Some("model: sonnet, from the next message on")
        )
    );
    let change = s.changes().pop().unwrap();
    assert_eq!(
        (change.id, change.agent_settings.unwrap().model),
        (side.id, "sonnet".to_string())
    );
}

#[tokio::test]
async fn asked_for_the_model_it_has_changes_nothing() {
    let (s, _parent, side) = between();
    let steps = side.steps.len();
    s.runner.remodel(&side.id, "haiku").await.unwrap();
    assert!(s.driver(1).models.lock().unwrap().is_empty());
    assert_eq!(s.get(&side.id).steps.len(), steps);
}

#[tokio::test]
async fn is_refused_mid_reply_on_a_run_that_is_no_side_question_on_an_ended_one_and_for_a_name_the_harness_does_not_take()
 {
    let (s, parent, side) = between();
    assert_eq!(
        s.runner.remodel(&parent.id, "sonnet").await.unwrap_err(),
        RunError::Steer("only a side question changes its model once it has started".into())
    );
    assert_eq!(
        s.runner.remodel(&side.id, "gpt-6-luna").await.unwrap_err(),
        RunError::Steer("claude takes no model named gpt-6-luna".into())
    );
    assert!(matches!(
        s.runner.remodel("nope1234", "sonnet").await,
        Err(RunError::UnknownRun(_))
    ));
    s.runner.say(&side.id, "and the host?", false).unwrap();
    assert_eq!(
        s.runner.remodel(&side.id, "sonnet").await.unwrap_err(),
        RunError::Steer("it is mid-reply: pick the model once it has answered".into())
    );
    s.ctx(1).result(result("ok"), None);
    s.runner.stop(&side.id, None).unwrap();
    s.ctx(1).exited(DriveExit {
        code: Some(0),
        ..Default::default()
    });
    assert_eq!(
        s.runner.remodel(&side.id, "sonnet").await.unwrap_err(),
        RunError::Steer("the run has ended".into())
    );
}

#[tokio::test]
async fn stays_as_it_was_when_the_harness_says_no_or_has_no_way_to_change_it() {
    let (s, _parent, side) = between();
    *s.driver(1).model_answer.lock().unwrap() = Some("no answer".into());
    assert_eq!(
        s.runner.remodel(&side.id, "opus").await.unwrap_err(),
        RunError::Steer("the model stays as it was: no answer".into())
    );
    assert_eq!(s.get(&side.id).agent_settings.unwrap().model, "haiku");

    let other = setup_with(
        Default::default(),
        |_| {},
        |h| Fake {
            label: "Fixed",
            ..Fake::new(h)
        },
    );
    let parent = other.ask("r", "look").unwrap();
    other.ctx(0).session(SESSION);
    let side2 = other
        .runner
        .side(&parent.id, "what is the port", agent(), None)
        .unwrap();
    other.ctx(1).result(result("ok"), None);
    assert_eq!(
        other.runner.remodel(&side2.id, "opus").await.unwrap_err(),
        RunError::Steer(
            "the model stays as it was: Fixed changes no model mid-conversation".into()
        )
    );
}

// a person steering a run through the runner

fn steer_driver() -> Fake {
    Fake {
        label: "Steer fixture",
        caps: DriverCaps {
            steer: true,
            interrupt: true,
            ..Default::default()
        },
        on_start: Some(Arc::new(|c: &Arc<RunCtx>| c.session("session-1"))),
        stop_exits: Some(true),
        ..Fake::new("claude")
    }
}

/// One driver for a runner's one run.
fn one(driver: Arc<Fake>, stage: bool) -> Runner {
    Runner::new(
        RunnerHooks {
            on_change: Arc::new(|_| {}),
            on_gone: Arc::new(|_| {}),
            on_heard: None,
            status: None,
            branch_state: None,
        },
        RunnerOptions {
            driver: Some(Arc::new(move |_h: &str| -> Arc<dyn RunDriver> {
                driver.clone()
            })),
            stage: stage.then(|| -> StageFn { Arc::new(|_r: &Repo| true) }),
            ..Default::default()
        },
    )
}

fn app() -> Repo {
    repo_at("app", "/scratch/app")
}

fn steer_job(driver: Arc<Fake>, stage: bool) -> (Runner, String) {
    let runner = one(driver, stage);
    let run = runner
        .start(StartArgs::new(
            app(),
            "ask",
            spec("ask"),
            "build it",
            agent(),
        ))
        .unwrap();
    (runner, run.id)
}

fn steer_chat(driver: Arc<Fake>) -> (Runner, String) {
    let runner = one(driver, false);
    let run = runner
        .start(StartArgs::new(app(), "chat", spec("chat"), "", agent()))
        .unwrap();
    runner.say(&run.id, "hello", false).unwrap();
    (runner, run.id)
}

#[tokio::test]
async fn a_persons_message_reaches_a_working_jobs_wire_and_shows_as_their_step_the_status_stays() {
    let driver = Arc::new(steer_driver());
    let (runner, id) = steer_job(driver.clone(), false);
    assert_eq!(runner.get(&id).unwrap().status, RunStatus::Working);
    runner.say(&id, "  use bun  ", true).unwrap();
    assert_eq!(driver.steered(), vec!["use bun"]);
    let run = runner.get(&id).unwrap();
    assert_eq!(run.status, RunStatus::Working);
    let last = run.steps.last().unwrap();
    assert_eq!(
        (last.kind, last.text.as_deref()),
        (StepKind::User, Some("use bun"))
    );
}

#[tokio::test]
async fn without_steer_the_old_rules_stand_a_job_takes_no_message_a_replying_chat_takes_none() {
    let a = Arc::new(steer_driver());
    let (runner, id) = steer_job(a.clone(), false);
    assert_eq!(
        steer_msg(runner.say(&id, "hi", false).unwrap_err()),
        "only a chat takes messages"
    );
    assert!(a.steered().is_empty());
    let b = Arc::new(steer_driver());
    let (r2, id2) = steer_chat(b.clone());
    assert_eq!(
        steer_msg(r2.say(&id2, "more", false).unwrap_err()),
        "Steer fixture is still replying"
    );
    assert!(b.steered().is_empty());
}

#[tokio::test]
async fn a_chat_waiting_for_its_next_message_takes_it_as_a_turn_steer_or_not() {
    let driver = Arc::new(steer_driver());
    let (runner, id) = steer_chat(driver.clone());
    driver.ctx().result(result("hi"), None);
    assert_eq!(runner.get(&id).unwrap().status, RunStatus::Idle);
    runner.say(&id, "next", true).unwrap();
    assert_eq!(driver.said(), vec!["next"]);
    assert!(driver.steered().is_empty());
    assert_eq!(runner.get(&id).unwrap().status, RunStatus::Working);
}

#[tokio::test]
async fn an_ended_run_a_stage_a_driver_without_the_wire_and_an_empty_message_are_refused() {
    let ended = Arc::new(steer_driver());
    let (r1, id1) = steer_job(ended.clone(), false);
    ended.ctx().result(result("ok"), None);
    ended.ctx().exited(DriveExit {
        code: Some(0),
        ..Default::default()
    });
    assert_eq!(
        steer_msg(r1.say(&id1, "late", true).unwrap_err()),
        "the run has ended"
    );

    let (r2, id2) = steer_job(Arc::new(steer_driver()), true);
    assert!(
        steer_msg(r2.say(&id2, "hi", true).unwrap_err())
            .starts_with("an incubator stage takes no messages")
    );

    let plain = Arc::new(Fake {
        label: "Plain fixture",
        on_start: Some(Arc::new(|c: &Arc<RunCtx>| c.session("s"))),
        ..Fake::new("claude")
    });
    let (r3, id3) = steer_job(plain, false);
    assert_eq!(
        steer_msg(r3.say(&id3, "hi", true).unwrap_err()),
        "Plain fixture takes no message mid-turn here"
    );

    let (r4, id4) = steer_job(Arc::new(steer_driver()), false);
    assert_eq!(
        steer_msg(r4.say(&id4, "   ", true).unwrap_err()),
        "say something first"
    );
}

#[tokio::test]
async fn a_driver_that_cannot_take_it_now_says_why_and_no_step_is_added() {
    let driver = Arc::new(steer_driver());
    driver.takes.store(false, Ordering::Relaxed);
    let (runner, id) = steer_job(driver, false);
    let before = runner.get(&id).unwrap().steps.len();
    assert_eq!(
        steer_msg(runner.say(&id, "hi", true).unwrap_err()),
        "it cannot take a message just now: it is starting or ending"
    );
    assert_eq!(runner.get(&id).unwrap().steps.len(), before);
}

#[tokio::test]
async fn an_unknown_run_is_its_own_error_for_a_404() {
    let (runner, _id) = steer_job(Arc::new(steer_driver()), false);
    assert!(matches!(
        runner.say("nope", "hi", true),
        Err(RunError::UnknownRun(_))
    ));
    assert!(matches!(
        runner.interrupt("nope", None),
        Err(RunError::UnknownRun(_))
    ));
}

#[tokio::test]
async fn stops_a_chats_reply_and_notes_it_prompts_the_turn_left_waiting_are_denied() {
    let driver = Arc::new(steer_driver());
    let (runner, id) = steer_chat(driver.clone());
    let asked = driver
        .ctx()
        .ask(PromptInput::Question { questions: vec![] }, "q1", None);
    assert_eq!(runner.get(&id).unwrap().status, RunStatus::Waiting);
    runner.interrupt(&id, None).unwrap();
    assert_eq!(driver.interrupts.load(Ordering::Relaxed), 1);
    assert_eq!(asked.await, RunAnswer::deny());
    assert!(notes(&runner.get(&id).unwrap()).contains(&"you stopped the turn".to_string()));
    assert!(driver.steered().is_empty());
}

#[tokio::test]
async fn with_a_message_a_jobs_turn_stops_and_the_message_goes_next() {
    let driver = Arc::new(steer_driver());
    let (runner, id) = steer_job(driver.clone(), false);
    runner.interrupt(&id, Some("do the other thing")).unwrap();
    assert_eq!(driver.interrupts.load(Ordering::Relaxed), 1);
    assert_eq!(driver.steered(), vec!["do the other thing"]);
    let run = runner.get(&id).unwrap();
    assert!(
        run.steps
            .iter()
            .any(|x| x.text.as_deref() == Some("you stopped the turn; your message goes next"))
    );
    let last = run.steps.last().unwrap();
    assert_eq!(
        (last.kind, last.text.as_deref()),
        (StepKind::User, Some("do the other thing"))
    );
}

#[tokio::test]
async fn a_job_is_never_stopped_with_nothing_to_go_on_with_stop_ends_it_instead() {
    let driver = Arc::new(steer_driver());
    let (runner, id) = steer_job(driver.clone(), false);
    assert!(
        steer_msg(runner.interrupt(&id, None).unwrap_err())
            .starts_with("a job stops its turn only for a message")
    );
    assert_eq!(driver.interrupts.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn a_turn_the_driver_cannot_stop_leaves_the_wire_untouched() {
    let driver = Arc::new(steer_driver());
    driver.stoppable.store(false, Ordering::Relaxed);
    let (runner, id) = steer_job(driver.clone(), false);
    assert!(
        steer_msg(runner.interrupt(&id, Some("instead")).unwrap_err())
            .starts_with("there is no turn running to stop")
    );
    assert!(driver.steered().is_empty());
    assert!(notes(&runner.get(&id).unwrap()).is_empty());
}

#[tokio::test]
async fn a_chat_between_turns_has_nothing_to_stop_and_a_stage_is_never_stopped() {
    let driver = Arc::new(steer_driver());
    let (runner, id) = steer_chat(driver.clone());
    driver.ctx().result(result("hi"), None);
    assert_eq!(
        steer_msg(runner.interrupt(&id, None).unwrap_err()),
        "nothing to stop: it waits for your message"
    );
    let (r2, id2) = steer_job(Arc::new(steer_driver()), true);
    assert!(
        steer_msg(r2.interrupt(&id2, Some("x")).unwrap_err())
            .starts_with("an incubator stage takes no messages")
    );
}

// the stall watchdog in the runner

fn stall_driver(nudge: bool, tool: bool, holding: Option<Arc<AtomicBool>>) -> Arc<Fake> {
    Arc::new(Fake {
        caps: DriverCaps {
            nudge,
            ..Default::default()
        },
        holding,
        stop_exits: Some(false),
        on_start: Some(Arc::new(move |c: &Arc<RunCtx>| {
            if tool {
                c.step(NewStep::tool(
                    crate::runtypes::RunTool {
                        name: "Bash".into(),
                        title: "bun test".into(),
                        status: crate::runtypes::ToolStatus::Running,
                        output: None,
                        paths: None,
                        touches_unknown: false,
                    },
                    None,
                ));
            } else {
                c.step(NewStep::text("looking", None));
            }
            c.changed();
        })),
        ..Fake::new("claude")
    })
}

fn stall_start(d: Arc<Fake>, action: &str, stage: bool) -> (Runner, String) {
    let runner = one(d, stage);
    let run = runner
        .start(StartArgs::new(
            repo_at("api", "/r/api"),
            action,
            spec(action),
            "fix the thing",
            agent(),
        ))
        .unwrap();
    (runner, run.id)
}

fn later(ms: i64) -> i64 {
    crate::types::now_ms() + ms
}

fn quiet_past() -> i64 {
    later(STALL_AFTER + 1000)
}

#[tokio::test]
async fn quiet_past_stall_after_with_no_tool_open_one_wrap_up_message_and_its_note_still_working() {
    let f = stall_driver(true, false, None);
    let (runner, id) = stall_start(f.clone(), "ask", false);
    assert!(
        runner
            .watchdog(later(STALL_AFTER - 60_000), STALL_AFTER)
            .is_empty()
    );
    assert!(f.nudged.lock().unwrap().is_empty());
    assert!(runner.watchdog(quiet_past(), STALL_AFTER).is_empty());
    assert_eq!(
        *f.nudged.lock().unwrap(),
        vec![wrap_up_message(STALL_AFTER)]
    );
    let run = runner.get(&id).unwrap();
    let last = run.steps.last().unwrap();
    assert_eq!(
        (last.kind, last.text.as_deref()),
        (StepKind::Note, Some(WRAP_UP_NOTE))
    );
    assert!(run.stall.unwrap().warned > 0);
    assert_eq!(run.status, RunStatus::Working);
    assert!(runner.watchdog(later(60_000), STALL_AFTER).is_empty());
    assert_eq!(f.nudged.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_open_tool_call_is_not_quiet_however_long() {
    let f = stall_driver(true, true, None);
    let (runner, id) = stall_start(f.clone(), "ask", false);
    assert!(
        runner
            .watchdog(later(10 * STALL_AFTER), STALL_AFTER)
            .is_empty()
    );
    assert!(f.nudged.lock().unwrap().is_empty());
    assert!(runner.get(&id).unwrap().stall.is_none());
}

#[tokio::test]
async fn quiet_again_after_the_wrap_up_stopped_with_the_stall_marked_and_said() {
    let f = stall_driver(true, false, None);
    let (runner, id) = stall_start(f, "ask", false);
    runner.watchdog(quiet_past(), STALL_AFTER);
    let stopped = runner.watchdog(quiet_past(), STALL_AFTER);
    assert_eq!(
        stopped.into_iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![id.clone()]
    );
    let run = runner.get(&id).unwrap();
    assert!(run.stall.unwrap().stopped.unwrap() > 0);
    assert!(notes(&run).contains(&stall_stop_note(STALL_AFTER)));
    runner.when_ended(&id).unwrap().await;
    assert_eq!(runner.get(&id).unwrap().status, RunStatus::Stopped);
    assert!(
        runner
            .watchdog(later(5 * STALL_AFTER), STALL_AFTER)
            .is_empty()
    );
}

#[tokio::test]
async fn a_harness_that_takes_no_message_mid_turn_gets_the_note_alone_then_the_stop() {
    let f = stall_driver(false, false, None);
    let (runner, id) = stall_start(f, "ask", false);
    assert!(runner.watchdog(quiet_past(), STALL_AFTER).is_empty());
    let last = runner.get(&id).unwrap().steps.pop().unwrap();
    assert!(
        last.text
            .unwrap()
            .contains("Claude Code takes no message mid-turn")
    );
    assert_eq!(runner.watchdog(quiet_past(), STALL_AFTER).len(), 1);
}

#[tokio::test]
async fn never_watched_a_chat_an_incubator_stages_run_a_run_holding_for_a_subagent() {
    let chat = stall_driver(true, false, None);
    let (cr, cid) = stall_start(chat.clone(), "chat", false);
    assert_eq!(cr.get(&cid).unwrap().status, RunStatus::Working);
    assert!(cr.watchdog(later(10 * STALL_AFTER), STALL_AFTER).is_empty());
    assert!(chat.nudged.lock().unwrap().is_empty());

    let stage = stall_driver(true, false, None);
    let (sr, _sid) = stall_start(stage.clone(), "ask", true);
    assert!(sr.watchdog(later(10 * STALL_AFTER), STALL_AFTER).is_empty());
    assert!(stage.nudged.lock().unwrap().is_empty());

    let holding = Arc::new(AtomicBool::new(true));
    let held = stall_driver(true, false, Some(holding.clone()));
    let (hr, _hid) = stall_start(held.clone(), "ask", false);
    assert!(hr.watchdog(quiet_past(), STALL_AFTER).is_empty());
    assert!(held.nudged.lock().unwrap().is_empty());
    holding.store(false, Ordering::Relaxed);
    hr.watchdog(quiet_past(), STALL_AFTER);
    assert_eq!(held.nudged.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn whenended_is_null_for_a_run_the_runner_never_had() {
    let (runner, _id) = stall_start(stall_driver(true, false, None), "ask", false);
    assert!(runner.when_ended("nope").is_none());
}

// a branch run

fn branch_on(id: &str, f: impl FnOnce(&mut BranchStart)) -> BranchStart {
    let mut b = BranchStart {
        branch: Some(RunBranch {
            name: format!("run/x-{id}"),
            target: "main".into(),
            base: "b0".into(),
            dir: format!("/w/{id}"),
            state: RunBranchState::Working,
            origin: id.into(),
            work: None,
            group: None,
            open_pr: false,
            held: false,
        }),
        ..Default::default()
    };
    f(&mut b);
    b
}

struct Branchy {
    s: Setup,
    read: Arc<StdMutex<Vec<String>>>,
}

fn branch_setup(state: RunBranchState) -> Branchy {
    let read = Arc::new(StdMutex::new(Vec::<String>::new()));
    let rd = read.clone();
    let s = setup_with(
        Default::default(),
        move |h| {
            h.status = Some(Arc::new(|_id: String| -> BoxFut<Option<RepoStatus>> {
                Box::pin(async { None })
            }));
            h.branch_state = Some(Arc::new(
                move |r: Run| -> BoxFut<Result<RunBranchState, String>> {
                    rd.lock().unwrap().push(r.id);
                    Box::pin(async move { Ok(state) })
                },
            ));
        },
        Fake::new,
    );
    Branchy { s, read }
}

fn rrepo(id: &str) -> Repo {
    repo_at(id, &format!("/r/{id}"))
}

fn on_branch(
    s: &Setup,
    r: &str,
    action: &str,
    note: &str,
    b: BranchStart,
    f: impl FnOnce(&mut StartExtras),
) -> Result<Run, RunError> {
    s.start(rrepo(r), action, spec(action), note, agent(), |x| {
        x.branch = Some(b);
        f(&mut x.extras);
    })
}

#[tokio::test]
async fn works_in_its_worktree_and_its_prompt_says_how_its_work_lands() {
    let b = branch_setup(RunBranchState::Ready);
    let run = on_branch(
        &b.s,
        "a",
        "propose",
        "add a thing",
        branch_on("a", |_| {}),
        |_| {},
    )
    .unwrap();
    let rb = run.branch.clone().unwrap();
    assert_eq!(
        (rb.name.as_str(), rb.dir.as_str(), rb.state),
        ("run/x-a", "/w/a", RunBranchState::Working)
    );
    assert_eq!(b.s.ctx(0).cwd, "/w/a");
    let prompt = b.s.driver(0).started()[0].clone();
    assert!(prompt.contains("at /w/a"));
    assert!(!prompt.contains("/r/a"));
    assert!(prompt.contains(
        "Commit your work on this branch with a message that says what changed, and do not push."
    ));
    assert!(crate::pathx::js_trim_end(&prompt).ends_with("once the user says so."));
    assert_eq!(
        (run.steps[0].kind, first_text(&run)),
        (StepKind::Note, "on branch run/x-a in /w/a".to_string())
    );
}

#[tokio::test]
async fn shares_nothing_with_the_checkout_a_checkout_run_and_branch_runs_go_side_by_side_at_most_three_of_those()
 {
    let b = branch_setup(RunBranchState::Ready);
    b.s.start(rrepo("a"), "ask", spec("ask"), "x", agent(), |_| {})
        .unwrap();
    assert!(b.s.runner.active_for("a").is_some());
    for i in 0..BRANCH_RUNS_PER_REPO {
        on_branch(
            &b.s,
            "a",
            "ask",
            "x",
            branch_on(&format!("b{i}"), |_| {}),
            |_| {},
        )
        .unwrap();
    }
    assert_eq!(b.s.runner.branch_runs_for("a").len(), BRANCH_RUNS_PER_REPO);
    let e = on_branch(&b.s, "a", "ask", "x", branch_on("b9", |_| {}), |_| {}).unwrap_err();
    assert!(e.message().contains("3 branch runs going"));
    assert!(matches!(
        on_branch(&b.s, "a", "ask", "x", branch_on("b8", |_| {}), |_| {}),
        Err(RunError::BranchCap(_))
    ));
    let b2 = branch_setup(RunBranchState::Ready);
    on_branch(&b2.s, "c", "ask", "x", branch_on("c1", |_| {}), |_| {}).unwrap();
    assert!(b2.s.runner.active_for("c").is_none());
    assert!(
        b2.s.start(rrepo("c"), "ask", spec("ask"), "y", agent(), |_| {})
            .is_ok()
    );
}

#[tokio::test]
async fn a_workspace_run_is_refused_a_branch() {
    let b = branch_setup(RunBranchState::Ready);
    let sc = WorkspaceScope {
        workspace: "w".into(),
        primary: "/r/a".into(),
        others: vec![],
        other_ids: None,
        skipped: vec![],
    };
    let e =
        b.s.start(rrepo("a"), "ask", spec("ask"), "x", agent(), |x| {
            x.scope = Some(sc);
            x.branch = Some(branch_on("a", |_| {}));
        })
        .unwrap_err();
    assert!(e.message().contains("not on a branch"));
}

#[tokio::test]
async fn settles_from_its_worktree_ready_is_changed_nothing_is_unchanged() {
    for (state, outcome) in [
        (RunBranchState::Ready, Outcome::Changed),
        (RunBranchState::Uncommitted, Outcome::Changed),
        (RunBranchState::Nothing, Outcome::Unchanged),
    ] {
        let b = branch_setup(state);
        let run = on_branch(&b.s, "a", "ask", "x", branch_on("a", |_| {}), |_| {}).unwrap();
        b.s.ctx(0).result(result("ok"), None);
        until(|| b.s.get(&run.id).outcome.is_some(), "the settle").await;
        assert_eq!(*b.read.lock().unwrap(), vec![run.id.clone()]);
        let now = b.s.get(&run.id);
        assert_eq!(now.branch.unwrap().state, state);
        assert_eq!(now.outcome, Some(outcome));
    }
}

#[tokio::test]
async fn prepare_runs_in_the_worktree_before_the_agent_starts_and_its_notes_land_on_the_timeline() {
    let b = branch_setup(RunBranchState::Ready);
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let run = on_branch(
        &b.s,
        "a",
        "ask",
        "x",
        branch_on("a", |x| {
            x.prepare = Some(Box::new(move |say| {
                Box::pin(async move {
                    say("$ bun install --frozen-lockfile");
                    let _ = rx.await;
                    Ok(())
                })
            }))
        }),
        |_| {},
    )
    .unwrap();
    flush().await;
    assert!(b.s.driver(0).started().is_empty());
    assert_eq!(b.s.get(&run.id).status, RunStatus::Working);
    let _ = tx.send(());
    until(|| b.s.driver(0).started().len() == 1, "the agent's start").await;
    assert!(
        b.s.get(&run.id)
            .steps
            .iter()
            .any(|x| x.text.as_deref() == Some("$ bun install --frozen-lockfile"))
    );
}

#[tokio::test]
async fn a_prepare_that_throws_fails_the_run_before_the_agent_starts() {
    let b = branch_setup(RunBranchState::Nothing);
    let run = on_branch(
        &b.s,
        "a",
        "ask",
        "x",
        branch_on("a", |x| {
            x.prepare = Some(Box::new(|_say| {
                Box::pin(async { Err("bun install exited 1".to_string()) })
            }))
        }),
        |_| {},
    )
    .unwrap();
    until(
        || b.s.get(&run.id).status == RunStatus::Failed,
        "the failure",
    )
    .await;
    assert_eq!(
        b.s.get(&run.id).error.as_deref(),
        Some("setup failed: bun install exited 1")
    );
    assert!(b.s.driver(0).started().is_empty());
}

#[tokio::test]
async fn a_stop_while_it_sets_up_ends_it_there_and_the_agent_never_starts() {
    let b = branch_setup(RunBranchState::Nothing);
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let run = on_branch(
        &b.s,
        "a",
        "ask",
        "x",
        branch_on("a", |x| {
            x.prepare = Some(Box::new(move |_say| {
                Box::pin(async move {
                    let _ = rx.await;
                    Ok(())
                })
            }))
        }),
        |_| {},
    )
    .unwrap();
    b.s.runner.stop(&run.id, None).unwrap();
    assert_eq!(b.s.get(&run.id).status, RunStatus::Stopped);
    let _ = tx.send(());
    flush().await;
    assert!(b.s.driver(0).started().is_empty());
    assert_eq!(b.s.driver(0).stops.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn a_specs_resume_and_message_start_a_plain_run_on_that_session_with_that_message() {
    let b = branch_setup(RunBranchState::Ready);
    let mut s = spec("ask");
    s.resume = Some("sess-2".into());
    s.message = Some("canopy restarted".into());
    b.s.start(rrepo("a"), "ask", s, "", agent(), |_| {})
        .unwrap();
    assert_eq!(b.s.driver(0).started(), vec!["canopy restarted"]);
    assert_eq!(b.s.ctx(0).spec.resume.as_deref(), Some("sess-2"));
}

#[tokio::test]
async fn a_chat_started_with_extras_resume_hands_the_session_to_the_driver() {
    let b = branch_setup(RunBranchState::Ready);
    let run =
        b.s.start(rrepo("a"), "chat", spec("chat"), "", agent(), |x| {
            x.extras.resume = Some("s1".into())
        })
        .unwrap();
    b.s.runner.say(&run.id, "carry on", false).unwrap();
    assert_eq!(b.s.ctx(0).spec.resume.as_deref(), Some("s1"));
}

#[tokio::test]
async fn a_branchs_resume_wins_over_extras_resume() {
    let b = branch_setup(RunBranchState::Ready);
    on_branch(
        &b.s,
        "a",
        "ask",
        "",
        branch_on("a", |x| {
            x.resume = Some("b1".into());
            x.message = Some("go".into());
        }),
        |e| e.resume = Some("s1".into()),
    )
    .unwrap();
    assert_eq!(b.s.ctx(0).spec.resume.as_deref(), Some("b1"));
}

#[tokio::test]
async fn a_fix_it_run_resumes_the_session_with_its_own_first_message() {
    let b = branch_setup(RunBranchState::Ready);
    on_branch(
        &b.s,
        "a",
        "ask",
        "",
        branch_on("a", |x| {
            x.resume = Some("sess-1".into());
            x.message = Some("the queue sent it back".into());
        }),
        |_| {},
    )
    .unwrap();
    assert_eq!(b.s.driver(0).started(), vec!["the queue sent it back"]);
    assert_eq!(b.s.ctx(0).spec.resume.as_deref(), Some("sess-1"));
    let ask = spec("ask");
    let with_resume = DriveSpec {
        allowed_tools: ask.allowed_tools.clone(),
        max_turns: ask.max_turns,
        resume: Some("sess-1".into()),
        ..Default::default()
    };
    let args = cli_args(&with_resume, &agent(), false);
    let at = args.iter().position(|a| a == "--resume").unwrap();
    assert_eq!(args[at + 1], "sess-1");
    let plain = DriveSpec {
        allowed_tools: ask.allowed_tools,
        max_turns: ask.max_turns,
        ..Default::default()
    };
    assert!(!cli_args(&plain, &agent(), false).contains(&"--resume".to_string()));
}

async fn first_branch_note(start_note: &str) {
    let b = branch_setup(RunBranchState::Ready);
    let branch = branch_on("first-note", |x| {
        x.start_note = Some(start_note.into());
        x.prepare = Some(Box::new(|say| {
            Box::pin(async move {
                say("$ fixture setup");
                Ok(())
            })
        }));
        let rb = x.branch.as_mut().unwrap();
        rb.work = Some("w-first-note".into());
        rb.group = Some("group-first-note".into());
    });
    let run = on_branch(&b.s, "a", "ask", "user task", branch, |e| {
        e.group = Some("group-first-note".into());
        e.priority = Some("low".into());
    })
    .unwrap();
    assert_eq!(
        (run.steps[0].kind, first_text(&run)),
        (StepKind::Note, start_note.to_string())
    );
    assert_eq!(
        run.steps[1].text.as_deref(),
        Some("on branch run/x-first-note in /w/first-note")
    );
    let first = b.s.changes()[0].clone();
    assert_eq!(first_text(&first), start_note);
    assert_eq!(first.note, "user task");
    assert_eq!(
        (first.group.as_deref(), first.priority.as_deref()),
        (Some("group-first-note"), Some("low"))
    );
    let fb = first.branch.unwrap();
    assert_eq!(
        (fb.work.as_deref(), fb.group.as_deref()),
        (Some("w-first-note"), Some("group-first-note"))
    );
    until(|| b.s.driver(0).started().len() == 1, "the agent's start").await;
    assert_eq!(
        notes(&b.s.get(&run.id)),
        vec![
            start_note.to_string(),
            "on branch run/x-first-note in /w/first-note".to_string(),
            "$ fixture setup".to_string()
        ]
    );
}

#[tokio::test]
async fn the_first_branch_note_is_started_in_a_warm_worktree_before_location_and_setup() {
    first_branch_note("started in a warm worktree").await;
}

#[tokio::test]
async fn the_first_branch_note_is_no_warm_worktree_setup_will_run_before_location_and_setup() {
    first_branch_note("no warm worktree; setup will run").await;
}

// the driver a run gets (runner-drivers.test.ts)

fn changed_status() -> RepoStatus {
    serde_json::from_value(json!({
        "branch": "main", "upstream": "origin/main", "ahead": 1, "behind": 0, "files": [],
        "lastCommit": {"hash": "abc", "subject": "x", "at": 1}, "user": null
    }))
    .unwrap()
}

fn drivers_setup(opts: RunnerOptions) -> Setup {
    setup_with(
        opts,
        |h| {
            h.status = Some(Arc::new(|_id: String| -> BoxFut<Option<RepoStatus>> {
                Box::pin(async { Some(changed_status()) })
            }))
        },
        |h| Fake {
            label: if h == "codex" { "Codex" } else { "Claude Code" },
            ..Fake::new(h)
        },
    )
}

fn env(pairs: &[(&str, &str)]) -> Env {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[tokio::test]
async fn by_the_settings_harness_the_run_says_which_and_its_process_is_told_which_run_repo_and_backend_it_is()
 {
    let s = drivers_setup(RunnerOptions {
        backend: Some("mini".into()),
        ..Default::default()
    });
    let a = s
        .start(repo("a"), "ask", spec("ask"), "do x", agent(), |_| {})
        .unwrap();
    let b = s
        .start(
            repo("b"),
            "ask",
            spec("ask"),
            "do y",
            with(codex(), "model", json!("gpt-5.5")),
            |_| {},
        )
        .unwrap();
    let harnesses: Vec<&str> = s.made.lock().unwrap().iter().map(|d| d.harness).collect();
    assert_eq!(harnesses, vec!["claude", "codex"]);
    assert_eq!(
        (a.harness.as_str(), b.harness.as_str()),
        ("claude", "codex")
    );
    assert_eq!(
        s.ctx(1).env,
        env(&[
            ("CANOPY_RUN", &b.id),
            ("CANOPY_REPO", "b"),
            ("CANOPY_BACKEND", "mini")
        ])
    );
    assert_eq!(s.ctx(1).agent["model"], "gpt-5.5");
    let first = s.driver(1).started()[0].clone();
    assert!(first.contains("Note from the user:\ndo y"));
    assert!(first.contains("/tmp/b"));
    s.ctx(1).result(
        RunResult {
            text: "ok".into(),
            duration_ms: 1.0,
            turns: 1.0,
            tokens: Some(crate::runtypes::RunTokens {
                input: 5.0,
                cached_input: 0.0,
                output: 2.0,
                reasoning: 0.0,
                total: 7.0,
            }),
            ..Default::default()
        },
        None,
    );
    assert_eq!(s.get(&b.id).status, RunStatus::Done);
    until(|| s.get(&b.id).outcome.is_some(), "the outcome").await;
    assert_eq!(s.get(&b.id).outcome, Some(Outcome::Changed));
    assert_eq!(s.get(&b.id).result.unwrap().cost_usd, None);
}

#[tokio::test]
async fn a_harness_that_cannot_start_here_is_refused_in_its_own_words_before_a_run_exists() {
    let s = setup_with(
        Default::default(),
        |_| {},
        |h| Fake {
            missing: Some("the codex CLI is not on PATH; install Codex and sign in first".into()),
            ..Fake::new(h)
        },
    );
    let e = s
        .start(repo("a"), "ask", spec("ask"), "x", codex(), |_| {})
        .unwrap_err();
    assert!(e.message().contains("the codex CLI is not on PATH"));
    assert!(s.runner.list().is_empty());
    let e = s
        .start(repo("a"), "ask", spec("ask"), " ", agent(), |_| {})
        .unwrap_err();
    assert!(e.message().contains("write what the agent should do first"));
}

#[test]
fn without_a_swap_claude_gets_the_stream_json_driver_and_codex_the_app_server_one() {
    assert_eq!(default_driver("claude").label(), "Claude Code");
    assert_eq!(default_driver_at("codex", "1.2.3").label(), "Codex");
    assert_eq!(
        run_env("r", "x", None, None),
        env(&[("CANOPY_RUN", "r"), ("CANOPY_REPO", "x")])
    );
}

// a Codex job through the Runner (runner-drivers.test.ts)

fn codex_step(method: &str, id: &str, script: &str) -> Value {
    let started = method == "item/started";
    json!({"notify": method, "params": {"threadId": "$THREAD", "turnId": "$TURN", "item": {
        "type": "commandExecution", "id": id, "command": format!("/bin/sh -lc '{script}'"),
        "status": if started { "inProgress" } else { "completed" },
        "aggregatedOutput": if started { Value::Null } else { json!(" M a.ts\n") },
        "exitCode": if started { Value::Null } else { json!(0) },
    }}})
}

fn codex_approval(id: &str, script: &str, reason: &str) -> Value {
    json!({"request": "item/commandExecution/requestApproval", "params": {
        "kind": "command", "threadId": "$THREAD", "turnId": "$TURN", "itemId": id,
        "command": format!("/bin/sh -lc '{script}'"), "availableDecisions": ["accept", "cancel"],
        "reason": reason,
    }})
}

#[tokio::test]
async fn its_rules_answer_a_plain_read_by_themselves_the_rest_parks_one_note_says_commands_leave_the_sandbox()
 {
    use crate::codexrun::{CodexDriver, CodexOptions};
    use crate::testfake::{bun_binary, testdata};
    let dir = tempfile::Builder::new()
        .prefix("canopy-runner-codex-")
        .tempdir()
        .unwrap();
    let path = dir.path().join("repo");
    std::fs::create_dir(&path).unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let scenario = dir
        .path()
        .join("scenario.json")
        .to_string_lossy()
        .into_owned();
    let log = dir.path().join("log.jsonl").to_string_lossy().into_owned();
    let escalate = "command failed; retry without sandbox?";
    std::fs::write(
        &scenario,
        json!({"turns": [[
            codex_step("item/started", "c1", "git status --short"),
            codex_approval("c1", "git status --short", escalate),
            codex_step("item/completed", "c1", "git status --short"),
            codex_approval("c2", "git push", escalate),
            {"notify": "item/completed", "params": {"threadId": "$THREAD", "turnId": "$TURN", "item": {"type": "agentMessage", "id": "m", "text": "Status read; push declined.", "phase": "final_answer"}}},
            {"notify": "thread/tokenUsage/updated", "params": {"threadId": "$THREAD", "turnId": "$TURN", "tokenUsage": {"total": {"totalTokens": 30, "inputTokens": 20, "cachedInputTokens": 5, "outputTokens": 10, "reasoningOutputTokens": 2}}}},
            {"complete": "completed", "durationMs": 42},
        ]]})
        .to_string(),
    )
    .unwrap();
    let fake = testdata("fake-codex-app-server.ts");
    let home = home.to_string_lossy().into_owned();
    let (sc, lg) = (scenario.clone(), log.clone());
    let spawn: crate::driver::SpawnFn = Arc::new(move |argv: &[String], cwd: &str, e: &Env| {
        let more = env(&[("FAKE_CODEX_SCENARIO", &sc), ("FAKE_CODEX_LOG", &lg)]);
        crate::driver::plain_spawn(argv, cwd, &crate::runtypes::env_over(e, &more))
    });
    let make: DriverFactory = Arc::new(move |h: &str| -> Arc<dyn RunDriver> {
        if h == "codex" {
            Arc::new(CodexDriver::new(CodexOptions {
                command: Some(vec![bun_binary(), fake.clone()]),
                grace_ms: Some(3_000),
                spawn: Some(spawn.clone()),
                base_env: Some(vec![
                    ("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into()),
                    ("HOME".into(), home.clone()),
                    ("CODEX_HOME".into(), format!("{home}/.codex")),
                ]),
                ..Default::default()
            }))
        } else {
            Arc::new(Fake::new(h))
        }
    });
    let runner = Runner::new(
        RunnerHooks {
            on_change: Arc::new(|_| {}),
            on_gone: Arc::new(|_| {}),
            on_heard: None,
            status: Some(Arc::new(|_id: String| -> BoxFut<Option<RepoStatus>> {
                Box::pin(async { Some(changed_status()) })
            })),
            branch_state: None,
        },
        RunnerOptions {
            backend: Some("mini".into()),
            driver: Some(make),
            ..Default::default()
        },
    );
    let run = runner
        .start(StartArgs::new(
            repo_at("app", &path.to_string_lossy()),
            "ask",
            spec("ask"),
            "read the status, then push",
            with(codex(), "yolo", json!(false)),
        ))
        .unwrap();
    let id = run.id.clone();
    let now = |id: &str| runner.get(id).unwrap();
    until(|| now(&id).status == RunStatus::Waiting, "the push prompt").await;
    // the read never showed: the job's git-read rules took it
    let prompt = now(&id).prompt.unwrap();
    assert_eq!(prompt.id, "p1");
    let PromptInput::Permission(p) = prompt.ask else {
        panic!("a permission")
    };
    assert_eq!((p.tool.as_str(), p.title.as_str()), ("Bash", "git push"));
    runner.answer(&id, "p1", RunAnswer::deny()).unwrap();
    until(|| now(&id).status.terminal(), "the end").await;
    let run = now(&id);
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(run.harness, "codex");
    assert_eq!(run.session.as_deref(), Some("thr-1"));
    assert_eq!(
        serde_json::to_value(run.result.clone().unwrap()).unwrap(),
        json!({
            "text": "Status read; push declined.", "costUsd": 0, "durationMs": 42, "turns": 1,
            "tokens": {"input": 20, "cachedInput": 5, "output": 10, "reasoning": 2, "total": 30},
            "model": "fake-model", "provider": "openai",
        })
    );
    let notes: Vec<String> = run
        .steps
        .iter()
        .filter(|s| s.kind == StepKind::Note)
        .filter_map(|s| s.text.clone())
        .collect();
    assert_eq!(notes.iter().filter(|n| n.contains("sandbox")).count(), 1);
    assert!(notes[0].contains("a command failed in codex's sandbox and asks to run outside it"));
    assert!(notes.contains(&"denied: git push".to_string()));
    until(|| now(&id).outcome.is_some(), "the outcome").await;
    assert_eq!(now(&id).outcome, Some(Outcome::Changed));
    let sent: Vec<Value> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let reply = |n: i64| {
        sent.iter()
            .find(|m| m.get("id") == Some(&json!(n)) && m.get("method").is_none())
            .and_then(|m| m.get("result").cloned())
    };
    assert_eq!(reply(0), Some(json!({"decision": "accept"})));
    assert_eq!(reply(1), Some(json!({"decision": "decline"})));
    // canopy's CANOPY_* ride into the thread's config for the commands codex runs
    let thread = sent
        .iter()
        .find(|m| m.get("method") == Some(&json!("thread/start")))
        .map(|m| m["params"].clone())
        .unwrap();
    let config = &thread["config"];
    assert_eq!(config["shell_environment_policy.set.CANOPY_RUN"], json!(id));
    assert_eq!(
        config["shell_environment_policy.set.CANOPY_BACKEND"],
        json!("mini")
    );
    assert_eq!(
        config["shell_environment_policy.set.CANOPY_REPO"],
        json!("app")
    );
    // every command and edit comes to canopy's rules, and a job that may
    // not edit runs in the read-only sandbox
    assert_eq!(
        (&thread["approvalPolicy"], &thread["sandbox"]),
        (&json!("untrusted"), &json!("read-only"))
    );
    let init = sent
        .iter()
        .find(|m| m.get("method") == Some(&json!("initialize")))
        .unwrap();
    assert_eq!(init["params"]["clientInfo"]["name"], json!("canopy"));
}

#[tokio::test]
async fn antigravity_gets_its_own_driver_and_cannot_start_in_an_isolated_stage() {
    assert_eq!(default_driver("antigravity").harness(), "antigravity");
    let s = drivers_setup(RunnerOptions {
        stage: Some(Arc::new(|_r: &Repo| true)),
        ..Default::default()
    });
    let e = s
        .start(
            repo("google"),
            "ask",
            spec("ask"),
            "do x",
            with(agent(), "harness", json!("antigravity")),
            |_| {},
        )
        .unwrap_err();
    assert!(
        e.message()
            .contains("Antigravity is not supported in the incubator stage runner")
    );
    assert_eq!(s.count(), 0);
}

fn extra() -> Env {
    env(&[
        ("CANOPY_API", "http://10.250.14.1:7850"),
        ("CANOPY_TOKEN", "cnp_coordinator_x"),
    ])
}

fn holds(all: &Env, part: &Env) -> bool {
    part.iter()
        .all(|(k, v)| all.iter().any(|(a, b)| a == k && b == v))
}

#[tokio::test]
async fn its_env_reaches_the_process_over_runenvs_and_through_a_stage_filter_too() {
    let s = drivers_setup(RunnerOptions {
        backend: Some("mini".into()),
        ..Default::default()
    });
    let run = s
        .start(repo("a"), "ask", spec("ask"), "go", agent(), |x| {
            x.extras.env = Some(extra())
        })
        .unwrap();
    let mut want = env(&[
        ("CANOPY_RUN", &run.id),
        ("CANOPY_REPO", "a"),
        ("CANOPY_BACKEND", "mini"),
    ]);
    want.extend(extra());
    assert_eq!(run_env(&run.id, "a", Some("mini"), Some(&extra())), want);
    let c = s.ctx(0);
    assert_eq!(c.env, want);
    let staged = spawn_env(
        &c.env,
        true,
        false,
        c.pass.as_ref(),
        &env(&[("CANOPY_API", "http://127.0.0.1:7850")]),
    );
    assert!(holds(&staged, &extra()));
    let via = spawn_env(&c.env, false, true, c.pass.as_ref(), &[]);
    assert!(holds(&via, &extra()));
}

#[test]
fn a_runs_process_never_gets_the_servers_node_env_unless_the_run_was_handed_one() {
    let base = env(&[("NODE_ENV", "production"), ("PATH", "/bin")]);
    let run = env(&[("CANOPY_RUN", "r1")]);
    assert_eq!(
        spawn_env(&run, false, false, None, &base),
        env(&[("PATH", "/bin"), ("CANOPY_RUN", "r1")])
    );
    assert!(
        !spawn_env(&run, true, false, None, &base)
            .iter()
            .any(|(k, _)| k == "NODE_ENV")
    );
    let pass = env(&[("NODE_ENV", "test")]);
    let with_pass = spawn_env(&run, false, false, Some(&pass), &base);
    assert_eq!(
        with_pass
            .iter()
            .find(|(k, _)| k == "NODE_ENV")
            .map(|(_, v)| v.as_str()),
        Some("test")
    );
}

#[tokio::test]
async fn an_id_given_at_the_start_names_the_run_and_one_in_use_is_refused() {
    let s = drivers_setup(Default::default());
    let run = s
        .start(repo("a"), "ask", spec("ask"), "go", agent(), |x| {
            x.extras.id = Some("co123456".into())
        })
        .unwrap();
    assert_eq!(run.id, "co123456");
    let e = s
        .start(repo("b"), "ask", spec("ask"), "go", agent(), |x| {
            x.extras.id = Some("co123456".into())
        })
        .unwrap_err();
    assert!(e.message().contains("a run co123456 exists already"));
}

#[tokio::test]
async fn a_parent_given_at_the_start_is_on_the_run_before_its_first_change_is_heard() {
    let s = drivers_setup(Default::default());
    let run = s
        .start(repo("a"), "ask", spec("ask"), "go", agent(), |x| {
            x.by = Some("coordinator".into());
            x.extras.parent = Some("co123456".into());
        })
        .unwrap();
    assert_eq!(run.parent.as_deref(), Some("co123456"));
    assert_eq!(s.changes()[0].parent.as_deref(), Some("co123456"));
}

#[tokio::test]
async fn never_runs_here_without_a_coordinators_runner_it_refuses_before_a_run_exists() {
    let s = drivers_setup(Default::default());
    let mut coord = action_spec("coordinate").unwrap();
    coord.task = "Task: coordinate.".into();
    let e = s
        .start(repo("a"), "coordinate", coord, "ship it", agent(), |_| {})
        .unwrap_err();
    assert!(matches!(e, RunError::StageAway(_)));
    assert!(s.runner.list().is_empty());
}

fn trips(skipped: bool) -> WorkspaceScope {
    WorkspaceScope {
        workspace: "bike-trips".into(),
        primary: "/tmp/a".into(),
        others: vec!["/w/trips-analysis".into()],
        other_ids: None,
        skipped: if skipped {
            vec!["ssh://mini/x (on mini)".into()]
        } else {
            vec![]
        },
    }
}

#[tokio::test]
async fn carries_the_workspace_hands_the_others_to_the_driver_and_says_what_it_left_out() {
    let s = drivers_setup(Default::default());
    let run = s
        .start(repo("a"), "ask", spec("ask"), "look", agent(), |x| {
            x.scope = Some(trips(true))
        })
        .unwrap();
    assert_eq!(run.workspace.as_deref(), Some("bike-trips"));
    assert_eq!(
        s.ctx(0).spec.add_dirs,
        Some(vec!["/w/trips-analysis".to_string()])
    );
    assert_eq!(
        (run.steps[0].kind, first_text(&run)),
        (
            StepKind::Note,
            "left out of this run: ssh://mini/x (on mini)".to_string()
        )
    );
}

#[tokio::test]
async fn folders_the_server_adds_join_the_workspaces_and_a_run_with_neither_has_none() {
    let s = drivers_setup(Default::default());
    let goal = "/seeds/goal-files/ab12cd34".to_string();
    let both = s
        .start(repo("a"), "ask", spec("ask"), "look", agent(), |x| {
            x.scope = Some(trips(true));
            x.extras.add_dirs = Some(vec![goal.clone()]);
        })
        .unwrap();
    assert_eq!(
        s.ctx(0).spec.add_dirs,
        Some(vec!["/w/trips-analysis".to_string(), goal.clone()])
    );
    assert_eq!(both.add_dirs, Some(vec![goal.clone()]));
    s.start(repo("b"), "ask", spec("ask"), "look", agent(), |x| {
        x.extras.add_dirs = Some(vec![goal.clone()])
    })
    .unwrap();
    assert_eq!(s.ctx(1).spec.add_dirs, Some(vec![goal.clone()]));
    let none = s
        .start(repo("c"), "ask", spec("ask"), "look", agent(), |x| {
            x.extras.add_dirs = Some(vec![])
        })
        .unwrap();
    assert_eq!(s.ctx(2).spec.add_dirs, None);
    assert_eq!(none.add_dirs, None);
    let ws = s
        .start(repo("d"), "ask", spec("ask"), "look", agent(), |x| {
            x.scope = Some(trips(true))
        })
        .unwrap();
    assert_eq!(ws.add_dirs, None);
}

#[tokio::test]
async fn a_chat_opened_empty_keeps_the_workspace_wording_in_its_first_prompt() {
    let s = drivers_setup(Default::default());
    let run = s
        .start(repo("a"), "chat", spec("chat"), "", agent(), |x| {
            x.scope = Some(trips(true))
        })
        .unwrap();
    s.runner.say(&run.id, "hello", false).unwrap();
    let prompt = s.driver(0).started()[0].clone();
    assert!(prompt.contains("workspace bike-trips"));
    assert!(prompt.contains("Work only inside these folders"));
}

#[tokio::test]
async fn opens_idle_the_first_message_starts_the_driver_framed_later_ones_are_its_next_turns() {
    let s = drivers_setup(Default::default());
    let run = s
        .start(repo("a"), "chat", spec("chat"), "", codex(), |_| {})
        .unwrap();
    assert_eq!(run.status, RunStatus::Idle);
    assert!(s.driver(0).started().is_empty());
    s.runner.say(&run.id, "hello", false).unwrap();
    assert!(s.driver(0).started()[0].ends_with("First message from the user:\nhello"));
    assert_eq!(s.get(&run.id).status, RunStatus::Working);
    assert!(
        s.runner
            .say(&run.id, "too soon", false)
            .unwrap_err()
            .message()
            .contains("Codex is still replying")
    );
    s.ctx(0).result(result("hi"), None);
    assert_eq!(s.get(&run.id).status, RunStatus::Idle);
    s.runner.say(&run.id, "more", false).unwrap();
    assert_eq!(s.driver(0).said(), vec!["more"]);
    let users: Vec<String> = s
        .get(&run.id)
        .steps
        .into_iter()
        .filter(|x| x.kind == StepKind::User)
        .filter_map(|x| x.text)
        .collect();
    assert_eq!(users, vec!["hello", "more"]);
    s.ctx(0).result(result("ok"), None);
    s.runner.stop(&run.id, None).unwrap();
    assert_eq!(s.driver(0).stops.load(Ordering::Relaxed), 1);
    s.ctx(0).exited(DriveExit {
        code: Some(0),
        ..Default::default()
    });
    assert_eq!(s.get(&run.id).status, RunStatus::Done);
}

#[tokio::test]
async fn a_chat_that_never_started_its_agent_is_simply_done() {
    let s = drivers_setup(Default::default());
    let run = s.chat("a", "");
    s.runner.stop(&run.id, None).unwrap();
    assert_eq!(s.get(&run.id).status, RunStatus::Done);
    assert_eq!(s.driver(0).stops.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn a_stop_while_a_prompt_waits_denies_it_then_the_exit_is_a_stop() {
    let s = drivers_setup(Default::default());
    let run = s
        .start(repo("a"), "ask", spec("ask"), "x", codex(), |_| {})
        .unwrap();
    let asked = s.ctx(0).ask(
        PromptInput::Permission(crate::runtypes::PermissionAsk {
            tool: "Bash".into(),
            title: "git push".into(),
            detail: "git push".into(),
            description: None,
            command: None,
            cwd: None,
            paths: None,
            no_rule: None,
        }),
        "0",
        None,
    );
    assert_eq!(s.get(&run.id).status, RunStatus::Waiting);
    assert_eq!(
        s.runner
            .answer(&run.id, "nope", RunAnswer::allow())
            .unwrap_err()
            .to_string(),
        crate::driver::NOT_WAITING
    );
    s.runner.stop(&run.id, None).unwrap();
    assert_eq!(asked.await, RunAnswer::deny());
    assert_eq!(s.driver(0).stops.load(Ordering::Relaxed), 1);
    s.ctx(0).exited(DriveExit {
        code: None,
        stderr: "killed".into(),
        error: None,
    });
    let now = s.get(&run.id);
    assert_eq!(now.status, RunStatus::Stopped);
    assert_eq!(
        now.steps.last().unwrap().text.as_deref(),
        Some("denied: git push")
    );
}

#[tokio::test]
async fn the_browsers_answer_reaches_the_prompt() {
    let s = drivers_setup(Default::default());
    let run = s
        .start(repo("a"), "ask", spec("ask"), "x", agent(), |_| {})
        .unwrap();
    let asked = s.ctx(0).ask(
        PromptInput::Permission(crate::runtypes::PermissionAsk {
            tool: "Bash".into(),
            title: "ls".into(),
            detail: "ls".into(),
            description: None,
            command: None,
            cwd: None,
            paths: None,
            no_rule: None,
        }),
        "0",
        None,
    );
    let pid = s.get(&run.id).prompt.unwrap().id;
    s.runner.answer(&run.id, &pid, RunAnswer::allow()).unwrap();
    assert_eq!(asked.await, RunAnswer::allow());
    assert_eq!(s.get(&run.id).status, RunStatus::Working);
}

#[tokio::test]
async fn stage_exec_and_coord_exec_wire_runner_and_hold_quiet() {
    use crate::stageclient::StageClient;
    use crate::stageclient::tests::{fenced_state, start_fake_runner};
    use crate::stagewire::{Fenced, STAGE_AWAY};

    let tmp = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(tmp.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let root = format!("{dir}/_incubator");
    let seed = format!("{root}/coin");
    std::fs::create_dir_all(&seed).unwrap();
    let sock = format!("{dir}/runner-stage.sock");
    let (st, stop) = start_fake_runner(&sock, fenced_state(&root)).await;
    let client = StageClient::new(&sock);

    let mut seed_repo = repo("_incubator/coin");
    seed_repo.name = "coin".into();
    seed_repo.path = seed.clone();

    // StageExec::Away refuses with stage_away words
    let s_away = drivers_setup(RunnerOptions {
        stage: Some(Arc::new(|r| r.id.starts_with("_incubator/"))),
        stage_exec: Some(Arc::new(|| StageExec::Away)),
        stage_away: Some(Arc::new(|| "stages off here".into())),
        ..Default::default()
    });
    let err = s_away
        .start(seed_repo.clone(), "ask", spec("ask"), "go", agent(), |_| {})
        .unwrap_err();
    assert_eq!(err, RunError::StageAway("stages off here".into()));

    // Before hello, harnesses_now() is None -> StageAway
    let c_cold = client.clone();
    let s_cold = drivers_setup(RunnerOptions {
        stage: Some(Arc::new(|r| r.id.starts_with("_incubator/"))),
        stage_exec: Some(Arc::new(move || StageExec::Runner(c_cold.clone()))),
        ..Default::default()
    });
    let err = s_cold
        .start(seed_repo.clone(), "ask", spec("ask"), "go", agent(), |_| {})
        .unwrap_err();
    assert_eq!(err, RunError::StageAway(STAGE_AWAY.into()));

    // After hello, missing harness in runner is refused
    st.lock().unwrap().harnesses = vec!["codex".into()];
    client.hello(None).await;
    let err = s_cold
        .start(seed_repo.clone(), "ask", spec("ask"), "go", agent(), |_| {})
        .unwrap_err();
    assert_eq!(
        err.message(),
        "claude is not installed in the stages container"
    );

    // With claude available, stage run gets spawn + track, and hold_quiet keeps
    // live_in / live_any / stage_alive_in true while seed stays busy
    st.lock().unwrap().harnesses = vec!["claude".into()];
    client.hello(None).await;

    let c_live = client.clone();
    let s_live = drivers_setup(RunnerOptions {
        stage: Some(Arc::new(|r| r.id.starts_with("_incubator/"))),
        stage_exec: Some(Arc::new(move || StageExec::Runner(c_live.clone()))),
        quiet_wait_ms: Some(60),
        ..Default::default()
    });
    let run = s_live
        .start(seed_repo.clone(), "ask", spec("ask"), "go", agent(), |_| {})
        .unwrap();
    let ctx = s_live.ctx(0);
    assert!(ctx.stage);
    assert!(ctx.spawn.is_some());
    assert!(ctx.track.is_some());

    // Keep seed marked busy so hold_quiet stays held past quiet_wait_ms
    st.lock().unwrap().live_by_seed.insert(seed.clone(), 1);
    let (exit_tx, exit_rx) = tokio::sync::oneshot::channel::<Option<i32>>();
    let fake_proc = crate::driver::Proc {
        stdin: None,
        stdout: None,
        stderr: None,
        exited: Box::pin(async move { exit_rx.await.unwrap_or(None) }),
        kill: Arc::new(|| {}),
        fence_refusal: None,
    };
    let tracked = (ctx.track.as_ref().unwrap())(fake_proc);
    assert!(s_live.runner.live_in(&seed));
    assert!(s_live.runner.live_any());
    assert!(s_live.runner.stage_alive_in(&seed));

    let _ = exit_tx.send(Some(0));
    assert_eq!(tracked.exited.await, Some(0));
    // Process exited and quiet_wait elapsed, but seed is still busy -> still live_in
    assert!(s_live.runner.live_in(&seed));
    // Clear busy -> hold_quiet releases and live_in clears
    st.lock().unwrap().live_by_seed.insert(seed.clone(), 0);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while s_live.runner.live_in(&seed) && std::time::Instant::now() < end {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(!s_live.runner.live_in(&seed));
    ctx.exited(DriveExit {
        code: Some(0),
        stderr: String::new(),
        error: None,
    });
    s_live.runner.when_ended(&run.id).unwrap().await;

    // Fence refusal sets ctx.away and ctx.away_why
    {
        let mut g = st.lock().unwrap();
        g.fenced = Fenced::False;
        g.reason = Some("the fence is down".into());
    }
    let run2 = s_live
        .start(seed_repo.clone(), "ask", spec("ask"), "go", agent(), |_| {})
        .unwrap();
    let ctx2 = s_live.ctx(1);
    let raw = (ctx2.spawn.as_ref().unwrap())(
        &["sh".into(), "-c".into(), "exit 0".into()],
        &seed,
        &vec![],
    )
    .unwrap();
    let tracked2 = (ctx2.track.as_ref().unwrap())(raw);
    let code = tracked2.exited.await;
    assert_eq!(code, Some(126));
    ctx2.exited(DriveExit {
        code,
        stderr: "the fence is down\n".into(),
        error: None,
    });
    let final2 = s_live.get(&run2.id);
    assert_eq!(final2.away, Some(true));
    assert_eq!(final2.away_why.as_deref(), Some("the fence is down"));

    // Coordinator run uses coord_exec + coord_away, separate from stage_exec
    let s_coord = drivers_setup(RunnerOptions {
        coord_exec: Some(Arc::new(|| None)),
        coord_away: Some(Arc::new(|| "coord runner down".into())),
        ..Default::default()
    });
    let err = s_coord
        .start(
            repo("a"),
            "coordinate",
            spec("ask"),
            "plan",
            agent(),
            |_| {},
        )
        .unwrap_err();
    assert_eq!(err, RunError::StageAway("coord runner down".into()));

    // Stage ground rules vs job ground rules (stage-env.test.ts)
    let mut step = spec("ask");
    step.mode = ActionMode::Job;
    step.task = "Task: research. Finish with one sentence.".into();
    let s_stage = drivers_setup(RunnerOptions {
        stage: Some(Arc::new(|r| r.path.starts_with("/root/_incubator/"))),
        ..Default::default()
    });
    let mut r_seed = repo("_incubator/a");
    r_seed.name = "a".into();
    r_seed.path = "/root/_incubator/a".into();
    let mut r_plain = repo("b");
    r_plain.path = "/root/b".into();
    s_stage
        .start(r_seed, "ask", step.clone(), "go", agent(), |_| {})
        .unwrap();
    s_stage
        .start(r_plain, "ask", step, "go", agent(), |_| {})
        .unwrap();
    let msg0 = s_stage.driver(0).started.lock().unwrap()[0].clone();
    let msg1 = s_stage.driver(1).started.lock().unwrap()[0].clone();
    assert!(msg0.contains("No one watches this run"));
    assert!(!msg0.contains("AskUserQuestion"));
    assert!(msg1.contains("Ask with AskUserQuestion"));

    let _ = stop.send(true);
}
