//! Git history and changes for a checkout listed on the board.
use crate::{
    app::AppState,
    gate::GateCaller,
    routes::{bun_json, forge_refusal, param, repo_of},
};
use axum::{
    Extension,
    extract::State,
    http::{StatusCode, Uri},
    response::Response,
};
use canopy_core::{
    git::{elsewhere_detail, get_log, is_hash},
    gitwrite::{DiffTarget, GitError, get_commit, get_diff},
    host::{parse_locator, to_locator},
    types::{Repo, WorktreeWip},
};
use serde_json::json;
use std::sync::Arc;

fn error(status: StatusCode, message: impl AsRef<str>) -> Response {
    bun_json(status, json!({"error":message.as_ref()}))
}

fn worktree<'a>(repo: &'a Repo, path: &str) -> Option<&'a WorktreeWip> {
    repo.status
        .as_ref()?
        .elsewhere
        .as_ref()?
        .worktrees
        .iter()
        .find(|w| w.path == path)
}

const UNKNOWN_WORKTREE: &str = "that worktree holds no work this repo's status knows of";

pub async fn read(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(repo) => repo,
        Err(response) => return *response,
    };
    let action = uri.path().rsplit('/').next().unwrap();
    if let Some(r) = forge_refusal(&repo, action) {
        return r;
    }
    let result = match action {
        "log" => json!(get_log(&repo.path, 20).await),
        "elsewhere" => {
            let (branch, at) = if let Some(path) = param(&uri, "worktree") {
                let Some(w) = worktree(&repo, &path) else {
                    return error(StatusCode::NOT_FOUND, UNKNOWN_WORKTREE);
                };
                (w.branch.as_deref(), Some(w.path.as_str()))
            } else if let Some(branch) = param(&uri, "branch") {
                let known = repo
                    .status
                    .as_ref()
                    .and_then(|s| s.elsewhere.as_ref())
                    .and_then(|e| e.branches.iter().find(|b| b.name == branch));
                let Some(b) = known else {
                    return error(
                        StatusCode::NOT_FOUND,
                        "that branch holds no work this repo's status knows of",
                    );
                };
                (Some(b.name.as_str()), None)
            } else {
                return error(StatusCode::BAD_REQUEST, "name a worktree or a branch");
            };
            json!(elsewhere_detail(&repo.path, branch, at).await)
        }
        "commit" => {
            let hash = param(&uri, "hash").unwrap_or_default();
            if !is_hash(&hash) {
                return error(StatusCode::BAD_REQUEST, "invalid commit hash");
            }
            match get_commit(&repo.path, &hash).await {
                Ok(c) => json!(c),
                Err(GitError::UnknownCommit(m)) => return error(StatusCode::NOT_FOUND, m),
                Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, e.message()),
            }
        }
        "diff" => {
            let file = param(&uri, "file").unwrap_or_default();
            let target = if let Some(hash) = param(&uri, "commit") {
                if !is_hash(&hash) {
                    return error(StatusCode::BAD_REQUEST, "invalid commit hash");
                }
                DiffTarget::Commit {
                    hash,
                    orig: param(&uri, "orig"),
                }
            } else if param(&uri, "untracked").as_deref() == Some("1") {
                DiffTarget::Untracked
            } else {
                DiffTarget::Worktree {
                    staged: param(&uri, "staged").as_deref() == Some("1"),
                }
            };
            let at = if let Some(path) = param(&uri, "worktree") {
                let Some(w) = worktree(&repo, &path) else {
                    return error(StatusCode::NOT_FOUND, UNKNOWN_WORKTREE);
                };
                to_locator(parse_locator(&repo.path).host.as_deref(), &w.path)
            } else {
                repo.path
            };
            match get_diff(&at, &file, &target).await {
                Ok(diff) => json!({"diff":diff}),
                Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, e.message()),
            }
        }
        _ => unreachable!("registered git read"),
    };
    bun_json(StatusCode::OK, result)
}
