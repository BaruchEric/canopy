//! Screen layout profiles (`src/server/layouts.ts`): the built-in presets,
//! the user's saved profiles, the changed presets, and the routes that keep
//! them. The profile fields and the list ordering come from
//! `canopy-core::screenlayouts`, so this server and Bun check the same data.
//!
//! A change holds one lock from checking the current state through the
//! temp-file rename. Only after that succeeds does it replace the held state
//! and send the `layouts` event frame.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::Router;
use crate::routes::BunJson;
use canopy_core::jsjson;
use canopy_core::pathx::{basename, dirname, join};
use canopy_core::screenlayouts::{is_preset_id, list_profiles, parse_profile};
use rand::Rng as _;
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::io::Write as _;
use std::sync::Arc;
use tokio::sync::{Mutex, broadcast};

use crate::app::AppState;

const MOST: usize = 200;

fn is_profile_id(id: &str) -> bool {
    id.len() == 14
        && id.starts_with("p-")
        && id
            .bytes()
            .skip(2)
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[derive(Clone, Default)]
struct Kept {
    profiles: Vec<Value>,
    presets: Map<String, Value>,
}

impl Kept {
    fn value(&self) -> Value {
        let mut out = Map::new();
        out.insert("profiles".into(), Value::Array(self.profiles.clone()));
        out.insert("presets".into(), Value::Object(self.presets.clone()));
        Value::Object(out)
    }
}

/// The file read back, with each entry checked again. Invalid entries are
/// dropped while the valid entries remain available to the rest of the file.
fn parse_kept(raw: Option<&str>) -> Kept {
    let value = raw
        .and_then(|text| jsjson::parse(text).ok().flatten())
        .unwrap_or(Value::Null);
    let Some(record) = value.as_object() else {
        return Kept::default();
    };

    let mut profiles = Vec::new();
    let mut seen = HashSet::new();
    if let Some(entries) = record.get("profiles").and_then(Value::as_array) {
        for profile in entries {
            let Some(id) = profile
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| is_profile_id(id))
            else {
                continue;
            };
            if !seen.insert(id.to_string()) {
                continue;
            }
            let Ok(fields) = parse_profile(profile) else {
                continue;
            };
            let mut kept = Map::new();
            kept.insert("id".into(), json!(id));
            kept.extend(fields);
            profiles.push(Value::Object(kept));
        }
    }

    let mut presets = Map::new();
    if let Some(changed) = record.get("presets").and_then(Value::as_object) {
        for (id, profile) in changed {
            if !is_preset_id(id) {
                continue;
            }
            let Ok(fields) = parse_profile(profile) else {
                continue;
            };
            presets.insert(id.clone(), Value::Object(fields));
        }
    }
    Kept { profiles, presets }
}

fn listed(kept: &Kept) -> Vec<Value> {
    let raw = jsjson::stringify_compact(&kept.value());
    list_profiles(Some(&raw))
}

fn find<'a>(profiles: &'a [Value], id: &str) -> Option<&'a Value> {
    profiles.iter().find(|profile| profile["id"] == id)
}

fn mint_id() -> String {
    let mut bytes = [0_u8; 6];
    rand::rng().fill_bytes(&mut bytes);
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("p-{hex}")
}

/// The filesystem error is a 500; the other errors are the Bun route's
/// expected refusal status and words.
enum Fail {
    Refused(u16, String),
    Broke(String),
}

fn refused(status: u16, words: impl Into<String>) -> Fail {
    Fail::Refused(status, words.into())
}

fn failed(error: Fail) -> (u16, Value) {
    match error {
        Fail::Refused(status, words) => (status, json!({ "error": words })),
        Fail::Broke(words) => (500, json!({ "error": words })),
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| error.to_string())?
}

fn write_file(dir: &str, file: &str, text: &str) -> Result<(), String> {
    use std::fs::{DirBuilder, OpenOptions};

    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(dir).map_err(|error| error.to_string())?;

    let tmp = join(
        &dirname(file),
        &format!(".{}.{:08x}.tmp", basename(file), rand::rng().next_u32()),
    );
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut out = options.open(&tmp).map_err(|error| error.to_string())?;
        out.write_all(text.as_bytes())
            .and_then(|()| out.flush())
            .map_err(|error| error.to_string())?;
        drop(out);
        std::fs::rename(&tmp, file).map_err(|error| error.to_string())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

enum BodyError {
    NotJson,
    NotObject,
    Unheld,
}

fn object_body(body: &[u8]) -> Result<Map<String, Value>, BodyError> {
    match jsjson::parse(&String::from_utf8_lossy(body)) {
        Err(_) => Err(BodyError::Unheld),
        Ok(None) => Err(BodyError::NotJson),
        Ok(Some(Value::Object(fields))) => Ok(fields),
        Ok(Some(_)) => Err(BodyError::NotObject),
    }
}

pub struct Layouts {
    dir: String,
    file: String,
    kept: Mutex<Kept>,
    events: broadcast::Sender<String>,
}

impl Layouts {
    pub fn new(dir: &str, events: broadcast::Sender<String>) -> Layouts {
        let file = join(dir, "screen-layouts.json");
        let raw = jsjson::read_text(&file).ok();
        Layouts {
            dir: dir.into(),
            file,
            kept: Mutex::new(parse_kept(raw.as_deref())),
            events,
        }
    }

    async fn list(&self) -> Vec<Value> {
        let kept = self.kept.lock().await;
        listed(&kept)
    }

    /// Apply one change, persist it, install it in memory and broadcast it in
    /// that order. The lock spans the blocking write, like Bun's promise
    /// chain, so concurrent changes cannot overwrite one another.
    async fn change<T, F>(&self, change: F) -> Result<(Vec<Value>, T), Fail>
    where
        T: Send + 'static,
        F: FnOnce(&Kept) -> Result<(Kept, T), Fail> + Send + 'static,
    {
        let mut held = self.kept.lock().await;
        let (next, out) = change(&held)?;
        let text = format!("{}\n", jsjson::stringify_pretty(&next.value()));
        let dir = self.dir.clone();
        let file = self.file.clone();
        blocking(move || write_file(&dir, &file, &text))
            .await
            .map_err(Fail::Broke)?;
        *held = next;
        let profiles = listed(&held);
        let frame = json!({ "type": "layouts", "profiles": profiles });
        let _ = self.events.send(jsjson::stringify_compact(&frame));
        Ok((listed(&held), out))
    }

    /// One request under `/api/layouts`, with the same statuses and refusal
    /// words as `src/server/layouts.ts`.
    pub async fn handle(
        &self,
        method: &Method,
        path: &str,
        query: &str,
        body: &[u8],
    ) -> (u16, Value) {
        let id = form_urlencoded::parse(query.as_bytes())
            .find(|(key, _)| key == "id")
            .map(|(_, value)| value.into_owned())
            .unwrap_or_default();

        if path == "/api/layouts" && method == Method::GET {
            return (200, json!({ "profiles": self.list().await }));
        }

        if path == "/api/layouts/reset" && method == Method::POST {
            let profiles = self.list().await;
            if find(&profiles, &id).is_none() {
                return (404, json!({ "error": "no such layout" }));
            }
            if !is_preset_id(&id) {
                return (
                    400,
                    json!({ "error": "only a built-in layout resets; delete your own instead" }),
                );
            }
            return match self
                .change(move |current| {
                    let mut next = current.clone();
                    next.presets.shift_remove(&id);
                    Ok((next, ()))
                })
                .await
            {
                Ok((profiles, ())) => (200, json!({ "profiles": profiles })),
                Err(error) => failed(error),
            };
        }

        if path == "/api/layouts" && method == Method::DELETE {
            let profiles = self.list().await;
            if find(&profiles, &id).is_none() {
                return (404, json!({ "error": "no such layout" }));
            }
            if is_preset_id(&id) {
                return (
                    400,
                    json!({ "error": "a built-in layout is reset, not deleted" }),
                );
            }
            return match self
                .change(move |current| {
                    let mut next = current.clone();
                    next.profiles
                        .retain(|profile| profile["id"].as_str() != Some(&id));
                    Ok((next, ()))
                })
                .await
            {
                Ok((profiles, ())) => (200, json!({ "profiles": profiles })),
                Err(error) => failed(error),
            };
        }

        if path != "/api/layouts" || (method != Method::POST && method != Method::PUT) {
            return (404, json!({ "error": "not found" }));
        }

        let body = match object_body(body) {
            Ok(body) => body,
            Err(BodyError::NotJson) => return (400, json!({ "error": "the body is not JSON" })),
            Err(BodyError::NotObject) => {
                return (400, json!({ "error": "the body is an object" }));
            }
            Err(BodyError::Unheld) => {
                return (
                    501,
                    json!({ "error": format!("{method} {path} is not in the Rust port yet") }),
                );
            }
        };

        if method == Method::POST {
            let from = body.get("from").and_then(Value::as_str).map(str::to_owned);
            let fields = if from.is_none() {
                match parse_profile(body.get("profile").unwrap_or(&Value::Null)) {
                    Ok(fields) => Some(fields),
                    Err(error) => return (400, json!({ "error": error })),
                }
            } else {
                None
            };
            return match self
                .change(move |current| {
                    let fields = if let Some(from) = from.as_deref() {
                        let profiles = listed(current);
                        let Some(source) = find(&profiles, from) else {
                            return Err(refused(404, "no such layout to copy"));
                        };
                        let mut fields = source.as_object().cloned().unwrap_or_default();
                        fields.shift_remove("id");
                        fields.shift_remove("builtin");
                        fields.shift_remove("edited");
                        let name = fields
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let copied = format!("{name} copy");
                        let copied = canopy_core::js::slice_units(&copied, 0, Some(60));
                        fields.insert("name".into(), json!(copied));
                        fields
                    } else {
                        fields.clone().unwrap_or_default()
                    };
                    if current.profiles.len() >= MOST {
                        return Err(refused(400, format!("at most {MOST} layouts of your own")));
                    }
                    let id = mint_id();
                    let mut profile = Map::new();
                    profile.insert("id".into(), json!(&id));
                    profile.extend(fields);
                    let mut next = current.clone();
                    next.profiles.push(Value::Object(profile));
                    Ok((next, id))
                })
                .await
            {
                Ok((profiles, id)) => {
                    let profile = find(&profiles, &id).cloned().unwrap_or(Value::Null);
                    (201, json!({ "profile": profile, "profiles": profiles }))
                }
                Err(error) => failed(error),
            };
        }

        let fields = match parse_profile(body.get("profile").unwrap_or(&Value::Null)) {
            Ok(fields) => fields,
            Err(error) => return (400, json!({ "error": error })),
        };
        let profiles = self.list().await;
        if find(&profiles, &id).is_none() {
            return (404, json!({ "error": "no such layout" }));
        }
        let id_for_change = id.clone();
        match self
            .change(move |current| {
                let mut next = current.clone();
                if is_preset_id(&id_for_change) {
                    next.presets
                        .insert(id_for_change.clone(), Value::Object(fields));
                } else {
                    for profile in &mut next.profiles {
                        if profile["id"].as_str() == Some(&id_for_change) {
                            let mut replacement = Map::new();
                            replacement.insert("id".into(), json!(&id_for_change));
                            replacement.extend(fields.clone());
                            *profile = Value::Object(replacement);
                            break;
                        }
                    }
                }
                Ok((next, ()))
            })
            .await
        {
            Ok((profiles, ())) => {
                let profile = find(&profiles, &id).cloned().unwrap_or(Value::Null);
                (200, json!({ "profile": profile, "profiles": profiles }))
            }
            Err(error) => failed(error),
        }
    }
}

async fn route(State(s): State<Arc<AppState>>, method: Method, uri: Uri, body: Bytes) -> Response {
    let (status, answer) = s
        .layouts
        .handle(&method, uri.path(), uri.query().unwrap_or(""), &body)
        .await;
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, BunJson(answer)).into_response()
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/layouts", any(route))
        .route("/api/layouts/reset", any(route))
}
