//! The flows hub over a real socket: `flows.test.ts` (flows outlive the
//! server) as one case of named steps in the TypeScript's order, the cases
//! of `workflow-modes.test.ts`, and the trigger engine firing through
//! `ServerWork` onto a branch of its own.
//!
//! Not ported from workflow-modes.test.ts: "an active held branch owns its
//! work before any Run exists and refuses manual close", whose scratch
//! keeps a held flow on a branch with its work item, which this file's
//! scratch does not write.

use super::*;
use crate::app::{Setup, about, router};
use crate::gate::Gatekeeper;
use crate::gated::Gates;
use crate::people::People;
use canopy_auth::{CallerBook, CallerGate, CallersMode, OriginPolicy};
use canopy_core::driver::{DriveExit, DriverCaps, RunCtx, RunDriver};
use canopy_core::runtypes::RunResult;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Served {
    addr: String,
    state: Arc<AppState>,
    starts: Arc<Mutex<Vec<String>>>,
}

/// How the stand-in driver plays a run: it ends at once with "done", or it
/// holds the run open until it is stopped.
#[derive(Clone, Copy)]
enum Play {
    Ends,
    Holds,
}

struct Driver {
    play: Play,
    starts: Arc<Mutex<Vec<String>>>,
    ctx: Mutex<Option<Arc<RunCtx>>>,
}

impl RunDriver for Driver {
    fn harness(&self) -> &'static str {
        "claude"
    }
    fn label(&self) -> &'static str {
        "test agent"
    }
    fn caps(&self) -> DriverCaps {
        DriverCaps::default()
    }
    fn check(&self) -> Option<String> {
        None
    }
    fn start(&self, ctx: Arc<RunCtx>, _message: String) {
        self.starts.lock().unwrap().push(ctx.cwd.clone());
        *self.ctx.lock().unwrap() = Some(ctx.clone());
        if let Play::Ends = self.play {
            tokio::spawn(async move {
                ctx.result(
                    RunResult {
                        text: "done".into(),
                        duration_ms: 1.0,
                        turns: 1.0,
                        cost_usd: Some(0.0),
                        ..Default::default()
                    },
                    None,
                );
                ctx.exited(DriveExit {
                    code: Some(0),
                    ..Default::default()
                });
            });
        }
    }
    fn say(&self, _text: String) {}
    fn stop(&self) {
        if let Some(c) = self.ctx.lock().unwrap().clone() {
            c.exited(DriveExit::default());
        }
    }
}

/// A server on `root` and `config_dir` as main starts one: the state, the
/// stand-in driver, the flows lock taken (which takes the records back),
/// then served on a free port.
async fn serve_on(root: &str, config_dir: &str, play: Play) -> Served {
    serve_jev(root, config_dir, play, None).await
}

/// `serve_on` with the gateway a server with a key would ask.
async fn serve_jev(
    root: &str,
    config_dir: &str,
    play: Play,
    jev: Option<Arc<crate::jev::Gateway>>,
) -> Served {
    let cfg_dir = config_dir.to_string();
    let setup = |s| AppState::start_with_jev(s, crate::triggers::TICK_EVERY, jev);
    let state = Arc::new(
        setup(Setup {
            root: root.into(),
            config_dir: config_dir.into(),
            about: about("/r"),
            config: Box::new(move || {
                let text = std::fs::read_to_string(format!("{cfg_dir}/config.json"))
                    .unwrap_or_else(|_| "{}".into());
                Ok(canopy_core::store::normalize(
                    serde_json::from_str(&text).unwrap_or(json!({})),
                ))
            }),
            harnesses: Box::new(|| vec!["claude"]),
            people: Arc::new(People::new(config_dir)),
            gates: Gates {
                tmux: false,
                chan: false,
                voice: false,
                evaluator: false,
            },
        })
        .await
        .unwrap(),
    );
    let starts: Arc<Mutex<Vec<String>>> = Arc::default();
    let made = starts.clone();
    *state.runs.driver.lock().unwrap() = Some(Arc::new(move |_h: &str| -> Arc<dyn RunDriver> {
        Arc::new(Driver {
            play,
            starts: made.clone(),
            ctx: Mutex::new(None),
        })
    }));
    *state.runs.kit.lock().unwrap() = format!("{config_dir}/no-kit.json");
    let _ = state.me.set(Arc::downgrade(&state));
    state.keep_flows().await;
    let book = CallerBook::open(format!("{config_dir}/callers.json"));
    let keeper = Arc::new(Gatekeeper {
        gate: CallerGate::new(Arc::new(book), CallersMode::Log, Arc::new(|_: &str| {})),
        policy: OriginPolicy::default(),
        beyond_loopback: false,
        loopback_wanted: false,
        people: Some(state.people.clone()),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let app = router(state.clone(), keeper, root);
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });
    Served {
        addr,
        state,
        starts,
    }
}

async fn call(addr: &str, method: &str, path: &str, body: &str) -> (u16, Value) {
    let raw = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(raw.as_bytes()).await.unwrap();
    let mut answer = String::new();
    s.read_to_string(&mut answer).await.unwrap();
    let status = answer[9..12].parse().unwrap();
    let text = answer.split("\r\n\r\n").nth(1).unwrap_or("");
    (status, serde_json::from_str(text).unwrap_or(Value::Null))
}

/// The longest a flow test waits for a state: long enough for a loaded
/// machine, and a passing wait returns as soon as the state is there.
const SETTLE: Duration = Duration::from_secs(30);

async fn until(what: &str, mut ok: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + SETTLE;
    while !ok().await {
        assert!(Instant::now() < deadline, "gave up waiting for {what}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn git(dir: &str, args: &[&str]) {
    let mut argv = vec!["-c", "user.name=test", "-c", "user.email=test@example.test"];
    argv.extend_from_slice(args);
    let r = canopy_core::exec::git(dir, &argv).await;
    assert_eq!(r.code, 0, "git {args:?}: {}", r.stderr);
}

fn two() -> Value {
    let e = canopy_core::workflow::parse_workflow(
        "---\nname: two\nverb: do two\nblurb: b\n---\n\n## First\ngate: ask\n\nOne.\n\n## Second\n\nTwo.\n",
        &canopy_core::workflow::WorkflowMeta {
            name: "two".into(),
            source: "bundled".into(),
            file: "/two.md".into(),
        },
    );
    e["workflow"].clone()
}

/// A flow record as a server leaves one (`rec` in flows.test.ts).
fn rec(id: &str, root: &str, repo_id: &str, status: &str, repo_path: Option<String>) -> Value {
    let first = if status == "gated" {
        json!({ "name": "First", "status": "gated", "reason": "this step asks before the next one starts" })
    } else {
        json!({ "name": "First", "status": "running" })
    };
    json!({
        "v": 1, "before": "", "savedAt": 0, "workflow": two(),
        "repoPath": repo_path.unwrap_or_else(|| format!("{root}/{repo_id}")),
        "root": root,
        "flow": {
            "id": id, "repoId": repo_id, "workflow": "two", "verb": "do two", "note": "",
            "status": status, "steps": [first, { "name": "Second", "status": "pending" }],
            "current": 0, "startedAt": 0,
        },
    })
}

/// a flow stopped on a branch, as a server that was shut down leaves it
fn stopped_on_branch(id: &str, root: &str, repo_id: &str) -> Value {
    let mut r = rec(id, root, repo_id, "working", None);
    r["flow"]["status"] = json!("stopped");
    r["flow"]["steps"] = json!([{ "name": "First", "status": "failed", "reason": "stopped" }, { "name": "Second", "status": "pending" }]);
    r["flow"]["endedAt"] = json!(1);
    r["flow"]["branch"] = json!({ "name": "run/x-pick", "target": "main", "base": "0".repeat(40), "dir": format!("{root}/{repo_id}"), "state": "stopped", "origin": "x1" });
    r
}

fn on_disk(flows: &str, id: &str) -> Option<Value> {
    std::fs::read_to_string(format!("{flows}/{id}.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
}

async fn flow_list(s: &Served) -> Vec<Value> {
    let (status, v) = call(&s.addr, "GET", "/api/flows", "").await;
    assert_eq!(status, 200, "{v}");
    v.as_array().cloned().unwrap_or_default()
}

fn find<'a>(list: &'a [Value], id: &str) -> Option<&'a Value> {
    list.iter().find(|f| f["id"] == id)
}

/// `flows.test.ts`: flows outlive the server. A gated flow on disk comes
/// back gated, one whose repo left the scan comes back failed and its
/// record says so, a repo is found by its path, a record written for
/// another root is left alone, a malformed one is skipped, dismissing
/// drops the record, and stopping the server leaves a gated record gated.
/// The flows folder's lock a dead server left is taken over.
#[tokio::test]
async fn flows_outlive_the_server() {
    let scratch = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let root = base.join("root").to_string_lossy().into_owned();
    let config = base.join("config").to_string_lossy().into_owned();
    let flows = format!("{config}/flows");
    std::fs::create_dir_all(&flows).unwrap();
    for name in ["app", "app2", "app3"] {
        let dir = format!("{root}/{name}");
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]).await;
    }
    let theirs = rec("abcdef04", "/another/root", "app", "gated", None).to_string();
    for r in [
        rec("abcdef01", &root, "app", "gated", None),
        rec("abcdef02", &root, "gone", "working", None),
        rec("abcdef03", &root, "app2", "gated", None),
        rec(
            "abcdef05",
            &root,
            "an-id-from-before",
            "gated",
            Some(format!("{root}/app3")),
        ),
        stopped_on_branch("abcdef07", &root, "app"),
    ] {
        let id = r["flow"]["id"].as_str().unwrap().to_string();
        std::fs::write(format!("{flows}/{id}.json"), r.to_string()).unwrap();
    }
    std::fs::write(format!("{flows}/abcdef04.json"), &theirs).unwrap();
    // steps that are no objects: skipped, and the server still starts
    let mut bad = rec("abcdef06", &root, "app", "working", None);
    bad["flow"]["steps"] = json!(["x", "y"]);
    std::fs::write(format!("{flows}/abcdef06.json"), bad.to_string()).unwrap();
    // the lock a server that is gone left behind
    let dead = std::process::Command::new("true").spawn().unwrap();
    let pid = dead.id();
    let _ = dead.wait_with_output();
    std::fs::write(
        format!("{flows}/owner.lock"),
        json!({ "pid": pid, "token": "gone" }).to_string(),
    )
    .unwrap();
    let s = serve_on(&root, &config, Play::Holds).await;

    // a gated flow comes back gated; one whose repo is gone comes back failed, on disk too
    let list = flow_list(&s).await;
    assert_eq!(find(&list, "abcdef01").unwrap()["status"], "gated");
    let gone = find(&list, "abcdef02").unwrap();
    assert_eq!(gone["status"], "failed");
    assert_eq!(gone["error"], "the repo is not in the scan any more");
    until("the failed record", async || {
        on_disk(&flows, "abcdef02").is_some_and(|r| r["flow"]["status"] == "failed")
    })
    .await;

    // a repo is found by its path, and a record written for another root is left alone
    let list = flow_list(&s).await;
    let by_path = find(&list, "abcdef05").unwrap();
    assert_eq!(
        (by_path["status"].as_str(), by_path["repoId"].as_str()),
        (Some("gated"), Some("app3"))
    );
    assert!(find(&list, "abcdef04").is_none());
    assert_eq!(
        std::fs::read_to_string(format!("{flows}/abcdef04.json")).unwrap(),
        theirs
    );

    // a record with a malformed step is skipped and does not stop the server
    assert!(find(&flow_list(&s).await, "abcdef06").is_none());

    // stopping and dismissing a flow drops its record
    let (_, stopped) = call(
        &s.addr,
        "POST",
        "/api/flows/resume",
        r#"{"id":"abcdef01","choice":"stop"}"#,
    )
    .await;
    assert_eq!(stopped["status"], "stopped");
    let (status, _) = call(&s.addr, "DELETE", "/api/flows?id=abcdef01", "").await;
    assert_eq!(status, 200);
    until("the record to go", async || {
        on_disk(&flows, "abcdef01").is_none()
    })
    .await;

    // pickup: a stopped branch flow answers 200 and working; the same flow again answers 409
    let post = async |id: Value| {
        call(
            &s.addr,
            "POST",
            "/api/flows/pickup",
            &json!({ "id": id }).to_string(),
        )
        .await
    };
    let (status, picked) = post(json!("abcdef07")).await;
    assert_eq!(status, 200, "{picked}");
    assert_eq!(picked["status"], "working");
    let (status, again) = post(json!("abcdef07")).await;
    assert_eq!(status, 409);
    assert_eq!(again["error"], "the flow is working, not stopped");

    // pickup: an unknown id answers 404, a flow with no branch 409, a missing id 400
    let (status, unknown) = post(json!("nope0000")).await;
    assert_eq!(status, 404);
    assert_eq!(unknown["error"], "unknown flow: nope0000");
    let (status, plain) = post(json!("abcdef03")).await;
    assert_eq!(status, 409);
    assert_eq!(plain["error"], "only a flow on a branch can be picked up");
    assert_eq!(post(json!(7)).await.0, 400);
    // a null body is a 400 too, never a 500 from reading a field off it
    let (status, bare) = call(&s.addr, "POST", "/api/flows/pickup", "null").await;
    assert_eq!(
        (status, bare["error"].as_str()),
        (400, Some("malformed body"))
    );

    // stopping the server leaves a gated record gated
    assert_eq!(
        find(&flow_list(&s).await, "abcdef03").unwrap()["status"],
        "gated"
    );
    s.state.stop().await;
    assert_eq!(
        on_disk(&flows, "abcdef03").unwrap()["flow"]["status"],
        "gated"
    );
}

/// Two step workflow files and three repos whose committed modes say one
/// thing and whose working trees say the other (`beforeAll` of
/// workflow-modes.test.ts).
async fn modes_scratch() -> (tempfile::TempDir, String, String) {
    let scratch = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let config = base.join("config").to_string_lossy().into_owned();
    let root = base.join("root").to_string_lossy().into_owned();
    std::fs::create_dir_all(format!("{config}/workflows")).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    for (name, mode) in [("graph-modes", "auto"), ("file-manual", "manual")] {
        std::fs::write(
            format!("{config}/workflows/{name}.md"),
            format!(
                "---\nblurb: test\n---\n\n## Work\nmode: {mode}\ntools: read\n\nDo the work.\n"
            ),
        )
        .unwrap();
    }
    for name in ["held", "auto", "broken"] {
        let path = format!("{root}/{name}");
        std::fs::create_dir_all(format!("{path}/.canopy")).unwrap();
        git(&path, &["init", "-q", "-b", "main"]).await;
        let modes = if name == "broken" {
            "[]".to_string()
        } else {
            json!({ "modes": {
                "graph-modes": { "Work": if name == "held" { "manual" } else { "auto" } },
                "file-manual": { "Work": "auto" },
            } })
            .to_string()
        };
        std::fs::write(format!("{path}/.canopy/workflows.json"), modes).unwrap();
        git(&path, &["add", "."]).await;
        git(&path, &["commit", "-qm", "initial modes"]).await;
        // uncommitted content tries to reverse the committed decision both ways
        if name != "broken" {
            let dirty = json!({ "modes": { "graph-modes": { "Work": if name == "held" { "auto" } else { "manual" } } } });
            std::fs::write(format!("{path}/.canopy/workflows.json"), dirty.to_string()).unwrap();
        }
    }
    std::fs::write(
        format!("{config}/triggers.json"),
        json!({ "rules": [
            { "name": "held-rule", "repo": "held", "workflow": "graph-modes", "secretEnv": "CANOPY_TRIGGER_TEST_SECRET" },
            { "name": "auto-rule", "repo": "auto", "workflow": "file-manual", "secretEnv": "CANOPY_TRIGGER_TEST_SECRET" },
        ] })
        .to_string(),
    )
    .unwrap();
    (scratch, root, config)
}

#[tokio::test]
async fn the_workflows_list_carries_each_workflows_graph_with_the_committed_modes_and_a_broken_files_error()
 {
    let (_scratch, root, config) = modes_scratch().await;
    let s = serve_on(&root, &config, Play::Ends).await;
    let graph_of = async |id: &str, name: &str| {
        let (status, list) =
            call(&s.addr, "GET", &format!("/api/repos/workflows?id={id}"), "").await;
        assert_eq!(status, 200, "{list}");
        list.as_array()
            .unwrap()
            .iter()
            .find(|e| e["workflow"]["name"] == name)
            .unwrap_or_else(|| panic!("no {name} on {id}"))["graph"]
            .clone()
    };
    // HEAD says manual even though the working tree says auto
    assert_eq!(
        graph_of("held", "graph-modes").await,
        json!({
            "steps": [{ "name": "Work", "after": [], "when": ["always"], "mode": "manual", "modeFrom": "repo", "gate": "continue", "check": null, "retries": 0, "back": "Work" }],
            "modes": { "Work": "manual" },
            "warnings": [],
        })
    );
    let auto = graph_of("auto", "file-manual").await;
    assert_eq!(
        (&auto["steps"][0]["mode"], &auto["steps"][0]["modeFrom"]),
        (&json!("auto"), &json!("repo"))
    );
    assert_eq!(auto["modes"], json!({ "Work": "auto" }));
    assert_eq!(
        graph_of("broken", "file-manual").await,
        json!({
            "steps": [{ "name": "Work", "after": [], "when": ["always"], "mode": "manual", "gate": "continue", "check": null, "retries": 0, "back": "Work" }],
            "modes": {},
            "warnings": [],
            "error": ".canopy/workflows.json must be an object",
        })
    );
}

#[tokio::test]
async fn flow_mode_uses_committed_head_and_cannot_be_loosened_by_dirty_working_tree_content() {
    let (_scratch, root, config) = modes_scratch().await;
    let s = serve_on(&root, &config, Play::Ends).await;
    let (status, flow) = call(
        &s.addr,
        "POST",
        "/api/repos/flow?id=held",
        r#"{"workflow":"graph-modes"}"#,
    )
    .await;
    assert_eq!(status, 201, "{flow}");
    assert_eq!(flow["status"], "gated");
    assert_eq!(
        flow["steps"][0],
        json!({ "name": "Work", "status": "held", "reason": "Work waits for your go" })
    );
    assert!(s.starts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn committed_auto_beats_a_dirty_manual_edit_and_an_invalid_committed_file_returns_400() {
    let (_scratch, root, config) = modes_scratch().await;
    let s = serve_on(&root, &config, Play::Ends).await;
    let (status, flow) = call(
        &s.addr,
        "POST",
        "/api/repos/flow?id=auto",
        r#"{"workflow":"graph-modes"}"#,
    )
    .await;
    assert_eq!(status, 201, "{flow}");
    let id = flow["id"].as_str().unwrap().to_string();
    until("the flow to finish", async || {
        find(&flow_list(&s).await, &id).is_some_and(|f| f["status"] == "done")
    })
    .await;
    assert_eq!(s.starts.lock().unwrap().len(), 1);
    let (status, broken) = call(
        &s.addr,
        "POST",
        "/api/repos/flow?id=broken",
        r#"{"workflow":"graph-modes"}"#,
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(
        broken,
        json!({ "error": ".canopy/workflows.json must be an object" })
    );
}

#[tokio::test]
async fn fleet_modes_resolve_per_repo_before_refusal_and_broken_files_skip_only_their_repo() {
    let (_scratch, root, config) = modes_scratch().await;
    let s = serve_on(&root, &config, Play::Ends).await;
    let (status, fleet) = call(
        &s.addr,
        "POST",
        "/api/fleet",
        r#"{"workflow":"graph-modes","ids":["held","auto","broken"]}"#,
    )
    .await;
    assert_eq!(status, 201, "{fleet}");
    let repos = fleet["repos"].as_array().unwrap();
    assert_eq!(repos[0]["repoId"], "held");
    assert_eq!(
        repos[0]["skipped"],
        "graph-modes's Work step waits for a go, made manual by the repo's .canopy/workflows.json, and no one gives one in a fleet's run"
    );
    assert_eq!(repos[1]["repoId"], "auto");
    assert!(repos[1]["flowId"].is_string());
    assert_eq!(repos[2]["repoId"], "broken");
    assert_eq!(
        repos[2]["skipped"],
        ".canopy/workflows.json must be an object"
    );
}

#[tokio::test]
async fn trigger_validation_applies_repo_modes_before_accepting_or_refusing_the_workflow() {
    let (_scratch, root, config) = modes_scratch().await;
    let s = serve_on(&root, &config, Play::Ends).await;
    let (status, body) = call(&s.addr, "GET", "/api/triggers", "").await;
    assert_eq!(status, 200, "{body}");
    let rules = body["rules"].as_array().unwrap();
    assert_eq!(rules[0]["name"], "held-rule");
    assert_eq!(
        rules[0]["problem"],
        "graph-modes's Work step waits for a go, made manual by the repo's .canopy/workflows.json, and no one gives one in a trigger's run"
    );
    assert_eq!(rules[1]["name"], "auto-rule");
    assert!(rules[1].get("problem").is_none());
}

#[tokio::test]
async fn a_malformed_repo_policy_marks_only_its_trigger_rule_and_refuses_firing_without_hiding_healthy_rules()
 {
    let (_scratch, root, config) = modes_scratch().await;
    std::fs::write(
        format!("{config}/triggers.json"),
        json!({ "rules": [
            { "name": "healthy-rule", "repo": "auto", "workflow": "file-manual", "secretEnv": "CANOPY_TRIGGER_TEST_SECRET" },
            { "name": "broken-rule", "repo": "broken", "workflow": "graph-modes", "secretEnv": "CANOPY_TRIGGER_TEST_SECRET" },
        ] })
        .to_string(),
    )
    .unwrap();
    let s = serve_on(&root, &config, Play::Ends).await;
    let (listing, body) = call(&s.addr, "GET", "/api/triggers", "").await;
    let (fire, rejection) = call(
        &s.addr,
        "POST",
        "/api/triggers/fire",
        r#"{"rule":"broken-rule","title":"Broken modes must refuse this run"}"#,
    )
    .await;
    assert_eq!(
        (listing, fire, s.starts.lock().unwrap().len()),
        (200, 400, 0)
    );
    assert_eq!(
        rejection,
        json!({ "error": ".canopy/workflows.json must be an object" })
    );
    let rules = body["rules"].as_array().unwrap();
    assert_eq!(rules[0]["name"], "healthy-rule");
    assert!(rules[0].get("problem").is_none());
    assert_eq!(
        rules[1]["problem"],
        ".canopy/workflows.json must be an object"
    );
    let (status, accepted) = call(
        &s.addr,
        "POST",
        "/api/triggers/fire",
        r#"{"rule":"healthy-rule","title":"Healthy modes still start work"}"#,
    )
    .await;
    assert_eq!(status, 201, "{accepted}");
    assert_eq!(accepted["kind"], "started");
    let deadline = Instant::now() + Duration::from_secs(5);
    while s.starts.lock().unwrap().is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(s.starts.lock().unwrap().len(), 1);
}

/// The flow the list holds once its status is done, or a panic after five
/// seconds (`done()` in the TypeScript).
async fn flow_done(s: &Served, id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (_, flows) = call(&s.addr, "GET", "/api/flows", "").await;
        if let Some(f) = flows
            .as_array()
            .and_then(|l| l.iter().find(|f| f["id"] == id && f["status"] == "done"))
        {
            return f.clone();
        }
        assert!(Instant::now() < deadline, "flow {id} did not finish");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn wildcard_schedule_fire_validates_each_committed_mode_and_starts_healthy_queue_and_pr_flows()
 {
    let (_scratch, root, config) = modes_scratch().await;
    std::fs::write(
        format!("{config}/workflows/graph-modes.md"),
        "---\nblurb: schedule flow\n---\n\n## Work\nmode: auto\ntools: read\n\nDo the work.\n\n## Docs\nmode: auto\ntools: read\n\nRead the docs.\n",
    )
    .unwrap();
    std::fs::write(
        format!("{config}/triggers.json"),
        json!({ "rules": [
            { "name": "schedule-queue", "source": "schedule", "cron": "0 5 * * 1", "repo": "*", "workflow": "graph-modes" },
            { "name": "schedule-pr", "source": "schedule", "cron": "0 5 * * 1", "repo": "*", "workflow": "graph-modes", "land": "pr" },
        ] })
        .to_string(),
    )
    .unwrap();
    let s = serve_on(&root, &config, Play::Ends).await;
    for (rule, land, pr) in [
        ("schedule-queue", "queue", false),
        ("schedule-pr", "pr", true),
    ] {
        let (status, body) = call(
            &s.addr,
            "POST",
            "/api/triggers/fire",
            &json!({ "rule": rule }).to_string(),
        )
        .await;
        assert_eq!(status, 201, "{body}");
        assert_eq!(body["kind"], "fired", "{body}");
        let event = &body["events"][0];
        assert_eq!(
            [
                &event["repoId"],
                &event["service"],
                &event["source"],
                &event["land"]
            ],
            [
                &json!("auto"),
                &json!("schedule"),
                &json!("manual"),
                &json!(land)
            ],
            "{body}"
        );
        let skipped = body["skipped"].as_array().expect("skipped repos");
        assert!(
            skipped.iter().any(|k| k["repo"] == "held"
                && k["why"]
                    .as_str()
                    .is_some_and(|w| w.contains("waits for a go"))),
            "{body}"
        );
        assert!(
            skipped
                .iter()
                .any(|k| k["repo"] == "broken"
                    && k["why"] == ".canopy/workflows.json must be an object"),
            "{body}"
        );
        let flow_id = event["flowId"].as_str().expect("a flow id").to_string();
        let flow = flow_done(&s, &flow_id).await;
        assert!(flow["branch"].is_object(), "{flow}");
        if pr {
            assert_eq!(flow["branch"]["openPr"], json!(true));
        } else {
            assert!(flow["branch"].get("openPr").is_none(), "{flow}");
        }
    }
}

/// A trigger event's resume picks its stopped flow on a branch up where it
/// stopped, through the server's own flows (`ServerWork::resume`).
#[tokio::test]
async fn a_trigger_events_resume_picks_its_stopped_branch_flow_up() {
    let scratch = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let root = base.join("root").to_string_lossy().into_owned();
    let config = base.join("config").to_string_lossy().into_owned();
    std::fs::create_dir_all(format!("{config}/flows")).unwrap();
    std::fs::create_dir_all(format!("{config}/triggers")).unwrap();
    let app = format!("{root}/app");
    std::fs::create_dir_all(&app).unwrap();
    git(&app, &["init", "-q", "-b", "main"]).await;
    let r = stopped_on_branch("abcdef07", &root, "app");
    std::fs::write(format!("{config}/flows/abcdef07.json"), r.to_string()).unwrap();
    std::fs::write(
        format!("{config}/triggers/events.json"),
        json!({ "events": [{ "id": "e1", "rule": "shop", "source": "sentry", "service": "sentry", "key": "1", "title": "boom", "note": "n", "repoId": "app", "workflow": "two", "status": "stopped", "flowId": "abcdef07", "branch": "x1", "count": 1, "firstAt": 1, "lastAt": 1, "endedAt": 1 }] })
            .to_string(),
    )
    .unwrap();
    let s = serve_on(&root, &config, Play::Holds).await;
    let (status, event) = call(&s.addr, "POST", "/api/triggers/resume", r#"{"id":"e1"}"#).await;
    assert_eq!(status, 200, "{event}");
    assert_eq!(event["status"], "working");
    assert_eq!(event["flowId"], "abcdef07");
    let list = flow_list(&s).await;
    assert_eq!(find(&list, "abcdef07").unwrap()["status"], "working");
    until("the step's run on the branch", async || {
        s.starts.lock().unwrap().contains(&app)
    })
    .await;
    s.state.stop().await;
}

#[tokio::test]
async fn a_pick_check_runs_in_the_keeper_s_own_seed_as_in_any_repo() {
    let scratch = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let root = base.join("root").to_str().unwrap().to_owned();
    let cfg = base.join("config").to_str().unwrap().to_owned();
    let record = format!("{cfg}/incubator/sp_0123456789ab");
    std::fs::create_dir_all(&record).unwrap();
    std::fs::create_dir_all(format!("{cfg}/workflows")).unwrap();
    std::fs::write(
        format!("{cfg}/workflows/pick.md"),
        "---\nblurb: check a pick\n---\n\n## Research\ncheck: @pick-check\n",
    )
    .unwrap();
    for name in ["_incubator/owned", "other"] {
        let path = format!("{root}/{name}");
        std::fs::create_dir_all(&path).unwrap();
        git(&path, &["init", "-q", "-b", "main"]).await;
        git(&path, &["commit", "-qm", "initial", "--allow-empty"]).await;
    }
    std::fs::write(
        format!("{record}/sprout.json"),
        json!({
            "id":"sp_0123456789ab","slug":"owned","title":"Owned","status":"stopped",
            "repoId":"_incubator/owned","seedPath":format!("{root}/_incubator/owned"),"root":root,
            "prepared":true,"clarified":false,"reclarify":false,"flows":[],"inputs":[],
            "spent":{"runs":0,"workMs":0},"createdAt":1,"updatedAt":1
        })
        .to_string(),
    )
    .unwrap();
    let s = serve_on(&root, &cfg, Play::Ends).await;
    // the server that keeps the incubator asks it about a pick once the
    // files pass, so the seed it keeps is no reason to refuse the flow
    for repo in ["_incubator%2Fowned", "other"] {
        let (code, body) = call(
            &s.addr,
            "POST",
            &format!("/api/repos/flow?id={repo}"),
            r#"{"workflow":"pick"}"#,
        )
        .await;
        assert_eq!(code, 201, "{repo}: {body}");
        let id = body["id"].as_str().unwrap();
        until("missing pick reported by the check", async || {
            s.state.flows.flows.get(id).is_some_and(|f| {
                f["steps"][0]["check"]["exit"] == 1
                    && f["steps"][0]["check"]["output"]
                        == ".canopy/pick.json is missing: research ends by writing it"
            })
        })
        .await;
    }
    s.state.stop().await;
}

/* ---------- verdict and judge gates on the gateway (jev.rs) ---------- */

/// A root with one repo and one seed, each with a committed notes file,
/// and two workflows: a verdict gate then a judge gate that reads the
/// notes, and a judge gate that reads `.canopy/answers.md`.
async fn gates_scratch() -> (tempfile::TempDir, String, String) {
    let scratch = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let root = base.join("root").to_str().unwrap().to_owned();
    let cfg = base.join("config").to_str().unwrap().to_owned();
    std::fs::create_dir_all(format!("{cfg}/workflows")).unwrap();
    std::fs::write(
        format!("{cfg}/workflows/gated.md"),
        "---\nblurb: two gates\n---\n\n## Build\ngate: verdict\n\nBuild it.\n\n## Review\ngate: judge\nevidence: notes.md\n\nJudge the build.\n",
    )
    .unwrap();
    std::fs::write(
        format!("{cfg}/workflows/answers.md"),
        "---\nblurb: a judge of the answers\n---\n\n## Review\ngate: judge\nevidence: .canopy/answers.md\n\nJudge it.\n",
    )
    .unwrap();
    for name in ["app", "_incubator/seed"] {
        let path = format!("{root}/{name}");
        std::fs::create_dir_all(&path).unwrap();
        git(&path, &["init", "-q", "-b", "main"]).await;
        std::fs::write(format!("{path}/notes.md"), "NOTES OF THE BUILD\n").unwrap();
        git(&path, &["add", "."]).await;
        git(&path, &["commit", "-qm", "notes"]).await;
    }
    (scratch, root, cfg)
}

/// the flow `id` once it has stopped moving: done, gated or failed
async fn flow_settled(s: &Served, id: &str) -> Value {
    let deadline = Instant::now() + SETTLE;
    loop {
        let flows = flow_list(s).await;
        if let Some(f) = find(&flows, id)
            && matches!(f["status"].as_str(), Some("done" | "gated" | "failed"))
        {
            return f.clone();
        }
        assert!(
            Instant::now() < deadline,
            "flow {id} did not settle: {flows:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn start_flow(s: &Served, repo: &str, workflow: &str) -> (u16, Value) {
    let body = json!({ "workflow": workflow }).to_string();
    let path = format!("/api/repos/flow?id={}", repo.replace('/', "%2F"));
    call(&s.addr, "POST", &path, &body).await
}

#[tokio::test]
async fn a_verdict_gate_and_a_judge_gate_ask_the_gateway_and_go_on_its_yes() {
    use crate::jev::standin::StandIn;
    let (_scratch, root, cfg) = gates_scratch().await;
    let gateway = StandIn::agreeing().await;
    let s = serve_jev(&root, &cfg, Play::Ends, Some(gateway.gateway())).await;
    let (status, ready) = call(&s.addr, "GET", "/api/verdict", "").await;
    assert_eq!((status, ready), (200, json!({ "ready": true })));

    let (status, flow) = start_flow(&s, "app", "gated").await;
    assert_eq!(status, 201, "{flow}");
    let done = flow_settled(&s, flow["id"].as_str().unwrap()).await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["steps"][0]["verdict"]["go"], true, "{done}");
    assert_eq!(
        done["steps"][0]["verdict"]["answers"]["outcome"]["choice"],
        "done"
    );
    assert_eq!(done["steps"][1]["judgment"]["go"], true, "{done}");
    assert_eq!(
        done["steps"][1]["judgment"]["answers"]["fit"],
        json!({ "choice": "meets", "probabilities": { "meets": 0.9, "partly": 0.05, "misses": 0.05 } })
    );

    // one request a gate, each with the state the TypeScript builds
    let asked = gateway.seen();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert_eq!(asked[0].questions(), ["outcome", "needsYou", "offScope"]);
    assert_eq!(
        asked[0].state(),
        canopy_core::verdict::verdict_state("done", None, Some(false))
    );
    assert_eq!(asked[1].questions(), ["fit", "evidence", "rules"]);
    let judged = asked[1].state();
    assert!(judged.contains("Judge the build."), "{judged}");
    assert!(judged.contains("NOTES OF THE BUILD"), "{judged}");
    s.state.flows.detach().await;
}

#[tokio::test]
async fn a_gate_parks_on_the_gateways_no_and_on_its_failure() {
    use crate::jev::standin::{StandIn, judged, verdict};
    let (_scratch, root, cfg) = gates_scratch().await;
    // the verdict says the step got only partly done
    let partly = StandIn::start(|_| (200, verdict("partial", 0.1, 0.1))).await;
    let s = serve_jev(&root, &cfg, Play::Ends, Some(partly.gateway())).await;
    let (_, flow) = start_flow(&s, "app", "gated").await;
    let held = flow_settled(&s, flow["id"].as_str().unwrap()).await;
    assert_eq!(held["status"], "gated", "{held}");
    assert_eq!(held["steps"][0]["verdict"]["go"], false, "{held}");
    assert_eq!(
        held["steps"][0]["reason"], "the step got only partly done",
        "{held}"
    );
    s.state.flows.detach().await;

    // the judge turns the work down: the verdict passed, the judgment holds
    let (_scratch, root, cfg) = gates_scratch().await;
    let misses = StandIn::start(|seen| {
        let body = if seen.questions()[0] == "fit" {
            judged("misses", 0.9, 0.02)
        } else {
            verdict("done", 0.03, 0.02)
        };
        (200, body)
    })
    .await;
    let s = serve_jev(&root, &cfg, Play::Ends, Some(misses.gateway())).await;
    let (_, flow) = start_flow(&s, "app", "gated").await;
    let held = flow_settled(&s, flow["id"].as_str().unwrap()).await;
    assert_eq!(held["status"], "gated", "{held}");
    assert_eq!(held["steps"][0]["status"], "passed", "{held}");
    assert_eq!(held["steps"][1]["judgment"]["go"], false, "{held}");
    assert_eq!(
        held["steps"][1]["reason"], "the judge says the work misses the intent",
        "{held}"
    );
    s.state.flows.detach().await;

    // a gateway that fails is asked three times, then the gate is the user's
    let (_scratch, root, cfg) = gates_scratch().await;
    let down = StandIn::start(|_| {
        let body = r#"{"error":{"message":"it broke","type":"internal_server_error"},"generationId":"gen_1"}"#;
        (500, body.to_string())
    })
    .await;
    let s = serve_jev(&root, &cfg, Play::Ends, Some(down.gateway())).await;
    let (_, flow) = start_flow(&s, "app", "gated").await;
    let held = flow_settled(&s, flow["id"].as_str().unwrap()).await;
    assert_eq!(held["status"], "gated", "{held}");
    assert_eq!(
        held["steps"][0]["reason"], "verdict unavailable: it broke [gen_1]",
        "{held}"
    );
    assert!(held["steps"][0].get("verdict").is_none(), "{held}");
    assert_eq!(down.seen().len(), 3);
    s.state.flows.detach().await;
}

#[tokio::test]
async fn without_a_key_a_gate_is_the_users_and_nothing_is_asked() {
    let (_scratch, root, cfg) = gates_scratch().await;
    let s = serve_on(&root, &cfg, Play::Ends).await;
    let (status, ready) = call(&s.addr, "GET", "/api/verdict", "").await;
    assert_eq!((status, ready), (200, json!({ "ready": false })));
    let (status, flow) = start_flow(&s, "app", "gated").await;
    assert_eq!(status, 201, "{flow}");
    let held = flow_settled(&s, flow["id"].as_str().unwrap()).await;
    assert_eq!(held["status"], "gated", "{held}");
    assert_eq!(
        held["steps"][0]["reason"],
        "no gateway key, so the verdict is yours"
    );
    s.state.flows.detach().await;
}

/// The Bun server hands a seed's judge the incubator's stored answers in
/// place of `.canopy/answers.md`, and so does this one. A seed canopy keeps
/// no record for reads as missing, whatever the copy in the seed says, and
/// the same file in a repo that is no seed is a file like any other.
#[tokio::test]
async fn a_seeds_judge_reads_canopys_stored_answers_not_the_seeds_copy() {
    use crate::jev::standin::StandIn;
    // stages run here with no runner, so a seed's step ends on the stand-in
    let _env = crate::keeper::testkit::env(&[("CANOPY_INCUBATOR_UNISOLATED", "1")]);
    let (_scratch, root, cfg) = gates_scratch().await;
    for name in ["app", "_incubator/seed"] {
        let dir = format!("{root}/{name}/.canopy");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(format!("{dir}/answers.md"), "THE COPY IN THE FOLDER\n").unwrap();
    }
    let gateway = StandIn::agreeing().await;
    let s = serve_jev(&root, &cfg, Play::Ends, Some(gateway.gateway())).await;
    for (repo, copied) in [("app", true), ("_incubator/seed", false)] {
        let before = gateway.seen().len();
        let (status, flow) = start_flow(&s, repo, "answers").await;
        assert_eq!(status, 201, "{repo}: {flow}");
        let done = flow_settled(&s, flow["id"].as_str().unwrap()).await;
        let asked = gateway.seen();
        assert_eq!(asked.len(), before + 1, "{repo}: {done}");
        let judged = asked[before].state();
        assert!(judged.contains("Judge it."), "{repo}: {judged}");
        assert_eq!(
            judged.contains("THE COPY IN THE FOLDER"),
            copied,
            "{repo}: {judged}"
        );
    }
    s.state.flows.detach().await;
}

mod equip;
