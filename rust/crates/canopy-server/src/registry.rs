//! The backend's view of the broker agent registry (src/server/registry.ts).
mod cards;
pub(crate) mod follow;
mod scan;

use crate::app::AppState;
use crate::broker::Broker;
use axum::extract::State;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use canopy_core::tailchan::{AgentCard, as_agent_card};
use canopy_core::types::now_ms;
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;

type ListReply = watch::Receiver<Option<Result<(), String>>>;

#[derive(Default)]
struct StateData {
    cards: cards::RegistryCards,
    listing: Option<ListReply>,
    list_failing: bool,
}

#[derive(Default)]
pub(crate) struct Registry {
    data: Arc<Mutex<StateData>>,
    pub(crate) changed: Arc<tokio::sync::Notify>,
    runtime: Mutex<Option<Runtime>>,
}

impl Registry {
    pub(crate) fn list(&self) -> Vec<AgentCard> {
        self.data.lock().unwrap().cards.list()
    }

    pub(crate) fn state_since(&self, id: &str) -> Option<f64> {
        self.data.lock().unwrap().cards.state_since(id)
    }

    /// Reserve a read before returning to the stream loop. All callers that
    /// arrive during that read observe its result, including a failed read.
    fn request_list(&self, broker: &Broker, events: &broadcast::Sender<String>) -> ListReply {
        let mut data = self.data.lock().unwrap();
        if let Some(pending) = &data.listing {
            return pending.clone();
        }
        let (reply, rx) = watch::channel(None);
        data.listing = Some(rx.clone());
        let token = data.cards.begin_relist(now_ms() as f64);
        let shared = self.data.clone();
        let changed = self.changed.clone();
        let broker = broker.clone();
        let events = events.clone();
        tokio::spawn(async move {
            let result = broker.call("/v1/agents?state=all", None).await;
            let mut data = shared.lock().unwrap();
            let outcome = match result {
                Ok(raw) => {
                    let rows: Vec<_> = raw
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(as_agent_card)
                        .collect();
                    let delta = data.cards.finish_relist(token, &rows, now_ms() as f64);
                    send(&events, &changed, delta);
                    data.list_failing = false;
                    Ok(())
                }
                Err(error) => {
                    if !data.list_failing {
                        eprintln!("canopy: registry list: {error}");
                    }
                    data.list_failing = true;
                    Err(error)
                }
            };
            data.listing = None;
            reply.send_replace(Some(outcome));
        });
        rx
    }

    pub(crate) async fn relist(
        &self,
        broker: &Broker,
        events: &broadcast::Sender<String>,
    ) -> Result<(), String> {
        let mut rx = self.request_list(broker, events);
        let outcome = rx
            .wait_for(Option::is_some)
            .await
            .map_err(|_| "registry read ended")?;
        outcome.clone().expect("list has replied")
    }

    pub(crate) fn stop(&self) {
        self.runtime.lock().unwrap().take();
    }
}

struct Runtime {
    follower: Arc<follow::RegistryFollow>,
    tasks: Vec<JoinHandle<()>>,
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.follower.stop();
        for task in &self.tasks {
            task.abort();
        }
    }
}

fn send(
    events: &broadcast::Sender<String>,
    changed: &tokio::sync::Notify,
    delta: cards::RegistryDelta,
) {
    if delta.is_empty() {
        return;
    }
    changed.notify_one();
    let mut event = json!({"type":"registry", "cards":delta.cards});
    if !delta.gone.is_empty() {
        event["gone"] = json!(delta.gone);
    }
    let _ = events.send(canopy_core::jsjson::stringify_compact(&event));
}

pub(crate) fn start(state: &Arc<AppState>) {
    let Some(cfg) = state.broker.config() else {
        return;
    };
    let mut runtime = state.registry.runtime.lock().unwrap();
    if runtime.is_some() {
        return;
    }
    let weak = Arc::downgrade(state);
    let stream = weak.clone();
    let reader = weak.clone();
    let follower = follow::RegistryFollow::new(
        cfg.clone(),
        [canopy_core::tailchan::AGENTS_CHANNEL],
        move |msg| {
            if let Some(s) = weak.upgrade()
                && let Some(card) = canopy_core::tailchan::registry_card(&msg)
            {
                let mut data = s.registry.data.lock().unwrap();
                if let Some(change) = data.cards.on_event(card, now_ms() as f64) {
                    send(
                        &s.events,
                        &s.registry.changed,
                        cards::RegistryDelta {
                            cards: vec![change],
                            gone: vec![],
                        },
                    );
                }
            }
        },
        move |up| {
            if let Some(s) = stream.upgrade() {
                if let Some(health) = s.health.get() {
                    health
                        .hub
                        .report("canopy:registry", crate::health::stream_result(up));
                }
                if up {
                    s.registry.request_list(&s.broker, &s.events);
                }
            }
        },
    );
    follower.start();
    let every = Duration::from_secs(300);
    let timer = tokio::spawn(async move {
        let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticks.tick().await;
            let Some(s) = reader.upgrade() else { return };
            s.registry.request_list(&s.broker, &s.events);
        }
    });
    let mut tasks = vec![timer];
    if std::env::var("CANOPY_AGENT_SCAN").as_deref() != Ok("0")
        && std::env::var("NODE_ENV").as_deref() != Ok("test")
    {
        tasks.push(tokio::spawn(scan::scans(Arc::downgrade(state))));
    }
    *runtime = Some(Runtime { follower, tasks });
}

pub(crate) async fn handle(State(s): State<Arc<AppState>>, method: Method) -> Response {
    let json_response = |status: StatusCode, body: serde_json::Value| {
        (
            status,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            canopy_core::jsjson::stringify_compact(&body),
        )
            .into_response()
    };
    if method != Method::GET {
        return json_response(
            StatusCode::NOT_FOUND,
            json!({"error":format!("no route: {method} /api/registry")}),
        );
    }
    if s.broker.config().is_none() {
        return json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error":crate::gated::NO_BROKER}),
        );
    }
    let listed = s.registry.data.lock().unwrap().cards.listed();
    if !listed && let Err(error) = s.registry.relist(&s.broker, &s.events).await {
        return json_response(StatusCode::BAD_GATEWAY, json!({"error":error}));
    }
    json_response(
        StatusCode::OK,
        json!({"ready":true,"cards":s.registry.list()}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broker::BrokerConfig;
    use axum::{Json, Router, routing::get};

    #[tokio::test]
    async fn concurrent_list_requests_share_one_fetch_and_keep_intervening_events() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let broker = Broker::new(Some(BrokerConfig {
            url: format!("http://{}", listener.local_addr().unwrap()),
            bot: "canopy".into(),
            identity: "human".into(),
            channel: "canopy".into(),
        }));
        let (started, mut calls) = tokio::sync::mpsc::channel(2);
        let release = Arc::new(tokio::sync::Notify::new());
        let resume = release.clone();
        let app = Router::new().route(
            "/v1/agents",
            get(move || {
                let started = started.clone();
                let release = release.clone();
                async move {
                    started.send(()).await.unwrap();
                    release.notified().await;
                    Json(json!([{"id":"held","node":"here","state":"idle","seenAt":1}]))
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let registry = Registry::default();
        let (events, mut frames) = broadcast::channel(2);
        let first = registry.request_list(&broker, &events);
        calls.recv().await.unwrap();
        let mut second = registry.request_list(&broker, &events);
        drop(first);
        let card =
            as_agent_card(&json!({"id":"held","node":"here","state":"lost","seenAt":1})).unwrap();
        assert!(
            registry
                .data
                .lock()
                .unwrap()
                .cards
                .on_event(card, 100.0)
                .is_some()
        );
        resume.notify_one();
        assert_eq!(
            *second.wait_for(Option::is_some).await.unwrap(),
            Some(Ok(()))
        );
        assert_eq!(registry.list()[0].state.as_str(), "lost");
        assert!(frames.try_recv().is_err());
        assert!(calls.try_recv().is_err());
        server.abort();
    }
}
