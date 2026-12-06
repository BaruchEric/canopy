//! Task log pages from `src/server/tasks.ts`.
use crate::{app::AppState, routes::param};
use axum::{
    Json,
    extract::State,
    http::{Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use canopy_core::{
    js::number_of,
    taskrun::{read_log, task_term_id},
    tasks::{LogPageOptions, log_page, task_name},
    types::Repo,
    worktree::{run_tree_dir, worktrees_root},
};
use serde_json::json;
use std::sync::Arc;

/// A checked branch-run worktree. The id is the run/branch origin the client
/// supplied; `dir` is always recomputed from the server's worktrees root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TaskTree {
    pub id: String,
    pub dir: String,
    pub branch: String,
}

/// Resolve the same run worktree used by task log reads. A request cannot
/// choose an arbitrary folder: the landing record or a live runner branch
/// must name the run and agree with `run_tree_dir`.
pub(crate) fn tree_of(s: &AppState, repo: &Repo, id: &str) -> Option<TaskTree> {
    let record = s
        .landing
        .record(id)
        .filter(|r| r["id"] == id && r["repoPath"] == repo.path);
    let live = s
        .runs
        .runner
        .list()
        .into_iter()
        .filter(|r| r.repo_id == repo.id)
        .filter_map(|r| r.branch)
        .find(|b| b.origin == id);
    let branch = record
        .as_ref()
        .and_then(|r| r["branch"].as_str())
        .or_else(|| live.as_ref().map(|b| b.name.as_str()));
    let saved = record
        .as_ref()
        .and_then(|r| r["dir"].as_str())
        .or_else(|| live.as_ref().map(|b| b.dir.as_str()));
    let dir = run_tree_dir(&repo.path, id, &worktrees_root(&s.config_dir));
    let branch = branch.filter(|branch| !branch.is_empty())?;
    (saved == Some(dir.as_str())).then(|| TaskTree {
        id: id.to_owned(),
        dir,
        branch: branch.to_owned(),
    })
}

fn tree_dir(s: &AppState, repo: &Repo, id: &str) -> Option<String> {
    tree_of(s, repo, id).map(|tree| tree.dir)
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error":message}))).into_response()
}

pub(crate) async fn read(State(s): State<Arc<AppState>>, method: Method, uri: Uri) -> Response {
    if !s.gates.tmux {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "tasks need tmux on this backend",
        );
    }
    // The caller's repo scope has already been checked by gate::authorize.
    let id = param(&uri, "id").unwrap_or_default();
    let Some(repo) = s
        .result
        .read()
        .await
        .repos
        .iter()
        .find(|r| r.id == id)
        .cloned()
    else {
        return error(StatusCode::NOT_FOUND, "unknown repo");
    };
    if repo.forge.is_some() {
        return error(
            StatusCode::BAD_REQUEST,
            &format!("{} is on the forge; there is nothing to run", repo.name),
        );
    }
    if method != Method::GET {
        return error(StatusCode::NOT_FOUND, "not found");
    }
    let Some(name) = param(&uri, "name").filter(|n| task_name(n)) else {
        return error(StatusCode::BAD_REQUEST, "name the task");
    };
    let dir = match param(&uri, "worktree") {
        Some(tree) => match tree_dir(&s, &repo, &tree) {
            Some(dir) => dir,
            None => {
                return error(
                    StatusCode::NOT_FOUND,
                    &format!("{} has no worktree {tree}", repo.name),
                );
            }
        },
        None => repo.path,
    };
    let positive = |key| {
        param(&uri, key)
            .map(|v| number_of(&v))
            .filter(|v| v.is_finite() && *v > 0.0)
    };
    let q = param(&uri, "q");
    let opts = LogPageOptions {
        q: q.as_deref(),
        before: positive("before").map(|v| v.ceil() as usize),
        limit: positive("limit").map(|v| v.min(2000.0) as usize),
    };
    let raw = read_log(&s.config_dir, &task_term_id(&dir, &name)).await;
    let page = log_page(&raw, opts);
    let body = serde_json::to_value(page).expect("task log pages are JSON");
    (
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        canopy_core::jsjson::stringify_compact(&body),
    )
        .into_response()
}
