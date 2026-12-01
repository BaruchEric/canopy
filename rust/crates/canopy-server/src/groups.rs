//! Durable best-of-N groups (`src/server/groups.ts`).
//! The flows-lock owner alone scores and writes. Member gates share one serial
//! loop per repo; comparison uses the checkout's ordinary run slot. HTTP
//! authorization belongs to the server's CallerGate.

use crate::app::AppState;
use crate::branches::Me;
use crate::group_records::{load, public_group};
use crate::routes::not_ported;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::{Json, Router};
use canopy_core::actions::action_spec;
use canopy_core::exec::{GitTimeout, git_with};
use canopy_core::fserr::{bun_message, bun_rename_message};
use canopy_core::group::{
    GROUP_MAX, LOSER_KEEP, agree, compare_prompt_with_options, parse_compare, pick_winner,
    settle_group,
};
use canopy_core::js::{
    field, list_at, num, num_at, random_uuid, sort_order, str_at, stringify, truthy_at,
};
use canopy_core::jsjson::{self, Unheld};
use canopy_core::landing::{in_queue, sent_back};
use canopy_core::pathx::join;
use canopy_core::route::{Routing, resolve_agent};
use canopy_core::runner::{StartArgs, StartExtras};
use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io::ErrorKind;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};

pub type Fut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type CurrentFn = Arc<dyn Fn() -> bool + Send + Sync>;
type SharedDone = Shared<BoxFuture<'static, ()>>;

const SLOTS: [&str; 2] = ["review", "secondReview"];
const SWEEP_EVERY: Duration = Duration::from_secs(30);

fn start_key(group: &str, slot: &str) -> String {
    format!("{group}:{slot}")
}

fn ranking_of(review: Option<&Value>) -> Option<Vec<String>> {
    let arr = review?.get("ranking")?.as_array()?;
    if arr.is_empty() {
        return None;
    }
    let out: Vec<String> = arr
        .iter()
        .filter_map(Value::as_str)
        .map(String::from)
        .collect();
    if out.len() == arr.len() {
        Some(out)
    } else {
        None
    }
}

fn is_run_active(run: &Value) -> bool {
    matches!(str_at(run, "status"), Some("working" | "waiting"))
}

fn pick_one(group: &Value, ranking: &[String], minimum: f64) -> Value {
    match pick_winner(group, ranking, minimum) {
        Some(winner) => json!({ "winner": winner }),
        None => json!({ "reason": "no member passed the gates" }),
    }
}

/// Parses `git diff --shortstat` output as the TypeScript regexes do.
fn parse_shortstat(stdout: &str) -> (u64, u64, u64) {
    let mut files = 0u64;
    let mut added = 0u64;
    let mut removed = 0u64;
    for part in stdout.split(',') {
        let words: Vec<&str> = part.split_whitespace().collect();
        if words.len() < 2 {
            continue;
        }
        let Ok(n) = words[0].parse::<u64>() else {
            continue;
        };
        if matches!(words[1], "file" | "files") && words.get(2) == Some(&"changed") {
            files = n;
        } else if words[1].starts_with("insertion") {
            added = n;
        } else if words[1].starts_with("deletion") {
            removed = n;
        }
    }
    (files, added, removed)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupError {
    pub message: String,
    pub status: u16,
}

impl GroupError {
    pub fn new(message: impl Into<String>, status: u16) -> Self {
        Self {
            message: message.into(),
            status,
        }
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(message, 409)
    }
}

impl std::fmt::Display for GroupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

#[derive(Debug, Clone)]
pub struct CreateGroup {
    pub repo_id: String,
    pub repo_path: String,
    pub action: String,
    pub note: String,
    pub auto_land: bool,
    pub expected_members: usize,
    pub started_at: f64,
    pub pr: bool,
    pub reviewers: Option<u8>,
}

#[derive(Debug, Clone)]
pub struct GroupMember {
    pub run: String,
    pub origin: String,
    pub profile: Option<String>,
}

pub trait GroupDeps: Send + Sync {
    /// Broadcasts `{ type: "landing", landing: { ...facts, groups } }`
    /// (called with the `landing` payload already carrying `groups`).
    fn publish(&self, landing: Value);
    fn run(&self, id: &str) -> Option<Value>;
    /// The run keeping a reviewer out of the repo's checkout (one with no room
    /// for another, FR-073), else None.
    fn active_for<'a>(&'a self, repo_id: &'a str) -> Fut<'a, Option<Value>>;
    fn dry_gates<'a>(&'a self, origin: &'a str) -> Fut<'a, Result<Value, String>>;
    /// `current` must be rechecked after async preflight, immediately before start.
    fn start_reviewer<'a>(
        &'a self,
        group: Value,
        prompt: String,
        current: CurrentFn,
    ) -> Fut<'a, Result<Option<Value>, String>>;
    /// Cancel only the reviewer this hub started, including an obsolete success.
    fn stop_reviewer<'a>(&'a self, id: &'a str) -> Fut<'a, ()>;
    fn drop_member<'a>(&'a self, origin: &'a str, why: &'a str) -> Fut<'a, Result<(), String>>;
    fn open_pr<'a>(&'a self, origin: &'a str) -> Fut<'a, Result<(), String>>;
    /// Existing LandingHub.land, only for an auto-sorted non-PR winner.
    fn land<'a>(&'a self, origin: &'a str) -> Fut<'a, Result<(), String>>;
    fn landing_info(&self) -> Value;
    fn now(&self) -> f64 {
        canopy_core::types::now_ms() as f64
    }
}

enum WriteOp {
    Save {
        id: String,
        next: Option<Value>,
        epoch: u64,
        done: oneshot::Sender<Result<(), String>>,
    },
    Fence(oneshot::Sender<()>),
}

#[derive(Default)]
struct HubState {
    /// Insertion / load order preserved so `sort_by` keeps directory order on ties.
    groups: Vec<(String, Value)>,
    revisions: HashMap<String, u64>,
    dispatching: HashMap<String, SharedDone>,
    known_prs: HashSet<String>,
    merged: HashSet<String>,
    keeping: bool,
    unsure: bool,
    ownership: u64,
    adopting: Option<SharedDone>,
    loops: HashMap<String, SharedDone>,
    again: HashSet<String>,
    seen_runs: HashMap<String, Value>,
    member_runs: HashMap<String, Value>,
    starting_review: HashMap<String, Value>,
    landing: Option<Value>,
    timer_stop: Option<watch::Sender<bool>>,
}

impl HubState {
    fn owns(&self, epoch: u64) -> bool {
        self.keeping && epoch == self.ownership
    }

    fn group(&self, id: &str) -> Option<&Value> {
        self.groups.iter().find(|(k, _)| k == id).map(|(_, v)| v)
    }

    fn set_group(&mut self, id: String, value: Value) {
        if let Some((_, slot)) = self.groups.iter_mut().find(|(k, _)| k == &id) {
            *slot = value;
        } else {
            self.groups.push((id, value));
        }
    }

    fn remove_group(&mut self, id: &str) -> Option<Value> {
        let pos = self.groups.iter().position(|(k, _)| k == id)?;
        Some(self.groups.remove(pos).1)
    }

    fn revise(&mut self, id: &str) {
        let entry = self.revisions.entry(id.to_string()).or_insert(0);
        *entry += 1;
    }

    fn forget_starting(&mut self, group_id: &str) {
        for slot in SLOTS {
            self.starting_review.remove(&start_key(group_id, slot));
        }
    }

    fn info(&self) -> Vec<Value> {
        let mut list: Vec<&Value> = self.groups.iter().map(|(_, v)| v).collect();
        list.sort_by(|a, b| {
            let sa = num_at(a, "startedAt").unwrap_or(0.0);
            let sb = num_at(b, "startedAt").unwrap_or(0.0);
            sort_order(sb - sa)
        });
        list.into_iter().map(public_group).collect()
    }
}

pub struct GroupHub {
    deps: Arc<dyn GroupDeps>,
    dir: String,
    st: Arc<Mutex<HubState>>,
    writes: mpsc::UnboundedSender<WriteOp>,
}

fn lock(m: &Mutex<HubState>) -> MutexGuard<'_, HubState> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn write_group_file(
    dir: &str,
    id: &str,
    next: Option<&Value>,
    epoch: u64,
    st: &Weak<Mutex<HubState>>,
) -> Result<(), String> {
    let owns = || st.upgrade().is_some_and(|m| lock(&m).owns(epoch));
    if !owns() {
        return Ok(());
    }
    let path = join(dir, &format!("{id}.json"));
    let Some(next) = next else {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(bun_message(&e, "unlink", &path)),
            _ => Ok(()),
        };
    };
    std::fs::create_dir_all(dir).map_err(|e| bun_message(&e, "mkdir", dir))?;
    let tmp = format!("{path}.tmp-{}", random_uuid());
    let text = jsjson::stringify_pretty(&jsjson::to_js(next));
    let res = std::fs::write(&tmp, text)
        .map_err(|e| bun_message(&e, "open", &tmp))
        .and_then(|()| {
            if owns() {
                std::fs::rename(&tmp, &path).map_err(|e| bun_rename_message(&e, &tmp, &path))
            } else {
                Ok(())
            }
        });
    let _ = std::fs::remove_file(&tmp);
    res
}

async fn write_worker(
    dir: String,
    st: Weak<Mutex<HubState>>,
    mut rx: mpsc::UnboundedReceiver<WriteOp>,
) {
    while let Some(op) = rx.recv().await {
        match op {
            WriteOp::Save {
                id,
                next,
                epoch,
                done,
            } => {
                let dir = dir.clone();
                let st = st.clone();
                let res = tokio::task::spawn_blocking(move || {
                    write_group_file(&dir, &id, next.as_ref(), epoch, &st)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
                let _ = done.send(res);
            }
            WriteOp::Fence(done) => {
                let _ = done.send(());
            }
        }
    }
}

impl GroupHub {
    pub fn new(deps: Arc<dyn GroupDeps>, dir: String) -> Arc<Self> {
        let st = Arc::new(Mutex::new(HubState::default()));
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(write_worker(dir.clone(), Arc::downgrade(&st), rx));
        Arc::new(Self {
            deps,
            dir,
            st,
            writes: tx,
        })
    }

    fn lock(&self) -> MutexGuard<'_, HubState> {
        lock(&self.st)
    }

    fn now(&self) -> f64 {
        self.deps.now()
    }

    fn owns(&self, epoch: u64) -> bool {
        self.lock().owns(epoch)
    }

    pub fn unsure(&self) -> bool {
        self.lock().unsure
    }

    pub fn mark_unsure(&self) {
        self.lock().unsure = true;
    }

    fn owned(&self) -> Result<u64, GroupError> {
        let st = self.lock();
        if !st.keeping {
            return Err(GroupError::new("group owner is not active", 503));
        }
        Ok(st.ownership)
    }

    fn facts(&self) -> Value {
        let cached = self.lock().landing.clone();
        cached.unwrap_or_else(|| self.deps.landing_info())
    }

    fn run(&self, id: &str) -> Option<Value> {
        let seen = self.lock().seen_runs.get(id).cloned();
        seen.or_else(|| self.deps.run(id))
    }

    /// Return copies so caller edits cannot bypass persistence or fencing.
    pub fn info(&self) -> Vec<Value> {
        self.lock().info()
    }

    pub fn get_public(&self, id: &str) -> Option<Value> {
        self.lock().group(id).map(public_group)
    }

    /// Member's recorded profile for a branch fix (`branches.rs`).
    pub fn member_profile(&self, branch: &Value) -> Option<String> {
        let id = branch.get("group")?.as_str()?;
        let origin = branch.get("id")?.as_str()?;
        let st = self.lock();
        let group = st.group(id)?;
        let member = list_at(group, "members")
            .iter()
            .find(|m| str_at(m, "origin") == Some(origin))?;
        member
            .get("profile")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
    }

    /// A bulk request cannot stand in for choosing a member. Fail closed while
    /// group ownership is unavailable, including adoption and detach windows.
    pub fn can_bulk_land(&self, rec: &Value) -> bool {
        let Some(group_id) = str_at(rec, "group") else {
            return false;
        };
        let Some(rec_id) = str_at(rec, "id") else {
            return false;
        };
        let Some(repo_id) = str_at(rec, "repoId") else {
            return false;
        };
        let st = self.lock();
        if !st.keeping {
            return false;
        }
        let Some(group) = st.group(group_id) else {
            return false;
        };
        str_at(group, "state") == Some("picked")
            && !truthy_at(group, "pr")
            && str_at(group, "repoId") == Some(repo_id)
            && str_at(group, "winner") == Some(rec_id)
            && list_at(group, "members")
                .iter()
                .any(|m| str_at(m, "origin") == Some(rec_id))
    }

    fn publish(&self) {
        let mut landing = self.facts();
        let groups = self.info();
        if let Some(obj) = landing.as_object_mut() {
            obj.insert("groups".into(), Value::Array(groups));
        }
        self.deps.publish(landing);
    }

    fn enqueue_persist(
        &self,
        id: String,
        next: Option<Value>,
        epoch: u64,
    ) -> oneshot::Receiver<Result<(), String>> {
        let (tx, rx) = oneshot::channel();
        let _ = self.writes.send(WriteOp::Save {
            id,
            next,
            epoch,
            done: tx,
        });
        rx
    }

    async fn persist(
        &self,
        id: &str,
        next: Option<Value>,
        epoch: u64,
    ) -> Result<(), String> {
        let rx = self.enqueue_persist(id.to_string(), next, epoch);
        rx.await.unwrap_or(Ok(()))
    }

    async fn flush_writes(&self) {
        let (tx, rx) = oneshot::channel();
        if self.writes.send(WriteOp::Fence(tx)).is_ok() {
            let _ = rx.await;
        }
    }

    async fn set(&self, next: Value, epoch: u64) -> Result<(), String> {
        let id = field(&next, "id");
        let next_s = stringify(&jsjson::to_js(&next));
        let (previous, rx) = {
            let mut st = self.lock();
            if !st.owns(epoch) {
                return Ok(());
            }
            if let Some(cur) = st.group(&id)
                && stringify(&jsjson::to_js(cur)) == next_s
            {
                return Ok(());
            }
            let prev = st.group(&id).cloned();
            st.set_group(id.clone(), next.clone());
            let rx = self.enqueue_persist(id.clone(), Some(next.clone()), epoch);
            (prev, rx)
        };
        let written = rx.await.unwrap_or(Ok(()));
        if let Err(err) = written {
            let mut st = self.lock();
            if st.group(&id) == Some(&next) {
                if let Some(prev) = previous {
                    st.set_group(id, prev);
                } else {
                    st.remove_group(&id);
                }
            }
            return Err(err);
        }
        let should_publish = {
            let st = self.lock();
            st.owns(epoch) && st.group(&id) == Some(&next)
        };
        if should_publish {
            self.publish();
        }
        Ok(())
    }

    pub async fn create(&self, input: CreateGroup) -> Result<Value, GroupError> {
        let epoch = self.owned()?;
        if input.expected_members < 1 || input.expected_members > GROUP_MAX {
            return Err(GroupError::new("invalid member count", 400));
        }
        let id = format!("g-{}", &random_uuid().replace('-', "")[..8]);
        let mut m = Map::new();
        m.insert("repoId".into(), json!(input.repo_id));
        m.insert("repoPath".into(), json!(input.repo_path));
        m.insert("action".into(), json!(input.action));
        m.insert("note".into(), json!(input.note));
        m.insert("autoLand".into(), json!(input.auto_land));
        m.insert("expectedMembers".into(), json!(input.expected_members));
        m.insert("startedAt".into(), num(input.started_at));
        if input.pr {
            m.insert("pr".into(), json!(true));
        }
        if let Some(reviewers) = input.reviewers {
            m.insert("reviewers".into(), json!(reviewers));
        }
        m.insert("id".into(), json!(id));
        m.insert("members".into(), json!([]));
        m.insert("state".into(), json!("working"));
        let group = Value::Object(m);
        self.set(group.clone(), epoch)
            .await
            .map_err(|e| GroupError::new(e, 500))?;
        if !self.owns(epoch) {
            return Err(GroupError::new("group owner changed", 503));
        }
        Ok(public_group(&group))
    }

    pub async fn add_member(
        self: &Arc<Self>,
        id: &str,
        next: GroupMember,
    ) -> Result<(), GroupError> {
        let epoch = self.owned()?;
        let (updated, repo_id) = {
            let st = self.lock();
            let Some(group) = st.group(id) else {
                return Err(GroupError::new("no group by that id", 404));
            };
            let members = list_at(group, "members");
            let expected = num_at(group, "expectedMembers").unwrap_or(0.0) as usize;
            if str_at(group, "state") != Some("working")
                || members.len() >= expected
                || members.iter().any(|m| {
                    str_at(m, "origin") == Some(next.origin.as_str())
                        || str_at(m, "run") == Some(next.run.as_str())
                })
            {
                return Err(GroupError::conflict("group cannot take that member"));
            }
            let mut m_obj = Map::new();
            m_obj.insert("run".into(), json!(next.run));
            m_obj.insert("origin".into(), json!(next.origin));
            m_obj.insert(
                "profile".into(),
                match next.profile {
                    Some(p) => Value::String(p),
                    None => Value::Null,
                },
            );
            let mut list = members.to_vec();
            list.push(Value::Object(m_obj));
            let mut g_obj = group.as_object().cloned().unwrap_or_default();
            g_obj.insert("members".into(), Value::Array(list));
            let repo_id = field(group, "repoId");
            (Value::Object(g_obj), repo_id)
        };
        self.set(updated, epoch)
            .await
            .map_err(|e| GroupError::new(e, 500))?;
        // Match JS `this.kick()`'s synchronous prefix: when the last member
        // arrives and no loop is already running for this repo, settle the
        // initial scores synchronously before returning to `startGroup`.
        let settle_now = {
            let st = self.lock();
            if st.owns(epoch) && !st.loops.contains_key(&repo_id) {
                st.group(id).and_then(|g| {
                    let expected = num_at(g, "expectedMembers").unwrap_or(0.0) as usize;
                    (str_at(g, "state") == Some("working")
                        && list_at(g, "members").len() == expected)
                        .then(|| g.clone())
                })
            } else {
                None
            }
        };
        if let Some(g) = settle_now {
            let mut scores = Map::new();
            for m in list_at(&g, "members") {
                scores.insert(field(m, "origin"), self.member_score(m));
            }
            let settled = settle_group(&g, &Value::Object(scores));
            let _ = self.set(settled, epoch).await;
        }
        self.kick(&repo_id);
        Ok(())
    }

    pub async fn remove(&self, id: &str) -> Result<(), GroupError> {
        let epoch = self.owned()?;
        {
            let mut st = self.lock();
            st.revise(id);
            st.remove_group(id);
        }
        self.persist(id, None, epoch)
            .await
            .map_err(|e| GroupError::new(e, 500))?;
        if self.owns(epoch) {
            self.publish();
        }
        Ok(())
    }

    pub async fn adopt(self: &Arc<Self>) {
        let (epoch, wait_existing) = {
            let mut st = self.lock();
            if st.keeping {
                return;
            }
            if let Some(adopting) = st.adopting.clone() {
                (0, Some(adopting))
            } else {
                st.ownership += 1;
                let epoch = st.ownership;
                let hub = self.clone();
                let fut: SharedDone = async move {
                    hub.adopt_inner(epoch).await;
                }
                .boxed()
                .shared();
                st.adopting = Some(fut.clone());
                (epoch, Some(fut))
            }
        };
        let _ = epoch;
        if let Some(fut) = wait_existing {
            fut.await;
        }
    }

    async fn adopt_inner(self: &Arc<Self>, epoch: u64) {
        self.flush_writes().await;
        // Old effects may finish, but can no longer commit. A new owner waits so
        // gates sharing ports never overlap across detach/adopt on this hub.
        loop {
            let (loops, dispatches): (Vec<SharedDone>, Vec<SharedDone>) = {
                let st = self.lock();
                (
                    st.loops.values().cloned().collect(),
                    st.dispatching.values().cloned().collect(),
                )
            };
            if loops.is_empty() && dispatches.is_empty() {
                break;
            }
            futures_util::future::join_all(loops).await;
            futures_util::future::join_all(dispatches).await;
        }
        let dir = self.dir.clone();
        let loaded = tokio::task::spawn_blocking(move || load(Path::new(&dir))).await;
        let restored = match loaded {
            Ok(Ok(records)) => records,
            Ok(Err(e)) if e.kind() == ErrorKind::InvalidData => {
                let mut st = self.lock();
                st.unsure = true;
                st.adopting = None;
                return;
            }
            Ok(Err(_)) | Err(_) => {
                let mut st = self.lock();
                st.adopting = None;
                return;
            }
        };
        let cut_offs: Vec<Value> = {
            let mut st = self.lock();
            if epoch != st.ownership {
                st.adopting = None;
                return;
            }
            st.groups = restored
                .into_iter()
                .map(|g| (field(&g, "id"), g))
                .collect();
            st.revisions.clear();
            st.landing = None;
            st.member_runs.clear();
            st.seen_runs.clear();
            st.starting_review.clear();
            st.unsure = false;
            st.keeping = true;
            st.groups
                .iter()
                .filter_map(|(_, g)| {
                    let state = str_at(g, "state");
                    let expected = num_at(g, "expectedMembers").unwrap_or(0.0) as usize;
                    if matches!(state, Some("working" | "scoring" | "reviewing"))
                        && list_at(g, "members").len() != expected
                    {
                        let mut m = g.as_object().cloned().unwrap_or_default();
                        m.insert("state".into(), json!("needs-you"));
                        m.insert("reason".into(), json!("group start was cut off"));
                        Some(Value::Object(m))
                    } else {
                        None
                    }
                })
                .collect()
        };
        for next in cut_offs {
            let _ = self.set(next, epoch).await;
        }
        let repo_ids: Vec<String> = {
            let mut st = self.lock();
            st.adopting = None;
            if !st.owns(epoch) {
                return;
            }
            let (stop_tx, mut stop_rx) = watch::channel(false);
            st.timer_stop = Some(stop_tx);
            let hub = self.clone();
            tokio::spawn(async move {
                let mut interval = tokio::time::interval(SWEEP_EVERY);
                interval.tick().await;
                loop {
                    tokio::select! {
                        _ = interval.tick() => {
                            hub.sweep().await;
                        }
                        _ = stop_rx.changed() => {
                            break;
                        }
                    }
                }
            });
            st.groups
                .iter()
                .map(|(_, g)| field(g, "repoId"))
                .collect()
        };
        self.publish();
        for repo_id in repo_ids {
            self.kick(&repo_id);
        }
    }

    pub fn detach(&self) {
        let mut st = self.lock();
        st.keeping = false;
        st.ownership += 1;
        if let Some(stop) = st.timer_stop.take() {
            let _ = stop.send(true);
        }
        st.adopting = None;
        st.again.clear();
    }

    pub async fn idle(&self) {
        loop {
            let pending: Vec<SharedDone> = {
                let st = self.lock();
                st.loops.values().cloned().collect()
            };
            if pending.is_empty() {
                break;
            }
            futures_util::future::join_all(pending).await;
        }
        self.flush_writes().await;
    }

    pub async fn sweep(self: &Arc<Self>) {
        let repos: Vec<String> = {
            let st = self.lock();
            st.groups.iter().map(|(_, g)| field(g, "repoId")).collect()
        };
        for repo in repos {
            self.kick(&repo);
        }
        self.idle().await;
    }

    /// Ownership changes outside the runner, such as workflow gates.
    pub fn recheck(self: &Arc<Self>, repo_id: &str) {
        self.kick(repo_id);
    }

    pub fn on_run(self: &Arc<Self>, run: &Value) {
        let run_id = field(run, "id");
        let repo_id = field(run, "repoId");
        let branch = run.get("branch").filter(|b| b.is_object());
        let branch_origin = branch.and_then(|b| str_at(b, "origin")).map(String::from);
        let branch_working = branch.and_then(|b| str_at(b, "state")) == Some("working");

        struct PendingSet {
            gid: String,
            next: Value,
            prev: Option<Value>,
            epoch: u64,
            rx: oneshot::Receiver<Result<(), String>>,
        }
        // Perform the in-memory reset and enqueue persistence SYNCHRONOUSLY before
        // returning, matching TS `this.set(...)`'s synchronous prefix before its
        // first await.
        let mut pending_sets: Vec<PendingSet> = Vec::new();
        {
            let mut st = self.lock();
            st.seen_runs.insert(run_id, run.clone());
            if let Some(origin) = &branch_origin {
                st.member_runs.insert(origin.clone(), run.clone());
            }
            if st.keeping && branch_working {
                let origin = branch_origin.as_deref().unwrap_or("");
                let epoch = st.ownership;
                let reset_ids: Vec<String> = st
                    .groups
                    .iter()
                    .filter_map(|(gid, group)| {
                        let state = str_at(group, "state");
                        let expected = num_at(group, "expectedMembers").unwrap_or(0.0) as usize;
                        let members = list_at(group, "members");
                        if matches!(state, Some("needs-you" | "scoring" | "reviewing"))
                            && members.len() == expected
                            && members.iter().any(|m| str_at(m, "origin") == Some(origin))
                        {
                            Some(gid.clone())
                        } else {
                            None
                        }
                    })
                    .collect();
                for gid in reset_ids {
                    st.revise(&gid);
                    st.forget_starting(&gid);
                    let prev = st.group(&gid).cloned();
                    let Some(group) = prev.as_ref() else {
                        continue;
                    };
                    let mut m = group.as_object().cloned().unwrap_or_default();
                    m.insert("state".into(), json!("working"));
                    for k in [
                        "scores",
                        "_dispatch",
                        "review",
                        "secondReview",
                        "reason",
                        "winner",
                        "pickedBy",
                        "minimum",
                    ] {
                        m.shift_remove(k);
                    }
                    let next = Value::Object(m);
                    if stringify(&jsjson::to_js(group)) != stringify(&jsjson::to_js(&next)) {
                        st.set_group(gid.clone(), next.clone());
                        let rx = self.enqueue_persist(gid.clone(), Some(next.clone()), epoch);
                        pending_sets.push(PendingSet {
                            gid,
                            next,
                            prev,
                            epoch,
                            rx,
                        });
                    }
                }
            }
        }
        for PendingSet {
            gid,
            next,
            prev,
            epoch,
            rx,
        } in pending_sets
        {
            let hub = self.clone();
            tokio::spawn(async move {
                match rx.await.unwrap_or(Ok(())) {
                    Ok(()) => {
                        let should_publish = {
                            let st = hub.lock();
                            st.owns(epoch) && st.group(&gid) == Some(&next)
                        };
                        if should_publish {
                            hub.publish();
                        }
                    }
                    Err(_) => {
                        let mut st = hub.lock();
                        if st.group(&gid) == Some(&next) {
                            if let Some(p) = prev {
                                st.set_group(gid, p);
                            } else {
                                st.remove_group(&gid);
                            }
                        }
                    }
                }
            });
        }
        self.kick(&repo_id);
    }

    pub fn on_landing(self: &Arc<Self>, info: Value) {
        let repos: Vec<String> = {
            let mut st = self.lock();
            st.landing = Some(info);
            st.groups.iter().map(|(_, g)| field(g, "repoId")).collect()
        };
        for repo in repos {
            self.kick(&repo);
        }
    }

    pub fn on_prs(self: &Arc<Self>, prs: Vec<Value>) {
        let repos: Vec<String> = {
            let mut st = self.lock();
            st.known_prs = prs.iter().map(|pr| field(pr, "id")).collect();
            st.merged = prs
                .iter()
                .filter(|pr| {
                    pr.get("state")
                        .and_then(|s| str_at(s, "status"))
                        == Some("merged")
                })
                .map(|pr| field(pr, "id"))
                .collect();
            st.groups.iter().map(|(_, g)| field(g, "repoId")).collect()
        };
        for repo in repos {
            self.kick(&repo);
        }
    }

    fn kick(self: &Arc<Self>, repo: &str) {
        let epoch = {
            let mut st = self.lock();
            if !st.keeping {
                return;
            }
            if st.loops.contains_key(repo) {
                st.again.insert(repo.to_string());
                return;
            }
            let epoch = st.ownership;
            let (tx, rx) = oneshot::channel::<()>();
            let done: SharedDone = rx.map(|_| ()).boxed().shared();
            st.loops.insert(repo.to_string(), done);
            let hub = self.clone();
            let repo_owned = repo.to_string();
            tokio::spawn(async move {
                hub.run_repo_loop(repo_owned, epoch, tx).await;
            });
            epoch
        };
        let _ = epoch;
    }

    async fn run_repo_loop(
        self: &Arc<Self>,
        repo: String,
        epoch: u64,
        done: oneshot::Sender<()>,
    ) {
        loop {
            let group_ids: Vec<String> = {
                let mut st = self.lock();
                if !st.owns(epoch) {
                    break;
                }
                st.again.remove(&repo);
                st.groups
                    .iter()
                    .filter(|(_, g)| str_at(g, "repoId") == Some(repo.as_str()))
                    .map(|(id, _)| id.clone())
                    .collect()
            };
            for id in group_ids {
                if !self.owns(epoch) {
                    break;
                }
                let revision = self.lock().revisions.get(&id).copied().unwrap_or(0);
                if let Err(err) = self.advance(&id, epoch).await {
                    let next = {
                        let st = self.lock();
                        st.group(&id).and_then(|current| {
                            let state = str_at(current, "state");
                            if st.owns(epoch)
                                && st.revisions.get(&id).copied().unwrap_or(0) == revision
                                && !matches!(state, Some("landed" | "dropped"))
                            {
                                let mut m = current.as_object().cloned().unwrap_or_default();
                                m.insert("state".into(), json!("needs-you"));
                                m.insert("reason".into(), json!(err));
                                Some(Value::Object(m))
                            } else {
                                None
                            }
                        })
                    };
                    if let Some(next) = next {
                        let _ = self.set(next, epoch).await;
                    }
                }
            }
            let more = {
                let st = self.lock();
                st.again.contains(&repo) && st.owns(epoch)
            };
            if !more {
                break;
            }
        }
        let rekick = {
            let mut st = self.lock();
            st.loops.remove(&repo);
            st.again.contains(&repo) && st.keeping
        };
        if rekick {
            self.kick(&repo);
        }
        let _ = done.send(());
    }

    fn member_score(&self, member: &Value) -> Value {
        let origin = field(member, "origin");
        let run_ref = field(member, "run");
        let facts = self.facts();
        let rec = list_at(&facts, "runs")
            .iter()
            .find(|r| str_at(r, "id") == Some(origin.as_str()))
            .cloned();
        let member_run = self.lock().member_runs.get(&origin).cloned();
        let run = member_run.or_else(|| {
            let lookup = rec
                .as_ref()
                .and_then(|r| str_at(r, "runId"))
                .unwrap_or(&run_ref);
            self.run(lookup)
        });
        let branch = run
            .as_ref()
            .and_then(|r| r.get("branch"))
            .filter(|b| b.is_object());
        let status = run.as_ref().and_then(|r| str_at(r, "status"));
        let state = if matches!(status, Some("failed" | "limited")) {
            "failed"
        } else if let Some(s) = branch.and_then(|b| str_at(b, "state")) {
            s
        } else if let Some(s) = rec.as_ref().and_then(|r| str_at(r, "state")) {
            s
        } else if run.as_ref().is_some_and(is_run_active) {
            "working"
        } else {
            "stopped"
        };
        let branch_name = branch
            .and_then(|b| str_at(b, "name"))
            .or_else(|| rec.as_ref().and_then(|r| str_at(r, "branch")))
            .unwrap_or(&origin);
        let base = branch
            .and_then(|b| str_at(b, "base"))
            .or_else(|| rec.as_ref().and_then(|r| str_at(r, "base")))
            .unwrap_or("");
        let mut out = Map::new();
        out.insert("branch".into(), json!(branch_name));
        out.insert("base".into(), json!(base));
        out.insert("state".into(), json!(state));
        if let Some(verdict) = rec
            .as_ref()
            .and_then(|r| r.get("review"))
            .and_then(|rv| str_at(rv, "verdict"))
        {
            out.insert("verdict".into(), json!(verdict));
        }
        if let Some(result) = run
            .as_ref()
            .and_then(|r| r.get("result"))
            .filter(|v| v.is_object())
        {
            let usd = num_at(result, "costUsd").unwrap_or(0.0);
            let tokens = result
                .get("tokens")
                .and_then(|t| num_at(t, "total"))
                .unwrap_or(0.0);
            out.insert(
                "cost".into(),
                json!({ "usd": num(usd), "tokens": num(tokens) }),
            );
        }
        Value::Object(out)
    }

    fn green(group: &Value) -> Vec<String> {
        let minimum = num_at(group, "minimum").unwrap_or(1.0);
        let scores = group.get("scores").and_then(Value::as_object);
        list_at(group, "members")
            .iter()
            .filter_map(|m| {
                let origin = str_at(m, "origin")?;
                let branch = scores
                    .and_then(|s| s.get(origin))
                    .and_then(|s| str_at(s, "branch"))
                    .unwrap_or("");
                if pick_winner(group, &[branch.to_string()], minimum).as_deref() == Some(origin) {
                    Some(origin.to_string())
                } else {
                    None
                }
            })
            .collect()
    }

    fn current(&self, id: &str, epoch: u64, state: &str) -> Option<Value> {
        let st = self.lock();
        if !st.owns(epoch) {
            return None;
        }
        let group = st.group(id)?;
        (str_at(group, "state") == Some(state)).then(|| group.clone())
    }

    async fn advance(self: &Arc<Self>, id: &str, epoch: u64) -> Result<(), String> {
        let Some(mut group) = self.lock().group(id).cloned() else {
            return Ok(());
        };
        let state = field(&group, "state");
        if state == "landed" || state == "dropped" {
            self.cleanup(&group, epoch).await;
            return Ok(());
        }
        if state == "picked" {
            let facts = self.facts();
            let winner = str_at(&group, "winner").map(String::from);
            let entry = winner.as_deref().and_then(|w| {
                list_at(&facts, "entries")
                    .iter()
                    .find(|e| str_at(e, "id") == Some(w))
                    .cloned()
            });
            let disp = group.get("_dispatch");
            let disp_retry = disp.and_then(|d| d.get("retry"));
            let retry_matches = match (disp, disp_retry, entry.as_ref()) {
                (Some(d), Some(r), Some(e))
                    if str_at(d, "status") == Some("pending")
                        || str_at(d, "kind") == Some("wait") =>
                {
                    str_at(r, "state") == str_at(e, "state")
                        && num_at(r, "updatedAt") == num_at(e, "updatedAt")
                        && num_at(r, "queuedAt") == num_at(e, "queuedAt")
                        && num_at(r, "tries") == num_at(e, "tries")
                }
                _ => false,
            };
            let pr = truthy_at(&group, "pr");
            let winner_merged = winner
                .as_deref()
                .is_some_and(|w| self.lock().merged.contains(w));
            if (!pr && entry.as_ref().and_then(|e| str_at(e, "state")) == Some("landed"))
                || (pr && winner_merged)
            {
                self.finish(&group, epoch).await?;
            } else if let Some(e) = entry.as_ref()
                && sent_back(e)
                && !retry_matches
            {
                let reason = str_at(e, "reason")
                    .map(String::from)
                    .unwrap_or_else(|| format!("winner came back: {}", field(e, "state")));
                let mut m = group.as_object().cloned().unwrap_or_default();
                m.insert("state".into(), json!("needs-you"));
                m.insert("reason".into(), json!(reason));
                self.set(Value::Object(m), epoch).await?;
            }
            if let Some(mut cur) = self.current(id, epoch, "picked") {
                if cur.get("_dispatch").is_none()
                    && let Some(intent) = self.intent_for(&cur)
                {
                    let mut m = cur.as_object().cloned().unwrap_or_default();
                    m.insert("_dispatch".into(), intent);
                    self.set(Value::Object(m), epoch).await?;
                    if let Some(latest) = self.lock().group(id).cloned() {
                        cur = latest;
                    }
                }
                self.dispatch(&cur, epoch).await?;
            }
            return Ok(());
        }
        if state == "working" {
            let expected = num_at(&group, "expectedMembers").unwrap_or(0.0) as usize;
            let members = list_at(&group, "members").to_vec();
            if members.len() != expected {
                return Ok(());
            }
            let mut scores = Map::new();
            for m in &members {
                scores.insert(field(m, "origin"), self.member_score(m));
            }
            let settled = settle_group(&group, &Value::Object(scores));
            self.set(settled, epoch).await?;
            let Some(latest) = self.lock().group(id).cloned() else {
                return Ok(());
            };
            group = latest;
        }
        if !self.owns(epoch) {
            return Ok(());
        }
        if str_at(&group, "state") == Some("scoring") {
            let members = list_at(&group, "members").to_vec();
            for m in members {
                let Some(cur) = self.current(id, epoch, "scoring") else {
                    return Ok(());
                };
                let origin = field(&m, "origin");
                let prior = cur
                    .get("scores")
                    .and_then(|s| s.get(&origin))
                    .cloned();
                let Some(prior) = prior else { continue };
                if str_at(&prior, "state") != Some("ready") || prior.get("gates").is_some() {
                    continue;
                }
                let dry = self.deps.dry_gates(&origin).await?;
                if self.current(id, epoch, "scoring").is_none() {
                    return Ok(());
                }
                let mut result = prior.as_object().cloned().unwrap_or_default();
                result.insert("branch".into(), dry["branch"].clone());
                result.insert("base".into(), dry["base"].clone());
                result.insert("gates".into(), dry["gates"].clone());
                if let Some(sc) = dry.get("scenarios").filter(|v| !v.is_null()) {
                    result.insert("scenarios".into(), sc.clone());
                }
                let facts = self.facts();
                if let Some(rec) = list_at(&facts, "runs")
                    .iter()
                    .find(|r| str_at(r, "id") == Some(origin.as_str()))
                {
                    let repo_path = field(rec, "repoPath");
                    let range = format!("{}...{}", field(&dry, "base"), field(&dry, "head"));
                    let stat = git_with(
                        &repo_path,
                        &["diff", "--shortstat", &range, "--"],
                        GitTimeout::from(10_000),
                        &[],
                    )
                    .await;
                    if stat.code == 0 {
                        let (files, added, removed) = parse_shortstat(&stat.stdout);
                        result.insert(
                            "diffstat".into(),
                            json!({ "files": files, "added": added, "removed": removed }),
                        );
                    }
                }
                let Some(cur) = self.current(id, epoch, "scoring") else {
                    return Ok(());
                };
                let mut g_obj = cur.as_object().cloned().unwrap_or_default();
                if !g_obj.contains_key("minimum")
                    && let Some(min) = dry.get("minimum")
                {
                    g_obj.insert("minimum".into(), min.clone());
                }
                let mut sc_map = g_obj
                    .get("scores")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                sc_map.insert(origin, Value::Object(result));
                g_obj.insert("scores".into(), Value::Object(sc_map));
                self.set(Value::Object(g_obj), epoch).await?;
            }
            let Some(cur) = self.current(id, epoch, "scoring") else {
                return Ok(());
            };
            let green = Self::green(&cur);
            if green.is_empty() {
                let mut m = cur.as_object().cloned().unwrap_or_default();
                m.insert("state".into(), json!("needs-you"));
                m.insert("reason".into(), json!("no member passed the gates"));
                self.set(Value::Object(m), epoch).await?;
                return Ok(());
            }
            if green.len() == 1 {
                self.pick(&cur, &green[0], "reviewer", epoch)
                    .await
                    .map_err(|e| e.message)?;
                return Ok(());
            }
            let mut m = cur.as_object().cloned().unwrap_or_default();
            m.insert("state".into(), json!("reviewing"));
            self.set(Value::Object(m), epoch).await?;
        }
        // Reviewing loop (runs at most twice: `review`, then `secondReview` when `reviewers == 2`).
        loop {
            let Some(cur) = self.current(id, epoch, "reviewing") else {
                return Ok(());
            };
            let two_reviewers = num_at(&cur, "reviewers") == Some(2.0);
            let slot = if two_reviewers && ranking_of(cur.get("review")).is_some() {
                "secondReview"
            } else {
                "review"
            };
            let key = start_key(id, slot);
            let held = cur.get(slot).cloned();
            let mut review = match &held {
                Some(h) => str_at(h, "run").and_then(|rid| self.run(rid)),
                None => self.lock().starting_review.get(&key).cloned(),
            };
            if review.is_none() {
                let repo_id = field(&cur, "repoId");
                if self.deps.active_for(&repo_id).await.is_some() {
                    return Ok(());
                }
                let facts = self.facts();
                let mut dry = Map::new();
                for m in list_at(&cur, "members") {
                    let origin = field(m, "origin");
                    let Some(s) = cur.get("scores").and_then(|sc| sc.get(&origin)) else {
                        continue;
                    };
                    if s.get("gates").is_none() {
                        continue;
                    }
                    let rec = list_at(&facts, "runs")
                        .iter()
                        .find(|r| str_at(r, "id") == Some(origin.as_str()));
                    let head = rec
                        .and_then(|r| r.get("dry"))
                        .and_then(|d| str_at(d, "head"))
                        .or_else(|| {
                            rec.and_then(|r| r.get("review"))
                                .and_then(|rv| str_at(rv, "head"))
                        })
                        .unwrap_or("");
                    let mut entry = Map::new();
                    entry.insert("branch".into(), s["branch"].clone());
                    entry.insert("base".into(), s["base"].clone());
                    entry.insert("head".into(), json!(head));
                    entry.insert("gates".into(), s["gates"].clone());
                    if let Some(sc) = s.get("scenarios").filter(|v| !v.is_null()) {
                        entry.insert("scenarios".into(), sc.clone());
                    }
                    entry.insert(
                        "minimum".into(),
                        num(num_at(&cur, "minimum").unwrap_or(1.0)),
                    );
                    dry.insert(origin, Value::Object(entry));
                }
                let mut files = Map::new();
                for origin in dry.keys() {
                    let paths: Vec<Value> = list_at(&facts, "runs")
                        .iter()
                        .find(|r| str_at(r, "id") == Some(origin.as_str()))
                        .and_then(|r| r.get("review"))
                        .and_then(|rv| rv.get("files"))
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|f| str_at(f, "path").map(|p| json!(p)))
                                .collect()
                        })
                        .unwrap_or_default();
                    files.insert(origin.clone(), Value::Array(paths));
                }
                let prompt = compare_prompt_with_options(
                    &cur,
                    &Value::Object(dry),
                    slot == "secondReview",
                    Some(&Value::Object(files)),
                );
                let review_group = cur.clone();
                let revision = self.lock().revisions.get(id).copied().unwrap_or(0);
                let hub_check = self.clone();
                let id_check = id.to_string();
                let rg_check = review_group.clone();
                let current_fn: CurrentFn = Arc::new(move || {
                    let st = hub_check.lock();
                    st.owns(epoch)
                        && st.group(&id_check) == Some(&rg_check)
                        && str_at(&rg_check, "state") == Some("reviewing")
                        && st.revisions.get(&id_check).copied().unwrap_or(0) == revision
                });
                let started = match self
                    .deps
                    .start_reviewer(cur.clone(), prompt, current_fn.clone())
                    .await
                {
                    Ok(Some(run)) => run,
                    Ok(None) => return Ok(()),
                    Err(err) => {
                        // The checkout may fill during the server's async preflight. Its
                        // next run event wakes this review; real failures still surface.
                        if self.current(id, epoch, "reviewing").as_ref() == Some(&review_group)
                            && self.deps.active_for(&repo_id).await.is_some()
                        {
                            return Ok(());
                        }
                        return Err(err);
                    }
                };
                let review_id = field(&started, "id");
                if !current_fn() {
                    self.cancel_review(id, &review_id).await;
                    return Ok(());
                }
                self.lock().starting_review.insert(key, started.clone());
                let mut attached_obj = review_group.as_object().cloned().unwrap_or_default();
                attached_obj.insert(
                    slot.into(),
                    json!({ "run": review_id, "ranking": [], "why": {} }),
                );
                let attached = Value::Object(attached_obj);
                if let Err(err) = self.set(attached.clone(), epoch).await {
                    self.cancel_review(id, &review_id).await;
                    return Err(err);
                }
                let still_attached = {
                    let st = self.lock();
                    st.owns(epoch)
                        && st.group(id) == Some(&attached)
                        && st.revisions.get(id).copied().unwrap_or(0) == revision
                };
                if !still_attached {
                    self.cancel_review(id, &review_id).await;
                    return Ok(());
                }
                review = Some(started);
            } else if held.is_none()
                && let Some(ref rev) = review
            {
                let mut m = cur.as_object().cloned().unwrap_or_default();
                m.insert(
                    slot.into(),
                    json!({ "run": field(rev, "id"), "ranking": [], "why": {} }),
                );
                self.set(Value::Object(m), epoch).await?;
            }
            let Some(cur) = self.current(id, epoch, "reviewing") else {
                return Ok(());
            };
            let Some(rev) = review else {
                return Ok(());
            };
            if is_run_active(&rev) {
                return Ok(());
            }
            let branches: Vec<String> = list_at(&cur, "members")
                .iter()
                .map(|m| {
                    let origin = field(m, "origin");
                    cur.get("scores")
                        .and_then(|sc| sc.get(&origin))
                        .and_then(|s| str_at(s, "branch"))
                        .map(String::from)
                        .unwrap_or(origin)
                })
                .collect();
            let green: Vec<String> = Self::green(&cur)
                .into_iter()
                .map(|origin| {
                    cur.get("scores")
                        .and_then(|sc| sc.get(&origin))
                        .and_then(|s| str_at(s, "branch"))
                        .map(String::from)
                        .unwrap_or(origin)
                })
                .collect();
            let text = rev
                .get("result")
                .and_then(|r| str_at(r, "text"))
                .or_else(|| str_at(&rev, "error"))
                .unwrap_or("");
            let parsed = match parse_compare(text, &branches, &green) {
                Ok(v) => v,
                Err(Unheld) => {
                    json!({ "ok": false, "error": "the compare block is not valid JSON", "closing": "" })
                }
            };
            let rev_id = field(&rev, "id");
            if !truthy_at(&parsed, "ok") {
                let err = field(&parsed, "error");
                let closing = field(&parsed, "closing");
                let reason = if closing.is_empty() { err.clone() } else { closing };
                let mut m = cur.as_object().cloned().unwrap_or_default();
                m.insert("state".into(), json!("needs-you"));
                m.insert(slot.into(), json!({ "run": rev_id, "error": err }));
                m.insert("reason".into(), json!(reason));
                self.set(Value::Object(m), epoch).await?;
                return Ok(());
            }
            let first = ranking_of(cur.get("review"));
            let ranking: Vec<String> = list_at(&parsed, "ranking")
                .iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect();
            let mut m = cur.as_object().cloned().unwrap_or_default();
            m.insert(
                slot.into(),
                json!({
                    "run": rev_id,
                    "ranking": parsed["ranking"].clone(),
                    "why": parsed["why"].clone(),
                }),
            );
            self.set(Value::Object(m), epoch).await?;
            let Some(cur) = self.current(id, epoch, "reviewing") else {
                return Ok(());
            };
            if num_at(&cur, "reviewers") == Some(2.0) && slot == "review" {
                continue;
            }
            let minimum = num_at(&cur, "minimum").unwrap_or(1.0);
            let verdict = if slot == "secondReview"
                && let Some(first_ranking) = first.as_deref()
            {
                agree(&cur, first_ranking, &ranking, minimum)
            } else {
                pick_one(&cur, &ranking, minimum)
            };
            if let Some(winner) = str_at(&verdict, "winner") {
                self.pick(&cur, winner, "reviewer", epoch)
                    .await
                    .map_err(|e| e.message)?;
            } else {
                let mut m = cur.as_object().cloned().unwrap_or_default();
                m.insert("state".into(), json!("needs-you"));
                m.insert("reason".into(), verdict["reason"].clone());
                self.set(Value::Object(m), epoch).await?;
            }
            return Ok(());
        }
    }

    async fn cancel_review(&self, group_id: &str, run_id: &str) {
        {
            let mut st = self.lock();
            for slot in SLOTS {
                let key = start_key(group_id, slot);
                if st
                    .starting_review
                    .get(&key)
                    .and_then(|r| str_at(r, "id"))
                    == Some(run_id)
                {
                    st.starting_review.remove(&key);
                }
            }
        }
        self.deps.stop_reviewer(run_id).await;
    }

    fn intent_for(&self, group: &Value) -> Option<Value> {
        let winner = str_at(group, "winner")?;
        if truthy_at(group, "pr") {
            return Some(json!({ "winner": winner, "kind": "pr", "status": "pending" }));
        }
        let facts = self.facts();
        let entry = list_at(&facts, "entries")
            .iter()
            .find(|e| str_at(e, "id") == Some(winner));
        let retry = entry.and_then(|e| {
            let state = str_at(e, "state")?;
            if matches!(state, "red" | "conflict" | "moved") {
                Some(json!({
                    "state": state,
                    "queuedAt": e["queuedAt"].clone(),
                    "updatedAt": e["updatedAt"].clone(),
                    "tries": e["tries"].clone(),
                }))
            } else {
                None
            }
        });
        let auto_sort = list_at(&facts, "runs")
            .iter()
            .find(|r| str_at(r, "id") == Some(winner))
            .and_then(|r| r.get("review"))
            .and_then(|rv| str_at(rv, "verdict"))
            == Some("auto");
        if truthy_at(group, "autoLand") && auto_sort {
            let mut m = Map::new();
            m.insert("winner".into(), json!(winner));
            m.insert("kind".into(), json!("land"));
            m.insert("status".into(), json!("pending"));
            if let Some(r) = retry {
                m.insert("retry".into(), r);
            }
            return Some(Value::Object(m));
        }
        if let Some(r) = retry {
            return Some(json!({
                "winner": winner,
                "kind": "wait",
                "status": "waiting",
                "retry": r,
            }));
        }
        None
    }

    fn external_work(&self, origin: &str) -> bool {
        if self.lock().known_prs.contains(origin) {
            return true;
        }
        let facts = self.facts();
        if list_at(&facts, "runs")
            .iter()
            .any(|r| str_at(r, "id") == Some(origin) && r.get("pr").is_some_and(|v| !v.is_null()))
        {
            return true;
        }
        list_at(&facts, "entries").iter().any(|e| {
            str_at(e, "id") == Some(origin)
                && (in_queue(e) || str_at(e, "state") == Some("landed"))
        })
    }

    fn unsafe_override(&self, group: &Value) -> bool {
        let gid = field(group, "id");
        if self.lock().dispatching.contains_key(&gid) {
            return true;
        }
        if group
            .get("_dispatch")
            .and_then(|d| str_at(d, "status"))
            == Some("done")
        {
            return true;
        }
        if let Some(winner) = str_at(group, "winner") {
            if self.external_work(winner) {
                return true;
            }
            let facts = self.facts();
            if list_at(&facts, "entries")
                .iter()
                .any(|e| str_at(e, "id") == Some(winner) && sent_back(e))
            {
                return true;
            }
        }
        false
    }

    async fn pick(
        self: &Arc<Self>,
        group: &Value,
        winner: &str,
        picked_by: &str,
        epoch: u64,
    ) -> Result<(), GroupError> {
        let prev_winner = str_at(group, "winner");
        if prev_winner.is_some()
            && prev_winner != Some(winner)
            && (picked_by != "eric" || self.unsafe_override(group))
        {
            return Err(GroupError::conflict("the winner has already been dispatched"));
        }
        let id = field(group, "id");
        self.lock().revise(&id);
        let mut m = group.as_object().cloned().unwrap_or_default();
        m.insert("state".into(), json!("picked"));
        m.insert("winner".into(), json!(winner));
        m.insert("pickedBy".into(), json!(picked_by));
        m.shift_remove("reason");
        if prev_winner != Some(winner) {
            m.shift_remove("_dispatch");
        }
        let mut next = Value::Object(m);
        if next.get("_dispatch").is_none()
            && let Some(intent) = self.intent_for(&next)
            && let Some(obj) = next.as_object_mut()
        {
            obj.insert("_dispatch".into(), intent);
        }
        self.set(next, epoch)
            .await
            .map_err(|e| GroupError::new(e, 500))?;
        let Some(selected) = self.current(&id, epoch, "picked") else {
            return Ok(());
        };
        if str_at(&selected, "winner") != Some(winner)
            || str_at(&selected, "pickedBy") != Some(picked_by)
        {
            return Ok(());
        }
        self.dispatch(&selected, epoch)
            .await
            .map_err(|e| GroupError::new(e, 500))
    }

    /// The pending journal entry precedes the effect. Reconcile existing queue/PR
    /// facts before retrying after an ownership change or process restart.
    async fn dispatch(self: &Arc<Self>, group: &Value, epoch: u64) -> Result<(), String> {
        let Some(intent) = group.get("_dispatch").cloned() else {
            return Ok(());
        };
        let kind = str_at(&intent, "kind").unwrap_or("");
        let status = str_at(&intent, "status").unwrap_or("");
        if str_at(group, "state") != Some("picked") || kind == "wait" || status == "done" {
            return Ok(());
        }
        let gid = field(group, "id");
        let existing = { self.lock().dispatching.get(&gid).cloned() };
        if let Some(active) = existing {
            active.await;
            return Ok(());
        }
        // Install the in-flight fence before calling a port which may publish or
        // synchronously re-enter a group route.
        let (tx, rx) = oneshot::channel::<()>();
        let done: SharedDone = rx.map(|_| ()).boxed().shared();
        self.lock().dispatching.insert(gid.clone(), done);

        let result = self.apply_dispatch(&gid, &intent, epoch).await;

        self.lock().dispatching.remove(&gid);
        let _ = tx.send(());
        result
    }

    async fn apply_dispatch(
        &self,
        gid: &str,
        intent: &Value,
        epoch: u64,
    ) -> Result<(), String> {
        let current = || -> Option<Value> {
            let latest = self.current(gid, epoch, "picked")?;
            (latest.get("_dispatch") == Some(intent)).then_some(latest)
        };
        let Some(selected) = current() else {
            return Ok(());
        };
        let winner_id = field(intent, "winner");
        let kind = field(intent, "kind");
        if self.external_work(&winner_id) {
            let mut next_intent = intent.as_object().cloned().unwrap_or_default();
            next_intent.insert("status".into(), json!("done"));
            let mut m = selected.as_object().cloned().unwrap_or_default();
            m.insert("_dispatch".into(), Value::Object(next_intent));
            return self.set(Value::Object(m), epoch).await;
        }
        let Some(winner_member) = list_at(&selected, "members")
            .iter()
            .find(|m| str_at(m, "origin") == Some(winner_id.as_str()))
            .cloned()
        else {
            return Ok(());
        };
        if str_at(&self.member_score(&winner_member), "state") != Some("ready") {
            return Ok(());
        }
        let facts = self.facts();
        if kind == "land" {
            let auto_sort = list_at(&facts, "runs")
                .iter()
                .find(|r| str_at(r, "id") == Some(winner_id.as_str()))
                .and_then(|r| r.get("review"))
                .and_then(|rv| str_at(rv, "verdict"))
                == Some("auto");
            if truthy_at(&selected, "pr") || !truthy_at(&selected, "autoLand") || !auto_sort {
                return Ok(());
            }
        }
        if kind == "pr" && !truthy_at(&selected, "pr") {
            return Ok(());
        }
        let effect = if kind == "pr" {
            self.deps.open_pr(&winner_id).await
        } else {
            self.deps.land(&winner_id).await
        };
        if let Err(err) = effect {
            if let Some(latest) = current() {
                let mut m = latest.as_object().cloned().unwrap_or_default();
                m.insert("state".into(), json!("needs-you"));
                m.insert("reason".into(), json!(err));
                self.set(Value::Object(m), epoch).await?;
            }
            return Ok(());
        }
        if let Some(latest) = current() {
            let mut next_intent = intent.as_object().cloned().unwrap_or_default();
            next_intent.insert("status".into(), json!("done"));
            let mut m = latest.as_object().cloned().unwrap_or_default();
            m.insert("_dispatch".into(), Value::Object(next_intent));
            self.set(Value::Object(m), epoch).await?;
        }
        Ok(())
    }

    async fn finish(self: &Arc<Self>, group: &Value, epoch: u64) -> Result<(), String> {
        let now = self.now();
        let winner = str_at(group, "winner");
        let existing_kept = group.get("keptUntil").and_then(Value::as_object);
        let mut kept = Map::new();
        for m in list_at(group, "members") {
            let origin = field(m, "origin");
            if Some(origin.as_str()) == winner {
                continue;
            }
            let until = existing_kept
                .and_then(|k| k.get(&origin))
                .cloned()
                .unwrap_or_else(|| num(now));
            kept.insert(origin, until);
        }
        let mut next = group.as_object().cloned().unwrap_or_default();
        next.insert("state".into(), json!("landed"));
        next.insert("endedAt".into(), num(now));
        next.insert("keptUntil".into(), Value::Object(kept));
        let repo_id = field(group, "repoId");
        self.set(Value::Object(next), epoch).await?;
        // Cleanup is executed by the repo loop, so a synchronous landing publish
        // and repeated PR snapshots cannot start duplicate removals.
        self.kick(&repo_id);
        Ok(())
    }

    async fn cleanup(&self, group: &Value, epoch: u64) {
        let gid = field(group, "id");
        let entries: Vec<(String, f64)> = group
            .get("keptUntil")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| v.as_f64().map(|n| (k.clone(), n)))
                    .collect()
            })
            .unwrap_or_default();
        for (origin, until) in entries {
            if !self.owns(epoch) || until > self.now() {
                continue;
            }
            let current = { self.lock().group(&gid).cloned() };
            let Some(current) = current else { continue };
            let cur_until = current
                .get("keptUntil")
                .and_then(|k| num_at(k, &origin));
            if cur_until != Some(until) {
                continue;
            }
            let facts = self.facts();
            if list_at(&facts, "runs")
                .iter()
                .any(|r| str_at(r, "id") == Some(origin.as_str()))
            {
                let why = if str_at(&current, "state") == Some("landed") {
                    "another member won"
                } else {
                    "group dropped"
                };
                if self.deps.drop_member(&origin, why).await.is_err() {
                    continue; // retain durable cleanup request for next sweep
                }
            }
            if !self.owns(epoch) {
                return;
            }
            let Some(latest) = self.lock().group(&gid).cloned() else {
                return;
            };
            let mut kept = latest
                .get("keptUntil")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            kept.shift_remove(&origin);
            let mut next = latest.as_object().cloned().unwrap_or_default();
            next.insert("keptUntil".into(), Value::Object(kept));
            let _ = self.set(Value::Object(next), epoch).await;
        }
    }

    pub async fn handle(
        self: &Arc<Self>,
        method: &Method,
        path: &str,
        body: &[u8],
    ) -> Result<(u16, Value), Option<(u16, Value)>> {
        if self.unsure() {
            return Err(None);
        }
        if method == Method::GET && path == "/api/groups" {
            return Ok((200, Value::Array(self.info())));
        }
        if method != Method::POST
            || !matches!(
                path,
                "/api/groups/pick" | "/api/groups/review" | "/api/groups/drop"
            )
        {
            return Err(Some((404, json!({ "error": "not found" }))));
        }
        let body = match jsjson::parse(&String::from_utf8_lossy(body)) {
            Ok(Some(v)) => v,
            Ok(None) => return Err(Some((400, json!({ "error": "invalid JSON body" })))),
            Err(Unheld) => return Err(None),
        };
        let Some(id) = body.get("group").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            return Err(Some((400, json!({ "error": "group is required" }))));
        };
        let Some(group) = self.lock().group(id).cloned() else {
            return Err(Some((404, json!({ "error": "no group by that id" }))));
        };
        let resolve = |needle: &str| -> Option<Value> {
            list_at(&group, "members")
                .iter()
                .find(|m| str_at(m, "origin") == Some(needle) || str_at(m, "run") == Some(needle))
                .cloned()
        };
        let res: Result<(), GroupError> = async {
            let epoch = self.owned()?;
            match path {
                "/api/groups/pick" => {
                    let Some(run_id) = body.get("run").and_then(Value::as_str) else {
                        return Err(GroupError::new("run is required", 400));
                    };
                    let Some(m) = resolve(run_id) else {
                        return Err(GroupError::new("run is outside the group", 400));
                    };
                    let origin = field(&m, "origin");
                    let state = str_at(&group, "state");
                    if matches!(state, Some("working" | "scoring" | "landed" | "dropped"))
                        || !Self::green(&group).contains(&origin)
                        || str_at(&self.member_score(&m), "state") != Some("ready")
                    {
                        return Err(GroupError::conflict(
                            "only a green ready member may be picked",
                        ));
                    }
                    self.pick(&group, &origin, "eric", epoch).await?;
                }
                "/api/groups/review" => {
                    let state = str_at(&group, "state");
                    if matches!(
                        state,
                        Some("working" | "scoring" | "landed" | "dropped" | "picked")
                    ) || Self::green(&group).is_empty()
                    {
                        return Err(GroupError::conflict("group is not ready to review"));
                    }
                    if state != Some("reviewing") {
                        {
                            let mut st = self.lock();
                            st.revise(id);
                            st.forget_starting(id);
                        }
                        let mut m = group.as_object().cloned().unwrap_or_default();
                        m.insert("state".into(), json!("reviewing"));
                        for k in ["_dispatch", "review", "secondReview", "reason"] {
                            m.shift_remove(k);
                        }
                        self.set(Value::Object(m), epoch)
                            .await
                            .map_err(|e| GroupError::new(e, 500))?;
                    }
                    self.kick(&field(&group, "repoId"));
                }
                _ => {
                    let keep_ids: Vec<String> = match body.get("keep") {
                        None => Vec::new(),
                        Some(v) => {
                            let Some(arr) =
                                v.as_array().filter(|a| a.iter().all(Value::is_string))
                            else {
                                return Err(GroupError::new(
                                    "keep must be a list of member ids",
                                    400,
                                ));
                            };
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(String::from)
                                .collect()
                        }
                    };
                    let mut kept_origins = HashSet::new();
                    for kid in &keep_ids {
                        let Some(m) = resolve(kid) else {
                            return Err(GroupError::new(
                                "keep names a member outside the group",
                                400,
                            ));
                        };
                        kept_origins.insert(field(&m, "origin"));
                    }
                    if !matches!(str_at(&group, "state"), Some("dropped" | "landed")) {
                        self.lock().revise(id);
                        let now = self.now();
                        let mut kept = Map::new();
                        for m in list_at(&group, "members") {
                            let origin = field(m, "origin");
                            let delay = if kept_origins.contains(&origin) {
                                LOSER_KEEP as f64
                            } else {
                                0.0
                            };
                            kept.insert(origin, num(now + delay));
                        }
                        let mut next = group.as_object().cloned().unwrap_or_default();
                        next.insert("state".into(), json!("dropped"));
                        next.insert("endedAt".into(), num(now));
                        next.insert("keptUntil".into(), Value::Object(kept));
                        self.set(Value::Object(next), epoch)
                            .await
                            .map_err(|e| GroupError::new(e, 500))?;
                    }
                    self.kick(&field(&group, "repoId"));
                    self.idle().await;
                }
            }
            Ok(())
        }
        .await;
        match res {
            Ok(()) => {
                let current = self.get_public(id).unwrap_or(Value::Null);
                Ok((200, current))
            }
            Err(e) => Err(Some((e.status, json!({ "error": e.message })))),
        }
    }
}

/* ---------- canopy-server wiring ---------- */

pub type PreflightHook = Arc<dyn Fn(Value) -> BoxFuture<'static, ()> + Send + Sync>;

pub struct ServerGroupDeps {
    pub me: Me,
    pub reviewer_preflight: std::sync::OnceLock<PreflightHook>,
}

impl ServerGroupDeps {
    pub fn new(me: Me) -> Self {
        Self {
            me,
            reviewer_preflight: std::sync::OnceLock::new(),
        }
    }

    fn state(&self) -> Option<Arc<AppState>> {
        self.me.get().and_then(Weak::upgrade)
    }
}

impl GroupDeps for ServerGroupDeps {
    fn publish(&self, landing: Value) {
        let Some(s) = self.state() else { return };
        let frame = jsjson::to_js(&json!({ "type": "landing", "landing": landing })).to_string();
        let _ = s.events.send(frame);
        // a group's change never passes the landing hub's broadcast, and a
        // coordinator's card waits on it
        if !s.coordinator.hub.recheck_now() {
            s.branches.changed(crate::branches::Change::Recheck);
        }
    }

    fn run(&self, id: &str) -> Option<Value> {
        let s = self.state()?;
        let run = s.runs.runner.get(id)?;
        serde_json::to_value(run).ok()
    }

    fn active_for<'a>(&'a self, repo_id: &'a str) -> Fut<'a, Option<Value>> {
        Box::pin(async move {
            let s = self.state()?;
            let repo = {
                let result = s.result.read().await;
                result.repos.iter().find(|r| r.id == repo_id).cloned()
            }?;
            s.runs.runner.checkout_refusal(&repo, None)?;
            let run = s.runs.runner.active_for(repo_id)?;
            serde_json::to_value(run).ok()
        })
    }

    fn dry_gates<'a>(&'a self, origin: &'a str) -> Fut<'a, Result<Value, String>> {
        Box::pin(async move {
            let s = self
                .state()
                .ok_or_else(|| "the server is stopping".to_string())?;
            s.landing.dry_gates(origin).await
        })
    }

    fn start_reviewer<'a>(
        &'a self,
        group: Value,
        prompt: String,
        current: CurrentFn,
    ) -> Fut<'a, Result<Option<Value>, String>> {
        Box::pin(async move {
            let s = self
                .state()
                .ok_or_else(|| "the server is stopping".to_string())?;
            let repo_id = field(&group, "repoId");
            let repo = {
                let result = s.result.read().await;
                result.repos.iter().find(|r| r.id == repo_id).cloned()
            }
            .ok_or_else(|| "the group repo is no longer scanned".to_string())?;
            let raw = (s.config)()?.raw;
            let routing = Routing::from_config(&raw);
            let mut agent = resolve_agent(&routing, &repo.path, "flow", None, None).settings;
            if let Some(obj) = agent.as_object_mut() {
                obj.insert("yolo".into(), json!(false));
                obj.insert("extra".into(), json!(""));
            }
            let harness = str_at(&agent, "harness").unwrap_or("claude");
            if let Some(why) = crate::flows::harness_refusal(&s, &raw, harness, &repo.path) {
                return Err(why);
            }
            if let Some(hook) = self.reviewer_preflight.get() {
                hook(group.clone()).await;
            }
            if !current() {
                return Ok(None);
            }
            let mut spec = action_spec("compare").ok_or("compare action missing")?;
            spec.message = Some(prompt);
            let mut args = StartArgs::new(repo, "compare", spec, &field(&group, "note"), agent);
            args.extras = StartExtras {
                group: Some(field(&group, "id")),
                priority: Some("low".into()),
                ..Default::default()
            };
            let run = s.runs.runner.start(args).map_err(|e| e.message())?;
            serde_json::to_value(run)
                .map(Some)
                .map_err(|e| e.to_string())
        })
    }

    fn stop_reviewer<'a>(&'a self, id: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            let Some(s) = self.state() else { return };
            s.runs.runner.stop_and_wait(id).await;
            let _ = s.runs.runner.dismiss(id);
        })
    }

    fn drop_member<'a>(&'a self, origin: &'a str, why: &'a str) -> Fut<'a, Result<(), String>> {
        Box::pin(async move {
            let s = self
                .state()
                .ok_or_else(|| "the server is stopping".to_string())?;
            s.landing
                .drop_branch(origin, Some(why))
                .await
                .map_err(|e| e.message)
        })
    }

    fn open_pr<'a>(&'a self, origin: &'a str) -> Fut<'a, Result<(), String>> {
        Box::pin(async move {
            let s = self
                .state()
                .ok_or_else(|| "the server is stopping".to_string())?;
            crate::prs::open_pr(&s, origin, false)
                .await
                .map(|_| ())
                .map_err(|(_, why)| why)
        })
    }

    fn land<'a>(&'a self, origin: &'a str) -> Fut<'a, Result<(), String>> {
        Box::pin(async move {
            let s = self
                .state()
                .ok_or_else(|| "the server is stopping".to_string())?;
            s.landing
                .land(origin, None, false)
                .await
                .map(|_| ())
                .map_err(|e| e.message)
        })
    }

    fn landing_info(&self) -> Value {
        self.state()
            .map(|s| s.landing.info())
            .unwrap_or_else(|| json!({ "runs": [], "entries": [], "orphans": [] }))
    }
}

pub fn new_hub(config_dir: &str, me: Me) -> (Arc<GroupHub>, Arc<ServerGroupDeps>) {
    let deps = Arc::new(ServerGroupDeps::new(me));
    let hub = GroupHub::new(deps.clone(), join(config_dir, "landing/groups"));
    (hub, deps)
}

async fn route(State(s): State<Arc<AppState>>, method: Method, uri: Uri, body: Bytes) -> Response {
    match s.groups.handle(&method, uri.path(), &body).await {
        Ok((status, v)) => (
            StatusCode::from_u16(status).unwrap_or(StatusCode::OK),
            Json(jsjson::to_js(&v)),
        )
            .into_response(),
        Err(Some((status, v))) => (
            StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(jsjson::to_js(&v)),
        )
            .into_response(),
        Err(None) => not_ported(method, uri).await,
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/groups", any(route))
        .route("/api/groups/", any(route))
        .route("/api/groups/{*rest}", any(route))
}

#[cfg(test)]
mod tests;
