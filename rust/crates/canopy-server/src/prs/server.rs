//! canopy-server's wiring for `PrHub` (`ServerPrDeps`, `new_hub`, `open_pr`,
//! and the `/api/prs` HTTP routes).

use axum::Json;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use canopy_core::capacity::hold_words;
use canopy_core::health::ProbeResult;
use canopy_core::js::{field, num};
use canopy_core::pathx::join;
use canopy_core::runtypes::RunStatus;
use canopy_core::types::now_ms;
use serde_json::{Value, json};
use std::sync::{Arc, Weak};
use std::time::Duration;

use crate::app::AppState;
use crate::branches::{FixStart, Me, StartError};
use crate::landing::RunScenario;
use crate::prs::{Fut, PrDeps, PrError, PrHub, TICK_EVERY};
use crate::prscenarios::PrScenarioDeps;
use crate::routes::{BodyRefusal, cannot_answer, object_body};
use crate::scenarios::{ScenarioJudge, ScenarioRunner, scenarios_root};

pub struct ServerPrDeps {
    me: Me,
    config_dir: String,
    runner: Arc<dyn ScenarioRunner>,
    /// Jev where a gateway key is set (`jevScenario`), none where it is not
    jev: Option<Arc<dyn ScenarioJudge>>,
}

impl ServerPrDeps {
    fn state(&self) -> Option<Arc<AppState>> {
        self.me.get().and_then(Weak::upgrade)
    }
}

impl PrDeps for ServerPrDeps {
    fn broadcast(&self, prs: Vec<Value>) {
        let Some(s) = self.state() else {
            return;
        };
        let _ = s
            .events
            .send(json!({ "type": "prs", "prs": &prs }).to_string());
        s.groups.on_prs(prs.clone());
        s.triggers.on_prs(&prs);
        // the coordinator hub ahead of the work ledger, as index.ts tells them
        if !s.coordinator.hub.recheck_now() {
            s.branches.changed(crate::branches::Change::Recheck);
        }
        s.branches.work.recheck();
        if let Some(capacity) = s.capacity.get() {
            capacity.touch();
        }
    }

    fn record(&self, id: &str) -> Option<Value> {
        self.state()?.landing.record(id)
    }

    fn queue_hold(&self, id: &str) -> Option<String> {
        self.state()?.landing.queue_hold(id)
    }

    fn mark_pr(&self, id: &str, pr: Option<f64>) {
        if let Some(s) = self.state() {
            s.landing.mark_pr(id, pr);
        }
    }

    fn forget<'a>(&'a self, id: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            if let Some(s) = self.state() {
                s.landing.forget(id).await;
            }
        })
    }

    fn start_fix<'a>(
        &'a self,
        rec: &'a Value,
        prompt: &'a str,
        label: &'a str,
        priority: Option<&'a str>,
    ) -> Fut<'a, Result<Value, String>> {
        Box::pin(async move {
            let Some(s) = self.state() else {
                return Err("the server is stopping".into());
            };
            let origin = field(rec, "id");
            let how = FixStart {
                priority: Some(priority.unwrap_or("normal").to_string()),
                parent: None,
            };
            crate::branches::starting_on(
                &s,
                &origin,
                crate::branches::start_branch_fix(&s, rec, prompt, label, false, how),
            )
            .await
            .map(|run| serde_json::to_value(run).unwrap_or(Value::Null))
            .map_err(|e| match e {
                StartError::Unreadable(msg) => {
                    s.prs.mark_unsure(&msg);
                    msg
                }
                other => other.message(),
            })
        })
    }

    fn hold(&self, priority: &str) -> Option<String> {
        let s = self.state()?;
        let c = s.capacity.get()?;
        match c.may("claude", priority) {
            canopy_core::capacity::Decision::Go => None,
            canopy_core::capacity::Decision::Hold(h) => Some(hold_words(&h)),
        }
    }

    fn branch_busy(&self, id: &str) -> bool {
        self.state()
            .is_some_and(|s| crate::branches::branch_busy(&s, id))
    }

    fn limited_run(&self, id: &str) -> Option<Value> {
        let s = self.state()?;
        let latest = s.branches.stall_latest(id);
        let run = s.runs.runner.get(&latest)?;
        if run.status != RunStatus::Limited {
            return None;
        }
        if let Some(lim) = &run.limited {
            return serde_json::to_value(lim).ok();
        }
        Some(json!({
            "at": num(run.ended_at.map_or_else(|| now_ms() as f64, |t| t as f64)),
            "text": run.error.unwrap_or_default(),
        }))
    }

    fn run_active(&self, id: &str) -> bool {
        self.state()
            .is_some_and(|s| crate::branches::run_going(&s, id))
    }

    fn run_ok(&self, id: &str) -> bool {
        self.state().is_some_and(|s| {
            let latest = s.branches.stall_latest(id);
            s.runs
                .runner
                .get(&latest)
                .is_some_and(|r| r.status == RunStatus::Done)
        })
    }

    fn sort<'a>(&'a self, rec: &'a Value, now: f64) -> Fut<'a, Result<Value, String>> {
        Box::pin(async move {
            let Some(s) = self.state() else {
                return Err("the server is stopping".into());
            };
            s.landing.sort_run(rec, now).await
        })
    }

    fn scenarios(&self) -> PrScenarioDeps {
        PrScenarioDeps {
            root: scenarios_root(&self.config_dir),
            run: self.runner.clone(),
            judge: self.jev.clone(),
            evidence: None,
        }
    }

    fn stop_tree<'a>(&'a self, dir: &'a str) -> Fut<'a, Result<Vec<String>, String>> {
        Box::pin(async move {
            let Some(s) = self.state() else {
                return Err("server is stopping".into());
            };
            s.tasks.lock().await.end_tree(dir).await
        })
    }

    fn work_note(&self, id: &str, text: &str) {
        if let Some(s) = self.state() {
            s.branches.work.note(id, text, "canopy");
        }
    }

    fn work_close(&self, id: &str, end: &str, text: &str) {
        if let Some(s) = self.state() {
            s.branches.work.close(id, end, text, "canopy");
        }
    }

    fn work_link(&self, id: &str, pr: Value) {
        if let Some(s) = self.state() {
            s.branches.work.link(id, Some(pr), None);
        }
    }

    fn report(&self, r: ProbeResult) {
        if let Some(s) = self.state()
            && let Some(h) = s.health.get()
        {
            h.hub.report(crate::selfcheck::PRS_CHECK, r);
        }
    }
}

pub fn new_hub(config_dir: &str, jev: Option<Arc<dyn ScenarioJudge>>, me: Me) -> Arc<PrHub> {
    let deps = Arc::new(ServerPrDeps {
        me,
        config_dir: config_dir.to_string(),
        runner: Arc::new(RunScenario),
        jev,
    });
    PrHub::new(
        deps,
        join(config_dir, "prs"),
        Duration::from_millis(TICK_EVERY),
    )
}

/// Manual and automatic opens share `landing.pr_open`, preventing a race with
/// `land`, `land_all` or `drop_branch`.
pub async fn open_pr(s: &AppState, id: &str, draft: bool) -> Result<Value, (StatusCode, String)> {
    let _turn = s.landing.pr_open.write().await;
    if let Some(refused) = stopped(s) {
        return Err(refused);
    }
    if !s.landing.keeping() {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "this server does not keep the landing records".into(),
        ));
    }
    s.prs.open(id, draft).await.map_err(err_pair)
}

fn err_pair(e: PrError) -> (StatusCode, String) {
    (
        StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        e.message,
    )
}

fn error(status: StatusCode, words: &str) -> Response {
    (status, Json(json!({ "error": words }))).into_response()
}

/// Whether `/api/prs` routes can answer faithfully: the hub is not unsure,
/// landing is not unsure, and if this server did not adopt the records,
/// nothing on disk would have been adopted by a Bun server in its place.
/// Why the landing queue or the PR watch stopped answering, with the 500
/// that says so, or None.
fn stopped(s: &AppState) -> Option<(StatusCode, String)> {
    if let Some(why) = s.landing.unsure_why() {
        return Some((
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("the landing queue stopped: {why}"),
        ));
    }
    s.prs.unsure_why().map(|why| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("the PR watch stopped: {why}"),
        )
    })
}

/// Why the PR routes cannot answer: the landing queue or the PR watch
/// stopped (500), or a PR watch is live that this server does not keep
/// (503). None when they can.
pub async fn watch_refusal(s: &AppState) -> Option<(StatusCode, String)> {
    if let Some(refused) = stopped(s) {
        return Some(refused);
    }
    if s.prs.keeps() {
        return None;
    }
    let dir = s.config_dir.clone();
    let kept = s.landing.keeping();
    let idle = tokio::task::spawn_blocking(move || crate::work_reads::pr_watch_idle(&dir, kept))
        .await
        .unwrap_or(false);
    (!idle).then(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "a PR watch is live that this server does not keep".into(),
        )
    })
}

pub async fn route(s: &Arc<AppState>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let method = parts.method;
    let uri = parts.uri;
    let path = uri.path();
    if method == Method::GET && path == "/api/prs" {
        if let Some((status, why)) = watch_refusal(s).await {
            return cannot_answer(status, &method, &uri, &why);
        }
        return Json(s.prs.info()).into_response();
    }
    if method != Method::POST {
        return error(StatusCode::NOT_FOUND, "not found");
    }
    let Ok(body) = axum::body::to_bytes(body, 102 * 1024 * 1024).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let obj = match object_body(&body) {
        Ok(v) => v,
        Err(BodyRefusal::Malformed) => return error(StatusCode::BAD_REQUEST, "malformed body"),
    };
    let Some(run) = obj.get("run").and_then(|v| v.as_str()) else {
        return error(StatusCode::BAD_REQUEST, "run is required");
    };
    let flags: &[&str] = match path {
        "/api/prs/open" => &["draft"],
        "/api/prs/set" => &["autoFix", "autoMerge"],
        "/api/prs/close" | "/api/prs/rebase" => &[],
        _ => return error(StatusCode::NOT_FOUND, "not found"),
    };
    for &flag in flags {
        if obj.get(flag).is_some_and(|v| !v.is_boolean()) {
            return error(
                StatusCode::BAD_REQUEST,
                &format!("{flag} must be true or false"),
            );
        }
    }
    if let Some((status, why)) = watch_refusal(s).await {
        return cannot_answer(status, &method, &uri, &why);
    }
    match path {
        "/api/prs/open" => {
            // A client disconnect must not cancel bookkeeping after a successful push or create.
            let state = s.clone();
            let id = run.to_owned();
            let draft = obj.get("draft") == Some(&Value::Bool(true));
            match tokio::spawn(async move { open_pr(&state, &id, draft).await }).await {
                Ok(Ok(watch)) => (StatusCode::CREATED, Json(watch)).into_response(),
                Ok(Err((status, why))) => error(status, &why),
                Err(err) => error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
            }
        }
        "/api/prs/set" => {
            let auto_fix = obj.get("autoFix").and_then(Value::as_bool);
            let auto_merge = obj.get("autoMerge").and_then(Value::as_bool);
            match s.prs.set(run, auto_fix, auto_merge).await {
                Ok(watch) => Json(watch).into_response(),
                Err(e) => {
                    let (st, why) = err_pair(e);
                    error(st, &why)
                }
            }
        }
        "/api/prs/close" => {
            let state = s.clone();
            let id = run.to_owned();
            match tokio::spawn(async move { state.prs.close(&id).await }).await {
                Ok(Ok(())) => Json(json!({ "ok": true })).into_response(),
                Ok(Err(e)) => {
                    let (st, why) = err_pair(e);
                    error(st, &why)
                }
                Err(err) => error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
            }
        }
        "/api/prs/rebase" => {
            let state = s.clone();
            let id = run.to_owned();
            match tokio::spawn(async move { state.prs.rebase_now(&id).await }).await {
                Ok(Ok(watch)) => Json(watch).into_response(),
                Ok(Err(e)) => {
                    let (st, why) = err_pair(e);
                    error(st, &why)
                }
                Err(err) => error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
            }
        }
        _ => error(StatusCode::NOT_FOUND, "not found"),
    }
}
