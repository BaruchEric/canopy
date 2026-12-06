//! Owns a launcher's jobs and detached processes for one server or CLI.
use super::{LaunchRepo, LauncherError, LauncherJobs, processes::Processes, repo_dir, state};
use crate::launch::{BuildRef, build_key, parse_build_key};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

type BuildLocks = HashMap<(String, String), Weak<AsyncMutex<()>>>;

pub struct Launcher {
    pub jobs: Arc<LauncherJobs>,
    processes: Arc<Processes>,
    emit: Arc<dyn Fn(Value) + Send + Sync>,
    locks: Mutex<BuildLocks>,
}

impl Launcher {
    pub fn new(emit: impl Fn(Value) + Send + Sync + 'static) -> Self {
        let emit: Arc<dyn Fn(Value) + Send + Sync> = Arc::new(emit);
        let jobs_emit = emit.clone();
        Self {
            jobs: LauncherJobs::new(move |frame| jobs_emit(frame)),
            processes: Processes::new(emit.clone()),
            emit,
            locks: Default::default(),
        }
    }

    pub(super) async fn turn(&self, repo: LaunchRepo<'_>, key: &str) -> OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self.locks.lock().unwrap();
            locks.retain(|_, lock| lock.strong_count() != 0);
            let slot = locks.entry((repo.path.into(), key.into())).or_default();
            slot.upgrade().unwrap_or_else(|| {
                let lock = Arc::new(AsyncMutex::new(()));
                *slot = Arc::downgrade(&lock);
                lock
            })
        };
        lock.lock_owned().await
    }

    pub async fn builds(&self, config: &str, repo: LaunchRepo<'_>, settings: &Value) -> Vec<Value> {
        super::builds(config, repo.path, repo.host.is_some(), settings, |key| {
            self.processes.running(repo.path, key)
        })
        .await
    }

    pub async fn build(
        &self,
        config: &str,
        repo: LaunchRepo<'_>,
        reference: &BuildRef,
        settings: &Value,
    ) -> Result<Value, LauncherError> {
        let _turn = self.turn(repo, &build_key(reference)).await;
        self.jobs.build(config, &repo, reference, settings).await
    }

    pub async fn launch(
        &self,
        config: &str,
        repo: LaunchRepo<'_>,
        key: &str,
        settings: &Value,
    ) -> Result<Value, LauncherError> {
        let _turn = self.turn(repo, key).await;
        self.processes.launch(config, repo, key, settings).await
    }

    pub fn halt(&self, repo: LaunchRepo<'_>, key: &str) -> bool {
        self.processes.stop(repo.path, key)
    }

    pub async fn remove(
        &self,
        config: &str,
        repo: LaunchRepo<'_>,
        key: &str,
    ) -> Result<(), LauncherError> {
        let reference = parse_build_key(key)
            .ok_or_else(|| LauncherError::new(400, format!("not a build: {key}")))?;
        if reference == BuildRef::Local {
            return Err(LauncherError::new(
                400,
                "the checkout itself is not canopy's to remove",
            ));
        }
        let _turn = self.turn(repo, key).await;
        self.jobs.refuse_busy(repo.id, key)?;
        self.halt(repo, key);
        let dir = repo_dir(config, repo.path).await;
        let _commit = if matches!(reference, BuildRef::Release { .. }) {
            Some(
                state::release_lock(&dir)
                    .await
                    .map_err(|e| LauncherError::new(500, e))?,
            )
        } else {
            None
        };
        match reference {
            BuildRef::Pr { number } => {
                let location =
                    crate::pathx::join(&dir, &format!("pr/{}", crate::js::number_string(number)));
                crate::worktree::remove_run_tree(repo.path, &location, None, None)
                    .await
                    .map_err(|e| LauncherError::new(500, e))?;
            }
            BuildRef::Release { tag } => {
                let location = crate::pathx::join(&dir, &format!("release/{tag}"));
                match tokio::fs::remove_dir_all(&location).await {
                    Ok(()) => (),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    Err(e) => return Err(LauncherError::new(500, e.to_string())),
                }
            }
            BuildRef::Local => unreachable!(),
        }
        let owned = key.to_string();
        state::update(&dir, move |state| {
            for group in ["builds", "launches"] {
                if let Some(map) = state[group].as_object_mut() {
                    map.remove(&owned);
                }
            }
        })
        .await
        .map_err(|e| LauncherError::new(500, e))?;
        (self.emit)(json!({"type":"builds","repoId":repo.id,"what":"removed","build":key}));
        Ok(())
    }

    pub async fn shutdown(&self) {
        self.jobs.shutdown();
        tokio::join!(self.jobs.idle(), self.processes.shutdown());
    }
}
