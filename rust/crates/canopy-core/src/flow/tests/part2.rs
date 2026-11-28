//! flow.test.ts: the judge gate, retries, budgets, records and restore,
//! the stage runner away.

use super::*;

fn meets() -> Value {
    json!({ "fit": { "choice": "meets", "probabilities": { "meets": 0.9 } }, "evidence": { "probability": 0.9 }, "rules": { "probability": 0 } })
}

fn partly() -> Value {
    json!({ "fit": { "choice": "partly", "probabilities": { "partly": 0.9 } }, "evidence": { "probability": 0.9 }, "rules": { "probability": 0 } })
}

const JUDGED: &str = "---\nblurb: b\n---\n\n## Build\n\nBuild it.\n\n## Accept\ngate: judge\nevidence: .canopy/intent.md\n\nDoes it meet the intent?\n\n## Ship\n\nShip it.\n";

type Answers = AnswersHook;

fn judge_recording(states: Log<String>, answers: Value) -> Answers {
    Box::new(move |state| {
        states.lock().unwrap().push(state);
        let a = answers.clone();
        Box::pin(async move { Ok(a) })
    })
}

#[tokio::test]
async fn reads_the_evidence_asks_the_judge_and_goes_on_a_meets() {
    let states: Log<String> = Log::default();
    let asked: Log<Vec<String>> = Log::default();
    let (st, ak) = (states.clone(), asked.clone());
    let s = setup_with(None, move |h| {
        h.judge = Some(judge_recording(st, meets()));
        h.evidence = Some(Box::new(move |_, paths| {
            ak.lock().unwrap().push(paths.to_vec());
            Box::pin(async {
                Ok(vec![EvidenceFile {
                    path: ".canopy/intent.md".into(),
                    text: Some("be useful".into()),
                }])
            })
        }));
    });
    let flow = s.start(repo(), wf(JUDGED));
    s.end("run1", "done", "built");
    flush().await;
    s.end("run2", "done", "it does");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(
        *asked.lock().unwrap(),
        [vec![".canopy/intent.md".to_string()]]
    );
    let state = states.lock().unwrap()[0].clone();
    assert!(state.contains("Task the work was judged against:\nDoes it meet the intent?"));
    assert!(state.contains("Step summary:\nit does"));
    assert!(state.contains("File .canopy/intent.md:\nbe useful"));
    assert_eq!(step(&f, 1)["judgment"]["go"], true);
    assert_eq!(f["current"], 2);
    assert_eq!(ss(&f, 2, "status"), "running");
}

#[tokio::test]
async fn a_sure_miss_parks_as_a_rejection() {
    let mut miss = meets();
    miss["fit"] = json!({ "choice": "misses", "probabilities": { "misses": 0.9 } });
    let s = setup_with(None, |h| h.judge = Some(evaluator_of(miss)));
    let flow = s.start(repo(), wf(JUDGED));
    s.end("run1", "done", "built");
    flush().await;
    s.end("run2", "done", "it does not");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(fs(&f, "status"), "gated");
    assert_eq!(step(&f, 1)["judgment"]["rejected"], true);
    assert_eq!(
        ss(&f, 1, "reason"),
        "the judge says the work misses the intent"
    );
}

#[tokio::test]
async fn without_a_judge_it_asks_a_judge_that_fails_parks_with_the_error() {
    let a = setup();
    let fa = a.start(repo(), wf(JUDGED));
    a.end("run1", "done", "x");
    flush().await;
    a.end("run2", "done", "y");
    flush().await;
    assert_eq!(
        ss(&a.get(&fa), 1, "reason"),
        "no gateway key, so the judgment is yours"
    );

    let b = setup_with(None, |h| {
        h.judge = Some(Box::new(|_| {
            Box::pin(async { Err("gateway down".to_string()) })
        }))
    });
    let fb = b.start(repo(), wf(JUDGED));
    b.end("run1", "done", "x");
    flush().await;
    b.end("run2", "done", "y");
    flush().await;
    assert_eq!(
        ss(&b.get(&fb), 1, "reason"),
        "judgment unavailable: gateway down"
    );
}

#[tokio::test]
async fn evidence_that_cannot_be_read_reaches_the_judge_as_missing() {
    let states: Log<String> = Log::default();
    let st = states.clone();
    let s = setup_with(None, move |h| {
        h.judge = Some(judge_recording(st, meets()));
        h.evidence = Some(Box::new(|_, _| {
            Box::pin(async { Err("EACCES".to_string()) })
        }));
    });
    s.start(repo(), wf(JUDGED));
    s.end("run1", "done", "x");
    flush().await;
    s.end("run2", "done", "y");
    flush().await;
    assert!(states.lock().unwrap()[0].contains("File .canopy/intent.md: (missing)"));
}

pub const CHECKED_RETRY: &str = "---\nblurb: b\n---\n\n## Build\n\nBuild it.\n\n## Test\ncheck: bun test\nretries: 2\nback: Build\n";

/// a check that fails its first `n` calls with `fail`, then passes
pub fn failing_first(n: usize, fail: CheckResult) -> CheckFn {
    let calls = Arc::new(AtomicUsize::new(0));
    answer(move |_| {
        if calls.fetch_add(1, Ordering::SeqCst) < n {
            fail.clone()
        } else {
            r(0, "ok")
        }
    })
}

#[tokio::test]
async fn a_failing_check_goes_back_to_its_back_step_with_the_reason_and_passes_once_the_check_does()
{
    let s = setup_with(Some(failing_first(2, r(1, "2 fail"))), |_| {});
    let flow = s.start(repo(), wf(CHECKED_RETRY));
    s.end("run1", "done", "built");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(f["current"], 0);
    assert_eq!(f["tries"], json!({ "Test": 1 }));
    assert_eq!(
        (
            f["rewinds"][0]["from"].clone(),
            f["rewinds"][0]["to"].clone()
        ),
        (json!("Test"), json!("Build"))
    );
    assert!(
        task(&s.specs()[1])
            .contains("the Test step did not accept the work: check failed with exit 1:\n2 fail")
    );
    assert_eq!(s.runner.st().dismissed, ["run1"]);
    s.end("run2", "done", "built again");
    flush().await;
    s.end("run3", "done", "built a third time");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(fs(&f, "status"), "done");
    assert_eq!(f["tries"], json!({ "Test": 2 }));
}

#[tokio::test]
async fn a_check_that_fails_beside_a_run_at_work_says_so_to_the_retry_and_to_the_reader() {
    // no wait: the check runs with the job still mid-turn, as it does at the wait's limit
    let s = setup_with(Some(answer(|_| r(1, "2 fail"))), |h| {
        h.quiet_wait_ms = Some(0)
    });
    s.runner.st().beside = vec![
        other("job1", "working", "tidy the imports"),
        other("chat1", "idle", "peer sync"),
    ];
    let flow = s.start(repo(), wf(CHECKED_RETRY));
    s.end("run1", "done", "built");
    flush().await;
    let told = task(&s.specs()[1]).to_string();
    assert!(told.contains(&format!(
        "check failed with exit 1:\n2 fail\n\n{}",
        check_beside(&["tidy the imports".into()])
    )));
    assert!(!told.contains("peer sync"));
    s.end("run2", "done", "built again");
    flush().await;
    // the job has ended by the last try: the check that began beside nothing says nothing of it
    s.runner.st().beside.clear();
    s.end("run3", "done", "built a third time");
    flush().await;
    assert_eq!(ss(&s.get(&flow), 1, "reason"), "check failed with exit 1");
    assert!(
        check_beside(&["a".into()])
            .starts_with("Another run was at work in this checkout while the check ran (a)")
    );
    assert!(
        check_beside(&["a".into(), "b".into()])
            .starts_with("2 other runs were at work in this checkout while the check ran (a, b)")
    );
}

#[tokio::test]
async fn out_of_retries_beside_a_run_at_work_the_parked_steps_reason_counts_it() {
    let s = setup_with(Some(answer(|_| r(1, "fail"))), |_| {});
    let mut job = other("job1", "waiting", "");
    job.as_object_mut().unwrap().shift_remove("name");
    s.runner.st().beside = vec![job];
    let flow = s.start(repo(), wf(CHECKED_RETRY));
    for id in ["run1", "run2", "run3"] {
        s.end(id, "done", "x");
        flush().await;
    }
    let f = s.get(&flow);
    assert_eq!(fs(&f, "status"), "gated");
    assert_eq!(
        ss(&f, 1, "reason"),
        "check failed with exit 1, with another run at work in the checkout"
    );
}

#[tokio::test]
async fn it_runs_once_their_turns_end_and_the_step_lists_them_meanwhile() {
    let s = setup_with(None, |h| h.quiet_poll_ms = Some(5));
    s.runner.st().beside = vec![other("job1", "working", "tidy the imports")];
    let flow = s.start(repo(), wf(CHECKED_RETRY));
    s.end("run1", "done", "built");
    flush().await;
    sleep(30).await;
    assert!(s.checks.lock().unwrap().is_empty());
    let f = s.get(&flow);
    assert_eq!(fs(&f, "status"), "working");
    assert_eq!(ss(&f, 1, "status"), "checking");
    assert_eq!(step(&f, 1)["waits"], json!(["tidy the imports"]));
    // the job's turn ends: it sits between turns, and the check goes
    s.runner.st().beside[0]["status"] = json!("idle");
    until(|| !s.checks.lock().unwrap().is_empty()).await;
    flush().await;
    assert_eq!(*s.checks.lock().unwrap(), ["bun test"]);
    let f = s.get(&flow);
    assert_eq!(fs(&f, "status"), "done");
    assert!(step(&f, 1).get("waits").is_none());
    assert!(
        s.changes
            .lock()
            .unwrap()
            .iter()
            .any(|f| step(f, 1).get("waits") == Some(&json!(["tidy the imports"])))
    );
}

#[tokio::test]
async fn at_the_limit_it_runs_anyway_and_a_failure_names_the_run_still_at_work() {
    let s = setup_with(Some(answer(|_| r(1, "2 fail"))), |h| {
        h.quiet_wait_ms = Some(20);
        h.quiet_poll_ms = Some(5);
    });
    s.runner.st().beside = vec![other("job1", "working", "tidy the imports")];
    s.start(repo(), wf(CHECKED_RETRY));
    s.end("run1", "done", "built");
    until(|| !s.checks.lock().unwrap().is_empty()).await;
    flush().await;
    assert_eq!(*s.checks.lock().unwrap(), ["bun test"]);
    assert!(task(&s.specs()[1]).contains(&check_beside(&["tidy the imports".into()])));
}

#[tokio::test]
async fn a_run_waiting_on_a_prompt_and_a_chat_between_turns_hold_nothing_back() {
    let s = setup_with(None, |h| h.quiet_poll_ms = Some(5));
    let mut chat = other("chat1", "idle", "peer sync");
    chat["chat"] = json!(true);
    s.runner.st().beside = vec![other("job1", "waiting", "tidy the imports"), chat];
    let flow = s.start(repo(), wf(CHECKED_RETRY));
    s.end("run1", "done", "built");
    flush().await;
    assert_eq!(*s.checks.lock().unwrap(), ["bun test"]);
    assert_eq!(fs(&s.get(&flow), "status"), "done");
}

#[tokio::test]
async fn a_stop_while_it_waits_ends_the_flow_and_the_check_never_runs() {
    let s = setup_with(None, |h| h.quiet_poll_ms = Some(5));
    s.runner.st().beside = vec![other("job1", "working", "tidy the imports")];
    let flow = s.start(repo(), wf(CHECKED_RETRY));
    s.end("run1", "done", "built");
    flush().await;
    assert_eq!(step(&s.get(&flow), 1)["waits"], json!(["tidy the imports"]));
    s.flows.stop(&flow).unwrap();
    until(|| fs(&s.get(&flow), "status") == "stopped").await;
    let f = s.get(&flow);
    assert_eq!(fs(&f, "status"), "stopped");
    assert_eq!(
        (ss(&f, 1, "status"), ss(&f, 1, "reason")),
        ("failed".into(), "stopped".into())
    );
    assert!(step(&f, 1).get("waits").is_none());
    assert!(s.checks.lock().unwrap().is_empty());
}

#[tokio::test]
async fn out_of_retries_a_failing_check_parks_the_flow() {
    let s = setup_with(Some(answer(|_| r(1, "fail"))), |_| {});
    let flow = s.start(repo(), wf(CHECKED_RETRY));
    for id in ["run1", "run2", "run3"] {
        s.end(id, "done", "x");
        flush().await;
    }
    let f = s.get(&flow);
    assert_eq!(fs(&f, "status"), "gated");
    assert_eq!(ss(&f, 1, "reason"), "check failed with exit 1");
    assert_eq!(s.specs().len(), 3);
}

#[tokio::test]
async fn the_retry_reason_stays_while_the_rewound_to_step_runs_and_goes_once_it_passes() {
    let s = setup_with(Some(failing_first(1, r(1, "bad"))), |_| {});
    let flow = s.start(repo(), wf(CHECKED_RETRY));
    s.end("run1", "done", "built");
    flush().await;
    assert!(fs(&s.get(&flow), "retryReason").contains("the Test step did not accept the work"));
    s.end("run2", "done", "again");
    flush().await;
    assert!(s.get(&flow).get("retryReason").is_none());
}

#[tokio::test]
async fn a_judge_that_says_partly_sends_the_work_back_then_parks_once_retries_run_out() {
    let j = wf(
        "---\nblurb: b\n---\n\n## Build\n\nBuild.\n\n## Accept\ngate: judge\nretries: 1\nback: Build\n\nJudge.\n",
    );
    let s = setup_with(None, |h| h.judge = Some(evaluator_of(partly())));
    let flow = s.start(repo(), j);
    for id in ["run1", "run2", "run3", "run4"] {
        s.end(id, "done", "x");
        flush().await;
    }
    let f = s.get(&flow);
    assert_eq!(fs(&f, "status"), "gated");
    assert_eq!(f["current"], 1);
    assert_eq!(
        ss(&f, 1, "reason"),
        "the judge says it only partly meets the intent"
    );
    assert_eq!(s.specs().len(), 4);
}

#[tokio::test]
async fn a_rejection_and_a_missing_evaluator_never_retry() {
    let j = wf("---\nblurb: b\n---\n\n## Accept\ngate: judge\nretries: 2\n\nJudge.\n");
    let miss = json!({ "fit": { "choice": "misses", "probabilities": { "misses": 0.9 } }, "evidence": { "probability": 0.9 }, "rules": { "probability": 0 } });
    let a = setup_with(None, |h| h.judge = Some(evaluator_of(miss)));
    let fa = a.start(repo(), j);
    a.end("run1", "done", "x");
    flush().await;
    assert_eq!(fs(&a.get(&fa), "status"), "gated");
    assert!(a.get(&fa).get("tries").is_none());

    let v = wf("---\nblurb: b\n---\n\n## One\ngate: verdict\nretries: 2\n\nx\n");
    let b = setup();
    let fb = b.start(repo(), v);
    b.end("run1", "done", "x");
    flush().await;
    assert!(ss(&b.get(&fb), 0, "reason").contains("no gateway key"));
    assert!(b.get(&fb).get("tries").is_none());
}

#[test]
fn over_budget_says_which_limit_was_reached_runs_first() {
    assert_eq!(over_budget(None, 99.0, 9e9), None);
    let b = |runs: i64, hours: i64| json!({ "runs": runs, "hours": hours });
    assert_eq!(over_budget(Some(&b(3, 1)), 2.0, 0.0), None);
    assert_eq!(
        over_budget(Some(&b(3, 1)), 3.0, 0.0).as_deref(),
        Some("budget spent: 3 runs")
    );
    assert_eq!(
        over_budget(Some(&b(1, 1)), 1.0, 0.0).as_deref(),
        Some("budget spent: 1 run")
    );
    assert_eq!(
        over_budget(Some(&b(3, 1)), 1.0, 3_600_000.0).as_deref(),
        Some("budget spent: 1h")
    );
}

fn abc(budget: &str) -> Value {
    wf(&format!(
        "---\nblurb: b\nbudget: {budget}\n---\n\n## A\n\na\n\n## B\n\nb\n\n## C\n\nc\n"
    ))
}

/// a clock the test moves
fn clock() -> (Arc<AtomicI64>, impl FnOnce(&mut FlowHooks)) {
    let t = Arc::new(AtomicI64::new(0));
    let c = t.clone();
    (t, move |h: &mut FlowHooks| {
        h.now = Some(Box::new(move || c.load(Ordering::SeqCst)))
    })
}

#[tokio::test]
async fn parks_before_the_run_that_would_pass_the_run_budget_continue_grants_one_more_step() {
    let s = setup();
    let flow = s
        .flows
        .start(repo(), abc("2 runs, 9h"), "", dflt(), StartOpts::default())
        .unwrap();
    assert_eq!(flow["budget"], json!({ "runs": 2, "hours": 9 }));
    let id = fs(&flow, "id");
    s.end("run1", "done", "a");
    flush().await;
    s.end("run2", "done", "b");
    flush().await;
    let f = s.get(&id);
    assert_eq!(fs(&f, "status"), "gated");
    assert_eq!(fs(&f, "parkedFor"), "budget");
    assert_eq!(ss(&f, 2, "reason"), "budget spent: 2 runs");
    assert_eq!(f["spent"]["runs"], 2);
    s.flows.resume(&id, FlowChoice::Continue).unwrap();
    flush().await;
    let f = s.get(&id);
    assert!(f.get("parkedFor").is_none());
    assert_eq!(ss(&f, 2, "status"), "running");
    s.end("run3", "done", "c");
    flush().await;
    assert_eq!(fs(&s.get(&id), "status"), "done");
}

#[tokio::test]
async fn parks_on_working_time() {
    let (t, hook) = clock();
    let s = setup_with(None, hook);
    let flow = s.start(repo(), abc("9 runs, 1h"));
    t.store(3_600_000, Ordering::SeqCst);
    s.end("run1", "done", "a");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(ss(&f, 1, "reason"), "budget spent: 1h");
    assert_eq!(f["spent"]["workMs"], 3_600_000);
}

#[tokio::test]
async fn time_waiting_on_a_prompt_or_parked_at_a_gate_is_not_counted() {
    let (t, hook) = clock();
    let w = wf("---\nblurb: b\nbudget: 9 runs, 1h\n---\n\n## A\ngate: ask\n\na\n\n## B\n\nb\n");
    let s = setup_with(None, hook);
    let flow = s.start(repo(), w);
    t.store(10 * 60_000, Ordering::SeqCst);
    s.set("run1", "waiting");
    t.fetch_add(2 * 3_600_000, Ordering::SeqCst);
    s.set("run1", "working");
    t.fetch_add(5 * 60_000, Ordering::SeqCst);
    s.end("run1", "done", "a");
    flush().await;
    t.fetch_add(5 * 3_600_000, Ordering::SeqCst);
    s.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    let f = s.get(&flow);
    assert_eq!(f["spent"]["workMs"], 15 * 60_000);
    assert_eq!(ss(&f, 1, "status"), "running");
}

#[tokio::test]
async fn stop_at_a_budget_park_stops_the_flow() {
    let s = setup();
    let flow = s.start(repo(), abc("1 run, 9h"));
    s.end("run1", "done", "a");
    flush().await;
    s.flows.resume(&flow, FlowChoice::Stop).unwrap();
    assert_eq!(fs(&s.get(&flow), "status"), "stopped");
}

fn restore_into(b: &S, rec: Value, repo_for: Option<Repo>) -> Vec<String> {
    b.flows
        .restore(vec![rec], &move |_| repo_for.clone(), &same_agent)
}

#[tokio::test]
async fn a_gated_flow_comes_back_gated_and_goes_on_from_its_snapshot() {
    let a = setup();
    let flow = a.start(repo(), two());
    a.end("run1", "done", "first done");
    flush().await;
    let b = setup();
    restore_into(&b, a.last_record(&flow), Some(repo()));
    assert_eq!(fs(&b.get(&flow), "status"), "gated");
    assert!(b.specs().is_empty());
    b.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(b.specs()[0]["verb"], "do two · Second");
    assert!(task(&b.specs()[0]).contains("First: first done"));
}

#[tokio::test]
async fn a_flow_caught_mid_step_reruns_that_step_with_the_restart_note_the_rerun_counted() {
    let a = setup();
    let flow = a.start(repo(), two());
    let b = setup();
    restore_into(&b, a.last_record(&flow), Some(repo()));
    assert!(task(&b.specs()[0]).starts_with(RESTART_NOTE));
    let f = b.get(&flow);
    assert_eq!(
        (ss(&f, 0, "status"), ss(&f, 0, "runId")),
        ("running".into(), "run1".into())
    );
    assert_eq!(f["spent"]["runs"], 2);
    assert!(f.get("restarted").is_none());
}

#[tokio::test]
async fn the_retry_count_survives_so_a_flow_with_one_retry_left_gets_exactly_one() {
    let a = setup_with(Some(answer(|_| r(1, "fail"))), |_| {});
    let flow = a.start(repo(), wf(CHECKED_RETRY));
    a.end("run1", "done", "x");
    flush().await;
    let rec = a.last_record(&flow);
    assert_eq!(rec["flow"]["tries"], json!({ "Test": 1 }));
    let b = setup_with(Some(answer(|_| r(1, "fail"))), |_| {});
    restore_into(&b, rec, Some(repo()));
    assert!(task(&b.specs()[0]).contains(RESTART_NOTE));
    assert!(task(&b.specs()[0]).contains("the Test step did not accept the work"));
    b.end("run1", "done", "x");
    flush().await;
    b.end("run2", "done", "x");
    flush().await;
    let f = b.get(&flow);
    assert_eq!(fs(&f, "status"), "gated");
    assert_eq!(ss(&f, 1, "reason"), "check failed with exit 1");
    assert_eq!(f["tries"], json!({ "Test": 2 }));
    assert_eq!(b.specs().len(), 2);
}

#[tokio::test]
async fn a_budget_park_still_resumes_after_a_restart() {
    let w = wf("---\nblurb: b\nbudget: 1 run, 9h\n---\n\n## A\n\na\n\n## B\n\nb\n");
    let a = setup();
    let flow = a.start(repo(), w);
    a.end("run1", "done", "a");
    flush().await;
    let b = setup();
    restore_into(&b, a.last_record(&flow), Some(repo()));
    assert_eq!(fs(&b.get(&flow), "parkedFor"), "budget");
    b.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(ss(&b.get(&flow), 1, "status"), "running");
}

#[tokio::test]
async fn a_flow_whose_repo_left_the_scan_fails_with_the_reason_a_finished_one_stays_finished_a_fleet_id_is_dropped()
 {
    let a = setup();
    let working = a.start(repo(), two());
    let mut rec = a.last_record(&working);
    rec["flow"]["fleetId"] = json!("gone");
    let b = setup();
    restore_into(&b, rec, None);
    let f = b.get(&working);
    assert_eq!(fs(&f, "status"), "failed");
    assert_eq!(fs(&f, "error"), "the repo is not in the scan any more");
    assert!(f.get("fleetId").is_none());
    assert!(b.specs().is_empty());

    let c = setup();
    let done = c.start(repo(), two());
    c.flows.stop(&done).unwrap();
    flush().await;
    let d = setup();
    restore_into(&d, c.last_record(&done), Some(repo()));
    assert_eq!(fs(&d.get(&done), "status"), "stopped");
    assert!(d.specs().is_empty());
}

#[tokio::test]
async fn restoring_a_gated_and_a_finished_record_emits_nothing() {
    let a = setup();
    let gated = a.start(repo(), two());
    a.end("run1", "done", "x");
    flush().await;
    let c = setup();
    let done = c.start(repo(), two());
    c.flows.stop(&done).unwrap();
    flush().await;
    let b = setup();
    b.flows.restore(
        vec![a.last_record(&gated), c.last_record(&done)],
        &|_| Some(repo()),
        &same_agent,
    );
    assert_eq!(fs(&b.get(&gated), "status"), "gated");
    assert_eq!(fs(&b.get(&done), "status"), "stopped");
    assert!(b.changes.lock().unwrap().is_empty());
    assert!(b.saved.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_record_carries_the_live_working_time_not_the_banked_one() {
    let (t, hook) = clock();
    let w = wf("---\nblurb: b\n---\n\n## A\n\na\n\n## B\n\nb\n");
    let a = setup_with(None, hook);
    let flow = a.start(repo(), w);
    t.store(5000, Ordering::SeqCst);
    a.end("run1", "done", "a");
    flush().await;
    // step B started with the clock still running, so nothing is banked yet
    assert_eq!(a.get(&flow)["spent"]["workMs"], 0);
    assert_eq!(a.last_record(&flow)["flow"]["spent"]["workMs"], 5000);
}

#[tokio::test]
async fn a_gated_flow_whose_repo_left_the_scan_fails() {
    let a = setup();
    let flow = a.start(repo(), two());
    a.end("run1", "done", "x");
    flush().await;
    let b = setup();
    restore_into(&b, a.last_record(&flow), None);
    assert_eq!(fs(&b.get(&flow), "status"), "failed");
    assert_eq!(
        fs(&b.get(&flow), "error"),
        "the repo is not in the scan any more"
    );
}

#[tokio::test]
async fn detach_stops_saving_so_a_server_stopping_does_not_save_every_flow_as_stopped() {
    let a = setup();
    let flow = a.start(repo(), two());
    a.end("run1", "done", "x");
    flush().await;
    let before = a.saved.lock().unwrap().len();
    a.flows.detach();
    a.flows.stop_all();
    assert_eq!(fs(&a.get(&flow), "status"), "stopped");
    assert_eq!(a.saved.lock().unwrap().len(), before);
    assert_eq!(a.last_record(&flow)["flow"]["status"], "gated");
}

#[tokio::test]
async fn one_bad_record_is_skipped_with_a_line_naming_it_and_the_rest_come_back() {
    let a = setup();
    let flow = a.start(repo(), two());
    a.end("run1", "done", "x");
    flush().await;
    let good = a.last_record(&flow);
    let mut bad = a.last_record(&flow);
    // steps that are no objects, which the engine cannot reset
    bad["flow"]["id"] = json!("badbad01");
    bad["flow"]["status"] = json!("working");
    bad["flow"]["steps"] = json!(["x", "y"]);
    let b = setup();
    let logged = b
        .flows
        .restore(vec![bad, good], &|_| Some(repo()), &same_agent);
    assert!(b.flows.get("badbad01").is_none());
    assert_eq!(fs(&b.get(&flow), "status"), "gated");
    assert_eq!(logged.len(), 1);
    assert!(logged[0].contains("badbad01"));
}

#[tokio::test]
async fn a_repo_is_found_by_its_path_and_the_flow_takes_the_id_it_has_in_this_scan() {
    let a = setup();
    let flow = a.start(repo(), two());
    a.end("run1", "done", "x");
    flush().await;
    let mut rec = a.last_record(&flow);
    assert_eq!(rec["repoPath"], "/tmp/r");
    rec["flow"]["repoId"] = json!("an-id-from-another-root");
    let b = setup();
    b.flows.restore(
        vec![rec],
        &|path| (path == "/tmp/r").then(repo),
        &same_agent,
    );
    assert_eq!(fs(&b.get(&flow), "status"), "gated");
    assert_eq!(fs(&b.get(&flow), "repoId"), "r");
}

#[tokio::test]
async fn a_status_read_that_lands_after_the_flow_was_dismissed_neither_saves_nor_emits_it() {
    let answer = Deferred::<Option<RepoStatus>>::new();
    let ans = answer.clone();
    let a = setup_with(None, move |h| {
        h.status = Some(Box::new(move |_| {
            let f = ans.future();
            Box::pin(async move { Ok(f.await) })
        }))
    });
    let flow = a.start(repo(), two());
    a.flows.stop(&flow).unwrap();
    a.flows.dismiss(&flow).unwrap();
    let saves = a.saved.lock().unwrap().len();
    let changes = a.changes.lock().unwrap().len();
    answer.resolve(Some(status(0, None, vec![])));
    flush().await;
    flush().await;
    assert_eq!(a.saved.lock().unwrap().len(), saves);
    assert_eq!(a.changes.lock().unwrap().len(), changes);
}

#[tokio::test]
async fn dismissing_forgets_the_record() {
    let a = setup();
    let flow = a.start(repo(), two());
    a.flows.stop(&flow).unwrap();
    flush().await;
    a.flows.dismiss(&flow).unwrap();
    assert_eq!(*a.forgotten.lock().unwrap(), [flow]);
}

#[tokio::test]
async fn a_step_whose_start_finds_the_stage_runner_away_parks_and_resume_runs_it() {
    let s = setup();
    s.runner.st().away = true;
    let f = s.start(repo(), two());
    let now = s.get(&f);
    assert_eq!(fs(&now, "status"), "gated");
    assert_eq!(fs(&now, "parkedFor"), "stage");
    assert!(ss(&now, 0, "reason").contains("the stage runner is not answering"));
    assert_eq!(now["spent"]["runs"], 0);
    s.runner.st().away = false;
    s.flows.resume(&f, FlowChoice::Continue).unwrap();
    flush().await;
    let now = s.get(&f);
    assert_eq!(fs(&now, "status"), "working");
    assert!(now.get("parkedFor").is_none());
    assert_eq!(
        (ss(&now, 0, "status"), ss(&now, 0, "runId")),
        ("running".into(), "run1".into())
    );
    // no extra step was granted: the stage park is not a budget
    assert!(now.get("grace").is_none());
}

#[tokio::test]
async fn any_other_throw_at_a_steps_start_still_fails_the_flow() {
    let s = setup();
    s.runner.st().refuse = Some("r already has a run going".into());
    let f = s.start(repo(), two());
    assert_eq!(fs(&s.get(&f), "status"), "failed");
}

#[tokio::test]
async fn a_restored_mid_step_flow_that_finds_the_runner_away_keeps_its_restart_note_for_the_rerun()
{
    let a = setup();
    let flow = a.start(repo(), two());
    let b = setup();
    b.runner.st().away = true;
    restore_into(&b, a.last_record(&flow), Some(repo()));
    assert_eq!(fs(&b.get(&flow), "parkedFor"), "stage");
    b.runner.st().away = false;
    b.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    assert!(task(&b.specs()[0]).starts_with(RESTART_NOTE));
}

#[tokio::test]
async fn a_seeds_workflow_waits_for_the_run_at_work_in_the_seed_where_any_other_checkout_takes_one_beside_it()
 {
    let s = setup();
    s.runner.start_direct(&seed(), "ask", "busy");
    assert_eq!(
        s.flows
            .start(seed(), two(), "", dflt(), StartOpts::default())
            .unwrap_err(),
        "coin already has a run going (ask)"
    );
    s.runner.start_direct(&repo(), "ask", "busy");
    assert_eq!(
        fs(
            &s.flows
                .start(repo(), two(), "", dflt(), StartOpts::default())
                .unwrap(),
            "status"
        ),
        "working"
    );
}

#[tokio::test]
async fn a_seed_run_whose_error_names_the_stage_runner_while_the_runner_answered_is_a_failed_run_and_never_a_stage_park()
 {
    let s = setup();
    let f = s.start(seed(), two());
    // what a stage could print to its own stderr before it exits
    s.end_err(
        "run1",
        "failed",
        "",
        &format!("Claude Code exited (code 1) without a result: {STAGE_AWAY}"),
    );
    flush().await;
    // it waits for the user, as any failed run on a seed does; no hello runs it again
    let now = s.get(&f);
    assert_eq!(
        (fs(&now, "status"), fs(&now, "parkedFor")),
        ("gated".into(), "failed".into())
    );
    assert_eq!(s.flows.resume_stage_parks(), 0);
    assert_eq!(s.specs().len(), 1);
}

#[tokio::test]
async fn a_non_seed_run_whose_error_happens_to_name_the_stage_runner_still_fails() {
    let s = setup();
    let f = s.start(repo(), two());
    s.end_err(
        "run1",
        "failed",
        "",
        &format!("Claude Code exited (code 1) without a result: {STAGE_AWAY}"),
    );
    flush().await;
    assert_eq!(fs(&s.get(&f), "status"), "failed");
    assert!(s.get(&f).get("parkedFor").is_none());
}

const BUILD_CHECKED: &str = "---\nblurb: b\n---\n\n## Build\ncheck: bun test\nretries: 1\n\nBuild it.\n\n## Ship\n\nShip it.\n";

/// away on the first call, then ok
fn away_first() -> CheckFn {
    let calls = Arc::new(AtomicUsize::new(0));
    answer(move |_| {
        if calls.fetch_add(1, Ordering::SeqCst) == 0 {
            away(STAGE_AWAY)
        } else {
            r(0, "ok")
        }
    })
}

#[tokio::test]
async fn a_check_that_finds_the_stage_runner_away_parks_without_spending_a_retry_and_resume_reruns_the_check_alone()
 {
    let s = setup_with(Some(away_first()), |_| {});
    let f = s.start(seed(), wf(BUILD_CHECKED));
    s.end("run1", "done", "built it");
    flush().await;
    let now = s.get(&f);
    assert_eq!(fs(&now, "status"), "gated");
    assert_eq!(fs(&now, "parkedFor"), "stage");
    assert_eq!(now["stageCheck"], true);
    assert!(now.get("tries").is_none());
    assert_eq!(ss(&now, 0, "reason"), STAGE_AWAY);
    assert_eq!(ss(&now, 0, "summary"), "built it");
    s.flows.resume(&f, FlowChoice::Continue).unwrap();
    flush().await;
    let now = s.get(&f);
    assert_eq!(*s.checks.lock().unwrap(), ["bun test", "bun test"]);
    // the agent's step is not run again: the next run is the Ship step's
    assert_eq!(s.specs().len(), 2);
    assert!(s.specs()[1]["verb"].as_str().unwrap().contains("Ship"));
    assert!(now.get("parkedFor").is_none());
    assert!(now.get("stageCheck").is_none());
    assert_eq!(
        (ss(&now, 0, "status"), ss(&now, 0, "summary")),
        ("passed".into(), "built it".into())
    );
    assert_eq!(
        step(&now, 0)["check"],
        json!({ "command": "bun test", "exit": 0, "output": "ok" })
    );
    assert_eq!(ss(&now, 1, "status"), "running");
}

#[tokio::test]
async fn a_check_parked_for_the_stage_runner_comes_back_from_a_restart_still_a_check_park() {
    let a = setup_with(Some(answer(|_| away(STAGE_AWAY))), |_| {});
    let f = a.start(seed(), wf(BUILD_CHECKED));
    a.end("run1", "done", "built it");
    flush().await;
    assert_eq!(a.get(&f)["stageCheck"], true);
    let b = setup();
    restore_into(&b, a.last_record(&f), Some(seed()));
    let now = b.get(&f);
    assert_eq!(
        (
            fs(&now, "status"),
            fs(&now, "parkedFor"),
            now["stageCheck"].clone()
        ),
        ("gated".into(), "stage".into(), json!(true))
    );
    b.flows.resume(&f, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(*b.checks.lock().unwrap(), ["bun test"]);
    // the agent's step is not run again: the one run is the Ship step's
    assert_eq!(b.specs().len(), 1);
    assert!(b.specs()[0]["verb"].as_str().unwrap().contains("Ship"));
    let now = b.get(&f);
    assert_eq!(
        (ss(&now, 0, "status"), ss(&now, 0, "summary")),
        ("passed".into(), "built it".into())
    );
}

#[tokio::test]
async fn a_check_only_step_that_finds_the_runner_away_parks_and_resume_reruns_its_check_not_the_step_it_goes_back_to()
 {
    let s = setup_with(Some(away_first()), |_| {});
    let f = s.start(seed(), wf(CHECKED_RETRY));
    s.end("run1", "done", "built");
    flush().await;
    let now = s.get(&f);
    assert_eq!(
        (
            fs(&now, "status"),
            fs(&now, "parkedFor"),
            now["current"].clone()
        ),
        ("gated".into(), "stage".into(), json!(1))
    );
    s.flows.resume(&f, FlowChoice::Retry).unwrap();
    flush().await;
    assert_eq!(s.specs().len(), 1);
    assert_eq!(fs(&s.get(&f), "status"), "done");
    assert!(s.get(&f).get("tries").is_none());
}

#[tokio::test]
async fn a_check_park_gives_the_words_the_check_gave_as_when_no_runner_is_set_up() {
    let why =
        "stages need the stage runner (CANOPY_STAGE_SOCKET), or CANOPY_INCUBATOR_UNISOLATED=1";
    let s = setup_with(Some(answer(move |_| away(why))), |_| {});
    let f = s.start(seed(), wf(BUILD_CHECKED));
    s.end("run1", "done", "built it");
    flush().await;
    let now = s.get(&f);
    assert_eq!(
        (
            fs(&now, "status"),
            fs(&now, "parkedFor"),
            now["stageCheck"].clone()
        ),
        ("gated".into(), "stage".into(), json!(true))
    );
    assert_eq!(ss(&now, 0, "reason"), why);
}

#[tokio::test]
async fn a_check_that_only_prints_the_runners_words_and_exits_127_is_a_failed_check_not_a_park() {
    let s = setup_with(Some(answer(|_| r(127, STAGE_AWAY))), |_| {});
    let f = s.start(seed(), wf(BUILD_CHECKED));
    s.end("run1", "done", "built it");
    flush().await;
    assert!(s.get(&f).get("parkedFor").is_none());
    assert_eq!(s.get(&f)["tries"], json!({ "Build": 1 }));
}

#[tokio::test]
async fn a_step_parked_at_its_start_runs_again() {
    let s = setup();
    s.runner.st().away = true;
    let f = s.start(seed(), two());
    assert_eq!(fs(&s.get(&f), "parkedFor"), "stage");
    s.runner.st().away = false;
    assert_eq!(s.flows.resume_stage_parks(), 1);
    flush().await;
    let now = s.get(&f);
    assert!(now.get("parkedFor").is_none());
    assert_eq!(
        (ss(&now, 0, "status"), ss(&now, 0, "runId")),
        ("running".into(), "run1".into())
    );
}

#[tokio::test]
async fn a_step_whose_run_lost_the_runner_runs_again() {
    let s = setup();
    let f = s.start(seed(), two());
    s.end_away(
        "run1",
        &format!("Claude Code exited (code 127) without a result: {STAGE_AWAY}"),
    );
    flush().await;
    assert_eq!(fs(&s.get(&f), "parkedFor"), "stage");
    assert_eq!(s.flows.resume_stage_parks(), 1);
    flush().await;
    let now = s.get(&f);
    assert_eq!(
        (ss(&now, 0, "status"), ss(&now, 0, "runId")),
        ("running".into(), "run2".into())
    );
}

#[tokio::test]
async fn a_check_park_reruns_the_check_alone() {
    let s = setup_with(Some(away_first()), |_| {});
    let f = s.start(seed(), wf(BUILD_CHECKED));
    s.end("run1", "done", "built it");
    flush().await;
    assert_eq!(s.get(&f)["stageCheck"], true);
    assert_eq!(s.flows.resume_stage_parks(), 1);
    flush().await;
    assert_eq!(*s.checks.lock().unwrap(), ["bun test", "bun test"]);
    assert_eq!(s.specs().len(), 2);
    assert!(s.specs()[1]["verb"].as_str().unwrap().contains("Ship"));
    let now = s.get(&f);
    assert_eq!(
        (ss(&now, 0, "status"), ss(&now, 0, "summary")),
        ("passed".into(), "built it".into())
    );
}

#[tokio::test]
async fn a_users_gate_and_a_budget_park_stay_as_they_are() {
    let gate = setup();
    let g = gate.start(seed(), two());
    gate.end("run1", "done", "first");
    flush().await;
    assert_eq!(fs(&gate.get(&g), "status"), "gated");
    assert!(gate.get(&g).get("parkedFor").is_none());
    assert_eq!(gate.flows.resume_stage_parks(), 0);
    flush().await;
    assert_eq!(fs(&gate.get(&g), "status"), "gated");
    assert_eq!(gate.specs().len(), 1);

    let budget = setup();
    let w = wf("---\nblurb: b\nbudget: 1 run, 9h\n---\n\n## A\n\na\n\n## B\n\nb\n");
    let b = budget.start(seed(), w);
    budget.end("run1", "done", "a");
    flush().await;
    let now = budget.get(&b);
    assert_eq!(
        (fs(&now, "status"), fs(&now, "parkedFor")),
        ("gated".into(), "budget".into())
    );
    assert_eq!(budget.flows.resume_stage_parks(), 0);
    flush().await;
    let now = budget.get(&b);
    assert_eq!(
        (fs(&now, "status"), fs(&now, "parkedFor")),
        ("gated".into(), "budget".into())
    );
    assert_eq!(budget.specs().len(), 1);
}

#[tokio::test]
async fn a_step_run_that_ends_because_the_stage_runner_went_away_parks_too() {
    let s = setup();
    let f = s.start(seed(), two());
    s.end_away(
        "run1",
        &format!("Claude Code exited (code 127) without a result: {STAGE_AWAY}: connect ENOENT /run/canopy-stage/stage.sock"),
    );
    flush().await;
    let now = s.get(&f);
    assert_eq!(fs(&now, "status"), "gated");
    assert_eq!(fs(&now, "parkedFor"), "stage");
    s.flows.resume(&f, FlowChoice::Continue).unwrap();
    flush().await;
    let now = s.get(&f);
    assert_eq!(
        (ss(&now, 0, "status"), ss(&now, 0, "runId")),
        ("running".into(), "run2".into())
    );
}
