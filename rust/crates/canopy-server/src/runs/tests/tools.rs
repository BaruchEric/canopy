//! src/server/runtools-route.test.ts: a run's canopy tools over the API
//! (FR-038), as the agent's own Bash could reach them. Real HTTP on a server
//! whose gate enforces, with the token read out of the run's mcp.json,
//! against a scratch repo and a driver that holds the run open until the
//! test ends it. Every check here is a handler's, since the MCP server is no
//! boundary: the agent can read the file and call the API.
//!
//! Each case has a server of its own. Two cases of the file are not here:
//! the wake a run's token leaves (`POST /api/ranger/wakes` is not in this
//! port) and typing into a shell (`terms.rs` has its own tests).

use super::*;
use canopy_auth::MintOpts;
use canopy_core::runtypes::RunResult;
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;

/// What the stand-in drivers saw, by run id.
#[derive(Default)]
pub(super) struct Seen {
    pub(super) starts: std::sync::Mutex<HashMap<String, (Arc<RunCtx>, String)>>,
    steered: std::sync::Mutex<HashMap<String, Vec<String>>>,
    interrupts: std::sync::Mutex<HashMap<String, u32>>,
}

/// Holds a run open until `end` finishes it.
struct Held {
    harness: &'static str,
    seen: Arc<Seen>,
    ctx: std::sync::Mutex<Option<Arc<RunCtx>>>,
}

impl Held {
    fn id(&self) -> String {
        self.ctx
            .lock()
            .unwrap()
            .as_ref()
            .map(|c| c.run().id)
            .unwrap_or_default()
    }
}

impl RunDriver for Held {
    fn harness(&self) -> &'static str {
        self.harness
    }
    fn label(&self) -> &'static str {
        "fake"
    }
    fn caps(&self) -> DriverCaps {
        DriverCaps {
            steer: true,
            interrupt: true,
            ..Default::default()
        }
    }
    fn check(&self) -> Option<String> {
        None
    }
    fn start(&self, ctx: Arc<RunCtx>, message: String) {
        *self.ctx.lock().unwrap() = Some(ctx.clone());
        let id = ctx.run().id;
        self.seen.starts.lock().unwrap().insert(id, (ctx, message));
    }
    fn say(&self, _text: String) {}
    fn steer(&self, text: &str) -> bool {
        let mut all = self.seen.steered.lock().unwrap();
        all.entry(self.id()).or_default().push(text.to_string());
        true
    }
    fn interrupt(&self) -> bool {
        *self
            .seen
            .interrupts
            .lock()
            .unwrap()
            .entry(self.id())
            .or_default() += 1;
        true
    }
    fn stop(&self) {
        if let Some(c) = self.ctx.lock().unwrap().clone() {
            c.exited(DriveExit::default());
        }
    }
}

pub(super) struct Tooled {
    pub(super) s: Served,
    pub(super) seen: Arc<Seen>,
    pub(super) cli: String,
    pub(super) page: String,
    ranger: String,
}

/// A server whose gate enforces, with a token for the CLI, the page and the
/// ranger, and what a restart must clear: a token and a file a run left.
async fn serve_tools() -> Tooled {
    serve_with(prepared().await).await
}

/// `serve_tools` on a server a case prepared itself.
pub(super) async fn serve_with(prepared: Prepared) -> Tooled {
    let Prepared { root, state, .. } = prepared;
    let book = Arc::new(CallerBook::open(root.path().join("callers.json")));
    let cli = book
        .mint(CallerKind::Cli, MintOpts::label("cli test"))
        .token;
    let page = book
        .mint(CallerKind::Page, MintOpts::label("page test"))
        .token;
    let ranger = book
        .mint(CallerKind::Ranger, MintOpts::label("ranger test"))
        .token;
    book.mint(CallerKind::Run, MintOpts::label("run app").run("dead1234"));
    let dir = format!("{}/run-tools", state.config_dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(format!("{dir}/dead1234.mcp.json"), "{}").unwrap();
    let keeper = Arc::new(Gatekeeper {
        gate: Gatekeeper::with_roster(
            CallerGate::new(book.clone(), CallersMode::Enforce, Arc::new(|_: &str| {})),
            state.people.clone(),
        ),
        policy: OriginPolicy::default(),
        beyond_loopback: false,
        loopback_wanted: false,
        people: Some(state.people.clone()),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    // as main.rs does once it is bound
    state.runs.tools.attach(book, &format!("http://{addr}"));
    state.runs.tools.sweep();
    // the flows lock, which the work and landing routes wait on
    assert!(state.keep_flows().await);
    let app = router(state.clone(), keeper, root.path().to_str().unwrap());
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let seen: Arc<Seen> = Arc::default();
    let given = seen.clone();
    *state.runs.driver.lock().unwrap() = Some(Arc::new(move |h: &str| -> Arc<dyn RunDriver> {
        Arc::new(Held {
            harness: match h {
                "codex" => "codex",
                "agy" => "agy",
                _ => "claude",
            },
            seen: given.clone(),
            ctx: std::sync::Mutex::new(None),
        })
    }));
    Tooled {
        s: Served {
            addr,
            state,
            _root: root,
        },
        seen,
        cli,
        page,
        ranger,
    }
}

/// One request with a caller's token, or with none.
pub(super) async fn req(
    addr: &str,
    method: &str,
    path: &str,
    body: &str,
    token: Option<&str>,
) -> (u16, String) {
    let auth = token
        .map(|t| format!("X-Canopy-Token: {t}\r\n"))
        .unwrap_or_default();
    let raw = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(raw.as_bytes()).await.unwrap();
    let mut answer = String::new();
    let _ = s.read_to_string(&mut answer).await;
    let status = answer.get(9..12).and_then(|c| c.parse().ok()).unwrap_or(0);
    let body = answer.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    (status, body)
}

impl Tooled {
    pub(super) async fn post(&self, path: &str, body: Value, token: &str) -> (u16, String) {
        req(&self.s.addr, "POST", path, &body.to_string(), Some(token)).await
    }

    pub(super) async fn get(&self, path: &str, token: &str) -> (u16, String) {
        req(&self.s.addr, "GET", path, "", Some(token)).await
    }

    /// A start that must go through, as the CLI.
    pub(super) async fn started(&self, path: &str, body: Value, token: &str) -> Value {
        let (status, text) = self.post(path, body, token).await;
        assert_eq!(status, 201, "start: {text}");
        json_of(&text)
    }

    async fn start_tools(&self, over: Value) -> Value {
        let mut body =
            json!({ "action": "ask", "note": "work", "branch": true, "canopyTools": true });
        for (k, v) in over.as_object().into_iter().flatten() {
            body[k.as_str()] = v.clone();
        }
        self.started("/api/repos/run?id=app", body, &self.cli).await
    }

    pub(super) fn file_of(&self, id: &str) -> String {
        format!("{}/run-tools/{id}.mcp.json", self.s.state.config_dir)
    }

    fn token_of(&self, id: &str) -> String {
        let held = json_of(&std::fs::read_to_string(self.file_of(id)).unwrap());
        held["mcpServers"]["canopy"]["env"]["CANOPY_TOKEN"]
            .as_str()
            .unwrap()
            .to_string()
    }

    pub(super) async fn run_of(&self, id: &str) -> Value {
        let (_, text) = self.get("/api/runs", &self.cli).await;
        json_of(&text)
            .as_array()
            .and_then(|runs| runs.iter().find(|r| r["id"] == id).cloned())
            .unwrap_or(Value::Null)
    }

    pub(super) async fn driver_of(&self, id: &str) -> (Arc<RunCtx>, String) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(got) = self.seen.starts.lock().unwrap().get(id).cloned() {
                return got;
            }
            assert!(
                Instant::now() < deadline,
                "gave up waiting for run {id} to reach the driver"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Ends a held run and waits for canopy to see it.
    pub(super) async fn end(&self, id: &str) {
        let (ctx, _) = self.driver_of(id).await;
        ctx.result(
            RunResult {
                text: "done".into(),
                duration_ms: 1.0,
                turns: 1.0,
                ..Default::default()
            },
            None,
        );
        ctx.exited(DriveExit {
            code: Some(0),
            ..Default::default()
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let r = self.run_of(id).await;
            if !r.is_null() && r["status"] != "working" && r["branch"]["state"] != "working" {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "gave up waiting for run {id} to end"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub(super) async fn gone(&self, file: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while std::path::Path::new(file).exists() {
            assert!(
                Instant::now() < deadline,
                "gave up waiting for {file} to go"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub(super) async fn run_callers(&self) -> Vec<Value> {
        let (_, text) = self.get("/api/auth", &self.cli).await;
        json_of(&text)["callers"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|c| c["kind"] == "run")
            .collect()
    }

    pub(super) async fn stop(&self) {
        for r in self
            .s
            .state
            .runs
            .runner
            .list()
            .into_iter()
            .filter(Run::active)
        {
            let _ = self
                .post("/api/runs/stop", json!({ "id": r.id }), &self.cli)
                .await;
        }
    }
}

fn mode_of(path: &str) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

// the file and the token

#[tokio::test]
async fn a_restart_dropped_what_a_dead_run_left() {
    let t = serve_tools().await;
    assert!(!std::path::Path::new(&t.file_of("dead1234")).exists());
    assert!(t.run_callers().await.is_empty());
}

#[tokio::test]
async fn off_by_default_a_plain_run_has_no_file_no_token_and_no_flag() {
    let t = serve_tools().await;
    let run = t
        .started(
            "/api/repos/run?id=app",
            json!({ "action": "ask", "note": "plain", "branch": true }),
            &t.cli,
        )
        .await;
    let id = run["id"].as_str().unwrap();
    assert!(run.get("canopyTools").is_none());
    assert!(!std::path::Path::new(&t.file_of(id)).exists());
    let (ctx, first) = t.driver_of(id).await;
    assert!(ctx.spec.mcp_config.is_none());
    assert!(!first.contains("You hold canopy's tools"));
    t.end(id).await;
}

#[tokio::test]
async fn the_toggle_mints_0600_in_a_0700_folder_the_token_in_the_file_and_not_the_agents_env_the_end_takes_both()
 {
    let t = serve_tools().await;
    let run = t.start_tools(json!({})).await;
    let id = run["id"].as_str().unwrap();
    assert_eq!(run["canopyTools"], true);
    let file = t.file_of(id);
    assert_eq!(mode_of(&file), 0o600);
    assert_eq!(
        mode_of(&format!("{}/run-tools", t.s.state.config_dir)),
        0o700
    );
    let token = t.token_of(id);
    assert!(token.starts_with("cnp_run_"));
    let (ctx, first) = t.driver_of(id).await;
    assert_eq!(ctx.spec.mcp_config.as_deref(), Some(file.as_str()));
    let args = &ctx.spec.mcp_server.as_ref().unwrap().args;
    assert_eq!(
        args[args.len() - 2..],
        ["--run-config".to_string(), file.clone()]
    );
    assert!(!format!("{:?}", ctx.spec).contains(&token));
    assert!(first.contains("You hold canopy's tools"));
    assert!(
        ctx.env
            .iter()
            .all(|(k, v)| k != "CANOPY_TOKEN" && *v != token)
    );
    let held = json_of(&std::fs::read_to_string(&file).unwrap());
    assert_eq!(
        held["mcpServers"]["canopy"]["command"],
        crate::runtools::canopy_mcp_command().command.as_str()
    );
    assert_eq!(held["mcpServers"]["canopy"]["env"]["CANOPY_RUN"], id);
    assert_eq!(
        held["mcpServers"]["canopy"]["env"]["CANOPY_API"],
        format!("http://{}", t.s.addr).as_str()
    );
    assert_eq!(t.get("/api/auth", &token).await.0, 200);
    t.end(id).await;
    t.gone(&file).await;
    let (_, after) = t.get("/api/auth", &token).await;
    assert_eq!(json_of(&after)["you"], "none");
}

#[tokio::test]
async fn a_start_that_fails_leaves_neither_token_nor_file() {
    let t = serve_tools().await;
    let held = || {
        let mut names: Vec<String> =
            std::fs::read_dir(format!("{}/run-tools", t.s.state.config_dir))
                .map(|d| {
                    d.flatten()
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
        names.sort();
        names
    };
    let before = held();
    let (status, _) = t
        .post(
            "/api/repos/run?id=app",
            json!({ "action": "ask", "note": "", "branch": true, "canopyTools": true }),
            &t.cli,
        )
        .await;
    assert_eq!(status, 400);
    assert_eq!(held(), before);
    assert!(t.run_callers().await.is_empty());
}

#[tokio::test]
async fn a_group_and_a_coordinator_say_why_they_cannot_have_them_and_the_field_is_a_boolean() {
    let t = serve_tools().await;
    for body in [
        json!({ "action": "ask", "note": "x", "branch": true, "times": 2, "canopyTools": true }),
        json!({ "action": "coordinate", "note": "x", "canopyTools": true }),
        json!({ "action": "ask", "note": "x", "canopyTools": "yes" }),
    ] {
        let (status, text) = t.post("/api/repos/run?id=app", body.clone(), &t.cli).await;
        assert_eq!(status, 400, "{body}: {text}");
    }
}

// what a run's token reaches

#[tokio::test]
async fn its_lane_reads_and_nothing_that_lands_pushes_answers_stops_or_configures() {
    let t = serve_tools().await;
    let run = t.start_tools(json!({})).await;
    let id = run["id"].as_str().unwrap();
    let token = t.token_of(id);
    for p in ["/api/tree", "/api/runs", "/api/landing", "/api/auth"] {
        assert_eq!((p, t.get(p, &token).await.0), (p, 200));
    }
    // main.rs starts the health checks, which this scratch server has none
    // of: the gate lets the read through to a route with nothing to answer
    assert_eq!(t.get("/api/health", &token).await.0, 503);
    for (p, body) in [
        ("/api/landing/land", json!({ "run": id })),
        ("/api/prs/open", json!({ "run": id })),
        ("/api/runs/stop", json!({ "id": id })),
        ("/api/runs/answer", json!({ "id": id })),
        ("/api/runs/fork", json!({ "run": id })),
        (
            "/api/repos/run?id=app",
            json!({ "action": "ask", "note": "x" }),
        ),
        ("/api/repos/push?id=app", json!({})),
        ("/api/agents/profile", json!({})),
        ("/api/coordinator/plan", json!({})),
        ("/api/work/close", json!({})),
        ("/api/auth/approve", json!({ "id": "x" })),
    ] {
        assert_eq!((p, t.post(p, body, &token).await.0), (p, 403));
    }
    assert_eq!(t.get("/api/events", &token).await.0, 403);
    let wakes = req(
        &t.s.addr,
        "DELETE",
        "/api/ranger/wakes?id=00000000",
        "",
        Some(&token),
    )
    .await;
    assert_eq!(wakes.0, 403);
    assert_eq!(t.run_of(id).await["status"], "working");
    t.end(id).await;
}

#[tokio::test]
async fn a_child_in_its_own_repo_at_low_priority_by_the_run_with_tools_and_no_further() {
    let t = serve_tools().await;
    let parent = t.start_tools(json!({})).await;
    let pid = parent["id"].as_str().unwrap();
    let token = t.token_of(pid);
    for (body, status) in [
        (json!({ "note": "elsewhere", "repo": "lib" }), 403),
        (json!({ "note": "for another", "parent": "abcd1234" }), 403),
        (json!({ "note": "a chat", "action": "chat" }), 400),
        (
            json!({ "note": "a coordinator", "action": "coordinate" }),
            400,
        ),
        (json!({ "note": "  " }), 400),
    ] {
        let got = t.post("/api/runs/child", body.clone(), &token).await;
        assert_eq!(got.0, status, "{body}: {}", got.1);
    }
    let child = t
        .started("/api/runs/child", json!({ "note": "a part" }), &token)
        .await;
    let kid = child["id"].as_str().unwrap();
    assert_eq!(child["repoId"], parent["repoId"]);
    assert_eq!(child["parent"], pid);
    assert_eq!(child["depth"], 1);
    assert_eq!(child["priority"], "low");
    assert_eq!(child["by"], "run");
    assert_eq!(child["canopyTools"], true);
    assert!(child["branch"].is_object());
    let kid_token = t.token_of(kid);
    assert_ne!(kid_token, token);
    let refused = t
        .post(
            "/api/runs/child",
            json!({ "note": "a grandchild" }),
            &kid_token,
        )
        .await;
    assert_eq!(refused.0, 409);
    assert!(
        json_of(&refused.1)["error"]
            .as_str()
            .unwrap()
            .contains("a child does not start children")
    );
    t.end(kid).await;
    t.end(pid).await;
}

#[tokio::test]
async fn the_limit_a_chats_fourth_live_child_is_refused_by_count_or_by_slots() {
    let t = Arc::new(serve_tools().await);
    let chat = t
        .started(
            "/api/repos/run?id=app",
            json!({ "action": "chat", "note": "", "canopyTools": true }),
            &t.cli,
        )
        .await;
    let cid = chat["id"].as_str().unwrap().to_string();
    let token = t.token_of(&cid);
    let mut asks = Vec::new();
    for i in 0..canopy_core::runtools::RUN_CHILDREN + 2 {
        let (t, token) = (t.clone(), token.clone());
        asks.push(tokio::spawn(async move {
            t.post(
                "/api/runs/child",
                json!({ "note": format!("part {i}") }),
                &token,
            )
            .await
        }));
    }
    let mut kids = Vec::new();
    for a in asks {
        kids.push(a.await.unwrap());
    }
    let mut counts: Vec<u16> = kids.iter().map(|k| k.0).collect();
    counts.sort();
    assert_eq!(counts, [201, 201, 201, 409, 409], "{kids:?}");
    for (_, text) in kids.iter().filter(|k| k.0 == 201) {
        t.end(json_of(text)["id"].as_str().unwrap()).await;
    }
    t.post("/api/runs/stop", json!({ "id": cid }), &t.cli).await;
    t.gone(&t.file_of(&cid)).await;
}

#[tokio::test]
async fn say_kin_only_and_the_kin_check_comes_before_the_runners_own_word() {
    let t = serve_tools().await;
    let chat = t
        .started(
            "/api/repos/run?id=app",
            json!({ "action": "chat", "note": "", "canopyTools": true }),
            &t.cli,
        )
        .await;
    let cid = chat["id"].as_str().unwrap();
    let stranger = t.start_tools(json!({})).await;
    let sid = stranger["id"].as_str().unwrap();
    let child = t
        .started(
            "/api/runs/child",
            json!({ "note": "a part" }),
            &t.token_of(cid),
        )
        .await;
    let kid_id = child["id"].as_str().unwrap();
    let kid = t.token_of(kid_id);
    let say =
        |id: &str, text: &str| t.post("/api/runs/say", json!({ "id": id, "text": text }), &kid);
    assert_eq!(say(sid, "hello").await.0, 403);
    assert_eq!(say("nope1234", "hello").await.0, 403);
    assert_eq!(say(cid, "done with my part").await.0, 200);
    t.end(kid_id).await;
    t.end(sid).await;
    t.stop().await;
}

#[tokio::test]
async fn a_work_note_lands_on_the_runs_own_item_named_or_not_and_on_no_other() {
    let t = serve_tools().await;
    let run = t.start_tools(json!({})).await;
    let id = run["id"].as_str().unwrap();
    let other = t
        .started(
            "/api/repos/run?id=app",
            json!({ "action": "ask", "note": "other", "branch": true }),
            &t.cli,
        )
        .await;
    let token = t.token_of(id);
    let not_mine = t
        .post(
            "/api/work/note",
            json!({ "id": other["branch"]["work"], "text": "not mine" }),
            &token,
        )
        .await;
    assert_eq!(not_mine.0, 403, "{}", not_mine.1);
    let ok = t
        .post(
            "/api/work/note",
            json!({ "text": "for the next session" }),
            &token,
        )
        .await;
    assert_eq!(ok.0, 200, "{}", ok.1);
    let item = json_of(&ok.1);
    assert_eq!(item["id"], run["branch"]["work"]);
    assert_eq!(item["notes"][0]["by"], "run app");
    assert_eq!(item["notes"][0]["text"], "for the next session");
    t.end(id).await;
    t.end(other["id"].as_str().unwrap()).await;
}

#[tokio::test]
async fn a_chat_in_the_checkout_has_no_work_item_and_says_so() {
    let t = serve_tools().await;
    let chat = t
        .started(
            "/api/repos/run?id=app",
            json!({ "action": "chat", "note": "", "canopyTools": true }),
            &t.cli,
        )
        .await;
    let token = t.token_of(chat["id"].as_str().unwrap());
    let res = t
        .post("/api/work/note", json!({ "text": "x" }), &token)
        .await;
    assert_eq!(res.0, 403);
    assert!(
        json_of(&res.1)["error"]
            .as_str()
            .unwrap()
            .contains("no work item")
    );
    t.stop().await;
}

#[tokio::test]
async fn a_fix_of_a_child_stays_a_child_with_a_fresh_token_and_the_old_one_dead() {
    let t = serve_tools().await;
    let parent = t.start_tools(json!({})).await;
    let pid = parent["id"].as_str().unwrap();
    let child = t
        .started(
            "/api/runs/child",
            json!({ "note": "a part" }),
            &t.token_of(pid),
        )
        .await;
    let kid = child["id"].as_str().unwrap();
    let old_token = t.token_of(kid);
    let dir = child["branch"]["dir"].as_str().unwrap().to_string();
    t.driver_of(kid).await;
    let commit = async |dir: &str, message: &str| {
        canopy_core::exec::git(dir, &["add", "-A"]).await;
        canopy_core::exec::git(
            dir,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-m",
                message,
            ],
        )
        .await;
    };
    std::fs::write(format!("{dir}/b.txt"), "two\n").unwrap();
    commit(&dir, "a part").await;
    t.end(kid).await;
    let repo = format!("{}/app", t.s.state.root);
    std::fs::create_dir_all(format!("{repo}/.canopy")).unwrap();
    std::fs::write(
        format!("{repo}/.canopy/gates.json"),
        json!({ "gates": [{ "name": "test", "run": "false" }] }).to_string(),
    )
    .unwrap();
    commit(&repo, "red gate").await;
    let origin = child["branch"]["origin"].as_str().unwrap().to_string();
    let landed = t
        .post("/api/landing/land", json!({ "run": origin }), &t.cli)
        .await;
    assert_eq!(landed.0, 200, "{}", landed.1);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let (_, text) = t.get("/api/landing", &t.cli).await;
        let red = json_of(&text)["entries"]
            .as_array()
            .is_some_and(|es| es.iter().any(|e| e["id"] == origin && e["state"] == "red"));
        if red {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "gave up waiting for the red gate"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let fix = t
        .started("/api/landing/fix", json!({ "id": origin }), &t.cli)
        .await;
    let fid = fix["id"].as_str().unwrap();
    assert_eq!(fix["parent"], pid);
    assert_eq!(fix["depth"], 1);
    assert_eq!(fix["canopyTools"], true);
    let fresh = t.token_of(fid);
    assert_ne!(fresh, old_token);
    let refused = t
        .post("/api/runs/child", json!({ "note": "a grandchild" }), &fresh)
        .await;
    assert_eq!(refused.0, 409, "{}", refused.1);
    let (_, dead) = t.get("/api/auth", &old_token).await;
    assert_eq!(json_of(&dead)["you"], "none");
    t.end(fid).await;
    t.end(pid).await;
}

#[tokio::test]
async fn a_persons_token_names_the_parent_and_keeps_the_routes_it_had() {
    let t = serve_tools().await;
    assert_eq!(
        t.post("/api/runs/child", json!({ "note": "x" }), &t.cli)
            .await
            .0,
        400
    );
    assert_eq!(
        t.post(
            "/api/runs/child",
            json!({ "note": "x", "parent": "nope1234" }),
            &t.cli
        )
        .await
        .0,
        404
    );
    assert_eq!(
        t.post(
            "/api/work/note",
            json!({ "id": "nope", "text": "x" }),
            &t.cli
        )
        .await
        .0,
        404
    );
}

// a person steering a run over the API (FR-066)

#[tokio::test]
async fn the_clis_token_says_into_a_working_job_and_stops_a_chats_reply() {
    let t = serve_tools().await;
    let job = t.start_tools(json!({})).await;
    let jid = job["id"].as_str().unwrap();
    t.driver_of(jid).await;
    let said = t
        .post(
            "/api/runs/say",
            json!({ "id": jid, "text": "use bun" }),
            &t.cli,
        )
        .await;
    assert_eq!(said.0, 200, "{}", said.1);
    assert_eq!(
        t.seen.steered.lock().unwrap().get(jid).cloned(),
        Some(vec!["use bun".to_string()])
    );
    let last = json_of(&said.1)["steps"]
        .as_array()
        .and_then(|s| s.last().cloned())
        .unwrap();
    assert_eq!(
        (last["kind"].as_str(), last["text"].as_str()),
        (Some("user"), Some("use bun"))
    );

    let chat = t
        .started(
            "/api/repos/run?id=app",
            json!({ "action": "chat", "note": "" }),
            &t.cli,
        )
        .await;
    let cid = chat["id"].as_str().unwrap();
    assert_eq!(
        t.post(
            "/api/runs/say",
            json!({ "id": cid, "text": "hello" }),
            &t.cli
        )
        .await
        .0,
        200
    );
    t.driver_of(cid).await;
    assert_eq!(
        t.post("/api/runs/interrupt", json!({ "id": cid }), &t.cli)
            .await
            .0,
        200
    );
    assert_eq!(t.seen.interrupts.lock().unwrap().get(cid).copied(), Some(1));
    // a job is never stopped with nothing to go on with
    let bare = t
        .post("/api/runs/interrupt", json!({ "id": jid }), &t.cli)
        .await;
    assert_eq!(bare.0, 409);
    assert!(
        json_of(&bare.1)["error"]
            .as_str()
            .unwrap()
            .contains("a job stops its turn only for a message")
    );
    assert_eq!(
        t.post(
            "/api/runs/interrupt",
            json!({ "id": jid, "text": "do this instead" }),
            &t.cli
        )
        .await
        .0,
        200
    );
    assert_eq!(
        t.seen.steered.lock().unwrap().get(jid).cloned(),
        Some(vec!["use bun".to_string(), "do this instead".to_string()])
    );
    t.end(jid).await;
    t.stop().await;
}

#[tokio::test]
async fn a_runs_token_keeps_the_old_rule_kin_between_turns_never_mid_turn_never_a_stop() {
    let t = serve_tools().await;
    let chat = t
        .started(
            "/api/repos/run?id=app",
            json!({ "action": "chat", "note": "", "canopyTools": true }),
            &t.cli,
        )
        .await;
    let cid = chat["id"].as_str().unwrap();
    let child = t
        .started(
            "/api/runs/child",
            json!({ "note": "a part" }),
            &t.token_of(cid),
        )
        .await;
    let kid_id = child["id"].as_str().unwrap();
    let kid = t.token_of(kid_id);
    // the chat at work on a person's message
    assert_eq!(
        t.post(
            "/api/runs/say",
            json!({ "id": cid, "text": "hello" }),
            &t.cli
        )
        .await
        .0,
        200
    );
    t.driver_of(cid).await;
    let busy = t
        .post(
            "/api/runs/say",
            json!({ "id": cid, "text": "from the child" }),
            &kid,
        )
        .await;
    assert_eq!(busy.0, 409);
    assert_eq!(json_of(&busy.1)["error"], "fake is still replying");
    assert!(t.seen.steered.lock().unwrap().get(cid).is_none());
    assert_eq!(
        t.post("/api/runs/interrupt", json!({ "id": cid }), &kid)
            .await
            .0,
        403
    );
    assert!(t.seen.interrupts.lock().unwrap().get(cid).is_none());
    t.end(kid_id).await;
    t.stop().await;
}

#[tokio::test]
async fn an_agents_token_with_operate_the_rangers_keeps_the_old_rule_too_no_steer_mid_turn_no_stop()
{
    let t = serve_tools().await;
    let job = t.start_tools(json!({})).await;
    let jid = job["id"].as_str().unwrap();
    t.driver_of(jid).await;
    let said = t
        .post(
            "/api/runs/say",
            json!({ "id": jid, "text": "from an agent" }),
            &t.ranger,
        )
        .await;
    assert_eq!(said.0, 409);
    assert_eq!(json_of(&said.1)["error"], "only a chat takes messages");
    let stop = t
        .post(
            "/api/runs/interrupt",
            json!({ "id": jid, "text": "instead" }),
            &t.ranger,
        )
        .await;
    assert_eq!(stop.0, 403);
    assert!(
        json_of(&stop.1)["error"]
            .as_str()
            .unwrap()
            .contains("only a person stops a run's turn")
    );
    assert!(t.seen.steered.lock().unwrap().get(jid).is_none());
    assert!(t.seen.interrupts.lock().unwrap().get(jid).is_none());
    // the page is a person, as the CLI is
    assert_eq!(
        t.post(
            "/api/runs/say",
            json!({ "id": jid, "text": "from the page" }),
            &t.page
        )
        .await
        .0,
        200
    );
    assert_eq!(
        t.seen.steered.lock().unwrap().get(jid).cloned(),
        Some(vec!["from the page".to_string()])
    );
    t.end(jid).await;
}

#[tokio::test]
async fn a_run_that_is_not_here_is_a_404_a_bad_body_a_400() {
    let t = serve_tools().await;
    for (path, body, status) in [
        (
            "/api/runs/say",
            json!({ "id": "nope1234", "text": "hi" }),
            404,
        ),
        ("/api/runs/interrupt", json!({ "id": "nope1234" }), 404),
        ("/api/runs/interrupt", json!({ "id": 7 }), 400),
        (
            "/api/runs/interrupt",
            json!({ "id": "nope1234", "text": 7 }),
            400,
        ),
    ] {
        assert_eq!(
            t.post(path, body.clone(), &t.cli).await.0,
            status,
            "{path} {body}"
        );
    }
}

#[tokio::test]
async fn a_body_that_is_null_an_array_or_no_json_is_a_400_on_stop_say_and_interrupt_never_a_500() {
    let t = serve_tools().await;
    for path in ["/api/runs/stop", "/api/runs/say", "/api/runs/interrupt"] {
        for body in ["null", "[]", "{not json", ""] {
            let got = req(&t.s.addr, "POST", path, body, Some(&t.cli)).await;
            assert_eq!((path, body, got.0), (path, body, 400));
        }
    }
}
