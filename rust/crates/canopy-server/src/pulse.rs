//! Read this backend's live agent transcripts and publish changed pulses.
use crate::app::AppState;
use canopy_core::activity::{AgentHomes, read_activity};
use canopy_core::agentstatus::{self, AgentPulse, PulseActivity, PulseCard};
use canopy_core::tailchan::AgentCard;
use canopy_core::types::now_ms;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior};

#[derive(Default)]
pub(crate) struct Pulses {
    held: Mutex<Vec<AgentPulse>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl Pulses {
    pub(crate) fn list(&self) -> Vec<AgentPulse> {
        self.held.lock().unwrap().clone()
    }

    fn replace(&self, next: Vec<AgentPulse>) -> Option<Value> {
        let mut held = self.held.lock().unwrap();
        let changed: Vec<_> = next
            .iter()
            .filter(|p| !agentstatus::same_pulse(held.iter().find(|old| old.id == p.id), p))
            .collect();
        let gone: Vec<_> = held
            .iter()
            .filter(|old| !next.iter().any(|p| p.id == old.id))
            .map(|p| &p.id)
            .collect();
        let event = if changed.is_empty() && gone.is_empty() {
            None
        } else {
            let mut event = json!({"type":"pulse","pulses":changed});
            if !gone.is_empty() {
                event["gone"] = json!(gone);
            }
            Some(event)
        };
        *held = next;
        event
    }

    pub(crate) fn stop(&self) {
        for task in self.tasks.lock().unwrap().drain(..) {
            task.abort();
        }
    }
}

async fn read_cards(
    cards: &[AgentCard],
    backend: &str,
    host: &str,
    homes: &AgentHomes,
) -> Vec<AgentPulse> {
    let mut pulses = vec![];
    for card in cards {
        let Some(session) = card.session.as_deref() else {
            continue;
        };
        if !agentstatus::pulsed(card.state, Some(session))
            || card.harness == "other"
            || !canopy_core::awake::own_card(card, backend, host, cards)
        {
            continue;
        }
        let Some(read) = read_activity(&card.harness, session, &card.cwd, homes).await else {
            continue;
        };
        let activity = PulseActivity {
            written_at: read.written_at,
            tool: read.tool.map(|tool| agentstatus::ActivityTool {
                name: tool.name,
                at: tool.at,
            }),
            background: read
                .background
                .into_iter()
                .filter_map(|task| {
                    let kind = match task.kind.as_str() {
                        "shell" => agentstatus::BackgroundKind::Shell,
                        "monitor" => agentstatus::BackgroundKind::Monitor,
                        "agent" => agentstatus::BackgroundKind::Agent,
                        _ => return None,
                    };
                    Some(agentstatus::BackgroundTask {
                        id: task.id,
                        kind,
                        at: task.at,
                        until: task.until,
                    })
                })
                .collect(),
        };
        pulses.push(agentstatus::pulse_of(
            &PulseCard {
                id: card.id.clone(),
                state: card.state,
                started_at: card.started_at as i64,
            },
            &activity,
            now_ms(),
        ));
    }
    pulses
}

async fn schedule(changed: Arc<Notify>, read: Arc<Notify>) {
    let mut timer = tokio::time::interval(Duration::from_secs(15));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let nudge = tokio::time::sleep(Duration::ZERO);
    tokio::pin!(nudge);
    let mut nudged = false;
    loop {
        tokio::select! {
            _ = timer.tick() => read.notify_one(),
            _ = changed.notified() => {
                if !nudged {
                    nudge.as_mut().reset(Instant::now() + Duration::from_millis(1500));
                    nudged = true;
                }
            }
            _ = &mut nudge, if nudged => {
                nudged = false;
                read.notify_one();
            }
        }
    }
}

pub(crate) fn start(state: &Arc<AppState>) {
    if std::env::var("NODE_ENV").as_deref() == Ok("test") {
        return;
    }
    let mut tasks = state.pulses.tasks.lock().unwrap();
    if !tasks.is_empty() {
        return;
    }
    let read = Arc::new(Notify::new());
    tasks.push(tokio::spawn(schedule(
        state.registry.changed.clone(),
        read.clone(),
    )));
    let weak = Arc::downgrade(state);
    tasks.push(tokio::spawn(async move {
        loop {
            read.notified().await;
            let Some(s) = weak.upgrade() else { return };
            let cards = s.registry.list();
            let next =
                read_cards(&cards, &s.backend_name, &s.hostname, &AgentHomes::default()).await;
            if let Some(frame) = s.pulses.replace(next) {
                let _ = s
                    .events
                    .send(canopy_core::jsjson::stringify_compact(&frame));
            }
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use canopy_core::tailchan::as_agent_card;

    #[tokio::test(start_paused = true)]
    async fn nudges_coalesce_and_ticks_during_a_read_request_one_more_pass() {
        use futures_util::FutureExt;
        let changed = Arc::new(Notify::new());
        let read = Arc::new(Notify::new());
        let task = tokio::spawn(schedule(changed.clone(), read.clone()));
        read.notified().await;
        changed.notify_one();
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(1)).await;
        changed.notify_one();
        tokio::task::yield_now().await;
        assert!(read.notified().now_or_never().is_none());
        tokio::time::advance(Duration::from_millis(500)).await;
        read.notified().await;
        for _ in 0..3 {
            tokio::time::advance(Duration::from_secs(15)).await;
            tokio::task::yield_now().await;
        }
        assert!(read.notified().now_or_never().is_some());
        assert!(read.notified().now_or_never().is_none());
        task.abort();
    }

    #[tokio::test]
    async fn local_live_transcripts_publish_changes_once_and_disappearance_once() {
        let scratch = tempfile::tempdir().unwrap();
        let projects = scratch.path().join("projects/repo");
        std::fs::create_dir_all(&projects).unwrap();
        let session = "12345678-1234-1234-1234-123456789abc";
        let file = projects.join(format!("{session}.jsonl"));
        std::fs::write(&file, "").unwrap();
        let homes = AgentHomes {
            claude: Some(scratch.path().to_string_lossy().into_owned()),
            codex: None,
        };
        let make_card = |id, node, state, harness, session| {
            as_agent_card(&json!({
                "id":id, "node":node,"state":state,"harness":harness,"session":session,"seenAt":1
            }))
            .unwrap()
        };
        let cards = vec![
            make_card("mine", "mini", "idle", "claude", Some(session)),
            make_card("away", "remote", "idle", "claude", Some(session)),
            make_card("ended", "mini", "ended", "claude", Some(session)),
            make_card("other", "mini", "idle", "other", Some(session)),
            make_card("no-session", "mini", "working", "claude", None),
        ];
        let reader = Pulses::default();
        let next = read_cards(&cards, "mini", "localhost", &homes).await;
        assert_eq!(
            reader.replace(next.clone()),
            Some(json!({"type":"pulse","pulses":[
                {"id":"mine","shells":0,"monitors":0,"agents":0,"tool":null,"stalledSince":null}
            ]}))
        );
        assert_eq!(reader.replace(next.clone()), None);
        assert_eq!(reader.list(), next);
        std::fs::remove_file(file).unwrap();
        let next = read_cards(&cards, "mini", "localhost", &homes).await;
        assert_eq!(
            reader.replace(next),
            Some(json!({"type":"pulse","pulses":[],"gone":["mine"]}))
        );
        assert!(reader.list().is_empty());
    }
}
