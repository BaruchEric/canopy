//! `src/server/landing.test.ts`, case by case, against real repos in a temp
//! folder, with deps that record what the hub asked of them as the
//! TypeScript's `world()` does. A case that leans on a module this port
//! lacks (the live collisions, best-of-N's `pickWinner`) keeps the hub's
//! half of it.

use super::*;
use crate::scenarios::JudgeError;
use canopy_core::exec::{ExecOptions, exec};
use canopy_core::pathx::dirname;
use canopy_core::touch::touched_of;
use canopy_core::worktree::{add_run_tree, run_tree_dir};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// whether bulk landing may take a grouped record, as a test decides it
type Eligible = Box<dyn Fn(&Value) -> bool + Send + Sync>;

type Answer = Arc<dyn Fn(String) -> Fut<'static, Result<CheckOutcome, String>> + Send + Sync>;

fn ok(output: &str) -> CheckOutcome {
    CheckOutcome {
        exit: Some(0),
        output: output.into(),
    }
}

fn exit(code: i32, output: &str) -> CheckOutcome {
    CheckOutcome {
        exit: Some(code),
        output: output.into(),
    }
}

fn fixed(o: CheckOutcome) -> Answer {
    Arc::new(move |_| {
        let o = o.clone();
        Box::pin(async move { Ok(o) })
    })
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// What the hub asked of its deps, as the TypeScript's `World` keeps it.
#[derive(Default)]
struct TestDeps {
    repo: OnceLock<Repo>,
    hub: OnceLock<Weak<LandingHub>>,
    events: Mutex<Vec<Value>>,
    checks: Mutex<Vec<(String, String)>>,
    fixes: Mutex<Vec<(Value, Value)>>,
    priorities: Mutex<Vec<String>>,
    hold: Mutex<Option<String>>,
    answers: Mutex<HashMap<String, Answer>>,
    active: Mutex<HashSet<String>>,
    opened: Mutex<Vec<String>>,
    open_fails: Mutex<Option<String>>,
    dropped: Mutex<Vec<String>>,
    tree_removed: Mutex<Vec<String>>,
    stopped: Mutex<Vec<(String, bool)>>,
    stop_lines: Mutex<Vec<String>>,
    stop_fails: AtomicBool,
    busy: Mutex<HashSet<String>>,
    sides: Mutex<HashMap<String, usize>>,
    held: Mutex<HashSet<String>>,
    scenarios: Mutex<Vec<(String, String, String, u64)>>,
    order: Mutex<Vec<String>>,
    with_evidence: bool,
    evidence: Mutex<Vec<(String, Vec<String>)>>,
    working: Mutex<Vec<Touched>>,
    scen_answers: Mutex<HashMap<String, Answer>>,
    judge_on: bool,
    judged: Mutex<Vec<String>>,
    judge_answer: Mutex<Value>,
    notes: Arc<Mutex<Vec<String>>>,
    closes: Arc<Mutex<Vec<String>>>,
    group_bulk: Option<Eligible>,
    fix_n: AtomicUsize,
    /// a sort of the test's own, counted
    sort_with: Option<Value>,
    sorts: AtomicUsize,
}

impl TestDeps {
    fn hub(&self) -> Arc<LandingHub> {
        self.hub
            .get()
            .and_then(Weak::upgrade)
            .expect("the hub is set")
    }
}

impl LandingDeps for TestDeps {
    fn broadcast(&self, info: Value) {
        lock(&self.events).push(info);
    }
    fn tree_removed(&self, repo_path: &str) {
        lock(&self.tree_removed).push(repo_path.into());
    }
    fn stop_tree<'a>(&'a self, dir: &'a str) -> Fut<'a, Result<Vec<String>, String>> {
        Box::pin(async move {
            lock(&self.stopped).push((dir.into(), Path::new(dir).exists()));
            if self.stop_fails.load(Ordering::SeqCst) {
                return Err("tmux said no".into());
            }
            Ok(lock(&self.stop_lines).clone())
        })
    }
    fn tree_busy<'a>(&'a self, dir: &'a str) -> Fut<'a, bool> {
        Box::pin(async move { lock(&self.busy).contains(dir) })
    }
    fn sides_in(&self, dir: &str) -> usize {
        lock(&self.sides).get(dir).copied().unwrap_or(0)
    }
    fn repo<'a>(&'a self, id: &'a str) -> Fut<'a, Option<Repo>> {
        Box::pin(async move { self.repo.get().filter(|r| r.id == id).cloned() })
    }
    fn repo_by_path<'a>(&'a self, path: &'a str) -> Fut<'a, Option<Repo>> {
        Box::pin(async move {
            let repos: Vec<Repo> = self.repo.get().cloned().into_iter().collect();
            canopy_core::worktree::repo_at_path(&repos, path).cloned()
        })
    }
    fn check<'a>(&'a self, cwd: &'a str, line: &'a str) -> Fut<'a, CheckOutcome> {
        Box::pin(async move {
            lock(&self.checks).push((cwd.into(), line.into()));
            lock(&self.order).push(format!("check:{line}"));
            let a = lock(&self.answers).get(line).cloned();
            match a {
                Some(f) => f(cwd.into()).await.unwrap_or_else(|e| exit(1, &e)),
                None => ok(""),
            }
        })
    }
    fn start_fix<'a>(
        &'a self,
        rec: &'a Value,
        entry: &'a Value,
        how: FixHow,
    ) -> Fut<'a, Result<Value, LandError>> {
        Box::pin(async move {
            // a real start awaits the runner, so a second "fix it" can come
            // while the first starts
            tokio::task::yield_now().await;
            let priority = how.priority.unwrap_or_else(|| "interactive".into());
            if let Some(h) = lock(&self.hold).clone()
                && priority != "interactive"
            {
                return Err(LandError::new(format!("waiting for capacity: {h}")));
            }
            lock(&self.fixes).push((rec.clone(), entry.clone()));
            lock(&self.priorities).push(priority);
            let n = self.fix_n.fetch_add(1, Ordering::SeqCst) + 1;
            let b = Branch {
                name: field(rec, "branch"),
                target: field(rec, "target"),
                base: field(rec, "base"),
                dir: field(rec, "dir"),
                origin: id_of(rec),
                ..Branch::default()
            };
            let mut run = fake_run(&field(rec, "repoId"), &b, "working");
            run["id"] = json!(format!("fix{n}"));
            // the runner reports a run the moment it starts
            self.hub().on_run(&run).await;
            Ok(run)
        })
    }
    fn run_active(&self, id: &str) -> bool {
        lock(&self.active).contains(id)
    }
    fn sort<'a>(&'a self, _rec: &'a Value, _now: f64) -> Option<Fut<'a, Result<Value, String>>> {
        let v = self.sort_with.clone()?;
        self.sorts.fetch_add(1, Ordering::SeqCst);
        Some(Box::pin(async move { Ok(v) }))
    }
    fn open_pr<'a>(&'a self, id: &'a str) -> Fut<'a, Result<(), String>> {
        Box::pin(async move {
            if let Some(e) = lock(&self.open_fails).clone() {
                return Err(e);
            }
            lock(&self.opened).push(id.into());
            Ok(())
        })
    }
    fn dropped(&self, id: &str) {
        lock(&self.dropped).push(id.into());
    }
    fn pr_held(&self, id: &str) -> bool {
        lock(&self.held).contains(id)
    }
    fn work_note(&self, id: &str, text: &str) {
        lock(&self.notes).push(format!("{id} {text}"));
    }
    fn work_close(&self, id: &str, state: &str, text: &str) {
        lock(&self.closes).push(format!("{id} {state} {text}"));
    }
    fn group_bulk_eligible(&self, rec: &Value) -> bool {
        self.group_bulk.as_ref().is_some_and(|f| f(rec))
    }
    fn working(&self, _repo_id: &str) -> Vec<Touched> {
        lock(&self.working).clone()
    }
    fn scenario(&self) -> &dyn ScenarioRunner {
        self
    }
    fn judge(&self) -> Option<&dyn ScenarioJudge> {
        self.judge_on.then_some(self as &dyn ScenarioJudge)
    }
    fn evidence(&self) -> Option<&dyn EvidenceReader> {
        self.with_evidence.then_some(self as &dyn EvidenceReader)
    }
}

impl ScenarioRunner for TestDeps {
    fn run<'a>(
        &'a self,
        cwd: &'a str,
        line: &'a str,
        set_dir: &'a str,
        timeout_ms: u64,
    ) -> Fut<'a, Result<CheckOutcome, String>> {
        Box::pin(async move {
            lock(&self.scenarios).push((cwd.into(), line.into(), set_dir.into(), timeout_ms));
            lock(&self.order).push(format!("scenario:{line}"));
            let a = lock(&self.scen_answers).get(line).cloned();
            match a {
                Some(f) => f(cwd.into()).await,
                None => Ok(ok("")),
            }
        })
    }
}

impl ScenarioJudge for TestDeps {
    fn judge<'a>(&'a self, state: &'a str) -> Fut<'a, Result<Value, JudgeError>> {
        Box::pin(async move {
            lock(&self.judged).push(state.into());
            Ok(lock(&self.judge_answer).clone())
        })
    }
}

impl EvidenceReader for TestDeps {
    fn read<'a>(
        &'a self,
        dir: &'a str,
        paths: &'a [String],
    ) -> Fut<'a, Result<Vec<canopy_core::verdict::EvidenceFile>, String>> {
        Box::pin(async move {
            lock(&self.evidence).push((dir.into(), paths.to_vec()));
            Ok(paths
                .iter()
                .map(|p| canopy_core::verdict::EvidenceFile {
                    path: p.clone(),
                    text: Some(format!("observed {p}")),
                })
                .collect())
        })
    }
}

/// A second hub's deps on the same records, as after a restart (`rehub`).
struct RehubDeps {
    repo: Repo,
    notes: Arc<Mutex<Vec<String>>>,
    closes: Arc<Mutex<Vec<String>>>,
}

impl LandingDeps for RehubDeps {
    fn broadcast(&self, _info: Value) {}
    fn repo<'a>(&'a self, id: &'a str) -> Fut<'a, Option<Repo>> {
        Box::pin(async move { (self.repo.id == id).then(|| self.repo.clone()) })
    }
    fn repo_by_path<'a>(&'a self, path: &'a str) -> Fut<'a, Option<Repo>> {
        Box::pin(async move {
            canopy_core::worktree::repo_at_path(std::slice::from_ref(&self.repo), path).cloned()
        })
    }
    fn check<'a>(&'a self, _cwd: &'a str, _line: &'a str) -> Fut<'a, CheckOutcome> {
        Box::pin(async { ok("") })
    }
    fn start_fix<'a>(
        &'a self,
        _rec: &'a Value,
        _entry: &'a Value,
        _how: FixHow,
    ) -> Fut<'a, Result<Value, LandError>> {
        Box::pin(async { Err(LandError::with("no fix here", 500)) })
    }
    fn work_note(&self, id: &str, text: &str) {
        lock(&self.notes).push(format!("{id} {text}"));
    }
    fn work_close(&self, id: &str, state: &str, text: &str) {
        lock(&self.closes).push(format!("{id} {state} {text}"));
    }
    fn scenario(&self) -> &dyn ScenarioRunner {
        &RunAllOk
    }
}

struct RunAllOk;

impl ScenarioRunner for RunAllOk {
    fn run<'a>(
        &'a self,
        _c: &'a str,
        _l: &'a str,
        _s: &'a str,
        _t: u64,
    ) -> Fut<'a, Result<CheckOutcome, String>> {
        Box::pin(async { Ok(ok("")) })
    }
}

/* ---------- the world ---------- */

static N: AtomicUsize = AtomicUsize::new(0);

async fn sh(cwd: &str, args: &[&str]) -> String {
    let mut argv = vec![
        "git",
        "-C",
        cwd,
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
    ];
    argv.extend_from_slice(args);
    let r = exec(&argv, &ExecOptions::default()).await;
    assert_eq!(r.code, 0, "git {args:?}: {}", r.stderr);
    r.stdout.trim().to_string()
}

async fn commit(cwd: &str, name: &str, body: &str) -> String {
    let path = join(cwd, name);
    std::fs::create_dir_all(dirname(&path)).unwrap();
    std::fs::write(&path, body).unwrap();
    sh(cwd, &["add", "-A"]).await;
    sh(cwd, &["commit", "-q", "-m", &format!("c {name}")]).await;
    sh(cwd, &["rev-parse", "HEAD"]).await
}

struct World {
    _root: tempfile::TempDir,
    repo: Repo,
    hub: Arc<LandingHub>,
    d: Arc<TestDeps>,
    wts: String,
    dir: String,
    scen_root: String,
}

#[derive(Default)]
struct Opts {
    gates: Option<Vec<&'static str>>,
    no_package: bool,
    no_judge: bool,
    evidence: bool,
    group_bulk: Option<Eligible>,
    sort_with: Option<Value>,
}

/// A repo with one commit on main, gates from package.json, and a hub.
async fn world_with(opts: Opts) -> World {
    let t = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(t.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let n = N.fetch_add(1, Ordering::SeqCst);
    let path = join(&root, &format!("repo{n}"));
    let r = exec(
        &["git", "init", "-q", "-b", "main", &path],
        &ExecOptions::default(),
    )
    .await;
    assert_eq!(r.code, 0);
    sh(&path, &["config", "user.email", "t@t"]).await;
    sh(&path, &["config", "user.name", "t"]).await;
    commit(&path, "a.txt", "one\ntwo\nthree\n").await;
    if !opts.no_package {
        let mut scripts = Map::new();
        for g in opts.gates.clone().unwrap_or(vec!["lint", "test"]) {
            scripts.insert(g.into(), json!(format!("echo {g}")));
        }
        commit(
            &path,
            "package.json",
            &json!({ "scripts": scripts }).to_string(),
        )
        .await;
    }
    let repo: Repo = serde_json::from_value(json!({ "id": format!("repo{n}"), "name": format!("repo{n}"), "path": path, "group": "", "source": "root", "status": null })).unwrap();
    let d = Arc::new(TestDeps {
        with_evidence: opts.evidence,
        judge_on: !opts.no_judge,
        judge_answer: Mutex::new(
            json!({ "satisfied": { "choice": "yes", "probabilities": { "yes": 1 } }, "evidence": { "probability": 0.8 } }),
        ),
        group_bulk: opts.group_bulk,
        sort_with: opts.sort_with,
        ..TestDeps::default()
    });
    let _ = d.repo.set(repo.clone());
    let wts = join(&root, &format!("wts{n}"));
    let dir = join(&root, &format!("landing{n}"));
    let scen_root = join(&root, &format!("scen{n}"));
    let hub = LandingHub::new(
        d.clone(),
        HubPlaces {
            dir: dir.clone(),
            scenarios_root: scen_root.clone(),
            worktrees: wts.clone(),
        },
    );
    let _ = d.hub.set(Arc::downgrade(&hub));
    World {
        _root: t,
        repo,
        hub,
        d,
        wts,
        dir,
        scen_root,
    }
}

async fn world() -> World {
    world_with(Opts::default()).await
}

#[derive(Default, Clone)]
struct Branch {
    name: String,
    target: String,
    base: String,
    dir: String,
    origin: String,
    work: Option<String>,
    group: Option<String>,
    open_pr: bool,
}

/// `fakeRun()`: a run as the runner reports it, its branch in `state`.
fn fake_run(repo_id: &str, b: &Branch, state: &str) -> Value {
    let mut branch = Map::new();
    branch.insert("name".into(), json!(b.name));
    branch.insert("target".into(), json!(b.target));
    branch.insert("base".into(), json!(b.base));
    branch.insert("dir".into(), json!(b.dir));
    branch.insert("origin".into(), json!(b.origin));
    if let Some(w) = &b.work {
        branch.insert("work".into(), json!(w));
    }
    if let Some(g) = &b.group {
        branch.insert("group".into(), json!(g));
    }
    if b.open_pr {
        branch.insert("openPr".into(), json!(true));
    }
    branch.insert("state".into(), json!(state));
    let working = state == "working";
    let mut m = Map::new();
    m.insert("id".into(), json!(b.origin));
    m.insert("repoId".into(), json!(repo_id));
    m.insert("action".into(), json!("propose"));
    m.insert("verb".into(), json!("Plan, then build"));
    m.insert("progress".into(), json!("building"));
    m.insert("expectsChange".into(), json!(true));
    m.insert("chat".into(), json!(false));
    m.insert("harness".into(), json!("claude"));
    m.insert("session".into(), json!(format!("sess-{}", b.origin)));
    m.insert("note".into(), json!(format!("work {}", b.origin)));
    m.insert(
        "status".into(),
        json!(if working { "working" } else { "done" }),
    );
    m.insert("startedAt".into(), json!(1));
    if !working {
        m.insert("endedAt".into(), json!(2));
    }
    m.insert("steps".into(), json!([]));
    m.insert("prompt".into(), Value::Null);
    m.insert("branch".into(), Value::Object(branch));
    Value::Object(m)
}

/// `readyRun()`: a finished branch run whose worktree holds one commit.
async fn ready_run_with(
    w: &World,
    id: &str,
    file: &str,
    body: &str,
    work: Option<&str>,
    group: Option<&str>,
) -> Value {
    let dir = run_tree_dir(&w.repo.path, id, &w.wts);
    let base = rev_of(&w.repo.path, "main").await.unwrap();
    let name = format!("run/x-{id}");
    add_run_tree(&w.repo.path, &dir, &name, &base)
        .await
        .unwrap();
    commit(&dir, file, body).await;
    let b = Branch {
        name,
        target: "main".into(),
        base,
        dir,
        origin: id.into(),
        work: work.map(str::to_string),
        group: group.map(str::to_string),
        ..Branch::default()
    };
    let run = fake_run(&w.repo.id, &b, "ready");
    w.hub.on_run(&run).await;
    run
}

async fn ready_run(w: &World, id: &str, file: &str, body: &str) -> Value {
    ready_run_with(w, id, file, body, None, None).await
}

fn entry_of(w: &World, id: &str) -> Option<Value> {
    w.hub.info()["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| id_of(e) == id)
        .cloned()
}

fn rec_of(w: &World, id: &str) -> Option<Value> {
    w.hub.info()["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| id_of(e) == id)
        .cloned()
}

fn st(v: &Option<Value>) -> String {
    v.as_ref().map(|e| field(e, "state")).unwrap_or_default()
}

fn rehub(w: &World) -> Arc<LandingHub> {
    LandingHub::new(
        Arc::new(RehubDeps {
            repo: w.repo.clone(),
            notes: w.d.notes.clone(),
            closes: w.d.closes.clone(),
        }),
        HubPlaces {
            dir: w.dir.clone(),
            scenarios_root: w.scen_root.clone(),
            worktrees: w.wts.clone(),
        },
    )
}

/// A scenario file in the world's set.
fn add_scenario(w: &World, name: &str, run: Option<&str>, text: Option<&str>) {
    let dir = set_dir_of(&w.scen_root, &w.repo.path);
    std::fs::create_dir_all(&dir).unwrap();
    let body = text.map(str::to_string).unwrap_or_else(|| {
        format!(
            "---\nname: {name}\nkind: command\n{}---\n",
            run.map(|r| format!("run: {r}\n")).unwrap_or_default()
        )
    });
    std::fs::write(join(&dir, &format!("{name}.md")), body).unwrap();
}

/// `.canopy/review.json` committed on main.
async fn rules_on(w: &World, rules: Value) {
    commit(&w.repo.path, ".canopy/review.json", &rules.to_string()).await;
}

fn rules() -> Value {
    json!({ "autoLand": ["docs", "comments", "format"], "approve": ["secret/**"] })
}

fn checks(w: &World) -> Vec<String> {
    lock(&w.d.checks).iter().map(|c| c.1.clone()).collect()
}

fn notes(w: &World) -> Vec<String> {
    lock(&w.d.notes).clone()
}

fn notices(w: &World) -> Vec<Value> {
    w.hub.info()["notices"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

async fn land(w: &World, id: &str) -> Result<Value, LandError> {
    w.hub.land(id, None, false).await
}

async fn reply(hub: &LandingHub, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
    let (p, q) = path.split_once('?').unwrap_or((path, ""));
    let bytes = body.map(|b| b.to_string()).unwrap_or_default();
    match handle(hub, &method, p, q, bytes.as_bytes()).await {
        Reply::Json(s, v) | Reply::BunJson(s, v) => (s, v),
    }
}

/* ---------- landing ---------- */

#[tokio::test]
async fn an_entry_joining_the_queue_is_marked_when_a_working_runs_set_holds_its_files() {
    let w = world().await;
    ready_run(&w, "ov1", "b.txt", "b\n").await;
    *lock(&w.d.working) = vec![touched_of(
        &json!({ "id": "k", "verb": "Ask", "steps": [{ "id": "1", "at": 1, "kind": "tool", "tool": { "name": "Write", "title": "", "status": "ok", "paths": ["b.txt"] } }] }),
        None,
    )];
    land(&w, "ov1").await.unwrap();
    assert_eq!(
        entry_of(&w, "ov1").unwrap()["overlap"],
        json!({ "with": "Ask run k", "paths": ["b.txt"] })
    );
    assert_eq!(w.hub.info()["collisions"], json!([]));
    w.hub.idle().await;
}

#[tokio::test]
async fn a_ready_run_lands_gates_in_its_worktree_in_order_main_fast_forwards_branch_and_worktree_go()
 {
    let w = world().await;
    let run = ready_run(&w, "aa11", "b.txt", "b\n").await;
    let dir = field(&run["branch"], "dir");
    let tip = rev_of(&dir, "HEAD").await;
    land(&w, "aa11").await.unwrap();
    w.hub.idle().await;
    let e = entry_of(&w, "aa11").unwrap();
    assert_eq!(field(&e, "state"), "landed");
    assert_eq!(str_at(&e, "head").map(str::to_string), tip);
    assert_eq!(rev_of(&w.repo.path, "HEAD").await, tip);
    assert_eq!(
        lock(&w.d.checks).clone(),
        vec![
            (dir.clone(), "bun run lint".to_string()),
            (dir.clone(), "bun run test".to_string())
        ]
    );
    assert!(!Path::new(&dir).exists());
    assert_eq!(rev_of(&w.repo.path, "run/x-aa11").await, None);
    assert_eq!(w.hub.info()["runs"], json!([]));
    // the events carried each state on the way
    let mut states: Vec<String> = vec![];
    for ev in lock(&w.d.events).iter() {
        for x in ev["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|x| id_of(x) == "aa11")
        {
            let s = format!(
                "{}{}",
                field(x, "state"),
                str_at(x, "gate")
                    .map(|g| format!(":{g}"))
                    .unwrap_or_default()
            );
            if !states.contains(&s) {
                states.push(s);
            }
        }
    }
    assert_eq!(
        states,
        [
            "queued",
            "rebasing",
            "gate:lint",
            "gate:test",
            "landing",
            "landed"
        ]
    );
}

#[tokio::test]
async fn a_flows_held_steps_keep_the_record_but_sort_nothing_until_the_flow_hands_the_branch_over()
{
    let w = world().await;
    let dir = run_tree_dir(&w.repo.path, "fl11", &w.wts);
    let base = rev_of(&w.repo.path, "main").await.unwrap();
    add_run_tree(&w.repo.path, &dir, "run/x-fl11", &base)
        .await
        .unwrap();
    commit(&dir, "b.txt", "b\n").await;
    let b = Branch {
        name: "run/x-fl11".into(),
        target: "main".into(),
        base,
        dir,
        origin: "fl11".into(),
        open_pr: true,
        ..Branch::default()
    };
    let step = fake_run(&w.repo.id, &b, "ready");
    let mut held = step.clone();
    held["branch"]["held"] = json!(true);
    w.hub.on_run(&held).await;
    w.hub.idle().await;
    let rec = rec_of(&w, "fl11").unwrap();
    assert_eq!(
        (field(&rec, "state"), rec["openPr"].clone()),
        ("ready".into(), json!(true))
    );
    assert!(lock(&w.d.opened).is_empty());
    w.hub.hand_over(&held).await;
    w.hub.idle().await;
    assert!(lock(&w.d.opened).is_empty());
    w.hub.hand_over(&step).await;
    w.hub.idle().await;
    assert_eq!(lock(&w.d.opened).clone(), ["fl11"]);
}

#[tokio::test]
async fn only_a_ready_run_lands_and_not_while_it_runs() {
    let w = world().await;
    let run = ready_run(&w, "bb22", "b.txt", "b\n").await;
    let mut unc = run.clone();
    unc["branch"]["state"] = json!("uncommitted");
    w.hub.on_run(&unc).await;
    assert!(
        land(&w, "bb22")
            .await
            .unwrap_err()
            .message
            .contains("only a ready run lands")
    );
    w.hub.on_run(&run).await;
    lock(&w.d.active).insert(id_of(&run));
    assert!(
        land(&w, "bb22")
            .await
            .unwrap_err()
            .message
            .contains("still going")
    );
    assert!(
        land(&w, "nope")
            .await
            .unwrap_err()
            .message
            .contains("no branch run")
    );
    w.hub.idle().await;
}

#[tokio::test]
async fn two_runs_on_the_same_line_the_first_lands_the_second_comes_back_with_the_file() {
    let w = world().await;
    ready_run(&w, "cc01", "a.txt", "one\nTWO first\nthree\n").await;
    ready_run(&w, "cc02", "a.txt", "one\nTWO second\nthree\n").await;
    land(&w, "cc01").await.unwrap();
    land(&w, "cc02").await.unwrap();
    w.hub.idle().await;
    assert_eq!(st(&entry_of(&w, "cc01")), "landed");
    let back = entry_of(&w, "cc02").unwrap();
    assert_eq!(
        (field(&back, "state"), back["files"].clone()),
        ("conflict".into(), json!(["a.txt"]))
    );
    assert_eq!(field(&back, "reason"), "conflicts with main in a.txt");
    // nothing of the second reached main, and its worktree stays for the fix
    assert_eq!(
        sh(&w.repo.path, &["show", "HEAD:a.txt"]).await,
        "one\nTWO first\nthree"
    );
    assert!(Path::new(&run_tree_dir(&w.repo.path, "cc02", &w.wts)).exists());
}

#[tokio::test]
async fn live_branch_overlap_survives_the_first_landing_and_names_it_in_the_later_conflict_fix() {
    // The collision hub is not ported: it calls `remember_overlap` as the
    // TypeScript's does when two live runs edit the same file.
    let w = world().await;
    w.hub.adopt().await;
    ready_run(&w, "hist-c", "notes.md", "from C\n").await;
    ready_run(&w, "hist-d", "notes.md", "from D\n").await;
    w.hub.idle().await;
    let paths = vec!["notes.md".to_string()];
    assert!(w.hub.remember_overlap("hist-c", "run/x-hist-d", &paths));
    assert!(w.hub.remember_overlap("hist-d", "run/x-hist-c", &paths));
    w.hub.flushed().await;
    assert_eq!(
        w.hub.record("hist-c").unwrap()["overlap"],
        json!({ "with": "run/x-hist-d", "paths": ["notes.md"] })
    );
    let record_path = join(&w.dir, "runs/hist-d.json");
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(
        saved["overlap"],
        json!({ "with": "run/x-hist-c", "paths": ["notes.md"] })
    );
    let events = lock(&w.d.events).len();
    use std::os::unix::fs::MetadataExt;
    let ino = std::fs::metadata(&record_path).unwrap().ino();
    assert!(!w.hub.remember_overlap("hist-d", "run/x-hist-c", &paths));
    w.hub.flushed().await;
    assert_eq!(lock(&w.d.events).len(), events);
    assert_eq!(std::fs::metadata(&record_path).unwrap().ino(), ino);
    land(&w, "hist-c").await.unwrap();
    w.hub.idle().await;
    assert_eq!(st(&entry_of(&w, "hist-c")), "landed");
    assert!(w.hub.record("hist-c").is_none());
    assert!(!w.hub.remember_overlap("hist-c", "run/x-hist-d", &paths));
    assert_eq!(
        w.hub.record("hist-d").unwrap()["overlap"],
        json!({ "with": "run/x-hist-c", "paths": ["notes.md"] })
    );
    land(&w, "hist-d").await.unwrap();
    w.hub.idle().await;
    let conflict = entry_of(&w, "hist-d").unwrap();
    assert_eq!(field(&conflict, "state"), "conflict");
    assert_eq!(
        conflict["overlap"],
        json!({ "with": "run/x-hist-c", "paths": ["notes.md"] })
    );
    w.hub.fix("hist-d", FixHow::default()).await.unwrap();
    let fix_entry = lock(&w.d.fixes)[0].1.clone();
    assert!(
        canopy_core::landing::fix_prompt(&fix_entry)
            .contains("canopy saw run/x-hist-c editing these files while you worked: notes.md.")
    );
    w.hub.idle().await;
}

#[tokio::test]
async fn two_fix_its_sent_together_start_one_run_and_the_second_hears_that_a_fix_is_going() {
    let w = world().await;
    ready_run(&w, "de01", "a.txt", "one\nTWO first\nthree\n").await;
    ready_run(&w, "de02", "a.txt", "one\nTWO second\nthree\n").await;
    land(&w, "de01").await.unwrap();
    land(&w, "de02").await.unwrap();
    w.hub.idle().await;
    // the second comes while the first's run starts, before the entry names it
    let (first, second) = tokio::join!(
        w.hub.fix("de02", FixHow::default()),
        w.hub.fix("de02", FixHow::default())
    );
    assert!(first.is_ok());
    assert!(
        second
            .unwrap_err()
            .message
            .contains("a fix is going already")
    );
    let ids: Vec<String> = lock(&w.d.fixes).iter().map(|(r, _)| id_of(r)).collect();
    assert_eq!(ids, vec!["de02".to_string()]);
    w.hub.idle().await;
}

#[tokio::test]
async fn fix_it_resumes_on_the_branch_and_a_ready_fix_rejoins_the_queue_at_the_end() {
    let w = world().await;
    ready_run(&w, "dd01", "a.txt", "one\nTWO first\nthree\n").await;
    let second = ready_run(&w, "dd02", "a.txt", "one\nTWO second\nthree\n").await;
    land(&w, "dd01").await.unwrap();
    land(&w, "dd02").await.unwrap();
    w.hub.idle().await;
    let fix = w.hub.fix("dd02", FixHow::default()).await.unwrap();
    let got: Vec<(String, String, String)> = lock(&w.d.fixes)
        .iter()
        .map(|(r, e)| (id_of(r), field(r, "session"), field(e, "state")))
        .collect();
    assert_eq!(
        got,
        vec![("dd02".into(), "sess-dd02".into(), "conflict".into())]
    );
    assert_eq!(entry_of(&w, "dd02").unwrap()["fixing"], fix["id"]);
    lock(&w.d.active).insert(id_of(&fix));
    assert!(
        w.hub
            .fix("dd02", FixHow::default())
            .await
            .unwrap_err()
            .message
            .contains("a fix is going already")
    );
    assert!(
        land(&w, "dd02")
            .await
            .unwrap_err()
            .message
            .contains("still going")
    );
    lock(&w.d.active).remove(&id_of(&fix));
    // the fix rebases and resolves in the worktree, then settles ready
    let dir = field(&second["branch"], "dir");
    sh(&dir, &["reset", "-q", "--hard", "main"]).await;
    commit(&dir, "a.txt", "one\nTWO both\nthree\n").await;
    let mut done = fix.clone();
    done["status"] = json!("done");
    done["endedAt"] = json!(5);
    done["branch"]["state"] = json!("ready");
    w.hub.on_run(&done).await;
    w.hub.idle().await;
    assert_eq!(st(&entry_of(&w, "dd02")), "landed");
    assert_eq!(
        sh(&w.repo.path, &["show", "HEAD:a.txt"]).await,
        "one\nTWO both\nthree"
    );
}

fn limited(fix: &Value, id: &str, ended: i64) -> Value {
    let text = "You've hit your limit · resets 3pm";
    let mut r = fix.clone();
    r["id"] = json!(id);
    r["status"] = json!("limited");
    r["error"] = json!(text);
    r["limited"] = json!({ "at": canopy_core::types::now_ms(), "text": text });
    r["endedAt"] = json!(ended);
    r["branch"]["state"] = json!("uncommitted");
    r
}

#[tokio::test]
async fn a_fix_that_stops_at_the_plans_usage_limit_waits_starts_again_the_same_way_on_a_wake_that_says_go_and_stops_on_a_second_limit_fr_036_plan_2()
 {
    let w = world().await;
    ready_run(&w, "lf01", "a.txt", "one\nTWO first\nthree\n").await;
    ready_run(&w, "lf02", "a.txt", "one\nTWO second\nthree\n").await;
    land(&w, "lf01").await.unwrap();
    land(&w, "lf02").await.unwrap();
    w.hub.idle().await;
    let fix = w.hub.fix("lf02", FixHow::default()).await.unwrap();
    w.hub.on_run(&limited(&fix, &id_of(&fix), 5)).await;
    w.hub.idle().await;
    let e = entry_of(&w, "lf02").unwrap();
    assert_eq!(field(&e, "state"), "conflict");
    assert!(e.get("fixing").is_none());
    assert_eq!(e["limitedFixes"], json!(1));
    assert!(field(&e, "waiting").starts_with("waiting for capacity"));
    let held: Vec<(String, String)> = w
        .hub
        .held_starts()
        .iter()
        .map(|h| (field(h, "id"), field(h, "priority")))
        .collect();
    assert_eq!(held, vec![("fix:lf02".into(), "normal".into())]);
    w.hub.wake(&|| false);
    w.hub.idle().await;
    assert_eq!(lock(&w.d.fixes).len(), 1);
    w.hub.wake(&|| true);
    w.hub.idle().await;
    assert_eq!(lock(&w.d.fixes).len(), 2);
    // the fix Eric asked for went as interactive; the one the wake started asks the governor
    assert_eq!(lock(&w.d.priorities).clone(), ["interactive", "normal"]);
    let e = entry_of(&w, "lf02").unwrap();
    assert!(e.get("waiting").is_none());
    assert_eq!(e["limitedFixes"], json!(1));
    assert!(e["fixing"].is_string());
    let again = limited(&fix, &field(&e, "fixing"), 6);
    w.hub.on_run(&again).await;
    w.hub.idle().await;
    let e = entry_of(&w, "lf02").unwrap();
    assert!(e.get("waiting").is_none());
    assert_eq!(e["limitedFixes"], json!(2));
    let last = notices(&w).last().cloned().unwrap();
    assert_eq!(
        (field(&last, "kind"), field(&last, "entry"), field(&last, "why")),
        ("held".into(), "lf02".into(), "the fix stopped at the plan's usage limit twice in a row: You've hit your limit · resets 3pm".into())
    );
}

#[tokio::test]
async fn a_fix_the_governor_holds_on_a_wake_keeps_waiting_with_the_governors_words_and_starts_anyway_as_interactive()
 {
    let w = world().await;
    ready_run(&w, "lh01", "a.txt", "one\nTWO first\nthree\n").await;
    ready_run(&w, "lh02", "a.txt", "one\nTWO second\nthree\n").await;
    land(&w, "lh01").await.unwrap();
    land(&w, "lh02").await.unwrap();
    w.hub.idle().await;
    let fix = w.hub.fix("lh02", FixHow::default()).await.unwrap();
    w.hub.on_run(&limited(&fix, &id_of(&fix), 5)).await;
    w.hub.idle().await;
    *lock(&w.d.hold) = Some("the 5-hour window is spent (resets 15:00)".into());
    w.hub.wake(&|| true);
    w.hub.idle().await;
    let e = entry_of(&w, "lh02").unwrap();
    assert_eq!(lock(&w.d.fixes).len(), 1);
    assert!(e.get("fixing").is_none());
    assert_eq!(
        field(&e, "waiting"),
        "waiting for capacity: the 5-hour window is spent (resets 15:00)"
    );
    let whys: Vec<String> = w
        .hub
        .held_starts()
        .iter()
        .map(|h| field(h, "why"))
        .collect();
    assert_eq!(
        whys,
        ["waiting for capacity: the 5-hour window is spent (resets 15:00)"]
    );
    // "start anyway" is Eric's own fix: interactive, which no hold stops
    w.hub.fix("lh02", FixHow::default()).await.unwrap();
    let e = entry_of(&w, "lh02").unwrap();
    assert_eq!(
        lock(&w.d.priorities).clone(),
        ["interactive", "interactive"]
    );
    assert!(e.get("waiting").is_none());
    assert!(e["fixing"].is_string());
    assert!(w.hub.held_starts().is_empty());
    w.hub.idle().await;
}

#[tokio::test]
async fn a_red_gate_comes_back_with_the_end_of_its_output() {
    let w = world().await;
    ready_run(&w, "ee11", "b.txt", "b\n").await;
    lock(&w.d.answers).insert(
        "bun run test".into(),
        fixed(exit(1, &format!("{}\n1 fail", "x".repeat(5000)))),
    );
    land(&w, "ee11").await.unwrap();
    w.hub.idle().await;
    let e = entry_of(&w, "ee11").unwrap();
    assert_eq!(
        (field(&e, "state"), field(&e, "gate")),
        ("red".into(), "test".into())
    );
    assert!(field(&e, "reason").ends_with("1 fail"));
    assert_eq!(field(&e, "reason").len(), 4000);
    assert_ne!(
        rev_of(&w.repo.path, "HEAD").await,
        rev_of(&run_tree_dir(&w.repo.path, "ee11", &w.wts), "HEAD").await
    );
}

#[tokio::test]
async fn main_moving_while_the_gates_run_sends_it_round_again_then_it_lands_on_the_new_main() {
    let w = world().await;
    ready_run(&w, "ff11", "b.txt", "b\n").await;
    let once = Arc::new(AtomicBool::new(false));
    let repo = w.repo.path.clone();
    lock(&w.d.answers).insert(
        "bun run test".into(),
        Arc::new(move |_| {
            let once = once.clone();
            let repo = repo.clone();
            Box::pin(async move {
                if !once.swap(true, Ordering::SeqCst) {
                    commit(&repo, "c.txt", "c\n").await;
                }
                Ok(ok(""))
            })
        }),
    );
    land(&w, "ff11").await.unwrap();
    w.hub.idle().await;
    let e = entry_of(&w, "ff11").unwrap();
    assert_eq!(
        (field(&e, "state"), e["tries"].clone()),
        ("landed".into(), json!(1))
    );
    assert_eq!(
        sh(&w.repo.path, &["log", "--format=%s", "-3"]).await,
        "c b.txt\nc c.txt\nc package.json"
    );
}

#[tokio::test]
async fn a_busy_main_checkout_holds_the_entry_with_the_files_and_a_retry_lands_it_once_it_clears() {
    let w = world().await;
    ready_run(&w, "gg11", "a.txt", "one\nchanged\nthree\n").await;
    std::fs::write(join(&w.repo.path, "a.txt"), "one\nlocal\nthree\n").unwrap();
    land(&w, "gg11").await.unwrap();
    w.hub.idle().await;
    let e = entry_of(&w, "gg11").unwrap();
    assert_eq!(
        (field(&e, "state"), field(&e, "reason")),
        ("waiting".into(), "main checkout busy: a.txt".into())
    );
    sh(&w.repo.path, &["checkout", "--", "a.txt"]).await;
    w.hub.retry();
    w.hub.idle().await;
    assert_eq!(st(&entry_of(&w, "gg11")), "landed");
}

#[tokio::test]
async fn a_checkout_off_the_target_branch_holds_the_whole_queue() {
    let w = world().await;
    ready_run(&w, "hh11", "b.txt", "b\n").await;
    sh(&w.repo.path, &["checkout", "-q", "-b", "elsewhere"]).await;
    land(&w, "hh11").await.unwrap();
    w.hub.idle().await;
    let e = entry_of(&w, "hh11").unwrap();
    assert_eq!(
        (field(&e, "state"), field(&e, "reason")),
        ("waiting".into(), "checkout not on main".into())
    );
    assert!(checks(&w).is_empty());
}

#[tokio::test]
async fn a_repo_with_no_gates_lands_and_the_entry_says_so() {
    let w = world_with(Opts {
        no_package: true,
        ..Opts::default()
    })
    .await;
    ready_run(&w, "ii11", "b.txt", "b\n").await;
    land(&w, "ii11").await.unwrap();
    w.hub.idle().await;
    let e = entry_of(&w, "ii11").unwrap();
    assert_eq!(
        (field(&e, "state"), e["noGates"].clone()),
        ("landed".into(), json!(true))
    );
}

#[tokio::test]
async fn a_broken_gates_file_holds_the_queue_with_its_reason() {
    let w = world().await;
    std::fs::create_dir_all(join(&w.repo.path, ".canopy")).unwrap();
    std::fs::write(join(&w.repo.path, ".canopy/gates.json"), "{").unwrap();
    ready_run(&w, "jj11", "b.txt", "b\n").await;
    land(&w, "jj11").await.unwrap();
    w.hub.idle().await;
    assert_eq!(st(&entry_of(&w, "jj11")), "waiting");
    assert_eq!(
        field(&entry_of(&w, "jj11").unwrap(), "reason"),
        ".canopy/gates.json is not JSON: JSON Parse error: Expected '}'"
    );
    assert!(!w.hub.unsure());
}

#[tokio::test]
async fn setup_runs_again_after_a_rebase_that_brought_in_a_lockfile_change() {
    let w = world().await;
    commit(
        &w.repo.path,
        ".canopy/gates.json",
        &json!({ "setup": "bun install", "gates": [{ "name": "test", "run": "bun test" }] })
            .to_string(),
    )
    .await;
    ready_run(&w, "kk11", "b.txt", "b\n").await;
    commit(&w.repo.path, "bun.lock", "lock\n").await;
    land(&w, "kk11").await.unwrap();
    w.hub.idle().await;
    assert_eq!(checks(&w), ["bun install", "bun test"]);
    assert_eq!(st(&entry_of(&w, "kk11")), "landed");
}

#[tokio::test]
async fn the_routes() {
    let w = world().await;
    ready_run(&w, "ll11", "b.txt", "b\n").await;
    let (s, got) = reply(&w.hub, Method::GET, "/api/landing", None).await;
    assert_eq!(s, 200);
    let ids: Vec<String> = got["runs"].as_array().unwrap().iter().map(id_of).collect();
    assert_eq!(ids, ["ll11"]);
    assert_eq!(got["groups"], json!([]));
    assert_eq!(
        reply(&w.hub, Method::POST, "/api/landing/land", Some(json!({})))
            .await
            .0,
        400
    );
    assert_eq!(
        reply(
            &w.hub,
            Method::POST,
            "/api/landing/land",
            Some(json!({ "run": "zz" }))
        )
        .await
        .0,
        404
    );
    assert_eq!(
        reply(
            &w.hub,
            Method::POST,
            "/api/landing/fix",
            Some(json!({ "id": "ll11" }))
        )
        .await
        .0,
        404
    );
    assert_eq!(
        reply(
            &w.hub,
            Method::POST,
            "/api/landing/land",
            Some(json!({ "run": "ll11" }))
        )
        .await
        .0,
        200
    );
    assert_eq!(
        reply(
            &w.hub,
            Method::POST,
            "/api/landing/land",
            Some(json!({ "run": "ll11" }))
        )
        .await
        .0,
        409
    );
    w.hub.idle().await;
    assert_eq!(
        reply(&w.hub, Method::PUT, "/api/landing/land", None).await,
        (404, json!({ "error": "not found" }))
    );
    assert_eq!(
        reply(&w.hub, Method::POST, "/api/landing/nope", Some(json!({})))
            .await
            .0,
        404
    );
    assert_eq!(
        reply(&w.hub, Method::POST, "/api/landing/drop", None).await,
        (400, json!({ "error": "malformed body" }))
    );
}

/* ---------- the work ledger (FR-037) ---------- */

#[tokio::test]
async fn the_record_carries_the_branchs_item_and_the_queue_writes_its_lines_on_it() {
    let w = world().await;
    ready_run_with(&w, "wk1", "b.txt", "b\n", Some("w-test2345"), None).await;
    w.hub.idle().await;
    assert_eq!(w.hub.record("wk1").unwrap()["work"], "w-test2345");
    let n = notes(&w);
    assert_eq!(n.len(), 1);
    assert!(n[0].starts_with("w-test2345 branch ready, "));
    land(&w, "wk1").await.unwrap();
    w.hub.idle().await;
    assert_eq!(notes(&w)[1..], ["w-test2345 queued to land".to_string()]);
    assert_eq!(
        lock(&w.d.closes).clone(),
        ["w-test2345 landed landed on main"]
    );
}

#[tokio::test]
async fn sent_back_fix_it_and_a_drop_each_write_a_line_a_record_without_an_item_writes_none() {
    let w = world().await;
    ready_run(&w, "wk2", "a.txt", "two\n").await;
    ready_run_with(&w, "wk3", "a.txt", "three\n", Some("w-fix23456"), None).await;
    w.hub.idle().await;
    land(&w, "wk2").await.unwrap();
    w.hub.idle().await;
    land(&w, "wk3").await.unwrap();
    w.hub.idle().await;
    assert_eq!(st(&entry_of(&w, "wk3")), "conflict");
    let n = notes(&w);
    assert_eq!(n.len(), 3);
    assert!(n[0].starts_with("w-fix23456 branch ready, "));
    assert_eq!(
        n[1..],
        [
            "w-fix23456 queued to land".to_string(),
            "w-fix23456 sent back: conflict in 1 file".to_string()
        ]
    );
    assert!(lock(&w.d.closes).is_empty());
    w.hub.fix("wk3", FixHow::default()).await.unwrap();
    assert_eq!(
        notes(&w).last().unwrap(),
        "w-fix23456 fix started: conflict"
    );
    w.hub.drop_branch("wk3", None).await.unwrap();
    assert_eq!(
        lock(&w.d.closes).clone(),
        ["w-fix23456 dropped dropped with its worktree"]
    );
    w.hub.idle().await;
}

#[tokio::test]
async fn a_working_record_read_after_a_restart_says_it_was_cut_off() {
    let w = world().await;
    w.hub.adopt().await;
    let b = Branch {
        name: "run/w-test2345-x".into(),
        target: "main".into(),
        base: "b".into(),
        dir: join(&w.wts, "x"),
        origin: "wk4".into(),
        work: Some("w-test2345".into()),
        ..Branch::default()
    };
    w.hub.on_run(&fake_run(&w.repo.id, &b, "working")).await;
    w.hub.flushed().await;
    let again = rehub(&w);
    again.adopt().await;
    assert_eq!(field(&again.record("wk4").unwrap(), "state"), "stopped");
    assert_eq!(notes(&w), ["w-test2345 cut off by a restart"]);
    again.idle().await;
}

/* ---------- review rules ---------- */

/// A branch run still working when canopy stopped, its worktree left as
/// `leave` makes it, and the hub that took the records back after.
async fn stopped_run<F, Fu>(w: &World, id: &str, leave: F) -> (Arc<LandingHub>, String)
where
    F: FnOnce(String) -> Fu,
    Fu: Future<Output = ()>,
{
    w.hub.adopt().await;
    w.hub.stop();
    let dir = run_tree_dir(&w.repo.path, id, &w.wts);
    let base = rev_of(&w.repo.path, "main").await.unwrap();
    add_run_tree(&w.repo.path, &dir, &format!("run/x-{id}"), &base)
        .await
        .unwrap();
    let b = Branch {
        name: format!("run/x-{id}"),
        target: "main".into(),
        base,
        dir: dir.clone(),
        origin: id.into(),
        ..Branch::default()
    };
    w.hub.on_run(&fake_run(&w.repo.id, &b, "working")).await;
    leave(dir.clone()).await;
    w.hub.flushed().await;
    let hub = rehub(w);
    hub.adopt().await;
    hub.idle().await;
    (hub, dir)
}

#[tokio::test]
async fn a_docs_run_joins_on_its_own_lands_and_leaves_a_notice() {
    let w = world().await;
    rules_on(&w, rules()).await;
    ready_run(&w, "ra11", "notes.md", "words\n").await;
    w.hub.idle().await;
    let e = entry_of(&w, "ra11").unwrap();
    assert_eq!(
        (field(&e, "state"), e["auto"].clone()),
        ("landed".into(), json!(true))
    );
    let n = notices(&w);
    assert_eq!(n.len(), 1);
    assert_eq!(
        (
            field(&n[0], "kind"),
            field(&n[0], "entry"),
            field(&n[0], "branch"),
            n[0]["head"].clone()
        ),
        (
            "landed".into(),
            "ra11".into(),
            "run/x-ra11".into(),
            e["head"].clone()
        )
    );
    assert_eq!(sh(&w.repo.path, &["show", "HEAD:notes.md"]).await, "words");
}

#[tokio::test]
async fn a_logic_run_waits_for_land_and_erics_land_queues_it_with_no_flags() {
    let w = world().await;
    rules_on(&w, rules()).await;
    ready_run(&w, "rb11", "b.ts", "export const b = 1;\n").await;
    w.hub.idle().await;
    assert!(entry_of(&w, "rb11").is_none());
    let review = rec_of(&w, "rb11").unwrap()["review"].clone();
    assert_eq!(
        (
            review["verdict"].clone(),
            review["files"][0]["path"].clone(),
            review["files"][0]["cls"].clone()
        ),
        (json!("land"), json!("b.ts"), json!("logic"))
    );
    let e = land(&w, "rb11").await.unwrap();
    assert!(e.get("auto").is_none() && e.get("approved").is_none());
    w.hub.idle().await;
    assert_eq!(st(&entry_of(&w, "rb11")), "landed");
    assert!(notices(&w).is_empty());
}

#[tokio::test]
async fn a_sensitive_run_lands_only_with_the_id_it_was_sorted_at_and_the_approval_survives_a_rebase()
 {
    let w = world().await;
    rules_on(&w, rules()).await;
    ready_run(&w, "rc11", "secret/k.txt", "k\n").await;
    w.hub.idle().await;
    let review = rec_of(&w, "rc11").unwrap()["review"].clone();
    assert_eq!(
        (
            review["verdict"].clone(),
            review["files"][0]["sensitive"].clone()
        ),
        (
            json!("approve"),
            json!("matches secret/** in .canopy/review.json")
        )
    );
    assert_eq!(
        land(&w, "rc11").await.unwrap_err().message,
        "it needs your approval: 1 sensitive file; look at the files and approve"
    );
    assert!(
        w.hub
            .land("rc11", Some("stale"), false)
            .await
            .unwrap_err()
            .message
            .contains("the branch changed since you looked")
    );
    // main moves before its turn: the rebase leaves the sensitive diff alone
    w.hub.stop();
    let id = field(&review, "sensitiveId");
    let e = w.hub.land("rc11", Some(&id), false).await.unwrap();
    assert_eq!(field(&e, "approved"), id);
    commit(&w.repo.path, "other.txt", "o\n").await;
    w.hub.start();
    w.hub.kick(&w.repo.id);
    w.hub.idle().await;
    w.hub.stop();
    assert_eq!(st(&entry_of(&w, "rc11")), "landed");
    assert_eq!(sh(&w.repo.path, &["show", "HEAD:secret/k.txt"]).await, "k");
}

#[tokio::test]
async fn land_all_queues_the_runs_that_need_no_approval_and_names_the_one_that_does() {
    let w = world().await;
    rules_on(&w, rules()).await;
    ready_run(&w, "rd01", "b.ts", "export const b = 1;\n").await;
    ready_run(&w, "rd02", "c.ts", "export const c = 1;\n").await;
    ready_run(&w, "rd03", "secret/k.txt", "k\n").await;
    w.hub.idle().await;
    w.hub.stop();
    let got = w.hub.land_all(&w.repo.id).await;
    assert_eq!(
        got,
        json!({ "queued": ["rd01", "rd02"], "skipped": [{ "id": "rd03", "branch": "run/x-rd03", "why": "needs your approval: 1 sensitive file" }] })
    );
    let es: Vec<(String, String)> = w.hub.info()["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (id_of(e), field(e, "state")))
        .collect();
    assert_eq!(
        es,
        vec![
            ("rd01".into(), "queued".into()),
            ("rd02".into(), "queued".into())
        ]
    );
}

#[tokio::test]
async fn rules_narrowed_on_main_while_an_auto_entry_waits_hold_it_back_with_a_notice() {
    let w = world().await;
    rules_on(&w, rules()).await;
    w.hub.stop();
    ready_run(&w, "re11", "notes.md", "words\n").await;
    w.hub.idle().await;
    let e = entry_of(&w, "re11").unwrap();
    assert_eq!(
        (field(&e, "state"), e["auto"].clone()),
        ("queued".into(), json!(true))
    );
    rules_on(&w, json!({ "autoLand": [], "approve": [] })).await;
    w.hub.start();
    w.hub.kick(&w.repo.id);
    w.hub.idle().await;
    w.hub.stop();
    assert!(entry_of(&w, "re11").is_none());
    let rec = rec_of(&w, "re11").unwrap();
    assert_eq!(
        (field(&rec, "state"), rec["review"]["verdict"].clone()),
        ("ready".into(), json!("land"))
    );
    let n = notices(&w);
    assert_eq!(n.len(), 1);
    assert_eq!(
        (
            field(&n[0], "kind"),
            field(&n[0], "entry"),
            field(&n[0], "why")
        ),
        (
            "held".into(),
            "re11".into(),
            "after the rebase it needs your land".into()
        )
    );
    assert_eq!(
        sh(&w.repo.path, &["log", "--format=%s", "-1"]).await,
        "c .canopy/review.json"
    );
}

#[tokio::test]
async fn a_fix_that_changes_an_approved_sensitive_file_waits_for_a_new_approval() {
    let w = world().await;
    rules_on(&w, rules()).await;
    let run = ready_run(&w, "rf11", "secret/k.txt", "k\n").await;
    w.hub.idle().await;
    lock(&w.d.answers).insert("bun run test".into(), fixed(exit(1, "1 fail")));
    let id = field(&rec_of(&w, "rf11").unwrap()["review"], "sensitiveId");
    w.hub.land("rf11", Some(&id), false).await.unwrap();
    w.hub.idle().await;
    assert_eq!(st(&entry_of(&w, "rf11")), "red");
    lock(&w.d.answers).remove("bun run test");
    let fix = w.hub.fix("rf11", FixHow::default()).await.unwrap();
    commit(&field(&run["branch"], "dir"), "secret/k.txt", "k2\n").await;
    let mut done = fix.clone();
    done["status"] = json!("done");
    done["endedAt"] = json!(5);
    done["branch"]["state"] = json!("ready");
    w.hub.on_run(&done).await;
    w.hub.idle().await;
    assert!(entry_of(&w, "rf11").is_none());
    assert_eq!(field(&rec_of(&w, "rf11").unwrap(), "state"), "ready");
    let n = &notices(&w)[0];
    assert_eq!(
        (field(n, "kind"), field(n, "entry"), field(n, "why")),
        (
            "held".into(),
            "rf11".into(),
            "the fix changed the sensitive files you approved; look again".into()
        )
    );
}

#[tokio::test]
async fn the_routes_land_with_an_id_land_all_the_diff_of_a_listed_file_only_seen() {
    let w = world().await;
    rules_on(&w, rules()).await;
    ready_run(&w, "rg11", "secret/k.txt", "k\n").await;
    w.hub.idle().await;
    w.hub.stop();
    let (s, diff) = reply(
        &w.hub,
        Method::GET,
        "/api/landing/diff?id=rg11&path=secret/k.txt",
        None,
    )
    .await;
    assert_eq!(s, 200);
    assert!(field(&diff, "diff").contains("+k"));
    assert_eq!(
        reply(
            &w.hub,
            Method::GET,
            "/api/landing/diff?id=rg11&path=a.txt",
            None
        )
        .await
        .0,
        404
    );
    assert_eq!(
        reply(
            &w.hub,
            Method::GET,
            "/api/landing/diff?id=rg11&path=../../etc/passwd",
            None
        )
        .await
        .0,
        404
    );
    assert_eq!(
        reply(&w.hub, Method::GET, "/api/landing/diff?id=rg11", None)
            .await
            .0,
        400
    );
    assert_eq!(
        reply(
            &w.hub,
            Method::POST,
            "/api/landing/land",
            Some(json!({ "run": "rg11" }))
        )
        .await
        .0,
        409
    );
    assert_eq!(
        reply(
            &w.hub,
            Method::POST,
            "/api/landing/land",
            Some(json!({ "run": "rg11", "approve": 3 }))
        )
        .await
        .0,
        400
    );
    let id = field(&rec_of(&w, "rg11").unwrap()["review"], "sensitiveId");
    assert_eq!(
        reply(
            &w.hub,
            Method::POST,
            "/api/landing/land",
            Some(json!({ "run": "rg11", "approve": id }))
        )
        .await
        .0,
        200
    );
    assert_eq!(
        reply(
            &w.hub,
            Method::POST,
            "/api/landing/land-all",
            Some(json!({}))
        )
        .await
        .0,
        400
    );
    assert_eq!(
        reply(
            &w.hub,
            Method::POST,
            "/api/landing/land-all",
            Some(json!({ "repo": w.repo.id }))
        )
        .await,
        (200, json!({ "queued": [], "skipped": [] }))
    );
    assert_eq!(
        reply(
            &w.hub,
            Method::POST,
            "/api/landing/seen",
            Some(json!({ "ids": "x" }))
        )
        .await
        .0,
        400
    );
    assert_eq!(
        reply(
            &w.hub,
            Method::POST,
            "/api/landing/seen",
            Some(json!({ "ids": ["x"] }))
        )
        .await
        .0,
        200
    );
}

#[tokio::test]
async fn notices_and_sorts_read_back_after_a_restart_and_a_plan_1_record_is_sorted_at_adopt() {
    let w = world().await;
    w.hub.adopt().await;
    rules_on(&w, rules()).await;
    ready_run(&w, "rh01", "notes.md", "words\n").await;
    ready_run(&w, "rh02", "b.ts", "export const b = 1;\n").await;
    w.hub.idle().await;
    w.hub.stop();
    w.hub.flushed().await;
    // a record from plan 1 has no sort
    let file = join(&w.dir, "runs/rh02.json");
    let mut plain: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    plain.as_object_mut().unwrap().shift_remove("review");
    std::fs::write(&file, plain.to_string()).unwrap();
    let again = rehub(&w);
    again.adopt().await;
    again.idle().await;
    again.stop();
    let n = again.info()["notices"].as_array().cloned().unwrap();
    assert_eq!(n.len(), 1);
    assert_eq!(
        (field(&n[0], "kind"), field(&n[0], "entry")),
        ("landed".into(), "rh01".into())
    );
    let rh02 = again.info()["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| id_of(r) == "rh02")
        .cloned()
        .unwrap();
    assert_eq!(rh02["review"]["verdict"], "land");
    again.seen(&[id_of(&n[0])]);
    again.flushed().await;
    assert!(!Path::new(&join(&w.dir, "notices.json")).exists());
}

/* ---------- restarts ---------- */

#[tokio::test]
async fn records_come_back_a_working_run_reads_stopped_a_mid_turn_entry_starts_again_and_lands_an_unknown_worktree_is_an_orphan()
 {
    let w = world().await;
    w.hub.adopt().await;
    w.hub.stop();
    ready_run(&w, "mm11", "b.txt", "b\n").await;
    // a run still working when canopy stopped
    let dir2 = run_tree_dir(&w.repo.path, "mm22", &w.wts);
    add_run_tree(&w.repo.path, &dir2, "run/x-mm22", "main")
        .await
        .unwrap();
    let b = Branch {
        name: "run/x-mm22".into(),
        target: "main".into(),
        base: "main".into(),
        dir: dir2,
        origin: "mm22".into(),
        ..Branch::default()
    };
    w.hub.on_run(&fake_run(&w.repo.id, &b, "working")).await;
    // the first entry was mid-gate when the server died
    land(&w, "mm11").await.unwrap();
    w.hub.flushed().await;
    let qdir = join(&w.dir, "queue");
    let name = std::fs::read_dir(&qdir)
        .unwrap()
        .flatten()
        .next()
        .unwrap()
        .file_name()
        .to_string_lossy()
        .into_owned();
    let qfile = join(&qdir, &name);
    let text = std::fs::read_to_string(&qfile).unwrap();
    // two-space JSON with no newline, as JSON.stringify(data, null, 2) writes it
    assert!(text.starts_with("[\n  {\n    \"id\": \"mm11\",") && !text.ends_with('\n'));
    let entries: Vec<Value> = serde_json::from_str(&text).unwrap();
    let got: Vec<(String, String)> = entries
        .iter()
        .map(|e| (id_of(e), field(e, "state")))
        .collect();
    assert_eq!(got, vec![("mm11".into(), "queued".into())]);
    let mid: Vec<Value> = entries
        .iter()
        .map(|e| {
            let mut x = e.clone();
            x["state"] = json!("gate");
            x["gate"] = json!("test");
            x
        })
        .collect();
    std::fs::write(&qfile, Value::Array(mid).to_string()).unwrap();
    assert!(Path::new(&join(&w.dir, "runs/mm22.json")).exists());
    // an orphan: a worktree on disk that no record names
    let orphan = run_tree_dir(&w.repo.path, "oo11", &w.wts);
    add_run_tree(&w.repo.path, &orphan, "run/x-oo11", "main")
        .await
        .unwrap();
    commit(&orphan, "o.txt", "o\n").await;
    let again = rehub(&w);
    again.adopt().await;
    again.idle().await;
    let info = again.info();
    let find = |k: &str, id: &str| {
        info[k]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| id_of(x) == id)
            .cloned()
    };
    assert_eq!(st(&find("runs", "mm22")), "stopped");
    assert_eq!(st(&find("entries", "mm11")), "landed");
    let top = sh(&w.repo.path, &["rev-parse", "--show-toplevel"]).await;
    assert_eq!(
        info["orphans"],
        json!([{ "dir": orphan, "repoPath": top, "branch": "run/x-oo11", "queueable": true }])
    );
    again.orphan(&orphan, "queue", None).await.unwrap();
    again.idle().await;
    again.stop();
    let e = again.info()["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| id_of(x) == "oo11")
        .cloned();
    assert_eq!(st(&e), "landed");
    assert_eq!(again.info()["orphans"], json!([]));
}

#[tokio::test]
async fn a_run_a_restart_stopped_lands_when_its_work_is_whole_committed_with_only_ignored_files_left()
 {
    let w = world().await;
    let (hub, dir) = stopped_run(&w, "sa11", |d| async move {
        commit(&d, ".gitignore", "*.log\n").await;
        commit(&d, "b.txt", "b\n").await;
        std::fs::write(join(&d, "out.log"), "noise\n").unwrap();
    })
    .await;
    let rec = hub.info()["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| id_of(r) == "sa11")
        .cloned()
        .unwrap();
    assert_eq!(
        (
            field(&rec, "state"),
            rec["whole"].clone(),
            rec["review"]["verdict"].clone()
        ),
        ("stopped".into(), json!({ "ok": true }), json!("land"))
    );
    // looked at, not saved
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(join(&w.dir, "runs/sa11.json")).unwrap())
            .unwrap();
    assert!(saved.get("whole").is_none());
    let tip = rev_of(&dir, "HEAD").await;
    hub.land("sa11", None, false).await.unwrap();
    hub.idle().await;
    hub.stop();
    let e = hub.info()["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| id_of(x) == "sa11")
        .cloned()
        .unwrap();
    assert_eq!(
        (field(&e, "state"), str_at(&e, "head").map(str::to_string)),
        ("landed".into(), tip)
    );
    assert_eq!(sh(&w.repo.path, &["show", "HEAD:b.txt"]).await, "b");
    assert!(!Path::new(&dir).exists());
    assert_eq!(hub.info()["runs"], json!([]));
}

#[tokio::test]
async fn a_stopped_run_with_changes_left_uncommitted_is_refused_with_the_reason_and_lands_once_they_are_committed()
 {
    let w = world().await;
    let (hub, dir) = stopped_run(&w, "sb11", |d| async move {
        commit(&d, "b.txt", "b\n").await;
        std::fs::write(join(&d, "half.txt"), "half\n").unwrap();
    })
    .await;
    let rec = hub.info()["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| id_of(r) == "sb11")
        .cloned()
        .unwrap();
    assert_eq!(
        rec["whole"],
        json!({ "ok": false, "why": "changes left uncommitted" })
    );
    assert_eq!(
        hub.land("sb11", None, false).await.unwrap_err().message,
        "a restart stopped it and it cannot land: changes left uncommitted"
    );
    assert_eq!(hub.info()["entries"], json!([]));
    sh(&dir, &["add", "-A"]).await;
    sh(&dir, &["commit", "-q", "-m", "the rest"]).await;
    hub.land("sb11", None, false).await.unwrap();
    hub.idle().await;
    hub.stop();
    let e = hub.info()["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| id_of(x) == "sb11")
        .cloned();
    assert_eq!(st(&e), "landed");
    assert_eq!(sh(&w.repo.path, &["show", "HEAD:half.txt"]).await, "half");
}

#[tokio::test]
async fn a_stopped_run_with_no_commits_is_refused_and_the_info_says_so_until_it_has_one() {
    let w = world().await;
    let (hub, dir) = stopped_run(&w, "sc11", |_| async {}).await;
    assert_eq!(
        hub.land("sc11", None, false).await.unwrap_err().message,
        "a restart stopped it and it cannot land: no commits main lacks"
    );
    assert_eq!(hub.info()["entries"], json!([]));
    let whole = |hub: &LandingHub| {
        hub.info()["runs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| id_of(r) == "sc11")
            .map(|r| r["whole"].clone())
    };
    assert_eq!(
        whole(&hub),
        Some(json!({ "ok": false, "why": "no commits main lacks" }))
    );
    commit(&dir, "b.txt", "b\n").await;
    // index.ts's GET does not look again; the next change's look does
    hub.republish();
    hub.idle().await;
    assert_eq!(whole(&hub), Some(json!({ "ok": true })));
    hub.stop();
}

#[tokio::test]
async fn a_hub_that_never_adopted_keeps_nothing_on_disk() {
    let w = world().await;
    ready_run(&w, "nn11", "b.txt", "b\n").await;
    land(&w, "nn11").await.unwrap();
    w.hub.idle().await;
    w.hub.flushed().await;
    assert!(!Path::new(&w.dir).exists());
}

#[tokio::test]
async fn drop_gives_up_a_sent_back_branch_with_its_worktree() {
    let w = world().await;
    ready_run(&w, "pp11", "b.txt", "b\n").await;
    lock(&w.d.answers).insert("bun run lint".into(), fixed(exit(1, "lint failed")));
    land(&w, "pp11").await.unwrap();
    w.hub.idle().await;
    assert_eq!(st(&entry_of(&w, "pp11")), "red");
    w.hub.drop_branch("pp11", None).await.unwrap();
    assert!(entry_of(&w, "pp11").is_none());
    assert!(!Path::new(&run_tree_dir(&w.repo.path, "pp11", &w.wts)).exists());
    assert_eq!(rev_of(&w.repo.path, "run/x-pp11").await, None);
    assert_eq!(lock(&w.d.dropped).clone(), ["pp11"]);
}

/* ---------- PR runs (FR-011) ---------- */

#[tokio::test]
async fn drop_refuses_a_branch_whose_pr_is_open_and_watched_and_takes_it_once_the_watch_lets_go() {
    let w = world().await;
    ready_run(&w, "pd01", "b.txt", "b\n").await;
    w.hub.idle().await;
    w.hub.stop();
    w.hub.mark_pr("pd01", Some(12.0));
    lock(&w.d.held).insert("pd01".into());
    assert_eq!(
        w.hub.drop_branch("pd01", None).await.unwrap_err().message,
        "PR #12 is open and canopy watches it; close the PR from its run's sheet first"
    );
    assert!(Path::new(&run_tree_dir(&w.repo.path, "pd01", &w.wts)).exists());
    assert!(lock(&w.d.dropped).is_empty());
    lock(&w.d.held).remove("pd01");
    w.hub.drop_branch("pd01", None).await.unwrap();
    assert!(rec_of(&w, "pd01").is_none());
    assert_eq!(lock(&w.d.dropped).clone(), ["pd01"]);
}

#[tokio::test]
async fn a_run_with_a_pr_never_lands_land_refuses_land_all_skips_it_and_it_never_joins_on_its_own()
{
    let w = world().await;
    rules_on(&w, rules()).await;
    ready_run(&w, "pr01", "b.ts", "export const b = 1;\n").await;
    ready_run(&w, "pr02", "c.ts", "export const c = 1;\n").await;
    w.hub.idle().await;
    w.hub.stop();
    w.hub.mark_pr("pr01", Some(12.0));
    assert_eq!(rec_of(&w, "pr01").unwrap()["pr"], json!(12));
    assert_eq!(
        land(&w, "pr01").await.unwrap_err().message,
        "it opened PR #12; a run lands or opens a PR, never both"
    );
    assert_eq!(w.hub.land_all(&w.repo.id).await["queued"], json!(["pr02"]));
    assert_eq!(
        w.hub.queue_hold("pr02").as_deref(),
        Some("it is in the queue already")
    );
    assert_eq!(w.hub.queue_hold("pr01"), None);
    // a docs fix on the PR's branch settles ready: no auto join
    let dir = run_tree_dir(&w.repo.path, "pr01", &w.wts);
    commit(&dir, "notes.md", "n\n").await;
    let b = Branch {
        name: "run/x-pr01".into(),
        target: "main".into(),
        base: String::new(),
        dir,
        origin: "pr01".into(),
        ..Branch::default()
    };
    let mut run = fake_run(&w.repo.id, &b, "ready");
    run["id"] = json!("fix-pr01");
    w.hub.on_run(&run).await;
    w.hub.idle().await;
    assert!(entry_of(&w, "pr01").is_none());
    w.hub.mark_pr("pr01", None);
    assert!(rec_of(&w, "pr01").unwrap().get("pr").is_none());
}

#[tokio::test]
async fn a_run_whose_pre_flight_said_open_a_pr_asks_for_one_when_it_settles_ready_and_does_not_queue()
 {
    let w = world().await;
    rules_on(&w, rules()).await;
    let dir = run_tree_dir(&w.repo.path, "pr11", &w.wts);
    let base = rev_of(&w.repo.path, "main").await.unwrap();
    add_run_tree(&w.repo.path, &dir, "run/x-pr11", &base)
        .await
        .unwrap();
    commit(&dir, "notes.md", "words\n").await;
    let b = Branch {
        name: "run/x-pr11".into(),
        target: "main".into(),
        base: base.clone(),
        dir: dir.clone(),
        origin: "pr11".into(),
        open_pr: true,
        ..Branch::default()
    };
    w.hub.on_run(&fake_run(&w.repo.id, &b, "ready")).await;
    w.hub.idle().await;
    assert_eq!(rec_of(&w, "pr11").unwrap()["openPr"], json!(true));
    assert_eq!(lock(&w.d.opened).clone(), ["pr11"]);
    assert!(entry_of(&w, "pr11").is_none());
    // the PR closed: the run may land here, and never opens another on its own
    w.hub.mark_pr("pr11", Some(4.0));
    w.hub.mark_pr("pr11", None);
    assert!(rec_of(&w, "pr11").unwrap().get("openPr").is_none());
    commit(&dir, "more.md", "more\n").await;
    let plain = Branch {
        open_pr: false,
        ..b
    };
    let mut run = fake_run(&w.repo.id, &plain, "ready");
    run["id"] = json!("fix-pr11");
    w.hub.on_run(&run).await;
    w.hub.idle().await;
    assert_eq!(lock(&w.d.opened).clone(), ["pr11"]);
}

#[tokio::test]
async fn a_pr_that_fails_to_open_on_its_own_leaves_the_run_ready_with_a_notice_that_says_why() {
    let w = world().await;
    *lock(&w.d.open_fails) = Some("gh is not logged in on this machine".into());
    let dir = run_tree_dir(&w.repo.path, "pr12", &w.wts);
    let base = rev_of(&w.repo.path, "main").await.unwrap();
    add_run_tree(&w.repo.path, &dir, "run/x-pr12", &base)
        .await
        .unwrap();
    commit(&dir, "notes.md", "words\n").await;
    let b = Branch {
        name: "run/x-pr12".into(),
        target: "main".into(),
        base,
        dir,
        origin: "pr12".into(),
        open_pr: true,
        ..Branch::default()
    };
    w.hub.on_run(&fake_run(&w.repo.id, &b, "ready")).await;
    w.hub.idle().await;
    assert_eq!(field(&rec_of(&w, "pr12").unwrap(), "state"), "ready");
    let n = notices(&w);
    assert_eq!(n.len(), 1);
    assert_eq!(
        (
            field(&n[0], "kind"),
            field(&n[0], "entry"),
            field(&n[0], "why")
        ),
        (
            "held".into(),
            "pr12".into(),
            "its PR did not open: gh is not logged in on this machine".into()
        )
    );
}

#[tokio::test]
async fn forget_takes_a_merged_branchs_record_away_and_leaves_the_queue_alone() {
    let w = world().await;
    ready_run(&w, "pr21", "b.txt", "b\n").await;
    w.hub.mark_pr("pr21", Some(3.0));
    w.hub.forget("pr21").await;
    assert!(rec_of(&w, "pr21").is_none());
    assert!(w.hub.record("pr21").is_none());
    w.hub.idle().await;
}

/* ---------- scenarios (FR-032) ---------- */

fn scen_answer<F>(f: F) -> Answer
where
    F: Fn() -> Result<CheckOutcome, String> + Send + Sync + 'static,
{
    let f = Arc::new(f);
    Arc::new(move |_| {
        let f = f.clone();
        Box::pin(async move { f() })
    })
}

#[tokio::test]
async fn the_scenarios_run_after_the_last_gate_in_the_worktree_with_a_copy_of_the_set_then_the_branch_lands()
 {
    let w = world().await;
    add_scenario(&w, "checkout", Some("make checkout"), None);
    add_scenario(&w, "refund", None, None);
    let run = ready_run(&w, "sc11", "b.txt", "b\n").await;
    let states = Arc::new(Mutex::new(Vec::<String>::new()));
    let hub = w.hub.clone();
    let s2 = states.clone();
    lock(&w.d.scen_answers).insert(
        "make checkout".into(),
        scen_answer(move || {
            let e = hub.info()["entries"]
                .as_array()
                .unwrap()
                .iter()
                .find(|x| id_of(x) == "sc11")
                .cloned()
                .unwrap();
            lock(&s2).push(format!("{}:{}", field(&e, "state"), field(&e, "gate")));
            Ok(ok("ok"))
        }),
    );
    land(&w, "sc11").await.unwrap();
    w.hub.idle().await;
    assert_eq!(checks(&w), ["bun run lint", "bun run test"]);
    let dir = field(&run["branch"], "dir");
    let calls = lock(&w.d.scenarios).clone();
    let got: Vec<(String, String, u64)> = calls
        .iter()
        .map(|(c, l, _, ms)| (c.clone(), l.clone(), *ms))
        .collect();
    assert_eq!(
        got,
        vec![
            (dir.clone(), "make checkout".into(), 600_000),
            (dir.clone(), "bun test \"$SCENARIO_DIR\"".into(), 600_000)
        ]
    );
    assert_eq!(lock(&states).clone(), ["scenarios:checkout"]);
    assert_ne!(calls[0].2, set_dir_of(&w.scen_root, &w.repo.path));
    assert!(!Path::new(&calls[0].2).exists());
    let e = entry_of(&w, "sc11").unwrap();
    assert_eq!(field(&e, "state"), "landed");
    assert!(e.get("noGates").is_none());
}

#[tokio::test]
async fn a_red_scenario_comes_back_with_its_name_and_the_output_tail_never_its_text_and_the_record_keeps_the_pass()
 {
    let w = world().await;
    // the hub writes records only once it holds them
    w.hub.adopt().await;
    add_scenario(
        &w,
        "checkout",
        None,
        Some("---\nname: checkout\nkind: command\nrun: make checkout\n---\nSECRET STORY\n"),
    );
    ready_run(&w, "sc12", "b.txt", "b\n").await;
    lock(&w.d.scen_answers).insert(
        "make checkout".into(),
        fixed(exit(1, &format!("{}\n1 fail", "x".repeat(5000)))),
    );
    land(&w, "sc12").await.unwrap();
    w.hub.idle().await;
    let e = entry_of(&w, "sc12").unwrap();
    assert_eq!(
        (field(&e, "state"), field(&e, "gate")),
        ("red".into(), "scenario: checkout".into())
    );
    assert_eq!(field(&e, "reason").len(), 4000);
    assert!(!w.hub.info().to_string().contains("SECRET STORY"));
    let rec = w.hub.record("sc12").unwrap();
    assert_eq!(
        (
            rec["scenarios"]["total"].clone(),
            rec["scenarios"]["passed"].clone(),
            rec["scenarios"]["score"].clone()
        ),
        (json!(1), json!(0), json!(0))
    );
    assert_eq!(
        (
            rec["scenarios"]["results"][0]["name"].clone(),
            rec["scenarios"]["results"][0]["ok"].clone()
        ),
        (json!("checkout"), json!(false))
    );
    assert_eq!(
        str_at(&rec["scenarios"], "head").map(str::to_string),
        rev_of(&run_tree_dir(&w.repo.path, "sc12", &w.wts), "HEAD").await
    );
    // the fix prompt carries the observation, not the story
    w.hub.fix("sc12", FixHow::default()).await.unwrap();
    assert_eq!(lock(&w.d.fixes).len(), 1);
    w.hub.stop();
    w.hub.flushed().await;
    let again = rehub(&w);
    again.adopt().await;
    assert_eq!(
        again.record("sc12").unwrap()["scenarios"]["results"][0]["name"],
        "checkout"
    );
    again.idle().await;
    w.hub.idle().await;
}

#[tokio::test]
async fn main_moving_under_the_entry_runs_the_scenarios_again_on_the_new_head() {
    let w = world().await;
    add_scenario(&w, "a", Some("make a"), None);
    ready_run(&w, "sc13", "b.txt", "b\n").await;
    let moved = Arc::new(AtomicBool::new(false));
    let repo = w.repo.path.clone();
    lock(&w.d.scen_answers).insert(
        "make a".into(),
        Arc::new(move |_| {
            let moved = moved.clone();
            let repo = repo.clone();
            Box::pin(async move {
                if !moved.swap(true, Ordering::SeqCst) {
                    commit(&repo, "c.txt", "c\n").await;
                }
                Ok(ok(""))
            })
        }),
    );
    land(&w, "sc13").await.unwrap();
    w.hub.idle().await;
    assert_eq!(st(&entry_of(&w, "sc13")), "landed");
    assert_eq!(
        lock(&w.d.scenarios)
            .iter()
            .filter(|c| c.1 == "make a")
            .count(),
        2
    );
}

#[tokio::test]
async fn no_set_runs_no_pass_a_judge_only_set_is_judged_without_a_command() {
    let w = world_with(Opts {
        no_package: true,
        ..Opts::default()
    })
    .await;
    ready_run(&w, "sc14", "b.txt", "b\n").await;
    land(&w, "sc14").await.unwrap();
    w.hub.idle().await;
    let e = entry_of(&w, "sc14").unwrap();
    assert_eq!(
        (field(&e, "state"), e["noGates"].clone()),
        ("landed".into(), json!(true))
    );
    assert!(lock(&w.d.scenarios).is_empty());
    let w2 = world_with(Opts {
        no_package: true,
        ..Opts::default()
    })
    .await;
    add_scenario(
        &w2,
        "j",
        None,
        Some("---\nname: j\nkind: judge\n---\nstory\n"),
    );
    ready_run(&w2, "sc15", "b.txt", "b\n").await;
    land(&w2, "sc15").await.unwrap();
    w2.hub.idle().await;
    let e = entry_of(&w2, "sc15").unwrap();
    assert_eq!(field(&e, "state"), "landed");
    assert!(e.get("noGates").is_none());
    assert!(lock(&w2.d.scenarios).is_empty());
    assert_eq!(lock(&w2.d.judged).len(), 1);
}

#[tokio::test]
async fn a_docs_run_with_scenarios_and_no_gates_joins_on_its_own_and_lands() {
    let w = world_with(Opts {
        no_package: true,
        ..Opts::default()
    })
    .await;
    rules_on(&w, rules()).await;
    add_scenario(&w, "a", Some("make a"), None);
    ready_run(&w, "sc16", "notes.md", "words\n").await;
    w.hub.idle().await;
    let e = entry_of(&w, "sc16").unwrap();
    assert_eq!(
        (e["auto"].clone(), field(&e, "state")),
        (json!(true), "landed".into())
    );
    let lines: Vec<String> = lock(&w.d.scenarios).iter().map(|c| c.1.clone()).collect();
    assert_eq!(lines, ["make a"]);
}

#[tokio::test]
async fn a_broken_canopy_scenarios_json_holds_the_queue_with_its_reason() {
    let w = world().await;
    commit(
        &w.repo.path,
        ".canopy/scenarios.json",
        r#"{"timeout": 5000}"#,
    )
    .await;
    ready_run(&w, "sc17", "b.txt", "b\n").await;
    land(&w, "sc17").await.unwrap();
    w.hub.idle().await;
    let e = entry_of(&w, "sc17").unwrap();
    assert_eq!(field(&e, "state"), "waiting");
    assert!(field(&e, "reason").contains("timeout must be at most 1800 seconds"));
    assert!(!w.hub.unsure());
}

#[tokio::test]
async fn a_runner_that_throws_holds_the_entry_and_nothing_lands() {
    let w = world().await;
    add_scenario(&w, "a", Some("make a"), None);
    ready_run(&w, "sc18", "b.txt", "b\n").await;
    lock(&w.d.scen_answers).insert("make a".into(), scen_answer(|| Err("no worktree".into())));
    land(&w, "sc18").await.unwrap();
    w.hub.idle().await;
    let e = entry_of(&w, "sc18").unwrap();
    assert_eq!(
        (field(&e, "state"), field(&e, "reason")),
        (
            "waiting".into(),
            "scenarios could not run: no worktree".into()
        )
    );
    assert_ne!(
        rev_of(&w.repo.path, "HEAD").await,
        rev_of(&run_tree_dir(&w.repo.path, "sc18", &w.wts), "HEAD").await
    );
}

/* ---------- judge scenarios plan 2 ---------- */

fn judge_story(name: &str, run: Option<&str>) -> String {
    format!(
        "---\nname: {name}\nkind: judge\n{}evidence: b.txt\n---\nSECRET STORY {name}\n",
        run.map(|r| format!("run: {r}\n")).unwrap_or_default()
    )
}

fn last_scenario_pass(w: &World, id: &str) -> Option<Value> {
    lock(&w.d.events)
        .iter()
        .flat_map(|ev| ev["runs"].as_array().cloned().unwrap_or_default())
        .rfind(|r| id_of(r) == id && r.get("scenarios").is_some())
        .map(|r| r["scenarios"].clone())
}

fn events_text(w: &World) -> String {
    Value::Array(lock(&w.d.events).clone()).to_string()
}

#[tokio::test]
async fn a_landed_entry_retains_its_skipped_judge_pass_in_the_final_api_event_and_after_adoption() {
    let w = world_with(Opts {
        no_package: true,
        no_judge: true,
        ..Opts::default()
    })
    .await;
    w.hub.adopt().await;
    add_scenario(&w, "refund", None, Some(&judge_story("refund", None)));
    let run = ready_run(&w, "sj-retained", "b.txt", "b").await;
    land(&w, "sj-retained").await.unwrap();
    w.hub.idle().await;
    let held = entry_of(&w, "sj-retained").unwrap();
    w.hub.land("sj-retained", None, true).await.unwrap();
    w.hub.idle().await;
    w.hub.flushed().await;
    let pass = json!({ "total": 0, "passed": 0, "score": 1, "results": [], "skipped": ["refund"] });
    let check_landed = |info: &Value| {
        assert_eq!(info["runs"], json!([]));
        let e = &info["entries"][0];
        assert_eq!(
            (field(e, "id"), field(e, "state")),
            ("sj-retained".into(), "landed".into())
        );
        for k in ["total", "passed", "score", "results", "skipped"] {
            assert_eq!(e["scenarios"][k], pass[k], "{k}");
        }
    };
    let (_, got) = reply(&w.hub, Method::GET, "/api/landing", None).await;
    check_landed(&got);
    check_landed(lock(&w.d.events).last().unwrap());
    assert_eq!(field(&held, "state"), "judge");
    assert_eq!(held["scenarios"]["total"], json!(1));
    assert_eq!(
        held["scenarios"]["results"][0]["unjudged"],
        json!("no gateway key")
    );
    assert!(w.hub.record("sj-retained").is_none());
    assert!(!Path::new(&field(&run["branch"], "dir")).exists());
    assert!(!events_text(&w).contains("SECRET STORY"));
    assert!(!w.hub.info()["entries"].to_string().contains("SECRET STORY"));
    w.hub.detach();
    let restored = rehub(&w);
    restored.adopt().await;
    restored.idle().await;
    check_landed(&restored.info());
    assert!(!restored.info().to_string().contains("SECRET STORY"));
    restored.detach();
}

#[tokio::test]
async fn a_judged_only_set_counts_as_a_pass_and_can_land_at_its_configured_minimum() {
    let w = world_with(Opts {
        no_package: true,
        ..Opts::default()
    })
    .await;
    commit(&w.repo.path, ".canopy/scenarios.json", r#"{"minimum":0.9}"#).await;
    add_scenario(
        &w,
        "refund",
        None,
        Some(&judge_story("refund", Some("observe"))),
    );
    *lock(&w.d.judge_answer) = json!({ "satisfied": { "choice": "yes", "probabilities": { "yes": 0.9 } }, "evidence": { "probability": 0.8 } });
    lock(&w.d.scen_answers).insert("observe".into(), fixed(exit(7, "refund granted")));
    ready_run(&w, "sj1", "b.txt", "refund implementation").await;
    land(&w, "sj1").await.unwrap();
    w.hub.idle().await;
    let e = entry_of(&w, "sj1").unwrap();
    assert_eq!(field(&e, "state"), "landed");
    assert!(e.get("noGates").is_none());
    let judged = lock(&w.d.judged).clone();
    assert!(judged[0].contains("SECRET STORY refund"));
    assert!(judged[0].contains("refund implementation"));
    let pass = last_scenario_pass(&w, "sj1").unwrap();
    assert_eq!(
        (
            pass["total"].clone(),
            pass["passed"].clone(),
            pass["score"].clone()
        ),
        (json!(1), json!(1), json!(0.9))
    );
    assert!(!events_text(&w).contains("SECRET STORY"));
}

#[tokio::test]
async fn a_missing_judge_holds_through_retry_and_adoption_land_anyway_reruns_commands_only() {
    let w = world_with(Opts {
        no_judge: true,
        ..Opts::default()
    })
    .await;
    w.hub.adopt().await;
    add_scenario(&w, "command", Some("check"), None);
    add_scenario(
        &w,
        "refund",
        None,
        Some(&judge_story("refund", Some("observe"))),
    );
    ready_run(&w, "sj2", "b.txt", "b").await;
    land(&w, "sj2").await.unwrap();
    w.hub.idle().await;
    let held = entry_of(&w, "sj2").unwrap();
    assert_eq!(
        (field(&held, "state"), field(&held, "reason")),
        (
            "judge".into(),
            "scenario refund needs a judge: no gateway key".into()
        )
    );
    w.hub.retry();
    w.hub.idle().await;
    assert_eq!(st(&entry_of(&w, "sj2")), "judge");
    ready_run(&w, "sj3", "c.txt", "c").await;
    land(&w, "sj3").await.unwrap();
    w.hub.idle().await;
    assert_eq!(st(&entry_of(&w, "sj3")), "judge");
    w.hub.flushed().await;
    let restored = rehub(&w);
    restored.adopt().await;
    restored.idle().await;
    let e = restored.info()["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| id_of(e) == "sj2")
        .cloned();
    assert_eq!(st(&e), "judge");
    restored.detach();
    let before = lock(&w.d.scenarios).len();
    let queued = w.hub.land("sj2", None, true).await.unwrap();
    assert_eq!(
        (queued["skipJudge"].clone(), queued["queuedAt"].clone()),
        (json!(true), held["queuedAt"].clone())
    );
    w.hub.idle().await;
    assert_eq!(st(&entry_of(&w, "sj2")), "landed");
    let lines: Vec<String> = lock(&w.d.scenarios)[before..]
        .iter()
        .map(|c| c.1.clone())
        .collect();
    assert_eq!(lines, ["check"]);
    let pass = last_scenario_pass(&w, "sj2").unwrap();
    assert_eq!(
        (
            pass["total"].clone(),
            pass["score"].clone(),
            pass["skipped"].clone()
        ),
        (json!(1), json!(1), json!(["refund"]))
    );
    assert!(!events_text(&w).contains("SECRET STORY"));
    w.hub.detach();
}

#[tokio::test]
async fn minimum_still_applies_when_each_judge_passed_fix_prompts_carry_only_observations() {
    let w = world().await;
    add_scenario(
        &w,
        "refund",
        None,
        Some(&judge_story("refund", Some("observe"))),
    );
    *lock(&w.d.judge_answer) = json!({ "satisfied": { "choice": "yes", "probabilities": { "yes": 0.9 } }, "evidence": { "probability": 0.8 } });
    lock(&w.d.scen_answers).insert("observe".into(), fixed(ok("refund granted")));
    ready_run_with(&w, "sj4", "b.txt", "b", Some("w-score234"), None).await;
    land(&w, "sj4").await.unwrap();
    w.hub.idle().await;
    let e = entry_of(&w, "sj4").unwrap();
    assert_eq!(
        (field(&e, "state"), field(&e, "gate"), field(&e, "reason")),
        (
            "red".into(),
            "satisfaction 0.90 < 1".into(),
            "scenario refund: satisfaction 0.90\nrefund granted".into()
        )
    );
    assert_eq!(
        (
            e["scenarios"]["score"].clone(),
            e["scenarios"]["results"][0]["name"].clone(),
            e["scenarios"]["results"][0]["p"].clone()
        ),
        (json!(0.9), json!("refund"), json!(0.9))
    );
    let p = canopy_core::landing::fix_prompt(&e);
    assert!(p.contains("holdout scenarios scored satisfaction 0.90 < 1"));
    assert!(!p.contains("SECRET STORY"));
    assert!(!events_text(&w).contains("SECRET STORY"));
    assert!(notes(&w).contains(&"w-score234 sent back: satisfaction 0.90 < 1 failed".to_string()));
    assert!(!notes(&w).join("\n").contains("SECRET STORY"));
}

#[tokio::test]
async fn judge_off_permits_drop_land_anyway_and_route_types_are_strictly_checked() {
    let w = world().await;
    commit(&w.repo.path, ".canopy/scenarios.json", r#"{"judge":"off"}"#).await;
    add_scenario(&w, "refund", None, Some(&judge_story("refund", None)));
    ready_run(&w, "sj5", "b.txt", "b").await;
    assert!(
        w.hub
            .land("sj5", None, true)
            .await
            .unwrap_err()
            .message
            .contains("no entry by that id")
    );
    land(&w, "sj5").await.unwrap();
    w.hub.idle().await;
    assert_eq!(st(&entry_of(&w, "sj5")), "judge");
    assert!(lock(&w.d.judged).is_empty());
    assert_eq!(
        reply(
            &w.hub,
            Method::POST,
            "/api/landing/land",
            Some(json!({ "run": "sj5", "skipJudge": "yes" }))
        )
        .await
        .0,
        400
    );
    w.hub.drop_branch("sj5", None).await.unwrap();
    assert!(entry_of(&w, "sj5").is_none());
    assert!(!Path::new(&run_tree_dir(&w.repo.path, "sj5", &w.wts)).exists());
    assert!(
        w.hub
            .land("missing", None, true)
            .await
            .unwrap_err()
            .message
            .contains("no entry by that id")
    );
}

#[tokio::test]
async fn the_servers_judge_is_the_gateway_where_a_key_is_set() {
    use crate::jev::standin::{StandIn, scenario};
    let w = world_with(Opts {
        no_package: true,
        ..Opts::default()
    })
    .await;
    add_scenario(&w, "refund", None, Some(&judge_story("refund", None)));
    let set = read_scenario_set(&w.scen_root, &w.repo.path).await.unwrap();
    let set_dir = set_dir_of(&w.scen_root, &w.repo.path);
    // canopy-server's own deps, as `new_hub` builds them around a gateway
    let pass = |gateway: &StandIn| {
        let (tx, _) = tokio::sync::broadcast::channel(8);
        let scan = Arc::new(tokio::sync::RwLock::new(empty_scan()));
        let deps = ServerDeps::new(scan, tx, Some(gateway.gateway()));
        let (set, set_dir, dir) = (set.clone(), set_dir.clone(), w.repo.path.clone());
        async move {
            let clock = || canopy_core::types::now_ms() as f64;
            run_scenario_set(
                ScenarioPass {
                    dir: &dir,
                    set_dir: &set_dir,
                    set: &set,
                    settings: &ScenarioSettings::default(),
                    run: &RunAllOk,
                    judge: deps.judge(),
                    evidence: None,
                    skip_judge: false,
                    head: "h",
                    now: 1.0,
                    clock: &clock,
                },
                &mut |_, _| {},
            )
            .await
            .unwrap()
        }
    };

    let yes = StandIn::agreeing().await;
    let got = pass(&yes).await;
    assert_eq!(got["passed"], json!(1), "{got}");
    assert_eq!(got["results"][0]["p"], json!(0.9));
    let asked = yes.seen();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].questions(), ["satisfied", "evidence"]);
    let state = asked[0].state();
    assert!(state.contains("SECRET STORY refund"), "{state}");

    let partly = StandIn::start(|_| (200, scenario("partly", 0.9))).await;
    let got = pass(&partly).await;
    assert_eq!(got["passed"], json!(0), "{got}");
    assert_eq!(
        got["results"][0]["why"],
        json!("the judge says what was observed only partly satisfies the story")
    );

    // a gateway that fails is asked three times and leaves the scenario unjudged
    let down = StandIn::start(|_| (503, "busy".into())).await;
    let got = pass(&down).await;
    let unjudged = &got["results"][0]["unjudged"];
    assert_eq!(unjudged, &json!("the judge did not answer"), "{got}");
    assert_eq!(down.seen().len(), 3);
}

/* ---------- best-of-N dry gates ---------- */

#[tokio::test]
async fn runs_setup_gates_and_scenarios_on_the_ready_worktree_then_saves_the_dry_pass() {
    let w = world().await;
    commit(&w.repo.path, ".canopy/gates.json", &json!({ "setup": "bun install", "gates": [{ "name": "lint", "run": "bun run lint" }, { "name": "test", "run": "bun run test" }] }).to_string()).await;
    commit(
        &w.repo.path,
        ".canopy/scenarios.json",
        r#"{"minimum":0.75,"timeout":2}"#,
    )
    .await;
    add_scenario(&w, "checkout", Some("make checkout"), None);
    let run = ready_run(&w, "dry1", "bun.lock", "lock\n").await;
    let main_head = rev_of(&w.repo.path, "HEAD").await;
    w.hub.adopt().await;
    w.hub.idle().await;
    let dry = w.hub.dry_gates("dry1").await.unwrap();
    w.hub.flushed().await;
    let dir = field(&run["branch"], "dir");
    let head = rev_of(&dir, "HEAD").await.unwrap();
    assert_eq!(
        dry,
        json!({ "branch": run["branch"]["name"], "base": run["branch"]["base"], "head": head, "gates": { "ok": true }, "scenarios": { "score": 1, "passed": 1, "total": 1 }, "minimum": 0.75 })
    );
    assert_eq!(
        lock(&w.d.order).clone(),
        [
            "check:bun install",
            "check:bun run lint",
            "check:bun run test",
            "scenario:make checkout"
        ]
    );
    let calls = lock(&w.d.scenarios).clone();
    assert_eq!(
        (
            calls.len(),
            calls[0].0.clone(),
            calls[0].1.clone(),
            calls[0].3
        ),
        (1, dir.clone(), "make checkout".into(), 2000)
    );
    let rec = w.hub.record("dry1").unwrap();
    assert_eq!(field(&rec, "state"), "ready");
    assert_eq!(
        (
            rec["dry"]["head"].clone(),
            rec["dry"]["gates"].clone(),
            rec["dry"]["minimum"].clone()
        ),
        (json!(head), json!({ "ok": true }), json!(0.75))
    );
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(join(&w.dir, "runs/dry1.json")).unwrap())
            .unwrap();
    assert_eq!(saved["dry"]["scenarios"]["score"], json!(1));
    assert_eq!(w.hub.info()["entries"], json!([]));
    assert_eq!(rev_of(&w.repo.path, "HEAD").await, main_head);
    assert_eq!(rev_of(&dir, "HEAD").await, Some(head));
}

#[tokio::test]
async fn setup_failure_is_recorded_red_and_leaves_the_branch_ready() {
    let w = world().await;
    commit(
        &w.repo.path,
        ".canopy/gates.json",
        &json!({ "setup": "bun install", "gates": [{ "name": "test", "run": "bun test" }] })
            .to_string(),
    )
    .await;
    add_scenario(&w, "checkout", Some("make checkout"), None);
    let run = ready_run(&w, "dry2", "bun.lock", "lock\n").await;
    let main_head = rev_of(&w.repo.path, "HEAD").await;
    let dir = field(&run["branch"], "dir");
    let branch_head = rev_of(&dir, "HEAD").await;
    w.hub.idle().await;
    lock(&w.d.answers).insert("bun install".into(), fixed(exit(1, "setup failed")));
    let dry = w.hub.dry_gates("dry2").await.unwrap();
    assert_eq!(
        dry["gates"],
        json!({ "ok": false, "red": "setup", "tail": "setup failed" })
    );
    assert_eq!(checks(&w), ["bun install"]);
    assert!(lock(&w.d.scenarios).is_empty());
    let rec = w.hub.record("dry2").unwrap();
    assert_eq!(
        (field(&rec, "state"), rec["dry"]["gates"]["red"].clone()),
        ("ready".into(), json!("setup"))
    );
    assert!(entry_of(&w, "dry2").is_none());
    assert_eq!(rev_of(&w.repo.path, "HEAD").await, main_head);
    assert_eq!(rev_of(&dir, "HEAD").await, branch_head);
}

#[tokio::test]
async fn a_red_gate_is_recorded_without_landing_or_changing_ready_state() {
    let w = world().await;
    commit(&w.repo.path, ".canopy/gates.json", &json!({ "gates": [{ "name": "lint", "run": "bun run lint" }, { "name": "test", "run": "bun run test" }] }).to_string()).await;
    add_scenario(&w, "checkout", Some("make checkout"), None);
    let run = ready_run(&w, "dry3", "b.txt", "b\n").await;
    let main_head = rev_of(&w.repo.path, "HEAD").await;
    let dir = field(&run["branch"], "dir");
    let branch_head = rev_of(&dir, "HEAD").await;
    w.hub.idle().await;
    lock(&w.d.answers).insert("bun run lint".into(), fixed(exit(2, "lint failed")));
    let dry = w.hub.dry_gates("dry3").await.unwrap();
    assert_eq!(
        dry["gates"],
        json!({ "ok": false, "red": "lint", "tail": "lint failed" })
    );
    assert_eq!(checks(&w), ["bun run lint"]);
    assert!(lock(&w.d.scenarios).is_empty());
    let rec = w.hub.record("dry3").unwrap();
    assert_eq!(
        (field(&rec, "state"), rec["dry"]["gates"]["red"].clone()),
        ("ready".into(), json!("lint"))
    );
    assert!(entry_of(&w, "dry3").is_none());
    assert_eq!(rev_of(&w.repo.path, "HEAD").await, main_head);
    assert_eq!(rev_of(&dir, "HEAD").await, branch_head);
}

#[tokio::test]
async fn scenario_score_below_minimum_is_saved_even_when_every_judge_passed() {
    let w = world_with(Opts {
        evidence: true,
        ..Opts::default()
    })
    .await;
    commit(
        &w.repo.path,
        ".canopy/scenarios.json",
        r#"{"minimum":0.9,"timeout":3}"#,
    )
    .await;
    add_scenario(&w, "refund-a", None, Some(&judge_story("refund-a", None)));
    add_scenario(&w, "refund-b", None, Some(&judge_story("refund-b", None)));
    *lock(&w.d.judge_answer) = json!({ "satisfied": { "choice": "yes", "probabilities": { "yes": 0.8 } }, "evidence": { "probability": 0.8 } });
    let run = ready_run(&w, "dry4", "b.txt", "refund implementation\n").await;
    w.hub.idle().await;
    let dry = w.hub.dry_gates("dry4").await.unwrap();
    assert_eq!(
        (
            dry["gates"].clone(),
            dry["scenarios"].clone(),
            dry["minimum"].clone()
        ),
        (
            json!({ "ok": true }),
            json!({ "score": 0.8, "passed": 2, "total": 2 }),
            json!(0.9)
        )
    );
    let rec = w.hub.record("dry4").unwrap();
    let results = rec["dry"]["scenarios"]["results"].as_array().unwrap();
    assert_eq!(
        results
            .iter()
            .map(|r| (r["ok"].clone(), r["p"].clone()))
            .collect::<Vec<_>>(),
        vec![(json!(true), json!(0.8)), (json!(true), json!(0.8))]
    );
    let dir = field(&run["branch"], "dir");
    assert_eq!(
        lock(&w.d.evidence).clone(),
        vec![
            (dir.clone(), vec!["b.txt".to_string()]),
            (dir, vec!["b.txt".to_string()])
        ]
    );
    let judged = lock(&w.d.judged).clone();
    assert_eq!(judged.len(), 2);
    assert!(judged[0].contains("SECRET STORY refund-a"));
    assert!(judged[0].contains("observed b.txt"));
    assert!(!w.hub.info().to_string().contains("SECRET STORY"));
    assert!(!events_text(&w).contains("SECRET STORY"));
}

#[tokio::test]
async fn an_absent_scenario_set_has_no_scenario_score_and_does_not_run_setup_without_a_changed_lockfile()
 {
    let w = world().await;
    commit(
        &w.repo.path,
        ".canopy/gates.json",
        &json!({ "setup": "bun install", "gates": [{ "name": "test", "run": "bun test" }] })
            .to_string(),
    )
    .await;
    ready_run(&w, "dry5", "b.txt", "b\n").await;
    w.hub.idle().await;
    let dry = w.hub.dry_gates("dry5").await.unwrap();
    assert_eq!(
        (dry["gates"].clone(), dry["minimum"].clone()),
        (json!({ "ok": true }), json!(1))
    );
    assert!(dry.get("scenarios").is_none());
    assert_eq!(checks(&w), ["bun test"]);
    assert!(lock(&w.d.scenarios).is_empty());
    let rec = w.hub.record("dry5").unwrap();
    assert_eq!(
        (rec["dry"]["gates"].clone(), rec["dry"]["minimum"].clone()),
        (json!({ "ok": true }), json!(1))
    );
}

#[tokio::test]
async fn a_failed_command_scenario_stays_ineligible_at_a_permissive_minimum() {
    let w = world().await;
    commit(&w.repo.path, ".canopy/scenarios.json", r#"{"minimum":0.5}"#).await;
    add_scenario(&w, "a-pass", Some("first passes"), None);
    add_scenario(&w, "b-red", Some("second fails"), None);
    lock(&w.d.scen_answers).insert("first passes".into(), fixed(ok("passed")));
    lock(&w.d.scen_answers).insert("second fails".into(), fixed(exit(1, "command failed")));
    let run = ready_run(&w, "dry6", "b.txt", "b\n").await;
    let dir = field(&run["branch"], "dir");
    let branch_head = rev_of(&dir, "HEAD").await;
    w.hub.idle().await;
    let dry = w.hub.dry_gates("dry6").await.unwrap();
    assert_eq!(
        dry["gates"],
        json!({ "ok": false, "red": "scenario: b-red", "tail": "command failed" })
    );
    assert_eq!(
        (dry["scenarios"].clone(), dry["minimum"].clone()),
        (json!({ "score": 0.5, "passed": 1, "total": 2 }), json!(0.5))
    );
    let rec = w.hub.record("dry6").unwrap();
    assert_eq!(
        (
            field(&rec, "state"),
            rec["dry"]["scenarios"]["score"].clone()
        ),
        ("ready".into(), json!(0.5))
    );
    assert!(entry_of(&w, "dry6").is_none());
    assert_eq!(rev_of(&dir, "HEAD").await, branch_head);
}

#[tokio::test]
async fn an_unjudged_scenario_stays_ineligible_when_the_minimum_is_zero() {
    let w = world_with(Opts {
        no_judge: true,
        ..Opts::default()
    })
    .await;
    commit(&w.repo.path, ".canopy/scenarios.json", r#"{"minimum":0}"#).await;
    add_scenario(&w, "refund", None, Some(&judge_story("refund", None)));
    let run = ready_run(&w, "dry7", "b.txt", "b\n").await;
    let dir = field(&run["branch"], "dir");
    let branch_head = rev_of(&dir, "HEAD").await;
    w.hub.idle().await;
    let dry = w.hub.dry_gates("dry7").await.unwrap();
    assert_eq!(
        dry["gates"],
        json!({ "ok": false, "red": "scenario: refund", "tail": "no gateway key" })
    );
    assert_eq!(
        (dry["scenarios"].clone(), dry["minimum"].clone()),
        (json!({ "score": 0, "passed": 0, "total": 1 }), json!(0))
    );
    assert_eq!(
        w.hub.record("dry7").unwrap()["dry"]["scenarios"]["results"][0]["unjudged"],
        "no gateway key"
    );
    assert!(!w.hub.info().to_string().contains("SECRET STORY"));
    assert!(!events_text(&w).contains("SECRET STORY"));
    assert!(entry_of(&w, "dry7").is_none());
    assert_eq!(rev_of(&dir, "HEAD").await, branch_head);
}

#[tokio::test]
async fn a_known_partial_judgment_can_win_when_its_mean_meets_the_minimum() {
    let w = world().await;
    commit(&w.repo.path, ".canopy/scenarios.json", r#"{"minimum":0.5}"#).await;
    add_scenario(&w, "refund", None, Some(&judge_story("refund", None)));
    *lock(&w.d.judge_answer) = json!({ "satisfied": { "choice": "partly", "probabilities": { "yes": 0.6 } }, "evidence": { "probability": 0.8 } });
    ready_run(&w, "dry8", "b.txt", "b\n").await;
    w.hub.idle().await;
    let dry = w.hub.dry_gates("dry8").await.unwrap();
    assert_eq!(
        (
            dry["gates"].clone(),
            dry["scenarios"].clone(),
            dry["minimum"].clone()
        ),
        (
            json!({ "ok": true }),
            json!({ "score": 0.6, "passed": 0, "total": 1 }),
            json!(0.5)
        )
    );
    let r = &w.hub.record("dry8").unwrap()["dry"]["scenarios"]["results"][0];
    assert_eq!(
        (r["ok"].clone(), r["p"].clone()),
        (json!(false), json!(0.6))
    );
}

/* ---------- best-of-N ---------- */

#[tokio::test]
async fn a_group_drop_records_a_held_style_quiet_line_while_normal_drops_stay_quiet() {
    let w = world().await;
    w.hub.adopt().await;
    let loser = ready_run(&w, "not-picked", "loser.txt", "loser").await;
    w.hub.idle().await;
    w.hub
        .drop_branch(&id_of(&loser), Some("another member won"))
        .await
        .unwrap();
    let n = notices(&w);
    assert_eq!(n.len(), 1);
    assert_eq!(
        (
            field(&n[0], "kind"),
            field(&n[0], "entry"),
            field(&n[0], "why")
        ),
        (
            "held".into(),
            "not-picked".into(),
            "not picked: run/x-not-picked, another member won".into()
        )
    );
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(join(&w.dir, "notices.json")).unwrap())
            .unwrap();
    assert_eq!(saved, Value::Array(n));
    let normal = ready_run(&w, "normal-drop", "normal.txt", "normal").await;
    w.hub.idle().await;
    w.hub.drop_branch(&id_of(&normal), None).await.unwrap();
    assert_eq!(notices(&w).len(), 1);
}

#[tokio::test]
async fn even_an_auto_sorted_pr_marked_member_stays_ready_without_opening_or_queueing() {
    let w = world().await;
    w.hub.adopt().await;
    commit(
        &w.repo.path,
        ".canopy/review.json",
        &json!({ "autoLand": ["docs"], "approve": [] }).to_string(),
    )
    .await;
    let base = rev_of(&w.repo.path, "main").await.unwrap();
    let origin = "group-member";
    let name = format!("run/{origin}");
    let dir = run_tree_dir(&w.repo.path, origin, &w.wts);
    add_run_tree(&w.repo.path, &dir, &name, &base)
        .await
        .unwrap();
    commit(&dir, "member.md", "some documentation\n").await;
    let b = Branch {
        name,
        target: "main".into(),
        base,
        dir,
        origin: origin.into(),
        group: Some("g-a1b2c3d4".into()),
        open_pr: true,
        ..Branch::default()
    };
    let mut run = fake_run(&w.repo.id, &b, "ready");
    run["group"] = json!("g-a1b2c3d4");
    w.hub.on_run(&run).await;
    w.hub.idle().await;
    let rec = w.hub.record(origin).unwrap();
    assert_eq!(
        (
            field(&rec, "state"),
            field(&rec, "group"),
            rec["review"]["verdict"].clone()
        ),
        ("ready".into(), "g-a1b2c3d4".into(), json!("auto"))
    );
    assert_eq!(w.hub.info()["entries"], json!([]));
    assert!(lock(&w.d.opened).is_empty());
}

#[tokio::test]
async fn bulk_landing_default_denies_grouped_records_without_selection_facts_preserving_individual_land()
 {
    let w = world().await;
    ready_run_with(
        &w,
        "bulk-group",
        "group.md",
        "group\n",
        None,
        Some("g-missing"),
    )
    .await;
    ready_run(&w, "bulk-single", "single.md", "single\n").await;
    w.hub.idle().await;
    w.hub.stop();
    let got = w.hub.land_all(&w.repo.id).await;
    assert_eq!(got["queued"], json!(["bulk-single"]));
    assert_eq!(got["skipped"][0]["id"], json!("bulk-group"));
    assert_eq!(id_of(&land(&w, "bulk-group").await.unwrap()), "bulk-group");
}

#[tokio::test]
async fn bulk_group_winner_selection_is_rechecked_after_sorting_and_approval_stays_mandatory() {
    let checks_n = Arc::new(AtomicUsize::new(0));
    let c2 = checks_n.clone();
    let w = world_with(Opts {
        group_bulk: Some(Box::new(move |_| c2.fetch_add(1, Ordering::SeqCst) == 0)),
        ..Opts::default()
    })
    .await;
    ready_run_with(&w, "bulk-race", "race.md", "race\n", None, Some("g-race")).await;
    w.hub.idle().await;
    w.hub.stop();
    assert_eq!(w.hub.land_all(&w.repo.id).await["queued"], json!([]));
    assert!(checks_n.load(Ordering::SeqCst) >= 2);
    let approved = world_with(Opts {
        group_bulk: Some(Box::new(|_| true)),
        ..Opts::default()
    })
    .await;
    rules_on(&approved, rules()).await;
    ready_run_with(
        &approved,
        "bulk-approve",
        "secret/k.txt",
        "k\n",
        None,
        Some("g-picked"),
    )
    .await;
    approved.hub.idle().await;
    approved.hub.stop();
    assert_eq!(
        approved.hub.land_all(&approved.repo.id).await,
        json!({ "queued": [], "skipped": [{ "id": "bulk-approve", "branch": "run/x-bulk-approve", "why": "needs your approval: 1 sensitive file" }] })
    );
}

/* ---------- orphans, tasks and side questions ---------- */

async fn orphan_removal_refuses_a_cached_branch_after(change: &str) {
    let w = world().await;
    let dir = run_tree_dir(&w.repo.path, &format!("changed-{change}"), &w.wts);
    add_run_tree(&w.repo.path, &dir, "run/old-orphan", "main")
        .await
        .unwrap();
    let tip = rev_of(&w.repo.path, "refs/heads/run/old-orphan").await;
    w.hub.adopt().await;
    if change == "switch" {
        sh(&dir, &["checkout", "-q", "-b", "run/new-orphan"]).await;
    } else {
        sh(&dir, &["checkout", "-q", "--detach"]).await;
    }
    assert!(
        w.hub
            .orphan(&dir, "remove", None)
            .await
            .unwrap_err()
            .message
            .contains("branch")
    );
    assert!(Path::new(&dir).exists());
    assert_eq!(rev_of(&w.repo.path, "refs/heads/run/old-orphan").await, tip);
    w.hub.stop();
}

#[tokio::test]
async fn orphan_removal_refuses_a_cached_branch_after_switch() {
    orphan_removal_refuses_a_cached_branch_after("switch").await;
}

#[tokio::test]
async fn orphan_removal_refuses_a_cached_branch_after_detach() {
    orphan_removal_refuses_a_cached_branch_after("detach").await;
}

#[tokio::test]
async fn orphan_removal_rechecks_the_callers_ownership_after_reading_the_live_branch() {
    let w = world().await;
    let dir = run_tree_dir(&w.repo.path, "guard-orphan", &w.wts);
    add_run_tree(&w.repo.path, &dir, "run/guard-orphan", "main")
        .await
        .unwrap();
    w.hub.adopt().await;
    let n = AtomicUsize::new(0);
    let guard = || {
        if n.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
            Err("ownership revoked".to_string())
        } else {
            Ok(())
        }
    };
    assert_eq!(
        w.hub
            .orphan(&dir, "remove", Some(&guard))
            .await
            .unwrap_err()
            .message,
        "ownership revoked"
    );
    assert!(Path::new(&dir).exists());
    assert!(
        rev_of(&w.repo.path, "refs/heads/run/guard-orphan")
            .await
            .is_some()
    );
    assert!(
        w.hub.info()["orphans"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| field(o, "dir") == dir)
    );
    w.hub.stop();
}

#[tokio::test]
async fn a_land_and_a_drop_tell_the_pool_which_repo_lost_a_worktree() {
    let w = world().await;
    ready_run(&w, "wt1", "b.txt", "b\n").await;
    land(&w, "wt1").await.unwrap();
    w.hub.idle().await;
    assert_eq!(st(&entry_of(&w, "wt1")), "landed");
    assert_eq!(
        lock(&w.d.tree_removed).clone(),
        std::slice::from_ref(&w.repo.path)
    );
    ready_run(&w, "wt2", "c.txt", "c\n").await;
    w.hub.idle().await;
    w.hub.drop_branch("wt2", None).await.unwrap();
    assert_eq!(
        lock(&w.d.tree_removed).clone(),
        [w.repo.path.clone(), w.repo.path.clone()]
    );
}

#[tokio::test]
async fn a_land_and_a_drop_end_what_runs_in_the_worktree_before_the_folder_goes_and_tell_the_work_item()
 {
    let w = world().await;
    *lock(&w.d.stop_lines) = vec!["stopped dev".into()];
    ready_run_with(&w, "st1", "b.txt", "b\n", Some("item1"), None).await;
    land(&w, "st1").await.unwrap();
    w.hub.idle().await;
    assert_eq!(st(&entry_of(&w, "st1")), "landed");
    let landed = run_tree_dir(&w.repo.path, "st1", &w.wts);
    assert_eq!(lock(&w.d.stopped).clone(), vec![(landed.clone(), true)]);
    assert!(!Path::new(&landed).exists());
    assert!(notes(&w).contains(&"item1 stopped dev".to_string()));
    ready_run_with(&w, "st2", "c.txt", "c\n", Some("item2"), None).await;
    w.hub.idle().await;
    w.hub.drop_branch("st2", None).await.unwrap();
    let dropped = run_tree_dir(&w.repo.path, "st2", &w.wts);
    assert_eq!(
        lock(&w.d.stopped).last().cloned(),
        Some((dropped.clone(), true))
    );
    assert!(!Path::new(&dropped).exists());
    assert!(notes(&w).contains(&"item2 stopped dev".to_string()));
}

#[tokio::test]
async fn a_stop_that_fails_undoes_no_landing_the_branch_stays_landed_and_a_busy_worktree_is_kept() {
    let w = world().await;
    ready_run_with(&w, "st3", "b.txt", "b\n", Some("item3"), None).await;
    let dir = run_tree_dir(&w.repo.path, "st3", &w.wts);
    w.d.stop_fails.store(true, Ordering::SeqCst);
    lock(&w.d.busy).insert(dir.clone());
    land(&w, "st3").await.unwrap();
    w.hub.idle().await;
    assert_eq!(st(&entry_of(&w, "st3")), "landed");
    assert!(Path::new(&dir).exists());
    assert!(lock(&w.d.tree_removed).is_empty());
    assert!(
        notes(&w)
            .contains(&"item3 could not stop what runs in the worktree: tmux said no".to_string())
    );
    assert!(notes(&w).contains(&format!(
        "item3 a task still runs in {dir}, so the worktree was kept"
    )));
}

#[tokio::test]
async fn a_landed_worktree_stays_while_a_side_question_works_in_it_and_goes_when_the_last_one_ends_fr_077()
 {
    let w = world().await;
    ready_run_with(&w, "sq1", "b.txt", "b\n", Some("item1"), None).await;
    let dir = run_tree_dir(&w.repo.path, "sq1", &w.wts);
    lock(&w.d.sides).insert(dir.clone(), 2);
    land(&w, "sq1").await.unwrap();
    w.hub.idle().await;
    assert_eq!(st(&entry_of(&w, "sq1")), "landed");
    assert!(Path::new(&dir).exists());
    assert!(lock(&w.d.tree_removed).is_empty());
    assert!(
        notes(&w).contains(
            &"item1 a side question still works in the worktree, so it goes when that chat ends"
                .to_string()
        )
    );
    let side = |status: &str| {
        let b = Branch {
            name: "x".into(),
            target: "main".into(),
            base: "x".into(),
            dir: dir.clone(),
            origin: "side1".into(),
            ..Branch::default()
        };
        let mut r = fake_run(&w.repo.id, &b, "ready");
        let o = r.as_object_mut().unwrap();
        o.shift_remove("branch");
        r["chat"] = json!(true);
        r["action"] = json!("chat");
        r["status"] = json!(status);
        r["sideOf"] = json!({ "run": "sq1", "title": "work sq1" });
        r
    };
    // one of the two ends: the other still works there
    lock(&w.d.sides).insert(dir.clone(), 1);
    w.hub.on_run(&side("stopped")).await;
    w.hub.idle().await;
    assert!(Path::new(&dir).exists());
    // a turn of the last one is no end
    w.hub.on_run(&side("working")).await;
    w.hub.idle().await;
    assert!(Path::new(&dir).exists());
    lock(&w.d.sides).insert(dir.clone(), 0);
    w.hub.on_run(&side("stopped")).await;
    w.hub.idle().await;
    assert!(!Path::new(&dir).exists());
    assert_eq!(
        lock(&w.d.tree_removed).clone(),
        std::slice::from_ref(&w.repo.path)
    );
}

#[tokio::test]
async fn a_drop_is_refused_while_a_task_still_runs_in_the_worktree() {
    let w = world().await;
    ready_run(&w, "st4", "b.txt", "b\n").await;
    w.hub.idle().await;
    let dir = run_tree_dir(&w.repo.path, "st4", &w.wts);
    lock(&w.d.busy).insert(dir.clone());
    assert!(
        w.hub
            .drop_branch("st4", None)
            .await
            .unwrap_err()
            .message
            .contains("a task still runs in that worktree")
    );
    assert!(Path::new(&dir).exists());
    lock(&w.d.busy).clear();
    w.hub.drop_branch("st4", None).await.unwrap();
    assert!(!Path::new(&dir).exists());
}

#[tokio::test]
async fn removing_an_orphan_ends_what_runs_in_it_first() {
    let w = world().await;
    let dir = run_tree_dir(&w.repo.path, "task-orphan", &w.wts);
    add_run_tree(&w.repo.path, &dir, "run/task-orphan", "main")
        .await
        .unwrap();
    w.hub.adopt().await;
    lock(&w.d.busy).insert(dir.clone());
    assert!(
        w.hub
            .orphan(&dir, "remove", None)
            .await
            .unwrap_err()
            .message
            .contains("a task still runs")
    );
    assert!(Path::new(&dir).exists());
    lock(&w.d.busy).clear();
    w.hub.orphan(&dir, "remove", None).await.unwrap();
    assert_eq!(
        lock(&w.d.stopped).last().cloned(),
        Some((dir.clone(), true))
    );
    assert!(!Path::new(&dir).exists());
}

#[tokio::test]
async fn removing_an_orphan_tells_the_pool_which_repo_lost_a_worktree() {
    let w = world().await;
    let dir = run_tree_dir(&w.repo.path, "pool-orphan", &w.wts);
    add_run_tree(&w.repo.path, &dir, "run/pool-orphan", "main")
        .await
        .unwrap();
    w.hub.adopt().await;
    assert!(
        w.hub.info()["orphans"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| field(o, "dir") == dir)
    );
    w.hub.orphan(&dir, "remove", None).await.unwrap();
    let top = sh(&w.repo.path, &["rev-parse", "--show-toplevel"]).await;
    assert_eq!(lock(&w.d.tree_removed).clone(), [top]);
    assert!(!Path::new(&dir).exists());
}

#[tokio::test]
async fn record_adoption_makes_hints_available_and_defers_observed_run_effects_until_activation() {
    let w = world_with(Opts {
        sort_with: Some(json!({ "verdict": "land", "why": "review", "files": [], "base": "abc", "head": "def", "at": 1 })),
        ..Opts::default()
    })
    .await;
    let record = json!({ "id": "paused-origin", "runId": "paused-run", "repoId": w.repo.id, "repoPath": w.repo.path, "branch": "run/paused", "target": "main", "base": "abc", "dir": w.repo.path, "note": "recovery hint", "verb": "Build", "harness": "claude", "state": "ready", "startedAt": 1, "openPr": true });
    let queue = json!({ "id": "paused-origin", "repoId": w.repo.id, "repoPath": w.repo.path, "branch": "run/paused", "target": "main", "dir": w.repo.path, "note": "queue", "state": "queued", "tries": 0, "queuedAt": 1, "updatedAt": 1 });
    std::fs::create_dir_all(join(&w.dir, "runs")).unwrap();
    std::fs::create_dir_all(join(&w.dir, "queue")).unwrap();
    std::fs::write(join(&w.dir, "runs/paused-origin.json"), record.to_string()).unwrap();
    let mut stopped = record.clone();
    stopped["id"] = json!("stopped-origin");
    stopped["runId"] = json!("stopped-run");
    stopped["state"] = json!("working");
    stopped.as_object_mut().unwrap().shift_remove("openPr");
    std::fs::write(
        join(&w.dir, "runs/stopped-origin.json"),
        stopped.to_string(),
    )
    .unwrap();
    std::fs::write(
        join(&w.dir, "queue/paused.json"),
        json!([queue]).to_string(),
    )
    .unwrap();
    w.hub.adopt_records().await;
    assert_eq!(
        field(&w.hub.record("paused-run").unwrap(), "note"),
        "recovery hint"
    );
    // the restored run can report before ordinary adoption activates work
    let b = Branch {
        name: "run/new".into(),
        target: "main".into(),
        base: "abc".into(),
        dir: w.repo.path.clone(),
        origin: "new-origin".into(),
        open_pr: true,
        ..Branch::default()
    };
    w.hub.on_run(&fake_run(&w.repo.id, &b, "ready")).await;
    w.hub.republish();
    w.hub.kick(&w.repo.id);
    w.hub.idle().await;
    assert_eq!(w.d.sorts.load(Ordering::SeqCst), 0);
    assert!(lock(&w.d.opened).is_empty());
    assert!(checks(&w).is_empty());
    assert_eq!(field(&w.hub.info()["entries"][0], "state"), "queued");
    let whole = |w: &World| {
        w.hub.info()["runs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| id_of(r) == "stopped-origin")
            .and_then(|r| r.get("whole").cloned())
    };
    assert_eq!(whole(&w), None);
    // keep this test's existing queue paused, while activation replays new observations
    w.hub.stop();
    w.hub.adopt().await;
    w.hub.idle().await;
    assert_eq!(lock(&w.d.opened).clone(), ["new-origin"]);
    assert_eq!(w.d.sorts.load(Ordering::SeqCst), 2);
    assert!(checks(&w).is_empty());
    assert!(whole(&w).is_some());
    w.hub.flushed().await;
}

/* ---------- canopy-server's side ---------- */

#[test]
fn canopy_server_keeps_the_records_unless_another_canopy_holds_the_lock_or_a_record_will_not_hold()
{
    let t = tempfile::tempdir().unwrap();
    let c = t.path().to_str().unwrap().to_string();
    let put = |rel: &str, text: &str| {
        let p = join(&c, rel);
        std::fs::create_dir_all(dirname(&p)).unwrap();
        std::fs::write(p, text).unwrap();
    };
    assert_eq!(not_kept_why(&c), None);
    put("landing/runs/r.json", r#"{"id":"r","state":"ready"}"#);
    put("landing/queue/q.json", r#"[{"id":"r","state":"red"}]"#);
    put("landing/notices.json", r#"[{"id":"n","at":1}]"#);
    assert_eq!(not_kept_why(&c), None);
    let alone = |rel: &str, text: &str| {
        let u = tempfile::tempdir().unwrap();
        let cu = u.path().to_str().unwrap().to_string();
        let p = join(&cu, rel);
        std::fs::create_dir_all(dirname(&p)).unwrap();
        std::fs::write(p, text).unwrap();
        not_kept_why(&cu)
    };
    // another canopy's lock, or a record working the queue would write back
    // without what serde could not hold
    for (rel, text) in [
        ("flows/owner.lock", "{}"),
        (
            "landing/groups/g-12345678.json",
            r#"{"id":"g-12345678","note":"\ud800"}"#,
        ),
        ("prs/p.json", r#"{"id":"p","title":"\ud800"}"#),
        ("landing/runs/u.json", r#"{"id":"u","note":"\ud800"}"#),
        ("landing/queue/u.json", r#"[{"id":"u","at":1e999}]"#),
    ] {
        assert!(alone(rel, text).is_some(), "{rel}");
    }
    // a flow record or a notices file that will not read stops nothing
    for (rel, text) in [("flows/g.json", "{"), ("landing/notices.json", "[")] {
        assert_eq!(alone(rel, text), None, "{rel}");
    }
    put("landing/runs/p.json", r#"{"id":"p","openPr":true}"#);
    // the work ledger and the governor's wake run here: a branch with a
    // work item and a fix waiting on capacity leave the queue to this server
    put("landing/runs/w.json", r#"{"id":"w","work":"w-test2345"}"#);
    put(
        "landing/queue/z.json",
        r#"[{"id":"z","waiting":"waiting for capacity"}]"#,
    );
    // an empty push list, a queued trigger event (which starts here as
    // there), a flow in a checkout and one on a branch (both canopy-server's
    // own, handing their branches over here) leave the queue alone
    put(
        "flows/c.json",
        r#"{"flow":{"id":"abcdef02","repoId":"app"}}"#,
    );
    put(
        "flows/b.json",
        r#"{"flow":{"id":"abcdef03","repoId":"app","branch":{"origin":"x2"}}}"#,
    );
    // a flow with a loadout on a branch comes back here as any other does
    put(
        "flows/f.json",
        r#"{"flow":{"id":"abcdef01","branch":{"origin":"x1"},"equip":{}}}"#,
    );
    put("push/subscriptions.json", r#"[{"endpoint":"x"}]"#);
    put(
        "triggers/events.json",
        r#"{"events":[{"id":"e","key":"k","status":"queued"}]}"#,
    );
    assert_eq!(not_kept_why(&c), None);
}

/* ---------- a follow-up on a branch (landing-run.test.ts) ---------- */

#[tokio::test]
async fn an_unknown_branch_is_a_404_and_a_body_without_an_id_or_with_a_note_not_text_is_a_400() {
    let w = world().await;
    let post = |body: Value| reply(&w.hub, Method::POST, "/api/landing/followup", Some(body));
    assert_eq!(
        post(json!({ "id": "nope", "note": "x" })).await,
        (
            404,
            json!({ "error": "canopy holds no branch nope; it was dropped or never ran" })
        )
    );
    assert_eq!(
        post(json!({ "note": "x" })).await,
        (400, json!({ "error": "id is required" }))
    );
    assert_eq!(
        post(json!({ "id": "nope", "note": 3 })).await,
        (400, json!({ "error": "note must be text" }))
    );
}

#[tokio::test]
async fn a_branch_in_the_landing_queue_answers_409_and_starts_nothing() {
    let w = world().await;
    ready_run(&w, "fu1", "b.txt", "b\n").await;
    ready_run(&w, "fu2", "a.txt", "one\nX\nthree\n").await;
    w.hub.idle().await;
    let post = |body: Value| reply(&w.hub, Method::POST, "/api/landing/followup", Some(body));
    // a branch outside the queue takes one: that starts a run, which these
    // deps leave to the trait's default, 501 (branches/tests.rs starts it)
    assert_eq!(
        post(json!({ "id": "fu1", "note": "carry on" })).await.0,
        501
    );
    // the main checkout off its target holds the entry in the queue, waiting
    sh(&w.repo.path, &["checkout", "-q", "-b", "aside"]).await;
    land(&w, "fu1").await.unwrap();
    w.hub.idle().await;
    assert_eq!(
        post(json!({ "id": "fu1", "note": "one more thing" })).await,
        (
            409,
            json!({ "error": "it is in the landing queue (waiting); wait for it, or drop it from the queue first" })
        )
    );
    assert!(lock(&w.d.fixes).is_empty());
    sh(&w.repo.path, &["checkout", "-q", "main"]).await;
    w.hub.stop();
    land(&w, "fu2").await.unwrap();
    assert_eq!(
        post(json!({ "id": "fu2" })).await,
        (
            409,
            json!({ "error": "it is in the landing queue (queued); wait for it, or drop it from the queue first" })
        )
    );
    // fix it past its refusals starts a run too
    lock(&w.d.answers).insert("bun run lint".into(), fixed(exit(1, "no")));
    w.hub.start();
    w.hub.kick(&w.repo.id);
    w.hub.idle().await;
    w.hub.stop();
    assert_eq!(
        post(json!({ "id": "fu2" })).await,
        (
            409,
            json!({ "error": "it was sent back (red); fix it from the landing queue instead" })
        )
    );
}

#[tokio::test]
async fn a_frame_carries_the_info_with_its_groups() {
    let (tx, mut rx) = tokio::sync::broadcast::channel(8);
    let d = ServerDeps::new(Arc::new(tokio::sync::RwLock::new(empty_scan())), tx, None);
    d.broadcast(
        json!({ "runs": [], "entries": [], "orphans": [], "notices": [], "collisions": [] }),
    );
    assert_eq!(
        rx.recv().await.unwrap(),
        r#"{"type":"landing","landing":{"runs":[],"entries":[],"orphans":[],"notices":[],"collisions":[],"groups":[]}}"#
    );
    assert!(d.judge().is_none());
    let (tx, _) = tokio::sync::broadcast::channel(8);
    // a gateway from a test's environment asks an address nothing listens on
    let jev: Arc<dyn ScenarioJudge> = crate::jev::Gateway::from_env();
    let scan = Arc::new(tokio::sync::RwLock::new(empty_scan()));
    let keyed = ServerDeps::new(scan, tx, Some(jev));
    assert!(keyed.judge().is_some());
    // with no server behind it, a fix is refused as the server stopping
    let fix = keyed
        .start_fix(&json!({}), &json!({}), FixHow::default())
        .await
        .unwrap_err();
    assert_eq!(fix.status, 503);
}

#[tokio::test]
async fn a_gate_runs_in_its_worktree_without_canopys_settings() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().to_str().unwrap();
    let r = run_gate(dir, "pwd; echo \"${CANOPY_CONFIG_DIR:-unset}\"; exit 3").await;
    assert_eq!(r.exit, Some(3));
    let lines: Vec<&str> = r.output.lines().collect();
    assert_eq!(
        std::fs::canonicalize(lines[0]).unwrap(),
        std::fs::canonicalize(dir).unwrap()
    );
    assert_eq!(lines[1], "unset");
}

fn empty_scan() -> canopy_core::types::ScanResult {
    canopy_core::types::ScanResult {
        root: String::new(),
        sources: vec![],
        repos: vec![],
        scanned_at: 0,
        backend: Value::Null,
    }
}
