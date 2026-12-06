//! Remove old task panes, logs and records after tmux has answered.

use super::{OwnRepoFn, TaskHub};
use canopy_core::exec::ExecOptions;
use canopy_core::taskrun::{list_logs, remove_log, write_task_state};
use canopy_core::tasks::{
    ReapInput, TASK_TIMINGS, defined_from, expired_task_logs, reapable, stale_wants,
};
use canopy_core::tmux::kill_args;
use canopy_core::types::Repo;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

impl TaskHub {
    async fn still_defined(&mut self, id: &str, repos: &[Repo], own: &OwnRepoFn) -> Option<bool> {
        let Some(rec) = self.state.get(id) else {
            return Some(false);
        };
        if let Some(dir) = rec["tree"]["dir"].as_str() {
            return tokio::fs::try_exists(dir).await.ok();
        }
        let Some(repo) = repos
            .iter()
            .find(|r| Some(r.path.as_str()) == rec["path"].as_str())
        else {
            return Some(false);
        };
        if repo.host.is_some() {
            return None;
        }
        let name = rec["name"].as_str()?.to_owned();
        let defs = self.defs_of(repo, true, own).await;
        Some(defs.merged.iter().any(|d| d["name"] == name))
    }

    pub(super) async fn sweep(
        &mut self,
        repos: &[Repo],
        own: &OwnRepoFn,
        now: u64,
    ) -> Result<(), String> {
        let Some(base) = self.deps.tmux.as_deref() else {
            return Ok(());
        };
        let mut reaped = Vec::new();
        for (id, pane) in &self.panes {
            let input = ReapInput {
                dead: pane.dead,
                exited_at: self.state.get(id).and_then(|r| r["exitedAt"].as_u64()),
                viewers: (self.deps.viewers)(id).len() as u64,
            };
            if reapable(input, now, TASK_TIMINGS.reap) {
                let answer = self
                    .deps
                    .runner
                    .run(
                        kill_args(base, id),
                        ExecOptions {
                            timeout_ms: Some(10_000),
                            ..Default::default()
                        },
                    )
                    .await;
                if answer.code == 0 {
                    reaped.push(id.clone());
                    self.changed.insert(pane.path.clone());
                }
            }
        }
        for id in reaped {
            self.panes.shift_remove(&id);
        }
        let live: HashSet<_> = self.panes.keys().cloned().collect();
        let logs = list_logs(&self.deps.config_dir).await;
        let ids: HashSet<_> = self
            .state
            .keys()
            .cloned()
            .chain(logs.iter().map(|l| l.term_id.clone()))
            .collect();
        let mut known = HashMap::new();
        for id in ids.difference(&live) {
            let defined = self.still_defined(id, repos, own).await;
            known.insert(id.clone(), defined);
        }
        let defined = |id: &str| defined_from(&known, id);
        let stale = stale_wants(&self.state, &live, defined);
        let expired = expired_task_logs(
            &logs,
            &live,
            defined,
            now as f64,
            TASK_TIMINGS.log_age as f64,
        );
        if expired.is_empty() && stale.is_empty() {
            return Ok(());
        }
        // Definitions and log files can change outside this hub mutex. Only
        // remove a log if its newest segment is still old on the second read.
        let latest = list_logs(&self.deps.config_dir).await;
        let mut next = self.state.clone();
        let mut removed = Vec::new();
        let expired: HashSet<_> = expired.into_iter().collect();
        let stale: HashSet<_> = stale.into_iter().collect();
        for id in expired.union(&stale) {
            if self.still_defined(id, repos, own).await != Some(false) {
                continue;
            }
            if expired.contains(id)
                && latest
                    .iter()
                    .any(|l| l.term_id == *id && now as f64 - l.mtime > TASK_TIMINGS.log_age as f64)
            {
                remove_log(&self.deps.config_dir, id).await?;
            }
            if stale.contains(id)
                && let Some(record) = next.remove(id)
            {
                removed.push((id.clone(), record));
            }
        }
        if !removed.is_empty() {
            write_task_state(&self.deps.config_dir, &next).await?;
            self.state = next;
            for (id, record) in removed {
                self.retry_at.remove(&id);
                self.restarts.remove(&id);
                self.deaths.remove(&id);
                if let Some(ports) = &self.deps.ports {
                    ports.release(&id);
                }
                if let Some(path) = record.get("path").and_then(Value::as_str) {
                    self.changed.insert(path.to_owned());
                }
            }
        }
        Ok(())
    }
}
