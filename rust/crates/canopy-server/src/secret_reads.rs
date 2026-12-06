//! HTTP replies from the secrets writer's Unix socket (server/secrets.ts).

use axum::Json;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use canopy_core::secretsclient::ask_secrets;
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

pub(super) fn token_from(headers: &HeaderMap) -> Option<&str> {
    let cookie = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in cookie.split(';') {
        let Some((name, value)) = part.split_once('=') else {
            continue;
        };
        if canopy_core::pathx::js_trim(name) == "canopy_secrets" {
            let token = canopy_core::pathx::js_trim(value);
            return (token.len() == 43
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
            .then_some(token);
        }
    }
    None
}

pub(super) fn reply(status: StatusCode, value: Value) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Json(value)).into_response()
}

pub(crate) async fn info(
    socket: &Path,
    headers: &HeaderMap,
    backend: &str,
    origin: &str,
) -> Response {
    reply(
        StatusCode::OK,
        info_data(socket, token_from(headers), backend, origin).await,
    )
}

pub(super) async fn info_data(
    socket: &Path,
    token: Option<&str>,
    backend: &str,
    origin: &str,
) -> Value {
    let r = ask_secrets(
        socket,
        &json!({"t":"info", "token":token}),
        Duration::from_secs(15),
    )
    .await;
    if r["ok"] == true {
        let mut body: serde_json::Map<String, Value> =
            canopy_core::js::spread(&r["data"]).into_iter().collect();
        body.insert("backend".into(), json!(backend));
        Value::Object(body)
    } else {
        json!({
            "ok":false, "error":r["error"], "backend":backend, "role":"writer",
            "head":null, "refused":null, "lock":"none", "recipient":null,
            "secrets":[], "sinks":[], "proposals":[], "passkeys":[], "session":false,
            "firstPasskey":false, "gate":format!("{origin}/?view=secrets"), "unpushed":0,
        })
    }
}

pub(super) fn reader_elsewhere(origin: &str) -> Response {
    reply(
        StatusCode::NOT_FOUND,
        json!({"error":format!("gated actions live on {origin}/?view=secrets")}),
    )
}

pub(super) async fn audit(socket: &Path) -> Response {
    let r = ask_secrets(
        socket,
        &json!({"t":"audit","limit":200}),
        Duration::from_secs(15),
    )
    .await;
    if r["ok"] == true {
        if let Some(data) = r.get("data") {
            reply(StatusCode::OK, data.clone())
        } else {
            (
                [
                    (header::CACHE_CONTROL, "no-store"),
                    (header::CONTENT_TYPE, "application/json"),
                ],
                "",
            )
                .into_response()
        }
    } else {
        reply(StatusCode::SERVICE_UNAVAILABLE, json!({"error":r["error"]}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;

    async fn body(response: Response, status: StatusCode) -> Value {
        assert_eq!(response.status(), status);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let data = to_bytes(response.into_body(), 65536).await.unwrap();
        serde_json::from_slice(&data).unwrap()
    }

    #[tokio::test]
    async fn writer_metadata_and_audit_use_the_services_socket() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let path = dir.path().join("service.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let token = "X".repeat(43);
        let req = json!({"t":"info", "token":token});
        let service = tokio::spawn(async move {
            for (expect, data) in [
                (req, json!({"session":true,"backend":"other"})),
                (
                    json!({"t":"audit","limit":200}),
                    json!([{"action":"login","ok":true}]),
                ),
            ] {
                let (mut conn, _) = listener.accept().await.unwrap();
                let mut line = String::new();
                BufReader::new(&mut conn)
                    .read_line(&mut line)
                    .await
                    .unwrap();
                assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), expect);
                conn.write_all(format!("{}\n", json!({"ok":true,"data":data})).as_bytes())
                    .await
                    .unwrap();
            }
        });
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            format!("other=x; canopy_secrets={token}").parse().unwrap(),
        );
        assert_eq!(
            body(
                info(&path, &headers, "mini", "https://example.test").await,
                StatusCode::OK
            )
            .await,
            json!({"session":true,"backend":"mini"})
        );
        assert_eq!(
            body(audit(&path).await, StatusCode::OK).await,
            json!([{"action":"login","ok":true}])
        );
        service.await.unwrap();
    }

    #[tokio::test]
    async fn writer_away_and_reader_audit_keep_their_own_status() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let socket = dir.path().join("absent");
        let origin = "https://example.test";
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            format!("canopy_secrets=bad; canopy_secrets={}", "X".repeat(43))
                .parse()
                .unwrap(),
        );
        assert_eq!(token_from(&headers), None);
        let writer = body(
            info(&socket, &headers, "mini", origin).await,
            StatusCode::OK,
        )
        .await;
        assert_eq!(writer["error"], canopy_core::secretsclient::SECRETS_AWAY);
        assert_eq!(writer["role"], "writer");
        assert_eq!(writer["gate"], "https://example.test/?view=secrets");
        assert_eq!(
            body(audit(&socket).await, StatusCode::SERVICE_UNAVAILABLE).await["error"],
            canopy_core::secretsclient::SECRETS_AWAY
        );
        assert_eq!(
            body(reader_elsewhere(origin), StatusCode::NOT_FOUND).await["error"],
            "gated actions live on https://example.test/?view=secrets"
        );
    }
}
