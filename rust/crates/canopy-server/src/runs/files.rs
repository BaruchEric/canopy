//! Files sent with a message to a run (FR-092): the upload, and the same file
//! read back for the timeline. canopy-core's `attach.rs` has the names.

use super::{created, refuse, run_error};
use crate::app::AppState;
use crate::body::body_up_to;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::Response;
use canopy_core::attach::{
    ATTACH_MAX, NOT_STARTED, attach_name, attach_path_in, attach_text, attached_to, image_type,
};
use canopy_core::paste::save_paste_in;
use canopy_core::types::now_ms;
use serde_json::json;
use std::sync::Arc;

fn param(uri: &Uri, key: &str) -> String {
    form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default()
}

/// `POST /api/runs/file?id=&name=`: the body is the file. Answers with its
/// saved name and the words a message names it by.
pub(super) async fn save(
    State(s): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let id = param(&uri, "id");
    // asked before the body is read: a file for a run that cannot take it
    // is refused unread
    if let Err(e) = s.runs.runner.takes_files(&id) {
        return run_error(e, true);
    }
    keep(&s, &id, &uri, &headers, body).await
}

/// `POST /api/repos/file?id=&name=`: a file for the message a chat in that
/// repo starts with, sent before there is a run to name.
pub(super) async fn save_for_repo(
    State(s): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let id = param(&uri, "id");
    let known = {
        let result = s.result.read().await;
        let repo = result.repos.iter().find(|r| r.id == id);
        repo.map(|r| r.forge.is_none() && r.host.is_none())
    };
    match known {
        None => return refuse(404, format!("unknown repo: {id}")),
        Some(false) => return refuse(400, "an agent there cannot read a file sent from here"),
        Some(true) => {}
    }
    keep(&s, NOT_STARTED, &uri, &headers, body).await
}

async fn keep(s: &AppState, whose: &str, uri: &Uri, headers: &HeaderMap, body: Body) -> Response {
    let Some(bytes) = body_up_to(headers, body, ATTACH_MAX).await else {
        return refuse(413, "a file sent to an agent is at most 25 MB");
    };
    if bytes.is_empty() {
        return refuse(400, "the file is empty");
    }
    let name = attach_name(whose, &param(uri, "name"), now_ms());
    match save_paste_in(&s.config_dir, &name, &bytes).await {
        Ok(path) => created(json!({ "name": name, "text": attach_text(&path) })),
        Err(e) => refuse(500, e.to_string()),
    }
}

/// `GET /api/runs/file?id=&name=`: a file sent to that run. Only a picture
/// is served as what it is; the rest download as plain bytes.
pub(super) async fn read(State(s): State<Arc<AppState>>, uri: Uri) -> Response {
    let name = param(&uri, "name");
    if !attached_to(&param(&uri, "id"), &name) {
        return refuse(404, "no file by that name");
    }
    let bytes = match tokio::fs::read(attach_path_in(&s.config_dir, &name)).await {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return refuse(404, "that file is gone: canopy keeps one for a week");
        }
        Err(e) => return refuse(500, e.to_string()),
    };
    let mut res = Response::new(Body::from(bytes));
    *res.status_mut() = StatusCode::OK;
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(image_type(&name).unwrap_or("application/octet-stream")),
    );
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; default-src 'none'"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=3600"),
    );
    res
}
