//! Library metadata sync, the server half of `src/server/libsync.ts`.
//!
//! The pure flatten/stamp/merge rules live in `canopy_core::libsync`; this
//! module owns filesystem/network I/O, timers, serialized jobs, health, and
//! the adapter's locked compare-and-swap write.

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri, header};
use axum::response::Response;
use axum::routing::get;
use canopy_core::health::ProbeResult;
use canopy_core::jsjson::{stringify_compact, stringify_pretty};
use canopy_core::library::{NO_PYTHON, adapter_path, library_args};
use canopy_core::libsync::{
    Entries, JoinHow, Joined, LibFile, LibFiles, LibrarySyncMode, MergeOptions, SyncDoc, SyncState,
    adopt_doc, doc_of, file_of, flatten, merge, parse_sync_doc, parse_sync_state, seed_state,
    stamp_pass, unflatten,
};
use canopy_core::pathx::join;
use canopy_core::version::canopy_dir;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;

const SYNC_FILE: &str = "sync.json";
pub const PULL_EVERY: Duration = Duration::from_secs(60);
const PULL_TIMEOUT: Duration = Duration::from_secs(10);
const STAMP_DEBOUNCE: Duration = Duration::from_secs(1);
pub const LIBRARY_SYNC_CHECK: &str = "canopy:library-sync";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendEntry {
    pub name: String,
    pub public: Option<String>,
    pub tailnet: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LibrarySyncSettings {
    pub mode: LibrarySyncMode,
    pub self_name: Option<String>,
    pub backends: Vec<BackendEntry>,
}

impl LibrarySyncSettings {
    /// Read the normalized config shape the Bun server hands this hub.
    pub fn from_config(raw: &Value) -> Self {
        let mode = match raw.get("librarySync").and_then(Value::as_str) {
            Some("dry") => LibrarySyncMode::Dry,
            Some("on") => LibrarySyncMode::On,
            _ => LibrarySyncMode::Off,
        };
        // `self: null` is deliberately no self. The Bun server does not derive
        // a name for Library sync; an unset backend must be refused at seed.
        let self_name = raw
            .get("self")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .map(String::from);
        let mut backends = Vec::new();
        let mut seen = HashSet::new();
        for value in raw
            .get("backends")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(object) = value.as_object() else {
                continue;
            };
            let Some(name) = object
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
            else {
                continue;
            };
            if !seen.insert(name.to_string()) {
                continue;
            }
            backends.push(BackendEntry {
                name: name.into(),
                public: object
                    .get("public")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .map(String::from),
                tailnet: object
                    .get("tailnet")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .map(String::from),
            });
        }
        Self {
            mode,
            self_name,
            backends,
        }
    }
}

#[derive(Debug, Clone)]
struct ReadState {
    files: LibFiles,
    /// `null` means the file was absent; a string is its raw-file SHA-256.
    hashes: Map<String, Value>,
    scope: Vec<LibFile>,
    mtimes: Vec<(LibFile, f64)>,
    values: Entries,
}

#[derive(Debug, Clone)]
struct Stamped {
    read: ReadState,
    state: SyncState,
    self_name: String,
}

#[derive(Debug, Clone, Copy)]
enum WriteResult {
    Ok,
    Changed,
}

#[derive(Debug, Clone)]
pub struct LibrarySyncError {
    pub status: StatusCode,
    pub message: String,
}

impl LibrarySyncError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for LibrarySyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.message.fmt(f)
    }
}

impl std::error::Error for LibrarySyncError {}

struct Inner {
    last_mode: LibrarySyncMode,
    last_self: Option<String>,
    last_joined: Option<Joined>,
    error: Option<String>,
    peers: Map<String, Value>,
    accepting: HashSet<String>,
    metadata: Option<Vec<FileMetadata>>,
    stopped: bool,
    jobs: Vec<JoinHandle<()>>,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            last_mode: LibrarySyncMode::Off,
            last_self: None,
            last_joined: None,
            error: None,
            peers: Map::new(),
            accepting: HashSet::new(),
            metadata: None,
            stopped: false,
            jobs: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileMetadata {
    exists: bool,
    len: u64,
    modified_ns: u128,
}

pub type SettingsFn = Arc<dyn Fn() -> Result<LibrarySyncSettings, String> + Send + Sync>;

/// The server-side sync owner. It can seed/adopt before the lazy Library
/// worker starts, and refreshes that worker after a successful merge.
pub struct LibrarySync {
    root: String,
    config_dir: String,
    dir: String,
    canopy_dir: String,
    settings: SettingsFn,
    queue: AsyncMutex<()>,
    inner: Mutex<Inner>,
    refresh: Mutex<Option<Arc<crate::library::Library>>>,
    health: Mutex<Option<Arc<crate::health::HealthHub>>>,
    client: reqwest::Client,
    now: Arc<dyn Fn() -> f64 + Send + Sync>,
}

impl LibrarySync {
    pub fn new(
        root: impl Into<String>,
        config_dir: impl Into<String>,
        settings: SettingsFn,
    ) -> Arc<Self> {
        let root = root.into();
        let config_dir = config_dir.into();
        let canonical = std::fs::canonicalize(&root)
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| root.clone());
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(PULL_TIMEOUT)
            .timeout(PULL_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Arc::new(Self {
            root: canonical.clone(),
            dir: canopy_core::library::library_state_dir(&config_dir, &canonical),
            config_dir,
            canopy_dir: canopy_dir(),
            settings,
            queue: AsyncMutex::new(()),
            inner: Mutex::new(Inner::default()),
            refresh: Mutex::new(None),
            health: Mutex::new(None),
            client,
            now: Arc::new(|| canopy_core::types::now_ms() as f64),
        })
    }

    pub fn set_library(&self, library: Arc<crate::library::Library>) {
        *self.refresh.lock().unwrap_or_else(|e| e.into_inner()) = Some(library);
    }

    pub fn set_health(&self, health: Arc<crate::health::HealthHub>) {
        *self.health.lock().unwrap_or_else(|e| e.into_inner()) = Some(health);
        self.report_health();
    }

    pub fn start(self: &Arc<Self>) {
        let pulls = Arc::clone(self);
        let pull_job = tokio::spawn(async move {
            pulls.tick().await;
            let mut interval = tokio::time::interval(PULL_EVERY);
            interval.tick().await;
            loop {
                interval.tick().await;
                if pulls.is_stopped() {
                    return;
                }
                pulls.tick().await;
            }
        });
        let stamping = Arc::clone(self);
        let stamp_job = tokio::spawn(async move {
            let mut interval = tokio::time::interval(STAMP_DEBOUNCE);
            loop {
                interval.tick().await;
                if stamping.is_stopped() {
                    return;
                }
                let _ = stamping.stamp_if_changed().await;
            }
        });
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.stopped {
            pull_job.abort();
            stamp_job.abort();
        } else {
            inner.jobs.extend([pull_job, stamp_job]);
        }
    }

    pub fn stop(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.stopped = true;
        for job in inner.jobs.drain(..) {
            job.abort();
        }
    }

    fn is_stopped(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).stopped
    }

    fn settings(&self) -> Result<LibrarySyncSettings, LibrarySyncError> {
        (self.settings)()
            .map_err(|error| LibrarySyncError::new(StatusCode::INTERNAL_SERVER_ERROR, error))
    }

    fn update_last(&self, settings: &LibrarySyncSettings, joined: Option<Joined>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.last_mode = settings.mode;
        inner.last_self = settings.self_name.clone();
        inner.last_joined = joined;
    }

    async fn load_state(&self) -> Option<SyncState> {
        let raw = tokio::fs::read_to_string(join(&self.dir, SYNC_FILE))
            .await
            .ok()?;
        let value: Value = serde_json::from_str(&raw).ok()?;
        parse_sync_state(&value)
    }

    async fn save_state(&self, state: &SyncState) -> Result<(), LibrarySyncError> {
        tokio::fs::create_dir_all(&self.dir)
            .await
            .map_err(io_error)?;
        let path = join(&self.dir, SYNC_FILE);
        let tmp = join(&self.dir, ".sync.json.tmp");
        tokio::fs::write(&tmp, state_text(state))
            .await
            .map_err(io_error)?;
        tokio::fs::rename(tmp, path).await.map_err(io_error)
    }

    async fn read_state(&self) -> Result<ReadState, LibrarySyncError> {
        let mut files = LibFiles::default();
        let mut hashes = Map::new();
        let mut scope = Vec::new();
        let mut mtimes = Vec::new();
        for file in LibFile::ALL {
            let path = join(&self.dir, file.name());
            let bytes = match tokio::fs::read(&path).await {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    hashes.insert(file.name().into(), Value::Null);
                    continue;
                }
                Err(error) => return Err(io_error(error)),
            };
            let raw = String::from_utf8_lossy(&bytes).into_owned();
            hashes.insert(file.name().into(), Value::String(sha256(&raw)));
            let value: Value = serde_json::from_str(&raw).map_err(|_| {
                LibrarySyncError::new(
                    StatusCode::CONFLICT,
                    format!(
                        "{} does not parse, so no pass runs until it does",
                        file.name()
                    ),
                )
            })?;
            files.insert(file, value);
            scope.push(file);
            let mtime = tokio::fs::metadata(&path)
                .await
                .map_err(io_error)?
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_secs_f64() * 1000.0)
                .unwrap_or_else(|| (self.now)());
            mtimes.push((file, mtime));
        }
        Ok(ReadState {
            values: flatten(&files),
            files,
            hashes,
            scope,
            mtimes,
        })
    }

    async fn stamped_locked(&self) -> Result<Option<Stamped>, LibrarySyncError> {
        let settings = self.settings()?;
        let previous = self.load_state().await;
        self.update_last(
            &settings,
            previous.as_ref().map(|state| state.joined.clone()),
        );
        let Some(self_name) = settings.self_name else {
            return Ok(None);
        };
        let Some(previous) = previous else {
            return Ok(None);
        };
        let read = self.read_state().await?;
        let result = stamp_pass(
            &previous,
            &read.values,
            &read.scope,
            (self.now)(),
            &self_name,
        );
        if !result.changed.is_empty() {
            self.save_state(&result.state).await?;
        }
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).error = None;
        Ok(Some(Stamped {
            read,
            state: result.state,
            self_name,
        }))
    }

    async fn stamp_once(&self) -> Result<(), LibrarySyncError> {
        let _job = self.queue.lock().await;
        let result = self.stamped_locked().await;
        if let Err(error) = &result {
            self.set_error(error.message.clone());
        }
        result.map(|_| ())
    }

    /// Poll only the tracked files' metadata. The TypeScript implementation
    /// stamps on a debounced pathname watcher; doing the same with metadata
    /// keeps the idle timer cheap and avoids rereading all Library JSON and
    /// configuration every second.
    async fn stamp_if_changed(&self) -> Result<(), LibrarySyncError> {
        let snapshot = self.metadata_snapshot().await?;
        let changed = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let changed = inner.metadata.as_ref().is_none_or(|old| old != &snapshot);
            inner.metadata = Some(snapshot);
            changed
        };
        if changed {
            self.stamp_once().await?;
        }
        Ok(())
    }

    async fn metadata_snapshot(&self) -> Result<Vec<FileMetadata>, LibrarySyncError> {
        let mut snapshot = Vec::with_capacity(LibFile::ALL.len());
        for file in LibFile::ALL {
            let path = join(&self.dir, file.name());
            let metadata = match tokio::fs::metadata(path).await {
                Ok(metadata) => Some(metadata),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(io_error(error)),
            };
            let (exists, len, modified_ns) = match metadata {
                Some(metadata) => (
                    true,
                    metadata.len(),
                    metadata
                        .modified()
                        .ok()
                        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                        .map_or(0, |duration| duration.as_nanos()),
                ),
                None => (false, 0, 0),
            };
            snapshot.push(FileMetadata {
                exists,
                len,
                modified_ns,
            });
        }
        Ok(snapshot)
    }

    pub async fn tick(&self) {
        let result = async {
            let settings = self.settings()?;
            self.update_last(&settings, self.load_state().await.map(|state| state.joined));
            if settings.mode == LibrarySyncMode::Off {
                return Ok::<(), LibrarySyncError>(());
            }
            self.pull_all().await
        }
        .await;
        if let Err(error) = result {
            self.set_error(error.message);
        }
        self.report_health();
    }

    fn set_error(&self, error: String) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).error = Some(error);
    }

    pub async fn doc(&self) -> Result<Value, LibrarySyncError> {
        let _job = self.queue.lock().await;
        let stamped = self.stamped_locked().await?;
        let Some(stamped) = stamped else {
            let backend = self
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .last_self
                .clone()
                .unwrap_or_default();
            return Ok(serde_json::to_value(SyncDoc::NotReady { backend }).unwrap_or(Value::Null));
        };
        Ok(serde_json::to_value(doc_of(
            &stamped.self_name,
            &stamped.state,
            &stamped.read.values,
        ))
        .unwrap_or(Value::Null))
    }

    pub async fn status(&self) -> Result<Value, LibrarySyncError> {
        let settings = self.settings()?;
        let joined = self.load_state().await.map(|state| state.joined);
        self.update_last(&settings, joined.clone());
        let peers = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            settings
                .backends
                .iter()
                .filter(|backend| Some(backend.name.as_str()) != settings.self_name.as_deref())
                .map(|backend| {
                    let value = inner
                        .peers
                        .entry(backend.name.clone())
                        .or_insert_with(|| peer_value(&backend.name, backend.tailnet.as_deref()));
                    if let Some(object) = value.as_object_mut() {
                        object.insert(
                            "url".into(),
                            backend.tailnet.clone().map_or(Value::Null, Value::String),
                        );
                    }
                    value.clone()
                })
                .collect::<Vec<_>>()
        };
        let error = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .error
            .clone();
        Ok(json!({
            "mode": settings.mode,
            "self": settings.self_name,
            "joined": joined,
            "peers": peers,
            "error": error,
        }))
    }

    pub async fn pull_all(&self) -> Result<(), LibrarySyncError> {
        let _job = self.queue.lock().await;
        self.pull_all_locked().await
    }

    async fn pull_all_locked(&self) -> Result<(), LibrarySyncError> {
        let settings = self.settings()?;
        if settings.mode == LibrarySyncMode::Off {
            return Err(LibrarySyncError::new(
                StatusCode::CONFLICT,
                "librarySync is off in the config: set it to \"dry\" or \"on\" before a pull",
            ));
        }
        for backend in settings
            .backends
            .iter()
            .filter(|backend| Some(backend.name.as_str()) != settings.self_name.as_deref())
            .cloned()
            .collect::<Vec<_>>()
        {
            self.pull_locked(&backend, settings.mode == LibrarySyncMode::Dry)
                .await;
        }
        Ok(())
    }

    async fn pull_locked(&self, backend: &BackendEntry, dry: bool) {
        self.peer_mut(&backend.name, |peer| peer["at"] = json!((self.now)()));
        let accept = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .accepting
            .remove(&backend.name);
        let stamped = match self.stamped_locked().await {
            Ok(value) => value,
            Err(error) => {
                self.set_error(error.message);
                return;
            }
        };
        let Some(stamped) = stamped else { return };
        let doc = match self.fetch_doc(backend).await {
            Ok(doc) => doc,
            Err(error) => {
                self.peer_mut(&backend.name, |peer| peer["away"] = Value::String(error));
                return;
            }
        };
        self.peer_mut(&backend.name, |peer| peer["ok"] = json!((self.now)()));
        if !doc.is_ready() {
            self.peer_mut(&backend.name, |peer| {
                peer["away"] = Value::String(
                    "has not joined (canopy library sync --seed or --adopt there)".into(),
                );
            });
            return;
        }
        self.peer_mut(&backend.name, |peer| peer["away"] = Value::Null);
        let categories: Vec<_> = match &doc {
            SyncDoc::Ready { tombs, .. } => tombs
                .keys()
                .filter_map(|key| key.strip_prefix("cat:").map(String::from))
                .collect(),
            SyncDoc::NotReady { .. } => Vec::new(),
        };
        let busy = self.busy_categories(&categories).await;
        let keep = |name: &str| busy.contains(name);
        let mine_state = known_state(&stamped.state, &stamped.read.scope);
        let Some(result) = merge(
            (&mine_state, &stamped.read.values),
            &doc,
            MergeOptions {
                keep_category: Some(&keep),
                accept,
            },
        ) else {
            return;
        };
        self.peer_mut(&backend.name, |peer| {
            peer["kept"] = json!(result.kept_categories);
            peer["dry"] = json!(dry);
            peer["taken"] = json!(result.taken.len());
            peer["deleted"] = json!(result.deleted.len());
        });
        if let Some(held) = result.held {
            self.peer_mut(&backend.name, |peer| {
                peer["held"] = Value::String(format!(
                    "{held}; canopy library sync --accept {} lets it through",
                    backend.name
                ));
            });
            return;
        }
        self.peer_mut(&backend.name, |peer| peer["held"] = Value::Null);
        if dry {
            return;
        }
        if let Err(error) = self.apply(&stamped, &result.state, &result.values).await {
            self.set_error(error.message);
        }
    }

    async fn fetch_doc(&self, backend: &BackendEntry) -> Result<SyncDoc, String> {
        let Some(tailnet) = backend.tailnet.as_deref() else {
            return Err("no tailnet URL in its backends entry".into());
        };
        let target = format!("{}/api/library/sync", tailnet.trim_end_matches('/'));
        let response = self
            .client
            .get(target)
            .header("accept", "application/json")
            .send()
            .await
            .map_err(|error| format!("not answering ({error})"))?;
        if !response.status().is_success() {
            return Err(format!("answered {}", response.status().as_u16()));
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|_| "answered with something that is not a Library sync doc".to_string())?;
        let body = serde_json::from_slice(&bytes)
            .map_err(|_| "answered with something that is not a Library sync doc".to_string())?;
        let doc = parse_sync_doc(&body)
            .ok_or_else(|| "answered with something that is not a Library sync doc".to_string())?;
        if doc.backend() != backend.name {
            return Err(format!("answered as \"{}\"", doc.backend()));
        }
        Ok(doc)
    }

    async fn busy_categories(&self, names: &[String]) -> HashSet<String> {
        let mut result = HashSet::new();
        for name in names {
            if name.contains('/') || name.starts_with('.') {
                continue;
            }
            let Ok(mut entries) = tokio::fs::read_dir(join(&self.root, name)).await else {
                continue;
            };
            while let Ok(Some(entry)) = entries.next_entry().await {
                if entry.file_type().await.is_ok_and(|kind| kind.is_dir())
                    && !entry.file_name().to_string_lossy().starts_with('.')
                {
                    result.insert(name.clone());
                    break;
                }
            }
        }
        result
    }

    async fn apply(
        &self,
        stamped: &Stamped,
        merged: &SyncState,
        values: &Entries,
    ) -> Result<(), LibrarySyncError> {
        let next = unflatten(values, &stamped.read.files);
        let mut full = stamped.read.files.clone();
        for (file, value) in next.present() {
            full.insert(file, value.clone());
        }
        let state = stamped_only(merged, &full);
        if next.present().next().is_none() {
            if state_text(&state) != state_text(&stamped.state) {
                self.save_state(&state).await?;
            }
            return Ok(());
        }
        let mut expect = Map::new();
        let mut files = Map::new();
        for (file, value) in next.present() {
            let expected = stamped
                .read
                .hashes
                .get(file.name())
                .and_then(Value::as_str)
                .map(String::from);
            expect.insert(
                file.name().into(),
                expected.map_or(Value::Null, Value::String),
            );
            files.insert(file.name().into(), Value::String(file_text(value)));
        }
        files.insert(SYNC_FILE.into(), Value::String(state_text(&state)));
        match self.adapter_write(expect, files).await? {
            WriteResult::Changed => {
                self.inner.lock().unwrap_or_else(|e| e.into_inner()).error = None;
            }
            WriteResult::Ok => {
                let library = self
                    .refresh
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(library) = library {
                    let _ = library.refresh().await;
                }
            }
        }
        Ok(())
    }

    async fn adapter_write(
        &self,
        expect: Map<String, Value>,
        files: Map<String, Value>,
    ) -> Result<WriteResult, LibrarySyncError> {
        let adapter = adapter_path(&self.canopy_dir);
        let args = library_args(&adapter, &self.config_dir, &self.root);
        let payload =
            serde_json::to_vec(&json!({ "expect": expect, "files": files })).map_err(|error| {
                LibrarySyncError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
            })?;
        let mut command = Command::new("python3");
        command
            .arg("-u")
            .args(args)
            .arg("__sync-write")
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|_| LibrarySyncError::new(StatusCode::SERVICE_UNAVAILABLE, NO_PYTHON))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(&payload).await.map_err(io_error)?;
        }
        let output = child.wait_with_output().await.map_err(io_error)?;
        if output.status.code() == Some(3) {
            return Ok(WriteResult::Changed);
        }
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let detail = if stderr.is_empty() {
                output
                    .status
                    .code()
                    .map_or_else(|| "terminated".into(), |code| format!("exited {code}"))
            } else {
                stderr
            };
            return Err(LibrarySyncError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("the Library's sync write failed: {detail}"),
            ));
        }
        Ok(WriteResult::Ok)
    }

    pub async fn seed(&self) -> Result<(), LibrarySyncError> {
        let _job = self.queue.lock().await;
        let settings = self.settings()?;
        let Some(self_name) = settings.self_name.clone() else {
            return Err(LibrarySyncError::new(
                StatusCode::CONFLICT,
                "set self in the config first: a seed is stamped with this backend's name",
            ));
        };
        if let Some(previous) = self.load_state().await {
            return Err(LibrarySyncError::new(
                StatusCode::CONFLICT,
                format!(
                    "already joined ({}); remove sync.json to join again",
                    join_words(&previous.joined)
                ),
            ));
        }
        let read = self.read_state().await?;
        let state = seed_state(&read.values, &read.mtimes, &self_name, (self.now)());
        self.save_state(&state).await?;
        self.update_last(&settings, Some(state.joined));
        Ok(())
    }

    pub async fn adopt(&self, name: &str) -> Result<(), LibrarySyncError> {
        let _job = self.queue.lock().await;
        let settings = self.settings()?;
        let Some(self_name) = settings.self_name.clone() else {
            return Err(LibrarySyncError::new(
                StatusCode::CONFLICT,
                "set self in the config first",
            ));
        };
        let Some(backend) = settings
            .backends
            .iter()
            .find(|backend| backend.name == name && backend.name != self_name)
            .cloned()
        else {
            return Err(LibrarySyncError::new(
                StatusCode::NOT_FOUND,
                format!("no other backend named {name} in the config's backends"),
            ));
        };
        if let Some(previous) = self.load_state().await {
            return Err(LibrarySyncError::new(
                StatusCode::CONFLICT,
                format!(
                    "already joined ({}); a pull merges from here on, or remove sync.json to adopt again",
                    join_words(&previous.joined)
                ),
            ));
        }
        let doc = self.fetch_doc(&backend).await.map_err(|error| {
            LibrarySyncError::new(StatusCode::BAD_GATEWAY, format!("{name} {error}"))
        })?;
        if !doc.is_ready() {
            return Err(LibrarySyncError::new(
                StatusCode::CONFLICT,
                format!("{name} has not joined: seed it first"),
            ));
        }
        let read = self.read_state().await?;
        let adopted = adopt_doc(&doc, (self.now)()).ok_or_else(|| {
            LibrarySyncError::new(
                StatusCode::BAD_GATEWAY,
                "peer did not return a ready document",
            )
        })?;
        let next = unflatten(&adopted.values, &read.files);
        let mut full = read.files.clone();
        for (file, value) in next.present() {
            full.insert(file, value.clone());
        }
        let state = stamped_only(&adopted.state, &full);
        let mut expect = Map::new();
        let mut files = Map::new();
        for (file, value) in next.present() {
            let expected = read
                .hashes
                .get(file.name())
                .and_then(Value::as_str)
                .map(String::from);
            expect.insert(
                file.name().into(),
                expected.map_or(Value::Null, Value::String),
            );
            files.insert(file.name().into(), Value::String(file_text(value)));
        }
        files.insert(SYNC_FILE.into(), Value::String(state_text(&state)));
        if matches!(
            self.adapter_write(expect, files).await?,
            WriteResult::Changed
        ) {
            return Err(LibrarySyncError::new(
                StatusCode::CONFLICT,
                "a Library file changed during the adopt; run it again",
            ));
        }
        self.update_last(&settings, Some(state.joined));
        let library = self
            .refresh
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(library) = library {
            let _ = library.refresh().await;
        }
        Ok(())
    }

    pub async fn accept(&self, name: &str) -> Result<(), LibrarySyncError> {
        let settings = self.settings()?;
        if settings.mode == LibrarySyncMode::Off {
            return Err(LibrarySyncError::new(
                StatusCode::CONFLICT,
                "librarySync is off in the config: set it to \"dry\" or \"on\" before a pull",
            ));
        }
        let Some(backend) = settings
            .backends
            .iter()
            .find(|backend| {
                backend.name == name && Some(backend.name.as_str()) != settings.self_name.as_deref()
            })
            .cloned()
        else {
            return Err(LibrarySyncError::new(
                StatusCode::NOT_FOUND,
                format!("no other backend named {name} in the config's backends"),
            ));
        };
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .accepting
            .insert(name.into());
        let _job = self.queue.lock().await;
        self.pull_locked(&backend, settings.mode == LibrarySyncMode::Dry)
            .await;
        Ok(())
    }

    fn peer_mut(&self, name: &str, f: impl FnOnce(&mut Value)) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let peer = inner
            .peers
            .entry(name.to_string())
            .or_insert_with(|| peer_value(name, None));
        f(peer);
    }

    pub(crate) fn report_health(&self) {
        let health = self
            .health
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(health) = health else { return };
        let (mode, self_name, joined, error, peers) = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            (
                inner.last_mode,
                inner.last_self.clone(),
                inner.last_joined.clone(),
                inner.error.clone(),
                inner.peers.values().cloned().collect::<Vec<_>>(),
            )
        };
        let result = if mode == LibrarySyncMode::Off {
            ProbeResult::off_why("librarySync is off")
        } else if self_name.is_none() {
            ProbeResult::off_why("no self in the config")
        } else if joined.is_none() {
            ProbeResult::off_why("not joined: canopy library sync --seed, or --adopt <backend>")
        } else if let Some(error) = error {
            ProbeResult::Down {
                why: error,
                detail: None,
            }
        } else if let Some(held) = peers
            .iter()
            .find_map(|peer| peer.get("held").and_then(Value::as_str))
        {
            ProbeResult::Down {
                why: held.into(),
                detail: None,
            }
        } else {
            let words = peers
                .iter()
                .map(|peer| {
                    let name = peer.get("name").and_then(Value::as_str).unwrap_or("");
                    if let Some(away) = peer.get("away").and_then(Value::as_str) {
                        format!("{name} {away}")
                    } else if peer.get("dry").and_then(Value::as_bool).unwrap_or(false) {
                        format!("{name} pulled (dry)")
                    } else {
                        format!("{name} pulled")
                    }
                })
                .collect::<Vec<_>>();
            ProbeResult::Ok {
                detail: (!words.is_empty()).then(|| words.join(", ")),
            }
        };
        health.report(LIBRARY_SYNC_CHECK, result);
    }

    async fn action(&self, action: &str, backend: Option<&str>) -> Result<(), LibrarySyncError> {
        match action {
            "pull" => self.pull_all().await,
            "seed" => self.seed().await,
            "adopt" => {
                let name = backend
                    .filter(|name| !name.is_empty())
                    .ok_or_else(|| LibrarySyncError::new(StatusCode::BAD_REQUEST, ACTION_ERROR))?;
                self.adopt(name).await
            }
            "accept" => {
                let name = backend
                    .filter(|name| !name.is_empty())
                    .ok_or_else(|| LibrarySyncError::new(StatusCode::BAD_REQUEST, ACTION_ERROR))?;
                self.accept(name).await
            }
            _ => Err(LibrarySyncError::new(StatusCode::BAD_REQUEST, ACTION_ERROR)),
        }
    }
}

const ACTION_ERROR: &str =
    "action is \"pull\", \"seed\", or \"adopt\" or \"accept\" with a backend";

fn io_error(error: impl std::fmt::Display) -> LibrarySyncError {
    LibrarySyncError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

fn sha256(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn state_text(state: &SyncState) -> String {
    stringify_pretty(&serde_json::to_value(state).unwrap_or(Value::Null)) + "\n"
}

fn file_text(value: &Value) -> String {
    stringify_pretty(value) + "\n"
}

fn stamped_only(state: &SyncState, files: &LibFiles) -> SyncState {
    let values = flatten(files);
    let mut result = state.clone();
    result.entries.retain(|key, _| values.contains_key(key));
    result
}

/// The Bun pull passes only stamps for files that were present in this read;
/// stamps for an absent file must not suppress a peer's whole-file adoption.
fn known_state(state: &SyncState, scope: &[LibFile]) -> SyncState {
    let mut result = state.clone();
    result
        .entries
        .retain(|key, _| file_of(key).is_some_and(|file| scope.contains(&file)));
    result
}

fn peer_value(name: &str, url: Option<&str>) -> Value {
    json!({
        "name": name,
        "url": url,
        "at": null,
        "ok": null,
        "away": null,
        "held": null,
        "taken": 0,
        "deleted": 0,
        "kept": [],
        "dry": false,
    })
}

fn join_words(joined: &Joined) -> String {
    match (joined.how, joined.from.as_deref()) {
        (JoinHow::Seed, _) => "seed".into(),
        (JoinHow::Adopt, Some(from)) => format!("adopt from {from}"),
        (JoinHow::Adopt, None) => "adopt".into(),
    }
}

fn response(status: StatusCode, body: Value) -> Response {
    let mut response = Response::new(Body::from(stringify_compact(&body)));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    response
}

async fn doc(State(state): State<Arc<crate::app::AppState>>) -> Response {
    match state.library_sync.doc().await {
        Ok(body) => response(StatusCode::OK, body),
        Err(error) => response(error.status, json!({ "error": error.message })),
    }
}

async fn status(State(state): State<Arc<crate::app::AppState>>) -> Response {
    match state.library_sync.status().await {
        Ok(body) => response(StatusCode::OK, body),
        Err(error) => response(error.status, json!({ "error": error.message })),
    }
}

async fn action(State(state): State<Arc<crate::app::AppState>>, body: Bytes) -> Response {
    let value: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let object = value.as_object();
    let action = object
        .and_then(|object| object.get("action"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let backend = object
        .and_then(|object| object.get("backend"))
        .and_then(Value::as_str);
    match state.library_sync.action(action, backend).await {
        Ok(()) => {
            state.library_sync.report_health();
            match state.library_sync.status().await {
                Ok(body) => response(StatusCode::OK, body),
                Err(error) => response(error.status, json!({ "error": error.message })),
            }
        }
        Err(error) => response(error.status, json!({ "error": error.message })),
    }
}

async fn not_allowed(_method: Method, _uri: Uri) -> Response {
    response(
        StatusCode::METHOD_NOT_ALLOWED,
        json!({ "error": "Method not allowed" }),
    )
}

pub fn routes() -> Router<Arc<crate::app::AppState>> {
    Router::new()
        .route(
            "/api/library/sync",
            get(doc).post(action).fallback(not_allowed),
        )
        .route(
            "/api/library/sync/status",
            get(status).fallback(not_allowed),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex as StdMutex;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tempfile::TempDir;
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

    #[test]
    fn route_wire_not_ready_is_exact() {
        let value = serde_json::to_value(SyncDoc::NotReady {
            backend: "mac".into(),
        })
        .unwrap();
        assert_eq!(value, json!({ "backend": "mac", "ready": false }));
    }

    #[test]
    fn settings_preserve_an_unset_self_and_deduplicate_backends() {
        let settings = LibrarySyncSettings::from_config(&json!({
            "librarySync": "dry",
            "self": null,
            "backends": [
                { "name": "mac", "tailnet": "http://mac" },
                { "name": "mac", "tailnet": "http://other" }
            ]
        }));
        assert_eq!(settings.mode, LibrarySyncMode::Dry);
        assert_eq!(settings.self_name, None);
        assert_eq!(settings.backends.len(), 1);
        assert_eq!(settings.backends[0].tailnet.as_deref(), Some("http://mac"));
    }

    #[tokio::test]
    async fn seed_writes_the_state_dir_and_serves_an_empty_ready_doc() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("root");
        let config = scratch.path().join("config");
        std::fs::create_dir_all(&root).unwrap();
        let settings = Arc::new(|| {
            Ok(LibrarySyncSettings {
                mode: LibrarySyncMode::Off,
                self_name: Some("scratch".into()),
                backends: vec![],
            })
        });
        let sync = LibrarySync::new(root.to_str().unwrap(), config.to_str().unwrap(), settings);

        sync.seed().await.unwrap();

        assert!(
            tokio::fs::try_exists(join(&sync.dir, SYNC_FILE))
                .await
                .unwrap()
        );
        assert_eq!(
            sync.doc().await.unwrap(),
            json!({ "backend": "scratch", "ready": true, "entries": {}, "tombs": {} })
        );
    }

    struct TestSide {
        dir: PathBuf,
        settings: Arc<StdMutex<LibrarySyncSettings>>,
        hub: Arc<LibrarySync>,
    }

    struct DocServer {
        url: String,
        task: JoinHandle<()>,
    }

    impl Drop for DocServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    struct TestPair {
        _base: TempDir,
        clock: Arc<AtomicU64>,
        a: TestSide,
        b: TestSide,
        a_server: Option<DocServer>,
        b_server: Option<DocServer>,
    }

    fn categories(host: &str) -> Value {
        json!({
            "version": 1,
            "host_root": host,
            "helper_port": 7333,
            "terminal_app": if host.starts_with("/Users") { "Ghostty" } else { "Terminal" },
            "trusted_origins": [],
            "stale_days": 120,
            "ignore": ["skills"],
            "categories": {
                "apps": { "label": "Apps", "keywords": ["app"] },
                "tools": { "label": "Tools", "keywords": ["cli"] }
            },
            "overrides": {},
            "links": { "alpha": { "dev_port": 6101 } },
            "notes": { "alpha": "first note" }
        })
    }

    async fn write_json(path: &Path, value: &Value) {
        let text = serde_json::to_string_pretty(value).unwrap();
        tokio::fs::write(path, format!("{text}\n")).await.unwrap();
    }

    async fn read_json(path: &Path) -> Value {
        let text = tokio::fs::read_to_string(path).await.unwrap();
        serde_json::from_str(&text).unwrap()
    }

    async fn make_side(base: &Path, name: &str, host: &str, clock: &Arc<AtomicU64>) -> TestSide {
        let root = base.join(name).join("dev");
        let config_dir = base.join(name).join("config");
        tokio::fs::create_dir_all(root.join("apps/alpha"))
            .await
            .unwrap();
        tokio::fs::create_dir_all(root.join("tools")).await.unwrap();
        tokio::fs::create_dir_all(&config_dir).await.unwrap();
        let canonical = std::fs::canonicalize(&root).unwrap();
        let dir = PathBuf::from(canopy_core::library::library_state_dir(
            config_dir.to_str().unwrap(),
            canonical.to_str().unwrap(),
        ));
        tokio::fs::create_dir_all(&dir).await.unwrap();
        write_json(&dir.join("categories.json"), &categories(host)).await;
        write_json(&dir.join("tags.json"), &json!({ "alpha": ["react"] })).await;
        tokio::fs::write(&dir.join("references.json"), "[]\n")
            .await
            .unwrap();
        let settings = Arc::new(StdMutex::new(LibrarySyncSettings {
            mode: LibrarySyncMode::On,
            self_name: Some(name.to_string()),
            backends: vec![],
        }));
        let settings_ref = settings.clone();
        let mut hub = LibrarySync::new(
            root.to_str().unwrap(),
            config_dir.to_str().unwrap(),
            Arc::new(move || {
                Ok(settings_ref
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone())
            }),
        );
        let clock_ref = clock.clone();
        Arc::get_mut(&mut hub).unwrap().now =
            Arc::new(move || clock_ref.load(Ordering::SeqCst) as f64);
        TestSide { dir, settings, hub }
    }

    async fn serve_doc(hub: State<Arc<LibrarySync>>) -> Response {
        match hub.0.doc().await {
            Ok(body) => response(StatusCode::OK, body),
            Err(error) => response(error.status, json!({ "error": error.message })),
        }
    }

    async fn start_doc_server(hub: Arc<LibrarySync>) -> DocServer {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/api/library/sync", get(serve_doc))
            .with_state(hub);
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        DocServer { url, task }
    }

    fn set_backends(side: &TestSide, backends: Vec<BackendEntry>) {
        side.settings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .backends = backends;
    }

    fn set_mode(side: &TestSide, mode: LibrarySyncMode) {
        side.settings.lock().unwrap_or_else(|e| e.into_inner()).mode = mode;
    }

    fn backend(name: &str, url: &str) -> BackendEntry {
        BackendEntry {
            name: name.into(),
            public: None,
            tailnet: Some(url.into()),
        }
    }

    impl TestPair {
        async fn new() -> Self {
            let base = tempfile::tempdir().unwrap();
            let clock = Arc::new(AtomicU64::new(
                canopy_core::types::now_ms() as u64 + 10_000_000,
            ));
            let a = make_side(base.path(), "mac", "/Users/ericbaruch/dev", &clock).await;
            let b = make_side(base.path(), "mini", "/home/eric/dev", &clock).await;
            let a_server = start_doc_server(a.hub.clone()).await;
            let b_server = start_doc_server(b.hub.clone()).await;
            set_backends(&a, vec![backend("mini", &b_server.url)]);
            set_backends(&b, vec![backend("mac", &a_server.url)]);
            Self {
                _base: base,
                clock,
                a,
                b,
                a_server: Some(a_server),
                b_server: Some(b_server),
            }
        }

        fn at(&self, offset: u64) {
            let base = self.clock.load(Ordering::SeqCst);
            self.clock.store(base + offset, Ordering::SeqCst);
        }

        async fn join(&self) {
            assert_eq!(post(&self.a, json!({ "action": "seed" })).await.0, 200);
            self.at(2_000);
            assert_eq!(
                post(&self.b, json!({ "action": "adopt", "backend": "mac" }))
                    .await
                    .0,
                200
            );
        }

        async fn stop_a_server(&mut self) {
            self.a_server.take();
        }

        async fn restart_a_server(&mut self) {
            let server = start_doc_server(self.a.hub.clone()).await;
            set_backends(&self.b, vec![backend("mac", &server.url)]);
            self.a_server = Some(server);
        }
    }

    async fn post(side: &TestSide, body: Value) -> (u16, Value) {
        let object = body.as_object();
        let action_name = object
            .and_then(|object| object.get("action"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let backend_name = object
            .and_then(|object| object.get("backend"))
            .and_then(Value::as_str);
        match side.hub.action(action_name, backend_name).await {
            Ok(()) => (200, side.hub.status().await.unwrap()),
            Err(error) => (error.status.as_u16(), json!({ "error": error.message })),
        }
    }

    async fn status(side: &TestSide) -> Value {
        side.hub.status().await.unwrap()
    }

    fn peer<'a>(status: &'a Value, name: &str) -> &'a Value {
        status["peers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|value| value["name"] == name)
            .unwrap()
    }

    async fn joined_pair() -> TestPair {
        let pair = TestPair::new().await;
        pair.join().await;
        pair
    }

    #[tokio::test]
    async fn two_backends_before_a_join_serve_nothing_and_take_nothing() {
        let pair = TestPair::new().await;
        let doc = pair.a.hub.doc().await.unwrap();
        assert_eq!(doc, json!({ "backend": "mac", "ready": false }));
        pair.b.hub.pull_all().await.unwrap();
        assert!(status(&pair.b).await["joined"].is_null());
    }

    #[tokio::test]
    async fn adopt_from_a_backend_that_has_not_joined_is_refused() {
        let pair = TestPair::new().await;
        let (code, body) = post(&pair.b, json!({ "action": "adopt", "backend": "mac" })).await;
        assert_eq!(code, 409);
        assert!(body["error"].as_str().unwrap().contains("has not joined"));
    }

    #[tokio::test]
    async fn seed_and_adopt_keep_the_adopters_host_keys_and_make_a_backup() {
        let pair = TestPair::new().await;
        write_json(
            &pair.a.dir.join("tags.json"),
            &json!({ "alpha": ["react", "firebase"] }),
        )
        .await;
        assert_eq!(post(&pair.a, json!({ "action": "seed" })).await.0, 200);
        assert_eq!(post(&pair.a, json!({ "action": "seed" })).await.0, 409);
        pair.at(2_000);
        let (code, body) = post(&pair.b, json!({ "action": "adopt", "backend": "mac" })).await;
        assert_eq!(code, 200);
        assert_eq!(body["joined"]["from"], "mac");
        assert_eq!(
            read_json(&pair.b.dir.join("tags.json")).await["alpha"],
            json!(["react", "firebase"])
        );
        let categories = read_json(&pair.b.dir.join("categories.json")).await;
        assert_eq!(categories["host_root"], "/home/eric/dev");
        assert_eq!(categories["terminal_app"], "Terminal");
        let backups = tokio::fs::read_dir(pair.b.dir.join("sync-backups"))
            .await
            .unwrap()
            .next_entry()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            read_json(&backups.path().join("tags.json")).await["alpha"],
            json!(["react"])
        );
    }

    #[tokio::test]
    async fn a_tag_made_on_the_seed_reaches_the_adopter_on_pull() {
        let pair = joined_pair().await;
        pair.at(1_000);
        write_json(
            &pair.a.dir.join("tags.json"),
            &json!({ "alpha": ["react", "firebase", "vite"], "beta": ["cli"] }),
        )
        .await;
        pair.b.hub.pull_all().await.unwrap();
        assert_eq!(
            read_json(&pair.b.dir.join("tags.json")).await,
            json!({ "alpha": ["react", "firebase", "vite"], "beta": ["cli"] })
        );
        let status_value = status(&pair.b).await;
        let peer = peer(&status_value, "mac");
        assert_eq!(peer["taken"], 2);
        assert_eq!(peer["deleted"], 0);
        assert!(peer["away"].is_null());
        assert!(peer["held"].is_null());
    }

    #[tokio::test]
    async fn a_note_deleted_on_the_adopter_reaches_the_seed_without_host_key_loss() {
        let pair = joined_pair().await;
        pair.at(1_000);
        let mut categories_value = read_json(&pair.b.dir.join("categories.json")).await;
        categories_value["notes"] = json!({});
        write_json(&pair.b.dir.join("categories.json"), &categories_value).await;
        pair.a.hub.pull_all().await.unwrap();
        let categories_value = read_json(&pair.a.dir.join("categories.json")).await;
        assert_eq!(categories_value["notes"], json!({}));
        assert_eq!(categories_value["host_root"], "/Users/ericbaruch/dev");
        assert_eq!(categories_value["terminal_app"], "Ghostty");
    }

    #[tokio::test]
    async fn the_newer_of_two_edits_to_one_entry_wins_on_both_sides() {
        let pair = joined_pair().await;
        pair.at(1_000);
        write_json(
            &pair.a.dir.join("tags.json"),
            &json!({ "alpha": ["mac-edit"], "beta": ["cli"] }),
        )
        .await;
        pair.a.hub.pull_all().await.unwrap();
        pair.at(1_000);
        write_json(
            &pair.b.dir.join("tags.json"),
            &json!({ "alpha": ["mini-edit"], "beta": ["cli"] }),
        )
        .await;
        pair.b.hub.pull_all().await.unwrap();
        pair.a.hub.pull_all().await.unwrap();
        assert_eq!(
            read_json(&pair.b.dir.join("tags.json")).await["alpha"],
            json!(["mini-edit"])
        );
        assert_eq!(
            read_json(&pair.a.dir.join("tags.json")).await["alpha"],
            json!(["mini-edit"])
        );
    }

    #[tokio::test]
    async fn a_deleted_busy_category_is_kept_on_the_adopter() {
        let pair = joined_pair().await;
        pair.at(1_000);
        let mut categories_value = read_json(&pair.a.dir.join("categories.json")).await;
        categories_value["categories"] =
            json!({ "tools": { "label": "Tools", "keywords": ["cli"] } });
        write_json(&pair.a.dir.join("categories.json"), &categories_value).await;
        pair.b.hub.pull_all().await.unwrap();
        let categories_value = read_json(&pair.b.dir.join("categories.json")).await;
        let mut names = categories_value["categories"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, ["apps", "tools"]);
        assert_eq!(
            peer(&status(&pair.b).await, "mac")["kept"],
            json!(["cat:apps"])
        );
    }

    #[tokio::test]
    async fn a_mass_deletion_is_held_until_the_peer_is_accepted() {
        let pair = joined_pair().await;
        pair.at(1_000);
        let many = (0..30)
            .map(|i| (format!("p{i}"), json!(["x"])))
            .collect::<Map<_, _>>();
        write_json(&pair.a.dir.join("tags.json"), &Value::Object(many)).await;
        pair.b.hub.pull_all().await.unwrap();
        assert_eq!(
            read_json(&pair.b.dir.join("tags.json"))
                .await
                .as_object()
                .unwrap()
                .len(),
            30
        );
        pair.at(1_000);
        write_json(&pair.a.dir.join("tags.json"), &json!({})).await;
        pair.b.hub.pull_all().await.unwrap();
        assert_eq!(
            read_json(&pair.b.dir.join("tags.json"))
                .await
                .as_object()
                .unwrap()
                .len(),
            30
        );
        assert!(
            peer(&status(&pair.b).await, "mac")["held"]
                .as_str()
                .unwrap()
                .contains("--accept mac")
        );
        assert_eq!(
            post(&pair.b, json!({ "action": "accept", "backend": "mac" }))
                .await
                .0,
            200
        );
        assert_eq!(read_json(&pair.b.dir.join("tags.json")).await, json!({}));
    }

    #[tokio::test]
    async fn dry_mode_reports_the_peer_change_without_writing() {
        let pair = joined_pair().await;
        set_mode(&pair.b, LibrarySyncMode::Dry);
        pair.at(1_000);
        write_json(&pair.a.dir.join("tags.json"), &json!({ "dry": ["run"] })).await;
        pair.b.hub.pull_all().await.unwrap();
        assert_eq!(
            read_json(&pair.b.dir.join("tags.json")).await,
            json!({ "alpha": ["react"] })
        );
        let status_value = status(&pair.b).await;
        let peer = peer(&status_value, "mac");
        assert_eq!(peer["dry"], true);
        assert_eq!(peer["taken"], 1);
    }

    #[tokio::test]
    async fn a_malformed_library_file_stops_the_pass_and_clears_after_repair() {
        let pair = joined_pair().await;
        tokio::fs::write(pair.b.dir.join("tags.json"), "{ not json")
            .await
            .unwrap();
        pair.b.hub.pull_all().await.unwrap();
        assert_eq!(
            tokio::fs::read_to_string(pair.b.dir.join("tags.json"))
                .await
                .unwrap(),
            "{ not json"
        );
        assert!(
            status(&pair.b).await["error"]
                .as_str()
                .unwrap()
                .contains("tags.json does not parse")
        );
        write_json(&pair.b.dir.join("tags.json"), &json!({})).await;
        pair.b.hub.pull_all().await.unwrap();
        assert!(status(&pair.b).await["error"].is_null());
    }

    #[tokio::test]
    async fn an_unreachable_backend_is_reported_as_away_not_as_a_hub_error() {
        let pair = joined_pair().await;
        let mut backends = pair.b.settings.lock().unwrap().backends.clone();
        backends.push(backend("gpd", "http://127.0.0.1:9"));
        set_backends(&pair.b, backends);
        pair.b.hub.pull_all().await.unwrap();
        let status = status(&pair.b).await;
        assert!(status["error"].is_null());
        assert!(
            peer(&status, "gpd")["away"]
                .as_str()
                .unwrap()
                .contains("not answering")
        );
    }

    #[tokio::test]
    async fn pull_is_refused_while_off_and_succeeds_after_turning_on() {
        let pair = joined_pair().await;
        pair.at(1_000);
        write_json(
            &pair.a.dir.join("tags.json"),
            &json!({ "alpha": ["react"], "off": ["edit"] }),
        )
        .await;
        set_mode(&pair.b, LibrarySyncMode::Off);
        let (code, body) = post(&pair.b, json!({ "action": "pull" })).await;
        assert_eq!(code, 409);
        assert!(body["error"].as_str().unwrap().contains("off"));
        assert_eq!(
            read_json(&pair.b.dir.join("tags.json")).await,
            json!({ "alpha": ["react"] })
        );
        set_mode(&pair.b, LibrarySyncMode::On);
        pair.b.hub.pull_all().await.unwrap();
        assert_eq!(
            read_json(&pair.b.dir.join("tags.json")).await,
            json!({ "alpha": ["react"], "off": ["edit"] })
        );
    }

    #[tokio::test]
    async fn accept_spent_on_an_away_peer_does_not_bypass_a_later_mass_hold() {
        let mut pair = joined_pair().await;
        pair.at(1_000);
        let many = (0..30)
            .map(|i| (format!("t{i}"), json!(["x"])))
            .collect::<Map<_, _>>();
        write_json(&pair.a.dir.join("tags.json"), &Value::Object(many)).await;
        pair.b.hub.pull_all().await.unwrap();
        assert_eq!(
            read_json(&pair.b.dir.join("tags.json"))
                .await
                .as_object()
                .unwrap()
                .len(),
            30
        );
        pair.stop_a_server().await;
        assert_eq!(
            post(&pair.b, json!({ "action": "accept", "backend": "mac" }))
                .await
                .0,
            200
        );
        assert!(
            peer(&status(&pair.b).await, "mac")["away"]
                .as_str()
                .unwrap()
                .contains("not answering")
        );
        pair.restart_a_server().await;
        pair.at(1_000);
        write_json(&pair.a.dir.join("tags.json"), &json!({})).await;
        pair.b.hub.pull_all().await.unwrap();
        assert_eq!(
            read_json(&pair.b.dir.join("tags.json"))
                .await
                .as_object()
                .unwrap()
                .len(),
            30
        );
        assert!(
            peer(&status(&pair.b).await, "mac")["held"]
                .as_str()
                .unwrap()
                .contains("--accept mac")
        );
        assert_eq!(
            post(&pair.b, json!({ "action": "accept", "backend": "mac" }))
                .await
                .0,
            200
        );
        assert_eq!(read_json(&pair.b.dir.join("tags.json")).await, json!({}));
    }

    #[tokio::test]
    async fn a_missing_library_file_is_adopted_whole_without_deleting_the_peer() {
        let pair = joined_pair().await;
        pair.at(1_000);
        write_json(
            &pair.a.dir.join("tags.json"),
            &json!({ "x": ["1"], "y": ["2"], "z": ["3"] }),
        )
        .await;
        pair.b.hub.pull_all().await.unwrap();
        tokio::fs::remove_file(pair.b.dir.join("tags.json"))
            .await
            .unwrap();
        pair.at(1_000);
        write_json(
            &pair.a.dir.join("tags.json"),
            &json!({ "x": ["1"], "y": ["2"], "z": ["3"], "w": ["4"] }),
        )
        .await;
        pair.b.hub.pull_all().await.unwrap();
        assert_eq!(
            read_json(&pair.b.dir.join("tags.json")).await,
            json!({ "x": ["1"], "y": ["2"], "z": ["3"], "w": ["4"] })
        );
        pair.at(1_000);
        pair.a.hub.pull_all().await.unwrap();
        assert_eq!(
            read_json(&pair.a.dir.join("tags.json")).await,
            json!({ "x": ["1"], "y": ["2"], "z": ["3"], "w": ["4"] })
        );
        assert_eq!(peer(&status(&pair.a).await, "mini")["deleted"], 0);
        assert!(peer(&status(&pair.a).await, "mini")["held"].is_null());
    }

    #[tokio::test]
    async fn adopt_on_a_joined_backend_is_refused() {
        let pair = joined_pair().await;
        let (code, body) = post(&pair.b, json!({ "action": "adopt", "backend": "mac" })).await;
        assert_eq!(code, 409);
        assert!(body["error"].as_str().unwrap().contains("already joined"));
    }

    #[tokio::test]
    async fn adopting_before_a_local_categories_file_exists_does_not_tombstone_peer_categories() {
        let pair = TestPair::new().await;
        pair.join().await;
        pair.at(1_000);
        write_json(
            &pair.a.dir.join("tags.json"),
            &json!({ "x": ["1"], "y": ["2"], "z": ["3"], "w": ["4"] }),
        )
        .await;
        pair.b.hub.pull_all().await.unwrap();

        let c = make_side(pair._base.path(), "c", "/home/eric/dev", &pair.clock).await;
        let c_server = start_doc_server(c.hub.clone()).await;
        let a_url = pair.a_server.as_ref().unwrap().url.clone();
        set_backends(&c, vec![backend("mac", &a_url)]);
        let mut a_backends = vec![backend("mini", &pair.b_server.as_ref().unwrap().url)];
        a_backends.push(backend("c", &c_server.url));
        set_backends(&pair.a, a_backends);
        tokio::fs::remove_file(c.dir.join("categories.json"))
            .await
            .unwrap();
        assert_eq!(
            post(&c, json!({ "action": "adopt", "backend": "mac" }))
                .await
                .0,
            200
        );
        assert_eq!(
            read_json(&c.dir.join("tags.json")).await,
            json!({ "x": ["1"], "y": ["2"], "z": ["3"], "w": ["4"] })
        );
        pair.at(1_000);
        let fresh = json!({
            "version": 1,
            "host_root": "/home/eric/dev",
            "helper_port": 7333,
            "terminal_app": "Terminal",
            "trusted_origins": [],
            "stale_days": 120,
            "ignore": ["skills"],
            "categories": { "misc": { "label": "Misc", "keywords": [] } },
            "overrides": {},
            "links": {},
            "notes": {}
        });
        write_json(&c.dir.join("categories.json"), &fresh).await;
        c.hub.pull_all().await.unwrap();
        pair.at(1_000);
        pair.a.hub.pull_all().await.unwrap();
        let mut names = read_json(&pair.a.dir.join("categories.json")).await["categories"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, ["apps", "misc", "tools"]);
        assert_eq!(peer(&status(&pair.a).await, "c")["deleted"], 0);
        assert!(peer(&status(&pair.a).await, "c")["held"].is_null());
    }

    #[tokio::test]
    async fn the_adapter_locked_write_refuses_a_changed_hash() {
        let pair = joined_pair().await;
        let mut expect = Map::new();
        expect.insert("tags.json".into(), Value::String("0".repeat(64)));
        let mut files = Map::new();
        files.insert("tags.json".into(), Value::String("{}\n".into()));
        assert!(matches!(
            pair.b.hub.adapter_write(expect, files).await.unwrap(),
            WriteResult::Changed
        ));
    }

    #[tokio::test]
    async fn the_adapter_locked_write_rejects_a_path_outside_the_library_state() {
        let pair = joined_pair().await;
        let mut files = Map::new();
        files.insert("../escape.json".into(), Value::String("{}".into()));
        let error = pair
            .b
            .hub
            .adapter_write(Map::new(), files)
            .await
            .unwrap_err();
        assert!(error.message.contains("may not write"));
    }
}
