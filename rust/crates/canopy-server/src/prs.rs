//! The PR watch's server half (FR-011, `src/server/prs.ts`): "open PR" on a
//! ready branch run, one loop that reads every open PR it opened, auto-fix
//! (failed check, conflict rebase or trusted review comment starts a fix run
//! on the branch and pushes what it commits), auto-merge with review screening
//! and holdout scenarios (`prscenarios.rs`), close, sweep close, capacity
//! holds, the routes and the `prs` event.

mod server;
#[cfg(test)]
mod tests;

pub use server::{new_hub, open_pr, route, watch_refusal};

use canopy_core::capacity::{Limited, limited_words};
use canopy_core::cron::parse_date_time;
use canopy_core::exec::{ExecOptions, ExecResult, GitTimeout, exec, git, git_with};
use canopy_core::health::ProbeResult;
use canopy_core::js::{
    field, list_at, num, num_at, number_string, sort_order, str_at, truthy, truthy_at,
};
use canopy_core::jsjson::{self, Unheld};
use canopy_core::pathx::{join, js_trim, js_trim_start};
use canopy_core::pr::{
    MAX_ATTEMPTS, POLL_BUSY, PR_FIELDS, check_key, comment_key, exhausted, fix_prompt_for_check,
    fix_prompt_for_comment, fix_prompt_for_conflict, merge_method, next_poll, parse_comments,
    parse_pr_view, parse_repo_default, pr_body, pr_number_of, ready_to_merge, ready_to_rebase,
    rebase_key, trusted, watch_holds,
};
use canopy_core::remote::{is_github, parse_remote};
use canopy_core::runtypes::is_run_active;
use canopy_core::sweep::SWEEP_COMMENT_PREFIX;
use canopy_core::types::now_ms;
use canopy_core::worktree::{
    Push, Rebase, dirty_files, push_branch, push_branch_lease, push_remote, rebase_onto,
    remove_run_tree, rev_of, show_at_head, subjects_since,
};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;
use tokio::sync::{mpsc, watch};

use crate::prscenarios::{PassChange, PrScenarioDeps, PrScenarios};

pub type Fut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// how often the loop looks for a PR that is due a read
pub const TICK_EVERY: u64 = 5_000;
/// how long after a push canopy made the PR is read at the busy pace
pub const FRESH_FOR: f64 = 10.0 * 60_000.0;
/// merged and closed PRs kept for the list
pub const KEEP_DONE: usize = 20;
/// the file a repo turns auto-merge on with, read from its main checkout's HEAD
pub const REPO_DEFAULT_FILE: &str = ".canopy/prs.json";
/// how often a PR the sweep closed is read, for a reopen
pub const SWEPT_POLL: f64 = 24.0 * 3_600_000.0;
/// how long a PR the sweep closed is watched for a reopen
pub const SWEPT_FOR: f64 = 30.0 * 24.0 * 3_600_000.0;
/// how far from the close the sweep's comment may be posted
pub const SWEEP_CLOSE_SKEW: f64 = 5.0 * 60_000.0;

/// what stops canopy for a PR whose lease push the remote refused
const MOVED: &str = "the branch moved on GitHub since canopy pushed; rebase it yourself";

const CLOSED_QUERY: &str = "query($owner: String!, $name: String!, $number: Int!) {
  viewer { login }
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      closedAt
      comments(last: 20) { nodes { body createdAt author { login } } }
    }
  }
}";

#[allow(dead_code)]
const STATE_QUERY: &str = "query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      state updatedAt isDraft
      autoMergeRequest { enabledAt }
      mergeQueueEntry { id }
    }
  }
}";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrError {
    pub status: u16,
    pub message: String,
}

impl PrError {
    pub fn new(message: impl Into<String>, status: u16) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(message, 409)
    }
}

impl std::fmt::Display for PrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Result of `swept_at_of`: who closed a PR from `CLOSED_QUERY`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SweptAt {
    /// Closed by canopy's sweep at this unix ms timestamp.
    Swept(f64),
    /// Closed by someone else (not the sweep).
    NotOurs,
    /// Answer or `closedAt` could not be read.
    Unread,
}

fn parse_iso_utc(text: &str) -> Option<f64> {
    parse_date_time(text, &jiff::tz::TimeZone::UTC)
}

/// `prNowOf()`: `STATE_QUERY`'s answer, or None when it does not read.
#[allow(dead_code)]
pub fn pr_now_of(body: &Value) -> Option<Value> {
    let pr = body
        .get("data")?
        .get("repository")?
        .get("pullRequest")?
        .as_object()?;
    let state = pr.get("state")?.as_str()?;
    let updated_at = parse_iso_utc(pr.get("updatedAt")?.as_str()?)?;
    Some(json!({
        "state": state,
        "updatedAt": num(updated_at),
        "draft": pr.get("isDraft") == Some(&Value::Bool(true)),
        "autoMerge": pr.get("autoMergeRequest").is_some_and(|v| !v.is_null()),
        "queued": pr.get("mergeQueueEntry").is_some_and(|v| !v.is_null()),
    }))
}

/// `prQuery()`: the words `gh api graphql` takes for a query on one PR.
fn pr_query(query: &str, slug: &str, number: f64) -> Vec<String> {
    let mut parts = slug.split('/');
    let owner = parts.next().unwrap_or("");
    let name = parts.next().unwrap_or("");
    vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={query}"),
        "-f".into(),
        format!("owner={owner}"),
        "-f".into(),
        format!("name={name}"),
        "-F".into(),
        format!("number={}", number_string(number)),
    ]
}

/// `sweptAtOf()`: when the sweep closed the PR, from `CLOSED_QUERY`'s answer.
pub fn swept_at_of(body: &Value) -> SweptAt {
    let Some(data) = body.get("data").and_then(Value::as_object) else {
        return SweptAt::Unread;
    };
    let Some(viewer) = data
        .get("viewer")
        .and_then(|v| v.get("login"))
        .and_then(Value::as_str)
    else {
        return SweptAt::Unread;
    };
    let Some(pr) = data
        .get("repository")
        .and_then(|r| r.get("pullRequest"))
        .and_then(Value::as_object)
    else {
        return SweptAt::Unread;
    };
    let Some(nodes) = pr
        .get("comments")
        .and_then(|c| c.get("nodes"))
        .and_then(Value::as_array)
    else {
        return SweptAt::Unread;
    };
    let Some(closed_at) = pr
        .get("closedAt")
        .and_then(Value::as_str)
        .and_then(parse_iso_utc)
    else {
        return SweptAt::Unread;
    };
    let me = viewer.to_lowercase();
    let ours = nodes.iter().any(|c| {
        let Some(c) = c.as_object() else {
            return false;
        };
        let (Some(body), Some(created_at), Some(author)) = (
            c.get("body").and_then(Value::as_str),
            c.get("createdAt").and_then(Value::as_str),
            c.get("author")
                .and_then(|a| a.get("login"))
                .and_then(Value::as_str),
        ) else {
            return false;
        };
        let Some(at) = parse_iso_utc(created_at) else {
            return false;
        };
        js_trim_start(body).starts_with(SWEEP_COMMENT_PREFIX)
            && author.to_lowercase() == me
            && (at - closed_at).abs() <= SWEEP_CLOSE_SKEW
    });
    if ours {
        SweptAt::Swept(closed_at)
    } else {
        SweptAt::NotOurs
    }
}

/// `pace()`: when a watch is read next, from now.
pub fn pace(w: &Value) -> Option<f64> {
    if w.get("swept").is_some() || w.get("closeUnread").is_some() {
        Some(SWEPT_POLL)
    } else {
        next_poll(w)
    }
}

/// The last non-empty line: stderr wins when it has text, otherwise stdout does.
pub(crate) fn last_line(r: &ExecResult, what: &str) -> String {
    let text = if js_trim(&r.stderr).is_empty() {
        js_trim(&r.stdout)
    } else {
        js_trim(&r.stderr)
    };
    text.split('\n')
        .rfind(|line| !line.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{what} exited {}", r.code))
}

async fn run_gh(args: &[String], cwd: Option<&str>) -> ExecResult {
    let mut cmd = Vec::with_capacity(args.len() + 1);
    cmd.push("gh");
    for a in args {
        cmd.push(a.as_str());
    }
    exec(
        &cmd,
        &ExecOptions {
            cwd: cwd.map(str::to_string),
            timeout_ms: Some(60_000),
            ..ExecOptions::default()
        },
    )
    .await
}

pub(crate) async fn remote_slug(repo_path: &str, remote: &str) -> Option<String> {
    let r = git(repo_path, &["remote", "get-url", remote]).await;
    if r.code != 0 {
        return None;
    }
    let parsed = parse_remote(js_trim(&r.stdout))?;
    is_github(&parsed.host).then(|| format!("{}/{}", parsed.owner, parsed.name).to_lowercase())
}

fn with_key(v: &Value, key: &str, val: Value) -> Value {
    let mut m = v.as_object().cloned().unwrap_or_default();
    m.insert(key.into(), val);
    Value::Object(m)
}

fn without_key(v: &Value, key: &str) -> Value {
    let mut m = v.as_object().cloned().unwrap_or_default();
    m.shift_remove(key);
    Value::Object(m)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Dependencies of `PrHub` (`PrDeps` in `src/server/prs.ts`).
pub trait PrDeps: Send + Sync + 'static {
    fn broadcast(&self, prs: Vec<Value>);

    fn gh<'a>(&'a self, args: &'a [String], cwd: Option<&'a str>) -> Fut<'a, ExecResult> {
        Box::pin(run_gh(args, cwd))
    }

    fn slug_of<'a>(&'a self, repo_path: &'a str, remote: &'a str) -> Fut<'a, Option<String>> {
        Box::pin(remote_slug(repo_path, remote))
    }

    fn record(&self, id: &str) -> Option<Value>;
    fn queue_hold(&self, id: &str) -> Option<String>;
    fn mark_pr(&self, id: &str, pr: Option<f64>);
    fn forget<'a>(&'a self, id: &'a str) -> Fut<'a, ()>;

    fn stop_tree<'a>(&'a self, _dir: &'a str) -> Fut<'a, Result<Vec<String>, String>> {
        Box::pin(async { Ok(vec![]) })
    }

    fn start_fix<'a>(
        &'a self,
        rec: &'a Value,
        prompt: &'a str,
        label: &'a str,
        priority: Option<&'a str>,
    ) -> Fut<'a, Result<Value, String>>;

    fn hold(&self, _priority: &str) -> Option<String> {
        None
    }

    fn branch_busy(&self, _id: &str) -> bool {
        false
    }

    fn limited_run(&self, _id: &str) -> Option<Value> {
        None
    }

    fn run_active(&self, id: &str) -> bool;
    fn run_ok(&self, id: &str) -> bool;

    fn sort<'a>(&'a self, rec: &'a Value, now: f64) -> Fut<'a, Result<Value, String>>;
    fn scenarios(&self) -> PrScenarioDeps;

    fn work_note(&self, _id: &str, _text: &str) {}
    fn work_close(&self, _id: &str, _end: &str, _text: &str) {}
    fn work_link(&self, _id: &str, _pr: Value) {}
    fn report(&self, _r: ProbeResult) {}

    fn now(&self) -> f64 {
        now_ms() as f64
    }
}

/// Serializes disk writes for `prs/<id>.json` and tracks in-flight writes
/// so `idle()` can wait until every file is on disk.
struct WriteQueue {
    tx: mpsc::UnboundedSender<(String, Option<String>)>,
    pending: watch::Sender<usize>,
}

impl WriteQueue {
    fn new() -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel::<(String, Option<String>)>();
        let (pending, _) = watch::channel(0usize);
        let p = pending.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                while let Some((path, text)) = rx.recv().await {
                    let res = tokio::task::spawn_blocking(move || {
                        crate::landing::write_file(&path, text.as_deref())
                    })
                    .await;
                    match res {
                        Ok(Ok(())) => {}
                        Ok(Err(err)) => eprintln!("prs: {err}"),
                        Err(err) => eprintln!("prs: {err}"),
                    }
                    p.send_modify(|n| *n = n.saturating_sub(1));
                }
            });
        }
        Self { tx, pending }
    }

    fn enqueue(&self, path: String, text: Option<String>) {
        self.pending.send_modify(|n| *n += 1);
        if self.tx.send((path, text)).is_err() {
            self.pending.send_modify(|n| *n = n.saturating_sub(1));
        }
    }

    async fn idle(&self) {
        let mut rx = self.pending.subscribe();
        let _ = rx.wait_for(|&n| n == 0).await;
    }
}

struct Inner {
    /// Ordered map preserving JS `Map` insertion order.
    watches: Map<String, Value>,
    due: HashMap<String, f64>,
    released: HashSet<String>,
    keeping: bool,
    stopped: bool,
    unsure: Option<String>,
    fresh: HashMap<String, f64>,
    perms: HashMap<String, Option<String>>,
    timer: Option<tokio::task::JoinHandle<()>>,
}

struct TickGuard<'a>(&'a AtomicBool);
impl Drop for TickGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

struct CountGuard(watch::Sender<usize>);
impl Drop for CountGuard {
    fn drop(&mut self) {
        self.0.send_modify(|n| *n = n.saturating_sub(1));
    }
}

pub struct PrHub {
    deps: Arc<dyn PrDeps>,
    dir: String,
    tick_every: Duration,
    serial: tokio::sync::Mutex<()>,
    serial_gen: AtomicU64,
    inner: Mutex<Inner>,
    ticking: AtomicBool,
    pending_ticks: watch::Sender<usize>,
    writes: WriteQueue,
    holdout: OnceLock<PrScenarios>,
    me: OnceLock<Weak<PrHub>>,
}

impl PrHub {
    pub fn new(deps: Arc<dyn PrDeps>, dir: String, tick_every: Duration) -> Arc<Self> {
        let (pending_ticks, _) = watch::channel(0usize);
        let hub = Arc::new(Self {
            deps,
            dir,
            tick_every,
            serial: tokio::sync::Mutex::new(()),
            serial_gen: AtomicU64::new(0),
            inner: Mutex::new(Inner {
                watches: Map::new(),
                due: HashMap::new(),
                released: HashSet::new(),
                keeping: false,
                stopped: false,
                unsure: None,
                fresh: HashMap::new(),
                perms: HashMap::new(),
                timer: None,
            }),
            ticking: AtomicBool::new(false),
            pending_ticks,
            writes: WriteQueue::new(),
            holdout: OnceLock::new(),
            me: OnceLock::new(),
        });
        let weak = Arc::downgrade(&hub);
        let _ = hub.me.set(weak.clone());
        let deps_weak = weak.clone();
        let now_weak = weak.clone();
        let ended_weak = weak.clone();
        let unsure_weak = weak;
        let holdout = PrScenarios::new(
            Arc::new(move || {
                deps_weak
                    .upgrade()
                    .expect("PrHub alive during PrScenarios::gate")
                    .deps
                    .scenarios()
            }),
            Arc::new(move || {
                now_weak
                    .upgrade()
                    .map_or_else(|| now_ms() as f64, |h| h.now())
            }),
            Arc::new(move |id, change| {
                let w = ended_weak.clone();
                Box::pin(async move {
                    if let Some(h) = w.upgrade() {
                        h.pass_ended(id, change).await;
                    }
                })
            }),
            Some(Arc::new(move |why: &str| {
                if let Some(h) = unsure_weak.upgrade() {
                    h.mark_unsure(why);
                }
            })),
        );
        let _ = hub.holdout.set(holdout);
        hub
    }

    fn holdout(&self) -> &PrScenarios {
        self.holdout.get().expect("holdout set in PrHub::new")
    }

    fn now(&self) -> f64 {
        self.deps.now()
    }

    pub fn info(&self) -> Vec<Value> {
        let mut list: Vec<Value> = lock(&self.inner).watches.values().cloned().collect();
        list.sort_by(|a, b| {
            let ao = num_at(a, "openedAt").unwrap_or(f64::NAN);
            let bo = num_at(b, "openedAt").unwrap_or(f64::NAN);
            sort_order(bo - ao)
        });
        list
    }

    pub fn keeps(&self) -> bool {
        lock(&self.inner).keeping
    }

    pub fn unsure(&self) -> bool {
        lock(&self.inner).unsure.is_some()
    }

    /// Why the watch stopped answering, the first reason it met.
    pub fn unsure_why(&self) -> Option<String> {
        lock(&self.inner).unsure.clone()
    }

    pub fn mark_unsure(&self, why: &str) {
        let mut inner = lock(&self.inner);
        if inner.unsure.is_none() {
            inner.unsure = Some(why.to_string());
        }
    }

    #[allow(dead_code)]
    pub fn watch_for(&self, slug: &str, number: f64) -> Option<Value> {
        let want = slug.to_lowercase();
        lock(&self.inner)
            .watches
            .values()
            .find(|w| {
                num_at(w, "number") == Some(number)
                    && str_at(w, "slug").is_some_and(|s| s.to_lowercase() == want)
            })
            .cloned()
    }

    fn publish(&self) {
        self.deps.broadcast(self.info());
    }

    async fn lock_serial(&self) -> tokio::sync::MutexGuard<'_, ()> {
        let g = self.serial.lock().await;
        self.serial_gen.fetch_add(1, Ordering::SeqCst);
        g
    }

    /// Resolves once every change asked for so far is done and on disk,
    /// scenario passes going included.
    pub async fn idle(&self) {
        loop {
            let gen_before = self.serial_gen.load(Ordering::SeqCst);
            let mut ticks = self.pending_ticks.subscribe();
            let _ = ticks.wait_for(|&n| n == 0).await;
            let g = self.serial.lock().await;
            drop(g);
            self.holdout().idle().await;
            self.writes.idle().await;
            if self.serial_gen.load(Ordering::SeqCst) == gen_before
                && *self.pending_ticks.borrow() == 0
            {
                break;
            }
        }
    }

    /* ---------- records ---------- */

    fn save(&self, w: Value) {
        let id = field(&w, "id");
        let text = {
            let mut inner = lock(&self.inner);
            inner.watches.insert(id.clone(), w.clone());
            inner.keeping.then(|| jsjson::stringify_pretty(&w))
        };
        if let Some(text) = text {
            self.writes
                .enqueue(join(&self.dir, &format!("{id}.json")), Some(text));
        }
    }

    fn drop_watch(&self, id: &str) {
        let keeping = {
            let mut inner = lock(&self.inner);
            inner.watches.shift_remove(id);
            inner.due.remove(id);
            inner.keeping
        };
        if keeping {
            self.writes
                .enqueue(join(&self.dir, &format!("{id}.json")), None);
        }
    }

    /// Merged and closed PRs past the newest `KEEP_DONE` go; one the sweep
    /// closed stays for its 30 days.
    fn prune(&self) {
        let done: Vec<String> = self
            .info()
            .into_iter()
            .filter(|w| {
                w.get("state")
                    .and_then(|s| str_at(s, "status"))
                    .is_some_and(|st| st != "open")
                    && w.get("swept").is_none()
                    && w.get("closeUnread").is_none()
            })
            .skip(KEEP_DONE)
            .map(|w| field(&w, "id"))
            .collect();
        for id in done {
            self.drop_watch(&id);
        }
    }

    /// Loads `prs/*.json` from disk and turns `keeping` on, without arming
    /// `due` or publishing yet (for server startup before restored flows run).
    pub async fn adopt_records(&self) {
        lock(&self.inner).keeping = true;
        let dir = self.dir.clone();
        let loaded = tokio::task::spawn_blocking(move || read_watches_from_dir(&dir))
            .await
            .unwrap_or_default();
        if loaded.unheld {
            self.mark_unsure("a PR watch file holds what serde cannot read");
        }
        let mut inner = lock(&self.inner);
        for (id, w) in loaded.watches {
            if !inner.watches.contains_key(&id) {
                inner.watches.insert(id, w);
            }
        }
    }

    /// Arms `due` for every adopted watch that needs polling and publishes.
    pub fn finish_adopt(&self) {
        let now = self.now();
        {
            let mut inner = lock(&self.inner);
            let ids: Vec<String> = inner
                .watches
                .values()
                .filter(|w| pace(w).is_some())
                .map(|w| field(w, "id"))
                .collect();
            for id in ids {
                inner.due.entry(id).or_insert(now);
            }
        }
        self.publish();
    }

    /// `adopt()`: loads records from disk, arms due reads, and publishes.
    #[allow(dead_code)]
    pub async fn adopt(&self) {
        self.adopt_records().await;
        self.finish_adopt();
    }

    pub fn detach(&self) {
        lock(&self.inner).keeping = false;
    }

    pub fn start(&self) {
        let mut inner = lock(&self.inner);
        inner.stopped = false;
        if inner.timer.is_some() {
            return;
        }
        let Some(me) = self.me.get().cloned() else {
            return;
        };
        let every = self.tick_every;
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            inner.timer = Some(rt.spawn(async move {
                let mut interval = tokio::time::interval(every);
                interval.tick().await;
                loop {
                    interval.tick().await;
                    let Some(hub) = me.upgrade() else {
                        break;
                    };
                    hub.tick().await;
                }
            }));
        }
    }

    pub fn stop(&self) {
        let mut inner = lock(&self.inner);
        inner.stopped = true;
        if let Some(t) = inner.timer.take() {
            t.abort();
        }
    }

    pub fn holds(&self, id: &str) -> bool {
        let inner = lock(&self.inner);
        watch_holds(inner.watches.get(id))
    }

    /// The watched PRs canopy is working on, as `slug#number` (lowercased).
    #[allow(dead_code)]
    pub fn busy(&self) -> HashSet<String> {
        let list: Vec<Value> = lock(&self.inner).watches.values().cloned().collect();
        let mut out = HashSet::new();
        for w in list {
            if truthy(w.get("fixing"))
                || truthy_at(&w, "autoMerge")
                || self.deps.run_active(&field(&w, "runId"))
            {
                out.insert(format!(
                    "{}#{}",
                    field(&w, "slug").to_lowercase(),
                    number_string(num_at(&w, "number").unwrap_or(0.0))
                ));
            }
        }
        out
    }

    fn find(&self, id: &str) -> Option<Value> {
        let inner = lock(&self.inner);
        inner.watches.get(id).cloned().or_else(|| {
            inner
                .watches
                .values()
                .find(|w| str_at(w, "runId") == Some(id))
                .cloned()
        })
    }

    fn spawn_tick(&self) {
        if let Some(hub) = self.me.get().and_then(Weak::upgrade)
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            self.pending_ticks.send_modify(|n| *n += 1);
            let guard = CountGuard(self.pending_ticks.clone());
            rt.spawn(async move {
                let _guard = guard;
                hub.tick().await;
            });
        }
    }

    /* ---------- open ---------- */

    pub async fn open(&self, id: &str, draft: bool) -> Result<Value, PrError> {
        let _turn = self.lock_serial().await;
        let Some(rec) = self.deps.record(id) else {
            return Err(PrError::new("no branch run by that id", 404));
        };
        let Some(branch_id) = rec.get("id").and_then(Value::as_str) else {
            return Err(PrError::new("invalid branch id", 400));
        };
        if branch_id.is_empty()
            || branch_id.contains('\0')
            || Path::new(branch_id).file_name() != Some(OsStr::new(branch_id))
        {
            return Err(PrError::new("invalid branch id", 400));
        }
        if rec.get("pr").is_some() {
            return Err(PrError::conflict(format!(
                "it opened PR #{} already",
                field(&rec, "pr")
            )));
        }
        let run_id = field(&rec, "runId");
        if self.deps.run_active(&run_id) {
            return Err(PrError::conflict(
                "the run is still going; open its PR once it ends",
            ));
        }
        if rec["state"] != "ready" {
            return Err(PrError::conflict(format!(
                "only a ready run opens a PR; this one is {}",
                field(&rec, "state")
            )));
        }
        if let Some(held) = self.deps.queue_hold(branch_id) {
            return Err(PrError::conflict(format!(
                "{held}; a run lands or opens a PR, never both"
            )));
        }
        let dir = field(&rec, "dir");
        if !dirty_files(&dir).await.is_ok_and(|f| f.is_empty()) {
            return Err(PrError::conflict("its worktree has changes not committed"));
        }
        let repo_path = field(&rec, "repoPath");
        let target = field(&rec, "target");
        let Some(remote) = push_remote(&repo_path, &target).await else {
            return Err(PrError::conflict("its repo has no remote to push to"));
        };
        let Some(slug) = self.deps.slug_of(&repo_path, &remote).await else {
            return Err(PrError::conflict(format!(
                "its remote {remote} is not on GitHub"
            )));
        };
        let auth = self.deps.gh(&["auth".into(), "status".into()], None).await;
        if auth.code != 0 {
            return Err(PrError::conflict("gh is not logged in on this machine"));
        }
        let Some(head) = rev_of(&dir, "HEAD").await else {
            return Err(PrError::conflict("its worktree is gone"));
        };
        let branch = field(&rec, "branch");
        if let Push::Rejected(why) = push_branch(&dir, &remote, &branch).await {
            return Err(PrError::conflict(format!("the push was refused: {why}")));
        }
        let subjects = subjects_since(&dir, &target).await;
        let title = subjects
            .first()
            .map(String::as_str)
            .or_else(|| rec["note"].as_str()?.split('\n').next())
            .unwrap_or(&branch);
        let body = pr_body(&field(&rec, "note"), &subjects, rec["work"].as_str());
        let mut args: Vec<String> = vec![
            "pr".into(),
            "create".into(),
            "-R".into(),
            slug.clone(),
            "--head".into(),
            branch.clone(),
            "--base".into(),
            target.clone(),
            "--title".into(),
            title.to_string(),
            "--body".into(),
            body,
        ];
        if draft {
            args.push("--draft".into());
        }
        let made = self.deps.gh(&args, Some(&repo_path)).await;
        let Some(number) = (made.code == 0)
            .then(|| pr_number_of(&made.stdout))
            .flatten()
        else {
            return Err(PrError::new(
                format!("gh pr create: {}", last_line(&made, "gh pr create")),
                502,
            ));
        };
        let url = js_trim(&made.stdout)
            .rsplit('\n')
            .next()
            .unwrap_or_default()
            .to_string();
        let now = self.now();
        let defaults = show_at_head(&repo_path, REPO_DEFAULT_FILE).await;
        let auto_merge = parse_repo_default(defaults.as_deref())["autoMerge"].clone();

        let mut watch = Map::new();
        for key in [
            "id", "runId", "repoId", "repoPath", "branch", "target", "dir", "note",
        ] {
            if let Some(value) = rec.get(key) {
                watch.insert(key.into(), value.clone());
            }
        }
        watch.extend([
            ("slug".into(), Value::String(slug)),
            ("remote".into(), Value::String(remote)),
            ("number".into(), num(number)),
            ("url".into(), Value::String(url.clone())),
            ("autoFix".into(), Value::Bool(false)),
            ("autoMerge".into(), auto_merge),
            ("pushed".into(), Value::String(head)),
            ("attempts".into(), json!({})),
            ("seenComment".into(), num(0.0)),
            ("openedAt".into(), num(now)),
            ("updatedAt".into(), num(now)),
        ]);
        if let Some(work) = rec.get("work").filter(|w| truthy(Some(w))) {
            watch.insert("work".into(), work.clone());
        }
        let w = Value::Object(watch);
        self.save(w.clone());
        if let Some(work) = str_at(&w, "work").filter(|s| !s.is_empty()) {
            self.deps
                .work_link(work, json!({ "number": num(number), "url": url }));
            self.deps
                .work_note(work, &format!("PR #{} opened", number_string(number)));
        }
        self.deps.mark_pr(branch_id, Some(number));
        {
            let mut inner = lock(&self.inner);
            inner.due.insert(branch_id.to_string(), now);
            inner.fresh.insert(branch_id.to_string(), now + FRESH_FOR);
        }
        self.publish();
        Ok(w)
    }

    /* ---------- toggles, rebase and close ---------- */

    pub async fn set(
        &self,
        id: &str,
        auto_fix: Option<bool>,
        auto_merge: Option<bool>,
    ) -> Result<Value, PrError> {
        let _turn = self.lock_serial().await;
        let Some(had) = self.find(id) else {
            return Err(PrError::new("no PR by that id", 404));
        };
        let mut w = with_key(&had, "updatedAt", num(self.now()));
        if let Some(am) = auto_merge {
            w = with_key(&w, "autoMerge", Value::Bool(am));
        }
        let had_fix = truthy_at(&had, "autoFix");
        if let Some(af) = auto_fix
            && af != had_fix
        {
            w = with_key(&w, "autoFix", Value::Bool(af));
            if af {
                w = without_key(&w, "gaveUp");
                w = with_key(&w, "attempts", json!({}));
                let comments = self.comments(&w).await.unwrap_or_default();
                let mut seen = num_at(&w, "seenComment").unwrap_or(0.0);
                for c in comments {
                    if let Some(cid) = num_at(&c, "id")
                        && cid > seen
                    {
                        seen = cid;
                    }
                }
                w = with_key(&w, "seenComment", num(seen));
            }
        }
        let wid = field(&w, "id");
        self.save(w.clone());
        if pace(&w).is_some() {
            lock(&self.inner).due.insert(wid, self.now());
        }
        self.publish();
        self.spawn_tick();
        Ok(w)
    }

    pub async fn rebase_now(&self, id: &str) -> Result<Value, PrError> {
        let _turn = self.lock_serial().await;
        let Some(had) = self.find(id) else {
            return Err(PrError::new("no PR by that id", 404));
        };
        if truthy(had.get("fixing")) {
            return Err(PrError::conflict("a fix is going; stop it first"));
        }
        if truthy(had.get("rebasing")) {
            return Err(PrError::conflict("a rebase is going"));
        }
        let wid = field(&had, "id");
        if self.deps.branch_busy(&wid) {
            return Err(PrError::conflict(
                "a run works on its branch; rebase once it ends",
            ));
        }
        let Some(state) = had.get("state") else {
            return Err(PrError::conflict("the PR has not been read yet"));
        };
        let ready = ready_to_rebase(state, &had);
        if !truthy_at(&ready, "ok") {
            return Err(PrError::conflict(field(&ready, "why")));
        }
        let rebased = self.rebase(had.clone()).await;
        let w = with_key(&rebased, "updatedAt", num(self.now()));
        self.save(w.clone());
        let now = self.now();
        {
            let mut inner = lock(&self.inner);
            if field(&w, "pushed") != field(&had, "pushed") {
                inner.fresh.insert(wid.clone(), now + FRESH_FOR);
            }
            if pace(&w).is_some() {
                inner.due.insert(wid, now + POLL_BUSY);
            }
        }
        self.publish();
        Ok(w)
    }

    pub async fn close(&self, id: &str) -> Result<(), PrError> {
        let _turn = self.lock_serial().await;
        let Some(w) = self.find(id) else {
            return Err(PrError::new("no PR by that id", 404));
        };
        if let Some(fixing_run) = w.get("fixing").and_then(|f| str_at(f, "run"))
            && self.deps.run_active(fixing_run)
        {
            return Err(PrError::conflict("a fix is going; stop it first"));
        }
        let status = w.get("state").and_then(|s| str_at(s, "status"));
        if status != Some("merged") {
            let number = number_string(num_at(&w, "number").unwrap_or(0.0));
            let r = self
                .deps
                .gh(
                    &[
                        "pr".into(),
                        "close".into(),
                        number,
                        "-R".into(),
                        field(&w, "slug"),
                    ],
                    None,
                )
                .await;
            if r.code != 0 && status != Some("closed") {
                return Err(PrError::new(
                    format!("gh pr close: {}", last_line(&r, "gh pr close")),
                    502,
                ));
            }
            let _ = git(
                &field(&w, "repoPath"),
                &[
                    "push",
                    &field(&w, "remote"),
                    "--delete",
                    &field(&w, "branch"),
                ],
            )
            .await;
        }
        let wid = field(&w, "id");
        self.drop_watch(&wid);
        self.deps.mark_pr(&wid, None);
        self.publish();
        Ok(())
    }

    #[allow(dead_code)]
    pub async fn sweep_close(&self, id: &str, comment: &str) -> Result<(), PrError> {
        let _turn = self.lock_serial().await;
        let Some(w) = self.find(id) else {
            return Err(PrError::new("no PR by that id", 404));
        };
        if let Some(fixing_run) = w.get("fixing").and_then(|f| str_at(f, "run"))
            && self.deps.run_active(fixing_run)
        {
            return Err(PrError::conflict("a fix is going; stop it first"));
        }
        if truthy_at(&w, "autoMerge") {
            return Err(PrError::conflict("canopy's auto-merge is on for it"));
        }
        if self.deps.run_active(&field(&w, "runId")) {
            return Err(PrError::conflict("a run on its branch is still going"));
        }
        let number = number_string(num_at(&w, "number").unwrap_or(0.0));
        let r = self
            .deps
            .gh(
                &[
                    "pr".into(),
                    "close".into(),
                    number,
                    "-R".into(),
                    field(&w, "slug"),
                    "--comment".into(),
                    comment.into(),
                ],
                None,
            )
            .await;
        if r.code != 0 {
            return Err(PrError::new(
                format!("gh pr close: {}", last_line(&r, "gh pr close")),
                502,
            ));
        }
        let now = self.now();
        let mut next = w.clone();
        if let Some(state) = w.get("state") {
            next = with_key(&next, "state", with_key(state, "status", json!("closed")));
        }
        next = with_key(&next, "swept", num(now));
        next = with_key(&next, "updatedAt", num(now));
        let wid = field(&w, "id");
        self.save(next);
        {
            let mut inner = lock(&self.inner);
            inner.due.insert(wid.clone(), now + SWEPT_POLL);
            inner.fresh.remove(&wid);
        }
        self.publish();
        Ok(())
    }

    #[allow(dead_code)]
    pub async fn close_authored(
        &self,
        slug: &str,
        number: f64,
        comment: &str,
    ) -> Result<(), PrError> {
        if let Some(w) = self.watch_for(slug, number) {
            return self.sweep_close(&field(&w, "id"), comment).await;
        }
        let r = self
            .deps
            .gh(
                &[
                    "pr".into(),
                    "close".into(),
                    number_string(number),
                    "-R".into(),
                    slug.into(),
                    "--comment".into(),
                    comment.into(),
                ],
                None,
            )
            .await;
        if r.code != 0 {
            return Err(PrError::new(
                format!("gh pr close: {}", last_line(&r, "gh pr close")),
                502,
            ));
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub async fn read_state(&self, slug: &str, number: f64) -> Result<Value, PrError> {
        let r = self
            .deps
            .gh(&pr_query(STATE_QUERY, slug, number), None)
            .await;
        if r.code != 0 {
            return Err(PrError::new(
                format!("gh api graphql: {}", last_line(&r, "gh api graphql")),
                502,
            ));
        }
        let parsed = serde_json::from_str::<Value>(&r.stdout)
            .ok()
            .and_then(|v| pr_now_of(&v));
        parsed.ok_or_else(|| PrError::new("gh api graphql: its answer did not read", 502))
    }

    async fn who_closed(&self, w: Value) -> Value {
        let since = num_at(&w, "closeUnread");
        let rest = without_key(&w, "closeUnread");
        let number = num_at(&w, "number").unwrap_or(0.0);
        let r = self
            .deps
            .gh(&pr_query(CLOSED_QUERY, &field(&w, "slug"), number), None)
            .await;
        let at = if r.code == 0 {
            serde_json::from_str::<Value>(&r.stdout)
                .ok()
                .map_or(SweptAt::Unread, |v| swept_at_of(&v))
        } else {
            SweptAt::Unread
        };
        match at {
            SweptAt::Unread => {
                let why = format!(
                    "reading who closed PR #{}: {}",
                    number_string(number),
                    if r.code == 0 {
                        "the answer did not read".to_string()
                    } else {
                        last_line(&r, "gh api graphql")
                    }
                );
                let next = with_key(
                    &rest,
                    "closeUnread",
                    num(since.unwrap_or_else(|| self.now())),
                );
                with_key(&next, "error", Value::String(why))
            }
            SweptAt::NotOurs => {
                self.deps.mark_pr(&field(&w, "id"), None);
                rest
            }
            SweptAt::Swept(closed_at) => with_key(&rest, "swept", num(closed_at)),
        }
    }

    pub fn forget_branch(&self, id: &str) {
        if !lock(&self.inner).watches.contains_key(id) {
            return;
        }
        self.drop_watch(id);
        self.publish();
    }

    /* ---------- runs ---------- */

    pub fn on_run(&self, run: &Value) {
        let Some(origin) = run.get("branch").and_then(|b| str_at(b, "origin")) else {
            return;
        };
        let Some(w) = lock(&self.inner).watches.get(origin).cloned() else {
            return;
        };
        let run_id = field(run, "id");
        if field(&w, "runId") != run_id {
            self.save(with_key(&w, "runId", Value::String(run_id.clone())));
            self.publish();
        }
        if w.get("fixing").and_then(|f| str_at(f, "run")) == Some(run_id.as_str())
            && !is_run_active(run)
        {
            lock(&self.inner).due.insert(field(&w, "id"), self.now());
            self.spawn_tick();
        }
    }

    /* ---------- the loop ---------- */

    pub async fn tick(&self) {
        if lock(&self.inner).stopped {
            return;
        }
        if self
            .ticking
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let _guard = TickGuard(&self.ticking);
        let now = self.now();
        let ids: Vec<String> = lock(&self.inner)
            .due
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(id, _)| id.clone())
            .collect();
        let mut ok = 0usize;
        let mut failed: Option<String> = None;
        for id in &ids {
            if lock(&self.inner).stopped {
                break;
            }
            let why = {
                let _turn = self.lock_serial().await;
                self.poll(id).await
            };
            if let Some(w) = why {
                failed = Some(w);
            } else {
                ok += 1;
            }
        }
        if !ids.is_empty() {
            self.deps.report(if ok == 0 && failed.is_some() {
                ProbeResult::Down {
                    why: failed.unwrap_or_default(),
                    detail: None,
                }
            } else {
                ProbeResult::Ok { detail: None }
            });
        }
    }

    async fn poll(&self, id: &str) -> Option<String> {
        let Some(had) = lock(&self.inner).watches.get(id).cloned() else {
            lock(&self.inner).due.remove(id);
            return None;
        };
        let since = num_at(&had, "swept").or_else(|| num_at(&had, "closeUnread"));
        if let Some(since) = since
            && had.get("error").is_some()
            && self.now() - since >= SWEPT_FOR
        {
            self.drop_watch(id);
            self.publish();
            return None;
        }
        let number = num_at(&had, "number").unwrap_or(0.0);
        let r = self
            .deps
            .gh(
                &[
                    "pr".into(),
                    "view".into(),
                    number_string(number),
                    "-R".into(),
                    field(&had, "slug"),
                    "--json".into(),
                    PR_FIELDS.into(),
                ],
                None,
            )
            .await;
        let parsed: Result<Value, String> = if r.code != 0 {
            Err(last_line(&r, "gh pr view"))
        } else {
            serde_json::from_str::<Value>(&r.stdout)
                .map_err(|e| e.to_string())
                .and_then(|v| parse_pr_view(&v))
        };
        let mut w = match parsed {
            Ok(state) => {
                let mut cur = without_key(&had, "error");
                cur = with_key(&cur, "state", state);
                cur = with_key(&cur, "polledAt", num(self.now()));
                if cur.get("state").and_then(|s| str_at(s, "status")) != Some("closed") {
                    cur = without_key(&cur, "swept");
                    cur = without_key(&cur, "closeUnread");
                }
                cur
            }
            Err(err) => {
                let why = format!("reading PR #{}: {err}", number_string(number));
                let now = self.now();
                let next = with_key(
                    &with_key(&had, "error", Value::String(why.clone())),
                    "polledAt",
                    num(now),
                );
                self.save(next);
                lock(&self.inner)
                    .due
                    .insert(id.to_string(), now + pace(&had).unwrap_or(0.0));
                self.publish();
                return Some(why);
            }
        };

        if let Some(swept) = num_at(&w, "swept")
            && w.get("state").and_then(|s| str_at(s, "status")) == Some("closed")
            && self.now() - swept >= SWEPT_FOR
        {
            self.drop_watch(id);
            self.publish();
            return None;
        }

        if w.get("state").and_then(|s| str_at(s, "status")) == Some("merged") {
            let fixing_active = w
                .get("fixing")
                .and_then(|f| str_at(f, "run"))
                .is_some_and(|r| self.deps.run_active(r));
            let run_active = self.deps.run_active(&field(&w, "runId"));
            if fixing_active || run_active {
                let now = self.now();
                self.save(with_key(&w, "updatedAt", num(now)));
                lock(&self.inner)
                    .due
                    .insert(id.to_string(), now + POLL_BUSY);
                self.publish();
                return None;
            }
            let rest = without_key(&w, "fixing");
            self.merged(rest).await;
            return None;
        }

        if let Some(fixing_run) = w.get("fixing").and_then(|f| str_at(f, "run"))
            && !self.deps.run_active(fixing_run)
        {
            w = self.finish_fix(w).await;
        }

        let had_status = had.get("state").and_then(|s| str_at(s, "status"));
        if w.get("state").and_then(|s| str_at(s, "status")) == Some("closed")
            && w.get("swept").is_none()
            && (had_status != Some("closed") || w.get("closeUnread").is_some())
        {
            w = self.who_closed(w).await;
        }
        if had_status != Some("closed")
            && w.get("state").and_then(|s| str_at(s, "status")) == Some("closed")
            && let Some(work) = str_at(&w, "work").filter(|s| !s.is_empty())
        {
            self.deps
                .work_note(work, &format!("PR #{} closed", number_string(number)));
        }

        if w.get("waiting").is_some() && !truthy(w.get("fixing")) {
            w = without_key(&w, "waiting");
        }

        let is_open = w.get("state").and_then(|s| str_at(s, "status")) == Some("open");
        let writer = is_open && !truthy(w.get("fixing")) && self.deps.branch_busy(&field(&w, "id"));
        if is_open && !writer {
            if truthy_at(&w, "autoFix")
                && !truthy(w.get("fixing"))
                && w.get("gaveUp").is_none()
                && w.get("state")
                    .is_some_and(|st| truthy_at(&ready_to_rebase(st, &w), "ok"))
            {
                w = self.rebase(w).await;
            }
            if truthy_at(&w, "autoFix") && !truthy(w.get("fixing")) {
                w = self.auto_fix(w).await;
            }
            if truthy_at(&w, "autoMerge")
                && !truthy(w.get("fixing"))
                && w.get("state")
                    .is_some_and(|st| truthy_at(&ready_to_merge(st, &w), "ok"))
            {
                let st = w["state"].clone();
                w = self.screen(w, &st).await;
                if w.get("state")
                    .is_some_and(|st| truthy_at(&ready_to_merge(st, &w), "ok"))
                {
                    let st = w["state"].clone();
                    w = self.holdout().gate(&w, &st).await;
                }
                if w.get("state")
                    .is_some_and(|st| truthy_at(&ready_to_merge(st, &w), "ok"))
                {
                    let st = w["state"].clone();
                    w = self.merge(w, &st).await;
                }
                if w.get("state").and_then(|s| str_at(s, "status")) == Some("merged") {
                    return None;
                }
            }
        }

        let now = self.now();
        w = with_key(&w, "updatedAt", num(now));
        let pushed_changed = field(&w, "pushed") != field(&had, "pushed");
        self.save(w.clone());
        {
            let mut inner = lock(&self.inner);
            if pushed_changed {
                inner.fresh.insert(id.to_string(), now + FRESH_FOR);
            }
            let mut next = pace(&w);
            if let Some(n) = next
                && w.get("swept").is_none()
                && w.get("closeUnread").is_none()
                && (writer || inner.fresh.get(id).copied().unwrap_or(0.0) > now)
            {
                next = Some(n.min(POLL_BUSY));
            }
            match next {
                None => {
                    inner.due.remove(id);
                }
                Some(delay) => {
                    inner.due.insert(id.to_string(), now + delay);
                }
            }
        }
        self.prune();
        self.publish();
        None
    }

    async fn finish_fix(&self, w: Value) -> Value {
        let Some(fixing) = w.get("fixing").cloned() else {
            return w;
        };
        let fixing_run = field(&fixing, "run");
        let fixing_key = field(&fixing, "key");
        let mut done = without_key(&without_key(&w, "fixing"), "error");
        let failed = |base: &Value, error: &str| -> Value {
            let mut out = with_key(base, "error", Value::String(error.to_string()));
            if let Some(rest) = fixing_key.strip_prefix("comment:")
                && let Ok(cid) = rest.parse::<f64>()
                && cid.is_finite()
            {
                let seen = num_at(base, "seenComment").unwrap_or(0.0);
                out = with_key(&out, "seenComment", num(seen.min(cid - 1.0)));
            }
            out
        };

        if let Some(limited) = self.deps.limited_run(&fixing_run) {
            let clean = without_key(&without_key(&failed(&done, ""), "limited"), "error");
            let text = field(&limited, "text");
            if str_at(&done, "limited") == Some(fixing_key.as_str()) {
                let next = with_key(&clean, "error", Value::String(text.clone()));
                return with_key(
                    &next,
                    "gaveUp",
                    Value::String(format!(
                        "fixes stopped at the plan's usage limit twice in a row: {text}"
                    )),
                );
            }
            let mut attempts = done
                .get("attempts")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let prev = attempts
                .get(&fixing_key)
                .and_then(Value::as_f64)
                .unwrap_or(1.0);
            attempts.insert(fixing_key.clone(), num((prev - 1.0).max(0.0)));
            let l = Limited::from_value(&limited);
            let mut out = with_key(&clean, "attempts", Value::Object(attempts));
            out = with_key(&out, "limited", Value::String(fixing_key));
            return with_key(
                &out,
                "waiting",
                Value::String(limited_words(l.as_ref(), self.now())),
            );
        }

        done = without_key(&done, "limited");
        if !self.deps.run_ok(&fixing_run) {
            let next = with_key(
                &done,
                "error",
                json!("the fix run did not finish; nothing was pushed"),
            );
            return with_key(
                &next,
                "gaveUp",
                json!(
                    "a fix run did not finish, so nothing was pushed; turn auto-fix on again to go on"
                ),
            );
        }
        let dir = field(&w, "dir");
        if !dirty_files(&dir).await.is_ok_and(|f| f.is_empty()) {
            return failed(
                &done,
                "the fix left changes not committed; nothing was pushed",
            );
        }
        let head = rev_of(&dir, "HEAD").await;
        let pushed_sha = field(&w, "pushed");
        let Some(head) = head.filter(|h| *h != pushed_sha) else {
            return failed(&done, "the fix ended with nothing new to push");
        };
        let rebased = fixing_key.starts_with("rebase:");
        let remote = field(&w, "remote");
        let branch = field(&w, "branch");
        let pushed = if rebased {
            push_branch_lease(&dir, &remote, &branch, &pushed_sha).await
        } else {
            push_branch(&dir, &remote, &branch).await
        };
        if let Push::Rejected(why) = pushed {
            if rebased {
                let next = with_key(&done, "error", json!(MOVED));
                return with_key(&next, "gaveUp", json!(MOVED));
            }
            return failed(&done, &format!("the push was refused: {why}"));
        }
        let went = without_key(&done, "gaveUp");
        with_key(&went, "pushed", Value::String(head))
    }

    async fn rebase(&self, w: Value) -> Value {
        let remote = field(&w, "remote");
        let target = field(&w, "target");
        let dir = field(&w, "dir");
        let onto = format!("{remote}/{target}");
        let fetched = git_with(
            &dir,
            &["fetch", &remote, &target],
            GitTimeout {
                total: 60_000,
                idle: None,
            },
            &[],
        )
        .await;
        if fetched.code != 0 {
            return with_key(
                &w,
                "error",
                Value::String(format!(
                    "fetching {target}: {}",
                    last_line(&fetched, "git fetch")
                )),
            );
        }
        let Some(base) = rev_of(&dir, &onto).await else {
            return with_key(
                &w,
                "error",
                Value::String(format!("fetching {target}: {onto} is not a commit")),
            );
        };
        let key = rebase_key(&base);
        if exhausted(&w, &key) {
            return with_key(
                &w,
                "gaveUp",
                Value::String(format!(
                    "could not rebase onto {target} after {} tries",
                    number_string(MAX_ATTEMPTS)
                )),
            );
        }
        let rest = without_key(&w, "error");
        let pushed_sha = field(&w, "pushed");
        self.save(with_key(&rest, "rebasing", json!({ "from": pushed_sha })));
        self.publish();
        match rebase_onto(&dir, &onto, None).await {
            Rebase::Conflict(files) => {
                let prompt = fix_prompt_for_conflict(&w, &files);
                return self.start_fix(rest, &key, &prompt).await;
            }
            Rebase::Error(err) => {
                let next = with_key(&rest, "error", Value::String(err.clone()));
                return with_key(
                    &next,
                    "gaveUp",
                    Value::String(format!("could not rebase onto {target}: {err}")),
                );
            }
            Rebase::Ok => {}
        }
        let Some(head) = rev_of(&dir, "HEAD").await else {
            return with_key(&rest, "error", json!("the rebased worktree has no HEAD"));
        };
        let branch = field(&w, "branch");
        if let Push::Rejected(_) = push_branch_lease(&dir, &remote, &branch, &pushed_sha).await {
            let next = with_key(&rest, "error", json!(MOVED));
            return with_key(&next, "gaveUp", json!(MOVED));
        }
        let went = without_key(&rest, "gaveUp");
        with_key(&went, "pushed", Value::String(head))
    }

    async fn start_fix(&self, w: Value, key: &str, prompt: &str) -> Value {
        let wid = field(&w, "id");
        let Some(rec) = self.deps.record(&wid) else {
            return with_key(&w, "error", json!("its branch run's record is gone"));
        };
        let priority = if lock(&self.inner).released.remove(&wid) {
            "interactive"
        } else {
            "normal"
        };
        let hold = if priority == "interactive" {
            None
        } else {
            self.deps.hold(priority)
        };
        if let Some(hold) = hold {
            let mut out = with_key(&w, "waiting", Value::String(hold));
            if let Some(rest) = key.strip_prefix("comment:")
                && let Ok(cid) = rest.parse::<f64>()
                && cid.is_finite()
            {
                let seen = num_at(&w, "seenComment").unwrap_or(0.0);
                out = with_key(&out, "seenComment", num(seen.min(cid - 1.0)));
            }
            return out;
        }
        let w = without_key(&w, "waiting");
        let mut attempts = w
            .get("attempts")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let attempt = attempts.get(key).and_then(Value::as_f64).unwrap_or(0.0) + 1.0;
        attempts.insert(key.to_string(), num(attempt));
        let what = if let Some(name) = key.strip_prefix("check:") {
            format!("{name} failed")
        } else if key.starts_with("rebase:") {
            format!("rebase onto {}", field(&w, "target"))
        } else {
            "a review comment".to_string()
        };
        let number = number_string(num_at(&w, "number").unwrap_or(0.0));
        let label = format!(
            "fix PR #{number}: {what} ({}/{})",
            number_string(attempt),
            number_string(MAX_ATTEMPTS)
        );
        match self
            .deps
            .start_fix(&rec, prompt, &label, Some(priority))
            .await
        {
            Ok(run) => {
                let run_id = field(&run, "id");
                let line_what = if let Some(name) = key.strip_prefix("check:") {
                    format!("check {name}")
                } else {
                    what
                };
                if let Some(work) = str_at(&w, "work").filter(|s| !s.is_empty()) {
                    self.deps.work_note(
                        work,
                        &format!(
                            "fix {} of {} for {line_what}",
                            number_string(attempt),
                            number_string(MAX_ATTEMPTS)
                        ),
                    );
                }
                let mut out = with_key(&w, "attempts", Value::Object(attempts));
                out = with_key(&out, "runId", Value::String(run_id.clone()));
                with_key(&out, "fixing", json!({ "run": run_id, "key": key }))
            }
            Err(err) => {
                let out = with_key(&w, "attempts", Value::Object(attempts));
                with_key(
                    &out,
                    "error",
                    Value::String(format!("could not start a fix: {err}")),
                )
            }
        }
    }

    /* ---------- capacity (FR-036) ---------- */

    pub fn held_starts(&self) -> Vec<Value> {
        lock(&self.inner)
            .watches
            .values()
            .filter_map(|w| {
                let why = str_at(w, "waiting")?;
                let number = number_string(num_at(w, "number").unwrap_or(0.0));
                Some(json!({
                    "id": format!("pr:{}", field(w, "id")),
                    "what": format!("fix PR #{number}"),
                    "repoId": field(w, "repoId"),
                    "priority": "normal",
                    "why": why,
                    "since": num(num_at(w, "updatedAt").unwrap_or(0.0)),
                }))
            })
            .collect()
    }

    pub fn wake(&self) {
        let now = self.now();
        let any = {
            let mut inner = lock(&self.inner);
            let ids: Vec<String> = inner
                .watches
                .values()
                .filter(|w| w.get("waiting").is_some())
                .map(|w| field(w, "id"))
                .filter(|id| inner.due.contains_key(id))
                .collect();
            let any = !ids.is_empty();
            for id in ids {
                inner.due.insert(id, now);
            }
            any
        };
        if any {
            self.spawn_tick();
        }
    }

    pub async fn release(&self, id: &str) -> Result<(), String> {
        let now = self.now();
        {
            let mut inner = lock(&self.inner);
            let waiting = inner
                .watches
                .get(id)
                .is_some_and(|w| w.get("waiting").is_some());
            if !waiting {
                return Err(format!("PR watch {id} is not waiting for capacity"));
            }
            inner.released.insert(id.to_string());
            inner.due.insert(id.to_string(), now);
        }
        self.tick().await;
        Ok(())
    }

    /* ---------- auto-fix ---------- */

    async fn auto_fix(&self, w: Value) -> Value {
        let Some(s) = w.get("state") else {
            return w;
        };
        if field(s, "head") != field(&w, "pushed") || truthy_at(&w, "gaveUp") {
            return w;
        }
        let failed: Vec<Value> = list_at(s, "checks")
            .iter()
            .filter(|c| str_at(c, "state") == Some("fail"))
            .cloned()
            .collect();
        if let Some(next) = failed
            .iter()
            .find(|c| !exhausted(&w, &check_key(&field(c, "name"))))
        {
            let log =
                if let Some(actions_run) = str_at(next, "actionsRun").filter(|s| !s.is_empty()) {
                    let r = self
                        .deps
                        .gh(
                            &[
                                "run".into(),
                                "view".into(),
                                actions_run.into(),
                                "-R".into(),
                                field(&w, "slug"),
                                "--log-failed".into(),
                            ],
                            None,
                        )
                        .await;
                    if r.code == 0 { r.stdout } else { String::new() }
                } else {
                    String::new()
                };
            let key = check_key(&field(next, "name"));
            let prompt = fix_prompt_for_check(&w, next, &log);
            return self.start_fix(w, &key, &prompt).await;
        }
        if !failed.is_empty() {
            let names: Vec<String> = failed.iter().map(|c| field(c, "name")).collect();
            let pron = if failed.len() == 1 { "its" } else { "their" };
            return with_key(
                &w,
                "gaveUp",
                Value::String(format!(
                    "{} still failing after {pron} fixes",
                    names.join(", ")
                )),
            );
        }
        let seen = num_at(&w, "seenComment").unwrap_or(0.0);
        let mut comments = match self.comments(&w).await {
            Ok(list) => list
                .into_iter()
                .filter(|c| num_at(c, "id").is_some_and(|cid| cid > seen))
                .collect::<Vec<_>>(),
            Err(err) => {
                return with_key(
                    &w,
                    "error",
                    Value::String(format!("reading comments: {err}")),
                );
            }
        };
        comments.sort_by(|a, b| {
            sort_order(num_at(a, "id").unwrap_or(0.0) - num_at(b, "id").unwrap_or(0.0))
        });
        let slug = field(&w, "slug");
        let mut cur = w;
        for c in comments {
            let author = field(&c, "author");
            let perm = match self.permission(&slug, &author).await {
                Ok(p) => p,
                Err(err) => return with_key(&cur, "error", Value::String(err)),
            };
            let cid = num_at(&c, "id").unwrap_or(0.0);
            if !trusted(perm.as_deref()) {
                let mut untrusted: Vec<Value> = list_at(&cur, "untrusted")
                    .iter()
                    .filter(|x| num_at(x, "id") != Some(cid))
                    .cloned()
                    .collect();
                untrusted.push(c);
                if untrusted.len() > 20 {
                    let drop_n = untrusted.len() - 20;
                    untrusted.drain(0..drop_n);
                }
                cur = with_key(&cur, "seenComment", num(cid));
                cur = with_key(&cur, "untrusted", Value::Array(untrusted));
                continue;
            }
            let key = comment_key(cid);
            cur = with_key(&cur, "seenComment", num(cid));
            if exhausted(&cur, &key) {
                return with_key(
                    &cur,
                    "gaveUp",
                    Value::String(format!(
                        "a review comment by {author} is still not addressed after {} fixes",
                        number_string(MAX_ATTEMPTS)
                    )),
                );
            }
            let prompt = fix_prompt_for_comment(&cur, &c);
            return self.start_fix(cur, &key, &prompt).await;
        }
        cur
    }

    async fn comments(&self, w: &Value) -> Result<Vec<Value>, String> {
        let number = number_string(num_at(w, "number").unwrap_or(0.0));
        let r = self
            .deps
            .gh(
                &[
                    "api".into(),
                    format!(
                        "repos/{}/pulls/{number}/comments?per_page=100",
                        field(w, "slug")
                    ),
                ],
                None,
            )
            .await;
        if r.code != 0 {
            return Err(last_line(&r, "gh api"));
        }
        let parsed: Value = serde_json::from_str(&r.stdout).map_err(|e| e.to_string())?;
        Ok(parse_comments(&parsed))
    }

    async fn permission(&self, slug: &str, login: &str) -> Result<Option<String>, String> {
        let key = format!("{slug} {login}");
        if let Some(cached) = lock(&self.inner).perms.get(&key).cloned() {
            return Ok(cached);
        }
        let encoded = crate::triggers::url_encode(login);
        let r = self
            .deps
            .gh(
                &[
                    "api".into(),
                    format!("repos/{slug}/collaborators/{encoded}/permission"),
                ],
                None,
            )
            .await;
        let mut perm = None;
        if r.code == 0 {
            if let Ok(v) = serde_json::from_str::<Value>(&r.stdout)
                && let Some(p) = str_at(&v, "permission")
            {
                perm = Some(p.to_string());
            }
        } else {
            let lower = r.stderr.to_ascii_lowercase();
            if !lower.contains("http 404") && !lower.contains("not found") {
                return Err(format!(
                    "checking {login}'s access: {}",
                    last_line(&r, "gh api")
                ));
            }
        }
        lock(&self.inner).perms.insert(key, perm.clone());
        Ok(perm)
    }

    /* ---------- auto-merge ---------- */

    async fn screen(&self, w: Value, s: &Value) -> Value {
        let head = field(s, "head");
        let hold = |why: &str| with_key(&w, "approve", json!({ "head": head, "why": why }));
        let Some(rec) = self.deps.record(&field(&w, "id")) else {
            return hold("its branch run's record is gone, so its files cannot be sorted");
        };
        match self.deps.sort(&rec, self.now()).await {
            Err(err) => hold(&format!("its files could not be sorted: {err}")),
            Ok(review) => {
                if field(&review, "head") != head {
                    return hold("its worktree is not at the PR's head");
                }
                if str_at(&review, "verdict") != Some("approve") {
                    return w;
                }
                let files: Vec<String> = list_at(&review, "files")
                    .iter()
                    .filter(|f| truthy_at(f, "sensitive"))
                    .map(|f| field(f, "path"))
                    .collect();
                if !files.is_empty() {
                    hold(&files.join(", "))
                } else {
                    hold(str_at(&review, "why").unwrap_or("its review rules"))
                }
            }
        }
    }

    async fn pass_ended(&self, id: String, change: PassChange) {
        let _turn = self.lock_serial().await;
        let Some(had) = lock(&self.inner).watches.get(&id).cloned() else {
            return;
        };
        let next = with_key(&change(&had), "updatedAt", num(self.now()));
        self.save(next.clone());
        if pace(&next).is_some() {
            lock(&self.inner).due.insert(id, self.now());
        }
        self.publish();
    }

    async fn merge(&self, w: Value, s: &Value) -> Value {
        let slug = field(&w, "slug");
        let settings = self
            .deps
            .gh(
                &[
                    "repo".into(),
                    "view".into(),
                    slug.clone(),
                    "--json".into(),
                    "squashMergeAllowed,mergeCommitAllowed,rebaseMergeAllowed".into(),
                ],
                None,
            )
            .await;
        let parsed = if settings.code == 0 {
            serde_json::from_str::<Value>(&settings.stdout).unwrap_or(Value::Null)
        } else {
            Value::Null
        };
        let method = merge_method(&parsed);
        let number = number_string(num_at(&w, "number").unwrap_or(0.0));
        let head = field(s, "head");
        let r = self
            .deps
            .gh(
                &[
                    "pr".into(),
                    "merge".into(),
                    number.clone(),
                    "-R".into(),
                    slug.clone(),
                    "--match-head-commit".into(),
                    head.clone(),
                    format!("--{method}"),
                ],
                None,
            )
            .await;
        if r.code != 0 {
            return with_key(
                &w,
                "error",
                Value::String(format!("merging: {}", last_line(&r, "gh pr merge"))),
            );
        }
        let after = self
            .deps
            .gh(
                &[
                    "pr".into(),
                    "view".into(),
                    number,
                    "-R".into(),
                    slug,
                    "--json".into(),
                    PR_FIELDS.into(),
                ],
                None,
            )
            .await;
        let read = if after.code == 0 {
            serde_json::from_str::<Value>(&after.stdout)
                .ok()
                .and_then(|v| parse_pr_view(&v).ok())
        } else {
            None
        };
        if read.as_ref().and_then(|st| str_at(st, "status")) != Some("merged") {
            let mut next = w;
            if let Some(read) = read {
                next = with_key(&next, "state", read);
            }
            return with_key(&next, "queued", Value::String(head));
        }
        let merged = with_key(&w, "state", read.unwrap());
        self.merged(merged.clone()).await;
        merged
    }

    async fn merged(&self, w: Value) {
        let number = number_string(num_at(&w, "number").unwrap_or(0.0));
        if let Some(work) = str_at(&w, "work").filter(|s| !s.is_empty()) {
            self.deps
                .work_close(work, "landed", &format!("PR #{number} merged"));
        }
        let repo_path = field(&w, "repoPath");
        let remote = field(&w, "remote");
        let branch = field(&w, "branch");
        let dir = field(&w, "dir");
        let pushed = field(&w, "pushed");
        let _ = git(&repo_path, &["push", &remote, "--delete", &branch]).await;
        let ahead = git(
            &repo_path,
            &[
                "rev-list",
                "--count",
                &format!("{pushed}..refs/heads/{branch}"),
            ],
        )
        .await;
        let dirty = dirty_files(&dir).await.unwrap_or_default();
        let ahead_count = ahead.stdout.trim().parse::<i64>().unwrap_or(0);
        let keep = (ahead.code == 0 && ahead_count > 0) || !dirty.is_empty();
        if !keep {
            let lines = match self.deps.stop_tree(&dir).await {
                Ok(lines) => lines,
                Err(err) => vec![format!("could not stop what runs in the worktree: {err}")],
            };
            if let Some(work) = str_at(&w, "work").filter(|s| !s.is_empty()) {
                for line in lines {
                    self.deps.work_note(work, &line);
                }
            }
            let _ = remove_run_tree(&repo_path, &dir, Some(&branch), None).await;
        }
        let _ = git_with(
            &repo_path,
            &["fetch", "--quiet", &remote],
            GitTimeout {
                total: 120_000,
                idle: None,
            },
            &[],
        )
        .await;
        let wid = field(&w, "id");
        self.deps.forget(&wid).await;
        let mut rest = without_key(&w, "fixing");
        if keep {
            rest = with_key(
                &rest,
                "error",
                Value::String(format!(
                    "merged; {branch} has work the PR never got, so it and {dir} were kept"
                )),
            );
        }
        rest = with_key(&rest, "updatedAt", num(self.now()));
        self.save(rest);
        lock(&self.inner).due.remove(&wid);
        self.prune();
        self.publish();
    }
}

#[derive(Default)]
struct LoadedWatches {
    watches: Vec<(String, Value)>,
    unheld: bool,
}

fn read_watches_from_dir(dir: &str) -> LoadedWatches {
    let mut out = LoadedWatches::default();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    let mut seen = HashSet::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.ends_with(".json") {
            continue;
        }
        let path = join(dir, &name);
        let text = match jsjson::read_text(&path) {
            Ok(t) => t,
            Err(err) => {
                eprintln!("prs: {name} unreadable, left alone: {err}");
                continue;
            }
        };
        let parsed = match jsjson::parse(&text) {
            Ok(Some(v)) => v,
            Ok(None) => {
                eprintln!("prs: {name} unreadable, left alone: invalid JSON");
                continue;
            }
            Err(Unheld) => {
                out.unheld = true;
                continue;
            }
        };
        let Some(Value::Object(mut w)) = Some(parsed) else {
            continue;
        };
        let Some(id) = w.get("id").and_then(Value::as_str).map(String::from) else {
            continue;
        };
        if !w.get("number").is_some_and(Value::is_number) || !seen.insert(id.clone()) {
            continue;
        }
        w.shift_remove("rebasing");
        w.shift_remove("checking");
        out.watches.push((id, jsjson::to_js(&Value::Object(w))));
    }
    out
}
