//! The peer routes and their single writer queue.
//!
//! `src/server/peers.ts` keeps the whole-tree peer pass and the four repo
//! actions on one FIFO queue.  The git work itself lives in
//! `canopy_core::peersync`; this module owns the server state around it:
//! settings and seen peers for the reads, coalescing background passes,
//! peer-state cards, and the HTTP refusal words.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::response::Response;
use canopy_core::actions::busy_with;
use canopy_core::peers::{self, Peer, PeerBranch, PeerRole, PeerSeen, PeerSettings, PeerState};
use canopy_core::peersync::{self, PassOptions, PassSeen, Take, WORKTREE_NOT_SYNCED};
use canopy_core::types::{LAUNCH_SOURCE, Repo};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};

use crate::app::AppState;
use crate::gate::GateCaller;
use crate::routes::{bun_json, object_body, repo_of};

const FETCH_CONCURRENCY: usize = 4;

#[derive(Debug)]
struct PeerRefusal {
    status: StatusCode,
    message: String,
}

impl PeerRefusal {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    fn response(self) -> Response {
        bun_json(self.status, json!({"error": self.message}))
    }
}

/// State shared by the GET route, a background pass and repo actions.
///
/// Tokio's mutex is deliberately the only writer gate.  A pass never calls
/// `sync_repo` outside this gate, and neither do take/track/seed.  That keeps
/// ref updates and WIP snapshots from racing one another when a page clicks
/// an action while the activity pass is starting.
pub struct PeerHub {
    queue: Arc<Mutex<()>>,
    pending_pass: Mutex<bool>,
    seen: RwLock<Vec<PeerSeen>>,
    states: RwLock<HashMap<String, PeerState>>,
    inited: Mutex<HashSet<String>>,
    /// each repo's diverged pairs already told, for `new_divergences`
    diverged_seen: Mutex<HashMap<String, HashSet<String>>>,
    /// where `ctl` is looked for; this process's PATH when unset
    ctl_path: std::sync::RwLock<Option<String>>,
}

impl Default for PeerHub {
    fn default() -> Self {
        Self::new()
    }
}

impl PeerHub {
    pub fn new() -> Self {
        Self {
            queue: Arc::new(Mutex::new(())),
            pending_pass: Mutex::new(false),
            seen: RwLock::new(Vec::new()),
            states: RwLock::new(HashMap::new()),
            inited: Mutex::new(HashSet::new()),
            diverged_seen: Mutex::new(HashMap::new()),
            ctl_path: std::sync::RwLock::new(None),
        }
    }

    /// The common FIFO turn used by peer routes and move-in's serialized
    /// peer fetch. Keeping one Tokio mutex here prevents those writers from
    /// racing refs or WIP snapshots.
    pub(crate) async fn turn(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.queue.lock().await
    }

    /// Attach the latest peer state before publishing a freshly scanned tree.
    pub(crate) async fn link(&self, repos: Vec<Repo>) -> Vec<Repo> {
        let states = self.states.read().await;
        peers::link_peers(repos, &states)
    }

    /// Coalesce a background pass, then run it behind any route action that
    /// already owns the queue.  The route answers 202 before this task gets
    /// to git, just as Bun's `refreshPeers` route does.
    pub async fn request_pass(self: &Arc<Self>, state: Arc<AppState>) {
        let mut pending = self.pending_pass.lock().await;
        if *pending {
            return;
        }
        *pending = true;
        let hub = Arc::clone(self);
        let mut turn = Box::pin(Arc::clone(&hub.queue).lock_owned());
        let reserved = match futures_util::poll!(&mut turn) {
            std::task::Poll::Ready(guard) => Some(guard),
            std::task::Poll::Pending => None,
        };
        // A second /sync request cannot observe pending=true until this pass
        // has registered its lock waiter (or taken the free lock).
        drop(pending);
        tokio::spawn(async move {
            // The first poll above either owns the free mutex now or has
            // registered this pass as a fair Tokio waiter before any later
            // route can call `turn`.
            let _turn = match reserved {
                Some(guard) => guard,
                None => turn.await,
            };
            if let Err(error) = hub.pass(&state).await {
                eprintln!("canopy: peer pass: {error}");
            }
            *hub.pending_pass.lock().await = false;
        });
    }

    async fn settings(state: &AppState) -> Result<PeerSettings, String> {
        configured_settings(&(state.config)()?.raw)
    }

    async fn pass(&self, state: &Arc<AppState>) -> Result<(), String> {
        let settings = Self::settings(state).await?;
        state.own_remotes.note_peers(&settings.peers);
        if settings.sync == "off" || settings.self_name.is_none() || settings.peers.is_empty() {
            return Ok(());
        }
        let dry = settings.sync == "dry";
        let repos = state.result.read().await.repos.clone();
        let repos: Vec<Repo> = repos
            .into_iter()
            .filter(|repo| peerable(repo, &state.root, state.stages.has_runner()))
            .filter(|repo| state.runs.runner.active_for(&repo.id).is_none())
            .collect();

        for repo in &repos {
            let mut inited = self.inited.lock().await;
            let already = inited.contains(&repo.path);
            if !already {
                peersync::init_repo(&repo.path, &repo.id, &settings.peers, dry).await;
                if !dry {
                    inited.insert(repo.path.clone());
                }
            }
        }

        let opts = Arc::new(PassOptions {
            self_name: settings.self_name.clone().unwrap_or_default(),
            peers: settings.peers.clone(),
            seed: settings.seed.clone(),
            dry,
            root: state.root.clone(),
            skip: state.stages.has_runner().then(|| {
                let skip: Arc<peersync::Skip> = Arc::new(|id: &str| id.starts_with("_incubator/"));
                skip
            }),
            ssh: None,
        });
        let ids = repos.iter().map(|repo| repo.id.clone()).collect();
        let result = peersync::sync_all(ids, opts, FETCH_CONCURRENCY).await;
        self.set_seen(state, result.seen).await;
        for (id, peer_state) in result.states {
            self.apply_state(state, &id, peer_state).await;
        }
        for failed in result.failed {
            eprintln!("canopy: peer clone failed: {}: {}", failed.id, failed.error);
        }
        for slip in result.slips {
            eprintln!(
                "canopy: peer fetch failed: {} {}: {}",
                slip.peer, slip.id, slip.error
            );
        }
        if !dry && !result.cloned.is_empty() {
            state.rescan().await?;
        }
        self.drop_missing(state).await;
        Ok(())
    }

    async fn set_seen(&self, state: &Arc<AppState>, after: Vec<PeerSeen>) {
        let changed = {
            let before = self.seen.read().await;
            seen_key(&before) != seen_key(&after)
        };
        *self.seen.write().await = after.clone();
        if changed {
            let _ = state
                .events
                .send(json!({"type":"peers", "seen": after}).to_string());
        }
    }

    async fn apply_state(&self, state: &Arc<AppState>, id: &str, peer_state: PeerState) {
        let changed = {
            let states = self.states.read().await;
            states
                .get(id)
                .map(|old| state_key(old) != state_key(&peer_state))
                .unwrap_or(true)
        };
        self.states
            .write()
            .await
            .insert(id.to_string(), peer_state.clone());
        if !changed {
            return;
        }
        let value = serde_json::to_value(&peer_state).unwrap_or(Value::Null);
        let next = {
            let mut board = state.result.write().await;
            let Some(repo) = board.repos.iter_mut().find(|repo| repo.id == id) else {
                return;
            };
            repo.peers = Some(value);
            repo.clone()
        };
        let fresh = new_divergences(
            &mut *self.diverged_seen.lock().await,
            id,
            &peer_state.diverged,
            peer_state.error.is_some(),
        );
        for d in fresh {
            self.notify_diverged(id, &d);
        }
        let _ = state
            .events
            .send(json!({"type":"repo", "repo": &next}).to_string());
        state.branches.collisions.on_repo(&next);
        let moved = !peer_state.moved.is_empty()
            || peer_state.upstreams.as_ref().is_some_and(|u| !u.is_empty());
        if moved {
            // a peer moved a branch here: the card's status follows it, on
            // the same per-repo wait as a file event's (`scheduleRefresh`)
            state.watchers.refresh_soon(state, id);
        }
    }

    /// `notifyDiverged`: a soft notice through `ctl`, best effort, since
    /// `ctl` is there only where _control is installed.
    fn notify_diverged(&self, id: &str, d: &PeerBranch) {
        let path = self
            .ctl_path
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(ctl) = canopy_core::exec::which_in("ctl", path.as_deref()) else {
            return;
        };
        let text = format!(
            "{id}: {} diverged from {} ({} here, {} there)",
            d.branch, d.peer, d.behind, d.ahead
        );
        tokio::spawn(async move {
            let opts = canopy_core::exec::ExecOptions {
                timeout_ms: Some(10_000),
                ..Default::default()
            };
            let _ =
                canopy_core::exec::exec(&[ctl.as_str(), "notify", "soft", text.as_str()], &opts)
                    .await;
        });
    }

    async fn drop_missing(&self, state: &Arc<AppState>) {
        let ids: HashSet<String> = state
            .result
            .read()
            .await
            .repos
            .iter()
            .map(|repo| repo.id.clone())
            .collect();
        self.states.write().await.retain(|id, _| ids.contains(id));
    }

    async fn action(
        &self,
        state: &Arc<AppState>,
        repo: Repo,
        body: Value,
    ) -> Result<Value, PeerRefusal> {
        if !peerable(&repo, &state.root, state.stages.has_runner()) {
            return Err(PeerRefusal::new(
                StatusCode::BAD_REQUEST,
                if peersync::is_linked_worktree(&repo.path) {
                    WORKTREE_NOT_SYNCED
                } else {
                    "peer sync covers local repos under the launch root"
                },
            ));
        }
        let Some(action) = body.get("action").and_then(Value::as_str) else {
            return Err(PeerRefusal::new(
                StatusCode::BAD_REQUEST,
                format!(
                    "unknown action: {}",
                    canopy_core::js::field(&body, "action")
                ),
            ));
        };
        if !matches!(action, "sync" | "take" | "track" | "seed") {
            return Err(PeerRefusal::new(
                StatusCode::BAD_REQUEST,
                format!("unknown action: {action}"),
            ));
        }
        let settings = Self::settings(state)
            .await
            .map_err(|error| PeerRefusal::new(StatusCode::INTERNAL_SERVER_ERROR, error))?;
        let Some(self_name) = settings.self_name.clone() else {
            return Err(PeerRefusal::new(
                StatusCode::BAD_REQUEST,
                "peers are not set up: no self in the config",
            ));
        };
        if settings.sync == "off" {
            return Err(PeerRefusal::new(StatusCode::CONFLICT, "peer sync is off"));
        }
        let need_peer = matches!(action, "take" | "track");
        let peer_name = body.get("peer").and_then(Value::as_str).unwrap_or("");
        let branch = body.get("branch").and_then(Value::as_str).unwrap_or("");
        if need_peer && peer_name.is_empty() {
            return Err(PeerRefusal::new(
                StatusCode::BAD_REQUEST,
                "peer is required",
            ));
        }
        if need_peer && branch.is_empty() {
            return Err(PeerRefusal::new(
                StatusCode::BAD_REQUEST,
                "branch is required",
            ));
        }
        let peer = settings.peers.iter().find(|peer| peer.name == peer_name);
        if need_peer && peer.is_none() {
            return Err(PeerRefusal::new(
                StatusCode::NOT_FOUND,
                format!("unknown peer: {peer_name}"),
            ));
        }
        if let Some(run) = state.runs.runner.active_for(&repo.id) {
            return Err(PeerRefusal::new(
                StatusCode::CONFLICT,
                busy_with(&repo.name, &run.verb),
            ));
        }
        if state.flows.seen.verb_for(&repo.id).is_some() {
            return Err(PeerRefusal::new(
                StatusCode::CONFLICT,
                "a workflow is running here",
            ));
        }

        // Validation precedes the queue. Only the Git operations hold the turn.
        let take = {
            let _turn = self.turn().await;
            let dry = settings.sync == "dry";
            let mut take: Option<Take> = None;
            match action {
                "sync" => {
                    peersync::init_repo(&repo.path, &repo.id, &settings.peers, dry).await;
                    let opts = Arc::new(PassOptions {
                        self_name,
                        peers: settings.peers.clone(),
                        seed: settings.seed.clone(),
                        dry,
                        root: state.root.clone(),
                        skip: None,
                        ssh: None,
                    });
                    let seen = Arc::new(PassSeen::default());
                    let result = peersync::sync_repo(&repo.id, opts, seen.clone()).await;
                    self.apply_state(state, &repo.id, result).await;
                }
                "take" => {
                    take = Some(
                        peersync::take_wip(&repo.path, peer_name, branch)
                            .await
                            .map_err(|error| PeerRefusal::new(StatusCode::CONFLICT, error))?,
                    );
                }
                "track" => {
                    peersync::track_branch(&repo.path, peer_name, branch)
                        .await
                        .map_err(|error| PeerRefusal::new(StatusCode::CONFLICT, error))?;
                }
                "seed" => {
                    peersync::seed_repo(&repo.path, &repo.id, &settings.peers, &settings.seed, dry)
                        .await;
                }
                _ => unreachable!(),
            }
            take
        };
        let mut fresh = self.refresh_and_broadcast(state, &repo.id).await?;
        if let Some(take) = take {
            fresh["take"] = json!(take);
        }
        Ok(fresh)
    }

    async fn refresh_and_broadcast(
        &self,
        state: &Arc<AppState>,
        id: &str,
    ) -> Result<Value, PeerRefusal> {
        let old = state
            .result
            .read()
            .await
            .repos
            .iter()
            .find(|repo| repo.id == id)
            .cloned()
            .ok_or_else(|| {
                PeerRefusal::new(StatusCode::NOT_FOUND, format!("unknown repo: {id}"))
            })?;
        let fresh =
            canopy_core::scan::refresh_repo(&old, Some(state.own_remotes.tips(&old.path))).await;
        let mut board = state.result.write().await;
        let Some(slot) = board.repos.iter_mut().find(|repo| repo.id == id) else {
            return Err(PeerRefusal::new(
                StatusCode::NOT_FOUND,
                format!("unknown repo: {id}"),
            ));
        };
        slot.status = fresh.status;
        slot.error = fresh.error;
        if let Some(peer_state) = self.states.read().await.get(id).cloned() {
            slot.peers = serde_json::to_value(peer_state).ok();
        }
        let next = slot.clone();
        let _ = state
            .events
            .send(json!({"type":"repo", "repo": next}).to_string());
        Ok(serde_json::to_value(next).unwrap_or(Value::Null))
    }
}

/// `newDivergences`: the pairs in a repo's new state not told yet. `seen`
/// keeps exactly the pairs diverged now, so one that settles and diverges
/// again is told again; a state that errored may have stopped before it
/// compared anything, so its short list forgets nothing.
fn new_divergences(
    seen: &mut HashMap<String, HashSet<String>>,
    id: &str,
    diverged: &[PeerBranch],
    errored: bool,
) -> Vec<PeerBranch> {
    let had = seen.get(id);
    let mut now: HashSet<String> = if errored {
        had.cloned().unwrap_or_default()
    } else {
        HashSet::new()
    };
    let mut fresh = Vec::new();
    for d in diverged {
        let key = format!("{} {}", d.branch, d.peer);
        if !had.is_some_and(|h| h.contains(&key)) {
            fresh.push(d.clone());
        }
        now.insert(key);
    }
    if now.is_empty() {
        seen.remove(id);
    } else {
        seen.insert(id.to_string(), now);
    }
    fresh
}

fn state_key(state: &PeerState) -> Value {
    let mut value = serde_json::to_value(state).unwrap_or(Value::Null);
    if let Value::Object(object) = &mut value {
        object.remove("at");
    }
    value
}

/// The Bun server's test-only `CANOPY_PEERS_JSON` hook deliberately bypasses
/// config normalization so a local folder can stand in for an SSH peer
/// (`alias: null`).  Keep that escape hatch scoped to NODE_ENV=test; a normal
/// server always uses the validated config path above.
pub(crate) fn configured_settings(raw: &Value) -> Result<PeerSettings, String> {
    if std::env::var("NODE_ENV").ok().as_deref() == Some("test")
        && let Ok(raw) = std::env::var("CANOPY_PEERS_JSON")
        && !raw.is_empty()
    {
        return test_settings(&raw);
    }
    Ok(peers::peer_settings(raw))
}

fn test_settings(raw: &str) -> Result<PeerSettings, String> {
    let value: Value = serde_json::from_str(raw).map_err(|error| error.to_string())?;
    let object = value
        .as_object()
        .ok_or_else(|| "peer settings must be an object".to_string())?;
    let self_name = object.get("self").and_then(Value::as_str).map(String::from);
    let sync = match object.get("peerSync").and_then(Value::as_str) {
        Some("on") => "on",
        Some("dry") => "dry",
        _ => "off",
    };
    let seed = object
        .get("seed")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let peers = object
        .get("peers")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(|value| {
                    let object = value.as_object()?;
                    let name = object.get("name")?.as_str()?.to_string();
                    let root = object.get("root")?.as_str()?.to_string();
                    let alias = object.get("alias").and_then(|alias| match alias {
                        Value::Null => None,
                        Value::String(alias) => Some(alias.clone()),
                        _ => None,
                    });
                    let role = if object.get("role").and_then(Value::as_str) == Some("mirror") {
                        PeerRole::Mirror
                    } else {
                        PeerRole::Git
                    };
                    let repos = object.get("repos").and_then(Value::as_array).map(|values| {
                        values
                            .iter()
                            .filter_map(Value::as_str)
                            .filter(|glob| !glob.is_empty())
                            .map(String::from)
                            .collect()
                    });
                    Some(Peer {
                        name,
                        alias,
                        root,
                        role,
                        repos,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(PeerSettings {
        self_name,
        peers,
        seed,
        sync,
    })
}

fn seen_key(seen: &[PeerSeen]) -> Vec<Value> {
    let mut values: Vec<Value> = seen
        .iter()
        .map(|entry| {
            json!({
                "name": entry.name,
                "ok": entry.ok,
                "error": entry.error,
            })
        })
        .collect();
    values.sort_by_key(|value| value["name"].as_str().unwrap_or("").to_string());
    values
}

/// A peer pass only touches local launch-root checkouts that are not already
/// represented by another source. Seeds and linked worktrees share refs with
/// a different owner and are therefore left to that owner's card.
pub(crate) fn peerable(repo: &Repo, root: &str, seeds_stay_home: bool) -> bool {
    repo.source == LAUNCH_SOURCE
        && repo.host.is_none()
        && repo.forge.is_none()
        && repo.error.is_none()
        && (!seeds_stay_home
            || (!repo.id.starts_with("_incubator/")
                && !repo.path.starts_with(&format!("{root}/_incubator/"))))
        && !peersync::is_linked_worktree(&repo.path)
}

/// `GET /api/peers`.
pub async fn get(State(state): State<Arc<AppState>>) -> Response {
    let settings = match PeerHub::settings(&state).await {
        Ok(settings) => settings,
        Err(error) => return bun_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error": error})),
    };
    let seen = state.peer_hub.seen.read().await.clone();
    bun_json(
        StatusCode::OK,
        json!({
            "self": settings.self_name,
            "peers": settings.peers,
            "seen": seen,
            "sync": settings.sync,
            "root": state.root,
        }),
    )
}

/// `POST /api/peers/sync`: queue and answer without waiting for git.
pub async fn sync(State(state): State<Arc<AppState>>) -> Response {
    state.peer_hub.request_pass(state.clone()).await;
    bun_json(StatusCode::ACCEPTED, json!({}))
}

/// `POST /api/repos/peer?id=`.
pub async fn repo_peer(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    caller: Option<axum::Extension<GateCaller>>,
    body: Bytes,
) -> Response {
    let repo = match repo_of(&state, &uri, caller.as_ref()).await {
        Ok(repo) => repo,
        Err(response) => return *response,
    };
    // `postRepoPeer` refuses the card before it reads JSON.  Besides matching
    // the status, this keeps a malformed body from disclosing whether a
    // linked worktree is peerable.
    if !peerable(&repo, &state.root, state.stages.has_runner()) {
        return PeerRefusal::new(
            StatusCode::BAD_REQUEST,
            if peersync::is_linked_worktree(&repo.path) {
                WORKTREE_NOT_SYNCED
            } else {
                "peer sync covers local repos under the launch root"
            },
        )
        .response();
    }
    let body = match object_body(&body) {
        Ok(body) => Value::Object(body),
        Err(_) => return bun_json(StatusCode::BAD_REQUEST, json!({"error": "malformed body"})),
    };
    match state.peer_hub.action(&state, repo, body).await {
        Ok(body) => bun_json(StatusCode::OK, body),
        Err(error) => error.response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peerable_rejects_remote_forge_and_seed_cards() {
        let base = Repo {
            id: "app".into(),
            path: "/root/app".into(),
            source: LAUNCH_SOURCE.into(),
            ..Repo::default()
        };
        assert!(peerable(&base, "/root", true));
        let mut remote = base.clone();
        remote.host = Some("mini".into());
        assert!(!peerable(&remote, "/root", true));
        let mut forge = base.clone();
        forge.forge = Some(json!({}));
        assert!(!peerable(&forge, "/root", true));
        let mut seed = base;
        seed.id = "_incubator/app".into();
        assert!(!peerable(&seed, "/root", true));
        assert!(peerable(&seed, "/root", false));
    }

    #[test]
    fn state_and_seen_keys_ignore_only_timestamps() {
        let a = PeerSeen {
            name: "mini".into(),
            ok: true,
            at: 1,
            error: None,
        };
        let b = PeerSeen { at: 2, ..a.clone() };
        assert_eq!(seen_key(&[a]), seen_key(&[b]));
        let one = PeerState {
            at: 1,
            ..PeerState::default()
        };
        let mut two = one.clone();
        two.at = 2;
        assert_eq!(state_key(&one), state_key(&two));
    }

    #[test]
    fn test_settings_hook_keeps_a_local_null_alias() {
        let settings = test_settings(
            r#"{"self":"mac","peerSync":"on","seed":[],"peers":[{"name":"mini","alias":null,"root":"/tmp/peer","role":"git"}]}"#,
        )
        .unwrap();
        assert_eq!(settings.self_name.as_deref(), Some("mac"));
        assert_eq!(settings.sync, "on");
        assert_eq!(settings.peers[0], Peer::local("mini", "/tmp/peer"));
    }

    fn branch(name: &str, ahead: u64) -> PeerBranch {
        PeerBranch {
            branch: name.into(),
            peer: "mini".into(),
            ahead,
            behind: 1,
        }
    }

    #[test]
    fn a_divergence_is_new_once_and_again_after_it_settled() {
        let (main, feat) = (branch("main", 1), branch("feat", 2));
        let mut seen = HashMap::new();
        assert_eq!(
            new_divergences(&mut seen, "app", std::slice::from_ref(&main), false),
            vec![main.clone()]
        );
        assert!(new_divergences(&mut seen, "app", std::slice::from_ref(&main), false).is_empty());
        // main settled (a merge, a fast-forward), feat diverged
        assert_eq!(
            new_divergences(&mut seen, "app", std::slice::from_ref(&feat), false),
            vec![feat.clone()]
        );
        assert!(new_divergences(&mut seen, "app", &[], false).is_empty());
        assert_eq!(
            new_divergences(&mut seen, "app", &[main.clone(), feat.clone()], false),
            vec![main, feat]
        );
    }

    #[test]
    fn a_state_that_errored_keeps_what_was_seen() {
        let main = branch("main", 1);
        let mut seen = HashMap::new();
        assert_eq!(
            new_divergences(&mut seen, "app", std::slice::from_ref(&main), false),
            vec![main.clone()]
        );
        assert!(new_divergences(&mut seen, "app", &[], true).is_empty());
        assert!(new_divergences(&mut seen, "app", std::slice::from_ref(&main), false).is_empty());
    }

    #[test]
    fn one_repos_divergences_never_speak_for_anothers() {
        let main = branch("main", 1);
        let mut seen = HashMap::new();
        assert_eq!(
            new_divergences(&mut seen, "a", std::slice::from_ref(&main), false),
            vec![main.clone()]
        );
        assert_eq!(
            new_divergences(&mut seen, "a b", std::slice::from_ref(&main), false),
            vec![main.clone()]
        );
        assert!(new_divergences(&mut seen, "a b", &[], false).is_empty());
        assert!(new_divergences(&mut seen, "a", std::slice::from_ref(&main), false).is_empty());
    }

    /// A pass's state: a new divergence is told through ctl once, the card
    /// is broadcast with it, and a branch a peer moved here brings the
    /// card's status read again.
    #[tokio::test]
    async fn a_pass_tells_a_divergence_once_and_rereads_a_moved_repo() {
        use crate::keeper::testkit::{Opts, scratch, serve};
        use canopy_core::exec::{ExecOptions, exec};
        use canopy_core::peers::Moved;

        let (dir, root, config) = scratch();
        let app = format!("{root}/app");
        std::fs::create_dir_all(&app).unwrap();
        for args in [
            vec!["git", "-C", &app, "init", "-q", "-b", "main"],
            vec![
                "git",
                "-C",
                &app,
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "one",
            ],
        ] {
            assert_eq!(exec(&args, &ExecOptions::default()).await.code, 0);
        }
        let server = serve(&root, &config, Opts::default()).await;
        let state = &server.state;
        state.rescan().await.unwrap();
        let id = state
            .result
            .read()
            .await
            .repos
            .iter()
            .find(|r| r.path == app)
            .map(|r| r.id.clone())
            .expect("the repo on the board");

        // a ctl stand-in that logs its calls, so no notice reaches anyone
        let bin = dir.path().join("ctlbin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = dir.path().join("ctl.log");
        let ctl = bin.join("ctl");
        std::fs::write(
            &ctl,
            format!("#!/bin/sh\necho \"$@\" >> '{}'\n", log.display()),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&ctl, std::fs::Permissions::from_mode(0o755)).unwrap();
        let hub = &state.peer_hub;
        *hub.ctl_path.write().unwrap() = Some(bin.to_string_lossy().into_owned());
        let lines = || {
            std::fs::read_to_string(&log)
                .map(|t| t.lines().map(String::from).collect::<Vec<_>>())
                .unwrap_or_default()
        };
        let wait = async |what: &str, ok: &dyn Fn() -> bool| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !ok() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "gave up waiting for {what}"
                );
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        };

        let mut events = state.events.subscribe();
        let diverged = PeerState {
            diverged: vec![branch("main", 2)],
            at: 1,
            ..PeerState::default()
        };
        hub.apply_state(state, &id, diverged.clone()).await;
        wait("the notice", &|| !lines().is_empty()).await;
        assert_eq!(
            lines(),
            vec![format!(
                "notify soft {id}: main diverged from mini (1 here, 2 there)"
            )]
        );
        let frame: Value = serde_json::from_str(&events.recv().await.unwrap()).unwrap();
        assert_eq!(frame["type"], "repo");
        assert_eq!(frame["repo"]["peers"]["diverged"][0]["branch"], "main");

        // the same divergence on a later pass, then the same pair with a new
        // count: neither is told again
        hub.apply_state(
            state,
            &id,
            PeerState {
                at: 2,
                ..diverged.clone()
            },
        )
        .await;
        hub.apply_state(
            state,
            &id,
            PeerState {
                diverged: vec![branch("main", 3)],
                at: 3,
                ..PeerState::default()
            },
        )
        .await;
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(lines().len(), 1);

        // a peer moved main here: the card's status is read again, and the
        // file written after the last read shows on it
        std::fs::write(format!("{app}/new.txt"), "x").unwrap();
        while events.try_recv().is_ok() {}
        hub.apply_state(
            state,
            &id,
            PeerState {
                moved: vec![Moved {
                    branch: "main".into(),
                    from: "a".into(),
                    to: "b".into(),
                    peer: "mini".into(),
                }],
                at: 4,
                ..PeerState::default()
            },
        )
        .await;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let text = tokio::time::timeout(left, events.recv())
                .await
                .expect("a re-read before the deadline")
                .unwrap();
            let frame: Value = serde_json::from_str(&text).unwrap();
            let files = frame["repo"]["status"]["files"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            if frame["type"] == "repo" && files.iter().any(|f| f["path"] == "new.txt") {
                break;
            }
        }
        server.stop().await;
    }

    #[tokio::test]
    async fn route_queue_is_fifo_for_a_pass_and_multiple_actions() {
        use crate::keeper::testkit::{Opts, scratch, serve};
        use futures_util::{FutureExt, poll};

        let (_dir, root, config) = scratch();
        let server = serve(&root, &config, Opts::default()).await;
        let hub = &server.state.peer_hub;
        let holder = hub.turn().await;

        hub.request_pass(server.state.clone()).await;
        let mut first_action = Box::pin(hub.turn());
        assert!(poll!(&mut first_action).is_pending());
        hub.request_pass(server.state.clone()).await;
        let mut second_action = Box::pin(hub.turn());
        assert!(poll!(&mut second_action).is_pending());

        drop(holder);
        let first = tokio::time::timeout(std::time::Duration::from_secs(5), first_action)
            .await
            .expect("the pass ran before the first action");
        assert!(!*hub.pending_pass.lock().await);
        assert!(poll!(&mut second_action).is_pending());
        drop(first);
        drop(
            second_action
                .now_or_never()
                .expect("the duplicate pass did not queue between actions"),
        );
        server.stop().await;
    }
}
