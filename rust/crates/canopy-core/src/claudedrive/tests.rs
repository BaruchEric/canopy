//! claudedrive.test.ts, test by test: the driver against the stand-in
//! `claude` (`src/core/testdata/fake-claude.ts`, run by bun, `testfake.rs`),
//! with the runner's half played by `RunCtx`. The process starts from a
//! clean env: a PATH of /usr/local/bin, /usr/bin and /bin and HOME, never
//! the shell's CANOPY_* names.
//!
//! Not ported here: the four replay cases (wirereplay.ts is not ported),
//! the init's slash commands (mentions.ts is not), and "a mode switch whose
//! follow-up throws", since a Rust hook does not throw.

use super::*;
use crate::driver::{RunCtxHooks, RunCtxInit};
use crate::runtypes::{PromptInput, Run, RunAnswer, RunStatus, StepKind};
use crate::testfake::{bun, clean_env, fake_claude as fake};
use serde_json::json;
use std::sync::{Mutex as StdMutex, OnceLock, Weak};
use std::time::Instant;

fn agent(yolo: bool) -> Value {
    json!({"harness": "claude", "model": "default", "effort": "default", "yolo": yolo, "extra": ""})
}

type OnWire = Arc<dyn Fn(&Run, &str) + Send + Sync>;
type Seen = (Option<String>, Option<String>);

#[derive(Default)]
struct Opts {
    chat: Option<bool>,
    unattended: Option<String>,
    spawn: Option<SpawnFn>,
    on_wire: Option<OnWire>,
    held_grace_ms: Option<u64>,
    steer_grace_ms: Option<u64>,
    request_ms: Option<u64>,
    yolo: bool,
    servers: Option<Vec<String>>,
    env: Vec<(&'static str, String)>,
    emit: Option<crate::driver::RunHook>,
    /// canopy's framing, taken apart from the first message
    framing: Option<&'static str>,
}

struct Drive {
    ctx: Arc<RunCtx>,
    driver: ClaudeDriver,
    log: String,
    _dir: tempfile::TempDir,
    ended: Arc<StdMutex<Vec<String>>>,
    heard: Arc<StdMutex<Vec<crate::capacity::Heard>>>,
    wire: Arc<StdMutex<Vec<(String, String)>>>,
}

fn done(r: &Run) -> bool {
    r.status.terminal()
}

impl Drive {
    async fn until(&self, pred: impl Fn(&Run) -> bool, what: &str) -> Run {
        self.until_ms(pred, what, 8_000).await
    }

    async fn until_ms(&self, pred: impl Fn(&Run) -> bool, what: &str, ms: u64) -> Run {
        let deadline = Instant::now() + Duration::from_millis(ms);
        loop {
            let run = self.ctx.run();
            if pred(&run) {
                return run;
            }
            if Instant::now() > deadline {
                panic!(
                    "timed out waiting for {what}; run is {} {}",
                    run.status.word(),
                    run.error.unwrap_or_default()
                );
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn sent(&self) -> Vec<Map<String, Value>> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .split('\n')
            .filter(|l| !l.is_empty())
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter_map(|v| v.as_object().cloned())
            .collect()
    }

    async fn sent_until(
        &self,
        pred: impl Fn(&[Map<String, Value>]) -> bool,
    ) -> Vec<Map<String, Value>> {
        let mut log = self.sent();
        for _ in 0..200 {
            if pred(&log) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            log = self.sent();
        }
        log
    }

    fn answer(&self, id: &str, a: RunAnswer) {
        self.ctx.answer(id, a).unwrap();
    }

    fn prompt_id(run: &Run) -> String {
        run.prompt
            .as_ref()
            .map(|p| p.id.clone())
            .unwrap_or_default()
    }

    /// the runner's stop while a turn runs
    fn stop_turn(&self) {
        self.ctx.lock().stopping = true;
        self.ctx.deny_all();
        self.driver.stop();
    }

    /// the runner's stop on an idle chat
    fn end_chat(&self) {
        self.ctx.lock().ending = true;
        self.driver.stop();
    }
}

fn drive(mode: &str, message: &str, o: Opts) -> Drive {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let log = dir.path().join("log.jsonl").to_string_lossy().into_owned();
    let chat = o.chat.unwrap_or(mode == "chat");
    let run: Run = serde_json::from_value(json!({
        "id": "r1", "repoId": "repo", "action": if chat { "chat" } else { "ask" },
        "verb": if chat { "chat" } else { "ask" }, "progress": "working", "expectsChange": false,
        "chat": chat, "harness": "claude", "note": "", "status": "working",
        "startedAt": crate::types::now_ms(), "steps": [], "prompt": null
    }))
    .unwrap();
    let ended = Arc::new(StdMutex::new(vec![]));
    let heard = Arc::new(StdMutex::new(vec![]));
    let wire = Arc::new(StdMutex::new(vec![]));
    let me: Arc<OnceLock<Weak<RunCtx>>> = Arc::new(OnceLock::new());
    let mut env: Env = vec![
        ("CANOPY_RUN".into(), "r1".into()),
        ("FAKE_CLAUDE_MODE".into(), mode.into()),
        ("FAKE_CLAUDE_LOG".into(), log.clone()),
    ];
    env.extend(o.env.iter().map(|(k, v)| (k.to_string(), v.clone())));
    let (w, on_wire, me2) = (wire.clone(), o.on_wire.clone(), me.clone());
    let (e, h) = (ended.clone(), heard.clone());
    let ctx = RunCtx::new(
        run,
        RunCtxInit {
            wire: Some(Arc::new(move |d: WireDir, l: &str| {
                let dir = if d == WireDir::In { "in" } else { "out" };
                w.lock().unwrap().push((dir.into(), l.into()));
                if d == WireDir::Out
                    && let Some(f) = &on_wire
                    && let Some(ctx) = me2.get().and_then(Weak::upgrade)
                {
                    f(&ctx.run(), l);
                }
            })),
            cwd: repo.to_string_lossy().into_owned(),
            agent: agent(o.yolo),
            spec: DriveSpec {
                allowed_tools: vec!["Read".into()],
                max_turns: 10,
                unattended: o.unattended.clone(),
                permission_mode: (mode == "propose").then(|| "plan".to_string()),
                servers: o.servers.clone(),
                ..Default::default()
            },
            env,
            pass: None,
            stage: false,
            spawn: None,
            track: None,
            label: "Claude Code".into(),
            remember: None,
        },
        RunCtxHooks {
            emit: o.emit.clone(),
            ended: Some(Arc::new(move |r: &Run| {
                e.lock().unwrap().push(r.status.word().into())
            })),
            heard: Some(Arc::new(move |_r: &Run, x: &crate::capacity::Heard| {
                h.lock().unwrap().push(*x)
            })),
            exited: None,
        },
    );
    let _ = me.set(Arc::downgrade(&ctx));
    let driver = ClaudeDriver::new(ClaudeOptions {
        command: Some(vec![bun(), fake()]),
        spawn: o.spawn.clone(),
        held_grace_ms: o.held_grace_ms,
        steer_grace_ms: o.steer_grace_ms,
        request_ms: o.request_ms,
        base_env: Some(clean_env()),
        drained: None,
    });
    assert_eq!(driver.check(), None);
    if let Some(f) = o.framing {
        assert!(driver.frame(f.into()));
    }
    driver.start(ctx.clone(), message.into());
    Drive {
        ctx,
        driver,
        log,
        _dir: dir,
        ended,
        heard,
        wire,
    }
}

fn response_to<'a>(log: &'a [Map<String, Value>], id: &str) -> Option<&'a Value> {
    log.iter()
        .find(|m| {
            m.get("type").and_then(Value::as_str) == Some("control_response")
                && m["response"].get("request_id").and_then(Value::as_str) == Some(id)
        })
        .map(|m| &m["response"]["response"])
}

fn modes_asked(log: &[Map<String, Value>]) -> Vec<String> {
    log.iter()
        .filter(|m| m.get("type").and_then(Value::as_str) == Some("control_request"))
        .filter_map(|m| {
            m["request"]
                .get("mode")
                .and_then(Value::as_str)
                .map(String::from)
        })
        .collect()
}

fn eof(log: &[Map<String, Value>]) -> bool {
    log.iter().any(|m| m.get("eof").is_some())
}

fn notes(run: &Run) -> Vec<String> {
    run.steps
        .iter()
        .filter(|s| s.kind == StepKind::Note)
        .filter_map(|s| s.text.clone())
        .collect()
}

fn texts(run: &Run) -> Vec<String> {
    run.steps
        .iter()
        .filter(|s| s.kind == StepKind::Text)
        .filter_map(|s| s.text.clone())
        .collect()
}

fn says(run: &Run, text: &str) -> bool {
    run.steps.iter().any(|s| s.text.as_deref() == Some(text))
}

fn waiting_proposal(r: &Run) -> bool {
    matches!(
        r.prompt.as_ref().map(|p| &p.ask),
        Some(PromptInput::Proposal { .. })
    )
}

fn users(log: &[Map<String, Value>]) -> Vec<String> {
    log.iter()
        .filter(|m| m.get("type").and_then(Value::as_str) == Some("user"))
        .filter_map(|m| m["message"]["content"].as_str().map(String::from))
        .collect()
}

fn argv_of(log: &[Map<String, Value>]) -> Vec<String> {
    log[0]["argv"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|a| a.as_str().map(String::from))
        .collect()
}

fn spec(f: impl FnOnce(&mut DriveSpec)) -> DriveSpec {
    let mut s = DriveSpec {
        max_turns: 5,
        ..Default::default()
    };
    f(&mut s);
    s
}

fn default_agent() -> Value {
    crate::agent::default_agent()
}

fn with(a: Value, k: &str, v: Value) -> Value {
    let mut a = a;
    a.as_object_mut().unwrap().insert(k.into(), v);
    a
}

fn at(args: &[String], flag: &str) -> usize {
    args.iter().position(|a| a == flag).unwrap()
}

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

const LIMIT: &str = "You've hit your limit · resets 3pm";

// toolPaths

#[test]
fn file_tools_a_bash_line_reads() {
    let t = |tool: &str, input: Value| tool_paths(tool, &obj(input), "/r");
    assert_eq!(
        t("Edit", json!({"file_path": "/r/src/a.ts"})),
        (Some(vec!["src/a.ts".into()]), false)
    );
    assert_eq!(
        t("Write", json!({"file_path": "docs/x.md"})),
        (Some(vec!["docs/x.md".into()]), false)
    );
    assert_eq!(
        t("MultiEdit", json!({"file_path": "/r/a.ts", "edits": []})),
        (Some(vec!["a.ts".into()]), false)
    );
    assert_eq!(
        t("NotebookEdit", json!({"notebook_path": "/r/n.ipynb"})),
        (Some(vec!["n.ipynb".into()]), false)
    );
    assert_eq!(
        t("Edit", json!({"file_path": "/etc/hosts"})),
        (Some(vec!["/etc/hosts".into()]), false)
    );
    assert_eq!(
        t(
            "Bash",
            json!({"command": "git mv src/a src/b && touch c.ts"})
        ),
        (
            Some(vec!["c.ts".into(), "src/a/".into(), "src/b/".into()]),
            false
        )
    );
    assert_eq!(t("Bash", json!({"command": "sh -c 'rm x'"})), (None, true));
    assert_eq!(t("Read", json!({"file_path": "/r/a.ts"})), (None, false));
}

#[test]
fn claude_accounting_reads_cumulative_per_model_usage_including_cached_input() {
    let a = crate::claudefold::claude_accounting(&obj(json!({
        "modelUsage": {"provider-alias": {"canonicalModel": "claude-sonnet-5", "provider": "firstParty",
            "inputTokens": 10, "cacheReadInputTokens": 20, "cacheCreationInputTokens": 30, "outputTokens": 5, "costUSD": 0.02}}
    })));
    assert_eq!(a.model.as_deref(), Some("claude-sonnet-5"));
    assert_eq!(a.provider.as_deref(), Some("anthropic"));
    let t = a.tokens.unwrap();
    assert_eq!(
        (t.input, t.cached_input, t.output, t.reasoning, t.total),
        (60.0, 20.0, 5.0, 0.0, 65.0)
    );
}

#[test]
fn cliargs_adds_one_add_dir_per_extra_folder() {
    let args = cli_args(
        &spec(|s| s.add_dirs = Some(vec!["/x".into(), "/y z".into()])),
        &default_agent(),
        false,
    );
    let i = at(&args, "--add-dir");
    assert_eq!(args[i..i + 4], ["--add-dir", "/x", "--add-dir", "/y z"]);
    assert!(!cli_args(&spec(|_| {}), &default_agent(), false).contains(&"--add-dir".to_string()));
}

#[test]
fn cliargs_loads_each_plugin_of_the_run_with_plugin_dir_and_none_without() {
    let args = cli_args(
        &spec(|s| {
            s.allowed_tools = vec!["Read".into()];
            s.add_dirs = Some(vec!["/x".into()]);
            s.plugin_dirs = Some(vec!["/app/lib/floorplan".into()]);
        }),
        &default_agent(),
        false,
    );
    let i = at(&args, "--plugin-dir");
    assert_eq!(args[i..i + 2], ["--plugin-dir", "/app/lib/floorplan"]);
    assert!(i > at(&args, "/x"));
    assert!(
        !cli_args(&spec(|_| {}), &default_agent(), false).contains(&"--plugin-dir".to_string())
    );
}

#[test]
fn cliargs_a_fork_adds_fork_session_after_resume_and_nothing_without_a_session_to_resume() {
    let args = cli_args(
        &spec(|s| {
            s.resume = Some("sess-1".into());
            s.fork = true;
        }),
        &default_agent(),
        false,
    );
    let i = at(&args, "--resume");
    assert_eq!(args[i..i + 3], ["--resume", "sess-1", "--fork-session"]);
    assert!(
        !cli_args(
            &spec(|s| s.resume = Some("sess-1".into())),
            &default_agent(),
            false
        )
        .contains(&"--fork-session".to_string())
    );
    assert!(
        !cli_args(&spec(|s| s.fork = true), &default_agent(), false)
            .contains(&"--fork-session".to_string())
    );
}

#[test]
fn cliargs_starts_in_plan_mode_when_the_spec_says_whatever_yolo_says() {
    let args = cli_args(
        &spec(|s| s.permission_mode = Some("plan".into())),
        &with(default_agent(), "yolo", json!(true)),
        false,
    );
    assert_eq!(args[at(&args, "--permission-mode") + 1], "plan");
}

#[test]
fn cliargs_a_plan_mode_run_on_a_yolo_agent_may_switch_to_bypass_later() {
    let flag = "--allow-dangerously-skip-permissions".to_string();
    let plan = spec(|s| s.permission_mode = Some("plan".into()));
    assert!(cli_args(&plan, &with(default_agent(), "yolo", json!(true)), false).contains(&flag));
    assert!(!cli_args(&plan, &with(default_agent(), "yolo", json!(false)), false).contains(&flag));
    assert!(
        !cli_args(
            &spec(|_| {}),
            &with(default_agent(), "yolo", json!(true)),
            false
        )
        .contains(&flag)
    );
}

// the plan's usage limit (FR-036)

#[tokio::test]
async fn a_job_whose_result_is_the_limit_ends_limited_with_the_text() {
    let d = drive("limited", "do the thing", Opts::default());
    let run = d.until(done, "the limit").await;
    assert_eq!(run.status, RunStatus::Limited);
    assert_eq!(run.error.as_deref(), Some(LIMIT));
    assert_eq!(run.limited.unwrap().text, LIMIT);
    assert_eq!(run.result.unwrap().cost_usd, Some(0.0));
    assert_eq!(*d.ended.lock().unwrap(), vec!["limited".to_string()]);
}

#[tokio::test]
async fn a_chats_limited_reply_goes_idle_and_is_said_in_the_timeline_the_second_in_a_row_fails_the_run()
 {
    let d = drive(
        "limited",
        "hello",
        Opts {
            chat: Some(true),
            ..Default::default()
        },
    );
    let run = d
        .until(|r| r.status == RunStatus::Idle, "the first reply")
        .await;
    assert_eq!(
        notes(&run),
        vec![format!("the plan's usage limit: {LIMIT}")]
    );
    d.ctx.lock().run.status = RunStatus::Working;
    d.driver.say("again".into());
    let run = d.until(done, "the second reply").await;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.error.as_deref(), Some(LIMIT));
    d.driver.stop();
}

#[tokio::test]
async fn a_cli_that_exits_with_the_limit_on_stderr_ends_limited() {
    let d = drive("limitdie", "do the thing", Opts::default());
    let run = d.until(done, "the exit").await;
    assert_eq!(run.status, RunStatus::Limited);
    assert_eq!(run.error.as_deref(), Some(LIMIT));
}

#[tokio::test]
async fn the_rate_limit_events_refusal_puts_the_exact_reset_and_window_on_the_mark() {
    let d = drive("ratelimited", "do the thing", Opts::default());
    let run = d.until(done, "the limit").await;
    assert_eq!(run.status, RunStatus::Limited);
    let l = run.limited.unwrap();
    assert_eq!(l.text, LIMIT);
    assert_eq!(l.resets_at, Some(1793026800.0 * 1000.0));
    assert_eq!(l.window.as_deref(), Some("fiveHour"));
}

#[tokio::test]
async fn the_windows_a_rate_limit_event_counted_are_heard_once_as_the_backends_capacity_reading() {
    let d = drive("ratelimited", "do the thing", Opts::default());
    d.until(done, "the limit").await;
    let heard = d.heard.lock().unwrap().clone();
    assert_eq!(heard.len(), 1);
    assert_eq!(
        serde_json::to_value(heard[0]).unwrap(),
        json!({"fiveHour": {"used": 0.97, "resetsAt": 1793000000000.0}, "weekly": {"used": 0.4, "resetsAt": 1793400000000.0}})
    );
}

#[tokio::test]
async fn a_limit_with_no_refusal_event_carries_the_text_alone() {
    let d = drive("limited", "do the thing", Opts::default());
    let run = d.until(done, "the limit").await;
    let l = run.limited.unwrap();
    assert_eq!((l.resets_at, l.window), (None, None));
}

// a propose run: ExitPlanMode is a proposal

#[tokio::test]
async fn approve_allows_first_then_sets_acceptedits() {
    let d = drive("propose", "do the thing", Opts::default());
    let w = d.until(waiting_proposal, "the proposal").await;
    let p = w.prompt.clone().unwrap();
    assert_eq!(
        p.ask,
        PromptInput::Proposal {
            plan: "# Plan\n1. add it".into(),
            auto: false
        }
    );
    assert_eq!(w.proposal.as_deref(), Some("# Plan\n1. add it"));
    d.answer(&p.id, RunAnswer::Approve { auto: true });
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(run.result.as_ref().unwrap().text, "approved");
    let log = d.sent();
    let mode_at = log.iter().position(|m| {
        m.get("type").and_then(Value::as_str) == Some("control_request")
            && m["request"]["subtype"] == "set_permission_mode"
    });
    let allow_at = log.iter().position(|m| {
        m.get("type").and_then(Value::as_str) == Some("control_response")
            && m["response"]["request_id"] == "req-p1"
    });
    assert!(mode_at.is_some() && allow_at.is_some());
    assert!(allow_at < mode_at);
    assert_eq!(modes_asked(&log), vec!["acceptEdits"]);
    assert_eq!(
        response_to(&log, "req-p1"),
        Some(&json!({"behavior": "allow", "updatedInput": {"plan": "# Plan\n1. add it"}}))
    );
    assert!(!argv_of(&log).contains(&"--allow-dangerously-skip-permissions".to_string()));
    assert!(!notes(&run).iter().any(|n| n.starts_with("could not")));
}

#[tokio::test]
async fn approve_on_a_yolo_agent_with_auto_runs_on_its_own() {
    let d = drive(
        "propose",
        "build it",
        Opts {
            yolo: true,
            ..Default::default()
        },
    );
    let w = d.until(waiting_proposal, "the proposal").await;
    assert!(matches!(
        w.prompt.as_ref().unwrap().ask,
        PromptInput::Proposal { auto: true, .. }
    ));
    d.answer(&Drive::prompt_id(&w), RunAnswer::Approve { auto: true });
    let run = d.until(done, "the end").await;
    assert_eq!(run.result.unwrap().text, "approved");
    let log = d.sent();
    assert_eq!(modes_asked(&log), vec!["bypassPermissions"]);
    let argv = argv_of(&log);
    assert!(argv.contains(&"--allow-dangerously-skip-permissions".to_string()));
    assert_eq!(argv[at(&argv, "--permission-mode") + 1], "plan");
}

#[tokio::test]
async fn approve_without_auto_on_a_yolo_agent_asks_before_commands() {
    let d = drive(
        "propose",
        "build it",
        Opts {
            yolo: true,
            ..Default::default()
        },
    );
    let w = d.until(waiting_proposal, "the proposal").await;
    d.answer(&Drive::prompt_id(&w), RunAnswer::Approve { auto: false });
    d.until(done, "the end").await;
    assert_eq!(modes_asked(&d.sent()), vec!["acceptEdits"]);
}

#[tokio::test]
async fn a_refused_bypass_falls_back_to_acceptedits_with_a_note() {
    let d = drive(
        "propose",
        "build it",
        Opts {
            yolo: true,
            env: vec![("FAKE_CLAUDE_REFUSE_BYPASS", "1".into())],
            ..Default::default()
        },
    );
    let w = d.until(waiting_proposal, "the proposal").await;
    d.answer(&Drive::prompt_id(&w), RunAnswer::Approve { auto: true });
    let run = d.until(done, "the end").await;
    assert_eq!(run.result.as_ref().unwrap().text, "approved");
    assert_eq!(
        modes_asked(&d.sent()),
        vec!["bypassPermissions", "acceptEdits"]
    );
    assert!(
        notes(&run)
            .iter()
            .any(|n| n.starts_with("could not run on its own"))
    );
    assert!(
        !notes(&run)
            .iter()
            .any(|n| n.starts_with("could not switch"))
    );
}

#[tokio::test]
async fn revise_sends_the_note_back_and_the_next_proposal_replaces_the_last() {
    let d = drive("propose", "do the thing", Opts::default());
    let w = d.until(waiting_proposal, "the proposal").await;
    let first = Drive::prompt_id(&w);
    d.answer(&first, RunAnswer::deny_with("add a test step"));
    let w2 = d
        .until(
            |r| waiting_proposal(r) && Drive::prompt_id(r) != first,
            "the second proposal",
        )
        .await;
    assert!(w2.proposal.unwrap().contains("Plan v2"));
    assert_eq!(
        w2.proposal_state,
        Some(crate::runtypes::ProposalState::Waiting)
    );
    let log = d.sent();
    assert_eq!(
        response_to(&log, "req-p1"),
        Some(&json!({"behavior": "deny", "message": "add a test step"}))
    );
    assert!(modes_asked(&log).is_empty());
    d.stop_turn();
    d.until(done, "the end").await;
}

#[tokio::test]
async fn turning_the_plan_down_denies_it_with_the_default_words() {
    let d = drive("propose", "do the thing", Opts::default());
    let w = d.until(waiting_proposal, "the proposal").await;
    let first = Drive::prompt_id(&w);
    d.answer(&first, RunAnswer::deny());
    let w2 = d
        .until(
            |r| waiting_proposal(r) && Drive::prompt_id(r) != first,
            "the second proposal",
        )
        .await;
    d.answer(&Drive::prompt_id(&w2), RunAnswer::deny());
    let run = d.until(done, "the end").await;
    assert_eq!(run.result.unwrap().text, "declined");
    let log = d.sent_until(|l| response_to(l, "req-p2").is_some()).await;
    assert_eq!(
        response_to(&log, "req-p2"),
        Some(
            &json!({"behavior": "deny", "message": "The user turned the plan down. Stop here and summarize what you found."})
        )
    );
    assert!(modes_asked(&log).is_empty());
}

#[tokio::test]
async fn a_refused_mode_switch_still_approves_with_a_note() {
    let d = drive(
        "propose",
        "build it",
        Opts {
            env: vec![("FAKE_CLAUDE_REFUSE_MODE", "1".into())],
            ..Default::default()
        },
    );
    let w = d.until(waiting_proposal, "the proposal").await;
    d.answer(&Drive::prompt_id(&w), RunAnswer::Approve { auto: false });
    let run = d.until(done, "the end").await;
    assert_eq!(run.result.as_ref().unwrap().text, "approved");
    assert!(says(
        &run,
        "could not switch to acceptEdits (refused); every edit will ask"
    ));
}

#[tokio::test]
async fn a_mode_switch_with_no_answer_still_approves_with_a_note_once_the_wait_is_over() {
    let d = drive(
        "propose",
        "build it",
        Opts {
            request_ms: Some(50),
            env: vec![("FAKE_CLAUDE_SILENT_MODE", "wait".into())],
            ..Default::default()
        },
    );
    let w = d.until(waiting_proposal, "the proposal").await;
    d.answer(&Drive::prompt_id(&w), RunAnswer::Approve { auto: false });
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(run.result.as_ref().unwrap().text, "approved");
    assert!(says(
        &run,
        "could not switch to acceptEdits (no answer); every edit will ask"
    ));
}

#[tokio::test]
async fn a_result_while_canopys_own_request_waits_keeps_stdin_open_and_a_late_timeout_leaves_no_note_on_the_ended_run()
 {
    let d = drive(
        "propose",
        "build it",
        Opts {
            request_ms: Some(300),
            env: vec![("FAKE_CLAUDE_SILENT_MODE", "now".into())],
            ..Default::default()
        },
    );
    let w = d.until(waiting_proposal, "the proposal").await;
    d.answer(&Drive::prompt_id(&w), RunAnswer::Approve { auto: false });
    let run = d.until(done, "the end").await;
    assert_eq!(run.result.as_ref().unwrap().text, "approved");
    let ended_at = Instant::now();
    let log = d.sent_until(eof).await;
    assert!(eof(&log));
    assert!(ended_at.elapsed() > Duration::from_millis(150));
    assert_eq!(modes_asked(&log), vec!["acceptEdits"]);
    assert!(
        !notes(&d.ctx.run())
            .iter()
            .any(|n| n.starts_with("could not"))
    );
}

#[tokio::test]
async fn an_empty_plan_is_sent_back_without_asking_anyone() {
    let d = drive(
        "propose",
        "build it",
        Opts {
            env: vec![("FAKE_CLAUDE_EMPTY_PLAN", "1".into())],
            ..Default::default()
        },
    );
    let run = d.until(done, "the end").await;
    assert!(run.prompt.is_none());
    assert!(run.proposal.is_none());
    let log = d.sent_until(|l| response_to(l, "req-p1").is_some()).await;
    assert_eq!(
        response_to(&log, "req-p1").unwrap()["message"],
        "The plan came through empty. Present it again with ExitPlanMode."
    );
}

#[tokio::test]
async fn a_stop_while_the_proposal_waits_denies_it_and_ends_the_run_stopped() {
    let d = drive("propose", "do the thing", Opts::default());
    d.until(waiting_proposal, "the proposal").await;
    d.stop_turn();
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Stopped);
    assert!(says(&run, "turned the plan down"));
}

// a Claude run through the driver

#[tokio::test]
async fn steps_prompts_through_the_shared_queue_a_withdrawn_prompt_the_session_the_cost_and_the_env()
 {
    let d = drive("job", "do the thing", Opts::default());
    let waiting = d
        .until(|r| r.status == RunStatus::Waiting, "the prompt")
        .await;
    let p = waiting.prompt.unwrap();
    assert_eq!(p.id, "p1");
    let PromptInput::Permission(ask) = &p.ask else {
        panic!("not a permission")
    };
    assert_eq!(
        (ask.tool.as_str(), ask.title.as_str(), ask.detail.as_str()),
        ("Bash", "git push", "git push")
    );
    d.until(|r| says(r, "denied: rm x"), "the withdrawn prompt's note")
        .await;
    d.answer("p1", RunAnswer::allow());
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(*d.ended.lock().unwrap(), vec!["done".to_string()]);
    assert_eq!(run.session.as_deref(), Some("sess-1"));
    assert_eq!(
        serde_json::to_value(run.result.as_ref().unwrap()).unwrap(),
        json!({"text": "env:r1", "costUsd": 0.12, "durationMs": 5, "turns": 2})
    );
    let shapes: Vec<String> = run
        .steps
        .iter()
        .map(|s| match &s.tool {
            Some(t) => format!(
                "tool:{}:{}:{}",
                t.title,
                serde_json::to_value(t.status).unwrap().as_str().unwrap(),
                t.output.clone().unwrap_or_default()
            ),
            None => format!(
                "{}:{}",
                serde_json::to_value(s.kind).unwrap().as_str().unwrap(),
                s.text.clone().unwrap_or_default()
            ),
        })
        .collect();
    assert_eq!(
        shapes,
        vec![
            "text:Looking.",
            "tool:git status:ok:clean",
            "tool:write src/a.ts:ok:written",
            "note:denied: rm x",
            "note:allowed: git push"
        ]
    );
    let write = run
        .steps
        .iter()
        .find(|s| s.tool.as_ref().is_some_and(|t| t.name == "Write"))
        .unwrap();
    assert_eq!(
        write.tool.as_ref().unwrap().paths,
        Some(vec!["src/a.ts".to_string()])
    );
    let bash = run
        .steps
        .iter()
        .find(|s| s.tool.as_ref().is_some_and(|t| t.name == "Bash"))
        .unwrap();
    assert_eq!(bash.tool.as_ref().unwrap().paths, None);
    let log = d.sent_until(eof).await;
    assert!(eof(&log));
    assert_eq!(
        response_to(&log, "req-1"),
        Some(&json!({"behavior": "allow", "updatedInput": {"command": "git push"}}))
    );
    assert_eq!(response_to(&log, "req-2").unwrap()["behavior"], "deny");
    let argv = argv_of(&log);
    assert_eq!(argv[..2], ["-p", "--output-format"]);
    assert!(argv.contains(&"--allowedTools".to_string()));
    assert_eq!(users(&log)[0], "do the thing");
}

#[tokio::test]
async fn an_unattended_run_answers_a_permission_with_a_deny_carrying_its_message_and_never_waits() {
    let msg = "No one answers this run. Finish within your tools.";
    let d = drive(
        "job",
        "do the thing",
        Opts {
            unattended: Some(msg.into()),
            ..Default::default()
        },
    );
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    let log = d.sent_until(|l| response_to(l, "req-1").is_some()).await;
    assert_eq!(
        response_to(&log, "req-1"),
        Some(&json!({"behavior": "deny", "message": msg}))
    );
}

#[tokio::test]
async fn a_chat_goes_idle_after_each_reply_takes_the_next_message_on_the_same_process_and_ends_politely()
 {
    let d = drive("chat", "hello", Opts::default());
    let run = d
        .until(|r| r.status == RunStatus::Idle, "the first reply")
        .await;
    let r = run.result.unwrap();
    assert_eq!((r.text.as_str(), r.cost_usd), ("reply 1", Some(0.01)));
    d.ctx.lock().run.status = RunStatus::Working;
    d.driver.say("again".into());
    d.until(
        |r| r.status == RunStatus::Idle && r.result.as_ref().is_some_and(|x| x.text == "reply 2"),
        "the second reply",
    )
    .await;
    d.end_chat();
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(users(&d.sent()), vec!["hello", "again"]);
}

#[tokio::test]
async fn a_chat_opened_on_a_command_carries_the_framing_in_the_system_prompt() {
    let d = drive(
        "chat",
        "/commit the docs",
        Opts {
            framing: Some("You are in canopy."),
            ..Default::default()
        },
    );
    d.until(|r| r.status == RunStatus::Idle, "the first reply")
        .await;
    let log = d.sent();
    assert_eq!(users(&log), vec!["/commit the docs"]);
    let argv = argv_of(&log);
    assert_eq!(
        argv[at(&argv, "--append-system-prompt") + 1],
        "You are in canopy."
    );
    d.end_chat();
    d.until(done, "the end").await;

    // the agent settings' own words stay: the CLI keeps only the last flag
    let mut own = vec!["--append-system-prompt".to_string(), "Be brief.".into()];
    append_system(&mut own, "You are in canopy.");
    assert_eq!(
        own,
        ["--append-system-prompt", "Be brief.\n\nYou are in canopy."]
    );
}

#[tokio::test]
async fn a_chat_between_turns_takes_another_model_set_model_and_a_refusal_comes_back_as_the_clis_words()
 {
    let d = drive("chat", "hello", Opts::default());
    d.until(|r| r.status == RunStatus::Idle, "the first reply")
        .await;
    assert_eq!(d.driver.model("sonnet".into()).await, None);
    let asked: Vec<Value> = d
        .sent()
        .into_iter()
        .filter(|m| m.get("type").and_then(Value::as_str) == Some("control_request"))
        .map(|m| m["request"].clone())
        .collect();
    assert_eq!(
        asked,
        vec![json!({"subtype": "set_model", "model": "sonnet"})]
    );
    d.end_chat();
    d.until(done, "the end").await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        d.driver.model("opus".into()).await.as_deref(),
        Some("the run ended")
    );

    let refused = drive(
        "chat",
        "hello",
        Opts {
            env: vec![("FAKE_CLAUDE_REFUSE_MODEL", "1".into())],
            ..Default::default()
        },
    );
    refused
        .until(|r| r.status == RunStatus::Idle, "the first reply")
        .await;
    assert_eq!(
        refused.driver.model("sonnet".into()).await.as_deref(),
        Some("no such model")
    );
    refused.end_chat();
    refused.until(done, "the end").await;
}

#[tokio::test]
async fn a_cli_that_dies_before_its_result_fails_the_run_in_the_words_it_always_had() {
    let d = drive("die", "do the thing", Opts::default());
    let run = d.until(done, "the failure").await;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(
        run.error.as_deref(),
        Some("Claude Code exited (code 3) without a result: boom")
    );
}

#[tokio::test]
async fn a_stop_while_a_prompt_waits_denies_it_and_kills_the_cli_the_run_is_stopped() {
    let d = drive("job", "do the thing", Opts::default());
    d.until(|r| r.status == RunStatus::Waiting, "the prompt")
        .await;
    d.stop_turn();
    let run = d.until(done, "the stop").await;
    assert_eq!(run.status, RunStatus::Stopped);
    assert!(run.error.is_none());
    assert!(says(&run, "denied: git push"));
}

#[tokio::test]
async fn a_result_while_a_background_subagent_runs_is_held_stdin_stays_open_the_prompt_is_answered_the_real_result_ends_the_run()
 {
    let d = drive("async", "do the thing", Opts::default());
    let waiting = d
        .until(|r| r.status == RunStatus::Waiting, "the subagent's prompt")
        .await;
    assert!(waiting.result.is_none());
    d.answer(&Drive::prompt_id(&waiting), RunAnswer::allow());
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(run.result.unwrap().text, "final");
    let log = d.sent_until(|l| response_to(l, "req-a").is_some()).await;
    assert!(response_to(&log, "req-a").is_some());
}

#[tokio::test]
async fn a_held_results_turns_count_toward_the_real_ones_and_the_time_runs_from_the_start() {
    let d = drive("async", "do the thing", Opts::default());
    let waiting = d
        .until(|r| r.status == RunStatus::Waiting, "the subagent's prompt")
        .await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    d.answer(&Drive::prompt_id(&waiting), RunAnswer::allow());
    let run = d.until(done, "the end").await;
    let r = run.result.unwrap();
    assert_eq!(r.turns, 4.0);
    assert!(r.duration_ms >= 120.0);
    assert_eq!(r.cost_usd, Some(0.05));
}

#[tokio::test]
async fn a_result_nothing_held_keeps_the_clis_own_turns_and_time() {
    let d = drive("bgshell", "do the thing", Opts::default());
    let run = d.until(|r| r.status == RunStatus::Done, "the end").await;
    let r = run.result.unwrap();
    assert_eq!((r.turns, r.duration_ms), (1.0, 1.0));
}

#[tokio::test]
async fn a_chat_holds_the_early_result_too_no_idle_and_no_denied_prompt_while_the_subagent_runs() {
    let d = drive(
        "async",
        "do the thing",
        Opts {
            chat: Some(true),
            ..Default::default()
        },
    );
    let waiting = d
        .until(|r| r.status == RunStatus::Waiting, "the subagent's prompt")
        .await;
    assert!(waiting.result.is_none());
    d.answer(&Drive::prompt_id(&waiting), RunAnswer::allow());
    d.until(
        |r| r.status == RunStatus::Idle && r.result.as_ref().is_some_and(|x| x.text == "final"),
        "the reply's end",
    )
    .await;
    d.end_chat();
    d.until(done, "the end").await;
}

#[tokio::test]
async fn a_background_shell_never_holds_a_result() {
    let d = drive("bgshell", "do the thing", Opts::default());
    let run = d.until(|r| r.status == RunStatus::Done, "the end").await;
    assert_eq!(run.result.unwrap().text, "server up");
}

#[tokio::test]
async fn subagents_done_and_no_further_result_the_held_one_ends_the_run_after_the_grace() {
    let d = drive(
        "quiet",
        "do the thing",
        Opts {
            held_grace_ms: Some(50),
            ..Default::default()
        },
    );
    let waiting = d
        .until(|r| r.status == RunStatus::Waiting, "the subagent's prompt")
        .await;
    d.answer(&Drive::prompt_id(&waiting), RunAnswer::allow());
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(run.result.unwrap().text, "early");
}

#[tokio::test]
async fn a_stray_subagent_message_after_the_subagents_are_done_is_not_a_new_turn_the_grace_still_ends_the_run()
 {
    let d = drive(
        "stray",
        "do the thing",
        Opts {
            held_grace_ms: Some(50),
            ..Default::default()
        },
    );
    let waiting = d
        .until(|r| r.status == RunStatus::Waiting, "the subagent's prompt")
        .await;
    d.answer(&Drive::prompt_id(&waiting), RunAnswer::allow());
    let run = d.until_ms(done, "the end", 2_000).await;
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(run.result.as_ref().unwrap().text, "early");
    assert!(says(&run, "late word"));
}

#[tokio::test]
async fn a_held_result_waits_out_the_turn_the_subagents_woke_however_long_its_prompt_waits() {
    let d = drive(
        "woke",
        "do the thing",
        Opts {
            held_grace_ms: Some(50),
            ..Default::default()
        },
    );
    let first = d
        .until(|r| r.status == RunStatus::Waiting, "the subagent's prompt")
        .await;
    d.answer(&Drive::prompt_id(&first), RunAnswer::allow());
    d.until(
        |r| r.status == RunStatus::Waiting && matches!(&r.prompt.as_ref().map(|p| &p.ask), Some(PromptInput::Permission(a)) if a.title == "bun test"),
        "the main thread's prompt",
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let run = d.ctx.run();
    assert_eq!(run.status, RunStatus::Waiting);
    assert!(run.result.is_none());
    d.answer(&Drive::prompt_id(&run), RunAnswer::allow());
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(run.result.unwrap().text, "final");
}

#[tokio::test]
async fn a_cli_that_dies_while_a_result_is_held_fails_the_run_the_early_result_is_not_a_success() {
    let d = drive("crash", "do the thing", Opts::default());
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(
        run.error.as_deref(),
        Some("Claude Code exited (code 7) while a subagent ran: subagent lost")
    );
}

async fn subagent_end(mode: &str) {
    let d = drive(mode, "do the thing", Opts::default());
    let waiting = d
        .until(|r| r.status == RunStatus::Waiting, "the subagent's prompt")
        .await;
    assert!(waiting.result.is_none());
    d.answer(&Drive::prompt_id(&waiting), RunAnswer::allow());
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(run.result.unwrap().text, "final");
}

#[tokio::test]
async fn a_subagent_whose_end_says_only_the_task_list_still_lets_the_real_result_end_the_run() {
    subagent_end("lost").await;
}

#[tokio::test]
async fn a_subagent_whose_end_says_only_its_notification_still_lets_the_real_result_end_the_run() {
    subagent_end("notifyonly").await;
}

#[tokio::test]
async fn two_subagents_a_result_while_the_second_still_runs_is_held_too() {
    let d = drive("two", "do the thing", Opts::default());
    let waiting = d
        .until(
            |r| r.status == RunStatus::Waiting,
            "the second subagent's prompt",
        )
        .await;
    assert!(waiting.result.is_none());
    assert!(says(&waiting, "One back."));
    d.answer(&Drive::prompt_id(&waiting), RunAnswer::allow());
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(run.result.unwrap().text, "final");
}

#[tokio::test]
async fn a_stop_while_a_result_is_held_for_a_subagent_ends_the_run_stopped_not_done() {
    let d = drive("async", "do the thing", Opts::default());
    d.until(|r| r.status == RunStatus::Waiting, "the subagent's prompt")
        .await;
    d.stop_turn();
    let run = d.until(done, "the stop").await;
    assert_eq!(run.status, RunStatus::Stopped);
    assert!(run.result.is_none());
}

#[test]
fn check_names_a_missing_binary_before_a_run_exists() {
    let why = ClaudeDriver::default().check();
    assert!(why.is_none() || why.unwrap().contains("claude CLI is not on PATH"));
}

// a permission's input

#[test]
fn keeps_the_models_description_of_a_bash_call_and_the_command_itself() {
    let p = permission_ask(
        "Bash",
        &obj(json!({"command": "ls -la src", "description": "List the source folder"})),
        "/r",
    );
    assert_eq!(
        serde_json::to_value(PromptInput::Permission(p)).unwrap(),
        json!({"kind": "permission", "tool": "Bash", "title": "ls -la src", "detail": "ls -la src", "description": "List the source folder", "command": "ls -la src"})
    );
}

#[test]
fn names_the_file_a_file_tool_touches_made_absolute() {
    let h = "/home/someone";
    let p = |tool: &str, input: Value, cwd: &str| permission_ask_from(tool, &obj(input), cwd, h);
    assert_eq!(
        p(
            "Write",
            json!({"file_path": "/r/a.ts", "content": "x"}),
            "/r"
        )
        .paths,
        Some(vec!["/r/a.ts".into()])
    );
    assert_eq!(
        p("Grep", json!({"pattern": "x", "path": "src"}), "/r").paths,
        Some(vec!["/r/src".into()])
    );
    assert_eq!(
        p("Read", json!({"file_path": "~/.ssh/id_rsa"}), "/r").paths,
        Some(vec![format!("{h}/.ssh/id_rsa")])
    );
    assert_eq!(
        p("Read", json!({"file_path": "~"}), "/r").paths,
        Some(vec![h.to_string()])
    );
    assert_eq!(
        p("Read", json!({"file_path": "../x/../y"}), "/r/a").paths,
        Some(vec!["/r/y".into()])
    );
    let web = p(
        "WebFetch",
        json!({"url": "https://a.com", "prompt": "read"}),
        "/r",
    );
    assert!(web.paths.is_none() && web.description.is_none() && web.command.is_none());
}

#[test]
fn becomes_the_questions_the_browser_renders_anything_malformed_is_left_out() {
    let q = parse_questions(&obj(json!({"questions": [
        {"question": "Which?", "header": "Pick", "options": [{"label": "a", "description": "A"}, {"nope": 1}], "multiSelect": true},
        {"question": "No options", "options": []},
        "junk"
    ]})));
    assert_eq!(
        serde_json::to_value(&q).unwrap(),
        json!([{"question": "Which?", "header": "Pick", "options": [{"label": "a", "description": "A"}], "multiSelect": true}])
    );
    assert!(parse_questions(&Map::new()).is_empty());
}

#[test]
fn a_stage_run_reads_the_users_settings_only_never_the_seeds_claude() {
    let args = cli_args(&spec(|_| {}), &default_agent(), true);
    assert_eq!(args[at(&args, "--setting-sources") + 1], "user");
    let plain = cli_args(&spec(|_| {}), &default_agent(), false);
    assert_eq!(
        plain[at(&plain, "--setting-sources") + 1],
        "user,project,local"
    );
}

/// A process from bytes: stdout as given, stderr after a delay, an exit code.
fn canned(stdout: Vec<u8>, stderr: Option<(u64, String)>, code: i32) -> SpawnFn {
    Arc::new(move |_argv: &[String], _cwd: &str, _env: &Env| {
        let (tx, rx) = tokio::io::duplex(4096);
        if let Some((ms, text)) = stderr.clone() {
            tokio::spawn(async move {
                let mut tx = tx;
                tokio::time::sleep(Duration::from_millis(ms)).await;
                let _ = tx.write_all(text.as_bytes()).await;
            });
        } else {
            drop(tx);
        }
        Ok(Proc {
            stdin: Some(Box::pin(tokio::io::sink())),
            stdout: Some(Box::pin(std::io::Cursor::new(stdout.clone()))),
            stderr: Some(Box::pin(rx)),
            exited: Box::pin(async move { Some(code) }),
            kill: Arc::new(|| {}),
            fence_refusal: None,
        })
    })
}

#[tokio::test]
async fn waits_for_stderr_before_the_exit_so_the_runners_away_line_reaches_the_error() {
    let run: Run = serde_json::from_value(json!({
        "id": "r1", "repoId": "_incubator/coin", "action": "ask", "verb": "ask", "progress": "working",
        "expectsChange": false, "chat": false, "harness": "claude", "note": "", "status": "working",
        "startedAt": crate::types::now_ms(), "steps": [], "prompt": null
    }))
    .unwrap();
    let spawn = canned(
        vec![],
        Some((
            50,
            format!("{}: connect ENOENT\n", crate::driver::STAGE_AWAY),
        )),
        127,
    );
    let ctx = RunCtx::new(
        run,
        RunCtxInit {
            wire: None,
            cwd: "/w/_incubator/coin".into(),
            agent: agent(false),
            spec: DriveSpec {
                max_turns: 10,
                ..Default::default()
            },
            env: vec![],
            pass: None,
            stage: true,
            spawn: Some(spawn),
            track: None,
            label: "Claude Code".into(),
            remember: None,
        },
        RunCtxHooks::default(),
    );
    let driver = ClaudeDriver::new(ClaudeOptions {
        base_env: Some(clean_env()),
        ..Default::default()
    });
    driver.start(ctx.clone(), "go".into());
    let deadline = Instant::now() + Duration::from_secs(3);
    while ctx.status() == RunStatus::Working && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let run = ctx.run();
    assert_eq!(run.status, RunStatus::Failed);
    assert!(run.error.unwrap().contains(crate::driver::STAGE_AWAY));
}

#[tokio::test]
async fn the_checklist_follows_taskcreate_and_taskupdate() {
    let d = drive("propose", "do the thing", Opts::default());
    let w = d
        .until(
            |r| r.todos.as_ref().is_some_and(|t| !t.is_empty()),
            "the first todo",
        )
        .await;
    assert_eq!(
        serde_json::to_value(w.todos.unwrap()).unwrap(),
        json!([{"id": "1", "subject": "Read the code", "status": "pending", "active": "Reading the code"}])
    );
    let asked = d.until(waiting_proposal, "the proposal").await;
    d.answer(
        &Drive::prompt_id(&asked),
        RunAnswer::Approve { auto: false },
    );
    let run = d.until(done, "the end").await;
    assert_eq!(
        run.todos.unwrap()[0].status,
        crate::runtypes::TodoStatus::Completed
    );
}

#[tokio::test]
async fn a_subagents_own_taskcreate_never_reaches_the_checklist() {
    let d = drive("subtodo", "do the thing", Opts::default());
    let w = d
        .until(|r| r.status == RunStatus::Waiting, "the subagent's prompt")
        .await;
    let made = w
        .steps
        .iter()
        .find(|s| s.tool.as_ref().is_some_and(|t| t.name == "TaskCreate"))
        .unwrap();
    let agent = w
        .steps
        .iter()
        .find(|s| s.tool.as_ref().is_some_and(|t| t.name == "Agent"))
        .unwrap();
    assert_eq!(made.parent.as_deref(), Some(agent.id.as_str()));
    assert_eq!(made.tool.as_ref().unwrap().status, ToolStatus::Ok);
    assert!(w.todos.is_none());
    d.answer(&Drive::prompt_id(&w), RunAnswer::allow());
    let run = d.until(done, "the end").await;
    assert!(run.todos.is_none());
}

#[tokio::test]
async fn a_subagents_steps_carry_their_agent_step_as_parent() {
    let d = drive("async", "do the thing", Opts::default());
    let w = d
        .until(|r| r.status == RunStatus::Waiting, "the prompt")
        .await;
    let agent = w
        .steps
        .iter()
        .find(|s| s.tool.as_ref().is_some_and(|t| t.name == "Agent"))
        .unwrap();
    let child = w
        .steps
        .iter()
        .find(|s| s.tool.as_ref().is_some_and(|t| t.name == "Bash"))
        .unwrap();
    assert_eq!(child.parent.as_deref(), Some(agent.id.as_str()));
    assert!(agent.parent.is_none());
    d.answer(&Drive::prompt_id(&w), RunAnswer::allow());
    d.until(done, "the end").await;
}

#[tokio::test]
async fn wire_records_real_fake_driver_input_counts_and_stdout_before_folding() {
    let h = drive("job", "do the thing", Opts::default());
    h.until(|r| r.status == RunStatus::Waiting, "permission")
        .await;
    h.answer("p1", RunAnswer::allow());
    h.until(done, "end").await;
    let log = h.sent_until(eof).await;
    let wire = h.wire.lock().unwrap().clone();
    let ins: Vec<Value> = wire
        .iter()
        .filter(|(d, _)| d == "in")
        .map(|(_, l)| serde_json::from_str(l).unwrap())
        .collect();
    let out: Vec<Value> = wire
        .iter()
        .filter(|(d, _)| d == "out")
        .map(|(_, l)| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(ins[0]["type"], "user");
    assert!(ins.iter().any(|m| m["type"] == "control_response"));
    assert_eq!(
        (out[0]["type"].as_str(), out[0]["subtype"].as_str()),
        (Some("system"), Some("init"))
    );
    assert_eq!(out.last().unwrap()["type"], "result");
    let logged: Vec<Value> = log
        .into_iter()
        .filter(|m| !m.contains_key("argv") && !m.contains_key("eof"))
        .map(Value::Object)
        .collect();
    assert_eq!(ins.len(), logged.len());
    assert_eq!(ins, logged);
}

#[tokio::test]
async fn wire_includes_non_json_stdout_and_a_final_unterminated_result() {
    let result =
        json!({"type": "result", "subtype": "success", "result": "tail é", "num_turns": 1})
            .to_string();
    let bytes = format!("  chatter  \n{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"tail-session\"}}\n{result}").into_bytes();
    let before: Arc<StdMutex<Vec<Seen>>> = Arc::new(StdMutex::new(vec![]));
    let b = before.clone();
    let h = drive(
        "job",
        "hello",
        Opts {
            on_wire: Some(Arc::new(move |run: &Run, _l: &str| {
                b.lock().unwrap().push((
                    run.session.clone(),
                    run.result.as_ref().map(|r| r.text.clone()),
                ));
            })),
            spawn: Some(canned(bytes, None, 0)),
            ..Default::default()
        },
    );
    let run = h.until(done, "final flush").await;
    let outs: Vec<String> = h
        .wire
        .lock()
        .unwrap()
        .iter()
        .filter(|(d, _)| d == "out")
        .map(|(_, l)| l.clone())
        .collect();
    assert_eq!(
        outs,
        vec![
            "chatter".to_string(),
            r#"{"type":"system","subtype":"init","session_id":"tail-session"}"#.into(),
            result
        ]
    );
    assert_eq!(
        *before.lock().unwrap(),
        vec![
            (None, None),
            (None, None),
            (Some("tail-session".into()), None)
        ]
    );
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(run.session.as_deref(), Some("tail-session"));
    assert_eq!(run.result.unwrap().text, "tail é");
}

#[test]
fn cliargs_passes_a_claude_provider_as_this_machines_settings_file_except_to_a_stage() {
    let local = with(default_agent(), "provider", json!("local"));
    let args = cli_args(&spec(|_| {}), &local, false);
    let i = at(&args, "--settings");
    assert_eq!(
        args[i + 1],
        format!("{}/local.json", crate::store::providers_dir())
    );
    assert!(!cli_args(&spec(|_| {}), &default_agent(), false).contains(&"--settings".to_string()));
    assert!(!cli_args(&spec(|_| {}), &local, true).contains(&"--settings".to_string()));
}

// the stall watchdog's message

#[tokio::test]
async fn a_nudge_goes_down_stdin_into_the_jobs_turn_which_then_ends_none_once_the_run_is_over() {
    let d = drive("hang", "do the thing", Opts::default());
    d.until(
        |r| {
            r.steps
                .iter()
                .any(|s| s.kind == StepKind::Text && s.text.as_deref() == Some("looking"))
        },
        "the first word",
    )
    .await;
    assert!(!d.driver.holding());
    assert!(d.driver.nudge("wrap up now"));
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(run.result.unwrap().text, "wrapped up");
    assert_eq!(
        users(&d.sent()).last().map(String::as_str),
        Some("wrap up now")
    );
    assert!(!d.driver.nudge("again"));
}

#[tokio::test]
async fn a_nudge_the_turn_outran_is_not_a_second_turn_the_cli_is_stopped_the_moment_it_starts_one()
{
    let d = drive("latenudge", "do the thing", Opts::default());
    d.until(
        |r| {
            r.steps
                .iter()
                .any(|s| s.kind == StepKind::Text && s.text.as_deref() == Some("looking"))
        },
        "the first word",
    )
    .await;
    assert!(d.driver.nudge("wrap up now"));
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(run.result.as_ref().unwrap().text, "on my own");
    let deadline = Instant::now() + Duration::from_secs(4);
    while !d
        .sent()
        .iter()
        .any(|m| m.get("signal").and_then(Value::as_str) == Some("SIGTERM"))
    {
        assert!(Instant::now() < deadline, "the CLI was not stopped");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let run = d.ctx.run();
    assert_eq!(run.result.as_ref().unwrap().text, "on my own");
    assert!(
        !run.steps
            .iter()
            .any(|s| s.kind == StepKind::Text && s.text.as_deref() == Some("second"))
    );
    assert_eq!(*d.ended.lock().unwrap(), vec!["done".to_string()]);
}

#[tokio::test]
async fn a_result_held_for_a_background_subagent_is_holding_and_a_chat_takes_no_nudge() {
    let d = drive("quiet", "do the thing", Opts::default());
    let deadline = Instant::now() + Duration::from_secs(8);
    while !d.driver.holding() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the held result"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    d.driver.stop();
    d.until(done, "the stop").await;
    let chat = drive("chat", "do the thing", Opts::default());
    chat.until(|r| r.status == RunStatus::Idle, "the first reply")
        .await;
    assert!(!chat.driver.nudge("hello"));
    chat.driver.stop();
}

#[test]
fn a_run_with_canopys_tools_the_file_by_path_then_one_rule_list_that_names_them() {
    let args = cli_args(
        &spec(|s| {
            s.allowed_tools = vec!["Read".into(), "Grep".into()];
            s.mcp_config = Some("/c/runs/r1/mcp.json".into());
            s.canopy = true;
        }),
        &default_agent(),
        false,
    );
    let i = at(&args, "--mcp-config");
    assert_eq!(args[i + 1], "/c/runs/r1/mcp.json");
    assert_eq!(args[i + 2], "--allowedTools");
    assert_eq!(args[i + 3], "Read,Grep,mcp__canopy__*");
    assert_eq!(args.iter().filter(|a| *a == "--allowedTools").count(), 1);
    assert!(args.contains(&"--strict-mcp-config".to_string()));
}

#[test]
fn with_no_tools_the_command_line_is_as_it_was_even_when_the_settings_ask_for_them() {
    let args = cli_args(
        &spec(|s| s.allowed_tools = vec!["Read".into()]),
        &with(default_agent(), "canopyTools", json!(true)),
        false,
    );
    assert!(!args.contains(&"--mcp-config".to_string()));
    assert_eq!(args[at(&args, "--allowedTools") + 1], "Read");
}

#[test]
fn a_run_with_tools_and_no_rules_of_its_own_still_names_them() {
    let args = cli_args(
        &spec(|s| {
            s.mcp_config = Some("/m.json".into());
            s.canopy = true;
        }),
        &default_agent(),
        false,
    );
    assert_eq!(args[at(&args, "--mcp-config") + 2], "--allowedTools");
    assert_eq!(args[at(&args, "--allowedTools") + 1], "mcp__canopy__*");
}

#[tokio::test]
async fn canopys_own_tool_call_folds_into_a_step_like_any_other() {
    let d = drive("canopytool", "do the thing", Opts::default());
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    let t = run
        .steps
        .iter()
        .find_map(|s| {
            s.tool
                .as_ref()
                .filter(|t| t.name == "mcp__canopy__canopy_status")
        })
        .unwrap();
    assert_eq!(t.status, ToolStatus::Ok);
    assert_eq!(t.output.as_deref(), Some("app  main"));
}

// a loadout server that did not start (FR-065)

#[test]
fn serversdown_names_each_wanted_server_that_is_not_connected() {
    let init = obj(
        json!({"mcp_servers": [{"name": "pdfcraft", "status": "connected"}, {"name": "executor", "status": "failed"}]}),
    );
    assert_eq!(
        servers_down(
            &init,
            &["pdfcraft".into(), "executor".into(), "wiki-memory".into()]
        ),
        vec!["executor (failed)", "wiki-memory (absent)"]
    );
    assert!(servers_down(&Map::new(), &[]).is_empty());
}

#[tokio::test]
async fn a_run_whose_loadout_server_failed_ends_failed_naming_it() {
    let d = drive(
        "chat",
        "hi",
        Opts {
            servers: Some(vec!["executor".into()]),
            env: vec![(
                "FAKE_CLAUDE_MCP",
                json!([{"name": "executor", "status": "failed"}]).to_string(),
            )],
            ..Default::default()
        },
    );
    let run = d
        .until(|r| r.status == RunStatus::Failed, "the failed run")
        .await;
    assert!(
        run.error
            .unwrap()
            .contains("a loadout server did not start here: executor (failed)")
    );
}

#[tokio::test]
async fn a_run_whose_loadout_servers_connected_goes_on() {
    let d = drive(
        "chat",
        "hi",
        Opts {
            servers: Some(vec!["executor".into()]),
            env: vec![(
                "FAKE_CLAUDE_MCP",
                json!([{"name": "executor", "status": "connected"}]).to_string(),
            )],
            ..Default::default()
        },
    );
    d.until(|r| r.status == RunStatus::Idle, "the chat's first answer")
        .await;
    d.end_chat();
    d.until(done, "the end").await;
}

#[tokio::test]
async fn only_the_first_init_is_checked_a_later_init_with_no_servers_never_ends_the_run() {
    let d = drive(
        "steer",
        "hello",
        Opts {
            chat: Some(true),
            servers: Some(vec!["executor".into()]),
            env: vec![
                ("FAKE_STEER_MS", "300".into()),
                (
                    "FAKE_CLAUDE_MCP",
                    json!([{"name": "executor", "status": "connected"}]).to_string(),
                ),
            ],
            ..Default::default()
        },
    );
    d.until(|r| says(r, "working on: hello"), "the reply").await;
    d.driver.steer("and one more thing");
    let run = d
        .until(
            |r| {
                r.status == RunStatus::Idle
                    && r.result.as_ref().is_some_and(|x| x.text == "reply 2")
            },
            "the steer's reply",
        )
        .await;
    assert!(run.error.is_none());
    d.end_chat();
    d.until(done, "the end").await;
}

// a person steering a Claude run (FR-066)

#[test]
fn cliargs_asks_the_cli_to_echo_each_message_it_takes() {
    assert!(
        cli_args(&spec(|_| {}), &default_agent(), false)
            .contains(&"--replay-user-messages".to_string())
    );
}

#[tokio::test]
async fn a_steer_the_cli_takes_into_the_turn_the_run_ends_on_that_turns_result_and_no_echo_is_a_step()
 {
    let d = drive(
        "steer",
        "build it",
        Opts {
            env: vec![
                ("FAKE_STEER_TAKE", "mid".into()),
                ("FAKE_STEER_MS", "400".into()),
            ],
            ..Default::default()
        },
    );
    d.until(|r| says(r, "working on: build it"), "the turn")
        .await;
    assert!(d.driver.steer("use bun"));
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(run.result.as_ref().unwrap().text, "reply 1 (took use bun)");
    assert_eq!(users(&d.sent()), vec!["build it", "use bun"]);
    assert!(!run.steps.iter().any(|s| s.kind == StepKind::User));
    assert_eq!(
        texts(&run),
        vec!["working on: build it", "reply 1 (took use bun)"]
    );
}

#[tokio::test]
async fn a_steer_that_misses_the_turn_runs_as_the_next_one_and_the_job_goes_on_through_it() {
    let d = drive(
        "steer",
        "build it",
        Opts {
            env: vec![("FAKE_STEER_MS", "300".into())],
            ..Default::default()
        },
    );
    d.until(|r| says(r, "working on: build it"), "the turn")
        .await;
    assert!(d.driver.steer("then test it"));
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    let r = run.result.as_ref().unwrap();
    assert_eq!(
        (r.text.as_str(), r.turns, r.cost_usd),
        ("reply 2", 2.0, Some(0.02))
    );
    assert_eq!(
        texts(&run),
        vec![
            "working on: build it",
            "reply 1",
            "working on: then test it",
            "reply 2"
        ]
    );
}

#[tokio::test]
async fn a_chat_steered_while_it_replies_stays_at_work_through_the_steers_turn_then_waits() {
    let statuses = Arc::new(StdMutex::new(Vec::<String>::new()));
    let s = statuses.clone();
    let d = drive(
        "steer",
        "hello",
        Opts {
            chat: Some(true),
            env: vec![("FAKE_STEER_MS", "300".into())],
            emit: Some(Arc::new(move |r: &Run| {
                s.lock().unwrap().push(r.status.word().into())
            })),
            ..Default::default()
        },
    );
    d.until(|r| says(r, "working on: hello"), "the reply").await;
    d.driver.steer("and one more thing");
    d.until(
        |r| r.status == RunStatus::Idle && r.result.as_ref().is_some_and(|x| x.text == "reply 2"),
        "the steer's reply",
    )
    .await;
    let list = statuses.lock().unwrap().clone();
    let last = list.iter().rposition(|x| x == "idle").unwrap();
    assert!(!list[..last].contains(&"idle".to_string()));
    d.end_chat();
    d.until(done, "the end").await;
}

#[tokio::test]
async fn an_interrupt_stops_a_chats_reply_it_waits_again_with_no_failure_said_and_no_marker_as_a_step()
 {
    let d = drive(
        "steer",
        "hello",
        Opts {
            chat: Some(true),
            env: vec![
                ("FAKE_STEER_MS", "5000".into()),
                ("FAKE_STEER_NEXT_MS", "100".into()),
            ],
            ..Default::default()
        },
    );
    d.until(|r| says(r, "working on: hello"), "the reply").await;
    assert!(d.driver.interrupt());
    let run = d.until(|r| r.status == RunStatus::Idle, "the stop").await;
    assert!(run.error.is_none());
    assert!(!run.steps.iter().any(|s| s.kind == StepKind::Note));
    assert!(!run.steps.iter().any(|s| {
        s.text
            .as_deref()
            .is_some_and(|t| t.contains("Request interrupted"))
    }));
    assert!(
        d.sent().iter().any(
            |m| m.get("type").and_then(Value::as_str) == Some("control_request")
                && m["request"]["subtype"] == "interrupt"
        )
    );
    d.ctx.lock().run.status = RunStatus::Working;
    d.driver.say("again".into());
    d.until(
        |r| r.status == RunStatus::Idle && r.result.as_ref().is_some_and(|x| x.text == "reply 2"),
        "the next reply",
    )
    .await;
    d.end_chat();
    d.until(done, "the end").await;
}

#[tokio::test]
async fn an_interrupt_with_a_message_behind_it_redirects_a_job_the_turn_stops_and_the_message_runs_to_the_jobs_end()
 {
    let d = drive(
        "steer",
        "build it",
        Opts {
            env: vec![
                ("FAKE_STEER_MS", "5000".into()),
                ("FAKE_STEER_NEXT_MS", "100".into()),
            ],
            ..Default::default()
        },
    );
    d.until(|r| says(r, "working on: build it"), "the turn")
        .await;
    assert!(d.driver.interrupt());
    assert!(d.driver.steer("do the other thing"));
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert!(run.error.is_none());
    assert!(texts(&run).contains(&"working on: do the other thing".to_string()));
}

#[tokio::test]
async fn every_turn_counts_a_steer_then_a_stop_with_another_behind_it_is_three_turns() {
    let d = drive(
        "steer",
        "build it",
        Opts {
            env: vec![
                ("FAKE_STEER_MS", "5000".into()),
                ("FAKE_STEER_NEXT_MS", "100".into()),
            ],
            ..Default::default()
        },
    );
    d.until(|r| says(r, "working on: build it"), "the turn")
        .await;
    d.driver.steer("use bun");
    tokio::time::sleep(Duration::from_millis(50)).await;
    d.driver.interrupt();
    d.driver.steer("stop that");
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    let r = run.result.unwrap();
    assert_eq!((r.turns, r.cost_usd), (3.0, Some(0.03)));
}

#[tokio::test]
async fn a_job_interrupted_with_nothing_to_go_on_with_fails_as_interrupted() {
    let d = drive(
        "steer",
        "build it",
        Opts {
            env: vec![("FAKE_STEER_MS", "5000".into())],
            ..Default::default()
        },
    );
    d.until(|r| says(r, "working on: build it"), "the turn")
        .await;
    d.driver.interrupt();
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.error.as_deref(), Some("interrupted"));
}

#[tokio::test]
async fn the_turn_a_steer_starts_is_a_turn_like_any_other_no_hold_for_the_watchdog_and_stop_and_send_stops_it()
 {
    let d = drive(
        "steer",
        "build it",
        Opts {
            env: vec![
                ("FAKE_STEER_MS", "300".into()),
                ("FAKE_STEER_NEXT_MS", "1000".into()),
            ],
            ..Default::default()
        },
    );
    d.until(|r| says(r, "working on: build it"), "the turn")
        .await;
    d.driver.steer("use bun");
    d.until(|r| says(r, "working on: use bun"), "the steered turn")
        .await;
    assert!(!d.driver.holding());
    assert!(d.driver.interrupt());
    assert!(d.driver.steer("then test it"));
    let run = d.until(done, "the end").await;
    assert_eq!((run.status, run.error.clone()), (RunStatus::Done, None));
    assert_eq!(
        texts(&run),
        vec![
            "working on: build it",
            "reply 1",
            "working on: use bun",
            "working on: then test it",
            "reply 3"
        ]
    );
    let r = run.result.unwrap();
    assert_eq!(
        (r.text.as_str(), r.turns, r.cost_usd),
        ("reply 3", 3.0, Some(0.03))
    );
}

#[tokio::test]
async fn the_turn_a_subagents_end_wakes_is_stopped_like_any_other_no_hold_and_its_result_no_failure()
 {
    let d = drive(
        "steer",
        "hello",
        Opts {
            chat: Some(true),
            env: vec![
                ("FAKE_STEER_MS", "100".into()),
                ("FAKE_STEER_NEXT_MS", "5000".into()),
                ("FAKE_STEER_AGENT_MS", "300".into()),
                ("FAKE_STEER_AGENT_END", "wake".into()),
            ],
            ..Default::default()
        },
    );
    d.until(
        |r| says(r, "working on: the subagent's results"),
        "the woken turn",
    )
    .await;
    assert!(!d.driver.holding());
    assert!(d.driver.interrupt());
    let run = d.until(|r| r.status == RunStatus::Idle, "the stop").await;
    assert!(run.error.is_none());
    assert!(!run.steps.iter().any(|s| s.kind == StepKind::Note));
    assert_eq!(run.result.unwrap().turns, 2.0);
    d.end_chat();
    d.until(done, "the end").await;
}

#[tokio::test]
async fn a_chat_stopped_while_a_background_subagent_runs_waits_again_with_nothing_said_failed_though_the_subagents_end_wakes_no_turn()
 {
    let d = drive(
        "steer",
        "hello",
        Opts {
            chat: Some(true),
            held_grace_ms: Some(50),
            env: vec![
                ("FAKE_STEER_MS", "5000".into()),
                ("FAKE_STEER_AGENT_MS", "300".into()),
            ],
            ..Default::default()
        },
    );
    let deadline = Instant::now() + Duration::from_secs(8);
    while !d.driver.holding() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the subagent"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(d.driver.interrupt());
    let run = d.until(|r| r.status == RunStatus::Idle, "the stop").await;
    assert!(run.error.is_none());
    assert!(!run.steps.iter().any(|s| s.kind == StepKind::Note));
    d.end_chat();
    d.until(done, "the end").await;
}

async fn stopped_while_subagent(end: &str) {
    let d = drive(
        "steer",
        "build it",
        Opts {
            held_grace_ms: Some(if end == "quiet" { 50 } else { 60_000 }),
            env: vec![
                ("FAKE_STEER_MS", "5000".into()),
                ("FAKE_STEER_AGENT_MS", "300".into()),
                ("FAKE_STEER_AGENT_END", end.into()),
            ],
            ..Default::default()
        },
    );
    let deadline = Instant::now() + Duration::from_secs(8);
    while !d.driver.holding() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the subagent"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(d.driver.interrupt());
    let run = d.until(done, "the end").await;
    assert_eq!(
        (run.status, run.error.as_deref()),
        (RunStatus::Failed, Some("interrupted"))
    );
}

#[tokio::test]
async fn a_job_stopped_while_a_background_subagent_runs_ends_interrupted_when_the_subagents_end_wakes_no_turn()
 {
    stopped_while_subagent("quiet").await;
}

#[tokio::test]
async fn a_job_stopped_while_a_background_subagent_runs_ends_interrupted_when_the_cli_exits_with_that_result_held()
 {
    stopped_while_subagent("exit").await;
}

#[tokio::test]
async fn a_steer_the_cli_never_takes_holds_the_result_only_for_the_steers_grace() {
    let d = drive(
        "steer",
        "build it",
        Opts {
            env: vec![
                ("FAKE_STEER_SILENT", "1".into()),
                ("FAKE_STEER_MS", "200".into()),
            ],
            steer_grace_ms: Some(250),
            ..Default::default()
        },
    );
    d.until(|r| says(r, "working on: build it"), "the turn")
        .await;
    d.driver.steer("lost words");
    let t0 = Instant::now();
    d.until(|r| r.result.is_some() || done(r), "the result")
        .await;
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(run.result.unwrap().text, "reply 1");
    assert!(t0.elapsed() >= Duration::from_millis(150));
}

#[tokio::test]
async fn no_steer_and_no_interrupt_once_a_jobs_result_has_ended_it() {
    let d = drive(
        "steer",
        "build it",
        Opts {
            env: vec![("FAKE_STEER_MS", "50".into())],
            ..Default::default()
        },
    );
    let run = d.until(done, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert!(!d.driver.steer("too late"));
    assert!(!d.driver.interrupt());
}

#[test]
fn a_runs_own_settings_file_is_the_one_settings_provider_or_not() {
    let argv = cli_args(
        &spec(|s| s.settings = Some("/c/run-tools/r1.settings.json".into())),
        &with(default_agent(), "provider", json!("local")),
        false,
    );
    assert_eq!(argv.iter().filter(|a| *a == "--settings").count(), 1);
    assert_eq!(
        argv[at(&argv, "--settings") + 1],
        "/c/run-tools/r1.settings.json"
    );
}

#[test]
fn each_loadout_server_is_allowed_by_its_own_rule() {
    let argv = cli_args(
        &spec(|s| {
            s.allowed_tools = vec!["Read".into()];
            s.mcp_config = Some("/c/m.json".into());
            s.canopy = true;
            s.servers = Some(vec!["pdfcraft".into(), "wiki-memory".into()]);
        }),
        &default_agent(),
        false,
    );
    assert_eq!(
        argv[at(&argv, "--allowedTools") + 1],
        "Read,mcp__canopy__*,mcp__pdfcraft__*,mcp__wiki-memory__*"
    );
}

#[test]
fn a_loadouts_mcp_json_without_canopys_server_allows_no_canopy_tool() {
    let argv = cli_args(
        &spec(|s| {
            s.allowed_tools = vec!["Read".into()];
            s.mcp_config = Some("/c/m.json".into());
            s.servers = Some(vec!["pdfcraft".into()]);
        }),
        &default_agent(),
        false,
    );
    assert_eq!(
        argv[at(&argv, "--allowedTools") + 1],
        "Read,mcp__pdfcraft__*"
    );
}

#[test]
fn a_routes_extra_flags_never_replace_the_runs_own_settings_file_the_runs_comes_last() {
    let argv = cli_args(
        &spec(|s| s.settings = Some("/c/run-tools/r1.settings.json".into())),
        &with(
            default_agent(),
            "extra",
            json!("--settings /x/route.json --add-dir /x"),
        ),
        false,
    );
    let last = argv.iter().rposition(|a| a == "--settings").unwrap();
    assert_eq!(argv[last + 1], "/c/run-tools/r1.settings.json");
    assert!(last > at(&argv, "/x/route.json"));
}

#[tokio::test]
async fn init_slash_commands_feed_note_cli_commands() {
    let d = drive("chat", "hi", Opts::default());
    d.until(|r| r.status == RunStatus::Idle, "the chat's first answer")
        .await;
    let names: Vec<String> = crate::mentions::builtin_mentions()
        .into_iter()
        .filter(|m| m.harness == "claude")
        .map(|m| m.name)
        .collect();
    assert_eq!(
        names,
        vec!["compact", "clear", "init", "code-review", "simplify"]
    );
    d.end_chat();
    d.until(done, "the end").await;
}
