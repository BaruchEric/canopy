//! Source administration for the board: validate a location before saving it,
//! and rescan just that source while retaining other sources' last readings.
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::Response;
use canopy_core::exec::{ExecOptions, on_host};
use canopy_core::forge::{ForgeError, api_base, list_forge_repos};
use canopy_core::host::{is_ssh_host, tilde_quote};
use canopy_core::pathx::{js_trim, resolve};
use canopy_core::store::{SourceInput, add_source_at, remove_source_at};
use canopy_core::types::SourcePlace;
use serde_json::{Value, json};

use crate::app::AppState;
use crate::routes::{bun_json, not_found, param};
use crate::tree::{ScanSelection, TREES_SOURCE};

type Failure = (StatusCode, String);

fn failure((status, error): Failure) -> Response {
    bun_json(status, json!({"error":error}))
}

fn bad(message: &str) -> Failure {
    (StatusCode::BAD_REQUEST, message.into())
}

async fn resolve_source(raw: &Value) -> Result<SourceInput, Failure> {
    if !raw.is_object() && !raw.is_array() {
        return Err(bad("malformed source"));
    }
    let text = |key: &str| {
        raw.get(key)
            .and_then(Value::as_str)
            .map(js_trim)
            .unwrap_or("")
    };
    let path = text("path");
    let label = Some(text("label"))
        .filter(|l| !l.is_empty())
        .map(String::from);
    match raw["kind"].as_str() {
        Some("local") => {
            if path.is_empty() {
                return Err(bad("a folder path is needed"));
            }
            let path = resolve(&canopy_core::browse::expand_home(path));
            if !tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_dir()) {
                return Err(bad(&format!("not a folder: {path}")));
            }
            Ok(SourceInput::Local { path, label })
        }
        Some("ssh") => {
            let host = text("host");
            if !is_ssh_host(host) {
                return Err(bad("an ssh host alias is needed"));
            }
            let path = if path.is_empty() { "~" } else { path };
            let shell = format!("cd {} && pwd -P", tilde_quote(path));
            let r = on_host(
                Some(host),
                &["sh", "-c", &shell],
                &ExecOptions {
                    timeout_ms: Some(20_000),
                    ..Default::default()
                },
            )
            .await;
            let error = js_trim(&r.stderr);
            if r.code == 255 {
                let why = if error.is_empty() {
                    "connection failed"
                } else {
                    error
                };
                return Err((StatusCode::BAD_GATEWAY, format!("ssh {host}: {why}")));
            }
            let full = js_trim(&r.stdout);
            if r.code != 0 || !full.starts_with('/') {
                let why = if error.is_empty() {
                    format!("not a folder: {path}")
                } else {
                    error.into()
                };
                return Err(bad(&format!("{host}: {why}")));
            }
            Ok(SourceInput::Ssh {
                host: host.into(),
                path: full.into(),
                label,
            })
        }
        Some("forgejo") => {
            if text("url").is_empty() {
                return Err(bad("the forge's address is needed"));
            }
            let url = api_base(text("url")).map_err(|e| bad(&e))?;
            let token_file = Some(text("tokenFile"))
                .filter(|s| !s.is_empty())
                .map(String::from);
            list_forge_repos(
                &url,
                token_file.as_deref(),
                20_000,
                &canopy_core::outfetch::fetch(),
            )
            .await
            .map_err(|e| {
                (
                    if matches!(e, ForgeError::Auth(_)) {
                        StatusCode::BAD_REQUEST
                    } else {
                        StatusCode::BAD_GATEWAY
                    },
                    e.to_string(),
                )
            })?;
            Ok(SourceInput::Forgejo {
                url,
                token_file,
                label,
            })
        }
        _ => Err(bad("kind must be local, ssh or forgejo")),
    }
}

/// A valid request can contain arbitrarily large numbers or nested values in
/// fields the source parser ignores. Only its string-valued options matter.
fn source_options(text: &str) -> Option<Value> {
    use serde_json::value::RawValue;
    let text = text.trim_start_matches([' ', '\t', '\r', '\n']);
    if !text.starts_with('{') {
        return Some(if text.starts_with('[') {
            json!([])
        } else {
            Value::Null
        });
    }
    let raw = serde_json::from_str::<std::collections::HashMap<String, &RawValue>>(text).ok()?;
    let mut fields = serde_json::Map::new();
    for key in ["kind", "path", "host", "label", "url", "tokenFile"] {
        if let Some(value) = raw.get(key)
            && value.get().starts_with('"')
        {
            fields.insert(
                key.into(),
                Value::String(serde_json::from_str(value.get()).ok()?),
            );
        }
    }
    Some(Value::Object(fields))
}

async fn change(s: &AppState, method: Method, uri: &Uri, body: &[u8]) -> Result<Response, Failure> {
    let rescan = uri.path() == "/api/sources/rescan";
    let adding = !rescan && method == Method::POST;
    let mut id = param(uri, "id").unwrap_or_default();
    // A forge or an SSH server may be slow. Check it before taking the scan turn.
    let input = if adding {
        let text = String::from_utf8_lossy(body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(body));
        let body: Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(_) => {
                if let Some(response) = crate::routes::request_json_error(&text, body.is_empty()) {
                    return Ok(response);
                }
                source_options(&text).ok_or_else(|| {
                    (
                        StatusCode::NOT_IMPLEMENTED,
                        "the source contains a JSON value this server cannot represent".to_owned(),
                    )
                })?
            }
        };
        Some(resolve_source(&body).await?)
    } else {
        None
    };
    let turn = s.scan_turn.lock().await;
    if let Some(input) = input {
        if let SourceInput::Local { path, .. } = &input {
            let board = s.result.read().await;
            for source in &board.sources {
                if let SourcePlace::Local { path: covered } = &source.source.place
                    && (path == covered
                        || path.starts_with(&format!("{covered}/"))
                        || covered.starts_with(&format!("{path}/")))
                {
                    return Err((
                        StatusCode::CONFLICT,
                        format!("already covered by {}", source.source.label),
                    ));
                }
            }
        }
        let stored = add_source_at(&s.config_dir, &input).map_err(|e| (StatusCode::CONFLICT, e))?;
        id = stored["id"]
            .as_str()
            .expect("source stored with an id")
            .to_owned();
    } else {
        let board = s.result.read().await;
        let source = board
            .sources
            .iter()
            .find(|s| s.source.id == id)
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("unknown source: {id}")))?;
        if method == Method::DELETE {
            if source.source.launch {
                return Err(bad(
                    "the launch folder stays; start canopy elsewhere to change it",
                ));
            }
            if source.source.id == TREES_SOURCE {
                return Err(bad(
                    "the worktrees folder is canopy's own; remove its trees instead",
                ));
            }
            drop(board);
            remove_source_at(&s.config_dir, &id)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        }
    }
    s.scan_locked(ScanSelection::One(&id), &turn)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let status = if adding {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok(bun_json(status, json!(&*s.result.read().await)))
}

pub(crate) async fn handle(
    State(s): State<Arc<AppState>>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> Response {
    if uri.path() == "/api/sources" && method == Method::GET {
        return bun_json(StatusCode::OK, json!(&s.result.read().await.sources));
    }
    if method != Method::POST && !(method == Method::DELETE && uri.path() == "/api/sources") {
        return not_found().await;
    }
    change(&s, method, &uri, &body)
        .await
        .unwrap_or_else(failure)
}
