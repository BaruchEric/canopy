//! Runs in canopy-server (the run routes of src/server/index.ts): the
//! runner (`canopy_core::runner`) on its drivers, its changes on the
//! event stream as `run` and `run-gone` frames, each run's transcript under
//! `<config>/runs` (`canopy_core::runlog`), and the routes the page and
//! the CLI call.
//!
//! Each route, and which way it goes:
//! - `GET /api/runs` lists the live runs; `?kept=1` the kept transcripts,
//!   newest end first. `DELETE /api/runs?id=` dismisses an ended run.
//! - `GET /api/runs/<id>` is a live run, else its kept record (404 when
//!   neither). `/export` is its markdown, with where a landed or sent-back
//!   branch went from the landing hub, while that hub keeps the records
//!   (or none is on disk) and still answers, and no PR record is on disk
//!   (the PR watch says where a PR'd branch went), else 500 or 503 naming
//!   why (`runlog_refusal`).
//!   `/replay` folds a kept wire (`canopy_core::wirereplay`) and redacts it
//!   again with the current secrets.
//! - `POST /api/runs/prune` prunes the kept transcripts past the sweep's
//!   transcript span under the same quiet (the runs it holds are the live
//!   runs and the transcripts still being written), else the same refusal.
//! - `POST /api/repos/run?id=` starts a run in the repo's checkout or on a
//!   branch of its own (`branches.rs`: a propose run goes on one by default
//!   where the repo has a main or master to cut from), on the harness its
//!   route names: Claude Code, codex (`codexrun.rs`, the app-server's
//!   JSON-RPC) or Antigravity (`antigravity.rs`, ACP to `agy acp`), each
//!   driver hearing canopy's version from package.json in its handshake. A
//!   priority other than interactive asks the capacity hub's governor. It
//!   answers 500 where the start needs a file that will not read: a kit.json
//!   (`runstart.rs`). A group (`times`
//!   over 1) starts through `branches.rs`. One run may name the `harness`
//!   or the `profile` it starts with, over the repo's route and the default
//!   loadouts (FR-091). A start takes the loadout it
//!   names, or the one kit.json's defaults hand it (`runstart.rs`,
//!   `loadouts.rs`). A start that asks for canopy's tools, or whose route's
//!   settings do, holds them (`runstart.rs`: a run token and its mcp.json,
//!   which codex takes as `-c` lines and agy through session setup); the
//!   token and the file go when the run ends or is let go, and at the next
//!   start of the server. A `coordinate` start is `coordrunner.rs`'s
//!   `start_coordinator`, through the coordinator's own runner, with the Bun
//!   server's refusals. A branch that opens a
//!   PR once ready starts. Local open refusals reach the landing queue as
//!   held notices; a branch eligible for GitHub still needs the live watch.
//!   The remembered rules (`remembered.rs`) answer a run's permissions.
//! - `POST /api/runs/answer` settles a prompt; an allow that remembers
//!   keeps its rule first, refused as the Bun server refuses it (409 for a
//!   rule the page did not offer or that does not cover the prompt, 400 for
//!   a scope the run has not), tells the pages, and lets every run's
//!   waiting permission the new rule covers through.
//!   `stop`, `say`, `interrupt`, `name` and `model` are
//!   the runner's, with the Bun server's refusals and statuses. `side`
//!   starts a side question under the same conditions as a start. `child`
//!   starts a branch run in the parent's repo at low priority, under a
//!   start's conditions, holding canopy's tools when its parent does.
//!   `fork` starts the fork of a finished run on a branch of its own
//!   (`fork.rs`).
//! - A body that must be an object (`objectBody`, read through
//!   `routes.rs`'s `object_body` as the landing routes read theirs) answers
//!   400 "malformed body" where serde cannot hold it: a lone surrogate, a
//!   number past what a double holds.
//!
//! The stall watchdog runs every minute, as the Bun server's `StallHub`
//! does (`stalls.rs`, with its resume of a stopped branch run through
//! `branches.rs`'s `start_branch_fix`).
//!
//! A run's change goes to the hubs as the Bun server's `onChange` sends it
//! (`branches.rs`): the capacity hub at once, then, on one ordered task,
//! the flows, the landing queue, the groups, the live collisions, the PR
//! watch, the trigger engine, the coordinator hub, the work ledger and the
//! repos' checks, and for a coordinate run that ended its token, its folder
//! and, where it failed before it planned a card, its goal's files
//! (`coordrunner.rs`). A run let go takes its coordinator's folder too. A
//! run's own count of the plan's windows reaches the capacity hub
//! (`on_heard`), on any harness. Left out: the cost ledger's row per
//! result, keep-awake's count and tailchan's card, none of which runs here.
//! A run's end reads its repo's status again and sends the card as a
//! `repo` frame, as `freshStatus` does, without the own remotes' tips; the
//! live collisions hear the fresh status.
//! The SSE channel holds 1,024 frames for a slow page, where it held 64.

mod files;

use crate::routes::BunJson;
use axum::extract::{Path, State};
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Router};
use canopy_auth::rights::CallerKind;
use canopy_core::driver::{AnswerError, BoxFut, RunDriver};
use canopy_core::redact::redact_line;
use canopy_core::route::{
    AgentScope, LaunchPick, Routing, launch_pick, resolve_agent, resolve_claude,
};
use canopy_core::runlog::{
    DiskRunLogger, DiskRunLoggerOpts, RunLogger, is_run_id, list_kept, prune_kept, read_kept_run,
    read_wire,
};
use canopy_core::runnamer::{Namer, NamerOpts};
use canopy_core::runner::{RunError, Runner, RunnerHooks, RunnerOptions};
use canopy_core::runtypes::{Run, RunAnswer, parse_answer};
use canopy_core::types::Repo;
use canopy_core::wirereplay::{ReplayOptions, redact_replay, replay_wire};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;
use tokio::sync::broadcast;

use crate::app::AppState;
use crate::gate::GateCaller;
use crate::routes::{cannot_answer, not_found};

/// The runner and the transcripts it writes.
pub struct Runs {
    pub runner: Runner,
    pub logger: Arc<DiskRunLogger>,
    pub dir: String,
    /// the driver a run gets in place of Claude Code's own, for tests
    #[cfg_attr(not(test), allow(dead_code))]
    pub driver: DriverSlot,
    /// kit.json, whose defaults may hand a start a loadout (`kit_path`)
    pub kit: std::sync::Mutex<String>,
    /// the rules an allow said to remember, answering runs' permissions
    /// (`remembered.rs`)
    pub remembered: Arc<canopy_core::remember::RememberedRules>,
    /// what a run's own token and files need of the served process
    /// (`runtools.rs`)
    pub tools: Arc<crate::runtools::ToolsHub>,
    /// kit.json's loadouts and this backend's providers (`loadouts.rs`)
    pub loadouts: Arc<crate::loadouts::LoadoutsHub>,
    /// Claude Code's config folder, where a fork's cut transcript is placed
    /// (`fork.rs`); a test names its own
    pub claude_home: std::sync::Mutex<String>,
    /// filled once the server is built (app.rs): the verb of the workflow
    /// going in a checkout, from the flows hub
    pub slots: RunSlots,
}

/// What the runner reaches that is made after it.
#[derive(Clone, Default)]
pub struct RunSlots {
    pub workflow: Arc<std::sync::OnceLock<canopy_core::runner::WorkflowFn>>,
}

/// A stand-in driver factory, set by a test.
pub type DriverSlot = Arc<std::sync::Mutex<Option<canopy_core::runner::DriverFactory>>>;

/// What the runner's hooks come back to (`branches.rs`): the served state
/// and the ordered task that hears each change.
pub struct RunWire {
    pub me: crate::branches::Me,
    pub hooks: Arc<crate::branches::HookQueue>,
    /// the coordinator's runner, which a coordinate run starts through
    pub coord: Arc<crate::coordrunner::CoordServer>,
}

fn refuse(status: u16, error: impl Into<String>) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        BunJson(json!({ "error": error.into() })),
    )
        .into_response()
}

fn ok(v: Value) -> Response {
    BunJson(v).into_response()
}

fn created(v: Value) -> Response {
    (StatusCode::CREATED, BunJson(v)).into_response()
}

/// A start or a steer refused, as the Bun server's routes answer it.
fn run_error(e: RunError, steering: bool) -> Response {
    match e {
        RunError::UnknownRun(_) if steering => refuse(404, "no such run"),
        RunError::Steer(m) if steering => refuse(409, m),
        RunError::CapacityHeld { message, until } => (
            StatusCode::CONFLICT,
            BunJson(json!({ "error": message, "until": until })),
        )
            .into_response(),
        RunError::StageAway(m) => refuse(503, m),
        other => refuse(500, other.message()),
    }
}

impl Runs {
    /// The runner, its logger and its hooks: every change goes out as a
    /// `run` frame, a run let go as `run-gone`, and an ended run's repo is
    /// read again through `status`.
    pub fn new(
        root: &str,
        config_dir: &str,
        events: broadcast::Sender<String>,
        backend: String,
        status: canopy_core::runner::StatusHook,
        stages: Arc<crate::stages::StageRuntime>,
        wire: RunWire,
    ) -> Runs {
        let dir = canopy_core::pathx::join(config_dir, "runs");
        let logger = Arc::new(DiskRunLogger::new(DiskRunLoggerOpts {
            dir: Some(dir.clone()),
            applied_file: Some(canopy_core::pathx::join(config_dir, "secrets-applied.json")),
            ..Default::default()
        }));
        let (changes, gone) = (events.clone(), events);
        let slots = RunSlots::default();
        let RunWire {
            me,
            hooks: queue,
            coord,
        } = wire;
        let coord_away = coord.clone();
        let drained = crate::branches::HookQueue::drain_fn(&queue);
        let drained_end = drained.clone();
        let change_me = me.clone();
        let tools = Arc::new(crate::runtools::ToolsHub::new(config_dir));
        let loadouts = Arc::new(crate::loadouts::LoadoutsHub::new(config_dir, &backend));
        let (ended_tools, gone_tools) = (tools.clone(), tools.clone());
        let hooks = RunnerHooks {
            on_change: Arc::new(move |run: &Run| {
                crate::branches::on_run_change(&change_me, &changes, &queue, run);
                // a run's token and its mcp.json live exactly as long as it
                // does (FR-038), and a loadout run's settings file with them
                // (FR-065)
                if (run.canopy_tools || run.equip.is_some()) && !run.active() {
                    ended_tools.drop_run(&run.id);
                }
            }),
            on_gone: Arc::new(move |id: &str| {
                let _ = gone.send(json!({ "type": "run-gone", "id": id }).to_string());
                gone_tools.drop_run(id);
                // a coordinator's folder goes with its run
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    let id = id.to_string();
                    rt.spawn(async move { crate::coordrunner::drop_coord_folder(&id).await });
                }
            }),
            on_heard: Some(crate::branches::on_heard(me.clone())),
            status: Some(status),
            branch_state: Some(crate::branches::branch_state()),
        };
        // Off under test as the Bun server's is (NODE_ENV=test, which a bun
        // test that starts this binary passes down), and always in this
        // crate's own tests: cargo sets no NODE_ENV, and each run a test
        // started asked the user's real claude for a name, 83 model calls a
        // cargo test on 2026-12-01, each one a scan card in the registry.
        let names_off = cfg!(test)
            || std::env::var("NODE_ENV").is_ok_and(|v| v == "test")
            || std::env::var("CANOPY_RUN_NAMES").is_ok_and(|v| v == "0");
        let namer: Option<canopy_core::runner::NamerFn> = (!names_off).then(|| {
            let n = Arc::new(Namer::new(NamerOpts::default()));
            Arc::new(move |text: String| -> BoxFut<Option<String>> {
                let n = n.clone();
                Box::pin(async move { n.name(text).await })
            }) as canopy_core::runner::NamerFn
        });
        let logger_dyn: Arc<dyn RunLogger> = logger.clone();
        let driver: DriverSlot = Arc::default();
        let slot = driver.clone();
        let version = canopy_core::version::read_version(&canopy_core::version::canopy_dir())
            .unwrap_or_else(|| "0".into());
        let at = version.clone();
        let root_stage = root.to_string();
        let remembered = Arc::new(canopy_core::remember::RememberedRules::new(
            &canopy_core::pathx::join(config_dir, "remembered.json"),
        ));
        let stages_exec = stages.clone();
        let stages_away = stages;
        let runner = Runner::new(
            hooks,
            RunnerOptions {
                log: Some(logger_dyn),
                driver: Some(Arc::new(move |h: &str| -> Arc<dyn RunDriver> {
                    let swapped = slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    match swapped {
                        Some(make) => make(h),
                        None => {
                            canopy_core::runner::default_driver_with(h, &at, Some(drained.clone()))
                        }
                    }
                })),
                backend: Some(backend),
                version: Some(version),
                stage: Some(Arc::new(move |r: &Repo| {
                    canopy_core::scan::is_seed_path(&root_stage, &r.path)
                })),
                stage_exec: Some(Arc::new(move || stages_exec.stage_for())),
                stage_away: Some(Arc::new(move || stages_away.stage_away())),
                coord_exec: Some(Arc::new(move || coord.exec())),
                coord_away: Some(Arc::new(move || coord_away.away())),
                heard: Some(drained_end),
                quiet_wait_ms: None,
                remembered: Some(crate::remembered::factory(remembered.clone())),
                may: Some(crate::branches::may(me)),
                namer,
                workflow: Some({
                    let workflow = slots.workflow.clone();
                    Arc::new(move |repo: &str| workflow.get().and_then(|f| f(repo)))
                }),
            },
        );
        Runs {
            runner,
            logger,
            dir,
            driver,
            kit: std::sync::Mutex::new(crate::settings_reads::kit_path()),
            remembered,
            tools,
            loadouts,
            claude_home: std::sync::Mutex::new(canopy_core::sessions::claude_home()),
            slots,
        }
    }

    /// The kept transcripts a crash left open, closed as the Bun server's
    /// first read of them does (`closeOpen`), before anything is served.
    pub async fn recover(&self) {
        let dir = self.dir.clone();
        let logger = self.logger.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(privacy) = logger.current_secrets(&[]) {
                canopy_core::runlog::close_open(
                    &dir,
                    &|_id: &str| None,
                    &privacy,
                    canopy_core::types::now_ms(),
                );
            }
        })
        .await;
    }
}

/// `freshStatus`: the repo's status read again, put on its card and sent as
/// a `repo` frame; None when the repo is gone or will not read.
pub async fn fresh_status(s: &AppState, repo_id: &str) -> Option<canopy_core::types::RepoStatus> {
    read_status(s, repo_id, true).await
}

/// The read behind `fresh_status`. `outcome` is off for the read a held
/// seed asked for later (`scheduleRefresh` in `src/server/index.ts`), which
/// puts the status on the card and leaves the seed's mirror alone.
pub async fn read_status(
    s: &AppState,
    repo_id: &str,
    outcome: bool,
) -> Option<canopy_core::types::RepoStatus> {
    let repo = {
        let result = s.result.read().await;
        result.repos.iter().find(|r| r.id == repo_id).cloned()
    }?;
    // a busy seed keeps its last status and is read once it is quiet: the
    // caller judges on no status, never on a reading from before the run
    if crate::stages::busy_seed(&repo) {
        s.stages.read_later(s, repo_id);
        return None;
    }
    let fresh = canopy_core::scan::refresh_repo(&repo, Some(s.own_remotes.tips(&repo.path))).await;
    // the read itself was refused: the seed went busy meanwhile, or its
    // stage runner could not read it
    if canopy_core::seedgit::seed_held(fresh.error.as_deref()) {
        s.stages.read_later(s, repo_id);
        return None;
    }
    let next = {
        let mut result = s.result.write().await;
        let i = result.repos.iter().position(|r| r.id == repo_id)?;
        let now = &mut result.repos[i];
        now.status = fresh.status.clone();
        now.error = fresh.error.clone();
        now.clone()
    };
    let _ = s
        .events
        .send(json!({ "type": "repo", "repo": &next }).to_string());
    s.branches
        .changed(crate::branches::Change::Repo(Box::new(next.clone())));
    // a run's or a flow's outcome read: the seed's mirror follows it
    if outcome {
        s.inc_keeper.sync_mirror(&next.path);
    }
    next.status
}

/// The runner's `status` hook over the state it is handed once served.
pub fn status_hook(
    me: Arc<std::sync::OnceLock<std::sync::Weak<AppState>>>,
) -> canopy_core::runner::StatusHook {
    Arc::new(
        move |repo_id: String| -> BoxFut<Option<canopy_core::types::RepoStatus>> {
            let me = me.clone();
            Box::pin(async move {
                let s = me.get()?.upgrade()?;
                fresh_status(&s, &repo_id).await
            })
        },
    )
}

/// Why an export or a prune cannot answer, with its status: both read the
/// landing queue, the groups and the PR watch, so one whose records will
/// not read (500) or that another canopy keeps (503) stops them. None when
/// they can.
fn runlog_refusal(s: &AppState) -> Option<(StatusCode, String)> {
    let broken = |why: String| Some((StatusCode::INTERNAL_SERVER_ERROR, why));
    if let Some(why) = s.landing.unsure_why() {
        return broken(format!("the landing queue stopped: {why}"));
    }
    if let Some(why) = s.prs.unsure_why() {
        return broken(format!("the PR watch stopped: {why}"));
    }
    if s.groups.unsure() {
        return broken("a group record will not read".into());
    }
    let has = |sub: &str| crate::routes::has_json(&canopy_core::pathx::join(&s.config_dir, sub));
    let landing =
        has("landing") || has("landing/runs") || has("landing/queue") || has("landing/groups");
    if (has("prs") && !s.prs.keeps()) || (landing && !s.landing.keeping()) {
        return Some((
            StatusCode::SERVICE_UNAVAILABLE,
            "this server does not keep the landing or PR records".into(),
        ));
    }
    None
}

/// `where` in the export: a branch landed or sent back, from the queue,
/// else its PR watch.
fn export_place(s: &AppState, run: &Run) -> Option<String> {
    let origin = run
        .branch
        .as_ref()
        .map_or_else(|| run.id.clone(), |b| b.origin.clone());
    let info = s.landing.info();
    if let Some(entry) = canopy_core::js::list_at(&info, "entries")
        .iter()
        .find(|e| canopy_core::js::field(e, "id") == origin)
    {
        if canopy_core::js::str_at(entry, "state") == Some("landed") {
            return Some(format!(
                "landed on {}",
                canopy_core::js::field(entry, "target")
            ));
        }
        if canopy_core::landing::sent_back(entry) {
            return Some(format!(
                "sent back: {}",
                canopy_core::js::str_at(entry, "reason").unwrap_or("")
            ));
        }
    }
    if let Some(pr) = s
        .prs
        .info()
        .into_iter()
        .find(|w| canopy_core::js::field(w, "id") == origin)
    {
        let status = pr
            .get("state")
            .and_then(|st| canopy_core::js::str_at(st, "status"))
            .unwrap_or("unknown");
        return Some(format!(
            "PR #{} {status}",
            canopy_core::js::field(&pr, "number")
        ));
    }
    None
}

fn query(uri: &Uri, key: &str) -> Option<String> {
    form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

/// `objectBody()` (`routes.rs`): a JSON object, else the Bun server's 400.
pub(crate) fn object_body(body: &[u8]) -> Result<serde_json::Map<String, Value>, Box<Response>> {
    crate::routes::object_body(body).map_err(|_| Box::new(refuse(400, "malformed body")))
}

/// `req.json()` read as the routes that take it unchecked read it: a body
/// that is not JSON is Bun's 500.
pub(crate) fn json_body(body: &[u8]) -> Result<Value, Box<Response>> {
    serde_json::from_slice::<Value>(body).map_err(|_| Box::new(refuse(500, "Failed to parse JSON")))
}

pub(crate) fn caller_of(c: &Option<Extension<GateCaller>>) -> Option<canopy_auth::Caller> {
    c.as_ref().and_then(|Extension(GateCaller(c, _))| c.clone())
}

/// `isPerson`.
fn is_person(c: &Option<canopy_auth::Caller>) -> bool {
    canopy_auth::is_person(c.as_ref().map(|c| c.kind))
}

/// `byWhom`: the person a call is made by.
pub(crate) fn by_whom(c: &Option<canopy_auth::Caller>) -> String {
    c.as_ref()
        .and_then(|c| c.user.clone())
        .or_else(|| crate::actor::actor().map(|a| a.person))
        .unwrap_or_else(|| canopy_core::people::OWNER_ID.to_string())
}

/// `deviceNameOf`: the device a browser said it is, while it is on the stream.
pub(crate) fn device_name_of(s: &AppState, client: Option<&Value>) -> Option<String> {
    let id = client.and_then(Value::as_str)?;
    s.presence
        .devices()
        .into_iter()
        .find(|d| d.get("id").and_then(Value::as_str) == Some(id))
        .and_then(|d| d.get("name").and_then(Value::as_str).map(String::from))
}

/// `GET /api/runs`, with `?kept=1` the kept transcripts.
async fn list(State(s): State<Arc<AppState>>, uri: Uri) -> Response {
    if query(&uri, "kept").as_deref() == Some("1") {
        let dir = s.runs.dir.clone();
        let mut heads = tokio::task::spawn_blocking(move || list_kept(&dir))
            .await
            .unwrap_or_default();
        heads.sort_by_key(|h| std::cmp::Reverse(h.ended));
        return ok(serde_json::to_value(heads).unwrap_or(Value::Null));
    }
    ok(serde_json::to_value(s.runs.runner.list()).unwrap_or(Value::Null))
}

/// `DELETE /api/runs?id=`.
async fn dismiss(State(s): State<Arc<AppState>>, uri: Uri) -> Response {
    match s
        .runs
        .runner
        .dismiss(&query(&uri, "id").unwrap_or_default())
    {
        Ok(()) => ok(json!({ "ok": true })),
        Err(e) => run_error(e, false),
    }
}

/// A live run, else its kept record.
async fn found(s: &AppState, id: &str) -> Option<Run> {
    if let Some(r) = s.runs.runner.get(id) {
        return Some(r);
    }
    let (dir, id) = (s.runs.dir.clone(), id.to_string());
    tokio::task::spawn_blocking(move || read_kept_run(&dir, &id))
        .await
        .ok()
        .flatten()
}

/// `GET /api/runs/<id>(/export|/replay)`.
async fn one(
    State(s): State<Arc<AppState>>,
    Path(rest): Path<String>,
    method: Method,
    uri: Uri,
) -> Response {
    let (id, tail) = match rest.split_once('/') {
        Some((id, t)) => (id.to_string(), Some(t.to_string())),
        None => (rest.clone(), None),
    };
    if let Some(t) = &tail
        && t != "export"
        && t != "replay"
    {
        return not_found().await;
    }
    if !is_run_id(&id) {
        return refuse(404, "no run by that id");
    }
    let Some(run) = found(&s, &id).await else {
        return refuse(404, "no run by that id");
    };
    match tail.as_deref() {
        None => ok(serde_json::to_value(&run).unwrap_or(Value::Null)),
        Some("replay") => {
            if !run.kept && run.active() {
                return refuse(409, "the run is still going");
            }
            let (dir, id) = (s.runs.dir.clone(), id.clone());
            let lines = tokio::task::spawn_blocking(move || read_wire(&dir, &id))
                .await
                .ok()
                .flatten();
            let Some(lines) = lines else {
                return refuse(404, "no wire is kept for that run");
            };
            let secrets = match s.runs.logger.current_secrets(&[]) {
                Ok(p) => p.secrets,
                Err(_) => return refuse(503, "current transcript secrets are unavailable"),
            };
            let repo_path = s
                .result
                .read()
                .await
                .repos
                .iter()
                .find(|repo| repo.id == run.repo_id)
                .map(|repo| repo.path.clone())
                .unwrap_or_default();
            let cwd = run
                .branch
                .as_ref()
                .map(|branch| branch.dir.clone())
                .unwrap_or(repo_path);
            let cwd = redact_line(&cwd, &secrets).0;
            let replay = replay_wire(
                &lines,
                &run,
                ReplayOptions {
                    cwd,
                    home: std::env::var("HOME").unwrap_or_default(),
                },
            );
            ok(serde_json::to_value(redact_replay(replay, &secrets)).unwrap_or(Value::Null))
        }
        _ => {
            if let Some((status, why)) = runlog_refusal(&s) {
                return cannot_answer(status, &method, &uri, &why);
            }
            let secrets = match s.runs.logger.current_secrets(&[]) {
                Ok(p) => p.secrets,
                Err(_) => return refuse(503, "current transcript secrets are unavailable"),
            };
            let repo_name = s
                .result
                .read()
                .await
                .repos
                .iter()
                .find(|r| r.id == run.repo_id)
                .map(|r| r.name.clone())
                .unwrap_or_else(|| run.repo_id.clone());
            let text = canopy_core::export::export_run(
                &run,
                &secrets,
                &canopy_core::export::ExportInfo {
                    repo_name,
                    place: export_place(&s, &run),
                    now: None,
                },
            );
            (
                [(
                    axum::http::header::CONTENT_TYPE,
                    "text/markdown; charset=utf-8",
                )],
                text,
            )
                .into_response()
        }
    }
}

/// `POST /api/runs/prune`.
async fn prune(State(s): State<Arc<AppState>>, method: Method, uri: Uri) -> Response {
    if let Some((status, why)) = runlog_refusal(&s) {
        return cannot_answer(status, &method, &uri, &why);
    }
    let raw = match crate::routes::config(&s).await {
        Ok(raw) => raw,
        Err(e) => return e.into_response(),
    };
    let span = raw
        .get("sweep")
        .and_then(|w| w.get("spans"))
        .and_then(|w| w.get("transcript"))
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n > 0.0)
        .unwrap_or(30.0 * 24.0 * 3_600_000.0);
    let mut held: HashSet<String> = s.runs.runner.pending_log_holds();
    let all = s.runs.runner.list();
    for r in &all {
        if r.active() {
            if let Some(b) = &r.branch {
                held.insert(b.origin.clone());
            }
            held.insert(r.id.clone());
        }
    }
    let landing_info = s.landing.info();
    for r in canopy_core::js::list_at(&landing_info, "runs") {
        let id = canopy_core::js::field(r, "id");
        if !id.is_empty() {
            held.insert(id);
        }
        let run_id = canopy_core::js::field(r, "runId");
        if !run_id.is_empty() {
            held.insert(run_id);
        }
    }
    // an active flow's steps' runs, as sweepFacts holds them
    s.flows.settled().await;
    for f in s.flows.flows.list() {
        if !canopy_core::types::is_flow_active(&f) {
            continue;
        }
        for st in f
            .get("steps")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(r) = st.get("runId").and_then(Value::as_str) {
                held.insert(r.to_string());
            }
        }
    }
    let prs = s.prs.info();
    for w in &prs {
        if let Some(fix_run) = w
            .get("fixing")
            .and_then(|f| canopy_core::js::str_at(f, "run"))
        {
            held.insert(fix_run.to_string());
        }
    }
    for r in &all {
        if held.contains(&r.id)
            && let Some(b) = &r.branch
        {
            held.insert(b.origin.clone());
        }
    }
    for w in &prs {
        let status = w
            .get("state")
            .and_then(|st| canopy_core::js::str_at(st, "status"));
        if status.is_none() || status == Some("open") {
            let id = canopy_core::js::field(w, "id");
            if !id.is_empty() {
                held.insert(id);
            }
        }
    }
    let dir = s.runs.dir.clone();
    let pruned = tokio::task::spawn_blocking(move || {
        prune_kept(&dir, span, &held, canopy_core::types::now_ms())
    })
    .await;
    match pruned {
        Ok(p) => ok(json!({ "removed": p.removed, "kept": p.kept })),
        Err(_) => refuse(500, "the prune failed"),
    }
}

/// What a start needs settled before the runner: the routed agent, its
/// harness here, the device and the person.
struct Routed {
    agent: Value,
}

/// The route a run takes, refused where this port cannot run it.
async fn route_for(
    s: &AppState,
    repo: &Repo,
    action: &str,
    raw: &Value,
    explicit: Option<&LaunchPick>,
) -> Result<Routed, Box<Response>> {
    let routing = Routing::from_config(raw);
    let role = if action == "chat" { "chat" } else { "job" };
    let scope = AgentScope {
        kind: "task".into(),
        name: action.into(),
    };
    let route = match explicit {
        Some(e) => resolve_agent(&routing, &repo.path, role, Some(e), None),
        None => resolve_agent(&routing, &repo.path, role, None, Some(&scope)),
    };
    let _ = resolve_claude;
    let harness = route
        .settings
        .get("harness")
        .and_then(Value::as_str)
        .unwrap_or("claude")
        .to_string();
    if action == "propose" && harness != "claude" {
        return Err(Box::new(refuse(400, "plan, then build needs Claude Code")));
    }
    if let Some(why) = crate::flows::harness_refusal(s, raw, &harness, &repo.path) {
        return Err(Box::new(refuse(400, why)));
    }
    Ok(Routed {
        agent: route.settings,
    })
}

/// The harness or the profile a start names for itself (FR-091), or the
/// words that refuse it. A name that could be no profile's is refused here;
/// one this backend has not got is refused once the config is read.
fn start_pick(b: &serde_json::Map<String, Value>) -> Result<Option<LaunchPick>, &'static str> {
    match (b.get("profile"), b.get("harness")) {
        (None, None) => Ok(None),
        (Some(_), Some(_)) => Err("name a profile or a harness, not both"),
        (Some(p), None) => launch_pick(p.as_str(), None)
            .map(Some)
            .ok_or("profile must be a profile's name"),
        (None, Some(h)) => launch_pick(None, h.as_str())
            .map(Some)
            .ok_or("harness must be claude, codex or antigravity"),
    }
}

/// `POST /api/repos/run?id=`: a plain run in the repo's checkout.
pub async fn start_run(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
    body: axum::body::Bytes,
) -> Response {
    let id = query(&uri, "id").unwrap_or_default();
    let repo = {
        let result = s.result.read().await;
        result.repos.iter().find(|r| r.id == id).cloned()
    };
    let Some(repo) = repo else {
        return refuse(404, format!("unknown repo: {id}"));
    };
    if repo.forge.is_some() {
        let clone = repo
            .forge
            .as_ref()
            .and_then(|f| f.get("clonedAs"))
            .and_then(Value::as_str);
        return refuse(
            400,
            match clone {
                None => format!("{} is only on the forge — clone it before run", repo.name),
                Some(c) => format!(
                    "{} is the forge's copy — run belongs to the clone, {c}",
                    repo.name
                ),
            },
        );
    }
    let b = match object_body(&body) {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let action = b.get("action").and_then(Value::as_str).unwrap_or("");
    if !["ask", "chat", "propose", "coordinate"].contains(&action) {
        return refuse(400, "unknown action");
    }
    let note = b
        .get("note")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let boolish = |k: &str| b.get(k).is_some_and(|v| !v.is_boolean());
    if boolish("branch") {
        return refuse(400, "branch must be true or false");
    }
    if boolish("pr") {
        return refuse(400, "pr must be true or false");
    }
    let group_fields = ["times", "profiles", "autoLand", "reviewers"]
        .iter()
        .any(|k| b.contains_key(*k));
    if group_fields && b.get("branch") != Some(&Value::Bool(true)) {
        return refuse(400, "group settings require branch: true");
    }
    let times = match b.get("times") {
        None => 1.0,
        Some(v) => v.as_f64().unwrap_or(f64::NAN),
    };
    let group_max = canopy_core::group::GROUP_MAX;
    if times.fract() != 0.0 || !(1.0..=group_max as f64).contains(&times) {
        return refuse(400, format!("times must be 1 to {group_max}"));
    }
    if boolish("autoLand") {
        return refuse(400, "autoLand must be true or false");
    }
    if b.contains_key("profiles") && times == 1.0 {
        return refuse(
            400,
            "profiles pick a group's members; a single run takes a loadout",
        );
    }
    if let Some(p) = b.get("profiles") {
        let fits = p.as_array().is_some_and(|a| {
            a.len() as f64 <= times
                && a.iter().all(|x| {
                    x.is_null() || x.as_str().is_some_and(canopy_core::route::is_profile_name)
                })
        });
        if !fits {
            return refuse(
                400,
                format!(
                    "profiles must list at most {} valid names, null for the repo's job route",
                    times as i64
                ),
            );
        }
    }
    if let Some(r) = b.get("reviewers")
        && r.as_f64() != Some(1.0)
        && r.as_f64() != Some(2.0)
    {
        return refuse(400, "reviewers must be 1 or 2");
    }
    if b.get("reviewers").and_then(Value::as_f64) == Some(2.0) && times == 1.0 {
        return refuse(400, "a second reviewer needs times 2 or 3");
    }
    let priority = match b.get("priority") {
        None => None,
        Some(Value::String(p)) if ["interactive", "normal", "low"].contains(&p.as_str()) => {
            Some(p.clone())
        }
        Some(_) => return refuse(400, "priority must be interactive, normal or low"),
    };
    if boolish("canopyTools") {
        return refuse(400, "canopyTools must be true or false");
    }
    if b.get("canopyTools") == Some(&Value::Bool(true)) && (times > 1.0 || action == "coordinate") {
        return refuse(400, "a group or a coordinator starts without canopy tools");
    }
    let loadout = match b.get("loadout") {
        None => None,
        Some(Value::String(l)) if loadout_name(l) => Some(l.clone()),
        Some(_) => return refuse(400, "loadout must be a loadout's name"),
    };
    let none = canopy_core::coordinator::NO_LOADOUT;
    if loadout.as_deref().is_some_and(|l| l != none) && times > 1.0 {
        return refuse(
            400,
            "a loadout starts one run; a group picks a profile per member",
        );
    }
    if loadout.as_deref().is_some_and(|l| l != none) && action == "coordinate" {
        return refuse(400, "a coordinator starts without a loadout");
    }
    if b.get("name").is_some_and(|v| !v.is_string()) {
        return refuse(400, "name must be text");
    }
    let name = b
        .get("name")
        .and_then(Value::as_str)
        .map(canopy_core::runname::clean_name)
        .filter(|n| !n.is_empty());
    if name.is_some() && (times > 1.0 || action == "coordinate") {
        return refuse(400, "a group or a coordinator takes no name");
    }
    let pick = match start_pick(&b) {
        Ok(p) => p,
        Err(why) => return refuse(400, why),
    };
    if pick.is_some() && (times > 1.0 || action == "coordinate") {
        return refuse(
            400,
            "a harness or a profile starts one run; a group names its own and a coordinator takes none",
        );
    }
    if times > 1.0 {
        let caller = caller_of(&caller);
        let by = device_name_of(&s, b.get("client"));
        let profiles = b.get("profiles").cloned();
        let auto_land = b.get("autoLand") == Some(&Value::Bool(true));
        let pr = b.get("pr") == Some(&Value::Bool(true));
        let reviewers = (b.get("reviewers").and_then(Value::as_f64) == Some(2.0)).then_some(2);
        return match crate::branches::start_group(
            &s,
            crate::branches::GroupStartArgs {
                repo,
                action: action.to_string(),
                note,
                by,
                who: Some(by_whom(&caller)),
                times: times as usize,
                profiles,
                auto_land,
                pr,
                priority: priority.unwrap_or_else(|| "low".into()),
                reviewers,
                parent: None,
                work: None,
                loadout: None,
                loadout_from: None,
            },
        )
        .await
        {
            Ok(group) => created(canopy_core::jsjson::to_js(&group)),
            Err(e) => e.response(),
        };
    }
    if action == "coordinate" {
        if b.get("branch") == Some(&Value::Bool(true)) || b.get("pr") == Some(&Value::Bool(true)) {
            return refuse(
                400,
                "a coordinator works on no branch; each of its tasks gets one",
            );
        }
        let who = by_whom(&caller_of(&caller));
        return crate::coordrunner::start_route(&s, repo, &note, b.get("client"), who).await;
    }
    // startRepoRun
    if let Some(host) = &repo.host {
        return refuse(
            400,
            format!(
                "agent runs only work on this machine; {} is on {host}",
                repo.name
            ),
        );
    }
    let seed = canopy_core::scan::is_seed_path(&s.root, &repo.path);
    let branch = b.get("branch").and_then(Value::as_bool);
    let mut on_branch = branch.unwrap_or(action == "propose" && !seed);
    if on_branch
        && branch.is_none()
        && canopy_core::worktree::default_branch(&repo.path)
            .await
            .is_none()
    {
        on_branch = false;
    }
    if on_branch && seed {
        return refuse(
            400,
            "an incubator seed's runs work in the seed, not on a branch",
        );
    }
    let pr = b.get("pr") == Some(&Value::Bool(true));
    if pr && !on_branch {
        return refuse(400, "only a run on a branch of its own can open a PR");
    }
    let dev_task = b.get("devTask") == Some(&Value::Bool(true));
    if dev_task && !on_branch {
        return refuse(
            400,
            "only a run on a branch of its own has a worktree to start the dev task in",
        );
    }
    if on_branch {
        // a branch run shares nothing with the checkout, so the cap there
        // does not stop one; the repo's branch slots do
        if let Some(full) = crate::branches::slots_refusal(&s, &repo) {
            return refuse(409, full);
        }
    } else if let Some(full) = s.runs.runner.checkout_refusal(&repo, None) {
        return refuse(409, full);
    }
    let raw = match crate::routes::config(&s).await {
        Ok(raw) => raw,
        Err(e) => return e.into_response(),
    };
    if let Some(LaunchPick::Profile(p)) = &pick
        && !crate::flows::has_profile(&raw, p)
    {
        return refuse(400, format!("unknown agent profile {p}"));
    }
    let caller = caller_of(&caller);
    let tools = b.get("canopyTools").and_then(Value::as_bool);
    let started = crate::runstart::start_repo_run(
        &s,
        crate::runstart::RepoStart {
            repo: &repo,
            workspace: None,
            action,
            note: &note,
            raw: &raw,
            on_branch,
            pr,
            priority: priority.as_deref().unwrap_or("interactive"),
            device: device_name_of(&s, b.get("client")),
            who: by_whom(&caller),
            how: crate::runstart::How {
                tools,
                dev_task,
                loadout,
                name,
                pick,
                ..Default::default()
            },
        },
    )
    .await;
    match started {
        Ok(run) => created(serde_json::to_value(run).unwrap_or(Value::Null)),
        Err(e) => e.response(),
    }
}

/// `POST /api/runs/fork`: the fork of a finished run (`fork.rs`).
async fn fork(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    body: axum::body::Bytes,
) -> Response {
    let b = match object_body(&body) {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let by = device_name_of(&s, b.get("client"));
    let who = by_whom(&caller_of(&caller));
    match crate::fork::start_fork_run(&s, &b, by, who).await {
        Ok(run) => created(serde_json::to_value(run).unwrap_or(Value::Null)),
        Err(e) => e.response(),
    }
}

/// `LOADOUT_NAME`.
fn loadout_name(v: &str) -> bool {
    let b = v.as_bytes();
    !b.is_empty()
        && b.len() <= 40
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

/// `POST /api/runs/answer`.
async fn answer(
    State(s): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let b = match json_body(&body) {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let answer = b.get("answer").and_then(parse_answer);
    let (Some(id), Some(prompt), Some(answer)) = (
        b.get("id").and_then(Value::as_str),
        b.get("promptId").and_then(Value::as_str),
        answer,
    ) else {
        return refuse(400, "malformed answer");
    };
    let runner = &s.runs.runner;
    if runner.get(id).is_none() {
        return refuse(404, "no such run");
    }
    if !runner.asked(id, prompt) {
        return refuse(404, "this run never asked that prompt");
    }
    if !runner.waiting(id, prompt) {
        return refuse(409, canopy_core::driver::NOT_WAITING);
    }
    if let Some(m) = runner.misfit(id, prompt, &answer) {
        return refuse(400, m);
    }
    // an allow that remembers keeps its rule first: one that would not
    // cover this very prompt, or a scope the run does not have, is refused
    // and nothing is answered
    let remembers = if let RunAnswer::Allow {
        remember: Some(ask),
    } = &answer
    {
        let (held, title) = match runner.remember_scope(id, prompt, &ask.rule) {
            Ok(held) => held,
            Err(why) => return refuse(409, why),
        };
        let Some(scope) = canopy_core::remember::scope_of(&ask.scope, &held) else {
            return refuse(
                400,
                "only a workflow's step run can be remembered for its step or its workflow",
            );
        };
        // an answer key the broker takes makes the rule good for terminal
        // sessions too (`core/sessionrules.ts`); without one it answers runs alone
        let repo = matches!(scope, canopy_core::remember::RememberScope::Repo { .. });
        let keyed = repo && s.asks.key_holds(&s.broker, &s.events, &headers).await;
        let extra = canopy_core::remember::RememberExtra {
            by: device_name_of(&s, b.get("client")),
            from: Some(title),
            keyed,
        };
        if let Err(why) = s.runs.remembered.add(&ask.rule, scope, extra).await {
            return refuse(500, why);
        }
        crate::remembered::broadcast(&s);
        true
    } else {
        false
    };
    // the questions as they were asked, before the answer settles them
    let asked = crate::keeper::asked_now(runner, id, prompt, &answer);
    let run = match runner.answer(id, prompt, answer) {
        Ok(run) => run,
        // settled by someone else while the rule above was being kept
        Err(AnswerError::NotWaiting) => return refuse(409, canopy_core::driver::NOT_WAITING),
        Err(AnswerError::Misfit(m)) => return refuse(500, m),
    };
    // the new rule may cover what other runs are waiting on
    if remembers {
        runner.recheck();
    }
    // an answer inside an incubator stage is one of the sprout's inputs
    if let Some((questions, answers)) = asked {
        s.inc_keeper.inc.run_answered(id, &questions, &answers);
    }
    ok(serde_json::to_value(run).unwrap_or(Value::Null))
}

/// `POST /api/runs/stop`.
async fn stop(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    body: axum::body::Bytes,
) -> Response {
    let b = match object_body(&body) {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let Some(id) = b.get("id").and_then(Value::as_str) else {
        return refuse(400, "missing run id");
    };
    let by = caller_of(&caller).map(|c| format!("from {}", c.label));
    match s.runs.runner.stop(id, by.as_deref()) {
        Ok(run) => ok(serde_json::to_value(run).unwrap_or(Value::Null)),
        Err(e) => run_error(e, false),
    }
}

/// `POST /api/runs/say`.
async fn say(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    body: axum::body::Bytes,
) -> Response {
    let b = match object_body(&body) {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let (Some(id), Some(text)) = (
        b.get("id").and_then(Value::as_str),
        b.get("text").and_then(Value::as_str),
    ) else {
        return refuse(400, "missing run id or text");
    };
    let caller = caller_of(&caller);
    if let Some(c) = &caller
        && c.kind == CallerKind::Run
    {
        let me = c.run.as_deref().and_then(|r| s.runs.runner.get(r));
        let them = s.runs.runner.get(id);
        let kin = match (&me, &them) {
            (Some(a), Some(b)) => canopy_core::runtools::are_kin(a, b),
            _ => false,
        };
        if !kin {
            return refuse(
                403,
                "a run's token says only to its own parent and children",
            );
        }
    }
    match s.runs.runner.say(id, text, is_person(&caller)) {
        Ok(run) => ok(serde_json::to_value(run).unwrap_or(Value::Null)),
        Err(e) => run_error(e, true),
    }
}

/// `POST /api/runs/interrupt`.
async fn interrupt(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    body: axum::body::Bytes,
) -> Response {
    let b = match object_body(&body) {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let id = b.get("id").and_then(Value::as_str);
    let text = b.get("text");
    let Some(id) = id.filter(|_| text.is_none_or(Value::is_string)) else {
        return refuse(400, "a run id, and text to go next if any");
    };
    if !is_person(&caller_of(&caller)) {
        return refuse(
            403,
            "only a person stops a run's turn; an agent's token says to a chat between turns",
        );
    }
    match s.runs.runner.interrupt(id, text.and_then(Value::as_str)) {
        Ok(run) => ok(serde_json::to_value(run).unwrap_or(Value::Null)),
        Err(e) => run_error(e, true),
    }
}

/// `POST /api/runs/name`.
async fn name(State(s): State<Arc<AppState>>, body: axum::body::Bytes) -> Response {
    let b = match object_body(&body) {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let (Some(id), Some(name)) = (
        b.get("id").and_then(Value::as_str),
        b.get("name").and_then(Value::as_str),
    ) else {
        return refuse(400, "missing run id or name");
    };
    match s.runs.runner.rename(id, name) {
        Ok(run) => ok(serde_json::to_value(run).unwrap_or(Value::Null)),
        Err(e) => run_error(e, true),
    }
}

/// `POST /api/runs/model`.
async fn model(State(s): State<Arc<AppState>>, body: axum::body::Bytes) -> Response {
    let b = match object_body(&body) {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let (Some(id), Some(model)) = (
        b.get("id").and_then(Value::as_str),
        b.get("model").and_then(Value::as_str),
    ) else {
        return refuse(400, "missing run id or model");
    };
    match s.runs.runner.remodel(id, model).await {
        Ok(run) => ok(serde_json::to_value(run).unwrap_or(Value::Null)),
        Err(e) => run_error(e, true),
    }
}

/// `POST /api/runs/side`: a side question beside a live run.
async fn side(State(s): State<Arc<AppState>>, body: axum::body::Bytes) -> Response {
    let b = match object_body(&body) {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let id = b.get("id").and_then(Value::as_str).unwrap_or("");
    if !is_run_id(id) {
        return refuse(400, "id must be a run id");
    }
    let text = b.get("text").and_then(Value::as_str).unwrap_or("");
    if canopy_core::pathx::js_trim(text).is_empty() {
        return refuse(400, "write the question first");
    }
    let model = b.get("model");
    if model.is_some_and(|m| !m.is_string()) {
        return refuse(400, "model must be a model's name");
    }
    let Some(parent) = s.runs.runner.get(id) else {
        return refuse(404, "no such run");
    };
    if let Some(r) = canopy_core::sidequestion::side_refusal(&parent) {
        return refuse(409, r);
    }
    let repo = {
        let result = s.result.read().await;
        result
            .repos
            .iter()
            .find(|r| r.id == parent.repo_id)
            .cloned()
    };
    let Some(repo) = repo else {
        return refuse(404, format!("{} is not in the last scan", parent.repo_id));
    };
    if let Some(m) = model.and_then(Value::as_str)
        && !canopy_core::harness::takes_model(&parent.harness, m)
    {
        return refuse(400, format!("{} does not take model {m}", parent.harness));
    }
    let raw = match crate::routes::config(&s).await {
        Ok(raw) => raw,
        Err(e) => return e.into_response(),
    };
    let pick = LaunchPick::Harness(parent.harness.clone());
    let routed = match route_for(&s, &repo, "chat", &raw, Some(&pick)).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    let mut agent = routed.agent;
    if let Some(m) = model.and_then(Value::as_str) {
        agent["model"] = json!(m);
    }
    let by = device_name_of(&s, b.get("client"));
    match s.runs.runner.side(id, text, agent, by) {
        Ok(run) => created(serde_json::to_value(run).unwrap_or(Value::Null)),
        Err(e) => run_error(e, true),
    }
}

/// `POST /api/runs/child` (`startChildRun`): one branch run in the parent's
/// repo, at low priority, started in the parent's name.
async fn child(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    body: axum::body::Bytes,
) -> Response {
    let b = match object_body(&body) {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let caller = caller_of(&caller);
    let own = caller
        .as_ref()
        .filter(|c| c.kind == CallerKind::Run)
        .map(|c| c.run.clone());
    if let Some(None) = own {
        return refuse(403, "this token is bound to no run");
    }
    let own = own.flatten();
    let named = b.get("parent").and_then(Value::as_str).map(String::from);
    if let (Some(o), Some(n)) = (&own, &named)
        && o != n
    {
        return refuse(403, "a run's token starts children of its own run alone");
    }
    let Some(parent_id) = own.or(named) else {
        return refuse(400, "name the parent run");
    };
    let Some(parent) = s.runs.runner.get(&parent_id) else {
        return refuse(404, format!("no run {parent_id} on this backend"));
    };
    if let Some(r) = b.get("repo")
        && r.as_str() != Some(parent.repo_id.as_str())
    {
        return refuse(
            403,
            format!("a child works in its parent's repo, {}", parent.repo_id),
        );
    }
    let action = b.get("action").cloned().unwrap_or(json!("ask"));
    if !matches!(action.as_str(), Some("ask") | Some("propose")) {
        return refuse(400, "a child's action is one of ask, propose");
    }
    let note = b
        .get("note")
        .and_then(Value::as_str)
        .map(canopy_core::pathx::js_trim)
        .unwrap_or("");
    if note.is_empty() {
        return refuse(400, "a child's note must say what it should do");
    }
    if let Some(r) = s.runs.runner.child_refusal(Some(&parent_id)) {
        return refuse(409, r);
    }
    let repo = {
        let result = s.result.read().await;
        result
            .repos
            .iter()
            .find(|r| r.id == parent.repo_id)
            .cloned()
    };
    let Some(repo) = repo else {
        return refuse(404, format!("{} is not in the tree", parent.repo_id));
    };
    // startRepoRun, on a branch at low priority, in the parent's name
    if let Some(host) = &repo.host {
        return refuse(
            400,
            format!(
                "agent runs only work on this machine; {} is on {host}",
                repo.name
            ),
        );
    }
    if repo.forge.is_some() {
        return refuse(
            400,
            format!(
                "{} is on the forge; an agent runs in a folder on this machine",
                repo.name
            ),
        );
    }
    if canopy_core::scan::is_seed_path(&s.root, &repo.path) {
        return refuse(
            400,
            "an incubator seed's runs work in the seed, not on a branch",
        );
    }
    if let Some(full) = crate::branches::slots_refusal(&s, &repo) {
        return refuse(409, full);
    }
    let raw = match crate::routes::config(&s).await {
        Ok(raw) => raw,
        Err(e) => return e.into_response(),
    };
    let picked = action.as_str().unwrap_or("ask").to_string();
    // a child holds canopy's tools when its parent does, with a token of its own
    let started = crate::runstart::start_repo_run(
        &s,
        crate::runstart::RepoStart {
            repo: &repo,
            workspace: None,
            action: &picked,
            note,
            raw: &raw,
            on_branch: true,
            pr: false,
            priority: "low",
            device: None,
            who: by_whom(&caller),
            how: crate::runstart::How {
                tools: parent.canopy_tools.then_some(true),
                parent: Some(parent_id.clone()),
                by: Some("run".into()),
                ..Default::default()
            },
        },
    )
    .await;
    match started {
        Ok(run) => created(serde_json::to_value(run).unwrap_or(Value::Null)),
        Err(e) => e.response(),
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/runs", get(list).delete(dismiss).fallback(not_found))
        .route("/api/runs/{*rest}", get(one).fallback(not_found))
        .route("/api/runs/prune", post(prune).fallback(not_found))
        .route("/api/runs/answer", post(answer).fallback(not_found))
        .route("/api/runs/stop", post(stop).fallback(not_found))
        .route("/api/runs/say", post(say).fallback(not_found))
        .route("/api/runs/interrupt", post(interrupt).fallback(not_found))
        .route("/api/runs/name", post(name).fallback(not_found))
        .route("/api/runs/model", post(model).fallback(not_found))
        .route(
            "/api/repos/file",
            post(files::save_for_repo).fallback(not_found),
        )
        .route(
            "/api/runs/file",
            get(files::read).post(files::save).fallback(not_found),
        )
        .route("/api/runs/side", post(side).fallback(not_found))
        .route("/api/runs/fork", post(fork).fallback(not_found))
        .route("/api/runs/child", post(child).fallback(not_found))
        .route("/api/repos/run", post(start_run).fallback(not_found))
        .merge(crate::remembered::routes())
}

#[cfg(test)]
mod tests;
