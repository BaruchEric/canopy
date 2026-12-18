//! Understand-Anything plugin preparation, graph reads, viewer lifecycle and
//! `/api/repos/understand` routes (FR-072).

use axum::{
    Extension,
    body::Bytes,
    extract::State,
    http::{Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use canopy_core::{
    claudedrive::claude_binary,
    exec::{ExecOptions, exec, which, which_in},
    flowslock::alive,
    js::iso_string,
    pathx::js_trim,
    runtypes::Env,
    scan::is_seed_path,
    types::now_ms,
    understand::{
        UNDERSTAND_ACTION, UNDERSTAND_VERSION, UnderstandStart, graph_folder, graph_run,
        parse_graph, parse_meta, parse_server_state, understand_spec, with_meta,
    },
    version::canopy_dir,
};
use rand::RngExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, UNIX_EPOCH},
};
use tokio::sync::Notify;

use crate::{
    app::AppState,
    floorplan,
    gate::GateCaller,
    routes::{bun_json, config, forge_refusal, repo_of},
    runs::{by_whom, caller_of, device_name_of, object_body},
    runstart::{CustomStart, How, RepoStart, start_repo_run_with_spec},
};

const JSON_MAX: u64 = 64 * 1024 * 1024;
const GRAPH_FILE: &str = "knowledge-graph.json";
const META_FILE: &str = "meta.json";
const DOMAIN_FILE: &str = "domain-graph.json";
const LESSONS_FILE: &str = "code-lessons.json";
const STAMP: &str = ".canopy-prepared";
const STOP_GRACE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnderstandServerState {
    pub pid: i64,
    pub port: u16,
    pub token: String,
    pub root: String,
    pub key: String,
}

#[derive(Default)]
struct PrepareState {
    preparing: Option<Arc<Notify>>,
    failure: Option<String>,
}

struct CachedGraph {
    mtime_ns: u128,
    size: u64,
    graph: Value,
}

/// Per-server Understand-Anything state: plugin preparation, source key cache
/// and parsed graph-summary cache.
pub struct UnderstandHub {
    config_dir: String,
    source: PathBuf,
    key: OnceLock<String>,
    prep: Mutex<PrepareState>,
    summaries: Mutex<HashMap<PathBuf, CachedGraph>>,
}

impl UnderstandHub {
    pub fn new(config_dir: &str) -> Self {
        Self::with_source(
            config_dir,
            Path::new(&canopy_dir()).join("lib/understand-anything"),
        )
    }

    pub fn with_source(config_dir: &str, source: PathBuf) -> Self {
        Self {
            config_dir: config_dir.to_string(),
            source,
            key: OnceLock::new(),
            prep: Mutex::new(PrepareState::default()),
            summaries: Mutex::new(HashMap::new()),
        }
    }

    #[allow(dead_code)]
    pub fn source_dir(&self) -> &Path {
        &self.source
    }

    fn copies_dir(&self) -> PathBuf {
        Path::new(&self.config_dir).join("understand")
    }

    pub fn current_key(&self) -> &str {
        self.key.get_or_init(|| source_key(&self.source))
    }

    pub fn plugin_dir(&self) -> PathBuf {
        self.copies_dir().join(format!(
            "plugin-{UNDERSTAND_VERSION}-{}",
            self.current_key()
        ))
    }

    pub fn skill_dir(&self) -> PathBuf {
        self.plugin_dir().join("skills").join("understand")
    }

    pub fn plugin_info(&self) -> Value {
        if self.plugin_dir().join(STAMP).exists() {
            return json!({ "state": "ready" });
        }
        let guard = self.prep.lock().unwrap_or_else(|e| e.into_inner());
        if guard.preparing.is_some() {
            return json!({ "state": "preparing" });
        }
        if let Some(err) = &guard.failure {
            return json!({ "state": "failed", "error": err });
        }
        json!({ "state": "unprepared" })
    }

    pub fn start_prepare(self: &Arc<Self>) -> Value {
        if self.plugin_dir().join(STAMP).exists() {
            return json!({ "state": "ready" });
        }
        let notify = {
            let mut guard = self.prep.lock().unwrap_or_else(|e| e.into_inner());
            if guard.preparing.is_some() {
                return json!({ "state": "preparing" });
            }
            guard.failure = None;
            let notify = Arc::new(Notify::new());
            guard.preparing = Some(notify.clone());
            notify
        };
        let hub = Arc::clone(self);
        tokio::spawn(async move {
            let result = hub.prepare().await;
            {
                let mut guard = hub.prep.lock().unwrap_or_else(|e| e.into_inner());
                guard.preparing = None;
                if let Err(err) = result {
                    guard.failure = Some(err);
                }
            }
            notify.notify_waiters();
        });
        json!({ "state": "preparing" })
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub async fn prepared_now(&self) -> Value {
        let notify = {
            let guard = self.prep.lock().unwrap_or_else(|e| e.into_inner());
            guard.preparing.clone()
        };
        if let Some(notify) = notify {
            notify.notified().await;
        }
        self.plugin_info()
    }

    async fn prepare(&self) -> Result<(), String> {
        let dest = self.plugin_dir();
        let copies = self.copies_dir();
        let tmp = copies.join(format!(
            "{}.tmp-{}",
            dest.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "plugin".into()),
            std::process::id()
        ));
        let source = self.source.clone();
        let tmp_copy = tmp.clone();
        let copies_copy = copies.clone();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let _ = std::fs::remove_dir_all(&tmp_copy);
            std::fs::create_dir_all(&copies_copy).map_err(|e| e.to_string())?;
            copy_dir_filtered(&source, &tmp_copy).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())??;

        let node = floorplan::node(&self.config_dir);
        let path_env =
            floorplan::search_path(&node, None, &std::env::var("PATH").unwrap_or_default());
        let env: Env = vec![("PATH".into(), path_env)];
        let bun = find_bun().ok_or_else(|| "bun not found on PATH".to_string())?;
        let key = self.current_key().to_string();

        let build = async {
            run_step(
                "bun install",
                &[&bun, "install", "--frozen-lockfile", "--ignore-scripts"],
                &tmp,
                &env,
                600_000,
            )
            .await?;
            run_step(
                "building the core",
                &[&bun, "run", "build"],
                &tmp.join("packages/core"),
                &env,
                300_000,
            )
            .await?;
            run_step(
                "building the dashboard",
                &[&bun, "run", "build"],
                &tmp.join("packages/dashboard"),
                &env,
                300_000,
            )
            .await?;
            let tmp_fin = tmp.clone();
            let dest_fin = dest.clone();
            let copies_fin = copies.clone();
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                let viewer = tmp_fin.join("packages/viewer");
                copy_dir_all(
                    &tmp_fin.join("packages/dashboard/dist"),
                    &viewer.join("dist"),
                )
                .map_err(|e| e.to_string())?;
                std::fs::create_dir_all(viewer.join("bin/dist")).map_err(|e| e.to_string())?;
                std::fs::copy(
                    tmp_fin.join("packages/core/dist/staleness.js"),
                    viewer.join("bin/dist/staleness.js"),
                )
                .map_err(|e| e.to_string())?;
                let stamp = json!({
                    "version": UNDERSTAND_VERSION,
                    "key": key,
                    "at": iso_string(now_ms() as f64),
                });
                std::fs::write(tmp_fin.join(STAMP), format!("{stamp}\n"))
                    .map_err(|e| e.to_string())?;
                let _ = std::fs::remove_dir_all(&dest_fin);
                std::fs::rename(&tmp_fin, &dest_fin).map_err(|e| e.to_string())?;
                if let Ok(entries) = std::fs::read_dir(&copies_fin) {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        let name = entry.file_name().to_string_lossy().into_owned();
                        if name.starts_with("plugin-")
                            && path != dest_fin
                            && !name.contains(".tmp-")
                        {
                            let _ = std::fs::remove_dir_all(&path);
                        }
                    }
                }
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())??;
            Ok::<(), String>(())
        }
        .await;

        if let Err(err) = build {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(err);
        }
        Ok(())
    }

    fn read_graph_file(&self, path: &Path) -> Value {
        let Some(metadata) = plain_file(path) else {
            return json!({
                "state": "none",
                "analyzedAt": null,
                "commit": null,
                "nodes": null,
                "edges": null,
                "files": null,
                "layers": null,
                "tour": null,
            });
        };
        if metadata.len() > JSON_MAX {
            return unknown_graph("knowledge-graph.json is not valid JSON");
        }
        let mtime_ns = metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let size = metadata.len();
        {
            let cache = self.summaries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(hit) = cache.get(path)
                && hit.mtime_ns == mtime_ns
                && hit.size == size
            {
                return hit.graph.clone();
            }
        }
        let graph = match std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        {
            Some(raw) => parse_graph(Some(&raw)),
            None => unknown_graph("knowledge-graph.json is not valid JSON"),
        };
        self.summaries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                path.to_path_buf(),
                CachedGraph {
                    mtime_ns,
                    size,
                    graph: graph.clone(),
                },
            );
        graph
    }

    fn state_file(&self, real: &Path) -> PathBuf {
        let hash = sha256_hex(real.to_string_lossy().as_bytes());
        self.copies_dir()
            .join("servers")
            .join(format!("{}.json", &hash[..16]))
    }

    fn read_server(&self, real: &Path) -> Option<UnderstandServerState> {
        let bytes = std::fs::read(self.state_file(real)).ok()?;
        let raw: Value = serde_json::from_slice(&bytes).ok()?;
        let parsed = parse_server_state(Some(&raw))?;
        let root = parsed["root"].as_str()?.to_string();
        if root != real.to_string_lossy() {
            return None;
        }
        let pid = parsed["pid"].as_f64()?;
        let port = parsed["port"].as_f64()?;
        if pid.fract() != 0.0 || port.fract() != 0.0 {
            return None;
        }
        Some(UnderstandServerState {
            pid: pid as i64,
            port: port as u16,
            token: parsed["token"].as_str()?.to_string(),
            root,
            key: parsed["key"].as_str()?.to_string(),
        })
    }

    pub async fn live_server(&self, root: &str) -> Option<UnderstandServerState> {
        let real = real_root(root);
        let state = self.read_server(&real)?;
        if !alive(state.pid) {
            return None;
        }
        listening(state.port).await.then_some(state)
    }

    pub async fn open(&self, root: &str) -> Result<(u16, String), (StatusCode, String)> {
        let real = real_root(root);
        let folder = folder_of(&real);
        if plain_file(&real.join(folder).join(GRAPH_FILE)).is_none() {
            return Err((
                StatusCode::BAD_REQUEST,
                "there is no graph here yet: make it first".into(),
            ));
        }
        if self.plugin_info()["state"] != "ready" {
            return Err((
                StatusCode::BAD_REQUEST,
                "Understand-Anything is not ready on this backend yet".into(),
            ));
        }
        let up = self.live_server(root).await;
        let ours = match &up {
            Some(s) => answers(s.port, &s.token).await,
            None => false,
        };
        if let (Some(s), true) = (&up, ours) {
            if s.key == self.current_key() {
                return Ok((s.port, s.token.clone()));
            }
            self.stop(root).await;
        }

        let port = free_port().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        let token = random_hex_16();
        let node = floorplan::node(&self.config_dir);
        let servers_dir = self.copies_dir().join("servers");
        std::fs::create_dir_all(&servers_dir)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let state_path = self.state_file(&real);
        let log_path = state_path.with_extension("log");
        let log_out = std::fs::File::create(&log_path)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let log_err = log_out
            .try_clone()
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

        let viewer = self.plugin_dir().join("packages/viewer/bin/viewer.mjs");
        let real_str = real.to_string_lossy().into_owned();
        let mut cmd = Command::new(&node);
        cmd.arg(&viewer)
            .arg(&real_str)
            .arg("--port")
            .arg(port.to_string())
            .arg("--no-open")
            .current_dir(&real)
            .env_clear()
            .env(
                "PATH",
                floorplan::search_path(&node, None, &std::env::var("PATH").unwrap_or_default()),
            )
            .env(
                "HOME",
                std::env::var("HOME").unwrap_or_else(|_| real_str.clone()),
            )
            .env("UNDERSTAND_ACCESS_TOKEN", &token)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log_out))
            .stderr(Stdio::from(log_err));
        if let Ok(idle) = std::env::var("UNDERSTAND_IDLE_MS")
            && !idle.is_empty()
        {
            cmd.env("UNDERSTAND_IDLE_MS", idle);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let record = json!({
            "pid": child.id(),
            "port": port,
            "token": token,
            "root": real_str,
            "key": self.current_key(),
        });
        std::fs::write(&state_path, format!("{record}\n"))
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while tokio::time::Instant::now() < deadline {
            if answers(port, &token).await {
                return Ok((port, token));
            }
            if matches!(child.try_wait(), Ok(Some(_))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        let said = std::fs::read_to_string(&log_path)
            .ok()
            .and_then(|s| last_line(&s).map(str::to_string))
            .unwrap_or_default();
        let rel = log_path
            .strip_prefix(&self.config_dir)
            .unwrap_or(&log_path)
            .to_string_lossy()
            .into_owned();
        let detail = if said.is_empty() {
            String::new()
        } else {
            format!(": {said}")
        };
        Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            format!(
                "the graph's viewer did not answer{detail} (its log is {rel} in canopy's config dir)"
            ),
        ))
    }

    pub async fn stop(&self, root: &str) -> bool {
        use rustix::process::{Pid, Signal, kill_process};
        let real = real_root(root);
        let up = self.live_server(root).await;
        let ours = match up {
            Some(s) if answers(s.port, &s.token).await => Some(s),
            _ => None,
        };
        let _ = std::fs::remove_file(self.state_file(&real));
        let Some(s) = ours else {
            return false;
        };
        let Some(pid) = Pid::from_raw(s.pid as i32) else {
            return false;
        };
        let started = process_start(pid.as_raw_pid()).await;
        if kill_process(pid, Signal::TERM).is_ok()
            && !wait_gone(s.pid, STOP_GRACE).await
            && match started {
                Some(started) => process_start(pid.as_raw_pid()).await.as_ref() == Some(&started),
                None => answers(s.port, &s.token).await,
            }
        {
            let _ = kill_process(pid, Signal::KILL);
            wait_gone(s.pid, Duration::from_secs(1)).await;
        }
        true
    }

    /// The files `UNSAVED_CHECK` finds under `real`. Empty when the check
    /// cannot run (no node, a copy without its built core, a folder that is
    /// no repository): the skill's own finalizer then decides, as it did
    /// before canopy asked first.
    pub async fn unsaved(&self, real: &Path) -> Vec<String> {
        let core = self.plugin_dir().join("packages/core/dist/index.js");
        if !core.is_file() {
            return vec![];
        }
        let node = floorplan::node(&self.config_dir);
        let (core, root) = (core.to_string_lossy(), real.to_string_lossy());
        let ran = exec(
            &[
                node.as_str(),
                "--input-type=module",
                "-e",
                UNSAVED_CHECK,
                core.as_ref(),
                root.as_ref(),
            ],
            &ExecOptions {
                cwd: Some(root.to_string()),
                timeout_ms: Some(20_000),
                ..Default::default()
            },
        )
        .await;
        if ran.code != 0 {
            return vec![];
        }
        serde_json::from_str(ran.stdout.trim()).unwrap_or_default()
    }

    pub async fn info(&self, root: &str, run: Option<String>) -> Value {
        let real = real_root(root);
        let folder = folder_of(&real);
        let dir = real.join(folder);
        let graph = if plain_file(&dir.join(GRAPH_FILE)).is_some() {
            let g = self.read_graph_file(&dir.join(GRAPH_FILE));
            let meta = read_json(&dir.join(META_FILE))
                .as_ref()
                .and_then(|raw| parse_meta(Some(raw)));
            with_meta(&g, meta.as_ref())
        } else {
            json!({
                "state": "none",
                "analyzedAt": null,
                "commit": null,
                "nodes": null,
                "edges": null,
                "files": null,
                "layers": null,
                "tour": null,
            })
        };
        let git_fut = async {
            if graph.get("state").and_then(Value::as_str) == Some("graph") {
                since(&real, graph.get("commit").and_then(Value::as_str)).await
            } else {
                (None, None)
            }
        };
        let ((behind, changed), server) = tokio::join!(git_fut, self.live_server(root));
        let mut info = graph
            .as_object()
            .expect("graph summaries are objects")
            .clone();
        info.insert("folder".into(), folder.into());
        info.insert("behind".into(), behind.into());
        info.insert("changed".into(), changed.into());
        info.insert(
            "domain".into(),
            Value::Bool(plain_file(&dir.join(DOMAIN_FILE)).is_some()),
        );
        info.insert(
            "lessons".into(),
            Value::Bool(plain_file(&dir.join(LESSONS_FILE)).is_some()),
        );
        info.insert("plugin".into(), self.plugin_info());
        info.insert(
            "server".into(),
            server.map_or(Value::Null, |s| json!({ "port": s.port })),
        );
        info.insert("run".into(), run.map_or(Value::Null, Value::String));
        Value::Object(info)
    }
}

/// What a graph run could not be saved over. From 2.10 the skill's
/// finalizers save a graph only when no file the graph covers has
/// uncommitted changes (`verifySourceSnapshot` in the skill's
/// `full-analysis-contract.mjs`), and a full analysis learns that at its
/// end, with the whole analysis spent. This asks git for the changed and
/// the untracked files and upstream's own ignore filter which of them the
/// graph covers, the way that function does, and prints them as JSON. A
/// repository with no commit yet has none: upstream checks only at a commit.
const UNSAVED_CHECK: &str = r#"
import { execFileSync } from "node:child_process";
import { pathToFileURL } from "node:url";
const [core, root] = process.argv.slice(-2);
const { createIgnoreFilter } = await import(pathToFileURL(core).href);
const git = (args) => execFileSync("git", args, { cwd: root, encoding: "utf8", maxBuffer: 1 << 28, stdio: ["ignore", "pipe", "ignore"] });
let unsaved = [];
let head = true;
try { git(["rev-parse", "--verify", "HEAD"]); } catch { head = false; }
if (head) {
  const ignore = createIgnoreFilter(root, []);
  const graph = new Set([".ua", ".understand-anything"]);
  const rules = new Set([".gitignore", ".understandignore"]);
  unsaved = [...new Set([
    ...git(["diff", "HEAD", "--name-only", "-z", "--relative", "--", "."]).split("\0"),
    ...git(["ls-files", "--others", "--exclude-standard", "-z", "--", "."]).split("\0"),
  ])].filter((p) => p && !graph.has(p.split("/")[0]) && (rules.has(p.split("/").at(-1)) || !ignore.isIgnored(p)));
}
process.stdout.write(JSON.stringify(unsaved.sort()));
"#;

/// how many files a refusal names before it counts the rest
const UNSAVED_NAMED: usize = 5;

/// The refusal for a graph run on a checkout with `files` uncommitted, or
/// None when there are none.
pub fn unsaved_refusal(files: &[String]) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    let mut named = files
        .iter()
        .take(UNSAVED_NAMED)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if files.len() > UNSAVED_NAMED {
        named.push_str(&format!(" and {} more", files.len() - UNSAVED_NAMED));
    }
    Some(format!(
        "this checkout has uncommitted changes the graph would cover ({named}). Understand-Anything saves a graph only when they are committed, so commit or stash them first"
    ))
}

/// Every file under `dir`, relative to it, sorted; `node_modules`, `dist` and
/// `.DS_Store` left out.
pub fn source_files(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(base: &Path, rel: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(base.join(rel)) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "node_modules" || name == "dist" || name == ".DS_Store" {
                continue;
            }
            let next = if rel.as_os_str().is_empty() {
                PathBuf::from(&name)
            } else {
                rel.join(&name)
            };
            let full = base.join(&next);
            if full.is_dir() {
                walk(base, &next, out);
            } else {
                out.push(next.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    walk(dir, Path::new(""), &mut out);
    out.sort();
    out
}

/// A 12-hex SHA-256 over the source's paths and bytes (excluding `VENDOR.md`).
pub fn source_key(dir: &Path) -> String {
    let mut hasher = Sha256::new();
    for rel in source_files(dir) {
        if rel == "VENDOR.md" {
            continue;
        }
        hasher.update(rel.as_bytes());
        hasher.update(b"\0");
        if let Ok(bytes) = std::fs::read(dir.join(&rel)) {
            hasher.update(&bytes);
        }
        hasher.update(b"\0");
    }
    hex(&hasher.finalize())[..12].to_string()
}

/// The skill's scripts a graph run may start: its `.mjs` and `.py` files.
pub fn skill_scripts(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".mjs") || n.ends_with(".py"))
        .collect();
    out.sort();
    out
}

/// Symlink `python -> python3` under `<config_dir>/understand/bin` when the
/// machine has `python3` but no `python`.
pub fn python_dir(config_dir: &str) -> Option<String> {
    if which("python").is_some() {
        return None;
    }
    let py3 = which("python3")?;
    let dir = Path::new(config_dir).join("understand/bin");
    let link = dir.join("python");
    if std::fs::create_dir_all(&dir).is_err() {
        return None;
    }
    if std::fs::symlink_metadata(&link).is_err() && std::os::unix::fs::symlink(&py3, &link).is_err()
    {
        return None;
    }
    Some(dir.to_string_lossy().into_owned())
}

/// The environment variables a graph run receives.
pub fn understand_env(config_dir: &str) -> Env {
    let base = floorplan::search_path(
        &floorplan::node(config_dir),
        claude_binary().as_deref(),
        &std::env::var("PATH").unwrap_or_default(),
    );
    let path = match python_dir(config_dir) {
        Some(py) => format!("{py}:{base}"),
        None => base,
    };
    vec![
        ("PATH".into(), path),
        ("UNDERSTAND_NO_WORKTREE_REDIRECT".into(), "1".into()),
    ]
}

/// Keeps the graph's folder out of git unless the repo already tracks files
/// inside it.
pub async fn keep_out_of_git(root: &Path, folder: &str) -> Result<(), String> {
    let dir = root.join(folder);
    let ignore = dir.join(".gitignore");
    if ignore.exists() {
        return Ok(());
    }
    let command = vec![
        "git".to_string(),
        "ls-files".into(),
        "--".into(),
        folder.into(),
    ];
    let tracked = exec(
        &command,
        &ExecOptions {
            cwd: Some(root.to_string_lossy().into_owned()),
            timeout_ms: Some(10_000),
            ..Default::default()
        },
    )
    .await;
    if tracked.code == 0 && !js_trim(&tracked.stdout).is_empty() {
        return Ok(());
    }
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| e.to_string())?;
    tokio::fs::write(
        ignore,
        "# canopy keeps Understand-Anything's graph out of git\n*\n",
    )
    .await
    .map_err(|e| e.to_string())
}

fn find_bun() -> Option<String> {
    which("bun").or_else(|| {
        let home = std::env::var("HOME").unwrap_or_default();
        which_in(
            "bun",
            Some(&format!(
                "{home}/.bun/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin"
            )),
        )
    })
}

async fn run_step(
    what: &str,
    cmd: &[&str],
    cwd: &Path,
    env: &Env,
    timeout_ms: u64,
) -> Result<(), String> {
    let argv: Vec<String> = cmd.iter().map(|s| (*s).to_string()).collect();
    let r = exec(
        &argv,
        &ExecOptions {
            cwd: Some(cwd.to_string_lossy().into_owned()),
            env: env.clone(),
            timeout_ms: Some(timeout_ms),
            ..Default::default()
        },
    )
    .await;
    if r.code != 0 {
        let tail = last_line(&r.stderr)
            .or_else(|| last_line(&r.stdout))
            .map(str::to_string)
            .unwrap_or_else(|| format!("exit {}", r.code));
        return Err(format!("{what} failed: {tail}"));
    }
    Ok(())
}

fn copy_dir_filtered(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == "node_modules" || name_str == "dist" {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        if entry.file_type()?.is_dir() {
            copy_dir_filtered(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

fn copy_dir_all(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_all(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

fn real_root(root: &str) -> PathBuf {
    std::fs::canonicalize(root).unwrap_or_else(|_| PathBuf::from(root))
}

fn plain_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

fn plain_file(path: &Path) -> Option<std::fs::Metadata> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    metadata.is_file().then_some(metadata)
}

pub fn folder_of(root: &Path) -> &'static str {
    graph_folder(plain_dir(&root.join(".understand-anything")))
}

fn unknown_graph(error: &str) -> Value {
    json!({
        "state": "unknown",
        "analyzedAt": null,
        "commit": null,
        "nodes": null,
        "edges": null,
        "files": null,
        "layers": null,
        "tour": null,
        "error": error,
    })
}

fn read_json(path: &Path) -> Option<Value> {
    let metadata = plain_file(path)?;
    if metadata.len() > JSON_MAX {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn last_line(text: &str) -> Option<&str> {
    js_trim(text)
        .split('\n')
        .next_back()
        .filter(|s| !s.is_empty())
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn random_hex_16() -> String {
    let mut bytes = [0u8; 16];
    rand::rng().fill(&mut bytes);
    hex(&bytes)
}

fn free_port() -> Result<u16, String> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
    listener
        .local_addr()
        .map(|a| a.port())
        .map_err(|e| e.to_string())
}

async fn listening(port: u16) -> bool {
    tokio::time::timeout(
        Duration::from_secs(2),
        tokio::net::TcpStream::connect(("127.0.0.1", port)),
    )
    .await
    .is_ok_and(|res| res.is_ok())
}

async fn answers(port: u16, token: &str) -> bool {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(2))
        .build()
    else {
        return false;
    };
    let url = format!("http://127.0.0.1:{port}/config.json?token={token}");
    client
        .get(url)
        .send()
        .await
        .is_ok_and(|res| res.status().is_success())
}

async fn wait_gone(pid: i64, duration: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + duration;
    while alive(pid) {
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    true
}

async fn process_start(pid: i32) -> Option<String> {
    let command = [
        "ps".into(),
        "-p".into(),
        pid.to_string(),
        "-o".into(),
        "lstart=".into(),
    ];
    let result = exec(
        &command,
        &ExecOptions {
            timeout_ms: Some(2_000),
            ..Default::default()
        },
    )
    .await;
    (result.code == 0 && !result.stdout.trim().is_empty()).then_some(result.stdout)
}

async fn since(root: &Path, commit: Option<&str>) -> (Option<i64>, Option<i64>) {
    let Some(commit) = commit.filter(|commit| {
        (7..=40).contains(&commit.len())
            && commit
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    }) else {
        return (None, None);
    };
    let range = format!("{commit}..HEAD");
    let cwd = root.to_string_lossy().into_owned();
    let count_args: Vec<String> = vec!["git".into(), "rev-list".into(), "--count".into(), range];
    let diff_args: Vec<String> = vec![
        "git".into(),
        "diff".into(),
        "--name-only".into(),
        commit.into(),
        "HEAD".into(),
        "--".into(),
    ];
    let options = ExecOptions {
        cwd: Some(cwd),
        timeout_ms: Some(10_000),
        ..ExecOptions::default()
    };
    let (count, diff) = tokio::join!(exec(&count_args, &options), exec(&diff_args, &options));
    let Ok(behind) = js_trim(&count.stdout).parse::<i64>() else {
        return (None, None);
    };
    if count.code != 0 || behind < 0 {
        return (None, None);
    }
    let changed = (diff.code == 0)
        .then(|| diff.stdout.lines().filter(|line| !line.is_empty()).count() as i64);
    (Some(behind), changed)
}

fn active_run(s: &AppState, repo_id: &str) -> Option<String> {
    s.runs
        .runner
        .active_runs_for(repo_id)
        .into_iter()
        .find(|run| run.action == UNDERSTAND_ACTION)
        .map(|run| run.id)
}

pub async fn understand_info(s: &AppState, repo_id: &str, root: &str) -> Value {
    s.understand.info(root, active_run(s, repo_id)).await
}

pub async fn route(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(repo) => repo,
        Err(response) => return *response,
    };
    if let Some(response) = forge_refusal(&repo, UNDERSTAND_ACTION) {
        return response;
    }
    let error = |status, msg: &str| bun_json(status, json!({ "error": msg }));
    if let Some(host) = repo.host.as_deref() {
        return error(
            StatusCode::BAD_REQUEST,
            &format!(
                "the graph is made on the checkout's own machine; {} is on {host}",
                repo.name
            ),
        );
    }
    if is_seed_path(&s.root, &repo.path) {
        return error(
            StatusCode::BAD_REQUEST,
            canopy_core::sprout::SEED_AGENT_REFUSAL,
        );
    }
    if method == Method::GET {
        return bun_json(
            StatusCode::OK,
            understand_info(&s, &repo.id, &repo.path).await,
        );
    }
    if method != Method::POST {
        return error(StatusCode::METHOD_NOT_ALLOWED, "GET or POST");
    }
    let fields = match object_body(&body) {
        Ok(b) => b,
        Err(response) => return *response,
    };
    let act = fields.get("act").and_then(Value::as_str);
    if act == Some("stop") {
        let stopped = s.understand.stop(&repo.path).await;
        return bun_json(StatusCode::OK, json!({ "stopped": stopped }));
    }
    if !matches!(act, Some("make" | "open" | "prepare")) {
        return error(
            StatusCode::BAD_REQUEST,
            "act is make, open, stop or prepare",
        );
    }
    if fields.get("note").is_some_and(|v| !v.is_string()) {
        return error(StatusCode::BAD_REQUEST, "note must be text");
    }
    if s.understand.plugin_info()["state"] != "ready" {
        let plugin = s.understand.start_prepare();
        return bun_json(
            StatusCode::ACCEPTED,
            json!({ "preparing": true, "plugin": plugin }),
        );
    }
    if act == Some("prepare") {
        return bun_json(
            StatusCode::OK,
            json!({ "plugin": s.understand.plugin_info() }),
        );
    }
    if act == Some("open") {
        return match s.understand.open(&repo.path).await {
            Ok((port, token)) => bun_json(StatusCode::OK, json!({ "port": port, "token": token })),
            Err((status, msg)) => error(status, &msg),
        };
    }
    if active_run(&s, &repo.id).is_some() {
        return error(
            StatusCode::CONFLICT,
            "a graph run is going on this repo already",
        );
    }
    let real = real_root(&repo.path);
    let real_str = real.to_string_lossy().into_owned();
    if let Some(refusal) = unsaved_refusal(&s.understand.unsaved(&real).await) {
        return error(StatusCode::CONFLICT, &refusal);
    }
    let folder = folder_of(&real);
    let info = s.understand.info(&real_str, None).await;
    if let Err(err) = keep_out_of_git(&real, folder).await {
        return error(StatusCode::INTERNAL_SERVER_ERROR, &err);
    }
    let plugin_dir = s.understand.plugin_dir().to_string_lossy().into_owned();
    let skill_dir = s.understand.skill_dir().to_string_lossy().into_owned();
    let scripts = skill_scripts(&s.understand.skill_dir());
    let spec = understand_spec(&UnderstandStart {
        plugin_dir: &plugin_dir,
        skill_dir: &skill_dir,
        scripts: &scripts,
        root: &real_str,
        folder,
        how: graph_run(
            info["state"].as_str().unwrap_or("none"),
            fields.get("full").and_then(Value::as_bool) == Some(true),
        ),
    });
    let raw = match config(&s).await {
        Ok(cfg) => cfg,
        Err(err) => return err.into_response(),
    };
    let run = start_repo_run_with_spec(
        &s,
        RepoStart {
            repo: &repo,
            workspace: None,
            action: "ask",
            note: fields.get("note").and_then(Value::as_str).unwrap_or(""),
            raw: &raw,
            on_branch: false,
            pr: false,
            priority: "interactive",
            device: device_name_of(&s, fields.get("client")),
            who: by_whom(&caller_of(&caller)),
            how: How {
                tools: Some(false),
                loadout: Some(canopy_core::coordinator::NO_LOADOUT.into()),
                ..Default::default()
            },
        },
        CustomStart {
            action: UNDERSTAND_ACTION.into(),
            spec,
            extras: canopy_core::runner::StartExtras {
                env: Some(understand_env(&s.config_dir)),
                plugin_dirs: Some(vec![plugin_dir]),
                ..Default::default()
            },
            claude_only: Some("the graph is made by Claude Code".into()),
        },
    )
    .await;
    match run {
        Ok(run) => bun_json(StatusCode::CREATED, json!(run)),
        Err(err) => err.response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Setup, about};
    use crate::gated::Gates;
    use crate::people::People;
    use canopy_core::exec::exec;
    use canopy_core::store::CanopyConfig;
    use tempfile::tempdir;

    async fn git(root: &Path, args: &[&str]) -> String {
        let mut command = vec![
            "git".to_string(),
            "-C".into(),
            root.to_string_lossy().into_owned(),
            "-c".into(),
            "user.email=t@example.com".into(),
            "-c".into(),
            "user.name=t".into(),
            "-c".into(),
            "commit.gpgsign=false".into(),
        ];
        command.extend(args.iter().map(|arg| (*arg).to_string()));
        let result = exec(&command, &ExecOptions::default()).await;
        assert_eq!(result.code, 0, "{}", result.stderr);
        js_trim(&result.stdout).to_string()
    }

    fn fake_copy(hub: &UnderstandHub) {
        let viewer = hub.plugin_dir().join("packages/viewer");
        std::fs::create_dir_all(viewer.join("bin/dist")).unwrap();
        std::fs::create_dir_all(viewer.join("dist")).unwrap();
        std::fs::copy(
            hub.source_dir().join("packages/viewer/bin/viewer.mjs"),
            viewer.join("bin/viewer.mjs"),
        )
        .unwrap();
        std::fs::write(
            viewer.join("bin/dist/staleness.js"),
            "export async function getGraphFreshnessBatch() { return {}; }\n",
        )
        .unwrap();
        std::fs::write(
            viewer.join("dist/index.html"),
            "<!doctype html><title>Understand Anything</title>\n",
        )
        .unwrap();
        std::fs::write(hub.plugin_dir().join(STAMP), "{}\n").unwrap();
    }

    #[test]
    fn source_key_skips_installs_builds_and_vendor_md() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "one").unwrap();
        std::fs::create_dir_all(dir.path().join("node_modules/x")).unwrap();
        std::fs::write(dir.path().join("node_modules/x/i.js"), "1").unwrap();
        std::fs::create_dir_all(dir.path().join("dist")).unwrap();
        std::fs::write(dir.path().join("dist/b.js"), "2").unwrap();
        assert_eq!(source_files(dir.path()), vec!["a.txt"]);
        let first = source_key(dir.path());
        assert_eq!(first.len(), 12);
        std::fs::write(dir.path().join("node_modules/x/i.js"), "changed").unwrap();
        assert_eq!(source_key(dir.path()), first);
        std::fs::write(dir.path().join("VENDOR.md"), "notes").unwrap();
        assert_eq!(source_key(dir.path()), first);
        std::fs::write(dir.path().join("a.txt"), "two").unwrap();
        assert_ne!(source_key(dir.path()), first);
    }

    #[test]
    fn vendored_copy_holds_expected_files_and_scripts() {
        let src = Path::new(&canopy_dir()).join("lib/understand-anything");
        let files = source_files(&src);
        assert!(files.iter().any(|f| f == ".claude-plugin/plugin.json"));
        assert!(files.iter().any(|f| f == "skills/understand/SKILL.md"));
        assert!(files.iter().any(|f| f == "bun.lock"));
        assert!(!files.iter().any(|f| f.starts_with("hooks/")));
        assert!(!files.iter().any(|f| f.starts_with("packages/mcp/")));
        let scripts = skill_scripts(&src.join("skills/understand"));
        assert!(scripts.iter().any(|s| s == "scan-project.mjs"));
        assert!(scripts.iter().any(|s| s == "merge-batch-graphs.py"));
    }

    #[tokio::test]
    async fn get_reads_a_scratch_graph_and_safe_folder_state() {
        let root = tempdir().unwrap();
        let app = root.path().join("app");
        tokio::fs::create_dir_all(&app).await.unwrap();
        git(&app, &["init", "-q"]).await;
        git(&app, &["commit", "-q", "--allow-empty", "-m", "init"]).await;
        let head = git(&app, &["rev-parse", "HEAD"]).await;
        tokio::fs::create_dir_all(app.join(".ua")).await.unwrap();
        tokio::fs::write(
            app.join(".ua/knowledge-graph.json"),
            json!({"project": {"analyzedAt": "2026-11-20T09:00:00.000Z", "gitCommitHash": head}, "nodes": [{"type": "file"}], "edges": [], "layers": [], "tour": []}).to_string(),
        )
        .await
        .unwrap();
        let config = root.path().join("config");
        tokio::fs::create_dir_all(&config).await.unwrap();
        let root_string = root.path().to_string_lossy().into_owned();
        let config_string = config.to_string_lossy().into_owned();
        let people_dir = config_string.clone();
        let state = AppState::start(Setup {
            root: root_string,
            config_dir: config_string,
            about: about("/r"),
            config: Box::new(|| Ok(CanopyConfig::default())),
            harnesses: Box::new(|| vec!["claude"]),
            people: Arc::new(People::new(&people_dir)),
            gates: Gates {
                tmux: false,
                chan: false,
                voice: false,
                evaluator: false,
            },
        })
        .await
        .unwrap();
        let info = understand_info(&state, "app", &app.to_string_lossy()).await;
        assert_eq!(info["state"], "graph");
        assert_eq!(info["folder"], ".ua");
        assert_eq!(info["nodes"], 1);
        assert_eq!(info["files"], 1);
        assert_eq!(info["behind"], 0);
        assert_eq!(info["changed"], 0);
        assert_eq!(info["plugin"]["state"], "unprepared");
        assert!(info["server"].is_null());
        assert!(info["run"].is_null());
        assert!(info["domain"].is_boolean());

        let state = Arc::new(state);
        let response = route(
            State(state.clone()),
            None,
            Method::GET,
            "/api/repos/understand?id=app".parse().unwrap(),
            Bytes::new(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), JSON_MAX as usize)
            .await
            .unwrap();
        let routed: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(routed["state"], "graph");
        assert_eq!(routed["folder"], ".ua");
        assert_eq!(routed["nodes"], 1);

        // Method validation and bad act
        let put = route(
            State(state.clone()),
            None,
            Method::PUT,
            "/api/repos/understand?id=app".parse().unwrap(),
            Bytes::new(),
        )
        .await;
        assert_eq!(put.status(), StatusCode::METHOD_NOT_ALLOWED);
        let bad = route(
            State(state.clone()),
            None,
            Method::POST,
            "/api/repos/understand?id=app".parse().unwrap(),
            Bytes::from_static(br#"{"act":"bogus"}"#),
        )
        .await;
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn a_graph_run_is_refused_in_words_that_name_the_uncommitted_files() {
        assert_eq!(unsaved_refusal(&[]), None);
        let two = unsaved_refusal(&["src/a.ts".into(), "notes.txt".into()]).unwrap();
        assert!(two.contains("(src/a.ts, notes.txt)"), "{two}");
        assert!(two.contains("commit or stash them first"), "{two}");
        let many: Vec<String> = (1..=8).map(|n| format!("f{n}.ts")).collect();
        let named = unsaved_refusal(&many).unwrap();
        assert!(
            named.contains("(f1.ts, f2.ts, f3.ts, f4.ts, f5.ts and 3 more)"),
            "{named}"
        );
    }

    /// The check asks the copy's own ignore filter, so the stand-in here is
    /// a core that ignores pictures, as upstream's defaults do.
    #[tokio::test]
    async fn the_files_a_graph_could_not_be_saved_over_are_the_uncommitted_ones_it_covers() {
        let dir = tempdir().unwrap();
        let cfg = dir.path().join("cfg");
        let repo = std::fs::canonicalize(dir.path()).unwrap().join("shop");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        let hub = UnderstandHub::new(cfg.to_str().unwrap());
        // a copy without its built core: nothing to ask, so nothing refused
        std::fs::write(repo.join("src/a.ts"), "export const a = 1;\n").unwrap();
        assert!(hub.unsaved(&repo).await.is_empty());

        let core = hub.plugin_dir().join("packages/core");
        std::fs::create_dir_all(core.join("dist")).unwrap();
        std::fs::write(core.join("package.json"), "{ \"type\": \"module\" }\n").unwrap();
        std::fs::write(
            core.join("dist/index.js"),
            "export function createIgnoreFilter() { return { isIgnored: (p) => p.endsWith('.png') }; }\n",
        )
        .unwrap();
        // no repository, then one with no commit: upstream checks at a commit
        assert!(hub.unsaved(&repo).await.is_empty());
        git(&repo, &["init", "-q"]).await;
        assert!(hub.unsaved(&repo).await.is_empty());
        std::fs::write(repo.join(".gitignore"), "out/\n").unwrap();
        git(&repo, &["add", "-A"]).await;
        git(&repo, &["commit", "-qm", "init"]).await;
        assert!(hub.unsaved(&repo).await.is_empty());

        // a changed file, a new one and a changed ignore file count; a
        // picture, a git-ignored folder and the graph's own folder do not
        std::fs::write(repo.join("src/a.ts"), "export const a = 2;\n").unwrap();
        std::fs::write(repo.join("notes.txt"), "x").unwrap();
        std::fs::write(repo.join(".gitignore"), "out/\ntmp/\n").unwrap();
        std::fs::write(repo.join("shot.png"), "x").unwrap();
        std::fs::create_dir_all(repo.join("out")).unwrap();
        std::fs::write(repo.join("out/b.js"), "x").unwrap();
        std::fs::create_dir_all(repo.join(".ua")).unwrap();
        std::fs::write(repo.join(".ua/knowledge-graph.json"), "{}").unwrap();
        assert_eq!(
            hub.unsaved(&repo).await,
            [".gitignore", "notes.txt", "src/a.ts"]
        );
    }

    #[tokio::test]
    async fn keep_out_of_git_and_viewer_lifecycle_match_bun() {
        let dir = tempdir().unwrap();
        let cfg = dir.path().join("cfg");
        let repo = dir.path().join("shop");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(
            repo.join("src/a.ts"),
            "export const add = (a: number, b: number) => a + b;\n",
        )
        .unwrap();
        git(&repo, &["init", "-q"]).await;
        git(&repo, &["add", "-A"]).await;
        git(&repo, &["commit", "-qm", "init"]).await;
        let head = git(&repo, &["rev-parse", "HEAD"]).await;

        keep_out_of_git(&repo, ".ua").await.unwrap();
        assert!(
            std::fs::read_to_string(repo.join(".ua/.gitignore"))
                .unwrap()
                .contains('*')
        );
        std::fs::write(repo.join(".ua/scratch.json"), "{}").unwrap();
        assert_eq!(git(&repo, &["status", "--porcelain"]).await, "");

        std::fs::create_dir_all(repo.join(".understand-anything")).unwrap();
        std::fs::write(repo.join(".understand-anything/knowledge-graph.json"), "{}").unwrap();
        git(&repo, &["add", ".understand-anything"]).await;
        keep_out_of_git(&repo, ".understand-anything")
            .await
            .unwrap();
        assert!(!repo.join(".understand-anything/.gitignore").exists());
        git(&repo, &["rm", "-rq", "--cached", ".understand-anything"]).await;
        std::fs::remove_dir_all(repo.join(".understand-anything")).unwrap();

        let hub = UnderstandHub::new(&cfg.to_string_lossy());
        let repo_str = repo.to_string_lossy().into_owned();
        assert_eq!(hub.plugin_info(), json!({ "state": "unprepared" }));
        assert!(
            hub.open(&repo_str)
                .await
                .unwrap_err()
                .1
                .contains("there is no graph here yet")
        );

        std::fs::write(
            repo.join(".ua/knowledge-graph.json"),
            json!({
                "version": "1.0.0",
                "project": {"name": "shop", "languages": ["typescript"], "frameworks": [], "description": "A shop.", "analyzedAt": "2026-11-20T09:00:00.000Z", "gitCommitHash": head},
                "nodes": [{"id": "file:src/a.ts", "type": "file", "name": "a.ts", "filePath": "src/a.ts", "summary": "Adds.", "tags": [], "complexity": "simple"}],
                "edges": [],
                "layers": [],
                "tour": [],
            })
            .to_string(),
        )
        .unwrap();
        assert!(
            hub.open(&repo_str)
                .await
                .unwrap_err()
                .1
                .contains("not ready")
        );

        fake_copy(&hub);
        assert_eq!(hub.plugin_info(), json!({ "state": "ready" }));
        let (port, token) = hub.open(&repo_str).await.unwrap();
        assert_eq!(token.len(), 32);
        assert_eq!(hub.live_server(&repo_str).await.map(|s| s.port), Some(port));
        assert_eq!(
            hub.info(&repo_str, None).await["server"],
            json!({ "port": port })
        );
        // Second open returns the same viewer
        assert_eq!(hub.open(&repo_str).await.unwrap(), (port, token.clone()));

        assert!(hub.stop(&repo_str).await);
        assert!(hub.live_server(&repo_str).await.is_none());
        assert!(!hub.stop(&repo_str).await);
    }

    // The real prepare installs from npm and builds, a minute or more, so it
    // runs only with CANOPY_UNDERSTAND_IT=1, which scripts/understand-update.ts
    // sets to try a new vendored copy.
    #[tokio::test]
    async fn a_prepare_installs_and_builds_the_plugin_into_the_config_dir() {
        if std::env::var_os("CANOPY_UNDERSTAND_IT").is_none() {
            return;
        }
        let dir = tempdir().unwrap();
        let cfg = dir.path().join("cfg");
        let repo = dir.path().join("shop");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(
            repo.join("src/a.ts"),
            "export const add = (a: number, b: number) => a + b;\n",
        )
        .unwrap();
        git(&repo, &["init", "-q"]).await;
        git(&repo, &["add", "-A"]).await;
        git(&repo, &["commit", "-qm", "init"]).await;
        let head = git(&repo, &["rev-parse", "HEAD"]).await;
        let repo_str = repo.to_string_lossy().into_owned();

        let hub = Arc::new(UnderstandHub::new(&cfg.to_string_lossy()));
        assert_eq!(hub.start_prepare(), json!({ "state": "preparing" }));
        assert_eq!(hub.start_prepare(), json!({ "state": "preparing" }));
        assert_eq!(hub.prepared_now().await, json!({ "state": "ready" }));
        let plugin = hub.plugin_dir();
        for built in [
            "packages/core/dist/index.js",
            "packages/viewer/dist/index.html",
            "packages/viewer/bin/dist/staleness.js",
        ] {
            assert!(plugin.join(built).exists(), "no {built} after the prepare");
        }

        std::fs::create_dir_all(repo.join(".ua")).unwrap();
        let scan = exec(
            &[
                "node".to_string(),
                hub.skill_dir()
                    .join("scan-project.mjs")
                    .to_string_lossy()
                    .into_owned(),
                repo_str.clone(),
                repo.join(".ua/scan.json").to_string_lossy().into_owned(),
            ],
            &ExecOptions {
                cwd: Some(repo_str.clone()),
                timeout_ms: Some(60_000),
                ..ExecOptions::default()
            },
        )
        .await;
        assert!(
            scan.stderr.contains("scan-project: filesScanned="),
            "{}",
            scan.stderr
        );
        assert_eq!(scan.code, 0);
        if !repo.join(".ua/knowledge-graph.json").exists() {
            std::fs::write(
                repo.join(".ua/knowledge-graph.json"),
                json!({
                    "version": "1.0.0",
                    "project": {"name": "shop", "languages": ["typescript"], "frameworks": [], "description": "A shop.", "analyzedAt": "2026-11-20T09:00:00.000Z", "gitCommitHash": head},
                    "nodes": [{"id": "file:src/a.ts", "type": "file", "name": "a.ts", "filePath": "src/a.ts", "summary": "Adds.", "tags": [], "complexity": "simple"}],
                    "edges": [],
                    "layers": [],
                    "tour": [],
                })
                .to_string(),
            )
            .unwrap();
        }

        let (port, token) = hub.open(&repo_str).await.unwrap();
        let mut conn = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        tokio::io::AsyncWriteExt::write_all(
            &mut conn,
            format!("GET /?token={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
        let mut page = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut conn, &mut page)
            .await
            .unwrap();
        assert!(page.contains("<div id=\"root\">"), "{page}");
        assert!(hub.stop(&repo_str).await);
    }
}
