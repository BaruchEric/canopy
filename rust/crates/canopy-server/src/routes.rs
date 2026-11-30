//! The read routes the page calls on its first load (src/server/index.ts),
//! in three kinds. The config's own lists (backends, workspaces, launchers,
//! agent routing, kept shells, people) are read the way the Bun server
//! reads them; quick notes have a module of their own (`notes.rs`). The devices list and where each browser is come
//! from the pages' event streams, as they do there. The other live lists
//! (jobs, helpers, agent pulses) are state the Bun server holds for the
//! work it runs; this port runs none of those yet, so they answer what a
//! Bun server that runs nothing answers, and any other method on these
//! paths is 501. The runs are `runs.rs`'s, the flows and fleets
//! `flows.rs`'s, the shells and the kept shells `terms.rs`'s.

use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get};
use axum::{Extension, Json, Router};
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

/// An API path this port does not answer yet: say so plainly.
/// `Response.json(body, { status })`: a JSON answer with the content type
/// Bun gives it, `application/json;charset=utf-8`.
pub fn bun_json(status: StatusCode, body: Value) -> Response {
    (
        status,
        [(
            axum::http::header::CONTENT_TYPE,
            "application/json;charset=utf-8",
        )],
        body.to_string(),
    )
        .into_response()
}

pub async fn not_ported(method: Method, uri: Uri) -> Response {
    let body = json!({ "error": format!("{method} {} is not in the Rust port yet", uri.path()) });
    (StatusCode::NOT_IMPLEMENTED, Json(body)).into_response()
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

/// A GET handler, with every other method still the Bun server's.
pub(crate) fn read<H, T>(h: H) -> MethodRouter<Arc<AppState>>
where
    H: axum::handler::Handler<T, Arc<AppState>>,
    T: 'static,
{
    get(h).fallback(not_ported)
}

/// a config that will not read, as the Bun server's 500 says it
pub(crate) type Refusal = (StatusCode, Json<Value>);

pub(crate) async fn config(s: &AppState) -> Result<Value, Refusal> {
    (s.config)().map(|c| c.raw).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e })),
        )
    })
}

/// `{ self, backends }`: this backend's name and the others the page may
/// talk to.
async fn backends(State(s): State<Arc<AppState>>) -> Result<Json<Value>, Refusal> {
    let raw = config(&s).await?;
    let me = self_name(config_self(&raw).as_deref(), &s.hostname);
    let list = normalize_backends(raw.get("backends").unwrap_or(&Value::Null));
    Ok(Json(json!({ "self": me, "backends": list })))
}

async fn workspaces_route(State(s): State<Arc<AppState>>) -> Result<Json<Value>, Refusal> {
    Ok(Json(Value::from(workspaces(&config(&s).await?))))
}

async fn launchers(State(s): State<Arc<AppState>>) -> Result<Json<Value>, Refusal> {
    let raw = config(&s).await?;
    Ok(Json(Value::Object(normalize_launchers(
        raw.get("launchers").unwrap_or(&Value::Null),
    ))))
}

async fn agents(State(s): State<Arc<AppState>>) -> Result<Json<Value>, Refusal> {
    Ok(Json(Routing::from_config(&config(&s).await?).routes()))
}

/// The empty list a backend that runs nothing answers.
async fn none() -> Json<Value> {
    Json(json!([]))
}

/// `flows.hasEvaluator`: false without a gateway key. With one the Bun
/// server's flows can ask the evaluator, and this port runs no flows yet.
async fn verdict(State(s): State<Arc<AppState>>, method: Method, uri: Uri) -> Response {
    if s.gates.evaluator {
        return not_ported(method, uri).await;
    }
    Json(json!({ "ready": false })).into_response()
}

/// The agents' pulses read the broker's cards; without a broker there are
/// none, and with one this port does not read them yet.
async fn pulse(State(s): State<Arc<AppState>>, method: Method, uri: Uri) -> Response {
    if s.gates.chan {
        return not_ported(method, uri).await;
    }
    Json(json!({ "pulses": [] })).into_response()
}

/// Whether a folder lists an entry ending in `.json`: a record some keeper
/// of the Bun server's reads back at its start.
pub(crate) fn has_json(dir: &str) -> bool {
    std::fs::read_dir(dir).is_ok_and(|d| {
        d.flatten()
            .any(|e| e.file_name().to_string_lossy().ends_with(".json"))
    })
}

/// Any method but POST on a people path: the Bun server's 404.
async fn not_found() -> Response {
    (StatusCode::NOT_FOUND, Json(json!({ "error": "not found" }))).into_response()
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

/// What the backend knows of this browser (`clientInfo`): its address,
/// whether it is on this machine with a desktop, and whether the address is
/// the container gateway every client arrives from. The simulator list a
/// local browser gets is not ported yet.
async fn client(
    State(s): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Json<Value> {
    let key = client_key(&peer.ip().to_string());
    let here = is_loopback(&key) && loopback_host(&headers);
    let local = here && crate::harnesses::host_openers();
    let shared = s.gateway.as_deref() == Some(key.as_str());
    Json(json!({ "address": key, "local": local, "shared": shared }))
}

/// `GET /api/people`, for the caller the gate found.
async fn people(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
) -> Json<Value> {
    let caller = caller.and_then(|Extension(GateCaller(c, _))| c);
    let devices = s.presence.devices();
    Json(s.people.info(caller.as_ref(), &devices, now_ms() as f64))
}

/// `GET /api/devices`: the browsers on the event stream now.
async fn devices(State(s): State<Arc<AppState>>) -> Json<Value> {
    Json(Value::from(s.presence.devices()))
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
    (status, Json(r.body)).into_response()
}

/// `GET /api/peers` while peer sync is off: the config's peers and nothing
/// seen, since only a pass fills that in. With sync on or dry the Bun server
/// runs passes this port does not, so the route is not ported then.
async fn peers(State(s): State<Arc<AppState>>, method: Method, uri: Uri) -> Response {
    let raw = match config(&s).await {
        Ok(raw) => raw,
        Err(e) => return e.into_response(),
    };
    let sync = canopy_core::peers::peer_sync(&raw);
    if sync != "off" {
        return not_ported(method, uri).await;
    }
    let list = canopy_core::peers::normalize_peers(raw.get("peers").unwrap_or(&Value::Null));
    let body = json!({ "self": config_self(&raw), "peers": list, "seen": [], "sync": sync, "root": s.root });
    Json(body).into_response()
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
async fn repo_of(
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
fn finder_error(error: FinderError) -> Response {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    bun_json(status, json!({ "error": error.message }))
}

/// A forge-only card has no checkout on this backend. The shared repo
/// dispatcher rejects every repo action with this message before the action's
/// own lookup (archive/favorite/harness are the only marks that precede it).
fn forge_refusal(repo: &Repo, action: &str) -> Option<Response> {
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

pub fn first_load() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/peers", read(peers))
        .route("/api/backends", read(backends))
        .route("/api/workspaces", read(workspaces_route))
        .route("/api/launchers", read(launchers))
        .route("/api/agents", read(agents))
        .route("/api/people", read(people))
        .route("/api/client", read(client))
        .route("/api/verdict", read(verdict))
        .route("/api/agents/pulse", read(pulse))
        .route("/api/jobs", read(none))
        .route("/api/helpers", read(none))
        .route("/api/devices", read(devices))
        .route("/api/repos/resumable", read(resumable))
        .route("/api/repos/mentions", read(mentions))
        .route(
            "/api/people/at",
            axum::routing::post(place).fallback(not_found),
        )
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
