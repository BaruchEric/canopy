use super::*;
use crate::people::{SCOPE_CLOSED, SCOPE_OUTSIDE};
use canopy_core::paste::PASTE_MAX;

/// One HTTP/1.1 request carrying arbitrary image bytes.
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
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(head.as_bytes()).await.unwrap();
    let _ = s.write_all(body).await;
    read_http(s).await
}

/// The image request with the caller token used by scope coverage.
async fn http_bytes_token(
    addr: &str,
    method: &str,
    path: &str,
    content_type: &str,
    body: &[u8],
    token: &str,
) -> (u16, String) {
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nX-Canopy-Token: {token}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(head.as_bytes()).await.unwrap();
    let _ = s.write_all(body).await;
    read_http(s).await
}

/// A declared body length with no body bytes sent, so the route's
/// preflight length check can answer before polling it.
async fn http_declared(
    addr: &str,
    method: &str,
    path: &str,
    content_type: &str,
    declared: usize,
) -> (u16, String) {
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: {content_type}\r\nContent-Length: {declared}\r\n\r\n"
    );
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(head.as_bytes()).await.unwrap();
    read_http(s).await
}

/// A chunked body with one chunk larger than the route's cap.
async fn http_chunked(
    addr: &str,
    method: &str,
    path: &str,
    content_type: &str,
    body: &[u8],
) -> (u16, String) {
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: {content_type}\r\nTransfer-Encoding: chunked\r\n\r\n"
    );
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(head.as_bytes()).await.unwrap();
    let chunk_head = format!("{:X}\r\n", body.len());
    let _ = s.write_all(chunk_head.as_bytes()).await;
    let _ = s.write_all(body).await;
    let _ = s.write_all(b"\r\n0\r\n\r\n").await;
    read_http(s).await
}

#[tokio::test]
async fn shell_and_design_pastes_save_images_and_keep_bun_errors() {
    let root = Root::new();
    let s = serve(&root, None);
    let id = "3333333333333333cccccccccccccccc";
    lock(&s.terms.live).insert(
        id.into(),
        Live::new(TermInfo {
            id: id.into(),
            repo_id: "app".into(),
            path: root.path("root/app"),
            place: "strip".into(),
            attached: false,
            viewers: vec![],
            started_at: 0,
            ranger: false,
            restored_at: None,
            handle: None,
            task: None,
            label: None,
            who: None,
        }),
    );
    let png = [0x89, 0x50, 0x4e, 0x47];
    let (status, body) = http_bytes(
        &s.addr,
        "POST",
        &format!("/api/terms/paste?term={id}"),
        "image/png",
        &png,
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let saved: Value = serde_json::from_str(&body).unwrap();
    let path = saved["path"].as_str().unwrap();
    assert!(path.starts_with(&root.path("config/pastes/33333333-")));
    assert!(path.ends_with(".png"));
    assert_eq!(saved["text"], path);
    assert_eq!(std::fs::read(path).unwrap(), png);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(root.path("config/pastes"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }

    assert_eq!(
        http_bytes(
            &s.addr,
            "POST",
            &format!("/api/terms/paste?term={id}"),
            "text/plain",
            &png,
        )
        .await
        .0,
        415
    );
    assert_eq!(
        http_bytes(
            &s.addr,
            "POST",
            &format!("/api/terms/paste?term={id}"),
            "image/png",
            &[],
        )
        .await
        .0,
        400
    );
    assert_eq!(
        http_bytes(
            &s.addr,
            "POST",
            "/api/terms/paste?term=ffffffffffffffffffffffffffffffff",
            "image/png",
            &png,
        )
        .await
        .0,
        404
    );

    let remote = "4444444444444444dddddddddddddddd";
    lock(&s.terms.live).insert(
        remote.into(),
        Live::new(TermInfo {
            id: remote.into(),
            repo_id: "remote".into(),
            path: "ssh://other/srv/app".into(),
            place: "strip".into(),
            attached: false,
            viewers: vec![],
            started_at: 0,
            ranger: false,
            restored_at: None,
            handle: None,
            task: None,
            label: None,
            who: None,
        }),
    );
    let (status, body) = http_bytes(
        &s.addr,
        "POST",
        &format!("/api/terms/paste?term={remote}"),
        "image/png",
        &png,
    )
    .await;
    assert_eq!(
        (status, body.as_str()),
        (
            400,
            "{\"error\":\"this shell runs on other, where a pasted image cannot be saved\"}"
        )
    );
    lock(&s.terms.live).remove(remote);

    let (status, body) =
        http_bytes(&s.addr, "POST", "/api/repos/clip?id=app", "image/png", &png).await;
    assert_eq!(status, 201, "{body}");
    let clip: Value = serde_json::from_str(&body).unwrap();
    let clip_path = clip["path"].as_str().unwrap();
    assert!(clip_path.starts_with(&root.path("config/pastes/design-")));
    assert_eq!(std::fs::read(clip_path).unwrap(), png);
    assert_eq!(clip["text"], clip_path);
    assert_eq!(
        http_bytes(
            &s.addr,
            "POST",
            "/api/repos/clip?id=nope",
            "image/png",
            &png
        )
        .await
        .0,
        404
    );
    assert_eq!(
        http_bytes(
            &s.addr,
            "POST",
            "/api/repos/clip?id=app",
            "text/plain",
            &png
        )
        .await
        .0,
        415
    );
    assert_eq!(
        http_bytes(&s.addr, "POST", "/api/repos/clip?id=app", "image/png", &[])
            .await
            .0,
        400
    );

    let (status, body) = http_declared(
        &s.addr,
        "POST",
        &format!("/api/terms/paste?term={id}"),
        "image/png",
        PASTE_MAX + 1,
    )
    .await;
    assert_eq!(status, 413, "{body}");
    let too_big = vec![0; PASTE_MAX + 1];
    assert_eq!(
        http_chunked(
            &s.addr,
            "POST",
            &format!("/api/terms/paste?term={id}"),
            "image/png",
            &too_big,
        )
        .await
        .0,
        413
    );
}

#[tokio::test]
async fn scoped_pastes_follow_the_scope_gate_and_clip_is_closed() {
    let root = Root::new();
    let people = json!({
        "teams": [{"id":"t-aaaaaaaa","name":"Shop","folders":[root.path("root")],"created":1}],
        "people": [{"id":"p-bbbbbbbb","name":"Ali","role":"member","teams":["t-aaaaaaaa"],"created":1}]
    });
    std::fs::write(root.path("config/people.json"), people.to_string()).unwrap();
    let s = serve(&root, None);
    let token = s
        .terms
        .book
        .mint(
            CallerKind::Page,
            MintOpts::label("scoped page").user("p-bbbbbbbb"),
        )
        .token;
    let id = "5555555555555555eeeeeeeeeeeeeeee";
    lock(&s.terms.live).insert(
        id.into(),
        Live::new(TermInfo {
            id: id.into(),
            repo_id: "app".into(),
            path: root.path("root/app"),
            place: "strip".into(),
            attached: false,
            viewers: vec![],
            started_at: 0,
            ranger: false,
            restored_at: None,
            handle: None,
            task: None,
            label: None,
            who: None,
        }),
    );
    let png = [0x89, 0x50, 0x4e, 0x47];
    let (status, body) = http_bytes_token(
        &s.addr,
        "POST",
        &format!("/api/terms/paste?term={id}"),
        "image/png",
        &png,
        &token,
    )
    .await;
    assert_eq!(status, 403);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({"error": SCOPE_OUTSIDE, "scoped": true})
    );
    let json_body = json!({"term": id}).to_string();
    let (status, body) = http_bytes_token(
        &s.addr,
        "POST",
        &format!("/api/terms/paste?term={id}"),
        "image/png",
        json_body.as_bytes(),
        &token,
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let (status, body) = http_bytes_token(
        &s.addr,
        "POST",
        "/api/repos/clip?id=app",
        "image/png",
        &png,
        &token,
    )
    .await;
    assert_eq!(status, 403);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({"error": SCOPE_CLOSED, "scoped": true})
    );
}
