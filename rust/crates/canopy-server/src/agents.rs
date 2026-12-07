//! Agent routing writes, effective table resolution, and session activity
//! reads (`src/server/index.ts:6170-6229, 6749-6772`).

use axum::Extension;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::response::Response;
use axum::routing::{get, post};
use canopy_core::agent::{is_default_agent, normalize_agent};
use canopy_core::harness::is_harness;
use canopy_core::route::{
    AgentScope, Routing, effective_agents, is_agent_role, is_agent_scope_name, is_profile_name,
    normalize_pick, normalize_repo_agent, pick_refusal, repo_agent_refusal, resolve_agent,
};
use canopy_core::sessions::is_session_id;
use canopy_core::store::{
    set_agent_scope_at, set_profile_at, set_repo_agent_at, set_repo_all_at, set_role_at,
};
use serde_json::{Value, json};
use std::sync::Arc;

use crate::app::AppState;
use crate::gate::GateCaller;
use crate::routes::{BodyRefusal, bun_json, config, not_ported, object_body, param, repo_of};

fn err(status: StatusCode, msg: impl Into<String>) -> Response {
    bun_json(status, json!({ "error": msg.into() }))
}

/// Re-evaluate stage routing (whether any stage workflow targets Claude) after
/// an agent routing write, matching `state.refreshStageRouting()` in `index.ts`.
async fn refresh_stage_routing(s: &Arc<AppState>) {
    let state = s.clone();
    let _ = tokio::task::spawn_blocking(move || {
        if let Ok(cfg) = (state.config)() {
            state
                .stages
                .refresh_claude_stages(&state.root, &state.config_dir, &cfg.raw);
        }
    })
    .await;
    s.inc_keeper.inc.pump();
    let why = s.incubator.read().await.why();
    s.stages.tell_stages(s, why);
}

async fn finish_write(s: &Arc<AppState>, agents: Result<Value, String>) -> Response {
    let agents = match agents {
        Ok(v) => v,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    refresh_stage_routing(s).await;
    let _ = s
        .events
        .send(json!({ "type": "agents", "agents": &agents }).to_string());
    bun_json(StatusCode::OK, agents)
}

/// `POST /api/agents/profile`
async fn post_profile(State(s): State<Arc<AppState>>, body: Bytes) -> Response {
    let parsed: Option<Value> = serde_json::from_slice(&body).ok();
    let Some(b) = parsed.as_ref().and_then(Value::as_object) else {
        return err(
            StatusCode::BAD_REQUEST,
            "a profile is named by lowercase letters, digits, - and _, up to 32",
        );
    };
    let Some(name) = b.get("name").and_then(Value::as_str).filter(|n| is_profile_name(n)) else {
        return err(
            StatusCode::BAD_REQUEST,
            "a profile is named by lowercase letters, digits, - and _, up to 32",
        );
    };
    let raw_settings = b.get("settings");
    let settings = match raw_settings {
        Some(Value::Null) => None,
        Some(v) if v.is_object() => Some(normalize_agent(v)),
        _ => {
            return err(
                StatusCode::BAD_REQUEST,
                "settings, or null to delete the profile",
            );
        }
    };
    let dir = s.config_dir.clone();
    let name = name.to_string();
    let res = tokio::task::spawn_blocking(move || set_profile_at(&dir, &name, settings))
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r);
    finish_write(&s, res).await
}

/// `POST /api/agents/role`
async fn post_role(State(s): State<Arc<AppState>>, body: Bytes) -> Response {
    let parsed: Option<Value> = serde_json::from_slice(&body).ok();
    let Some(b) = parsed.as_ref().and_then(Value::as_object) else {
        return err(StatusCode::BAD_REQUEST, "unknown role");
    };
    let Some(role) = b.get("role").and_then(Value::as_str).filter(|r| is_agent_role(r)) else {
        return err(StatusCode::BAD_REQUEST, "unknown role");
    };
    let raw_pick = b.get("pick");
    let pick = match raw_pick {
        None | Some(Value::Null) => None,
        Some(v) => match normalize_pick(v) {
            Some(p) => Some(p),
            None => {
                return err(
                    StatusCode::BAD_REQUEST,
                    "a pick is a profile by name or settings of its own",
                );
            }
        },
    };
    if let Some(ref p) = pick
        && let Some(why) = pick_refusal(role, p)
    {
        return err(StatusCode::BAD_REQUEST, why);
    }
    let dir = s.config_dir.clone();
    let role = role.to_string();
    let res = tokio::task::spawn_blocking(move || set_role_at(&dir, &role, pick))
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r);
    finish_write(&s, res).await
}

/// `POST /api/agents/scope`
async fn post_scope(State(s): State<Arc<AppState>>, body: Bytes) -> Response {
    let b = match object_body(&body) {
        Ok(b) => b,
        Err(BodyRefusal::Malformed) => return err(StatusCode::BAD_REQUEST, "malformed body"),
        Err(BodyRefusal::Unheld) => {
            return err(
                StatusCode::NOT_IMPLEMENTED,
                "a body serde cannot hold is not in the Rust port yet",
            );
        }
    };
    let kind = b.get("kind").and_then(Value::as_str).unwrap_or("");
    let name = b.get("name").and_then(Value::as_str).unwrap_or("");
    if (kind != "workflow" && kind != "task") || !is_agent_scope_name(name) {
        return err(
            StatusCode::BAD_REQUEST,
            "a scope needs a workflow or task kind and a valid name",
        );
    }
    if kind == "task" && name != "ask" && name != "propose" {
        return err(StatusCode::BAD_REQUEST, "unknown agent task");
    }
    let pick = match b.get("pick") {
        Some(Value::Null) => None,
        Some(v) => match normalize_pick(v) {
            Some(p) => Some(p),
            None => {
                return err(
                    StatusCode::BAD_REQUEST,
                    "a pick is a profile by name or settings of its own; null inherits",
                );
            }
        },
        None => {
            return err(
                StatusCode::BAD_REQUEST,
                "a pick is a profile by name or settings of its own; null inherits",
            );
        }
    };
    let dir = s.config_dir.clone();
    let kind = kind.to_string();
    let name = name.to_string();
    let res = tokio::task::spawn_blocking(move || set_agent_scope_at(&dir, &kind, &name, pick))
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r);
    finish_write(&s, res).await
}

/// `GET /api/agents/resolve?id=&kind=&name=`
async fn get_resolve(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    let raw = match config(&s).await {
        Ok(raw) => raw,
        Err((status, crate::routes::BunJson(v))) => return bun_json(status, v),
    };
    let routing = Routing::from_config(&raw);
    let kind = param(&uri, "kind");
    let name = param(&uri, "name");
    if kind.is_some() || name.is_some() {
        let k = kind.as_deref().unwrap_or("");
        let n = name.as_deref().unwrap_or("");
        if (k != "workflow" && k != "task") || !is_agent_scope_name(n) {
            return err(StatusCode::BAD_REQUEST, "invalid scope");
        }
        let role = if k == "workflow" { "flow" } else { "job" };
        let scope = AgentScope {
            kind: k.to_string(),
            name: n.to_string(),
        };
        let resolved = resolve_agent(&routing, &repo.path, role, None, Some(&scope));
        return bun_json(
            StatusCode::OK,
            serde_json::to_value(resolved).unwrap_or(Value::Null),
        );
    }
    let roles = effective_agents(&routing, &repo.path);
    let harnesses = s
        .backend()
        .get("harnesses")
        .cloned()
        .unwrap_or_else(|| json!([]));
    bun_json(
        StatusCode::OK,
        json!({ "roles": roles, "harnesses": harnesses }),
    )
}

/// `GET /api/agents/activity?harness=&session=&cwd=`
async fn get_activity(State(s): State<Arc<AppState>>, uri: Uri) -> Response {
    let harness = param(&uri, "harness").unwrap_or_default();
    let session = param(&uri, "session").unwrap_or_default();
    if !is_harness(&harness) {
        return err(StatusCode::BAD_REQUEST, "unknown harness");
    }
    if !is_session_id(&session) {
        return err(StatusCode::BAD_REQUEST, "session must be a session id");
    }
    let cwd = param(&uri, "cwd").unwrap_or_default();
    let homes = canopy_core::activity::AgentHomes::default();
    match canopy_core::activity::read_activity(&harness, &session, &cwd, &homes).await {
        Some(got) => bun_json(
            StatusCode::OK,
            serde_json::to_value(got).unwrap_or(Value::Null),
        ),
        None => err(
            StatusCode::NOT_FOUND,
            format!(
                "no {harness} transcript of that session on {}",
                s.backend_name
            ),
        ),
    }
}

/// `POST /api/repos/agent?id=`
async fn post_repo_agent(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
    body: Bytes,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    let raw: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let legacy = raw.as_object().is_some_and(|o| {
        !o.is_empty()
            && !o.contains_key("all")
            && !o.contains_key("roles")
            && !o.contains_key("workflows")
            && !o.contains_key("tasks")
    });
    let dir = s.config_dir.clone();
    let path = repo.path.clone();
    if legacy {
        let all = normalize_agent(&raw);
        let value = (!is_default_agent(&all)).then_some(all);
        let res = tokio::task::spawn_blocking(move || set_repo_all_at(&dir, &path, value))
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        return finish_write(&s, res).await;
    }
    let next = normalize_repo_agent(&raw);
    if let Some(why) = repo_agent_refusal(&next) {
        return err(StatusCode::BAD_REQUEST, why);
    }
    let next_val = Value::Object(next);
    let res = tokio::task::spawn_blocking(move || set_repo_agent_at(&dir, &path, &next_val))
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r);
    finish_write(&s, res).await
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/agents/profile", post(post_profile).fallback(not_ported))
        .route("/api/agents/role", post(post_role).fallback(not_ported))
        .route("/api/agents/scope", post(post_scope).fallback(not_ported))
        .route("/api/agents/resolve", get(get_resolve).fallback(not_ported))
        .route(
            "/api/agents/activity",
            get(get_activity).fallback(not_ported),
        )
        .route(
            "/api/repos/agent",
            post(post_repo_agent).fallback(not_ported),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{AppState, Setup, about, router};
    use crate::gate::Gatekeeper;
    use crate::gated::Gates;
    use crate::people::People;
    use canopy_auth::{CallerBook, CallerGate, CallersMode, OriginPolicy};
    use canopy_core::store::load_config_at;

    async fn serve() -> (String, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("app");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let config_dir = root.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();
        let web = root.path().join("web");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::write(web.join("index.html"), "<!doctype html>").unwrap();
        let dir = config_dir.to_str().unwrap().to_string();
        let cfg_dir = dir.clone();
        let state = Arc::new(
            AppState::start(Setup {
                root: root.path().to_str().unwrap().into(),
                config_dir: dir.clone(),
                about: about("/r"),
                config: Box::new(move || {
                    let raw = load_config_at(&cfg_dir).map_err(|e| e.to_string())?;
                    Ok(canopy_core::store::normalize(raw))
                }),
                harnesses: Box::new(|| vec!["claude", "codex"]),
                people: Arc::new(People::new(&dir)),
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
        let book = CallerBook::open(root.path().join("callers.json"));
        let keeper = Arc::new(Gatekeeper {
            gate: Gatekeeper::with_roster(
                CallerGate::new(Arc::new(book), CallersMode::Log, Arc::new(|_: &str| {})),
                state.people.clone(),
            ),
            policy: OriginPolicy::default(),
            beyond_loopback: false,
            loopback_wanted: false,
            people: Some(state.people.clone()),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let app = router(state, keeper, web.to_str().unwrap());
        tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap();
        });
        (addr, root)
    }

    async fn req(
        client: &reqwest::Client,
        method: reqwest::Method,
        url: String,
        body: Option<Value>,
    ) -> (u16, Value) {
        let mut r = client.request(method, url);
        if let Some(b) = body {
            r = r
                .header("content-type", "application/json")
                .body(serde_json::to_string(&b).unwrap());
        }
        let resp = r.send().await.unwrap();
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    #[tokio::test]
    async fn agent_routing_writes_resolve_and_activity_validation() {
        let (addr, _root) = serve().await;
        let client = reqwest::Client::new();

        // profile write & validation
        let (st, _) = req(
            &client,
            reqwest::Method::POST,
            format!("http://{addr}/api/agents/profile"),
            Some(json!({ "name": "BAD!", "settings": {} })),
        )
        .await;
        assert_eq!(st, 400);

        let (st, body) = req(
            &client,
            reqwest::Method::POST,
            format!("http://{addr}/api/agents/profile"),
            Some(json!({ "name": "fast", "settings": { "harness": "codex", "model": "gpt-5" } })),
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(body["profiles"]["fast"]["harness"], "codex");

        // role write & refusal (coordinate cannot take codex)
        let (st, _) = req(
            &client,
            reqwest::Method::POST,
            format!("http://{addr}/api/agents/role"),
            Some(json!({ "role": "coordinate", "pick": { "harness": "codex" } })),
        )
        .await;
        assert_eq!(st, 400);

        let (st, _) = req(
            &client,
            reqwest::Method::POST,
            format!("http://{addr}/api/agents/role"),
            Some(json!({ "role": "chat", "pick": { "profile": "fast" } })),
        )
        .await;
        assert_eq!(st, 200);

        // scope write & validation
        let (st, _) = req(
            &client,
            reqwest::Method::POST,
            format!("http://{addr}/api/agents/scope"),
            Some(json!({ "kind": "task", "name": "ask", "pick": { "profile": "fast" } })),
        )
        .await;
        assert_eq!(st, 200);

        // resolve effective table and scoped resolution
        let (st, table) = req(
            &client,
            reqwest::Method::GET,
            format!("http://{addr}/api/agents/resolve?id=app"),
            None,
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(table["roles"]["chat"]["settings"]["harness"], "codex");

        let (st, scoped) = req(
            &client,
            reqwest::Method::GET,
            format!("http://{addr}/api/agents/resolve?id=app&kind=task&name=ask"),
            None,
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(scoped["settings"]["harness"], "codex");

        // per-repo override (legacy plain settings)
        let (st, _) = req(
            &client,
            reqwest::Method::POST,
            format!("http://{addr}/api/repos/agent?id=app"),
            Some(json!({ "harness": "codex", "model": "o3" })),
        )
        .await;
        assert_eq!(st, 200);

        // activity validation
        let (st, _) = req(
            &client,
            reqwest::Method::GET,
            format!("http://{addr}/api/agents/activity?harness=nope&session=abc"),
            None,
        )
        .await;
        assert_eq!(st, 400);

        let (st, _) = req(
            &client,
            reqwest::Method::GET,
            format!(
                "http://{addr}/api/agents/activity?harness=claude&session=11111111-1111-1111-1111-111111111111"
            ),
            None,
        )
        .await;
        assert_eq!(st, 404);

        // costs & hosts smoke checks
        let (st, costs_v) = req(
            &client,
            reqwest::Method::GET,
            format!("http://{addr}/api/costs?days=7"),
            None,
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(costs_v["rows"], json!([]));

        let (st, _) = req(
            &client,
            reqwest::Method::GET,
            format!("http://{addr}/api/hosts"),
            None,
        )
        .await;
        assert_eq!(st, 200);
    }
}
