//! Native task definitions, tmux sessions, durable state and task views.

mod actions;
mod definitions;
mod ports;
mod supervision;
mod sweep;

use axum::Router;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use canopy_core::store::load_config_at;
use canopy_core::taskrun::{
    RealTaskRun, TaskPaneReading, TaskRunExec, TaskState, list_task_panes, read_task_files,
    read_task_state, write_task_state,
};
use canopy_core::tasks::{
    MergeResult, PaneInput, StatusInput, TASK_TIMINGS, detect_tasks, listed_task, merge_tasks,
    pane_reading, parse_task_file, task_status,
};
use canopy_core::tmux::{TaskPane, TaskSetup, bun_setup};
use canopy_core::types::Repo;
#[cfg(test)]
use futures_util::future::BoxFuture;
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;

use crate::app::AppState;
use crate::gate::GateCaller;
use crate::routes::repo_of;

use crate::app::OwnRepoFn;
pub type ViewersFn = Arc<dyn Fn(&str) -> Vec<String> + Send + Sync>;

/// Task reservations share the port range used by kept worktrees.
pub trait TaskPorts: Send + Sync {
    fn kept_port(&self, _dir: &str) -> Option<u16> {
        None
    }
    fn hold(&self, owner: &str, key: &str, count: usize, taken: &HashSet<u16>) -> Option<Vec<u16>> {
        let _ = (owner, key, count, taken);
        None
    }
    fn seed(&self, owner: &str, ports: &[u16]);
    fn release(&self, owner: &str);
}

impl TaskPorts for crate::portpool::PortPool {
    fn kept_port(&self, dir: &str) -> Option<u16> {
        self.kept_port(dir)
    }
    fn hold(&self, owner: &str, key: &str, count: usize, taken: &HashSet<u16>) -> Option<Vec<u16>> {
        self.hold_with_taken(owner, key, count, taken)
    }

    fn seed(&self, owner: &str, ports: &[u16]) {
        crate::portpool::PortPool::seed(self, owner, ports);
    }

    fn release(&self, owner: &str) {
        crate::portpool::PortPool::release(self, owner);
    }
}

/// File, tmux and port dependencies for the task hub.
pub struct TaskHubDeps {
    pub config_dir: String,
    pub tmux: Option<Vec<String>>,
    pub runner: Arc<dyn TaskRunExec>,
    pub viewers: ViewersFn,
    pub ports: Option<Arc<dyn TaskPorts>>,
}

impl TaskHubDeps {
    pub fn production(
        config_dir: impl Into<String>,
        tmux: Option<Vec<String>>,
        ports: Arc<crate::portpool::PortPool>,
    ) -> Self {
        Self {
            config_dir: config_dir.into(),
            tmux,
            runner: Arc::new(RealTaskRun),
            viewers: Arc::new(|_| Vec::new()),
            ports: Some(ports),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct Defs {
    merged: Vec<Value>,
    errors: Vec<String>,
    setup: Option<TaskSetup>,
}

/// The JSON shape returned by task reads. Trees is absent when no worktree
/// task exists, matching the Bun response.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TasksResult {
    pub tasks: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trees: Option<Vec<Value>>,
    pub errors: Vec<String>,
}

pub struct TaskHub {
    deps: TaskHubDeps,
    compose: Arc<dyn crate::stacks::ComposeExec>,
    self_path: String,
    state: TaskState,
    /// Tmux's list order is observable in the top bar. Keep it instead of
    /// sorting through a hash map so deleted-definition/ghost tasks retain
    /// the same order as the Bun Map built from the pane listing.
    panes: IndexMap<String, TaskPane>,
    defs: HashMap<String, Defs>,
    told: HashMap<String, Value>,
    started: bool,
    stopped: bool,
    stop: watch::Sender<bool>,
    supervisor: Option<JoinHandle<()>>,
    no_server_since: Option<u64>,
    app: std::sync::Weak<AppState>,
    answering: bool,
    recovered: bool,
    next_sweep: u64,
    read_ports_at: u64,
    read_ports: HashMap<String, u16>,
    listeners: Option<ports::ListenerRead>,
    deaths: HashSet<String>,
    retry_at: HashMap<String, u64>,
    restarts: HashMap<String, u64>,
    changed: HashSet<String>,
}

impl TaskHub {
    pub fn new(deps: TaskHubDeps) -> Self {
        let (stop, _) = watch::channel(false);
        Self {
            deps,
            compose: Arc::new(crate::stacks::real_compose()),
            self_path: canopy_core::version::canopy_dir(),
            state: Map::new(),
            panes: IndexMap::new(),
            defs: HashMap::new(),
            told: HashMap::new(),
            started: false,
            stopped: false,
            stop,
            supervisor: None,
            no_server_since: None,
            app: Default::default(),
            answering: false,
            recovered: false,
            next_sweep: 0,
            read_ports_at: 0,
            read_ports: Default::default(),
            listeners: None,
            deaths: Default::default(),
            retry_at: Default::default(),
            restarts: Default::default(),
            changed: Default::default(),
        }
    }

    pub(crate) fn connect(&mut self, app: &Arc<AppState>) {
        self.app = Arc::downgrade(app);
        self.listeners = Some(Arc::new(|| Box::pin(canopy_core::ports::listening_ports())));
        self.set_viewers(viewers(app));
    }

    pub fn knows(&self, term_id: &str) -> bool {
        self.panes.contains_key(term_id) || self.state.contains_key(term_id)
    }

    pub fn repo_of(&self, term_id: &str) -> Option<String> {
        self.panes
            .get(term_id)
            .map(|pane| pane.repo_id.clone())
            .or_else(|| {
                self.state
                    .get(term_id)
                    .and_then(|record| string_field(record, "repoId"))
                    .map(String::from)
            })
    }

    /// Load durable state and take the first injected/production pane read.
    pub async fn start(&mut self) {
        if self.started || self.stopped {
            return;
        }
        self.started = true;
        self.state = read_task_state(&self.deps.config_dir).await;
        self.seed_ports();
        if self.deps.tmux.is_some() {
            self.tick().await;
        }
    }

    /// Schedule pane reads without delaying server startup. The background
    /// task holds a weak reference between ticks.
    pub fn start_supervisor(&mut self, hub: &Arc<Mutex<Self>>) {
        self.start_supervisor_with_interval(hub, Duration::from_millis(TASK_TIMINGS.tick));
    }

    /// Testable form of `start_supervisor` with a shorter interval.
    pub fn start_supervisor_with_interval(&mut self, hub: &Arc<Mutex<Self>>, interval: Duration) {
        if self.supervisor.is_some() || self.stopped || self.deps.tmux.is_none() {
            return;
        }
        let weak = Arc::downgrade(hub);
        let mut stopped = self.stop.subscribe();
        self.supervisor = Some(tokio::spawn(async move {
            let mut delay = Duration::ZERO;
            loop {
                tokio::select! {
                    changed = stopped.changed() => {
                        if changed.is_err() || *stopped.borrow() { break; }
                    }
                    _ = tokio::time::sleep(delay) => {
                        let Some(hub) = weak.upgrade() else { break };
                        let mut hub = hub.lock().await;
                        if hub.stopped { break; }
                        if hub.started { hub.tick().await; } else { hub.start().await; }
                        delay = interval;
                        let now = canopy_core::types::now_ms().max(0) as u64;
                        if !hub.answering {
                            let bump = now.saturating_add(interval.as_millis() as u64);
                            for at in hub.retry_at.values_mut() {
                                if *at <= now {
                                    *at = bump;
                                }
                            }
                        } else if let Some(at) = hub.retry_at.values().min() {
                            delay = interval.min(Duration::from_millis(at.saturating_sub(now)));
                        }
                    }
                }
            }
        }));
    }

    /// Stop all future listing work. The handle is aborted as well as
    /// signalled so shutdown cannot leave a pane command behind the server.
    pub fn shutdown(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        self.stop.send_replace(true);
        if let Some(task) = self.supervisor.take() {
            task.abort();
        }
    }

    /// One serialized supervisor pass. An unavailable tmux read leaves both
    /// panes and durable state untouched; an answered list may release ports
    /// for records that are no longer up.
    pub async fn tick(&mut self) {
        if self.stopped || !self.started || self.deps.tmux.is_none() {
            return;
        }
        self.refresh_panes().await;
        if self.answering
            && let Some(app) = self.app.upgrade()
        {
            self.supervise(&app).await;
        }
    }

    /// Refresh the pane map without changing it when tmux is temporarily
    /// unavailable. A clean no-server answer with no live panes means empty;
    /// beside a live pane it is held for a later tick.
    pub async fn refresh_panes(&mut self) -> TaskPaneReading {
        if self.stopped {
            return TaskPaneReading::Unavailable;
        }
        let Some(base) = self.deps.tmux.as_deref() else {
            return TaskPaneReading::Unavailable;
        };
        let answer = list_task_panes(self.deps.runner.as_ref(), base).await;
        let had_live = self.panes.values().any(|pane| !pane.dead);
        let input = match answer.clone() {
            TaskPaneReading::List(panes) => PaneInput::List(panes),
            TaskPaneReading::NoServer => PaneInput::NoServer,
            TaskPaneReading::Unavailable => PaneInput::NoAnswer,
        };
        let reading = pane_reading(
            input,
            had_live,
            self.no_server_since,
            canopy_core::types::now_ms().max(0) as u64,
            TASK_TIMINGS.no_server_grace,
        );
        self.no_server_since = reading.since;
        self.answering = false;
        let Some(panes) = reading.panes else {
            return answer;
        };
        self.answering = self
            .accept_listing(panes, canopy_core::types::now_ms())
            .await;
        answer
    }

    #[cfg(test)]
    pub fn set_panes(&mut self, panes: Vec<TaskPane>) {
        self.panes = panes
            .into_iter()
            .map(|pane| (pane.term_id.clone(), pane))
            .collect();
    }

    #[cfg(test)]
    pub fn state(&self) -> &TaskState {
        &self.state
    }

    #[cfg(test)]
    pub fn panes(&self) -> &IndexMap<String, TaskPane> {
        &self.panes
    }

    pub fn set_viewers(&mut self, viewers: ViewersFn) {
        self.deps.viewers = viewers;
    }

    fn seed_ports(&self) {
        let Some(ports) = &self.deps.ports else {
            return;
        };
        for (id, record) in &self.state {
            let values = ports_of(record);
            if !values.is_empty() {
                ports.seed(id, &values);
            }
        }
    }

    async fn defs_of(&mut self, repo: &Repo, fresh: bool, own: &OwnRepoFn) -> Defs {
        if !fresh && let Some(cached) = self.defs.get(&repo.path) {
            return cached.clone();
        }
        let files = read_task_files(&repo.path).await;
        let (repo_patches, mut errors) = files
            .repo_file
            .as_deref()
            .map(parse_task_file)
            .unwrap_or_default();
        let detected = detect_tasks(&files);
        let canopy = self.canopy_patches(&repo.path);
        let own = own(repo.clone()).await;
        let MergeResult {
            tasks: merged,
            errors: merge_errors,
        } = merge_tasks(&detected, &repo_patches, &canopy, own);
        errors.extend(merge_errors);

        let setup = files
            .gates
            .as_deref()
            .and_then(|text| canopy_core::gates::parse_gates_file(text).ok())
            .and_then(|gates| gates.get("setup").and_then(Value::as_str).map(task_setup))
            .or_else(|| files.pkg.as_ref().map(|_| bun_setup()));
        let defs = Defs {
            merged,
            errors,
            setup,
        };
        self.defs.insert(repo.path.clone(), defs.clone());
        defs
    }

    fn canopy_patches(&self, path: &str) -> Vec<Value> {
        load_config_at(&self.deps.config_dir)
            .ok()
            .and_then(|config| config.get("tasks").cloned())
            .and_then(|tasks| tasks.as_object().cloned())
            .and_then(|tasks| tasks.get(path).cloned())
            .and_then(|patches| patches.as_array().cloned())
            .unwrap_or_default()
    }

    fn info(
        &self,
        repo: &Repo,
        definition: &Value,
        gone: Option<&str>,
        tree: Option<&Value>,
    ) -> Value {
        let Some(definition) = definition.as_object() else {
            return Value::Null;
        };
        let dir = tree
            .and_then(|value| value.get("dir"))
            .and_then(Value::as_str)
            .unwrap_or(&repo.path);
        let name = definition
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let term_id = canopy_core::taskrun::task_term_id(dir, name);
        let viewers = (self.deps.viewers)(&term_id);
        let pane = self.panes.get(&term_id);
        let record = self.state.get(&term_id);
        let retry_at = self.retry_at.get(&term_id).copied();
        let restarts = self.restarts.get(&term_id).copied().unwrap_or(0);
        let stack_up = record.is_some_and(|record| {
            bool_field(record, "stack")
                && string_field(record, "want") == Some("running")
                && number_field(record, "exitCode") == Some(0.0)
        });
        let status = if stack_up {
            "running"
        } else {
            task_status(&StatusInput {
                live: pane.is_some(),
                dead: pane.is_some_and(|pane| pane.dead),
                want: record.and_then(|record| string_field(record, "want")),
                exited_at: record
                    .and_then(|record| number_field(record, "exitedAt"))
                    .map(|n| n as u64),
                exit_code: record.and_then(|r| number_field(r, "exitCode")),
                retry_at,
                gave_up: record.is_some_and(|record| bool_field(record, "gaveUp")),
            })
        };
        let mut out = definition.clone();
        out.insert("repoId".into(), Value::String(repo.id.clone()));
        let read_port = self.read_ports.get(&term_id);
        out.insert("termId".into(), Value::String(term_id));
        out.insert("status".into(), Value::String(status.into()));
        out.insert("live".into(), Value::Bool(pane.is_some()));
        if let Some(value) = record.and_then(|record| record.get("startedAt")) {
            out.insert("startedAt".into(), value.clone());
        }
        if let Some(value) = record.and_then(|record| record.get("exitedAt")) {
            out.insert("exitedAt".into(), value.clone());
        }
        if let Some(value) = record.and_then(|record| record.get("exitCode")) {
            out.insert("exitCode".into(), value.clone());
        }
        if let Some(value) = retry_at {
            out.insert("retryAt".into(), Value::from(value));
        }
        out.insert("restarts".into(), Value::from(restarts));
        out.insert(
            "viewers".into(),
            Value::Array(viewers.into_iter().map(Value::String).collect()),
        );
        if let Some(gone) = gone {
            out.insert("gone".into(), Value::String(gone.into()));
        }
        if let Some(tree) = tree {
            out.insert("tree".into(), tree.clone());
        }
        if let Some(ports) = record.and_then(|record| record.get("ports")) {
            out.insert("ports".into(), ports.clone());
            if let Some(port) = ports.as_array().and_then(|ports| ports.first()) {
                out.insert("port".into(), port.clone());
            }
        }
        if let Some(port) = read_port {
            out.entry("port").or_insert_with(|| Value::from(*port));
        }
        Value::Object(out)
    }

    fn tree_infos(&self, repo: &Repo, merged: &[Value]) -> Vec<Value> {
        self.state
            .values()
            .filter_map(|record| {
                let tree = record.get("tree")?.as_object()?;
                if string_field(record, "path") != Some(repo.path.as_str()) {
                    return None;
                }
                let name = string_field(record, "name")?;
                let definition = merged
                    .iter()
                    .find(|definition| definition.get("name").and_then(Value::as_str) == Some(name))
                    .cloned()
                    .unwrap_or_else(|| synthetic(name));
                Some(self.info(repo, &definition, None, Some(&Value::Object(tree.clone()))))
            })
            .collect()
    }

    pub async fn tasks_of(&mut self, repo: &Repo, fresh: bool, own: &OwnRepoFn) -> TasksResult {
        let defs = self.defs_of(repo, fresh, own).await;
        let mut tasks: Vec<Value> = defs
            .merged
            .iter()
            .map(|definition| self.info(repo, definition, None, None))
            .collect();
        for pane in self.panes.values() {
            if pane.tree.is_some()
                || pane.path != repo.path
                || defs.merged.iter().any(|definition| {
                    definition.get("name").and_then(Value::as_str) == Some(pane.task.as_str())
                })
            {
                continue;
            }
            tasks.push(self.info(repo, &synthetic(&pane.task), Some("definition"), None));
        }
        let trees = self.tree_infos(repo, &defs.merged);
        TasksResult {
            tasks,
            trees: (!trees.is_empty()).then_some(trees),
            errors: defs.errors,
        }
    }

    pub async fn all(&mut self, repos: &[Repo], own: &OwnRepoFn) -> Vec<Value> {
        let mut out = Vec::new();
        for repo in repos {
            if repo.forge.is_some() {
                continue;
            }
            let has = self.panes.values().any(|pane| pane.path == repo.path)
                || self
                    .state
                    .values()
                    .any(|record| string_field(record, "path") == Some(repo.path.as_str()));
            if !has {
                continue;
            }
            let tasks = self.tasks_of(repo, false, own).await;
            out.extend(tasks.tasks.into_iter().filter(|task| {
                task.get("status")
                    .and_then(Value::as_str)
                    .is_some_and(listed_task)
            }));
        }
        out.extend(self.ghosts(repos));
        out
    }

    /// A terminal joined or left. Recompute viewers for each repo with a pane.
    pub(crate) async fn viewers_changed(&mut self, app: &AppState) {
        if self.stopped || self.panes.is_empty() {
            return;
        }
        let repos = app.result.read().await.repos.clone();
        let own = app.repo_owner();
        for repo in repos {
            if self.panes.values().any(|pane| pane.path == repo.path) {
                let result = self.tasks_of(&repo, false, &own).await;
                self.tell(app, &repo, &result);
            }
        }
    }

    fn ghosts(&self, repos: &[Repo]) -> Vec<Value> {
        self.panes
            .values()
            .filter(|pane| pane.tree.is_none() && !repos.iter().any(|repo| repo.path == pane.path))
            .map(|pane| {
                let repo = Repo {
                    id: pane.repo_id.clone(),
                    name: pane.repo_id.clone(),
                    path: pane.path.clone(),
                    ..Repo::default()
                };
                self.info(&repo, &synthetic(&pane.task), Some("repo"), None)
            })
            .collect()
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/api/repos/tasks/def",
            axum::routing::any(definitions::route),
        )
        // another method meets tasks.ts's own refusals in its order (tmux, the
        // repo, the forge, then "not found"), plain as its `json()` gives them
        .route("/api/tasks", get(read).fallback(read))
        .route(
            "/api/repos/tasks",
            get(read).post(actions::route).fallback(read),
        )
}

fn viewers(s: &Arc<AppState>) -> ViewersFn {
    let weak = Arc::downgrade(s);
    Arc::new(move |id| {
        let Some(s) = weak.upgrade() else {
            return Vec::new();
        };
        s.shells
            .get()
            .map(|terms| terms.viewers(id, &s))
            .unwrap_or_default()
    })
}

fn task_json(status: StatusCode, body: Value) -> Response {
    (
        status,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        canopy_core::jsjson::stringify_compact(&body),
    )
        .into_response()
}

async fn read(
    State(s): State<Arc<AppState>>,
    method: Method,
    uri: Uri,
    caller: Option<axum::extract::Extension<GateCaller>>,
) -> Response {
    if !s.gates.tmux {
        return task_json(
            StatusCode::SERVICE_UNAVAILABLE,
            serde_json::json!({"error":"tasks need tmux on this backend"}),
        );
    }
    if uri.path() == "/api/tasks" && method == Method::GET {
        let repos = s.result.read().await.repos.clone();
        let mut hub = s.tasks.lock().await;
        hub.start().await;
        hub.start_supervisor(&s.tasks);
        hub.set_viewers(viewers(&s));
        return task_json(
            StatusCode::OK,
            Value::Array(hub.all(&repos, &s.repo_owner()).await),
        );
    }
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(repo) => repo,
        Err(response) if response.status() == StatusCode::NOT_FOUND => {
            return task_json(
                StatusCode::NOT_FOUND,
                serde_json::json!({"error":"unknown repo"}),
            );
        }
        Err(response) => return *response,
    };
    if repo.forge.is_some() {
        return task_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({
                "error": format!("{} is on the forge; there is nothing to run", repo.name)
            }),
        );
    }
    if method != Method::GET {
        return task_json(
            StatusCode::NOT_FOUND,
            serde_json::json!({"error":"not found"}),
        );
    }
    let own = s.repo_owner();
    let mut hub = s.tasks.lock().await;
    hub.start().await;
    hub.start_supervisor(&s.tasks);
    hub.set_viewers(viewers(&s));
    let result = hub.tasks_of(&repo, true, &own).await;
    task_json(
        StatusCode::OK,
        serde_json::to_value(result).unwrap_or(Value::Null),
    )
}

fn synthetic(name: &str) -> Value {
    let mut definition = Map::new();
    definition.insert("name".into(), Value::String(name.into()));
    definition.insert("cmd".into(), Value::String(String::new()));
    definition.insert("source".into(), Value::String("detected".into()));
    Value::Object(definition)
}

fn task_setup(line: &str) -> TaskSetup {
    TaskSetup {
        line: line.to_string(),
        if_any: None,
    }
}

fn string_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn number_field(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(Value::as_f64)
}

fn bool_field(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn ports_of(value: &Value) -> Vec<u16> {
    value
        .get("ports")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64)
        .filter(|port| *port > 0 && *port <= u64::from(u16::MAX))
        .map(|port| port as u16)
        .collect()
}

impl Drop for TaskHub {
    fn drop(&mut self) {
        self.stop.send_replace(true);
        if let Some(task) = self.supervisor.take() {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use canopy_core::exec::{ExecOptions, ExecResult};
    use canopy_core::taskrun::{TaskRunExec, task_term_id};
    use canopy_core::tmux::session_name;
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    use tempfile::tempdir;

    #[derive(Clone)]
    struct FakeTmux {
        output: String,
        calls: Arc<Mutex<usize>>,
        code: i32,
        stderr: String,
    }

    impl TaskRunExec for FakeTmux {
        fn run(
            &self,
            argv: Vec<String>,
            _opts: ExecOptions,
        ) -> futures_util::future::BoxFuture<'static, ExecResult> {
            let output = self.output.clone();
            let calls = self.calls.clone();
            let code = self.code;
            let stderr = self.stderr.clone();
            Box::pin(async move {
                if argv.iter().any(|word| word == "list-sessions") {
                    *calls.lock().unwrap() += 1;
                    ExecResult {
                        code,
                        stdout: output,
                        stderr,
                    }
                } else {
                    ExecResult::default()
                }
            })
        }
    }

    #[derive(Default)]
    struct FakePorts {
        seeded: Mutex<Vec<(String, Vec<u16>)>>,
        released: Mutex<Vec<String>>,
    }

    impl TaskPorts for FakePorts {
        fn seed(&self, owner: &str, ports: &[u16]) {
            self.seeded
                .lock()
                .unwrap()
                .push((owner.to_string(), ports.to_vec()));
        }

        fn release(&self, owner: &str) {
            self.released.lock().unwrap().push(owner.to_string());
        }
    }

    fn repo(path: String) -> Repo {
        Repo {
            id: "repo".into(),
            name: "repo".into(),
            path,
            ..Repo::default()
        }
    }

    fn always_own() -> OwnRepoFn {
        Arc::new(|_: Repo| Box::pin(async { true }) as BoxFuture<'static, bool>)
    }

    #[tokio::test]
    async fn start_reads_state_and_panes_then_resolves_definitions() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("config");
        let checkout = dir.path().join("checkout");
        tokio::fs::create_dir_all(checkout.join(".canopy"))
            .await
            .unwrap();
        tokio::fs::write(
            checkout.join("package.json"),
            br#"{"scripts":{"dev":"vite","test":"bun test"}}"#,
        )
        .await
        .unwrap();
        let checkout = checkout.to_string_lossy().into_owned();
        let config = config.to_string_lossy().into_owned();
        let id = task_term_id(&checkout, "dev");
        let mut state = Map::new();
        state.insert(
            id.clone(),
            json!({"repoId":"repo","path":checkout,"name":"dev","want":"running","startedAt":7}),
        );
        canopy_core::taskrun::write_task_state(&config, &state)
            .await
            .unwrap();
        let panes = format!("{}\tdev\trepo\t{}\t0\t\t1\t\n", session_name(&id), checkout);
        let calls = Arc::new(Mutex::new(0));
        let fake = Arc::new(FakeTmux {
            output: panes,
            calls: calls.clone(),
            code: 0,
            stderr: String::new(),
        });
        let r = repo(checkout.clone());
        let mut hub = TaskHub::new(TaskHubDeps {
            config_dir: config,
            tmux: Some(vec!["tmux".into()]),
            runner: fake,
            viewers: Arc::new(|_| Vec::new()),
            ports: None,
        });
        hub.start().await;
        assert_eq!(*calls.lock().unwrap(), 1);
        assert!(hub.knows(&id));
        let own = always_own();
        let got = hub.tasks_of(&r, true, &own).await;
        assert_eq!(got.errors, Vec::<String>::new());
        assert_eq!(got.tasks.len(), 2);
        let dev = got.tasks.iter().find(|task| task["name"] == "dev").unwrap();
        assert_eq!(dev["termId"], id);
        assert_eq!(dev["status"], "running");
        assert_eq!(dev["live"], true);
        assert_eq!(dev["source"], "detected");
    }

    #[tokio::test]
    async fn all_lists_only_non_idle_tasks_and_preserves_a_ghost() {
        let dir = tempdir().unwrap();
        let checkout = dir.path().join("checkout");
        tokio::fs::create_dir_all(&checkout).await.unwrap();
        tokio::fs::write(
            checkout.join("package.json"),
            br#"{"scripts":{"dev":"vite"}}"#,
        )
        .await
        .unwrap();
        let checkout = checkout.to_string_lossy().into_owned();
        let repo = repo(checkout.clone());
        let fake = Arc::new(FakeTmux {
            output: String::new(),
            calls: Arc::new(Mutex::new(0)),
            code: 0,
            stderr: String::new(),
        });
        let mut hub = TaskHub::new(TaskHubDeps {
            config_dir: dir.path().join("config").to_string_lossy().into_owned(),
            tmux: Some(vec!["tmux".into()]),
            runner: fake,
            viewers: Arc::new(|_| Vec::new()),
            ports: None,
        });
        hub.set_panes(vec![
            TaskPane {
                term_id: task_term_id(&checkout, "dev"),
                task: "dev".into(),
                repo_id: "repo".into(),
                path: checkout,
                dead: false,
                code: None,
                created_at: 1,
                tree: None,
            },
            TaskPane {
                term_id: task_term_id("/missing", "watch"),
                task: "watch".into(),
                repo_id: "old".into(),
                path: "/missing".into(),
                dead: false,
                code: None,
                created_at: 1,
                tree: None,
            },
        ]);
        let own = always_own();
        let repos = [repo];
        let all = hub.all(&repos, &own).await;
        assert_eq!(all.len(), 2);
        assert!(all.iter().any(|task| task["gone"] == "repo"));
        assert!(all.iter().any(|task| task["name"] == "dev"));
    }

    #[tokio::test]
    async fn sweep_reaps_only_unwatched_dead_panes_and_preserves_defined_and_remote_tasks() {
        use canopy_core::taskrun::{append_mark, log_path};
        use std::time::{Duration, SystemTime};
        let dir = tempdir().unwrap();
        let config = dir.path().join("config").to_string_lossy().into_owned();
        let path = dir.path().join("app");
        tokio::fs::create_dir_all(path.join(".canopy"))
            .await
            .unwrap();
        tokio::fs::write(
            path.join(".canopy/tasks.json"),
            r#"[{"name":"defined","cmd":"true"}]"#,
        )
        .await
        .unwrap();
        let local = repo(path.to_string_lossy().into_owned());
        let remote = Repo {
            id: "remote".into(),
            path: "ssh://fixture/remote".into(),
            host: Some("fixture".into()),
            ..Repo::default()
        };
        let watched = task_term_id(&local.path, "watched");
        let running = task_term_id(&local.path, "running");
        let expired = task_term_id(&local.path, "expired");
        let defined = task_term_id(&local.path, "defined");
        let recent = task_term_id(&local.path, "recent");
        let unknown = task_term_id(&remote.path, "unknown");
        let viewers = watched.clone();
        #[derive(Default)]
        struct Kills(Mutex<Vec<Vec<String>>>);
        impl TaskRunExec for Kills {
            fn run(&self, argv: Vec<String>, _: ExecOptions) -> BoxFuture<'static, ExecResult> {
                self.0.lock().unwrap().push(argv);
                Box::pin(async { ExecResult::default() })
            }
        }
        let calls = Arc::new(Kills::default());
        let mut hub = TaskHub::new(TaskHubDeps {
            config_dir: config.clone(),
            tmux: Some(vec!["fixture".into()]),
            runner: calls.clone(),
            viewers: Arc::new(move |id| {
                if id == viewers {
                    vec!["browser".into()]
                } else {
                    vec![]
                }
            }),
            ports: None,
        });
        for (name, id, repo) in [
            ("watched", &watched, &local),
            ("running", &running, &local),
            ("expired", &expired, &local),
            ("defined", &defined, &local),
            ("recent", &recent, &local),
            ("unknown", &unknown, &remote),
        ] {
            hub.state.insert(id.clone(), json!({"repoId":repo.id, "path":repo.path, "name":name, "want":"stopped", "exitedAt":1}));
            append_mark(&config, id, 1, "true").await.unwrap();
            if name != "recent" {
                std::fs::File::open(log_path(&config, id))
                    .unwrap()
                    .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1))
                    .unwrap();
            }
            if matches!(name, "watched" | "running" | "expired") {
                hub.panes.insert(
                    id.clone(),
                    TaskPane {
                        term_id: id.clone(),
                        repo_id: repo.id.clone(),
                        path: repo.path.clone(),
                        task: name.into(),
                        tree: None,
                        dead: name != "running",
                        code: None,
                        created_at: 0,
                    },
                );
            }
        }
        hub.sweep(
            &[local, remote],
            &always_own(),
            canopy_core::types::now_ms() as u64,
        )
        .await
        .unwrap();
        assert_eq!(
            *calls.0.lock().unwrap(),
            vec![canopy_core::tmux::kill_args(&["fixture".into()], &expired)]
        );
        let saved = read_task_state(&config).await;
        for id in [&watched, &running, &defined, &unknown] {
            assert!(saved.contains_key(id));
            assert!(std::path::Path::new(&log_path(&config, id)).exists());
        }
        assert!(!saved.contains_key(&expired));
        assert!(!std::path::Path::new(&log_path(&config, &expired)).exists());
        assert!(!saved.contains_key(&recent));
        assert!(std::path::Path::new(&log_path(&config, &recent)).exists());
    }

    #[tokio::test]
    async fn listing_records_a_vanished_pane_and_preserves_a_prior_exit() {
        let dir = tempdir().unwrap();
        let config = dir.path().to_str().unwrap().to_owned();
        let id = task_term_id("/checkout", "dev");
        let mut hub = TaskHub::new(TaskHubDeps {
            config_dir: config.clone(),
            tmux: None,
            runner: Arc::new(RealTaskRun),
            viewers: Arc::new(|_| Vec::new()),
            ports: None,
        });
        let pane = TaskPane {
            term_id: id.clone(),
            repo_id: "repo".into(),
            path: "/checkout".into(),
            task: "dev".into(),
            tree: None,
            dead: false,
            code: None,
            created_at: 1,
        };
        hub.state.insert(
            id.clone(),
            json!({"repoId":"repo", "path":"/checkout", "name":"dev",
            "want":"running", "startedAt":1, "fails":2, "ports":[7900]}),
        );
        hub.accept_listing(vec![pane.clone()], 100_000).await;
        assert_eq!(hub.state[&id]["ports"], json!([7900]));
        assert!(!hub.state[&id].as_object().unwrap().contains_key("fails"));
        hub.accept_listing(vec![], 100_002).await;
        let stored = read_task_state(&config).await;
        assert_eq!(stored[&id]["exitedAt"], 100_002);
        assert_eq!(stored[&id].get("exitCode"), Some(&Value::Null));
        assert!(stored[&id].get("ports").is_none());
        let dead = TaskPane {
            dead: true,
            code: Some(7),
            ..pane
        };
        hub.accept_listing(vec![dead.clone()], 100_010).await;
        assert_eq!(read_task_state(&config).await, stored);
        // A failed task first seen in a dead tmux pane keeps the real status.
        hub.state
            .get_mut(&id)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("exitedAt");
        hub.accept_listing(vec![dead], 100_011).await;
        assert_eq!(read_task_state(&config).await[&id]["exitCode"], 7);
    }

    #[tokio::test]
    async fn first_answer_releases_stopped_ports_and_persists_the_state() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("config").to_string_lossy().into_owned();
        let id = task_term_id("/checkout", "dev");
        let mut state = Map::new();
        state.insert(
            id.clone(),
            json!({
                "repoId":"repo", "path":"/checkout", "name":"dev",
                "want":"stopped", "ports":[7900,7901]
            }),
        );
        canopy_core::taskrun::write_task_state(&config, &state)
            .await
            .unwrap();
        let ports = Arc::new(FakePorts::default());
        let fake = Arc::new(FakeTmux {
            output: String::new(),
            calls: Arc::new(Mutex::new(0)),
            code: 0,
            stderr: String::new(),
        });
        let mut hub = TaskHub::new(TaskHubDeps {
            config_dir: config.clone(),
            tmux: Some(vec!["tmux".into()]),
            runner: fake,
            viewers: Arc::new(|_| Vec::new()),
            ports: Some(ports.clone()),
        });
        hub.start().await;
        assert_eq!(
            ports.seeded.lock().unwrap().as_slice(),
            &[(id.clone(), vec![7900, 7901])]
        );
        assert_eq!(
            ports.released.lock().unwrap().as_slice(),
            std::slice::from_ref(&id)
        );
        assert!(hub.state()[&id].get("ports").is_none());
        let disk = canopy_core::taskrun::read_task_state(&config).await;
        assert!(disk[&id].get("ports").is_none());
    }

    #[tokio::test]
    async fn an_unavailable_listing_preserves_state_and_ports() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("config").to_string_lossy().into_owned();
        let id = task_term_id("/checkout", "dev");
        let mut state = Map::new();
        state.insert(
            id.clone(),
            json!({
                "repoId":"repo", "path":"/checkout", "name":"dev",
                "want":"stopped", "ports":[7900]
            }),
        );
        canopy_core::taskrun::write_task_state(&config, &state)
            .await
            .unwrap();
        let ports = Arc::new(FakePorts::default());
        let fake = Arc::new(FakeTmux {
            output: String::new(),
            calls: Arc::new(Mutex::new(0)),
            code: 1,
            stderr: "permission denied".into(),
        });
        let mut hub = TaskHub::new(TaskHubDeps {
            config_dir: config,
            tmux: Some(vec!["tmux".into()]),
            runner: fake,
            viewers: Arc::new(|_| Vec::new()),
            ports: Some(ports.clone()),
        });
        hub.start().await;
        assert!(hub.state()[&id].get("ports").is_some());
        assert!(ports.released.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn supervisor_ticks_before_a_route_and_stops_without_late_reads() {
        let dir = tempdir().unwrap();
        let calls = Arc::new(Mutex::new(0));
        let fake = Arc::new(FakeTmux {
            output: String::new(),
            calls: calls.clone(),
            code: 0,
            stderr: String::new(),
        });
        let hub = Arc::new(tokio::sync::Mutex::new(TaskHub::new(TaskHubDeps {
            config_dir: dir.path().join("config").to_string_lossy().into_owned(),
            tmux: Some(vec!["tmux".into()]),
            runner: fake,
            viewers: Arc::new(|_| Vec::new()),
            ports: None,
        })));
        {
            let mut guard = hub.lock().await;
            guard.start_supervisor_with_interval(&hub, Duration::from_millis(10));
        }
        // a 10 ms tick, waited for rather than slept on: under a loaded
        // workspace run 60 ms was not always one tick
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while *calls.lock().unwrap() == 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the supervisor never ticked"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let before = {
            let mut guard = hub.lock().await;
            guard.shutdown();
            *calls.lock().unwrap()
        };
        // ten ticks' worth after the stop, and not one read more
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(*calls.lock().unwrap(), before);
    }
}
