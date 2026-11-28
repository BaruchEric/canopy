//! The TypeScript test's harness: `FakeRunner`, `setup()` and the
//! workflows and repos its cases share.

use super::super::*;
use crate::agent::default_agent;
use crate::types::{RepoFile, RepoStatus};
use crate::workflow::{WorkflowMeta, parse_workflow};
use std::sync::MutexGuard;

pub fn wf(text: &str) -> Value {
    let e = parse_workflow(
        text,
        &WorkflowMeta {
            name: "t".into(),
            source: "bundled".into(),
            file: "/t.md".into(),
        },
    );
    assert_eq!(e["ok"], true, "{}", e["error"]);
    e["workflow"].clone()
}

pub const TWO: &str = "---\nname: two\nverb: do two\nblurb: b\nexpects-change: true\n---\n\n## First\ngate: ask\n\nDo the first.\n\n## Second\n\nDo the second.\n";

pub fn two() -> Value {
    wf(TWO)
}

pub fn repo() -> Repo {
    Repo {
        id: "r".into(),
        name: "r".into(),
        path: "/tmp/r".into(),
        group: String::new(),
        source: "root".into(),
        status: None,
        ..Repo::default()
    }
}

pub fn seed() -> Repo {
    Repo {
        id: "_incubator/coin".into(),
        name: "coin".into(),
        path: "/tmp/_incubator/coin".into(),
        ..repo()
    }
}

pub fn status(ahead: i64, upstream: Option<&str>, files: Vec<RepoFile>) -> RepoStatus {
    RepoStatus {
        branch: "main".into(),
        upstream: upstream.map(String::from),
        ahead,
        behind: 0,
        files,
        last_commit: None,
        user: None,
        tip: None,
        elsewhere: None,
        lines: None,
    }
}

pub fn file(path: &str) -> RepoFile {
    RepoFile {
        path: path.into(),
        orig: None,
        index: "M".into(),
        worktree: " ".into(),
        untracked: false,
        conflicted: false,
        mtime: None,
    }
}

pub fn dflt() -> StepAgent {
    fixed_agent(default_agent())
}

/// `Date.UTC(2026, 9, 26, 12)`
pub fn noon() -> i64 {
    "2026-10-26T12:00:00Z"
        .parse::<jiff::Timestamp>()
        .unwrap()
        .as_millisecond()
}

/// A stand-in for capacity.rs's `limited_words` (the capacity port's, with
/// its own tests): the two texts these cases end runs with, read in UTC as
/// Bun's tests read dates. "resets 3pm" names its hour; a limit with no
/// reset waits an hour.
fn limited_words(limited: Option<&Value>, now: i64) -> String {
    let Some(text) = limited.and_then(|l| l.get("text")).and_then(Value::as_str) else {
        return "waiting for capacity".into();
    };
    let hour = match text.split("resets ").nth(1) {
        Some(at) => {
            let digits: String = at.chars().take_while(char::is_ascii_digit).collect();
            let h: i64 = digits.parse().unwrap_or(0);
            if at.contains("pm") {
                h % 12 + 12
            } else {
                h % 12
            }
        }
        None => (now / 3_600_000 + 1) % 24,
    };
    format!("waiting for capacity (resets {hour:02}:00)")
}

/// runname.ts's `runTitle`, which these cases only read for a name or a verb.
fn run_title(run: &Value) -> String {
    if let Some(n) = run
        .get("name")
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())
    {
        return n.into();
    }
    let note = run.get("note").and_then(Value::as_str).unwrap_or("");
    let first = note.split('\n').next().unwrap_or("").trim();
    if first.is_empty() {
        run.get("verb").and_then(Value::as_str).unwrap_or("").into()
    } else {
        first.into()
    }
}

pub fn words() -> FlowWords {
    FlowWords {
        later_priority: |p| {
            if p == "interactive" {
                "normal".into()
            } else {
                p.into()
            }
        },
        limited_words,
        capacity_held_error: "CapacityHeldError",
        run_title,
    }
}

/// What a start handed the runner for its branch.
#[derive(Debug, Clone)]
pub struct BranchSeen {
    pub branch: Map<String, Value>,
    pub prepare: bool,
}

#[derive(Default)]
pub struct FakeState {
    pub runs: Vec<Value>,
    pub specs: Vec<Value>,
    pub notes: Vec<String>,
    pub agents: Vec<Value>,
    pub stopped: Vec<String>,
    pub dismissed: Vec<String>,
    pub branches: Vec<Option<BranchSeen>>,
    pub priorities: Vec<String>,
    pub extras: Vec<RunExtras>,
    /// the governor: a priority it names is refused
    pub held: HashSet<String>,
    pub n: usize,
    /// runs a test puts in the checkout beside the flow's own steps
    pub beside: Vec<Value>,
    /// a run ends inside start (status, text, error), as the real runner's
    /// onChange can fire there
    pub end_in_start: Option<(&'static str, &'static str, &'static str)>,
    /// the stage runner is away: a start throws its error
    pub away: bool,
    /// away for the next start only, with these words
    pub away_once: Option<&'static str>,
    /// every start throws this
    pub refuse: Option<String>,
    /// a stop asks and does not end the run
    pub stop_keeps: bool,
}

pub struct Fake(pub Mutex<FakeState>);

impl Fake {
    pub fn st(&self) -> MutexGuard<'_, FakeState> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn run_mut<'a>(st: &'a mut FakeState, id: &str) -> &'a mut Value {
        st.runs
            .iter_mut()
            .find(|r| r["id"] == id)
            .unwrap_or_else(|| panic!("{id}"))
    }

    /// a run the test starts itself, outside any flow
    pub fn start_direct(&self, r: &Repo, verb: &str, note: &str) -> Value {
        let spec = json!({ "verb": verb });
        self.start(
            r,
            verb,
            &spec,
            note,
            &default_agent(),
            None,
            RunExtras {
                extras: Map::new(),
                flow_owner: 0,
                priority: String::new(),
            },
        )
        .unwrap()
    }

    pub fn end(&self, id: &str, status: &str, text: &str, error: &str, away: bool) -> Value {
        let mut st = self.st();
        let run = Self::run_mut(&mut st, id);
        run["status"] = json!(status);
        if !text.is_empty() {
            run["result"] = json!({ "text": text, "costUsd": 0, "durationMs": 0, "turns": 1 });
        }
        if !error.is_empty() {
            run["error"] = json!(error);
        }
        if away {
            run["away"] = json!(true);
        }
        run.clone()
    }

    pub fn set(&self, id: &str, status: &str) -> Value {
        let mut st = self.st();
        let run = Self::run_mut(&mut st, id);
        run["status"] = json!(status);
        run.clone()
    }

    pub fn session(&self, id: &str, session: &str) -> Value {
        let mut st = self.st();
        let run = Self::run_mut(&mut st, id);
        run["session"] = json!(session);
        run.clone()
    }

    pub fn last(&self) -> String {
        format!("run{}", self.st().n)
    }
}

impl FlowRunner for Fake {
    fn start(
        &self,
        r: &Repo,
        action: &str,
        spec: &Value,
        note: &str,
        agent: &Value,
        branch: Option<&BranchStart>,
        extras: RunExtras,
    ) -> Result<Value, StartRefusal> {
        let mut st = self.st();
        if let Some(words) = st.away_once.take() {
            return Err(StartRefusal {
                name: STAGE_AWAY_ERROR.into(),
                message: words.into(),
            });
        }
        if st.away {
            return Err(StartRefusal {
                name: STAGE_AWAY_ERROR.into(),
                message: STAGE_AWAY.into(),
            });
        }
        if let Some(why) = &st.refuse {
            return Err(StartRefusal {
                name: "Error".into(),
                message: why.clone(),
            });
        }
        if st.held.contains(&extras.priority) {
            return Err(StartRefusal {
                name: "CapacityHeldError".into(),
                message: "waiting for capacity: the 5-hour window is spent (resets 15:00)".into(),
            });
        }
        st.priorities.push(extras.priority.clone());
        st.extras.push(extras);
        st.agents.push(agent.clone());
        st.branches.push(branch.map(|b| BranchSeen {
            branch: b.branch.clone(),
            prepare: b.prepare.is_some(),
        }));
        st.n += 1;
        let mut run = json!({
            "id": format!("run{}", st.n), "repoId": r.id, "action": action, "verb": spec["verb"],
            "progress": spec["progress"], "expectsChange": spec["expectsChange"], "chat": false,
            "harness": agent["harness"], "note": note, "status": "working", "startedAt": 0, "steps": [], "prompt": null,
        });
        if let Some(b) = branch {
            let mut seen = b.branch.clone();
            seen.insert("state".into(), json!("working"));
            run["branch"] = Value::Object(seen);
        }
        st.runs.push(run.clone());
        st.specs.push(spec.clone());
        st.notes.push(note.into());
        if let Some((status, text, error)) = st.end_in_start {
            drop(st);
            return Ok(self.end(run["id"].as_str().unwrap(), status, text, error, false));
        }
        Ok(run)
    }

    fn get(&self, id: &str) -> Option<Value> {
        self.st().runs.iter().find(|r| r["id"] == id).cloned()
    }

    fn busy_for(&self, repo_id: &str) -> Option<Value> {
        self.st()
            .runs
            .iter()
            .find(|r| r["repoId"] == repo_id && r["status"] == "working")
            .cloned()
    }

    fn active_runs_for(&self, repo_id: &str) -> Vec<Value> {
        let st = self.st();
        st.runs
            .iter()
            .filter(|r| r["status"] == "working" || r["status"] == "waiting")
            .chain(st.beside.iter())
            .filter(|r| r["repoId"] == repo_id)
            .cloned()
            .collect()
    }

    fn stop(&self, id: &str) -> Result<Value, String> {
        let keeps = {
            let mut st = self.st();
            st.stopped.push(id.into());
            st.stop_keeps
        };
        if keeps {
            return self.get(id).ok_or_else(|| id.to_string());
        }
        Ok(self.end(id, "stopped", "", "", false))
    }

    fn dismiss(&self, id: &str) -> Result<(), String> {
        self.st().dismissed.push(id.into());
        Ok(())
    }

    fn when_released(&self, _id: &str) -> Option<BoxFuture<()>> {
        None
    }
}

pub type CheckFn = Arc<dyn Fn(&str, AbortSignal) -> BoxFuture<CheckResult> + Send + Sync>;

pub type Log<T> = Arc<Mutex<Vec<T>>>;

pub struct S {
    pub runner: Arc<Fake>,
    pub flows: Flows,
    pub changes: Log<Flow>,
    pub gone: Log<String>,
    pub checks: Log<String>,
    pub limits: Log<Option<u64>>,
    pub fleets: Log<Map<String, Value>>,
    pub fleet_gone: Log<String>,
    pub saved: Log<Value>,
    pub forgotten: Log<String>,
}

pub fn setup() -> S {
    setup_with(None, |_| {})
}

/// `setup()`: hooks that record what they are handed, the check answering
/// `check` (exit 0 without one), and `tweak` for the rest.
pub fn setup_with(check: Option<CheckFn>, tweak: impl FnOnce(&mut FlowHooks)) -> S {
    let runner = Arc::new(Fake(Mutex::new(FakeState::default())));
    let changes: Log<Flow> = Log::default();
    let (gone, checks, fleet_gone, forgotten): (
        Log<String>,
        Log<String>,
        Log<String>,
        Log<String>,
    ) = Default::default();
    let limits: Log<Option<u64>> = Log::default();
    let fleets: Log<Map<String, Value>> = Log::default();
    let saved: Log<Value> = Log::default();
    let mut hooks = FlowHooks::default();
    let c = changes.clone();
    hooks.on_change = Box::new(move |f| c.lock().unwrap().push(f.clone()));
    let g = gone.clone();
    hooks.on_gone = Box::new(move |id| g.lock().unwrap().push(id.into()));
    let fl = fleets.clone();
    hooks.on_fleet = Box::new(move |f| fl.lock().unwrap().push(f.clone()));
    let fg = fleet_gone.clone();
    hooks.on_fleet_gone = Box::new(move |id| fg.lock().unwrap().push(id.into()));
    let (ch, li) = (checks.clone(), limits.clone());
    hooks.check = Box::new(move |_, command, signal, limit| {
        ch.lock().unwrap().push(command.into());
        li.lock().unwrap().push(limit);
        match &check {
            Some(f) => f(command, signal),
            None => Box::pin(async { r(0, "") }),
        }
    });
    let sv = saved.clone();
    // the record is the one this hook was just handed; the round trip copies it
    hooks.save = Some(Box::new(move |rec| {
        sv.lock()
            .unwrap()
            .push(serde_json::from_str(&crate::js::stringify(rec)).unwrap())
    }));
    let fo = forgotten.clone();
    hooks.forget = Some(Box::new(move |id| fo.lock().unwrap().push(id.into())));
    tweak(&mut hooks);
    let flows = Flows::new(runner.clone(), hooks, words());
    S {
        runner,
        flows,
        changes,
        gone,
        checks,
        limits,
        fleets,
        fleet_gone,
        saved,
        forgotten,
    }
}

impl S {
    pub fn start(&self, r: Repo, w: Value) -> String {
        self.start_opts(r, w, "", StartOpts::default())
    }

    pub fn start_opts(&self, r: Repo, w: Value, note: &str, opts: StartOpts) -> String {
        let f = self.flows.start(r, w, note, dflt(), opts).unwrap();
        fs(&f, "id")
    }

    pub fn end(&self, id: &str, status: &str, text: &str) {
        let run = self.runner.end(id, status, text, "", false);
        self.flows.on_run(&run);
    }

    pub fn end_err(&self, id: &str, status: &str, text: &str, error: &str) {
        let run = self.runner.end(id, status, text, error, false);
        self.flows.on_run(&run);
    }

    pub fn end_away(&self, id: &str, error: &str) {
        let run = self.runner.end(id, "failed", "", error, true);
        self.flows.on_run(&run);
    }

    pub fn set(&self, id: &str, status: &str) {
        let run = self.runner.set(id, status);
        self.flows.on_run(&run);
    }

    pub fn session(&self, id: &str, session: &str) {
        let run = self.runner.session(id, session);
        self.flows.on_run(&run);
    }

    pub fn get(&self, id: &str) -> Flow {
        self.flows.get(id).unwrap_or_else(|| panic!("no flow {id}"))
    }

    pub fn specs(&self) -> Vec<Value> {
        self.runner.st().specs.clone()
    }

    pub fn labels(&self) -> Vec<String> {
        self.specs()
            .iter()
            .map(|s| s["label"].as_str().unwrap_or("").to_string())
            .collect()
    }

    /// `lastRecord()`: the newest record saved for the flow
    pub fn last_record(&self, id: &str) -> Value {
        self.saved
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|r| r["flow"]["id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("no record for {id}"))
    }
}

pub fn same_agent(_: &Repo, _: &Flow) -> StepAgent {
    dflt()
}

pub fn r(exit: i64, output: &str) -> CheckResult {
    CheckResult {
        exit,
        output: output.into(),
        away: false,
    }
}

pub fn away(output: &str) -> CheckResult {
    CheckResult {
        exit: 127,
        output: output.into(),
        away: true,
    }
}

/// A check answered at once.
pub fn answer(f: impl Fn(&str) -> CheckResult + Send + Sync + 'static) -> CheckFn {
    Arc::new(move |cmd, _| {
        let v = f(cmd);
        Box::pin(async move { v })
    })
}

pub fn evaluator_of(answers: Value) -> AnswersHook {
    Box::new(move |_| {
        let a = answers.clone();
        Box::pin(async move { Ok(a) })
    })
}

/// A promise the test resolves.
#[derive(Clone)]
pub struct Deferred<T: Clone + Send + Sync + 'static>(Arc<tokio::sync::watch::Sender<Option<T>>>);

impl<T: Clone + Send + Sync + 'static> Deferred<T> {
    pub fn new() -> Self {
        Deferred(Arc::new(tokio::sync::watch::channel(None).0))
    }
    pub fn future(&self) -> BoxFuture<T> {
        let mut rx = self.0.subscribe();
        Box::pin(async move {
            let v = rx.wait_for(Option::is_some).await.map(|v| v.clone());
            match v {
                Ok(Some(v)) => v,
                _ => std::future::pending().await,
            }
        })
    }
    pub fn resolve(&self, v: T) {
        self.0.send_replace(Some(v));
    }
}

/// `await flush()`: every stretch that can run, runs.
pub async fn flush() {
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
}

pub async fn sleep(ms: u64) {
    tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
}

/// up to a second, five milliseconds at a time, until `done`
pub async fn until(done: impl Fn() -> bool) {
    for _ in 0..200 {
        if done() {
            return;
        }
        sleep(5).await;
    }
}

/// a flow field as a string, "" when absent
pub fn fs(f: &Flow, k: &str) -> String {
    f.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

pub fn step(f: &Flow, i: usize) -> &Map<String, Value> {
    step_of(f, i).unwrap_or_else(|| panic!("no step {i}"))
}

/// a step field as a string, "" when absent
pub fn ss(f: &Flow, i: usize, k: &str) -> String {
    step(f, i)
        .get(k)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

pub fn sts(f: &Flow) -> Vec<String> {
    steps_of(f)
        .iter()
        .map(|s| s["status"].as_str().unwrap_or("").to_string())
        .collect()
}

pub fn task(spec: &Value) -> &str {
    spec["task"].as_str().unwrap_or("")
}

/// a run beside the flow's own steps
pub fn other(id: &str, status: &str, name: &str) -> Value {
    json!({
        "id": id, "repoId": "r", "action": "ask", "verb": "ask", "progress": "", "expectsChange": false,
        "chat": status == "idle", "harness": "claude", "note": "", "name": name,
        "status": status, "startedAt": 0, "steps": [], "prompt": null,
    })
}
