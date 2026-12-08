//! The work ledger's server half (FR-037, `src/server/work.ts`): the items,
//! minted when a branch run starts, the lines the other hubs write on them,
//! the state each derives from what the hubs know, the routes and the
//! `work` frame. The model is canopy-core's `work.rs`; the files are
//! `workstore.rs`, one JSON file per item under `<configDir>/work/`.
//!
//! Only the server holding the flows lock writes them (`adopt`, from
//! `AppState::keep_flows`), as with the landing records; a hub that does
//! not keep them still mints and notes in memory. Writes go one at a time
//! in the order they were asked for, each checked against the ownership it
//! was queued under, so a `detach` drops what is queued and waits for what
//! is on its way to disk.
//!
//! The facts an item's state is read from come from `WorkDeps::facts`:
//! canopy-server's are the runner's live runs, the active flows that carry
//! the item, and the landing records with their queue entries (`work_facts`
//! in `branches.rs`). A PR's state is the PR watch's to add; canopy-server
//! does not run the PR watch yet, so it does not count.
//!
//! The routes (`handle`): `GET /api/work` with `repo` and `state`, `GET
//! /api/work/one`, `GET /api/work/export`, `POST /api/work/note` and `POST
//! /api/work/close`, as the Bun server answers them. `work_reads.rs` hands
//! them here while this hub keeps the records.

use canopy_core::js::{field, num, str_at};
use canopy_core::jsjson;
use canopy_core::work::{
    WORK_STATES, WorkFacts, add_note, export_markdown, handoff_of, is_work_id, mint_id, state_of,
};
use canopy_core::workstore::{read_work_items, write_work_item};
use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::{mpsc, watch};

pub type ReadFn =
    Arc<dyn Fn(String) -> BoxFuture<'static, Result<Vec<Value>, String>> + Send + Sync>;
pub type WriteFn =
    Arc<dyn Fn(String, Value) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;
/// The work item of a live run, by the run's id.
pub type RunItemFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// `WorkDeps`.
pub struct WorkDeps {
    /// the work item of a live run, for a run's token
    pub run_item: Option<RunItemFn>,
    /// the `work` frame, as a value
    pub broadcast: Arc<dyn Fn(Value) + Send + Sync>,
    /// what the hubs know of an item's runs and branches, for its state
    pub facts: Arc<dyn Fn(&Value) -> WorkFacts + Send + Sync>,
    pub dir: String,
    pub now: Arc<dyn Fn() -> f64 + Send + Sync>,
    /// the ids minted; `mint_id()` unless a test says otherwise
    pub mint_id: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    /// the store; the JSON files unless a test says otherwise
    pub read: Option<ReadFn>,
    pub write: Option<WriteFn>,
}

impl WorkDeps {
    /// The server's: the files under `dir`, the system clock.
    pub fn new(
        dir: String,
        broadcast: Arc<dyn Fn(Value) + Send + Sync>,
        facts: Arc<dyn Fn(&Value) -> WorkFacts + Send + Sync>,
    ) -> WorkDeps {
        WorkDeps {
            run_item: None,
            broadcast,
            facts,
            dir,
            now: Arc::new(|| canopy_core::types::now_ms() as f64),
            mint_id: None,
            read: None,
            write: None,
        }
    }
}

struct St {
    items: Map<String, Value>,
    /// new items stay pending until their latest version is on disk
    pending_new: Map<String, Value>,
    keeping: bool,
    ownership: u64,
    /// the runs whose closing handoff is on their item already
    handed: HashSet<String>,
}

struct Job {
    item: Value,
    ownership: u64,
}

/// `WorkHub`.
pub struct WorkHub {
    deps: WorkDeps,
    st: Mutex<St>,
    jobs: mpsc::UnboundedSender<Job>,
    /// writes queued and not done
    queued: watch::Sender<usize>,
}

/// A route's answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Json(u16, Value),
    Markdown(String),
}

fn error(status: u16, words: &str) -> Reply {
    Reply::Json(status, json!({ "error": words }))
}

fn errs(v: &Value, k: &str) -> Vec<Value> {
    v.get(k)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

impl WorkHub {
    pub fn new(deps: WorkDeps) -> Arc<WorkHub> {
        let (tx, mut rx) = mpsc::unbounded_channel::<Job>();
        let (queued, _) = watch::channel(0usize);
        let hub = Arc::new(WorkHub {
            deps,
            st: Mutex::new(St {
                items: Map::new(),
                pending_new: Map::new(),
                keeping: false,
                ownership: 0,
                handed: HashSet::new(),
            }),
            jobs: tx,
            queued,
        });
        let me = Arc::downgrade(&hub);
        tokio::spawn(async move {
            while let Some(job) = rx.recv().await {
                let Some(hub) = me.upgrade() else { break };
                hub.write_one(job).await;
                hub.queued.send_modify(|n| *n = n.saturating_sub(1));
            }
        });
        hub
    }

    fn st(&self) -> MutexGuard<'_, St> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn now(&self) -> f64 {
        (self.deps.now)()
    }

    fn state_for(&self, item: &Value) -> String {
        let facts = (self.deps.facts)(item);
        state_of(
            str_at(item, "state").unwrap_or(""),
            item.get("closedAt").is_some(),
            &facts,
        )
        .to_string()
    }

    async fn write_one(&self, job: Job) {
        // a detach revokes every queued write; one past this check is on its
        // way, and detach waits for it
        {
            let st = self.st();
            if !st.keeping || st.ownership != job.ownership {
                return;
            }
        }
        let id = field(&job.item, "id");
        let r = match &self.deps.write {
            Some(w) => w(self.deps.dir.clone(), job.item.clone()).await,
            None => {
                let (dir, item) = (self.deps.dir.clone(), job.item.clone());
                tokio::task::spawn_blocking(move || write_work_item(&dir, &item))
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()))
            }
        };
        match r {
            Ok(()) => {
                let mut st = self.st();
                if st.pending_new.get(&id) == Some(&job.item) {
                    st.pending_new.shift_remove(&id);
                }
            }
            Err(e) => eprintln!("work: could not write {id}: {e}"),
        }
    }

    /// `set()`: the state derived, the item kept, its write queued and the
    /// whole list published.
    fn set(&self, item: Value, at: f64, is_new: bool) -> Value {
        let state = self.state_for(&item);
        let mut next = item.as_object().cloned().unwrap_or_default();
        next.insert("state".into(), json!(state));
        next.insert("updatedAt".into(), num(at));
        let next = Value::Object(next);
        let id = field(&next, "id");
        let job = {
            let mut st = self.st();
            st.items.insert(id.clone(), next.clone());
            if is_new || st.pending_new.contains_key(&id) {
                st.pending_new.insert(id.clone(), next.clone());
            }
            st.keeping.then_some(st.ownership)
        };
        if let Some(ownership) = job {
            self.queued.send_modify(|n| *n += 1);
            if self
                .jobs
                .send(Job {
                    item: next.clone(),
                    ownership,
                })
                .is_err()
            {
                self.queued.send_modify(|n| *n = n.saturating_sub(1));
            }
        }
        self.publish();
        next
    }

    fn publish(&self) {
        let items = self.info(None, None)["items"].clone();
        (self.deps.broadcast)(json!({ "type": "work", "items": items }));
    }

    fn missing(&self, id: &str, text: &str) {
        eprintln!("work: no item {id} for the line \"{text}\"");
    }

    /// `info()`: the items, newest change first, by repo and state.
    pub fn info(&self, repo: Option<&str>, state: Option<&str>) -> Value {
        let mut items: Vec<Value> = self
            .st()
            .items
            .values()
            .filter(|i| repo.is_none_or(|r| errs(i, "repos").iter().any(|x| x.as_str() == Some(r))))
            .filter(|i| state.is_none_or(|s| str_at(i, "state") == Some(s)))
            .cloned()
            .collect();
        let at = |i: &Value| i.get("updatedAt").and_then(Value::as_f64).unwrap_or(0.0);
        items.sort_by(|a, b| canopy_core::js::sort_order(at(b) - at(a)));
        json!({ "items": items, "archived": 0 })
    }

    pub fn get(&self, id: &str) -> Option<Value> {
        self.st().items.get(id).cloned()
    }

    pub fn keeping(&self) -> bool {
        self.st().keeping
    }

    /// `mint()`: a new open item for a branch's work, `{title, from}` and
    /// its repos.
    pub fn mint(&self, title: &str, from: Value, repos: &[String]) -> Result<Value, String> {
        let id = match &self.deps.mint_id {
            Some(f) => f(),
            None => mint_id(),
        };
        if !is_work_id(&id) {
            return Err(format!("invalid work id: {id}"));
        }
        let at = self.now();
        let item = json!({
            "id": id, "title": title, "repos": repos, "state": "open", "from": from,
            "runs": [], "branches": [], "prs": [], "events": [], "notes": [],
            "createdAt": num(at), "updatedAt": num(at),
        });
        Ok(self.set(item, at, true))
    }

    /// `note()`: a line on an item, by canopy unless said.
    pub fn note(&self, id: &str, text: &str, by: &str) {
        let Some(item) = self.get(id) else {
            self.missing(id, text);
            return;
        };
        if canopy_core::pathx::js_trim(text).is_empty() {
            return;
        }
        let at = self.now();
        let mut next = item.as_object().cloned().unwrap_or_default();
        next.insert(
            "notes".into(),
            Value::Array(add_note(&errs(&item, "notes"), at, by, text)),
        );
        self.set(Value::Object(next), at, false);
    }

    /// `close()`: an item landed or dropped, with its line.
    pub fn close(&self, id: &str, state: &str, text: &str, by: &str) {
        self.close_with_reason(id, state, text, text, by);
    }

    fn close_with_reason(&self, id: &str, state: &str, text: &str, reason: &str, by: &str) {
        let Some(item) = self.get(id) else {
            self.missing(id, text);
            return;
        };
        let at = self.now();
        let mut closed = item.as_object().cloned().unwrap_or_default();
        closed.insert("state".into(), json!(state));
        closed.insert("closedAt".into(), num(at));
        if state == "dropped" {
            closed.insert("reason".into(), json!(reason));
        }
        closed.insert(
            "notes".into(),
            Value::Array(add_note(&errs(&item, "notes"), at, by, text)),
        );
        if state == "landed" {
            closed.shift_remove("reason");
        }
        self.set(Value::Object(closed), at, false);
    }

    /// `link()` of a PR (`{number, url}`) or a trigger event, each once.
    /// The trigger engine links its events (`triggerwork.rs`); the PR watch
    /// is not in the port.
    pub fn link(&self, id: &str, pr: Option<Value>, event: Option<&str>) {
        let Some(item) = self.get(id) else {
            let line = match (&pr, event) {
                (_, Some(e)) => format!("trigger event {e}"),
                (Some(p), None) => format!("PR #{}", canopy_core::js::template(p.get("number"))),
                _ => String::new(),
            };
            self.missing(id, &line);
            return;
        };
        let mut next = item.as_object().cloned().unwrap_or_default();
        if let Some(p) = pr {
            let prs = errs(&item, "prs");
            if prs.iter().any(|x| x.get("number") == p.get("number")) {
                return;
            }
            let mut prs = prs;
            prs.push(p);
            next.insert("prs".into(), Value::Array(prs));
        } else if let Some(e) = event {
            let events = errs(&item, "events");
            if events.iter().any(|x| x.as_str() == Some(e)) {
                return;
            }
            let mut events = events;
            events.push(json!(e));
            next.insert("events".into(), Value::Array(events));
        } else {
            return;
        }
        self.set(Value::Object(next), self.now(), false);
    }

    /// `onRun()`: a run on an item's branch is written on the item, and once
    /// it has ended, the text under its closing message's `## Handoff`
    /// becomes a `by: agent` note, once per run.
    pub fn on_run(&self, run: &Value) {
        let Some(branch) = run.get("branch").filter(|b| b.is_object()) else {
            return;
        };
        let Some(id) = str_at(branch, "work").filter(|w| !w.is_empty()) else {
            return;
        };
        let run_id = field(run, "id");
        let Some(item) = self.get(id) else {
            self.missing(id, &format!("run {run_id}"));
            return;
        };
        let active = canopy_core::runtypes::is_run_active(run);
        let handed = self.st().handed.contains(&run_id);
        let handoff = if !handed && !active {
            run.get("result")
                .filter(|r| r.is_object())
                .and_then(|r| handoff_of(&field(r, "text")))
        } else {
            None
        };
        if handoff.is_some() {
            self.st().handed.insert(run_id.clone());
        }
        let at = self.now();
        let origin = field(branch, "origin");
        let mut next = item.as_object().cloned().unwrap_or_default();
        let mut runs = errs(&item, "runs");
        if !runs.iter().any(|r| r.as_str() == Some(&run_id)) {
            runs.push(json!(run_id));
        }
        let mut branches = errs(&item, "branches");
        if !branches.iter().any(|b| b.as_str() == Some(&origin)) {
            branches.push(json!(origin));
        }
        next.insert("runs".into(), Value::Array(runs));
        next.insert("branches".into(), Value::Array(branches));
        if let Some(h) = handoff {
            next.insert(
                "notes".into(),
                Value::Array(add_note(&errs(&item, "notes"), at, "agent", &h)),
            );
        }
        self.set(Value::Object(next), at, false);
    }

    /// `recheck()`: every open item's state read again from the facts.
    pub fn recheck(&self) {
        let items: Vec<Value> = self.st().items.values().cloned().collect();
        for item in items {
            if item.get("closedAt").is_some() {
                continue;
            }
            let state = self.state_for(&item);
            if str_at(&item, "state") != Some(state.as_str()) {
                let mut next = item.as_object().cloned().unwrap_or_default();
                next.insert("state".into(), json!(state));
                self.set(Value::Object(next), self.now(), false);
            }
        }
    }

    /// `adopt()`: the items the last server left, read once earlier writes
    /// are done; what was minted before the lock is kept and written.
    pub async fn adopt(&self) {
        let ownership = {
            let mut st = self.st();
            if st.keeping {
                return;
            }
            st.ownership += 1;
            st.ownership
        };
        self.idle().await;
        if self.st().ownership != ownership {
            return;
        }
        let read = match &self.deps.read {
            Some(r) => r(self.deps.dir.clone()).await,
            None => {
                let dir = self.deps.dir.clone();
                tokio::task::spawn_blocking(move || {
                    read_work_items(&dir).map_err(|e| format!("{e:?}"))
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
            }
        };
        let restored = match read {
            Ok(r) => r,
            Err(e) => {
                eprintln!("work: could not read {}: {e}", self.deps.dir);
                return;
            }
        };
        let again = {
            let mut st = self.st();
            if st.ownership != ownership {
                return;
            }
            let mut adopted = Map::new();
            for item in restored {
                adopted.insert(field(&item, "id"), item);
            }
            // only minted records cross from memory; restored ones come from disk
            for (id, item) in st.pending_new.clone() {
                if !adopted.contains_key(&id) {
                    adopted.insert(id, item);
                }
            }
            st.items = adopted;
            st.keeping = true;
            let pending: HashSet<String> = st.pending_new.keys().cloned().collect();
            st.items
                .values()
                .cloned()
                .map(|i| (pending.contains(&field(&i, "id")), i))
                .collect::<Vec<_>>()
        };
        for (pending, item) in again {
            let state = self.state_for(&item);
            if pending || str_at(&item, "state") != Some(state.as_str()) {
                let mut next = item.as_object().cloned().unwrap_or_default();
                next.insert("state".into(), json!(state));
                self.set(Value::Object(next), self.now(), false);
            }
        }
        self.publish();
    }

    /// `detach()`: ownership revoked now, then the writes already on their
    /// way waited for.
    pub async fn detach(&self) {
        {
            let mut st = self.st();
            st.ownership += 1;
            st.keeping = false;
        }
        self.idle().await;
    }

    /// Once every queued write is done.
    pub async fn idle(&self) {
        let mut rx = self.queued.subscribe();
        let _ = rx.wait_for(|n| *n == 0).await;
    }

    /// `handle()`: the `/api/work` routes, or None for another path. A run's
    /// token notes on its own run's item alone.
    pub fn handle(
        &self,
        method: &str,
        path: &str,
        query: &str,
        body: &[u8],
        caller: Option<&canopy_auth::Caller>,
    ) -> Option<Reply> {
        if path != "/api/work" && !path.starts_with("/api/work/") {
            return None;
        }
        let param = |k: &str| {
            form_urlencoded::parse(query.as_bytes())
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.into_owned())
        };
        let label = caller
            .map(|c| c.label.clone())
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| "eric".into());
        let record = || -> Option<Map<String, Value>> {
            match serde_json::from_slice::<Value>(body) {
                Ok(Value::Object(m)) => Some(m),
                _ => None,
            }
        };
        Some(match (method, path) {
            ("GET", "/api/work") => {
                let state = param("state");
                if let Some(s) = &state
                    && !WORK_STATES.contains(&s.as_str())
                {
                    return Some(error(
                        400,
                        &format!("state must be one of {}", WORK_STATES.join(", ")),
                    ));
                }
                let repo = param("repo").filter(|r| !r.is_empty());
                Reply::Json(200, self.info(repo.as_deref(), state.as_deref()))
            }
            ("GET", "/api/work/one") => match param("id").filter(|i| !i.is_empty()) {
                None => error(400, "id is required"),
                Some(id) => match self.get(&id) {
                    Some(item) => Reply::Json(200, item),
                    None => error(404, "no work item by that id"),
                },
            },
            ("GET", "/api/work/export") => match param("id").filter(|i| !i.is_empty()) {
                None => error(400, "id is required"),
                Some(id) => match self.get(&id) {
                    Some(item) => Reply::Markdown(export_markdown(&item)),
                    None => error(404, "no work item by that id"),
                },
            },
            ("POST", "/api/work/note") => {
                let body = record();
                let is_run = caller.is_some_and(|c| c.kind == canopy_auth::rights::CallerKind::Run);
                let own = if is_run {
                    let run = caller.and_then(|c| c.run.clone()).unwrap_or_default();
                    self.deps.run_item.as_ref().and_then(|f| f(&run))
                } else {
                    None
                };
                if is_run {
                    let Some(own) = &own else {
                        return Some(error(
                            403,
                            "this run has no work item; only a run on a branch has one",
                        ));
                    };
                    if let Some(named) = body.as_ref().and_then(|b| b.get("id"))
                        && named.as_str() != Some(own.as_str())
                    {
                        return Some(error(403, "a run's token notes on its own work item alone"));
                    }
                }
                let id = own.or_else(|| {
                    body.as_ref()
                        .and_then(|b| b.get("id"))
                        .and_then(Value::as_str)
                        .map(String::from)
                });
                let text = body
                    .as_ref()
                    .and_then(|b| b.get("text"))
                    .and_then(Value::as_str);
                let (Some(id), Some(text)) = (id, text) else {
                    return Some(error(400, "id and text are required"));
                };
                let Some(item) = self.get(&id) else {
                    return Some(error(404, "no work item by that id"));
                };
                let id = field(&item, "id");
                self.note(&id, text, &label);
                Reply::Json(200, self.get(&id).unwrap_or(item))
            }
            ("POST", "/api/work/close") => {
                let body = record();
                let state = body
                    .as_ref()
                    .and_then(|b| b.get("state"))
                    .and_then(Value::as_str);
                let Some(state @ ("landed" | "dropped")) = state else {
                    return Some(error(400, "state must be landed or dropped"));
                };
                let id = body
                    .as_ref()
                    .and_then(|b| b.get("id"))
                    .and_then(Value::as_str)
                    .filter(|i| !i.is_empty());
                let Some(id) = id else {
                    return Some(error(400, "id is required"));
                };
                let Some(item) = self.get(id) else {
                    return Some(error(404, "no work item by that id"));
                };
                if (self.deps.facts)(&item).active {
                    return Some(error(409, "a run on it is still going"));
                }
                let given = body
                    .as_ref()
                    .and_then(|b| b.get("reason"))
                    .and_then(Value::as_str)
                    .map(|r| canopy_core::pathx::js_trim(r).to_string())
                    .unwrap_or_default();
                let line = if given.is_empty() {
                    format!("closed by hand as {state}")
                } else {
                    format!("closed by hand as {state}: {given}")
                };
                let id = field(&item, "id");
                let reason = if given.is_empty() {
                    line.clone()
                } else {
                    given
                };
                self.close_with_reason(&id, state, &line, &reason, &label);
                Reply::Json(200, self.get(&id).unwrap_or(item))
            }
            _ => error(404, "not found"),
        })
    }
}

/// The `work` frame as the event stream sends it.
pub fn frame_text(v: &Value) -> String {
    jsjson::to_js(v).to_string()
}

/// `/api/work` and under it: the hub's answers while it keeps the records;
/// otherwise `GET /api/work` is `work_reads.rs`'s read of the ledger on
/// disk, and the rest answer 503.
pub async fn route(
    axum::extract::State(s): axum::extract::State<Arc<crate::app::AppState>>,
    caller: Option<axum::Extension<crate::gate::GateCaller>>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    body: axum::body::Bytes,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    if !s.branches.work.keeping() {
        if method == axum::http::Method::GET && uri.path() == "/api/work" {
            return crate::work_reads::work(axum::extract::State(s), method, uri).await;
        }
        return crate::routes::cannot_answer(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            &method,
            &uri,
            "this server does not keep the work ledger",
        );
    }
    let caller = crate::runs::caller_of(&caller);
    let reply = s.branches.work.handle(
        method.as_str(),
        uri.path(),
        uri.query().unwrap_or(""),
        &body,
        caller.as_ref(),
    );
    match reply {
        Some(Reply::Json(status, v)) => (
            axum::http::StatusCode::from_u16(status)
                .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR),
            axum::Json(jsjson::to_js(&v)),
        )
            .into_response(),
        Some(Reply::Markdown(text)) => (
            [(
                axum::http::header::CONTENT_TYPE,
                "text/markdown; charset=utf-8",
            )],
            text,
        )
            .into_response(),
        None => crate::routes::plain_not_found().await,
    }
}

#[cfg(test)]
mod tests;
