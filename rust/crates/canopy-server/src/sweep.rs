//! The sweep's server half (`src/server/sweep.ts`).  The planner and durable
//! records live in canopy-core; this module owns fresh facts, serialized
//! closes, the schedule and the HTTP surface.

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use canopy_core::js::{field, list_at, truthy_at};
use canopy_core::sweep::{may_close, patch_sweep, plan_sweep, sweep_comment};
use canopy_core::sweepstore;
use canopy_core::types::now_ms;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use crate::app::AppState;

const TICK_MS: u64 = 60_000;
const PR_LIST_MS: f64 = 60_000.0;

pub(crate) type AsyncResult<T> = BoxFuture<'static, Result<T, String>>;
pub(crate) type AsyncVec = Arc<dyn Fn() -> AsyncResult<Vec<Value>> + Send + Sync>;
pub(crate) type AsyncValue = Arc<dyn Fn() -> AsyncResult<Value> + Send + Sync>;
pub(crate) type EndShell = Arc<dyn Fn(String, Option<f64>) -> AsyncResult<String> + Send + Sync>;
pub(crate) type StopChat = Arc<dyn Fn(String) -> Result<Value, String> + Send + Sync>;
pub(crate) type DismissRun = Arc<dyn Fn(String) -> Result<(), String> + Send + Sync>;
pub(crate) type RunStatus = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
pub(crate) type EndRunTasks = Arc<dyn Fn(String) -> AsyncResult<()> + Send + Sync>;
pub(crate) type DropKept = Arc<dyn Fn(String) -> AsyncResult<Value> + Send + Sync>;
pub(crate) type ClosePr = Arc<dyn Fn(Value, String) -> AsyncResult<()> + Send + Sync>;
pub(crate) type PrState = Arc<dyn Fn(String, f64) -> AsyncResult<Value> + Send + Sync>;
pub(crate) type StartChat = Arc<dyn Fn(Value) -> AsyncResult<Value> + Send + Sync>;
pub(crate) type Broadcast = Arc<dyn Fn(Value) + Send + Sync>;
pub(crate) type LoadSettings = Arc<dyn Fn() -> AsyncResult<Value> + Send + Sync>;
pub(crate) type SaveSettings = Arc<dyn Fn(Value) -> AsyncResult<()> + Send + Sync>;

/// The server-side adapters.  Keeping these as callbacks makes the queue and
/// route behavior testable without tmux, GitHub, or a runner process.
pub(crate) struct SweepDeps {
    pub config_dir: String,
    pub broadcast: Broadcast,
    pub facts: AsyncValue,
    pub end_shell: EndShell,
    pub run_status: RunStatus,
    pub stop_chat: StopChat,
    pub dismiss_run: DismissRun,
    pub end_run_tasks: Option<EndRunTasks>,
    pub drop_kept: DropKept,
    pub start_chat: StartChat,
    pub kept_swept: AsyncVec,
    pub authored_prs: AsyncVec,
    pub pr_state: PrState,
    pub close_pr: ClosePr,
    pub holds_flows_lock: Arc<dyn Fn() -> bool + Send + Sync>,
    pub load_settings: Option<LoadSettings>,
    pub save_settings: Option<SaveSettings>,
    pub now: Option<Arc<dyn Fn() -> f64 + Send + Sync>>,
    pub timer: bool,
}

/// A refusal with the HTTP status the Bun route answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SweepError {
    pub status: u16,
    pub message: String,
}

impl SweepError {
    fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for SweepError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// The schedule, fresh planner and serialized close queue.
pub(crate) struct SweepHub {
    deps: Arc<SweepDeps>,
    serial: Mutex<()>,
    patching: Mutex<()>,
    closed: Mutex<HashSet<String>>,
    timer: Mutex<Option<JoinHandle<()>>>,
    ticking: AtomicBool,
    stopped: AtomicBool,
    #[allow(clippy::type_complexity)]
    pr_list: Mutex<Option<(f64, Result<Vec<Value>, String>)>>,
}

impl SweepHub {
    pub fn new(deps: SweepDeps) -> Arc<Self> {
        Arc::new(Self {
            deps: Arc::new(deps),
            serial: Mutex::new(()),
            patching: Mutex::new(()),
            closed: Mutex::new(HashSet::new()),
            timer: Mutex::new(None),
            ticking: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            pr_list: Mutex::new(None),
        })
    }

    fn now(&self) -> f64 {
        self.deps
            .now
            .as_ref()
            .map(|f| f())
            .unwrap_or_else(|| now_ms().max(0) as f64)
    }

    async fn queue<T>(&self, f: impl Future<Output = T>) -> T {
        let _turn = self.serial.lock().await;
        f.await
    }

    async fn settings(&self) -> Result<Value, SweepError> {
        if let Some(load) = &self.deps.load_settings {
            return (load)().await.map_err(|e| SweepError::new(500, e));
        }
        let dir = self.deps.config_dir.clone();
        tokio::task::spawn_blocking(move || {
            canopy_core::store::load_config_at(&dir)
                .map(|cfg| canopy_core::sweep::normalize_sweep(cfg.get("sweep")))
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| SweepError::new(500, e.to_string()))?
        .map_err(|e| SweepError::new(500, e))
    }

    async fn save_settings(&self, value: Value) -> Result<(), SweepError> {
        if let Some(save) = &self.deps.save_settings {
            return (save)(value).await.map_err(|e| SweepError::new(500, e));
        }
        let dir = self.deps.config_dir.clone();
        tokio::task::spawn_blocking(move || {
            canopy_core::store::with_config_at(&dir, |cfg| {
                cfg["sweep"] = value;
                Ok(())
            })
        })
        .await
        .map_err(|e| SweepError::new(500, e.to_string()))?
        .map_err(|e| SweepError::new(500, e))
    }

    async fn read_log(&self) -> Vec<Value> {
        let dir = self.deps.config_dir.clone();
        tokio::task::spawn_blocking(move || sweepstore::read_log(&dir))
            .await
            .unwrap_or_default()
    }

    async fn read_ask(&self) -> Option<Vec<Value>> {
        let dir = self.deps.config_dir.clone();
        tokio::task::spawn_blocking(move || sweepstore::read_ask(&dir))
            .await
            .ok()
            .flatten()
    }

    async fn write_ask(&self, items: Option<Vec<Value>>) -> Result<(), String> {
        let dir = self.deps.config_dir.clone();
        tokio::task::spawn_blocking(move || {
            let refs = items.as_deref();
            sweepstore::write_ask(&dir, refs)
        })
        .await
        .map_err(|e| e.to_string())?
    }

    async fn read_chats(&self) -> Vec<Value> {
        let dir = self.deps.config_dir.clone();
        tokio::task::spawn_blocking(move || sweepstore::read_swept_chats(&dir))
            .await
            .unwrap_or_default()
    }

    async fn add_chat(&self, chat: Value) -> Result<(), String> {
        let dir = self.deps.config_dir.clone();
        tokio::task::spawn_blocking(move || sweepstore::add_swept_chat(&dir, &chat))
            .await
            .map_err(|e| e.to_string())?
    }

    async fn take_chat(&self, run_id: String) -> Result<Option<Value>, String> {
        let dir = self.deps.config_dir.clone();
        tokio::task::spawn_blocking(move || sweepstore::take_swept_chat(&dir, &run_id))
            .await
            .map_err(|e| e.to_string())?
    }

    async fn append_log(&self, entry: Value) -> Result<(), String> {
        let dir = self.deps.config_dir.clone();
        tokio::task::spawn_blocking(move || sweepstore::append_log(&dir, &entry))
            .await
            .map_err(|e| e.to_string())?
    }

    async fn read_last_fire(&self) -> Option<f64> {
        let dir = self.deps.config_dir.clone();
        tokio::task::spawn_blocking(move || sweepstore::read_last_fire(&dir))
            .await
            .ok()
            .flatten()
    }

    async fn write_last_fire(&self, at: f64) -> Result<(), String> {
        let dir = self.deps.config_dir.clone();
        tokio::task::spawn_blocking(move || sweepstore::write_last_fire(&dir, at))
            .await
            .map_err(|e| e.to_string())?
    }

    fn sweeps_prs(&self, settings: &Value) -> bool {
        truthy_at(settings, "prs") && (self.deps.holds_flows_lock)()
    }

    async fn authored(&self, settings: &Value) -> Result<Vec<Value>, String> {
        if !self.sweeps_prs(settings) {
            return Ok(vec![]);
        }
        let now = self.now();
        {
            let cache = self.pr_list.lock().await;
            if let Some((at, result)) = &*cache
                && now - *at < PR_LIST_MS
            {
                return result.clone();
            }
        }
        let result = (self.deps.authored_prs)().await;
        *self.pr_list.lock().await = Some((now, result.clone()));
        result
    }

    async fn facts(
        &self,
        settings: &Value,
        prs: Option<Result<Vec<Value>, String>>,
    ) -> Result<Value, SweepError> {
        let facts = (self.deps.facts)()
            .await
            .map_err(|e| SweepError::new(500, e))?;
        let mut facts = facts
            .as_object()
            .cloned()
            .ok_or_else(|| SweepError::new(500, "sweep facts were not an object"))?;
        let result = match prs {
            Some(result) => result,
            None => self.authored(settings).await,
        };
        match result {
            Ok(prs) => {
                facts.insert("prs".into(), Value::Array(prs));
                facts.insert("prsDown".into(), Value::Bool(false));
                facts.insert("prsWhy".into(), Value::Null);
            }
            Err(why) => {
                facts.insert("prs".into(), Value::Array(vec![]));
                facts.insert("prsDown".into(), Value::Bool(true));
                facts.insert("prsWhy".into(), Value::String(why));
            }
        }
        Ok(Value::Object(facts))
    }

    async fn planned(&self, facts: &Value, settings: &Value) -> Vec<Value> {
        let items = plan_sweep(facts, settings, self.now());
        let prs_down = truthy_at(facts, "prsDown");
        let mut closed = self.closed.lock().await;
        closed.retain(|key| {
            items.iter().any(|item| field(item, "key") == *key)
                || (prs_down && key.starts_with("pr:"))
        });
        items
            .into_iter()
            .filter(|item| !closed.contains(&field(item, "key")))
            .collect()
    }

    fn auto_closes(item: &Value, settings: &Value) -> bool {
        let item_kind = field(item, "kind");
        may_close(item)
            && list_at(settings, "auto")
                .iter()
                .any(|kind| kind.as_str() == Some(item_kind.as_str()))
    }

    async fn mark_closed(&self, key: &str) {
        self.closed.lock().await.insert(key.to_string());
    }

    async fn was_closed(&self, key: &str) -> bool {
        self.closed.lock().await.contains(key)
    }

    fn publish(&self) {
        (self.deps.broadcast)(json!({"type":"sweep"}));
    }

    async fn log(&self, at: f64, by: &str, outcomes: Vec<Value>, items: Vec<Value>) {
        let entry = json!({"at": at, "by": by, "outcomes": outcomes, "items": items});
        if let Err(error) = self.append_log(entry).await {
            eprintln!("canopy: sweep: the log could not be written: {error}");
        }
    }

    async fn prune_ask(&self) {
        let Some(ask) = self.read_ask().await else {
            return;
        };
        let Ok(settings) = self.settings().await else {
            return;
        };
        let Ok(facts) = self.facts(&settings, None).await else {
            return;
        };
        let items = self.planned(&facts, &settings).await;
        let ask_len = ask.len();
        let prs_down = truthy_at(&facts, "prsDown");
        let shells_down = facts.get("shells").is_none_or(Value::is_null);
        let left: Vec<Value> = ask
            .into_iter()
            .filter(|item| {
                let key = field(item, "key");
                items.iter().any(|current| field(current, "key") == key)
                    || (shells_down && field(item, "kind") == "shell")
                    || (prs_down && field(item, "kind") == "pr")
            })
            .collect();
        if left.len() != ask_len {
            let _ = self.write_ask((!left.is_empty()).then_some(left)).await;
        }
    }

    async fn missing(&self, key: &str, facts: &Value) -> Value {
        let Some((kind, id)) = key.split_once(':') else {
            return json!({"key":key,"result":"gone"});
        };
        let run = || {
            list_at(facts, "runs")
                .iter()
                .find(|r| field(r, "id") == id)
        };
        let there = match kind {
            "shell" => {
                if facts.get("shells").is_none_or(Value::is_null) {
                    return json!({"key":key,"result":"failed","why":"tmux did not answer, so the shell could not be checked"});
                }
                list_at(facts, "shells")
                    .iter()
                    .any(|shell| field(shell, "id") == id)
            }
            "chat" => run().is_some_and(|r| {
                !matches!(
                    field(r, "status").as_str(),
                    "done" | "failed" | "limited" | "stopped"
                )
            }),
            "run" => run().is_some(),
            "transcript" => list_at(facts, "kept")
                .iter()
                .any(|kept| field(kept, "id") == id),
            "outside" => list_at(facts, "outside")
                .iter()
                .any(|card| field(card, "id") == id),
            "pr" => {
                if truthy_at(facts, "prsDown") {
                    return json!({"key":key,"result":"failed","why":"GitHub did not list the PRs, so it could not be checked"});
                }
                list_at(facts, "prs")
                    .iter()
                    .any(|pr| format!("{}#{}", field(pr, "slug"), field(pr, "number")) == id)
            }
            _ => false,
        };
        json!({"key":key,"result":if there {"in use now"} else {"gone"}})
    }

    /// Close a set of keys after rebuilding the plan for every key.  The
    /// caller owns the serial queue; this function deliberately does not
    /// acquire it so a scheduled fire and an HTTP close share the same turn.
    async fn close_keys(
        &self,
        keys: &[String],
        by: &str,
        asked: bool,
    ) -> Result<Vec<Value>, SweepError> {
        if keys.is_empty() {
            return Ok(vec![]);
        }
        // Preserve the request's order while removing duplicates.
        let mut unique = Vec::with_capacity(keys.len());
        let mut seen = HashSet::new();
        for key in keys {
            if seen.insert(key.clone()) {
                unique.push(key.clone());
            }
        }
        let mut settings = self.settings().await?;
        let prs = if unique.iter().any(|key| key.starts_with("pr:")) {
            Some(self.authored(&settings).await)
        } else {
            None
        };
        let mut outcomes = Vec::with_capacity(unique.len());
        let mut items = Vec::new();
        let mut closed_pr = false;
        for key in unique {
            if by == "schedule" {
                settings = self.settings().await?;
                if !truthy_at(&settings, "on") {
                    break;
                }
                let kind = key.split_once(':').map(|(kind, _)| kind).unwrap_or("");
                if !list_at(&settings, "auto")
                    .iter()
                    .any(|value| value.as_str() == Some(kind))
                {
                    continue;
                }
            }
            // A PR is public.  Check the setting again so switching it off
            // while an earlier close is running refuses the remaining ones.
            if by != "schedule" && key.starts_with("pr:") {
                settings = self.settings().await?;
            }
            if key.starts_with("pr:") && !self.sweeps_prs(&settings) {
                outcomes.push(json!({
                    "key": key,
                    "result": "failed",
                    "why": "this backend does not sweep PRs: its sweep setting prs is off, or it does not hold its flows lock"
                }));
                continue;
            }
            let facts = self.facts(&settings, prs.clone()).await?;
            let planned = self.planned(&facts, &settings).await;
            let Some(item) = planned.into_iter().find(|item| field(item, "key") == key) else {
                outcomes.push(if self.was_closed(&key).await {
                    json!({"key": key, "result": "gone"})
                } else {
                    self.missing(&key, &facts).await
                });
                continue;
            };
            items.push(item.clone());
            if !truthy_at(&item, "closable") {
                outcomes.push(json!({
                    "key": key,
                    "result": "failed",
                    "why": "it is listed only; the sweep does not close it"
                }));
                continue;
            }
            if (by == "schedule" && !Self::auto_closes(&item, &settings))
                || (asked && !may_close(&item))
            {
                outcomes.push(json!({"key": key, "result": "in use now"}));
                continue;
            }
            let outcome = match self.close_one(&item, &facts, &settings).await {
                Ok(value) => value,
                Err(error) => json!({"key": key, "result": "failed", "why": error}),
            };
            if field(&outcome, "result") == "closed" {
                self.mark_closed(&key).await;
                closed_pr |= field(&item, "kind") == "pr";
            }
            outcomes.push(outcome);
        }
        if closed_pr {
            *self.pr_list.lock().await = None;
        }
        self.log(self.now(), by, outcomes.clone(), items).await;
        Ok(outcomes)
    }

    async fn close_one(
        &self,
        item: &Value,
        facts: &Value,
        settings: &Value,
    ) -> Result<Value, String> {
        let key = field(item, "key");
        let id = field(item, "id");
        match field(item, "kind").as_str() {
            "shell" => {
                // a keystroke after the one the plan saw is someone back at
                // it, even one that landed while the facts were read or the
                // plan made; with none seen, any keystroke counts
                let seen = list_at(facts, "shells")
                    .iter()
                    .find(|shell| field(shell, "id") == id)
                    .and_then(|shell| shell.get("lastInput").and_then(Value::as_f64))
                    .unwrap_or(0.0);
                let result = (self.deps.end_shell)(id, Some(seen))
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(if result == "failed" {
                    json!({"key":key,"result":"failed","why":"its history could not be kept, so it was left running"})
                } else {
                    json!({"key":key,"result":result})
                })
            }
            "chat" => {
                let run = list_at(facts, "runs")
                    .iter()
                    .find(|run| field(run, "id") == id);
                let Some(run) = run else {
                    return Ok(json!({"key":key,"result":"gone"}));
                };
                let session = run.get("session").and_then(Value::as_str).unwrap_or("");
                if session.is_empty() {
                    return Ok(
                        json!({"key":key,"result":"failed","why":"it has no session to resume"}),
                    );
                }
                // Branch and side-question chats have no safe checkout to
                // resume from, so they are stopped but not put in swept.json.
                let record = run.get("branch").is_none_or(Value::is_null)
                    && run.get("sideOf").is_none_or(Value::is_null);
                if record {
                    let mut chat = json!({
                        "runId": id,
                        "repoId": field(run, "repoId"),
                        "harness": field(run, "harness"),
                        "session": session,
                        "title": field(item, "title"),
                        "sweptAt": self.now(),
                    });
                    if let Some(equip) = run.get("equip") {
                        chat["equip"] = equip.clone();
                    }
                    if let Some(name) = run.get("name") {
                        chat["name"] = name.clone();
                    }
                    self.add_chat(chat).await?;
                }
                if (self.deps.run_status)(&id).as_deref() != Some("idle") {
                    if record {
                        let _ = self.take_chat(id.clone()).await?;
                    }
                    return Ok(json!({"key":key,"result":"in use now"}));
                }
                if let Err(error) = (self.deps.stop_chat)(id.clone()) {
                    if record {
                        let _ = self.take_chat(id).await?;
                    }
                    return Err(error);
                }
                Ok(json!({"key":key,"result":"closed"}))
            }
            "run" => {
                if let Some(end) = &self.deps.end_run_tasks {
                    end(id.clone()).await.map_err(|error| error.to_string())?;
                }
                (self.deps.dismiss_run)(id).map_err(|error| error.to_string())?;
                Ok(json!({"key":key,"result":"closed"}))
            }
            "transcript" => {
                let dropped = (self.deps.drop_kept)(id)
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(
                    json!({"key":key,"result":if dropped.as_bool() == Some(true) {"closed"} else {"gone"}}),
                )
            }
            "pr" => {
                let Some(pr) = list_at(facts, "prs")
                    .iter()
                    .find(|pr| format!("{}#{}", field(pr, "slug"), field(pr, "number")) == id)
                else {
                    return Ok(json!({"key":key,"result":"gone"}));
                };
                let number = pr
                    .get("number")
                    .and_then(Value::as_i64)
                    .or_else(|| field(pr, "number").parse().ok())
                    .unwrap_or_default();
                let current = (self.deps.pr_state)(field(pr, "slug"), number as f64)
                    .await
                    .map_err(|error| error.to_string())?;
                if field(&current, "state") != "OPEN" {
                    return Ok(json!({"key":key,"result":"gone"}));
                }
                let updated = current
                    .get("updatedAt")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                if updated > pr.get("updatedAt").and_then(Value::as_f64).unwrap_or(0.0)
                    || truthy_at(&current, "autoMerge")
                    || truthy_at(&current, "queued")
                    || (truthy_at(&current, "draft") && !truthy_at(pr, "draft"))
                {
                    return Ok(json!({"key":key,"result":"in use now"}));
                }
                let span = settings
                    .get("spans")
                    .and_then(|spans| spans.get("pr"))
                    .and_then(Value::as_f64)
                    .unwrap_or_default();
                (self.deps.close_pr)(pr.clone(), sweep_comment(span))
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(json!({"key":key,"result":"closed"}))
            }
            other => Ok(json!({
                "key": key,
                "result": "failed",
                "why": format!("the sweep does not close a {other}")
            })),
        }
    }

    /// Fires the schedule: close automatic kinds, then keep all other
    /// closable items as the pending ask.  A failed close is still logged and
    /// published, matching the Bun server's finally block.
    async fn fire_inner(&self) -> Result<(), SweepError> {
        let settings = self.settings().await?;
        if !truthy_at(&settings, "on") {
            return Ok(());
        }
        let facts = self.facts(&settings, None).await?;
        let items = self.planned(&facts, &settings).await;
        let auto: Vec<String> = items
            .iter()
            .filter(|item| Self::auto_closes(item, &settings))
            .map(|item| field(item, "key"))
            .collect();
        let outcomes = if auto.is_empty() {
            self.log(self.now(), "schedule", vec![], vec![]).await;
            vec![]
        } else {
            self.close_keys(&auto, "schedule", false).await?
        };
        if !truthy_at(&self.settings().await?, "on") {
            return Ok(());
        }
        let tried: HashSet<String> = outcomes.iter().map(|item| field(item, "key")).collect();
        let rest: Vec<Value> = items
            .into_iter()
            .filter(|item| may_close(item) && !tried.contains(&field(item, "key")))
            .collect();
        let mut kept = Vec::new();
        if (facts.get("shells").is_none_or(Value::is_null) || truthy_at(&facts, "prsDown"))
            && let Some(ask) = self.read_ask().await
        {
            kept.extend(ask.into_iter().filter(|item| {
                (facts.get("shells").is_none_or(Value::is_null)
                    && field(item, "kind") == "shell")
                    || (truthy_at(&facts, "prsDown") && field(item, "kind") == "pr")
            }));
        }
        kept.extend(rest);
        self.write_ask((!kept.is_empty()).then_some(kept))
            .await
            .map_err(|error| SweepError::new(500, error))?;
        Ok(())
    }

    pub async fn fire(&self) -> Result<(), SweepError> {
        self.queue(self.fire_inner()).await
    }

    pub async fn close(
        &self,
        keys: Vec<String>,
        by: &str,
        unticked: bool,
    ) -> Result<Vec<Value>, SweepError> {
        self.queue(async {
            let outcomes = self.close_keys(&keys, by, unticked).await?;
            if !outcomes.is_empty() {
                self.prune_ask().await;
                self.publish();
            }
            Ok(outcomes)
        })
        .await
    }

    pub async fn answer(&self, keys: Vec<String>) -> Result<Vec<Value>, SweepError> {
        self.queue(async {
            let ask = self
                .read_ask()
                .await
                .ok_or_else(|| SweepError::new(404, "there is no pending ask"))?;
            if let Some(stray) = keys
                .iter()
                .find(|key| !ask.iter().any(|item| field(item, "key") == **key))
            {
                return Err(SweepError::new(400, format!("{stray} is not in the ask")));
            }
            self.write_ask(None)
                .await
                .map_err(|error| SweepError::new(500, error))?;
            let outcomes = self.close_keys(&keys, "eric", true).await?;
            self.publish();
            Ok(outcomes)
        })
        .await
    }

    pub async fn dismiss(&self) -> Result<(), SweepError> {
        self.queue(async {
            self.write_ask(None)
                .await
                .map_err(|error| SweepError::new(500, error))?;
            self.publish();
            Ok(())
        })
        .await
    }

    pub async fn resume(&self, run_id: String) -> Result<Value, SweepError> {
        self.queue(async {
            let record = self
                .read_chats()
                .await
                .into_iter()
                .find(|chat| field(chat, "runId") == run_id)
                .ok_or_else(|| SweepError::new(404, "no swept chat by that id"))?;
            let run = (self.deps.start_chat)(record)
                .await
                .map_err(|error| SweepError::new(500, error))?;
            self.take_chat(run_id)
                .await
                .map_err(|error| SweepError::new(500, error))?;
            self.publish();
            Ok(run)
        })
        .await
    }

    pub async fn info(&self) -> Result<Value, SweepError> {
        let settings = self.settings().await?;
        let facts = self.facts(&settings, None).await?;
        let log = self.read_log().await;
        let shells = (self.deps.kept_swept)()
            .await
            .map_err(|error| SweepError::new(500, error))?;
        let chats = self.read_chats().await;
        let ask = self.read_ask().await;
        let items = self.planned(&facts, &settings).await;
        let still = if truthy_at(&settings, "on") {
            ask.unwrap_or_default()
                .into_iter()
                .filter(|candidate| {
                    may_close(candidate)
                        && items
                            .iter()
                            .any(|item| field(item, "key") == field(candidate, "key"))
                })
                .collect::<Vec<_>>()
        } else {
            vec![]
        };
        let mut out = json!({
            "items": items,
            "settings": settings,
            "lastRun": log.last().cloned().unwrap_or(Value::Null),
            "swept": {"shells": shells, "chats": chats},
            "ask": (!still.is_empty()).then_some(still),
        });
        if let Some(why) = facts.get("prsWhy").and_then(Value::as_str) {
            out["prsDown"] = Value::String(why.into());
        }
        Ok(out)
    }

    pub async fn patch(&self, body: Value) -> Result<Value, SweepError> {
        let _patch = self.patching.lock().await;
        let current = self.settings().await?;
        let next = patch_sweep(&current, &body).map_err(|error| SweepError::new(400, error))?;
        if truthy_at(&next, "on")
            && (!truthy_at(&current, "on") || field(&next, "cron") != field(&current, "cron"))
        {
            self.write_last_fire(self.now())
                .await
                .map_err(|error| SweepError::new(500, error))?;
        }
        self.save_settings(next.clone()).await?;
        if truthy_at(&current, "on") && !truthy_at(&next, "on") {
            self.write_ask(None)
                .await
                .map_err(|error| SweepError::new(500, error))?;
        }
        self.publish();
        Ok(next)
    }

    /// Arms the minute schedule and runs one catch-up tick immediately.
    pub async fn start(self: &Arc<Self>) {
        self.stopped.store(false, Ordering::Release);
        let should_arm = self.deps.timer || std::env::var("NODE_ENV").as_deref() != Ok("test");
        if should_arm {
            let mut slot = self.timer.lock().await;
            if slot.is_none() {
                let weak = Arc::downgrade(self);
                *slot = Some(tokio::spawn(async move {
                    let mut tick = tokio::time::interval(std::time::Duration::from_millis(TICK_MS));
                    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    loop {
                        tick.tick().await;
                        let Some(hub) = weak.upgrade() else { break };
                        if hub.stopped.load(Ordering::Acquire) {
                            break;
                        }
                        if let Err(error) = hub.tick(hub.now()).await {
                            eprintln!("canopy: sweep: the schedule: {error}");
                        }
                    }
                }));
            }
        }
        if let Err(error) = self.tick(self.now()).await {
            eprintln!("canopy: sweep: the schedule: {error}");
        }
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        if let Ok(mut slot) = self.timer.try_lock()
            && let Some(task) = slot.take()
        {
            task.abort();
        }
    }

    pub async fn tick(&self, now: f64) -> Result<(), SweepError> {
        if self.stopped.load(Ordering::Acquire) || self.ticking.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        let result = async {
            let settings = self.settings().await?;
            if !truthy_at(&settings, "on") {
                return Ok(());
            }
            let cron = settings.get("cron").and_then(Value::as_str).unwrap_or("");
            let Ok(cron) = canopy_core::cron::parse_cron(cron) else {
                return Ok(());
            };
            let last = self.read_last_fire().await;
            if last.is_none() || last.is_some_and(|at| at > now) {
                self.write_last_fire(now)
                    .await
                    .map_err(|e| SweepError::new(500, e))?;
                return Ok(());
            }
            let Some(due) = canopy_core::cron::next_fire(&cron, last.unwrap_or(now)) else {
                return Ok(());
            };
            if due > now {
                return Ok(());
            }
            self.write_last_fire(now)
                .await
                .map_err(|e| SweepError::new(500, e))?;
            self.fire().await
        }
        .await;
        self.ticking.store(false, Ordering::Release);
        result
    }
}

fn json_response(result: Result<Value, SweepError>) -> Response {
    match result {
        Ok(value) => Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                canopy_core::jsjson::stringify_compact(&value),
            ))
            .unwrap_or_else(|error| {
                (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response()
            }),
        Err(error) => Response::builder()
            .status(StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR))
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                canopy_core::jsjson::stringify_compact(&json!({"error": error.message})),
            ))
            .unwrap_or_else(|build| {
                (StatusCode::INTERNAL_SERVER_ERROR, build.to_string()).into_response()
            }),
    }
}

fn object_body(body: &Bytes) -> Value {
    serde_json::from_slice(body).unwrap_or(Value::Null)
}

pub(crate) async fn info(State(state): State<Arc<AppState>>) -> Response {
    json_response(state.sweep.info().await)
}

pub(crate) async fn close(State(state): State<Arc<AppState>>, body: Bytes) -> Response {
    let body = object_body(&body);
    let Some(keys) = body.get("keys").and_then(Value::as_array) else {
        return json_response(Err(SweepError::new(400, "keys is a list of item keys")));
    };
    if !keys.iter().all(Value::is_string) {
        return json_response(Err(SweepError::new(400, "keys is a list of item keys")));
    }
    let unticked = match body.get("unticked") {
        None => false,
        Some(value) if value.is_boolean() => value.as_bool().unwrap_or(false),
        Some(_) => {
            return json_response(Err(SweepError::new(400, "unticked is true or false")));
        }
    };
    let keys = keys
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    json_response(
        state
            .sweep
            .close(keys, "eric", unticked)
            .await
            .map(|outcomes| json!({"outcomes": outcomes})),
    )
}

pub(crate) async fn answer(State(state): State<Arc<AppState>>, body: Bytes) -> Response {
    let body = object_body(&body);
    let Some(keys) = body.get("keys").and_then(Value::as_array) else {
        return json_response(Err(SweepError::new(400, "keys is a list of item keys")));
    };
    if !keys.iter().all(Value::is_string) {
        return json_response(Err(SweepError::new(400, "keys is a list of item keys")));
    }
    let keys = keys
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    json_response(
        state
            .sweep
            .answer(keys)
            .await
            .map(|outcomes| json!({"outcomes": outcomes})),
    )
}

pub(crate) async fn dismiss(State(state): State<Arc<AppState>>) -> Response {
    json_response(state.sweep.dismiss().await.map(|()| json!({"ok": true})))
}

pub(crate) async fn resume(State(state): State<Arc<AppState>>, body: Bytes) -> Response {
    let body = object_body(&body);
    let Some(run_id) = body
        .get("runId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return json_response(Err(SweepError::new(400, "runId is required")));
    };
    json_response(state.sweep.resume(run_id.to_string()).await)
}

pub(crate) async fn settings(State(state): State<Arc<AppState>>) -> Response {
    json_response(state.sweep.settings().await)
}

pub(crate) async fn patch_settings(State(state): State<Arc<AppState>>, body: Bytes) -> Response {
    json_response(state.sweep.patch(object_body(&body)).await)
}

pub(crate) fn routes() -> Router<Arc<AppState>> {
    use crate::routes::plain_not_found;
    Router::new()
        .route("/api/sweep", get(info).post(close).fallback(plain_not_found))
        .route(
            "/api/sweep/ask",
            post(answer).delete(dismiss).fallback(plain_not_found),
        )
        .route("/api/sweep/resume", post(resume).fallback(plain_not_found))
        .route(
            "/api/sweep/settings",
            get(settings).post(patch_settings).fallback(plain_not_found),
        )
        .route("/api/sweep/", axum::routing::any(plain_not_found))
        .route("/api/sweep/{*rest}", axum::routing::any(plain_not_found))
}

fn upgrade(me: &OnceLock<Weak<AppState>>) -> Result<Arc<AppState>, String> {
    me.get()
        .and_then(Weak::upgrade)
        .ok_or_else(|| "the server is stopping".into())
}

fn last_exec_line(stdout: &str, stderr: &str) -> String {
    stderr
        .lines()
        .chain(stdout.lines())
        .rev()
        .find_map(|line| {
            let line = line.trim();
            (!line.is_empty()).then_some(line.to_string())
        })
        .unwrap_or_else(|| "the command failed".into())
}

async fn authored_prs() -> Result<Vec<Value>, String> {
    let args = vec![
        "gh".into(),
        "api".into(),
        "graphql".into(),
        "--paginate".into(),
        "--slurp".into(),
        "-f".into(),
        format!("query={}", canopy_core::github::AUTHORED_QUERY),
    ];
    let result = canopy_core::exec::exec(
        &args,
        &canopy_core::exec::ExecOptions {
            timeout_ms: Some(60_000),
            ..Default::default()
        },
    )
    .await;
    if result.code != 0 {
        return Err(format!(
            "gh api graphql: {}",
            last_exec_line(&result.stdout, &result.stderr)
        ));
    }
    let body = serde_json::from_str::<Value>(&result.stdout)
        .map_err(|_| "gh api graphql: its answer was not JSON".to_string())?;
    Ok(canopy_core::github::parse_authored_pulls(&body))
}

async fn facts_for(s: &Arc<AppState>, server_start: f64) -> Result<Value, String> {
    let all_runs = s.runs.runner.list();
    let seed_ids: HashSet<String> = {
        let board = s.result.read().await;
        board
            .repos
            .iter()
            .filter(|repo| canopy_core::scan::is_seed_path(&s.root, &repo.path))
            .map(|repo| repo.id.clone())
            .collect()
    };
    let runs: Vec<_> = all_runs
        .iter()
        .filter(|run| run.action != "coordinate" && !seed_ids.contains(&run.repo_id))
        .cloned()
        .collect();
    let run_values: Vec<Value> = runs
        .iter()
        .filter_map(|run| serde_json::to_value(run).ok())
        .collect();
    let mut held: HashSet<String> = s.runs.runner.pending_log_holds();
    for run in &all_runs {
        if run.active() {
            held.insert(run.id.clone());
            if let Some(branch) = &run.branch {
                held.insert(branch.origin.clone());
            }
        }
    }
    for flow in s.flows.flows.list() {
        if canopy_core::types::is_flow_active(&flow)
            && let Some(steps) = flow.get("steps").and_then(Value::as_array)
        {
            for step in steps {
                if let Some(run_id) = step.get("runId").and_then(Value::as_str) {
                    held.insert(run_id.to_string());
                }
            }
        }
    }
    let landing = s.landing.info();
    for run in list_at(&landing, "runs") {
        if let Some(id) = run.get("id").and_then(Value::as_str) {
            held.insert(id.to_string());
        }
    }
    let coordinating: HashSet<String> = all_runs
        .iter()
        .filter(|run| run.action == "coordinate" && run.active())
        .map(|run| run.id.clone())
        .collect();
    for run in &all_runs {
        if run
            .parent
            .as_ref()
            .is_some_and(|parent| coordinating.contains(parent))
        {
            held.insert(run.id.clone());
        }
    }
    let pr_info = s.prs.info();
    for watch in &pr_info {
        if let Some(run_id) = watch
            .get("fixing")
            .and_then(Value::as_object)
            .and_then(|fixing| fixing.get("run"))
            .and_then(Value::as_str)
        {
            held.insert(run_id.to_string());
        }
    }
    for run in &all_runs {
        if held.contains(&run.id)
            && let Some(branch) = &run.branch
        {
            held.insert(branch.origin.clone());
        }
    }
    let kept = {
        let dir = s.runs.dir.clone();
        tokio::task::spawn_blocking(move || {
            canopy_core::runlog::list_kept(&dir)
                .into_iter()
                .filter_map(|head| serde_json::to_value(head).ok())
                .collect::<Vec<_>>()
        })
        .await
        .map_err(|error| error.to_string())?
    };
    let outside = s
        .registry
        .list()
        .into_iter()
        .filter(|card| card.where_.canopy.is_none())
        .filter(|card| {
            matches!(
                card.state,
                canopy_core::agentstatus::AgentState::Idle
                    | canopy_core::agentstatus::AgentState::Lost
            )
        })
        .filter_map(|card| {
            let mut value = serde_json::to_value(&card).ok()?;
            value["idleSince"] = json!(s.registry.state_since(&card.id).unwrap_or(server_start));
            Some(value)
        })
        .collect::<Vec<_>>();
    let repos = {
        let board = s.result.read().await;
        board
            .repos
            .iter()
            .filter_map(|repo| serde_json::to_value(repo).ok())
            .collect::<Vec<_>>()
    };
    let live_prs: Vec<Value> = pr_info
        .iter()
        .filter(|watch| {
            watch.get("state").is_none_or(|state| {
                state.is_null()
                    || state
                        .get("status")
                        .and_then(Value::as_str)
                        .is_some_and(|status| status == "open")
            })
        })
        .map(|watch| Value::String(field(watch, "id")))
        .collect();
    let fixing: Vec<Value> = s.prs.busy().into_iter().map(Value::String).collect();
    let shells = match s.shells.get() {
        Some(terms) => terms.sweep_shells(s).await,
        None => None,
    };
    Ok(json!({
        "serverStart": server_start,
        "shells": shells,
        "runs": run_values,
        "kept": kept,
        "heldRuns": held.into_iter().map(Value::String).collect::<Vec<_>>(),
        "outside": outside,
        "livePrs": live_prs,
        "fixing": fixing,
        "repos": repos,
    }))
}

async fn start_swept_chat(s: Arc<AppState>, record: Value) -> Result<Value, String> {
    let repo_id = field(&record, "repoId");
    let repo = {
        let board = s.result.read().await;
        board
            .repos
            .iter()
            .find(|repo| repo.id == repo_id)
            .cloned()
            .ok_or_else(|| format!("no such repo: {repo_id}"))?
    };
    if let Some(refusal) = s.runs.runner.checkout_refusal(&repo, None) {
        return Err(refusal);
    }
    let raw = (s.config)().map_err(|error| error.to_string())?.raw;
    let title = field(&record, "title");
    let session = record
        .get("session")
        .and_then(Value::as_str)
        .ok_or_else(|| "the swept chat has no session to resume".to_string())?;
    let mut extras = canopy_core::runner::StartExtras {
        resume: Some(session.to_string()),
        ..Default::default()
    };
    let name = record
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string);
    extras.name = name.clone();
    let equip = record
        .get("equip")
        .cloned()
        .and_then(|value| serde_json::from_value::<canopy_core::runtypes::RunEquip>(value).ok());
    let how = equip
        .as_ref()
        .map(|equip| crate::runstart::How {
            loadout: Some(equip.loadout.clone()),
            name: name.clone(),
            ..Default::default()
        })
        .unwrap_or_else(|| crate::runstart::How {
            name: name.clone(),
            ..Default::default()
        });
    let saved_loadout = equip.as_ref().map(|equip| {
        canopy_core::loadout::loadout_of_equip(
            equip,
            record
                .get("harness")
                .and_then(Value::as_str)
                .unwrap_or("claude"),
        )
    });
    let custom = crate::runstart::CustomStart {
        action: "chat".into(),
        spec: canopy_core::actions::action_spec("chat")
            .ok_or_else(|| "chat is not a runnable action".to_string())?,
        extras,
        claude_only: None,
    };
    let run = crate::runstart::start_repo_run_with_loadout(
        &s,
        crate::runstart::RepoStart {
            repo: &repo,
            workspace: None,
            action: "chat",
            note: &title,
            raw: &raw,
            on_branch: false,
            pr: false,
            priority: "interactive",
            device: None,
            who: "sweep".into(),
            how,
        },
        custom,
        saved_loadout,
    )
    .await
    .map_err(|error| error.message())?;
    serde_json::to_value(run).map_err(|error| error.to_string())
}

/// Production adapters.  Every callback upgrades the weak AppState only when
/// used, so construction remains possible before `AppState::me` is installed.
pub(crate) fn production_deps(
    config_dir: &str,
    server_start: f64,
    me: Arc<OnceLock<Weak<AppState>>>,
) -> SweepDeps {
    let broadcast_me = me.clone();
    let facts_me = me.clone();
    let shell_me = me.clone();
    let status_me = me.clone();
    let stop_me = me.clone();
    let dismiss_me = me.clone();
    let tasks_me = me.clone();
    let drop_me = me.clone();
    let chat_me = me.clone();
    let kept_me = me.clone();
    let pr_state_me = me.clone();
    let close_pr_me = me.clone();
    let lock_me = me.clone();
    SweepDeps {
        config_dir: config_dir.to_string(),
        broadcast: Arc::new(move |event| {
            if let Ok(state) = upgrade(&broadcast_me) {
                let _ = state
                    .events
                    .send(canopy_core::jsjson::stringify_compact(&event));
            }
        }),
        facts: Arc::new(move || {
            let me = facts_me.clone();
            Box::pin(async move {
                let state = upgrade(&me)?;
                facts_for(&state, server_start).await
            })
        }),
        end_shell: Arc::new(move |id, seen| {
            let me = shell_me.clone();
            Box::pin(async move {
                let state = upgrade(&me)?;
                let terms = state
                    .shells
                    .get()
                    .ok_or_else(|| "the shell service is not ready".to_string())?;
                Ok(match terms
                    .sweep_shell(&state, &id, seen.map(|at| at as i64))
                    .await
                {
                    crate::terms::SweepEnd::Ended => "closed",
                    crate::terms::SweepEnd::InUse => "in use now",
                    crate::terms::SweepEnd::Unkept => "failed",
                }
                .into())
            })
        }),
        run_status: Arc::new(move |id| {
            upgrade(&status_me).ok().and_then(|state| {
                state
                    .runs
                    .runner
                    .get(id)
                    .map(|run| run.status.word().into())
            })
        }),
        stop_chat: Arc::new(move |id| {
            let state = upgrade(&stop_me)?;
            let run = state
                .runs
                .runner
                .stop(&id, Some("sweep"))
                .map_err(|error| error.to_string())?;
            serde_json::to_value(run).map_err(|error| error.to_string())
        }),
        dismiss_run: Arc::new(move |id| {
            let state = upgrade(&dismiss_me)?;
            state
                .runs
                .runner
                .dismiss(&id)
                .map_err(|error| error.to_string())
        }),
        end_run_tasks: Some(Arc::new(move |id| {
            let me = tasks_me.clone();
            Box::pin(async move {
                let state = upgrade(&me)?;
                let Some(run) = state.runs.runner.get(&id) else {
                    return Ok(());
                };
                let Some(branch) = run.branch else {
                    return Ok(());
                };
                let mut tasks = state.tasks.lock().await;
                tasks.end_tree(&branch.dir).await.map(|_| ())
            })
        })),
        drop_kept: Arc::new(move |id| {
            let me = drop_me.clone();
            Box::pin(async move {
                let state = upgrade(&me)?;
                let dir = state.runs.dir.clone();
                let removed =
                    tokio::task::spawn_blocking(move || canopy_core::runlog::drop_kept(&dir, &id))
                        .await
                        .map_err(|error| error.to_string())?;
                Ok(json!(removed))
            })
        }),
        start_chat: Arc::new(move |record| {
            let me = chat_me.clone();
            Box::pin(async move {
                let state = upgrade(&me)?;
                start_swept_chat(state, record).await
            })
        }),
        kept_swept: Arc::new(move || {
            let me = kept_me.clone();
            Box::pin(async move {
                let state = upgrade(&me)?;
                let dir = state.config_dir.clone();
                let values = tokio::task::spawn_blocking(move || {
                    canopy_core::keep::list_kept(&dir)
                        .into_iter()
                        .filter(|record| record.swept)
                        .map(|record| record.json)
                        .collect::<Vec<_>>()
                })
                .await
                .map_err(|error| error.to_string())?;
                Ok(values)
            })
        }),
        authored_prs: Arc::new(|| Box::pin(authored_prs())),
        pr_state: Arc::new(move |slug, number| {
            let me = pr_state_me.clone();
            Box::pin(async move {
                let state = upgrade(&me)?;
                state
                    .prs
                    .read_state(&slug, number)
                    .await
                    .map_err(|error| error.to_string())
            })
        }),
        close_pr: Arc::new(move |pr, comment| {
            let me = close_pr_me.clone();
            Box::pin(async move {
                let state = upgrade(&me)?;
                let slug = field(&pr, "slug");
                let number = pr.get("number").and_then(Value::as_f64).unwrap_or_default();
                state
                    .prs
                    .close_authored(&slug, number, &comment)
                    .await
                    .map_err(|error| error.to_string())
            })
        }),
        holds_flows_lock: Arc::new(move || {
            upgrade(&lock_me)
                .ok()
                .and_then(|state| {
                    state
                        .flows_lock
                        .lock()
                        .ok()
                        .and_then(|held| held.as_ref().map(|_| ()))
                })
                .is_some()
        }),
        load_settings: None,
        save_settings: None,
        now: None,
        timer: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicUsize;
    use tempfile::tempdir;

    fn facts() -> Value {
        json!({
            "serverStart": 0,
            "shells": [{"id":"term","repoId":"repo","startedAt":0,"lastOutput":0,"lastInput":0,"agent":null}],
            "runs": [], "kept": [], "heldRuns": [], "outside": [],
            "livePrs": [], "fixing": [], "repos": []
        })
    }

    fn deps(dir: String, saved: Arc<Mutex<Value>>, ended: Arc<AtomicUsize>) -> SweepDeps {
        let facts = facts();
        let events = Arc::new(Mutex::new(Vec::<Value>::new()));
        SweepDeps {
            config_dir: dir,
            broadcast: Arc::new(move |event| events.lock().unwrap().push(event)),
            facts: Arc::new(move || {
                let facts = facts.clone();
                Box::pin(async move { Ok(facts) })
            }),
            end_shell: Arc::new(move |_id, _seen| {
                ended.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok("closed".into()) })
            }),
            run_status: Arc::new(|_| None),
            stop_chat: Arc::new(|_| Err("no chat".into())),
            dismiss_run: Arc::new(|_| Ok(())),
            end_run_tasks: None,
            drop_kept: Arc::new(|_| Box::pin(async { Ok(json!(false)) })),
            start_chat: Arc::new(|_| Box::pin(async { Err("no chat".into()) })),
            kept_swept: Arc::new(|| Box::pin(async { Ok(vec![]) })),
            authored_prs: Arc::new(|| Box::pin(async { Ok(vec![]) })),
            pr_state: Arc::new(|_, _| Box::pin(async { Err("no PR".into()) })),
            close_pr: Arc::new(|_, _| Box::pin(async { Ok(()) })),
            holds_flows_lock: Arc::new(|| false),
            load_settings: Some(Arc::new({
                let saved = saved.clone();
                move || {
                    let value = saved.lock().unwrap().clone();
                    Box::pin(async move { Ok(value) })
                }
            })),
            save_settings: Some(Arc::new(move |value| {
                let saved = saved.clone();
                Box::pin(async move {
                    *saved.lock().unwrap() = value;
                    Ok(())
                })
            })),
            now: Some(Arc::new(|| 100_000_000.0)),
            timer: false,
        }
    }

    #[tokio::test]
    async fn close_replans_shell_and_records_the_outcome() {
        let dir = tempdir().unwrap();
        let saved = Arc::new(Mutex::new(canopy_core::sweep::normalize_sweep(None)));
        let ended = Arc::new(AtomicUsize::new(0));
        let hub = SweepHub::new(deps(
            dir.path().to_string_lossy().into_owned(),
            saved,
            ended.clone(),
        ));
        let result = hub
            .close(vec!["shell:term".into()], "eric", false)
            .await
            .unwrap();
        assert_eq!(result, vec![json!({"key":"shell:term","result":"closed"})]);
        assert_eq!(ended.load(Ordering::SeqCst), 1);
        assert_eq!(sweepstore::read_log(dir.path().to_str().unwrap()).len(), 1);
    }

    #[tokio::test]
    async fn close_counts_any_keystroke_when_the_plan_saw_none() {
        let dir = tempdir().unwrap();
        let saved = Arc::new(Mutex::new(canopy_core::sweep::normalize_sweep(None)));
        let mut d = deps(
            dir.path().to_string_lossy().into_owned(),
            saved,
            Arc::new(AtomicUsize::new(0)),
        );
        let mut no_input = facts();
        no_input["shells"][0]
            .as_object_mut()
            .unwrap()
            .remove("lastInput");
        d.facts = Arc::new(move || {
            let facts = no_input.clone();
            Box::pin(async move { Ok(facts) })
        });
        let passed = Arc::new(Mutex::new(Vec::<Option<f64>>::new()));
        let got = passed.clone();
        d.end_shell = Arc::new(move |_id, seen| {
            got.lock().unwrap().push(seen);
            Box::pin(async { Ok("in use now".into()) })
        });
        let hub = SweepHub::new(d);
        hub.close(vec!["shell:term".into()], "eric", false)
            .await
            .unwrap();
        // 0, not None: None would count only a keystroke from the close on
        assert_eq!(*passed.lock().unwrap(), vec![Some(0.0)]);
    }

    #[tokio::test]
    async fn patch_serializes_settings_and_turning_off_clears_the_ask() {
        let dir = tempdir().unwrap();
        let saved = Arc::new(Mutex::new(canopy_core::sweep::normalize_sweep(None)));
        let ended = Arc::new(AtomicUsize::new(0));
        let hub = SweepHub::new(deps(
            dir.path().to_string_lossy().into_owned(),
            saved.clone(),
            ended,
        ));
        let next = hub
            .patch(json!({"on":true,"spans":{"shell":600000}}))
            .await
            .unwrap();
        assert_eq!(next["on"], true);
        assert_eq!(saved.lock().unwrap()["spans"]["shell"], 600000);
        sweepstore::write_ask(
            dir.path().to_str().unwrap(),
            Some(&[json!({"key":"shell:term"})]),
        )
        .unwrap();
        hub.patch(json!({"on":false})).await.unwrap();
        assert!(sweepstore::read_ask(dir.path().to_str().unwrap()).is_none());
    }

    #[tokio::test]
    async fn resume_preserves_saved_equip_loadout_name_and_refuses_busy_checkout() {
        let dir = tempdir().unwrap();
        let cfg = dir.path().to_string_lossy().into_owned();
        let saved = Arc::new(Mutex::new(canopy_core::sweep::normalize_sweep(None)));
        let ended = Arc::new(AtomicUsize::new(0));
        let seen_record = Arc::new(Mutex::new(None::<Value>));
        let seen_clone = seen_record.clone();
        let now = canopy_core::types::now_ms() as f64;
        let record = json!({
            "runId": "r-swept1",
            "repoId": "repo",
            "title": "Swept chat",
            "name": "my-chat",
            "harness": "claude",
            "session": "sess-42",
            "sweptAt": now,
            "equip": {
                "loadout": "review",
                "model": "sonnet",
                "effort": "high",
                "skills": ["tdd"],
                "mcp": ["github"],
                "off": 0
            }
        });
        sweepstore::add_swept_chat(&cfg, &record).unwrap();
        let mut d = deps(cfg.clone(), saved, ended);
        d.start_chat = Arc::new(move |rec| {
            *seen_clone.lock().unwrap() = Some(rec.clone());
            Box::pin(async move {
                Ok(json!({
                    "id": "r-resumed1",
                    "name": rec["name"],
                    "equip": rec["equip"],
                    "session": rec["session"]
                }))
            })
        });
        let hub = SweepHub::new(d);
        let resumed = hub.resume("r-swept1".into()).await.unwrap();
        assert_eq!(resumed["id"], "r-resumed1");
        assert_eq!(resumed["name"], "my-chat");
        assert_eq!(resumed["equip"]["loadout"], "review");
        assert_eq!(
            seen_record.lock().unwrap().as_ref().unwrap()["session"],
            "sess-42"
        );

        // Refusal from start_chat (e.g. busy checkout) surfaces cleanly and keeps the swept record
        sweepstore::add_swept_chat(&cfg, &record).unwrap();
        let saved2 = Arc::new(Mutex::new(canopy_core::sweep::normalize_sweep(None)));
        let mut d2 = deps(cfg.clone(), saved2, Arc::new(AtomicUsize::new(0)));
        d2.start_chat = Arc::new(|_| {
            Box::pin(async move { Err("another run is already working in this checkout".into()) })
        });
        let hub2 = SweepHub::new(d2);
        let err = hub2.resume("r-swept1".into()).await.unwrap_err();
        assert!(err.message.contains("already working in this checkout"));
        assert_eq!(sweepstore::read_swept_chats(&cfg).len(), 1);
    }
}
