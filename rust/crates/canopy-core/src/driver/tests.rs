//! driver.test.ts, test by test. The remembered-rules cases match rules with
//! a small stand-in for remember.ts's `rememberedFor`, which is not ported:
//! a bare tool name covers every call of that tool, and `Bash(<prefix>:*)`
//! covers a single command that starts with the prefix (a chain never).

use super::*;
use crate::runtypes::{RememberAsk, RunQuestion, RunTool};
use serde_json::json;
use std::sync::Mutex as StdMutex;

struct Made {
    ctx: Arc<RunCtx>,
    emits: Arc<StdMutex<Vec<String>>>,
    ended: Arc<StdMutex<Vec<String>>>,
    heard: Arc<StdMutex<Vec<(String, Heard)>>>,
    wire: Arc<StdMutex<Vec<(String, String)>>>,
}

fn spec() -> DriveSpec {
    DriveSpec {
        max_turns: 10,
        ..Default::default()
    }
}

fn run_of(chat: bool) -> Run {
    serde_json::from_value(json!({
        "id": "r1", "repoId": "fx", "action": if chat { "chat" } else { "ask" },
        "verb": if chat { "chat" } else { "ask" }, "progress": "working",
        "expectsChange": false, "chat": chat, "harness": "codex", "note": "",
        "status": "working", "startedAt": 0, "steps": [], "prompt": null
    }))
    .unwrap()
}

fn make(
    chat: bool,
    spec: DriveSpec,
    remember: Option<Arc<dyn RememberHook>>,
    stage: bool,
    tap: bool,
) -> Made {
    let emits = Arc::new(StdMutex::new(vec![]));
    let ended = Arc::new(StdMutex::new(vec![]));
    let heard = Arc::new(StdMutex::new(vec![]));
    let wire = Arc::new(StdMutex::new(vec![]));
    let (e, d, h, w) = (emits.clone(), ended.clone(), heard.clone(), wire.clone());
    let ctx = RunCtx::new(
        run_of(chat),
        RunCtxInit {
            wire: tap.then(|| -> WireTap {
                Arc::new(move |dir: WireDir, line: &str| {
                    let d = if dir == WireDir::In { "in" } else { "out" };
                    w.lock().unwrap().push((d.into(), line.into()));
                })
            }),
            cwd: "/r".into(),
            agent: json!({"harness": "codex", "model": "default", "effort": "default", "yolo": false, "extra": ""}),
            spec,
            env: vec![],
            pass: None,
            stage,
            spawn: None,
            track: None,
            label: "Codex".into(),
            remember,
        },
        RunCtxHooks {
            emit: Some(Arc::new(move |r: &Run| {
                e.lock().unwrap().push(r.status.word().into())
            })),
            ended: Some(Arc::new(move |r: &Run| {
                d.lock().unwrap().push(r.status.word().into())
            })),
            heard: Some(Arc::new(move |r: &Run, x: &Heard| {
                h.lock().unwrap().push((r.id.clone(), *x))
            })),
            exited: None,
        },
    );
    Made {
        ctx,
        emits,
        ended,
        heard,
        wire,
    }
}

fn plain() -> Made {
    make(false, spec(), None, false, false)
}

fn perm(title: &str) -> PromptInput {
    PromptInput::Permission(PermissionAsk {
        tool: "Bash".into(),
        title: title.into(),
        detail: title.into(),
        description: None,
        command: None,
        cwd: None,
        paths: None,
        no_rule: None,
    })
}

fn sh(command: &str, cwd: Option<&str>) -> PromptInput {
    PromptInput::Permission(PermissionAsk {
        tool: "Bash".into(),
        title: command.into(),
        detail: command.into(),
        description: None,
        command: Some(command.into()),
        cwd: cwd.map(String::from),
        paths: None,
        no_rule: None,
    })
}

fn question() -> PromptInput {
    PromptInput::Question { questions: vec![] }
}

fn notes(ctx: &RunCtx) -> Vec<String> {
    ctx.run()
        .steps
        .iter()
        .filter(|s| s.kind == StepKind::Note)
        .filter_map(|s| s.text.clone())
        .collect()
}

fn result(text: &str, turns: f64) -> RunResult {
    RunResult {
        text: text.into(),
        cost_usd: Some(0.0),
        duration_ms: 1.0,
        turns,
        ..Default::default()
    }
}

fn exit(code: Option<i32>, stderr: &str) -> DriveExit {
    DriveExit {
        code,
        stderr: stderr.into(),
        error: None,
    }
}

const LIMIT: &str = "You've hit your limit · resets 3pm";

// how an exit becomes a status

#[test]
fn a_stop_is_a_stop_whatever_the_code() {
    assert_eq!(
        exit_outcome(true, false, &exit(Some(137), "x"), "Codex"),
        (RunStatus::Stopped, None)
    );
}

#[test]
fn a_chat_closed_between_turns_is_done_when_the_exit_is_clean() {
    assert_eq!(
        exit_outcome(false, true, &exit(Some(0), ""), "Codex"),
        (RunStatus::Done, None)
    );
    assert_eq!(
        exit_outcome(false, true, &exit(Some(1), ""), "Codex").0,
        RunStatus::Failed
    );
}

#[test]
fn anything_else_before_a_result_fails_with_the_stderr_tail() {
    assert_eq!(
        exit_outcome(false, false, &exit(Some(3), "boom\n"), "Codex"),
        (
            RunStatus::Failed,
            Some("Codex exited (code 3) without a result: boom".into())
        )
    );
    assert_eq!(
        exit_outcome(false, false, &exit(None, ""), "Claude Code").1,
        Some("Claude Code exited (code null) without a result".into())
    );
}

#[test]
fn a_failure_the_driver_caught_leads_with_the_tail_under_it() {
    let e = DriveExit {
        code: Some(0),
        stderr: "tail".into(),
        error: Some("could not start".into()),
    };
    assert_eq!(
        exit_outcome(false, true, &e, "Codex"),
        (RunStatus::Failed, Some("could not start\ntail".into()))
    );
}

// the plan's usage limit (FR-036)

#[test]
fn a_jobs_result_whose_problem_is_the_limit_ends_the_run_limited_with_the_text() {
    let m = plain();
    m.ctx.result(result(LIMIT, 1.0), Some(LIMIT.into()));
    let run = m.ctx.run();
    assert_eq!(run.status, RunStatus::Limited);
    assert_eq!(run.error.as_deref(), Some(LIMIT));
    assert_eq!(run.limited.unwrap().text, LIMIT);
    assert_eq!(*m.ended.lock().unwrap(), vec!["limited".to_string()]);
}

#[test]
fn a_refusal_from_the_rate_limit_event_rides_on_the_mark_an_allowed_word_after_it_clears_it() {
    let a = plain();
    a.ctx.rate_limit(&RateLimitInfo {
        status: "rejected".into(),
        resets_at: Some(1_793_026_800_000.0),
        window: Some(crate::capacity::CapacityWindow::FiveHour),
        windows: None,
    });
    a.ctx.result(result(LIMIT, 1.0), Some(LIMIT.into()));
    let l = a.ctx.run().limited.unwrap();
    assert_eq!(
        (l.resets_at, l.window.as_deref()),
        (Some(1_793_026_800_000.0), Some("fiveHour"))
    );
    let b = plain();
    b.ctx.rate_limit(&RateLimitInfo {
        status: "rejected".into(),
        resets_at: Some(1_793_026_800_000.0),
        window: Some(crate::capacity::CapacityWindow::Weekly),
        windows: None,
    });
    b.ctx.rate_limit(&RateLimitInfo {
        status: "allowed".into(),
        resets_at: None,
        window: None,
        windows: None,
    });
    b.ctx.exited(exit(Some(1), LIMIT));
    let run = b.ctx.run();
    assert_eq!(run.status, RunStatus::Limited);
    let l = run.limited.unwrap();
    assert_eq!((l.resets_at, l.window), (None, None));
}

#[test]
fn the_harnesss_own_count_of_its_windows_goes_to_the_runner_with_the_run_and_changes_nothing_on_the_run()
 {
    let m = plain();
    let before = serde_json::to_string(&m.ctx.run()).unwrap();
    let heard = Heard {
        five_hour: None,
        weekly: Some(crate::capacity::HeardWindow {
            used: 0.56,
            resets_at: 1_793_286_000_000.0,
        }),
    };
    m.ctx.windows(&heard);
    assert_eq!(*m.heard.lock().unwrap(), vec![("r1".to_string(), heard)]);
    assert_eq!(serde_json::to_string(&m.ctx.run()).unwrap(), before);
    assert!(m.emits.lock().unwrap().is_empty());
}

#[test]
fn a_chats_limited_reply_goes_idle_with_a_note_a_second_in_a_row_fails_the_run() {
    let m = make(true, spec(), None, false, false);
    m.ctx.result(
        result("", 1.0),
        Some("usage limit reached\ntry later".into()),
    );
    let run = m.ctx.run();
    assert_eq!(run.status, RunStatus::Idle);
    assert_eq!(
        notes(&m.ctx),
        vec!["the plan's usage limit: usage limit reached\ntry later"]
    );
    assert_eq!(run.limited.unwrap().text, "usage limit reached\ntry later");
    m.ctx.lock().run.status = RunStatus::Working;
    m.ctx
        .result(result("", 1.0), Some("usage limit reached".into()));
    let run = m.ctx.run();
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.error.as_deref(), Some("usage limit reached"));
}

#[test]
fn a_good_reply_between_two_limited_ones_starts_the_count_over() {
    let m = make(true, spec(), None, false, false);
    m.ctx.result(result("", 1.0), Some(LIMIT.into()));
    m.ctx.lock().run.status = RunStatus::Working;
    m.ctx.result(result("fine", 1.0), None);
    m.ctx.lock().run.status = RunStatus::Working;
    m.ctx.result(result("", 1.0), Some(LIMIT.into()));
    assert_eq!(m.ctx.status(), RunStatus::Idle);
}

#[test]
fn a_reply_that_mentions_a_limit_in_passing_or_fails_for_another_reason_is_not_one() {
    let a = plain();
    a.ctx.result(
        result(
            "I checked the rate limit handling; usage limit tests pass",
            1.0,
        ),
        None,
    );
    assert_eq!(a.ctx.status(), RunStatus::Done);
    let b = plain();
    b.ctx.result(
        result("", 1.0),
        Some("stopped after 3 turns without finishing".into()),
    );
    let run = b.ctx.run();
    assert_eq!(run.status, RunStatus::Failed);
    assert!(run.limited.is_none());
}

#[test]
fn a_process_that_dies_with_the_limit_on_stderr_is_limited_too_unless_it_was_stopped() {
    assert_eq!(
        exit_outcome(
            false,
            false,
            &exit(Some(1), &format!("{LIMIT}\n")),
            "Claude Code"
        ),
        (RunStatus::Limited, Some(LIMIT.into()))
    );
    assert_eq!(
        exit_outcome(true, false, &exit(Some(1), LIMIT), "Claude Code"),
        (RunStatus::Stopped, None)
    );
    assert_eq!(
        exit_outcome(false, true, &exit(Some(0), LIMIT), "Claude Code"),
        (RunStatus::Done, None)
    );
    let m = plain();
    m.ctx.exited(exit(Some(1), "usage limit reached"));
    let run = m.ctx.run();
    assert_eq!(run.status, RunStatus::Limited);
    assert_eq!(run.error.as_deref(), Some("usage limit reached"));
    assert_eq!(run.limited.unwrap().text, "usage limit reached");
    assert_eq!(*m.ended.lock().unwrap(), vec!["limited".to_string()]);
}

// the notes a settled prompt leaves

#[test]
fn in_the_words_the_runner_has_always_used() {
    assert_eq!(
        settle_note(&perm("git push"), &RunAnswer::allow()),
        "allowed: git push"
    );
    assert_eq!(
        settle_note(&perm("git push"), &RunAnswer::AllowAll),
        "allowed everything from here: git push"
    );
    assert_eq!(
        settle_note(&perm("git push"), &RunAnswer::deny()),
        "denied: git push"
    );
    let answers = json!({"a": "x", "b": "y"}).as_object().unwrap().clone();
    assert_eq!(
        settle_note(&question(), &RunAnswer::Answers { answers }),
        "answered: x; y"
    );
    assert_eq!(
        settle_note(&question(), &RunAnswer::deny()),
        "question dismissed"
    );
}

// the prompt queue

#[tokio::test]
async fn the_oldest_prompt_shows_answering_it_shows_the_next_then_the_run_works_again() {
    let m = plain();
    let a = m.ctx.ask(perm("one"), "0", None);
    let b = m.ctx.ask(perm("two"), "1", None);
    assert_eq!(m.ctx.status(), RunStatus::Waiting);
    assert_eq!(m.ctx.run().prompt.unwrap().id, "p1");
    m.ctx.answer("p1", RunAnswer::allow()).unwrap();
    assert_eq!(a.await, RunAnswer::allow());
    assert_eq!(m.ctx.run().prompt.unwrap().id, "p2");
    m.ctx.answer("p2", RunAnswer::deny()).unwrap();
    assert_eq!(b.await, RunAnswer::deny());
    let run = m.ctx.run();
    assert_eq!(run.status, RunStatus::Working);
    assert!(run.prompt.is_none());
    assert_eq!(notes(&m.ctx), vec!["allowed: one", "denied: two"]);
    assert_eq!(
        m.ctx.answer("p2", RunAnswer::allow()),
        Err(AnswerError::NotWaiting)
    );
    assert!(
        AnswerError::NotWaiting
            .to_string()
            .contains("no longer waiting")
    );
}

#[tokio::test]
async fn an_unattended_runs_every_prompt_is_denied_at_once_with_its_message_and_the_run_never_waits()
 {
    let msg = "Nobody is watching; finish with your tools.";
    let m = make(
        false,
        DriveSpec {
            unattended: Some(msg.into()),
            ..spec()
        },
        None,
        false,
        false,
    );
    assert_eq!(
        m.ctx.ask(perm("git push"), "0", None).await,
        RunAnswer::deny_with(msg)
    );
    let q = PromptInput::Question {
        questions: vec![RunQuestion {
            question: "Which?".into(),
            header: "".into(),
            options: vec![],
            multi_select: false,
        }],
    };
    assert_eq!(m.ctx.ask(q, "1", None).await, RunAnswer::deny_with(msg));
    let run = m.ctx.run();
    assert_eq!(run.status, RunStatus::Working);
    assert!(run.prompt.is_none());
    assert!(!m.emits.lock().unwrap().contains(&"waiting".to_string()));
    assert_eq!(
        notes(&m.ctx),
        vec![
            "denied, as no one answers this run: git push",
            "denied, as no one answers this run: the question"
        ]
    );
}

#[tokio::test]
async fn allow_all_lets_the_queued_permissions_and_every_later_one_through() {
    let m = plain();
    let a = m.ctx.ask(perm("one"), "0", None);
    let q = m.ctx.ask(question(), "1", None);
    let b = m.ctx.ask(perm("two"), "2", None);
    m.ctx.answer("p1", RunAnswer::AllowAll).unwrap();
    assert_eq!(a.await, RunAnswer::AllowAll);
    assert_eq!(b.await, RunAnswer::allow());
    let prompt = m.ctx.run().prompt.unwrap();
    assert!(matches!(prompt.ask, PromptInput::Question { .. }));
    let answers = json!({"q": "yes"}).as_object().unwrap().clone();
    m.ctx
        .answer(
            &prompt.id,
            RunAnswer::Answers {
                answers: answers.clone(),
            },
        )
        .unwrap();
    assert_eq!(q.await, RunAnswer::Answers { answers });
    let before = m.ctx.run().steps.len();
    assert_eq!(
        m.ctx.ask(perm("three"), "3", None).await,
        RunAnswer::allow()
    );
    assert_eq!(m.ctx.run().steps.len(), before);
    assert_eq!(m.ctx.status(), RunStatus::Working);
    assert_eq!(
        notes(&m.ctx),
        vec![
            "allowed everything from here: one",
            "allowed: two",
            "answered: yes"
        ]
    );
}

#[tokio::test]
async fn a_withdrawn_prompt_settles_as_a_deny_a_stop_denies_them_all() {
    let m = plain();
    let a = m.ctx.ask(perm("one"), "7", None);
    let b = m.ctx.ask(perm("two"), "8", None);
    m.ctx.withdraw("7");
    assert_eq!(a.await, RunAnswer::deny());
    m.ctx.withdraw("nope");
    m.ctx.deny_all();
    assert_eq!(b.await, RunAnswer::deny());
    assert_eq!(m.ctx.status(), RunStatus::Working);
}

#[tokio::test]
async fn a_prompt_settled_after_the_run_ended_does_not_bring_it_back() {
    let m = plain();
    let a = m.ctx.ask(perm("one"), "0", None);
    m.ctx.exited(exit(Some(1), ""));
    assert_eq!(m.ctx.status(), RunStatus::Failed);
    m.ctx.withdraw("0");
    a.await;
    assert_eq!(m.ctx.status(), RunStatus::Failed);
}

// remembered rules

/// The stand-in for `rememberedFor` over a list the test can add to.
struct Rules {
    rules: Arc<StdMutex<Vec<String>>>,
    inside: bool,
    seen: Arc<StdMutex<Vec<Vec<String>>>>,
}

impl RememberHook for Rules {
    fn matched(&self, p: &PermissionAsk, facts: &ApprovalFacts) -> Option<String> {
        let rules = self.rules.lock().unwrap();
        rules
            .iter()
            .find(|rule| {
                if let Some(inner) = rule
                    .strip_prefix("Bash(")
                    .and_then(|r| r.strip_suffix(":*)"))
                {
                    let ApprovalFacts::Command {
                        command: Some(c), ..
                    } = facts
                    else {
                        return false;
                    };
                    p.tool == "Bash"
                        && !c.contains("&&")
                        && !c.contains(';')
                        && (c == inner || c.starts_with(&format!("{inner} ")))
                } else {
                    p.tool == **rule
                        && (p.tool != "Bash" || matches!(facts, ApprovalFacts::Command { .. }))
                }
            })
            .cloned()
    }

    fn inside(&self, p: &PermissionAsk, _facts: &ApprovalFacts) -> BoxFut<bool> {
        self.seen
            .lock()
            .unwrap()
            .push(p.paths.clone().unwrap_or_default());
        let ok = self.inside;
        Box::pin(async move { ok })
    }
}

fn hook(rules: &[&str], inside: bool) -> (Arc<dyn RememberHook>, Arc<StdMutex<Vec<String>>>) {
    let list = Arc::new(StdMutex::new(
        rules.iter().map(|r| r.to_string()).collect::<Vec<_>>(),
    ));
    (
        Arc::new(Rules {
            rules: list.clone(),
            inside,
            seen: Arc::new(StdMutex::new(vec![])),
        }),
        list,
    )
}

async fn tick() {
    for _ in 0..5 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn a_covered_permission_is_allowed_at_once_with_a_note_naming_the_rule_the_run_never_waits() {
    let (h, _) = hook(&["Bash(git status:*)"], true);
    let m = make(false, spec(), Some(h), false, false);
    assert_eq!(
        m.ctx.ask(sh("git status --short", None), "0", None).await,
        RunAnswer::allow()
    );
    assert!(!m.emits.lock().unwrap().contains(&"waiting".to_string()));
    assert_eq!(
        notes(&m.ctx),
        vec!["allowed by a remembered rule (Bash(git status:*)): git status --short"]
    );
}

#[tokio::test]
async fn a_chain_waits_under_a_prefix_rule_and_passes_under_a_bare_bash() {
    let (h, _) = hook(&["Bash(git status:*)"], true);
    let m = make(false, spec(), Some(h), false, false);
    let _pending = m.ctx.ask(sh("git status && rm -rf x", None), "0", None);
    assert_eq!(m.ctx.status(), RunStatus::Waiting);
    let (h2, _) = hook(&["Bash"], true);
    let m2 = make(false, spec(), Some(h2), false, false);
    assert_eq!(
        m2.ctx
            .ask(sh("git status && rm -rf x", None), "0", None)
            .await,
        RunAnswer::allow()
    );
}

#[tokio::test]
async fn never_a_question_even_under_a_rule_that_covers_every_tool() {
    struct All;
    impl RememberHook for All {
        fn matched(&self, _: &PermissionAsk, _: &ApprovalFacts) -> Option<String> {
            Some("Bash".into())
        }
        fn inside(&self, _: &PermissionAsk, _: &ApprovalFacts) -> BoxFut<bool> {
            Box::pin(async { true })
        }
    }
    let m = make(false, spec(), Some(Arc::new(All)), false, false);
    let _q = m.ctx.ask(question(), "0", None);
    let run = m.ctx.run();
    assert_eq!(run.status, RunStatus::Waiting);
    assert!(matches!(
        run.prompt.unwrap().ask,
        PromptInput::Question { .. }
    ));
}

#[tokio::test]
async fn an_incubator_stages_run_is_never_answered_by_a_rule_and_its_prompts_say_none_can_be_kept()
{
    let (h, _) = hook(&["Bash"], true);
    let m = make(false, spec(), Some(h), true, false);
    let _p = m.ctx.ask(sh("ls", None), "0", None);
    tick().await;
    let run = m.ctx.run();
    assert_eq!(run.status, RunStatus::Waiting);
    let PromptInput::Permission(p) = run.prompt.unwrap().ask else {
        panic!("not a permission")
    };
    assert!(p.no_rule.is_some());
    m.ctx.recheck();
    tick().await;
    assert_eq!(m.ctx.status(), RunStatus::Waiting);
    m.ctx.deny_all();
}

#[tokio::test]
async fn a_prompt_marked_norule_waits_under_a_rule_that_would_cover_it() {
    let (h, _) = hook(&["Bash"], true);
    let m = make(false, spec(), Some(h), false, false);
    let PromptInput::Permission(mut p) = sh("ls", None) else {
        unreachable!()
    };
    p.no_rule = Some("it asks to run outside codex's sandbox".into());
    let _a = m.ctx.ask(PromptInput::Permission(p), "0", None);
    tick().await;
    assert_eq!(m.ctx.status(), RunStatus::Waiting);
    m.ctx.deny_all();
}

#[tokio::test]
async fn a_file_tools_paths_that_leave_the_repo_on_disk_ask_after_all() {
    let seen = Arc::new(StdMutex::new(vec![]));
    let h = Arc::new(Rules {
        rules: Arc::new(StdMutex::new(vec!["Read".into()])),
        inside: false,
        seen: seen.clone(),
    });
    let m = make(false, spec(), Some(h), false, false);
    let p = PromptInput::Permission(PermissionAsk {
        tool: "Read".into(),
        title: "read".into(),
        detail: "".into(),
        description: None,
        command: None,
        cwd: None,
        paths: Some(vec!["/r/link/x".into()]),
        no_rule: None,
    });
    let a = m.ctx.ask(p, "0", None);
    let waiter = tokio::spawn(a);
    tick().await;
    assert_eq!(*seen.lock().unwrap(), vec![vec!["/r/link/x".to_string()]]);
    assert_eq!(m.ctx.status(), RunStatus::Waiting);
    m.ctx.deny_all();
    let _ = waiter.await;
}

#[tokio::test]
async fn an_unattended_run_still_denies_everything_with_its_message() {
    let (h, _) = hook(&["Bash"], true);
    let m = make(
        false,
        DriveSpec {
            unattended: Some("no one".into()),
            ..spec()
        },
        Some(h),
        false,
        false,
    );
    assert_eq!(
        m.ctx.ask(sh("ls", None), "0", None).await,
        RunAnswer::deny_with("no one")
    );
}

#[tokio::test]
async fn a_folder_the_request_names_that_leaves_the_repo_on_disk_asks_after_all() {
    let (h, _) = hook(&["Bash(ls:*)"], false);
    let m = make(false, spec(), Some(h), false, false);
    let a = tokio::spawn(m.ctx.ask(sh("ls", Some("/r/link")), "0", None));
    tick().await;
    assert_eq!(m.ctx.status(), RunStatus::Waiting);
    m.ctx.answer("p1", RunAnswer::deny()).unwrap();
    assert_eq!(a.await.unwrap(), RunAnswer::deny());
}

#[tokio::test]
async fn the_drivers_own_facts_win_over_the_prompts_fields() {
    let (h, _) = hook(&["Bash"], true);
    let m = make(false, spec(), Some(h), false, false);
    let _a = m.ctx.ask(sh("y", None), "0", Some(ApprovalFacts::Other));
    assert_eq!(m.ctx.status(), RunStatus::Waiting);
}

#[tokio::test]
async fn recheck_settles_the_waiting_permissions_a_new_rule_covers_and_leaves_the_rest() {
    let (h, rules) = hook(&[], true);
    let m = make(false, spec(), Some(h), false, false);
    let a = m.ctx.ask(sh("ls -la", None), "0", None);
    let q = m.ctx.ask(question(), "1", None);
    let b = m.ctx.ask(sh("rm x", None), "2", None);
    let (p, facts) = m.ctx.waiting_permission("p1").unwrap();
    assert_eq!(p.command.as_deref(), Some("ls -la"));
    assert_eq!(
        facts,
        ApprovalFacts::Command {
            command: Some("ls -la".into()),
            cwd: None
        }
    );
    assert!(m.ctx.waiting_permission("p2").is_none());
    rules.lock().unwrap().push("Bash(ls:*)".into());
    m.ctx.recheck();
    assert_eq!(a.await, RunAnswer::allow());
    assert!(matches!(
        m.ctx.run().prompt.unwrap().ask,
        PromptInput::Question { .. }
    ));
    assert_eq!(
        notes(&m.ctx),
        vec!["allowed by a remembered rule (Bash(ls:*)): ls -la"]
    );
    m.ctx.deny_all();
    q.await;
    b.await;
}

#[test]
fn an_allow_that_remembers_says_so_in_the_timeline() {
    let a = RunAnswer::Allow {
        remember: Some(RememberAsk {
            rule: "Bash(ls:*)".into(),
            scope: "repo".into(),
        }),
    };
    assert_eq!(
        settle_note(&perm("ls"), &a),
        "allowed, and remembered Bash(ls:*): ls"
    );
}

// results and exits

#[test]
fn a_job_ends_with_its_result_done_or_failed_with_the_problem() {
    let ok = plain();
    ok.ctx.result(result("all good", 1.0), None);
    let run = ok.ctx.run();
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(run.result.unwrap().text, "all good");
    assert_eq!(*ok.ended.lock().unwrap(), vec!["done".to_string()]);
    ok.ctx.exited(exit(Some(0), ""));
    assert_eq!(*ok.ended.lock().unwrap(), vec!["done".to_string()]);
    let bad = plain();
    bad.ctx
        .result(result("", 1.0), Some("the turn was interrupted".into()));
    let run = bad.ctx.run();
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.error.as_deref(), Some("the turn was interrupted"));
}

#[test]
fn a_chat_goes_idle_after_each_result_a_failed_reply_said_as_a_note() {
    let m = make(true, spec(), None, false, false);
    m.ctx.result(result("hi", 1.0), None);
    assert_eq!(m.ctx.status(), RunStatus::Idle);
    m.ctx.result(
        result("", 2.0),
        Some("codex refused the message: busy".into()),
    );
    assert_eq!(m.ctx.status(), RunStatus::Idle);
    assert_eq!(notes(&m.ctx), vec!["codex refused the message: busy"]);
    assert!(m.ended.lock().unwrap().is_empty());
    m.ctx.lock().ending = true;
    m.ctx.exited(exit(Some(0), ""));
    assert_eq!(m.ctx.status(), RunStatus::Done);
}

#[tokio::test]
async fn a_chat_going_idle_denies_and_drops_the_prompts_its_turn_left_and_nothing_settled_then_wakes_it()
 {
    let m = make(true, spec(), None, false, false);
    let left = m.ctx.ask(perm("git push"), "7", None);
    assert_eq!(m.ctx.status(), RunStatus::Waiting);
    m.ctx.result(result("done", 1.0), None);
    assert_eq!(left.await, RunAnswer::deny());
    let run = m.ctx.run();
    assert_eq!(run.status, RunStatus::Idle);
    assert!(run.prompt.is_none());
    assert_eq!(notes(&m.ctx), vec!["denied: git push"]);
    assert_eq!(
        m.ctx.answer("p1", RunAnswer::allow()),
        Err(AnswerError::NotWaiting)
    );
    m.ctx.withdraw("7");
    assert_eq!(m.ctx.status(), RunStatus::Idle);
}

#[test]
fn a_stops_exit_is_a_stop_and_the_session_is_kept() {
    let m = plain();
    m.ctx.session("thr-1");
    m.ctx.lock().stopping = true;
    m.ctx.exited(exit(None, "killed"));
    let run = m.ctx.run();
    assert_eq!(run.status, RunStatus::Stopped);
    assert_eq!(run.session.as_deref(), Some("thr-1"));
    assert!(run.error.is_none());
}

fn tool(name: &str, title: &str, status: ToolStatus) -> NewStep {
    NewStep::tool(
        RunTool {
            name: name.into(),
            title: title.into(),
            status,
            output: None,
            paths: None,
            touches_unknown: false,
        },
        None,
    )
}

fn tool_status(ctx: &RunCtx, id: &str) -> ToolStatus {
    ctx.run()
        .steps
        .iter()
        .find(|s| s.id == id)
        .and_then(|s| s.tool.as_ref())
        .map(|t| t.status)
        .unwrap()
}

#[test]
fn a_run_that_stops_or_fails_ends_every_step_still_running_as_an_error() {
    for stop in [true, false] {
        let m = plain();
        let plan = m
            .ctx
            .step(tool("ExitPlanMode", "the plan", ToolStatus::Running));
        let read = m.ctx.step(tool("Read", "a.ts", ToolStatus::Ok));
        if stop {
            m.ctx.lock().stopping = true;
        }
        m.ctx.exited(exit(None, ""));
        assert_eq!(
            m.ctx.status(),
            if stop {
                RunStatus::Stopped
            } else {
                RunStatus::Failed
            }
        );
        assert_eq!(tool_status(&m.ctx, &plan), ToolStatus::Error);
        assert_eq!(tool_status(&m.ctx, &read), ToolStatus::Ok);
    }
}

#[test]
fn a_run_that_ends_done_leaves_its_steps_as_they_are() {
    let m = plain();
    let step = m.ctx.step(tool("Bash", "ls", ToolStatus::Running));
    m.ctx.result(result("ok", 1.0), None);
    assert_eq!(tool_status(&m.ctx, &step), ToolStatus::Running);
}

// steps

#[test]
fn the_timeline_keeps_its_cap_and_says_when_it_trimmed() {
    let m = plain();
    for i in 0..STEP_CAP + 5 {
        m.ctx.step(NewStep::text(i.to_string(), None));
    }
    let run = m.ctx.run();
    assert_eq!(run.steps.len(), STEP_CAP + 1);
    assert_eq!(run.steps[0].text.as_deref(), Some("earlier steps trimmed"));
    assert_eq!(run.steps[1].text.as_deref(), Some("5"));
}

#[test]
fn a_tool_step_is_updated_in_place() {
    let m = plain();
    let id = m.ctx.step(tool("Bash", "ls", ToolStatus::Running));
    {
        let mut st = m.ctx.lock();
        let s = st.run.steps.iter_mut().find(|s| s.id == id).unwrap();
        s.tool.as_mut().unwrap().status = ToolStatus::Ok;
    }
    assert_eq!(tool_status(&m.ctx, &id), ToolStatus::Ok);
}

#[tokio::test]
async fn an_answer_must_fit_its_prompt_approve_is_for_a_plan_alone_and_a_plan_takes_approve_or_deny()
 {
    let plan = PromptInput::Proposal {
        plan: "1. x".into(),
        auto: false,
    };
    assert_eq!(
        answer_misfit(&plan, &RunAnswer::Approve { auto: false }),
        None
    );
    assert_eq!(answer_misfit(&plan, &RunAnswer::deny_with("no")), None);
    let answers = json!({"q": "a"}).as_object().unwrap().clone();
    for a in [
        RunAnswer::allow(),
        RunAnswer::AllowAll,
        RunAnswer::Answers { answers },
    ] {
        assert_eq!(
            answer_misfit(&plan, &a).as_deref(),
            Some("a plan is approved, sent back or turned down")
        );
    }
    assert_eq!(
        answer_misfit(&perm("x"), &RunAnswer::Approve { auto: true }).as_deref(),
        Some("only a plan is approved")
    );
    assert_eq!(answer_misfit(&perm("x"), &RunAnswer::AllowAll), None);

    let m = plain();
    let p = m.ctx.ask(perm("one"), "0", None);
    let q = m.ctx.ask(plan, "1", None);
    assert!(matches!(
        m.ctx.waiting("p2").unwrap().ask,
        PromptInput::Proposal { .. }
    ));
    assert!(matches!(
        m.ctx.answer("p2", RunAnswer::AllowAll),
        Err(AnswerError::Misfit(e)) if e.contains("a plan is approved")
    ));
    assert!(matches!(
        m.ctx.answer("p1", RunAnswer::Approve { auto: false }),
        Err(AnswerError::Misfit(e)) if e.contains("only a plan is approved")
    ));
    assert_eq!(m.ctx.run().prompt.unwrap().id, "p1");
    assert!(notes(&m.ctx).is_empty());
    m.ctx.answer("p1", RunAnswer::allow()).unwrap();
    assert_eq!(p.await, RunAnswer::allow());
    m.ctx
        .answer("p2", RunAnswer::Approve { auto: true })
        .unwrap();
    assert_eq!(q.await, RunAnswer::Approve { auto: false });
    assert_eq!(
        notes(&m.ctx),
        vec!["allowed: one", "approved the plan, asking before commands"]
    );
}

#[test]
fn a_proposal_is_kept_on_the_run_while_it_is_live_never_after() {
    let m = plain();
    m.ctx.proposal("# one");
    assert_eq!(m.ctx.run().proposal.as_deref(), Some("# one"));
    assert_eq!(m.emits.lock().unwrap().len(), 1);
    m.ctx.finish(RunStatus::Done, None);
    m.ctx.proposal("# two");
    assert_eq!(m.ctx.run().proposal.as_deref(), Some("# one"));
}

#[tokio::test]
async fn the_proposals_settle_state_is_kept_on_the_run_past_the_step_cap() {
    let m = plain();
    m.ctx.proposal("# one");
    assert_eq!(m.ctx.run().proposal_state, Some(ProposalState::Waiting));
    let asked = m.ctx.ask(
        PromptInput::Proposal {
            plan: "# one".into(),
            auto: false,
        },
        "1",
        None,
    );
    let id = m.ctx.run().prompt.unwrap().id;
    m.ctx
        .answer(&id, RunAnswer::Approve { auto: false })
        .unwrap();
    asked.await;
    assert_eq!(m.ctx.run().proposal_state, Some(ProposalState::Approved));
    for i in 0..STEP_CAP + 5 {
        m.ctx.step(NewStep::text(i.to_string(), None));
    }
    assert!(!notes(&m.ctx).contains(&"approved the plan, asking before commands".to_string()));
    let run = m.ctx.run();
    assert_eq!(run.proposal_state, Some(ProposalState::Approved));
    assert_eq!(run.proposal.as_deref(), Some("# one"));
}

#[tokio::test]
async fn a_revised_proposal_starts_waiting_again_under_its_own_text() {
    let m = plain();
    m.ctx.proposal("# one");
    let first = m.ctx.ask(
        PromptInput::Proposal {
            plan: "# one".into(),
            auto: true,
        },
        "1",
        None,
    );
    let id = m.ctx.run().prompt.unwrap().id;
    m.ctx.answer(&id, RunAnswer::deny_with("smaller")).unwrap();
    first.await;
    assert_eq!(m.ctx.run().proposal_state, Some(ProposalState::SentBack));
    m.ctx.proposal("# two");
    let run = m.ctx.run();
    assert_eq!(run.proposal.as_deref(), Some("# two"));
    assert_eq!(run.proposal_state, Some(ProposalState::Waiting));
    let second = m.ctx.ask(
        PromptInput::Proposal {
            plan: "# two".into(),
            auto: true,
        },
        "2",
        None,
    );
    let id = m.ctx.run().prompt.unwrap().id;
    m.ctx
        .answer(&id, RunAnswer::Approve { auto: true })
        .unwrap();
    second.await;
    assert_eq!(
        m.ctx.run().proposal_state,
        Some(ProposalState::ApprovedAuto)
    );
}

#[tokio::test]
async fn a_proposal_turned_down_or_settled_after_newer_text_came_is_labelled_for_its_own_text() {
    let m = plain();
    m.ctx.proposal("# one");
    let stale = m.ctx.ask(
        PromptInput::Proposal {
            plan: "# one".into(),
            auto: false,
        },
        "1",
        None,
    );
    m.ctx.proposal("# two");
    m.ctx.withdraw("1");
    stale.await;
    assert_eq!(m.ctx.run().proposal_state, Some(ProposalState::Waiting));
    let asked = m.ctx.ask(
        PromptInput::Proposal {
            plan: "# two".into(),
            auto: false,
        },
        "2",
        None,
    );
    m.ctx.deny_all();
    asked.await;
    assert_eq!(m.ctx.run().proposal_state, Some(ProposalState::TurnedDown));
}

#[test]
fn settle_notes_for_a_proposal() {
    let p = PromptInput::Proposal {
        plan: "1. x".into(),
        auto: false,
    };
    assert_eq!(
        settle_note(&p, &RunAnswer::Approve { auto: false }),
        "approved the plan, asking before commands"
    );
    assert_eq!(
        settle_note(&p, &RunAnswer::Approve { auto: true }),
        "approved the plan, running on its own"
    );
    assert_eq!(
        settle_note(&p, &RunAnswer::deny_with("split step 2")),
        "sent the plan back: split step 2"
    );
    assert_eq!(settle_note(&p, &RunAnswer::deny()), "turned the plan down");
}

// the wire seam

#[test]
fn no_hook_drops_wire_lines_without_changing_the_run() {
    let m = plain();
    m.ctx.wire(WireDir::Out, r#"{"type":"result"}"#);
    assert!(m.ctx.run().steps.is_empty());
}

#[test]
fn a_hook_receives_every_line_in_direction_order() {
    let m = make(false, spec(), None, false, true);
    m.ctx.wire(WireDir::In, "a");
    m.ctx.wire(WireDir::Out, "b");
    assert_eq!(
        *m.wire.lock().unwrap(),
        vec![("in".into(), "a".into()), ("out".into(), "b".into())]
    );
}
