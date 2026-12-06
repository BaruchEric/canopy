//! Start the board in the foreground, as `canopy ui` does in cli/index.ts.
use crate::{flag, opt, render};
use canopy_core::{
    exec::{ExecOptions, exec},
    js::{number_of, number_string},
    pathx::resolve,
    store::{DEFAULT_PORT, load_config_value},
    version::{canopy_dir, read_build, version_line},
};
use canopy_server::{ServerOptions, StartError};

fn listen_port(port: f64) -> Result<u16, String> {
    let requirement = if !port.is_finite() || port.fract() != 0.0 {
        "an integer"
    } else if !(0.0..=65535.0).contains(&port) {
        ">= 0 and <= 65535"
    } else {
        return Ok(port as u16);
    };
    Err(format!(
        "The value of \"options.port\" is out of range. It must be {requirement}. Received {}",
        number_string(port)
    ))
}

fn port_in_use(dir: &str, port: u16, privileged: bool) -> String {
    let problem = if privileged {
        format!("port {port} needs root — ports below 1024 are privileged.")
    } else {
        format!(
            "port {port} is already in use.\n  something is listening there — it may be a canopy you already started:\n    http://127.0.0.1:{port}"
        )
    };
    let another = if privileged {
        DEFAULT_PORT
    } else {
        i64::from(port) + 10
    };
    format!("{problem}\n  pick another port:\n    canopy ui {dir} --port {another}")
}

pub async fn command(
    mut args: Vec<String>,
    original: &[String],
) -> Result<std::process::ExitCode, String> {
    let no_open = flag(&mut args, "--no-open");
    let port = opt(&mut args, "--port");
    if let Some(word) = &port
        && (word.is_empty() || !word.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(format!("invalid --port: {word}"));
    }
    let config = load_config_value().map_err(|e| e.to_string())?;
    let port = port
        .as_deref()
        .map(number_of)
        .or_else(|| config["port"].as_f64())
        .unwrap_or(DEFAULT_PORT as f64);
    // The shared listener still runs Bun until launchd and compose switch.
    if port == DEFAULT_PORT as f64 {
        return Ok(crate::delegate(original));
    }
    let dir = args.first().map_or(".", String::as_str);
    let root = resolve(dir);
    let options = ServerOptions {
        port: listen_port(port)?,
        host: std::env::var("CANOPY_BIND")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "127.0.0.1".into()),
        web: format!("{}/dist/web", canopy_dir()),
        root: root.clone(),
    };
    canopy_server::serve(options, |addr, _| {
        let url = format!("http://127.0.0.1:{}", addr.port());
        let paint = render::Paint {
            color: render::use_color(),
        };
        let build = version_line(&read_build(&canopy_dir()));
        println!(
            "{} {} {} {}",
            paint.moss("canopy"),
            paint.dim("→"),
            paint.sky(&url),
            paint.dim(&format!("(root: {root}, {build})"))
        );
        if !no_open {
            tokio::spawn(async move { exec(&["open", &url], &ExecOptions::default()).await });
        }
    })
    .await
    .map_err(|err| match err {
        StartError::Bind { port, cause }
            if cause.kind() == std::io::ErrorKind::AddrInUse
                || (cause.kind() == std::io::ErrorKind::PermissionDenied && port < 1024) =>
        {
            port_in_use(
                dir,
                port,
                port < 1024 && !rustix::process::getuid().is_root(),
            )
        }
        other => other.to_string(),
    })?;
    Ok(std::process::ExitCode::SUCCESS)
}
