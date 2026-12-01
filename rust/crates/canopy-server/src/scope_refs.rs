//! The repo behind a run, flow, shell or task named in a scoped HTTP request.
use crate::app::AppState;
use canopy_core::backends::{config_self, self_name};
use canopy_core::pathx::join;
use canopy_core::ranger::ranger_term_id;
use canopy_core::runlog::{is_run_id, read_kept_head};
use canopy_core::term::is_term_id;
use serde_json::Value;

/// What a held id resolves to. `Outside` is used for the ranger, which is a
/// known session but belongs to no repo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ScopeRef {
    Repo(String),
    Outside,
}

pub(crate) async fn term_repo(state: &AppState, id: &str) -> Option<ScopeRef> {
    if !is_term_id(id) {
        return None;
    }
    if let Some(terms) = state.shells.get()
        && let Some(repo) = terms.repo_for(&state.config_dir, id).await
    {
        return Some(ScopeRef::Repo(repo));
    }
    if let Some(repo) = task_repo(state, id).await {
        return Some(ScopeRef::Repo(repo));
    }
    ranger_ref(state, id).then_some(ScopeRef::Outside)
}

/// Tasks can survive a server restart in the task hub's saved id-to-repo map.
async fn task_repo(state: &AppState, id: &str) -> Option<String> {
    let file = join(&join(&state.config_dir, "tasks"), "state.json");
    let id = id.to_string();
    tokio::task::spawn_blocking(move || {
        let text = std::fs::read_to_string(file).ok()?;
        let value: Value = serde_json::from_str(&text).ok()?;
        value
            .as_object()?
            .get(&id)?
            .as_object()?
            .get("repoId")
            .and_then(Value::as_str)
            .map(String::from)
    })
    .await
    .ok()
    .flatten()
}

/// Whether `id` is this backend's repo-less ranger session.
pub(crate) fn ranger_ref(state: &AppState, id: &str) -> bool {
    let raw = (state.config)()
        .map(|config| config.raw)
        .unwrap_or(Value::Null);
    let own = config_self(&raw);
    let backend = self_name(own.as_deref(), &state.hostname);
    id == ranger_term_id(&backend)
}

pub(crate) async fn kept_run_repo(state: &AppState, id: &str) -> Option<String> {
    if !is_run_id(id) {
        return None;
    }
    let dir = state.runs.dir.clone();
    let id = id.to_owned();
    tokio::task::spawn_blocking(move || read_kept_head(&dir, &id).map(|head| head.repo))
        .await
        .ok()
        .flatten()
}
