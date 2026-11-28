//! flow.test.ts: resumed sessions, starts sent twice, stops, flows on a
//! branch, a card's loadout, the graph (FR-034) and the engine reviews.

use super::part2::{CHECKED_RETRY, failing_first};
use super::*;

fn codex_agent() -> Value {
    json!({ "harness": "codex", "model": "default", "effort": "default", "yolo": true, "extra": "" })
}

fn restore_into(b: &S, rec: Value, r: Repo) {
    b.flows
        .restore(vec![rec], &move |_| Some(r.clone()), &same_agent);
}

#[tokio::test]
async fn the_steps_session_is_saved_as_soon_as_the_harness_names_it() {
    let a = setup();
    let flow = a.start(repo(), two());
    a.session("run1", "s1");
    let rec = a.last_record(&flow);
    assert_eq!(
        (
            rec["flow"]["steps"][0]["session"].clone(),
            rec["flow"]["steps"][0]["harness"].clone()
        ),
        (json!("s1"), json!("claude"))
    );
}

#[tokio::test]
async fn a_flow_caught_mid_step_resumes_the_steps_claude_session_with_the_resume_note() {
    let a = setup();
    let flow = a.start(repo(), two());
    a.session("run1", "s1");
    let b = setup();
    restore_into(&b, a.last_record(&flow), repo());
    assert_eq!(b.specs()[0]["resume"], "s1");
    assert_eq!(b.specs()[0]["message"], RESUME_NOTE);
    let f = b.get(&flow);
    assert_eq!(
        (ss(&f, 0, "status"), ss(&f, 0, "runId")),
        ("running".into(), "run1".into())
    );
}

#[tokio::test]
async fn a_codex_session_or_a_step_that_would_now_run_on_codex_starts_fresh_with_the_restart_note()
{
    let a = setup();
    let ca = fs(
        &a.flows
            .start(
                repo(),
                two(),
                "",
                fixed_agent(codex_agent()),
                StartOpts::default(),
            )
            .unwrap(),
        "id",
    );
    a.session("run1", "t1");
    let b = setup();
    b.flows
        .restore(vec![a.last_record(&ca)], &|_| Some(repo()), &|_, _| {
            fixed_agent(codex_agent())
        });
    assert!(b.specs()[0].get("resume").is_none());
    assert!(task(&b.specs()[0]).starts_with(RESTART_NOTE));

    let c = setup();
    let cc = c.start(repo(), two());
    c.session("run1", "s1");
    let d = setup();
    d.flows
        .restore(vec![c.last_record(&cc)], &|_| Some(repo()), &|_, _| {
            fixed_agent(codex_agent())
        });
    assert!(d.specs()[0].get("resume").is_none());
    assert!(task(&d.specs()[0]).starts_with(RESTART_NOTE));
}

#[tokio::test]
async fn a_resume_that_fails_before_a_turn_falls_back_once_to_a_fresh_run_with_the_restart_note() {
    let a = setup();
    let flow = a.start(repo(), two());
    a.session("run1", "s1");
    let b = setup();
    restore_into(&b, a.last_record(&flow), repo());
    // Claude Code's answer to a session it cannot find: a result with no turns
    b.session("run1", "s1");
    b.end_err(
        "run1",
        "failed",
        "",
        "No conversation found with session ID: s1",
    );
    flush().await;
    assert_eq!(b.specs().len(), 2);
    assert!(b.specs()[1].get("resume").is_none());
    assert!(task(&b.specs()[1]).starts_with(RESTART_NOTE));
    let f = b.get(&flow);
    assert_eq!(
        (ss(&f, 0, "status"), ss(&f, 0, "runId")),
        ("running".into(), "run2".into())
    );
    b.end_err("run2", "failed", "", "boom");
    flush().await;
    assert_eq!(b.specs().len(), 2);
    assert_eq!(fs(&b.get(&flow), "status"), "failed");
}

#[tokio::test]
async fn a_resumed_run_that_fails_after_it_worked_or_is_stopped_does_not_fall_back() {
    let a = setup();
    let flow = a.start(repo(), two());
    a.session("run1", "s1");
    let b = setup();
    restore_into(&b, a.last_record(&flow), repo());
    b.end_err("run1", "failed", "half done", "boom");
    flush().await;
    assert_eq!(b.specs().len(), 1);
    assert_eq!(fs(&b.get(&flow), "status"), "failed");

    let c = setup();
    restore_into(&c, a.last_record(&flow), repo());
    c.flows.stop(&flow).unwrap();
    flush().await;
    assert_eq!(c.specs().len(), 1);
    assert_eq!(fs(&c.get(&flow), "status"), "stopped");
}

#[tokio::test]
async fn a_rewind_after_a_resumed_step_starts_its_rerun_fresh() {
    let a = setup_with(Some(answer(|_| r(1, "fail"))), |_| {});
    let flow = a.start(repo(), wf(CHECKED_RETRY));
    a.session("run1", "s1");
    let b = setup_with(Some(answer(|_| r(1, "fail"))), |_| {});
    restore_into(&b, a.last_record(&flow), repo());
    assert_eq!(b.specs()[0]["resume"], "s1");
    b.end("run1", "done", "built");
    flush().await;
    assert_eq!(b.specs().len(), 2);
    assert!(b.specs()[1].get("resume").is_none());
    assert!(!task(&b.specs()[1]).contains(RESTART_NOTE));
}

#[tokio::test]
async fn a_restored_step_that_parks_for_the_stage_runner_keeps_its_session_for_the_rerun() {
    let a = setup();
    let flow = a.start(seed(), two());
    a.session("run1", "s1");
    let b = setup();
    b.runner.st().away = true;
    restore_into(&b, a.last_record(&flow), seed());
    flush().await;
    let f = b.get(&flow);
    assert_eq!(
        (fs(&f, "status"), fs(&f, "parkedFor")),
        ("gated".into(), "stage".into())
    );
    b.runner.st().away = false;
    b.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(b.specs()[0]["resume"], "s1");
}

fn req(request: &str) -> StartOpts {
    StartOpts {
        request: Some(request.into()),
        ..StartOpts::default()
    }
}

#[tokio::test]
async fn the_same_request_finds_the_flow_it_started_instead_of_starting_another() {
    let s = setup();
    let first = s.start_opts(repo(), two(), "", req("req-1"));
    let again = s.start_opts(repo(), two(), "", req("req-1"));
    assert_eq!(again, first);
    assert_eq!(s.specs().len(), 1);
    assert_eq!(fs(&s.flows.for_request("req-1").unwrap(), "id"), first);
    let other_repo = Repo {
        id: "other".into(),
        name: "other".into(),
        ..repo()
    };
    assert!(
        s.flows
            .start(other_repo, two(), "", dflt(), req("req-1"))
            .unwrap_err()
            .contains("another repo")
    );
}

#[tokio::test]
async fn a_restored_flow_keeps_its_request() {
    let a = setup();
    let flow = a.start_opts(repo(), two(), "", req("req-1"));
    let b = setup();
    restore_into(&b, a.last_record(&flow), repo());
    assert_eq!(b.start_opts(repo(), two(), "", req("req-1")), flow);
    assert_eq!(b.specs().len(), 1);
}

fn automatic() -> Value {
    let mut w = two();
    for s in w["steps"].as_array_mut().unwrap() {
        s["gate"] = json!("continue");
    }
    w
}

#[tokio::test]
async fn the_same_request_finds_the_fleet_it_started() {
    let s = setup();
    let repos = || {
        vec![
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
        ]
    };
    let agent: FleetAgent = Arc::new(|_, _| Ok(default_agent()));
    let first = s.flows.start_fleet(
        repos(),
        automatic(),
        "",
        agent.clone(),
        Some("req-2".into()),
        None,
    );
    let again = s
        .flows
        .start_fleet(repos(), automatic(), "", agent, Some("req-2".into()), None);
    assert_eq!(again["id"], first["id"]);
    assert_eq!(s.flows.fleets().len(), 1);
    assert_eq!(s.specs().len(), 2);
    assert_eq!(
        s.flows.fleet_for_request("req-2").unwrap()["id"],
        first["id"]
    );
}

const CHECK_ONLY: &str = "---\nblurb: b\n---\n\n## Test\ncheck: bun test\n";

/// a check that runs until its signal aborts it
fn until_aborted() -> CheckFn {
    Arc::new(|_, signal| {
        Box::pin(async move {
            signal.wait().await;
            r(143, "killed")
        })
    })
}

#[tokio::test]
async fn a_stop_during_a_check_aborts_the_check_and_ends_the_flow_once_it_has_exited() {
    let signal: Arc<Mutex<Option<AbortSignal>>> = Arc::default();
    let exit = Deferred::<CheckResult>::new();
    let (sg, ex) = (signal.clone(), exit.clone());
    let s = setup_with(
        Some(Arc::new(move |_, sig| {
            *sg.lock().unwrap() = Some(sig);
            ex.future()
        })),
        |_| {},
    );
    let flow = s.start(repo(), wf(CHECK_ONLY));
    flush().await;
    s.flows.stop(&flow).unwrap();
    assert!(signal.lock().unwrap().as_ref().unwrap().aborted());
    assert_eq!(fs(&s.get(&flow), "status"), "working");
    // a second stop while it winds down changes nothing
    s.flows.stop(&flow).unwrap();
    exit.resolve(r(143, "killed"));
    flush().await;
    let f = s.get(&flow);
    assert_eq!(fs(&f, "status"), "stopped");
    assert_eq!(
        (ss(&f, 0, "status"), ss(&f, 0, "reason")),
        ("failed".into(), "stopped".into())
    );
    assert!(step(&f, 0).get("check").is_none());
}

#[tokio::test]
async fn a_check_that_ignores_the_abort_stops_being_waited_on_after_the_grace() {
    let s = setup_with(
        Some(Arc::new(|_, _| Box::pin(std::future::pending()))),
        |h| h.stop_grace_ms = Some(5),
    );
    let flow = s.start(repo(), wf(CHECK_ONLY));
    flush().await;
    s.flows.stop(&flow).unwrap();
    assert_eq!(fs(&s.get(&flow), "status"), "working");
    sleep(20).await;
    flush().await;
    assert_eq!(fs(&s.get(&flow), "status"), "stopped");
}

#[tokio::test]
async fn a_fleet_stopping_waits_for_every_flow_to_end_before_it_says_stopped() {
    let s = setup_with(Some(until_aborted()), |h| h.stop_grace_ms = Some(1_000));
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
    let fleet = s.flows.start_fleet(
        repos,
        wf(CHECK_ONLY),
        "",
        Arc::new(|_, _| Ok(default_agent())),
        None,
        None,
    );
    let id = fleet["id"].as_str().unwrap().to_string();
    flush().await;
    s.flows.stop_fleet(&id).unwrap();
    // the aborted checks settle on a later stretch: until then the fleet is stopping
    let f = s.flows.get_fleet(&id).unwrap();
    assert_eq!(
        (f["status"].clone(), f["stopping"].clone()),
        (json!("working"), json!(true))
    );
    assert!(s.flows.dismiss_fleet(&id).is_err());
    flush().await;
    let f = s.flows.get_fleet(&id).unwrap();
    assert_eq!(f["status"], "stopped");
    assert!(f.get("stopping").is_none());
    assert_eq!(
        s.fleets.lock().unwrap().last().unwrap()["status"],
        "stopped"
    );
    assert!(s.flows.list().iter().all(|f| fs(f, "status") == "stopped"));
}

const CHECKED: &str = "---\nname: checked\nverb: fix\nblurb: b\nexpects-change: true\n---\n\n## Triage\n\nLook first.\n\n## Fix\ncheck: bun test\nretries: 1\n\nFix it.\n";

fn prepare() -> Prepare {
    Arc::new(|_| Box::pin(async { Ok(()) }))
}

fn cut() -> BranchStart {
    let branch = json!({ "name": "run/fix-b1", "target": "main", "base": "abc", "dir": "/cfg/worktrees/r-b1", "state": "working", "origin": "b1", "openPr": true });
    BranchStart {
        branch: branch.as_object().unwrap().clone(),
        start_note: None,
        prepare: Some(prepare()),
    }
}

fn on(branch: BranchStart) -> StartOpts {
    StartOpts {
        branch: Some(branch),
        ..StartOpts::default()
    }
}

struct Branchy {
    s: S,
    checked_in: Log<String>,
    handed: Log<(Flow, Option<String>)>,
}

fn branch_setup(state: &'static str) -> Branchy {
    let checked_in: Log<String> = Log::default();
    let handed: Log<(Flow, Option<String>)> = Log::default();
    let (ci, hd) = (checked_in.clone(), handed.clone());
    let s = setup_with(None, move |h| {
        h.check = Box::new(move |r, _, _, _| {
            ci.lock().unwrap().push(r.path.clone());
            Box::pin(async { super::r(0, "") })
        });
        h.save = None;
        h.branch_state = Some(Box::new(move |_| {
            Box::pin(async move { Ok(state.to_string()) })
        }));
        h.on_branch_end = Some(Box::new(move |flow, run_id, _| {
            hd.lock()
                .unwrap()
                .push((flow.clone(), run_id.map(String::from)))
        }));
    });
    Branchy {
        s,
        checked_in,
        handed,
    }
}

#[tokio::test]
async fn every_step_runs_held_on_the_branch_the_setup_only_before_the_first_and_checks_run_in_the_worktree()
 {
    let b = branch_setup("ready");
    let flow =
        b.s.flows
            .start(repo(), wf(CHECKED), "an issue", dflt(), on(cut()))
            .unwrap();
    assert_eq!(
        (
            flow["branch"]["origin"].clone(),
            flow["branch"]["state"].clone()
        ),
        (json!("b1"), json!("working"))
    );
    assert!(flow["branch"].get("held").is_none());
    let seen = b.s.runner.st().branches[0].clone().unwrap();
    assert_eq!(
        (
            seen.branch["origin"].clone(),
            seen.branch["held"].clone(),
            seen.branch["openPr"].clone()
        ),
        (json!("b1"), json!(true), json!(true))
    );
    assert!(seen.prepare);
    b.s.end("run1", "done", "triaged");
    flush().await;
    let second = b.s.runner.st().branches[1].clone().unwrap();
    assert_eq!(second.branch["held"], true);
    assert!(!second.prepare);
    b.s.end("run2", "done", "fixed");
    flush().await;
    assert_eq!(*b.checked_in.lock().unwrap(), ["/cfg/worktrees/r-b1"]);
}

#[tokio::test]
async fn a_done_flow_reads_its_worktree_and_hands_the_branch_over_by_its_last_steps_run() {
    let b = branch_setup("ready");
    let flow = b.s.start_opts(repo(), wf(CHECKED), "an issue", on(cut()));
    b.s.end("run1", "done", "triaged");
    flush().await;
    b.s.end("run2", "done", "fixed");
    flush().await;
    flush().await;
    let f = b.s.get(&flow);
    assert_eq!(fs(&f, "status"), "done");
    assert_eq!(f["branch"]["state"], "ready");
    assert_eq!(fs(&f, "outcome"), "changed");
    let handed = b.handed.lock().unwrap();
    assert_eq!(handed.len(), 1);
    assert_eq!(handed[0].1.as_deref(), Some("run2"));
    assert!(handed[0].0["branch"].get("held").is_none());
}

#[tokio::test]
async fn a_stopped_flow_keeps_its_branch_and_hands_nothing_over() {
    let b = branch_setup("uncommitted");
    let flow = b.s.start_opts(repo(), wf(CHECKED), "an issue", on(cut()));
    b.s.flows.stop(&flow).unwrap();
    flush().await;
    flush().await;
    assert_eq!(b.s.runner.st().stopped, ["run1"]);
    let f = b.s.get(&flow);
    assert_eq!(fs(&f, "status"), "stopped");
    assert_eq!(f["branch"]["state"], "uncommitted");
    assert!(b.handed.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_checkouts_own_run_or_flow_does_not_stand_in_its_way_and_it_does_not_count_as_the_checkouts_flow()
 {
    let b = branch_setup("ready");
    b.s.runner.start_direct(&repo(), "ask", "busy");
    let flow =
        b.s.flows
            .start(repo(), wf(CHECKED), "an issue", dflt(), on(cut()))
            .unwrap();
    assert_eq!(fs(&flow, "status"), "working");
    assert!(b.s.flows.active_for("r").is_none());
    // a workflow in the checkout starts beside the run at work there
    // (FR-073), and is the one workflow the checkout takes
    let plain =
        b.s.start_opts(repo(), wf(CHECKED), "plain", StartOpts::default());
    assert_eq!(fs(&b.s.flows.active_for("r").unwrap(), "id"), plain);
    assert!(
        b.s.flows
            .start(
                repo(),
                wf(CHECKED),
                "one more",
                dflt(),
                StartOpts::default()
            )
            .unwrap_err()
            .contains("r already has")
    );
}

#[tokio::test]
async fn a_stopped_flow_is_picked_up_at_its_step_resuming_that_steps_session_and_the_steps_after_it_follow()
 {
    let b = branch_setup("ready");
    let flow = b.s.start_opts(repo(), wf(CHECKED), "an issue", on(cut()));
    b.s.end("run1", "done", "triaged");
    flush().await;
    b.s.session("run2", "sess-fix");
    b.s.flows.stop(&flow).unwrap();
    flush().await;
    flush().await;
    assert_eq!(fs(&b.s.get(&flow), "status"), "stopped");
    assert_eq!(ss(&b.s.get(&flow), 1, "status"), "failed");
    b.s.flows.pick_up(&flow).unwrap();
    let f = b.s.get(&flow);
    assert_eq!(fs(&f, "status"), "working");
    assert_eq!(f["branch"]["state"], "working");
    let spec = &b.s.specs()[2];
    assert_eq!(
        (spec["resume"].clone(), spec["message"].clone()),
        (json!("sess-fix"), json!(PICKED_UP_NOTE))
    );
    let seen = b.s.runner.st().branches[2].clone().unwrap();
    assert_eq!(
        (seen.branch["origin"].clone(), seen.branch["held"].clone()),
        (json!("b1"), json!(true))
    );
    b.s.end("run3", "done", "fixed");
    flush().await;
    flush().await;
    assert_eq!(fs(&b.s.get(&flow), "status"), "done");
    assert_eq!(
        b.handed
            .lock()
            .unwrap()
            .iter()
            .map(|x| x.1.clone())
            .collect::<Vec<_>>(),
        [Some("run3".to_string())]
    );
}

#[tokio::test]
async fn only_a_stopped_flow_on_a_branch_is_picked_up() {
    let b = branch_setup("ready");
    let going = b.s.start_opts(repo(), wf(CHECKED), "an issue", on(cut()));
    assert!(
        b.s.flows
            .pick_up(&going)
            .unwrap_err()
            .contains("not stopped")
    );
    assert!(
        b.s.flows
            .pick_up("nope")
            .unwrap_err()
            .contains("unknown flow")
    );
}

fn record_of(flow: &Flow, workflow: Value) -> Value {
    json!({ "v": 1, "flow": flow, "repoPath": "/tmp/r", "workflow": workflow, "before": "", "savedAt": 0 })
}

#[tokio::test]
async fn a_restart_reruns_the_step_on_the_same_branch_with_no_setup() {
    let b = branch_setup("ready");
    let flow =
        b.s.flows
            .start(repo(), wf(CHECKED), "an issue", dflt(), on(cut()))
            .unwrap();
    let rec = record_of(&flow, wf(CHECKED));
    let b2 = branch_setup("ready");
    b2.s.flows
        .restore(vec![rec], &|_| Some(repo()), &same_agent);
    let seen = b2.s.runner.st().branches[0].clone().unwrap();
    assert_eq!(
        (seen.branch["origin"].clone(), seen.branch["held"].clone()),
        (json!("b1"), json!(true))
    );
    assert!(!seen.prepare);
    assert_eq!(b.s.runner.st().branches.len(), 1);
}

fn equip() -> Value {
    json!({ "loadout": "quick", "model": "haiku", "effort": "low", "skills": [], "mcp": ["s"], "off": 0 })
}

fn extras() -> Map<String, Value> {
    json!({ "settings": "/x.json", "mcpConfig": "/x.mcp.json", "servers": ["s"], "equip": equip() })
        .as_object()
        .unwrap()
        .clone()
}

fn cut2() -> BranchStart {
    let branch = json!({ "name": "run/card-b2", "target": "main", "base": "abc", "dir": "/cfg/worktrees/r-b2", "state": "working", "origin": "b2" });
    BranchStart {
        branch: branch.as_object().unwrap().clone(),
        start_note: None,
        prepare: Some(prepare()),
    }
}

fn equipped() -> (S, Log<String>) {
    let asked: Log<String> = Log::default();
    let a = asked.clone();
    let s = setup_with(None, move |h| {
        h.save = None;
        h.branch_state = Some(Box::new(|_| Box::pin(async { Ok("ready".to_string()) })));
        h.step_extras = Some(Box::new(move |flow, _, _| {
            a.lock().unwrap().push(fs(flow, "id"));
            flow.get("equip").map(|_| extras())
        }));
    });
    (s, asked)
}

fn card(id: Option<&str>, with_equip: bool) -> StartOpts {
    StartOpts {
        branch: Some(cut2()),
        equip: with_equip.then(equip),
        id: id.map(String::from),
        ..StartOpts::default()
    }
}

#[tokio::test]
async fn a_flow_started_with_equip_keeps_it_and_every_steps_start_gets_the_hooks_extras() {
    let (s, asked) = equipped();
    let flow = s
        .flows
        .start(repo(), two(), "card", dflt(), card(None, true))
        .unwrap();
    assert_eq!(flow["equip"], equip());
    let id = fs(&flow, "id");
    assert_eq!(s.runner.st().extras[0].extras, extras());
    assert!(s.runner.st().extras[0].flow_owner > 0);
    s.end("run1", "done", "first");
    flush().await;
    s.flows.resume(&id, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(s.runner.st().extras[1].extras, extras());
    assert_eq!(*asked.lock().unwrap(), [id.clone(), id]);
}

#[tokio::test]
async fn a_flow_without_equip_starts_its_steps_with_no_extras_from_the_hook() {
    let (s, _) = equipped();
    let flow = s
        .flows
        .start(repo(), two(), "plain", dflt(), card(None, false))
        .unwrap();
    assert!(flow.get("equip").is_none());
    assert!(s.runner.st().extras[0].extras.get("settings").is_none());
    assert!(s.runner.st().extras[0].extras.get("equip").is_none());
}

#[tokio::test]
async fn a_stopped_branch_flow_picked_up_gives_its_next_step_the_extras() {
    let (s, _) = equipped();
    let flow = s.start_opts(repo(), two(), "card", card(None, true));
    s.session("run1", "sess-one");
    s.flows.stop(&flow).unwrap();
    flush().await;
    flush().await;
    assert_eq!(fs(&s.get(&flow), "status"), "stopped");
    s.flows.pick_up(&flow).unwrap();
    let spec = &s.specs()[1];
    assert_eq!(
        (spec["resume"].clone(), spec["message"].clone()),
        (json!("sess-one"), json!(PICKED_UP_NOTE))
    );
    assert_eq!(s.runner.st().extras[1].extras, extras());
}

#[tokio::test]
async fn a_start_may_name_the_flows_id_which_must_be_free_and_of_a_flows_shape() {
    let (s, _) = equipped();
    let flow = s.start_opts(repo(), two(), "card", card(Some("0123abcd"), false));
    assert_eq!(flow, "0123abcd");
    assert_eq!(
        s.flows
            .start(repo(), two(), "card", dflt(), card(Some("0123abcd"), false))
            .unwrap_err(),
        "a flow 0123abcd exists already"
    );
    assert!(
        s.flows
            .start(repo(), two(), "card", dflt(), card(Some("../x"), false))
            .unwrap_err()
            .contains("not a flow id")
    );
}

#[tokio::test]
async fn a_restore_hands_the_flow_to_agent_for_and_a_picked_up_step_after_it_gets_the_extras() {
    let (s, _) = equipped();
    let flow = s.start_opts(repo(), two(), "card", card(None, true));
    s.flows.stop(&flow).unwrap();
    flush().await;
    flush().await;
    let rec = record_of(&s.get(&flow), two());
    assert_eq!(s.runner.st().extras.len(), 1);
    let (s2, _) = equipped();
    let seen: Log<Option<Value>> = Log::default();
    let sn = seen.clone();
    s2.flows
        .restore(vec![rec], &|_| Some(repo()), &move |_, f| {
            sn.lock().unwrap().push(f.get("equip").cloned());
            let model = f
                .get("equip")
                .and_then(|e| e.get("model"))
                .cloned()
                .unwrap_or(json!("default"));
            let mut agent = default_agent();
            agent["model"] = model;
            fixed_agent(agent)
        });
    assert_eq!(*seen.lock().unwrap(), [Some(equip())]);
    s2.flows.pick_up(&flow).unwrap();
    assert_eq!(s2.runner.st().extras[0].extras, extras());
    assert_eq!(s2.runner.st().agents[0]["model"], "haiku");
}

pub const FAN_TEXT: &str = "---\nname: fan\nverb: fan\nblurb: b\n---\n\n## Build\ntools: git-read, git-commit\n\nbuild\n\n## Lint\nafter: Build\ntools: git-read\n\nlint\n\n## Docs\nafter: Build\ntools: read\n\ndocs\n\n## Ship\nafter: Lint, Docs\ntools: git-push\n\nship\n";

pub fn fan() -> Value {
    wf(FAN_TEXT)
}

/// FAN with an ask gate on Lint
pub fn fan_asks() -> Value {
    wf(&FAN_TEXT.replace(
        "tools: git-read\n\nlint",
        "tools: git-read\ngate: ask\n\nlint",
    ))
}

#[tokio::test]
async fn two_readers_run_together_after_their_step_and_the_fan_in_waits_for_both() {
    let s = setup();
    let flow = s
        .flows
        .start(repo(), fan(), "", dflt(), StartOpts::default())
        .unwrap();
    assert_eq!(sts(&flow), ["running", "pending", "pending", "pending"]);
    let id = fs(&flow, "id");
    s.end("run1", "done", "built");
    flush().await;
    assert_eq!(
        sts(&s.get(&id)),
        ["passed", "running", "running", "pending"]
    );
    assert_eq!(s.get(&id)["current"], 2);
    assert_eq!(s.labels(), ["Build", "Lint", "Docs"]);
    s.end("run2", "done", "linted");
    flush().await;
    assert_eq!(ss(&s.get(&id), 3, "status"), "pending");
    s.end("run3", "done", "documented");
    flush().await;
    assert_eq!(ss(&s.get(&id), 3, "status"), "running");
    assert!(task(&s.specs()[3]).contains("- Lint: linted\n- Docs: documented"));
    s.end("run4", "done", "shipped");
    flush().await;
    assert_eq!(fs(&s.get(&id), "status"), "done");
    assert_eq!(s.get(&id)["spent"]["runs"], 4);
}

#[tokio::test]
async fn two_writers_ready_together_run_one_after_the_other_and_the_waiting_one_says_why() {
    let w = wf(
        "---\nblurb: b\n---\n\n## A\ntools: git-commit\n\na\n\n## B\nafter: A\ntools: git-commit\n\nb\n\n## C\nafter: A\ntools: git-commit\n\nc\n",
    );
    let s = setup();
    let flow = s.start(repo(), w);
    s.end("run1", "done", "a");
    flush().await;
    assert_eq!(sts(&s.get(&flow)), ["passed", "running", "pending"]);
    assert_eq!(
        ss(&s.get(&flow), 2, "reason"),
        "waits for B (both change the tree)"
    );
    s.end("run2", "done", "b");
    flush().await;
    assert_eq!(ss(&s.get(&flow), 2, "status"), "running");
    assert!(step(&s.get(&flow), 2).get("reason").is_none());
}

#[tokio::test]
async fn a_writer_runs_beside_readers_and_more_than_flow_parallel_ready_steps_queue_in_heading_order()
 {
    let many = "---\nblurb: b\n---\n\n## A\ntools: read\n\na\n\n## B\nafter: A\ntools: git-commit\n\nb\n\n## C\nafter: A\ntools: read\n\nc\n\n## D\nafter: A\ntools: read\n\nd\n\n## E\nafter: A\ntools: read\n\ne\n";
    let s = setup();
    let flow = s.start(repo(), wf(many));
    s.end("run1", "done", "a");
    flush().await;
    assert_eq!(FLOW_PARALLEL, 3);
    assert_eq!(
        sts(&s.get(&flow)),
        ["passed", "running", "running", "running", "pending"]
    );
    s.end("run2", "done", "b");
    flush().await;
    assert_eq!(ss(&s.get(&flow), 4, "status"), "running");
}

#[tokio::test]
async fn a_sibling_that_fails_lets_the_other_finish_then_the_flow_fails_with_the_first_reason_and_shows_both()
 {
    let s = setup();
    let flow = s.start(repo(), fan());
    s.end("run1", "done", "built");
    flush().await;
    s.end_err("run2", "failed", "", "lint blew up");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(fs(&f, "status"), "working");
    assert_eq!(
        (ss(&f, 1, "status"), ss(&f, 1, "reason")),
        ("failed".into(), "lint blew up".into())
    );
    s.end("run3", "done", "documented");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(
        (fs(&f, "status"), fs(&f, "error")),
        ("failed".into(), "lint blew up".into())
    );
    assert_eq!(sts(&f), ["passed", "failed", "passed", "skipped"]);
    assert_eq!(s.specs().len(), 3);
}

#[tokio::test]
async fn a_sibling_that_parks_waits_for_the_other_then_the_flow_parks_continue_goes_on() {
    let asks = wf(&FAN_TEXT.replace(
        "## Lint\nafter: Build\ntools: git-read\n",
        "## Lint\nafter: Build\ntools: git-read\ngate: ask\n",
    ));
    let s = setup();
    let flow = s.start(repo(), asks);
    s.end("run1", "done", "built");
    flush().await;
    s.end("run2", "done", "linted");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(fs(&f, "status"), "working");
    assert_eq!(
        (ss(&f, 1, "status"), ss(&f, 1, "reason")),
        (
            "gated".into(),
            "this step asks before the next one starts".into()
        )
    );
    s.end("run3", "done", "documented");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(
        (fs(&f, "status"), f["current"].clone()),
        ("gated".into(), json!(1))
    );
    s.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(
        sts(&s.get(&flow)),
        ["passed", "passed", "passed", "running"]
    );
}

#[tokio::test]
async fn a_stop_with_two_runs_live_stops_both_and_ends_once_the_second_has_ended() {
    let s = setup();
    s.runner.st().stop_keeps = true;
    let flow = s.start(repo(), fan());
    s.end("run1", "done", "built");
    flush().await;
    s.flows.stop(&flow).unwrap();
    assert_eq!(s.runner.st().stopped, ["run2", "run3"]);
    s.end("run2", "stopped", "");
    flush().await;
    assert_eq!(fs(&s.get(&flow), "status"), "working");
    s.end("run3", "stopped", "");
    flush().await;
    assert_eq!(fs(&s.get(&flow), "status"), "stopped");
    assert_eq!(
        sts(&s.get(&flow)),
        ["passed", "failed", "failed", "skipped"]
    );
}

#[tokio::test]
async fn a_rewind_leaves_a_running_sibling_alone() {
    let w = wf(
        "---\nblurb: b\n---\n\n## Build\ntools: git-commit\n\nbuild\n\n## Docs\nafter: Build\ntools: read\n\ndocs\n\n## Test\nafter: Build\ncheck: bun test\nretries: 1\nback: Build\n",
    );
    let s = setup_with(Some(failing_first(1, r(1, "fail"))), |_| {});
    let flow = s.start(repo(), w);
    s.end("run1", "done", "built");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(
        (
            f["rewinds"][0]["from"].clone(),
            f["rewinds"][0]["to"].clone()
        ),
        (json!("Test"), json!("Build"))
    );
    assert_eq!(
        (ss(&f, 1, "status"), ss(&f, 1, "runId")),
        ("running".into(), "run2".into())
    );
    assert_eq!(
        (ss(&f, 0, "status"), ss(&f, 0, "runId")),
        ("running".into(), "run3".into())
    );
    assert_eq!(s.runner.st().dismissed, ["run1"]);
    s.end("run2", "done", "documented");
    flush().await;
    s.end("run3", "done", "built again");
    flush().await;
    assert_eq!(fs(&s.get(&flow), "status"), "done");
}

#[tokio::test]
async fn the_budget_is_checked_before_each_start_of_a_fan_out() {
    let b = wf(
        "---\nblurb: b\nbudget: 2 runs, 9h\n---\n\n## A\ntools: read\n\na\n\n## B\nafter: A\ntools: read\n\nb\n\n## C\nafter: A\ntools: read\n\nc\n",
    );
    let s = setup();
    let flow = s.start(repo(), b);
    s.end("run1", "done", "a");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(sts(&f), ["passed", "running", "gated"]);
    assert_eq!(
        (fs(&f, "status"), fs(&f, "parkedFor"), ss(&f, 2, "reason")),
        (
            "working".into(),
            "budget".into(),
            "budget spent: 2 runs".into()
        )
    );
    s.end("run2", "done", "b");
    flush().await;
    assert_eq!(fs(&s.get(&flow), "status"), "gated");
    s.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    let f = s.get(&flow);
    assert_eq!(
        (f.get("parkedFor"), ss(&f, 2, "status")),
        (None, "running".into())
    );
}

#[tokio::test]
async fn a_record_from_before_the_keys_is_replayed_as_the_chain_it_ran_as() {
    let mut old = two();
    for st in old["steps"].as_array_mut().unwrap() {
        let o = st.as_object_mut().unwrap();
        o.shift_remove("after");
        o.shift_remove("when");
        o.shift_remove("mode");
    }
    let a = setup();
    let flow = a
        .flows
        .start(repo(), two(), "", dflt(), StartOpts::default())
        .unwrap();
    let rec = record_of(&flow, old);
    let b = setup();
    b.flows.restore(vec![rec], &|_| Some(repo()), &same_agent);
    assert_eq!(sts(&b.get(&fs(&flow, "id"))), ["running", "pending"]);
    assert_eq!(b.specs().len(), 1);
}

#[tokio::test]
async fn a_restart_reruns_every_step_that_was_running() {
    let a = setup();
    let flow = a.start(repo(), fan());
    a.end("run1", "done", "built");
    flush().await;
    let b = setup();
    restore_into(&b, a.last_record(&flow), repo());
    assert_eq!(b.labels(), ["Lint", "Docs"]);
    assert!(b.specs().iter().all(|s| task(s).starts_with(RESTART_NOTE)));
}

#[tokio::test]
async fn a_failure_takes_precedence_over_a_sibling_park() {
    let s = setup();
    let flow = s.start(repo(), fan_asks());
    s.end("run1", "done", "");
    flush().await;
    s.end("run2", "done", "");
    flush().await;
    s.end_err("run3", "failed", "", "docs failed");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(fs(&f, "status"), "failed");
    assert_eq!(fs(&f, "error"), "docs failed");
    assert_eq!(s.specs().len(), 3);
}

#[tokio::test]
async fn a_stop_aborts_every_check_and_waits_for_all_checks_to_exit() {
    let exits: Log<Deferred<CheckResult>> = Log::default();
    let signals: Log<AbortSignal> = Log::default();
    let (ex, sg) = (exits.clone(), signals.clone());
    let s = setup_with(
        Some(Arc::new(move |_, signal| {
            sg.lock().unwrap().push(signal);
            let d = Deferred::new();
            ex.lock().unwrap().push(d.clone());
            d.future()
        })),
        |_| {},
    );
    let graph = wf(&FAN_TEXT
        .replace(
            "tools: git-read\n\nlint",
            "tools: git-read\ncheck: @gates\n\nlint",
        )
        .replace("tools: read\n\ndocs", "tools: read\ncheck: @gates\n\ndocs"));
    let flow = s.start(repo(), graph);
    s.end("run1", "done", "");
    flush().await;
    s.end("run2", "done", "");
    s.end("run3", "done", "");
    flush().await;
    s.flows.stop(&flow).unwrap();
    assert_eq!(
        signals
            .lock()
            .unwrap()
            .iter()
            .map(AbortSignal::aborted)
            .collect::<Vec<_>>(),
        [true, true]
    );
    exits.lock().unwrap()[0].resolve(r(1, "aborted"));
    flush().await;
    assert_eq!(fs(&s.get(&flow), "status"), "working");
    exits.lock().unwrap()[1].resolve(r(1, "aborted"));
    flush().await;
    assert_eq!(fs(&s.get(&flow), "status"), "stopped");
}

const COND: &str = "---\nblurb: b\n---\n\n## Review\ntools: read\ngate: verdict\n\nreview\n\n## Fix\nafter: Review\nwhen: verdict partial, verdict blocked\ntools: git-commit\n\nfix\n\n## Changelog\nafter: Fix\nwhen: changed\ntools: git-commit\n\nlog\n\n## Done\nafter: Changelog\n\ndone\n";

fn done_verdict() -> Value {
    json!({ "outcome": { "choice": "done" }, "needsYou": { "probability": 0 }, "offScope": { "probability": 0 } })
}

fn partial_verdict() -> Value {
    json!({ "outcome": { "choice": "partial" }, "needsYou": { "probability": 0 }, "offScope": { "probability": 0 } })
}

/// a fingerprint hook answering from a list, None once it is spent
fn prints(list: &[Option<&str>]) -> FingerprintHook {
    let list: Arc<Mutex<VecDeque<Option<String>>>> = Arc::new(Mutex::new(
        list.iter().map(|p| p.map(String::from)).collect(),
    ));
    Box::new(move |_| {
        let next = list.lock().unwrap().pop_front().flatten();
        Box::pin(async move { Ok(next) })
    })
}

#[tokio::test]
async fn a_verdict_of_done_skips_fix_a_skipped_step_counts_as_unchanged_and_done_still_runs() {
    let s = setup_with(None, |h| h.evaluator = Some(evaluator_of(done_verdict())));
    let flow = s.start(repo(), wf(COND));
    flush().await;
    s.end("run1", "done", "reviewed");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(sts(&f), ["passed", "skipped", "skipped", "running"]);
    assert_eq!(
        ss(&f, 1, "reason"),
        "none of its conditions held: verdict partial, verdict blocked"
    );
    assert_eq!(ss(&f, 2, "reason"), "none of its conditions held: changed");
    assert!(task(&s.specs()[1]).contains("- Review: reviewed"));
    assert!(!task(&s.specs()[1]).contains("Fix:"));
    s.end("run2", "done", "finished");
    flush().await;
    assert_eq!(fs(&s.get(&flow), "status"), "done");
}

#[tokio::test]
async fn a_verdict_of_partial_parks_as_today_continue_keeps_it_so_fix_runs_and_changed_is_read_per_step()
 {
    let s = setup_with(None, |h| {
        h.evaluator = Some(evaluator_of(partial_verdict()));
        h.fingerprint = Some(prints(&[
            Some("r1"),
            Some("r1"),
            Some("f1"),
            Some("f2"),
            Some("l1"),
            Some("l1"),
        ]));
    });
    let flow = s.start(repo(), wf(COND));
    flush().await;
    s.end("run1", "done", "reviewed");
    flush().await;
    assert_eq!(fs(&s.get(&flow), "status"), "gated");
    s.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(ss(&s.get(&flow), 1, "status"), "running");
    s.end("run2", "done", "fixed");
    flush().await;
    assert_eq!(step(&s.get(&flow), 1)["changed"], true);
    assert_eq!(ss(&s.get(&flow), 2, "status"), "running");
    s.end("run3", "done", "logged");
    flush().await;
    assert_eq!(step(&s.get(&flow), 2)["changed"], false);
    assert_eq!(ss(&s.get(&flow), 3, "status"), "running");
}

#[tokio::test]
async fn a_tree_that_cannot_be_read_counts_as_changed_and_a_check_only_step_as_unchanged() {
    let t = wf(
        "---\nblurb: b\n---\n\n## Work\ntools: git-commit\n\nwork\n\n## Gates\nafter: Work\ncheck: true\n\n## IfChanged\nafter: Work\nwhen: changed\n\nx\n\n## IfSame\nafter: Gates\nwhen: unchanged\n\ny\n\n## IfMoved\nafter: Gates\nwhen: changed\n\nz\n",
    );
    let s = setup_with(None, |h| h.fingerprint = Some(prints(&[])));
    let flow = s.start(repo(), t);
    flush().await;
    s.end("run1", "done", "worked");
    flush().await;
    let f = s.get(&flow);
    assert!(step(&f, 0).get("changed").is_none());
    assert_eq!(
        sts(&f),
        ["passed", "passed", "running", "running", "skipped"]
    );
}

#[tokio::test]
async fn skipped_lets_a_step_run_in_place_of_a_skipped_one_and_the_other_conditions_do_not_hold_on_it()
 {
    let w = wf(
        "---\nblurb: b\n---\n\n## Review\ngate: verdict\n\nreview\n\n## Fix\nafter: Review\nwhen: verdict partial\ncheck: true\n\nfix\n\n## Fallback\nafter: Fix\nwhen: skipped\n\nfb\n\n## Other\nafter: Fix\nwhen: check pass\n\nother\n",
    );
    let s = setup_with(None, |h| h.evaluator = Some(evaluator_of(done_verdict())));
    let flow = s.start(repo(), w);
    flush().await;
    s.end("run1", "done", "reviewed");
    flush().await;
    assert_eq!(
        sts(&s.get(&flow)),
        ["passed", "skipped", "running", "skipped"]
    );
}

#[tokio::test]
async fn check_fail_with_a_dependant_does_not_fail_the_flow_the_dependant_runs_and_the_flow_ends_done()
 {
    let c = wf(
        "---\nblurb: b\n---\n\n## Build\ntools: git-commit\ncheck: bun test\n\nbuild\n\n## Fix\nafter: Build\nwhen: check fail\ntools: git-commit\n\nfix\n\n## Recheck\nafter: Fix\ncheck: bun test\n",
    );
    let s = setup_with(Some(failing_first(1, r(1, "1 fail"))), |_| {});
    let flow = s.start(repo(), c);
    s.end("run1", "done", "built");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(fs(&f, "status"), "working");
    assert_eq!(
        (ss(&f, 0, "status"), ss(&f, 0, "reason")),
        ("failed".into(), "check failed with exit 1".into())
    );
    assert_eq!(
        (
            step(&f, 0)["check"]["exit"].clone(),
            step(&f, 0)["check"]["output"].clone()
        ),
        (json!(1), json!("1 fail"))
    );
    assert_eq!(ss(&f, 1, "status"), "running");
    s.end("run2", "done", "fixed");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(*s.checks.lock().unwrap(), ["bun test", "bun test"]);
    assert_eq!(fs(&f, "status"), "done");
    assert_eq!(sts(&f), ["failed", "passed", "passed"]);
}

#[tokio::test]
async fn retries_come_first_the_route_is_taken_once_they_are_spent() {
    let c = wf(
        "---\nblurb: b\n---\n\n## Build\ntools: git-commit\ncheck: bun test\nretries: 1\n\nbuild\n\n## Fix\nafter: Build\nwhen: check fail\n\nfix\n",
    );
    let s = setup_with(Some(answer(|_| r(1, "fail"))), |_| {});
    let flow = s.start(repo(), c);
    s.end("run1", "done", "built");
    flush().await;
    assert_eq!(s.get(&flow)["tries"], json!({ "Build": 1 }));
    assert_eq!(ss(&s.get(&flow), 0, "status"), "running");
    s.end("run2", "done", "built again");
    flush().await;
    assert_eq!(sts(&s.get(&flow)), ["failed", "running"]);
}

#[tokio::test]
async fn a_condition_over_several_predecessors_holds_when_it_holds_on_one_of_them() {
    let m = wf(
        "---\nblurb: b\n---\n\n## A\ncheck: true\n\n## B\ncheck: false\n\n## C\nafter: A, B\nwhen: check fail\n\nc\n",
    );
    let s = setup_with(
        Some(answer(|cmd| r(if cmd == "false" { 1 } else { 0 }, ""))),
        |_| {},
    );
    let flow = s.start(repo(), m);
    flush().await;
    assert_eq!(sts(&s.get(&flow)), ["passed", "failed", "running"]);
    s.end("run1", "done", "c");
    flush().await;
    assert_eq!(fs(&s.get(&flow), "status"), "done");
}

#[tokio::test]
async fn conditions_never_reuse_a_skipped_steps_old_verdict_or_check() {
    let s = setup();
    let mut flow = s
        .flows
        .start(repo(), wf(COND), "", dflt(), StartOpts::default())
        .unwrap();
    step_mut(&mut flow, 0)
        .unwrap()
        .insert("status".into(), json!("skipped"));
    let with_when = |when: &str| {
        let mut w = wf(COND);
        w["steps"][1]["when"] = json!([when]);
        w
    };
    assert!(!when_holds(&flow, &with_when("verdict done"), 1));
    assert!(when_holds(&flow, &with_when("skipped"), 1));
}

#[tokio::test]
async fn a_sibling_failure_drains_an_unstarted_run_waiting_for_its_fingerprint() {
    let release = Deferred::<Option<String>>::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let rl = release.clone();
    let s = setup_with(None, move |h| {
        h.fingerprint = Some(Box::new(move |_| {
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 4 {
                let f = rl.future();
                return Box::pin(async move { Ok(f.await) });
            }
            Box::pin(async { Ok(Some("tree".to_string())) })
        }))
    });
    let flow = s.start(repo(), fan());
    flush().await;
    s.end("run1", "done", "");
    flush().await;
    assert_eq!(s.labels(), ["Build", "Lint"]);
    s.end_err("run2", "failed", "", "lint failed");
    flush().await;
    release.resolve(Some("tree".into()));
    flush().await;
    assert_eq!(fs(&s.get(&flow), "status"), "failed");
    assert_eq!(s.labels(), ["Build", "Lint"]);
}

#[tokio::test]
async fn a_missing_fingerprint_after_real_work_still_takes_the_changed_route() {
    let s = setup_with(None, |h| h.fingerprint = Some(prints(&[Some("before")])));
    let graph = wf(
        "---\nblurb: b\n---\n\n## Build\n\nbuild\n\n## Changed\nwhen: changed\n\nchanged\n\n## Same\nafter: Build\nwhen: unchanged\n\nsame\n",
    );
    let flow = s.start(repo(), graph);
    flush().await;
    s.end("run1", "done", "");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(sts(&f), ["passed", "running", "skipped"]);
    assert!(step(&f, 0).get("changed").is_none());
}

const HELD: &str = "---\nblurb: b\n---\n\n## Build\ntools: git-commit\n\nbuild\n\n## Review\nafter: Build\nmode: manual\ntools: read\n\nreview\n\n## Ship\nafter: Review\n\nship\n";

#[tokio::test]
async fn a_manual_step_holds_the_flow_before_it_runs_continue_starts_it() {
    let s = setup();
    let flow = s.start(repo(), wf(HELD));
    s.end("run1", "done", "built");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(
        (fs(&f, "status"), f["current"].clone()),
        ("gated".into(), json!(1))
    );
    assert_eq!(
        (ss(&f, 1, "status"), ss(&f, 1, "reason")),
        ("held".into(), "Review waits for your go".into())
    );
    assert_eq!(s.specs().len(), 1);
    s.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    let f = s.get(&flow);
    assert_eq!(
        (ss(&f, 1, "status"), ss(&f, 1, "runId")),
        ("running".into(), "run2".into())
    );
    assert!(step(&f, 1).get("reason").is_none());
    s.end("run2", "done", "reviewed");
    flush().await;
    assert_eq!(ss(&s.get(&flow), 2, "status"), "running");
}

#[tokio::test]
async fn stop_at_a_hold_ends_the_flow_and_retry_is_a_continue() {
    let a = setup();
    let fa = a.start(repo(), wf(HELD));
    a.end("run1", "done", "built");
    flush().await;
    a.flows.resume(&fa, FlowChoice::Stop).unwrap();
    let f = a.get(&fa);
    assert_eq!(fs(&f, "status"), "stopped");
    assert_eq!(sts(&f), ["passed", "failed", "skipped"]);
    assert_eq!(ss(&f, 1, "reason"), "stopped at the gate");
    let b = setup();
    let fb = b.start(repo(), wf(HELD));
    b.end("run1", "done", "built");
    flush().await;
    b.flows.resume(&fb, FlowChoice::Retry).unwrap();
    flush().await;
    assert_eq!(ss(&b.get(&fb), 1, "status"), "running");
}

#[tokio::test]
async fn a_hold_while_a_sibling_runs_waits_for_it() {
    let h = wf(
        "---\nblurb: b\n---\n\n## Build\n\nbuild\n\n## Review\nafter: Build\nmode: manual\ntools: read\n\nreview\n\n## Docs\nafter: Build\ntools: read\n\ndocs\n",
    );
    let s = setup();
    let flow = s.start(repo(), h);
    s.end("run1", "done", "built");
    flush().await;
    assert_eq!(fs(&s.get(&flow), "status"), "working");
    assert_eq!(sts(&s.get(&flow)), ["passed", "held", "running"]);
    s.end("run2", "done", "documented");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(
        (fs(&f, "status"), f["current"].clone()),
        ("gated".into(), json!(1))
    );
}

#[tokio::test]
async fn a_held_flow_restored_from_disk_comes_back_held_and_continue_starts_the_step() {
    let a = setup();
    let flow = a.start(repo(), wf(HELD));
    a.end("run1", "done", "built");
    flush().await;
    let b = setup();
    restore_into(&b, a.last_record(&flow), repo());
    assert_eq!(fs(&b.get(&flow), "status"), "gated");
    assert_eq!(ss(&b.get(&flow), 1, "status"), "held");
    assert!(b.specs().is_empty());
    b.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(b.specs()[0]["label"], "Review");
}

#[tokio::test]
async fn a_restored_sibling_failure_keeps_terminal_intent_and_launches_no_successors() {
    let a = setup();
    let flow = a.start(repo(), fan());
    a.end("run1", "done", "");
    flush().await;
    a.end_err("run2", "failed", "", "lint failed");
    flush().await;
    let b = setup();
    restore_into(&b, a.last_record(&flow), repo());
    assert!(b.specs().is_empty());
    assert_eq!(fs(&b.get(&flow), "status"), "failed");
    assert_eq!(fs(&b.get(&flow), "error"), "lint failed");
}

#[tokio::test]
async fn releasing_a_held_step_leaves_the_gate_before_its_async_preparation() {
    let s = setup_with(None, |h| {
        h.fingerprint = Some(Box::new(|_| {
            Box::pin(async { Ok(Some("tree".to_string())) })
        }))
    });
    let manual = wf("---\nblurb: b\n---\n\n## Review\nmode: manual\n\nreview\n");
    let flow = s.start(repo(), manual);
    s.flows.resume(&flow, FlowChoice::Continue).unwrap();
    assert_eq!(fs(&s.get(&flow), "status"), "working");
    assert!(
        s.flows
            .resume(&flow, FlowChoice::Continue)
            .unwrap_err()
            .contains("not waiting at a gate")
    );
    flush().await;
    assert_eq!(s.specs().len(), 1);
    assert_eq!(ss(&s.get(&flow), 0, "status"), "running");
}

#[tokio::test]
async fn retry_at_a_manual_steps_completed_gate_reruns_the_step() {
    let s = setup();
    let manual = wf("---\nblurb: b\n---\n\n## Review\nmode: manual\ngate: ask\n\nreview\n");
    let flow = s.start(repo(), manual);
    s.flows.resume(&flow, FlowChoice::Continue).unwrap();
    s.end("run1", "done", "");
    flush().await;
    s.flows.resume(&flow, FlowChoice::Retry).unwrap();
    flush().await;
    assert_eq!(ss(&s.get(&flow), 0, "status"), "running");
    assert_eq!(s.specs().len(), 2);
}

#[tokio::test]
async fn an_ask_gate_and_a_limited_sibling_keep_their_own_resume_behavior() {
    let s = setup();
    let flow = s.start(repo(), fan_asks());
    s.end("run1", "done", "");
    flush().await;
    s.end("run2", "done", "");
    flush().await;
    s.end("run3", "limited", "");
    flush().await;
    assert_eq!(s.get(&flow)["current"], 1);
    assert!(s.get(&flow).get("parkedFor").is_none());
    s.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    let f = s.get(&flow);
    assert_eq!(ss(&f, 1, "status"), "passed");
    assert_eq!(f["current"], 2);
    assert_eq!(fs(&f, "parkedFor"), "capacity");
    s.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(s.labels(), ["Build", "Lint", "Docs", "Docs"]);
}

#[tokio::test]
async fn a_check_that_exits_after_stop_grace_cannot_overwrite_a_picked_up_check() {
    let exits: Log<Deferred<CheckResult>> = Log::default();
    let ex = exits.clone();
    let s = setup_with(
        Some(Arc::new(move |_, _| {
            let d = Deferred::new();
            ex.lock().unwrap().push(d.clone());
            d.future()
        })),
        |h| h.stop_grace_ms = Some(1),
    );
    let graph = wf("---\nblurb: b\n---\n\n## Check\ncheck: true\n");
    let branch = json!({ "name": "canopy/b", "target": "main", "base": "abc", "dir": "/tmp/b", "state": "working", "origin": "b", "held": true });
    let flow = s.start_opts(
        repo(),
        graph,
        "",
        on(BranchStart {
            branch: branch.as_object().unwrap().clone(),
            ..BranchStart::default()
        }),
    );
    s.flows.stop(&flow).unwrap();
    sleep(10).await;
    flush().await;
    assert_eq!(fs(&s.get(&flow), "status"), "stopped");
    s.flows.pick_up(&flow).unwrap();
    assert_eq!(ss(&s.get(&flow), 0, "status"), "checking");
    exits.lock().unwrap()[0].resolve(r(0, "old"));
    flush().await;
    assert_eq!(ss(&s.get(&flow), 0, "status"), "checking");
    assert_eq!(fs(&s.get(&flow), "status"), "working");
    exits.lock().unwrap()[1].resolve(r(0, "old"));
    flush().await;
    assert_eq!(fs(&s.get(&flow), "status"), "done");
}

#[tokio::test]
async fn mixed_parks_keep_the_first_cause_and_each_siblings_cause_across_restart() {
    let a = setup();
    let flow = a.start(repo(), fan_asks());
    a.end("run1", "done", "");
    flush().await;
    a.end("run3", "limited", "");
    flush().await;
    a.end("run2", "done", "");
    flush().await;
    let b = setup();
    restore_into(&b, a.last_record(&flow), repo());
    let f = b.get(&flow);
    assert_eq!(f["current"], 2);
    assert_eq!(fs(&f, "parkedFor"), "capacity");
    b.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    let f = b.get(&flow);
    assert_eq!(ss(&f, 2, "status"), "pending");
    assert_eq!(f["current"], 1);
    assert!(f.get("parkedFor").is_none());
    b.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(b.labels(), ["Docs"]);
    b.end("run1", "done", "");
    flush().await;
    assert_eq!(b.labels(), ["Docs", "Ship"]);
}

#[tokio::test]
async fn a_stop_recorded_while_two_runs_drain_restores_stopped_without_starting_work() {
    let a = setup();
    a.runner.st().stop_keeps = true;
    let flow = a.start(repo(), fan());
    a.end("run1", "done", "");
    flush().await;
    a.flows.stop(&flow).unwrap();
    let b = setup();
    restore_into(&b, a.last_record(&flow), repo());
    assert_eq!(fs(&b.get(&flow), "status"), "stopped");
    assert!(b.specs().is_empty());
    assert_eq!(
        sts(&b.get(&flow)),
        ["passed", "failed", "failed", "skipped"]
    );
}

#[tokio::test]
async fn a_live_sibling_restarts_while_an_already_parked_step_keeps_its_gate() {
    let a = setup();
    let flow = a.start(repo(), fan_asks());
    a.end("run1", "done", "");
    flush().await;
    a.end("run2", "done", "");
    flush().await;
    let b = setup();
    restore_into(&b, a.last_record(&flow), repo());
    assert_eq!(b.labels(), ["Docs"]);
    b.end("run1", "done", "");
    flush().await;
    assert_eq!(fs(&b.get(&flow), "status"), "gated");
    assert_eq!(b.get(&flow)["current"], 1);
    b.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(b.labels(), ["Docs", "Ship"]);
}

#[tokio::test]
async fn invalid_new_metadata_is_rejected_before_a_restored_run_starts() {
    let a = setup();
    let flow = a.start(repo(), fan());
    let mut bad_end = a.last_record(&flow);
    bad_end["pendingEnd"] = json!({ "end": "done" });
    let mut bad_park = a.last_record(&flow);
    bad_park["flow"]["id"] = json!("badpark1");
    bad_park["parks"] = json!([{ "step": 0, "cause": { "kind": "stage", "check": "yes" } }]);
    let b = setup();
    let logged = b
        .flows
        .restore(vec![bad_end, bad_park], &|_| Some(repo()), &same_agent);
    assert_eq!(logged.len(), 2);
    assert!(b.flows.get(&flow).is_none());
    assert!(b.flows.get("badpark1").is_none());
    assert!(b.specs().is_empty());
}

#[tokio::test]
async fn budget_continue_starts_the_manual_step_whose_go_was_already_given() {
    let s = setup();
    let graph = wf(
        "---\nblurb: b\nbudget: 1 runs, 9h\n---\n\n## Build\n\nbuild\n\n## Review\nmode: manual\n\nreview\n",
    );
    let flow = s.start(repo(), graph);
    s.end("run1", "done", "");
    flush().await;
    s.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(fs(&s.get(&flow), "parkedFor"), "budget");
    s.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(ss(&s.get(&flow), 1, "status"), "running");
    assert_eq!(s.specs().len(), 2);
}

#[tokio::test]
async fn stage_continue_starts_the_manual_step_whose_go_was_already_given() {
    let s = setup();
    let graph = wf("---\nblurb: b\n---\n\n## Review\nmode: manual\n\nreview\n");
    s.runner.st().away_once = Some("stage away");
    let flow = s.start(repo(), graph);
    s.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(fs(&s.get(&flow), "parkedFor"), "stage");
    s.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(ss(&s.get(&flow), 0, "status"), "running");
    assert_eq!(s.specs().len(), 1);
}

fn engine_review_branch() -> StartOpts {
    let branch = json!({ "name": "run/engine-review", "target": "main", "base": "abc", "dir": "/tmp/engine-review", "state": "working", "origin": "engine-review" });
    on(BranchStart {
        branch: branch.as_object().unwrap().clone(),
        ..BranchStart::default()
    })
}

fn engine_review_work(gate: &str, evidence: &str) -> Value {
    wf(&format!(
        "---\nblurb: b\n---\n\n## Work\ntools: git-commit\ncheck: true\ngate: {gate}\n{evidence}\nwork\n"
    ))
}

async fn an_old_preparation_cannot_start_a_second_writer(fingerprint: bool) {
    let old = Deferred::<()>::new();
    let replacement = Deferred::<()>::new();
    let reads = Arc::new(AtomicUsize::new(0));
    let prepare = {
        let (old, replacement) = (old.clone(), replacement.clone());
        move || -> BoxFuture<()> {
            match reads.fetch_add(1, Ordering::SeqCst) + 1 {
                1 => old.future(),
                2 => replacement.future(),
                _ => Box::pin(async {}),
            }
        }
    };
    let s = setup_with(None, move |h| {
        if fingerprint {
            h.fingerprint = Some(Box::new(move |_| {
                let p = prepare();
                Box::pin(async move {
                    p.await;
                    Ok(Some("tree".to_string()))
                })
            }));
        } else {
            h.check_tools = Some(Box::new(move |_, _| {
                let p = prepare();
                Some(Box::pin(async move {
                    p.await;
                    Ok(Vec::new())
                }))
            }));
        }
    });
    let flow = s.start_opts(
        repo(),
        engine_review_work("continue", ""),
        "",
        engine_review_branch(),
    );
    s.flows.stop(&flow).unwrap();
    assert_eq!(fs(&s.get(&flow), "status"), "stopped");
    s.flows.pick_up(&flow).unwrap();
    replacement.resolve(());
    flush().await;
    old.resolve(());
    flush().await;
    assert_eq!(s.labels(), ["Work"]);
    assert_eq!(ss(&s.get(&flow), 0, "runId"), "run1");
    assert_eq!(
        s.runner
            .st()
            .runs
            .iter()
            .filter(|r| r["status"] == "working")
            .count(),
        1
    );
    s.end("run1", "done", "");
    flush().await;
    assert_eq!(fs(&s.get(&flow), "status"), "done");
}

#[tokio::test]
async fn an_old_fingerprint_preparation_cannot_start_a_second_writer() {
    an_old_preparation_cannot_start_a_second_writer(true).await;
}

#[tokio::test]
async fn an_old_check_tools_preparation_cannot_start_a_second_writer() {
    an_old_preparation_cannot_start_a_second_writer(false).await;
}

#[tokio::test]
async fn an_old_after_run_fingerprint_cannot_start_the_replacement_attempts_check() {
    let old = Deferred::<Option<String>>::new();
    let replacement = Deferred::<Option<String>>::new();
    let reads = Arc::new(AtomicUsize::new(0));
    let (o, rp) = (old.clone(), replacement.clone());
    let s = setup_with(None, move |h| {
        h.fingerprint = Some(Box::new(move |_| {
            let f = match reads.fetch_add(1, Ordering::SeqCst) + 1 {
                2 => o.future(),
                4 => rp.future(),
                _ => Box::pin(async { Some("before".to_string()) }),
            };
            Box::pin(async move { Ok(f.await) })
        }))
    });
    let flow = s.start_opts(
        repo(),
        engine_review_work("continue", ""),
        "",
        engine_review_branch(),
    );
    flush().await;
    s.end("run1", "done", "");
    flush().await;
    s.flows.stop(&flow).unwrap();
    s.flows.pick_up(&flow).unwrap();
    flush().await;
    s.end("run2", "done", "");
    flush().await;
    old.resolve(Some("old-after".into()));
    flush().await;
    assert!(s.checks.lock().unwrap().is_empty());
    assert_eq!(ss(&s.get(&flow), 0, "status"), "checking");
    replacement.resolve(Some("new-after".into()));
    flush().await;
    assert_eq!(s.checks.lock().unwrap().len(), 1);
    assert_eq!(step(&s.get(&flow), 0)["changed"], true);
    assert_eq!(fs(&s.get(&flow), "status"), "done");
}

#[tokio::test]
async fn an_old_verdict_cannot_pass_a_replacement_attempt_awaiting_its_verdict() {
    let old = Deferred::<Value>::new();
    let replacement = Deferred::<Value>::new();
    let evaluations = Arc::new(AtomicUsize::new(0));
    let (o, rp) = (old.clone(), replacement.clone());
    let s = setup_with(None, move |h| {
        h.evaluator = Some(Box::new(move |_| {
            let f = if evaluations.fetch_add(1, Ordering::SeqCst) == 0 {
                o.future()
            } else {
                rp.future()
            };
            Box::pin(async move { Ok(f.await) })
        }))
    });
    let flow = s.start_opts(
        repo(),
        engine_review_work("verdict", ""),
        "",
        engine_review_branch(),
    );
    s.end("run1", "done", "");
    flush().await;
    s.flows.stop(&flow).unwrap();
    s.flows.pick_up(&flow).unwrap();
    s.end("run2", "done", "");
    flush().await;
    old.resolve(done_verdict());
    flush().await;
    assert_eq!(ss(&s.get(&flow), 0, "status"), "checking");
    assert!(step(&s.get(&flow), 0).get("verdict").is_none());
    replacement.resolve(done_verdict());
    flush().await;
    assert_eq!(fs(&s.get(&flow), "status"), "done");
}

#[tokio::test]
async fn an_old_evidence_read_cannot_invoke_the_judge_for_a_replacement_attempt() {
    let old = Deferred::<Vec<EvidenceFile>>::new();
    let replacement = Deferred::<Vec<EvidenceFile>>::new();
    let reads = Arc::new(AtomicUsize::new(0));
    let judgments = Arc::new(AtomicUsize::new(0));
    let (o, rp, j) = (old.clone(), replacement.clone(), judgments.clone());
    let s = setup_with(None, move |h| {
        h.evidence = Some(Box::new(move |_, _| {
            let f = if reads.fetch_add(1, Ordering::SeqCst) == 0 {
                o.future()
            } else {
                rp.future()
            };
            Box::pin(async move { Ok(f.await) })
        }));
        h.judge = Some(Box::new(move |_| {
            j.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(
                    json!({ "fit": { "choice": "meets", "probabilities": { "meets": 0.9 } }, "evidence": { "probability": 0.9 }, "rules": { "probability": 0 } }),
                )
            })
        }));
    });
    let flow = s.start_opts(
        repo(),
        engine_review_work("judge", "evidence: result.md"),
        "",
        engine_review_branch(),
    );
    s.end("run1", "done", "");
    flush().await;
    s.flows.stop(&flow).unwrap();
    s.flows.pick_up(&flow).unwrap();
    s.end("run2", "done", "");
    flush().await;
    old.resolve(Vec::new());
    flush().await;
    assert_eq!(judgments.load(Ordering::SeqCst), 0);
    assert_eq!(ss(&s.get(&flow), 0, "status"), "checking");
    replacement.resolve(Vec::new());
    flush().await;
    assert_eq!(judgments.load(Ordering::SeqCst), 1);
    assert_eq!(fs(&s.get(&flow), "status"), "done");
}

#[tokio::test]
async fn a_check_rewind_to_a_parked_ask_step_reruns_ask_before_it_can_pass() {
    let first = Deferred::<CheckResult>::new();
    let checks = Arc::new(AtomicUsize::new(0));
    let fi = first.clone();
    let s = setup_with(
        Some(Arc::new(move |_, _| {
            if checks.fetch_add(1, Ordering::SeqCst) == 0 {
                fi.future()
            } else {
                Box::pin(async { r(0, "ok") })
            }
        })),
        |_| {},
    );
    let graph = wf(
        "---\nblurb: b\n---\n\n## Build\n\nbuild\n\n## Ask\nafter: Build\ntools: read\ngate: ask\n\nask\n\n## Test\nafter: Build\ncheck: @gates\nretries: 1\nback: Ask\n",
    );
    let flow = s.start(repo(), graph);
    s.end("run1", "done", "");
    flush().await;
    s.end("run2", "done", "");
    flush().await;
    assert_eq!(ss(&s.get(&flow), 1, "status"), "gated");
    first.resolve(r(1, "retry"));
    flush().await;
    assert_eq!(s.labels(), ["Build", "Ask", "Ask"]);
    assert_eq!(ss(&s.get(&flow), 1, "status"), "running");
    assert_eq!(fs(&s.get(&flow), "status"), "working");
    s.end("run3", "done", "");
    flush().await;
    s.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(fs(&s.get(&flow), "status"), "done");
}

async fn a_zero_turn_resume_cannot_start_fallback_while_terminal_is_pending(terminal: &str) {
    let s = setup();
    let flow = s.start_opts(repo(), fan(), "", engine_review_branch());
    s.end("run1", "done", "");
    flush().await;
    s.session("run2", "session-a");
    s.session("run3", "session-b");
    s.flows.stop(&flow).unwrap();
    s.flows.pick_up(&flow).unwrap();
    assert_eq!(s.specs()[3]["resume"], "session-a");
    assert_eq!(s.specs()[4]["resume"], "session-b");
    if terminal == "stopped" {
        s.runner.st().stop_keeps = true;
        s.flows.stop(&flow).unwrap();
        s.end("run4", "stopped", "");
    } else {
        s.end_err("run4", "failed", "a turn", "A failed");
    }
    s.end_err("run5", "failed", "", "session not found");
    flush().await;
    assert_eq!(s.labels(), ["Build", "Lint", "Docs", "Lint", "Docs"]);
    assert_eq!(fs(&s.get(&flow), "status"), terminal);
    if terminal == "failed" {
        assert_eq!(fs(&s.get(&flow), "error"), "A failed");
    }
    assert_eq!(
        s.runner
            .st()
            .runs
            .iter()
            .filter(|r| r["status"] == "working")
            .count(),
        0
    );
}

#[tokio::test]
async fn a_zero_turn_resume_cannot_start_fallback_while_failed_is_pending() {
    a_zero_turn_resume_cannot_start_fallback_while_terminal_is_pending("failed").await;
}

#[tokio::test]
async fn a_zero_turn_resume_cannot_start_fallback_while_stopped_is_pending() {
    a_zero_turn_resume_cannot_start_fallback_while_terminal_is_pending("stopped").await;
}

#[tokio::test]
async fn an_old_stopped_branch_read_cannot_settle_a_later_picked_up_completion() {
    let stopped_read = Deferred::<String>::new();
    let reads = Arc::new(AtomicUsize::new(0));
    let handed = Arc::new(AtomicUsize::new(0));
    let (sr, hd) = (stopped_read.clone(), handed.clone());
    let s = setup_with(Some(answer(|_| r(0, "ok"))), move |h| {
        h.save = None;
        h.branch_state = Some(Box::new(move |_| {
            let f = if reads.fetch_add(1, Ordering::SeqCst) == 0 {
                sr.future()
            } else {
                Box::pin(async { "ready".to_string() })
            };
            Box::pin(async move { Ok(f.await) })
        }));
        h.on_branch_end = Some(Box::new(move |_, _, _| {
            hd.fetch_add(1, Ordering::SeqCst);
        }));
    });
    let flow = s.start_opts(
        repo(),
        engine_review_work("continue", ""),
        "",
        engine_review_branch(),
    );
    s.flows.stop(&flow).unwrap();
    s.flows.pick_up(&flow).unwrap();
    s.end("run2", "done", "");
    flush().await;
    assert_eq!(s.get(&flow)["branch"]["state"], "ready");
    assert_eq!(handed.load(Ordering::SeqCst), 1);
    stopped_read.resolve("nothing".into());
    flush().await;
    assert_eq!(s.get(&flow)["branch"]["state"], "ready");
    assert_eq!(fs(&s.get(&flow), "outcome"), "changed");
    assert_eq!(handed.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_fleet_refuses_repo_manual_modes_and_skips_an_unreadable_modes_file() {
    let s = setup();
    let a = Repo {
        id: "a".into(),
        name: "a".into(),
        ..repo()
    };
    let b = Repo {
        id: "b".into(),
        name: "b".into(),
        ..repo()
    };
    let mut manual = automatic();
    for st in manual["steps"].as_array_mut().unwrap() {
        st["mode"] = json!("manual");
        st["modeFrom"] = json!("repo");
    }
    let workflow_for: WorkflowFor = Arc::new(move |r| {
        if r.id == "b" {
            return Err(".canopy/workflows.json must be an object".into());
        }
        Ok(manual.clone())
    });
    let fleet = s.flows.start_fleet(
        vec![a, b],
        automatic(),
        "",
        Arc::new(|_, _| Ok(default_agent())),
        None,
        Some(workflow_for),
    );
    assert_eq!(
        fleet["repos"],
        json!([
            { "repoId": "a", "skipped": "two's First step waits for a go, made manual by the repo's .canopy/workflows.json, and no one gives one in a fleet's run" },
            { "repoId": "b", "skipped": ".canopy/workflows.json must be an object" },
        ])
    );
    assert!(s.specs().is_empty());
}

#[tokio::test]
async fn a_fleet_refuses_file_manual_and_ask_steps_with_no_runs() {
    let mut manual = automatic();
    for st in manual["steps"].as_array_mut().unwrap() {
        st["mode"] = json!("manual");
    }
    for definition in [two(), manual] {
        let s = setup();
        let fleet = s.flows.start_fleet(
            vec![repo()],
            definition.clone(),
            "",
            Arc::new(|_, _| Ok(default_agent())),
            None,
            None,
        );
        let refusal =
            unattended_refusal(&definition, "a fleet's run").expect("fixture must need attendance");
        assert_eq!(fleet["repos"][0]["skipped"], json!(refusal));
        assert!(s.specs().is_empty());
        assert!(fleet["repos"][0].get("flowId").is_none());
    }
}

#[tokio::test]
async fn a_repo_auto_override_can_release_a_file_manual_step_for_its_fleet() {
    let s = setup();
    let mut manual = automatic();
    for st in manual["steps"].as_array_mut().unwrap() {
        st["mode"] = json!("manual");
    }
    let auto = automatic();
    let fleet = s.flows.start_fleet(
        vec![repo()],
        manual,
        "",
        Arc::new(|_, _| Ok(default_agent())),
        None,
        Some(Arc::new(move |_| Ok(auto.clone()))),
    );
    assert!(fleet["repos"][0].get("skipped").is_none());
    assert!(fleet["repos"][0].get("flowId").is_some());
    assert_eq!(s.specs().len(), 1);
}

#[tokio::test]
async fn when_started_waits_for_preparation_and_stops_before_agent_completion() {
    let read = Deferred::<Option<String>>::new();
    let rd = read.clone();
    let s = setup_with(None, move |h| {
        h.fingerprint = Some(Box::new(move |_| {
            let f = rd.future();
            Box::pin(async move { Ok(f.await) })
        }))
    });
    let flow = s.start(repo(), engine_review_work("continue", ""));
    let ready = Arc::new(AtomicBool::new(false));
    let (flows, id, rd) = (s.flows.clone(), flow.clone(), ready.clone());
    let started = tokio::spawn(async move {
        flows.when_started(Some(&id)).await;
        rd.store(true, Ordering::SeqCst);
    });
    flush().await;
    assert!(!ready.load(Ordering::SeqCst));
    assert!(s.specs().is_empty());
    read.resolve(Some("tree".into()));
    started.await.unwrap();
    assert_eq!(s.specs().len(), 1);
    assert_eq!(fs(&s.get(&flow), "status"), "working");
    s.flows.stop(&flow).unwrap();
}

#[tokio::test]
async fn stop_resolves_preparation_readiness_even_when_the_fingerprint_has_not_returned() {
    let read = Deferred::<Option<String>>::new();
    let rd = read.clone();
    let s = setup_with(None, move |h| {
        h.fingerprint = Some(Box::new(move |_| {
            let f = rd.future();
            Box::pin(async move { Ok(f.await) })
        }))
    });
    let flow = s.start(repo(), engine_review_work("continue", ""));
    let (flows, id) = (s.flows.clone(), flow.clone());
    let started = tokio::spawn(async move { flows.when_started(Some(&id)).await });
    flush().await;
    s.flows.stop(&flow).unwrap();
    started.await.unwrap();
    assert_eq!(fs(&s.get(&flow), "status"), "stopped");
    assert!(s.specs().is_empty());
    read.resolve(Some("tree".into()));
    flush().await;
    assert!(s.specs().is_empty());
}

#[tokio::test]
async fn when_started_does_not_wait_for_a_check_only_command_to_finish() {
    let check = Deferred::<CheckResult>::new();
    let c = check.clone();
    let s = setup_with(Some(Arc::new(move |_, _| c.future())), |_| {});
    let flow = s.start(repo(), wf("---\nblurb: b\n---\n\n## Check\ncheck: true\n"));
    s.flows.when_started(None).await;
    assert_eq!(ss(&s.get(&flow), 0, "status"), "checking");
    check.resolve(r(0, "done"));
    flush().await;
    assert_eq!(fs(&s.get(&flow), "status"), "done");
}

const THREE: &str =
    "---\nblurb: b\n---\n\n## Build\n\nBuild.\n\n## Test\n\nTest.\n\n## Wrap\n\nWrap.\n";

#[tokio::test]
async fn parks_the_flow_at_that_step_and_a_resume_runs_that_step_alone_on_what_the_earlier_ones_left()
 {
    let s = setup();
    let f = s.start(seed(), wf(THREE));
    s.end("run1", "done", "built");
    flush().await;
    s.end_err("run2", "failed", "", "API Error: 529 overloaded");
    flush().await;
    let now = s.get(&f);
    assert_eq!(
        (
            fs(&now, "status"),
            fs(&now, "parkedFor"),
            now["current"].clone()
        ),
        ("gated".into(), "failed".into(), json!(1))
    );
    assert_eq!(
        (ss(&now, 1, "status"), ss(&now, 1, "reason")),
        ("gated".into(), "API Error: 529 overloaded".into())
    );
    assert_eq!(ss(&now, 0, "status"), "passed");
    assert!(now.get("backTo").is_none());
    s.flows.resume(&f, FlowChoice::Retry).unwrap();
    flush().await;
    let now = s.get(&f);
    assert_eq!(
        (fs(&now, "status"), now["current"].clone()),
        ("working".into(), json!(1))
    );
    assert!(now.get("parkedFor").is_none());
    assert_eq!(s.specs().len(), 3);
    assert_eq!(s.specs()[2]["label"], "Test");
    assert!(task(&s.specs()[2]).starts_with(FAILED_RUN_NOTE));
    // Build was not run again, and its summary still stands
    assert!(task(&s.specs()[2]).contains("- Build: built"));
    s.end("run3", "done", "tested");
    flush().await;
    s.end("run4", "done", "wrapped");
    flush().await;
    assert_eq!(fs(&s.get(&f), "status"), "done");
}

#[tokio::test]
async fn continue_means_the_same_and_the_steps_claude_session_is_taken_up_with_the_failed_run_note()
{
    let s = setup();
    let f = s.start(seed(), wf(THREE));
    s.session("run1", "s1");
    s.end_err("run1", "failed", "half built", "boom");
    flush().await;
    let now = s.get(&f);
    assert_eq!(
        (
            fs(&now, "status"),
            fs(&now, "parkedFor"),
            now["current"].clone()
        ),
        ("gated".into(), "failed".into(), json!(0))
    );
    s.flows.resume(&f, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(s.specs().len(), 2);
    assert_eq!(s.specs()[1]["resume"], "s1");
    assert_eq!(s.specs()[1]["message"], FAILED_RUN_NOTE);
    let now = s.get(&f);
    assert_eq!(
        (ss(&now, 0, "status"), ss(&now, 0, "runId")),
        ("running".into(), "run2".into())
    );
}

#[tokio::test]
async fn a_session_that_cannot_be_taken_up_starts_the_step_over_once_and_a_second_error_parks_again()
 {
    let s = setup();
    let f = s.start(seed(), wf(THREE));
    s.session("run1", "s1");
    s.end_err("run1", "failed", "half built", "boom");
    flush().await;
    s.flows.resume(&f, FlowChoice::Retry).unwrap();
    flush().await;
    // Claude Code's answer to a session it cannot find: a result with no turns
    s.end_err(
        "run2",
        "failed",
        "",
        "No conversation found with session ID: s1",
    );
    flush().await;
    assert_eq!(s.specs().len(), 3);
    assert!(s.specs()[2].get("resume").is_none());
    s.end_err("run3", "failed", "", "boom again");
    flush().await;
    assert_eq!(s.specs().len(), 3);
    let now = s.get(&f);
    assert_eq!(
        (fs(&now, "status"), fs(&now, "parkedFor")),
        ("gated".into(), "failed".into())
    );
    assert_eq!(ss(&now, 0, "reason"), "boom again");
}

#[tokio::test]
async fn stop_at_the_park_ends_the_flow_and_the_park_comes_back_from_a_record() {
    let a = setup();
    let f = a.start(seed(), wf(THREE));
    a.end_err("run1", "failed", "", "boom");
    flush().await;
    let b = setup();
    restore_into(&b, a.last_record(&f), seed());
    let now = b.get(&f);
    assert_eq!(
        (fs(&now, "status"), fs(&now, "parkedFor")),
        ("gated".into(), "failed".into())
    );
    b.flows.resume(&f, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(b.specs().len(), 1);
    assert_eq!(b.specs()[0]["label"], "Build");

    a.flows.resume(&f, FlowChoice::Stop).unwrap();
    flush().await;
    assert_eq!(fs(&a.get(&f), "status"), "stopped");
}

#[tokio::test]
async fn a_repo_that_is_no_seed_still_fails_its_flow_on_a_failed_run() {
    let s = setup();
    let f = s.start(repo(), wf(THREE));
    s.end_err("run1", "failed", "", "boom");
    flush().await;
    let now = s.get(&f);
    assert_eq!(
        (fs(&now, "status"), fs(&now, "error")),
        ("failed".into(), "boom".into())
    );
    assert!(now.get("parkedFor").is_none());
}

const J: &str = "---\nblurb: b\n---\n\n## Build\n\nBuild.\n\n## Accept\ngate: judge\nretries: 1\nback: Build\n\nJudge.\n";

fn partly_judge() -> AnswersHook {
    evaluator_of(
        json!({ "fit": { "choice": "partly", "probabilities": { "partly": 0.9 } }, "evidence": { "probability": 0.9 }, "rules": { "probability": 0 } }),
    )
}

#[tokio::test]
async fn the_flows_own_rewind_carries_the_judge_steps_closing_words_to_the_builder() {
    let s = setup_with(None, |h| h.judge = Some(partly_judge()));
    s.start(repo(), wf(J));
    s.end("run1", "done", "built");
    flush().await;
    s.end("run2", "done", "the export button\nis missing");
    flush().await;
    assert_eq!(s.specs()[2]["label"], "Build");
    assert!(task(&s.specs()[2]).contains(
        "the Accept step did not accept the work: the judge says it only partly meets the intent. Accept's closing words: the export button is missing"
    ));
}

#[tokio::test]
async fn out_of_retries_the_park_names_the_step_a_retry_goes_back_to_and_a_retry_goes_there_past_the_count()
 {
    let s = setup_with(None, |h| h.judge = Some(partly_judge()));
    let flow = s.start(repo(), wf(J));
    for (id, said) in [
        ("run1", "built"),
        ("run2", "no export"),
        ("run3", "built again"),
        ("run4", "still no export"),
    ] {
        s.end(id, "done", said);
        flush().await;
    }
    let f = s.get(&flow);
    assert_eq!(
        (fs(&f, "status"), f["current"].clone(), fs(&f, "backTo")),
        ("gated".into(), json!(1), "Build".into())
    );
    s.flows.resume(&flow, FlowChoice::Retry).unwrap();
    flush().await;
    let f = s.get(&flow);
    assert_eq!(
        (fs(&f, "status"), f["current"].clone()),
        ("working".into(), json!(0))
    );
    assert!(f.get("backTo").is_none());
    assert_eq!(s.specs().len(), 5);
    assert_eq!(s.specs()[4]["label"], "Build");
    assert!(task(&s.specs()[4]).contains(
        "the judge says it only partly meets the intent. Accept's closing words: still no export"
    ));
    // by hand: the step's own retries are not spent, and the rewind is on record
    assert_eq!(f["tries"], json!({ "Accept": 1 }));
    assert_eq!(f["rewinds"].as_array().unwrap().len(), 2);
    assert_eq!(
        (
            f["rewinds"][1]["from"].clone(),
            f["rewinds"][1]["to"].clone()
        ),
        (json!("Accept"), json!("Build"))
    );
    // the builder's next work is judged again, and a second no parks again
    s.end("run5", "done", "built a third time");
    flush().await;
    s.end("run6", "done", "export is in");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(
        (fs(&f, "status"), f["current"].clone(), fs(&f, "backTo")),
        ("gated".into(), json!(1), "Build".into())
    );
}

#[tokio::test]
async fn a_park_kept_before_back_to_existed_says_where_its_retry_goes_once_it_is_taken_back() {
    let a = setup_with(None, |h| h.judge = Some(partly_judge()));
    let flow = a.start(repo(), wf(J));
    for id in ["run1", "run2", "run3", "run4"] {
        a.end(id, "done", "x");
        flush().await;
    }
    let mut rec = a.last_record(&flow);
    // as an engine from before 23e6f223 wrote it
    rec["flow"].as_object_mut().unwrap().shift_remove("backTo");
    let b = setup_with(None, |h| h.judge = Some(partly_judge()));
    restore_into(&b, rec, repo());
    let f = b.get(&flow);
    assert_eq!(
        (fs(&f, "status"), f["current"].clone(), fs(&f, "backTo")),
        ("gated".into(), json!(1), "Build".into())
    );
    // and the retry does what the word says
    b.flows.resume(&flow, FlowChoice::Retry).unwrap();
    flush().await;
    assert_eq!(b.specs()[0]["label"], "Build");
}

#[tokio::test]
async fn continue_at_the_judges_no_is_the_users_yes_the_gate_passes() {
    let s = setup_with(None, |h| h.judge = Some(partly_judge()));
    let flow = s.start(repo(), wf(J));
    for id in ["run1", "run2", "run3", "run4"] {
        s.end(id, "done", "x");
        flush().await;
    }
    s.flows.resume(&flow, FlowChoice::Continue).unwrap();
    flush().await;
    assert_eq!(fs(&s.get(&flow), "status"), "done");
    assert_eq!(s.specs().len(), 4);
}

#[tokio::test]
async fn a_judge_that_could_not_answer_refused_nothing_a_retry_asks_it_again_alone() {
    let down = Arc::new(AtomicBool::new(true));
    let d = down.clone();
    let s = setup_with(None, move |h| {
        h.judge = Some(Box::new(move |_| {
            let down = d.load(Ordering::SeqCst);
            Box::pin(async move {
                if down {
                    Err("gateway down".to_string())
                } else {
                    Ok(
                        json!({ "fit": { "choice": "meets", "probabilities": { "meets": 0.9 } }, "evidence": { "probability": 0.9 }, "rules": { "probability": 0 } }),
                    )
                }
            })
        }))
    });
    let flow = s.start(repo(), wf(J));
    s.end("run1", "done", "built");
    flush().await;
    s.end("run2", "done", "it does");
    flush().await;
    let f = s.get(&flow);
    assert_eq!(ss(&f, 1, "reason"), "judgment unavailable: gateway down");
    assert!(f.get("backTo").is_none());
    down.store(false, Ordering::SeqCst);
    s.flows.resume(&flow, FlowChoice::Retry).unwrap();
    flush().await;
    assert_eq!(s.specs().len(), 3);
    assert_eq!(s.specs()[2]["label"], "Accept");
}

#[tokio::test]
async fn a_failed_check_out_of_retries_goes_back_with_its_output() {
    let s = setup_with(Some(answer(|_| r(1, "2 fail"))), |_| {});
    let flow = s.start(repo(), wf(CHECKED_RETRY));
    for id in ["run1", "run2", "run3"] {
        s.end(id, "done", "x");
        flush().await;
    }
    let f = s.get(&flow);
    assert_eq!(
        (fs(&f, "status"), fs(&f, "backTo")),
        ("gated".into(), "Build".into())
    );
    s.flows.resume(&flow, FlowChoice::Retry).unwrap();
    flush().await;
    assert_eq!(s.specs().len(), 4);
    assert_eq!(s.specs()[3]["label"], "Build");
    assert!(
        task(&s.specs()[3])
            .contains("the Test step did not accept the work: check failed with exit 1:\n2 fail")
    );
}
