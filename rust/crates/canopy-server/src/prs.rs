//! The PR watch's routes and the local checks before opening a PR
//! (src/server/prs.ts). A ready branch on GitHub still needs the watch's
//! create and poll loop. Stop before pushing that branch.

use axum::Json;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use canopy_core::exec::git;
use canopy_core::js::field;
use canopy_core::jsjson;
use canopy_core::pathx::join;
use canopy_core::remote::{is_github, parse_remote};
use canopy_core::worktree::{dirty_files, push_remote};
use serde_json::{Value, json};
use std::collections::HashSet;

use crate::app::AppState;
use crate::routes::{BodyRefusal, not_ported, object_body};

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
        let opened = w.get("openedAt")?.as_f64()?;
        w.shift_remove("rebasing");
        w.shift_remove("checking");
        watches.push((opened, jsjson::to_js(&Value::Object(w))));
    }
    watches.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    Some(watches.into_iter().map(|(_, w)| w).collect())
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
    if s.prs.set(records).is_ok()
        && let Some(watches) = watches(s).await
    {
        let _ = s
            .events
            .send(json!({"type":"prs","prs":watches}).to_string());
        s.triggers.on_prs(watches);
    }
}

async fn watches(s: &AppState) -> Option<&[Value]> {
    let dir = s.config_dir.clone();
    let kept = s.landing.keeping();
    let archive = s.prs.get();
    let records = match archive {
        Some(known) => known.as_deref()?,
        None => &[],
    };
    let check_files = archive.is_none();
    let has_records = !records.is_empty();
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
    (idle && !s.landing.unsure()).then_some(records)
}

/// The checks shared by an explicit open and an automatically settled
/// branch. None means the next step is GitHub authentication.
pub(crate) async fn open_refusal(s: &AppState, id: &str) -> Option<(StatusCode, String)> {
    let Some(rec) = s.landing.record(id) else {
        return Some((StatusCode::NOT_FOUND, "no branch run by that id".into()));
    };
    let why = if rec.get("pr").is_some() {
        format!("it opened PR #{} already", field(&rec, "pr"))
    } else if crate::branches::run_going(s, &field(&rec, "runId")) {
        "the run is still going; open its PR once it ends".into()
    } else if rec["state"] != "ready" {
        format!(
            "only a ready run opens a PR; this one is {}",
            field(&rec, "state")
        )
    } else if let Some(held) = s.landing.queue_hold(&field(&rec, "id")) {
        format!("{held}; a run lands or opens a PR, never both")
    } else if !dirty_files(&field(&rec, "dir"))
        .await
        .is_ok_and(|files| files.is_empty())
    {
        "its worktree has changes not committed".into()
    } else {
        let repo = field(&rec, "repoPath");
        match push_remote(&repo, &field(&rec, "target")).await {
            None => "its repo has no remote to push to".into(),
            Some(remote) => {
                let url = git(&repo, &["remote", "get-url", &remote]).await;
                if url.code == 0 && parse_remote(&url.stdout).is_some_and(|r| is_github(&r.host)) {
                    return None;
                }
                format!("its remote {remote} is not on GitHub")
            }
        }
    };
    Some((StatusCode::CONFLICT, why))
}

fn error(status: StatusCode, words: &str) -> Response {
    (status, Json(json!({ "error": words }))).into_response()
}

pub async fn route(s: &AppState, req: Request) -> Response {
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
        if s.landing.keeping()
            && !s.landing.unsure()
            && let Some((status, why)) = open_refusal(s, run).await
        {
            return error(status, &why);
        }
        return not_ported(method, uri).await;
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
