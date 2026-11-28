//! flow.test.ts, case by case: each TypeScript test is a Rust test named
//! after it, driven through `Fake`, a runner that starts nothing and ends
//! runs when told, as the TypeScript's `FakeRunner` does. The TypeScript's
//! `await flush()` is `flush().await`, which lets every spawned stretch run.

use super::*;
use crate::agent::default_agent;
use crate::types::RepoStatus;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};

pub(super) mod fake;
mod part2;
mod part3;
mod records;

pub(super) use fake::*;

/// Not a TypeScript case: the server's handlers run on many threads, so
/// the engine must be shareable across them.
#[test]
fn the_engine_can_be_shared_across_threads() {
    fn send_sync<T: Send + Sync + Clone>() {}
    send_sync::<Flows>();
}

#[test]
fn step_spec_names_the_step_carries_its_tools_and_turns_and_folds_earlier_summaries_in() {
    let spec = step_spec(
        &two(),
        1,
        &[("First".into(), "did the first".into())],
        None,
        None,
    )
    .unwrap();
    assert_eq!(spec["verb"], "do two · Second");
    assert_eq!(spec["progress"], "do two: Second");
    assert_eq!(spec["maxTurns"], 30);
    assert_eq!(spec["mode"], "job");
    assert_eq!(spec["expectsChange"], false);
    let task = spec["task"].as_str().unwrap();
    assert!(task.contains("Earlier steps of this workflow, already done:\n- First: did the first"));
    assert!(task.ends_with("Do the second."));
}

#[test]
fn a_workflow_nobody_attends_runs_each_steps_run_unattended_with_its_message() {
    let mut w = two();
    w["unattended"] = json!("finish within your tools");
    assert_eq!(
        step_spec(&w, 0, &[], None, None).unwrap()["unattended"],
        "finish within your tools"
    );
    assert!(
        step_spec(&two(), 0, &[], None, None)
            .unwrap()
            .get("unattended")
            .is_none()
    );
}

#[test]
fn a_steps_spec_names_its_workflow_its_step_and_where_the_file_came_from_the_scope_a_remembered_rule_can_take()
 {
    assert_eq!(
        step_spec(&two(), 1, &[], None, None).unwrap()["flowStep"],
        json!({ "workflow": "two", "step": "Second", "source": "bundled" })
    );
    let mut w = two();
    w["source"] = json!("repo");
    assert_eq!(
        step_spec(&w, 1, &[], None, None).unwrap()["flowStep"]["source"],
        "repo"
    );
}

#[test]
fn a_retry_says_why_the_last_try_was_not_accepted() {
    let spec = step_spec(&two(), 0, &[], Some("the summary asks you something"), None).unwrap();
    assert!(
        spec["task"]
            .as_str()
            .unwrap()
            .contains("not accepted because: the summary asks you something")
    );
}

#[test]
fn summary_of_prefers_the_result_then_the_last_text_step() {
    let base = json!({ "id": "x", "status": "done", "steps": [] });
    let mut with = base.clone();
    with["result"] = json!({ "text": "closing", "costUsd": 0, "durationMs": 0, "turns": 1 });
    assert_eq!(summary_of(&with), "closing");
    let mut steps = base.clone();
    steps["steps"] = json!([{ "id": "1", "at": 0, "kind": "tool" }, { "id": "2", "at": 0, "kind": "text", "text": "words" }]);
    assert_eq!(summary_of(&steps), "words");
    assert_eq!(summary_of(&base), "");
}

#[tokio::test]
async fn a_step_run_that_ends_limited_parks_the_flow_for_capacity_continue_runs_the_step_again() {
    let now = noon();
    let s = setup_with(None, |h| h.now = Some(Box::new(move || now)));
    let flow = s.start(repo(), two());
    s.end_err("run1", "limited", "", "You've hit your limit · resets 3pm");
    flush().await;
    let parked = s.get(&flow);
    assert_eq!(
        (
            fs(&parked, "status"),
            fs(&parked, "parkedFor"),
            ss(&parked, 0, "status"),
            ss(&parked, 0, "reason")
        ),
        (
            "gated".into(),
            "capacity".into(),
            "gated".into(),
            "waiting for capacity (resets 15:00)".into()
        )
    );
    s.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    let f = s.get(&flow);
    assert_eq!(
        (ss(&f, 0, "status"), f.get("parkedFor"), s.specs().len()),
        ("running".into(), None, 2)
    );

    let b = setup_with(None, |h| h.now = Some(Box::new(move || now)));
    let fallback = b.start(repo(), two());
    b.end_err("run1", "limited", "", "usage limit reached");
    flush().await;
    assert_eq!(
        ss(&b.get(&fallback), 0, "reason"),
        "waiting for capacity (resets 13:00)"
    );
}

#[tokio::test]
async fn a_flows_first_step_starts_at_its_own_priority_the_rest_at_normal_a_low_flow_stays_low() {
    let s = setup();
    let flow = s.start(repo(), two());
    s.end("run1", "done", "first");
    flush().await;
    s.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(s.runner.st().priorities, ["interactive", "normal"]);
    let low = setup();
    let low_flow = low.start_opts(
        repo(),
        two(),
        "",
        StartOpts {
            priority: Some("low".into()),
            ..StartOpts::default()
        },
    );
    low.end("run1", "done", "first");
    flush().await;
    low.flows.resume(&low_flow, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(low.runner.st().priorities, ["low", "low"]);
}

#[tokio::test]
async fn a_step_the_governor_holds_parks_for_capacity_is_listed_as_held_and_goes_on_once_the_governor_says_go()
 {
    let now = noon();
    let s = setup_with(None, |h| h.now = Some(Box::new(move || now)));
    s.runner.st().held.insert("low".into());
    let flow = s.start_opts(
        repo(),
        two(),
        "",
        StartOpts {
            priority: Some("low".into()),
            ..StartOpts::default()
        },
    );
    flush().await;
    let f = s.get(&flow);
    let why = "waiting for capacity: the 5-hour window is spent (resets 15:00)";
    assert_eq!(
        (fs(&f, "status"), fs(&f, "parkedFor"), ss(&f, 0, "reason")),
        ("gated".into(), "capacity".into(), why.into())
    );
    assert_eq!(
        s.flows.held_starts(),
        [
            json!({ "id": format!("flow:{flow}"), "what": "do two: First", "repoId": "r", "priority": "low", "why": why, "since": now })
        ]
    );
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let a = asked.clone();
    assert_eq!(
        s.flows.resume_capacity_parks(move |harness, priority| {
            a.lock().unwrap().push(format!("{harness} {priority}"));
            false
        }),
        0
    );
    assert_eq!(*asked.lock().unwrap(), ["claude low"]);
    s.runner.st().held.clear();
    assert_eq!(s.flows.resume_capacity_parks(|_, _| true), 1);
    flush().await;
    let f = s.get(&flow);
    assert_eq!(
        (ss(&f, 0, "status"), f.get("parkedFor")),
        ("running".into(), None)
    );
    assert_eq!(s.runner.st().priorities, ["low"]);
    assert!(s.flows.held_starts().is_empty());
}

#[tokio::test]
async fn continuing_a_capacity_park_by_hand_starts_the_step_once_as_interactive() {
    let s = setup();
    s.runner.st().held.insert("low".into());
    let flow = s.start_opts(
        repo(),
        two(),
        "",
        StartOpts {
            priority: Some("low".into()),
            ..StartOpts::default()
        },
    );
    flush().await;
    s.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(ss(&s.get(&flow), 0, "status"), "running");
    assert_eq!(s.runner.st().priorities, ["interactive"]);
    s.end("run1", "done", "first");
    flush().await;
    s.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    // the next step is the flow's own priority again, and still held
    let f = s.get(&flow);
    assert_eq!(
        (ss(&f, 1, "status"), fs(&f, "parkedFor")),
        ("gated".into(), "capacity".into())
    );
}

#[tokio::test]
async fn a_limited_step_resumes_its_session_after_the_reset_waiting_on_normal_a_second_limited_end_in_a_row_fails_it()
 {
    let now = noon();
    let s = setup_with(None, |h| h.now = Some(Box::new(move || now)));
    let flow = s.start(repo(), two());
    s.session("run1", "sess-1");
    s.end_err("run1", "limited", "", "You've hit your limit · resets 3pm");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(
        (fs(&f, "parkedFor"), step(&f, 0)["limited"].clone()),
        ("capacity".into(), json!(1))
    );
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let a = asked.clone();
    s.flows.resume_capacity_parks(move |_, priority| {
        a.lock().unwrap().push(priority.into());
        true
    });
    flush().await;
    assert_eq!(*asked.lock().unwrap(), ["normal"]);
    let spec = &s.specs()[1];
    assert_eq!(
        (spec["resume"].clone(), spec["message"].clone()),
        (json!("sess-1"), json!(CAPACITY_NOTE))
    );
    s.end_err("run2", "limited", "", "You've hit your limit · resets 3pm");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(
        (
            fs(&f, "status"),
            ss(&f, 0, "status"),
            ss(&f, 0, "reason"),
            step(&f, 0).get("limited").cloned()
        ),
        (
            "failed".into(),
            "failed".into(),
            "You've hit your limit · resets 3pm".into(),
            None
        )
    );
}

#[tokio::test]
async fn a_good_end_between_two_limited_ones_starts_the_count_over() {
    let s = setup();
    let flow = s.start(repo(), two());
    s.end_err("run1", "limited", "", "usage limit reached");
    flush().await;
    s.flows.resume_capacity_parks(|_, _| true);
    flush().await;
    s.end("run2", "done", "first");
    flush().await;
    assert!(step(&s.get(&flow), 0).get("limited").is_none());
}

#[tokio::test]
async fn runs_steps_in_order_parks_at_an_ask_gate_continues_on_resume_and_settles_the_outcome() {
    let st = status(0, Some("o/main"), vec![]);
    let st2 = st.clone();
    let s = setup_with(None, move |h| {
        h.status = Some(Box::new(move |_| {
            let st = st2.clone();
            Box::pin(async move { Ok(Some(st)) })
        }))
    });
    let r = Repo {
        status: Some(st),
        ..repo()
    };
    let flow = s
        .flows
        .start(r, two(), "note!", dflt(), StartOpts::default())
        .unwrap();
    assert_eq!(fs(&flow, "status"), "working");
    assert_eq!(sts(&flow), ["running", "pending"]);
    assert_eq!(s.runner.st().notes, ["note!"]);
    let id = fs(&flow, "id");
    s.end("run1", "done", "first done");
    flush().await;
    let f = s.get(&id);
    assert_eq!(fs(&f, "status"), "gated");
    assert_eq!(ss(&f, 0, "summary"), "first done");
    assert_eq!(ss(&f, 0, "status"), "gated");
    s.flows.resume(&id, FlowChoice::Continue).unwrap();
    flush().await;
    let f = s.get(&id);
    assert_eq!(ss(&f, 0, "status"), "passed");
    assert_eq!(f["current"], 1);
    assert!(task(&s.specs()[1]).contains("First: first done"));
    s.end("run2", "done", "second done");
    flush().await;
    let done = s.get(&id);
    assert_eq!(fs(&done, "status"), "done");
    assert_eq!(sts(&done), ["passed", "passed"]);
    assert_eq!(fs(&done, "outcome"), "unchanged");
}

#[tokio::test]
async fn retry_runs_the_same_step_again_with_the_reason_replacing_its_run() {
    let s = setup();
    let flow = s.start(repo(), two());
    s.end("run1", "done", "hmm");
    flush().await;
    s.flows.resume(&flow, FlowChoice::Retry).unwrap();
    flush().await;
    let f = s.get(&flow);
    assert_eq!(f["current"], 0);
    assert_eq!(ss(&f, 0, "runId"), "run2");
    assert!(task(&s.specs()[1]).contains("not accepted because"));
    assert_eq!(s.runner.st().dismissed, ["run1"]);
}

#[tokio::test]
async fn stop_at_a_gate_ends_the_flow_and_skips_the_rest() {
    let s = setup();
    let flow = s.start(repo(), two());
    s.end("run1", "done", "x");
    flush().await;
    s.flows.resume(&flow, FlowChoice::Stop).unwrap();
    let f = s.get(&flow);
    assert_eq!(fs(&f, "status"), "stopped");
    assert_eq!(sts(&f), ["failed", "skipped"]);
}

#[tokio::test]
async fn a_failing_check_fails_the_step_and_the_flow_with_the_output() {
    let checked = wf("---\nblurb: b\n---\n\n## Gate\ncheck: bun test\n\n## After\n\nx\n");
    let s = setup_with(Some(answer(|_| r(1, "1 fail"))), |_| {});
    let flow = s.start(repo(), checked);
    flush().await;
    assert_eq!(*s.checks.lock().unwrap(), ["bun test"]);
    let f = s.get(&flow);
    assert_eq!(fs(&f, "status"), "failed");
    assert_eq!(
        step(&f, 0)["check"],
        json!({ "command": "bun test", "exit": 1, "output": "1 fail" })
    );
    assert_eq!(ss(&f, 0, "status"), "failed");
    assert_eq!(ss(&f, 1, "status"), "skipped");
}

#[tokio::test]
async fn a_steps_check_minutes_reaches_its_check_as_the_time_limit_a_step_without_one_leaves_canopys_own()
 {
    let checked = wf(
        "---\nblurb: b\n---\n\n## Gate\ncheck: bun test\ncheck-minutes: 30\n\n## After\ncheck: true\n\nx\n",
    );
    let s = setup();
    s.start(repo(), checked);
    flush().await;
    let last = s.runner.last();
    s.end(&last, "done", "did x");
    flush().await;
    assert_eq!(*s.limits.lock().unwrap(), [Some(30 * 60_000), None]);
}

#[tokio::test]
async fn a_check_only_step_with_retries_runs_its_check_again_and_parks_once_they_are_spent() {
    let checked =
        wf("---\nblurb: b\n---\n\n## Gate\ncheck: bun test\nretries: 2\n\n## After\n\nx\n");
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let s = setup_with(
        Some(answer(move |_| {
            if c.fetch_add(1, Ordering::SeqCst) + 1 < 3 {
                r(143, "killed")
            } else {
                r(0, "ok")
            }
        })),
        |_| {},
    );
    let flow = s.start(repo(), checked.clone());
    flush().await;
    assert_eq!(
        *s.checks.lock().unwrap(),
        ["bun test", "bun test", "bun test"]
    );
    assert_eq!(ss(&s.get(&flow), 0, "status"), "passed");
    assert_eq!(
        s.specs()
            .iter()
            .map(|x| x["verb"].clone())
            .collect::<Vec<_>>(),
        [json!("t · After")]
    );
    let always = setup_with(Some(answer(|_| r(143, "killed"))), |_| {});
    let parked = always.start(repo(), checked);
    flush().await;
    assert_eq!(always.checks.lock().unwrap().len(), 3);
    assert_eq!(fs(&always.get(&parked), "status"), "gated");
    assert!(always.specs().is_empty());
}

#[tokio::test]
async fn a_check_only_step_starts_no_run_and_passes_on_exit_0() {
    let checked = wf("---\nblurb: b\n---\n\n## Gate\ncheck: true\n\n## After\n\nx\n");
    let s = setup();
    let flow = s.start(repo(), checked);
    flush().await;
    assert_eq!(s.specs().len(), 1);
    assert_eq!(s.specs()[0]["verb"], "t · After");
    assert_eq!(ss(&s.get(&flow), 0, "status"), "passed");
}

#[tokio::test]
async fn a_failed_run_fails_the_flow_a_stopped_run_stops_it() {
    let a = setup();
    let fa = a.start(repo(), two());
    a.end_err("run1", "failed", "", "boom");
    flush().await;
    assert_eq!(fs(&a.get(&fa), "status"), "failed");
    assert_eq!(fs(&a.get(&fa), "error"), "boom");
    let b = setup();
    let fb = b.start(repo(), two());
    b.flows.stop(&fb).unwrap();
    flush().await;
    assert_eq!(b.runner.st().stopped, ["run1"]);
    assert_eq!(fs(&b.get(&fb), "status"), "stopped");
}

#[tokio::test]
async fn the_verdict_gate_goes_on_a_go_parks_with_the_reason_otherwise_and_falls_back_to_ask_without_an_evaluator()
 {
    let v = wf("---\nblurb: b\n---\n\n## One\ngate: verdict\n\nx\n\n## Two\n\ny\n");
    let go = json!({ "outcome": { "choice": "done", "probabilities": { "done": 0.95 } }, "needsYou": { "probability": 0 }, "offScope": { "probability": 0 } });
    let a = setup_with(None, |h| h.evaluator = Some(evaluator_of(go.clone())));
    let fa = a.start(repo(), v.clone());
    a.end("run1", "done", "all good");
    flush().await;
    assert_eq!(step(&a.get(&fa), 0)["verdict"]["go"], true);
    assert_eq!(a.get(&fa)["current"], 1);

    let mut asks = go.clone();
    asks["needsYou"] = json!({ "probability": 0.9 });
    let b = setup_with(None, |h| h.evaluator = Some(evaluator_of(asks)));
    let fb = b.start(repo(), v.clone());
    b.end("run1", "done", "please decide");
    flush().await;
    assert_eq!(fs(&b.get(&fb), "status"), "gated");
    assert_eq!(
        ss(&b.get(&fb), 0, "reason"),
        "the summary asks you something"
    );

    let c = setup();
    let fc = c.start(repo(), v.clone());
    c.end("run1", "done", "x");
    flush().await;
    assert_eq!(fs(&c.get(&fc), "status"), "gated");
    assert!(ss(&c.get(&fc), 0, "reason").contains("no gateway key"));

    let d = setup_with(None, |h| {
        h.evaluator = Some(Box::new(|_| {
            Box::pin(async { Err("gateway down".to_string()) })
        }))
    });
    let fd = d.start(repo(), v);
    d.end("run1", "done", "x");
    flush().await;
    assert!(ss(&d.get(&fd), 0, "reason").contains("gateway down"));
}

#[tokio::test]
async fn mirrors_a_waiting_run_refuses_a_busy_repo_and_dismisses_only_finished_flows() {
    let s = setup();
    let flow = s.start(repo(), two());
    s.set("run1", "waiting");
    assert_eq!(fs(&s.get(&flow), "status"), "waiting");
    assert!(
        s.flows
            .start(repo(), two(), "", dflt(), StartOpts::default())
            .unwrap_err()
            .contains("already")
    );
    assert!(s.flows.dismiss(&flow).unwrap_err().contains("stop"));
    s.set("run1", "working");
    s.flows.stop(&flow).unwrap();
    flush().await;
    s.flows.dismiss(&flow).unwrap();
    assert_eq!(*s.gone.lock().unwrap(), [flow]);
    assert!(s.runner.st().dismissed.contains(&"run1".to_string()));
}

#[tokio::test]
async fn a_run_that_ends_inside_start_is_not_lost() {
    let s = setup();
    s.runner.st().end_in_start = Some(("failed", "", "spawn failed"));
    let flow = s
        .flows
        .start(repo(), two(), "", dflt(), StartOpts::default())
        .unwrap();
    assert_eq!(fs(&flow, "status"), "failed");
    assert_eq!(fs(&flow, "error"), "spawn failed");
    assert!(
        s.flows
            .start(repo(), two(), "", dflt(), StartOpts::default())
            .is_ok()
    );
}

#[tokio::test]
async fn stop_during_a_check_ends_the_flow_and_starts_nothing_else() {
    let checked_two = wf(
        "---\nblurb: b\n---\n\n## First\ncheck: slow\n\nDo the first.\n\n## Second\n\nDo the second.\n",
    );
    let pending = Deferred::<CheckResult>::new();
    let p = pending.clone();
    let s = setup_with(Some(Arc::new(move |_, _| p.future())), |_| {});
    let flow = s.start(repo(), checked_two);
    s.end("run1", "done", "x");
    flush().await;
    assert_eq!(*s.checks.lock().unwrap(), ["slow"]);
    s.flows.stop(&flow).unwrap();
    pending.resolve(r(0, ""));
    flush().await;
    let f = s.get(&flow);
    assert_eq!(fs(&f, "status"), "stopped");
    assert_eq!(sts(&f), ["failed", "skipped"]);
    assert_eq!(s.specs().len(), 1);
}

const GATED: &str = "---\nname: gated\nverb: gate\nblurb: b\n---\n\n## Gates\ntools: read\ncheck: @gates\n\nRun them.\n";

#[tokio::test]
async fn a_step_whose_check_names_tools_gets_them_on_top_of_its_own() {
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let a = asked.clone();
    let s = setup_with(None, move |h| {
        h.check_tools = Some(Box::new(move |_, c| {
            a.lock().unwrap().push(c.into());
            Some(Box::pin(async { Ok(vec!["Bash(cargo test)".to_string()]) }))
        }))
    });
    s.start(repo(), wf(GATED));
    flush().await;
    assert_eq!(*asked.lock().unwrap(), ["@gates"]);
    let tools = s.specs()[0]["allowedTools"].clone();
    assert!(
        tools
            .as_array()
            .unwrap()
            .contains(&json!("Bash(cargo test)"))
    );
    assert!(tools.as_array().unwrap().contains(&json!("Read")));
}

#[tokio::test]
async fn null_starts_the_run_at_once_with_the_steps_tools_alone() {
    let s = setup_with(None, |h| h.check_tools = Some(Box::new(|_, _| None)));
    s.start(repo(), wf(GATED));
    assert!(
        !s.specs()[0]["allowedTools"]
            .as_array()
            .unwrap()
            .contains(&json!("Bash(cargo test)"))
    );
}

fn profiled() -> Value {
    wf("---\nblurb: b\n---\n\n## Plan\n\nThink.\n\n## Review\nagent: review\n\nLook.\n")
}

fn codex() -> Value {
    json!({ "harness": "codex", "model": "gpt-5.5", "effort": "default", "yolo": true, "extra": "" })
}

#[tokio::test]
async fn a_step_naming_a_profile_starts_on_it_the_rest_follow_the_repos_route() {
    let s = setup();
    let asked = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let a = asked.clone();
    let agent: StepAgent = Arc::new(move |profile, workflow, _| {
        assert_eq!(workflow, "t");
        a.lock().unwrap().push(profile.map(String::from));
        Ok(if profile == Some("review") {
            codex()
        } else {
            default_agent()
        })
    });
    let flow = s
        .flows
        .start(repo(), profiled(), "", agent, StartOpts::default())
        .unwrap();
    assert_eq!(
        steps_of(&flow)
            .iter()
            .map(|x| x.get("profile").cloned())
            .collect::<Vec<_>>(),
        [None, Some(json!("review"))]
    );
    s.end("run1", "done", "planned");
    flush().await;
    assert_eq!(*asked.lock().unwrap(), [None, Some("review".to_string())]);
    assert_eq!(
        s.runner
            .st()
            .agents
            .iter()
            .map(|a| a["harness"].clone())
            .collect::<Vec<_>>(),
        [json!("claude"), json!("codex")]
    );
}

#[tokio::test]
async fn settings_handed_over_whole_still_serve_every_step() {
    let s = setup();
    s.flows
        .start(
            repo(),
            profiled(),
            "",
            fixed_agent(codex()),
            StartOpts::default(),
        )
        .unwrap();
    s.end("run1", "done", "planned");
    flush().await;
    assert_eq!(s.runner.st().agents, [codex(), codex()]);
}

#[tokio::test]
async fn restoring_a_trigger_workflow_keeps_its_name_and_job_routing_context() {
    let a = setup();
    let mut workflow = profiled();
    workflow["agentRole"] = json!("job");
    let flow = a.start(repo(), workflow);
    let b = setup();
    let asked = Arc::new(Mutex::new(Vec::<Value>::new()));
    let seen = asked.clone();
    b.flows.restore(
        vec![a.last_record(&flow)],
        &|_| Some(repo()),
        &move |_, _| {
            let seen = seen.clone();
            Arc::new(move |profile, name, role| {
                seen.lock()
                    .unwrap()
                    .push(json!({ "profile": profile, "name": name, "role": role }));
                Ok(default_agent())
            })
        },
    );
    assert_eq!(
        *asked.lock().unwrap(),
        [json!({ "profile": null, "name": "t", "role": "job" })]
    );
}

#[tokio::test]
async fn a_restored_workflow_reports_an_incompatible_new_route_as_failed() {
    let a = setup();
    let flow = a.start(repo(), profiled());
    let b = setup();
    b.flows
        .restore(vec![a.last_record(&flow)], &|_| Some(repo()), &|_, _| {
            Arc::new(|_, _, _| Err("a trigger workflow needs Claude Code".to_string()))
        });
    let f = b.get(&flow);
    assert_eq!(fs(&f, "status"), "failed");
    assert_eq!(
        (ss(&f, 0, "status"), ss(&f, 0, "reason")),
        (
            "failed".into(),
            "a trigger workflow needs Claude Code".into()
        )
    );
    assert_eq!(ss(&f, 1, "status"), "skipped");
    assert!(b.runner.st().agents.is_empty());
}

#[tokio::test]
async fn a_fleet_asks_per_repo_with_the_steps_profile() {
    let s = setup();
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let a = asked.clone();
    let repos = vec![
        Repo {
            id: "a".into(),
            name: "a".into(),
            ..repo()
        },
        Repo {
            id: "b".into(),
            name: "b".into(),
            ..repo()
        },
    ];
    s.flows.start_fleet(
        repos,
        profiled(),
        "",
        Arc::new(move |r, profile| {
            a.lock()
                .unwrap()
                .push(format!("{}:{}", r.id, profile.unwrap_or("-")));
            Ok(if profile.is_some() {
                codex()
            } else {
                default_agent()
            })
        }),
        None,
        None,
    );
    s.end("run1", "done", "x");
    s.end("run2", "done", "x");
    flush().await;
    let mut got = asked.lock().unwrap().clone();
    got.sort();
    assert_eq!(got, ["a:-", "a:review", "b:-", "b:review"]);
    assert_eq!(
        s.runner
            .st()
            .agents
            .iter()
            .filter(|a| a["harness"] == "codex")
            .count(),
        2
    );
}

fn dirty(id: &str) -> Repo {
    Repo {
        id: id.into(),
        name: id.into(),
        path: format!("/tmp/{id}"),
        status: Some(status(0, Some("o/main"), vec![file("a")])),
        ..repo()
    }
}

fn dirty_wf() -> Value {
    wf("---\nblurb: b\nwhen: dirty\n---\n\n## Do\n\nx\n")
}

fn all_default() -> FleetAgent {
    Arc::new(|_, _| Ok(default_agent()))
}

#[tokio::test]
async fn skips_repos_the_precondition_or_the_machine_rules_out_runs_three_at_a_time_and_ends_when_all_have()
 {
    let s = setup();
    let repos = vec![
        dirty("a"),
        dirty("b"),
        dirty("c"),
        dirty("d"),
        Repo {
            id: "clean".into(),
            name: "clean".into(),
            ..repo()
        },
        Repo {
            host: Some("box".into()),
            ..dirty("far")
        },
        Repo {
            forge: Some(json!("x")),
            ..dirty("forge")
        },
        Repo {
            error: Some("nope".into()),
            ..dirty("bad")
        },
    ];
    let fleet = s
        .flows
        .start_fleet(repos, dirty_wf(), "n", all_default(), None, None);
    let skipped: Vec<String> = fleet["repos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            r.get("skipped")
                .and_then(Value::as_str)
                .unwrap_or("run")
                .to_string()
        })
        .collect();
    assert_eq!(
        skipped,
        [
            "run",
            "run",
            "run",
            "run",
            "nothing to commit",
            "agent runs only work on this machine",
            "a forge repo has no checkout",
            "not a readable repo"
        ]
    );
    assert_eq!(s.specs().len(), 3);
    let fid = fleet["id"].clone();
    assert_eq!(
        s.flows
            .list()
            .iter()
            .filter(|f| f.get("fleetId") == Some(&fid))
            .count(),
        3
    );
    s.end("run1", "done", "ok");
    flush().await;
    assert_eq!(s.specs().len(), 4);
    s.end("run2", "done", "ok");
    s.end("run3", "done", "ok");
    s.end("run4", "done", "ok");
    flush().await;
    let f = s.flows.get_fleet(fid.as_str().unwrap()).unwrap();
    assert_eq!(f["status"], "done");
    assert_eq!(
        f["repos"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r.get("flowId").is_some())
            .count(),
        4
    );
    assert_eq!(s.fleets.lock().unwrap().last().unwrap()["status"], "done");
}

#[tokio::test]
async fn a_parked_flow_holds_its_slot() {
    let ask = wf("---\nblurb: b\n---\n\n## Do\ngate: verdict\n\nx\n");
    let s = setup();
    s.flows.start_fleet(
        vec![dirty("a"), dirty("b"), dirty("c"), dirty("d")],
        ask,
        "",
        all_default(),
        None,
        None,
    );
    s.end("run1", "done", "ok");
    flush().await;
    assert_eq!(s.specs().len(), 3);
    let parked = s
        .flows
        .list()
        .into_iter()
        .find(|f| fs(f, "status") == "gated")
        .expect("nothing parked");
    s.flows
        .resume(&fs(&parked, "id"), FlowChoice::Continue)
        .unwrap();
    flush().await;
    assert_eq!(s.specs().len(), 4);
}

#[tokio::test]
async fn stop_ends_the_running_flows_and_drops_the_pending_ones() {
    let s = setup();
    let fleet = s.flows.start_fleet(
        vec![dirty("a"), dirty("b"), dirty("c"), dirty("d")],
        dirty_wf(),
        "",
        all_default(),
        None,
        None,
    );
    let id = fleet["id"].as_str().unwrap().to_string();
    s.flows.stop_fleet(&id).unwrap();
    flush().await;
    let mut stopped = s.runner.st().stopped.clone();
    stopped.sort();
    assert_eq!(stopped, ["run1", "run2", "run3"]);
    let f = s.flows.get_fleet(&id).unwrap();
    assert_eq!(f["status"], "stopped");
    assert_eq!(f["repos"][3]["skipped"], "stopped before it started");
    s.flows.dismiss_fleet(&id).unwrap();
    assert_eq!(*s.fleet_gone.lock().unwrap(), [id]);
}

#[tokio::test]
async fn a_repo_that_is_busy_when_its_turn_comes_is_skipped_not_failed() {
    let s = setup();
    s.start(dirty("a"), two());
    let fleet = s.flows.start_fleet(
        vec![dirty("a"), dirty("b")],
        dirty_wf(),
        "",
        all_default(),
        None,
        None,
    );
    let f = s.flows.get_fleet(fleet["id"].as_str().unwrap()).unwrap();
    assert!(
        f["repos"][0]["skipped"]
            .as_str()
            .unwrap()
            .contains("already has")
    );
    assert_eq!(s.specs().len(), 2);
}

#[tokio::test]
async fn a_fleet_whose_runs_end_inside_start_records_every_flow_id() {
    let s = setup();
    s.runner.st().end_in_start = Some(("done", "ok", ""));
    let fleet = s.flows.start_fleet(
        vec![dirty("a"), dirty("b"), dirty("c")],
        dirty_wf(),
        "",
        all_default(),
        None,
        None,
    );
    flush().await;
    let f = s.flows.get_fleet(fleet["id"].as_str().unwrap()).unwrap();
    assert_eq!(f["status"], "done");
    assert_eq!(
        f["repos"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r.get("flowId").is_some())
            .count(),
        3
    );
    let last = s.fleets.lock().unwrap().last().unwrap().clone();
    assert!(
        last["repos"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r.get("flowId").is_some())
    );
    assert!(s.flows.list().iter().all(|f| fs(f, "status") == "done"));
}

#[tokio::test]
async fn every_step_that_has_run_names_the_run_the_runner_started() {
    let s = setup();
    let flow = s
        .flows
        .start(repo(), two(), "", dflt(), StartOpts::default())
        .unwrap();
    assert_eq!(ss(&flow, 0, "runId"), "run1");
    assert_eq!(s.runner.get("run1").unwrap()["repoId"], "r");
    let id = fs(&flow, "id");
    s.end("run1", "done", "did the first");
    flush().await;
    // The first step is gated; continue so the second one runs too.
    s.flows.resume(&id, FlowChoice::Continue).unwrap();
    flush().await;
    let after = s.get(&id);
    assert_eq!(
        steps_of(&after)
            .iter()
            .map(|x| x["runId"].clone())
            .collect::<Vec<_>>(),
        [json!("run1"), json!("run2")]
    );
    assert!(s.runner.get("run2").is_some());
}
