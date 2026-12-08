//! What the kit's tests share: a server state on a scratch config whose kit
//! hub runs with the test's own deps, its routes, a stand-in for the store's
//! metadata that a test can hold, and runs that answer for one host.
//!
//! The TypeScript built a `KitHub` with `self`, `env`, `run`, `hostHome`,
//! `procEnv` and `secrets`. Here the state's hub is replaced by one built
//! with `KitHub::with_deps`: `self` is also the scratch config's backend
//! name, the rest are `KitDeps`, and the loadouts read
//! `LoadoutsHub::setup`. Every dep is set, so nothing reads this process's
//! HOME or reaches a real host.

use super::*;
use crate::app::{Setup, about};
use crate::gated::Gates;
use crate::people::People;
use axum::body::{Body, to_bytes};
use axum::http::Request;
use canopy_core::exec::{ExecResult, exec};
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::AtomicUsize;
use tokio::sync::{broadcast, oneshot};
use tower::util::ServiceExt;

/// A scratch folder by its real path, so a scan's `pwd -P` names it the same.
pub(super) fn scratch() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = std::fs::canonicalize(dir.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();
    (dir, path)
}

pub(super) fn write(path: &str, text: &str) {
    if let Some(parent) = std::path::Path::new(path).parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, text).unwrap();
}

pub(super) fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap()
}

pub(super) fn read_json(path: &str) -> Value {
    serde_json::from_str(&read(path)).unwrap()
}

pub(super) async fn run(cmd: &[&str]) -> ExecResult {
    exec(cmd, &ExecOptions::default()).await
}

pub(super) async fn commit_all(dir: &str, message: &str) {
    run(&["git", "-C", dir, "add", "."]).await;
    run(&[
        "git",
        "-C",
        dir,
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "commit",
        "-qm",
        message,
    ])
    .await;
}

/// A home whose `~/.claude` is a git store holding the ship skill,
/// committed, beside an empty `~/.codex/skills`.
pub(super) async fn home_with_ship(home: &str) {
    let store = format!("{home}/.claude");
    run(&["git", "init", "-q", "-b", "main", &store]).await;
    write(&format!("{store}/skills/ship/SKILL.md"), "x");
    commit_all(&store, "init").await;
    std::fs::create_dir_all(format!("{home}/.codex/skills")).unwrap();
}

/// What a test's run says for a command: an answer of its own, or None to
/// run the command here (after any change to its options).
pub(super) type Answer =
    dyn Fn(Option<&str>, &[String], &mut ExecOptions) -> Option<ExecResult> + Send + Sync;

/// A run that asks `answer` first and runs the rest here, never over ssh.
pub(super) fn run_by(
    answer: impl Fn(Option<&str>, &[String], &mut ExecOptions) -> Option<ExecResult>
    + Send
    + Sync
    + 'static,
) -> Arc<HostRun> {
    let answer: Arc<Answer> = Arc::new(answer);
    let run: HostRun = Box::new(
        move |host: Option<String>, cmd: Vec<String>, mut opts: ExecOptions| {
            let canned = answer(host.as_deref(), &cmd, &mut opts);
            Box::pin(async move {
                match canned {
                    Some(r) => r,
                    None => exec(&cmd, &opts).await,
                }
            }) as Pin<Box<dyn Future<Output = ExecResult> + Send>>
        },
    );
    Arc::new(run)
}

/// gpd answers like a Tailscale SSH browser check; the rest runs here.
pub(super) fn gpd_away() -> Arc<HostRun> {
    run_by(|host, _, _| {
        (host == Some("gpd")).then(|| ExecResult {
            code: 255,
            stdout: String::new(),
            stderr: "# Tailscale SSH requires an additional check.".into(),
        })
    })
}

/// The store's metadata as the hub reads it: what is set now, or a held
/// read that answers when the test sends it, first held first.
#[derive(Default)]
pub(super) struct Store {
    now: Mutex<Value>,
    held: Mutex<VecDeque<oneshot::Receiver<Value>>>,
    asked: AtomicUsize,
}

impl Store {
    pub(super) fn set(&self, v: Value) {
        *self.now.lock().unwrap() = v;
    }

    /// The next read waits for what the sender gives.
    pub(super) fn hold(&self) -> oneshot::Sender<Value> {
        let (tx, rx) = oneshot::channel();
        self.held.lock().unwrap().push_back(rx);
        tx
    }

    /// Waits until the hub has read the store `n` times in all.
    pub(super) async fn asked(&self, n: usize) {
        while self.asked.load(Ordering::SeqCst) < n {
            tokio::task::yield_now().await;
        }
    }

    pub(super) fn reads(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }

    pub(super) fn read(self: &Arc<Self>) -> SecretsRead {
        let store = Arc::clone(self);
        Arc::new(move || -> futures_util::future::BoxFuture<'static, Value> {
            store.asked.fetch_add(1, Ordering::SeqCst);
            let held = store.held.lock().unwrap().pop_front();
            let now = store.now.lock().unwrap().clone();
            Box::pin(async move {
                match held {
                    Some(rx) => rx.await.unwrap_or(Value::Null),
                    None => now,
                }
            })
        })
    }
}

/// How a test's hub is set up beside its kit.json.
pub(super) struct Over {
    /// this backend's name, as the scratch config's `self`
    pub me: &'static str,
    pub deps: KitDeps,
    /// the loadouts' home and env (`hostHome`, `procEnv`)
    pub loadouts_home: String,
    pub loadouts_env: BTreeMap<String, String>,
}

pub(super) struct Kit {
    pub s: Arc<AppState>,
    events: broadcast::Receiver<String>,
    frames: Vec<Value>,
}

/// A server state on `<scratch>/config` and `<scratch>/dev` whose kit hub
/// reads `kit_path` with the test's deps. Nothing is scanned yet.
pub(super) async fn hub_at(scratch: &str, kit_path: &str, over: Over) -> Kit {
    let config_dir = format!("{scratch}/config");
    let root = format!("{scratch}/dev");
    std::fs::create_dir_all(&root).unwrap();
    write(
        &format!("{config_dir}/config.json"),
        &json!({ "self": over.me }).to_string(),
    );
    let cfg_dir = config_dir.clone();
    let mut state = AppState::start(Setup {
        root: root.clone(),
        config_dir: config_dir.clone(),
        about: about(&root),
        config: Box::new(move || {
            let text = std::fs::read_to_string(format!("{cfg_dir}/config.json"))
                .unwrap_or_else(|_| "{}".into());
            Ok(canopy_core::store::normalize(
                serde_json::from_str(&text).unwrap_or(json!({})),
            ))
        }),
        harnesses: Box::new(|| vec!["claude", "codex"]),
        people: Arc::new(People::new(&config_dir)),
        gates: Gates {
            tmux: false,
            chan: false,
            voice: false,
            evaluator: false,
        },
    })
    .await
    .unwrap();
    // with no store of the test's own, the hub reads none, as the
    // TypeScript's hub did with no secrets dep, never this machine's
    let mut deps = over.deps;
    if deps.secrets.is_none() {
        deps.secrets = Some(Arc::new(
            || -> futures_util::future::BoxFuture<'static, Value> {
                Box::pin(async { Value::Null })
            },
        ));
    }
    state.kit = Arc::new(KitHub::with_deps(over.me.into(), root.clone(), deps));
    let s = Arc::new(state);
    *s.runs.kit.lock().unwrap() = kit_path.to_string();
    *s.runs.loadouts.setup.lock().unwrap() = crate::loadouts::Setup {
        home: over.loadouts_home,
        env: over.loadouts_env,
        container: false,
    };
    let events = s.events.subscribe();
    Kit {
        s,
        events,
        frames: Vec::new(),
    }
}

impl Kit {
    pub(super) async fn scan(&self) -> Value {
        self.s.kit.scan(&self.s).await
    }

    pub(super) async fn republish(&self) {
        self.s.kit.republish(&self.s).await
    }

    pub(super) fn info(&self) -> Value {
        self.s.kit.info()
    }

    /// Every kit frame sent so far, oldest first.
    pub(super) fn kit_frames(&mut self) -> &[Value] {
        loop {
            match self.events.try_recv() {
                Ok(raw) => {
                    let v: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
                    if v["type"] == "kit" {
                        self.frames.push(v);
                    }
                }
                Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
        &self.frames
    }

    pub(super) fn last_frame(&mut self) -> Value {
        self.kit_frames().last().cloned().unwrap_or(Value::Null)
    }

    /// One call to the kit's routes: its status and body text.
    pub(super) async fn route(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, String) {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("Content-Type", "application/json")
            .body(match body {
                Some(b) => Body::from(b.to_string()),
                None => Body::empty(),
            })
            .unwrap();
        let res = routes()
            .with_state(Arc::clone(&self.s))
            .oneshot(req)
            .await
            .unwrap();
        let status = res.status();
        let bytes = to_bytes(res.into_body(), 1 << 24).await.unwrap();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    }

    pub(super) async fn route_json(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let (status, text) = self.route(method, path, body).await;
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    pub(super) fn cells(&self) -> Vec<Value> {
        self.info()["cells"].as_array().cloned().unwrap_or_default()
    }

    /// A cell by its machine, agent, name and kind (None for a skill).
    pub(super) fn cell(
        &self,
        machine: &str,
        agent: &str,
        name: &str,
        kind: Option<&str>,
    ) -> Option<Value> {
        self.cells().into_iter().find(|c| {
            c["machine"] == machine
                && c["agent"] == agent
                && c["skill"] == name
                && c.get("kind").and_then(Value::as_str) == kind
        })
    }

    pub(super) fn plan(&self, machine: &str) -> Vec<Value> {
        self.info()["machines"]
            .as_array()
            .and_then(|ms| ms.iter().find(|m| m["machine"] == machine))
            .and_then(|m| m["plan"].as_array().cloned())
            .unwrap_or_default()
    }

    pub(super) async fn apply(
        &self,
        machine: &str,
        actions: Option<Value>,
        dry_run: bool,
    ) -> Result<Value, KitError> {
        let actions = actions.map(|a| serde_json::from_value::<Vec<KitAction>>(a).unwrap());
        self.s
            .kit
            .apply(&self.s, machine, actions, dry_run)
            .await
            .map(|r| serde_json::to_value(r).unwrap())
    }
}

/// The names in a list of objects, in its order.
pub(super) fn names(list: &Value) -> Vec<String> {
    list.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}
