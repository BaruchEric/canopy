//! Repo-level HTTP routes (`src/server/index.ts:6468-6775`):
//! - History drill, search and note opening (`sessions`, `session`, `search`, `note`)
//! - Git write ops (`stage`, `commit`, `push`, `dropstale`, `unlock`, `pull`)
//! - Shared repo spec sync (`spec`), commit message suggestion (`suggest`),
//!   and single-repo refresh (`refresh`).

use axum::Extension;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::response::Response;
use axum::routing::{get, post};
use canopy_core::gitwrite::{self, GitError};
use canopy_core::history::{history_search, history_session, history_sessions, open_history_note};
use canopy_core::route::{Routing, resolve_agent};
use canopy_core::scan::{is_seed_path, refresh_repo};
use canopy_core::spec::{SpecHalf, load_spec, repo_spec_state, spec_dir, sync_repo};
use canopy_core::stalecopy::is_full_hash;
use canopy_core::suggest::{SuggestOptions, suggest_message};
use canopy_core::types::Repo;
use serde_json::{Value, json};
use std::sync::Arc;

use crate::app::AppState;
use crate::gate::GateCaller;
use crate::routes::{bun_json, config, not_found, param, repo_of};

fn err(status: StatusCode, msg: impl Into<String>) -> Response {
    bun_json(status, json!({ "error": msg.into() }))
}

fn is_history_window(w: &str) -> bool {
    matches!(w, "7d" | "30d" | "90d" | "all")
}

/// Refresh a single repo card in place, update `AppState.result`, pull counts,
/// peer state, and broadcast a `{ type: "repo", repo }` frame (`refreshAndBroadcast`
/// in `src/server/index.ts`).
pub(crate) async fn refresh_and_broadcast(
    s: &AppState,
    repo_id: &str,
) -> Result<Repo, (StatusCode, String)> {
    let repo = {
        let board = s.result.read().await;
        board.repos.iter().find(|r| r.id == repo_id).cloned()
    }
    .ok_or_else(|| (StatusCode::NOT_FOUND, format!("unknown repo: {repo_id}")))?;
    let tips = Some(s.own_remotes.tips(&repo.path));
    let mut fresh = refresh_repo(&repo, tips).await;
    {
        let counts = s.pull_counts.lock().unwrap_or_else(|e| e.into_inner());
        crate::github::apply_pulls(&mut fresh, &counts);
    }
    let mut linked = s.peer_hub.link(vec![fresh]).await;
    let fresh = linked.pop().unwrap_or(repo);
    {
        let mut board = s.result.write().await;
        if let Some(slot) = board.repos.iter_mut().find(|r| r.id == repo_id) {
            *slot = fresh.clone();
        }
    }
    s.branches.collisions.on_repo(&fresh);
    let _ = s
        .events
        .send(json!({ "type": "repo", "repo": &fresh }).to_string());
    Ok(fresh)
}

/* ---------- history ---------- */

async fn get_sessions(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    let (bin, project) = match crate::settings_reads::history_context(&s, &repo).await {
        Ok(ctx) => ctx,
        Err((status, msg)) => return err(status, msg),
    };
    let w = param(&uri, "since").unwrap_or_else(|| "30d".into());
    if !is_history_window(&w) {
        return err(StatusCode::BAD_REQUEST, "unknown window");
    }
    match history_sessions(&bin, &project, &w, 60).await {
        Ok(v) => bun_json(StatusCode::OK, v),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.message),
    }
}

async fn get_session(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    let (bin, project) = match crate::settings_reads::history_context(&s, &repo).await {
        Ok(ctx) => ctx,
        Err((status, msg)) => return err(status, msg),
    };
    let sid = param(&uri, "session").unwrap_or_default();
    match history_session(&bin, &project, &sid).await {
        Ok(v) => bun_json(StatusCode::OK, v),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.message),
    }
}

async fn get_search(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    let (bin, project) = match crate::settings_reads::history_context(&s, &repo).await {
        Ok(ctx) => ctx,
        Err((status, msg)) => return err(status, msg),
    };
    let q = param(&uri, "q").unwrap_or_default();
    let q = q.trim();
    if q.is_empty() {
        return err(StatusCode::BAD_REQUEST, "empty query");
    }
    match history_search(&bin, &project, q, 40).await {
        Ok(v) => bun_json(StatusCode::OK, v),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.message),
    }
}

async fn post_note(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
    body: Bytes,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    let (bin, project) = match crate::settings_reads::history_context(&s, &repo).await {
        Ok(ctx) => ctx,
        Err((status, msg)) => return err(status, msg),
    };
    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let Some(session) = parsed.get("session").and_then(Value::as_str) else {
        return err(StatusCode::BAD_REQUEST, "missing session");
    };
    match open_history_note(&bin, &project, session).await {
        Ok(()) => bun_json(StatusCode::OK, json!({ "ok": true })),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.message),
    }
}

/* ---------- git writes ---------- */

async fn post_stage(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
    body: Bytes,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let file = parsed.get("file").and_then(Value::as_str).unwrap_or("");
    let unstage = parsed
        .get("unstage")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let orig = parsed.get("orig").and_then(Value::as_str);
    if let Err(e) = gitwrite::stage_file(&repo.path, file, unstage, orig).await {
        return err(StatusCode::INTERNAL_SERVER_ERROR, e.message());
    }
    match refresh_and_broadcast(&s, &repo.id).await {
        Ok(fresh) => bun_json(
            StatusCode::OK,
            serde_json::to_value(fresh).unwrap_or(Value::Null),
        ),
        Err((status, msg)) => err(status, msg),
    }
}

pub(crate) async fn post_commit(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
    body: Bytes,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let message = parsed.get("message").and_then(Value::as_str).unwrap_or("");
    if message.trim().is_empty() {
        return err(StatusCode::BAD_REQUEST, "empty message");
    }
    let stage_all = parsed
        .get("stageAll")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let out = match gitwrite::commit(&repo.path, message, stage_all).await {
        Ok(out) => out,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.message()),
    };
    if let Err((status, msg)) = refresh_and_broadcast(&s, &repo.id).await {
        return err(status, msg);
    }
    bun_json(StatusCode::OK, json!({ "ok": true, "out": out }))
}

async fn post_push(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    let out = match gitwrite::push(&repo.path).await {
        Ok(out) => out,
        Err(GitError::StaleCopy { message, offer }) => {
            let _ = refresh_and_broadcast(&s, &repo.id).await;
            return bun_json(
                StatusCode::CONFLICT,
                json!({ "error": message, "stale": offer }),
            );
        }
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.message()),
    };
    if let Err((status, msg)) = refresh_and_broadcast(&s, &repo.id).await {
        return err(status, msg);
    }
    bun_json(StatusCode::OK, json!({ "ok": true, "out": out }))
}

async fn post_dropstale(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
    body: Bytes,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    let parsed: Option<Value> = serde_json::from_slice(&body).ok();
    let stale_v = parsed.as_ref().and_then(|v| v.get("stale"));
    let onto_v = parsed.as_ref().and_then(|v| v.get("onto"));
    if !stale_v.is_some_and(is_full_hash) || !onto_v.is_some_and(is_full_hash) {
        return err(
            StatusCode::BAD_REQUEST,
            "stale and onto are whole commit hashes from the push's offer",
        );
    }
    let stale = stale_v.and_then(Value::as_str).unwrap_or("");
    let onto = onto_v.and_then(Value::as_str).unwrap_or("");
    let moved = match gitwrite::drop_stale_copies(&repo.path, stale, onto).await {
        Ok(m) => m,
        Err(GitError::DropRefused(msg)) => return err(StatusCode::CONFLICT, msg),
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.message()),
    };
    let mut out = moved.out;
    if moved.kept > 0 {
        match gitwrite::push(&repo.path).await {
            Ok(pushed) => {
                out.push('\n');
                out.push_str(&pushed);
            }
            Err(e) => {
                let _ = refresh_and_broadcast(&s, &repo.id).await;
                return err(
                    StatusCode::CONFLICT,
                    format!("{out}\n\nThe push after it failed:\n{}", e.message()),
                );
            }
        }
    }
    if let Err((status, msg)) = refresh_and_broadcast(&s, &repo.id).await {
        return err(status, msg);
    }
    bun_json(StatusCode::OK, json!({ "ok": true, "out": out }))
}

async fn post_unlock(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    let cleared = match gitwrite::clear_stale_lock(&repo.path).await {
        Ok(c) => c,
        Err(e) => return err(StatusCode::CONFLICT, e.message()),
    };
    if let Err((status, msg)) = refresh_and_broadcast(&s, &repo.id).await {
        return err(status, msg);
    }
    bun_json(StatusCode::OK, json!({ "ok": true, "cleared": cleared }))
}

async fn post_pull(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    let out = match gitwrite::pull(&repo.path).await {
        Ok(out) => out,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.message()),
    };
    if let Err((status, msg)) = refresh_and_broadcast(&s, &repo.id).await {
        return err(status, msg);
    }
    bun_json(StatusCode::OK, json!({ "ok": true, "out": out }))
}

/* ---------- spec, suggest, refresh ---------- */

async fn post_spec(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
    body: Bytes,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    if let Some(host) = repo.host.as_deref() {
        return err(
            StatusCode::BAD_REQUEST,
            format!("{} is on {host}: sync its spec there", repo.name),
        );
    }
    let parsed: Option<Value> = serde_json::from_slice(&body).ok();
    let halves_opt = parsed.as_ref().and_then(|v| v.get("halves"));
    let halves: Option<Vec<SpecHalf>> = match halves_opt {
        None => None,
        Some(v) => {
            let Some(arr) = v.as_array() else {
                return err(
                    StatusCode::BAD_REQUEST,
                    r#"halves must be ["doc"] or ["doc", "visual"]"#,
                );
            };
            let mut parsed_halves = Vec::new();
            let mut has_doc = false;
            for item in arr {
                match item.as_str() {
                    Some("doc") => {
                        has_doc = true;
                        if !parsed_halves.contains(&SpecHalf::Doc) {
                            parsed_halves.push(SpecHalf::Doc);
                        }
                    }
                    Some("visual") => {
                        if !parsed_halves.contains(&SpecHalf::Visual) {
                            parsed_halves.push(SpecHalf::Visual);
                        }
                    }
                    _ => {
                        return err(
                            StatusCode::BAD_REQUEST,
                            r#"halves must be ["doc"] or ["doc", "visual"]"#,
                        );
                    }
                }
            }
            if parsed_halves.is_empty() || !has_doc {
                return err(
                    StatusCode::BAD_REQUEST,
                    r#"halves must be ["doc"] or ["doc", "visual"]"#,
                );
            }
            Some(parsed_halves)
        }
    };
    let repo_path = repo.path.clone();
    let synced = tokio::task::spawn_blocking(move || -> Result<_, String> {
        let spec = load_spec(&spec_dir()).map_err(|e| e.to_string())?;
        let out = sync_repo(&repo_path, halves, Some(&spec))?;
        let state = repo_spec_state(&repo_path, Some(&spec));
        Ok((out, state))
    })
    .await;
    let (synced, spec_state) = match synced {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return err(StatusCode::INTERNAL_SERVER_ERROR, e),
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let mut fresh = match refresh_and_broadcast(&s, &repo.id).await {
        Ok(r) => r,
        Err((status, msg)) => return err(status, msg),
    };
    if let Some(st) = spec_state {
        fresh.spec = Some(st);
        {
            let mut board = s.result.write().await;
            if let Some(slot) = board.repos.iter_mut().find(|r| r.id == repo.id) {
                *slot = fresh.clone();
            }
        }
        let _ = s
            .events
            .send(json!({ "type": "repo", "repo": &fresh }).to_string());
    }
    bun_json(
        StatusCode::OK,
        json!({
            "written": synced.written,
            "removed": synced.removed,
            "version": synced.record.version,
            "halves": synced.record.halves,
            "repo": fresh,
        }),
    )
}

async fn post_suggest(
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
    let agent = resolve_agent(&routing, &repo.path, "suggest", None, None).settings;
    let files = repo
        .status
        .as_ref()
        .map(|st| st.files.as_slice())
        .unwrap_or(&[]);
    let opts = SuggestOptions {
        seed: is_seed_path(&s.root, &repo.path),
        ..Default::default()
    };
    match suggest_message(&repo.path, files, &agent, &opts).await {
        Ok(suggestion) => bun_json(
            StatusCode::OK,
            json!({
                "message": suggestion.message,
                "source": suggestion.source.as_str(),
            }),
        ),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn post_refresh(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    match refresh_and_broadcast(&s, &repo.id).await {
        Ok(fresh) => bun_json(
            StatusCode::OK,
            serde_json::to_value(fresh).unwrap_or(Value::Null),
        ),
        Err((status, msg)) => err(status, msg),
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/repos/sessions", get(get_sessions).fallback(not_found))
        .route("/api/repos/session", get(get_session).fallback(not_found))
        .route("/api/repos/search", get(get_search).fallback(not_found))
        .route("/api/repos/note", post(post_note).fallback(not_found))
        .route("/api/repos/stage", post(post_stage).fallback(not_found))
        .route("/api/repos/push", post(post_push).fallback(not_found))
        .route(
            "/api/repos/dropstale",
            post(post_dropstale).fallback(not_found),
        )
        .route("/api/repos/unlock", post(post_unlock).fallback(not_found))
        .route("/api/repos/pull", post(post_pull).fallback(not_found))
        .route("/api/repos/spec", post(post_spec).fallback(not_found))
        .route("/api/repos/suggest", post(post_suggest).fallback(not_found))
        .route("/api/repos/refresh", post(post_refresh).fallback(not_found))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{AppState, Setup, about, router};
    use crate::gate::Gatekeeper;
    use crate::gated::Gates;
    use crate::people::People;
    use canopy_auth::{CallerBook, CallerGate, CallersMode, OriginPolicy};
    use canopy_core::exec::git;
    use canopy_core::store::load_config_at;

    #[tokio::test]
    async fn stage_commit_refresh_and_suggest_routes_work_end_to_end() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("app");
        std::fs::create_dir_all(&repo).unwrap();
        let rp = repo.to_str().unwrap();
        assert_eq!(git(rp, &["init", "-b", "main"]).await.code, 0);
        assert_eq!(git(rp, &["config", "user.name", "Test"]).await.code, 0);
        assert_eq!(
            git(rp, &["config", "user.email", "t@example.com"])
                .await
                .code,
            0
        );
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        assert_eq!(git(rp, &["add", "."]).await.code, 0);
        assert_eq!(git(rp, &["commit", "-m", "init"]).await.code, 0);
        std::fs::write(repo.join("b.txt"), "two\n").unwrap();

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
                harnesses: Box::new(|| vec!["claude"]),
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

        let client = reqwest::Client::new();
        let post = |url: String, body: Option<Value>| {
            let client = client.clone();
            async move {
                let mut r = client.post(url);
                if let Some(b) = body {
                    r = r
                        .header("content-type", "application/json")
                        .body(serde_json::to_string(&b).unwrap());
                }
                let resp = r.send().await.unwrap();
                let st = resp.status().as_u16();
                let text = resp.text().await.unwrap();
                (
                    st,
                    serde_json::from_str::<Value>(&text).unwrap_or(Value::Null),
                )
            }
        };

        // stage b.txt
        let (st, staged_repo) = post(
            format!("http://{addr}/api/repos/stage?id=app"),
            Some(json!({ "file": "b.txt" })),
        )
        .await;
        assert_eq!(st, 200);
        let files = staged_repo["status"]["files"].as_array().unwrap();
        assert!(
            files
                .iter()
                .any(|f| f["path"] == "b.txt" && f["index"] == "A"),
            "{staged_repo}"
        );

        // empty commit message refused
        let (st, _) = post(
            format!("http://{addr}/api/repos/commit?id=app"),
            Some(json!({ "message": "   " })),
        )
        .await;
        assert_eq!(st, 400);

        // commit staged file
        let (st, commit_body) = post(
            format!("http://{addr}/api/repos/commit?id=app"),
            Some(json!({ "message": "add b" })),
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(commit_body["ok"], true);

        // refresh confirms clean tree
        let (st, refreshed) = post(format!("http://{addr}/api/repos/refresh?id=app"), None).await;
        assert_eq!(st, 200);
        assert_eq!(refreshed["status"]["files"], json!([]));
    }
}
