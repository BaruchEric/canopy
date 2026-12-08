//! server/health-canopy.test.ts on a real canopy-server: the pieces it
//! lists at its start, the flows lock another canopy holds, a repo's file
//! and canopy's layer, a saved file reaching the checks, a checkout that
//! moved, and the worktrees check; then when the list is the Bun server's.

use super::*;
use canopy_core::health::{HealthCheck, HealthState};
use canopy_core::store::{load_config_at, normalize, save_config_at};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Served {
    addr: String,
    state: Arc<AppState>,
    _dir: tempfile::TempDir,
    base: String,
}

impl Served {
    fn root(&self) -> String {
        format!("{}/root", self.base)
    }
    fn config(&self) -> String {
        format!("{}/config", self.base)
    }
}

async fn git(dir: &str, args: &[&str]) {
    let mut argv = vec![
        "git",
        "-C",
        dir,
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
    ];
    argv.extend_from_slice(args);
    let r = exec(&argv, &ExecOptions::default()).await;
    assert_eq!(r.code, 0, "git {args:?}: {}", r.stderr);
}

/// A scratch root with `app`, a config dir, and a server on it with the
/// config `cfg` and the gates given; `prep` runs on the folder first.
async fn serve_with(cfg: Value, gates: crate::gated::Gates, prep: impl FnOnce(&str)) -> Served {
    let dir = tempfile::tempdir().expect("a folder");
    let base = std::fs::canonicalize(dir.path())
        .expect("a path")
        .to_string_lossy()
        .into_owned();
    let root = format!("{base}/root");
    let config = format!("{base}/config");
    std::fs::create_dir_all(format!("{config}/worktrees")).expect("a folder");
    std::fs::create_dir_all(format!("{config}/trees")).expect("a folder");
    std::fs::create_dir_all(format!("{root}/app")).expect("a folder");
    git(&format!("{root}/app"), &["init", "-q", "-b", "main"]).await;
    prep(&base);
    save_config_at(&config, &cfg).expect("write fixture config");
    let read_dir = config.clone();
    let state = Arc::new(
        AppState::start(crate::app::Setup {
            root: root.clone(),
            config_dir: config.clone(),
            about: json!({}),
            config: Box::new(move || {
                load_config_at(&read_dir)
                    .map(normalize)
                    .map_err(|e| e.to_string())
            }),
            harnesses: Box::new(Vec::new),
            people: Arc::new(crate::people::People::new(&config)),
            gates,
        })
        .await
        .expect("a start"),
    );
    // the watchers start before health, as `serve` starts them
    crate::watch::start(&state).await;
    let server = start(
        &state,
        SelfDeps {
            callers: Arc::new(|| (CallersMode::Log, 0)),
            flows_lock: None,
        },
    );
    let _ = state.health.set(server);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let addr = listener.local_addr().expect("an address").to_string();
    let router = routes().with_state(state.clone());
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Served {
        addr,
        state,
        _dir: dir,
        base,
    }
}

fn off() -> crate::gated::Gates {
    crate::gated::Gates {
        tmux: false,
        chan: false,
        voice: false,
        evaluator: false,
    }
}

async fn serve() -> Served {
    serve_with(json!({}), off(), |_| {}).await
}

async fn call(addr: &str, method: &str, path: &str, body: &str) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(addr)
        .await
        .expect("a connection");
    let raw = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(raw.as_bytes()).await.expect("a write");
    let mut reply = String::new();
    s.read_to_string(&mut reply).await.expect("a reply");
    let status = reply[9..12].parse().unwrap_or(0);
    let body = reply.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

fn checks_of(s: &Served) -> Vec<HealthCheck> {
    s.state
        .health
        .get()
        .map(|h| h.hub.list())
        .unwrap_or_default()
}

fn one(s: &Served, id: &str) -> Option<HealthCheck> {
    checks_of(s).into_iter().find(|c| c.id == id)
}

async fn until(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..200 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("gave up waiting for {what}");
}

#[tokio::test]
async fn a_server_lists_its_own_pieces_and_takes_the_flows_over_once_their_keeper_is_gone() {
    let first = serve().await;
    let ids: Vec<String> = checks_of(&first).into_iter().map(|c| c.id).collect();
    for id in [
        "canopy:tailchan",
        "canopy:registry",
        "canopy:asks",
        "canopy:ranger",
        "canopy:tmux",
        "canopy:stages",
        "canopy:flows",
    ] {
        assert!(ids.iter().any(|x| x == id), "{id} in {ids:?}");
    }
    until("a watch check", || {
        checks_of(&first)
            .iter()
            .any(|c| c.id.starts_with("canopy:watch:"))
    })
    .await;
    assert_eq!(
        one(&first, "canopy:tailchan").map(|c| c.state),
        Some(HealthState::Off)
    );
    assert_eq!(
        one(&first, "canopy:stages").map(|c| c.state),
        Some(HealthState::Off)
    );
    until("the first server's flows check", || {
        one(&first, "canopy:flows").map(|c| c.state) == Some(HealthState::Ok)
    })
    .await;
    until("the watcher check", || {
        checks_of(&first)
            .iter()
            .filter(|c| c.id.starts_with("canopy:watch:"))
            .all(|c| c.state == HealthState::Ok)
    })
    .await;

    // another canopy holds the lock: a live process's pid in the file
    let mut keeper = tokio::process::Command::new("sleep")
        .arg("30")
        .kill_on_drop(true)
        .spawn()
        .expect("a process");
    let pid = keeper.id().unwrap_or(0);
    let second = serve_with(json!({}), off(), |base| {
        std::fs::create_dir_all(format!("{base}/config/flows")).expect("a folder");
        std::fs::write(
            format!("{base}/config/flows/owner.lock"),
            json!({ "pid": pid, "token": "t" }).to_string(),
        )
        .expect("a write");
    })
    .await;
    until("the second server's flows check", || {
        one(&second, "canopy:flows").map(|c| c.state) == Some(HealthState::Down)
    })
    .await;
    assert!(
        one(&second, "canopy:flows")
            .and_then(|c| c.why)
            .is_some_and(|w| w.contains(&format!("pid {pid}")))
    );
    // the button cannot take them while their keeper lives
    let (status, check) = call(&second.addr, "POST", "/api/health/heal?id=canopy:flows", "").await;
    assert_eq!(status, 200);
    assert!(
        check["why"]
            .as_str()
            .is_some_and(|w| w.contains(&format!("canopy pid {pid} still holds it"))),
        "{check}"
    );
    let _ = keeper.kill().await;
    let probe = second.state.health.get().map(|h| h.hub.clone());
    if let Some(hub) = probe.clone() {
        hub.probe_now("canopy:flows").await;
    }
    assert!(
        one(&second, "canopy:flows")
            .and_then(|c| c.why)
            .is_some_and(|w| w.contains("is gone; take them over here"))
    );
    // once it is gone the button takes them over
    let (status, _) = call(&second.addr, "POST", "/api/health/heal?id=canopy:flows", "").await;
    assert_eq!(status, 200);
    until("the flows taken over", || {
        one(&second, "canopy:flows").map(|c| c.state) == Some(HealthState::Ok)
    })
    .await;
    assert!(second.state.flows_lock.lock().unwrap().is_some());
    second.state.stop().await;
    let (status, _) = call(&second.addr, "POST", "/api/health/heal?id=canopy:tmux", "").await;
    assert_eq!(status, 409);
}

/// A raw HTTP server answering 200 to everything.
async fn target() -> (u16, tokio::task::JoinHandle<()>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let port = l.local_addr().map(|a| a.port()).unwrap_or(0);
    let task = tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 2048];
                let _ = s.read(&mut buf).await;
                let _ = s
                    .write_all(
                        b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nup",
                    )
                    .await;
            });
        }
    });
    (port, task)
}

#[tokio::test]
async fn a_repos_file_and_canopys_layer_become_the_repos_checks() {
    let (port, server) = target().await;
    let s = serve_with(json!({}), off(), |base| {
        std::fs::create_dir_all(format!("{base}/root/app/.canopy")).expect("a folder");
        let file = json!({ "checks": [
            { "name": "site", "kind": "http", "url": format!("http://127.0.0.1:{port}/") },
            { "name": "smoke", "kind": "command", "run": "true" }] });
        std::fs::write(
            format!("{base}/root/app/.canopy/health.json"),
            file.to_string(),
        )
        .expect("a write");
    })
    .await;
    until("the repo's http check", || {
        one(&s, "repo:app:site").map(|c| c.state) == Some(HealthState::Ok)
    })
    .await;
    // no remote, so not the user's: the file's command does not run here
    let smoke = one(&s, "repo:app:smoke").expect("the check");
    assert_eq!(
        (smoke.state, smoke.why.as_deref()),
        (HealthState::Off, Some("not run: not your repo"))
    );
    let (status, body) = call(&s.addr, "GET", "/api/repos/health?id=app", "").await;
    assert_eq!(status, 200);
    let names: Vec<String> = body["checks"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|c| {
                    format!(
                        "{}:{}",
                        c["name"].as_str().unwrap_or(""),
                        c["source"].as_str().unwrap_or("")
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(names, ["site:repo", "smoke:repo"]);
    // Persist the override beside the repo-defined checks, then remove just that override.
    let add = format!(r#"{{"name": "api", "kind": "port", "port": {port}}}"#);
    let (status, updated) = call(&s.addr, "POST", "/api/repos/health?id=app", &add).await;
    assert_eq!(status, 200);
    assert!(
        updated["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "api" && c["source"] == "canopy")
    );
    let cfg = load_config_at(&s.config()).unwrap();
    assert_eq!(cfg["health"][format!("{}/app", s.root())][0]["name"], "api");
    assert_eq!(
        call(
            &s.addr,
            "POST",
            "/api/repos/health?id=app",
            r#"{"name": "x", "kind": "port"}"#
        )
        .await
        .0,
        400
    );
    assert_eq!(
        call(&s.addr, "GET", "/api/repos/health?id=nope", "")
            .await
            .0,
        404
    );
    let (status, updated) = call(&s.addr, "DELETE", "/api/repos/health?id=app&name=api", "").await;
    assert_eq!(status, 200);
    assert_eq!(updated["checks"].as_array().unwrap().len(), 2);
    assert!(
        load_config_at(&s.config()).unwrap()["health"]
            .get(format!("{}/app", s.root()))
            .is_none()
    );
    server.abort();
}

#[tokio::test]
async fn a_saved_health_file_reaches_the_checks_without_a_rescan_of_its_own() {
    let s = serve_with(json!({}), off(), |base| {
        std::fs::create_dir_all(format!("{base}/root/app/.canopy")).expect("a folder");
        let file = json!({ "checks": [{ "name": "site", "kind": "port", "port": 1 }] });
        std::fs::write(
            format!("{base}/root/app/.canopy/health.json"),
            file.to_string(),
        )
        .expect("a write");
    })
    .await;
    until("the first sync", || one(&s, "repo:app:site").is_some()).await;
    until("the watcher", || s.state.watchers.running("launch")).await;
    let file = json!({ "checks": [{ "name": "late", "kind": "port", "port": 1 }] });
    std::fs::write(
        format!("{}/app/.canopy/health.json", s.root()),
        file.to_string(),
    )
    .expect("a write");
    // the watcher sees the save and the checks sync a second later; no
    // scan runs in a test, and the timed sync is a minute away
    until("the saved file's checks", || {
        one(&s, "repo:app:late").is_some() && one(&s, "repo:app:site").is_none()
    })
    .await;
}

#[tokio::test]
async fn a_card_for_a_checkout_that_moved_heals_by_a_rescan_and_a_broken_git_stays_an_error() {
    let s = serve().await;
    let gone = one(&s, GONE_CHECK).expect("the check");
    assert_eq!(
        (gone.state, gone.heal),
        (HealthState::Ok, HealMode::SelfHeal)
    );
    let root = s.root();
    std::fs::create_dir_all(format!("{root}/playground")).expect("a folder");
    std::fs::rename(format!("{root}/app"), format!("{root}/playground/app")).expect("a move");
    s.state.rescan().await.expect("a rescan");
    let ids: Vec<String> = s
        .state
        .result
        .read()
        .await
        .repos
        .iter()
        .map(|r| r.id.clone())
        .collect();
    assert!(ids.contains(&"playground/app".to_string()) && !ids.contains(&"app".to_string()));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(one(&s, GONE_CHECK).map(|c| c.state), Some(HealthState::Ok));
    // a card left for a checkout that is gone, after a rescan, is down
    let card = Repo {
        id: "lost".into(),
        path: format!("{root}/lost"),
        error: Some("not a readable repo".into()),
        ..Repo::default()
    };
    s.state.result.write().await.repos.push(card);
    if let Some(h) = s.state.health.get() {
        report_gone(&s.state, &h.hub).await;
    }
    let gone = one(&s, GONE_CHECK).expect("the check");
    assert_eq!(
        (gone.state, gone.why.as_deref()),
        (
            HealthState::Down,
            Some("still on the tree after a rescan: lost")
        )
    );
}

#[tokio::test]
async fn canopy_worktrees_is_kept_ok_with_the_counts_and_the_free_disk() {
    let s = serve().await;
    until("the worktrees check", || {
        one(&s, "canopy:worktrees").map(|c| c.state) == Some(HealthState::Ok)
    })
    .await;
    let c = one(&s, "canopy:worktrees").expect("the check");
    assert_eq!(c.heal, HealMode::Button);
    let detail = c.detail.unwrap_or_default();
    let free = detail
        .strip_prefix("0 run, 0 warm, ")
        .and_then(|r| r.strip_suffix(" GB free"))
        .unwrap_or("");
    let (whole, tenth) = free.split_once('.').unwrap_or(("", ""));
    assert!(
        !whole.is_empty() && whole.bytes().all(|b| b.is_ascii_digit()) && tenth.len() == 1,
        "{detail}"
    );
    // pruning the warm pool runs natively once the pool has adopted
    s.state.warm.adopt().await;
    assert_eq!(
        call(&s.addr, "POST", "/api/health/heal?id=canopy:worktrees", "")
            .await
            .0,
        200
    );
}

#[tokio::test]
async fn the_list_is_answered_unless_a_poll_found_this_server_lists_no_issues() {
    let s = serve().await;
    let (status, body) = call(&s.addr, "GET", "/api/health", "").await;
    assert_eq!(status, 200, "{body}");
    assert!(body["checks"].as_array().is_some_and(|a| !a.is_empty()));
    assert_eq!(health_refusal(&s.state).await.map(|(_, why)| why), None);
    // each trigger rule is a check of its own, ok until it polls
    std::fs::write(
        format!("{}/triggers.json", s.config()),
        r#"{"rules": [{"name": "gh", "source": "github", "repo": "app", "poll": "0 0 29 2 *", "labels": ["Canopy"], "write": false}]}"#,
    )
    .expect("a write");
    let _ = s.state.me.set(Arc::downgrade(&s.state));
    s.state.triggers.load_rules().await;
    let check = serde_json::to_value(one(&s, "canopy:triggers:gh").expect("the rule's check"))
        .expect("json");
    assert_eq!(check["label"], "issue polls: gh");
    assert_eq!(check["state"], "ok");
    assert_eq!(health_refusal(&s.state).await.map(|(_, why)| why), None);
    // a poll that found this server lists no issues says so, and the list
    // is not answered
    use crate::triggers::TriggerOutside as _;
    s.state.trigger_outside.report_poll(
        "gh",
        crate::triggers::Probe::Fail(crate::triggers::CANNOT_LIST.into()),
    );
    assert_eq!(
        health_refusal(&s.state)
            .await
            .map(|(_, why)| why)
            .as_deref(),
        Some("the trigger rules' issue polls cannot list issues on this server")
    );
    let (status, body) = call(&s.addr, "GET", "/api/health", "").await;
    assert_eq!(status, 501);
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|e| e.contains("issue polls"))
    );
    // a rule taken out takes its check with it
    let _ = std::fs::remove_file(format!("{}/triggers.json", s.config()));
    s.state.triggers.load_rules().await;
    assert!(one(&s, "canopy:triggers:gh").is_none());
    assert_eq!(health_refusal(&s.state).await.map(|(_, why)| why), None);
    std::fs::create_dir_all(format!("{}/push", s.config())).expect("a folder");
    std::fs::write(
        format!("{}/push/subscriptions.json", s.config()),
        r#"[{"client":"x"}]"#,
    )
    .expect("a write");
    assert_eq!(health_refusal(&s.state).await.map(|(_, why)| why), None);
    let _ = std::fs::remove_file(format!("{}/push/subscriptions.json", s.config()));
    // A local repo with a remote can report health once its status is known.
    git(
        &format!("{}/app", s.root()),
        &["remote", "add", "origin", "https://example.com/a.git"],
    )
    .await;
    s.state.rescan().await.expect("a rescan");
    assert_eq!(health_refusal(&s.state).await.map(|(_, why)| why), None);
    assert_eq!(
        call(&s.addr, "GET", "/api/repos/health?id=app", "").await.0,
        200
    );
    let _ = std::fs::remove_dir_all(format!("{}/worktrees", s.config()));
}

#[tokio::test]
async fn broker_and_library_sync_make_the_list_unknown_while_ranger_has_a_native_check() {
    let chan = crate::gated::Gates {
        chan: true,
        ..off()
    };
    let s = serve_with(json!({}), chan, |_| {}).await;
    assert_eq!(health_refusal(&s.state).await.map(|(_, why)| why), None);
    let tmux = crate::gated::Gates {
        tmux: true,
        ..off()
    };
    let s = serve_with(json!({ "ranger": { "on": true } }), tmux, |_| {}).await;
    assert_eq!(health_refusal(&s.state).await.map(|(_, why)| why), None);
    // kept shells are the shells' own pass now (`terms/keeping.rs`)
    let s = serve_with(json!({ "keepShells": true }), tmux, |_| {}).await;
    assert_eq!(
        health_refusal(&s.state)
            .await
            .map(|(_, why)| why)
            .as_deref(),
        None
    );
    // librarySync is kept natively now (`libsync.rs`), so turning it on is known
    let s = serve_with(json!({ "librarySync": "on" }), off(), |_| {}).await;
    assert_eq!(health_refusal(&s.state).await.map(|(_, why)| why), None);
    // and with none of them, the ranger turned on reads down for want of tmux
    let s = serve_with(json!({ "ranger": { "on": true } }), off(), |_| {}).await;
    until("the ranger's start", || {
        one(&s, "canopy:ranger").map(|c| c.state) == Some(HealthState::Down)
    })
    .await;
    let r = one(&s, "canopy:ranger").expect("the check");
    let tape: Vec<HealthState> = r.history.iter().map(|e| e.state).collect();
    assert_eq!(tape, [HealthState::Off, HealthState::Down]);
    assert_eq!(r.why.as_deref(), Some("this backend has no tmux"));
}

#[test]
fn the_flows_lock_reads_as_the_bun_servers_probe_words_it() {
    assert_eq!(
        flows_result(FlowsLockView {
            owner: true,
            holder: 0
        }),
        ProbeResult::Ok { detail: None }
    );
    let why = |r: ProbeResult| match r {
        ProbeResult::Down { why, .. } => why,
        _ => String::new(),
    };
    assert_eq!(
        why(flows_result(FlowsLockView {
            owner: false,
            holder: 0
        })),
        "the flows lock could not be taken; flows started here are not kept across a restart"
    );
    let me = std::process::id();
    assert_eq!(
        why(flows_result(FlowsLockView {
            owner: false,
            holder: me
        })),
        format!(
            "canopy pid {me} keeps the flows; flows started here are not kept across a restart"
        )
    );
    let dir = tempfile::tempdir().expect("a folder");
    let d = dir.path().to_string_lossy().into_owned();
    assert!(lock_at_start(&d).owner);
    std::fs::create_dir_all(dir.path().join("flows")).expect("a folder");
    std::fs::write(
        dir.path().join("flows/owner.lock"),
        r#"{"pid": 1, "token": "t"}"#,
    )
    .expect("a write");
    assert_eq!(
        lock_at_start(&d),
        FlowsLockView {
            owner: false,
            holder: 1
        }
    );
}

/// tailchan.onHealthGaveUp's words: a repo's check under its repo's name, or
/// its id when the scan lost it; the reason is the why, else the state.
#[test]
fn a_check_that_gave_up_is_named_for_the_dm() {
    use canopy_core::health::{CheckShape, new_check};
    let shape = |scope| CheckShape {
        id: "x".into(),
        label: "tests".into(),
        scope,
        heal: HealMode::Auto,
        button: false,
    };
    let mut repo = new_check(
        shape(HealthScope::Repo {
            repo_id: "/dev/app".into(),
        }),
        0.0,
        None,
    );
    repo.state = HealthState::GaveUp;
    repo.why = Some("exit 1".into());
    assert_eq!(
        gave_up_text(&repo, Some("app")),
        "app: tests keeps failing (exit 1); canopy stopped healing it"
    );
    assert_eq!(
        gave_up_text(&repo, None),
        "/dev/app: tests keeps failing (exit 1); canopy stopped healing it"
    );
    let mut own = new_check(shape(HealthScope::Canopy), 0.0, None);
    own.label = "tmux server".into();
    own.state = HealthState::GaveUp;
    assert_eq!(
        gave_up_text(&own, None),
        "tmux server keeps failing (gave-up); canopy stopped healing it"
    );
}
