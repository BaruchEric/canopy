//! Launcher reads and per-repo settings from the board.
use crate::{
    app::AppState,
    gate::GateCaller,
    routes::{bun_json, config, forge_refusal, repo_of},
};
use axum::{
    Extension,
    extract::State,
    http::{StatusCode, Uri},
    response::Response,
};
use canopy_core::{launcher, store::launch_for};
use serde_json::{Value, json};
use std::sync::Arc;

pub async fn read(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(repo) => repo,
        Err(response) => return *response,
    };
    let action = uri.path().rsplit('/').next().unwrap_or_default();
    if let Some(response) = forge_refusal(&repo, action) {
        return response;
    }
    let result = if action == "pulls" {
        launcher::pulls(&repo.name, &repo.path)
            .await
            .map(|rows| json!(rows))
    } else {
        let settings = match config(&s).await {
            Ok(raw) => launch_for(&raw, &repo.path),
            Err((status, body)) => return bun_json(status, body.0),
        };
        if action == "builds" {
            Ok(Value::Array(
                s.launcher
                    .builds(&s.config_dir, launch_repo(&repo), &settings)
                    .await,
            ))
        } else {
            launcher::releases(&repo.name, &repo.path, &settings)
                .await
                .map(Value::Array)
        }
    };
    reply(result, StatusCode::OK)
}

fn reply(result: Result<Value, launcher::LauncherError>, status: StatusCode) -> Response {
    match result {
        Ok(body) => bun_json(status, body),
        Err(error) => bun_json(
            StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            json!({"error":error.message}),
        ),
    }
}

pub async fn write(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
    body: axum::body::Bytes,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(repo) => repo,
        Err(response) => return *response,
    };
    if let Some(response) = forge_refusal(&repo, "launcher") {
        return response;
    }
    let settings = match crate::runs::json_body(&body) {
        Ok(value) => value,
        Err(response) => return *response,
    };
    match tokio::task::spawn_blocking(move || {
        // Each frame carries the whole map. Publish it in the order saved,
        // including if the requesting browser has disconnected.
        static WRITES: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _turn = WRITES.lock().unwrap_or_else(|e| e.into_inner());
        let launchers = canopy_core::store::set_launch_at(&s.config_dir, &repo.path, &settings)?;
        let _ = s
            .events
            .send(json!({"type":"launchers","launchers":launchers}).to_string());
        Ok::<_, String>(launchers)
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|r| r)
    {
        Ok(launchers) => bun_json(StatusCode::OK, launchers),
        Err(error) => bun_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":error})),
    }
}

fn launch_repo(repo: &canopy_core::types::Repo) -> launcher::LaunchRepo<'_> {
    launcher::LaunchRepo {
        id: &repo.id,
        name: &repo.name,
        path: &repo.path,
        host: repo.host.as_deref(),
    }
}

pub async fn dismiss(State(s): State<Arc<AppState>>, uri: Uri) -> Response {
    s.launcher
        .jobs
        .dismiss(&crate::routes::param(&uri, "id").unwrap_or_default());
    bun_json(StatusCode::OK, json!({"ok":true}))
}

pub async fn stop(State(s): State<Arc<AppState>>, body: axum::body::Bytes) -> Response {
    let body = match crate::runs::json_body(&body) {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let Some(id) = body["id"].as_str() else {
        return bad("missing id");
    };
    reply(s.launcher.jobs.stop(id), StatusCode::OK)
}

fn bad(message: &str) -> Response {
    bun_json(StatusCode::BAD_REQUEST, json!({"error":message}))
}

pub async fn action(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
    body: axum::body::Bytes,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(repo) => repo,
        Err(response) => return *response,
    };
    let action = uri.path().rsplit('/').next().unwrap_or_default();
    if let Some(response) = forge_refusal(&repo, action) {
        return response;
    }
    if action == "build" && canopy_core::scan::is_seed_path(&s.root, &repo.path) {
        return bad("a seed is built by its own stages; the launcher builds it once it ships");
    }
    if matches!(action, "build" | "launch" | "install") && !crate::harnesses::host_openers() {
        return bad(crate::helpers::NO_DESKTOP);
    }
    let body = match crate::runs::json_body(&body) {
        Ok(value) => value,
        Err(response) => return *response,
    };
    // Finish a filesystem or process change even if the browser disconnects.
    let action = action.to_owned();
    tokio::spawn(async move { change(&s, launch_repo(&repo), &action, body).await })
        .await
        .unwrap_or_else(|err| {
            bun_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":err.to_string()}),
            )
        })
}

async fn change(
    s: &AppState,
    repo: launcher::LaunchRepo<'_>,
    action: &str,
    body: Value,
) -> Response {
    let key = body["build"].as_str();
    if matches!(action, "launch" | "halt" | "uninstall") && key.is_none() {
        return bad("missing build");
    }
    let key = key.unwrap_or_default();
    match action {
        "halt" => {
            return bun_json(
                StatusCode::OK,
                json!({"ok":true,"stopped":s.launcher.halt(repo,key)}),
            );
        }
        "uninstall" => {
            return reply(
                s.launcher
                    .remove(&s.config_dir, repo, key)
                    .await
                    .map(|_| json!({"ok":true})),
                StatusCode::OK,
            );
        }
        _ => (),
    }
    let settings = match config(s).await {
        Ok(raw) => launch_for(&raw, repo.path),
        Err((status, body)) => return bun_json(status, body.0),
    };
    if action == "install" {
        let Some(tag) = body["tag"].as_str().filter(|s| !s.is_empty()) else {
            return bad("missing tag");
        };
        let asset = body["asset"].as_str().filter(|s| !s.is_empty());
        return reply(
            s.launcher
                .install(&s.config_dir, repo, tag, asset, &settings)
                .await,
            StatusCode::CREATED,
        );
    }
    if action == "build" {
        use canopy_core::launch::BuildRef;
        let reference = if body["pr"].is_null() {
            BuildRef::Local
        } else if let Some(number) = body["pr"].as_f64().filter(|n| *n > 0. && n.fract() == 0.) {
            BuildRef::Pr { number }
        } else {
            return bad("pr must be a pull request number");
        };
        return reply(
            s.launcher
                .build(&s.config_dir, repo, &reference, &settings)
                .await,
            StatusCode::CREATED,
        );
    }
    reply(
        s.launcher.launch(&s.config_dir, repo, key, &settings).await,
        StatusCode::OK,
    )
}
