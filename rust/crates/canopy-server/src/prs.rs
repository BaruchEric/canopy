//! Opening a pull request and reading the finished watches (src/server/prs.ts).
//! Live watch reads need the poll loop.

mod create;

use axum::Json;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use canopy_core::js::field;
use canopy_core::jsjson;
use canopy_core::pathx::join;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};

use crate::app::AppState;
use crate::routes::{BodyRefusal, not_ported, object_body};

#[derive(Default)]
pub struct Prs {
    /// None in the cell means a pre-existing watch needs the poll loop.
    records: OnceLock<Option<Mutex<Vec<Value>>>>,
}

impl Prs {
    pub fn holds(&self, id: &str) -> bool {
        self.records
            .get()
            .and_then(Option::as_ref)
            .is_some_and(|records| {
                let list = records.lock().unwrap();
                canopy_core::pr::watch_holds(list.iter().find(|w| w["id"] == id))
            })
    }
}

fn newest_first(list: &mut [Value]) {
    let opened = |w: &Value| w["openedAt"].as_f64();
    list.sort_by(|a, b| {
        opened(b)
            .partial_cmp(&opened(a))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
}

fn publish(s: &AppState, list: &[Value]) {
    let _ = s
        .events
        .send(json!({ "type": "prs", "prs": list }).to_string());
    s.triggers.on_prs(list);
    s.branches.work.recheck();
    if let Some(capacity) = s.capacity.get() {
        capacity.touch();
    }
}

/// The records PrHub.adopt would keep in memory. A list containing an
/// open or swept PR cannot be served until the poll loop is in Rust.
fn read_finished(config_dir: &str) -> Option<Vec<Value>> {
    let dir = join(config_dir, "prs");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Some(vec![]);
    };
    let mut seen = HashSet::new();
    let mut watches = Vec::new();
    // Bun preserves directory order for duplicate ids and tied opening times.
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.ends_with(".json") {
            continue;
        }
        let Ok(text) = jsjson::read_text(&join(&dir, &name)) else {
            continue;
        };
        let Some(Value::Object(mut w)) = jsjson::parse(&text).ok()? else {
            continue;
        };
        let Some(id) = w.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !w.get("number").is_some_and(Value::is_number) || !seen.insert(id.to_owned()) {
            continue;
        }
        let status = w.get("state").and_then(|v| v["status"].as_str());
        if !matches!(status, Some("closed" | "merged"))
            || ["swept", "closeUnread", "fixing"]
                .iter()
                .any(|k| w.contains_key(*k))
        {
            return None;
        }
        // Sorting a malformed timestamp would need JS coercion.
        w.get("openedAt")?.as_f64()?;
        w.shift_remove("rebasing");
        w.shift_remove("checking");
        watches.push(jsjson::to_js(&Value::Object(w)));
    }
    newest_first(&mut watches);
    Some(watches)
}

pub async fn adopt(s: &AppState) {
    let dir = s.config_dir.clone();
    let records = tokio::task::spawn_blocking(move || {
        let records = read_finished(&dir)?;
        (records.is_empty() || crate::work_reads::archived_prs_idle(&dir)).then_some(records)
    })
    .await
    .ok()
    .flatten();
    let _ = s.prs.records.set(records.map(Mutex::new));
}

pub async fn publish_adopted(s: &AppState) {
    if let Some(watches) = watches(s).await {
        publish(s, &watches);
    }
}

async fn watches(s: &AppState) -> Option<Vec<Value>> {
    let dir = s.config_dir.clone();
    let kept = s.landing.keeping();
    let archive = s.prs.records.get();
    let list = match archive {
        Some(known) => known.as_ref()?.lock().unwrap().clone(),
        None => vec![],
    };
    if list.iter().any(|w| canopy_core::pr::watch_holds(Some(w))) {
        return None;
    }
    let check_files = archive.is_none();
    let has_records = !list.is_empty();
    let idle = tokio::task::spawn_blocking(move || {
        if check_files {
            crate::work_reads::pr_watch_idle(&dir, kept)
        } else if has_records {
            crate::work_reads::archived_prs_idle(&dir)
        } else {
            crate::work_reads::pr_sources_idle(&dir, kept)
        }
    })
    .await
    .ok()?;
    (idle && !s.landing.unsure()).then_some(list)
}

/// Manual and automatic opens share the queue, including the duplicate
/// check. Mark the branch before another request can push or create again.
pub async fn open(s: &AppState, id: &str, draft: bool) -> Result<Value, (StatusCode, String)> {
    let _turn = s.landing.pr_open.write().await;
    if !s.landing.keeping() || s.landing.unsure() {
        return Err((
            StatusCode::NOT_IMPLEMENTED,
            "the landing records are unavailable".into(),
        ));
    }
    let records = s
        .prs
        .records
        .get()
        .and_then(Option::as_ref)
        .ok_or_else(|| {
            (
                StatusCode::NOT_IMPLEMENTED,
                "the PR records are unavailable".into(),
            )
        })?;
    let watch = create::create(s, id, draft).await?;
    let branch = field(&watch, "id");
    let list = {
        let mut list = records.lock().unwrap();
        list.retain(|w| w["id"] != branch);
        list.push(watch.clone());
        newest_first(&mut list);
        list.clone()
    };
    let path = join(&join(&s.config_dir, "prs"), &format!("{branch}.json"));
    let text = jsjson::stringify_pretty(&watch);
    // GitHub has already created the PR. As in Bun, log a disk error and
    // keep its number on the branch so a retry cannot create it again.
    match tokio::task::spawn_blocking(move || crate::landing::write_file(&path, Some(&text))).await
    {
        Ok(Ok(())) => {}
        Ok(Err(err)) => eprintln!("prs: {err}"),
        Err(err) => eprintln!("prs: {err}"),
    }
    let number = &watch["number"];
    if let Some(work) = watch["work"].as_str() {
        s.branches.work.link(
            work,
            Some(json!({ "number": number, "url": watch["url"] })),
            None,
        );
        s.branches
            .work
            .note(work, &format!("PR #{number} opened"), "canopy");
    }
    s.landing.mark_pr(&branch, number.as_f64());
    publish(s, &list);
    Ok(watch)
}

fn error(status: StatusCode, words: &str) -> Response {
    (status, Json(json!({ "error": words }))).into_response()
}

pub async fn route(s: &Arc<AppState>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let method = parts.method;
    let uri = parts.uri;
    let path = uri.path();
    if method == Method::GET && path == "/api/prs" {
        return match watches(s).await {
            Some(list) => Json(list).into_response(),
            None => not_ported(method, uri).await,
        };
    }
    if method != Method::POST {
        return error(StatusCode::NOT_FOUND, "not found");
    }
    // Bun.serve's body cap in index.ts is the incubator intake limit
    // (100 MiB plus 1 MiB for the form) plus 1 MiB.
    let Ok(body) = axum::body::to_bytes(body, 102 * 1024 * 1024).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let obj = match object_body(&body) {
        Ok(v) => v,
        Err(BodyRefusal::Malformed) => return error(StatusCode::BAD_REQUEST, "malformed body"),
        Err(BodyRefusal::Unheld) => return not_ported(method, uri).await,
    };
    let Some(run) = obj.get("run").and_then(|v| v.as_str()) else {
        return error(StatusCode::BAD_REQUEST, "run is required");
    };
    let flags: &[&str] = match path {
        "/api/prs/open" => &["draft"],
        "/api/prs/set" => &["autoFix", "autoMerge"],
        "/api/prs/close" | "/api/prs/rebase" => &[],
        _ => return error(StatusCode::NOT_FOUND, "not found"),
    };
    for &flag in flags {
        if obj.get(flag).is_some_and(|v| !v.is_boolean()) {
            return error(
                StatusCode::BAD_REQUEST,
                &format!("{flag} must be true or false"),
            );
        }
    }
    if path == "/api/prs/open" {
        // A client disconnect must not cancel bookkeeping after a successful push or create.
        let state = s.clone();
        let id = run.to_owned();
        let draft = obj.get("draft") == Some(&Value::Bool(true));
        return match tokio::spawn(async move { open(&state, &id, draft).await }).await {
            Ok(Ok(watch)) => (StatusCode::CREATED, Json(watch)).into_response(),
            Ok(Err((StatusCode::NOT_IMPLEMENTED, _))) => not_ported(method, uri).await,
            Ok(Err((status, why))) => error(status, &why),
            Err(err) => error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
        };
    }

    let Some(list) = watches(s).await else {
        return not_ported(method, uri).await;
    };
    let Some(watch) = list
        .iter()
        .find(|w| w["id"] == run)
        .or_else(|| list.iter().find(|w| w["runId"] == run))
    else {
        return error(StatusCode::NOT_FOUND, "no PR by that id");
    };
    if path == "/api/prs/rebase" {
        if crate::branches::branch_busy(s, &field(watch, "id")) {
            return error(
                StatusCode::CONFLICT,
                "a run works on its branch; rebase once it ends",
            );
        }
        let ready = canopy_core::pr::ready_to_rebase(&watch["state"], watch);
        if let Some(why) = ready["why"].as_str() {
            return error(StatusCode::CONFLICT, why);
        }
    }
    not_ported(method, uri).await
}
