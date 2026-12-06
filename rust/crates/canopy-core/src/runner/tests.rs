//! runner.test.ts and its siblings (runner-branch, runner-shared,
//! runner-side, runner-stall, runner-steer), test by test where the case
//! is about what this port does. Stand-in drivers play the harness; the
//! end-to-end cases drive the claude driver against a stand-in `claude`
//! run by bun (`testfake.rs`), as the TypeScript's harness scripts do.
//!
//! Not ported: the stage runner's cases (a tracked seed, a stage job and a
//! coordinator chat through `stageExec`, the stage's refusals) and the
//! cases that spy on `fs.writeSync`.

use super::*;
use crate::actions::action_spec;
use crate::driver::{DriveExit, DriverCaps};
use crate::runlog::{DiskRunLogger, DiskRunLoggerOpts, OnError, WIRE_GZ, read_kept_run};
use crate::runtypes::{PromptInput, RunResult, StepKind};
use crate::testfake::{bun, clean_env};
use serde_json::json;
use std::sync::atomic::AtomicUsize;
use std::sync::{Mutex as StdMutex, OnceLock as StdOnce};
use std::time::{Duration, Instant};

pub(super) fn spec(action: &str) -> ActionSpec {
    action_spec(action).unwrap()
}

fn repo(id: &str, path: &str) -> Repo {
    Repo {
        id: id.into(),
        name: id.into(),
        path: path.into(),
        group: String::new(),
        source: "root".into(),
        ..Default::default()
    }
}

pub(super) fn agent() -> Value {
    crate::agent::default_agent()
}

fn agent_with(k: &str, v: Value) -> Value {
    let mut a = agent();
    a.as_object_mut().unwrap().insert(k.into(), v);
    a
}

fn hooks() -> RunnerHooks {
    RunnerHooks {
        on_change: Arc::new(|_| {}),
        on_gone: Arc::new(|_| {}),
        on_heard: None,
        status: None,
        branch_state: None,
    }
}

fn args(r: &Repo, action: &str, note: &str) -> StartArgs {
    StartArgs::new(r.clone(), action, spec(action), note, agent())
}

fn branch_of(id: &str) -> BranchStart {
    BranchStart {
        branch: Some(RunBranch {
            name: format!("run/{id}"),
            target: "main".into(),
            base: "b0".into(),
            dir: format!("/tmp/w/{id}"),
            state: RunBranchState::Working,
            origin: id.into(),
            work: None,
            group: None,
            open_pr: false,
            held: false,
        }),
        ..Default::default()
    }
}

/// A driver that takes everything and does nothing, keeping the ctx.
#[derive(Default)]
struct Quiet {
    harness: &'static str,
    ctx: StdMutex<Option<Arc<RunCtx>>>,
    messages: StdMutex<Vec<String>>,
    stops: AtomicUsize,
    steers: bool,
}

impl Quiet {
    fn new(harness: &'static str) -> Arc<Quiet> {
        Arc::new(Quiet {
            harness,
            ..Default::default()
        })
    }
    fn ctx(&self) -> Arc<RunCtx> {
        self.ctx.lock().unwrap().clone().expect("started")
    }
}

impl RunDriver for Quiet {
    fn harness(&self) -> &'static str {
        if self.harness.is_empty() {
            "claude"
        } else {
            self.harness
        }
    }
    fn label(&self) -> &'static str {
        "fake"
    }
    fn caps(&self) -> DriverCaps {
        DriverCaps {
            steer: self.steers,
            interrupt: self.steers,
            ..Default::default()
        }
    }
    fn check(&self) -> Option<String> {
        None
    }
    fn start(&self, ctx: Arc<RunCtx>, message: String) {
        *self.ctx.lock().unwrap() = Some(ctx);
        self.messages.lock().unwrap().push(message);
    }
    fn say(&self, text: String) {
        self.messages.lock().unwrap().push(text);
    }
    fn steer(&self, text: &str) -> bool {
        self.messages.lock().unwrap().push(text.into());
        true
    }
    fn interrupt(&self) -> bool {
        true
    }
    fn stop(&self) {
        self.stops.fetch_add(1, Ordering::Relaxed);
    }
}

fn with_driver(d: Arc<dyn RunDriver>) -> RunnerOptions {
    RunnerOptions {
        driver: Some(Arc::new(move |_h: &str| d.clone())),
        ..Default::default()
    }
}

fn quiet_runner() -> Runner {
    Runner::new(
        hooks(),
        RunnerOptions {
            driver: Some(Arc::new(|h: &str| -> Arc<dyn RunDriver> {
                Quiet::new(if h == "codex" { "codex" } else { "claude" })
            })),
            ..Default::default()
        },
    )
}

pub(super) fn result(text: &str) -> RunResult {
    RunResult {
        text: text.into(),
        duration_ms: 1.0,
        turns: 1.0,
        ..Default::default()
    }
}

pub(super) async fn until(pred: impl Fn() -> bool, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !pred() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

// the print-mode command line

fn drive_spec(s: &ActionSpec) -> DriveSpec {
    DriveSpec {
        allowed_tools: s.allowed_tools.clone(),
        max_turns: s.max_turns,
        permission_mode: s.permission_mode.clone(),
        ..Default::default()
    }
}

#[test]
fn the_default_is_the_bypass_mode_ask_goes_through_the_prompt_tool() {
    let ask = drive_spec(&spec("ask"));
    assert!(cli_args(&ask, &agent(), false).contains(&"bypassPermissions".to_string()));
    let args = cli_args(&ask, &agent_with("yolo", json!(false)), false);
    assert_eq!(args[..2], ["-p", "--output-format"]);
    assert!(args.contains(&"--permission-prompt-tool".to_string()));
    let at = args.iter().position(|a| a == "--permission-mode").unwrap();
    assert_eq!(args[at + 1], "default");
    assert!(!args.contains(&"--model".to_string()));
    assert!(!args.contains(&"--dangerously-skip-permissions".to_string()));
}

#[test]
fn the_repos_settings_ride_along_yolo_becomes_the_bypass_mode() {
    let a = json!({"harness": "claude", "model": "opus", "effort": "high", "yolo": true, "extra": "--name x"});
    let args = cli_args(&drive_spec(&spec("chat")), &a, false);
    assert_eq!(
        args[args.len() - 6..],
        ["--model", "opus", "--effort", "high", "--name", "x"]
    );
    assert!(args.contains(&"bypassPermissions".to_string()));
    assert!(!args.contains(&"--dangerously-skip-permissions".to_string()));
    assert!(args.contains(&"--permission-prompt-tool".to_string()));
}

#[tokio::test]
async fn a_run_keeps_the_resolved_settings_snapshot_for_its_accounting_row() {
    let runner = Runner::new(hooks(), with_driver(Quiet::new("codex")));
    let r = repo("api", "/r/api");
    let a = json!({"harness": "codex", "model": "gpt-x", "effort": "high", "provider": "team_1", "yolo": true, "extra": ""});
    let run = runner
        .start(StartArgs::new(r, "chat", spec("chat"), "", a))
        .unwrap();
    assert_eq!(
        serde_json::to_value(run.agent_settings).unwrap(),
        json!({"harness": "codex", "model": "gpt-x", "effort": "high", "provider": "team_1"})
    );
}

#[tokio::test]
async fn a_held_priority_refuses_with_capacityheld_interactive_and_an_unmarked_start_are_never_asked()
 {
    let asked = Arc::new(StdMutex::new(Vec::<String>::new()));
    let a = asked.clone();
    let runner = Runner::new(
        hooks(),
        RunnerOptions {
            driver: Some(Arc::new(|_h: &str| -> Arc<dyn RunDriver> {
                Quiet::new("claude")
            })),
            may: Some(Arc::new(move |h: &str, p: &str| {
                a.lock().unwrap().push(format!("{h} {p}"));
                if p == "low" {
                    Decision::Hold {
                        why: "waiting for capacity: the 5-hour window is spent (resets 15:00)"
                            .into(),
                        until: Some(42.0),
                    }
                } else {
                    Decision::Go
                }
            })),
            ..Default::default()
        },
    );
    let start = |id: &str, p: Option<&str>| {
        let mut x = args(&repo(id, &format!("/r/{id}")), "ask", "go");
        x.extras.priority = p.map(String::from);
        runner.start(x)
    };
    assert_eq!(
        start("a", Some("low")).unwrap_err(),
        RunError::CapacityHeld {
            message: "waiting for capacity: the 5-hour window is spent (resets 15:00)".into(),
            until: Some(42.0)
        }
    );
    assert!(runner.list().is_empty());
    assert_eq!(
        start("b", Some("normal")).unwrap().priority.as_deref(),
        Some("normal")
    );
    start("c", Some("interactive")).unwrap();
    start("d", None).unwrap();
    assert_eq!(*asked.lock().unwrap(), vec!["claude low", "claude normal"]);
}

#[tokio::test]
async fn runner_note_adds_a_timeline_remark_only_to_a_live_known_run() {
    let changes = Arc::new(AtomicUsize::new(0));
    let c = changes.clone();
    let runner = Runner::new(
        RunnerHooks {
            on_change: Arc::new(move |_| {
                c.fetch_add(1, Ordering::Relaxed);
            }),
            ..hooks()
        },
        with_driver(Quiet::new("codex")),
    );
    let run = runner
        .start(args(&repo("api", "/r/api"), "chat", ""))
        .unwrap();
    let before = changes.load(Ordering::Relaxed);
    runner.note(&run.id, "also editing x.ts");
    let now = runner.get(&run.id).unwrap();
    let last = now.steps.last().unwrap();
    assert_eq!(
        (last.kind, last.text.as_deref()),
        (StepKind::Note, Some("also editing x.ts"))
    );
    assert_eq!(changes.load(Ordering::Relaxed), before + 1);
    let known = now.steps.len();
    runner.note("missing", "not recorded");
    runner.ctx(&run.id).unwrap().lock().run.status = RunStatus::Limited;
    runner.note(&run.id, "not recorded either");
    assert_eq!(runner.get(&run.id).unwrap().steps.len(), known);
}

/// A runner whose claude is a stand-in script run by bun.
fn script_runner(dir: &std::path::Path, script: &str) -> Runner {
    let file = dir.join("fake.js");
    std::fs::write(&file, script).unwrap();
    let command = vec![bun(), file.to_string_lossy().into_owned()];
    Runner::new(
        hooks(),
        RunnerOptions {
            driver: Some(Arc::new(move |_h: &str| -> Arc<dyn RunDriver> {
                Arc::new(ClaudeDriver::new(ClaudeOptions {
                    command: Some(command.clone()),
                    base_env: Some(clean_env()),
                    ..Default::default()
                }))
            })),
            ..Default::default()
        },
    )
}

const FAKE_CLAUDE: &str = r#"
const out = (o) => process.stdout.write(JSON.stringify(o) + "\n");
const dec = new TextDecoder();
let buf = "";
const answered = new Set();
let asked = false;
const ask = (id, path) => out({ type: "control_request", request_id: id, request: { subtype: "can_use_tool", tool_name: "Read", input: { file_path: path }, tool_use_id: "tu-" + id } });
setTimeout(() => process.exit(3), 8000);
for await (const chunk of Bun.stdin.stream()) {
  buf += dec.decode(chunk, { stream: true });
  let i;
  while ((i = buf.indexOf("\n")) >= 0) {
    const line = buf.slice(0, i);
    buf = buf.slice(i + 1);
    const m = JSON.parse(line);
    if (!asked && m.type === "user") {
      asked = true;
      ask("req-A", "/nowhere/a");
      ask("req-B", "/nowhere/b");
    } else if (m.type === "control_response") {
      answered.add(m.response.request_id);
      if (answered.size === 2) out({ type: "result", subtype: "success", is_error: false, result: "both answered", num_turns: 1, total_cost_usd: 0, duration_ms: 1 });
    }
  }
}
process.exit(0);
"#;

#[tokio::test]
async fn shows_each_prompt_under_its_own_id_and_answers_both_requests() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("repo")).unwrap();
    let runner = script_runner(dir.path(), FAKE_CLAUDE);
    let r = repo("fx", &dir.path().join("repo").to_string_lossy());
    let mut a = args(&r, "ask", "read two files");
    a.agent = agent_with("yolo", json!(false));
    let run = runner.start(a).unwrap();
    let mut ids: Vec<String> = vec![];
    for _ in 0..2 {
        let deadline = Instant::now() + Duration::from_secs(5);
        let id = loop {
            let r = runner.get(&run.id).unwrap();
            if let Some(p) = r.prompt.filter(|p| !ids.contains(&p.id)) {
                break Some(p.id);
            }
            if Instant::now() > deadline {
                break None;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let Some(id) = id else { break };
        ids.push(id.clone());
        runner.answer(&run.id, &id, RunAnswer::allow()).unwrap();
    }
    until(|| runner.get(&run.id).unwrap().status.terminal(), "the end").await;
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    assert_eq!(runner.get(&run.id).unwrap().status, RunStatus::Done);
}

const LINGERING_CHAT: &str = r#"
const out = (o) => process.stdout.write(JSON.stringify(o) + "\n");
const dec = new TextDecoder();
let buf = "";
setTimeout(() => process.exit(3), 8000);
for await (const chunk of Bun.stdin.stream()) {
  buf += dec.decode(chunk, { stream: true });
  let i;
  while ((i = buf.indexOf("\n")) >= 0) {
    const m = JSON.parse(buf.slice(0, i));
    buf = buf.slice(i + 1);
    if (m.type === "user") out({ type: "result", subtype: "success", is_error: false, result: "ok", num_turns: 1, total_cost_usd: 0, duration_ms: 1, session_id: "s-linger" });
  }
}
await Bun.sleep(1500);
process.exit(0);
"#;

#[tokio::test]
async fn frees_its_repo_at_once_while_its_process_still_runs_its_exit_hooks() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("repo")).unwrap();
    let runner = script_runner(dir.path(), LINGERING_CHAT);
    let r = repo("fx", &dir.path().join("repo").to_string_lossy());
    let first = runner.start(args(&r, "chat", "")).unwrap();
    runner.say(&first.id, "hi", false).unwrap();
    until(
        || {
            let r = runner.get(&first.id).unwrap();
            r.status == RunStatus::Idle && !r.steps.is_empty() && r.result.is_some()
        },
        "the reply",
    )
    .await;
    runner.stop(&first.id, None).unwrap();
    let lingering = runner.get(&first.id).unwrap().status;
    let holder = runner.active_for(&r.id).map(|r| r.id);
    let second = runner.start(args(&r, "chat", ""));
    until(
        || runner.get(&first.id).unwrap().status != RunStatus::Idle,
        "the end",
    )
    .await;
    assert_eq!(lingering, RunStatus::Idle);
    assert_eq!(holder, None);
    assert!(second.is_ok());
    assert_eq!(runner.get(&first.id).unwrap().status, RunStatus::Done);
}

#[tokio::test]
async fn stopandwait_stops_a_terminal_members_lingering_process_and_awaits_its_actual_exit() {
    let settlements = Arc::new(AtomicUsize::new(0));
    let s = settlements.clone();
    let driver = Quiet::new("claude");
    let runner = Runner::new(
        RunnerHooks {
            branch_state: Some(Arc::new(
                move |_r: Run| -> BoxFut<Result<RunBranchState, String>> {
                    s.fetch_add(1, Ordering::Relaxed);
                    Box::pin(async { Ok(RunBranchState::Ready) })
                },
            )),
            ..hooks()
        },
        with_driver(driver.clone()),
    );
    let r = repo("app", "/scratch/app");
    let mut a = args(&r, "ask", "work");
    let mut b = branch_of("member");
    b.branch.as_mut().unwrap().dir = "/scratch/member".into();
    a.branch = Some(b);
    let run = runner.start(a).unwrap();
    let ctx = driver.ctx();
    ctx.result(result("done"), None);
    assert_eq!(ctx.status(), RunStatus::Done);
    let returned = Arc::new(AtomicUsize::new(0));
    let (rn, ret, id) = (runner.clone(), returned.clone(), run.id.clone());
    let stopping = tokio::spawn(async move {
        rn.stop_and_wait(&id).await;
        ret.store(1, Ordering::Relaxed);
    });
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(driver.stops.load(Ordering::Relaxed), 1);
    assert_eq!(returned.load(Ordering::Relaxed), 0);
    let before = settlements.load(Ordering::Relaxed);
    ctx.exited(DriveExit::default());
    stopping.await.unwrap();
    assert_eq!(returned.load(Ordering::Relaxed), 1);
    assert!(settlements.load(Ordering::Relaxed) > before);
}

// the run log (FR-043)

/// `WireDriver`: writes a wire of its own and ends as told.
struct WireDriver {
    harness: &'static str,
    auto: bool,
    ctx: StdMutex<Option<Arc<RunCtx>>>,
    stops: AtomicUsize,
    /// a stop only counts, and the exit waits for the test
    slow_stop: bool,
    starts: Arc<AtomicUsize>,
}

impl WireDriver {
    fn new(auto: bool) -> Arc<WireDriver> {
        Arc::new(WireDriver {
            harness: "claude",
            auto,
            ctx: StdMutex::new(None),
            stops: AtomicUsize::new(0),
            slow_stop: false,
            starts: Arc::new(AtomicUsize::new(0)),
        })
    }
    fn slow() -> Arc<WireDriver> {
        Arc::new(WireDriver {
            harness: "claude",
            auto: false,
            ctx: StdMutex::new(None),
            stops: AtomicUsize::new(0),
            slow_stop: true,
            starts: Arc::new(AtomicUsize::new(0)),
        })
    }
    fn c(&self) -> Option<Arc<RunCtx>> {
        self.ctx.lock().unwrap().clone()
    }
    fn turn(&self, problem: Option<&str>) {
        if let Some(c) = self.c() {
            c.wire(
                WireDir::Out,
                &json!({"type": "result", "text": "ok"}).to_string(),
            );
            c.result(result("ok"), problem.map(String::from));
        }
    }
    fn exit(&self) {
        if let Some(c) = self.c() {
            c.wire(WireDir::Out, r#"{"type":"final","text":"after result"}"#);
            c.exited(DriveExit {
                code: Some(0),
                ..Default::default()
            });
        }
    }
}

impl RunDriver for WireDriver {
    fn harness(&self) -> &'static str {
        self.harness
    }
    fn label(&self) -> &'static str {
        "Inert driver"
    }
    fn caps(&self) -> DriverCaps {
        DriverCaps::default()
    }
    fn check(&self) -> Option<String> {
        None
    }
    fn start(&self, ctx: Arc<RunCtx>, message: String) {
        self.starts.fetch_add(1, Ordering::Relaxed);
        *self.ctx.lock().unwrap() = Some(ctx.clone());
        let env: serde_json::Map<String, Value> = ctx
            .env
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        ctx.wire(
            WireDir::In,
            &json!({"type": "user", "text": message, "env": env}).to_string(),
        );
        ctx.wire(
            WireDir::Out,
            r#"{"type":"system","subtype":"init","session_id":"session-1"}"#,
        );
        ctx.session("session-1");
        if self.auto {
            self.turn(None);
            if !ctx.chat() {
                self.exit();
            }
        }
    }
    fn say(&self, text: String) {
        if let Some(c) = self.c() {
            c.wire(
                WireDir::In,
                &json!({"type": "user", "text": text}).to_string(),
            );
        }
        self.turn(None);
    }
    fn stop(&self) {
        self.stops.fetch_add(1, Ordering::Relaxed);
        if !self.slow_stop {
            self.exit();
        }
    }
}

struct Disk {
    root: tempfile::TempDir,
    dir: String,
    log: Arc<dyn RunLogger>,
}

fn disk() -> Disk {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("runs").to_string_lossy().into_owned();
    let log = DiskRunLogger::new(DiskRunLoggerOpts {
        dir: Some(dir.clone()),
        env: Some(Arc::new(Vec::new)),
        applied_file: Some(
            root.path()
                .join("absent-applied")
                .to_string_lossy()
                .into_owned(),
        ),
        ..Default::default()
    });
    Disk {
        root,
        dir,
        log: Arc::new(log),
    }
}

async fn lines(dir: &str, id: &str) -> Vec<Value> {
    let file = format!("{dir}/{id}/{WIRE_GZ}");
    until(|| std::path::Path::new(&file).exists(), "the gzip").await;
    let bytes = std::fs::read(&file).unwrap();
    let mut text = String::new();
    use std::io::Read;
    flate2::read::GzDecoder::new(&bytes[..])
        .read_to_string(&mut text)
        .unwrap();
    text.trim()
        .split('\n')
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn log_repo() -> Repo {
    repo("replay-repo", "/owned/replay-repo")
}

fn logged(driver: Arc<dyn RunDriver>, log: &Arc<dyn RunLogger>) -> RunnerOptions {
    RunnerOptions {
        log: Some(log.clone()),
        ..with_driver(driver)
    }
}

#[tokio::test]
async fn a_job_records_argv_both_wires_and_redacted_run_env_then_keeps_its_final_snapshot() {
    let d = disk();
    let runner = Runner::new(
        hooks(),
        RunnerOptions {
            backend: Some("fixture-backend".into()),
            ..logged(WireDriver::new(true), &d.log)
        },
    );
    let mut a = args(&log_repo(), "ask", "inspect");
    a.extras.env = Some(vec![("CANOPY_REPLAY".into(), "synthetic-extra".into())]);
    let run = runner.start(a).unwrap();
    let wire = lines(&d.dir, &run.id).await;
    assert_eq!(wire[0]["canopy"], "start");
    assert_eq!(wire[0]["run"], run.id.as_str());
    assert_eq!(wire[0]["repo"], "replay-repo");
    assert_eq!(wire[0]["harness"], "claude");
    let argv: Vec<&str> = wire[0]["argv"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(argv.contains(&"claude") && argv.contains(&"-p"));
    let incoming = wire[1]["line"].as_str().unwrap();
    assert!(incoming.contains(r#""CANOPY_BACKEND":"<redacted:CANOPY_BACKEND>""#));
    assert!(incoming.contains(r#""CANOPY_REPLAY":"<redacted:CANOPY_REPLAY>""#));
    assert_eq!(wire[2]["session_id"], "session-1");
    let n = wire.len();
    assert_eq!(
        wire[n - 2],
        json!({"type": "final", "text": "after result"})
    );
    assert_eq!(
        (
            wire[n - 1]["canopy"].as_str(),
            wire[n - 1]["status"].as_str()
        ),
        (Some("end"), Some("done"))
    );
    let kept = read_kept_run(&d.dir, &run.id).unwrap();
    assert_eq!(
        (kept.status, kept.session.as_deref()),
        (RunStatus::Done, Some("session-1"))
    );
    assert_eq!(kept.result.unwrap().text, "ok");
    assert!(!runner.get(&run.id).unwrap().steps.iter().any(|s| {
        s.text
            .as_deref()
            .is_some_and(|t| t.starts_with("transcript stopped:"))
    }));
}

#[tokio::test]
async fn a_terminal_result_keeps_collecting_protocol_until_actual_exit_and_preserves_final_branch_attribution()
 {
    let d = disk();
    let driver = WireDriver::new(false);
    let reads = Arc::new(AtomicUsize::new(0));
    let after_exit = Arc::new(AtomicUsize::new(0));
    let changes = Arc::new(StdMutex::new(Vec::<Run>::new()));
    let (rd, ae, ch) = (reads.clone(), after_exit.clone(), changes.clone());
    let runner = Runner::new(
        RunnerHooks {
            on_change: Arc::new(move |r: &Run| ch.lock().unwrap().push(r.clone())),
            branch_state: Some(Arc::new(
                move |_r: Run| -> BoxFut<Result<RunBranchState, String>> {
                    rd.fetch_add(1, Ordering::Relaxed);
                    let ready = ae.load(Ordering::Relaxed) > 0;
                    Box::pin(async move {
                        Ok(if ready {
                            RunBranchState::Ready
                        } else {
                            RunBranchState::Working
                        })
                    })
                },
            )),
            ..hooks()
        },
        logged(driver.clone(), &d.log),
    );
    let mut a = args(&log_repo(), "ask", "inspect");
    let mut b = branch_of("origin");
    {
        let rb = b.branch.as_mut().unwrap();
        rb.name = "run/replay".into();
        rb.dir = "/owned/work".into();
        rb.group = Some("batch-route".into());
    }
    b.resume = Some("resume-fixture".into());
    a.branch = Some(b);
    a.extras.priority = Some("low".into());
    let run = runner.start(a).unwrap();
    {
        let first = &changes.lock().unwrap()[0];
        assert_eq!(
            (first.group.as_deref(), first.priority.as_deref()),
            (Some("batch-route"), Some("low"))
        );
        assert_eq!(
            first.branch.as_ref().unwrap().group.as_deref(),
            Some("batch-route")
        );
    }
    driver.turn(None);
    assert_eq!(runner.get(&run.id).unwrap().status, RunStatus::Done);
    tokio::time::sleep(Duration::from_millis(15)).await;
    assert!(!std::path::Path::new(&format!("{}/{}/{WIRE_GZ}", d.dir, run.id)).exists());
    assert_eq!(reads.load(Ordering::Relaxed), 0);
    after_exit.store(1, Ordering::Relaxed);
    driver.exit();
    let wire = lines(&d.dir, &run.id).await;
    let argv: Vec<&str> = wire[0]["argv"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let at = argv.iter().position(|a| *a == "--resume").unwrap();
    assert_eq!(argv[at + 1], "resume-fixture");
    let n = wire.len();
    assert_eq!(wire[n - 2]["type"], "final");
    assert_eq!(wire[n - 1]["canopy"], "end");
    let kept = read_kept_run(&d.dir, &run.id).unwrap();
    assert_eq!(
        (kept.group.as_deref(), kept.priority.as_deref()),
        (Some("batch-route"), Some("low"))
    );
    let kb = kept.branch.unwrap();
    assert_eq!(
        (kb.group.as_deref(), kb.state),
        (Some("batch-route"), RunBranchState::Ready)
    );
    assert_eq!(kept.outcome, Some(Outcome::Changed));
    assert_eq!(reads.load(Ordering::Relaxed), 1);
    driver.exit();
    let ends = lines(&d.dir, &run.id)
        .await
        .into_iter()
        .filter(|l| l["canopy"] == "end")
        .count();
    assert_eq!(ends, 1);
}

#[tokio::test]
async fn stopandwait_waits_for_a_terminal_drivers_actual_exit_without_cycling_through_log_settlement()
 {
    let d = disk();
    let driver = WireDriver::slow();
    let runner = Runner::new(hooks(), logged(driver.clone(), &d.log));
    let run = runner.start(args(&log_repo(), "ask", "inspect")).unwrap();
    driver.turn(None);
    let returned = Arc::new(AtomicUsize::new(0));
    let (rn, ret, id) = (runner.clone(), returned.clone(), run.id.clone());
    let stopping = tokio::spawn(async move {
        rn.stop_and_wait(&id).await;
        ret.store(1, Ordering::Relaxed);
    });
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(driver.stops.load(Ordering::Relaxed), 1);
    assert_eq!(returned.load(Ordering::Relaxed), 0);
    driver.exit();
    stopping.await.unwrap();
    assert_eq!(returned.load(Ordering::Relaxed), 1);
    let last = lines(&d.dir, &run.id).await.pop().unwrap();
    assert_eq!(
        (last["canopy"].as_str(), last["status"].as_str()),
        (Some("end"), Some("done"))
    );
}

#[tokio::test]
async fn a_chat_keeps_its_single_wire_through_turns_and_closes_at_its_end() {
    let d = disk();
    let driver = WireDriver::new(true);
    let runner = Runner::new(hooks(), logged(driver.clone(), &d.log));
    let run = runner.start(args(&log_repo(), "chat", "hello")).unwrap();
    runner.say(&run.id, "more", false).unwrap();
    assert_eq!(runner.get(&run.id).unwrap().status, RunStatus::Idle);
    assert!(!std::path::Path::new(&format!("{}/{}/{WIRE_GZ}", d.dir, run.id)).exists());
    runner.stop(&run.id, None).unwrap();
    let wire = lines(&d.dir, &run.id).await;
    assert_eq!(wire.iter().filter(|l| l["canopy"] == "start").count(), 1);
    assert_eq!(wire.iter().filter(|l| l["canopy"] == "in").count(), 2);
    assert_eq!(wire.last().unwrap()["status"], "done");
}

#[tokio::test]
async fn an_empty_chat_and_a_failed_branch_prepare_settle_without_starting_a_process() {
    let d = disk();
    let driver = WireDriver::new(true);
    let runner = Runner::new(hooks(), logged(driver.clone(), &d.log));
    let chat = runner.start(args(&log_repo(), "chat", "")).unwrap();
    runner.stop(&chat.id, Some("by the sweep")).unwrap();
    assert_eq!(
        lines(&d.dir, &chat.id).await.last().unwrap()["status"],
        "done"
    );
    let steps: Vec<(StepKind, Option<String>)> = runner
        .get(&chat.id)
        .unwrap()
        .steps
        .into_iter()
        .map(|s| (s.kind, s.text))
        .collect();
    assert_eq!(
        steps,
        vec![(StepKind::Note, Some("ended by the sweep".into()))]
    );
    let mut a = args(&log_repo(), "ask", "inspect");
    let mut b = branch_of("setup");
    b.prepare = Some(Box::new(|_say| {
        Box::pin(async { Err("fixture setup error".to_string()) })
    }));
    a.branch = Some(b);
    let failed = runner.start(a).unwrap();
    assert_eq!(
        lines(&d.dir, &failed.id).await.last().unwrap()["status"],
        "failed"
    );
    assert_eq!(driver.starts.load(Ordering::Relaxed), 0);
}

async fn deferred_preparation(logging: bool) {
    let d = disk();
    let driver = WireDriver::new(true);
    let prepared = Arc::new(AtomicUsize::new(0));
    let reads = Arc::new(StdMutex::new(Vec::<bool>::new()));
    let (p, rd) = (prepared.clone(), reads.clone());
    let opts = if logging {
        logged(driver.clone(), &d.log)
    } else {
        with_driver(driver.clone())
    };
    let runner = Runner::new(
        RunnerHooks {
            branch_state: Some(Arc::new(
                move |_r: Run| -> BoxFut<Result<RunBranchState, String>> {
                    let ready = p.load(Ordering::Relaxed) > 0;
                    rd.lock().unwrap().push(ready);
                    Box::pin(async move {
                        Ok(if ready {
                            RunBranchState::Ready
                        } else {
                            RunBranchState::Nothing
                        })
                    })
                },
            )),
            ..hooks()
        },
        opts,
    );
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let mut a = args(&log_repo(), "ask", "inspect");
    let mut b = branch_of("deferred");
    let p2 = prepared.clone();
    b.prepare = Some(Box::new(move |say| {
        Box::pin(async move {
            let _ = rx.await;
            say("late preparation note");
            p2.store(1, Ordering::Relaxed);
            Ok(())
        })
    }));
    a.branch = Some(b);
    let run = runner.start(a).unwrap();
    let returned = Arc::new(AtomicUsize::new(0));
    let (rn, ret, id) = (runner.clone(), returned.clone(), run.id.clone());
    let stopping = tokio::spawn(async move {
        rn.stop_and_wait(&id).await;
        ret.store(1, Ordering::Relaxed);
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(runner.get(&run.id).unwrap().status, RunStatus::Stopped);
    assert_eq!(returned.load(Ordering::Relaxed), 0);
    if logging {
        assert!(read_kept_run(&d.dir, &run.id).is_none());
        assert!(reads.lock().unwrap().is_empty());
    } else {
        assert_eq!(*reads.lock().unwrap(), vec![false]);
        assert_eq!(
            runner.get(&run.id).unwrap().branch.unwrap().state,
            RunBranchState::Nothing
        );
    }
    let _ = tx.send(());
    stopping.await.unwrap();
    assert_eq!(returned.load(Ordering::Relaxed), 1);
    assert!(driver.c().is_none());
    let now = runner.get(&run.id).unwrap();
    assert_eq!(now.status, RunStatus::Stopped);
    assert_eq!(now.branch.unwrap().state, RunBranchState::Ready);
    assert_eq!(now.outcome, Some(Outcome::Changed));
    if logging {
        until(
            || {
                read_kept_run(&d.dir, &run.id)
                    .is_some_and(|k| k.branch.is_some_and(|b| b.state == RunBranchState::Ready))
            },
            "the kept record",
        )
        .await;
        let kept = read_kept_run(&d.dir, &run.id).unwrap();
        assert_eq!(kept.status, RunStatus::Stopped);
        assert_eq!(kept.outcome, Some(Outcome::Changed));
        assert!(
            kept.steps
                .iter()
                .any(|s| s.text.as_deref() == Some("late preparation note"))
        );
        assert_eq!(
            lines(&d.dir, &run.id).await.last().unwrap()["status"],
            "stopped"
        );
    }
}

#[tokio::test]
async fn stopping_deferred_preparation_waits_for_its_final_state_and_notes_when_logging_is_true() {
    deferred_preparation(true).await;
}

#[tokio::test]
async fn stopping_deferred_preparation_waits_for_its_final_state_and_notes_when_logging_is_false() {
    deferred_preparation(false).await;
}

#[tokio::test]
async fn a_limited_job_keeps_its_limited_status_after_driver_exit() {
    let d = disk();
    let driver = WireDriver::new(false);
    let runner = Runner::new(hooks(), logged(driver.clone(), &d.log));
    let run = runner.start(args(&log_repo(), "ask", "inspect")).unwrap();
    driver.turn(Some("usage limit reached"));
    driver.exit();
    assert_eq!(
        lines(&d.dir, &run.id).await.last().unwrap()["status"],
        "limited"
    );
    let kept = read_kept_run(&d.dir, &run.id).unwrap();
    assert_eq!(kept.status, RunStatus::Limited);
    assert_eq!(kept.limited.unwrap().text, "usage limit reached");
}

fn transcript_notes(run: &Run) -> usize {
    run.steps
        .iter()
        .filter(|s| {
            s.text
                .as_deref()
                .is_some_and(|t| t.starts_with("transcript stopped:"))
        })
        .count()
}

#[tokio::test]
async fn a_real_disk_open_failure_records_one_note_and_never_blocks_startup() {
    let d = disk();
    let bad = d.root.path().join("file");
    std::fs::write(&bad, "occupied").unwrap();
    let log: Arc<dyn RunLogger> = Arc::new(DiskRunLogger::new(DiskRunLoggerOpts {
        dir: Some(bad.to_string_lossy().into_owned()),
        env: Some(Arc::new(Vec::new)),
        applied_file: Some(d.root.path().join("absent").to_string_lossy().into_owned()),
        ..Default::default()
    }));
    let runner = Runner::new(hooks(), logged(WireDriver::new(true), &log));
    let run = runner.start(args(&log_repo(), "ask", "inspect")).unwrap();
    runner.stop_and_wait(&run.id).await;
    let now = runner.get(&run.id).unwrap();
    assert_eq!(now.status, RunStatus::Done);
    assert_eq!(transcript_notes(&now), 1);
}

struct Failing(bool);

impl RunLogger for Failing {
    fn open(
        &self,
        _run: &Run,
        _argv: &[String],
        _env: &[(String, String)],
        on_error: OnError,
    ) -> Option<Arc<RunLog>> {
        if self.0 {
            on_error("synthetic open error".into());
        } else {
            on_error("synthetic callback error".into());
            on_error("second error".into());
        }
        None
    }
}

#[tokio::test]
async fn a_throwing_logger_and_repeated_synchronous_error_callbacks_produce_one_note_each() {
    for which in [true, false] {
        let log: Arc<dyn RunLogger> = Arc::new(Failing(which));
        let runner = Runner::new(hooks(), logged(WireDriver::new(true), &log));
        let run = runner.start(args(&log_repo(), "ask", "inspect")).unwrap();
        runner.stop_and_wait(&run.id).await;
        let now = runner.get(&run.id).unwrap();
        assert_eq!(now.status, RunStatus::Done);
        assert_eq!(transcript_notes(&now), 1);
    }
}

#[tokio::test]
async fn a_branch_startup_hint_stays_first_when_its_logger_fails_synchronously() {
    struct OpenFails;
    impl RunLogger for OpenFails {
        fn open(
            &self,
            _: &Run,
            _: &[String],
            _: &[(String, String)],
            on_error: OnError,
        ) -> Option<Arc<RunLog>> {
            on_error("synthetic open failure".into());
            None
        }
    }
    let log: Arc<dyn RunLogger> = Arc::new(OpenFails);
    let runner = Runner::new(hooks(), logged(WireDriver::new(true), &log));
    let mut a = args(&log_repo(), "ask", "inspect");
    let mut b = branch_of("warm-origin");
    b.start_note = Some("started in a warm worktree".into());
    {
        let rb = b.branch.as_mut().unwrap();
        rb.name = "run/warm".into();
        rb.dir = "/tmp/warm-fixture".into();
    }
    a.branch = Some(b);
    let run = runner.start(a).unwrap();
    runner.stop_and_wait(&run.id).await;
    let now = runner.get(&run.id).unwrap();
    let notes: Vec<String> = now
        .steps
        .iter()
        .filter(|s| s.kind == StepKind::Note)
        .filter_map(|s| s.text.clone())
        .take(3)
        .collect();
    assert_eq!(
        notes,
        vec![
            "started in a warm worktree",
            "transcript stopped: synthetic open failure",
            "on branch run/warm in /tmp/warm-fixture"
        ]
    );
    assert_eq!(transcript_notes(&now), 1);
    assert_eq!(now.status, RunStatus::Done);
}

async fn shutdown_drains(how: &str) {
    let d = disk();
    let driver = WireDriver::slow();
    let first = Arc::new(StdOnce::<()>::new());
    let (dv, f) = (driver.clone(), first.clone());
    let runner = Runner::new(
        hooks(),
        RunnerOptions {
            log: Some(d.log.clone()),
            driver: Some(Arc::new(move |_h: &str| -> Arc<dyn RunDriver> {
                if f.set(()).is_ok() {
                    dv.clone()
                } else {
                    WireDriver::new(true)
                }
            })),
            ..Default::default()
        },
    );
    let run = runner.start(args(&log_repo(), "ask", "inspect")).unwrap();
    driver.turn(None);
    if how == "dismissed" {
        runner.dismiss(&run.id).unwrap();
    } else {
        for _ in 0..62 {
            runner
                .start(args(&log_repo(), "ask", "another finished run"))
                .unwrap();
        }
    }
    assert!(runner.get(&run.id).is_none());
    let returned = Arc::new(AtomicUsize::new(0));
    let (rn, ret) = (runner.clone(), returned.clone());
    let drain = tokio::spawn(async move {
        rn.stop_logged_and_wait().await;
        ret.store(1, Ordering::Relaxed);
    });
    until(|| driver.stops.load(Ordering::Relaxed) > 0, "the stop").await;
    assert_eq!(returned.load(Ordering::Relaxed), 0);
    assert!(!std::path::Path::new(&format!("{}/{}/{WIRE_GZ}", d.dir, run.id)).exists());
    driver.exit();
    drain.await.unwrap();
    let kept = read_kept_run(&d.dir, &run.id).unwrap();
    assert_eq!(kept.status, RunStatus::Done);
    let wire = lines(&d.dir, &run.id).await;
    let n = wire.len();
    assert_eq!(wire[n - 2]["type"], "final");
    assert_eq!(wire[n - 1]["canopy"], "end");
    runner.stop_logged_and_wait().await;
    assert_eq!(driver.stops.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn shutdown_stops_every_logged_driver_before_waiting_for_the_first_exit() {
    let d = disk();
    let first = WireDriver::slow();
    let second = WireDriver::slow();
    let drivers = StdMutex::new(vec![second.clone(), first.clone()]);
    let runner = Runner::new(
        hooks(),
        RunnerOptions {
            log: Some(d.log.clone()),
            driver: Some(Arc::new(move |_| drivers.lock().unwrap().pop().unwrap())),
            ..Default::default()
        },
    );
    for driver in [&first, &second] {
        runner.start(args(&log_repo(), "ask", "inspect")).unwrap();
        driver.turn(None);
    }
    let owner = runner.clone();
    let drain = tokio::spawn(async move { owner.stop_logged_and_wait().await });
    until(
        || first.stops.load(Ordering::Relaxed) > 0 && second.stops.load(Ordering::Relaxed) > 0,
        "both stop requests",
    )
    .await;
    first.exit();
    second.exit();
    drain.await.unwrap();
}

#[tokio::test]
async fn shutdown_drains_a_dismissed_transcript_through_actual_exit() {
    shutdown_drains("dismissed").await;
}

#[tokio::test]
async fn shutdown_drains_a_trimmed_transcript_through_actual_exit() {
    shutdown_drains("trimmed").await;
}

#[tokio::test]
async fn pending_transcript_retention_holds_both_id_and_branch_origin_until_storage_finishes() {
    let d = disk();
    let driver = WireDriver::new(false);
    let runner = Runner::new(
        RunnerHooks {
            branch_state: Some(Arc::new(
                |_r: Run| -> BoxFut<Result<RunBranchState, String>> {
                    Box::pin(async { Ok(RunBranchState::Nothing) })
                },
            )),
            ..hooks()
        },
        logged(driver.clone(), &d.log),
    );
    let mut a = args(&log_repo(), "ask", "inspect");
    let mut b = branch_of("branch-origin");
    b.branch.as_mut().unwrap().dir = "/owned/replay-repo".into();
    a.branch = Some(b);
    let run = runner.start(a).unwrap();
    driver.turn(None);
    runner.dismiss(&run.id).unwrap();
    let want: std::collections::HashSet<String> = [run.id.clone(), "branch-origin".into()]
        .into_iter()
        .collect();
    assert_eq!(runner.pending_log_holds(), want);
    driver.exit();
    assert_eq!(runner.pending_log_holds(), want);
    runner.stop_logged_and_wait().await;
    let kept = read_kept_run(&d.dir, &run.id).unwrap();
    assert_eq!(kept.branch.unwrap().origin, "branch-origin");
    assert!(runner.pending_log_holds().is_empty());
}

#[tokio::test]
async fn pending_transcript_ownership_clears_after_soft_storage_failure() {
    let d = disk();
    let driver = WireDriver::new(false);
    let runner = Runner::new(hooks(), logged(driver.clone(), &d.log));
    let run = runner.start(args(&log_repo(), "ask", "inspect")).unwrap();
    let ctx = runner.ctx(&run.id).unwrap();
    driver.turn(None);
    runner.dismiss(&run.id).unwrap();
    std::fs::remove_dir_all(format!("{}/{}", d.dir, run.id)).unwrap();
    runner.stop_logged_and_wait().await;
    let now = ctx.run();
    assert_eq!(now.status, RunStatus::Done);
    assert_eq!(transcript_notes(&now), 1);
    runner.stop_logged_and_wait().await;
    assert_eq!(driver.stops.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn without_a_logger_wire_recording_has_no_timeline_side_effects() {
    let runner = Runner::new(hooks(), with_driver(WireDriver::new(true)));
    let run = runner.start(args(&log_repo(), "ask", "inspect")).unwrap();
    runner.stop_and_wait(&run.id).await;
    let now = runner.get(&run.id).unwrap();
    assert_eq!(now.status, RunStatus::Done);
    assert!(now.steps.is_empty());
}

#[test]
fn fr_043_startargv_follows_each_harness_and_stage_settings() {
    let s = DriveSpec {
        max_turns: 5,
        resume: Some("fixture-session".into()),
        ..Default::default()
    };
    let argv = start_argv("claude", &s, &agent(), false);
    for want in ["claude", "-p", "--resume", "fixture-session"] {
        assert!(argv.contains(&want.to_string()));
    }
    let staged = start_argv(
        "claude",
        &drive_spec(&spec("ask")),
        &agent_with("yolo", json!(false)),
        true,
    );
    let at = staged
        .iter()
        .position(|a| a == "--setting-sources")
        .unwrap();
    assert_eq!(staged[at + 1], "user");
    assert_eq!(
        start_argv(
            "codex",
            &drive_spec(&spec("ask")),
            &json!({"harness": "codex", "model": "default", "effort": "default", "yolo": true, "extra": "--enable fixture"}),
            false
        ),
        [
            "codex",
            "app-server",
            "--listen",
            "stdio://",
            "--enable",
            "fixture"
        ]
    );
}

#[test]
fn fr_038_codexs_argv_names_the_runs_file_and_no_token() {
    let s = DriveSpec {
        mcp_server: Some(McpLaunch {
            command: "/opt/bun".into(),
            args: vec!["mcp".into(), "--run-config".into(), "/c/a.mcp.json".into()],
        }),
        ..drive_spec(&spec("ask"))
    };
    let argv = start_argv("codex", &s, &agent_with("harness", json!("codex")), false);
    assert!(argv.contains(
        &"mcp_servers.canopy.args=[\"mcp\", \"--run-config\", \"/c/a.mcp.json\"]".to_string()
    ));
    assert!(!argv.join(" ").contains("CANOPY_TOKEN"));
}

#[tokio::test]
async fn a_codex_run_logs_the_app_server_argv_built_from_resolved_extras() {
    let d = disk();
    let runner = Runner::new(hooks(), logged(WireDriver::new(true), &d.log));
    let mut a = agent_with("harness", json!("codex"));
    a["extra"] = json!("--enable fixture --search");
    let run = runner
        .start(StartArgs::new(log_repo(), "ask", spec("ask"), "inspect", a))
        .unwrap();
    let wire = lines(&d.dir, &run.id).await;
    assert_eq!(wire[0]["harness"], "codex");
    assert_eq!(
        wire[0]["argv"],
        json!([
            "codex",
            "app-server",
            "--listen",
            "stdio://",
            "--enable",
            "fixture"
        ])
    );
}

// a fork's start (FR-043 plan 3)

#[derive(Default)]
struct SpecDriver {
    specs: StdMutex<Vec<(Option<String>, bool)>>,
}

impl RunDriver for SpecDriver {
    fn harness(&self) -> &'static str {
        "claude"
    }
    fn label(&self) -> &'static str {
        "Inert driver"
    }
    fn caps(&self) -> DriverCaps {
        DriverCaps::default()
    }
    fn check(&self) -> Option<String> {
        None
    }
    fn start(&self, ctx: Arc<RunCtx>, _message: String) {
        self.specs
            .lock()
            .unwrap()
            .push((ctx.spec.resume.clone(), ctx.spec.fork));
        ctx.session("session-2");
        ctx.result(result("ok"), None);
        ctx.exited(DriveExit::default());
    }
    fn say(&self, _text: String) {}
    fn stop(&self) {}
}

fn fork_branch() -> BranchStart {
    let mut b = branch_of("origin");
    let rb = b.branch.as_mut().unwrap();
    rb.name = "run/fork".into();
    rb.base = "base".into();
    rb.dir = "/owned/fork-work".into();
    b
}

#[test]
fn startargv_puts_fork_session_after_resume_for_a_fork() {
    let s = DriveSpec {
        max_turns: 5,
        resume: Some("sess-1".into()),
        fork: true,
        ..Default::default()
    };
    let argv = start_argv("claude", &s, &agent(), false);
    let at = argv.iter().position(|a| a == "--resume").unwrap();
    assert_eq!(argv[at..at + 3], ["--resume", "sess-1", "--fork-session"]);
}

#[tokio::test]
async fn a_branch_starts_fork_reaches_the_drivers_spec_with_its_resume_and_the_run_carries_forkof()
{
    let driver = Arc::new(SpecDriver::default());
    let runner = Runner::new(hooks(), with_driver(driver.clone()));
    let r = repo("fork-repo", "/owned/fork-repo");
    let mut a = args(&r, "ask", "");
    let mut b = fork_branch();
    b.resume = Some("sess-1".into());
    b.fork = true;
    b.message = Some("go on".into());
    a.branch = Some(b);
    a.extras.fork_of = Some(RunFork {
        run: "ab12cd34".into(),
        step: Some("s2".into()),
        at: 2,
        how: "cut".into(),
    });
    let run = runner.start(a).unwrap();
    assert_eq!(
        *driver.specs.lock().unwrap(),
        vec![(Some("sess-1".to_string()), true)]
    );
    assert_eq!(
        serde_json::to_value(run.fork_of).unwrap(),
        json!({"run": "ab12cd34", "step": "s2", "at": 2, "how": "cut"})
    );
    let plain = Arc::new(SpecDriver::default());
    let other = Runner::new(hooks(), with_driver(plain.clone()));
    let mut a = args(&r, "ask", "");
    let mut b = fork_branch();
    b.resume = Some("sess-1".into());
    b.message = Some("go on".into());
    a.branch = Some(b);
    other.start(a).unwrap();
    assert_eq!(
        *plain.specs.lock().unwrap(),
        vec![(Some("sess-1".to_string()), false)]
    );
}

#[tokio::test]
async fn the_cleanup_hook_runs_once_the_run_has_ended_and_a_throw_in_it_is_swallowed() {
    let order = Arc::new(StdMutex::new(Vec::<String>::new()));
    let (o1, o2, o3) = (order.clone(), order.clone(), order.clone());
    let runner = Runner::new(
        RunnerHooks {
            on_change: Arc::new(move |r: &Run| {
                let mut o = o1.lock().unwrap();
                if r.status == RunStatus::Done && !o.contains(&"done".to_string()) {
                    o.push("done".into());
                }
            }),
            branch_state: Some(Arc::new(
                move |_r: Run| -> BoxFut<Result<RunBranchState, String>> {
                    o2.lock().unwrap().push("settle".into());
                    Box::pin(async { Ok(RunBranchState::Nothing) })
                },
            )),
            ..hooks()
        },
        with_driver(Arc::new(SpecDriver::default())),
    );
    let mut a = args(&repo("fork-repo", "/owned/fork-repo"), "ask", "");
    let mut b = fork_branch();
    b.message = Some("go on".into());
    a.branch = Some(b);
    a.extras.cleanup = Some(Box::new(move || {
        Box::pin(async move {
            o3.lock().unwrap().push("cleanup".into());
        })
    }));
    runner.start(a).unwrap();
    until(
        || order.lock().unwrap().contains(&"settle".to_string()),
        "the settle",
    )
    .await;
    assert_eq!(*order.lock().unwrap(), vec!["done", "cleanup", "settle"]);
}

// a run's child (FR-038)

fn app() -> Repo {
    repo("app", "/tmp/app")
}

fn parent_of(runner: &Runner, s: ActionSpec) -> Run {
    let mut a = StartArgs::new(app(), "ask", s, "the parent", agent());
    a.branch = Some(branch_of("p"));
    runner.start(a).unwrap()
}

fn child(runner: &Runner, parent: &str, n: usize) -> Result<Run, RunError> {
    let mut a = args(&app(), "ask", &format!("child {n}"));
    a.by = Some("run".into());
    a.branch = Some(branch_of(&format!("c{n}")));
    a.extras.parent = Some(parent.into());
    a.extras.child = true;
    a.extras.priority = Some("low".into());
    runner.start(a)
}

#[tokio::test]
async fn a_child_takes_its_parent_and_the_next_depth_a_coordinators_card_keeps_depth_0() {
    let runner = quiet_runner();
    let parent = parent_of(&runner, spec("ask"));
    assert_eq!(parent.depth, None);
    let kid = child(&runner, &parent.id, 1).unwrap();
    assert_eq!(
        (kid.parent.as_deref(), kid.depth),
        (Some(parent.id.as_str()), Some(1))
    );
    let mut a = args(&app(), "ask", "a card");
    a.by = Some("coordinator".into());
    a.branch = Some(branch_of("card"));
    a.extras.parent = Some("coord123".into());
    let card = runner.start(a).unwrap();
    assert_eq!(
        (card.parent.as_deref(), card.depth),
        (Some("coord123"), None)
    );
}

#[tokio::test]
async fn a_child_at_run_depth_is_refused_however_it_is_asked() {
    let runner = quiet_runner();
    let parent = parent_of(&runner, spec("ask"));
    let kid = child(&runner, &parent.id, 1).unwrap();
    assert!(matches!(
        child(&runner, &kid.id, 2),
        Err(RunError::ChildRefused(_))
    ));
    assert!(
        runner
            .child_refusal(Some(&kid.id))
            .unwrap()
            .contains("a child does not start children")
    );
}

#[tokio::test]
async fn the_fourth_live_child_is_refused_and_an_ended_one_gives_its_place_back() {
    let runner = quiet_runner();
    let parent = runner.start(args(&app(), "chat", "")).unwrap();
    let kids: Vec<Run> = (1..=3)
        .map(|n| child(&runner, &parent.id, n).unwrap())
        .collect();
    assert!(
        kids.iter()
            .all(|k| k.parent.as_deref() == Some(parent.id.as_str()))
    );
    assert!(
        child(&runner, &parent.id, 4)
            .unwrap_err()
            .message()
            .contains("3 children going")
    );
    runner.ctx(&kids[0].id).unwrap().lock().run.status = RunStatus::Done;
    assert_eq!(runner.child_refusal(Some(&parent.id)), None);
}

#[tokio::test]
async fn an_unattended_run_and_a_run_that_is_gone_are_refused_a_child() {
    let runner = quiet_runner();
    let mut s = spec("ask");
    s.unattended = Some("no one answers".into());
    let parent = parent_of(&runner, s);
    assert!(parent.unattended);
    assert!(
        child(&runner, &parent.id, 1)
            .unwrap_err()
            .message()
            .contains("unattended")
    );
    assert!(
        child(&runner, "nope", 2)
            .unwrap_err()
            .message()
            .contains("gone")
    );
}

#[tokio::test]
async fn a_fix_of_a_child_keeps_its_depth_and_takes_no_check() {
    let runner = quiet_runner();
    let mut a = args(&app(), "ask", "fix");
    a.branch = Some(branch_of("f"));
    a.extras.parent = Some("gone1234".into());
    a.extras.depth = Some(1);
    let fix = runner.start(a).unwrap();
    assert_eq!(
        (fix.parent.as_deref(), fix.depth),
        (Some("gone1234"), Some(1))
    );
}

#[tokio::test]
async fn a_start_with_the_file_reaches_the_driver_and_marks_the_run_one_without_does_neither() {
    let driver = Quiet::new("claude");
    let runner = Runner::new(hooks(), with_driver(driver.clone()));
    let mut a = args(&app(), "ask", "go");
    a.branch = Some(branch_of("t"));
    a.extras.mcp_config = Some("/c/mcp.json".into());
    a.extras.canopy = true;
    let run = runner.start(a).unwrap();
    assert!(run.canopy_tools);
    let ctx = driver.ctx();
    assert_eq!(ctx.spec.mcp_config.as_deref(), Some("/c/mcp.json"));
    assert!(ctx.spec.canopy);
    assert!(!parent_of(&quiet_runner(), spec("ask")).canopy_tools);
}

#[tokio::test]
async fn a_loadouts_settings_file_servers_and_equip_reach_the_driver_and_the_run_its_mcp_json_alone_is_not_canopys_tools()
 {
    let driver = Quiet::new("claude");
    let runner = Runner::new(hooks(), with_driver(driver.clone()));
    let equip = RunEquip {
        loadout: "docs".into(),
        model: "haiku".into(),
        effort: "low".into(),
        skills: vec!["repo-skill".into()],
        mcp: vec!["probe".into()],
        provider: None,
        from: None,
        off: 2,
        plugins_off: None,
    };
    let mut a = args(&app(), "ask", "go");
    a.branch = Some(branch_of("l"));
    a.extras.mcp_config = Some("/c/mcp.json".into());
    a.extras.settings = Some("/c/s.json".into());
    a.extras.servers = Some(vec!["probe".into()]);
    a.extras.equip = Some(equip.clone());
    let run = runner.start(a).unwrap();
    assert!(!run.canopy_tools);
    assert_eq!(run.equip, Some(equip));
    let ctx = driver.ctx();
    assert_eq!(ctx.spec.mcp_config.as_deref(), Some("/c/mcp.json"));
    assert_eq!(ctx.spec.settings.as_deref(), Some("/c/s.json"));
    assert_eq!(ctx.spec.servers, Some(vec!["probe".to_string()]));
    assert!(!ctx.spec.canopy);
    assert!(parent_of(&quiet_runner(), spec("ask")).equip.is_none());
}

#[allow(dead_code)]
fn _prompt(_: PromptInput) {}
