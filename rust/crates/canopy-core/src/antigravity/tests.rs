//! antigravity.test.ts, test by test: the command line, then the driver
//! against the stand-in `agy acp` (`src/core/testdata/fake-agy-acp.ts`,
//! run by bun) with the runner's half played by `RunCtx`, under a clean
//! env with a scratch HOME. The fold's cases are in acpfold.rs; the
//! shell's flags ("a shell takes agy's own --model ...") are harness.rs's,
//! ported with it.

use super::*;
use crate::driver::{RunCtxHooks, RunCtxInit};
use crate::runtypes::{Run, RunStatus, StepKind, WireDir};
use crate::testfake::{DrainProbe, bun_binary, testdata};
use std::time::Instant;

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn ask_mode_passes_no_permission_flag_yolo_skips_them_dirs_ride_as_add_dir() {
    assert_eq!(
        antigravity_args(&DriveSpec::default(), false),
        strings(&["acp"])
    );
    let spec = DriveSpec {
        add_dirs: Some(strings(&["/a", "/b"])),
        ..Default::default()
    };
    assert_eq!(
        antigravity_args(&spec, true),
        strings(&[
            "acp",
            "--dangerously-skip-permissions",
            "--add-dir",
            "/a",
            "--add-dir",
            "/b"
        ])
    );
}

#[test]
fn a_shell_takes_agys_own_model_effort_and_conversation_and_no_mode_in_ask() {
    use crate::harness::{agent_args, resume_argv};
    let shell = |pairs: Value| {
        let mut a = json!({"harness": "antigravity", "model": "default", "effort": "default", "yolo": false, "extra": ""});
        for (k, v) in pairs.as_object().unwrap() {
            a[k] = v.clone();
        }
        a
    };
    assert!(agent_args(&shell(json!({})), &[], None, &[]).is_empty());
    assert_eq!(
        agent_args(&shell(json!({"yolo": true})), &[], None, &[]),
        strings(&["--dangerously-skip-permissions"])
    );
    assert_eq!(
        agent_args(
            &shell(json!({"model": "gemini-4-neon-high"})),
            &[],
            None,
            &[]
        ),
        strings(&["--model", "gemini-4-neon-high"])
    );
    assert_eq!(
        agent_args(&shell(json!({"effort": "xhigh"})), &[], None, &[]),
        strings(&["--effort", "xhigh"])
    );
    assert_eq!(
        resume_argv(&shell(json!({})), &[], None, "abc", &[]),
        strings(&["agy", "--conversation", "abc"])
    );
}

#[derive(Default)]
struct Opts {
    chat: bool,
    agent: Vec<(&'static str, Value)>,
    resume: Option<&'static str>,
    grace_ms: Option<u64>,
    unattended: Option<&'static str>,
    /// the driver's `drained`, and the wire's count of agy's lines
    probe: Option<DrainProbe>,
    /// canopy's framing, taken apart from the first message
    framing: Option<&'static str>,
}

struct Drive {
    ctx: Arc<RunCtx>,
    driver: AntigravityDriver,
    log: String,
    _dir: tempfile::TempDir,
}

fn ended(r: &Run) -> bool {
    r.status.terminal()
}

impl Drive {
    async fn until(&self, pred: impl Fn(&Run) -> bool, what: &str) -> Run {
        let deadline = Instant::now() + Duration::from_millis(8_000);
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

    fn answer(&self, id: &str, a: RunAnswer) {
        self.ctx.answer(id, a).unwrap();
    }
}

fn drive(scenario: Value, o: Opts) -> Drive {
    let dir = tempfile::Builder::new()
        .prefix("canopy-agy-")
        .tempdir()
        .unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let scenario_path = dir.path().join("scenario.json");
    std::fs::write(&scenario_path, scenario.to_string()).unwrap();
    let log = dir.path().join("log.jsonl").to_string_lossy().into_owned();
    let chat = o.chat;
    let run: Run = serde_json::from_value(json!({
        "id": "r1", "repoId": "repo", "action": if chat { "chat" } else { "ask" },
        "verb": if chat { "chat" } else { "ask" }, "progress": "working", "expectsChange": false,
        "chat": chat, "harness": "antigravity", "note": "", "status": "working",
        "startedAt": crate::types::now_ms(), "steps": [], "prompt": null
    }))
    .unwrap();
    let mut agent = json!({"harness": "antigravity", "model": "default", "effort": "default", "yolo": false, "extra": ""});
    for (k, v) in &o.agent {
        agent[*k] = v.clone();
    }
    let ctx = RunCtx::new(
        run,
        RunCtxInit {
            wire: Some({
                let probe = o.probe.clone();
                Arc::new(move |d: WireDir, _l: &str| {
                    if let Some(p) = &probe {
                        p.tap(d);
                    }
                })
            }),
            cwd: repo.to_string_lossy().into_owned(),
            agent,
            spec: DriveSpec {
                allowed_tools: vec![],
                max_turns: 10,
                resume: o.resume.map(String::from),
                unattended: o.unattended.map(String::from),
                ..Default::default()
            },
            env: vec![
                (
                    "FAKE_AGY_SCENARIO".into(),
                    scenario_path.to_string_lossy().into_owned(),
                ),
                ("FAKE_AGY_LOG".into(), log.clone()),
            ],
            pass: None,
            stage: false,
            spawn: None,
            track: None,
            label: "Antigravity".into(),
            remember: None,
        },
        RunCtxHooks::default(),
    );
    let driver = AntigravityDriver::new(AntigravityOptions {
        command: Some(vec![bun_binary(), testdata("fake-agy-acp.ts")]),
        grace_ms: Some(o.grace_ms.unwrap_or(3_000)),
        base_env: Some(vec![
            ("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into()),
            ("HOME".into(), home.to_string_lossy().into_owned()),
        ]),
        drained: o.probe.as_ref().map(DrainProbe::drained),
        ..Default::default()
    });
    if let Some(f) = o.framing {
        assert!(driver.frame(f.into()));
    }
    driver.start(ctx.clone(), "do the thing".into());
    Drive {
        ctx,
        driver,
        log,
        _dir: dir,
    }
}

fn requests(log: &[Map<String, Value>], method: &str) -> Vec<Map<String, Value>> {
    log.iter()
        .filter(|m| m.get("method").and_then(Value::as_str) == Some(method))
        .cloned()
        .collect()
}

fn result_of(log: &[Map<String, Value>], id: &str) -> Option<Value> {
    log.iter()
        .find(|m| m.get("id") == Some(&json!(id)) && !m.contains_key("method"))
        .and_then(|m| m.get("result").cloned())
}

fn text(t: &str) -> Value {
    json!({"update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": t}}})
}

fn permission_with(options: Value) -> Value {
    json!({"permission": {
        "toolCall": {"toolCallId": "c1", "name": "run_command", "kind": "execute", "status": "pending", "title": "git push", "rawInput": {"CommandLine": "git push"}},
        "options": options,
    }})
}

fn permission() -> Value {
    permission_with(json!([
        {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
        {"optionId": "deny", "name": "Deny", "kind": "reject_once"},
    ]))
}

fn prompt_text(m: &Map<String, Value>) -> String {
    m["params"]["prompt"][0]["text"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

fn usage(total: i64) -> Value {
    json!({"inputTokens": total - 10, "outputTokens": 10, "totalTokens": total})
}

#[tokio::test]
async fn a_first_message_that_is_a_command_comes_first_with_the_framing_after_it() {
    let d = drive(
        json!({"turns": [[text("one"), {"stop": "end_turn"}], [text("two"), {"stop": "end_turn"}]]}),
        Opts {
            chat: true,
            framing: Some("You are in canopy."),
            ..Default::default()
        },
    );
    let replied = |what: &'static str| {
        move |r: &Run| {
            r.status == RunStatus::Idle && r.result.as_ref().is_some_and(|x| x.text == what)
        }
    };
    d.until(replied("one"), "the first reply").await;
    d.ctx.lock().run.status = RunStatus::Working;
    d.driver.say("go on".into());
    d.until(replied("two"), "the second").await;
    let prompts = requests(&d.sent(), "session/prompt");
    assert_eq!(
        prompts[0]["params"]["prompt"],
        json!([
            { "type": "text", "text": "do the thing" },
            { "type": "text", "text": "\n\nYou are in canopy." },
        ])
    );
    assert_eq!(
        prompts[1]["params"]["prompt"],
        json!([{ "type": "text", "text": "go on" }])
    );
}

#[test]
fn a_picture_goes_inside_the_message_and_its_bytes_stay_out_of_the_log() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r-1-a.png").to_string_lossy().into_owned();
    let gone = dir.path().join("r-2-b.png").to_string_lossy().into_owned();
    std::fs::write(&path, vec![7u8; 6000]).unwrap();
    let sent = format!("look\n\n@{path}\n@{gone}");
    let blocks = prompt_blocks(&sent, None, &[(path, "image/png"), (gone, "image/png")]);
    assert_eq!(blocks.as_array().unwrap().len(), 2, "one is gone");
    assert_eq!(blocks[0], json!({ "type": "text", "text": sent }));
    assert_eq!(blocks[1]["mimeType"], "image/png");
    assert!(blocks[1]["data"].as_str().unwrap().starts_with("BwcH"));

    let line = crate::js::stringify(&json!({
        "id": 3, "method": "session/prompt", "params": { "sessionId": "s", "prompt": blocks }
    }));
    let kept: Value = serde_json::from_str(&without_pictures(&line)).unwrap();
    assert_eq!(kept["params"]["prompt"][0]["text"], json!(sent));
    assert_eq!(kept["params"]["prompt"][1]["data"], "");
    assert_eq!(without_pictures(r#"{"id":1}"#), r#"{"id":1}"#);
}

#[tokio::test]
async fn opens_a_session_sets_the_model_and_thinking_level_and_ends_a_job_on_the_turns_answer() {
    let usage =
        json!({"inputTokens": 100, "outputTokens": 20, "thoughtTokens": 5, "totalTokens": 120});
    let d = drive(
        json!({"turns": [[text("Hel"), text("lo."), {"stop": "end_turn", "usage": usage}]]}),
        Opts {
            agent: vec![
                ("model", json!("gemini-4-neon")),
                ("effort", json!("xhigh")),
            ],
            ..Default::default()
        },
    );
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(run.session.as_deref(), Some("agy-1"));
    let result = run.result.unwrap();
    assert_eq!(result.text, "Hello.");
    assert_eq!(result.turns, 1.0);
    assert_eq!(result.model.as_deref(), Some("gemini-4-neon"));
    let t = result.tokens.unwrap();
    assert_eq!(
        (t.input, t.output, t.reasoning, t.total),
        (100.0, 20.0, 5.0, 120.0)
    );
    let log = d.sent();
    assert_eq!(log[0]["argv"], json!(["acp"]));
    assert_eq!(requests(&log, "initialize")[0]["jsonrpc"], json!("2.0"));
    let sets: Vec<Value> = requests(&log, "session/set_config_option")
        .iter()
        .map(|m| m["params"].clone())
        .collect();
    assert_eq!(
        sets,
        [
            json!({"sessionId": "agy-1", "configId": "model", "value": "gemini-4-neon"}),
            json!({"sessionId": "agy-1", "configId": "thought_level", "value": "xhigh"}),
        ]
    );
}

/// Not a TypeScript test: the TypeScript's hooks run in place as each line
/// is handled, so the driver waits on `drained` after each line of agy's
/// before it reads the next, the wait settling before the next is tapped.
#[tokio::test]
async fn the_driver_waits_on_drained_after_each_line_agy_sends() {
    let probe = DrainProbe::default();
    let d = drive(
        json!({"turns": [[text("Hel"), text("lo."), {"stop": "end_turn"}]]}),
        Opts {
            probe: Some(probe.clone()),
            ..Default::default()
        },
    );
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    probe.waited_after_each_line().await;
}

#[tokio::test]
async fn a_model_id_from_agy_models_level_included_goes_to_the_model_option_as_it_is() {
    let d = drive(
        json!({}),
        Opts {
            agent: vec![("model", json!("gemini-4-neon-high"))],
            ..Default::default()
        },
    );
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    let set = &requests(&d.sent(), "session/set_config_option")[0]["params"];
    assert_eq!(
        (&set["configId"], &set["value"]),
        (&json!("model"), &json!("gemini-4-neon-high"))
    );
}

#[tokio::test]
async fn a_model_agy_does_not_offer_fails_the_run_in_words_before_any_prompt() {
    let d = drive(
        json!({}),
        Opts {
            agent: vec![("model", json!("gpt-x"))],
            ..Default::default()
        },
    );
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Failed);
    assert!(
        run.error
            .unwrap()
            .contains("does not offer model \"gpt-x\"")
    );
    assert!(requests(&d.sent(), "session/prompt").is_empty());
}

#[tokio::test]
async fn signed_out_the_run_says_how_to_sign_in() {
    let d = drive(json!({"auth": false}), Opts::default());
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Failed);
    assert!(run.error.unwrap().contains("agy acp --login"));
}

#[tokio::test]
async fn allow_goes_back_as_allow_once_even_after_allow_all() {
    let d = drive(
        json!({"turns": [[permission(), text("pushed"), {"stop": "end_turn"}]]}),
        Opts::default(),
    );
    let run = d
        .until(|r| r.status == RunStatus::Waiting, "the prompt")
        .await;
    let PromptInput::Permission(p) = run.prompt.unwrap().ask else {
        panic!("a permission")
    };
    assert_eq!(
        (p.tool.as_str(), p.command.as_deref(), p.detail.as_str()),
        ("Bash", Some("git push"), "git push")
    );
    d.answer("p1", RunAnswer::AllowAll);
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(
        result_of(&d.sent(), "1"),
        Some(json!({"outcome": {"outcome": "selected", "optionId": "allow"}}))
    );
}

#[tokio::test]
async fn deny_goes_back_as_reject_once_and_with_no_reject_on_offer_as_cancelled() {
    let d = drive(
        json!({"turns": [[
            permission(),
            permission_with(json!([{"optionId": "ok", "name": "Allow", "kind": "allow_once"}])),
            {"stop": "end_turn"},
        ]]}),
        Opts::default(),
    );
    d.until(|r| r.status == RunStatus::Waiting, "the first prompt")
        .await;
    d.answer("p1", RunAnswer::deny());
    d.until(
        |r| r.status == RunStatus::Waiting && r.prompt.as_ref().is_some_and(|p| p.id == "p2"),
        "the second prompt",
    )
    .await;
    d.answer("p2", RunAnswer::deny());
    d.until(ended, "the end").await;
    let log = d.sent();
    assert_eq!(
        result_of(&log, "1"),
        Some(json!({"outcome": {"outcome": "selected", "optionId": "deny"}}))
    );
    assert_eq!(
        result_of(&log, "2"),
        Some(json!({"outcome": {"outcome": "cancelled"}}))
    );
    // a deny with no reason has nothing more to tell agy
    assert_eq!(requests(&log, "session/prompt").len(), 1);
}

#[tokio::test]
async fn a_denys_reason_reaches_agy_as_the_next_message_and_the_job_ends_on_agys_answer_to_it() {
    let d = drive(
        json!({"turns": [
            [permission(), {"stop": "end_turn", "usage": usage(100)}],
            [text("fine, just hi"), {"stop": "end_turn", "usage": usage(50)}],
        ]}),
        Opts::default(),
    );
    d.until(|r| r.status == RunStatus::Waiting, "the prompt")
        .await;
    d.answer("p1", RunAnswer::deny_with("No pushing; just say hi."));
    let run = d.until(ended, "the end").await;
    let prompts = requests(&d.sent(), "session/prompt");
    assert_eq!(prompts.len(), 2);
    assert_eq!(
        prompt_text(&prompts[1]),
        "git push was declined: No pushing; just say hi."
    );
    assert_eq!(run.status, RunStatus::Done);
    let result = run.result.clone().unwrap();
    assert_eq!((result.text.as_str(), result.turns), ("fine, just hi", 2.0));
    assert_eq!(result.tokens.map(|t| t.total), Some(150.0));
    assert!(run.steps.iter().any(|s| s.kind == StepKind::Note
        && s.text.as_deref() == Some("told Antigravity why: No pushing; just say hi.")));
}

#[tokio::test]
async fn a_chats_deny_reason_goes_on_before_the_chat_waits_for_the_person() {
    let d = drive(
        json!({"turns": [[permission(), {"stop": "end_turn"}], [text("understood"), {"stop": "end_turn"}]]}),
        Opts {
            chat: true,
            ..Default::default()
        },
    );
    d.until(|r| r.status == RunStatus::Waiting, "the prompt")
        .await;
    d.answer("p1", RunAnswer::deny_with("not now"));
    let run = d
        .until(
            |r| {
                r.status == RunStatus::Idle
                    && r.result.as_ref().is_some_and(|x| x.text == "understood")
            },
            "the chat's turn",
        )
        .await;
    assert_eq!(requests(&d.sent(), "session/prompt").len(), 2);
    assert_eq!(run.result.unwrap().turns, 2.0);
}

#[tokio::test]
async fn an_unattended_runs_fixed_reason_reaches_agy_once_not_after_every_deny() {
    let d = drive(
        json!({"turns": [
            [permission(), {"stop": "end_turn"}],
            [permission(), {"stop": "end_turn"}],
            [text("never sent"), {"stop": "end_turn"}],
        ]}),
        Opts {
            unattended: Some("No one answers this run."),
            ..Default::default()
        },
    );
    let run = d.until(ended, "the end").await;
    let prompts = requests(&d.sent(), "session/prompt");
    assert_eq!(prompts.len(), 2);
    assert_eq!(
        prompt_text(&prompts[1]),
        "git push was declined: No one answers this run."
    );
    assert_eq!(run.status, RunStatus::Done);
}

#[tokio::test]
async fn a_stop_while_a_prompt_waits_sends_no_reason() {
    let d = drive(
        json!({"turns": [[permission(), {"stop": "end_turn"}], [text("never sent"), {"stop": "end_turn"}]]}),
        Opts::default(),
    );
    d.until(|r| r.status == RunStatus::Waiting, "the prompt")
        .await;
    d.driver.stop();
    d.until(ended, "the end").await;
    assert_eq!(requests(&d.sent(), "session/prompt").len(), 1);
}

#[tokio::test]
async fn an_interrupt_sends_session_cancel_and_the_job_ends_interrupted() {
    let d = drive(
        json!({"turns": [[text("working"), {"waitCancel": true}]]}),
        Opts::default(),
    );
    d.until(
        |r| r.steps.iter().any(|s| s.text.as_deref() == Some("working")),
        "the first text",
    )
    .await;
    assert!(d.driver.interrupt());
    let run = d.until(ended, "the end").await;
    assert_eq!(
        requests(&d.sent(), "session/cancel")[0]["params"],
        json!({"sessionId": "agy-1"})
    );
    assert!(run.error.unwrap().contains("interrupted"));
}

#[tokio::test]
async fn an_agent_that_ignores_the_cancel_is_killed_after_the_grace_and_still_ends_interrupted() {
    let d = drive(
        json!({"ignoreCancel": true, "turns": [[text("working"), {"waitCancel": true}]]}),
        Opts {
            grace_ms: Some(200),
            ..Default::default()
        },
    );
    d.until(
        |r| r.steps.iter().any(|s| s.text.as_deref() == Some("working")),
        "the first text",
    )
    .await;
    d.driver.interrupt();
    let run = d.until(ended, "the end").await;
    assert!(run.error.unwrap().contains("interrupted"));
}

#[tokio::test]
async fn a_chat_keeps_the_session_between_turns() {
    let d = drive(
        json!({"turns": [[text("one"), {"stop": "end_turn"}], [text("two"), {"stop": "end_turn"}]]}),
        Opts {
            chat: true,
            ..Default::default()
        },
    );
    d.until(|r| r.status == RunStatus::Idle, "the first turn")
        .await;
    d.driver.say("again".into());
    d.until(
        |r| r.steps.iter().any(|s| s.text.as_deref() == Some("two")) && r.status == RunStatus::Idle,
        "the second turn",
    )
    .await;
    let texts: Vec<String> = requests(&d.sent(), "session/prompt")
        .iter()
        .map(prompt_text)
        .collect();
    assert_eq!(texts, ["do the thing", "again"]);
    d.driver.stop();
}

#[tokio::test]
async fn resume_loads_the_session_when_agy_offers_session_load_and_is_refused_when_it_does_not() {
    let ok = drive(
        json!({}),
        Opts {
            resume: Some("agy-old"),
            ..Default::default()
        },
    );
    assert_eq!(ok.until(ended, "the end").await.status, RunStatus::Done);
    assert_eq!(
        requests(&ok.sent(), "session/load")[0]["params"]["sessionId"],
        json!("agy-old")
    );
    let no = drive(
        json!({"loadSession": false}),
        Opts {
            resume: Some("agy-old"),
            ..Default::default()
        },
    );
    assert!(
        no.until(ended, "the end")
            .await
            .error
            .unwrap()
            .contains("does not advertise session/load")
    );
}

#[tokio::test]
async fn extra_flags_and_a_provider_are_refused_not_dropped() {
    let extra = drive(
        json!({}),
        Opts {
            agent: vec![("extra", json!("--project x"))],
            ..Default::default()
        },
    );
    assert!(
        extra
            .until(ended, "the end")
            .await
            .error
            .unwrap()
            .contains("does not support extra flags")
    );
    let provider = drive(
        json!({}),
        Opts {
            agent: vec![("provider", json!("local"))],
            ..Default::default()
        },
    );
    assert!(
        provider
            .until(ended, "the end")
            .await
            .error
            .unwrap()
            .contains("does not support a configured provider")
    );
}
