//! The router and its state, apart from `main` so tests can serve it.

use crate::routes::BunJson;
use axum::extract::{ConnectInfo, State};
use axum::http::Uri;
use axum::response::sse::{Event, Sse};
use axum::routing::get;
use axum::{Extension, Router};
use canopy_core::scan::{DEFAULT_IGNORE, ScanOptions};
use canopy_core::scope::ScopeView;
use canopy_core::store::{CanopyConfig, load_config};
use canopy_core::types::{LAUNCH_SOURCE, Repo, ScanResult, now_ms};
use canopy_core::version::{canopy_dir, read_build};
use futures_util::stream::{self, Stream, StreamExt};
use serde_json::{Value, json};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{RwLock, broadcast};
use tower_http::services::{ServeDir, ServeFile};

use crate::gate::{self, GateCaller, Gatekeeper};
use crate::gated::{self, Gates};
use crate::harnesses::backend_caps;
use crate::notes::Notes;
use crate::people::People;
use crate::presence::{Presence, TELL_AFTER, parse_stream};
use crate::routes::client_key;
use crate::routes::first_load;
use crate::tree::{ScanSelection, build_tree};
use crate::triggers::{TICK_EVERY, Triggers, tick_every};

pub(crate) type OwnRepoFn =
    Arc<dyn Fn(Repo) -> futures_util::future::BoxFuture<'static, bool> + Send + Sync>;
type ConfigFn = dyn Fn() -> Result<CanopyConfig, String> + Send + Sync;
type HarnessesFn = dyn Fn() -> Vec<&'static str> + Send + Sync;

/// how often the stream says it is alive, as a named event the page sees
pub const PING_EVERY: Duration = Duration::from_secs(25);

/// What a server is started on.
pub struct Setup {
    pub root: String,
    pub config_dir: String,
    pub about: Value,
    /// read before each scan and each config route, so an edit takes at once
    pub config: Box<ConfigFn>,
    /// the harnesses this backend offers now
    pub harnesses: Box<HarnessesFn>,
    pub people: Arc<People>,
    /// what this machine has for the routes it gates
    pub gates: Gates,
}

pub struct AppState {
    pub(crate) voice: crate::voice::Voice,
    pub costs: canopy_core::costledger::RunCosts,
    cost_repos: Arc<
        std::sync::RwLock<std::collections::HashMap<String, canopy_core::costledger::CostRepo>>,
    >,
    pub(crate) understand: Arc<crate::understand::UnderstandHub>,
    pub(crate) push: Arc<crate::push::PushHub>,
    pub(crate) asks: crate::asks::AskHub,
    pub(crate) tailchan: crate::tailchan::ChanHub,
    pub(crate) kit: Arc<crate::kit::KitHub>,
    pub(crate) clips: crate::clips::ClipsHub,
    pub root: String,
    pub config_dir: String,
    pub(crate) preview: crate::port_routes::PreviewSettings,
    pub card_trees: crate::cardtrees::CardTrees,
    /// The single allocator shared by kept trees and task sessions.
    pub ports: Arc<crate::portpool::PortPool>,
    pub(crate) own_remotes: Arc<crate::activity::OwnRemotes>,
    pub access: Arc<canopy_core::access::Access>,
    /// The read-side task hub; its first tmux read is lazy on a task request.
    pub tasks: Arc<tokio::sync::Mutex<crate::tasks::TaskHub>>,
    /// The serialized idle sweep planner and its durable pending ask.
    pub sweep: Arc<crate::sweep::SweepHub>,
    pub hostname: String,
    pub(crate) backend_name: String,
    pub config: Box<ConfigFn>,
    harnesses: Box<HarnessesFn>,
    pub result: Arc<RwLock<ScanResult>>,
    /// a file watcher per local source (`watch.rs`), started after the bind
    pub(crate) watchers: crate::watch::Watchers,
    pub(crate) scan_turn: tokio::sync::Mutex<()>,
    pub(crate) pull_counts: std::sync::Mutex<canopy_core::github::PullCounts>,
    pub mark_revision: std::sync::atomic::AtomicU64,
    pub about: Value,
    /// every frame the `/api/events` streams send, as JSON text
    pub events: broadcast::Sender<String>,
    pub people: Arc<People>,
    /// the container's default gateway, which docker's proxy hands every
    /// client as its address (Linux only)
    pub gateway: Option<String>,
    pub gates: Gates,
    /// Jev through the AI gateway where a key is set (`jev.rs`): the flows'
    /// evaluator and judge, and the scenario judge of the landing queue,
    /// the scenario routes and the PR watch
    pub jev: Option<Arc<crate::jev::Gateway>>,
    /// the pages' event streams and the browsers they say they are
    pub presence: Presence,
    pub helpers: crate::helpers::Helpers,
    pub caller_streams: crate::caller_streams::CallerStreams,
    pub history: crate::settings_reads::HistoryCache,
    /// quick notes, whose reminders the trigger tick delivers
    pub notes: Arc<Notes>,
    /// standing managers (FR-089): what their routes and goals hold between
    /// calls; the records themselves are files under the config dir
    pub managers: crate::managers::Managers,
    /// The workspace Library's lazy Python adapter and HTTP proxy.
    pub library: std::sync::OnceLock<Arc<crate::library::Library>>,
    /// The Library's cross-backend metadata sync, kept separate from the
    /// lazy worker so seed/adopt can run before a page opens the Library.
    pub library_sync: Arc<crate::libsync::LibrarySync>,
    pub launcher: canopy_core::launcher::Launcher,
    /// The local reader's one-time startup key state for `/api/secrets`.
    pub(crate) secret_writer: Option<crate::secret_writer::Relay>,
    pub secret_reader: Arc<crate::secret_reader::SecretReader>,
    pub(crate) ranger: crate::ranger::Ranger,
    pub(crate) awake: crate::awake::KeepAwake,
    pub(crate) pulses: crate::pulse::Pulses,
    pub(crate) registry: crate::registry::Registry,
    pub(crate) broker: crate::broker::Broker,
    /// Peer sync's FIFO and the state it lays onto repository cards.
    pub peer_hub: Arc<crate::peers::PeerHub>,
    /// the screen layout profiles and their changed built-ins
    pub layouts: Arc<crate::layouts::Layouts>,
    /// each person's quick replies, carried between their devices
    pub quick_replies: crate::quickreplies::QuickReplies,
    /// the trigger engine (`triggers.rs`), which keeps its events while
    /// this server holds the flows lock
    pub triggers: Arc<Triggers>,
    /// the flows lock, while this server holds it (`keep_flows`)
    pub flows_lock: std::sync::Mutex<Option<canopy_core::flowslock::Held>>,
    /// The incubator serves disk records read-only until it owns restoration.
    pub incubator: RwLock<crate::incubator::Keeping>,
    /// The incubator itself on the real store, seeds and flows (`keeper.rs`);
    /// it holds no sprout until this server keeps the flows lock.
    pub inc_keeper: Arc<crate::keeper::Keeper>,
    /// The stage runner client, watch and seed hooks (`stages.rs`).
    pub stages: Arc<crate::stages::StageRuntime>,
    /// the health hub and the capacity readings, set by `main` once the
    /// gate is built (`selfcheck.rs`, `capacity.rs`); unset, their routes
    /// answer 503. `shells` is the shell routes' own, for health's tmux check.
    pub health: std::sync::OnceLock<Arc<crate::selfcheck::HealthServer>>,
    pub capacity: std::sync::OnceLock<Arc<crate::capacity::CapacityHub>>,
    pub shells: std::sync::OnceLock<Arc<crate::terms::Terms>>,
    /// the landing queue (`landing.rs`), which keeps its records where
    /// `not_kept_why` finds nothing in the way
    pub landing: Arc<crate::landing::LandingHub>,
    /// The warm worktree pool (`warm.rs`), adopted under the flows lock.
    pub warm: Arc<crate::warm::WarmPool>,
    /// Durable best-of-N groups (`groups.rs`), kept under the flows lock.
    pub groups: Arc<crate::groups::GroupHub>,
    /// Wiring for `GroupHub`, exposed for integration test hooks (e.g. reviewer preflight).
    #[cfg(test)]
    pub group_deps: Arc<crate::groups::ServerGroupDeps>,
    /// The PR watch (`prs.rs`), keeping its records once the flows lock is held.
    pub prs: Arc<crate::prs::PrHub>,
    /// the runner and its transcripts (`runs.rs`)
    pub runs: Arc<crate::runs::Runs>,
    /// the flows hub (`flows.rs`), on the runner, keeping its records while
    /// this server holds the flows lock
    pub flows: Arc<crate::flows::FlowsHub>,
    /// the trigger engine's outside hooks, which feed health its poll checks
    pub trigger_outside: Arc<crate::triggerwork::ServerOutside>,
    /// branch runs' side: the work ledger, the live collisions and the
    /// runner's ordered hooks (`branches.rs`)
    pub branches: Arc<crate::branches::Branches>,
    /// the coordinator hub, its runner's client and its listener's state
    /// (`coordrunner.rs`)
    pub coordinator: Arc<crate::coordrunner::CoordServer>,
    /// this state, for the runner's hooks, which come back to it
    pub me: Arc<std::sync::OnceLock<std::sync::Weak<AppState>>>,
}

/// The config as the Bun server reads it.
pub fn read_config() -> Result<CanopyConfig, String> {
    load_config().map_err(|e| e.to_string())
}

/// `DEFAULT_IGNORE` as owned names.
pub(crate) fn default_ignore() -> Vec<String> {
    DEFAULT_IGNORE.iter().map(|s| s.to_string()).collect()
}

/// The folder names the scan and the watchers skip: the defaults and the
/// config's own.
pub(crate) fn ignore_list(cfg: &CanopyConfig) -> Vec<String> {
    let mut ignore = default_ignore();
    ignore.extend(cfg.ignore.iter().cloned());
    ignore
}

/// The config's scan settings, as the Bun server reads them.
fn scan_options(cfg: &CanopyConfig, own: Arc<crate::activity::OwnRemotes>) -> ScanOptions {
    ScanOptions {
        max_depth: Some(cfg.max_depth),
        ignore: Some(ignore_list(cfg)),
        tip_remotes: Some(Box::new(move |path| Some(own.tips(path)))),
    }
}

/// `os.hostname()`.
pub fn hostname() -> String {
    std::process::Command::new("hostname")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// The default route's gateway in `/proc/net/route` (`parseDefaultGateway`
/// in core/helper.ts): its little-endian hex as dotted octets.
pub fn parse_default_gateway(text: &str) -> Option<String> {
    for line in text.split('\n').skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 3 || f[1] != "00000000" {
            continue;
        }
        let hex = f[2];
        if hex.len() != 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let octets: Vec<String> = (0..4)
            .rev()
            .map(|i| {
                u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)
                    .unwrap_or(0)
                    .to_string()
            })
            .collect();
        return Some(octets.join("."));
    }
    None
}

fn default_gateway() -> Option<String> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    std::fs::read_to_string("/proc/net/route")
        .ok()
        .and_then(|t| parse_default_gateway(&t))
}

impl AppState {
    pub(crate) fn repo_owner(&self) -> OwnRepoFn {
        let access = self.access.clone();
        let root = self.root.clone();
        Arc::new(move |repo| {
            let access = access.clone();
            let root = root.clone();
            Box::pin(async move { access.owns_repo(&root, &repo).await })
        })
    }

    /// The first tree built; a launch root that will not scan fails the
    /// start, as the Bun server's does.
    pub async fn start(s: Setup) -> Result<Self, String> {
        Self::start_with_tick(s, TICK_EVERY).await
    }

    /// `start` with the trigger engine ticking every `tick` (30 seconds in
    /// `start`; a test's own period). The engine keeps nothing until
    /// `keep_flows` takes the flows lock.
    pub async fn start_with_tick(s: Setup, tick: std::time::Duration) -> Result<Self, String> {
        // `hasGatewayKey()`, read once as index.ts reads it for its hooks
        let jev = s.gates.evaluator.then(crate::jev::Gateway::from_env);
        Self::start_with_jev(s, tick, jev).await
    }

    /// `start_with_tick` with the gateway handed in: a test's stand-in, or
    /// none for a server with no key.
    pub async fn start_with_jev(
        s: Setup,
        tick: std::time::Duration,
        jev: Option<Arc<crate::jev::Gateway>>,
    ) -> Result<Self, String> {
        let stages = crate::stages::StageRuntime::from_env();
        let cfg = (s.config)()?;
        stages.install_git_hooks(&s.root);
        let backend = backend_caps(&(s.harnesses)());
        canopy_core::store::remember_root_at(&s.config_dir, &s.root)?;
        let own_remotes = Arc::new(crate::activity::OwnRemotes::default());
        own_remotes.note_peers(&crate::peers::configured_settings(&cfg.raw)?.peers);
        let mut result = build_tree(
            &s.root,
            &s.config_dir,
            &cfg.raw,
            &scan_options(&cfg, own_remotes.clone()),
            backend,
            None,
            ScanSelection::All,
        )
        .await;
        if let Some(e) = result
            .sources
            .iter()
            .find(|x| x.source.id == LAUNCH_SOURCE)
            .and_then(|x| x.error.clone())
        {
            return Err(e);
        }
        if canopy_core::store::harness_paths(&cfg.raw).is_none() {
            let found = result
                .repos
                .iter()
                .filter(|r| r.harness == Some(true))
                .map(|r| r.path.clone())
                .collect::<Vec<_>>();
            let paths = canopy_core::store::seed_harness_at(&s.config_dir, &found)?;
            canopy_core::repo_marks::Mark::Harness.link(&mut result.repos, &paths);
        }
        if stages.has_runner() {
            let (runtime, root, dir, raw) = (
                stages.clone(),
                s.root.clone(),
                s.config_dir.clone(),
                cfg.raw.clone(),
            );
            tokio::task::spawn_blocking(move || runtime.refresh_claude_stages(&root, &dir, &raw))
                .await
                .map_err(|e| e.to_string())?;
            stages.first_hello().await;
        }
        let (events, _) = broadcast::channel(1024);
        let notes = Arc::new(Notes::new(&s.config_dir, events.clone()));
        let layouts = Arc::new(crate::layouts::Layouts::new(&s.config_dir, events.clone()));
        let quick_replies = crate::quickreplies::QuickReplies::new(&s.config_dir, events.clone());
        let cost_repos = Arc::new(std::sync::RwLock::new(
            result
                .repos
                .iter()
                .map(|r| {
                    (
                        r.id.clone(),
                        canopy_core::costledger::CostRepo {
                            path: r.path.clone(),
                            name: r.name.clone(),
                        },
                    )
                })
                .collect::<std::collections::HashMap<_, _>>(),
        ));
        let costs_dir = canopy_core::pathx::join(&s.config_dir, "costs");
        let write_dir = costs_dir.clone();
        let prior_dir = costs_dir;
        let repos_lookup = cost_repos.clone();
        let costs = canopy_core::costledger::RunCosts::with_prior(
            move |entry| {
                let dir = write_dir.clone();
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    rt.spawn(async move {
                        if let Err(err) =
                            canopy_core::costledger::append_cost_at(&entry, &dir).await
                        {
                            eprintln!("costs: could not write the ledger: {err}");
                        }
                    });
                }
            },
            move |id| {
                repos_lookup
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(id)
                    .cloned()
            },
            move |session| {
                let dir = prior_dir.clone();
                async move {
                    let since = canopy_core::costledger::since_days(90, now_ms() as f64);
                    let rows = canopy_core::costledger::read_costs_at(since, &dir).await;
                    canopy_core::costledger::session_seen(&rows, &session)
                }
            },
        );
        let result = Arc::new(RwLock::new(result));
        let me: Arc<std::sync::OnceLock<std::sync::Weak<AppState>>> = Arc::default();
        let trigger_outside = Arc::new(crate::triggerwork::ServerOutside::new(me.clone()));
        let triggers = crate::triggers::server_hub(
            &s.root,
            &s.config_dir,
            result.clone(),
            notes.clone(),
            events.clone(),
            Arc::new(crate::triggerwork::ServerWork::new(me.clone())),
            trigger_outside.clone(),
        );
        tokio::spawn(tick_every(triggers.clone(), tick));
        let landing = crate::landing::new_hub(
            &s.config_dir,
            result.clone(),
            events.clone(),
            crate::jev::scenario_judge(&jev),
            me.clone(),
        );
        let warm = crate::warm::WarmPool::for_server(&s.config_dir, me.clone());
        let prs = crate::prs::new_hub(&s.config_dir, crate::jev::scenario_judge(&jev), me.clone());
        let (groups, group_deps) = crate::groups::new_hub(&s.config_dir, me.clone());
        #[cfg(not(test))]
        let _ = group_deps;
        let branches = crate::branches::Branches::new(me.clone(), &s.config_dir, events.clone());
        let hostname = hostname();
        let backend = canopy_core::backends::self_name(
            canopy_core::backends::config_self(&cfg.raw).as_deref(),
            &hostname,
        );
        let secret_reader = Arc::new(
            crate::secret_reader::SecretReader::new(&s.config_dir, &backend)
                .with_board(result.clone()),
        );
        let secret_writer = crate::secret_writer::Relay::from_env(&backend);
        let awake = crate::awake::KeepAwake::new(
            cfg.raw["awake"].as_str().unwrap_or("off"),
            events.clone(),
        );
        let ranger = crate::ranger::Ranger::new(&backend, &cfg.raw, &s.config_dir);
        let coordinator = crate::coordrunner::CoordServer::from_env(me.clone());
        let runs = Arc::new(crate::runs::Runs::new(
            &s.root,
            &s.config_dir,
            events.clone(),
            backend.clone(),
            crate::runs::status_hook(me.clone()),
            stages.clone(),
            crate::runs::RunWire {
                me: me.clone(),
                hooks: branches.queue(),
                coord: coordinator.clone(),
            },
        ));
        runs.recover().await;
        // the stall watchdog, whose stopped runs the trigger engine follows
        let stalls = crate::stalls::StallHub::new(
            Arc::new(crate::stalls::ServerStalls {
                me: me.clone(),
                runner: runs.runner.clone(),
            }),
            None,
        );
        tokio::spawn(crate::stalls::watch(stalls.clone()));
        let flows = crate::flows::FlowsHub::new(crate::flows::FlowsSetup {
            root: s.root.clone(),
            config_dir: s.config_dir.clone(),
            runner: runs.runner.clone(),
            events: events.clone(),
            triggers: triggers.clone(),
            landing: landing.clone(),
            me: me.clone(),
            hooks: branches.queue(),
            branches: Arc::new(crate::branches::ServerStarts { me: me.clone() }),
            jev: jev.clone(),
        });
        // every change of the runner's reaches the flows first on the one
        // ordered hook task (`branches.rs`); the branch starts read the flows
        // and the stall hub's resumes, and a run starting in a checkout hears
        // of the workflow going there from the flows as last sent
        let _ = flows.stalls.set(stalls.clone());
        // the incubator, on the flows hub its stages run through
        let inc_keeper = crate::keeper::Keeper::new(crate::keeper::KeeperSetup {
            root: s.root.clone(),
            config_dir: s.config_dir.clone(),
            backend: backend.clone(),
            events: events.clone(),
            me: me.clone(),
            stages: stages.clone(),
            flows: flows.clone(),
        });
        let _ = branches.flows.set(flows.clone());
        let _ = branches.stalls.set(stalls.clone());
        let seen = flows.seen.clone();
        let _ = runs
            .slots
            .workflow
            .set(Arc::new(move |repo: &str| seen.verb_for(repo)));
        let sync_root = s.root.clone();
        let sync_config = s.config_dir.clone();
        let settings_dir = sync_config.clone();
        let sync_settings: crate::libsync::SettingsFn = Arc::new(move || {
            canopy_core::store::load_config_at(&settings_dir)
                .map(|cfg| crate::libsync::LibrarySyncSettings::from_config(&cfg))
                .map_err(|error| error.to_string())
        });
        let library_sync = crate::libsync::LibrarySync::new(sync_root, sync_config, sync_settings);
        let launcher_events = events.clone();
        let launcher = canopy_core::launcher::Launcher::new(move |frame| {
            let _ = launcher_events.send(canopy_core::jsjson::stringify_compact(&frame));
        });
        let task_tmux = if s.gates.tmux {
            canopy_core::tmux::find_tmux().map(|bin| {
                canopy_core::tmux::tmux_argv(
                    &bin,
                    &canopy_core::pathx::join(&s.config_dir, "tmux.sock"),
                    &canopy_core::pathx::join(&canopy_dir(), "lib/tmux.conf"),
                )
            })
        } else {
            None
        };
        let config_dir = s.config_dir.clone();
        let ports = tokio::task::spawn_blocking(move || {
            let pool = crate::portpool::PortPool::from_env();
            pool.seed_tree_records(&config_dir);
            Arc::new(pool)
        })
        .await
        .map_err(|error| error.to_string())?;
        let tasks = Arc::new(tokio::sync::Mutex::new(crate::tasks::TaskHub::new(
            crate::tasks::TaskHubDeps::production(s.config_dir.clone(), task_tmux, ports.clone()),
        )));
        let preview = crate::port_routes::PreviewSettings::from_env();
        preview.set_persist_path(&s.config_dir);
        let server_start = s
            .about
            .get("startedAt")
            .and_then(Value::as_f64)
            .unwrap_or_else(|| now_ms().max(0) as f64);
        let sweep = crate::sweep::SweepHub::new(crate::sweep::production_deps(
            &s.config_dir,
            server_start,
            me.clone(),
        ));
        let understand = Arc::new(crate::understand::UnderstandHub::new(&s.config_dir));
        let push_subject = canopy_core::types::normalize_push(cfg.raw.get("push"))
            .get("subject")
            .and_then(Value::as_str)
            .unwrap_or(canopy_core::types::PUSH_SUBJECT)
            .to_string();
        let push = crate::push::PushHub::new(
            canopy_core::pathx::join(&s.config_dir, "push"),
            push_subject,
            backend.clone(),
            std::sync::Weak::new(),
        );
        let kit = Arc::new(crate::kit::KitHub::new(backend.clone(), s.root.clone()));
        let clips = crate::clips::ClipsHub::new(s.config_dir.clone(), events.clone());
        Ok(Self {
            root: s.root,
            config_dir: s.config_dir,
            card_trees: Default::default(),
            preview,
            ports,
            own_remotes,
            access: Default::default(),
            tasks,
            sweep,
            hostname,
            backend_name: backend,
            config: s.config,
            harnesses: s.harnesses,
            result,
            watchers: Default::default(),
            scan_turn: Default::default(),
            pull_counts: Default::default(),
            mark_revision: 0.into(),
            about: s.about,
            events,
            people: s.people,
            gateway: default_gateway(),
            voice: crate::voice::Voice::configured(s.gates.voice),
            costs,
            cost_repos,
            understand,
            push,
            asks: Default::default(),
            tailchan: Default::default(),
            kit,
            clips,
            gates: s.gates,
            jev,
            presence: Presence::default(),
            helpers: Default::default(),
            caller_streams: Default::default(),
            history: Default::default(),
            notes,
            managers: Default::default(),
            library: std::sync::OnceLock::new(),
            library_sync,
            launcher,
            secret_reader,
            secret_writer,
            ranger,
            broker: Default::default(),
            registry: Default::default(),
            awake,
            pulses: Default::default(),
            peer_hub: Arc::new(crate::peers::PeerHub::new()),
            layouts,
            quick_replies,
            triggers,
            flows_lock: std::sync::Mutex::new(None),
            incubator: RwLock::new(crate::incubator::Keeping::Starting),
            inc_keeper,
            stages,
            health: std::sync::OnceLock::new(),
            capacity: std::sync::OnceLock::new(),
            shells: std::sync::OnceLock::new(),
            landing,
            warm,
            prs,
            groups,
            #[cfg(test)]
            group_deps,
            runs,
            flows,
            trigger_outside,
            branches,
            coordinator,
            me,
        })
    }

    /// Takes the flows lock for this server, as index.ts does once its port
    /// is bound, and with it the records the last server left: the work
    /// ledger, the landing queue, the flows and the trigger events. A canopy
    /// that holds it already keeps them instead. True when held.
    pub async fn keep_flows(&self) -> bool {
        use canopy_core::flowslock::{FlowsLock, booted_at, flows_dir, lock_flows};
        let dir = flows_dir(&self.config_dir);
        let at = dir.clone();
        let got = tokio::task::spawn_blocking(move || lock_flows(&at, booted_at())).await;
        let holder = match got {
            Ok(Ok(FlowsLock::Owner(held))) => {
                *self
                    .flows_lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(held);
                // as index.ts's adopt takes them: the work ledger first, so
                // a run a restored record starts is written on its item; the
                // landing records read unless one will not hold;
                // the flows the last server left; the landing queue worked,
                // with what the restored flows' runs said meanwhile; then
                // the trigger events waiting on both
                self.branches.work.adopt().await;
                let dir = self.config_dir.clone();
                let landing =
                    tokio::task::spawn_blocking(move || crate::landing::keeps_records(&dir))
                        .await
                        .unwrap_or(false);
                if landing {
                    self.landing.adopt_records().await;
                    // A restored branch flow may settle and open a PR during adoption.
                    self.prs.adopt_records().await;
                } else {
                    if crate::routes::has_json(&canopy_core::pathx::join(&self.config_dir, "prs"))
                        || crate::routes::has_json(&canopy_core::pathx::join(
                            &self.config_dir,
                            "landing/runs",
                        ))
                    {
                        self.prs.mark_unsure("landing records were not kept");
                    }
                    if crate::routes::has_json(&canopy_core::pathx::join(
                        &self.config_dir,
                        "landing/groups",
                    )) {
                        self.groups.mark_unsure();
                    }
                }
                let repos = self.result.read().await.repos.clone();
                let raw = (self.config)().map(|c| c.raw).unwrap_or(Value::Null);
                self.flows.keep(repos, raw).await;
                // the sprouts the last server left, once their flows are back;
                // then the page hears that this canopy keeps the incubator,
                // and its leftovers are swept
                if self.inc_keeper.restore().await {
                    *self.incubator.write().await = crate::incubator::Keeping::Owner;
                    self.stages.tell_stages(self, None);
                    self.inc_keeper.sweep();
                }
                if landing {
                    self.flows.settled().await;
                    self.landing.adopt().await;
                    self.warm.adopt().await;
                    self.landing.start();
                    self.warm.start();
                    self.prs.finish_adopt();
                    self.prs.start();
                    self.groups.on_landing(self.landing.info());
                    self.groups.on_prs(self.prs.info());
                    self.groups.adopt().await;
                }
                self.triggers.adopt().await;
                // the start's pump of the events taken back, settled
                self.triggers.idle().await;
                let any_kept = crate::cardtrees::adopt(self).await;
                if any_kept {
                    let _ = self.scan(ScanSelection::Local).await;
                }
                self.card_trees.start_follow(&self.me);
                self.push.reseed();
                return true;
            }
            Ok(Ok(FlowsLock::NotOwner { holder })) => {
                if holder != 0 {
                    eprintln!(
                        "flows: canopy pid {holder} keeps the records in {dir}; flows started here are not kept across a restart"
                    );
                }
                holder
            }
            Ok(Err(e)) => {
                eprintln!("flows: could not lock {dir}: {e}");
                0
            }
            Err(e) => {
                eprintln!("flows: could not lock {dir}: {e}");
                0
            }
        };
        let mut keeping = self.incubator.write().await;
        if *keeping == crate::incubator::Keeping::Starting {
            *keeping = crate::incubator::Keeping::ReadOnly { holder };
        }
        let why = keeping.why();
        drop(keeping);
        self.stages.tell_stages(self, why);
        false
    }

    /// What a stop does to the records: the flows, the landing queue, the
    /// trigger engine and the work ledger let go and finish their writes, so
    /// the records keep what was running for the next server; then every
    /// flow and run stops, and the flows lock is released.
    pub async fn stop(&self) {
        self.watchers.stop();
        self.sweep.stop();
        self.card_trees.stop_follow();
        self.preview.stop().await;
        // Abort the task listing loop before the longer-lived hubs stop. This
        // is deliberately synchronous under the guard: shutdown must not
        // await the supervisor while retaining the same mutex.
        {
            let mut task_hub = self.tasks.lock().await;
            task_hub.shutdown();
        }
        self.awake.stop();
        self.push.stop();
        self.asks.stop();
        self.tailchan.stop();
        self.registry.stop();
        self.pulses.stop();
        self.ranger.stop();
        if let Some(library) = self.library.get() {
            library.stop().await;
        }
        self.library_sync.stop();
        self.launcher.shutdown().await;
        // before the flows stop, so their ends park no sprout
        self.inc_keeper.stop();
        self.flows.detach().await;
        self.groups.detach();
        self.prs.stop();
        {
            let _turn = self.landing.pr_open.write().await;
            self.landing.detach();
            self.prs.detach();
        }
        self.warm.stop();
        self.prs.idle().await;
        self.triggers.detach();
        self.triggers.idle().await;
        self.stages.stop();
        self.coordinator.stop();
        self.branches.work.detach().await;
        self.flows.settled().await;
        self.flows.flows.stop_all();
        self.runs.runner.stop_all();
        self.runs.runner.stop_logged_and_wait().await;
        let held = self
            .flows_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(h) = held {
            h.release();
        }
    }

    pub fn backend(&self) -> Value {
        backend_caps(&(self.harnesses)())
    }

    /// Scan again and tell every stream.
    pub async fn rescan(&self) -> Result<(), String> {
        self.scan(ScanSelection::All).await
    }

    pub(crate) async fn scan(&self, selection: ScanSelection<'_>) -> Result<(), String> {
        let turn = self.scan_turn.lock().await;
        self.scan_locked(selection, &turn).await
    }

    /// Source edits hold the same turn across their config change and resulting scan.
    pub(crate) async fn scan_locked(
        &self,
        selection: ScanSelection<'_>,
        _turn: &tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<(), String> {
        let revision = self
            .mark_revision
            .load(std::sync::atomic::Ordering::Relaxed);
        let cfg = (self.config)()?;
        let ignore = ignore_list(&cfg);
        let last = self.result.read().await.clone();
        let result = build_tree(
            &self.root,
            &self.config_dir,
            &cfg.raw,
            &scan_options(&cfg, self.own_remotes.clone()),
            self.backend(),
            Some(&last),
            selection,
        )
        .await;
        // a seed whose read was refused keeps its last status, and is read later
        let mut result = self.stages.keep_held(self, &last, result);
        let mut board = self.result.write().await;
        selection.keep_live_status(&mut result, &board);
        // A card can be starred, archived or marked while git is scanning.
        // Reapply changes made since this scan read its config before publishing.
        if revision
            != self
                .mark_revision
                .load(std::sync::atomic::Ordering::Relaxed)
        {
            let dir = self.config_dir.clone();
            let latest =
                tokio::task::spawn_blocking(move || canopy_core::store::load_config_at(&dir))
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())?;
            use canopy_core::repo_marks::Mark;
            for mark in [Mark::Archived, Mark::Favorite, Mark::Harness] {
                let key = mark.config_key();
                if latest[key] != cfg.raw[key] {
                    mark.link(
                        &mut result.repos,
                        &canopy_core::store::paths_of(&latest, key),
                    );
                }
            }
        }
        {
            let counts = self.pull_counts.lock().unwrap();
            for repo in &mut result.repos {
                crate::github::apply_pulls(repo, &counts);
            }
        }
        result.repos = self.peer_hub.link(result.repos).await;
        {
            let mut lookup = self.cost_repos.write().unwrap_or_else(|e| e.into_inner());
            lookup.clear();
            for r in &result.repos {
                lookup.insert(
                    r.id.clone(),
                    canopy_core::costledger::CostRepo {
                        path: r.path.clone(),
                        name: r.name.clone(),
                    },
                );
            }
        }
        // a source added or removed is watched or let go before any page
        // or check hears of the tree
        self.watchers.sync(&result.sources, ignore);
        let frame = json!({ "type": "scan", "result": &result }).to_string();
        *board = result;
        // no stream listening is not an error
        let _ = self.events.send(frame);
        Ok(())
    }
}

pub async fn rescan_every(state: Arc<AppState>, every: std::time::Duration) {
    let mut tick = tokio::time::interval(every);
    tick.tick().await;
    loop {
        tick.tick().await;
        if let Err(e) = state.scan(ScanSelection::Local).await {
            eprintln!("canopy-server: rescan failed: {e}");
        }
    }
}

/// What `/api/about` says (`About` in src/core/types.ts).
pub fn about(root: &str) -> Value {
    let dir = canopy_dir();
    let build = read_build(&dir);
    let mut v = serde_json::to_value(&build).unwrap_or_else(|_| json!({}));
    let homepage = std::fs::read_to_string(format!("{dir}/package.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|p| p.get("homepage").cloned())
        .unwrap_or(Value::Null);
    if let Some(m) = v.as_object_mut() {
        m.insert("startedAt".into(), json!(now_ms()));
        // the field names the runtime; this one is Rust, not Bun
        m.insert(
            "bun".into(),
            json!(format!("rust {}", env!("CARGO_PKG_VERSION"))),
        );
        m.insert(
            "platform".into(),
            json!(if cfg!(target_os = "macos") {
                "darwin"
            } else {
                std::env::consts::OS
            }),
        );
        m.insert(
            "arch".into(),
            json!(match std::env::consts::ARCH {
                "aarch64" => "arm64",
                "x86_64" => "x64",
                a => a,
            }),
        );
        m.insert("hostname".into(), json!(hostname()));
        m.insert("root".into(), json!(root));
        m.insert("homepage".into(), homepage);
        m.insert("coordinator".into(), json!(false));
    }
    v
}

/// The tree, with what this backend can do as it stands now: the login
/// shell's answer may have come since the last scan.
async fn tree(State(s): State<Arc<AppState>>) -> BunJson<ScanResult> {
    let mut t = s.result.read().await.clone();
    t.backend = s.backend();
    BunJson(t)
}

async fn rescan_route(state: State<Arc<AppState>>) -> axum::response::Response {
    use axum::response::IntoResponse;
    match state.rescan().await {
        Ok(()) => tree(state).await.into_response(),
        Err(error) => (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            BunJson(json!({"error": error})),
        )
            .into_response(),
    }
}

async fn about_route(State(s): State<Arc<AppState>>) -> BunJson<Value> {
    // read at each request, as the Bun server's getter is: whether a
    // coordinator can start here changes with its runner and its listener
    let mut about = s.about.clone();
    if let Some(m) = about.as_object_mut()
        && m.contains_key("coordinator")
    {
        m.insert("coordinator".into(), json!(s.coordinator.about_flag()));
    }
    BunJson(about)
}

/// The people list as every page gets it (`publish()`): `{ type, people, teams }`.
pub fn tell_people(s: &AppState, devices: &[Value]) {
    let here = s.people.here(devices, now_ms() as f64);
    let mut frame = serde_json::Map::new();
    frame.insert("type".into(), json!("people"));
    if let Value::Object(m) = here {
        frame.extend(m);
    }
    let _ = s.events.send(Value::Object(frame).to_string());
}

/// `tellDevices()`: the devices list and then the people, to every stream,
/// once no other open or close has come for 300 ms.
pub fn tell_devices(s: &Arc<AppState>) {
    let ticket = s.presence.changed();
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let s = s.clone();
    rt.spawn(async move {
        tokio::time::sleep(TELL_AFTER).await;
        if !s.presence.latest(ticket) {
            return;
        }
        let devices = s.presence.devices();
        let _ = s
            .events
            .send(json!({ "type": "devices", "devices": &devices }).to_string());
        s.people.saw_devices(&devices, now_ms() as f64);
        tell_people(&s, &devices);
    });
}

/// A stream's browser, let go when the stream is.
struct Closer {
    state: Arc<AppState>,
    key: Option<u64>,
}

/// The effective authorization of one open event stream. A caller with no
/// team folders gets the whole backend; a caller whose identity disappears is
/// closed on the next frame or heartbeat.
enum StreamScope {
    Whole,
    Scoped(crate::scope::View),
    Closed,
}

/// Read the caller and its current team folders for one stream operation.
async fn stream_scope(
    state: &AppState,
    book: &canopy_auth::CallerBook,
    caller_id: Option<&str>,
) -> StreamScope {
    let Some(id) = caller_id else {
        return StreamScope::Whole;
    };
    let Some(caller) = book.by_id(id) else {
        return StreamScope::Closed;
    };
    match crate::scope::view(state, &caller).await {
        None => StreamScope::Whole,
        Some(view) if view.folders().is_empty() => StreamScope::Closed,
        Some(view) => StreamScope::Scoped(view),
    }
}

/// Whether a stream can keep its existing UI cache. A scope transition from
/// whole-backend to folder-scoped (or back), a team membership change, or a
/// folder change all require a reconnect before another frame is sent.
fn same_stream_scope(a: &StreamScope, b: &StreamScope) -> bool {
    match (a, b) {
        (StreamScope::Whole, StreamScope::Whole) => true,
        (StreamScope::Scoped(a), StreamScope::Scoped(b)) => {
            a.person() == b.person() && a.teams() == b.teams() && a.folders() == b.folders()
        }
        _ => false,
    }
}

impl Drop for Closer {
    fn drop(&mut self) {
        if let Some(k) = self.key
            && self.state.presence.close(k)
        {
            tell_devices(&self.state);
        }
    }
}

/// `: hello`, then every frame the server broadcasts, with a named `ping`
/// every 25 seconds. Each frame and heartbeat rechecks the live caller and
/// team folders; a changed or revoked identity ends the stream so the page
/// reconnects with a clean cache. A stream whose query names its browser puts
/// it on the devices list while it is open.
async fn events(
    State(s): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    caller: Option<Extension<GateCaller>>,
    Extension(book): Extension<Arc<canopy_auth::CallerBook>>,
    uri: Uri,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let hello = stream::once(async { Ok(Event::default().comment("hello")) });
    // subscribed before the browser is told, so this stream hears it too
    let rx = s.events.subscribe();
    let address = client_key(&peer.ip().to_string());
    let opened =
        parse_stream(uri.query().unwrap_or(""), &address, now_ms() as f64).map(|mut st| {
            if let Some(Extension(GateCaller(c, mode))) = &caller {
                st.person =
                    canopy_auth::AuthPeople::me(&*s.people, c.as_ref(), *mode).map(|m| m.id);
            }
            s.presence.open(st)
        });
    if opened.is_some() {
        tell_devices(&s);
    }
    let closer = Closer {
        state: s.clone(),
        key: opened,
    };
    // Keep every caller id, including the owner/local caller whose `user` is
    // absent. The id is looked up again below for each frame: a stream hears
    // data only while its caller remains in the live book, just as the Bun
    // server's `streamScope` does after a revoke.
    // the gate puts its mode on every request it lets through; a stream
    // without it is read as enforced, so it never hears a pair's code
    let mode = caller.as_ref().map_or(
        canopy_auth::CallersMode::Enforce,
        |Extension(GateCaller(_, m))| *m,
    );
    let stream_caller = caller
        .and_then(|Extension(GateCaller(c, _))| c)
        .map(|c| c.id);
    let token = s.caller_streams.subscribe(&book, stream_caller.as_deref());
    let baseline = Arc::new(stream_scope(&s, &book, stream_caller.as_deref()).await);
    let heartbeat = tokio::time::interval_at(tokio::time::Instant::now() + PING_EVERY, PING_EVERY);
    let closer = Arc::new(closer);
    let frames = stream::unfold((rx, heartbeat), move |(mut rx, mut heartbeat)| {
        let state = s.clone();
        let book = book.clone();
        let caller_id = stream_caller.clone();
        let baseline = baseline.clone();
        let _closer = closer.clone();
        let token = token.clone();
        async move {
            loop {
                tokio::select! {
                    biased;
                    _ = token.closed() => return None,
                    received = rx.recv() => {
                        let data = match received {
                            Ok(data) => data,
                            // A lagged stream skips old frames and rechecks the
                            // current scope on the next one.
                            Err(broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(broadcast::error::RecvError::Closed) => return None,
                        };
                        let current = stream_scope(&state, &book, caller_id.as_deref()).await;
                        if !same_stream_scope(baseline.as_ref(), &current) {
                            return None;
                        }
                        if data.starts_with(crate::gate::PAIRS_FRAME) {
                            if matches!(current, StreamScope::Closed) {
                                return None;
                            }
                            let who = caller_id.as_deref().and_then(|id| book.by_id(id));
                            let scoped = matches!(current, StreamScope::Scoped(_));
                            let event = if crate::gate::sees_pairs(&state.people, who.as_ref(), mode, scoped) {
                                Event::default().data(data)
                            } else {
                                Event::default().data(crate::gate::pairs_frame(&[]))
                            };
                            return Some((Ok(event), (rx, heartbeat)));
                        }
                        if data.starts_with(crate::quickreplies::FRAME) {
                            if matches!(current, StreamScope::Closed) {
                                return None;
                            }
                            // A person's list is their own, whatever folders
                            // the stream sees: only their streams hear of it.
                            // A caller that left the book since the scope was
                            // read is nobody, not the owner.
                            let heard = match caller_id.as_deref().map(|id| book.by_id(id)) {
                                Some(None) => false,
                                Some(Some(who)) => crate::quickreplies::hears(&data, Some(&who)),
                                None => crate::quickreplies::hears(&data, None),
                            };
                            if !heard {
                                continue;
                            }
                            return Some((Ok(Event::default().data(data)), (rx, heartbeat)));
                        }
                        let event = match current {
                            StreamScope::Whole => Event::default().data(data),
                            StreamScope::Scoped(view) => {
                                let Ok(event) = serde_json::from_str::<Value>(&data) else {
                                    continue;
                                };
                                let Some(event) = canopy_core::scope::scope_event(&event, &view) else {
                                    continue;
                                };
                                Event::default().data(event.to_string())
                            }
                            StreamScope::Closed => return None,
                        };
                        return Some((Ok(event), (rx, heartbeat)));
                    }
                    _ = heartbeat.tick() => {
                        let current = stream_scope(&state, &book, caller_id.as_deref()).await;
                        if !same_stream_scope(baseline.as_ref(), &current) {
                            return None;
                        }
                        let event = Event::default().event("ping").data("");
                        return Some((Ok(event), (rx, heartbeat)));
                    }
                }
            }
        }
    });
    Sse::new(hello.chain(frames))
}

pub fn router(state: Arc<AppState>, keeper: Arc<Gatekeeper>, web: &str) -> Router {
    let _ = state.me.set(Arc::downgrade(&state));
    let _ = state.library.get_or_init(|| {
        Arc::new(crate::library::Library::new(
            state.root.clone(),
            state.config_dir.clone(),
            canopy_dir(),
            keeper.policy.clone(),
        ))
    });
    if let Some(library) = state.library.get() {
        state.library_sync.set_library(library.clone());
    }
    let stream_state = Arc::downgrade(&state);
    state.push.set_book(keeper.gate.book.clone());
    keeper.gate.book.set_on_drop(Arc::new(move |ids| {
        if let Some(s) = stream_state.upgrade() {
            s.caller_streams.revoke(ids);
            s.push.drop_sessions(ids);
            s.helpers.revoke(ids, &s.events);
        }
    }));
    let page = ServeDir::new(web).fallback(ServeFile::new(format!("{web}/index.html")));
    Router::new()
        .route("/api/tree", get(tree).fallback(crate::routes::not_found))
        .route(
            "/api/rescan",
            axum::routing::post(rescan_route).fallback(crate::routes::not_found),
        )
        .route(
            "/api/about",
            get(about_route).fallback(crate::routes::not_found),
        )
        .route("/api/sources", axum::routing::any(crate::sources::handle))
        .route(
            "/api/sources/rescan",
            axum::routing::any(crate::sources::handle),
        )
        .route(
            "/api/events",
            get(events).fallback(crate::routes::not_found),
        )
        .route("/api/library", axum::routing::any(crate::library::route))
        .route("/library", axum::routing::any(crate::library::route))
        .route("/library/", axum::routing::any(crate::library::route))
        .route(
            "/library/{*rest}",
            axum::routing::any(crate::library::route),
        )
        .merge(crate::libsync::routes())
        .merge(crate::going::routes())
        .merge(crate::voice::routes())
        .merge(crate::push::routes())
        .merge(crate::asks::routes())
        .merge(crate::tailchan::routes())
        .merge(crate::kit::routes())
        .merge(crate::clips::routes())
        .merge(first_load())
        .merge(crate::helpers::routes())
        .merge(crate::settings_reads::routes())
        .merge(crate::work_reads::routes())
        .merge(crate::incubator::routes())
        .merge(crate::groups::routes())
        .merge(crate::landing::routes())
        .merge(crate::scenarios::routes())
        .merge(crate::layouts::routes())
        .merge(crate::quickreplies::routes())
        .merge(crate::notes::routes())
        .merge(crate::managers::routes())
        .merge(crate::triggers::routes())
        .merge(crate::runs::routes())
        .merge(crate::loadouts::routes())
        .merge(crate::flows::routes())
        .merge(crate::terms::routes(&state, &keeper))
        .merge(crate::tasks::routes())
        .merge(crate::sweep::routes())
        .merge(crate::selfcheck::routes())
        .merge(crate::capacity::routes())
        .merge(crate::coordrunner::routes())
        .merge(crate::agents::routes())
        .merge(crate::repo_actions::routes())
        .merge(crate::warm::routes())
        .route("/api/{*rest}", axum::routing::any(gated::fallback))
        .fallback_service(page)
        .with_state(state.clone())
        .layer(Extension(keeper.gate.book.clone()))
        .layer(Extension(crate::people::InviteOrigin::of(&keeper.policy)))
        .layer(axum::middleware::from_fn_with_state(
            (keeper, state),
            gate::check,
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;
    use canopy_auth::rights::CallerKind;
    use canopy_auth::{CallerBook, CallerGate, CallersMode, MintOpts, OriginPolicy};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    mod helper_http {
        include!("helpers/http_tests.rs");
    }

    struct Served {
        addr: String,
        keeper: Arc<Gatekeeper>,
        state: Arc<AppState>,
        _root: tempfile::TempDir,
        _web: tempfile::TempDir,
    }

    struct AppParts {
        keeper: Arc<Gatekeeper>,
        state: Arc<AppState>,
        root: tempfile::TempDir,
        web: tempfile::TempDir,
    }

    /// A server on a scratch root, page and callers book, with the gate in
    /// `mode` and nothing read from the environment.
    async fn serve(mode: CallersMode, origins: &[&str]) -> Served {
        let off = Gates {
            tmux: false,
            chan: false,
            voice: false,
            evaluator: false,
        };
        serve_with(mode, origins, off).await
    }

    async fn serve_with(mode: CallersMode, origins: &[&str], gates: Gates) -> Served {
        let AppParts {
            keeper,
            state,
            root,
            web,
        } = app_parts(mode, origins, gates).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let app = router(state.clone(), keeper.clone(), web.path().to_str().unwrap());
        tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap()
        });
        Served {
            addr,
            keeper,
            state,
            _root: root,
            _web: web,
        }
    }

    async fn app_parts(mode: CallersMode, origins: &[&str], gates: Gates) -> AppParts {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("a/repo/.git")).unwrap();
        let web = tempfile::tempdir().unwrap();
        std::fs::write(
            web.path().join("index.html"),
            "<!doctype html><title>canopy</title>",
        )
        .unwrap();
        std::fs::write(web.path().join("app.js"), "console.log(1)").unwrap();
        // never the real config: defaults only
        let config_dir = root.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();
        let config_dir = config_dir.to_str().unwrap().to_string();
        let state = Arc::new(
            AppState::start(Setup {
                root: root.path().to_str().unwrap().into(),
                config_dir: config_dir.clone(),
                about: about("/r"),
                config: Box::new(|| Ok(CanopyConfig::default())),
                harnesses: Box::new(|| vec!["claude"]),
                people: Arc::new(People::new(&config_dir)),
                gates,
            })
            .await
            .unwrap(),
        );
        let book = CallerBook::open(root.path().join("callers.json"));
        let keeper = Arc::new(Gatekeeper {
            gate: Gatekeeper::with_roster(
                CallerGate::new(Arc::new(book), mode, Arc::new(|_: &str| {})),
                state.people.clone(),
            ),
            policy: OriginPolicy {
                origins: origins.iter().map(|o| o.to_string()).collect(),
                ..Default::default()
            },
            beyond_loopback: false,
            loopback_wanted: false,
            people: Some(state.people.clone()),
        });
        AppParts {
            keeper,
            state,
            root,
            web,
        }
    }

    /// One HTTP/1.1 request with extra header lines; the reply as text, cut
    /// off after `limit` bytes.
    async fn req(addr: &str, method: &str, path: &str, headers: &[&str], limit: usize) -> String {
        let extra: String = headers.iter().map(|h| format!("{h}\r\n")).collect();
        let raw =
            format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{extra}\r\n");
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(raw.as_bytes()).await.unwrap();
        let mut buf = vec![0u8; limit];
        let mut n = 0;
        while n < limit {
            match tokio::time::timeout(std::time::Duration::from_secs(5), s.read(&mut buf[n..]))
                .await
            {
                Ok(Ok(0)) | Err(_) => break,
                Ok(Ok(k)) => n += k,
                Ok(Err(_)) => break,
            }
        }
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }

    async fn get(addr: &str, path: &str, limit: usize) -> String {
        req(addr, "GET", path, &[], limit).await
    }

    /// The Content-Type of a raw HTTP answer.
    fn content_type(raw: &str) -> Option<String> {
        raw.split("\r\n\r\n").next()?.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-type")
                .then(|| value.trim().to_string())
        })
    }

    #[tokio::test]
    async fn peers_sync_route_accepts_a_background_pass() {
        let s = serve(CallersMode::Log, &[]).await;
        let reply = send(&s.addr, "POST", "/api/peers/sync", "{}").await;
        assert!(reply.starts_with("HTTP/1.1 202"), "{reply}");
        assert_eq!(body(&reply), json!({}));
    }

    #[tokio::test]
    async fn a_stream_that_names_its_browser_is_on_the_devices_list_while_open() {
        let s = serve(CallersMode::Log, &[]).await;
        let addr = s.addr.clone();
        let mut sse = tokio::net::TcpStream::connect(&addr).await.unwrap();
        let open = format!(
            "GET /api/events?client=0123456789abcdef&name=desk&platform=mac HTTP/1.1\r\nHost: {addr}\r\n\r\n"
        );
        sse.write_all(open.as_bytes()).await.unwrap();
        // the stream hears the devices list once the change has settled
        let mut heard = String::new();
        let mut buf = [0u8; 4096];
        while !heard.contains(r#""type":"people""#) {
            match tokio::time::timeout(std::time::Duration::from_secs(3), sse.read(&mut buf)).await
            {
                Ok(Ok(n)) if n > 0 => heard.push_str(&String::from_utf8_lossy(&buf[..n])),
                _ => panic!("no devices frame: {heard}"),
            }
        }
        assert!(heard.contains(r#"data: {"type":"devices","devices":[{"id":"0123456789abcdef","name":"desk","platform":"mac","address":"127.0.0.1""#), "{heard}");
        let devices = body(&get(&addr, "/api/devices", 1 << 14).await);
        assert_eq!(devices[0]["person"], "owner");
        assert_eq!(devices[0]["streams"], 1);
        // its person says which repos it has open
        let said = r#"{"client":"0123456789abcdef","repos":["a/repo","a/repo","b"]}"#;
        let len = format!("Content-Length: {}", said.len());
        let mut post = tokio::net::TcpStream::connect(&addr).await.unwrap();
        let raw = format!(
            "POST /api/people/at HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/json\r\n{len}\r\n\r\n{said}"
        );
        post.write_all(raw.as_bytes()).await.unwrap();
        let mut answer = String::new();
        post.read_to_string(&mut answer).await.unwrap();
        assert!(
            answer.starts_with("HTTP/1.1 200") && answer.contains(r#"{"ok":true}"#),
            "{answer}"
        );
        let people = body(&get(&addr, "/api/people", 1 << 14).await);
        assert_eq!(
            people["people"][0]["devices"],
            json!([{ "id": "0123456789abcdef", "name": "desk", "platform": "mac" }])
        );
        assert_eq!(people["people"][0]["at"], json!(["a/repo", "b"]));
        drop(sse);
        let mut gone = false;
        for _ in 0..40 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            if body(&get(&addr, "/api/devices", 1 << 14).await) == json!([]) {
                gone = true;
                break;
            }
        }
        assert!(gone, "the device outlived its stream");
        let bad = r#"{"client":"nope","repos":[]}"#;
        let len = format!("Content-Length: {}", bad.len());
        let mut post = tokio::net::TcpStream::connect(&addr).await.unwrap();
        let raw = format!(
            "POST /api/people/at HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/json\r\n{len}\r\n\r\n{bad}"
        );
        post.write_all(raw.as_bytes()).await.unwrap();
        let mut answer = String::new();
        post.read_to_string(&mut answer).await.unwrap();
        assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");
    }

    #[tokio::test]
    async fn concurrent_card_marks_match_the_persisted_lists_and_repo_frames() {
        let s = serve(CallersMode::Log, &[]).await;
        let mut events = s.state.events.subscribe();
        let (star, archive) = tokio::join!(
            send(
                &s.addr,
                "POST",
                "/api/repos/favorite?id=a%2Frepo",
                r#"{"favorite":true}"#
            ),
            send(
                &s.addr,
                "POST",
                "/api/repos/archive?id=a%2Frepo",
                r#"{"archived":true}"#
            ),
        );
        assert!(star.starts_with("HTTP/1.1 200") && archive.starts_with("HTTP/1.1 200"));
        let mut cards = Vec::new();
        while let Ok(frame) = events.try_recv() {
            let event: Value = serde_json::from_str(&frame).unwrap();
            if event["type"] == "repo" {
                cards.push(event["repo"].clone());
            }
        }
        assert_eq!(cards.len(), 2);
        let card = cards.last().unwrap();
        assert_eq!(card["favorite"], true);
        assert_eq!(card["archived"], "canopy");
        let cfg = canopy_core::store::load_config_at(&s.state.config_dir).unwrap();
        assert_eq!(cfg["archived"], json!([card["path"]]));
        assert_eq!(cfg["favorites"], cfg["archived"]);
        let tree = body(&get(&s.addr, "/api/tree", 1 << 16).await);
        assert!(tree["repos"].as_array().unwrap().contains(card));
    }

    #[tokio::test]
    async fn serves_the_page_the_tree_and_the_stream() {
        let s = serve(CallersMode::Log, &[]).await;
        let addr = s.addr.as_str();
        let tree = get(addr, "/api/tree", 1 << 16).await;
        assert!(tree.starts_with("HTTP/1.1 200"), "{tree}");
        assert!(tree.contains(r#""id":"a/repo""#), "{tree}");
        let about = get(addr, "/api/about", 1 << 14).await;
        assert!(
            about.contains(r#""root":"/r""#) && about.contains(r#""version":"#),
            "{about}"
        );
        let page = get(addr, "/", 1 << 14).await;
        assert!(page.contains("<title>canopy</title>"), "{page}");
        let deep = get(addr, "/some/view", 1 << 14).await;
        assert!(
            deep.contains("<title>canopy</title>"),
            "a client route falls back to the page: {deep}"
        );
        assert!(
            get(addr, "/app.js", 1 << 14)
                .await
                .contains("console.log(1)")
        );
        let other = get(addr, "/api/capacity", 1 << 14).await;
        assert!(
            other.starts_with("HTTP/1.1 503") && other.contains("have not started yet"),
            "{other}"
        );
        let events = get(addr, "/api/events", 256).await;
        assert!(
            events.contains("text/event-stream") && events.contains(": hello"),
            "{events}"
        );
        assert!(
            tree.contains(r#""id":"trees""#) && tree.contains(r#""harnesses":["claude"]"#),
            "{tree}"
        );
    }

    /// The body of a reply, after its headers.
    fn body(reply: &str) -> serde_json::Value {
        let (_, b) = reply.split_once("\r\n\r\n").unwrap_or(("", ""));
        serde_json::from_str(b).unwrap_or_else(|e| panic!("{e}: {reply}"))
    }

    #[tokio::test]
    async fn what_this_port_cannot_read_yet_answers_501_not_an_empty_list() {
        let tmux = Gates {
            tmux: true,
            chan: true,
            voice: false,
            evaluator: true,
        };
        let s = serve_with(CallersMode::Log, &[], tmux).await;
        let addr = s.addr.as_str();
        let r = get(addr, "/api/agents/pulse", 1 << 14).await;
        assert!(r.starts_with("HTTP/1.1 200"), "{r}");
        assert_eq!(body(&r), json!({"pulses":[]}));
        let no_broker = get(addr, "/api/registry", 1 << 14).await;
        assert!(no_broker.starts_with("HTTP/1.1 503"), "{no_broker}");
        assert_eq!(body(&no_broker), json!({"error":gated::NO_BROKER}));
        let post = send(addr, "POST", "/api/registry", "{}").await;
        assert!(post.starts_with("HTTP/1.1 404"), "{post}");
        // a gateway key is an evaluator the flows can ask (jev.rs)
        assert_eq!(
            body(&get(addr, "/api/verdict", 1 << 14).await),
            json!({ "ready": true })
        );
        // the shells under tmux are read (terms.rs): a tmux server on the
        // scratch config dir that has not started holds none
        for path in ["/api/terms", "/api/terms/kept"] {
            let r = get(addr, path, 1 << 14).await;
            assert!(r.starts_with("HTTP/1.1 200"), "{path}: {r}");
        }
        // flow records on disk come back only to the server that takes the
        // flows lock (flows.rs), as the Bun server's do; this one took none
        let flows = s._root.path().join("config/flows");
        std::fs::create_dir_all(&flows).unwrap();
        std::fs::write(flows.join("f-1.json"), "{}").unwrap();
        for path in ["/api/flows", "/api/fleets"] {
            let r = get(addr, path, 1 << 14).await;
            assert!(
                r.starts_with("HTTP/1.1 200") && r.ends_with("[]"),
                "{path}: {r}"
            );
        }
        let r = get(addr, "/api/people/at", 1 << 14).await;
        assert!(r.starts_with("HTTP/1.1 404"), "{r}");
        let r = get(addr, "/api/runs?kept=0", 1 << 14).await;
        assert!(r.starts_with("HTTP/1.1 200"), "{r}");
        // the run log is runs.rs's: nothing kept on a scratch config dir
        let r = get(addr, "/api/runs?kept=1", 1 << 14).await;
        assert!(r.starts_with("HTTP/1.1 200") && r.ends_with("[]"), "{r}");
    }

    #[tokio::test]
    async fn the_first_load_reads_answer_what_a_backend_that_runs_nothing_answers() {
        let s = serve(CallersMode::Log, &[]).await;
        let addr = s.addr.as_str();
        for path in [
            "/api/runs",
            "/api/flows",
            "/api/fleets",
            "/api/jobs",
            "/api/terms",
            "/api/helpers",
            "/api/devices",
        ] {
            let r = get(addr, path, 1 << 14).await;
            assert!(r.starts_with("HTTP/1.1 200"), "{path}: {r}");
            assert_eq!(body(&r), json!([]), "{path}");
        }
        assert_eq!(
            body(&get(addr, "/api/verdict", 1 << 14).await),
            json!({ "ready": false })
        );
        assert_eq!(
            body(&get(addr, "/api/workspaces", 1 << 14).await),
            json!([])
        );
        assert_eq!(body(&get(addr, "/api/launchers", 1 << 14).await), json!({}));
        assert_eq!(
            body(&get(addr, "/api/terms/kept", 1 << 14).await),
            json!({ "keeping": false, "kept": [] })
        );
        let backends = body(&get(addr, "/api/backends", 1 << 14).await);
        assert_eq!(backends["backends"], json!([]));
        assert!(backends["self"].as_str().is_some_and(|n| !n.is_empty()));
        let agents = body(&get(addr, "/api/agents", 1 << 14).await);
        assert_eq!(agents["profiles"]["default"]["harness"], "claude");
        // a test request comes from loopback by a loopback name, but no
        // desktop is local to a test's backend unless it is a Mac's
        let client = body(&get(addr, "/api/client", 1 << 14).await);
        assert_eq!(client["address"], "127.0.0.1");
        assert_eq!(client["shared"], false);
        let people = body(&get(addr, "/api/people", 1 << 14).await);
        assert_eq!(people["people"][0]["id"], "owner");
        // another method on a ported path answers 404 {"error":"not found"}
        let post = req(addr, "POST", "/api/runs", &["Content-Length: 0"], 1 << 14).await;
        assert!(post.starts_with("HTTP/1.1 404"), "{post}");
        assert_eq!(body(&post), json!({ "error": "not found" }));
        let join = req(
            addr,
            "POST",
            "/api/auth/join",
            &["Content-Length: 0"],
            1 << 14,
        )
        .await;
        assert!(join.starts_with("HTTP/1.1 400"), "{join}");
        assert_eq!(body(&join), json!({ "error": "a join needs a label" }));
    }

    #[tokio::test]
    async fn enforce_wants_a_token_and_takes_one() {
        let s = serve(CallersMode::Enforce, &[]).await;
        let bare = get(&s.addr, "/api/tree", 1 << 14).await;
        assert!(
            !bare.starts_with("HTTP/1.1 200") && bare.contains(r#""error""#),
            "{bare}"
        );
        let minted = s
            .keeper
            .gate
            .book
            .mint(CallerKind::Page, MintOpts::label("a page"));
        let header = format!("X-Canopy-Token: {}", minted.token);
        let with = req(&s.addr, "GET", "/api/tree", &[&header], 1 << 16).await;
        assert!(with.starts_with("HTTP/1.1 200"), "{with}");
        // the page's own files need no token
        assert!(get(&s.addr, "/", 1 << 14).await.starts_with("HTTP/1.1 200"));
        // GET /api/auth answers who is asking, from the ported auth routes
        let auth = req(&s.addr, "GET", "/api/auth", &[&header], 1 << 16).await;
        assert!(
            auth.starts_with("HTTP/1.1 200") && auth.contains(r#""mode":"enforce""#),
            "{auth}"
        );
    }

    #[tokio::test]
    async fn incubator_stays_read_only_until_a_successful_lock_takeover() {
        let s = serve(CallersMode::Log, &[]).await;
        let flows = std::path::Path::new(&s.state.config_dir).join("flows");
        // A file in the directory's place makes taking the lock fail without a holder.
        std::fs::write(&flows, "occupied").unwrap();
        let post = || send(&s.addr, "POST", "/api/incubator", "{}");
        assert!(
            body(&post().await)["error"]
                .as_str()
                .unwrap()
                .contains("taking its projects back")
        );
        assert!(!s.state.keep_flows().await);
        std::fs::remove_file(&flows).unwrap();
        let refused = post().await;
        assert!(refused.starts_with("HTTP/1.1 503"));
        assert_eq!(
            body(&refused)["error"],
            "this canopy is not keeping the incubator right now: it could not lock the flows folder"
        );

        let path = std::path::Path::new(&s.state.config_dir).join("incubator/sp_000000000001");
        std::fs::create_dir_all(&path).unwrap();
        let record = path.join("sprout.json");
        std::fs::write(&record, r#"{"id":"sp_000000000001","title":"\ud800"}"#).unwrap();
        // An unrepresentable record blocks a reader's list, but a malformed
        // id is always absent and inspecting it doesn't require the list.
        assert!(
            get(&s.addr, "/api/incubator", 4096)
                .await
                .starts_with("HTTP/1.1 500")
        );
        assert!(
            get(&s.addr, "/api/incubator/one?id=nope", 4096)
                .await
                .starts_with("HTTP/1.1 404")
        );
        std::fs::write(&record, "{}").unwrap();
        assert_eq!(body(&get(&s.addr, "/api/incubator", 4096).await), json!([]));
        // This broken record belongs to no launch root. Once the lock is
        // ours the empty in-memory list survives later changes on disk.
        assert!(s.state.keep_flows().await);
        assert_eq!(body(&get(&s.addr, "/api/incubator", 4096).await), json!([]));
        assert_eq!(std::fs::read_to_string(&record).unwrap(), "{}");
        std::fs::write(&record, r#"{"id":"sp_000000000001","title":"\ud800"}"#).unwrap();
        assert_eq!(body(&get(&s.addr, "/api/incubator", 4096).await), json!([]));
        // the owner takes the write now: with no stage runner and its queue
        // live, a new project would sit queued for good
        let taken = post().await;
        assert!(taken.starts_with("HTTP/1.1 409"));
        assert_eq!(body(&taken)["error"], crate::incubator::NO_STAGES);
        s.state.stop().await;
    }

    #[tokio::test]
    async fn a_group_with_unheld_json_keeps_the_landing_queue_and_pruning_off() {
        let s = serve(CallersMode::Log, &[]).await;
        let dir = std::path::Path::new(&s.state.config_dir).join("landing/groups");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("g-00000001.json");
        let record = r#"{"id":"g-00000001","repoId":"app","repoPath":"/app","action":"ask","note":"\ud800","expectedMembers":1,"members":[{"origin":"a","run":"run","profile":null}],"autoLand":false,"startedAt":0,"state":"dropped"}"#;
        std::fs::write(&path, record).unwrap();
        assert!(s.state.keep_flows().await);
        // the group hub stops (500); the landing queue is left alone (503)
        for (path, status) in [("/api/groups", "500"), ("/api/landing", "503")] {
            let got = get(&s.addr, path, 4096).await;
            assert!(
                got.starts_with(&format!("HTTP/1.1 {status}")),
                "{path}: {got}"
            );
        }
        let pruned = send(&s.addr, "POST", "/api/runs/prune", "{}").await;
        assert!(
            pruned.starts_with("HTTP/1.1 500") && pruned.contains("a group record will not read"),
            "{pruned}"
        );
        assert!(s.state.landing.public_frame().is_none());
        s.state.stop().await;
        assert_eq!(std::fs::read_to_string(&path).unwrap(), record);
    }

    #[tokio::test]
    async fn a_group_with_due_cleanup_is_adopted_and_cleaned_up() {
        let s = serve(CallersMode::Log, &[]).await;
        let dir = std::path::Path::new(&s.state.config_dir).join("landing/groups");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("g-00000001.json");
        let record = json!({
            "id":"g-00000001", "repoId":"app", "repoPath":"/app", "action":"ask", "note":"job",
            "expectedMembers":1,"members":[{"origin":"a","run":"run","profile":null}],
            "autoLand":false,"startedAt":0,"state":"dropped","keptUntil":{"a":10}
        })
        .to_string();
        std::fs::write(&path, &record).unwrap();
        assert!(s.state.keep_flows().await);
        s.state.groups.idle().await;
        let res = get(&s.addr, "/api/groups", 4096).await;
        assert!(res.starts_with("HTTP/1.1 200"), "{res}");
        assert!(res.contains(r#""keptUntil":{}"#), "{res}");
        s.state.stop().await;
    }

    #[tokio::test]
    async fn a_team_scoped_caller_cannot_read_groups_from_routes_or_landing_frames() {
        let s = serve(CallersMode::Enforce, &[]).await;
        let roster = json!({
            "teams":[{"id":"t-aaaaaaaa","name":"Shop","folders":["/shop"],"created":1}],
            "people":[{"id":"p-bbbbbbbb","name":"Ali","role":"member","teams":["t-aaaaaaaa"],"created":1}]
        });
        std::fs::write(
            s._root.path().join("config/people.json"),
            roster.to_string(),
        )
        .unwrap();
        let token = s
            .keeper
            .gate
            .book
            .mint(
                CallerKind::Page,
                MintOpts {
                    user: Some("p-bbbbbbbb".into()),
                    ..MintOpts::label("scoped page")
                },
            )
            .token;
        let header = format!("X-Canopy-Token: {token}");
        for path in ["/api/groups", "/api/landing"] {
            let res = req(&s.addr, "GET", path, &[&header], 1 << 14).await;
            assert!(
                res.starts_with("HTTP/1.1 403") && res.contains("your teams' folders"),
                "{res}"
            );
        }
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut events = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{}/api/events", s.addr))
            .header("X-Canopy-Token", token)
            .send()
            .await
            .unwrap();
        assert!(events.status().is_success());
        let frame = crate::landing::group_frame(json!({}), vec![json!({"note":"private group"})]);
        s.state.events.send(frame).unwrap();
        s.state
            .events
            .send(json!({"type":"repo","repo":{"path":"/shop"},"at":123}).to_string())
            .unwrap();
        let mut heard = Vec::new();
        tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(chunk) = events.chunk().await.unwrap() {
                heard.extend_from_slice(&chunk);
                if String::from_utf8_lossy(&heard).contains(r#""at":123"#) {
                    break;
                }
            }
        })
        .await
        .unwrap();
        let heard = String::from_utf8(heard).unwrap();
        assert!(
            heard.contains(r#""at":123"#) && !heard.contains("private group"),
            "{heard}"
        );
    }

    #[tokio::test]
    async fn only_a_persons_own_stream_hears_that_their_quick_replies_changed() {
        let s = serve(CallersMode::Enforce, &[]).await;
        let root = s._root.path();
        let inside = root.join("a").to_string_lossy().into_owned();
        let roster = json!({
            "teams":[{"id":"t-aaaaaaaa","name":"Shop","folders":[inside],"created":1}],
            "people":[{"id":"p-bbbbbbbb","name":"Ali","role":"member","teams":["t-aaaaaaaa"],"created":1}]
        });
        std::fs::write(root.join("config/people.json"), roster.to_string()).unwrap();
        let page = |user: Option<&str>| {
            s.keeper.gate.book.mint(
                CallerKind::Page,
                MintOpts {
                    user: user.map(str::to_owned),
                    ..MintOpts::label("quick replies")
                },
            )
        };
        let (owner, member) = (page(None), page(Some("p-bbbbbbbb")));
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        // the member's stream, whose folders say nothing about a preference
        let mut events = client
            .get(format!("http://{}/api/events", s.addr))
            .header("X-Canopy-Token", &member.token)
            .send()
            .await
            .unwrap();
        assert!(events.status().is_success());
        let _ = tokio::time::timeout(Duration::from_secs(1), events.chunk())
            .await
            .unwrap()
            .unwrap();
        let change = async |token: &str, at: u64| {
            client
                .put(format!("http://{}/api/quick-replies", s.addr))
                .header("X-Canopy-Token", token)
                .body(json!({ "replies": ["go"], "at": at }).to_string())
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        };
        // the owner's change first: were it sent to this stream, it would be read first
        assert_eq!(change(&owner.token, 5).await, 200);
        assert_eq!(change(&member.token, 7).await, 200);
        let mut heard = String::new();
        tokio::time::timeout(Duration::from_secs(3), async {
            while !heard.contains(r#""at":7"#) {
                let Some(chunk) = events.chunk().await.unwrap() else {
                    break;
                };
                heard.push_str(&String::from_utf8_lossy(&chunk));
            }
        })
        .await
        .unwrap();
        assert!(
            heard.contains(r#"{"type":"quick-replies","person":"p-bbbbbbbb","at":7}"#)
                && !heard.contains(r#""at":5"#),
            "{heard}"
        );
    }

    #[tokio::test]
    async fn a_scoped_stream_rechecks_folders_and_revocation_for_each_frame() {
        let s = serve(CallersMode::Enforce, &[]).await;
        let root = s._root.path();
        let inside = root.join("a").to_string_lossy().into_owned();
        let outside = root.join("elsewhere").to_string_lossy().into_owned();
        let roster = |folder: &str| {
            json!({
                "teams":[{"id":"t-aaaaaaaa","name":"Shop","folders":[folder],"created":1}],
                "people":[{"id":"p-bbbbbbbb","name":"Ali","role":"member","teams":["t-aaaaaaaa"],"created":1}]
            })
        };
        std::fs::write(root.join("config/people.json"), roster(&inside).to_string()).unwrap();
        let minted = s.keeper.gate.book.mint(
            CallerKind::Page,
            MintOpts {
                user: Some("p-bbbbbbbb".into()),
                ..MintOpts::label("scoped stream")
            },
        );
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut events = client
            .get(format!("http://{}/api/events", s.addr))
            .header("X-Canopy-Token", &minted.token)
            .send()
            .await
            .unwrap();
        assert!(events.status().is_success());
        // Consume the hello comment before looking for data frames.
        let _ = tokio::time::timeout(Duration::from_secs(1), events.chunk())
            .await
            .unwrap()
            .unwrap();
        let frame = |path: &str, marker: &str| {
            json!({"type":"repo","repo":{"path":path},"marker":marker}).to_string()
        };
        s.state.events.send(frame(&inside, "inside")).unwrap();
        s.state.events.send(frame(&outside, "outside")).unwrap();
        let mut heard = String::new();
        tokio::time::timeout(Duration::from_secs(2), async {
            while !heard.contains("inside") {
                let Some(chunk) = events.chunk().await.unwrap() else {
                    break;
                };
                heard.push_str(&String::from_utf8_lossy(&chunk));
            }
        })
        .await
        .unwrap();
        assert!(
            heard.contains("inside") && !heard.contains("outside"),
            "{heard}"
        );

        // The folder view is rebuilt from people.json on the next frame, and
        // the old transport ends instead of retaining a stale whole-board
        // cache.
        std::fs::write(
            root.join("config/people.json"),
            roster(&outside).to_string(),
        )
        .unwrap();
        s.state
            .events
            .send(frame(&inside, "scope changed"))
            .unwrap();
        let eof = tokio::time::timeout(Duration::from_secs(2), async {
            while events.chunk().await.unwrap().is_some() {}
        })
        .await;
        assert!(eof.is_ok(), "scope-changed stream did not end: {eof:?}");

        // A replacement stream opens against the new folder and receives its
        // repo's frame, proving the reconnect sees the changed scope.
        let mut replacement = client
            .get(format!("http://{}/api/events", s.addr))
            .header("X-Canopy-Token", &minted.token)
            .send()
            .await
            .unwrap();
        assert!(replacement.status().is_success());
        let _ = tokio::time::timeout(Duration::from_secs(1), replacement.chunk())
            .await
            .unwrap()
            .unwrap();
        s.state.events.send(frame(&outside, "moved")).unwrap();
        let mut moved = String::new();
        tokio::time::timeout(Duration::from_secs(2), async {
            while !moved.contains("moved") {
                let Some(chunk) = replacement.chunk().await.unwrap() else {
                    break;
                };
                moved.push_str(&String::from_utf8_lossy(&chunk));
            }
        })
        .await
        .unwrap();
        assert!(
            moved.contains("moved") && !moved.contains("stale"),
            "{moved}"
        );

        // Revocation wakes an otherwise idle event stream immediately.
        s.keeper.gate.book.revoke(&minted.caller.id).unwrap();
        let eof = tokio::time::timeout(Duration::from_secs(2), async {
            while replacement.chunk().await.unwrap().is_some() {}
        })
        .await;
        assert!(eof.is_ok(), "revoked stream did not end: {eof:?}");
    }

    #[tokio::test]
    async fn folder_scope_applies_to_the_board_and_rescan_and_preserves_roles() {
        let server = serve(CallersMode::Enforce, &[]).await;
        let root = server._root.path();
        for path in ["a/repo", "elsewhere/tool"] {
            let repo = root.join(path);
            std::fs::create_dir_all(&repo).unwrap();
            assert!(
                std::process::Command::new("git")
                    .args(["init", "-q"])
                    .arg(&repo)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let roster = json!({
            "teams":[{"id":"t-aaaaaaaa","name":"Shop","folders":[root.join("a")]}],
            "people":[
                {"id":"p-aaaaaaaa","name":"Member","role":"member","teams":["t-aaaaaaaa"]},
                {"id":"p-bbbbbbbb","name":"Viewer","role":"viewer","teams":["t-aaaaaaaa"]},
                {"id":"p-cccccccc","name":"Admin","role":"admin","teams":["t-aaaaaaaa"]},
                {"id":"p-dddddddd","name":"Other","role":"member","teams":[]}
            ]
        });
        std::fs::write(root.join("config/people.json"), roster.to_string()).unwrap();
        server.state.rescan().await.unwrap();
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for (user, scoped) in [
            ("p-aaaaaaaa", true),
            ("p-bbbbbbbb", true),
            ("p-cccccccc", false),
            ("p-dddddddd", false),
        ] {
            let token = server
                .keeper
                .gate
                .book
                .mint(
                    CallerKind::Page,
                    MintOpts {
                        user: Some(user.into()),
                        ..MintOpts::label("scope test")
                    },
                )
                .token;
            let call = |method, path: &str| {
                client
                    .request(method, format!("http://{}{path}", server.addr))
                    .header("X-Canopy-Token", &token)
            };
            for (method, path) in [
                (reqwest::Method::GET, "/api/tree"),
                (reqwest::Method::POST, "/api/rescan"),
            ] {
                let res = call(method.clone(), path).send().await.unwrap();
                assert_eq!(
                    res.headers()["content-type"],
                    crate::routes::BUN_JSON_TYPE,
                    "{path} for {user}"
                );
                if user == "p-bbbbbbbb" && method == reqwest::Method::POST {
                    assert_eq!(res.status(), 403);
                    continue;
                }
                assert_eq!(res.status(), 200, "{path} for {user}");
                let body: Value = serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
                let repos = body["repos"].as_array().unwrap();
                assert!(repos.iter().any(|r| r["name"] == "repo"));
                assert_eq!(repos.iter().any(|r| r["name"] == "tool"), !scoped);
            }
            // A filtered list is cut and sent again through `Response.json`
            // (scope.ts's `scopeCut`), so a scoped caller gets that content
            // type even from a feature module that answers plain.
            let trees = call(reqwest::Method::GET, "/api/trees")
                .send()
                .await
                .unwrap();
            assert_eq!(trees.status(), 200, "/api/trees for {user}");
            assert_eq!(
                trees.headers()["content-type"],
                if scoped {
                    crate::routes::BUN_JSON_TYPE
                } else {
                    "application/json"
                },
                "/api/trees for {user}"
            );
            if user == "p-aaaaaaaa" {
                let result = server.state.result.read().await;
                let team = result
                    .repos
                    .iter()
                    .find(|r| r.name == "repo")
                    .unwrap()
                    .id
                    .clone();
                let other = result
                    .repos
                    .iter()
                    .find(|r| r.name == "tool")
                    .unwrap()
                    .id
                    .clone();
                drop(result);
                for (id, expected) in [(team.as_str(), 200), (other.as_str(), 403)] {
                    let path = format!("/api/repos/mentions?id={id}");
                    let response = call(reqwest::Method::GET, &path).send().await.unwrap();
                    assert_eq!(response.status().as_u16(), expected);
                }
                for (id, repo, status) in [("kept-team", &team, 200), ("kept-other", &other, 403)] {
                    let folder = std::path::Path::new(&server.state.runs.dir).join(id);
                    std::fs::create_dir_all(&folder).unwrap();
                    let run = json!({
                        "id":id,"repoId":repo,"action":"ask","verb":"Ask","progress":"",
                        "expectsChange":false,"chat":false,"harness":"claude","note":"",
                        "status":"done","startedAt":10,"endedAt":20,"steps":[],"prompt":null
                    });
                    std::fs::write(folder.join("run.json"), run.to_string()).unwrap();
                    let res = call(reqwest::Method::GET, &format!("/api/runs/{id}"))
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(res.status().as_u16(), status);
                }
                // Body-key rules run before the handler receives the original JSON.
                let reply = call(reqwest::Method::POST, "/api/runs/stop")
                    .header("content-type", "application/json")
                    .body(json!({"id":other}).to_string())
                    .send()
                    .await
                    .unwrap();
                assert_eq!(reply.status(), 403);
                let open = call(reqwest::Method::GET, "/api/about")
                    .send()
                    .await
                    .unwrap();
                assert_eq!(open.status(), 200);
            }
            let res = call(reqwest::Method::GET, "/api/notes")
                .send()
                .await
                .unwrap();
            assert_eq!(res.status().as_u16(), if scoped { 403 } else { 200 });
            if user == "p-bbbbbbbb" {
                let res = call(reqwest::Method::POST, "/api/repos/favorite?id=repo")
                    .send()
                    .await
                    .unwrap();
                assert_eq!(res.status(), 403);
                let error: Value = serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
                assert!(error.get("scoped").is_none(), "role checked first");
            }
        }
    }

    #[tokio::test]
    async fn a_foreign_page_is_turned_away() {
        let s = serve(CallersMode::Log, &["https://ok.test"]).await;
        let evil = req(
            &s.addr,
            "GET",
            "/api/tree",
            &["Origin: https://evil.test", "Sec-Fetch-Site: cross-site"],
            1 << 14,
        )
        .await;
        assert!(
            evil.starts_with("HTTP/1.1 403") && evil.contains("Foreign origin"),
            "{evil}"
        );
        let pre = req(
            &s.addr,
            "OPTIONS",
            "/api/tree",
            &["Origin: https://ok.test"],
            1 << 14,
        )
        .await;
        assert!(pre.starts_with("HTTP/1.1 204"), "{pre}");
        assert!(
            pre.to_ascii_lowercase()
                .contains("access-control-allow-origin: https://ok.test"),
            "{pre}"
        );
        let listed = req(
            &s.addr,
            "GET",
            "/api/about",
            &["Origin: https://ok.test", "Sec-Fetch-Site: cross-site"],
            1 << 14,
        )
        .await;
        assert!(
            listed.starts_with("HTTP/1.1 200")
                && listed
                    .to_ascii_lowercase()
                    .contains("access-control-allow-origin: https://ok.test"),
            "{listed}"
        );
        let bad = req(
            &s.addr,
            "OPTIONS",
            "/api/tree",
            &["Origin: https://evil.test"],
            1 << 14,
        )
        .await;
        assert!(
            bad.starts_with("HTTP/1.1 403") && bad.contains("Foreign origin"),
            "{bad}"
        );
        assert!(
            req(&s.addr, "OPTIONS", "/index.html", &[], 1 << 14)
                .await
                .starts_with("HTTP/1.1 405")
        );
    }

    /// Each answer carries the content type the Bun server gives that route:
    /// `application/json;charset=utf-8` where its TypeScript answers through
    /// `Response.json` (index.ts's `json()` and its catch, callers.ts), and
    /// plain `application/json` where a feature module builds its own.
    #[tokio::test]
    async fn json_answers_carry_the_content_type_the_bun_server_gives_each_route() {
        use crate::routes::BUN_JSON_TYPE;
        const PLAIN: &str = "application/json";
        let s = serve(CallersMode::Log, &["https://ok.test"]).await;
        // index.ts's own reads
        for path in [
            "/api/tree",
            "/api/about",
            "/api/backends",
            "/api/verdict",
            "/api/runs",
            "/api/remembered",
        ] {
            let res = get(&s.addr, path, 1 << 16).await;
            assert!(res.starts_with("HTTP/1.1 200"), "{path}: {res}");
            assert_eq!(content_type(&res).as_deref(), Some(BUN_JSON_TYPE), "{path}");
        }
        // a refusal index.ts's catch answers, and a path with no route
        let refused = send(&s.addr, "POST", "/api/runs/stop", "{}").await;
        assert!(refused.starts_with("HTTP/1.1 400"), "{refused}");
        assert_eq!(content_type(&refused).as_deref(), Some(BUN_JSON_TYPE));
        let unknown = get(&s.addr, "/api/no-such-route", 1 << 14).await;
        assert!(unknown.starts_with("HTTP/1.1 404"), "{unknown}");
        assert_eq!(body(&unknown), json!({ "error": "not found" }));
        assert_eq!(
            content_type(&unknown).as_deref(),
            Some(BUN_JSON_TYPE),
            "{unknown}"
        );
        // feature modules that build their own Response (tasks says 503
        // here: the server has no tmux)
        for (path, status) in [
            ("/api/notes", 200),
            ("/api/groups", 200),
            ("/api/tailchan", 200),
            ("/api/tasks", 503),
        ] {
            let res = get(&s.addr, path, 1 << 16).await;
            assert!(
                res.starts_with(&format!("HTTP/1.1 {status}")),
                "{path}: {res}"
            );
            assert_eq!(content_type(&res).as_deref(), Some(PLAIN), "{path}");
        }
        // the gate's refusals: a foreign page's read and its preflight
        for method in ["GET", "OPTIONS"] {
            let res = req(
                &s.addr,
                method,
                "/api/tree",
                &["Origin: https://evil.test", "Sec-Fetch-Site: cross-site"],
                1 << 14,
            )
            .await;
            assert!(
                res.starts_with("HTTP/1.1 403") && res.contains("Foreign origin"),
                "{res}"
            );
            assert_eq!(
                content_type(&res).as_deref(),
                Some(BUN_JSON_TYPE),
                "{method}"
            );
        }
        // and a call with no token where tokens are enforced
        let enforced = serve(CallersMode::Enforce, &[]).await;
        let bare = get(&enforced.addr, "/api/tree", 1 << 14).await;
        assert!(bare.starts_with("HTTP/1.1 401"), "{bare}");
        assert_eq!(content_type(&bare).as_deref(), Some(BUN_JSON_TYPE));
    }

    #[tokio::test]
    async fn wrong_methods_and_unknown_subpaths_answer_404_not_405_or_501() {
        use crate::routes::BUN_JSON_TYPE;
        const PLAIN: &str = "application/json";
        let s = serve(CallersMode::Log, &[]).await;
        let index_404 = [
            ("POST", "/api/about"),
            ("POST", "/api/tree"),
            ("POST", "/api/events"),
            ("POST", "/api/helpers"),
            ("POST", "/api/kit"),
            ("GET", "/api/kit/scan"),
            ("GET", "/api/kit/apply"),
            ("POST", "/api/kit/preview"),
            ("GET", "/api/kit/adopt"),
            ("GET", "/api/kit/restore"),
            ("GET", "/api/kit/skill-adopt"),
            ("GET", "/api/kit/skill-restore"),
            ("GET", "/api/kit/install"),
            ("GET", "/api/kit/plugins"),
            ("DELETE", "/api/kit/plugins/commit"),
            ("POST", "/api/kit/plugins/catalog"),
            ("POST", "/api/kit/plugins/details"),
            ("POST", "/api/push"),
            ("POST", "/api/push/key"),
            ("GET", "/api/push/test"),
            ("PUT", "/api/push/subscribe"),
            ("GET", "/api/rescan"),
            ("GET", "/api/repos/open"),
            ("GET", "/api/repos/openfile"),
            ("GET", "/api/repos/openshellfile"),
            ("GET", "/api/repos/emulator"),
            ("GET", "/api/workspaces/open"),
        ];
        for (method, path) in index_404 {
            let res = req(&s.addr, method, path, &["Content-Length: 0"], 1 << 14).await;
            assert!(res.starts_with("HTTP/1.1 404"), "{method} {path}: {res}");
            assert_eq!(
                body(&res),
                json!({ "error": "not found" }),
                "{method} {path}"
            );
            assert_eq!(
                content_type(&res).as_deref(),
                Some(BUN_JSON_TYPE),
                "{method} {path}"
            );
        }
        let plain_404 = [
            ("DELETE", "/api/sweep"),
            ("GET", "/api/sweep/ask"),
            ("GET", "/api/sweep/resume"),
            ("DELETE", "/api/sweep/settings"),
            ("GET", "/api/sweep/nope"),
            ("POST", "/api/trees"),
            ("GET", "/api/trees/add"),
            ("GET", "/api/trees/remove"),
            ("GET", "/api/trees/merge"),
            ("GET", "/api/trees/clean"),
            ("GET", "/api/trees/sync"),
            ("GET", "/api/trees/auto"),
            ("GET", "/api/trees/nope"),
            ("DELETE", "/api/ranger"),
            ("GET", "/api/ranger/nope"),
            ("POST", "/api/ranger/nope"),
        ];
        for (method, path) in plain_404 {
            let res = req(&s.addr, method, path, &["Content-Length: 0"], 1 << 14).await;
            assert!(res.starts_with("HTTP/1.1 404"), "{method} {path}: {res}");
            assert_eq!(
                body(&res),
                json!({ "error": "not found" }),
                "{method} {path}"
            );
            assert_eq!(
                content_type(&res).as_deref(),
                Some(PLAIN),
                "{method} {path}"
            );
        }
    }

    async fn send(addr: &str, method: &str, path: &str, body: &str) -> String {
        let raw = format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(raw.as_bytes()).await.unwrap();
        let mut answer = String::new();
        s.read_to_string(&mut answer).await.unwrap();
        answer
    }

    #[tokio::test]
    async fn the_notes_routes_answer_over_the_socket_with_the_scans_repos() {
        let s = serve(CallersMode::Log, &[]).await;
        let addr = s.addr.as_str();
        let root = s._root.path().to_str().unwrap().to_string();
        let added = send(
            addr,
            "POST",
            "/api/notes",
            &format!(r#"{{"text":"x","repo":"{root}/a/repo"}}"#),
        )
        .await;
        assert!(added.starts_with("HTTP/1.1 200"), "{added}");
        assert_eq!(body(&added)["repoId"], "a/repo");
        let id = body(&added)["id"].as_str().unwrap().to_string();
        assert!(canopy_core::notes::is_note_id(&id));
        let list = body(&get(addr, "/api/notes", 1 << 14).await);
        assert_eq!(list["notes"][0]["id"], id.as_str());
        for path in ["/api/notes/", "/api/notes/other"] {
            let r = get(addr, path, 1 << 14).await;
            assert!(
                r.starts_with("HTTP/1.1 404") && r.contains("not found"),
                "{path}: {r}"
            );
        }
        let done = send(
            addr,
            "POST",
            "/api/notes/done",
            &format!(r#"{{"id":"{id}"}}"#),
        )
        .await;
        assert!(done.starts_with("HTTP/1.1 200"), "{done}");
        let gone = send(addr, "DELETE", &format!("/api/notes?id={id}"), "").await;
        assert!(
            gone.starts_with("HTTP/1.1 200") && gone.contains(r#"{"ok":true}"#),
            "{gone}"
        );
        assert_eq!(
            body(&get(addr, "/api/notes", 1 << 14).await),
            json!({ "notes": [] })
        );
    }

    #[tokio::test]
    async fn layout_routes_write_scratch_state_and_broadcast_changes() {
        let s = app_parts(
            CallersMode::Log,
            &[],
            Gates {
                tmux: false,
                chan: false,
                voice: false,
                evaluator: false,
            },
        )
        .await;
        let mut events = s.state.events.subscribe();
        let mine = r#"{"name":"desk","device":"Studio Display","width":5120,"height":2880,"dpr":2,"layout":{"arrange":"columns","columnWidth":640}}"#;

        let initial: Value =
            serde_json::from_str(&local_layout_request(&s, "GET", "/api/layouts", "").await.1)
                .unwrap();
        assert_eq!(initial["profiles"].as_array().unwrap().len(), 16);

        let created = local_layout_request(
            &s,
            "POST",
            "/api/layouts",
            &format!(r#"{{"profile":{mine}}}"#),
        )
        .await;
        assert_eq!(created.0, StatusCode::CREATED, "{created:?}");
        let created_body: Value = serde_json::from_str(&created.1).unwrap();
        let id = created_body["profile"]["id"].as_str().unwrap().to_string();
        assert!(id.starts_with("p-") && id.len() == 14, "{id}");
        assert_eq!(created_body["profile"]["layout"]["columnWidth"], 640);
        let frame = tokio::time::timeout(Duration::from_secs(1), events.recv())
            .await
            .unwrap()
            .unwrap();
        let frame: Value = serde_json::from_str(&frame).unwrap();
        assert_eq!(frame["type"], "layouts");
        assert!(
            frame["profiles"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["id"] == id)
        );

        let file = s.root.path().join("config/screen-layouts.json");
        let expected = format!(
            "{{\n  \"profiles\": [\n    {{\n      \"id\": \"{id}\",\n      \"name\": \"desk\",\n      \"device\": \"Studio Display\",\n      \"width\": 5120,\n      \"height\": 2880,\n      \"dpr\": 2,\n      \"layout\": {{\n        \"arrange\": \"columns\",\n        \"columnWidth\": 640\n      }}\n    }}\n  ],\n  \"presets\": {{}}\n}}\n"
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), expected);

        let changed = local_layout_request(
            &s,
            "PUT",
            &format!("/api/layouts?id={id}"),
            r#"{"profile":{"name":"desk, left","device":"Studio Display","width":5120,"height":2880,"dpr":2,"layout":{"arrange":"tabs"}}}"#,
        )
        .await;
        assert_eq!(changed.0, StatusCode::OK, "{changed:?}");
        let changed_body: Value = serde_json::from_str(&changed.1).unwrap();
        assert_eq!(changed_body["profile"]["name"], "desk, left");
        let frame: Value = serde_json::from_str(
            &tokio::time::timeout(Duration::from_secs(1), events.recv())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(frame["type"], "layouts");
        assert_eq!(
            frame["profiles"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["id"] == id)
                .unwrap()["name"],
            "desk, left"
        );

        let bad = local_layout_request(
            &s,
            "POST",
            "/api/layouts",
            r#"{"profile":{"name":"","width":5120,"height":2880}}"#,
        )
        .await;
        assert_eq!(bad.0, StatusCode::BAD_REQUEST, "{bad:?}");
        assert!(bad.1.contains("a profile needs a name"), "{bad:?}");
        let preset_delete =
            local_layout_request(&s, "DELETE", "/api/layouts?id=preset-1920x1080", "").await;
        assert_eq!(
            preset_delete.0,
            StatusCode::BAD_REQUEST,
            "{preset_delete:?}"
        );
        let own_reset =
            local_layout_request(&s, "POST", &format!("/api/layouts/reset?id={id}"), "").await;
        assert_eq!(own_reset.0, StatusCode::BAD_REQUEST, "{own_reset:?}");

        let gone = local_layout_request(&s, "DELETE", &format!("/api/layouts?id={id}"), "").await;
        assert_eq!(gone.0, StatusCode::OK, "{gone:?}");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "{\n  \"profiles\": [],\n  \"presets\": {}\n}\n"
        );
    }

    #[tokio::test]
    async fn layout_routes_edit_copy_reset_and_refuse_bad_requests() {
        let s = app_parts(
            CallersMode::Log,
            &[],
            Gates {
                tmux: false,
                chan: false,
                voice: false,
                evaluator: false,
            },
        )
        .await;
        let mut events = s.state.events.subscribe();
        let file = s.root.path().join("config/screen-layouts.json");
        let edited = local_layout_request(
            &s,
            "PUT",
            "/api/layouts?id=preset-1920x1080",
            r#"{"profile":{"name":"full HD alt","device":"monitor","width":1920,"height":1080,"dpr":1,"layout":{"arrange":"tabs"}}}"#,
        )
        .await;
        assert_eq!(edited.0, StatusCode::OK, "{edited:?}");
        let edited_body: Value = serde_json::from_str(&edited.1).unwrap();
        assert_eq!(edited_body["profile"]["builtin"], true);
        assert_eq!(edited_body["profile"]["edited"], true);
        assert_eq!(edited_body["profile"]["layout"]["arrange"], "tabs");
        let _: Value = serde_json::from_str(&events.recv().await.unwrap()).unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "{\n  \"profiles\": [],\n  \"presets\": {\n    \"preset-1920x1080\": {\n      \"name\": \"full HD alt\",\n      \"device\": \"monitor\",\n      \"width\": 1920,\n      \"height\": 1080,\n      \"dpr\": 1,\n      \"layout\": {\n        \"arrange\": \"tabs\"\n      }\n    }\n  }\n}\n"
        );

        let reset =
            local_layout_request(&s, "POST", "/api/layouts/reset?id=preset-1920x1080", "").await;
        assert_eq!(reset.0, StatusCode::OK, "{reset:?}");
        let reset_body: Value = serde_json::from_str(&reset.1).unwrap();
        assert_eq!(reset_body["profiles"][4]["builtin"], true);
        assert!(reset_body["profiles"][4].get("edited").is_none());
        let _: Value = serde_json::from_str(&events.recv().await.unwrap()).unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "{\n  \"profiles\": [],\n  \"presets\": {}\n}\n"
        );

        let copied =
            local_layout_request(&s, "POST", "/api/layouts", r#"{"from":"preset-1920x1080"}"#)
                .await;
        assert_eq!(copied.0, StatusCode::CREATED, "{copied:?}");
        let copied_body: Value = serde_json::from_str(&copied.1).unwrap();
        assert_eq!(copied_body["profile"]["name"], "full HD copy");
        let copied_id = copied_body["profile"]["id"].as_str().unwrap().to_string();
        let _: Value = serde_json::from_str(&events.recv().await.unwrap()).unwrap();

        let bad_json = local_layout_request(&s, "POST", "/api/layouts", "{").await;
        assert_eq!(bad_json.0, StatusCode::BAD_REQUEST, "{bad_json:?}");
        assert!(bad_json.1.contains("the body is not JSON"), "{bad_json:?}");
        let not_object = local_layout_request(&s, "POST", "/api/layouts", "[]").await;
        assert_eq!(not_object.0, StatusCode::BAD_REQUEST, "{not_object:?}");
        assert!(
            not_object.1.contains("the body is an object"),
            "{not_object:?}"
        );
        let unsupported = local_layout_request(&s, "PATCH", "/api/layouts", "").await;
        assert_eq!(unsupported.0, StatusCode::NOT_FOUND, "{unsupported:?}");
        let unsupported_reset = local_layout_request(&s, "GET", "/api/layouts/reset", "").await;
        assert_eq!(
            unsupported_reset.0,
            StatusCode::NOT_FOUND,
            "{unsupported_reset:?}"
        );
        assert!(events.try_recv().is_err());

        let unknown_put = local_layout_request(
            &s,
            "PUT",
            "/api/layouts?id=p-000000000000",
            r#"{"profile":{"name":"x","width":200,"height":200}}"#,
        )
        .await;
        assert_eq!(unknown_put.0, StatusCode::NOT_FOUND, "{unknown_put:?}");
        let unknown_delete =
            local_layout_request(&s, "DELETE", "/api/layouts?id=p-000000000000", "").await;
        assert_eq!(
            unknown_delete.0,
            StatusCode::NOT_FOUND,
            "{unknown_delete:?}"
        );
        let unknown_reset =
            local_layout_request(&s, "POST", "/api/layouts/reset?id=preset-1x1", "").await;
        assert_eq!(unknown_reset.0, StatusCode::NOT_FOUND, "{unknown_reset:?}");
        assert!(std::fs::read_to_string(&file).unwrap().contains(&copied_id));
    }

    async fn local_layout_request(
        s: &AppParts,
        method: &str,
        path: &str,
        body: &str,
    ) -> (StatusCode, String) {
        use axum::body::{Body, to_bytes};
        use axum::http::Request;
        use tower::util::ServiceExt;

        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("Host", "127.0.0.1")
            .header("Content-Type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(
            "127.0.0.1:12345".parse::<SocketAddr>().unwrap(),
        ));
        let response = router(
            s.state.clone(),
            s.keeper.clone(),
            s.web.path().to_str().unwrap(),
        )
        .oneshot(req)
        .await
        .unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    }

    /// The next notes frame the stream carries within `wait` of real time,
    /// past any other frame.
    async fn notes_frame(rx: &mut broadcast::Receiver<String>, wait: Duration) -> Option<String> {
        let deadline = std::time::Instant::now() + wait;
        while std::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(50), rx.recv()).await {
                Ok(Ok(f)) if f.contains(r#""type":"notes""#) => return Some(f),
                Ok(Err(broadcast::error::RecvError::Closed)) => return None,
                _ => {}
            }
        }
        None
    }

    #[tokio::test]
    async fn a_due_reminder_is_marked_and_broadcast_once_on_the_trigger_tick() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("a/repo/.git")).unwrap();
        let config = root.path().join("config");
        std::fs::create_dir_all(&config).unwrap();
        let seeded = r#"[{"id":"n-dueaaaaa","text":"call the bank","createdAt":1,"due":1000},{"id":"n-plainaaa","text":"a thought","createdAt":2}]"#;
        std::fs::write(config.join("notes.json"), seeded).unwrap();
        let config_dir = config.to_str().unwrap().to_string();
        // start() looks every TICK_EVERY; this runs the same loop on a short
        // real period, since a paused clock raced with the loop's first poll
        let tick = Duration::from_millis(200);
        let started = std::time::Instant::now();
        let state = AppState::start_with_tick(
            Setup {
                root: root.path().to_str().unwrap().into(),
                config_dir: config_dir.clone(),
                about: about("/r"),
                config: Box::new(|| Ok(CanopyConfig::default())),
                harnesses: Box::new(|| vec!["claude"]),
                people: Arc::new(People::new(&config_dir)),
                gates: Gates {
                    tmux: false,
                    chan: false,
                    voice: false,
                    evaluator: false,
                },
            },
            tick,
        )
        .await
        .unwrap();
        // the tick delivers only while the server keeps the records, as the
        // Bun server's does once it holds the flows lock
        let mut rx = state.events.subscribe();
        assert!(
            state.keep_flows().await,
            "the scratch flows lock was not taken"
        );
        // nothing before the first tick, a whole period after the start.
        // Taking the records back restores the incubator too, which on a
        // busy machine has taken longer than the period; then the first
        // tick is due already and there is nothing to check.
        if started.elapsed() + tick / 4 < tick {
            assert!(
                notes_frame(&mut rx, tick / 4).await.is_none(),
                "a reminder before the first tick"
            );
        }
        let frame = notes_frame(&mut rx, Duration::from_secs(15))
            .await
            .expect("no notes frame");
        let frame: Value = serde_json::from_str(&frame).unwrap();
        let reminded = frame["notes"][0]["remindedAt"].clone();
        assert!(reminded.as_f64().is_some_and(|t| t > 1000.0), "{frame}");
        assert!(frame["notes"][1].get("remindedAt").is_none());
        let file: Value =
            serde_json::from_str(&std::fs::read_to_string(config.join("notes.json")).unwrap())
                .unwrap();
        assert_eq!(file, frame["notes"]);
        // the next ticks find it delivered
        assert!(
            notes_frame(&mut rx, tick * 4).await.is_none(),
            "delivered more than once"
        );
        let again: Value =
            serde_json::from_str(&std::fs::read_to_string(config.join("notes.json")).unwrap())
                .unwrap();
        assert_eq!(again[0]["remindedAt"], reminded);
    }

    /// The server takes the flows lock as index.ts does after its bind,
    /// keeps the trigger events from then on, answers `GET /api/triggers`
    /// whatever became of an event's start, and lets go of the lock when it
    /// stops.
    #[tokio::test]
    async fn the_server_takes_the_flows_lock_keeps_the_trigger_events_and_lets_go_on_stop() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("a/repo/.git")).unwrap();
        let config = root.path().join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            config.join("triggers.json"),
            r#"{"rules": [{"name": "shop", "repo": "a/repo", "secretEnv": "CANOPY_TRIGGER_SHOP_SECRET"}]}"#,
        )
        .unwrap();
        // a gates file serde cannot hold (a lone surrogate) stops no start
        let gates_dir = root.path().join("a/repo/.canopy");
        std::fs::create_dir_all(&gates_dir).unwrap();
        std::fs::write(gates_dir.join("gates.json"), r#"{"setup":"\ud800"}"#).unwrap();
        let config_dir = config.to_str().unwrap().to_string();
        let state = Arc::new(
            AppState::start(Setup {
                root: root.path().to_str().unwrap().into(),
                config_dir: config_dir.clone(),
                about: about("/r"),
                config: Box::new(|| Ok(CanopyConfig::default())),
                harnesses: Box::new(|| vec!["claude"]),
                people: Arc::new(People::new(&config_dir)),
                gates: Gates {
                    tmux: false,
                    chan: false,
                    voice: false,
                    evaluator: false,
                },
            })
            .await
            .unwrap(),
        );
        let book = CallerBook::open(root.path().join("callers.json"));
        let keeper = Arc::new(Gatekeeper {
            gate: CallerGate::new(Arc::new(book), CallersMode::Log, Arc::new(|_: &str| {})),
            policy: OriginPolicy::default(),
            beyond_loopback: false,
            loopback_wanted: false,
            people: Some(state.people.clone()),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let web = tempfile::tempdir().unwrap();
        let app = router(state.clone(), keeper, web.path().to_str().unwrap());
        tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap()
        });
        // before the lock: the rules, and no events kept
        let info = body(&get(&addr, "/api/triggers", 1 << 16).await);
        assert_eq!(info["keeping"], false);
        assert_eq!(info["rules"][0]["name"], "shop");
        assert!(state.keep_flows().await);
        assert!(canopy_core::flowslock::held_here(&config_dir));
        let info = body(&get(&addr, "/api/triggers", 1 << 16).await);
        assert_eq!(info["keeping"], true);
        assert_eq!(info["events"], json!([]));
        // a test fire records its event and starts it; the repo is no git
        // repo, so its branch cannot be cut and the event fails with why
        let fired = send(&addr, "POST", "/api/triggers/fire", r#"{"rule":"shop"}"#).await;
        assert!(fired.starts_with("HTTP/1.1 201"), "{fired}");
        let event = body(&fired)["event"].clone();
        assert_eq!(event["source"], "manual");
        state.triggers.idle().await;
        let kept: Value = serde_json::from_str(
            &std::fs::read_to_string(config.join("triggers/events.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(kept["events"][0]["id"], event["id"]);
        // the list answers with the event as it ended, and the landing queue
        // answers too
        let listed = get(&addr, "/api/triggers", 1 << 16).await;
        assert!(listed.starts_with("HTTP/1.1 200"), "{listed}");
        let listed = body(&listed)["events"][0].clone();
        assert_eq!(listed["id"], event["id"]);
        assert_eq!(listed["status"], "failed", "{listed}");
        assert!(!state.landing.unsure());
        // an act the hub does not know needs an id first, as there, and then
        // is no route of the hub's: 404 {"error":"not found"}
        let bare = send(&addr, "POST", "/api/triggers/other", "{}").await;
        assert!(bare.starts_with("HTTP/1.1 400"), "{bare}");
        let other = send(&addr, "POST", "/api/triggers/other", r#"{"id":"x"}"#).await;
        assert!(other.starts_with("HTTP/1.1 404"), "{other}");
        assert_eq!(body(&other), json!({ "error": "not found" }));
        state.stop().await;
        assert!(!config.join("flows/owner.lock").exists());
    }

    /// `flows-lock.test.ts`: a second server on the same config dir and root
    /// neither takes the first one's flows back nor writes over their
    /// records, nor the trigger events'.
    #[tokio::test]
    async fn a_second_server_on_the_same_config_dir_leaves_the_first_ones_flows_and_records_alone()
    {
        let root = tempfile::tempdir().unwrap();
        let app = root.path().join("app");
        std::fs::create_dir_all(&app).unwrap();
        canopy_core::exec::git(app.to_str().unwrap(), &["init", "-q"]).await;
        let config = root.path().join("config");
        std::fs::create_dir_all(config.join("triggers")).unwrap();
        std::fs::create_dir_all(config.join("flows")).unwrap();
        let two = canopy_core::workflow::parse_workflow(
            "---\nname: two\nverb: do two\nblurb: b\n---\n\n## First\ngate: ask\n\nOne.\n\n## Second\n\nTwo.\n",
            &canopy_core::workflow::WorkflowMeta {
                name: "two".into(),
                source: "bundled".into(),
                file: "/two.md".into(),
            },
        )["workflow"]
            .clone();
        let rec = serde_json::json!({
            "v": 1, "before": "", "savedAt": 0, "workflow": two,
            "repoPath": app.to_str().unwrap(), "root": root.path().to_str().unwrap(),
            "flow": {
                "id": "abcdef01", "repoId": "app", "workflow": "two", "verb": "do two", "note": "", "status": "gated",
                "steps": [{ "name": "First", "status": "gated", "reason": "this step asks before the next one starts" }, { "name": "Second", "status": "pending" }],
                "current": 0, "startedAt": 0,
            },
        });
        std::fs::write(config.join("flows/abcdef01.json"), rec.to_string()).unwrap();
        std::fs::write(
            config.join("triggers/events.json"),
            r#"{"events": [{"id": "e1", "rule": "shop", "key": "1", "status": "merged", "repoId": "app", "count": 1, "firstAt": 1, "lastAt": 1}]}"#,
        )
        .unwrap();
        let config_dir = config.to_str().unwrap().to_string();
        let start = || async {
            AppState::start(Setup {
                root: root.path().to_str().unwrap().into(),
                config_dir: config_dir.clone(),
                about: about("/r"),
                config: Box::new(|| Ok(CanopyConfig::default())),
                harnesses: Box::new(|| vec!["claude"]),
                people: Arc::new(People::new(&config_dir)),
                gates: Gates {
                    tmux: false,
                    chan: false,
                    voice: false,
                    evaluator: false,
                },
            })
            .await
            .unwrap()
        };
        let first = start().await;
        assert!(first.keep_flows().await);
        first.triggers.idle().await;
        assert_eq!(first.triggers.list()[0]["id"], "e1");
        let ids = |s: &AppState| -> Vec<String> {
            s.flows
                .flows
                .list()
                .iter()
                .map(|f| f["id"].as_str().unwrap_or("").to_string())
                .collect()
        };
        assert_eq!(ids(&first), ["abcdef01"]);
        let folder = |dir: &str| -> Vec<(String, String)> {
            let mut out: Vec<(String, String)> = std::fs::read_dir(config.join(dir))
                .unwrap()
                .flatten()
                .map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    (name, std::fs::read_to_string(e.path()).unwrap_or_default())
                })
                .collect();
            out.sort();
            out
        };
        let before = (folder("flows"), folder("triggers"));
        let second = start().await;
        assert!(
            !second.keep_flows().await,
            "the second server took the lock"
        );
        assert!(!second.triggers.keeping());
        assert!(second.triggers.list().is_empty());
        assert!(ids(&second).is_empty());
        second.stop().await;
        assert_eq!((folder("flows"), folder("triggers")), before);
        // the first's stop lets go of the lock and leaves the gated record
        first.stop().await;
        let left: Vec<String> = folder("flows").into_iter().map(|(n, _)| n).collect();
        assert_eq!(left, ["abcdef01.json"]);
    }
}
