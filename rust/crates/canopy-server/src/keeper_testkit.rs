//! What the incubator's server tests share (`incubator_route_tests.rs`,
//! `keeper_tests.rs`, `stages_server_tests.rs`, `stages_seed_tests.rs`).
//!
//! The TypeScript tests hand `startServer` its parts: autostart off, stages
//! on or off, a stand-in speech model, a stand-in driver. The Rust server
//! reads the same settings from the environment, which a test may not set.
//! So a test names its settings here (`env`), and `keeper.rs` and
//! `stages.rs` read them over the machine's own. The settings live in a
//! thread-local: a `#[tokio::test]` runs on its own thread, and the server
//! reads its environment on the thread that starts it.
//!
//! One test process holds many servers at once, where one Bun process holds
//! one. A server sets three process-wide hooks (`seedgit.rs`, `exec.rs`):
//! the seeds dirs, the hook that sends a seed's git to the stage runner,
//! and the hook that says a seed is busy. Under test each server adds its
//! own to the others' in place of setting them, and each hook answers for
//! its own seeds dir alone, so two tests never hold each other's seeds.
//!
//! The rest is a server on a scratch folder as `main.rs` starts one, the
//! two stand-in drivers of the TypeScript tests, and a caller that speaks
//! HTTP over a socket: JSON, a form as a browser sends it, and the event
//! stream.

use crate::app::{AppState, Setup, about, router};
use crate::gate::Gatekeeper;
use crate::gated::Gates;
use crate::people::People;
use canopy_auth::{CallerBook, CallerGate, CallersMode, OriginPolicy};
use canopy_core::driver::{DriveExit, DriverCaps, Proc, RunCtx, RunDriver};
use canopy_core::exec::{ExecResult, SeedGitHook};
use canopy_core::runtypes::RunResult;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

// ---------- a test's own environment ----------

thread_local! {
    /// a name to its value here; None is a name the machine has and this
    /// test's server must not see
    static OVER: RefCell<HashMap<String, Option<String>>> = RefCell::default();
}

/// The settings the keeper and the stage runtime read. A test's server sees
/// none of the machine's: each is unset unless the test names it.
const SETTINGS: [&str; 14] = [
    "CANOPY_INCUBATOR_AUTOSTART",
    "CANOPY_INCUBATOR_UNISOLATED",
    "CANOPY_STAGE_SOCKET",
    "CANOPY_TRANSCRIBE_URL",
    "CANOPY_TRANSCRIBE_KEY",
    "CANOPY_TRANSCRIBE_MODEL",
    "CANOPY_VAULT_TOKEN",
    "CANOPY_VAULT_URL",
    "VERCEL_TOKEN",
    "VERCEL_SCOPE",
    "FIREBASE_TOKEN",
    "FIREBASE_LOCATION",
    "CANOPY_FIREBASE_PATH",
    "NODE_ENV",
];

/// The settings stay until this is dropped.
pub struct EnvGuard(());

impl Drop for EnvGuard {
    fn drop(&mut self) {
        OVER.with(|o| o.borrow_mut().clear());
    }
}

/// This thread's settings: every one of `SETTINGS` unset, then `set`.
pub fn env(set: &[(&str, &str)]) -> EnvGuard {
    OVER.with(|o| {
        let mut over = o.borrow_mut();
        over.clear();
        for name in SETTINGS {
            over.insert(name.to_string(), None);
        }
        for (name, value) in set {
            over.insert(name.to_string(), Some(value.to_string()));
        }
    });
    EnvGuard(())
}

/// `std::env::var` under this thread's settings.
pub fn env_var(name: &str) -> Result<String, std::env::VarError> {
    match OVER.with(|o| o.borrow().get(name).cloned()) {
        Some(Some(value)) => Ok(value),
        Some(None) => Err(std::env::VarError::NotPresent),
        None => std::env::var(name),
    }
}

/// This thread's settings laid over an environment read whole.
pub fn lay_over(env: &mut HashMap<String, String>) {
    OVER.with(|o| {
        for (name, value) in o.borrow().iter() {
            match value {
                Some(v) => env.insert(name.clone(), v.clone()),
                None => env.remove(name),
            };
        }
    });
}

// ---------- the seed hooks, one process for every test's server ----------

type BusyHook = Arc<dyn Fn(&str) -> bool + Send + Sync>;

#[derive(Default)]
struct Seeds {
    /// each isolated server's hook, which answers for its own seeds alone
    git: Vec<Arc<dyn SeedGitHook>>,
    /// each server's busy hook, by its seeds dir
    busy: Vec<(String, BusyHook)>,
    /// the hook `install_busy_hook` just made, until `serve` files it
    pending: Option<BusyHook>,
}

static SEEDS: Mutex<Option<Seeds>> = Mutex::new(None);
/// one server at a time makes its busy hook and files it under its dir
static BUSY_TURN: Mutex<()> = Mutex::new(());

fn seeds<T>(f: impl FnOnce(&mut Seeds) -> T) -> T {
    let mut held = SEEDS.lock().unwrap_or_else(|e| e.into_inner());
    f(held.get_or_insert_with(Seeds::default))
}

/// `seedgit::set_seed_roots` for a test's server: its seeds dir joins the
/// other servers'.
pub fn set_seed_roots(roots: &[String]) {
    seeds(|_| {
        let mut all = canopy_core::seedgit::seed_roots_now();
        for root in roots {
            if !all.contains(root) {
                all.push(root.clone());
            }
        }
        canopy_core::seedgit::set_seed_roots(&all);
    });
}

/// Every isolated test server's hook, asked in turn.
struct EveryServer;

fn hook_for(path: &str) -> Option<Arc<dyn SeedGitHook>> {
    seeds(|s| s.git.clone())
        .into_iter()
        .find(|h| h.covers(path))
}

impl SeedGitHook for EveryServer {
    fn covers(&self, path: &str) -> bool {
        hook_for(path).is_some()
    }
    fn run(
        &self,
        path: String,
        args: Vec<String>,
        timeout_ms: u64,
        env: Vec<(String, String)>,
    ) -> Pin<Box<dyn Future<Output = ExecResult> + Send>> {
        match hook_for(&path) {
            Some(h) => h.run(path, args, timeout_ms, env),
            None => Box::pin(async { ExecResult::fail(128, "no server keeps this seed") }),
        }
    }
    fn to_file(
        &self,
        path: String,
        args: Vec<String>,
        file: String,
        timeout_ms: u64,
        env: Vec<(String, String)>,
    ) -> Pin<Box<dyn Future<Output = ExecResult> + Send>> {
        match hook_for(&path) {
            Some(h) => h.to_file(path, args, file, timeout_ms, env),
            None => Box::pin(async { ExecResult::fail(128, "no server keeps this seed") }),
        }
    }
}

/// `exec::set_seed_git` for a test's server: an isolated server's hook
/// joins the others', and a server with no runner clears nobody's.
pub fn set_seed_git(hook: Option<Arc<dyn SeedGitHook>>) {
    let Some(hook) = hook else { return };
    seeds(|s| s.git.push(hook));
    canopy_core::exec::set_seed_git(Some(Arc::new(EveryServer)));
}

/// `seedgit::set_seed_busy` for a test's server: the hook waits for
/// `serve` to file it under the server's seeds dir.
pub fn set_seed_busy(busy: Option<BusyHook>) {
    seeds(|s| s.pending = busy);
}

/// A seeds dir's busy hook: the server's own, or a test's in its place
/// (`setSeedBusy` in seedbusy.test.ts).
pub fn busy_for(root: &str, hook: BusyHook) {
    let dir = canopy_core::pathx::join(root, canopy_core::scan::SEEDS_DIR);
    seeds(|s| {
        s.busy.retain(|(d, _)| *d != dir);
        s.busy.push((dir, hook));
    });
    canopy_core::seedgit::set_seed_busy(Some(Arc::new(|path: &str| {
        let all = seeds(|s| s.busy.clone());
        all.iter()
            .find(|(dir, _)| canopy_core::seedgit::under_seeds(path, std::slice::from_ref(dir)))
            .is_some_and(|(_, hook)| hook(path))
    })));
}

// ---------- the stand-in drivers ----------

/// What a run's driver was started with.
#[derive(Debug, Clone)]
pub struct Started {
    pub cwd: String,
    pub yolo: Value,
    pub extra: Value,
}

/// How the stand-in driver plays a run.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Play {
    /// `HoldingDriver`: never finishes on its own; a stop ends it
    Holds,
    /// `TrackingDriver`: its result comes at once while its process stays
    /// alive, until the test lets it go (`Served::release`)
    Tracks,
}

type Held = Arc<Mutex<Vec<tokio::sync::oneshot::Sender<Option<i32>>>>>;

struct Driver {
    harness: &'static str,
    play: Play,
    starts: Arc<Mutex<Vec<Started>>>,
    held: Held,
    ctx: Mutex<Option<Arc<RunCtx>>>,
}

fn let_go(held: &Held, code: Option<i32>) {
    let waiting: Vec<_> = held
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain(..)
        .collect();
    for tx in waiting {
        let _ = tx.send(code);
    }
}

impl RunDriver for Driver {
    fn harness(&self) -> &'static str {
        self.harness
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
        self.starts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Started {
                cwd: ctx.cwd.clone(),
                yolo: ctx.agent["yolo"].clone(),
                extra: ctx.agent["extra"].clone(),
            });
        *self.ctx.lock().unwrap_or_else(|e| e.into_inner()) = Some(ctx.clone());
        if self.play == Play::Holds {
            return;
        }
        let (release, exited) = tokio::sync::oneshot::channel::<Option<i32>>();
        self.held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(release);
        let held = self.held.clone();
        let proc = Proc {
            stdin: None,
            stdout: None,
            stderr: None,
            exited: Box::pin(async move { exited.await.unwrap_or(None) }),
            kill: Arc::new(move || let_go(&held, None)),
            fence_refusal: None,
        };
        let proc = match &ctx.track {
            Some(track) => track(proc),
            None => proc,
        };
        let done = ctx.clone();
        tokio::spawn(async move {
            let code = proc.exited.await;
            done.exited(DriveExit {
                code,
                ..Default::default()
            });
        });
        ctx.result(
            RunResult {
                text: "done".into(),
                duration_ms: 1.0,
                turns: 1.0,
                ..Default::default()
            },
            None,
        );
    }
    fn say(&self, _text: String) {}
    fn stop(&self) {
        match self.play {
            Play::Holds => {
                let ctx = self.ctx.lock().unwrap_or_else(|e| e.into_inner()).clone();
                if let Some(c) = ctx {
                    c.exited(DriveExit::default());
                }
            }
            Play::Tracks => let_go(&self.held, None),
        }
    }
}

// ---------- a server on a scratch folder ----------

/// What a test's server is started with, as the TypeScript tests hand
/// `startServer` its `incubator` and `runner` options.
pub struct Opts {
    /// `autostart`: off, a queued project starts no stage
    pub autostart: bool,
    /// `unisolated: true`, as `CANOPY_INCUBATOR_UNISOLATED=1`
    pub unisolated: bool,
    /// `stage: new StageClient(socket)`, as `CANOPY_STAGE_SOCKET`
    pub socket: Option<String>,
    /// the speech model's origin, as `CANOPY_TRANSCRIBE_URL`
    pub speech: Option<String>,
    pub harnesses: Vec<&'static str>,
    pub play: Play,
    /// health's checks started, as `main.rs` starts them
    pub health: bool,
    /// `stageEvery` and `stageGrace` in ms; the server's own when None
    pub watch: Option<(u64, u64)>,
    /// the flows lock taken at the start, as a server does once its port
    /// is bound; off, the server is still taking its projects back until
    /// the test calls `keep_flows` itself
    pub keep: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            autostart: false,
            unisolated: false,
            socket: None,
            speech: None,
            harnesses: vec!["claude"],
            play: Play::Holds,
            health: false,
            watch: None,
            keep: true,
        }
    }
}

pub struct Served {
    pub addr: String,
    pub state: Arc<AppState>,
    /// what each run's driver was started with, in order
    pub starts: Arc<Mutex<Vec<Started>>>,
    held: Held,
    serving: tokio::task::JoinHandle<()>,
}

impl Served {
    /// `server.stop()`: the records let go, every flow and run stopped, the
    /// flows lock released and the port closed.
    pub async fn stop(&self) {
        self.state.stop().await;
        self.serving.abort();
    }

    /// The processes the tracking runs left alive end with `code`.
    pub fn release(&self, code: Option<i32>) {
        let_go(&self.held, code);
    }

    pub fn started(&self) -> Vec<Started> {
        self.starts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

/// A scratch folder's real path (a Mac's temp dir sits behind a symlink),
/// with `root` and `config` under it.
pub fn scratch() -> (tempfile::TempDir, String, String) {
    let dir = tempfile::Builder::new()
        .prefix("cst-")
        .tempdir()
        .expect("a scratch folder");
    let base = std::fs::canonicalize(dir.path())
        .expect("its real path")
        .to_string_lossy()
        .into_owned();
    let (root, config) = (format!("{base}/root"), format!("{base}/config"));
    std::fs::create_dir_all(&root).expect("the root");
    std::fs::create_dir_all(&config).expect("the config folder");
    (dir, root, config)
}

/// A server on `root` and `config` as `main.rs` starts one: the state, the
/// busy hook, the flows lock (which takes the records back), health and the
/// stage runner's watch, then served on a free port. Its config is
/// `<config>/config.json`, read afresh each time.
pub async fn serve(root: &str, config: &str, opts: Opts) -> Served {
    let mut set: Vec<(&str, &str)> = vec![];
    if !opts.autostart {
        set.push(("CANOPY_INCUBATOR_AUTOSTART", "0"));
    }
    if opts.unisolated {
        set.push(("CANOPY_INCUBATOR_UNISOLATED", "1"));
    }
    if let Some(socket) = &opts.socket {
        set.push(("CANOPY_STAGE_SOCKET", socket));
    }
    if let Some(speech) = &opts.speech {
        set.push(("CANOPY_TRANSCRIBE_URL", speech));
    }
    let settings = env(&set);
    let cfg_dir = config.to_string();
    let harnesses = opts.harnesses.clone();
    let state = Arc::new(
        AppState::start(Setup {
            root: root.into(),
            config_dir: config.into(),
            about: about("/r"),
            config: Box::new(move || {
                let text = std::fs::read_to_string(format!("{cfg_dir}/config.json"))
                    .unwrap_or_else(|_| "{}".into());
                Ok(canopy_core::store::normalize(
                    serde_json::from_str(&text).unwrap_or(json!({})),
                ))
            }),
            harnesses: Box::new(move || harnesses.clone()),
            people: Arc::new(People::new(config)),
            gates: Gates {
                tmux: false,
                chan: false,
                voice: false,
                evaluator: false,
            },
        })
        .await
        .expect("the server starts"),
    );
    // every setting was read by the start
    drop(settings);
    let starts: Arc<Mutex<Vec<Started>>> = Arc::default();
    let held: Held = Arc::default();
    let (made, holding, play) = (starts.clone(), held.clone(), opts.play);
    *state.runs.driver.lock().unwrap() = Some(Arc::new(move |h: &str| -> Arc<dyn RunDriver> {
        Arc::new(Driver {
            harness: if h == "codex" { "codex" } else { "claude" },
            play,
            starts: made.clone(),
            held: holding.clone(),
            ctx: Mutex::new(None),
        })
    }));
    // no kit.json, whatever the machine running the test has
    *state.runs.kit.lock().unwrap() = format!("{config}/no-kit.json");
    let _ = state.me.set(Arc::downgrade(&state));
    {
        let _turn = BUSY_TURN.lock().unwrap_or_else(|e| e.into_inner());
        state.stages.install_busy_hook(state.runs.runner.clone());
        if let Some(hook) = seeds(|s| s.pending.take()) {
            busy_for(root, hook);
        }
    }
    if opts.keep {
        state.keep_flows().await;
    }
    let book = CallerBook::open(format!("{config}/callers.json"));
    let keeper = Arc::new(Gatekeeper {
        gate: CallerGate::new(Arc::new(book), CallersMode::Log, Arc::new(|_: &str| {})),
        policy: OriginPolicy::default(),
        beyond_loopback: false,
        loopback_wanted: false,
        people: Some(state.people.clone()),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let addr = listener.local_addr().expect("its address").to_string();
    let app = router(state.clone(), keeper, root);
    if opts.health {
        let health = crate::selfcheck::start(
            &state,
            crate::selfcheck::SelfDeps {
                callers: Arc::new(|| (CallersMode::Log, 0)),
                flows_lock: None,
            },
        );
        let _ = state.health.set(health.clone());
        state.trigger_outside.health_ready(&health.hub);
    }
    let (every, grace) = opts
        .watch
        .unwrap_or((crate::stages::STAGE_EVERY_MS, crate::stages::STAGE_GRACE_MS));
    state.stages.start_watch(state.clone(), every, grace);
    let serving = tokio::spawn(async move {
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
        held,
        serving,
    }
}

// ---------- a caller ----------

pub struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
    /// the `error` of a refusal
    pub fn error(&self) -> String {
        self.json()["error"].as_str().unwrap_or("").to_string()
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// A body sent in chunks, put back together.
fn unchunk(mut rest: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(eol) = find(rest, b"\r\n") {
        let size = std::str::from_utf8(&rest[..eol])
            .ok()
            .and_then(|s| usize::from_str_radix(s.split(';').next().unwrap_or("").trim(), 16).ok());
        let Some(size) = size else { break };
        let from = eol + 2;
        if size == 0 || rest.len() < from + size {
            break;
        }
        out.extend_from_slice(&rest[from..from + size]);
        rest = rest.get(from + size + 2..).unwrap_or(&[]);
    }
    out
}

/// One request on a socket of its own; the status and the body.
pub async fn send(
    addr: &str,
    method: &str,
    path: &str,
    content_type: Option<&str>,
    body: &[u8],
) -> Reply {
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if let Some(t) = content_type {
        head.push_str(&format!("Content-Type: {t}\r\n"));
    }
    head.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    let mut s = tokio::net::TcpStream::connect(addr)
        .await
        .expect("the server");
    // a server that answers before it has read a large body closes the
    // socket on what is left: the answer is still there to read
    let _ = s.write_all(head.as_bytes()).await;
    let _ = s.write_all(body).await;
    let mut answer = Vec::new();
    let _ = s.read_to_end(&mut answer).await;
    let split = find(&answer, b"\r\n\r\n").unwrap_or(answer.len());
    let head = String::from_utf8_lossy(&answer[..split]).to_ascii_lowercase();
    let status = head.get(9..12).and_then(|s| s.parse().ok()).unwrap_or(0);
    let rest = answer.get(split + 4..).unwrap_or(&[]);
    let body = if head.contains("transfer-encoding: chunked") {
        unchunk(rest)
    } else {
        rest.to_vec()
    };
    Reply { status, body }
}

pub async fn get(addr: &str, path: &str) -> Reply {
    send(addr, "GET", path, None, b"").await
}

pub async fn delete(addr: &str, path: &str) -> Reply {
    send(addr, "DELETE", path, None, b"").await
}

pub async fn post_json(addr: &str, path: &str, body: &Value) -> Reply {
    send(
        addr,
        "POST",
        path,
        Some("application/json"),
        body.to_string().as_bytes(),
    )
    .await
}

/// A `FormData` as `fetch` writes one: each part's disposition first, then
/// a file's type.
pub struct Form {
    boundary: String,
    body: Vec<u8>,
}

impl Form {
    pub fn new() -> Form {
        Form {
            boundary: format!("----WebKitFormBoundary{:032x}", rand::random::<u128>()),
            body: Vec::new(),
        }
    }

    pub fn text(mut self, name: &str, value: &str) -> Form {
        self.body.extend_from_slice(
            format!(
                "--{}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n",
                self.boundary
            )
            .as_bytes(),
        );
        self
    }

    /// a `Blob` of `media_type` under a file name
    pub fn file(mut self, name: &str, file_name: &str, media_type: &str, data: &[u8]) -> Form {
        let media_type = if media_type.is_empty() {
            "application/octet-stream"
        } else {
            media_type
        };
        self.body.extend_from_slice(
            format!(
                "--{}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{file_name}\"\r\nContent-Type: {media_type}\r\n\r\n",
                self.boundary
            )
            .as_bytes(),
        );
        self.body.extend_from_slice(data);
        self.body.extend_from_slice(b"\r\n");
        self
    }

    pub fn finish(self) -> (String, Vec<u8>) {
        let Form { boundary, mut body } = self;
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        (format!("multipart/form-data; boundary={boundary}"), body)
    }
}

pub async fn post_form(addr: &str, path: &str, form: Form) -> Reply {
    let (content_type, body) = form.finish();
    send(addr, "POST", path, Some(&content_type), &body).await
}

/// Waits for `ok`, asking every 25 ms, for 15 seconds.
pub async fn until(what: &str, ok: impl AsyncFnMut() -> bool) {
    until_for(what, 15, ok).await
}

pub async fn until_for(what: &str, secs: u64, mut ok: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !ok().await {
        assert!(Instant::now() < deadline, "gave up waiting for {what}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Every event the server sends on `/api/events`, until dropped.
pub struct Heard {
    events: Arc<Mutex<Vec<Value>>>,
    reading: tokio::task::JoinHandle<()>,
}

impl Heard {
    pub fn events(&self) -> Vec<Value> {
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// the first event `matches` takes, waited for
    pub async fn first(&self, what: &str, matches: impl Fn(&Value) -> bool) -> Value {
        let mut found = None;
        until(what, async || {
            found = self.events().into_iter().find(|e| matches(e));
            found.is_some()
        })
        .await;
        found.unwrap_or(Value::Null)
    }
}

impl Drop for Heard {
    fn drop(&mut self) {
        self.reading.abort();
    }
}

/// The event stream, open: this returns once the server has said hello on
/// it, so nothing sent after is missed.
pub async fn listen(addr: &str) -> Heard {
    let mut s = tokio::net::TcpStream::connect(addr)
        .await
        .expect("the server");
    let open = format!("GET /api/events HTTP/1.1\r\nHost: {addr}\r\n\r\n");
    s.write_all(open.as_bytes()).await.expect("the request");
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    while find(&buf, b": hello").is_none() {
        let n = tokio::time::timeout(Duration::from_secs(10), s.read(&mut chunk))
            .await
            .expect("the stream's hello")
            .expect("the stream");
        assert!(n > 0, "the stream ended");
        buf.extend_from_slice(&chunk[..n]);
    }
    let events: Arc<Mutex<Vec<Value>>> = Arc::default();
    let into = events.clone();
    let reading = tokio::spawn(async move {
        loop {
            // every whole line read so far; an event is one `data: ` line
            while let Some(eol) = find(&buf, b"\n") {
                let line: Vec<u8> = buf.drain(..=eol).collect();
                let line = String::from_utf8_lossy(&line);
                if let Some(data) = line.trim_end().strip_prefix("data: ")
                    && let Ok(event) = serde_json::from_str::<Value>(data)
                {
                    into.lock().unwrap_or_else(|e| e.into_inner()).push(event);
                }
            }
            match s.read(&mut chunk).await {
                Ok(n) if n > 0 => buf.extend_from_slice(&chunk[..n]),
                _ => return,
            }
        }
    });
    Heard { events, reading }
}

/// A stand-in stage runner on `socket` that answers every caller with the
/// one frame, its hello.
pub fn hello_runner(
    socket: &str,
    hello: canopy_core::stagewire::StageFrame,
) -> tokio::task::JoinHandle<()> {
    let _ = std::fs::remove_file(socket);
    let listener = tokio::net::UnixListener::bind(socket).expect("the socket");
    let line = canopy_core::stagewire::encode_frame(&hello);
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let mut asked = [0u8; 256];
            let _ = s.read(&mut asked).await;
            let _ = s.write_all(line.as_bytes()).await;
        }
    })
}

/// One command run to its end, off the runtime's thread; its output.
pub async fn run(argv: &[&str]) -> String {
    let out = tokio::process::Command::new(argv[0])
        .args(&argv[1..])
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .expect("the command starts");
    assert!(
        out.status.success(),
        "{argv:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A repo at `path` on `main` with one committed file, `a.txt`.
pub async fn repo_at(path: &str) {
    std::fs::create_dir_all(path).expect("the folder");
    run(&["git", "-C", path, "init", "-q", "-b", "main"]).await;
    std::fs::write(format!("{path}/a.txt"), "a\n").expect("a file");
    run(&["git", "-C", path, "add", "a.txt"]).await;
    run(&[
        "git",
        "-C",
        path,
        "-c",
        "user.name=a",
        "-c",
        "user.email=a@b",
        "commit",
        "-qm",
        "one",
    ])
    .await;
}

// ---------- a real stage runner ----------

/// What the runner is started with, as the TypeScript tests handed
/// `startStageRunner` the same.
pub struct RunnerSetup {
    /// the folder its two answer files live in
    pub dir: String,
    pub socket: String,
    /// the seeds dir it works in
    pub root: String,
    /// `HOME` in its environment
    pub home: String,
    /// the command each program name runs (`programs`)
    pub programs: Value,
    /// `fence_every`, ms
    pub fence_every: Option<u64>,
    /// `writable` always false, for a stand-in in the test's own folder
    pub unwritable: bool,
    /// `login_probe`
    pub login_probe: bool,
}

/// The stage runner itself (`start_stage_runner` in canopy-stage), on a
/// thread and a runtime of its own, as the runner's own process would be:
/// it never waits on the test's runtime, nor the test on its. Its
/// environment is PATH, HOME and a fence probe target, nothing of the test
/// process's own. What its probe finds and what it says of its claude
/// login are two files a test rewrites while it runs: `fence` and `login`.
/// Dropping it, a panicking test's included, stops the runner.
pub struct StageRunner {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    done: Option<tokio::sync::oneshot::Receiver<()>>,
    dir: String,
}

/// An answer file as JSON, None when it is missing.
fn said(file: &str) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()
}

impl StageRunner {
    /// Starts the runner and waits until it listens on its socket.
    pub async fn start(setup: &RunnerSetup) -> StageRunner {
        use canopy_stage::fencecheck::{Probe, ProbeResult};
        use canopy_stage::runner::{LoginFuture, ProbeFuture, RunnerOptions, start_stage_runner};
        use tokio::sync::oneshot;
        let dir = setup.dir.clone();
        // the machine's PATH, the test's HOME, a probe target; no CANOPY_*
        // of a canopy shell reaches it
        let env = vec![
            (
                "PATH".to_string(),
                std::env::var("PATH").unwrap_or_default(),
            ),
            ("HOME".to_string(), setup.home.clone()),
            (
                "CANOPY_FENCE_PROBE".to_string(),
                "http://probe.test/".to_string(),
            ),
        ];
        let mut opts = RunnerOptions::new(&setup.socket, &setup.root, env);
        opts.programs = setup
            .programs
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(name, command)| Some((name.clone(), command.as_str()?.to_string())))
            .collect();
        let fence = format!("{dir}/fence");
        opts.probe = Some(Arc::new(move |_target: String| {
            let result = match said(&fence).as_ref().and_then(Value::as_str) {
                Some("open") => ProbeResult::Open,
                Some("error") => ProbeResult::Error,
                _ => ProbeResult::Blocked,
            };
            Box::pin(async move { Probe { result, why: None } }) as ProbeFuture
        }));
        let login = format!("{dir}/login");
        opts.login = Some(Arc::new(move |_env: canopy_core::runtypes::Env| {
            let said = said(&login);
            Box::pin(async move { canopy_core::stagewire::parse_login(said.as_ref()) })
                as LoginFuture
        }));
        if let Some(ms) = setup.fence_every {
            opts.fence_every = Duration::from_millis(ms);
        }
        if setup.unwritable {
            opts.writable = Some(Arc::new(|_: &std::path::Path| false));
        }
        opts.login_probe = setup.login_probe;
        let (ready_tx, ready_rx) = oneshot::channel::<Result<(), String>>();
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let (done_tx, done_rx) = oneshot::channel::<()>();
        std::thread::Builder::new()
            .name("stage-runner".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e.to_string()));
                        return;
                    }
                };
                runtime.block_on(async move {
                    match start_stage_runner(opts).await {
                        Ok(handle) => {
                            let _ = ready_tx.send(Ok(()));
                            // a send or a dropped sender, either ends it
                            let _ = stop_rx.await;
                            handle.stop().await;
                        }
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                        }
                    }
                });
                runtime.shutdown_timeout(Duration::from_secs(5));
                let _ = done_tx.send(());
            })
            .expect("a thread for the stage runner");
        match tokio::time::timeout(Duration::from_secs(60), ready_rx).await {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(e))) => panic!("the stage runner did not start: {e}"),
            _ => panic!("the stage runner did not start"),
        }
        StageRunner {
            stop: Some(stop_tx),
            done: Some(done_rx),
            dir,
        }
    }

    /// What the runner's fence probe finds from now on: "blocked", "open".
    pub fn fence(&self, result: &str) {
        write_fence(&self.dir, result);
    }

    /// What the runner says of its claude login from now on; Null, nothing.
    pub fn login(&self, login: Value) {
        write_login(&self.dir, login);
    }

    /// `stop()`: the runner closes its socket and ends.
    pub async fn stop(mut self) {
        drop(self.stop.take());
        if let Some(done) = self.done.take() {
            let _ = tokio::time::timeout(Duration::from_secs(15), done).await;
        }
    }
}

/// One of a runner's answer files, whole at once, so it never reads half.
fn answer(dir: &str, name: &str, value: Value) {
    let tmp = format!("{dir}/{name}.tmp");
    std::fs::write(&tmp, value.to_string()).expect("a file");
    std::fs::rename(&tmp, format!("{dir}/{name}")).expect("a file");
}

/// The login a runner started in `dir` says, which may be written before
/// it starts.
pub fn write_login(dir: &str, login: Value) {
    answer(dir, "login", login);
}

/// What the fence probe of a runner started in `dir` finds.
pub fn write_fence(dir: &str, result: &str) {
    answer(dir, "fence", json!(result));
}
