//! Architecture Diagnosis (`GET` and `POST /api/repos/diagnosis`).
//!
//! Diagnosis is deliberately not a runner action. It invokes canopy's
//! vendored Archify Code Analysis locally, in the background, and keeps only
//! the state needed to report progress and the last failure. Checkout data is
//! untrusted: links are not followed for metadata or writes, and the page
//! must resolve below `.archify` before it is served as sandboxed text.

use axum::{
    Extension,
    body::{Body, Bytes},
    extract::State,
    http::{Method, StatusCode, Uri, header},
    response::Response,
};
use canopy_core::{
    archify::ARCHIFY_FOLDER,
    claudedrive::claude_binary,
    diagnosis::{
        DIAGNOSIS_LANGUAGES, DIAGNOSIS_PAGE, DIAGNOSIS_PATH, diagnosis_args as core_diagnosis_args,
        diagnosis_config as core_diagnosis_config, ignored_globs as core_ignored_globs,
        is_diagnosis_pick, parse_diagnosis_settings, parse_overview,
        parse_receipt as core_parse_receipt,
    },
    exec::{ExecOptions, exec},
    js::encode_uri_component,
    pathx::js_trim,
    scan::is_seed_path,
    version::canopy_dir,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::io::AsyncReadExt;

use crate::{
    app::AppState,
    floorplan,
    gate::GateCaller,
    routes::{BodyRefusal, bun_json, forge_refusal, object_body, param, repo_of},
};

const DIAGNOSIS_RUN_FOLDER: &str = "analysis";
const DIAGNOSIS_OVERVIEW: &str = "overview.json";
const DIAGNOSIS_CONFIG: &str = "canopy-config.json";
const DIAGNOSIS_SETTINGS: &str = ".canopy/diagnosis.json";
const DIAGNOSIS_HTML_MAX: u64 = 64 * 1024 * 1024;
const JSON_MAX: u64 = 16 * 1024 * 1024;
const RUN_MS: u64 = 15 * 60 * 1000;
const DIAGNOSIS_IGNORE: &str = "# canopy's Architecture Diagnosis (FR-075) stays out of git\n*\n";
const ARCHIFY_IGNORE: &str = "# canopy's Archify diagrams (FR-071) stay out of git\n*\n";

#[derive(Debug, Clone)]
pub struct DiagnosisError {
    pub message: String,
    pub busy: bool,
}

impl DiagnosisError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            busy: false,
        }
    }

    fn busy(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            busy: true,
        }
    }
}

#[derive(Default)]
struct DiagnosisState {
    live: HashMap<String, Live>,
    failures: HashMap<String, String>,
}

struct Live {
    since: i64,
}

fn state() -> &'static Mutex<DiagnosisState> {
    static STATE: OnceLock<Mutex<DiagnosisState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(DiagnosisState::default()))
}

fn locked_state() -> std::sync::MutexGuard<'static, DiagnosisState> {
    state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

fn real_root(root: &str) -> PathBuf {
    std::fs::canonicalize(root).unwrap_or_else(|_| PathBuf::from(root))
}

fn plain_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

fn plain_file(path: &Path) -> Option<std::fs::Metadata> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    metadata.is_file().then_some(metadata)
}

fn modified_ms(metadata: &std::fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .map(|duration| (duration.as_secs_f64() * 1000.0).round() as i64)
        .unwrap_or(0)
}

fn read_json(path: &Path) -> Option<Value> {
    let metadata = plain_file(path)?;
    if metadata.len() > JSON_MAX {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn diagnosis_settings(root: &Path) -> Value {
    let raw = read_json(&root.join(DIAGNOSIS_SETTINGS));
    parse_diagnosis_settings(raw.as_ref())
}

fn ignored_globs(paths: impl IntoIterator<Item = String>) -> Vec<String> {
    let paths = paths.into_iter().collect::<Vec<_>>();
    core_ignored_globs(&paths)
}

async fn is_tracked(root: &Path) -> bool {
    let args = vec![
        "git".to_string(),
        "-C".into(),
        root.to_string_lossy().into_owned(),
        "ls-files".into(),
        "--".into(),
        DIAGNOSIS_PATH.into(),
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

async fn ignored_in(root: &Path) -> Vec<String> {
    let args = vec![
        "git".to_string(),
        "-C".into(),
        root.to_string_lossy().into_owned(),
        "ls-files".into(),
        "--others".into(),
        "--ignored".into(),
        "--exclude-standard".into(),
        "--directory".into(),
        "-z".into(),
    ];
    let result = exec(
        &args,
        &ExecOptions {
            timeout_ms: Some(30_000),
            ..ExecOptions::default()
        },
    )
    .await;
    if result.code != 0 {
        return Vec::new();
    }
    ignored_globs(result.stdout.split('\0').map(str::to_string))
}

async fn keep_out_of_git(root: &Path) -> Result<(), DiagnosisError> {
    let dir = root.join(ARCHIFY_FOLDER);
    if let Ok(metadata) = std::fs::symlink_metadata(&dir) {
        if metadata.file_type().is_symlink() {
            return Err(DiagnosisError::new(
                ".archify is a link, and canopy will not write through it",
            ));
        }
        if !metadata.is_dir() {
            return Err(DiagnosisError::new(".archify is a file, not a folder"));
        }
    }
    let ignore = dir.join(".gitignore");
    if std::fs::symlink_metadata(&ignore).is_ok() {
        return Ok(());
    }
    let args = vec![
        "git".to_string(),
        "-C".into(),
        root.to_string_lossy().into_owned(),
        "ls-files".into(),
        "--".into(),
        ARCHIFY_FOLDER.into(),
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
    std::fs::create_dir_all(&dir).map_err(|error| DiagnosisError::new(error.to_string()))?;
    std::fs::write(ignore, ARCHIFY_IGNORE).map_err(|error| DiagnosisError::new(error.to_string()))
}

fn remove_any(path: &Path) -> Result<(), std::io::Error> {
    let metadata = std::fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        std::fs::remove_file(path)
    } else {
        std::fs::remove_dir_all(path)
    }
}

async fn ready_folder(root: &Path) -> Result<PathBuf, DiagnosisError> {
    keep_out_of_git(root).await?;
    let out = root.join(DIAGNOSIS_PATH);
    if let Some(metadata) = std::fs::symlink_metadata(&out).ok()
        && (!metadata.is_dir() || metadata.file_type().is_symlink())
    {
        return Err(DiagnosisError::new(format!(
            "{DIAGNOSIS_PATH} is a link or a file, and canopy will not write through it"
        )));
    }
    std::fs::create_dir_all(&out).map_err(|error| DiagnosisError::new(error.to_string()))?;
    let ignore = out.join(".gitignore");
    if std::fs::symlink_metadata(&ignore).is_err() {
        std::fs::write(ignore, DIAGNOSIS_IGNORE)
            .map_err(|error| DiagnosisError::new(error.to_string()))?;
    }
    let Ok(entries) = std::fs::read_dir(&out) else {
        return Ok(out);
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(&format!("{DIAGNOSIS_RUN_FOLDER}.next-")) {
            let _ = remove_any(&entry.path());
        }
    }
    let run = out.join(DIAGNOSIS_RUN_FOLDER);
    if let Some(metadata) = std::fs::symlink_metadata(&run).ok()
        && (!metadata.is_dir() || metadata.file_type().is_symlink())
    {
        return Err(DiagnosisError::new(format!(
            "{DIAGNOSIS_PATH}/{DIAGNOSIS_RUN_FOLDER} is a link or a file, and canopy will not write through it"
        )));
    }
    Ok(out)
}

fn page_of(root: &Path) -> Option<(PathBuf, u64, i64)> {
    let archify = root.join(ARCHIFY_FOLDER);
    let diagnosis = root.join(DIAGNOSIS_PATH);
    let analysis = diagnosis.join(DIAGNOSIS_RUN_FOLDER);
    if !plain_dir(&archify) || !plain_dir(&diagnosis) || !plain_dir(&analysis) {
        return None;
    }
    let page = analysis.join(DIAGNOSIS_PAGE);
    let metadata = plain_file(&page)?;
    let real_archify = std::fs::canonicalize(&archify).ok()?;
    let real_page = std::fs::canonicalize(&page).ok()?;
    if !real_page.starts_with(real_archify) {
        return None;
    }
    Some((page, metadata.len(), modified_ms(&metadata)))
}

pub async fn diagnosis_info(root: &str) -> Value {
    let real = real_root(root);
    let page = page_of(&real);
    let facts = page.as_ref().and_then(|_| {
        let overview = read_json(
            &real
                .join(DIAGNOSIS_PATH)
                .join(DIAGNOSIS_RUN_FOLDER)
                .join(DIAGNOSIS_OVERVIEW),
        );
        parse_overview(overview.as_ref())
    });
    let tracked = page.is_some() && is_tracked(&real).await;
    let key = real.to_string_lossy().into_owned();
    let (running, failed) = {
        let state = locked_state();
        (
            state.live.get(&key).map(|live| live.since),
            state.failures.get(&key).cloned(),
        )
    };
    let report = page
        .as_ref()
        .map(|(_, bytes, built_at)| json!({ "builtAt": built_at, "bytes": bytes, "facts": facts }));
    let mut info = json!({
        "report": report, "running": running, "failed": failed,
        "settings": diagnosis_settings(&real),
    });
    if tracked && page.is_some() {
        info["tracked"] = Value::Bool(true);
    }
    info
}

pub fn diagnosis_page(root: &str) -> Result<(PathBuf, u64), DiagnosisError> {
    let real = real_root(root);
    let Some((path, bytes, _)) = page_of(&real) else {
        return Err(DiagnosisError::new("there is no diagnosis here yet"));
    };
    if bytes > DIAGNOSIS_HTML_MAX {
        return Err(DiagnosisError::new(format!(
            "the page is {} MB, past the {} MB canopy sends; leave folders out with \"exclude\" in {DIAGNOSIS_SETTINGS} and analyze again",
            (bytes as f64 / (1024.0 * 1024.0)).round(),
            DIAGNOSIS_HTML_MAX / (1024 * 1024)
        )));
    }
    Ok((path, bytes))
}

fn analysis_env(node: &str) -> Vec<(String, String)> {
    let claude = claude_binary();
    vec![
        (
            "PATH".into(),
            floorplan::search_path(
                node,
                claude.as_deref(),
                &std::env::var("PATH").unwrap_or_default(),
            ),
        ),
        ("ARCHIFY_UPDATE_CHECK_DISABLED".into(), "1".into()),
    ]
}

fn diagnosis_config(defaults: Option<Value>, ignored: Vec<String>, settings: &Value) -> Value {
    core_diagnosis_config(defaults.as_ref(), &ignored, settings)
}

fn diagnosis_args(root: &Path, out: &Path, config: &Path, language: Option<&str>) -> Vec<String> {
    let cli = Path::new(&canopy_dir()).join("lib/archify/skills/archify/bin/archify.mjs");
    core_diagnosis_args(
        &cli.to_string_lossy(),
        &root.to_string_lossy(),
        &out.to_string_lossy(),
        &config.to_string_lossy(),
        language,
    )
}

fn parse_receipt(stdout: &str, code: i32) -> Result<(), DiagnosisError> {
    core_parse_receipt(stdout, code).map_err(DiagnosisError::new)
}

async fn analyze(root: &Path, pick: &str, config_dir: &str) -> Result<(), DiagnosisError> {
    let out = ready_folder(root).await?;
    let settings = diagnosis_settings(root);
    let config = out.join(DIAGNOSIS_CONFIG);
    let defaults = read_json(
        &Path::new(&canopy_dir())
            .join("lib/archify/skills/archify/modules/code-analysis/config/defaults.json"),
    );
    let value = diagnosis_config(defaults, ignored_in(root).await, &settings);
    let pretty = serde_json::to_string_pretty(&value)
        .map_err(|error| DiagnosisError::new(error.to_string()))?;
    std::fs::write(&config, format!("{pretty}\n"))
        .map_err(|error| DiagnosisError::new(error.to_string()))?;
    let node = floorplan::node(config_dir);
    let language = if pick == "auto" {
        settings.get("language").and_then(Value::as_str)
    } else {
        Some(pick)
    };
    let args = std::iter::once(node.clone())
        .chain(diagnosis_args(root, &out, &config, language))
        .collect::<Vec<_>>();
    let began = std::time::Instant::now();
    let result = exec(
        &args,
        &ExecOptions {
            cwd: Some(root.to_string_lossy().into_owned()),
            timeout_ms: Some(RUN_MS),
            env: analysis_env(&node),
            ..ExecOptions::default()
        },
    )
    .await;
    if result.code != 0 && began.elapsed() >= Duration::from_millis(RUN_MS) {
        return Err(DiagnosisError::new(format!(
            "the analysis ran past {} minutes and was stopped; leave folders out with \"exclude\" in {DIAGNOSIS_SETTINGS}",
            RUN_MS / 60_000
        )));
    }
    parse_receipt(&result.stdout, result.code)?;
    let _ = remove_any(&out.join(format!("{DIAGNOSIS_RUN_FOLDER}.previous")));
    let _ = std::fs::remove_file(out.join(DIAGNOSIS_RUN_FOLDER).join("raw-facts.json"));
    Ok(())
}

pub async fn start_diagnosis(
    root: &str,
    pick: &str,
    config_dir: &str,
) -> Result<i64, DiagnosisError> {
    let real = real_root(root);
    let key = real.to_string_lossy().into_owned();
    if locked_state().live.contains_key(&key) {
        return Err(DiagnosisError::busy(
            "an analysis is going on this checkout already",
        ));
    }
    if is_tracked(&real).await {
        return Err(DiagnosisError::new(format!(
            "the repo tracks {DIAGNOSIS_PATH}; canopy will not write over it"
        )));
    }
    let since = now_ms();
    {
        let mut state = locked_state();
        if state.live.contains_key(&key) {
            return Err(DiagnosisError::busy(
                "an analysis is going on this checkout already",
            ));
        }
        state.live.insert(key.clone(), Live { since });
    }
    let config_dir = config_dir.to_string();
    let pick = pick.to_string();
    tokio::spawn(async move {
        let result = analyze(&real, &pick, &config_dir).await;
        let mut state = locked_state();
        match result {
            Ok(()) => {
                state.failures.remove(&key);
            }
            Err(error) => {
                state.failures.insert(key.clone(), error.message);
            }
        }
        state.live.remove(&key);
        drop(state);
    });
    Ok(since)
}

pub async fn remove_diagnosis(root: &str) -> Result<(), DiagnosisError> {
    let real = real_root(root);
    let key = real.to_string_lossy().into_owned();
    if locked_state().live.contains_key(&key) {
        return Err(DiagnosisError::busy(
            "an analysis is going on this checkout; remove it once it ends",
        ));
    }
    let out = real.join(DIAGNOSIS_PATH);
    if std::fs::symlink_metadata(&out).is_err() {
        return Err(DiagnosisError::new("there is no diagnosis here yet"));
    }
    if !plain_dir(&real.join(ARCHIFY_FOLDER)) {
        return Err(DiagnosisError::new(
            ".archify is a link, and canopy will not remove through it",
        ));
    }
    if is_tracked(&real).await {
        return Err(DiagnosisError::new(format!(
            "the repo tracks {DIAGNOSIS_PATH}; remove it with git"
        )));
    }
    remove_any(&out).map_err(|error| DiagnosisError::new(error.to_string()))?;
    locked_state().failures.remove(&key);
    Ok(())
}

pub async fn route(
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
    if let Some(response) = forge_refusal(&repo, "diagnosis") {
        return response;
    }
    if let Some(host) = repo.host.as_deref() {
        return bun_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": format!("the analysis reads the checkout on its own machine; {} is on {host}", repo.name) }),
        );
    }
    if is_seed_path(&s.root, &repo.path) {
        return bun_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "a seed's files may live with its stage, where canopy cannot analyze them" }),
        );
    }
    if method == Method::POST {
        let fields = match object_body(&body) {
            Ok(fields) => fields,
            Err(BodyRefusal::Malformed) => {
                return bun_json(
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "malformed body" }),
                );
            }
            Err(BodyRefusal::Unheld) => return crate::routes::not_ported(method, uri).await,
        };
        if fields.get("act").and_then(Value::as_str) == Some("remove") {
            return match remove_diagnosis(&repo.path).await {
                Ok(()) => bun_json(StatusCode::OK, json!({ "removed": true })),
                Err(error) => bun_json(
                    if error.busy {
                        StatusCode::CONFLICT
                    } else {
                        StatusCode::BAD_REQUEST
                    },
                    json!({ "error": error.message }),
                ),
            };
        }
        if fields.get("act").and_then(Value::as_str) != Some("run") {
            return bun_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": "act is run or remove" }),
            );
        }
        let language = match fields.get("language") {
            None | Some(Value::Null) => "auto",
            Some(Value::String(language)) => language.as_str(),
            Some(_) => "",
        };
        if !is_diagnosis_pick(language) {
            return bun_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": format!("language is auto or one of {}", DIAGNOSIS_LANGUAGES.join(", ")) }),
            );
        }
        return match start_diagnosis(&repo.path, language, &s.config_dir).await {
            Ok(running) => bun_json(StatusCode::ACCEPTED, json!({ "running": running })),
            Err(error) => bun_json(
                if error.busy {
                    StatusCode::CONFLICT
                } else {
                    StatusCode::BAD_REQUEST
                },
                json!({ "error": error.message }),
            ),
        };
    }
    if method != Method::GET {
        return bun_json(
            StatusCode::METHOD_NOT_ALLOWED,
            json!({ "error": "GET or POST" }),
        );
    }
    if param(&uri, "page").is_some() {
        let (path, bytes) = match diagnosis_page(&repo.path) {
            Ok(page) => page,
            Err(error) => {
                return bun_json(StatusCode::BAD_REQUEST, json!({ "error": error.message }));
            }
        };
        let Ok(file) = tokio::fs::File::open(&path).await else {
            return bun_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": format!("could not read {DIAGNOSIS_PAGE}") }),
            );
        };
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
            .header(header::CONTENT_LENGTH, bytes)
            .header(
                header::CONTENT_DISPOSITION,
                format!(
                    "inline; filename*=UTF-8''{}",
                    encode_uri_component(DIAGNOSIS_PAGE)
                ),
            )
            .header(header::CACHE_CONTROL, "no-store")
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .header(
                header::CONTENT_SECURITY_POLICY,
                "sandbox; default-src 'none'",
            )
            .body(Body::from_stream(tokio_util::io::ReaderStream::new(
                file.take(bytes),
            )))
            .expect("valid diagnosis response headers");
    }
    bun_json(StatusCode::OK, diagnosis_info(&repo.path).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use canopy_core::exec::exec;
    use serde_json::json;
    use tempfile::tempdir;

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

    struct RouteFixture {
        state: Arc<AppState>,
        _root: tempfile::TempDir,
    }

    async fn route_fixture() -> RouteFixture {
        use crate::app::{Setup, about};
        use crate::gated::Gates;
        use crate::people::People;
        use canopy_core::store::CanopyConfig;

        let root = tempdir().unwrap();
        let app = root.path().join("app");
        tokio::fs::create_dir_all(app.join("src")).await.unwrap();
        tokio::fs::write(
            app.join("src/a.ts"),
            r#"import { b } from "./b";
export const a = (n: number): number => (n > 0 ? b(n - 1) : 0);
"#,
        )
        .await
        .unwrap();
        tokio::fs::write(
            app.join("src/b.ts"),
            r#"import { a } from "./a";
export const b = (n: number): number => (n > 0 ? a(n - 1) : 1);
"#,
        )
        .await
        .unwrap();
        git(&app, &["init", "-q"]).await;
        git(&app, &["add", "-A"]).await;
        git(
            &app,
            &[
                "-c",
                "user.email=t@example.com",
                "-c",
                "user.name=t",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "-m",
                "init",
            ],
        )
        .await;
        let config = root.path().join("config");
        tokio::fs::create_dir_all(&config).await.unwrap();
        let root_path = root.path().to_string_lossy().into_owned();
        let config_path = config.to_string_lossy().into_owned();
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
        RouteFixture { state, _root: root }
    }

    async fn route_call(
        fixture: &RouteFixture,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let response = route(
            State(fixture.state.clone()),
            None,
            method,
            uri.parse().unwrap(),
            body.map_or_else(Bytes::new, |body| Bytes::from(body.to_string())),
        )
        .await;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), 128 * 1024 * 1024)
            .await
            .unwrap();
        (status, headers, bytes.to_vec())
    }

    #[test]
    fn overview_is_bounded_and_keeps_the_report_shape() {
        let raw = json!({
            "counts": {"findings": 3, "error": 1, "warning": 2},
            "coverage": {"language": "ts", "files": {"analyzed": 9}, "otherLanguages": [{"adapter": "py", "files": 2}]},
            "investigation": {"leads": [{"code": "cycle", "severity": "error", "message": " bad ", "where": "src/a.ts:1"}]},
            "review": {"comparison": {"comparable": true, "new": [1], "fixed": [2, 3]}}
        });
        assert_eq!(
            parse_overview(Some(&raw)).unwrap(),
            json!({
                "language": "ts", "files": 9, "findings": 3, "errors": 1, "warnings": 2,
                "leads": [{"code": "cycle", "severity": "error", "message": "bad", "where": "src/a.ts:1"}],
                "others": [{"language": "py", "files": 2}],
                "changes": {"comparable": true, "added": 1, "gone": 2, "changed": 0}
            })
        );
        assert!(parse_overview(Some(&json!({"coverage": {}}))).is_none());
    }

    #[test]
    fn settings_and_ignored_globs_drop_untrusted_values() {
        let root = tempdir().unwrap();
        std::fs::create_dir(root.path().join(".canopy")).unwrap();
        std::fs::write(root.path().join(DIAGNOSIS_SETTINGS), r#"{"language":"ts","exclude":[" vendored/** ","bad\nline","{ok,also}","vendored/**"]}"#).unwrap();
        assert_eq!(
            diagnosis_settings(root.path()),
            json!({"language":"ts","exclude":["vendored/**","{ok,also}"]})
        );
        assert_eq!(
            ignored_globs(vec![
                "vendor/".into(),
                "vendor/a.ts".into(),
                "src/a*".into()
            ]),
            vec!["vendor/**", "src/a\\*"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn info_page_and_remove_are_safe_for_scratch_files() {
        let root = tempdir().unwrap();
        git(root.path(), &["init", "-q"]).await;
        let analysis = root.path().join(DIAGNOSIS_PATH).join(DIAGNOSIS_RUN_FOLDER);
        tokio::fs::create_dir_all(&analysis).await.unwrap();
        tokio::fs::write(
            analysis.join(DIAGNOSIS_PAGE),
            "<title>Code Analysis</title>",
        )
        .await
        .unwrap();
        tokio::fs::write(
            analysis.join(DIAGNOSIS_OVERVIEW),
            r#"{"counts":{"findings":0},"coverage":{"language":"ts","files":{"analyzed":1}}}"#,
        )
        .await
        .unwrap();
        let info = diagnosis_info(root.path().to_str().unwrap()).await;
        assert_eq!(info["report"]["facts"]["findings"], 0);
        assert_eq!(info["report"]["facts"]["files"], 1);
        assert!(diagnosis_page(root.path().to_str().unwrap()).is_ok());
        remove_diagnosis(root.path().to_str().unwrap())
            .await
            .unwrap();
        assert!(!root.path().join(DIAGNOSIS_PATH).exists());
    }

    #[tokio::test]
    async fn tracked_folder_refuses_writes_and_removal() {
        let root = tempdir().unwrap();
        git(root.path(), &["init", "-q"]).await;
        let analysis = root.path().join(DIAGNOSIS_PATH).join(DIAGNOSIS_RUN_FOLDER);
        tokio::fs::create_dir_all(&analysis).await.unwrap();
        tokio::fs::write(analysis.join(DIAGNOSIS_PAGE), "<title>tracked</title>")
            .await
            .unwrap();
        git(root.path(), &["add", ".archify/diagnosis"]).await;
        assert!(
            start_diagnosis(root.path().to_str().unwrap(), "auto", "")
                .await
                .unwrap_err()
                .message
                .contains("repo tracks")
        );
        assert!(
            remove_diagnosis(root.path().to_str().unwrap())
                .await
                .unwrap_err()
                .message
                .contains("remove it with git")
        );
    }

    #[tokio::test]
    async fn http_route_matches_bun_on_a_scratch_checkout() {
        let fixture = route_fixture().await;
        let (status, _, bytes) =
            route_call(&fixture, Method::GET, "/api/repos/diagnosis?id=app", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap(),
            json!({
                "report": null,
                "running": null,
                "failed": null,
                "settings": {"language": null, "exclude": []}
            })
        );
        let (status, _, _) = route_call(
            &fixture,
            Method::GET,
            "/api/repos/diagnosis?id=app&page=1",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let (status, _, bytes) = route_call(
            &fixture,
            Method::POST,
            "/api/repos/diagnosis?id=app",
            Some(json!({"act": "analyze"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap()["error"],
            "act is run or remove"
        );
        let (status, _, bytes) = route_call(
            &fixture,
            Method::POST,
            "/api/repos/diagnosis?id=app",
            Some(json!({"act": "run", "language": "cobol"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            serde_json::from_slice::<Value>(&bytes).unwrap()["error"]
                .as_str()
                .unwrap()
                .contains("language is auto or one of ts, py")
        );
        let (status, _, _) = route_call(
            &fixture,
            Method::POST,
            "/api/repos/diagnosis?id=app",
            Some(json!({"act": "remove"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let (status, _, bytes) = route_call(
            &fixture,
            Method::POST,
            "/api/repos/diagnosis?id=app",
            Some(json!({"act": "run"})),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let running = serde_json::from_slice::<Value>(&bytes).unwrap()["running"]
            .as_i64()
            .unwrap();
        let (status, _, _) = route_call(
            &fixture,
            Method::POST,
            "/api/repos/diagnosis?id=app",
            Some(json!({"act": "run", "language": "ts"})),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        let (status, _, _) = route_call(
            &fixture,
            Method::POST,
            "/api/repos/diagnosis?id=app",
            Some(json!({"act": "remove"})),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);

        let info = loop {
            let (status, _, bytes) =
                route_call(&fixture, Method::GET, "/api/repos/diagnosis?id=app", None).await;
            assert_eq!(status, StatusCode::OK);
            let info: Value = serde_json::from_slice(&bytes).unwrap();
            if info["running"].is_null() {
                break info;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        assert_eq!(info["failed"], Value::Null);
        assert_eq!(info["report"]["facts"]["language"], "ts");
        assert_eq!(info["report"]["facts"]["files"], 2);
        assert!(
            info["report"]["facts"]["leads"]
                .as_array()
                .unwrap()
                .iter()
                .any(|lead| lead["code"] == "coupling/import-cycle")
        );

        let (status, headers, bytes) = route_call(
            &fixture,
            Method::GET,
            "/api/repos/diagnosis?id=app&page=1",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_TYPE], "text/plain; charset=utf-8");
        assert_eq!(
            headers[header::CONTENT_SECURITY_POLICY],
            "sandbox; default-src 'none'"
        );
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert!(String::from_utf8(bytes).unwrap().contains("Code Analysis"));

        let (status, _, bytes) = route_call(
            &fixture,
            Method::POST,
            "/api/repos/diagnosis?id=app",
            Some(json!({"act": "remove"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap(),
            json!({"removed": true})
        );
        let (status, _, bytes) =
            route_call(&fixture, Method::GET, "/api/repos/diagnosis?id=app", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(serde_json::from_slice::<Value>(&bytes).unwrap()["report"].is_null());
        let (status, _, _) = route_call(
            &fixture,
            Method::DELETE,
            "/api/repos/diagnosis?id=app",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        let (status, _, _) =
            route_call(&fixture, Method::GET, "/api/repos/diagnosis?id=nope", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(running > 0);
    }
}
