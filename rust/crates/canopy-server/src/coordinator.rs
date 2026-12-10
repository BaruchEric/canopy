//! The coordinator's server half (`src/server/coordinator.ts`, FR-010): the
//! cards a coordinate run proposes, start these, the queue that starts them
//! as branch runs three at a time, and the notes a settled child sends back
//! into the chat. The model is `canopy_core::coordinator`; the children are
//! the landing queue's and the PR watch's like any branch run.
//!
//! The cards live on the coordinator's own run (`Run.tasks`), so they go out
//! with every run change and die with the run. The TypeScript hub writes the
//! runner's live object; this one reads a run as JSON (`CoordDeps::run`) and
//! writes its cards back through `CoordDeps::set_cards` and
//! `CoordDeps::set_held`, which stand for "set the field, then broadcast".
//!
//! JavaScript runs the hub on one thread, so every stretch of it between two
//! awaits is atomic and a `queueMicrotask` runs when that stretch ends. Here
//! a re-entrant lock (`Turn`) makes each stretch atomic, and the notes
//! waiting to be said (`flushSoon`) are said when the outermost turn ends.
//! A dependency's future is polled inside a turn (`under`), so what a start
//! does before its first await is part of the stretch that called it, as it
//! is in JavaScript. The pumps run one after another on one worker task
//! (`queue`), which is the TypeScript's promise chain.
//!
//! The routes (`coordrunner.rs`) answer `/api/coordinator/{plan, tasks,
//! start, hold, followup}` through `answer`, which is `handle()` without the
//! request: a body over `MAX_BODY` is 413, one that is no JSON object 400,
//! and a `CoordError` its own status.
//!
//! One thing here is not in the TypeScript: `CoordDeps::unreadable`, the
//! seam for a card whose work needs a record that will not read (a group
//! record). Plan, tasks and start answer 500 naming it after their other
//! refusals and before anything is written. The default answers None, so the hub's tests
//! run it as the TypeScript runs.

use canopy_auth::{Caller, CallerKind, Right, allows};
use canopy_core::capacity::{Limited, is_capacity_words, limited_words_in};
use canopy_core::coordinator::{
    CardSettlement, ChildBranch, FlowGone, MAX_NOTE, MAX_PLAN, MAY_LAND_LATER, NextToStartCtx,
    PROJECT_GONE, PlanBy, PlanContext, PlanWorkflow, ProjectNoteState, ProjectStep, RepoLocation,
    SettledState, after_wait, blocked_note, card_landed, child_settled, edit_card, flow_gone_note,
    flow_gone_settled, flow_note, flow_settled, group_needs_eric, group_note, group_settled,
    hold_note, is_project_card, is_tree_wait, landed_note, late_fail_note, later_outcome,
    next_to_start, project_note, project_step, settle_note, start_note, tree_note, tree_settled,
    validate_plan, with_cards,
};
use canopy_core::loadout::LoadoutsInfo;
use canopy_core::runtypes::is_run_active;
use canopy_core::types::is_flow_active;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread::ThreadId;
use tokio::sync::{mpsc, oneshot};

#[cfg(test)]
mod tests;

pub type Fut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// how long a ready child's card waits for the landing queue to sort or take
/// its branch before it settles as ready anyway, in milliseconds
pub const READY_WAIT: f64 = 2.0 * 60_000.0;
/// the largest body read, in bytes; a full plan is 8 notes of 4000 characters
pub const MAX_BODY: usize = 256 * 1024;

/// a held coordinator's queued card's outcome
const HELD_WORD: &str = "the goal is held";
/// what a project card fails with when this backend has no incubator to make it in
const NO_PROJECTS: &str = "this backend cannot make a project";
/// what a follow-up answers on a backend that follows no card up in its tree
pub const NO_FOLLOW: &str = "this backend cannot follow a card up in its tree";

/// `CoordError`: a refusal with the status its route answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoordError {
    pub message: String,
    pub status: u16,
}

impl CoordError {
    pub fn new(message: impl Into<String>, status: u16) -> Self {
        Self {
            message: message.into(),
            status,
        }
    }
    /// the TypeScript's default status
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(message, 409)
    }
}

/// `ChildStart`: what starting a card came to: its child run, the group a
/// card with `times` started, the flow on a branch a card that names a
/// workflow started, the sprout a project card made in the incubator, or the
/// words of a start that found no room.
#[derive(Debug, Clone, PartialEq)]
pub enum ChildStart {
    Run(Value),
    Group(Value),
    Flow(Value),
    Sprout(Value),
    Busy(String),
}

/// `ChildResume`: what resuming a child came to: a child resumes alone, as a run.
#[derive(Debug, Clone, PartialEq)]
pub enum ChildResume {
    Run(Value),
    Busy(String),
}

/// `ChildBranch`, owned: what the landing queue and the PR watch know of a
/// child's branch.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Branch {
    pub entry: Option<Value>,
    pub entries: Option<Vec<Value>>,
    pub pr_url: Option<String>,
    pub pr_merged: bool,
    pub verdict: Option<String>,
    pub open_pr: bool,
    pub gone: bool,
    pub pr_closed: bool,
    pub branch_state: Option<String>,
    pub branch_ended: Option<i64>,
    pub work_landed: bool,
}

impl Branch {
    pub fn view(&self) -> ChildBranch<'_> {
        ChildBranch {
            entry: self.entry.as_ref(),
            entries: self.entries.as_deref(),
            pr_url: self.pr_url.as_deref(),
            pr_merged: self.pr_merged,
            verdict: self.verdict.as_deref(),
            open_pr: self.open_pr,
            gone: self.gone,
            pr_closed: self.pr_closed,
            branch_state: self.branch_state.as_deref(),
            branch_ended: self.branch_ended,
            work_landed: self.work_landed,
        }
    }
}

/// `CoordinatorDeps`. A method with a default stands for a dependency the
/// TypeScript marks optional, answered as when it is absent.
pub trait CoordDeps: Send + Sync {
    fn run(&self, id: &str) -> Option<Value>;
    fn runs(&self) -> Vec<Value>;
    /// starts a run card (never a project card) as a branch run with `parent`
    /// set to the coordinator and `by` coordinator; an error when it cannot
    /// start at all. A start the governor holds answers busy with its words.
    fn start_child<'a>(
        &'a self,
        coord_id: &'a str,
        task: &'a Value,
        priority: &'a str,
    ) -> Fut<'a, Result<ChildStart, String>>;
    /// resumes a child that ended `limited` on its own branch (FR-036); None
    /// on a backend that resumes none
    fn resume_child<'a>(
        &'a self,
        _coord_id: &'a str,
        _task: &'a Value,
        _child: &'a Value,
        _priority: &'a str,
    ) -> Option<Fut<'a, Result<ChildResume, String>>> {
        None
    }
    /// whether `follow_tree` is there to ask
    fn follows_trees(&self) -> bool {
        false
    }
    /// Eric's follow-up on a settled card in a kept tree (FR-067)
    fn follow_tree<'a>(
        &'a self,
        _coord_id: &'a str,
        _task: &'a Value,
        _note: Option<&'a str>,
        _priority: &'a str,
    ) -> Option<Fut<'a, Result<ChildResume, String>>> {
        None
    }
    /// makes a project card's sprout in this backend's incubator (FR-067);
    /// None on a backend with none
    fn start_project<'a>(
        &'a self,
        _coord_id: &'a str,
        _task: &'a Value,
    ) -> Option<Fut<'a, Result<Value, String>>> {
        None
    }
    /// whether `sprout` is there to ask
    fn reads_sprouts(&self) -> bool {
        false
    }
    /// a sprout by its id while it is on the incubator's list
    fn sprout(&self, _id: &str) -> Option<Value> {
        None
    }
    /// why this backend's incubator cannot take a project card now
    fn projects(&self) -> Option<String> {
        None
    }
    /// the next user message into a chat (`Runner.say`); an error when it is not idle
    fn say(&self, run_id: &str, text: &str) -> Result<(), String>;
    /// whether the repo has fewer than `need` branch slots free
    fn repo_full(&self, repo: &str, need: usize) -> bool;
    /// the group a card started
    fn group(&self, _id: &str) -> Option<Value> {
        None
    }
    /// where a repo id is: on this machine, elsewhere, or not known
    fn known(&self, repo: &str) -> Option<RepoLocation>;
    /// what the landing queue and the PR watch know of a child's branch
    fn landing(&self, run: &Value) -> Branch;
    /// the same by the branch's origin, once its run is gone; None on a
    /// backend that reads none
    fn branch(&self, _origin: &str) -> Option<Branch> {
        None
    }
    /// a card's flow by its id, while the backend keeps it
    fn flow(&self, _id: &str) -> Option<Value> {
        None
    }
    /// kit.json's loadouts, which a card's `equip` names
    fn loadouts(&self) -> LoadoutsInfo;
    /// the workflows a card in this repo may name
    fn workflows<'a>(&'a self, repo: &'a str, with_repo: bool) -> Fut<'a, Vec<PlanWorkflow>>;
    /// the names in a goal's files folder, which a card's `files` may list
    fn goal_files<'a>(&'a self, _coord_id: &'a str) -> Fut<'a, Vec<String>> {
        Box::pin(async { Vec::new() })
    }
    /// whether a repo id is a kept worktree of this backend
    fn tree_card(&self, _repo: &str) -> bool {
        false
    }
    /// `coord.tasks = tasks` (and `coord.nextCard`, when given), then
    /// `broadcast(coord)`
    fn set_cards(&self, coord_id: &str, tasks: Vec<Value>, next_card: Option<i64>);
    /// `coord.held = true` or `delete coord.held`, then `broadcast(coord)`
    fn set_held(&self, coord_id: &str, held: bool);
    /// What this card's work needs that will not read (a group record). The
    /// plan, tasks and start routes answer 500 with it after their other
    /// refusals, before anything is written. None where the card can run.
    fn unreadable(&self, _card: &Value) -> Option<String> {
        None
    }
    /// the work item's settle line
    fn work_note(&self, _id: &str, _text: &str) {}
    /// a work item's state, which outlives the landing queue's pruned entry
    fn work_state(&self, _id: &str) -> Option<String> {
        None
    }
    fn now(&self) -> f64 {
        canopy_core::types::now_ms() as f64
    }
    fn ready_wait(&self) -> f64 {
        READY_WAIT
    }
    /// the backend's clock, which a limit's reset is worded in
    fn zone(&self) -> jiff::tz::TimeZone {
        jiff::tz::TimeZone::system()
    }
}

/* ---------- small readers ---------- */

fn s<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

/// a field that is a string with something in it (a truthy string)
fn word<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    s(v, key).filter(|x| !x.is_empty())
}

fn has(v: &Value, key: &str) -> bool {
    v.get(key).is_some_and(|x| !x.is_null())
}

fn id_of(v: &Value) -> &str {
    s(v, "id").unwrap_or("")
}

fn state_of(v: &Value) -> &str {
    s(v, "state").unwrap_or("")
}

fn tasks_of(run: &Value) -> Vec<Value> {
    run.get("tasks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn find_card(run: &Value, id: &str) -> Option<Value> {
    run.get("tasks")
        .and_then(Value::as_array)
        .and_then(|l| l.iter().find(|t| id_of(t) == id))
        .cloned()
}

fn is_coord(run: &Value) -> bool {
    s(run, "action") == Some("coordinate")
}

fn flow_active(flow: &Value) -> bool {
    flow.as_object().is_some_and(is_flow_active)
}

fn limited_of(t: &Value) -> Option<f64> {
    t.get("limited").and_then(Value::as_f64)
}

fn slot_word(repo: &str) -> String {
    format!("waiting for a branch slot in {repo}")
}

/// the key a card's flow's ready wait is kept under, apart from a run's
fn flow_key(id: &str) -> String {
    format!("flow:{id}")
}

/// a card's outcome that may still turn landed (`MAY_LAND_LATER`)
fn may_land_later(outcome: Option<&str>) -> bool {
    outcome.is_some_and(|o| MAY_LAND_LATER.contains(&o))
}

/// A tree card whose child hit the limit and whose resume found its tree
/// busy: it still waits after the limit, with the tree's words (FR-067).
fn waits_for_tree(t: &Value) -> bool {
    has(t, "tree")
        && state_of(t) == "running"
        && limited_of(t) == Some(0.0)
        && is_tree_wait(s(t, "outcome"))
}

fn obj(t: &Value) -> Map<String, Value> {
    t.as_object().cloned().unwrap_or_default()
}

/// a card with its outcome set, or taken off when `outcome` is None; the
/// outcome goes last, as the TypeScript's spread leaves it
fn with_outcome(t: &Value, outcome: Option<&str>) -> Value {
    let mut m = obj(t);
    m.shift_remove("outcome");
    if let Some(o) = outcome {
        m.insert("outcome".into(), json!(o));
    }
    Value::Object(m)
}

/// `{ ...t, state }`
fn in_state(t: &Value, state: &str) -> Value {
    let mut m = obj(t);
    m.insert("state".into(), json!(state));
    Value::Object(m)
}

/// `withOutcome({ ...t, state }, outcome)`
fn settled_as(t: &Value, state: &str, outcome: Option<&str>) -> Value {
    with_outcome(&in_state(t, state), outcome)
}

fn key_of(coord_id: &str, task_id: &str) -> String {
    format!("{coord_id}:{task_id}")
}

/* ---------- the turn ---------- */

struct Owner {
    thread: Option<ThreadId>,
    depth: usize,
}

/// One stretch of the hub that nothing else interleaves with (the module
/// header says why). Re-entrant on its thread, never held across an await.
pub struct Turn<'a> {
    hub: &'a CoordinatorHub,
    /// whether the notes waiting get their turn when the outermost one ends
    drain: bool,
    _not_send: PhantomData<*const ()>,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let outermost = self.hub.owner().depth == 1;
        if outermost && self.drain {
            self.hub.drain();
        }
        let mut o = self.hub.owner();
        o.depth -= 1;
        if o.depth == 0 {
            o.thread = None;
            drop(o);
            self.hub.free.notify_one();
        }
    }
}

/* ---------- the hub ---------- */

type Job = Pin<Box<dyn Future<Output = ()> + Send>>;

#[derive(Default)]
struct St {
    /// the settle notes waiting for each coordinator's next idle turn, oldest first
    notes: HashMap<String, Vec<String>>,
    /// the highest card number each coordinator has given out
    numbers: HashMap<String, i64>,
    /// a recheck waiting for a ready child's wait to pass, by child id
    /// (`flow_key` for a card's flow), with the number its timer was set under
    timers: HashMap<String, (u64, tokio::task::AbortHandle)>,
    /// cards "start anyway" let go once as interactive, `<coordinator>:<card>`
    released: HashSet<String>,
    /// the cards a start with ids named, tried before the rest, by coordinator
    first: HashMap<String, Vec<String>>,
    /// the words each queued card's blocked note said, `<coordinator>:<card>`
    blocked_said: HashMap<String, String>,
    /// cards whose start is in flight, `<coordinator>:<card>`
    starting: HashSet<String>,
    /// the coordinators whose waiting notes get a turn next (`flushSoon`)
    soon: VecDeque<String>,
}

pub struct CoordinatorHub {
    deps: Arc<dyn CoordDeps>,
    me: Weak<CoordinatorHub>,
    st: Mutex<St>,
    owner: Mutex<Owner>,
    free: Condvar,
    /// every pump runs here, one after another
    jobs: mpsc::UnboundedSender<Job>,
    /// jobs asked for and not yet done
    pending: Arc<AtomicUsize>,
    timer_ids: AtomicU64,
}

/// Why a limited card's resume did not carry it on.
#[derive(Debug, Clone, PartialEq)]
enum NotResumed {
    Why(String),
    Busy(String),
}

/// what the pump does after a pass over the queued cards
struct Start {
    next: Value,
    tasks: Vec<Value>,
    key: String,
    priority: &'static str,
}

/// cards looked at this pass, with the words they wait with, in the order
/// they were first passed
#[derive(Default)]
struct Passed(Vec<(String, String)>);

impl Passed {
    fn has(&self, id: &str) -> bool {
        self.0.iter().any(|(k, _)| k == id)
    }
    fn get(&self, id: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, _)| k == id)
            .map(|(_, w)| w.as_str())
    }
    fn set(&mut self, id: &str, words: &str) {
        match self.0.iter_mut().find(|(k, _)| k == id) {
            Some(slot) => slot.1 = words.to_string(),
            None => self.0.push((id.to_string(), words.to_string())),
        }
    }
}

impl CoordinatorHub {
    /// Must be made inside a tokio runtime: the pumps' worker starts here.
    pub fn new(deps: Arc<dyn CoordDeps>) -> Arc<Self> {
        let (jobs, mut rx) = mpsc::unbounded_channel::<Job>();
        tokio::spawn(async move {
            while let Some(job) = rx.recv().await {
                // a job that panics is logged by the runtime and the next one runs
                let _ = tokio::spawn(job).await;
            }
        });
        Arc::new_cyclic(|me| CoordinatorHub {
            deps,
            me: me.clone(),
            st: Mutex::new(St::default()),
            owner: Mutex::new(Owner {
                thread: None,
                depth: 0,
            }),
            free: Condvar::new(),
            jobs,
            pending: Arc::new(AtomicUsize::new(0)),
            timer_ids: AtomicU64::new(0),
        })
    }

    fn st(&self) -> MutexGuard<'_, St> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn owner(&self) -> MutexGuard<'_, Owner> {
        self.owner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn take_turn(&self, drain: bool) -> Turn<'_> {
        let me = std::thread::current().id();
        let mut o = self.owner();
        if o.thread == Some(me) {
            o.depth += 1;
        } else {
            while o.thread.is_some() {
                o = self.free.wait(o).unwrap_or_else(|e| e.into_inner());
            }
            o.thread = Some(me);
            o.depth = 1;
        }
        Turn {
            hub: self,
            drain,
            _not_send: PhantomData,
        }
    }

    /// A turn when no other thread is in one, and never a wait for it.
    fn try_turn(&self) -> Option<Turn<'_>> {
        let me = std::thread::current().id();
        let mut o = self.owner();
        match o.thread {
            Some(t) if t == me => o.depth += 1,
            Some(_) => return None,
            None => {
                o.thread = Some(me);
                o.depth = 1;
            }
        }
        Some(Turn {
            hub: self,
            drain: true,
            _not_send: PhantomData,
        })
    }

    /// One stretch between two awaits; the notes waiting are said when the
    /// outermost one ends. A caller that makes several changes the
    /// TypeScript makes in one synchronous stretch holds one around them.
    pub fn turn(&self) -> Turn<'_> {
        self.take_turn(true)
    }

    /// A stretch that runs on into a dependency's start (`under`), which is
    /// where its notes are said.
    fn section(&self) -> Turn<'_> {
        self.take_turn(false)
    }

    /// Awaits a dependency with each of its polls inside a turn.
    async fn under<T>(&self, fut: impl Future<Output = T>) -> T {
        let mut fut = std::pin::pin!(fut);
        std::future::poll_fn(|cx| {
            let _turn = self.turn();
            fut.as_mut().poll(cx)
        })
        .await
    }

    fn now(&self) -> f64 {
        self.deps.now()
    }

    /// `queue()`: the job runs once every job asked for before it is done.
    /// The receiver resolves with its answer; dropping it leaves the job to run.
    fn queue<T, F, Fu>(&self, job: F) -> oneshot::Receiver<T>
    where
        T: Send + 'static,
        F: FnOnce(Arc<CoordinatorHub>) -> Fu,
        Fu: Future<Output = T> + Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        let Some(me) = self.me.upgrade() else {
            return rx;
        };
        let pending = self.pending.clone();
        pending.fetch_add(1, Ordering::SeqCst);
        let fut = job(me.clone());
        let wrapped: Job = Box::pin(async move {
            let out = fut.await;
            // the notes the job queued have their turn
            drop(me.turn());
            pending.fetch_sub(1, Ordering::SeqCst);
            let _ = tx.send(out);
        });
        if self.jobs.send(wrapped).is_err() {
            self.pending.fetch_sub(1, Ordering::SeqCst);
        }
        rx
    }

    /// Resolves once every pump asked for so far is done and the notes it
    /// queued have had their turn.
    #[cfg_attr(not(test), allow(dead_code))]
    pub async fn idle(&self) {
        loop {
            let done = self.queue(|_| async {});
            let _ = done.await;
            if self.pending.load(Ordering::SeqCst) == 0 {
                break;
            }
        }
        tokio::task::yield_now().await;
    }

    pub fn stop(&self) {
        let mut st = self.st();
        for (_, (_, t)) in st.timers.drain() {
            t.abort();
        }
    }

    /// how many ready children's waits have a timer set
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn waiting(&self) -> usize {
        self.st().timers.len()
    }

    /* ---------- the cards ---------- */

    /// The coordinator a request names. A coordinator's own token names its
    /// own run or none (its run is then the one meant); any other caller may
    /// name any coordinator that is still going.
    fn coordinator(
        &self,
        id: Option<&Value>,
        caller: Option<&Caller>,
    ) -> Result<Value, CoordError> {
        let mut want: Option<Value> = id.filter(|v| !v.is_null()).cloned();
        if let Some(c) = caller
            && c.kind == CallerKind::Coordinator
        {
            let own = c.run.as_deref().filter(|r| !r.is_empty());
            if want.is_none() {
                want = own.map(|r| json!(r));
            }
            if own.is_none() || want.as_ref().and_then(Value::as_str) != own {
                return Err(CoordError::new(
                    "a coordinator's token plans for its own run only",
                    403,
                ));
            }
        }
        let Some(want) = want
            .as_ref()
            .and_then(Value::as_str)
            .filter(|w| !w.is_empty())
        else {
            return Err(CoordError::new("missing run", 400));
        };
        let Some(run) = self.deps.run(want) else {
            return Err(CoordError::new(format!("no run {want}"), 404));
        };
        if !is_coord(&run) {
            return Err(CoordError::conflict(format!("{want} is not a coordinator")));
        }
        if !is_run_active(&run) {
            return Err(CoordError::conflict(format!(
                "coordinator {want} has ended"
            )));
        }
        Ok(run)
    }

    /// The coordinator a request names, held by the plan's rule: a
    /// coordinator's own token names its own run or none, and any other
    /// caller names a coordinator that is still going. A goal's status
    /// digest and the memory lines it proposes (FR-089) go by it too.
    pub fn own_run(
        &self,
        id: Option<&Value>,
        caller: Option<&Caller>,
    ) -> Result<Value, CoordError> {
        self.coordinator(id, caller)
    }

    /// A note for a coordinator's chat from outside its cards, said on its
    /// next idle turn as every note is; nothing once it has ended. Eric's
    /// keeping or dropping a memory line it proposed goes this way (FR-089).
    pub fn tell(&self, coord_id: &str, text: String) {
        let _t = self.turn();
        self.queue_note(coord_id, text);
    }

    fn set_tasks(&self, coord_id: &str, tasks: Vec<Value>) {
        self.deps.set_cards(coord_id, tasks, None);
    }

    /// Changes one card on a coordinator, wherever its list stands now.
    fn update(&self, coord_id: &str, task_id: &str, f: impl Fn(&Value) -> Value) {
        let Some(coord) = self.deps.run(coord_id) else {
            return;
        };
        let Some(tasks) = coord.get("tasks").and_then(Value::as_array) else {
            return;
        };
        let mut changed = false;
        let next: Vec<Value> = tasks
            .iter()
            .map(|t| {
                if id_of(t) != task_id {
                    return t.clone();
                }
                let u = f(t);
                // as the JSON text, so a key that moved counts as a change
                let (was, now) = (t.to_string(), u.to_string());
                if was != now {
                    changed = true;
                }
                u
            })
            .collect();
        if !changed {
            return;
        }
        self.set_tasks(coord_id, next.clone());
        // a card others wait for settled, landed or reopened: they may start
        // now, or the manager hears why they cannot
        let was = tasks.iter().find(|t| id_of(t) == task_id);
        let now = next.iter().find(|t| id_of(t) == task_id);
        let moved = match (was, now) {
            (Some(was), Some(now)) => {
                state_of(was) != state_of(now)
                    || (s(now, "outcome") == Some("landed") && s(was, "outcome") != Some("landed"))
                    || group_needs_eric(was) != group_needs_eric(now)
            }
            _ => false,
        };
        if moved
            && next.iter().any(|t| {
                state_of(t) == "queued"
                    && t.get("after")
                        .and_then(Value::as_array)
                        .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(task_id)))
            })
        {
            drop(self.pump(coord_id));
        }
    }

    /// who a card's checks are for: a coordinator names a loadout and a shared
    /// workflow; whoever operates is Eric, with every field
    fn by(caller: Option<&Caller>) -> PlanBy {
        match caller {
            Some(c) if !allows(c.kind, Right::Operate) => PlanBy::Coordinator,
            _ => PlanBy::Person,
        }
    }

    /// the highest card number a coordinator has given out, by the hub's own
    /// count, the run's `nextCard` and its cards' ids
    fn last(&self, coord: &Value) -> i64 {
        let own = self.st().numbers.get(id_of(coord)).copied().unwrap_or(0);
        let next = coord.get("nextCard").and_then(Value::as_f64).unwrap_or(1.0) - 1.0;
        let mut top = (own as f64).max(next);
        for t in tasks_of(coord) {
            let n = canopy_core::js::number_of(id_of(&t).get(1..).unwrap_or(""));
            if n.is_finite() {
                top = top.max(n);
            }
        }
        top as i64
    }

    /// The workflows each repo the cards name may run, read before the checks,
    /// which are not async. A repo the cards do not name a workflow for, or
    /// one not on this machine, reads none.
    async fn flows_for(
        &self,
        cards: &[Value],
        with_repo: bool,
    ) -> HashMap<String, Vec<PlanWorkflow>> {
        let mut repos: Vec<String> = Vec::new();
        for c in cards.iter().take(MAX_PLAN) {
            if !c.is_object() || (c.get("workflow").is_none() && c.get("workflowRepo").is_none()) {
                continue;
            }
            if let Some(repo) = s(c, "repo")
                && self.deps.known(repo) == Some(RepoLocation::Local)
                && !repos.iter().any(|r| r == repo)
            {
                repos.push(repo.to_string());
            }
        }
        let mut lists = HashMap::new();
        for r in repos {
            let list = self.under(self.deps.workflows(&r, with_repo)).await;
            lists.insert(r, list);
        }
        lists
    }

    /// `validatePlan` or `editCard` with this hub's context.
    fn checked<T>(
        &self,
        cards: &[Value],
        next: i64,
        workflows: &HashMap<String, Vec<PlanWorkflow>>,
        by: PlanBy,
        files: &[String],
        check: impl FnOnce(&PlanContext<'_>) -> T,
    ) -> T {
        let loadouts = self.deps.loadouts();
        check(&PlanContext {
            known: &|r: &str| self.deps.known(r),
            cards,
            next: next.max(0) as usize,
            loadouts: &loadouts,
            workflows: &|r: &str| workflows.get(r).cloned().unwrap_or_default(),
            by,
            files,
            tree_card: &|r: &str| self.deps.tree_card(r),
            projects: &|| self.deps.projects(),
        })
    }

    /// The 500 for the first card whose work needs what will not read.
    fn readable<'c>(&self, cards: impl IntoIterator<Item = &'c Value>) -> Result<(), CoordError> {
        match cards.into_iter().find_map(|t| self.deps.unreadable(t)) {
            Some(why) => Err(CoordError::new(why, 500)),
            None => Ok(()),
        }
    }

    /// `POST /api/coordinator/plan {run, tasks}`: the coordinator's proposal,
    /// added as `proposed` cards numbered t1, t2, ... per coordinator, and the
    /// run's `nextCard` says the number the next plan starts at.
    pub async fn plan(
        &self,
        caller: Option<&Caller>,
        b: &Map<String, Value>,
    ) -> Result<Value, CoordError> {
        let coord_id = {
            let _t = self.section();
            id_of(&self.coordinator(b.get("run"), caller)?).to_string()
        };
        let files = self.under(self.deps.goal_files(&coord_id)).await;
        let by = Self::by(caller);
        let input = b.get("tasks").cloned().unwrap_or(Value::Null);
        let listed = input.as_array().cloned().unwrap_or_default();
        let workflows = self.flows_for(&listed, by == PlanBy::Person).await;
        let _t = self.turn();
        // the cards may have moved while the workflows were read
        let coord = self.coordinator(b.get("run"), caller)?;
        let have = tasks_of(&coord);
        let mut last = self.last(&coord);
        let got = self
            .checked(&have, last + 1, &workflows, by, &files, |ctx| {
                validate_plan(&input, ctx)
            })
            .map_err(|e| CoordError::new(e, 400))?;
        self.readable(&got)?;
        let added: Vec<Value> = got
            .iter()
            .map(|t| {
                last += 1;
                let mut m = Map::new();
                m.insert("id".into(), json!(format!("t{last}")));
                for (k, v) in obj(t) {
                    m.insert(k, v);
                }
                m.insert("state".into(), json!("proposed"));
                Value::Object(m)
            })
            .collect();
        self.st().numbers.insert(id_of(&coord).to_string(), last);
        let mut all = have;
        all.extend(added.iter().cloned());
        // the coordinator reads `nextCard` off its run to name a card of its next plan
        self.deps.set_cards(id_of(&coord), all, Some(last + 1));
        Ok(json!({ "ok": true, "added": added }))
    }

    /// what `edit` reads before and after its awaits: the coordinator, its
    /// cards and the card named
    fn find_edit(
        &self,
        caller: Option<&Caller>,
        b: &Map<String, Value>,
    ) -> Result<(Value, Vec<Value>, Value), CoordError> {
        let coord = self.coordinator(b.get("run"), caller)?;
        let Some(id) = b
            .get("id")
            .and_then(Value::as_str)
            .filter(|i| !i.is_empty())
        else {
            return Err(CoordError::new("missing card id", 400));
        };
        let tasks = tasks_of(&coord);
        let Some(t) = tasks.iter().find(|x| id_of(x) == id).cloned() else {
            return Err(CoordError::new(format!("no card {id}"), 404));
        };
        let state = state_of(&t);
        if state != "proposed" && state != "queued" {
            return Err(CoordError::conflict(format!(
                "{id} is {state}; only a proposed or queued card changes"
            )));
        }
        if self.st().starting.contains(&key_of(id_of(&coord), id)) {
            return Err(CoordError::conflict(format!("{id} is starting")));
        }
        Ok((coord, tasks, t))
    }

    /// `POST /api/coordinator/tasks {run, id, ..., remove?}`: edits or removes
    /// a card that has not started (`editCard`). Eric's alone.
    pub async fn edit(
        &self,
        caller: Option<&Caller>,
        b: &Map<String, Value>,
    ) -> Result<Value, CoordError> {
        if caller.is_some_and(|c| c.kind == CallerKind::Coordinator) {
            return Err(CoordError::new(
                "a coordinator proposes; changing a card is Eric's",
                403,
            ));
        }
        let (coord_id, first, pump) = {
            let _t = self.turn();
            let (coord, tasks, first) = self.find_edit(caller, b)?;
            let coord_id = id_of(&coord).to_string();
            let id = id_of(&first).to_string();
            let mut pump = None;
            if b.get("remove") == Some(&Value::Bool(true)) {
                self.set_tasks(
                    &coord_id,
                    tasks.iter().filter(|x| id_of(x) != id).cloned().collect(),
                );
                self.st().blocked_said.remove(&key_of(&coord_id, &id));
                // the cards after it hear it was removed
                pump = Some(
                    tasks
                        .iter()
                        .any(|x| state_of(x) == "queued" && id_of(x) != id)
                        .then(|| self.pump(&coord_id)),
                );
            }
            (coord_id, first, pump)
        };
        if let Some(pump) = pump {
            if let Some(done) = pump {
                let _ = done.await;
            }
            return Ok(json!({ "ok": true, "removed": id_of(&first) }));
        }
        let files = self.under(self.deps.goal_files(&coord_id)).await;
        // the stored workflow is read too, since a move to another repo checks it there
        let mut probe = Map::new();
        if let Some(w) = first.get("workflow") {
            probe.insert("workflow".into(), w.clone());
        }
        for (k, v) in b {
            probe.insert(k.clone(), v.clone());
        }
        let repo = b
            .get("repo")
            .filter(|v| !v.is_null())
            .or_else(|| first.get("repo"))
            .cloned();
        match repo {
            Some(r) => probe.insert("repo".into(), r),
            None => probe.shift_remove("repo"),
        };
        let workflows = self.flows_for(&[Value::Object(probe)], true).await;
        let (task, pump) = {
            let _t = self.turn();
            // the card may have moved while the workflows were read
            let (coord, tasks, t) = self.find_edit(caller, b)?;
            let id = id_of(&t).to_string();
            let got = self
                .checked(
                    &tasks,
                    self.last(&coord) + 1,
                    &workflows,
                    Self::by(caller),
                    &files,
                    |ctx| edit_card(&t, b, ctx),
                )
                // a field a queued card does not change is a conflict with its state, like a running card's
                .map_err(|e| {
                    let status = if e.starts_with(&format!("{id} is ")) {
                        409
                    } else {
                        400
                    };
                    CoordError::new(e, status)
                })?;
            self.readable([&got])?;
            self.set_tasks(
                &coord_id,
                tasks
                    .iter()
                    .map(|x| {
                        if id_of(x) == id {
                            got.clone()
                        } else {
                            x.clone()
                        }
                    })
                    .collect(),
            );
            // a new after, or none, may let it start, or leave it waiting with new words
            let pump = (state_of(&got) == "queued").then(|| self.pump(&coord_id));
            (got, pump)
        };
        if let Some(done) = pump {
            let _ = done.await;
        }
        let now = self
            .deps
            .run(&coord_id)
            .and_then(|c| find_card(&c, id_of(&task)));
        Ok(json!({ "ok": true, "task": now.unwrap_or(task) }))
    }

    /// `POST /api/coordinator/start {run, ids?}`: start these. With no ids
    /// every proposed card is queued; with ids those cards are (each proposed
    /// or queued), and they go before the rest.
    pub async fn begin(
        &self,
        caller: Option<&Caller>,
        b: &Map<String, Value>,
    ) -> Result<Value, CoordError> {
        if caller.is_some_and(|c| c.kind == CallerKind::Coordinator) {
            return Err(CoordError::new(
                "a coordinator proposes; starting its cards is Eric's",
                403,
            ));
        }
        let (coord_id, done) = {
            let _t = self.turn();
            let coord = self.coordinator(b.get("run"), caller)?;
            let coord_id = id_of(&coord).to_string();
            let tasks = tasks_of(&coord);
            match b.get("ids") {
                None => {
                    if !tasks.iter().any(|t| state_of(t) == "proposed") {
                        return Err(CoordError::conflict("no proposed cards to start"));
                    }
                    self.readable(tasks.iter().filter(|t| state_of(t) == "proposed"))?;
                    self.set_tasks(
                        &coord_id,
                        tasks
                            .iter()
                            .map(|t| {
                                if state_of(t) == "proposed" {
                                    in_state(t, "queued")
                                } else {
                                    t.clone()
                                }
                            })
                            .collect(),
                    );
                }
                Some(ids) => {
                    let listed = ids
                        .as_array()
                        .filter(|l| !l.is_empty() && l.iter().all(Value::is_string));
                    let Some(listed) = listed else {
                        return Err(CoordError::new("ids must list card ids", 400));
                    };
                    let mut want: Vec<String> = Vec::new();
                    for id in listed.iter().filter_map(Value::as_str) {
                        if !want.iter().any(|w| w == id) {
                            want.push(id.to_string());
                        }
                    }
                    for id in &want {
                        let Some(t) = tasks.iter().find(|x| id_of(x) == id) else {
                            return Err(CoordError::new(format!("no card {id}"), 404));
                        };
                        let state = state_of(t);
                        if state != "proposed" && state != "queued" {
                            return Err(CoordError::conflict(format!(
                                "{id} is {state}; only a proposed or queued card starts"
                            )));
                        }
                    }
                    self.readable(tasks.iter().filter(|t| want.iter().any(|w| w == id_of(t))))?;
                    self.set_tasks(
                        &coord_id,
                        tasks
                            .iter()
                            .map(|t| {
                                if state_of(t) == "proposed" && want.iter().any(|w| w == id_of(t)) {
                                    in_state(t, "queued")
                                } else {
                                    t.clone()
                                }
                            })
                            .collect(),
                    );
                    // the last start with ids names the cards that go first
                    self.st().first.insert(coord_id.clone(), want);
                }
            }
            let done = self.pump(&coord_id);
            (coord_id, done)
        };
        let _ = done.await;
        let tasks = self
            .deps
            .run(&coord_id)
            .map(|c| tasks_of(&c))
            .unwrap_or_default();
        Ok(json!({ "ok": true, "tasks": tasks }))
    }

    /// `POST /api/coordinator/hold {run, held}`: a held goal starts no card;
    /// its running children go on. The run carries `held`, and the manager
    /// hears it.
    pub async fn hold(
        &self,
        caller: Option<&Caller>,
        b: &Map<String, Value>,
    ) -> Result<Value, CoordError> {
        if caller.is_some_and(|c| c.kind == CallerKind::Coordinator) {
            return Err(CoordError::new(
                "a coordinator proposes; holding the goal is Eric's",
                403,
            ));
        }
        let (held, done) = {
            let _t = self.turn();
            let coord = self.coordinator(b.get("run"), caller)?;
            let coord_id = id_of(&coord).to_string();
            let Some(held) = b.get("held").and_then(Value::as_bool) else {
                return Err(CoordError::new("held must be true or false", 400));
            };
            if (coord.get("held") == Some(&Value::Bool(true))) != held {
                self.deps.set_held(&coord_id, held);
                self.queue_note(&coord_id, hold_note(held).to_string());
            }
            (held, self.pump(&coord_id))
        };
        let _ = done.await;
        Ok(json!({ "ok": true, "held": held }))
    }

    /// Why a card takes no follow-up in its kept tree, in the order Eric most
    /// needs to hear it. None when it takes one.
    fn follow_refusal(&self, coord: &Value, t: &Value) -> Option<CoordError> {
        let id = id_of(t);
        if is_project_card(t) {
            return Some(CoordError::conflict(format!(
                "{id} is a project; answer it in the incubator"
            )));
        }
        if !has(t, "tree") {
            return Some(CoordError::new(
                format!("{id} is not in a tree; follow a branch card up on its branch"),
                400,
            ));
        }
        let own = word(t, "run").and_then(|r| self.deps.run(r));
        let state = state_of(t);
        if state == "running"
            && limited_of(t) == Some(0.0)
            && own
                .as_ref()
                .is_some_and(|o| s(o, "status") == Some("limited") && !is_run_active(o))
        {
            return Some(CoordError::conflict(format!(
                "{id} carries on after the reset"
            )));
        }
        if self.st().starting.contains(&key_of(id_of(coord), id)) {
            return Some(CoordError::conflict(format!("{id} is starting")));
        }
        if state == "running" && own.as_ref().is_some_and(is_run_active) {
            return Some(CoordError::conflict(format!(
                "{id}'s run is at work; say it to the run"
            )));
        }
        if state != "done" && state != "failed" {
            return Some(CoordError::conflict(format!(
                "{id} is {state}; only a settled card in a tree takes a follow-up"
            )));
        }
        if !has(t, "treeRepo") || !has(t, "run") {
            return Some(CoordError::conflict(format!(
                "{id} never ran in its tree; start it again from the plan"
            )));
        }
        None
    }

    fn find_follow(
        &self,
        caller: Option<&Caller>,
        b: &Map<String, Value>,
    ) -> Result<(Value, Value), CoordError> {
        let coord = self.coordinator(b.get("run"), caller)?;
        let Some(id) = b
            .get("id")
            .and_then(Value::as_str)
            .filter(|i| !i.is_empty())
        else {
            return Err(CoordError::new("missing card id", 400));
        };
        let Some(t) = find_card(&coord, id) else {
            return Err(CoordError::new(format!("no card {id}"), 404));
        };
        if let Some(refused) = self.follow_refusal(&coord, &t) {
            return Err(refused);
        }
        let note = b.get("note");
        let fits = match note {
            None => true,
            Some(Value::String(n)) => n.encode_utf16().count() <= MAX_NOTE,
            Some(_) => false,
        };
        if !fits {
            return Err(CoordError::new(
                format!("note must be text of at most {MAX_NOTE} characters"),
                400,
            ));
        }
        Ok((coord, t))
    }

    /// `POST /api/coordinator/followup {run, id, note?}` (FR-067): Eric's
    /// follow-up on a settled card in a kept tree starts a new run in place
    /// there and the card runs with it. The checks run before the start and
    /// again on the serial chain, since the card may move in between.
    pub async fn followup(
        &self,
        caller: Option<&Caller>,
        b: &Map<String, Value>,
    ) -> Result<Value, CoordError> {
        if caller.is_some_and(|c| c.kind == CallerKind::Coordinator) {
            return Err(CoordError::new(
                "a coordinator proposes; a follow-up is Eric's",
                403,
            ));
        }
        let done = {
            let _t = self.turn();
            self.find_follow(caller, b)?;
            if !self.deps.follows_trees() {
                return Err(CoordError::conflict(NO_FOLLOW));
            }
            let caller = caller.cloned();
            let b = b.clone();
            self.queue(move |me| async move {
                let (coord_id, t, key) = {
                    let _t = me.section();
                    let (coord, t) = me.find_follow(caller.as_ref(), &b)?;
                    let coord_id = id_of(&coord).to_string();
                    let key = key_of(&coord_id, id_of(&t));
                    me.st().starting.insert(key.clone());
                    (coord_id, t, key)
                };
                let note = b.get("note").and_then(Value::as_str);
                let out = match me.deps.follow_tree(&coord_id, &t, note, "interactive") {
                    Some(start) => me.under(start).await,
                    None => Err(NO_FOLLOW.to_string()),
                };
                let _t = me.section();
                me.st().starting.remove(&key);
                let run = match out {
                    Err(err) => return Err(CoordError::conflict(err)),
                    Ok(ChildResume::Busy(busy)) => return Err(CoordError::conflict(busy)),
                    Ok(ChildResume::Run(run)) => run,
                };
                me.update(&coord_id, id_of(&t), |x| {
                    let mut m = obj(x);
                    m.shift_remove("limited");
                    m.insert("state".into(), json!("running"));
                    m.insert("run".into(), json!(id_of(&run)));
                    m.insert(
                        "treeRepo".into(),
                        run.get("repoId").cloned().unwrap_or(Value::Null),
                    );
                    with_outcome(&Value::Object(m), None)
                });
                // a run can end inside its own start, before its card knew its id
                me.follow(&run);
                Ok(run)
            })
        };
        match done.await {
            Ok(Ok(run)) => Ok(json!({ "ok": true, "run": run })),
            Ok(Err(err)) => Err(err),
            Err(_) => Err(CoordError::new("the follow-up started nothing", 500)),
        }
    }

    /* ---------- the queue ---------- */

    /// children still working: a card whose child ended but waits on the
    /// landing queue holds no slot, a group card holds one for each member
    /// still going, and a card's flow one while it is active
    fn working(&self, coord: &Value) -> usize {
        let going = |id: Option<&str>| -> bool {
            id.filter(|i| !i.is_empty())
                .and_then(|i| self.deps.run(i))
                .is_some_and(|r| is_run_active(&r))
        };
        let mut n = 0;
        for t in tasks_of(coord) {
            if state_of(&t) != "running" {
                continue;
            }
            if let Some(flow) = word(&t, "flow") {
                if self.deps.flow(flow).is_some_and(|f| flow_active(&f)) {
                    n += 1;
                }
                continue;
            }
            let Some(group) = word(&t, "group") else {
                if going(s(&t, "run")) {
                    n += 1;
                }
                continue;
            };
            if let Some(g) = self.deps.group(group) {
                n += canopy_core::js::list_at(&g, "members")
                    .iter()
                    .filter(|m| going(s(m, "run")))
                    .count();
            }
        }
        n
    }

    /// The words a queued card waits with, most telling first: the goal is
    /// held, the cards its `after` names have not landed, this pass's words,
    /// its repo has no slot, or the governor's window it waited on.
    fn wait_words(
        &self,
        t: &Value,
        tasks: &[Value],
        held: bool,
        passed: &Passed,
    ) -> Option<String> {
        if held {
            return Some(HELD_WORD.to_string());
        }
        if let Some(wait) = after_wait(t, tasks) {
            return Some(wait.words);
        }
        if is_project_card(t) {
            return None;
        }
        if let Some(now) = passed.get(id_of(t)) {
            return Some(now.to_string());
        }
        let outcome = s(t, "outcome");
        if has(t, "tree") {
            return (is_tree_wait(outcome) || is_capacity_words(outcome))
                .then(|| outcome.unwrap_or("").to_string());
        }
        let repo = s(t, "repo").unwrap_or("");
        let times = t.get("times").and_then(Value::as_f64).unwrap_or(1.0) as usize;
        if self.deps.repo_full(repo, times) {
            return Some(slot_word(repo));
        }
        is_capacity_words(outcome).then(|| outcome.unwrap_or("").to_string())
    }

    /// A queued card whose `after` can never be met by itself: the manager
    /// hears it once for each reason, and again only if the reason changes.
    fn note_blocked(&self, coord_id: &str, t: &Value, tasks: &[Value]) {
        let key = key_of(coord_id, id_of(t));
        let wait = after_wait(t, tasks).filter(|w| w.blocked);
        let Some(wait) = wait else {
            self.st().blocked_said.remove(&key);
            return;
        };
        {
            let mut st = self.st();
            if st.blocked_said.get(&key) == Some(&wait.words) {
                return;
            }
            st.blocked_said.insert(key, wait.words.clone());
        }
        self.queue_note(
            coord_id,
            blocked_note(
                t,
                &wait.words,
                wait.reopens.as_deref(),
                wait.reopens_tree.as_deref(),
            ),
        );
    }

    /// the cards a start with ids named that still wait in the queue
    fn first_for(&self, coord_id: &str, tasks: &[Value]) -> Vec<String> {
        let mut st = self.st();
        let ids: Vec<String> = st
            .first
            .get(coord_id)
            .map(|l| {
                l.iter()
                    .filter(|id| {
                        tasks
                            .iter()
                            .any(|t| id_of(t) == id.as_str() && state_of(t) == "queued")
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if ids.is_empty() {
            st.first.remove(coord_id);
        } else {
            st.first.insert(coord_id.to_string(), ids.clone());
        }
        ids
    }

    /// Starts the coordinator's queued cards, one at a time, while fewer than
    /// three of its children work and their repos have a slot. The receiver
    /// resolves when the pass is done.
    pub fn pump(&self, coord_id: &str) -> oneshot::Receiver<()> {
        let coord_id = coord_id.to_string();
        self.queue(move |me| async move { me.pump_job(&coord_id).await })
    }

    async fn pump_job(&self, coord_id: &str) {
        let mut passed = Passed::default();
        let mut came: Option<(Start, Result<ChildStart, String>)> = None;
        loop {
            let start = {
                let _t = self.section();
                if let Some((start, out)) = came.take() {
                    self.st().starting.remove(&start.key);
                    if !self.started(coord_id, &start, out, &mut passed) {
                        return;
                    }
                }
                match self.pass(coord_id, &passed) {
                    Some(start) => start,
                    None => return,
                }
            };
            let out = self
                .under(self.start_card(coord_id, &start.next, start.priority))
                .await;
            came = Some((start, out));
        }
    }

    /// One pass over the queued cards: each says what it waits with, and the
    /// next to start is marked starting. None when the pass starts nothing.
    fn pass(&self, coord_id: &str, passed: &Passed) -> Option<Start> {
        let coord = self.deps.run(coord_id).filter(is_run_active)?;
        let tasks = tasks_of(&coord);
        let held = coord.get("held") == Some(&Value::Bool(true));
        for t in &tasks {
            if state_of(t) != "queued" {
                continue;
            }
            self.note_blocked(coord_id, t, &tasks);
            self.update(coord_id, id_of(t), |x| {
                with_outcome(x, self.wait_words(x, &tasks, held, passed).as_deref())
            });
        }
        if held {
            return None;
        }
        let open: Vec<Value> = tasks
            .iter()
            .filter(|t| !passed.has(id_of(t)))
            .cloned()
            .collect();
        let first = self.first_for(coord_id, &tasks);
        let next = next_to_start(
            &open,
            &mut NextToStartCtx {
                working: self.working(&coord),
                repo_full: &mut |repo: &str, need: usize| self.deps.repo_full(repo, need),
                cards: &tasks,
                held: false,
                first: &first,
            },
        )
        .into_iter()
        .next();
        let Some(next) = next else {
            // a tree card this pass never tried waits for a place in the goal,
            // not for its tree: the tree's words from an earlier pass may no
            // longer be true, so it says nothing, as a plain card in a full goal does
            for t in &tasks {
                if state_of(t) != "queued" || !has(t, "tree") || passed.has(id_of(t)) {
                    continue;
                }
                self.update(coord_id, id_of(t), |x| {
                    if state_of(x) == "queued" && is_tree_wait(s(x, "outcome")) {
                        with_outcome(x, None)
                    } else {
                        x.clone()
                    }
                });
            }
            return None;
        };
        let key = key_of(coord_id, id_of(&next));
        let mut st = self.st();
        let priority = if st.released.remove(&key) {
            "interactive"
        } else {
            "normal"
        };
        st.starting.insert(key.clone());
        Some(Start {
            next,
            tasks,
            key,
            priority,
        })
    }

    /// A card's start: a run card's through `start_child`, a project card's
    /// sprout through the incubator, or the words of a backend with none.
    async fn start_card(
        &self,
        coord_id: &str,
        t: &Value,
        priority: &str,
    ) -> Result<ChildStart, String> {
        if !is_project_card(t) {
            return self.deps.start_child(coord_id, t, priority).await;
        }
        match self.deps.start_project(coord_id, t) {
            Some(start) => start.await.map(ChildStart::Sprout),
            None => Err(NO_PROJECTS.to_string()),
        }
    }

    /// What a start came to, taken by its card. False when the pass ends here.
    fn started(
        &self,
        coord_id: &str,
        start: &Start,
        out: Result<ChildStart, String>,
        passed: &mut Passed,
    ) -> bool {
        let next = &start.next;
        let tasks = &start.tasks;
        let next_id = id_of(next);
        match out {
            Err(err) => {
                self.update(coord_id, next_id, |x| settled_as(x, "failed", Some(&err)));
                self.queue_note(coord_id, start_note(next, &err));
            }
            Ok(ChildStart::Busy(busy)) => {
                // the governor holds every run card at once: they share its window,
                // so the rest wait with the same words and none is tried this pass
                if is_capacity_words(Some(&busy)) {
                    // a card waiting on its after keeps saying so, a project card,
                    // which asks no governor, may still start this pass, and a card
                    // "start anyway" let go keeps the words it waits with
                    for t in tasks {
                        let id = id_of(t);
                        if state_of(t) == "queued"
                            && !passed.has(id)
                            && !is_project_card(t)
                            && after_wait(t, tasks).is_none()
                            && !self.st().released.contains(&key_of(coord_id, id))
                        {
                            passed.set(id, &busy);
                        }
                    }
                    for (id, words) in passed.0.clone() {
                        self.update(coord_id, &id, |x| {
                            if state_of(x) == "queued" {
                                with_outcome(x, Some(&words))
                            } else {
                                x.clone()
                            }
                        });
                    }
                    return tasks.iter().any(|t| {
                        state_of(t) == "queued" && is_project_card(t) && !passed.has(id_of(t))
                    });
                }
                let in_tree = has(next, "tree");
                let words = if in_tree {
                    busy
                } else {
                    slot_word(s(next, "repo").unwrap_or(""))
                };
                passed.set(next_id, &words);
                self.update(coord_id, next_id, |x| with_outcome(x, Some(&words)));
                // a later card on the same tree waits behind it with its words, so
                // cards on one tree start in the order they would go
                if in_tree {
                    for t in tasks {
                        let id = id_of(t);
                        if state_of(t) != "queued"
                            || t.get("tree") != next.get("tree")
                            || t.get("repo") != next.get("repo")
                            || passed.has(id)
                            || after_wait(t, tasks).is_some()
                        {
                            continue;
                        }
                        passed.set(id, &words);
                        self.update(coord_id, id, |x| {
                            if state_of(x) == "queued" {
                                with_outcome(x, Some(&words))
                            } else {
                                x.clone()
                            }
                        });
                    }
                }
            }
            Ok(ChildStart::Sprout(made)) => {
                let sprout_id = id_of(&made).to_string();
                self.update(coord_id, next_id, |x| {
                    let mut m = obj(x);
                    m.insert("state".into(), json!("running"));
                    m.insert("sprout".into(), json!(sprout_id));
                    with_outcome(&Value::Object(m), None)
                });
                // the sprout may have moved before the card held its id: read it again
                let sprout = if self.deps.reads_sprouts() {
                    self.deps.sprout(&sprout_id)
                } else {
                    Some(made)
                };
                let now = self.deps.run(coord_id).and_then(|c| find_card(&c, next_id));
                if let Some(now) = now.filter(|n| state_of(n) == "running") {
                    match sprout {
                        Some(sp) => self.step_project(coord_id, &now, &sp),
                        None => self.project_gone(coord_id, &now),
                    }
                }
            }
            Ok(ChildStart::Group(group)) => {
                self.update(coord_id, next_id, |x| {
                    let mut m = obj(x);
                    m.insert("state".into(), json!("running"));
                    m.insert("group".into(), json!(id_of(&group)));
                    with_outcome(&Value::Object(m), None)
                });
                // a group can settle inside its own start, as a child can
                let now = self.deps.run(coord_id).and_then(|c| find_card(&c, next_id));
                if let Some(now) = now {
                    self.settle_group(coord_id, &now);
                }
            }
            Ok(ChildStart::Flow(flow)) => {
                let flow_id = id_of(&flow).to_string();
                self.update(coord_id, next_id, |x| {
                    let mut m = obj(x);
                    for k in ["work", "branch", "run"] {
                        m.shift_remove(k);
                    }
                    m.insert("state".into(), json!("running"));
                    m.insert("flow".into(), json!(flow_id));
                    carry_branch(&mut m, flow.get("branch"));
                    with_outcome(&Value::Object(m), None)
                });
                // a flow can end inside its own start, before its card knew its id
                self.follow_flow(&self.deps.flow(&flow_id).unwrap_or(flow));
            }
            Ok(ChildStart::Run(child)) => {
                self.update(coord_id, next_id, |x| {
                    let mut m = obj(x);
                    for k in ["work", "branch"] {
                        m.shift_remove(k);
                    }
                    m.insert("state".into(), json!("running"));
                    m.insert("run".into(), json!(id_of(&child)));
                    carry_branch(&mut m, child.get("branch"));
                    if x.get("tree").is_some() {
                        m.insert(
                            "treeRepo".into(),
                            child.get("repoId").cloned().unwrap_or(Value::Null),
                        );
                    }
                    with_outcome(&Value::Object(m), None)
                });
                // a child can end inside its own start, before its card knew its
                // id. The TypeScript follows the live run it was handed; here the
                // run is read again, since `child` is what it was at its start.
                let now = self.deps.run(id_of(&child)).unwrap_or(child);
                self.follow(&now);
            }
        }
        true
    }

    /// Pumps every coordinator still going with a card queued: any branch
    /// run's end, a child's or anyone's, may free a slot one waits for.
    fn pump_all(&self) {
        for r in self.deps.runs() {
            if is_coord(&r)
                && is_run_active(&r)
                && tasks_of(&r).iter().any(|t| state_of(t) == "queued")
            {
                drop(self.pump(id_of(&r)));
            }
        }
    }

    /// The kept trees moved (a tree's setup settled, a merge ended): pumps
    /// every coordinator still going with a card queued for a tree, and a
    /// limited tree card waiting for its tree tries its resume again (FR-067).
    /// The kept trees are not in canopy-server, so only the tests call it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn on_trees(&self) {
        let _t = self.turn();
        for r in self.deps.runs() {
            if is_coord(&r)
                && is_run_active(&r)
                && tasks_of(&r)
                    .iter()
                    .any(|t| state_of(t) == "queued" && has(t, "tree"))
            {
                drop(self.pump(id_of(&r)));
            }
        }
        self.retry_in_tree(None);
    }

    /// A tree card that waits after the limit for its tree to be free tries
    /// its resume again, as a wake would: in the tree `repo_id` names, or in
    /// every tree when None.
    fn retry_in_tree(&self, repo_id: Option<&str>) {
        for coord in self.deps.runs() {
            if !is_coord(&coord) || !is_run_active(&coord) {
                continue;
            }
            for t in tasks_of(&coord) {
                if waits_for_tree(&t) && repo_id.is_none_or(|r| s(&t, "treeRepo") == Some(r)) {
                    drop(self.resume_limited(id_of(&coord), id_of(&t), "normal"));
                }
            }
        }
    }

    /* ---------- children ---------- */

    /// A child moved: its card settles when it has (see `child_settled`). A
    /// run no card has yet may be a later one on a card's branch, which the
    /// card takes (`adopt`).
    fn follow(&self, child: &Value) {
        let Some(parent) = word(child, "parent") else {
            return self.follow_branch(child);
        };
        let Some(coord) = self.deps.run(parent) else {
            return;
        };
        let task = tasks_of(&coord)
            .into_iter()
            .find(|t| s(t, "run") == Some(id_of(child)))
            .or_else(|| self.adopt(&coord, child));
        let Some(task) = task.filter(|t| state_of(t) == "running") else {
            return;
        };
        self.settle(id_of(&coord), &task, child);
    }

    /// A run that names no coordinator but works on a card's branch: a
    /// landing or PR fix on a flow card's branch. The card that already
    /// follows it settles on it; else the first coordinator whose card holds
    /// that branch adopts it on adopt's terms.
    fn follow_branch(&self, child: &Value) {
        let origin = child.get("branch").and_then(|b| word(b, "origin"));
        if origin.is_none() || canopy_core::js::truthy_at(child, "flowStep") {
            return;
        }
        let coords: Vec<Value> = self.deps.runs().into_iter().filter(is_coord).collect();
        for coord in &coords {
            let Some(task) = tasks_of(coord)
                .into_iter()
                .find(|t| s(t, "run") == Some(id_of(child)))
            else {
                continue;
            };
            if state_of(&task) == "running" {
                self.settle(id_of(coord), &task, child);
            }
            return;
        }
        for coord in &coords {
            let Some(task) = self.adopt(coord, child) else {
                continue;
            };
            if state_of(&task) == "running" {
                self.settle(id_of(coord), &task, child);
            }
            return;
        }
    }

    /// A later run on a card's branch that names the coordinator (a fix, a
    /// follow-up), or names none (`follow_branch`), becomes the card's run:
    /// the card goes back to running with no outcome and settles again on it.
    fn adopt(&self, coord: &Value, run: &Value) -> Option<Value> {
        let Some(branch) = run
            .get("branch")
            .filter(|b| canopy_core::js::truthy(Some(b)))
        else {
            return self.adopt_in_tree(coord, run);
        };
        let origin = word(branch, "origin")?;
        if canopy_core::js::truthy_at(run, "flowStep")
            || !is_run_active(run)
            || !is_coord(coord)
            || !is_run_active(coord)
        {
            return None;
        }
        let coord_id = id_of(coord);
        let t = tasks_of(coord).into_iter().find(|x| {
            s(x, "branch") == Some(origin) && matches!(state_of(x), "running" | "done" | "failed")
        })?;
        let id = id_of(&t).to_string();
        if card_landed(&t) || self.st().starting.contains(&key_of(coord_id, &id)) {
            return None;
        }
        let own = word(&t, "run").and_then(|r| self.deps.run(r));
        if own.is_some_and(|o| is_run_active(&o)) {
            return None;
        }
        let flow = word(&t, "flow").and_then(|f| self.deps.flow(f));
        if flow.is_some_and(|f| flow_active(&f)) {
            return None;
        }
        if let Some(r) = word(&t, "run") {
            self.cancel(r);
        }
        if let Some(f) = word(&t, "flow") {
            self.cancel(&flow_key(f));
        }
        self.update(coord_id, &id, |x| {
            let mut m = obj(x);
            m.shift_remove("flow");
            m.shift_remove("limited");
            m.insert("state".into(), json!("running"));
            m.insert("run".into(), json!(id_of(run)));
            with_outcome(&Value::Object(m), None)
        });
        self.deps.run(coord_id).and_then(|c| find_card(&c, &id))
    }

    /// A later run in place in a card's kept tree (FR-067): one that works
    /// now, is no flow's step, and names this coordinator, still going, as
    /// its `parent`. With several cards on one tree, the last whose own run
    /// is not at work takes it.
    fn adopt_in_tree(&self, coord: &Value, run: &Value) -> Option<Value> {
        let coord_id = id_of(coord);
        if canopy_core::js::truthy_at(run, "flowStep")
            || !is_run_active(run)
            || s(run, "parent") != Some(coord_id)
            || !is_coord(coord)
            || !is_run_active(coord)
        {
            return None;
        }
        let tasks = tasks_of(coord);
        let repo = run.get("repoId");
        let ran: Vec<&Value> = tasks
            .iter()
            .filter(|x| has(x, "tree") && x.get("treeRepo") == repo)
            .collect();
        if ran.is_empty() {
            return None;
        }
        let of_tree = |x: &Value| -> bool {
            has(x, "tree")
                && (x.get("treeRepo") == repo
                    || ran
                        .iter()
                        .any(|c| c.get("repo") == x.get("repo") && c.get("tree") == x.get("tree")))
        };
        if tasks
            .iter()
            .any(|x| of_tree(x) && self.st().starting.contains(&key_of(coord_id, id_of(x))))
        {
            return None;
        }
        let t = ran.iter().rfind(|x| {
            if !matches!(state_of(x), "running" | "done" | "failed") {
                return false;
            }
            let own = word(x, "run").and_then(|r| self.deps.run(r));
            !own.is_some_and(|o| is_run_active(&o))
        })?;
        let id = id_of(t).to_string();
        if let Some(r) = word(t, "run") {
            self.cancel(r);
        }
        self.update(coord_id, &id, |x| {
            let mut m = obj(x);
            m.shift_remove("limited");
            m.insert("state".into(), json!("running"));
            m.insert("run".into(), json!(id_of(run)));
            with_outcome(&Value::Object(m), None)
        });
        self.deps.run(coord_id).and_then(|c| find_card(&c, &id))
    }

    /// When a child counts as settled is `child_settled`'s rule. A timer waits
    /// only for the ready wait to pass. A child still unsettled after that
    /// has an entry in the queue, so it waits on the landing and PR
    /// broadcasts' `recheck` and sets none.
    fn settle(&self, coord_id: &str, task: &Value, child: &Value) {
        if is_run_active(child) {
            return;
        }
        let task_id = id_of(task);
        let child_id = id_of(child);
        let in_tree = has(task, "tree");
        let limited = s(child, "status") == Some("limited");
        if limited && limited_of(task).unwrap_or(0.0) < 1.0 {
            // the work is sound and waits for the reset: the card keeps its run
            // until the child resumes on its branch (FR-036). A tree card whose
            // resume found its tree busy keeps those words, as a queued one does.
            let outcome = s(task, "outcome");
            if limited_of(task).is_none()
                || !(is_capacity_words(outcome) || (in_tree && is_tree_wait(outcome)))
            {
                let words = limited_words_in(
                    child.get("limited").and_then(Limited::from_value).as_ref(),
                    self.now(),
                    &self.deps.zone(),
                );
                self.update(coord_id, task_id, |x| {
                    let mut m = obj(&with_outcome(x, Some(&words)));
                    m.insert("limited".into(), json!(0));
                    Value::Object(m)
                });
                let place = match s(task, "tree") {
                    Some(tree) => format!("in tree {tree}"),
                    None => "on its branch".to_string(),
                };
                self.queue_note(
                    coord_id,
                    format!(
                        "canopy: task {task_id} ({}) stopped at the plan's usage limit; it carries on {place} after the reset",
                        canopy_core::js::field(task, "title")
                    ),
                );
            }
            return;
        }
        if limited {
            // limited again after its resume: it fails, so a misread text cannot loop
            let twice = "the plan's usage limit, twice in a row";
            self.cancel(child_id);
            self.update(coord_id, task_id, |x| settled_as(x, "failed", Some(twice)));
            let note = if in_tree {
                tree_note(task, child, twice)
            } else {
                settle_note(
                    task,
                    child,
                    &self.deps.landing(child).view().landing(),
                    Some("failed"),
                )
            };
            self.queue_note(coord_id, note);
            return;
        }
        if let Some(tree) = s(task, "tree") {
            return self.settle_in_tree(coord_id, task, child, tree);
        }
        let branch = self.deps.landing(child);
        let ended = child
            .get("endedAt")
            .and_then(Value::as_f64)
            .unwrap_or_else(|| self.now());
        let left = ended + self.deps.ready_wait() - self.now();
        let Some(got) = child_settled(child, &branch.view(), left <= 0.0) else {
            if left > 0.0 {
                self.later(child_id, left);
            } else {
                self.cancel(child_id);
            }
            return;
        };
        self.cancel(child_id);
        self.take(coord_id, task_id, &got);
        if let Some(work) = word(task, "work") {
            self.deps
                .work_note(work, &format!("card {task_id} settled: {}", got.outcome));
        }
        self.queue_note(
            coord_id,
            settle_note(task, child, &branch.view().landing(), None),
        );
    }

    /// a card takes a settlement's state and outcome
    fn take(&self, coord_id: &str, task_id: &str, got: &CardSettlement) {
        self.update(coord_id, task_id, |x| {
            settled_as(x, got.state.word(), Some(&got.outcome))
        });
    }

    /// A card in a kept tree settles on its run alone (`tree_settled`): there
    /// is no branch to land, so the landing queue is never read and no timer
    /// waits. The note is `tree_note` (FR-067).
    fn settle_in_tree(&self, coord_id: &str, task: &Value, child: &Value, tree: &str) {
        let Some(got) = tree_settled(child, tree) else {
            return;
        };
        self.cancel(id_of(child));
        self.take(coord_id, id_of(task), &got);
        self.queue_note(coord_id, tree_note(task, child, &got.outcome));
    }

    /// A card's flow moved: a card that failed `stopped` goes back to running
    /// when its flow is active again (picked up) while its coordinator is
    /// still going, and a running card settles when its flow has.
    fn follow_flow(&self, flow: &Value) {
        for coord in self.deps.runs() {
            if !is_coord(&coord) {
                continue;
            }
            let Some(t) = tasks_of(&coord)
                .into_iter()
                .find(|x| s(x, "flow") == Some(id_of(flow)))
            else {
                continue;
            };
            if state_of(&t) == "failed"
                && s(&t, "outcome") == Some("stopped")
                && flow_active(flow)
                && is_run_active(&coord)
            {
                self.update(id_of(&coord), id_of(&t), |x| settled_as(x, "running", None));
            } else if state_of(&t) == "running" {
                self.settle_flow(id_of(&coord), &t, flow);
            }
            return;
        }
    }

    /// A card's flow settles it by `flow_settled`, the branch read by its
    /// origin and the ready wait counted from the flow's end, as a child's is
    /// from its run's; the note is `flow_note`.
    fn settle_flow(&self, coord_id: &str, task: &Value, flow: &Value) {
        let key = flow_key(id_of(flow));
        if flow_active(flow) {
            self.cancel(&key);
            return;
        }
        let branch = flow
            .get("branch")
            .filter(|b| canopy_core::js::truthy(Some(b)))
            .and_then(|b| self.deps.branch(s(b, "origin").unwrap_or("")))
            .unwrap_or_default();
        let ended = flow
            .get("endedAt")
            .and_then(Value::as_f64)
            .unwrap_or_else(|| self.now());
        let left = ended + self.deps.ready_wait() - self.now();
        let Some(got) = flow_settled(flow, &branch.view(), left <= 0.0) else {
            if left > 0.0 {
                self.later(&key, left);
            } else {
                self.cancel(&key);
            }
            return;
        };
        self.cancel(&key);
        let task_id = id_of(task);
        self.take(coord_id, task_id, &got);
        if let Some(work) = word(task, "work") {
            self.deps
                .work_note(work, &format!("card {task_id} settled: {}", got.outcome));
        }
        self.queue_note(coord_id, flow_note(task, flow, &branch.view().landing()));
    }

    /// A group card settles on the group's word (`group_settled`). A group's
    /// changes reach here through `recheck`.
    fn settle_group(&self, coord_id: &str, task: &Value) {
        let task_id = id_of(task);
        let Some(group) = word(task, "group").and_then(|g| self.deps.group(g)) else {
            self.update(coord_id, task_id, |x| {
                settled_as(x, "failed", Some("its group is no longer kept"))
            });
            return;
        };
        let Some(got) = group_settled(&group) else {
            return;
        };
        self.take(coord_id, task_id, &got);
        self.queue_note(coord_id, group_note(task, &group, &got.outcome));
    }

    /* ---------- project cards (FR-067) ---------- */

    /// The running project cards that hold a sprout, in every coordinator: a
    /// coordinator that ended still has its card settle, with nothing said.
    #[cfg_attr(not(test), allow(dead_code))]
    fn holding(&self, id: &str) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        for coord in self.deps.runs() {
            if !is_coord(&coord) {
                continue;
            }
            for t in tasks_of(&coord) {
                if state_of(&t) == "running" && is_project_card(&t) && s(&t, "sprout") == Some(id) {
                    out.push((id_of(&coord).to_string(), t));
                }
            }
        }
        out
    }

    /// A running project card takes its sprout's step (`project_step`). A
    /// wait sets its words, and the manager hears it each time the card comes
    /// to wait on Eric with new words. Done or failed settles it with its note.
    fn step_project(&self, coord_id: &str, t: &Value, sprout: &Value) {
        let task_id = id_of(t);
        let (state, words, note_state) = match project_step(sprout) {
            ProjectStep::Wait { wait, needs_you } => {
                if s(t, "outcome") == Some(wait.as_str()) {
                    return;
                }
                self.update(coord_id, task_id, |x| with_outcome(x, Some(&wait)));
                if needs_you {
                    self.queue_note(coord_id, project_note(t, &wait, ProjectNoteState::Waits));
                }
                return;
            }
            ProjectStep::Done(words) => ("done", words, ProjectNoteState::Done),
            ProjectStep::Fail(words) => ("failed", words, ProjectNoteState::Failed),
        };
        self.update(coord_id, task_id, |x| settled_as(x, state, Some(&words)));
        self.queue_note(coord_id, project_note(t, &words, note_state));
    }

    /// A running project card whose sprout the incubator no longer keeps fails.
    fn project_gone(&self, coord_id: &str, t: &Value) {
        self.update(coord_id, id_of(t), |x| {
            settled_as(x, "failed", Some(PROJECT_GONE))
        });
        self.queue_note(
            coord_id,
            project_note(t, PROJECT_GONE, ProjectNoteState::Failed),
        );
    }

    /// A running project card read again off its sprout. A sprout off the
    /// incubator's list leaves the card as it is; only `on_sprout_gone` fails
    /// it. A card holding no sprout fails at once. A backend that cannot read
    /// a sprout leaves the card to `on_sprout`.
    fn recheck_project(&self, coord_id: &str, t: &Value) {
        if !self.deps.reads_sprouts() {
            return;
        }
        let Some(sprout) = s(t, "sprout") else {
            self.project_gone(coord_id, t);
            return;
        };
        if let Some(sp) = self.deps.sprout(sprout) {
            self.step_project(coord_id, t, &sp);
        }
    }

    /// The incubator's every change to a sprout: the running project card
    /// holding it takes its step. canopy-server's incubator makes no
    /// sprout for a card, so only the tests call it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn on_sprout(&self, sprout: &Value) {
        let _t = self.turn();
        for (coord_id, t) in self.holding(id_of(sprout)) {
            self.step_project(&coord_id, &t, sprout);
        }
    }

    /// The incubator dismissed a sprout: the running project card holding it
    /// fails `PROJECT_GONE`, with its note.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn on_sprout_gone(&self, id: &str) {
        let _t = self.turn();
        for (coord_id, t) in self.holding(id) {
            self.project_gone(&coord_id, &t);
        }
    }

    /* ---------- capacity (FR-036) ---------- */

    /// The cards waiting for capacity, as the chip lists them: queued ones
    /// the governor holds and running ones whose child hit the limit, a tree
    /// card whose resume waits for its tree to be free among them.
    pub fn held_starts(&self) -> Vec<Value> {
        let mut out = Vec::new();
        for coord in self.deps.runs() {
            if !is_coord(&coord) || !is_run_active(&coord) {
                continue;
            }
            for t in tasks_of(&coord) {
                if is_project_card(&t) {
                    continue;
                }
                let outcome = s(&t, "outcome");
                let waits = (matches!(state_of(&t), "queued" | "running")
                    && is_capacity_words(outcome))
                    || waits_for_tree(&t);
                if !waits {
                    continue;
                }
                let child = word(&t, "run").and_then(|r| self.deps.run(r));
                let since = child
                    .as_ref()
                    .and_then(|c| c.get("endedAt"))
                    .filter(|v| !v.is_null())
                    .or_else(|| coord.get("startedAt"))
                    .cloned()
                    .unwrap_or(Value::Null);
                out.push(json!({
                    "id": format!("card:{}:{}", id_of(&coord), id_of(&t)),
                    "what": t.get("title").cloned().unwrap_or(Value::Null),
                    "repoId": t.get("repo").cloned().unwrap_or(Value::Null),
                    "priority": "normal",
                    "why": outcome.unwrap_or("waiting for capacity"),
                    "since": since,
                }));
            }
        }
        out
    }

    /// The governor may have let go: queued cards are pumped again, and a
    /// card whose child hit the limit resumes it on its branch when `go` says
    /// normal work may start.
    pub fn wake(&self, go: &dyn Fn() -> bool) {
        let _t = self.turn();
        self.pump_all();
        if !go() {
            return;
        }
        for coord in self.deps.runs() {
            if !is_coord(&coord) || !is_run_active(&coord) {
                continue;
            }
            for t in tasks_of(&coord) {
                if state_of(&t) == "running" && limited_of(&t) == Some(0.0) {
                    drop(self.resume_limited(id_of(&coord), id_of(&t), "normal"));
                }
            }
        }
    }

    /// "Start anyway" on a held card, once as interactive. A queued card goes
    /// to the head of the cards tried first. One the pass does not start
    /// answers 409 with the words it waits with, and is not let go later.
    pub async fn release(&self, coord_id: &str, task_id: &str) -> Result<(), CoordError> {
        let key = key_of(coord_id, task_id);
        let done = {
            let _t = self.turn();
            let task = self
                .deps
                .run(coord_id)
                .and_then(|c| find_card(&c, task_id))
                .filter(|t| is_capacity_words(s(t, "outcome")) || waits_for_tree(t));
            let Some(task) = task else {
                return Err(CoordError::new(
                    format!("card {task_id} is not waiting for capacity"),
                    404,
                ));
            };
            if state_of(&task) == "running" {
                Err(self.resume_limited(coord_id, task_id, "interactive"))
            } else {
                let mut st = self.st();
                let mut first = vec![task_id.to_string()];
                first.extend(
                    st.first
                        .get(coord_id)
                        .into_iter()
                        .flatten()
                        .filter(|id| id.as_str() != task_id)
                        .cloned(),
                );
                st.first.insert(coord_id.to_string(), first);
                st.released.insert(key.clone());
                drop(st);
                Ok(self.pump(coord_id))
            }
        };
        let done = match done {
            Ok(done) => done,
            Err(resumed) => {
                return match resumed.await.ok().flatten() {
                    None => Ok(()),
                    Some(NotResumed::Busy(busy)) => Err(CoordError::conflict(busy)),
                    Some(NotResumed::Why(why)) => Err(CoordError::conflict(format!(
                        "card {task_id} cannot resume: {why}"
                    ))),
                };
            }
        };
        let _ = done.await;
        let _t = self.turn();
        // a pass that never tried it leaves its key, which would let it go as
        // interactive whenever it is next tried
        self.st().released.remove(&key);
        let now = self.deps.run(coord_id).and_then(|c| find_card(&c, task_id));
        match now {
            Some(now) if !matches!(state_of(&now), "queued" | "dropped") => Ok(()),
            now => Err(CoordError::conflict(
                now.as_ref()
                    .and_then(|n| s(n, "outcome"))
                    .map(String::from)
                    .unwrap_or_else(|| format!("card {task_id} did not start")),
            )),
        }
    }

    /// The child that hit the limit carries on on its branch: a new run, the
    /// card following it, its count kept so a second limit fails the card.
    /// None once the card carries on (resumed, or held again by the
    /// governor); `Busy` with the words when nothing started for any other
    /// reason; else why it does not, a resume that failed the card included.
    fn resume_limited(
        &self,
        coord_id: &str,
        task_id: &str,
        priority: &'static str,
    ) -> oneshot::Receiver<Option<NotResumed>> {
        let coord_id = coord_id.to_string();
        let task_id = task_id.to_string();
        self.queue(move |me| async move {
            let (task, child, key) = {
                let _t = me.section();
                let coord = me.deps.run(&coord_id);
                let task = coord.as_ref().and_then(|c| find_card(c, &task_id));
                let (Some(_), Some(task)) = (coord.filter(is_run_active), task) else {
                    return Some(NotResumed::Why("the coordinator has ended".into()));
                };
                if state_of(&task) != "running" || limited_of(&task) != Some(0.0) {
                    return Some(NotResumed::Why(format!(
                        "it is {}, not waiting after a limit",
                        state_of(&task)
                    )));
                }
                let Some(child) = word(&task, "run").and_then(|r| me.deps.run(r)) else {
                    let why = format!(
                        "its run {} is gone since it hit the limit (a restart), so nothing carries it on",
                        s(&task, "run").unwrap_or("?")
                    );
                    me.update(&coord_id, &task_id, |x| settled_as(x, "failed", Some(&why)));
                    return Some(NotResumed::Why(why));
                };
                if s(&child, "status") != Some("limited") {
                    return Some(NotResumed::Why(format!(
                        "its run {} is {}, not limited",
                        id_of(&child),
                        canopy_core::js::field(&child, "status")
                    )));
                }
                let key = key_of(&coord_id, &task_id);
                me.st().starting.insert(key.clone());
                (task, child, key)
            };
            let out = match me.deps.resume_child(&coord_id, &task, &child, priority) {
                Some(resume) => me.under(resume).await,
                None => {
                    me.st().starting.remove(&key);
                    return Some(NotResumed::Why("this backend cannot resume a child".into()));
                }
            };
            let _t = me.section();
            me.st().starting.remove(&key);
            match out {
                Err(err) => {
                    me.update(&coord_id, &task_id, |x| settled_as(x, "failed", Some(&err)));
                    me.queue_note(&coord_id, start_note(&task, &err));
                    Some(NotResumed::Why(err))
                }
                Ok(ChildResume::Busy(busy)) => {
                    let tree_wait = has(&task, "tree") && is_tree_wait(Some(&busy));
                    let capacity = is_capacity_words(Some(&busy));
                    // only the words `settle` keeps go on the card: any others
                    // would be taken back by the next recheck, which says the
                    // limit again each time
                    if capacity || tree_wait {
                        me.update(&coord_id, &task_id, |x| with_outcome(x, Some(&busy)));
                    }
                    (!capacity).then_some(NotResumed::Busy(busy))
                }
                Ok(ChildResume::Run(next)) => {
                    me.update(&coord_id, &task_id, |x| {
                        let mut m = obj(&with_outcome(x, None));
                        m.insert("run".into(), json!(id_of(&next)));
                        m.insert("limited".into(), json!(1));
                        if let Some(b) = next.get("branch").filter(|b| canopy_core::js::truthy(Some(b))) {
                            m.insert("branch".into(), b.get("origin").cloned().unwrap_or(Value::Null));
                        }
                        Value::Object(m)
                    });
                    // the live run, as above
                    let now = me.deps.run(id_of(&next)).unwrap_or(next);
                    me.follow(&now);
                    None
                }
            }
        })
    }

    /// Every card waiting on a child or a flow that ended is looked at again:
    /// the landing queue or the PR watch moved, or a ready child's wait ran
    /// out. So is every card that settled ready, PR opened or with a winner
    /// picked, a card failed on a closed PR, a group card whose group needs
    /// Eric, and a running project card, read off its sprout.
    pub fn recheck(&self) {
        let _t = self.turn();
        self.recheck_in_turn();
    }

    /// `recheck()` inside the broadcast that tells of the change, where
    /// index.ts calls it: the landing queue's, the PR watch's and the
    /// groups'. It runs at once unless another thread is in a turn, and
    /// then answers false and leaves it to the caller's ordered task: the
    /// teller may hold a lock that turn is waiting for (the flow engine's,
    /// which starts a card's flow inside a turn and tells the groups of a
    /// flow's change with its lock held).
    pub fn recheck_now(&self) -> bool {
        let Some(_t) = self.try_turn() else {
            return false;
        };
        self.recheck_in_turn();
        true
    }

    fn recheck_in_turn(&self) {
        for coord in self.deps.runs() {
            if !is_coord(&coord) {
                continue;
            }
            let coord_id = id_of(&coord);
            for t in tasks_of(&coord) {
                let state = state_of(&t);
                let outcome = s(&t, "outcome");
                if (state == "done" && may_land_later(outcome))
                    || (state == "failed" && (outcome == Some("PR closed") || group_needs_eric(&t)))
                {
                    self.land_later(&coord, &t);
                }
                if state != "running" {
                    continue;
                }
                if is_project_card(&t) {
                    self.recheck_project(coord_id, &t);
                    continue;
                }
                if let Some(flow) = word(&t, "flow") {
                    match self.deps.flow(flow) {
                        Some(f) => self.settle_flow(coord_id, &t, &f),
                        None => self.settle_flow_gone(coord_id, &t),
                    }
                    continue;
                }
                if word(&t, "group").is_some() {
                    self.settle_group(coord_id, &t);
                }
                let Some(run) = word(&t, "run") else {
                    continue;
                };
                match self.deps.run(run) {
                    Some(child) => self.settle(coord_id, &t, &child),
                    None => self.update(coord_id, id_of(&t), |x| {
                        settled_as(x, "failed", Some("its run is no longer kept"))
                    }),
                }
            }
        }
    }

    /// A settled card whose work landed since turns landed, the manager hears
    /// it, and the cards after it may start. A done card whose work will not
    /// land as it stood turns failed. A card failed on a closed PR only turns
    /// landed. A group card whose group needed Eric takes the group's word
    /// again.
    fn land_later(&self, coord: &Value, t: &Value) {
        let coord_id = id_of(coord);
        let task_id = id_of(t);
        let got = self.late_outcome(t);
        if got.as_ref().is_some_and(|g| g.outcome == "landed") {
            self.update(coord_id, task_id, |x| settled_as(x, "done", Some("landed")));
            self.queue_note(coord_id, landed_note(t));
            if is_run_active(coord) && tasks_of(coord).iter().any(|x| state_of(x) == "queued") {
                drop(self.pump(coord_id));
            }
            return;
        }
        if group_needs_eric(t) {
            let Some(got) = got.filter(|g| Some(g.outcome.as_str()) != s(t, "outcome")) else {
                return;
            };
            let group = word(t, "group").and_then(|g| self.deps.group(g));
            self.take(coord_id, task_id, &got);
            match (got.state, group) {
                (SettledState::Done, Some(group)) => {
                    self.queue_note(coord_id, group_note(t, &group, &got.outcome));
                }
                (SettledState::Failed, _) => {
                    self.queue_note(coord_id, late_fail_note(t, &got.outcome));
                }
                _ => {}
            }
            return;
        }
        let Some(got) = got.filter(|g| g.state == SettledState::Failed && state_of(t) == "done")
        else {
            return;
        };
        self.update(coord_id, task_id, |x| {
            settled_as(x, "failed", Some(&got.outcome))
        });
        if let Some(work) = word(t, "work") {
            self.deps.work_note(
                work,
                &format!("card {task_id} settled again: {}", got.outcome),
            );
        }
        self.queue_note(coord_id, late_fail_note(t, &got.outcome));
    }

    /// What became of a settled card's work since: its group's word, or its
    /// branch's (`later_outcome`), read off its run while the runner keeps it.
    fn late_outcome(&self, t: &Value) -> Option<CardSettlement> {
        if let Some(group) = word(t, "group") {
            return self.deps.group(group).and_then(|g| group_settled(&g));
        }
        let child = word(t, "run").and_then(|r| self.deps.run(r));
        let b = match child {
            Some(child) => Some(self.deps.landing(&child)),
            None => word(t, "branch").and_then(|o| self.deps.branch(o)),
        }?;
        later_outcome(&self.with_work(t, b).view())
    }

    /// A branch's facts with its card's work item read too: an item closed
    /// landed says the branch landed after the queue let its entry go.
    fn with_work(&self, t: &Value, mut b: Branch) -> Branch {
        if word(t, "work").is_some_and(|w| self.deps.work_state(w).as_deref() == Some("landed")) {
            b.work_landed = true;
        }
        b
    }

    /// A running flow card whose flow the backend no longer keeps settles off
    /// its branch while that says how, waits while the queue still holds it
    /// or the sort has yet to read it, and fails when nothing is known.
    fn settle_flow_gone(&self, coord_id: &str, t: &Value) {
        let task_id = id_of(t);
        let b = word(t, "branch")
            .and_then(|o| self.deps.branch(o))
            .map(|b| self.with_work(t, b));
        let left = b
            .as_ref()
            .and_then(|b| b.branch_ended)
            .map_or(0.0, |ended| {
                ended as f64 + self.deps.ready_wait() - self.now()
            });
        let got = b
            .as_ref()
            .map(|b| flow_gone_settled(&b.view(), left <= 0.0));
        let (Some(b), Some(got)) = (b, got) else {
            self.update(coord_id, task_id, |x| {
                settled_as(x, "failed", Some("its flow is no longer kept"))
            });
            return;
        };
        let got = match got {
            FlowGone::Waits => {
                if left > 0.0
                    && let Some(flow) = word(t, "flow")
                {
                    self.later(&flow_key(flow), left);
                }
                return;
            }
            FlowGone::Unknown => {
                self.update(coord_id, task_id, |x| {
                    settled_as(x, "failed", Some("its flow is no longer kept"))
                });
                return;
            }
            FlowGone::Settled(got) => got,
        };
        if let Some(flow) = word(t, "flow") {
            self.cancel(&flow_key(flow));
        }
        self.take(coord_id, task_id, &got);
        if let Some(work) = word(t, "work") {
            self.deps
                .work_note(work, &format!("card {task_id} settled: {}", got.outcome));
        }
        self.queue_note(
            coord_id,
            flow_gone_note(t, &got.outcome, &b.view().landing()),
        );
    }

    fn later(&self, child_id: &str, ms: f64) {
        let mut st = self.st();
        if st.timers.contains_key(child_id) {
            return;
        }
        let n = self.timer_ids.fetch_add(1, Ordering::SeqCst);
        let me = self.me.clone();
        let key = child_id.to_string();
        let wait = std::time::Duration::from_millis((ms + 50.0).max(0.0) as u64);
        let timer = tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            let Some(me) = me.upgrade() else {
                return;
            };
            let mine = {
                let mut st = me.st();
                let mine = st.timers.get(&key).is_some_and(|(id, _)| *id == n);
                if mine {
                    st.timers.remove(&key);
                }
                mine
            };
            if mine {
                me.recheck();
            }
        });
        st.timers
            .insert(child_id.to_string(), (n, timer.abort_handle()));
    }

    fn cancel(&self, child_id: &str) {
        if let Some((_, t)) = self.st().timers.remove(child_id) {
            t.abort();
        }
    }

    /* ---------- notes ---------- */

    /// A note for the coordinator's chat, said on its next idle turn; nothing
    /// once it has ended.
    fn queue_note(&self, coord_id: &str, text: String) {
        if !self.deps.run(coord_id).is_some_and(|c| is_run_active(&c)) {
            return;
        }
        self.st()
            .notes
            .entry(coord_id.to_string())
            .or_default()
            .push(text);
        self.flush_soon(coord_id);
    }

    /// `flushSoon()`: the coordinator's oldest waiting note is said once the
    /// stretch that asked has ended (`drain`).
    fn flush_soon(&self, coord_id: &str) {
        self.st().soon.push_back(coord_id.to_string());
    }

    /// The turn's end: every flush asked for runs, in the order asked, a
    /// flush asked for by another included.
    fn drain(&self) {
        loop {
            let Some(coord_id) = self.st().soon.pop_front() else {
                return;
            };
            self.flush(&coord_id);
        }
    }

    /// Says the oldest waiting note when the coordinator is idle, with every
    /// card's state as it is then under it (`with_cards`).
    fn flush(&self, coord_id: &str) {
        let Some(coord) = self.deps.run(coord_id).filter(is_run_active) else {
            self.st().notes.remove(coord_id);
            return;
        };
        if s(&coord, "status") != Some("idle") {
            return;
        }
        let text = {
            let mut st = self.st();
            match st.notes.get_mut(coord_id) {
                Some(list) if !list.is_empty() => list.remove(0),
                _ => return,
            }
        };
        let said = self
            .deps
            .say(coord_id, &with_cards(&text, &tasks_of(&coord)));
        let mut st = self.st();
        if let Some(list) = st.notes.get_mut(coord_id) {
            if said.is_err() {
                // it was not idle after all; the note waits for the next turn
                list.insert(0, text);
            }
            if list.is_empty() {
                st.notes.remove(coord_id);
            }
        }
    }

    /// The coordinator ended: its cards that never started are dropped and
    /// its waiting notes go. Its children go on as branch runs of their own.
    fn end(&self, coord: &Value) {
        let coord_id = id_of(coord);
        let tasks = tasks_of(coord);
        {
            let mut st = self.st();
            st.notes.remove(coord_id);
            st.first.remove(coord_id);
            st.numbers.remove(coord_id);
            let mine = format!("{coord_id}:");
            st.blocked_said.retain(|k, _| !k.starts_with(&mine));
            st.released.retain(|k| !k.starts_with(&mine));
        }
        // its children's cards still settle on the broadcasts' recheck, with
        // nothing said, so no timer need outlive it
        for t in &tasks {
            if let Some(r) = word(t, "run") {
                self.cancel(r);
            }
            if let Some(f) = word(t, "flow") {
                self.cancel(&flow_key(f));
            }
        }
        let waits = |t: &Value| matches!(state_of(t), "proposed" | "queued");
        if !tasks.iter().any(waits) {
            return;
        }
        self.set_tasks(
            coord_id,
            tasks
                .iter()
                .map(|t| {
                    if waits(t) {
                        settled_as(t, "dropped", None)
                    } else {
                        t.clone()
                    }
                })
                .collect(),
        );
    }

    /// The Runner's every change. An in-place run's end, Eric's or any, may
    /// free the tree a limited tree card's resume waits for.
    pub fn on_run(&self, run: &Value) {
        let _t = self.turn();
        let branch = canopy_core::js::truthy_at(run, "branch");
        if word(run, "parent").is_some() || branch {
            self.follow(run);
        }
        if is_coord(run) {
            if !is_run_active(run) {
                self.end(run);
            } else if s(run, "status") == Some("idle") && self.st().notes.contains_key(id_of(run)) {
                self.flush_soon(id_of(run));
            }
        }
        if !is_run_active(run) {
            self.pump_all();
            if !branch {
                self.retry_in_tree(Some(s(run, "repoId").unwrap_or("")));
            }
        }
    }

    /// A card's flow settles its card, or puts it back to running once picked
    /// up. A finished flow frees a branch slot or an in-place tree that a
    /// queued card or a limited card's resume may be waiting for.
    pub fn on_flow(&self, flow: &Value) {
        let _t = self.turn();
        self.follow_flow(flow);
        if !flow_active(flow) {
            self.pump_all();
            if !canopy_core::js::truthy_at(flow, "branch") {
                self.retry_in_tree(Some(s(flow, "repoId").unwrap_or("")));
            }
        }
    }

    /* ---------- routes ---------- */

    /// `handle()` past the method and the path: `act` is the word after
    /// `/api/coordinator/`, None for any this hub does not answer. `body` is
    /// None when it passed `MAX_BODY`.
    pub async fn answer(
        &self,
        act: &str,
        body: Option<&[u8]>,
        caller: Option<&Caller>,
    ) -> Option<(u16, Value)> {
        if !matches!(act, "plan" | "tasks" | "start" | "hold" | "followup") {
            return None;
        }
        let Some(bytes) = body else {
            return Some((413, json!({ "error": "body too large" })));
        };
        let b = match crate::routes::object_body(bytes) {
            Ok(b) => b,
            Err(crate::routes::BodyRefusal::Malformed) => {
                return Some((400, json!({ "error": "the body must be a JSON object" })));
            }
        };
        let got = match act {
            "plan" => self.plan(caller, &b).await,
            "tasks" => self.edit(caller, &b).await,
            "hold" => self.hold(caller, &b).await,
            "followup" => self.followup(caller, &b).await,
            _ => self.begin(caller, &b).await,
        };
        Some(match got {
            Ok(v) => (200, v),
            Err(e) => (e.status, json!({ "error": e.message })),
        })
    }
}

/// `...(x.branch ? { branch: x.branch.origin } : {}), ...(x.branch?.work ? { work: x.branch.work } : {})`
fn carry_branch(m: &mut Map<String, Value>, branch: Option<&Value>) {
    let Some(branch) = branch.filter(|b| canopy_core::js::truthy(Some(b))) else {
        return;
    };
    m.insert(
        "branch".into(),
        branch.get("origin").cloned().unwrap_or(Value::Null),
    );
    if canopy_core::js::truthy_at(branch, "work") {
        m.insert(
            "work".into(),
            branch.get("work").cloned().unwrap_or(Value::Null),
        );
    }
}
