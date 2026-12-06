//! Keep-awake routes and the count of working runs and local agent cards.
use crate::app::AppState;
use crate::routes::bun_json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use canopy_core::awake::{Awake, working_count};
use canopy_core::types::AWAKE_MODES;
use serde::Deserialize;
use serde_json::json;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

pub(crate) struct KeepAwake {
    hold: Awake,
    writes: Arc<tokio::sync::Mutex<()>>,
    watcher: Mutex<Option<JoinHandle<()>>>,
}

impl KeepAwake {
    pub(crate) fn new(mode: &str, events: broadcast::Sender<String>) -> Self {
        Self {
            hold: Awake::new(
                mode,
                Arc::new(move |info| {
                    let _ = events.send(canopy_core::jsjson::stringify_compact(
                        &json!({"type":"awake","awake":info}),
                    ));
                }),
            ),
            writes: Default::default(),
            watcher: Default::default(),
        }
    }

    pub(crate) fn stop(&self) {
        if let Some(task) = self.watcher.lock().unwrap().take() {
            task.abort();
        }
        self.hold.stop();
    }
}

pub(crate) fn start(s: &Arc<AppState>) {
    let mut watcher = s.awake.watcher.lock().unwrap();
    if watcher.is_some() {
        return;
    }
    let mut events = s.events.subscribe();
    recount(s);
    if std::env::var("NODE_ENV").as_deref() != Ok("test") {
        s.awake.hold.start();
    }
    let weak = Arc::downgrade(s);
    *watcher = Some(tokio::spawn(async move {
        #[derive(Deserialize)]
        struct Frame<'a> {
            #[serde(rename = "type")]
            kind: &'a str,
        }
        loop {
            match events.recv().await {
                Ok(frame) => {
                    if !serde_json::from_str::<Frame>(&frame)
                        .is_ok_and(|e| matches!(e.kind, "run" | "run-gone" | "registry"))
                    {
                        continue;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return,
            }
            let Some(s) = weak.upgrade() else { return };
            recount(&s);
        }
    }));
}

fn recount(s: &AppState) {
    let runs = s.runs.runner.list();
    s.awake.hold.set_working(working_count(
        runs.iter().map(|r| r.status.word()),
        &s.registry.list(),
        &s.backend_name,
        &s.hostname,
    ));
}

pub(crate) async fn read(State(s): State<Arc<AppState>>) -> Response {
    bun_json(StatusCode::OK, json!(s.awake.hold.status()))
}

pub(crate) async fn write(State(s): State<Arc<AppState>>, body: Bytes) -> Response {
    let value = match crate::runs::json_body(&body) {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let error = |status, message: String| bun_json(status, json!({"error":message}));
    if value.is_null() {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "null is not an object (evaluating 'b.mode')".into(),
        );
    }
    let Some(mode) = value["mode"]
        .as_str()
        .filter(|mode| AWAKE_MODES.contains(mode))
    else {
        return error(
            StatusCode::BAD_REQUEST,
            format!("mode must be one of {}", AWAKE_MODES.join(", ")),
        );
    };
    let dir = s.config_dir.clone();
    let mode = mode.to_owned();
    let turn = s.awake.writes.clone().lock_owned().await;
    // Finish an accepted save and mode change together if the caller disconnects.
    let saved = tokio::task::spawn_blocking(move || {
        let _turn = turn;
        canopy_core::store::with_config_at(&dir, |raw| {
            raw["awake"] = json!(mode);
            Ok(())
        })?;
        s.awake.hold.set_mode(&mode);
        Ok::<_, String>(s.awake.hold.status())
    })
    .await;
    match saved {
        Ok(Ok(info)) => bun_json(StatusCode::OK, json!(info)),
        Ok(Err(message)) => error(StatusCode::INTERNAL_SERVER_ERROR, message),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}
