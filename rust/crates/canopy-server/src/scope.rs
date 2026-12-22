//! The server side of team folder permissions (src/server/scope.ts).
use crate::app::AppState;
use crate::routes::bun_json;
use crate::scope_refs::{ScopeRef, kept_run_repo, term_repo};
use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::response::Response;
use canopy_auth::{Caller, CallerKind};
use canopy_core::scope::{
    SCOPE_CLOSED, SCOPE_OUTSIDE, ScopeFrom, ScopeRule, ScopeView, in_scope, scope_answer,
    scope_body_refusal,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub(crate) struct View {
    person: String,
    teams: Vec<String>,
    folders: Vec<String>,
    // Some(false) distinguishes an outside repo from an as-yet unknown id.
    repos: HashMap<String, bool>,
    names: HashSet<String>,
}

impl ScopeView for View {
    fn person(&self) -> &str {
        &self.person
    }
    fn teams(&self) -> &[String] {
        &self.teams
    }
    fn folders(&self) -> &[String] {
        &self.folders
    }
    fn repo(&self, id: &str) -> bool {
        self.repos.get(id) == Some(&true)
    }
    fn named(&self, name: &str) -> bool {
        self.names.contains(name)
    }
}

pub(crate) async fn view(state: &AppState, caller: &Caller) -> Option<View> {
    view_of(state, caller.user.as_deref()?).await
}

/// What a person's page can show: None for everything, and a view of no folders for a person
/// who is off or gone.
pub(crate) async fn view_of(state: &AppState, user: &str) -> Option<View> {
    let roster = state.people.file();
    let (teams, folders) = match roster.person_of(Some(user)) {
        Some(person) => {
            let folders = roster.scope_of(&person)?;
            (person.teams, folders)
        }
        None => (vec![], vec![]),
    };
    let mut view = View {
        person: user.to_string(),
        teams,
        folders,
        repos: HashMap::new(),
        names: HashSet::new(),
    };
    for repo in &state.result.read().await.repos {
        let inside = in_scope(&view.folders, &repo.path);
        view.repos.insert(repo.id.clone(), inside);
        if inside {
            view.names.insert(repo.name.clone());
        }
    }
    Some(view)
}

pub(crate) fn refuse(why: &str) -> Response {
    bun_json(StatusCode::FORBIDDEN, json!({"error": why, "scoped": true}))
}

// Resolve in the same namespace as the handler. A repository and a saved run
// may legally have the same id.
async fn inside(state: &AppState, view: &View, path: &str, key: &str, id: &str) -> Option<bool> {
    if key == "term" {
        return term_repo(state, id).await.map(|found| match found {
            ScopeRef::Repo(repo) => view.repo(&repo),
            ScopeRef::Outside => false,
        });
    }
    if key == "repo" || (key == "id" && (path.starts_with("/api/repos/") || path == "/api/term")) {
        return view.repos.get(id).copied();
    }
    if path == "/api/flows" || path.starts_with("/api/flows/") {
        return state.flows.flows.get(id).map(|flow| {
            flow.get("repoId")
                .and_then(Value::as_str)
                .is_some_and(|repo| view.repo(repo))
        });
    }
    if key == "parent" || key == "run" || path == "/api/runs" || path.starts_with("/api/runs/") {
        return state.runs.runner.get(id).map(|run| view.repo(&run.repo_id));
    }
    Some(false)
}

/// Preserve absent, invalid and valid keys separately, including repeated query keys.
fn id_value<'a>(
    pairs: &'a [(String, String)],
    body: Option<&'a Value>,
    key: &str,
) -> Result<Option<&'a str>, &'static str> {
    if let Some(body) = body {
        return body
            .get(key)
            .map(|v| v.as_str().filter(|s| !s.is_empty()).ok_or(SCOPE_OUTSIDE))
            .transpose();
    }
    let mut values = pairs.iter().filter(|(k, _)| k == key);
    let first = values.next().map(|(_, v)| v.as_str());
    if values.next().is_some() {
        Err(SCOPE_OUTSIDE)
    } else {
        Ok(first)
    }
}

pub(crate) async fn authorize(
    state: &AppState,
    view: &View,
    caller: &Caller,
    mut req: Request,
    rule: Option<ScopeRule>,
) -> Result<Request, &'static str> {
    if view.folders.is_empty() {
        return Err(SCOPE_CLOSED);
    }
    let path = req.uri().path().to_owned();
    match rule {
        None => Err(SCOPE_CLOSED),
        Some(ScopeRule::Any | ScopeRule::Own | ScopeRule::Filter) => Ok(req),
        Some(ScopeRule::PathId { id }) => {
            let allowed = match state.runs.runner.get(&id) {
                Some(run) => view.repo(&run.repo_id),
                None => kept_run_repo(state, &id)
                    .await
                    .is_some_and(|repo| view.repo(&repo)),
            };
            if allowed { Ok(req) } else { Err(SCOPE_OUTSIDE) }
        }
        Some(ScopeRule::Ids {
            from,
            keys,
            maybe,
            self_run,
            fresh,
        }) => {
            let pairs = form_urlencoded::parse(req.uri().query().unwrap_or("").as_bytes())
                .into_owned()
                .collect::<Vec<_>>();
            let mut data = None;
            // Query-id routes only inspect a body if a field can change what is authorized.
            if from == ScopeFrom::Body
                || (req.method() == Method::POST && path.trim_end_matches('/') == "/api/repos/run")
            {
                let (parts, body) = req.into_parts();
                let limit = if path == "/api/terms/paste" {
                    canopy_core::paste::PASTE_MAX
                } else {
                    2 * 1024 * 1024
                }; // axum's Bytes extractor limit
                let bytes = to_bytes(body, limit).await.map_err(|_| SCOPE_OUTSIDE)?;
                let value = serde_json::from_slice::<Value>(&bytes).ok();
                if let Some(why) = value.as_ref().and_then(|v| {
                    scope_body_refusal(parts.method.as_str(), path.trim_end_matches('/'), v)
                }) {
                    return Err(why);
                }
                if from == ScopeFrom::Body {
                    data = Some(value.filter(Value::is_object).ok_or(SCOPE_OUTSIDE)?);
                }
                req = Request::from_parts(parts, Body::from(bytes));
            }
            let key_value = |key: &str| id_value(&pairs, data.as_ref(), key);
            let mut named = Vec::new();
            for key in keys {
                if let Some(id) = key_value(key)? {
                    named.push((*key, id));
                }
            }
            if self_run
                && caller.kind == CallerKind::Run
                && let Some(id) = caller.run.as_deref()
            {
                named.push(("run", id));
            }
            if named.is_empty() {
                return Err(SCOPE_OUTSIDE);
            }
            for (key, id) in named {
                if !inside(state, view, path.trim_end_matches('/'), key, id)
                    .await
                    .unwrap_or(fresh)
                {
                    return Err(SCOPE_OUTSIDE);
                }
            }
            for key in maybe {
                if let Some(id) = key_value(key)?
                    && inside(state, view, path.trim_end_matches('/'), key, id).await == Some(false)
                {
                    return Err(SCOPE_OUTSIDE);
                }
            }
            Ok(req)
        }
    }
}

pub(crate) async fn cut(path: &str, view: &View, res: Response) -> Response {
    if !res.status().is_success() || path == "/api/events" {
        return res;
    }
    let status = res.status();
    // These are bounded by the server's own in-memory lists. SSE was handled above.
    let Ok(bytes) = to_bytes(res.into_body(), usize::MAX).await else {
        return refuse(SCOPE_CLOSED);
    };
    let Ok(value) = serde_json::from_slice(&bytes) else {
        return refuse(SCOPE_CLOSED);
    };
    let value = scope_answer(path, &value, view);
    if value.is_null() {
        return refuse(SCOPE_CLOSED);
    }
    bun_json(status, value)
}
