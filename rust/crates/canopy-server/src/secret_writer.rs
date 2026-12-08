//! Relay writer actions over the Unix socket. Only the caller's HTTP reply carries a session.
use crate::{
    app::AppState,
    secret_reads::{info_data, reader_elsewhere, reply, token_from},
};
use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::Response,
    routing::post,
};
use canopy_core::{
    secretsclient::{SECRETS_AWAY, ask_secrets},
    secretwire::{parse_act, parse_proposals},
    sinks::mcp_ignore_refusal,
};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::sync::{Mutex, broadcast};

pub(crate) struct Relay {
    socket: PathBuf,
    origin: String,
    backend: String,
    /// the home whose dotclaude an mcp-allow checks; this process's HOME when unset
    home: Option<String>,
    last: Mutex<String>,
}

fn origin() -> String {
    std::env::var("CANOPY_SECRETS_ORIGIN").unwrap_or_else(|_| "https://canopy.beric.ca".into())
}

impl Relay {
    pub fn from_env(backend: &str) -> Option<Self> {
        let socket = std::env::var("CANOPY_SECRETS_SOCKET")
            .ok()
            .filter(|s| !s.is_empty())?;
        Some(Self::new(socket.into(), origin(), backend, None))
    }

    pub(crate) fn new(
        socket: PathBuf,
        origin: String,
        backend: &str,
        home: Option<String>,
    ) -> Self {
        Self {
            socket,
            origin,
            backend: backend.into(),
            home,
            last: Mutex::new(String::new()),
        }
    }

    pub(super) async fn info(&self, headers: &HeaderMap) -> Response {
        crate::secret_reads::info(&self.socket, headers, &self.backend, &self.origin).await
    }

    pub(crate) async fn info_value(&self) -> Value {
        info_data(&self.socket, None, &self.backend, &self.origin).await
    }

    pub(super) async fn audit(&self) -> Response {
        crate::secret_reads::audit(&self.socket).await
    }

    async fn announce(&self, events: &broadcast::Sender<String>) {
        let mut last = self.last.lock().await;
        let info = info_data(&self.socket, None, &self.backend, &self.origin).await;
        let text = canopy_core::jsjson::stringify_compact(&info);
        if *last != text {
            *last = text;
            let _ = events.send(canopy_core::jsjson::stringify_compact(
                &json!({"type":"secrets","info":info}),
            ));
        }
    }

    async fn ask(&self, request: Value) -> Value {
        ask_secrets(&self.socket, &request, Duration::from_secs(15)).await
    }

    async fn handle(
        &self,
        path: &str,
        headers: &HeaderMap,
        body: &Value,
        events: &broadcast::Sender<String>,
    ) -> Response {
        if path == "/api/secrets/proposals" {
            let items = match parse_proposals(&body["items"]) {
                Ok(items) => items,
                Err(e) => return error(StatusCode::BAD_REQUEST, &e),
            };
            let r = self.ask(json!({"t":"propose","items":items})).await;
            self.announce(events).await;
            return writer_reply(&r);
        }
        if headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) != Some(&self.origin)
            || headers
                .get("sec-fetch-site")
                .is_some_and(|v| v != "same-origin")
        {
            return error(
                StatusCode::FORBIDDEN,
                &format!("gated actions answer only {}/?view=secrets", self.origin),
            );
        }
        let token = token_from(headers);
        match path {
            "/api/secrets/gate/begin" | "/api/secrets/gate/finish" => {
                let Some(kind @ ("login" | "register")) = body["kind"].as_str() else {
                    return error(StatusCode::BAD_REQUEST, "kind is login or register");
                };
                let code = body["code"].as_str();
                if path.ends_with("/begin") {
                    return writer_reply(
                        &self
                            .ask(json!({"t":"begin","kind":kind,"token":token,"code":code}))
                            .await,
                    );
                }
                let mut req = json!({"t":"finish","kind":kind,"token":token,"code":code});
                if let Some(response) = body.get("response") {
                    req["response"] = response.clone();
                }
                req["label"] = json!(body["label"].as_str().unwrap_or_default());
                let r = self.ask(req).await;
                self.announce(events).await;
                if r["ok"] != true {
                    return writer_reply(&r);
                }
                let mut resp = reply(StatusCode::OK, json!({"ok":true}));
                if let (Some(token), Some(age)) =
                    (r["data"]["token"].as_str(), r["data"]["maxAgeS"].as_f64())
                {
                    resp = cookie(resp, token, age.floor());
                }
                resp
            }
            "/api/secrets/logout" => {
                if let Some(token) = token {
                    self.ask(json!({"t":"logout","token":token})).await;
                }
                cookie(reply(StatusCode::OK, json!({"ok":true})), "", 0.)
            }
            "/api/secrets/act" => {
                let act = match parse_act(&body["act"]) {
                    Ok(act) => act,
                    Err(e) => return error(StatusCode::BAD_REQUEST, &e),
                };
                if act["a"] == "mcp-allow" {
                    let home = self
                        .home
                        .clone()
                        .unwrap_or_else(|| std::env::var("HOME").unwrap_or_default());
                    if let Some(why) =
                        mcp_ignore_refusal(&home, act["server"].as_str().unwrap_or_default()).await
                    {
                        return error(
                            StatusCode::CONFLICT,
                            &format!("{why}; pull dotclaude on this machine first"),
                        );
                    }
                }
                let r = self.ask(json!({"t":"act","token":token,"act":act})).await;
                if r["ok"] == true && act["a"] != "reveal" {
                    self.announce(events).await;
                }
                writer_reply(&r)
            }
            _ => error(StatusCode::NOT_FOUND, "not found"),
        }
    }
}

fn cookie(mut resp: Response, token: &str, age: f64) -> Response {
    let age = canopy_core::js::number_string(age);
    let value = format!(
        "canopy_secrets={token}; Path=/api/secrets; HttpOnly; Secure; SameSite=Strict; Max-Age={age}"
    );
    match value.parse() {
        Ok(v) => {
            resp.headers_mut().insert(header::SET_COOKIE, v);
            resp
        }
        Err(_) => error(
            StatusCode::BAD_GATEWAY,
            "invalid session cookie from the secrets service",
        ),
    }
}

fn error(status: StatusCode, reason: &str) -> Response {
    reply(status, json!({"error":reason}))
}

fn writer_reply(r: &Value) -> Response {
    if r["ok"] == true {
        return reply(StatusCode::OK, r["data"].clone());
    }
    if r["gate"] == "passkey" {
        return cookie(
            reply(
                StatusCode::UNAUTHORIZED,
                json!({"error":r["error"],"gate":"passkey"}),
            ),
            "",
            0.,
        );
    }
    let status = if r["error"] == SECRETS_AWAY {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::BAD_REQUEST
    };
    reply(status, json!({"error":r["error"]}))
}

pub(crate) async fn poll(state: Weak<AppState>) {
    loop {
        {
            let Some(s) = state.upgrade() else { return };
            let Some(writer) = &s.secret_writer else {
                return;
            };
            writer.announce(&s.events).await;
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
}

async fn route(
    State(s): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
    bytes: Bytes,
) -> Response {
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if let Some(writer) = &s.secret_writer {
        writer.handle(uri.path(), &headers, &body, &s.events).await
    } else {
        crate::secret_reader::routes::handle(&s, uri.path(), &headers, &body, &origin()).await
    }
}

async fn read_or_refuse(
    State(s): State<Arc<AppState>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if let Some(writer) = &s.secret_writer {
        return match (method, uri.path()) {
            (Method::GET, "/api/secrets") => writer.info(&headers).await,
            (Method::GET, "/api/secrets/audit") => writer.audit().await,
            _ => error(StatusCode::NOT_FOUND, "not found"),
        };
    }
    let origin = origin();
    if method == Method::GET && uri.path() == "/api/secrets" {
        s.secret_reader.start().await;
        return reply(
            StatusCode::OK,
            s.secret_reader.info(&s.backend_name, &origin),
        );
    }
    reader_elsewhere(&origin)
}

pub(crate) fn routes() -> Router<Arc<AppState>> {
    let methods = post(route).fallback(read_or_refuse);
    // The Bun listener accepts its largest file upload plus 1 MiB of overhead.
    Router::new()
        .route("/api/secrets", methods.clone())
        .route("/api/secrets/", methods.clone())
        .route("/api/secrets/{*rest}", methods)
        .layer(axum::extract::DefaultBodyLimit::max(
            crate::intake::BODY_MAX + 1024 * 1024,
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::UnixListener,
    };

    #[tokio::test]
    async fn announcements_use_no_session_and_only_send_changes() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let socket = dir.path().join("writer.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let writer = Relay::new(socket, "https://page.example.test".into(), "mini", None);
        let service = tokio::spawn(async move {
            for head in ["one", "one", "two"] {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut req = String::new();
                BufReader::new(&mut s).read_line(&mut req).await.unwrap();
                assert_eq!(req, "{\"t\":\"info\",\"token\":null}\n");
                let reply = json!({"ok":true,"data":{"head":head,"session":false}});
                s.write_all(canopy_core::secretwire::encode_line(&reply).as_bytes())
                    .await
                    .unwrap();
            }
        });
        let (events, mut rx) = broadcast::channel(8);
        for _ in 0..3 {
            writer.announce(&events).await;
        }
        service.await.unwrap();
        for head in ["one", "two"] {
            let event: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
            assert_eq!(
                event,
                json!({"type":"secrets","info":{"head":head,"session":false,"backend":"mini"}})
            );
        }
        assert!(matches!(
            rx.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
    }
}
