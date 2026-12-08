//! Start, stop and restart task sessions.
//!
//! The task hub keeps the action path serialized by the server's `TaskHub`
//! mutex.  This module deliberately uses the same taskrun helpers as the
//! supervisor: a marker is appended before tmux is respawned, the state file
//! is replaced atomically, and a successful action tells the SSE subscribers.

use super::{Defs, OwnRepoFn, TaskHub, TasksResult, bool_field, string_field, task_json, viewers};
use crate::app::AppState;
use crate::gate::GateCaller;
use crate::routes::{param, repo_of};
use crate::task_logs::TaskTree;
use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::{Method, StatusCode, Uri};
use axum::response::Response;
use canopy_core::compose::{
    ComposeRoots, OWN_STACK, compose_cmd_error, is_compose_task, project_name,
};
use canopy_core::exec::ExecOptions;
use canopy_core::taskrun::{
    append_mark, interrupt_task, start_task_session, task_term_id, write_task_state,
};
use canopy_core::tasks::{fill_env, port_slots, task_name};
use canopy_core::tmux::{TaskMeta, TaskPane, kill_args, task_command};
use canopy_core::types::{Repo, now_ms};
use canopy_core::worktree::worktrees_root;
use serde_json::{Map, Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

impl TaskTree {
    fn value(&self) -> Value {
        json!({"id": self.id, "dir": self.dir, "branch": self.branch})
    }
}

fn record_tree(record: &Value) -> Option<TaskTree> {
    let tree = record.get("tree")?.as_object()?;
    let dir = tree.get("dir")?.as_str()?;
    if dir.is_empty() {
        return None;
    }
    Some(TaskTree {
        id: tree
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        dir: dir.to_owned(),
        branch: tree
            .get("branch")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    })
}

fn record_dir(record: &Value) -> Option<&str> {
    record
        .get("tree")
        .and_then(|tree| tree.get("dir"))
        .and_then(Value::as_str)
        .or_else(|| bool_field(record, "stack").then(|| string_field(record, "path"))?)
}

fn folder_for_record(record: &Value) -> Option<&str> {
    record
        .get("tree")
        .and_then(|tree| tree.get("dir"))
        .and_then(Value::as_str)
        .or_else(|| string_field(record, "path"))
}

pub(super) fn up_record(hub: &TaskHub, id: &str, record: &Value) -> bool {
    hub.running(id)
        || (bool_field(record, "stack")
            && string_field(record, "want") == Some("running")
            && record.get("exitCode").and_then(Value::as_f64) == Some(0.0))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TaskActionError {
    pub(crate) status: StatusCode,
    pub(crate) message: String,
}

impl TaskActionError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    fn bad(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }

    fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, message)
    }

    fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, message)
    }

    fn bad_gateway(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_GATEWAY, message)
    }

    fn internal(error: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, error)
    }
}

/// POST `/api/repos/tasks`: the normal task action path.  Definition edits
/// stay in `definitions.rs`; this handler only starts and stops sessions.
pub(super) async fn route(
    State(s): State<Arc<AppState>>,
    method: Method,
    uri: Uri,
    caller: Option<Extension<GateCaller>>,
    body: Bytes,
) -> Response {
    let error = |status: StatusCode, message: &str| task_json(status, json!({"error": message}));
    if !s.gates.tmux {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "tasks need tmux on this backend",
        );
    }
    if method != Method::POST {
        return error(StatusCode::NOT_FOUND, "not found");
    }
    let body = canopy_core::jsjson::parse(&String::from_utf8_lossy(&body))
        .ok()
        .flatten()
        .unwrap_or(Value::Null);
    let action = body.get("action").and_then(Value::as_str);
    let name = body.get("name").and_then(Value::as_str).map(str::to_owned);
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(repo) => repo,
        Err(e) if e.status() == StatusCode::NOT_FOUND => {
            if action == Some("stop") && name.as_deref().is_some_and(task_name) {
                let repo_id = param(&uri, "id").unwrap_or_default();
                let mut hub = s.tasks.lock().await;
                hub.start().await;
                hub.start_supervisor(&s.tasks);
                hub.set_viewers(viewers(&s));
                match hub
                    .stop_ghost(&repo_id, name.as_deref().unwrap_or_default())
                    .await
                {
                    Ok(Some(tasks)) => {
                        let frame = json!({"type":"tasks","repoId":repo_id,"tasks":tasks});
                        let _ = s
                            .events
                            .send(canopy_core::jsjson::stringify_compact(&frame));
                        return task_json(StatusCode::OK, json!({"tasks":tasks,"errors": []}));
                    }
                    Ok(None) => {}
                    Err(e) => return task_json(e.status, json!({"error": e.message})),
                }
            }
            return error(StatusCode::NOT_FOUND, "unknown repo");
        }
        Err(e) => return *e,
    };
    if repo.forge.is_some() {
        return error(
            StatusCode::BAD_REQUEST,
            &format!("{} is on the forge; there is nothing to run", repo.name),
        );
    }

    if !matches!(action, Some("start" | "stop" | "restart")) {
        return error(StatusCode::BAD_REQUEST, "action is start, stop or restart");
    }
    let reason = body.get("reason").and_then(Value::as_str);
    let tree = if let Some(raw) = body.get("worktree") {
        let Some(id) = raw.as_str() else {
            return error(
                StatusCode::NOT_FOUND,
                &format!(
                    "{} has no worktree {}",
                    repo.name,
                    canopy_core::js::field(&body, "worktree")
                ),
            );
        };
        match crate::task_logs::tree_of(&s, &repo, id) {
            Some(tree) => Some(tree),
            None => {
                return error(
                    StatusCode::NOT_FOUND,
                    &format!("{} has no worktree {id}", repo.name),
                );
            }
        }
    } else {
        None
    };

    let own = s.repo_owner();
    let mut hub = s.tasks.lock().await;
    hub.start().await;
    hub.start_supervisor(&s.tasks);
    hub.set_viewers(viewers(&s));
    let result = hub
        .act(
            &repo,
            action.unwrap_or_default(),
            name.as_deref(),
            reason,
            tree.as_ref(),
            &own,
        )
        .await;
    match result {
        Ok(result) => {
            hub.tell(&s, &repo, &result);
            task_json(
                StatusCode::OK,
                serde_json::to_value(result).unwrap_or(Value::Null),
            )
        }
        Err(e) => task_json(e.status, json!({"error": e.message})),
    }
}

impl TaskHub {
    /// Start, stop or restart one task.  The route owns the hub mutex while
    /// this runs; health can call the same method through
    /// `restart_for_health`, keeping action ordering serialized.
    pub(crate) async fn act(
        &mut self,
        repo: &Repo,
        action: &str,
        name: Option<&str>,
        reason: Option<&str>,
        tree: Option<&TaskTree>,
        own: &OwnRepoFn,
    ) -> Result<TasksResult, TaskActionError> {
        if self.deps.tmux.is_none() {
            return Err(TaskActionError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "tasks need tmux on this backend",
            ));
        }
        if !matches!(action, "start" | "stop" | "restart") {
            return Err(TaskActionError::bad("action is start, stop or restart"));
        }
        if action == "start" && reason == Some("panel") && name.is_none() && tree.is_none() {
            let defs = self.defs_of(repo, true, own).await;
            for definition in defs.merged.iter().filter(|definition| {
                !bool_field(definition, "hidden") && bool_field(definition, "withPanel")
            }) {
                let Some(task) = definition.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let id = task_term_id(&repo.path, task);
                if self.running(&id)
                    || self
                        .state
                        .get(&id)
                        .is_some_and(|record| bool_field(record, "gaveUp"))
                {
                    continue;
                }
                self.retry_at.remove(&id);
                self.deaths.remove(&id);
                if let Err(error) = self.launch_one(repo, definition, &defs, false, None).await {
                    eprintln!(
                        "tasks: could not start {task} with panel: {}",
                        error.message
                    );
                }
            }
            return Ok(self.tasks_of(repo, false, own).await);
        }
        if name.is_some_and(|name| !task_name(name)) {
            return Err(TaskActionError::bad("name the task"));
        }
        let defs = self.defs_of(repo, true, own).await;
        let name = name.or_else(|| {
            tree.and_then(|_| {
                defs.merged.iter().find_map(|definition| {
                    (bool_field(definition, "dev") && !bool_field(definition, "hidden"))
                        .then(|| definition.get("name").and_then(Value::as_str))
                        .flatten()
                })
            })
        });
        let Some(name) = name else {
            if tree.is_some() {
                return Err(TaskActionError::bad(format!(
                    "{} has no dev task; name the task",
                    repo.name
                )));
            }
            return Err(TaskActionError::bad("name the task"));
        };
        let definition = defs
            .merged
            .iter()
            .find(|definition| definition.get("name").and_then(Value::as_str) == Some(name));
        let folder = tree.map_or(repo.path.as_str(), |tree| tree.dir.as_str());
        let id = task_term_id(folder, name);
        if action == "stop" {
            if definition.is_none() && !self.knows(&id) {
                let suffix = tree.map_or_else(String::new, |tree| format!(" in {}", tree.branch));
                return Err(TaskActionError::not_found(format!(
                    "no task {name}{suffix}"
                )));
            }
            let stack = self
                .state
                .get(&id)
                .is_some_and(|record| bool_field(record, "stack"));
            self.stop_one(repo, name, tree, false, stack).await?;
            self.retry_at.remove(&id);
            self.deaths.remove(&id);
            if stack {
                self.down_stack(repo, folder).await?;
                self.forget_task_resources(&id).await?;
            } else {
                self.release_task_resources(&id);
            }
        } else {
            let Some(definition) = definition else {
                return Err(TaskActionError::not_found(format!("no task {name}")));
            };
            if action == "start" && self.running(&id) {
                let suffix = tree.map_or_else(String::new, |tree| format!(" in {}", tree.branch));
                return Err(TaskActionError::conflict(format!(
                    "{name} is already running{suffix}"
                )));
            }
            self.retry_at.remove(&id);
            self.restarts.remove(&id);
            self.deaths.remove(&id);
            self.launch_one(repo, definition, &defs, true, tree).await?;
        }
        Ok(self.tasks_of(repo, false, own).await)
    }

    /// Health's recovery callback.  It intentionally returns the same result
    /// as the HTTP action so the caller can publish the normal task frame.
    pub(crate) async fn restart_for_health(
        &mut self,
        repo: &Repo,
        name: &str,
        own: &OwnRepoFn,
    ) -> Result<TasksResult, TaskActionError> {
        self.act(repo, "restart", Some(name), None, None, own).await
    }

    async fn stop_ghost(
        &mut self,
        repo_id: &str,
        name: &str,
    ) -> Result<Option<Vec<Value>>, TaskActionError> {
        let pane = self
            .panes
            .values()
            .find(|pane| pane.tree.is_none() && pane.repo_id == repo_id && pane.task == name);
        let record = self.state.values().find(|record| {
            record.get("tree").is_none()
                && super::string_field(record, "repoId") == Some(repo_id)
                && super::string_field(record, "name") == Some(name)
        });
        let Some(path) = pane.map(|pane| pane.path.clone()).or_else(|| {
            record
                .and_then(|record| super::string_field(record, "path"))
                .map(str::to_owned)
        }) else {
            return Ok(None);
        };
        let ghost = Repo {
            id: repo_id.to_owned(),
            name: repo_id.to_owned(),
            path,
            ..Repo::default()
        };
        let id = task_term_id(&ghost.path, name);
        let stack = self
            .state
            .get(&id)
            .is_some_and(|record| bool_field(record, "stack"));
        self.stop_one(&ghost, name, None, false, stack).await?;
        if stack {
            self.down_stack(&ghost, &ghost.path).await?;
            self.forget_task_resources(&id).await?;
        } else {
            self.release_task_resources(&id);
        }
        let tasks = self
            .ghosts(&[])
            .into_iter()
            .filter(|task| task.get("repoId").and_then(Value::as_str) == Some(repo_id))
            .collect();
        Ok(Some(tasks))
    }

    fn running(&self, id: &str) -> bool {
        self.panes.get(id).is_some_and(|pane| !pane.dead)
    }

    async fn project_of(
        &self,
        repo: &Repo,
        definition: &Value,
        dir: &str,
    ) -> Result<(bool, Option<String>), TaskActionError> {
        let cmd = definition.get("cmd").and_then(Value::as_str).unwrap_or("");
        let compose = is_compose_task(cmd, definition.get("compose").and_then(Value::as_bool));
        if !compose {
            return Ok((false, None));
        }
        if crate::stacks::is_canopy_stack(&repo.name, &repo.path, &self.self_path).await {
            return Err(TaskActionError::forbidden(OWN_STACK));
        }
        let runs = worktrees_root(&self.deps.config_dir);
        let kept = canopy_core::pathx::join(&self.deps.config_dir, "trees");
        let roots = ComposeRoots {
            runs: &runs,
            kept: &kept,
        };
        let project = project_name(dir, &roots);
        if project.is_none() {
            return Ok((compose, None));
        }
        if let Some(error) = compose_cmd_error(cmd) {
            return Err(TaskActionError::bad(format!(
                "{name}: {error}",
                name = definition
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("task")
            )));
        }
        if let Some(error) = self.compose.missing().await {
            return Err(TaskActionError::new(StatusCode::SERVICE_UNAVAILABLE, error));
        }
        Ok((compose, project))
    }

    async fn down_stack(&self, repo: &Repo, dir: &str) -> Result<(), TaskActionError> {
        let lines = self.down_stack_lines(repo, dir, false).await?;
        for line in &lines {
            if !crate::stacks::not_down(line) {
                eprintln!("tasks: {line}");
            }
        }
        if let Some(line) = lines.iter().find(|line| crate::stacks::not_down(line)) {
            return Err(TaskActionError::bad_gateway(line.clone()));
        }
        Ok(())
    }

    async fn down_stack_lines(
        &self,
        repo: &Repo,
        dir: &str,
        volumes: bool,
    ) -> Result<Vec<String>, TaskActionError> {
        if crate::stacks::is_canopy_stack(&repo.name, &repo.path, &self.self_path).await {
            return Ok(vec![format!("refused: {OWN_STACK}")]);
        }
        let runs = worktrees_root(&self.deps.config_dir);
        let kept = canopy_core::pathx::join(&self.deps.config_dir, "trees");
        let roots = ComposeRoots {
            runs: &runs,
            kept: &kept,
        };
        let folders = crate::stacks::names_of(dir);
        let lines = crate::stacks::tear_down(
            self.compose.as_ref(),
            dir,
            roots,
            crate::stacks::TeardownOptions {
                volumes,
                folders: &folders,
            },
        )
        .await;
        Ok(lines)
    }

    /// Whether a live task or a detached compose task still occupies a
    /// folder.  This is synchronous so LandingDeps can use it from its
    /// refusal checks; the server wrapper takes the task mutex first.
    pub(crate) fn busy(&self, dir: &str) -> bool {
        self.panes
            .values()
            .any(|pane| !pane.dead && pane.tree.as_deref().unwrap_or(&pane.path) == dir)
    }

    /// The task a worktree holds, the first running one, for `GET /api/worktrees`
    /// (`TaskHub.taskIn` in `src/server/tasks.ts:552-562`).
    pub(crate) fn task_in(&self, dir: &str) -> Option<Value> {
        let mut ids = Vec::new();
        for (id, record) in &self.state {
            if folder_for_record(record) == Some(dir) {
                ids.push(id.clone());
            }
        }
        for (id, pane) in &self.panes {
            if pane.tree.as_deref().unwrap_or(&pane.path) == dir
                && !ids.iter().any(|known| known == id)
            {
                ids.push(id.clone());
            }
        }
        let is_up = |id: &str| {
            self.panes.get(id).is_some_and(|p| !p.dead)
                || self.state.get(id).is_some_and(|r| {
                    r.get("stack").is_some_and(|v| !v.is_null())
                        && r.get("want").and_then(Value::as_str) == Some("running")
                })
        };
        let id = ids.iter().find(|id| is_up(id)).or_else(|| ids.first())?;
        let rec = self.state.get(id)?;
        let name = string_field(rec, "name")?;
        let pane = self.panes.get(id);
        let stack_up = rec.get("stack").is_some_and(|v| !v.is_null())
            && rec.get("want").and_then(Value::as_str) == Some("running");
        let status = if stack_up {
            "running"
        } else {
            let input = super::StatusInput {
                live: pane.is_some(),
                dead: pane.is_some_and(|p| p.dead),
                want: rec.get("want").and_then(Value::as_str),
                exited_at: rec.get("exitedAt").and_then(Value::as_u64),
                exit_code: rec.get("exitCode").and_then(Value::as_f64),
                retry_at: self.retry_at.get(id).copied(),
                gave_up: rec.get("gaveUp").and_then(Value::as_bool).unwrap_or(false),
            };
            super::task_status(&input)
        };
        let port = rec
            .get("ports")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_u64)
            .map(|p| p as u16)
            .or_else(|| self.read_ports.get(id).copied());
        let mut obj = Map::new();
        obj.insert("name".into(), Value::String(name.to_string()));
        obj.insert("status".into(), Value::String(status.to_string()));
        if let Some(port) = port {
            obj.insert("port".into(), serde_json::json!(port));
        }
        Some(Value::Object(obj))
    }

    /// End every task whose session or durable record belongs to `dir`.
    /// The order follows the Bun Map: durable records first, then panes that
    /// are not represented by a record.  Each task contributes its stopped
    /// line before any compose teardown lines.
    pub(crate) async fn end_tree(&mut self, dir: &str) -> Result<Vec<String>, String> {
        if self.deps.tmux.is_none() {
            return Ok(Vec::new());
        }
        let mut ids = Vec::new();
        for (id, record) in &self.state {
            if folder_for_record(record) == Some(dir) {
                ids.push(id.clone());
            }
        }
        for (id, pane) in &self.panes {
            if pane.tree.as_deref().unwrap_or(&pane.path) == dir
                && !ids.iter().any(|known| known == id)
            {
                ids.push(id.clone());
            }
        }

        let mut touched_paths = std::collections::HashSet::new();
        let mut lines = Vec::new();
        for id in ids {
            let record = self.state.get(&id).cloned();
            let pane = self.panes.get(&id).cloned();
            let Some(name) = record
                .as_ref()
                .and_then(|record| string_field(record, "name"))
                .or_else(|| pane.as_ref().map(|pane| pane.task.as_str()))
            else {
                continue;
            };
            let path = record
                .as_ref()
                .and_then(|record| string_field(record, "path"))
                .or_else(|| pane.as_ref().map(|pane| pane.path.as_str()))
                .unwrap_or("")
                .to_owned();
            let repo_id = record
                .as_ref()
                .and_then(|record| string_field(record, "repoId"))
                .or_else(|| pane.as_ref().map(|pane| pane.repo_id.as_str()))
                .unwrap_or("")
                .to_owned();
            let tree = record.as_ref().and_then(record_tree).or_else(|| {
                pane.as_ref().and_then(|pane| {
                    pane.tree.as_ref().map(|dir| TaskTree {
                        id: String::new(),
                        dir: dir.clone(),
                        branch: String::new(),
                    })
                })
            });
            let folder = tree
                .as_ref()
                .map_or(path.as_str(), |tree| tree.dir.as_str());
            let repo = Repo {
                id: repo_id,
                name: path.clone(),
                path: path.clone(),
                ..Repo::default()
            };
            let was = record
                .as_ref()
                .is_some_and(|record| up_record(self, &id, record))
                || pane.as_ref().is_some_and(|pane| !pane.dead);
            let stack = record
                .as_ref()
                .is_some_and(|record| bool_field(record, "stack"));
            self.stop_one(&repo, name, tree.as_ref(), true, true)
                .await
                .map_err(|error| error.message)?;
            if self.panes.contains_key(&id)
                && let Some(base) = self.deps.tmux.clone()
            {
                let _ = self
                    .deps
                    .runner
                    .run(kill_args(&base, &id), ExecOptions::default())
                    .await;
            }
            if was {
                lines.push(format!("stopped {name}"));
            }
            if stack {
                lines.extend(
                    self.down_stack_lines(&repo, folder, true)
                        .await
                        .map_err(|error| error.message)?,
                );
            }
            self.retry_at.remove(&id);
            self.restarts.remove(&id);
            self.deaths.remove(&id);
            let mut next = self.state.clone();
            next.remove(&id);
            write_task_state(&self.deps.config_dir, &next)
                .await
                .map_err(|error| format!("cannot save task state: {error}"))?;
            self.state = next;
            self.panes.shift_remove(&id);
            self.release_task_resources(&id);
            if !repo.path.is_empty() {
                touched_paths.insert(repo.path.clone());
                self.changed.insert(repo.path.clone());
            }
        }
        if !touched_paths.is_empty()
            && let Some(app) = self.app.upgrade()
        {
            let repos = app.result.read().await.repos.clone();
            let own = app.repo_owner();
            for path in touched_paths {
                self.changed.remove(&path);
                if let Some(repo) = repos.iter().find(|r| r.path == path) {
                    let result = self.tasks_of(repo, false, &own).await;
                    self.tell(&app, repo, &result);
                }
            }
        }
        Ok(lines)
    }

    /// End vanished run worktrees and detached stack checkouts.  The caller
    /// reports each returned repo's lines through its normal work/landing
    /// channel, avoiding a callback while the TaskHub mutex is held.
    pub(crate) async fn end_gone(&mut self) -> Vec<(String, Vec<String>)> {
        let mut dirs = Vec::new();
        for record in self.state.values() {
            let Some(dir) = record_dir(record) else {
                continue;
            };
            if !Path::new(dir).exists() && !dirs.iter().any(|known| known == dir) {
                dirs.push(dir.to_owned());
            }
        }
        for pane in self.panes.values() {
            let Some(dir) = pane.tree.as_deref() else {
                continue;
            };
            if !Path::new(dir).exists() && !dirs.iter().any(|known| known == dir) {
                dirs.push(dir.to_owned());
            }
        }

        let mut ended = Vec::new();
        for dir in dirs {
            let mut repo_ids = Vec::new();
            for record in self.state.values() {
                if record_dir(record) == Some(dir.as_str())
                    && let Some(repo_id) = string_field(record, "repoId")
                    && !repo_ids.iter().any(|known| known == repo_id)
                {
                    repo_ids.push(repo_id.to_owned());
                }
            }
            for pane in self.panes.values() {
                if pane.tree.as_deref() == Some(dir.as_str())
                    && !repo_ids.iter().any(|known| known == pane.repo_id.as_str())
                {
                    repo_ids.push(pane.repo_id.clone());
                }
            }
            let lines = match self.end_tree(&dir).await {
                Ok(lines) => lines,
                Err(error) => vec![format!("could not stop what runs in the worktree: {error}")],
            };
            if let Some(repo_id) = repo_ids.into_iter().next() {
                let mut report = Vec::with_capacity(lines.len() + 1);
                report.push(format!("{dir} is gone"));
                report.extend(lines);
                ended.push((repo_id, report));
            }
        }
        ended
    }

    pub(super) async fn launch_one(
        &mut self,
        repo: &Repo,
        definition: &Value,
        defs: &Defs,
        fresh: bool,
        tree: Option<&TaskTree>,
    ) -> Result<(), TaskActionError> {
        if !self.answering {
            return Err(TaskActionError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "tmux is not answering; try again in a moment",
            ));
        }
        let name = definition
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| TaskActionError::bad("name the task"))?;
        let cmd = definition
            .get("cmd")
            .and_then(Value::as_str)
            .ok_or_else(|| TaskActionError::bad(format!("no command for {name}")))?;
        let raw_env = definition.get("env").and_then(Value::as_object);
        let folder = tree.map_or(repo.path.as_str(), |tree| tree.dir.as_str());
        if tree.is_some() && !Path::new(folder).is_dir() {
            return Err(TaskActionError::conflict(format!(
                "{} has no worktree any more",
                tree.map_or(name, |tree| tree.branch.as_str())
            )));
        }
        let (compose, project) = self.project_of(repo, definition, folder).await?;
        let generated_env = if project.is_some() && raw_env.is_none() {
            let mut env = Map::new();
            env.insert("PORT".into(), Value::String("${PORT}".into()));
            Some(env)
        } else {
            raw_env.cloned()
        };
        let env = generated_env.as_ref();
        if repo.host.is_some() && env.is_some() {
            return Err(TaskActionError::bad(format!(
                "{name} sets env, which a task on another host does not get"
            )));
        }
        let id = task_term_id(folder, name);
        let slots = port_slots(env);
        // A stopped record can retain a port until the next supervisor read.
        // Keep a copy so every append/start/save failure can restore the
        // prior durable allocation instead of silently making it available.
        let old_ports = self.state.get(&id).map(super::ports_of).unwrap_or_default();
        let ports = if slots == 0 {
            Vec::new()
        } else {
            let Some(pool) = &self.deps.ports else {
                return Err(TaskActionError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    format!("{name} needs a port, and this backend allots none"),
                ));
            };
            let key = tree.map_or_else(
                || format!("{}\0{name}", repo.path),
                |tree| tree.branch.clone(),
            );
            let kept = if tree.is_none() {
                pool.kept_port(&repo.path)
            } else {
                None
            };
            let mut ports: Vec<_> = kept.into_iter().collect();
            let needed = slots - ports.len();
            if needed > 0 {
                let taken = self.listening().await.into_iter().map(|l| l.port).collect();
                let Some(held) = pool.hold(&id, &key, needed, &taken) else {
                    self.restore_ports(&id, &old_ports);
                    return Err(TaskActionError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        format!("no free port for {name}: CANOPY_TREE_PORTS has too few left"),
                    ));
                };
                ports.extend(held);
            }
            ports
        };
        let at = now_ms().max(0) as u64;
        if let Err(error) = append_mark(&self.deps.config_dir, &id, at, cmd).await {
            self.restore_ports(&id, &old_ports);
            return Err(TaskActionError::internal(format!(
                "cannot write the task log: {error}"
            )));
        }
        let mut env_pairs = Vec::new();
        // an empty TZ passes nothing, as `tz && ...` does: the shell's own
        // /etc/localtime then holds, where TZ="" would mean UTC
        if repo.host.is_none()
            && let Ok(tz) = std::env::var("TZ")
            && !tz.is_empty()
        {
            env_pairs.push(("TZ".to_string(), tz));
        }
        for (key, value) in fill_env(env, &ports, folder) {
            if let Some(value) = value.as_str() {
                env_pairs.push((key, value.to_string()));
            }
        }
        if let Some(project) = &project {
            env_pairs.push(("COMPOSE_PROJECT_NAME".into(), project.clone()));
        }
        let meta = TaskMeta {
            id: id.clone(),
            repo_id: repo.id.clone(),
            path: repo.path.clone(),
            task: name.to_string(),
            tree: tree.map(|tree| tree.dir.clone()),
        };
        let Some(base) = self.deps.tmux.clone() else {
            self.restore_ports(&id, &old_ports);
            return Err(TaskActionError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "tasks need tmux on this backend",
            ));
        };
        let command = task_command(
            folder,
            cmd,
            definition.get("cwd").and_then(Value::as_str),
            if compose { None } else { defs.setup.as_ref() },
        );
        if let Err(error) = start_task_session(
            self.deps.runner.as_ref(),
            &base,
            &meta,
            &command,
            &env_pairs,
            &self.deps.config_dir,
        )
        .await
        {
            self.restore_ports(&id, &old_ports);
            return Err(TaskActionError::internal(error));
        }
        let mut record = Map::new();
        record.insert("repoId".into(), Value::String(repo.id.clone()));
        record.insert("path".into(), Value::String(repo.path.clone()));
        record.insert("name".into(), Value::String(name.to_string()));
        record.insert("want".into(), Value::String("running".into()));
        record.insert("startedAt".into(), Value::from(at));
        if !fresh && let Some(fails) = self.state.get(&id).and_then(|record| record.get("fails")) {
            record.insert("fails".into(), fails.clone());
        }
        if let Some(tree) = tree {
            record.insert("tree".into(), tree.value());
        }
        if project.is_some()
            || self
                .state
                .get(&id)
                .is_some_and(|record| bool_field(record, "stack"))
        {
            record.insert("stack".into(), Value::Bool(true));
        }
        if !ports.is_empty() {
            record.insert(
                "ports".into(),
                Value::Array(ports.iter().copied().map(Value::from).collect()),
            );
        }
        let mut next = self.state.clone();
        next.insert(id.clone(), Value::Object(record));
        if let Err(error) = write_task_state(&self.deps.config_dir, &next).await {
            let _ = interrupt_task(self.deps.runner.as_ref(), &base, &id).await;
            let _ = self
                .deps
                .runner
                .run(kill_args(&base, &id), ExecOptions::default())
                .await;
            self.restore_ports(&id, &old_ports);
            return Err(TaskActionError::internal(format!(
                "cannot save task state: {error}"
            )));
        }
        self.state = next;
        self.read_ports.remove(&id);
        if let Some(pool) = &self.deps.ports {
            if ports.is_empty() {
                pool.release(&id);
            } else {
                pool.seed(&id, &ports);
            }
        }
        let pane = TaskPane {
            term_id: id.clone(),
            task: name.to_string(),
            repo_id: repo.id.clone(),
            path: repo.path.clone(),
            dead: false,
            code: None,
            created_at: at as i64,
            tree: tree.map(|tree| tree.dir.clone()),
        };
        self.hold_pane(&pane);
        self.panes.insert(id, pane);
        Ok(())
    }

    fn restore_ports(&self, id: &str, old_ports: &[u16]) {
        let Some(pool) = &self.deps.ports else {
            return;
        };
        if old_ports.is_empty() {
            pool.release(id);
        } else {
            pool.seed(id, old_ports);
        }
    }

    fn release_task_resources(&mut self, id: &str) {
        self.read_ports.remove(id);
        if let Some(pool) = &self.deps.ports {
            pool.release(id);
        }
    }

    async fn forget_task_resources(&mut self, id: &str) -> Result<(), TaskActionError> {
        let mut next = self.state.clone();
        if let Some(record) = next.get_mut(id).and_then(Value::as_object_mut) {
            record.remove("ports");
        }
        if next != self.state {
            write_task_state(&self.deps.config_dir, &next)
                .await
                .map_err(|error| {
                    TaskActionError::internal(format!("cannot save task state: {error}"))
                })?;
            self.state = next;
        }
        self.release_task_resources(id);
        Ok(())
    }

    async fn stop_one(
        &mut self,
        repo: &Repo,
        name: &str,
        tree: Option<&TaskTree>,
        defer_cleanup: bool,
        preserve_ports: bool,
    ) -> Result<(), TaskActionError> {
        let folder = tree.map_or(repo.path.as_str(), |tree| tree.dir.as_str());
        let id = task_term_id(folder, name);
        let mut next = self.state.clone();
        if let Some(record) = next.get_mut(&id).and_then(Value::as_object_mut) {
            record.insert("want".into(), Value::String("stopped".into()));
        }
        if next != self.state {
            write_task_state(&self.deps.config_dir, &next)
                .await
                .map_err(|error| {
                    TaskActionError::internal(format!("cannot save task state: {error}"))
                })?;
            self.state = next;
        }
        let was_running = self.running(&id);
        let mut killed = false;
        if was_running {
            let Some(base) = self.deps.tmux.clone() else {
                return Err(TaskActionError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "tasks need tmux on this backend",
                ));
            };
            interrupt_task(self.deps.runner.as_ref(), &base, &id)
                .await
                .map_err(TaskActionError::internal)?;
            // Bun gives ^C the configured grace period, polling tmux so an
            // ordinary command leaves its real dead status. Only a process
            // that remains live is forcibly killed at the deadline.
            let deadline = Instant::now() + Duration::from_millis(super::TASK_TIMINGS.grace);
            loop {
                self.refresh_panes().await;
                if !self.running(&id) {
                    break;
                }
                if Instant::now() >= deadline {
                    let _ = self
                        .deps
                        .runner
                        .run(kill_args(&base, &id), ExecOptions::default())
                        .await;
                    if !defer_cleanup {
                        self.panes.shift_remove(&id);
                    }
                    killed = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        let mut final_state = self.state.clone();
        let had_record = final_state.get(&id).is_some();
        let held = final_state
            .get(&id)
            .and_then(|record| record.get("ports"))
            .is_some();
        if let Some(record) = final_state.get_mut(&id).and_then(Value::as_object_mut) {
            let dead = self.panes.get(&id).filter(|pane| pane.dead);
            if killed || was_running && dead.is_none() {
                record.insert("exitedAt".into(), Value::from(now_ms().max(0) as u64));
                record.insert("exitCode".into(), Value::Null);
            } else if let Some(pane) = dead {
                record.insert("exitedAt".into(), Value::from(now_ms().max(0) as u64));
                record.insert(
                    "exitCode".into(),
                    pane.code.map(Value::from).unwrap_or(Value::Null),
                );
            }
            if !preserve_ports {
                record.remove("ports");
            }
        }
        if final_state != self.state {
            write_task_state(&self.deps.config_dir, &final_state)
                .await
                .map_err(|error| {
                    TaskActionError::internal(format!("cannot save task state: {error}"))
                })?;
            self.state = final_state;
        }
        if !defer_cleanup
            && !preserve_ports
            && (held || had_record || was_running)
            && let Some(pool) = &self.deps.ports
        {
            pool.release(&id);
        }
        if !defer_cleanup && !preserve_ports {
            self.read_ports.remove(&id);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stacks::{ComposeExec, ComposeOutput};
    use canopy_core::compose::{ComposeRoots, project_name};
    use canopy_core::exec::{ExecOptions, ExecResult};
    use canopy_core::taskrun::TaskRunExec;
    use futures_util::future::BoxFuture;
    use std::sync::{Arc, Mutex};
    use tempfile::tempdir;

    #[derive(Clone, Default)]
    struct FakeTmux {
        calls: Arc<Mutex<Vec<Vec<String>>>>,
        lists: Arc<Mutex<usize>>,
        after_start: Option<String>,
    }

    impl TaskRunExec for FakeTmux {
        fn run(&self, argv: Vec<String>, _opts: ExecOptions) -> BoxFuture<'static, ExecResult> {
            let calls = self.calls.clone();
            let lists = self.lists.clone();
            let after_start = self.after_start.clone();
            Box::pin(async move {
                calls.lock().unwrap().push(argv.clone());
                if argv.iter().any(|word| word == "list-sessions") {
                    let mut count = lists.lock().unwrap();
                    *count += 1;
                    return ExecResult {
                        code: 0,
                        stdout: if *count > 1 {
                            after_start.unwrap_or_default()
                        } else {
                            String::new()
                        },
                        stderr: String::new(),
                    };
                }
                ExecResult::default()
            })
        }
    }

    #[derive(Clone, Copy)]
    struct FakeCompose;

    impl ComposeExec for FakeCompose {
        fn run(
            &self,
            _args: Vec<String>,
            _cwd: String,
            _timeout_ms: u64,
        ) -> BoxFuture<'static, Result<ComposeOutput, String>> {
            Box::pin(async {
                Ok(ComposeOutput {
                    code: 0,
                    out: "[]".into(),
                })
            })
        }
    }

    #[derive(Clone, Default)]
    struct DownFailsCompose {
        calls: Arc<Mutex<Vec<Vec<String>>>>,
    }

    impl ComposeExec for DownFailsCompose {
        fn run(
            &self,
            args: Vec<String>,
            _cwd: String,
            _timeout_ms: u64,
        ) -> BoxFuture<'static, Result<ComposeOutput, String>> {
            self.calls.lock().unwrap().push(args.clone());
            let listing = args.get(1).map(String::as_str) == Some("ls");
            Box::pin(async move {
                Ok(ComposeOutput {
                    code: if listing { 0 } else { 1 },
                    out: if listing {
                        "[]".into()
                    } else {
                        "compose still running".into()
                    },
                })
            })
        }
    }

    fn own() -> OwnRepoFn {
        Arc::new(|_| Box::pin(async { true }))
    }

    fn repo(path: &str) -> Repo {
        Repo {
            id: "r".into(),
            name: "repo".into(),
            path: path.into(),
            ..Repo::default()
        }
    }

    #[test]
    fn busy_only_counts_live_panes_not_detached_stacks() {
        let path = "/worktrees/app/tree1";
        let id = task_term_id(path, "stack");
        let mut hub = TaskHub::new(super::super::TaskHubDeps {
            config_dir: "/tmp/canopy-task-busy".into(),
            tmux: Some(vec!["tmux".into()]),
            runner: Arc::new(FakeTmux::default()),
            viewers: Arc::new(|_| Vec::new()),
            ports: None,
        });
        hub.state.insert(
            id.clone(),
            json!({
                "path": path,
                "name": "stack",
                "want": "running",
                "stack": true,
                "exitCode": 0,
            }),
        );
        assert!(!hub.busy(path));
        hub.panes.insert(
            id.clone(),
            TaskPane {
                term_id: id,
                task: "stack".into(),
                repo_id: "repo".into(),
                path: path.into(),
                dead: true,
                code: Some(0),
                created_at: 1,
                tree: None,
            },
        );
        assert!(!hub.busy(path));
        hub.panes
            .get_mut(&task_term_id(path, "stack"))
            .unwrap()
            .dead = false;
        assert!(hub.busy(path));
    }

    #[tokio::test]
    async fn failed_stack_stop_keeps_ports_reserved() {
        let root = tempdir().unwrap();
        let config = root.path().join("config");
        let checkout = root.path().join("repo");
        let tree_dir = config.join("worktrees/app/tree1");
        tokio::fs::create_dir_all(tree_dir.join(".canopy"))
            .await
            .unwrap();
        tokio::fs::create_dir_all(checkout.join(".canopy"))
            .await
            .unwrap();
        tokio::fs::write(
            checkout.join(".canopy/tasks.json"),
            br#"[{"name":"stack","compose":true,"cmd":"echo hi"}]"#,
        )
        .await
        .unwrap();
        let checkout = checkout.to_string_lossy().into_owned();
        let tree_dir = tree_dir.to_string_lossy().into_owned();
        let tree = TaskTree {
            id: "tree1".into(),
            dir: tree_dir.clone(),
            branch: "feature/tree1".into(),
        };
        let id = task_term_id(&tree_dir, "stack");
        let pool = Arc::new(crate::portpool::PortPool::new(vec![7900]));
        pool.seed(&id, &[7900]);
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut hub = TaskHub::new(super::super::TaskHubDeps {
            config_dir: config.to_string_lossy().into_owned(),
            tmux: Some(vec!["tmux".into()]),
            runner: Arc::new(FakeTmux::default()),
            viewers: Arc::new(|_| Vec::new()),
            ports: Some(pool.clone()),
        });
        hub.compose = Arc::new(DownFailsCompose {
            calls: calls.clone(),
        });
        hub.state.insert(
            id.clone(),
            json!({
                "repoId": "repo",
                "path": checkout.clone(),
                "name": "stack",
                "want": "running",
                "stack": true,
                "startedAt": 1,
                "tree": {"id":"tree1", "dir":tree_dir.clone(), "branch":"feature/tree1"},
                "ports": [7900],
            }),
        );
        let error = hub
            .act(
                &repo(&checkout),
                "stop",
                Some("stack"),
                None,
                Some(&tree),
                &own(),
            )
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_GATEWAY);
        assert_eq!(hub.state()[&id]["want"], "stopped");
        assert_eq!(hub.state()[&id]["ports"], json!([7900]));
        assert!(pool.hold("other", "other", 1).is_none());
        assert_eq!(calls.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn start_and_stop_are_durable_and_use_taskrun() {
        let root = tempdir().unwrap();
        let checkout = root.path().join("repo");
        tokio::fs::create_dir_all(checkout.join(".canopy"))
            .await
            .unwrap();
        tokio::fs::write(
            checkout.join(".canopy/tasks.json"),
            br#"[{"name":"dev","cmd":"echo hi"}]"#,
        )
        .await
        .unwrap();
        let config = root.path().join("config");
        let path = checkout.to_string_lossy().into_owned();
        let id = task_term_id(&path, "dev");
        let calls = Arc::new(Mutex::new(Vec::new()));
        let fake = Arc::new(FakeTmux {
            calls: calls.clone(),
            lists: Arc::new(Mutex::new(0)),
            after_start: Some(format!("canopy-{id}\tdev\tr\t{path}\t1\t7\t1\t\n")),
        });
        let mut hub = TaskHub::new(super::super::TaskHubDeps {
            config_dir: config.to_string_lossy().into_owned(),
            tmux: Some(vec!["tmux".into()]),
            runner: fake,
            viewers: Arc::new(|_| Vec::new()),
            ports: None,
        });
        hub.start().await;
        let r = repo(&path);
        hub.act(&r, "start", Some("dev"), None, None, &own())
            .await
            .unwrap();
        assert_eq!(hub.state()[&id]["want"], "running");
        assert!(
            calls
                .lock()
                .unwrap()
                .iter()
                .any(|call| call.iter().any(|word| word == "respawn-pane"))
        );
        hub.act(&r, "stop", Some("dev"), None, None, &own())
            .await
            .unwrap();
        assert_eq!(hub.state()[&id]["want"], "stopped");
        assert!(hub.state()[&id].get("exitedAt").is_some());
        assert_eq!(hub.state()[&id]["exitCode"], 7);
        assert!(hub.panes().get(&id).is_some_and(|pane| pane.dead));
    }

    #[tokio::test]
    async fn a_checked_worktree_default_dev_gets_compose_project_and_port() {
        let root = tempdir().unwrap();
        let checkout = root.path().join("repo");
        let config = root.path().join("config");
        let tree_dir = config.join("worktrees/app/tree1");
        tokio::fs::create_dir_all(tree_dir.join(".canopy"))
            .await
            .unwrap();
        tokio::fs::create_dir_all(checkout.join(".canopy"))
            .await
            .unwrap();
        tokio::fs::write(
            checkout.join(".canopy/tasks.json"),
            br#"[{"name":"stack","dev":true,"compose":true,"cmd":"echo hi"}]"#,
        )
        .await
        .unwrap();
        let path = checkout.to_string_lossy().into_owned();
        let tree = TaskTree {
            id: "tree1".into(),
            dir: tree_dir.to_string_lossy().into_owned(),
            branch: "feature/tree1".into(),
        };
        let fake = Arc::new(FakeTmux {
            calls: Arc::new(Mutex::new(Vec::new())),
            lists: Arc::new(Mutex::new(0)),
            after_start: None,
        });
        let pool = Arc::new(crate::portpool::PortPool::new(vec![7900]));
        let mut hub = TaskHub::new(super::super::TaskHubDeps {
            config_dir: config.to_string_lossy().into_owned(),
            tmux: Some(vec!["tmux".into()]),
            runner: fake.clone(),
            viewers: Arc::new(|_| Vec::new()),
            ports: Some(pool),
        });
        hub.compose = Arc::new(FakeCompose);
        hub.start().await;
        let r = repo(&path);
        hub.act(&r, "start", None, None, Some(&tree), &own())
            .await
            .unwrap();
        let id = task_term_id(&tree.dir, "stack");
        assert_eq!(hub.state()[&id]["stack"], true);
        assert_eq!(hub.state()[&id]["ports"], json!([7900]));
        let runs = canopy_core::worktree::worktrees_root(&config.to_string_lossy());
        let kept = config.join("trees").to_string_lossy().into_owned();
        let roots = ComposeRoots {
            runs: &runs,
            kept: &kept,
        };
        let project = project_name(&tree.dir, &roots).unwrap();
        let calls = fake.calls.lock().unwrap();
        let respawn = calls
            .iter()
            .find(|call| call.iter().any(|word| word == "respawn-pane"))
            .unwrap();
        assert!(
            respawn
                .iter()
                .any(|word| word == &format!("COMPOSE_PROJECT_NAME={project}"))
        );
        assert!(respawn.iter().any(|word| word == "PORT=7900"));
    }

    #[tokio::test]
    async fn missing_repo_stop_ghost_also_tears_down_recorded_stack() {
        let root = tempdir().unwrap();
        let config = root.path().join("config");
        let checkout = config.join("worktrees/app/gone");
        tokio::fs::create_dir_all(&checkout).await.unwrap();
        let path = checkout.to_string_lossy().into_owned();
        let fake = Arc::new(FakeTmux {
            calls: Arc::new(Mutex::new(Vec::new())),
            lists: Arc::new(Mutex::new(0)),
            after_start: None,
        });
        let mut hub = TaskHub::new(super::super::TaskHubDeps {
            config_dir: config.to_string_lossy().into_owned(),
            tmux: Some(vec!["tmux".into()]),
            runner: fake,
            viewers: Arc::new(|_| Vec::new()),
            ports: None,
        });
        hub.compose = Arc::new(FakeCompose);
        hub.start().await;
        let id = task_term_id(&path, "stack");
        hub.state.insert(
            id.clone(),
            json!({
                "repoId": "gone",
                "path": path,
                "name": "stack",
                "want": "running",
                "stack": true,
                "startedAt": 1,
            }),
        );
        hub.panes.insert(
            id,
            TaskPane {
                term_id: task_term_id(&path, "stack"),
                task: "stack".into(),
                repo_id: "gone".into(),
                path: path.clone(),
                dead: true,
                code: Some(0),
                created_at: 1,
                tree: None,
            },
        );
        let tasks = hub.stop_ghost("gone", "stack").await.unwrap().unwrap();
        assert_eq!(
            hub.state()[&task_term_id(&path, "stack")]["want"],
            "stopped"
        );
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0]["repoId"], "gone");
    }
}
