//! The trigger engine's server half (`src/server/triggers.ts`): the hooks
//! Sentry, Linear, GitHub and Forgejo post to, the poll that reads a GitHub
//! or Forgejo repo's labelled issues, the schedule clock, the event records,
//! the queue waiting for a branch run slot, the daily line, and the event's
//! state as its run, flow, PR and landing move. The model is canopy-core's
//! `trigger.rs`; the notes' reminders ride the same tick (`remind`).
//!
//! The rules are `<config dir>/triggers.json`, written by hand and read
//! again before each use. The events are `<config dir>/triggers/events.json`,
//! written only while this server holds the flows lock (`adopt`), through a
//! temp file (`events.json.tmp-<pid>-<8 hex>`) and a rename, as
//! `JSON.stringify({events}, null, 2)` with no newline after; the daily line
//! is `triggers/digest.json`, written the same way. Every change sends every
//! stream `{"type":"triggers","events":[...],"digest"?}`. A server without
//! the lock answers a hook 503 and polls nothing.
//!
//! Work this port does not hold goes through two traits of this module, so
//! the next wave wires them:
//!
//! - `TriggerWork` starts, resumes and stops an event's branch run or flow
//!   (`start`, `resume`, `stopRun`, `stopFlow`, `runKnown`, `flowKnown`,
//!   `followUp` in the TypeScript's deps), the runs and flows agents' part.
//!   canopy-server hands in `UnwiredWork`: a start answers `StartOutcome::Waits`,
//!   which leaves the event as the engine recorded it, queued, so the firing
//!   waits for the runner; a resume or a follow-up answers 501; a stop is
//!   refused as "unknown run: <id>" or "unknown flow: <id>", since no run or
//!   flow is held here, as the Bun server's runner refuses one it does not
//!   hold after a restart, and `stopEvent` answers that 500 as `handle`
//!   does; a flow counts as known while its record is on disk, as the Bun
//!   server takes those back.
//! - `TriggerOutside` reads and writes the outside services: the issue list
//!   and read for a poll or a hook (gh and Forgejo's API, in index.ts), the
//!   writes back (a comment, a close, Sentry's resolve, Linear's comment,
//!   done and agent session), the Linear app's token and install, the
//!   ranger's DM, the health checks a poll reports to and the work ledger.
//!   canopy-server hands in `UnwiredOutside`: a call that would reach a service
//!   fails with "... is not in the Rust port yet", the health reports and
//!   the ledger's notes go nowhere (neither is ported), and the ranger's DM
//!   is not sent.
//!
//! How each route goes:
//!
//! - `GET /api/triggers` answers in full, but 501 while the firing waits on
//!   the runner (an event is queued that the Bun server would have tried to
//!   start), while flow records are on disk that the Bun server would take
//!   back and follow, while `triggers.json` is not JSON (JavaScriptCore's
//!   words are not copied), and while a rule's problem is a modes file that
//!   is not JSON (the same).
//! - `POST /api/triggers/fire`, `/retry`, `/stop`, `DELETE
//!   /api/triggers/events` and the hooks answer what the engine did: a
//!   delivery that reaches a start records its event and answers `queued`,
//!   which it is here.
//! - `POST /api/triggers/poll` answers 501 once a poll would list a repo's
//!   issues; its refusals before that are the Bun server's. The tick's
//!   polls mark the rule polled and report that the listing is not here.
//! - `POST /api/triggers/resume` answers its refusals, then 501 from
//!   `TriggerWork`.
//! - A Linear agent session's hook answers its skips and refusals, then 501:
//!   the session hears canopy through Linear's API.
//! - `GET /api/linear/install` and `/callback` answer as the Bun server
//!   does, up to the code trade, which reaches Linear and fails here.

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use canopy_core::cron::{next_fire_in, parse_cron};
use canopy_core::digest::{DIGEST_CRON, digest_ids, digest_line_in, ranger_digest};
use canopy_core::flowmodes::MODES_NOT_JSON;
use canopy_core::js::{num, pretty, truthy};
use canopy_core::jsjson;
use canopy_core::pathx::{join, js_trim};
use canopy_core::trigger::{
    self as model, AgentActivity, AgentDelivery, Incoming, POLL_ISSUES, SKIPS_KEPT, ScheduleClock,
    ScheduleSkip, TRIGGERS_NOT_JSON, TriggerRule, activity_for, after_restart, any_event,
    carried_event, due_rules, event_live, fire_minute, from_flow, from_landing, from_pr, from_run,
    ignore_reason, issue_note_for, known_event, last_fire, linear_fresh, linear_install_url,
    new_event, next_fire_of, other_workspace, parse_agent_event, parse_forgejo_issue,
    parse_github_issue, parse_linear, parse_rules, parse_sentry, prune_events, resumable,
    retryable, sample_incoming, schedule_busy, schedule_event, schedule_key, schedule_repos,
    service_name, stalled_event, waits_for_capacity,
};
use canopy_core::types::{Repo, ScanResult, now_ms};
use jiff::tz::TimeZone;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::{RwLock, broadcast, mpsc, oneshot};

use crate::app::AppState;

/// `TICK_EVERY`: how often the queue is tried again, the rules' polls and
/// schedules are checked against their cron lines, and the notes'
/// reminders are delivered
pub const TICK_EVERY: Duration = Duration::from_millis(30_000);
/// `MAX_BODY`: the largest hook body read
pub const MAX_BODY: usize = 1024 * 1024;
/// `INSTALL_FOR`: how long an install link's state is good for
pub const INSTALL_FOR: f64 = 10.0 * 60.0 * 1000.0;

/// A boxed future, for the traits' methods.
pub type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// `TriggerError`: a refusal with its status (409 unless named). A read
/// that failed (`ReadFailed`) is a 502.
#[derive(Debug, Clone, PartialEq)]
pub struct TriggerError {
    pub status: u16,
    pub message: String,
}

impl TriggerError {
    pub fn new(message: impl Into<String>) -> TriggerError {
        TriggerError::with(409, message)
    }

    pub fn with(status: u16, message: impl Into<String>) -> TriggerError {
        TriggerError {
            status,
            message: message.into(),
        }
    }
}

const NOT_KEEPING: &str = "this backend does not hold the flows lock, so it starts no trigger";

/// What starting an event's work came to (`StartOutcome`), and `Waits`, the
/// port's own: no runner here, so the event stays as recorded.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(not(test), allow(dead_code))]
pub enum StartOutcome {
    Run(Value),
    Flow(Value),
    Busy(String),
    Waits,
}

/// What a resume came to: a run, or the flow picked up.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(not(test), allow(dead_code))]
pub enum Resumed {
    Run(Value),
    Flow(Value),
}

/// Whether a start still counts: the hub still holds the lock and the
/// event is still the one started.
pub type Valid = Arc<dyn Fn() -> bool + Send + Sync>;

/// The runs and flows behind events (`start`, `resume`, `stopRun`,
/// `stopFlow`, `runKnown`, `flowKnown`, `followUp`).
pub trait TriggerWork: Send + Sync {
    fn start(
        &self,
        event: Value,
        repo: Repo,
        valid: Valid,
        priority: Option<String>,
    ) -> BoxFut<Result<StartOutcome, TriggerError>>;
    fn resume(
        &self,
        event: Value,
        priority: Option<String>,
    ) -> BoxFut<Result<Resumed, TriggerError>>;
    /// stops a run by id; the runner refuses one it does not hold
    /// ("unknown run: <id>")
    fn stop_run(&self, id: &str) -> Result<(), String>;
    fn run_known(&self, id: &str) -> bool;
    /// whether a flow can be stopped at all (`deps.stopFlow` is set)
    fn stops_flows(&self) -> bool;
    /// stops a flow by id; the flows refuse one they do not hold
    /// ("unknown flow: <id>")
    fn stop_flow(&self, id: &str) -> Result<(), String>;
    fn flow_known(&self, id: &str) -> bool;
    /// None when this backend cannot carry an event on
    fn follow_up(&self, event: Value, text: String) -> Option<BoxFut<Result<Value, TriggerError>>>;
    /// whether a start reaches a runner; a start that only waits does not
    fn wired(&self) -> bool {
        true
    }
}

/// A write on a GitHub or Forgejo issue (`IssueWrite`).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(not(test), allow(dead_code))]
pub enum IssueWrite {
    Comment(String),
    Close(Option<String>),
}

/// What a Linear agent session is told (`AgentSay`).
#[derive(Debug, Clone, PartialEq)]
pub enum AgentSay {
    Activity(AgentActivity),
    Links(Vec<(String, String)>),
}

/// A health check's result for a rule's poll.
#[derive(Debug, Clone, PartialEq)]
pub enum Probe {
    Pass,
    Fail(String),
}

/// A Linear call that failed, with Linear's status when it answered.
#[derive(Debug, Clone, PartialEq)]
pub struct OutsideError {
    pub status: Option<u16>,
    pub message: String,
}

impl From<String> for OutsideError {
    fn from(message: String) -> Self {
        OutsideError {
            status: None,
            message,
        }
    }
}

/// A Linear app's install, as Linear answers the code trade.
#[derive(Debug, Clone, PartialEq)]
pub struct LinearInstall {
    pub organization_id: String,
    pub organization_name: String,
    pub app_name: String,
}

/// The outside services and the pieces this port does not hold.
#[cfg_attr(not(test), allow(dead_code))]
pub trait TriggerOutside: Send + Sync {
    /// whether a poll's listing reaches a service
    fn lists(&self) -> bool;
    /// whether a Linear agent session can be answered
    fn answers_sessions(&self) -> bool;
    fn list_issues(&self, rule: TriggerRule, repo: Repo) -> BoxFut<Result<Vec<Incoming>, String>>;
    fn read_issue(
        &self,
        rule: TriggerRule,
        repo: Repo,
        inc: Incoming,
    ) -> BoxFut<Result<Incoming, String>>;
    fn write_issue(
        &self,
        rule: TriggerRule,
        repo: Repo,
        event: Value,
        write: IssueWrite,
    ) -> BoxFut<Result<(), String>>;
    fn missing_from(&self, repo: Repo, target: String, head: String) -> BoxFut<Option<String>>;
    /// Sentry's resolve or Linear's move to done
    fn resolve(&self, rule: TriggerRule, event: Value, token: String)
    -> BoxFut<Result<(), String>>;
    /// Linear's comment with the PR's link
    fn link(&self, rule: TriggerRule, event: Value, token: String) -> BoxFut<Result<(), String>>;
    /// Linear's comment on a run that ended without a PR
    fn note(
        &self,
        rule: TriggerRule,
        event: Value,
        token: String,
        body: String,
    ) -> BoxFut<Result<(), String>>;
    fn agent(
        &self,
        rule: TriggerRule,
        token: String,
        session: String,
        say: AgentSay,
    ) -> BoxFut<Result<(), OutsideError>>;
    fn app_token(&self, rule: TriggerRule, secret: String) -> BoxFut<Result<String, String>>;
    fn forget_app_token(&self, rule: &TriggerRule);
    fn install(
        &self,
        rule: TriggerRule,
        secret: String,
        code: String,
        redirect: String,
    ) -> BoxFut<Result<LinearInstall, String>>;
    /// None when no ranger is wired: the DM is not sent
    fn tell_ranger(&self, text: String) -> Option<BoxFut<Result<bool, String>>>;
    fn report_poll(&self, rule: &str, result: Probe);
    fn rules_changed(&self, names: &[String]);
    fn work_note(&self, id: &str, text: &str);
    fn work_link(&self, id: &str, event: &str);
}

/// The scan the rules read repos from.
pub trait TriggerTree: Send + Sync {
    /// a rule's repo, by id or absolute path
    fn repo(&self, r: String) -> BoxFut<Option<Repo>>;
    /// local, non-seed repos a wildcard schedule can use
    fn repos(&self) -> BoxFut<Vec<Repo>>;
    /// why a rule's workflow cannot run as a trigger, or None
    fn workflow_problem(&self, name: String, repo: Repo) -> BoxFut<Option<String>>;
}

/// The notes' reminders, delivered on the tick.
pub type RemindFn = Arc<dyn Fn(f64) -> BoxFut<Result<(), String>> + Send + Sync>;

/// What the hub is built on (`TriggerDeps`).
pub struct TriggerDeps {
    pub tree: Arc<dyn TriggerTree>,
    pub work: Arc<dyn TriggerWork>,
    pub outside: Arc<dyn TriggerOutside>,
    pub events: broadcast::Sender<String>,
    /// the `CANOPY_TRIGGER_` variables taken at start
    pub env: HashMap<String, String>,
    /// canopy's public address (`CANOPY_PUBLIC_ORIGIN`)
    pub origin: Option<String>,
    pub remind: Option<RemindFn>,
    pub file: String,
    pub dir: String,
    pub now: Arc<dyn Fn() -> f64 + Send + Sync>,
    pub tz: TimeZone,
    pub digest_cron: String,
}

/// A chain of jobs run one after another (the TypeScript's promise chains):
/// a push is queued at once, in order, and `idle` waits for every job
/// queued before it.
struct Chain {
    tx: mpsc::UnboundedSender<BoxFut<()>>,
}

impl Chain {
    fn new() -> Chain {
        let (tx, mut rx) = mpsc::unbounded_channel::<BoxFut<()>>();
        tokio::spawn(async move {
            while let Some(job) = rx.recv().await {
                job.await;
                // whoever waited on that job goes on before the next one
                // starts, as a promise's continuation runs before the
                // chain's next link
                tokio::task::yield_now().await;
            }
        });
        Chain { tx }
    }

    fn push(&self, job: impl Future<Output = ()> + Send + 'static) {
        let _ = self.tx.send(Box::pin(job));
    }

    /// Queues `job` now and hands back where its answer comes: the job is in
    /// line from this call on, as a call into a promise chain is.
    fn enqueue<T: Send + 'static>(
        &self,
        job: impl Future<Output = T> + Send + 'static,
    ) -> oneshot::Receiver<T> {
        let (tx, rx) = oneshot::channel();
        self.push(async move {
            let _ = tx.send(job.await);
        });
        rx
    }

    async fn run<T: Send + 'static>(
        &self,
        job: impl Future<Output = T> + Send + 'static,
    ) -> Option<T> {
        self.enqueue(job).await.ok()
    }

    async fn idle(&self) {
        self.run(async {}).await;
    }
}

/// What a delivery became (`Delivery`); a hook's skip is answered on its
/// own, since `deliver` never makes one.
#[derive(Debug, Clone, PartialEq)]
pub enum Delivery {
    Started(Value),
    Queued(Value),
    Ignored(Value),
    Duplicate(Value),
    Fired {
        events: Vec<Value>,
        skipped: Vec<ScheduleSkip>,
    },
}

impl Delivery {
    fn kind(&self) -> &'static str {
        match self {
            Delivery::Started(_) => "started",
            Delivery::Queued(_) => "queued",
            Delivery::Ignored(_) => "ignored",
            Delivery::Duplicate(_) => "duplicate",
            Delivery::Fired { .. } => "fired",
        }
    }

    fn event(&self) -> Option<&Value> {
        match self {
            Delivery::Started(e)
            | Delivery::Queued(e)
            | Delivery::Ignored(e)
            | Delivery::Duplicate(e) => Some(e),
            _ => None,
        }
    }

    /// The delivery as the routes answer it in full.
    pub fn to_json(&self) -> Value {
        match self {
            Delivery::Fired { events, skipped } => json!({
                "kind": "fired",
                "events": events,
                "skipped": skipped.iter().map(ScheduleSkip::to_json).collect::<Vec<_>>(),
            }),
            d => json!({ "kind": d.kind(), "event": d.event() }),
        }
    }

    /// As a hook answers it: the event by id.
    fn to_hook_json(&self, unread: Option<&str>) -> Value {
        let mut m = Map::new();
        m.insert("kind".into(), json!(self.kind()));
        m.insert(
            "event".into(),
            self.event()
                .and_then(|e| e.get("id"))
                .cloned()
                .unwrap_or(Value::Null),
        );
        if let Some(u) = unread {
            m.insert("unread".into(), json!(u));
        }
        Value::Object(m)
    }
}

#[derive(Debug, Clone)]
struct Install {
    rule: String,
    redirect: String,
    at: f64,
}

/// The hub's state, behind one lock.
#[derive(Default)]
struct HubState {
    rules: Vec<TriggerRule>,
    problems: Vec<String>,
    last_names: Option<String>,
    /// by id, in the order the TypeScript's Map holds them
    events: Vec<(String, Value)>,
    keeping: bool,
    epoch: u64,
    installs: Vec<(String, Install)>,
    since: f64,
    marks: HashMap<String, f64>,
    skips: HashMap<String, Vec<ScheduleSkip>>,
    polling: HashSet<String>,
    polled: HashMap<String, f64>,
    started: f64,
    digest: Option<Value>,
    digested: Option<f64>,
}

impl HubState {
    fn get(&self, id: &str) -> Option<&Value> {
        self.events.iter().find(|(k, _)| k == id).map(|(_, e)| e)
    }

    fn put(&mut self, e: Value) {
        let id = model::s(&e, "id").unwrap_or("").to_string();
        match self.events.iter_mut().find(|(k, _)| *k == id) {
            Some(slot) => slot.1 = e,
            None => self.events.push((id, e)),
        }
    }

    fn list(&self) -> Vec<Value> {
        let mut out: Vec<Value> = self.events.iter().map(|(_, e)| e.clone()).collect();
        let last = |e: &Value| model::n(e, "lastAt").unwrap_or(f64::NAN);
        out.sort_by(|a, b| canopy_core::js::sort_order(last(b) - last(a)));
        out
    }

    fn owns(&self, epoch: u64) -> bool {
        self.keeping && self.epoch == epoch
    }

    fn rule(&self, name: &str) -> Option<TriggerRule> {
        self.rules.iter().find(|r| r.name == name).cloned()
    }
}

/// The trigger hub (`TriggerHub`).
pub struct Triggers {
    deps: TriggerDeps,
    st: Mutex<HubState>,
    serial: Chain,
    writing: Chain,
    telling: Chain,
    /// held by the pump's pass going, which a second caller waits out
    pumping: Arc<tokio::sync::Mutex<()>>,
    /// passes `pump_later` started that have not ended
    pending: std::sync::atomic::AtomicUsize,
    me: Weak<Triggers>,
    /// a hook each `load_rules` waits on first, for the tests that stand in
    /// for the TypeScript's own `h.loadRules = ...`
    #[cfg(test)]
    load_hook: Mutex<Option<RemindFn>>,
}

fn err_text(e: &str) -> String {
    e.to_string()
}

fn issues_source(source: &str) -> bool {
    source == "github" || source == "forgejo"
}

/// `{...e, k: v}` for each pair, and `delete e[k]` for each name after.
fn with(e: &Value, set: &[(&str, Value)], drop: &[&str]) -> Value {
    let mut m = e.as_object().cloned().unwrap_or_default();
    for (k, v) in set {
        m.insert((*k).into(), v.clone());
    }
    for k in drop {
        m.shift_remove(*k);
    }
    Value::Object(m)
}

/// A future that is done at once.
fn fut_unit() -> BoxFut<()> {
    Box::pin(async {})
}

/// `JSON.stringify(a) === JSON.stringify(b)`: key order counts.
fn same_text(a: &Value, b: &Value) -> bool {
    serde_json::to_string(a).ok() == serde_json::to_string(b).ok()
}

fn id_of(e: &Value) -> String {
    model::s(e, "id").unwrap_or("").to_string()
}

/// A file written whole through a temp file beside it and a rename.
fn write_through(dir: &str, path: &str, data: &str) -> Result<(), String> {
    use rand::Rng as _;
    std::fs::create_dir_all(dir).map_err(|e| canopy_core::fserr::bun_message(&e, "mkdir", dir))?;
    let tmp = format!(
        "{path}.tmp-{}-{:08x}",
        std::process::id(),
        rand::rng().next_u32()
    );
    let r = std::fs::write(&tmp, data)
        .map_err(|e| canopy_core::fserr::bun_message(&e, "open", &tmp))
        .and_then(|()| {
            std::fs::rename(&tmp, path)
                .map_err(|e| canopy_core::fserr::bun_rename_message(&e, &tmp, path))
        });
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// `JSON.parse` of a file the hub reads back, numbers as JavaScript keeps
/// them; None when it is not there or not JSON.
fn read_json(path: &str) -> Option<Value> {
    let text = jsjson::read_text(path).ok()?;
    jsjson::parse(&text)
        .ok()
        .flatten()
        .map(|v| jsjson::to_js(&v))
}

impl Triggers {
    pub fn new(deps: TriggerDeps) -> Arc<Triggers> {
        let started = (deps.now)();
        Arc::new_cyclic(|me| Triggers {
            deps,
            st: Mutex::new(HubState {
                started,
                ..Default::default()
            }),
            serial: Chain::new(),
            writing: Chain::new(),
            telling: Chain::new(),
            pumping: Arc::new(tokio::sync::Mutex::new(())),
            pending: std::sync::atomic::AtomicUsize::new(0),
            me: me.clone(),
            #[cfg(test)]
            load_hook: Mutex::new(None),
        })
    }

    fn st(&self) -> std::sync::MutexGuard<'_, HubState> {
        self.st
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn arc(&self) -> Option<Arc<Triggers>> {
        self.me.upgrade()
    }

    fn now(&self) -> f64 {
        (self.deps.now)()
    }

    fn env(&self, name: &str) -> Option<String> {
        self.deps
            .env
            .get(name)
            .map(|v| js_trim(v).to_string())
            .filter(|v| !v.is_empty())
    }

    pub fn keeping(&self) -> bool {
        self.st().keeping
    }

    fn epoch(&self) -> u64 {
        self.st().epoch
    }

    fn owns(&self, epoch: u64) -> bool {
        self.st().owns(epoch)
    }

    pub fn list(&self) -> Vec<Value> {
        self.st().list()
    }

    pub fn get(&self, id: &str) -> Option<Value> {
        self.st().get(id).cloned()
    }

    fn rule(&self, name: &str) -> Option<TriggerRule> {
        self.st().rule(name)
    }

    /// Resolves once every change asked for so far is done and on disk.
    pub async fn idle(&self) {
        while self.pending.load(std::sync::atomic::Ordering::SeqCst) > 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        drop(self.pumping.lock().await);
        self.serial.idle().await;
        self.telling.idle().await;
        self.writing.idle().await;
    }

    /* ---------- rules ---------- */

    /// `loadRules()`: reads `triggers.json` again.
    pub async fn load_rules(&self) {
        #[cfg(test)]
        {
            let hook = self
                .load_hook
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if let Some(hook) = hook {
                let _ = hook(0.0).await;
            }
        }
        let file = self.deps.file.clone();
        let text = tokio::task::spawn_blocking(move || jsjson::read_text(&file).ok())
            .await
            .ok()
            .flatten();
        let (rules, problems) = parse_rules(text.as_deref());
        let names: Vec<String> = rules.iter().map(|r| r.name.clone()).collect();
        let mut sorted = names.clone();
        sorted.sort_by(|a, b| canopy_core::pathx::js_cmp(a, b));
        let sorted = sorted.join("\n");
        let changed = {
            let mut st = self.st();
            st.rules = rules;
            st.problems = problems;
            let changed = st.last_names.as_deref() != Some(sorted.as_str());
            if changed {
                st.last_names = Some(sorted);
            }
            changed
        };
        if changed {
            self.deps.outside.rules_changed(&names);
        }
    }

    /// When a rule's poll next fires: the first time its cron allows after
    /// its last poll began, or after this hub began keeping.
    fn next_poll(&self, rule: &TriggerRule) -> Option<f64> {
        let cron = parse_cron(rule.poll.as_deref()?).ok()?;
        let from = {
            let st = self.st();
            st.polled.get(&rule.name).copied().unwrap_or(st.started)
        };
        next_fire_in(&cron, from, &self.deps.tz)
    }

    /// `info()`: `GET /api/triggers`.
    pub async fn info(&self) -> Value {
        self.load_rules().await;
        let (rules, problems) = {
            let st = self.st();
            (st.rules.clone(), st.problems.clone())
        };
        let local = self.deps.tree.repos().await;
        let mut out = vec![];
        for r in &rules {
            let wildcard = r.source == "schedule" && r.repo == "*";
            let repos = if wildcard {
                schedule_repos(r, &local)
            } else {
                self.deps
                    .tree
                    .repo(r.repo.clone())
                    .await
                    .into_iter()
                    .collect()
            };
            let mut problem = None;
            for repo in repos.iter() {
                problem = self
                    .deps
                    .tree
                    .workflow_problem(r.workflow.clone(), repo.clone())
                    .await;
                if problem.is_some() {
                    break;
                }
            }
            if repos.is_empty() && r.repo != "*" {
                problem = Some(format!("no repo {} in the tree", r.repo));
            }
            if wildcard && local.is_empty() {
                problem = Some("no local repo for a schedule rule on \"*\"".into());
            }
            let next = self.next_poll(r);
            let now = self.now();
            let (last, mark, skips) = {
                let st = self.st();
                let events = st.list();
                (
                    (r.source == "schedule")
                        .then(|| last_fire(&r.name, &events))
                        .flatten(),
                    st.marks.get(&r.name).copied(),
                    st.skips.get(&r.name).cloned().unwrap_or_default(),
                )
            };
            let anchor = last.unwrap_or(now).max(mark.or(last).unwrap_or(now));
            let scheduled = if r.source == "schedule" {
                next_fire_of(r, anchor, &self.deps.tz)
            } else {
                None
            };
            let mut m = r.to_json();
            if r.source != "schedule" {
                m.insert(
                    "hook".into(),
                    json!(format!("/api/hooks/{}/{}", r.source, r.name)),
                );
            }
            let set = |env: &Option<String>| env.as_ref().is_some_and(|e| self.env(e).is_some());
            m.insert(
                "secretSet".into(),
                json!(if r.secret_env.is_some() {
                    set(&r.secret_env)
                } else {
                    r.source == "schedule"
                }),
            );
            m.insert("tokenSet".into(), json!(set(&r.token_env)));
            m.insert("agentSet".into(), json!(set(&r.client_secret_env)));
            if r.client_id.is_some() {
                let q: String = url_encode(&r.name);
                m.insert(
                    "install".into(),
                    json!(format!("/api/linear/install?rule={q}")),
                );
            }
            if let Some(p) = problem {
                m.insert("problem".into(), json!(p));
            }
            if let Some(n) = next {
                m.insert("nextFire".into(), num(n));
            }
            if r.source == "schedule" {
                if let Some(n) = scheduled {
                    m.insert("next".into(), num(n));
                }
                if let Some(l) = last {
                    m.insert("lastFire".into(), num(l));
                }
                m.insert(
                    "skips".into(),
                    json!(skips.iter().map(ScheduleSkip::to_json).collect::<Vec<_>>()),
                );
            }
            out.push(Value::Object(m));
        }
        let st = self.st();
        let mut info = Map::new();
        info.insert("rules".into(), json!(out));
        info.insert("problems".into(), json!(problems));
        info.insert("events".into(), json!(st.list()));
        info.insert("keeping".into(), json!(st.keeping));
        if let Some(d) = &st.digest {
            info.insert("digest".into(), d.clone());
        }
        Value::Object(info)
    }

    /// Whether `info()` would not be the Bun server's answer on this
    /// config dir (the module header says when).
    pub async fn info_unheld(&self, info: &Value, config_dir: &str) -> bool {
        let waits = !self.deps_wired()
            && info["events"]
                .as_array()
                .is_some_and(|l| l.iter().any(|e| model::s(e, "status") == Some("queued")));
        let flows = !self.deps_wired()
            && self.keeping()
            && crate::routes::has_json(&join(config_dir, "flows"));
        let unworded = info["problems"]
            .as_array()
            .is_some_and(|l| l.iter().any(|p| p.as_str() == Some(TRIGGERS_NOT_JSON)))
            || info["rules"].as_array().is_some_and(|l| {
                l.iter()
                    .any(|r| model::s(r, "problem").is_some_and(|p| p.starts_with(MODES_NOT_JSON)))
            });
        waits || flows || unworded
    }

    fn deps_wired(&self) -> bool {
        self.deps.work.wired()
    }

    /* ---------- records ---------- */

    fn publish(&self) {
        let (events, digest) = {
            let st = self.st();
            (st.list(), st.digest.clone())
        };
        let mut frame = Map::new();
        frame.insert("type".into(), json!("triggers"));
        frame.insert("events".into(), json!(events));
        if let Some(d) = digest {
            frame.insert("digest".into(), d);
        }
        let _ = self.deps.events.send(Value::Object(frame).to_string());
    }

    /// `set()`: the event kept, written, sent, and what follows from its
    /// move: a note on its work item, its session told, its issue noted.
    fn set(&self, e: Value) {
        let id = id_of(&e);
        let prev = {
            let mut st = self.st();
            let prev = st.get(&id).cloned();
            st.put(e.clone());
            prev
        };
        self.persist();
        self.publish();
        let status = model::s(&e, "status").unwrap_or("");
        let moved = prev.as_ref().and_then(|p| model::s(p, "status")) != Some(status);
        if let Some(work) = model::s(&e, "work").filter(|w| !w.is_empty())
            && moved
            && matches!(status, "no-fix" | "failed" | "stopped")
        {
            let short = e
                .get("short")
                .filter(|v| !v.is_null())
                .or_else(|| e.get("key"));
            let why = e
                .get("reason")
                .filter(|v| truthy(Some(v)))
                .map(|r| format!(": {}", canopy_core::js::template(Some(r))))
                .unwrap_or_default();
            self.deps.outside.work_note(
                work,
                &format!(
                    "trigger event {} {status}{why}",
                    canopy_core::js::template(short)
                ),
            );
        }
        if let Some(activity) = activity_for(prev.as_ref(), &e)
            && let Some(session) = model::s(&e, "session").filter(|x| !x.is_empty())
        {
            self.tell(
                model::s(&e, "rule").unwrap_or(""),
                session,
                AgentSay::Activity(activity),
            );
        }
        if let Some(note) = issue_note_for(prev.as_ref(), &e, self.deps.origin.as_deref()) {
            self.note_issue(&id, note);
        }
    }

    /// `persist()`: the events written, newest first and pruned, by the
    /// lock holder alone.
    fn persist(&self) {
        let data = {
            let mut st = self.st();
            if !st.keeping {
                return;
            }
            let kept = prune_events(&st.list());
            if kept.len() != st.events.len() {
                st.events = kept.iter().map(|e| (id_of(e), e.clone())).collect();
            }
            pretty(&json!({ "events": kept }))
        };
        let dir = self.deps.dir.clone();
        let path = join(&dir, "events.json");
        self.writing.push(async move {
            let r = tokio::task::spawn_blocking(move || write_through(&dir, &path, &data)).await;
            if let Ok(Err(e)) = r {
                eprintln!("triggers: {e}");
            }
        });
    }

    /// `adopt()`: takes the events the last server left, as the holder of
    /// the flows lock: a run a restart took reads as stopped, and the queue
    /// goes on.
    pub async fn adopt(&self) {
        let epoch = {
            let mut st = self.st();
            st.epoch += 1;
            st.keeping = true;
            st.started = (self.deps.now)();
            st.since = st.started;
            st.epoch
        };
        self.load_rules().await;
        if !self.owns(epoch) {
            return;
        }
        let path = join(&self.deps.dir, "events.json");
        let read = tokio::task::spawn_blocking(move || read_json(&path))
            .await
            .ok()
            .flatten();
        let list = read
            .as_ref()
            .and_then(|v| v.as_object())
            .and_then(|o| o.get("events"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let work = self.deps.work.clone();
        for e in list {
            let whole = e.is_object()
                && e.get("id").is_some_and(Value::is_string)
                && e.get("key").is_some_and(Value::is_string)
                && e.get("status").is_some_and(Value::is_string);
            if !whole {
                continue;
            }
            let run_known = |id: &str| work.run_known(id);
            let flow_known = |id: &str| work.flow_known(id);
            let ev = after_restart(&e, &run_known, &flow_known).unwrap_or(e);
            let mut st = self.st();
            if st.owns(epoch) {
                st.put(ev);
            }
        }
        if !self.owns(epoch) {
            return;
        }
        self.read_digest().await;
        if !self.owns(epoch) {
            return;
        }
        self.persist();
        self.publish();
        self.pump_later();
    }

    /// `detach()`: lets go of the records, as a server stopping does.
    pub fn detach(&self) {
        let mut st = self.st();
        st.keeping = false;
        st.epoch += 1;
    }

    /// `tick()`: the queued events tried again, every rule whose poll has
    /// come due polled, the daily line, and the notes' reminders.
    pub async fn tick(&self) {
        self.pump().await;
        if !self.keeping() {
            return;
        }
        self.load_rules().await;
        let now = self.now();
        let rules = self.st().rules.clone();
        let due: Vec<String> = rules
            .iter()
            .filter(|r| self.next_poll(r).is_some_and(|n| n <= now))
            .map(|r| r.name.clone())
            .collect();
        let polls = due.iter().map(|name| self.poll(name));
        for r in futures_util::future::join_all(polls).await {
            // a poll this port cannot list says so on health, not each tick here
            if let Err(e) = r
                && e.status != 501
            {
                eprintln!("triggers: {}", e.message);
            }
        }
        self.digest_if_due().await;
        if let Some(remind) = &self.deps.remind
            && let Err(e) = remind(now).await
        {
            eprintln!("triggers: the notes' reminders: {e}");
        }
    }

    /* ---------- the daily line ---------- */

    async fn digest_if_due(&self) {
        if !self.keeping() {
            return;
        }
        let Ok(cron) = parse_cron(&self.deps.digest_cron) else {
            return;
        };
        let now = self.now();
        let from = {
            let st = self.st();
            st.digested.unwrap_or(st.started)
        };
        match next_fire_in(&cron, from, &self.deps.tz) {
            Some(next) if next <= now => {}
            _ => return,
        }
        let (events, text) = {
            let mut st = self.st();
            st.digested = Some(now);
            let events = st.list();
            let text = digest_line_in(&events, now, &self.deps.tz);
            (events, text)
        };
        if let Some(t) = &text {
            self.st().digest =
                Some(json!({ "at": num(now), "text": t, "ids": digest_ids(&events) }));
            self.publish();
        }
        self.save_digest().await;
        let Some(text) = text else {
            return;
        };
        if let Some(dm) = self.deps.outside.tell_ranger(ranger_digest(&text))
            && let Err(e) = dm.await
        {
            // the line is in the inbox either way; a DM that failed is not sent again
            eprintln!("triggers: the digest's DM to the ranger: {e}");
        }
    }

    async fn read_digest(&self) {
        let path = join(&self.deps.dir, "digest.json");
        let Some(v) = tokio::task::spawn_blocking(move || read_json(&path))
            .await
            .ok()
            .flatten()
        else {
            return;
        };
        if !v.is_object() {
            return;
        }
        let mut st = self.st();
        if let Some(d) = v.get("digested").and_then(Value::as_f64) {
            st.digested = Some(d);
        }
        if let Some(d) = v.get("digest").filter(|d| d.is_object())
            && let (Some(at), Some(text)) = (
                d.get("at").filter(|x| x.is_number()),
                d.get("text").filter(|x| x.is_string()),
            )
        {
            let mut out = Map::new();
            out.insert("at".into(), at.clone());
            out.insert("text".into(), text.clone());
            if let Some(ids) = d.get("ids").filter(|ids| {
                ids.as_array()
                    .is_some_and(|a| a.iter().all(Value::is_string))
            }) {
                out.insert("ids".into(), ids.clone());
            }
            st.digest = Some(Value::Object(out));
        }
    }

    async fn save_digest(&self) {
        let data = {
            let st = self.st();
            if !st.keeping {
                return;
            }
            let mut m = Map::new();
            m.insert("digested".into(), st.digested.map_or(Value::Null, num));
            if let Some(d) = &st.digest {
                m.insert("digest".into(), d.clone());
            }
            pretty(&Value::Object(m))
        };
        let dir = self.deps.dir.clone();
        let path = join(&dir, "digest.json");
        if let Ok(Err(e)) =
            tokio::task::spawn_blocking(move || write_through(&dir, &path, &data)).await
        {
            eprintln!("triggers: {e}");
        }
    }

    /* ---------- deliveries ---------- */

    /// `deliver()`: one issue under one rule: dedupe, the rule's filters,
    /// then a run or the queue; queued at the call.
    pub fn deliver(
        &self,
        rule: TriggerRule,
        inc: Incoming,
        source: String,
        session: Option<String>,
    ) -> impl Future<Output = Result<Delivery, TriggerError>> + Send + 'static {
        self.queue(move |me| async move { me.deliver_now(rule, inc, source, session).await })
    }

    async fn deliver_now(
        &self,
        rule: TriggerRule,
        inc: Incoming,
        source: String,
        session: Option<String>,
    ) -> Result<Delivery, TriggerError> {
        if !self.keeping() {
            return Err(TriggerError::with(503, NOT_KEEPING));
        }
        let Some(repo) = self.deps.tree.repo(rule.repo.clone()).await else {
            return Err(TriggerError::with(
                404,
                format!("no repo {} in the tree", rule.repo),
            ));
        };
        let now = self.now();
        let had = known_event(&self.list(), &rule, &inc.key).cloned();
        if let Some(had) = had {
            let count = model::n(&had, "count").unwrap_or(f64::NAN) + 1.0;
            let mut set: Vec<(&str, Value)> = vec![("count", num(count)), ("lastAt", num(now))];
            if let Some(sn) = &session {
                set.push(("session", json!(sn)));
            }
            self.set(with(&had, &set, &[]));
            if let Some(sn) = &session {
                let pr = had
                    .get("pr")
                    .filter(|p| truthy(Some(p)))
                    .map(|p| {
                        format!(
                            " Its pull request is {}.",
                            canopy_core::js::template(p.get("url"))
                        )
                    })
                    .unwrap_or_default();
                let more = if followable(&had) {
                    " Write here to carry it on from where it stopped."
                } else {
                    " Updates come here from now on."
                };
                let body = format!(
                    "canopy already has this issue, and its run reads {}.{pr}{more}",
                    model::s(&had, "status").unwrap_or("")
                );
                self.tell(
                    &rule.name,
                    sn,
                    AgentSay::Activity(AgentActivity::Response(body)),
                );
            }
            let now_event = self.get(&id_of(&had)).unwrap_or(had);
            return Ok(Delivery::Duplicate(now_event));
        }
        let problem = self
            .deps
            .tree
            .workflow_problem(rule.workflow.clone(), repo.clone())
            .await;
        if !self.keeping() {
            return Err(TriggerError::with(503, NOT_KEEPING));
        }
        if let Some(p) = problem {
            return Err(TriggerError::with(400, p));
        }
        let ignored = if source == "manual" {
            None
        } else {
            ignore_reason(&rule, &inc)
        };
        let mut event = new_event(&rule, &inc, &repo.id, &source, now, ignored.as_deref());
        if let Some(sn) = &session {
            event = with(&event, &[("session", json!(sn))], &[]);
        }
        self.set(event.clone());
        if ignored.is_some() {
            return Ok(Delivery::Ignored(event));
        }
        let started = self.begin(event, repo, None).await;
        Ok(if model::s(&started, "status") == Some("queued") {
            Delivery::Queued(started)
        } else {
            Delivery::Started(started)
        })
    }

    /// `begin()`: starts an event's run, or leaves it queued when the
    /// repo's branch slots are full, the governor holds it, or (here) no
    /// runner is wired.
    async fn begin(&self, event: Value, repo: Repo, priority: Option<String>) -> Value {
        let epoch = self.epoch();
        let attached: Arc<Mutex<Option<(bool, String)>>> = Arc::new(Mutex::new(None));
        let me = self.me.clone();
        let id = id_of(&event);
        let original = event.clone();
        let held = attached.clone();
        let valid: Valid = Arc::new(move || {
            let Some(hub) = me.upgrade() else {
                return false;
            };
            let st = hub.st();
            if !st.owns(epoch) {
                return false;
            }
            let current = st.get(&id);
            match &*held
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
            {
                None => {
                    current == Some(&original) && model::s(&original, "status") == Some("queued")
                }
                Some((true, run)) => {
                    current.and_then(|c| model::s(c, "runId")) == Some(run.as_str())
                }
                Some((false, flow)) => {
                    current.and_then(|c| model::s(c, "flowId")) == Some(flow.as_str())
                }
            }
        });
        if !valid() {
            return event;
        }
        let out = self
            .deps
            .work
            .start(event.clone(), repo, valid.clone(), priority)
            .await;
        match out {
            Ok(out) => {
                if !valid() {
                    // a refused stop changes nothing: the TypeScript's catch
                    // returns the event as it is
                    let _ = match &out {
                        StartOutcome::Run(r) => {
                            self.deps.work.stop_run(model::s(r, "id").unwrap_or(""))
                        }
                        StartOutcome::Flow(f) if self.deps.work.stops_flows() => {
                            self.deps.work.stop_flow(model::s(f, "id").unwrap_or(""))
                        }
                        _ => Ok(()),
                    };
                    return event;
                }
                match out {
                    StartOutcome::Waits => event,
                    StartOutcome::Busy(why) => {
                        let queued = with(
                            &event,
                            &[("status", json!("queued")), ("reason", json!(why))],
                            &[],
                        );
                        self.set(queued.clone());
                        queued
                    }
                    StartOutcome::Run(ref thing) | StartOutcome::Flow(ref thing) => {
                        let is_run = matches!(out, StartOutcome::Run(_));
                        let thing_id = model::s(thing, "id").unwrap_or("").to_string();
                        let branch = thing.get("branch").filter(|b| truthy(Some(b)));
                        let work = branch
                            .and_then(|b| b.get("work"))
                            .filter(|w| truthy(Some(w)))
                            .cloned();
                        *attached
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) =
                            Some((is_run, thing_id.clone()));
                        let mut set: Vec<(&str, Value)> = vec![
                            ("status", json!("working")),
                            (if is_run { "runId" } else { "flowId" }, json!(thing_id)),
                        ];
                        if let Some(b) = branch {
                            set.push(("branch", b.get("origin").cloned().unwrap_or(Value::Null)));
                        }
                        if let Some(w) = work {
                            set.push(("work", w));
                        }
                        let next = with(&event, &set, &["reason", "endedAt"]);
                        // a flow's first step can end inside its start: read where it is now
                        let now = if is_run {
                            next
                        } else {
                            from_flow(&next, thing, self.now()).unwrap_or(next)
                        };
                        self.set(now.clone());
                        if let Some(w) = model::s(&now, "work").filter(|w| !w.is_empty()) {
                            self.deps.outside.work_link(w, &id_of(&now));
                        }
                        now
                    }
                }
            }
            Err(e) => {
                if !valid() {
                    return event;
                }
                let failed = with(
                    &event,
                    &[
                        ("status", json!("failed")),
                        ("reason", json!(e.message)),
                        ("endedAt", num(self.now())),
                    ],
                    &[],
                );
                self.set(failed.clone());
                failed
            }
        }
    }

    /* ---------- polls ---------- */

    /// `poll()`: the rule's poll, now; a poll still out is not started again.
    pub async fn poll(&self, name: &str) -> Result<(), TriggerError> {
        {
            let mut st = self.st();
            if !st.keeping || st.polling.contains(name) {
                return Ok(());
            }
            st.polling.insert(name.to_string());
        }
        let r = self.poll_now(name).await;
        self.st().polling.remove(name);
        r
    }

    async fn poll_now(&self, name: &str) -> Result<(), TriggerError> {
        self.load_rules().await;
        let Some(rule) = self.rule(name) else {
            return Err(TriggerError::with(
                404,
                format!("no trigger rule called {name}"),
            ));
        };
        if !issues_source(&rule.source) {
            return Err(TriggerError::with(
                400,
                format!("a {} rule has no issues to poll", rule.source),
            ));
        }
        let now = self.now();
        self.st().polled.insert(name.to_string(), now);
        let Some(repo) = self.deps.tree.repo(rule.repo.clone()).await else {
            self.deps.outside.report_poll(
                name,
                Probe::Fail(format!("no repo {} in the tree", rule.repo)),
            );
            return Ok(());
        };
        if !self.deps.outside.lists() {
            let why = "listing a repo's issues is not in the Rust port yet";
            self.deps.outside.report_poll(name, Probe::Fail(why.into()));
            return Err(TriggerError::with(501, why));
        }
        let listed = match self
            .deps
            .outside
            .list_issues(rule.clone(), repo.clone())
            .await
        {
            Ok(l) => l,
            Err(e) => {
                self.deps
                    .outside
                    .report_poll(name, Probe::Fail(err_text(&e)));
                return Ok(());
            }
        };
        let events = self.list();
        let fresh: Vec<Incoming> = listed
            .into_iter()
            .filter(|inc| any_event(&events, &rule.name, &inc.key).is_none())
            .take(POLL_ISSUES)
            .collect();
        let mut failed = vec![];
        for inc in fresh {
            if let Err(e) = self.take(&rule, &repo, inc).await {
                failed.push(e.message);
            }
        }
        let result = match failed.as_slice() {
            [] => Probe::Pass,
            [one] => Probe::Fail(one.clone()),
            [first, rest @ ..] => Probe::Fail(format!("{first} (and {} more)", rest.len())),
        };
        self.deps.outside.report_poll(name, result);
        Ok(())
    }

    /// `take()`: one issue from a hook or a poll: a known one bumps its
    /// event; a new one is read in full and delivered.
    async fn take(
        &self,
        rule: &TriggerRule,
        repo: &Repo,
        inc: Incoming,
    ) -> Result<Delivery, TriggerError> {
        if known_event(&self.list(), rule, &inc.key).is_some() {
            return self
                .deliver(rule.clone(), inc, rule.source.clone(), None)
                .await;
        }
        let what = inc
            .short
            .clone()
            .filter(|x| !x.is_empty())
            .unwrap_or_else(|| inc.key.clone());
        let full = self
            .deps
            .outside
            .read_issue(rule.clone(), repo.clone(), inc)
            .await
            .map_err(|e| {
                TriggerError::with(502, format!("cannot read issue {what} in full: {e}"))
            })?;
        self.deliver(rule.clone(), full, rule.source.clone(), None)
            .await
    }

    /// `pump()`: the schedule clock, then the queued pass. Concurrent
    /// callers share one pass. The clock's pass is queued at the call, as
    /// the TypeScript's starts before its first await.
    pub fn pump(&self) -> BoxFut<()> {
        let Ok(guard) = self.pumping.clone().try_lock_owned() else {
            let pumping = self.pumping.clone();
            return Box::pin(async move { drop(pumping.lock().await) });
        };
        let Some(me) = self.arc().filter(|me| me.keeping()) else {
            return fut_unit();
        };
        let epoch = self.epoch();
        let schedules = self.tick_schedules(epoch);
        Box::pin(async move {
            let _guard = guard;
            schedules.await;
            me.queued_pass(epoch).await;
        })
    }

    /// The queued events tried again, oldest first, one at a time.
    async fn queued_pass(&self, epoch: u64) {
        let mut waiting: Vec<Value> = self
            .list()
            .into_iter()
            .filter(|e| model::s(e, "status") == Some("queued"))
            .collect();
        waiting.reverse();
        for e in waiting {
            let Some(me) = self.arc() else {
                return;
            };
            let id = id_of(&e);
            self.serial
                .run(async move {
                    if !me.owns(epoch) {
                        return;
                    }
                    let Some(now) = me
                        .get(&id)
                        .filter(|n| model::s(n, "status") == Some("queued"))
                    else {
                        return;
                    };
                    let repo_id = model::s(&now, "repoId").unwrap_or("").to_string();
                    let Some(repo) = me.deps.tree.repo(repo_id.clone()).await else {
                        let failed = with(
                            &now,
                            &[
                                ("status", json!("failed")),
                                (
                                    "reason",
                                    json!(format!("{repo_id} is no longer in the tree")),
                                ),
                                ("endedAt", num(me.now())),
                            ],
                            &[],
                        );
                        me.set(failed);
                        return;
                    };
                    me.begin(now, repo, None).await;
                })
                .await;
        }
    }

    fn skip(&self, name: &str, skipped: ScheduleSkip) {
        let mut st = self.st();
        let list = st.skips.entry(name.to_string()).or_default();
        list.push(skipped);
        let from = list.len().saturating_sub(SKIPS_KEPT);
        list.drain(..from);
    }

    /// The schedule clock's pass, queued at the call.
    fn tick_schedules(&self, epoch: u64) -> impl Future<Output = ()> + Send + 'static {
        let rx = self.arc().map(|me| {
            self.serial.enqueue(async move {
                if !me.owns(epoch) {
                    return;
                }
                me.load_rules().await;
                if !me.owns(epoch) {
                    return;
                }
                let now = me.now();
                let local = me.deps.tree.repos().await;
                let fires = {
                    let mut st = me.st();
                    let events = st.list();
                    let rules = st.rules.clone();
                    for rule in &rules {
                        if rule.source == "schedule"
                            && !st.marks.contains_key(&rule.name)
                            && last_fire(&rule.name, &events).is_none()
                        {
                            st.marks.insert(rule.name.clone(), now);
                        }
                    }
                    let clock = ScheduleClock {
                        since: st.since,
                        marks: &st.marks,
                    };
                    due_rules(&rules, &events, now, &local, &clock, &me.deps.tz)
                };
                for fire in fires {
                    if !me.owns(epoch) {
                        return;
                    }
                    me.st().marks.insert(fire.rule.name.clone(), now);
                    for skip in fire.skipped {
                        me.skip(&fire.rule.name, skip);
                    }
                    if fire.waits.is_some() {
                        continue;
                    }
                    for repo in fire.repos {
                        let problem = me
                            .deps
                            .tree
                            .workflow_problem(fire.rule.workflow.clone(), repo.clone())
                            .await;
                        if !me.owns(epoch) {
                            return;
                        }
                        if let Some(why) = problem {
                            me.skip(
                                &fire.rule.name,
                                ScheduleSkip {
                                    repo: repo.name.clone(),
                                    why,
                                    at: fire.at,
                                },
                            );
                            continue;
                        }
                        let key = crate::tree::repo_key(&repo.path);
                        let event = schedule_event(
                            &fire.rule,
                            &repo,
                            &key,
                            fire.at,
                            now,
                            "schedule",
                            &me.deps.tz,
                        );
                        me.set(event);
                    }
                }
            })
        });
        async move {
            if let Some(rx) = rx {
                let _ = rx.await;
            }
        }
    }

    /* ---------- runs and PRs ---------- */

    /// `onRun()`: the runner's every change; the event waiting on that run
    /// follows it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn on_run(&self, run: &Value) {
        let now = self.now();
        let moved: Vec<Value> = self
            .list_in_order()
            .iter()
            .filter(|e| {
                model::s(e, "runId").is_some() && model::s(e, "runId") == model::s(run, "id")
            })
            .filter_map(|e| from_run(e, run, now).filter(|next| !same_text(next, e)))
            .collect();
        for next in moved {
            self.set(next);
        }
        let status = model::s(run, "status").unwrap_or("");
        if !matches!(status, "working" | "waiting" | "idle") {
            self.pump_later();
        }
    }

    /// The events in the order the TypeScript's Map iterates them.
    #[cfg_attr(not(test), allow(dead_code))]
    fn list_in_order(&self) -> Vec<Value> {
        self.st().events.iter().map(|(_, e)| e.clone()).collect()
    }

    /// `void this.pump()`: a pass started from code that does not wait for
    /// it, its clock's pass queued now and the whole counted until it ends,
    /// so `idle` waits for it as the TypeScript's `idle` waits for `pumpP`.
    fn pump_later(&self) {
        if let Some(me) = self.arc()
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            let pass = self.pump();
            self.pending
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            rt.spawn(async move {
                pass.await;
                me.pending.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            });
        }
    }

    /// `carried()`: the stall watchdog resumed a run it stopped.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn carried(&self, from: &Value, to: &Value) {
        let now = self.now();
        let from = model::s(from, "id").unwrap_or("").to_string();
        for e in self.list_in_order() {
            if let Some(next) = carried_event(&e, &from, to, now) {
                self.set(next);
            }
        }
    }

    /// `stalled()`: the stall watchdog stopped a run and left it for Eric.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn stalled(&self, run: &Value, why: &str) {
        let now = self.now();
        let id = model::s(run, "id").unwrap_or("").to_string();
        for e in self.list_in_order() {
            if let Some(next) = stalled_event(&e, &id, why, now) {
                self.set(next);
            }
        }
    }

    /// `onFlow()`: the flows' every change.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn on_flow(&self, flow: &Value) {
        if !flow.get("branch").is_some_and(|b| truthy(Some(b))) {
            return;
        }
        let now = self.now();
        for e in self.list_in_order() {
            if model::s(&e, "flowId").is_none() || model::s(&e, "flowId") != model::s(flow, "id") {
                continue;
            }
            if let Some(next) = from_flow(&e, flow, now).filter(|n| !same_text(n, &e)) {
                self.set(next);
            }
        }
        if matches!(
            model::s(flow, "status"),
            Some("done" | "failed" | "stopped")
        ) {
            self.pump_later();
        }
    }

    /// `onPrs()`: the PR watch's every change.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn on_prs(&self, prs: &[Value]) {
        for w in prs {
            for e in self.list_in_order() {
                if model::s(&e, "branch").is_none() || model::s(&e, "branch") != model::s(w, "id") {
                    continue;
                }
                let Some(next) = from_pr(&e, w, self.now()) else {
                    continue;
                };
                self.set(next.clone());
                if !self.keeping() {
                    continue;
                }
                let service = model::s(&next, "service");
                if matches!(service, Some("linear" | "github"))
                    && truthy(next.get("pr"))
                    && next.get("linked").is_none()
                {
                    self.link_issue(
                        &id_of(&next),
                        model::s(w, "branch").unwrap_or("").to_string(),
                    );
                }
                if model::s(&next, "status") == Some("merged") && next.get("resolved").is_none() {
                    self.resolve_issue(&id_of(&next), None);
                }
            }
        }
    }

    /// `onLanding()`: the landing queue's every change.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn on_landing(&self, notices: &[Value], entries: &[Value]) {
        for e in self.list_in_order() {
            let Some(next) = from_landing(&e, notices, entries) else {
                continue;
            };
            self.set(next.clone());
            if !self.keeping()
                || model::s(&next, "status") != Some("merged")
                || next.get("resolved").is_some()
            {
                continue;
            }
            let entry = entries.iter().find(|x| {
                model::s(x, "id") == model::s(&next, "branch")
                    && model::s(x, "state") == Some("landed")
            });
            let landed = entry.and_then(|x| {
                model::s(x, "head").filter(|h| !h.is_empty()).map(|h| {
                    (
                        h.to_string(),
                        model::s(x, "target").unwrap_or("").to_string(),
                    )
                })
            });
            self.resolve_issue(&id_of(&next), landed);
        }
    }

    /// `writer()`: the rule and its token for a call that writes back to
    /// Sentry or Linear.
    async fn writer(&self, e: &Value) -> Option<(TriggerRule, String)> {
        if model::s(e, "source") == Some("manual") || model::s(e, "service") == Some("schedule") {
            return None;
        }
        self.load_rules().await;
        let rule = self.rule(model::s(e, "rule").unwrap_or(""))?;
        if let Some(token) = rule.token_env.as_ref().and_then(|t| self.env(t)) {
            return Some((rule, token));
        }
        let app = self.app_token_of(&rule).await.ok().flatten()?;
        Some((rule, app))
    }

    /// `forgeWriter()`: the rule and repo a write on a GitHub or Forgejo
    /// issue is made for, or None.
    async fn forge_writer(&self, e: &Value) -> Result<Option<(TriggerRule, Repo)>, String> {
        if model::s(e, "source") == Some("manual") {
            return Ok(None);
        }
        self.load_rules().await;
        let Some(rule) = self.rule(model::s(e, "rule").unwrap_or("")) else {
            return Ok(None);
        };
        if rule.write == Some(false) {
            return Ok(None);
        }
        match self.deps.tree.repo(rule.repo.clone()).await {
            Some(repo) => Ok(Some((rule, repo))),
            None => Err(format!("no repo {} in the tree", rule.repo)),
        }
    }

    async fn app_token_of(&self, rule: &TriggerRule) -> Result<Option<String>, String> {
        let secret = rule.client_secret_env.as_ref().and_then(|e| self.env(e));
        let (Some(_), Some(secret)) = (&rule.client_id, secret) else {
            return Ok(None);
        };
        self.deps
            .outside
            .app_token(rule.clone(), secret)
            .await
            .map(Some)
    }

    /// `tell()`: queues something for an agent session.
    fn tell(&self, rule: &str, session: &str, say: AgentSay) {
        if !self.keeping() {
            return;
        }
        let Some(me) = self.arc() else {
            return;
        };
        let (rule, session) = (rule.to_string(), session.to_string());
        self.telling.push(async move {
            if let Err(e) = me.say_now(&rule, &session, say).await {
                eprintln!("triggers: Linear session {session}: {e}");
            }
        });
    }

    /// `sayNow()`: tells an agent session something now, as the app; a
    /// token Linear refuses is minted again once.
    async fn say_now(&self, rule_name: &str, session: &str, say: AgentSay) -> Result<(), String> {
        self.load_rules().await;
        let Some(rule) = self.rule(rule_name) else {
            return Err(format!("no rule {rule_name} any more"));
        };
        let call = || async {
            let Some(token) = self.app_token_of(&rule).await.map_err(OutsideError::from)? else {
                return Err(OutsideError::from(format!(
                    "{} has no Linear app secret set, so its sessions hear nothing",
                    rule.name
                )));
            };
            self.deps
                .outside
                .agent(rule.clone(), token, session.to_string(), say.clone())
                .await
        };
        match call().await {
            Ok(()) => Ok(()),
            Err(e) if e.status == Some(401) => {
                self.deps.outside.forget_app_token(&rule);
                call().await.map_err(|e| e.message)
            }
            Err(e) => Err(e.message),
        }
    }

    /// `mark()`: one field set on the event as it is now.
    #[cfg_attr(not(test), allow(dead_code))]
    fn mark(&self, id: &str, key: &str, value: Value) {
        if let Some(now) = self.get(id) {
            self.set(with(&now, &[(key, value)], &[]));
        }
    }

    /// `resolveIssue()`: marks the event's issue done where it came from,
    /// once.
    #[cfg_attr(not(test), allow(dead_code))]
    fn resolve_issue(&self, id: &str, landed: Option<(String, String)>) {
        let epoch = self.epoch();
        let Some(me) = self.arc() else {
            return;
        };
        let id = id.to_string();
        self.serial.push(async move {
            if !me.owns(epoch) {
                return;
            }
            let Some(e) = me.get(&id) else {
                return;
            };
            if model::s(&e, "status") != Some("merged") || e.get("resolved").is_some() {
                return;
            }
            let done: Result<bool, String> = async {
                if matches!(model::s(&e, "service"), Some("github" | "forgejo")) {
                    let Some((rule, repo)) = me.forge_writer(&e).await? else {
                        return Ok(false);
                    };
                    if !me.owns(epoch) {
                        return Ok(false);
                    }
                    let comment = if let Some(n) = e
                        .get("pr")
                        .filter(|p| truthy(Some(p)))
                        .and_then(|p| p.get("number"))
                    {
                        Some(fixed_comment(n))
                    } else if let Some((head, target)) = &landed {
                        let missing = me
                            .deps
                            .outside
                            .missing_from(repo.clone(), target.clone(), head.clone())
                            .await;
                        Some(landed_comment(head, target, missing.as_deref()))
                    } else {
                        None
                    };
                    if !me.owns(epoch) {
                        return Ok(false);
                    }
                    me.deps
                        .outside
                        .write_issue(rule, repo, e.clone(), IssueWrite::Close(comment))
                        .await?;
                } else {
                    let Some((rule, token)) = me.writer(&e).await else {
                        return Ok(false);
                    };
                    if !me.owns(epoch) {
                        return Ok(false);
                    }
                    me.deps.outside.resolve(rule, e.clone(), token).await?;
                }
                Ok(true)
            }
            .await;
            if !me.owns(epoch) {
                return;
            }
            match done {
                Ok(true) => me.mark(&id, "resolved", json!({ "at": num(me.now()) })),
                Ok(false) => {}
                Err(err) => me.mark(&id, "resolved", json!({ "error": err })),
            }
        });
    }

    /// `linkIssue()`: the PR's link goes to the issue, once.
    #[cfg_attr(not(test), allow(dead_code))]
    fn link_issue(&self, id: &str, branch: String) {
        let epoch = self.epoch();
        let Some(me) = self.arc() else {
            return;
        };
        let id = id.to_string();
        self.serial.push(async move {
            if !me.owns(epoch) {
                return;
            }
            let Some(e) = me.get(&id) else {
                return;
            };
            let pr = e.get("pr").filter(|p| truthy(Some(p))).cloned();
            let Some(pr) = pr else {
                return;
            };
            if e.get("linked").is_some_and(|l| truthy(Some(l)))
                || model::s(&e, "source") == Some("manual")
            {
                return;
            }
            let service = model::s(&e, "service");
            if !matches!(service, Some("linear" | "github")) {
                return;
            }
            let done: Result<bool, String> = async {
                if service == Some("github") {
                    let Some((rule, repo)) = me.forge_writer(&e).await? else {
                        return Ok(false);
                    };
                    if !me.owns(epoch) {
                        return Ok(false);
                    }
                    let body = opened_comment(pr.get("number").unwrap_or(&Value::Null), &branch);
                    me.deps
                        .outside
                        .write_issue(rule, repo, e.clone(), IssueWrite::Comment(body))
                        .await?;
                } else if let Some(session) = model::s(&e, "session").filter(|x| !x.is_empty()) {
                    let label = format!(
                        "Pull request #{}",
                        canopy_core::js::template(pr.get("number"))
                    );
                    let url = canopy_core::js::template(pr.get("url"));
                    me.say_now(
                        model::s(&e, "rule").unwrap_or(""),
                        session,
                        AgentSay::Links(vec![(label, url)]),
                    )
                    .await?;
                } else {
                    let Some((rule, token)) = me.writer(&e).await else {
                        return Ok(false);
                    };
                    if !me.owns(epoch) {
                        return Ok(false);
                    }
                    me.deps.outside.link(rule, e.clone(), token).await?;
                }
                Ok(true)
            }
            .await;
            if !me.owns(epoch) {
                return;
            }
            match done {
                Ok(true) => me.mark(&id, "linked", json!({ "at": num(me.now()) })),
                Ok(false) => {}
                Err(err) => me.mark(&id, "linked", json!({ "error": err })),
            }
        });
    }

    /// `noteIssue()`: comments on a labeled issue why its run ended without
    /// a PR; a refusal is only logged.
    fn note_issue(&self, id: &str, body: String) {
        let epoch = self.epoch();
        let Some(me) = self.arc() else {
            return;
        };
        let id = id.to_string();
        self.serial.push(async move {
            if !me.owns(epoch) {
                return;
            }
            let Some(e) = me.get(&id) else {
                return;
            };
            if !me.keeping() {
                return;
            }
            let done: Result<(), String> = async {
                if matches!(model::s(&e, "service"), Some("github" | "forgejo")) {
                    let Some((rule, repo)) = me.forge_writer(&e).await? else {
                        return Ok(());
                    };
                    if !me.owns(epoch) {
                        return Ok(());
                    }
                    me.deps
                        .outside
                        .write_issue(rule, repo, e.clone(), IssueWrite::Comment(body))
                        .await
                } else {
                    let Some((rule, token)) = me.writer(&e).await else {
                        return Ok(());
                    };
                    if !me.owns(epoch) {
                        return Ok(());
                    }
                    me.deps.outside.note(rule, e.clone(), token, body).await
                }
            }
            .await;
            if let Err(err) = done
                && me.owns(epoch)
            {
                let service = service_name(model::s(&e, "service").unwrap_or("sentry"));
                eprintln!(
                    "triggers: {service} issue {}: {err}",
                    canopy_core::js::template(e.get("short"))
                );
            }
        });
    }

    /* ---------- acts ---------- */

    /// `fire()`: a test fire of a rule, or a schedule rule fired by hand.
    pub async fn fire(
        &self,
        name: &str,
        title: &str,
        repo: Option<String>,
    ) -> Result<Delivery, TriggerError> {
        self.load_rules().await;
        let Some(rule) = self.rule(name) else {
            return Err(TriggerError::with(
                404,
                format!("no trigger rule called {name}"),
            ));
        };
        if rule.source == "schedule" {
            return self.fire_schedule(rule, repo).await;
        }
        let inc = sample_incoming(title, self.now(), &rule.source);
        self.deliver(rule, inc, "manual".into(), None).await
    }

    async fn fire_schedule(
        &self,
        rule: TriggerRule,
        r: Option<String>,
    ) -> Result<Delivery, TriggerError> {
        let Some(me) = self.arc() else {
            return Err(TriggerError::with(500, "the hub is gone"));
        };
        self.serial
            .run(async move {
                let epoch = me.epoch();
                if !me.owns(epoch) {
                    return Err(TriggerError::with(503, NOT_KEEPING));
                }
                let named = match &r {
                    Some(r) => match me.deps.tree.repo(r.clone()).await {
                        Some(repo) => Some(repo),
                        None => {
                            return Err(TriggerError::with(
                                404,
                                format!("no repo {r} in the tree"),
                            ));
                        }
                    },
                    None => None,
                };
                let repos = match &named {
                    Some(named) => {
                        let one = TriggerRule {
                            repo: named.id.clone(),
                            ..rule.clone()
                        };
                        schedule_repos(&one, std::slice::from_ref(named))
                    }
                    None => schedule_repos(&rule, &me.deps.tree.repos().await),
                };
                if let Some(named) = &named
                    && repos.is_empty()
                {
                    return Err(TriggerError::with(
                        400,
                        format!("{} is not an available local repo", named.name),
                    ));
                }
                let now = me.now();
                let at = fire_minute(now);
                let mut events = vec![];
                let mut skipped = vec![];
                for repo in repos {
                    let key = crate::tree::repo_key(&repo.path);
                    let list = me.list();
                    let mut why = schedule_busy(&list, &rule.name, &repo.id)
                        .then(|| "last run still going".to_string());
                    if why.is_none()
                        && any_event(&list, &rule.name, &schedule_key(&key, at)).is_some()
                    {
                        why = Some("already fired this minute".into());
                    }
                    if why.is_none() {
                        why = me
                            .deps
                            .tree
                            .workflow_problem(rule.workflow.clone(), repo.clone())
                            .await;
                    }
                    if !me.owns(epoch) {
                        return Err(TriggerError::with(503, NOT_KEEPING));
                    }
                    if let Some(why) = why {
                        let skip = ScheduleSkip {
                            repo: repo.name.clone(),
                            why,
                            at,
                        };
                        me.skip(&rule.name, skip.clone());
                        skipped.push(skip);
                        continue;
                    }
                    let event = schedule_event(&rule, &repo, &key, at, now, "manual", &me.deps.tz);
                    me.set(event.clone());
                    events.push(me.begin(event, repo, None).await);
                }
                Ok(Delivery::Fired { events, skipped })
            })
            .await
            .unwrap_or_else(|| Err(TriggerError::with(500, "the hub is gone")))
    }

    /* ---------- capacity (FR-036) ---------- */

    /// `heldStarts()`: the events waiting for capacity, as the chip lists them.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn held_starts(&self) -> Vec<Value> {
        self.list()
            .iter()
            .filter(|e| waits_for_capacity(e))
            .map(|e| {
                let title = canopy_core::js::template(e.get("title"));
                let what = match model::s(e, "short").filter(|x| !x.is_empty()) {
                    Some(sh) => format!("{sh}: {title}"),
                    None => title,
                };
                json!({
                    "id": format!("trigger:{}", id_of(e)),
                    "what": what,
                    "repoId": e.get("repoId").cloned().unwrap_or(Value::Null),
                    "priority": "low",
                    "why": e.get("reason").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!("waiting for capacity")),
                    "since": e.get("lastAt").cloned().unwrap_or(Value::Null),
                })
            })
            .collect()
    }

    /// `wake()`: the governor may have let go.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn wake(&self, go: &dyn Fn() -> bool) {
        if !self.keeping() {
            return;
        }
        self.pump_later();
        if !go() {
            return;
        }
        for e in self.list() {
            if model::s(&e, "status") != Some("stopped") || !waits_for_capacity(&e) {
                continue;
            }
            let id = id_of(&e);
            // queued now, so a wait for the hub's quiet waits for it too
            let going = self.resume(&id, Some("low".into()));
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                rt.spawn(async move {
                    if let Err(err) = going.await {
                        eprintln!("triggers: resume {id}: {}", err.message);
                    }
                });
            }
        }
    }

    /// `release()`: "Start anyway" on a held event, queued at the call.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn release(&self, id: &str) -> BoxFut<Result<Value, TriggerError>> {
        let Some(e) = self.get(id).filter(waits_for_capacity) else {
            let why = format!("trigger event {id} is not waiting for capacity");
            return Box::pin(async move { Err(TriggerError::with(404, why)) });
        };
        if model::s(&e, "status") == Some("stopped") {
            return Box::pin(self.resume(id, Some("interactive".into())));
        }
        let id = id.to_string();
        Box::pin(self.queue(move |me| async move {
            let Some(now) = me
                .get(&id)
                .filter(|n| model::s(n, "status") == Some("queued"))
            else {
                return Ok(me.get(&id).unwrap_or(e));
            };
            let repo_id = model::s(&now, "repoId").unwrap_or("").to_string();
            let Some(repo) = me.deps.tree.repo(repo_id.clone()).await else {
                return Err(TriggerError::with(
                    404,
                    format!("{repo_id} is no longer in the tree"),
                ));
            };
            Ok(me.begin(now, repo, Some("interactive".into())).await)
        }))
    }

    fn named(e: &Value) -> String {
        canopy_core::js::template(
            e.get("short")
                .filter(|v| truthy(Some(v)))
                .or_else(|| e.get("title")),
        )
    }

    /// Queues `job` on the serial chain now, as `this.queue()` does; the
    /// answer comes once it has run.
    fn queue<T, F, Fut>(
        &self,
        job: F,
    ) -> impl Future<Output = Result<T, TriggerError>> + Send + 'static
    where
        T: Send + 'static,
        F: FnOnce(Arc<Triggers>) -> Fut,
        Fut: Future<Output = Result<T, TriggerError>> + Send + 'static,
    {
        let gone = || TriggerError::with(500, "the hub is gone");
        let rx = self.arc().map(|me| self.serial.enqueue(job(me)));
        async move {
            match rx {
                Some(rx) => rx.await.unwrap_or_else(|_| Err(gone())),
                None => Err(gone()),
            }
        }
    }

    /// `resume()`, queued at the call.
    pub fn resume(
        &self,
        id: &str,
        priority: Option<String>,
    ) -> impl Future<Output = Result<Value, TriggerError>> + Send + 'static {
        let id = id.to_string();
        self.queue(move |me| async move {
            let Some(e) = me.get(&id) else {
                return Err(TriggerError::with(404, format!("no trigger event {id}")));
            };
            if !resumable(&e) {
                return Err(TriggerError::new(format!(
                    "{} is {}, not stopped on a branch",
                    Self::named(&e),
                    model::s(&e, "status").unwrap_or("")
                )));
            }
            let out = me.deps.work.resume(e.clone(), priority).await?;
            let next = match &out {
                Resumed::Flow(f) => with(
                    &e,
                    &[
                        ("status", json!("working")),
                        ("flowId", f.get("id").cloned().unwrap_or(Value::Null)),
                    ],
                    &["reason", "endedAt", "needsYou"],
                ),
                Resumed::Run(r) => with(
                    &e,
                    &[
                        ("status", json!("working")),
                        ("runId", r.get("id").cloned().unwrap_or(Value::Null)),
                    ],
                    &["flowId", "step", "reason", "endedAt", "needsYou"],
                ),
            };
            let now = match &out {
                Resumed::Flow(f) => from_flow(&next, f, me.now()).unwrap_or(next),
                Resumed::Run(_) => next,
            };
            me.set(now.clone());
            Ok(now)
        })
    }

    /// `retry()`: a failed, fixless or branchless stopped event started
    /// again, queued at the call.
    pub fn retry(
        &self,
        id: &str,
    ) -> impl Future<Output = Result<Value, TriggerError>> + Send + 'static {
        let id = id.to_string();
        self.queue(move |me| async move {
            let Some(e) = me.get(&id) else {
                return Err(TriggerError::with(404, format!("no trigger event {id}")));
            };
            if !retryable(&e) {
                return Err(TriggerError::new(format!(
                    "{} is {}; only a failed, fixless or branchless stopped one starts again",
                    Self::named(&e),
                    model::s(&e, "status").unwrap_or("")
                )));
            }
            let repo_id = model::s(&e, "repoId").unwrap_or("").to_string();
            let Some(repo) = me.deps.tree.repo(repo_id.clone()).await else {
                return Err(TriggerError::with(
                    404,
                    format!("{repo_id} is no longer in the tree"),
                ));
            };
            let fresh = with(
                &e,
                &[("status", json!("queued")), ("lastAt", num(me.now()))],
                &[
                    "runId", "flowId", "step", "branch", "reason", "endedAt", "pr", "resolved",
                    "linked", "summary", "limited",
                ],
            );
            me.set(fresh.clone());
            // a retry is a hand on the button: it goes as interactive
            Ok(me.begin(fresh, repo, Some("interactive".into())).await)
        })
    }

    /// `followUp()`: carries a stopped or fixless event on with a message
    /// from its agent session, queued at the call.
    pub fn follow_up(
        &self,
        id: &str,
        text: String,
    ) -> impl Future<Output = Result<Value, TriggerError>> + Send + 'static {
        let id = id.to_string();
        self.queue(move |me| async move {
            let Some(e) = me.get(&id) else {
                return Err(TriggerError::with(404, format!("no trigger event {id}")));
            };
            if !followable(&e) {
                return Err(TriggerError::new(format!(
                    "{} is {}; only a stopped or fixless one on a kept branch carries on",
                    Self::named(&e),
                    model::s(&e, "status").unwrap_or("")
                )));
            }
            let Some(going) = me.deps.work.follow_up(e.clone(), text) else {
                return Err(TriggerError::with(
                    501,
                    "this backend cannot carry an event on",
                ));
            };
            let run = going.await?;
            let next = with(
                &e,
                &[
                    ("status", json!("working")),
                    ("runId", run.get("id").cloned().unwrap_or(Value::Null)),
                    ("lastAt", num(me.now())),
                ],
                &["flowId", "step", "reason", "endedAt", "summary"],
            );
            me.set(next.clone());
            Ok(next)
        })
    }

    /// `stopEvent()`, queued at the call. A run or flow the runner does not
    /// hold is its refusal, a 500, as the Bun server's `handle` answers it.
    pub fn stop_event(
        &self,
        id: &str,
    ) -> impl Future<Output = Result<Value, TriggerError>> + Send + 'static {
        let id = id.to_string();
        self.queue(move |me| async move {
            let Some(e) = me.get(&id) else {
                return Err(TriggerError::with(404, format!("no trigger event {id}")));
            };
            if model::s(&e, "status") == Some("queued") {
                let next = with(
                    &e,
                    &[
                        ("status", json!("stopped")),
                        ("reason", json!("taken off the queue")),
                        ("endedAt", num(me.now())),
                    ],
                    &[],
                );
                me.set(next.clone());
                return Ok(next);
            }
            if event_live(&e)
                && let Some(flow) = model::s(&e, "flowId").filter(|f| !f.is_empty())
                && me.deps.work.stops_flows()
            {
                me.deps
                    .work
                    .stop_flow(flow)
                    .map_err(|m| TriggerError::with(500, m))?;
                return Ok(me.get(&id).unwrap_or(e));
            }
            let Some(run) = model::s(&e, "runId").filter(|r| !r.is_empty() && event_live(&e))
            else {
                return Err(TriggerError::new(format!(
                    "{} has no run going",
                    Self::named(&e)
                )));
            };
            me.deps
                .work
                .stop_run(run)
                .map_err(|m| TriggerError::with(500, m))?;
            Ok(me.get(&id).unwrap_or(e))
        })
    }

    /// `dismiss()`, queued at the call.
    pub fn dismiss(
        &self,
        id: &str,
    ) -> impl Future<Output = Result<(), TriggerError>> + Send + 'static {
        let id = id.to_string();
        self.queue(move |me| async move {
            let Some(e) = me.get(&id) else {
                return Ok(());
            };
            if model::s(&e, "status") == Some("queued") || event_live(&e) {
                return Err(TriggerError::new(
                    "stop it first: its run is still going or queued",
                ));
            }
            me.st().events.retain(|(k, _)| *k != id);
            me.persist();
            me.publish();
            Ok(())
        })
    }

    /* ---------- routes ---------- */

    /// `handle()`: one request this hub answers, or None for another route.
    pub async fn handle(
        &self,
        method: &Method,
        path: &str,
        query: &str,
        headers: &HeaderMap,
        body: Body,
    ) -> Option<Reply> {
        let path = path.trim_end_matches('/');
        let hook = path.strip_prefix("/api/hooks/").and_then(|rest| {
            let (source, name) = rest.split_once('/')?;
            let good_source = !source.is_empty() && source.bytes().all(|b| b.is_ascii_lowercase());
            let good_name = !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
            (good_source && good_name).then(|| (source.to_string(), name.to_string()))
        });
        if let Some((source, name)) = &hook
            && method == Method::POST
        {
            return Some(self.hook(source, name, headers, body).await);
        }
        let answer: Result<Reply, TriggerError> = async {
            if path == "/api/triggers" && method == Method::GET {
                return Ok(Reply::json(200, &self.info().await));
            }
            if path == "/api/linear/install" && method == Method::GET {
                return Ok(self.install(query, headers).await);
            }
            if path == "/api/linear/callback" && method == Method::GET {
                return Ok(self.installed(query).await);
            }
            if path == "/api/triggers/events" && method == Method::DELETE {
                let id = param(query, "id").unwrap_or_default();
                self.dismiss(&id).await?;
                return Ok(Reply::json(200, &json!({ "ok": true })));
            }
            Err(TriggerError::with(0, "not this hub's"))
        }
        .await;
        match answer {
            Ok(r) => return Some(r),
            Err(e) if e.status != 0 => return Some(Reply::error(e)),
            Err(_) => {}
        }
        if !path.starts_with("/api/triggers/") || method != Method::POST {
            return None;
        }
        let bytes = axum::body::to_bytes(body, usize::MAX)
            .await
            .unwrap_or_default();
        let b = match serde_json::from_slice::<Value>(&bytes) {
            Ok(v @ Value::Object(_)) => v,
            _ => return Some(Reply::json(400, &json!({ "error": "malformed body" }))),
        };
        let act = &path["/api/triggers/".len()..];
        let r: Result<Option<Reply>, TriggerError> = async {
            if act == "fire" {
                let Some(rule) = b.get("rule").and_then(Value::as_str) else {
                    return Ok(Some(Reply::json(400, &json!({ "error": "missing rule" }))));
                };
                let title = b.get("title").and_then(Value::as_str).unwrap_or("");
                let repo = b.get("repo").and_then(Value::as_str).map(String::from);
                let d = self.fire(rule, title, repo).await?;
                return Ok(Some(Reply::json(201, &d.to_json())));
            }
            if act == "poll" {
                let Some(rule) = b.get("rule").and_then(Value::as_str) else {
                    return Ok(Some(Reply::json(400, &json!({ "error": "missing rule" }))));
                };
                if !self.keeping() {
                    return Ok(Some(Reply::json(
                        503,
                        &json!({ "error": "this backend does not hold the flows lock, so it polls nothing" }),
                    )));
                }
                self.poll(rule).await?;
                return Ok(Some(Reply::json(200, &json!({ "ok": true }))));
            }
            let Some(id) = b.get("id").and_then(Value::as_str) else {
                return Ok(Some(Reply::json(400, &json!({ "error": "missing event id" }))));
            };
            match act {
                "resume" => Ok(Some(Reply::json(200, &self.resume(id, None).await?))),
                "retry" => Ok(Some(Reply::json(200, &self.retry(id).await?))),
                "stop" => Ok(Some(Reply::json(200, &self.stop_event(id).await?))),
                _ => Ok(None),
            }
        }
        .await;
        match r {
            Ok(r) => r,
            Err(e) => Some(Reply::error(e)),
        }
    }

    /// `hook()`: a delivery from a service. Nothing in the body is read
    /// before its signature checks out against the rule's secret.
    async fn hook(&self, source: &str, name: &str, headers: &HeaderMap, body: Body) -> Reply {
        self.load_rules().await;
        let no_such = || Reply::json(404, &json!({ "error": "no such hook" }));
        let Some(rule) = self.rule(name).filter(|r| r.source == source) else {
            return no_such();
        };
        let Some(secret_env) = rule.secret_env.clone() else {
            return no_such();
        };
        let Some(secret) = self.env(&secret_env) else {
            return Reply::json(
                503,
                &json!({ "error": format!("{secret_env} is not set on this backend") }),
            );
        };
        let Ok(bytes) = axum::body::to_bytes(body, MAX_BODY).await else {
            return Reply::json(413, &json!({ "error": "body too large" }));
        };
        let body = String::from_utf8_lossy(&bytes).into_owned();
        if !signature_ok(
            &body,
            hook_signature(&rule.source, headers).as_deref(),
            &secret,
        ) {
            return Reply::json(401, &json!({ "error": "bad signature" }));
        }
        if issues_source(&rule.source) && !issues_event(&rule.source, headers) {
            return Reply::json(
                200,
                &json!({ "kind": "skip", "why": "not an issues event" }),
            );
        }
        let payload = match jsjson::parse(&body) {
            Ok(Some(v)) => jsjson::to_js(&v),
            _ => return Reply::json(400, &json!({ "error": "body is not JSON" })),
        };
        let answer: Result<Reply, TriggerError> = async {
            if issues_source(&rule.source) {
                return self.issue_hook(&rule, &payload).await;
            }
            let linear = rule.source == "linear";
            if linear && !linear_fresh(&payload, self.now()) {
                return Ok(Reply::json(
                    401,
                    &json!({ "error": "the delivery's webhookTimestamp is more than a minute off" }),
                ));
            }
            if linear && other_workspace(&rule, &payload) {
                return Ok(Reply::json(
                    200,
                    &json!({ "kind": "skip", "why": "a delivery from a Linear workspace other than the rule's" }),
                ));
            }
            if linear && payload.get("type").and_then(Value::as_str) == Some("AgentSessionEvent") {
                return Ok(self.agent_hook(&rule, &payload));
            }
            let inc = if linear {
                parse_linear(&payload, &rule.labels)
            } else {
                let resource = headers
                    .get("sentry-hook-resource")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                parse_sentry(resource, &payload)
            };
            let Some(inc) = inc else {
                let why = if linear { "no label this rule takes was added" } else { "not a new issue" };
                return Ok(Reply::json(200, &json!({ "kind": "skip", "why": why })));
            };
            let d = self.deliver(rule.clone(), inc, rule.source.clone(), None).await?;
            Ok(Reply::json(200, &d.to_hook_json(None)))
        }
        .await;
        answer.unwrap_or_else(Reply::error)
    }

    /// `issueHook()`: a GitHub or Forgejo issues delivery.
    async fn issue_hook(&self, rule: &TriggerRule, payload: &Value) -> Result<Reply, TriggerError> {
        let inc = if rule.source == "github" {
            parse_github_issue(payload, &rule.labels)
        } else {
            parse_forgejo_issue(payload, &rule.labels)
        };
        let Some(inc) = inc else {
            return Ok(Reply::json(
                200,
                &json!({ "kind": "skip", "why": "no label this rule takes was added to an open issue" }),
            ));
        };
        if !self.keeping() {
            return Ok(Reply::json(503, &json!({ "error": NOT_KEEPING })));
        }
        let Some(repo) = self.deps.tree.repo(rule.repo.clone()).await else {
            return Ok(Reply::json(
                404,
                &json!({ "error": format!("no repo {} in the tree", rule.repo) }),
            ));
        };
        let (d, unread) = match self.take(rule, &repo, inc.clone()).await {
            Ok(d) => (d, None),
            Err(e) if e.status == 502 => {
                self.deps
                    .outside
                    .report_poll(&rule.name, Probe::Fail(e.message.clone()));
                let mut detail = inc.detail.clone();
                detail.push(format!("comments: not read; {}", e.message));
                let d = self
                    .deliver(
                        rule.clone(),
                        Incoming { detail, ..inc },
                        rule.source.clone(),
                        None,
                    )
                    .await?;
                (d, Some(e.message))
            }
            Err(e) => return Err(e),
        };
        Ok(Reply::json(200, &d.to_hook_json(unread.as_deref())))
    }

    /// `agentHook()`: a Linear agent session event; the hook answers at once.
    fn agent_hook(&self, rule: &TriggerRule, payload: &Value) -> Reply {
        if rule.client_id.is_none() {
            return Reply::json(
                200,
                &json!({ "kind": "skip", "why": "this rule has no Linear app, so its agent is off" }),
            );
        }
        let Some(d) = parse_agent_event(payload) else {
            return Reply::json(
                200,
                &json!({ "kind": "skip", "why": "not a session event canopy acts on" }),
            );
        };
        if !self.keeping() {
            return Reply::json(503, &json!({ "error": NOT_KEEPING }));
        }
        if !self.deps.outside.answers_sessions() {
            return Reply::json(
                501,
                &json!({ "error": "answering a Linear agent session is not in the Rust port yet" }),
            );
        }
        let session = d.session().to_string();
        let Some(me) = self.arc() else {
            return Reply::json(500, &json!({ "error": "the hub is gone" }));
        };
        let rule = rule.clone();
        match d {
            AgentDelivery::Prompted { text, stop, .. } => {
                if let Some(going) = self.prompted(&rule, &session, &text, stop) {
                    tokio::spawn(async move {
                        if let Err(e) = going.await {
                            me.tell(
                                &rule.name,
                                &session,
                                AgentSay::Activity(AgentActivity::Error(e.message)),
                            );
                        }
                    });
                }
                Reply::json(200, &json!({ "kind": "accepted" }))
            }
            AgentDelivery::Created { inc: None, .. } => {
                self.tell(
                    &rule.name,
                    &session,
                    AgentSay::Activity(AgentActivity::Response(
                        "canopy works on issues: delegate one to it, or mention it on one.".into(),
                    )),
                );
                Reply::json(
                    200,
                    &json!({ "kind": "skip", "why": "the session is not on an issue" }),
                )
            }
            AgentDelivery::Created { inc: Some(inc), .. } => {
                self.tell(
                    &rule.name,
                    &session,
                    AgentSay::Activity(AgentActivity::Thought(format!(
                        "On it: starting a run in {}.",
                        rule.repo
                    ))),
                );
                if let Some(origin) = &self.deps.origin {
                    let url = format!("{}/?view=triggers", origin.trim_end_matches('/'));
                    self.tell(
                        &rule.name,
                        &session,
                        AgentSay::Links(vec![("canopy".into(), url)]),
                    );
                }
                // queued now, after what the session was just told
                let going =
                    self.deliver(rule.clone(), *inc, "linear".into(), Some(session.clone()));
                tokio::spawn(async move {
                    if let Err(e) = going.await {
                        me.tell(
                            &rule.name,
                            &session,
                            AgentSay::Activity(AgentActivity::Error(e.message)),
                        );
                    }
                });
                Reply::json(200, &json!({ "kind": "accepted" }))
            }
        }
    }

    /// `install()`: sends a workspace admin to Linear to install the rule's
    /// app as itself.
    async fn install(&self, query: &str, headers: &HeaderMap) -> Reply {
        self.load_rules().await;
        let name = param(query, "rule").unwrap_or_default();
        let Some(rule) = self
            .rule(&name)
            .filter(|r| r.source == "linear" && r.client_id.is_some())
        else {
            return install_page(
                404,
                "No such Linear app",
                "The rule is gone, or it names no clientId.",
            );
        };
        let origin = self
            .deps
            .origin
            .clone()
            .unwrap_or_else(|| request_origin(headers));
        let redirect = format!("{}/api/linear/callback", origin.trim_end_matches('/'));
        let state = random_state();
        let now = self.now();
        {
            let mut st = self.st();
            st.installs.retain(|(_, v)| now - v.at <= INSTALL_FOR);
            st.installs.push((
                state.clone(),
                Install {
                    rule: rule.name.clone(),
                    redirect: redirect.clone(),
                    at: now,
                },
            ));
        }
        let location = linear_install_url(&rule, &redirect, &state)
            .unwrap_or_else(|| "/?view=triggers".into());
        Reply {
            status: 302,
            content_type: None,
            location: Some(location),
            no_store: true,
            body: vec![],
        }
    }

    /// `installed()`: where Linear sends the admin back.
    async fn installed(&self, query: &str) -> Reply {
        let state = param(query, "state").unwrap_or_default();
        let held = {
            let mut st = self.st();
            let found = st.installs.iter().position(|(k, _)| *k == state);
            found.map(|i| st.installs.remove(i).1)
        };
        let Some(held) = held.filter(|h| self.now() - h.at <= INSTALL_FOR) else {
            return install_page(
                400,
                "This install link is spent",
                "Start the install again from the rule on canopy's triggers page.",
            );
        };
        if let Some(refused) = param(query, "error").filter(|e| !e.is_empty()) {
            let words = param(query, "error_description").unwrap_or(refused);
            return install_page(400, "Linear did not install canopy", &escape_html(&words));
        }
        let Some(code) = param(query, "code").filter(|c| !c.is_empty()) else {
            return install_page(
                400,
                "Linear sent no code",
                "Start the install again from the rule on canopy's triggers page.",
            );
        };
        self.load_rules().await;
        let rule = self.rule(&held.rule);
        let secret = rule
            .as_ref()
            .and_then(|r| r.client_secret_env.as_ref())
            .and_then(|e| self.env(e));
        let (Some(rule), Some(secret)) = (rule.clone(), secret) else {
            let named = rule
                .and_then(|r| r.client_secret_env)
                .unwrap_or_else(|| "The app's client secret".into());
            return install_page(
                503,
                "canopy cannot finish the install",
                &format!("{} is not set on this backend.", escape_html(&named)),
            );
        };
        match self
            .deps
            .outside
            .install(rule.clone(), secret, code, held.redirect)
            .await
        {
            Ok(got) => {
                let keep = if rule.organization.as_deref() == Some(got.organization_id.as_str()) {
                    "The rule already takes this workspace alone.".to_string()
                } else {
                    format!(
                        "To take deliveries from this workspace alone, set <code>\"organization\": \"{}\"</code> on the {} rule in triggers.json.",
                        escape_html(&got.organization_id),
                        escape_html(&rule.name)
                    )
                };
                install_page(
                    200,
                    "canopy is installed in Linear",
                    &format!(
                        "In {} as {}. {keep}",
                        escape_html(&got.organization_name),
                        escape_html(&got.app_name)
                    ),
                )
            }
            Err(e) => install_page(502, "Linear did not finish the install", &escape_html(&e)),
        }
    }

    /// `prompted()`: a message in an agent session: stop, carry on, or say
    /// why neither. What it says is told at once; a stop, a follow-up or a
    /// retry is queued at once and handed back to wait on.
    fn prompted(
        &self,
        rule: &TriggerRule,
        session: &str,
        text: &str,
        stop: bool,
    ) -> Option<BoxFut<Result<Value, TriggerError>>> {
        let e = self
            .list()
            .into_iter()
            .find(|x| model::s(x, "session") == Some(session));
        let say = |body: String| {
            self.tell(
                &rule.name,
                session,
                AgentSay::Activity(AgentActivity::Response(body)),
            );
        };
        let Some(e) = e else {
            say("canopy has no run for this session any more. Delegate the issue to canopy again to start one.".into());
            return None;
        };
        let status = model::s(&e, "status").unwrap_or("").to_string();
        let going = status == "queued" || event_live(&e);
        if stop {
            if !going {
                say(format!("Nothing is running: the run reads {status}."));
                return None;
            }
            return Some(Box::pin(self.stop_event(&id_of(&e))));
        }
        if going {
            say("The run is still going, and canopy reads a message only once it ends. Stop it to end it now.".into());
            return None;
        }
        if followable(&e) {
            return Some(Box::pin(self.follow_up(&id_of(&e), text.to_string())));
        }
        if let Some(pr) = e.get("pr").filter(|p| truthy(Some(p)))
            && status == "review"
        {
            say(format!(
                "The pull request is open at {}. Review comments there reach canopy's PR watch.",
                canopy_core::js::template(pr.get("url"))
            ));
            return None;
        }
        if retryable(&e) {
            return Some(Box::pin(self.retry(&id_of(&e))));
        }
        say(format!(
            "The run reads {status}, so there is nothing to carry on. Delegate the issue again for a new run."
        ));
        None
    }
}

/// `followable()`: stopped, or ended with nothing committed, on a branch
/// still kept.
pub fn followable(e: &Value) -> bool {
    e.get("branch").is_some() && matches!(model::s(e, "status"), Some("stopped" | "no-fix"))
}

/// `fixedComment()` (core/forgejoissues.ts): the comment that closes the
/// issue once its PR merged.
#[cfg_attr(not(test), allow(dead_code))]
fn fixed_comment(number: &Value) -> String {
    format!("Fixed by #{}.", canopy_core::js::template(Some(number)))
}

/// `landedComment()`: the comment that closes the issue once its branch
/// landed through the queue, naming the commit and the remote that still
/// lacks it.
#[cfg_attr(not(test), allow(dead_code))]
fn landed_comment(head: &str, target: &str, unpushed: Option<&str>) -> String {
    let short: String = head.chars().take(7).collect();
    let more = unpushed
        .filter(|u| !u.is_empty())
        .map(|u| format!(", not yet pushed to {u}"))
        .unwrap_or_default();
    format!("Fixed by {short} on {target}{more}.")
}

/// `openedComment()`: the comment a GitHub issue gets when its PR opens.
#[cfg_attr(not(test), allow(dead_code))]
fn opened_comment(number: &Value, branch: &str) -> String {
    format!(
        "Opened #{} from {branch}.",
        canopy_core::js::template(Some(number))
    )
}

/// One answer a route gives.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub status: u16,
    pub content_type: Option<&'static str>,
    pub location: Option<String>,
    pub no_store: bool,
    pub body: Vec<u8>,
}

impl Reply {
    fn json(status: u16, v: &Value) -> Reply {
        Reply {
            status,
            content_type: Some("application/json"),
            location: None,
            no_store: false,
            body: v.to_string().into_bytes(),
        }
    }

    fn error(e: TriggerError) -> Reply {
        let status = if e.status == 0 { 500 } else { e.status };
        Reply::json(status, &json!({ "error": e.message }))
    }

    /// The body as JSON, for the tests.
    pub fn value(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    fn respond(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let mut r = Response::new(Body::from(self.body));
        *r.status_mut() = status;
        let h = r.headers_mut();
        if let Some(ct) = self.content_type {
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static(ct));
        }
        if let Some(l) = self.location.and_then(|l| HeaderValue::from_str(&l).ok()) {
            h.insert(header::LOCATION, l);
        }
        if self.no_store {
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        }
        r
    }
}

fn escape_html(t: &str) -> String {
    t.chars()
        .map(|c| match c {
            '&' | '<' | '>' | '"' | '\'' => format!("&#{};", c as u32),
            c => c.to_string(),
        })
        .collect()
}

/// `installPage()`: one heading, one line, and the way back.
fn install_page(status: u16, title: &str, line: &str) -> Reply {
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{}</title>\n<style>:root{{color-scheme:light dark}}body{{font:16px/1.5 system-ui,sans-serif;max-width:36rem;margin:4rem auto;padding:0 16px}}code{{font-size:.9em;overflow-wrap:anywhere}}</style></head>\n<body><h1>{}</h1><p>{line}</p><p><a href=\"/?view=triggers\">Back to canopy's triggers</a></p></body></html>",
        escape_html(title),
        escape_html(title)
    );
    Reply {
        status,
        content_type: Some("text/html; charset=utf-8"),
        location: None,
        no_store: true,
        body: html.into_bytes(),
    }
}

/// The first value of a query parameter, as `URLSearchParams.get` reads it.
fn param(query: &str, key: &str) -> Option<String> {
    form_urlencoded::parse(query.as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

/// `encodeURIComponent()`
fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// `url.origin` of the request, from its Host header.
fn request_origin(headers: &HeaderMap) -> String {
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("localhost");
    format!("http://{host}")
}

/// `randomBytes(24).toString("base64url")`
fn random_state() -> String {
    use rand::Rng as _;
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut bytes = [0u8; 24];
    rand::rng().fill_bytes(&mut bytes);
    let mut out = String::with_capacity(32);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8) | u32::from(chunk[2]);
        for i in (0..4).rev() {
            out.push(A[((n >> (6 * i)) & 63) as usize] as char);
        }
    }
    out
}

/// The hex digest a service put on its delivery, from the header it signs
/// in.
fn hook_signature(source: &str, headers: &HeaderMap) -> Option<String> {
    let get = |k: &str| {
        headers
            .get(k)
            .and_then(|v| v.to_str().ok())
            .map(String::from)
    };
    match source {
        "sentry" => get("sentry-hook-signature"),
        "linear" => get("linear-signature"),
        "github" => {
            get("x-hub-signature-256").and_then(|v| v.strip_prefix("sha256=").map(String::from))
        }
        "forgejo" => get("x-forgejo-signature").or_else(|| get("x-gitea-signature")),
        _ => None,
    }
}

/// Whether a GitHub or Forgejo delivery is about issues.
fn issues_event(source: &str, headers: &HeaderMap) -> bool {
    let get = |k: &str| headers.get(k).and_then(|v| v.to_str().ok());
    if source == "github" {
        get("x-github-event") == Some("issues")
    } else {
        get("x-forgejo-event").or_else(|| get("x-gitea-event")) == Some("issues")
    }
}

/// HMAC-SHA256 of `body` under `key`.
fn hmac_sha256(key: &[u8], body: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let pad = |x: u8| k.iter().map(|b| b ^ x).collect::<Vec<u8>>();
    let mut inner = Sha256::new();
    inner.update(pad(0x36));
    inner.update(body);
    let mut outer = Sha256::new();
    outer.update(pad(0x5c));
    outer.update(inner.finalize());
    outer.finalize().into()
}

/// `Buffer.from(s, "hex")`: pairs of hex digits up to the first that is not.
fn hex_bytes(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = vec![];
    let digit = |c: u8| (c as char).to_digit(16);
    let mut i = 0;
    while i + 1 < b.len() {
        let (Some(hi), Some(lo)) = (digit(b[i]), digit(b[i + 1])) else {
            break;
        };
        out.push((hi * 16 + lo) as u8);
        i += 2;
    }
    out
}

/// `signatureOk()`: whether `signature` is the hex HMAC-SHA256 of `body`
/// under `secret`, compared in constant time.
pub fn signature_ok(body: &str, signature: Option<&str>, secret: &str) -> bool {
    let Some(sig) = signature.filter(|s| !s.is_empty()) else {
        return false;
    };
    if secret.is_empty() {
        return false;
    }
    let want = hmac_sha256(secret.as_bytes(), body.as_bytes());
    let got = hex_bytes(js_trim(sig));
    got.len() == want.len()
        && got
            .iter()
            .zip(want.iter())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

/* ---------- canopy-server's own wiring ---------- */

/// No runner here yet (the module header says what each call does).
pub struct UnwiredWork {
    pub config_dir: String,
}

impl TriggerWork for UnwiredWork {
    fn start(
        &self,
        _: Value,
        _: Repo,
        _: Valid,
        _: Option<String>,
    ) -> BoxFut<Result<StartOutcome, TriggerError>> {
        Box::pin(async { Ok(StartOutcome::Waits) })
    }
    fn resume(&self, _: Value, _: Option<String>) -> BoxFut<Result<Resumed, TriggerError>> {
        Box::pin(async {
            Err(TriggerError::with(
                501,
                "resuming a trigger event's work is not in the Rust port yet",
            ))
        })
    }
    /// none is held here, as a Bun server after a restart holds none
    fn stop_run(&self, id: &str) -> Result<(), String> {
        Err(format!("unknown run: {id}"))
    }
    fn run_known(&self, _: &str) -> bool {
        false
    }
    fn stops_flows(&self) -> bool {
        true
    }
    fn stop_flow(&self, id: &str) -> Result<(), String> {
        Err(format!("unknown flow: {id}"))
    }
    fn flow_known(&self, id: &str) -> bool {
        !id.contains('/')
            && std::path::Path::new(&join(
                &join(&self.config_dir, "flows"),
                &format!("{id}.json"),
            ))
            .is_file()
    }
    fn follow_up(&self, _: Value, _: String) -> Option<BoxFut<Result<Value, TriggerError>>> {
        Some(Box::pin(async {
            Err(TriggerError::with(
                501,
                "carrying a trigger event on is not in the Rust port yet",
            ))
        }))
    }
    fn wired(&self) -> bool {
        false
    }
}

/// No outside service here yet.
pub struct UnwiredOutside;

fn not_here<T: Send + 'static>(what: &'static str) -> BoxFut<Result<T, String>> {
    Box::pin(async move { Err(format!("{what} is not in the Rust port yet")) })
}

impl TriggerOutside for UnwiredOutside {
    fn lists(&self) -> bool {
        false
    }
    fn answers_sessions(&self) -> bool {
        false
    }
    fn list_issues(&self, _: TriggerRule, _: Repo) -> BoxFut<Result<Vec<Incoming>, String>> {
        not_here("listing a repo's issues")
    }
    fn read_issue(&self, _: TriggerRule, _: Repo, _: Incoming) -> BoxFut<Result<Incoming, String>> {
        not_here("reading an issue")
    }
    fn write_issue(
        &self,
        _: TriggerRule,
        _: Repo,
        _: Value,
        _: IssueWrite,
    ) -> BoxFut<Result<(), String>> {
        not_here("writing on an issue")
    }
    fn missing_from(&self, _: Repo, _: String, _: String) -> BoxFut<Option<String>> {
        Box::pin(async { None })
    }
    fn resolve(&self, rule: TriggerRule, _: Value, _: String) -> BoxFut<Result<(), String>> {
        not_here(if rule.source == "linear" {
            "moving a Linear issue to done"
        } else {
            "resolving a Sentry issue"
        })
    }
    fn link(&self, _: TriggerRule, _: Value, _: String) -> BoxFut<Result<(), String>> {
        not_here("commenting on a Linear issue")
    }
    fn note(&self, _: TriggerRule, _: Value, _: String, _: String) -> BoxFut<Result<(), String>> {
        not_here("commenting on a Linear issue")
    }
    fn agent(
        &self,
        _: TriggerRule,
        _: String,
        _: String,
        _: AgentSay,
    ) -> BoxFut<Result<(), OutsideError>> {
        Box::pin(async {
            Err(OutsideError::from(
                "Linear's agent sessions are not in the Rust port yet".to_string(),
            ))
        })
    }
    fn app_token(&self, _: TriggerRule, _: String) -> BoxFut<Result<String, String>> {
        not_here("a Linear app's token")
    }
    fn forget_app_token(&self, _: &TriggerRule) {}
    fn install(
        &self,
        _: TriggerRule,
        _: String,
        _: String,
        _: String,
    ) -> BoxFut<Result<LinearInstall, String>> {
        not_here("Linear's install")
    }
    fn tell_ranger(&self, _: String) -> Option<BoxFut<Result<bool, String>>> {
        None
    }
    fn report_poll(&self, _: &str, _: Probe) {}
    fn rules_changed(&self, _: &[String]) {}
    fn work_note(&self, _: &str, _: &str) {}
    fn work_link(&self, _: &str, _: &str) {}
}

/// The scan as the hub reads it (`repo`, `repos`, `workflowProblem` in
/// index.ts's deps).
pub struct ServerTree {
    pub result: Arc<RwLock<ScanResult>>,
    pub root: String,
    pub config_dir: String,
    pub bundled: String,
}

/// `isSeedPath()` (index.ts): under the launch root's incubator seeds.
fn is_seed_path(root: &str, path: &str) -> bool {
    path.starts_with(&format!("{}/", join(root, "_incubator")))
}

impl TriggerTree for ServerTree {
    fn repo(&self, r: String) -> BoxFut<Option<Repo>> {
        let result = self.result.clone();
        Box::pin(async move {
            let repos = result.read().await.repos.clone();
            let refs: Vec<crate::notes::RepoRef> = repos
                .iter()
                .map(|x| (x.id.clone(), x.path.clone()))
                .collect();
            let id = tokio::task::spawn_blocking(move || crate::notes::repo_at(&refs, &r))
                .await
                .ok()
                .flatten()?;
            repos.into_iter().find(|x| x.id == id)
        })
    }

    fn repos(&self) -> BoxFut<Vec<Repo>> {
        let (result, root) = (self.result.clone(), self.root.clone());
        Box::pin(async move {
            result
                .read()
                .await
                .repos
                .iter()
                .filter(|r| {
                    r.host.as_deref().is_none_or(str::is_empty)
                        && !truthy(r.forge.as_ref())
                        && !is_seed_path(&root, &r.path)
                })
                .cloned()
                .collect()
        })
    }

    fn workflow_problem(&self, name: String, repo: Repo) -> BoxFut<Option<String>> {
        let (bundled, config_dir) = (self.bundled.clone(), self.config_dir.clone());
        Box::pin(async move { trigger_spec_problem(&bundled, &config_dir, &name, &repo).await })
    }
}

/// What `triggerSpec` refuses, the workflows read from the bundled and
/// user folders only, with the repo's modes laid over them.
pub async fn trigger_spec_problem(
    bundled: &str,
    config_dir: &str,
    name: &str,
    repo: &Repo,
) -> Option<String> {
    let (b, c) = (bundled.to_string(), config_dir.to_string());
    let entries =
        tokio::task::spawn_blocking(move || canopy_core::workflows::load_workflows(&b, &c, None))
            .await
            .unwrap_or_default();
    let Some(base) = canopy_core::workflows::find_workflow(&entries, name).cloned() else {
        return Some(format!("unknown workflow: {name}"));
    };
    let wf = if model::is_seed_repo_id(&repo.id) {
        base
    } else {
        match canopy_core::workflows::read_flow_modes(&repo.path).await {
            Ok(modes) => {
                let (wf, warnings) = canopy_core::flowmodes::apply_modes(&base, &modes);
                for w in warnings {
                    eprintln!("workflows: {}: {w}", repo.name);
                }
                wf
            }
            Err(e) => return Some(e),
        }
    };
    match model::trigger_plan(&wf) {
        model::Plan::Refused(why) => Some(why),
        _ => None,
    }
}

/// The hub canopy-server runs: the scan for its repos, no runner or
/// outside service yet, the `CANOPY_TRIGGER_` variables of its env, and the
/// notes' reminders on its tick.
pub fn server_hub(
    root: &str,
    config_dir: &str,
    result: Arc<RwLock<ScanResult>>,
    notes: Arc<crate::notes::Notes>,
    events: broadcast::Sender<String>,
) -> Arc<Triggers> {
    let remind: RemindFn = Arc::new(move |now| {
        let notes = notes.clone();
        Box::pin(async move { notes.remind(now).await.map(|_| ()) })
    });
    Triggers::new(TriggerDeps {
        tree: Arc::new(ServerTree {
            result,
            root: root.to_string(),
            config_dir: config_dir.to_string(),
            bundled: canopy_core::workflows::bundled_dir(),
        }),
        work: Arc::new(UnwiredWork {
            config_dir: config_dir.to_string(),
        }),
        outside: Arc::new(UnwiredOutside),
        events,
        env: canopy_core::term::trigger_secrets(std::env::vars()),
        origin: std::env::var("CANOPY_PUBLIC_ORIGIN")
            .ok()
            .filter(|o| !o.is_empty()),
        remind: Some(remind),
        file: join(config_dir, "triggers.json"),
        dir: join(config_dir, "triggers"),
        now: Arc::new(|| now_ms() as f64),
        tz: TimeZone::system(),
        digest_cron: DIGEST_CRON.into(),
    })
}

/// The tick, every `every`, the first a period from now, as the hub's
/// `setInterval` does. The clock is set when this is called.
pub fn tick_every(hub: Arc<Triggers>, every: Duration) -> impl Future<Output = ()> + Send {
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    async move {
        loop {
            tick.tick().await;
            hub.tick().await;
        }
    }
}

/// Every request under the hub's paths; what it does not answer is the
/// fallback's 501.
async fn route(State(s): State<Arc<AppState>>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let path = parts.uri.path().to_string();
    let query = parts.uri.query().unwrap_or("").to_string();
    let got = s
        .triggers
        .handle(&parts.method, &path, &query, &parts.headers, body)
        .await;
    match got {
        Some(reply) => {
            if path.trim_end_matches('/') == "/api/triggers"
                && parts.method == Method::GET
                && reply.status == 200
            {
                let info = reply.value();
                if s.triggers.info_unheld(&info, &s.config_dir).await {
                    return crate::routes::not_ported(parts.method, parts.uri).await;
                }
            }
            reply.into_response()
        }
        None => {
            let req = Request::from_parts(parts, Body::empty());
            crate::gated::fallback(State(s), req).await
        }
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/triggers", any(route))
        .route("/api/triggers/", any(route))
        .route("/api/triggers/{*rest}", any(route))
        .route("/api/hooks/{*rest}", any(route))
        .route("/api/linear/{*rest}", any(route))
}

impl IntoResponse for Reply {
    fn into_response(self) -> Response {
        self.respond()
    }
}

#[cfg(test)]
mod tests;
