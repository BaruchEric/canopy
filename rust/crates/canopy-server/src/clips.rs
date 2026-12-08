//! The clipboard, server half (`src/server/clips.ts`, FR-054): `<config>/clips.json`,
//! `<config>/clips/<id>` blob storage (0600 files inside 0700 folder), the `/api/clips*`
//! routes and `clips` event frames.

use axum::{
    Router,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::any,
};
use canopy_core::{
    clips::{
        CLIP_CHARS, CLIP_FILE_MAX, CLIP_FILES_BUDGET, CLIP_SECRET_PAST, CLIP_SOURCES, ClipIn,
        clip_text, file_name, is_clip_id, looks_secret, looks_secret_file, media_type,
        mint_clip_id, parse_clips, parse_device, prune_clips, put_clip, served_type, size_word,
        source_of, take_clip, text_head,
    },
    js::encode_uri_component,
    pathx::join,
    types::now_ms,
};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    collections::HashSet,
    os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _},
    path::Path,
    sync::Arc,
    time::UNIX_EPOCH,
};
use tokio::sync::{Mutex, broadcast};

use crate::{app::AppState, body::body_up_to, routes::param};

const ORPHAN_AGE_MS: f64 = 60_000.0;
const SWEEP_EVERY_MS: f64 = 10.0 * 60_000.0;

pub const SECRET_REFUSED: &str = "text that looks like a key or a password is never kept";
pub const SECRET_FILE_REFUSED: &str = "a file that looks like a key or a password is never kept";

#[derive(Debug)]
pub struct ClipRefusal {
    pub status: StatusCode,
    pub message: String,
}

impl ClipRefusal {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

/// RFC 5987 Content-Disposition for a download of `name`.
pub fn attachment(name: &str) -> String {
    let flat: String = name
        .chars()
        .map(|c| match c {
            '\r' | '\n' | '"' | '\\' => '_',
            _ => c,
        })
        .collect();
    let ascii: String = flat
        .chars()
        .map(|c| if (' '..='~').contains(&c) { c } else { '_' })
        .collect();
    format!(
        "attachment; filename=\"{ascii}\"; filename*=UTF-8''{}",
        encode_uri_component(&flat)
    )
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn rand_hex8() -> String {
    format!("{:08x}", rand::random::<u32>())
}

struct ClipsState {
    clips: Vec<Value>,
    loaded: bool,
    swept_ms: f64,
}

pub struct ClipsHub {
    config_dir: String,
    events: broadcast::Sender<String>,
    inner: Mutex<ClipsState>,
}

impl ClipsHub {
    pub fn new(config_dir: String, events: broadcast::Sender<String>) -> Self {
        Self {
            config_dir,
            events,
            inner: Mutex::new(ClipsState {
                clips: Vec::new(),
                loaded: false,
                swept_ms: 0.0,
            }),
        }
    }

    fn file(&self) -> String {
        join(&self.config_dir, "clips.json")
    }

    fn blobs(&self) -> String {
        join(&self.config_dir, "clips")
    }

    pub fn blob_path(&self, id: &str) -> Result<String, ClipRefusal> {
        if !is_clip_id(id) {
            return Err(ClipRefusal::new(
                StatusCode::BAD_REQUEST,
                "id must be a clip id",
            ));
        }
        Ok(join(&self.blobs(), id))
    }

    async fn read_file(&self) -> Result<Vec<Value>, String> {
        let path = self.file();
        tokio::task::spawn_blocking(move || match std::fs::read_to_string(&path) {
            Ok(raw) => Ok(serde_json::from_str::<Value>(&raw)
                .map(|v| parse_clips(&v))
                .unwrap_or_default()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e.to_string()),
        })
        .await
        .map_err(|e| e.to_string())?
    }

    async fn write_file(&self, clips: &[Value]) -> Result<(), String> {
        let dir = self.config_dir.clone();
        let file = self.file();
        let text = format!(
            "{}\n",
            canopy_core::jsjson::stringify_pretty(&Value::Array(clips.to_vec()))
        );
        tokio::task::spawn_blocking(move || {
            use std::io::Write as _;
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let tmp = format!("{file}.tmp-{}-{}", std::process::id(), rand_hex8());
            let res = (|| -> std::io::Result<()> {
                let mut f = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&tmp)?;
                f.write_all(text.as_bytes())?;
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
                std::fs::rename(&tmp, &file)?;
                Ok(())
            })();
            if let Err(e) = res {
                let _ = std::fs::remove_file(&tmp);
                return Err(e.to_string());
            }
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?
    }

    pub async fn list(&self) -> Result<Vec<Value>, ClipRefusal> {
        let mut st = self.inner.lock().await;
        if !st.loaded {
            st.clips = self
                .read_file()
                .await
                .map_err(|e| ClipRefusal::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
            st.loaded = true;
        }
        let (kept, _) = prune_clips(&st.clips, now_ms() as f64, CLIP_FILES_BUDGET);
        Ok(kept)
    }

    async fn sweep_locked(&self, st: &mut ClipsState, force: bool) {
        let now = now_ms() as f64;
        if !force && now - st.swept_ms < SWEEP_EVERY_MS {
            return;
        }
        st.swept_ms = now;
        let named: HashSet<String> = st
            .clips
            .iter()
            .filter(|c| c.get("file").is_some_and(|f| !f.is_null()))
            .filter_map(|c| c.get("id").and_then(Value::as_str).map(str::to_string))
            .collect();
        let blobs = self.blobs();
        let _ = tokio::task::spawn_blocking(move || {
            let Ok(entries) = std::fs::read_dir(&blobs) else {
                return;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if named.contains(&name) {
                    continue;
                }
                let p = entry.path();
                if let Ok(meta) = std::fs::metadata(&p)
                    && let Ok(mtime) = meta.modified()
                    && let Ok(dur) = mtime.duration_since(UNIX_EPOCH)
                {
                    let mtime_ms = dur.as_secs_f64() * 1000.0;
                    if now - mtime_ms > ORPHAN_AGE_MS {
                        let _ = std::fs::remove_file(&p);
                    }
                }
            }
        })
        .await;
    }

    async fn change<F, R>(&self, f: F) -> Result<Option<R>, ClipRefusal>
    where
        F: FnOnce(&[Value]) -> Option<(Vec<Value>, Vec<String>, Vec<String>, R)>,
    {
        let mut st = self.inner.lock().await;
        let fresh = self
            .read_file()
            .await
            .map_err(|e| ClipRefusal::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        st.loaded = true;
        let Some((next_clips, put_ids, gone_ids, out)) = f(&fresh) else {
            st.clips = fresh;
            return Ok(None);
        };
        self.write_file(&next_clips)
            .await
            .map_err(|e| ClipRefusal::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        st.clips = next_clips;
        for id in &gone_ids {
            if let Ok(p) = self.blob_path(id) {
                let _ = tokio::fs::remove_file(p).await;
            }
        }
        if !put_ids.is_empty() || !gone_ids.is_empty() {
            let frame = json!({ "type": "clips", "put": put_ids, "gone": gone_ids });
            let _ = self
                .events
                .send(canopy_core::jsjson::stringify_compact(&frame));
        }
        self.sweep_locked(&mut st, false).await;
        Ok(Some(out))
    }

    pub async fn add(&self, body: &Value) -> Result<Value, ClipRefusal> {
        let Some(text) = body.get("text").and_then(Value::as_str) else {
            return Err(ClipRefusal::new(
                StatusCode::BAD_REQUEST,
                "text is required",
            ));
        };
        if clip_text(text).0.is_empty() {
            return Err(ClipRefusal::new(
                StatusCode::BAD_REQUEST,
                "text is required",
            ));
        }
        let Some(source) = source_of(body.get("source").unwrap_or(&Value::Null)) else {
            return Err(ClipRefusal::new(
                StatusCode::BAD_REQUEST,
                format!("source must be one of {}", CLIP_SOURCES.join(", ")),
            ));
        };
        let check_slice =
            canopy_core::js::slice_units(text, 0, Some(CLIP_CHARS + CLIP_SECRET_PAST));
        if looks_secret(&check_slice) {
            return Err(ClipRefusal::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                SECRET_REFUSED,
            ));
        }
        let incoming = ClipIn {
            text: text.to_string(),
            source: source.to_string(),
            from: body.get("from").and_then(Value::as_str).map(str::to_string),
            device: parse_device(body.get("device").unwrap_or(&Value::Null)),
            file: None,
        };
        let id = mint_clip_id();
        let now = now_ms() as f64;
        let out = self
            .change(|clips| {
                let r = put_clip(clips, &incoming, now, &id);
                let put_id = r.clip["id"].as_str().unwrap_or(&id).to_string();
                Some((r.clips, vec![put_id], r.gone, r.clip))
            })
            .await?;
        out.ok_or_else(|| {
            ClipRefusal::new(StatusCode::INTERNAL_SERVER_ERROR, "the clip was not kept")
        })
    }

    pub async fn add_file(
        &self,
        bytes: Vec<u8>,
        name_raw: Option<&str>,
        type_raw: Option<&str>,
        source_raw: Option<&str>,
        from_raw: Option<&str>,
        device_raw: &Value,
    ) -> Result<Value, ClipRefusal> {
        if bytes.is_empty() {
            return Err(ClipRefusal::new(
                StatusCode::BAD_REQUEST,
                "the file is empty",
            ));
        }
        if bytes.len() > CLIP_FILE_MAX {
            return Err(ClipRefusal::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!(
                    "a file on the clipboard is at most {}",
                    size_word(CLIP_FILE_MAX as f64)
                ),
            ));
        }
        let Some(source) = source_of(
            &source_raw
                .map(|s| Value::String(s.into()))
                .unwrap_or(Value::Null),
        ) else {
            return Err(ClipRefusal::new(
                StatusCode::BAD_REQUEST,
                format!("source must be one of {}", CLIP_SOURCES.join(", ")),
            ));
        };
        let name = file_name(
            &name_raw
                .map(|s| Value::String(s.into()))
                .unwrap_or(Value::Null),
        );
        let head = text_head(&bytes);
        if looks_secret_file(&name) || head.as_deref().is_some_and(looks_secret) {
            return Err(ClipRefusal::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                SECRET_FILE_REFUSED,
            ));
        }
        let sha = sha256_hex(&bytes);
        let file = json!({
            "name": name,
            "type": media_type(&type_raw.map(|s| Value::String(s.into())).unwrap_or(Value::Null)),
            "size": bytes.len(),
            "sha": sha,
        });
        let incoming = ClipIn {
            text: name,
            source: source.to_string(),
            from: from_raw.map(str::to_string),
            device: parse_device(device_raw),
            file: Some(file),
        };
        let id = mint_clip_id();
        let path = self.blob_path(&id)?;
        let blobs_dir = self.blobs();
        let write_path = path.clone();
        tokio::task::spawn_blocking(move || {
            use std::io::Write as _;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&blobs_dir)
                .map_err(|e| e.to_string())?;
            let tmp = format!("{write_path}.tmp-{}-{}", std::process::id(), rand_hex8());
            let res = (|| -> std::io::Result<()> {
                let mut f = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&tmp)?;
                f.write_all(&bytes)?;
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
                std::fs::rename(&tmp, &write_path)?;
                Ok(())
            })();
            if let Err(e) = res {
                let _ = std::fs::remove_file(&tmp);
                return Err(e.to_string());
            }
            Ok(())
        })
        .await
        .map_err(|e| ClipRefusal::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| ClipRefusal::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;

        let now = now_ms() as f64;
        let res = self
            .change(|clips| {
                let r = put_clip(clips, &incoming, now, &id);
                let put_id = r.clip["id"].as_str().unwrap_or(&id).to_string();
                Some((r.clips, vec![put_id], r.gone, r.clip))
            })
            .await;

        match res {
            Ok(Some(clip)) => {
                let into = clip["id"].as_str().unwrap_or("");
                if !into.is_empty()
                    && into != id
                    && let Ok(there) = self.blob_path(into)
                    && (Path::new(&there).exists()
                        || tokio::fs::rename(&path, &there).await.is_err())
                {
                    let _ = tokio::fs::remove_file(&path).await;
                }
                Ok(clip)
            }
            Ok(None) => {
                let _ = tokio::fs::remove_file(&path).await;
                Err(ClipRefusal::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "the file was not kept",
                ))
            }
            Err(e) => {
                let _ = tokio::fs::remove_file(&path).await;
                Err(e)
            }
        }
    }

    pub async fn file_response(&self, id_raw: Option<&str>) -> Result<Response, ClipRefusal> {
        let want = id_raw.unwrap_or("");
        let path = self.blob_path(want)?;
        let all = self.list().await?;
        let Some(clip) = all.into_iter().find(|c| c["id"].as_str() == Some(want)) else {
            return Err(ClipRefusal::new(
                StatusCode::NOT_FOUND,
                "no file by that id",
            ));
        };
        let Some(file) = clip.get("file").and_then(Value::as_object) else {
            return Err(ClipRefusal::new(
                StatusCode::NOT_FOUND,
                "no file by that id",
            ));
        };
        let bytes = tokio::fs::read(&path).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                ClipRefusal::new(StatusCode::NOT_FOUND, "that file's bytes are gone")
            } else {
                ClipRefusal::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
            }
        })?;
        let content_type = served_type(file.get("type").and_then(Value::as_str).unwrap_or(""));
        let name = file.get("name").and_then(Value::as_str).unwrap_or("file");
        let mut resp = Response::new(Body::from(bytes.clone()));
        *resp.status_mut() = StatusCode::OK;
        let h = resp.headers_mut();
        if let Ok(v) = HeaderValue::from_str(content_type) {
            h.insert(header::CONTENT_TYPE, v);
        }
        if let Ok(v) = HeaderValue::from_str(&bytes.len().to_string()) {
            h.insert(header::CONTENT_LENGTH, v);
        }
        if let Ok(v) = HeaderValue::from_str(&attachment(name)) {
            h.insert(header::CONTENT_DISPOSITION, v);
        }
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
        Ok(resp)
    }

    pub async fn use_clip(&self, id_raw: Option<&str>) -> Result<Value, ClipRefusal> {
        let want = id_raw.unwrap_or("");
        if !is_clip_id(want) {
            return Err(ClipRefusal::new(
                StatusCode::BAD_REQUEST,
                "id must be a clip id",
            ));
        }
        let now = now_ms() as f64;
        let out = self
            .change(|clips| {
                let (next, clip) = take_clip(clips, want, now)?;
                Some((next, vec![want.to_string()], Vec::new(), clip))
            })
            .await?;
        out.ok_or_else(|| ClipRefusal::new(StatusCode::NOT_FOUND, "no clip by that id"))
    }

    pub async fn pin(
        &self,
        id_raw: Option<&str>,
        pinned: Option<bool>,
    ) -> Result<Value, ClipRefusal> {
        let want = id_raw.unwrap_or("");
        if !is_clip_id(want) {
            return Err(ClipRefusal::new(
                StatusCode::BAD_REQUEST,
                "id must be a clip id",
            ));
        }
        let Some(pinned) = pinned else {
            return Err(ClipRefusal::new(
                StatusCode::BAD_REQUEST,
                "pinned must be true or false",
            ));
        };
        let now = now_ms() as f64;
        let out = self
            .change(|clips| {
                let cur = clips.iter().find(|c| c["id"].as_str() == Some(want))?;
                let mut next_obj = cur.as_object()?.clone();
                if pinned {
                    next_obj.insert("pinned".into(), Value::Bool(true));
                } else {
                    next_obj.shift_remove("pinned");
                }
                let next_clip = Value::Object(next_obj);
                let all: Vec<Value> = clips
                    .iter()
                    .map(|c| {
                        if c["id"].as_str() == Some(want) {
                            next_clip.clone()
                        } else {
                            c.clone()
                        }
                    })
                    .collect();
                let (pruned, gone) = prune_clips(&all, now, CLIP_FILES_BUDGET);
                let put = if gone.iter().any(|g| g == want) {
                    Vec::new()
                } else {
                    vec![want.to_string()]
                };
                Some((pruned, put, gone, next_clip))
            })
            .await?;
        out.ok_or_else(|| ClipRefusal::new(StatusCode::NOT_FOUND, "no clip by that id"))
    }

    pub async fn remove(&self, id_raw: Option<&str>) -> Result<(), ClipRefusal> {
        let want = id_raw.unwrap_or("");
        if !is_clip_id(want) {
            return Err(ClipRefusal::new(
                StatusCode::BAD_REQUEST,
                "id must be a clip id",
            ));
        }
        let out = self
            .change(|clips| {
                if !clips.iter().any(|c| c["id"].as_str() == Some(want)) {
                    return None;
                }
                let next: Vec<Value> = clips
                    .iter()
                    .filter(|c| c["id"].as_str() != Some(want))
                    .cloned()
                    .collect();
                Some((next, Vec::new(), vec![want.to_string()], ()))
            })
            .await?;
        if out.is_none() {
            return Err(ClipRefusal::new(
                StatusCode::NOT_FOUND,
                "no clip by that id",
            ));
        }
        Ok(())
    }

    pub async fn clear(&self) -> Result<Vec<String>, ClipRefusal> {
        let out = self
            .change(|clips| {
                let gone: Vec<String> = clips
                    .iter()
                    .filter(|c| c.get("pinned") != Some(&Value::Bool(true)))
                    .filter_map(|c| c.get("id").and_then(Value::as_str).map(str::to_string))
                    .collect();
                if gone.is_empty() {
                    return None;
                }
                let kept: Vec<Value> = clips
                    .iter()
                    .filter(|c| c.get("pinned") == Some(&Value::Bool(true)))
                    .cloned()
                    .collect();
                Some((kept, Vec::new(), gone.clone(), gone))
            })
            .await?;
        Ok(out.unwrap_or_default())
    }
}

fn clips_json(status: StatusCode, body: Value) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        canopy_core::jsjson::stringify_compact(&body),
    )
        .into_response()
}

fn clips_res(res: Result<Value, ClipRefusal>, ok_status: StatusCode) -> Response {
    match res {
        Ok(v) => clips_json(ok_status, v),
        Err(e) => clips_json(e.status, json!({ "error": e.message })),
    }
}

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/clips", any(handle))
        .route("/api/clips/file", any(handle_file))
        .route("/api/clips/{*rest}", any(handle))
}

async fn handle_file(
    State(s): State<Arc<AppState>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Body,
) -> Response {
    if method == Method::GET {
        let id = param(&uri, "id");
        return match s.clips.file_response(id.as_deref()).await {
            Ok(resp) => resp,
            Err(e) => clips_json(e.status, json!({ "error": e.message })),
        };
    }
    if method == Method::POST {
        let Some(bytes) = body_up_to(&headers, body, CLIP_FILE_MAX).await else {
            return clips_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({
                    "error": format!(
                        "a file on the clipboard is at most {}",
                        size_word(CLIP_FILE_MAX as f64)
                    )
                }),
            );
        };
        let name = param(&uri, "name");
        let source = param(&uri, "source");
        let from = param(&uri, "from");
        let content_type = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let device: Value = param(&uri, "device")
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or(Value::Null);
        return clips_res(
            s.clips
                .add_file(
                    bytes,
                    name.as_deref(),
                    content_type.as_deref(),
                    source.as_deref(),
                    from.as_deref(),
                    &device,
                )
                .await,
            StatusCode::CREATED,
        );
    }
    clips_json(StatusCode::NOT_FOUND, json!({ "error": "not found" }))
}

async fn handle(State(s): State<Arc<AppState>>, method: Method, uri: Uri, body: Bytes) -> Response {
    let path = uri.path();
    let body_json: Value = serde_json::from_slice(&body)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));

    if (method == Method::GET || method == Method::HEAD) && path == "/api/clips" {
        let ids_raw = param(&uri, "ids");
        let want: Option<HashSet<String>> = ids_raw.map(|raw| {
            raw.split(',')
                .filter(|id| is_clip_id(id))
                .map(String::from)
                .collect()
        });
        return match s.clips.list().await {
            Ok(all) => {
                let clips: Vec<Value> = match want {
                    Some(ids) => all
                        .into_iter()
                        .filter(|c| c["id"].as_str().is_some_and(|id| ids.contains(id)))
                        .collect(),
                    None => all,
                };
                clips_json(StatusCode::OK, json!({ "clips": clips }))
            }
            Err(e) => clips_json(e.status, json!({ "error": e.message })),
        };
    }
    if method == Method::POST && path == "/api/clips" {
        return clips_res(s.clips.add(&body_json).await, StatusCode::OK);
    }
    if method == Method::POST && path == "/api/clips/use" {
        return clips_res(
            s.clips
                .use_clip(body_json.get("id").and_then(Value::as_str))
                .await,
            StatusCode::OK,
        );
    }
    if method == Method::POST && path == "/api/clips/pin" {
        return clips_res(
            s.clips
                .pin(
                    body_json.get("id").and_then(Value::as_str),
                    body_json.get("pinned").and_then(Value::as_bool),
                )
                .await,
            StatusCode::OK,
        );
    }
    if method == Method::POST && path == "/api/clips/clear" {
        return match s.clips.clear().await {
            Ok(gone) => clips_json(StatusCode::OK, json!({ "gone": gone })),
            Err(e) => clips_json(e.status, json!({ "error": e.message })),
        };
    }
    if method == Method::DELETE && path == "/api/clips" {
        let id = param(&uri, "id");
        return match s.clips.remove(id.as_deref()).await {
            Ok(()) => clips_json(StatusCode::OK, json!({ "ok": true })),
            Err(e) => clips_json(e.status, json!({ "error": e.message })),
        };
    }
    clips_json(StatusCode::NOT_FOUND, json!({ "error": "not found" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn clips_hub_add_dedup_pin_use_file_and_clear() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut rx) = broadcast::channel(32);
        let hub = ClipsHub::new(dir.path().to_str().unwrap().into(), tx);

        // Secret text refused with 422
        let secret_err = hub
            .add(&json!({
                "text": "ghp_123456789012345678901234567890123456",
                "source": "cli"
            }))
            .await
            .unwrap_err();
        assert_eq!(secret_err.status, StatusCode::UNPROCESSABLE_ENTITY);

        // Add, dedup, pin, use, clear
        let c1 = hub
            .add(&json!({ "text": "hello world", "source": "cli", "from": "mac" }))
            .await
            .unwrap();
        let id1 = c1["id"].as_str().unwrap().to_string();
        assert_eq!(c1["count"], 1);
        let ev: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        assert_eq!(ev["type"], "clips");
        assert_eq!(ev["put"], json!([id1]));

        let c1_again = hub
            .add(&json!({ "text": "hello world", "source": "page" }))
            .await
            .unwrap();
        assert_eq!(c1_again["id"], id1);
        assert_eq!(c1_again["count"], 2);

        let pinned = hub.pin(Some(&id1), Some(true)).await.unwrap();
        assert_eq!(pinned["pinned"], true);

        let c2 = hub
            .add(&json!({ "text": "second clip", "source": "canopy" }))
            .await
            .unwrap();
        let id2 = c2["id"].as_str().unwrap().to_string();

        // Add a PNG file and download it behind sandbox headers
        let png = b"\x89PNG\r\n\x1a\nhello-bytes".to_vec();
        let f1 = hub
            .add_file(
                png.clone(),
                Some("../../shot.png"),
                Some("image/png"),
                Some("device"),
                None,
                &Value::Null,
            )
            .await
            .unwrap();
        let fid = f1["id"].as_str().unwrap().to_string();
        assert_eq!(f1["file"]["name"], "shot.png");
        let resp = hub.file_response(Some(&fid)).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).unwrap(),
            "image/png"
        );
        assert_eq!(
            resp.headers().get(header::CONTENT_SECURITY_POLICY).unwrap(),
            "sandbox; default-src 'none'"
        );

        // Secret file refused with 422
        let sf_err = hub
            .add_file(
                b"ok".to_vec(),
                Some(".env"),
                Some("text/plain"),
                Some("cli"),
                None,
                &Value::Null,
            )
            .await
            .unwrap_err();
        assert_eq!(sf_err.status, StatusCode::UNPROCESSABLE_ENTITY);

        // Clear removes unpinned c2 and f1 (and its blob), keeps pinned c1
        let gone = hub.clear().await.unwrap();
        assert!(gone.contains(&id2));
        assert!(gone.contains(&fid));
        assert!(!Path::new(&hub.blob_path(&fid).unwrap()).exists());
        let left = hub.list().await.unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0]["id"], id1);

        // Use bumps count
        let used = hub.use_clip(Some(&id1)).await.unwrap();
        assert_eq!(used["count"], 3);

        // Remove drops pinned clip
        hub.remove(Some(&id1)).await.unwrap();
        assert!(hub.list().await.unwrap().is_empty());
    }
}
