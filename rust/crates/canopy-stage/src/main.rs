//! The stage-runner entry point used for serving, socket health and child chores.
use canopy_core::runtypes::Env;
use canopy_core::stageclient::StageClient;
use canopy_core::stagewire::{pass_env_names, proxy_env};
use canopy_stage::entry::{own_pid_namespace, root_identity, socket_modes};
use canopy_stage::runner::{DropIdentity, RunnerOptions, stage_chores, start_stage_runner};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn var(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}

async fn run() -> Result<ExitCode, String> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let env: Env = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    let root_user = rustix::process::getuid().is_root();
    if let Some(pos) = args.iter().position(|s| s == "--stage-chores") {
        if root_user {
            return Err(
                "canopy-stage-runner: --stage-chores runs as the stage user, never as root".into(),
            );
        }
        let seeds: Vec<String> = args
            .get(pos + 1)
            .and_then(|s| s.to_str())
            .and_then(|s| serde_json::from_str(s).ok())
            .ok_or("canopy-stage-runner: --stage-chores takes the seed roots as a JSON list")?;
        let refused = stage_chores(&env, &seeds).await;
        println!("{}", serde_json::json!({"refused":refused}));
        return Ok(ExitCode::SUCCESS);
    }

    let socket = var("CANOPY_STAGE_SOCKET");
    let root = var("CANOPY_STAGE_ROOT");
    if socket.is_empty() || root.is_empty() {
        return Err("canopy-stage-runner needs CANOPY_STAGE_SOCKET and CANOPY_STAGE_ROOT".into());
    }
    let pass = pass_env_names(Some(&var("CANOPY_STAGE_PASS_ENV")))
        .map_err(|e| format!("canopy-stage-runner: {e}"))?;
    let proxy = proxy_env(Some(&var("CANOPY_STAGE_PROXY")))
        .map_err(|e| format!("canopy-stage-runner: {e}"))?;
    if args.iter().any(|arg| arg == "--health") {
        return Ok(
            if StageClient::new(socket).hello(Some(2000)).await.is_some() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            },
        );
    }

    let sweep = cfg!(target_os = "linux")
        && own_pid_namespace(
            &std::fs::read_to_string("/proc/self/status").unwrap_or_default(),
            std::process::id(),
            &std::fs::read_to_string("/proc/1/comm").unwrap_or_default(),
        );
    let sock_dir = Path::new(&socket)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let ids = if root_user {
        Some(
            root_identity(
                &var("CANOPY_STAGE_UID"),
                &var("CANOPY_STAGE_GID"),
                &var("CANOPY_STAGE_CALLER_GID"),
            )
            .map_err(|e| format!("canopy-stage-runner: {e}"))?,
        )
    } else {
        None
    };
    let login = var("NODE_ENV") != "test";
    let mut options = RunnerOptions::new(socket.clone(), root.clone(), env);
    options.sweep_orphans = sweep;
    options.login_probe = login;
    if let Some(ids) = &ids {
        use rustix::fs::{Access, access};
        let setpriv = [
            "/usr/bin/setpriv",
            "/bin/setpriv",
            "/usr/sbin/setpriv",
            "/sbin/setpriv",
        ]
        .into_iter()
        .find(|p| access(*p, Access::EXEC_OK).is_ok() && Path::new(p).is_file())
        .ok_or(
            "canopy-stage-runner: setpriv is not installed, so the runner cannot drop its children",
        )?;
        options.identity = Some(DropIdentity {
            uid: ids.uid,
            gid: ids.gid,
            setpriv: PathBuf::from(setpriv),
        });
        socket_modes(sock_dir, None, ids.caller_gid).map_err(|e| e.to_string())?;
    }
    let runner = start_stage_runner(options).await?;
    if let Some(ids) = &ids
        && let Err(err) = socket_modes(sock_dir, Some(Path::new(&socket)), ids.caller_gid)
    {
        runner.stop().await;
        return Err(err.to_string());
    }
    println!("canopy-stage-runner on {socket}, seeds under {root}");
    if !pass.is_empty() {
        println!("children also get {} from canopy", pass.join(" and "));
    }
    if let Some((_, url)) = proxy.iter().find(|(name, _)| name == "HTTPS_PROXY") {
        println!("children reach the internet through {url}");
    }
    if let Some(ids) = ids {
        println!(
            "stages run as {}:{} with no groups; the socket is for group {} alone",
            ids.uid, ids.gid, ids.caller_gid
        );
    }
    println!(
        "{}",
        if sweep {
            "orphans are swept at each run's end and every 30 s"
        } else {
            "no pid namespace of its own: orphans are not swept"
        }
    );
    if login {
        println!(
            "the claude login is checked with one claude -p turn, at most once a day while it stays the same"
        );
    }
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|e| e.to_string())?;
    tokio::select! { _ = terminate.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
    runner.stop().await;
    Ok(ExitCode::SUCCESS)
}
