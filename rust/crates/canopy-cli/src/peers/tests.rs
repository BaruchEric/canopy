//! peersroot.test.ts case by case, and the subcommands' reads of the
//! config and of a fake backend's `/api/peers`. The cases that run the CLI
//! itself (the gate, peerSync off, a detached take, no root to ask) are in
//! tests/peers.rs.

use super::*;
use crate::ask::AskError;
use crate::ask::tests::Fake;
use serde_json::json;
use std::sync::Mutex;

const B: &str = "http://127.0.0.1:7850";

fn said(self_name: &str, root: Option<&str>) -> PeersAnswer {
    PeersAnswer::Said {
        self_name: json!(self_name),
        root: root.map(|r| json!(r)),
    }
}

// describe("peersRoot")

#[test]
fn root_wins_with_no_backend_asked() {
    // "--root wins, with no backend asked"
    assert_eq!(
        peers_root(
            Some("/x/dev"),
            "mac",
            B,
            &PeersAnswer::Not("refused".into())
        ),
        Ok("/x/dev".into())
    );
}

#[test]
fn otherwise_the_backends_own_root() {
    assert_eq!(
        peers_root(None, "mac", B, &said("mac", Some("/Users/e/dev"))),
        Ok("/Users/e/dev".into())
    );
}

#[test]
fn a_backend_that_did_not_answer_is_an_error_never_the_current_directory() {
    let r = peers_root(
        None,
        "mac",
        B,
        &PeersAnswer::Not("connection refused".into()),
    );
    let e = r.unwrap_err();
    assert!(e.contains("pass --root"), "{e}");
    assert!(e.contains("connection refused"), "{e}");
}

#[test]
fn another_machines_backend_is_refused() {
    let e = peers_root(None, "mac", B, &said("mini", Some("/home/eric/dev"))).unwrap_err();
    assert!(e.contains("is mini, not this machine (mac)"), "{e}");
}

#[test]
fn an_older_backend_with_no_root_is_refused() {
    for answer in [said("mac", None), said("mac", Some(""))] {
        let e = peers_root(None, "mac", B, &answer).unwrap_err();
        assert!(e.contains("does not say"), "{e}");
    }
    let unnamed = PeersAnswer::Said {
        self_name: Value::Null,
        root: Some(json!("/x")),
    };
    assert_eq!(
        peers_root(None, "mac", B, &unnamed),
        Err(format!(
            "the backend at {B} is unnamed, not this machine (mac); pass --root <the folder canopy ui scans>"
        ))
    );
}

// the subcommands against a config and a fake backend

fn config(sync: &str) -> CanopyConfig {
    canopy_core::store::normalize(json!({
        "self": "mac",
        "peers": [{ "name": "mini", "alias": "mini", "root": "/tmp/nowhere", "repos": ["a/*"] }, { "name": "nas", "alias": "nas", "root": "/share", "role": "mirror" }],
        "peerSync": sync,
    }))
}

fn caller() -> Caller {
    Caller {
        config_dir: "/nonexistent/canopy-cli-test".into(),
        env_api: Some("http://backend.test".into()),
        ..Default::default()
    }
}

type Asked = Mutex<Vec<(String, String, String)>>;

/// The subcommand against a backend that answers `/api/peers` with
/// `answer`: its result, what it printed, and what the backend saw.
async fn run(
    args: &[&str],
    root: Option<&str>,
    cfg: &CanopyConfig,
    answer: Result<Value, AskError>,
) -> (Result<(), String>, String, Vec<(String, String, String)>) {
    let asked = Asked::default();
    let backend = Fake(
        |t: &crate::ask::Target, method: &str, path: &str, _: Option<&Value>| {
            asked
                .lock()
                .unwrap()
                .push((t.urls.join(","), method.to_string(), path.to_string()));
            answer.clone()
        },
    );
    let mut o = Out::default();
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let r = peers_cmd(
        args,
        root.map(String::from),
        cfg,
        &caller(),
        &backend,
        &mut o,
    )
    .await;
    let seen = asked.lock().unwrap().clone();
    (r, o.text, seen)
}

#[tokio::test]
async fn status_reads_the_config_and_asks_no_backend_even_with_sync_off() {
    let (r, text, asked) = run(&["status"], None, &config("off"), Ok(json!({}))).await;
    assert_eq!(r, Ok(()));
    assert_eq!(
        text,
        "self: mac  sync: off\n  mini  git  mini:/tmp/nowhere  (a/*)\n  nas  mirror  nas:/share\n"
    );
    assert!(asked.is_empty());
}

#[tokio::test]
async fn off_or_unset_up_refuses_before_asking_anything() {
    let (r, _, asked) = run(&["sync"], None, &config("off"), Ok(json!({}))).await;
    assert_eq!(r, Err("canopy: peer sync is off".into()));
    assert!(asked.is_empty());
    let bare = canopy_core::store::normalize(json!({ "peerSync": "on", "self": "mac" }));
    let (r, _, _) = run(&["status"], None, &bare, Ok(json!({}))).await;
    assert_eq!(r, Err(SET_UP.into()));
}

#[tokio::test]
async fn with_no_root_the_backend_says_which_folder_it_scans() {
    let ws = tempfile_dir();
    let answer = json!({ "self": "mac", "root": ws.path, "peers": [], "seen": [], "sync": "dry" });
    let (r, text, asked) = run(&["init"], None, &config("dry"), Ok(answer)).await;
    assert_eq!(r, Ok(()));
    assert_eq!(text, "would set peer remotes in 0 repos\n");
    assert_eq!(
        asked,
        vec![(
            "http://backend.test".into(),
            "GET".into(),
            "/api/peers".into()
        )]
    );
}

#[tokio::test]
async fn a_backend_flag_is_the_one_asked_and_its_refusal_is_the_reason() {
    let refused = Err(AskError::Refused {
        message: "nope".into(),
        status: 500,
    });
    let (r, _, asked) = run(
        &["sync", "--backend", "http://other.test/"],
        None,
        &config("on"),
        refused,
    )
    .await;
    assert_eq!(
        r,
        Err("canopy: no --root, and http://other.test could not say which folder it scans (nope); pass --root <the folder canopy ui scans>".into())
    );
    assert_eq!(asked[0].0, "http://other.test");
    let down = Err(AskError::Unreachable(
        "ECONNREFUSED: Unable to connect. Is the computer able to access the url?".into(),
    ));
    let (r, _, _) = run(&["seed", "x"], None, &config("on"), down).await;
    assert!(r.unwrap_err().contains("(ECONNREFUSED: Unable to connect."));
    let other = Ok(json!({ "self": "mini", "root": "/x" }));
    let (r, _, _) = run(&["track"], None, &config("on"), other).await;
    assert!(r.unwrap_err().contains("is mini, not this machine (mac)"));
}

#[tokio::test]
async fn a_root_flag_asks_nothing_and_a_root_that_is_not_there_is_refused() {
    let (r, _, asked) = run(
        &["init"],
        Some("/nonexistent/canopy-peers-root"),
        &config("on"),
        Ok(json!({})),
    )
    .await;
    assert_eq!(
        r,
        Err("canopy: /nonexistent/canopy-peers-root is not a folder on this machine".into())
    );
    assert!(asked.is_empty());
    let ws = tempfile_dir();
    for (args, want) in [
        (
            vec!["take", "x"],
            "usage: canopy peers take <id> <peer> [branch]",
        ),
        (
            vec!["track", "x", "mini"],
            "usage: canopy peers track <id> <peer> <branch>",
        ),
        (vec!["seed"], "usage: canopy peers seed <id>"),
        (
            vec!["what"],
            "unknown peers command: what\n\nusage: canopy peers status|sync [id]|init|take|track|seed|gate",
        ),
    ] {
        let (r, _, _) = run(&args, Some(&ws.path), &config("on"), Ok(json!({}))).await;
        assert_eq!(r, Err(want.into()), "{args:?}");
    }
    let (r, _, _) = run(&[], Some(&ws.path), &config("on"), Ok(json!({}))).await;
    assert_eq!(
        r,
        Err(format!("unknown peers command: undefined\n\n{USAGE}"))
    );
}

/// A scratch folder of this test's own, removed when it goes.
struct Scratch {
    path: String,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn tempfile_dir() -> Scratch {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let path = std::env::temp_dir().join(format!(
        "canopy-peers-cli-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&path).unwrap();
    Scratch {
        path: std::fs::canonicalize(&path)
            .unwrap()
            .to_string_lossy()
            .into_owned(),
    }
}
