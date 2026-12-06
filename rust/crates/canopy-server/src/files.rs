//! The file viewer's three read routes from server/index.ts.
use crate::{
    app::AppState,
    gate::GateCaller,
    routes::{bun_json, finder_error, forge_refusal, param, repo_of},
};
use axum::{
    Extension,
    body::Body,
    extract::State,
    http::{StatusCode, Uri, header},
    response::Response,
};
use canopy_core::{
    filekind::kind_and_mime,
    finder::{self, RawBody},
    js::{encode_uri_component, number_of},
    scan::is_seed_path,
};
use serde_json::json;
use std::sync::Arc;
use tokio::io::AsyncReadExt;

pub async fn read(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(repo) => repo,
        Err(response) => return *response,
    };
    let action = uri.path().rsplit('/').next().unwrap();
    if let Some(r) = forge_refusal(&repo, action) {
        return r;
    }
    if action == "ls" {
        return match finder::list_files(&repo.path).await {
            Ok(files) => bun_json(StatusCode::OK, files),
            Err(e) => finder_error(e),
        };
    }
    let path = param(&uri, "path").unwrap_or_default();
    if !(action == "dir" && path.is_empty()) && finder::safe_rel(&path).is_none() {
        let target = if action == "dir" { "folder" } else { "file" };
        return bun_json(
            StatusCode::BAD_REQUEST,
            json!({"error":format!("path must be a {target}'s path from the repo's root")}),
        );
    }
    if is_seed_path(&s.root, &repo.path) {
        return bun_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"the files view does not read an incubator seed"}),
        );
    }
    if action == "dir" {
        return match finder::list_dir(&repo.path, &path).await {
            Ok(entries) => bun_json(StatusCode::OK, entries),
            Err(e) => finder_error(e),
        };
    }
    let max = param(&uri, "max")
        .map(|s| number_of(&s))
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(finder::RAW_MAX as f64);
    let file = match finder::read_raw(&repo.path, &path, max).await {
        Ok(f) => f,
        Err(e) => return finder_error(e),
    };
    let name = path.rsplit('/').next().unwrap();
    let mut reply = Response::builder()
        .header(header::CONTENT_TYPE, kind_and_mime(name).1)
        .header(header::CONTENT_LENGTH, file.size)
        .header(
            header::CONTENT_DISPOSITION,
            format!("inline; filename*=UTF-8''{}", encode_uri_component(name)),
        )
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'",
        );
    if let Some(time) = file
        .modified
        .and_then(|t| jiff::Timestamp::try_from(t).ok())
    {
        reply = reply.header(
            header::LAST_MODIFIED,
            time.strftime("%a, %d %b %Y %H:%M:%S GMT").to_string(),
        );
    }
    let body = match file.body {
        RawBody::Local(f) => {
            Body::from_stream(tokio_util::io::ReaderStream::new(f.take(file.size)))
        }
        RawBody::Remote(bytes) => Body::from(bytes),
    };
    reply.body(body).unwrap()
}
