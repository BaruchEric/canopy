//! Reconcile an answered tmux listing with the last durable task state.

use super::*;
use canopy_core::taskrun::{repipe, rotate_if_big};

impl TaskHub {
    pub(super) fn hold_pane(&self, pane: &TaskPane) {
        if let Some(app) = self.app.upgrade()
            && let Some(terms) = app.shells.get()
        {
            terms.hold_task(pane);
        }
    }

    pub(super) async fn accept_listing(&mut self, panes: Vec<TaskPane>, now: i64) -> bool {
        let panes: IndexMap<_, _> = panes.into_iter().map(|p| (p.term_id.clone(), p)).collect();
        let mut next = self.state.clone();
        let mut released = Vec::new();
        let mut forget_read_port = Vec::new();
        let mut deaths = Vec::new();
        for (id, record) in &mut next {
            let Some(record) = record.as_object_mut() else {
                continue;
            };
            let pane = panes.get(id);
            let live = pane.is_some_and(|p| !p.dead);
            if live {
                if record
                    .get("startedAt")
                    .and_then(Value::as_f64)
                    .is_some_and(|at| now as f64 - at > TASK_TIMINGS.uptime as f64)
                {
                    record.remove("fails");
                }
                continue;
            }

            let was_live = self.panes.get(id).is_some_and(|p| !p.dead);
            if !record.contains_key("exitedAt") && (pane.is_some() || was_live) {
                deaths.push(id.clone());
                record.insert("exitedAt".into(), now.into());
                record.insert("exitCode".into(), Value::from(pane.and_then(|p| p.code)));
            }
            let detached_stack = record.get("stack").and_then(Value::as_bool) == Some(true)
                && record.get("want").and_then(Value::as_str) == Some("running")
                && record.get("exitCode").and_then(Value::as_f64) == Some(0.0);
            if detached_stack
                || (!record.contains_key("ports") && !self.read_ports.contains_key(id))
            {
                continue;
            }
            let keep = record
                .get("path")
                .and_then(Value::as_str)
                .and_then(|path| self.defs.get(path))
                .and_then(|defs| {
                    defs.merged
                        .iter()
                        .find(|d| d.get("name") == record.get("name"))
                })
                .is_some_and(|d| bool_field(d, "keep"));
            if !keep
                || record.get("want").and_then(Value::as_str) != Some("running")
                || record.get("exitCode").and_then(Value::as_f64) == Some(0.0)
                || record.get("gaveUp").and_then(Value::as_bool) == Some(true)
            {
                forget_read_port.push(id.clone());
                if record.remove("ports").is_some() {
                    released.push(id.clone());
                }
            }
        }
        if self.state != next {
            if let Err(error) = write_task_state(&self.deps.config_dir, &next).await {
                // The next listing must still be able to see a vanished pane's transition.
                eprintln!("tasks: could not save pane changes: {error}");
                return false;
            }
            for (id, record) in &next {
                if self.state.get(id) != Some(record)
                    && let Some(path) = record["path"].as_str()
                {
                    self.changed.insert(path.to_owned());
                }
            }
            self.deaths.extend(deaths);
            self.state = next;
            if let Some(ports) = &self.deps.ports {
                for id in released {
                    ports.release(&id);
                }
            }
        }
        for id in forget_read_port {
            if self.read_ports.remove(&id).is_some()
                && let Some(path) = self.state[&id]["path"].as_str()
            {
                self.changed.insert(path.to_owned());
            }
        }
        for (id, pane) in &panes {
            self.hold_pane(pane);
            if self.panes.get(id) != Some(pane) {
                self.changed.insert(pane.path.clone());
            }
        }
        for (id, pane) in &self.panes {
            if !panes.contains_key(id) {
                self.changed.insert(pane.path.clone());
            }
        }
        self.panes = panes;
        if let Some(base) = self.deps.tmux.as_deref() {
            for pane in self.panes.values().filter(|p| !p.dead) {
                if let Err(error) = self.rotate_log(base, &pane.term_id).await {
                    eprintln!("tasks: cannot rotate log for {}: {error}", pane.term_id);
                }
            }
        }
        true
    }

    async fn rotate_log(&self, base: &[String], id: &str) -> Result<(), String> {
        if rotate_if_big(&self.deps.config_dir, id, TASK_TIMINGS.log_cap).await? {
            repipe(self.deps.runner.as_ref(), base, id, &self.deps.config_dir).await?;
        }
        Ok(())
    }
}

impl TaskHub {
    /// Run only after tmux has answered and this server has bound its port.
    pub(super) async fn supervise(&mut self, app: &AppState) {
        let now = canopy_core::types::now_ms().max(0) as u64;
        self.read_tree_ports(now).await;
        let first = !self.recovered;
        self.recovered = true;
        let sweep_due = now >= self.next_sweep;
        if sweep_due {
            for (repo, lines) in self.end_gone().await {
                for line in lines {
                    println!("tasks: {repo}: {line}");
                }
            }
        }
        let mut candidates = self.deaths.clone();
        if first {
            candidates.extend(self.state.keys().cloned());
        }
        candidates.extend(
            self.retry_at
                .iter()
                .filter(|(_, at)| **at <= now)
                .map(|(id, _)| id.clone()),
        );
        if !sweep_due && candidates.is_empty() && self.changed.is_empty() {
            return;
        }
        let repos = app.result.read().await.repos.clone();
        let own = app.repo_owner();
        // Record order determines which recovered task reserves its ports first.
        let ordered: Vec<_> = self
            .state
            .keys()
            .filter(|id| candidates.contains(*id))
            .cloned()
            .collect();
        for id in ordered {
            let died = self.deaths.remove(&id);
            let retry = self.retry_at.get(&id).is_some_and(|at| *at <= now);
            if retry {
                self.retry_at.remove(&id);
            }
            let Some(record) = self.state.get(&id).cloned() else {
                continue;
            };
            if self.panes.get(&id).is_some_and(|p| !p.dead)
                || record["want"] != "running"
                || record["exitCode"].as_f64() == Some(0.0)
                || bool_field(&record, "gaveUp")
            {
                continue;
            }
            let Some(repo) = repos.iter().find(|repo| {
                repo.forge.is_none() && Some(repo.path.as_str()) == record["path"].as_str()
            }) else {
                continue;
            };
            let defs = self.defs_of(repo, first || retry, &own).await;
            let Some(def) = defs.merged.iter().find(|d| {
                d["name"] == record["name"] && bool_field(d, "keep") && !bool_field(d, "hidden")
            }) else {
                continue;
            };
            let tree = match record.get("tree") {
                Some(saved) => {
                    let dir = saved.get("dir").and_then(Value::as_str).unwrap_or("");
                    if dir.is_empty() || !std::path::Path::new(dir).is_dir() {
                        continue;
                    }
                    let id_str = saved
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let branch = saved
                        .get("branch")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    Some(crate::task_logs::TaskTree {
                        id: id_str,
                        dir: dir.to_string(),
                        branch,
                    })
                }
                None => None,
            };
            if canopy_core::taskrun::task_term_id(
                tree.as_ref().map_or(&repo.path, |t| &t.dir),
                record["name"].as_str().unwrap_or_default(),
            ) != id
            {
                continue;
            }
            self.changed.insert(repo.path.clone());
            let mut fails = record["fails"].as_u64().unwrap_or(0);
            if died {
                fails = fails.saturating_add(1);
                let mut next = self.state.clone();
                let Some(update) = next.get_mut(&id) else {
                    continue;
                };
                update["fails"] = fails.into();
                if fails >= TASK_TIMINGS.give_up {
                    update["gaveUp"] = true.into();
                }
                if let Err(error) = write_task_state(&self.deps.config_dir, &next).await {
                    self.deaths.insert(id);
                    eprintln!("tasks: could not save failure count: {error}");
                    continue;
                }
                self.state = next;
                if fails >= TASK_TIMINGS.give_up {
                    if app.broker.config().is_some()
                        && (app.config)().is_ok_and(|cfg| {
                            canopy_core::store::flag(&cfg.raw, "tailchanNotify", false)
                        })
                    {
                        let name = record["name"].as_str().unwrap_or_default();
                        app.broker.notify_human(
                            format!(
                                "{}: task {name} keeps failing; canopy stopped restarting it",
                                repo.name
                            ),
                            app.events.clone(),
                        );
                    }
                    continue;
                }
            }
            if !retry && record.get("exitedAt").is_some() {
                self.retry_at.insert(
                    id,
                    now.saturating_add(canopy_core::tasks::next_delay(fails.max(1))),
                );
                continue;
            }
            let prev_restarts = if retry {
                let entry = self.restarts.entry(id.clone()).or_default();
                let before = *entry;
                *entry = before.saturating_add(1);
                Some(before)
            } else {
                None
            };
            if let Err(error) = self
                .launch_one(repo, def, &defs, false, tree.as_ref())
                .await
            {
                if let Some(before) = prev_restarts {
                    if before == 0 {
                        self.restarts.remove(&id);
                    } else {
                        self.restarts.insert(id.clone(), before);
                    }
                }
                eprintln!(
                    "tasks: could not restart {}: {}",
                    record["name"], error.message
                );
            }
        }
        if sweep_due {
            self.next_sweep = now.saturating_add(TASK_TIMINGS.sweep);
            if let Err(why) = self.sweep(&repos, &own, now).await {
                eprintln!("task sweep: {why}");
            }
        }
        for path in std::mem::take(&mut self.changed) {
            if let Some(repo) = repos.iter().find(|repo| repo.path == path) {
                let result = self.tasks_of(repo, false, &own).await;
                self.tell(app, repo, &result);
            }
        }
    }
}
