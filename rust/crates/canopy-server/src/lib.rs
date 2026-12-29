//! `canopy-server`, the start of the Rust port of the Bun server
//! (`src/server/index.ts`). It scans the folders it is given and serves
//! the built page (`dist/web`) with the reads the page makes on its first
//! load (`routes.rs`, `settings_reads.rs` and `work_reads.rs` list them),
//! the tree, `/api/about`, `/api/sources` and the `/api/events` stream with
//! the devices on it (`presence.rs`). Quick notes are its own, writes and
//! reminders included (`notes.rs`), and so are the flows (`flows.rs`), the
//! trigger engine (`triggers.rs`, firing through `triggerwork.rs`), the
//! work ledger (`work.rs`) and the landing queue (`landing.rs`), which keep
//! their records once this server takes the flows lock after the bind, as
//! the Bun server does, and let go of it on SIGINT or SIGTERM. Health's
//! checks and the capacity readings run here too (`selfcheck.rs`,
//! `capacity.rs`), as do runs on Claude Code, codex and Antigravity, in a
//! checkout or on a branch of their own, with their routes, frames and
//! transcripts (`runs.rs`, `branches.rs`), the live collisions
//! (`collisions.rs`) and the stall watchdog (`stalls.rs`). A file watcher
//! per local source puts a change on its card at once (`watch.rs`).
//! docs/rust-port.md has the ledger of the port from TypeScript.
//!
//! `canopy ui` (canopy-rs) is the production entry: it calls `serve` on the
//! shared config and port 7850. The standalone binary is the parity tool:
//!
//!   canopy-server [--port 7870] [--host 127.0.0.1] [--web dist/web] [dir]
//!
//! It defaults to port 7870, clear of the shared server's 7850 and of its
//! preview ports, 7860 to 7869, and needs a `CANOPY_CONFIG_DIR` of its own
//! (`main.rs` checks), so a scratch server never writes the shared state.

mod activity;
mod actor;
mod agents;
mod app;
mod archify;
mod asks;
mod awake;
mod body;
mod broker;
mod browse;
mod caller_streams;
mod capacity;
mod clips;
mod diagnosis;
mod files;
mod floorplan;
mod flows;
mod forgejo;
mod fork;
mod gate;
mod gated;
mod git_reads;
mod github;
mod goalfiles;
mod going;
mod group_records;
mod groups;
mod harnesses;
mod health;
mod healthstore;
mod helpers;
mod incubator;
mod intake;
mod jev;
mod keeper;
mod kit;
mod landing;
mod launcher;
mod layouts;
mod library;
mod libsync;
mod linear;
mod loadouts;
mod managers;
mod notes;
#[cfg(test)]
mod secret_leak_tests;
mod understand;
use canopy_core::outfetch;
mod peers;
mod people;
mod port_routes;
mod portpool;
mod presence;
mod preview;
mod prs;
mod prscenarios;
mod pty;
mod pulse;
mod push;
mod quickreplies;
mod ranger;
mod registry;
mod remembered;
mod repo_actions;
mod repo_marks;
mod repohealth;
mod routes;
mod runs;
mod runstart;
mod runtools;
mod scenarios;
mod scope;
mod scope_refs;
mod search;
mod secret_reader;
mod secret_reads;
mod secret_writer;
mod selfcheck;
mod sentry;
mod settings_reads;
mod shellfile;
mod sources;
mod stacks;
mod stages;
mod stalls;
mod sweep;
mod tailchan;
mod task_logs;
mod tasks;
mod terms;
mod tree;
mod triggers;
mod triggerwork;
mod voice;
mod warm;
mod watch;
mod work_reads;
mod workspaces;
// branch runs, the landing queue's runs, the work ledger and the live
// collisions
mod branches;
mod collisions;
mod work;

mod cardtrees;
mod coordinator;
mod coordrunner;
mod goalform;

use app::{AppState, Setup, about, read_config, rescan_every};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct ServerOptions {
    pub port: u16,
    pub host: String,
    pub web: String,
    pub root: String,
}

#[derive(Debug)]
pub enum StartError {
    Bind { port: u16, cause: std::io::Error },
    Other(String),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bind { port, cause } => write!(f, "port {port} is unavailable: {cause}"),
            Self::Other(message) => f.write_str(message),
        }
    }
}

/// Resolve symlinks in the existing part of a config path, including when
/// the last directory will be created during first startup.
fn config_location(path: &Path) -> Option<PathBuf> {
    let absolute = std::path::absolute(path).ok()?;
    let mut resolved = PathBuf::new();
    for part in absolute.components() {
        match part {
            std::path::Component::ParentDir => {
                resolved.pop();
            }
            _ => resolved.push(part),
        }
        if let Ok(existing) = resolved.canonicalize() {
            resolved = existing;
        }
    }
    Some(resolved)
}

fn separate_config(config: &Path, home: &Path) -> bool {
    !config.as_os_str().is_empty()
        && config_location(config)
            .is_some_and(|dir| Some(dir) != config_location(&home.join(".config/canopy")))
}

/// Whether `CANOPY_CONFIG_DIR` names a folder other than the shared
/// `~/.config/canopy`, symlinks and `..` resolved. The standalone
/// `canopy-server` refuses to start without one.
pub fn has_config_dir() -> bool {
    let Some(dir) = std::env::var_os("CANOPY_CONFIG_DIR") else {
        return false;
    };
    let home = std::env::var_os("HOME").unwrap_or_else(|| "/".into());
    separate_config(Path::new(&dir), Path::new(&home))
}

/// Resolves on the first SIGINT or SIGTERM.
async fn stopped() {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut int), Ok(mut term)) = (
        signal(SignalKind::interrupt()),
        signal(SignalKind::terminate()),
    ) else {
        return std::future::pending().await;
    };
    tokio::select! {
        _ = int.recv() => {}
        _ = term.recv() => {}
    }
}

/// Start the same backend for the standalone binary and the CLI. The ready
/// callback receives the actual bound address, including an OS-selected port.
pub async fn serve(
    args: ServerOptions,
    ready: impl FnOnce(SocketAddr, &str),
) -> Result<(), StartError> {
    // Bun stamps the launch root's real path on records, even when the
    // server was launched through a symlink.
    let root = tokio::fs::canonicalize(&args.root)
        .await
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(|e| {
            StartError::Other(canopy_core::fserr::bun_message(&e, "realpath", &args.root))
        })?;
    // codex trusts no incubator seed, so none of a seed's own .codex/ config
    // is read (`sweepCodexTrust` in startServer, codextrust.rs)
    {
        let codex_home = std::env::var("CODEX_HOME").unwrap_or_else(|_| {
            canopy_core::pathx::join(&std::env::var("HOME").unwrap_or_default(), ".codex")
        });
        let seeds = canopy_core::pathx::join(&root, canopy_core::scan::SEEDS_DIR);
        tokio::task::spawn_blocking(move || {
            if let Ok(true) = canopy_core::codextrust::sweep_codex_trust(&codex_home, &seeds) {
                println!("canopy: dropped codex's trust in incubator seeds");
            }
        });
    }
    let config_dir = canopy_core::store::config_dir();
    let people = Arc::new(people::People::new(&config_dir));
    let login = harnesses::LoginHarnesses::new(harnesses::user_shell());
    let broker =
        tokio::task::spawn_blocking(|| broker::Broker::new(broker::BrokerConfig::from_env()))
            .await
            .map_err(|e| StartError::Other(e.to_string()))?;
    let setup = Setup {
        root: root.clone(),
        config_dir,
        about: about(&root),
        config: Box::new(read_config),
        harnesses: Box::new(move || login.list()),
        people: people.clone(),
        gates: gated::Gates::from_env(broker.config().is_some()),
    };
    let mut state = AppState::start(setup).await.map_err(StartError::Other)?;
    state.broker = broker;
    let state = Arc::new(state);
    tokio::spawn(rescan_every(
        state.clone(),
        std::time::Duration::from_secs(30),
    ));
    let host = args
        .host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(&args.host);
    let listener = tokio::net::TcpListener::bind((host, args.port))
        .await
        .map_err(|cause| StartError::Bind {
            port: args.port,
            cause,
        })?;
    let addr = listener
        .local_addr()
        .map_err(|e| StartError::Other(e.to_string()))?;
    state.preview.bound(addr.port());
    state.preview.configure(
        &args.host,
        canopy_auth::open_bind(Some(&args.host)) || canopy_auth::open_bind_env(),
    );
    // the slots the last run served, said as the Bun server says it
    let opened = state.preview.restore_saved().await;
    if !opened.is_empty() && std::env::var("NODE_ENV").as_deref() != Ok("test") {
        println!("{}", state.preview.reopened_line(&opened).await);
    }
    terms::listening(&args.host, addr.port());
    if state.secret_writer.is_none() {
        let reader = Arc::downgrade(&state.secret_reader);
        let events = state.events.clone();
        let poll = std::env::var("NODE_ENV").as_deref() != Ok("test");
        tokio::spawn(async move { secret_reader::SecretReader::run(reader, events, poll).await });
    } else if std::env::var("NODE_ENV").as_deref() != Ok("test") {
        tokio::spawn(secret_writer::poll(Arc::downgrade(&state)));
    }
    // a pair request asked, approved or refused reaches every page at once,
    // each stream deciding whether it hears the list (`gate::sees_pairs`)
    let pairs_events = state.events.clone();
    let keeper = Arc::new(gate::Gatekeeper::from_env(
        canopy_auth::CallerBook::open_default(),
        &args.host,
        people,
        Arc::new(move |pending: &[canopy_auth::PendingPair]| {
            let _ = pairs_events.send(gate::pairs_frame(pending));
        }),
    ));
    // a run's tools (`runtools.rs`): the book its token is minted in and the
    // address its MCP server calls back, then every run's token and file the
    // last server left, since no run outlives a restart
    state.runs.tools.attach(
        keeper.gate.book.clone(),
        &terms::api_url_for(&args.host, addr.port()),
    );
    state.runs.tools.sweep();
    // kit.json's loadouts and providers, read before the first start
    loadouts::rescan(&state).await;
    loadouts::start(state.clone());
    if std::env::var("NODE_ENV").as_deref() != Ok("test") {
        // the machines' kit now and every `KIT_EVERY` after, as the Bun
        // server's `KitHub.start()` read it (the scan reads the loadouts too)
        let s_kit = state.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(loadouts::KIT_EVERY);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                let _ = s_kit.kit.scan(&s_kit).await;
            }
        });
    }
    state.push.set_app(Arc::downgrade(&state));
    state.push.start().await;
    state.push.watch_events(&state);
    state.push.poke();
    // the records the last server left, only now that the port is ours: a
    // second canopy that fails to bind must not take them. The hooks the
    // flows and trigger events reach come back to the state, so it is
    // named first.
    let _ = state.me.set(Arc::downgrade(&state));
    state.stages.install_busy_hook(state.runs.runner.clone());
    // every coordinator's token goes: no run outlives a restart to hold one
    state.coordinator.set_book(keeper.gate.book.clone());
    let _ = keeper
        .gate
        .book
        .drop_kind(canopy_auth::CallerKind::Coordinator);
    // and no standing manager keeps a goal going that ended with them
    managers::close_open_goals(&state).await;
    // while no page or CLI is signed in, the way in is a code only this log
    // shows, printed now as the Bun server did and not first at a pair request
    keeper.gate.announce();
    state.keep_flows().await;
    {
        let mut tasks = state.tasks.lock().await;
        tasks.connect(&state);
        tasks.start_supervisor(&state.tasks);
    }
    // a stop signal lets go of the records the way the Bun server's stop
    // does, then exits; a second signal, or a stop that hangs, exits at once
    let stopping = state.clone();
    tokio::spawn(async move {
        stopped().await;
        tokio::spawn(async {
            stopped().await;
            std::process::exit(0);
        });
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), stopping.stop()).await;
        std::process::exit(0);
    });
    let app = app::router(state.clone(), keeper.clone(), &args.web);
    state.sweep.start().await;
    // the coordinator's own listener, where every request is in its lane
    coordrunner::listen(&state, app.clone(), &args.host, addr.port()).await;
    // a file watcher per local source, only now that the port is ours, as
    // the Bun server started them; before health, whose checks read them
    watch::start(&state).await;
    // health and the capacity readings, once the gate and the shells are up
    let gate = keeper.clone();
    let health = selfcheck::start(
        &state,
        selfcheck::SelfDeps {
            callers: Arc::new(move || (gate.gate.mode, gate.gate.refused().count)),
            // the lock as the trigger engine took it at the bind: held here,
            // or the live canopy that holds it, or none (0) when it failed
            flows_lock: Some({
                let s = state.clone();
                Arc::new(move || {
                    let held = s
                        .flows_lock
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .is_some();
                    let file = selfcheck::lock_at_start(&s.config_dir);
                    selfcheck::FlowsLockView {
                        owner: held,
                        holder: if held || file.owner { 0 } else { file.holder },
                    }
                })
            }),
        },
    );
    let _ = state.health.set(health.clone());
    tokio::spawn(activity::run(Arc::downgrade(&state)));
    state.library_sync.set_health(health.hub.clone());
    state.library_sync.start();
    state.stages.start_watch(
        state.clone(),
        stages::STAGE_EVERY_MS,
        stages::STAGE_GRACE_MS,
    );
    // the trigger rules' poll checks named before health existed
    state.trigger_outside.health_ready(&health.hub);
    // the goals' files a week past their newest, once at start, and the
    // coordinator's runner on a watch of its own
    let pruning = state.clone();
    tokio::spawn(async move { coordrunner::prune_goals(&pruning).await });
    state.coordinator.start_watch(&state);
    let mut deps = capacity::CapacityDeps::new(
        state.events.clone(),
        &state.config_dir,
        Arc::new(|| {
            read_config().map(|c| canopy_core::capacity::normalize_capacity(c.raw.get("capacity")))
        }),
    );
    // the starts the flows, the landing queue and the trigger engine hold,
    // woken when the readings change and started by "start anyway"
    // (`branches.rs`); the runner's governor reads the hub through the
    // state (`branches::may`)
    branches::wire_capacity(&state, &mut deps);
    let readings = capacity::CapacityHub::new(deps);
    let _ = state.capacity.set(readings.clone());
    tokio::spawn(async move {
        if let Err(e) = readings.start().await {
            eprintln!("canopy: capacity {e}");
        }
    });
    awake::start(&state);
    registry::start(&state);
    asks::start(&state);
    tailchan::start(&state);
    kit::start(&state);
    if state.broker.config().is_some() {
        pulse::start(&state);
    }
    ranger::start(&state);
    ready(addr, &root);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .map_err(|e| StartError::Other(e.to_string()))
}

#[cfg(test)]
mod config_location_tests {
    use super::*;

    #[test]
    fn shared_config_aliases_are_detected_before_first_start() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let alias = scratch.path().join("alias");
        std::os::unix::fs::symlink(&home, &alias).unwrap();
        assert!(!separate_config(&alias.join(".config/canopy"), &home));
        assert!(!separate_config(
            &home.join(".config/alternate/../canopy"),
            &home
        ));
        assert!(separate_config(&alias.join("scratch"), &home));
        assert!(!separate_config(Path::new(""), &home));
    }
}
