//! Coordinator cards that use the kept-tree and incubator sides of the server.
//! The driver is the in-process recorder from the parent test module; no real
//! harness or live configuration is needed.

use super::*;
use crate::incubator::Keeping;
use crate::keeper::testkit::{Form as Upload, until};
use serde_json::Value;
use std::path::Path;

pub(super) fn task(s: &Up, coord: &str, id: &str) -> Option<Value> {
    s.state
        .runs
        .runner
        .get(coord)
        .and_then(|run| run.tasks)
        .and_then(|tasks| tasks.into_iter().find(|t| t["id"] == id))
}

pub(super) async fn task_when(
    s: &Up,
    coord: &str,
    id: &str,
    what: &str,
    ok: impl Fn(&Value) -> bool,
) -> Value {
    let mut found = None;
    until(what, async || {
        found = task(s, coord, id).filter(&ok);
        found.is_some()
    })
    .await;
    found.expect("task was present after until")
}

async fn recorder(s: &Up, id: &str) -> Arc<Recorder> {
    let mut found = None;
    until("run to reach the test driver", async || {
        found = s
            .made
            .lock()
            .unwrap()
            .iter()
            .find(|d| {
                d.ctx.lock().unwrap().as_ref().is_some_and(|c| {
                    c.env
                        .iter()
                        .any(|(key, value)| key == "CANOPY_RUN" && value == id)
                })
            })
            .cloned();
        found.is_some()
    })
    .await;
    found.expect("recorder was present after until")
}

async fn top_start(s: &Up, form: Upload) -> (Value, Arc<Recorder>) {
    let (kind, body) = form.finish();
    let (status, response) = call(
        s.port,
        "POST",
        "/api/coordinator/new",
        Some(&s.page),
        None,
        Some((&kind, std::str::from_utf8(&body).unwrap())),
    )
    .await;
    assert_eq!(status, 201, "{response}");
    let run = json_of(&response);
    let driver = recorder(s, run["id"].as_str().unwrap()).await;
    (run, driver)
}

async fn start_card(s: &Up, card: Value) -> (String, Vec<Value>) {
    let (coord, token) = s.coordinate("cards").await;
    let plan = post(
        s.port,
        "/api/coordinator/plan",
        json!({ "tasks": [card] }),
        Some(&token),
    )
    .await;
    assert_eq!(plan.0, 200, "{}", plan.1);
    let started = post(
        s.port,
        "/api/coordinator/start",
        json!({ "run": coord["id"] }),
        Some(&s.page),
    )
    .await;
    assert_eq!(started.0, 200, "{}", started.1);
    let tasks = json_of(&started.1)["tasks"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    (coord["id"].as_str().unwrap_or_default().into(), tasks)
}

fn project_card(files: &[&str]) -> Value {
    json!({
        "repo": "~goal",
        "action": "project",
        "title": "Shop",
        "note": "a tiny shop",
        "files": files,
    })
}

async fn up_projects() -> Up {
    let settings = crate::keeper::testkit::env(&[
        ("CANOPY_INCUBATOR_AUTOSTART", "0"),
        ("CANOPY_INCUBATOR_UNISOLATED", "1"),
    ]);
    let s = up(Some(FENCED), "enforce", ANY).await;
    drop(settings);
    s
}

async fn up_stages_off() -> Up {
    let settings = crate::keeper::testkit::env(&[("CANOPY_INCUBATOR_AUTOSTART", "1")]);
    let s = up(Some(FENCED), "enforce", ANY).await;
    drop(settings);
    s
}

#[tokio::test]
async fn a_project_card_intakes_goal_files_and_stopping_it_settles_the_card() {
    let s = up_projects().await;
    let (coord, driver) = top_start(
        &s,
        Upload::new().text("goal", "a shop").file(
            "files[]",
            "idea.md",
            "text/markdown",
            b"# a tiny shop\nsells socks\n",
        ),
    )
    .await;
    let token = driver.pass("CANOPY_TOKEN");

    let plan = post(
        s.port,
        "/api/coordinator/plan",
        json!({ "tasks": [project_card(&["idea.md"])] }),
        Some(&token),
    )
    .await;
    assert_eq!(plan.0, 200, "{}", plan.1);
    let started = post(
        s.port,
        "/api/coordinator/start",
        json!({ "run": coord["id"] }),
        Some(&s.page),
    )
    .await;
    assert_eq!(started.0, 200, "{}", started.1);
    let running = task_when(
        &s,
        coord["id"].as_str().unwrap(),
        "t1",
        "project card to start",
        |t| t["state"] == "running" && t["sprout"].is_string(),
    )
    .await;
    let sprout = running["sprout"].as_str().unwrap().to_string();
    let record = s.state.inc_keeper.inc.get(&sprout).expect("sprout record");
    assert_eq!(record["status"], "queued");
    assert!(
        record["inputs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| { i["label"] == "idea.md" && i["via"] == "coordinator" })
    );

    let stopped = post(
        s.port,
        &format!("/api/incubator/stop?id={sprout}"),
        json!({}),
        Some(&s.page),
    )
    .await;
    assert_eq!(stopped.0, 200, "{}", stopped.1);
    let failed = task_when(
        &s,
        coord["id"].as_str().unwrap(),
        "t1",
        "project card to fail",
        |t| t["state"] == "failed",
    )
    .await;
    assert_eq!(failed["outcome"], "the project was stopped");

    let deleted = call(
        s.port,
        "DELETE",
        &format!("/api/incubator?id={sprout}"),
        Some(&s.page),
        None,
        None,
    )
    .await;
    assert_eq!(deleted.0, 200, "{}", deleted.1);
    assert!(s.state.inc_keeper.inc.get(&sprout).is_none());
}

#[tokio::test]
async fn a_project_card_rejects_bad_or_missing_goal_files_before_making_a_sprout() {
    let s = up_projects().await;
    let (coord, driver) = top_start(
        &s,
        Upload::new()
            .text("goal", "a shop")
            .file("files[]", "data.json", "application/json", b"{}")
            .file("files[]", "idea.md", "text/markdown", b"idea"),
    )
    .await;
    let token = driver.pass("CANOPY_TOKEN");
    let files = Path::new(&s.seeds)
        .join("goal-files")
        .join(coord["id"].as_str().unwrap());
    let bad = post(
        s.port,
        "/api/coordinator/plan",
        json!({ "tasks": [project_card(&["data.json"])] }),
        Some(&token),
    )
    .await;
    assert_eq!(bad.0, 400, "{}", bad.1);
    assert!(error_of(&bad.1).contains("data.json is none of them"));

    std::fs::write(files.join("idea.md"), "idea").unwrap();
    let plan = post(
        s.port,
        "/api/coordinator/plan",
        json!({ "tasks": [project_card(&["idea.md"])] }),
        Some(&token),
    )
    .await;
    assert_eq!(plan.0, 200, "{}", plan.1);
    std::fs::remove_file(files.join("idea.md")).unwrap();
    let before = s.state.inc_keeper.inc.list().len();
    let started = post(
        s.port,
        "/api/coordinator/start",
        json!({ "run": coord["id"] }),
        Some(&s.page),
    )
    .await;
    assert_eq!(started.0, 200, "{}", started.1);
    let failed = task_when(
        &s,
        coord["id"].as_str().unwrap(),
        "t1",
        "missing project file to fail",
        |t| t["state"] == "failed",
    )
    .await;
    assert_eq!(
        failed["outcome"],
        "idea.md is no longer in the goal's files folder"
    );
    assert_eq!(s.state.inc_keeper.inc.list().len(), before);
}

#[tokio::test]
async fn a_project_card_is_refused_when_this_server_is_not_the_incubator_owner() {
    let s = up_projects().await;
    *s.state.incubator.write().await = Keeping::ReadOnly { holder: 42 };
    let (_coord, driver) = top_start(&s, Upload::new().text("goal", "a shop")).await;
    let token = driver.pass("CANOPY_TOKEN");
    let plan = post(
        s.port,
        "/api/coordinator/plan",
        json!({ "tasks": [project_card(&[])] }),
        Some(&token),
    )
    .await;
    assert_eq!(plan.0, 400, "{}", plan.1);
    assert!(error_of(&plan.1).contains("canopy pid 42 keeps it"));
}

#[tokio::test]
async fn a_project_card_planned_while_owned_fails_at_start_if_ownership_is_lost() {
    let s = up_projects().await;
    let (coord, driver) = top_start(&s, Upload::new().text("goal", "a shop")).await;
    let token = driver.pass("CANOPY_TOKEN");
    let planned = post(
        s.port,
        "/api/coordinator/plan",
        json!({ "tasks": [project_card(&[])] }),
        Some(&token),
    )
    .await;
    assert_eq!(planned.0, 200, "{}", planned.1);
    let before = s.state.inc_keeper.inc.list().len();
    *s.state.incubator.write().await = Keeping::ReadOnly { holder: 42 };
    let started = post(
        s.port,
        "/api/coordinator/start",
        json!({ "run": coord["id"] }),
        Some(&s.page),
    )
    .await;
    assert_eq!(started.0, 200, "{}", started.1);
    let failed = task_when(
        &s,
        coord["id"].as_str().unwrap(),
        "t1",
        "project card to fail after ownership loss",
        |t| t["state"] == "failed",
    )
    .await;
    assert!(
        failed["outcome"]
            .as_str()
            .unwrap_or_default()
            .contains("canopy pid 42 keeps it")
    );
    assert_eq!(s.state.inc_keeper.inc.list().len(), before);
}

#[tokio::test]
async fn a_project_card_is_refused_on_a_backend_with_stages_off_and_a_live_queue() {
    let s = up_stages_off().await;
    let (_coord, driver) = top_start(&s, Upload::new().text("goal", "a shop")).await;
    let plan = post(
        s.port,
        "/api/coordinator/plan",
        json!({ "tasks": [project_card(&[])] }),
        Some(&driver.pass("CANOPY_TOKEN")),
    )
    .await;
    assert_eq!(plan.0, 400, "{}", plan.1);
    assert_eq!(
        error_of(&plan.1),
        format!("tasks[0]: {}", crate::incubator::NO_STAGES)
    );
}

#[tokio::test]
async fn a_stopped_coordinator_keeps_its_project_card_and_sprout_in_run_json() {
    let s = up_projects().await;
    let (coord, driver) = top_start(
        &s,
        Upload::new()
            .text("goal", "a shop")
            .file("files[]", "idea.md", "text/markdown", b"# shop"),
    )
    .await;
    let token = driver.pass("CANOPY_TOKEN");
    let plan = post(
        s.port,
        "/api/coordinator/plan",
        json!({ "tasks": [project_card(&["idea.md"])] }),
        Some(&token),
    )
    .await;
    assert_eq!(plan.0, 200, "{}", plan.1);
    let started = post(
        s.port,
        "/api/coordinator/start",
        json!({ "run": coord["id"] }),
        Some(&s.page),
    )
    .await;
    assert_eq!(started.0, 200, "{}", started.1);
    let running = task_when(
        &s,
        coord["id"].as_str().unwrap(),
        "t1",
        "project card to hold its sprout",
        |t| t["state"] == "running" && t["sprout"].is_string(),
    )
    .await;
    let sprout = running["sprout"].as_str().unwrap().to_string();
    s.stop_run(&coord).await;
    let run_file = Path::new(&s.state.runs.dir)
        .join(coord["id"].as_str().unwrap())
        .join("run.json");
    let mut kept = None;
    until("kept coordinator run.json", async || {
        kept = std::fs::read_to_string(&run_file)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok());
        kept.is_some()
    })
    .await;
    let kept = kept.expect("run.json was present after until");
    assert_eq!(kept["tasks"][0]["state"], "running");
    assert_eq!(kept["tasks"][0]["sprout"], sprout);
}

#[tokio::test]
async fn a_tree_card_prepares_a_tree_runs_in_it_and_follows_its_claude_session() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let card = json!({
        "title": "tree work",
        "repo": "app",
        "note": "do the thing",
        "action": "ask",
        "tree": "feat/card",
    });
    let (coord, tasks) = start_card(&s, card).await;
    assert_eq!(tasks[0]["state"], "queued");
    assert_eq!(tasks[0]["outcome"], "making tree feat/card");
    let running = task_when(&s, &coord, "t1", "tree card to run", |t| {
        t["state"] == "running" && t["run"].is_string()
    })
    .await;
    let run_id = running["run"].as_str().unwrap().to_string();
    let driver = recorder(&s, &run_id).await;
    let ctx = driver.ctx();
    assert!(ctx.cwd.contains("trees"));
    let tree = json_of(&get(s.port, "/api/trees", Some(&s.page)).await.1);
    let kept = tree["repos"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|r| r["trees"].as_array().into_iter().flatten())
        .find(|t| t["branch"] == "feat/card")
        .cloned()
        .expect("kept tree");
    assert_eq!(kept["state"], "ready");
    assert_eq!(ctx.cwd, kept["dir"].as_str().unwrap());
    assert_eq!(
        s.state.runs.runner.get(&run_id).unwrap().parent.as_deref(),
        Some(coord.as_str())
    );

    ctx.session("5b0c2f4e-8d1a-4c3b-9e7f-0a1b2c3d4e5f");
    super::loadouts::finish(&ctx, "Done.");
    let _ = task_when(&s, &coord, "t1", "tree card to settle", |t| {
        t["state"] == "done"
    })
    .await;
    let follow = post(
        s.port,
        "/api/coordinator/followup",
        json!({ "run": coord, "id": "t1", "note": "also y" }),
        Some(&s.page),
    )
    .await;
    assert_eq!(follow.0, 200, "{}", follow.1);
    let again = task_when(&s, &coord, "t1", "tree follow-up to run", |t| {
        t["state"] == "running" && t["run"].as_str() != Some(&run_id)
    })
    .await;
    let again_id = again["run"].as_str().unwrap().to_string();
    let again_driver = recorder(&s, &again_id).await;
    let again_ctx = again_driver.ctx();
    assert_eq!(
        again_ctx.spec.resume.as_deref(),
        Some("5b0c2f4e-8d1a-4c3b-9e7f-0a1b2c3d4e5f")
    );
    assert_eq!(again_ctx.cwd, ctx.cwd);
    assert!(
        again_driver
            .message
            .lock()
            .unwrap()
            .contains("Note from the user:\nalso y")
    );
    super::loadouts::finish(&again_ctx, "Done.");
    let _ = task_when(&s, &coord, "t1", "tree follow-up to settle", |t| {
        t["state"] == "done" && t["run"].as_str() == Some(&again_id)
    })
    .await;
    let mut last = again_id;
    for note in ["", "  \n "] {
        let follow = post(
            s.port,
            "/api/coordinator/followup",
            json!({ "run": coord, "id": "t1", "note": note }),
            Some(&s.page),
        )
        .await;
        assert_eq!(follow.0, 200, "{}", follow.1);
        let next = task_when(&s, &coord, "t1", "blank tree follow-up to run", |t| {
            t["state"] == "running" && t["run"].as_str() != Some(&last)
        })
        .await;
        let next_id = next["run"].as_str().unwrap().to_string();
        let next_driver = recorder(&s, &next_id).await;
        let next_ctx = next_driver.ctx();
        assert_eq!(
            s.state.runs.runner.get(&next_id).unwrap().note,
            "do the thing\n\nCarry on with the task from where you stopped."
        );
        assert!(next_ctx.spec.resume.is_none());
        super::loadouts::finish(&next_ctx, "Done.");
        let _ = task_when(&s, &coord, "t1", "blank tree follow-up to settle", |t| {
            t["state"].as_str() == Some("done") && t["run"].as_str() == Some(&next_id)
        })
        .await;
        last = next_id;
    }
    let removed = post(
        s.port,
        "/api/trees/remove",
        json!({ "repo": "app", "tree": "feat/card", "force": true }),
        Some(&s.page),
    )
    .await;
    assert_eq!(removed.0, 200, "{}", removed.1);
    let gone = post(
        s.port,
        "/api/coordinator/followup",
        json!({ "run": coord, "id": "t1", "note": "more" }),
        Some(&s.page),
    )
    .await;
    assert_eq!(gone.0, 409, "{}", gone.1);
    assert_eq!(error_of(&gone.1), "tree feat/card is no longer kept in app");
}

#[tokio::test]
async fn a_propose_tree_card_uses_plan_for_its_first_run_and_ask_for_followups() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let card = json!({
        "title": "tree plan",
        "repo": "app",
        "note": "plan the thing",
        "action": "propose",
        "tree": "feat/plan",
    });
    let (coord, tasks) = start_card(&s, card).await;
    assert_eq!(tasks[0]["state"], "queued");
    let running = task_when(&s, &coord, "t1", "propose tree card to run", |t| {
        t["state"] == "running" && t["run"].is_string()
    })
    .await;
    let first_id = running["run"].as_str().unwrap().to_string();
    let first = s.state.runs.runner.get(&first_id).unwrap();
    assert_eq!(first.action, "propose");
    let first_driver = recorder(&s, &first_id).await;
    let first_ctx = first_driver.ctx();
    assert_eq!(first_ctx.spec.permission_mode.as_deref(), Some("plan"));
    super::loadouts::finish(&first_ctx, "Done.");
    let _ = task_when(&s, &coord, "t1", "propose card to settle", |t| {
        t["state"] == "done"
    })
    .await;
    let follow = post(
        s.port,
        "/api/coordinator/followup",
        json!({ "run": coord, "id": "t1", "note": "build it" }),
        Some(&s.page),
    )
    .await;
    assert_eq!(follow.0, 200, "{}", follow.1);
    let next = task_when(&s, &coord, "t1", "propose follow-up to run", |t| {
        t["state"] == "running" && t["run"].as_str() != Some(&first_id)
    })
    .await;
    let next_id = next["run"].as_str().unwrap().to_string();
    let next_run = s.state.runs.runner.get(&next_id).unwrap();
    assert_eq!(next_run.action, "ask");
    assert_eq!(next_run.note, "plan the thing\n\nbuild it");
    let next_driver = recorder(&s, &next_id).await;
    assert!(next_driver.ctx().spec.permission_mode.is_none());
    assert_eq!(next_driver.ctx().cwd, first_ctx.cwd);
    super::loadouts::finish(&next_driver.ctx(), "Done.");
    let settled = task_when(&s, &coord, "t1", "follow-up to finish", |t| {
        t["state"] == "done" && t["run"] == next_id
    })
    .await;
    assert_eq!(settled["outcome"], "done in tree feat/plan");
}
