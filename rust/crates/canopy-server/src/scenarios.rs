//! The holdout scenarios' server half, as the landing queue uses it
//! (`src/server/scenarios.ts`): where a repo's set lives, its settings in
//! the main checkout, the copy a pass hands each line as `SCENARIO_DIR`,
//! and the pass itself (`runScenarioSet`). The `/api/scenarios` routes
//! expose the same set files, mutations and on-demand pass as the Bun
//! server.
//!
//! A judge scenario is judged by Jev through the AI gateway. The judge
//! (`ScenarioJudge`) is none where no gateway key is set, as the Bun
//! server's is, and the server's one gateway (`jev.rs`) where one is. A
//! judge that fails, whatever the reason, leaves its scenario unjudged
//! with "the judge did not answer", as `runScenarioSet` does.

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use canopy_core::evidence::read_evidence;
use canopy_core::fserr::bun_message;
use canopy_core::gates::is_gate_name;
use canopy_core::host::parse_locator;
use canopy_core::js::num;
use canopy_core::landing::tail;
use canopy_core::pathx::{join, js_cmp};
use canopy_core::scenario::{
    MAX_TIMEOUT, SCENARIOS_FILE, ScenarioSet, ScenarioSettings, parse_scenario, parse_scenario_set,
    parse_scenarios_file, scenario_template, score_of,
};
use canopy_core::types::{Repo, ScanResult, now_ms};
use canopy_core::verdict::{EvidenceFile, decide_scenario, scenario_state};
use canopy_core::worktree::repo_key;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio::sync::{RwLock, broadcast};

/// what a judge reached after the set's budget is spent says
pub const OUT_OF_TIME: &str = "the set's time ran out";
/// `NO_JUDGE_KEY`
pub const NO_JUDGE_KEY: &str = "no gateway key";
/// `JUDGE_OFF`
pub const JUDGE_OFF: &str = "the judge is off in .canopy/scenarios.json";
const BAD_NAME: &str = "name must be a short name of letters, digits, dots, dashes or underscores";

pub type Fut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A shell line's end (`CheckOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckOutcome {
    /// None for a line a signal ended
    pub exit: Option<i32>,
    pub output: String,
}

impl CheckOutcome {
    /// `output || "exited <n>"`, as a red gate's tail says it
    pub fn said(&self) -> String {
        if self.output.is_empty() {
            match self.exit {
                Some(n) => format!("exited {n}"),
                None => "exited on a signal".into(),
            }
        } else {
            self.output.clone()
        }
    }
}

/// `ScenarioRunner`: one scenario line in a worktree, with the set's copy
/// as `SCENARIO_DIR`, under a timeout. Err where the TypeScript's runner
/// throws.
pub trait ScenarioRunner: Send + Sync {
    fn run<'a>(
        &'a self,
        cwd: &'a str,
        line: &'a str,
        set_dir: &'a str,
        timeout_ms: u64,
    ) -> Fut<'a, Result<CheckOutcome, String>>;
}

/// Why a judge gave no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JudgeError {
    /// the judge was asked and failed: "the judge did not answer"
    Failed,
}

/// `ScenarioJudge`: the judge's answers to the state it reads.
pub trait ScenarioJudge: Send + Sync {
    fn judge<'a>(&'a self, state: &'a str) -> Fut<'a, Result<Value, JudgeError>>;
}

/// `EvidenceReader`: a judge's files out of a worktree; `read_evidence`
/// unless a test says otherwise.
pub trait EvidenceReader: Send + Sync {
    fn read<'a>(
        &'a self,
        dir: &'a str,
        paths: &'a [String],
    ) -> Fut<'a, Result<Vec<EvidenceFile>, String>>;
}

/// `scenariosRoot()`
pub fn scenarios_root(config_dir: &str) -> String {
    join(config_dir, "scenarios")
}

/// `setDirOf()`: a repo's set folder under a root.
pub fn set_dir_of(root: &str, repo_path: &str) -> String {
    join(root, &repo_key(repo_path))
}

/// Every `*.md` in the set folder with its text as written; a missing folder
/// has none, and any other failure is Bun's words for it.
pub async fn read_scenario_files(
    root: &str,
    repo_path: &str,
) -> Result<Vec<(String, String)>, String> {
    let dir = set_dir_of(root, repo_path);
    tokio::task::spawn_blocking(move || {
        let names: Vec<String> = match std::fs::read_dir(&dir) {
            Ok(rd) => rd
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(bun_message(&e, "scandir", &dir)),
        };
        let mut files = vec![];
        for n in names.into_iter().filter(|n| n.ends_with(".md")) {
            let path = join(&dir, &n);
            let bytes = std::fs::read(&path).map_err(|e| bun_message(&e, "open", &path))?;
            files.push((n, String::from_utf8_lossy(&bytes).into_owned()));
        }
        Ok(files)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// `readScenarioSet()`: every `*.md` in the set folder, parsed; a missing
/// folder is an empty set, and any other failure is Bun's words for it.
pub async fn read_scenario_set(root: &str, repo_path: &str) -> Result<ScenarioSet, String> {
    Ok(parse_scenario_set(
        &read_scenario_files(root, repo_path).await?,
    ))
}

/// A refusal or failure produced by the scenario routes. The HTTP adapter is
/// kept below the model and runner so the latter remain usable by the landing
/// queue and by focused route tests.
#[derive(Debug)]
pub(crate) enum ScenarioFailure {
    Status(u16, Value),
    Internal(String),
    NotPorted,
}

impl From<String> for ScenarioFailure {
    fn from(error: String) -> Self {
        Self::Internal(error)
    }
}

/// The read-only part of the `/api/scenarios` handler. Mutations and passes
/// are added after this route's file and repo parity is checked.
type RunDirFn = dyn Fn(&str, &str) -> Option<String> + Send + Sync;
type ClockFn = dyn Fn() -> f64 + Send + Sync;

pub struct ScenarioRoutes {
    root: String,
    repos: Arc<RwLock<ScanResult>>,
    run_dir: Option<Arc<RunDirFn>>,
    runner: Option<Arc<dyn ScenarioRunner>>,
    judge: Option<Arc<dyn ScenarioJudge>>,
    events: Option<broadcast::Sender<String>>,
    now: Option<Arc<ClockFn>>,
}

impl ScenarioRoutes {
    fn with_deps(
        root: String,
        repos: Arc<RwLock<ScanResult>>,
        run_dir: Arc<RunDirFn>,
        runner: Arc<dyn ScenarioRunner>,
        judge: Option<Arc<dyn ScenarioJudge>>,
        events: broadcast::Sender<String>,
        now: Arc<ClockFn>,
    ) -> Self {
        Self {
            root,
            repos,
            run_dir: Some(run_dir),
            runner: Some(runner),
            judge,
            events: Some(events),
            now: Some(now),
        }
    }

    async fn repo_for(&self, id: Option<&str>) -> Result<Repo, ScenarioFailure> {
        let Some(id) = id.filter(|id| !id.is_empty()) else {
            return Err(ScenarioFailure::Status(
                400,
                json!({"error": "repo is required"}),
            ));
        };
        let repo = self
            .repos
            .read()
            .await
            .repos
            .iter()
            .find(|repo| repo.id == id)
            .cloned()
            .ok_or_else(|| ScenarioFailure::Status(404, json!({"error": "no repo by that id"})))?;
        if parse_locator(&repo.path).host.is_some() || repo.forge.is_some() {
            return Err(ScenarioFailure::Status(
                400,
                json!({"error": "scenarios run only for a repo on this backend"}),
            ));
        }
        Ok(repo)
    }

    /// Handle the two GET resources. The HTTP adapter supplies the query
    /// parameter and turns `ScenarioFailure` into an Axum response later.
    async fn get(&self, path: &str, repo_id: Option<&str>) -> Result<Value, ScenarioFailure> {
        let repo = self.repo_for(repo_id).await?;
        match path {
            "/api/scenarios" => self.list(&repo).await,
            "/api/scenarios/names" => {
                let set = read_scenario_set(&self.root, &repo.path).await?;
                Ok(json!({
                    "names": set.scenarios.iter().map(|s| json!({"name": s.name, "kind": s.kind})).collect::<Vec<_>>(),
                    "errors": set.errors.iter().map(|(file, _)| json!({"file": file})).collect::<Vec<_>>(),
                }))
            }
            _ => Err(ScenarioFailure::Status(404, json!({"error": "not found"}))),
        }
    }

    async fn list(&self, repo: &Repo) -> Result<Value, ScenarioFailure> {
        let files = read_scenario_files(&self.root, &repo.path).await?;
        let set = parse_scenario_set(&files);
        let mut sorted = files.clone();
        sorted.sort_by(|a, b| js_cmp(&a.0, &b.0));
        let mut text_of = HashMap::new();
        for (file, text) in sorted {
            if let Ok(parsed) = parse_scenario(&file, &text) {
                text_of.entry(parsed.name).or_insert(text);
            }
        }
        let scenarios = set
            .scenarios
            .iter()
            .map(|scenario| {
                let mut item = Map::new();
                item.insert("name".into(), json!(scenario.name));
                item.insert("kind".into(), json!(scenario.kind));
                if let Some(run) = &scenario.run {
                    item.insert("run".into(), json!(run));
                }
                item.insert(
                    "text".into(),
                    json!(text_of.remove(&scenario.name).unwrap_or_default()),
                );
                Value::Object(item)
            })
            .collect::<Vec<_>>();
        let errors = set
            .errors
            .iter()
            .map(|(file, error)| json!({"file": file, "error": error}))
            .collect::<Vec<_>>();
        Ok(json!({
            "dir": set_dir_of(&self.root, &repo.path),
            "scenarios": scenarios,
            "errors": errors,
        }))
    }

    async fn add(
        &self,
        repo: &Repo,
        body: &Map<String, Value>,
    ) -> Result<(u16, Value), ScenarioFailure> {
        let Some(name) = body
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| is_gate_name(n))
        else {
            return Err(ScenarioFailure::Status(400, json!({"error": BAD_NAME})));
        };
        let kind = match body.get("kind") {
            None | Some(Value::Null) => "command",
            Some(Value::String(kind)) if kind == "command" || kind == "judge" => kind.as_str(),
            _ => {
                return Err(ScenarioFailure::Status(
                    400,
                    json!({"error": "kind must be command or judge"}),
                ));
            }
        };
        let run = match body.get("run") {
            None => None,
            Some(Value::String(run)) if !run.contains(['\r', '\n']) => Some(run.as_str()),
            _ => {
                return Err(ScenarioFailure::Status(
                    400,
                    json!({"error": "run must be one line"}),
                ));
            }
        };
        let dir = set_dir_of(&self.root, &repo.path);
        let file = join(&dir, &format!("{name}.md"));
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|e| ScenarioFailure::Internal(bun_message(&e, "mkdir", &dir)))?;
        let mut handle = match tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file)
            .await
        {
            Ok(handle) => handle,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(ScenarioFailure::Status(
                    409,
                    json!({"error": format!("a scenario named {name} is there already")}),
                ));
            }
            Err(e) => {
                return Err(ScenarioFailure::Internal(bun_message(&e, "open", &file)));
            }
        };
        handle
            .write_all(scenario_template(name, kind, run).as_bytes())
            .await
            .map_err(|e| ScenarioFailure::Internal(bun_message(&e, "write", &file)))?;
        self.told(repo).await;
        Ok((201, json!({"path": file})))
    }

    async fn remove(
        &self,
        repo: &Repo,
        name: Option<&str>,
    ) -> Result<(u16, Value), ScenarioFailure> {
        let Some(name) = name.filter(|name| is_gate_name(name)) else {
            return Err(ScenarioFailure::Status(400, json!({"error": BAD_NAME})));
        };
        let file = join(&set_dir_of(&self.root, &repo.path), &format!("{name}.md"));
        match tokio::fs::remove_file(&file).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(ScenarioFailure::Status(
                    404,
                    json!({"error": format!("no scenario named {name}")}),
                ));
            }
            Err(e) => return Err(ScenarioFailure::Internal(bun_message(&e, "unlink", &file))),
        }
        self.told(repo).await;
        Ok((200, json!({"ok": true})))
    }

    async fn told(&self, repo: &Repo) {
        let Some(events) = &self.events else {
            return;
        };
        let set = read_scenario_set(&self.root, &repo.path)
            .await
            .unwrap_or_default();
        let frame = json!({
            "type": "scenarios",
            "repoId": repo.id,
            "names": set.scenarios.iter().map(|s| json!({"name": s.name, "kind": s.kind})).collect::<Vec<_>>(),
            "errors": set.errors.iter().map(|(file, _)| json!({"file": file})).collect::<Vec<_>>(),
        });
        let _ = events.send(frame.to_string());
    }

    async fn pass(
        &self,
        repo: &Repo,
        run: Option<&Value>,
    ) -> Result<(u16, Value), ScenarioFailure> {
        let run = match run {
            None => None,
            Some(Value::String(run)) => Some(run.as_str()),
            Some(_) => {
                return Err(ScenarioFailure::Status(
                    400,
                    json!({"error": "run must be a branch run's id"}),
                ));
            }
        };
        let dir = if let Some(run) = run {
            let Some(run_dir) = self.run_dir.as_ref().and_then(|f| f(run, &repo.path)) else {
                return Err(ScenarioFailure::Status(
                    404,
                    json!({"error": "no branch run by that id"}),
                ));
            };
            run_dir
        } else {
            repo.path.clone()
        };
        let settings = read_scenario_settings(&repo.path)
            .await
            .map_err(|fault| ScenarioFailure::Status(409, json!({"error": fault.error})))?;
        let set = read_scenario_set(&self.root, &repo.path).await?;
        let head = canopy_core::worktree::rev_of(&dir, "HEAD")
            .await
            .unwrap_or_default();
        let clock: Arc<ClockFn> = self
            .now
            .clone()
            .unwrap_or_else(|| Arc::new(|| now_ms() as f64));
        let now = clock();
        let runner = self
            .runner
            .as_deref()
            .ok_or_else(|| ScenarioFailure::Internal("scenario runner is not configured".into()))?;
        let mut on_done = |_result: &Value, _next: Option<&str>| {};
        let result = run_scenario_set(
            ScenarioPass {
                dir: &dir,
                set_dir: &set_dir_of(&self.root, &repo.path),
                set: &set,
                settings: &settings,
                run: runner,
                judge: self.judge.as_deref(),
                evidence: None,
                skip_judge: false,
                head: &head,
                now,
                clock: &*clock,
            },
            &mut on_done,
        )
        .await;
        match result {
            Ok(result) => Ok((200, result)),
            Err(error) => Err(ScenarioFailure::Internal(error)),
        }
    }

    /// Dispatch the exact Bun route matrix. The adapter passes query values
    /// separately so URL decoding stays URLSearchParams-compatible.
    async fn handle(
        &self,
        method: &str,
        path: &str,
        repo_id: Option<&str>,
        name: Option<&str>,
        body: Option<&[u8]>,
    ) -> Result<(u16, Value), ScenarioFailure> {
        if method == "GET" {
            return Ok((200, self.get(path, repo_id).await?));
        }
        if method == "DELETE" {
            let repo = self.repo_for(repo_id).await?;
            if path != "/api/scenarios" {
                return Err(ScenarioFailure::Status(404, json!({"error": "not found"})));
            }
            return self.remove(&repo, name).await;
        }
        if method != "POST" || (path != "/api/scenarios" && path != "/api/scenarios/run") {
            return Err(ScenarioFailure::Status(404, json!({"error": "not found"})));
        }
        let body =
            body.ok_or_else(|| ScenarioFailure::Status(400, json!({"error": "malformed body"})))?;
        let body = match crate::routes::object_body(body) {
            Ok(body) => body,
            Err(crate::routes::BodyRefusal::Malformed) => {
                return Err(ScenarioFailure::Status(
                    400,
                    json!({"error": "malformed body"}),
                ));
            }
            Err(crate::routes::BodyRefusal::Unheld) => return Err(ScenarioFailure::NotPorted),
        };
        let repo_id = body.get("repo").and_then(Value::as_str);
        let repo = self.repo_for(repo_id).await?;
        if path == "/api/scenarios" {
            self.add(&repo, &body).await
        } else {
            self.pass(&repo, body.get("run")).await
        }
    }
}

impl ScenarioRoutes {
    fn from_state(state: &Arc<crate::app::AppState>) -> Self {
        let landing = state.landing.clone();
        let run_dir: Arc<RunDirFn> = Arc::new(move |run, repo_path| {
            let record = landing.record(run)?;
            if record.get("repoPath").and_then(Value::as_str) != Some(repo_path) {
                return None;
            }
            record.get("dir").and_then(Value::as_str).map(str::to_owned)
        });
        let judge = crate::jev::scenario_judge(&state.jev);
        Self::with_deps(
            scenarios_root(&state.config_dir),
            state.result.clone(),
            run_dir,
            Arc::new(crate::landing::RunScenario),
            judge,
            state.events.clone(),
            Arc::new(|| now_ms() as f64),
        )
    }
}

fn scenario_response(status: u16, body: Value) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        [(header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
        .into_response()
}

async fn route(
    State(state): State<Arc<crate::app::AppState>>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> Response {
    let handler = ScenarioRoutes::from_state(&state);
    let repo = crate::routes::param(&uri, "repo");
    let name = crate::routes::param(&uri, "name");
    let body = (method == Method::POST).then_some(body.as_ref());
    match handler
        .handle(
            method.as_str(),
            uri.path(),
            repo.as_deref(),
            name.as_deref(),
            body,
        )
        .await
    {
        Ok((status, answer)) => scenario_response(status, answer),
        Err(ScenarioFailure::Status(status, answer)) => scenario_response(status, answer),
        Err(ScenarioFailure::Internal(error)) => scenario_response(500, json!({"error": error})),
        Err(ScenarioFailure::NotPorted) => crate::routes::not_ported(method, uri).await,
    }
}

pub fn routes() -> Router<Arc<crate::app::AppState>> {
    Router::new()
        .route("/api/scenarios", any(route))
        .route("/api/scenarios/", any(route))
        .route("/api/scenarios/{*rest}", any(route))
}

/// Why the settings cannot be read: the words, and whether they are
/// serde's where the TypeScript gives JavaScriptCore's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsFault {
    pub error: String,
    pub not_json: bool,
}

/// `readScenarioSettings()`: `.canopy/scenarios.json` in the main
/// checkout, or the defaults; a file that is there but wrong is a fault.
pub async fn read_scenario_settings(main_path: &str) -> Result<ScenarioSettings, SettingsFault> {
    let file = join(main_path, SCENARIOS_FILE);
    match tokio::fs::read(&file).await {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ScenarioSettings::default()),
        Err(e) => Err(SettingsFault {
            error: bun_message(&e, "open", &file),
            not_json: false,
        }),
        Ok(b) => parse_scenarios_file(&String::from_utf8_lossy(&b)).map_err(|e| SettingsFault {
            error: e.error,
            not_json: e.not_json,
        }),
    }
}

/// `copySet()`: the set folder copied to a fresh temp dir.
async fn copy_set(dir: &str) -> Result<String, String> {
    let dir = dir.to_string();
    tokio::task::spawn_blocking(move || {
        let base = std::env::temp_dir();
        let copy = loop {
            use rand::Rng as _;
            let name: String = (0..6)
                .map(|_| {
                    let n = rand::rng().next_u32() % 36;
                    char::from_digit(n, 36).unwrap_or('x')
                })
                .collect();
            let p = base.join(format!("canopy-scenarios-{name}"));
            match std::fs::create_dir(&p) {
                Ok(()) => break p,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.to_string()),
            }
        };
        fn cp(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
            for e in std::fs::read_dir(from)? {
                let e = e?;
                let t = e.file_type()?;
                let dest = to.join(e.file_name());
                if t.is_dir() {
                    std::fs::create_dir_all(&dest)?;
                    cp(&e.path(), &dest)?;
                } else if t.is_symlink() {
                    std::os::unix::fs::symlink(std::fs::read_link(e.path())?, &dest)?;
                } else {
                    std::fs::copy(e.path(), &dest)?;
                }
            }
            Ok(())
        }
        if let Err(e) = cp(std::path::Path::new(&dir), &copy) {
            let _ = std::fs::remove_dir_all(&copy);
            return Err(e.to_string());
        }
        Ok(copy.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// One pass's inputs (`ScenarioPass`).
pub struct ScenarioPass<'a> {
    /// the worktree the lines run in
    pub dir: &'a str,
    /// the set folder on disk, copied before the first line runs
    pub set_dir: &'a str,
    pub set: &'a ScenarioSet,
    pub settings: &'a ScenarioSettings,
    pub run: &'a dyn ScenarioRunner,
    pub judge: Option<&'a dyn ScenarioJudge>,
    pub evidence: Option<&'a dyn EvidenceReader>,
    pub skip_judge: bool,
    pub head: &'a str,
    pub now: f64,
    /// the clock the set's budget reads, in ms
    pub clock: &'a (dyn Fn() -> f64 + Send + Sync),
}

fn result(name: &str, kind: &str, ok: bool) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("name".into(), json!(name));
    m.insert("kind".into(), json!(kind));
    m.insert("ok".into(), json!(ok));
    m
}

/// `runScenarioSet()`: command scenarios, then judge scenarios, stopping
/// on a red command. A file in `errors` is a red result named by the file,
/// listed first, and nothing runs after it. The whole set runs under
/// `MAX_TIMEOUT` seconds. `on_done` hears each result with the next
/// scenario's name. Err where the TypeScript's pass throws (a runner that
/// throws, a copy that fails).
pub async fn run_scenario_set(
    p: ScenarioPass<'_>,
    on_done: &mut (dyn FnMut(&Value, Option<&str>) + Send),
) -> Result<Value, String> {
    let commands: Vec<_> = p
        .set
        .scenarios
        .iter()
        .filter(|s| s.kind == "command")
        .collect();
    let judges: Vec<_> = p
        .set
        .scenarios
        .iter()
        .filter(|s| s.kind == "judge")
        .collect();
    let skipped: Vec<String> = if p.skip_judge {
        judges.iter().map(|s| s.name.clone()).collect()
    } else {
        vec![]
    };
    let active: Vec<_> = if p.skip_judge { vec![] } else { judges.clone() };
    let mut results: Vec<Value> = p
        .set
        .errors
        .iter()
        .map(|(file, error)| {
            let mut r = result(file, "command", false);
            r.insert("tail".into(), json!(error));
            Value::Object(r)
        })
        .collect();
    let total = p.set.errors.len() + commands.len() + active.len();
    let mut passed = 0usize;
    let finish = |results: &[Value], passed: usize| -> Value {
        let mut m = Map::new();
        m.insert("head".into(), json!(p.head));
        m.insert("at".into(), num(p.now));
        m.insert("total".into(), json!(total));
        m.insert("passed".into(), json!(passed));
        m.insert("score".into(), num(score_of(results, total)));
        m.insert("results".into(), Value::Array(results.to_vec()));
        if !skipped.is_empty() {
            m.insert("skipped".into(), json!(skipped));
        }
        Value::Object(m)
    };
    if !results.is_empty() || total == 0 {
        return Ok(finish(&results, passed));
    }
    let deadline = (p.clock)() + MAX_TIMEOUT * 1000.0;
    let copy = copy_set(p.set_dir).await?;
    let out = async {
        for (i, s) in commands.iter().enumerate() {
            let left = deadline - (p.clock)();
            let r = if left <= 0.0 {
                let mut r = result(&s.name, "command", false);
                r.insert("tail".into(), json!(OUT_OF_TIME));
                r
            } else {
                let line = s.run.as_deref().unwrap_or(&p.settings.run);
                let ms = (p.settings.timeout * 1000.0).min(left);
                let o = p.run.run(p.dir, line, &copy, ms.max(0.0) as u64).await?;
                let mut r = result(&s.name, "command", o.exit == Some(0));
                r.insert("tail".into(), json!(tail(&o.said())));
                r
            };
            let ok = r["ok"] == json!(true);
            let r = Value::Object(r);
            results.push(r.clone());
            if ok {
                passed += 1;
            }
            let next = commands
                .get(i + 1)
                .map(|x| x.name.as_str())
                .or_else(|| active.first().map(|x| x.name.as_str()));
            on_done(&r, next);
            if !ok {
                break;
            }
        }
        if results.iter().any(|r| r["ok"] != json!(true)) {
            return Ok::<(), String>(());
        }
        for (i, s) in active.iter().enumerate() {
            let left = deadline - (p.clock)();
            let mut output: Option<String> = None;
            if let Some(line) = s.run.as_deref().filter(|_| left > 0.0) {
                let ms = (p.settings.timeout * 1000.0).min(left);
                let o = p.run.run(p.dir, line, &copy, ms.max(0.0) as u64).await?;
                output = Some(o.said());
            }
            let observed = output.as_ref().map(|o| tail(o));
            let why = if deadline <= (p.clock)() {
                Some(OUT_OF_TIME)
            } else if p.settings.judge == "off" {
                Some(JUDGE_OFF)
            } else if p.judge.is_none() {
                Some(NO_JUDGE_KEY)
            } else {
                None
            };
            let mut r = result(&s.name, "judge", false);
            match (why, p.judge) {
                (None, Some(judge)) => {
                    let files = match p.evidence {
                        Some(e) => e.read(p.dir, &s.evidence).await,
                        None => read_evidence(p.dir, &s.evidence).await,
                    };
                    let left = (deadline - (p.clock)()).max(0.0);
                    let answer = match files {
                        Err(_) => Err(JudgeError::Failed),
                        Ok(_) if (p.clock)() >= deadline => Err(JudgeError::Failed),
                        Ok(files) => {
                            let state = scenario_state(&s.body, output.as_deref(), &files);
                            match tokio::time::timeout(
                                std::time::Duration::from_millis(left as u64),
                                judge.judge(&state),
                            )
                            .await
                            {
                                Ok(a) => a,
                                Err(_) => Err(JudgeError::Failed),
                            }
                        }
                    };
                    let out_of_time = (p.clock)() >= deadline;
                    match answer {
                        Ok(a) if !out_of_time => {
                            let j = decide_scenario(&a);
                            r.insert("ok".into(), json!(j.ok));
                            r.insert("p".into(), num(j.p));
                            if let Some(w) = j.reason {
                                r.insert("why".into(), json!(w));
                            }
                        }
                        _ => {
                            let words = if out_of_time {
                                OUT_OF_TIME
                            } else {
                                "the judge did not answer"
                            };
                            r.insert("unjudged".into(), json!(words));
                        }
                    }
                }
                (w, _) => {
                    r.insert("unjudged".into(), json!(w.unwrap_or(NO_JUDGE_KEY)));
                }
            }
            if let Some(t) = observed {
                r.insert("tail".into(), json!(t));
            }
            let ok = r["ok"] == json!(true);
            let r = Value::Object(r);
            results.push(r.clone());
            if ok {
                passed += 1;
            }
            on_done(&r, active.get(i + 1).map(|x| x.name.as_str()));
        }
        Ok(())
    }
    .await;
    let gone = copy.clone();
    let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(gone)).await;
    out?;
    Ok(finish(&results, passed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use tempfile::tempdir;

    struct PassingRunner;

    impl ScenarioRunner for PassingRunner {
        fn run<'a>(
            &'a self,
            _cwd: &'a str,
            _line: &'a str,
            _set_dir: &'a str,
            _timeout_ms: u64,
        ) -> Fut<'a, Result<CheckOutcome, String>> {
            Box::pin(async {
                Ok(CheckOutcome {
                    exit: Some(0),
                    output: String::new(),
                })
            })
        }
    }

    fn repo(id: &str, path: &str) -> Repo {
        Repo {
            id: id.into(),
            path: path.into(),
            ..Repo::default()
        }
    }

    fn handler(
        root: &Path,
        repos: Vec<Repo>,
        judge: Option<Arc<dyn ScenarioJudge>>,
    ) -> (ScenarioRoutes, broadcast::Receiver<String>) {
        let result = ScanResult {
            root: root.to_string_lossy().into_owned(),
            sources: vec![],
            repos,
            scanned_at: 0,
            backend: json!({}),
        };
        let result = Arc::new(RwLock::new(result));
        let (events, receiver) = broadcast::channel(8);
        let run_dir: Arc<RunDirFn> = Arc::new(|_, _| None);
        let routes = ScenarioRoutes::with_deps(
            root.to_string_lossy().into_owned(),
            result,
            run_dir,
            Arc::new(PassingRunner),
            judge,
            events,
            Arc::new(|| 0.0),
        );
        (routes, receiver)
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[tokio::test]
    async fn get_list_and_names_match_the_bun_shapes() {
        let temp = tempdir().unwrap();
        let repo_path = temp.path().join("checkout");
        std::fs::create_dir(&repo_path).unwrap();
        let root = temp.path().join("config/scenarios");
        let set_dir = set_dir_of(root.to_str().unwrap(), repo_path.to_str().unwrap());
        write(
            &Path::new(&set_dir).join("smoke.md"),
            "---\nname: smoke\nkind: command\nrun: true\n---\n",
        );
        write(&Path::new(&set_dir).join("broken.md"), "not frontmatter\n");
        let (routes, _) = handler(&root, vec![repo("repo", repo_path.to_str().unwrap())], None);

        let list = routes.get("/api/scenarios", Some("repo")).await.unwrap();
        assert_eq!(list["dir"], json!(set_dir));
        assert_eq!(list["scenarios"][0]["name"], json!("smoke"));
        assert_eq!(list["scenarios"][0]["run"], json!("true"));
        assert_eq!(
            list["scenarios"][0]["text"],
            json!("---\nname: smoke\nkind: command\nrun: true\n---\n")
        );
        assert_eq!(list["errors"][0]["file"], json!("broken.md"));
        assert!(
            list["errors"][0]["error"]
                .as_str()
                .unwrap()
                .contains("broken.md")
        );

        let names = routes
            .get("/api/scenarios/names", Some("repo"))
            .await
            .unwrap();
        assert_eq!(
            names,
            json!({
                "names": [{"name": "smoke", "kind": "command"}],
                "errors": [{"file": "broken.md"}],
            })
        );
    }

    #[tokio::test]
    async fn repo_validation_matches_bun() {
        let temp = tempdir().unwrap();
        let local = temp.path().join("local");
        std::fs::create_dir(&local).unwrap();
        let (routes, _) = handler(
            temp.path(),
            vec![
                repo("local", local.to_str().unwrap()),
                repo("remote", "ssh://builder/worktree"),
                Repo {
                    forge: Some(json!({"url": "https://forge.invalid/repo"})),
                    ..repo("forge", "/forge-only")
                },
            ],
            None,
        );

        assert!(matches!(
            routes.get("/api/scenarios", None).await,
            Err(ScenarioFailure::Status(400, _))
        ));
        assert!(matches!(
            routes.get("/api/scenarios", Some("missing")).await,
            Err(ScenarioFailure::Status(404, _))
        ));
        assert!(matches!(
            routes.get("/api/scenarios", Some("remote")).await,
            Err(ScenarioFailure::Status(400, _))
        ));
        assert!(matches!(
            routes.get("/api/scenarios", Some("forge")).await,
            Err(ScenarioFailure::Status(400, _))
        ));
    }

    #[tokio::test]
    async fn add_run_remove_and_broadcast_match_the_bun_routes() {
        let temp = tempdir().unwrap();
        let repo_path = temp.path().join("checkout");
        std::fs::create_dir(&repo_path).unwrap();
        let root = temp.path().join("config/scenarios");
        let (mut routes, mut events) =
            handler(&root, vec![repo("repo", repo_path.to_str().unwrap())], None);
        let body = json!({
            "repo": "repo",
            "name": "smoke",
            "kind": "command",
            "run": "true",
        })
        .to_string();

        let (status, answer) = routes
            .handle(
                "POST",
                "/api/scenarios",
                Some("repo"),
                None,
                Some(body.as_bytes()),
            )
            .await
            .unwrap();
        assert_eq!(status, 201);
        let file = Path::new(&set_dir_of(
            &root.to_string_lossy(),
            &repo_path.to_string_lossy(),
        ))
        .join("smoke.md");
        assert_eq!(answer["path"], json!(file.to_string_lossy()));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "---\nname: smoke\nkind: command\nrun: true\n---\n"
        );
        let event: Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!(event["type"], json!("scenarios"));
        assert_eq!(event["repoId"], json!("repo"));
        assert_eq!(
            event["names"],
            json!([{ "name": "smoke", "kind": "command" }])
        );

        let duplicate = routes
            .handle(
                "POST",
                "/api/scenarios",
                Some("repo"),
                None,
                Some(body.as_bytes()),
            )
            .await;
        assert!(matches!(duplicate, Err(ScenarioFailure::Status(409, _))));

        let (status, result) = routes
            .handle(
                "POST",
                "/api/scenarios/run",
                Some("repo"),
                None,
                Some(br#"{"repo":"repo"}"#),
            )
            .await
            .unwrap();
        assert_eq!(status, 200);
        assert_eq!(result["total"], json!(1));
        assert_eq!(result["passed"], json!(1));
        assert_eq!(result["results"][0]["name"], json!("smoke"));

        let branch_dir = repo_path.to_string_lossy().into_owned();
        routes.run_dir = Some(Arc::new(move |run, _| {
            (run == "branch").then(|| branch_dir.clone())
        }));
        let (_, branch_result) = routes
            .handle(
                "POST",
                "/api/scenarios/run",
                Some("repo"),
                None,
                Some(br#"{"repo":"repo","run":"branch"}"#),
            )
            .await
            .unwrap();
        assert_eq!(branch_result["passed"], json!(1));

        let deleted = routes
            .handle(
                "DELETE",
                "/api/scenarios",
                Some("repo"),
                Some("smoke"),
                None,
            )
            .await
            .unwrap();
        assert_eq!(deleted, (200, json!({"ok": true})));
        assert!(!file.exists());
        assert!(events.try_recv().is_ok());
    }

    #[tokio::test]
    async fn malformed_mutations_and_unknown_runs_keep_their_statuses() {
        let temp = tempdir().unwrap();
        let repo_path = temp.path().join("checkout");
        std::fs::create_dir(&repo_path).unwrap();
        let (routes, _) = handler(
            temp.path(),
            vec![repo("repo", repo_path.to_str().unwrap())],
            None,
        );
        let malformed = routes
            .handle("POST", "/api/scenarios", Some("repo"), None, Some(br#"[]"#))
            .await;
        assert!(matches!(malformed, Err(ScenarioFailure::Status(400, _))));
        let bad_name = routes
            .handle(
                "POST",
                "/api/scenarios",
                Some("repo"),
                None,
                Some(br#"{"repo":"repo","name":"no space"}"#),
            )
            .await;
        assert!(matches!(bad_name, Err(ScenarioFailure::Status(400, _))));
        let bad_run = routes
            .handle(
                "POST",
                "/api/scenarios/run",
                Some("repo"),
                None,
                Some(br#"{"repo":"repo","run":"missing"}"#),
            )
            .await;
        assert!(matches!(bad_run, Err(ScenarioFailure::Status(404, _))));
        let bad_delete = routes
            .handle(
                "DELETE",
                "/api/scenarios",
                Some("repo"),
                Some("missing"),
                None,
            )
            .await;
        assert!(matches!(bad_delete, Err(ScenarioFailure::Status(404, _))));
    }

    #[tokio::test]
    async fn a_judge_scenario_asks_the_gateway_and_is_unjudged_without_a_key() {
        use crate::jev::standin::{StandIn, scenario};
        let temp = tempdir().unwrap();
        let repo_path = temp.path().join("checkout");
        std::fs::create_dir(&repo_path).unwrap();
        let root = temp.path().join("config/scenarios");
        let set_dir = set_dir_of(root.to_str().unwrap(), repo_path.to_str().unwrap());
        write(
            &Path::new(&set_dir).join("visual.md"),
            "---\nname: visual\nkind: judge\n---\nThe screen is usable.\n",
        );
        let run = |routes: ScenarioRoutes| async move {
            let body = br#"{"repo":"repo"}"#;
            let (status, result) = routes
                .handle("POST", "/api/scenarios/run", Some("repo"), None, Some(body))
                .await
                .unwrap();
            assert_eq!(status, 200);
            result
        };
        let repos = || vec![repo("repo", repo_path.to_str().unwrap())];

        // a gateway that says yes: the scenario passes with its probability
        let yes = StandIn::agreeing().await;
        let (judged, _) = handler(&root, repos(), Some(yes.gateway()));
        let result = run(judged).await;
        assert_eq!(result["results"][0]["ok"], json!(true), "{result}");
        assert_eq!(result["results"][0]["p"], json!(0.9));
        assert_eq!(result["passed"], json!(1));
        let asked = yes.seen();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].questions(), ["satisfied", "evidence"]);
        assert_eq!(
            asked[0].state(),
            scenario_state("The screen is usable.", None, &[])
        );

        // one that says no: red, with the judge's reason
        let no = StandIn::start(|_| (200, scenario("no", 0.9))).await;
        let (judged, _) = handler(&root, repos(), Some(no.gateway()));
        let result = run(judged).await;
        assert_eq!(result["results"][0]["ok"], json!(false), "{result}");
        assert_eq!(
            result["results"][0]["why"],
            json!("the judge says what was observed does not satisfy the story")
        );
        assert_eq!(result["results"][0]["p"], json!(0.05));

        // one that fails: three requests, then unjudged in the pass's words
        let down = StandIn::start(|_| (500, "{}".into())).await;
        let (judged, _) = handler(&root, repos(), Some(down.gateway()));
        let result = run(judged).await;
        assert_eq!(
            result["results"][0]["unjudged"],
            json!("the judge did not answer"),
            "{result}"
        );
        assert_eq!(down.seen().len(), 3);

        let (without_key, _) =
            handler(&root, vec![repo("repo", repo_path.to_str().unwrap())], None);
        let (_, result) = without_key
            .handle(
                "POST",
                "/api/scenarios/run",
                Some("repo"),
                None,
                Some(br#"{"repo":"repo"}"#),
            )
            .await
            .unwrap();
        assert_eq!(result["results"][0]["unjudged"], json!(NO_JUDGE_KEY));
    }
}
