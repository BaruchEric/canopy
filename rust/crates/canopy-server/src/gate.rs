//! The check every request passes before a handler, in the order the Bun
//! server's `fetch` and `route` run it (src/server/index.ts): the preflight,
//! who is calling, the lane, the rights gate, team folder scope, then
//! the origin check and the route.

use crate::routes::BunJson;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderName, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use canopy_auth::{
    AuthPeople, Bypass, Caller, CallerBook, CallerGate, OriginPolicy, PREFLIGHT_HEADERS, Reply,
    Req, auth_route, caller_of, callers_mode_env, cors_headers, is_loopback,
    library_origin_allowed, loopback_auth_wanted_env, loopback_bypass, open_bind_env,
    parse_origins, return_leg,
};
use canopy_core::people::activity_words;
use futures_util::{StreamExt as _, stream};
use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;

use crate::people::People;

/// The largest body an auth route takes; they carry a label or a code.
const AUTH_BODY_MAX: usize = 64 * 1024;
const ACTIVITY_BODY_MAX: usize = 64 * 1024;

/// The small set of request fields `src/server/index.ts` uses when it names
/// the repo behind a write.  Query parameters are considered first, followed
/// by JSON fields in a body whose declared size is within the activity cap.
fn activity_refs(uri: &axum::http::Uri, body: &[u8]) -> Vec<String> {
    let mut refs = Vec::new();
    for key in ["id", "repo", "repoId"] {
        if let Some(value) = crate::routes::param(uri, key).filter(|value| !value.is_empty()) {
            refs.push(value);
        }
    }
    if !body.is_empty()
        && let Ok(value) = serde_json::from_slice::<serde_json::Value>(body)
        && let Some(object) = value.as_object()
    {
        for key in ["id", "repo", "repoId", "primary", "run"] {
            if let Some(value) = object.get(key).and_then(serde_json::Value::as_str)
                && !value.is_empty()
            {
                refs.push(value.to_string());
            }
        }
    }
    refs
}

/// Resolve the repo named by a write, first as a scanned repo and then as a
/// live run's repo, matching the Bun server's `repoNamed` helper.
async fn repo_named(
    state: &crate::app::AppState,
    uri: &axum::http::Uri,
    body: &[u8],
) -> Option<(String, String)> {
    let refs = activity_refs(uri, body);
    let result = state.result.read().await;
    for reference in &refs {
        if let Some(repo) = result.repos.iter().find(|repo| &repo.id == reference) {
            return Some((repo.id.clone(), repo.name.clone()));
        }
    }
    for reference in &refs {
        if let Some(run) = state.runs.runner.get(reference)
            && let Some(repo) = result.repos.iter().find(|repo| repo.id == run.repo_id)
        {
            return Some((repo.id.clone(), repo.name.clone()));
        }
    }
    None
}

/// Read a JSON body for `repo_named` and rebuild the request for the route.
/// Bun only clones a body after a positive, bounded content length; requests
/// without that declaration (or over the cap) are not prebuffered here, so the
/// handler retains its normal body limit.  A mismatched or failed stream is
/// replayed from the chunks already read rather than replaced with an empty
/// body.
async fn prepare_activity_body(req: Request) -> (Request, Option<Vec<u8>>) {
    let Some(length) = req
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|length| *length > 0 && *length <= ACTIVITY_BODY_MAX)
    else {
        return (req, None);
    };
    if !(req
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("json")))
    {
        return (req, None);
    }
    let (parts, body) = req.into_parts();
    let mut incoming = body.into_data_stream();
    let mut chunks = Vec::<Bytes>::new();
    let mut captured = Vec::with_capacity(length);
    while let Some(chunk) = incoming.next().await {
        match chunk {
            Ok(chunk) => {
                if captured.len().saturating_add(chunk.len()) > ACTIVITY_BODY_MAX {
                    chunks.push(chunk);
                    let replay = stream::iter(chunks.into_iter().map(Ok)).chain(incoming);
                    return (Request::from_parts(parts, Body::from_stream(replay)), None);
                }
                captured.extend_from_slice(&chunk);
                chunks.push(chunk);
            }
            Err(error) => {
                let replay = stream::iter(chunks.into_iter().map(Ok))
                    .chain(stream::iter(std::iter::once(Err(error))));
                return (Request::from_parts(parts, Body::from_stream(replay)), None);
            }
        }
    }
    let copy = captured.clone();
    (Request::from_parts(parts, Body::from(captured)), Some(copy))
}

pub struct Gatekeeper {
    pub gate: CallerGate,
    pub policy: OriginPolicy,
    pub beyond_loopback: bool,
    pub loopback_wanted: bool,
    /// the people the auth routes ask about; None on a backend that keeps none
    pub people: Option<Arc<People>>,
}

/// A request that came in on the coordinator's own listener
/// (`coordrunner.rs`), set by a layer outside this check: the hosts its
/// origin check lets through beside the page's. There the lane takes only
/// a coordinator's token and its routes, and no preflight or CORS header
/// is answered, as the Bun server's second listener calls `route` alone.
#[derive(Debug, Clone)]
pub struct OnLane(pub Vec<String>);

/// The caller the gate found and the mode it checked in, handed to the
/// routes behind it.
#[derive(Debug, Clone)]
pub struct GateCaller(pub Option<Caller>, pub canopy_auth::CallersMode);

/// A caller's role on the roster: the owner's for a token minted before the
/// roster existed, none for a person who is gone.
pub fn role_of(people: &People, caller: &Caller) -> Option<canopy_auth::people::Role> {
    let Some(user) = caller.user.as_deref() else {
        return Some(canopy_auth::people::Role::Owner);
    };
    people.file().person_of(Some(user)).map(|p| p.role)
}

/// The start every pairs frame has, so a stream knows one without parsing it.
pub const PAIRS_FRAME: &str = r#"{"type":"auth","pending":"#;

/// The frame `pairs_changed` sends: the pair requests waiting, as
/// `GET /api/auth` lists them. The event stream gives the whole list only to
/// a caller who may read it (`sees_pairs`).
pub fn pairs_frame(pending: &[canopy_auth::PendingPair]) -> String {
    format!(
        "{PAIRS_FRAME}{}}}",
        serde_json::to_string(pending).unwrap_or_else(|_| "[]".into())
    )
}

/// Whether a stream hears the pair requests themselves, as the Bun server's
/// `broadcastPairs` decided: a caller holding admin by its kind and its
/// person's role, or any stream that is not a scoped person's while the gate
/// does not enforce. The rest hear an empty list: a request names a device,
/// an address and its code, which a read token must not learn.
pub fn sees_pairs(
    people: &People,
    caller: Option<&Caller>,
    mode: canopy_auth::CallersMode,
    scoped: bool,
) -> bool {
    use canopy_auth::{Right, allows, role_allows};
    let admin = caller.is_some_and(|c| {
        allows(c.kind, Right::Admin)
            && role_of(people, c).is_some_and(|r| role_allows(r, Right::Admin))
    });
    let open = mode != canopy_auth::CallersMode::Enforce;
    (open && !scoped) || admin
}

impl Gatekeeper {
    pub fn with_roster(gate: CallerGate, people: Arc<People>) -> CallerGate {
        gate.with_role_of(Arc::new(move |caller| role_of(&people, caller)))
    }

    /// The gate as the environment sets it, over the book at `book`, with
    /// `on_pairs` told each time the pair requests waiting change.
    pub fn from_env(
        book: CallerBook,
        host: &str,
        people: Arc<People>,
        on_pairs: canopy_auth::gate::PairsHook,
    ) -> Gatekeeper {
        let open = open_bind_env() || !is_loopback(host);
        let policy = OriginPolicy {
            public_origin: std::env::var("CANOPY_PUBLIC_ORIGIN")
                .ok()
                .filter(|o| !o.is_empty()),
            open,
            origins: parse_origins(std::env::var("CANOPY_ORIGINS").ok().as_deref()),
            hosts: vec![],
        };
        let log: canopy_auth::gate::LogHook = Arc::new(|line: &str| eprintln!("{line}"));
        Gatekeeper {
            gate: Self::with_roster(
                CallerGate::new(Arc::new(book), callers_mode_env(), log).with_on_pairs(on_pairs),
                people.clone(),
            ),
            policy,
            beyond_loopback: open,
            loopback_wanted: loopback_auth_wanted_env(),
            people: Some(people),
        }
    }
}

/// A refusal or an answer of the gate or the auth routes, which callers.ts
/// gives through `Response.json`.
fn reply(r: Reply) -> Response {
    let status = StatusCode::from_u16(r.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, BunJson(r.body)).into_response()
}

fn foreign() -> Response {
    reply(Reply::json(403, json!({ "error": "Foreign origin" })))
}

fn add_headers(res: &mut Response, headers: &[(&str, String)]) {
    for (k, v) in headers {
        if let (Ok(name), Ok(value)) = (HeaderName::try_from(*k), HeaderValue::from_str(v)) {
            res.headers_mut().insert(name, value);
        }
    }
}

/// The request as canopy-auth reads it: Bun's `req.url` is
/// `http://<Host><target>`, and the headers come along.
fn auth_req(req: &Request) -> Option<Req> {
    let host = req
        .headers()
        .get("host")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("localhost");
    let target = req.uri().path_and_query().map_or("/", |p| p.as_str());
    let mut out = Req::from_target(req.method().as_str(), host, target).ok()?;
    for (k, v) in req.headers() {
        if let Ok(v) = v.to_str() {
            out = out.with_header(k.as_str(), v);
        }
    }
    Some(out)
}

pub async fn check(
    State((keeper, state)): State<(Arc<Gatekeeper>, Arc<crate::app::AppState>)>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
    next: Next,
) -> Response {
    let api = req.uri().path().starts_with("/api/");
    let lane = req.extensions().get::<OnLane>().cloned();
    let on_lane = lane.is_some();
    let origin = req
        .headers()
        .get("origin")
        .and_then(|o| o.to_str().ok())
        .map(String::from);
    let cors = if api && !on_lane {
        cors_headers(origin.as_deref(), &keeper.policy.origins)
    } else {
        None
    };
    // a preflight runs nothing, and only a listed origin gets one
    if req.method() == Method::OPTIONS && !on_lane {
        if !api {
            return StatusCode::METHOD_NOT_ALLOWED.into_response();
        }
        let Some(cors) = cors else { return foreign() };
        let mut res = StatusCode::NO_CONTENT.into_response();
        add_headers(&mut res, &cors);
        add_headers(
            &mut res,
            &PREFLIGHT_HEADERS
                .iter()
                .map(|(k, v)| (*k, v.to_string()))
                .collect::<Vec<_>>(),
        );
        return res;
    }
    let Some(areq) = auth_req(&req) else {
        return reply(Reply::json(
            400,
            json!({ "error": "a request canopy cannot read" }),
        ));
    };
    if areq.path() != req.uri().path() {
        return reply(Reply::json(
            400,
            json!({"error": "request path must be normalized"}),
        ));
    }
    let addr = peer.ip().to_string();
    let book = &keeper.gate.book;
    let mut caller = caller_of(book, &areq);
    if caller.is_none()
        && loopback_bypass(&Bypass {
            wanted: keeper.loopback_wanted,
            beyond_loopback: keeper.beyond_loopback,
            on_lane,
            upgrade: areq.header("upgrade").is_some(),
            sec_fetch_site: areq.header("sec-fetch-site").as_deref(),
            addr: &addr,
            hostname: areq.hostname(),
        })
    {
        caller = Some(book.local_caller());
    }
    if let Some(c) = &caller
        && c.kind == canopy_auth::CallerKind::Page
    {
        state.push.saw_page(crate::push::person_of(Some(c)));
    }
    if let Some(r) = keeper.gate.lane(&areq, caller.as_ref(), &addr, on_lane) {
        return reply(r);
    }
    if let Some(r) = keeper.gate.gate(&areq, caller.as_ref()) {
        return reply(r);
    }
    let path = areq.path().to_string();
    let method = if req.method() == Method::HEAD {
        "GET"
    } else {
        req.method().as_str()
    };
    let mut filter = None;
    let req = if let Some(ref caller) = caller
        && canopy_auth::needs(method, &path) != canopy_auth::Need::Open
        && let Some(view) = crate::scope::view(&state, caller).await
    {
        let rule = canopy_core::scope::scope_rule(method, &path);
        let filtered = rule == Some(canopy_core::scope::ScopeRule::Filter);
        let mut req = match crate::scope::authorize(&state, &view, caller, req, rule).await {
            Ok(req) => req,
            Err(why) => return crate::scope::refuse(why),
        };
        if filtered {
            // Axum would discard the GET body for HEAD before we can filter it.
            // Hyper suppresses transmission of the final body on a HEAD request.
            if req.method() == Method::HEAD && path != "/api/events" {
                *req.method_mut() = Method::GET;
            }
            filter = Some(view);
        }
        req
    } else {
        req
    };
    let allowed = match lane {
        Some(OnLane(hosts)) => library_origin_allowed(
            &return_leg(&areq),
            &OriginPolicy {
                hosts,
                ..keeper.policy.clone()
            },
        ),
        None => library_origin_allowed(&return_leg(&areq), &keeper.policy),
    };
    // The Library checks its own origin before starting Python. Its worker
    // routes do not use the coordinator's extra API host.
    if api && path != "/api/library" && !allowed {
        return foreign();
    }
    let did = activity_words(req.method().as_str(), &path);
    let activity_uri = req.uri().clone();
    let (mut req, activity_body) = if did.is_some() {
        prepare_activity_body(req).await
    } else {
        (req, None)
    };
    let named = if did.is_some() {
        repo_named(
            &state,
            &activity_uri,
            activity_body.as_deref().unwrap_or_default(),
        )
        .await
    } else {
        None
    };
    req.extensions_mut()
        .insert(GateCaller(caller.clone(), keeper.gate.mode));
    let who = crate::actor::Actor::from_caller(caller.as_ref());
    let activity_who = who.clone();
    let mut res = crate::actor::as_actor(who, async {
        if path == "/api/auth" || path.starts_with("/api/auth/") {
            let (parts, body) = req.into_parts();
            let Some(bytes) = crate::body::body_up_to(&parts.headers, body, AUTH_BODY_MAX).await
            else {
                return reply(Reply::json(
                    413,
                    json!({ "error": "that body is too large" }),
                ));
            };
            let people = keeper.people.as_deref().map(|p| p as &dyn AuthPeople);
            match auth_route(&keeper.gate, &areq, &bytes, caller.as_ref(), &addr, people) {
                Some(r) => {
                    let joined = path == "/api/auth/join" && r.status == 200;
                    let response = reply(r);
                    if joined {
                        crate::app::tell_people(&state, &state.presence.devices());
                    }
                    response
                }
                None => {
                    next.run(Request::from_parts(parts, Body::from(bytes)))
                        .await
                }
            }
        } else {
            next.run(req).await
        }
    })
    .await;
    if let Some(what) = did
        && res.status().is_success()
    {
        let repo = named
            .as_ref()
            .map(|(id, name)| (id.as_str(), name.as_str()));
        state.people.note(&activity_who, what, repo);
    }
    if let Some(view) = filter {
        res = crate::scope::cut(&path, &view, res).await;
    }
    if let Some(cors) = cors {
        add_headers(&mut res, &cors);
    }
    res
}

#[cfg(test)]
mod pairs_tests {
    use super::*;
    use canopy_auth::{CallerKind, CallersMode, PairKind, PendingPair};

    fn caller(kind: CallerKind, user: Option<&str>) -> Caller {
        Caller {
            id: "c".into(),
            kind,
            label: "l".into(),
            created: 0,
            used: 0,
            term: None,
            run: None,
            user: user.map(Into::into),
        }
    }

    #[test]
    fn the_pair_requests_reach_an_admin_and_an_open_gates_whole_backend_streams_alone() {
        let dir = tempfile::tempdir().unwrap();
        let roster = json!({
            "owner": { "name": "Eric" },
            "people": [
                { "id": "p-emmaemma", "name": "Emma", "role": "admin", "teams": [], "created": 1 },
                { "id": "p-guestgue", "name": "Guest", "role": "viewer", "teams": [], "created": 1 }
            ],
            "teams": [],
            "invites": []
        });
        std::fs::write(dir.path().join("people.json"), roster.to_string()).unwrap();
        let people = People::new(&dir.path().to_string_lossy());
        let owner = caller(CallerKind::Page, None);
        let admin = caller(CallerKind::Page, Some("p-emmaemma"));
        let viewer = caller(CallerKind::Page, Some("p-guestgue"));
        let gone = caller(CallerKind::Page, Some("p-goneaway"));
        let shell = caller(CallerKind::Shell, None);
        let enforce = CallersMode::Enforce;

        // enforced: admin by kind and by role, both
        assert!(sees_pairs(&people, Some(&owner), enforce, false));
        assert!(sees_pairs(&people, Some(&admin), enforce, false));
        assert!(sees_pairs(&people, Some(&admin), enforce, true));
        assert!(!sees_pairs(&people, Some(&viewer), enforce, false));
        assert!(!sees_pairs(&people, Some(&gone), enforce, false));
        assert!(!sees_pairs(&people, Some(&shell), enforce, false));
        assert!(!sees_pairs(&people, None, enforce, false));
        // not enforced: every stream but a scoped person's
        for mode in [CallersMode::Log, CallersMode::Off] {
            assert!(sees_pairs(&people, Some(&viewer), mode, false));
            assert!(sees_pairs(&people, None, mode, false));
            assert!(!sees_pairs(&people, Some(&viewer), mode, true));
        }

        let pair = PendingPair {
            id: "q1".into(),
            label: "phone".into(),
            addr: "100.64.0.9".into(),
            code: "ABCD-1234".into(),
            at: 5,
            kind: PairKind::Page,
        };
        let whole = pairs_frame(&[pair]);
        assert!(whole.starts_with(PAIRS_FRAME));
        let read: serde_json::Value = serde_json::from_str(&whole).unwrap();
        assert_eq!(read["type"], "auth");
        assert_eq!(read["pending"][0]["code"], "ABCD-1234");
        assert_eq!(pairs_frame(&[]), r#"{"type":"auth","pending":[]}"#);
    }
}
