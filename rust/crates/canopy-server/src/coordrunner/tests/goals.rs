//! Goals from the top, exercised through the same form and card routes as the page.
use super::loadouts::driver;
use super::*;
use crate::keeper::testkit::{Form as Upload, until};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn form(goal: &str) -> Upload {
    Upload::new().text("goal", goal)
}

fn picture() -> Upload {
    form("favicon").file("files[]", "shot.png", "image/png", b"png")
}

async fn submit(port: u16, token: &str, form: Upload) -> (u16, String) {
    let (kind, body) = form.finish();
    call(
        port,
        "POST",
        "/api/coordinator/new",
        Some(token),
        None,
        Some((&kind, std::str::from_utf8(&body).unwrap())),
    )
    .await
}

async fn start(s: &Up, form: Upload) -> (Value, Arc<Recorder>) {
    let (code, body) = submit(s.port, &s.page, form).await;
    assert_eq!(code, 201, "{body}");
    let run = json_of(&body);
    let driver = driver(s, run["id"].as_str().unwrap()).await;
    (run, driver)
}

fn files(s: &Up, goal: &Value) -> PathBuf {
    Path::new(&s.seeds)
        .join("goal-files")
        .join(goal["id"].as_str().unwrap())
}

fn folders(s: &Up) -> Vec<PathBuf> {
    let children = |dir: &Path| {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .map(|e| e.unwrap().path())
            .collect::<Vec<_>>()
    };
    let mut dirs = children(Path::new(&s.seeds));
    let base = Path::new(&s.seeds).join("goal-files");
    dirs.retain(|dir| *dir != base);
    dirs.extend(children(&base));
    dirs.sort();
    dirs
}

fn task() -> Value {
    json!({"title":"favicon","repo":"app","note":"use the logo","action":"ask","files":["shot.png"]})
}

async fn planned(s: &Up, d: &Recorder, tasks: Value) -> Value {
    let (code, body) = post(
        s.port,
        "/api/coordinator/plan",
        json!({"tasks":tasks}),
        Some(&d.pass("CANOPY_TOKEN")),
    )
    .await;
    assert_eq!(code, 200, "{body}");
    json_of(&body)
}

async fn begin(s: &Up, goal: &Value) -> Value {
    let (code, body) = post(
        s.port,
        "/api/coordinator/start",
        json!({"run":goal["id"],"ids":["t1"]}),
        Some(&s.page),
    )
    .await;
    assert_eq!(code, 200, "{body}");
    json_of(&body)["tasks"][0].clone()
}

#[tokio::test]
async fn top_goal_keeps_its_files_and_starts_with_the_selected_repos_model_and_effort() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let repo = Path::new(&s.state.root).join("other");
    std::fs::create_dir(&repo).unwrap();
    assert_eq!(
        canopy_core::exec::git(repo.to_str().unwrap(), &["init", "-q"])
            .await
            .code,
        0
    );
    s.state.rescan().await.unwrap();
    let (g, d) = start(
        &s,
        picture()
            .text("repos[]", "app")
            .text("repos[]", "other")
            .file("files[]", "../notes.md", "text/plain", b"# notes")
            .text("model", "sonnet")
            .text("effort", "high"),
    )
    .await;
    assert_eq!(g["repoId"], "~goal");
    assert_eq!(g["action"], "coordinate");
    let dir = files(&s, &g);
    let path = dir.to_str().unwrap();
    assert_eq!(std::fs::read(dir.join("notes.md")).unwrap(), b"# notes");
    for (p, mode) in [(&dir, 0o700), (&dir.join("shot.png"), 0o600)] {
        assert_eq!(
            std::fs::metadata(p).unwrap().permissions().mode() & 0o777,
            mode
        );
    }
    let line = goal_top_line(&["app", "other"], Some(path), &["shot.png", "notes.md"]);
    assert!(
        d.message
            .lock()
            .unwrap()
            .contains(&format!("{line}\n\nFirst message from the user:\nfavicon"))
    );
    assert!(!d.message.lock().unwrap().contains(&goal_repo_line("~goal")));
    let ctx = d.ctx();
    assert_eq!(
        (
            ctx.agent["model"].as_str(),
            ctx.agent["effort"].as_str(),
            ctx.agent["yolo"].as_bool()
        ),
        (Some("sonnet"), Some("high"), Some(true))
    );
    assert_eq!(ctx.spec.add_dirs.as_ref().unwrap(), &[path]);
    assert_eq!(
        ctx.cwd,
        format!("{}/{}", s.seeds, g["id"].as_str().unwrap())
    );
    s.stop_run(&g).await;
    until("coordinator folder removed", async || {
        !Path::new(&ctx.cwd).exists()
    })
    .await;
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), 2);
}

#[tokio::test]
async fn two_top_goals_can_run_at_once_without_files_or_added_folders() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let first = start(&s, form("one")).await;
    let second = start(&s, form("two")).await;
    assert_ne!(first.0["id"], second.0["id"]);
    for (g, d) in [first, second] {
        assert_eq!(g["repoId"], "~goal");
        assert!(
            s.state
                .runs
                .runner
                .list()
                .iter()
                .any(|r| r.id == g["id"] && r.status.active())
        );
        assert!(!files(&s, &g).exists());
        assert!(d.ctx().spec.add_dirs.is_none());
        assert!(d.message.lock().unwrap().contains(&goal_top_line(
            &[] as &[&str],
            None,
            &[] as &[&str]
        )));
    }
}

#[tokio::test]
async fn invalid_goal_forms_leave_no_folders() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let eleven = (0..11).fold(form("x"), |f, i| {
        f.file("files[]", &format!("f{i}.md"), "text/plain", b"x")
    });
    let many = (0..21).fold(form("x"), |f, _| f.text("repos[]", "app"));
    for (f, reason) in [
        (form("x").text("repos[]", "x"), "no repo x on this backend"),
        (eleven, "at most 10 files"),
        (form(" "), "write the goal first"),
        (
            Upload::new().file("files[]", "shot.png", "image/png", b"x"),
            "write the goal first",
        ),
        (
            form("x").text("effort", "wild"),
            "claude does not take effort wild",
        ),
        (
            form("x").text("model", "gpt-9"),
            "claude does not take model gpt-9",
        ),
        (
            form(&"x".repeat(20001)),
            "the goal is over 20000 characters",
        ),
        (many, "at most 20 repos"),
    ] {
        let (code, body) = submit(s.port, &s.page, f).await;
        assert_eq!((code, error_of(&body)), (400, reason.to_string()));
        assert!(folders(&s).is_empty());
    }
    assert_eq!(
        post(
            s.port,
            "/api/coordinator/new",
            json!({"goal":"x"}),
            Some(&s.page)
        )
        .await
        .0,
        415
    );
    assert!(folders(&s).is_empty());
}

#[tokio::test]
async fn chunked_goal_stops_reading_at_the_upload_limit() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let chunk = axum::body::Bytes::from(vec![0; 1024 * 1024]);
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = count.clone();
    let stream = futures_util::stream::iter((0..64).map(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok::<_, std::io::Error>(chunk.clone())
    }));
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        "content-type",
        "multipart/form-data; boundary=b".parse().unwrap(),
    );
    let error = new_goal(
        &s.state,
        "test".into(),
        &headers,
        axum::body::Body::from_stream(stream),
    )
    .await
    .unwrap_err();
    assert_eq!(
        (error.status, error.error.as_str()),
        (413, "a goal's files come to over 25 MB")
    );
    assert!(count.load(Ordering::SeqCst) < 40);
    assert!(folders(&s).is_empty());
}

#[tokio::test]
async fn a_failed_start_removes_the_seed_and_goal_files() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    s.runner_is(Fake {
        answers: true,
        fenced: false,
    })
    .await;
    let (code, body) = submit(s.port, &s.page, picture()).await;
    assert_eq!(code, 503);
    assert!(error_of(&body).contains("the fence is unchecked"));
    assert!(folders(&s).is_empty());
}

#[tokio::test]
async fn a_coordinator_cannot_start_a_goal_on_either_listener() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let (_, d) = start(&s, form("one")).await;
    let before = folders(&s);
    for port in [s.port, s.lane()] {
        assert_eq!(
            submit(port, &d.pass("CANOPY_TOKEN"), picture()).await.0,
            403
        );
    }
    assert_eq!(folders(&s), before);
}

#[tokio::test]
async fn a_card_only_reads_the_goal_files_named_in_its_plan_or_edit() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let (g, d) = start(&s, picture()).await;
    let mut bad = task();
    bad["files"] = json!(["nope.png"]);
    let (_, body) = post(
        s.port,
        "/api/coordinator/plan",
        json!({"tasks":[bad]}),
        Some(&d.pass("CANOPY_TOKEN")),
    )
    .await;
    assert_eq!(
        error_of(&body),
        "tasks[0].files: the goal has no file nope.png"
    );
    let mut later = task();
    later.as_object_mut().unwrap().remove("files");
    let plan = planned(&s, &d, json!([task(), later])).await;
    assert_eq!(plan["added"][0]["files"], json!(["shot.png"]));
    assert!(plan["added"][1].get("files").is_none());
    let (code, body) = post(
        s.port,
        "/api/coordinator/tasks",
        json!({"run":g["id"],"id":"t2","files":["shot.png"]}),
        Some(&s.page),
    )
    .await;
    assert_eq!(code, 200);
    assert_eq!(json_of(&body)["task"]["files"], json!(["shot.png"]));
    let t = begin(&s, &g).await;
    assert_eq!(t["state"], "running", "{t}");
    let child = driver(&s, t["run"].as_str().unwrap()).await.ctx();
    let path = files(&s, &g).display().to_string();
    assert_eq!(child.run().parent.as_deref(), g["id"].as_str());
    assert!(child.run().note.ends_with(&format!(
        "use the logo\n\n{}",
        card_files_line(&path, &["shot.png"])
    )));
    assert_eq!(child.spec.add_dirs.as_ref().unwrap(), &[path]);
}

async fn files_card(s: &Up) -> (Value, PathBuf, Arc<RunCtx>) {
    let (goal, d) = start(s, picture()).await;
    planned(s, &d, json!([task()])).await;
    let card = begin(s, &goal).await;
    let ctx = driver(s, card["run"].as_str().unwrap()).await.ctx();
    let dir = files(s, &goal);
    assert_eq!(
        ctx.spec.add_dirs.as_ref().unwrap(),
        &[dir.to_str().unwrap()]
    );
    (goal, dir, ctx)
}

async fn settle(s: &Up, goal: &Value, ctx: &RunCtx) -> String {
    let cwd = &ctx.cwd;
    std::fs::write(Path::new(cwd).join("favicon.txt"), "x\n").unwrap();
    for args in [
        vec!["add", "favicon.txt"],
        vec![
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "favicon",
        ],
    ] {
        let got = canopy_core::exec::git(cwd, &args).await;
        assert_eq!(got.code, 0, "{}", got.stderr);
    }
    ctx.result(
        canopy_core::runtypes::RunResult {
            text: "Done.".into(),
            turns: 1.,
            duration_ms: 1.,
            ..Default::default()
        },
        None,
    );
    ctx.exited(DriveExit {
        code: Some(0),
        ..Default::default()
    });
    let card = || {
        s.state
            .runs
            .runner
            .list()
            .into_iter()
            .find(|r| r.id == goal["id"])
            .and_then(|r| serde_json::to_value(r).ok())
            .unwrap()["tasks"][0]
            .clone()
    };
    until("card's branch ready", async || {
        card()["outcome"] == "ready" && card()["state"] == "done"
    })
    .await;
    card()["branch"].as_str().unwrap().into()
}

async fn follow_up(s: &Up, branch: &str) -> (Value, Arc<RunCtx>) {
    let (code, body) = post(
        s.port,
        "/api/landing/followup",
        json!({"id":branch,"note":"make it round"}),
        Some(&s.page),
    )
    .await;
    assert_eq!(code, 201, "{body}");
    let run = json_of(&body)["run"].clone();
    let ctx = driver(s, run["id"].as_str().unwrap()).await.ctx();
    (run, ctx)
}

#[tokio::test]
async fn a_follow_up_on_the_cards_branch_keeps_its_goal_files() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let (g, dir, ctx) = files_card(&s).await;
    let branch = settle(&s, &g, &ctx).await;
    let (run, next) = follow_up(&s, &branch).await;
    assert_eq!(run["branch"]["origin"], branch);
    assert_eq!(
        next.spec.add_dirs.as_ref().unwrap(),
        &[dir.to_str().unwrap()]
    );
}

async fn check_pruning(s: &Up, goal: &Value, dir: &Path) {
    s.stop_run(goal).await;
    let seed = Path::new(&s.seeds).join(goal["id"].as_str().unwrap());
    until("goal's seed removed", async || !seed.exists()).await;
    let decoy = dir.with_file_name("0000dec1");
    std::fs::create_dir(&decoy).unwrap();
    std::fs::write(decoy.join("old.md"), "x").unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(9 * 86400);
    for file in [dir.join("shot.png"), decoy.join("old.md")] {
        std::fs::File::open(file)
            .unwrap()
            .set_modified(old)
            .unwrap();
    }
    start(s, form("another")).await;
    until("unreferenced old files pruned", async || !decoy.exists()).await;
    assert!(dir.join("shot.png").is_file());
}

#[tokio::test]
async fn pruning_keeps_files_for_an_ended_branch_and_a_fix_skips_a_missing_folder() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let (g, dir, ctx) = files_card(&s).await;
    let branch = settle(&s, &g, &ctx).await;
    check_pruning(&s, &g, &dir).await;
    std::fs::remove_dir_all(dir).unwrap();
    let (run, next) = follow_up(&s, &branch).await;
    assert!(run.get("addDirs").is_none());
    assert!(next.spec.add_dirs.is_none());
}

#[tokio::test]
async fn a_missing_goal_file_fails_the_card_before_it_starts_a_run() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let (g, d) = start(
        &s,
        picture().file("files[]", "notes.md", "text/plain", b"notes"),
    )
    .await;
    let mut t = task();
    t["files"] = json!(["shot.png", "notes.md"]);
    planned(&s, &d, json!([t])).await;
    std::fs::remove_file(files(&s, &g).join("shot.png")).unwrap();
    let before = s.state.runs.runner.list().len();
    let refused = begin(&s, &g).await;
    assert_eq!(refused["state"], "failed", "{refused}");
    assert_eq!(
        refused["outcome"],
        "shot.png is no longer in the goal's files folder"
    );
    assert!(refused.get("run").is_none());
    assert_eq!(s.state.runs.runner.list().len(), before);
}

async fn failed_goal(plans: bool) {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let (g, d) = start(&s, picture()).await;
    if plans {
        planned(&s, &d, json!([task()])).await;
    }
    let seed = d.ctx().cwd.clone();
    d.ctx().exited(DriveExit {
        code: Some(1),
        stderr: "the runner refused the spawn".into(),
        ..Default::default()
    });
    until("failed goal seed removed", async || {
        !Path::new(&seed).exists()
    })
    .await;
    if plans {
        assert!(files(&s, &g).join("shot.png").is_file());
    } else {
        until("failed goal files removed", async || {
            !files(&s, &g).exists()
        })
        .await;
    }
}

#[tokio::test]
async fn a_failed_goal_before_planning_drops_its_files() {
    failed_goal(false).await;
}

#[tokio::test]
async fn a_failed_goal_after_planning_keeps_the_files_for_its_cards() {
    failed_goal(true).await;
}

#[tokio::test]
async fn pruning_keeps_old_files_read_by_a_child_after_its_goal_ends() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let (g, dir, ctx) = files_card(&s).await;
    check_pruning(&s, &g, &dir).await;
    assert!(ctx.run().status.active());
}

#[tokio::test]
async fn a_repo_goal_keeps_its_own_brief_with_no_files_and_one_coordinator_at_a_time() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let (run, token) = s.coordinate("ship it").await;
    assert_eq!(run["repoId"], "app");
    let d = s.last();
    assert!(d.message.lock().unwrap().contains(&format!(
        "{}\n\nFirst message from the user:\nship it",
        goal_repo_line("app")
    )));
    assert!(d.ctx().spec.add_dirs.is_none());
    let (_, body) = post(
        s.port,
        "/api/coordinator/plan",
        json!({"tasks":[task()]}),
        Some(&token),
    )
    .await;
    assert_eq!(error_of(&body), "tasks[0].files: the goal has no files");
    let (code, body) = post(
        s.port,
        "/api/repos/run?id=app",
        json!({"action":"coordinate","note":"more"}),
        Some(&s.page),
    )
    .await;
    assert_eq!(
        (code, error_of(&body)),
        (409, "app already has a coordinator going".into())
    );
}

#[tokio::test]
async fn a_tree_card_runs_in_its_own_repo_with_the_top_goals_files() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let (goal, rec) = start(&s, picture()).await;
    let mut t = task();
    t["tree"] = json!("feat/files");
    planned(&s, &rec, json!([t])).await;
    begin(&s, &goal).await;
    let task = || {
        serde_json::to_value(
            s.state
                .runs
                .runner
                .get(goal["id"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap()["tasks"][0]
            .clone()
    };
    until("tree card to start with files", async || {
        task()["run"].is_string()
    })
    .await;
    let task = task();
    let child = driver(&s, task["run"].as_str().unwrap()).await.ctx();
    let dir = files(&s, &goal).display().to_string();
    assert_eq!(child.run().repo_id, task["treeRepo"]);
    assert!(child.run().branch.is_none());
    assert_eq!(child.run().parent.as_deref(), goal["id"].as_str());
    assert!(child.run().note.ends_with(&format!(
        "use the logo\n\n{}",
        card_files_line(&dir, &["shot.png"])
    )));
    assert_eq!(child.spec.add_dirs.as_ref().unwrap(), &[dir]);
}

/* ---------- goals under a standing manager (FR-089) ---------- */

/// A standing manager of `app`, made in the store: its id.
async fn manager(s: &Up, name: &str) -> String {
    let repos = s.state.result.read().await.repos.clone();
    canopy_core::standingstore::create(
        &s.state.config_dir,
        name,
        &["app".into()],
        &repos,
        &s.state.root,
        canopy_core::types::now_ms(),
    )
    .unwrap()
    .id
}

fn record(s: &Up, id: &str) -> canopy_core::standing::ManagerRecord {
    canopy_core::standingstore::record(&s.state.config_dir, id, canopy_core::types::now_ms())
        .unwrap()
}

async fn remember(port: u16, token: &str, body: Value) -> (u16, Value) {
    let (code, body) = post(port, "/api/coordinator/remember", body, Some(token)).await;
    (code, json_of(&body))
}

#[tokio::test]
async fn a_goal_naming_a_manager_the_backend_does_not_hold_is_refused_and_leaves_no_folder() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let (code, body) = submit(
        s.port,
        &s.page,
        form("ship it").text("manager", "m-aaaaaaaa"),
    )
    .await;
    assert_eq!(
        (code, error_of(&body).as_str()),
        (400, canopy_core::standing::NO_MANAGER)
    );
    assert!(folders(&s).is_empty());
}

#[tokio::test]
async fn a_goal_under_a_manager_that_names_no_repos_works_on_the_managers_and_goes_on_its_record() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let id = manager(&s, "Shop").await;
    let mut events = s.state.events.subscribe();
    let (g, d) = start(&s, form("ship the shop").text("manager", &id)).await;
    let line = goal_top_line(&["app"], None, &[] as &[&str]);
    assert!(d.message.lock().unwrap().contains(&line), "{line}");
    let goals = record(&s, &id).goals;
    assert_eq!(goals.len(), 1);
    assert_eq!(
        (goals[0].run.as_str(), goals[0].goal.as_str()),
        (g["id"].as_str().unwrap(), "ship the shop")
    );
    assert!(goals[0].ended_at.is_none());
    let mut heard = false;
    while let Ok(f) = events.try_recv() {
        let v: Value = serde_json::from_str(&f).unwrap();
        heard |= v["type"] == "managers" && v["managers"][0]["goals"][0]["run"] == g["id"];
    }
    assert!(heard, "no managers frame named the goal");
}

#[tokio::test]
async fn a_second_goal_under_a_manager_with_one_going_is_refused_in_the_specs_words() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let id = manager(&s, "Shop").await;
    let (g, _) = start(&s, form("one").text("manager", &id)).await;
    let before = folders(&s);
    for f in [
        form("two").text("manager", &id),
        form("two").text("manager", &id).text("repos[]", "app"),
    ] {
        let (code, body) = submit(s.port, &s.page, f).await;
        assert_eq!(
            (code, error_of(&body)),
            (
                409,
                canopy_core::standing::goal_going_words("Shop", g["id"].as_str().unwrap())
            )
        );
    }
    assert_eq!(folders(&s), before);
    assert_eq!(record(&s, &id).goals.len(), 1);
}

#[tokio::test]
async fn two_goals_sent_at_once_under_one_manager_start_one() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let id = manager(&s, "Shop").await;
    let (a, b) = tokio::join!(
        submit(s.port, &s.page, form("one").text("manager", &id)),
        submit(s.port, &s.page, form("two").text("manager", &id)),
    );
    let mut codes = [a.0, b.0];
    codes.sort();
    assert_eq!(codes, [201, 409], "{} / {}", a.1, b.1);
    assert_eq!(record(&s, &id).goals.len(), 1);
}

#[tokio::test]
async fn a_goal_under_a_manager_ends_on_its_record_with_its_cards_counted_when_its_run_ends() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let id = manager(&s, "Shop").await;
    let (g, d) = start(&s, form("ship it").text("manager", &id)).await;
    let card = json!({"title":"t","repo":"app","note":"n","action":"ask"});
    planned(&s, &d, json!([card.clone(), card])).await;
    s.stop_run(&g).await;
    until("the goal ends on the manager's record", async || {
        record(&s, &id).goals[0].ended_at.is_some()
    })
    .await;
    let cards = record(&s, &id).goals[0].cards.clone().unwrap();
    assert_eq!(cards.values().sum::<u64>(), 2, "{cards:?}");
    // the manager takes a new goal once it ends
    start(&s, form("again").text("manager", &id)).await;
}

#[tokio::test]
async fn a_goal_whose_run_is_gone_by_the_time_it_goes_on_the_record_ends_there_at_once() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let id = manager(&s, "Shop").await;
    crate::managers::goal_started(&s.state, &id, "r-gone", "ship it").await;
    let goals = record(&s, &id).goals;
    assert_eq!(goals[0].run, "r-gone");
    assert!(goals[0].ended_at.is_some());
}

#[tokio::test]
async fn a_goal_proposes_memory_lines_for_its_own_run_only_and_hears_eric_keep_or_drop_them() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let id = manager(&s, "Shop").await;
    let (g, d) = start(&s, form("ship it").text("manager", &id)).await;
    let goal_id = g["id"].as_str().unwrap();
    let token = d.pass("CANOPY_TOKEN");

    let (code, body) = remember(s.port, &token, json!({ "text": "use bun" })).await;
    assert_eq!(code, 201, "{body}");
    assert_eq!(body["ok"], true);
    let p = &body["proposal"];
    assert_eq!(
        (p["id"].clone(), p["text"].clone()),
        (json!("p1"), json!("use bun"))
    );
    assert!(p["at"].as_i64().is_some() && p.get("run").is_none(), "{p}");
    let (code, body) = remember(s.port, &token, json!({ "text": " use bun " })).await;
    assert_eq!((code, body), (200, json!({ "ok": true, "known": true })));
    for text in [json!(""), json!(5)] {
        let (code, body) = remember(s.port, &token, json!({ "text": text })).await;
        assert_eq!(
            (code, body["error"].clone()),
            (400, json!("the memory line is empty"))
        );
    }
    // the page names the run; a coordinator's token names its own or none
    let (code, body) = remember(s.port, &s.page, json!({ "text": "x" })).await;
    assert_eq!((code, body["error"].clone()), (400, json!("missing run")));
    let (code, _) = remember(s.port, &s.page, json!({ "text": "tabs", "run": goal_id })).await;
    assert_eq!(code, 201);
    let (other, other_token) = s.coordinate("another").await;
    let (code, body) = remember(s.port, &other_token, json!({ "text": "x", "run": goal_id })).await;
    assert_eq!(
        (code, body["error"].clone()),
        (
            403,
            json!("a coordinator's token plans for its own run only")
        )
    );
    let (code, body) = get(
        s.port,
        &format!("/api/coordinator/status?run={goal_id}"),
        Some(&other_token),
    )
    .await;
    assert_eq!(code, 403, "{body}");
    s.stop_run(&other).await;
    for n in 3..=canopy_core::standing::LIMITS.proposed {
        let (code, body) = remember(s.port, &token, json!({ "text": format!("line {n}") })).await;
        assert_eq!(code, 201, "{body}");
    }
    let (code, body) = remember(s.port, &token, json!({ "text": "one too many" })).await;
    assert_eq!(
        (code, body["error"].clone()),
        (409, json!(canopy_core::standing::proposals_full()))
    );

    // a status read by the page names the run, and the goal's own token
    // reads the manager's repos
    let (code, body) = get(s.port, "/api/coordinator/status", Some(&s.page)).await;
    assert_eq!((code, error_of(&body).as_str()), (400, "name the run"));
    let (code, body) = get(
        s.port,
        &format!("/api/coordinator/status?run={goal_id}"),
        Some(&s.page),
    )
    .await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(
        json_of(&body)["manager"],
        json!({ "id": id, "name": "Shop" })
    );
    let (code, body) = get(s.port, "/api/coordinator/status", Some(&token)).await;
    assert_eq!(code, 200, "{body}");
    assert!(
        json_of(&body)["text"]
            .as_str()
            .unwrap()
            .starts_with("Shop:"),
        "{body}"
    );

    // Eric keeps one line and drops another, each while the goal waits
    // idle: a note is said on the goal's next idle turn
    for (proposal, keep, text) in [("p1", true, "use bun"), ("p2", false, "tabs")] {
        d.ctx().result(
            canopy_core::runtypes::RunResult {
                text: "planned".into(),
                turns: 1.,
                duration_ms: 1.,
                ..Default::default()
            },
            None,
        );
        until("the goal is idle", async || {
            s.state.runs.runner.get(goal_id).unwrap().status
                == canopy_core::runtypes::RunStatus::Idle
        })
        .await;
        let (code, body) = post(
            s.port,
            "/api/managers/proposed",
            json!({ "id": id, "proposal": proposal, "keep": keep }),
            Some(&s.page),
        )
        .await;
        assert_eq!(code, 200, "{body}");
        let note = canopy_core::standing::settle_note(keep, text);
        until("the goal's chat hears the note", async || {
            d.said.lock().unwrap().iter().any(|t| t.contains(&note))
        })
        .await;
    }
}

#[tokio::test]
async fn a_goal_from_the_top_with_no_manager_reads_the_status_of_whatever_is_live() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let (_, d) = start(&s, form("look around")).await;
    let token = d.pass("CANOPY_TOKEN");
    let (code, body) = get(s.port, "/api/coordinator/status", Some(&token)).await;
    assert_eq!(code, 200, "{body}");
    let status = json_of(&body);
    assert!(
        status["text"].is_string() && status.get("manager").is_none(),
        "{body}"
    );
    let (code, body) = remember(s.port, &token, json!({ "text": "use bun" })).await;
    assert_eq!(
        (code, body["error"].clone()),
        (409, json!(canopy_core::standing::NOTHING_TO_REMEMBER_INTO))
    );
}
