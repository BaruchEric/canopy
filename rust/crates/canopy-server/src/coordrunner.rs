//! The coordinator on the server (`src/server/index.ts`, FR-010 and FR-067):
//! the coordinator's own runner, its listener, a coordinator's start, a new
//! goal from the top, and what the hub (`coordinator.rs`) asks of the rest
//! of the server: a card's child run, group or flow, a resume after a limit,
//! what the landing queue and the PR watch know of a branch.
//!
//! The coordinator's agent runs in its own container behind the egress
//! proxy. This server reaches it as the Bun server does: a second stage
//! client on `CANOPY_COORD_SOCKET`, and a listener of its own on
//! `CANOPY_COORD_PORT`, where every request is in the coordinator's lane
//! (`gate.rs`'s `OnLane`).
//!
//! Which way each route goes (`routes()`):
//! - `GET /api/coordinator/workflows` answers as the Bun server's.
//! - `POST /api/coordinator/new` reads the form as Bun does (`goalform.rs`)
//!   and starts a goal at the anchor, with the Bun server's refusals in its
//!   order. It answers 400 for a content type that names a URL-encoded form
//!   too, and for a file sent with an empty file name.
//! - `POST /api/coordinator/{plan, tasks, start, hold, followup}` go to the
//!   hub. A card whose work needs what will not read answers 500 on plan,
//!   tasks and start, naming it (`card_part`, the one seam): a group record
//!   where the group hub is unsure.
//!   `start_child` asks again, and a card whose file stopped reading since
//!   fails with the same words. A verdict or judge gate in a card's flow asks the gateway
//!   (`jev.rs`) as any flow's does.
//! - `POST /api/repos/run` with `coordinate` (`runs.rs`) starts through
//!   `start_coordinator`.
//! - Any other method on these paths is 404, as an unknown route is.
//!
//! What differs from the Bun server and is not compared: the listener's
//! bind failure carries the OS's words, and the listener has no cap of its
//! own on a body (the hub's 256 KiB is the only POST its lane lets through).
//! A coordinate run runs with its permissions bypassed and takes no loadout,
//! so remembered rules and kit.json do not hold its start back.
//!
//! The tests in `coordrunner/tests` exercise the card and runner routes.
//! A test sets the variables this module reads for its own thread
//! (`TEST_ENV`, `TEST_PORT`), since the process's cannot be changed safely.

use axum::extract::{Path, Request, State};
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::{Extension, Json, Router};
use canopy_auth::book::MintOpts;
use canopy_auth::gate::CoordPort;
use canopy_auth::{CallerBook, CallerKind, CallersMode, coordinator_refusal};
use canopy_core::actions::action_spec;
use canopy_core::coordinator::{
    GOAL_LIMITS, NO_LOADOUT, PlanWorkflow, RepoLocation, TreeStep, card_files_line,
    coord_workflows, goal_anchor, goal_file_names, goal_repo_line, goal_top_line, is_goal_anchor,
    is_project_card, tree_busy_words, tree_making_words, tree_step, with_standing_rules,
};
use canopy_core::flow::StartOpts;
use canopy_core::harness::{takes_effort, takes_model};
use canopy_core::health::{HealMode, HealthScope};
use canopy_core::js::{list_at, str_at, truthy, truthy_at};
use canopy_core::loadout::{self, CardEquip, Loadout, LoadoutsInfo};
use canopy_core::pathx::{dirname, join, js_trim, resolve};
use canopy_core::route::{AgentScope, LaunchPick, Routing, resolve_agent};
use canopy_core::runner::{BRANCH_RUNS_PER_REPO, StartArgs, StartExtras, mint_run_id};
use canopy_core::runtypes::{Run, is_run_active};
use canopy_core::sprout::SEED_AGENT_REFUSAL;
use canopy_core::stageclient::{FenceNow, StageClient, WatchStop};
use canopy_core::stagewire::{COORD_LOGIN, Fenced, STAGE_AWAY};
use canopy_core::trigger::{Plan, workflow_plan};
use canopy_core::types::Repo;
use canopy_core::workflows::{bundled_dir, find_workflow, load_workflows};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use crate::app::AppState;
use crate::branches::{Me, StartError, WorkStart};
use crate::coordinator::{
    Branch, ChildResume, ChildStart, CoordDeps, CoordinatorHub, Fut, MAX_BODY,
};
use crate::gate::GateCaller;
use crate::goalfiles::{
    GoalActive, GoalFile, drop_goal_files, goal_file_list, goal_files_dir, live_goal_ids,
    prune_goal_files, write_goal_files,
};
use crate::goalform::{Form, FormError, Part};

/// `COORD_REFUSAL`: what a coordinate run says where no isolated
/// coordinator runner is set up: it never runs unsandboxed.
pub const COORD_REFUSAL: &str = "the coordinator runs only where an isolated coordinator runner is set up (docs/deploy.md, The coordinator)";
/// `CARD_FLOW_CLAUDE`
const CARD_FLOW_CLAUDE: &str = "a card's flow needs Claude Code";
/// `CARRY_ON`: what a card's run carries on with when a follow-up says nothing
const CARRY_ON: &str = "Carry on with the task from where you stopped.";
/// how often the coordinator's runner is asked whether it answers
const COORD_EVERY_MS: u64 = 15_000;

/// `AFTER_LIMIT`: what a card's child that hit the plan's usage limit
/// carries on with.
fn after_limit() -> String {
    format!("The plan's usage window has reset. {CARRY_ON}")
}

/// a goal's form over its bytes cap, with room for the form's own framing
const GOAL_FORM_MAX: usize = GOAL_LIMITS.bytes + 1024 * 1024;

fn goal_too_big() -> String {
    format!(
        "a goal's files come to over {} MB",
        GOAL_LIMITS.bytes / (1024 * 1024)
    )
}

#[cfg(test)]
thread_local! {
    /// A test's own environment for the variables this module reads: while
    /// one is set on the test's thread, the process's is not read there.
    static TEST_ENV: std::cell::RefCell<Option<std::collections::HashMap<String, String>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// `startServer`'s `coordinator.port` option, which a test passes in
    /// place of `CANOPY_COORD_PORT`: 0 takes any free port.
    static TEST_PORT: std::cell::Cell<Option<u16>> = const { std::cell::Cell::new(None) };
}

/// A variable of the environment as it is now, as index.ts reads
/// `process.env` at each call.
fn env_raw(key: &str) -> Option<String> {
    #[cfg(test)]
    if let Some(v) = TEST_ENV.with(|e| e.borrow().as_ref().map(|m| m.get(key).cloned())) {
        return v;
    }
    std::env::var(key).ok()
}

fn env_trim(key: &str) -> Option<String> {
    env_raw(key)
        .map(|v| js_trim(&v).to_string())
        .filter(|v| !v.is_empty())
}

/// `coordSeeds()`: the coordinator runner's seeds, `CANOPY_COORD_ROOT`.
pub fn coord_seeds() -> Option<String> {
    env_trim("CANOPY_COORD_ROOT")
}

/// An `HttpError`: a status and the words of its `error`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub status: u16,
    pub error: String,
}

impl Refusal {
    pub fn new(status: u16, error: impl Into<String>) -> Refusal {
        Refusal {
            status,
            error: error.into(),
        }
    }

    /// What index.ts's catch answers for it: a new goal or a start refused.
    pub fn response(self) -> Response {
        bun_answer(self.status, json!({ "error": self.error }))
    }
}

/// The hub's own answer (coordinator.ts), plain `application/json`.
fn answer(status: u16, body: Value) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(body),
    )
        .into_response()
}

/// An answer index.ts gives through `json()` (the workflows, a new goal and a
/// start), with the content type of Bun's `Response.json`.
fn bun_answer(status: u16, body: Value) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        crate::routes::BunJson(body),
    )
        .into_response()
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/* ---------- the coordinator's runner and listener ---------- */

/// The coordinator hub with what stands around it: its runner's client,
/// the gate's mode, its listener's state and the caller book its tokens
/// are minted in.
pub struct CoordServer {
    pub hub: Arc<CoordinatorHub>,
    /// the coordinator's runner, a second stage runner on its own socket;
    /// none, and every coordinate run is refused
    client: Option<Arc<StageClient>>,
    /// read once: the gate's mode, which a coordinator needs to be enforce
    mode: CallersMode,
    /// the port of the coordinator's own listener, where its lane holds
    listen: CoordPort,
    /// why the coordinator's listener is not up, None once it is
    down: Mutex<Option<String>>,
    /// the port the listener took, once it is up
    bound: Mutex<Option<u16>>,
    /// set by `main` once the gate is built
    book: OnceLock<Arc<CallerBook>>,
    /// the repos as the last request found them, for the hub's reads that
    /// cannot wait on the tree
    repos: Arc<Mutex<Vec<Repo>>>,
    watch: Mutex<Option<WatchStop>>,
    rules_failed: AtomicBool,
}

impl CoordServer {
    /// As the environment sets it: `CANOPY_COORD_SOCKET`, `CANOPY_CALLERS`
    /// and `CANOPY_COORD_PORT`.
    pub fn from_env(me: Me) -> Arc<CoordServer> {
        let socket = env_raw("CANOPY_COORD_SOCKET").filter(|v| !v.is_empty());
        let listen = canopy_auth::coord_port(&env_raw);
        #[cfg(test)]
        let listen = TEST_PORT
            .with(|p| p.take())
            .map_or(listen, |port| CoordPort {
                port: Some(port),
                error: None,
            });
        Self::new(
            me,
            socket.map(StageClient::new),
            canopy_auth::callers_mode(&env_raw),
            listen,
        )
    }

    pub fn new(
        me: Me,
        client: Option<Arc<StageClient>>,
        mode: CallersMode,
        listen: CoordPort,
    ) -> Arc<CoordServer> {
        let repos: Arc<Mutex<Vec<Repo>>> = Arc::default();
        let down = listen
            .error
            .clone()
            .unwrap_or_else(|| "the coordinator's listener has not started yet".into());
        Arc::new(CoordServer {
            hub: CoordinatorHub::new(Arc::new(ServerCoord {
                me,
                repos: repos.clone(),
            })),
            client,
            mode,
            listen,
            down: Mutex::new(Some(down)),
            bound: Mutex::new(None),
            book: OnceLock::new(),
            repos,
            watch: Mutex::new(None),
            rules_failed: AtomicBool::new(false),
        })
    }

    pub fn set_book(&self, book: Arc<CallerBook>) {
        let _ = self.book.set(book);
    }

    /// `startServer`'s `coordPort`: the port the coordinator's own listener
    /// took, or None while it is not up.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn lane_port(&self) -> Option<u16> {
        *lock(&self.bound)
    }

    /// `coordRefusal()`: no coordinator outside enforce or without its
    /// listener; with no runner set up the runner's own refusal says why.
    pub fn refusal(&self) -> Option<String> {
        let down = lock(&self.down).clone();
        coordinator_refusal(
            self.mode,
            if self.client.is_some() {
                down.as_deref()
            } else {
                None
            },
        )
    }

    /// `coordUnfenced()`: why the runner may not start one though it
    /// answers: its fence is not confirmed, in its own words.
    fn unfenced(&self) -> Option<String> {
        match self.client.as_ref().and_then(|c| c.fence_now()) {
            Some(FenceNow {
                fenced: Fenced::True,
                ..
            }) => None,
            Some(FenceNow {
                reason: Some(reason),
                ..
            }) => Some(reason),
            _ => Some("the coordinator's runner says nothing of its fence".into()),
        }
    }

    /// The runner's `coordExec`: the client while it answers behind its
    /// fence, under enforce, with the listener up.
    pub fn exec(&self) -> Option<Arc<StageClient>> {
        let c = self.client.as_ref()?;
        (self.refusal().is_none() && c.harnesses_now().is_some() && self.unfenced().is_none())
            .then(|| c.clone())
    }

    /// The runner's `coordAway`: why a coordinate run cannot start.
    pub fn away(&self) -> String {
        let Some(c) = &self.client else {
            return COORD_REFUSAL.into();
        };
        self.refusal().unwrap_or_else(|| {
            if c.harnesses_now().is_some() {
                self.unfenced().unwrap_or_else(|| STAGE_AWAY.into())
            } else {
                "the isolated coordinator runner is not answering".into()
            }
        })
    }

    /// `/api/about`'s `coordinator`: a runner set up that has answered a
    /// hello, under enforce, with the coordinator's listener up.
    pub fn about_flag(&self) -> bool {
        self.client
            .as_ref()
            .is_some_and(|c| self.refusal().is_none() && c.harnesses_now().is_some())
    }

    /// `coordRunnerOrRefuse()`: the address a coordinator reaches canopy at
    /// and its seeds, or the 409 that says why none runs here.
    pub fn runner_or_refuse(&self) -> Result<(String, String), Refusal> {
        if self.client.is_none() {
            return Err(Refusal::new(409, COORD_REFUSAL));
        }
        if let Some(why) = self.refusal() {
            return Err(Refusal::new(409, why));
        }
        let Some(api) = env_trim("CANOPY_COORD_API") else {
            return Err(Refusal::new(
                409,
                "CANOPY_COORD_API is not set, so a coordinator would have no address to reach canopy at",
            ));
        };
        let Some(seeds) = coord_seeds() else {
            return Err(Refusal::new(
                409,
                "CANOPY_COORD_ROOT is not set, so a coordinator would have no folder to start in",
            ));
        };
        Ok((api, seeds))
    }

    /// The hosts the origin check lets through on the coordinator's own
    /// listener: its address on its bridge's gateway.
    fn lane_hosts(&self) -> Vec<String> {
        if self.client.is_none() {
            return vec![];
        }
        canopy_auth::coord_api_host(env_raw("CANOPY_COORD_API").as_deref())
            .into_iter()
            .collect()
    }

    /// The repos as they are now, for the hub's `known`, `tree_card` and
    /// `unreadable`.
    async fn see_repos(&self, s: &AppState) {
        let repos = s.result.read().await.repos.clone();
        *lock(&self.repos) = repos;
    }

    /// `canopy:coord-login`, on a backend with a coordinator runner.
    pub fn register_health(&self, hub: &crate::health::HealthHub) {
        if self.client.is_some() {
            hub.add(crate::health::CheckDef::fed(
                "canopy:coord-login",
                "coordinator's claude login",
                HealthScope::Canopy,
                HealMode::SelfHeal,
            ));
        }
    }

    /// The runner redials on a watch of its own, so `harnesses_now` and the
    /// fence stay fresh for a coordinate run's start and `/api/about`.
    pub fn start_watch(&self, state: &Arc<AppState>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let weak = Arc::downgrade(state);
        let asked = client.clone();
        let stop = client.watch(
            COORD_EVERY_MS,
            Some(Arc::new(|| eprintln!("coordinator: its runner answers"))),
            Some(Arc::new(|| {
                eprintln!("coordinator: its runner is not answering");
            })),
            Some(Arc::new(move || {
                if let Some(h) = weak.upgrade().and_then(|s| s.health.get().cloned()) {
                    h.hub.report(
                        "canopy:coord-login",
                        crate::stages::StageRuntime::login_probe_result(&asked, COORD_LOGIN),
                    );
                }
            })),
        );
        *lock(&self.watch) = Some(stop);
    }

    pub fn stop(&self) {
        if let Some(w) = lock(&self.watch).take() {
            w.stop();
        }
        self.hub.stop();
    }

    /// A coordinator's token and folder live exactly as long as its run:
    /// once a coordinate run has ended, its token is dropped and its folder
    /// removed. A top goal's files outlive it for its cards, so they go
    /// with it only when it failed before it planned one.
    pub async fn run_ended(&self, s: &AppState, run: &Value) {
        if str_at(run, "action") != Some("coordinate") || is_run_active_value(run) {
            return;
        }
        let id = str_at(run, "id").unwrap_or("");
        // a goal under a standing manager ends on the manager's record with
        // its cards counted by state (FR-089)
        crate::managers::goal_ended(s, id, list_at(run, "tasks").to_vec()).await;
        if let Some(book) = self.book.get() {
            let _ = book.drop_run(id);
        }
        drop_coord_folder(id).await;
        if let Some(seeds) = coord_seeds()
            && str_at(run, "status") == Some("failed")
            && is_goal_anchor(str_at(run, "repoId").unwrap_or(""))
            && list_at(run, "tasks").is_empty()
        {
            drop_goal_files(&seeds, id).await;
        }
    }
}

fn is_run_active_value(run: &Value) -> bool {
    is_run_active(run)
}

/// The coordinator's own listener, bound like the main one, where every
/// request is in its lane: which socket a call came in on is something
/// nothing in the coordinator's container can forge. A port it cannot take
/// leaves the coordinator off, not canopy down.
pub async fn listen(state: &Arc<AppState>, app: Router, host: &str, main_port: u16) {
    let coord = &state.coordinator;
    if coord.client.is_none() {
        return;
    }
    let Some(want) = coord.listen.port else {
        if let Some(e) = &coord.listen.error {
            eprintln!("callers: {e}");
        }
        return;
    };
    let failed = |why: String| {
        let down = format!(
            "the coordinator's listener could not take port {want} ({why}), so no coordinator starts"
        );
        eprintln!("callers: {down}");
        *lock(&coord.down) = Some(down);
    };
    if want != 0 && want == main_port {
        return failed("it is canopy's own port".into());
    }
    let listener = match tokio::net::TcpListener::bind((host, want)).await {
        Ok(l) => l,
        Err(e) => return failed(e.to_string()),
    };
    let port = listener.local_addr().map_or(want, |a| a.port());
    let app = app.layer(Extension(crate::gate::OnLane(coord.lane_hosts())));
    *lock(&coord.down) = None;
    *lock(&coord.bound) = Some(port);
    eprintln!("coordinator: its listener is on {host}:{port}");
    tokio::spawn(async move {
        let served = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
        if let Err(e) = served {
            eprintln!("coordinator: its listener stopped: {e}");
        }
    });
}

/// `dropCoordFolder()`: a coordinator's folder, `<CANOPY_COORD_ROOT>/<run
/// id>`, once its run has ended or gone: that exact directory under the
/// root and nothing else, never a link, and nothing for an id that is not a
/// run id.
pub async fn drop_coord_folder(id: &str) {
    let Some(seeds) = coord_seeds() else { return };
    let is_id = id.len() == 8 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if !seeds.starts_with('/') || !is_id {
        return;
    }
    let dir = join(&seeds, id);
    if dirname(&dir) != resolve(&seeds) {
        return;
    }
    let _ = tokio::task::spawn_blocking(move || {
        if std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            let _ = std::fs::remove_dir_all(&dir);
        }
    })
    .await;
}

/* ---------- a goal's folder ---------- */

struct GoalFolder {
    dir: String,
    files: Vec<String>,
}

/// `goalFolder()`: a goal's files folder and the plain files in it, for a
/// coordinator started from the top; None for one started at a repo.
async fn goal_folder(s: &AppState, coord_id: &str) -> Option<GoalFolder> {
    let run = s.runs.runner.get(coord_id)?;
    let seeds = coord_seeds()?;
    if run.action != "coordinate" || !is_goal_anchor(&run.repo_id) {
        return None;
    }
    let dir = goal_files_dir(&seeds, coord_id);
    let files = goal_file_list(&dir).await;
    Some(GoalFolder { dir, files })
}

/// `goalFolderWith()`: the goal's files folder when it still holds every
/// name a card lists; an error naming what is gone, the folder or the files.
async fn goal_folder_with(
    s: &AppState,
    coord_id: &str,
    names: &[String],
) -> Result<GoalFolder, String> {
    let Some(folder) = goal_folder(s, coord_id).await else {
        return Err("the goal's files folder is gone".into());
    };
    let missing: Vec<&str> = names
        .iter()
        .filter(|n| !folder.files.contains(n))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "{} {} no longer in the goal's files folder",
            missing.join(", "),
            if missing.len() == 1 { "is" } else { "are" }
        ));
    }
    Ok(folder)
}

/// `pruneGoals()`: takes the goals' files folders a week past their newest
/// file whose coordinator is not going, that no run at work still reads,
/// and that no branch's landing record holds for a later fix or follow-up.
pub async fn prune_goals(s: &AppState) {
    let Some(seeds) = coord_seeds() else { return };
    let mut active: Vec<GoalActive> = s
        .runs
        .runner
        .list()
        .iter()
        .filter(|r| r.status.active())
        .map(GoalActive::from_run)
        .collect();
    let info = s.landing.info();
    active.extend(list_at(&info, "runs").iter().map(GoalActive::from_value));
    let live = live_goal_ids(&seeds, &active);
    prune_goal_files(&seeds, &live, canopy_core::types::now_ms()).await;
}

/* ---------- a coordinator's start ---------- */

/// `GoalStart`: what a goal started from the top brings beyond its text.
#[derive(Default)]
pub struct GoalStart {
    pub repos: Vec<String>,
    pub files: Vec<GoalFile>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// the standing manager the goal runs under (FR-089), by id; its block
    /// goes into the brief after the standing rules
    pub manager: Option<String>,
}

/// `standingRules()`: Eric's standing rules for every manager,
/// `~/.claude/manager.md`, read at each coordinator start. A missing file
/// is no rules; any other read error is logged once and is no rules.
async fn standing_rules(coord: &CoordServer) -> Option<String> {
    let home = env_trim("HOME").unwrap_or_else(|| {
        std::env::home_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    let file = join(&join(&home, ".claude"), "manager.md");
    match tokio::fs::read(&file).await {
        Ok(bytes) => Some(String::from_utf8_lossy(&bytes).into_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            if !coord.rules_failed.swap(true, Ordering::SeqCst) {
                eprintln!(
                    "coordinator: could not read ~/.claude/manager.md, so no standing rules apply: {}",
                    canopy_core::fserr::bun_message(&e, "open", &file)
                );
            }
            None
        }
    }
}

/// `coordinatorBrief()`: the prompt a coordinator starts from: the config
/// dir's copy, else the bundled one, else the action's own line. Its last
/// line says where the goal was started. A goal under a standing manager
/// gets the manager's block (who it is, its memory, its earlier goals)
/// after Eric's standing rules (FR-089).
async fn coordinator_brief(s: &AppState, last: &str, manager: Option<&str>) -> String {
    let mut brief = String::new();
    for file in [
        join(&s.config_dir, "coordinator.md"),
        join(&canopy_core::version::canopy_dir(), "lib/coordinator.md"),
    ] {
        if let Ok(bytes) = tokio::fs::read(&file).await {
            brief = js_trim(&String::from_utf8_lossy(&bytes)).to_string();
        }
        if !brief.is_empty() {
            break;
        }
    }
    if brief.is_empty() {
        brief = action_spec("coordinate").map_or_else(String::new, |a| a.task);
    }
    let rules = standing_rules(&s.coordinator).await;
    let brief = with_standing_rules(&format!("{brief}\n\n{last}"), rules.as_deref());
    canopy_core::standing::with_standing_manager(&brief, manager)
}

/// `startCoordinator()`: a coordinator at a repo (FR-010), or from the top
/// at the goal anchor (FR-067). It runs only through the isolated
/// coordinator runner, on Claude Code with its permissions bypassed inside
/// that sandbox, and gets a `coordinator` token bound to its run and the
/// address it reaches canopy at. A start that fails revokes the token and
/// removes both folders.
pub async fn start_coordinator(
    s: &Arc<AppState>,
    repo: Repo,
    goal: &str,
    client: Option<&Value>,
    who: String,
    opts: GoalStart,
) -> Result<Run, Refusal> {
    let top = is_goal_anchor(&repo.id);
    if !top {
        if let Some(host) = &repo.host {
            return Err(Refusal::new(
                400,
                format!(
                    "a coordinator runs only on this machine; {} is on {host}",
                    repo.name
                ),
            ));
        }
        if truthy(repo.forge.as_ref()) {
            return Err(Refusal::new(
                400,
                format!(
                    "{} is on the forge; a coordinator starts at a repo on this machine",
                    repo.name
                ),
            ));
        }
        if canopy_core::scan::is_seed_path(&s.root, &repo.path) {
            return Err(Refusal::new(400, SEED_AGENT_REFUSAL));
        }
    }
    let coord = &s.coordinator;
    let (api, seeds) = coord.runner_or_refuse()?;
    if js_trim(goal).is_empty() {
        return Err(Refusal::new(400, "write the goal first"));
    }
    if !top && s.runs.runner.coordinator_for(&repo.id).is_some() {
        return Err(Refusal::new(
            409,
            format!("{} already has a coordinator going", repo.name),
        ));
    }
    // Claude Code alone, in bypass mode; a route's extra flags are dropped.
    // A goal from the top takes the coordinate route with no repo's
    // override, and the model and effort picked over it.
    let raw = (s.config)()
        .map(|c| c.raw)
        .map_err(|e| Refusal::new(500, e))?;
    let routing = Routing::from_config(&raw);
    let path = if top { "" } else { repo.path.as_str() };
    let mut agent = resolve_agent(&routing, path, "coordinate", None, None).settings;
    if let Some(m) = agent.as_object_mut() {
        m.insert("harness".into(), json!("claude"));
        m.insert("yolo".into(), json!(true));
        m.insert("extra".into(), json!(""));
        if let Some(model) = &opts.model {
            m.insert("model".into(), json!(model));
        }
        if let Some(effort) = &opts.effort {
            m.insert("effort".into(), json!(effort));
        }
    }
    let by = crate::runs::device_name_of(s, client);
    let id = mint_run_id();
    // its own folder under the coord runner's seeds, the same path in both
    // containers: no checkout, nothing of the repo's
    let cwd = join(&seeds, &id);
    let files = if top { opts.files } else { vec![] };
    // a files folder only for a goal that brings files
    let files_dir = (!files.is_empty()).then(|| goal_files_dir(&seeds, &id));
    let last = if top {
        let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
        goal_top_line(&opts.repos, files_dir.as_deref(), &names)
    } else {
        goal_repo_line(&repo.id)
    };
    // the manager's block is read before anything is made, so a manager
    // removed since the form was checked refuses the start cleanly
    let block = match &opts.manager {
        Some(m) => match crate::managers::brief_block(s, m).await {
            Ok(b) => Some(b),
            Err(canopy_core::standing::StandingError::NotFound(_)) => {
                return Err(Refusal::new(400, canopy_core::standing::NO_MANAGER));
            }
            Err(e) => return Err(Refusal::new(e.status(), e.message().to_string())),
        },
        None => None,
    };
    let mut spec = action_spec("coordinate").expect("the coordinate action");
    spec.task = coordinator_brief(s, &last, block.as_deref()).await;
    let made = {
        let cwd = cwd.clone();
        tokio::task::spawn_blocking(move || {
            use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&cwd)
                .map_err(|e| canopy_core::fserr::bun_message(&e, "mkdir", &cwd))?;
            std::fs::set_permissions(&cwd, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| canopy_core::fserr::bun_message(&e, "chmod", &cwd))
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
    };
    if let Err(e) = made {
        return Err(Refusal::new(
            500,
            format!("could not make the coordinator's folder {cwd}: {e}"),
        ));
    }
    let mut wrote = false;
    let mut minted: Option<String> = None;
    let started: Result<Run, Refusal> = async {
        if let Some(dir) = &files_dir {
            write_goal_files(dir, &files).await.map_err(|e| {
                Refusal::new(
                    500,
                    format!("could not write the goal's files to {dir}: {e}"),
                )
            })?;
            wrote = true;
        }
        let Some(book) = coord.book.get() else {
            return Err(Refusal::new(500, "the caller book is not open yet"));
        };
        let got = book.mint(
            CallerKind::Coordinator,
            MintOpts {
                label: format!("coordinator {}", repo.id),
                term: None,
                run: Some(id.clone()),
                user: crate::actor::actor().map(|a| a.person),
            },
        );
        minted = Some(got.caller.id.clone());
        let mut args = StartArgs::new(repo.clone(), "coordinate", spec, goal, agent);
        args.by = by;
        args.extras = StartExtras {
            id: Some(id.clone()),
            cwd: Some(cwd.clone()),
            env: Some(vec![
                ("CANOPY_API".into(), api),
                ("CANOPY_TOKEN".into(), got.token),
            ]),
            add_dirs: files_dir.clone().map(|d| vec![d]),
            who: Some(who),
            ..Default::default()
        };
        s.runs.runner.start(args).map_err(|e| match e {
            canopy_core::runner::RunError::StageAway(m) => Refusal::new(503, m),
            other => Refusal::new(400, other.message()),
        })
    }
    .await;
    match started {
        Ok(run) => {
            // the hooks hear the start's change before the answer, as the
            // TypeScript calls them inside the start
            s.branches.queue().drained().await;
            Ok(run)
        }
        Err(e) => {
            if let (Some(id), Some(book)) = (&minted, coord.book.get()) {
                let _ = book.revoke(id);
            }
            let _ = tokio::fs::remove_dir_all(&cwd).await;
            // write_goal_files removes a folder it made when it fails itself
            if let Some(dir) = files_dir.filter(|_| wrote) {
                let _ = tokio::fs::remove_dir_all(&dir).await;
            }
            Err(e)
        }
    }
}

/// `newGoal()`: `POST /api/coordinator/new` (FR-067), a goal from the top,
/// multipart, as the composer and the CLI send it. A backend that runs no
/// coordinator refuses before the form is read, and everything is checked
/// before anything is made.
async fn new_goal(
    s: &Arc<AppState>,
    who: String,
    headers: &axum::http::HeaderMap,
    body: axum::body::Body,
) -> Result<Run, Refusal> {
    // a backend that runs no coordinator says so before it takes an upload
    s.coordinator.runner_or_refuse()?;
    let content_type = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    if !content_type
        .to_lowercase()
        .starts_with("multipart/form-data")
    {
        return Err(Refusal::new(415, "send a goal as multipart/form-data"));
    }
    // read no further than the cap: a form sent in chunks names no length
    let Some(bytes) = crate::body::body_up_to(headers, body, GOAL_FORM_MAX).await else {
        return Err(Refusal::new(413, goal_too_big()));
    };
    let form: Form = match crate::goalform::parse(&content_type, &bytes) {
        Ok(f) => f,
        Err(FormError::Unreadable) => {
            return Err(Refusal::new(400, "the form could not be read"));
        }
        Err(FormError::TwoTypes) => {
            return Err(Refusal::new(
                400,
                "the form's content type names a URL-encoded form too",
            ));
        }
    };
    let text = |name: &str| match form.get(name) {
        Some(Part::Text(t)) => js_trim(t).to_string(),
        _ => String::new(),
    };
    let goal = match form.get("goal") {
        Some(Part::Text(t)) => t.clone(),
        _ => String::new(),
    };
    if goal.encode_utf16().count() > GOAL_LIMITS.goal {
        return Err(Refusal::new(
            400,
            format!("the goal is over {} characters", GOAL_LIMITS.goal),
        ));
    }
    // A goal under a standing manager (FR-089) holds the managers' turn from
    // its check that the manager has no goal going until its own goal is on
    // the record, so two starts for one manager never both pass.
    let manager_id = text("manager");
    let mut held = None;
    let mut manager = None;
    if !manager_id.is_empty() {
        held = Some(s.managers.goal_turn.lock().await);
        let record = crate::managers::for_new_goal(s, &manager_id)
            .await
            .map_err(|(status, words)| Refusal::new(status, words))?;
        manager = Some(record);
    }
    let mut named: Vec<String> = form
        .get_all("repos[]")
        .into_iter()
        .filter_map(|p| match p {
            Part::Text(t) if !js_trim(t).is_empty() => Some(js_trim(t).to_string()),
            _ => None,
        })
        .collect();
    // a goal under a manager that names no repos works on the manager's,
    // checked against this scan as named ones are
    if named.is_empty()
        && let Some(m) = &manager
    {
        named = m.repos.clone();
    }
    if named.len() > GOAL_LIMITS.repos {
        return Err(Refusal::new(
            400,
            format!("at most {} repos", GOAL_LIMITS.repos),
        ));
    }
    let mut repos: Vec<String> = vec![];
    for id in named {
        if !repos.contains(&id) {
            repos.push(id);
        }
    }
    {
        let tree = s.result.read().await;
        for id in &repos {
            let Some(repo) = tree.repos.iter().find(|r| &r.id == id) else {
                return Err(Refusal::new(400, format!("no repo {id} on this backend")));
            };
            if repo.host.is_some() || truthy(repo.forge.as_ref()) {
                return Err(Refusal::new(
                    400,
                    format!("{id} is not a folder on this machine"),
                ));
            }
            if canopy_core::scan::is_seed_path(&s.root, &repo.path) {
                return Err(Refusal::new(
                    400,
                    format!("{id} is an incubator seed; a goal names repos"),
                ));
            }
        }
    }
    let uploads: Vec<(&String, &Vec<u8>)> = form
        .get_all("file")
        .into_iter()
        .chain(form.get_all("files[]"))
        .filter_map(|p| match p {
            Part::File { name, data } => Some((name, data)),
            Part::Text(_) => None,
        })
        .collect();
    if uploads.len() > GOAL_LIMITS.files {
        return Err(Refusal::new(
            400,
            format!("at most {} files", GOAL_LIMITS.files),
        ));
    }
    if uploads.iter().map(|(_, d)| d.len()).sum::<usize>() > GOAL_LIMITS.bytes {
        return Err(Refusal::new(413, goal_too_big()));
    }
    let model = text("model");
    if !model.is_empty() && !takes_model("claude", &model) {
        return Err(Refusal::new(
            400,
            format!("claude does not take model {model}"),
        ));
    }
    let effort = text("effort");
    if !effort.is_empty() && !takes_effort("claude", &effort) {
        return Err(Refusal::new(
            400,
            format!("claude does not take effort {effort}"),
        ));
    }
    if uploads.iter().any(|(n, _)| n.is_empty()) {
        return Err(Refusal::new(
            400,
            "a goal's file was sent with an empty file name",
        ));
    }
    let labels: Vec<&str> = uploads.iter().map(|(n, _)| n.as_str()).collect();
    let names = goal_file_names(&labels);
    let files: Vec<GoalFile> = uploads
        .iter()
        .enumerate()
        .map(|(i, (_, data))| GoalFile {
            name: names.get(i).cloned().unwrap_or_else(|| "file".into()),
            data: (*data).clone(),
        })
        .collect();
    let client = text("client");
    let client = (!client.is_empty()).then(|| json!(client));
    let run = start_coordinator(
        s,
        goal_anchor(&s.root),
        &goal,
        client.as_ref(),
        who,
        GoalStart {
            repos,
            files,
            model: (!model.is_empty()).then_some(model),
            effort: (!effort.is_empty()).then_some(effort),
            manager: manager.as_ref().map(|m| m.id.clone()),
        },
    )
    .await?;
    if let Some(m) = &manager {
        crate::managers::goal_started(s, &m.id, &run.id, &goal).await;
    }
    drop(held);
    let state = s.clone();
    tokio::spawn(async move { prune_goals(&state).await });
    Ok(run)
}

/* ---------- a card's start ---------- */

/// The one seam between a card and what its run's start needs that will
/// not read: a group record, for a card that starts a group.
pub fn card_part(s: &AppState, card: &Value) -> Option<String> {
    let times = card.get("times").and_then(Value::as_f64).unwrap_or(1.0);
    if times > 1.0 && s.groups.unsure() {
        return Some("a group record will not read".into());
    }
    None
}

/// What a card's start came to, short of a child: the words it waits with,
/// or the words it fails with.
enum CardStop {
    Busy(String),
    Fail(String),
}

impl From<String> for CardStop {
    fn from(message: String) -> CardStop {
        CardStop::Fail(message)
    }
}

impl From<StartError> for CardStop {
    /// another branch run took the last slot while this one got ready, or
    /// the governor holds the card (FR-036): it waits either way
    fn from(e: StartError) -> CardStop {
        match e {
            StartError::SlotsFull(m) => CardStop::Busy(m),
            StartError::CapacityHeld { message, .. } => CardStop::Busy(message),
            other => CardStop::Fail(other.message()),
        }
    }
}

fn harness_of(agent: &Value) -> String {
    str_at(agent, "harness").unwrap_or("claude").to_string()
}

/// `cardFiles()`: a card that lists its goal's files gets a line for under
/// its note naming each, and the folder its run is given. The coordinator
/// can rewrite its goal's folder, so a name it planned with may be gone by
/// the start: that fails the card naming it.
async fn card_files(
    s: &AppState,
    coord_id: &str,
    task: &Value,
) -> Result<(Option<String>, Vec<String>), String> {
    let names: Vec<String> = list_at(task, "files")
        .iter()
        .filter_map(|f| f.as_str().map(String::from))
        .collect();
    if names.is_empty() {
        return Ok((None, vec![]));
    }
    let folder = goal_folder_with(s, coord_id, &names).await?;
    Ok((Some(card_files_line(&folder.dir, &names)), vec![folder.dir]))
}

/// `cardLoadoutFor`: resolve the card's explicit loadout (including its
/// per-card model, effort, skills, servers and provider overrides), or the
/// repo/machine/default loadout when the card leaves `equip.loadout` out.
/// Manager workers never inherit a group's default: profiles are the point of
/// a group, so `no_inherit` is true for that path.
async fn card_loadout_for(
    s: &Arc<AppState>,
    raw: &Value,
    task: &Value,
    repo: &Repo,
    claude_only: Option<&str>,
    no_inherit: bool,
) -> Result<(Option<Loadout>, Option<Value>), String> {
    let info = s.runs.loadouts.info();
    let equip = task.get("equip").filter(|e| e.is_object());
    let name = equip.and_then(|e| str_at(e, "loadout"));
    if name == Some(NO_LOADOUT) {
        return Ok((None, None));
    }
    if let Some(name) = name {
        let card: CardEquip = serde_json::from_value(equip.cloned().unwrap_or(Value::Null))
            .map_err(|_| format!("no loadout {name} in kit.json"))?;
        return loadout::card_loadout(&card, &info)
            .map(|l| (Some(l), None))
            .map_err(|e| e.to_string());
    }
    if no_inherit || repo.host.is_some() || repo.forge.is_some() {
        return Ok((None, None));
    }
    let routing = Routing::from_config(raw);
    let scope = AgentScope {
        kind: if truthy(task.get("workflow")) {
            "workflow"
        } else {
            "task"
        }
        .into(),
        name: if truthy(task.get("workflow")) {
            str_at(task, "workflow").unwrap_or("")
        } else {
            str_at(task, "action").unwrap_or("")
        }
        .into(),
    };
    let route = resolve_agent(&routing, &repo.path, "job", None, Some(&scope));
    let d =
        crate::runstart::inherited_loadout(s, raw, repo, claude_only, Some(route.from.as_str()))
            .await;
    let Some(name) = d.name else {
        return Ok((None, None));
    };
    let Some(mut loadout) = info.loadouts.into_iter().find(|l| l.name == name) else {
        return Ok((None, None));
    };
    loadout.canopy_tools = false;
    let from = d.from.map(|from| {
        let mut out = serde_json::Map::new();
        out.insert("from".into(), json!(from));
        if let Some(key) = d.key.filter(|key| !key.is_empty()) {
            out.insert("key".into(), json!(key));
        }
        Value::Object(out)
    });
    Ok((Some(loadout), from))
}

/// `startCoordProject`: turn a coordinator card into the incubator's normal
/// intake.  Read and type-check every goal file before calling `create`, so a
/// missing, unsupported or over-sized file leaves no sprout behind.
async fn start_coord_project(
    s: &Arc<AppState>,
    coord_id: &str,
    task: &Value,
) -> Result<Value, String> {
    if let Some(why) = project_refusal_async(s).await {
        return Err(why);
    }
    let names: Vec<String> = list_at(task, "files")
        .iter()
        .filter_map(|f| f.as_str().map(String::from))
        .collect();
    let mut files = Vec::new();
    if !names.is_empty() {
        let Some(seeds) = coord_seeds() else {
            return Err("the goal's files folder is gone".into());
        };
        // Validate all media types before opening any file.  This mirrors the
        // incubator route's inputType check and keeps the operation atomic.
        let mut typed = Vec::with_capacity(names.len());
        for name in &names {
            let Some(media_type) = canopy_core::sprout::input_type("", name) else {
                return Err(format!(
                    "the incubator takes audio, images, pdf, text and markdown; {name} is none of them"
                ));
            };
            typed.push((name.clone(), media_type));
        }
        let read = crate::goalfiles::read_goal_files(
            &seeds,
            coord_id,
            typed,
            |(name, _)| name.as_str(),
            canopy_core::sprout::INPUT_FILE_MAX as u64,
            canopy_core::sprout::INPUT_TOTAL_MAX as u64,
        )
        .await?;
        files = read
            .into_iter()
            .map(
                |((name, media_type), data)| canopy_core::incubator::IntakeFile {
                    label: name,
                    media_type,
                    data,
                },
            )
            .collect();
    }
    let intake = canopy_core::incubator::Intake {
        text: format!(
            "{}\n\n{}",
            str_at(task, "title").unwrap_or(""),
            str_at(task, "note").unwrap_or("")
        ),
        urls: vec![],
        files,
        repo: None,
        via: "coordinator".into(),
    };
    s.inc_keeper.inc.create(intake).await.map_err(|e| e.message)
}

async fn project_refusal_async(s: &AppState) -> Option<String> {
    let keeping = s.incubator.read().await;
    let mode = s.stages.stages_now(None, None)["mode"]
        .as_str()
        .unwrap_or("")
        .to_string();
    crate::incubator::takes_projects(&keeping, &mode, s.inc_keeper.inc.starts())
}

fn project_refusal(s: &AppState) -> Option<String> {
    let keeping = match s.incubator.try_read() {
        Ok(keeping) => keeping,
        // Planning is synchronous in `CoordDeps`; ownership is unknown while
        // another request holds this lock, so fail closed like a starting
        // keeper instead of admitting a project card.
        Err(_) => return Some(crate::incubator::Keeping::Starting.why().unwrap()),
    };
    let mode = s.stages.stages_now(None, None)["mode"]
        .as_str()
        .unwrap_or("")
        .to_string();
    crate::incubator::takes_projects(&keeping, &mode, s.inc_keeper.inc.starts())
}

fn tree_root(s: &AppState, repo: &Repo) -> String {
    join(
        &join(&s.config_dir, "trees"),
        &crate::tree::repo_key(&repo.path),
    )
}

/// A tree record and its checkout folder, read from the same files the tree
/// source scans.  `None` means the branch has not been kept yet.
fn coord_tree(s: &AppState, repo: &Repo, branch: &str) -> Option<(Value, String)> {
    let root = tree_root(s, repo);
    let file = join(&root, canopy_core::branchtrees::TREES_RECORD);
    let text = std::fs::read_to_string(file).ok()?;
    let records = canopy_core::branchtrees::parse_trees_record(&text).ok()?;
    let record = records.into_iter().find(|t| t.branch == branch)?;
    Some((record.json, join(&root, &record.slug)))
}

fn tree_card_in(s: &AppState, dir: &str) -> Option<Repo> {
    s.result
        .try_read()
        .ok()?
        .repos
        .iter()
        .find(|r| canopy_core::treewords::is_tree_card(&r.source) && r.path == dir)
        .cloned()
}

fn tree_checkout_busy(s: &AppState, repo_id: &str) -> bool {
    s.flows.flows.active_for(repo_id).is_some() || s.runs.runner.active_for(repo_id).is_some()
}

/// A coordinator task keeps the previous child by id. Follow-up starts need
/// the runner's full record, especially its harness and Claude session, so a
/// string from the task is not passed as if it were a run object.
fn coord_child_run(s: &AppState, task: &Value) -> Option<Value> {
    let id = str_at(task, "run")?;
    serde_json::to_value(s.runs.runner.get(id)?).ok()
}

async fn start_tree_run(s: &Arc<AppState>, args: TreeRunArgs<'_>) -> Result<ChildResume, String> {
    let TreeRunArgs {
        coord_id,
        task,
        source_repo,
        action,
        message,
        priority,
        after,
        loadout,
        loadout_from,
    } = args;
    // Tree HTTP mutations take this same lock. Re-read the record and scan
    // after taking it: a queued card can race a remove/clean or another card
    // that just claimed the tree while the first check was in flight.
    let _tree_guard = s.card_trees.writes.lock().await;
    let branch = str_at(task, "tree").unwrap_or("");
    let Some((record, dir)) = coord_tree(s, source_repo, branch) else {
        return Err(format!(
            "tree {branch} is no longer kept in {}",
            source_repo.name
        ));
    };
    let in_use = tree_card_in(s, &dir).is_none_or(|r| tree_checkout_busy(s, &r.id));
    match tree_step(branch, Some(&record), in_use) {
        TreeStep::Wait(words) => return Ok(ChildResume::Busy(words)),
        TreeStep::Fail(words) => return Err(words),
        TreeStep::Add => {
            return Err(format!(
                "tree {branch} is no longer kept in {}",
                source_repo.name
            ));
        }
        TreeStep::Start => {}
    }
    let Some(tree_repo) = tree_card_in(s, &dir) else {
        return Err(format!(
            "tree {branch} is ready, but canopy's scan does not list {dir}"
        ));
    };
    let raw = (s.config)().map_err(|e| e.to_string())?.raw;
    let routing = Routing::from_config(&raw);
    let scope = AgentScope {
        kind: "task".into(),
        name: str_at(task, "action").unwrap_or(action).into(),
    };
    let routed = resolve_agent(&routing, &source_repo.path, "job", None, Some(&scope)).settings;
    let harness = loadout
        .as_ref()
        .map(|l| l.harness.clone())
        .unwrap_or_else(|| harness_of(&routed));
    if action == "propose" && harness != "claude" {
        return Err("plan, then build needs Claude Code".into());
    }
    if let Some(why) = crate::flows::harness_refusal(s, &raw, &harness, &tree_repo.path) {
        return Err(why);
    }
    let (line, dirs) = card_files(s, coord_id, task).await?;
    let resume = after
        .filter(|child| harness == "claude" && str_at(child, "harness") == Some("claude"))
        .and_then(|child| str_at(child, "session"))
        .filter(|id| !id.is_empty())
        .map(String::from);
    let mut note = if after.is_some() && resume.is_none() {
        format!("{}\n\n{message}", str_at(task, "note").unwrap_or(""))
    } else {
        message.to_string()
    };
    if resume.is_none()
        && let Some(line) = line
    {
        note.push_str("\n\n");
        note.push_str(&line);
    }
    let base = StartExtras {
        parent: Some(coord_id.to_string()),
        priority: (priority != "interactive").then(|| priority.to_string()),
        add_dirs: (!dirs.is_empty()).then_some(dirs),
        resume,
        ..Default::default()
    };
    crate::branches::need_capacity(s, &harness, priority).map_err(|e| e.message())?;
    let (agent, equipped) = match loadout {
        Some(loadout) => crate::runstart::with_loadout(
            s,
            &tree_repo,
            &loadout.name,
            Some(&loadout),
            &routed,
            base,
            false,
            loadout_from,
        )
        .await
        .map_err(|e| e.message())?,
        None => (routed, crate::runstart::Equipped::plain(base)),
    };
    let (extras, held) = equipped.take();
    let spec = action_spec(action).ok_or_else(|| format!("unknown action: {action}"))?;
    let mut args = StartArgs::new(tree_repo.clone(), action, spec, &note, agent);
    args.by = Some("coordinator".into());
    args.extras = extras;
    match s.runs.runner.start(args) {
        Ok(run) => Ok(ChildResume::Run(
            serde_json::to_value(run).unwrap_or(Value::Null),
        )),
        Err(e) => {
            held.release(s);
            match e {
                canopy_core::runner::RunError::CapacityHeld { message, .. }
                | canopy_core::runner::RunError::BranchCap(message) => {
                    Ok(ChildResume::Busy(message))
                }
                other => Err(other.message()),
            }
        }
    }
}

struct TreeRunArgs<'a> {
    coord_id: &'a str,
    task: &'a Value,
    source_repo: &'a Repo,
    action: &'a str,
    message: &'a str,
    priority: &'a str,
    after: Option<&'a Value>,
    loadout: Option<Loadout>,
    loadout_from: Option<Value>,
}

async fn start_coord_tree(
    s: &Arc<AppState>,
    coord_id: &str,
    task: &Value,
    repo: &Repo,
    priority: &str,
    loadout: Option<Loadout>,
    loadout_from: Option<Value>,
) -> Result<ChildStart, CardStop> {
    let branch = str_at(task, "tree").unwrap_or("");
    let Some((record, dir)) = coord_tree(s, repo, branch) else {
        crate::cardtrees::add(s, repo, branch)
            .await
            .map_err(CardStop::Fail)?;
        return Ok(ChildStart::Busy(tree_making_words(branch)));
    };
    let in_use = tree_card_in(s, &dir).is_none_or(|r| tree_checkout_busy(s, &r.id));
    match tree_step(branch, Some(&record), in_use) {
        TreeStep::Add => Ok(ChildStart::Busy(tree_making_words(branch))),
        TreeStep::Wait(words) => Ok(ChildStart::Busy(words)),
        TreeStep::Fail(words) => Err(CardStop::Fail(words)),
        TreeStep::Start => {
            if tree_card_in(s, &dir).is_none() {
                return Err(CardStop::Fail(format!(
                    "tree {branch} is ready, but canopy's scan does not list {dir}"
                )));
            }
            start_tree_run(
                s,
                TreeRunArgs {
                    coord_id,
                    task,
                    source_repo: repo,
                    action: str_at(task, "action").unwrap_or("ask"),
                    message: str_at(task, "note").unwrap_or(""),
                    priority,
                    after: None,
                    loadout,
                    loadout_from,
                },
            )
            .await
            .map(|out| match out {
                ChildResume::Run(run) => ChildStart::Run(run),
                ChildResume::Busy(words) => ChildStart::Busy(words),
            })
            .map_err(CardStop::Fail)
        }
    }
}

async fn follow_coord_tree(
    s: &Arc<AppState>,
    coord_id: &str,
    task: &Value,
    message: &str,
    priority: &str,
) -> Result<ChildResume, String> {
    let repo_id = str_at(task, "repo").unwrap_or("");
    let repo = s
        .result
        .read()
        .await
        .repos
        .iter()
        .find(|r| r.id == repo_id)
        .cloned()
        .ok_or_else(|| format!("{repo_id} is no longer in the tree"))?;
    let branch = str_at(task, "tree").unwrap_or("");
    let Some((_, dir)) = coord_tree(s, &repo, branch) else {
        return Err(format!("tree {branch} is no longer kept in {}", repo.name));
    };
    let Some(tree_repo) = tree_card_in(s, &dir) else {
        return Err(format!("tree {branch} is no longer kept in {}", repo.name));
    };
    if tree_checkout_busy(s, &tree_repo.id) {
        return Ok(ChildResume::Busy(tree_busy_words(branch)));
    }
    let previous = coord_child_run(s, task);
    let raw = (s.config)().map_err(|e| e.to_string())?.raw;
    let (loadout, from) = card_loadout_for(s, &raw, task, &repo, None, false).await?;
    start_tree_run(
        s,
        TreeRunArgs {
            coord_id,
            task,
            source_repo: &repo,
            action: "ask",
            message,
            priority,
            after: previous.as_ref(),
            loadout,
            loadout_from: from,
        },
    )
    .await
}

async fn resume_coord_tree(
    s: &Arc<AppState>,
    coord_id: &str,
    task: &Value,
    child: &Value,
    priority: &str,
) -> Result<ChildResume, String> {
    let repo_id = str_at(task, "repo").unwrap_or("");
    let repo = s
        .result
        .read()
        .await
        .repos
        .iter()
        .find(|r| r.id == repo_id)
        .cloned()
        .ok_or_else(|| format!("{repo_id} is no longer in the tree"))?;
    let branch = str_at(task, "tree").unwrap_or("");
    let Some((_, dir)) = coord_tree(s, &repo, branch) else {
        return Err(format!("tree {branch} is no longer kept in {}", repo.name));
    };
    let Some(tree_repo) = tree_card_in(s, &dir) else {
        return Err(format!("tree {branch} is no longer kept in {}", repo.name));
    };
    if tree_checkout_busy(s, &tree_repo.id) {
        return Ok(ChildResume::Busy(tree_busy_words(branch)));
    }
    let raw = (s.config)().map_err(|e| e.to_string())?.raw;
    let (loadout, from) = card_loadout_for(s, &raw, task, &repo, None, false).await?;
    let message = after_limit();
    start_tree_run(
        s,
        TreeRunArgs {
            coord_id,
            task,
            source_repo: &repo,
            action: "ask",
            message: &message,
            priority,
            after: Some(child),
            loadout,
            loadout_from: from,
        },
    )
    .await
}

/// `startCoordChild()`: a coordinator's card as a branch run: the repo's
/// agent on its job route, `by` coordinator and `parent` the coordinator.
/// It lands through the landing queue. A repo whose branch slots are full
/// answers busy, and the card waits.
async fn start_coord_child(
    s: &Arc<AppState>,
    coord_id: &str,
    task: &Value,
    priority: &str,
) -> Result<ChildStart, String> {
    match coord_child(s, coord_id, task, priority).await {
        Ok(started) => Ok(started),
        Err(CardStop::Busy(words)) => Ok(ChildStart::Busy(words)),
        Err(CardStop::Fail(words)) => Err(words),
    }
}

async fn coord_child(
    s: &Arc<AppState>,
    coord_id: &str,
    task: &Value,
    priority: &str,
) -> Result<ChildStart, CardStop> {
    let card = str_at(task, "id").unwrap_or("");
    if is_project_card(task) {
        return Err(CardStop::Fail(format!(
            "{card} is a project card; it starts in the incubator"
        )));
    }
    let repo_id = str_at(task, "repo").unwrap_or("");
    let repo = {
        let tree = s.result.read().await;
        tree.repos.iter().find(|r| r.id == repo_id).cloned()
    };
    let Some(repo) = repo else {
        return Err(CardStop::Fail(format!(
            "{repo_id} is no longer in the tree"
        )));
    };
    if repo.host.is_some() || truthy(repo.forge.as_ref()) {
        return Err(CardStop::Fail(format!(
            "{} is not a folder on this machine",
            repo.name
        )));
    }
    if canopy_core::scan::is_seed_path(&s.root, &repo.path) {
        return Err(CardStop::Fail(format!(
            "{} is an incubator seed; its runs work in the seed, not on a branch",
            repo.name
        )));
    }
    let raw = (s.config)().map(|c| c.raw)?;
    // asked again: the machine may have changed since the card was taken
    if let Some(part) = card_part(s, task) {
        return Err(CardStop::Fail(part));
    }
    let times = task
        .get("times")
        .and_then(Value::as_f64)
        .map_or(1, |t| t as usize);
    // the runner's own count takes held branch runs too, so both are asked
    let going = crate::branches::branch_slots_taken(s, &repo.id)
        .max(s.runs.runner.branch_slots_for(&repo.id));
    if going + times > BRANCH_RUNS_PER_REPO {
        return Err(CardStop::Busy(format!(
            "{} has {going} branch runs going",
            repo.name
        )));
    }
    let work = WorkStart {
        title: str_at(task, "title").unwrap_or("").to_string(),
        from: json!({ "kind": "coordinator", "run": coord_id, "card": card }),
    };
    let action = str_at(task, "action").unwrap_or("").to_string();
    let note = str_at(task, "note").unwrap_or("").to_string();
    if task.get("tree").is_some_and(|tree| !tree.is_null()) {
        let (loadout, from) = card_loadout_for(
            s,
            &raw,
            task,
            &repo,
            (action == "propose").then_some("plan, then build needs Claude Code"),
            false,
        )
        .await
        .map_err(CardStop::Fail)?;
        return start_coord_tree(s, coord_id, task, &repo, priority, loadout, from).await;
    }
    if truthy(task.get("workflow")) {
        let (loadout, from) = card_loadout_for(s, &raw, task, &repo, Some(CARD_FLOW_CLAUDE), false)
            .await
            .map_err(CardStop::Fail)?;
        return coord_workflow(
            s,
            CoordWorkflowArgs {
                coord_id,
                task,
                repo: &repo,
                work,
                priority,
                raw: &raw,
                loadout,
                loadout_from: from,
            },
        )
        .await;
    }
    if times > 1 {
        // a group's members are low unless "start anyway" let the card go,
        // and it lands by Eric's hand: a fan-out is a choice to compare
        let (loadout, from) = card_loadout_for(s, &raw, task, &repo, None, true)
            .await
            .map_err(CardStop::Fail)?;
        let started = crate::branches::start_group(
            s,
            crate::branches::GroupStartArgs {
                repo,
                action,
                note,
                by: Some("coordinator".into()),
                who: None,
                times,
                profiles: None,
                auto_land: false,
                pr: false,
                priority: if priority == "interactive" {
                    "interactive".into()
                } else {
                    "low".into()
                },
                reviewers: None,
                parent: Some(coord_id.to_string()),
                work: Some(work),
                loadout,
                loadout_from: from,
            },
        )
        .await;
        return match started {
            Ok(group) => Ok(ChildStart::Group(group)),
            Err(StartError::Http(409, m)) => Err(CardStop::Busy(m)),
            Err(e) => Err(e.into()),
        };
    }
    let routing = Routing::from_config(&raw);
    let scope = AgentScope {
        kind: "task".into(),
        name: action.clone(),
    };
    let routed = resolve_agent(&routing, &repo.path, "job", None, Some(&scope)).settings;
    let (loadout, from) = card_loadout_for(
        s,
        &raw,
        task,
        &repo,
        (action == "propose").then_some("plan, then build needs Claude Code"),
        false,
    )
    .await
    .map_err(CardStop::Fail)?;
    let harness = loadout
        .as_ref()
        .map(|l| l.harness.clone())
        .unwrap_or_else(|| harness_of(&routed));
    if action == "propose" && harness != "claude" {
        return Err(CardStop::Fail("plan, then build needs Claude Code".into()));
    }
    if let Some(why) = crate::flows::harness_refusal(s, &raw, &harness, &repo.path) {
        return Err(CardStop::Fail(why));
    }
    // validate_plan keeps files off a card with times or a workflow, so
    // only a card's one run gets here with them
    let (line, dirs) = card_files(s, coord_id, task).await?;
    let note = match line {
        Some(line) => format!("{note}\n\n{line}"),
        None => note,
    };
    // a card's child names its parent and never `child`: the tool-child
    // refusal and depth are for runs a run starts through canopy's tools
    let extras = StartExtras {
        parent: Some(coord_id.to_string()),
        priority: (priority != "interactive").then(|| priority.to_string()),
        add_dirs: (!dirs.is_empty()).then_some(dirs),
        ..Default::default()
    };
    crate::branches::need_capacity(s, &harness, priority)?;
    let Some(spec) = action_spec(&action) else {
        return Err(CardStop::Fail(format!("unknown action: {action}")));
    };
    let (agent, equipped) = match loadout {
        Some(loadout) => crate::runstart::with_loadout(
            s,
            &repo,
            &loadout.name,
            Some(&loadout),
            &routed,
            extras,
            false,
            from,
        )
        .await
        .map_err(|e| CardStop::Fail(e.message()))?,
        None => (routed, crate::runstart::Equipped::plain(extras)),
    };
    let (extras, held) = equipped.take();
    let run = match crate::branches::start_branch_run(
        s,
        &repo,
        &action,
        &note,
        agent,
        Some("coordinator".into()),
        false,
        spec,
        extras,
        work,
        None,
    )
    .await
    {
        Ok(run) => run,
        Err(e) => {
            held.release(s);
            return Err(e.into());
        }
    };
    Ok(ChildStart::Run(
        serde_json::to_value(run).unwrap_or(Value::Null),
    ))
}

/// `startCoordWorkflow()`: a coordinator's card that names a workflow
/// (FR-065). The workflow is read from the source the card names, never by
/// name through the repo's merged list: the repo's own only when Eric
/// picked it (`workflowRepo`), else the bundled and user ones. The repo's
/// modes are laid over it. One plain step is a branch run with that step's
/// spec, as a trigger's but attended; anything more is a flow on a branch
/// of its own, at the pump's priority. Every step runs Claude Code. Every
/// refusal comes before anything is written.
async fn coord_workflow(
    s: &Arc<AppState>,
    args: CoordWorkflowArgs<'_>,
) -> Result<ChildStart, CardStop> {
    let CoordWorkflowArgs {
        coord_id,
        task,
        repo,
        work,
        priority,
        raw,
        loadout,
        loadout_from,
    } = args;
    let name = str_at(task, "workflow").unwrap_or("").to_string();
    let own = task.get("workflowRepo") == Some(&Value::Bool(true));
    let entries = {
        let (bundled, config_dir, path) = (bundled_dir(), s.config_dir.clone(), repo.path.clone());
        tokio::task::spawn_blocking(move || {
            load_workflows(&bundled, &config_dir, own.then_some(path.as_str()))
        })
        .await
        .unwrap_or_default()
    };
    // the repo's own of that name may be gone, and the merged list would
    // then answer the bundled one
    let found = find_workflow(&entries, &name)
        .filter(|w| w.get("listed") != Some(&Value::Bool(false)))
        .filter(|w| own == (str_at(w, "source") == Some("repo")))
        .cloned();
    let Some(found) = found else {
        return Err(CardStop::Fail(if own {
            format!("{} has no workflow {name} of its own", repo.name)
        } else {
            format!("no workflow {name}")
        }));
    };
    // the parser's words can quote the file, which is the repo's text and
    // not the coordinator's to read; the page's workflows list shows them
    let Ok(wf) = crate::flows::with_repo_modes(repo, &found).await else {
        return Err(CardStop::Fail(format!(
            "{}'s {} does not read; the repo's workflows show why",
            repo.name,
            canopy_core::flowmodes::FLOW_MODES_FILE
        )));
    };
    let plan = workflow_plan(&wf);
    if let Plan::Refused(why) = &plan {
        return Err(CardStop::Fail(why.clone()));
    }
    if let Some(why) = crate::flows::step_profile_refusal(raw, &wf) {
        return Err(CardStop::Fail(why));
    }
    let wf_name = str_at(&wf, "name").unwrap_or("").to_string();
    let routing = Routing::from_config(raw);
    let scope = AgentScope {
        kind: "workflow".into(),
        name: wf_name.clone(),
    };
    let routed_base =
        crate::flows::claude_step_agent(&routing, &repo.path, None, Some(&scope), CARD_FLOW_CLAUDE);
    if let Some(loadout) = loadout.as_ref()
        && loadout.harness != "claude"
    {
        return Err(CardStop::Fail(format!(
            "loadout {} runs {}; a card's flow needs Claude Code",
            loadout.name, loadout.harness
        )));
    }
    let base = loadout
        .as_ref()
        .map(|l| {
            // `with_loadout` performs the same merge at the actual start.  A
            // planned loadout is Claude's route with its model/effort laid on
            // it; this value is only used to validate every profile below.
            let mut out = routed_base.clone();
            if let Some(m) = out.as_object_mut() {
                m.insert("harness".into(), json!("claude"));
                m.insert("model".into(), json!(l.model));
                m.insert("effort".into(), json!(l.effort));
                if let Some(provider) = &l.provider {
                    m.insert("provider".into(), json!(provider));
                }
            }
            out
        })
        .unwrap_or_else(|| routed_base.clone());
    let select = {
        let (routing, path, scope, base) = (
            routing.clone(),
            repo.path.clone(),
            scope.clone(),
            base.clone(),
        );
        move |profile: Option<&str>| -> Value {
            match profile.filter(|p| !p.is_empty()) {
                Some(p) => {
                    resolve_agent(
                        &routing,
                        &path,
                        "job",
                        Some(&LaunchPick::Profile(p.to_string())),
                        Some(&scope),
                    )
                    .settings
                }
                None => base.clone(),
            }
        }
    };
    let steps = list_at(&wf, "steps");
    for step in steps.iter().filter(|st| truthy(st.get("body"))) {
        let harness = harness_of(&select(str_at(step, "agent")));
        if harness != "claude" {
            return Err(CardStop::Fail(format!(
                "step {} of {wf_name} runs {harness}; a card's flow needs Claude Code",
                str_at(step, "name").unwrap_or("")
            )));
        }
    }
    if let Some(why) = crate::flows::harness_refusal(s, raw, "claude", &repo.path) {
        return Err(CardStop::Fail(why));
    }
    // the governor before anything is made, so a held card writes nothing
    crate::branches::need_capacity(s, "claude", priority)?;
    let note = str_at(task, "note").unwrap_or("").to_string();
    if let Plan::Run { task, tools, turns } = plan {
        let mut spec = action_spec("ask").expect("the ask action");
        let text = |k: &str| str_at(&wf, k).unwrap_or("").to_string();
        spec.label = text("label");
        spec.verb = text("verb");
        spec.blurb = text("blurb");
        spec.allowed_tools = tools;
        spec.max_turns = turns as i64;
        spec.expects_change = truthy_at(&wf, "expectsChange");
        spec.task = task;
        let extras = StartExtras {
            parent: Some(coord_id.to_string()),
            priority: (priority != "interactive").then(|| priority.to_string()),
            ..Default::default()
        };
        let routed = select(steps.first().and_then(|st| str_at(st, "agent")));
        let (agent, equipped) = match loadout {
            Some(loadout) => crate::runstart::with_loadout(
                s,
                repo,
                &loadout.name,
                Some(&loadout),
                &routed,
                extras,
                false,
                loadout_from,
            )
            .await
            .map_err(|e| CardStop::Fail(e.message()))?,
            None => (routed, crate::runstart::Equipped::plain(extras)),
        };
        let (extras, held) = equipped.take();
        let run = match crate::branches::start_branch_run(
            s,
            repo,
            "ask",
            &note,
            agent,
            Some("coordinator".into()),
            false,
            spec,
            extras,
            work,
            None,
        )
        .await
        {
            Ok(run) => run,
            Err(e) => {
                held.release(s);
                return Err(e.into());
            }
        };
        return Ok(ChildStart::Run(
            serde_json::to_value(run).unwrap_or(Value::Null),
        ));
    }
    crate::branches::with_branch_start(s, &repo.id, async {
        let going = crate::branches::branch_slots_taken(s, &repo.id)
            .max(s.runs.runner.branch_slots_for(&repo.id));
        if going >= BRANCH_RUNS_PER_REPO {
            return Err(CardStop::Busy(format!(
                "{} has {going} branch runs going",
                repo.name
            )));
        }
        let starts = &s.flows.branches;
        let item = starts.mint_work(json!({ "title": work.title, "from": work.from }), &repo.id)?;
        // chosen first, so what the flow keeps under its id is in place
        // before the first step starts
        let id = mint_run_id();
        let dropped = |message: &str| {
            starts.close_work(
                &item,
                "dropped",
                &format!("the flow did not start: {message}"),
            );
        };
        let cut = match starts
            .cut_branch(repo.clone(), note.clone(), false, item.clone(), None)
            .await
        {
            Ok(cut) => cut,
            Err(e) => {
                dropped(&e.message());
                return Err(match e {
                    crate::flows::BranchRefusal::SlotsFull(m)
                    | crate::flows::BranchRefusal::CapacityHeld(m) => CardStop::Busy(m),
                    other => CardStop::Fail(other.message()),
                });
            }
        };
        let (dir, branch) = (
            cut.branch
                .get("dir")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            cut.branch
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        );
        let mut job = wf.clone();
        if let Some(m) = job.as_object_mut() {
            m.insert("agentRole".into(), json!("job"));
        }
        let agent: canopy_core::flow::StepAgent =
            Arc::new(move |profile, _workflow, _role| Ok(select(profile)));
        let mut held = None;
        let equip = if let Some(loadout) = loadout {
            let base = StartExtras {
                id: Some(crate::runtools::flow_tools_id(&id)),
                ..Default::default()
            };
            let selected = crate::flows::claude_step_agent(
                &Routing::from_config(raw),
                &repo.path,
                None,
                Some(&AgentScope {
                    kind: "workflow".into(),
                    name: wf_name.clone(),
                }),
                CARD_FLOW_CLAUDE,
            );
            let (_, equipped) = crate::runstart::with_loadout(
                s,
                repo,
                &loadout.name,
                Some(&loadout),
                &selected,
                base,
                false,
                loadout_from,
            )
            .await
            .map_err(|e| CardStop::Fail(e.message()))?;
            let (extras, h) = equipped.take();
            held = Some(h);
            extras
                .equip
                .and_then(|equip| serde_json::to_value(equip).ok())
        } else {
            None
        };
        let started = s.flows.flows.start(
            repo.clone(),
            job,
            &note,
            agent,
            StartOpts {
                branch: Some(cut),
                priority: Some(priority.to_string()),
                id: Some(id),
                equip,
                ..StartOpts::default()
            },
        );
        match started {
            Ok(flow) => Ok(ChildStart::Flow(Value::Object(flow))),
            Err(e) => {
                if let Some(held) = &held {
                    held.release(s);
                }
                dropped(&e);
                let _ =
                    canopy_core::worktree::remove_run_tree(&repo.path, &dir, Some(&branch), None)
                        .await;
                Err(CardStop::Fail(e))
            }
        }
    })
    .await
}

struct CoordWorkflowArgs<'a> {
    coord_id: &'a str,
    task: &'a Value,
    repo: &'a Repo,
    work: WorkStart,
    priority: &'a str,
    raw: &'a Value,
    loadout: Option<Loadout>,
    loadout_from: Option<Value>,
}

/// `resumeCoordChild()`: a card's child that ended on the plan's limit,
/// carried on (FR-036): a later run on the same branch, its session
/// resumed, as a new child of the same coordinator. Never where a follow-up
/// may not go: beside another writer on the branch, on a branch with a
/// landing entry, or on a PR the PR watch fixes from its comments.
async fn resume_coord_child(
    s: &Arc<AppState>,
    coord_id: &str,
    child: &Value,
    priority: &str,
) -> Result<ChildResume, String> {
    let rec = child
        .get("branch")
        .and_then(|b| str_at(b, "origin"))
        .and_then(|origin| s.landing.record(origin));
    let Some(rec) = rec else {
        return Err("its branch is gone, so the card cannot carry on".into());
    };
    let rec_id = str_at(&rec, "id").unwrap_or("").to_string();
    if crate::branches::branch_busy(s, &rec_id) {
        return Ok(ChildResume::Busy(canopy_core::landing::BRANCH_BUSY.into()));
    }
    let info = s.landing.info();
    let entry = list_at(&info, "entries")
        .iter()
        .find(|e| str_at(e, "id") == Some(rec_id.as_str()));
    if let Some(held) = canopy_core::landing::entry_refusal(entry) {
        return Ok(ChildResume::Busy(held));
    }
    if s.prs.holds(&rec_id) {
        return Ok(ChildResume::Busy(canopy_core::landing::PR_HELD.into()));
    }
    let started = crate::branches::starting_on(
        s,
        &rec_id,
        crate::branches::start_branch_fix(
            s,
            &rec,
            &after_limit(),
            "carry on after the limit",
            true,
            crate::branches::FixStart {
                priority: Some(priority.to_string()),
                parent: Some(coord_id.to_string()),
            },
        ),
    )
    .await;
    match started {
        Ok(run) => Ok(ChildResume::Run(
            serde_json::to_value(run).unwrap_or(Value::Null),
        )),
        Err(StartError::SlotsFull(m)) => Ok(ChildResume::Busy(m)),
        Err(StartError::CapacityHeld { message, .. }) => Ok(ChildResume::Busy(message)),
        Err(e) => Err(e.message()),
    }
}

/// `branchFacts()`: a branch by its origin as the landing queue and the PR
/// watch know it: its entry, its PR's address and whether it merged, the
/// sort's verdict, whether it opens a PR in place of the queue, and the
/// record's branch state and last run's end while the queue keeps the
/// record.
fn branch_facts(s: &AppState, origin: &str) -> Branch {
    let rec = s.landing.record(origin);
    let info = s.landing.info();
    let entries = list_at(&info, "entries").to_vec();
    let entry = entries
        .iter()
        .find(|e| str_at(e, "id") == Some(origin))
        .cloned();
    let prs = s.prs.info();
    let pr = prs.iter().find(|w| str_at(w, "id") == Some(origin));
    let status = pr
        .and_then(|p| p.get("state"))
        .and_then(|st| str_at(st, "status"));
    let review = rec.as_ref().and_then(|r| r.get("review"));
    Branch {
        entries: entry.is_some().then_some(entries),
        entry,
        pr_url: pr.and_then(|p| str_at(p, "url")).map(String::from),
        pr_merged: status == Some("merged"),
        pr_closed: status == Some("closed"),
        verdict: review
            .filter(|v| truthy(Some(v)))
            .and_then(|v| str_at(v, "verdict"))
            .map(String::from),
        open_pr: rec.as_ref().is_some_and(|r| truthy_at(r, "openPr")),
        branch_state: rec
            .as_ref()
            .and_then(|r| str_at(r, "state"))
            .map(String::from),
        branch_ended: rec
            .as_ref()
            .and_then(|r| r.get("endedAt"))
            .and_then(Value::as_f64)
            .map(|at| at as i64),
        // dropped with its worktree, or landed or merged (which the entry
        // or the PR says)
        gone: rec.is_none(),
        work_landed: false,
    }
}

/// `coordWorkflowNames()`: the workflows a coordinator's card in a repo may
/// name: the bundled and user ones that parse and are listed, and with
/// `with_repo` the repo's own as well, each marked. The two lists are read
/// apart, since a repo's own replaces a bundled one of its name in the
/// merged list, and a coordinator still names the bundled one.
async fn coord_workflow_names(s: &AppState, repo_id: &str, with_repo: bool) -> Vec<PlanWorkflow> {
    fn usable(list: &[Value]) -> impl Iterator<Item = &Value> {
        list.iter()
            .filter(|e| e.get("ok") == Some(&Value::Bool(true)))
            .filter_map(|e| e.get("workflow"))
            .filter(|w| w.get("listed") != Some(&Value::Bool(false)))
    }
    let read = |path: Option<String>| {
        let (bundled, config_dir) = (bundled_dir(), s.config_dir.clone());
        async move {
            tokio::task::spawn_blocking(move || {
                load_workflows(&bundled, &config_dir, path.as_deref())
            })
            .await
            .unwrap_or_default()
        }
    };
    let shared = read(None).await;
    let mut out: Vec<PlanWorkflow> = usable(&shared)
        .map(|w| PlanWorkflow {
            name: str_at(w, "name").unwrap_or("").to_string(),
            from_repo: false,
        })
        .collect();
    if !with_repo {
        return out;
    }
    let repo = {
        let tree = s.result.read().await;
        tree.repos.iter().find(|r| r.id == repo_id).cloned()
    };
    let Some(repo) = repo.filter(|r| r.host.is_none() && !truthy(r.forge.as_ref())) else {
        return out;
    };
    let merged = read(Some(repo.path.clone())).await;
    out.extend(
        usable(&merged)
            .filter(|w| str_at(w, "source") == Some("repo"))
            .map(|w| PlanWorkflow {
                name: str_at(w, "name").unwrap_or("").to_string(),
                from_repo: true,
            }),
    );
    out
}

/* ---------- what the hub asks of the server ---------- */

/// `CoordinatorDeps` over the served state, as index.ts wires them.
struct ServerCoord {
    me: Me,
    repos: Arc<Mutex<Vec<Repo>>>,
}

impl ServerCoord {
    fn state(&self) -> Option<Arc<AppState>> {
        self.me.get().and_then(Weak::upgrade)
    }

    fn repo(&self, id: &str) -> Option<Repo> {
        lock(&self.repos).iter().find(|r| r.id == id).cloned()
    }

    /// `broadcast`: the run's frame and the capacity hub's touch. No hub
    /// hears it: the cards are the coordinator hub's own.
    fn tell(&self, s: &AppState, run: Option<Run>) {
        let Some(run) = run else { return };
        let _ = s
            .events
            .send(json!({ "type": "run", "run": run }).to_string());
        if let Some(c) = s.capacity.get() {
            c.touch();
        }
    }
}

const STOPPING: &str = "the server is stopping";

impl CoordDeps for ServerCoord {
    fn run(&self, id: &str) -> Option<Value> {
        serde_json::to_value(self.state()?.runs.runner.get(id)?).ok()
    }

    fn runs(&self) -> Vec<Value> {
        let Some(s) = self.state() else { return vec![] };
        s.runs
            .runner
            .list()
            .iter()
            .filter_map(|r| serde_json::to_value(r).ok())
            .collect()
    }

    fn start_child<'a>(
        &'a self,
        coord_id: &'a str,
        task: &'a Value,
        priority: &'a str,
    ) -> Fut<'a, Result<ChildStart, String>> {
        Box::pin(async move {
            let s = self.state().ok_or(STOPPING)?;
            start_coord_child(&s, coord_id, task, priority).await
        })
    }

    fn resume_child<'a>(
        &'a self,
        coord_id: &'a str,
        task: &'a Value,
        child: &'a Value,
        priority: &'a str,
    ) -> Option<Fut<'a, Result<ChildResume, String>>> {
        Some(Box::pin(async move {
            // a tree card's child carries on in its tree, never on a branch
            if task.get("tree").is_some_and(|t| !t.is_null()) {
                let s = self.state().ok_or(STOPPING)?;
                return resume_coord_tree(&s, coord_id, task, child, priority).await;
            }
            let s = self.state().ok_or(STOPPING)?;
            resume_coord_child(&s, coord_id, child, priority).await
        }))
    }

    fn follows_trees(&self) -> bool {
        true
    }

    /// A blank follow-up carries on from the previous run in the kept tree.
    fn follow_tree<'a>(
        &'a self,
        coord_id: &'a str,
        task: &'a Value,
        note: Option<&'a str>,
        priority: &'a str,
    ) -> Option<Fut<'a, Result<ChildResume, String>>> {
        Some(Box::pin(async move {
            let s = self.state().ok_or(STOPPING)?;
            let message = note
                .map(js_trim)
                .filter(|note| !note.is_empty())
                .unwrap_or(CARRY_ON);
            follow_coord_tree(&s, coord_id, task, message, priority).await
        }))
    }

    fn start_project<'a>(
        &'a self,
        coord_id: &'a str,
        task: &'a Value,
    ) -> Option<Fut<'a, Result<Value, String>>> {
        Some(Box::pin(async move {
            let s = self.state().ok_or(STOPPING)?;
            start_coord_project(&s, coord_id, task).await
        }))
    }

    fn reads_sprouts(&self) -> bool {
        self.state().is_some_and(|s| {
            s.incubator
                .try_read()
                .is_ok_and(|keeping| *keeping == crate::incubator::Keeping::Owner)
        })
    }

    fn sprout(&self, id: &str) -> Option<Value> {
        let s = self.state()?;
        if !s
            .incubator
            .try_read()
            .is_ok_and(|keeping| *keeping == crate::incubator::Keeping::Owner)
        {
            return None;
        }
        s.inc_keeper.inc.get(id)
    }

    fn projects(&self) -> Option<String> {
        let s = self.state()?;
        project_refusal(&s)
    }

    fn say(&self, run_id: &str, text: &str) -> Result<(), String> {
        let s = self.state().ok_or(STOPPING)?;
        s.runs
            .runner
            .say(run_id, text, false)
            .map(|_| ())
            .map_err(|e| e.message())
    }

    fn repo_full(&self, repo: &str, need: usize) -> bool {
        self.state().is_some_and(|s| {
            crate::branches::branch_slots_taken(&s, repo) + need > BRANCH_RUNS_PER_REPO
        })
    }

    fn group(&self, id: &str) -> Option<Value> {
        self.state()?
            .groups
            .info()
            .into_iter()
            .find(|g| str_at(g, "id") == Some(id))
    }

    fn known(&self, repo: &str) -> Option<RepoLocation> {
        let r = self.repo(repo)?;
        Some(if r.host.is_some() || truthy(r.forge.as_ref()) {
            RepoLocation::Remote
        } else {
            RepoLocation::Local
        })
    }

    fn landing(&self, run: &Value) -> Branch {
        let origin = run.get("branch").and_then(|b| str_at(b, "origin"));
        match (self.state(), origin.filter(|o| !o.is_empty())) {
            (Some(s), Some(origin)) => branch_facts(&s, origin),
            _ => Branch::default(),
        }
    }

    fn branch(&self, origin: &str) -> Option<Branch> {
        Some(branch_facts(&*self.state()?, origin))
    }

    /// A flow as its last frame left it, never the engine's own copy: the
    /// hub's recheck runs inside the landing queue's and the groups'
    /// broadcast, which the flow engine reaches with its lock held.
    fn flow(&self, id: &str) -> Option<Value> {
        self.state()?.flows.seen.get(id).map(Value::Object)
    }

    /// kit.json's loadouts, as the coordinator caller is allowed to see them.
    fn loadouts(&self) -> LoadoutsInfo {
        self.state()
            .map(|s| s.runs.loadouts.info())
            .unwrap_or_default()
    }

    fn workflows<'a>(&'a self, repo: &'a str, with_repo: bool) -> Fut<'a, Vec<PlanWorkflow>> {
        Box::pin(async move {
            match self.state() {
                Some(s) => coord_workflow_names(&s, repo, with_repo).await,
                None => vec![],
            }
        })
    }

    fn goal_files<'a>(&'a self, coord_id: &'a str) -> Fut<'a, Vec<String>> {
        Box::pin(async move {
            match self.state() {
                Some(s) => goal_folder(&s, coord_id)
                    .await
                    .map(|f| f.files)
                    .unwrap_or_default(),
                None => vec![],
            }
        })
    }

    /// `isTreeCard`: a repo of the kept worktrees' source.
    fn tree_card(&self, repo: &str) -> bool {
        self.repo(repo)
            .is_some_and(|r| canopy_core::treewords::is_tree_card(&r.source))
    }

    fn set_cards(&self, coord_id: &str, tasks: Vec<Value>, next_card: Option<i64>) {
        if let Some(s) = self.state() {
            let run = s.runs.runner.set_cards(coord_id, tasks, next_card);
            self.tell(&s, run);
        }
    }

    fn set_held(&self, coord_id: &str, held: bool) {
        if let Some(s) = self.state() {
            let run = s.runs.runner.set_held(coord_id, held);
            self.tell(&s, run);
        }
    }

    fn unreadable(&self, card: &Value) -> Option<String> {
        let s = self.state()?;
        card_part(&s, card)
    }

    fn work_note(&self, id: &str, text: &str) {
        if let Some(s) = self.state() {
            s.branches.work.note(id, text, "canopy");
        }
    }

    fn work_state(&self, id: &str) -> Option<String> {
        let item = self.state()?.branches.work.get(id)?;
        str_at(&item, "state").map(String::from)
    }
}

/* ---------- routes ---------- */

/// `GET /api/coordinator/workflows`: the workflows a coordinator may name.
async fn workflows_route(State(s): State<Arc<AppState>>, method: Method) -> Response {
    if method != Method::GET {
        return crate::routes::not_found().await;
    }
    let (bundled, config_dir) = (bundled_dir(), s.config_dir.clone());
    let entries = tokio::task::spawn_blocking(move || load_workflows(&bundled, &config_dir, None))
        .await
        .unwrap_or_default();
    bun_answer(200, json!(coord_workflows(&entries)))
}

/// `POST /api/coordinator/new`.
async fn new_route(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    req: Request,
) -> Response {
    if req.method() != Method::POST {
        return crate::routes::not_found().await;
    }
    let who = crate::runs::by_whom(&crate::runs::caller_of(&caller));
    let (parts, body) = req.into_parts();
    match new_goal(&s, who, &parts.headers, body).await {
        Ok(run) => bun_answer(201, serde_json::to_value(run).unwrap_or(Value::Null)),
        Err(e) => e.response(),
    }
}

/// `POST /api/coordinator/{plan, tasks, start, hold, followup}`: the hub's.
async fn hub_route(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    Path(act): Path<String>,
    req: Request,
) -> Response {
    let known = ["plan", "tasks", "start", "hold", "followup"].contains(&act.as_str());
    if req.method() != Method::POST || !known {
        return crate::routes::not_found().await;
    }
    let caller = crate::runs::caller_of(&caller);
    let (parts, body) = req.into_parts();
    let read = crate::body::body_up_to(&parts.headers, body, MAX_BODY).await;
    s.coordinator.see_repos(&s).await;
    match s
        .coordinator
        .hub
        .answer(&act, read.as_deref(), caller.as_ref())
        .await
    {
        Some((status, body)) => answer(status, body),
        None => crate::routes::not_found().await,
    }
}

/// `GET /api/coordinator/status[?run=]` (FR-089): the status digest of a
/// goal's repos, as `GET /api/managers/status` answers it. A coordinator's
/// token reads its own run's; anyone else names the run. The run is held by
/// the plan's rule, so a coordinator never reads another's.
async fn status_route(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    req: Request,
) -> Response {
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return crate::routes::not_found().await;
    }
    let caller = crate::runs::caller_of(&caller);
    let named = crate::routes::param(req.uri(), "run").filter(|r| !js_trim(r).is_empty());
    let own = caller
        .as_ref()
        .is_some_and(|c| c.kind == CallerKind::Coordinator);
    if named.is_none() && !own {
        return answer(400, json!({ "error": "name the run" }));
    }
    let run = match s
        .coordinator
        .hub
        .own_run(named.map(Value::String).as_ref(), caller.as_ref())
    {
        Ok(run) => run,
        Err(e) => return answer(e.status, json!({ "error": e.message })),
    };
    let (status, body) = crate::managers::run_status(&s, &run).await;
    answer(status, body)
}

/// `POST /api/coordinator/remember {text[, run]}` (FR-089): a line a goal
/// proposes for its standing manager's memory, which waits for Eric to keep
/// or drop it. A coordinator's token proposes for its own run only; anyone
/// else names the run. 201 with the proposal, 200 when the line is known.
async fn remember_route(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    req: Request,
) -> Response {
    if req.method() != Method::POST {
        return crate::routes::not_found().await;
    }
    let caller = crate::runs::caller_of(&caller);
    let (parts, body) = req.into_parts();
    let Some(bytes) = crate::body::body_up_to(&parts.headers, body, MAX_BODY).await else {
        return answer(413, json!({ "error": "body too large" }));
    };
    let Ok(b) = crate::routes::object_body(&bytes) else {
        return answer(400, json!({ "error": "the body must be a JSON object" }));
    };
    let run = match s.coordinator.hub.own_run(b.get("run"), caller.as_ref()) {
        Ok(run) => run,
        Err(e) => return answer(e.status, json!({ "error": e.message })),
    };
    let id = str_at(&run, "id").unwrap_or("");
    // anything but a string is no line, which the store refuses in its words
    let text = b.get("text").and_then(Value::as_str).unwrap_or("");
    let (status, body) = crate::managers::remember(&s, id, text).await;
    answer(status, body)
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/coordinator/workflows", any(workflows_route))
        .route("/api/coordinator/new", any(new_route))
        // before the hub's acts, which would take them as unknown ones
        .route("/api/coordinator/status", any(status_route))
        .route("/api/coordinator/status/", any(status_route))
        .route("/api/coordinator/remember", any(remember_route))
        .route("/api/coordinator/remember/", any(remember_route))
        .route("/api/coordinator/{act}", any(hub_route))
        .route("/api/coordinator/{act}/", any(hub_route))
}

/// `POST /api/repos/run` with `coordinate`: a coordinator at a repo.
pub async fn start_route(
    s: &Arc<AppState>,
    repo: Repo,
    goal: &str,
    client: Option<&Value>,
    who: String,
) -> Response {
    match start_coordinator(s, repo, goal, client, who, GoalStart::default()).await {
        Ok(run) => bun_answer(201, serde_json::to_value(run).unwrap_or(Value::Null)),
        Err(e) => e.response(),
    }
}

#[cfg(test)]
mod tests;
