//! Live collision warnings (FR-040, `src/server/collisions.ts`): the
//! touched set of each live run, the pairs that overlap now, and which
//! chats have heard of them. Memory only: it writes nothing and never
//! holds a run. The sets and the words are canopy-core's `touch.rs`.
//!
//! A run that edits files another live run in the same repo edits (or a
//! queued branch's sorted files, or the checkout's uncommitted files for a
//! branch run) gets a note on its timeline, the landing queue gets a
//! notice, the overlap is remembered on the branch records, and an idle
//! chat is told once. Two runs in one checkout are told by name (FR-073).
//!
//! What it reaches goes through `CollisionDeps`; canopy-server's are the
//! runner, the scan and the landing hub (`ServerCollisions` in
//! `branches.rs`). The hub never holds its own lock while it calls them,
//! since the landing hub reads `list` and `working` under its own: each
//! change works out what to do under the lock and does it after.
//!
//! `on_run` and `on_landing` read the scan's repos, which sit behind an
//! async lock, before they change anything, so a change is whole once it
//! starts; canopy-server calls them from the one task that hears the
//! runner's changes in order.

use canopy_core::js::{field, str_at, truthy_at};
use canopy_core::landing::{in_queue, sent_back, stopped_whole};
use canopy_core::touch::{
    Side, Touched, add_step, children_say, collide, collision_line, collision_notice,
    collision_say, flipped, from_files, from_status, touch_name, touched_of,
};
use canopy_core::types::Repo;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

pub type Fut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// `CollisionDeps`.
pub trait CollisionDeps: Send + Sync + 'static {
    /// this backend's live runs, as JSON
    fn runs(&self) -> Vec<Value>;
    /// the scan's repo by id, for its checkout's uncommitted files
    fn repo<'a>(&'a self, id: &'a str) -> Fut<'a, Option<Repo>>;
    /// the queue's info: queued and ready branches' sorted files
    fn landing(&self) -> Value;
    /// `Runner.note`
    fn note(&self, id: &str, text: &str);
    /// `Runner.say`; an error when the chat is not idle
    fn say(&self, id: &str, text: &str) -> Result<(), String>;
    /// `LandingHub.notice`
    fn notify(&self, n: Map<String, Value>);
    /// `LandingHub.republish`
    fn publish(&self);
    /// saves a live overlap on its branch record, without publishing
    fn remember_overlap(&self, origin: &str, with: &str, paths: &[String]);
    /// whether the chat's say is off for a repo (`collisionSay: false`)
    fn say_off<'a>(&'a self, repo_path: &'a str) -> Fut<'a, bool>;
    /// members of one group never collide
    fn group_of(&self, run: &Value) -> Option<String>;
    fn now(&self) -> f64;
}

#[derive(Clone)]
struct PendingSay {
    run: String,
    pair: String,
    text: String,
    /// which queueing this is, for `trySay`'s check that it still stands
    serial: u64,
}

#[derive(Default)]
struct Inner {
    touched: HashMap<String, Touched>,
    step_ids: HashMap<String, HashSet<String>>,
    collisions: Vec<Value>,
    said_at: HashMap<String, usize>,
    said: HashSet<String>,
    pending: Vec<(String, PendingSay)>,
    sending: HashSet<String>,
    serial: u64,
}

/// What a change does once the lock is let go, in the order it was decided.
enum Effect {
    Note(String, String),
    Notify(Map<String, Value>),
    Remember(String, String, Vec<String>),
    Flush(String),
    Publish,
}

/// `CollisionHub`.
pub struct CollisionHub {
    deps: Arc<dyn CollisionDeps>,
    inner: Mutex<Inner>,
    me: Weak<CollisionHub>,
}

fn active(run: &Value) -> bool {
    matches!(
        str_at(run, "status"),
        Some("working") | Some("idle") | Some("waiting")
    )
}

fn say_key(run: &str, pair: &str) -> String {
    format!("{run}\0{pair}")
}

/// `relevantEntry()`: no entry, or one in the queue, sent back, or held
/// for a judge.
fn relevant_entry(entry: Option<&Value>) -> bool {
    match entry {
        None => true,
        Some(e) => in_queue(e) || sent_back(e) || str_at(e, "state") == Some("judge"),
    }
}

fn status_files(repo: Option<&Repo>) -> Vec<Value> {
    repo.and_then(|r| r.status.as_ref())
        .and_then(|s| serde_json::to_value(&s.files).ok())
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
}

fn with_of(c: &Value) -> Value {
    c.get("with").cloned().unwrap_or(Value::Null)
}

fn with_kind(c: &Value) -> String {
    field(&with_of(c), "kind")
}

impl CollisionHub {
    pub fn new(deps: Arc<dyn CollisionDeps>) -> Arc<CollisionHub> {
        Arc::new_cyclic(|me| CollisionHub {
            deps,
            inner: Mutex::new(Inner::default()),
            me: me.clone(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `list()`: the live collisions, newest first.
    pub fn list(&self) -> Vec<Value> {
        let mut out = self.lock().collisions.clone();
        let at = |c: &Value| c.get("at").and_then(Value::as_f64).unwrap_or(0.0);
        out.sort_by(|a, b| canopy_core::js::sort_order(at(b) - at(a)));
        out
    }

    fn active_runs(&self) -> Vec<Value> {
        self.deps.runs().into_iter().filter(active).collect()
    }

    /// `working()`: the sets of a repo's live runs.
    pub fn working(&self, repo_id: &str) -> Vec<Touched> {
        let runs: Vec<Value> = self
            .active_runs()
            .into_iter()
            .filter(|r| str_at(r, "repoId") == Some(repo_id))
            .collect();
        let groups: Vec<Option<String>> = runs.iter().map(|r| self.deps.group_of(r)).collect();
        let mut inner = self.lock();
        runs.iter()
            .zip(groups)
            .map(|(r, g)| touch_run(&mut inner, r, g))
            .collect()
    }

    /// `onRun()`: a run changed. Its first sight builds its set from every
    /// step, later ones add the new steps; an ended run's set and pairs go.
    pub async fn on_run(&self, run: &Value) {
        if !active(run) {
            let landing = self.deps.landing();
            let live = self.active_runs();
            let changed = {
                let mut inner = self.lock();
                let before = inner.collisions.clone();
                let id = field(run, "id");
                inner.touched.remove(&id);
                inner.step_ids.remove(&id);
                prune(&mut inner, &live, &landing);
                prune_messages(&mut inner);
                before != inner.collisions
            };
            if changed {
                self.deps.publish();
            }
            return;
        }
        let repo = self.deps.repo(&field(run, "repoId")).await;
        let landing = self.deps.landing();
        let mut live = self.active_runs();
        let id = field(run, "id");
        if !live.iter().any(|r| field(r, "id") == id) {
            live.push(run.clone());
        }
        let groups: HashMap<String, Option<String>> = live
            .iter()
            .map(|r| (field(r, "id"), self.deps.group_of(r)))
            .collect();
        let now = self.deps.now();
        let effects = {
            let mut inner = self.lock();
            let before = inner.collisions.clone();
            let me = touch_run(&mut inner, run, groups.get(&id).cloned().flatten());
            let sides = sides(&mut inner, run, &live, &landing, repo.as_ref(), &groups);
            let previous = inner.collisions.clone();
            let result = collide(
                &previous,
                &me,
                &sides,
                &field(run, "repoId"),
                now,
                &inner.said_at,
            );
            inner.collisions = result.live.clone();
            let mut fx = vec![];
            remember_changed(&previous, &result.live, &live, &mut fx);
            self.process(
                &mut inner,
                &result.fresh,
                &result.grown,
                &live,
                now,
                &mut fx,
            );
            prune_messages(&mut inner);
            if truthy_at(run, "chat") && str_at(run, "status") == Some("idle") {
                fx.push(Effect::Flush(id.clone()));
            }
            if before != inner.collisions {
                fx.push(Effect::Publish);
            }
            fx
        };
        self.apply(effects);
    }

    /// `onRepo()`: a repo's status changed: its uncommitted files against
    /// its live branch runs.
    pub fn on_repo(&self, repo: &Repo) {
        let live = self.active_runs();
        let groups: HashMap<String, Option<String>> = live
            .iter()
            .map(|r| (field(r, "id"), self.deps.group_of(r)))
            .collect();
        let now = self.deps.now();
        let checkout = Side {
            touched: from_status(&status_files(Some(repo))),
            with: json!({ "kind": "checkout" }),
        };
        let effects = {
            let mut inner = self.lock();
            let before = inner.collisions.clone();
            let mut fx = vec![];
            for run in &live {
                if str_at(run, "repoId") != Some(repo.id.as_str()) || !run_branch(run) {
                    continue;
                }
                let rid = field(run, "id");
                let touched = touch_run(&mut inner, run, groups.get(&rid).cloned().flatten());
                let pair = format!("{rid}+checkout");
                let prior: Vec<Value> = inner
                    .collisions
                    .iter()
                    .filter(|c| str_at(c, "id") == Some(pair.as_str()))
                    .cloned()
                    .collect();
                let result = collide(
                    &prior,
                    &touched,
                    std::slice::from_ref(&checkout),
                    &repo.id,
                    now,
                    &inner.said_at,
                );
                let mut next: Vec<Value> = inner
                    .collisions
                    .iter()
                    .filter(|c| str_at(c, "id") != Some(pair.as_str()))
                    .cloned()
                    .collect();
                next.extend(result.live.iter().cloned());
                inner.collisions = next;
                remember_changed(&prior, &result.live, &live, &mut fx);
                self.process(
                    &mut inner,
                    &result.fresh,
                    &result.grown,
                    &live,
                    now,
                    &mut fx,
                );
            }
            prune_messages(&mut inner);
            if before != inner.collisions {
                fx.push(Effect::Publish);
            }
            fx
        };
        self.apply(effects);
    }

    /// `onLanding()`: the queue changed: departed branches pruned, newly
    /// ready ones compared.
    pub async fn on_landing(&self, info: &Value) {
        let live = self.active_runs();
        let mut repos: HashMap<String, Option<Repo>> = HashMap::new();
        for r in &live {
            let id = field(r, "repoId");
            if let std::collections::hash_map::Entry::Vacant(slot) = repos.entry(id) {
                let got = self.deps.repo(slot.key()).await;
                slot.insert(got);
            }
        }
        let groups: HashMap<String, Option<String>> = live
            .iter()
            .map(|r| (field(r, "id"), self.deps.group_of(r)))
            .collect();
        let now = self.deps.now();
        let effects = {
            let mut inner = self.lock();
            let before = inner.collisions.clone();
            prune(&mut inner, &live, info);
            let mut fx = vec![];
            for run in &live {
                let rid = field(run, "id");
                let touched = touch_run(&mut inner, run, groups.get(&rid).cloned().flatten());
                let repo = repos.get(&field(run, "repoId")).cloned().flatten();
                let sides = sides(&mut inner, run, &live, info, repo.as_ref(), &groups);
                let previous = inner.collisions.clone();
                let result = collide(
                    &previous,
                    &touched,
                    &sides,
                    &field(run, "repoId"),
                    now,
                    &inner.said_at,
                );
                inner.collisions = result.live.clone();
                remember_changed(&previous, &result.live, &live, &mut fx);
                self.process(
                    &mut inner,
                    &result.fresh,
                    &result.grown,
                    &live,
                    now,
                    &mut fx,
                );
            }
            prune(&mut inner, &live, info);
            prune_messages(&mut inner);
            if before != inner.collisions {
                fx.push(Effect::Publish);
            }
            fx
        };
        self.apply(effects);
    }

    fn apply(&self, effects: Vec<Effect>) {
        for e in effects {
            match e {
                Effect::Note(id, text) => self.deps.note(&id, &text),
                Effect::Notify(n) => self.deps.notify(n),
                Effect::Remember(origin, with, paths) => {
                    self.deps.remember_overlap(&origin, &with, &paths)
                }
                Effect::Flush(run) => self.flush(&run),
                Effect::Publish => self.deps.publish(),
            }
        }
    }

    /// `process()`: each fresh or grown pair noted on both sides; a fresh
    /// one is a notice and is said to the chats.
    fn process(
        &self,
        inner: &mut Inner,
        fresh: &[Value],
        grown: &[Value],
        live: &[Value],
        now: f64,
        fx: &mut Vec<Effect>,
    ) {
        let fresh_ids: HashSet<String> = fresh.iter().map(|c| field(c, "id")).collect();
        for c in fresh.iter().chain(grown) {
            let id = field(c, "id");
            let n = c.get("paths").and_then(Value::as_array).map_or(0, Vec::len);
            inner.said_at.insert(id.clone(), n);
            note_sides(c, live, fx);
            if fresh_ids.contains(&id) {
                if let Some(touching) = live.iter().find(|r| field(r, "id") == field(c, "run")) {
                    let b = touching.get("branch").filter(|b| b.is_object());
                    let mut n = Map::new();
                    n.insert(
                        "entry".into(),
                        json!(b.map_or_else(|| field(touching, "id"), |b| field(b, "origin"))),
                    );
                    n.insert(
                        "repoId".into(),
                        touching.get("repoId").cloned().unwrap_or(Value::Null),
                    );
                    n.insert(
                        "branch".into(),
                        json!(b.map_or_else(|| field(c, "name"), |b| field(b, "name"))),
                    );
                    n.insert(
                        "note".into(),
                        touching.get("note").cloned().unwrap_or(Value::Null),
                    );
                    n.insert("kind".into(), json!("collision"));
                    n.insert("why".into(), json!(collision_notice(c)));
                    fx.push(Effect::Notify(n));
                }
                self.say_sides(inner, c, live, now, fx);
            }
        }
    }

    fn say_sides(
        &self,
        inner: &mut Inner,
        c: &Value,
        live: &[Value],
        now: f64,
        fx: &mut Vec<Effect>,
    ) {
        let find = |id: &str| live.iter().find(|r| field(r, "id") == id);
        let first = find(&field(c, "run"));
        let w = with_of(c);
        let other_run = (field(&w, "kind") == "run").then(|| field(&w, "run"));
        let started = |r: &Value| {
            let at = r.get("startedAt").and_then(Value::as_f64).unwrap_or(0.0);
            let words = canopy_core::treelines::ago_f(at / 1000.0, now);
            if words.is_empty() {
                "0m".to_string()
            } else {
                words
            }
        };
        if let Some(f) = first.filter(|f| truthy_at(f, "chat")) {
            let other = other_run.as_deref().and_then(find);
            let when = other.map(started).unwrap_or_default();
            queue_say(inner, f, c, &collision_say(c, &when), fx);
        }
        let Some(other_id) = other_run else {
            return;
        };
        let second = find(&other_id);
        if let (Some(s), Some(f)) = (second.filter(|s| truthy_at(s, "chat")), first) {
            let view = flipped(c, &field(f, "verb"));
            queue_say(inner, s, c, &collision_say(&view, &started(f)), fx);
        }
        let parent_of = |r: Option<&Value>| {
            r.and_then(|r| r.get("parent"))
                .and_then(Value::as_str)
                .filter(|p| !p.is_empty())
                .map(String::from)
        };
        if let Some(p) = parent_of(first)
            && parent_of(second).as_deref() == Some(p.as_str())
            && let Some(parent) = live
                .iter()
                .find(|r| field(r, "id") == p && truthy_at(r, "chat"))
        {
            let paths: Vec<String> = c
                .get("paths")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            let text = children_say(&field(c, "name"), &field(&w, "name"), &paths);
            queue_say(inner, parent, c, &text, fx);
        }
    }

    fn flush(&self, run_id: &str) {
        let keys: Vec<String> = self
            .lock()
            .pending
            .iter()
            .filter(|(_, p)| p.run == run_id)
            .map(|(k, _)| k.clone())
            .collect();
        for key in keys {
            // the TypeScript's trySay runs to its first await at once: the
            // checks before it are made here, the rest in a task
            let Some((pending, run)) = self.say_ready(&key) else {
                continue;
            };
            if let Some(hub) = self.me.upgrade() {
                tokio::spawn(async move { hub.try_say(key, pending, run).await });
            }
        }
    }

    fn current_run(&self, id: &str) -> Option<Value> {
        self.active_runs()
            .into_iter()
            .find(|r| field(r, "id") == id)
    }

    fn pending_of(&self, key: &str) -> Option<PendingSay> {
        self.lock()
            .pending
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, p)| p.clone())
    }

    fn collision_stands(&self, pair: &str) -> bool {
        self.lock()
            .collisions
            .iter()
            .any(|c| str_at(c, "id") == Some(pair))
    }

    fn drop_pending(&self, key: &str) {
        self.lock().pending.retain(|(k, _)| k != key);
    }

    /// `trySay()` up to its first await: the pending say and its chat when
    /// the chat is idle now, marked as sending; a chat gone, or a pair gone,
    /// drops it.
    fn say_ready(&self, key: &str) -> Option<(PendingSay, Value)> {
        if self.lock().sending.contains(key) {
            return None;
        }
        let pending = self.pending_of(key)?;
        let run = self.current_run(&pending.run);
        let chat = run.as_ref().is_some_and(|r| truthy_at(r, "chat"));
        if !chat || !self.collision_stands(&pending.pair) {
            self.drop_pending(key);
            return None;
        }
        let run = run?;
        if str_at(&run, "status") != Some("idle") {
            return None;
        }
        self.lock().sending.insert(key.to_string());
        Some((pending, run))
    }

    /// The rest of `trySay()`: the say sent once its chat is still idle; a
    /// say the chat refuses stays pending for its next idle change.
    async fn try_say(&self, key: String, pending: PendingSay, run: Value) {
        let repo = self.deps.repo(&field(&run, "repoId")).await;
        let off = match &repo {
            Some(r) => self.deps.say_off(&r.path).await,
            None => false,
        };
        let finish = |hub: &CollisionHub| {
            hub.lock().sending.remove(&key);
        };
        let still = self
            .pending_of(&key)
            .is_some_and(|p| p.serial == pending.serial);
        if !still || !self.collision_stands(&pending.pair) {
            finish(self);
            return;
        }
        if off {
            {
                let mut inner = self.lock();
                inner.said.insert(key.clone());
                inner.pending.retain(|(k, _)| k != &key);
            }
            finish(self);
            return;
        }
        let latest = self.current_run(&pending.run);
        let Some(latest) =
            latest.filter(|r| truthy_at(r, "chat") && str_at(r, "status") == Some("idle"))
        else {
            finish(self);
            return;
        };
        if self.deps.say(&field(&latest, "id"), &pending.text).is_ok() {
            let mut inner = self.lock();
            inner.said.insert(key.clone());
            inner.pending.retain(|(k, _)| k != &key);
        }
        finish(self);
    }
}

fn run_branch(run: &Value) -> bool {
    run.get("branch").is_some_and(Value::is_object)
}

/// `touchRun()`: a run's set, built on first sight and grown by its new
/// steps after; its name and group follow the run.
fn touch_run(inner: &mut Inner, run: &Value, group: Option<String>) -> Touched {
    let id = field(run, "id");
    let steps = canopy_core::js::list_at(run, "steps");
    if !inner.touched.contains_key(&id) {
        let t = touched_of(run, group.as_deref());
        inner.touched.insert(id.clone(), t.clone());
        inner
            .step_ids
            .insert(id, steps.iter().map(|s| field(s, "id")).collect());
        return t;
    }
    let mut ids = inner.step_ids.remove(&id).unwrap_or_default();
    let t = inner.touched.get_mut(&id).expect("kept above");
    t.group = group;
    // a run's name can arrive, or change, after its first step
    t.name = touch_name(run);
    for step in steps {
        let sid = field(step, "id");
        if ids.contains(&sid) {
            continue;
        }
        add_step(t, step);
        ids.insert(sid);
    }
    let out = t.clone();
    inner.step_ids.insert(id, ids);
    out
}

/// `sides()`: what a run is compared with: the repo's other live runs, its
/// ready or stopped branches still in or sent back from the queue, and for
/// a branch run the checkout's uncommitted files.
fn sides(
    inner: &mut Inner,
    run: &Value,
    live: &[Value],
    landing: &Value,
    repo: Option<&Repo>,
    groups: &HashMap<String, Option<String>>,
) -> Vec<Side> {
    let rid = field(run, "id");
    let repo_id = field(run, "repoId");
    let mut out = vec![];
    for other in live {
        let oid = field(other, "id");
        if oid == rid || field(other, "repoId") != repo_id {
            continue;
        }
        let touched = touch_run(inner, other, groups.get(&oid).cloned().flatten());
        let mut with = Map::new();
        with.insert("kind".into(), json!("run"));
        with.insert("run".into(), json!(oid));
        with.insert(
            "verb".into(),
            other.get("verb").cloned().unwrap_or(Value::Null),
        );
        with.insert("name".into(), json!(touched.name));
        // two runs with no branch share the checkout's files on disk (FR-073)
        if !run_branch(run) && !run_branch(other) {
            with.insert("shared".into(), json!(true));
        }
        out.push(Side {
            touched,
            with: Value::Object(with),
        });
    }
    let live_ids: HashSet<String> = live.iter().map(|r| field(r, "id")).collect();
    let entries = canopy_core::js::list_at(landing, "entries");
    let origin = run
        .get("branch")
        .and_then(|b| b.get("origin"))
        .and_then(Value::as_str);
    for rec in canopy_core::js::list_at(landing, "runs") {
        if field(rec, "repoId") != repo_id
            || origin == Some(field(rec, "id").as_str())
            || live_ids.contains(&field(rec, "runId"))
        {
            continue;
        }
        if str_at(rec, "state") != Some("ready") && !stopped_whole(rec) {
            continue;
        }
        let rec_id = field(rec, "id");
        if !relevant_entry(entries.iter().find(|e| field(e, "id") == rec_id)) {
            continue;
        }
        let files = rec
            .get("review")
            .and_then(|r| r.get("files"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let group = rec.get("group").and_then(Value::as_str);
        out.push(Side {
            touched: from_files(
                &field(rec, "runId"),
                &rec_id,
                &field(rec, "branch"),
                &files,
                group,
            ),
            with: json!({ "kind": "branch", "origin": rec_id, "branch": field(rec, "branch") }),
        });
    }
    if run_branch(run) {
        out.push(Side {
            touched: from_status(&status_files(repo)),
            with: json!({ "kind": "checkout" }),
        });
    }
    out
}

/// `branchStillPresent()`
fn branch_still_present(c: &Value, info: &Value, live_ids: &HashSet<String>) -> bool {
    let w = with_of(c);
    if field(&w, "kind") != "branch" {
        return true;
    }
    let origin = field(&w, "origin");
    let repo_id = field(c, "repoId");
    let Some(rec) = canopy_core::js::list_at(info, "runs")
        .iter()
        .find(|r| field(r, "id") == origin && field(r, "repoId") == repo_id)
    else {
        return false;
    };
    if (str_at(rec, "state") != Some("ready") && !stopped_whole(rec))
        || live_ids.contains(&field(rec, "runId"))
    {
        return false;
    }
    let rec_id = field(rec, "id");
    relevant_entry(
        canopy_core::js::list_at(info, "entries")
            .iter()
            .find(|e| field(e, "id") == rec_id),
    )
}

/// `prune()`: pairs whose runs ended or whose branch left the queue go.
fn prune(inner: &mut Inner, live: &[Value], info: &Value) {
    let ids: HashSet<String> = live.iter().map(|r| field(r, "id")).collect();
    inner.collisions.retain(|c| {
        ids.contains(&field(c, "run"))
            && (with_kind(c) != "run" || ids.contains(&field(&with_of(c), "run")))
            && branch_still_present(c, info, &ids)
    });
    let kept: HashSet<String> = inner.collisions.iter().map(|c| field(c, "id")).collect();
    inner.said_at.retain(|k, _| kept.contains(k));
}

fn prune_messages(inner: &mut Inner) {
    let ids: HashSet<String> = inner.collisions.iter().map(|c| field(c, "id")).collect();
    inner.pending.retain(|(_, p)| ids.contains(&p.pair));
    inner.said.retain(|key| {
        let pair = key.split_once('\0').map_or("", |(_, p)| p);
        ids.contains(pair)
    });
}

/// `rememberChanged()`: every changed path set kept on the branch records,
/// growth too small to say again included.
fn remember_changed(previous: &[Value], current: &[Value], live: &[Value], fx: &mut Vec<Effect>) {
    let shape = |c: &Value| json!({ "with": c.get("with"), "paths": c.get("paths") }).to_string();
    let before: HashMap<String, String> = previous
        .iter()
        .map(|c| (field(c, "id"), shape(c)))
        .collect();
    for c in current {
        if before.get(&field(c, "id")) == Some(&shape(c)) {
            continue;
        }
        remember_overlap(c, live, fx);
    }
}

/// `rememberOverlap()`: only overlaps with runs or branches; the
/// checkout's status is never kept as a branch's warning.
fn remember_overlap(c: &Value, live: &[Value], fx: &mut Vec<Effect>) {
    let w = with_of(c);
    if field(&w, "kind") == "checkout" {
        return;
    }
    let Some(first) = live.iter().find(|r| field(r, "id") == field(c, "run")) else {
        return;
    };
    let paths: Vec<String> = c
        .get("paths")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let first_branch = first.get("branch").filter(|b| b.is_object());
    if let Some(b) = first_branch {
        let with_name = if field(&w, "kind") == "run" {
            field(&w, "name")
        } else {
            field(&w, "branch")
        };
        fx.push(Effect::Remember(
            field(b, "origin"),
            with_name,
            paths.clone(),
        ));
    }
    let first_name = first_branch.map_or_else(|| field(c, "name"), |b| field(b, "name"));
    if field(&w, "kind") == "run" {
        let second = live.iter().find(|r| field(r, "id") == field(&w, "run"));
        if let Some(b) = second
            .and_then(|s| s.get("branch"))
            .filter(|b| b.is_object())
        {
            fx.push(Effect::Remember(field(b, "origin"), first_name, paths));
        }
        return;
    }
    if field(&w, "kind") == "branch" {
        fx.push(Effect::Remember(field(&w, "origin"), first_name, paths));
    }
}

fn note_sides(c: &Value, live: &[Value], fx: &mut Vec<Effect>) {
    let first = live.iter().find(|r| field(r, "id") == field(c, "run"));
    if let Some(f) = first {
        fx.push(Effect::Note(field(f, "id"), collision_line(c)));
    }
    let w = with_of(c);
    if field(&w, "kind") == "run"
        && let (Some(s), Some(f)) = (
            live.iter().find(|r| field(r, "id") == field(&w, "run")),
            first,
        )
    {
        fx.push(Effect::Note(
            field(s, "id"),
            collision_line(&flipped(c, &field(f, "verb"))),
        ));
    }
}

fn queue_say(inner: &mut Inner, run: &Value, c: &Value, text: &str, fx: &mut Vec<Effect>) {
    let rid = field(run, "id");
    let pair = field(c, "id");
    let key = say_key(&rid, &pair);
    if inner.said.contains(&key) || inner.pending.iter().any(|(k, _)| k == &key) {
        return;
    }
    inner.serial += 1;
    let serial = inner.serial;
    inner.pending.push((
        key,
        PendingSay {
            run: rid.clone(),
            pair,
            text: text.to_string(),
            serial,
        },
    ));
    fx.push(Effect::Flush(rid));
}

#[cfg(test)]
mod tests;
