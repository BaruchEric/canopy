//! The warm worktree pool (`src/server/warm.ts`, FR-039 plan 1): prepared
//! detached worktrees per repo under `<config>/worktrees/<repoKey>/warm-<n>`,
//! their durable `warm.json` record, refill ticks, `take` on branch start,
//! `prune`, health probe, and `/api/worktrees` routes.

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use canopy_core::exec::git;
use canopy_core::gates::{LOCKFILES, read_gates};
use canopy_core::health::ProbeResult;
use canopy_core::pathx::{basename, dirname, join, resolve};
use canopy_core::types::{Repo, now_ms};
use canopy_core::warm::{
    LockfileStamp, WARM_MAX, WARM_RECORD, WARM_TICK, WarmFail, WarmRecord, WarmTree, free_bytes,
    is_warm_name, next_refill, over_want, parse_warm_record, reconcile, same_stamp, stale_why,
    warm_for, warm_name, worktrees_probe,
};
use canopy_core::worktree::{
    ahead_of, current_branch, default_branch, detached_tree, list_warm_tree_dirs, mid_rebase,
    remove_run_tree, repo_key, rev_of, take_warm, tree_size, worktrees_root,
};
use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, UNIX_EPOCH};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::app::AppState;
use crate::scenarios::CheckOutcome;

/// Read the first lockfile present in `dir`, matching `readLockfileStamp` in
/// `src/server/warm.ts`.
pub fn read_lockfile_stamp(dir: &str) -> Option<LockfileStamp> {
    for name in LOCKFILES {
        let p = join(dir, name);
        let Ok(meta) = std::fs::metadata(&p) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64() * 1000.0)
            .unwrap_or(0.0);
        return Some(LockfileStamp {
            name: (*name).to_string(),
            size: meta.len(),
            mtime,
        });
    }
    None
}

/// What `take()` returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Take {
    Took { setup_again: bool },
    None { wanted: bool },
}

/// External hooks for `WarmPool`, injectable for deterministic tests.
pub trait WarmDeps: Send + Sync {
    fn root(&self) -> String;
    fn repos(&self) -> BoxFuture<'static, Vec<Repo>>;
    fn want(&self, repo_path: String) -> BoxFuture<'static, usize>;
    fn set_want(
        &self,
        repo_path: String,
        n: Option<u32>,
    ) -> BoxFuture<'static, Result<usize, String>>;
    fn gates(&self, repo_path: String) -> BoxFuture<'static, Result<Value, String>> {
        Box::pin(async move {
            tokio::task::spawn_blocking(move || read_gates(&repo_path).map_err(|e| e.message))
                .await
                .map_err(|e| e.to_string())?
        })
    }
    fn setup(&self, dir: String, line: String) -> BoxFuture<'static, CheckOutcome> {
        Box::pin(async move { crate::landing::run_gate(&dir, &line).await })
    }
    fn landing(&self) -> Value;
    fn landing_busy(&self, repo_path: &str) -> bool;
    fn remove_orphan(
        &self,
        dir: String,
        assert_owner: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
    ) -> BoxFuture<'static, Result<(), String>>;
    fn task_in(&self, _dir: String) -> BoxFuture<'static, Option<Value>> {
        Box::pin(async { None })
    }
    fn free_bytes(&self, dir: String) -> BoxFuture<'static, f64> {
        Box::pin(async move {
            tokio::task::spawn_blocking(move || free_bytes(&dir).unwrap_or(0.0))
                .await
                .unwrap_or(0.0)
        })
    }
    fn broadcast(&self, worktrees: Value);
    fn now(&self) -> f64 {
        now_ms() as f64
    }
    fn every(&self) -> Duration {
        Duration::from_millis(WARM_TICK)
    }
}

/// Production `WarmDeps` wired into `AppState`.
pub struct ServerWarmDeps {
    root: String,
    config_dir: String,
    me: crate::branches::Me,
}

impl ServerWarmDeps {
    pub fn new(config_dir: &str, me: crate::branches::Me) -> Self {
        Self {
            root: resolve(&worktrees_root(config_dir)),
            config_dir: config_dir.to_string(),
            me,
        }
    }

    fn state(&self) -> Option<Arc<AppState>> {
        self.me.get().and_then(Weak::upgrade)
    }
}

impl WarmDeps for ServerWarmDeps {
    fn root(&self) -> String {
        self.root.clone()
    }

    fn repos(&self) -> BoxFuture<'static, Vec<Repo>> {
        let s = self.state();
        Box::pin(async move {
            match s {
                Some(s) => s.result.read().await.repos.clone(),
                None => Vec::new(),
            }
        })
    }

    fn want(&self, repo_path: String) -> BoxFuture<'static, usize> {
        let s = self.state();
        let dir = self.config_dir.clone();
        Box::pin(async move {
            let raw = match s {
                Some(s) => (s.config)().ok().map(|c| c.raw),
                None => canopy_core::store::load_config_at(&dir).ok(),
            };
            raw.map(|r| clamp_count(warm_for(&r, &repo_path)))
                .unwrap_or(0)
        })
    }

    fn set_want(
        &self,
        repo_path: String,
        n: Option<u32>,
    ) -> BoxFuture<'static, Result<usize, String>> {
        let dir = self.config_dir.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                canopy_core::store::set_warm_at(&dir, &repo_path, n)
            })
            .await
            .map_err(|e| e.to_string())?
            .map(|v| v as usize)
        })
    }

    fn landing(&self) -> Value {
        self.state()
            .map(|s| s.landing.info())
            .unwrap_or_else(|| json!({ "runs": [], "orphans": [], "entries": [], "notices": [] }))
    }

    fn landing_busy(&self, repo_path: &str) -> bool {
        self.state().is_some_and(|s| s.landing.busy_repo(repo_path))
    }

    fn remove_orphan(
        &self,
        dir: String,
        assert_owner: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
    ) -> BoxFuture<'static, Result<(), String>> {
        let s = self.state();
        Box::pin(async move {
            let Some(s) = s else {
                return Err("the server is gone".into());
            };
            s.landing
                .orphan(&dir, "remove", Some(assert_owner.as_ref()))
                .await
                .map_err(|e| e.message)
        })
    }

    fn task_in(&self, dir: String) -> BoxFuture<'static, Option<Value>> {
        let s = self.state();
        Box::pin(async move {
            let s = s?;
            let tasks = s.tasks.lock().await;
            tasks.task_in(&dir)
        })
    }

    fn broadcast(&self, worktrees: Value) {
        if let Some(s) = self.state() {
            let _ = s
                .events
                .send(json!({ "type": "worktrees", "worktrees": worktrees }).to_string());
        }
    }
}

const OWNERSHIP_LOST: &str = "warm pool ownership is not held";

#[derive(Debug, Clone)]
enum WarmErr {
    OwnershipLost,
    Other(String),
}

impl WarmErr {
    fn message(&self) -> String {
        match self {
            WarmErr::OwnershipLost => OWNERSHIP_LOST.to_string(),
            WarmErr::Other(m) => m.clone(),
        }
    }
}

impl From<String> for WarmErr {
    fn from(s: String) -> Self {
        if s == OWNERSHIP_LOST {
            WarmErr::OwnershipLost
        } else {
            WarmErr::Other(s)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Adopting,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ownership {
    phase: Phase,
    token: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    Missing,
    Plain,
    Detached,
    Attached,
    Blocked,
}

#[derive(Default)]
struct Inner {
    records: HashMap<String, WarmRecord>,
    ownership: Option<Ownership>,
    timer: Option<JoinHandle<()>>,
    pending: Option<JoinHandle<()>>,
    poked: bool,
    ticking: bool,
    refilling: Option<(String, String, u64)>,
    published: Option<String>,
}

pub struct WarmPool {
    root: String,
    deps: Arc<dyn WarmDeps>,
    inner: Mutex<Inner>,
    chains: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    active_chains: AtomicUsize,
    idle_notify: Notify,
    tick_lock: tokio::sync::Mutex<()>,
    next_token: AtomicU64,
    writes: AtomicU64,
    me: Mutex<Weak<WarmPool>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn real_sync(p: &str) -> String {
    std::fs::canonicalize(p)
        .map(|pb| pb.to_string_lossy().into_owned())
        .unwrap_or_else(|_| resolve(p))
}

fn is_local(r: &Repo) -> bool {
    r.host.is_none() && r.forge.is_none() && r.path.starts_with('/')
}

fn clamp_count(n: f64) -> usize {
    if n.is_finite() && n.fract() == 0.0 && (0.0..=WARM_MAX).contains(&n) {
        n as usize
    } else {
        0
    }
}

fn slot_num(dir: &str) -> Option<usize> {
    let name = basename(dir);
    if !is_warm_name(&name) {
        return None;
    }
    name.strip_prefix("warm-")?.parse::<usize>().ok()
}

fn lstat_opt(p: &str) -> Result<Option<std::fs::Metadata>, String> {
    match std::fs::symlink_metadata(p) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

impl WarmPool {
    pub fn new(deps: Arc<dyn WarmDeps>) -> Arc<Self> {
        let root = resolve(&deps.root());
        let pool = Arc::new(Self {
            root,
            deps,
            inner: Mutex::new(Inner::default()),
            chains: Mutex::new(HashMap::new()),
            active_chains: AtomicUsize::new(0),
            idle_notify: Notify::new(),
            tick_lock: tokio::sync::Mutex::new(()),
            next_token: AtomicU64::new(1),
            writes: AtomicU64::new(0),
            me: Mutex::new(Weak::new()),
        });
        *lock(&pool.me) = Arc::downgrade(&pool);
        pool
    }

    pub fn for_server(config_dir: &str, me: crate::branches::Me) -> Arc<Self> {
        Self::new(Arc::new(ServerWarmDeps::new(config_dir, me)))
    }

    fn self_arc(&self) -> Option<Arc<Self>> {
        lock(&self.me).upgrade()
    }

    fn owner(&self) -> Option<u64> {
        lock(&self.inner).ownership.map(|o| o.token)
    }

    pub fn ready(&self) -> bool {
        lock(&self.inner)
            .ownership
            .is_some_and(|o| o.phase == Phase::Ready)
    }

    fn epoch(&self) -> Result<u64, WarmErr> {
        match lock(&self.inner).ownership {
            Some(Ownership {
                phase: Phase::Ready,
                token,
            }) => Ok(token),
            _ => Err(WarmErr::OwnershipLost),
        }
    }

    fn check(&self, owner: u64) -> Result<(), WarmErr> {
        if self.owner() == Some(owner) {
            Ok(())
        } else {
            Err(WarmErr::OwnershipLost)
        }
    }

    fn assert_owner_fn(&self, owner: u64) -> Arc<dyn Fn() -> Result<(), String> + Send + Sync> {
        let weak = lock(&self.me).clone();
        Arc::new(move || {
            let Some(pool) = weak.upgrade() else {
                return Err(OWNERSHIP_LOST.to_string());
            };
            pool.check(owner).map_err(|e| e.message())
        })
    }

    fn repo_dir(&self, path: &str) -> String {
        join(&self.root, &repo_key(path))
    }

    fn slot(&self, path: &str, n: usize) -> String {
        join(&self.repo_dir(path), &warm_name(n))
    }

    fn record(&self, path: &str) -> WarmRecord {
        lock(&self.inner)
            .records
            .get(path)
            .cloned()
            .unwrap_or_default()
    }

    fn set_record(&self, path: &str, rec: WarmRecord) {
        lock(&self.inner).records.insert(path.to_string(), rec);
    }

    fn canonical(&self, path: &str, dir: &str) -> bool {
        let name = basename(dir);
        is_warm_name(&name)
            && name
                .strip_prefix("warm-")
                .and_then(|s| s.parse::<u64>().ok())
                .is_some()
            && dir == join(&self.repo_dir(path), &name)
    }

    fn orphan_for(&self, path: &str, orphan: &Value) -> bool {
        let dir = orphan.get("dir").and_then(Value::as_str).unwrap_or("");
        match orphan.get("repoPath").and_then(Value::as_str) {
            Some(rp) => rp == path,
            None => dirname(dir) == self.repo_dir(path),
        }
    }

    fn live(&self, dir: &str) -> bool {
        let target = real_sync(dir);
        self.deps
            .landing()
            .get("runs")
            .and_then(Value::as_array)
            .is_some_and(|runs| {
                runs.iter().any(|r| {
                    r.get("dir")
                        .and_then(Value::as_str)
                        .is_some_and(|d| real_sync(d) == target)
                })
            })
    }

    async fn serial<T, F, Fut>(&self, path: &str, f: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = T>,
    {
        let mutex = {
            let mut map = lock(&self.chains);
            map.entry(path.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        self.active_chains.fetch_add(1, Ordering::SeqCst);
        let _guard = mutex.lock().await;
        let out = f().await;
        drop(_guard);
        if self.active_chains.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.idle_notify.notify_waiters();
        }
        out
    }

    async fn safe_parents(&self, path: &str) -> Result<bool, WarmErr> {
        let root = self.root.clone();
        let repo_dir = self.repo_dir(path);
        tokio::task::spawn_blocking(move || {
            for dir in [&root, &repo_dir] {
                if let Some(meta) = lstat_opt(dir).map_err(WarmErr::Other)?
                    && (!meta.is_dir() || meta.file_type().is_symlink())
                {
                    return Ok(false);
                }
            }
            Ok(true)
        })
        .await
        .map_err(|e| WarmErr::Other(e.to_string()))?
    }

    async fn state(&self, path: &str, dir: &str, orphan: bool) -> Result<Slot, WarmErr> {
        let ok_place = if orphan {
            dirname(dir) == self.repo_dir(path)
        } else {
            self.canonical(path, dir)
        };
        if !ok_place || self.live(dir) || !self.safe_parents(path).await? {
            return Ok(Slot::Blocked);
        }
        let d_owned = dir.to_string();
        let s = tokio::task::spawn_blocking(move || lstat_opt(&d_owned))
            .await
            .map_err(|e| WarmErr::Other(e.to_string()))?
            .map_err(WarmErr::Other)?;
        if let Some(ref m) = s
            && (!m.is_dir() || m.file_type().is_symlink())
        {
            return Ok(Slot::Blocked);
        }
        let registry = git(path, &["worktree", "list", "--porcelain", "-z"]).await;
        if registry.code != 0 {
            return Ok(Slot::Blocked);
        }
        let real_dir = {
            let d = dir.to_string();
            tokio::task::spawn_blocking(move || {
                std::fs::canonicalize(&d)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| {
                        let parent = dirname(&d);
                        let real_parent = std::fs::canonicalize(&parent)
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or(parent);
                        join(&real_parent, &basename(&d))
                    })
            })
            .await
            .map_err(|e| WarmErr::Other(e.to_string()))?
        };
        let worktree_line = format!("worktree {real_dir}");
        let entry: Option<Vec<&str>> = registry
            .stdout
            .split("\0\0")
            .map(|block| block.split('\0').collect::<Vec<_>>())
            .find(|lines| lines.iter().any(|l| *l == worktree_line));
        let dot_path = join(dir, ".git");
        let dot = {
            let dp = dot_path.clone();
            tokio::task::spawn_blocking(move || lstat_opt(&dp))
                .await
                .map_err(|e| WarmErr::Other(e.to_string()))?
                .map_err(WarmErr::Other)?
        };
        if let Some(ref dm) = dot
            && (dm.file_type().is_symlink() || dm.is_dir())
        {
            return Ok(Slot::Blocked);
        }
        let Some(s) = s else {
            return Ok(match entry {
                Some(lines) if !lines.contains(&"detached") => Slot::Blocked,
                _ => Slot::Missing,
            });
        };
        let Some(entry) = entry else {
            let repository = git(dir, &["rev-parse", "--absolute-git-dir"]).await;
            if repository.code == 0 && real_sync(repository.stdout.trim()) == real_dir {
                return Ok(Slot::Blocked);
            }
            let d = dir.to_string();
            let current = tokio::task::spawn_blocking(move || lstat_opt(&d))
                .await
                .map_err(|e| WarmErr::Other(e.to_string()))?
                .map_err(WarmErr::Other)?;
            let Some(current) = current else {
                return Ok(Slot::Blocked);
            };
            if dot.is_some()
                || current.file_type().is_symlink()
                || current.dev() != s.dev()
                || current.ino() != s.ino()
                || self.live(dir)
            {
                return Ok(Slot::Blocked);
            }
            return Ok(Slot::Plain);
        };
        if (!orphan && !entry.contains(&"detached")) || !dot.as_ref().is_some_and(|m| m.is_file()) {
            return Ok(Slot::Blocked);
        }
        let common = git(
            dir,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .await;
        let main = git(
            path,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .await;
        if common.code != 0 || main.code != 0 || common.stdout.trim() != main.stdout.trim() {
            return Ok(Slot::Blocked);
        }
        let git_dir = git(dir, &["rev-parse", "--absolute-git-dir"]).await;
        if git_dir.code != 0 {
            return Ok(Slot::Blocked);
        }
        let gd = git_dir.stdout.trim().to_string();
        let dp = dot_path.clone();
        let backlink_ok = tokio::task::spawn_blocking(move || {
            let backlink = std::fs::read_to_string(join(&gd, "gitdir")).unwrap_or_default();
            let trimmed = backlink.trim();
            if trimmed.is_empty() {
                return false;
            }
            let actual_dot = std::fs::canonicalize(&dp).ok();
            let linked = std::fs::canonicalize(trimmed).ok();
            actual_dot.is_some() && linked == actual_dot
        })
        .await
        .map_err(|e| WarmErr::Other(e.to_string()))?;
        if !backlink_ok || self.live(dir) {
            return Ok(Slot::Blocked);
        }
        let branch = git(dir, &["symbolic-ref", "-q", "HEAD"]).await;
        let d = dir.to_string();
        let current = tokio::task::spawn_blocking(move || lstat_opt(&d))
            .await
            .map_err(|e| WarmErr::Other(e.to_string()))?
            .map_err(WarmErr::Other)?;
        let Some(current) = current else {
            return Ok(Slot::Blocked);
        };
        if current.file_type().is_symlink()
            || current.dev() != s.dev()
            || current.ino() != s.ino()
            || self.live(dir)
        {
            return Ok(Slot::Blocked);
        }
        if branch.code == 0 {
            return Ok(if orphan {
                Slot::Attached
            } else {
                Slot::Blocked
            });
        }
        Ok(if branch.code == 1 && entry.contains(&"detached") {
            Slot::Detached
        } else {
            Slot::Blocked
        })
    }

    async fn remove(&self, path: &str, dir: &str, owner: u64) -> Result<bool, WarmErr> {
        let state = self.state(path, dir, false).await?;
        self.check(owner)?;
        if matches!(state, Slot::Blocked | Slot::Attached) {
            return Ok(false);
        }
        if state != Slot::Missing {
            let check = self.assert_owner_fn(owner);
            let weak = lock(&self.me).clone();
            let d = dir.to_string();
            let guard = move || -> Result<(), String> {
                check()?;
                if let Some(pool) = weak.upgrade()
                    && pool.live(&d)
                {
                    return Err("warm slot belongs to a live run".into());
                }
                Ok(())
            };
            remove_run_tree(path, dir, None, Some(&guard))
                .await
                .map_err(WarmErr::from)?;
        }
        self.check(owner)?;
        Ok(state != Slot::Missing)
    }

    async fn save(&self, path: &str, owner: u64) -> Result<(), WarmErr> {
        self.check(owner)?;
        if !self.safe_parents(path).await? {
            return Err(WarmErr::Other("unsafe warm record directory".into()));
        }
        self.check(owner)?;
        let repo_dir = self.repo_dir(path);
        let file = join(&repo_dir, WARM_RECORD);
        let seq = self.writes.fetch_add(1, Ordering::Relaxed) + 1;
        let tmp = format!("{file}.{}.{seq}.tmp", std::process::id());
        let data = format!(
            "{}\n",
            serde_json::to_string(&self.record(path))
                .unwrap_or_else(|_| r#"{"trees":[],"fails":[]}"#.into())
        );
        let rd = repo_dir.clone();
        let tmp_write = tmp.clone();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            std::fs::create_dir_all(&rd).map_err(|e| e.to_string())?;
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_write)
                .map_err(|e| e.to_string())?;
            f.write_all(data.as_bytes()).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| WarmErr::Other(e.to_string()))?
        .map_err(WarmErr::Other)?;
        if let Err(e) = self.check(owner) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        let tmp_rename = tmp.clone();
        let file_rename = file.clone();
        tokio::task::spawn_blocking(move || std::fs::rename(&tmp_rename, &file_rename))
            .await
            .map_err(|e| WarmErr::Other(e.to_string()))?
            .map_err(|e| WarmErr::Other(e.to_string()))?;
        self.check(owner)?;
        Ok(())
    }

    async fn publish(&self, owner: u64, free: Option<f64>) -> Result<(), WarmErr> {
        let worktrees = self.snapshot(free).await.map_err(WarmErr::Other)?;
        self.check(owner)?;
        let text = serde_json::to_string(&worktrees).unwrap_or_default();
        {
            let mut inner = lock(&self.inner);
            if inner.published.as_deref() == Some(text.as_str()) {
                return Ok(());
            }
            inner.published = Some(text);
        }
        self.deps.broadcast(worktrees);
        Ok(())
    }

    /// Square recorded warm trees with on-disk folders for every local repo.
    pub async fn adopt(&self) {
        let owner = self.next_token.fetch_add(1, Ordering::SeqCst);
        {
            let mut inner = lock(&self.inner);
            inner.ownership = Some(Ownership {
                phase: Phase::Adopting,
                token: owner,
            });
            inner.records.clear();
        }
        let repos: Vec<Repo> = self
            .deps
            .repos()
            .await
            .into_iter()
            .filter(is_local)
            .collect();
        for repo in repos {
            let res: Result<(), WarmErr> = self
                .serial(&repo.path, || async {
                    self.check(owner)?;
                    if !self.safe_parents(&repo.path).await? {
                        return Ok(());
                    }
                    self.check(owner)?;
                    let record_file = join(&self.repo_dir(&repo.path), WARM_RECORD);
                    let raw_text = tokio::task::spawn_blocking(move || {
                        std::fs::read_to_string(&record_file).unwrap_or_default()
                    })
                    .await
                    .unwrap_or_default();
                    let raw = parse_warm_record(&raw_text);
                    self.check(owner)?;
                    let rp = repo.path.clone();
                    let root = self.root.clone();
                    let disk = tokio::task::spawn_blocking(move || list_warm_tree_dirs(&rp, &root))
                        .await
                        .unwrap_or_default();
                    self.check(owner)?;
                    let mut trees = Vec::new();
                    for tree in raw.trees {
                        if self.state(&repo.path, &tree.dir, false).await? == Slot::Detached {
                            trees.push(tree);
                        }
                        self.check(owner)?;
                    }
                    let fails: Vec<WarmFail> = raw
                        .fails
                        .into_iter()
                        .filter(|f| self.canonical(&repo.path, &f.dir))
                        .collect();
                    let canonical_disk: Vec<String> = disk
                        .into_iter()
                        .filter(|d| self.canonical(&repo.path, d))
                        .collect();
                    let (reconciled, to_remove) =
                        reconcile(&WarmRecord { trees, fails }, &canonical_disk);
                    self.set_record(&repo.path, reconciled);
                    for dir in to_remove {
                        let _ = self.remove(&repo.path, &dir, owner).await?;
                    }
                    self.save(&repo.path, owner).await?;
                    Ok(())
                })
                .await;
            if res.is_err() {
                return;
            }
            if self.check(owner).is_err() {
                return;
            }
        }
        let mut inner = lock(&self.inner);
        if inner.ownership.is_some_and(|o| o.token == owner) {
            inner.ownership = Some(Ownership {
                phase: Phase::Ready,
                token: owner,
            });
        }
    }

    pub fn start(&self) {
        if std::env::var("NODE_ENV").as_deref() == Ok("test") || !self.ready() {
            return;
        }
        let Some(pool) = self.self_arc() else {
            return;
        };
        let every = self.deps.every();
        {
            let mut inner = lock(&self.inner);
            if inner.timer.is_some() {
                return;
            }
            let weak = Arc::downgrade(&pool);
            inner.timer = Some(tokio::spawn(async move {
                let mut interval = tokio::time::interval(every);
                interval.tick().await;
                loop {
                    interval.tick().await;
                    let Some(pool) = weak.upgrade() else {
                        break;
                    };
                    pool.poke("");
                }
            }));
        }
        self.poke("");
    }

    pub fn stop(&self) {
        let mut inner = lock(&self.inner);
        inner.ownership = None;
        inner.poked = false;
        if let Some(t) = inner.timer.take() {
            t.abort();
        }
        if let Some(p) = inner.pending.take() {
            p.abort();
        }
        inner.refilling = None;
    }

    pub fn poke(&self, _repo_path: &str) {
        let Ok(owner) = self.epoch() else {
            return;
        };
        let Some(pool) = self.self_arc() else {
            return;
        };
        let mut inner = lock(&self.inner);
        inner.poked = true;
        if inner.pending.is_some() {
            return;
        }
        inner.pending = Some(tokio::spawn(async move {
            tokio::task::yield_now().await;
            loop {
                let go = {
                    let mut g = lock(&pool.inner);
                    if g.ownership.map(|o| o.token) == Some(owner) && g.poked {
                        g.poked = false;
                        true
                    } else {
                        g.pending = None;
                        false
                    }
                };
                if !go {
                    break;
                }
                pool.tick().await;
            }
            pool.idle_notify.notify_waiters();
        }));
    }

    pub async fn tick(&self) {
        let Ok(owner) = self.epoch() else {
            return;
        };
        let Ok(_guard) = self.tick_lock.try_lock() else {
            // Another tick is already running; wait for it to finish.
            let _wait = self.tick_lock.lock().await;
            return;
        };
        lock(&self.inner).ticking = true;
        let _ = self.turn(owner).await;
        lock(&self.inner).ticking = false;
        self.idle_notify.notify_waiters();
    }

    async fn trim(&self, path: &str, owner: u64) -> Result<bool, WarmErr> {
        let want = self.deps.want(path.to_string()).await;
        self.check(owner)?;
        let record = self.record(path);
        let excess = over_want(&record, want, |n| self.slot(path, n));
        let rp = path.to_string();
        let root = self.root.clone();
        let disk = tokio::task::spawn_blocking(move || list_warm_tree_dirs(&rp, &root))
            .await
            .unwrap_or_default();
        self.check(owner)?;
        let mut dirs: HashSet<String> = excess.iter().map(|t| t.dir.clone()).collect();
        for d in disk {
            if self.canonical(path, &d) && slot_num(&d).is_some_and(|n| n > want) {
                dirs.insert(d);
            }
        }
        let mut removed = false;
        for d in dirs {
            if self.remove(path, &d, owner).await? {
                removed = true;
            }
        }
        self.check(owner)?;
        let excess_dirs: HashSet<String> = excess.iter().map(|t| t.dir.clone()).collect();
        let trees: Vec<WarmTree> = record
            .trees
            .iter()
            .filter(|t| !excess_dirs.contains(&t.dir))
            .cloned()
            .collect();
        let fails: Vec<WarmFail> = record
            .fails
            .iter()
            .filter(|f| slot_num(&f.dir).is_some_and(|n| n <= want))
            .cloned()
            .collect();
        if !removed && trees.len() == record.trees.len() && fails.len() == record.fails.len() {
            return Ok(false);
        }
        self.set_record(path, WarmRecord { trees, fails });
        self.save(path, owner).await?;
        Ok(true)
    }

    async fn turn(&self, owner: u64) -> Result<(), WarmErr> {
        let repos: Vec<Repo> = self
            .deps
            .repos()
            .await
            .into_iter()
            .filter(is_local)
            .collect();
        for repo in &repos {
            self.serial(&repo.path, || self.trim(&repo.path, owner))
                .await?;
        }
        let free = self.deps.free_bytes(self.root.clone()).await;
        self.check(owner)?;
        for repo in &repos {
            let refilled = self
                .serial(&repo.path, || async {
                    self.check(owner)?;
                    let want = self.deps.want(repo.path.clone()).await;
                    self.check(owner)?;
                    let busy = self.deps.landing_busy(&repo.path) || mid_rebase(&repo.path).await;
                    self.check(owner)?;
                    let record = self.record(&repo.path);
                    let mut stale_map: HashMap<String, Option<String>> = HashMap::new();
                    for tree in &record.trees {
                        let behind = ahead_of(&repo.path, &tree.base).await as f64;
                        stale_map.insert(
                            tree.dir.clone(),
                            stale_why(tree.made_at, self.deps.now(), behind),
                        );
                        self.check(owner)?;
                    }
                    let is_refilling = lock(&self.inner).refilling.is_some();
                    let next = next_refill(
                        want,
                        &record,
                        self.deps.now(),
                        is_refilling,
                        busy,
                        free,
                        |t| stale_map.get(&t.dir).cloned().flatten(),
                        |n| self.slot(&repo.path, n),
                    );
                    let Some(next) = next else {
                        return Ok::<bool, WarmErr>(false);
                    };
                    let state = self.state(&repo.path, &next.dir, false).await?;
                    self.check(owner)?;
                    if matches!(state, Slot::Blocked | Slot::Attached) {
                        return Ok(false);
                    }
                    let gates = self
                        .deps
                        .gates(repo.path.clone())
                        .await
                        .unwrap_or_else(|_| json!({}));
                    self.check(owner)?;
                    let still_want = self.deps.want(repo.path.clone()).await;
                    self.check(owner)?;
                    let rebase = mid_rebase(&repo.path).await;
                    self.check(owner)?;
                    if next.n > still_want || self.deps.landing_busy(&repo.path) || rebase {
                        return Ok(false);
                    }
                    lock(&self.inner).refilling =
                        Some((repo.path.clone(), next.dir.clone(), owner));
                    let out = self
                        .refill(&repo.path, &next.dir, next.n, &gates, owner)
                        .await;
                    {
                        let mut g = lock(&self.inner);
                        if g.refilling.as_ref().is_some_and(|(_, _, o)| *o == owner) {
                            g.refilling = None;
                        }
                    }
                    out?;
                    Ok(true)
                })
                .await?;
            self.check(owner)?;
            if refilled {
                break;
            }
        }
        self.publish(owner, Some(free)).await
    }

    async fn refill(
        &self,
        path: &str,
        dir: &str,
        n: usize,
        gates: &Value,
        owner: u64,
    ) -> Result<(), WarmErr> {
        let previous = self
            .record(path)
            .fails
            .iter()
            .find(|f| f.dir == dir)
            .map(|f| f.fails)
            .unwrap_or(0);
        let forget = || {
            let mut rec = self.record(path);
            rec.trees.retain(|t| t.dir != dir);
            rec.fails.retain(|f| f.dir != dir);
            self.set_record(path, rec);
        };
        forget();
        self.save(path, owner).await?;
        let attempt: Result<(), WarmErr> = async {
            self.remove(path, dir, owner).await?;
            let branch = default_branch(path).await;
            self.check(owner)?;
            let tip = match branch {
                Some(b) => rev_of(path, &format!("refs/heads/{b}")).await,
                None => None,
            };
            self.check(owner)?;
            let Some(tip) = tip else {
                return Err(WarmErr::Other("default branch has no commit".into()));
            };
            if self.state(path, dir, false).await? != Slot::Missing {
                return Err(WarmErr::Other("warm slot is no longer empty".into()));
            }
            self.check(owner)?;
            if n > self.deps.want(path.to_string()).await {
                return Ok(());
            }
            self.check(owner)?;
            if self.deps.landing_busy(path) || mid_rebase(path).await {
                return Ok(());
            }
            self.check(owner)?;
            let check = self.assert_owner_fn(owner);
            let weak = lock(&self.me).clone();
            let d = dir.to_string();
            let guard = move || -> Result<(), String> {
                check()?;
                if let Some(pool) = weak.upgrade()
                    && pool.live(&d)
                {
                    return Err("warm slot belongs to a live run".into());
                }
                Ok(())
            };
            detached_tree(path, dir, &tip, Some(&guard))
                .await
                .map_err(WarmErr::from)?;
            self.check(owner)?;
            let wanted = self.deps.want(path.to_string()).await;
            self.check(owner)?;
            let busy = self.deps.landing_busy(path) || mid_rebase(path).await;
            self.check(owner)?;
            if n > wanted || busy {
                self.remove(path, dir, owner).await?;
                return Ok(());
            }
            if let Some(setup_cmd) = gates
                .get("setup")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                let answer = self
                    .deps
                    .setup(dir.to_string(), setup_cmd.to_string())
                    .await;
                self.check(owner)?;
                if answer.exit != Some(0) {
                    let tail = answer.output.trim().lines().last().unwrap_or("");
                    let code = answer
                        .exit
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "null".into());
                    return Err(WarmErr::Other(format!("{setup_cmd} exited {code}: {tail}")));
                }
            }
            let d = dir.to_string();
            let lockfile = tokio::task::spawn_blocking(move || read_lockfile_stamp(&d))
                .await
                .unwrap_or(None);
            self.check(owner)?;
            let size = tree_size(dir).await as u64;
            self.check(owner)?;
            let state = self.state(path, dir, false).await?;
            self.check(owner)?;
            if state != Slot::Detached {
                return Err(WarmErr::Other(
                    "warm slot lost its detached registration".into(),
                ));
            }
            let want = self.deps.want(path.to_string()).await;
            self.check(owner)?;
            if n > want {
                self.remove(path, dir, owner).await?;
                return Ok(());
            }
            let mut rec = self.record(path);
            rec.trees.push(WarmTree {
                dir: dir.to_string(),
                base: tip,
                lockfile,
                made_at: self.deps.now(),
                size,
            });
            self.set_record(path, rec);
            Ok(())
        }
        .await;
        if let Err(err) = attempt {
            if matches!(err, WarmErr::OwnershipLost) {
                return Err(err);
            }
            self.check(owner)?;
            let _ = self.remove(path, dir, owner).await;
            let want = self.deps.want(path.to_string()).await;
            self.check(owner)?;
            if n <= want {
                let mut rec = self.record(path);
                rec.fails.push(WarmFail {
                    dir: dir.to_string(),
                    why: err.message(),
                    at: self.deps.now(),
                    fails: previous + 1,
                });
                self.set_record(path, rec);
            }
        }
        if self.owner() == Some(owner) {
            self.save(path, owner).await?;
        }
        Ok(())
    }

    /// Take a warm worktree for a new branch run, moving it into `dir` on
    /// `branch` at `base`.
    pub async fn take(
        &self,
        path: &str,
        dir: &str,
        branch: &str,
        base: &str,
    ) -> Result<Take, String> {
        let owner = self.epoch().map_err(|e| e.message())?;
        let repos = self.deps.repos().await;
        if !repos.iter().any(|r| r.path == path && is_local(r)) {
            return Err("warm worktrees are kept only for a repo on this backend".into());
        }
        let result: Result<Take, WarmErr> = self
            .serial(path, || async {
                self.check(owner)?;
                let wanted = self.deps.want(path.to_string()).await > 0;
                self.check(owner)?;
                if !wanted {
                    return Ok(Take::None { wanted: false });
                }
                let name = basename(dir);
                if dir != join(&self.repo_dir(path), &name)
                    || is_warm_name(&name)
                    || name == WARM_RECORD
                    || self.live(dir)
                    || !self.safe_parents(path).await?
                {
                    return Err(WarmErr::Other("unsafe warm destination".into()));
                }
                self.check(owner)?;
                let d_check = dir.to_string();
                let exists = tokio::task::spawn_blocking(move || lstat_opt(&d_check))
                    .await
                    .map_err(|e| WarmErr::Other(e.to_string()))?
                    .map_err(WarmErr::Other)?;
                if exists.is_some() {
                    return Err(WarmErr::Other(format!(
                        "warm destination already exists: {dir}"
                    )));
                }
                self.check(owner)?;
                let ref_check = git(
                    path,
                    &[
                        "show-ref",
                        "--verify",
                        "--quiet",
                        &format!("refs/heads/{branch}"),
                    ],
                )
                .await;
                self.check(owner)?;
                if ref_check.code == 0 {
                    return Err(WarmErr::Other(format!(
                        "warm destination branch already exists: {branch}"
                    )));
                }
                let trees = self.record(path).trees;
                for tree in trees {
                    let state = self.state(path, &tree.dir, false).await?;
                    self.check(owner)?;
                    let mut rec = self.record(path);
                    rec.trees.retain(|t| t.dir != tree.dir);
                    self.set_record(path, rec);
                    self.save(path, owner).await?;
                    if state != Slot::Detached {
                        continue;
                    }
                    let still_wanted = self.deps.want(path.to_string()).await > 0;
                    self.check(owner)?;
                    if !still_wanted {
                        self.remove(path, &tree.dir, owner).await?;
                        return Ok(Take::None { wanted: false });
                    }
                    let current = self.state(path, &tree.dir, false).await?;
                    self.check(owner)?;
                    if current != Slot::Detached {
                        continue;
                    }
                    let check = self.assert_owner_fn(owner);
                    let weak = lock(&self.me).clone();
                    let src = tree.dir.clone();
                    let dst = dir.to_string();
                    let guard = move || -> Result<(), String> {
                        check()?;
                        if let Some(pool) = weak.upgrade()
                            && (pool.live(&src) || pool.live(&dst))
                        {
                            return Err("warm destination belongs to a live run".into());
                        }
                        Ok(())
                    };
                    if let Err(err) =
                        take_warm(path, &tree.dir, dir, branch, base, Some(&guard)).await
                    {
                        self.check(owner)?;
                        let d_after = dir.to_string();
                        let occupied = tokio::task::spawn_blocking(move || lstat_opt(&d_after))
                            .await
                            .map_err(|e| WarmErr::Other(e.to_string()))?
                            .map_err(WarmErr::Other)?
                            .is_some();
                        if occupied {
                            return Err(WarmErr::Other(format!(
                                "warm destination remains occupied after take failed: {err}"
                            )));
                        }
                        self.check(owner)?;
                        self.remove(path, &tree.dir, owner).await?;
                        break;
                    }
                    self.check(owner)?;
                    let d_stamp = dir.to_string();
                    let stamp = tokio::task::spawn_blocking(move || read_lockfile_stamp(&d_stamp))
                        .await
                        .unwrap_or(None);
                    self.check(owner)?;
                    return Ok(Take::Took {
                        setup_again: !same_stamp(tree.lockfile.as_ref(), stamp.as_ref()),
                    });
                }
                let still_wanted = self.deps.want(path.to_string()).await > 0;
                self.check(owner)?;
                Ok(Take::None {
                    wanted: still_wanted,
                })
            })
            .await;
        if self.owner() == Some(owner) {
            self.poke(path);
        }
        result.map_err(|e| e.message())
    }

    /// Prune orphaned worktrees and stale warm trees (all local repos, or one).
    pub async fn prune(&self, repo_path: Option<&str>) -> Result<Vec<String>, String> {
        self.prune_inner(repo_path).await.map_err(|e| e.message())
    }

    async fn prune_inner(&self, repo_path: Option<&str>) -> Result<Vec<String>, WarmErr> {
        let owner = self.epoch()?;
        let all_repos = self.deps.repos().await;
        if let Some(rp) = repo_path
            && !all_repos.iter().any(|r| r.path == rp && is_local(r))
        {
            return Err(WarmErr::Other(
                "warm worktrees are kept only for a repo on this backend".into(),
            ));
        }
        let mut removed = Vec::new();
        for repo in all_repos
            .into_iter()
            .filter(|r| is_local(r) && repo_path.is_none_or(|rp| r.path == rp))
        {
            let got = self
                .serial(&repo.path, || async {
                    self.check(owner)?;
                    let mut repo_removed = Vec::new();
                    let orphans: Vec<Value> = self
                        .deps
                        .landing()
                        .get("orphans")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|o| self.orphan_for(&repo.path, o))
                        .collect();
                    for orphan in orphans {
                        let odir = orphan.get("dir").and_then(Value::as_str).unwrap_or("");
                        if dirname(odir) != self.repo_dir(&repo.path)
                            || is_warm_name(&basename(odir))
                            || self.live(odir)
                            || !self.safe_parents(&repo.path).await?
                        {
                            continue;
                        }
                        self.check(owner)?;
                        let od = odir.to_string();
                        let s = tokio::task::spawn_blocking(move || lstat_opt(&od))
                            .await
                            .map_err(|e| WarmErr::Other(e.to_string()))?
                            .map_err(WarmErr::Other)?;
                        self.check(owner)?;
                        if !s.is_some_and(|m| m.is_dir() && !m.file_type().is_symlink()) {
                            continue;
                        }
                        let state = self.state(&repo.path, odir, true).await?;
                        self.check(owner)?;
                        if matches!(state, Slot::Blocked | Slot::Missing) || self.live(odir) {
                            continue;
                        }
                        let branch = if state == Slot::Plain {
                            None
                        } else {
                            current_branch(odir).await
                        };
                        self.check(owner)?;
                        let expected_branch = orphan
                            .get("branch")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        if branch != expected_branch {
                            continue;
                        }
                        let still_listed = self
                            .deps
                            .landing()
                            .get("orphans")
                            .and_then(Value::as_array)
                            .is_some_and(|list| {
                                list.iter().any(|o| {
                                    o.get("dir") == orphan.get("dir")
                                        && o.get("repoPath") == orphan.get("repoPath")
                                        && o.get("branch") == orphan.get("branch")
                                })
                            });
                        if !still_listed {
                            continue;
                        }
                        self.check(owner)?;
                        self.deps
                            .remove_orphan(odir.to_string(), self.assert_owner_fn(owner))
                            .await
                            .map_err(WarmErr::from)?;
                        self.check(owner)?;
                        repo_removed.push(odir.to_string());
                    }
                    self.check(owner)?;
                    let record = self.record(&repo.path);
                    let mut kept = Vec::new();
                    for tree in record.trees {
                        let behind = ahead_of(&repo.path, &tree.base).await as f64;
                        let why = stale_why(tree.made_at, self.deps.now(), behind);
                        self.check(owner)?;
                        if why.is_some() {
                            if self.remove(&repo.path, &tree.dir, owner).await? {
                                repo_removed.push(tree.dir);
                            }
                        } else {
                            kept.push(tree);
                        }
                    }
                    self.set_record(
                        &repo.path,
                        WarmRecord {
                            trees: kept,
                            fails: Vec::new(),
                        },
                    );
                    self.save(&repo.path, owner).await?;
                    Ok::<Vec<String>, WarmErr>(repo_removed)
                })
                .await?;
            self.check(owner)?;
            removed.extend(got);
        }
        self.publish(owner, None).await?;
        Ok(removed)
    }

    pub async fn info(&self) -> Result<Value, String> {
        self.snapshot(None).await
    }

    async fn snapshot(&self, free: Option<f64>) -> Result<Value, String> {
        let landing = self.deps.landing();
        let all_runs = landing
            .get("runs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let all_orphans = landing
            .get("orphans")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let owner = self.owner();
        let refilling = lock(&self.inner).refilling.clone();
        let mut repos_out = Vec::new();
        for repo in self.deps.repos().await.into_iter().filter(is_local) {
            let record = self.record(&repo.path);
            let want = self.deps.want(repo.path.clone()).await;
            let gates = self.deps.gates(repo.path.clone()).await?;
            let mut runs_out = Vec::new();
            for r in all_runs
                .iter()
                .filter(|r| r.get("repoPath").and_then(Value::as_str) == Some(repo.path.as_str()))
            {
                let dir = r.get("dir").and_then(Value::as_str).unwrap_or("");
                let task = self.deps.task_in(dir.to_string()).await;
                let mut item = Map::new();
                item.insert("dir".into(), json!(dir));
                item.insert("id".into(), r.get("id").cloned().unwrap_or(Value::Null));
                item.insert(
                    "runId".into(),
                    r.get("runId").cloned().unwrap_or(Value::Null),
                );
                item.insert(
                    "branch".into(),
                    r.get("branch").cloned().unwrap_or(Value::Null),
                );
                item.insert(
                    "state".into(),
                    r.get("state").cloned().unwrap_or(Value::Null),
                );
                if let Some(t) = task {
                    item.insert("task".into(), t);
                }
                runs_out.push(Value::Object(item));
            }
            let warm_out: Vec<Value> = record
                .trees
                .iter()
                .map(|t| {
                    let mut m = serde_json::to_value(t)
                        .ok()
                        .and_then(|v| v.as_object().cloned())
                        .unwrap_or_default();
                    m.insert("name".into(), json!(basename(&t.dir)));
                    Value::Object(m)
                })
                .collect();
            let refilling_name = refilling
                .as_ref()
                .filter(|(rp, _, o)| rp == &repo.path && Some(*o) == owner)
                .map(|(_, d, _)| basename(d).to_string());
            let fails_out: Vec<Value> = record
                .fails
                .iter()
                .map(|f| {
                    json!({
                        "name": basename(&f.dir),
                        "why": f.why,
                        "at": f.at,
                        "fails": f.fails,
                    })
                })
                .collect();
            let orphans_out: Vec<Value> = all_orphans
                .iter()
                .filter(|o| self.orphan_for(&repo.path, o))
                .filter_map(|o| o.get("dir").cloned())
                .collect();
            let mut row = Map::new();
            row.insert("repoId".into(), json!(repo.id));
            row.insert("repoPath".into(), json!(repo.path));
            row.insert("want".into(), json!(want));
            if let Some(fw) = gates.get("warm").filter(|v| !v.is_null()) {
                row.insert("fileWarm".into(), fw.clone());
            }
            row.insert("runs".into(), Value::Array(runs_out));
            row.insert("warm".into(), Value::Array(warm_out));
            row.insert("refilling".into(), json!(refilling_name));
            row.insert("fails".into(), Value::Array(fails_out));
            row.insert("orphans".into(), Value::Array(orphans_out));
            repos_out.push(Value::Object(row));
        }
        let free_val = match free {
            Some(f) => f,
            None => self.deps.free_bytes(self.root.clone()).await,
        };
        Ok(json!({
            "root": self.root,
            "free": canopy_core::js::num(free_val),
            "repos": repos_out,
        }))
    }

    pub async fn probe(&self) -> Result<ProbeResult, String> {
        Ok(worktrees_probe(&self.info().await?))
    }

    #[cfg(test)]
    pub async fn idle(&self) {
        loop {
            let busy = {
                let g = lock(&self.inner);
                g.ticking || g.pending.is_some() || self.active_chains.load(Ordering::SeqCst) > 0
            };
            if !busy {
                return;
            }
            self.idle_notify.notified().await;
        }
    }

    pub async fn handle(&self, method: &str, path: &str, body: &[u8]) -> Option<(u16, Value)> {
        if path != "/api/worktrees" && !path.starts_with("/api/worktrees/") {
            return None;
        }
        if path == "/api/worktrees" && method == "GET" {
            return Some(match self.info().await {
                Ok(v) => (200, v),
                Err(m) => (500, json!({ "error": m })),
            });
        }
        if method != "POST" || !matches!(path, "/api/worktrees/warm" | "/api/worktrees/prune") {
            return Some((404, json!({ "error": "not found" })));
        }
        let res: Result<(u16, Value), WarmErr> = async {
            let owner = self.epoch()?;
            let parsed = serde_json::from_slice::<Value>(body).ok();
            self.check(owner)?;
            let Some(b) = parsed.as_ref().and_then(Value::as_object) else {
                return Ok((400, json!({ "error": "malformed body" })));
            };
            let mut repo: Option<Repo> = None;
            if let Some(id_val) = b.get("repo") {
                let repos = self.deps.repos().await;
                let found = id_val
                    .as_str()
                    .and_then(|id| repos.into_iter().find(|r| r.id == id));
                let Some(r) = found else {
                    return Ok((404, json!({ "error": "no repo by that id" })));
                };
                if !is_local(&r) {
                    return Ok((
                        400,
                        json!({ "error": "warm worktrees are kept only for a repo on this backend" }),
                    ));
                }
                repo = Some(r);
            }
            if path == "/api/worktrees/prune" {
                let removed = self.prune_inner(repo.as_ref().map(|r| r.path.as_str())).await?;
                return Ok((200, json!({ "removed": removed })));
            }
            let Some(repo) = repo else {
                return Ok((404, json!({ "error": "no repo by that id" })));
            };
            let n_val = match b.get("n") {
                Some(v) => v.clone(),
                None => {
                    let gates = self
                        .deps
                        .gates(repo.path.clone())
                        .await
                        .map_err(WarmErr::Other)?;
                    self.check(owner)?;
                    match gates.get("warm").filter(|v| !v.is_null()) {
                        Some(v) => v.clone(),
                        None => {
                            return Ok((
                                400,
                                json!({ "error": format!("{} has no warm in its gates file; say a number", repo.name) }),
                            ));
                        }
                    }
                }
            };
            let valid_n = n_val
                .as_f64()
                .filter(|x| x.is_finite() && x.fract() == 0.0 && *x >= 0.0 && *x <= WARM_MAX)
                .map(|x| x as u32);
            let Some(n) = valid_n else {
                return Ok((
                    400,
                    json!({ "error": "warm must be a whole number from 0 to 2" }),
                ));
            };
            self.check(owner)?;
            let want = self
                .deps
                .set_want(repo.path.clone(), (n > 0).then_some(n))
                .await
                .map_err(WarmErr::Other)?;
            self.check(owner)?;
            self.poke(&repo.path);
            Ok((200, json!({ "repo": repo.id, "want": want })))
        }
        .await;
        Some(match res {
            Ok(pair) => pair,
            Err(WarmErr::OwnershipLost) => (409, json!({ "error": OWNERSHIP_LOST })),
            Err(WarmErr::Other(m)) => (500, json!({ "error": m })),
        })
    }
}

async fn warm_route(
    State(s): State<Arc<AppState>>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> Response {
    match s.warm.handle(method.as_str(), uri.path(), &body).await {
        Some((status, v)) => (
            StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            canopy_core::jsjson::stringify_compact(&v),
        )
            .into_response(),
        None => crate::routes::not_found().await,
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/worktrees", axum::routing::any(warm_route))
        .route("/api/worktrees/", axum::routing::any(warm_route))
        .route("/api/worktrees/warm", axum::routing::any(warm_route))
        .route("/api/worktrees/prune", axum::routing::any(warm_route))
        .route("/api/worktrees/{*rest}", axum::routing::any(warm_route))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::atomic::AtomicBool;

    struct FakeDeps {
        root: String,
        repos: Mutex<Vec<Repo>>,
        want: Mutex<HashMap<String, usize>>,
        gates: Mutex<HashMap<String, Value>>,
        landing: Mutex<Value>,
        busy: AtomicBool,
        free: Mutex<f64>,
        now: Mutex<f64>,
        events: Mutex<Vec<Value>>,
        setup_ok: AtomicBool,
        setup_runs: AtomicUsize,
        removed_orphans: Mutex<Vec<String>>,
    }

    impl FakeDeps {
        fn new(root: &str, repo: Repo) -> Arc<Self> {
            Arc::new(Self {
                root: root.to_string(),
                repos: Mutex::new(vec![repo]),
                want: Mutex::new(HashMap::new()),
                gates: Mutex::new(HashMap::new()),
                landing: Mutex::new(json!({ "runs": [], "orphans": [] })),
                busy: AtomicBool::new(false),
                free: Mutex::new(20.0 * 1024.0 * 1024.0 * 1024.0),
                now: Mutex::new(1_700_000_000_000.0),
                events: Mutex::new(Vec::new()),
                setup_ok: AtomicBool::new(true),
                setup_runs: AtomicUsize::new(0),
                removed_orphans: Mutex::new(Vec::new()),
            })
        }
    }

    impl WarmDeps for FakeDeps {
        fn root(&self) -> String {
            self.root.clone()
        }
        fn repos(&self) -> BoxFuture<'static, Vec<Repo>> {
            let list = lock(&self.repos).clone();
            Box::pin(async move { list })
        }
        fn want(&self, repo_path: String) -> BoxFuture<'static, usize> {
            let w = lock(&self.want).get(&repo_path).copied().unwrap_or(0);
            Box::pin(async move { w })
        }
        fn set_want(
            &self,
            repo_path: String,
            n: Option<u32>,
        ) -> BoxFuture<'static, Result<usize, String>> {
            let v = n.unwrap_or(0) as usize;
            let mut m = lock(&self.want);
            if v == 0 {
                m.remove(&repo_path);
            } else {
                m.insert(repo_path, v);
            }
            Box::pin(async move { Ok(v) })
        }
        fn gates(&self, repo_path: String) -> BoxFuture<'static, Result<Value, String>> {
            let g = lock(&self.gates)
                .get(&repo_path)
                .cloned()
                .unwrap_or_else(|| json!({}));
            Box::pin(async move { Ok(g) })
        }
        fn setup(&self, _dir: String, _line: String) -> BoxFuture<'static, CheckOutcome> {
            self.setup_runs.fetch_add(1, Ordering::SeqCst);
            let ok = self.setup_ok.load(Ordering::SeqCst);
            Box::pin(async move {
                CheckOutcome {
                    exit: Some(if ok { 0 } else { 1 }),
                    output: if ok {
                        "ok\n".into()
                    } else {
                        "install failed\n".into()
                    },
                }
            })
        }
        fn landing(&self) -> Value {
            lock(&self.landing).clone()
        }
        fn landing_busy(&self, _repo_path: &str) -> bool {
            self.busy.load(Ordering::SeqCst)
        }
        fn remove_orphan(
            &self,
            dir: String,
            assert_owner: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
        ) -> BoxFuture<'static, Result<(), String>> {
            let out = assert_owner();
            if out.is_ok() {
                lock(&self.removed_orphans).push(dir);
            }
            Box::pin(async move { out })
        }
        fn free_bytes(&self, _dir: String) -> BoxFuture<'static, f64> {
            let f = *lock(&self.free);
            Box::pin(async move { f })
        }
        fn broadcast(&self, worktrees: Value) {
            lock(&self.events).push(worktrees);
        }
        fn now(&self) -> f64 {
            *lock(&self.now)
        }
    }

    async fn init_repo(dir: &Path) -> Repo {
        std::fs::create_dir_all(dir).unwrap();
        let p = dir.to_str().unwrap();
        assert_eq!(git(p, &["init", "-b", "main"]).await.code, 0);
        assert_eq!(git(p, &["config", "user.name", "Test"]).await.code, 0);
        assert_eq!(
            git(p, &["config", "user.email", "t@example.com"])
                .await
                .code,
            0
        );
        std::fs::write(dir.join("bun.lock"), "v1\n").unwrap();
        assert_eq!(git(p, &["add", "."]).await.code, 0);
        assert_eq!(git(p, &["commit", "-m", "init"]).await.code, 0);
        Repo {
            id: "app".into(),
            name: "app".into(),
            path: std::fs::canonicalize(dir)
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            source: "launch".into(),
            host: None,
            link: None,
            description: None,
            forge: None,
            group: String::new(),
            error: None,
            status: None,
            remotes: None,
            spec: None,
            favorite: None,
            archived: None,
            harness: None,
            pulls: None,
            peers: None,
        }
    }

    #[tokio::test]
    async fn tick_cuts_warm_slot_take_moves_it_and_routes_manage_want_and_prune() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = init_repo(&tmp.path().join("app")).await;
        let root = tmp.path().join("worktrees");
        std::fs::create_dir_all(&root).unwrap();
        let deps = FakeDeps::new(root.to_str().unwrap(), repo.clone());
        lock(&deps.want).insert(repo.path.clone(), 1);
        lock(&deps.gates).insert(repo.path.clone(), json!({ "setup": "true", "warm": 1 }));

        let pool = WarmPool::new(deps.clone());
        assert!(!pool.ready());
        // mutations before adoption are refused with 409
        let (st, _) = pool
            .handle("POST", "/api/worktrees/warm", br#"{"repo":"app","n":1}"#)
            .await
            .unwrap();
        assert_eq!(st, 409);

        pool.adopt().await;
        assert!(pool.ready());
        pool.tick().await;
        assert_eq!(deps.setup_runs.load(Ordering::SeqCst), 1);

        let info = pool.info().await.unwrap();
        assert_eq!(info["repos"][0]["warm"].as_array().unwrap().len(), 1);
        assert_eq!(info["repos"][0]["warm"][0]["name"], "warm-1");
        assert!(!lock(&deps.events).is_empty());

        // take moves the warm tree onto a new run branch without needing setup again
        let tip = rev_of(&repo.path, "refs/heads/main").await.unwrap();
        let dst = join(
            &join(root.to_str().unwrap(), &repo_key(&repo.path)),
            "run-1234",
        );
        let took = pool
            .take(&repo.path, &dst, "canopy/run-1234", &tip)
            .await
            .unwrap();
        assert_eq!(took, Take::Took { setup_again: false });
        assert!(Path::new(&dst).exists());
        assert_eq!(
            current_branch(&dst).await.as_deref(),
            Some("canopy/run-1234")
        );
        pool.idle().await;
        // after poke, warm-1 is refilled
        assert_eq!(
            pool.info().await.unwrap()["repos"][0]["warm"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        // lowering want to 0 via route trims warm-1
        let (st, body) = pool
            .handle("POST", "/api/worktrees/warm", br#"{"repo":"app","n":0}"#)
            .await
            .unwrap();
        assert_eq!(st, 200);
        assert_eq!(body["want"], 0);
        pool.idle().await;
        assert_eq!(
            pool.info().await.unwrap()["repos"][0]["warm"]
                .as_array()
                .unwrap()
                .len(),
            0
        );

        pool.stop();
        assert!(!pool.ready());
    }

    #[tokio::test]
    async fn failed_setup_records_fail_and_prune_clears_it_and_stale_trees() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = init_repo(&tmp.path().join("app")).await;
        let root = tmp.path().join("worktrees");
        std::fs::create_dir_all(&root).unwrap();
        let deps = FakeDeps::new(root.to_str().unwrap(), repo.clone());
        lock(&deps.want).insert(repo.path.clone(), 1);
        lock(&deps.gates).insert(repo.path.clone(), json!({ "setup": "false" }));
        deps.setup_ok.store(false, Ordering::SeqCst);

        let pool = WarmPool::new(deps.clone());
        pool.adopt().await;
        pool.tick().await;
        let info = pool.info().await.unwrap();
        assert_eq!(info["repos"][0]["warm"].as_array().unwrap().len(), 0);
        assert_eq!(info["repos"][0]["fails"].as_array().unwrap().len(), 1);
        assert_eq!(info["repos"][0]["fails"][0]["fails"], 1);

        // prune clears failure list
        let removed = pool.prune(Some(&repo.path)).await.unwrap();
        assert!(removed.is_empty());
        assert_eq!(
            pool.info().await.unwrap()["repos"][0]["fails"]
                .as_array()
                .unwrap()
                .len(),
            0
        );

        // succeed, advance clock past 24h, prune removes stale tree
        deps.setup_ok.store(true, Ordering::SeqCst);
        pool.tick().await;
        assert_eq!(
            pool.info().await.unwrap()["repos"][0]["warm"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        *lock(&deps.now) += canopy_core::warm::WARM_AGE + 1000.0;
        let removed = pool.prune(None).await.unwrap();
        assert_eq!(removed.len(), 1);
        assert_eq!(
            pool.info().await.unwrap()["repos"][0]["warm"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
    }
}
