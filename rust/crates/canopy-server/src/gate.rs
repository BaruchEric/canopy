//! The check every request passes before a handler, in the order the Bun
//! server's `fetch` and `route` run it (src/server/index.ts): the preflight,
//! who is calling, the lane, the rights gate, team folder scope, then
//! the origin check and the route.

use axum::Json;
use axum::body::Body;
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
use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;

use crate::people::People;

/// The largest body an auth route takes; they carry a label or a code.
const AUTH_BODY_MAX: usize = 64 * 1024;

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

impl Gatekeeper {
    pub fn with_roster(gate: CallerGate, people: Arc<People>) -> CallerGate {
        gate.with_role_of(Arc::new(move |caller| {
            // Tokens minted before the roster existed belong to the owner.
            let Some(user) = caller.user.as_deref() else {
                return Some(canopy_auth::people::Role::Owner);
            };
            people.file().person_of(Some(user)).map(|p| p.role)
        }))
    }

    /// The gate as the environment sets it, over the book at `book`.
    pub fn from_env(book: CallerBook, host: &str, people: Arc<People>) -> Gatekeeper {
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
                CallerGate::new(Arc::new(book), callers_mode_env(), log),
                people.clone(),
            ),
            policy,
            beyond_loopback: open,
            loopback_wanted: loopback_auth_wanted_env(),
            people: Some(people),
        }
    }
}

fn reply(r: Reply) -> Response {
    let status = StatusCode::from_u16(r.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(r.body)).into_response()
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
    if api && !allowed {
        return foreign();
    }
    // an invite is spent by writing people.json, which this port does not do
    if path == "/api/auth/join" {
        return reply(Reply::json(
            501,
            json!({ "error": format!("{} {path} is not in the Rust port yet", req.method()) }),
        ));
    }
    let mut req = req;
    req.extensions_mut()
        .insert(GateCaller(caller.clone(), keeper.gate.mode));
    let who = crate::actor::Actor::from_caller(caller.as_ref());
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
                Some(r) => reply(r),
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
    if let Some(view) = filter {
        res = crate::scope::cut(&path, &view, res).await;
    }
    if let Some(cors) = cors {
        add_headers(&mut res, &cors);
    }
    res
}
