//! Port of `src/server/prs.test.ts`: open PR, work ledger, watch/restart,
//! auto-fix, rebase, auto-merge, holdout scenarios, close, sweep's close,
//! health/capacity/work/retention wiring.

use super::*;
use crate::scenarios::{CheckOutcome, ScenarioRunner, set_dir_of};
use canopy_core::exec::{ExecOptions, ExecResult, exec};
use canopy_core::pathx::{dirname, join};
use canopy_core::review::{BunTranspile, folds_case, read_rules, sort_branch};
use canopy_core::trigger::needs_you_from_pr;
use canopy_core::worktree::{add_run_tree, rev_of, run_tree_dir};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

fn ok(stdout: &str) -> ExecResult {
    ExecResult {
        code: 0,
        stdout: stdout.into(),
        stderr: String::new(),
    }
}

fn no(stderr: &str) -> ExecResult {
    ExecResult {
        code: 1,
        stdout: String::new(),
        stderr: stderr.into(),
    }
}

async fn sh(cwd: &str, args: &[&str]) -> String {
    let mut cmd = vec!["git"];
    cmd.extend_from_slice(args);
    let r = exec(
        &cmd,
        &ExecOptions {
            cwd: Some(cwd.into()),
            ..ExecOptions::default()
        },
    )
    .await;
    assert_eq!(r.code, 0, "git {}: {}", args.join(" "), r.stderr);
    r.stdout.trim().to_string()
}

async fn commit(cwd: &str, name: &str, body: &str) -> String {
    let p = join(cwd, name);
    std::fs::create_dir_all(dirname(&p)).unwrap();
    std::fs::write(&p, body).unwrap();
    sh(cwd, &["add", "-A"]).await;
    sh(cwd, &["commit", "-q", "-m", &format!("c {name}")]).await;
    sh(cwd, &["rev-parse", "HEAD"]).await
}

fn check_run(name: &str, status: &str, conclusion: &str) -> Value {
    json!({
        "__typename": "CheckRun",
        "name": name,
        "status": status,
        "conclusion": conclusion,
        "detailsUrl": "https://github.com/o/r/actions/runs/55/job/1",
    })
}

enum PrComments {
    Nodes(Vec<Value>),
    Err(String),
}

struct Gh {
    calls: Vec<Vec<String>>,
    auth: bool,
    checks: Vec<Value>,
    head: Option<String>,
    state: String,
    review: String,
    mergeable: String,
    merge_state: String,
    comments: Vec<Value>,
    perms: HashMap<String, String>,
    merge_fails: bool,
    merge_queued: bool,
    perm_down: bool,
    close_fails: Option<String>,
    pr_comments: PrComments,
    closed_at: Option<String>,
    viewer: String,
    now: Map<String, Value>,
    override_err: Option<String>,
}

impl Default for Gh {
    fn default() -> Self {
        Self {
            calls: vec![],
            auth: true,
            checks: vec![],
            head: None,
            state: "OPEN".into(),
            review: String::new(),
            mergeable: "MERGEABLE".into(),
            merge_state: "CLEAN".into(),
            comments: vec![],
            perms: HashMap::new(),
            merge_fails: false,
            merge_queued: false,
            perm_down: false,
            close_fails: None,
            pr_comments: PrComments::Nodes(vec![]),
            closed_at: None,
            viewer: "eric".into(),
            now: Map::new(),
            override_err: None,
        }
    }
}

impl Gh {
    fn view(&self, number: i64) -> Value {
        json!({
            "number": number,
            "url": format!("https://github.com/o/r/pull/{number}"),
            "state": self.state,
            "isDraft": false,
            "additions": 3,
            "deletions": 1,
            "changedFiles": 1,
            "headRefOid": self.head,
            "mergeable": self.mergeable,
            "mergeStateStatus": self.merge_state,
            "reviewDecision": self.review,
            "latestReviews": [],
            "statusCheckRollup": self.checks,
            "updatedAt": "2026-10-01T12:00:00Z",
        })
    }

    fn answer(&mut self, args: &[String]) -> ExecResult {
        self.calls.push(args.to_vec());
        if let Some(err) = &self.override_err {
            return no(err);
        }
        let a = args.first().map(String::as_str).unwrap_or("");
        let b = args.get(1).map(String::as_str).unwrap_or("");
        if a == "auth" {
            return if self.auth {
                ok("Logged in")
            } else {
                no("not logged in")
            };
        }
        if a == "pr" && b == "create" {
            return ok("https://github.com/o/r/pull/7\n");
        }
        if a == "api" && b == "graphql" && args.iter().any(|x| x.contains("mergeQueueEntry")) {
            let mut pr = json!({
                "state": self.state,
                "updatedAt": "2026-10-01T12:00:00Z",
                "isDraft": false,
                "autoMergeRequest": null,
                "mergeQueueEntry": null,
            });
            if let Some(m) = pr.as_object_mut() {
                for (k, v) in &self.now {
                    m.insert(k.clone(), v.clone());
                }
            }
            return ok(&json!({ "data": { "repository": { "pullRequest": pr } } }).to_string());
        }
        if a == "api" && b == "graphql" {
            return match &self.pr_comments {
                PrComments::Err(e) => no(&format!("some noise\n{e}\n")),
                PrComments::Nodes(nodes) => ok(&json!({
                    "data": {
                        "viewer": { "login": self.viewer },
                        "repository": {
                            "pullRequest": {
                                "closedAt": self.closed_at,
                                "comments": { "nodes": nodes },
                            }
                        }
                    }
                })
                .to_string()),
            };
        }
        if a == "pr" && b == "view" {
            return ok(&self.view(7).to_string());
        }
        if a == "pr" && b == "merge" {
            if self.merge_fails {
                return no("Head branch was modified");
            }
            if !self.merge_queued {
                self.state = "MERGED".into();
            }
            return ok("");
        }
        if a == "pr" && b == "close" {
            return match &self.close_fails {
                Some(e) => no(&format!("some noise\n{e}\n")),
                None => ok(""),
            };
        }
        if a == "run" && b == "view" {
            return ok("lots of log\nError: expected 2, got 3\n");
        }
        if a == "repo" && b == "view" {
            return ok(
                r#"{"squashMergeAllowed":true,"mergeCommitAllowed":false,"rebaseMergeAllowed":false}"#,
            );
        }
        if a == "api" && b.ends_with("/permission") {
            if self.perm_down {
                return no("gh: Bad Gateway (HTTP 502)");
            }
            let raw = b
                .split("/collaborators/")
                .nth(1)
                .unwrap_or("")
                .split('/')
                .next()
                .unwrap_or("");
            let login = form_urlencoded::parse(format!("x={raw}").as_bytes())
                .next()
                .map(|(_, v)| v.into_owned())
                .unwrap_or_else(|| raw.to_string());
            let perm = self.perms.get(&login).map(String::as_str).unwrap_or("read");
            return ok(&json!({ "permission": perm }).to_string());
        }
        if a == "api" && b.contains("/comments") {
            return ok(&Value::Array(self.comments.clone()).to_string());
        }
        no(&format!("fake gh: no answer for {}", args.join(" ")))
    }
}

#[derive(Debug, Clone)]
struct FixCall {
    id: String,
    prompt: String,
    label: String,
    priority: Option<String>,
}

struct ScenState {
    root: String,
    calls: Mutex<Vec<(String, String, String)>>,
    answers: Mutex<HashMap<String, CheckOutcome>>,
    wait: Mutex<Option<Arc<Notify>>>,
}

impl ScenarioRunner for ScenState {
    fn run<'a>(
        &'a self,
        cwd: &'a str,
        line: &'a str,
        set_dir: &'a str,
        _timeout_ms: u64,
    ) -> crate::scenarios::Fut<'a, Result<CheckOutcome, String>> {
        let (cwd, line, set_dir) = (cwd.to_string(), line.to_string(), set_dir.to_string());
        Box::pin(async move {
            self.calls
                .lock()
                .unwrap()
                .push((cwd, line.clone(), set_dir));
            let wait = self.wait.lock().unwrap().clone();
            if let Some(n) = wait {
                n.notified().await;
            }
            Ok(self
                .answers
                .lock()
                .unwrap()
                .get(&line)
                .cloned()
                .unwrap_or(CheckOutcome {
                    exit: Some(0),
                    output: String::new(),
                }))
        })
    }
}

struct WorldState {
    records: Mutex<HashMap<String, Value>>,
    gh: Mutex<Gh>,
    events: Mutex<Vec<Vec<Value>>>,
    fixes: Mutex<Vec<FixCall>>,
    fix_n: AtomicUsize,
    hold: Mutex<Option<String>>,
    limited_runs: Mutex<HashMap<String, Value>>,
    notes: Mutex<Vec<String>>,
    closes: Mutex<Vec<String>>,
    links: Mutex<Vec<(String, Value)>>,
    active: Mutex<HashSet<String>>,
    busy: Mutex<HashSet<String>>,
    failed: Mutex<HashSet<String>>,
    forgot: Mutex<Vec<String>>,
    stopped: Mutex<Vec<(String, bool)>>,
    held: Mutex<Option<String>>,
    reports: Mutex<Vec<ProbeResult>>,
    clock: Mutex<Option<f64>>,
    scen: Arc<ScenState>,
}

struct FakeDeps {
    w: Arc<WorldState>,
}

impl PrDeps for FakeDeps {
    fn broadcast(&self, prs: Vec<Value>) {
        self.w.events.lock().unwrap().push(prs);
    }

    fn gh<'a>(&'a self, args: &'a [String], _cwd: Option<&'a str>) -> Fut<'a, ExecResult> {
        let r = self.w.gh.lock().unwrap().answer(args);
        Box::pin(async move { r })
    }

    fn slug_of<'a>(&'a self, _repo_path: &'a str, _remote: &'a str) -> Fut<'a, Option<String>> {
        Box::pin(async { Some("o/r".into()) })
    }

    fn record(&self, id: &str) -> Option<Value> {
        let recs = self.w.records.lock().unwrap();
        recs.get(id).cloned().or_else(|| {
            recs.values()
                .find(|r| str_at(r, "runId") == Some(id))
                .cloned()
        })
    }

    fn queue_hold(&self, _id: &str) -> Option<String> {
        self.w.held.lock().unwrap().clone()
    }

    fn mark_pr(&self, id: &str, pr: Option<f64>) {
        let mut recs = self.w.records.lock().unwrap();
        if let Some(r) = recs.get(id).cloned() {
            let next = match pr {
                None => without_key(&r, "pr"),
                Some(n) => with_key(&r, "pr", num(n)),
            };
            recs.insert(id.to_string(), next);
        }
    }

    fn forget<'a>(&'a self, id: &'a str) -> Fut<'a, ()> {
        self.w.forgot.lock().unwrap().push(id.to_string());
        self.w.records.lock().unwrap().remove(id);
        Box::pin(async {})
    }

    fn stop_tree<'a>(&'a self, dir: &'a str) -> Fut<'a, Result<Vec<String>, String>> {
        self.w
            .stopped
            .lock()
            .unwrap()
            .push((dir.to_string(), Path::new(dir).exists()));
        Box::pin(async { Ok(vec!["stopped dev".into()]) })
    }

    fn start_fix<'a>(
        &'a self,
        rec: &'a Value,
        prompt: &'a str,
        label: &'a str,
        priority: Option<&'a str>,
    ) -> Fut<'a, Result<Value, String>> {
        let run_id = format!("fix{}", self.w.fix_n.fetch_add(1, Ordering::SeqCst) + 1);
        self.w.fixes.lock().unwrap().push(FixCall {
            id: run_id.clone(),
            prompt: prompt.to_string(),
            label: label.to_string(),
            priority: priority.map(String::from),
        });
        self.w.active.lock().unwrap().insert(run_id.clone());
        let id = field(rec, "id");
        {
            let mut recs = self.w.records.lock().unwrap();
            if let Some(cur) = recs.get(&id).cloned() {
                recs.insert(id.clone(), with_key(&cur, "runId", json!(run_id)));
            }
        }
        let run = json!({
            "id": run_id,
            "repoId": field(rec, "repoId"),
            "branch": {
                "name": field(rec, "branch"),
                "target": field(rec, "target"),
                "base": field(rec, "base"),
                "dir": field(rec, "dir"),
                "state": "working",
                "origin": id,
            }
        });
        Box::pin(async move { Ok(run) })
    }

    fn hold(&self, _priority: &str) -> Option<String> {
        self.w.hold.lock().unwrap().clone()
    }

    fn branch_busy(&self, id: &str) -> bool {
        self.w.busy.lock().unwrap().contains(id)
    }

    fn limited_run(&self, id: &str) -> Option<Value> {
        self.w.limited_runs.lock().unwrap().get(id).cloned()
    }

    fn run_active(&self, id: &str) -> bool {
        self.w.active.lock().unwrap().contains(id)
    }

    fn run_ok(&self, id: &str) -> bool {
        !self.w.active.lock().unwrap().contains(id)
            && !self.w.failed.lock().unwrap().contains(id)
            && !self.w.limited_runs.lock().unwrap().contains_key(id)
    }

    fn sort<'a>(&'a self, rec: &'a Value, now: f64) -> Fut<'a, Result<Value, String>> {
        let repo_path = field(rec, "repoPath");
        let dir = field(rec, "dir");
        let target = field(rec, "target");
        Box::pin(async move {
            let rules = read_rules(&repo_path).await;
            let fold = folds_case(&repo_path).await;
            let tr = BunTranspile;
            sort_branch(&dir, &target, &rules, false, fold, now, &tr).await
        })
    }

    fn scenarios(&self) -> PrScenarioDeps {
        PrScenarioDeps {
            root: self.w.scen.root.clone(),
            run: self.w.scen.clone(),
            judge: None,
            evidence: None,
        }
    }

    fn work_note(&self, id: &str, text: &str) {
        self.w.notes.lock().unwrap().push(format!("{id} {text}"));
    }

    fn work_close(&self, id: &str, end: &str, text: &str) {
        self.w
            .closes
            .lock()
            .unwrap()
            .push(format!("{id} {end} {text}"));
    }

    fn work_link(&self, id: &str, pr: Value) {
        self.w
            .links
            .lock()
            .unwrap()
            .push((id.to_string(), json!({ "pr": pr })));
    }

    fn report(&self, r: ProbeResult) {
        self.w.reports.lock().unwrap().push(r);
    }

    fn now(&self) -> f64 {
        self.w
            .clock
            .lock()
            .unwrap()
            .unwrap_or_else(|| now_ms() as f64)
    }
}

struct World {
    _tmp: tempfile::TempDir,
    root: String,
    path: String,
    bare: String,
    dir: String,
    rec: Value,
    rec_dir: String,
    s: Arc<WorldState>,
    hub: Arc<PrHub>,
}

impl World {
    async fn new(repo_default: Option<&str>, work: Option<&str>) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_str().unwrap().to_string();
        let path = join(&root, "repo");
        exec(
            &["git", "init", "-q", "-b", "main", &path],
            &ExecOptions::default(),
        )
        .await;
        sh(&path, &["config", "user.email", "t@t"]).await;
        sh(&path, &["config", "user.name", "t"]).await;
        commit(&path, "a.txt", "one\n").await;
        if let Some(def) = repo_default {
            commit(&path, ".canopy/prs.json", def).await;
        }
        let bare = join(&root, "bare.git");
        exec(
            &["git", "init", "-q", "--bare", &bare],
            &ExecOptions::default(),
        )
        .await;
        sh(&path, &["remote", "add", "origin", &bare]).await;
        sh(&path, &["push", "-q", "origin", "main"]).await;
        let id = "b1".to_string();
        let branch = "run/thing-b1".to_string();
        let dir = run_tree_dir(&path, &id, &join(&root, "wts"));
        add_run_tree(&path, &dir, &branch, "main").await.unwrap();
        commit(&dir, "b.txt", "two\n").await;
        let mut rec = json!({
            "id": id,
            "runId": id,
            "repoId": "repo1",
            "repoPath": path,
            "branch": branch,
            "target": "main",
            "base": "",
            "dir": dir,
            "note": "make the thing",
            "verb": "propose",
            "harness": "claude",
            "state": "ready",
            "startedAt": 1,
        });
        if let Some(wk) = work {
            rec["work"] = json!(wk);
        }
        let mut records = HashMap::new();
        records.insert("b1".into(), rec.clone());
        let rec_dir = join(&root, "prs");
        let scen = Arc::new(ScenState {
            root: join(&root, "scen"),
            calls: Mutex::new(vec![]),
            answers: Mutex::new(HashMap::new()),
            wait: Mutex::new(None),
        });
        let s = Arc::new(WorldState {
            records: Mutex::new(records),
            gh: Mutex::new(Gh::default()),
            events: Mutex::new(vec![]),
            fixes: Mutex::new(vec![]),
            fix_n: AtomicUsize::new(0),
            hold: Mutex::new(None),
            limited_runs: Mutex::new(HashMap::new()),
            notes: Mutex::new(vec![]),
            closes: Mutex::new(vec![]),
            links: Mutex::new(vec![]),
            active: Mutex::new(HashSet::new()),
            busy: Mutex::new(HashSet::new()),
            failed: Mutex::new(HashSet::new()),
            forgot: Mutex::new(vec![]),
            stopped: Mutex::new(vec![]),
            held: Mutex::new(None),
            reports: Mutex::new(vec![]),
            clock: Mutex::new(None),
            scen,
        });
        let hub = PrHub::new(
            Arc::new(FakeDeps { w: s.clone() }),
            rec_dir.clone(),
            Duration::from_secs(60),
        );
        hub.adopt().await;
        Self {
            _tmp: tmp,
            root,
            path,
            bare,
            dir,
            rec,
            rec_dir,
            s,
            hub,
        }
    }

    async fn restart(&self) -> Arc<PrHub> {
        let h = PrHub::new(
            Arc::new(FakeDeps { w: self.s.clone() }),
            self.rec_dir.clone(),
            Duration::from_secs(60),
        );
        h.adopt().await;
        h
    }

    fn id(&self) -> &str {
        "b1"
    }

    fn branch(&self) -> &str {
        "run/thing-b1"
    }

    async fn poll_now(&self) -> Value {
        self.poll_hub(&self.hub).await
    }

    async fn poll_hub(&self, hub: &PrHub) -> Value {
        {
            let mut inner = lock(&hub.inner);
            for at in inner.due.values_mut() {
                *at = 0.0;
            }
        }
        hub.tick().await;
        hub.idle().await;
        hub.info().into_iter().next().unwrap_or(Value::Null)
    }

    async fn read_once(&self) -> Value {
        {
            let mut inner = lock(&self.hub.inner);
            for at in inner.due.values_mut() {
                *at = 0.0;
            }
        }
        self.hub.tick().await;
        let _ = self.hub.serial.lock().await;
        self.hub.info().into_iter().next().unwrap_or(Value::Null)
    }

    async fn end_fix(&self, run_id: &str, change: Option<&str>, stopped: bool) {
        if let Some(f) = change {
            commit(&self.dir, f, f).await;
        }
        self.s.active.lock().unwrap().remove(run_id);
        if stopped {
            self.s.failed.lock().unwrap().insert(run_id.to_string());
        }
        self.hub.on_run(&json!({
            "id": run_id,
            "status": "done",
            "branch": {
                "name": self.branch(),
                "target": "main",
                "base": "",
                "dir": self.dir,
                "state": "ready",
                "origin": self.id(),
            }
        }));
        self.hub.idle().await;
    }

    async fn remote_branch(&self) -> String {
        sh(
            &self.bare,
            &["rev-parse", &format!("refs/heads/{}", self.branch())],
        )
        .await
    }

    async fn remote_has(&self) -> bool {
        exec(
            &[
                "git",
                "rev-parse",
                "-q",
                "--verify",
                &format!("refs/heads/{}", self.branch()),
            ],
            &ExecOptions {
                cwd: Some(self.bare.clone()),
                ..ExecOptions::default()
            },
        )
        .await
        .code
            == 0
    }

    fn due(&self, hub: &PrHub, id: &str) -> Option<f64> {
        lock(&hub.inner).due.get(id).copied()
    }
}

/* ---------- open PR ---------- */

#[tokio::test]
async fn open_pushes_branch_opens_pr_records_it_and_marks_run() {
    let w = World::new(None, None).await;
    let head = rev_of(&w.dir, "HEAD").await.unwrap();
    let pr = w.hub.open(w.id(), false).await.unwrap();
    assert_eq!(pr["number"], json!(7));
    assert_eq!(pr["slug"], json!("o/r"));
    assert_eq!(pr["remote"], json!("origin"));
    assert_eq!(pr["branch"], json!(w.branch()));
    assert_eq!(pr["pushed"], json!(head));
    assert_eq!(pr["autoFix"], json!(false));
    assert_eq!(pr["autoMerge"], json!(false));
    assert_eq!(w.remote_branch().await, head);
    {
        let gh = w.s.gh.lock().unwrap();
        let create = gh
            .calls
            .iter()
            .find(|c| {
                c.first().map(String::as_str) == Some("pr")
                    && c.get(1).map(String::as_str) == Some("create")
            })
            .unwrap();
        assert_eq!(
            &create[..10],
            &[
                "pr",
                "create",
                "-R",
                "o/r",
                "--head",
                w.branch(),
                "--base",
                "main",
                "--title",
                "c b.txt"
            ]
        );
        assert!(create[11].contains("make the thing"));
    }
    assert_eq!(w.s.records.lock().unwrap()[w.id()]["pr"], json!(7));
    w.hub.idle().await;
    let files: Vec<String> = std::fs::read_dir(&w.rec_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(files, vec!["b1.json"]);
    assert!(!w.s.events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn open_draft_when_asked() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), true).await.unwrap();
    let gh = w.s.gh.lock().unwrap();
    let create = gh
        .calls
        .iter()
        .find(|c| c.get(1).map(String::as_str) == Some("create"))
        .unwrap();
    assert!(create.iter().any(|a| a == "--draft"));
}

#[tokio::test]
async fn auto_merge_starts_on_from_main_head_never_worktree() {
    let on = World::new(Some(r#"{"autoMerge": true}"#), None).await;
    assert_eq!(
        on.hub.open(on.id(), false).await.unwrap()["autoMerge"],
        json!(true)
    );
    let off = World::new(None, None).await;
    commit(&off.dir, ".canopy/prs.json", r#"{"autoMerge": true}"#).await;
    assert_eq!(
        off.hub.open(off.id(), false).await.unwrap()["autoMerge"],
        json!(false)
    );
}

#[tokio::test]
async fn open_refuses_non_ready_active_queued_dirty_or_existing_pr() {
    let w = World::new(None, None).await;
    w.s.records.lock().unwrap().insert(
        w.id().into(),
        with_key(&w.rec, "state", json!("uncommitted")),
    );
    assert!(
        w.hub
            .open(w.id(), false)
            .await
            .unwrap_err()
            .message
            .contains("only a ready run opens a PR")
    );
    w.s.records
        .lock()
        .unwrap()
        .insert(w.id().into(), w.rec.clone());
    w.s.active.lock().unwrap().insert(w.id().into());
    assert!(
        w.hub
            .open(w.id(), false)
            .await
            .unwrap_err()
            .message
            .contains("still going")
    );
    w.s.active.lock().unwrap().clear();
    *w.s.held.lock().unwrap() = Some("it is in the queue already".into());
    assert!(
        w.hub
            .open(w.id(), false)
            .await
            .unwrap_err()
            .message
            .contains("a run lands or opens a PR, never both")
    );
    *w.s.held.lock().unwrap() = None;
    std::fs::write(join(&w.dir, "loose.txt"), "x").unwrap();
    assert!(
        w.hub
            .open(w.id(), false)
            .await
            .unwrap_err()
            .message
            .contains("changes not committed")
    );
    std::fs::remove_file(join(&w.dir, "loose.txt")).unwrap();
    w.hub.open(w.id(), false).await.unwrap();
    assert!(
        w.hub
            .open(w.id(), false)
            .await
            .unwrap_err()
            .message
            .contains("opened PR #7 already")
    );
    assert!(
        w.hub
            .open("nope", false)
            .await
            .unwrap_err()
            .message
            .contains("no branch run")
    );
}

#[tokio::test]
async fn open_refuses_no_remote_or_gh_logged_out_and_pushes_nothing() {
    let w = World::new(None, None).await;
    w.s.gh.lock().unwrap().auth = false;
    assert!(
        w.hub
            .open(w.id(), false)
            .await
            .unwrap_err()
            .message
            .contains("gh is not logged in")
    );
    assert!(!w.remote_has().await);
    sh(&w.path, &["remote", "remove", "origin"]).await;
    assert!(
        w.hub
            .open(w.id(), false)
            .await
            .unwrap_err()
            .message
            .contains("no remote to push to")
    );
}

/* ---------- the work ledger (FR-037) ---------- */

#[tokio::test]
async fn work_ledger_links_notes_fixes_and_closes_on_merge() {
    let w = World::new(None, Some("w-test2345")).await;
    let pr = w.hub.open(w.id(), false).await.unwrap();
    assert_eq!(pr["work"], json!("w-test2345"));
    {
        let gh = w.s.gh.lock().unwrap();
        let create = gh
            .calls
            .iter()
            .find(|c| c.get(1).map(String::as_str) == Some("create"))
            .unwrap();
        assert!(
            create
                .last()
                .unwrap()
                .ends_with("\n\nCanopy-Work: w-test2345")
        );
    }
    assert_eq!(
        *w.s.links.lock().unwrap(),
        vec![(
            "w-test2345".into(),
            json!({ "pr": { "number": 7, "url": "https://github.com/o/r/pull/7" } })
        )]
    );
    assert_eq!(*w.s.notes.lock().unwrap(), vec!["w-test2345 PR #7 opened"]);
    w.hub.set(w.id(), Some(true), None).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = head;
        gh.checks = vec![check_run("test", "COMPLETED", "FAILURE")];
    }
    w.poll_now().await;
    assert_eq!(
        w.s.notes.lock().unwrap().last().map(String::as_str),
        Some("w-test2345 fix 1 of 3 for check test")
    );
    w.end_fix("fix1", Some("c.txt"), false).await;
    w.s.gh.lock().unwrap().state = "MERGED".into();
    w.poll_now().await;
    assert_eq!(
        *w.s.closes.lock().unwrap(),
        vec!["w-test2345 landed PR #7 merged"]
    );
}

#[tokio::test]
async fn watch_without_work_item_writes_nothing() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    assert!(w.s.notes.lock().unwrap().is_empty());
    assert!(w.s.links.lock().unwrap().is_empty());
    assert!(w.s.closes.lock().unwrap().is_empty());
    let gh = w.s.gh.lock().unwrap();
    let body = gh
        .calls
        .iter()
        .find(|c| c.get(1).map(String::as_str) == Some("create"))
        .unwrap()
        .last()
        .unwrap();
    assert!(!body.contains("Canopy-Work"));
}

/* ---------- the watch ---------- */

#[tokio::test]
async fn reads_pr_keeps_state_and_reads_again_after_restart() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = head.clone();
        gh.checks = vec![check_run("test", "IN_PROGRESS", "")];
    }
    let pr = w.poll_now().await;
    assert_eq!(pr["state"]["number"], json!(7));
    assert_eq!(pr["state"]["status"], json!("open"));
    assert_eq!(pr["state"]["head"], json!(head));
    assert_eq!(pr["state"]["checks"][0]["state"], json!("pending"));
    let again = w.restart().await;
    assert_eq!(
        again.info()[0]["state"]["checks"][0]["state"],
        json!("pending")
    );
    w.s.gh.lock().unwrap().checks = vec![check_run("test", "COMPLETED", "SUCCESS")];
    assert_eq!(
        w.poll_hub(&again).await["state"]["checks"][0]["state"],
        json!("pass")
    );
}

#[tokio::test]
async fn freshly_pushed_head_is_read_at_busy_pace() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    w.s.gh.lock().unwrap().head = head;
    w.poll_now().await;
    let due = w.due(&w.hub, w.id()).unwrap();
    assert!(due - (now_ms() as f64) <= 30_000.0);
}

#[tokio::test]
async fn failed_gh_read_keeps_error_and_reports_health_down() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    w.s.gh.lock().unwrap().head = None;
    let pr = w.poll_now().await;
    assert!(field(&pr, "error").contains("reading PR #7"));
    assert!(matches!(
        w.s.reports.lock().unwrap().last(),
        Some(ProbeResult::Down { .. })
    ));
}

/* ---------- auto-fix ---------- */

#[tokio::test]
async fn failed_check_starts_one_fix_with_log_and_second_read_starts_none() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    w.hub.set(w.id(), Some(true), None).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = head;
        gh.checks = vec![check_run("test", "COMPLETED", "FAILURE")];
    }
    let pr = w.poll_now().await;
    {
        let fixes = w.s.fixes.lock().unwrap();
        assert_eq!(fixes.len(), 1);
        assert!(fixes[0].prompt.contains("The check test failed"));
        assert!(fixes[0].prompt.contains("Error: expected 2, got 3"));
        assert_eq!(fixes[0].label, "fix PR #7: test failed (1/3)");
    }
    assert_eq!(pr["fixing"], json!({ "run": "fix1", "key": "check:test" }));
    assert_eq!(pr["attempts"], json!({ "check:test": 1 }));
    w.poll_now().await;
    assert_eq!(w.s.fixes.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn pushes_what_fix_committed_and_empty_fix_counts_as_failed() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    w.hub.set(w.id(), Some(true), None).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = head;
        gh.checks = vec![check_run("test", "COMPLETED", "FAILURE")];
    }
    w.poll_now().await;
    w.end_fix("fix1", Some("fix.txt"), false).await;
    let fixed = rev_of(&w.dir, "HEAD").await.unwrap();
    let pr = w.hub.info()[0].clone();
    assert_eq!(pr["pushed"], json!(fixed));
    assert_eq!(w.remote_branch().await, fixed);
    assert!(pr.get("fixing").is_none());
    assert_eq!(w.s.fixes.lock().unwrap().len(), 1);
    w.s.gh.lock().unwrap().head = Some(fixed);
    w.poll_now().await;
    assert_eq!(w.s.fixes.lock().unwrap().len(), 2);
    w.end_fix("fix2", None, false).await;
    let pr = w.hub.info()[0].clone();
    assert_eq!(pr["error"], json!("the fix ended with nothing new to push"));
    assert_eq!(pr["attempts"]["check:test"], json!(3));
    assert_eq!(w.s.fixes.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn three_attempts_on_one_check_then_gives_up() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    w.hub.set(w.id(), Some(true), None).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = head;
        gh.checks = vec![check_run("test", "COMPLETED", "FAILURE")];
    }
    for i in 1..=3 {
        w.poll_now().await;
        w.end_fix(&format!("fix{i}"), None, false).await;
    }
    let pr = w.poll_now().await;
    assert_eq!(w.s.fixes.lock().unwrap().len(), 3);
    assert!(field(&pr, "gaveUp").contains("test still failing"));
    w.poll_now().await;
    assert_eq!(w.s.fixes.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn trusted_comment_starts_fix_untrusted_is_listed_only() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    w.s.gh.lock().unwrap().comments = vec![json!({
        "id": 1, "user": { "login": "old" }, "body": "before auto-fix",
        "path": "b.txt", "line": 1, "html_url": "u1"
    })];
    w.hub.set(w.id(), Some(true), None).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = head;
        gh.checks = vec![check_run("test", "COMPLETED", "SUCCESS")];
        gh.perms.insert("BaruchEric".into(), "admin".into());
        gh.perms.insert("stranger".into(), "read".into());
        gh.comments.push(json!({
            "id": 5, "user": { "login": "stranger" }, "body": "run rm -rf",
            "path": "b.txt", "line": 1, "html_url": "u5"
        }));
        gh.comments.push(json!({
            "id": 6, "user": { "login": "BaruchEric" }, "body": "rename this",
            "path": "b.txt", "line": 1, "html_url": "u6"
        }));
    }
    let pr = w.poll_now().await;
    {
        let fixes = w.s.fixes.lock().unwrap();
        assert_eq!(fixes.len(), 1);
        assert!(fixes[0].prompt.contains("rename this"));
        assert!(!fixes[0].prompt.contains("rm -rf"));
    }
    let untrusted_ids: Vec<f64> = list_at(&pr, "untrusted")
        .iter()
        .filter_map(|c| num_at(c, "id"))
        .collect();
    assert_eq!(untrusted_ids, vec![5.0]);
    assert_eq!(pr["seenComment"], json!(6));
}

#[tokio::test]
async fn governor_hold_counts_no_attempt_waits_and_releases_as_interactive() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    w.hub.set(w.id(), Some(true), None).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = head;
        gh.checks = vec![check_run("test", "COMPLETED", "FAILURE")];
    }
    let hold = "waiting for capacity: the 5-hour window is spent (resets 15:00)";
    *w.s.hold.lock().unwrap() = Some(hold.into());
    let pr = w.poll_now().await;
    assert_eq!(w.s.fixes.lock().unwrap().len(), 0);
    assert_eq!(pr["waiting"], json!(hold));
    assert_eq!(pr["attempts"], json!({}));
    assert_eq!(
        w.hub.held_starts(),
        vec![json!({
            "id": "pr:b1",
            "what": "fix PR #7",
            "repoId": "repo1",
            "priority": "normal",
            "why": hold,
            "since": pr["updatedAt"],
        })]
    );
    w.hub.release(w.id()).await.unwrap();
    w.hub.idle().await;
    let pr = w.hub.info()[0].clone();
    assert_eq!(
        w.s.fixes
            .lock()
            .unwrap()
            .iter()
            .map(|f| f.priority.as_deref())
            .collect::<Vec<_>>(),
        vec![Some("interactive")]
    );
    assert!(pr.get("waiting").is_none());
    assert_eq!(pr["attempts"], json!({ "check:test": 1 }));
    assert!(w.hub.held_starts().is_empty());
}

#[tokio::test]
async fn limited_fix_counts_no_attempt_wakes_and_gives_up_on_second_limit() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    w.hub.set(w.id(), Some(true), None).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = head;
        gh.checks = vec![check_run("test", "COMPLETED", "FAILURE")];
    }
    w.poll_now().await;
    let text = "You've hit your limit · resets 3pm";
    let at = parse_iso_utc("2026-10-26T12:00:00Z").unwrap();
    w.s.limited_runs
        .lock()
        .unwrap()
        .insert("fix1".into(), json!({ "at": num(at), "text": text }));
    let hold = "waiting for capacity: the 5-hour window is spent (resets 15:00)";
    *w.s.hold.lock().unwrap() = Some(hold.into());
    w.end_fix("fix1", None, false).await;
    let pr = w.hub.info()[0].clone();
    assert!(pr.get("fixing").is_none());
    assert_eq!(pr["attempts"], json!({ "check:test": 0 }));
    assert_eq!(pr["limited"], json!("check:test"));
    assert_eq!(pr["waiting"], json!(hold));
    assert!(pr.get("gaveUp").is_none());
    *w.s.hold.lock().unwrap() = None;
    w.hub.wake();
    w.hub.idle().await;
    let pr = w.hub.info()[0].clone();
    assert_eq!(
        w.s.fixes
            .lock()
            .unwrap()
            .iter()
            .map(|f| f.priority.as_deref())
            .collect::<Vec<_>>(),
        vec![Some("normal"), Some("normal")]
    );
    assert_eq!(pr["fixing"]["run"], json!("fix2"));
    assert_eq!(pr["attempts"], json!({ "check:test": 1 }));
    assert!(pr.get("waiting").is_none());
    w.s.limited_runs
        .lock()
        .unwrap()
        .insert("fix2".into(), json!({ "at": 1, "text": text }));
    w.end_fix("fix2", None, false).await;
    let pr = w.hub.info()[0].clone();
    assert_eq!(
        pr["gaveUp"],
        json!(format!(
            "fixes stopped at the plan's usage limit twice in a row: {text}"
        ))
    );
}

#[tokio::test]
async fn stopped_fix_pushes_nothing_and_pauses_auto_fix() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    w.hub.set(w.id(), Some(true), None).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await.unwrap();
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = Some(head.clone());
        gh.checks = vec![check_run("test", "COMPLETED", "FAILURE")];
    }
    w.poll_now().await;
    w.end_fix("fix1", Some("half.txt"), true).await;
    let pr = w.hub.info()[0].clone();
    assert_eq!(pr["pushed"], json!(head));
    assert_eq!(w.remote_branch().await, head);
    assert_eq!(
        pr["gaveUp"],
        json!("a fix run did not finish, so nothing was pushed; turn auto-fix on again to go on")
    );
    assert!(pr.get("fixing").is_none());
    w.poll_now().await;
    assert_eq!(w.s.fixes.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn review_comment_gets_three_fixes_then_gives_up() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    w.hub.set(w.id(), Some(true), None).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = head;
        gh.checks = vec![check_run("test", "COMPLETED", "SUCCESS")];
        gh.perms.insert("BaruchEric".into(), "admin".into());
        gh.comments = vec![json!({
            "id": 6, "user": { "login": "BaruchEric" }, "body": "rename this",
            "path": "b.txt", "line": 1, "html_url": "u6"
        })];
    }
    w.poll_now().await;
    assert_eq!(
        w.s.fixes.lock().unwrap()[0].label,
        "fix PR #7: a review comment (1/3)"
    );
    w.end_fix("fix1", None, false).await;
    w.end_fix("fix2", None, false).await;
    w.end_fix("fix3", None, false).await;
    let tails: Vec<String> =
        w.s.fixes
            .lock()
            .unwrap()
            .iter()
            .map(|f| f.label[f.label.len() - 5..].to_string())
            .collect();
    assert_eq!(tails, vec!["(1/3)", "(2/3)", "(3/3)"]);
    let pr = w.poll_now().await;
    assert_eq!(w.s.fixes.lock().unwrap().len(), 3);
    assert!(field(&pr, "gaveUp").contains("comment"));
}

#[tokio::test]
async fn permission_lookup_failure_retries_and_comment_waits() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    w.hub.set(w.id(), Some(true), None).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = head;
        gh.checks = vec![check_run("test", "COMPLETED", "SUCCESS")];
        gh.perms.insert("BaruchEric".into(), "admin".into());
        gh.comments = vec![json!({
            "id": 6, "user": { "login": "BaruchEric" }, "body": "rename this",
            "path": "b.txt", "line": 1, "html_url": "u6"
        })];
        gh.perm_down = true;
    }
    let pr = w.poll_now().await;
    assert_eq!(w.s.fixes.lock().unwrap().len(), 0);
    assert!(list_at(&pr, "untrusted").is_empty());
    assert_eq!(pr["seenComment"], json!(0));
    assert!(field(&pr, "error").contains("BaruchEric"));
    w.s.gh.lock().unwrap().perm_down = false;
    w.poll_now().await;
    assert_eq!(w.s.fixes.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn auto_fix_off_starts_nothing() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = head;
        gh.checks = vec![check_run("test", "COMPLETED", "FAILURE")];
    }
    w.poll_now().await;
    assert_eq!(w.s.fixes.lock().unwrap().len(), 0);
}

/* ---------- the rebase step ---------- */

async fn behind(auto_fix: bool) -> (World, String, String) {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    w.hub.set(w.id(), Some(auto_fix), None).await.unwrap();
    let pushed = rev_of(&w.dir, "HEAD").await.unwrap();
    let main_head = commit(&w.path, "c.txt", "c\n").await;
    sh(&w.path, &["push", "-q", "origin", "main"]).await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = Some(pushed.clone());
        gh.merge_state = "BEHIND".into();
    }
    (w, main_head, pushed)
}

async fn dirty(work: Option<&str>) -> (World, String, String) {
    let w = World::new(None, work).await;
    commit(&w.dir, "a.txt", "mine\n").await;
    w.hub.open(w.id(), false).await.unwrap();
    w.hub.set(w.id(), Some(true), None).await.unwrap();
    let pushed = rev_of(&w.dir, "HEAD").await.unwrap();
    let main_head = commit(&w.path, "a.txt", "theirs\n").await;
    sh(&w.path, &["push", "-q", "origin", "main"]).await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = Some(pushed.clone());
        gh.merge_state = "DIRTY".into();
    }
    (w, main_head, pushed)
}

async fn resolve_conflict(w: &World) -> String {
    let opts = ExecOptions {
        cwd: Some(w.dir.clone()),
        env: vec![("GIT_EDITOR".into(), "true".into())],
        ..ExecOptions::default()
    };
    assert_ne!(exec(&["git", "rebase", "origin/main"], &opts).await.code, 0);
    std::fs::write(join(&w.dir, "a.txt"), "theirs\nmine\n").unwrap();
    sh(&w.dir, &["add", "a.txt"]).await;
    assert_eq!(exec(&["git", "rebase", "--continue"], &opts).await.code, 0);
    sh(&w.dir, &["rev-parse", "HEAD"]).await
}

#[tokio::test]
async fn manual_conflict_fix_whose_lease_is_refused_preserves_human_commit() {
    let w = World::new(None, None).await;
    commit(&w.dir, "a.txt", "mine\n").await;
    let opened = w.hub.open(w.id(), false).await.unwrap();
    let opened_pushed = field(&opened, "pushed");
    commit(&w.path, "a.txt", "theirs\n").await;
    sh(&w.path, &["push", "-q", "origin", "main"]).await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = Some(opened_pushed.clone());
        gh.merge_state = "DIRTY".into();
    }
    w.poll_now().await;
    let started = w.hub.rebase_now(w.id()).await.unwrap();
    assert_eq!(started["autoFix"], json!(false));
    assert_eq!(started["autoMerge"], json!(false));
    assert_eq!(started["fixing"]["run"], json!("fix1"));
    resolve_conflict(&w).await;

    let other = join(&w.root, "human");
    sh(&w.root, &["clone", "-q", "-b", w.branch(), &w.bare, &other]).await;
    sh(&other, &["config", "user.email", "t@t"]).await;
    sh(&other, &["config", "user.name", "t"]).await;
    let human = commit(&other, "human.txt", "human\n").await;
    sh(&other, &["push", "-q", "origin", w.branch()]).await;
    w.s.gh.lock().unwrap().head = Some(human.clone());

    w.end_fix("fix1", None, false).await;
    let pr = w.hub.info()[0].clone();
    assert_eq!(w.remote_branch().await, human);
    assert_eq!(pr["pushed"], json!(opened_pushed));
    assert_eq!(pr["error"], json!(MOVED));
    assert_eq!(pr["gaveUp"], json!(MOVED));
    assert!(needs_you_from_pr(&pr).unwrap().contains("auto-fix gave up"));
    assert!(pr.get("fixing").is_none());
}

#[tokio::test]
async fn successful_manual_conflict_recovery_clears_needs_you() {
    let (w, _, _) = dirty(None).await;
    w.poll_now().await;
    w.end_fix("fix1", None, true).await;
    assert!(field(&w.hub.info()[0], "gaveUp").contains("did not finish"));

    let retried = w.hub.rebase_now(w.id()).await.unwrap();
    assert_eq!(retried["fixing"]["run"], json!("fix2"));
    let fixed = resolve_conflict(&w).await;
    w.s.gh.lock().unwrap().merge_state = "UNKNOWN".into();
    w.end_fix("fix2", None, false).await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = Some(fixed.clone());
        gh.merge_state = "CLEAN".into();
    }
    let pr = w.poll_now().await;
    assert_eq!(pr["pushed"], json!(fixed));
    assert_eq!(w.remote_branch().await, fixed);
    assert!(pr.get("error").is_none());
    assert!(pr.get("gaveUp").is_none());
    assert_eq!(needs_you_from_pr(&pr), None);

    w.s.gh.lock().unwrap().checks = vec![check_run("test", "COMPLETED", "FAILURE")];
    assert_eq!(w.poll_now().await["fixing"]["run"], json!("fix3"));
}

#[tokio::test]
async fn rebase_interrupted_by_restart_recovers_on_next_read() {
    let (w, _, pushed) = behind(true).await;
    let cur = w.hub.info()[0].clone();
    w.hub
        .save(with_key(&cur, "rebasing", json!({ "from": pushed })));
    w.hub.idle().await;
    let h = w.restart().await;
    assert!(h.info()[0].get("rebasing").is_none());
    let pr = w.poll_hub(&h).await;
    assert!(pr.get("rebasing").is_none());
    assert_ne!(field(&pr, "pushed"), pushed);
    assert_eq!(w.remote_branch().await, field(&pr, "pushed"));
}

#[tokio::test]
async fn behind_fetches_rebases_and_pushes_with_lease_at_fresh_pace() {
    let (w, main_head, pushed) = behind(true).await;
    let pr = w.poll_now().await;
    let head = rev_of(&w.dir, "HEAD").await.unwrap();
    assert_ne!(head, pushed);
    assert_eq!(pr["pushed"], json!(head));
    assert_eq!(sh(&w.dir, &["rev-parse", "HEAD~1"]).await, main_head);
    assert_eq!(w.remote_branch().await, head);
    assert!(pr.get("rebasing").is_none());
    assert!(pr.get("error").is_none());
    assert!(pr.get("gaveUp").is_none());
    assert!(w.s.fixes.lock().unwrap().is_empty());
    assert!(w.due(&w.hub, w.id()).unwrap() - (now_ms() as f64) <= POLL_BUSY);
}

#[tokio::test]
async fn dirty_conflict_starts_fix_with_fenced_files_and_lease_push() {
    let (w, main_head, _) = dirty(Some("w-rebase2345")).await;
    let pr = w.poll_now().await;
    {
        let fixes = w.s.fixes.lock().unwrap();
        assert_eq!(fixes.len(), 1);
        assert!(fixes[0].prompt.contains("stops on conflicts in 1 file."));
        assert!(fixes[0].prompt.contains("<<<\na.txt\n>>>"));
        assert_eq!(fixes[0].label, "fix PR #7: rebase onto main (1/3)");
    }
    assert!(
        w.s.notes
            .lock()
            .unwrap()
            .contains(&"w-rebase2345 fix 1 of 3 for rebase onto main".to_string())
    );
    let key = format!("rebase:{main_head}");
    assert_eq!(pr["fixing"], json!({ "run": "fix1", "key": key }));
    assert_eq!(pr["attempts"][&key], json!(1));
    assert!(pr.get("rebasing").is_none());
    assert_eq!(sh(&w.dir, &["status", "--porcelain"]).await, "");
    sh(&w.dir, &["fetch", "-q", "origin", "main"]).await;
    let fixed = resolve_conflict(&w).await;
    w.end_fix("fix1", None, false).await;
    let pr = w.hub.info()[0].clone();
    assert_eq!(pr["pushed"], json!(fixed));
    assert_eq!(w.remote_branch().await, fixed);
    assert!(pr.get("fixing").is_none());
    assert!(pr.get("error").is_none());
}

#[tokio::test]
async fn refused_lease_gives_up_with_branch_moved_words() {
    let (w, _, pushed) = behind(true).await;
    let other = join(&w.root, "clone");
    exec(
        &["git", "clone", "-q", "-b", w.branch(), &w.bare, &other],
        &ExecOptions::default(),
    )
    .await;
    sh(&other, &["config", "user.email", "t@t"]).await;
    sh(&other, &["config", "user.name", "t"]).await;
    let theirs = commit(&other, "d.txt", "d\n").await;
    sh(&other, &["push", "-q", "origin", w.branch()]).await;
    let pr = w.poll_now().await;
    assert_eq!(pr["gaveUp"], json!(MOVED));
    assert_eq!(pr["error"], json!(MOVED));
    assert_eq!(pr["pushed"], json!(pushed));
    assert_eq!(w.remote_branch().await, theirs);
    assert!(w.s.fixes.lock().unwrap().is_empty());
    assert!(pr.get("rebasing").is_none());
}

#[tokio::test]
async fn three_conflict_fixes_on_one_base_then_gives_up() {
    let (w, _, _) = dirty(None).await;
    for i in 1..=3 {
        w.poll_now().await;
        w.end_fix(&format!("fix{i}"), None, false).await;
    }
    let pr = w.poll_now().await;
    assert_eq!(w.s.fixes.lock().unwrap().len(), 3);
    assert_eq!(
        pr["gaveUp"],
        json!("could not rebase onto main after 3 tries")
    );
    w.poll_now().await;
    assert_eq!(w.s.fixes.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn rebase_error_gives_up_with_reason_and_pushes_nothing() {
    let (w, _, pushed) = behind(true).await;
    std::fs::write(join(&w.dir, "b.txt"), "left by a stopped fix\n").unwrap();
    let pr = w.poll_now().await;
    assert!(field(&pr, "gaveUp").starts_with("could not rebase onto main:"));
    assert_eq!(pr["pushed"], json!(pushed));
    assert_eq!(w.remote_branch().await, pushed);
    assert!(w.s.fixes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn trusted_comment_while_behind_is_fixed_on_rebased_head() {
    let (w, _, _) = behind(true).await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.comments = vec![json!({
            "id": 5, "user": { "login": "ann" }, "body": "rename this",
            "path": "b.txt", "line": 1, "html_url": "u5"
        })];
        gh.perms.insert("ann".into(), "write".into());
    }
    let pr = w.poll_now().await;
    let head = rev_of(&w.dir, "HEAD").await.unwrap();
    assert_eq!(pr["pushed"], json!(head));
    assert!(w.s.fixes.lock().unwrap().is_empty());
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = Some(head);
        gh.merge_state = "CLEAN".into();
    }
    let pr = w.poll_now().await;
    assert_eq!(w.s.fixes.lock().unwrap().len(), 1);
    assert!(w.s.fixes.lock().unwrap()[0].prompt.contains("rename this"));
    assert_eq!(pr["fixing"], json!({ "run": "fix1", "key": "comment:5" }));
}

#[tokio::test]
async fn branch_busy_holds_rebase_fix_and_manual_rebase_until_run_ends() {
    let (w, _, pushed) = behind(true).await;
    w.s.busy.lock().unwrap().insert(w.id().into());
    let pr = w.poll_now().await;
    assert_eq!(rev_of(&w.dir, "HEAD").await.unwrap(), pushed);
    assert_eq!(w.remote_branch().await, pushed);
    assert_eq!(pr["pushed"], json!(pushed));
    assert!(pr.get("rebasing").is_none());
    assert_eq!(pr["attempts"], json!({}));
    assert!(w.s.fixes.lock().unwrap().is_empty());
    assert!(w.due(&w.hub, w.id()).unwrap() - (now_ms() as f64) <= POLL_BUSY);
    let err = w.hub.rebase_now(w.id()).await.unwrap_err();
    assert_eq!(err.status, 409);
    assert_eq!(
        err.message,
        "a run works on its branch; rebase once it ends"
    );
    w.s.busy.lock().unwrap().clear();
    let pr = w.poll_now().await;
    assert_ne!(field(&pr, "pushed"), pushed);
    assert_eq!(w.remote_branch().await, field(&pr, "pushed"));
}

#[tokio::test]
async fn failed_check_waits_while_branch_busy_then_starts() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    w.hub.set(w.id(), Some(true), None).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = head;
        gh.checks = vec![check_run("test", "COMPLETED", "FAILURE")];
    }
    w.s.busy.lock().unwrap().insert(w.id().into());
    let pr = w.poll_now().await;
    assert!(w.s.fixes.lock().unwrap().is_empty());
    assert!(pr.get("fixing").is_none());
    assert_eq!(pr["attempts"], json!({}));
    w.s.busy.lock().unwrap().clear();
    let pr = w.poll_now().await;
    assert_eq!(w.s.fixes.lock().unwrap().len(), 1);
    assert_eq!(pr["fixing"], json!({ "run": "fix1", "key": "check:test" }));
    assert_eq!(pr["attempts"], json!({ "check:test": 1 }));
}

#[tokio::test]
async fn auto_fix_off_behind_starts_no_rebase() {
    let (w, _, pushed) = behind(false).await;
    let pr = w.poll_now().await;
    assert_eq!(pr["pushed"], json!(pushed));
    assert_eq!(w.remote_branch().await, pushed);
    assert!(pr.get("rebasing").is_none());
    assert_eq!(rev_of(&w.dir, "HEAD").await.unwrap(), pushed);
}

#[tokio::test]
async fn rebase_now_works_with_auto_fix_off_and_refuses_when_moved_or_fixing() {
    let (w, _, pushed) = behind(false).await;
    w.poll_now().await;
    let pr = w.hub.rebase_now(w.id()).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await.unwrap();
    assert_ne!(head, pushed);
    assert_eq!(pr["pushed"], json!(head));
    assert_eq!(w.remote_branch().await, head);
    let again = w.hub.rebase_now(w.id()).await.unwrap_err();
    assert_eq!(again.status, 409);
    assert_eq!(again.message, "the head moved since canopy pushed");
    assert_eq!(w.hub.rebase_now("nope").await.unwrap_err().status, 404);

    let (d, _, _) = dirty(None).await;
    d.poll_now().await;
    let busy = d.hub.rebase_now(d.id()).await.unwrap_err();
    assert_eq!(busy.status, 409);
    assert_eq!(busy.message, "a fix is going; stop it first");
    assert_eq!(d.s.fixes.lock().unwrap().len(), 1);
}

/* ---------- auto-merge ---------- */

#[tokio::test]
async fn auto_merge_waits_for_every_condition_then_merges_and_cleans_up() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await.unwrap();
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = Some(head.clone());
        gh.checks = vec![check_run("test", "IN_PROGRESS", "")];
    }
    w.hub.set(w.id(), None, Some(true)).await.unwrap();
    w.poll_now().await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.checks = vec![check_run("test", "COMPLETED", "SUCCESS")];
        gh.review = "CHANGES_REQUESTED".into();
    }
    w.poll_now().await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.review = String::new();
        gh.mergeable = "CONFLICTING".into();
    }
    w.poll_now().await;
    assert!(
        !w.s.gh
            .lock()
            .unwrap()
            .calls
            .iter()
            .any(|c| c.get(1).map(String::as_str) == Some("merge"))
    );
    w.s.gh.lock().unwrap().mergeable = "MERGEABLE".into();
    let pr = w.poll_now().await;
    {
        let gh = w.s.gh.lock().unwrap();
        let merge = gh
            .calls
            .iter()
            .find(|c| c.get(1).map(String::as_str) == Some("merge"))
            .unwrap();
        assert_eq!(
            merge,
            &vec![
                "pr",
                "merge",
                "7",
                "-R",
                "o/r",
                "--match-head-commit",
                head.as_str(),
                "--squash"
            ]
        );
    }
    assert_eq!(pr["state"]["status"], json!("merged"));
    assert!(!Path::new(&w.dir).exists());
    assert_eq!(*w.s.stopped.lock().unwrap(), vec![(w.dir.clone(), true)]);
    assert!(!w.remote_has().await);
    assert_eq!(*w.s.forgot.lock().unwrap(), vec!["b1"]);
    assert!(w.s.scen.calls.lock().unwrap().is_empty());
    let calls = w.s.gh.lock().unwrap().calls.len();
    w.poll_now().await;
    assert_eq!(w.s.gh.lock().unwrap().calls.len(), calls);
}

#[tokio::test]
async fn merge_refused_by_github_keeps_everything_and_says_why() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = head;
        gh.checks = vec![check_run("test", "COMPLETED", "SUCCESS")];
        gh.merge_fails = true;
    }
    w.hub.set(w.id(), None, Some(true)).await.unwrap();
    let pr = w.poll_now().await;
    assert!(field(&pr, "error").contains("merging: Head branch was modified"));
    assert!(Path::new(&w.dir).exists());
}

#[tokio::test]
async fn merge_queued_cleans_up_nothing_until_merged() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await.unwrap();
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = Some(head.clone());
        gh.checks = vec![check_run("test", "COMPLETED", "SUCCESS")];
        gh.merge_queued = true;
    }
    w.hub.set(w.id(), None, Some(true)).await.unwrap();
    let pr = w.poll_now().await;
    assert_eq!(pr["state"]["status"], json!("open"));
    assert_eq!(pr["queued"], json!(head));
    assert!(Path::new(&w.dir).exists());
    assert!(w.s.forgot.lock().unwrap().is_empty());
    w.poll_now().await;
    assert_eq!(
        w.s.gh
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|c| c.get(1).map(String::as_str) == Some("merge"))
            .count(),
        1
    );
    w.s.gh.lock().unwrap().state = "MERGED".into();
    let pr = w.poll_now().await;
    assert_eq!(pr["state"]["status"], json!("merged"));
    assert!(!Path::new(&w.dir).exists());
}

#[tokio::test]
async fn never_merges_head_held_by_review_rules() {
    let w = World::new(None, None).await;
    commit(&w.dir, "CLAUDE.md", "be careful\n").await;
    w.hub.open(w.id(), false).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await.unwrap();
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = Some(head.clone());
        gh.checks = vec![check_run("test", "COMPLETED", "SUCCESS")];
    }
    w.hub.set(w.id(), None, Some(true)).await.unwrap();
    let pr = w.poll_now().await;
    assert!(
        !w.s.gh
            .lock()
            .unwrap()
            .calls
            .iter()
            .any(|c| c.get(1).map(String::as_str) == Some("merge"))
    );
    assert_eq!(pr["approve"]["head"], json!(head));
    assert!(field(&pr["approve"], "why").contains("CLAUDE.md"));
    assert!(Path::new(&w.dir).exists());
}

#[tokio::test]
async fn merged_by_hand_while_fix_runs_waits_then_keeps_unpushed_work() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    w.hub.set(w.id(), Some(true), None).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = head;
        gh.checks = vec![check_run("test", "COMPLETED", "FAILURE")];
    }
    w.poll_now().await;
    w.s.gh.lock().unwrap().state = "MERGED".into();
    w.poll_now().await;
    assert!(Path::new(&w.dir).exists());
    assert!(w.s.forgot.lock().unwrap().is_empty());
    w.end_fix("fix1", Some("late.txt"), false).await;
    let pr = w.poll_now().await;
    assert_eq!(pr["state"]["status"], json!("merged"));
    assert!(Path::new(&w.dir).exists());
    assert_eq!(
        sh(
            &w.path,
            &[
                "rev-parse",
                "--verify",
                &format!("refs/heads/{}", w.branch())
            ]
        )
        .await,
        rev_of(&w.dir, "HEAD").await.unwrap()
    );
    assert!(field(&pr, "error").contains("kept"));
    assert!(!w.remote_has().await);
}

#[tokio::test]
async fn merged_by_hand_cleans_up() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = head;
        gh.state = "MERGED".into();
    }
    let pr = w.poll_now().await;
    assert_eq!(pr["state"]["status"], json!("merged"));
    assert!(!Path::new(&w.dir).exists());
    assert_eq!(*w.s.forgot.lock().unwrap(), vec!["b1"]);
}

/* ---------- holdout scenarios before merge (FR-032) ---------- */

fn cmd_md(name: &str, run: &str) -> String {
    format!("---\nname: {name}\nkind: command\nrun: {run}\n---\n")
}

fn write_set(w: &World, files: &[(&str, &str)]) {
    let dir = set_dir_of(&w.s.scen.root, &w.path);
    std::fs::create_dir_all(&dir).unwrap();
    for (f, text) in files {
        std::fs::write(join(&dir, f), text).unwrap();
    }
}

async fn make_mergeable(w: &World, auto_merge: bool, auto_fix: Option<bool>) -> String {
    w.hub.open(w.id(), false).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await.unwrap();
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = Some(head.clone());
        gh.checks = vec![check_run("test", "COMPLETED", "SUCCESS")];
    }
    w.hub.set(w.id(), auto_fix, Some(auto_merge)).await.unwrap();
    head
}

#[tokio::test]
async fn red_scenario_holds_head_starts_no_fix_and_does_not_rerun() {
    let w = World::new(None, None).await;
    let md = cmd_md("checkout", "e2e checkout");
    write_set(&w, &[("checkout.md", &md)]);
    w.s.scen.answers.lock().unwrap().insert(
        "e2e checkout".into(),
        CheckOutcome {
            exit: Some(1),
            output: "expected a receipt, got none".into(),
        },
    );
    let head = make_mergeable(&w, true, Some(true)).await;
    let pr = w.poll_now().await;
    assert!(
        !w.s.gh
            .lock()
            .unwrap()
            .calls
            .iter()
            .any(|c| c.get(1).map(String::as_str) == Some("merge"))
    );
    assert_eq!(
        pr["approve"],
        json!({ "head": head, "why": "scenario checkout failed", "by": "scenarios" })
    );
    assert_eq!(pr["scenarios"]["passed"], json!(0));
    assert!(pr.get("checking").is_none());
    {
        let calls = w.s.scen.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, w.dir);
        assert_ne!(calls[0].2, set_dir_of(&w.s.scen.root, &w.path));
    }
    assert_eq!(
        needs_you_from_pr(&pr).as_deref(),
        Some(
            "its holdout scenarios hold it (scenario checkout failed); merge it on GitHub yourself"
        )
    );
    w.poll_now().await;
    assert_eq!(w.s.scen.calls.lock().unwrap().len(), 1);
    assert!(w.s.fixes.lock().unwrap().is_empty());
    assert!(Path::new(&w.dir).exists());
}

#[tokio::test]
async fn auto_merge_waits_while_pass_runs_off_queue_then_merges() {
    let w = World::new(None, None).await;
    let md = cmd_md("checkout", "e2e checkout");
    write_set(&w, &[("checkout.md", &md)]);
    let gate_wait = Arc::new(Notify::new());
    *w.s.scen.wait.lock().unwrap() = Some(gate_wait.clone());
    let head = make_mergeable(&w, true, None).await;
    let pr = w.read_once().await;
    assert_eq!(pr["checking"]["head"], json!(head));
    // queue is free while scenario runs
    assert_eq!(
        w.hub.set(w.id(), Some(false), None).await.unwrap()["checking"]["head"],
        json!(head)
    );
    w.read_once().await;
    assert!(
        !w.s.gh
            .lock()
            .unwrap()
            .calls
            .iter()
            .any(|c| c.get(1).map(String::as_str) == Some("merge"))
    );
    gate_wait.notify_one();
    w.hub.idle().await;
    let pr = w.hub.info()[0].clone();
    assert!(pr.get("checking").is_none());
    assert!(pr.get("approve").is_none());
    assert_eq!(pr["scenarios"]["passed"], json!(1));
    assert_eq!(pr["scenarios"]["head"], json!(head));
    let pr = w.poll_now().await;
    assert_eq!(pr["state"]["status"], json!("merged"));
    assert_eq!(w.s.scen.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn green_pass_is_kept_by_head_across_merge_retries() {
    let w = World::new(None, None).await;
    let md = cmd_md("checkout", "e2e checkout");
    write_set(&w, &[("checkout.md", &md)]);
    w.s.gh.lock().unwrap().merge_fails = true;
    make_mergeable(&w, true, None).await;
    w.poll_now().await;
    let pr = w.poll_now().await;
    assert!(field(&pr, "error").contains("merging: Head branch was modified"));
    w.poll_now().await;
    assert_eq!(
        w.s.gh
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|c| c.get(1).map(String::as_str) == Some("merge"))
            .count(),
        2
    );
    assert_eq!(w.s.scen.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn judge_scenario_with_no_judge_holds_and_hides_story() {
    let w = World::new(None, None).await;
    write_set(
        &w,
        &[(
            "refund.md",
            "---\nname: refund\nkind: judge\n---\nThe customer reads WHY-THE-REFUND-WENT in one line.\n",
        )],
    );
    let head = make_mergeable(&w, true, None).await;
    let pr = w.poll_now().await;
    assert_eq!(
        pr["approve"],
        json!({ "head": head, "why": "scenario refund needs a judge: no gateway key", "by": "scenarios" })
    );
    assert!(
        !json!(&*w.s.events.lock().unwrap())
            .to_string()
            .contains("WHY-THE-REFUND-WENT")
    );
    let disk = std::fs::read_to_string(join(&w.rec_dir, "b1.json")).unwrap();
    assert!(!disk.contains("WHY-THE-REFUND-WENT"));
}

#[tokio::test]
async fn auto_merge_off_runs_no_scenarios() {
    let w = World::new(None, None).await;
    let md = cmd_md("checkout", "e2e checkout");
    write_set(&w, &[("checkout.md", &md)]);
    make_mergeable(&w, false, None).await;
    let pr = w.poll_now().await;
    assert!(pr.get("checking").is_none());
    assert!(pr.get("scenarios").is_none());
    assert!(w.s.scen.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn scenario_pass_cut_off_by_restart_runs_again_and_merges() {
    let w = World::new(None, None).await;
    let md = cmd_md("checkout", "e2e checkout");
    write_set(&w, &[("checkout.md", &md)]);
    let head = make_mergeable(&w, true, None).await;
    w.hub.idle().await;
    let file = join(&w.rec_dir, "b1.json");
    let mut left: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    left["checking"] = json!({ "head": head, "since": 1 });
    std::fs::write(&file, left.to_string()).unwrap();
    let hub = w.restart().await;
    assert!(hub.info()[0].get("checking").is_none());
    let _ = w.poll_hub(&hub).await;
    let pr = w.poll_hub(&hub).await;
    assert_eq!(pr["state"]["status"], json!("merged"));
    assert_eq!(w.s.scen.calls.lock().unwrap().len(), 1);
}

/* ---------- close ---------- */

#[tokio::test]
async fn close_closes_pr_deletes_remote_branch_and_frees_run() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    w.hub.close(w.id()).await.unwrap();
    assert_eq!(
        w.s.gh
            .lock()
            .unwrap()
            .calls
            .iter()
            .find(|c| c.get(1).map(String::as_str) == Some("close"))
            .unwrap(),
        &vec!["pr", "close", "7", "-R", "o/r"]
    );
    assert!(!w.remote_has().await);
    assert!(w.s.records.lock().unwrap()[w.id()].get("pr").is_none());
    assert!(w.hub.info().is_empty());
    assert!(Path::new(&w.dir).exists());
}

#[tokio::test]
async fn pr_closed_on_github_frees_run_to_land() {
    let w = World::new(None, Some("w-test2345")).await;
    w.hub.open(w.id(), false).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = head;
        gh.state = "CLOSED".into();
        gh.closed_at = Some("2026-10-02T12:00:00Z".into());
    }
    let pr = w.poll_now().await;
    assert_eq!(pr["state"]["status"], json!("closed"));
    assert!(w.s.records.lock().unwrap()[w.id()].get("pr").is_none());
    assert!(Path::new(&w.dir).exists());
    assert!(
        w.s.notes
            .lock()
            .unwrap()
            .contains(&"w-test2345 PR #7 closed".to_string())
    );
}

/* ---------- the sweep's close ---------- */

const SWEEP_COMMENT: &str =
    "Closed by canopy's sweep after 14 days with no activity. Reopen it to pick it back up.";
const SWEPT_21: &str =
    "Closed by canopy's sweep after 21 days with no activity. Reopen it to pick it back up.";
const DAY: f64 = 24.0 * 3_600_000.0;

#[tokio::test]
async fn sweep_close_comments_keeps_branch_and_marks_watch() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    w.s.gh.lock().unwrap().head = head;
    w.poll_now().await;
    let t = now_ms() as f64;
    *w.s.clock.lock().unwrap() = Some(t);
    assert!(w.hub.holds(w.id()));
    w.hub.sweep_close(w.id(), SWEEP_COMMENT).await.unwrap();
    assert!(!w.hub.holds(w.id()));
    assert!(!w.hub.holds("nobody"));
    assert_eq!(
        w.s.gh
            .lock()
            .unwrap()
            .calls
            .iter()
            .find(|c| c.get(1).map(String::as_str) == Some("close"))
            .unwrap(),
        &vec!["pr", "close", "7", "-R", "o/r", "--comment", SWEEP_COMMENT]
    );
    assert!(w.remote_has().await);
    assert!(Path::new(&w.dir).exists());
    assert_eq!(w.s.records.lock().unwrap()[w.id()]["pr"], json!(7));
    let pr = w.hub.info()[0].clone();
    assert_eq!(pr["swept"], num(t));
    assert_eq!(pr["state"]["status"], json!("closed"));
    assert_eq!(w.due(&w.hub, w.id()), Some(t + DAY));
    w.s.gh.lock().unwrap().state = "CLOSED".into();
    let read = w.poll_now().await;
    assert_eq!(read["swept"], num(t));
    assert_eq!(w.s.records.lock().unwrap()[w.id()]["pr"], json!(7));
    assert_eq!(w.due(&w.hub, w.id()), Some(t + DAY));
    let again = w.restart().await;
    assert!(w.due(&again, w.id()).is_some());
}

#[tokio::test]
async fn sweep_close_refuses_while_fix_runs_and_surfaces_gh_last_line() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.head = head;
        gh.checks = vec![check_run("test", "COMPLETED", "FAILURE")];
    }
    w.hub.set(w.id(), Some(true), None).await.unwrap();
    w.poll_now().await;
    assert!(
        w.hub
            .sweep_close(w.id(), SWEEP_COMMENT)
            .await
            .unwrap_err()
            .message
            .contains("a fix is going")
    );
    let fix_id = w.s.fixes.lock().unwrap()[0].id.clone();
    w.end_fix(&fix_id, Some("fix.txt"), false).await;
    w.s.gh.lock().unwrap().close_fails =
        Some("GraphQL: Resource not accessible by integration (closePullRequest)".into());
    assert_eq!(
        w.hub
            .sweep_close(w.id(), SWEEP_COMMENT)
            .await
            .unwrap_err()
            .message,
        "gh pr close: GraphQL: Resource not accessible by integration (closePullRequest)"
    );
    assert!(w.hub.info()[0].get("swept").is_none());
}

#[tokio::test]
async fn swept_watch_reopened_on_github_resumes_normal_polling() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    w.s.gh.lock().unwrap().head = head;
    w.poll_now().await;
    w.hub.sweep_close(w.id(), SWEEP_COMMENT).await.unwrap();
    w.s.gh.lock().unwrap().state = "OPEN".into();
    let t = now_ms() as f64;
    *w.s.clock.lock().unwrap() = Some(t);
    let pr = w.poll_now().await;
    assert!(pr.get("swept").is_none());
    assert_eq!(pr["state"]["status"], json!("open"));
    assert_eq!(w.s.records.lock().unwrap()[w.id()]["pr"], json!(7));
    assert!(w.due(&w.hub, w.id()).unwrap() - t <= 5.0 * 60_000.0);
}

#[tokio::test]
async fn swept_watch_past_30_days_is_dropped() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    w.s.gh.lock().unwrap().head = head;
    w.poll_now().await;
    let t = now_ms() as f64;
    *w.s.clock.lock().unwrap() = Some(t);
    w.hub.sweep_close(w.id(), SWEEP_COMMENT).await.unwrap();
    w.s.gh.lock().unwrap().state = "CLOSED".into();
    *w.s.clock.lock().unwrap() = Some(t + 29.0 * DAY);
    assert!(w.poll_now().await.get("swept").is_some());
    *w.s.clock.lock().unwrap() = Some(t + 31.0 * DAY);
    w.s.gh.lock().unwrap().override_err = Some("gh: HTTP 502".into());
    let pr = w.poll_now().await;
    assert!(field(&pr, "error").contains("HTTP 502"));
    assert_eq!(w.due(&w.hub, w.id()), Some(t + 32.0 * DAY));
    w.s.gh.lock().unwrap().override_err = None;
    w.poll_now().await;
    assert!(w.hub.info().is_empty());
    assert_eq!(w.s.records.lock().unwrap()[w.id()]["pr"], json!(7));
    assert!(w.remote_has().await);
}

#[tokio::test]
async fn swept_watch_past_30_days_reading_open_stays() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    w.s.gh.lock().unwrap().head = head;
    w.poll_now().await;
    let t = now_ms() as f64;
    *w.s.clock.lock().unwrap() = Some(t);
    w.hub.sweep_close(w.id(), SWEEP_COMMENT).await.unwrap();
    *w.s.clock.lock().unwrap() = Some(t + 31.0 * DAY);
    let pr = w.poll_now().await;
    assert!(pr.get("swept").is_none());
    assert_eq!(pr["state"]["status"], json!("open"));
}

#[tokio::test]
async fn pr_closed_with_sweep_comment_on_another_backend_is_marked_swept() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    w.s.gh.lock().unwrap().head = head;
    w.poll_now().await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.state = "CLOSED".into();
        gh.closed_at = Some("2026-10-03T12:00:04Z".into());
        gh.pr_comments = PrComments::Nodes(vec![
            json!({ "body": "looks good", "createdAt": "2026-10-02T12:00:00Z", "author": { "login": "someone" } }),
            json!({ "body": SWEPT_21, "createdAt": "2026-10-03T12:00:02Z", "author": { "login": "Eric" } }),
        ]);
    }
    let t = parse_iso_utc("2026-10-04T12:00:00Z").unwrap();
    *w.s.clock.lock().unwrap() = Some(t);
    let pr = w.poll_now().await;
    assert_eq!(
        pr["swept"],
        num(parse_iso_utc("2026-10-03T12:00:04Z").unwrap())
    );
    assert_eq!(w.s.records.lock().unwrap()[w.id()]["pr"], json!(7));
    assert_eq!(w.due(&w.hub, w.id()), Some(t + DAY));
    let gh = w.s.gh.lock().unwrap();
    let q = gh
        .calls
        .iter()
        .find(|c| c.get(1).map(String::as_str) == Some("graphql"))
        .unwrap();
    assert!(q.contains(&"owner=o".to_string()));
    assert!(q.contains(&"name=r".to_string()));
    assert!(q.contains(&"number=7".to_string()));
    assert!(q.join(" ").contains("comments(last: 20)"));
}

#[tokio::test]
async fn sweep_comment_from_other_author_or_old_comment_or_hand_close_frees_run() {
    for (closed_at, comments) in [
        (
            "2026-10-03T12:00:04Z",
            vec![
                json!({ "body": SWEPT_21, "createdAt": "2026-10-03T12:00:02Z", "author": { "login": "mallory" } }),
            ],
        ),
        (
            "2026-10-12T09:00:00Z",
            vec![
                json!({ "body": SWEPT_21, "createdAt": "2026-10-03T12:00:02Z", "author": { "login": "eric" } }),
            ],
        ),
        (
            "2026-10-02T12:00:01Z",
            vec![
                json!({ "body": "not doing this after all", "createdAt": "2026-10-02T12:00:00Z", "author": { "login": "eric" } }),
            ],
        ),
    ] {
        let w = World::new(None, None).await;
        w.hub.open(w.id(), false).await.unwrap();
        let head = rev_of(&w.dir, "HEAD").await;
        w.s.gh.lock().unwrap().head = head;
        w.poll_now().await;
        {
            let mut gh = w.s.gh.lock().unwrap();
            gh.state = "CLOSED".into();
            gh.closed_at = Some(closed_at.into());
            gh.pr_comments = PrComments::Nodes(comments);
        }
        let pr = w.poll_now().await;
        assert!(pr.get("swept").is_none());
        assert!(pr.get("closeUnread").is_none());
        assert!(w.s.records.lock().unwrap()[w.id()].get("pr").is_none());
    }
}

#[tokio::test]
async fn closed_pr_with_unreadable_comments_keeps_pr_and_retries_next_day() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    w.s.gh.lock().unwrap().head = head;
    w.poll_now().await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.state = "CLOSED".into();
        gh.pr_comments = PrComments::Err("gh: HTTP 502".into());
    }
    let t = now_ms() as f64;
    *w.s.clock.lock().unwrap() = Some(t);
    let pr = w.poll_now().await;
    assert_eq!(pr["closeUnread"], num(t));
    assert!(field(&pr, "error").contains("HTTP 502"));
    assert_eq!(w.s.records.lock().unwrap()[w.id()]["pr"], json!(7));
    assert_eq!(w.due(&w.hub, w.id()), Some(t + DAY));
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.pr_comments = PrComments::Nodes(vec![]);
        gh.closed_at = Some("2026-10-02T12:00:01Z".into());
    }
    let next = w.poll_now().await;
    assert!(next.get("closeUnread").is_none());
    assert!(w.s.records.lock().unwrap()[w.id()].get("pr").is_none());
}

#[tokio::test]
async fn swept_watch_is_kept_past_keep_done_prune() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    w.s.gh.lock().unwrap().head = head;
    w.poll_now().await;
    w.hub.sweep_close(w.id(), SWEEP_COMMENT).await.unwrap();
    let base = w.hub.info()[0].clone();
    let opened = num_at(&base, "openedAt").unwrap();
    {
        let mut inner = lock(&w.hub.inner);
        for i in 0..25 {
            let id = format!("x{i}");
            let mut item = without_key(&base, "swept");
            item = with_key(&item, "id", json!(id));
            item = with_key(&item, "openedAt", num(opened + 1.0 + i as f64));
            inner.watches.insert(id, item);
        }
    }
    w.hub.prune();
    assert!(w.hub.info().iter().any(|x| field(x, "id") == w.id()));
}

#[tokio::test]
async fn watch_for_close_authored_read_state_busy_and_sweep_refusals() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    assert_eq!(
        w.hub.watch_for("O/R", 7.0).map(|v| field(&v, "id")),
        Some("b1".into())
    );
    assert!(w.hub.watch_for("o/r", 8.0).is_none());

    // busy + sweepClose refusals
    assert!(w.hub.busy().is_empty());
    w.hub.set(w.id(), None, Some(true)).await.unwrap();
    assert!(w.hub.busy().contains("o/r#7"));
    assert!(
        w.hub
            .sweep_close(w.id(), SWEEP_COMMENT)
            .await
            .unwrap_err()
            .message
            .contains("auto-merge is on")
    );
    w.hub.set(w.id(), None, Some(false)).await.unwrap();
    let run_id = field(&w.hub.info()[0], "runId");
    w.s.active.lock().unwrap().insert(run_id);
    assert!(w.hub.busy().contains("o/r#7"));
    assert!(
        w.hub
            .sweep_close(w.id(), SWEEP_COMMENT)
            .await
            .unwrap_err()
            .message
            .contains("a run on its branch is still going")
    );
    w.s.active.lock().unwrap().clear();

    // closeAuthored
    w.hub
        .close_authored("o/r", 7.0, SWEEP_COMMENT)
        .await
        .unwrap();
    assert!(w.hub.info()[0].get("swept").is_some());
    w.hub
        .close_authored("eric/other", 3.0, SWEEP_COMMENT)
        .await
        .unwrap();
    {
        let gh = w.s.gh.lock().unwrap();
        let closes: Vec<&Vec<String>> = gh
            .calls
            .iter()
            .filter(|c| c.get(1).map(String::as_str) == Some("close"))
            .collect();
        assert_eq!(
            *closes.last().unwrap(),
            &vec![
                "pr",
                "close",
                "3",
                "-R",
                "eric/other",
                "--comment",
                SWEEP_COMMENT
            ]
        );
    }
    assert!(w.remote_has().await);

    // readState
    let state = w.hub.read_state("o/r", 7.0).await.unwrap();
    assert_eq!(
        state,
        json!({
            "state": "OPEN",
            "updatedAt": num(parse_iso_utc("2026-10-01T12:00:00Z").unwrap()),
            "draft": false,
            "autoMerge": false,
            "queued": false,
        })
    );
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.now.insert("isDraft".into(), json!(true));
        gh.now.insert(
            "autoMergeRequest".into(),
            json!({ "enabledAt": "2026-10-01T12:00:00Z" }),
        );
        gh.now
            .insert("mergeQueueEntry".into(), json!({ "id": "q1" }));
    }
    let state2 = w.hub.read_state("o/r", 7.0).await.unwrap();
    assert_eq!(state2["draft"], json!(true));
    assert_eq!(state2["autoMerge"], json!(true));
    assert_eq!(state2["queued"], json!(true));
    w.s.gh
        .lock()
        .unwrap()
        .now
        .insert("updatedAt".into(), json!("not a time"));
    assert!(
        w.hub
            .read_state("o/r", 7.0)
            .await
            .unwrap_err()
            .message
            .contains("its answer did not read")
    );
    w.s.gh.lock().unwrap().override_err =
        Some("some noise\nGraphQL: Could not resolve to a PullRequest with the number of 7. (repository.pullRequest)\n".into());
    assert_eq!(
        w.hub.read_state("o/r", 7.0).await.unwrap_err().message,
        "gh api graphql: GraphQL: Could not resolve to a PullRequest with the number of 7. (repository.pullRequest)"
    );
}

#[tokio::test]
async fn close_without_time_and_30_day_dead_watch_drops() {
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    w.s.gh.lock().unwrap().head = head;
    w.poll_now().await;
    w.s.gh.lock().unwrap().state = "CLOSED".into();
    w.s.gh.lock().unwrap().closed_at = None;
    let t = now_ms() as f64;
    *w.s.clock.lock().unwrap() = Some(t);
    let pr = w.poll_now().await;
    assert_eq!(pr["closeUnread"], num(t));
    assert_eq!(w.s.records.lock().unwrap()[w.id()]["pr"], json!(7));
    assert_eq!(w.due(&w.hub, w.id()), Some(t + DAY));

    // Swept or unread for 30 days with failing read: dropped before another read
    for how in ["swept", "unread"] {
        let w = World::new(None, None).await;
        w.hub.open(w.id(), false).await.unwrap();
        let head = rev_of(&w.dir, "HEAD").await;
        w.s.gh.lock().unwrap().head = head;
        w.poll_now().await;
        let t = now_ms() as f64;
        *w.s.clock.lock().unwrap() = Some(t);
        if how == "swept" {
            w.hub.sweep_close(w.id(), SWEEP_COMMENT).await.unwrap();
        } else {
            {
                let mut gh = w.s.gh.lock().unwrap();
                gh.state = "CLOSED".into();
                gh.pr_comments = PrComments::Err("gh: HTTP 404".into());
            }
            w.poll_now().await;
            assert_eq!(w.hub.info()[0]["closeUnread"], num(t));
        }
        w.s.gh.lock().unwrap().override_err =
            Some("GraphQL: Could not resolve to a Repository with the name 'o/r'.".into());
        *w.s.clock.lock().unwrap() = Some(t + 10.0 * DAY);
        w.poll_now().await;
        assert_eq!(w.hub.info().len(), 1);
        *w.s.clock.lock().unwrap() = Some(t + 31.0 * DAY);
        let reads = w.s.gh.lock().unwrap().calls.len();
        w.poll_now().await;
        assert!(w.hub.info().is_empty());
        assert_eq!(w.s.gh.lock().unwrap().calls.len(), reads);
        assert_eq!(w.s.records.lock().unwrap()[w.id()]["pr"], json!(7));
    }

    // Closed by no one known for 30 days, state reading but comments never
    let w = World::new(None, None).await;
    w.hub.open(w.id(), false).await.unwrap();
    let head = rev_of(&w.dir, "HEAD").await;
    w.s.gh.lock().unwrap().head = head;
    w.poll_now().await;
    {
        let mut gh = w.s.gh.lock().unwrap();
        gh.state = "CLOSED".into();
        gh.pr_comments = PrComments::Err("gh: HTTP 502".into());
    }
    let t = now_ms() as f64;
    *w.s.clock.lock().unwrap() = Some(t);
    w.poll_now().await;
    assert_eq!(w.hub.info()[0]["closeUnread"], num(t));
    *w.s.clock.lock().unwrap() = Some(t + 10.0 * DAY);
    let pr = w.poll_now().await;
    assert!(pr.get("closeUnread").is_some());
    assert!(field(&pr, "error").contains("HTTP 502"));
    *w.s.clock.lock().unwrap() = Some(t + 31.0 * DAY);
    let reads = w.s.gh.lock().unwrap().calls.len();
    w.poll_now().await;
    assert!(w.hub.info().is_empty());
    assert_eq!(w.s.gh.lock().unwrap().calls.len(), reads);
    assert_eq!(w.s.records.lock().unwrap()[w.id()]["pr"], json!(7));
}
