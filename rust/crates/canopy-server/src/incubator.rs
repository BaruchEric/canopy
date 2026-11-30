//! Incubator routes from `src/server/incubator.ts`. A server without the
//! flows lock reads this launch root's records afresh on each request.
//! A keeper's stage restoration and writes are still in TypeScript.

use axum::extract::State;
use axum::http::{Method, StatusCode, Uri, header::CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::any};
use canopy_core::jsjson::{self, Unheld};
use canopy_core::pathx::join;
use canopy_core::retro::{offered, parse_improvements};
use canopy_core::sprout::{SproutFiles, inputs_index, is_sprout_id};
use serde_json::{Value, json};
use std::sync::Arc;

use crate::app::AppState;
use crate::routes::{not_ported, param};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Keeping {
    Starting,
    Owner { seeds: Option<Arc<[String]>> },
    ReadOnly { holder: i64 },
}

impl Keeping {
    /// Seed paths that Bun's keeper would take back at startup. A pick in
    /// one of these projects needs the keeper's deployment and source checks.
    pub(crate) fn needs_pick_keeper(&self, path: &str) -> bool {
        match self {
            Self::Owner { seeds: Some(paths) } => paths.iter().any(|p| p == path),
            Self::Owner { seeds: None } => true,
            Self::Starting | Self::ReadOnly { .. } => false,
        }
    }

    fn empty_owner(&self) -> bool {
        matches!(self, Self::Owner { seeds: Some(paths) } if paths.is_empty())
    }

    pub(crate) fn why(&self) -> Option<String> {
        let reason = match self {
            Self::Owner { .. } => return None,
            Self::Starting => "it is still taking its projects back; try again in a moment".into(),
            Self::ReadOnly { holder: 0 } => "it could not lock the flows folder".into(),
            Self::ReadOnly { holder } => {
                format!("canopy pid {holder} keeps it for this config folder")
            }
        };
        Some(format!(
            "this canopy is not keeping the incubator right now: {reason}"
        ))
    }
}

/// The improvements list's offers; a file that will not read is empty.
fn advice_answer(config_dir: &str) -> Option<Value> {
    let Ok(text) = jsjson::read_text(&join(config_dir, "incubator/improvements.json")) else {
        return Some(json!([]));
    };
    match parse_improvements(&text) {
        Err(Unheld) => None,
        Ok(None) => Some(json!([])),
        Ok(Some(entries)) => Some(Value::Array(offered(&entries))),
    }
}

/// The owner may already have requeued a stage or updated a record in memory.
/// Only an empty store can stand in for its live incubator.
fn projects(
    dir: &str,
    root: &str,
    keeping: &Keeping,
    id: Option<&str>,
) -> Option<(StatusCode, Value)> {
    let missing = || (StatusCode::NOT_FOUND, json!({ "error": "no such project" }));
    if id.is_some_and(|id| !is_sprout_id(id)) {
        return Some(missing());
    }
    if matches!(keeping, Keeping::Owner { .. }) {
        return keeping.empty_owner().then(|| {
            if id.is_some() {
                missing()
            } else {
                (StatusCode::OK, json!([]))
            }
        });
    }
    let store = SproutFiles::new(root, &join(dir, "incubator"));
    let mut records = store.list().ok()?;
    if let Some(id) = id {
        let Some(s) = records.into_iter().find(|s| s["id"] == id) else {
            return Some(missing());
        };
        let index = inputs_index(s["inputs"].as_array()?).ok()?;
        let detail = json!({ "sprout": s, "brief": null, "intent": null, "inputsIndex": index, "research": null, "retro": null });
        return Some((StatusCode::OK, detail));
    }
    // Records arrive in directory-name order. Bun's stable sort preserves
    // that order for projects created in the same millisecond.
    records.sort_by(|a, b| {
        b["createdAt"]
            .as_f64()
            .partial_cmp(&a["createdAt"].as_f64())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    Some((StatusCode::OK, Value::Array(records)))
}

fn stages(keeping: &Keeping, runtime: &crate::stages::StageRuntime) -> Option<Value> {
    if matches!(keeping, Keeping::Owner { .. }) && !keeping.empty_owner() {
        return None;
    }
    Some(runtime.stages_now(keeping.why(), None))
}

async fn route(State(s): State<Arc<AppState>>, method: Method, uri: Uri) -> Response {
    let keeping = s.incubator.read().await.clone();
    if method != Method::GET {
        return match keeping.why() {
            Some(reason) => (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "error": reason })),
            )
                .into_response(),
            None => not_ported(method, uri).await,
        };
    }
    let target = uri.clone();
    let result = tokio::task::spawn_blocking(move || {
        let (status, value) = match target.path() {
            "/api/incubator" => projects(&s.config_dir, &s.root, &keeping, None)?,
            "/api/incubator/one" => {
                let id = param(&target, "id").unwrap_or_default();
                projects(&s.config_dir, &s.root, &keeping, Some(&id))?
            }
            "/api/incubator/advice" => (StatusCode::OK, advice_answer(&s.config_dir)?),
            "/api/incubator/stages" => (StatusCode::OK, stages(&keeping, &s.stages)?),
            _ if !matches!(keeping, Keeping::Owner { .. }) => {
                (StatusCode::NOT_FOUND, json!({ "error": "not found" }))
            }
            _ => return None,
        };
        Some((status, jsjson::stringify_compact(&value)))
    })
    .await;
    match result {
        Ok(Some((status, body))) => {
            (status, [(CONTENT_TYPE, "application/json")], body).into_response()
        }
        _ => not_ported(method, uri).await,
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/incubator", any(route))
        .route("/api/incubator/", any(route))
        .route("/api/incubator/{*rest}", any(route))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> (tempfile::TempDir, String) {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().to_str().unwrap().to_string();
        (t, p)
    }

    fn put(base: &str, rel: &str, text: &str) {
        let path = std::path::Path::new(base).join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn advice_is_the_improvements_lists_offers_and_a_broken_file_is_none() {
        let (_t, c) = dir();
        assert_eq!(advice_answer(&c), Some(json!([])));
        put(&c, "incubator/improvements.json", "{");
        assert_eq!(advice_answer(&c), Some(json!([])));
        put(
            &c,
            "incubator/improvements.json",
            r#"{"entries":{"k":{"key":"k","lesson":"a  lesson","from":[{"id":"sp_1","title":"One","at":4}]}}}"#,
        );
        assert_eq!(
            advice_answer(&c).unwrap().to_string(),
            r#"[{"key":"k","lesson":"a lesson","count":1,"titles":["One"],"lastAt":4}]"#
        );
    }

    #[test]
    fn stages_report_which_server_keeps_the_projects() {
        let empty = Keeping::Owner {
            seeds: Some(Arc::from([])),
        };
        let rt_off = crate::stages::StageRuntime::new(None, false);
        let rt_uniso = crate::stages::StageRuntime::new(None, true);
        let rt_runner = crate::stages::StageRuntime::new(Some("/tmp/unused.sock".into()), false);
        let off = stages(&empty, &rt_off).unwrap();
        assert_eq!(
            off.to_string(),
            r#"{"isolated":false,"mode":"off","waiting":null,"unfenced":null,"login":null,"notKeeping":null}"#
        );
        assert_eq!(stages(&empty, &rt_uniso).unwrap()["mode"], "unisolated");
        assert_eq!(stages(&empty, &rt_runner).unwrap()["mode"], "runner");
        assert_eq!(stages(&empty, &rt_runner).unwrap()["isolated"], false);
        assert!(stages(&Keeping::Owner { seeds: None }, &rt_off).is_none());
        for (keeping, reason) in [
            (
                Keeping::Starting,
                "it is still taking its projects back; try again in a moment",
            ),
            (
                Keeping::ReadOnly { holder: 42 },
                "canopy pid 42 keeps it for this config folder",
            ),
            (
                Keeping::ReadOnly { holder: 0 },
                "it could not lock the flows folder",
            ),
        ] {
            assert_eq!(
                stages(&keeping, &rt_off).unwrap()["notKeeping"],
                format!("this canopy is not keeping the incubator right now: {reason}")
            );
        }
    }
}
