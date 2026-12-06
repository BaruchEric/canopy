use canopy_core::version::canopy_dir;
use canopy_server::{ServerOptions, StartError, serve};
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

#[tokio::main]
async fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let options = match parse_args(&argv) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("canopy-server: {error}");
            return ExitCode::from(2);
        }
    };
    match serve(options, |addr, root| {
        eprintln!("canopy-server on http://{addr} for {root}")
    })
    .await
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("canopy-server: {error}");
            if matches!(error, StartError::ConfigDir) {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}
