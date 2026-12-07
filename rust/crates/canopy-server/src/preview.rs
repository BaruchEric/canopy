//! The loopback preview listeners (`src/core/preview.ts`).
//!
//! Preview slots are separate origins, so they do not pass through the main
//! API router.  They are nevertheless deliberately small: a slot may only
//! dial a loopback listener, and every request is checked against the same
//! host policy as the main server before it is forwarded.

use axum::Router;
use axum::body::Body;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequest, Request, State};
use axum::http::header::{self, HeaderValue};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use axum::routing::any;
use canopy_core::pickscript::{PICK_PATH, PICK_SCRIPT, PICK_TAG};
use canopy_core::preview::{SlotPair, pick_slot, previewable, public_preview_origin, saved_slots};
use futures_util::{SinkExt, StreamExt};
use indexmap::IndexMap;
use reqwest::Client;
use serde_json::json;
use std::collections::HashMap;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::{self, Message as UpMessage, client::IntoClientRequest};
use tokio_util::sync::CancellationToken;

const DOWN_RETRY: u64 = 2;
const HOP: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-connection",
    "transfer-encoding",
    "te",
    "trailer",
    "upgrade",
    "host",
    "content-length",
];

#[derive(Default)]
struct Assignment {
    map: IndexMap<u16, u16>,
    used: Vec<u16>,
    hosts: HashMap<u16, String>,
}

impl Assignment {
    fn pick(&mut self, slots: &[u16], port: u16) -> Option<u16> {
        pick_slot(&mut self.map, &mut self.used, slots, port)
    }
}

struct SlotListener {
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

struct ProxyConfig {
    bind: String,
    open: bool,
}

/// The live slot listeners and their mapping to local development ports.
pub(crate) struct PreviewProxy {
    slots: Vec<u16>,
    public: Option<String>,
    own: AtomicU16,
    config: RwLock<ProxyConfig>,
    assignment: Mutex<Assignment>,
    listeners: Mutex<HashMap<u16, SlotListener>>,
    persist_path: RwLock<Option<PathBuf>>,
    persist_lock: Mutex<()>,
    temp_counter: AtomicU64,
}

#[derive(Clone)]
struct SlotState {
    proxy: Arc<PreviewProxy>,
    slot: u16,
}

struct WsContext {
    url: String,
    protocols: Vec<String>,
    headers: HeaderMap,
}

/// Reqwest's body wrapper requires a `Sync` HTTP body, while axum's request
/// body is intentionally `UnsyncBoxBody`.  The request is polled by one
/// reqwest task at a time, so a short mutex makes that boundary explicit and
/// keeps the incoming request streamed rather than collected in memory.
struct SyncRequestBody(std::sync::Mutex<Body>);

impl SyncRequestBody {
    fn new(body: Body) -> Self {
        Self(std::sync::Mutex::new(body))
    }
}

impl http_body::Body for SyncRequestBody {
    type Data = axum::body::Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        let mut body = self.0.lock().unwrap_or_else(|error| error.into_inner());
        Pin::new(&mut *body).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .size_hint()
    }
}

impl PreviewProxy {
    pub(crate) fn new(slots: Vec<u16>, public: Option<String>) -> Arc<Self> {
        Arc::new(Self {
            slots,
            public,
            own: AtomicU16::new(0),
            config: RwLock::new(ProxyConfig {
                bind: "127.0.0.1".into(),
                open: false,
            }),
            assignment: Mutex::new(Assignment::default()),
            listeners: Mutex::new(HashMap::new()),
            persist_path: RwLock::new(None),
            persist_lock: Mutex::new(()),
            temp_counter: AtomicU64::new(0),
        })
    }

    pub(crate) fn bound(&self, port: u16) {
        self.own.store(port, Ordering::Relaxed);
    }

    pub(crate) fn configure(&self, bind: &str, open: bool) {
        let mut config = self.config.write().unwrap_or_else(|e| e.into_inner());
        config.bind = bind
            .strip_prefix('[')
            .and_then(|value| value.strip_suffix(']'))
            .unwrap_or(bind)
            .to_owned();
        config.open = open;
    }

    pub(crate) fn reserved(&self) -> Vec<u16> {
        let mut out = Vec::with_capacity(self.slots.len() + 1);
        out.push(self.own.load(Ordering::Relaxed));
        out.extend(self.slots.iter().copied());
        out
    }

    pub(crate) fn set_persist_path(&self, config_dir: &str) {
        let path = PathBuf::from(config_dir).join("previews.json");
        *self.persist_path.write().unwrap_or_else(|e| e.into_inner()) = Some(path);
    }

    pub(crate) async fn serve(self: &Arc<Self>, port: u16) -> Option<u16> {
        previewable(&json!(port), &self.reserved())?;
        let had = {
            let assignment = self.assignment.lock().await;
            assignment
                .map
                .iter()
                .find_map(|(slot, assigned)| (*assigned == port).then_some(*slot))
        };
        let mut tried = Vec::new();
        loop {
            let candidates: Vec<u16> = self
                .slots
                .iter()
                .copied()
                .filter(|slot| !tried.contains(slot))
                .collect();
            let slot = {
                let mut assignment = self.assignment.lock().await;
                assignment.pick(&candidates, port)
            };
            let slot = slot?;
            if self.ensure_listener(slot).await {
                if Some(slot) != had {
                    self.persist_current().await;
                }
                return Some(slot);
            }
            let mut assignment = self.assignment.lock().await;
            assignment.map.shift_remove(&slot);
            assignment.used.retain(|used| *used != slot);
            tried.push(slot);
        }
    }

    pub(crate) async fn restore(self: &Arc<Self>, pairs: &[SlotPair]) -> Vec<u16> {
        let reserved = self.reserved();
        let mut opened = Vec::new();
        for pair in pairs {
            if !self.slots.contains(&pair.slot)
                || previewable(&json!(pair.port), &reserved).is_none()
            {
                continue;
            }
            {
                let assignment = self.assignment.lock().await;
                if assignment.map.contains_key(&pair.slot)
                    || assignment.map.values().any(|port| *port == pair.port)
                {
                    continue;
                }
            }
            if !self.ensure_listener(pair.slot).await {
                continue;
            }
            let mut assignment = self.assignment.lock().await;
            if assignment.map.contains_key(&pair.slot)
                || assignment.map.values().any(|port| *port == pair.port)
            {
                continue;
            }
            assignment.map.insert(pair.slot, pair.port);
            assignment.used.retain(|slot| *slot != pair.slot);
            assignment.used.push(pair.slot);
            opened.push(pair.slot);
        }
        opened
    }

    pub(crate) async fn restore_saved(self: &Arc<Self>) -> Vec<u16> {
        let Some(path) = self
            .persist_path
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        else {
            return Vec::new();
        };
        let Ok(raw) = tokio::fs::read_to_string(path).await else {
            return Vec::new();
        };
        let pairs = saved_slots(&raw, &self.slots, &self.reserved());
        self.restore(&pairs).await
    }

    /// The start's line for the slots a restore opened again, in the order
    /// they opened, as the Bun server prints it:
    /// `previews: 7860 → 3000, 7861 → 4378 open again`.
    pub(crate) async fn reopened_line(&self, opened: &[u16]) -> String {
        let assignment = self.assignment.lock().await;
        let pairs: Vec<String> = opened
            .iter()
            .filter_map(|slot| {
                let port = assignment.map.get(slot)?;
                Some(format!("{slot} → {port}"))
            })
            .collect();
        format!("previews: {} open again", pairs.join(", "))
    }

    pub(crate) async fn stop(&self) {
        let listeners = {
            let mut listeners = self.listeners.lock().await;
            listeners
                .drain()
                .map(|(_, listener)| listener)
                .collect::<Vec<_>>()
        };
        for listener in &listeners {
            listener.cancel.cancel();
        }
        for listener in listeners {
            // Axum's graceful server waits for upgraded WebSockets forever;
            // Bun's `server.stop(true)` closes those connections on shutdown.
            listener.task.abort();
            let _ = listener.task.await;
        }
        let mut assignment = self.assignment.lock().await;
        assignment.map.clear();
        assignment.used.clear();
        assignment.hosts.clear();
    }

    async fn assigned(&self) -> Vec<SlotPair> {
        let assignment = self.assignment.lock().await;
        assignment
            .used
            .iter()
            .filter_map(|slot| {
                assignment
                    .map
                    .get(slot)
                    .copied()
                    .map(|port| SlotPair { slot: *slot, port })
            })
            .collect()
    }

    async fn ensure_listener(self: &Arc<Self>, slot: u16) -> bool {
        let mut listeners = self.listeners.lock().await;
        if listeners.contains_key(&slot) {
            return true;
        }
        let bind = self
            .config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .bind
            .clone();
        let listener = match TcpListener::bind((bind.as_str(), slot)).await {
            Ok(listener) => listener,
            Err(error) => {
                eprintln!("preview port {slot}: {error}");
                return false;
            }
        };
        let cancel = CancellationToken::new();
        let shutdown = cancel.clone();
        let state = SlotState {
            proxy: Arc::clone(self),
            slot,
        };
        let task = tokio::spawn(async move {
            let router = Router::new()
                .fallback(any(slot_request))
                .with_state(Arc::new(state));
            let result = axum::serve(listener, router)
                .with_graceful_shutdown(shutdown.cancelled_owned())
                .await;
            if let Err(error) = result {
                eprintln!("preview port {slot}: {error}");
            }
        });
        listeners.insert(slot, SlotListener { cancel, task });
        true
    }

    async fn current_host(&self, port: u16) -> String {
        self.assignment
            .lock()
            .await
            .hosts
            .get(&port)
            .cloned()
            .unwrap_or_else(|| "127.0.0.1".into())
    }

    async fn remember_host(&self, port: u16, host: &str) {
        self.assignment
            .lock()
            .await
            .hosts
            .insert(port, host.to_owned());
    }

    async fn persist_current(&self) {
        let Some(path) = self
            .persist_path
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        else {
            return;
        };
        let _guard = self.persist_lock.lock().await;
        let pairs = self.assigned().await;
        let body = match serde_json::to_string_pretty(&json!({ "previews": pairs })) {
            Ok(body) => format!("{body}\n"),
            Err(error) => {
                eprintln!("previews: {path:?} not written: {error}");
                return;
            }
        };
        if let Err(error) =
            tokio::fs::create_dir_all(path.parent().unwrap_or_else(|| std::path::Path::new(".")))
                .await
        {
            eprintln!("previews: {path:?} not written: {error}");
            return;
        }
        let n = self.temp_counter.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_file_name(format!(
            "{}.{}.{}.tmp",
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("previews.json"),
            std::process::id(),
            n
        ));
        let mut options = tokio::fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        options.mode(0o600);
        let write = async {
            use tokio::io::AsyncWriteExt;
            let mut file = options.open(&tmp).await?;
            file.write_all(body.as_bytes()).await?;
            file.sync_all().await?;
            tokio::fs::rename(&tmp, &path).await
        }
        .await;
        if let Err(error) = write {
            let _ = tokio::fs::remove_file(&tmp).await;
            eprintln!("previews: {path:?} not written: {error}");
        }
    }

    async fn handle(self: &Arc<Self>, slot: u16, req: Request) -> Response {
        let hostname = request_hostname(req.headers());
        let public = self
            .public
            .as_deref()
            .map(|template| public_preview_origin(template, slot));
        let on_public = public.as_deref().is_some_and(|origin| {
            public_hostname(origin).is_some_and(|expected| expected.eq_ignore_ascii_case(&hostname))
        });
        let open = self.config.read().unwrap_or_else(|e| e.into_inner()).open;
        if !on_public && !preview_host_ok(&hostname, open) {
            return Response::new(Body::from("Foreign host")).with_status(StatusCode::FORBIDDEN);
        }
        if req.uri().path() == PICK_PATH {
            return picker_script();
        }
        let port = {
            let assignment = self.assignment.lock().await;
            assignment.map.get(&slot).copied()
        };
        let Some(port) = port else {
            return Response::new(Body::from(
                "Nothing is previewed on this port; pick a port in canopy's panel.",
            ))
            .with_status(StatusCode::NOT_FOUND);
        };
        let preview_origin = public.unwrap_or_else(|| request_origin(&hostname, slot));
        let host = self.current_host(port).await;
        let target = format!("http://{host}:{port}");
        let path = req
            .uri()
            .path_and_query()
            .map_or("/", |path| path.as_str())
            .to_owned();
        let is_websocket = req
            .headers()
            .get(header::UPGRADE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.eq_ignore_ascii_case("websocket"));
        if is_websocket {
            let headers = req.headers().clone();
            let mut upstream = upstream_headers(&headers, &preview_origin, &target);
            upstream.remove("sec-websocket-protocol");
            return self
                .websocket(
                    req,
                    WsContext {
                        url: format!("ws://{host}:{port}{path}"),
                        protocols: websocket_protocols(&headers),
                        headers: upstream,
                    },
                )
                .await;
        }
        self.http(req, port, host, target, preview_origin, path)
            .await
    }

    async fn http(
        self: &Arc<Self>,
        req: Request,
        port: u16,
        host: String,
        target: String,
        preview_origin: String,
        path: String,
    ) -> Response {
        let method = req.method().clone();
        let headers = req.headers().clone();
        let body = (!matches!(method, Method::GET | Method::HEAD)).then(|| req.into_body());
        let first_url = format!("{target}{path}");
        let mut response = self
            .fetch(&method, &headers, body, &preview_origin, &first_url)
            .await;
        if response.is_err() && matches!(method, Method::GET | Method::HEAD) {
            let other = if host == "127.0.0.1" {
                "[::1]"
            } else {
                "127.0.0.1"
            };
            let alt = format!("http://{other}:{port}{path}");
            response = self
                .fetch(&method, &headers, None, &preview_origin, &alt)
                .await;
            if response.is_ok() {
                self.remember_host(port, other).await;
            }
        } else if response.is_ok() {
            self.remember_host(port, &host).await;
        }
        let Ok(response) = response else {
            return down(port);
        };
        let status = response.status();
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let downstream = downstream_headers(response.headers(), port, &preview_origin);
        let inject = injectable(
            method.as_str(),
            status.as_u16(),
            content_type.as_deref(),
            headers
                .get("sec-fetch-dest")
                .and_then(|value| value.to_str().ok()),
        );
        if !inject {
            let stream = futures_util::stream::try_unfold(response, |mut response| async move {
                let next = response.chunk().await?;
                Ok::<_, reqwest::Error>(next.map(|chunk| (chunk, response)))
            });
            return response_with_body(status, downstream, Body::from_stream(stream));
        }
        let bytes = match response.bytes().await {
            Ok(bytes) => bytes,
            Err(_) => return down(port),
        };
        let mut headers_out = downstream;
        let body = inject_picker(bytes.as_ref()).unwrap_or_else(|| bytes.to_vec());
        headers_out.remove(header::CONTENT_LENGTH);
        response_with_headers(status, headers_out, body)
    }

    async fn fetch(
        &self,
        method: &Method,
        headers: &HeaderMap,
        body: Option<Body>,
        preview_origin: &str,
        url: &str,
    ) -> Result<reqwest::Response, reqwest::Error> {
        let method =
            reqwest::Method::from_bytes(method.as_str().as_bytes()).unwrap_or(reqwest::Method::GET);
        let mut request = preview_client().request(method, url);
        request = request.headers(reqwest_headers(upstream_headers(
            headers,
            preview_origin,
            url,
        )));
        if let Some(body) = body {
            request = request.body(reqwest::Body::wrap(SyncRequestBody::new(body)));
        }
        request.send().await
    }

    async fn websocket(self: &Arc<Self>, req: Request, context: WsContext) -> Response {
        let protocols = context.protocols.clone();
        let Ok(upgrade) = WebSocketUpgrade::from_request(req, &()).await else {
            return Response::new(Body::from("a websocket is expected here"))
                .with_status(StatusCode::UPGRADE_REQUIRED);
        };
        upgrade
            .protocols(protocols)
            .on_upgrade(|socket| async move { bridge_websocket(socket, context).await })
    }
}

async fn slot_request(State(state): State<Arc<SlotState>>, req: Request) -> Response {
    state.proxy.handle(state.slot, req).await
}

fn preview_client() -> &'static Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
        Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| Client::new())
    })
}

fn reqwest_headers(headers: HeaderMap) -> reqwest::header::HeaderMap {
    let mut out = reqwest::header::HeaderMap::new();
    for (name, value) in headers {
        if let Some(name) = name
            && let (Ok(name), Ok(value)) = (
                reqwest::header::HeaderName::from_bytes(name.as_str().as_bytes()),
                reqwest::header::HeaderValue::from_bytes(value.as_bytes()),
            )
        {
            out.append(name, value);
        }
    }
    out
}

fn request_hostname(headers: &HeaderMap) -> String {
    let value = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("localhost");
    if value.starts_with('[') {
        value
            .split(']')
            .next()
            .map(|part| format!("{part}]"))
            .unwrap_or_else(|| value.to_ascii_lowercase())
    } else {
        value
            .split(':')
            .next()
            .unwrap_or(value)
            .to_ascii_lowercase()
    }
}

fn request_origin(hostname: &str, slot: u16) -> String {
    format!("http://{hostname}:{slot}")
}

fn public_hostname(origin: &str) -> Option<String> {
    let authority = origin.strip_prefix("https://")?.split('/').next()?;
    Some(
        authority
            .split('@')
            .next_back()?
            .split(':')
            .next()
            .unwrap_or(authority)
            .to_owned(),
    )
}

fn preview_host_ok(hostname: &str, open: bool) -> bool {
    if matches!(hostname, "localhost" | "127.0.0.1" | "[::1]" | "::1") {
        return true;
    }
    open && canopy_auth::tailnet_host(hostname)
}

fn picker_script() -> Response {
    response_with_headers(
        StatusCode::OK,
        HeaderMap::from_iter([
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/javascript; charset=utf-8"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
            (
                "x-content-type-options".parse().unwrap(),
                HeaderValue::from_static("nosniff"),
            ),
        ]),
        PICK_SCRIPT.as_bytes().to_vec(),
    )
}

fn response_with_headers(status: StatusCode, headers: HeaderMap, body: Vec<u8>) -> Response {
    response_with_body(status, headers, Body::from(body))
}

fn response_with_body(status: StatusCode, headers: HeaderMap, body: Body) -> Response {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

fn upstream_headers(headers: &HeaderMap, preview_origin: &str, target: &str) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, value) in headers {
        if HOP
            .iter()
            .any(|hop| name.as_str().eq_ignore_ascii_case(hop))
            || matches!(
                name.as_str().to_ascii_lowercase().as_str(),
                "sec-websocket-key" | "sec-websocket-version" | "sec-websocket-extensions"
            )
        {
            continue;
        }
        out.append(name.clone(), value.clone());
    }
    if let Some(host) = target_host(target)
        && let Ok(value) = HeaderValue::from_str(&host)
    {
        out.insert(header::HOST, value);
    }
    let target_origin = target_origin(target);
    if out.get(header::ORIGIN).and_then(|v| v.to_str().ok()) == Some(preview_origin)
        && let Ok(value) = HeaderValue::from_str(&target_origin)
    {
        out.insert(header::ORIGIN, value);
    }
    if let Some(referer) = out.get(header::REFERER).and_then(|v| v.to_str().ok())
        && (referer == preview_origin || referer.starts_with(&format!("{preview_origin}/")))
        && let Ok(value) = HeaderValue::from_str(&format!(
            "{target_origin}{}",
            &referer[preview_origin.len()..]
        ))
    {
        out.insert(header::REFERER, value);
    }
    out.insert(
        header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    out
}

fn target_host(target: &str) -> Option<String> {
    let authority = target.split("//").nth(1)?.split('/').next()?;
    let host = authority.split('@').next_back()?;
    let (host, port) = if host.starts_with('[') {
        let close = host.find(']')?;
        (&host[..=close], &host[close + 1..])
    } else {
        host.rsplit_once(':')?
    };
    Some(format!(
        "{}:{}",
        if host == "127.0.0.1" || host == "[::1]" {
            "localhost"
        } else {
            host
        },
        port.trim_start_matches(':')
    ))
}

fn target_origin(target: &str) -> String {
    let scheme = target
        .split_once("://")
        .map_or("http", |(scheme, _)| scheme);
    format!("{scheme}://{}", target_host(target).unwrap_or_default())
}

fn downstream_headers(
    headers: &reqwest::header::HeaderMap,
    port: u16,
    preview_origin: &str,
) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, value) in headers {
        let key = name.as_str();
        if HOP.iter().any(|hop| key.eq_ignore_ascii_case(hop))
            || key.eq_ignore_ascii_case("x-frame-options")
            || key.eq_ignore_ascii_case("content-encoding")
            || key.eq_ignore_ascii_case("set-cookie")
        {
            continue;
        }
        out.append(name.clone(), value.clone());
    }
    // `HeaderMap` preserves repeated Set-Cookie values, but unlike the
    // browser Headers API it also yields them in the normal iteration above.
    // Copy them explicitly so they are not folded or dropped while the other
    // response headers are projected.
    for value in headers.get_all(reqwest::header::SET_COOKIE).iter() {
        if let Ok(value) = HeaderValue::from_bytes(value.as_bytes()) {
            out.append(header::SET_COOKIE, value);
        }
    }
    if let Some(location) = out.get(header::LOCATION).and_then(|v| v.to_str().ok())
        && let Some(next) = rewrite_location(location, port, preview_origin)
        && let Ok(value) = HeaderValue::from_str(&next)
    {
        out.insert(header::LOCATION, value);
    }
    if let Some(csp) = out
        .get(header::CONTENT_SECURITY_POLICY)
        .and_then(|v| v.to_str().ok())
    {
        match drop_frame_ancestors(csp) {
            Some(next) => {
                if let Ok(value) = HeaderValue::from_str(&next) {
                    out.insert(header::CONTENT_SECURITY_POLICY, value);
                }
            }
            None => {
                out.remove(header::CONTENT_SECURITY_POLICY);
            }
        }
    }
    out
}

fn rewrite_location(location: &str, port: u16, preview_origin: &str) -> Option<String> {
    let (scheme, rest) = location.split_once("://")?;
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return None;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let (host, raw_port) = if authority.starts_with('[') {
        let close = authority.find(']')?;
        (
            &authority[..=close],
            authority.get(close + 1..)?.strip_prefix(':')?,
        )
    } else {
        authority.rsplit_once(':')?
    };
    if !matches!(
        host.to_ascii_lowercase().as_str(),
        "localhost" | "127.0.0.1" | "0.0.0.0" | "[::1]"
    ) || raw_port.parse::<u16>().ok()? != port
    {
        return None;
    }
    let suffix = &rest[end..];
    Some(format!(
        "{preview_origin}{}",
        if suffix.is_empty() { "/" } else { suffix }
    ))
}

fn drop_frame_ancestors(csp: &str) -> Option<String> {
    let kept: Vec<&str> = csp
        .split(';')
        .map(str::trim)
        .filter(|directive| !directive.is_empty() && !is_frame_ancestors(directive))
        .collect();
    (!kept.is_empty()).then(|| kept.join("; "))
}

fn injectable(method: &str, status: u16, content_type: Option<&str>, dest: Option<&str>) -> bool {
    if method != "GET" || status != 200 {
        return false;
    }
    let Some(content_type) = content_type else {
        return false;
    };
    let content_type = content_type.trim_start();
    if !content_type
        .get(.."text/html".len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("text/html"))
        || content_type.get("text/html".len()..).is_some_and(|tail| {
            tail.as_bytes()
                .first()
                .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
        })
    {
        return false;
    }
    dest.is_none_or(|dest| dest.is_empty() || dest == "document" || dest == "iframe")
}

fn is_frame_ancestors(directive: &str) -> bool {
    directive
        .get(.."frame-ancestors".len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("frame-ancestors"))
        && directive
            .get("frame-ancestors".len()..)
            .is_none_or(|tail| tail.is_empty() || tail.starts_with(char::is_whitespace))
}

fn inject_picker(body: &[u8]) -> Option<Vec<u8>> {
    let mut text = String::from_utf8(body.to_vec()).ok()?;
    let at = ascii_find(&text, "</head>")
        .or_else(|| ascii_find(&text, "</body>"))
        .unwrap_or(text.len());
    text.insert_str(at, PICK_TAG);
    Some(text.into_bytes())
}

fn ascii_find(text: &str, needle: &str) -> Option<usize> {
    text.as_bytes()
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

fn websocket_protocols(headers: &HeaderMap) -> Vec<String> {
    headers
        .get("sec-websocket-protocol")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .collect()
}

async fn bridge_websocket(client: WebSocket, context: WsContext) {
    let mut request = match context.url.clone().into_client_request() {
        Ok(request) => request,
        Err(_) => {
            let mut client = client;
            let _ = client
                .send(Message::Close(Some(CloseFrame {
                    code: 1011,
                    reason: "the dev server's socket would not open".into(),
                })))
                .await;
            return;
        }
    };
    for (name, value) in context.headers {
        if let Some(name) = name {
            // `IntoClientRequest` already supplies a Host header from the
            // websocket URL.  Replace it with the rewritten preview header;
            // sending two Host fields makes the loopback server reject the
            // handshake before it reaches the dev socket.
            request.headers_mut().insert(name, value);
        }
    }
    if !context.protocols.is_empty()
        && let Ok(value) = HeaderValue::from_str(&context.protocols.join(", "))
    {
        request
            .headers_mut()
            .insert("sec-websocket-protocol", value);
    }
    let (mut client_tx, mut client_rx) = client.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<UpMessage>();
    let mut reader = tokio::spawn(async move {
        while let Some(Ok(message)) = client_rx.next().await {
            let close = matches!(&message, Message::Close(_));
            let Some(outgoing) = websocket_to_upstream(message) else {
                break;
            };
            if out_tx.send(outgoing).is_err() || close {
                break;
            }
        }
    });
    let mut bridge = tokio::spawn(async move {
        let connected = tokio::time::timeout(
            Duration::from_secs(5),
            tokio_tungstenite::connect_async(request),
        )
        .await;
        let Ok(Ok((upstream, _))) = connected else {
            let _ = client_tx
                .send(Message::Close(Some(CloseFrame {
                    code: 1011,
                    reason: "the dev server's socket would not open".into(),
                })))
                .await;
            return;
        };
        let (mut upstream_tx, mut upstream_rx) = upstream.split();
        loop {
            tokio::select! {
                message = out_rx.recv() => {
                    let Some(message) = message else { break };
                    let close = matches!(&message, UpMessage::Close(_));
                    if upstream_tx.send(message).await.is_err() || close { break; }
                }
                message = upstream_rx.next() => {
                    let Some(message) = message else { break };
                    let Ok(message) = message else {
                        let _ = client_tx.send(Message::Close(Some(CloseFrame {
                            code: 1011,
                            reason: "the dev server's socket failed".into(),
                        }))).await;
                        break;
                    };
                    let Some(incoming) = websocket_from_upstream(message) else { continue };
                    if matches!(incoming, Message::Close(_)) {
                        let _ = client_tx.send(incoming).await;
                        break;
                    }
                    if client_tx.send(incoming).await.is_err() { break; }
                }
            }
        }
    });
    tokio::select! {
        _ = &mut reader => {
            bridge.abort();
            let _ = bridge.await;
        }
        _ = &mut bridge => {
            reader.abort();
            let _ = reader.await;
        }
    }
}

fn websocket_to_upstream(message: Message) -> Option<UpMessage> {
    Some(match message {
        Message::Text(value) => UpMessage::Text(value.as_str().to_owned().into()),
        Message::Binary(value) => UpMessage::Binary(value),
        Message::Ping(value) => UpMessage::Ping(value),
        Message::Pong(value) => UpMessage::Pong(value),
        Message::Close(frame) => {
            UpMessage::Close(frame.map(|frame| tungstenite::protocol::CloseFrame {
                code: tungstenite::protocol::frame::coding::CloseCode::from(safe_code(frame.code)),
                reason: frame.reason.as_str().to_owned().into(),
            }))
        }
    })
}

fn websocket_from_upstream(message: UpMessage) -> Option<Message> {
    match message {
        UpMessage::Text(value) => Some(Message::text(value.as_str())),
        UpMessage::Binary(value) => Some(Message::binary(value)),
        UpMessage::Ping(value) => Some(Message::Ping(value)),
        UpMessage::Pong(value) => Some(Message::Pong(value)),
        UpMessage::Close(frame) => Some(Message::Close(frame.map(|frame| CloseFrame {
            code: safe_code(frame.code.into()),
            reason: frame.reason.to_string().into(),
        }))),
        UpMessage::Frame(_) => None,
    }
}

fn safe_code(code: u16) -> u16 {
    if code == 1000 || (3000..5000).contains(&code) {
        code
    } else {
        1000
    }
}

fn response_status(response: Response, status: StatusCode) -> Response {
    let mut response = response;
    *response.status_mut() = status;
    response
}

trait ResponseStatus {
    fn with_status(self, status: StatusCode) -> Response;
}

impl ResponseStatus for Response {
    fn with_status(self, status: StatusCode) -> Response {
        response_status(self, status)
    }
}

fn down(port: u16) -> Response {
    response_with_headers(
        StatusCode::BAD_GATEWAY,
        HeaderMap::from_iter([(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        )]),
        format!(
            "<!doctype html><meta charset=\"utf-8\"><meta http-equiv=\"refresh\" content=\"{DOWN_RETRY}\"><title>Nothing on {port}</title><body style=\"font:14px system-ui;padding:2rem;color:#888\">Nothing answers on port {port} on the backend yet. This page tries again every {DOWN_RETRY} seconds; start the dev server if it is not running.</body>"
        )
        .into_bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    static NEXT_TEST_SLOT: AtomicU64 = AtomicU64::new(40_000);

    async fn free_test_slot() -> u16 {
        loop {
            let slot = (NEXT_TEST_SLOT.fetch_add(1, Ordering::Relaxed) % 20_000 + 40_000) as u16;
            if let Ok(listener) = TcpListener::bind(("0.0.0.0", slot)).await {
                drop(listener);
                if let Ok(v4) = TcpListener::bind(("127.0.0.1", slot)).await {
                    drop(v4);
                    return slot;
                }
            }
        }
    }

    /// A proxy on one free slot, serving `port`. free_test_slot lets go of
    /// the slot before the proxy binds it, and another process can take it
    /// in between (on 2026-12-06 one did, with the Bun suite running beside
    /// cargo test), so a slot that will not bind is traded for the next.
    async fn one_slot_proxy(
        port: u16,
        persist: Option<&std::path::Path>,
    ) -> (Arc<PreviewProxy>, u16) {
        for _ in 0..20 {
            let slot = free_test_slot().await;
            if slot == port {
                continue;
            }
            let proxy = PreviewProxy::new(vec![slot], None);
            if let Some(dir) = persist {
                proxy.set_persist_path(dir.to_str().unwrap());
            }
            proxy.bound(1);
            proxy.configure("127.0.0.1", false);
            if proxy.serve(port).await == Some(slot) {
                return (proxy, slot);
            }
            proxy.stop().await;
        }
        panic!("no free preview slot would bind in 20 tries");
    }

    fn marker(bytes: &[u8], needle: &[u8]) -> Option<usize> {
        bytes
            .windows(needle.len())
            .position(|window| window == needle)
    }

    fn test_client() -> Client {
        // The crate deliberately uses reqwest's `rustls-no-provider` feature;
        // preview_client installs ring once before constructing the client.
        preview_client().clone()
    }

    fn request_body(bytes: &[u8]) -> Vec<u8> {
        let Some(header_end) = marker(bytes, b"\r\n\r\n") else {
            return Vec::new();
        };
        let head = String::from_utf8_lossy(&bytes[..header_end]).to_ascii_lowercase();
        let mut pos = header_end + 4;
        if head
            .lines()
            .any(|line| line == "transfer-encoding: chunked")
        {
            let mut body = Vec::new();
            while let Some(line_end) = marker(&bytes[pos..], b"\r\n") {
                let Ok(size) = usize::from_str_radix(
                    String::from_utf8_lossy(&bytes[pos..pos + line_end]).trim(),
                    16,
                ) else {
                    break;
                };
                pos += line_end + 2;
                if size == 0 || pos + size > bytes.len() {
                    break;
                }
                body.extend_from_slice(&bytes[pos..pos + size]);
                pos += size + 2;
            }
            return body;
        }
        let size = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok())
            .unwrap_or(0);
        bytes
            .get(pos..pos.saturating_add(size))
            .unwrap_or_default()
            .to_vec()
    }

    #[test]
    fn preview_host_policy_is_loopback_or_tailnet_when_open() {
        assert!(preview_host_ok("localhost", false));
        assert!(preview_host_ok("127.0.0.1", false));
        assert!(preview_host_ok("[::1]", false));
        assert!(!preview_host_ok("evil.example", true));
        assert!(preview_host_ok("100.64.0.1", true));
        assert!(!preview_host_ok("100.63.0.1", true));
    }

    #[test]
    fn headers_rewrite_redirect_csp_and_picker() {
        let mut headers = HeaderMap::new();
        headers.insert("x-frame-options", HeaderValue::from_static("DENY"));
        headers.insert(
            "content-security-policy",
            HeaderValue::from_static("default-src 'self'; frame-ancestors 'none'"),
        );
        headers.insert(
            "location",
            HeaderValue::from_static("http://localhost:4000/next"),
        );
        let mut response = reqwest::header::HeaderMap::new();
        for (name, value) in headers {
            if let Some(name) = name {
                response.insert(
                    reqwest::header::HeaderName::from_bytes(name.as_str().as_bytes()).unwrap(),
                    reqwest::header::HeaderValue::from_bytes(value.as_bytes()).unwrap(),
                );
            }
        }
        let out = downstream_headers(&response, 4000, "http://localhost:7860");
        assert!(!out.contains_key("x-frame-options"));
        assert_eq!(out[header::LOCATION], "http://localhost:7860/next");
        assert_eq!(out[header::CONTENT_SECURITY_POLICY], "default-src 'self'");
        assert_eq!(
            inject_picker(b"<html><head></head></html>").unwrap(),
            b"<html><head><script src=\"/__canopy/pick.js\"></script></head></html>"
        );
    }

    #[test]
    fn unsafe_target_ports_are_not_previewable() {
        assert_eq!(previewable(&json!(7860), &[7850, 7860]), None);
        assert_eq!(previewable(&json!(0), &[7850]), None);
        assert_eq!(previewable(&json!(4000), &[7850]), Some(4000));
    }

    #[tokio::test]
    async fn loopback_proxy_forwards_html_and_keeps_assignment() {
        let fake = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let fake_port = fake.local_addr().unwrap().port();
        let fake_task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = fake.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut request = [0_u8; 4096];
                    let n = stream.read(&mut request).await.unwrap_or(0);
                    let path = String::from_utf8_lossy(&request[..n])
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("/")
                        .to_owned();
                    let (head, body): (String, &[u8]) = match path.as_str() {
                        "/redirect" => (
                            format!(
                                "HTTP/1.1 302 Found\r\nLocation: http://localhost:{fake_port}/landed\r\nSet-Cookie: one=1; Path=/\r\nSet-Cookie: two=2; Path=/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            ),
                            b"",
                        ),
                        "/stream" => (
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_owned(),
                            b"chunk-a-chunk-b",
                        ),
                        _ => {
                            let body = b"<html><head></head><body>fixture</body></html>";
                            (
                                format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    body.len()
                                ),
                                body,
                            )
                        }
                    };
                    let _ = stream.write_all(head.as_bytes()).await;
                    if path == "/stream" {
                        let _ = stream.write_all(b"7\r\nchunk-a\r\n").await;
                        tokio::time::sleep(Duration::from_millis(10)).await;
                        let _ = stream.write_all(b"7\r\nchunk-b\r\n0\r\n\r\n").await;
                    } else {
                        let _ = stream.write_all(body).await;
                    }
                });
            }
        });
        let dir = tempdir().unwrap();
        let (proxy, slot) = one_slot_proxy(fake_port, Some(dir.path())).await;
        let client = test_client();
        let response = client
            .get(format!("http://127.0.0.1:{slot}/"))
            .header("host", format!("127.0.0.1:{slot}"))
            .header("sec-fetch-dest", "document")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.text().await.unwrap().contains(PICK_TAG));
        let picker = client
            .get(format!("http://127.0.0.1:{slot}{PICK_PATH}"))
            .header("host", format!("127.0.0.1:{slot}"))
            .send()
            .await
            .unwrap();
        assert_eq!(picker.status(), StatusCode::OK);
        assert_eq!(picker.text().await.unwrap(), PICK_SCRIPT);
        let redirect = client
            .get(format!("http://127.0.0.1:{slot}/redirect"))
            .header("host", format!("127.0.0.1:{slot}"))
            .send()
            .await
            .unwrap();
        assert_eq!(redirect.status(), StatusCode::FOUND);
        assert_eq!(
            redirect.headers()[header::LOCATION],
            format!("http://127.0.0.1:{slot}/landed")
        );
        let cookies: Vec<_> = redirect
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .collect();
        assert_eq!(cookies.len(), 2);
        assert_eq!(cookies[0], "one=1; Path=/");
        assert_eq!(cookies[1], "two=2; Path=/");
        let stream = client
            .get(format!("http://127.0.0.1:{slot}/stream"))
            .header("host", format!("127.0.0.1:{slot}"))
            .send()
            .await
            .unwrap();
        assert_eq!(stream.bytes().await.unwrap().as_ref(), b"chunk-achunk-b");
        let foreign = client
            .get(format!("http://127.0.0.1:{slot}/"))
            .header("host", format!("evil.example:{slot}"))
            .send()
            .await
            .unwrap();
        assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
        let saved = tokio::fs::read_to_string(dir.path().join("previews.json"))
            .await
            .unwrap();
        assert!(saved.contains(&format!("\"slot\": {slot}")));
        drop(client);
        proxy.stop().await;
        let restored = PreviewProxy::new(vec![slot], None);
        restored.set_persist_path(dir.path().to_str().unwrap());
        restored.bound(1);
        restored.configure("127.0.0.1", false);
        let mut opened = restored.restore_saved().await;
        for _ in 0..20 {
            if !opened.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
            opened = restored.restore_saved().await;
        }
        assert_eq!(opened, vec![slot]);
        assert_eq!(
            restored.reopened_line(&opened).await,
            format!("previews: {slot} → {fake_port} open again")
        );
        restored.stop().await;
        fake_task.abort();
        let _ = fake_task.await;
    }

    #[tokio::test]
    async fn loopback_proxy_forwards_websocket_protocol_and_frames() {
        let fake = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let fake_port = fake.local_addr().unwrap().port();
        let slots = vec![
            free_test_slot().await,
            free_test_slot().await,
            free_test_slot().await,
        ];
        assert!(!slots.contains(&fake_port));
        let fake_task = tokio::spawn(async move {
            let (stream, _) = fake.accept().await.unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            #[allow(clippy::result_large_err)]
            let mut socket = tokio_tungstenite::accept_hdr_async(
                stream,
                |request: &tungstenite::handshake::server::Request,
                 mut response: tungstenite::handshake::server::Response| {
                    if let Some(protocol) = request.headers().get("sec-websocket-protocol") {
                        response
                            .headers_mut()
                            .insert("sec-websocket-protocol", protocol.clone());
                    }
                    Ok(response)
                },
            )
            .await
            .unwrap();
            if let Some(Ok(message)) = socket.next().await {
                let _ = socket.send(message).await;
            }
        });
        let proxy = PreviewProxy::new(slots.clone(), None);
        proxy.bound(1);
        proxy.configure("127.0.0.1", false);
        let slot = proxy.serve(fake_port).await.expect("a free preview slot");
        assert!(slots.contains(&slot));
        let mut request = format!("ws://127.0.0.1:{slot}/socket")
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("host", format!("127.0.0.1:{slot}").parse().unwrap());
        request
            .headers_mut()
            .insert("sec-websocket-protocol", "fixture".parse().unwrap());
        let (mut client, response) = tokio_tungstenite::connect_async(request).await.unwrap();
        assert_eq!(
            response.headers().get("sec-websocket-protocol").unwrap(),
            "fixture"
        );
        client
            .send(tokio_tungstenite::tungstenite::Message::Text(
                "hello".into(),
            ))
            .await
            .unwrap();
        assert_eq!(
            client.next().await.unwrap().unwrap().into_text().unwrap(),
            "hello"
        );
        // Stop while both sides are still open: the slot task must tear down
        // the upgraded connection rather than waiting forever on it.
        proxy.stop().await;
        drop(client);
        let _ = fake_task.await;
    }

    #[tokio::test]
    async fn loopback_proxy_streams_request_and_response_bodies() {
        let fake = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let fake_port = fake.local_addr().unwrap().port();
        let fake_task = tokio::spawn(async move {
            let Ok((mut stream, _)) = fake.accept().await else {
                return;
            };
            let mut request = Vec::new();
            loop {
                let mut chunk = [0_u8; 4096];
                let n = stream.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..n]);
                let Some(header_end) = marker(&request, b"\r\n\r\n") else {
                    continue;
                };
                let head = String::from_utf8_lossy(&request[..header_end]).to_ascii_lowercase();
                let done = if head
                    .lines()
                    .any(|line| line == "transfer-encoding: chunked")
                {
                    marker(&request[header_end + 4..], b"0\r\n\r\n").is_some()
                } else {
                    let size = head
                        .lines()
                        .find_map(|line| {
                            line.strip_prefix("content-length:")?
                                .trim()
                                .parse::<usize>()
                                .ok()
                        })
                        .unwrap_or(0);
                    request.len() >= header_end + 4 + size
                };
                if done {
                    break;
                }
            }
            let body = request_body(&request);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(&body).await;
        });
        let (proxy, slot) = one_slot_proxy(fake_port, None).await;
        let incoming = Body::from_stream(futures_util::stream::iter([
            Ok::<_, std::io::Error>(axum::body::Bytes::from_static(b"chunk-one")),
            Ok::<_, std::io::Error>(axum::body::Bytes::from_static(b"-chunk-two")),
        ]));
        let request = Request::builder()
            .method(Method::POST)
            .uri("/echo")
            .header(header::HOST, format!("127.0.0.1:{slot}"))
            .body(incoming)
            .unwrap();
        let response = proxy.handle(slot, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), b"chunk-one-chunk-two");
        proxy.stop().await;
        let _ = fake_task.await;
    }

    #[tokio::test]
    async fn loopback_proxy_falls_back_to_ipv6_and_remembers_host() {
        let Ok(fake) = TcpListener::bind(("::1", 0)).await else {
            // Some CI hosts have IPv6 disabled; the production path remains
            // covered by the v4 listener tests above.
            return;
        };
        let fake_port = fake.local_addr().unwrap().port();
        let fake_task = tokio::spawn(async move {
            let Ok((mut stream, _)) = fake.accept().await else {
                return;
            };
            let mut request = [0_u8; 1024];
            let _ = stream.read(&mut request).await;
            let body = b"ipv6 fixture";
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(body).await;
        });
        let (proxy, slot) = one_slot_proxy(fake_port, None).await;
        let client = test_client();
        let response = client
            .get(format!("http://127.0.0.1:{slot}/"))
            .header("host", format!("127.0.0.1:{slot}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.text().await.unwrap(), "ipv6 fixture");
        assert_eq!(proxy.current_host(fake_port).await, "[::1]");
        proxy.stop().await;
        let _ = fake_task.await;
    }
}
