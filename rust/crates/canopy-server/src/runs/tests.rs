//! The run routes over a real socket: src/server/shared-runs.test.ts's
//! cases that need no workflow, and the start, answer and run log path of
//! src/server/runlog.test.ts's first case, on a stand-in driver that holds
//! a run open and on the claude driver against the stand-in `claude`.

use super::*;
use crate::app::{Setup, about, router};
use crate::gate::Gatekeeper;
use crate::gated::Gates;
use crate::people::People;
use canopy_auth::{CallerBook, CallerGate, CallersMode, OriginPolicy};
use canopy_core::claudedrive::{ClaudeDriver, ClaudeOptions};
use canopy_core::driver::{DriveExit, DriverCaps, RunCtx};
use canopy_core::runtypes::RunStatus;
use canopy_core::store::CanopyConfig;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Served {
    addr: String,
    state: Arc<AppState>,
    _root: tempfile::TempDir,
}

struct Prepared {
    root: tempfile::TempDir,
    state: Arc<AppState>,
    keeper: Arc<Gatekeeper>,
}

/// A server on a scratch root holding the repos `app` and `lib`, each a
/// git repo with one commit, with defaults for its config.
async fn prepared() -> Prepared {
    let root = tempfile::tempdir().unwrap();
    for name in ["app", "lib"] {
        let dir = root.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.to_str().unwrap();
        canopy_core::exec::git(path, &["init", "-q", "-b", "main"]).await;
        canopy_core::exec::git(
            path,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "first",
            ],
        )
        .await;
    }
    let config_dir = root.path().join("config");
    std::fs::create_dir_all(&config_dir).unwrap();
    let config_dir = config_dir.to_str().unwrap().to_string();
    let state = Arc::new(
        AppState::start(Setup {
            root: root.path().to_str().unwrap().into(),
            config_dir: config_dir.clone(),
            about: about("/r"),
            config: Box::new(|| Ok(CanopyConfig::default())),
            harnesses: Box::new(|| vec!["claude"]),
            people: Arc::new(People::new(&config_dir)),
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
    let book = CallerBook::open(root.path().join("callers.json"));
    let keeper = Arc::new(Gatekeeper {
        gate: CallerGate::new(Arc::new(book), CallersMode::Log, Arc::new(|_: &str| {})),
        policy: OriginPolicy::default(),
        beyond_loopback: false,
        loopback_wanted: false,
        people: Some(state.people.clone()),
    });
    // no kit.json, whatever the machine running the test has
    *state.runs.kit.lock().unwrap() = root
        .path()
        .join("no-kit.json")
        .to_string_lossy()
        .into_owned();
    Prepared {
        root,
        state,
        keeper,
    }
}

async fn serve() -> Served {
    let Prepared {
        root,
        state,
        keeper,
    } = prepared().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let app = router(state.clone(), keeper, root.path().to_str().unwrap());
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    Served {
        addr,
        state,
        _root: root,
    }
}

/// One request; the status and the body.
async fn call(addr: &str, method: &str, path: &str, body: &str) -> (u16, String) {
    let raw = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(raw.as_bytes()).await.unwrap();
    let mut answer = String::new();
    s.read_to_string(&mut answer).await.unwrap();
    let status = answer[9..12].parse().unwrap();
    let body = answer.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    (status, body)
}

fn json_of(body: &str) -> Value {
    serde_json::from_str(body).unwrap_or(Value::Null)
}

async fn direct_replay(state: &Arc<AppState>, id: &str) -> (u16, String) {
    let response = super::one(
        axum::extract::State(state.clone()),
        axum::extract::Path(format!("{id}/replay")),
        axum::http::Method::GET,
        axum::http::Uri::from_static("/api/runs/replay"),
    )
    .await;
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// Holds the run open, doing nothing, until it is stopped.
#[derive(Default)]
struct Holding {
    ctx: std::sync::Mutex<Option<Arc<RunCtx>>>,
}

impl RunDriver for Holding {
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
        None
    }
    fn start(&self, ctx: Arc<RunCtx>, _message: String) {
        *self.ctx.lock().unwrap() = Some(ctx);
    }
    fn say(&self, _text: String) {}
    fn stop(&self) {
        if let Some(c) = self.ctx.lock().unwrap().clone() {
            c.exited(DriveExit::default());
        }
    }
}

fn holding(s: &Served) {
    *s.state.runs.driver.lock().unwrap() = Some(Arc::new(|_h: &str| -> Arc<dyn RunDriver> {
        Arc::new(Holding::default())
    }));
}

async fn start(s: &Served, repo: &str, body: Value) -> Value {
    let (status, text) = call(
        &s.addr,
        "POST",
        &format!("/api/repos/run?id={repo}"),
        &body.to_string(),
    )
    .await;
    assert_eq!(status, 201, "{text}");
    json_of(&text)
}

async fn stop_all(s: &Served) {
    for r in s.state.runs.runner.list().into_iter().filter(Run::active) {
        let (status, _) = call(
            &s.addr,
            "POST",
            "/api/runs/stop",
            &json!({ "id": r.id }).to_string(),
        )
        .await;
        assert_eq!(status, 200);
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while s.state.runs.runner.list().iter().any(Run::active) {
        assert!(Instant::now() < deadline, "the runs did not end");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_job_and_two_chats_run_on_one_repo_at_once_each_under_a_name() {
    let s = serve().await;
    holding(&s);
    let idle = start(&s, "app", json!({"action": "chat", "note": ""})).await;
    let job = start(
        &s,
        "app",
        json!({"action": "ask", "note": "Please look at why the build is slow"}),
    )
    .await;
    let chat = start(
        &s,
        "app",
        json!({"action": "chat", "note": "tidy the imports"}),
    )
    .await;
    assert_eq!(idle["status"], "idle");
    assert!(idle.get("name").is_none());
    assert_eq!(
        (job["name"].as_str(), job["nameBy"].as_str()),
        (Some("look at why the build is slow"), Some("words"))
    );
    assert_eq!(
        (chat["name"].as_str(), chat["nameBy"].as_str()),
        (Some("tidy the imports"), Some("words"))
    );
    let (_, list) = call(&s.addr, "GET", "/api/runs", "").await;
    let ids: Vec<String> = json_of(&list)
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect();
    for r in [&idle, &job, &chat] {
        assert!(ids.contains(&r["id"].as_str().unwrap().to_string()));
    }
    stop_all(&s).await;
}

#[tokio::test]
async fn a_starts_own_name_is_kept_and_a_bad_one_is_refused() {
    let s = serve().await;
    holding(&s);
    let run = start(
        &s,
        "app",
        json!({"action": "ask", "note": "fix it", "name": "  the  login bug. "}),
    )
    .await;
    assert_eq!(
        (run["name"].as_str(), run["nameBy"].as_str()),
        (Some("the login bug"), Some("hand"))
    );
    let (status, text) = call(
        &s.addr,
        "POST",
        "/api/repos/run?id=app",
        &json!({"action": "ask", "note": "x", "name": 5}).to_string(),
    )
    .await;
    assert_eq!(
        (status, json_of(&text)["error"].as_str()),
        (400, Some("name must be text"))
    );
    stop_all(&s).await;
}

#[tokio::test]
async fn post_api_runs_name_renames_a_live_run_and_refuses_the_rest() {
    let s = serve().await;
    holding(&s);
    let run = start(&s, "app", json!({"action": "chat", "note": ""})).await;
    let id = run["id"].as_str().unwrap();
    let (status, text) = call(
        &s.addr,
        "POST",
        "/api/runs/name",
        &json!({"id": id, "name": "  release  notes. "}).to_string(),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(
        (
            json_of(&text)["name"].as_str(),
            json_of(&text)["nameBy"].as_str()
        ),
        (Some("release notes"), Some("hand"))
    );
    let (status, text) = call(
        &s.addr,
        "POST",
        "/api/runs/name",
        &json!({"id": id, "name": " ** "}).to_string(),
    )
    .await;
    assert_eq!(
        (status, json_of(&text)["error"].as_str()),
        (409, Some("write a name first"))
    );
    let (status, _) = call(
        &s.addr,
        "POST",
        "/api/runs/name",
        &json!({"id": "nope", "name": "x"}).to_string(),
    )
    .await;
    assert_eq!(status, 404);
    let (status, _) = call(
        &s.addr,
        "POST",
        "/api/runs/name",
        &json!({"id": id}).to_string(),
    )
    .await;
    assert_eq!(status, 400);
    stop_all(&s).await;
    let (status, text) = call(
        &s.addr,
        "POST",
        "/api/runs/name",
        &json!({"id": id, "name": "late"}).to_string(),
    )
    .await;
    assert_eq!(
        (status, json_of(&text)["error"].as_str()),
        (409, Some("the run has ended"))
    );
}

#[tokio::test]
async fn the_checkout_is_full_at_the_cap_and_another_repos_is_not() {
    let s = serve().await;
    holding(&s);
    // the landing queue keeps its records here, so what it answers turns on
    // the runs alone
    crate::landing::keep_records(s.state.landing.clone(), s.state.config_dir.clone()).await;
    let (status, _) = call(&s.addr, "GET", "/api/landing", "").await;
    assert_eq!(status, 200);
    for n in 0..canopy_core::runner::CHECKOUT_RUNS_PER_REPO {
        start(
            &s,
            "app",
            json!({"action": "ask", "note": format!("job {n}")}),
        )
        .await;
    }
    let (status, text) = call(
        &s.addr,
        "POST",
        "/api/repos/run?id=app",
        &json!({"action": "ask", "note": "one more"}).to_string(),
    )
    .await;
    assert_eq!(status, 409);
    assert_eq!(
        json_of(&text)["error"].as_str(),
        Some(
            canopy_core::actions::checkout_full("app", canopy_core::runner::CHECKOUT_RUNS_PER_REPO)
                .as_str()
        )
    );
    start(&s, "lib", json!({"action": "ask", "note": "elsewhere"})).await;
    // the live collisions of runs sharing a checkout are this port's too
    let (status, text) = call(&s.addr, "GET", "/api/landing", "").await;
    assert_eq!(status, 200);
    assert_eq!(json_of(&text)["collisions"], json!([]));
    stop_all(&s).await;
}

#[tokio::test]
async fn a_start_this_port_cannot_make_answers_501_and_the_rest_refuse_as_the_bun_server_does() {
    let s = serve().await;
    holding(&s);
    let cases = [
        (
            json!({"action": "compare", "note": "x"}),
            400,
            "unknown action",
        ),
        (
            json!({"action": "ask", "note": "x", "branch": "yes"}),
            400,
            "branch must be true or false",
        ),
        (
            json!({"action": "ask", "note": "x", "times": 2}),
            400,
            "group settings require branch: true",
        ),
        (
            json!({"action": "ask", "note": "x", "priority": "high"}),
            400,
            "priority must be interactive, normal or low",
        ),
        (
            json!({"action": "ask", "note": "x", "pr": true, "branch": false}),
            400,
            "only a run on a branch of its own can open a PR",
        ),
        (
            json!({"action": "ask", "note": "   "}),
            500,
            "write what the agent should do first",
        ),
        (
            json!({"action": "ask", "note": "x", "loadout": "docs"}),
            400,
            "no loadout named docs; kit.json has none",
        ),
        // no coordinator runner is set up here, so none starts
        (
            json!({"action": "coordinate", "note": "x"}),
            409,
            crate::coordrunner::COORD_REFUSAL,
        ),
        (
            json!({"action": "coordinate", "note": "x", "branch": true}),
            400,
            "a coordinator works on no branch; each of its tasks gets one",
        ),
    ];
    for (body, status, error) in cases {
        let (got, text) = call(&s.addr, "POST", "/api/repos/run?id=app", &body.to_string()).await;
        assert_eq!(
            (got, json_of(&text)["error"].as_str()),
            (status, Some(error)),
            "{body}"
        );
    }
    // nothing was written for a start this port declined
    assert!(!std::path::Path::new(&format!("{}/work", s.state.config_dir)).exists());
    let (got, text) = call(
        &s.addr,
        "POST",
        "/api/repos/run?id=nope",
        &json!({"action": "ask", "note": "x"}).to_string(),
    )
    .await;
    assert_eq!(
        (got, json_of(&text)["error"].as_str()),
        (404, Some("unknown repo: nope"))
    );
    assert!(s.state.runs.runner.list().is_empty());
    // a branch run, a propose run (on a branch by default) and a low
    // priority run start, the capacity hub saying go
    for body in [
        // A bare issue reference in a repo without a GitHub remote stays a normal note.
        json!({"action": "ask", "note": "#12 fix it", "branch": true, "devTask":true}),
        json!({"action": "propose", "note": "x"}),
        json!({"action": "ask", "note": "x", "priority": "low"}),
    ] {
        let run = start(&s, "app", body.clone()).await;
        assert_eq!(run["status"], json!("working"), "{body}");
        if body["devTask"] == true {
            let id = run["id"].as_str().unwrap();
            tokio::time::timeout(Duration::from_secs(8), async {
                loop {
                    if let Some(now) = s.state.runs.runner.get(id)
                        && now.steps.iter().any(|step| {
                            step.text.as_deref()
                                == Some(
                                    "the dev task did not start: tasks need tmux on this backend",
                                )
                        })
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("the dev task failure is recorded without failing the branch run");
        }
    }
    let runs = s.state.runs.runner.list();
    assert_eq!(runs.iter().filter(|r| r.branch.is_some()).count(), 2);
    assert_eq!(
        runs.iter()
            .filter(|r| r.priority.as_deref() == Some("low"))
            .count(),
        1
    );
    stop_all(&s).await;
}

#[tokio::test]
async fn the_steering_routes_refuse_as_the_bun_server_does() {
    let s = serve().await;
    holding(&s);
    let cases = [
        ("/api/runs/stop", json!({}), 400, "missing run id"),
        (
            "/api/runs/stop",
            json!({"id": "nope"}),
            500,
            "unknown run: nope",
        ),
        (
            "/api/runs/say",
            json!({"id": "nope", "text": "x"}),
            404,
            "no such run",
        ),
        (
            "/api/runs/say",
            json!({"text": "x"}),
            400,
            "missing run id or text",
        ),
        (
            "/api/runs/interrupt",
            json!({"id": "nope"}),
            404,
            "no such run",
        ),
        (
            "/api/runs/interrupt",
            json!({"id": "x", "text": 5}),
            400,
            "a run id, and text to go next if any",
        ),
        (
            "/api/runs/model",
            json!({"id": "nope", "model": "x"}),
            404,
            "no such run",
        ),
        (
            "/api/runs/answer",
            json!({"id": "nope"}),
            400,
            "malformed answer",
        ),
        (
            "/api/runs/answer",
            json!({"id": "nope", "promptId": "p1", "answer": {"kind": "allow"}}),
            404,
            "no such run",
        ),
        (
            "/api/runs/side",
            json!({"id": "nope", "text": "x"}),
            404,
            "no such run",
        ),
        (
            "/api/runs/child",
            json!({"note": "x"}),
            400,
            "name the parent run",
        ),
    ];
    for (path, body, status, error) in cases {
        let (got, text) = call(&s.addr, "POST", path, &body.to_string()).await;
        assert_eq!(
            (got, json_of(&text)["error"].as_str()),
            (status, Some(error)),
            "{path} {body}"
        );
    }
    let (got, text) = call(&s.addr, "POST", "/api/runs/stop", "[1]").await;
    assert_eq!(
        (got, json_of(&text)["error"].as_str()),
        (400, Some("malformed body"))
    );
    let (got, text) = call(&s.addr, "POST", "/api/runs/fork", "{}").await;
    assert_eq!(
        (got, json_of(&text)["error"].as_str()),
        (400, Some("run must be a run id"))
    );
}

/// One request whose body is a file; the status, the head and the body.
async fn send_file(addr: &str, path: &str, body: &[u8]) -> (u16, String) {
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: image/png\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(head.as_bytes()).await.unwrap();
    s.write_all(body).await.unwrap();
    let mut answer = String::new();
    s.read_to_string(&mut answer).await.unwrap();
    let body = answer.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    (answer[9..12].parse().unwrap(), body)
}

#[tokio::test]
async fn a_file_for_a_message_is_kept_named_and_read_back_by_its_own_run() {
    let s = serve().await;
    holding(&s);
    let run = start(&s, "app", json!({"action": "chat", "note": "hello"})).await;
    let id = run["id"].as_str().unwrap().to_string();
    let path = format!("/api/runs/file?id={id}&name=IMG%202041.png");
    let (status, text) = send_file(&s.addr, &path, b"a picture").await;
    assert_eq!(status, 201, "{text}");
    let saved = json_of(&text);
    let name = saved["name"].as_str().unwrap();
    assert!(name.starts_with(&format!("{id}-")) && name.ends_with("-IMG-2041.png"));
    let at = canopy_core::attach::attach_path_in(&s.state.config_dir, name);
    assert_eq!(
        saved["text"],
        json!(canopy_core::attach::attach_text(&at)),
        "a message names it as a person would at the terminal"
    );
    assert_eq!(std::fs::read(&at).unwrap(), b"a picture");
    let back = format!("/api/runs/file?id={id}&name={name}");
    assert_eq!(
        call(&s.addr, "GET", &back, "").await,
        (200, "a picture".into())
    );

    let refusals = [
        (
            "POST",
            "id=nope&name=a.png".to_string(),
            "x",
            404,
            "no such run",
        ),
        (
            "POST",
            format!("id={id}&name=a.png"),
            "",
            400,
            "the file is empty",
        ),
        (
            "GET",
            format!("id=other&name={name}"),
            "",
            404,
            "no file by that name",
        ),
        (
            "GET",
            format!("id={id}&name=../config.json"),
            "",
            404,
            "no file by that name",
        ),
        (
            "GET",
            format!("id={id}&name={id}-17-gone.png"),
            "",
            404,
            "that file is gone: canopy keeps one for a week",
        ),
    ];
    for (method, query, body, status, error) in refusals {
        let (got, text) = call(&s.addr, method, &format!("/api/runs/file?{query}"), body).await;
        assert_eq!(
            (got, json_of(&text)["error"].as_str()),
            (status, Some(error)),
            "{method} {query}"
        );
    }
    stop_all(&s).await;
}

#[tokio::test]
async fn a_file_for_a_chats_first_message_is_kept_before_there_is_a_run() {
    let s = serve().await;
    let (status, text) = send_file(&s.addr, "/api/repos/file?id=app&name=a.png", b"one").await;
    assert_eq!(status, 201, "{text}");
    let name = json_of(&text)["name"].as_str().unwrap().to_string();
    assert!(
        name.starts_with("new-") && name.ends_with("-a.png"),
        "{name}"
    );
    assert_eq!(
        call(
            &s.addr,
            "GET",
            &format!("/api/runs/file?id=new&name={name}"),
            ""
        )
        .await,
        (200, "one".into())
    );
    let (status, text) = send_file(&s.addr, "/api/repos/file?id=nope&name=a.png", b"one").await;
    assert_eq!(
        (status, json_of(&text)["error"].as_str()),
        (404, Some("unknown repo: nope"))
    );
}

/// The claude driver against the stand-in, the way the server makes it.
fn fake_claude(s: &Served, mode: &'static str, log: String) {
    let fake = format!(
        "{}/../../../src/core/testdata/fake-claude.ts",
        env!("CARGO_MANIFEST_DIR")
    );
    let bun = canopy_core::exec::which("bun").unwrap_or_else(|| "/usr/local/bin/bun".into());
    *s.state.runs.driver.lock().unwrap() = Some(Arc::new(move |_h: &str| -> Arc<dyn RunDriver> {
        Arc::new(ClaudeDriver::new(ClaudeOptions {
            command: Some(vec![bun.clone(), fake.clone()]),
            base_env: Some(vec![
                ("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into()),
                ("HOME".into(), std::env::var("HOME").unwrap_or_default()),
                ("FAKE_CLAUDE_MODE".into(), mode.into()),
                ("FAKE_CLAUDE_LOG".into(), log.clone()),
            ]),
            ..Default::default()
        }))
    }));
}

async fn wait_for(s: &Served, id: &str, pred: impl Fn(&Value) -> bool, what: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (_, text) = call(&s.addr, "GET", &format!("/api/runs/{id}"), "").await;
        let run = json_of(&text);
        if pred(&run) {
            return run;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}: {run}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

#[tokio::test]
async fn live_memory_the_kept_list_export_and_validation() {
    let s = serve().await;
    let log = s
        ._root
        .path()
        .join("fake.log")
        .to_string_lossy()
        .into_owned();
    fake_claude(&s, "job", log.clone());
    let mut frames = s.state.events.subscribe();
    let run = start(&s, "app", json!({"action": "ask", "note": "do the thing"})).await;
    let id = run["id"].as_str().unwrap().to_string();
    wait_for(&s, &id, |r| r["status"] == "waiting", "the prompt").await;
    let (status, _) = call(
        &s.addr,
        "POST",
        "/api/runs/answer",
        &json!({"id": id, "promptId": "p9", "answer": {"kind": "allow"}}).to_string(),
    )
    .await;
    assert_eq!(status, 404);
    let (status, text) = call(
        &s.addr,
        "POST",
        "/api/runs/answer",
        &json!({"id": id, "promptId": "p1", "answer": {"kind": "approve", "auto": false}})
            .to_string(),
    )
    .await;
    assert_eq!(
        (status, json_of(&text)["error"].as_str()),
        (400, Some("only a plan is approved"))
    );
    let (status, _) = call(
        &s.addr,
        "POST",
        "/api/runs/answer",
        &json!({"id": id, "promptId": "p1", "answer": {"kind": "allow"}}).to_string(),
    )
    .await;
    assert_eq!(status, 200);
    let done = wait_for(&s, &id, |r| r["status"] == "done", "the end").await;
    assert_eq!(done["result"]["text"], format!("env:{id}").as_str());
    // A wire alone already appears as stopped. Wait for the final record before dismissing.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (_, text) = call(&s.addr, "GET", "/api/runs?kept=1", "").await;
        if json_of(&text).as_array().is_some_and(|a| {
            a.iter()
                .any(|h| h["id"] == id.as_str() && h["status"] == "done")
        }) {
            break;
        }
        assert!(Instant::now() < deadline, "the run was not kept");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (status, text) = call(&s.addr, "GET", &format!("/api/runs/{id}/export"), "").await;
    assert_eq!(status, 200);
    assert!(text.starts_with("# ask in app"), "{text}");
    let (status, _) = call(&s.addr, "GET", "/api/runs/no.pe", "").await;
    assert_eq!(status, 404);
    let (status, _) = call(&s.addr, "GET", &format!("/api/runs/{id}/replay"), "").await;
    assert_eq!(status, 200);
    let (_, text) = call(&s.addr, "GET", &format!("/api/runs/{id}/replay"), "").await;
    assert_eq!(json_of(&text)["source"], "record");
    let (status, text) = call(&s.addr, "POST", "/api/runs/prune", "").await;
    assert_eq!((status, json_of(&text)["kept"].as_u64()), (200, Some(1)));
    // every change went down the stream as a run frame, the end among them
    let mut ended = false;
    while let Ok(f) = frames.try_recv() {
        let v = json_of(&f);
        if v["type"] == "run" && v["run"]["id"] == id.as_str() && v["run"]["status"] == "done" {
            ended = true;
        }
    }
    assert!(ended);
    let (status, _) = call(&s.addr, "DELETE", &format!("/api/runs?id={id}"), "").await;
    assert_eq!(status, 200);
    assert!(s.state.runs.runner.get(&id).is_none());
    let (status, text) = call(&s.addr, "GET", &format!("/api/runs/{id}"), "").await;
    assert_eq!(
        (status, json_of(&text)["kept"].as_bool()),
        (200, Some(true))
    );
}

fn saved_replay_run(id: &str) -> Run {
    Run {
        id: id.into(),
        repo_id: "app".into(),
        action: "ask".into(),
        verb: "Ask".into(),
        progress: "".into(),
        expects_change: false,
        chat: false,
        harness: "claude".into(),
        agent_settings: None,
        note: "".into(),
        status: RunStatus::Done,
        started_at: 1_000,
        steps: vec![],
        prompt: None,
        by: None,
        who: None,
        parent: None,
        depth: None,
        canopy_tools: false,
        add_dirs: None,
        equip: None,
        unattended: false,
        group: None,
        priority: None,
        fork_of: None,
        side_of: None,
        name: None,
        name_by: None,
        workspace: None,
        also_in: None,
        flow_step: None,
        branch: None,
        session: None,
        proposal: None,
        proposal_state: None,
        todos: None,
        result: None,
        error: None,
        ended_at: Some(2_000),
        limited: None,
        outcome: None,
        stall: None,
        away: None,
        away_why: None,
        kept: false,
        held: false,
        tasks: None,
        next_card: None,
    }
}

#[tokio::test]
async fn saved_wire_replay_redacts_current_secrets_and_refuses_missing_wire() {
    let Prepared {
        root: _root,
        state,
        keeper: _keeper,
    } = prepared().await;
    let id = "fixture1";
    let folder = std::path::Path::new(&state.runs.dir).join(id);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("run.json"),
        format!(
            "{}\n",
            serde_json::to_string(&saved_replay_run(id)).unwrap()
        ),
    )
    .unwrap();
    let home = std::env::var("HOME").expect("tests need HOME for the saved secret fixture");
    let fixture = include_str!("replay-fixture.jsonl").replace("SECRET_VALUE", &home);
    std::fs::write(folder.join("wire.jsonl"), fixture).unwrap();
    std::fs::write(
        std::path::Path::new(&state.config_dir).join("secrets-applied.json"),
        r#"{"fixture":{"HOME":"stamp"}}"#,
    )
    .unwrap();

    let (status, text) = direct_replay(&state, id).await;
    assert_eq!(status, 200, "{text}");
    let replay = json_of(&text);
    assert_eq!(replay["source"], "wire");
    assert!(text.contains("<redacted:HOME>"), "{text}");
    assert!(!text.contains(&home), "{text}");
    assert_eq!(
        replay["steps"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|step| step["text"].as_str())
            .collect::<Vec<_>>(),
        vec!["hello", "the secret is <redacted:HOME>"]
    );
    assert_eq!(replay["steps"][2]["tool"]["title"], "echo <redacted:HOME>");
    assert_eq!(replay["steps"][2]["tool"]["output"], "<redacted:HOME>");

    std::fs::write(
        std::path::Path::new(&state.config_dir).join("secrets-applied.json"),
        "not json",
    )
    .unwrap();
    let (status, text) = direct_replay(&state, id).await;
    assert_eq!(
        (status, json_of(&text)["error"].as_str()),
        (503, Some("current transcript secrets are unavailable"))
    );

    let missing = "fixture-missing";
    let missing_folder = std::path::Path::new(&state.runs.dir).join(missing);
    std::fs::create_dir_all(&missing_folder).unwrap();
    std::fs::write(
        missing_folder.join("run.json"),
        format!(
            "{}\n",
            serde_json::to_string(&saved_replay_run(missing)).unwrap()
        ),
    )
    .unwrap();
    let (status, text) = direct_replay(&state, missing).await;
    assert_eq!(
        (status, json_of(&text)["error"].as_str()),
        (404, Some("no wire is kept for that run"))
    );
}

mod defaults;
mod fork;
mod loadout;
mod remember;
mod tools;
