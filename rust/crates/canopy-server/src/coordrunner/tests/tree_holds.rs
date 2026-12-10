//! Tree reads and mutations while a card's run or a gated workflow owns the checkout.
use super::loadouts::{driver, start_card};
use super::*;
use crate::keeper::testkit::until;
use std::path::Path;

pub(super) async fn tree(s: &Up, branch: &str) -> Option<Value> {
    let (status, body) = get(s.port, "/api/trees", Some(&s.page)).await;
    if status != 200 {
        return None;
    }
    json_of(&body)["repos"]
        .as_array()?
        .iter()
        .find(|r| r["repoId"] == "app")?
        .get("trees")?
        .as_array()?
        .iter()
        .find(|t| t["branch"] == branch)
        .cloned()
}

pub(super) async fn page(s: &Up, path: &str, input: Value) -> (u16, Value) {
    let (status, text) = post(s.port, path, input, Some(&s.page)).await;
    (status, json_of(&text))
}

async fn check_wait(s: &Up, branch: &str, dir: &str, words: &str) {
    let app = join(&s.state.root, "app");
    let head = canopy_core::worktree::rev_of(dir, "HEAD").await.unwrap();
    let committed = canopy_core::exec::git(
        &app,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "base moved",
        ],
    )
    .await;
    assert_eq!(committed.code, 0, "{}", committed.stderr);
    until("tree to report the work it is waiting for", async || {
        tree(s, branch).await.is_some_and(|t| t["waiting"] == words)
    })
    .await;
    assert_eq!(
        canopy_core::worktree::rev_of(dir, "HEAD").await.as_ref(),
        Some(&head)
    );
}

#[tokio::test]
async fn a_card_in_a_tree_keeps_its_head_while_the_base_moves() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let (coord, task) = start_card(&s, json!({"tree":"feat/held"})).await;
    let id = coord["id"].as_str().unwrap();
    let child = || {
        serde_json::to_value(s.state.runs.runner.get(id).unwrap()).unwrap()["tasks"][0]["run"]
            .as_str()
            .map(String::from)
    };
    assert_eq!(task["state"], "queued", "{task}");
    until("tree child to run", async || child().is_some()).await;
    let ctx = driver(&s, &child().unwrap()).await.ctx();
    let run = ctx.run();
    check_wait(
        &s,
        "feat/held",
        &ctx.cwd,
        &format!("run {} ({})", run.id, run.verb),
    )
    .await;
}

#[tokio::test]
async fn a_gated_flow_keeps_its_tree_through_merge_remove_and_clean() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let workflows = Path::new(&s.state.config_dir).join("workflows");
    std::fs::create_dir_all(&workflows).unwrap();
    std::fs::write(
        workflows.join("held.md"),
        "---\nblurb: held work\n---\n\n## Work\nmode: manual\n\nDo the work.\n",
    )
    .unwrap();
    let branch = "feat/flow";
    let (status, row) = page(&s, "/api/trees/add", json!({"repo":"app","branch":branch})).await;
    assert_eq!(status, 201, "{row}");
    let dir = row["tree"]["dir"].as_str().unwrap();
    until("tree ready", async || {
        tree(&s, branch)
            .await
            .is_some_and(|t| t["state"] == "ready")
    })
    .await;
    assert_eq!(page(&s, "/api/rescan", json!({})).await.0, 200);
    let repo = s
        .state
        .result
        .read()
        .await
        .repos
        .iter()
        .find(|r| r.path == dir)
        .unwrap()
        .id
        .clone();
    let (status, flow) = page(
        &s,
        &format!("/api/repos/flow?id={repo}"),
        json!({"workflow":"held"}),
    )
    .await;
    assert_eq!(
        (status, flow["status"].as_str()),
        (201, Some("gated")),
        "{flow}"
    );
    let work = format!(
        "workflow {} ({})",
        flow["id"].as_str().unwrap(),
        flow["verb"].as_str().unwrap()
    );
    let body = json!({"repo":"app","tree":branch});
    for route in ["/api/trees/merge", "/api/trees/remove"] {
        assert_eq!(
            page(&s, route, body.clone()).await,
            (
                409,
                json!({"error":format!("{work} is at work in tree {branch}; stop it first")})
            )
        );
    }
    assert_eq!(
        page(&s, "/api/trees/clean", json!({"repo":"app"})).await,
        (200, json!({"removed":[]}))
    );
    check_wait(&s, branch, dir, &work).await;
    assert_eq!(
        page(&s, "/api/flows/stop", json!({"id":flow["id"]}))
            .await
            .0,
        200
    );
    assert_eq!(
        page(
            &s,
            "/api/trees/remove",
            json!({"repo":"app","tree":branch,"force":true})
        )
        .await
        .0,
        200
    );
    assert!(!Path::new(dir).exists());
}

async fn running_in_tree(s: &Up, id: &str, card: &str) -> Arc<RunCtx> {
    let row = super::tree_project::task_when(s, id, card, "tree card to start", |t| {
        t["state"] == "running" && t["run"].is_string()
    })
    .await;
    driver(s, row["run"].as_str().unwrap()).await.ctx()
}

#[tokio::test]
async fn two_cards_share_a_tree_one_writer_at_a_time() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let (coord, token) = s.coordinate("two cards").await;
    let id = coord["id"].as_str().unwrap();
    let cards: Vec<_> = ["first", "second"].into_iter().map(|title|
        json!({"title":title,"repo":"app","note":title,"action":"ask","tree":"feat/two"})
    ).collect();
    let (status, body) = post(
        s.port,
        "/api/coordinator/plan",
        json!({"tasks":cards}),
        Some(&token),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        page(&s, "/api/coordinator/start", json!({"run":id}))
            .await
            .0,
        200
    );
    let first = running_in_tree(&s, id, "t1").await;
    super::tree_project::task_when(&s, id, "t2", "second card to wait", |t| {
        t["state"] == "queued" && t["outcome"] == "waiting for tree feat/two to be free"
    })
    .await;
    super::loadouts::finish(&first, "Done.");
    let second = running_in_tree(&s, id, "t2").await;
    assert_ne!(first.run().id, second.run().id);
    assert_eq!(first.cwd, second.cwd);
    let row = super::tree_project::task(&s, id, "t1").unwrap();
    assert_eq!(row["state"], "done");
    assert_eq!(row["outcome"], "done in tree feat/two");
    assert_eq!(row["run"], first.run().id);
}

#[tokio::test]
async fn a_tree_card_waits_for_the_users_run_and_ignores_the_next_one() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let (status, new) = page(
        &s,
        "/api/trees/add",
        json!({"repo":"app","branch":"feat/mine"}),
    )
    .await;
    assert_eq!(status, 201, "{new}");
    let dir = new["tree"]["dir"].as_str().unwrap();
    until("tree is ready", async || {
        tree(&s, "feat/mine")
            .await
            .is_some_and(|t| t["state"] == "ready")
    })
    .await;
    assert_eq!(page(&s, "/api/rescan", json!({})).await.0, 200);
    let repo = s
        .state
        .result
        .read()
        .await
        .repos
        .iter()
        .find(|r| r.path == dir)
        .unwrap()
        .id
        .clone();
    let path = format!("/api/repos/run?id={repo}");
    let (status, mine) = page(&s, &path, json!({"action":"ask","note":"mine"})).await;
    assert_eq!(status, 201, "{mine}");
    assert!(mine["parent"].is_null());
    let (coord, queued) = start_card(&s, json!({"tree":"feat/mine"})).await;
    let id = coord["id"].as_str().unwrap();
    assert_eq!(queued["state"], "queued");
    assert_eq!(queued["outcome"], "waiting for tree feat/mine to be free");
    s.stop_run(&mine).await;
    let ctx = running_in_tree(&s, id, "t1").await;
    assert_eq!(ctx.cwd, dir);
    assert_eq!(ctx.run().repo_id, repo);
    super::loadouts::finish(&ctx, "Done.");
    let done =
        super::tree_project::task_when(&s, id, "t1", "card to finish", |t| t["state"] == "done")
            .await;
    assert_eq!(done["run"], ctx.run().id);
    assert_eq!(done["outcome"], "done in tree feat/mine");
    let (status, later) = page(&s, &path, json!({"action":"ask","note":"mine again"})).await;
    assert_eq!(status, 201, "{later}");
    assert_eq!(super::tree_project::task(&s, id, "t1").unwrap(), done);
    let later_id = later["id"].as_str().unwrap();
    let later_ctx = driver(&s, later_id).await.ctx();
    super::loadouts::finish(&later_ctx, "Done.");
    until("user run to finish", async || {
        s.state.runs.runner.get(later_id).unwrap().status == canopy_core::runtypes::RunStatus::Done
    })
    .await;
    assert_eq!(super::tree_project::task(&s, id, "t1").unwrap(), done);
}

#[tokio::test]
async fn an_already_checked_out_branch_fails_without_a_kept_tree() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let (_, card) = start_card(&s, json!({"tree":"main"})).await;
    assert_eq!(card["state"], "failed", "{card}");
    let reason = card["outcome"].as_str().unwrap();
    assert!(
        reason.contains("main") && reason.contains("already"),
        "{reason}"
    );
    assert!(tree(&s, "main").await.is_none());
}

#[tokio::test]
async fn a_failed_setup_names_the_tree_and_starts_no_child() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let app = Path::new(&s.state.root).join("app");
    std::fs::create_dir_all(app.join(".canopy")).unwrap();
    std::fs::write(
        app.join(".canopy/gates.json"),
        r#"{"gates":[],"setup":"echo broken; exit 3"}"#,
    )
    .unwrap();
    super::loadouts::commit(app.to_str().unwrap(), "broken setup").await;
    let (coord, _) = start_card(&s, json!({"tree":"feat/bad"})).await;
    let row = super::tree_project::task_when(
        &s,
        coord["id"].as_str().unwrap(),
        "t1",
        "setup failure",
        |t| t["state"] == "failed",
    )
    .await;
    assert!(
        row["outcome"]
            .as_str()
            .unwrap()
            .starts_with("tree feat/bad failed: setup exited 3"),
        "{row}"
    );
    assert!(row["run"].is_null());
}
