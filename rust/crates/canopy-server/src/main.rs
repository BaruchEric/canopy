//! `canopy-server`, the start of the Rust port of the Bun server
//! (`src/server/index.ts`). It scans the folders it is given and serves
//! the built page (`dist/web`) with the reads the page makes on its first
//! load (`routes.rs`, `settings_reads.rs` and `work_reads.rs` list them),
//! the tree, `/api/about`, `/api/sources` and the `/api/events` stream with
//! the devices on it (`presence.rs`). Quick notes are its own, writes and
//! reminders included (`notes.rs`), and so are the flows (`flows.rs`) and
//! the trigger engine (`triggers.rs`, firing through `triggerwork.rs`),
//! which keep their records once this server takes the flows lock after
//! the bind, as the Bun server does, and let go of it on SIGINT or SIGTERM.
//! Health's checks and the capacity readings run here too (`selfcheck.rs`,
//! `capacity.rs`), as do the landing queue (`landing.rs`), runs on Claude
//! Code with their routes, frames and transcripts (`runs.rs`) and the stall
//! watchdog (`stalls.rs`).
//! The rest of the API answers 501;
//! docs/rust-port.md has the ledger.
//!
//!   canopy-server [--port 7870] [--host 127.0.0.1] [--web dist/web] [dir]
//!
//! It defaults to port 7870, clear of the Bun server's 7850 and of its
//! preview ports, 7860 to 7869.

mod app;
mod capacity;
mod flows;
mod gate;
mod gated;
mod harnesses;
mod health;
mod healthstore;
mod landing;
mod notes;
mod people;
mod presence;
mod pty;
mod repohealth;
mod routes;
mod runs;
mod scenarios;
mod selfcheck;
mod settings_reads;
mod stalls;
mod terms;
mod tree;
mod triggers;
mod triggerwork;
mod work_reads;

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
    let root = resolve(&args.root);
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
    // the records the last server left, only now that the port is ours: a
    // second canopy that fails to bind must not take them. The hooks the
    // flows and trigger events reach come back to the state, so it is
    // named first.
    let _ = state.me.set(Arc::downgrade(&state));
    state.keep_flows().await;
    // the landing records, only now that the port is ours and the flows
    // lock this server takes is taken, since another canopy's keeps them
    tokio::spawn(landing::keep_records(
        state.landing.clone(),
        state.config_dir.clone(),
    ));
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
    // the trigger rules' poll checks named before health existed
    state.trigger_outside.health_ready(&health.hub);
    let mut deps = capacity::CapacityDeps::new(
        state.events.clone(),
        &state.config_dir,
        Arc::new(|| {
            read_config().map(|c| canopy_core::capacity::normalize_capacity(c.raw.get("capacity")))
        }),
    );
    flows::wire_capacity(&state, &mut deps);
    let readings = capacity::CapacityHub::new(deps);
    let _ = state.capacity.set(readings.clone());
    // the governor the runner asks before a start at a priority below
    // interactive: a flow's later steps, a trigger's run
    let governor = readings.clone();
    let _ = state
        .runs
        .slots
        .may
        .set(Arc::new(move |h: &str, p: &str| match governor.may(h, p) {
            canopy_core::capacity::Decision::Go => canopy_core::runner::Decision::Go,
            canopy_core::capacity::Decision::Hold(hold) => canopy_core::runner::Decision::Hold {
                why: canopy_core::capacity::hold_words(&hold),
                until: hold.until,
            },
        }));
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
