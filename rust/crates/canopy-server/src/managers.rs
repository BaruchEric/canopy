//! Standing managers on the server (FR-089,
//! docs/superpowers/specs/2026-12-09-standing-manager-design.md): the routes
//! a person calls under `/api/managers`, the `managers` frame, the status
//! digest those routes and the coordinator's lane both read, and what a goal
//! under a standing manager asks of the records when it starts and ends. The
//! rules are canopy-core's `standing.rs` and the files its `standingstore.rs`.
//!
//! The routes, each refusal answering `{"error": "words"}` with the status
//! `StandingError::status()` gives:
//! - `GET /api/managers`: `{managers}`, by name.
//! - `POST /api/managers {name, repos}`: 201 `{manager}`.
//! - `PATCH /api/managers {id, name?, repos?}`: `{manager}`; with neither,
//!   the manager as it stands and nothing written.
//! - `DELETE /api/managers?id=`: `{ok: true}`; 409 while one of its goals is
//!   going.
//! - `GET /api/managers/status?id=`: `ManagerStatus`.
//! - `GET /api/managers/memory?id=[&version=n]`: `ManagerMemory`.
//! - `PUT /api/managers/memory {id, text, base}`: `ManagerMemory`; 409 when
//!   `base` is not the newest version.
//! - `POST /api/managers/memory/undo {id}` and
//!   `POST /api/managers/memory/restore {id, version}`: `ManagerMemory`.
//! - `POST /api/managers/proposed {id, proposal, keep}`: `{manager}`, and a
//!   note to the chat of the manager's goal when one is going.
//!
//! Any other method on these paths is 404. A body is read up to 256 KiB, as
//! the coordinator's routes read theirs. Every change that succeeds sends
//! every stream `{"type": "managers", "managers": [...]}`, the whole list as
//! `GET /api/managers` answers it; a scoped stream never hears it, as core's
//! `scope_event` drops every frame it does not know how to cut.

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json};
use canopy_auth::{Caller, CallerKind};
use canopy_core::coordinator::is_goal_anchor;
use canopy_core::js::str_at;
use canopy_core::pathx::js_trim;
use canopy_core::runtypes::Run;
use canopy_core::standing::{
    DigestInput, ManagerRecord, ManagerStatus, NO_MANAGER, Proposed, StandingError, busy_repos,
    settle_note, status_digest,
};
use canopy_core::standingstore;
use canopy_core::types::now_ms;
use serde_json::{Map, Value, json};
use std::sync::Arc;

use crate::app::AppState;
use crate::gate::GateCaller;
use crate::routes::not_found;

/// the most of a body read, as the coordinator's routes read theirs
const MAX_BODY: usize = crate::coordinator::MAX_BODY;

/// What the standing managers hold between calls.
#[derive(Default)]
pub struct Managers {
    /// Held by a goal's start under a manager from its check that no goal
    /// of the manager is going until its goal is on the record, so two
    /// starts for one manager never both pass the check.
    pub(crate) goal_turn: tokio::sync::Mutex<()>,
}

/// The store's file work off the async workers; a task that panicked is an
/// error of its own.
pub(crate) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, StandingError> + Send + 'static,
) -> Result<T, StandingError> {
    tokio::task::spawn_blocking(f)
        .await
        .unwrap_or_else(|e| Err(StandingError::Io(e.to_string())))
}

fn reply(status: StatusCode, body: Value) -> Response {
    (status, Json(body)).into_response()
}

fn ok(body: Value) -> Response {
    reply(StatusCode::OK, body)
}

fn refusal(status: u16, words: &str) -> Response {
    reply(
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        json!({ "error": words }),
    )
}

fn refused(e: &StandingError) -> Response {
    refusal(e.status(), e.message())
}

/// Every stream hears the whole list. A list that will not read sends
/// nothing, and says so in the log.
pub(crate) async fn tell(s: &AppState) {
    let dir = s.config_dir.clone();
    match blocking(move || standingstore::list(&dir, now_ms())).await {
        Ok(list) => {
            let frame = json!({ "type": "managers", "managers": list }).to_string();
            // no stream listening is not an error
            let _ = s.events.send(frame);
        }
        Err(e) => eprintln!("standing managers: the list will not read, so no frame went: {e}"),
    }
}

/// Who a memory change is by: the name of the person the caller's token is
/// tied to, as the people file has it, else the caller's kind (`page`,
/// `cli`). A request with no caller, which only a gate that does not
/// enforce lets through, is the owner's.
pub(crate) fn by_of(s: &AppState, caller: Option<&Caller>) -> String {
    let file = s.people.file();
    let person = match caller {
        Some(c) => c.user.as_deref().and_then(|u| file.by_id(u)),
        None => Some(file.owner()),
    };
    // a person's name, never empty; the kind's word stands in otherwise
    person
        .map(|p| js_trim(&p.name).to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| {
            caller
                .map_or(CallerKind::None, |c| c.kind)
                .as_str()
                .to_string()
        })
}

/* ---------- the status digest ---------- */

/// The repos a digest covers.
pub(crate) enum Cover {
    /// these, in this order
    Repos(Vec<String>),
    /// every repo with something live (`busy_repos`), for a goal from the
    /// top with no standing manager
    Busy,
}

/// The status digest, the same for a person and for a goal's token. The
/// three sources are exactly what `GET /api/trees`, `GET /api/prs` and
/// `GET /api/landing` answer on this server, or None where that route would
/// not answer 200 here: a 503 where the records are kept elsewhere, and a
/// 500 where they stopped, which the digest names as not kept too.
pub(crate) async fn status_of(
    s: &AppState,
    cover: Cover,
    manager: Option<&ManagerRecord>,
) -> ManagerStatus {
    let trees = crate::work_reads::tree_info(s).await.ok();
    let prs = match crate::prs::watch_refusal(s).await {
        None => Some(Value::Array(s.prs.info())),
        Some(_) => None,
    };
    let landing = crate::landing::landing_read(&s.landing);
    let repos = s.result.read().await.repos.clone();
    let runs: Vec<Run> = s.runs.runner.list();
    let repo_ids = match cover {
        Cover::Repos(ids) => ids,
        Cover::Busy => busy_repos(
            &repos,
            &runs,
            trees.as_ref(),
            prs.as_ref(),
            landing.as_ref(),
        ),
    };
    let at = now_ms();
    let text = status_digest(&DigestInput {
        manager: manager.map(|m| m.name.as_str()),
        repo_ids: &repo_ids,
        repos: &repos,
        runs: &runs,
        trees: trees.as_ref(),
        prs: prs.as_ref(),
        landing: landing.as_ref(),
        at,
    });
    ManagerStatus::new(text, at, manager)
}

/// `GET /api/coordinator/status` past its run's check: a goal under a
/// standing manager reads the manager's repos, a coordinator at a repo that
/// repo, and a goal from the top with no manager every repo with something
/// live.
pub(crate) async fn run_status(s: &AppState, run: &Value) -> (u16, Value) {
    let id = str_at(run, "id").unwrap_or("").to_string();
    let repo_id = str_at(run, "repoId").unwrap_or("").to_string();
    let dir = s.config_dir.clone();
    let manager = match blocking(move || standingstore::manager_of_run(&dir, &id, now_ms())).await {
        Ok(m) => m,
        Err(e) => return (e.status(), json!({ "error": e.message() })),
    };
    let cover = match &manager {
        Some(m) => Cover::Repos(m.repos.clone()),
        None if !is_goal_anchor(&repo_id) => Cover::Repos(vec![repo_id]),
        None => Cover::Busy,
    };
    let status = status_of(s, cover, manager.as_ref()).await;
    (200, serde_json::to_value(status).unwrap_or(Value::Null))
}

/* ---------- what a goal asks of the records ---------- */

/// The block a goal's brief gains under manager `id`: who it is, its
/// memory and its earlier goals.
pub(crate) async fn brief_block(s: &AppState, id: &str) -> Result<String, StandingError> {
    let (dir, id) = (s.config_dir.clone(), id.to_string());
    blocking(move || standingstore::brief_block(&dir, &id, now_ms())).await
}

/// The manager a new goal names, as the goal form checks it: an unknown id
/// is 400 in `NO_MANAGER`'s words, a manager with a goal going 409 in the
/// spec's, and a record that will not read its own status.
pub(crate) async fn for_new_goal(s: &AppState, id: &str) -> Result<ManagerRecord, (u16, String)> {
    let (dir, want) = (s.config_dir.clone(), id.to_string());
    let record = match blocking(move || standingstore::record(&dir, &want, now_ms())).await {
        Ok(r) => r,
        Err(StandingError::NotFound(_)) => return Err((400, NO_MANAGER.into())),
        Err(e) => return Err((e.status(), e.message().to_string())),
    };
    match canopy_core::standing::goal_going(&record) {
        Some(words) => Err((409, words)),
        None => Ok(record),
    }
}

/// A goal's run has started under manager `id`: the goal goes on its
/// record with its text. The start drains the runner's hooks before it
/// answers, so a run that ended at once has already passed `run_ended`; it
/// is ended here, or the manager would hold a live goal until a restart.
pub(crate) async fn goal_started(s: &AppState, id: &str, run_id: &str, goal: &str) {
    let (dir, mid, run, text) = (
        s.config_dir.clone(),
        id.to_string(),
        run_id.to_string(),
        goal.to_string(),
    );
    let added = blocking(move || standingstore::add_goal(&dir, &mid, &run, &text, now_ms())).await;
    if let Err(e) = added {
        eprintln!(
            "standing managers: goal {run_id} started under {id}, but it is not on the manager's record: {e}"
        );
        return;
    }
    let ended = match s.runs.runner.get(run_id) {
        Some(r) if r.status.active() => None,
        Some(r) => Some(r.tasks.unwrap_or_default()),
        None => Some(vec![]),
    };
    match ended {
        Some(tasks) => goal_ended(s, run_id, tasks).await,
        None => tell(s).await,
    }
}

/// A coordinator's run ended: its manager's live goal of it gets its end and
/// its cards counted by state. Nothing for a run no manager has a live goal
/// of.
pub(crate) async fn goal_ended(s: &AppState, run_id: &str, tasks: Vec<Value>) {
    let (dir, run) = (s.config_dir.clone(), run_id.to_string());
    match blocking(move || standingstore::end_goal(&dir, &run, now_ms(), &tasks)).await {
        Ok(Some(_)) => tell(s).await,
        Ok(None) => {}
        Err(e) => eprintln!("standing managers: goal {run_id} ended, but its record was not: {e}"),
    }
}

/// At startup every goal still open ends, since a coordinator never
/// survives a restart. How many it ended.
pub(crate) async fn close_open_goals(s: &AppState) -> usize {
    let dir = s.config_dir.clone();
    match blocking(move || standingstore::close_open_goals(&dir, now_ms())).await {
        Ok(0) => 0,
        Ok(n) => {
            eprintln!(
                "standing managers: {n} {} left open by the last server ended",
                if n == 1 { "goal" } else { "goals" }
            );
            tell(s).await;
            n
        }
        Err(e) => {
            eprintln!("standing managers: the goals left open could not be ended: {e}");
            0
        }
    }
}

/// `POST /api/coordinator/remember` past its run's check: a line the goal of
/// `run` proposes for its manager's memory. 201 with the proposal, 200 when
/// the line is known already, and the store's refusals.
pub(crate) async fn remember(s: &AppState, run: &str, text: &str) -> (u16, Value) {
    let (dir, run, text) = (s.config_dir.clone(), run.to_string(), text.to_string());
    match blocking(move || standingstore::propose_for_run(&dir, &run, &text, now_ms())).await {
        Ok(Proposed::Added(p)) => {
            tell(s).await;
            (
                201,
                json!({ "ok": true, "proposal": { "id": p.id, "text": p.text, "at": p.at } }),
            )
        }
        Ok(Proposed::Known) => (200, json!({ "ok": true, "known": true })),
        Err(e) => (e.status(), json!({ "error": e.message() })),
    }
}

/* ---------- the routes a person calls ---------- */

/// A body or query refused before the store is asked: the status and the
/// words it answers with.
struct No(u16, &'static str);

impl IntoResponse for No {
    fn into_response(self) -> Response {
        refusal(self.0, self.1)
    }
}

fn caller_of(c: &Option<Extension<GateCaller>>) -> Option<Caller> {
    crate::runs::caller_of(c)
}

/// The body as a JSON object, or the answer that refuses it.
async fn body_of(req: Request) -> Result<Map<String, Value>, No> {
    let (parts, body) = req.into_parts();
    let Some(bytes) = crate::body::body_up_to(&parts.headers, body, MAX_BODY).await else {
        return Err(No(413, "body too large"));
    };
    crate::routes::object_body(&bytes).map_err(|_| No(400, "the body must be a JSON object"))
}

/// A manager's id from a query or a body: anything but a string with
/// something in it is refused.
fn id_in(v: Option<&str>) -> Result<String, No> {
    match v.map(js_trim).filter(|v| !v.is_empty()) {
        Some(id) => Ok(id.to_string()),
        None => Err(No(400, "id is required")),
    }
}

fn body_id(b: &Map<String, Value>) -> Result<String, No> {
    id_in(b.get("id").and_then(Value::as_str))
}

/// A whole number of zero or more, as JSON or a query writes it.
fn whole(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| {
        v.as_f64()
            .filter(|n| n.is_finite() && *n >= 0.0 && n.fract() == 0.0 && *n <= u64::MAX as f64)
            .map(|n| n as u64)
    })
}

/// A body's `name` when it has one: a string, else refused.
fn name_in(b: &Map<String, Value>) -> Result<Option<String>, No> {
    match b.get("name") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(n)) => Ok(Some(n.clone())),
        Some(_) => Err(No(400, "name must be a string")),
    }
}

/// A body's `repos` when it has them: a list of repo ids, else refused.
fn repos_in(b: &Map<String, Value>) -> Result<Option<Vec<String>>, No> {
    let refused = || No(400, "repos must be a list of repo ids");
    match b.get("repos") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(list)) => list
            .iter()
            .map(|v| v.as_str().map(str::to_string).ok_or_else(refused))
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
        Some(_) => Err(refused()),
    }
}

/// The answer to a change that came back as `T`, with the frame sent first
/// when it succeeded.
async fn changed<T: serde::Serialize>(
    s: &AppState,
    got: Result<T, StandingError>,
    status: StatusCode,
    wrap: impl FnOnce(Value) -> Value,
) -> Response {
    match got {
        Ok(v) => {
            tell(s).await;
            reply(status, wrap(serde_json::to_value(v).unwrap_or(Value::Null)))
        }
        Err(e) => refused(&e),
    }
}

fn as_manager(v: Value) -> Value {
    json!({ "manager": v })
}

/// `GET /api/managers`.
async fn list(State(s): State<Arc<AppState>>) -> Response {
    let dir = s.config_dir.clone();
    match blocking(move || standingstore::list(&dir, now_ms())).await {
        Ok(managers) => ok(json!({ "managers": managers })),
        Err(e) => refused(&e),
    }
}

/// `POST /api/managers {name, repos}`.
async fn create(State(s): State<Arc<AppState>>, req: Request) -> Response {
    let b = match body_of(req).await {
        Ok(b) => b,
        Err(r) => return r.into_response(),
    };
    let (name, repos) = match (name_in(&b), repos_in(&b)) {
        (Ok(n), Ok(r)) => (n.unwrap_or_default(), r.unwrap_or_default()),
        (Err(r), _) | (_, Err(r)) => return r.into_response(),
    };
    let known = s.result.read().await.repos.clone();
    let (dir, root) = (s.config_dir.clone(), s.root.clone());
    let got =
        blocking(move || standingstore::create(&dir, &name, &repos, &known, &root, now_ms())).await;
    changed(&s, got, StatusCode::CREATED, as_manager).await
}

/// `PATCH /api/managers {id, name?, repos?}`. With neither, the manager as
/// it stands, and nothing written.
async fn edit(State(s): State<Arc<AppState>>, req: Request) -> Response {
    let b = match body_of(req).await {
        Ok(b) => b,
        Err(r) => return r.into_response(),
    };
    let (id, name, repos) = match (body_id(&b), name_in(&b), repos_in(&b)) {
        (Ok(i), Ok(n), Ok(r)) => (i, n, r),
        (Err(r), _, _) | (_, Err(r), _) | (_, _, Err(r)) => return r.into_response(),
    };
    let dir = s.config_dir.clone();
    if name.is_none() && repos.is_none() {
        return match blocking(move || standingstore::get(&dir, &id, now_ms())).await {
            Ok(m) => ok(as_manager(serde_json::to_value(m).unwrap_or(Value::Null))),
            Err(e) => refused(&e),
        };
    }
    let known = s.result.read().await.repos.clone();
    let root = s.root.clone();
    let got = blocking(move || {
        standingstore::edit(
            &dir,
            &id,
            name.as_deref(),
            repos.as_deref(),
            &known,
            &root,
            now_ms(),
        )
    })
    .await;
    changed(&s, got, StatusCode::OK, as_manager).await
}

/// `DELETE /api/managers?id=`: the folder moved under `managers/.removed/`.
/// Holds `goal_turn` so a remove cannot land between a new goal's check and
/// its `goal_started` write.
async fn remove(State(s): State<Arc<AppState>>, uri: Uri) -> Response {
    let id = match id_in(crate::routes::param(&uri, "id").as_deref()) {
        Ok(id) => id,
        Err(r) => return r.into_response(),
    };
    let _held = s.managers.goal_turn.lock().await;
    let dir = s.config_dir.clone();
    let got = blocking(move || standingstore::remove(&dir, &id, now_ms())).await;
    changed(&s, got, StatusCode::OK, |_| json!({ "ok": true })).await
}

/// `GET /api/managers/status?id=`.
async fn status(State(s): State<Arc<AppState>>, uri: Uri) -> Response {
    let id = match id_in(crate::routes::param(&uri, "id").as_deref()) {
        Ok(id) => id,
        Err(r) => return r.into_response(),
    };
    let dir = s.config_dir.clone();
    let record = match blocking(move || standingstore::record(&dir, &id, now_ms())).await {
        Ok(r) => r,
        Err(e) => return refused(&e),
    };
    let answer = status_of(&s, Cover::Repos(record.repos.clone()), Some(&record)).await;
    ok(serde_json::to_value(answer).unwrap_or(Value::Null))
}

/// `GET /api/managers/memory?id=[&version=n]`.
async fn memory(State(s): State<Arc<AppState>>, uri: Uri) -> Response {
    let id = match id_in(crate::routes::param(&uri, "id").as_deref()) {
        Ok(id) => id,
        Err(r) => return r.into_response(),
    };
    let version = match crate::routes::param(&uri, "version") {
        None => None,
        Some(v) => match js_trim(&v).parse::<u64>() {
            Ok(n) => Some(n),
            Err(_) => return refusal(400, "version must be a version number"),
        },
    };
    let dir = s.config_dir.clone();
    match blocking(move || standingstore::read_memory(&dir, &id, version, now_ms())).await {
        Ok(m) => ok(serde_json::to_value(m).unwrap_or(Value::Null)),
        Err(e) => refused(&e),
    }
}

/// `PUT /api/managers/memory {id, text, base}`.
async fn save(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    req: Request,
) -> Response {
    let by = by_of(&s, caller_of(&caller).as_ref());
    let b = match body_of(req).await {
        Ok(b) => b,
        Err(r) => return r.into_response(),
    };
    let id = match body_id(&b) {
        Ok(id) => id,
        Err(r) => return r.into_response(),
    };
    let Some(text) = b.get("text").and_then(Value::as_str).map(str::to_string) else {
        return refusal(400, "text must be a string");
    };
    let Some(base) = b.get("base").and_then(whole) else {
        return refusal(400, "base must be the version the text was read at");
    };
    let dir = s.config_dir.clone();
    let got =
        blocking(move || standingstore::save_memory(&dir, &id, &text, base, &by, now_ms())).await;
    changed(&s, got, StatusCode::OK, |v| v).await
}

/// `POST /api/managers/memory/undo {id}`.
async fn undo(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    req: Request,
) -> Response {
    let by = by_of(&s, caller_of(&caller).as_ref());
    let id = match body_of(req).await.and_then(|b| body_id(&b)) {
        Ok(id) => id,
        Err(r) => return r.into_response(),
    };
    let dir = s.config_dir.clone();
    let got = blocking(move || standingstore::undo_memory(&dir, &id, &by, now_ms())).await;
    changed(&s, got, StatusCode::OK, |v| v).await
}

/// `POST /api/managers/memory/restore {id, version}`.
async fn restore(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    req: Request,
) -> Response {
    let by = by_of(&s, caller_of(&caller).as_ref());
    let b = match body_of(req).await {
        Ok(b) => b,
        Err(r) => return r.into_response(),
    };
    let id = match body_id(&b) {
        Ok(id) => id,
        Err(r) => return r.into_response(),
    };
    let Some(n) = b.get("version").and_then(whole) else {
        return refusal(400, "version must be a version number");
    };
    let dir = s.config_dir.clone();
    let got = blocking(move || standingstore::restore_memory(&dir, &id, n, &by, now_ms())).await;
    changed(&s, got, StatusCode::OK, |v| v).await
}

/// `POST /api/managers/proposed {id, proposal, keep}`: keep or drop a line a
/// goal proposed. While the manager has a goal going, its chat hears which.
async fn settle(State(s): State<Arc<AppState>>, req: Request) -> Response {
    let b = match body_of(req).await {
        Ok(b) => b,
        Err(r) => return r.into_response(),
    };
    let id = match body_id(&b) {
        Ok(id) => id,
        Err(r) => return r.into_response(),
    };
    let Some(proposal) = b
        .get("proposal")
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
    else {
        return refusal(400, "proposal must be a proposed line's id");
    };
    let Some(keep) = b.get("keep").and_then(Value::as_bool) else {
        return refusal(400, "keep must be true or false");
    };
    let dir = s.config_dir.clone();
    let got =
        blocking(move || standingstore::settle_proposal(&dir, &id, &proposal, keep, now_ms()))
            .await;
    match got {
        Ok(settled) => {
            if let Some(run) = &settled.live_run {
                s.coordinator
                    .hub
                    .tell(run, settle_note(keep, &settled.proposal.text));
            }
            tell(&s).await;
            ok(as_manager(
                serde_json::to_value(settled.manager).unwrap_or(Value::Null),
            ))
        }
        Err(e) => refused(&e),
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/api/managers",
            get(list)
                .post(create)
                .patch(edit)
                .delete(remove)
                .fallback(not_found),
        )
        .route("/api/managers/status", get(status).fallback(not_found))
        .route(
            "/api/managers/memory",
            get(memory).put(save).fallback(not_found),
        )
        .route("/api/managers/memory/undo", post(undo).fallback(not_found))
        .route(
            "/api/managers/memory/restore",
            post(restore).fallback(not_found),
        )
        .route("/api/managers/proposed", post(settle).fallback(not_found))
}

#[cfg(test)]
mod tests;
