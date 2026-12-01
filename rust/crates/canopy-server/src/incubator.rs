//! The incubator's routes (`IncubatorHub` in src/server/incubator.ts);
//! canopy-core `incubator.rs` does the work, held by `keeper.rs`. Intake is
//! multipart (`intake.rs`); the rest is JSON.
//!
//! Only the server holding the flows lock owns the incubator, since a stage
//! is a flow and only that server keeps flow records. Any other server
//! lists the owner's records from disk, read afresh on each request, and
//! answers every write with 503 in `Keeping::why`'s words. The owner
//! answers from the live incubator, every route as the Bun server's does:
//! - `GET /api/incubator/stages`: where stages run and why queued sprouts
//!   wait, on any server.
//! - `GET /api/incubator`, `GET /api/incubator/one?id=`: the list and one
//!   project's detail.
//! - `POST /api/incubator`: a new project, 409 where stages are off and the
//!   queue is live. `POST /api/incubator/input?id=`: more input.
//! - `POST /api/incubator/answer`, `/stop`, `/resume` and `/handoff`, and
//!   `DELETE /api/incubator?id=`.
//! - `GET /api/incubator/advice` and its `POST {key, accept}`.
//!
//! What still answers 501:
//! - any route while a sprout record or the improvements list holds JSON
//!   that JavaScript reads and serde cannot hold (`Keeper::unheld`), and a
//!   JSON body of that kind.
//!
//! An error the incubator throws with no status is the Bun server's 500
//! with the error's message, as `runs.rs` answers a thrown error.

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri, header::CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::any};
use canopy_core::incubator::IncubatorError;
use canopy_core::jsjson::{self, Unheld};
use canopy_core::pathx::join;
use canopy_core::retro::{offered, parse_improvements};
use canopy_core::sprout::{SproutFiles, inputs_index, is_sprout_id};
use serde_json::{Map, Value, json};
use std::sync::Arc;

use crate::app::AppState;
use crate::routes::{not_ported, param};

/// Whether this server keeps the incubator: only once it holds the flows
/// lock and has taken its sprouts back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Keeping {
    Starting,
    Owner,
    ReadOnly { holder: i64 },
}

impl Keeping {
    /// `keepingWhy()`: why this server does not keep the incubator, in
    /// `notKeeping`'s words, or None once it does.
    pub(crate) fn why(&self) -> Option<String> {
        let reason = match self {
            Self::Owner => return None,
            Self::Starting => "it is still taking its projects back; try again in a moment".into(),
            Self::ReadOnly { holder: 0 } => "it could not lock the flows folder".into(),
            Self::ReadOnly { holder } => {
                format!("canopy pid {holder} keeps it for this config folder")
            }
        };
        Some(format!(
            "this canopy is not keeping the incubator right now: {reason}"
        ))
    }
}

/// what a new project is told on a backend with stages off and its queue live
pub const NO_STAGES: &str = "this backend has nowhere to run a stage, so a project started here would never start: start it on a backend whose incubator says stages isolated, or set CANOPY_INCUBATOR_UNISOLATED=1 here and restart canopy";

/// `takesProjects`: why a project cannot be made here, in the words a new
/// project from the page is refused with, or None when it can. This server
/// does not keep the incubator, or stages are off (`mode`) with the queue
/// live (`starts`), so the sprout would sit queued for good.
pub fn takes_projects(keeping: &Keeping, mode: &str, starts: bool) -> Option<String> {
    if let Some(why) = keeping.why() {
        return Some(why);
    }
    (mode == "off" && starts).then(|| NO_STAGES.to_string())
}

/// `sproutFlow`: whether the sprout speaks for a flow: one the incubator
/// owns, or any flow on a seed, which covers one that failed inside the
/// flows' start or came back from disk before the incubator took its
/// records back.
#[allow(dead_code)] // tailchan's notices are its caller, and are not in this port yet
pub fn sprout_flow(flow_id: &str, repo_id: &str, owns: impl Fn(&str) -> bool) -> bool {
    owns(flow_id) || canopy_core::trigger::is_seed_repo_id(repo_id)
}

/// `githubSlug` (core/github.ts): a GitHub remote's `owner/name`, in lower
/// case.
fn github_slug(url: &str) -> Option<String> {
    let remote = canopy_core::remote::parse_remote(url)?;
    canopy_core::remote::is_github(&remote.host)
        .then(|| format!("{}/{}", remote.owner, remote.name).to_lowercase())
}

/// `canopyRepoOf`: the repo a bundled workflow's advice opens a chat on.
/// It is canopy's own checkout in the scan, by its real path, else by a
/// remote naming canopy's homepage repo. A repo on another host is never
/// it: a chat runs here. `real` is `realpath`, and a path it cannot read
/// stands as written.
pub async fn canopy_repo_of<F, Fut>(
    repos: &[canopy_core::types::Repo],
    own: &str,
    homepage: Option<&str>,
    real: F,
) -> Option<canopy_core::types::Repo>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Result<String, String>>,
{
    let local: Vec<&canopy_core::types::Repo> = repos
        .iter()
        .filter(|r| r.host.as_deref().is_none_or(str::is_empty))
        .collect();
    let mine = real(own.to_string()).await.unwrap_or_else(|_| own.to_string());
    for r in &local {
        if real(r.path.clone()).await.unwrap_or_else(|_| r.path.clone()) == mine {
            return Some((*r).clone());
        }
    }
    let slug = homepage.filter(|h| !h.is_empty()).and_then(github_slug)?;
    local
        .into_iter()
        .find(|r| {
            r.remotes
                .iter()
                .flatten()
                .any(|u| github_slug(u).as_deref() == Some(slug.as_str()))
        })
        .cloned()
}

/// `json(data, status)` in incubator.ts: the body as `JSON.stringify`
/// writes it, with that file's own content type.
fn answer(status: StatusCode, value: &Value) -> Response {
    (
        status,
        [(CONTENT_TYPE, "application/json")],
        jsjson::stringify_compact(value),
    )
        .into_response()
}

fn refuse(status: u16, error: &str) -> Response {
    answer(
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        &json!({ "error": error }),
    )
}

/// The improvements list's offers on a server that does not keep the
/// incubator; a file that will not read is empty.
fn advice_answer(config_dir: &str) -> Option<Value> {
    let Ok(text) = jsjson::read_text(&join(config_dir, "incubator/improvements.json")) else {
        return Some(json!([]));
    };
    match parse_improvements(&text) {
        Err(Unheld) => None,
        Ok(None) => Some(json!([])),
        Ok(Some(entries)) => Some(Value::Array(offered(&entries))),
    }
}

/// `readOnly`'s list and detail: the owner's records as they are on disk,
/// newest first. None is a record serde cannot hold.
fn projects(store: &SproutFiles, id: Option<&str>) -> Option<(StatusCode, Value)> {
    let missing = || (StatusCode::NOT_FOUND, json!({ "error": "no such project" }));
    if id.is_some_and(|id| !is_sprout_id(id)) {
        return Some(missing());
    }
    let mut records = store.list().ok()?;
    // Records arrive in directory-name order. Bun's stable sort preserves
    // that order for projects created in the same millisecond.
    records.sort_by(|a, b| {
        b["createdAt"]
            .as_f64()
            .partial_cmp(&a["createdAt"].as_f64())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    if let Some(id) = id {
        let Some(s) = records.into_iter().find(|s| s["id"] == id) else {
            return Some(missing());
        };
        let index = inputs_index(s["inputs"].as_array()?).ok()?;
        let detail = json!({ "sprout": s, "brief": null, "intent": null, "inputsIndex": index, "research": null, "retro": null });
        return Some((StatusCode::OK, detail));
    }
    Some((StatusCode::OK, Value::Array(records)))
}

/// A server without the flows lock, or one still taking its projects back.
async fn read_only(s: Arc<AppState>, keeping: Keeping, method: Method, uri: Uri) -> Response {
    if method != Method::GET {
        return refuse(503, &keeping.why().unwrap_or_default());
    }
    let target = uri.clone();
    let result = tokio::task::spawn_blocking(move || {
        Some(match target.path() {
            "/api/incubator" => projects(&s.inc_keeper.sprouts, None)?,
            "/api/incubator/one" => {
                let id = param(&target, "id").unwrap_or_default();
                projects(&s.inc_keeper.sprouts, Some(&id))?
            }
            "/api/incubator/advice" => (StatusCode::OK, advice_answer(&s.config_dir)?),
            _ => (StatusCode::NOT_FOUND, json!({ "error": "not found" })),
        })
    })
    .await;
    match result {
        Ok(Some((status, value))) => answer(status, &value),
        _ => not_ported(method, uri).await,
    }
}

/// `req.json().catch(() => null)`, then `isObj`: the body as an object, or
/// None for anything else. Err is JSON serde cannot hold.
async fn object_body(headers: &HeaderMap, body: Body) -> Result<Option<Map<String, Value>>, Unheld> {
    let Some(bytes) = crate::body::body_up_to(headers, body, crate::intake::BODY_MAX).await else {
        return Ok(None);
    };
    Ok(match jsjson::parse(&String::from_utf8_lossy(&bytes))? {
        Some(Value::Object(m)) => Some(m),
        _ => None,
    })
}

/// Accepting returns either a user workflow file or an idle chat with a draft.
/// The lesson stays in the response until the person chooses to send it.
async fn accept_advice(
    s: &AppState,
    entry: &canopy_core::retro::AdviceEntry,
) -> Result<Value, Box<Response>> {
    use canopy_core::pathx::{basename, dirname, relative};
    use canopy_core::workflows::{bundled_dir, find_workflow, load_workflows};
    let workflow = if let Some(name) = entry.file.clone() {
        let config = s.config_dir.clone();
        tokio::task::spawn_blocking(move || {
            find_workflow(&load_workflows(&bundled_dir(), &config, None), &name).cloned()
        })
        .await
        .map_err(|e| Box::new(thrown(&e.to_string())))?
    } else {
        None
    };
    let file = workflow.as_ref().and_then(|w| w["file"].as_str());
    if let Some(path) = file
        && workflow.as_ref().is_some_and(|w| w["source"] == "user")
    {
        let opened = crate::harnesses::host_openers()
            && canopy_core::openers::open_file(
                &canopy_core::desk::Here,
                &dirname(path),
                &basename(path),
                1,
            )
            .await
            .is_ok();
        let mut reply = json!({ "kind": "file", "path": path, "opened": opened });
        if let Some(edit) = entry.edit.as_ref().filter(|e| !e.is_empty()) {
            reply["edit"] = json!(edit);
        }
        return Ok(reply);
    }
    let repos = s.result.read().await.repos.clone();
    let repo = canopy_repo_of(&repos, &canopy_core::version::canopy_dir(), s.about["homepage"].as_str(), |path| async move {
        tokio::fs::canonicalize(path).await.map(|p| p.to_string_lossy().into_owned()).map_err(|e| e.to_string())
    }).await.ok_or_else(|| Box::new(refuse(409, "canopy's own checkout is not in this backend's scan, so there is no repo to open the chat on")))?;
    if let Some(full) = s.runs.runner.checkout_refusal(&repo, None) {
        return Err(Box::new(refuse(409, &full)));
    }
    let raw = crate::routes::config(s)
        .await
        .map_err(|e| Box::new(e.into_response()))?;
    let routing = canopy_core::route::Routing::from_config(&raw);
    let agent = crate::keeper::restricted_agent(
        canopy_core::route::resolve_agent(&routing, &repo.path, "chat", None, None).settings,
    );
    if let Some(why) = crate::flows::harness_refusal(
        s,
        &raw,
        agent["harness"].as_str().unwrap_or("claude"),
        &repo.path,
    ) {
        return Err(Box::new(
            (StatusCode::BAD_REQUEST, Json(json!({ "error": why }))).into_response(),
        ));
    }
    let mut args = canopy_core::runner::StartArgs::new(
        repo,
        "chat",
        canopy_core::actions::action_spec("chat").expect("chat action"),
        "",
        agent,
    );
    args.extras.who = Some(crate::runs::by_whom(&None));
    let run = s
        .runs
        .runner
        .start(args)
        .map_err(|e| Box::new(thrown(&e.message())))?;
    s.branches.queue().drained().await;
    let file = file.map(|p| join("lib/workflows", &relative(&bundled_dir(), p)));
    Ok(
        json!({ "kind": "chat", "runId": run.id, "repoId": run.repo_id, "run": run, "draft": canopy_core::retro::advice_message_for(entry, file.as_deref()) }),
    )
}

/// `adviceRoute`: `GET` the keys on offer; `POST {key, accept}` answers one.
async fn advice_route(
    s: &AppState,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: Body,
) -> Response {
    let files = &s.inc_keeper.advice;
    let offers = |list: Vec<canopy_core::retro::AdviceOffer>| {
        Value::Array(list.iter().map(|o| o.to_value()).collect())
    };
    if method == Method::GET {
        return answer(StatusCode::OK, &offers(files.offers().await));
    }
    if method != Method::POST {
        return refuse(404, "not found");
    }
    let Ok(b) = object_body(headers, body).await else {
        return not_ported(method.clone(), uri.clone()).await;
    };
    let (Some(key), Some(accept)) = (
        b.as_ref().and_then(|b| b.get("key")).and_then(Value::as_str),
        b.as_ref()
            .and_then(|b| b.get("accept"))
            .and_then(Value::as_bool),
    ) else {
        return refuse(400, "send {key, accept}");
    };
    let _decision = s.inc_keeper.advice_decision.lock().await;
    let Some(entry) = files.offer(key).await else {
        return refuse(404, "no such advice on offer");
    };
    let accepted = if accept {
        match accept_advice(s, &entry).await {
            Ok(value) => Some(value),
            Err(response) => return *response,
        }
    } else {
        None
    };
    if let Err(err) = files.decide(key, accept).await {
        return thrown(&err);
    }
    let mut reply = json!({ "advice": offers(files.offers().await) });
    if let Some(value) = accepted {
        reply["accepted"] = value;
    }
    answer(StatusCode::OK, &reply)
}

/// an error thrown with no status: the Bun server's 500
fn thrown(message: &str) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": message })),
    )
        .into_response()
}

/// The owner's routes, in `handle`'s order.
async fn owner(
    s: &Arc<AppState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, IncubatorError> {
    let inc = &s.inc_keeper.inc;
    let path = uri.path();
    let id = param(&uri, "id").unwrap_or_default();
    let ok = |v: &Value| Ok(answer(StatusCode::OK, v));
    let unheld = || async { Ok(not_ported(method.clone(), uri.clone()).await) };
    // the engine has heard every change of the runner's made so far
    s.flows.settled().await;
    if path == "/api/incubator" && method == Method::GET {
        return ok(&Value::Array(inc.list()));
    }
    if path == "/api/incubator" && method == Method::POST {
        // Stages off and the queue live: the project would sit queued for
        // good. A server that holds its queue starts nothing anyway and
        // takes it.
        let mode = s.stages.stages_now(None, None)["mode"].clone();
        if let Some(why) = takes_projects(&Keeping::Owner, mode.as_str().unwrap_or(""), inc.starts())
        {
            return Ok(refuse(409, &why));
        }
        let intake = crate::intake::read_intake(&headers, body).await?;
        return Ok(answer(StatusCode::CREATED, &inc.create(intake).await?));
    }
    if path == "/api/incubator" && method == Method::DELETE {
        inc.dismiss(&id).await?;
        return ok(&json!({ "ok": true }));
    }
    if path == "/api/incubator/one" && method == Method::GET {
        return ok(&inc.detail(&id).await?);
    }
    if path == "/api/incubator/advice" {
        return Ok(advice_route(s, &method, &uri, &headers, body).await);
    }
    if path == "/api/incubator/input" && method == Method::POST {
        let intake = crate::intake::read_intake(&headers, body).await?;
        return ok(&inc.add_inputs(&id, intake).await?);
    }
    if method == Method::POST && path == "/api/incubator/handoff" {
        // the user's yes or no to an extend's push: a yes names the head it saw
        let Ok(b) = object_body(&headers, body).await else {
            return unheld().await;
        };
        let b = b.unwrap_or_default();
        let reason = b.get("reason");
        let (Some(approve), Some(head), true) = (
            b.get("approve").and_then(Value::as_bool),
            b.get("head").and_then(Value::as_str),
            reason.is_none_or(Value::is_string),
        ) else {
            return Ok(refuse(400, "send {approve, head, reason?}"));
        };
        let reason = reason.and_then(Value::as_str).unwrap_or("");
        return ok(&inc.approve_hand_off(&id, approve, head, reason).await?);
    }
    if method == Method::POST && path == "/api/incubator/stop" {
        return ok(&inc.stop(&id).await?);
    }
    if method == Method::POST
        && (path == "/api/incubator/answer" || path == "/api/incubator/resume")
    {
        let Ok(b) = object_body(&headers, body).await else {
            return unheld().await;
        };
        let Some(b) = b else {
            return Ok(refuse(400, "send a JSON object"));
        };
        if path == "/api/incubator/resume" {
            return match b.get("choice").and_then(Value::as_str) {
                Some(choice @ ("continue" | "retry")) => ok(&inc.resume(&id, choice).await?),
                _ => Ok(refuse(400, "choice is continue or retry")),
            };
        }
        if b.get("skip") == Some(&Value::Bool(true)) {
            return ok(&inc.answer(&id, None).await?);
        }
        return match b.get("answers") {
            Some(Value::Object(answers)) if answers.values().all(Value::is_string) => {
                ok(&inc.answer(&id, Some(answers.clone())).await?)
            }
            _ => Ok(refuse(
                400,
                "answers are each question's text to an answer's text",
            )),
        };
    }
    Ok(refuse(404, "not found"))
}

async fn route(
    State(s): State<Arc<AppState>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Body,
) -> Response {
    if s.inc_keeper.unheld() {
        return not_ported(method, uri).await;
    }
    let keeping = s.incubator.read().await.clone();
    // any server can say where stages run, and one that does not keep the
    // incubator says that too, with the canopy that does when it knows
    if uri.path() == "/api/incubator/stages" && method == Method::GET {
        let now = s.stages.stages_now(keeping.why(), s.inc_keeper.inc.waiting());
        return answer(StatusCode::OK, &now);
    }
    if keeping != Keeping::Owner {
        return read_only(s, keeping, method, uri).await;
    }
    match owner(&s, method, uri, headers, body).await {
        Ok(res) => res,
        Err(err) if err.status == 0 => thrown(&err.message),
        Err(err) => refuse(err.status, &err.message),
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/incubator", any(route))
        .route("/api/incubator/", any(route))
        .route("/api/incubator/{*rest}", any(route))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> (tempfile::TempDir, String) {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().to_str().unwrap().to_string();
        (t, p)
    }

    fn put(base: &str, rel: &str, text: &str) {
        let path = std::path::Path::new(base).join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn advice_is_the_improvements_lists_offers_and_a_broken_file_is_none() {
        let (_t, c) = dir();
        assert_eq!(advice_answer(&c), Some(json!([])));
        put(&c, "incubator/improvements.json", "{");
        assert_eq!(advice_answer(&c), Some(json!([])));
        put(
            &c,
            "incubator/improvements.json",
            r#"{"entries":{"k":{"key":"k","lesson":"a  lesson","from":[{"id":"sp_1","title":"One","at":4}]}}}"#,
        );
        assert_eq!(
            advice_answer(&c).unwrap().to_string(),
            r#"[{"key":"k","lesson":"a lesson","count":1,"titles":["One"],"lastAt":4}]"#
        );
    }

    /// `each refusal says why, in words that hold for it` (incubator.test.ts)
    #[test]
    fn each_refusal_says_why_in_words_that_hold_for_it() {
        assert_eq!(Keeping::Owner.why(), None);
        for (keeping, reason) in [
            (
                Keeping::Starting,
                "it is still taking its projects back; try again in a moment",
            ),
            (
                Keeping::ReadOnly { holder: 42 },
                "canopy pid 42 keeps it for this config folder",
            ),
            (
                Keeping::ReadOnly { holder: 0 },
                "it could not lock the flows folder",
            ),
        ] {
            assert_eq!(
                keeping.why().unwrap(),
                format!("this canopy is not keeping the incubator right now: {reason}")
            );
        }
    }

    #[test]
    fn stages_report_where_stages_run_and_which_server_keeps_the_projects() {
        let rt_off = crate::stages::StageRuntime::new(None, false);
        let rt_uniso = crate::stages::StageRuntime::new(None, true);
        let rt_runner = crate::stages::StageRuntime::new(Some("/tmp/unused.sock".into()), false);
        assert_eq!(
            rt_off.stages_now(None, None).to_string(),
            r#"{"isolated":false,"mode":"off","waiting":null,"unfenced":null,"login":null,"notKeeping":null}"#
        );
        assert_eq!(rt_uniso.stages_now(None, None)["mode"], "unisolated");
        assert_eq!(rt_runner.stages_now(None, None)["mode"], "runner");
        assert_eq!(rt_runner.stages_now(None, None)["isolated"], false);
        let said = rt_off.stages_now(Keeping::Starting.why(), Some("the runner is away".into()));
        assert_eq!(said["waiting"], "the runner is away");
        assert_eq!(
            said["notKeeping"],
            "this canopy is not keeping the incubator right now: it is still taking its projects back; try again in a moment"
        );
    }

    #[test]
    fn a_server_without_the_lock_lists_the_records_on_disk_newest_first() {
        let (_t, c) = dir();
        let root = "/launch";
        let store = SproutFiles::new(root, &join(&c, "incubator"));
        assert_eq!(projects(&store, None), Some((StatusCode::OK, json!([]))));
        assert_eq!(
            projects(&store, Some("nope")).unwrap().0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            projects(&store, Some("sp_000000000001")).unwrap().0,
            StatusCode::NOT_FOUND
        );
    }
}

#[cfg(test)]
#[path = "incubator_route_tests.rs"]
mod route_tests;
