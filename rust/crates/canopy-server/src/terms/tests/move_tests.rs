//! The move routes' validation and refusal half, corresponding to the
//! non-tmux cases in `src/server/move.test.ts`.  The long stop/snapshot/load
//! cases use a real tmux and are kept behind the same `Tmux::new` gate as the
//! terminal tests; these checks keep the wire contracts covered everywhere.

use super::*;
use crate::terms::move_routes::{MoveCheck, MoveOut, parse_move_meta};
use canopy_core::session_move::MOVE_MAX;

const SESSION: &str = "0f5e2c1a-1111-4222-8333-444455556666";
const TERM: &str = "abcdef0123456789abcdef0123456789";

fn meta() -> Value {
    json!({
        "session": SESSION,
        "harness": "claude",
        "path": "/tmp/source/app",
        "branch": "main",
        "head": "0123456789012345678901234567890123456789",
        "name": format!("{SESSION}.jsonl"),
        "wip": null,
        "from": "mini",
        "term": TERM,
        "place": "panel",
        "cols": 80,
        "rows": 24,
    })
}

fn multipart(meta: &str, transcript: &[u8]) -> (String, Vec<u8>) {
    let boundary = "canopy-move-test";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!("--{boundary}\r\nContent-Disposition: form-data; name=\"meta\"\r\n\r\n{meta}\r\n")
            .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"transcript\"; filename=\"t.jsonl\"\r\nContent-Type: application/x-ndjson\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(transcript);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

async fn http_bytes(
    addr: &str,
    method: &str,
    path: &str,
    content_type: &str,
    body: &[u8],
) -> (u16, String) {
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    let mut socket = tokio::net::TcpStream::connect(addr).await.unwrap();
    socket.write_all(head.as_bytes()).await.unwrap();
    socket.write_all(body).await.unwrap();
    read_http(socket).await
}

#[test]
fn move_meta_requires_the_wire_identity_fields() {
    let mut value = meta();
    value.as_object_mut().unwrap().remove("term");
    assert_eq!(parse_move_meta(&value).unwrap_err(), "malformed meta");
}

#[test]
fn move_meta_requires_a_lowercase_commit_or_null_wip() {
    let mut value = meta();
    value["wip"] = json!("ABC");
    assert_eq!(
        parse_move_meta(&value).unwrap_err(),
        "wip must be a commit or null"
    );
    value["wip"] = json!("0".repeat(40));
    assert_eq!(parse_move_meta(&value).unwrap().wip, Some("0".repeat(40)));
}

#[test]
fn move_out_uses_the_move_wire_key() {
    let out = MoveOut {
        session: SESSION.into(),
        harness: "claude".into(),
        path: "/tmp/app".into(),
        branch: "main".into(),
        head: "0".repeat(40),
        name: format!("{SESSION}.jsonl"),
        wip: None,
        move_id: "a".repeat(32),
    };
    let value = serde_json::to_value(out).unwrap();
    assert_eq!(value["move"], "a".repeat(32));
    assert!(value.get("move_id").is_none());
}

#[test]
fn successful_move_check_omits_its_empty_reason() {
    let value = serde_json::to_value(MoveCheck {
        ok: true,
        reason: String::new(),
        path: "/tmp/app".into(),
        existing: false,
    })
    .unwrap();
    assert_eq!(
        value,
        json!({ "ok": true, "path": "/tmp/app", "existing": false })
    );
}

#[test]
fn session_from_file_takes_the_last_uuid_stem() {
    assert_eq!(
        super::super::move_routes::session_from_file(
            "/tmp/old-thing-0f5e2c1a-1111-4222-8333-444455556666.jsonl"
        ),
        Some(SESSION.into())
    );
}

#[test]
fn session_from_file_rejects_non_session_names() {
    assert_eq!(
        super::super::move_routes::session_from_file("/tmp/nope.jsonl"),
        None
    );
    assert_eq!(
        super::super::move_routes::session_from_file(
            "/tmp/0f5e2c1a-1111-4222-8333-44445555666Z.jsonl"
        ),
        None
    );
}

#[test]
fn fetch_refusal_distinguishes_missing_and_unreachable_peers() {
    use canopy_core::peersync::FetchOutcome;

    assert_eq!(
        super::super::move_routes::fetch_refusal(FetchOutcome::Missing, "mini", "app", "main")
            .unwrap(),
        "mini could not be reached for app, or its main is not where the move says (is the repo filed under the same folder on both machines?)"
    );
    assert_eq!(
        super::super::move_routes::fetch_refusal(
            FetchOutcome::Unreachable("offline".into()),
            "mini",
            "app",
            "main"
        )
        .unwrap(),
        "mini could not be reached for app (offline)"
    );
}

#[tokio::test]
async fn unknown_shell_is_a_404() {
    let root = Root::new();
    let s = serve(&root, None);
    let (status, body) = http(
        &s.addr,
        "GET",
        "/api/terms/move/plan?term=00000000000000000000000000000000",
        "",
    )
    .await;
    assert_eq!(
        (status, body.as_str()),
        (404, r#"{"error":"no such shell"}"#)
    );
}

#[tokio::test]
async fn undo_without_a_record_is_a_noop() {
    let root = Root::new();
    let s = serve(&root, None);
    let (status, body) = http(
        &s.addr,
        "POST",
        "/api/terms/move/undo?term=99999999999999999999999999999999&move=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "{}",
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({ "ok": true, "resumed": false })
    );
}

#[tokio::test]
async fn movecheck_rejects_missing_fields_before_peer_work() {
    let root = Root::new();
    let s = serve(&root, None);
    let (status, body) = http(&s.addr, "POST", "/api/repos/movecheck?id=app", "{}").await;
    assert_eq!(status, 400);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["error"],
        "from, branch, head, transcriptBytes, session and harness are required"
    );
}

#[tokio::test]
async fn movecheck_rejects_a_transcript_over_the_cap() {
    let root = Root::new();
    let s = serve(&root, None);
    let body = json!({
        "from": "mini",
        "branch": "main",
        "head": "0".repeat(40),
        "transcriptBytes": MOVE_MAX + 1,
        "session": SESSION,
        "harness": "claude"
    });
    assert_eq!(
        http(
            &s.addr,
            "POST",
            "/api/repos/movecheck?id=app",
            &body.to_string()
        )
        .await
        .0,
        413
    );
}

#[tokio::test]
async fn movecheck_names_an_unknown_git_peer() {
    let root = Root::new();
    std::fs::write(
        root.path("config/config.json"),
        json!({
            "self": "mac",
            "peerSync": "on",
            "peers": [{ "name": "mini", "root": root.path("peer"), "role": "git" }]
        })
        .to_string(),
    )
    .unwrap();
    let s = serve(&root, None);
    let body = json!({
        "from": "nobody",
        "branch": "main",
        "head": "0".repeat(40),
        "transcriptBytes": 10,
        "session": SESSION,
        "harness": "claude"
    });
    let (status, text) = http(
        &s.addr,
        "POST",
        "/api/repos/movecheck?id=app",
        &body.to_string(),
    )
    .await;
    assert_eq!(status, 404);
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap()["error"],
        "no git peer named nobody"
    );
}

#[tokio::test]
async fn movein_requires_both_multipart_parts() {
    let root = Root::new();
    let s = serve(&root, None);
    let (content_type, body) = multipart("{}", b"x");
    let (status, text) = http_bytes(
        &s.addr,
        "POST",
        "/api/repos/movein?id=app",
        &content_type,
        body.as_slice(),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap()["error"],
        "malformed meta"
    );
}

#[tokio::test]
async fn movein_rejects_malformed_meta_without_touching_the_repo() {
    let root = Root::new();
    let s = serve(&root, None);
    let (content_type, body) = multipart("{not json", b"x");
    let (status, text) = http_bytes(
        &s.addr,
        "POST",
        "/api/repos/movein?id=app",
        &content_type,
        body.as_slice(),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap()["error"],
        "malformed meta"
    );
    assert!(!std::path::Path::new(&root.path("root/app/moved.txt")).exists());
}
