//! Focused ranger-supervisor coverage on a disposable tmux stand-in.
//!
//! The script below records only the session lifecycle. It never starts a
//! harness or connects to a broker, so these tests exercise the supervisor's
//! state transitions and durable record without depending on a host tmux or a
//! live agent.

use super::*;
use crate::app::{AppState, Setup, about};
use crate::gated::Gates;
use crate::people::People;
use crate::terms::{Terms, TermsSetup};
use canopy_auth::CallerBook;
use canopy_core::store::CanopyConfig;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tempfile::TempDir;

/// A fake tmux command line. The first argument is the scratch directory and
/// the second is the tmux subcommand; the remaining arguments are the normal
/// `canopy_core::tmux` arguments.
const FAKE_TMUX: &str = r#"#!/bin/sh
scratch="$1"
command="$2"
shift 2
session=""

case "$command" in
  list-sessions)
    touch "$scratch/list.entered"
    while [ -f "$scratch/list.wait" ]; do sleep 0.005; done
    if [ -f "$scratch/session" ]; then
      session=$(cat "$scratch/session")
      now=$(date +%s)
      printf '%s\t1\t0\t\t%s\t%s\n' "$session" "$now" "$now"
    fi
    ;;
  has-session)
    test -f "$scratch/session"
    ;;
  new-session)
    touch "$scratch/new.entered"
    while [ -f "$scratch/new.wait" ]; do sleep 0.005; done
    while [ "$#" -gt 0 ]; do
      if [ "$1" = "-s" ]; then
        session="$2"
        shift 2
      else
        shift
      fi
    done
    printf '%s' "$session" > "$scratch/session"
    ;;
  respawn-pane)
    touch "$scratch/respawn.entered"
    while [ -f "$scratch/respawn.wait" ]; do sleep 0.005; done
    while [ "$#" -gt 0 ]; do
      if [ "$1" = "-t" ]; then
        session="$2"
        shift 2
      else
        shift
      fi
    done
    printf '%s' "$session" > "$scratch/session"
    printf '%s\n' "$session" >> "$scratch/respawns"
    ;;
  kill-session)
    rm -f "$scratch/session"
    ;;
  capture-pane)
    if [ -f "$scratch/screen" ]; then cat "$scratch/screen"; fi
    ;;
  *)
    :
    ;;
esac
"#;

struct Fixture {
    _scratch: TempDir,
    tmux_dir: PathBuf,
    state: Arc<AppState>,
    has_claude: Arc<AtomicBool>,
}

impl Fixture {
    async fn new() -> Fixture {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("root");
        let config_dir = scratch.path().join("config");
        let tmux_dir = scratch.path().join("tmux");
        std::fs::create_dir_all(root.join("app/.git")).unwrap();
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::create_dir_all(&tmux_dir).unwrap();
        let tmux = scratch.path().join("tmux.sh");
        std::fs::write(&tmux, FAKE_TMUX).unwrap();

        let raw = json!({
            "ranger": {
                "on": true,
                "profile": null,
                "handle": null,
                "telegram": false,
                "fresh": {"daily": null, "maxMb": null},
                "home": "own"
            }
        });
        let config_raw = raw.clone();
        let has_claude = Arc::new(AtomicBool::new(true));
        let harness_flag = has_claude.clone();
        let root_string = root.to_string_lossy().into_owned();
        let config_string = config_dir.to_string_lossy().into_owned();
        let people = Arc::new(People::new(&config_string));
        let state = Arc::new(
            AppState::start(Setup {
                root: root_string,
                config_dir: config_string.clone(),
                about: about("/ranger-test"),
                config: Box::new(move || {
                    Ok(CanopyConfig {
                        max_depth: 4.0,
                        ignore: vec![],
                        raw: config_raw.clone(),
                    })
                }),
                harnesses: Box::new(move || {
                    if harness_flag.load(Ordering::Acquire) {
                        vec!["claude"]
                    } else {
                        vec![]
                    }
                }),
                people,
                gates: Gates {
                    tmux: true,
                    chan: false,
                    voice: false,
                    evaluator: false,
                },
            })
            .await
            .unwrap(),
        );

        let book = Arc::new(CallerBook::open(scratch.path().join("callers.json")));
        let base = vec![
            "/bin/sh".to_string(),
            tmux.to_string_lossy().into_owned(),
            tmux_dir.to_string_lossy().into_owned(),
        ];
        let terms = Terms::new(TermsSetup {
            tmux: Some(base),
            shell: "/bin/sh".into(),
            env: vec![("PATH".into(), "/bin:/usr/bin".into())],
            book,
            api_url: None,
            agent_line: None,
        });
        assert!(state.shells.set(Arc::new(terms)).is_ok());
        Fixture {
            _scratch: scratch,
            tmux_dir,
            state,
            has_claude,
        }
    }

    async fn launch(&self, kind: Launch) {
        let state = self.state.clone();
        let mut supervisor = state.ranger.supervisor.lock().await;
        supervisor.launch(&state, kind).await.unwrap();
    }

    async fn supervisor_record(&self) -> Value {
        let bytes = tokio::fs::read(self.state.ranger.dir.join("state.json"))
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }
}

async fn wait_for(path: &Path) {
    for _ in 0..400 {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("timed out waiting for {}", path.display());
}

#[tokio::test]
async fn retry_backoff_and_gave_up_record_survive_reload() {
    let fixture = Fixture::new().await;
    fixture.launch(Launch::Start).await;

    // Removing the marker is the fake tmux equivalent of a dead pane. Each
    // retry is forced due after the supervisor has persisted its real
    // exponential-backoff deadline; no wall-clock sleep is needed here.
    for failure in 1..=5 {
        std::fs::remove_file(fixture.tmux_dir.join("session")).unwrap();
        {
            let state = fixture.state.clone();
            let mut supervisor = state.ranger.supervisor.lock().await;
            supervisor.tick(&state).await.unwrap();
            assert_eq!(supervisor.record["fails"], failure);
            if failure < 5 {
                assert_eq!(supervisor.view.state, "backoff");
                assert!(supervisor.retry_at().is_some());
                supervisor.retry = Some((0, Launch::Retry));
                supervisor.view.retry_at = Some(0);
                supervisor.retry_due(&state).await.unwrap();
                assert!(supervisor.view.live);
            } else {
                assert_eq!(supervisor.view.state, "gave-up");
                assert!(supervisor.record["gaveUp"] == true);
                assert!(supervisor.retry_at().is_none());
            }
        }
        let saved = fixture.supervisor_record().await;
        assert_eq!(saved["fails"], failure);
        if failure == 5 {
            assert_eq!(saved["gaveUp"], true);
        }
    }

    // A fresh supervisor reads the durable record and presents the same
    // gave-up state without relying on in-memory retry fields.
    let state = fixture.state.clone();
    let settings = state.ranger.supervisor.lock().await.settings.clone();
    let mut restored = Supervisor::new(settings);
    restored.tick(&state).await.unwrap();
    assert_eq!(restored.view.state, "gave-up");
    assert_eq!(restored.record["gaveUp"], true);
    assert_eq!(restored.record["fails"], 5);
    state.stop().await;
}

#[tokio::test]
async fn trust_prompt_and_held_restart_use_supervisor_states() {
    let fixture = Fixture::new().await;
    fixture.launch(Launch::Start).await;
    std::fs::write(
        fixture.tmux_dir.join("screen"),
        "  No, exit\n   Yes, I trust this folder\n",
    )
    .unwrap();

    {
        let state = fixture.state.clone();
        let mut supervisor = state.ranger.supervisor.lock().await;
        supervisor.tick(&state).await.unwrap();
        assert_eq!(supervisor.view.state, "trust");
        assert!(supervisor.view.why.as_deref().unwrap().contains("trust"));

        std::fs::write(fixture.tmux_dir.join("screen"), "welcome\n").unwrap();
        supervisor.tick(&state).await.unwrap();
        assert_eq!(supervisor.view.state, "running");
        assert!(!supervisor.trust);

        // The old pane remains live while a requested restart is refused by
        // the same no-Claude path used by the production launch.
        fixture.has_claude.store(false, Ordering::Release);
        supervisor.launch(&state, Launch::Restart).await.unwrap();
        assert_eq!(supervisor.view.state, "no-claude");
        assert!(
            supervisor
                .view
                .why
                .as_deref()
                .is_some_and(|why| why.ends_with("(it still runs as before)"))
        );
        assert!(supervisor.held.is_some());
        assert_eq!(
            supervisor.retry.map(|(_, kind)| kind),
            Some(Launch::Restart)
        );

        // Once the harness is available again, the held restart is retried
        // against the same submitted pane and releases the held explanation.
        fixture.has_claude.store(true, Ordering::Release);
        supervisor.retry = Some((0, Launch::Restart));
        supervisor.retry_due(&state).await.unwrap();
        assert!(supervisor.view.live);
        assert_eq!(supervisor.view.state, "running");
        assert!(supervisor.held.is_none());
    }
    fixture.state.stop().await;
}

#[tokio::test]
async fn turning_off_during_new_session_kills_the_submitted_pane() {
    let fixture = Fixture::new().await;
    std::fs::write(fixture.tmux_dir.join("new.wait"), "wait").unwrap();
    let state = fixture.state.clone();
    let launching = tokio::spawn(async move {
        let mut supervisor = state.ranger.supervisor.lock().await;
        supervisor.launch(&state, Launch::Start).await
    });
    wait_for(&fixture.tmux_dir.join("new.entered")).await;
    fixture.state.ranger.enabled.store(false, Ordering::Release);
    std::fs::remove_file(fixture.tmux_dir.join("new.wait")).unwrap();
    launching.await.unwrap().unwrap();

    assert!(!fixture.tmux_dir.join("session").exists());
    let supervisor = fixture.state.ranger.supervisor.lock().await;
    assert!(!supervisor.view.live);
    drop(supervisor);
    fixture.state.stop().await;
}

#[tokio::test]
async fn shutdown_during_fresh_respawn_keeps_submitted_record_and_pane() {
    let fixture = Fixture::new().await;
    fixture.launch(Launch::Start).await;
    let old = fixture.supervisor_record().await["session"]
        .as_str()
        .unwrap()
        .to_string();

    // The initial launch also respawned the placeholder; wait for the marker
    // belonging to this fresh launch, not that earlier command.
    std::fs::remove_file(fixture.tmux_dir.join("respawn.entered")).unwrap();
    std::fs::write(fixture.tmux_dir.join("respawn.wait"), "wait").unwrap();
    let state = fixture.state.clone();
    let launching = tokio::spawn(async move {
        let mut supervisor = state.ranger.supervisor.lock().await;
        supervisor.launch(&state, Launch::Fresh).await
    });
    wait_for(&fixture.tmux_dir.join("respawn.entered")).await;

    // AppState::stop publishes the shutdown signal while the command is in
    // flight. The supervisor deliberately keeps the submitted pane and its
    // record available for the next server to adopt.
    fixture.state.stop().await;
    std::fs::remove_file(fixture.tmux_dir.join("respawn.wait")).unwrap();
    launching.await.unwrap().unwrap();

    assert!(fixture.tmux_dir.join("session").exists());
    let saved = fixture.supervisor_record().await;
    assert_ne!(saved["session"].as_str(), Some(old.as_str()));
    assert!(saved["startedAt"].as_i64().is_some());
    let supervisor = fixture.state.ranger.supervisor.lock().await;
    assert!(supervisor.view.live);
}

#[tokio::test]
async fn queued_fresh_then_restart_runs_in_order_after_the_current_launch() {
    let fixture = Fixture::new().await;
    fixture.launch(Launch::Start).await;
    let old = fixture.supervisor_record().await["session"]
        .as_str()
        .unwrap()
        .to_string();

    // Hold the fresh respawn while a restart request queues behind the same
    // supervisor mutex. The fake records each completed respawn's target.
    std::fs::remove_file(fixture.tmux_dir.join("respawn.entered")).unwrap();
    std::fs::write(fixture.tmux_dir.join("respawn.wait"), "wait").unwrap();
    let state = fixture.state.clone();
    let fresh = tokio::spawn(async move {
        let mut supervisor = state.ranger.supervisor.lock().await;
        supervisor.launch(&state, Launch::Fresh).await
    });
    wait_for(&fixture.tmux_dir.join("respawn.entered")).await;

    let state = fixture.state.clone();
    let restart = tokio::spawn(async move {
        let mut supervisor = state.ranger.supervisor.lock().await;
        supervisor.launch(&state, Launch::Restart).await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    let before = tokio::fs::read_to_string(fixture.tmux_dir.join("respawns"))
        .await
        .unwrap();
    assert_eq!(before.lines().count(), 1);

    std::fs::remove_file(fixture.tmux_dir.join("respawn.wait")).unwrap();
    fresh.await.unwrap().unwrap();
    let fresh_record = fixture.supervisor_record().await;
    let fresh_session = fresh_record["session"].as_str().unwrap().to_string();
    restart.await.unwrap().unwrap();

    let respawns = tokio::fs::read_to_string(fixture.tmux_dir.join("respawns"))
        .await
        .unwrap();
    let sessions: Vec<_> = respawns.lines().collect();
    assert_eq!(sessions.len(), 3);
    // tmux respawns the fixed ranger pane; the conversation UUID lives in
    // the submitted command and durable record, not in the pane target.
    assert_eq!(sessions[1], sessions[2]);
    let saved = fixture.supervisor_record().await;
    assert_ne!(fresh_session, old);
    assert_eq!(saved["session"].as_str(), Some(fresh_session.as_str()));
    fixture.state.stop().await;
}

#[tokio::test]
async fn turning_off_during_respawn_waits_and_removes_the_submitted_pane() {
    let fixture = Fixture::new().await;
    fixture.launch(Launch::Start).await;
    std::fs::remove_file(fixture.tmux_dir.join("respawn.entered")).unwrap();
    std::fs::write(fixture.tmux_dir.join("respawn.wait"), "wait").unwrap();

    let state = fixture.state.clone();
    let restarting = tokio::spawn(async move {
        let mut supervisor = state.ranger.supervisor.lock().await;
        supervisor.launch(&state, Launch::Restart).await
    });
    wait_for(&fixture.tmux_dir.join("respawn.entered")).await;

    // patch() publishes the off gate before waiting for the supervisor lock;
    // start_pane must return without recording a new death, then patch owns
    // the lock and performs the final end/kill.
    let state = fixture.state.clone();
    let turning_off = tokio::spawn(async move { patch(&state, &json!({"on": false})).await });
    for _ in 0..100 {
        if !fixture.state.ranger.enabled.load(Ordering::Acquire) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert!(!fixture.state.ranger.enabled.load(Ordering::Acquire));
    std::fs::remove_file(fixture.tmux_dir.join("respawn.wait")).unwrap();

    assert!(restarting.await.unwrap().is_ok());
    assert!(turning_off.await.unwrap().is_ok());
    let supervisor = fixture.state.ranger.supervisor.lock().await;
    assert_eq!(supervisor.view.state, "off");
    assert!(!supervisor.view.live);
    assert!(supervisor.record["fails"].is_null());
    drop(supervisor);
    assert!(!fixture.tmux_dir.join("session").exists());
    assert!(!fixture.state.ranger.enabled.load(Ordering::Acquire));
    fixture.state.stop().await;
}

#[tokio::test]
async fn delayed_tick_list_does_not_duplicate_a_queued_start() {
    let fixture = Fixture::new().await;
    std::fs::write(fixture.tmux_dir.join("list.wait"), "wait").unwrap();
    let state = fixture.state.clone();
    let ticking = tokio::spawn(async move {
        let mut supervisor = state.ranger.supervisor.lock().await;
        supervisor.tick(&state).await
    });
    wait_for(&fixture.tmux_dir.join("list.entered")).await;

    // The explicit start waits behind the real tick's delayed tmux list. The
    // tick must not submit a second respawn once the queued request returns.
    let state = fixture.state.clone();
    let requested = tokio::spawn(async move {
        let mut supervisor = state.ranger.supervisor.lock().await;
        supervisor.launch(&state, Launch::Start).await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    std::fs::remove_file(fixture.tmux_dir.join("list.wait")).unwrap();
    ticking.await.unwrap().unwrap();
    requested.await.unwrap().unwrap();

    let respawns = tokio::fs::read_to_string(fixture.tmux_dir.join("respawns"))
        .await
        .unwrap();
    assert_eq!(respawns.lines().count(), 1);
    let supervisor = fixture.state.ranger.supervisor.lock().await;
    assert_eq!(supervisor.view.state, "running");
    assert!(supervisor.view.live);
    assert_eq!(
        supervisor.pane.as_ref().map(|p| p.term_id.as_str()),
        Some(fixture.state.ranger.term.as_str())
    );
    assert!(supervisor.record["session"].is_string());
    drop(supervisor);
    fixture.state.stop().await;
}

#[tokio::test]
async fn reshaping_settings_during_start_keeps_enabled_and_restarts_after_it() {
    let fixture = Fixture::new().await;
    std::fs::write(fixture.tmux_dir.join("respawn.wait"), "wait").unwrap();
    let state = fixture.state.clone();
    let starting = tokio::spawn(async move {
        let mut supervisor = state.ranger.supervisor.lock().await;
        supervisor.launch(&state, Launch::Start).await
    });
    wait_for(&fixture.tmux_dir.join("respawn.entered")).await;

    let state = fixture.state.clone();
    let changing =
        tokio::spawn(async move { patch(&state, &json!({"handle": "ranger-alt"})).await });
    let mut patch_waiting = false;
    for _ in 0..100 {
        if fixture.state.ranger.patch_settings.try_lock().is_err() {
            patch_waiting = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert!(patch_waiting);
    assert!(fixture.state.ranger.enabled.load(Ordering::Acquire));
    std::fs::remove_file(fixture.tmux_dir.join("respawn.wait")).unwrap();

    starting.await.unwrap().unwrap();
    assert!(changing.await.unwrap().is_ok());
    let respawns = tokio::fs::read_to_string(fixture.tmux_dir.join("respawns"))
        .await
        .unwrap();
    assert_eq!(respawns.lines().count(), 2);
    let supervisor = fixture.state.ranger.supervisor.lock().await;
    assert_eq!(supervisor.settings["handle"], "ranger-alt");
    assert!(supervisor.view.live);
    assert_eq!(supervisor.view.state, "running");
    drop(supervisor);
    assert!(fixture.state.ranger.enabled.load(Ordering::Acquire));
    fixture.state.stop().await;
}
