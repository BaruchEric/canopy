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
//! (`collisions.rs`) and the stall watchdog (`stalls.rs`).
//! The rest of the API answers 501;
//! docs/rust-port.md has the ledger.
//!
//!   canopy-server [--port 7870] [--host 127.0.0.1] [--web dist/web] [dir]
//!
//! It defaults to port 7870, clear of the Bun server's 7850 and of its
//! preview ports, 7860 to 7869.

mod actor;
mod app;
mod body;
mod capacity;
mod flows;
mod fork;
mod gate;
mod gated;
mod goalfiles;
mod group_records;
mod groups;
mod harnesses;
mod health;
mod healthstore;
mod incubator;
mod intake;
mod jev;
mod keeper;
mod landing;
mod layouts;
mod notes;
mod outfetch;
mod people;
mod presence;
mod prs;
mod prscenarios;
mod remembered;
mod pty;
mod repohealth;
mod routes;
mod runs;
mod loadouts;
mod runstart;
mod runtools;
mod scenarios;
mod scope;
mod scope_refs;
mod selfcheck;
mod settings_reads;
mod stages;
mod stalls;
mod terms;
mod tree;
mod triggers;
mod triggerwork;
mod work_reads;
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
use canopy_core::pathx::resolve;
use canopy_core::version::canopy_dir;
use std::net::SocketAddr;
use std::sync::Arc;

struct Args {
    port: u16,
    host: String,
    web: String,
    root: String,
}

fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut a = Args {
        port: 7870,
        host: "127.0.0.1".into(),
        web: format!("{}/dist/web", canopy_dir()),
        root: ".".into(),
    };
    let mut it = argv.iter();
    while let Some(arg) = it.next() {
        let mut value = |flag: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match arg.as_str() {
            "--port" => {
                a.port = value("--port")?
                    .parse()
                    .map_err(|_| "--port takes a number".to_string())?
            }
            "--host" => a.host = value("--host")?,
            "--web" => a.web = value("--web")?,
            s if s.starts_with('-') => return Err(format!("unknown flag: {s}")),
            s => a.root = s.to_string(),
        }
    }
    Ok(a)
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

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&argv) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("canopy-server: {e}");
            return std::process::ExitCode::from(2);
        }
    };
    // the Bun server owns ~/.config/canopy; two servers writing callers.json
    // and the rest would corrupt them, so until the cutover this one runs only
    // on a config folder of its own
    if std::env::var("CANOPY_CONFIG_DIR").map_or(true, |d| d.is_empty()) {
        eprintln!(
            "canopy-server: set CANOPY_CONFIG_DIR to a folder of its own; the Bun server owns ~/.config/canopy until the cutover"
        );
        return std::process::ExitCode::from(2);
    }
    // Bun stamps the launch root's real path on records, even when the
    // server was launched through a symlink.
    let root = tokio::fs::canonicalize(&args.root)
        .await
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| resolve(&args.root));
    let config_dir = canopy_core::store::config_dir();
    let people = Arc::new(people::People::new(&config_dir));
    let login = harnesses::LoginHarnesses::new(harnesses::user_shell());
    let setup = Setup {
        root: root.clone(),
        config_dir,
        about: about(&root),
        config: Box::new(read_config),
        harnesses: Box::new(move || login.list()),
        people: people.clone(),
        gates: gated::Gates::from_env(),
    };
    let state = match AppState::start(setup).await {
        Ok(s) => Arc::new(s),
        Err(e) => {
            eprintln!("canopy-server: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    tokio::spawn(rescan_every(
        state.clone(),
        std::time::Duration::from_secs(30),
    ));
    let addr: SocketAddr = match format!("{}:{}", args.host, args.port).parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("canopy-server: bad address: {e}");
            return std::process::ExitCode::from(2);
        }
    };
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("canopy-server: port {} is unavailable: {e}", args.port);
            return std::process::ExitCode::FAILURE;
        }
    };
    eprintln!("canopy-server on http://{addr} for {root}");
    terms::listening(
        &args.host,
        listener.local_addr().map_or(args.port, |a| a.port()),
    );
    let keeper = Arc::new(gate::Gatekeeper::from_env(
        canopy_auth::CallerBook::open_default(),
        &args.host,
        people,
    ));
    // a run's tools (`runtools.rs`): the book its token is minted in and the
    // address its MCP server calls back, then every run's token and file the
    // last server left, since no run outlives a restart
    state.runs.tools.attach(
        keeper.gate.book.clone(),
        &terms::api_url_for(
            &args.host,
            listener.local_addr().map_or(args.port, |a| a.port()),
        ),
    );
    state.runs.tools.sweep();
    // kit.json's loadouts and providers, read before the first start
    loadouts::rescan(&state).await;
    loadouts::start(state.clone());
    // the records the last server left, only now that the port is ours: a
    // second canopy that fails to bind must not take them. The hooks the
    // flows and trigger events reach come back to the state, so it is
    // named first.
    let _ = state.me.set(Arc::downgrade(&state));
    state.stages.install_busy_hook(state.runs.runner.clone());
    // every coordinator's token goes: no run outlives a restart to hold one
    state.coordinator.set_book(keeper.gate.book.clone());
    let _ = keeper.gate.book.drop_kind(canopy_auth::CallerKind::Coordinator);
    state.keep_flows().await;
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
    // the coordinator's own listener, where every request is in its lane
    coordrunner::listen(
        &state,
        app.clone(),
        &args.host,
        listener.local_addr().map_or(args.port, |a| a.port()),
    )
    .await;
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
    if let Err(e) = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    {
        eprintln!("canopy-server: {e}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}
