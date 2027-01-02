//! The ranger's daily notification follows its marked pane on this backend's
//! tmux socket. A session left running over a server restart can receive it.

use canopy_core::agentstatus::{CardState, card_idle, is_live_agent};
use canopy_core::exec::{ExecOptions, exec};
use canopy_core::ranger::{
    WAKE_NUDGE_GRACE, WAKE_NUDGE_MAX, WAKE_NUDGE_RETRY, WakeNudgeCheck, can_nudge_wake,
    normalize_ranger, ranger_handle, ranger_hello, ranger_term_id, trust_prompt, wake_unread,
};
use canopy_core::tailchan::AskState;
use canopy_core::tmux::{SayResult, parse_ranger_panes, ranger_panes_args, say_to, text_args};
use canopy_core::types::now_ms;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;
use tokio::sync::watch;

use crate::app::AppState;

mod files;
pub(crate) mod supervisor;
mod wakes;
use wakes::RangerWakes;

/// A wake DM canopy recently posted that may need a prompt nudge if tailchan's
/// 59-minute Stop waiter has expired on an idle ranger session.
#[derive(Debug, Clone)]
pub(crate) struct PendingWake {
    pub(crate) handle: String,
    pub(crate) message_id: f64,
    pub(crate) sent_at: i64,
    pub(crate) nudged_at: Option<i64>,
    pub(crate) attempts: u32,
    pub(crate) next_check_at: i64,
}

#[derive(Default)]
struct PendingWakeSlot {
    pending: Option<PendingWake>,
    checking: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NudgeOutcome {
    Clear,
    Defer,
    Nudged,
}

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
    pub(crate) wake_nudge: tokio::sync::Notify,
    pending_wake: std::sync::Mutex<PendingWakeSlot>,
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
            wake_nudge: tokio::sync::Notify::new(),
            pending_wake: std::sync::Mutex::new(PendingWakeSlot::default()),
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

    pub(crate) fn record_wake_dm(&self, handle: &str, message_id: f64, now: i64) {
        let mut slot = self.pending_wake.lock().unwrap_or_else(|e| e.into_inner());
        slot.pending = Some(PendingWake {
            handle: handle.to_string(),
            message_id,
            sent_at: now,
            nudged_at: None,
            attempts: 0,
            next_check_at: now + WAKE_NUDGE_GRACE as i64,
        });
        drop(slot);
        self.wake_nudge.notify_one();
    }

    pub(crate) fn clear_pending_wake(&self) {
        let mut slot = self.pending_wake.lock().unwrap_or_else(|e| e.into_inner());
        slot.pending = None;
        drop(slot);
        self.wake_nudge.notify_one();
    }

    pub(crate) fn next_nudge_at(&self) -> Option<i64> {
        let slot = self.pending_wake.lock().unwrap_or_else(|e| e.into_inner());
        if slot.checking {
            None
        } else {
            slot.pending.as_ref().map(|p| p.next_check_at)
        }
    }

    pub(crate) fn begin_nudge_check(&self, now: i64) -> Option<PendingWake> {
        let mut slot = self.pending_wake.lock().unwrap_or_else(|e| e.into_inner());
        if slot.checking {
            return None;
        }
        let pending = slot.pending.as_ref()?;
        if pending.next_check_at > now {
            return None;
        }
        let cloned = pending.clone();
        slot.checking = true;
        Some(cloned)
    }

    pub(crate) fn finish_nudge_check(
        &self,
        checked: &PendingWake,
        outcome: NudgeOutcome,
        now: i64,
    ) {
        let mut slot = self.pending_wake.lock().unwrap_or_else(|e| e.into_inner());
        slot.checking = false;
        if let Some(current) = slot.pending.as_mut()
            && current.message_id == checked.message_id
            && current.handle == checked.handle
        {
            match outcome {
                NudgeOutcome::Clear => {
                    slot.pending = None;
                }
                NudgeOutcome::Defer => {
                    current.next_check_at = now + WAKE_NUDGE_GRACE as i64;
                }
                NudgeOutcome::Nudged => {
                    current.attempts += 1;
                    current.nudged_at = Some(now);
                    if current.attempts >= WAKE_NUDGE_MAX {
                        slot.pending = None;
                    } else {
                        current.next_check_at = now + WAKE_NUDGE_RETRY as i64;
                    }
                }
            }
        }
        drop(slot);
        self.wake_nudge.notify_one();
    }
}

struct CheckingGuard<'a> {
    ranger: &'a Ranger,
    active: bool,
}

impl Drop for CheckingGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            let mut slot = self
                .ranger
                .pending_wake
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            slot.checking = false;
            drop(slot);
            self.ranger.wake_nudge.notify_one();
        }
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
            let nudge_at = s.ranger.next_nudge_at();
            let nudge = async {
                match nudge_at {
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
                _ = s.ranger.wake_nudge.notified() => continue,
                _ = nudge => {
                    if let Some(pending) = s.ranger.begin_nudge_check(now_ms()) {
                        tokio::spawn(async move {
                            let _ = run_nudge_check_at(&s, pending, now_ms()).await;
                        });
                    }
                    continue;
                }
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
    let sent = Arc::new(std::sync::Mutex::new(None::<f64>));
    let sent_dm = sent.clone();
    let dm: wakes::WakeDm = Arc::new(move |handle, line| {
        let broker = broker.clone();
        let sent = sent_dm.clone();
        Box::pin(async move {
            let message = broker.post_dm(&handle, &line).await?;
            let mut slot = sent.lock().unwrap_or_else(|e| e.into_inner());
            *slot = Some(slot.map_or(message.id, |prev| prev.max(message.id)));
            Ok(())
        })
    });
    match state.ranger.wakes.deliver_due(&handle, lookup, dm).await {
        Ok(true) => {
            if let Some(message_id) = *sent.lock().unwrap_or_else(|e| e.into_inner()) {
                state.ranger.record_wake_dm(&handle, message_id, now_ms());
            }
            crate::settings_reads::tell_ranger(state).await;
        }
        Err(err) => eprintln!("ranger: wakes: {err}"),
        _ => {}
    }
}

fn ranger_card_state(state: &AppState, session: Option<&str>) -> Option<(Value, bool)> {
    let cards = state.registry.list();
    let matching: Vec<_> = cards
        .iter()
        .filter(|c| {
            is_live_agent(c.state)
                && (session.is_some_and(|s| c.session.as_deref() == Some(s))
                    || c.where_.canopy.as_ref().is_some_and(|w| {
                        w.backend == state.ranger.backend
                            && w.term.as_deref() == Some(state.ranger.term.as_str())
                    }))
        })
        .collect();
    if matching.is_empty() {
        return None;
    }
    let open_asks: HashSet<String> = state
        .asks
        .list()
        .into_iter()
        .filter(|a| a.state == AskState::Open)
        .map(|a| a.agent)
        .collect();
    let asking = matching.iter().any(|c| open_asks.contains(&c.id));
    let chosen = matching
        .iter()
        .find(|c| {
            !card_idle(&CardState {
                state: c.state,
                waiting: c.waiting.clone(),
            })
        })
        .copied()
        .unwrap_or(matching[0]);
    serde_json::to_value(chosen).ok().map(|v| (v, asking))
}

/// If a wake DM canopy posted is still unread after the grace period on an idle
/// ranger session (e.g. tailchan's 59-minute Stop waiter expired), submit a
/// `[canopy]` wake prompt to the ranger's tmux pane so Claude's
/// `UserPromptSubmit` hook hands the DM over. Never interrupts a turn in
/// progress and never duplicates the wake text.
pub(crate) async fn run_nudge_check_at(
    state: &Arc<AppState>,
    checked: PendingWake,
    now: i64,
) -> NudgeOutcome {
    let mut guard = CheckingGuard {
        ranger: &state.ranger,
        active: true,
    };
    let outcome = evaluate_nudge_at(state, &checked, now).await;
    guard.active = false;
    state.ranger.finish_nudge_check(&checked, outcome, now);
    outcome
}

async fn evaluate_nudge_at(state: &Arc<AppState>, checked: &PendingWake, now: i64) -> NudgeOutcome {
    if *state.ranger.stop.borrow()
        || state.broker.config().is_none()
        || checked.attempts >= WAKE_NUDGE_MAX
    {
        return NudgeOutcome::Clear;
    }
    let target = {
        let mut supervisor = state.ranger.supervisor.lock().await;
        supervisor.nudge_target(&state.ranger.dir).await
    };
    let Some((handle, session, trust)) = target else {
        return NudgeOutcome::Clear;
    };
    if handle != checked.handle {
        return NudgeOutcome::Clear;
    }
    if trust {
        return NudgeOutcome::Defer;
    }
    let Some(base) = state.shells.get().and_then(|s| s.tmux_base()) else {
        return NudgeOutcome::Clear;
    };
    let opts = ExecOptions {
        timeout_ms: Some(10_000),
        ..Default::default()
    };
    let listed = exec(&ranger_panes_args(&base), &opts).await;
    if listed.code != 0 {
        return NudgeOutcome::Defer;
    }
    let Some(pane) = parse_ranger_panes(&listed.stdout, now)
        .into_iter()
        .find(|p| p.term_id == state.ranger.term && !p.dead)
    else {
        return NudgeOutcome::Defer;
    };
    let last_output = pane.activity_at.map(|n| n as f64);
    let last_input = state
        .shells
        .get()
        .and_then(|t| t.ranger_last_input(&state.ranger.term))
        .map(|n| n as f64);
    let card_info = ranger_card_state(state, session.as_deref());
    let (card_val, asking) = match card_info {
        Some((v, a)) => (Some(v), a),
        None => (None, false),
    };
    if !can_nudge_wake(&WakeNudgeCheck {
        now: now as f64,
        sent_at: checked.sent_at as f64,
        nudged_at: checked.nudged_at.map(|t| t as f64),
        attempts: checked.attempts,
        card: card_val.as_ref(),
        asking,
        last_output,
        last_input,
        grace: None,
        retry: None,
    }) {
        return NudgeOutcome::Defer;
    }
    let screen = exec(&text_args(&base, &state.ranger.term, true, 0), &opts).await;
    if screen.code != 0 || trust_prompt(&screen.stdout) {
        return NudgeOutcome::Defer;
    }
    let inbox = match state.broker.peek_inbox(&checked.handle).await {
        Ok(inbox) => inbox,
        Err(_) => return NudgeOutcome::Defer,
    };
    match wake_unread(&inbox, checked.message_id) {
        Some(false) => return NudgeOutcome::Clear,
        None => return NudgeOutcome::Defer,
        Some(true) => {}
    }
    // Re-check liveness, card idleness and browser input after the broker round-trip.
    if *state.ranger.stop.borrow() || !state.ranger.can_launch() {
        return NudgeOutcome::Clear;
    }
    let last_input = state
        .shells
        .get()
        .and_then(|t| t.ranger_last_input(&state.ranger.term))
        .map(|n| n as f64);
    let card_info = ranger_card_state(state, session.as_deref());
    let (card_val, asking) = match card_info {
        Some((v, a)) => (Some(v), a),
        None => (None, false),
    };
    if !can_nudge_wake(&WakeNudgeCheck {
        now: now as f64,
        sent_at: checked.sent_at as f64,
        nudged_at: checked.nudged_at.map(|t| t as f64),
        attempts: checked.attempts,
        card: card_val.as_ref(),
        asking,
        last_output,
        last_input,
        grace: None,
        retry: None,
    }) {
        return NudgeOutcome::Defer;
    }
    match say_to(&base, &state.ranger.term, &ranger_hello("wake")).await {
        SayResult::Sent => NudgeOutcome::Nudged,
        SayResult::Choice | SayResult::Failed => NudgeOutcome::Defer,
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

    const FAKE_NUDGE_TMUX: &str = r#"#!/bin/sh
scratch="$1"
cmd="$2"
shift 2
case "$cmd" in
  list-sessions)
    if [ -f "$scratch/list" ]; then cat "$scratch/list"; fi
    ;;
  capture-pane)
    if [ -f "$scratch/screen" ]; then cat "$scratch/screen"; fi
    ;;
  load-buffer)
    cat > "$scratch/buf"
    ;;
  paste-buffer)
    cat "$scratch/buf" >> "$scratch/pasted"
    printf '\n---\n' >> "$scratch/pasted"
    ;;
  delete-buffer)
    rm -f "$scratch/buf"
    ;;
  send-keys)
    printf '%s\n' "$*" >> "$scratch/keys"
    ;;
  *)
    :
    ;;
esac
"#;

    struct NudgeFixture {
        _scratch: tempfile::TempDir,
        tmux_dir: std::path::PathBuf,
        state: Arc<AppState>,
        dms: Arc<std::sync::Mutex<Vec<String>>>,
        inbox: Arc<std::sync::Mutex<Value>>,
        peeks: Arc<std::sync::atomic::AtomicUsize>,
        agents: Arc<std::sync::Mutex<Value>>,
        asks: Arc<std::sync::Mutex<Value>>,
        server: tokio::task::JoinHandle<()>,
    }

    impl Drop for NudgeFixture {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    impl NudgeFixture {
        async fn new(session: &str) -> Self {
            use axum::{Router, extract::Request, http::StatusCode, routing::get};
            let scratch = tempfile::tempdir().unwrap();
            let root = scratch.path().join("root");
            let config_dir = scratch.path().join("config");
            let tmux_dir = scratch.path().join("tmux");
            std::fs::create_dir_all(root.join("app/.git")).unwrap();
            std::fs::create_dir_all(config_dir.join("ranger")).unwrap();
            std::fs::create_dir_all(&tmux_dir).unwrap();
            std::fs::write(
                config_dir.join("ranger/state.json"),
                format!("{{\"session\":\"{session}\"}}\n"),
            )
            .unwrap();
            let tmux_script = scratch.path().join("tmux.sh");
            std::fs::write(&tmux_script, FAKE_NUDGE_TMUX).unwrap();

            let dms = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
            let inbox = Arc::new(std::sync::Mutex::new(
                json!({ "cursor": 0, "messages": [] }),
            ));
            let peeks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let agents = Arc::new(std::sync::Mutex::new(json!([])));
            let asks = Arc::new(std::sync::Mutex::new(json!([])));

            let dms_h = dms.clone();
            let inbox_h = inbox.clone();
            let inbox_post = inbox.clone();
            let peeks_h = peeks.clone();
            let agents_h = agents.clone();
            let asks_h = asks.clone();
            let next_id = Arc::new(std::sync::atomic::AtomicU64::new(41));

            let router = Router::new()
                .route(
                    "/v1/messages",
                    axum::routing::post(move |req: Request| {
                        let dms = dms_h.clone();
                        let inbox = inbox_post.clone();
                        let next_id = next_id.clone();
                        async move {
                            let bytes = axum::body::to_bytes(req.into_body(), 4096).await.unwrap();
                            let body: Value = serde_json::from_slice(&bytes).unwrap();
                            let text = body["body"].as_str().unwrap().to_string();
                            dms.lock().unwrap().push(text.clone());
                            let id = next_id.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                            let msg = json!({
                                "id": id,
                                "channel": "dm.canopy+ranger",
                                "handle": "canopy",
                                "node": "mac",
                                "kind": "text",
                                "body": text,
                                "meta": {},
                                "ts": 1000
                            });
                            let mut cur = inbox.lock().unwrap();
                            cur["cursor"] = json!(id);
                            cur["messages"].as_array_mut().unwrap().push(msg.clone());
                            (StatusCode::CREATED, axum::Json(msg))
                        }
                    }),
                )
                .route(
                    "/v1/inbox",
                    get(move |req: Request| {
                        let inbox = inbox_h.clone();
                        let peeks = peeks_h.clone();
                        async move {
                            assert_eq!(req.uri().query(), Some("peek=1"));
                            assert_eq!(req.headers()["x-tailchan-as"], "ranger");
                            peeks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            axum::Json(inbox.lock().unwrap().clone())
                        }
                    }),
                )
                .route(
                    "/v1/agents",
                    get(move || {
                        let agents = agents_h.clone();
                        async move { axum::Json(agents.lock().unwrap().clone()) }
                    }),
                )
                .route(
                    "/v1/asks",
                    get(move || {
                        let asks = asks_h.clone();
                        async move { axum::Json(asks.lock().unwrap().clone()) }
                    }),
                );

            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                .await
                .unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                axum::serve(listener, router).await.unwrap();
            });

            let raw = json!({
                "ranger": {
                    "on": true,
                    "profile": null,
                    "handle": null,
                    "telegram": false,
                    "fresh": { "daily": null, "maxMb": null },
                    "home": "own"
                }
            });
            let config_raw = raw.clone();
            let config_string = config_dir.to_string_lossy().into_owned();
            let people = Arc::new(crate::people::People::new(&config_string));
            let mut app = AppState::start(crate::app::Setup {
                root: root.to_string_lossy().into_owned(),
                config_dir: config_string,
                about: crate::app::about("/nudge-test"),
                config: Box::new(move || {
                    Ok(canopy_core::store::CanopyConfig {
                        max_depth: 4.0,
                        ignore: vec![],
                        raw: config_raw.clone(),
                    })
                }),
                harnesses: Box::new(|| vec!["claude"]),
                people,
                gates: crate::gated::Gates {
                    tmux: true,
                    chan: false,
                    voice: false,
                    evaluator: false,
                },
            })
            .await
            .unwrap();
            app.broker = crate::broker::Broker::new(Some(crate::broker::BrokerConfig {
                url,
                identity: "eric".into(),
                bot: "canopy".into(),
                channel: "canopy".into(),
            }));
            let state = Arc::new(app);
            let book = Arc::new(canopy_auth::CallerBook::open(
                scratch.path().join("callers.json"),
            ));
            let base = vec![
                "/bin/sh".into(),
                tmux_script.to_string_lossy().into_owned(),
                tmux_dir.to_string_lossy().into_owned(),
            ];
            let terms = crate::terms::Terms::new(crate::terms::TermsSetup {
                tmux: Some(base),
                shell: "/bin/sh".into(),
                env: vec![("PATH".into(), "/bin:/usr/bin".into())],
                book,
                api_url: None,
                agent_line: None,
            });
            assert!(state.shells.set(Arc::new(terms)).is_ok());
            Self {
                _scratch: scratch,
                tmux_dir,
                state,
                dms,
                inbox,
                peeks,
                agents,
                asks,
                server,
            }
        }

        fn set_pane(&self, activity_secs: i64, screen: &str) {
            let name = session_name(&self.state.ranger.term);
            std::fs::write(
                self.tmux_dir.join("list"),
                format!("{name}\t1\t0\t\t1000\t{activity_secs}\n"),
            )
            .unwrap();
            std::fs::write(self.tmux_dir.join("screen"), screen).unwrap();
        }

        async fn set_card(&self, session: &str, state: &str, waiting: Option<&str>) {
            *self.agents.lock().unwrap() = json!([{
                "id": format!("claude:{session}"),
                "node": "mac",
                "handle": "ranger",
                "harness": "claude",
                "session": session,
                "state": state,
                "waiting": waiting,
                "seenAt": 1000
            }]);
            self.state
                .registry
                .relist(&self.state.broker, &self.state.events)
                .await
                .unwrap();
        }

        async fn set_open_ask(&self, agent_id: Option<&str>) {
            *self.asks.lock().unwrap() = match agent_id {
                Some(agent) => json!([{
                    "id": "ask-1",
                    "agent": agent,
                    "handle": "ranger",
                    "node": "mac",
                    "kind": "permission",
                    "title": "Bash",
                    "state": "open",
                    "createdAt": 1000
                }]),
                None => json!([]),
            };
            self.state
                .asks
                .relist(&self.state.broker, &self.state.events)
                .await
                .unwrap();
        }

        fn pasted(&self) -> String {
            std::fs::read_to_string(self.tmux_dir.join("pasted")).unwrap_or_default()
        }

        fn keys(&self) -> String {
            std::fs::read_to_string(self.tmux_dir.join("keys")).unwrap_or_default()
        }
    }

    #[tokio::test]
    async fn deliver_nudges_idle_ranger_when_wake_dm_stays_unread_and_clears_once_read() {
        let session = "35adf21d-777e-428a-aec9-639404e23258";
        let f = NudgeFixture::new(session).await;
        let old_secs = (now_ms() / 1000) - 7200;
        f.set_pane(old_secs, "❯ \n");
        f.set_card(session, "idle", None).await;

        f.state
            .ranger
            .wakes
            .add(
                &json!({ "prompt": "daily check", "run": "gone-run" }),
                None,
                &f.state.ranger.backend,
                |_| true,
            )
            .await
            .unwrap();
        deliver(&f.state, None).await;

        assert_eq!(f.dms.lock().unwrap().len(), 1);
        let due_at = f.state.ranger.next_nudge_at().expect("pending wake armed");
        assert!(f.state.ranger.begin_nudge_check(due_at - 1).is_none());

        let pending = f.state.ranger.begin_nudge_check(due_at).unwrap();
        assert_eq!(pending.message_id, 42.0);
        assert_eq!(
            run_nudge_check_at(&f.state, pending, due_at).await,
            NudgeOutcome::Nudged
        );
        assert!(f.pasted().contains(&ranger_hello("wake")));
        assert!(f.keys().contains("Enter"));
        assert_eq!(f.dms.lock().unwrap().len(), 1);

        // Next check is scheduled after the retry cooldown.
        let retry_at = f.state.ranger.next_nudge_at().unwrap();
        assert_eq!(retry_at, due_at + WAKE_NUDGE_RETRY as i64);

        // Once UserPromptSubmit acks the DM, the next check clears without nudging again.
        *f.inbox.lock().unwrap() = json!({ "cursor": 42, "messages": [] });
        let pending = f.state.ranger.begin_nudge_check(retry_at).unwrap();
        assert_eq!(
            run_nudge_check_at(&f.state, pending, retry_at).await,
            NudgeOutcome::Clear
        );
        assert_eq!(f.state.ranger.next_nudge_at(), None);
        assert_eq!(f.keys().lines().count(), 1);
        f.state.stop().await;
    }

    #[tokio::test]
    async fn nudge_clears_without_typing_when_live_waiter_already_read_dm() {
        let session = "35adf21d-777e-428a-aec9-639404e23258";
        let f = NudgeFixture::new(session).await;
        f.set_pane(100, "❯ \n");
        f.set_card(session, "idle", None).await;
        *f.inbox.lock().unwrap() = json!({ "cursor": 42, "messages": [] });

        let t0 = 500_000;
        f.state.ranger.record_wake_dm("ranger", 42.0, t0);
        let due = t0 + WAKE_NUDGE_GRACE as i64;
        let pending = f.state.ranger.begin_nudge_check(due).unwrap();
        assert_eq!(
            run_nudge_check_at(&f.state, pending, due).await,
            NudgeOutcome::Clear
        );
        assert!(f.pasted().is_empty());
        assert!(f.keys().is_empty());
        assert_eq!(f.state.ranger.next_nudge_at(), None);
        f.state.stop().await;
    }

    #[tokio::test]
    async fn nudge_never_interrupts_busy_asking_choice_or_active_pane_then_nudges_once_idle() {
        let session = "35adf21d-777e-428a-aec9-639404e23258";
        let f = NudgeFixture::new(session).await;
        *f.inbox.lock().unwrap() = json!({ "cursor": 42, "messages": [{ "id": 42 }] });

        let t0 = 500_000;
        f.state.ranger.record_wake_dm("ranger", 42.0, t0);
        let mut now = t0 + WAKE_NUDGE_GRACE as i64;

        // Working turn in progress: defer without even peeking the broker.
        f.set_pane(100, "✻ Working…\n");
        f.set_card(session, "working", None).await;
        let p = f.state.ranger.begin_nudge_check(now).unwrap();
        assert_eq!(
            run_nudge_check_at(&f.state, p, now).await,
            NudgeOutcome::Defer
        );
        assert_eq!(f.peeks.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(f.pasted().is_empty());

        // Waiting on a permission: defer.
        now += WAKE_NUDGE_GRACE as i64;
        f.set_card(session, "waiting", Some("permission")).await;
        let p = f.state.ranger.begin_nudge_check(now).unwrap();
        assert_eq!(
            run_nudge_check_at(&f.state, p, now).await,
            NudgeOutcome::Defer
        );
        assert!(f.pasted().is_empty());

        // Idle card with an open ask: defer.
        now += WAKE_NUDGE_GRACE as i64;
        f.set_card(session, "idle", None).await;
        f.set_open_ask(Some(&format!("claude:{session}"))).await;
        let p = f.state.ranger.begin_nudge_check(now).unwrap();
        assert_eq!(
            run_nudge_check_at(&f.state, p, now).await,
            NudgeOutcome::Defer
        );
        assert!(f.pasted().is_empty());
        f.set_open_ask(None).await;

        // Recent pane output within WAKE_NUDGE_GRACE: defer.
        now += WAKE_NUDGE_GRACE as i64;
        f.set_pane((now / 1000) - 2, "❯ \n");
        let p = f.state.ranger.begin_nudge_check(now).unwrap();
        assert_eq!(
            run_nudge_check_at(&f.state, p, now).await,
            NudgeOutcome::Defer
        );
        assert!(f.pasted().is_empty());

        // Choice dialog on screen: say_to holds back Enter and defers.
        now += WAKE_NUDGE_GRACE as i64;
        f.set_pane(100, "Do you want to proceed?\n❯ 1. Yes\n  2. No\n");
        let p = f.state.ranger.begin_nudge_check(now).unwrap();
        assert_eq!(
            run_nudge_check_at(&f.state, p, now).await,
            NudgeOutcome::Defer
        );
        assert!(f.keys().is_empty());

        // Folder trust prompt on screen: defer.
        now += WAKE_NUDGE_GRACE as i64;
        f.set_pane(100, "Yes, I trust this folder\n");
        let p = f.state.ranger.begin_nudge_check(now).unwrap();
        assert_eq!(
            run_nudge_check_at(&f.state, p, now).await,
            NudgeOutcome::Defer
        );
        assert!(f.keys().is_empty());

        // Finally idle ("your turn"), quiet pane, normal prompt: nudges!
        now += WAKE_NUDGE_GRACE as i64;
        f.set_card(session, "waiting", Some("your turn")).await;
        f.set_pane(100, "❯ \n");
        let p = f.state.ranger.begin_nudge_check(now).unwrap();
        assert_eq!(
            run_nudge_check_at(&f.state, p, now).await,
            NudgeOutcome::Nudged
        );
        assert!(f.pasted().contains(&ranger_hello("wake")));
        assert_eq!(f.keys().lines().count(), 1);
        f.state.stop().await;
    }

    #[tokio::test]
    async fn nudge_caps_retries_and_preserves_newer_wake_arriving_mid_check() {
        let session = "35adf21d-777e-428a-aec9-639404e23258";
        let f = NudgeFixture::new(session).await;
        f.set_pane(100, "❯ \n");
        f.set_card(session, "idle", None).await;
        *f.inbox.lock().unwrap() = json!({ "cursor": 42, "messages": [{ "id": 42 }] });

        let mut now = 500_000;
        f.state.ranger.record_wake_dm("ranger", 42.0, now);
        now += WAKE_NUDGE_GRACE as i64;
        for attempt in 0..WAKE_NUDGE_MAX {
            let p = f.state.ranger.begin_nudge_check(now).unwrap();
            assert_eq!(p.attempts, attempt);
            assert_eq!(
                run_nudge_check_at(&f.state, p, now).await,
                NudgeOutcome::Nudged
            );
            now += WAKE_NUDGE_RETRY as i64;
        }
        assert_eq!(f.state.ranger.next_nudge_at(), None);
        assert_eq!(f.keys().lines().count(), WAKE_NUDGE_MAX as usize);

        // A newer wake DM recorded while an earlier check is in flight is not cleared by it.
        f.state.ranger.record_wake_dm("ranger", 50.0, now);
        let old = f
            .state
            .ranger
            .begin_nudge_check(now + WAKE_NUDGE_GRACE as i64)
            .unwrap();
        assert_eq!(f.state.ranger.next_nudge_at(), None);
        f.state.ranger.record_wake_dm("ranger", 51.0, now + 1000);
        f.state
            .ranger
            .finish_nudge_check(&old, NudgeOutcome::Clear, now + WAKE_NUDGE_GRACE as i64);
        assert_eq!(
            f.state.ranger.next_nudge_at(),
            Some(now + 1000 + WAKE_NUDGE_GRACE as i64)
        );
        f.state.stop().await;
    }
}
