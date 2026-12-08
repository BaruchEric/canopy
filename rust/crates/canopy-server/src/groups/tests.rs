use super::*;
use canopy_core::driver::{DriveExit, DriverCaps, RunCtx, RunDriver};
use canopy_core::runner::{Runner, RunnerHooks, RunnerOptions};
use canopy_core::runtypes::RunResult;
use canopy_core::types::Repo;
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;

fn run_of(id: &str, status: &str) -> Value {
    json!({
        "id": id,
        "repoId": "repo",
        "action": "compare",
        "verb": "compare",
        "progress": "comparing",
        "expectsChange": false,
        "chat": false,
        "harness": "claude",
        "note": "task",
        "status": status,
        "startedAt": 1,
        "steps": [],
        "prompt": null
    })
}

fn rec_of(id: &str, state: &str) -> Value {
    json!({
        "id": id,
        "runId": id,
        "repoId": "repo",
        "repoPath": "/no-repo",
        "branch": format!("run/{id}"),
        "target": "main",
        "base": "base",
        "dir": "/no-tree",
        "note": "task",
        "verb": "build",
        "harness": "claude",
        "state": state,
        "startedAt": 1,
        "review": { "verdict": "auto", "files": [], "base": "base", "head": id, "at": 1 }
    })
}

fn merged_pr(id: &str) -> Value {
    let mut m = rec_of(id, "ready").as_object().cloned().unwrap();
    m.insert("slug".into(), json!("owner/repo"));
    m.insert("remote".into(), json!("origin"));
    m.insert("number".into(), json!(1));
    m.insert("url".into(), json!("https://example.test/pr/1"));
    m.insert("autoFix".into(), json!(false));
    m.insert("autoMerge".into(), json!(false));
    m.insert("pushed".into(), json!("head"));
    m.insert("attempts".into(), json!({}));
    m.insert("seenComment".into(), json!(0));
    m.insert("openedAt".into(), json!(1));
    m.insert("updatedAt".into(), json!(2));
    m.insert(
        "state".into(),
        json!({
            "number": 1,
            "url": "https://example.test/pr/1",
            "status": "merged",
            "draft": false,
            "additions": 1,
            "deletions": 0,
            "files": 1,
            "head": "head",
            "mergeable": "MERGEABLE",
            "mergeState": "CLEAN",
            "review": "none",
            "checks": []
        }),
    );
    Value::Object(m)
}

fn comparison(ranking: &[&str]) -> String {
    let mut why = Map::new();
    for b in ranking {
        why.insert((*b).to_string(), json!("This is sound."));
    }
    format!(
        "<<<compare\n{}\n>>>\nMy closing words.",
        json!({ "ranking": ranking, "why": Value::Object(why) })
    )
}

struct Deferred {
    notify: Arc<Notify>,
    done: Arc<std::sync::atomic::AtomicBool>,
    waited: Arc<std::sync::atomic::AtomicBool>,
}

impl Deferred {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            notify: Arc::new(Notify::new()),
            done: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            waited: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        })
    }
    fn release(&self) {
        self.done.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }
    async fn wait(&self) {
        self.waited.store(true, Ordering::SeqCst);
        loop {
            let notified = self.notify.notified();
            if self.done.load(Ordering::SeqCst) {
                return;
            }
            notified.await;
        }
    }
    /// Waits until something waits on this, for four seconds at most. The
    /// TypeScript tests sleep 20 ms at this point, by which time Bun's one
    /// thread has reached the hook. On a busy machine the writes before the
    /// hook have taken longer than that.
    async fn until_waited(&self) {
        for _ in 0..2000 {
            if self.waited.load(Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
}

type DryHook = Box<dyn Fn(&str) -> BoxFuture<'static, Result<Value, String>> + Send + Sync>;
type ReviewerHook = Box<
    dyn Fn(Value, String, CurrentFn) -> BoxFuture<'static, Result<Option<Value>, String>>
        + Send
        + Sync,
>;
type StopHook = Box<dyn Fn(&str) -> BoxFuture<'static, ()> + Send + Sync>;
type DropHook = Box<dyn Fn(&str, &str) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;
type EffectHook = Box<dyn Fn(&str) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;
type PublishHook = Box<dyn Fn(Value) + Send + Sync>;

struct WorldState {
    landing: Value,
    runs: HashMap<String, Value>,
    events: Vec<Value>,
    dry: Vec<String>,
    reviewers: Vec<String>,
    prompts: Vec<String>,
    dropped: Vec<String>,
    opened: Vec<String>,
    landed: Vec<String>,
    time: f64,
    active: Option<Value>,
}

struct FakeDeps {
    st: Arc<Mutex<WorldState>>,
    dry_hook: Mutex<Option<DryHook>>,
    reviewer_hook: Mutex<Option<ReviewerHook>>,
    stop_hook: Mutex<Option<StopHook>>,
    drop_hook: Mutex<Option<DropHook>>,
    open_pr_hook: Mutex<Option<EffectHook>>,
    land_hook: Mutex<Option<EffectHook>>,
    publish_hook: Mutex<Option<PublishHook>>,
}

impl FakeDeps {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            st: Arc::new(Mutex::new(WorldState {
                landing: json!({ "runs": [], "entries": [], "orphans": [] }),
                runs: HashMap::new(),
                events: Vec::new(),
                dry: Vec::new(),
                reviewers: Vec::new(),
                prompts: Vec::new(),
                dropped: Vec::new(),
                opened: Vec::new(),
                landed: Vec::new(),
                time: 100.0,
                active: None,
            })),
            dry_hook: Mutex::new(None),
            reviewer_hook: Mutex::new(None),
            stop_hook: Mutex::new(None),
            drop_hook: Mutex::new(None),
            open_pr_hook: Mutex::new(None),
            land_hook: Mutex::new(None),
            publish_hook: Mutex::new(None),
        })
    }

    fn ws(&self) -> MutexGuard<'_, WorldState> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl GroupDeps for FakeDeps {
    fn publish(&self, landing: Value) {
        self.ws()
            .events
            .push(json!({ "type": "landing", "landing": landing.clone() }));
        let has_hook = self.publish_hook.lock().unwrap().is_some();
        if has_hook {
            // Take or call through a raw Arc? Let's hold lock? No, avoid holding lock during reentrant publish!
            // Instead we store Arc<dyn Fn> — let's keep publish_hook as Arc<dyn Fn> below if needed.
            if let Some(h) = self.publish_hook.lock().unwrap().as_ref() {
                h(landing);
            }
        }
    }

    fn run(&self, id: &str) -> Option<Value> {
        self.ws().runs.get(id).cloned()
    }

    fn active_for<'a>(&'a self, _repo_id: &'a str) -> Fut<'a, Option<Value>> {
        let active = self.ws().active.clone();
        Box::pin(async move { active })
    }

    fn dry_gates<'a>(&'a self, origin: &'a str) -> Fut<'a, Result<Value, String>> {
        if let Some(f) = self.dry_hook.lock().unwrap().as_ref() {
            return f(origin);
        }
        let origin = origin.to_string();
        self.ws().dry.push(origin.clone());
        Box::pin(async move {
            Ok(json!({
                "branch": format!("run/{origin}"),
                "base": "base",
                "head": origin,
                "gates": { "ok": true },
                "minimum": 0.8
            }))
        })
    }

    fn start_reviewer<'a>(
        &'a self,
        group: Value,
        prompt: String,
        current: CurrentFn,
    ) -> Fut<'a, Result<Option<Value>, String>> {
        if let Some(f) = self.reviewer_hook.lock().unwrap().as_ref() {
            return f(group, prompt, current);
        }
        let mut ws = self.ws();
        let idx = ws.reviewers.len();
        let run = run_of(&format!("review-{idx}"), "working");
        ws.reviewers.push(field(&group, "id"));
        ws.prompts.push(prompt);
        ws.runs.insert(field(&run, "id"), run.clone());
        Box::pin(async move { Ok(Some(run)) })
    }

    fn stop_reviewer<'a>(&'a self, id: &'a str) -> Fut<'a, ()> {
        if let Some(f) = self.stop_hook.lock().unwrap().as_ref() {
            return f(id);
        }
        self.ws().runs.remove(id);
        Box::pin(async {})
    }

    fn drop_member<'a>(&'a self, origin: &'a str, why: &'a str) -> Fut<'a, Result<(), String>> {
        if let Some(f) = self.drop_hook.lock().unwrap().as_ref() {
            return f(origin, why);
        }
        let mut ws = self.ws();
        ws.dropped.push(origin.to_string());
        if let Some(runs) = ws.landing.get_mut("runs").and_then(Value::as_array_mut) {
            runs.retain(|r| str_at(r, "id") != Some(origin));
        }
        Box::pin(async { Ok(()) })
    }

    fn open_pr<'a>(&'a self, origin: &'a str) -> Fut<'a, Result<(), String>> {
        if let Some(f) = self.open_pr_hook.lock().unwrap().as_ref() {
            return f(origin);
        }
        self.ws().opened.push(origin.to_string());
        Box::pin(async { Ok(()) })
    }

    fn land<'a>(&'a self, origin: &'a str) -> Fut<'a, Result<(), String>> {
        if let Some(f) = self.land_hook.lock().unwrap().as_ref() {
            return f(origin);
        }
        self.ws().landed.push(origin.to_string());
        Box::pin(async { Ok(()) })
    }

    fn landing_info(&self) -> Value {
        self.ws().landing.clone()
    }

    fn now(&self) -> f64 {
        self.ws().time
    }
}

struct World {
    _tmp: tempfile::TempDir,
    dir: String,
    deps: Arc<FakeDeps>,
    hub: Arc<GroupHub>,
}

impl Drop for World {
    fn drop(&mut self) {
        self.hub.detach();
    }
}

impl World {
    async fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_str().unwrap().to_string();
        let deps = FakeDeps::new();
        let hub = GroupHub::new(deps.clone(), dir.clone());
        hub.adopt().await;
        Self {
            _tmp: tmp,
            dir,
            deps,
            hub,
        }
    }

    async fn create(
        &self,
        ids: &[&str],
        auto_land: bool,
        pr: bool,
        reviewers: Option<u8>,
    ) -> String {
        let group = self
            .hub
            .create(CreateGroup {
                repo_id: "repo".into(),
                repo_path: "/no-repo".into(),
                action: "propose".into(),
                note: "task".into(),
                auto_land,
                expected_members: ids.len(),
                started_at: 1.0,
                pr,
                reviewers,
            })
            .await
            .unwrap();
        let gid = field(&group, "id");
        for id in ids {
            self.deps
                .ws()
                .landing
                .get_mut("runs")
                .unwrap()
                .as_array_mut()
                .unwrap()
                .push(rec_of(id, "ready"));
            self.hub
                .add_member(
                    &gid,
                    GroupMember {
                        run: (*id).into(),
                        origin: (*id).into(),
                        profile: None,
                    },
                )
                .await
                .unwrap();
        }
        self.hub.idle().await;
        gid
    }

    async fn post(&self, sub: &str, body: Value) -> (u16, Value) {
        let path = format!("/api/groups/{sub}");
        let raw = body.to_string();
        match self.hub.handle(&Method::POST, &path, raw.as_bytes()).await {
            Ok(v) | Err(v) => v,
        }
    }

    fn current(&self, id: &str) -> Value {
        self.hub
            .info()
            .into_iter()
            .find(|g| str_at(g, "id") == Some(id))
            .expect("group absent")
    }

    async fn finish_review(&self, id: &str, text: &str) {
        let rev_id = self
            .current(id)
            .get("review")
            .and_then(|r| str_at(r, "run"))
            .expect("review absent")
            .to_string();
        let mut run = run_of(&rev_id, "done");
        run["result"] = json!({ "text": text, "durationMs": 1, "turns": 1 });
        self.deps.ws().runs.insert(rev_id, run.clone());
        self.hub.on_run(&run);
        self.hub.idle().await;
    }

    async fn finish_second(&self, id: &str, text: &str) {
        let rev_id = self
            .current(id)
            .get("secondReview")
            .and_then(|r| str_at(r, "run"))
            .expect("second review absent")
            .to_string();
        let mut run = run_of(&rev_id, "done");
        run["result"] = json!({ "text": text, "durationMs": 1, "turns": 1 });
        self.deps.ws().runs.insert(rev_id, run.clone());
        self.hub.on_run(&run);
        self.hub.idle().await;
    }

    fn read_disk(&self, id: &str) -> Value {
        let text = std::fs::read_to_string(join(&self.dir, &format!("{id}.json"))).unwrap();
        serde_json::from_str(&text).unwrap()
    }
}

#[test]
fn parse_shortstat_handles_singular_plural_and_partial() {
    assert_eq!(parse_shortstat(""), (0, 0, 0));
    assert_eq!(
        parse_shortstat(" 1 file changed, 1 insertion(+)\n"),
        (1, 1, 0)
    );
    assert_eq!(
        parse_shortstat(" 3 files changed, 12 insertions(+), 4 deletions(-)\n"),
        (3, 12, 4)
    );
    assert_eq!(
        parse_shortstat(" 2 files changed, 1 deletion(-)\n"),
        (2, 0, 1)
    );
}

#[tokio::test]
async fn create_is_durable_before_fanout_and_no_member_is_scored_before_all_are_added() {
    let w = World::new().await;
    let group = w
        .hub
        .create(CreateGroup {
            repo_id: "repo".into(),
            repo_path: "/no-repo".into(),
            action: "propose".into(),
            note: "task".into(),
            auto_land: false,
            expected_members: 2,
            started_at: 1.0,
            pr: false,
            reviewers: None,
        })
        .await
        .unwrap();
    let gid = field(&group, "id");
    let saved = w.read_disk(&gid);
    assert_eq!(saved["expectedMembers"], json!(2));
    assert_eq!(saved["members"], json!([]));
    assert_eq!(saved["state"], json!("working"));
    w.deps.ws().landing["runs"]
        .as_array_mut()
        .unwrap()
        .push(rec_of("a", "ready"));
    w.hub
        .add_member(
            &gid,
            GroupMember {
                run: "a".into(),
                origin: "a".into(),
                profile: None,
            },
        )
        .await
        .unwrap();
    w.hub.idle().await;
    assert!(w.deps.ws().dry.is_empty());
    assert!(w.deps.ws().reviewers.is_empty());
}

#[tokio::test]
async fn scores_in_member_start_order_with_one_dry_pass_per_repo_and_one_reviewer() {
    let w = World::new().await;
    let gate = Deferred::new();
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let order = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let gate = gate.clone();
        let active = active.clone();
        let peak = peak.clone();
        let order = order.clone();
        *w.deps.dry_hook.lock().unwrap() = Some(Box::new(move |origin| {
            let origin = origin.to_string();
            let gate = gate.clone();
            let active = active.clone();
            let peak = peak.clone();
            let order = order.clone();
            Box::pin(async move {
                let n = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(n, Ordering::SeqCst);
                order.lock().unwrap().push(format!("start {origin}"));
                if origin == "a" {
                    gate.wait().await;
                }
                order.lock().unwrap().push(format!("end {origin}"));
                active.fetch_sub(1, Ordering::SeqCst);
                Ok(json!({
                    "branch": format!("run/{origin}"),
                    "base": "base",
                    "head": origin,
                    "gates": { "ok": true },
                    "minimum": if origin == "a" { 0.8 } else { 0.1 }
                }))
            })
        }));
    }
    let creating = w.create(&["a", "b"], false, false, None);
    let hub = w.hub.clone();
    let deps = w.deps.clone();
    let gate2 = gate.clone();
    let driver = async move {
        gate2.until_waited().await;
        let info = deps.ws().landing.clone();
        hub.on_landing(info.clone());
        hub.on_landing(info);
        gate2.release();
    };
    let (id, ()) = tokio::join!(creating, driver);
    assert_eq!(peak.load(Ordering::SeqCst), 1);
    assert_eq!(
        *order.lock().unwrap(),
        vec!["start a", "end a", "start b", "end b"]
    );
    assert_eq!(w.current(&id)["minimum"], json!(0.8));
    assert_eq!(w.deps.ws().reviewers, vec![id.clone()]);
    w.finish_review(&id, &comparison(&["run/b", "run/a"])).await;
    let cur = w.current(&id);
    assert_eq!(cur["state"], json!("picked"));
    assert_eq!(cur["winner"], json!("b"));
    assert_eq!(cur["pickedBy"], json!("reviewer"));
    assert!(w.deps.ws().landed.is_empty());
}

#[tokio::test]
async fn all_non_ready_members_need_help_without_dry_passes() {
    let w = World::new().await;
    {
        let mut ws = w.deps.ws();
        let runs = ws.landing["runs"].as_array_mut().unwrap();
        runs.push(rec_of("a", "nothing"));
        runs.push(rec_of("b", "uncommitted"));
    }
    let g = w
        .hub
        .create(CreateGroup {
            repo_id: "repo".into(),
            repo_path: "/no-repo".into(),
            action: "propose".into(),
            note: "task".into(),
            auto_land: false,
            expected_members: 2,
            started_at: 1.0,
            pr: false,
            reviewers: None,
        })
        .await
        .unwrap();
    let gid = field(&g, "id");
    for origin in ["a", "b"] {
        w.hub
            .add_member(
                &gid,
                GroupMember {
                    run: origin.into(),
                    origin: origin.into(),
                    profile: None,
                },
            )
            .await
            .unwrap();
    }
    w.hub.idle().await;
    let cur = w.current(&gid);
    assert_eq!(cur["state"], json!("needs-you"));
    assert_eq!(cur["reason"], json!("nothing to pick from"));
    assert!(w.deps.ws().dry.is_empty());
}

#[tokio::test]
async fn one_eligible_member_wins_without_a_reviewer_and_only_its_current_auto_sort_can_land() {
    let w = World::new().await;
    *w.deps.dry_hook.lock().unwrap() = Some(Box::new(|origin| {
        let origin = origin.to_string();
        Box::pin(async move {
            Ok(json!({
                "branch": format!("run/{origin}"),
                "base": "base",
                "head": origin,
                "gates": { "ok": origin == "b" },
                "minimum": 0.8
            }))
        })
    }));
    let id = w.create(&["a", "b"], true, false, None).await;
    assert_eq!(w.current(&id)["state"], json!("picked"));
    assert_eq!(w.current(&id)["winner"], json!("b"));
    assert!(w.deps.ws().reviewers.is_empty());
    assert_eq!(w.deps.ws().landed, vec!["b"]);
    assert_eq!(w.read_disk(&id)["state"], json!("picked"));
}

#[tokio::test]
async fn land_and_approve_sorts_wait_for_eric_with_auto_land_enabled() {
    for verdict in ["land", "approve"] {
        let w = World::new().await;
        let mut rec = rec_of("a", "ready");
        rec["review"]["verdict"] = json!(verdict);
        w.deps.ws().landing["runs"]
            .as_array_mut()
            .unwrap()
            .push(rec);
        let g = w
            .hub
            .create(CreateGroup {
                repo_id: "repo".into(),
                repo_path: "/no-repo".into(),
                action: "propose".into(),
                note: "task".into(),
                auto_land: true,
                expected_members: 1,
                started_at: 1.0,
                pr: false,
                reviewers: None,
            })
            .await
            .unwrap();
        let gid = field(&g, "id");
        w.hub
            .add_member(
                &gid,
                GroupMember {
                    run: "a".into(),
                    origin: "a".into(),
                    profile: None,
                },
            )
            .await
            .unwrap();
        w.hub.idle().await;
        assert_eq!(w.current(&gid)["winner"], json!("a"), "{verdict}");
        assert!(w.deps.ws().landed.is_empty(), "{verdict}");
    }
}

#[tokio::test]
async fn scenario_mean_uses_first_minimum_even_when_every_individual_scenario_passed() {
    let w = World::new().await;
    *w.deps.dry_hook.lock().unwrap() = Some(Box::new(|origin| {
        let origin = origin.to_string();
        Box::pin(async move {
            Ok(json!({
                "branch": format!("run/{origin}"),
                "base": "base",
                "head": origin,
                "gates": { "ok": true },
                "minimum": if origin == "a" { 0.8 } else { 0.1 },
                "scenarios": { "score": 0.6, "passed": 2, "total": 2 }
            }))
        })
    }));
    let id = w.create(&["a", "b"], false, false, None).await;
    assert_eq!(w.current(&id)["state"], json!("needs-you"));
    assert_eq!(
        w.current(&id)["reason"],
        json!("no member passed the gates")
    );
    assert!(w.deps.ws().reviewers.is_empty());
    assert_eq!(
        w.post("pick", json!({ "group": id, "run": "b" })).await.0,
        409
    );
}

#[tokio::test]
async fn invalid_compare_needs_eric() {
    for text in [
        "No block. Closing.".to_string(),
        "<<<compare nope >>>\nClosing.".to_string(),
        comparison(&["run/a"]),
        comparison(&["run/a", "run/stranger"]),
    ] {
        let w = World::new().await;
        let id = w.create(&["a", "b"], false, false, None).await;
        w.finish_review(&id, &text).await;
        let cur = w.current(&id);
        assert_eq!(cur["state"], json!("needs-you"));
        let expected = if text.contains("My closing") {
            "My closing words."
        } else {
            "Closing."
        };
        assert!(
            field(&cur, "reason").contains(expected),
            "got reason: {}",
            field(&cur, "reason")
        );
        assert!(cur.get("winner").is_none());
    }
}

#[tokio::test]
async fn pick_is_strict_pr_winner_opens_once_and_merged_snapshots_remove_losers_once() {
    let w = World::new().await;
    let id = w.create(&["a", "b"], true, true, None).await;
    assert_eq!(
        w.post("pick", json!({ "group": id, "run": "stranger" }))
            .await
            .0,
        400
    );
    assert_eq!(
        w.post("pick", json!({ "group": id, "run": "a" })).await.0,
        200
    );
    assert_eq!(w.deps.ws().opened, vec!["a"]);
    assert!(w.deps.ws().landed.is_empty());
    w.hub.on_prs(vec![merged_pr("a")]);
    w.hub.idle().await;
    assert_eq!(w.current(&id)["state"], json!("landed"));
    assert_eq!(w.deps.ws().dropped, vec!["b"]);
    let count = w.deps.ws().events.len();
    w.hub.on_prs(vec![merged_pr("a")]);
    let landing = w.deps.ws().landing.clone();
    w.hub.on_landing(landing);
    w.hub.idle().await;
    assert_eq!(w.deps.ws().dropped, vec!["b"]);
    assert_eq!(w.deps.ws().events.len(), count);
}

#[tokio::test]
async fn landing_sent_back_reason_survives_repeated_snapshots() {
    let w = World::new().await;
    let id = w.create(&["a", "b"], false, false, None).await;
    w.finish_review(&id, &comparison(&["run/b", "run/a"])).await;
    let mut entry = rec_of("b", "red");
    entry["reason"] = json!("tests broke after rebase");
    entry["tries"] = json!(0);
    entry["queuedAt"] = json!(1);
    entry["updatedAt"] = json!(2);
    w.deps.ws().landing["entries"]
        .as_array_mut()
        .unwrap()
        .push(entry);
    let landing = w.deps.ws().landing.clone();
    w.hub.on_landing(landing.clone());
    w.hub.idle().await;
    assert_eq!(w.current(&id)["state"], json!("needs-you"));
    assert_eq!(w.current(&id)["reason"], json!("tests broke after rebase"));
    let count = w.deps.ws().events.len();
    w.hub.on_landing(landing);
    w.hub.idle().await;
    assert_eq!(w.deps.ws().events.len(), count);
    assert!(w.deps.ws().dropped.is_empty());
}

#[tokio::test]
async fn drop_keeps_requested_members_for_24_hours_expiry_is_durable_and_does_not_repeat() {
    let w = World::new().await;
    let id = w.create(&["a", "b"], false, false, None).await;
    assert_eq!(
        w.post("drop", json!({ "group": id, "keep": ["b"] }))
            .await
            .0,
        200
    );
    assert_eq!(w.deps.ws().dropped, vec!["a"]);
    assert_eq!(
        w.current(&id)["keptUntil"],
        json!({ "b": 100 + LOSER_KEEP })
    );
    w.deps.ws().time = (100 + LOSER_KEEP) as f64;
    w.hub.sweep().await;
    assert_eq!(w.deps.ws().dropped, vec!["a", "b"]);
    w.hub.sweep().await;
    assert_eq!(w.deps.ws().dropped, vec!["a", "b"]);
    assert_eq!(w.current(&id)["keptUntil"], json!({}));
}

#[tokio::test]
async fn restart_incomplete_fanout_needs_help_while_complete_scoring_restart_reuses_completed_passes()
 {
    let w = World::new().await;
    let g = w
        .hub
        .create(CreateGroup {
            repo_id: "repo".into(),
            repo_path: "/no-repo".into(),
            action: "propose".into(),
            note: "task".into(),
            auto_land: false,
            expected_members: 2,
            started_at: 1.0,
            pr: false,
            reviewers: None,
        })
        .await
        .unwrap();
    let gid = field(&g, "id");
    {
        let mut ws = w.deps.ws();
        let runs = ws.landing["runs"].as_array_mut().unwrap();
        runs.push(rec_of("a", "ready"));
        runs.push(rec_of("b", "ready"));
    }
    w.hub
        .add_member(
            &gid,
            GroupMember {
                run: "a".into(),
                origin: "a".into(),
                profile: None,
            },
        )
        .await
        .unwrap();
    w.hub.detach();
    w.hub.adopt().await;
    w.hub.idle().await;
    assert_eq!(w.current(&gid)["state"], json!("needs-you"));
    assert_eq!(w.current(&gid)["reason"], json!("group start was cut off"));
    assert!(w.deps.ws().dry.is_empty());

    let mut saved = g.as_object().cloned().unwrap();
    saved.insert(
        "members".into(),
        json!([
            { "origin": "a", "run": "a", "profile": null },
            { "origin": "b", "run": "b", "profile": null }
        ]),
    );
    saved.insert("state".into(), json!("scoring"));
    saved.insert("minimum".into(), json!(0.8));
    saved.insert(
        "scores".into(),
        json!({
            "a": { "branch": "run/a", "base": "base", "state": "ready", "gates": { "ok": true } },
            "b": { "branch": "run/b", "base": "base", "state": "ready" }
        }),
    );
    w.hub.detach();
    std::fs::write(
        join(&w.dir, &format!("{gid}.json")),
        Value::Object(saved).to_string(),
    )
    .unwrap();
    w.hub.adopt().await;
    w.hub.idle().await;
    assert_eq!(w.deps.ws().dry, vec!["b"]);
    assert_eq!(w.deps.ws().reviewers, vec![gid.clone()]);
    w.hub.detach();
    w.hub.adopt().await;
    w.hub.idle().await;
    assert_eq!(w.deps.ws().reviewers, vec![gid]);
}

#[tokio::test]
async fn detach_fences_a_delayed_dry_result_remove_and_readopt_cannot_resurrect_it() {
    let w = World::new().await;
    let gate = Deferred::new();
    {
        let gate = gate.clone();
        *w.deps.dry_hook.lock().unwrap() = Some(Box::new(move |origin| {
            let origin = origin.to_string();
            let gate = gate.clone();
            Box::pin(async move {
                gate.wait().await;
                Ok(json!({
                    "branch": format!("run/{origin}"),
                    "base": "base",
                    "head": origin,
                    "gates": { "ok": true },
                    "minimum": 1
                }))
            })
        }));
    }
    let creating = w.create(&["a", "b"], false, false, None);
    let hub = w.hub.clone();
    let gate2 = gate.clone();
    let detacher = async move {
        gate2.until_waited().await;
        hub.detach();
        gate2.release();
    };
    let (id, ()) = tokio::join!(creating, detacher);
    assert_eq!(w.current(&id)["state"], json!("scoring"));
    assert!(w.deps.ws().reviewers.is_empty());
    w.hub.adopt().await;
    w.hub.idle().await;
    w.hub.remove(&id).await.unwrap();
    w.hub.detach();
    w.hub.adopt().await;
    assert!(w.hub.info().is_empty());
}

#[tokio::test]
async fn routes_validate_all_surfaced_bodies() {
    let w = World::new().await;
    let id = w.create(&["a", "b"], false, false, None).await;
    for body in [
        json!(null),
        json!([]),
        json!({}),
        json!({ "group": id, "keep": "b" }),
        json!({ "group": id, "keep": [1] }),
        json!({ "group": id, "keep": ["other"] }),
    ] {
        assert_eq!(w.post("drop", body).await.0, 400);
    }
    assert_eq!(w.post("review", json!({ "group": 1 })).await.0, 400);
    assert_eq!(
        w.post("pick", json!({ "group": id, "run": 1 })).await.0,
        400
    );
    let (status, got) = w
        .hub
        .handle(&Method::GET, "/api/groups", b"")
        .await
        .unwrap();
    assert_eq!(status, 200);
    assert_eq!(got, Value::Array(w.hub.info()));
}

#[tokio::test]
async fn separate_groups_in_one_repo_share_a_serial_dry_pass_loop() {
    let w = World::new().await;
    let gate = Deferred::new();
    let order = Arc::new(Mutex::new(Vec::<String>::new()));
    let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
    {
        let gate = gate.clone();
        let order = order.clone();
        let first = first.clone();
        *w.deps.dry_hook.lock().unwrap() = Some(Box::new(move |origin| {
            let origin = origin.to_string();
            let gate = gate.clone();
            let order = order.clone();
            let first = first.clone();
            Box::pin(async move {
                order.lock().unwrap().push(format!("start {origin}"));
                if first.swap(false, Ordering::SeqCst) {
                    gate.wait().await;
                }
                order.lock().unwrap().push(format!("end {origin}"));
                Ok(json!({
                    "branch": format!("run/{origin}"),
                    "base": "base",
                    "head": origin,
                    "gates": { "ok": false },
                    "minimum": 1
                }))
            })
        }));
    }
    for origin in ["a", "b"] {
        let g = w
            .hub
            .create(CreateGroup {
                repo_id: "repo".into(),
                repo_path: "/no-repo".into(),
                action: "propose".into(),
                note: origin.into(),
                auto_land: false,
                expected_members: 1,
                started_at: 1.0,
                pr: false,
                reviewers: None,
            })
            .await
            .unwrap();
        w.deps.ws().landing["runs"]
            .as_array_mut()
            .unwrap()
            .push(rec_of(origin, "ready"));
        w.hub
            .add_member(
                &field(&g, "id"),
                GroupMember {
                    run: origin.into(),
                    origin: origin.into(),
                    profile: None,
                },
            )
            .await
            .unwrap();
    }
    gate.until_waited().await;
    assert_eq!(*order.lock().unwrap(), vec!["start a"]);
    gate.release();
    w.hub.idle().await;
    assert_eq!(
        *order.lock().unwrap(),
        vec!["start a", "end a", "start b", "end b"]
    );
}

#[tokio::test]
async fn checkout_run_holds_review_and_duplicate_review_requests_start_one_reviewer() {
    let w = World::new().await;
    w.deps.ws().active = Some(run_of("checkout", "working"));
    let id = w.create(&["a", "b"], false, false, None).await;
    assert_eq!(w.current(&id)["state"], json!("reviewing"));
    assert!(w.deps.ws().reviewers.is_empty());
    assert_eq!(w.post("review", json!({ "group": id })).await.0, 200);
    w.hub.idle().await;
    assert!(w.deps.ws().reviewers.is_empty());
    w.deps.ws().active = None;
    w.hub.on_run(&run_of("checkout", "done"));
    let landing = w.deps.ws().landing.clone();
    w.hub.on_landing(landing);
    w.hub.idle().await;
    let (r1, r2) = tokio::join!(
        w.post("review", json!({ "group": id })),
        w.post("review", json!({ "group": id })),
    );
    assert_eq!(r1.0, 200);
    assert_eq!(r2.0, 200);
    w.hub.idle().await;
    assert_eq!(w.deps.ws().reviewers, vec![id]);
}

#[tokio::test]
async fn missing_reviewer_restarts_once_after_adoption() {
    let w = World::new().await;
    let id = w.create(&["a", "b"], false, false, None).await;
    let original = w.current(&id)["review"]["run"]
        .as_str()
        .unwrap()
        .to_string();
    w.hub.detach();
    w.deps.ws().runs.remove(&original);
    w.hub.adopt().await;
    w.hub.idle().await;
    assert_eq!(w.deps.ws().reviewers, vec![id.clone(), id]);
    let count = w.deps.ws().reviewers.len();
    let landing = w.deps.ws().landing.clone();
    w.hub.on_landing(landing);
    w.hub.idle().await;
    assert_eq!(w.deps.ws().reviewers.len(), count);
}

#[tokio::test]
async fn delayed_reviewer_cannot_resurrect_a_removed_group() {
    let w = World::new().await;
    let gate = Deferred::new();
    {
        let gate = gate.clone();
        *w.deps.reviewer_hook.lock().unwrap() = Some(Box::new(move |_, _, _| {
            let gate = gate.clone();
            Box::pin(async move {
                gate.wait().await;
                Ok(Some(run_of("late", "working")))
            })
        }));
    }
    let creating = w.create(&["a", "b"], false, false, None);
    let hub = w.hub.clone();
    let gate2 = gate.clone();
    let remover = async move {
        gate2.until_waited().await;
        let id = field(&hub.info()[0], "id");
        hub.remove(&id).await.unwrap();
        gate2.release();
    };
    let (_, ()) = tokio::join!(creating, remover);
    assert!(w.hub.info().is_empty());
    w.hub.detach();
    w.hub.adopt().await;
    w.hub.idle().await;
    assert!(w.hub.info().is_empty());
}

#[tokio::test]
async fn cleanup_failure_remains_durable_retries_after_restart_then_does_not_repeat() {
    let w = World::new().await;
    let fail = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let removed = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let fail = fail.clone();
        let removed = removed.clone();
        *w.deps.drop_hook.lock().unwrap() = Some(Box::new(move |origin, _| {
            let origin = origin.to_string();
            let fail = fail.clone();
            let removed = removed.clone();
            Box::pin(async move {
                if fail.load(Ordering::SeqCst) {
                    return Err("busy worktree".into());
                }
                removed.lock().unwrap().push(origin);
                Ok(())
            })
        }));
    }
    let id = w.create(&["a", "b"], false, false, None).await;
    w.post("drop", json!({ "group": id, "keep": ["b"] })).await;
    assert_eq!(w.current(&id)["keptUntil"]["a"], json!(100));
    assert!(removed.lock().unwrap().is_empty());
    w.hub.detach();
    fail.store(false, Ordering::SeqCst);
    w.hub.adopt().await;
    w.hub.idle().await;
    assert_eq!(*removed.lock().unwrap(), vec!["a"]);
    assert!(w.current(&id)["keptUntil"].get("a").is_none());
    let landing = w.deps.ws().landing.clone();
    w.hub.on_landing(landing);
    w.hub.idle().await;
    assert_eq!(*removed.lock().unwrap(), vec!["a"]);
}

#[tokio::test]
async fn landing_a_winner_cleans_losers_and_synchronous_publish_reentry_reaches_fixed_point() {
    let w = World::new().await;
    let id = w.create(&["a", "b"], false, false, None).await;
    w.finish_review(&id, &comparison(&["run/b", "run/a"])).await;
    {
        let hub = w.hub.clone();
        *w.deps.publish_hook.lock().unwrap() = Some(Box::new(move |landing| {
            hub.on_landing(landing);
        }));
    }
    let mut entry = rec_of("b", "landed");
    entry["tries"] = json!(0);
    entry["queuedAt"] = json!(1);
    entry["updatedAt"] = json!(2);
    w.deps.ws().landing["entries"]
        .as_array_mut()
        .unwrap()
        .push(entry);
    let landing = w.deps.ws().landing.clone();
    w.hub.on_landing(landing.clone());
    w.hub.idle().await;
    assert_eq!(w.current(&id)["state"], json!("landed"));
    assert_eq!(w.deps.ws().dropped, vec!["a"]);
    let count = w.deps.ws().events.len();
    w.hub.on_landing(landing);
    w.hub.idle().await;
    assert_eq!(w.deps.ws().events.len(), count);
}

#[tokio::test]
async fn dry_failure_needs_help_detached_refuses_mutations_damaged_disk_cannot_run() {
    let w = World::new().await;
    *w.deps.dry_hook.lock().unwrap() = Some(Box::new(|_| {
        Box::pin(async { Err("dry unavailable".into()) })
    }));
    let id = w.create(&["a", "b"], false, false, None).await;
    assert_eq!(w.current(&id)["state"], json!("needs-you"));
    assert_eq!(w.current(&id)["reason"], json!("dry unavailable"));
    w.hub.detach();
    assert_eq!(w.post("drop", json!({ "group": id })).await.0, 503);
    let mut bad = w.current(&id);
    bad["members"] = json!([{ "run": "x", "origin": 42, "profile": null }]);
    std::fs::write(join(&w.dir, &format!("{id}.json")), bad.to_string()).unwrap();
    w.hub.adopt().await;
    w.hub.idle().await;
    assert!(w.hub.info().is_empty());
}

#[tokio::test]
async fn restart_working_group_rereads_every_member_and_waits_until_last_settles() {
    let w = World::new().await;
    let g = w
        .hub
        .create(CreateGroup {
            repo_id: "repo".into(),
            repo_path: "/no-repo".into(),
            action: "propose".into(),
            note: "task".into(),
            auto_land: false,
            expected_members: 2,
            started_at: 1.0,
            pr: false,
            reviewers: None,
        })
        .await
        .unwrap();
    let gid = field(&g, "id");
    for origin in ["a", "b"] {
        w.deps.ws().landing["runs"]
            .as_array_mut()
            .unwrap()
            .push(rec_of(origin, "working"));
        w.hub
            .add_member(
                &gid,
                GroupMember {
                    run: origin.into(),
                    origin: origin.into(),
                    profile: None,
                },
            )
            .await
            .unwrap();
    }
    w.hub.idle().await;
    w.hub.detach();
    w.deps.ws().landing["runs"][0] = rec_of("a", "ready");
    w.hub.adopt().await;
    w.hub.idle().await;
    assert_eq!(w.current(&gid)["state"], json!("working"));
    assert!(w.deps.ws().dry.is_empty());
    w.deps.ws().landing["runs"][1] = rec_of("b", "ready");
    let landing = w.deps.ws().landing.clone();
    w.hub.on_landing(landing);
    w.hub.idle().await;
    assert_eq!(w.deps.ws().dry, vec!["a", "b"]);
    assert_eq!(w.deps.ws().reviewers, vec![gid]);
}

#[tokio::test]
async fn winner_is_durable_before_automatic_landing_effect() {
    let w = World::new().await;
    let observed = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let hub = w.hub.clone();
        let dir = w.dir.clone();
        let observed = observed.clone();
        *w.deps.land_hook.lock().unwrap() = Some(Box::new(move |origin| {
            let origin = origin.to_string();
            let hub = hub.clone();
            let dir = dir.clone();
            let observed = observed.clone();
            Box::pin(async move {
                let group = hub.info()[0].clone();
                let gid = field(&group, "id");
                let text = std::fs::read_to_string(join(&dir, &format!("{gid}.json"))).unwrap();
                let saved: Value = serde_json::from_str(&text).unwrap();
                assert_eq!(saved["state"], json!("picked"));
                assert_eq!(saved["winner"], json!(origin));
                observed.lock().unwrap().push(origin);
                Ok(())
            })
        }));
    }
    w.create(&["a"], true, false, None).await;
    assert_eq!(*observed.lock().unwrap(), vec!["a"]);
}

#[tokio::test]
async fn member_fixing_during_dry_pass_cannot_win_from_old_ready_score() {
    let w = World::new().await;
    let gate = Deferred::new();
    {
        let gate = gate.clone();
        *w.deps.dry_hook.lock().unwrap() = Some(Box::new(move |origin| {
            let origin = origin.to_string();
            let gate = gate.clone();
            Box::pin(async move {
                gate.wait().await;
                Ok(json!({
                    "branch": format!("run/{origin}"),
                    "base": "base",
                    "head": origin,
                    "gates": { "ok": true },
                    "minimum": 1
                }))
            })
        }));
    }
    let creating = w.create(&["a"], false, false, None);
    let hub = w.hub.clone();
    let deps = w.deps.clone();
    let gate2 = gate.clone();
    let fixer = async move {
        gate2.until_waited().await;
        let mut fix = run_of("fix-a", "working");
        fix["branch"] = json!({
            "name": "run/a", "target": "main", "base": "base", "dir": "/no-tree",
            "state": "working", "origin": "a"
        });
        deps.ws().runs.insert("fix-a".into(), fix.clone());
        hub.on_run(&fix);
        gate2.release();
    };
    let (id, ()) = tokio::join!(creating, fixer);
    assert_eq!(w.current(&id)["state"], json!("working"));
    assert!(w.current(&id).get("winner").is_none());
}

#[tokio::test]
async fn fixing_a_member_discards_old_compare_and_starts_fresh_reviewer() {
    let w = World::new().await;
    let id = w.create(&["a", "b"], false, false, None).await;
    w.finish_review(&id, "old broken review").await;
    let mut fix = run_of("fix-a", "working");
    fix["branch"] = json!({
        "name": "run/a", "target": "main", "base": "base", "dir": "/no-tree",
        "state": "working", "origin": "a"
    });
    w.deps.ws().runs.insert("fix-a".into(), fix.clone());
    w.hub.on_run(&fix);
    w.hub.idle().await;
    let mut ready = fix;
    ready["status"] = json!("done");
    ready["branch"]["state"] = json!("ready");
    w.deps.ws().runs.insert("fix-a".into(), ready.clone());
    w.hub.on_run(&ready);
    w.hub.idle().await;
    assert_eq!(w.deps.ws().reviewers, vec![id.clone(), id.clone()]);
    assert_eq!(w.current(&id)["state"], json!("reviewing"));
}

#[tokio::test]
async fn eric_can_replace_undispatched_pick_and_cannot_replace_dispatched_winner() {
    let w = World::new().await;
    let id = w.create(&["a", "b"], false, false, None).await;
    w.finish_review(&id, &comparison(&["run/a", "run/b"])).await;
    assert_eq!(w.current(&id)["winner"], json!("a"));
    assert_eq!(
        w.post("pick", json!({ "group": id, "run": "b" })).await.0,
        200
    );
    assert_eq!(w.current(&id)["winner"], json!("b"));
    assert_eq!(w.current(&id)["pickedBy"], json!("eric"));
    assert_eq!(
        w.post("pick", json!({ "group": id, "run": "a" })).await.0,
        200
    );
    assert_eq!(w.read_disk(&id)["winner"], json!("a"));
    assert_eq!(w.read_disk(&id)["pickedBy"], json!("eric"));

    let mut entry = rec_of("a", "queued");
    entry["tries"] = json!(0);
    entry["queuedAt"] = json!(1);
    entry["updatedAt"] = json!(1);
    w.deps.ws().landing["entries"]
        .as_array_mut()
        .unwrap()
        .push(entry);
    assert_eq!(
        w.post("pick", json!({ "group": id, "run": "b" })).await.0,
        409
    );

    w.deps.ws().landing["entries"] = json!([]);
    w.deps.ws().landing["runs"][0]["pr"] = json!(12);
    assert_eq!(
        w.post("pick", json!({ "group": id, "run": "b" })).await.0,
        409
    );
}

#[tokio::test]
async fn restart_dispatches_durable_picked_pr_and_land_intents_once() {
    for kind in ["pr", "land"] {
        let w = World::new().await;
        let detached = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let hub = w.hub.clone();
            let detached = detached.clone();
            *w.deps.publish_hook.lock().unwrap() = Some(Box::new(move |landing| {
                if !detached.load(Ordering::SeqCst)
                    && list_at(&landing, "groups")
                        .iter()
                        .any(|g| str_at(g, "state") == Some("picked"))
                {
                    detached.store(true, Ordering::SeqCst);
                    hub.detach();
                }
            }));
        }
        let id = w.create(&["a"], true, kind == "pr", None).await;
        assert!(w.deps.ws().opened.is_empty());
        assert!(w.deps.ws().landed.is_empty());
        *w.deps.publish_hook.lock().unwrap() = None;

        let restored = GroupHub::new(w.deps.clone(), w.dir.clone());
        restored.adopt().await;
        restored.idle().await;
        assert_eq!(
            restored
                .info()
                .iter()
                .find(|g| str_at(g, "id") == Some(id.as_str()))
                .unwrap()["winner"],
            json!("a")
        );
        if kind == "pr" {
            assert_eq!(w.deps.ws().opened, vec!["a"]);
            assert!(w.deps.ws().landed.is_empty());
        } else {
            assert_eq!(w.deps.ws().landed, vec!["a"]);
            assert!(w.deps.ws().opened.is_empty());
        }
        restored.detach();
        restored.adopt().await;
        restored.idle().await;
        if kind == "pr" {
            assert_eq!(w.deps.ws().opened, vec!["a"]);
        } else {
            assert_eq!(w.deps.ws().landed, vec!["a"]);
        }
        restored.detach();
    }
}

#[tokio::test]
async fn restart_does_not_repeat_pr_or_land_after_effect_already_exists() {
    for kind in ["pr", "land"] {
        let w = World::new().await;
        let applied = Arc::new(Mutex::new(Vec::<String>::new()));
        let make_effect = |applied: Arc<Mutex<Vec<String>>>,
                           deps: Arc<FakeDeps>,
                           hub: Arc<GroupHub>|
         -> EffectHook {
            let is_pr = kind == "pr";
            Box::new(move |origin| {
                let origin = origin.to_string();
                let applied = applied.clone();
                let deps = deps.clone();
                let hub = hub.clone();
                Box::pin(async move {
                    applied.lock().unwrap().push(origin.clone());
                    {
                        let mut ws = deps.ws();
                        if is_pr {
                            let r = ws.landing["runs"]
                                .as_array_mut()
                                .unwrap()
                                .iter_mut()
                                .find(|r| str_at(r, "id") == Some(origin.as_str()))
                                .unwrap();
                            r["pr"] = json!(42);
                        } else {
                            let mut e = rec_of(&origin, "queued");
                            e["tries"] = json!(0);
                            e["queuedAt"] = json!(1);
                            e["updatedAt"] = json!(1);
                            ws.landing["entries"].as_array_mut().unwrap().push(e);
                        }
                    }
                    hub.detach();
                    Ok(())
                })
            })
        };
        if kind == "pr" {
            *w.deps.open_pr_hook.lock().unwrap() =
                Some(make_effect(applied.clone(), w.deps.clone(), w.hub.clone()));
        } else {
            *w.deps.land_hook.lock().unwrap() =
                Some(make_effect(applied.clone(), w.deps.clone(), w.hub.clone()));
        }
        w.create(&["a"], true, kind == "pr", None).await;
        assert_eq!(*applied.lock().unwrap(), vec!["a"]);
        let restored = GroupHub::new(w.deps.clone(), w.dir.clone());
        restored.adopt().await;
        restored.idle().await;
        assert_eq!(*applied.lock().unwrap(), vec!["a"]);
        restored.detach();
    }
}

#[tokio::test]
async fn pending_auto_land_intent_respects_updated_approval_sort_on_adoption() {
    let w = World::new().await;
    let detached = Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let hub = w.hub.clone();
        let detached = detached.clone();
        *w.deps.publish_hook.lock().unwrap() = Some(Box::new(move |landing| {
            if !detached.load(Ordering::SeqCst)
                && list_at(&landing, "groups")
                    .iter()
                    .any(|g| str_at(g, "state") == Some("picked"))
            {
                detached.store(true, Ordering::SeqCst);
                hub.detach();
            }
        }));
    }
    w.create(&["a"], true, false, None).await;
    *w.deps.publish_hook.lock().unwrap() = None;
    w.deps.ws().landing["runs"][0]["review"]["verdict"] = json!("approve");
    let restored = GroupHub::new(w.deps.clone(), w.dir.clone());
    restored.adopt().await;
    restored.idle().await;
    assert!(w.deps.ws().landed.is_empty());
    restored.detach();
}

#[tokio::test]
async fn in_flight_dispatch_refuses_replacement_and_same_winner_preserves_erics_pick() {
    let w = World::new().await;
    let began = Deferred::new();
    let release = Deferred::new();
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let began = began.clone();
        let release = release.clone();
        let calls = calls.clone();
        *w.deps.land_hook.lock().unwrap() = Some(Box::new(move |origin| {
            let origin = origin.to_string();
            let began = began.clone();
            let release = release.clone();
            let calls = calls.clone();
            Box::pin(async move {
                calls.lock().unwrap().push(origin);
                began.release();
                release.wait().await;
                Ok(())
            })
        }));
    }
    let id = w.create(&["a", "b"], true, false, None).await;
    let comp = comparison(&["run/b", "run/a"]);
    let finishing = w.finish_review(&id, &comp);
    let confirmed = Deferred::new();
    let mid = async {
        began.wait().await;
        // Different winner refused while dispatch is in flight
        assert_eq!(
            w.post("pick", json!({ "group": id, "run": "a" })).await.0,
            409
        );
        assert_eq!(w.current(&id)["winner"], json!("b"));
        // Confirming same winner preserves Eric's pick without replaying
        {
            let id_c = id.clone();
            let confirmed = confirmed.clone();
            *w.deps.publish_hook.lock().unwrap() = Some(Box::new(move |landing| {
                if list_at(&landing, "groups").iter().any(|g| {
                    str_at(g, "id") == Some(id_c.as_str()) && str_at(g, "pickedBy") == Some("eric")
                }) {
                    confirmed.release();
                }
            }));
        }
        let confirming = w.post("pick", json!({ "group": id, "run": "b" }));
        let releaser = async {
            confirmed.wait().await;
            release.release();
        };
        let (res, ()) = tokio::join!(confirming, releaser);
        assert_eq!(res.0, 200);
    };
    tokio::join!(finishing, mid);
    *w.deps.publish_hook.lock().unwrap() = None;
    w.hub.sweep().await;
    assert_eq!(w.current(&id)["pickedBy"], json!("eric"));
    assert_eq!(*calls.lock().unwrap(), vec!["b"]);
}

#[tokio::test]
async fn get_sse_and_post_omit_private_journal_while_disk_retains_it() {
    let w = World::new().await;
    let picked = w.create(&["a"], false, true, None).await;
    let (s1, b1) = w.post("pick", json!({ "group": picked, "run": "a" })).await;
    let (s2, b2) = w
        .post("drop", json!({ "group": picked, "keep": ["a"] }))
        .await;
    let reviewing = w.create(&["b", "c"], false, false, None).await;
    let (s3, b3) = w.post("review", json!({ "group": reviewing })).await;
    for (s, b) in [(s1, b1), (s2, b2), (s3, b3)] {
        assert_eq!(s, 200);
        assert!(b.get("_dispatch").is_none());
    }
    let (gs, gbody) = w
        .hub
        .handle(&Method::GET, "/api/groups", b"")
        .await
        .unwrap();
    assert_eq!(gs, 200);
    assert_eq!(gbody, Value::Array(w.hub.info()));
    for g in w.hub.info() {
        assert!(g.get("_dispatch").is_none());
    }
    for ev in &w.deps.ws().events {
        for g in list_at(&ev["landing"], "groups") {
            assert!(g.get("_dispatch").is_none());
        }
    }
    let persisted = w.read_disk(&picked);
    assert_eq!(persisted["state"], json!("dropped"));
    assert_eq!(
        persisted["_dispatch"],
        json!({ "winner": "a", "kind": "pr", "status": "done" })
    );
}

#[tokio::test]
async fn fresh_post_fix_winner_requeues_sent_back_branch_once_across_adoption() {
    let w = World::new().await;
    {
        let deps = w.deps.clone();
        *w.deps.land_hook.lock().unwrap() = Some(Box::new(move |origin| {
            let origin = origin.to_string();
            let deps = deps.clone();
            Box::pin(async move {
                let mut ws = deps.ws();
                ws.landed.push(origin.clone());
                let entries = ws.landing["entries"].as_array_mut().unwrap();
                if let Some(e) = entries
                    .iter_mut()
                    .find(|e| str_at(e, "id") == Some(origin.as_str()))
                {
                    e["state"] = json!("queued");
                } else {
                    let mut e = rec_of(&origin, "queued");
                    e["tries"] = json!(0);
                    e["queuedAt"] = json!(1);
                    e["updatedAt"] = json!(1);
                    entries.push(e);
                }
                Ok(())
            })
        }));
    }
    let id = w.create(&["a", "b"], true, false, None).await;
    w.finish_review(&id, &comparison(&["run/a", "run/b"])).await;
    {
        let mut ws = w.deps.ws();
        let e = &mut ws.landing["entries"][0];
        e["state"] = json!("red");
        e["reason"] = json!("old gate failure");
        e["updatedAt"] = json!(2);
    }
    let landing = w.deps.ws().landing.clone();
    w.hub.on_landing(landing);
    w.hub.idle().await;
    assert_eq!(w.current(&id)["state"], json!("needs-you"));

    let mut fixing = run_of("fix-a", "working");
    fixing["branch"] = json!({
        "name": "run/a", "target": "main", "base": "base", "dir": "/no-tree",
        "origin": "a", "state": "working"
    });
    w.deps.ws().runs.insert("fix-a".into(), fixing.clone());
    w.hub.on_run(&fixing);
    w.hub.idle().await;
    let mut ready = fixing;
    ready["status"] = json!("done");
    ready["branch"]["state"] = json!("ready");
    w.deps.ws().runs.insert("fix-a".into(), ready.clone());
    w.hub.on_run(&ready);
    w.hub.idle().await;

    let detached = Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let hub = w.hub.clone();
        let id_c = id.clone();
        let detached = detached.clone();
        *w.deps.publish_hook.lock().unwrap() = Some(Box::new(move |landing| {
            if !detached.load(Ordering::SeqCst)
                && list_at(&landing, "groups").iter().any(|g| {
                    str_at(g, "id") == Some(id_c.as_str()) && str_at(g, "state") == Some("picked")
                })
            {
                detached.store(true, Ordering::SeqCst);
                hub.detach();
            }
        }));
    }
    w.finish_review(&id, &comparison(&["run/a", "run/b"])).await;
    assert_eq!(w.deps.ws().landed, vec!["a"]);
    *w.deps.publish_hook.lock().unwrap() = None;
    w.hub.adopt().await;
    w.hub.idle().await;
    assert_eq!(w.deps.ws().landed, vec!["a", "a"]);
    assert_eq!(w.deps.ws().landing["entries"][0]["state"], json!("queued"));
    let landing = w.deps.ws().landing.clone();
    w.hub.on_landing(landing);
    w.hub.idle().await;
    w.hub.detach();
    w.hub.adopt().await;
    w.hub.idle().await;
    assert_eq!(w.deps.ws().landed, vec!["a", "a"]);
    {
        let mut ws = w.deps.ws();
        ws.landing["entries"][0]["state"] = json!("red");
        ws.landing["entries"][0]["updatedAt"] = json!(3);
    }
    let landing = w.deps.ws().landing.clone();
    w.hub.on_landing(landing);
    w.hub.idle().await;
    assert_eq!(w.current(&id)["state"], json!("needs-you"));
    assert_eq!(w.deps.ws().landed, vec!["a", "a"]);
}

#[tokio::test]
async fn manual_post_fix_selection_acknowledges_only_old_sent_back_snapshot() {
    let w = World::new().await;
    let id = w.create(&["a", "b"], false, false, None).await;
    w.finish_review(&id, &comparison(&["run/a", "run/b"])).await;
    let mut entry = rec_of("a", "red");
    entry["reason"] = json!("same gate failure");
    entry["tries"] = json!(0);
    entry["queuedAt"] = json!(1);
    entry["updatedAt"] = json!(2);
    w.deps.ws().landing["entries"]
        .as_array_mut()
        .unwrap()
        .push(entry);
    let landing = w.deps.ws().landing.clone();
    w.hub.on_landing(landing);
    w.hub.idle().await;

    let mut fixing = run_of("fix-a", "working");
    fixing["branch"] = json!({
        "name": "run/a", "target": "main", "base": "base", "dir": "/no-tree",
        "origin": "a", "state": "working"
    });
    w.deps.ws().runs.insert("fix-a".into(), fixing.clone());
    w.hub.on_run(&fixing);
    w.hub.idle().await;
    let mut ready = fixing;
    ready["status"] = json!("done");
    ready["branch"]["state"] = json!("ready");
    w.deps.ws().runs.insert("fix-a".into(), ready.clone());
    w.hub.on_run(&ready);
    w.hub.idle().await;
    w.finish_review(&id, &comparison(&["run/a", "run/b"])).await;
    let landing = w.deps.ws().landing.clone();
    w.hub.on_landing(landing);
    w.hub.idle().await;
    assert_eq!(w.current(&id)["state"], json!("picked"));
    w.hub.detach();
    w.hub.adopt().await;
    w.hub.idle().await;
    assert_eq!(w.current(&id)["state"], json!("picked"));
    assert!(w.deps.ws().landed.is_empty());
    assert!(w.deps.ws().opened.is_empty());
    w.deps.ws().landing["entries"][0]["updatedAt"] = json!(3);
    let landing = w.deps.ws().landing.clone();
    w.hub.on_landing(landing);
    w.hub.idle().await;
    assert_eq!(w.current(&id)["state"], json!("needs-you"));
    assert_eq!(w.current(&id)["reason"], json!("same gate failure"));
}

#[tokio::test]
async fn recovery_never_bypasses_waiting_or_judge_hold() {
    for state in ["waiting", "judge"] {
        let w = World::new().await;
        let detached = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let hub = w.hub.clone();
            let detached = detached.clone();
            *w.deps.publish_hook.lock().unwrap() = Some(Box::new(move |landing| {
                if !detached.load(Ordering::SeqCst)
                    && list_at(&landing, "groups")
                        .iter()
                        .any(|g| str_at(g, "state") == Some("picked"))
                {
                    detached.store(true, Ordering::SeqCst);
                    hub.detach();
                }
            }));
        }
        let id = w.create(&["a"], true, false, None).await;
        *w.deps.publish_hook.lock().unwrap() = None;
        let mut entry = rec_of("a", state);
        entry["reason"] = json!("held for an explicit decision");
        entry["tries"] = json!(0);
        entry["queuedAt"] = json!(1);
        entry["updatedAt"] = json!(2);
        w.deps.ws().landing["entries"]
            .as_array_mut()
            .unwrap()
            .push(entry);
        w.hub.adopt().await;
        w.hub.idle().await;
        assert_eq!(w.current(&id)["state"], json!("picked"));
        assert!(w.deps.ws().landed.is_empty());
        assert_eq!(w.deps.ws().landing["entries"][0]["state"], json!(state));
    }
}

#[tokio::test]
async fn checkout_hold_waits_for_recheck_and_checkout_filled_during_preflight_defers() {
    let w = World::new().await;
    w.deps.ws().active = Some(run_of("in-the-way", "working"));
    let id = w.create(&["a", "b"], false, false, None).await;
    assert_eq!(w.current(&id)["state"], json!("reviewing"));
    assert!(w.deps.ws().reviewers.is_empty());
    w.deps.ws().active = None;
    w.hub.recheck("repo");
    w.hub.recheck("repo");
    w.hub.idle().await;
    assert_eq!(w.deps.ws().reviewers, vec![id]);

    // Checkout filled during preflight defers instead of failing
    let w2 = World::new().await;
    let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
    {
        let deps = w2.deps.clone();
        let first = first.clone();
        *w2.deps.reviewer_hook.lock().unwrap() = Some(Box::new(move |group, prompt, _| {
            let deps = deps.clone();
            let first = first.clone();
            Box::pin(async move {
                if first.swap(false, Ordering::SeqCst) {
                    deps.ws().active = Some(run_of("in-the-way", "working"));
                    return Err("checkout became busy".into());
                }
                let mut ws = deps.ws();
                let idx = ws.reviewers.len();
                let run = run_of(&format!("review-{idx}"), "working");
                ws.reviewers.push(field(&group, "id"));
                ws.prompts.push(prompt);
                ws.runs.insert(field(&run, "id"), run.clone());
                Ok(Some(run))
            })
        }));
    }
    let id2 = w2.create(&["a", "b"], false, false, None).await;
    assert_eq!(w2.current(&id2)["state"], json!("reviewing"));
    assert!(w2.current(&id2).get("reason").is_none());
    assert!(w2.deps.ws().reviewers.is_empty());
    w2.deps.ws().active = None;
    w2.hub.recheck("repo");
    w2.hub.idle().await;
    assert_eq!(w2.deps.ws().reviewers, vec![id2]);
}

#[tokio::test]
async fn obsolete_early_result_reviewer_is_stopped_and_dismissed() {
    let w = World::new().await;
    let stops = Arc::new(AtomicUsize::new(0));
    let removed = Deferred::new();

    struct EarlyDriver {
        hub: Arc<GroupHub>,
        stops: Arc<AtomicUsize>,
        removed: Arc<Deferred>,
        ctx: Mutex<Option<Arc<RunCtx>>>,
    }
    impl RunDriver for EarlyDriver {
        fn harness(&self) -> &'static str {
            "claude"
        }
        fn label(&self) -> &'static str {
            "obsolete comparison"
        }
        fn caps(&self) -> DriverCaps {
            DriverCaps::default()
        }
        fn check(&self) -> Option<String> {
            None
        }
        fn start(&self, ctx: Arc<RunCtx>, _message: String) {
            *self.ctx.lock().unwrap() = Some(ctx.clone());
            ctx.result(
                RunResult {
                    text: "early".into(),
                    cost_usd: None,
                    duration_ms: 1.0,
                    turns: 1.0,
                    tokens: None,
                    model: None,
                    provider: None,
                },
                None,
            );
            let id = field(&self.hub.info()[0], "id");
            let hub = self.hub.clone();
            let removed = self.removed.clone();
            tokio::spawn(async move {
                let _ = hub.remove(&id).await;
                removed.release();
            });
        }
        fn say(&self, _: String) {}
        fn stop(&self) {
            self.stops.fetch_add(1, Ordering::SeqCst);
            if let Some(ctx) = self.ctx.lock().unwrap().as_ref() {
                ctx.exited(DriveExit {
                    code: Some(0),
                    ..Default::default()
                });
            }
        }
    }

    let hub_for_driver = w.hub.clone();
    let stops_for_driver = stops.clone();
    let removed_for_driver = removed.clone();
    let runner = Arc::new(Runner::new(
        RunnerHooks {
            on_change: Arc::new(|_| {}),
            on_gone: Arc::new(|_| {}),
            on_heard: None,
            status: None,
            branch_state: None,
        },
        RunnerOptions {
            driver: Some(Arc::new(move |_| {
                Arc::new(EarlyDriver {
                    hub: hub_for_driver.clone(),
                    stops: stops_for_driver.clone(),
                    removed: removed_for_driver.clone(),
                    ctx: Mutex::new(None),
                })
            })),
            ..Default::default()
        },
    ));
    {
        let runner = runner.clone();
        *w.deps.reviewer_hook.lock().unwrap() = Some(Box::new(move |group, _prompt, current| {
            let runner = runner.clone();
            Box::pin(async move {
                if !current() {
                    return Ok(None);
                }
                let repo: Repo = serde_json::from_value(json!({
                    "id": "repo",
                    "name": "repo",
                    "path": field(&group, "repoPath"),
                    "group": "",
                    "source": "root",
                    "status": null
                }))
                .unwrap();
                let mut args = StartArgs::new(
                    repo,
                    "compare",
                    action_spec("compare").unwrap(),
                    "compare",
                    json!({ "harness": "claude" }),
                );
                args.extras.group = Some(field(&group, "id"));
                let run = runner.start(args).map_err(|e| e.message())?;
                // Yield so the spawned `remove` runs before `current()` recheck
                tokio::time::sleep(Duration::from_millis(20)).await;
                Ok(Some(serde_json::to_value(run).unwrap()))
            })
        }));
    }
    {
        let runner = runner.clone();
        *w.deps.stop_hook.lock().unwrap() = Some(Box::new(move |id| {
            let id = id.to_string();
            let runner = runner.clone();
            Box::pin(async move {
                runner.stop_and_wait(&id).await;
                let _ = runner.dismiss(&id);
            })
        }));
    }
    w.create(&["a", "b"], false, false, None).await;
    removed.wait().await;
    assert_eq!(stops.load(Ordering::SeqCst), 1);
    assert!(runner.list().is_empty());
    assert!(w.hub.info().is_empty());
}

#[tokio::test]
async fn adoption_replaces_cancelled_reviewer_after_ownership_lost_during_attachment() {
    let w = World::new().await;
    let detached = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stopped = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let deps = w.deps.clone();
        let stopped = stopped.clone();
        *w.deps.stop_hook.lock().unwrap() = Some(Box::new(move |id| {
            stopped.lock().unwrap().push(id.to_string());
            deps.ws().runs.remove(id);
            Box::pin(async {})
        }));
    }
    {
        let hub = w.hub.clone();
        let detached = detached.clone();
        *w.deps.publish_hook.lock().unwrap() = Some(Box::new(move |landing| {
            if !detached.load(Ordering::SeqCst)
                && list_at(&landing, "groups")
                    .iter()
                    .any(|g| g.get("review").and_then(|r| str_at(r, "run")).is_some())
            {
                detached.store(true, Ordering::SeqCst);
                hub.detach();
            }
        }));
    }
    let id = w.create(&["a", "b"], false, false, None).await;
    *w.deps.publish_hook.lock().unwrap() = None;
    assert_eq!(*stopped.lock().unwrap(), vec!["review-0"]);
    assert!(!w.deps.ws().runs.contains_key("review-0"));
    w.hub.adopt().await;
    w.hub.idle().await;
    assert_eq!(w.deps.ws().reviewers, vec![id.clone(), id.clone()]);
    assert_eq!(w.current(&id)["state"], json!("reviewing"));
    assert_eq!(w.current(&id)["review"]["run"], json!("review-1"));
}

#[tokio::test]
async fn bulk_landing_eligibility_is_owned_picked_non_pr_and_bound_to_member_and_repo() {
    let w = World::new().await;
    let id = w.create(&["a", "b"], false, false, None).await;
    let member = json!({ "group": id, "id": "a", "repoId": "repo" });
    assert!(!w.hub.can_bulk_land(&member));
    assert_eq!(
        w.post("pick", json!({ "group": id, "run": "a" })).await.0,
        200
    );
    assert!(w.hub.can_bulk_land(&member));
    assert!(
        !w.hub
            .can_bulk_land(&json!({ "group": id, "id": "b", "repoId": "repo" }))
    );
    assert!(
        !w.hub
            .can_bulk_land(&json!({ "group": id, "id": "a", "repoId": "other" }))
    );
    assert!(
        !w.hub
            .can_bulk_land(&json!({ "group": "missing", "id": "a", "repoId": "repo" }))
    );
    w.hub.detach();
    assert!(!w.hub.can_bulk_land(&member));
    w.hub.adopt().await;
    assert!(w.hub.can_bulk_land(&member));

    let pr = World::new().await;
    let pr_id = pr.create(&["a"], false, true, None).await;
    assert!(
        !pr.hub
            .can_bulk_land(&json!({ "group": pr_id, "id": "a", "repoId": "repo" }))
    );
}

#[tokio::test]
async fn two_reviewers_run_in_turn_reversed_and_agreement_or_disagreement_works() {
    let w = World::new().await;
    let id = w.create(&["a", "b"], false, false, Some(2)).await;
    assert_eq!(w.current(&id)["state"], json!("reviewing"));
    assert_eq!(w.deps.ws().reviewers.len(), 1);
    assert!(w.current(&id).get("secondReview").is_none());
    {
        let p0 = &w.deps.ws().prompts[0];
        assert!(p0.find("## run/a").unwrap() < p0.find("## run/b").unwrap());
    }
    w.finish_review(&id, &comparison(&["run/b", "run/a"])).await;
    assert_eq!(w.current(&id)["state"], json!("reviewing"));
    assert_eq!(w.deps.ws().reviewers.len(), 2);
    assert_eq!(w.current(&id)["secondReview"]["run"], json!("review-1"));
    assert_eq!(w.current(&id)["review"]["run"], json!("review-0"));
    {
        let p1 = &w.deps.ws().prompts[1];
        assert!(p1.find("## run/b").unwrap() < p1.find("## run/a").unwrap());
    }
    w.finish_second(&id, &comparison(&["run/b", "run/a"])).await;
    assert_eq!(w.current(&id)["state"], json!("picked"));
    assert_eq!(w.current(&id)["winner"], json!("b"));
    assert_eq!(w.current(&id)["pickedBy"], json!("reviewer"));

    // Disagreement + re-review + restart with first review done
    let w2 = World::new().await;
    let id2 = w2.create(&["a", "b"], false, false, Some(2)).await;
    w2.finish_review(&id2, &comparison(&["run/a", "run/b"]))
        .await;
    w2.finish_second(&id2, &comparison(&["run/b", "run/a"]))
        .await;
    assert_eq!(w2.current(&id2)["state"], json!("needs-you"));
    assert_eq!(
        w2.current(&id2)["reason"],
        json!("the reviewers disagree: run/a or run/b")
    );
    assert!(w2.current(&id2).get("winner").is_none());
    // Re-review clears both answers
    assert_eq!(w2.post("review", json!({ "group": id2 })).await.0, 200);
    w2.hub.idle().await;
    assert_eq!(w2.current(&id2)["state"], json!("reviewing"));
    assert_eq!(w2.current(&id2)["review"]["run"], json!("review-2"));
    assert!(w2.current(&id2).get("secondReview").is_none());
    // Complete first, detach, delete second run, re-adopt -> only second restarts
    w2.finish_review(&id2, &comparison(&["run/b", "run/a"]))
        .await;
    assert_eq!(w2.current(&id2)["secondReview"]["run"], json!("review-3"));
    w2.hub.detach();
    w2.deps.ws().runs.remove("review-3");
    w2.hub.adopt().await;
    w2.hub.idle().await;
    assert_eq!(w2.current(&id2)["review"]["run"], json!("review-2"));
    assert_eq!(w2.current(&id2)["secondReview"]["run"], json!("review-4"));
    w2.finish_second(&id2, &comparison(&["run/b", "run/a"]))
        .await;
    assert_eq!(w2.current(&id2)["state"], json!("picked"));
    assert_eq!(w2.current(&id2)["winner"], json!("b"));
}

#[tokio::test]
async fn two_reviewers_parse_errors_and_file_spread_in_brief() {
    let w = World::new().await;
    let id = w.create(&["a", "b"], false, false, Some(2)).await;
    w.finish_review(&id, "no block at all").await;
    assert_eq!(w.current(&id)["state"], json!("needs-you"));
    assert_eq!(
        w.current(&id)["review"]["error"],
        json!("the compare block is missing")
    );
    assert_eq!(w.deps.ws().reviewers.len(), 1);

    // One green member needs neither reviewer
    let w_one = World::new().await;
    let id_one = w_one.create(&["a"], false, false, Some(2)).await;
    assert_eq!(w_one.current(&id_one)["state"], json!("picked"));
    assert!(w_one.deps.ws().reviewers.is_empty());

    // File spread in prompt
    let w3 = World::new().await;
    w3.deps.ws().active = Some(run_of("someone", "working"));
    let id3 = w3.create(&["a", "b"], false, false, None).await;
    {
        let mut ws = w3.deps.ws();
        for rec in ws.landing["runs"].as_array_mut().unwrap() {
            let rid = field(rec, "id");
            rec["review"]["files"] = json!([
                { "path": "shared.ts", "cls": "logic" },
                { "path": format!("{rid}.ts"), "cls": "logic" }
            ]);
        }
        ws.active = None;
    }
    let landing = w3.deps.ws().landing.clone();
    w3.hub.on_landing(landing);
    w3.hub.idle().await;
    assert_eq!(w3.current(&id3)["state"], json!("reviewing"));
    let p = &w3.deps.ws().prompts[0];
    assert!(p.contains("Files every branch touched: shared.ts"), "{p}");
    assert!(p.contains("Files only run/a touched: a.ts"), "{p}");
}

#[tokio::test]
async fn obsolete_rejected_dry_or_reviewer_cannot_strand_member_fix() {
    for operation in ["dry", "reviewer"] {
        let w = World::new().await;
        let began = Deferred::new();
        let release = Deferred::new();
        let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
        if operation == "dry" {
            let began = began.clone();
            let release = release.clone();
            let first = first.clone();
            *w.deps.dry_hook.lock().unwrap() = Some(Box::new(move |origin| {
                let origin = origin.to_string();
                let began = began.clone();
                let release = release.clone();
                let first = first.clone();
                Box::pin(async move {
                    if first.swap(false, Ordering::SeqCst) {
                        began.release();
                        release.wait().await;
                        return Err("obsolete dry failed".into());
                    }
                    Ok(json!({
                        "branch": format!("run/{origin}"),
                        "base": "base",
                        "head": origin,
                        "gates": { "ok": true },
                        "minimum": 1
                    }))
                })
            }));
        } else {
            let began = began.clone();
            let release = release.clone();
            let first = first.clone();
            let deps = w.deps.clone();
            *w.deps.reviewer_hook.lock().unwrap() = Some(Box::new(move |group, prompt, _| {
                let began = began.clone();
                let release = release.clone();
                let first = first.clone();
                let deps = deps.clone();
                Box::pin(async move {
                    if first.swap(false, Ordering::SeqCst) {
                        began.release();
                        release.wait().await;
                        return Err("obsolete reviewer failed".into());
                    }
                    let mut ws = deps.ws();
                    let idx = ws.reviewers.len();
                    let run = run_of(&format!("review-{idx}"), "working");
                    ws.reviewers.push(field(&group, "id"));
                    ws.prompts.push(prompt);
                    ws.runs.insert(field(&run, "id"), run.clone());
                    Ok(Some(run))
                })
            }));
        }
        let creating = w.create(&["a", "b"], false, false, None);
        let hub = w.hub.clone();
        let deps = w.deps.clone();
        let began2 = began.clone();
        let release2 = release.clone();
        let fixer = async move {
            began2.wait().await;
            let mut fix = run_of("fix-a", "working");
            fix["branch"] = json!({
                "name": "run/a", "target": "main", "base": "base", "dir": "/no-tree",
                "origin": "a", "state": "working"
            });
            deps.ws().runs.insert("fix-a".into(), fix.clone());
            hub.on_run(&fix);
            release2.release();
        };
        let (id, ()) = tokio::join!(creating, fixer);
        assert_eq!(w.current(&id)["state"], json!("working"), "{operation}");
        assert!(w.current(&id).get("reason").is_none(), "{operation}");
        let mut ready = run_of("fix-a", "done");
        ready["branch"] = json!({
            "name": "run/a", "target": "main", "base": "base", "dir": "/no-tree",
            "origin": "a", "state": "ready"
        });
        w.deps.ws().runs.insert("fix-a".into(), ready.clone());
        w.hub.on_run(&ready);
        w.hub.idle().await;
        assert_eq!(w.current(&id)["state"], json!("reviewing"), "{operation}");
        w.finish_review(&id, &comparison(&["run/b", "run/a"])).await;
        assert_eq!(w.current(&id)["state"], json!("picked"), "{operation}");
    }
}

#[tokio::test]
async fn current_reviewer_start_rejection_and_obsolete_supersedes_and_checkout_waits() {
    // Current reviewer-start rejection still needs Eric
    let w = World::new().await;
    *w.deps.reviewer_hook.lock().unwrap() = Some(Box::new(|_, _, _| {
        Box::pin(async { Err("review unavailable".into()) })
    }));
    let id = w.create(&["a", "b"], false, false, None).await;
    assert_eq!(w.current(&id)["state"], json!("needs-you"));
    assert_eq!(w.current(&id)["reason"], json!("review unavailable"));

    // Obsolete rejected reviewer start is ignored after pick, remove, drop, detach
    for supersede in ["pick", "remove", "drop", "detach"] {
        let w = World::new().await;
        let began = Deferred::new();
        let release = Deferred::new();
        {
            let began = began.clone();
            let release = release.clone();
            *w.deps.reviewer_hook.lock().unwrap() = Some(Box::new(move |_, _, _| {
                let began = began.clone();
                let release = release.clone();
                Box::pin(async move {
                    began.release();
                    release.wait().await;
                    Err("obsolete reviewer failed".into())
                })
            }));
        }
        let creating = w.create(&["a", "b"], false, false, None);
        let hub = w.hub.clone();
        let deps = w.deps.clone();
        let began2 = began.clone();
        let release2 = release.clone();
        let act = async move {
            began2.wait().await;
            let gid = field(&hub.info()[0], "id");
            let mut drop_task = None;
            match supersede {
                "pick" => {
                    let body = json!({ "group": gid, "run": "a" }).to_string();
                    let res = hub
                        .handle(&Method::POST, "/api/groups/pick", body.as_bytes())
                        .await
                        .unwrap();
                    assert_eq!(res.0, 200);
                }
                "remove" => {
                    hub.remove(&gid).await.unwrap();
                }
                "detach" => {
                    hub.detach();
                }
                _ => {
                    let dropped = Deferred::new();
                    {
                        let dropped = dropped.clone();
                        *deps.publish_hook.lock().unwrap() = Some(Box::new(move |landing| {
                            if list_at(&landing, "groups")
                                .iter()
                                .any(|g| str_at(g, "state") == Some("dropped"))
                            {
                                dropped.release();
                            }
                        }));
                    }
                    let hub_d = hub.clone();
                    let body = json!({ "group": gid }).to_string();
                    drop_task = Some(tokio::spawn(async move {
                        hub_d
                            .handle(&Method::POST, "/api/groups/drop", body.as_bytes())
                            .await
                            .unwrap()
                            .0
                    }));
                    dropped.wait().await;
                }
            }
            release2.release();
            if let Some(t) = drop_task {
                assert_eq!(t.await.unwrap(), 200);
            }
            gid
        };
        let (_, gid) = tokio::join!(creating, act);
        *w.deps.publish_hook.lock().unwrap() = None;
        if supersede == "remove" {
            assert!(w.hub.info().is_empty());
        } else {
            let expected = match supersede {
                "pick" => "picked",
                "drop" => "dropped",
                _ => "reviewing",
            };
            assert_eq!(w.current(&gid)["state"], json!(expected), "{supersede}");
            assert!(w.current(&gid).get("reason").is_none(), "{supersede}");
        }
    }

    // Checkout-waiting work cannot start after drop, remove, detach
    for supersede in ["drop", "remove", "detach"] {
        let w = World::new().await;
        w.deps.ws().active = Some(run_of("in-the-way", "working"));
        let id = w.create(&["a", "b"], false, false, None).await;
        match supersede {
            "drop" => {
                assert_eq!(w.post("drop", json!({ "group": id })).await.0, 200);
            }
            "remove" => {
                w.hub.remove(&id).await.unwrap();
            }
            _ => {
                w.hub.detach();
            }
        }
        w.deps.ws().active = None;
        w.hub.recheck("repo");
        w.hub.idle().await;
        assert!(w.deps.ws().reviewers.is_empty(), "{supersede}");
    }
}

#[tokio::test]
async fn member_profile_returns_recorded_profile_for_branch_fix() {
    let w = World::new().await;
    let g = w
        .hub
        .create(CreateGroup {
            repo_id: "repo".into(),
            repo_path: "/no-repo".into(),
            action: "ask".into(),
            note: "job".into(),
            auto_land: false,
            expected_members: 2,
            started_at: 1.0,
            pr: false,
            reviewers: None,
        })
        .await
        .unwrap();
    let gid = field(&g, "id");
    w.hub
        .add_member(
            &gid,
            GroupMember {
                run: "r1".into(),
                origin: "a".into(),
                profile: Some("fast".into()),
            },
        )
        .await
        .unwrap();
    w.hub
        .add_member(
            &gid,
            GroupMember {
                run: "r2".into(),
                origin: "b".into(),
                profile: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        w.hub
            .member_profile(&json!({ "group": gid, "id": "a" }))
            .as_deref(),
        Some("fast")
    );
    assert_eq!(
        w.hub.member_profile(&json!({ "group": gid, "id": "b" })),
        None
    );
    assert_eq!(
        w.hub
            .member_profile(&json!({ "group": "other", "id": "a" })),
        None
    );
    assert_eq!(w.hub.member_profile(&json!({ "id": "a" })), None);
}

/* ---------- group-start.test.ts (full HTTP server integration) ---------- */

mod server_start {
    use super::*;
    use crate::app::{Setup, about, router};
    use crate::gate::Gatekeeper;
    use crate::gated::Gates;
    use crate::people::People;
    use canopy_auth::{CallerBook, CallerGate, CallerKind, CallersMode, MintOpts, OriginPolicy};
    use canopy_core::exec::{ExecOptions, exec};
    use canopy_core::store::normalize;
    use canopy_core::worktree::{add_run_tree, repo_key};
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct StartRec {
        ctx: Arc<RunCtx>,
        message: String,
        harness: String,
    }

    struct FakeWorldOpts {
        fail_check: Option<usize>,
        cut_failure: bool,
        auto_sort: bool,
        held_branch_flow: bool,
        enforce: bool,
        profiles: Value,
        flow_role: Option<Value>,
        reviewer_preflight: Option<PreflightHook>,
    }

    impl Default for FakeWorldOpts {
        fn default() -> Self {
            Self {
                fail_check: None,
                cut_failure: false,
                auto_sort: false,
                held_branch_flow: false,
                enforce: false,
                profiles: json!({}),
                flow_role: None,
                reviewer_preflight: None,
            }
        }
    }

    struct DriverState {
        starts: Mutex<Vec<StartRec>>,
        cut_counts: Mutex<Vec<usize>>,
        groups_at_check: Mutex<Vec<Value>>,
        checks: AtomicUsize,
        fail_check: Option<usize>,
        repo: String,
        config: String,
    }

    struct FakeStartDriver {
        harness: &'static str,
        st: Arc<DriverState>,
        ctx: Mutex<Option<Arc<RunCtx>>>,
    }

    impl RunDriver for FakeStartDriver {
        fn harness(&self) -> &'static str {
            self.harness
        }
        fn label(&self) -> &'static str {
            "test agent"
        }
        fn caps(&self) -> DriverCaps {
            DriverCaps::default()
        }
        fn check(&self) -> Option<String> {
            let n = self.st.checks.fetch_add(1, Ordering::SeqCst) + 1;
            let out = std::process::Command::new("git")
                .args(["-C", &self.st.repo, "worktree", "list", "--porcelain"])
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            let count = text
                .lines()
                .filter(|l| l.starts_with("worktree "))
                .count()
                .saturating_sub(1);
            self.st.cut_counts.lock().unwrap().push(count);
            let dir = Path::new(&self.st.config).join("landing/groups");
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for e in rd.flatten() {
                    if e.file_name().to_string_lossy().ends_with(".json")
                        && let Ok(t) = std::fs::read_to_string(e.path())
                        && let Ok(v) = serde_json::from_str::<Value>(&t)
                    {
                        self.st.groups_at_check.lock().unwrap().push(v);
                    }
                }
            }
            if self.st.fail_check == Some(n) {
                Some("third member cannot start".into())
            } else {
                None
            }
        }
        fn start(&self, ctx: Arc<RunCtx>, message: String) {
            *self.ctx.lock().unwrap() = Some(ctx.clone());
            self.st.starts.lock().unwrap().push(StartRec {
                ctx,
                message,
                harness: self.harness.to_string(),
            });
        }
        fn say(&self, _: String) {}
        fn stop(&self) {
            if let Some(ctx) = self.ctx.lock().unwrap().as_ref() {
                ctx.exited(DriveExit {
                    code: None,
                    stderr: "stopped".into(),
                    error: None,
                });
            }
        }
    }

    struct GroupServer {
        _tmp: tempfile::TempDir,
        addr: String,
        repo: String,
        config: String,
        state: Arc<AppState>,
        driver: Arc<DriverState>,
        token: Option<String>,
        limited_token: Option<String>,
    }

    async fn git_ok(cwd: &str, args: &[&str]) -> String {
        let mut argv = vec![
            "git",
            "-C",
            cwd,
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.test",
        ];
        argv.extend_from_slice(args);
        let r = exec(&argv, &ExecOptions::default()).await;
        assert_eq!(r.code, 0, "git {:?} failed: {}", args, r.stderr);
        r.stdout.trim().to_string()
    }

    async fn http_call(
        addr: &str,
        method: &str,
        path: &str,
        body: Option<&str>,
        token: Option<&str>,
    ) -> (u16, String) {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let body_str = body.unwrap_or("");
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Length: {}\r\n",
            body_str.len()
        );
        if body.is_some() {
            req.push_str("Content-Type: application/json\r\n");
        }
        if let Some(tok) = token {
            req.push_str(&format!("X-Canopy-Token: {tok}\r\n"));
        }
        req.push_str("\r\n");
        req.push_str(body_str);
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.unwrap();
        let text = String::from_utf8_lossy(&buf).into_owned();
        let (head, rest) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        let status = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        (status, rest.to_string())
    }

    async fn until<F, FutF, T>(mut check: F, why: &str) -> T
    where
        F: FnMut() -> FutF,
        FutF: Future<Output = Option<T>>,
    {
        let start = Instant::now();
        loop {
            if let Some(v) = check().await {
                return v;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "timed out waiting for {why}"
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }

    impl GroupServer {
        async fn new(opts: FakeWorldOpts) -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let base = std::fs::canonicalize(tmp.path()).unwrap();
            let config = base.join("config").to_str().unwrap().to_string();
            let root = base.join("root").to_str().unwrap().to_string();
            let repo = base.join("root/app").to_str().unwrap().to_string();
            std::fs::create_dir_all(&config).unwrap();
            std::fs::create_dir_all(&repo).unwrap();
            git_ok(&repo, &["init", "-q", "-b", "main"]).await;
            std::fs::write(join(&repo, "base.txt"), "base\n").unwrap();
            if opts.auto_sort {
                std::fs::create_dir_all(join(&repo, ".canopy")).unwrap();
                std::fs::write(
                    join(&repo, ".canopy/gates.json"),
                    json!({ "gates": [{ "name": "test", "run": "true" }] }).to_string(),
                )
                .unwrap();
                std::fs::write(
                    join(&repo, ".canopy/review.json"),
                    json!({ "autoLand": ["docs"], "approve": [] }).to_string(),
                )
                .unwrap();
            }
            git_ok(&repo, &["add", "-A"]).await;
            git_ok(&repo, &["commit", "-qm", "base"]).await;

            if opts.held_branch_flow {
                let id = "abcdef42";
                let head = git_ok(&repo, &["rev-parse", "HEAD"]).await;
                let tree = join(&config, &format!("worktrees/{}/{id}", repo_key(&repo)));
                add_run_tree(&repo, &tree, "run/held-flow", &head)
                    .await
                    .unwrap();
                let wf = canopy_core::workflow::parse_workflow(
                    "---\nblurb: held branch\n---\n\n## First\nmode: manual\n\nRead the files.\n",
                    &canopy_core::workflow::WorkflowMeta {
                        name: "held-branch".into(),
                        source: "user".into(),
                        file: "/held-branch.md".into(),
                    },
                );
                assert!(wf["ok"] == json!(true));
                let saved = json!({
                    "v": 1, "before": "", "savedAt": 1, "root": root, "repoPath": repo,
                    "workflow": wf["workflow"],
                    "flow": {
                        "id": id, "repoId": "app", "workflow": "held-branch", "verb": "held branch",
                        "note": "", "status": "gated", "current": 0, "startedAt": 1,
                        "steps": [{ "name": "First", "status": "held", "reason": "First waits for your go" }],
                        "branch": {
                            "name": "run/held-flow", "target": "main", "base": head, "dir": tree,
                            "state": "working", "origin": id, "held": true
                        }
                    }
                });
                std::fs::create_dir_all(join(&config, "flows")).unwrap();
                std::fs::write(
                    join(&config, &format!("flows/{id}.json")),
                    saved.to_string(),
                )
                .unwrap();
            }

            if opts.cut_failure {
                let hook = join(&repo, ".git/hooks/post-checkout");
                std::fs::write(
                    &hook,
                    "#!/bin/sh\ngroup_common=$(git rev-parse --git-common-dir)\ngroup_count_file=\"$group_common/group-cut-count\"\ngroup_count=0\nif [ -f \"$group_count_file\" ]; then group_count=$(cat \"$group_count_file\"); fi\ngroup_count=$((group_count + 1))\nprintf \"%s\" \"$group_count\" > \"$group_count_file\"\nif [ \"$group_count\" -eq 3 ]; then echo \"third cut refused\" >&2; exit 1; fi\n",
                )
                .unwrap();
                std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
            }

            let mut raw_cfg = json!({});
            if opts.profiles.as_object().is_some_and(|m| !m.is_empty()) {
                raw_cfg["profiles"] = opts.profiles;
            }
            if let Some(flow_role) = opts.flow_role {
                raw_cfg["agentRoles"] = json!({ "flow": flow_role });
            }
            let cfg_arc = Arc::new(Mutex::new(raw_cfg));
            let cfg_read = cfg_arc.clone();

            let book = Arc::new(CallerBook::open(Path::new(&config).join("callers.json")));
            let (token, limited_token) = if opts.enforce {
                let op = book
                    .mint(CallerKind::Ranger, MintOpts::label("test operator"))
                    .token;
                let h = book
                    .mint(CallerKind::Helper, MintOpts::label("test helper"))
                    .token;
                let _ = book.flush();
                (Some(op), Some(h))
            } else {
                (None, None)
            };

            let people = Arc::new(People::new(&config));
            let mode = if opts.enforce {
                CallersMode::Enforce
            } else {
                CallersMode::Off
            };
            let keeper = Arc::new(Gatekeeper {
                gate: CallerGate::new(book, mode, Arc::new(|_: &str| {})),
                policy: OriginPolicy::default(),
                beyond_loopback: false,
                loopback_wanted: false,
                people: Some(people.clone()),
            });
            let state = Arc::new(
                AppState::start(Setup {
                    root: root.clone(),
                    config_dir: config.clone(),
                    about: about(&root),
                    config: Box::new(move || {
                        let raw = cfg_read.lock().unwrap().clone();
                        Ok(normalize(raw))
                    }),
                    harnesses: Box::new(|| vec!["claude", "codex"]),
                    people,
                    gates: Gates {
                        tmux: false,
                        chan: false,
                        voice: false,
                        evaluator: false,
                    },
                })
                .await
                .unwrap(),
            );
            let _ = state.me.set(Arc::downgrade(&state));
            *state.runs.kit.lock().unwrap() = join(&config, "no-kit.json");
            if let Some(hook) = opts.reviewer_preflight {
                let _ = state.group_deps.reviewer_preflight.set(hook);
            }

            let driver_st = Arc::new(DriverState {
                starts: Mutex::new(Vec::new()),
                cut_counts: Mutex::new(Vec::new()),
                groups_at_check: Mutex::new(Vec::new()),
                checks: AtomicUsize::new(0),
                fail_check: opts.fail_check,
                repo: repo.clone(),
                config: config.clone(),
            });
            {
                let ds = driver_st.clone();
                *state.runs.driver.lock().unwrap() = Some(Arc::new(move |harness| {
                    let h = if harness == "codex" {
                        "codex"
                    } else {
                        "claude"
                    };
                    Arc::new(FakeStartDriver {
                        harness: h,
                        st: ds.clone(),
                        ctx: Mutex::new(None),
                    })
                }));
            }
            assert!(state.keep_flows().await);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap().to_string();
            let app = router(state.clone(), keeper, "");
            tokio::spawn(async move {
                let _ = axum::serve(
                    listener,
                    app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
                )
                .await;
            });

            Self {
                _tmp: tmp,
                addr,
                repo,
                config,
                state,
                driver: driver_st,
                token,
                limited_token,
            }
        }

        async fn post(&self, path: &str, body: Value) -> (u16, Value) {
            let s = body.to_string();
            let (st, text) =
                http_call(&self.addr, "POST", path, Some(&s), self.token.as_deref()).await;
            let v = serde_json::from_str(&text).unwrap_or(Value::String(text));
            (st, v)
        }

        async fn get(&self, path: &str) -> (u16, Value) {
            let (st, text) = http_call(&self.addr, "GET", path, None, self.token.as_deref()).await;
            let v = serde_json::from_str(&text).unwrap_or(Value::String(text));
            (st, v)
        }

        async fn start(&self, over: Value) -> (u16, Value) {
            let mut body = json!({
                "action": "ask",
                "note": "same task",
                "branch": true,
                "times": 2
            });
            if let Some(m) = over.as_object() {
                for (k, v) in m {
                    if v.is_null() && k == "branch" {
                        body.as_object_mut().unwrap().shift_remove(k);
                    } else {
                        body[k] = v.clone();
                    }
                }
            }
            self.post("/api/repos/run?id=app", body).await
        }

        async fn finish(&self, index: usize, text: &str) {
            let ctx = {
                let starts = self.driver.starts.lock().unwrap();
                starts[index].ctx.clone()
            };
            if ctx.cwd != self.repo {
                std::fs::write(join(&ctx.cwd, &format!("member-{index}.md")), "work\n").unwrap();
                git_ok(&ctx.cwd, &["add", "-A"]).await;
                git_ok(&ctx.cwd, &["commit", "-qm", &format!("work {index}")]).await;
            }
            ctx.result(
                RunResult {
                    text: text.into(),
                    cost_usd: Some(0.01),
                    duration_ms: 1.0,
                    turns: 1.0,
                    tokens: None,
                    model: None,
                    provider: None,
                },
                None,
            );
            ctx.exited(DriveExit {
                code: Some(0),
                ..Default::default()
            });
        }

        fn disk_groups(&self) -> Vec<String> {
            std::fs::read_dir(join(&self.config, "landing/groups"))
                .ok()
                .map(|rd| {
                    rd.flatten()
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .filter(|n| n.ends_with(".json"))
                        .collect()
                })
                .unwrap_or_default()
        }
    }

    #[tokio::test]
    async fn times_1_2_3_and_validation_and_slots_and_held_branch_flow() {
        // times: 1 stays a plain branch run
        let s = GroupServer::new(FakeWorldOpts::default()).await;
        let (st, run) = s.start(json!({ "times": 1 })).await;
        assert_eq!(st, 201);
        assert_eq!(run["action"], json!("ask"));
        assert!(run.get("group").is_none());
        // insufficient branch slots (1 taken, asking for 3)
        let before = git_ok(&s.repo, &["worktree", "list", "--porcelain"]).await;
        let (st409, _) = s.start(json!({ "times": 3 })).await;
        assert_eq!(st409, 409);
        assert_eq!(
            git_ok(&s.repo, &["worktree", "list", "--porcelain"]).await,
            before
        );
        assert!(s.disk_groups().is_empty());
        s.state.stop().await;

        // times: 2 and 3 persist fanout before cuts, cut all trees before starting
        for times in [2usize, 3] {
            let s = GroupServer::new(FakeWorldOpts::default()).await;
            let (st, group) = s.start(json!({ "times": times })).await;
            assert_eq!(st, 201, "{group}");
            assert_eq!(group["expectedMembers"], json!(times));
            assert_eq!(list_at(&group, "members").len(), times);
            assert_eq!(*s.driver.cut_counts.lock().unwrap(), vec![times; times]);
            assert_eq!(
                s.driver.groups_at_check.lock().unwrap()[0]["members"],
                json!([])
            );
            let (_, runs) = s.get("/api/runs").await;
            let branch_runs: Vec<&Value> = runs
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r.get("branch").is_some())
                .collect();
            assert_eq!(branch_runs.len(), times);
            for r in branch_runs {
                assert_eq!(r["group"], group["id"]);
                assert_eq!(r["priority"], json!("low"));
                assert_eq!(r["branch"]["group"], group["id"]);
            }
            let (_, landing) = s.get("/api/landing").await;
            assert!(
                list_at(&landing, "runs")
                    .iter()
                    .all(|r| r["group"] == group["id"])
            );
            s.state.stop().await;
        }

        // Validation refuses malformed bodies before any cuts
        let s = GroupServer::new(FakeWorldOpts::default()).await;
        for over in [
            json!({ "times": 0 }),
            json!({ "times": 4 }),
            json!({ "times": 1.5 }),
            json!({ "times": "2" }),
            json!({ "branch": false }),
            json!({ "branch": null }),
            json!({ "profiles": [null, null, null] }),
            json!({ "profiles": "default" }),
            json!({ "profiles": ["__proto__"] }),
            json!({ "profiles": [""] }),
            json!({ "action": "compare" }),
            json!({ "autoLand": "true" }),
            json!({ "reviewers": 3 }),
            json!({ "reviewers": "2" }),
            json!({ "reviewers": 2, "times": 1 }),
            json!({ "profiles": ["default"], "times": 1 }),
        ] {
            let (st, _) = s.start(over.clone()).await;
            assert_eq!(st, 400, "{over}");
        }
        assert!(s.driver.cut_counts.lock().unwrap().is_empty());
        assert!(s.disk_groups().is_empty());
        s.state.stop().await;

        // Held branch workflow consumes one group slot
        let s = GroupServer::new(FakeWorldOpts {
            held_branch_flow: true,
            ..Default::default()
        })
        .await;
        assert_eq!(s.start(json!({ "times": 3 })).await.0, 409);
        assert!(s.disk_groups().is_empty());
        let (st, g) = s.start(json!({ "times": 2 })).await;
        assert_eq!(st, 201);
        assert_eq!(list_at(&g, "members").len(), 2);
        s.state.stop().await;
    }

    #[tokio::test]
    async fn profiles_per_member_short_list_and_propose_codex_refusal() {
        let s = GroupServer::new(FakeWorldOpts {
            profiles: json!({
                "fast": { "harness": "codex", "model": "fast-model" },
                "deep": { "harness": "claude", "model": "opus" }
            }),
            ..Default::default()
        })
        .await;
        // Codex member anywhere refuses propose before any cut
        let (st, body) = s
            .start(json!({ "action": "propose", "times": 3, "profiles": ["deep", "deep", "fast"] }))
            .await;
        assert_eq!(st, 400);
        assert!(field(&body, "error").contains("member 3"), "{body}");
        // Unknown profile anywhere refuses before any cut
        let (st, body) = s
            .start(json!({ "times": 2, "profiles": ["deep", "nobody"] }))
            .await;
        assert_eq!(st, 400);
        assert!(field(&body, "error").contains("nobody"), "{body}");
        assert!(s.driver.cut_counts.lock().unwrap().is_empty());
        assert!(s.disk_groups().is_empty());

        // Each member starts on its own profile in order
        let (st, g) = s
            .start(json!({ "times": 3, "profiles": ["fast", null, "deep"] }))
            .await;
        assert_eq!(st, 201, "{g}");
        let profs: Vec<Value> = list_at(&g, "members")
            .iter()
            .map(|m| m["profile"].clone())
            .collect();
        assert_eq!(profs, vec![json!("fast"), json!(null), json!("deep")]);
        until(
            || async { (s.driver.starts.lock().unwrap().len() == 3).then_some(()) },
            "three starts",
        )
        .await;
        let models_and_harnesses: Vec<(String, String)> = {
            let starts = s.driver.starts.lock().unwrap();
            list_at(&g, "members")
                .iter()
                .map(|m| {
                    let rid = field(m, "run");
                    let rec = starts
                        .iter()
                        .find(|r| {
                            r.ctx
                                .env
                                .iter()
                                .find(|(k, _)| k == "CANOPY_RUN")
                                .map(|(_, v)| v.as_str())
                                == Some(rid.as_str())
                        })
                        .unwrap();
                    (
                        rec.harness.clone(),
                        rec.ctx
                            .agent
                            .get("model")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    )
                })
                .collect()
        };
        assert_eq!(
            models_and_harnesses[0],
            ("codex".into(), "fast-model".into())
        );
        assert_eq!(models_and_harnesses[2], ("claude".into(), "opus".into()));
        s.state.stop().await;
    }

    #[tokio::test]
    async fn third_start_and_third_cut_failures_roll_back_cleanly() {
        for third_start in [true, false] {
            let s = GroupServer::new(FakeWorldOpts {
                fail_check: third_start.then_some(3),
                cut_failure: !third_start,
                ..Default::default()
            })
            .await;
            let (st, body) = s.start(json!({ "times": 3 })).await;
            assert!(st >= 400, "{body}");
            let needle = if third_start {
                "third member"
            } else {
                "third cut"
            };
            assert!(field(&body, "error").contains(needle), "{body}");
            assert!(s.disk_groups().is_empty());
            let wt = git_ok(&s.repo, &["worktree", "list", "--porcelain"]).await;
            assert_eq!(wt.lines().filter(|l| l.starts_with("worktree ")).count(), 1);
            assert_eq!(git_ok(&s.repo, &["branch", "--list", "run/*"]).await, "");
            let (_, landing) = s.get("/api/landing").await;
            assert!(list_at(&landing, "runs").is_empty());
            let (_, work) = s.get("/api/work").await;
            assert!(
                list_at(&work, "items")
                    .iter()
                    .any(|i| str_at(i, "state") == Some("dropped"))
            );
            s.state.stop().await;
        }
    }

    #[tokio::test]
    async fn concurrent_groups_reserve_slots_and_failed_group_preserves_other_branch_run() {
        let s = GroupServer::new(FakeWorldOpts::default()).await;
        let (r1, r2) = tokio::join!(s.start(json!({})), s.start(json!({})));
        let mut statuses = [r1.0, r2.0];
        statuses.sort();
        assert_eq!(statuses, [201, 409]);
        assert_eq!(*s.driver.cut_counts.lock().unwrap(), vec![2, 2]);
        let started = if r1.0 == 201 { r1.1 } else { r2.1 };
        let gid = field(&started, "id");
        assert!(Path::new(&join(&s.config, &format!("landing/groups/{gid}.json"))).exists());
        s.state.stop().await;

        let s2 = GroupServer::new(FakeWorldOpts {
            fail_check: Some(3),
            ..Default::default()
        })
        .await;
        assert_eq!(s2.start(json!({ "times": 1 })).await.0, 201);
        let before = git_ok(&s2.repo, &["branch", "--list", "run/*"]).await;
        assert_eq!(s2.start(json!({})).await.0, 400);
        assert_eq!(
            git_ok(&s2.repo, &["branch", "--list", "run/*"]).await,
            before
        );
        assert_eq!(list_at(&s2.get("/api/landing").await.1, "runs").len(), 1);
        assert!(s2.disk_groups().is_empty());
        s2.state.stop().await;
    }

    #[tokio::test]
    async fn auto_land_group_dispatches_picked_winner_and_drops_loser() {
        let s = GroupServer::new(FakeWorldOpts {
            auto_sort: true,
            ..Default::default()
        })
        .await;
        let (st, group) = s.start(json!({ "autoLand": true })).await;
        assert_eq!(st, 201);
        let gid = field(&group, "id");
        until(
            || async { (s.driver.starts.lock().unwrap().len() == 2).then_some(()) },
            "members",
        )
        .await;
        s.finish(0, "done").await;
        s.finish(1, "done").await;
        until(
            || async { (s.driver.starts.lock().unwrap().len() == 3).then_some(()) },
            "compare",
        )
        .await;
        let (_, landing) = s.get("/api/landing").await;
        let branches: Vec<String> = list_at(&landing, "runs")
            .iter()
            .map(|r| field(r, "branch"))
            .collect();
        let b_refs: Vec<&str> = branches.iter().map(String::as_str).collect();
        s.finish(2, &comparison(&b_refs)).await;
        until(
            || async {
                let (_, gs) = s.get("/api/groups").await;
                gs.as_array()
                    .and_then(|a| a.iter().find(|g| str_at(g, "id") == Some(&gid)))
                    .and_then(|g| (str_at(g, "state") == Some("landed")).then_some(()))
            },
            "winner lands",
        )
        .await;
        until(
            || async {
                let (_, l) = s.get("/api/landing").await;
                list_at(&l, "runs").is_empty().then_some(())
            },
            "loser cleanup",
        )
        .await;
        assert_eq!(
            git_ok(&s.repo, &["log", "-1", "--format=%s"]).await,
            "work 0"
        );
        assert_eq!(git_ok(&s.repo, &["branch", "--list", "run/*"]).await, "");
        s.state.stop().await;
    }

    #[tokio::test]
    async fn compare_starts_beside_checkout_run_with_safe_flow_routing() {
        let s = GroupServer::new(FakeWorldOpts {
            auto_sort: true,
            flow_role: Some(json!({
                "harness": "claude",
                "model": "sonnet",
                "yolo": true,
                "extra": "--dangerously-skip-permissions"
            })),
            ..Default::default()
        })
        .await;
        let (st, _) = s
            .post(
                "/api/repos/run?id=app",
                json!({ "action": "ask", "note": "checkout", "branch": false }),
            )
            .await;
        assert_eq!(st, 201);
        until(
            || async { (s.driver.starts.lock().unwrap().len() == 1).then_some(()) },
            "checkout",
        )
        .await;
        let (st, group) = s.start(json!({})).await;
        assert_eq!(st, 201);
        let gid = field(&group, "id");
        until(
            || async { (s.driver.starts.lock().unwrap().len() == 3).then_some(()) },
            "members",
        )
        .await;
        s.finish(1, "done").await;
        s.finish(2, "done").await;
        until(
            || async { (s.driver.starts.lock().unwrap().len() == 4).then_some(()) },
            "reviewer beside checkout run",
        )
        .await;
        let (_, landing) = s.get("/api/landing").await;
        assert!(list_at(&landing, "entries").is_empty());
        {
            let starts = s.driver.starts.lock().unwrap();
            let rev = &starts[3];
            assert_eq!(rev.ctx.cwd, s.repo);
            assert_eq!(rev.ctx.agent["model"], json!("sonnet"));
            assert_eq!(rev.ctx.agent["yolo"], json!(false));
            assert_eq!(rev.ctx.agent["extra"], json!(""));
            assert_eq!(rev.ctx.spec.max_turns, 40);
            assert!(rev.message.contains("git diff"));
            assert!(rev.message.contains("<<<compare"));
        }
        let branches: Vec<String> = list_at(&landing, "runs")
            .iter()
            .map(|r| field(r, "branch"))
            .collect();
        let b_refs: Vec<&str> = branches.iter().map(String::as_str).collect();
        s.finish(3, &comparison(&b_refs)).await;
        until(
            || async {
                let (_, gs) = s.get("/api/groups").await;
                gs.as_array()
                    .and_then(|a| a.iter().find(|g| str_at(g, "id") == Some(&gid)))
                    .and_then(|g| (str_at(g, "state") == Some("picked")).then_some(()))
            },
            "winner picked",
        )
        .await;
        assert!(list_at(&s.get("/api/landing").await.1, "entries").is_empty());
        s.finish(0, "done").await;
        s.state.stop().await;
    }

    #[tokio::test]
    async fn repo_land_all_queues_standalone_and_only_picked_non_pr_group_winner() {
        let s = GroupServer::new(FakeWorldOpts::default()).await;
        let (st, group) = s.start(json!({})).await;
        assert_eq!(st, 201);
        let gid = field(&group, "id");
        let (st, single) = s.start(json!({ "times": 1 })).await;
        assert_eq!(st, 201);
        let standalone = field(&single["branch"], "origin");
        until(
            || async { (s.driver.starts.lock().unwrap().len() == 3).then_some(()) },
            "members + standalone",
        )
        .await;
        s.finish(0, "done").await;
        s.finish(1, "done").await;
        s.finish(2, "done").await;
        until(
            || async { (s.driver.starts.lock().unwrap().len() == 4).then_some(()) },
            "group reviewer",
        )
        .await;
        until(
            || async {
                let (_, l) = s.get("/api/landing").await;
                list_at(&l, "runs")
                    .iter()
                    .any(|r| {
                        str_at(r, "id") == Some(&standalone) && str_at(r, "state") == Some("ready")
                    })
                    .then_some(())
            },
            "standalone ready",
        )
        .await;
        let (st, before) = s
            .post("/api/landing/land-all", json!({ "repo": "app" }))
            .await;
        assert_eq!(st, 200);
        assert_eq!(before["queued"], json!([standalone]));
        assert_eq!(list_at(&before, "skipped").len(), 2);

        let winner = field(&list_at(&group, "members")[0], "origin");
        let loser = field(&list_at(&group, "members")[1], "origin");
        assert_eq!(
            s.post("/api/groups/pick", json!({ "group": gid, "run": winner }))
                .await
                .0,
            200
        );
        let (st, picked) = s
            .post("/api/landing/land-all", json!({ "repo": "app" }))
            .await;
        assert_eq!(st, 200);
        assert_eq!(picked["queued"], json!([winner]));
        assert_eq!(list_at(&picked, "skipped").len(), 1);
        assert_eq!(list_at(&picked, "skipped")[0]["id"], json!(loser));
        s.state.stop().await;
    }

    #[tokio::test]
    async fn caller_gate_requires_operate_and_preflight_invalidation_blocks_stale_reviewer() {
        let s = GroupServer::new(FakeWorldOpts {
            enforce: true,
            ..Default::default()
        })
        .await;
        let body = json!({ "group": "none" }).to_string();
        let (st, text) = http_call(
            &s.addr,
            "POST",
            "/api/groups/drop",
            Some(&body),
            s.limited_token.as_deref(),
        )
        .await;
        assert_eq!(st, 403);
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["need"], json!("operate"));
        assert_eq!(
            s.post("/api/groups/drop", json!({ "group": "none" }))
                .await
                .0,
            404
        );
        s.state.stop().await;

        // Reviewer preflight invalidation on drop
        let entered = Deferred::new();
        let release = Deferred::new();
        let entered2 = entered.clone();
        let release2 = release.clone();
        let preflight: PreflightHook = Arc::new(move |_| {
            let e = entered2.clone();
            let r = release2.clone();
            Box::pin(async move {
                e.release();
                r.wait().await;
            })
        });
        let s2 = GroupServer::new(FakeWorldOpts {
            auto_sort: true,
            reviewer_preflight: Some(preflight),
            ..Default::default()
        })
        .await;
        let (st, g) = s2.start(json!({})).await;
        assert_eq!(st, 201);
        let gid = field(&g, "id");
        until(
            || async { (s2.driver.starts.lock().unwrap().len() == 2).then_some(()) },
            "members",
        )
        .await;
        s2.finish(0, "done").await;
        s2.finish(1, "done").await;
        entered.wait().await;
        let drop_fut = s2.post("/api/groups/drop", json!({ "group": gid }));
        let rel_fut = async {
            until(
                || async {
                    let (_, gs) = s2.get("/api/groups").await;
                    gs.as_array()
                        .and_then(|a| a.iter().find(|x| str_at(x, "id") == Some(&gid)))
                        .and_then(|x| (str_at(x, "state") == Some("dropped")).then_some(()))
                },
                "dropped state",
            )
            .await;
            release.release();
        };
        let ((dst, _), ()) = tokio::join!(drop_fut, rel_fut);
        assert_eq!(dst, 200);
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(
            s2.driver
                .starts
                .lock()
                .unwrap()
                .iter()
                .all(|rec| rec.ctx.spec.max_turns != 40)
        );
        s2.state.stop().await;
    }
}
