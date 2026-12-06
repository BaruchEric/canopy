//! Background fetching and the remotes used to calculate a card's tip.
use crate::app::AppState;
use canopy_core::exec::git;
use canopy_core::git::fetch_repo;
use canopy_core::meta::list_remotes;
use canopy_core::peers::{NO_PUSH, Peer, peer_url};
use canopy_core::scan::is_seed_path;
use canopy_core::types::{Repo, SourcePlace};
use futures_util::{StreamExt, stream};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

#[derive(Default)]
struct Cache {
    peers: Vec<Peer>,
    names: HashMap<String, Vec<String>>,
    revision: u64,
}

#[derive(Default)]
pub(crate) struct OwnRemotes(Mutex<Cache>);

impl OwnRemotes {
    pub fn note_peers(&self, peers: &[Peer]) {
        let mut peers = peers.to_vec();
        peers.sort_by(|a, b| a.name.cmp(&b.name));
        let mut cache = self.0.lock().unwrap();
        if peers != cache.peers {
            cache.peers = peers;
            cache.names.clear();
            cache.revision += 1;
        }
    }

    pub fn invalidate(&self) {
        let mut cache = self.0.lock().unwrap();
        cache.names.clear();
        cache.revision += 1;
    }

    pub fn tips(&self, path: &str) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .names
            .get(path)
            .cloned()
            .unwrap_or_default()
    }

    async fn learn(&self, state: &AppState, repo: &Repo) -> (Vec<String>, bool) {
        loop {
            let (revision, peers) = {
                let cache = self.0.lock().unwrap();
                if let Some(names) = cache.names.get(&repo.path) {
                    return (names.clone(), false);
                }
                (cache.revision, cache.peers.clone())
            };
            state.access.github_login().await;
            let candidates = state
                .access
                .own_remotes(&list_remotes(&repo.path).await)
                .await;
            let mut names = Vec::new();
            for name in candidates {
                if let Some(peer) = peers.iter().find(|peer| peer.name == name)
                    && is_peer_remote(repo, peer).await
                {
                    continue;
                }
                names.push(name);
            }
            let mut cache = self.0.lock().unwrap();
            if revision == cache.revision {
                cache.names.insert(repo.path.clone(), names.clone());
                return (names, true);
            }
        }
    }
}

async fn is_peer_remote(repo: &Repo, peer: &Peer) -> bool {
    let url = git(&repo.path, &["remote", "get-url", &peer.name]).await;
    if url.code == 0 && canopy_core::pathx::js_trim(&url.stdout) == peer_url(peer, &repo.id) {
        return true;
    }
    let marker = git(
        &repo.path,
        &["config", "--get", &format!("remote.{}.pushurl", peer.name)],
    )
    .await;
    marker.code == 0 && canopy_core::pathx::js_trim(&marker.stdout) == NO_PUSH
}

async fn fetch_local(state: &AppState) {
    let repos = {
        let board = state.result.read().await;
        let local: HashSet<_> = board
            .sources
            .iter()
            .filter(|s| matches!(s.source.place, SourcePlace::Local { .. }))
            .map(|s| &s.source.id)
            .collect();
        board
            .repos
            .iter()
            .filter(|r| {
                local.contains(&r.source)
                    && r.forge.is_none()
                    && r.error.as_deref().is_none_or(str::is_empty)
                    && r.remotes
                        .as_ref()
                        .is_some_and(|remotes| !remotes.is_empty())
                    && !(state.stages.has_runner() && is_seed_path(&state.root, &r.path))
            })
            .cloned()
            .collect::<Vec<_>>()
    };
    stream::iter(repos)
        .for_each_concurrent(4, |repo| async move {
            let (names, learned) = state.own_remotes.learn(state, &repo).await;
            if names.is_empty() || state.runs.runner.active_for(&repo.id).is_some() {
                return;
            }
            let (moved, _) = fetch_repo(&repo.path, Some(&names)).await;
            if moved || learned {
                crate::runs::read_status(state, &repo.id, false).await;
            }
        })
        .await;
}

async fn refresh_remote(state: &AppState) -> Result<(), String> {
    let sources = state.result.read().await.sources.clone();
    if sources
        .iter()
        .any(|s| matches!(s.source.place, SourcePlace::Forgejo { .. }))
    {
        state.scan(crate::tree::ScanSelection::Forges).await?;
    }
    let remote: HashSet<_> = sources
        .iter()
        .filter(|s| matches!(s.source.place, SourcePlace::Ssh { .. }))
        .map(|s| &s.source.id)
        .collect();
    let ids = state
        .result
        .read()
        .await
        .repos
        .iter()
        .filter(|r| remote.contains(&r.source))
        .map(|r| r.id.clone())
        .collect::<Vec<_>>();
    stream::iter(ids)
        .for_each_concurrent(4, |id| async move {
            crate::runs::read_status(state, &id, false).await;
        })
        .await;
    Ok(())
}

/// Remote activity first runs three seconds after startup, then every five minutes.
pub(crate) async fn run(state: std::sync::Weak<AppState>) {
    use tokio::time::{Duration, Instant};
    let every = Duration::from_secs(300);
    let mut tick = tokio::time::interval_at(Instant::now() + every, every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tokio::time::sleep(Duration::from_secs(3)).await;
    let mut first = true;
    loop {
        let Some(live) = state.upgrade() else { return };
        if !first {
            let result = match refresh_remote(&live).await {
                Ok(()) => canopy_core::health::ProbeResult::Ok { detail: None },
                Err(why) => canopy_core::health::ProbeResult::Down { why, detail: None },
            };
            if let Some(health) = live.health.get() {
                crate::selfcheck::pass_report(
                    &health.hub,
                    "canopy:remote",
                    "remote repos refresh",
                    result,
                );
            }
        }
        first = false;
        if live.access.retry_login().await {
            live.own_remotes.invalidate();
        }
        let seeds = live
            .result
            .read()
            .await
            .repos
            .iter()
            .filter(|repo| {
                repo.source == canopy_core::types::LAUNCH_SOURCE
                    && canopy_core::trigger::is_seed_repo_id(&repo.id)
            })
            .map(|repo| repo.path.clone())
            .collect::<Vec<_>>();
        live.inc_keeper.sync_seed_mirrors(&seeds).await;
        let report = match (live.config)() {
            Ok(cfg) => {
                if canopy_core::store::flag(&cfg.raw, "fetch", true) {
                    fetch_local(&live).await;
                }
                live.peer_hub.request_pass(live.clone()).await;
                // The accepted pass registers its FIFO turn before returning.
                drop(live.peer_hub.turn().await);
                crate::github::refresh_pulls(&live).await;
                canopy_core::health::ProbeResult::Ok { detail: None }
            }
            Err(why) => canopy_core::health::ProbeResult::Down { why, detail: None },
        };
        if let Some(health) = live.health.get() {
            crate::selfcheck::pass_report(
                &health.hub,
                "canopy:activity",
                "fetch and pull request pass",
                report,
            );
        }
        drop(live);
        tick.tick().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_order_preserves_tips_but_a_changed_root_or_recovered_login_clears_them() {
        let own = OwnRemotes::default();
        let a = Peer::local("a", "/one");
        let b = Peer::local("b", "/two");
        own.note_peers(&[b.clone(), a.clone()]);
        own.0
            .lock()
            .unwrap()
            .names
            .insert("repo".into(), vec!["origin".into()]);
        own.note_peers(&[a.clone(), b.clone()]);
        assert_eq!(own.tips("repo"), ["origin"]);
        own.note_peers(&[a, Peer::local("b", "/new")]);
        assert!(own.tips("repo").is_empty());
        own.0
            .lock()
            .unwrap()
            .names
            .insert("repo".into(), vec!["origin".into()]);
        own.invalidate();
        assert!(own.tips("repo").is_empty());
    }

    #[tokio::test]
    async fn a_user_remote_with_a_peers_name_is_excluded_only_by_url_or_marker() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        assert_eq!(git(path, &["init", "-q"]).await.code, 0);
        let repo = Repo {
            id: "app".into(),
            path: path.into(),
            ..Default::default()
        };
        let peer = Peer::local("mirror", "/peer");
        assert_eq!(
            git(path, &["remote", "add", "mirror", "/elsewhere"])
                .await
                .code,
            0
        );
        assert!(!is_peer_remote(&repo, &peer).await);
        assert_eq!(
            git(
                path,
                &["remote", "set-url", "mirror", &peer_url(&peer, "app")]
            )
            .await
            .code,
            0
        );
        assert!(is_peer_remote(&repo, &peer).await);
        assert_eq!(
            git(path, &["remote", "set-url", "mirror", "/elsewhere"])
                .await
                .code,
            0
        );
        assert_eq!(
            git(path, &["config", "remote.mirror.pushurl", NO_PUSH])
                .await
                .code,
            0
        );
        assert!(is_peer_remote(&repo, &peer).await);
    }
}
