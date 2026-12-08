//! Asks, presence and guards hub (`src/server/asks.ts`, agents spec phases 4–5).

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::any,
};
use canopy_core::{
    guards::normalize_guards,
    health::ProbeResult,
    js::encode_uri_component,
    pathx::{js_trim, locale_cmp},
    remember::{RememberExtra, RememberScope},
    sessionrules::{repo_holding, session_ask, session_remember},
    tailchan::{
        ASKS_CHANNEL, Ask, AskBehavior, AskKind, AskState, Presence, PresenceState, as_ask,
        as_presence, ask_of,
    },
    types::now_ms,
};
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{broadcast, watch},
    task::JoinHandle,
};

use crate::{
    app::AppState,
    broker::{Broker, ChanError},
    gated::NO_BROKER,
    registry::follow::RegistryFollow,
    routes::param,
    runs::device_name_of,
};

pub const CLOSED_KEEP_MS: f64 = 10.0 * 60_000.0;
const RELIST_EVERY: Duration = Duration::from_secs(5 * 60);
const SWEEP_EVERY: Duration = Duration::from_secs(30);
const LOOKUP_MAX: usize = 20;
pub const ANSWER_KEY_HEADER: &str = "x-canopy-answer-key";

fn is_valid_key(s: &str) -> bool {
    let n = s.chars().count();
    (1..=512).contains(&n) && !s.chars().any(char::is_whitespace)
}

fn is_valid_ask_id(s: &str) -> bool {
    let n = s.len();
    (1..=64).contains(&n) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

pub fn answer_key_of(headers: &HeaderMap) -> Result<String, String> {
    if let Some(site) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok())
        && site != "same-origin"
    {
        return Err("answers, presence and guards are written from canopy's own page only".into());
    }
    let raw = headers
        .get(ANSWER_KEY_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let key = js_trim(raw);
    if key.is_empty() {
        return Err(
            "no answer key: add this device's in canopy's Settings (a name:secret pair in the broker's ANSWER_TOKENS)"
                .into(),
        );
    }
    if !is_valid_key(key) {
        return Err("an answer key is one word, as the broker's ANSWER_TOKENS has it".into());
    }
    Ok(key.to_string())
}

pub fn answerer(name: Option<&str>) -> String {
    let trimmed = js_trim(name.unwrap_or(""));
    let mut dashed = String::new();
    let mut in_ws = false;
    for ch in trimmed.chars() {
        if ch.is_whitespace() {
            if !in_ws {
                dashed.push('-');
                in_ws = true;
            }
        } else {
            in_ws = false;
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                dashed.push(ch);
            }
        }
    }
    let slug: String = dashed.chars().take(40).collect();
    if slug.is_empty() {
        "canopy".into()
    } else {
        slug
    }
}

#[derive(Debug, Clone)]
pub struct ParsedAskAnswer {
    pub id: String,
    pub behavior: &'static str,
    pub message: Option<String>,
    pub answers: Option<Map<String, Value>>,
    pub always: bool,
    pub client: Option<String>,
    pub remember: Option<String>,
}

pub fn parse_ask_answer(b: &Value) -> Option<ParsedAskAnswer> {
    let o = b.as_object()?;
    let id = o.get("id")?.as_str()?;
    if !is_valid_ask_id(id) {
        return None;
    }
    let behavior = match o.get("behavior")?.as_str()? {
        "allow" => "allow",
        "deny" => "deny",
        _ => return None,
    };
    let message = o
        .get("message")
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|s| !s.is_empty())
        .map(|s| canopy_core::js::slice_units(s, 0, Some(2000)));
    let answers = match o.get("answers") {
        None => None,
        Some(Value::Object(map)) => {
            let filtered: Map<String, Value> = map
                .iter()
                .filter(|(_, v)| v.is_string())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            (!filtered.is_empty()).then_some(filtered)
        }
        Some(_) => return None,
    };
    let always = o.get("always").and_then(Value::as_bool) == Some(true);
    let client = o.get("client").and_then(Value::as_str).map(str::to_string);
    let remember = if behavior == "allow" {
        o.get("remember")
            .and_then(Value::as_str)
            .filter(|s| canopy_core::pathx::js_len(s) <= 500)
            .map(str::to_string)
    } else {
        None
    };
    Some(ParsedAskAnswer {
        id: id.to_string(),
        behavior,
        message,
        answers,
        always,
        client,
        remember,
    })
}

fn ask_sig(a: &Ask) -> String {
    serde_json::to_string(a).unwrap_or_default()
}

type ListReply = watch::Receiver<Option<Result<(), String>>>;

#[derive(Default)]
struct StateData {
    asks: HashMap<String, Ask>,
    closed_at: HashMap<String, f64>,
    presence: Option<Presence>,
    listed: bool,
    listing: Option<ListReply>,
    list_failing: bool,
}

impl StateData {
    fn list(&self) -> Vec<Ask> {
        let mut out: Vec<Ask> = self.asks.values().cloned().collect();
        out.sort_by(|a, b| {
            a.created_at
                .total_cmp(&b.created_at)
                .then_with(|| locale_cmp(&a.id, &b.id))
        });
        out
    }

    fn absorb(&mut self, a: Ask, now: f64) -> bool {
        if let Some(prev) = self.asks.get(&a.id) {
            if prev.state != AskState::Open && a.state == AskState::Open {
                return false;
            }
            if ask_sig(prev) == ask_sig(&a) {
                return false;
            }
        }
        if a.state != AskState::Open && !self.closed_at.contains_key(&a.id) {
            let at = a.answered_at.map(|t| t.min(now)).unwrap_or(now);
            self.closed_at.insert(a.id.clone(), at);
        }
        self.asks.insert(a.id.clone(), a);
        true
    }

    fn sweep(&mut self, now: f64, keep: f64) -> Vec<String> {
        let mut gone = Vec::new();
        let expired: Vec<String> = self
            .closed_at
            .iter()
            .filter(|(_, at)| now - **at >= keep)
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired {
            self.closed_at.remove(&id);
            if self.asks.remove(&id).is_some() {
                gone.push(id);
            }
        }
        gone
    }

    fn tell_presence(&mut self, p: Presence) -> (Presence, bool) {
        let moved = self
            .presence
            .as_ref()
            .is_none_or(|prev| prev.state != p.state || prev.pinned != p.pinned);
        self.presence = Some(p.clone());
        (p, moved)
    }
}

struct Runtime {
    follower: Arc<RegistryFollow>,
    tasks: Vec<JoinHandle<()>>,
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.follower.stop();
        for t in &self.tasks {
            t.abort();
        }
    }
}

#[derive(Default)]
pub(crate) struct AskHub {
    data: Arc<Mutex<StateData>>,
    runtime: Mutex<Option<Runtime>>,
}

impl AskHub {
    pub(crate) fn list(&self) -> Vec<Ask> {
        self.data.lock().unwrap_or_else(|e| e.into_inner()).list()
    }

    pub(crate) fn list_json(&self) -> Vec<Value> {
        self.list()
            .into_iter()
            .filter_map(|a| serde_json::to_value(a).ok())
            .collect()
    }

    pub(crate) fn stop(&self) {
        self.runtime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }

    fn broadcast_asks(events: &broadcast::Sender<String>, asks: Vec<Ask>, gone: Vec<String>) {
        if asks.is_empty() && gone.is_empty() {
            return;
        }
        let mut frame = json!({ "type": "asks", "asks": asks });
        if !gone.is_empty() {
            frame["gone"] = json!(gone);
        }
        let _ = events.send(canopy_core::jsjson::stringify_compact(&frame));
    }

    fn tell_presence(&self, events: &broadcast::Sender<String>, p: Presence) -> Presence {
        let (p, moved) = self
            .data
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tell_presence(p);
        if moved {
            let frame = json!({ "type": "asks", "asks": [], "presence": p });
            let _ = events.send(canopy_core::jsjson::stringify_compact(&frame));
        }
        p
    }

    pub(crate) async fn relist(
        &self,
        broker: &Broker,
        events: &broadcast::Sender<String>,
    ) -> Result<(), String> {
        let mut rx = {
            let mut data = self.data.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pending) = &data.listing {
                pending.clone()
            } else {
                let (reply, rx) = watch::channel(None);
                data.listing = Some(rx.clone());
                let shared = Arc::clone(&self.data);
                let broker = broker.clone();
                let events = events.clone();
                tokio::spawn(async move {
                    let outcome = Self::do_relist(&shared, &broker, &events).await;
                    let mut data = shared.lock().unwrap_or_else(|e| e.into_inner());
                    match &outcome {
                        Ok(()) => {
                            data.listed = true;
                            data.list_failing = false;
                        }
                        Err(err) => {
                            if !data.list_failing {
                                eprintln!("canopy: asks list: {err}");
                            }
                            data.list_failing = true;
                        }
                    }
                    data.listing = None;
                    reply.send_replace(Some(outcome));
                });
                rx
            }
        };
        let outcome = rx
            .wait_for(Option::is_some)
            .await
            .map_err(|_| "asks read ended".to_string())?;
        outcome.clone().expect("asks relist replied")
    }

    async fn do_relist(
        shared: &Arc<Mutex<StateData>>,
        broker: &Broker,
        events: &broadcast::Sender<String>,
    ) -> Result<(), String> {
        let Some(cfg) = broker.config() else {
            return Ok(());
        };
        let raw = broker
            .request_json(&cfg.bot, "GET", "/v1/asks?state=open", None, None)
            .await
            .map_err(|e| e.message)?;
        let got: Vec<Ask> = raw
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(as_ask)
            .collect();
        let now = now_ms() as f64;
        let (mut changed, missing) = {
            let mut data = shared.lock().unwrap_or_else(|e| e.into_inner());
            let changed: Vec<Ask> = got
                .iter()
                .filter(|a| data.absorb((*a).clone(), now))
                .cloned()
                .collect();
            let open_ids: HashSet<&str> = got.iter().map(|a| a.id.as_str()).collect();
            let missing: Vec<Ask> = data
                .asks
                .values()
                .filter(|a| a.state == AskState::Open && !open_ids.contains(a.id.as_str()))
                .cloned()
                .collect();
            (changed, missing)
        };
        let mut gone = Vec::new();
        for (i, a) in missing.into_iter().enumerate() {
            let mut read: Option<Ask> = None;
            if i < LOOKUP_MAX {
                let path = format!("/v1/asks/{}", encode_uri_component(&a.id));
                match broker
                    .request_json(&cfg.bot, "GET", &path, None, None)
                    .await
                {
                    Ok(v) => read = as_ask(&v),
                    Err(e) if e.status == 404 => {}
                    Err(_) => continue,
                }
            }
            if read.as_ref().is_some_and(|r| r.state == AskState::Open) {
                continue;
            }
            let mut data = shared.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(r) = read {
                if data.absorb(r.clone(), now_ms() as f64) {
                    changed.push(r);
                }
            } else {
                data.asks.remove(&a.id);
                gone.push(a.id);
            }
        }
        Self::broadcast_asks(events, changed, gone);
        Ok(())
    }

    pub(crate) async fn key_holds(
        &self,
        broker: &Broker,
        events: &broadcast::Sender<String>,
        headers: &HeaderMap,
    ) -> bool {
        let Some(cfg) = broker.config() else {
            return false;
        };
        if headers.get(ANSWER_KEY_HEADER).is_none() {
            return false;
        }
        let Ok(key) = answer_key_of(headers) else {
            return false;
        };
        match broker
            .request_json(
                &cfg.bot,
                "POST",
                "/v1/presence/beat",
                Some("{}".into()),
                Some(&key),
            )
            .await
            .ok()
            .and_then(|v| as_presence(&v))
        {
            Some(p) => {
                self.tell_presence(events, p);
                true
            }
            None => false,
        }
    }
}

pub(crate) fn start(state: &Arc<AppState>) {
    let Some(cfg) = state.broker.config() else {
        return;
    };
    let mut runtime = state.asks.runtime.lock().unwrap_or_else(|e| e.into_inner());
    if runtime.is_some() {
        return;
    }
    let weak = Arc::downgrade(state);
    let on_stream_weak = weak.clone();
    let follower = RegistryFollow::new(
        cfg.clone(),
        [ASKS_CHANNEL],
        move |msg| {
            if let Some(s) = weak.upgrade()
                && let Some(ask) = ask_of(&msg)
            {
                let absorbed = s
                    .asks
                    .data
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .absorb(ask.clone(), now_ms() as f64);
                if absorbed {
                    AskHub::broadcast_asks(&s.events, vec![ask], Vec::new());
                    s.push.poke();
                }
            }
        },
        move |up| {
            if let Some(s) = on_stream_weak.upgrade() {
                if let Some(health) = s.health.get() {
                    health.hub.report(
                        "canopy:asks",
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
                if up {
                    s.push.reseed();
                    let s2 = s.clone();
                    tokio::spawn(async move {
                        let _ = s2.asks.relist(&s2.broker, &s2.events).await;
                    });
                }
            }
        },
    );
    follower.start();

    let relist_weak = Arc::downgrade(state);
    let relist_task = tokio::spawn(async move {
        let mut tick =
            tokio::time::interval_at(tokio::time::Instant::now() + RELIST_EVERY, RELIST_EVERY);
        loop {
            tick.tick().await;
            let Some(s) = relist_weak.upgrade() else {
                break;
            };
            let _ = s.asks.relist(&s.broker, &s.events).await;
        }
    });

    let sweep_weak = Arc::downgrade(state);
    let sweep_task = tokio::spawn(async move {
        let mut tick =
            tokio::time::interval_at(tokio::time::Instant::now() + SWEEP_EVERY, SWEEP_EVERY);
        loop {
            tick.tick().await;
            let Some(s) = sweep_weak.upgrade() else {
                break;
            };
            let gone = s
                .asks
                .data
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .sweep(now_ms() as f64, CLOSED_KEEP_MS);
            AskHub::broadcast_asks(&s.events, Vec::new(), gone);
        }
    });

    *runtime = Some(Runtime {
        follower,
        tasks: vec![relist_task, sweep_task],
    });
}

fn asks_json(status: StatusCode, body: Value) -> Response {
    (
        status,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        canopy_core::jsjson::stringify_compact(&body),
    )
        .into_response()
}

fn chan_error_response(err: ChanError) -> Response {
    let status = if err.status >= 500 {
        StatusCode::BAD_GATEWAY
    } else if err.status == 401 {
        StatusCode::FORBIDDEN
    } else {
        StatusCode::from_u16(err.status).unwrap_or(StatusCode::BAD_GATEWAY)
    };
    asks_json(status, json!({ "error": err.message }))
}

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/asks", any(handle))
        .route("/api/asks/{*rest}", any(handle))
        .route("/api/presence", any(handle))
        .route("/api/presence/beat", any(handle))
        .route("/api/guards", any(handle))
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
        return asks_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": NO_BROKER }),
        );
    };
    let is_write = (path == "/api/asks/answer" && method == Method::POST)
        || ((path == "/api/presence" || path == "/api/presence/beat") && method == Method::POST)
        || (path == "/api/guards" && method == Method::PUT);
    let key = if is_write {
        match answer_key_of(&headers) {
            Ok(k) => k,
            Err(err) => return asks_json(StatusCode::FORBIDDEN, json!({ "error": err })),
        }
    } else {
        String::new()
    };

    if path == "/api/asks" && method == Method::GET {
        let listed = s.asks.data.lock().unwrap_or_else(|e| e.into_inner()).listed;
        if !listed && let Err(err) = s.asks.relist(&s.broker, &s.events).await {
            return asks_json(StatusCode::BAD_GATEWAY, json!({ "error": err }));
        }
        let presence = match s
            .broker
            .request_json(&cfg.bot, "GET", "/v1/presence", None, None)
            .await
            .ok()
            .and_then(|v| as_presence(&v))
        {
            Some(p) => Some(s.asks.tell_presence(&s.events, p)),
            None => s
                .asks
                .data
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .presence
                .clone(),
        };
        return asks_json(
            StatusCode::OK,
            json!({
                "ready": true,
                "canAnswer": true,
                "asks": s.asks.list(),
                "presence": presence,
            }),
        );
    }

    if path == "/api/asks/one" && method == Method::GET {
        let id = param(&uri, "id").unwrap_or_default();
        if !is_valid_ask_id(&id) {
            return asks_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": "id must be an ask's id" }),
            );
        }
        if let Some(held) = s
            .asks
            .data
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .asks
            .get(&id)
            .cloned()
        {
            return asks_json(StatusCode::OK, json!(held));
        }
        let req_path = format!("/v1/asks/{}", encode_uri_component(&id));
        return match s
            .broker
            .request_json(&cfg.bot, "GET", &req_path, None, None)
            .await
        {
            Ok(v) => match as_ask(&v) {
                Some(a) => asks_json(StatusCode::OK, json!(a)),
                None => asks_json(
                    StatusCode::BAD_GATEWAY,
                    json!({ "error": "tailchan answered with something that is not an ask" }),
                ),
            },
            Err(e) => chan_error_response(e),
        };
    }

    if path == "/api/asks/answer" && method == Method::POST {
        let parsed_body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let Some(b) = parse_ask_answer(&parsed_body) else {
            return asks_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": "an answer is {id, behavior: allow|deny, message?, answers?, always?}" }),
            );
        };
        let device = device_name_of(
            &s,
            b.client
                .as_deref()
                .map(|c| Value::String(c.into()))
                .as_ref(),
        );
        let by = answerer(device.as_deref());
        // A remember rule is checked before anything is answered: one canopy
        // would not keep answers nothing.
        let mut remember_keep: Option<(String, String, String)> = None;
        if let Some(rule) = &b.remember {
            let cached = {
                s.asks
                    .data
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .asks
                    .get(&b.id)
                    .cloned()
            };
            let held = match cached {
                Some(a) => a,
                None => {
                    let req_path = format!("/v1/asks/{}", encode_uri_component(&b.id));
                    match s
                        .broker
                        .request_json(&cfg.bot, "GET", &req_path, None, None)
                        .await
                    {
                        Ok(v) => match as_ask(&v) {
                            Some(a) => a,
                            None => {
                                return asks_json(
                                    StatusCode::BAD_GATEWAY,
                                    json!({ "error": "tailchan answered with something that is not an ask" }),
                                );
                            }
                        },
                        Err(e) => return chan_error_response(e),
                    }
                }
            };
            if held.kind != AskKind::Permission || held.tool.is_none() {
                return asks_json(
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "only a permission can be remembered" }),
                );
            }
            let tool = held.tool.as_deref().unwrap_or("");
            let card = s.registry.list().into_iter().find(|c| c.id == held.agent);
            let roots: Vec<String> = {
                let res = s.result.read().await;
                res.repos
                    .iter()
                    .filter(|r| r.host.is_none() && r.forge.is_none())
                    .map(|r| r.path.clone())
                    .collect()
            };
            let root = card.as_ref().and_then(|c| repo_holding(&roots, &c.cwd));
            let (Some(card), Some(root)) = (card, root) else {
                return asks_json(
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "that agent does not work in a repo on this machine, so its hook would never read the rule here" }),
                );
            };
            let input_obj = serde_json::from_str::<Value>(&held.detail)
                .ok()
                .and_then(|v| v.as_object().cloned());
            let Some(input_obj) = input_obj else {
                return asks_json(
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "canopy cannot read that request's input" }),
                );
            };
            let p = session_ask(tool, &input_obj, &card.cwd);
            if let Err(err) = session_remember(rule, &p, &root) {
                return asks_json(StatusCode::BAD_REQUEST, json!({ "error": err }));
            }
            remember_keep = Some((rule.clone(), root, held.title));
        }
        let mut payload = json!({
            "behavior": b.behavior,
            "by": by,
        });
        if let Some(msg) = &b.message {
            payload["message"] = Value::String(msg.clone());
        }
        if let Some(ans) = &b.answers {
            payload["answers"] = Value::Object(ans.clone());
        }
        if b.always {
            payload["always"] = Value::Bool(true);
        }
        let req_path = format!("/v1/asks/{}/answer", encode_uri_component(&b.id));
        return match s
            .broker
            .request_json(
                &cfg.bot,
                "POST",
                &req_path,
                Some(payload.to_string()),
                Some(&key),
            )
            .await
        {
            Ok(v) => match as_ask(&v) {
                Some(ask) => {
                    let absorbed = s
                        .asks
                        .data
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .absorb(ask.clone(), now_ms() as f64);
                    if absorbed {
                        AskHub::broadcast_asks(&s.events, vec![ask.clone()], Vec::new());
                    }
                    if let Some((rule, root, title)) = remember_keep
                        && ask.state == AskState::Answered
                        && ask
                            .answer
                            .as_ref()
                            .is_some_and(|a| a.behavior == AskBehavior::Allow)
                    {
                        let extra = RememberExtra {
                            by: device,
                            from: Some(title),
                            keyed: true,
                        };
                        if s.runs
                            .remembered
                            .add(&rule, RememberScope::Repo { path: root }, extra)
                            .await
                            .is_ok()
                        {
                            crate::remembered::broadcast(&s);
                        }
                    }
                    asks_json(StatusCode::OK, json!(ask))
                }
                None => asks_json(
                    StatusCode::BAD_GATEWAY,
                    json!({ "error": "tailchan answered with something that is not an ask" }),
                ),
            },
            Err(e) => chan_error_response(e),
        };
    }

    if path == "/api/presence" && method == Method::GET {
        return match s
            .broker
            .request_json(&cfg.bot, "GET", "/v1/presence", None, None)
            .await
        {
            Ok(v) => match as_presence(&v) {
                Some(p) => asks_json(StatusCode::OK, json!(s.asks.tell_presence(&s.events, p))),
                None => asks_json(
                    StatusCode::BAD_GATEWAY,
                    json!({ "error": "tailchan answered with something that is not a presence" }),
                ),
            },
            Err(e) => chan_error_response(e),
        };
    }

    if path == "/api/presence" && method == Method::POST {
        let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let Some(away) = parsed.get("away").and_then(Value::as_bool) else {
            return asks_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": "away must be true or false" }),
            );
        };
        let state_str = if away { "away" } else { "here" };
        let payload = json!({ "state": state_str, "pinned": away }).to_string();
        return match s
            .broker
            .request_json(&cfg.bot, "PUT", "/v1/presence", Some(payload), Some(&key))
            .await
        {
            Ok(v) => match as_presence(&v) {
                Some(p) => asks_json(StatusCode::OK, json!(s.asks.tell_presence(&s.events, p))),
                None => asks_json(
                    StatusCode::BAD_GATEWAY,
                    json!({ "error": "tailchan answered with something that is not a presence" }),
                ),
            },
            Err(e) => chan_error_response(e),
        };
    }

    if path == "/api/presence/beat" && method == Method::POST {
        return match s
            .broker
            .request_json(
                &cfg.bot,
                "POST",
                "/v1/presence/beat",
                Some("{}".into()),
                Some(&key),
            )
            .await
        {
            Ok(v) => match as_presence(&v) {
                Some(p) => asks_json(
                    StatusCode::OK,
                    json!({ "presence": s.asks.tell_presence(&s.events, p) }),
                ),
                None => asks_json(
                    StatusCode::BAD_GATEWAY,
                    json!({ "error": "tailchan answered with something that is not a presence" }),
                ),
            },
            Err(e) => chan_error_response(e),
        };
    }

    if path == "/api/guards" && method == Method::GET {
        return match s
            .broker
            .request_json(&cfg.bot, "GET", "/v1/guards", None, None)
            .await
        {
            Ok(v) => {
                let rules: Vec<String> = v
                    .get("rules")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|r| r.as_str().map(str::to_string))
                    .collect();
                asks_json(StatusCode::OK, json!({ "rules": rules, "canEdit": true }))
            }
            Err(e) => chan_error_response(e),
        };
    }

    if path == "/api/guards" && method == Method::PUT {
        let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let Some(raw_rules) = parsed.get("rules").and_then(Value::as_array) else {
            return asks_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": "rules must be a list of strings" }),
            );
        };
        let mut strings = Vec::with_capacity(raw_rules.len());
        for r in raw_rules {
            let Some(s) = r.as_str() else {
                return asks_json(
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "rules must be a list of strings" }),
                );
            };
            strings.push(s);
        }
        let normalized = match normalize_guards(&strings) {
            Ok(n) => n,
            Err(err) => return asks_json(StatusCode::BAD_REQUEST, json!({ "error": err })),
        };
        let payload = json!({ "rules": normalized }).to_string();
        return match s
            .broker
            .request_json(&cfg.bot, "PUT", "/v1/guards", Some(payload), Some(&key))
            .await
        {
            Ok(v) => {
                let rules: Vec<String> = v
                    .get("rules")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|r| r.as_str().map(str::to_string))
                    .collect();
                asks_json(StatusCode::OK, json!({ "rules": rules, "canEdit": true }))
            }
            Err(e) => chan_error_response(e),
        };
    }

    let _ = PresenceState::Here;
    asks_json(
        StatusCode::NOT_FOUND,
        json!({ "error": format!("no route: {method} {path}") }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answer_key_answerer_and_parse_answer_match_bun() {
        let mut headers = HeaderMap::new();
        assert!(answer_key_of(&headers).is_err());
        headers.insert(ANSWER_KEY_HEADER, "phone:secret123".parse().unwrap());
        assert_eq!(answer_key_of(&headers).unwrap(), "phone:secret123");
        headers.insert("sec-fetch-site", "cross-site".parse().unwrap());
        assert!(answer_key_of(&headers).is_err());
        headers.insert("sec-fetch-site", "same-origin".parse().unwrap());
        assert_eq!(answer_key_of(&headers).unwrap(), "phone:secret123");

        assert_eq!(answerer(Some("  Eric's Mac!! ")), "Erics-Mac");
        assert_eq!(answerer(None), "canopy");
        assert_eq!(answerer(Some("   ")), "canopy");

        let ok = parse_ask_answer(&json!({
            "id": "ask-1",
            "behavior": "allow",
            "message": "  go ahead ",
            "always": true,
            "remember": "Bash(bun test:*)"
        }))
        .unwrap();
        assert_eq!(ok.id, "ask-1");
        assert_eq!(ok.behavior, "allow");
        assert_eq!(ok.message.as_deref(), Some("go ahead"));
        assert!(ok.always);
        assert_eq!(ok.remember.as_deref(), Some("Bash(bun test:*)"));
        assert!(parse_ask_answer(&json!({ "id": "bad id!", "behavior": "allow" })).is_none());
        assert!(parse_ask_answer(&json!({ "id": "a1", "behavior": "maybe" })).is_none());
    }
}
