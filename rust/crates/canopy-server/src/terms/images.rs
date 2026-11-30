//! Uploads from a shell paste or the preview's design mode.
use super::{Terms, lock, q, query};
use crate::app::AppState;
use crate::gate::GateCaller;
use crate::people::{SCOPE_CLOSED, SCOPE_OUTSIDE, in_folders};
use crate::routes::bun_json;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Extension, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use canopy_core::host::parse_locator;
use canopy_core::paste::{PASTE_MAX, paste_name, paste_text, save_paste_in};
use canopy_core::types::now_ms;
use serde_json::{Value, json};
use std::sync::Arc;

fn scoped_refuse(error: &str) -> Response {
    bun_json(
        StatusCode::FORBIDDEN,
        json!({ "error": error, "scoped": true }),
    )
}

/// The image body the Bun server's `imageBody` accepts: no bytes is a 400,
/// and a stream that exceeds the cap is a 413. Reading the raw request here
/// avoids the smaller default limit on axum's `Bytes` extractor. A declared
/// length is checked before polling the body, as `bodyUpTo` does.
async fn image_body(req: Request) -> Result<Bytes, Box<Response>> {
    if req
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<f64>().ok())
        .is_some_and(|n| n > PASTE_MAX as f64)
    {
        return Err(Box::new(bun_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "the image is over 20 MB" }),
        )));
    }
    let bytes = match to_bytes(req.into_body(), PASTE_MAX).await {
        Ok(bytes) => bytes,
        Err(e) => {
            let over = std::error::Error::source(&e)
                .is_some_and(|source| source.to_string() == "length limit exceeded");
            return Err(Box::new(if over {
                bun_json(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    json!({ "error": "the image is over 20 MB" }),
                )
            } else {
                bun_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": e.to_string() }),
                )
            }));
        }
    };
    if bytes.is_empty() {
        return Err(Box::new(bun_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "the image is empty" }),
        )));
    }
    Ok(bytes)
}

fn caller_user(caller: Option<&Extension<GateCaller>>) -> Option<&str> {
    caller
        .and_then(|Extension(GateCaller(caller, _))| caller.as_ref())
        .and_then(|caller| caller.user.as_deref())
}

async fn caller_folders(
    s: &AppState,
    caller: Option<&Extension<GateCaller>>,
) -> Option<Vec<String>> {
    s.people.caller_folders(caller_user(caller)).await
}

/// The shell-paste scope rule is filed as `body("term")` in the Bun server.
/// Its scope check runs before the image route and therefore sees a real
/// binary upload as an unreadable JSON body (`SCOPE_OUTSIDE`). A JSON body is
/// accepted only for that scope check when its term agrees with the query and
/// the held shell's repo is inside the caller's folders; the same bytes then
/// continue to the image route, just as the Bun request clone does.
async fn scoped_paste_request(
    s: &AppState,
    t: &Terms,
    req: Request,
    caller: Option<&Extension<GateCaller>>,
) -> Result<Request, Box<Response>> {
    let Some(folders) = caller_folders(s, caller).await else {
        return Ok(req);
    };
    let terms: Vec<String> = form_urlencoded::parse(req.uri().query().unwrap_or("").as_bytes())
        .filter(|(key, _)| key == "term")
        .map(|(_, value)| value.into_owned())
        .collect();
    if terms.len() != 1 || terms[0].is_empty() {
        return Err(Box::new(scoped_refuse(SCOPE_OUTSIDE)));
    }
    let (parts, body) = req.into_parts();
    let bytes = match to_bytes(body, PASTE_MAX).await {
        Ok(bytes) => bytes,
        Err(_) => return Err(Box::new(scoped_refuse(SCOPE_OUTSIDE))),
    };
    let target = serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|body| body.get("term").and_then(Value::as_str).map(str::to_owned));
    if target.as_deref() != Some(terms[0].as_str()) {
        return Err(Box::new(scoped_refuse(SCOPE_OUTSIDE)));
    }
    let repo_id = lock(&t.live)
        .get(&terms[0])
        .map(|live| live.info.repo_id.clone());
    let Some(repo_id) = repo_id else {
        return Err(Box::new(scoped_refuse(SCOPE_OUTSIDE)));
    };
    let inside = {
        let result = s.result.read().await;
        result
            .repos
            .iter()
            .find(|repo| repo.id == repo_id)
            .is_some_and(|repo| in_folders(&folders, &repo.path))
    };
    if !inside {
        return Err(Box::new(scoped_refuse(SCOPE_OUTSIDE)));
    }
    Ok(Request::from_parts(parts, Body::from(bytes)))
}

/// The shared MIME check, bounded body read and private save for the two
/// image routes. `name_for` is the shell id or the fixed `design` stem.
async fn save_image(s: &AppState, req: Request, name_for: &str, unsupported: &str) -> Response {
    let content_type = req
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let Some(name) = paste_name(name_for, content_type, now_ms()) else {
        return bun_json(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            json!({ "error": unsupported }),
        );
    };
    let bytes = match image_body(req).await {
        Ok(bytes) => bytes,
        Err(res) => return *res,
    };
    let saved = match save_paste_in(&s.config_dir, &name, &bytes).await {
        Ok(path) => path,
        Err(e) => {
            return bun_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": e.to_string() }),
            );
        }
    };
    bun_json(
        StatusCode::CREATED,
        json!({ "path": saved, "text": paste_text(&saved) }),
    )
}

/// `POST /api/terms/paste`: an image the browser could not paste through the
/// terminal, saved where the local shell can read it. The browser types the
/// returned path into the shell.
pub(super) async fn paste(
    State(s): State<Arc<AppState>>,
    Extension(t): Extension<Arc<Terms>>,
    caller: Option<Extension<GateCaller>>,
    req: Request,
) -> Response {
    t.ensure_loaded().await;
    let req = match scoped_paste_request(&s, &t, req, caller.as_ref()).await {
        Ok(req) => req,
        Err(res) => return *res,
    };
    let qs = query(req.uri());
    let term = q(&qs, "term").unwrap_or("");
    let (id, path) = {
        let live = lock(&t.live);
        let Some(l) = live.get(term) else {
            return bun_json(StatusCode::NOT_FOUND, json!({ "error": "no such shell" }));
        };
        (l.info.id.clone(), l.info.path.clone())
    };
    if let Some(host) = parse_locator(&path).host {
        return bun_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error": format!(
                    "this shell runs on {host}, where a pasted image cannot be saved"
                )
            }),
        );
    }
    save_image(
        &s,
        req,
        &id,
        "only a png, jpeg, gif or webp image can be pasted",
    )
    .await
}

/// `POST /api/repos/clip`: a design-mode picture saved beside pasted shell
/// images, for the local repo's agent to read from the returned path.
pub(super) async fn clip(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    req: Request,
) -> Response {
    if caller_folders(&s, caller.as_ref()).await.is_some() {
        return scoped_refuse(SCOPE_CLOSED);
    }
    let qs = query(req.uri());
    let id = q(&qs, "id").unwrap_or("");
    let repo = {
        let repos = s.result.read().await;
        let Some(repo) = repos.repos.iter().find(|r| r.id == id) else {
            return bun_json(
                StatusCode::NOT_FOUND,
                json!({ "error": format!("unknown repo: {id}") }),
            );
        };
        repo.clone()
    };
    if let Some(host) = repo.host {
        return bun_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error": format!("{} is on {host}, where a picture cannot be saved", repo.name)
            }),
        );
    }
    save_image(
        &s,
        req,
        "design",
        "only a png, jpeg, gif or webp image can be saved",
    )
    .await
}
