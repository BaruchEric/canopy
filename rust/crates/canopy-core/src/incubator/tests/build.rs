//! `describe("scout and build-new")`

use super::*;

/// `chain()`: a world that knows scout and build-new, with this ship or none
fn chain(ship: Option<&FakeShip>) -> World {
    let w = world_with(|d, _| d.ship = ship.and_then(FakeShip::dep));
    staged(&w);
    w
}

/// `w.workflows.set("scout", SCOUT_STAGE)` and the same for build-new
fn staged(w: &World) {
    w.workflows.with(|m| {
        m.insert("scout".to_string(), scout_stage());
        m.insert("build-new".to_string(), build_stage());
    });
}

/// a sprout through clarify with no questions, so scout has started
async fn scouting(w: &World) -> Value {
    let s = w.inc.create(text_intake("coin counter")).await.unwrap();
    w.inc.idle().await;
    end_done(w, &text_of(&s, "id"), &[(".canopy/questions.json", "[]")]).await
}

/// a sprout through scout and build-new, at canopy's ship
async fn shipped(w: &World) -> Value {
    let s = scouting(w).await;
    let id = text_of(&s, "id");
    end_done(w, &id, &[(".canopy/pick.json", PICK)]).await;
    end_done(w, &id, &[(".canopy/smoke.md", "status: 200")]).await
}

/// a sprout whose deploy is under way and held there until `release`
async fn mid_deploy(ship: &FakeShip, w: &World) -> Value {
    let s = scouting(w).await;
    let id = text_of(&s, "id");
    end_done(w, &id, &[(".canopy/pick.json", PICK)]).await;
    let cur = w.now(&id);
    w.seeds.put(
        &text_of(&cur, "seedPath"),
        ".canopy/smoke.md",
        "status: 200",
    );
    w.flows.mv(&last_flow_id(&cur), json!({ "status": "done" }));
    // the TypeScript looks for the deploy's call every millisecond, 200 times
    settle(w, ship).await;
    w.now(&id)
}

/// Everything under way done but the deploys the ship holds, which `idle()`
/// would wait on. The TypeScript sleeps a few milliseconds for this, which
/// is long there. Here a stage's work on a busy machine can outlast such a
/// sleep (one stage took from 2 to 160 ms), so this waits for the work and
/// not for the clock: it is over once every piece of background work still
/// counted is a deploy the ship holds.
async fn settle(w: &World, ship: &FakeShip) {
    for _ in 0..1_000_000 {
        tokio::task::yield_now().await;
        let held = ship.held.lock().unwrap().len();
        if w.inc.0.pending.load(Ordering::SeqCst) <= held {
            return;
        }
    }
    panic!("the background work never settled");
}

/// `s.flows.at(-1)?.flowId ?? ""`
fn last_flow_id(s: &Value) -> String {
    last_flow(s)
        .map(|f| text_of(f.1, "flowId"))
        .unwrap_or_default()
}

/// `s.flows.at(-1)`
fn last_entry(s: &Value) -> Value {
    last_flow(s).map(|f| f.1.clone()).unwrap_or(Value::Null)
}

/// `w.flows.started.map((r) => r.workflow.name)`
fn started_names(w: &World) -> Vec<String> {
    w.flows
        .started
        .with(|s| s.iter().map(|r| text_of(&r.workflow, "name")).collect())
}

/// `w.flows.get(id)?.status`
fn flow_status(w: &World, id: &str) -> Option<String> {
    w.flows.flow(id).map(|f| text_of(&f, "status"))
}

/// `wf.steps`, which a workflow always has
fn steps(wf: &Value) -> &Vec<Value> {
    wf["steps"].as_array().expect("a workflow has steps")
}

/// `st.tools.includes("Bash")`
fn has_bash(step: &Value) -> bool {
    let tools = step["tools"].as_array().expect("a step has tools");
    tools.contains(&json!("Bash"))
}

/// a reason a test changes: `let why: string | null`
fn reason(at: Option<&str>) -> Arc<Held<Option<String>>> {
    Arc::new(Held::new(at.map(str::to_string)))
}

const RUNNER_AWAY: &str = "the stage runner is not answering";

#[tokio::test]
async fn with_no_isolation_a_queued_sprout_waits_holds_no_slot_and_starts_on_the_next_pump_once_isolation_answers()
 {
    let why = reason(Some(RUNNER_AWAY));
    let said: Arc<Held<Vec<Option<String>>>> = Arc::default();
    let w = world_with(|d, _| {
        let why = why.clone();
        d.isolation = Some(Arc::new(move || why.get()));
        let said = said.clone();
        d.on_waiting = Some(Arc::new(move |r: Option<&str>| {
            said.with(|s| s.push(r.map(str::to_string)));
        }));
    });
    let s = w.inc.create(text_intake("coin counter")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    assert_eq!(w.now(&id)["status"], "queued");
    assert_eq!(w.now(&id)["flows"], json!([]));
    assert_eq!(w.flows.started.get().len(), 0);
    assert_eq!(
        w.inc.waiting().as_deref(),
        Some("the stage runner is not answering")
    );
    why.set(None);
    w.inc.pump();
    w.inc.idle().await;
    assert_eq!(w.now(&id)["status"], "clarifying");
    assert_eq!(w.inc.waiting(), None);
    // said once each time it changed, not on every pump
    assert_eq!(
        said.get(),
        vec![Some("the stage runner is not answering".to_string()), None]
    );
}

#[tokio::test]
async fn waiting_says_why_a_sprout_is_held_for_the_runner_even_while_every_slot_is_full_and_nothing_when_only_the_slots_hold_it()
 {
    let why = reason(None);
    let w = world_with(|d, _| {
        let why = why.clone();
        d.isolation = Some(Arc::new(move || why.get()));
    });
    let a = w.inc.create(text_intake("coin counter")).await.unwrap();
    let b = w.inc.create(text_intake("tip jar")).await.unwrap();
    w.inc.idle().await;
    assert_eq!(w.now(&text_of(&a, "id"))["status"], "clarifying");
    assert_eq!(w.now(&text_of(&b, "id"))["status"], "clarifying");
    let c = w.inc.create(text_intake("tally")).await.unwrap();
    let c = text_of(&c, "id");
    w.inc.idle().await;
    // full slots alone are no reason to give
    assert_eq!(w.now(&c)["status"], "queued");
    assert_eq!(w.inc.waiting(), None);
    why.set(Some(RUNNER_AWAY.to_string()));
    w.inc.pump();
    w.inc.idle().await;
    assert_eq!(w.now(&c)["status"], "queued");
    assert_eq!(
        w.inc.waiting().as_deref(),
        Some("the stage runner is not answering")
    );
}

#[tokio::test]
async fn a_sprout_whose_next_step_is_canopy_s_own_ship_still_ships_while_stages_wait() {
    let why = reason(None);
    let ship = FakeShip::new();
    let w = world_with(|d, _| {
        d.ship = ship.dep();
        let why = why.clone();
        d.isolation = Some(Arc::new(move || why.get()));
    });
    staged(&w);
    let s = w.inc.create(text_intake("coin counter")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    end_done(&w, &id, &[(".canopy/questions.json", "[]")]).await;
    end_done(&w, &id, &[(".canopy/pick.json", PICK)]).await;
    // a second idea queues behind it while the runner is away
    why.set(Some(RUNNER_AWAY.to_string()));
    let other = w.inc.create(text_intake("tip jar")).await.unwrap();
    let other = text_of(&other, "id");
    w.inc.idle().await;
    assert_eq!(w.now(&other)["status"], "queued");
    let after = end_done(&w, &id, &[(".canopy/smoke.md", "status: 200")]).await;
    assert_eq!(after["status"], "live");
    assert!(
        ship.calls
            .get()
            .contains(&"deploy coin-counter".to_string())
    );
    assert_eq!(w.now(&other)["status"], "queued");
    assert_eq!(
        w.inc.waiting().as_deref(),
        Some("the stage runner is not answering")
    );
}

#[tokio::test]
async fn scout_starts_with_the_workspace_reads_and_the_manifest_named_in_its_note() {
    let w = chain(None);
    let s = scouting(&w).await;
    assert_eq!(s["status"], "researching");
    let started = w.flows.started.get().last().cloned().unwrap();
    assert_eq!(started.workflow["name"], "scout");
    let dir = format!("/root/_incubator/.shared/workspace/{}", text_of(&s, "id"));
    let tools = started.workflow["steps"][0]["tools"].as_array().unwrap();
    assert!(tools.contains(&json!(format!("Read(/{dir}/**)"))));
    assert!(
        !tools
            .iter()
            .any(|t| t.as_str().is_some_and(|t| t.contains("/root/_devhub")))
    );
    assert!(started.note.contains(&format!("{dir}/manifest.json")));
}

#[tokio::test]
async fn a_new_pick_on_vercel_is_kept_scout_s_files_are_committed_and_build_new_starts() {
    let w = chain(None);
    let s = scouting(&w).await;
    let files = [
        (".canopy/pick.json", PICK),
        (".canopy/research.md", "# Research"),
    ];
    let after = end_done(&w, &text_of(&s, "id"), &files).await;
    assert_eq!(
        after["pick"],
        json!({ "kind": "new", "host": "vercel", "why": "nothing close exists" })
    );
    assert_eq!(w.seeds.messages().last().unwrap(), "scout: coin counter");
    assert_eq!(after["status"], "building");
    assert_eq!(
        w.flows.started.get().last().unwrap().workflow["name"],
        "build-new"
    );
}

#[tokio::test]
async fn behind_the_stage_runner_build_new_s_steps_get_a_bare_bash_scout_and_clarify_do_not() {
    let w = world_with(|d, _| d.shell = true);
    staged(&w);
    let s = scouting(&w).await;
    let files = [
        (".canopy/pick.json", PICK),
        (".canopy/research.md", "# Research"),
    ];
    end_done(&w, &text_of(&s, "id"), &files).await;
    let started: Vec<Value> = w
        .flows
        .started
        .with(|s| s.iter().map(|r| r.workflow.clone()).collect());
    let (clarify, scout, build) = (&started[0], &started[1], &started[2]);
    assert_eq!(build["name"], "build-new");
    assert!(steps(build).iter().all(has_bash));
    assert!(!steps(scout).iter().any(has_bash));
    assert!(!steps(clarify).iter().any(has_bash));
}

#[tokio::test]
async fn unisolated_build_new_keeps_its_workflow_s_own_tools() {
    let w = chain(None);
    let s = scouting(&w).await;
    let files = [
        (".canopy/pick.json", PICK),
        (".canopy/research.md", "# Research"),
    ];
    end_done(&w, &text_of(&s, "id"), &files).await;
    let last = w.flows.started.get().last().cloned().unwrap();
    assert!(!steps(&last.workflow).iter().any(has_bash));
}

#[tokio::test]
async fn a_pick_on_vercel_convex_parks_with_its_one_line_and_is_not_kept_no_pick_parks_too() {
    let w = chain(None);
    let s = scouting(&w).await;
    let convex = r#"{"kind":"new","host":"vercel+convex","why":"w"}"#;
    let after = end_done(&w, &text_of(&s, "id"), &[(".canopy/pick.json", convex)]).await;
    assert_eq!(after["status"], "parked");
    assert_eq!(
        after["parked"],
        "vercel+convex is parked: canopy cannot run a Convex deploy without handing it files outside the project; pick vercel+firebase for a database"
    );
    assert!(after.get("pick").is_none());
    let w2 = chain(None);
    let s2 = scouting(&w2).await;
    assert_eq!(
        end_done(&w2, &text_of(&s2, "id"), &[]).await["parked"],
        "scout ended without a .canopy/pick.json"
    );
}

#[tokio::test]
async fn the_judge_turning_the_idea_down_at_eval_rejects_the_sprout_stops_the_flow_and_frees_the_slot()
 {
    let w = chain(None);
    let s = scouting(&w).await;
    let judgment = json!({
        "answers": { "fit": { "choice": "misses" }, "evidence": { "probability": 0.9 }, "rules": { "probability": 0 } },
        "go": false,
        "rejected": true,
        "reason": "a coin counter already ships with every phone",
    });
    let patch = json!({
        "status": "gated",
        "current": 1,
        "steps": [
            { "name": "Research", "status": "passed" },
            { "name": "Eval", "status": "gated", "reason": judgment["reason"], "judgment": judgment },
        ],
    });
    let after = end(&w, &text_of(&s, "id"), &[], patch).await;
    assert_eq!(after["status"], "rejected");
    assert_eq!(
        after["parked"],
        "a coin counter already ships with every phone"
    );
    let last = last_entry(&after);
    assert_eq!(last["outcome"], "rejected");
    assert_eq!(
        flow_status(&w, &last_flow_id(&after)).as_deref(),
        Some("stopped")
    );
    assert_eq!(last["digest"]["steps"][1]["judgment"]["fit"], "misses");
    assert_eq!(after["retro"]["for"], "end");
}

#[tokio::test]
async fn the_status_follows_build_new_s_step_and_its_end_commits_the_notes_and_goes_to_canopy_s_ship()
 {
    let w = chain(None);
    let s = scouting(&w).await;
    let id = text_of(&s, "id");
    let building = end_done(&w, &id, &[(".canopy/pick.json", PICK)]).await;
    let flow_id = last_flow_id(&building);
    w.flows.mv(
        &flow_id,
        json!({ "current": 1, "steps": [{ "name": "Scaffold", "status": "passed" }, { "name": "Test", "status": "running" }, { "name": "Accept", "status": "pending" }] }),
    );
    w.inc.idle().await;
    assert_eq!(w.now(&id)["status"], "testing");
    w.flows.mv(
        &flow_id,
        json!({ "current": 2, "steps": [{ "name": "Scaffold", "status": "passed" }, { "name": "Test", "status": "passed" }, { "name": "Accept", "status": "running" }] }),
    );
    w.inc.idle().await;
    assert_eq!(w.now(&id)["status"], "accepting");
    let files = [
        (".canopy/smoke.md", "status: 200"),
        (".canopy/accept.md", "met"),
    ];
    end_done(&w, &id, &files).await;
    assert_eq!(w.seeds.messages().last().unwrap(), "build: coin counter");
}

#[tokio::test]
async fn ship_makes_the_private_repo_pushes_deploys_and_goes_live() {
    let ship = FakeShip::new();
    let w = chain(Some(&ship));
    let s = shipped(&w).await;
    assert_eq!(
        ship.calls.get(),
        [
            "create coin-counter",
            "project coin-counter",
            "push eric/coin-counter",
            "deploy coin-counter"
        ]
    );
    assert_eq!(s["status"], "live");
    assert_eq!(s["url"], "https://coin-counter.vercel.app");
    assert_eq!(s["privateRepo"], "eric/coin-counter");
    assert_eq!(s["vercelProject"], "coin-counter");
    // going live brings its retro, which this world has no workflow for: it fails, and the sprout stays live
    assert_eq!(s["retro"]["for"], "end");
    assert_eq!(s["retro"]["state"], "failed");
    assert_eq!(s["retro"]["reason"], "the retro workflow is not installed");
}

#[tokio::test]
async fn push_and_deploy_ship_one_bundle_made_once_and_let_go_after() {
    let ship = FakeShip::new();
    let w = chain(Some(&ship));
    let s = shipped(&w).await;
    assert_eq!(s["status"], "live");
    assert_eq!(
        ship.bundles.get(),
        vec![BundleMade {
            file: "/scratch/0.bundle".into(),
            head: "h1".into(),
            done: true,
        }]
    );
    assert_eq!(
        ship.shipped_from.get(),
        ["/scratch/0.bundle", "/scratch/0.bundle"]
    );
    assert_eq!(s["builtHead"], "h1");
}

#[tokio::test]
async fn a_seed_that_moved_after_the_build_was_accepted_parks_before_the_push_a_resume_ships_it_as_it_is()
 {
    let ship = FakeShip::new();
    let w = chain(Some(&ship));
    // another seed's stage, or anything else, committed here after the accept
    ship.head.set("h2".into());
    let s = shipped(&w).await;
    let id = text_of(&s, "id");
    assert_eq!(s["status"], "parked");
    assert!(text_of(&s, "parked").contains("the seed moved after the build was accepted"));
    assert_eq!(
        ship.calls.get(),
        ["create coin-counter", "project coin-counter"]
    );
    assert!(ship.bundles.get().iter().all(|b| b.done));
    w.inc.resume(&id, "retry").await.unwrap();
    w.inc.idle().await;
    assert_eq!(w.now(&id)["status"], "live");
    let calls = ship.calls.get();
    assert_eq!(
        calls[calls.len() - 2..],
        ["push eric/coin-counter", "deploy coin-counter"]
    );
}

#[tokio::test]
async fn a_deploy_that_fails_parks_with_the_reason_resume_skips_the_repo_and_project_already_made()
{
    let ship = FakeShip::new();
    ship.fail_deploy
        .set(Some("vercel deploy: Build failed".into()));
    let w = chain(Some(&ship));
    let s = shipped(&w).await;
    let id = text_of(&s, "id");
    assert_eq!(s["status"], "parked");
    assert_eq!(s["parked"], "deploy: vercel deploy: Build failed");
    ship.fail_deploy.set(None);
    ship.calls.set(vec![]);
    w.inc.resume(&id, "retry").await.unwrap();
    w.inc.idle().await;
    assert_eq!(
        ship.calls.get(),
        ["push eric/coin-counter", "deploy coin-counter"]
    );
    assert_eq!(w.now(&id)["status"], "live");
}

#[tokio::test]
async fn a_host_that_is_not_ready_parks_before_anything_is_made() {
    let ship = FakeShip::new();
    ship.ready_as
        .set(Some("add VERCEL_TOKEN to mini's .env".into()));
    let s = shipped(&chain(Some(&ship))).await;
    assert_eq!(s["parked"], "add VERCEL_TOKEN to mini's .env");
    assert_eq!(ship.calls.get(), Vec::<String>::new());
}

#[tokio::test]
async fn no_shipper_parks_with_the_reason() {
    let s = shipped(&chain(None)).await;
    assert_eq!(s["parked"], "this backend has no deploy set up");
}

#[tokio::test]
async fn new_input_while_the_deploy_runs_is_refused_so_a_stale_build_never_goes_live_over_it() {
    let ship = FakeShip::new();
    ship.hold.set(true);
    let w = chain(Some(&ship));
    let s = mid_deploy(&ship, &w).await;
    let id = text_of(&s, "id");
    assert_eq!(s["status"], "deploying");
    let err = w
        .inc
        .add_inputs(&id, text_intake("make it blue"))
        .await
        .unwrap_err();
    assert_eq!(err.status, 409);
    ship.release();
    w.inc.idle().await;
    assert_eq!(w.now(&id)["status"], "live");
}

#[tokio::test]
async fn a_restart_mid_deploy_pushes_and_deploys_again_and_makes_no_second_repo_or_project() {
    let first = FakeShip::new();
    first.hold.set(true);
    let w = chain(Some(&first));
    let s = mid_deploy(&first, &w).await;
    let id = text_of(&s, "id");
    assert_eq!(s["privateRepo"], "eric/coin-counter");
    assert_eq!(s["vercelProject"], "coin-counter");
    let again = FakeShip::new();
    let r = chain(Some(&again));
    r.store.records.share(&w.store.records);
    r.store.inputs.share(&w.store.inputs);
    r.seeds.files.share(&w.seeds.files);
    r.flows.flows.share(&w.flows.flows);
    let paths: Vec<String> = w.seeds.files.with(|m| m.keys().cloned().collect());
    r.repos
        .with(|repos| repos.extend(paths.iter().map(|p| p.replacen("/root/", "", 1))));
    r.inc.restore().await;
    r.inc.idle().await;
    assert_eq!(
        again.calls.get(),
        ["push eric/coin-counter", "deploy coin-counter"]
    );
    assert_eq!(r.now(&id)["status"], "live");
    first.release();
    w.inc.idle().await;
}

#[tokio::test]
async fn a_deploy_holds_its_slot_a_third_sprout_waits_until_one_deploy_ends() {
    let ship = FakeShip::new();
    ship.hold.set(true);
    let w = chain(Some(&ship));
    // idle() would wait on the held deploy, so this waits with `settle`
    // (the TypeScript sleeps 15 ms each time)
    async fn finish(w: &World, ship: &FakeShip, id: &str, files: &[(&str, &str)]) {
        let s = w.now(id);
        for (rel, text) in files {
            w.seeds.put(&text_of(&s, "seedPath"), rel, text);
        }
        w.flows.mv(&last_flow_id(&s), json!({ "status": "done" }));
        settle(w, ship).await;
    }
    async fn deploying_at(w: &World, ship: &FakeShip, text: &str) -> Value {
        let s = w.inc.create(text_intake(text)).await.unwrap();
        let id = text_of(&s, "id");
        settle(w, ship).await;
        finish(w, ship, &id, &[(".canopy/questions.json", "[]")]).await;
        finish(w, ship, &id, &[(".canopy/pick.json", PICK)]).await;
        finish(w, ship, &id, &[(".canopy/smoke.md", "status: 200")]).await;
        w.now(&id)
    }
    let a = deploying_at(&w, &ship, "coin counter").await;
    let b = deploying_at(&w, &ship, "tip splitter").await;
    let (a_id, b_id) = (text_of(&a, "id"), text_of(&b, "id"));
    assert_eq!(a["status"], "deploying");
    assert_eq!(b["status"], "deploying");
    let third = w.inc.create(text_intake("unit converter")).await.unwrap();
    let third = text_of(&third, "id");
    settle(&w, &ship).await;
    assert_eq!(w.now(&third)["status"], "queued");
    assert_eq!(w.now(&third)["flows"], json!([]));
    ship.release_one();
    settle(&w, &ship).await;
    assert_eq!(w.now(&a_id)["status"], "live");
    assert_eq!(w.now(&b_id)["status"], "deploying");
    assert_eq!(w.now(&third)["status"], "clarifying");
    ship.release();
    w.inc.idle().await;
    assert_eq!(w.now(&b_id)["status"], "live");
}

#[tokio::test]
async fn a_failure_between_steps_keeps_the_repo_on_record_resume_makes_no_second_repo() {
    let ship = FakeShip::new();
    ship.fail_project
        .set(Some("vercel project: no scope".into()));
    let w = chain(Some(&ship));
    let s = shipped(&w).await;
    let id = text_of(&s, "id");
    assert_eq!(s["status"], "parked");
    assert_eq!(s["parked"], "deploy: vercel project: no scope");
    assert_eq!(s["privateRepo"], "eric/coin-counter");
    assert!(s.get("vercelProject").is_none());
    ship.fail_project.set(None);
    ship.calls.set(vec![]);
    w.inc.resume(&id, "retry").await.unwrap();
    w.inc.idle().await;
    assert_eq!(
        ship.calls.get(),
        [
            "project coin-counter",
            "push eric/coin-counter",
            "deploy coin-counter"
        ]
    );
    assert_eq!(w.now(&id)["status"], "live");
}

#[tokio::test]
async fn a_repo_asked_for_whose_answer_never_came_is_taken_up_on_the_next_try_not_made_again_under_the_next_name_incubator_review_p1()
 {
    let ship = FakeShip::new();
    // gh timed out with the repo made
    ship.cut_repo
        .set(Some("gh repo create eric/coin-counter: timed out".into()));
    let w = chain(Some(&ship));
    let on_record: Arc<Held<Vec<Option<Value>>>> = Arc::default();
    let (seen, store) = (on_record.clone(), w.store.clone());
    ship.on_ask.set(Some(Arc::new(move |_| {
        let asked = store
            .record("sp_000000000001")
            .and_then(|s| s.get("shipAsked").cloned());
        seen.with(|o| o.push(asked));
    })));
    let s = shipped(&w).await;
    let id = text_of(&s, "id");
    assert_eq!(
        s["parked"],
        "deploy: gh repo create eric/coin-counter: timed out"
    );
    assert!(s.get("privateRepo").is_none());
    // the name was in the record's file before gh was asked for it
    assert_eq!(
        on_record.get(),
        vec![Some(json!({ "repo": "eric/coin-counter" }))]
    );
    assert_eq!(s["shipAsked"], json!({ "repo": "eric/coin-counter" }));
    ship.cut_repo.set(None);
    ship.cut_project.set(None);
    w.inc.resume(&id, "retry").await.unwrap();
    w.inc.idle().await;
    let after = w.now(&id);
    assert_eq!(after["status"], "live");
    assert_eq!(after["privateRepo"], "eric/coin-counter");
    assert_eq!(ship.made.get(), ["eric/coin-counter", "coin-counter"]);
    // answered, so the asked names are off the record
    assert!(after.get("shipAsked").is_none());
    assert!(w.store.record(&id).unwrap().get("shipAsked").is_none());
}

#[tokio::test]
async fn the_same_for_the_vercel_project_with_the_repo_already_on_record() {
    let ship = FakeShip::new();
    ship.cut_project.set(Some(
        "the Vercel API answered 504 making project coin-counter".into(),
    ));
    let w = chain(Some(&ship));
    let s = shipped(&w).await;
    let id = text_of(&s, "id");
    assert_eq!(
        s["parked"],
        "deploy: the Vercel API answered 504 making project coin-counter"
    );
    assert_eq!(s["privateRepo"], "eric/coin-counter");
    assert_eq!(s["shipAsked"], json!({ "project": "coin-counter" }));
    ship.cut_repo.set(None);
    ship.cut_project.set(None);
    w.inc.resume(&id, "retry").await.unwrap();
    w.inc.idle().await;
    let after = w.now(&id);
    assert_eq!(after["status"], "live");
    assert_eq!(after["vercelProject"], "coin-counter");
    assert_eq!(after["url"], "https://coin-counter.vercel.app");
    assert_eq!(ship.made.get(), ["eric/coin-counter", "coin-counter"]);
    assert!(w.now(&id).get("shipAsked").is_none());
}

#[tokio::test]
async fn a_name_that_cannot_be_put_on_record_is_never_asked_for() {
    let ship = FakeShip::new();
    let w = chain(Some(&ship));
    let s = scouting(&w).await;
    let id = text_of(&s, "id");
    end_done(&w, &id, &[(".canopy/pick.json", PICK)]).await;
    w.store
        .fail_save
        .set(Some("no space left on device".into()));
    let after = end_done(&w, &id, &[(".canopy/smoke.md", "status: 200")]).await;
    assert_eq!(after["parked"], "deploy: no space left on device");
    assert_eq!(ship.made.get(), Vec::<String>::new());
}

#[tokio::test]
async fn input_that_arrives_while_scout_runs_stops_scout_and_clarify_reads_it_at_once_incubator_review_p2()
 {
    let w = chain(None);
    let s = scouting(&w).await;
    let id = text_of(&s, "id");
    let scout = last_flow_id(&w.now(&id));
    w.inc
        .add_inputs(&id, text_intake("and it should count euros"))
        .await
        .unwrap();
    w.inc.idle().await;
    let after = w.now(&id);
    assert_eq!(flow_status(&w, &scout).as_deref(), Some("stopped"));
    let entry = list_at(&after, "flows")
        .iter()
        .find(|f| f["flowId"] == scout.as_str());
    assert_eq!(entry.unwrap()["outcome"], "superseded");
    assert!(after.get("pick").is_none());
    assert!(after.get("parked").is_none());
    assert_eq!(started_names(&w), ["clarify", "scout", "clarify"]);
    assert_eq!(after["status"], "clarifying");
}

#[tokio::test]
async fn input_that_arrives_while_a_build_runs_stops_the_build_and_the_build_runs_again_on_the_pick_scout_makes_next()
 {
    let w = chain(None);
    let s = scouting(&w).await;
    let id = text_of(&s, "id");
    assert_eq!(
        end_done(&w, &id, &[(".canopy/pick.json", PICK)]).await["status"],
        "building"
    );
    let build = last_flow_id(&w.now(&id));
    w.inc
        .add_inputs(&id, text_intake("and dark mode"))
        .await
        .unwrap();
    w.inc.idle().await;
    assert_eq!(flow_status(&w, &build).as_deref(), Some("stopped"));
    assert!(w.now(&id).get("parked").is_none());
    assert_eq!(
        started_names(&w),
        ["clarify", "scout", "build-new", "clarify"]
    );
    end_done(&w, &id, &[(".canopy/questions.json", "[]")]).await;
    assert_eq!(
        w.flows.started.get().last().unwrap().workflow["name"],
        "scout"
    );
    let again = end_done(&w, &id, &[(".canopy/pick.json", PICK)]).await;
    assert_eq!(again["status"], "building");
    assert_eq!(
        started_names(&w),
        [
            "clarify",
            "scout",
            "build-new",
            "clarify",
            "scout",
            "build-new"
        ]
    );
}

#[tokio::test]
async fn a_scout_parked_at_its_judge_when_input_arrives_is_stopped_as_well_and_the_project_goes_on_to_clarify()
 {
    let w = chain(None);
    let s = scouting(&w).await;
    let id = text_of(&s, "id");
    let scout = last_flow_id(&w.now(&id));
    let patch = json!({
        "status": "gated",
        "current": 1,
        "steps": [
            { "name": "Research", "status": "passed" },
            { "name": "Eval", "status": "gated", "reason": "the judge is not sure" },
        ],
    });
    let parked = end(&w, &id, &[], patch).await;
    assert_eq!(parked["status"], "parked");
    w.inc
        .add_inputs(&id, text_intake("it only needs coins"))
        .await
        .unwrap();
    w.inc.idle().await;
    let after = w.now(&id);
    assert_eq!(flow_status(&w, &scout).as_deref(), Some("stopped"));
    assert!(after.get("parked").is_none());
    assert_eq!(after["status"], "clarifying");
    assert_eq!(started_names(&w), ["clarify", "scout", "clarify"]);
}

#[tokio::test]
async fn with_the_real_share_a_scout_reads_the_copies_under_incubator_shared_and_a_dismiss_removes_them()
 {
    let tmp = tempfile::Builder::new()
        .prefix("canopy-incubator-share-")
        .tempdir()
        .unwrap();
    let root = format!("{}/root", tmp.path().display());
    std::fs::create_dir_all(format!("{root}/_devhub")).unwrap();
    std::fs::write(format!("{root}/_devhub/manifest.json"), "{}").unwrap();
    std::fs::write(format!("{root}/.env"), "GH_TOKEN=secret").unwrap();
    let w = world_with(|d, _| {
        d.root = root.clone();
        d.share = Arc::new(RealShare);
        d.rescan = Arc::new(|| after(Ok(())));
        let at = root.clone();
        d.repo = Arc::new(move |id| {
            let repo = Repo {
                name: id.clone(),
                path: format!("{at}/{id}"),
                group: String::new(),
                source: "root".into(),
                id,
                ..Repo::default()
            };
            Box::pin(std::future::ready(Some(repo)))
        });
    });
    let s = w.inc.create(text_intake("coin counter")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    let shared = format!("{root}/_incubator/.shared");
    let inputs = format!("{shared}/inputs/{id}");
    assert!(w.flows.started.get()[0].note.contains(&inputs));
    assert!(std::path::Path::new(&inputs).exists());
    w.inc.stop(&id).await.unwrap();
    w.inc.dismiss(&id).await.unwrap();
    assert!(!std::path::Path::new(&inputs).exists());
}
