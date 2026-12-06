//! The repo behind a run, flow, shell or task named in a scoped HTTP request.
use crate::app::AppState;
use canopy_core::runlog::{is_run_id, read_kept_head};
use canopy_core::term::is_term_id;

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

/// The supervisor keeps both saved records and the latest tmux pane list.
pub(crate) async fn task_repo(state: &AppState, id: &str) -> Option<String> {
    if !state.gates.tmux || !is_term_id(id) {
        return None;
    }
    let mut hub = state.tasks.lock().await;
    hub.start().await;
    hub.repo_of(id)
}

/// Whether `id` is this backend's repo-less ranger session.
pub(crate) fn ranger_ref(state: &AppState, id: &str) -> bool {
    id == state.ranger.term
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
