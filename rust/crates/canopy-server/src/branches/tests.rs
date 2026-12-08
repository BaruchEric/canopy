//! `src/server/landing-run.test.ts`'s branch runs over the API, case by
//! case, against scratch repos and a driver that does the work itself:
//! the run route's branch flag and its default for propose, the worktree a
//! branch run works in and its work item, its settle state, "land" through
//! the landing routes, and a follow-up on a branch. A branch that opens a
//! PR (`pr: true`) reports a local refusal through both the landing notice
//! and the explicit open route. GitHub creation still belongs to Bun.

use super::*;
use crate::app::{Setup, about, router};
use crate::gate::Gatekeeper;
use crate::gated::Gates;
use crate::people::People;
use canopy_auth::{CallerBook, CallerGate, CallersMode, OriginPolicy};
use canopy_core::driver::{DriveExit, DriverCaps, RunCtx, RunDriver};
use canopy_core::exec::{ExecOptions, exec};
use canopy_core::runtypes::RunResult;
use canopy_core::store::CanopyConfig;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// What the driver was started with, and a gate a run waits on while set.
#[derive(Default)]
struct Shared {
    prompts: Mutex<Vec<(String, String, Option<String>)>>,
    hold: Mutex<Option<Arc<tokio::sync::Semaphore>>>,
}

/// `CommitDriver`: one commit in its cwd, then done; a message saying
/// "leave it" commits nothing.
struct CommitDriver {
    shared: Arc<Shared>,
    ctx: Mutex<Option<Arc<RunCtx>>>,
    stopping: Arc<std::sync::atomic::AtomicBool>,
}

impl RunDriver for CommitDriver {
    fn harness(&self) -> &'static str {
        "claude"
    }
    fn label(&self) -> &'static str {
        "Claude Code"
    }
    fn caps(&self) -> DriverCaps {
        DriverCaps::default()
    }
    fn check(&self) -> Option<String> {
        None
    }
    fn start(&self, ctx: Arc<RunCtx>, message: String) {
        *lock(&self.ctx) = Some(ctx.clone());
        let shared = self.shared.clone();
        let stopping = self.stopping.clone();
        tokio::spawn(async move {
            let n = {
                let mut p = lock(&shared.prompts);
                p.push((ctx.cwd.clone(), message.clone(), ctx.spec.resume.clone()));
                p.len()
            };
            let hold = lock(&shared.hold).clone();
            if let Some(h) = hold {
                let _ = h.acquire().await;
            }
            let stopped = || stopping.load(std::sync::atomic::Ordering::SeqCst);
            if !stopped() && !message.contains("leave it") {
                std::fs::write(format!("{}/work-{n}.txt", ctx.cwd), "work\n").unwrap();
                let git = |args: &[&str]| {
                    let mut argv = vec![
                        "git",
                        "-C",
                        &ctx.cwd,
                        "-c",
                        "user.name=t",
                        "-c",
                        "user.email=t@t",
                    ];
                    argv.extend_from_slice(args);
                    argv.iter().map(|s| s.to_string()).collect::<Vec<String>>()
                };
                for args in [
                    git(&["add", "-A"]),
                    git(&["commit", "-q", "-m", "the work"]),
                ] {
                    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
                    exec(&argv, &ExecOptions::default()).await;
                }
            }
            if stopped() {
                ctx.exited(DriveExit {
                    code: None,
                    stderr: "stopped".into(),
                    error: None,
                });
                return;
            }
            ctx.session("sess-1");
            let result: RunResult =
                serde_json::from_value(json!({ "text": "done", "durationMs": 1, "turns": 1 }))
                    .unwrap();
            ctx.result(result, None);
            ctx.exited(DriveExit {
                code: Some(0),
                stderr: String::new(),
                error: None,
            });
        });
    }
    fn say(&self, _text: String) {}
    fn stop(&self) {
        self.stopping
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

struct Served {
    addr: String,
    state: Arc<AppState>,
    shared: Arc<Shared>,
    root: String,
    config: String,
    _t: tempfile::TempDir,
}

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
    r.stdout.trim().to_string()
}

/// A server on a scratch root holding `proj` (one commit on main) and
/// `bare` (no commit), keeping the flows lock and the landing records.
async fn serve() -> Served {
    serve_with_prs(&[]).await
}

async fn serve_with_prs(records: &[(&str, &str)]) -> Served {
    let t = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(t.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let root = format!("{base}/root");
    let proj = format!("{root}/proj");
    std::fs::create_dir_all(&proj).unwrap();
    exec(
        &["git", "init", "-q", "-b", "main", &proj],
        &ExecOptions::default(),
    )
    .await;
    std::fs::write(format!("{proj}/a.txt"), "one\n").unwrap();
    sh(&proj, &["add", "-A"]).await;
    sh(&proj, &["commit", "-q", "-m", "one"]).await;
    let bare = format!("{root}/bare");
    std::fs::create_dir_all(&bare).unwrap();
    exec(&["git", "init", "-q", &bare], &ExecOptions::default()).await;
    let config = format!("{base}/config");
    std::fs::create_dir_all(&config).unwrap();
    for (name, text) in records {
        let prs = std::path::Path::new(&config).join("prs");
        std::fs::create_dir_all(&prs).unwrap();
        std::fs::write(prs.join(name), text).unwrap();
    }
    let state = Arc::new(
        AppState::start(Setup {
            root: root.clone(),
            config_dir: config.clone(),
            about: about("/r"),
            config: Box::new(|| Ok(CanopyConfig::default())),
            harnesses: Box::new(|| vec!["claude"]),
            people: Arc::new(People::new(&config)),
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
    *state.runs.kit.lock().unwrap() = format!("{base}/no-kit.json");
    let shared = Arc::new(Shared::default());
    let s2 = shared.clone();
    *state.runs.driver.lock().unwrap() = Some(Arc::new(move |_h: &str| -> Arc<dyn RunDriver> {
        Arc::new(CommitDriver {
            shared: s2.clone(),
            ctx: Mutex::new(None),
            stopping: Arc::default(),
        })
    }));
    assert!(state.keep_flows().await);
    let book = CallerBook::open(t.path().join("callers.json"));
    let keeper = Arc::new(Gatekeeper {
        gate: CallerGate::new(Arc::new(book), CallersMode::Log, Arc::new(|_: &str| {})),
        policy: OriginPolicy::default(),
        beyond_loopback: false,
        loopback_wanted: false,
        people: Some(state.people.clone()),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let app = router(state.clone(), keeper, &root);
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    Served {
        addr,
        state,
        shared,
        root,
        config,
        _t: t,
    }
}

async fn call(addr: &str, method: &str, path: &str, body: &str) -> (u16, Value) {
    let raw = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(raw.as_bytes()).await.unwrap();
    let mut answer = String::new();
    s.read_to_string(&mut answer).await.unwrap();
    let status = answer[9..12].parse().unwrap();
    let text = answer.split("\r\n\r\n").nth(1).unwrap_or("");
    (status, serde_json::from_str(text).unwrap_or(Value::Null))
}

async fn post(s: &Served, path: &str, body: Value) -> (u16, Value) {
    call(&s.addr, "POST", path, &body.to_string()).await
}

async fn get(s: &Served, path: &str) -> Value {
    call(&s.addr, "GET", path, "").await.1
}

async fn run_of(s: &Served, id: &str) -> Option<Value> {
    get(s, "/api/runs")
        .await
        .as_array()?
        .iter()
        .find(|r| r["id"] == json!(id))
        .cloned()
}

async fn until<T, F, Fu>(what: &str, read: F) -> T
where
    F: Fn() -> Fu,
    Fu: std::future::Future<Output = Option<T>>,
{
    let start = Instant::now();
    loop {
        if let Some(v) = read().await {
            return v;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "gave up waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

async fn settled_ready(s: &Served, id: &str) -> Value {
    until("the run to settle ready", || async {
        run_of(s, id)
            .await
            .filter(|r| r["status"] == json!("done") && r["branch"]["state"] == json!("ready"))
    })
    .await
}

fn last_prompt(s: &Served) -> (String, String, Option<String>) {
    lock(&s.shared.prompts).last().cloned().unwrap()
}

#[tokio::test]
async fn branch_true_works_in_a_worktree_on_a_run_branch_settles_ready_and_lands_on_main() {
    let s = serve().await;
    let (status, run) = post(
        &s,
        "/api/repos/run?id=proj",
        json!({"action": "ask", "note": "add a file", "branch": true}),
    )
    .await;
    assert_eq!(status, 201, "{run}");
    let id = field(&run, "id");
    let b = run["branch"].clone();
    assert_eq!(
        field(&b, "name"),
        format!("run/{}-add-a-file", field(&b, "work"))
    );
    assert!(field(&b, "dir").starts_with(&format!("{}/worktrees", s.config)));
    let done = until("the run to settle ready", || async {
        run_of(&s, &id)
            .await
            .filter(|r| r["branch"]["state"] == json!("ready"))
    })
    .await;
    assert_eq!(done["outcome"], json!("changed"));
    let (cwd, message, _) = last_prompt(&s);
    assert_eq!(cwd, field(&b, "dir"));
    assert!(message.contains("do not push"));
    let proj = format!("{}/proj", s.root);
    let before = sh(&proj, &["rev-parse", "HEAD"]).await;
    let info = until("the record to keep the session", || async {
        let info = get(&s, "/api/landing").await;
        (info["runs"][0]["session"] == json!("sess-1")).then_some(info)
    })
    .await;
    let runs: Vec<Value> = info["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| json!([r["id"], r["state"], r["session"]]))
        .collect();
    assert_eq!(runs, vec![json!([b["origin"], "ready", "sess-1"])]);
    assert_eq!(sh(&proj, &["rev-parse", "HEAD"]).await, before);
    let (status, _) = post(&s, "/api/landing/land", json!({ "run": id })).await;
    assert_eq!(status, 200);
    let landed = until("the entry to land", || async {
        get(&s, "/api/landing").await["entries"]
            .as_array()?
            .iter()
            .find(|e| e["state"] == json!("landed"))
            .cloned()
    })
    .await;
    assert_eq!(landed["noGates"], json!(true));
    assert_eq!(sh(&proj, &["log", "-1", "--format=%s"]).await, "the work");
    let dir = field(&b, "dir");
    until("the worktree to go", || async {
        (!std::path::Path::new(&dir).exists()).then_some(())
    })
    .await;
}

#[tokio::test]
async fn a_branch_run_is_named_after_its_work_item_which_is_written_at_start_and_asked_for_as_a_trailer()
 {
    let s = serve().await;
    let (_, run) = post(
        &s,
        "/api/repos/run?id=proj",
        json!({"action": "ask", "note": "add a file", "branch": true}),
    )
    .await;
    let id = field(&run, "id");
    let work = field(&run["branch"], "work");
    assert!(canopy_core::work::is_work_id(&work));
    assert_eq!(
        field(&run["branch"], "name"),
        format!("run/{work}-add-a-file")
    );
    let file = format!("{}/work/{work}.json", s.config);
    let origin = field(&run["branch"], "origin");
    let item = until("the item to record its run and branch", || async {
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).ok()?).ok()?;
        (saved["runs"] == json!([id]) && saved["branches"] == json!([origin])).then_some(saved)
    })
    .await;
    assert_eq!(item["title"], json!("add a file"));
    assert_eq!(item["from"], json!({ "kind": "note" }));
    assert_eq!(item["repos"], json!(["proj"]));
    settled_ready(&s, &id).await;
    assert!(
        last_prompt(&s)
            .1
            .contains(&format!("\"Canopy-Work: {work}\""))
    );
    until("the item to record the ready branch", || async {
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).ok()?).ok()?;
        (saved["state"] == json!("review")
            && field(&saved["notes"][0], "text").starts_with("branch ready, "))
        .then_some(())
    })
    .await;
    let got = get(&s, &format!("/api/work/one?id={work}")).await;
    assert_eq!(got["state"], json!("review"));
    assert_eq!(got["notes"][0]["by"], json!("canopy"));
    assert!(field(&got["notes"][0], "text").starts_with("branch ready, "));
}

#[tokio::test]
async fn propose_goes_on_a_branch_by_default_and_branch_false_keeps_it_in_the_checkout() {
    let s = serve().await;
    let (_, r1) = post(
        &s,
        "/api/repos/run?id=proj",
        json!({"action": "propose", "note": "plan a thing"}),
    )
    .await;
    assert_eq!(
        field(&r1["branch"], "name"),
        format!("run/{}-plan-a-thing", field(&r1["branch"], "work"))
    );
    let id1 = field(&r1, "id");
    until("the propose run", || async {
        run_of(&s, &id1)
            .await
            .filter(|r| r["status"] == json!("done"))
    })
    .await;
    let (_, r2) = post(
        &s,
        "/api/repos/run?id=proj",
        json!({"action": "propose", "note": "leave it", "branch": false}),
    )
    .await;
    assert!(r2.get("branch").is_none());
    let id2 = field(&r2, "id");
    until("the checkout run", || async {
        run_of(&s, &id2)
            .await
            .filter(|r| r["status"] == json!("done"))
    })
    .await;
}

#[tokio::test]
async fn a_run_in_the_checkout_and_a_branch_run_go_side_by_side() {
    let s = serve().await;
    let (_, r1) = post(
        &s,
        "/api/repos/run?id=proj",
        json!({"action": "ask", "note": "leave it"}),
    )
    .await;
    let (status, b) = post(
        &s,
        "/api/repos/run?id=proj",
        json!({"action": "ask", "note": "leave it", "branch": true}),
    )
    .await;
    assert_eq!(status, 201);
    let id1 = field(&r1, "id");
    until("the checkout run", || async {
        run_of(&s, &id1)
            .await
            .filter(|r| r["status"] == json!("done"))
    })
    .await;
    let bid = field(&b, "id");
    let settled = until("the branch run to settle with nothing", || async {
        run_of(&s, &bid)
            .await
            .filter(|r| r["branch"]["state"] == json!("nothing"))
    })
    .await;
    assert_eq!(settled["outcome"], json!("unchanged"));
    s.state.branches.queue().drained().await;
    assert_eq!(
        post(&s, "/api/prs/open", json!({"run":bid})).await,
        (
            409,
            json!({"error":"only a ready run opens a PR; this one is nothing"})
        )
    );
}

#[tokio::test]
async fn a_repo_with_nothing_to_cut_from_propose_falls_back_to_the_checkout_an_explicit_branch_is_refused()
 {
    let s = serve().await;
    let (status, r) = post(
        &s,
        "/api/repos/run?id=bare",
        json!({"action": "ask", "note": "x", "branch": true}),
    )
    .await;
    assert_eq!(status, 400);
    assert!(field(&r, "error").contains("no main or master"));
    let failed = get(&s, "/api/work?repo=bare").await;
    let items = failed["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["title"], json!("x"));
    assert_eq!(items[0]["state"], json!("dropped"));
    assert!(field(&items[0], "reason").contains("the run did not start"));
    let (_, p) = post(
        &s,
        "/api/repos/run?id=bare",
        json!({"action": "propose", "note": "leave it"}),
    )
    .await;
    assert!(p.get("branch").is_none());
    let pid = field(&p, "id");
    until("the bare repo's run", || async {
        run_of(&s, &pid)
            .await
            .filter(|r| r["status"] == json!("done"))
    })
    .await;
    let after = get(&s, "/api/work?repo=bare").await;
    assert_eq!(after["items"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_bad_branch_flag_is_a_400() {
    let s = serve().await;
    let (status, _) = post(
        &s,
        "/api/repos/run?id=proj",
        json!({"action": "ask", "note": "x", "branch": "yes"}),
    )
    .await;
    assert_eq!(status, 400);
}

#[tokio::test]
async fn pr_true_marks_the_branch_to_open_a_pr_when_ready_with_no_remote_it_waits_as_ready_with_a_notice()
 {
    let s = serve().await;
    let (status, _) = post(
        &s,
        "/api/repos/run?id=proj",
        json!({"action": "ask", "note": "x", "pr": "yes"}),
    )
    .await;
    assert_eq!(status, 400);
    let (status, off) = post(
        &s,
        "/api/repos/run?id=proj",
        json!({"action": "ask", "note": "x", "branch": false, "pr": true}),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(
        field(&off, "error"),
        "only a run on a branch of its own can open a PR"
    );
    let (status, run) = post(
        &s,
        "/api/repos/run?id=proj",
        json!({"action": "ask", "note": "open a pr", "branch": true, "pr": true}),
    )
    .await;
    assert_eq!(status, 201, "{run}");
    assert_eq!(run["branch"]["openPr"], json!(true));
    let id = field(&run, "id");
    settled_ready(&s, &id).await;
    let why = "its repo has no remote to push to";
    until("the failed PR open notice", || async {
        let (code, queue) = call(&s.addr, "GET", "/api/landing", "").await;
        assert_eq!(code, 200);
        queue["notices"]
            .as_array()?
            .iter()
            .any(|n| n["kind"] == "held" && n["why"] == format!("its PR did not open: {why}"))
            .then_some(())
    })
    .await;
    let (code, answer) = post(&s, "/api/prs/open", json!({"run":id})).await;
    assert_eq!((code, answer), (409, json!({"error": why})));
}

#[tokio::test]
async fn a_ready_branch_takes_one_later_run_with_erics_words_or_with_none_to_resume_and_never_a_second_beside_it()
 {
    let s = serve().await;
    let (_, first) = post(
        &s,
        "/api/repos/run?id=proj",
        json!({"action": "ask", "note": "add a flag", "branch": true}),
    )
    .await;
    let origin = field(&first["branch"], "origin");
    settled_ready(&s, &field(&first, "id")).await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *lock(&s.shared.hold) = Some(gate.clone());
    let before = lock(&s.shared.prompts).len();
    let (status, res) = post(
        &s,
        "/api/landing/followup",
        json!({ "id": origin, "note": "  rename the flag  " }),
    )
    .await;
    assert_eq!(status, 201, "{res}");
    let said = res["run"].clone();
    assert_eq!(field(&said["branch"], "origin"), origin);
    assert_eq!(said["note"], json!("follow-up"));
    let sent = until("the run to reach the driver", || async {
        lock(&s.shared.prompts).get(before).cloned()
    })
    .await;
    assert_eq!(sent.0, field(&first["branch"], "dir"));
    assert!(sent.1.contains("rename the flag"));
    // a Claude branch resumes its last session
    assert_eq!(sent.2.as_deref(), Some("sess-1"));
    assert_eq!(
        post(&s, "/api/prs/open", json!({"run":origin})).await,
        (
            409,
            json!({"error":"the run is still going; open its PR once it ends"})
        )
    );
    let again = post(
        &s,
        "/api/landing/followup",
        json!({ "id": origin, "note": "and another" }),
    )
    .await;
    assert_eq!(
        again,
        (
            409,
            json!({ "error": "a run is working on this branch; say to it instead" })
        )
    );
    *lock(&s.shared.hold) = None;
    gate.add_permits(10);
    settled_ready(&s, &field(&said, "id")).await;
    let before = lock(&s.shared.prompts).len();
    let (status, resumed) = post(&s, "/api/landing/followup", json!({ "id": origin })).await;
    assert_eq!(status, 201);
    let resume = resumed["run"].clone();
    assert_eq!(resume["note"], json!("resume"));
    assert_eq!(field(&resume["branch"], "origin"), origin);
    let sent = until("the run to reach the driver", || async {
        lock(&s.shared.prompts).get(before).cloned()
    })
    .await;
    assert!(
        sent.1
            .contains("Carry on with the task from where you stopped.")
    );
    settled_ready(&s, &field(&resume, "id")).await;
}

#[tokio::test]
async fn a_pr_open_checks_the_remote_and_dirty_worktree_before_contacting_github() {
    let s = serve().await;
    let proj = format!("{}/proj", s.root);
    let bare = format!("{}/../origin.git", s.root);
    exec(
        &["git", "init", "-q", "--bare", &bare],
        &ExecOptions::default(),
    )
    .await;
    sh(&proj, &["remote", "add", "origin", &bare]).await;
    sh(&proj, &["push", "-q", "origin", "main"]).await;
    let (status, run) = post(
        &s,
        "/api/repos/run?id=proj",
        json!({"action": "ask", "note": "open a pr", "branch": true, "pr": true}),
    )
    .await;
    assert_eq!(status, 201, "{run}");
    let id = field(&run["branch"], "origin");
    settled_ready(&s, &field(&run, "id")).await;
    s.state.landing.idle().await;
    let open = || post(&s, "/api/prs/open", json!({"run": id, "draft": true}));
    let (status, answer) = open().await;
    assert_eq!(
        (status, answer),
        (409, json!({"error":"its remote origin is not on GitHub"}))
    );
    let (status, watches) = call(&s.addr, "GET", "/api/prs", "").await;
    assert_eq!((status, watches), (200, json!([])));

    std::fs::write(format!("{}/loose", field(&run["branch"], "dir")), "edit").unwrap();
    assert_eq!(
        open().await,
        (
            409,
            json!({"error":"its worktree has changes not committed"})
        )
    );
    s.state.landing.mark_pr(&id, Some(7.0));
    assert_eq!(
        open().await,
        (409, json!({"error":"it opened PR #7 already"}))
    );
}

#[tokio::test]
async fn the_keeper_lists_finished_watches_once_and_leaves_their_files_alone() {
    let older = r#"{"id":"one","runId":"run-1","number":1,"openedAt":10,"state":{"status":"closed"},"checking":{"head":"old"}}"#;
    let newer = r#"{"id":"two","number":2,"openedAt":20,"state":{"status":"merged"},"rebasing":true,"extra":7}"#;
    let s = serve_with_prs(&[
        ("a.json", older),
        ("b.json", newer),
        ("broken.json", "{"),
        ("junk.json", "{}"),
    ])
    .await;
    let (status, watches) = call(&s.addr, "GET", "/api/prs", "").await;
    assert_eq!(status, 200);
    assert_eq!(
        watches,
        json!([
            {"id":"two","number":2,"openedAt":20,"state":{"status":"merged"},"extra":7},
            {"id":"one","runId":"run-1","number":1,"openedAt":10,"state":{"status":"closed"}}
        ])
    );
    assert_eq!(
        post(&s, "/api/prs/rebase", json!({"run":"run-1"})).await,
        (409, json!({"error":"it is closed"}))
    );
    assert_eq!(
        post(&s, "/api/prs/rebase", json!({"run":"two"})).await,
        (409, json!({"error":"it is merged"}))
    );
    let path = format!("{}/prs/a.json", s.config);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), older);
    std::fs::remove_file(path).unwrap();
    assert_eq!(get(&s, "/api/prs").await, watches);
    assert_eq!(
        post(&s, "/api/prs/close", json!({"run":"run-1"})).await,
        (200, json!({"ok":true}))
    );
    assert_eq!(
        post(&s, "/api/prs/set", json!({"run":"missing"})).await,
        (404, json!({"error":"no PR by that id"}))
    );
}

#[tokio::test]
async fn the_keeper_adopts_live_and_swept_watches_and_lists_them_newest_first() {
    let s = serve_with_prs(&[
        (
            "old.json",
            r#"{"id":"old","number":2,"openedAt":5,"state":{"status":"merged"}}"#,
        ),
        (
            "live.json",
            r#"{"id":"live","number":3,"openedAt":10,"state":{"status":"closed"},"swept":0}"#,
        ),
    ])
    .await;
    let (status, watches) = call(&s.addr, "GET", "/api/prs", "").await;
    assert_eq!(status, 200);
    assert_eq!(
        watches,
        json!([
            {"id":"live","number":3,"openedAt":10,"state":{"status":"closed"},"swept":0},
            {"id":"old","number":2,"openedAt":5,"state":{"status":"merged"}}
        ])
    );
    assert_eq!(
        post(&s, "/api/prs/rebase", json!({"run":"missing"})).await,
        (404, json!({"error":"no PR by that id"}))
    );
    assert_eq!(
        post(&s, "/api/prs/open", json!({"run":"x","draft":null}))
            .await
            .0,
        400
    );
}

#[tokio::test]
async fn run_export_names_pr_state_and_prune_holds_open_pr_runs_alone() {
    let s = serve_with_prs(&[
        (
            "aaaaaaaa.json",
            r#"{"id":"aaaaaaaa","runId":"aaaaaaaa","number":7,"openedAt":20,"state":{"status":"open"},"fixing":{"run":"cccccccc","key":"check:test"}}"#,
        ),
        (
            "bbbbbbbb.json",
            r#"{"id":"bbbbbbbb","runId":"bbbbbbbb","number":8,"openedAt":10,"state":{"status":"merged"}}"#,
        ),
    ])
    .await;
    // Seed three expired transcripts: open PR origin, its fix run, and a merged PR origin.
    let old_end: i64 = 1_000;
    let runs_dir = canopy_core::pathx::join(&s.config, "runs");
    std::fs::create_dir_all(&runs_dir).unwrap();
    let mut index_lines = String::new();
    for (id, origin) in [
        ("aaaaaaaa", "aaaaaaaa"),
        ("cccccccc", "aaaaaaaa"),
        ("bbbbbbbb", "bbbbbbbb"),
    ] {
        let dir = canopy_core::pathx::join(&runs_dir, id);
        std::fs::create_dir_all(&dir).unwrap();
        let run = json!({
            "id": id,
            "repoId": "proj",
            "action": "ask",
            "verb": "ask",
            "progress": "done",
            "expectsChange": false,
            "chat": false,
            "harness": "claude",
            "note": "fix",
            "status": "done",
            "startedAt": old_end - 100,
            "endedAt": old_end,
            "steps": [],
            "prompt": null,
            "branch": {
                "name": format!("run/{id}"),
                "target": "main",
                "base": "abc",
                "dir": "/tmp/none",
                "state": "ready",
                "origin": origin,
            }
        });
        std::fs::write(canopy_core::pathx::join(&dir, "run.json"), run.to_string()).unwrap();
        let row = json!({
            "id": id,
            "repo": "proj",
            "action": "ask",
            "harness": "claude",
            "status": "done",
            "note": "fix",
            "started": old_end - 100,
            "ended": old_end,
        });
        index_lines.push_str(&row.to_string());
        index_lines.push('\n');
    }
    std::fs::write(
        canopy_core::pathx::join(&runs_dir, "index.jsonl"),
        index_lines,
    )
    .unwrap();

    // Export names the PR and its state.
    let mut stream = tokio::net::TcpStream::connect(&s.addr).await.unwrap();
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let req = format!(
        "GET /api/runs/aaaaaaaa/export HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
        s.addr
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    assert!(reply.contains("PR #7 open"), "{reply}");

    // Prune drops the expired merged PR's run and keeps the open PR's origin and fix run.
    let (status, pruned) = post(&s, "/api/runs/prune", json!({})).await;
    assert_eq!(status, 200, "{pruned}");
    assert_eq!(pruned, json!({ "removed": ["bbbbbbbb"], "kept": 2 }));
    assert!(std::path::Path::new(&canopy_core::pathx::join(&runs_dir, "aaaaaaaa")).exists());
    assert!(std::path::Path::new(&canopy_core::pathx::join(&runs_dir, "cccccccc")).exists());
    assert!(!std::path::Path::new(&canopy_core::pathx::join(&runs_dir, "bbbbbbbb")).exists());
}

/* ---------- capacity-heard.test.ts: a run's reading reaches capacity ---------- */

#[tokio::test]
async fn a_runs_rate_limit_event_is_the_backends_reading_and_capacity_json_keeps_it() {
    let s = serve().await;
    // the hub as main makes it, reading no CLI and never starting its clock
    let mut deps = crate::capacity::CapacityDeps::new(
        s.state.events.clone(),
        &s.config,
        Arc::new(|| Ok(canopy_core::capacity::normalize_capacity(None))),
    );
    deps.cli_readers.clear();
    deps.watch_files.clear();
    wire_capacity(&s.state, &mut deps);
    let hub = crate::capacity::CapacityHub::new(deps);
    let _ = s.state.capacity.set(hub);
    let claude = || async {
        get(&s, "/api/capacity").await["capacity"]
            .as_array()
            .and_then(|a| a.iter().find(|c| c["harness"] == json!("claude")).cloned())
            .unwrap_or(Value::Null)
    };
    let before = claude().await;
    assert_eq!(
        (&before["fiveHour"], &before["weekly"], &before["source"]),
        (&Value::Null, &Value::Null, &json!("unknown"))
    );
    let fake = format!(
        "{}/../../../src/core/testdata/fake-claude.ts",
        env!("CARGO_MANIFEST_DIR")
    );
    let bun = canopy_core::exec::which("bun").unwrap_or_else(|| "/usr/local/bin/bun".into());
    *s.state.runs.driver.lock().unwrap() = Some(Arc::new(move |_h: &str| -> Arc<dyn RunDriver> {
        Arc::new(canopy_core::claudedrive::ClaudeDriver::new(
            canopy_core::claudedrive::ClaudeOptions {
                command: Some(vec![bun.clone(), fake.clone()]),
                base_env: Some(vec![
                    ("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into()),
                    ("HOME".into(), std::env::var("HOME").unwrap_or_default()),
                    ("FAKE_CLAUDE_MODE".into(), "counted".into()),
                ]),
                ..Default::default()
            },
        ))
    }));
    let started = canopy_core::types::now_ms() as f64;
    let (status, run) = post(
        &s,
        "/api/repos/run?id=proj",
        json!({"action": "ask", "note": "how much is left"}),
    )
    .await;
    assert_eq!(status, 201, "{run}");
    let id = field(&run, "id");
    until("the run to end", || async {
        run_of(&s, &id)
            .await
            .filter(|r| r["status"] == json!("done"))
    })
    .await;
    let read = until("the reading", || async {
        let c = claude().await;
        (c["source"] == json!("run")).then_some(c)
    })
    .await;
    const HOUR: f64 = 3_600_000.0;
    assert_eq!(read["fiveHour"]["used"], json!(0.62));
    assert_eq!(read["weekly"]["used"], json!(0.4));
    assert_eq!(read["hit"], Value::Null);
    let five = read["fiveHour"]["resetsAt"].as_f64().unwrap();
    assert!(five > started + HOUR - 5_000.0);
    assert!(five < canopy_core::types::now_ms() as f64 + HOUR + 5_000.0);
    assert!(read["weekly"]["resetsAt"].as_f64().unwrap() > started + 71.0 * HOUR);
    let file = crate::capacity::capacity_file(&s.config);
    let kept = until("the kept count", || async {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).ok()?).ok()?;
        v.get("windows")?.get("claude").cloned()
    })
    .await;
    assert_eq!(
        kept,
        json!({ "fiveHour": read["fiveHour"], "weekly": read["weekly"] })
    );
}
