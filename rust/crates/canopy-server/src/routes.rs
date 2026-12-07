//! First-load reads from `src/server/index.ts`. Configuration supplies the
//! backend and workspace lists, while connected browser streams supply the
//! devices. Feature modules own their live state, including launcher jobs,
//! helpers, runs, flows, shells and agent pulses.

use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get};
use axum::{Extension, Router};
use canopy_auth::is_loopback;
use canopy_core::backends::{config_self, normalize_backends, self_name};
use canopy_core::launch::normalize_launchers;
use canopy_core::mentions::FinderError;
use canopy_core::route::Routing;
use canopy_core::store::workspaces;
use canopy_core::types::{Repo, now_ms};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::Arc;

use crate::app::AppState;
use crate::gate::GateCaller;

/// The content type of Bun's `Response.json`. A route answers with it when
/// its TypeScript answers through `Response.json`: index.ts's `json()`
/// (every throw `handleApi` catches included), callers.ts, layouts.ts,
/// peers.ts, people.ts and scope.ts. A feature module that builds its own
/// `new Response(JSON.stringify(x), …)` says plain `application/json`,
/// which is what axum's `Json` sends, so its port keeps `Json`.
pub const BUN_JSON_TYPE: &str = "application/json;charset=utf-8";

/// `Response.json(body, { status })`: a JSON answer with the content type
/// Bun gives it, the value written as `JSON.stringify` would write it.
pub fn bun_json(status: StatusCode, body: Value) -> Response {
    (
        status,
        [(axum::http::header::CONTENT_TYPE, BUN_JSON_TYPE)],
        canopy_core::jsjson::stringify_compact(&body),
    )
        .into_response()
}

/// axum's `Json` with the content type of Bun's `Response.json`, for a
/// route whose TypeScript answers through it. It serializes as `Json`
/// does, so swapping one for the other changes only the header; use
/// `bun_json` for a value that must print as `JSON.stringify` prints it.
pub struct BunJson<T>(pub T);

impl<T: serde::Serialize> IntoResponse for BunJson<T> {
    fn into_response(self) -> Response {
        match serde_json::to_string(&self.0) {
            Ok(body) => ([(axum::http::header::CONTENT_TYPE, BUN_JSON_TYPE)], body).into_response(),
            Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        }
    }
}

/// Bun's `Request.json()` uses a distinct error for an empty body. Ordinary
/// syntax errors can contain an isolated UTF-16 unit, so encode them directly.
pub(crate) fn request_json_error(text: &str, empty: bool) -> Option<Response> {
    let status = StatusCode::INTERNAL_SERVER_ERROR;
    if empty {
        return Some(bun_json(
            status,
            json!({"error":"Unexpected end of JSON input"}),
        ));
    }
    let message = canopy_core::jsjson::syntax_error(text)?;
    let quoted = canopy_core::jsjson::quote_units(&message);
    Some(
        (
            status,
            [(axum::http::header::CONTENT_TYPE, BUN_JSON_TYPE)],
            format!("{{\"error\":{}}}", quoted.get()),
        )
            .into_response(),
    )
}

/// An API path this port does not answer yet. The Bun server's answer for
/// a path it has no route for comes from index.ts's `json()`, so this
/// carries its content type.
pub async fn not_ported(method: Method, uri: Uri) -> Response {
    let body = json!({ "error": format!("{method} {} is not in the Rust port yet", uri.path()) });
    (StatusCode::NOT_IMPLEMENTED, BunJson(body)).into_response()
}

/// The first value of a query parameter, decoded as `URLSearchParams` does.
pub(crate) fn param(uri: &Uri, key: &str) -> Option<String> {
    form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

/// Why `object_body` refused a body.
pub(crate) enum BodyRefusal {
    /// bad JSON, null or an array: the Bun server's 400 "malformed body"
    Malformed,
    /// JSON that JavaScript reads and serde cannot hold, which this port
    /// does not answer
    Unheld,
}

/// `objectBody()` (index.ts): `req.json().catch(() => null)` when it is an
/// object.
pub(crate) fn object_body(body: &[u8]) -> Result<serde_json::Map<String, Value>, BodyRefusal> {
    match canopy_core::jsjson::parse(&String::from_utf8_lossy(body)) {
        Err(canopy_core::jsjson::Unheld) => Err(BodyRefusal::Unheld),
        Ok(Some(Value::Object(m))) => Ok(m),
        _ => Err(BodyRefusal::Malformed),
    }
}

/// A GET handler, with every other method returning 404.
pub(crate) fn read<H, T>(h: H) -> MethodRouter<Arc<AppState>>
where
    H: axum::handler::Handler<T, Arc<AppState>>,
    T: 'static,
{
    get(h).fallback(not_found)
}

/// a config that will not read, as the Bun server's 500 says it
pub(crate) type Refusal = (StatusCode, BunJson<Value>);

pub(crate) async fn config(s: &AppState) -> Result<Value, Refusal> {
    (s.config)().map(|c| c.raw).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            BunJson(json!({ "error": e })),
        )
    })
}

/// `{ self, backends }`: this backend's name and the others the page may
/// talk to.
async fn backends(State(s): State<Arc<AppState>>) -> Result<BunJson<Value>, Refusal> {
    let raw = config(&s).await?;
    let me = self_name(config_self(&raw).as_deref(), &s.hostname);
    let list = normalize_backends(raw.get("backends").unwrap_or(&Value::Null));
    Ok(BunJson(json!({ "self": me, "backends": list })))
}

async fn workspaces_route(State(s): State<Arc<AppState>>) -> Result<BunJson<Value>, Refusal> {
    Ok(BunJson(Value::from(workspaces(&config(&s).await?))))
}

async fn launchers(State(s): State<Arc<AppState>>) -> Result<BunJson<Value>, Refusal> {
    let raw = config(&s).await?;
    Ok(BunJson(Value::Object(normalize_launchers(
        raw.get("launchers").unwrap_or(&Value::Null),
    ))))
}

async fn agents(State(s): State<Arc<AppState>>) -> Result<BunJson<Value>, Refusal> {
    Ok(BunJson(Routing::from_config(&config(&s).await?).routes()))
}

/// The empty list a backend that runs nothing answers.
async fn jobs(State(s): State<Arc<AppState>>) -> Response {
    bun_json(StatusCode::OK, Value::Array(s.launcher.jobs.list()))
}

/// `flows.hasEvaluator`: whether the flows have a gateway to ask, which
/// is whether a gateway key was set when the server started (`jev.rs`).
async fn verdict(State(s): State<Arc<AppState>>) -> Response {
    BunJson(json!({ "ready": s.flows.flows.has_evaluator() })).into_response()
}

/// Transcript activity for live registry agents on this backend.
async fn pulse(State(s): State<Arc<AppState>>) -> Response {
    bun_json(StatusCode::OK, json!({ "pulses": s.pulses.list() }))
}

/// Whether a folder lists an entry ending in `.json`: a record some keeper
/// of the Bun server's reads back at its start.
pub(crate) fn has_json(dir: &str) -> bool {
    std::fs::read_dir(dir).is_ok_and(|d| {
        d.flatten()
            .any(|e| e.file_name().to_string_lossy().ends_with(".json"))
    })
}

/// An otherwise unhandled API request (`index.ts`'s `json({ error: "not found" }, 404)`).
pub(crate) async fn not_found() -> Response {
    bun_json(StatusCode::NOT_FOUND, json!({ "error": "not found" }))
}

/// Feature-module 404 (`application/json`, without `;charset=utf-8`), matching
/// `branchtrees.ts`, `ranger.ts`, `sweep.ts`, and `work.ts`.
pub(crate) async fn plain_not_found() -> Response {
    (StatusCode::NOT_FOUND, axum::Json(json!({ "error": "not found" }))).into_response()
}

/// `clientKey`: an IPv4-mapped IPv6 address as the IPv4 it carries.
pub fn client_key(address: &str) -> String {
    let lower = address.to_ascii_lowercase();
    match lower.strip_prefix("::ffff:") {
        Some(v4) if v4.parse::<std::net::Ipv4Addr>().is_ok() => v4.to_string(),
        _ => address.to_string(),
    }
}

/// `isLoopbackHost` on the URL's hostname: localhost, [::1] or 127.x.
fn loopback_host(headers: &HeaderMap) -> bool {
    let host = headers
        .get("host")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("localhost");
    let name = if host.starts_with('[') {
        host.split(']')
            .next()
            .map(|h| format!("{h}]"))
            .unwrap_or_default()
    } else {
        host.split(':').next().unwrap_or("").to_ascii_lowercase()
    };
    name == "localhost"
        || name == "[::1]"
        || name.strip_prefix("127.").is_some_and(|r| {
            r.split('.').count() == 3
                && r.split('.')
                    .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        })
}

pub(crate) fn on_this_machine(key: &str, headers: &HeaderMap) -> bool {
    is_loopback(key) && loopback_host(headers)
}

/// Cached local simulators/emulators for a browser on this machine (`hostEmulators`
/// in `src/server/index.ts:691-700`), refreshed in the background after 60s.
fn host_emulators() -> Vec<canopy_core::emulators::Emulator> {
    struct Cache {
        list: Vec<canopy_core::emulators::Emulator>,
        at: i64,
        reading: bool,
    }
    static CACHE: std::sync::LazyLock<std::sync::Mutex<Cache>> = std::sync::LazyLock::new(|| {
        std::sync::Mutex::new(Cache {
            list: Vec::new(),
            at: 0,
            reading: false,
        })
    });
    let now = canopy_core::types::now_ms();
    let mut g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if !g.reading && now - g.at > 60_000 {
        g.reading = true;
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async {
                let list = canopy_core::emulatord::local_emulators(&canopy_core::desk::Here).await;
                let mut g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
                g.list = list;
                g.at = canopy_core::types::now_ms();
                g.reading = false;
            });
        } else {
            g.reading = false;
        }
    }
    g.list.clone()
}

/// What the backend knows of this browser (`clientInfo`): its address,
/// whether it is on this machine with a desktop, whether the address is
/// the container gateway every client arrives from, and local simulators.
async fn client(
    State(s): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> BunJson<Value> {
    let key = client_key(&peer.ip().to_string());
    let here = on_this_machine(&key, &headers);
    let local = here && crate::harnesses::host_openers();
    let shared = s.gateway.as_deref() == Some(key.as_str());
    let emulators = if local && std::env::var("NODE_ENV").as_deref() != Ok("test") {
        Some(host_emulators())
    } else {
        None
    };
    match emulators {
        Some(list) => BunJson(json!({
            "address": key,
            "local": local,
            "shared": shared,
            "emulators": list,
        })),
        None => BunJson(json!({ "address": key, "local": local, "shared": shared })),
    }
}

/// `GET /api/people`, for the caller the gate found.
async fn people(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
) -> BunJson<Value> {
    let caller = caller.and_then(|Extension(GateCaller(c, _))| c);
    let devices = s.presence.devices();
    BunJson(s.people.info(caller.as_ref(), &devices, now_ms() as f64))
}

/// `GET /api/devices`: the browsers on the event stream now.
async fn devices(State(s): State<Arc<AppState>>) -> BunJson<Value> {
    BunJson(Value::from(s.presence.devices()))
}

/// `POST /api/people/at`: the repos a browser has open.
async fn place(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    body: axum::body::Bytes,
) -> Response {
    let caller = caller.and_then(|Extension(GateCaller(c, _))| c);
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let devices = s.presence.devices();
    let r = s
        .people
        .at(caller.as_ref(), &body, &devices, now_ms() as f64);
    if r.publish {
        crate::app::tell_people(&s, &devices);
    }
    let status = StatusCode::from_u16(r.status).unwrap_or(StatusCode::OK);
    (status, BunJson(r.body)).into_response()
}

fn scope_refusal() -> Response {
    bun_json(
        StatusCode::FORBIDDEN,
        json!({
            "error": crate::people::SCOPE_OUTSIDE,
            "scoped": true,
        }),
    )
}

/// Find the repo named by `/api/repos/<action>?id=`. The TypeScript route
/// resolves the id before it considers the action, so an absent id is the
/// same unknown-repo 404 as any other missing card. A scoped caller must name
/// exactly one id and it must be under one of their team's folders.
pub(crate) async fn repo_of(
    s: &AppState,
    uri: &Uri,
    caller: Option<&Extension<GateCaller>>,
) -> Result<Repo, Box<Response>> {
    let ids: Vec<String> = form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
        .filter(|(key, _)| key == "id")
        .map(|(_, value)| value.into_owned())
        .collect();
    let user = caller
        .and_then(|Extension(GateCaller(caller, _))| caller.as_ref())
        .and_then(|c| c.user.as_deref());
    let folders = s.people.caller_folders(user).await;
    if folders.as_ref().is_some_and(|_| ids.len() != 1) {
        return Err(Box::new(scope_refusal()));
    }
    let id = ids.first().cloned().unwrap_or_default();
    let repo = s
        .result
        .read()
        .await
        .repos
        .iter()
        .find(|r| r.id == id)
        .cloned();
    if let Some(folders) = folders {
        let Some(repo) = repo.as_ref() else {
            return Err(Box::new(scope_refusal()));
        };
        if !crate::people::in_folders(&folders, &repo.path) {
            return Err(Box::new(scope_refusal()));
        }
    }
    repo.ok_or_else(|| {
        Box::new(bun_json(
            StatusCode::NOT_FOUND,
            json!({ "error": format!("unknown repo: {id}") }),
        ))
    })
}

/// Map the core finder refusal to the JSON error the Bun route sends.
pub(crate) fn finder_error(error: FinderError) -> Response {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    bun_json(status, json!({ "error": error.message }))
}

/// A forge-only card has no checkout on this backend. The shared repo
/// dispatcher rejects every repo action with this message before the action's
/// own lookup (archive/favorite/harness are the only marks that precede it).
pub(crate) fn forge_refusal(repo: &Repo, action: &str) -> Option<Response> {
    let forge = repo.forge.as_ref()?;
    let clone = forge.get("clonedAs").and_then(Value::as_str);
    let error = match clone {
        None => format!(
            "{} is only on the forge — clone it before {action}",
            repo.name
        ),
        Some(clone) => format!(
            "{} is the forge's copy — {action} belongs to the clone, {clone}",
            repo.name
        ),
    };
    Some(bun_json(StatusCode::BAD_REQUEST, json!({ "error": error })))
}

/// Push access on any of the configured remotes. GitHub identity and
/// permission results are cached for the lifetime of this server.
async fn access(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    method: Method,
    uri: Uri,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    if let Some(r) = forge_refusal(&repo, "access") {
        return r;
    }
    if method != Method::GET {
        return not_found().await;
    }
    bun_json(
        StatusCode::OK,
        json!({"access":s.access.push_access(&repo.path).await}),
    )
}

/// `GET /api/repos/resumable?id=`: local Claude Code and Codex conversations
/// started at this repo. A repo scanned over SSH has no local transcript
/// folders on this backend, so the Bun server answers an empty list.
async fn resumable(
    State(s): State<Arc<AppState>>,
    uri: Uri,
    caller: Option<Extension<GateCaller>>,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(repo) => repo,
        Err(response) => return *response,
    };
    if let Some(response) = forge_refusal(&repo, "resumable") {
        return response;
    }
    if repo.host.is_some() {
        return bun_json(StatusCode::OK, json!([]));
    }
    let sessions =
        canopy_core::sessions::agent_sessions(&repo.path, canopy_core::sessions::SESSION_LIMIT)
            .await;
    bun_json(
        StatusCode::OK,
        serde_json::to_value(sessions).unwrap_or(Value::Null),
    )
}

/// `GET /api/repos/mentions?id=`: the prompt box's slash commands and skills,
/// read by the core scanner from the repo and the agent homes. The core owns
/// local/SSH execution and FinderError's status words; unlike resumable
/// sessions, this route deliberately scans a remote repo over SSH as the
/// TypeScript route does.
async fn mentions(
    State(s): State<Arc<AppState>>,
    uri: Uri,
    caller: Option<Extension<GateCaller>>,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(repo) => repo,
        Err(response) => return *response,
    };
    if let Some(response) = forge_refusal(&repo, "mentions") {
        return response;
    }
    match canopy_core::mentions::list_mentions(&repo.path).await {
        Ok(words) => bun_json(
            StatusCode::OK,
            serde_json::to_value(words).unwrap_or(Value::Null),
        ),
        Err(error) => finder_error(error),
    }
}

async fn costs(State(s): State<Arc<AppState>>, uri: Uri) -> Response {
    let raw_days = param(&uri, "days");
    let parsed = raw_days
        .as_deref()
        .map(canopy_core::js::number_of)
        .unwrap_or(30.0);
    let floored = if parsed.is_finite() {
        parsed.floor()
    } else {
        0.0
    };
    let n = if floored == 0.0 || floored.is_nan() {
        30.0
    } else {
        floored
    };
    let days = n.clamp(1.0, 400.0) as usize;
    let since = canopy_core::costledger::since_days(days, canopy_core::types::now_ms() as f64);
    let costs_dir = canopy_core::pathx::join(&s.config_dir, "costs");
    let prices_file = canopy_core::pathx::join(&s.config_dir, "prices.json");
    let (rows, prices) = tokio::join!(
        canopy_core::costledger::read_costs_at(since, &costs_dir),
        canopy_core::costledger::load_prices_at(&prices_file),
    );
    let repos = s.result.read().await.repos.clone();
    let served = canopy_core::costledger::served_rows(&rows, prices.as_ref(), |p| {
        canopy_core::worktree::repo_at_path(&repos, p).map(|r| r.id.clone())
    });
    bun_json(
        StatusCode::OK,
        json!({
            "since": since,
            "rows": served,
            "priced": prices.is_some(),
        }),
    )
}

async fn hosts() -> Response {
    let list = tokio::task::spawn_blocking(|| {
        let home = std::env::var("HOME").unwrap_or_default();
        if home.is_empty() {
            return Vec::new();
        }
        let text = std::fs::read_to_string(canopy_core::pathx::join(&home, ".ssh/config"))
            .unwrap_or_default();
        canopy_core::host::parse_ssh_hosts(&text)
    })
    .await
    .unwrap_or_default();
    bun_json(StatusCode::OK, json!(list))
}

pub fn first_load() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/api/peers",
            axum::routing::get(crate::peers::get).fallback(not_found),
        )
        .route(
            "/api/peers/sync",
            axum::routing::post(crate::peers::sync).fallback(not_found),
        )
        .route(
            "/api/repos/peer",
            axum::routing::post(crate::peers::repo_peer).fallback(not_found),
        )
        .route(
            "/api/ports",
            get(crate::port_routes::get)
                .head(not_found)
                .fallback(not_found),
        )
        .route(
            "/api/preview",
            axum::routing::post(crate::port_routes::preview).fallback(not_found),
        )
        .route("/api/backends", read(backends))
        .route("/api/costs", read(costs))
        .route("/api/hosts", read(hosts))
        .route(
            "/api/workspaces",
            get(workspaces_route)
                .post(crate::workspaces::write)
                .delete(crate::workspaces::write)
                .patch(crate::workspaces::write)
                .fallback(not_found),
        )
        .route(
            "/api/workspaces/run",
            axum::routing::post(crate::workspaces::run).fallback(not_found),
        )
        .route("/api/launchers", read(launchers))
        .route("/api/repos/releases", read(crate::launcher::read))
        .route("/api/repos/pulls", read(crate::launcher::read))
        .route("/api/repos/builds", read(crate::launcher::read))
        .route(
            "/api/repos/floorplan",
            axum::routing::any(crate::floorplan::route),
        )
        .route(
            "/api/repos/archify",
            axum::routing::any(crate::archify::route),
        )
        .route(
            "/api/repos/diagnosis",
            axum::routing::any(crate::diagnosis::route),
        )
        .route(
            "/api/repos/understand",
            axum::routing::any(crate::understand::route),
        )
        .route(
            "/api/repos/install",
            axum::routing::post(crate::launcher::action).fallback(not_found),
        )
        .route(
            "/api/repos/build",
            axum::routing::post(crate::launcher::action).fallback(not_found),
        )
        .route(
            "/api/repos/launch",
            axum::routing::post(crate::launcher::action).fallback(not_found),
        )
        .route(
            "/api/repos/halt",
            axum::routing::post(crate::launcher::action).fallback(not_found),
        )
        .route(
            "/api/repos/uninstall",
            axum::routing::post(crate::launcher::action).fallback(not_found),
        )
        .route(
            "/api/repos/launcher",
            axum::routing::post(crate::launcher::write).fallback(not_found),
        )
        .route("/api/agents", read(agents))
        .route("/api/people", get(people).fallback(not_found))
        .route("/api/client", read(client))
        .route("/api/verdict", read(verdict))
        .route(
            "/api/awake",
            get(crate::awake::read)
                .post(crate::awake::write)
                .fallback(not_found),
        )
        .route("/api/registry", axum::routing::any(crate::registry::handle))
        .route("/api/agents/pulse", read(pulse))
        .route(
            "/api/jobs",
            get(jobs)
                .delete(crate::launcher::dismiss)
                .fallback(not_found),
        )
        .route(
            "/api/jobs/stop",
            axum::routing::post(crate::launcher::stop).fallback(not_found),
        )
        .route("/api/devices", read(devices))
        .route("/api/repos/access", axum::routing::any(access))
        .route("/api/repos/resumable", read(resumable))
        .route("/api/repos/mentions", read(mentions))
        .route(
            "/api/repos/archive",
            axum::routing::post(crate::repo_marks::write).fallback(not_found),
        )
        .route(
            "/api/repos/favorite",
            axum::routing::post(crate::repo_marks::write).fallback(not_found),
        )
        .route(
            "/api/repos/harness",
            axum::routing::post(crate::repo_marks::write).fallback(not_found),
        )
        .route("/api/repos/log", read(crate::git_reads::read))
        .route(
            "/api/repos/commit",
            get(crate::git_reads::read)
                .post(crate::repo_actions::post_commit)
                .fallback(not_found),
        )
        .route("/api/repos/elsewhere", read(crate::git_reads::read))
        .route("/api/repos/diff", read(crate::git_reads::read))
        .route("/api/repos/ls", read(crate::files::read))
        .route(
            "/api/repos/tasks/log",
            axum::routing::any(crate::task_logs::read),
        )
        .route("/api/repos/grep", axum::routing::any(crate::search::one))
        .route(
            "/api/grep",
            axum::routing::post(crate::search::many).fallback(not_found),
        )
        .route("/api/repos/dir", read(crate::files::read))
        .route("/api/repos/raw", read(crate::files::read))
        .route(
            "/api/people/at",
            axum::routing::post(place).fallback(not_found),
        )
        .merge(crate::browse::routes())
        .merge(crate::people::routes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{AppState, Setup};
    use crate::gated::Gates;
    use crate::people::People;
    use axum::body::to_bytes;
    use canopy_auth::rights::CallerKind;
    use canopy_auth::{Caller, CallersMode};
    use canopy_core::store::CanopyConfig;
    use serde_json::Value;
    use std::sync::Arc;

    #[test]
    fn a_mapped_address_is_the_ipv4_it_carries() {
        assert_eq!(client_key("::ffff:127.0.0.1"), "127.0.0.1");
        assert_eq!(client_key("::1"), "::1");
        assert_eq!(client_key("10.0.0.2"), "10.0.0.2");
    }

    #[test]
    fn a_loopback_host_is_localhost_ipv6_loopback_or_127() {
        let h = |v: &str| {
            let mut m = HeaderMap::new();
            m.insert("host", v.parse().unwrap());
            loopback_host(&m)
        };
        assert!(h("localhost:7850"));
        assert!(h("127.0.0.1:7850"));
        assert!(h("[::1]:7850"));
        assert!(!h("canopy.example.com"));
        assert!(!h("127.0.0:1"));
    }

    async fn scoped_state() -> (Arc<AppState>, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let repo_path = root.path().join("a/repo");
        std::fs::create_dir_all(repo_path.join(".git")).unwrap();
        let config_dir = root.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();
        let folder = root.path().join("a").to_string_lossy().into_owned();
        std::fs::write(
            config_dir.join("people.json"),
            json!({
                "teams": [{
                    "id": "t-aaaaaaaa",
                    "name": "Shop",
                    "folders": [folder],
                    "created": 1
                }],
                "people": [{
                    "id": "p-bbbbbbbb",
                    "name": "Ali",
                    "role": "member",
                    "teams": ["t-aaaaaaaa"],
                    "created": 1
                }]
            })
            .to_string(),
        )
        .unwrap();
        let root_string = root.path().to_string_lossy().into_owned();
        let config_string = config_dir.to_string_lossy().into_owned();
        let state = Arc::new(
            AppState::start(Setup {
                root: root_string,
                config_dir: config_string.clone(),
                about: json!({}),
                config: Box::new(|| Ok(CanopyConfig::default())),
                harnesses: Box::new(|| vec!["claude"]),
                people: Arc::new(People::new(&config_string)),
                gates: Gates {
                    tmux: false,
                    chan: false,
                    voice: false,
                    evaluator: false,
                },
            })
            .await
            .unwrap(),
        );
        let inside = Repo {
            id: "inside".into(),
            name: "inside".into(),
            path: repo_path.to_string_lossy().into_owned(),
            ..Repo::default()
        };
        let outside = Repo {
            id: "outside".into(),
            name: "outside".into(),
            path: root.path().join("elsewhere").to_string_lossy().into_owned(),
            ..Repo::default()
        };
        state.result.write().await.repos = vec![inside, outside];
        (state, root)
    }

    fn scoped_caller() -> Extension<GateCaller> {
        Extension(GateCaller(
            Some(Caller {
                id: "caller".into(),
                kind: CallerKind::Page,
                label: "test".into(),
                created: 0,
                used: 0,
                term: None,
                run: None,
                user: Some("p-bbbbbbbb".into()),
            }),
            CallersMode::Enforce,
        ))
    }

    async fn json_body(response: Response) -> Value {
        let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn scoped_repo_reads_require_one_repo_inside_teams_folder() {
        let (state, _root) = scoped_state().await;
        let caller = scoped_caller();
        let inside: Uri = "/api/repos/mentions?id=inside".parse().unwrap();
        assert_eq!(
            repo_of(&state, &inside, Some(&caller)).await.unwrap().id,
            "inside"
        );

        for query in ["", "?id=inside&id=inside", "?id=outside"] {
            let uri: Uri = format!("/api/repos/mentions{query}").parse().unwrap();
            let response = repo_of(&state, &uri, Some(&caller)).await.unwrap_err();
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{query}");
            let body = json_body(*response).await;
            assert_eq!(body["error"], crate::people::SCOPE_OUTSIDE);
            assert_eq!(body["scoped"], true);
        }

        let unknown: Uri = "/api/repos/mentions?id=missing".parse().unwrap();
        let response = repo_of(&state, &unknown, None).await.unwrap_err();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(json_body(*response).await["error"], "unknown repo: missing");
    }

    #[tokio::test]
    async fn resumable_route_keeps_bun_json_and_remote_and_forge_refusals() {
        let (state, _root) = scoped_state().await;
        let caller = scoped_caller();
        let uri: Uri = "/api/repos/resumable?id=inside".parse().unwrap();

        state.result.write().await.repos[0].host = Some("mini".into());
        let response = resumable(State(state.clone()), uri.clone(), Some(caller.clone())).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get("content-type").unwrap(),
            "application/json;charset=utf-8"
        );
        assert_eq!(json_body(response).await, json!([]));

        state.result.write().await.repos[0].host = None;
        state.result.write().await.repos[0].forge = Some(json!({ "clonedAs": "clone" }));
        let response = resumable(State(state), uri, Some(caller)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            json_body(response).await["error"],
            "inside is the forge's copy — resumable belongs to the clone, clone"
        );
    }
}
