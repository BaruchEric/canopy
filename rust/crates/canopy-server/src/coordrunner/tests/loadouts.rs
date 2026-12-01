//! The coordinator's cards with kit.json loadouts (`src/server/coordrunner.test.ts`),
//! including cards returned by landing and branch follow-ups.
use super::*;
use crate::keeper::testkit::until;
use crate::loadouts::Setup as KitSetup;
use canopy_core::runtypes::RunResult;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

fn loadouts() -> Value {
    json!({
        "quick": { "model": "haiku", "canopyTools": true },
        "probed": { "model": "haiku", "effort": "low", "mcp": ["probe"] }
    })
}

fn kit_value(s: &Up, loadouts: Value, more: Value) -> Value {
    let me = canopy_core::backends::self_name(None, &s.state.hostname);
    let root = s._root.path().to_string_lossy();
    let mut kit = json!({
        "version": 1,
        "machines": { "here": { "backend": me } },
        "targets": [{ "agent": "claude", "skills": format!("{root}/store/skills"), "mode": "store" }],
        "skills": {},
        "mcp": { "probe": { "command": "bash", "args": ["-c", "true"], "machines": ["here"] } },
        "loadouts": loadouts,
    });
    if let (Some(dst), Some(src)) = (kit.as_object_mut(), more.as_object()) {
        for (key, value) in src {
            dst.insert(key.clone(), value.clone());
        }
    }
    kit
}

fn kit_path(s: &Up) -> String {
    s._root
        .path()
        .join("kit.json")
        .to_string_lossy()
        .into_owned()
}

fn write_kit(s: &Up, loadouts: Value, more: Value) {
    let path = kit_path(s);
    std::fs::write(&path, kit_value(s, loadouts, more).to_string()).unwrap();
}

fn rescan(s: &Up) {
    s.state.runs.loadouts.scan(&kit_path(s));
}

/// A server whose kit and loadout scanner are confined to its temp root.
pub(super) async fn kitted() -> Up {
    let s = up(Some(FENCED), "enforce", ANY).await;
    write_kit(&s, loadouts(), json!({}));
    *s.state.runs.kit.lock().unwrap() = kit_path(&s);
    *s.state.runs.loadouts.setup.lock().unwrap() = KitSetup {
        home: s.home.clone(),
        env: Default::default(),
        container: false,
    };
    *s.state.runs.loadouts.skills.lock().unwrap() = Some(s.home.clone());
    rescan(&s);
    s
}

async fn plan_card(s: &Up, extra: Value) -> (Value, String) {
    let (coord, token) = s.coordinate("cards").await;
    let mut proposed = card();
    if let (Some(dst), Some(src)) = (proposed.as_object_mut(), extra.as_object()) {
        for (key, value) in src {
            dst.insert(key.clone(), value.clone());
        }
    }
    let (status, body) = post(
        s.port,
        "/api/coordinator/plan",
        json!({ "tasks": [proposed] }),
        Some(&token),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    (coord, token)
}

/// Plans a single card from the coordinator and starts it from the page.
pub(super) async fn start_card(s: &Up, extra: Value) -> (Value, Value) {
    let (coord, _) = plan_card(s, extra).await;
    let (status, body) = post(
        s.port,
        "/api/coordinator/start",
        json!({ "run": coord["id"] }),
        Some(&s.page),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    (coord, json_of(&body)["tasks"][0].clone())
}

pub(super) async fn driver(s: &Up, id: &str) -> Arc<Recorder> {
    let find = || {
        s.made
            .lock()
            .unwrap()
            .iter()
            .find(|d| {
                d.ctx
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|ctx| ctx.run().id == id)
            })
            .cloned()
    };
    until("run reaches its driver", async || find().is_some()).await;
    find().unwrap()
}

pub(super) fn finish(ctx: &RunCtx, text: &str) {
    ctx.result(
        RunResult {
            text: text.into(),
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
}

pub(super) async fn commit(dir: &str, message: &str) {
    for args in [
        vec!["add", "-A"],
        vec![
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            message,
        ],
    ] {
        let got = canopy_core::exec::git(dir, &args).await;
        assert_eq!(got.code, 0, "{}", got.stderr);
    }
}

/// Completes a branch child and waits until its card's branch is ready.
pub(super) async fn settle(s: &Up, ctx: &RunCtx) -> String {
    std::fs::write(
        Path::new(&ctx.cwd).join(format!("coordinator-card-{}.txt", ctx.run().id)),
        "done\n",
    )
    .unwrap();
    commit(&ctx.cwd, "coordinator card").await;
    finish(ctx, "Done.");
    let run_id = ctx.run().id.clone();
    until("card branch to be ready", async || {
        s.state.runs.runner.list().into_iter().any(|r| {
            r.id == run_id
                && r.status != canopy_core::runtypes::RunStatus::Working
                && r.branch
                    .as_ref()
                    .is_some_and(|b| b.state == canopy_core::runtypes::RunBranchState::Ready)
        })
    })
    .await;
    s.state
        .runs
        .runner
        .list()
        .into_iter()
        .find(|r| r.id == run_id)
        .and_then(|r| r.branch.map(|b| b.origin))
        .expect("ready branch origin")
}

async fn runs(s: &Up) -> Vec<Value> {
    let (status, body) = get(s.port, "/api/runs", Some(&s.page)).await;
    assert_eq!(status, 200, "{body}");
    json_of(&body).as_array().cloned().unwrap_or_default()
}

async fn run_of(s: &Up, id: &str) -> Option<Value> {
    runs(s).await.into_iter().find(|r| r["id"] == id)
}

async fn card_of(s: &Up, id: &str) -> Option<Value> {
    run_of(s, id)
        .await
        .and_then(|r| r["tasks"].as_array()?.first().cloned())
}

async fn stop_and_wait(s: &Up, id: &str) {
    let (status, body) = post(s.port, "/api/runs/stop", json!({ "id": id }), Some(&s.page)).await;
    assert_eq!(status, 200, "{body}");
    until("run to stop", async || {
        run_of(s, id).await.is_none_or(|r| r["status"] != "working")
    })
    .await;
}

fn run_tools(s: &Up) -> Vec<String> {
    let dir = Path::new(&s.state.config_dir).join("run-tools");
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

struct CheckedRecorder {
    inner: Arc<Recorder>,
    refuse_on: Arc<AtomicUsize>,
}

impl RunDriver for CheckedRecorder {
    fn harness(&self) -> &'static str {
        "claude"
    }
    fn label(&self) -> &'static str {
        "Claude Code"
    }
    fn caps(&self) -> DriverCaps {
        DriverCaps::default()
    }
    fn check(&self) -> Option<String> {
        let previous = self
            .refuse_on
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                if n > 0 { Some(n - 1) } else { None }
            })
            .unwrap_or(0);
        (previous == 1).then(|| "this driver refuses the start".into())
    }
    fn start(&self, ctx: Arc<RunCtx>, message: String) {
        self.inner.start(ctx, message);
    }
    fn say(&self, text: String) {
        self.inner.say(text);
    }
    fn stop(&self) {
        self.inner.stop();
    }
}

fn install_checked_driver(s: &Up, refuse_on: Arc<AtomicUsize>) -> Arc<Mutex<Vec<Arc<Recorder>>>> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let made = seen.clone();
    *s.state.runs.driver.lock().unwrap() = Some(Arc::new(move |_h: &str| {
        let inner = Arc::new(Recorder::default());
        made.lock().unwrap().push(inner.clone());
        Arc::new(CheckedRecorder {
            inner,
            refuse_on: refuse_on.clone(),
        }) as Arc<dyn RunDriver>
    }));
    seen
}

fn set_red_gate(s: &Up) {
    let repo = Path::new(&s.state.root).join("app");
    let canopy = repo.join(".canopy");
    std::fs::create_dir_all(&canopy).unwrap();
    std::fs::write(
        canopy.join("gates.json"),
        r#"{"gates":[{"name":"test","run":"false"}]}"#,
    )
    .unwrap();
}

async fn land_red(s: &Up, origin: &str) {
    until("ready branch to be read by landing", async || {
        let (status, body) = get(s.port, "/api/landing", Some(&s.page)).await;
        status == 200
            && json_of(&body)["runs"].as_array().is_some_and(|runs| {
                runs.iter()
                    .any(|run| run["id"] == origin && run["state"] == "ready")
            })
    })
    .await;
    let (status, body) = post(
        s.port,
        "/api/landing/land",
        json!({ "run": origin }),
        Some(&s.page),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    until("landing gate to be red", async || {
        let (status, body) = get(s.port, "/api/landing", Some(&s.page)).await;
        status == 200
            && json_of(&body)["entries"].as_array().is_some_and(|entries| {
                entries
                    .iter()
                    .any(|entry| entry["id"] == origin && entry["state"] == "red")
            })
    })
    .await;
}

fn write_workflow(s: &Up, name: &str, text: &str) {
    let path = Path::new(&s.state.config_dir)
        .join("workflows")
        .join(format!("{name}.md"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

async fn flow_step_driver(s: &Up, flow: &str, step: usize) -> Arc<Recorder> {
    let id = || {
        s.state
            .flows
            .flows
            .get(flow)?
            .get("steps")?
            .get(step)?
            .get("runId")?
            .as_str()
            .map(String::from)
    };
    until("card flow step to start", async || id().is_some()).await;
    driver(s, &id().unwrap()).await
}

#[tokio::test]
async fn a_coordinators_token_reads_loadouts_without_the_kits_errors_while_the_page_still_sees_them()
 {
    let s = kitted().await;
    let mut with_error = loadouts();
    with_error["Bad_Name"] = json!({});
    write_kit(&s, with_error, json!({}));
    rescan(&s);
    let (coord, token) = s.coordinate("loadouts").await;
    let (status, body) = get(s.lane(), "/api/loadouts", Some(&token)).await;
    assert_eq!(status, 200, "{body}");
    let seen = json_of(&body);
    let keys: Vec<_> = seen
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["base", "loadouts"]);
    let mut names: Vec<_> = seen["loadouts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["name"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["probed", "quick"]);
    let (status, body) = get(s.port, "/api/loadouts", Some(&s.page)).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        json_of(&body)["errors"],
        json!(["loadouts.Bad_Name: a name of lowercase letters, digits and dashes"])
    );
    stop_and_wait(&s, coord["id"].as_str().unwrap()).await;
}

#[tokio::test]
async fn a_cards_child_uses_its_loadout_settings_and_servers_without_canopy_tools_or_a_run_token() {
    let s = kitted().await;
    let (coord, task) = start_card(&s, json!({ "equip": { "loadout": "quick" } })).await;
    assert_eq!(task["state"], "running");
    assert_eq!(task["equip"]["loadout"], "quick");
    let id = task["run"].as_str().unwrap();
    let child = run_of(&s, id).await.unwrap();
    assert_eq!(child["equip"]["loadout"], "quick");
    assert_eq!(child["parent"], coord["id"]);
    assert_eq!(child["by"], "coordinator");
    assert!(child.get("canopyTools").is_none());
    let child_driver = driver(&s, id).await;
    let ctx = child_driver.ctx();
    assert_eq!(ctx.agent["model"], "haiku");
    assert!(!ctx.spec.canopy);
    assert!(
        ctx.spec
            .settings
            .as_ref()
            .is_some_and(|p| Path::new(p).is_file())
    );
    let (status, body) = get(s.port, "/api/auth", Some(&s.page)).await;
    assert_eq!(status, 200, "{body}");
    let callers = json_of(&body)["callers"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(!callers.iter().any(|c| c["kind"] == "run"));
    stop_and_wait(&s, id).await;
    until("child settings file to go", async || {
        ctx.spec
            .settings
            .as_ref()
            .is_none_or(|p| !Path::new(p).exists())
    })
    .await;
    stop_and_wait(&s, coord["id"].as_str().unwrap()).await;
}

#[tokio::test]
async fn a_bare_card_inherits_the_repos_default_but_none_takes_no_loadout() {
    let s = kitted().await;
    write_kit(
        &s,
        loadouts(),
        json!({ "defaults": { "repos": { "app": "probed" } } }),
    );
    rescan(&s);
    let (coord, bare) = start_card(&s, json!({})).await;
    let bare_id = bare["run"].as_str().unwrap();
    let bare_run = run_of(&s, bare_id).await.unwrap();
    assert_eq!(bare_run["equip"]["loadout"], "probed");
    assert_eq!(
        bare_run["equip"]["from"],
        json!({ "from": "repo", "key": "app" })
    );
    assert!(bare.get("equip").is_none());
    let ctx = driver(&s, bare_id).await.ctx();
    assert_eq!(ctx.spec.servers, Some(vec!["probe".to_string()]));
    assert!(!ctx.spec.canopy);
    stop_and_wait(&s, bare_id).await;
    stop_and_wait(&s, coord["id"].as_str().unwrap()).await;

    let (coord, none) = start_card(
        &s,
        json!({ "equip": { "loadout": canopy_core::coordinator::NO_LOADOUT } }),
    )
    .await;
    let none_id = none["run"].as_str().unwrap();
    assert!(run_of(&s, none_id).await.unwrap().get("equip").is_none());
    stop_and_wait(&s, none_id).await;
    stop_and_wait(&s, coord["id"].as_str().unwrap()).await;
}

#[tokio::test]
async fn a_times_card_gives_each_member_the_loadout() {
    let s = kitted().await;
    let (coord, task) =
        start_card(&s, json!({ "times": 2, "equip": { "loadout": "quick" } })).await;
    assert_eq!(task["state"], "running");
    let group = task["group"].as_str().unwrap();
    until("two card group members", async || {
        runs(&s)
            .await
            .iter()
            .filter(|r| r["group"] == group)
            .count()
            == 2
    })
    .await;
    let members: Vec<Value> = runs(&s)
        .await
        .into_iter()
        .filter(|r| r["group"] == group)
        .collect();
    let mut names: Vec<_> = members
        .iter()
        .map(|m| m["equip"]["loadout"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["quick", "quick"]);
    for member in &members {
        let ctx = driver(&s, member["id"].as_str().unwrap()).await.ctx();
        assert_eq!(ctx.agent["model"], "haiku");
        assert!(!ctx.spec.canopy);
        assert!(
            ctx.spec
                .settings
                .as_ref()
                .is_some_and(|p| Path::new(p).is_file())
        );
    }
    for member in members {
        stop_and_wait(&s, member["id"].as_str().unwrap()).await;
    }
    stop_and_wait(&s, coord["id"].as_str().unwrap()).await;
}

#[tokio::test]
async fn a_refused_start_drops_loadout_files_for_one_child_and_for_a_group() {
    let s = kitted().await;
    let normal = s.state.runs.driver.lock().unwrap().clone().unwrap();

    let (coord, _) = plan_card(&s, json!({ "equip": { "loadout": "quick" } })).await;
    let refused = install_checked_driver(&s, Arc::new(AtomicUsize::new(1)));
    let (status, body) = post(
        s.port,
        "/api/coordinator/start",
        json!({ "run": coord["id"] }),
        Some(&s.page),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(json_of(&body)["tasks"][0]["state"], "failed");
    assert_eq!(
        json_of(&body)["tasks"][0]["outcome"],
        "this driver refuses the start"
    );
    assert_eq!(refused.lock().unwrap().len(), 1);
    until("single card loadout files to be dropped", async || {
        run_tools(&s).is_empty()
    })
    .await;
    stop_and_wait(&s, coord["id"].as_str().unwrap()).await;

    // A new coordinator is made with the ordinary fixture so only the card
    // members consume the injected refusal counter.
    *s.state.runs.driver.lock().unwrap() = Some(normal);
    let (coord, _) = plan_card(&s, json!({ "times": 2, "equip": { "loadout": "quick" } })).await;
    let refused = install_checked_driver(&s, Arc::new(AtomicUsize::new(2)));
    let (status, body) = post(
        s.port,
        "/api/coordinator/start",
        json!({ "run": coord["id"] }),
        Some(&s.page),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(json_of(&body)["tasks"][0]["state"], "failed");
    assert_eq!(
        json_of(&body)["tasks"][0]["outcome"],
        "this driver refuses the start"
    );
    assert_eq!(refused.lock().unwrap().len(), 2);
    until("group card loadout files to be dropped", async || {
        run_tools(&s).is_empty()
    })
    .await;
    stop_and_wait(&s, coord["id"].as_str().unwrap()).await;
}

#[tokio::test]
async fn a_card_whose_loadout_disappears_after_planning_fails_before_a_child_starts() {
    let s = kitted().await;
    let (coord, token) = plan_card(&s, json!({ "equip": { "loadout": "quick" } })).await;
    assert!(!token.is_empty());
    write_kit(&s, json!({ "other": { "model": "sonnet" } }), json!({}));
    rescan(&s);
    let before = s.made.lock().unwrap().len();
    let (status, body) = post(
        s.port,
        "/api/coordinator/start",
        json!({ "run": coord["id"] }),
        Some(&s.page),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(json_of(&body)["tasks"][0]["state"], "failed");
    assert_eq!(
        json_of(&body)["tasks"][0]["outcome"],
        "no loadout quick in kit.json"
    );
    assert_eq!(s.made.lock().unwrap().len(), before);
    stop_and_wait(&s, coord["id"].as_str().unwrap()).await;
}

#[tokio::test]
async fn a_landing_fix_reopens_the_cards_branch_with_its_loadout_and_owns_the_branch_until_done() {
    let s = kitted().await;
    let repo = Path::new(&s.state.root).join("app");
    set_red_gate(&s);
    commit(repo.to_str().unwrap(), "red gate").await;
    let (coord, task) = start_card(&s, json!({ "equip": { "loadout": "quick" } })).await;
    let original = task["run"].as_str().unwrap();
    let original_ctx = driver(&s, original).await.ctx();
    let origin = settle(&s, &original_ctx).await;
    land_red(&s, &origin).await;

    let before = s.made.lock().unwrap().len();
    let (status, body) = post(
        s.port,
        "/api/landing/fix",
        json!({ "id": origin }),
        Some(&s.page),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let fix = json_of(&body);
    let fix_id = fix["id"].as_str().unwrap();
    assert_eq!(fix["parent"], coord["id"]);
    assert_eq!(fix["branch"]["origin"], origin);
    assert_eq!(fix["equip"]["loadout"], "quick");
    let fix_ctx = driver(&s, fix_id).await.ctx();
    assert_eq!(fix_ctx.agent["model"], "haiku");
    let (status, body) = post(
        s.port,
        "/api/landing/followup",
        json!({ "id": origin, "note": "follow-up" }),
        Some(&s.page),
    )
    .await;
    assert_eq!(status, 409);
    assert_eq!(
        error_of(&body),
        "a run is working on this branch; say to it instead"
    );
    assert_eq!(s.made.lock().unwrap().len(), before + 1);
    until("card to reopen for its fix", async || {
        card_of(&s, coord["id"].as_str().unwrap())
            .await
            .is_some_and(|card| card["run"] == fix_id && card["state"] == "running")
    })
    .await;
    let card = card_of(&s, coord["id"].as_str().unwrap()).await.unwrap();
    assert_eq!(card["branch"], origin);
    assert_eq!(card["equip"]["loadout"], "quick");
    assert!(card.get("outcome").is_none());
    stop_and_wait(&s, fix_id).await;
    stop_and_wait(&s, coord["id"].as_str().unwrap()).await;
}

#[tokio::test]
async fn two_landing_fixes_on_a_sent_back_card_start_only_one_writer() {
    let s = kitted().await;
    let repo = Path::new(&s.state.root).join("app");
    set_red_gate(&s);
    commit(repo.to_str().unwrap(), "red gate").await;
    let (coord, task) = start_card(&s, json!({ "equip": { "loadout": "quick" } })).await;
    let original = task["run"].as_str().unwrap();
    let original_ctx = driver(&s, original).await.ctx();
    let origin = settle(&s, &original_ctx).await;
    land_red(&s, &origin).await;

    let before = s.made.lock().unwrap().len();
    let (first, second) = tokio::join!(
        post(
            s.port,
            "/api/landing/fix",
            json!({ "id": origin }),
            Some(&s.page),
        ),
        post(
            s.port,
            "/api/landing/fix",
            json!({ "id": origin }),
            Some(&s.page),
        ),
    );
    let answers = [first, second];
    let mut codes: Vec<_> = answers.iter().map(|a| a.0).collect();
    codes.sort();
    assert_eq!(codes, [201, 409]);
    let accepted = answers.iter().find(|a| a.0 == 201).unwrap();
    let rejected = answers.iter().find(|a| a.0 == 409).unwrap();
    let fix = json_of(&accepted.1);
    assert_eq!(fix["parent"], coord["id"]);
    assert_eq!(fix["branch"]["origin"], origin);
    assert_eq!(fix["equip"]["loadout"], "quick");
    assert_eq!(
        error_of(&rejected.1),
        "a run is working on this branch; say to it instead"
    );
    assert_eq!(s.made.lock().unwrap().len(), before + 1);
    stop_and_wait(&s, fix["id"].as_str().unwrap()).await;
    stop_and_wait(&s, coord["id"].as_str().unwrap()).await;
}

#[tokio::test]
async fn a_fix_on_a_flow_cards_branch_reopens_the_card_and_drops_its_flow_link() {
    let s = kitted().await;
    let repo = Path::new(&s.state.root).join("app");
    write_workflow(
        &s,
        "two-plain",
        "---\nverb: build twice\nblurb: Two steps.\n---\n\n## build\n\nBuild it.\n\n## check\n\nCheck it.\n",
    );
    set_red_gate(&s);
    commit(repo.to_str().unwrap(), "red gate").await;
    let (coord, task) = start_card(
        &s,
        json!({ "workflow": "two-plain", "equip": { "loadout": "quick" } }),
    )
    .await;
    let flow_id = task["flow"].as_str().unwrap();
    let origin = task["branch"].as_str().unwrap();
    let first = flow_step_driver(&s, flow_id, 0).await;
    let ctx = first.ctx();
    std::fs::write(Path::new(&ctx.cwd).join("flow-card.txt"), "built\n").unwrap();
    commit(&ctx.cwd, "card step").await;
    finish(&ctx, "Built.");
    let second = flow_step_driver(&s, flow_id, 1).await.ctx();
    finish(&second, "Checked.");
    until("card flow to finish", async || {
        s.state
            .flows
            .flows
            .get(flow_id)
            .is_some_and(|f| f["status"] == "done")
    })
    .await;
    until("completed flow branch to be ready", async || {
        let (status, body) = get(s.port, "/api/landing", Some(&s.page)).await;
        status == 200
            && json_of(&body)["runs"].as_array().is_some_and(|runs| {
                runs.iter()
                    .any(|run| run["id"] == origin && run["state"] == "ready")
            })
    })
    .await;
    land_red(&s, origin).await;
    let (status, body) = post(
        s.port,
        "/api/landing/fix",
        json!({ "id": origin }),
        Some(&s.page),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let fix = json_of(&body);
    let fix_id = fix["id"].as_str().unwrap();
    assert!(fix.get("parent").is_none());
    assert!(fix.get("flowStep").is_none());
    assert_eq!(fix["branch"]["origin"], origin);
    assert_eq!(fix["equip"]["loadout"], "quick");
    until("flow card to follow the fix", async || {
        card_of(&s, coord["id"].as_str().unwrap())
            .await
            .is_some_and(|card| card["run"] == fix_id)
    })
    .await;
    let card = card_of(&s, coord["id"].as_str().unwrap()).await.unwrap();
    assert_eq!(card["state"], "running");
    assert_eq!(card["workflow"], "two-plain");
    assert_eq!(card["branch"], origin);
    assert!(card.get("flow").is_none());
    assert!(card.get("outcome").is_none());
    stop_and_wait(&s, fix_id).await;
    stop_and_wait(&s, coord["id"].as_str().unwrap()).await;
}

#[tokio::test]
async fn a_stopped_flow_cards_branch_rejects_pickup_and_followup_then_fixes_from_landing() {
    let s = kitted().await;
    let repo = Path::new(&s.state.root).join("app");
    write_workflow(
        &s,
        "two-plain",
        "---\nverb: build twice\nblurb: Two steps.\n---\n\n## build\n\nBuild it.\n\n## check\n\nCheck it.\n",
    );
    set_red_gate(&s);
    commit(repo.to_str().unwrap(), "red gate").await;
    let (coord, task) = start_card(
        &s,
        json!({ "workflow": "two-plain", "equip": { "loadout": "quick" } }),
    )
    .await;
    let flow_id = task["flow"].as_str().unwrap();
    let origin = task["branch"].as_str().unwrap();
    let first = flow_step_driver(&s, flow_id, 0).await;
    let ctx = first.ctx();
    std::fs::write(Path::new(&ctx.cwd).join("stopped-flow.txt"), "built\n").unwrap();
    commit(&ctx.cwd, "first flow step").await;
    let (status, body) = post(
        s.port,
        "/api/flows/stop",
        json!({ "id": flow_id }),
        Some(&s.page),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    until("card flow to stop", async || {
        s.state
            .flows
            .flows
            .get(flow_id)
            .is_some_and(|f| f["status"] == "stopped")
    })
    .await;
    let (status, body) = post(
        s.port,
        "/api/landing/followup",
        json!({ "id": origin, "note": "rename the flag" }),
        Some(&s.page),
    )
    .await;
    assert_eq!(status, 409);
    assert_eq!(
        error_of(&body),
        "its flow is stopped; pick the flow up instead"
    );
    until("stopped flow branch to be ready", async || {
        let (status, body) = get(s.port, "/api/landing", Some(&s.page)).await;
        status == 200
            && json_of(&body)["runs"].as_array().is_some_and(|runs| {
                runs.iter()
                    .any(|run| run["id"] == origin && run["state"] == "ready")
            })
    })
    .await;
    land_red(&s, origin).await;
    for path in ["/api/flows/pickup", "/api/landing/followup"] {
        let (status, body) = post(
            s.port,
            path,
            if path.ends_with("pickup") {
                json!({ "id": flow_id })
            } else {
                json!({ "id": origin, "note": "rename the flag" })
            },
            Some(&s.page),
        )
        .await;
        assert_eq!(status, 409, "{path}: {body}");
        assert_eq!(
            error_of(&body),
            "it was sent back (red); fix it from the landing queue instead"
        );
    }
    assert_eq!(
        s.state.flows.flows.get(flow_id).unwrap()["status"],
        "stopped"
    );
    let (status, body) = post(
        s.port,
        "/api/landing/fix",
        json!({ "id": origin }),
        Some(&s.page),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let fix = json_of(&body);
    let fix_id = fix["id"].as_str().unwrap();
    assert_eq!(fix["equip"]["loadout"], "quick");
    let _fix_ctx = driver(&s, fix_id).await.ctx();
    let (status, body) = post(
        s.port,
        "/api/flows/pickup",
        json!({ "id": flow_id }),
        Some(&s.page),
    )
    .await;
    assert_eq!(status, 409);
    assert_eq!(
        error_of(&body),
        "a run is working on this branch; say to it instead"
    );
    assert_eq!(
        s.state.flows.flows.get(flow_id).unwrap()["status"],
        "stopped"
    );
    stop_and_wait(&s, fix_id).await;
    stop_and_wait(&s, coord["id"].as_str().unwrap()).await;
}

#[tokio::test]
async fn a_followup_reopens_a_ready_card_with_its_loadout_then_settles_again() {
    let s = kitted().await;
    let (coord, task) = start_card(&s, json!({ "equip": { "loadout": "quick" } })).await;
    let original_id = task["run"].as_str().unwrap();
    let original_ctx = driver(&s, original_id).await.ctx();
    let origin = settle(&s, &original_ctx).await;
    until("card to settle ready", async || {
        card_of(&s, coord["id"].as_str().unwrap())
            .await
            .is_some_and(|card| card["state"] == "done" && card["outcome"] == "ready")
    })
    .await;
    let (status, body) = post(
        s.port,
        "/api/landing/followup",
        json!({ "id": origin, "note": "rename the flag" }),
        Some(&s.page),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let got = json_of(&body);
    let later = got["run"].clone();
    let later_id = later["id"].as_str().unwrap();
    assert_eq!(later["parent"], coord["id"]);
    assert_eq!(later["branch"]["origin"], origin);
    assert_eq!(later["equip"]["loadout"], "quick");
    let later_driver = driver(&s, later_id).await;
    let later_ctx = later_driver.ctx();
    assert_eq!(later_ctx.agent["model"], "haiku");
    assert!(
        later_driver
            .message
            .lock()
            .unwrap()
            .contains("rename the flag")
    );
    until("card to reopen for its follow-up", async || {
        card_of(&s, coord["id"].as_str().unwrap())
            .await
            .is_some_and(|card| card["run"] == later_id && card["state"] == "running")
    })
    .await;
    let reopened = card_of(&s, coord["id"].as_str().unwrap()).await.unwrap();
    assert_eq!(reopened["branch"], origin);
    assert_eq!(reopened["equip"]["loadout"], "quick");
    assert!(reopened.get("outcome").is_none());
    let later_origin = settle(&s, &later_ctx).await;
    assert_eq!(later_origin, origin);
    until("card to settle after its follow-up", async || {
        card_of(&s, coord["id"].as_str().unwrap())
            .await
            .is_some_and(|card| {
                card["state"] == "done" && card["outcome"] == "ready" && card["run"] == later_id
            })
    })
    .await;
    stop_and_wait(&s, coord["id"].as_str().unwrap()).await;
}

#[tokio::test]
async fn concurrent_followups_on_a_ready_card_start_one_loadout_run() {
    let s = kitted().await;
    let (coord, task) = start_card(&s, json!({ "equip": { "loadout": "quick" } })).await;
    let original_id = task["run"].as_str().unwrap();
    let original_ctx = driver(&s, original_id).await.ctx();
    let origin = settle(&s, &original_ctx).await;
    until("card to settle ready", async || {
        card_of(&s, coord["id"].as_str().unwrap())
            .await
            .is_some_and(|card| card["state"] == "done" && card["outcome"] == "ready")
    })
    .await;
    let (first, second) = tokio::join!(
        post(
            s.port,
            "/api/landing/followup",
            json!({ "id": origin, "note": "one way" }),
            Some(&s.page),
        ),
        post(
            s.port,
            "/api/landing/followup",
            json!({ "id": origin, "note": "the other way" }),
            Some(&s.page),
        ),
    );
    let answers = [first, second];
    let mut statuses: Vec<_> = answers.iter().map(|a| a.0).collect();
    statuses.sort();
    assert_eq!(statuses, [201, 409]);
    let started = answers.iter().find(|a| a.0 == 201).unwrap();
    let rejected = answers.iter().find(|a| a.0 == 409).unwrap();
    assert_eq!(
        error_of(&rejected.1),
        "a run is working on this branch; say to it instead"
    );
    let run = json_of(&started.1)["run"].clone();
    let run_id = run["id"].as_str().unwrap();
    assert_eq!(run["parent"], coord["id"]);
    assert_eq!(run["branch"]["origin"], origin);
    assert_eq!(run["equip"]["loadout"], "quick");
    let _ctx = driver(&s, run_id).await.ctx();
    let card = card_of(&s, coord["id"].as_str().unwrap()).await.unwrap();
    assert_eq!(card["run"], run_id);
    assert_eq!(card["equip"]["loadout"], "quick");
    stop_and_wait(&s, run_id).await;
    stop_and_wait(&s, coord["id"].as_str().unwrap()).await;
}
