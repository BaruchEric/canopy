//! server/repohealth.test.ts, case by case. The http and port probes reach
//! a raw server of the test's own on a free port.

use super::*;
use crate::health::{HubDeps, ProbeFn};
use canopy_core::health::{HEAL_MAX, HealthState, HealthTimings};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn a_check_runs_canopys_own_cli_from_the_working_repo() {
    use std::os::unix::fs::PermissionsExt;
    // a stand-in canopy-rs where a checkout's release build sits, so the
    // test needs no build of its own
    let canopy = tempfile::tempdir().unwrap();
    let release = canopy.path().join("rust/target/release");
    std::fs::create_dir_all(&release).unwrap();
    let cli = release.join("canopy-rs");
    std::fs::write(&cli, "#!/bin/sh\necho \"canopy $* in $(pwd -P)\"\n").unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
    let dir = canopy.path().to_string_lossy().into_owned();
    let run = run_with_env(Arc::new(move || {
        check_env_with(crate::runtools::canopy_rs_in(&dir, None, || None))
    }));
    let work = tempfile::tempdir().unwrap();
    let result = run(
        vec!["sh".into(), "-c".into(), r#""$CANOPY_CLI" version"#.into()],
        work.path().to_string_lossy().into_owned(),
        30_000,
    )
    .await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    let here = std::fs::canonicalize(work.path()).unwrap();
    assert_eq!(
        result.stdout.trim(),
        format!("canopy version in {}", here.display())
    );
}

#[test]
fn a_checks_canopy_cli_is_canopy_rs_by_its_path() {
    assert_eq!(
        check_env(),
        [("CANOPY_CLI".to_string(), crate::runtools::canopy_rs())]
    );
}

fn repo_at(path: &str) -> Repo {
    Repo {
        id: "app".into(),
        name: "app".into(),
        path: path.into(),
        source: "root".into(),
        ..Repo::default()
    }
}

fn repo() -> Repo {
    repo_at("/tmp/app")
}

fn ran(code: i32, stdout: &str, stderr: &str) -> ExecResult {
    ExecResult {
        code,
        stdout: stdout.into(),
        stderr: stderr.into(),
    }
}

fn run_with(f: impl Fn(Vec<String>) -> ExecResult + Send + Sync + 'static) -> RunFn {
    let f = Arc::new(f);
    Arc::new(move |argv, _cwd, _ms| {
        let f = f.clone();
        Box::pin(async move { f(argv) })
    })
}

fn no_tasks() -> ProbeDeps {
    ProbeDeps {
        task_status: None,
        restart_task: None,
        run: run_here(),
    }
}

fn status_of(status: &str, code: Option<f64>) -> TaskStatusFn {
    let s = status.to_string();
    Arc::new(move |_r, _n| {
        let s = s.clone();
        Box::pin(async move { Ok(Some((s, code))) })
    })
}

fn tasks(status: &str, code: Option<f64>) -> ProbeDeps {
    ProbeDeps {
        task_status: Some(status_of(status, code)),
        ..no_tasks()
    }
}

/// A raw HTTP server answering 500 on /bad and 200 elsewhere.
async fn serve() -> (u16, tokio::task::JoinHandle<()>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let port = l.local_addr().map(|a| a.port()).unwrap_or(0);
    let task = tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 2048];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]);
                let status = if head.starts_with("GET /bad") {
                    "500 Internal Server Error"
                } else {
                    "200 OK"
                };
                let reply =
                    format!("HTTP/1.1 {status}\r\ncontent-length: 1\r\nconnection: close\r\n\r\nx");
                let _ = s.write_all(reply.as_bytes()).await;
            });
        }
    });
    (port, task)
}

async fn probe(c: Value, deps: &ProbeDeps) -> ProbeResult {
    probe_for(&c, &repo(), deps)()
        .await
        .unwrap_or_else(|e| fail(&e, None))
}

#[tokio::test]
async fn http_a_2xx_or_3xx_passes_with_its_time_anything_else_fails_expect_narrows_it() {
    let (port, server) = serve().await;
    let base = format!("http://127.0.0.1:{port}");
    let ok = probe(
        json!({ "name": "a", "kind": "http", "url": format!("{base}/") }),
        &no_tasks(),
    )
    .await;
    let ProbeResult::Ok { detail: Some(d) } = ok else {
        panic!("not ok: {ok:?}");
    };
    let ms = d.strip_prefix("200 in ").and_then(|r| r.strip_suffix("ms"));
    assert!(
        ms.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())),
        "{d}"
    );
    let bad = probe(
        json!({ "name": "a", "kind": "http", "url": format!("{base}/bad") }),
        &no_tasks(),
    )
    .await;
    assert!(matches!(bad, ProbeResult::Down { ref why, .. } if why == "answered 500"));
    let expected = probe(
        json!({ "name": "a", "kind": "http", "url": format!("{base}/bad"), "expect": 500 }),
        &no_tasks(),
    )
    .await;
    assert!(matches!(expected, ProbeResult::Ok { .. }));
    let other = probe(
        json!({ "name": "a", "kind": "http", "url": format!("{base}/"), "expect": 204 }),
        &no_tasks(),
    )
    .await;
    assert!(matches!(other, ProbeResult::Down { ref why, .. } if why == "answered 200, not 204"));
    server.abort();
}

#[tokio::test]
async fn http_and_port_nothing_listening_is_down() {
    // The client owns its local port for this test, and only the server listens.
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let client = tokio::net::TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let port = client.local_addr().unwrap().port();
    let http = probe(
        json!({ "name": "a", "kind": "http", "url": format!("http://127.0.0.1:{port}/") }),
        &no_tasks(),
    )
    .await;
    assert_eq!(http, fail("nothing listening", None));
    let tcp = probe(
        json!({ "name": "a", "kind": "port", "port": port }),
        &no_tasks(),
    )
    .await;
    assert_eq!(tcp, fail("nothing listening", None));
}

#[tokio::test]
async fn a_name_that_does_not_resolve_is_buns_words_for_it() {
    let http = probe(
        json!({ "name": "a", "kind": "http", "url": "http://nonexistent.invalid/" }),
        &no_tasks(),
    )
    .await;
    assert_eq!(
        http,
        fail("getaddrinfo ENOTFOUND nonexistent.invalid", None)
    );
    let tcp = probe(
        json!({ "name": "a", "kind": "port", "port": 80, "host": "nonexistent.invalid" }),
        &no_tasks(),
    )
    .await;
    assert_eq!(tcp, fail("getaddrinfo ENOTFOUND nonexistent.invalid", None));
}

#[tokio::test]
async fn port_a_listener_passes() {
    let (port, server) = serve().await;
    let r = probe(
        json!({ "name": "a", "kind": "port", "port": port }),
        &no_tasks(),
    )
    .await;
    assert!(matches!(r, ProbeResult::Ok { .. }), "{r:?}");
    server.abort();
}

#[tokio::test]
async fn task_its_status_as_a_state() {
    let at = |status: &str| {
        let deps = tasks(status, Some(1.0));
        async move { probe(json!({ "name": "a", "kind": "task", "task": "dev" }), &deps).await }
    };
    assert!(matches!(at("running").await, ProbeResult::Ok { .. }));
    assert!(matches!(at("backoff").await, ProbeResult::Healing { .. }));
    assert!(matches!(at("gave-up").await, ProbeResult::GaveUp { .. }));
    assert_eq!(at("failed").await, fail("exited 1", None));
    assert_eq!(at("exited").await, fail("exited cleanly", None));
    assert_eq!(at("stopped").await, ProbeResult::off_why("stopped by hand"));
    assert_eq!(at("idle").await, ProbeResult::off_why("not started"));
    let none = ProbeDeps {
        task_status: Some(Arc::new(|_r, _n| Box::pin(async { Ok(None) }))),
        ..no_tasks()
    };
    assert_eq!(
        probe(json!({ "name": "a", "kind": "task", "task": "dev" }), &none).await,
        fail("no task named dev", None)
    );
    // with no task hub wired, a task check is down saying so
    assert_eq!(
        probe(
            json!({ "name": "a", "kind": "task", "task": "dev" }),
            &no_tasks()
        )
        .await,
        fail(NO_TASKS, None)
    );
}

#[tokio::test]
async fn while_off_unless_its_task_runs_then_the_kinds_probe() {
    let (port, server) = serve().await;
    let status = Arc::new(std::sync::Mutex::new("stopped".to_string()));
    let s = status.clone();
    let deps = ProbeDeps {
        task_status: Some(Arc::new(move |_r, _n| {
            let now = s.lock().map(|x| x.clone()).unwrap_or_default();
            Box::pin(async move { Ok(Some((now, None))) })
        })),
        ..no_tasks()
    };
    let c = json!({ "name": "site", "kind": "http", "url": format!("http://127.0.0.1:{port}/"), "while": "dev" });
    let p: ProbeFn = probe_for(&c, &repo(), &deps);
    assert_eq!(p().await, Ok(ProbeResult::off_why("only while dev runs")));
    *status.lock().unwrap_or_else(|e| e.into_inner()) = "running".into();
    assert!(matches!(p().await, Ok(ProbeResult::Ok { .. })));
    server.abort();
}

#[tokio::test]
async fn command_exit_0_passes_with_its_last_line_else_its_last_line_is_why() {
    let run = run_with(|argv| {
        if argv.get(2).map(String::as_str) == Some("good") {
            ran(0, "a\nall fine\n", "")
        } else {
            ran(2, "", "boom\n")
        }
    });
    let deps = ProbeDeps { run, ..no_tasks() };
    assert_eq!(
        probe(
            json!({ "name": "a", "kind": "command", "run": "good" }),
            &deps
        )
        .await,
        pass(Some("all fine"))
    );
    assert_eq!(
        probe(
            json!({ "name": "a", "kind": "command", "run": "bad" }),
            &deps
        )
        .await,
        fail("boom", Some("exit 2"))
    );
}

#[tokio::test]
async fn command_runs_in_the_repo_through_a_login_shell() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().to_string_lossy().into_owned();
    let c = json!({ "name": "a", "kind": "command", "run": "basename $(pwd)" });
    let r = probe_for(&c, &repo_at(&path), &no_tasks())().await;
    let last = canopy_core::pathx::basename(&path);
    assert_eq!(r, Ok(pass(Some(&last))));
}

#[tokio::test]
async fn compose_running_and_healthy_passes_anything_else_is_down() {
    let at = |out: &'static str, code: i32| {
        let deps = ProbeDeps {
            run: run_with(move |_| ran(code, out, "")),
            ..no_tasks()
        };
        async move {
            probe(
                json!({ "name": "a", "kind": "compose", "service": "db" }),
                &deps,
            )
            .await
        }
    };
    assert_eq!(
        at(
            r#"{"State":"running","Health":"","Status":"Up 3 minutes"}"#,
            0
        )
        .await,
        pass(Some("Up 3 minutes"))
    );
    assert_eq!(
        at(r#"[{"State":"running","Health":"unhealthy"}]"#, 0).await,
        fail("db running, unhealthy", None)
    );
    assert_eq!(at("", 0).await, fail("db is not running", None));
    assert!(matches!(at("", 1).await, ProbeResult::Down { .. }));
}

#[test]
fn compose_rows_reads_lines_and_arrays_skipping_junk() {
    let row = |s: &str| ComposeRow {
        state: Some(s.into()),
        ..ComposeRow::default()
    };
    assert_eq!(
        compose_rows("{\"State\":\"running\"}\n{\"State\":\"exited\"}\nnope"),
        vec![row("running"), row("exited")]
    );
    assert_eq!(
        compose_rows(r#"[{"State":"running","Other":1}]"#),
        vec![row("running")]
    );
}

#[tokio::test]
async fn a_fix_runs_first_else_a_task_restarts_and_a_compose_service_restarts() {
    let calls = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let (c1, c2) = (calls.clone(), calls.clone());
    let deps = ProbeDeps {
        task_status: None,
        restart_task: Some(Arc::new(move |_r, n| {
            c1.lock()
                .map(|mut v| v.push(format!("task {n}")))
                .unwrap_or_default();
            Box::pin(async { Ok(()) })
        })),
        run: run_with(move |argv| {
            c2.lock()
                .map(|mut v| v.push(argv.join(" ")))
                .unwrap_or_default();
            ran(0, "", "")
        }),
    };
    let heal = |c: Value| match heal_for(&c, &repo(), &deps) {
        Some(Heal::Run(f)) => Some(f),
        _ => None,
    };
    for c in [
        json!({ "name": "a", "kind": "task", "task": "dev", "fix": "make up" }),
        json!({ "name": "a", "kind": "task", "task": "dev" }),
        json!({ "name": "a", "kind": "compose", "service": "db", "file": "c.yml" }),
    ] {
        let f = heal(c).expect("a heal");
        assert_eq!(f().await, Ok(()));
    }
    assert_eq!(
        calls.lock().map(|v| v.clone()).unwrap_or_default(),
        [
            "sh -lc make up",
            "task dev",
            "docker compose -f c.yml restart db"
        ]
    );
    assert!(
        heal_for(
            &json!({ "name": "a", "kind": "port", "port": 1 }),
            &repo(),
            &deps
        )
        .is_none()
    );
    // with no task hub wired, a task's restart is a heal this port does not run
    assert!(matches!(
        heal_for(
            &json!({ "name": "a", "kind": "task", "task": "dev" }),
            &repo(),
            &no_tasks()
        ),
        Some(Heal::Unwired(_))
    ));
}

#[tokio::test]
async fn a_fix_that_fails_throws_its_last_line() {
    let deps = ProbeDeps {
        run: run_with(|_| ran(1, "", "no docker\n")),
        ..no_tasks()
    };
    let Some(Heal::Run(f)) = heal_for(
        &json!({ "name": "a", "kind": "port", "port": 1, "fix": "x" }),
        &repo(),
        &deps,
    ) else {
        panic!("no heal");
    };
    assert_eq!(f().await, Err("no docker".into()));
}

const TIMINGS: HealthTimings = HealthTimings {
    base: 5.0,
    cap: 20.0,
    reset_after: 300_000.0,
    heal_max: HEAL_MAX,
};

fn test_hub() -> Arc<HealthHub> {
    let (tx, _) = tokio::sync::broadcast::channel(16);
    HealthHub::new(HubDeps {
        timings: TIMINGS,
        debounce: Duration::from_millis(5),
        ..HubDeps::new(tx, None)
    })
}

struct Setup {
    hub: Arc<HealthHub>,
    rh: Arc<RepoHealth>,
    files: Arc<Mutex<HashMap<String, String>>>,
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.rh.stop();
        self.hub.stop();
    }
}

fn setup(
    files: &[(&str, String)],
    canopy: Value,
    repos: Vec<Repo>,
    own: bool,
    probes: ProbeDeps,
) -> Setup {
    let hub = test_hub();
    let files: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(
        files
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect(),
    ));
    let f = files.clone();
    let cfg = json!({ "health": canopy });
    let rh = RepoHealth::new(RepoHealthDeps {
        hub: hub.clone(),
        probes,
        repos: Arc::new(move || {
            let repos = repos.clone();
            Box::pin(async move { repos })
        }),
        own: Arc::new(move |_| Box::pin(async move { own })),
        seed: Arc::new(|_| false),
        config: Arc::new(move || Ok(cfg.clone())),
        read_file: Some(Arc::new(move |r: Repo| {
            let text = f.lock().ok().and_then(|m| m.get(&r.path).cloned());
            Box::pin(async move { text })
        })),
        config_dir: None,
    });
    Setup { hub, rh, files }
}

#[tokio::test]
async fn a_repos_file_becomes_checks_under_repo_id_name_with_its_errors() {
    let file = json!({ "checks": [{ "name": "api", "kind": "port", "port": 1 }, { "name": "x", "kind": "nope" }] }).to_string();
    let s = setup(
        &[("/tmp/app", file)],
        json!({}),
        vec![repo()],
        true,
        no_tasks(),
    );
    s.rh.sync().await;
    assert_eq!(s.hub.ids("repo:"), ["repo:app:api"]);
    assert_eq!(
        s.hub.get("repo:app:api").map(|c| c.scope),
        Some(HealthScope::Repo {
            repo_id: "app".into()
        })
    );
    assert_eq!(s.rh.of("app").errors.len(), 1);
}

#[tokio::test]
async fn a_sync_that_changes_nothing_keeps_the_checks_history_a_removed_check_leaves() {
    let file = json!({ "checks": [{ "name": "api", "kind": "port", "port": 1 }] }).to_string();
    let s = setup(
        &[("/tmp/app", file)],
        json!({}),
        vec![repo()],
        true,
        no_tasks(),
    );
    s.rh.sync().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let before = s.hub.get("repo:app:api").expect("the check");
    assert_eq!(before.state, HealthState::Down);
    s.rh.sync().await;
    assert_eq!(
        s.hub.get("repo:app:api").map(|c| c.since),
        Some(before.since)
    );
    s.files
        .lock()
        .map(|mut m| m.insert("/tmp/app".into(), r#"{"checks":[]}"#.into()))
        .unwrap_or_default();
    s.rh.sync().await;
    assert!(s.hub.ids("repo:").is_empty());
    assert!(s.rh.of("app").checks.is_empty());
}

#[tokio::test]
async fn a_check_canopy_will_not_run_is_off_saying_why() {
    let file =
        json!({ "checks": [{ "name": "smoke", "kind": "command", "run": "true" }] }).to_string();
    let s = setup(
        &[("/tmp/app", file)],
        json!({}),
        vec![repo()],
        false,
        no_tasks(),
    );
    s.rh.sync().await;
    let c = s.hub.get("repo:app:smoke").expect("the check");
    assert_eq!(
        (c.state, c.why.as_deref(), c.heal, c.button),
        (
            HealthState::Off,
            Some("not run: not your repo"),
            HealMode::None,
            false
        )
    );
}

#[tokio::test]
async fn canopys_layer_adds_checks_to_a_repo_with_no_file() {
    let s = setup(
        &[],
        json!({ "/tmp/app": [{ "name": "site", "kind": "port", "port": 1 }] }),
        vec![repo()],
        true,
        no_tasks(),
    );
    s.rh.sync().await;
    assert_eq!(s.hub.ids("repo:"), ["repo:app:site"]);
    assert_eq!(s.rh.of("app").checks[0]["source"], "canopy");
}

#[tokio::test]
async fn an_auto_task_check_restarts_its_task_until_it_runs() {
    let status = Arc::new(std::sync::Mutex::new("failed".to_string()));
    let restarts = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let (s1, s2, r1) = (status.clone(), status.clone(), restarts.clone());
    let probes = ProbeDeps {
        task_status: Some(Arc::new(move |_r, _n| {
            let now = s1.lock().map(|x| x.clone()).unwrap_or_default();
            Box::pin(async move { Ok(Some((now, None))) })
        })),
        restart_task: Some(Arc::new(move |_r, n| {
            r1.lock().map(|mut v| v.push(n)).unwrap_or_default();
            *s2.lock().unwrap_or_else(|e| e.into_inner()) = "running".into();
            Box::pin(async { Ok(()) })
        })),
        run: run_here(),
    };
    let s = setup(
        &[],
        json!({ "/tmp/app": [{ "name": "dev", "kind": "task", "task": "dev", "heal": "auto", "every": 5 }] }),
        vec![repo()],
        true,
        probes,
    );
    s.rh.sync().await;
    for _ in 0..50 {
        if s.hub.get("repo:app:dev").map(|c| c.state) == Some(HealthState::Ok) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        restarts.lock().map(|v| v.clone()).unwrap_or_default(),
        ["dev"]
    );
    assert_eq!(
        s.hub.get("repo:app:dev").map(|c| c.state),
        Some(HealthState::Ok)
    );
}

/// one command check with a long `every`, whose command the test answers
fn smoke() -> (Setup, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let code = Arc::new(AtomicUsize::new(1));
    let probes = Arc::new(AtomicUsize::new(0));
    let (c, p) = (code.clone(), probes.clone());
    let deps = ProbeDeps {
        run: run_with(move |_| {
            p.fetch_add(1, Ordering::SeqCst);
            if c.load(Ordering::SeqCst) == 0 {
                ran(0, "fine\n", "")
            } else {
                ran(1, "", "stale\n")
            }
        }),
        ..no_tasks()
    };
    let s = setup(
        &[],
        json!({ "/tmp/app": [{ "name": "smoke", "kind": "command", "run": "x", "every": 3600, "heal": "none" }] }),
        vec![repo()],
        true,
        deps,
    );
    (s, code, probes)
}

async fn settle(hub: &HealthHub, state: HealthState) {
    for _ in 0..50 {
        if hub.get("repo:app:smoke").map(|c| c.state) == Some(state) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn a_run_that_stops_working_on_a_repo_probes_its_down_checks_again() {
    let (s, code, probes) = smoke();
    s.rh.sync().await;
    settle(&s.hub, HealthState::Down).await;
    assert_eq!(probes.load(Ordering::SeqCst), 1);
    // the agent fixed it; the check's own timer is an hour away
    code.store(0, Ordering::SeqCst);
    s.rh.on_run("r1", "app", "working");
    s.rh.on_run("r1", "app", "waiting");
    s.rh.on_run("r1", "app", "working");
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(probes.load(Ordering::SeqCst), 1);
    s.rh.on_run("r1", "app", "idle");
    settle(&s.hub, HealthState::Ok).await;
    let c = s.hub.get("repo:app:smoke").expect("the check");
    assert_eq!(
        (c.state, c.detail.as_deref()),
        (HealthState::Ok, Some("fine"))
    );
    assert_eq!(probes.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_well_check_a_run_seen_only_at_rest_and_another_repos_run_probe_nothing() {
    let (s, code, probes) = smoke();
    s.rh.sync().await;
    settle(&s.hub, HealthState::Down).await;
    s.rh.on_run("r1", "app", "idle");
    s.rh.on_run("r1", "app", "idle");
    s.rh.on_run("r2", "other", "working");
    s.rh.on_run("r2", "other", "done");
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(probes.load(Ordering::SeqCst), 1);
    s.rh.on_run("r3", "app", "working");
    s.rh.on_run("r3", "app", "failed");
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(probes.load(Ordering::SeqCst), 2);
    code.store(0, Ordering::SeqCst);
    s.rh.on_run("r4", "app", "working");
    s.rh.on_run("r4", "app", "done");
    settle(&s.hub, HealthState::Ok).await;
    assert_eq!(probes.load(Ordering::SeqCst), 3);
    s.rh.on_run("r5", "app", "working");
    s.rh.on_run("r5", "app", "done");
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(probes.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn a_health_file_serde_cannot_hold_is_listed_as_an_error_not_refused() {
    let file = r#"{"checks": [{"name": "\ud800", "kind": "port", "port": 1}]}"#.to_string();
    let s = setup(
        &[("/tmp/app", file)],
        json!({}),
        vec![repo()],
        true,
        no_tasks(),
    );
    s.rh.sync().await;
    let q: HashMap<String, String> = [("id".to_string(), "app".to_string())].into();
    let (status, body) = s.rh.handle("GET", &q, b"", Some(repo())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["checks"], json!([]));
    let error = body["errors"][0].as_str().unwrap_or("");
    assert!(
        error.starts_with(".canopy/health.json is not JSON: "),
        "{body}"
    );
}

#[tokio::test]
async fn the_routes_refuse_as_the_bun_servers_do_and_a_valid_write_needs_the_config_writer() {
    let file = json!({ "checks": [{ "name": "api", "kind": "port", "port": 1 }] }).to_string();
    let s = setup(
        &[("/tmp/app", file)],
        json!({}),
        vec![repo()],
        true,
        no_tasks(),
    );
    s.rh.sync().await;
    let q = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    };
    let got =
        s.rh.handle("GET", &q(&[("id", "app")]), b"", Some(repo()))
            .await;
    assert_eq!(
        (got.0.as_u16(), got.1["checks"][0]["name"].clone()),
        (200, json!("api"))
    );
    let none = s.rh.handle("GET", &q(&[("id", "nope")]), b"", None).await;
    assert_eq!(
        none,
        (StatusCode::NOT_FOUND, json!({ "error": "no repo nope" }))
    );
    let bad =
        s.rh.handle(
            "POST",
            &q(&[("id", "app")]),
            br#"{"name":"x","kind":"port"}"#,
            Some(repo()),
        )
        .await;
    assert_eq!(
        bad,
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "x: a port check needs a port, 1 to 65535" })
        )
    );
    let not_json =
        s.rh.handle("POST", &q(&[("id", "app")]), b"nope", Some(repo()))
            .await;
    assert_eq!(
        not_json,
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "a check is an object" })
        )
    );
    let good =
        s.rh.handle(
            "POST",
            &q(&[("id", "app")]),
            br#"{"name":"x","kind":"port","port":2}"#,
            Some(repo()),
        )
        .await;
    // these deps keep no config folder to store a check in
    let unwired = (
        StatusCode::NOT_IMPLEMENTED,
        json!({ "error": "this server has no config folder to keep checks in" }),
    );
    assert_eq!(good, unwired);
    let delete =
        s.rh.handle(
            "DELETE",
            &q(&[("id", "app"), ("name", "x")]),
            b"",
            Some(repo()),
        )
        .await;
    assert_eq!(delete, unwired);
    let put =
        s.rh.handle("PUT", &q(&[("id", "app")]), b"", Some(repo()))
            .await;
    assert_eq!(
        put,
        (
            StatusCode::METHOD_NOT_ALLOWED,
            json!({ "error": "method not allowed" })
        )
    );
    // a number past a double and a lone surrogate, which serde cannot hold,
    // make a malformed body
    for body in [
        &br#"{"name":"x","kind":"port","port":1,"every":1e999}"#[..],
        br#"{"name":"\ud800"}"#,
    ] {
        let unheld =
            s.rh.handle("POST", &q(&[("id", "app")]), body, Some(repo()))
                .await;
        assert_eq!(
            unheld,
            (
                StatusCode::BAD_REQUEST,
                json!({ "error": "malformed body" })
            ),
            "{}",
            String::from_utf8_lossy(body)
        );
    }
    let empty =
        s.rh.handle("POST", &q(&[("id", "app")]), b"", Some(repo()))
            .await;
    assert_eq!(
        empty,
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "a check is an object" })
        )
    );
}

/// A raw server that reads each request, then does one thing: `reset`
/// closes with no linger (an RST), `fin` closes its side cleanly, `garbage`
/// answers a line that is not HTTP. An RST before the request is read is no
/// case: Bun's fetch says "Unable to connect" or "closed unexpectedly" by
/// which its event loop sees first.
async fn misbehave(mode: &'static str) -> (u16, tokio::task::JoinHandle<()>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let port = l.local_addr().map(|a| a.port()).unwrap_or(0);
    let task = tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 2048];
                let _ = s.read(&mut buf).await;
                if mode == "reset" {
                    let _ = s.set_zero_linger();
                    drop(s);
                    return;
                }
                if mode == "garbage" {
                    let _ = s.write_all(b"garbage nonsense\r\n\r\n").await;
                }
                let _ = s.shutdown().await;
                tokio::time::sleep(Duration::from_millis(200)).await;
            });
        }
    });
    (port, task)
}

/// What Bun 1.4's fetch threw for each, through `connectWhy`, read off a
/// Bun probe of the same kinds of server on macOS. rustls and hyper said
/// "Connection reset by peer (os error 54)", "invalid HTTP version
/// parsed", "received corrupt message of type InvalidContentType" and
/// "builder error: invalid port number".
#[tokio::test]
async fn an_http_check_that_gets_no_answer_says_what_buns_fetch_says() {
    let http = |url: String| async move {
        probe(
            json!({ "name": "a", "kind": "http", "url": url }),
            &no_tasks(),
        )
        .await
    };
    let (reset, a) = misbehave("reset").await;
    let (fin, b) = misbehave("fin").await;
    let (garbage, c) = misbehave("garbage").await;
    let closed = fail(CLOSED, None);
    assert_eq!(http(format!("http://127.0.0.1:{reset}/")).await, closed);
    assert_eq!(http(format!("http://127.0.0.1:{fin}/")).await, closed);
    // the URL as the WHATWG parser writes it back, fragment and all
    assert_eq!(
        http(format!("http://127.0.0.1:{garbage}")).await,
        fail(&malformed(&format!("http://127.0.0.1:{garbage}/")), None)
    );
    assert_eq!(
        http(format!("http://127.0.0.1:{garbage}/a/../b?x=1#frag")).await,
        fail(
            &malformed(&format!("http://127.0.0.1:{garbage}/b?x=1#frag")),
            None
        )
    );
    assert_eq!(
        malformed("http://h/"),
        "Malformed_HTTP_Response fetching \"http://h/\". For more information, pass `verbose: true` in the second argument to fetch()"
    );
    // TLS to a port that speaks plain HTTP
    let (plain, d) = serve().await;
    assert_eq!(
        http(format!("https://127.0.0.1:{plain}/")).await,
        fail(
            "EPROTO: The TLS handshake failed. Does the server speak TLS on this port?",
            None
        )
    );
    for url in ["http://127.0.0.1:99999/", "http://[zz/", "http://:80/"] {
        assert_eq!(
            http(url.into()).await,
            fail("fetch() URL is invalid (ERR_INVALID_URL)", None),
            "{url}"
        );
    }
    for t in [a, b, c, d] {
        t.abort();
    }
}

/// No route to the host is the fetch's typo hint under the errno's name,
/// however deep reqwest wraps the stream's error.
#[test]
fn no_route_reads_as_buns_fetch_however_deep_it_is_wrapped() {
    let raw = |n: rustix::io::Errno| std::io::Error::from_raw_os_error(n.raw_os_error());
    let wrapped = |e: std::io::Error| {
        std::io::Error::other(std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    };
    assert_eq!(
        fetch_io_why(&wrapped(raw(rustix::io::Errno::HOSTUNREACH)), "h"),
        "EHOSTUNREACH: Was there a typo in the url or port?"
    );
    assert_eq!(
        fetch_io_why(&raw(rustix::io::Errno::NETUNREACH), "h"),
        "ENETUNREACH: Was there a typo in the url or port?"
    );
    assert_eq!(
        fetch_io_why(&wrapped(raw(rustix::io::Errno::CONNREFUSED)), "h"),
        "nothing listening"
    );
    assert_eq!(
        fetch_io_why(&wrapped(raw(rustix::io::Errno::CONNRESET)), "h"),
        CLOSED
    );
    let tls = std::io::Error::other(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        rustls::Error::InvalidMessage(rustls::InvalidMessage::InvalidContentType),
    ));
    assert_eq!(fetch_io_why(&tls, "h"), TLS_FAILED);
}

/// `Bun.connect` threw ECONNREFUSED for an IPv6 host with no route, and
/// dialled `[::1]` as `::1`. A port check says nothing listening for both.
#[tokio::test]
async fn a_port_check_that_cannot_connect_is_nothing_listening() {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let client = tokio::net::TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let port = client.local_addr().unwrap().port();
    for host in ["[::1]", "::1", "localhost"] {
        assert_eq!(
            probe(
                json!({ "name": "a", "kind": "port", "port": port, "host": host }),
                &no_tasks()
            )
            .await,
            fail("nothing listening", None),
            "{host}"
        );
    }
}

/// core/exec.ts hands back what Bun.spawn throws when a program cannot
/// start; a compose check on a machine with no docker said "No such file
/// or directory (os error 2)" here.
#[tokio::test]
async fn a_program_that_cannot_start_fails_with_buns_spawn_words() {
    let work = tempfile::tempdir().unwrap();
    let dir = work.path().to_string_lossy().into_owned();
    let missing = run_here()(vec!["no-such-program-xyz".into()], dir.clone(), 5_000).await;
    assert_eq!(
        missing,
        ran(
            127,
            "",
            "Error: Executable not found in $PATH: \"no-such-program-xyz\""
        )
    );
    let gone = run_here()(
        vec!["sh".into(), "-c".into(), "true".into()],
        format!("{dir}/gone"),
        5_000,
    )
    .await;
    assert_eq!(
        gone,
        ran(
            127,
            "",
            "Error: ENOENT: no such file or directory, posix_spawn 'sh'"
        )
    );
    let deps = no_tasks();
    let compose = json!({ "name": "db", "kind": "compose", "service": "db" });
    let heal = heal_for(&compose, &repo_at(&format!("{dir}/gone")), &deps);
    let Some(Heal::Run(heal)) = heal else {
        panic!("a compose check restarts its service");
    };
    let why = heal().await.unwrap_err();
    assert!(
        why == "Error: Executable not found in $PATH: \"docker\""
            || why.starts_with("Error: ENOENT"),
        "{why}"
    );
}

/// An every past what a JavaScript timer holds polled every millisecond in
/// Bun; here Duration::from_secs_f64 panicked inside the sync and every
/// check after it, and every repo after its repo, went missing.
#[tokio::test]
async fn an_every_past_a_timers_range_keeps_the_sync_going() {
    let file = json!({ "checks": [
        { "name": "huge", "kind": "port", "port": 1, "every": 1e20 },
        { "name": "after", "kind": "port", "port": 1 }
    ] })
    .to_string();
    let s = setup(
        &[("/tmp/app", file)],
        json!({}),
        vec![repo()],
        true,
        no_tasks(),
    );
    s.rh.sync().await;
    assert_eq!(s.hub.ids("repo:"), ["repo:app:after", "repo:app:huge"]);
    let info = s.rh.of("app").to_json();
    assert_eq!(
        canopy_core::jsjson::stringify_compact(&info["checks"][0]["every"]),
        "100000000000000000000"
    );
}
