//! The hub's tests (`src/server/coordinator.test.ts`), one module for each
//! stretch of its describes, on the fakes below.
//!
//! The TypeScript tests share module state reset before each test; here a
//! test makes its own `Fx` and hubs over it (`hub`). A dependency a test
//! replaces goes in `Over`, as the TypeScript's `hub({ ... })` takes it.
//!
//! JavaScript runs a test's lines between two awaits as one stretch, and the
//! hub says its waiting notes when that stretch ends. A test that makes
//! several changes in one such stretch holds `h.turn()` around them and
//! drops it before its next await.

use super::*;
use canopy_core::coordinator::CARDS_NOW;
use std::sync::OnceLock;

mod capacity;
mod cards;
mod ending;
mod plan;
mod project;
mod tree;
mod waits;
mod workflow;

pub(super) type AsyncStart = Arc<
    dyn Fn(Ctx, String, Value, String) -> Fut<'static, Result<ChildStart, String>> + Send + Sync,
>;
pub(super) type AsyncResume = Arc<
    dyn Fn(Ctx, String, Value, Value, String) -> Fut<'static, Result<ChildResume, String>>
        + Send
        + Sync,
>;
pub(super) type AsyncFollow = Arc<
    dyn Fn(Ctx, String, Value, Option<String>, String) -> Fut<'static, Result<ChildResume, String>>
        + Send
        + Sync,
>;
pub(super) type AsyncProject =
    Arc<dyn Fn(Ctx, String, Value) -> Fut<'static, Result<Value, String>> + Send + Sync>;

/// The dependencies a test replaces; None keeps the fake's own.
#[derive(Default, Clone)]
#[allow(clippy::type_complexity)]
pub(super) struct Over {
    pub start_child: Option<AsyncStart>,
    pub resume_child: Option<AsyncResume>,
    pub follow_tree: Option<AsyncFollow>,
    pub start_project: Option<AsyncProject>,
    pub sprout: Option<Arc<dyn Fn(&Ctx, &str) -> Option<Value> + Send + Sync>>,
    pub projects: Option<Arc<dyn Fn(&Ctx) -> Option<String> + Send + Sync>>,
    pub say: Option<Arc<dyn Fn(&Ctx, &str, &str) -> Result<(), String> + Send + Sync>>,
    pub repo_full: Option<Arc<dyn Fn(&Ctx, &str, usize) -> bool + Send + Sync>>,
    pub group: Option<Arc<dyn Fn(&Ctx, &str) -> Option<Value> + Send + Sync>>,
    pub known: Option<Arc<dyn Fn(&Ctx, &str) -> Option<RepoLocation> + Send + Sync>>,
    pub landing: Option<Arc<dyn Fn(&Ctx, &Value) -> Branch + Send + Sync>>,
    pub branch: Option<Arc<dyn Fn(&Ctx, &str) -> Option<Branch> + Send + Sync>>,
    pub flow: Option<Arc<dyn Fn(&Ctx, &str) -> Option<Value> + Send + Sync>>,
    pub loadouts: Option<Arc<dyn Fn(&Ctx) -> LoadoutsInfo + Send + Sync>>,
    pub workflows:
        Option<Arc<dyn Fn(Ctx, String, bool) -> Fut<'static, Vec<PlanWorkflow>> + Send + Sync>>,
    pub goal_files: Option<Arc<dyn Fn(Ctx, String) -> Fut<'static, Vec<String>> + Send + Sync>>,
    pub tree_card: Option<Arc<dyn Fn(&Ctx, &str) -> bool + Send + Sync>>,
    pub work_note: Option<Arc<dyn Fn(&Ctx, &str, &str) + Send + Sync>>,
    pub work_state: Option<Arc<dyn Fn(&Ctx, &str) -> Option<String> + Send + Sync>>,
    /// called with the run after its cards or its hold changed
    pub broadcast: Option<Arc<dyn Fn(&Ctx, &Value) + Send + Sync>>,
    pub ready_wait: Option<f64>,
}

/// What a test's fakes share (the TypeScript's module state).
pub(super) struct Fx {
    /// every run, in the order first set
    pub runs: Mutex<Vec<Value>>,
    /// the notes said, `{ id, text, cards? }`
    pub said: Mutex<Vec<Value>>,
    /// the cards started, `{ coord, task }`
    pub started: Mutex<Vec<Value>>,
    pub full: Mutex<HashSet<String>>,
    pub refuse: Mutex<HashMap<String, String>>,
    pub busy: Mutex<HashSet<String>>,
    /// a child's branch facts, by the child's id
    pub branches: Mutex<HashMap<String, Branch>>,
    pub sent: AtomicUsize,
    pub clock: Mutex<f64>,
    pub n: AtomicUsize,
    /// the workflows asked for, `{ repo, withRepo }`
    pub asked: Mutex<Vec<Value>>,
    /// every flow, in the order first set
    pub flows: Mutex<Vec<Value>>,
}

/// What a replaced dependency is handed: the shared state and its hub.
#[derive(Clone)]
pub(super) struct Ctx {
    pub fx: Arc<Fx>,
    pub hub: Arc<CoordinatorHub>,
}

struct Fake {
    fx: Arc<Fx>,
    over: Over,
    hub: OnceLock<Weak<CoordinatorHub>>,
}

pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `lo()`: a loadout as kit.json holds it.
pub(super) fn lo(over: Value) -> Value {
    let mut l = json!({ "name": "quick", "note": "", "harness": "claude", "model": "default", "effort": "default", "skills": [], "mcp": [], "canopyTools": false });
    merge(&mut l, &over);
    l
}

/// `LoadoutsInfo` from its JSON, as the TypeScript tests write it.
pub(super) fn kit_of(info: Value) -> LoadoutsInfo {
    serde_json::from_value(info).expect("a LoadoutsInfo")
}

/// `kit`: the one loadout the fakes know.
pub(super) fn kit() -> LoadoutsInfo {
    kit_of(json!({ "base": [], "loadouts": [lo(json!({}))], "errors": [], "servers": [] }))
}

/// `{ ...base, ...over }`
pub(super) fn merge(base: &mut Value, over: &Value) {
    if let (Some(b), Some(o)) = (base.as_object_mut(), over.as_object()) {
        for (k, v) in o {
            b.insert(k.clone(), v.clone());
        }
    }
}

/// `branch()`: a child's branch.
pub(super) fn branch(id: &str, state: &str) -> Value {
    json!({ "name": format!("run/x-{id}"), "target": "main", "base": "b", "dir": format!("/w/{id}"), "state": state, "origin": format!("br-{id}"), "work": "w-test2345" })
}

/// `page`: a page's token.
pub(super) fn page() -> Caller {
    Caller {
        id: "p1".into(),
        kind: CallerKind::Page,
        label: "page mac".into(),
        created: 0,
        used: 0,
        term: None,
        run: None,
        user: None,
    }
}

/// `coordCaller()`: a coordinator's token, bound to `run` when given.
pub(super) fn coord_caller(run: Option<&str>) -> Caller {
    Caller {
        id: "k1".into(),
        kind: CallerKind::Coordinator,
        label: "coordinator web".into(),
        created: 0,
        used: 0,
        term: None,
        run: run.map(String::from),
        user: None,
    }
}

/// `task()`: a plan's task.
pub(super) fn task(over: Value) -> Value {
    let mut t = json!({ "title": "fix the login", "repo": "web", "note": "the login form drops the email", "action": "propose" });
    merge(&mut t, &over);
    t
}

/// the ids of a list of cards, runs or flows
pub(super) fn ids(list: &[Value]) -> Vec<String> {
    list.iter().map(|t| id_of(t).to_string()).collect()
}

/// a card's state and outcome, as `toMatchObject({ state, outcome })` reads them
pub(super) fn so(card: Option<Value>) -> (String, Option<String>) {
    let card = card.expect("the card");
    (
        state_of(&card).to_string(),
        s(&card, "outcome").map(String::from),
    )
}

/// a branch's facts from the TypeScript's `ChildBranch` literal
pub(super) fn facts(b: Value) -> Branch {
    let text = |k: &str| s(&b, k).map(String::from);
    let flag = |k: &str| b.get(k) == Some(&Value::Bool(true));
    Branch {
        entry: b.get("entry").cloned(),
        entries: b.get("entries").and_then(Value::as_array).cloned(),
        pr_url: text("prUrl"),
        pr_merged: flag("prMerged"),
        verdict: text("verdict"),
        open_pr: flag("openPr"),
        gone: flag("gone"),
        pr_closed: flag("prClosed"),
        branch_state: text("branchState"),
        branch_ended: b.get("branchEnded").and_then(Value::as_i64),
        work_landed: flag("workLanded"),
    }
}

/// How a child ends (`end()`'s `how`).
#[derive(Default, Clone)]
pub(super) struct How {
    pub status: Option<&'static str>,
    pub branch: Option<&'static str>,
    pub result: Option<&'static str>,
}

impl Fx {
    /// `beforeEach`: fresh state with the coordinator `co1` going.
    pub fn new() -> Arc<Fx> {
        let fx = Arc::new(Fx {
            runs: Mutex::default(),
            said: Mutex::default(),
            started: Mutex::default(),
            full: Mutex::default(),
            refuse: Mutex::default(),
            busy: Mutex::default(),
            branches: Mutex::default(),
            sent: AtomicUsize::new(0),
            clock: Mutex::new(10_000.0),
            n: AtomicUsize::new(0),
            asked: Mutex::default(),
            flows: Mutex::default(),
        });
        fx.coordinator(json!({}));
        fx
    }

    /// `runs.get(id)`
    pub fn run(&self, id: &str) -> Option<Value> {
        lock(&self.runs).iter().find(|r| id_of(r) == id).cloned()
    }

    /// `runs.set(run.id, run)`
    pub fn set_run(&self, run: Value) {
        let mut runs = lock(&self.runs);
        match runs.iter_mut().find(|r| id_of(r) == id_of(&run)) {
            Some(slot) => *slot = run,
            None => runs.push(run),
        }
    }

    /// `runs.delete(id)`
    pub fn drop_run(&self, id: &str) {
        lock(&self.runs).retain(|r| id_of(r) != id);
    }

    /// a change to the live run `id`; the run as it then is
    pub fn edit_run(&self, id: &str, f: impl FnOnce(&mut Value)) -> Value {
        let mut runs = lock(&self.runs);
        let r = runs
            .iter_mut()
            .find(|r| id_of(r) == id)
            .unwrap_or_else(|| panic!("no {id}"));
        f(r);
        r.clone()
    }

    /// `flows.get(id)`
    pub fn flow(&self, id: &str) -> Option<Value> {
        lock(&self.flows).iter().find(|f| id_of(f) == id).cloned()
    }

    /// `flows.set(flow.id, flow)`
    pub fn set_flow(&self, flow: Value) {
        let mut flows = lock(&self.flows);
        match flows.iter_mut().find(|f| id_of(f) == id_of(&flow)) {
            Some(slot) => *slot = flow,
            None => flows.push(flow),
        }
    }

    pub fn clock(&self) -> f64 {
        *lock(&self.clock)
    }

    pub fn set_clock(&self, at: f64) {
        *lock(&self.clock) = at;
    }

    /// `++n`
    pub fn next_n(&self) -> usize {
        self.n.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn sent(&self) -> usize {
        self.sent.load(Ordering::SeqCst)
    }

    pub fn said(&self) -> Vec<Value> {
        lock(&self.said).clone()
    }

    pub fn started(&self) -> Vec<Value> {
        lock(&self.started).clone()
    }

    pub fn asked(&self) -> Vec<Value> {
        lock(&self.asked).clone()
    }

    /// `coordinator()`: a coordinate run, set among the runs.
    pub fn coordinator(&self, over: Value) -> Value {
        let mut r = json!({
            "id": "co1",
            "repoId": "web",
            "action": "coordinate",
            "verb": "coordinate",
            "progress": "coordinating",
            "expectsChange": false,
            "chat": true,
            "harness": "claude",
            "note": "",
            "status": "working",
            "startedAt": 1,
            "steps": [],
            "prompt": null,
        });
        merge(&mut r, &over);
        self.set_run(r.clone());
        r
    }

    /// `cards(id)`: a coordinator's cards.
    pub fn cards_of(&self, id: &str) -> Vec<Value> {
        self.run(id).map(|r| tasks_of(&r)).unwrap_or_default()
    }

    /// `cards()`: the cards of `co1`.
    pub fn cards(&self) -> Vec<Value> {
        self.cards_of("co1")
    }

    /// `card(taskId)`: a card of `co1`.
    pub fn card(&self, task_id: &str) -> Option<Value> {
        self.card_of(task_id, "co1")
    }

    /// `card(taskId, id)`
    pub fn card_of(&self, task_id: &str, id: &str) -> Option<Value> {
        self.cards_of(id).into_iter().find(|t| id_of(t) == task_id)
    }

    /// `child()`: a card's run.
    pub fn child(&self, task_id: &str) -> Value {
        self.card(task_id)
            .and_then(|c| s(&c, "run").map(String::from))
            .and_then(|r| self.run(&r))
            .unwrap_or_else(|| panic!("{task_id} has no child"))
    }

    /// `end()`: a child ends: done with its branch read as `how.branch`, or failed.
    pub fn end(&self, h: &CoordinatorHub, task_id: &str, how: How) -> Value {
        let id = id_of(&self.child(task_id)).to_string();
        let clock = self.clock();
        let r = self.edit_run(&id, |r| {
            let status = how.status.unwrap_or("done");
            r["status"] = json!(status);
            r["endedAt"] = json!(clock);
            if r.get("branch").is_some_and(|b| !b.is_null()) {
                let state =
                    how.branch
                        .unwrap_or(if status == "done" { "ready" } else { "nothing" });
                r["branch"]["state"] = json!(state);
            }
            if let Some(text) = how.result {
                r["result"] = json!({ "text": text, "durationMs": 1, "turns": 1 });
            }
            if status == "failed" {
                r["error"] = json!("it fell over");
            }
        });
        h.on_run(&r);
        r
    }

    /// `goIdle()`: the coordinator's turn ends.
    pub fn go_idle(&self, h: &CoordinatorHub, id: &str) {
        let co = self.edit_run(id, |r| r["status"] = json!("idle"));
        h.on_run(&co);
    }

    /// `entry()`: the landing queue's entry for a card's child.
    pub fn entry(&self, task_id: &str, state: &str) -> Value {
        let b = self
            .child(task_id)
            .get("branch")
            .cloned()
            .unwrap_or(Value::Null);
        json!({ "id": s(&b, "origin").unwrap_or(""), "repoId": "web", "repoPath": "/r/web", "branch": s(&b, "name").unwrap_or(""), "target": "main", "dir": s(&b, "dir").unwrap_or(""), "note": "n", "state": state, "tries": 0, "queuedAt": 1, "updatedAt": 1 })
    }

    /// `branches.set(id, facts)`
    pub fn set_branch(&self, id: &str, facts: Branch) {
        lock(&self.branches).insert(id.to_string(), facts);
    }

    /// `post()`: a route's answer to the page.
    pub async fn post(&self, h: &CoordinatorHub, act: &str, body: Value) -> (u16, Value) {
        self.post_as(h, act, body, Some(&page())).await
    }

    /// `post()` with the caller named, None for no caller.
    pub async fn post_as(
        &self,
        h: &CoordinatorHub,
        act: &str,
        body: Value,
        caller: Option<&Caller>,
    ) -> (u16, Value) {
        let bytes = body.to_string();
        h.answer(act, Some(bytes.as_bytes()), caller)
            .await
            .unwrap_or_else(|| panic!("no answer for {act}"))
    }

    /// `planFive()`
    pub async fn plan_five(&self, h: &CoordinatorHub) {
        let tasks = json!([
            task(json!({})),
            task(json!({ "repo": "api", "action": "ask" })),
            task(json!({ "title": "three" })),
            task(json!({ "title": "four", "repo": "api" })),
            task(json!({ "title": "five" })),
        ]);
        let got = self
            .post(h, "plan", json!({ "run": "co1", "tasks": tasks }))
            .await;
        assert_eq!(got.0, 200);
    }
}

/// `hub()`: a hub over the fakes, with `over` in their place.
pub(super) fn hub(fx: &Arc<Fx>, over: Over) -> Arc<CoordinatorHub> {
    let fake = Arc::new(Fake {
        fx: fx.clone(),
        over,
        hub: OnceLock::new(),
    });
    let h = CoordinatorHub::new(fake.clone());
    let _ = fake.hub.set(Arc::downgrade(&h));
    h
}

impl Ctx {
    /// the fake's own `startChild`
    pub async fn start_child(&self, coord_id: &str, task: &Value) -> Result<ChildStart, String> {
        let fx = &self.fx;
        let repo = s(task, "repo").unwrap_or("").to_string();
        if let Some(why) = lock(&fx.refuse).get(&repo).cloned() {
            return Err(why);
        }
        if lock(&fx.busy).contains(&repo) {
            return Ok(ChildStart::Busy(format!("{repo} has 3 branch runs going")));
        }
        lock(&fx.started).push(json!({ "coord": coord_id, "task": id_of(task) }));
        if let Some(workflow) = word(task, "workflow") {
            // a card that names a workflow starts one flow on a branch of its own
            let id = format!("fl{}", fx.next_n());
            let flow = json!({ "id": id, "repoId": repo, "workflow": workflow, "verb": workflow, "note": task.get("note"), "status": "working", "steps": [{ "name": "Build", "status": "running" }], "current": 0, "startedAt": fx.clock(), "branch": branch(&id, "working") });
            fx.set_flow(flow.clone());
            self.hub.on_flow(&flow);
            return Ok(ChildStart::Flow(flow));
        }
        let n = fx.next_n();
        let child = json!({ "id": format!("c{n}"), "repoId": repo, "action": task.get("action"), "status": "working", "startedAt": fx.clock(), "steps": [], "note": task.get("note"), "by": "coordinator", "parent": coord_id, "branch": branch(&format!("c{n}"), "working") });
        fx.set_run(child.clone());
        // the runner tells everyone about a run before its start returns
        self.hub.on_run(&child);
        Ok(ChildStart::Run(child))
    }

    /// the fake's own `say`
    pub fn say(&self, id: &str, text: &str) -> Result<(), String> {
        let fx = &self.fx;
        if fx.run(id).as_ref().and_then(|c| s(c, "status")) != Some("idle") {
            return Err("still replying".into());
        }
        // each note ends with every card's state; the tests read the two apart
        let said = match text.rfind(&format!("\n{CARDS_NOW}")) {
            Some(at) => json!({ "id": id, "text": &text[..at], "cards": &text[at + 1..] }),
            None => json!({ "id": id, "text": text }),
        };
        lock(&fx.said).push(said);
        let co = fx.edit_run(id, |r| r["status"] = json!("working"));
        self.hub.on_run(&co);
        Ok(())
    }
}

impl Fake {
    fn ctx(&self) -> Ctx {
        Ctx {
            fx: self.fx.clone(),
            hub: self
                .hub
                .get()
                .and_then(Weak::upgrade)
                .expect("the hub is made"),
        }
    }

    fn told(&self, coord_id: &str) {
        self.fx.sent.fetch_add(1, Ordering::SeqCst);
        if let (Some(f), Some(run)) = (&self.over.broadcast, self.fx.run(coord_id)) {
            f(&self.ctx(), &run);
        }
    }
}

impl CoordDeps for Fake {
    /// Bun pins a test's dates to UTC
    fn zone(&self) -> jiff::tz::TimeZone {
        jiff::tz::TimeZone::UTC
    }
    fn run(&self, id: &str) -> Option<Value> {
        self.fx.run(id)
    }
    fn runs(&self) -> Vec<Value> {
        lock(&self.fx.runs).clone()
    }
    fn start_child<'a>(
        &'a self,
        coord_id: &'a str,
        task: &'a Value,
        priority: &'a str,
    ) -> Fut<'a, Result<ChildStart, String>> {
        let ctx = self.ctx();
        match &self.over.start_child {
            Some(f) => f(
                ctx,
                coord_id.to_string(),
                task.clone(),
                priority.to_string(),
            ),
            None => Box::pin(async move { ctx.start_child(coord_id, task).await }),
        }
    }
    fn resume_child<'a>(
        &'a self,
        coord_id: &'a str,
        task: &'a Value,
        child: &'a Value,
        priority: &'a str,
    ) -> Option<Fut<'a, Result<ChildResume, String>>> {
        let f = self.over.resume_child.as_ref()?;
        Some(f(
            self.ctx(),
            coord_id.to_string(),
            task.clone(),
            child.clone(),
            priority.to_string(),
        ))
    }
    fn follows_trees(&self) -> bool {
        self.over.follow_tree.is_some()
    }
    fn follow_tree<'a>(
        &'a self,
        coord_id: &'a str,
        task: &'a Value,
        note: Option<&'a str>,
        priority: &'a str,
    ) -> Option<Fut<'a, Result<ChildResume, String>>> {
        let f = self.over.follow_tree.as_ref()?;
        Some(f(
            self.ctx(),
            coord_id.to_string(),
            task.clone(),
            note.map(String::from),
            priority.to_string(),
        ))
    }
    fn start_project<'a>(
        &'a self,
        coord_id: &'a str,
        task: &'a Value,
    ) -> Option<Fut<'a, Result<Value, String>>> {
        let f = self.over.start_project.as_ref()?;
        Some(f(self.ctx(), coord_id.to_string(), task.clone()))
    }
    fn reads_sprouts(&self) -> bool {
        self.over.sprout.is_some()
    }
    fn sprout(&self, id: &str) -> Option<Value> {
        self.over.sprout.as_ref().and_then(|f| f(&self.ctx(), id))
    }
    fn projects(&self) -> Option<String> {
        self.over.projects.as_ref().and_then(|f| f(&self.ctx()))
    }
    fn say(&self, run_id: &str, text: &str) -> Result<(), String> {
        match &self.over.say {
            Some(f) => f(&self.ctx(), run_id, text),
            None => self.ctx().say(run_id, text),
        }
    }
    fn repo_full(&self, repo: &str, need: usize) -> bool {
        match &self.over.repo_full {
            Some(f) => f(&self.ctx(), repo, need),
            None => lock(&self.fx.full).contains(repo),
        }
    }
    fn group(&self, id: &str) -> Option<Value> {
        self.over.group.as_ref().and_then(|f| f(&self.ctx(), id))
    }
    fn known(&self, repo: &str) -> Option<RepoLocation> {
        match &self.over.known {
            Some(f) => f(&self.ctx(), repo),
            None => match repo {
                "web" | "api" => Some(RepoLocation::Local),
                "mini:box" => Some(RepoLocation::Remote),
                _ => None,
            },
        }
    }
    fn landing(&self, run: &Value) -> Branch {
        match &self.over.landing {
            Some(f) => f(&self.ctx(), run),
            None => lock(&self.fx.branches)
                .get(id_of(run))
                .cloned()
                .unwrap_or_default(),
        }
    }
    fn branch(&self, origin: &str) -> Option<Branch> {
        match &self.over.branch {
            Some(f) => f(&self.ctx(), origin),
            // a child's branch is br-<child id>, so the branch's facts are its child's
            None => Some(
                lock(&self.fx.branches)
                    .get(origin.strip_prefix("br-").unwrap_or(origin))
                    .cloned()
                    .unwrap_or_default(),
            ),
        }
    }
    fn flow(&self, id: &str) -> Option<Value> {
        match &self.over.flow {
            Some(f) => f(&self.ctx(), id),
            None => self.fx.flow(id),
        }
    }
    fn loadouts(&self) -> LoadoutsInfo {
        match &self.over.loadouts {
            Some(f) => f(&self.ctx()),
            None => kit(),
        }
    }
    fn workflows<'a>(&'a self, repo: &'a str, with_repo: bool) -> Fut<'a, Vec<PlanWorkflow>> {
        if let Some(f) = &self.over.workflows {
            return f(self.ctx(), repo.to_string(), with_repo);
        }
        Box::pin(async move {
            lock(&self.fx.asked).push(json!({ "repo": repo, "withRepo": with_repo }));
            let mut out = vec![PlanWorkflow {
                name: "review".into(),
                from_repo: false,
            }];
            if with_repo && repo == "web" {
                out.push(PlanWorkflow {
                    name: "local".into(),
                    from_repo: true,
                });
            }
            out
        })
    }
    fn goal_files<'a>(&'a self, coord_id: &'a str) -> Fut<'a, Vec<String>> {
        match &self.over.goal_files {
            Some(f) => f(self.ctx(), coord_id.to_string()),
            None => Box::pin(async { Vec::new() }),
        }
    }
    fn tree_card(&self, repo: &str) -> bool {
        self.over
            .tree_card
            .as_ref()
            .is_some_and(|f| f(&self.ctx(), repo))
    }
    fn set_cards(&self, coord_id: &str, tasks: Vec<Value>, next_card: Option<i64>) {
        self.fx.edit_run(coord_id, |r| {
            r["tasks"] = Value::Array(tasks);
            if let Some(n) = next_card {
                r["nextCard"] = json!(n);
            }
        });
        self.told(coord_id);
    }
    fn set_held(&self, coord_id: &str, held: bool) {
        self.fx.edit_run(coord_id, |r| {
            if let Some(m) = r.as_object_mut() {
                if held {
                    m.insert("held".into(), json!(true));
                } else {
                    m.shift_remove("held");
                }
            }
        });
        self.told(coord_id);
    }
    fn work_note(&self, id: &str, text: &str) {
        if let Some(f) = &self.over.work_note {
            f(&self.ctx(), id, text);
        }
    }
    fn work_state(&self, id: &str) -> Option<String> {
        self.over
            .work_state
            .as_ref()
            .and_then(|f| f(&self.ctx(), id))
    }
    fn now(&self) -> f64 {
        self.fx.clock()
    }
    fn ready_wait(&self) -> f64 {
        self.over.ready_wait.unwrap_or(1000.0)
    }
}

/// Not in coordinator.test.ts: `recheck_now`, which the landing queue's, the
/// PR watch's and the groups' broadcast call where index.ts calls
/// `recheck()`.
#[tokio::test]
async fn recheck_now_runs_in_place_and_stands_back_while_another_thread_is_in_a_turn() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    assert!(h.recheck_now());
    {
        // inside a turn of this thread's own
        let _t = h.turn();
        assert!(h.recheck_now());
    }
    let (held_tx, held_rx) = std::sync::mpsc::channel::<()>();
    let (free_tx, free_rx) = std::sync::mpsc::channel::<()>();
    let other = h.clone();
    let t = std::thread::spawn(move || {
        let _t = other.turn();
        held_tx.send(()).unwrap();
        free_rx.recv().unwrap();
    });
    held_rx.recv().unwrap();
    // no wait for the other thread's turn: the caller's ordered task has it
    assert!(!h.recheck_now());
    free_tx.send(()).unwrap();
    t.join().unwrap();
    assert!(h.recheck_now());
}
