//! The landing queue's server half (FR-012, FR-013, `src/server/landing.ts`
//! with the landing routes of `src/server/index.ts`): the branch run
//! records, one loop per repo that lands queued entries one at a time (the
//! rebase, the gates one at a time, then the repo's scenarios, then the
//! fast-forward), the sort that decides what may join on its own, the
//! routes, and the `landing` frame. The model and its words are canopy-core's
//! `landing.rs`; the git is core's `worktree.rs`; the sort is core's
//! `review.rs`; the scenario pass is `scenarios.rs`.
//!
//! Records live under `<configDir>/landing/`: `runs/<id>.json` per branch
//! run, `queue/<repo key>.json` per repo and `notices.json`, each written
//! whole through a temp file and a rename as two-space JSON with no
//! newline after it, keys in the order the TypeScript's spreads give them,
//! one file's writes in the order they were asked for. The queue never
//! pushes.
//!
//! What the hub reaches outside itself goes through `LandingDeps`, the
//! TypeScript's `LandingDeps`, for the parts other hubs own: the runner (`run_active`, `start_fix`, `sides_in`,
//! `on_run` and `hand_over` calls into the hub), the PR watch (`open_pr`,
//! `pr_held`, `dropped`), best-of-N groups (`group_bulk_eligible`, `dry_gates`,
//! `drop` with a why), the live collisions (`collisions`, `working`), the
//! repo tasks (`stop_tree`, `tree_busy`), the work ledger (`work_note`,
//! `work_close`), the warm pool (`tree_removed`) and the capacity words
//! (`limited_words`). canopy-server's own (`ServerDeps`) reaches the
//! runner, the work ledger and the live collisions through `branches.rs`:
//! whether a run still goes (`run_going`, followed past a stall's resume),
//! the side questions in a folder, "fix it" and a follow-up's runs on the
//! branch, the collisions and each live run's touched set, the ledger's
//! lines, and the capacity words. The PR hub opens and holds a branch
//! that settles ready with openPr. Landing frames also reach
//! the trigger engine, the work ledger, the live collisions and the
//! capacity frame, as index.ts sends them.
//!
//! Only the server that keeps the records works the queue. The Bun server
//! keeps them while it holds the flows lock (`flows/owner.lock`), and with
//! it the flows, the work ledger, the PR watch, the groups and the trigger
//! events, all of which move landing records. canopy-server keeps them
//! (`keeps_records`, from `AppState::keep_flows` once the flows lock is
//! taken after the bind, in index.ts's order: the records read before the
//! flows come back, the queue worked after, before the trigger events are
//! taken back) only where `not_kept_why` finds the Bun server's other
//! keepers would leave the queue alone and no lock says another canopy
//! keeps them: no
//! flows lock, no record of a card's flow on a branch (flows.rs leaves
//! those on disk, and finds none while no coordinator is live; every other
//! flow, one with a loadout included, is canopy-server's own and hands its
//! branch over here), no group awaiting work or cleanup, no push
//! subscription, and a `notices.json` the Bun
//! server's start reads. A queued trigger event starts here as there.
//! The flows lock (`flowslock.rs`) is the server's, taken in `keep_flows`
//! for the trigger events, the flows, the work ledger and this queue alike;
//! `not_kept_why` stops at a lock another canopy holds. Where it does not
//! keep them, every landing route answers 503.
//!
//! The runner's changes reach `on_run`, the stall hub calls `record` and
//! `count_stall`, the capacity hub `held_starts`, `wake` and `fix`, and the
//! live collisions `remember_overlap`, `notice` and `republish`
//! (`branches.rs`); a done flow on a branch hands its branch over
//! (`hand_over`, flows.rs). What still waits on other parts: the PR watch
//! still needs `forget` after a merge and `dropped` to remove a watch; best-of-N groups call `dry_gates`, `land` and
//! `drop_branch` with a why and give `group_bulk_eligible`.
//!
//! The routes, kept or not:
//! - `GET /api/landing`: the hub's info with the adopted groups and live collisions.
//! - `GET /api/landing/diff?id=&path=`: one file of a run's sorted diff.
//! - `POST /api/landing/land`, `land-all`, `seen`, `drop`, `orphan`: in full.
//! - `POST /api/landing/fix` and `/api/landing/followup`: every refusal
//!   as the Bun server makes it, then the run on the branch, in the name
//!   of who asked (`branches::WHO`), or 500 naming a file the fix needs
//!   that will not read (a provider's settings file that is not JSON,
//!   under a loadout).
//! - any other method or path under `/api/landing`: the Bun server's 404.
//!
//! The hub also stops answering (500 on every route, naming why) once it
//! meets a gates, scenarios or review file that is not JSON, a record or
//! notices.json that will not read, or a trigger event whose start needs
//! a file that will not read (`triggerwork.rs`).
//!
//! Two smaller differences: a sort of a JavaScript or TypeScript change
//! asks `bun` (core's `review.rs`), and a backend without it cannot sort
//! one; and ties in the queue's order follow core's `locale_cmp`.

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use canopy_core::exec::{GitTimeout, git_with};
use canopy_core::fserr::bun_message;
use canopy_core::gates::{read_gates, touches_lockfile};
use canopy_core::js::{num, pretty, str_at, truthy_at};
use canopy_core::jsjson::{self, Unheld};
use canopy_core::landing::{
    FollowupHolds, LandError, LandEvent, MAX_NOTICES, QueueFlags, SCENARIO_GATE, add_notice,
    advance, can_land, enqueue, followup_refusal, hold_all, in_queue, land_anyway, land_word,
    next_entry, prune_landed, rejoins, restart_working, retry_waiting, review_word, score_gate,
    score_output, sent_back, tail, unqueue, working,
};
use canopy_core::pathx::{basename, join};
use canopy_core::review::{BunTranspile, Rules, Transpile, folds_case, read_rules, sort_branch};
use canopy_core::runtypes::is_run_active;
use canopy_core::scenario::{ScenarioSet, ScenarioSettings};
use canopy_core::touch::Touched;
use canopy_core::types::Repo;
use canopy_core::worktree::{
    FastForward, Rebase, TreeState, ahead_of, current_branch, default_branch, dirty_files, ff_main,
    list_run_tree_dirs, rebase_onto, remove_run_tree, repo_key, rev_of, tree_repo, tree_state,
};
use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};

use crate::app::AppState;
use crate::routes::cannot_answer;
use crate::scenarios::{
    CheckOutcome, EvidenceReader, ScenarioJudge, ScenarioPass, ScenarioRunner, read_scenario_set,
    read_scenario_settings, run_scenario_set, scenarios_root, set_dir_of,
};

/// `RETRY_EVERY`: how often entries waiting on a busy checkout look again.
pub const RETRY_EVERY: Duration = Duration::from_millis(30_000);

pub type Fut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// `FixHow`: who a "fix it" run goes as (FR-036); interactive when unsaid.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FixHow {
    pub priority: Option<String>,
}

/// `LandingDeps`: what the hub reaches outside itself. Every method with a
/// body answers what a backend that holds none of that thing answers.
pub trait LandingDeps: Send + Sync + 'static {
    /// the info changed: send the `landing` frame (the server lays the
    /// groups on)
    fn broadcast(&self, info: Value);
    fn groups(&self) -> Option<Vec<Value>> {
        Some(Vec::new())
    }
    /// a run worktree was removed: the warm pool refills
    fn tree_removed(&self, _repo_path: &str) {}
    /// ends what runs in a worktree before its folder goes; the lines say
    /// what it did
    fn stop_tree<'a>(&'a self, _dir: &'a str) -> Fut<'a, Result<Vec<String>, String>> {
        Box::pin(async { Ok(vec![]) })
    }
    /// whether something still runs in a folder, which refuses its removal
    fn tree_busy<'a>(&'a self, _dir: &'a str) -> Fut<'a, bool> {
        Box::pin(async { false })
    }
    /// how many side questions still go in a folder (FR-077)
    fn sides_in(&self, _dir: &str) -> usize {
        0
    }
    /// the scan's repo by id
    fn repo<'a>(&'a self, id: &'a str) -> Fut<'a, Option<Repo>>;
    /// the scan's repo by its absolute path, or by its real path
    fn repo_by_path<'a>(&'a self, path: &'a str) -> Fut<'a, Option<Repo>>;
    /// runs one shell line in a folder (`runGate`)
    fn check<'a>(&'a self, cwd: &'a str, line: &'a str) -> Fut<'a, CheckOutcome>;
    /// starts a "fix it" run on a sent-back branch; the run, or the refusal
    fn start_fix<'a>(
        &'a self,
        rec: &'a Value,
        entry: &'a Value,
        how: FixHow,
    ) -> Fut<'a, Result<Value, LandError>>;
    /// whether a run is still going, by id
    fn run_active(&self, _id: &str) -> bool {
        false
    }
    /// sorts a branch run's diff; None for `sortRun`
    fn sort<'a>(&'a self, _rec: &'a Value, _now: f64) -> Option<Fut<'a, Result<Value, String>>> {
        None
    }
    /// a run whose pre-flight said "open a PR" settled ready (FR-011)
    fn open_pr<'a>(&'a self, _id: &'a str) -> Fut<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    /// a branch was dropped with its worktree: its PR watch goes too
    fn dropped(&self, _id: &str) {}
    /// whether a PR watch still holds the branch
    fn pr_held(&self, _id: &str) -> bool {
        false
    }
    /// the work ledger's line on an item (FR-037)
    fn work_note(&self, _id: &str, _text: &str) {}
    /// the work ledger's close of an item
    fn work_close(&self, _id: &str, _state: &str, _text: &str) {}
    /// whether bulk landing may take a grouped record
    fn group_bulk_eligible(&self, _rec: &Value) -> bool {
        false
    }
    /// the live collisions (FR-040)
    fn collisions(&self) -> Vec<Value> {
        vec![]
    }
    /// the touched sets of a repo's live runs
    fn working(&self, _repo_id: &str) -> Vec<Touched> {
        vec![]
    }
    /// runs one scenario line in a worktree
    fn scenario(&self) -> &dyn ScenarioRunner;
    /// the scenario judge, None without a gateway key
    fn judge(&self) -> Option<&dyn ScenarioJudge> {
        None
    }
    /// reads a judge's evidence; None for `read_evidence`
    fn evidence(&self) -> Option<&dyn EvidenceReader> {
        None
    }
    /// `limitedWords()` for a fix that stopped at the plan's usage limit
    fn limited_words(&self, _limited: Option<&Value>, _now: f64) -> String {
        "waiting for capacity".into()
    }
    /// `branchBusy()`: whether a writer works on the branch, or is about to
    fn branch_busy(&self, _origin: &str) -> bool {
        false
    }
    /// whether a stopped flow is kept on the branch
    fn flow_stopped(&self, _origin: &str) -> bool {
        false
    }
    /// a follow-up's run on a branch, past its refusals, with Eric's words
    /// (or none, to resume); the run, or the refusal
    fn follow_up<'a>(
        &'a self,
        _rec: &'a Value,
        _said: &'a str,
    ) -> Fut<'a, Result<Value, LandError>> {
        Box::pin(async {
            Err(LandError::with(
                "this server cannot carry a landing record on",
                501,
            ))
        })
    }
}

/// Where the hub keeps its records and finds its trees.
pub struct HubPlaces {
    /// `<configDir>/landing`
    pub dir: String,
    /// where the scenario sets live
    pub scenarios_root: String,
    /// `<configDir>/worktrees`
    pub worktrees: String,
}

type SortFut = Shared<BoxFuture<'static, Option<Value>>>;

/// `held`: a landed branch's worktree kept for a side question still at
/// work in it.
#[derive(Clone)]
struct Held {
    dir: String,
    repo_path: String,
    branch: String,
}

enum Recovery {
    Active,
    /// runs observed while records were read, by id in arrival order
    Records(Vec<Value>),
}

struct St {
    runs: Vec<Value>,
    entries: Vec<Value>,
    orphans: Vec<Value>,
    held: Vec<Held>,
    notices: Vec<Value>,
    sorting: HashMap<String, SortFut>,
    /// sent-back entries whose "fix it" run is starting, by id: `fixing`
    /// is set once the start returns
    fix_starting: HashSet<String>,
    keeping: bool,
    recovery: Recovery,
    loops: HashSet<String>,
    again: HashSet<String>,
    timer: Option<tokio::task::JoinHandle<()>>,
    stopped: bool,
    written: HashMap<String, String>,
    whole: Vec<(String, Value)>,
    looking: bool,
    look_again: bool,
}

/// One record write: the text, or None to remove the file; `done` hears
/// once it is on disk.
struct Write {
    path: String,
    text: Option<String>,
    done: Option<oneshot::Sender<()>>,
}

/// An entry in `fix_starting` while its "fix it" run starts; dropped when
/// the start returns, or when the request that asked for it goes away
/// mid-start, so the entry never stays marked.
struct FixStarting<'a> {
    hub: &'a LandingHub,
    id: String,
}

impl Drop for FixStarting<'_> {
    fn drop(&mut self) {
        self.hub.st().fix_starting.remove(&self.id);
    }
}

/// The landing hub (`LandingHub`).
pub struct LandingHub {
    deps: Arc<dyn LandingDeps>,
    places: HubPlaces,
    now: Box<dyn Fn() -> f64 + Send + Sync>,
    retry_every: Duration,
    tr: Arc<dyn Transpile>,
    st: Mutex<St>,
    /// A PR open spans remote calls. Landing and dropping a branch must see
    /// either its completed PR mark or its failed open before they proceed.
    pub(crate) pr_open: tokio::sync::RwLock<()>,
    writes: mpsc::UnboundedSender<Write>,
    /// tasks started off an event and not done, for `idle`
    busy: watch::Sender<usize>,
    /// why the hub stopped answering, once it met a file or record that
    /// will not read
    unsure: Mutex<Option<String>>,
    me: Weak<LandingHub>,
}

fn id_of(v: &Value) -> String {
    str_at(v, "id").unwrap_or("").to_string()
}

fn field(v: &Value, k: &str) -> String {
    canopy_core::js::field(v, k)
}

/// `{ ...v, k: x }`
fn with(v: &Value, k: &str, x: Value) -> Value {
    let mut m = v.as_object().cloned().unwrap_or_default();
    m.insert(k.into(), x);
    Value::Object(m)
}

fn put(list: &mut Vec<Value>, v: Value) {
    let id = id_of(&v);
    match list.iter_mut().find(|x| id_of(x) == id) {
        Some(slot) => *slot = v,
        None => list.push(v),
    }
}

fn random8() -> String {
    use rand::Rng as _;
    format!("{:08x}", rand::rng().next_u32())
}

/// `errText()` for a failure we word ourselves
fn log(text: &str) {
    eprintln!("landing: {text}");
}

/// Writes one record file: a temp file beside it and a rename.
pub(crate) fn write_file(path: &str, text: Option<&str>) -> Result<(), String> {
    let Some(text) = text else {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(bun_message(&e, "unlink", path))
            }
            _ => Ok(()),
        };
    };
    let parent = canopy_core::pathx::dirname(path);
    std::fs::create_dir_all(&parent).map_err(|e| bun_message(&e, "mkdir", &parent))?;
    let tmp = format!("{path}.tmp-{}-{}", std::process::id(), random8());
    let r = std::fs::write(&tmp, text)
        .map_err(|e| bun_message(&e, "open", &tmp))
        .and_then(|()| {
            std::fs::rename(&tmp, path)
                .map_err(|e| canopy_core::fserr::bun_rename_message(&e, &tmp, path))
        });
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// `wholeOf()`: whether a run a restart stopped may land as its worktree
/// is now.
pub async fn whole_of(rec: &Value) -> Value {
    let dir = field(rec, "dir");
    if !Path::new(&dir).exists() {
        return json!({ "ok": false, "why": "its worktree is gone" });
    }
    match tree_state(&dir, &field(rec, "target")).await {
        TreeState::Ready => json!({ "ok": true }),
        TreeState::Uncommitted => json!({ "ok": false, "why": "changes left uncommitted" }),
        TreeState::Nothing => {
            json!({ "ok": false, "why": format!("no commits {} lacks", field(rec, "target")) })
        }
    }
}

/// `LandingHub.stateOf()`: what a branch's worktree holds once its run
/// ends: ready when it has commits its target has not and nothing left
/// over.
pub async fn state_of(branch: &Value) -> &'static str {
    let dir = field(branch, "dir");
    let Ok(dirty) = dirty_files(&dir).await else {
        return "nothing";
    };
    if !dirty.is_empty() {
        return "uncommitted";
    }
    if ahead_of(&dir, &field(branch, "target")).await > 0 {
        "ready"
    } else {
        "nothing"
    }
}

// The PR watch, best-of-N groups and the flows call some of this once
// their ports wire them; until then only the tests do.
#[allow(dead_code)]
impl LandingHub {
    pub fn new(deps: Arc<dyn LandingDeps>, places: HubPlaces) -> Arc<Self> {
        Self::with_clock(
            deps,
            places,
            Box::new(|| canopy_core::types::now_ms() as f64),
            RETRY_EVERY,
        )
    }

    pub fn with_clock(
        deps: Arc<dyn LandingDeps>,
        places: HubPlaces,
        now: Box<dyn Fn() -> f64 + Send + Sync>,
        retry_every: Duration,
    ) -> Arc<Self> {
        let (tx, mut rx) = mpsc::unbounded_channel::<Write>();
        let (busy, _) = watch::channel(0usize);
        let hub = Arc::new_cyclic(|me| LandingHub {
            deps,
            places,
            now,
            retry_every,
            tr: Arc::new(BunTranspile),
            st: Mutex::new(St {
                runs: vec![],
                entries: vec![],
                orphans: vec![],
                held: vec![],
                notices: vec![],
                sorting: HashMap::new(),
                fix_starting: HashSet::new(),
                keeping: false,
                recovery: Recovery::Active,
                loops: HashSet::new(),
                again: HashSet::new(),
                timer: None,
                stopped: false,
                written: HashMap::new(),
                whole: vec![],
                looking: false,
                look_again: false,
            }),
            pr_open: Default::default(),
            writes: tx,
            busy,
            unsure: Mutex::new(None),
            me: me.clone(),
        });
        // one writer, so each file's writes land in the order asked for
        tokio::spawn(async move {
            while let Some(w) = rx.recv().await {
                // an empty path is `flushed`'s mark: everything before it is on disk
                if w.path.is_empty() {
                    if let Some(d) = w.done {
                        let _ = d.send(());
                    }
                    continue;
                }
                let path = w.path.clone();
                let text = w.text.clone();
                let r =
                    tokio::task::spawn_blocking(move || write_file(&path, text.as_deref())).await;
                match r {
                    Ok(Err(e)) => log(&e),
                    Err(e) => log(&e.to_string()),
                    Ok(Ok(())) => {}
                }
                if let Some(d) = w.done {
                    let _ = d.send(());
                }
            }
        });
        hub
    }

    fn st(&self) -> MutexGuard<'_, St> {
        self.st.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn arc(&self) -> Arc<Self> {
        self.me.upgrade().expect("the hub is held while it works")
    }

    fn now(&self) -> f64 {
        (self.now)()
    }

    /// Whether the hub met a file or record that will not read.
    pub fn unsure(&self) -> bool {
        self.unsure_why().is_some()
    }

    /// Why the hub stopped answering, the first reason it met.
    pub fn unsure_why(&self) -> Option<String> {
        self.unsure
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn mark_unsure(&self, why: &str) {
        log(&format!("{why}; the landing routes refuse from here"));
        self.unsure
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(|| why.to_string());
    }

    /// Work started off an event, kept so `idle` can wait for it.
    fn track<F: Future<Output = ()> + Send + 'static>(&self, f: F) {
        self.busy.send_modify(|n| *n += 1);
        let me = self.arc();
        tokio::spawn(async move {
            f.await;
            me.busy.send_modify(|n| *n -= 1);
        });
    }

    /// `idle()`: resolves once every loop, sort and join started is done.
    pub async fn idle(&self) {
        let mut rx = self.busy.subscribe();
        let _ = rx.wait_for(|n| *n == 0).await;
    }

    /// `info()`: the runs (a stopped one with how whole it was last
    /// found), the entries, orphans, notices and live collisions.
    pub fn info(&self) -> Value {
        let st = self.st();
        Self::info_of(&st, &*self.deps)
    }

    fn info_of(st: &St, deps: &dyn LandingDeps) -> Value {
        let runs: Vec<Value> = st
            .runs
            .iter()
            .map(|r| {
                let whole = (str_at(r, "state") == Some("stopped"))
                    .then(|| {
                        st.whole
                            .iter()
                            .find(|(id, _)| *id == id_of(r))
                            .map(|(_, w)| w.clone())
                    })
                    .flatten();
                match whole {
                    Some(w) => with(r, "whole", w),
                    None => r.clone(),
                }
            })
            .collect();
        json!({
            "runs": runs,
            "entries": st.entries,
            "orphans": st.orphans,
            "notices": st.notices,
            "collisions": deps.collisions(),
        })
    }

    pub fn public_frame(&self) -> Option<String> {
        Some(group_frame(self.info(), self.deps.groups()?))
    }

    /// `publish()`: the info to every stream, then a look at the stopped
    /// runs' worktrees.
    fn publish(&self) {
        let info = self.info();
        self.deps.broadcast(info);
        self.look_stopped();
    }

    /// `republish()`: the info again after the live collisions changed.
    pub fn republish(&self) {
        self.publish();
    }

    /// `tell()`: a line on the work item of a record, when it has one.
    fn tell(&self, id: &str, text: &str) {
        let work = self
            .st()
            .runs
            .iter()
            .find(|r| id_of(r) == id)
            .and_then(|r| str_at(r, "work").map(str::to_string));
        if let Some(w) = work {
            self.deps.work_note(&w, text);
        }
    }

    /// `end()`: the work item of a record closed.
    fn end(&self, id: &str, state: &str, text: &str) {
        let work = self
            .st()
            .runs
            .iter()
            .find(|r| id_of(r) == id)
            .and_then(|r| str_at(r, "work").map(str::to_string));
        if let Some(w) = work {
            self.deps.work_close(&w, state, text);
        }
    }

    /// `freeTree()`: what runs in a worktree ended before the folder goes,
    /// with what that did told to the branch's work item.
    async fn free_tree(&self, id: &str, dir: &str) -> Result<(), String> {
        for line in self.deps.stop_tree(dir).await? {
            self.tell(id, &line);
        }
        Ok(())
    }

    /// `releaseHeld()`: each landed worktree kept for a side question
    /// removed once none is left at work in it.
    async fn release_held(&self) {
        let held: Vec<Held> = self.st().held.clone();
        for h in held {
            if self.deps.sides_in(&h.dir) > 0 || self.deps.tree_busy(&h.dir).await {
                continue;
            }
            self.st().held.retain(|x| x.dir != h.dir);
            match remove_run_tree(&h.repo_path, &h.dir, Some(&h.branch), None).await {
                Ok(()) => self.deps.tree_removed(&h.repo_path),
                Err(e) => eprintln!("landing: remove {} after its side question: {e}", h.dir),
            }
        }
    }

    /// `notBusy()`: refuses a worktree something still runs in.
    async fn not_busy(&self, dir: &str) -> Result<(), LandError> {
        if self.deps.tree_busy(dir).await {
            return Err(LandError::new(
                "a task still runs in that worktree; stop it first",
            ));
        }
        Ok(())
    }

    /// `lookStopped()`: the worktree of every stopped run with no entry
    /// looked at, after any look going now; the info sent again when one
    /// changed. A whole one with no sort is sorted.
    fn look_stopped(&self) {
        {
            let mut st = self.st();
            if matches!(st.recovery, Recovery::Records(_)) {
                return;
            }
            if st.looking {
                st.look_again = true;
                return;
            }
            let any_open = st.runs.iter().any(|r| {
                str_at(r, "state") == Some("stopped")
                    && !st.entries.iter().any(|e| id_of(e) == id_of(r))
            });
            if !any_open && st.whole.is_empty() {
                return;
            }
            st.looking = true;
        }
        let me = self.arc();
        self.track(async move {
            loop {
                let open: Vec<Value> = {
                    let mut st = me.st();
                    st.look_again = false;
                    st.runs
                        .iter()
                        .filter(|r| {
                            str_at(r, "state") == Some("stopped")
                                && !st.entries.iter().any(|e| id_of(e) == id_of(r))
                        })
                        .cloned()
                        .collect()
                };
                let mut next: Vec<(String, Value)> = vec![];
                for r in &open {
                    next.push((id_of(r), whole_of(r).await));
                }
                let (changed, sort): (bool, Vec<String>) = {
                    let mut st = me.st();
                    let changed =
                        json!(next.iter().map(|(a, b)| json!([a, b])).collect::<Vec<_>>())
                            != json!(
                                st.whole
                                    .iter()
                                    .map(|(a, b)| json!([a, b]))
                                    .collect::<Vec<_>>()
                            );
                    st.whole = next.clone();
                    let sort = next
                        .iter()
                        .filter(|(id, w)| {
                            w["ok"] == json!(true)
                                && !st
                                    .runs
                                    .iter()
                                    .any(|r| id_of(r) == *id && r.get("review").is_some())
                                && !st.sorting.contains_key(id)
                        })
                        .map(|(id, _)| id.clone())
                        .collect();
                    (changed, sort)
                };
                for id in sort {
                    let f = me.resort(&id);
                    me.track(async move {
                        f.await;
                    });
                }
                // straight to the clients, not through publish, which would look again
                if changed {
                    me.deps.broadcast(me.info());
                }
                let again = me.st().look_again;
                if !again {
                    break;
                }
            }
            let again = {
                let mut st = me.st();
                st.looking = false;
                st.look_again
            };
            if again {
                me.look_stopped();
            }
        });
    }

    /* ---------- records ---------- */

    /// `persist()`: one file's newest state written after its earlier
    /// writes, or the file removed; nothing while the hub does not keep
    /// the records. The receiver hears once it is on disk.
    fn persist(&self, path: String, data: Option<Value>) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        if !self.st().keeping {
            let _ = tx.send(());
            return rx;
        }
        let text = data.map(|d| pretty(&jsjson::to_js(&d)));
        let _ = self.writes.send(Write {
            path,
            text,
            done: Some(tx),
        });
        rx
    }

    fn run_path(&self, id: &str) -> String {
        join(&join(&self.places.dir, "runs"), &format!("{id}.json"))
    }

    fn save_run(&self, id: &str) -> oneshot::Receiver<()> {
        let data = self.st().runs.iter().find(|r| id_of(r) == id).cloned();
        self.persist(self.run_path(id), data)
    }

    fn drop_run(&self, id: &str) -> oneshot::Receiver<()> {
        {
            let mut st = self.st();
            st.runs.retain(|r| id_of(r) != id);
            st.written.remove(id);
        }
        self.persist(self.run_path(id), None)
    }

    /// `saveQueue()`: one repo's entries; a repo with none left loses its
    /// file.
    fn save_queue(&self, repo_path: &str) -> oneshot::Receiver<()> {
        let mine: Vec<Value> = self
            .st()
            .entries
            .iter()
            .filter(|e| str_at(e, "repoPath") == Some(repo_path))
            .cloned()
            .collect();
        let path = join(
            &join(&self.places.dir, "queue"),
            &format!("{}.json", repo_key(repo_path)),
        );
        self.persist(path, (!mine.is_empty()).then(|| Value::Array(mine)))
    }

    fn save_notices(&self) -> oneshot::Receiver<()> {
        let n = self.st().notices.clone();
        self.persist(
            join(&self.places.dir, "notices.json"),
            (!n.is_empty()).then(|| Value::Array(n)),
        )
    }

    /// `notice()`: a quiet line, a run that landed on its own or one held
    /// back: the fields given, then its id and time.
    pub fn notice(&self, n: Map<String, Value>) {
        let mut m = n;
        m.insert("id".into(), json!(random8()));
        m.insert("at".into(), num(self.now()));
        {
            let mut st = self.st();
            st.notices = add_notice(&st.notices, Value::Object(m));
        }
        drop(self.save_notices());
    }

    fn held_notice(&self, rec: &Value, why: &str) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("entry".into(), json!(id_of(rec)));
        m.insert(
            "repoId".into(),
            rec.get("repoId").cloned().unwrap_or(Value::Null),
        );
        m.insert(
            "branch".into(),
            rec.get("branch").cloned().unwrap_or(Value::Null),
        );
        if let Some(n) = rec.get("note") {
            m.insert("note".into(), n.clone());
        }
        m.insert("kind".into(), json!("held"));
        m.insert("why".into(), json!(why));
        m
    }

    /// `seen()`: the notices with these ids go.
    pub fn seen(&self, ids: &[String]) {
        {
            let mut st = self.st();
            let before = st.notices.len();
            st.notices.retain(|n| !ids.contains(&id_of(n)));
            if st.notices.len() == before {
                return;
            }
        }
        drop(self.save_notices());
        self.publish();
    }

    /// `flushed()`: resolves once every record write asked for so far is
    /// on disk.
    pub async fn flushed(&self) {
        let (tx, rx) = oneshot::channel();
        let _ = self.writes.send(Write {
            path: String::new(),
            text: None,
            done: Some(tx),
        });
        let _ = rx.await;
    }

    /// `readDir()`: every `*.json` under `sub`, parsed; one that will not
    /// read is left alone with a line in the log.
    fn read_dir(&self, sub: &str) -> Vec<Value> {
        let dir = join(&self.places.dir, sub);
        let Ok(rd) = std::fs::read_dir(&dir) else {
            return vec![];
        };
        let names: Vec<String> = rd
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".json"))
            .collect();
        let mut out = vec![];
        for n in names {
            let path = join(&dir, &n);
            match jsjson::read_text(&path).map(|t| jsjson::parse(&t)) {
                Ok(Ok(Some(v))) => out.push(v),
                Ok(Err(Unheld)) => {
                    self.mark_unsure(&format!("{sub}/{n} holds what serde cannot read"))
                }
                Ok(Ok(None)) => eprintln!("landing: {sub}/{n} unreadable, left alone: not JSON"),
                Err(e) => eprintln!("landing: {sub}/{n} unreadable, left alone: {e}"),
            }
        }
        out
    }

    /// `adoptRecords()`: the records read back and normalized, the hub
    /// keeping them from here; work waits for `adopt`.
    pub async fn adopt_records(&self) {
        {
            let mut st = self.st();
            if matches!(st.recovery, Recovery::Records(_)) {
                return;
            }
            st.recovery = Recovery::Records(vec![]);
        }
        let notices_file = join(&self.places.dir, "notices.json");
        let kept: Value = match jsjson::read_text(&notices_file) {
            Err(_) => json!([]),
            Ok(t) => match jsjson::parse(&t) {
                Ok(Some(v)) => v,
                _ => {
                    self.mark_unsure("notices.json is not JSON");
                    json!([])
                }
            },
        };
        {
            let mut st = self.st();
            let known: Vec<String> = st.notices.iter().map(id_of).collect();
            let read: Vec<Value> = kept
                .as_array()
                .map(|l| {
                    l.iter()
                        .filter(|x| {
                            x.is_object()
                                && x.get("id").is_some_and(Value::is_string)
                                && !known.contains(&id_of(x))
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            let mut all = st.notices.clone();
            all.extend(read);
            let at = |n: &Value| n.get("at").and_then(Value::as_f64).unwrap_or(f64::NAN);
            all.sort_by(|a, b| {
                (at(b) - at(a))
                    .partial_cmp(&0.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            all.truncate(MAX_NOTICES);
            st.notices = all;
            st.keeping = true;
        }
        let me = self.arc();
        let runs = tokio::task::spawn_blocking(move || me.read_dir("runs"))
            .await
            .unwrap_or_default();
        for r in runs
            .into_iter()
            .filter(|v| v.is_object() && v.get("id").is_some_and(Value::is_string))
        {
            let cut = str_at(&r, "state") == Some("working");
            let rec = if cut {
                with(&r, "state", json!("stopped"))
            } else {
                r
            };
            let id = id_of(&rec);
            {
                let mut st = self.st();
                if !st.runs.iter().any(|x| id_of(x) == id) {
                    st.runs.push(rec.clone());
                }
            }
            if cut {
                self.tell(&id, "cut off by a restart");
                let _ = self.save_run(&id).await;
            }
        }
        let me = self.arc();
        let queues = tokio::task::spawn_blocking(move || me.read_dir("queue"))
            .await
            .unwrap_or_default();
        let read: Vec<Value> = queues
            .into_iter()
            .filter_map(|v| v.as_array().cloned())
            .flatten()
            .filter(|e| e.is_object() && e.get("id").is_some_and(Value::is_string))
            .collect();
        let paths: Vec<String> = {
            let mut st = self.st();
            let had: Vec<String> = st.entries.iter().map(id_of).collect();
            let mut all = st.entries.clone();
            all.extend(read.into_iter().filter(|e| !had.contains(&id_of(e))));
            st.entries = restart_working(&all, (self.now)());
            let mut paths: Vec<String> = vec![];
            for e in &st.entries {
                let p = field(e, "repoPath");
                if !paths.contains(&p) {
                    paths.push(p);
                }
            }
            paths
        };
        for p in paths {
            let _ = self.save_queue(&p).await;
        }
    }

    /// `adopt()`: queue work activated after the records came back.
    pub async fn adopt(&self) {
        self.adopt_records().await;
        let observed = {
            let mut st = self.st();
            match std::mem::replace(&mut st.recovery, Recovery::Active) {
                Recovery::Records(o) => o,
                Recovery::Active => vec![],
            }
        };
        for run in observed {
            self.on_run(&run).await;
        }
        self.find_orphans().await;
        self.publish();
        let (repos, ready): (Vec<String>, Vec<String>) = {
            let st = self.st();
            let mut repos: Vec<String> = vec![];
            for e in &st.entries {
                let r = field(e, "repoId");
                if !repos.contains(&r) {
                    repos.push(r);
                }
            }
            let ready = st
                .runs
                .iter()
                .filter(|r| str_at(r, "state") == Some("ready") && r.get("review").is_none())
                .map(id_of)
                .collect();
            (repos, ready)
        };
        for r in repos {
            self.kick(&r);
        }
        for id in ready {
            let f = self.resort(&id);
            self.track(async move {
                f.await;
            });
        }
    }

    /// `detach()`: stops writing.
    pub fn detach(&self) {
        self.st().keeping = false;
    }

    /// Whether this hub keeps the records.
    pub fn keeping(&self) -> bool {
        self.st().keeping
    }

    /// `start()`: the retry timer.
    pub fn start(&self) {
        let mut st = self.st();
        st.stopped = false;
        if st.timer.is_some() {
            return;
        }
        let me = self.me.clone();
        let every = self.retry_every;
        st.timer = Some(tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            tick.tick().await;
            loop {
                tick.tick().await;
                let Some(hub) = me.upgrade() else { return };
                hub.retry();
            }
        }));
    }

    /// `stop()`
    pub fn stop(&self) {
        let mut st = self.st();
        st.stopped = true;
        if let Some(t) = st.timer.take() {
            t.abort();
        }
    }

    /// `retry()`: waiting entries look again.
    pub fn retry(&self) {
        let repos: Vec<String> = {
            let mut st = self.st();
            let mut repos: Vec<String> = vec![];
            for e in st
                .entries
                .iter()
                .filter(|e| str_at(e, "state") == Some("waiting"))
            {
                let r = field(e, "repoId");
                if !repos.contains(&r) {
                    repos.push(r);
                }
            }
            if repos.is_empty() {
                return;
            }
            let now = (self.now)();
            for r in &repos {
                st.entries = retry_waiting(&st.entries, r, now);
            }
            repos
        };
        self.publish();
        for r in repos {
            self.kick(&r);
        }
    }

    /// `findOrphans()`: run worktrees on disk no record names.
    async fn find_orphans(&self) {
        let known: Vec<String> = {
            let st = self.st();
            st.runs
                .iter()
                .map(|r| field(r, "dir"))
                .chain(st.held.iter().map(|h| h.dir.clone()))
                .collect()
        };
        let root = self.places.worktrees.clone();
        let dirs = tokio::task::spawn_blocking(move || list_run_tree_dirs(&root))
            .await
            .unwrap_or_default();
        let mut out = vec![];
        for dir in dirs {
            if known.contains(&dir) {
                continue;
            }
            let repo_path = tree_repo(&dir).await;
            let branch = match &repo_path {
                Some(_) => current_branch(&dir).await,
                None => None,
            };
            let mut queueable = false;
            if let (Some(rp), Some(_)) = (&repo_path, &branch) {
                let target = default_branch(rp).await;
                let clean = dirty_files(&dir)
                    .await
                    .unwrap_or_else(|_| vec!["?".into()])
                    .is_empty();
                queueable = clean
                    && match &target {
                        Some(t) => ahead_of(&dir, t).await > 0,
                        None => false,
                    };
            }
            out.push(json!({ "dir": dir, "repoPath": repo_path, "branch": branch, "queueable": queueable }));
        }
        self.st().orphans = out;
    }

    /* ---------- runs ---------- */

    /// `resort()`: a branch run sorted again, after any sort of it still
    /// going, with the result kept on its record. None when it has no
    /// record or worktree, or the sort failed (which the log says).
    fn resort(&self, id: &str) -> SortFut {
        let mut st = self.st();
        if matches!(st.recovery, Recovery::Records(_)) {
            return async { None }.boxed().shared();
        }
        let prev = st.sorting.get(id).cloned();
        let me = self.arc();
        let idc = id.to_string();
        let fut = async move {
            if let Some(p) = prev {
                p.await;
            }
            me.sort_one(&idc).await
        }
        .boxed()
        .shared();
        st.sorting.insert(id.to_string(), fut.clone());
        drop(st);
        let me = self.arc();
        let f2 = fut.clone();
        let idc = id.to_string();
        self.track(async move {
            f2.clone().await;
            let mut st = me.st();
            if st.sorting.get(&idc).is_some_and(|x| x.ptr_eq(&f2)) {
                st.sorting.remove(&idc);
            }
        });
        fut
    }

    async fn sort_one(&self, id: &str) -> Option<Value> {
        let rec = self.st().runs.iter().find(|r| id_of(r) == id).cloned()?;
        if !Path::new(&field(&rec, "dir")).exists() {
            return None;
        }
        let now = self.now();
        let sorted = match self.deps.sort(&rec, now) {
            Some(f) => f.await,
            None => self.sort_run(&rec, now).await,
        };
        match sorted {
            Err(e) => {
                eprintln!("landing: sorting {}: {e}", field(&rec, "branch"));
                None
            }
            Ok(review) => {
                let upd = {
                    let mut st = self.st();
                    let cur = st.runs.iter().find(|r| id_of(r) == id).cloned();
                    cur.map(|c| {
                        let upd = with(&c, "review", review.clone());
                        put(&mut st.runs, upd.clone());
                        st.written.insert(id.to_string(), upd.to_string());
                        upd
                    })
                };
                if upd.is_some() {
                    drop(self.save_run(id));
                    self.publish();
                }
                Some(review)
            }
        }
    }

    /// `sortRun()`: a branch run's worktree sorted against its target, with
    /// the rules and gates its main checkout holds now. Command scenarios
    /// count as gates.
    pub async fn sort_run(&self, rec: &Value, now: f64) -> Result<Value, String> {
        let repo_path = field(rec, "repoPath");
        let rules = read_rules(&repo_path).await;
        if matches!(rules, Rules::Error { unheld: true, .. }) {
            self.mark_unsure(&format!("{repo_path}'s review.json is not JSON"));
        }
        let set = read_scenario_set(&self.places.scenarios_root, &repo_path)
            .await
            .unwrap_or_default();
        let has_gates = match read_gates(&repo_path) {
            Ok(g) => {
                str_at(&g, "source") != Some("none")
                    || set.scenarios.iter().any(|s| s.kind == "command")
            }
            Err(_) => false,
        };
        let fold = folds_case(&repo_path).await;
        sort_branch(
            &field(rec, "dir"),
            &field(rec, "target"),
            &rules,
            has_gates,
            fold,
            now,
            &*self.tr,
        )
        .await
    }

    /// `settled()`: a fresh run settled ready: sorted, and in the queue on
    /// its own when the sort says `auto` and nobody queued it meanwhile.
    async fn settled(&self, id: &str) {
        let opening = self.find(id);
        if opening.as_ref().is_some_and(|o| truthy_at(o, "group")) {
            if let Some(review) = self.resort(id).await {
                self.tell(id, &format!("branch ready, {}", review_word(&review)));
            }
            return;
        }
        if opening.as_ref().is_some_and(|o| o.get("pr").is_some()) {
            return;
        }
        if let Some(o) = opening.as_ref().filter(|o| truthy_at(o, "openPr")) {
            self.tell(id, "branch ready, opening a PR");
            if let Err(e) = self.deps.open_pr(id).await {
                let n = self.held_notice(o, &format!("its PR did not open: {e}"));
                self.notice(n);
                self.publish();
            }
            return;
        }
        let review = self.resort(id).await;
        let _turn = self.pr_open.read().await;
        let rec = self.st().runs.iter().find(|r| id_of(r) == id).cloned();
        if let Some(r) = &review {
            self.tell(id, &format!("branch ready, {}", review_word(r)));
        }
        let (Some(review), Some(rec)) = (review, rec) else {
            return;
        };
        if rec.get("pr").is_some()
            || str_at(&review, "verdict") != Some("auto")
            || str_at(&rec, "state") != Some("ready")
        {
            return;
        }
        if self.st().entries.iter().any(|e| id_of(e) == id)
            || self.deps.run_active(&field(&rec, "runId"))
        {
            return;
        }
        let working = self.deps.working(&field(&rec, "repoId"));
        let joined = {
            let mut st = self.st();
            match enqueue(
                &st.entries,
                &rec,
                (self.now)(),
                Some(&QueueFlags {
                    auto: true,
                    approved: None,
                }),
                &working,
            ) {
                Ok(e) => {
                    st.entries = e;
                    true
                }
                Err(e) => {
                    log(&e.message);
                    false
                }
            }
        };
        if !joined {
            return;
        }
        self.tell(id, "joined the queue on its own");
        drop(self.save_queue(&field(&rec, "repoPath")));
        self.publish();
        self.kick(&field(&rec, "repoId"));
    }

    /// `rejoin()`: a "fix it" run settled ready: its entry rejoins the
    /// queue when the sort allows it, else the branch waits as ready with a
    /// notice.
    async fn rejoin(&self, id: &str) {
        let review = self.resort(id).await;
        let _turn = self.pr_open.read().await;
        let (rec, entry) = {
            let st = self.st();
            (
                st.runs.iter().find(|r| id_of(r) == id).cloned(),
                st.entries.iter().find(|e| id_of(e) == id).cloned(),
            )
        };
        if let Some(r) = &review {
            self.tell(id, &format!("fix ready, {}", review_word(r)));
        }
        let (Some(rec), Some(entry)) = (rec, entry) else {
            return;
        };
        if rec.get("pr").is_some()
            || in_queue(&entry)
            || str_at(&rec, "state") != Some("ready")
            || truthy_at(&rec, "group")
        {
            return;
        }
        let ok = match &review {
            Some(r) => rejoins(r, &entry),
            None => Err("its diff could not be sorted".to_string()),
        };
        match ok {
            Ok(()) => {
                let working = self.deps.working(&field(&rec, "repoId"));
                {
                    let mut st = self.st();
                    if let Ok(e) = enqueue(&st.entries, &rec, (self.now)(), None, &working) {
                        st.entries = e;
                    }
                }
                self.tell(id, "back in the queue");
                self.kick(&field(&rec, "repoId"));
            }
            Err(why) => {
                {
                    let mut st = self.st();
                    st.entries = unqueue(&st.entries, id);
                }
                let n = self.held_notice(&rec, &why);
                self.notice(n);
            }
        }
        drop(self.save_queue(&field(&rec, "repoPath")));
        self.publish();
    }

    /// `onRun()`: a run changed. A branch run's record follows it; one that
    /// settles ready is sorted and may join on its own; a "fix it" run that
    /// settles ready may take its sent-back entry back into the queue.
    pub async fn on_run(&self, run: &Value) {
        let active = is_run_active(run);
        if truthy_at(run, "sideOf") && !active && !self.st().held.is_empty() {
            let me = self.arc();
            self.track(async move { me.release_held().await });
        }
        let Some(b) = run.get("branch").filter(|b| b.is_object()) else {
            return;
        };
        {
            let mut st = self.st();
            if let Recovery::Records(obs) = &mut st.recovery {
                put(obs, run.clone());
                return;
            }
        }
        let origin = field(b, "origin");
        let had = self.st().runs.iter().find(|r| id_of(r) == origin).cloned();
        let rec = match had {
            Some(r) => r,
            None => {
                let Some(repo) = self.deps.repo(&field(run, "repoId")).await else {
                    return;
                };
                let mut m = Map::new();
                m.insert("id".into(), json!(origin));
                m.insert(
                    "runId".into(),
                    run.get("id").cloned().unwrap_or(Value::Null),
                );
                m.insert(
                    "repoId".into(),
                    run.get("repoId").cloned().unwrap_or(Value::Null),
                );
                m.insert("repoPath".into(), json!(repo.path));
                for (k, from) in [
                    ("branch", "name"),
                    ("target", "target"),
                    ("base", "base"),
                    ("dir", "dir"),
                ] {
                    if let Some(v) = b.get(from) {
                        m.insert(k.into(), v.clone());
                    }
                }
                for k in ["note", "verb", "harness"] {
                    if let Some(v) = run.get(k) {
                        m.insert(k.into(), v.clone());
                    }
                }
                if let Some(v) = b.get("state") {
                    m.insert("state".into(), v.clone());
                }
                if let Some(v) = run.get("startedAt") {
                    m.insert("startedAt".into(), v.clone());
                }
                if truthy_at(b, "openPr") {
                    m.insert("openPr".into(), json!(true));
                }
                if truthy_at(b, "work") {
                    m.insert("work".into(), b["work"].clone());
                }
                let group = run
                    .get("group")
                    .filter(|g| !g.is_null())
                    .or_else(|| b.get("group").filter(|g| !g.is_null()));
                if let Some(g) = group.filter(|g| canopy_core::js::truthy(Some(g))) {
                    m.insert("group".into(), g.clone());
                }
                if truthy_at(run, "canopyTools") {
                    m.insert("canopyTools".into(), json!(true));
                }
                if truthy_at(run, "equip") {
                    m.insert("equip".into(), run["equip"].clone());
                }
                if run
                    .get("addDirs")
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty())
                {
                    m.insert("addDirs".into(), run["addDirs"].clone());
                }
                if truthy_at(run, "parent") {
                    m.insert("parent".into(), run["parent"].clone());
                }
                if truthy_at(run, "depth") {
                    m.insert("depth".into(), run["depth"].clone());
                }
                Value::Object(m)
            }
        };
        let mut next = rec.as_object().cloned().unwrap_or_default();
        next.insert(
            "runId".into(),
            run.get("id").cloned().unwrap_or(Value::Null),
        );
        next.insert(
            "state".into(),
            b.get("state").cloned().unwrap_or(Value::Null),
        );
        if truthy_at(run, "session") {
            next.insert("session".into(), run["session"].clone());
        }
        if truthy_at(run, "endedAt") {
            next.insert("endedAt".into(), run["endedAt"].clone());
        }
        let next = Value::Object(next);
        // a flow's step: the record follows it, but the branch is sorted only
        // once the flow is done and hands it over without the mark
        let ended = !active && !truthy_at(b, "held");
        let text = next.to_string();
        let id = id_of(&next);
        let changed = self.st().written.get(&id) != Some(&text);
        let mut moved = changed;
        if changed {
            {
                let mut st = self.st();
                put(&mut st.runs, next.clone());
                st.written.insert(id.clone(), text);
            }
            drop(self.save_run(&id));
        }
        let entry = self.st().entries.iter().find(|e| id_of(e) == id).cloned();
        let run_id = field(run, "id");
        let fixing = entry
            .as_ref()
            .is_some_and(|e| str_at(e, "fixing") == Some(run_id.as_str()));
        let next_state = str_at(&next, "state").unwrap_or("").to_string();
        if ended && fixing && next_state != "working" && str_at(run, "status") == Some("limited") {
            // the fix stopped at the plan's usage limit: it starts again the
            // same way once the governor lets go; a second in a row stops it
            let entry = entry.unwrap_or(Value::Null);
            let mut rest = entry.as_object().cloned().unwrap_or_default();
            rest.shift_remove("fixing");
            rest.shift_remove("waiting");
            let row = entry
                .get("limitedFixes")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                + 1.0;
            let waits = row < 2.0;
            let now = self.now();
            rest.insert("limitedFixes".into(), num(row));
            rest.insert("updatedAt".into(), num(now));
            if waits {
                rest.insert(
                    "waiting".into(),
                    json!(self.deps.limited_words(run.get("limited"), now)),
                );
            }
            {
                let mut st = self.st();
                put(&mut st.entries, Value::Object(rest));
            }
            if !waits {
                let said = run
                    .get("limited")
                    .and_then(|l| l.get("text"))
                    .filter(|t| !t.is_null())
                    .or_else(|| run.get("error").filter(|t| !t.is_null()))
                    .map(|t| canopy_core::js::template(Some(t)))
                    .unwrap_or_default();
                let n = self.held_notice(
                    &next,
                    &format!("the fix stopped at the plan's usage limit twice in a row: {said}"),
                );
                self.notice(n);
            } else {
                self.tell(
                    &id,
                    "fix stopped at the plan's usage limit; it starts again after the reset",
                );
            }
            drop(self.save_queue(&field(&next, "repoPath")));
            moved = true;
        } else if ended && fixing && next_state != "working" {
            let entry = entry.unwrap_or(Value::Null);
            let mut rest = entry.as_object().cloned().unwrap_or_default();
            rest.shift_remove("fixing");
            rest.shift_remove("limitedFixes");
            {
                let mut st = self.st();
                put(&mut st.entries, Value::Object(rest));
            }
            if next_state == "ready" {
                let me = self.arc();
                let idc = id.clone();
                self.track(async move { me.rejoin(&idc).await });
            }
            drop(self.save_queue(&field(&next, "repoPath")));
            moved = true;
        } else if ended && changed && entry.is_none() && next_state == "ready" {
            let me = self.arc();
            let idc = id.clone();
            self.track(async move { me.settled(&idc).await });
        }
        if moved {
            self.publish();
        }
    }

    /// `handOver()`: a flow on a branch is done; its last step's run
    /// settles as a branch run ending does, its record written again.
    pub async fn hand_over(&self, run: &Value) {
        let Some(b) = run.get("branch").filter(|b| b.is_object()) else {
            return;
        };
        if truthy_at(b, "held") || is_run_active(run) {
            return;
        }
        self.st().written.remove(&field(b, "origin"));
        self.on_run(run).await;
    }

    /* ---------- the queue ---------- */

    fn find(&self, id: &str) -> Option<Value> {
        let st = self.st();
        st.runs
            .iter()
            .find(|r| id_of(r) == id)
            .or_else(|| st.runs.iter().find(|r| str_at(r, "runId") == Some(id)))
            .cloned()
    }

    /// `record()`: a branch run's record, by the branch's id or its latest
    /// run's.
    pub fn record(&self, id: &str) -> Option<Value> {
        self.find(id)
    }

    /// `rememberOverlap()`: the last observed live overlap saved on the
    /// record, without a broadcast.
    pub fn remember_overlap(&self, origin: &str, with_name: &str, paths: &[String]) -> bool {
        let Some(rec) = self.find(origin) else {
            return false;
        };
        let id = id_of(&rec);
        if paths.is_empty()
            || self
                .st()
                .entries
                .iter()
                .any(|e| id_of(e) == id && str_at(e, "state") == Some("landed"))
        {
            return false;
        }
        let mark = json!({ "with": with_name, "paths": paths });
        if rec.get("overlap") == Some(&mark) {
            return false;
        }
        let upd = with(&rec, "overlap", mark);
        {
            let mut st = self.st();
            put(&mut st.runs, upd.clone());
            st.written.insert(id.clone(), upd.to_string());
        }
        drop(self.save_run(&id));
        true
    }

    /// `queueHold()`: why the queue has a branch, so it may not open a PR.
    pub fn queue_hold(&self, id: &str) -> Option<String> {
        let key = self
            .find(id)
            .map(|r| id_of(&r))
            .unwrap_or_else(|| id.to_string());
        let st = self.st();
        let e = st.entries.iter().find(|x| id_of(x) == key)?;
        if in_queue(e) {
            return Some("it is in the queue already".into());
        }
        (str_at(e, "state") == Some("landed")).then(|| "it has landed already".into())
    }

    /// `markPr()`: the PR a branch opened put on its record, or taken off.
    pub fn mark_pr(&self, id: &str, pr: Option<f64>) {
        let Some(rec) = self.find(id) else { return };
        let mut rest = rec.as_object().cloned().unwrap_or_default();
        rest.shift_remove("pr");
        rest.shift_remove("openPr");
        if let Some(n) = pr {
            if truthy_at(&rec, "openPr") {
                rest.insert("openPr".into(), rec["openPr"].clone());
            }
            rest.insert("pr".into(), num(n));
        }
        let rid = id_of(&rec);
        let next = Value::Object(rest);
        {
            let mut st = self.st();
            put(&mut st.runs, next.clone());
            st.written.insert(rid.clone(), next.to_string());
        }
        drop(self.save_run(&rid));
        let unq = pr.is_some()
            && self
                .st()
                .entries
                .iter()
                .any(|e| id_of(e) == rid && sent_back(e));
        if unq {
            {
                let mut st = self.st();
                st.entries = unqueue(&st.entries, &rid);
            }
            drop(self.save_queue(&field(&rec, "repoPath")));
        }
        self.publish();
    }

    /// `countStall()`: one more of the branch's runs stopped by the stall
    /// watchdog; the count comes back.
    pub fn count_stall(&self, id: &str) -> f64 {
        let Some(rec) = self.find(id) else { return 0.0 };
        let n = rec.get("stalls").and_then(Value::as_f64).unwrap_or(0.0) + 1.0;
        let next = with(&rec, "stalls", num(n));
        let rid = id_of(&rec);
        {
            let mut st = self.st();
            put(&mut st.runs, next.clone());
            st.written.insert(rid.clone(), next.to_string());
        }
        drop(self.save_run(&rid));
        n
    }

    /// `forget()`: a branch whose PR merged: its record goes.
    pub async fn forget(&self, id: &str) {
        let Some(rec) = self.find(id) else { return };
        let _ = self.drop_run(&id_of(&rec)).await;
        self.publish();
    }

    /// `landable()`: the checks "land" makes before it spends a sort.
    fn landable(&self, id: &str) -> Result<Value, LandError> {
        let Some(rec) = self.find(id) else {
            return Err(LandError::with("no branch run by that id", 404));
        };
        if let Some(pr) = rec.get("pr") {
            return Err(LandError::new(format!(
                "it opened PR #{}; a run lands or opens a PR, never both",
                canopy_core::js::template(Some(pr))
            )));
        }
        let had = self
            .st()
            .entries
            .iter()
            .find(|e| id_of(e) == id_of(&rec))
            .cloned();
        let fix_going = had
            .as_ref()
            .and_then(|h| {
                str_at(h, "fixing")
                    .filter(|f| !f.is_empty())
                    .map(|f| self.deps.run_active(f))
            })
            .unwrap_or(false);
        if self.deps.run_active(&field(&rec, "runId")) || fix_going {
            return Err(LandError::new(
                "the run is still going; land it once it ends",
            ));
        }
        let state = field(&rec, "state");
        if state != "ready" && state != "stopped" {
            return Err(LandError::new(format!(
                "only a ready run lands, or one a restart stopped with its work whole; this one is {state}"
            )));
        }
        if had.as_ref().is_some_and(in_queue) {
            return Err(LandError::new("it is in the queue already"));
        }
        if had
            .as_ref()
            .is_some_and(|h| str_at(h, "state") == Some("landed"))
        {
            return Err(LandError::new("it has landed already"));
        }
        Ok(rec)
    }

    /// `land()`: a ready run sorted again with the rules main holds now,
    /// then the end of its repo's queue; `skip_judge` resumes a judge hold
    /// in place.
    pub async fn land(
        &self,
        id: &str,
        approve: Option<&str>,
        skip_judge: bool,
    ) -> Result<Value, LandError> {
        if skip_judge {
            let key = self
                .find(id)
                .map(|r| id_of(&r))
                .unwrap_or_else(|| id.to_string());
            let entry = {
                let mut st = self.st();
                st.entries = land_anyway(&st.entries, &key, (self.now)())?;
                st.entries.iter().find(|e| id_of(e) == key).cloned()
            };
            let Some(entry) = entry else {
                return Err(LandError::with("no entry by that id", 404));
            };
            drop(self.save_queue(&field(&entry, "repoPath")));
            self.publish();
            self.kick(&field(&entry, "repoId"));
            return Ok(entry);
        }
        let rec = self.landable(id)?;
        let rid = id_of(&rec);
        if str_at(&rec, "state") == Some("stopped") {
            let whole = whole_of(&rec).await;
            if whole["ok"] != json!(true) {
                {
                    let mut st = self.st();
                    match st.whole.iter_mut().find(|(k, _)| *k == rid) {
                        Some(slot) => slot.1 = whole.clone(),
                        None => st.whole.push((rid.clone(), whole.clone())),
                    }
                }
                self.publish();
                return Err(LandError::new(format!(
                    "a restart stopped it and it cannot land: {}",
                    field(&whole, "why")
                )));
            }
        }
        let Some(review) = self.resort(&rid).await else {
            return Err(LandError::new(
                "its diff could not be sorted; the log says why",
            ));
        };
        can_land(&review, approve)?;
        // A second land or an open may have claimed it while this one sorted.
        let _turn = self.pr_open.read().await;
        let cur = self.landable(&rid)?;
        let flags = QueueFlags {
            auto: false,
            approved: (str_at(&review, "verdict") == Some("approve"))
                .then(|| approve.map(str::to_string))
                .flatten(),
        };
        let working = self.deps.working(&field(&cur, "repoId"));
        let entry = {
            let mut st = self.st();
            st.entries = enqueue(
                &st.entries,
                &with(&cur, "state", json!("ready")),
                (self.now)(),
                Some(&flags),
                &working,
            )?;
            st.entries.iter().find(|e| id_of(e) == rid).cloned()
        };
        self.tell(&rid, "queued to land");
        drop(self.save_queue(&field(&cur, "repoPath")));
        self.publish();
        self.kick(&field(&cur, "repoId"));
        entry.ok_or_else(|| LandError::with("the entry went while it was queued", 500))
    }

    /// `landAll()`: every ready run in one repo that needs no approval
    /// joins the queue, each sorted again first; the ones that need it are
    /// named.
    pub async fn land_all(&self, repo_id: &str) -> Value {
        let ready: Vec<Value> = {
            let st = self.st();
            let has: Vec<String> = st
                .entries
                .iter()
                .filter(|e| str_at(e, "repoId") == Some(repo_id))
                .map(id_of)
                .collect();
            st.runs
                .iter()
                .filter(|r| {
                    str_at(r, "repoId") == Some(repo_id)
                        && str_at(r, "state") == Some("ready")
                        && r.get("pr").is_none()
                        && !has.contains(&id_of(r))
                })
                .cloned()
                .collect::<Vec<Value>>()
        };
        // whether a run still goes is asked with the records let go: the
        // runner's answer reads them too
        let ready: Vec<Value> = {
            let mut ready: Vec<Value> = ready
                .into_iter()
                .filter(|r| !self.deps.run_active(&field(r, "runId")))
                .collect();
            let when = |r: &Value| {
                r.get("endedAt")
                    .filter(|v| !v.is_null())
                    .or_else(|| r.get("startedAt"))
                    .and_then(Value::as_f64)
                    .unwrap_or(f64::NAN)
            };
            ready.sort_by(|a, b| {
                (when(a) - when(b))
                    .partial_cmp(&0.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            ready
        };
        let eligible = |r: &Value| r.get("group").is_none() || self.deps.group_bulk_eligible(r);
        let mut queued: Vec<String> = vec![];
        let mut skipped: Vec<Value> = vec![];
        let skip =
            |r: &Value, why: &str| json!({ "id": r["id"], "branch": r["branch"], "why": why });
        for r in &ready {
            let rid = id_of(r);
            if !eligible(r) {
                skipped.push(skip(
                    r,
                    "only a picked non-PR group winner may land in bulk",
                ));
                continue;
            }
            let review = self.resort(&rid).await;
            match &review {
                None => {
                    skipped.push(skip(r, "its diff could not be sorted"));
                    continue;
                }
                Some(rv) if str_at(rv, "verdict") == Some("approve") => {
                    skipped.push(skip(r, &review_word(rv)));
                    continue;
                }
                _ => {}
            }
            let _turn = self.pr_open.read().await;
            let current = self.st().runs.iter().find(|x| id_of(x) == rid).cloned();
            if let Some(number) = current.as_ref().and_then(|rec| rec.get("pr")) {
                skipped.push(skip(
                    r,
                    &format!("it opened PR #{number}; a run lands or opens a PR, never both"),
                ));
                continue;
            }
            let grouped = r.get("group").is_some()
                || current.as_ref().is_some_and(|c| c.get("group").is_some());
            if grouped
                && current
                    .as_ref()
                    .is_none_or(|c| c.get("group") != r.get("group") || !eligible(c))
            {
                skipped.push(skip(r, "group selection changed while sorting"));
                continue;
            }
            let working = self.deps.working(&field(r, "repoId"));
            let target = current.clone().unwrap_or_else(|| r.clone());
            let res = {
                let mut st = self.st();
                enqueue(
                    &st.entries,
                    &target,
                    (self.now)(),
                    Some(&QueueFlags::default()),
                    &working,
                )
                .map(|e| st.entries = e)
            };
            match res {
                Ok(()) => {
                    self.tell(&rid, "queued to land");
                    queued.push(rid);
                }
                Err(e) => skipped.push(skip(r, &e.message)),
            }
        }
        if !queued.is_empty() {
            drop(self.save_queue(&field(&ready[0], "repoPath")));
            self.publish();
            self.kick(repo_id);
        }
        json!({ "queued": queued, "skipped": skipped })
    }

    /// `fix()`: "fix it" on a sent-back entry: a run on the same branch
    /// that resumes the last session with the reason.
    pub async fn fix(&self, id: &str, how: FixHow) -> Result<Value, LandError> {
        let rec = self.find(id);
        let entry = rec.as_ref().and_then(|r| {
            self.st()
                .entries
                .iter()
                .find(|e| id_of(e) == id_of(r))
                .cloned()
        });
        let (Some(rec), Some(entry)) = (rec, entry) else {
            return Err(LandError::with("no sent-back entry by that id", 404));
        };
        if !sent_back(&entry) {
            return Err(LandError::new(format!(
                "it is {}, not sent back",
                field(&entry, "state")
            )));
        }
        // a double tap's second "fix it" gets this answer whether it comes
        // while the first starts or after
        let going =
            str_at(&entry, "fixing").is_some_and(|f| !f.is_empty() && self.deps.run_active(f));
        let eid = id_of(&entry);
        if going || !self.st().fix_starting.insert(eid.clone()) {
            return Err(LandError::new("a fix is going already"));
        }
        let starting = FixStarting { hub: self, id: eid };
        let run = self.deps.start_fix(&rec, &entry, how).await;
        drop(starting);
        let run = run?;
        let word = {
            let mut st = self.st();
            let now = (self.now)();
            let eid = id_of(&entry);
            st.entries = st
                .entries
                .iter()
                .map(|e| {
                    if id_of(e) != eid {
                        return e.clone();
                    }
                    let mut m = e.as_object().cloned().unwrap_or_default();
                    m.shift_remove("waiting");
                    m.insert(
                        "fixing".into(),
                        run.get("id").cloned().unwrap_or(Value::Null),
                    );
                    m.insert("updatedAt".into(), num(now));
                    Value::Object(m)
                })
                .collect();
            land_word(&entry, &st.entries)
        };
        self.tell(&id_of(&rec), &format!("fix started: {word}"));
        drop(self.save_queue(&field(&rec, "repoPath")));
        self.publish();
        Ok(run)
    }

    /// `heldStarts()`: the "fix it" runs waiting to start again after the
    /// limit.
    pub fn held_starts(&self) -> Vec<Value> {
        self.st()
            .entries
            .iter()
            .filter(|e| e.get("waiting").is_some())
            .map(|e| {
                json!({
                    "id": format!("fix:{}", id_of(e)),
                    "what": format!("fix it: {}", field(e, "branch")),
                    "repoId": e["repoId"],
                    "priority": "normal",
                    "why": e["waiting"],
                    "since": e["updatedAt"],
                })
            })
            .collect()
    }

    /// `wake()`: each fix that stopped at the limit starts again as normal
    /// work when `go` says so.
    pub fn wake(&self, go: &dyn Fn() -> bool) {
        {
            let st = self.st();
            if matches!(st.recovery, Recovery::Records(_)) || st.stopped {
                return;
            }
        }
        if !go() {
            return;
        }
        let waiting: Vec<String> = {
            let st = self.st();
            st.entries
                .iter()
                .filter(|e| {
                    e.get("waiting").is_some()
                        && !truthy_at(e, "fixing")
                        && !st.fix_starting.contains(&id_of(e))
                })
                .map(id_of)
                .collect()
        };
        for id in waiting {
            let me = self.arc();
            self.track(async move {
                if let Err(err) = me
                    .fix(
                        &id,
                        FixHow {
                            priority: Some("normal".into()),
                        },
                    )
                    .await
                {
                    if !err.message.starts_with("waiting for capacity") {
                        eprintln!("landing: fix {id} again: {}", err.message);
                        return;
                    }
                    {
                        let mut st = me.st();
                        for e in st.entries.iter_mut() {
                            if id_of(e) == id
                                && e.get("waiting").is_some()
                                && !truthy_at(e, "fixing")
                            {
                                *e = with(e, "waiting", json!(err.message));
                            }
                        }
                    }
                    me.publish();
                }
            });
        }
    }

    /// `drop()`: a sent-back entry, its branch and its worktree given up.
    pub async fn drop_branch(&self, id: &str, why: Option<&str>) -> Result<(), LandError> {
        let _turn = self.pr_open.read().await;
        let rec = self.find(id);
        if let Some(r) = &rec
            && r.get("pr").is_some()
            && self.deps.pr_held(&id_of(r))
        {
            return Err(LandError::new(format!(
                "PR #{} is open and canopy watches it; close the PR from its run's sheet first",
                canopy_core::js::template(r.get("pr"))
            )));
        }
        let key = rec.as_ref().map(id_of).unwrap_or_else(|| id.to_string());
        let entry = self.st().entries.iter().find(|e| id_of(e) == key).cloned();
        if entry
            .as_ref()
            .is_some_and(|e| in_queue(e) && str_at(e, "state") != Some("judge"))
        {
            return Err(LandError::new(
                "it is in the queue; wait for it to land or come back",
            ));
        }
        if rec
            .as_ref()
            .is_some_and(|r| self.deps.run_active(&field(r, "runId")))
        {
            return Err(LandError::new("the run is still going"));
        }
        let Some(target) = rec.or(entry) else {
            return Err(LandError::with("nothing by that id", 404));
        };
        let tid = id_of(&target);
        let dir = field(&target, "dir");
        let repo_path = field(&target, "repoPath");
        self.free_tree(&tid, &dir)
            .await
            .map_err(|e| LandError::with(e, 500))?;
        self.not_busy(&dir).await?;
        if let Err(e) = remove_run_tree(&repo_path, &dir, str_at(&target, "branch"), None).await {
            return Err(LandError::new(e));
        }
        self.deps.tree_removed(&repo_path);
        self.st().entries.retain(|e| id_of(e) != tid);
        self.end(&tid, "dropped", "dropped with its worktree");
        let _ = self.drop_run(&tid).await;
        let _ = self.save_queue(&repo_path).await;
        self.deps.dropped(&tid);
        if let Some(w) = why {
            let n = self.held_notice(
                &target,
                &format!("not picked: {}, {w}", field(&target, "branch")),
            );
            self.notice(n);
            let _ = self.save_notices().await;
        }
        self.publish();
        Ok(())
    }

    /// `orphan()`: an orphaned worktree removed, or queued as a run of its
    /// own.
    pub async fn orphan(
        &self,
        dir: &str,
        action: &str,
        assert_owner: Option<&(dyn Fn() -> Result<(), String> + Send + Sync)>,
    ) -> Result<(), LandError> {
        let Some(o) = self
            .st()
            .orphans
            .iter()
            .find(|x| str_at(x, "dir") == Some(dir))
            .cloned()
        else {
            return Err(LandError::with("no orphaned worktree there", 404));
        };
        let owner = || assert_owner.map_or(Ok(()), |f| f()).map_err(LandError::new);
        if action == "remove" {
            owner()?;
            let _ = self.deps.stop_tree(dir).await;
            self.not_busy(dir).await?;
            owner()?;
            match str_at(&o, "repoPath") {
                Some(rp) => {
                    let branch = current_branch(dir).await;
                    owner()?;
                    if branch.as_deref() != str_at(&o, "branch") {
                        return Err(LandError::new(
                            "orphaned worktree changed branch; refresh before removing",
                        ));
                    }
                    remove_run_tree(rp, dir, str_at(&o, "branch"), assert_owner)
                        .await
                        .map_err(LandError::new)?;
                    owner()?;
                    self.deps.tree_removed(rp);
                }
                None => {
                    owner()?;
                    let d = dir.to_string();
                    let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(d)).await;
                }
            }
            owner()?;
            self.st().orphans.retain(|x| str_at(x, "dir") != Some(dir));
            self.publish();
            return Ok(());
        }
        let (Some(repo_path), Some(branch)) = (str_at(&o, "repoPath"), str_at(&o, "branch")) else {
            return Err(LandError::new(
                "only a clean worktree with commits can be queued",
            ));
        };
        if o["queueable"] != json!(true) {
            return Err(LandError::new(
                "only a clean worktree with commits can be queued",
            ));
        }
        let Some(repo) = self.deps.repo_by_path(repo_path).await else {
            return Err(LandError::new(format!("{repo_path} is not in the tree")));
        };
        let Some(target) = default_branch(repo_path).await else {
            return Err(LandError::new("its repo has no main or master to land on"));
        };
        let name = basename(dir);
        let safe = !name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        let id = if safe { name.clone() } else { random8() };
        let mb = git_with(
            repo_path,
            &["merge-base", &target, branch],
            GitTimeout::default(),
            &[],
        )
        .await;
        let base = match mb.stdout.trim() {
            "" => target.clone(),
            b => b.to_string(),
        };
        let rec = json!({
            "id": id,
            "runId": id,
            "repoId": repo.id,
            "repoPath": repo_path,
            "branch": branch,
            "target": target,
            "base": base,
            "dir": dir,
            "note": format!("orphaned worktree {name}"),
            "verb": "orphan",
            "harness": "claude",
            "state": "ready",
            "startedAt": num(self.now()),
        });
        put(&mut self.st().runs, rec);
        let _ = self.save_run(&id).await;
        self.st().orphans.retain(|x| str_at(x, "dir") != Some(dir));
        self.land(&id, None, false).await.map(|_| ())
    }

    /// `kick()`: works a repo's queue, one loop at a time; a kick while it
    /// runs asks for another pass after it.
    pub fn kick(&self, repo_id: &str) {
        {
            let mut st = self.st();
            if matches!(st.recovery, Recovery::Records(_)) || st.stopped {
                return;
            }
            if st.loops.contains(repo_id) {
                st.again.insert(repo_id.to_string());
                return;
            }
            st.loops.insert(repo_id.to_string());
        }
        let me = self.arc();
        let repo = repo_id.to_string();
        self.track(async move {
            loop {
                me.st().again.remove(&repo);
                me.work(&repo).await;
                let st = me.st();
                if !(st.again.contains(&repo) && !st.stopped) {
                    break;
                }
            }
            me.st().loops.remove(&repo);
        });
    }

    /// `update()`: one entry replaced, the landed past ten pruned, saved
    /// and sent.
    fn update(&self, e: Value) -> Value {
        {
            let mut st = self.st();
            let id = id_of(&e);
            for x in st.entries.iter_mut() {
                if id_of(x) == id {
                    *x = e.clone();
                }
            }
            if str_at(&e, "state") == Some("landed") {
                st.entries = prune_landed(&st.entries);
            }
        }
        drop(self.save_queue(&field(&e, "repoPath")));
        self.publish();
        e
    }

    fn step(&self, e: &Value, ev: LandEvent) -> Value {
        self.update(advance(e, &ev, self.now()))
    }

    fn hold_repo(&self, repo_id: &str, repo_path: &str, why: &str) {
        {
            let mut st = self.st();
            st.entries = hold_all(&st.entries, repo_id, why, (self.now)());
        }
        drop(self.save_queue(repo_path));
        self.publish();
    }

    /// `work()`: a repo's queued entries, one turn at a time.
    async fn work(&self, repo_id: &str) {
        loop {
            let e = {
                let st = self.st();
                if st.stopped {
                    return;
                }
                match next_entry(&st.entries, repo_id) {
                    Some(e) => e.clone(),
                    None => return,
                }
            };
            let repo_path = field(&e, "repoPath");
            let target = field(&e, "target");
            if current_branch(&repo_path).await.as_deref() != Some(target.as_str()) {
                self.hold_repo(repo_id, &repo_path, &format!("checkout not on {target}"));
                return;
            }
            let gates = match read_gates(&repo_path) {
                Ok(g) => g,
                Err(err) => {
                    if err.unheld {
                        self.mark_unsure(&format!("{repo_path}'s gates file is not JSON"));
                    }
                    self.hold_repo(repo_id, &repo_path, &err.message);
                    return;
                }
            };
            let settings = match read_scenario_settings(&repo_path).await {
                Ok(s) => s,
                Err(f) => {
                    if f.unheld {
                        self.mark_unsure(&format!("{repo_path}'s scenarios file is not JSON"));
                    }
                    self.hold_repo(repo_id, &repo_path, &f.error);
                    return;
                }
            };
            let set = match read_scenario_set(&self.places.scenarios_root, &repo_path).await {
                Ok(s) => s,
                Err(e) => {
                    self.hold_repo(repo_id, &repo_path, &e);
                    return;
                }
            };
            self.turn(e, &gates, &set, &settings).await;
        }
    }

    /// `recheck()`: why an entry may not land as rebased, or None.
    async fn recheck(&self, e: &Value) -> Option<String> {
        let id = id_of(e);
        if !self.st().runs.iter().any(|r| id_of(r) == id) {
            return None;
        }
        let Some(review) = self.resort(&id).await else {
            return Some("its diff could not be sorted after the rebase".into());
        };
        if truthy_at(e, "auto") && str_at(&review, "verdict") != Some("auto") {
            return Some(format!("after the rebase it {}", review_word(&review)));
        }
        if str_at(&review, "verdict") == Some("approve")
            && e.get("approved") != review.get("sensitiveId")
        {
            return Some(if truthy_at(e, "approved") {
                "the sensitive files changed since you approved them; look again".into()
            } else {
                format!("after the rebase it {}", review_word(&review))
            });
        }
        None
    }

    /// `turn()`: one entry's turn: rebase, setup, gates, scenarios,
    /// fast-forward.
    async fn turn(
        &self,
        start: Value,
        gates: &Value,
        set: &ScenarioSet,
        settings: &ScenarioSettings,
    ) {
        let gate_list: Vec<Value> = gates["gates"].as_array().cloned().unwrap_or_default();
        let gate_name = |i: usize| gate_list.get(i).map(|g| field(g, "name"));
        let setup = gates
            .get("setup")
            .and_then(Value::as_str)
            .map(str::to_string);
        let commands: Vec<_> = set
            .scenarios
            .iter()
            .filter(|s| s.kind == "command")
            .collect();
        let mut e = self.step(&start, LandEvent::Begin);
        loop {
            let repo_path = field(&e, "repoPath");
            let dir = field(&e, "dir");
            let id = id_of(&e);
            let head = rev_of(&repo_path, "HEAD").await;
            let before = rev_of(&dir, "HEAD").await;
            let (Some(head), Some(before)) = (head.clone(), before) else {
                let why = if head.is_none() {
                    "the main checkout has no HEAD"
                } else {
                    "the worktree is gone"
                };
                self.step(&e, LandEvent::Hold(why.into()));
                return;
            };
            match rebase_onto(&dir, &head, None).await {
                Rebase::Conflict(files) => {
                    let n = files.len();
                    let back = self.step(&e, LandEvent::Conflict(files));
                    self.tell(
                        &id_of(&back),
                        &format!(
                            "sent back: conflict in {n} file{}",
                            if n == 1 { "" } else { "s" }
                        ),
                    );
                    return;
                }
                Rebase::Error(err) => {
                    self.step(&e, LandEvent::Hold(format!("rebase failed: {err}")));
                    return;
                }
                Rebase::Ok => {}
            }
            // sorted again on the new main with the rules it holds now
            if let Some(held) = self.recheck(&e).await {
                {
                    let mut st = self.st();
                    st.entries = unqueue(&st.entries, &id);
                }
                let n = self.held_notice(&e, &held);
                self.notice(n);
                drop(self.save_queue(&repo_path));
                self.publish();
                return;
            }
            let after = rev_of(&dir, "HEAD").await;
            let moved: Vec<String> = match &after {
                Some(a) if *a != before => git_with(
                    &dir,
                    &["diff", "--name-only", &before, a],
                    GitTimeout::default(),
                    &[],
                )
                .await
                .stdout
                .split('\n')
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect(),
                _ => vec![],
            };
            let needs_setup = setup.is_some() && touches_lockfile(&moved);
            let first = gate_name(0);
            let no_gates = str_at(gates, "source") == Some("none")
                && set.scenarios.is_empty()
                && set.errors.is_empty();
            e = self.step(
                &e,
                LandEvent::Rebased {
                    setup: needs_setup,
                    first: first.clone(),
                    no_gates,
                },
            );
            if str_at(&e, "state") == Some("setup")
                && let Some(line) = &setup
            {
                let r = self.deps.check(&dir, line).await;
                if r.exit != Some(0) {
                    let back = self.step(
                        &e,
                        LandEvent::Red {
                            gate: "setup".into(),
                            output: r.output,
                        },
                    );
                    self.tell(&id_of(&back), "sent back: setup failed");
                    return;
                }
                e = self.step(&e, LandEvent::SetUp(first.clone()));
            }
            let mut i = 0;
            while str_at(&e, "state") == Some("gate") {
                let g = gate_list.get(i).cloned().unwrap_or(Value::Null);
                let name = field(&g, "name");
                let r = self.deps.check(&dir, &field(&g, "run")).await;
                if r.exit != Some(0) {
                    let back = self.step(
                        &e,
                        LandEvent::Red {
                            gate: name.clone(),
                            output: r.said(),
                        },
                    );
                    self.tell(&id_of(&back), &format!("sent back: {name} failed"));
                    return;
                }
                e = self.step(&e, LandEvent::GateOk(gate_name(i + 1)));
                i += 1;
            }
            // the holdout scenarios run on a copy of the set the run never
            // saw; a broken file is the first red, commands precede judges
            let first_scenario = set
                .errors
                .first()
                .map(|(f, _)| f.clone())
                .or_else(|| commands.first().map(|s| s.name.clone()))
                .or_else(|| {
                    set.scenarios
                        .iter()
                        .find(|s| s.kind == "judge")
                        .map(|s| s.name.clone())
                });
            if str_at(&e, "state") == Some("landing")
                && let Some(fs) = first_scenario
            {
                e = self.step(&e, LandEvent::Scenarios(fs));
                let cur = Arc::new(Mutex::new(e.clone()));
                let set_dir = set_dir_of(&self.places.scenarios_root, &repo_path);
                let clock = || canopy_core::types::now_ms() as f64;
                let after_head = after.clone().unwrap_or_default();
                let me = self.arc();
                let cur2 = cur.clone();
                let mut on_done = move |r: &Value, next: Option<&str>| {
                    if r["ok"] == json!(true) || str_at(r, "kind") == Some("judge") {
                        let now = cur2.lock().unwrap_or_else(|p| p.into_inner()).clone();
                        let stepped =
                            me.step(&now, LandEvent::ScenarioOk(next.map(str::to_string)));
                        *cur2.lock().unwrap_or_else(|p| p.into_inner()) = stepped;
                    }
                };
                let pass = run_scenario_set(
                    ScenarioPass {
                        dir: &dir,
                        set_dir: &set_dir,
                        set,
                        settings,
                        run: self.deps.scenario(),
                        judge: self.deps.judge(),
                        evidence: self.deps.evidence(),
                        skip_judge: e["skipJudge"] == json!(true),
                        head: &after_head,
                        now: self.now(),
                        clock: &clock,
                    },
                    &mut on_done,
                )
                .await;
                e = cur.lock().unwrap_or_else(|p| p.into_inner()).clone();
                let pass = match pass {
                    Ok(p) => p,
                    Err(err) => {
                        self.step(
                            &e,
                            LandEvent::Hold(format!("scenarios could not run: {err}")),
                        );
                        return;
                    }
                };
                let had = self.st().runs.iter().find(|r| id_of(r) == id).cloned();
                if let Some(rec) = had {
                    let upd = with(&rec, "scenarios", pass.clone());
                    {
                        let mut st = self.st();
                        put(&mut st.runs, upd.clone());
                        st.written.insert(id.clone(), upd.to_string());
                    }
                    drop(self.save_run(&id));
                }
                e = self.update(with(&e, "scenarios", pass.clone()));
                let results: Vec<Value> = pass["results"].as_array().cloned().unwrap_or_default();
                if let Some(red) = results
                    .iter()
                    .find(|r| str_at(r, "kind") == Some("command") && r["ok"] != json!(true))
                {
                    let gate = format!("{SCENARIO_GATE}{}", field(red, "name"));
                    let output = str_at(red, "tail").unwrap_or("").to_string();
                    let back = self.step(
                        &e,
                        LandEvent::Red {
                            gate: gate.clone(),
                            output,
                        },
                    );
                    self.tell(&id_of(&back), &format!("sent back: {gate} failed"));
                    return;
                }
                if let Some(u) = results
                    .iter()
                    .find(|r| r.get("unjudged").is_some_and(|x| !x.is_null()))
                {
                    self.step(
                        &e,
                        LandEvent::Unjudged {
                            name: field(u, "name"),
                            why: field(u, "unjudged"),
                        },
                    );
                    return;
                }
                let score = pass["score"].as_f64().unwrap_or(0.0);
                if score < settings.minimum {
                    let gate = score_gate(score, settings.minimum);
                    let back = self.step(
                        &e,
                        LandEvent::Red {
                            gate: gate.clone(),
                            output: score_output(&results),
                        },
                    );
                    self.tell(&id_of(&back), &format!("sent back: {gate} failed"));
                    return;
                }
            }
            let target = field(&e, "target");
            if current_branch(&repo_path).await.as_deref() != Some(target.as_str()) {
                self.step(&e, LandEvent::Hold(format!("checkout not on {target}")));
                return;
            }
            if rev_of(&repo_path, "HEAD").await.as_deref() != Some(head.as_str()) {
                e = self.step(&e, LandEvent::Moved);
                if str_at(&e, "state") == Some("moved") {
                    self.tell(&id_of(&e), "sent back: main kept moving");
                    return;
                }
                continue;
            }
            // a server going down lands nothing more: the next start takes
            // the entry's turn again from the rebase
            if self.st().stopped {
                return;
            }
            match ff_main(&repo_path, &field(&e, "branch")).await {
                FastForward::Busy(files) => {
                    self.step(&e, LandEvent::Busy(files));
                    return;
                }
                FastForward::Moved => {
                    e = self.step(&e, LandEvent::Moved);
                    if str_at(&e, "state") == Some("moved") {
                        self.tell(&id_of(&e), "sent back: main kept moving");
                        return;
                    }
                    continue;
                }
                FastForward::Error(err) => {
                    self.step(&e, LandEvent::Hold(err));
                    return;
                }
                FastForward::Ok => {}
            }
            let landed = rev_of(&repo_path, "HEAD")
                .await
                .or(after)
                .unwrap_or_default();
            self.step(&e, LandEvent::Landed(landed.clone()));
            if truthy_at(&e, "auto") {
                let mut n = Map::new();
                n.insert("entry".into(), json!(id));
                n.insert(
                    "repoId".into(),
                    e.get("repoId").cloned().unwrap_or(Value::Null),
                );
                n.insert(
                    "branch".into(),
                    e.get("branch").cloned().unwrap_or(Value::Null),
                );
                if let Some(note) = e.get("note") {
                    n.insert("note".into(), note.clone());
                }
                n.insert("kind".into(), json!("landed"));
                n.insert("head".into(), json!(landed));
                self.notice(n);
            }
            self.end(&id, "landed", &format!("landed on {target}"));
            // the branch has landed: a stop that fails keeps the worktree, as
            // an orphan to clear, and undoes nothing
            if let Err(err) = self.free_tree(&id, &dir).await {
                self.tell(
                    &id,
                    &format!("could not stop what runs in the worktree: {err}"),
                );
            }
            if self.deps.tree_busy(&dir).await {
                self.tell(
                    &id,
                    &format!("a task still runs in {dir}, so the worktree was kept"),
                );
            } else if self.deps.sides_in(&dir) > 0 {
                self.st().held.push(Held {
                    dir: dir.clone(),
                    repo_path: repo_path.clone(),
                    branch: field(&e, "branch"),
                });
                self.tell(
                    &id,
                    "a side question still works in the worktree, so it goes when that chat ends",
                );
            } else {
                if let Err(err) =
                    remove_run_tree(&repo_path, &dir, str_at(&e, "branch"), None).await
                {
                    log(&err);
                }
                self.deps.tree_removed(&repo_path);
            }
            let _ = self.drop_run(&id).await;
            self.publish();
            return;
        }
    }

    /// `dryGates()`: a ready member checked in its existing worktree
    /// (best-of-N): setup, gates and scenarios, never queued, rebased or
    /// landed; the pass saved on its record.
    pub async fn dry_gates(&self, origin: &str) -> Result<Value, String> {
        let rec = self.find(origin).ok_or("no branch by that id")?;
        if str_at(&rec, "state") != Some("ready") {
            return Err("only a ready branch can be dry-checked".into());
        }
        let dir = field(&rec, "dir");
        let repo_path = field(&rec, "repoPath");
        let head = rev_of(&dir, "HEAD")
            .await
            .ok_or("the branch worktree has no HEAD")?;
        let gates = read_gates(&repo_path).map_err(|e| e.message)?;
        let settings = read_scenario_settings(&repo_path)
            .await
            .map_err(|f| f.error)?;
        let set = read_scenario_set(&self.places.scenarios_root, &repo_path).await?;
        let mut gate_result = json!({ "ok": true });
        let changed = git_with(
            &dir,
            &["diff", "--name-only", &field(&rec, "base"), &head],
            GitTimeout::default(),
            &[],
        )
        .await;
        if changed.code != 0 {
            return Err("could not inspect branch changes for setup".into());
        }
        let changed_paths: Vec<&str> = changed
            .stdout
            .split('\n')
            .filter(|l| !l.is_empty())
            .collect();
        let red = |gate: &str, r: &CheckOutcome| json!({ "ok": false, "red": gate, "tail": tail(&r.said()) });
        if let Some(line) = gates.get("setup").and_then(Value::as_str)
            && touches_lockfile(&changed_paths)
        {
            let r = self.deps.check(&dir, line).await;
            if r.exit != Some(0) {
                gate_result = red("setup", &r);
            }
        }
        if gate_result["ok"] == json!(true) {
            for g in gates["gates"].as_array().cloned().unwrap_or_default() {
                let r = self.deps.check(&dir, &field(&g, "run")).await;
                if r.exit != Some(0) {
                    gate_result = red(&field(&g, "name"), &r);
                    break;
                }
            }
        }
        let mut scenarios: Option<Value> = None;
        if gate_result["ok"] == json!(true) && (!set.scenarios.is_empty() || !set.errors.is_empty())
        {
            let set_dir = set_dir_of(&self.places.scenarios_root, &repo_path);
            let clock = || canopy_core::types::now_ms() as f64;
            let pass = run_scenario_set(
                ScenarioPass {
                    dir: &dir,
                    set_dir: &set_dir,
                    set: &set,
                    settings: &settings,
                    run: self.deps.scenario(),
                    judge: self.deps.judge(),
                    evidence: self.deps.evidence(),
                    skip_judge: false,
                    head: &head,
                    now: self.now(),
                    clock: &clock,
                },
                &mut |_, _| {},
            )
            .await?;
            let results = pass["results"].as_array().cloned().unwrap_or_default();
            let ineligible = results.iter().find(|r| {
                (str_at(r, "kind") == Some("command") && r["ok"] != json!(true))
                    || (str_at(r, "kind") == Some("judge") && r.get("unjudged").is_some())
            });
            if let Some(x) = ineligible {
                let detail = if str_at(x, "kind") == Some("judge") {
                    x.get("unjudged")
                } else {
                    x.get("tail")
                };
                let mut m = Map::new();
                m.insert("ok".into(), json!(false));
                m.insert(
                    "red".into(),
                    json!(format!("{SCENARIO_GATE}{}", field(x, "name"))),
                );
                if let Some(d) = detail.filter(|d| !d.is_null()) {
                    m.insert("tail".into(), d.clone());
                }
                gate_result = Value::Object(m);
            }
            scenarios = Some(pass);
        }
        let mut dry = Map::new();
        dry.insert("head".into(), json!(head));
        dry.insert("gates".into(), gate_result.clone());
        if let Some(s) = &scenarios {
            dry.insert("scenarios".into(), s.clone());
        }
        dry.insert("minimum".into(), num(settings.minimum));
        let rid = id_of(&rec);
        let current = self.st().runs.iter().find(|r| id_of(r) == rid).cloned();
        let Some(current) = current else {
            return Err("branch record disappeared during dry check".into());
        };
        let upd = with(&current, "dry", Value::Object(dry));
        {
            let mut st = self.st();
            put(&mut st.runs, upd.clone());
            st.written.insert(rid.clone(), upd.to_string());
        }
        let _ = self.save_run(&rid).await;
        self.publish();
        let mut out = Map::new();
        out.insert("branch".into(), rec["branch"].clone());
        out.insert("base".into(), rec["base"].clone());
        out.insert("head".into(), json!(head));
        out.insert("gates".into(), gate_result);
        if let Some(s) = scenarios {
            out.insert(
                "scenarios".into(),
                json!({ "score": s["score"], "passed": s["passed"], "total": s["total"] }),
            );
        }
        out.insert("minimum".into(), num(settings.minimum));
        Ok(Value::Object(out))
    }

    /// `diff()`: one file's diff as the run's latest sort saw it. Only a
    /// path the sort listed, so the route never reads any other file.
    pub async fn diff(&self, id: &str, path: &str) -> Result<Value, LandError> {
        let Some(rec) = self.find(id) else {
            return Err(LandError::with("no branch run by that id", 404));
        };
        let review = rec.get("review").filter(|r| r.is_object());
        let file = review.and_then(|r| {
            r["files"]
                .as_array()
                .and_then(|fs| fs.iter().find(|f| str_at(f, "path") == Some(path)).cloned())
        });
        let (Some(review), Some(f)) = (review, file) else {
            return Err(LandError::with(
                "that file is not in the run's sorted diff",
                404,
            ));
        };
        let mut paths: Vec<String> = vec![];
        if let Some(from) = f.get("from").filter(|v| !v.is_null()) {
            paths.push(canopy_core::js::template(Some(from)));
        }
        paths.push(field(&f, "path"));
        let base = field(review, "base");
        let head = field(review, "head");
        let mut args: Vec<&str> =
            vec!["diff", "--no-ext-diff", "--no-textconv", &base, &head, "--"];
        args.extend(paths.iter().map(String::as_str));
        let r = git_with(&field(&rec, "dir"), &args, GitTimeout::from(60_000), &[]).await;
        if r.code != 0 {
            let last = r
                .stderr
                .trim()
                .rsplit('\n')
                .next()
                .unwrap_or("")
                .to_string();
            return Err(LandError::with(format!("git diff: {last}"), 500));
        }
        Ok(json!({ "path": path, "diff": r.stdout }))
    }

    /// `busy()`: whether anything is mid-turn.
    pub fn busy(&self) -> bool {
        self.st().entries.iter().any(working)
    }

    /// `busy(repoPath)`: whether `repo_path` has a mid-turn queue entry.
    pub fn busy_repo(&self, repo_path: &str) -> bool {
        self.st()
            .entries
            .iter()
            .any(|e| str_at(e, "repoPath") == Some(repo_path) && working(e))
    }

    /// The entry for a branch by its record's id or its own.
    fn entry_for_branch(&self, origin: &str) -> Option<Value> {
        self.st()
            .entries
            .iter()
            .find(|e| id_of(e) == origin)
            .cloned()
    }
}

/* ---------- canopy-server's own deps ---------- */

/// `runGate()` (core's `check.rs`): a landing gate in a worktree under `gateEnv`.
pub async fn run_gate(dir: &str, command: &str) -> CheckOutcome {
    let r = canopy_core::check::run_gate(dir, command).await;
    CheckOutcome {
        exit: Some(r.exit as i32),
        output: r.output,
    }
}

/// `runScenario()` (core's `check.rs`): a scenario's line, `runGate`'s
/// environment with `SCENARIO_DIR` over it, under the set's timeout.
pub struct RunScenario;

impl ScenarioRunner for RunScenario {
    fn run<'a>(
        &'a self,
        cwd: &'a str,
        line: &'a str,
        set_dir: &'a str,
        timeout_ms: u64,
    ) -> Fut<'a, Result<CheckOutcome, String>> {
        Box::pin(async move {
            let r = canopy_core::check::run_scenario(cwd, line, set_dir, timeout_ms).await;
            Ok(CheckOutcome {
                exit: Some(r.exit as i32),
                output: r.output,
            })
        })
    }
}

/// canopy-server's deps: the scan's repos, the event stream, gates and
/// scenario lines run here, and once served (`me`) the runner, the work
/// ledger and the live collisions (`branches.rs`). Nothing of the flows,
/// PRs, groups or tasks it does not hold.
pub struct ServerDeps {
    pub repos: Arc<tokio::sync::RwLock<canopy_core::types::ScanResult>>,
    pub events: tokio::sync::broadcast::Sender<String>,
    /// the served state, for the runner's parts
    pub me: crate::branches::Me,
    runner: RunScenario,
    /// Jev where a gateway key is set (`jevScenario`), none where it is not
    jev: Option<Arc<dyn ScenarioJudge>>,
}

impl ServerDeps {
    pub fn new(
        repos: Arc<tokio::sync::RwLock<canopy_core::types::ScanResult>>,
        events: tokio::sync::broadcast::Sender<String>,
        jev: Option<Arc<dyn ScenarioJudge>>,
    ) -> Self {
        Self {
            repos,
            events,
            me: Arc::default(),
            runner: RunScenario,
            jev,
        }
    }

    fn state(&self) -> Option<Arc<AppState>> {
        self.me.get().and_then(Weak::upgrade)
    }
}

pub fn group_frame(info: Value, groups: Vec<Value>) -> String {
    jsjson::to_js(&json!({"type": "landing", "landing": with_groups(info, groups)})).to_string()
}

fn with_groups(mut info: Value, groups: Vec<Value>) -> Value {
    info["groups"] = Value::Array(groups);
    info
}

impl LandingDeps for ServerDeps {
    fn groups(&self) -> Option<Vec<Value>> {
        let Some(s) = self.state() else {
            return Some(Vec::new());
        };
        if s.groups.unsure() {
            return None;
        }
        Some(s.groups.info())
    }

    fn group_bulk_eligible(&self, rec: &Value) -> bool {
        self.state().is_some_and(|s| s.groups.can_bulk_land(rec))
    }

    fn broadcast(&self, info: Value) {
        if let Some(groups) = self.groups() {
            let _ = self.events.send(group_frame(info.clone(), groups));
        }
        if let Some(s) = self.state() {
            crate::branches::landing_heard(&s, &info);
        }
    }

    fn stop_tree<'a>(&'a self, dir: &'a str) -> Fut<'a, Result<Vec<String>, String>> {
        Box::pin(async move {
            let Some(s) = self.state() else {
                return Err("server is stopping".into());
            };
            s.tasks.lock().await.end_tree(dir).await
        })
    }

    fn tree_busy<'a>(&'a self, dir: &'a str) -> Fut<'a, bool> {
        Box::pin(async move {
            let Some(s) = self.state() else {
                return false;
            };
            s.tasks.lock().await.busy(dir)
        })
    }

    fn sides_in(&self, dir: &str) -> usize {
        self.state().map_or(0, |s| s.runs.runner.sides_in(dir))
    }

    fn run_active(&self, id: &str) -> bool {
        self.state()
            .is_some_and(|s| crate::branches::run_going(&s, id))
    }

    fn open_pr<'a>(&'a self, id: &'a str) -> Fut<'a, Result<(), String>> {
        Box::pin(async move {
            let s = self
                .state()
                .ok_or_else(|| "server is stopping".to_owned())?;
            crate::prs::open_pr(&s, id, false)
                .await
                .map(|_| ())
                .map_err(|(_, why)| why)
        })
    }

    fn dropped(&self, id: &str) {
        if let Some(s) = self.state() {
            s.prs.forget_branch(id);
        }
    }

    fn pr_held(&self, id: &str) -> bool {
        self.state().is_some_and(|s| s.prs.holds(id))
    }

    fn work_note(&self, id: &str, text: &str) {
        if let Some(s) = self.state() {
            s.branches.work.note(id, text, "canopy");
        }
    }

    fn work_close(&self, id: &str, state: &str, text: &str) {
        if let Some(s) = self.state() {
            s.branches.work.close(id, state, text, "canopy");
        }
    }

    fn collisions(&self) -> Vec<Value> {
        self.state()
            .map(|s| s.branches.collisions.list())
            .unwrap_or_default()
    }

    fn working(&self, repo_id: &str) -> Vec<Touched> {
        self.state()
            .map(|s| s.branches.collisions.working(repo_id))
            .unwrap_or_default()
    }

    fn limited_words(&self, limited: Option<&Value>, now: f64) -> String {
        let l = limited.and_then(canopy_core::capacity::Limited::from_value);
        canopy_core::capacity::limited_words(l.as_ref(), now)
    }

    fn branch_busy(&self, origin: &str) -> bool {
        self.state()
            .is_some_and(|s| crate::branches::branch_busy(&s, origin))
    }

    fn flow_stopped(&self, origin: &str) -> bool {
        self.state()
            .is_some_and(|s| s.branches.flows.get().is_some_and(|f| f.stopped_on(origin)))
    }

    fn follow_up<'a>(&'a self, rec: &'a Value, said: &'a str) -> Fut<'a, Result<Value, LandError>> {
        Box::pin(async move {
            let Some(s) = self.state() else {
                return Err(LandError::with("the server is stopping", 503));
            };
            crate::branches::start_followup_run(&s, rec, said)
                .await
                .map(|run| serde_json::to_value(run).unwrap_or(Value::Null))
                .map_err(|e| e.land_error())
        })
    }

    fn repo<'a>(&'a self, id: &'a str) -> Fut<'a, Option<Repo>> {
        Box::pin(async move {
            self.repos
                .read()
                .await
                .repos
                .iter()
                .find(|r| r.id == id)
                .cloned()
        })
    }

    fn repo_by_path<'a>(&'a self, path: &'a str) -> Fut<'a, Option<Repo>> {
        Box::pin(async move {
            let t = self.repos.read().await;
            canopy_core::worktree::repo_at_path(&t.repos, path).cloned()
        })
    }

    fn check<'a>(&'a self, cwd: &'a str, line: &'a str) -> Fut<'a, CheckOutcome> {
        Box::pin(run_gate(cwd, line))
    }

    fn start_fix<'a>(
        &'a self,
        rec: &'a Value,
        entry: &'a Value,
        how: FixHow,
    ) -> Fut<'a, Result<Value, LandError>> {
        Box::pin(async move {
            let Some(s) = self.state() else {
                return Err(LandError::with("the server is stopping", 503));
            };
            crate::branches::landing_fix(&s, rec, entry, how.priority)
                .await
                .map(|run| serde_json::to_value(run).unwrap_or(Value::Null))
                .map_err(|e| e.land_error())
        })
    }

    fn scenario(&self) -> &dyn ScenarioRunner {
        &self.runner
    }

    fn judge(&self) -> Option<&dyn ScenarioJudge> {
        self.jev.as_deref()
    }

    fn tree_removed(&self, repo_path: &str) {
        if let Some(s) = self.state() {
            s.warm.poke(repo_path);
        }
    }
}

/* ---------- whether canopy-server keeps the records ---------- */

/// Why canopy-server leaves the landing records alone (and answers 503),
/// or None where it keeps them. See the header.
pub fn not_kept_why(config_dir: &str) -> Option<&'static str> {
    // the lock this server took is no lock at all: a Bun server here would
    // have taken it too
    if canopy_core::flowslock::held_elsewhere(config_dir) {
        return Some("a flows lock is there: another canopy may keep the records");
    }
    if crate::work_reads::left_branch_flows(config_dir) {
        return Some(
            "a card's flow on a branch, which this port leaves on disk, hands its branch over",
        );
    }
    if crate::group_records::has_unheld(std::path::Path::new(&join(config_dir, "landing/groups"))) {
        return Some("a group record holds what serde cannot read");
    }
    let prs = join(config_dir, "prs");
    if let Ok(rd) = std::fs::read_dir(&prs) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".json") {
                continue;
            }
            if let Ok(Err(Unheld)) =
                jsjson::read_text(&join(&prs, &name)).map(|t| jsjson::parse(&t))
            {
                return Some("a PR watch holds what serde cannot read");
            }
        }
    }
    match jsjson::read_text(&join(config_dir, "landing/notices.json")) {
        Ok(t) if !matches!(jsjson::parse(&t), Ok(Some(_))) => {
            return Some("notices.json is not JSON, which fails the Bun server's start");
        }
        _ => {}
    }
    let runs = join(config_dir, "landing/runs");
    if let Ok(rd) = std::fs::read_dir(&runs) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".json") {
                continue;
            }
            if let Ok(Err(Unheld)) =
                jsjson::read_text(&join(&runs, &name)).map(|t| jsjson::parse(&t))
            {
                return Some("a branch record holds what serde cannot read");
            }
        }
    }
    let queue = join(config_dir, "landing/queue");
    if let Ok(rd) = std::fs::read_dir(&queue) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".json") {
                continue;
            }
            if let Ok(Err(Unheld)) =
                jsjson::read_text(&join(&queue, &name)).map(|t| jsjson::parse(&t))
            {
                return Some("a queue record holds what serde cannot read");
            }
        }
    }
    None
}

/// The hub as canopy-server makes it at its start, keeping nothing yet.
pub fn new_hub(
    config_dir: &str,
    repos: Arc<tokio::sync::RwLock<canopy_core::types::ScanResult>>,
    events: tokio::sync::broadcast::Sender<String>,
    jev: Option<Arc<dyn ScenarioJudge>>,
    me: crate::branches::Me,
) -> Arc<LandingHub> {
    let mut deps = ServerDeps::new(repos, events, jev);
    deps.me = me;
    let deps = Arc::new(deps);
    LandingHub::new(
        deps,
        HubPlaces {
            dir: join(config_dir, "landing"),
            scenarios_root: scenarios_root(config_dir),
            worktrees: join(config_dir, "worktrees"),
        },
    )
}

/// Whether this server keeps the landing records: `not_kept_why` finds
/// nothing in the way, else it says why not. `AppState::keep_flows` asks it
/// once the flows lock is taken, after the port is bound, as index.ts
/// adopts only once the port is its own: a server that fails to bind lands
/// nothing.
pub fn keeps_records(config_dir: &str) -> bool {
    match not_kept_why(config_dir) {
        None => true,
        Some(why) => {
            eprintln!("canopy-server: the landing queue is left alone: {why}");
            false
        }
    }
}

/// The records taken back and the queue worked at once, where nothing is
/// in the way: a test's `keep_flows` without the flows.
#[cfg(test)]
pub async fn keep_records(hub: Arc<LandingHub>, config_dir: String) {
    if keeps_records(&config_dir) {
        hub.adopt().await;
        hub.start();
    }
}

/* ---------- the routes ---------- */

/// What a landing route answers: JSON with its status. `Json` is
/// landing.ts's own answer, plain `application/json`; `BunJson` is one of
/// index.ts's routes ahead of the hub, which its `json()` gives with the
/// content type of Bun's `Response.json`.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Json(u16, Value),
    BunJson(u16, Value),
}

fn error(status: u16, words: &str) -> Reply {
    Reply::Json(status, json!({ "error": words }))
}

/// A hub answer as index.ts gives it: its success and every refusal it
/// throws reach the caller through `json()`.
fn from_index(r: Reply) -> Reply {
    match r {
        Reply::Json(status, v) => Reply::BunJson(status, v),
        other => other,
    }
}

fn refusal(e: LandError) -> Reply {
    error(e.status, &e.message)
}

/// The first value of a query parameter, as `URLSearchParams.get` reads it.
fn param(query: &str, key: &str) -> Option<String> {
    form_urlencoded::parse(query.as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

/// `objectBody()` (`routes.rs`), or the 400 that refuses it.
fn object_body(body: &[u8]) -> Result<Map<String, Value>, Reply> {
    crate::routes::object_body(body).map_err(|_| error(400, "malformed body"))
}

/// `LandingHub.handle()` with index.ts's own landing routes ahead of it:
/// `GET /api/landing` with the groups laid on, and the follow-up.
pub async fn handle(
    hub: &LandingHub,
    method: &Method,
    path: &str,
    query: &str,
    body: &[u8],
) -> Reply {
    if path == "/api/landing" && method == Method::GET {
        return match hub.deps.groups() {
            Some(groups) => Reply::BunJson(200, with_groups(hub.info(), groups)),
            None => Reply::BunJson(
                500,
                json!({ "error": "GET /api/landing cannot answer: a group record will not read" }),
            ),
        };
    }
    if path == "/api/landing/followup" && method == Method::POST {
        return from_index(match object_body(body) {
            Ok(b) => followup(hub, &b).await,
            Err(r) => r,
        });
    }
    if path == "/api/landing/diff" && method == Method::GET {
        let id = param(query, "id").filter(|v| !v.is_empty());
        let file = param(query, "path").filter(|v| !v.is_empty());
        let (Some(id), Some(file)) = (id, file) else {
            return error(400, "id and path are required");
        };
        return match hub.diff(&id, &file).await {
            Ok(v) => Reply::Json(200, v),
            Err(e) => refusal(e),
        };
    }
    if method != Method::POST {
        return error(404, "not found");
    }
    let b = match object_body(body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    match path {
        "/api/landing/land" => {
            let Some(run) = b.get("run").and_then(Value::as_str) else {
                return error(400, "run is required");
            };
            let approve = match b.get("approve") {
                None => None,
                Some(Value::String(a)) => Some(a.clone()),
                Some(_) => return error(400, "approve must be the id the sheet showed"),
            };
            let skip = match b.get("skipJudge") {
                None => false,
                Some(Value::Bool(x)) => *x,
                Some(_) => return error(400, "skipJudge must be true or false"),
            };
            match hub.land(run, approve.as_deref(), skip).await {
                Ok(e) => Reply::Json(200, e),
                Err(e) => refusal(e),
            }
        }
        "/api/landing/land-all" => {
            let Some(repo) = b.get("repo").and_then(Value::as_str) else {
                return error(400, "repo is required");
            };
            Reply::Json(200, hub.land_all(repo).await)
        }
        "/api/landing/seen" => {
            let ids: Option<Vec<String>> = b
                .get("ids")
                .and_then(Value::as_array)
                .and_then(|l| l.iter().map(|x| x.as_str().map(str::to_string)).collect());
            let Some(ids) = ids else {
                return error(400, "ids must be a list");
            };
            hub.seen(&ids);
            Reply::Json(200, json!({ "ok": true }))
        }
        "/api/landing/fix" => {
            let Some(id) = b.get("id").and_then(Value::as_str) else {
                return error(400, "id is required");
            };
            match hub.fix(id, FixHow::default()).await {
                Ok(run) => Reply::Json(201, run),
                Err(e) => refusal(e),
            }
        }
        "/api/landing/drop" => {
            let Some(id) = b.get("id").and_then(Value::as_str) else {
                return error(400, "id is required");
            };
            match hub.drop_branch(id, None).await {
                Ok(()) => Reply::Json(200, json!({ "ok": true })),
                Err(e) => refusal(e),
            }
        }
        "/api/landing/orphan" => {
            let dir = b.get("dir").and_then(Value::as_str);
            let action = b.get("action").and_then(Value::as_str);
            let (Some(dir), Some(action @ ("remove" | "queue"))) = (dir, action) else {
                return error(400, "dir and an action of remove or queue are required");
            };
            match hub.orphan(dir, action, None).await {
                Ok(()) => Reply::Json(200, json!({ "ok": true })),
                Err(e) => refusal(e),
            }
        }
        _ => error(404, "not found"),
    }
}

/// `startFollowup()`: a later run on a branch that settled outside the
/// queue, refused as the Bun server refuses it (a writer busy on the
/// branch, a stopped flow kept on it, a PR watch holding it, a landing
/// entry), then started through `follow_up`.
async fn followup(hub: &LandingHub, b: &Map<String, Value>) -> Reply {
    let id = match b.get("id") {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        _ => return error(400, "id is required"),
    };
    if b.get("note").is_some_and(|n| !n.is_string()) {
        return error(400, "note must be text");
    }
    let rec = hub.record(&id);
    let origin = rec.as_ref().map(id_of).unwrap_or_else(|| id.clone());
    let entry = hub.entry_for_branch(&origin);
    let holds = FollowupHolds {
        pr: hub.deps.pr_held(&origin),
        flow_stopped: hub.deps.flow_stopped(&origin),
    };
    if let Some((status, words)) = followup_refusal(
        rec.as_ref(),
        entry.as_ref(),
        hub.deps.branch_busy(&origin),
        &id,
        holds,
    ) {
        return error(status, &words);
    }
    let Some(rec) = rec else {
        return error(404, &format!("canopy holds no branch {id}"));
    };
    let said = b
        .get("note")
        .and_then(Value::as_str)
        .map(|n| canopy_core::pathx::js_trim(n).to_string())
        .unwrap_or_default();
    match hub.deps.follow_up(&rec, &said).await {
        Ok(run) => Reply::Json(201, json!({ "run": run })),
        Err(e) => refusal(e),
    }
}

async fn landing_route(
    State(s): State<Arc<AppState>>,
    caller: Option<axum::Extension<crate::gate::GateCaller>>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> Response {
    // only the server that keeps the records answers for them
    if !s.landing.keeping() {
        return cannot_answer(
            StatusCode::SERVICE_UNAVAILABLE,
            &method,
            &uri,
            "this server does not keep the landing records",
        );
    }
    if let Some(why) = s.landing.unsure_why() {
        return cannot_answer(
            StatusCode::INTERNAL_SERVER_ERROR,
            &method,
            &uri,
            &format!("the landing queue stopped: {why}"),
        );
    }
    // a fix or a follow-up starts its run in the name of who asked
    let who = Some(crate::runs::by_whom(&crate::runs::caller_of(&caller)));
    let answer = crate::branches::WHO.scope(
        who,
        handle(
            &s.landing,
            &method,
            uri.path(),
            uri.query().unwrap_or(""),
            &body,
        ),
    );
    match answer.await {
        Reply::Json(status, v) => (
            StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(jsjson::to_js(&v)),
        )
            .into_response(),
        Reply::BunJson(status, v) => (
            StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            crate::routes::BunJson(jsjson::to_js(&v)),
        )
            .into_response(),
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/landing", any(landing_route))
        .route("/api/landing/{*rest}", any(landing_route))
}

#[cfg(test)]
mod tests;
