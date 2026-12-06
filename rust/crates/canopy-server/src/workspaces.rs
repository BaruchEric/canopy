//! Workspace routes from server/index.ts. Members arrive as scanned repo IDs
//! and are saved as paths, so an older CLI can still open the same workspace.
use crate::{
    app::AppState,
    gate::GateCaller,
    routes::bun_json,
    runs::{by_whom, caller_of, device_name_of, json_body, object_body},
    runstart::{How, RepoStart, start_repo_run},
};
use axum::{
    Extension,
    body::Bytes,
    extract::State,
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use canopy_core::{
    actions::split_members,
    js,
    runtypes::WorkspaceScope,
    scan::is_seed_path,
    store::{self, workspaces},
    types::Repo,
};
use serde_json::{Value, json};
use std::sync::Arc;

fn error(status: StatusCode, words: impl Into<String>) -> Response {
    bun_json(status, json!({"error":words.into()}))
}

fn find_repo<'a>(repos: &'a [Repo], id: &Value) -> Result<&'a Repo, Box<Response>> {
    repos
        .iter()
        .find(|r| Some(r.id.as_str()) == id.as_str())
        .ok_or_else(|| {
            Box::new(error(
                StatusCode::NOT_FOUND,
                format!("unknown repo: {}", js::template(Some(id))),
            ))
        })
}

fn member_path(repo: &Repo) -> Result<String, Box<Response>> {
    if repo.forge.is_some() {
        return Err(Box::new(error(
            StatusCode::BAD_REQUEST,
            format!(
                "{} is on the forge, not a folder a workspace can open",
                repo.name
            ),
        )));
    }
    Ok(repo.path.clone())
}

enum Change {
    Add(Vec<String>),
    Remove(Option<String>),
    Look {
        name: String,
        primary: Option<Value>,
        color: Option<Value>,
    },
}

fn change_for(method: &Method, b: &Value, repos: &[Repo]) -> Result<Change, Box<Response>> {
    if method == Method::POST {
        let paths = match b.get("repos") {
            None | Some(Value::Null) => vec![],
            Some(Value::Array(ids)) => ids
                .iter()
                .map(|id| member_path(find_repo(repos, id)?))
                .collect::<Result<_, _>>()?,
            Some(_) => {
                return Err(Box::new(error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "(b.repos ?? []).map is not a function. (In '(b.repos ?? []).map(idToPath)', '(b.repos ?? []).map' is undefined)",
                )));
            }
        };
        return Ok(Change::Add(paths));
    }
    if method == Method::DELETE {
        let repo = if js::truthy_at(b, "repo") {
            Some(member_path(find_repo(repos, &b["repo"])?)?)
        } else {
            None
        };
        return Ok(Change::Remove(repo));
    }
    let bad = |m: &str| Box::new(error(StatusCode::BAD_REQUEST, m));
    let name = b["name"]
        .as_str()
        .ok_or_else(|| bad("missing workspace name"))?
        .to_owned();
    let primary = match b.get("primary") {
        None => None,
        Some(Value::Null) => Some(Value::Null),
        Some(id @ Value::String(_)) => {
            let repo = find_repo(repos, id)?;
            if let Some(host) = &repo.host {
                return Err(bad(&format!(
                    "{} is on {host}; a workspace run starts in a primary on this machine",
                    repo.name
                )));
            }
            Some(json!(member_path(repo)?))
        }
        _ => return Err(bad("a primary is a repo id or null")),
    };
    let color = b.get("color").cloned();
    if let Some(c) = &color
        && !c.is_null()
        && !c.as_str().is_some_and(|v| store::WS_COLORS.contains(&v))
    {
        return Err(bad("unknown color"));
    }
    Ok(Change::Look {
        name,
        primary,
        color,
    })
}

pub async fn write(State(s): State<Arc<AppState>>, method: Method, body: Bytes) -> Response {
    let b = if method == Method::PATCH {
        object_body(&body).map(Value::Object)
    } else {
        json_body(&body)
    };
    let b = match b {
        Ok(v) => v,
        Err(r) => return *r,
    };
    if b.is_null() {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "null is not an object (evaluating 'b.name')",
        );
    }
    let change = match change_for(&method, &b, &s.result.read().await.repos) {
        Ok(v) => v,
        Err(r) => return *r,
    };
    let dir = s.config_dir.clone();
    let result = tokio::task::spawn_blocking(move || match change {
        Change::Add(repos) => workspaces::upsert(&dir, b.get("name"), &repos),
        Change::Remove(repo) => workspaces::remove(&dir, b.get("name"), repo.as_deref()),
        Change::Look {
            name,
            primary,
            color,
        } => workspaces::set_look(&dir, &name, primary.as_ref(), color.as_ref()),
    })
    .await;
    match result {
        Ok(Ok(list)) => {
            let _ = s
                .events
                .send(json!({"type":"workspaces","workspaces":list}).to_string());
            bun_json(StatusCode::OK, list)
        }
        Ok(Err(e)) => {
            let status = if e == "unknown workspace" {
                StatusCode::NOT_FOUND
            } else if e.starts_with("not a member of ") {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            error(status, e)
        }
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn run(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    body: Bytes,
) -> Response {
    let b = match object_body(&body) {
        Ok(v) => v,
        Err(r) => return *r,
    };
    let Some(name) = b.get("name").and_then(Value::as_str) else {
        return error(StatusCode::BAD_REQUEST, "missing workspace name");
    };
    let action = match b.get("action").and_then(Value::as_str) {
        Some("coordinate") => {
            return error(
                StatusCode::BAD_REQUEST,
                "a coordinator starts at a repo, not at a workspace",
            );
        }
        Some(a @ ("propose" | "ask" | "chat")) => a,
        _ => return error(StatusCode::BAD_REQUEST, "unknown action"),
    };
    let raw = match crate::routes::config(&s).await {
        Ok(raw) => raw,
        Err(e) => return e.into_response(),
    };
    let Some(ws) = store::workspaces(&raw)
        .into_iter()
        .find(|w| w["name"] == name)
    else {
        return error(StatusCode::NOT_FOUND, "unknown workspace");
    };
    let Some(path) = workspaces::effective_primary(&ws).filter(|p| !p.is_empty()) else {
        return error(StatusCode::BAD_REQUEST, "the workspace has no repos");
    };
    let members = ws["repos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    let (repo, others, skipped) = {
        let tree = s.result.read().await;
        let Some(repo) = tree.repos.iter().find(|r| r.path == path) else {
            return error(
                StatusCode::NOT_FOUND,
                format!("the primary {path} is not among the scanned repos"),
            );
        };
        if is_seed_path(&s.root, path) {
            return error(
                StatusCode::BAD_REQUEST,
                canopy_core::sprout::SEED_AGENT_REFUSAL,
            );
        }
        let (others, skipped) = split_members(&members, path, &tree.repos, |r| {
            is_seed_path(&s.root, &r.path)
        });
        (repo.clone(), others, skipped)
    };
    for r in &others {
        if let Some(why) = s.runs.runner.checkout_refusal(r, None) {
            return error(StatusCode::CONFLICT, why);
        }
    }
    if let Some(host) = &repo.host {
        return error(
            StatusCode::BAD_REQUEST,
            format!(
                "agent runs only work on this machine; {} is on {host}",
                repo.name
            ),
        );
    }
    if repo.forge.is_some() {
        return error(
            StatusCode::BAD_REQUEST,
            format!(
                "{} is on the forge; an agent runs in a folder on this machine",
                repo.name
            ),
        );
    }
    if let Some(why) = s.runs.runner.checkout_refusal(&repo, None) {
        return error(StatusCode::CONFLICT, why);
    }
    let workspace = WorkspaceScope {
        workspace: name.into(),
        primary: path.into(),
        others: others.iter().map(|r| r.path.clone()).collect(),
        other_ids: Some(others.into_iter().map(|r| r.id).collect()),
        skipped,
    };
    match start_repo_run(
        &s,
        RepoStart {
            repo: &repo,
            action,
            note: b.get("note").and_then(Value::as_str).unwrap_or(""),
            raw: &raw,
            workspace: Some(workspace),
            on_branch: false,
            pr: false,
            priority: "interactive",
            device: device_name_of(&s, b.get("client")),
            who: by_whom(&caller_of(&caller)),
            how: How::default(),
        },
    )
    .await
    {
        Ok(run) => bun_json(StatusCode::CREATED, json!(run)),
        Err(e) => e.response(),
    }
}
