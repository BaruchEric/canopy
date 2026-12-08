//! Desktop helper registration, intent replies and connection lifetimes.
use crate::{
    app::AppState,
    gate::GateCaller,
    routes::{bun_json, client_key},
    runs::json_body,
};
use axum::{
    Extension, Router,
    body::Bytes,
    extract::{
        ConnectInfo, State,
        ws::{
            CloseFrame, Message, WebSocket, WebSocketUpgrade, rejection::WebSocketUpgradeRejection,
        },
    },
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{any, get, post},
};
use canopy_auth::CallerBook;
use canopy_core::{
    desk::Here,
    helper::{self, Ask, Reply},
    openers::{open_file, open_group, open_in},
    route::{Routing, resolve_agent},
    store,
    types::{is_opener_id, now_ms},
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{broadcast, mpsc, oneshot},
    time::Instant,
};

const NO_HELPER: &str = "no canopy helper is attached for this browser; run `canopy helper` on your machine and pick it in settings";
pub(crate) const NO_DESKTOP: &str =
    "this canopy backend has no desktop; openers run on your own machine";

struct Request {
    ask: Ask,
    deadline: Instant,
    result: oneshot::Sender<Result<Option<String>, Failure>>,
}
struct Peer {
    info: Value,
    caller: Option<String>,
    requests: mpsc::UnboundedSender<Request>,
    stop: oneshot::Sender<Close>,
}
#[derive(Clone, Copy)]
enum Close {
    Replaced,
    Revoked,
    Stale,
    Gone,
}
impl Close {
    fn frame(self) -> CloseFrame {
        let (code, reason) = match self {
            Self::Replaced => (1000, "another helper registered under this name"),
            Self::Revoked => (1008, "caller revoked"),
            Self::Stale => (1001, "no answer from this helper"),
            Self::Gone => (1000, ""),
        };
        CloseFrame {
            code,
            reason: reason.into(),
        }
    }
    fn pending_error(self, name: &str) -> Failure {
        let why = if matches!(self, Self::Replaced) {
            "was replaced"
        } else {
            "went away"
        };
        Failure(StatusCode::BAD_GATEWAY, format!("the helper {name} {why}"))
    }
}
struct Failure(StatusCode, String);
impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        bun_json(self.0, json!({"error":self.1}))
    }
}
fn bad(m: impl Into<String>) -> Failure {
    Failure(StatusCode::BAD_REQUEST, m.into())
}

#[derive(Default)]
pub struct Helpers(Mutex<Vec<Peer>>);

impl Helpers {
    fn list(&self) -> Vec<Value> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|p| p.info.clone())
            .collect()
    }
    fn publish(peers: &[Peer], events: &broadcast::Sender<String>) {
        let infos: Vec<_> = peers.iter().map(|p| &p.info).collect();
        let _ = events.send(json!({"type":"helpers","helpers":infos}).to_string());
    }
    pub fn revoke(&self, ids: &[String], events: &broadcast::Sender<String>) {
        let mut peers = self.0.lock().unwrap();
        let before = peers.len();
        for i in (0..peers.len()).rev() {
            if peers[i].caller.as_ref().is_some_and(|id| ids.contains(id)) {
                let _ = peers.remove(i).stop.send(Close::Revoked);
            }
        }
        if peers.len() != before {
            Self::publish(&peers, events);
        }
    }
    fn destination(&self, local: bool, helper: Option<&Value>) -> Result<Option<Target>, Failure> {
        let peers = self.0.lock().unwrap();
        if let Some(name) = helper.and_then(Value::as_str).filter(|s| !s.is_empty()) {
            let peer = peers
                .iter()
                .find(|p| p.info["name"] == name)
                .ok_or_else(|| bad(format!("the helper {name} is not attached; {NO_HELPER}")))?;
            return Ok(Some(Target {
                info: peer.info.clone(),
                requests: peer.requests.clone(),
            }));
        }
        let desktop = crate::harnesses::host_openers();
        if local && desktop {
            return Ok(None);
        }
        let names: Vec<_> = peers
            .iter()
            .filter_map(|p| p.info["name"].as_str())
            .collect();
        let missing = if names.is_empty() {
            NO_HELPER.into()
        } else {
            format!(
                "this browser has not picked a helper; pick {} under desktop openers in settings",
                names.join(" or ")
            )
        };
        Err(bad(if desktop {
            missing
        } else {
            format!("{NO_DESKTOP}; {missing}")
        }))
    }
}
struct Target {
    info: Value,
    requests: mpsc::UnboundedSender<Request>,
}
impl Target {
    fn path(&self, path: &str) -> Result<String, Failure> {
        helper::reach_from(
            path,
            std::env::var("CANOPY_SSH_HOST")
                .ok()
                .filter(|s| !s.is_empty())
                .as_deref(),
            self.info["local"] == true,
        )
        .map_err(bad)
    }
    async fn ask(&self, ask: Ask) -> Result<Option<String>, Failure> {
        let name = self.info["name"].as_str().unwrap();
        let hs = self.info["harnesses"].as_array().map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect::<Vec<_>>()
        });
        if let Some(why) = helper::helper_refusal(name, hs.as_deref(), &ask) {
            return Err(bad(why));
        }
        let timeout = match ask {
            Ask::Emulator { .. } => helper::EMULATOR_TIMEOUT,
            _ => helper::HELPER_TIMEOUT,
        };
        let deadline = Instant::now() + Duration::from_millis(timeout);
        let (result, rx) = oneshot::channel();
        self.requests
            .send(Request {
                ask,
                deadline,
                result,
            })
            .map_err(|_| Close::Gone.pending_error(name))?;
        tokio::time::timeout_at(deadline, rx)
            .await
            .map_err(|_| {
                Failure(
                    StatusCode::GATEWAY_TIMEOUT,
                    format!("the helper {name} did not answer in time"),
                )
            })?
            .map_err(|_| Close::Gone.pending_error(name))?
    }
}

async fn socket(
    State(s): State<Arc<AppState>>,
    Extension(book): Extension<Arc<CallerBook>>,
    caller: Option<Extension<GateCaller>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    uri: Uri,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    let key = client_key(&peer.ip().to_string());
    let params = helper::search_params(uri.query().unwrap_or(""));
    let mut info = match helper::parse_helper_query(&params, &key, now_ms() as f64) {
        Ok(i) => i,
        Err(e) => return bad(e).into_response(),
    };
    if crate::routes::on_this_machine(&key, &headers) {
        info["local"] = json!(true);
    }
    let caller = crate::runs::caller_of(&caller).map(|c| c.id);
    match upgrade {
        Ok(ws) => ws.on_upgrade(move |ws| session(s, book, caller, info, ws)),
        Err(_) => bun_json(
            StatusCode::UPGRADE_REQUIRED,
            json!({"error":"a websocket is expected here"}),
        ),
    }
}

async fn session(
    s: Arc<AppState>,
    book: Arc<CallerBook>,
    caller: Option<String>,
    info: Value,
    mut ws: WebSocket,
) {
    let name = info["name"].as_str().unwrap().to_owned();
    let (requests, mut rx) = mpsc::unbounded_channel::<Request>();
    let (stop, mut stopped) = oneshot::channel();
    let registered = {
        let mut peers = s.helpers.0.lock().unwrap();
        if caller.as_deref().is_some_and(|id| book.by_id(id).is_none()) {
            false
        } else {
            if let Some(i) = peers.iter().position(|p| p.info["name"] == name) {
                let _ = peers.remove(i).stop.send(Close::Replaced);
            }
            peers.push(Peer {
                info,
                caller,
                requests: requests.clone(),
                stop,
            });
            Helpers::publish(&peers, &s.events);
            true
        }
    };
    if !registered {
        let _ = ws.send(Message::Close(Some(Close::Revoked.frame()))).await;
        return;
    }
    let mut pending: HashMap<u64, oneshot::Sender<Result<Option<String>, Failure>>> =
        HashMap::new();
    let mut next = 1u64;
    let mut seen = Instant::now();
    let interval = Duration::from_millis(helper::HELPER_PING);
    let mut ping = tokio::time::interval_at(seen + interval, interval);
    let why = loop {
        tokio::select! {
            biased;
            reason = &mut stopped => break reason.unwrap_or(Close::Gone),
            _ = ping.tick() => {
                pending.retain(|_, result| !result.is_closed());
                if seen.elapsed() > Duration::from_millis(helper::HELPER_DEAD) {
                    break Close::Stale;
                }
                if !matches!(tokio::time::timeout(interval, ws.send(Message::Ping(Default::default()))).await, Ok(Ok(()))) {
                    break Close::Gone;
                }
            }
            Some(req) = rx.recv() => {
                if req.result.is_closed() || req.deadline <= Instant::now() {
                    continue;
                }
                let id = next;
                next += 1;
                let frame = helper::Intent { id: id as f64, ask: req.ask }.to_value();
                pending.insert(id, req.result);
                let send = ws.send(Message::Text(frame.to_string().into()));
                if !matches!(tokio::time::timeout_at(req.deadline, send).await, Ok(Ok(()))) {
                    break Close::Gone;
                }
            }
            incoming = ws.next() => {
                seen = Instant::now();
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        let Some(reply) = helper::parse_helper_reply(&text) else { continue };
                        let (id, value) = match reply {
                            Reply::Ok { id, note } => (id, Ok(note)),
                            Reply::Error { id, error } => (id, Err(Failure(StatusCode::BAD_GATEWAY, format!("{name}: {error}")))),
                        };
                        if id >= 1.0 && let Some(result) = pending.remove(&(id as u64)) {
                            let _ = result.send(value);
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break Close::Gone,
                    _ => {}
                }
            }
        }
    };
    {
        let mut peers = s.helpers.0.lock().unwrap();
        if let Some(i) = peers
            .iter()
            .position(|p| p.requests.same_channel(&requests))
        {
            peers.remove(i);
            Helpers::publish(&peers, &s.events);
        }
    }
    rx.close();
    while let Ok(req) = rx.try_recv() {
        let _ = req.result.send(Err(why.pending_error(&name)));
    }
    for result in pending.into_values() {
        let _ = result.send(Err(why.pending_error(&name)));
    }
    let _ = ws.send(Message::Close(Some(why.frame()))).await;
}

async fn list(State(s): State<Arc<AppState>>) -> crate::routes::BunJson<Vec<Value>> {
    crate::routes::BunJson(s.helpers.list())
}

async fn open(
    State(s): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    caller: Option<Extension<GateCaller>>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    let path = uri.path();
    let repo = if path.starts_with("/api/repos/") {
        let repo = match crate::routes::repo_of(&s, &uri, caller.as_ref()).await {
            Ok(r) => r,
            Err(r) => return *r,
        };
        if let Some(why) = crate::routes::forge_refusal(&repo, path.rsplit('/').next().unwrap()) {
            return why;
        }
        Some(repo)
    } else {
        None
    };
    let b = match json_body(&body) {
        Ok(b) => b,
        Err(e) => return *e,
    };
    let local = crate::routes::on_this_machine(&client_key(&peer.ip().to_string()), &headers);
    let opened = async {
        let destination = || s.helpers.destination(local, b.get("helper"));
        if matches!(path, "/api/repos/openfile" | "/api/repos/openshellfile") {
            let repo = repo.as_ref().unwrap();
            let file = b["file"]
                .as_str()
                .filter(|f| !f.is_empty() && !f.contains('\0'))
                .ok_or_else(|| bad("file must be a path in the repo"))?;
            let resolved;
            let (base, file) = if path == "/api/repos/openshellfile" {
                let no_shell =
                    || Failure(StatusCode::NOT_FOUND, "no such shell in this repo".into());
                let terms = s.shells.get().ok_or_else(no_shell)?;
                let id = b["term"].as_str().ok_or_else(no_shell)?;
                let launch = terms.shell_path(id, &repo.id).ok_or_else(no_shell)?;
                resolved = crate::shellfile::resolve(
                    id,
                    &launch,
                    terms.tmux_base(),
                    &repo.path,
                    file,
                    b["cwd"].as_str(),
                )
                .await
                .map_err(|m| Failure(StatusCode::INTERNAL_SERVER_ERROR, m))?;
                if let Some(preview) = resolved.preview {
                    return Ok(json!({"ok":true,"preview":preview}));
                }
                (resolved.path.as_str(), resolved.file.as_str())
            } else {
                (repo.path.as_str(), file)
            };
            let line = helper::positive_safe_integer(b.get("line")).unwrap_or(1);
            let column = helper::positive_safe_integer(b.get("column"));
            match destination()? {
                Some(peer) => {
                    peer.ask(Ask::File {
                        path: peer.path(base)?,
                        file: file.into(),
                        line,
                        column,
                    })
                    .await?;
                }
                None => open_file(&Here, base, file, line, column)
                    .await
                    .map_err(|m| Failure(StatusCode::INTERNAL_SERVER_ERROR, m))?,
            }
            return Ok(json!({"ok":true}));
        }
        let app = b["app"]
            .as_str()
            .filter(|a| is_opener_id(a))
            .ok_or_else(|| bad("unknown app"))?;
        let target = destination()?;
        let raw =
            crate::routes::config(&s)
                .await
                .map_err(|(status, crate::routes::BunJson(v))| {
                    Failure(status, canopy_core::js::field(&v, "error"))
                })?;
        let routing = Routing::from_config(&raw);
        let agent_for = |p: &str| resolve_agent(&routing, p, "shell", None, None).settings;
        if let Some(repo) = repo {
            let agent = agent_for(&repo.path);
            let tab = b["tab"] == true;
            match target {
                Some(peer) => {
                    peer.ask(Ask::Open {
                        app: app.into(),
                        path: peer.path(&repo.path)?,
                        agent,
                        tab,
                    })
                    .await?;
                }
                None => {
                    if matches!(app, "agent" | "herdr")
                        && let Some(why) = crate::flows::harness_refusal(
                            &s,
                            &raw,
                            agent["harness"].as_str().unwrap_or("claude"),
                            &repo.path,
                        )
                    {
                        return Err(bad(why));
                    }
                    open_in(&Here, app, &repo.path, &agent, tab)
                        .await
                        .map_err(|m| Failure(StatusCode::INTERNAL_SERVER_ERROR, m))?;
                }
            }
        } else {
            let ws = store::workspaces(&raw)
                .into_iter()
                .find(|ws| ws["name"] == b["name"])
                .ok_or_else(|| Failure(StatusCode::NOT_FOUND, "unknown workspace".into()))?;
            let name = ws["name"].as_str().unwrap();
            let primary = store::workspaces::effective_primary(&ws);
            let paths: Vec<_> = ws["repos"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect();
            match target {
                Some(peer) => {
                    let mut agents = Vec::new();
                    let mut repos = Vec::new();
                    for p in paths {
                        let dst = peer.path(&p)?;
                        agents.push((dst.clone(), agent_for(&p)));
                        repos.push(dst);
                    }
                    peer.ask(Ask::Group {
                        app: app.into(),
                        name: name.into(),
                        repos,
                        agents,
                        primary: primary
                            .filter(|p| !p.is_empty())
                            .map(|p| peer.path(p))
                            .transpose()?,
                    })
                    .await?;
                }
                None => open_group(&Here, app, name, &paths, &agent_for, primary)
                    .await
                    .map_err(|m| Failure(StatusCode::INTERNAL_SERVER_ERROR, m))?,
            }
        }
        Ok::<Value, Failure>(json!({"ok":true}))
    }
    .await;
    match opened {
        Ok(body) => bun_json(StatusCode::OK, body),
        Err(e) => e.into_response(),
    }
}

async fn emulator(
    State(s): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    caller: Option<Extension<GateCaller>>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    let repo = match crate::routes::repo_of(&s, &uri, caller.as_ref()).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    let b: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let kind_str = b.get("kind").and_then(Value::as_str).unwrap_or("");
    let device = b.get("device").and_then(Value::as_str).unwrap_or("");
    if !canopy_core::emulators::EMULATOR_KINDS.contains(&kind_str)
        || !canopy_core::emulators::emulator_id_ok(kind_str, device)
    {
        return bad("a simulator or emulator is needed: kind ios or android, and its device id")
            .into_response();
    }
    if repo.host.is_some() || repo.forge.is_some() {
        return bad(format!(
            "{} is not on this backend, so neither is its dev server",
            repo.name
        ))
        .into_response();
    }
    let reserved = s.preview.reserved();
    let Some(port) = b
        .get("port")
        .and_then(|p| canopy_core::preview::previewable(p, &reserved))
    else {
        return bad("a dev server's port is needed (not canopy's own)").into_response();
    };
    let sub_path = b
        .get("path")
        .and_then(Value::as_str)
        .filter(|p| p.starts_with('/') && p.len() <= 1000)
        .unwrap_or("/");
    let turned = b.get("turned").and_then(Value::as_bool);
    let local = crate::routes::on_this_machine(&client_key(&peer.ip().to_string()), &headers);
    let target = match s.helpers.destination(local, b.get("helper")) {
        Ok(t) => t,
        Err(e) => return e.into_response(),
    };
    let opened = async {
        match target {
            None => {
                let url = format!("http://localhost:{port}{sub_path}");
                let opts = canopy_core::emulatord::EmulatorOpts {
                    turned,
                    ..Default::default()
                };
                let note = canopy_core::emulatord::open_in_emulator(
                    Arc::new(Here),
                    kind_str,
                    device,
                    &url,
                    opts,
                )
                .await
                .map_err(|m| Failure(StatusCode::BAD_GATEWAY, m))?;
                Ok::<(String, Option<String>), Failure>((url, note))
            }
            Some(peer) => {
                let name = peer.info["name"].as_str().unwrap_or("");
                let listed = peer
                    .info
                    .get("emulators")
                    .and_then(Value::as_array)
                    .is_some_and(|list| {
                        list.iter().any(|e| {
                            e.get("kind").and_then(Value::as_str) == Some(kind_str)
                                && e.get("id").and_then(Value::as_str) == Some(device)
                        })
                    });
                if !listed {
                    return Err(bad(format!(
                        "the helper on {name} does not list that device; restart canopy helper there to list it again"
                    )));
                }
                let is_local = peer
                    .info
                    .get("local")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let place = if is_local {
                    canopy_core::emulators::Where::Local
                } else {
                    let slot = if s.preview.enabled() {
                        s.preview.serve(port).await.map(u32::from)
                    } else {
                        None
                    };
                    canopy_core::emulators::Where::Remote {
                        host: s.preview.host().map(str::to_owned),
                        slot,
                    }
                };
                let url = canopy_core::emulators::emulator_target(&place, u32::from(port), sub_path)
                    .map_err(bad)?;
                let note = peer
                    .ask(Ask::Emulator {
                        kind: kind_str.into(),
                        device: device.into(),
                        url: url.clone(),
                        turned,
                    })
                    .await?;
                Ok((url, note))
            }
        }
    }
    .await;
    match opened {
        Ok((url, Some(note))) => bun_json(
            StatusCode::OK,
            json!({ "ok": true, "url": url, "note": note }),
        ),
        Ok((url, None)) => bun_json(StatusCode::OK, json!({ "ok": true, "url": url })),
        Err(e) => e.into_response(),
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    use crate::routes::not_found;
    Router::new()
        .route("/api/helper", any(socket))
        .route("/api/helpers", get(list).fallback(not_found))
        .route("/api/repos/open", post(open).fallback(not_found))
        .route("/api/repos/openfile", post(open).fallback(not_found))
        .route("/api/repos/openshellfile", post(open).fallback(not_found))
        .route("/api/repos/emulator", post(emulator).fallback(not_found))
        .route("/api/workspaces/open", post(open).fallback(not_found))
}
