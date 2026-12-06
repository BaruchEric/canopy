//! HTTP search of tracked files in a checkout or a list of repositories.
use crate::{
    app::AppState,
    gate::GateCaller,
    routes::{bun_json, forge_refusal, param, repo_of},
};
use axum::{
    Extension, Json,
    body::Bytes,
    extract::State,
    http::{Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use canopy_core::{
    pathx::js_trim,
    search::{GREP_LIMIT, GrepResult, map_pool, search_repo},
};
use serde::Serialize;
use serde_json::json;
use std::sync::Arc;

fn query(raw: Option<&str>) -> Result<&str, &'static str> {
    let q = js_trim(raw.unwrap_or_default());
    if q.is_empty() {
        return Err("empty query");
    }
    if q.encode_utf16().count() > 200 {
        return Err("query longer than 200 characters");
    }
    if q.contains(['\n', '\r', '\0']) {
        return Err("query must be one line");
    }
    Ok(q)
}

fn reply(value: impl Serialize) -> Response {
    (
        [(header::CONTENT_TYPE, "application/json;charset=utf-8")],
        Json(value),
    )
        .into_response()
}

pub(crate) async fn one(
    State(s): State<Arc<AppState>>,
    method: Method,
    uri: Uri,
    caller: Option<Extension<GateCaller>>,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(repo) => repo,
        Err(error) => return *error,
    };
    if let Some(error) = forge_refusal(&repo, "grep") {
        return error;
    }
    if method != Method::GET {
        return crate::routes::not_found().await;
    }
    let q = param(&uri, "q");
    let q = match query(q.as_deref()) {
        Ok(q) => q,
        Err(error) => return bun_json(StatusCode::BAD_REQUEST, json!({"error":error})),
    };
    match search_repo(&repo.path, q, GREP_LIMIT, 20_000).await {
        Ok(found) => reply(found),
        Err(error) => bun_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":error})),
    }
}

#[derive(Serialize)]
struct Row {
    repo: String,
    #[serde(flatten)]
    result: GrepResult,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

pub(crate) async fn many(State(s): State<Arc<AppState>>, body: Bytes) -> Response {
    let b = match crate::runs::json_body(&body) {
        Ok(value) => value,
        Err(response) => return *response,
    };
    if b.is_null() {
        return bun_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"null is not an object (evaluating 'b.q')"}),
        );
    }
    let q = match query(b["q"].as_str()) {
        Ok(q) => q,
        Err(error) => return bun_json(StatusCode::BAD_REQUEST, json!({"error":error})),
    };
    let Some(ids) = b["ids"]
        .as_array()
        .filter(|ids| ids.iter().all(|id| id.is_string()))
    else {
        return bun_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"ids must be a list of repo ids"}),
        );
    };
    let mut repos = Vec::with_capacity(ids.len());
    {
        let tree = s.result.read().await;
        for id in ids {
            let id = id.as_str().expect("all ids are strings");
            let Some(repo) = tree.repos.iter().find(|r| r.id == id) else {
                return bun_json(
                    StatusCode::NOT_FOUND,
                    json!({"error":format!("unknown repo: {id}")}),
                );
            };
            repos.push((repo.id.clone(), repo.path.clone(), repo.forge.is_some()));
        }
    }
    let rows = map_pool(repos, 8, |(repo, path, forge)| async move {
        let result = if forge {
            Err("only on the forge".into())
        } else {
            search_repo(&path, q, GREP_LIMIT, 20_000).await
        };
        match result {
            Ok(result) => Row {
                repo,
                result,
                error: None,
            },
            Err(error) => Row {
                repo,
                result: GrepResult::default(),
                error: Some(error),
            },
        }
    })
    .await;
    reply(rows)
}
