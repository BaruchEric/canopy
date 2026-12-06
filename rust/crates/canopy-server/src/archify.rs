//! Archify diagrams (`GET` and normal stored-diagram removal on
//! `/api/repos/archify`).
//!
//! The checkout owns `.archify/`; this module treats its contents as
//! untrusted repository data.  Only plain folder/page names and real files
//! are listed, receipts are read for metadata only, and a page is served as
//! text behind the same sandbox headers as the Bun server.

use axum::{
    Extension,
    body::{Body, Bytes},
    extract::State,
    http::{Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use canopy_core::{
    archify::{
        ARCHIFY_ACTION, ARCHIFY_FOLDER, ARCHIFY_HTML_MAX, ArchifyDiagram, ArchifyStart,
        ArchifyWhere, FinalizeSummary, archify_folder, archify_spec, is_archify_pick, is_page_name,
        is_plain_name, parse_finalize_summary, title_of_page, type_of_folder,
    },
    claudedrive::claude_binary,
    exec::{ExecOptions, exec},
    js::encode_uri_component,
    pathx::{js_trim, locale_cmp},
    runtypes::Env,
    scan::is_seed_path,
    types::now_ms,
    version::canopy_dir,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;
use tokio::io::AsyncReadExt;

use crate::runs::{by_whom, caller_of, device_name_of};
use crate::runstart::{CustomStart, How, RepoStart, start_repo_run_with_spec};
use crate::{
    app::AppState,
    gate::GateCaller,
    routes::{BodyRefusal, bun_json, config, forge_refusal, object_body, param, repo_of},
};

const LIST_MAX: usize = 200;
const HEAD_BYTES: usize = 8 * 1024;
const ARCHIFY_IGNORE: &str = "# canopy's Archify diagrams (FR-071) stay out of git\n*\n";

fn archify_plugin() -> String {
    Path::new(&canopy_dir())
        .join("lib/archify")
        .to_string_lossy()
        .into_owned()
}

fn archify_skill() -> String {
    Path::new(&archify_plugin())
        .join("skills/archify")
        .to_string_lossy()
        .into_owned()
}

/// The node/Claude search order used by the Bun server's `archifyEnv`.
fn archify_env(config_dir: &str) -> Env {
    let node = crate::floorplan::node(config_dir);
    let path = crate::floorplan::search_path(
        &node,
        claude_binary().as_deref(),
        &std::env::var("PATH").unwrap_or_default(),
    );
    vec![
        ("PATH".into(), path),
        ("ARCHIFY_UPDATE_CHECK_DISABLED".into(), "1".into()),
    ]
}

async fn has_origin(root: &Path) -> bool {
    let args = vec![
        "git".to_string(),
        "-C".to_string(),
        root.to_string_lossy().into_owned(),
        "remote".to_string(),
        "get-url".to_string(),
        "origin".to_string(),
    ];
    let result = exec(
        &args,
        &ExecOptions {
            timeout_ms: Some(10_000),
            ..ExecOptions::default()
        },
    )
    .await;
    result.code == 0 && !js_trim(&result.stdout).is_empty()
}

/// Keep the checkout's own `.archify/` choice intact, otherwise write the
/// same folder-local ignore as Bun before the agent can create a diagram.
async fn keep_out_of_git(root: &Path) -> Result<(), String> {
    let dir = root.join(ARCHIFY_FOLDER);
    if let Ok(metadata) = std::fs::symlink_metadata(&dir) {
        if metadata.file_type().is_symlink() {
            return Err(".archify is a link, and canopy will not write through it".into());
        }
        if !metadata.is_dir() {
            return Err(".archify is a file, not a folder".into());
        }
    }
    if tokio::fs::try_exists(dir.join(".gitignore"))
        .await
        .unwrap_or(false)
    {
        return Ok(());
    }
    let args = vec![
        "git".to_string(),
        "-C".to_string(),
        root.to_string_lossy().into_owned(),
        "ls-files".to_string(),
        "--".to_string(),
        ARCHIFY_FOLDER.to_string(),
    ];
    let result = exec(
        &args,
        &ExecOptions {
            timeout_ms: Some(10_000),
            ..ExecOptions::default()
        },
    )
    .await;
    if result.code != 0 || !js_trim(&result.stdout).is_empty() {
        return Ok(());
    }
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|error| error.to_string())?;
    tokio::fs::write(dir.join(".gitignore"), ARCHIFY_IGNORE)
        .await
        .map_err(|error| error.to_string())
}

/// A page selected by a folder's newest finalize receipt or newest HTML.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagramPage {
    pub path: PathBuf,
    pub file: String,
    pub bytes: u64,
}

#[derive(Debug)]
struct Entry {
    name: String,
    path: PathBuf,
    is_file: bool,
    is_dir: bool,
    modified_ms: i64,
    bytes: u64,
}

fn real_root(root: &str) -> PathBuf {
    std::fs::canonicalize(root).unwrap_or_else(|_| PathBuf::from(root))
}

fn modified_ms(metadata: &std::fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .map(|duration| (duration.as_secs_f64() * 1000.0).round() as i64)
        .unwrap_or(0)
}

/// `readdir(..., { withFileTypes: true })`, where failures answer no entries
/// like the Bun helper does.
async fn entries(dir: &Path) -> Vec<Entry> {
    let Ok(mut read) = tokio::fs::read_dir(dir).await else {
        return Vec::new();
    };
    let mut out = Vec::new();
    while let Ok(Some(entry)) = read.next_entry().await {
        let Ok(file_type) = entry.file_type().await else {
            continue;
        };
        let metadata = entry.metadata().await.ok();
        out.push(Entry {
            name: entry.file_name().to_string_lossy().into_owned(),
            path: entry.path(),
            is_file: file_type.is_file(),
            is_dir: file_type.is_dir(),
            modified_ms: metadata.as_ref().map_or(0, modified_ms),
            bytes: metadata.map_or(0, |m| m.len()),
        });
    }
    out
}

async fn tracked_folders(real: &Path) -> std::collections::HashSet<String> {
    let args = vec![
        "git".to_string(),
        "-C".to_string(),
        real.to_string_lossy().into_owned(),
        "ls-files".to_string(),
        "-z".to_string(),
        "--".to_string(),
        ARCHIFY_FOLDER.to_string(),
    ];
    let result = exec(
        &args,
        &ExecOptions {
            timeout_ms: Some(10_000),
            ..ExecOptions::default()
        },
    )
    .await;
    let mut out = std::collections::HashSet::new();
    if result.code != 0 {
        return out;
    }
    for path in result.stdout.split('\0') {
        let mut parts = path.split('/');
        if parts.next() == Some(ARCHIFY_FOLDER)
            && let Some(folder) = parts.next()
            && parts.next().is_some()
        {
            out.insert(folder.to_string());
        }
    }
    out
}

async fn newest_summary(folder: &Path) -> Option<FinalizeSummary> {
    let mut found: Vec<(PathBuf, i64)> = Vec::new();
    for entry in entries(folder).await {
        if entry.is_file && entry.name.ends_with(".finalize-summary.json") {
            found.push((entry.path, entry.modified_ms));
        } else if entry.is_dir
            && entry.name.strip_prefix("review-").is_some_and(|suffix| {
                !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
            })
        {
            for nested in entries(&entry.path).await {
                if nested.is_file && nested.name.ends_with(".finalize-summary.json") {
                    found.push((nested.path, nested.modified_ms));
                }
            }
        }
    }
    found.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    for (path, _) in found {
        let Ok(raw) = tokio::fs::read_to_string(path).await else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if let Some(summary) = parse_finalize_summary(&value) {
            return Some(summary);
        }
    }
    None
}

async fn page_of(folder: &Path) -> Option<(String, u64, i64, Option<FinalizeSummary>)> {
    let mut pages: Vec<Entry> = entries(folder)
        .await
        .into_iter()
        .filter(|entry| entry.is_file && is_page_name(&entry.name))
        .collect();
    pages.sort_by_key(|page| std::cmp::Reverse(page.modified_ms));
    let newest = pages.first()?;
    let summary = newest_summary(folder).await;
    let selected = summary
        .as_ref()
        .and_then(|s| s.file.as_deref())
        .and_then(|file| pages.iter().find(|page| page.name == file))
        .unwrap_or(newest);
    Some((
        selected.name.clone(),
        selected.bytes,
        selected.modified_ms,
        summary,
    ))
}

async fn head_of(path: &Path) -> String {
    let Ok(file) = tokio::fs::File::open(path).await else {
        return String::new();
    };
    let mut bytes = Vec::with_capacity(HEAD_BYTES);
    if file
        .take(HEAD_BYTES as u64)
        .read_to_end(&mut bytes)
        .await
        .is_err()
    {
        return String::new();
    }
    String::from_utf8_lossy(&bytes[..bytes.len().min(HEAD_BYTES)]).into_owned()
}

/// List a checkout's native Archify pages, newest first.
pub async fn list_diagrams(root: &str) -> Vec<ArchifyDiagram> {
    let real = real_root(root);
    let dir = real.join(ARCHIFY_FOLDER);
    if !tokio::fs::symlink_metadata(&dir)
        .await
        .is_ok_and(|metadata| metadata.is_dir())
    {
        return Vec::new();
    }
    let tracked = tracked_folders(&real).await;
    let mut out = Vec::new();
    for entry in entries(&dir).await {
        if !entry.is_dir || !is_plain_name(&entry.name) {
            continue;
        }
        let Some((file, bytes, built_at, summary)) = page_of(&entry.path).await else {
            continue;
        };
        let title = title_of_page(&head_of(&entry.path.join(&file)).await);
        out.push(ArchifyDiagram {
            id: entry.name.clone(),
            file,
            title,
            type_name: summary
                .as_ref()
                .and_then(|s| s.type_name.clone())
                .or_else(|| type_of_folder(&entry.name).map(str::to_string)),
            bytes,
            built_at,
            checks: summary.map(|s| s.checks),
            tracked: tracked.contains(&entry.name).then_some(true),
        });
    }
    out.sort_by(|a, b| {
        b.built_at
            .cmp(&a.built_at)
            .then_with(|| locale_cmp(&a.id, &b.id))
    });
    out.truncate(LIST_MAX);
    out
}

fn folder_of(root: &str, id: &str) -> Result<(PathBuf, PathBuf), String> {
    if !is_plain_name(id) {
        return Err("a diagram is named by its folder under .archify".into());
    }
    let real = real_root(root);
    let top = real.join(ARCHIFY_FOLDER);
    if !std::fs::symlink_metadata(&top).is_ok_and(|metadata| metadata.is_dir()) {
        return Err("there are no diagrams here yet".into());
    }
    let folder = top.join(id);
    if !std::fs::symlink_metadata(&folder).is_ok_and(|metadata| metadata.is_dir()) {
        return Err(format!("there is no diagram {id}"));
    }
    Ok((real, folder))
}

/// Select a page safely inside a diagram folder and enforce the send limit.
pub async fn diagram_page(root: &str, id: &str) -> Result<DiagramPage, String> {
    let (real, folder) = folder_of(root, id)?;
    let Some((file, bytes, _, _)) = page_of(&folder).await else {
        return Err(format!("{id} has no page yet"));
    };
    let path = folder.join(&file);
    let top = real.join(ARCHIFY_FOLDER);
    let inside = std::fs::canonicalize(&top).map_err(|e| e.to_string())?;
    let real_page = std::fs::canonicalize(&path).map_err(|e| e.to_string())?;
    if !real_page.starts_with(&inside) {
        return Err(format!("{id}/{file} leads outside .archify"));
    }
    if bytes > ARCHIFY_HTML_MAX {
        return Err(format!(
            "{id}/{file} is {} MB, past the {} MB canopy sends",
            (bytes as f64 / (1024.0 * 1024.0)).round(),
            ARCHIFY_HTML_MAX / (1024 * 1024)
        ));
    }
    Ok(DiagramPage { path, file, bytes })
}

/// Remove one normal, untracked diagram folder.  The name and the folder are
/// checked before the git refusal, so a caller can never turn this into a
/// path escape or follow a linked directory.
pub async fn remove_diagram(root: &str, id: &str) -> Result<(), String> {
    let (real, folder) = folder_of(root, id)?;
    if tracked_folders(&real).await.contains(id) {
        return Err(format!("the repo tracks .archify/{id}; remove it with git"));
    }
    tokio::fs::remove_dir_all(folder)
        .await
        .map_err(|error| error.to_string())
}

fn live_run(s: &AppState, repo_id: &str) -> Option<String> {
    s.runs
        .runner
        .active_runs_for(repo_id)
        .into_iter()
        .find(|run| run.action == "archify")
        .map(|run| run.id)
}

async fn dispatch(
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
    if let Some(response) = forge_refusal(&repo, "archify") {
        return response;
    }
    if let Some(host) = repo.host.as_deref() {
        return bun_json(
            StatusCode::BAD_REQUEST,
            json!({"error": format!("diagrams are drawn on the checkout's own machine; {} is on {host}", repo.name)}),
        );
    }
    if is_seed_path(&s.root, &repo.path) {
        return bun_json(
            StatusCode::BAD_REQUEST,
            json!({"error": canopy_core::sprout::SEED_AGENT_REFUSAL}),
        );
    }
    if method == Method::POST {
        let fields = match object_body(&body) {
            Ok(fields) => fields,
            Err(BodyRefusal::Malformed) => {
                return bun_json(StatusCode::BAD_REQUEST, json!({"error": "malformed body"}));
            }
            Err(BodyRefusal::Unheld) => return crate::routes::not_ported(method, uri).await,
        };
        if fields.contains_key("note") && fields.get("note").and_then(Value::as_str).is_none() {
            return bun_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "note must be text"}),
            );
        }
        let note = fields.get("note").and_then(Value::as_str).unwrap_or("");
        if fields.get("act").and_then(Value::as_str) == Some("remove") {
            let Some(id) = fields.get("diagram").and_then(Value::as_str) else {
                return bun_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error": "diagram names a folder under .archify"}),
                );
            };
            if live_run(&s, &repo.id).is_some() {
                return bun_json(
                    StatusCode::CONFLICT,
                    json!({"error": "a diagram run is going on this repo; remove it once the run ends"}),
                );
            }
            return match remove_diagram(&repo.path, id).await {
                Ok(()) => bun_json(StatusCode::OK, json!({"removed": id})),
                Err(error) => bun_json(StatusCode::BAD_REQUEST, json!({"error": error})),
            };
        }
        if !matches!(
            fields.get("act").and_then(Value::as_str),
            Some("make" | "revise")
        ) {
            return bun_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "act is make, revise or remove"}),
            );
        }
        if live_run(&s, &repo.id).is_some() {
            return bun_json(
                StatusCode::CONFLICT,
                json!({"error": "a diagram run is going on this repo already"}),
            );
        }
        let raw = match config(&s).await {
            Ok(raw) => raw,
            Err(error) => return error.into_response(),
        };
        let root = real_root(&repo.path);
        let where_ = ArchifyWhere {
            skill_dir: archify_skill(),
            root: root.to_string_lossy().into_owned(),
            folder: String::new(),
            origin: has_origin(&root).await,
        };
        let start = match fields.get("act").and_then(Value::as_str) {
            Some("revise") => {
                let Some(id) = fields.get("diagram").and_then(Value::as_str) else {
                    return bun_json(
                        StatusCode::BAD_REQUEST,
                        json!({"error": "diagram names a folder under .archify"}),
                    );
                };
                if js_trim(note).is_empty() {
                    return bun_json(
                        StatusCode::BAD_REQUEST,
                        json!({"error": "say what to change in the note"}),
                    );
                }
                let page = match diagram_page(&repo.path, id).await {
                    Ok(page) => page,
                    Err(error) => {
                        return bun_json(StatusCode::BAD_REQUEST, json!({"error": error}));
                    }
                };
                ArchifyStart::revision(
                    ArchifyWhere {
                        folder: id.to_string(),
                        ..where_
                    },
                    page.file,
                )
            }
            Some("make") => {
                let type_value = fields
                    .get("type")
                    .filter(|value| !value.is_null())
                    .cloned()
                    .unwrap_or_else(|| Value::String("auto".into()));
                let Some(type_name) = type_value.as_str() else {
                    return bun_json(
                        StatusCode::BAD_REQUEST,
                        json!({"error": "type is auto or one of Archify's diagram types"}),
                    );
                };
                if !is_archify_pick(type_name) {
                    return bun_json(
                        StatusCode::BAD_REQUEST,
                        json!({"error": "type is auto or one of Archify's diagram types"}),
                    );
                }
                ArchifyStart::new(
                    ArchifyWhere {
                        folder: archify_folder(type_name, note, &repo.name, now_ms() as f64),
                        ..where_
                    },
                    type_name,
                )
            }
            _ => unreachable!("make/revise checked above"),
        };
        if let Err(error) = keep_out_of_git(&root).await {
            return bun_json(StatusCode::BAD_REQUEST, json!({"error": error}));
        }
        let started = start_repo_run_with_spec(
            &s,
            RepoStart {
                repo: &repo,
                workspace: None,
                action: "ask",
                note,
                raw: &raw,
                on_branch: false,
                pr: false,
                priority: "interactive",
                device: device_name_of(&s, fields.get("client")),
                who: by_whom(&caller_of(&caller)),
                how: How {
                    tools: Some(false),
                    loadout: Some(canopy_core::coordinator::NO_LOADOUT.into()),
                    ..How::default()
                },
            },
            CustomStart {
                action: ARCHIFY_ACTION.into(),
                spec: archify_spec(&start),
                extras: canopy_core::runner::StartExtras {
                    env: Some(archify_env(&s.config_dir)),
                    plugin_dirs: Some(vec![archify_plugin()]),
                    ..Default::default()
                },
                claude_only: Some("diagrams are drawn by Claude Code".into()),
            },
        )
        .await;
        return match started {
            Ok(run) => bun_json(
                StatusCode::CREATED,
                serde_json::to_value(run).unwrap_or(Value::Null),
            ),
            Err(error) => error.response(),
        };
    }
    if method != Method::GET {
        return bun_json(
            StatusCode::METHOD_NOT_ALLOWED,
            json!({"error": "GET or POST"}),
        );
    }
    if let Some(id) = param(&uri, "diagram") {
        let page = match diagram_page(&repo.path, &id).await {
            Ok(page) => page,
            Err(error) => return bun_json(StatusCode::BAD_REQUEST, json!({"error": error})),
        };
        let Ok(file) = tokio::fs::File::open(&page.path).await else {
            return bun_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": format!("could not read {}", page.file)}),
            );
        };
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
            .header(header::CONTENT_LENGTH, page.bytes)
            .header(
                header::CONTENT_DISPOSITION,
                format!(
                    "inline; filename*=UTF-8''{}",
                    encode_uri_component(&page.file)
                ),
            )
            .header(header::CACHE_CONTROL, "no-store")
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .header(
                header::CONTENT_SECURITY_POLICY,
                "sandbox; default-src 'none'",
            )
            .body(Body::from_stream(tokio_util::io::ReaderStream::new(
                file.take(page.bytes),
            )))
            .expect("valid Archify response headers");
    }
    bun_json(
        StatusCode::OK,
        json!({"diagrams": list_diagrams(&repo.path).await, "run": live_run(&s, &repo.id)}),
    )
}

/// Method-aware route wrapper: Axum's `get` includes HEAD, while Bun's
/// archify dispatcher answers HEAD and other non-POST methods with 405.
pub async fn route(
    state: State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> Response {
    dispatch(state, caller, method, uri, body).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Setup, about};
    use crate::gated::Gates;
    use crate::people::People;
    use canopy_core::driver::{DriveExit, DriverCaps, RunCtx, RunDriver};
    use canopy_core::exec::exec;
    use canopy_core::runtypes::RunResult;
    use canopy_core::store::CanopyConfig;
    use std::sync::Mutex;
    use tempfile::tempdir;

    #[derive(Default)]
    struct Holding {
        ctx: Mutex<Option<Arc<RunCtx>>>,
    }

    impl Holding {
        fn finish(&self) {
            if let Some(ctx) = self.ctx.lock().unwrap().clone() {
                ctx.result(
                    RunResult {
                        text: "fixture done".into(),
                        duration_ms: 1.0,
                        turns: 1.0,
                        cost_usd: Some(0.0),
                        ..Default::default()
                    },
                    None,
                );
                ctx.exited(DriveExit {
                    code: Some(0),
                    ..Default::default()
                });
            }
        }
    }

    impl RunDriver for Holding {
        fn harness(&self) -> &'static str {
            "claude"
        }
        fn label(&self) -> &'static str {
            "Archify fixture"
        }
        fn caps(&self) -> DriverCaps {
            DriverCaps::default()
        }
        fn check(&self) -> Option<String> {
            None
        }
        fn start(&self, ctx: Arc<RunCtx>, _message: String) {
            *self.ctx.lock().unwrap() = Some(ctx);
        }
        fn say(&self, _text: String) {}
        fn stop(&self) {
            self.finish();
        }
    }

    struct Fixture {
        state: Arc<AppState>,
        root: tempfile::TempDir,
        driver: Arc<Holding>,
    }

    async fn fixture() -> Fixture {
        let root = tempdir().unwrap();
        let repo = root.path().join("app");
        tokio::fs::create_dir_all(&repo).await.unwrap();
        git(&repo, &["init", "-q", "-b", "main"]).await;
        git(
            &repo,
            &[
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.test",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "fixture",
            ],
        )
        .await;
        let config = root.path().join("config");
        tokio::fs::create_dir_all(&config).await.unwrap();
        let config_path = config.to_string_lossy().into_owned();
        let root_path = root.path().to_string_lossy().into_owned();
        let state = Arc::new(
            AppState::start(Setup {
                root: root_path,
                config_dir: config_path.clone(),
                about: about("/r"),
                config: Box::new(|| Ok(CanopyConfig::default())),
                harnesses: Box::new(|| vec!["claude"]),
                people: Arc::new(People::new(&config_path)),
                gates: Gates {
                    tmux: false,
                    chan: false,
                    voice: false,
                    evaluator: false,
                },
            })
            .await
            .unwrap(),
        );
        let driver = Arc::new(Holding::default());
        let made = driver.clone();
        *state.runs.driver.lock().unwrap() = Some(Arc::new(move |_h| made.clone()));
        *state.runs.kit.lock().unwrap() = root
            .path()
            .join("no-kit.json")
            .to_string_lossy()
            .into_owned();
        let _ = state.me.set(Arc::downgrade(&state));
        Fixture {
            state,
            root,
            driver,
        }
    }

    async fn body(response: Response) -> Value {
        let bytes = axum::body::to_bytes(response.into_body(), 256 * 1024)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    }

    async fn post(f: &Fixture, payload: Value) -> (StatusCode, Value) {
        post_id(f, "app", payload).await
    }

    async fn post_id(f: &Fixture, id: &str, payload: Value) -> (StatusCode, Value) {
        let uri: Uri = format!("/api/repos/archify?id={id}").parse().unwrap();
        let response = dispatch(
            State(f.state.clone()),
            None,
            Method::POST,
            uri,
            Bytes::from(payload.to_string()),
        )
        .await;
        let status = response.status();
        (status, body(response).await)
    }

    async fn get(f: &Fixture) -> (StatusCode, Value) {
        let uri: Uri = "/api/repos/archify?id=app".parse().unwrap();
        let response = dispatch(State(f.state.clone()), None, Method::GET, uri, Bytes::new()).await;
        let status = response.status();
        (status, body(response).await)
    }

    async fn git(root: &Path, args: &[&str]) {
        let mut command = vec![
            "git".to_string(),
            "-C".into(),
            root.to_string_lossy().into_owned(),
        ];
        command.extend(args.iter().map(|arg| (*arg).to_string()));
        let result = exec(&command, &ExecOptions::default()).await;
        assert_eq!(result.code, 0, "{}", result.stderr);
    }

    #[tokio::test]
    async fn list_and_page_use_scratch_archify_files_and_git_tracking() {
        let root = tempdir().unwrap();
        git(root.path(), &["init", "-q"]).await;
        git(root.path(), &["config", "user.email", "test@example.com"]).await;
        git(root.path(), &["config", "user.name", "test"]).await;
        let tracked = root.path().join(ARCHIFY_FOLDER).join("architecture-app-1");
        tokio::fs::create_dir_all(&tracked).await.unwrap();
        tokio::fs::write(
            tracked.join("app.html"),
            "<!doctype html><title>App &amp; API</title><script>bad()</script>",
        )
        .await
        .unwrap();
        tokio::fs::write(
            tracked.join("app.finalize-summary.json"),
            r#"{"command":"finalize","status":"pass","type":"architecture","artifact":{"path":"app.html"}}"#,
        )
        .await
        .unwrap();
        let empty = root.path().join(ARCHIFY_FOLDER).join("workflow-empty-1");
        tokio::fs::create_dir_all(&empty).await.unwrap();
        git(root.path(), &["add", ".archify/architecture-app-1"]).await;
        git(root.path(), &["commit", "-qm", "diagram"]).await;

        let list = list_diagrams(root.path().to_str().unwrap()).await;
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "architecture-app-1");
        assert_eq!(list[0].file, "app.html");
        assert_eq!(list[0].title.as_deref(), Some("App & API"));
        assert_eq!(list[0].type_name.as_deref(), Some("architecture"));
        assert_eq!(list[0].checks.as_deref(), Some("pass"));
        assert_eq!(list[0].tracked, Some(true));

        let page = diagram_page(root.path().to_str().unwrap(), "architecture-app-1")
            .await
            .unwrap();
        assert_eq!(page.file, "app.html");
        assert_eq!(page.bytes, 65);
        assert!(
            diagram_page(root.path().to_str().unwrap(), "../etc")
                .await
                .is_err()
        );
        assert!(
            diagram_page(root.path().to_str().unwrap(), "workflow-empty-1")
                .await
                .unwrap_err()
                .contains("has no page")
        );

        let removable = root.path().join(ARCHIFY_FOLDER).join("diagram-remove-1");
        tokio::fs::create_dir_all(&removable).await.unwrap();
        tokio::fs::write(removable.join("remove.html"), "<title>remove</title>")
            .await
            .unwrap();
        remove_diagram(root.path().to_str().unwrap(), "diagram-remove-1")
            .await
            .unwrap();
        assert!(!removable.exists());
        let tracked_error = remove_diagram(root.path().to_str().unwrap(), "architecture-app-1")
            .await
            .unwrap_err();
        assert!(tracked_error.contains("remove it with git"));
    }

    #[tokio::test]
    async fn make_uses_custom_runner_and_refuses_a_second_live_diagram() {
        let fixture = fixture().await;
        let (status, refusal) = post_id(&fixture, "missing", json!({"act": "make"})).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(refusal["error"], "unknown repo: missing");
        {
            let mut result = fixture.state.result.write().await;
            let repo = result
                .repos
                .iter_mut()
                .find(|repo| repo.id == "app")
                .unwrap();
            repo.forge = Some(json!({}));
        }
        let (status, refusal) = post(&fixture, json!({"act": "make"})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(refusal["error"].as_str().unwrap().contains("forge"));
        {
            let mut result = fixture.state.result.write().await;
            let repo = result
                .repos
                .iter_mut()
                .find(|repo| repo.id == "app")
                .unwrap();
            repo.forge = None;
            repo.host = Some("builder".into());
        }
        let (status, refusal) = post(&fixture, json!({"act": "make"})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(refusal["error"].as_str().unwrap().contains("own machine"));
        fixture
            .state
            .result
            .write()
            .await
            .repos
            .iter_mut()
            .find(|repo| repo.id == "app")
            .unwrap()
            .host = None;
        let (status, started) = post(
            &fixture,
            json!({"act": "make", "type": "architecture", "note": "the app"}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{started}");
        let run_id = started["id"].as_str().unwrap();
        assert_eq!(started["action"], ARCHIFY_ACTION);
        assert_eq!(
            fixture.state.runs.runner.get(run_id).unwrap().action,
            ARCHIFY_ACTION
        );
        let ctx = fixture.driver.ctx.lock().unwrap().clone().unwrap();
        let plugin = archify_plugin();
        assert_eq!(
            ctx.spec.plugin_dirs.as_deref(),
            Some(std::slice::from_ref(&plugin))
        );
        assert!(
            ctx.env
                .iter()
                .any(|(key, value)| key == "ARCHIFY_UPDATE_CHECK_DISABLED" && value == "1")
        );
        assert_eq!(
            tokio::fs::read_to_string(fixture.root.path().join("app/.archify/.gitignore"))
                .await
                .unwrap(),
            ARCHIFY_IGNORE
        );

        let (status, refusal) = post(&fixture, json!({"act": "make"})).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            refusal["error"],
            "a diagram run is going on this repo already"
        );
        let (status, listed) = get(&fixture).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(listed["run"], run_id);

        fixture.driver.finish();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let run_path = std::path::Path::new(&fixture.state.runs.dir)
            .join(run_id)
            .join("run.json");
        while fixture
            .state
            .runs
            .runner
            .active_runs_for("app")
            .iter()
            .any(|run| run.id == run_id)
            || !run_path.exists()
        {
            assert!(std::time::Instant::now() < deadline, "run did not settle");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(run_path.exists(), "the fixture run was not persisted");
    }

    #[tokio::test]
    async fn revise_requires_a_contained_page_and_reuses_durable_history() {
        let fixture = fixture().await;
        let folder = fixture.root.path().join("app/.archify/architecture-app-1");
        tokio::fs::create_dir_all(&folder).await.unwrap();
        tokio::fs::write(folder.join("app.html"), "<title>App</title>")
            .await
            .unwrap();
        let (status, started) = post(
            &fixture,
            json!({
                "act": "revise",
                "diagram": "architecture-app-1",
                "note": "show the API"
            }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{started}");
        let run_id = started["id"].as_str().unwrap().to_string();
        assert_eq!(started["action"], ARCHIFY_ACTION);
        fixture.driver.finish();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while fixture
            .state
            .runs
            .runner
            .active_runs_for("app")
            .iter()
            .any(|run| run.id == run_id)
        {
            assert!(std::time::Instant::now() < deadline, "run did not settle");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }

        let outside = fixture.root.path().join("outside.html");
        tokio::fs::write(&outside, "<title>outside</title>")
            .await
            .unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, folder.join("linked.html")).unwrap();
        let (status, refusal) = post(
            &fixture,
            json!({"act": "revise", "diagram": "../outside", "note": "x"}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(refusal["error"].as_str().unwrap().contains("folder"));

        let (status, refusal) = post(
            &fixture,
            json!({"act": "revise", "diagram": "architecture-app-1", "note": "  "}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(refusal["error"], "say what to change in the note");

        assert!(
            diagram_page(
                fixture.root.path().join("app").to_str().unwrap(),
                "architecture-app-1"
            )
            .await
            .is_ok()
        );
    }
}
