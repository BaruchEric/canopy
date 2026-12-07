//! The ranger's daily notification follows its marked pane on this backend's
//! tmux socket. A session left running over a server restart can receive it.

use canopy_core::exec::{ExecOptions, exec};
use canopy_core::ranger::{normalize_ranger, ranger_handle, ranger_term_id, trust_prompt};
use canopy_core::tmux::{parse_ranger_panes, ranger_panes_args, text_args};
use canopy_core::types::now_ms;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::watch;

use crate::app::AppState;

mod files;
pub(crate) mod supervisor;
mod wakes;
use wakes::RangerWakes;

pub(crate) struct Ranger {
    pub(crate) term: String,
    pub(crate) backend: String,
    pub(crate) dir: std::path::PathBuf,
    // Patches are ordered separately from tmux work so a saved "off" can cancel a pending launch.
    patch_settings: tokio::sync::Mutex<Value>,
    enabled: std::sync::atomic::AtomicBool,
    pub(crate) supervisor: tokio::sync::Mutex<supervisor::Supervisor>,
    pub(crate) told: std::sync::Mutex<Option<Value>>,
    /// What the supervisor last told, so a read during a launch (which holds
    /// the supervisor for its tmux calls) answers at once, as Bun's `info()`
    /// does, with the "starting" the launch told.
    pub(crate) published: std::sync::Mutex<Option<supervisor::Snapshot>>,
    /// Whether user settings give the Telegram plugin to every session. Bun's
    /// hub reads it at start, on a settings change and at each fresh check,
    /// not on every read.
    pub(crate) contested: std::sync::atomic::AtomicBool,
    pub(crate) wakes: RangerWakes,
    pub(crate) changed: tokio::sync::Notify,
    stop: watch::Sender<bool>,
}

impl Ranger {
    /// As on hub startup, use the backend name and settings at adoption.
    pub(crate) fn new(backend: &str, raw: &Value, config_dir: &str) -> Self {
        let settings = normalize_ranger(raw.get("ranger"));
        Self {
            term: ranger_term_id(backend),
            wakes: RangerWakes::new(config_dir),
            changed: tokio::sync::Notify::new(),
            stop: watch::channel(false).0,
            backend: backend.to_string(),
            dir: std::path::Path::new(config_dir).join("ranger"),
            enabled: std::sync::atomic::AtomicBool::new(settings["on"] == true),
            patch_settings: tokio::sync::Mutex::new(settings.clone()),
            supervisor: tokio::sync::Mutex::new(supervisor::Supervisor::new(settings)),
            told: std::sync::Mutex::new(None),
            published: std::sync::Mutex::new(None),
            contested: std::sync::atomic::AtomicBool::new(
                crate::settings_reads::telegram_in_user_settings(),
            ),
        }
    }

    /// `readTelegram()`: reads user settings again for the Telegram plugin.
    pub(crate) async fn read_telegram(&self) {
        let contested =
            tokio::task::spawn_blocking(crate::settings_reads::telegram_in_user_settings)
                .await
                .unwrap_or(false);
        self.contested
            .store(contested, std::sync::atomic::Ordering::Release);
    }

    /// The supervisor's state for an answer: read now when no one holds the
    /// supervisor, else what it last told.
    pub(crate) async fn snapshot(&self) -> supervisor::Snapshot {
        if let Ok(mut held) = self.supervisor.try_lock() {
            return held.publish(self).await;
        }
        let told = self
            .published
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match told {
            Some(snapshot) => snapshot,
            None => self.supervisor.lock().await.publish(self).await,
        }
    }

    pub(crate) async fn running_handle(&self, tmux: Option<&[String]>) -> Option<String> {
        if *self.stop.borrow() {
            return None;
        }
        let settings = self.supervisor.lock().await.settings.clone();
        if settings["on"] != true {
            return None;
        }
        let handle = ranger_handle(&settings);
        (self.pane_trust(tmux).await == Some(false)).then_some(handle)
    }

    pub(crate) async fn pane_trust(&self, tmux: Option<&[String]>) -> Option<bool> {
        let base = tmux?;
        let opts = ExecOptions {
            timeout_ms: Some(10_000),
            ..Default::default()
        };
        let listed = exec(&ranger_panes_args(base), &opts).await;
        if listed.code != 0
            || !parse_ranger_panes(&listed.stdout, now_ms())
                .iter()
                .any(|pane| pane.term_id == self.term && !pane.dead)
        {
            return None;
        }
        // The interactive trust prompt is a separate hub state. Check just
        // the visible screen, so old trust prompts in scrollback do not count.
        let screen = exec(&text_args(base, &self.term, true, 0), &opts).await;
        (screen.code == 0).then(|| trust_prompt(&screen.stdout))
    }

    fn can_launch(&self) -> bool {
        self.enabled.load(std::sync::atomic::Ordering::Acquire) && !*self.stop.borrow()
    }

    pub(crate) fn stop(&self) {
        self.stop.send_replace(true);
    }
}

pub(crate) fn start(state: &Arc<AppState>) {
    let mut stop = state.ranger.stop.subscribe();
    let weak = Arc::downgrade(state);
    tokio::spawn(async move {
        use tokio::time::{Duration, Instant, MissedTickBehavior, interval, interval_at};
        if let Some(s) = weak.upgrade()
            && s.shells.get().and_then(|t| t.tmux_base()).is_none()
        {
            let mut supervisor = s.ranger.supervisor.lock().await;
            let _ = supervisor.tick(&s).await;
            supervisor.tell(&s).await;
            return;
        }
        let mut tick = interval(Duration::from_secs(2));
        let now = Instant::now();
        let mut wakes = interval_at(now + Duration::from_secs(15), Duration::from_secs(15));
        let mut fresh = interval_at(now + Duration::from_secs(300), Duration::from_secs(300));
        for timer in [&mut tick, &mut wakes, &mut fresh] {
            timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
        }
        loop {
            let Some(s) = weak.upgrade() else { break };
            let retry_at = s.ranger.supervisor.lock().await.retry_at();
            let retry = async {
                match retry_at {
                    Some(at) => {
                        tokio::time::sleep(Duration::from_millis((at - now_ms()).max(0) as u64))
                            .await
                    }
                    None => std::future::pending().await,
                }
            };
            enum Due {
                Told,
                Retry,
                Tick,
                Fresh,
            }
            let due = tokio::select! {
                _ = stop.changed() => break,
                _ = s.ranger.changed.notified() => Due::Told,
                _ = retry => Due::Retry,
                _ = tick.tick() => Due::Tick,
                _ = fresh.tick() => Due::Fresh,
                _ = wakes.tick() => {
                    tokio::spawn(async move { deliver(&s, None).await });
                    continue;
                }
            };
            // Each pass tells under the same hold, as the hub's tick ends with
            // tell(): no request can launch between the change and its frame.
            let mut supervisor = s.ranger.supervisor.lock().await;
            let result = match due {
                Due::Told => Ok(()),
                Due::Retry => supervisor.retry_due(&s).await,
                Due::Tick => supervisor.tick(&s).await,
                Due::Fresh => supervisor.fresh_check(&s).await,
            };
            if let Err(e) = result {
                eprintln!("ranger: {e}");
            }
            supervisor.tell(&s).await;
        }
    });
}

/// A completed run can wake the ranger immediately, alongside its regular clock.
pub(crate) async fn deliver(state: &Arc<AppState>, ended: Option<&str>) {
    if *state.ranger.stop.borrow() || state.broker.config().is_none() {
        return;
    }
    let Ok(wakes) = state.ranger.wakes.list().await else {
        return;
    };
    if wakes.is_empty()
        || ended.is_some_and(|id| !wakes.iter().any(|w| w["run"].as_str() == Some(id)))
    {
        return;
    }
    let tmux = state.shells.get().and_then(|s| s.tmux_base());
    let Some(handle) = state.ranger.running_handle(tmux.as_deref()).await else {
        return;
    };
    let names: std::collections::HashMap<_, _> = state
        .result
        .read()
        .await
        .repos
        .iter()
        .map(|r| (r.id.clone(), r.name.clone()))
        .collect();
    let runs = state.runs.runner.clone();
    let lookup = move |id: &str| {
        let r = runs.get(id)?;
        Some(
            json!({"repo": names.get(&r.repo_id).unwrap_or(&r.repo_id), "status": r.status, "active": r.active()}),
        )
    };
    let broker = state.broker.clone();
    let dm: wakes::WakeDm = Arc::new(move |handle, line| {
        let broker = broker.clone();
        Box::pin(async move { broker.dm(&handle, &line).await })
    });
    match state.ranger.wakes.deliver_due(&handle, lookup, dm).await {
        Ok(true) => crate::settings_reads::tell_ranger(state).await,
        Err(err) => eprintln!("ranger: wakes: {err}"),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use canopy_core::tmux::session_name;
    use serde_json::json;

    #[tokio::test]
    async fn only_delivers_to_this_backends_running_marked_ranger() {
        // Each invocation sees its own list and screen, both scratch files.
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("tmux.sh");
        let rows = dir.path().join("list");
        let screen = dir.path().join("screen");
        std::fs::write(
            &script,
            r#"
            cd "$1" || exit 2
            case "$2" in
                list-sessions) cat list ;;
                capture-pane) cat screen ;;
                *) exit 2 ;;
            esac
        "#,
        )
        .unwrap();
        let base = vec![
            "/bin/sh".into(),
            script.display().to_string(),
            dir.path().display().to_string(),
        ];
        let on = Ranger::new(
            "mini",
            &json!({"ranger":{"on":true, "handle":"guide"}}),
            dir.path().to_str().unwrap(),
        );
        let off = Ranger::new("mini", &json!({}), dir.path().to_str().unwrap());
        let name = session_name(&ranger_term_id("mini"));
        let other = session_name(&ranger_term_id("mac"));
        std::fs::write(&screen, "Welcome back").unwrap();
        assert_eq!(on.running_handle(None).await, None);
        assert_eq!(on.running_handle(Some(&base)).await, None);
        for row in [
            format!("{other}\t1\t0"),
            format!("{name}\t0\t0"),
            format!("{name}\t1\t1"),
        ] {
            std::fs::write(&rows, row).unwrap();
            assert_eq!(on.running_handle(Some(&base)).await, None);
        }
        std::fs::write(&rows, format!("{name}\t1\t0")).unwrap();
        assert_eq!(off.running_handle(Some(&base)).await, None);
        assert_eq!(
            on.running_handle(Some(&base)).await,
            Some("guide".to_string())
        );
        std::fs::write(&screen, "Yes, I trust this folder").unwrap();
        assert_eq!(on.running_handle(Some(&base)).await, None);
        std::fs::remove_file(&screen).unwrap();
        assert_eq!(on.running_handle(Some(&base)).await, None);
    }
}
