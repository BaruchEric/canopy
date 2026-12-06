//! Canopy's side of tailchan (`src/server/tailchan.ts`): `/api/tailchan*`
//! routes, one SSE stream as the UI's handle whose messages go out as `chan`
//! events, and notify-switch persistence.

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::any,
};
use canopy_core::{
    clips::{media_type, served_type as core_served_type},
    health::ProbeResult,
    pathx::js_trim,
    runtypes::{Run, RunStatus},
    store::with_config_at,
    tailchan::{
        ChanTarget, Notice, NoticeTo, as_chan_message, chan_target, fleet_notice, flow_notice,
        read_query, retro_notice, run_notice, sprout_notice,
    },
    types::now_ms,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::{
    app::AppState,
    broker::ChanError,
    registry::follow::RegistryFollow,
    routes::param,
};

pub const PUT_MAX: usize = 100 * 1024 * 1024;

pub(crate) fn served_type(t: &str) -> &str {
    core_served_type(t)
}

#[derive(Default)]
struct NoticeState {
    runs: HashMap<String, RunStatus>,
    flows: HashMap<String, String>,
    fleets: HashMap<String, String>,
    sprouts: HashMap<String, Value>,
}

#[derive(Default)]
pub(crate) struct ChanHub {
    notify: AtomicBool,
    follower: Mutex<Option<Arc<RegistryFollow>>>,
    notice_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    notices: Mutex<NoticeState>,
}

impl ChanHub {
    pub(crate) fn notify_on(&self) -> bool {
        self.notify.load(Ordering::Relaxed)
    }

    pub(crate) fn set_notify(&self, on: bool) {
        self.notify.store(on, Ordering::Relaxed);
    }

    pub(crate) fn stop(&self) {
        if let Some(f) = self
            .follower
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            f.stop();
        }
        if let Some(t) = self
            .notice_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            t.abort();
        }
    }

    fn post_notice(state: &Arc<AppState>, notice: Notice) {
        let Some(cfg) = state.broker.config().cloned() else {
            return;
        };
        let mut body = json!({
            "kind": "text",
            "body": notice.text,
        });
        match notice.to {
            NoticeTo::Human => {
                body["to"] = Value::String(cfg.identity.clone());
            }
            NoticeTo::Channel => {
                body["channel"] = Value::String(cfg.channel.clone());
                body["silent"] = Value::Bool(true);
            }
        }
        let s = Arc::clone(state);
        tokio::spawn(async move {
            if let Ok(v) = s
                .broker
                .request_json(&cfg.bot, "POST", "/v1/messages", Some(body.to_string()), None)
                .await
                && cfg.bot == cfg.identity
                && let Some(msg) = as_chan_message(&v)
            {
                let frame = json!({ "type": "chan", "message": msg });
                let _ = s
                    .events
                    .send(canopy_core::jsjson::stringify_compact(&frame));
            }
        });
    }
}

pub(crate) fn start(state: &Arc<AppState>) {
    let Some(cfg) = state.broker.config().cloned() else {
        return;
    };
    let notify = (state.config)()
        .ok()
        .and_then(|c| c.raw.get("tailchanNotify").and_then(Value::as_bool))
        .unwrap_or(false);
    state.tailchan.set_notify(notify);
    if notify {
        let broker = state.broker.clone();
        let identity = cfg.identity.clone();
        let channel = cfg.channel.clone();
        tokio::spawn(async move {
            let body = json!({ "channel": channel }).to_string();
            let _ = broker
                .request_json(&identity, "POST", "/v1/subs", Some(body), None)
                .await;
        });
    }
    let mut slot = state
        .tailchan
        .follower
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if slot.is_some() {
        return;
    }
    let weak = Arc::downgrade(state);
    let on_stream_weak = weak.clone();
    let identity = cfg.identity.clone();
    let follower = RegistryFollow::new_as(
        cfg,
        identity,
        Vec::<String>::new(),
        move |message| {
            if let Some(s) = weak.upgrade() {
                let frame = json!({ "type": "chan", "message": message });
                let _ = s
                    .events
                    .send(canopy_core::jsjson::stringify_compact(&frame));
            }
        },
        move |up| {
            if let Some(s) = on_stream_weak.upgrade()
                && let Some(health) = s.health.get()
            {
                health.hub.report(
                    "canopy:tailchan",
                    if up {
                        ProbeResult::Ok { detail: None }
                    } else {
                        ProbeResult::Down {
                            why: "tailchan stream disconnected".into(),
                            detail: None,
                        }
                    },
                );
            }
        },
    );
    follower.start();
    *slot = Some(follower);
    drop(slot);

    let mut nt = state
        .tailchan
        .notice_task
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if nt.is_none() {
        let weak_ev = Arc::downgrade(state);
        let mut rx = state.events.subscribe();
        *nt = Some(tokio::spawn(async move {
            loop {
                let raw = match rx.recv().await {
                    Ok(r) => r,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                let Some(s) = weak_ev.upgrade() else {
                    break;
                };
                if !s.tailchan.notify_on() {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(&raw) else {
                    continue;
                };
                let ev_type = v.get("type").and_then(Value::as_str).unwrap_or("");
                match ev_type {
                    "run" => {
                        if let Some(rv) = v.get("run")
                            && let Ok(run) = serde_json::from_value::<Run>(rv.clone())
                        {
                            let prev = {
                                let mut ns = s
                                    .tailchan
                                    .notices
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                ns.runs.insert(run.id.clone(), run.status)
                            };
                            let repo_name = s
                                .result
                                .read()
                                .await
                                .repos
                                .iter()
                                .find(|r| r.id == run.repo_id)
                                .map(|r| r.name.clone())
                                .unwrap_or_else(|| run.repo_id.clone());
                            if let Some(n) = run_notice(&run, prev, &repo_name) {
                                ChanHub::post_notice(&s, n);
                            }
                        }
                    }
                    "flow" => {
                        if let Some(fv) = v.get("flow").and_then(Value::as_object)
                            && let Some(id) = fv.get("id").and_then(Value::as_str)
                            && let Some(status) = fv.get("status").and_then(Value::as_str)
                        {
                            let prev = {
                                let mut ns = s
                                    .tailchan
                                    .notices
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                ns.flows.insert(id.to_string(), status.to_string())
                            };
                            let repo_id = fv.get("repoId").and_then(Value::as_str).unwrap_or("");
                            let repo_name = s
                                .result
                                .read()
                                .await
                                .repos
                                .iter()
                                .find(|r| r.id == repo_id)
                                .map(|r| r.name.clone())
                                .unwrap_or_else(|| repo_id.to_string());
                            if let Some(n) = flow_notice(fv, prev.as_deref(), &repo_name) {
                                ChanHub::post_notice(&s, n);
                            }
                        }
                    }
                    "fleet" => {
                        if let Some(fv) = v.get("fleet").and_then(Value::as_object)
                            && let Some(id) = fv.get("id").and_then(Value::as_str)
                            && let Some(status) = fv.get("status").and_then(Value::as_str)
                        {
                            let prev = {
                                let mut ns = s
                                    .tailchan
                                    .notices
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                ns.fleets.insert(id.to_string(), status.to_string())
                            };
                            if let Some(n) = fleet_notice(fv, prev.as_deref()) {
                                ChanHub::post_notice(&s, n);
                            }
                        }
                    }
                    "sprout" => {
                        if let Some(sv) = v.get("sprout")
                            && let Some(id) = sv.get("id").and_then(Value::as_str)
                        {
                            let prev = {
                                let mut ns = s
                                    .tailchan
                                    .notices
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                ns.sprouts.insert(id.to_string(), sv.clone())
                            };
                            if let Some(n) = sprout_notice(sv, prev.as_ref()) {
                                ChanHub::post_notice(&s, n);
                            }
                            if let Some(n) = retro_notice(sv, prev.as_ref(), now_ms() as f64) {
                                ChanHub::post_notice(&s, n);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }));
    }
}

fn chan_json(status: StatusCode, body: Value) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        canopy_core::jsjson::stringify_compact(&body),
    )
        .into_response()
}

fn chan_err(err: ChanError) -> Response {
    let status = if err.status >= 500 {
        StatusCode::BAD_GATEWAY
    } else {
        StatusCode::from_u16(err.status).unwrap_or(StatusCode::BAD_GATEWAY)
    };
    chan_json(status, json!({ "error": err.message }))
}

fn target_body(target: &ChanTarget) -> (&'static str, &str) {
    match target {
        ChanTarget::Channel(c) => ("channel", c.as_str()),
        ChanTarget::To(u) => ("to", u.as_str()),
    }
}

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/tailchan", any(handle))
        .route("/api/tailchan/{*rest}", any(handle))
}

async fn handle(
    State(s): State<Arc<AppState>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path();
    let Some(cfg) = s.broker.config().cloned() else {
        if path == "/api/tailchan" && method == Method::GET {
            return chan_json(
                StatusCode::OK,
                json!({
                    "ready": false,
                    "reason": "no tailchan address: set CANOPY_TAILCHAN_URL or TAILCHAN_URL",
                }),
            );
        }
        return chan_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": "tailchan is not set up on this backend" }),
        );
    };

    if path == "/api/tailchan" && method == Method::GET {
        let (who, channels) = tokio::join!(
            s.broker
                .request_json(&cfg.identity, "GET", "/v1/who", None, None),
            s.broker
                .request_json(&cfg.identity, "GET", "/v1/channels", None, None),
        );
        let who = match who {
            Ok(v) => v,
            Err(e) => return chan_err(e),
        };
        let channels = match channels {
            Ok(v) => v,
            Err(e) => return chan_err(e),
        };
        return chan_json(
            StatusCode::OK,
            json!({
                "ready": true,
                "as": cfg.identity,
                "bot": cfg.bot,
                "channel": cfg.channel,
                "notify": s.tailchan.notify_on(),
                "who": who,
                "channels": channels,
            }),
        );
    }

    if path == "/api/tailchan/read" && method == Method::GET {
        let target = param(&uri, "target").unwrap_or_default();
        let Some(q) = read_query(&target) else {
            return chan_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": format!("not a channel or a handle: {target}") }),
            );
        };
        let n = param(&uri, "n")
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|n| n.is_finite())
            .map(|n| n.clamp(1.0, 500.0) as i64)
            .unwrap_or(50);
        let req_path = format!("/v1/messages?{q}&limit={n}");
        return match s
            .broker
            .request_json(&cfg.identity, "GET", &req_path, None, None)
            .await
        {
            Ok(v) => {
                let rows: Vec<Value> = v
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(as_chan_message)
                    .filter_map(|m| serde_json::to_value(m).ok())
                    .collect();
                chan_json(StatusCode::OK, Value::Array(rows))
            }
            Err(e) => chan_err(e),
        };
    }

    if path == "/api/tailchan/send" && method == Method::POST {
        let b: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let target = b.get("target").and_then(Value::as_str).and_then(chan_target);
        let Some(target) = target else {
            return chan_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": "target must be #channel or @handle" }),
            );
        };
        let Some(text) = b
            .get("body")
            .and_then(Value::as_str)
            .filter(|t| !js_trim(t).is_empty())
        else {
            return chan_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": "nothing to send" }),
            );
        };
        let kind = if b.get("kind").and_then(Value::as_str) == Some("clip") {
            "clip"
        } else {
            "text"
        };
        let (tk, tv) = target_body(&target);
        let mut payload = serde_json::Map::new();
        payload.insert(tk.into(), Value::String(tv.into()));
        payload.insert("kind".into(), Value::String(kind.into()));
        payload.insert("body".into(), Value::String(text.into()));
        payload.insert("meta".into(), json!({}));
        return match s
            .broker
            .request_json(
                &cfg.identity,
                "POST",
                "/v1/messages",
                Some(Value::Object(payload).to_string()),
                None,
            )
            .await
        {
            Ok(v) => match as_chan_message(&v) {
                Some(msg) => {
                    let frame = json!({ "type": "chan", "message": msg });
                    let _ = s
                        .events
                        .send(canopy_core::jsjson::stringify_compact(&frame));
                    chan_json(StatusCode::CREATED, json!(msg))
                }
                None => chan_json(
                    StatusCode::BAD_GATEWAY,
                    json!({ "error": "tailchan answered a post with something that is not a message" }),
                ),
            },
            Err(e) => chan_err(e),
        };
    }

    if path == "/api/tailchan/put" && method == Method::POST {
        let target_raw = param(&uri, "target").unwrap_or_default();
        let Some(target) = chan_target(&target_raw) else {
            return chan_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": "target must be #channel or @handle" }),
            );
        };
        let raw_name = param(&uri, "name").unwrap_or_else(|| "file".into());
        let sanitized: String = raw_name
            .replace(['/', '\\'], "_")
            .chars()
            .take(200)
            .collect();
        let name = if sanitized.is_empty() {
            "file".into()
        } else {
            sanitized
        };
        if body.is_empty() {
            return chan_json(StatusCode::BAD_REQUEST, json!({ "error": "empty file" }));
        }
        if body.len() > PUT_MAX {
            return chan_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({ "error": "over 100 MB" }),
            );
        }
        let content_type = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .filter(|s| !s.is_empty())
            .unwrap_or("application/octet-stream");
        let blob = match s
            .broker
            .put_blob(&cfg.identity, body.to_vec(), content_type, &name)
            .await
        {
            Ok(v) => v,
            Err(e) => return chan_err(e),
        };
        let note = param(&uri, "note").unwrap_or_default();
        let (tk, tv) = target_body(&target);
        let mut payload = serde_json::Map::new();
        payload.insert(tk.into(), Value::String(tv.into()));
        payload.insert("kind".into(), Value::String("object".into()));
        payload.insert("body".into(), Value::String(note));
        payload.insert(
            "meta".into(),
            json!({
                "blob": blob.get("id"),
                "name": blob.get("name"),
                "mime": blob.get("mime"),
                "size": blob.get("size"),
            }),
        );
        return match s
            .broker
            .request_json(
                &cfg.identity,
                "POST",
                "/v1/messages",
                Some(Value::Object(payload).to_string()),
                None,
            )
            .await
        {
            Ok(v) => match as_chan_message(&v) {
                Some(msg) => {
                    let frame = json!({ "type": "chan", "message": msg });
                    let _ = s
                        .events
                        .send(canopy_core::jsjson::stringify_compact(&frame));
                    chan_json(StatusCode::CREATED, json!(msg))
                }
                None => chan_json(
                    StatusCode::BAD_GATEWAY,
                    json!({ "error": "tailchan answered a post with something that is not a message" }),
                ),
            },
            Err(e) => chan_err(e),
        };
    }

    if path == "/api/tailchan/blob" && method == Method::GET {
        let id = param(&uri, "id").unwrap_or_default();
        if id.len() != 32
            || !id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return chan_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": "id must be a blob id" }),
            );
        }
        let (upstream_headers, bytes) = match s.broker.get_blob(&cfg.identity, &id).await {
            Ok(v) => v,
            Err(e) => return chan_err(e),
        };
        let raw_ct = upstream_headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|s| Value::String(s.into()))
            .unwrap_or(Value::Null);
        let normalized_ct = media_type(&raw_ct);
        let safe_ct = served_type(&normalized_ct);
        let mut resp_headers = HeaderMap::new();
        if let Ok(v) = HeaderValue::from_str(safe_ct) {
            resp_headers.insert(header::CONTENT_TYPE, v);
        }
        let disp = upstream_headers
            .get(header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok())
            .filter(|v| {
                let lower = v.trim_start().to_ascii_lowercase();
                lower == "attachment"
                    || lower.starts_with("attachment;")
                    || lower.starts_with("attachment ")
            })
            .unwrap_or("attachment");
        if let Ok(v) = HeaderValue::from_str(disp) {
            resp_headers.insert(header::CONTENT_DISPOSITION, v);
        }
        resp_headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        resp_headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("sandbox; default-src 'none'"),
        );
        if let Some(len) = upstream_headers.get(header::CONTENT_LENGTH) {
            resp_headers.insert(header::CONTENT_LENGTH, len.clone());
        }
        return (StatusCode::OK, resp_headers, bytes).into_response();
    }

    if path == "/api/tailchan/notify" && method == Method::POST {
        let b: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let Some(on) = b.get("on").and_then(Value::as_bool) else {
            return chan_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": "on must be true or false" }),
            );
        };
        let dir = s.config_dir.clone();
        let saved = tokio::task::spawn_blocking(move || {
            with_config_at(&dir, |raw| {
                raw["tailchanNotify"] = Value::Bool(on);
                Ok(())
            })
        })
        .await;
        match saved {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                return chan_json(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": e }));
            }
            Err(e) => {
                return chan_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": e.to_string() }),
                );
            }
        }
        s.tailchan.set_notify(on);
        if on {
            let broker = s.broker.clone();
            let identity = cfg.identity.clone();
            let channel = cfg.channel.clone();
            tokio::spawn(async move {
                let body = json!({ "channel": channel }).to_string();
                let _ = broker
                    .request_json(&identity, "POST", "/v1/subs", Some(body), None)
                    .await;
            });
        }
        return chan_json(StatusCode::OK, json!({ "notify": on }));
    }

    chan_json(
        StatusCode::NOT_FOUND,
        json!({ "error": format!("no route: {method} {path}") }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn served_type_restricts_executable_types() {
        assert_eq!(served_type("image/png"), "image/png");
        assert_eq!(served_type("text/plain"), "text/plain");
        assert_eq!(served_type("text/html"), "application/octet-stream");
        assert_eq!(served_type("application/javascript"), "application/octet-stream");
    }
}
