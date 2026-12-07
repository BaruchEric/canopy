//! Cache Compose's project list independently of the writer mutation queue.
use super::writer::Writer;
use crate::{
    config::ServiceEnv,
    stacks::{SshStacks, StackRunner},
};
use canopy_core::{
    secretfile::{SecretStack, stack_for},
    types::now_ms,
};
use serde_json::{Value, json};
use tokio::sync::{Mutex, RwLock};

#[derive(Default, Clone)]
pub(super) struct Listing {
    pub projects: Vec<SecretStack>,
    pub error: Option<String>,
    updated: Option<i64>,
}

pub(super) struct Projects {
    runner: Result<Box<dyn StackRunner>, String>,
    listing: RwLock<Listing>,
    refreshing: Mutex<()>,
}

impl Projects {
    /// `runner` stands in for the restart key's ssh; without one the key
    /// must be in place.
    pub async fn new(env: &ServiceEnv, runner: Option<Box<dyn StackRunner>>) -> Self {
        let key = env.restart_dir.join("key");
        let runner = if let Some(runner) = runner {
            Ok(runner)
        } else if tokio::fs::metadata(&key).await.is_ok() {
            Ok(Box::new(SshStacks::new(env)) as Box<dyn StackRunner>)
        } else {
            Err(format!(
                "no canopy-restart key at {}; run scripts/restart-setup.sh on the mini, then redeploy",
                key.display()
            ))
        };
        Self {
            runner,
            listing: RwLock::default(),
            refreshing: Mutex::new(()),
        }
    }

    pub async fn snapshot(&self) -> Listing {
        self.listing.read().await.clone()
    }

    pub async fn refresh(&self, force: bool) {
        let _turn = self.refreshing.lock().await;
        let runner = match &self.runner {
            Ok(r) => r,
            Err(why) => {
                self.listing.write().await.error = Some(why.clone());
                return;
            }
        };
        if !force
            && self
                .listing
                .read()
                .await
                .updated
                .is_some_and(|at| now_ms() - at < 300_000)
        {
            return;
        }
        let reply = runner.list().await;
        let mut cache = self.listing.write().await;
        match reply {
            Ok(projects) => {
                cache.projects = projects;
                cache.error = None;
                cache.updated = Some(now_ms());
            }
            Err(why) => {
                cache.error = Some(why);
            }
        }
    }

    pub async fn check_project(&self, project: &str) -> Result<Listing, String> {
        if let Err(e) = &self.runner {
            return Err(e.clone());
        }
        if !self
            .listing
            .read()
            .await
            .projects
            .iter()
            .any(|p| p.name == project)
        {
            self.refresh(true).await;
        }
        let listing = self.snapshot().await;
        if !listing.projects.iter().any(|p| p.name == project) {
            return Err(format!(
                "no compose project named {project} under /opt/stacks"
            ));
        }
        Ok(listing)
    }

    pub fn ready(writer: &Writer, project: &str, projects: &[SecretStack]) -> Result<(), String> {
        let mut found = false;
        for (id, sink) in &writer.store.file.sinks {
            if sink.machine != writer.machine
                || stack_for(sink, &writer.machine, projects).as_deref() != Some(project)
            {
                continue;
            }
            found = true;
            let state = writer.states.get(id).ok_or_else(|| {
                format!("sink {id} has not been written yet; restart after the next pass")
            })?;
            if let Some(why) = &state.error {
                return Err(format!("sink {id}: {why}"));
            }
            let waiting: Vec<_> = sink
                .keys
                .iter()
                .filter(|(k, _)| state.state.get(k) == Some(&"waiting"))
                .map(|(k, _)| k.as_str())
                .collect();
            if !waiting.is_empty() {
                return Err(format!(
                    "sink {id} has not written {} yet; restart after its pass",
                    waiting.join(", ")
                ));
            }
        }
        if !found {
            return Err(format!("no sink restarts {project}"));
        }
        Ok(())
    }

    pub async fn restart(&self, project: &str) -> Result<Value, String> {
        let runner = self.runner.as_ref().map_err(Clone::clone)?;
        let result = runner.restart(project).await;
        self.refresh(true).await;
        let result = result?;
        if result.code != 0 {
            let states = result
                .containers
                .iter()
                .map(|c| {
                    if c.health.is_empty() {
                        format!("{} {}", c.service, c.state)
                    } else {
                        format!("{} {} ({})", c.service, c.state, c.health)
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            let extra = if states.is_empty() {
                String::new()
            } else {
                format!("; {states}")
            };
            return Err(format!(
                "docker compose up for {project} exited {}{extra}",
                result.code
            ));
        }
        Ok(json!({"project":project,"code":result.code,"containers":result.containers}))
    }
}
