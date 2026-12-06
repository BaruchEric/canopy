//! Standalone signed-secret writer and socket health probe.
use canopy_secrets::{config::ServiceEnv, service::Service, transport};
use std::{process::ExitCode, sync::Arc};
use tokio::signal::unix::{SignalKind, signal};

#[tokio::main]
async fn main() -> ExitCode {
    let env = match ServiceEnv::read(|name| std::env::var(name).ok()) {
        Ok(env) => env,
        Err(error) => {
            eprintln!("secrets: {error}");
            return ExitCode::from(2);
        }
    };
    if std::env::args_os().any(|s| s == "--health") {
        return if transport::healthy(&env.socket).await {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    match run(env).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("secrets: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(env: ServiceEnv) -> Result<(), String> {
    if !rustix::process::getuid().is_root() {
        println!(
            "secrets: not root; sink files keep this user as owner and /opt/stacks may be unreadable"
        );
    }
    let socket = env.socket.clone();
    let gid = env.caller_gid;
    let listener = transport::bind(&socket, gid)
        .await
        .map_err(|e| e.to_string())?;
    let service = Service::open(env, Arc::new(|line| println!("{line}"))).await?;
    let mut term = signal(SignalKind::terminate()).map_err(|e| e.to_string())?;
    let mut interrupt = signal(SignalKind::interrupt()).map_err(|e| e.to_string())?;
    println!("secrets: listening on {}", socket.display());
    service
        .serve(listener, async move {
            tokio::select! {_ = term.recv()=>{}, _=interrupt.recv()=>{}}
        })
        .await
        .map_err(|e| e.to_string())
}
