//! `src/core/incubator.ts`: one sprout per new project, carried from intake
//! through clarify and on, one workflow at a time through the flows. It
//! never runs an agent itself. The record files, the seed, the scan, the
//! vault, the speech model, the deploy and the seed's source are all
//! dependencies, so the tests run it with fakes and the server wires the
//! real ones.
//!
//! How the TypeScript's single thread is kept. Everything the class does
//! between two awaits is one section: the state sits behind one mutex, a
//! section holds it and never across an await, and what TypeScript starts
//! and awaits later (`changed`, `park`, a retro's failure) is split into
//! the half that runs in the section and the half that is awaited. A
//! sprout is a JSON object held under a handle, so "the same object" is
//! the handle and `gone` is the id naming another handle or none. A flow
//! is a snapshot here, never a live object: where TypeScript reads the
//! object `start` handed back, this reads the flow again by id.
//!
//! `on_flow` may be called with the flow engine's own lock held, from
//! inside `stop` or `resume` called by a section, or from another thread.
//! It takes the state only when it is free. Otherwise the flow waits in a
//! queue the section holding the state empties, after its own calls into
//! the flows and when it ends. The callbacks `on_change`, `on_gone`,
//! `on_waiting`, `isolation`, `fail_hint`, `now`, `new_id` and `log` run
//! inside a section, so none of them may call back into the incubator
//! (`waiting` alone is safe: it reads its own lock).
//!
//! A record keeps the key order JavaScript gives it: a key assigned again
//! stays where it was, a deleted key leaves in place (`shift_remove`) and
//! comes back at the end.

use crate::js::{field, list_at, str_at, truthy_at};
use crate::retro::{Advice, KnownAdvice};
use crate::seedsource::{ExtendTarget, RebuildSpec, SproutWork};
use crate::shipper::{BranchPush, NameClaim};
use crate::sprout::is_sprout_id;
use crate::types::Repo;
use crate::vault::{NoteOwner, NotePut};
use futures_util::FutureExt;
use futures_util::future::Shared;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::ops::{Deref, DerefMut};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

mod change;
mod intake;
pub mod real;
mod stages;
#[cfg(test)]
mod tests;

pub type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;
type Chain = Shared<BoxFut<()>>;

/// How long a stage's run may wait on a permission or a question before
/// its project parks with the reason. No one watches a stage, so a prompt
/// it raised can wait unseen while the project holds its slot.
pub const STAGE_WAIT_MAX: f64 = 30.0 * 60_000.0;

/// the park reason's start when the seed's HEAD is not the one accepted
pub(crate) const SEED_MOVED: &str = "the seed moved after the build was accepted";

/// `IncubatorError`: a refusal a route answers with its status. `status`
/// 0 is a plain error thrown through the incubator (a failed write), which
/// the route answers as any other thrown error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncubatorError {
    pub status: u16,
    pub message: String,
}

impl IncubatorError {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    /// a plain `Error`, not an `IncubatorError`
    pub fn threw(message: impl Into<String>) -> Self {
        Self::new(0, message)
    }
}

impl std::fmt::Display for IncubatorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// `IntakeFile`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntakeFile {
    pub label: String,
    pub media_type: String,
    pub data: Vec<u8>,
}

/// `Intake`: what a project starts from, or more of it later.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Intake {
    pub text: String,
    pub urls: Vec<String>,
    pub files: Vec<IntakeFile>,
    /// a repo url to clone into the seed; only when a project starts
    pub repo: Option<String>,
    pub via: String,
}

/// `IncubatorStore`: the record files. `save` takes the record as it is at
/// the call, as the TypeScript store serializes it then. `write_input`
/// refuses a name already taken with Bun's own words, which start
/// `EEXIST:`.
pub trait IncubatorStore: Send + Sync {
    fn list(&self) -> BoxFut<Result<Vec<Value>, String>>;
    fn save(&self, s: &Value) -> BoxFut<Result<(), String>>;
    fn write_input(&self, id: &str, name: &str, data: Vec<u8>) -> BoxFut<Result<(), String>>;
    /// an input taken back, when what it was written for failed
    fn remove_input(&self, id: &str, name: &str) -> BoxFut<Result<(), String>>;
    fn read_input(&self, id: &str, name: &str) -> BoxFut<Result<Vec<u8>, String>>;
    fn inputs_dir(&self, id: &str) -> String;
    fn write_index(&self, id: &str, text: &str) -> BoxFut<Result<(), String>>;
    /// the answers given inside stages' runs, kept apart from the inputs
    fn read_run_answers(&self, id: &str) -> BoxFut<Result<Vec<Value>, String>>;
    fn write_run_answers(&self, id: &str, records: Vec<Value>) -> BoxFut<Result<(), String>>;
    fn dismiss(&self, id: &str) -> BoxFut<Result<(), String>>;
}

/// `IncubatorSeeds`: a seed repo's files and commits.
pub trait IncubatorSeeds: Send + Sync {
    /// a new seed repo with these files in its first commit; a repo url
    /// clones it. `id` is the sprout's, which keys the folder it is built in.
    fn make(
        &self,
        path: &str,
        files: Vec<(String, String)>,
        clone: Option<String>,
        id: &str,
    ) -> BoxFut<Result<(), String>>;
    /// a plain file the agent wrote, or None; an error on a symlink
    fn read(&self, path: &str, rel: &str) -> BoxFut<Result<Option<String>, String>>;
    fn write(&self, path: &str, rel: &str, text: &str) -> BoxFut<Result<(), String>>;
    /// a file the agent writes, gone; nothing there is fine
    fn remove(&self, path: &str, rel: &str) -> BoxFut<Result<(), String>>;
    /// the named files only, as canopy; the seed's HEAD after, when known
    fn commit(
        &self,
        path: &str,
        rels: Vec<String>,
        message: &str,
    ) -> BoxFut<Result<Option<String>, String>>;
    /// the seed's HEAD commit, with nothing committed
    fn head_of(&self, path: &str) -> BoxFut<Result<String, String>>;
    fn exists(&self, path: &str) -> bool;
}

/// `IncubatorFlows`: the flow engine as the incubator drives it. A flow is
/// its JSON object.
pub trait IncubatorFlows: Send + Sync {
    fn start(&self, repo: Repo, workflow: Value, note: String) -> BoxFut<Result<Value, String>>;
    fn get(&self, id: &str) -> Option<Value>;
    fn resume(&self, id: &str, choice: &str) -> Result<Value, String>;
    fn stop(&self, id: &str) -> Result<Value, String>;
}

/// `NoteSink`: the vault.
pub trait NoteSink: Send + Sync {
    /// the whole note, at `path` unless another's note holds it (then at
    /// `owner.elsewhere`); answers where it went and the revision to
    /// replace next, None when queued
    fn put(
        &self,
        path: String,
        text: String,
        rev: Option<String>,
        owner: NoteOwner,
    ) -> BoxFut<Result<NotePut, String>>;
    /// a line at the end; `head` starts a note that is not there yet
    fn append(&self, path: String, line: String, head: String) -> BoxFut<Result<(), String>>;
}

/// `Transcriber`: the speech model, by a clip's bytes, name and type.
/// A workflow by name; an error is the lookup itself failing.
pub type WorkflowFn = Arc<dyn Fn(String) -> BoxFut<Result<Option<Value>, String>> + Send + Sync>;
/// What to do about a stage flow's error, or None for one it has no word on.
pub type FailHint = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
/// Told the reason queued sprouts wait, each time it changes.
pub type OnWaiting = Arc<dyn Fn(Option<&str>) + Send + Sync>;
pub type Transcriber =
    Arc<dyn Fn(Vec<u8>, String, String) -> BoxFut<Result<String, String>> + Send + Sync>;

/// `StageShare`: what a stage reads, copied under the seeds dir's `.shared`.
pub trait StageShare: Send + Sync {
    fn inputs(&self, seeds: &str, sprout_id: &str, from: &str) -> BoxFut<Result<String, String>>;
    fn workspace(&self, seeds: &str, root: &str, sprout_id: &str)
    -> BoxFut<Result<String, String>>;
    /// the record a retro reads; answers the file's path
    fn record(&self, seeds: &str, sprout_id: &str, json: &str) -> BoxFut<Result<String, String>>;
    fn forget(&self, seeds: &str, sprout_id: &str) -> BoxFut<Result<(), String>>;
}

/// the real copies (`REAL_SHARE`, stageshare.rs)
pub struct RealShare;

impl StageShare for RealShare {
    fn inputs(&self, seeds: &str, sprout_id: &str, from: &str) -> BoxFut<Result<String, String>> {
        let (seeds, id, from) = (seeds.to_string(), sprout_id.to_string(), from.to_string());
        Box::pin(async move { crate::stageshare::share_inputs(&seeds, &id, &from).await })
    }
    fn workspace(
        &self,
        seeds: &str,
        root: &str,
        sprout_id: &str,
    ) -> BoxFut<Result<String, String>> {
        let (seeds, root, id) = (seeds.to_string(), root.to_string(), sprout_id.to_string());
        Box::pin(async move { crate::stageshare::share_workspace(&seeds, &root, &id, None).await })
    }
    fn record(&self, seeds: &str, sprout_id: &str, json: &str) -> BoxFut<Result<String, String>> {
        let (seeds, id, json) = (seeds.to_string(), sprout_id.to_string(), json.to_string());
        Box::pin(async move { crate::stageshare::share_record(&seeds, &id, &json).await })
    }
    fn forget(&self, seeds: &str, sprout_id: &str) -> BoxFut<Result<(), String>> {
        let (seeds, id) = (seeds.to_string(), sprout_id.to_string());
        Box::pin(async move { crate::stageshare::unshare(&seeds, &id).await })
    }
}

/// `AdviceSink`: where a retro's advice goes, the improvements list.
pub trait AdviceSink: Send + Sync {
    /// the keys already on the list, most repeated first, for the retro to reuse
    fn known(&self) -> BoxFut<Result<Vec<KnownAdvice>, String>>;
    fn fold(&self, advice: Vec<Advice>, id: &str, title: &str) -> BoxFut<Result<(), String>>;
}

/// One seed as a ship sends it (`ShipBundle`), with what a ship does with
/// it: the push and the deploy send this one commit.
pub trait ShipLoad: Send + Sync {
    fn head(&self) -> String;
    fn push(&self, repo: String) -> BoxFut<Result<(), String>>;
    fn firebase_deploy(&self, project: String) -> BoxFut<Result<(), String>>;
    /// the address the deploy answered
    fn deploy(&self, project: String) -> BoxFut<Result<String, String>>;
    /// `Omit<HandOffReview, "at" | "approved">` as its JSON
    fn branch_review(&self, to: BranchPush) -> BoxFut<Result<Value, String>>;
    /// the branch pushed
    fn push_branch(&self, to: BranchPush) -> BoxFut<Result<String, String>>;
    fn done(&self) -> BoxFut<Result<(), String>>;
}

/// The `Shipper` as the incubator calls it: canopy's own deploy.
pub trait IncubatorShip: Send + Sync {
    /// why this backend cannot deploy to `host`, or None
    fn ready(&self, host: &str) -> Option<String>;
    fn create_repo(
        &self,
        slug: String,
        title: String,
        claim: NameClaim,
    ) -> BoxFut<Result<String, String>>;
    fn project(
        &self,
        slug: String,
        seed_path: String,
        claim: NameClaim,
    ) -> BoxFut<Result<String, String>>;
    fn bundle(&self, seed_path: String) -> BoxFut<Result<Arc<dyn ShipLoad>, String>>;
    fn firebase_project(&self, id: String) -> BoxFut<Result<(), String>>;
    fn firebase_database(&self, project: String) -> BoxFut<Result<(), String>>;
    fn firebase_app(&self, project: String, name: String) -> BoxFut<Result<String, String>>;
    fn firebase_env(
        &self,
        project: String,
        app: String,
        vercel_project: String,
    ) -> BoxFut<Result<(), String>>;
}

/// The `SeedSource` as the incubator calls it: where a renovate or extend
/// seed comes from.
pub trait IncubatorSource: Send + Sync {
    fn extend_target(&self, target: String) -> BoxFut<Result<ExtendTarget, String>>;
    fn upstream_license(&self, url: String) -> BoxFut<Result<Option<String>, String>>;
    fn rebuild(&self, spec: RebuildSpec) -> BoxFut<Result<SproutWork, String>>;
}

/// `IncubatorDeps`.
pub struct IncubatorDeps {
    /// the launch root; seeds go under `<root>/_incubator/`
    pub root: String,
    pub store: Arc<dyn IncubatorStore>,
    pub seeds: Arc<dyn IncubatorSeeds>,
    pub flows: Arc<dyn IncubatorFlows>,
    /// a workflow by name, from the bundled and the user's own only; an
    /// error is the lookup itself failing, which parks the stage that asked
    pub workflow: WorkflowFn,
    /// rescans the launch root, so a new seed is a repo
    pub rescan: Arc<dyn Fn() -> BoxFut<Result<(), String>> + Send + Sync>,
    /// a repo in the scan by id
    pub repo: Arc<dyn Fn(String) -> BoxFut<Option<Repo>> + Send + Sync>,
    pub transcribe: Option<Transcriber>,
    pub notes: Option<Arc<dyn NoteSink>>,
    /// canopy's own deploy; None when this backend has none
    pub ship: Option<Arc<dyn IncubatorShip>>,
    /// where a renovate or extend seed comes from; None when this backend has none
    pub source: Option<Arc<dyn IncubatorSource>>,
    /// the improvements list a retro's advice folds into; none keeps no list
    pub advice: Option<Arc<dyn AdviceSink>>,
    pub on_change: Arc<dyn Fn(&Value) + Send + Sync>,
    pub on_gone: Arc<dyn Fn(&str) + Send + Sync>,
    /// false keeps every sprout queued: the server tests drive the routes with no agent
    pub autostart: bool,
    /// Why no stage may start now (the stage runner is away, or stages are
    /// not set up to run anywhere), or None to go.
    pub isolation: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    /// What to do about a stage flow's error, in a sentence the park
    /// carries after the error itself, or None for an error it has no word on.
    pub fail_hint: Option<FailHint>,
    /// True when every stage runs behind the stage runner's fence: a build
    /// stage's steps then run any command without asking (`with_shell`).
    pub shell: bool,
    /// copies a stage reads; `RealShare` unless a test hands its own
    pub share: Arc<dyn StageShare>,
    /// the reason queued sprouts wait, each time it changes (`waiting`)
    pub on_waiting: Option<OnWaiting>,
    pub now: Arc<dyn Fn() -> f64 + Send + Sync>,
    pub new_id: Arc<dyn Fn() -> String + Send + Sync>,
    /// a whole line, `incubator: ` and all
    pub log: Arc<dyn Fn(&str) + Send + Sync>,
}

/// `incubatorWorkflow()`: a stage's workflow by name, from the bundled and
/// the user's own sources only. A seed's own `.canopy/workflows/` (a cloned
/// repo could ship one whose check runs a shell command) never replaces a
/// stage.
pub fn incubator_workflow(bundled: &str, config_dir: &str, name: &str) -> Option<Value> {
    let entries = crate::workflows::load_workflows(bundled, config_dir, None);
    crate::workflows::find_workflow(&entries, name).cloned()
}

/// `newSproutId()`: `sp_` and twelve hex digits.
pub fn new_sprout_id() -> String {
    let hex: String = crate::js::random_uuid().replace('-', "");
    format!("sp_{}", &hex[..12])
}

/* ---------- a record's fields, as JavaScript sets and deletes them ---------- */

pub(crate) fn om(v: &mut Value) -> &mut Map<String, Value> {
    if !v.is_object() {
        *v = Value::Object(Map::new());
    }
    match v {
        Value::Object(m) => m,
        _ => unreachable!(),
    }
}

/// `o[k] = val`: in place when the key is there, else at the end
pub(crate) fn set(v: &mut Value, k: &str, val: impl Into<Value>) {
    om(v).insert(k.to_string(), val.into());
}

/// `delete o[k]`, the keys after it moving up
pub(crate) fn del(v: &mut Value, k: &str) {
    om(v).shift_remove(k);
}

pub(crate) fn text(v: &Value, k: &str) -> String {
    str_at(v, k).unwrap_or("").to_string()
}

/// `s.flows.at(-1)` with its index
pub(crate) fn last_flow(s: &Value) -> Option<(usize, &Value)> {
    let flows = list_at(s, "flows");
    flows.last().map(|e| (flows.len() - 1, e))
}

/// a flow moved when its status or its step did (`seenKey`)
pub(crate) fn seen_key(f: &Value) -> String {
    format!("{}:{}", field(f, "status"), field(f, "current"))
}

pub(crate) fn flow_active(f: &Value) -> bool {
    matches!(str_at(f, "status"), Some("working" | "waiting" | "gated"))
}

/* ---------- the state, and a section of it ---------- */

struct Cell {
    s: Value,
    alive: Arc<()>,
}

/// One sprout object, wherever the list has it: what TypeScript holds as
/// `s` across its awaits.
#[derive(Clone)]
pub(crate) struct H {
    pub(crate) id: Arc<str>,
    key: u64,
    _alive: Arc<()>,
}

#[derive(Default)]
pub(crate) struct State {
    /// `sprouts`, in the order a `Map` keeps: the id and its object's key
    ids: Vec<(String, u64)>,
    all: HashMap<u64, Cell>,
    next_key: u64,
    /// how many times each sprout's `retro` was replaced or dropped, which
    /// stands for "the same retro object"
    retro_gen: HashMap<u64, u64>,
    /// each owned flow's last status, so a broadcast that changes nothing is no transition
    pub(crate) seen: HashMap<String, String>,
    /// when each running retro's flow began waiting on a prompt, for the backstop
    pub(crate) retro_waiting: HashMap<String, f64>,
    /// when each stage flow began waiting on a prompt, in the order they began
    pub(crate) stage_waiting: Vec<(String, f64)>,
    /// each sprout's vault writes, one after another
    pub(crate) note_chain: HashMap<String, Chain>,
    /// each sprout's slow work, one after another
    pub(crate) work_chain: HashMap<String, Chain>,
    /// what lets a sprout's slow work go on without a seed commit it waits on
    pub(crate) let_go: HashMap<String, tokio::sync::oneshot::Sender<()>>,
    /// how many pieces of slow work each sprout has waiting
    pub(crate) busy: HashMap<String, usize>,
    /// slugs claimed by an intake still writing its inputs
    pub(crate) reserved: HashSet<String>,
    /// a repo url as the user gave it, token and all, until the clone
    pub(crate) clone_from: HashMap<String, String>,
}

impl State {
    /// a new sprout object, on no list yet
    pub(crate) fn alloc(&mut self, s: Value) -> H {
        self.next_key += 1;
        let alive = Arc::new(());
        let id: Arc<str> = Arc::from(str_at(&s, "id").unwrap_or(""));
        self.all.insert(
            self.next_key,
            Cell {
                s,
                alive: alive.clone(),
            },
        );
        H {
            id,
            key: self.next_key,
            _alive: alive,
        }
    }

    /// `sprouts.set(id, s)`
    pub(crate) fn enlist(&mut self, h: &H) {
        match self.ids.iter_mut().find(|(id, _)| **id == *h.id) {
            Some(slot) => slot.1 = h.key,
            None => self.ids.push((h.id.to_string(), h.key)),
        }
    }

    /// `sprouts.delete(id)`
    pub(crate) fn unlist(&mut self, id: &str) {
        self.ids.retain(|(x, _)| x != id);
    }

    fn handle_of(&self, key: u64) -> Option<H> {
        let cell = self.all.get(&key)?;
        Some(H {
            id: Arc::from(str_at(&cell.s, "id").unwrap_or("")),
            key,
            _alive: cell.alive.clone(),
        })
    }

    /// `sprouts.get(id)`
    pub(crate) fn handle(&self, id: &str) -> Option<H> {
        let key = self.ids.iter().find(|(x, _)| x == id)?.1;
        self.handle_of(key)
    }

    pub(crate) fn sp(&mut self, h: &H) -> &mut Value {
        &mut self
            .all
            .get_mut(&h.key)
            .expect("a sprout its handle names is kept")
            .s
    }

    pub(crate) fn at(&self, h: &H) -> &Value {
        &self
            .all
            .get(&h.key)
            .expect("a sprout its handle names is kept")
            .s
    }

    /// off the list: dismissed, so nothing writes its record again
    pub(crate) fn gone(&self, h: &H) -> bool {
        self.ids.iter().find(|(id, _)| **id == *h.id).map(|x| x.1) != Some(h.key)
    }

    /// `sprouts.values()`
    pub(crate) fn handles(&self) -> Vec<H> {
        self.ids
            .iter()
            .filter_map(|(_, key)| self.handle_of(*key))
            .collect()
    }

    /// `list()`: newest first, sprouts made in the same millisecond in the
    /// order they came
    pub(crate) fn listed(&self) -> Vec<H> {
        let mut hs = self.handles();
        hs.sort_by(|a, b| {
            let (x, y) = (created(self.at(a)), created(self.at(b)));
            y.partial_cmp(&x).unwrap_or(std::cmp::Ordering::Equal)
        });
        hs
    }

    pub(crate) fn owner_of(&self, flow_id: &str) -> Option<H> {
        self.handles().into_iter().find(|h| {
            let s = self.at(h);
            list_at(s, "flows")
                .iter()
                .any(|f| str_at(f, "flowId") == Some(flow_id))
                || s.get("retro").and_then(|r| str_at(r, "flowId")) == Some(flow_id)
        })
    }

    /// which `retro` object the sprout holds now
    pub(crate) fn retro_id(&self, h: &H) -> u64 {
        self.retro_gen.get(&h.key).copied().unwrap_or(0)
    }

    /// `s.retro = r`, a new object
    pub(crate) fn retro_new(&mut self, h: &H, r: Value) {
        *self.retro_gen.entry(h.key).or_insert(0) += 1;
        set(self.sp(h), "retro", r);
    }

    /// `delete s.retro`
    pub(crate) fn retro_drop(&mut self, h: &H) {
        *self.retro_gen.entry(h.key).or_insert(0) += 1;
        del(self.sp(h), "retro");
    }

    /// drops the objects no list and no work holds any more
    fn sweep(&mut self) {
        let listed: HashSet<u64> = self.ids.iter().map(|x| x.1).collect();
        self.all
            .retain(|key, cell| listed.contains(key) || Arc::strong_count(&cell.alive) > 1);
        let all = &self.all;
        self.retro_gen.retain(|key, _| all.contains_key(key));
    }
}

fn created(s: &Value) -> f64 {
    crate::js::num_at(s, "createdAt").unwrap_or(0.0)
}

/// The state held for one stretch between awaits. When it ends, the flows
/// that moved meanwhile are taken in.
pub(crate) struct Sect<'a> {
    inc: &'a Incubator,
    g: Option<MutexGuard<'a, State>>,
}

impl Deref for Sect<'_> {
    type Target = State;
    fn deref(&self) -> &State {
        self.g
            .as_ref()
            .expect("a section holds the state until it ends")
    }
}

impl DerefMut for Sect<'_> {
    fn deref_mut(&mut self) -> &mut State {
        self.g
            .as_mut()
            .expect("a section holds the state until it ends")
    }
}

impl Drop for Sect<'_> {
    fn drop(&mut self) {
        loop {
            if let Some(g) = self.g.as_mut() {
                self.inc.drain(g);
            }
            self.g = None;
            if self.inc.queue().is_empty() {
                break;
            }
            // a flow came in between the last look and the unlock
            match self.inc.0.st.try_lock() {
                Ok(g) => self.g = Some(g),
                Err(TryLockError::Poisoned(e)) => self.g = Some(e.into_inner()),
                Err(TryLockError::WouldBlock) => break,
            }
        }
    }
}

struct Inner {
    deps: IncubatorDeps,
    st: Mutex<State>,
    /// flows that moved while a section held the state
    events: Mutex<VecDeque<Value>>,
    /// why the last pump held a queued stage back, or None
    held: Mutex<Option<String>>,
    detached: AtomicBool,
    /// background work, for `idle`
    pending: AtomicUsize,
    quiet: tokio::sync::Notify,
    rt: tokio::runtime::Handle,
}

/// `Incubator`. A clone is the same incubator.
#[derive(Clone)]
pub struct Incubator(Arc<Inner>);

struct Tracked(Incubator);

impl Drop for Tracked {
    fn drop(&mut self) {
        if self.0.0.pending.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.0.0.quiet.notify_waiters();
        }
    }
}

impl Incubator {
    /// Made inside a tokio runtime, which runs its background work.
    pub fn new(deps: IncubatorDeps) -> Self {
        Self(Arc::new(Inner {
            deps,
            st: Mutex::new(State::default()),
            events: Mutex::new(VecDeque::new()),
            held: Mutex::new(None),
            detached: AtomicBool::new(false),
            pending: AtomicUsize::new(0),
            quiet: tokio::sync::Notify::new(),
            rt: tokio::runtime::Handle::current(),
        }))
    }

    pub(crate) fn deps(&self) -> &IncubatorDeps {
        &self.0.deps
    }

    fn queue(&self) -> MutexGuard<'_, VecDeque<Value>> {
        self.0.events.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// the state, for one stretch with no await in it
    pub(crate) fn lock(&self) -> Sect<'_> {
        let g = self.0.st.lock().unwrap_or_else(|e| e.into_inner());
        let mut sect = Sect {
            inc: self,
            g: Some(g),
        };
        self.drain(&mut sect);
        sect
    }

    /// takes in the flows that moved while the state was held
    pub(crate) fn drain(&self, st: &mut State) {
        loop {
            let next = self.queue().pop_front();
            let Some(flow) = next else { break };
            self.flow_event(st, &flow);
        }
    }

    /// why queued sprouts wait for their next stage, or None when none does
    pub fn waiting(&self) -> Option<String> {
        self.0
            .held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn set_held(&self, held: Option<String>) -> bool {
        let mut cur = self.0.held.lock().unwrap_or_else(|e| e.into_inner());
        if *cur == held {
            return false;
        }
        *cur = held;
        true
    }

    /// whether the queue starts what it holds; false on a server told to keep every sprout queued
    pub fn starts(&self) -> bool {
        self.0.deps.autostart
    }

    pub(crate) fn now(&self) -> f64 {
        (self.0.deps.now)()
    }

    pub(crate) fn log(&self, line: &str) {
        (self.0.deps.log)(&format!("incubator: {line}"));
    }

    pub(crate) fn detached(&self) -> bool {
        self.0.detached.load(Ordering::SeqCst)
    }

    /// before the server stops every flow: nothing after this is saved or acted on
    pub fn detach(&self) {
        self.0.detached.store(true, Ordering::SeqCst);
    }

    /// background work, counted for `idle`
    pub(crate) fn track<F>(&self, work: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.0.pending.fetch_add(1, Ordering::SeqCst);
        let done = Tracked(self.clone());
        self.0.rt.spawn(async move {
            let _done = done;
            work.await;
        });
    }

    /// The sprout's slow work, after what is already waiting; the queue
    /// moves once it is done. Called inside a section, so the sprout is
    /// busy before anything awaits.
    pub(crate) fn serial<F>(&self, st: &mut State, h: &H, work: F)
    where
        F: Future<Output = Result<(), String>> + Send + 'static,
    {
        let id = h.id.to_string();
        *st.busy.entry(id.clone()).or_insert(0) += 1;
        let prev = st.work_chain.get(&id).cloned();
        let slug = text(st.at(h), "slug");
        let me = self.clone();
        let key = id.clone();
        let next: Chain = (Box::pin(async move {
            if let Some(prev) = prev {
                prev.await;
            }
            if let Err(err) = work.await {
                me.log(&format!("{slug}: {err}"));
            }
            let mut sect = me.lock();
            match sect.busy.get(&key).copied().unwrap_or(1) - 1 {
                0 => {
                    sect.busy.remove(&key);
                }
                left => {
                    sect.busy.insert(key.clone(), left);
                }
            }
            me.pump_in(&mut sect);
        }) as BoxFut<()>)
            .shared();
        st.work_chain.insert(id, next.clone());
        self.track(next);
    }

    /// Waits, in the sprout's slow work, for a commit in its seed. Such a
    /// commit can wait long for the stages to go quiet, and a dismiss must
    /// not wait behind it: a dismiss lets go of the wait, and one that
    /// starts after the dismiss is not waited for at all. The commit itself
    /// goes on and lands in the seed, which a dismiss keeps.
    pub(crate) async fn seed_commit<F>(&self, h: &H, commit: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
        self.track(async move {
            commit.await;
            let _ = done_tx.send(());
        });
        let go_rx = {
            let mut sect = self.lock();
            if sect.gone(h) {
                return;
            }
            let (tx, rx) = tokio::sync::oneshot::channel::<()>();
            sect.let_go.insert(h.id.to_string(), tx);
            rx
        };
        tokio::select! {
            _ = done_rx => {}
            _ = go_rx => {}
        }
        self.lock().let_go.remove(&*h.id);
    }

    /// resolves once the background work started so far has settled; tests
    pub async fn idle(&self) {
        for _ in 0..100 {
            tokio::task::yield_now().await;
            if self.0.pending.load(Ordering::SeqCst) == 0 {
                return;
            }
            loop {
                let quiet = self.0.quiet.notified();
                tokio::pin!(quiet);
                quiet.as_mut().enable();
                if self.0.pending.load(Ordering::SeqCst) == 0 {
                    break;
                }
                quiet.await;
            }
        }
    }

    /// every sprout, newest first
    pub fn list(&self) -> Vec<Value> {
        let sect = self.lock();
        sect.listed().iter().map(|h| sect.at(h).clone()).collect()
    }

    pub fn get(&self, id: &str) -> Option<Value> {
        let sect = self.lock();
        sect.handle(id).map(|h| sect.at(&h).clone())
    }

    pub fn owns_flow(&self, flow_id: &str) -> bool {
        self.lock().owner_of(flow_id).is_some()
    }

    /// `need()`: the sprout by id, or the 404
    pub(crate) fn need(&self, st: &State, id: &str) -> Result<H, IncubatorError> {
        let h = if is_sprout_id(id) {
            st.handle(id)
        } else {
            None
        };
        h.ok_or_else(|| IncubatorError::new(404, "no such project"))
    }

    /// the current stage's flow while its outcome is not on record
    pub(crate) fn current_flow(&self, s: &Value) -> Option<Value> {
        let (_, entry) = last_flow(s)?;
        if truthy_at(entry, "outcome") {
            return None;
        }
        self.0.deps.flows.get(str_at(entry, "flowId")?)
    }

    /// stops a flow that is still going, and takes in what the stop said
    pub(crate) fn stop_flow(&self, st: &mut State, f: &Value) {
        if !flow_active(f) {
            return;
        }
        let id = text(f, "id");
        if let Err(err) = self.0.deps.flows.stop(&id) {
            self.log(&format!("could not stop flow {id}: {err}"));
        }
        self.drain(st);
    }

    /// Every flow broadcast; only an owned flow whose status moved is acted
    /// on. Safe to call with the flow engine's lock held.
    pub fn on_flow(&self, flow: &Value) {
        if self.detached() {
            return;
        }
        match self.0.st.try_lock() {
            Ok(g) => {
                let mut sect = Sect {
                    inc: self,
                    g: Some(g),
                };
                self.drain(&mut sect);
                self.flow_event(&mut sect, flow);
            }
            Err(TryLockError::Poisoned(e)) => {
                let mut sect = Sect {
                    inc: self,
                    g: Some(e.into_inner()),
                };
                self.flow_event(&mut sect, flow);
            }
            Err(TryLockError::WouldBlock) => {
                self.queue().push_back(flow.clone());
                // the section that held the state may have ended just now
                if let Ok(g) = self.0.st.try_lock() {
                    drop(Sect {
                        inc: self,
                        g: Some(g),
                    });
                }
            }
        }
    }

    /// `onFlow`'s own stretch: the flow's status taken in, and the work it
    /// brings started behind the section.
    fn flow_event(&self, st: &mut State, flow: &Value) {
        if self.detached() {
            return;
        }
        let id = text(flow, "id");
        let Some(h) = st.owner_of(&id) else { return };
        let key = seen_key(flow);
        if st.seen.get(&id) == Some(&key) {
            return;
        }
        st.seen.insert(id.clone(), key);
        let me = self.clone();
        let flow = flow.clone();
        let s = st.at(&h);
        if s.get("retro").and_then(|r| str_at(r, "flowId")) == Some(id.as_str()) {
            self.track(async move { me.retro_moved(h, flow).await });
            return;
        }
        // only the current stage, and only until its outcome is on record: a
        // restart that broadcasts an old, finished flow again changes nothing
        let Some((at, entry)) = last_flow(s) else {
            return;
        };
        if str_at(entry, "flowId") != Some(id.as_str()) || truthy_at(entry, "outcome") {
            return;
        }
        // out of the flows' callback before anything starts another flow
        self.track(async move { me.flow_moved(h, at, flow).await });
    }
}
