//! Local map status, map runs and the lifecycle of the vendored Floorplan server.
use canopy_core::exec::{which, which_in};
use canopy_core::pathx::dirname;
use std::path::Path;

use crate::{
    app::AppState,
    gate::GateCaller,
    routes::{bun_json, config, forge_refusal, repo_of},
    runs::{by_whom, caller_of, device_name_of, object_body},
    runstart::{CustomStart, How, RepoStart, start_repo_run_with_spec},
};
use axum::{
    Extension,
    body::Bytes,
    extract::State,
    http::{Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use canopy_core::{
    claudedrive::claude_binary,
    exec::{ExecOptions, ExecResult, exec},
    floorplan::{
        FLOORPLAN_ACTION, FLOORPLAN_FOLDER, FLOORPLAN_VERSION, FloorplanServer, FloorplanStart,
        floorplan_spec, is_update, parse_floorplan_status, parse_server_state,
    },
    flowslock::alive,
    pathx::js_trim,
    runtypes::Env,
    version::canopy_dir,
};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};

pub(crate) fn node(config_dir: &str) -> String {
    resolve_node(
        config_dir,
        std::env::var("PATH").as_deref().ok(),
        &[
            "/opt/homebrew/bin/node",
            "/usr/local/bin/node",
            "/usr/bin/node",
        ],
        || {
            which("bun").or_else(|| {
                let home = std::env::var("HOME").unwrap_or_default();
                which_in(
                    "bun",
                    Some(&format!(
                        "{home}/.bun/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin"
                    )),
                )
            })
        },
    )
}

fn resolve_node(
    config_dir: &str,
    path: Option<&str>,
    places: &[&str],
    bun: impl FnOnce() -> Option<String>,
) -> String {
    if let Some(found) = which_in("node", path).or_else(|| {
        places
            .iter()
            .find(|name| Path::new(name).exists())
            .map(|s| s.to_string())
    }) {
        return found;
    }
    let bin = Path::new(config_dir).join("floorplan/bin");
    let link = bin.join("node");
    if std::fs::symlink_metadata(&link).is_err()
        && let Some(bun) = bun()
        && let Ok(target) = std::fs::canonicalize(bun)
        && std::fs::create_dir_all(&bin).is_ok()
    {
        // symlink fails harmlessly when another concurrent request got here first.
        let _ = std::os::unix::fs::symlink(target, &link);
    }
    link.to_string_lossy().into_owned()
}

pub(crate) fn search_path(node: &str, claude: Option<&str>, base: &str) -> String {
    let node_dir = dirname(node);
    let claude_dir = claude.map(dirname);
    std::iter::once(node_dir.as_str())
        .chain(claude_dir.as_deref())
        .chain(base.split(':'))
        .filter(|dir| !dir.is_empty())
        .collect::<indexmap::IndexSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(":")
}

fn plugin() -> PathBuf {
    Path::new(&canopy_dir()).join("lib/floorplan")
}

fn skill() -> PathBuf {
    plugin().join("skills/floorplan")
}

fn env(node: &str) -> Env {
    vec![
        (
            "PATH".into(),
            search_path(
                node,
                claude_binary().as_deref(),
                &std::env::var("PATH").unwrap_or_default(),
            ),
        ),
        ("FLOORPLAN_AGENT".into(), "claude".into()),
        ("FLOORPLAN_NO_PROMPTS".into(), "1".into()),
    ]
}

async fn script(
    config: &str,
    name: &str,
    args: &[&str],
    root: &str,
    timeout_ms: u64,
) -> ExecResult {
    let node = node(config);
    let opts = ExecOptions {
        cwd: Some(root.into()),
        timeout_ms: Some(timeout_ms),
        env: env(&node),
        base: Some(
            std::env::vars_os()
                .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
                .filter(|(k, _)| k != "FLOORPLAN_UNATTENDED")
                .collect(),
        ),
        ..Default::default()
    };
    let mut argv = vec![
        node,
        skill()
            .join("scripts")
            .join(name)
            .to_string_lossy()
            .into_owned(),
        root.into(),
    ];
    argv.extend(args.iter().map(|s| s.to_string()));
    exec(&argv, &opts).await
}

fn last_line(text: &str) -> Option<&str> {
    js_trim(text)
        .split('\n')
        .next_back()
        .filter(|s| !s.is_empty())
}

async fn read_status(config: &str, root: &str) -> Value {
    let result = script(
        config,
        "status.mjs",
        &["--json", "--unattended"],
        root,
        20000,
    )
    .await;
    if let Ok(raw) = serde_json::from_str(&result.stdout) {
        return parse_floorplan_status(&raw);
    }
    let mut status = parse_floorplan_status(&Value::Null);
    status["error"] = json!(
        last_line(&result.stderr)
            .map(str::to_string)
            .unwrap_or_else(|| format!("status.mjs exited {}", result.code))
    );
    status
}

async fn live_server(root: &str) -> Option<FloorplanServer> {
    let file = Path::new(root)
        .join(FLOORPLAN_FOLDER)
        .join(".cache/server.json");
    let raw = tokio::fs::read(file).await.ok()?;
    let s = parse_server_state(&serde_json::from_slice(&raw).ok()?)?;
    if s.pid.fract() != 0.0 || s.port.fract() != 0.0 || !alive(s.pid as i64) {
        return None;
    }
    let url = format!("http://127.0.0.1:{}/api/status", s.port as u16);
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(2))
        .build()
        .ok()?;
    let response = client
        .get(url)
        .header("x-floorplan-token", &s.token)
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let status: Value = serde_json::from_slice(&response.bytes().await.ok()?).ok()?;
    (status["root"] == root && status["pid"].as_f64() == Some(s.pid)).then_some(s)
}

async fn open(config: &str, root: &str) -> Result<u16, (StatusCode, String)> {
    let dir = Path::new(root).join(FLOORPLAN_FOLDER);
    if !tokio::fs::try_exists(dir.join("index.html"))
        .await
        .unwrap_or(false)
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "there is no map here yet: make it first".into(),
        ));
    }
    for name in ["serve.mjs", "page-safety.mjs"] {
        let (local, vendored) = tokio::join!(
            tokio::fs::read(dir.join(name)),
            tokio::fs::read(skill().join("assets").join(name))
        );
        if !matches!((local,vendored), (Ok(a),Ok(b)) if a==b) {
            return Err((
                StatusCode::BAD_REQUEST,
                format!(
                    "floorplan/{name} is not the one canopy's Floorplan {FLOORPLAN_VERSION} writes, so canopy will not start it; update the map, which writes it again"
                ),
            ));
        }
    }
    let result = script(config, "open.mjs", &["--no-open"], root, 45000).await;
    if result.code != 0 {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            last_line(&result.stderr)
                .or_else(|| last_line(&result.stdout))
                .map(str::to_string)
                .unwrap_or_else(|| format!("open.mjs exited {}", result.code)),
        ));
    }
    live_server(root)
        .await
        .map(|s| s.port as u16)
        .ok_or_else(|| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "the map's server did not answer; its log is floorplan/.cache/server.log".into(),
            )
        })
}

async fn wait_gone(pid: i64, duration: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + duration;
    while alive(pid) {
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    true
}

/// Read the process launch time so escalation still works after the HTTP
/// listener closes, without signalling another process that reused its pid.
async fn process_start(pid: i32) -> Option<String> {
    let command = [
        "ps".into(),
        "-p".into(),
        pid.to_string(),
        "-o".into(),
        "lstart=".into(),
    ];
    let result = exec(
        &command,
        &ExecOptions {
            timeout_ms: Some(2_000),
            ..Default::default()
        },
    )
    .await;
    (result.code == 0 && !result.stdout.trim().is_empty()).then_some(result.stdout)
}

async fn stop(root: &str) -> bool {
    use rustix::process::{Pid, Signal, kill_process};
    let Some(s) = live_server(root).await else {
        return false;
    };
    let Some(pid) = Pid::from_raw(s.pid as i32) else {
        return false;
    };
    let started = process_start(pid.as_raw_pid()).await;
    if kill_process(pid, Signal::TERM).is_ok()
        && !wait_gone(s.pid as i64, Duration::from_secs(3)).await
        && match started {
            Some(started) => process_start(pid.as_raw_pid()).await.as_ref() == Some(&started),
            None => live_server(root).await.is_some_and(|current| current == s),
        }
    {
        let _ = kill_process(pid, Signal::KILL);
        wait_gone(s.pid as i64, Duration::from_secs(1)).await;
    }
    true
}

pub(crate) async fn route(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(repo) => repo,
        Err(response) => return *response,
    };
    if let Some(response) = forge_refusal(&repo, FLOORPLAN_ACTION) {
        return response;
    }
    let error = |status, msg: &str| bun_json(status, json!({"error":msg}));
    if let Some(host) = &repo.host {
        return error(
            StatusCode::BAD_REQUEST,
            &format!(
                "the map is drawn on the checkout's own machine; {} is on {host}",
                repo.name
            ),
        );
    }
    if canopy_core::scan::is_seed_path(&s.root, &repo.path) {
        return error(
            StatusCode::BAD_REQUEST,
            canopy_core::sprout::SEED_AGENT_REFUSAL,
        );
    }
    let live_run = || {
        s.runs
            .runner
            .active_runs_for(&repo.id)
            .into_iter()
            .find(|r| r.action == FLOORPLAN_ACTION)
            .map(|r| r.id)
    };
    let real = tokio::fs::canonicalize(&repo.path)
        .await
        .unwrap_or_else(|_| PathBuf::from(&repo.path));
    let root = real.to_string_lossy();
    if method == Method::GET {
        let run = live_run();
        let (mut info, server) =
            tokio::join!(read_status(&s.config_dir, &root), live_server(&root));
        info["server"] = json!(server.map(|r| json!({"port":r.port as u16})));
        info["run"] = json!(run);
        return bun_json(StatusCode::OK, info);
    }
    if method != Method::POST {
        return error(StatusCode::METHOD_NOT_ALLOWED, "GET or POST");
    }
    let fields = match object_body(&body) {
        Ok(b) => b,
        Err(response) => return *response,
    };
    match fields.get("act").and_then(Value::as_str) {
        Some("open") => {
            return match open(&s.config_dir, &root).await {
                Ok(port) => bun_json(StatusCode::OK, json!({"port":port})),
                Err((code, msg)) => error(code, &msg),
            };
        }
        Some("stop") => return bun_json(StatusCode::OK, json!({"stopped":stop(&root).await})),
        Some("make") => {}
        _ => return error(StatusCode::BAD_REQUEST, "act is make, open or stop"),
    }
    if fields.get("note").is_some_and(|v| !v.is_string()) {
        return error(StatusCode::BAD_REQUEST, "note must be text");
    }
    if live_run().is_some() {
        return error(
            StatusCode::CONFLICT,
            "a map run is going on this repo already",
        );
    }
    let status = read_status(&s.config_dir, &root).await;
    let spec = floorplan_spec(&FloorplanStart {
        root: &root,
        skill_dir: &skill().to_string_lossy(),
        update: is_update(status["state"].as_str().unwrap_or("unknown")),
        developers: fields.get("developers").and_then(Value::as_bool) == Some(true),
    });
    let raw = match config(&s).await {
        Ok(cfg) => cfg,
        Err(error) => return error.into_response(),
    };
    let run = start_repo_run_with_spec(
        &s,
        RepoStart {
            repo: &repo,
            workspace: None,
            action: "ask",
            note: fields.get("note").and_then(Value::as_str).unwrap_or(""),
            raw: &raw,
            on_branch: false,
            pr: false,
            priority: "interactive",
            device: device_name_of(&s, fields.get("client")),
            who: by_whom(&caller_of(&caller)),
            how: How {
                tools: Some(false),
                loadout: Some(canopy_core::coordinator::NO_LOADOUT.into()),
                ..Default::default()
            },
        },
        CustomStart {
            action: FLOORPLAN_ACTION.into(),
            spec,
            extras: canopy_core::runner::StartExtras {
                env: Some(env(&node(&s.config_dir))),
                plugin_dirs: Some(vec![plugin().to_string_lossy().into_owned()]),
                ..Default::default()
            },
            claude_only: Some("the map is drawn by Claude Code".into()),
        },
    )
    .await;
    match run {
        Ok(run) => bun_json(StatusCode::CREATED, json!(run)),
        Err(e) => e.response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn node_shim_is_only_created_when_no_node_can_be_found() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().to_str().unwrap();
        let bun = tmp.path().join("bun-fixture");
        std::fs::write(&bun, "").unwrap();
        let found = resolve_node(config, Some(""), &[bun.to_str().unwrap()], || None);
        assert_eq!(Path::new(&found), bun);
        let link = resolve_node(config, Some(""), &[], || Some(found));
        assert_eq!(
            std::fs::canonicalize(&link).unwrap(),
            std::fs::canonicalize(&bun).unwrap()
        );
        assert_eq!(
            resolve_node(config, Some(""), &[], || panic!("existing shim")),
            link
        );
        assert_eq!(
            search_path(
                "/opt/node/bin/node",
                Some("/opt/agents/bin/claude"),
                "/bin::/opt/node/bin:/bin:/sbin"
            ),
            "/opt/node/bin:/opt/agents/bin:/bin:/sbin"
        );
    }

    /// A two-file shop with one endpoint and a page that calls it, mapped by
    /// canopy's own copy of Floorplan with a hand-written architecture.json
    /// in place of the model's: real scripts, a real server, no claude.
    /// scripts/floorplan-update.ts runs it to try a new vendored copy.
    #[tokio::test]
    async fn a_map_built_by_the_real_scripts_reads_as_one_and_its_server_starts_and_stops() {
        let tmp = tempfile::tempdir().unwrap();
        let root_path = std::fs::canonicalize(tmp.path()).unwrap().join("shop");
        let config_path = std::fs::canonicalize(tmp.path()).unwrap().join("config");
        std::fs::create_dir_all(root_path.join("src/server")).unwrap();
        std::fs::create_dir_all(root_path.join("src/web")).unwrap();
        std::fs::create_dir_all(&config_path).unwrap();
        std::fs::write(
            root_path.join("package.json"),
            "{ \"name\": \"shop\", \"type\": \"module\", \"dependencies\": { \"express\": \"^4\" } }\n",
        )
        .unwrap();
        std::fs::write(
            root_path.join("src/server/index.js"),
            "import express from 'express';\nconst app = express();\napp.get('/api/orders', (req, res) => res.json([]));\napp.listen(3000);\n",
        )
        .unwrap();
        std::fs::write(
            root_path.join("src/web/app.js"),
            "export async function load() { return (await fetch('/api/orders')).json(); }\n",
        )
        .unwrap();
        let root = root_path.to_string_lossy().into_owned();
        let config = config_path.to_string_lossy().into_owned();
        for args in [
            &["init", "-q"][..],
            &["add", "-A"][..],
            &["commit", "-qm", "init"][..],
        ] {
            let mut argv: Vec<String> = [
                "git",
                "-c",
                "user.email=t@example.com",
                "-c",
                "user.name=t",
                "-c",
                "commit.gpgsign=false",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect();
            argv.extend(args.iter().map(|s| s.to_string()));
            let done = exec(
                &argv,
                &ExecOptions {
                    cwd: Some(root.clone()),
                    ..Default::default()
                },
            )
            .await;
            assert_eq!(done.code, 0, "{}", done.stderr);
        }

        assert_eq!(read_status(&config, &root).await["state"], "none");
        assert!(live_server(&root).await.is_none());

        let scanned = script(&config, "scan.mjs", &[], &root, 60_000).await;
        assert_eq!(scanned.code, 0, "{}", scanned.stderr);
        std::fs::write(
            root_path.join(FLOORPLAN_FOLDER).join("architecture.json"),
            json!({
                "project": {"name": "Shop", "summary": "Takes orders."},
                "nodes": [
                    {"id": "server", "label": "Main server", "kind": "service", "summary": "Answers the order list.", "paths": ["src/server/**"]},
                    {"id": "web", "label": "Website", "kind": "ui", "summary": "Shows the orders.", "paths": ["src/web/**"]},
                ],
            })
            .to_string(),
        )
        .unwrap();
        let built = script(&config, "build.mjs", &[], &root, 60_000).await;
        assert_eq!(built.code, 0, "{}", built.stderr);
        let status = read_status(&config, &root).await;
        assert_eq!(status["state"], "map");
        assert_eq!(status["files"], 2);
        assert_eq!(status["nodes"], 2);
        assert_eq!(status["changed"], 0);

        // a serve.mjs that is not canopy's copy's is never started
        let served = root_path.join(FLOORPLAN_FOLDER).join("serve.mjs");
        let bytes = std::fs::read(&served).unwrap();
        let mut edited = bytes.clone();
        edited.extend_from_slice(b"\n// edited\n");
        std::fs::write(&served, &edited).unwrap();
        let refused = open(&config, &root).await.unwrap_err();
        assert!(
            refused.1.contains("not the one canopy's Floorplan"),
            "{}",
            refused.1
        );
        std::fs::write(&served, &bytes).unwrap();

        let port = open(&config, &root).await.unwrap();
        assert!(port >= 4378, "{port}");
        assert_eq!(live_server(&root).await.map(|s| s.port as u16), Some(port));
        // a second open finds the same server
        assert_eq!(open(&config, &root).await.unwrap(), port);
        let mut conn = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        tokio::io::AsyncWriteExt::write_all(
            &mut conn,
            format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
        let mut page = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut conn, &mut page)
            .await
            .unwrap();
        assert!(page.starts_with("HTTP/1.1 200"), "{page}");
        assert!(page.contains("window.FLOORPLAN_SERVER"), "{page}");

        // a stop answers once the server is gone, so the read straight after
        // finds none
        assert!(stop(&root).await);
        assert!(live_server(&root).await.is_none());
        assert!(!stop(&root).await);
    }
}
