//! Report this machine's process cards, keeping CPU samples between scans.
use crate::app::AppState;
use crate::broker::Broker;
use canopy_core::agentscan::{self, AgentProc, CpuSample, SCAN_EVERY};
use canopy_core::types::{Repo, now_ms};
use std::collections::HashMap;
use std::sync::Weak;
use std::time::Duration;
use tokio::time::Instant;

pub(super) async fn scans(state: Weak<AppState>) {
    let start = Instant::now();
    let every = Duration::from_millis(SCAN_EVERY);
    tokio::time::sleep_until(start + every.min(Duration::from_secs(3))).await;
    let mut samples = HashMap::<u32, CpuSample>::new();
    let mut failing = false;
    loop {
        let Some(s) = state.upgrade() else { return };
        let procs = agentscan::scan_procs().await;
        let body = scan(
            &mut samples,
            &procs,
            &s.result.read().await.repos,
            now_ms(),
            agentscan::in_container(),
        );
        match post(&s.broker, &body).await {
            Ok(_) => failing = false,
            Err(error) => {
                if !failing {
                    eprintln!("canopy: agent scan: {error}");
                }
                failing = true;
            }
        }
        drop(s);
        // A timer that fired during the pending scan shared that pass.
        // Resume at the next scheduled tick without an extra catch-up post.
        let elapsed = start.elapsed().as_millis();
        let until_next = every.as_millis() - elapsed % every.as_millis();
        tokio::time::sleep(Duration::from_millis(until_next as u64)).await;
    }
}

fn scan(
    samples: &mut HashMap<u32, CpuSample>,
    procs: &[AgentProc],
    repos: &[Repo],
    now: i64,
    container: bool,
) -> agentscan::ScanBody {
    let reading = agentscan::scan_states(samples, procs, now);
    *samples = reading.next;
    let platform = if cfg!(target_os = "macos") {
        "darwin"
    } else {
        std::env::consts::OS
    };
    agentscan::scan_body(procs, repos, container, platform, &reading.states)
}

async fn post(broker: &Broker, body: &agentscan::ScanBody) -> Result<(), String> {
    let json = serde_json::to_string(body).map_err(|e| e.to_string())?;
    broker.call("/v1/agents/scan", Some(json)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broker::BrokerConfig;
    use axum::{Json, Router, http::HeaderMap, routing::post as http_post};
    use serde_json::{Value, json};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn posts_scanned_processes_as_the_bot_using_cpu_since_the_previous_post() {
        let (observed, mut bodies) = tokio::sync::mpsc::channel(2);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new().route(
            "/v1/agents/scan",
            http_post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let tx = observed.clone();
                async move {
                    assert_eq!(headers["x-tailchan-as"], "test-bot");
                    tx.send(body).await.unwrap();
                    Json(json!({"cards":1,"ended":0}))
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let broker = Broker::new(Some(BrokerConfig {
            url,
            identity: "viewer".into(),
            bot: "test-bot".into(),
            channel: "canopy".into(),
        }));
        let mut samples = HashMap::new();
        let mut agent = AgentProc {
            pid: 42,
            ppid: 1,
            harness: "claude".into(),
            cwd: "/fixture/src".into(),
            started_at: 10,
            tree: None,
        };
        for (now, cpu, expected) in [(1000, 5, "idle"), (2000, 205, "working")] {
            agent.tree = Some(HashMap::from([(42, cpu)]));
            post(
                &broker,
                &scan(&mut samples, std::slice::from_ref(&agent), &[], now, true),
            )
            .await
            .unwrap();
            let body = bodies.recv().await.unwrap();
            assert_eq!(body["container"], true);
            assert_eq!(
                body["procs"],
                json!([{"pid":42,"harness":"claude","cwd":"/fixture/src","startedAt":10,"state":expected}])
            );
        }
        server.abort();
    }
}
