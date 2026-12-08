use canopy_core::version::canopy_dir;
use canopy_server::{ServerOptions, has_config_dir, serve};
use std::process::ExitCode;

fn parse_args(argv: &[String]) -> Result<ServerOptions, String> {
    let mut a = ServerOptions {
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

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let options = match parse_args(&argv) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("canopy-server: {error}");
            return ExitCode::from(2);
        }
    };
    // the parity tool never writes the shared state; `canopy ui` serves that
    if !has_config_dir() {
        eprintln!(
            "canopy-server: set CANOPY_CONFIG_DIR to a folder of its own; `canopy ui` serves ~/.config/canopy"
        );
        return ExitCode::from(2);
    }
    // the secrets leave the env before any thread starts (`startenv.rs`)
    canopy_core::startenv::scrub();
    match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime.block_on(start(options)),
        Err(e) => {
            eprintln!("canopy-server: cannot start the async runtime: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn start(options: ServerOptions) -> ExitCode {
    match serve(options, |addr, root| {
        eprintln!("canopy-server on http://{addr} for {root}")
    })
    .await
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("canopy-server: {error}");
            ExitCode::FAILURE
        }
    }
}
