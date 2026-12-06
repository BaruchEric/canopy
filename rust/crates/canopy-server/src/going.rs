//! `GET /api/going`: the open, privacy-limited restart projection.

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use canopy_core::going::going_of;
use canopy_core::runtypes::Run;
use serde_json::{Map, Value, json};
use std::sync::Arc;

use crate::app::AppState;
use crate::routes::{bun_json, not_ported};

/// The live records the TypeScript route hands to `goingOf`.
fn run_projection(run: &Run) -> Value {
    let mut projected = Map::new();
    projected.insert("id".into(), Value::String(run.id.clone()));
    projected.insert("repoId".into(), Value::String(run.repo_id.clone()));
    projected.insert("action".into(), Value::String(run.action.clone()));
    projected.insert("verb".into(), Value::String(run.verb.clone()));
    projected.insert("status".into(), Value::String(run.status.word().into()));
    if let Some(tasks) = &run.tasks {
        projected.insert(
            "tasks".into(),
            Value::Array(
                tasks
                    .iter()
                    .map(|task| {
                        json!({
                            "state": task.get("state").cloned().unwrap_or(Value::Null)
                        })
                    })
                    .collect(),
            ),
        );
    }
    Value::Object(projected)
}

fn live_projection(s: &AppState) -> Value {
    let runs: Vec<Value> = s.runs.runner.list().iter().map(run_projection).collect();
    let flows: Vec<Value> = s
        .flows
        .flows
        .list()
        .into_iter()
        .map(Value::Object)
        .collect();
    let fleets: Vec<Value> = s
        .flows
        .flows
        .fleets()
        .into_iter()
        .map(Value::Object)
        .collect();
    let info = s.landing.info();
    let landing = info
        .get("entries")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    json!({"going": going_of(&runs, &flows, &fleets, landing)})
}

/// `GET /api/going`, open to a caller with no token for the deployment check.
async fn read(State(s): State<Arc<AppState>>) -> Response {
    bun_json(StatusCode::OK, live_projection(&s))
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/going", get(read).fallback(not_ported))
}
