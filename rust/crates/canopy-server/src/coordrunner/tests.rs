//! `src/server/coordrunner.test.ts`, its first four groups: without a
//! coordinator's runner, with one outside enforce, with one, and the
//! coordinator's lane on its own listener. The runner is a stand-in on a
//! socket that answers a hello, and the harness a driver that runs
//! nothing, so nothing here needs docker or a claude login.
//!
//! Each test starts a server of its own (the TypeScript groups share one),
//! on a scratch root and config dir, with this module's variables set for
//! the test's thread alone (`TEST_ENV`).
//!
//! The sibling modules exercise the runner through its HTTP routes with
//! scratch repositories, workflow files and recorded drivers.

use super::*;
use crate::app::{Setup, about, router};
use crate::gate::Gatekeeper;
use crate::gated::Gates;
use crate::people::People;
use canopy_auth::{CallerGate, OriginPolicy};
use canopy_core::driver::{DriveExit, DriverCaps, RunCtx, RunDriver};
use canopy_core::stagewire::{StageFrame, encode_frame};
use canopy_core::store::CanopyConfig;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const API: &str = "http://10.250.14.1:7850";

/// The coordinator's runner as the server reads it: answering or not,
/// fenced or not.
#[derive(Clone, Copy)]
struct Fake {
    answers: bool,
    fenced: bool,
}

const FENCED: Fake = Fake {
    answers: true,
    fenced: true,
};

/// A driver that only records what it was started with.
#[derive(Default)]
struct Recorder {
    ctx: Mutex<Option<Arc<RunCtx>>>,
    /// the first message, the framed prompt
    message: Mutex<String>,
    /// every later message, in order: the notes canopy says on an idle turn
    said: Mutex<Vec<String>>,
}

impl Recorder {
    fn ctx(&self) -> Arc<RunCtx> {
        self.ctx.lock().unwrap().clone().expect("a started run")
    }
    fn pass(&self, key: &str) -> String {
        self.ctx()
            .pass
            .iter()
            .flatten()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    }
}

impl RunDriver for Recorder {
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
    fn start(&self, ctx: Arc<RunCtx>, message: String) {
        *self.ctx.lock().unwrap() = Some(ctx);
        *self.message.lock().unwrap() = message;
    }
    fn say(&self, text: String) {
        self.said.lock().unwrap().push(text);
    }
    fn stop(&self) {
        if let Some(c) = self.ctx.lock().unwrap().clone() {
            c.exited(DriveExit::default());
        }
    }
}

struct Up {
    port: u16,
    /// the coordinator's own listener's port, or None where it is not up
    lane: Option<u16>,
    state: Arc<AppState>,
    made: Arc<Mutex<Vec<Arc<Recorder>>>>,
    runner: Arc<Mutex<Fake>>,
    seeds: String,
    home: String,
    /// a page's token, minted into the book before the server starts
    page: String,
    _root: tempfile::TempDir,
}

/// The coordinator's listener's port: `startServer`'s option (0 takes any
/// free port), or left to `CANOPY_COORD_PORT`, unset or in its own words.
enum Port {
    Option(u16),
    Unset,
    Says(&'static str),
}

const ANY: Port = Port::Option(0);

/// A server with its own config dir and a page's token in its book. With
/// a runner, the coordinator's socket and address are set as compose sets
/// them.
async fn up(runner: Option<Fake>, callers: &str, port: Port) -> Up {
    up_in(tempfile::tempdir().unwrap(), runner, callers, port).await
}

async fn up_in(root: tempfile::TempDir, runner: Option<Fake>, callers: &str, port: Port) -> Up {
    let at = |name: &str| root.path().join(name).to_str().unwrap().to_string();
    let repo = at("root/app");
    let fresh = !std::path::Path::new(&repo).join(".git").exists();
    std::fs::create_dir_all(&repo).unwrap();
    if fresh {
        canopy_core::exec::git(&repo, &["init", "-q", "-b", "main"]).await;
        // one commit on main, so a card's branch run has a tip to cut from
        canopy_core::exec::git(
            &repo,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "one",
            ],
        )
        .await;
    }
    let sock = if fresh { at("s") } else { at("r") };
    let (config_dir, seeds, home) = (at("config"), at("seeds"), at("home"));
    for dir in [&config_dir, &seeds, &home] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let mut env = std::collections::HashMap::from([
        ("CANOPY_CALLERS".to_string(), callers.to_string()),
        ("CANOPY_COORD_ROOT".to_string(), seeds.clone()),
        ("HOME".to_string(), home.clone()),
    ]);
    let fake = Arc::new(Mutex::new(runner.unwrap_or(FENCED)));
    if runner.is_some() {
        env.insert("CANOPY_COORD_SOCKET".into(), sock.clone());
        env.insert("CANOPY_COORD_API".into(), API.into());
        serve_runner(&sock, fake.clone());
    }
    match port {
        Port::Option(p) => TEST_PORT.with(|t| t.set(Some(p))),
        Port::Says(p) => {
            env.insert("CANOPY_COORD_PORT".into(), p.into());
        }
        Port::Unset => {}
    }
    TEST_ENV.with(|e| *e.borrow_mut() = Some(env));
    let state = Arc::new(
        AppState::start(Setup {
            root: at("root"),
            config_dir: config_dir.clone(),
            about: about("/r"),
            config: Box::new({
                let file = root.path().join("config/config.json");
                move || match std::fs::read(&file) {
                    Ok(bytes) => serde_json::from_slice(&bytes)
                        .map(canopy_core::store::normalize)
                        .map_err(|e| e.to_string()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        Ok(CanopyConfig::default())
                    }
                    Err(e) => Err(e.to_string()),
                }
            }),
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
    let book = Arc::new(CallerBook::open(
        root.path().join("config").join("callers.json"),
    ));
    let page = book.mint(CallerKind::Page, MintOpts::label("a page")).token;
    let keeper = Arc::new(Gatekeeper {
        gate: CallerGate::new(
            book.clone(),
            canopy_auth::callers_mode(&env_raw),
            Arc::new(|_: &str| {}),
        ),
        policy: OriginPolicy::default(),
        beyond_loopback: false,
        loopback_wanted: false,
        people: Some(state.people.clone()),
    });
    state.coordinator.set_book(book);
    // the records are this server's to keep, as main.rs takes them
    assert!(state.keep_flows().await);
    // no kit.json, whatever the machine running the test has
    *state.runs.kit.lock().unwrap() = at("no-kit.json");
    let made: Arc<Mutex<Vec<Arc<Recorder>>>> = Arc::default();
    let seen = made.clone();
    *state.runs.driver.lock().unwrap() = Some(Arc::new(move |_h: &str| -> Arc<dyn RunDriver> {
        let d = Arc::new(Recorder::default());
        seen.lock().unwrap().push(d.clone());
        d
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let main_port = listener.local_addr().unwrap().port();
    let app = router(state.clone(), keeper, root.path().to_str().unwrap());
    let served = app.clone();
    tokio::spawn(async move {
        axum::serve(
            listener,
            served.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    listen(&state, app, "127.0.0.1", main_port).await;
    let s = Up {
        port: main_port,
        lane: state.coordinator.lane_port(),
        state,
        made,
        runner: fake,
        seeds,
        home,
        page,
        _root: root,
    };
    s.redial().await;
    s
}

/// The stand-in runner: a hello's answer as `state` has it when the hello
/// comes, or the socket closed with nothing said.
fn serve_runner(sock: &str, state: Arc<Mutex<Fake>>) {
    let listener = tokio::net::UnixListener::bind(sock).unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let now = *state.lock().unwrap();
            tokio::spawn(async move {
                let mut asked = [0u8; 1024];
                let _ = stream.read(&mut asked).await;
                if !now.answers {
                    return;
                }
                let frame = StageFrame::Hello {
                    harnesses: vec!["claude".into()],
                    fenced: if now.fenced {
                        Fenced::True
                    } else {
                        Fenced::Unchecked
                    },
                    reason: (!now.fenced)
                        .then(|| "the fence is unchecked: set CANOPY_FENCE_PROBE".to_string()),
                    claude: None,
                    probe: None,
                };
                let _ = stream.write_all(encode_frame(&frame).as_bytes()).await;
            });
        }
    });
}

impl Up {
    /// The runner asked again, as the server's watch asks it on its own
    /// clock.
    async fn redial(&self) {
        if let Some(c) = &self.state.coordinator.client {
            c.hello(Some(2_000)).await;
        }
    }

    async fn runner_is(&self, now: Fake) {
        *self.runner.lock().unwrap() = now;
        self.redial().await;
    }

    fn lane(&self) -> u16 {
        self.lane.expect("no coordinator's listener")
    }

    fn last(&self) -> Arc<Recorder> {
        self.made.lock().unwrap().last().cloned().expect("a run")
    }

    fn seeds_now(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.seeds)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    async fn about(&self) -> Value {
        json_of(&get(self.port, "/api/about", None).await.1)
    }

    /// A coordinate run started from the page: the run and its token.
    async fn coordinate(&self, note: &str) -> (Value, String) {
        let (status, body) = post(
            self.port,
            "/api/repos/run?id=app",
            json!({ "action": "coordinate", "note": note }),
            Some(&self.page),
        )
        .await;
        assert_eq!(status, 201, "{body}");
        (json_of(&body), self.last().pass("CANOPY_TOKEN"))
    }

    async fn stop_run(&self, run: &Value) -> Value {
        let (status, body) = post(
            self.port,
            "/api/runs/stop",
            json!({ "id": run["id"] }),
            Some(&self.page),
        )
        .await;
        assert_eq!(status, 200, "{body}");
        json_of(&body)
    }
}

fn json_of(body: &str) -> Value {
    serde_json::from_str(body).unwrap_or(Value::Null)
}

/// One request; the status and the body.
async fn call(
    port: u16,
    method: &str,
    path: &str,
    token: Option<&str>,
    host: Option<&str>,
    body: Option<(&str, &str)>,
) -> (u16, String) {
    let host = host.map_or_else(|| format!("127.0.0.1:{port}"), str::to_string);
    let mut raw = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
    if let Some(t) = token {
        raw += &format!("X-Canopy-Token: {t}\r\n");
    }
    let (kind, text) = body.unwrap_or(("", ""));
    if body.is_some() {
        raw += &format!("Content-Type: {kind}\r\n");
    }
    raw += &format!("Content-Length: {}\r\n\r\n{text}", text.len());
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    s.write_all(raw.as_bytes()).await.unwrap();
    // a stream that stays open says its status in its first bytes
    let mut answer = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        // Starting several branch runs may run Git and workflow setup before
        // sending headers. Only an open event stream needs the short idle limit.
        let seconds = if path == "/api/events" && !answer.is_empty() {
            5
        } else {
            30
        };
        let read = tokio::time::timeout(Duration::from_secs(seconds), s.read(&mut buf)).await;
        match read {
            Ok(Ok(n)) if n > 0 => answer.extend_from_slice(&buf[..n]),
            _ => break,
        }
    }
    let answer = String::from_utf8_lossy(&answer).into_owned();
    let status = answer.get(9..12).and_then(|s| s.parse().ok()).unwrap_or(0);
    let body = answer
        .split_once("\r\n\r\n")
        .map_or("", |(_, b)| b)
        .to_string();
    (status, body)
}

async fn get(port: u16, path: &str, token: Option<&str>) -> (u16, String) {
    call(port, "GET", path, token, None, None).await
}

async fn post(port: u16, path: &str, body: Value, token: Option<&str>) -> (u16, String) {
    let text = body.to_string();
    call(
        port,
        "POST",
        path,
        token,
        None,
        Some(("application/json", &text)),
    )
    .await
}

fn error_of(body: &str) -> String {
    json_of(body)["error"].as_str().unwrap_or("").to_string()
}

/// A body that is no form, sent as one: it would answer 400 had the form
/// been read first.
async fn garbled_goal(s: &Up) -> (u16, String) {
    call(
        s.port,
        "POST",
        "/api/coordinator/new",
        Some(&s.page),
        None,
        Some(("multipart/form-data; boundary=x", "not a form")),
    )
    .await
}

fn card() -> Value {
    json!({ "title": "t", "repo": "app", "note": "n", "action": "ask" })
}

mod without_a_coordinators_runner {
    use super::*;

    #[tokio::test]
    async fn api_about_says_no_coordinator() {
        let s = up(None, "enforce", ANY).await;
        assert_eq!(s.about().await["coordinator"], json!(false));
    }

    #[tokio::test]
    async fn a_new_goal_is_refused_before_its_form_is_read_in_the_refusals_words() {
        let s = up(None, "enforce", ANY).await;
        let (status, body) = garbled_goal(&s).await;
        assert_eq!((status, error_of(&body).as_str()), (409, COORD_REFUSAL));
        let (status, body) = post(
            s.port,
            "/api/coordinator/new",
            json!({ "goal": "x" }),
            Some(&s.page),
        )
        .await;
        assert_eq!((status, error_of(&body).as_str()), (409, COORD_REFUSAL));
        assert!(s.seeds_now().is_empty());
    }
}

mod with_a_coordinators_runner_outside_enforce {
    use super::*;

    async fn refused_outside_enforce(mode: &str) {
        let s = up(Some(FENCED), mode, ANY).await;
        assert_eq!(s.about().await["coordinator"], json!(false));
        let (status, body) = post(
            s.port,
            "/api/repos/run?id=app",
            json!({ "action": "coordinate", "note": "ship it" }),
            Some(&s.page),
        )
        .await;
        assert_eq!(status, 409);
        assert!(error_of(&body).contains("CANOPY_CALLERS=enforce"), "{body}");
        // a new goal says the same before its form is read
        let (status, body) = garbled_goal(&s).await;
        assert_eq!(status, 409);
        assert!(error_of(&body).contains("CANOPY_CALLERS=enforce"), "{body}");
        assert!(s.seeds_now().is_empty());
    }

    #[tokio::test]
    async fn log_api_about_says_no_coordinator_and_a_coordinate_run_is_refused_saying_why() {
        refused_outside_enforce("log").await;
    }

    #[tokio::test]
    async fn off_api_about_says_no_coordinator_and_a_coordinate_run_is_refused_saying_why() {
        refused_outside_enforce("off").await;
    }

    async fn off_without_its_listener(port: Port) {
        let s = up(Some(FENCED), "enforce", port).await;
        assert_eq!(s.lane, None);
        assert_eq!(s.about().await["coordinator"], json!(false));
        let (status, body) = post(
            s.port,
            "/api/repos/run?id=app",
            json!({ "action": "coordinate", "note": "ship it" }),
            Some(&s.page),
        )
        .await;
        assert_eq!(status, 409);
        assert!(error_of(&body).contains("CANOPY_COORD_PORT"), "{body}");
        assert!(s.seeds_now().is_empty());
    }

    #[tokio::test]
    async fn no_canopy_coord_port_leaves_the_coordinator_without_its_listener_and_so_off() {
        off_without_its_listener(Port::Unset).await;
    }

    #[tokio::test]
    async fn a_canopy_coord_port_that_is_no_port_leaves_the_coordinator_without_its_listener_and_so_off()
     {
        off_without_its_listener(Port::Says("78a9")).await;
    }

    #[tokio::test]
    async fn a_port_the_listener_cannot_take_leaves_the_coordinator_off_and_canopy_up() {
        let held = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let taken = held.local_addr().unwrap().port();
        let s = up(Some(FENCED), "enforce", Port::Option(taken)).await;
        assert_eq!(s.lane, None);
        let (status, body) = get(s.port, "/api/about", None).await;
        assert_eq!(status, 200);
        assert_eq!(json_of(&body)["coordinator"], json!(false));
    }
}

mod with_a_coordinators_runner {
    use super::*;

    #[tokio::test]
    async fn api_about_says_so_while_the_runner_answers_and_not_while_it_does_not() {
        let s = up(Some(FENCED), "enforce", ANY).await;
        assert_eq!(s.about().await["coordinator"], json!(true));
        s.runner_is(Fake {
            answers: false,
            fenced: true,
        })
        .await;
        assert_eq!(s.about().await["coordinator"], json!(false));
        s.runner_is(FENCED).await;
        assert_eq!(s.about().await["coordinator"], json!(true));
    }

    #[tokio::test]
    async fn the_coordinators_own_address_passes_the_origin_gate_on_its_listener_alone_and_a_neighbour_of_it_nowhere()
     {
        let s = up(Some(FENCED), "enforce", ANY).await;
        let own = "10.250.14.1:7850";
        let on_main = call(s.port, "GET", "/api/about", None, Some(own), None).await;
        assert_eq!(on_main.0, 403);
        let (run, token) = s.coordinate("origin").await;
        let lane = s.lane();
        let at = |host: &'static str| {
            let token = token.clone();
            async move { call(lane, "GET", "/api/about", Some(&token), Some(host), None).await }
        };
        let ok = at(own).await;
        assert_eq!(ok.0, 200, "{}", ok.1);
        assert_eq!(json_of(&ok.1)["coordinator"], json!(true));
        assert_eq!(at("10.250.14.2:7850").await.0, 403);
        assert_eq!(at("10.250.14.1:7851").await.0, 403);
        s.stop_run(&run).await;
    }

    #[tokio::test]
    async fn a_stop_from_a_page_leaves_a_note_naming_that_page_on_the_timeline_the_run_log_keeps() {
        let s = up(Some(FENCED), "enforce", ANY).await;
        let (run, _) = s.coordinate("origin").await;
        let stopped = s.stop_run(&run).await;
        let notes: Vec<&str> = stopped["steps"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|st| st["kind"] == "note")
            .filter_map(|st| st["text"].as_str())
            .collect();
        assert!(
            notes
                .iter()
                .any(|t| *t == "ended from a page" || *t == "stopped from a page"),
            "{notes:?}"
        );
    }

    #[tokio::test]
    async fn the_coordinators_prompt_carries_erics_standing_rules_from_claude_manager_md_read_at_each_start()
     {
        let s = up(Some(FENCED), "enforce", ANY).await;
        let start = || async {
            let (run, _) = s.coordinate("ship it").await;
            let message = s.last().message.lock().unwrap().clone();
            s.stop_run(&run).await;
            message
        };
        assert!(!start().await.contains("## Eric's standing rules"));
        let claude = std::path::Path::new(&s.home).join(".claude");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::write(
            claude.join("manager.md"),
            "Prefer the quick loadout for docs.\n",
        )
        .unwrap();
        let message = start().await;
        assert!(message.contains("## Eric's standing rules"), "{message}");
        assert!(message.contains("Prefer the quick loadout for docs."));
    }

    #[tokio::test]
    async fn a_goal_under_a_standing_manager_carries_its_block_with_the_memory_after_the_standing_rules_and_one_without_carries_none()
     {
        let s = up(Some(FENCED), "enforce", ANY).await;
        let claude = std::path::Path::new(&s.home).join(".claude");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::write(claude.join("manager.md"), "Prefer the quick loadout.\n").unwrap();
        let dir = s.state.config_dir.clone();
        let repos = s.state.result.read().await.repos.clone();
        let m = canopy_core::standingstore::create(
            &dir,
            "Shop",
            &["app".into()],
            &repos,
            &s.state.root,
            canopy_core::types::now_ms(),
        )
        .unwrap();
        canopy_core::standingstore::save_memory(
            &dir,
            &m.id,
            "- the shop deploys on Fridays\n",
            0,
            "page",
            canopy_core::types::now_ms(),
        )
        .unwrap();
        let goal = |manager: Option<&str>| {
            let mut form = crate::keeper::testkit::Form::new().text("goal", "ship it");
            if let Some(id) = manager {
                form = form.text("manager", id);
            }
            let (kind, body) = form.finish();
            let port = s.port;
            let page = s.page.clone();
            async move {
                let (status, body) = call(
                    port,
                    "POST",
                    "/api/coordinator/new",
                    Some(&page),
                    None,
                    Some((&kind, std::str::from_utf8(&body).unwrap())),
                )
                .await;
                assert_eq!(status, 201, "{body}");
                json_of(&body)
            }
        };
        let run = goal(Some(&m.id)).await;
        let message = s.last().message.lock().unwrap().clone();
        let rules = message.find("## Eric's standing rules").expect("the rules");
        let memory = message
            .find("- the shop deploys on Fridays")
            .expect("the memory");
        assert!(rules < memory, "{message}");
        assert!(message.contains("Shop"), "{message}");
        s.stop_run(&run).await;
        let run = goal(None).await;
        let message = s.last().message.lock().unwrap().clone();
        assert!(message.contains("## Eric's standing rules"), "{message}");
        assert!(
            !message.contains("the shop deploys on Fridays"),
            "{message}"
        );
        assert_eq!(
            canopy_core::standing::with_standing_manager(&message, None),
            message
        );
        s.stop_run(&run).await;
    }

    #[tokio::test]
    async fn a_coordinate_run_starts_in_a_folder_of_its_own_under_the_seeds_0700_with_the_address_and_a_token()
     {
        use std::os::unix::fs::PermissionsExt;
        let s = up(Some(FENCED), "enforce", ANY).await;
        let (run, token) = s.coordinate("ship it").await;
        let id = run["id"].as_str().unwrap();
        let dir = std::path::Path::new(&s.seeds).join(id);
        assert_eq!(s.last().ctx().cwd, dir.to_str().unwrap());
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        assert_eq!(s.last().pass("CANOPY_API"), API);
        assert!(!token.trim().is_empty());
        // the token keeps to the lane from any address: the brief's reads
        // and its plan
        let t = Some(token.as_str());
        assert_eq!(get(s.port, "/api/runs", t).await.0, 200);
        assert_eq!(get(s.port, "/api/tree", t).await.0, 200);
        let diff = "/api/repos/diff?id=app&untracked=1&file=.env";
        assert_eq!(get(s.port, diff, t).await.0, 403);
        assert_eq!(get(s.port, "/api/flows", t).await.0, 403);
        let plan = post(
            s.port,
            "/api/coordinator/plan",
            json!({ "tasks": [card()] }),
            t,
        )
        .await;
        assert_eq!(plan.0, 200, "{}", plan.1);
        let start = post(s.port, "/api/coordinator/start", json!({ "run": id }), t).await;
        assert_eq!(start.0, 403);
        let stopped = s.stop_run(&run).await;
        assert_ne!(stopped["status"], json!("working"));
        // its folder goes with it, and the seeds folder stays
        for _ in 0..200 {
            if !dir.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!dir.exists());
        assert!(std::path::Path::new(&s.seeds).exists());
    }

    #[tokio::test]
    async fn a_coordinators_card_names_a_listed_bundled_workflow_and_only_a_page_holds_the_goal() {
        let s = up(Some(FENCED), "enforce", ANY).await;
        let (run, token) = s.coordinate("cards").await;
        let t = Some(token.as_str());
        let with = |workflow: &str| {
            let mut c = card();
            c["workflow"] = json!(workflow);
            json!({ "tasks": [c] })
        };
        let listed = post(s.port, "/api/coordinator/plan", with("review"), t).await;
        assert_eq!(listed.0, 200, "{}", listed.1);
        // the incubator's own stages are not listed, so a card cannot name one
        let unlisted = post(s.port, "/api/coordinator/plan", with("scout"), t).await;
        assert_eq!(
            json_of(&unlisted.1),
            json!({ "error": "tasks[0].workflow: no workflow scout for app" })
        );
        let hold = json!({ "run": run["id"], "held": true });
        let by_coordinator = post(s.port, "/api/coordinator/hold", hold.clone(), t).await;
        assert_eq!(by_coordinator.0, 403);
        let held = post(s.port, "/api/coordinator/hold", hold, Some(&s.page)).await;
        assert_eq!(json_of(&held.1), json!({ "ok": true, "held": true }));
        let runs = json_of(&get(s.port, "/api/runs", Some(&s.page)).await.1);
        let mine = runs
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == run["id"])
            .unwrap();
        assert_eq!(mine["held"], json!(true));
        s.stop_run(&run).await;
    }

    #[tokio::test]
    async fn a_runner_whose_fence_is_not_confirmed_holds_the_run_in_its_words_and_leaves_no_folder()
    {
        let s = up(Some(FENCED), "enforce", ANY).await;
        s.runner_is(Fake {
            answers: true,
            fenced: false,
        })
        .await;
        let before = s.seeds_now();
        let (status, body) = post(
            s.port,
            "/api/repos/run?id=app",
            json!({ "action": "coordinate", "note": "again" }),
            Some(&s.page),
        )
        .await;
        assert_eq!(status, 503, "{body}");
        assert!(error_of(&body).contains("the fence is unchecked"), "{body}");
        assert_eq!(s.seeds_now(), before);
    }
}

mod the_coordinators_lane_on_its_own_listener {
    use super::*;

    /// A server with a coordinator started on it: the server and the
    /// coordinator's token.
    async fn lane() -> (Up, String) {
        let s = up(Some(FENCED), "enforce", ANY).await;
        let (_, token) = s.coordinate("lane").await;
        (s, token)
    }

    #[tokio::test]
    async fn a_call_there_without_a_coordinators_token_is_refused_a_pages_token_or_none_on_any_path_api_about_too()
     {
        let (s, token) = lane().await;
        let port = s.lane();
        for path in [
            "/api/about",
            "/api/runs",
            "/api/repos/diff?id=app&untracked=1&file=.env",
            "/api/events",
            "/api/auth",
            "/library",
            "/api/library",
            "/",
        ] {
            for who in [None, Some(s.page.as_str())] {
                let status = get(port, path, who).await.0;
                assert_eq!(status, 403, "{path} as {}", who.map_or("none", |_| "page"));
            }
        }
        let tokenless = get(port, "/api/about", None).await;
        assert!(
            error_of(&tokenless.1).contains("needs a coordinator's token"),
            "{}",
            tokenless.1
        );
        let run = json!({ "action": "ask", "note": "x" });
        let by_page = post(port, "/api/repos/run?id=app", run, Some(&s.page)).await;
        assert_eq!(by_page.0, 403);
        let preflight = call(port, "OPTIONS", "/api/runs", Some(&token), None, None).await;
        assert_eq!(preflight.0, 403);
    }

    #[tokio::test]
    async fn a_coordinators_token_reads_the_briefs_routes_and_posts_its_plan_there_and_nothing_else()
     {
        let (s, token) = lane().await;
        let (port, t) = (s.lane(), Some(token.as_str()));
        for path in [
            "/api/about",
            "/api/tree",
            "/api/runs",
            "/api/landing",
            "/api/coordinator/workflows",
            "/api/trees",
        ] {
            let got = get(port, path, t).await;
            assert_eq!(got.0, 200, "{path}: {}", got.1);
        }
        let listed = json_of(&get(port, "/api/coordinator/workflows", t).await.1);
        let listed = listed.as_array().unwrap();
        assert!(!listed.is_empty());
        for w in listed {
            assert!(w["source"] == "bundled" || w["source"] == "user", "{w}");
            assert!(w.get("file").is_none(), "{w}");
            let steps = w["steps"].as_array().unwrap();
            assert!(steps.iter().all(|st| st.get("body").is_none()), "{w}");
        }
        assert_eq!(get(port, "/api/repos/workflows?id=app", t).await.0, 403);
        let plan = post(
            port,
            "/api/coordinator/plan",
            json!({ "tasks": [card()] }),
            t,
        )
        .await;
        assert_eq!(plan.0, 200, "{}", plan.1);
        for path in [
            "/api/repos/diff?id=app&untracked=1&file=.env",
            "/api/flows",
            "/api/events",
            "/library",
            "/",
        ] {
            assert_eq!(get(port, path, t).await.0, 403, "{path}");
        }
        let start = post(port, "/api/coordinator/start", json!({ "run": "x" }), t).await;
        assert_eq!(start.0, 403);
    }

    #[tokio::test]
    async fn a_coordinators_token_reads_its_goals_status_and_may_propose_a_memory_line_there_and_reaches_no_route_of_the_managers()
     {
        let (s, token) = lane().await;
        let (port, t) = (s.lane(), Some(token.as_str()));
        let (status, body) = get(port, "/api/coordinator/status", t).await;
        assert_eq!(status, 200, "{body}");
        let status_of = json_of(&body);
        // a coordinator at a repo reads that repo
        assert!(
            status_of["text"].as_str().unwrap().contains("app"),
            "{body}"
        );
        assert!(status_of.get("manager").is_none(), "{body}");
        // the lane let it through: the route itself refuses a goal with no
        // standing manager
        let (status, body) = post(
            port,
            "/api/coordinator/remember",
            json!({ "text": "use bun" }),
            t,
        )
        .await;
        assert_eq!(
            (status, error_of(&body).as_str()),
            (409, canopy_core::standing::NOTHING_TO_REMEMBER_INTO)
        );
        for (method, path) in [
            ("GET", "/api/managers"),
            ("GET", "/api/managers/status?id=m-aaaaaaaa"),
            ("GET", "/api/managers/memory?id=m-aaaaaaaa"),
            ("PUT", "/api/managers/memory"),
            ("POST", "/api/managers"),
            ("PATCH", "/api/managers"),
            ("DELETE", "/api/managers?id=m-aaaaaaaa"),
            ("POST", "/api/managers/memory/undo"),
            ("POST", "/api/managers/memory/restore"),
            ("POST", "/api/managers/proposed"),
        ] {
            let got = call(
                port,
                method,
                path,
                t,
                None,
                Some(("application/json", "{}")),
            )
            .await;
            assert_eq!(got.0, 403, "{method} {path}: {}", got.1);
        }
        // the main listener holds a coordinator's token to its lane too
        assert_eq!(get(s.port, "/api/managers", t).await.0, 403);
        assert_eq!(get(s.port, "/api/coordinator/status", t).await.0, 200);
    }

    #[tokio::test]
    async fn the_main_listener_is_as_it_was_a_tokenless_read_still_answers_there() {
        let (s, _) = lane().await;
        assert_eq!(get(s.port, "/api/about", None).await.0, 200);
    }

    #[tokio::test]
    async fn a_shell_socket_on_its_listener_does_not_open() {
        let (s, _) = lane().await;
        let port = s.lane();
        let raw = format!(
            "GET /api/term?id=app&term=fedcba9876543210fedcba9876543210&place=strip&cols=80&rows=24 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
        );
        let mut sock = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        sock.write_all(raw.as_bytes()).await.unwrap();
        let mut buf = [0u8; 1024];
        let n = tokio::time::timeout(Duration::from_secs(5), sock.read(&mut buf))
            .await
            .unwrap()
            .unwrap();
        let answer = String::from_utf8_lossy(&buf[..n]).into_owned();
        // 101 is a socket that opened
        assert_eq!(answer.get(9..12), Some("403"), "{answer}");
    }
}

mod goals;
mod tree_project;

mod card_flows;

mod loadouts;

mod limited;

mod tree_holds;

mod tree_base_gone;
