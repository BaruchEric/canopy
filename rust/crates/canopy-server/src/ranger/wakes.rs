//! Ranger's persistent wake queue.
//!
//! The Bun hub keeps this list in `<config>/ranger/wakes.json`.  The queue is
//! deliberately independent of the tmux/ranger process: routes can add and
//! remove records while a delivery is in flight, and a failed DM leaves the
//! record on disk for the next attempt.  All mutations use one async mutex and
//! publish the whole list with an atomic rename, so a server restart never
//! observes a half-written queue.

use canopy_core::js::num as js_num;
use canopy_core::jsjson::{parse, stringify_pretty};
use canopy_core::ranger::{WAKES_MAX, cron_after, parse_wake, read_wake, wake_line};
use canopy_core::types::now_ms;
use futures_util::future::BoxFuture;
use rand::random;
use serde_json::{Value, json};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::fs;
use tokio::sync::{Mutex, watch};

/// A direct-message implementation supplied by the server.  The queue never
/// knows how the broker authenticates or transports a message; this keeps all
/// tests on scratch data and makes a delivery retryable after a broker error.
pub type WakeDm =
    Arc<dyn Fn(String, String) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

/// An HTTP-facing wake refusal.  Routes can use the status and message
/// without depending on an axum type from this small persistence module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WakeError {
    pub status: u16,
    pub message: String,
}

impl WakeError {
    fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self::new(500, message)
    }
}

impl fmt::Display for WakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for WakeError {}

#[derive(Default)]
struct WakeState {
    loaded: bool,
    wakes: Vec<Value>,
}

type DeliveryResult = Result<bool, String>;
type DeliveryReceiver = watch::Receiver<Option<DeliveryResult>>;

/// The persistent ranger wake list.
pub struct RangerWakes {
    file: PathBuf,
    state: Mutex<WakeState>,
    delivering: Mutex<Option<DeliveryReceiver>>,
}

impl RangerWakes {
    /// Construct a queue rooted at `<config_dir>/ranger/wakes.json`.
    pub fn new(config_dir: impl AsRef<Path>) -> Self {
        Self {
            file: config_dir.as_ref().join("ranger").join("wakes.json"),
            state: Mutex::new(WakeState::default()),
            delivering: Mutex::new(None),
        }
    }

    /// Return the normalized records currently held by the queue.  The first
    /// call lazily reads disk, matching the Bun route's start-before-read
    /// behavior while allowing the parent server to wire startup independently.
    pub async fn list(&self) -> Result<Vec<Value>, String> {
        self.ensure_loaded().await?;
        Ok(self.state.lock().await.wakes.clone())
    }

    /// Validate, append and persist one requested wake.
    ///
    /// A run-originated wake is one-shot: it cannot carry a cron expression and
    /// is stored with `by: "run"` plus its `from` run id.  `run_exists` is
    /// evaluated before the mutation so a stale run token cannot leave a wake
    /// that can never be delivered.
    pub async fn add<F>(
        &self,
        body: &Value,
        from: Option<&str>,
        backend: &str,
        run_exists: F,
    ) -> Result<Value, WakeError>
    where
        F: Fn(&str) -> bool,
    {
        self.ensure_loaded().await.map_err(WakeError::internal)?;

        if from.is_some() && body.get("cron").is_some() {
            return Err(WakeError::new(
                403,
                "a run's wake is one time: give when or run, not cron",
            ));
        }
        let by = if from.is_some() {
            "run"
        } else if body.get("by").and_then(Value::as_str) == Some("eric") {
            "eric"
        } else {
            "ranger"
        };

        let id = {
            let state = self.state.lock().await;
            fresh_id(&state.wakes)
        };
        let mut wake = read_wake(body, by, &id, now_ms() as f64)
            .map_err(|message| WakeError::new(400, message))?;
        if let Some(from) = from
            && let Some(object) = wake.as_object_mut()
        {
            object.insert("from".into(), json!(from));
        }

        if let Some(run) = wake.get("run").and_then(Value::as_str)
            && !run_exists(run)
        {
            return Err(WakeError::new(404, format!("no run {run} on {backend}")));
        }

        let mut state = self.state.lock().await;
        if state.wakes.len() >= WAKES_MAX {
            return Err(WakeError::new(
                409,
                format!("the ranger holds {WAKES_MAX} wakes already; remove one first"),
            ));
        }
        let mut next = state.wakes.clone();
        next.push(wake.clone());
        self.persist(&next).await.map_err(WakeError::internal)?;
        state.wakes = next;
        Ok(wake)
    }

    /// Remove one wake and publish the resulting list.
    pub async fn remove(&self, id: &str) -> Result<(), WakeError> {
        self.ensure_loaded().await.map_err(WakeError::internal)?;
        let mut state = self.state.lock().await;
        if !state
            .wakes
            .iter()
            .any(|wake| wake.get("id").and_then(Value::as_str) == Some(id))
        {
            return Err(WakeError::new(404, format!("no wake {id}")));
        }
        let next: Vec<Value> = state
            .wakes
            .iter()
            .filter(|wake| wake.get("id").and_then(Value::as_str) != Some(id))
            .cloned()
            .collect();
        self.persist(&next).await.map_err(WakeError::internal)?;
        state.wakes = next;
        Ok(())
    }

    /// Deliver due wakes, coalescing concurrent callers into one pass.
    ///
    /// `run` returns the current run record, or `None` when the run has gone
    /// away.  The record is passed to the shared core `wake_line` formatter;
    /// an active run is retained, while a missing or inactive run is due.  DM
    /// errors stop this pass without removing the failed wake; successes before
    /// the error remain persisted and the returned bool lets the caller emit a
    /// single ranger update for those successes.
    pub async fn deliver_due<F>(&self, handle: &str, run: F, dm: WakeDm) -> Result<bool, String>
    where
        F: Fn(&str) -> Option<Value> + Send + Sync,
    {
        self.ensure_loaded().await?;
        self.deliver_coalesced(handle, &run, dm, || now_ms() as f64)
            .await
    }

    async fn deliver_coalesced<F>(
        &self,
        handle: &str,
        run: &F,
        dm: WakeDm,
        clock: impl Fn() -> f64 + Send,
    ) -> Result<bool, String>
    where
        F: Fn(&str) -> Option<Value> + Send + Sync,
    {
        let sender = {
            let mut delivering = self.delivering.lock().await;
            if let Some(existing) = delivering.as_ref()
                && existing.has_changed().is_ok()
            {
                let mut wait = existing.clone();
                drop(delivering);
                let result = wait
                    .wait_for(Option::is_some)
                    .await
                    .map_err(|_| "wake delivery was interrupted".to_owned())?;
                return result.clone().expect("waited for a delivery result");
            }
            let (sender, receiver) = watch::channel(None);
            *delivering = Some(receiver);
            sender
        };

        let result = self.deliver_once(handle, run, dm, clock).await;
        sender.send_replace(Some(result.clone()));
        result
    }

    async fn deliver_once<F>(
        &self,
        handle: &str,
        run: &F,
        dm: WakeDm,
        clock: impl Fn() -> f64 + Send,
    ) -> Result<bool, String>
    where
        F: Fn(&str) -> Option<Value> + Send + Sync,
    {
        let snapshot = self.state.lock().await.wakes.clone();
        let mut delivered = false;
        for wake in snapshot {
            let now = clock();
            let run_value = if let Some(run_id) = wake.get("run").and_then(Value::as_str) {
                let value = run(run_id);
                if value
                    .as_ref()
                    .and_then(|value| value.get("active"))
                    .and_then(Value::as_bool)
                    == Some(true)
                {
                    continue;
                }
                value
            } else if wake
                .get("next")
                .and_then(Value::as_f64)
                .is_none_or(|next| next > now)
            {
                continue;
            } else {
                None
            };

            // A remove that happens while an earlier DM is pending wins over
            // this snapshot, just as the TypeScript hub's live-list check does.
            if !self.is_live(&wake).await {
                continue;
            }
            let line = wake_line(&wake, run_value.as_ref());
            if let Err(e) = dm(handle.to_string(), line).await {
                eprintln!(
                    "ranger: wake {}: {e}",
                    wake["id"].as_str().unwrap_or_default()
                );
                break;
            }

            let mut state = self.state.lock().await;
            let Some(index) = state.wakes.iter().position(|current| {
                current.get("id").and_then(Value::as_str) == wake.get("id").and_then(Value::as_str)
            }) else {
                // It was removed while the DM was pending.  There is no queue
                // change to publish, but the message was successfully sent.
                delivered = true;
                continue;
            };
            let mut after = state.wakes.clone();
            if let Some(cron) = wake.get("cron").and_then(Value::as_str) {
                if let Some(next) = cron_after(cron, now) {
                    if let Some(object) = after[index].as_object_mut() {
                        object.insert("next".into(), js_num(next));
                    }
                } else {
                    after.remove(index);
                }
            } else {
                after.remove(index);
            }
            self.persist(&after).await?;
            state.wakes = after;
            delivered = true;
        }
        Ok(delivered)
    }

    async fn is_live(&self, wake: &Value) -> bool {
        let id = wake.get("id").and_then(Value::as_str);
        self.state
            .lock()
            .await
            .wakes
            .iter()
            .any(|current| current.get("id").and_then(Value::as_str) == id)
    }

    async fn ensure_loaded(&self) -> Result<(), String> {
        let mut state = self.state.lock().await;
        if state.loaded {
            return Ok(());
        }
        let raw = match fs::read_to_string(&self.file).await {
            Ok(raw) => raw,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(_) => String::new(),
        };
        let value = if raw.is_empty() {
            Value::Null
        } else {
            match parse(&raw) {
                Ok(Some(value)) => value,
                Ok(None) | Err(_) => Value::Null,
            }
        };
        state.wakes = value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(parse_wake)
            .collect();
        state.loaded = true;
        Ok(())
    }

    async fn persist(&self, wakes: &[Value]) -> Result<(), String> {
        let text = format!("{}\n", stringify_pretty(&Value::Array(wakes.to_vec())));
        super::files::write_private(&self.file, &text)
            .await
            .map_err(|e| format!("{}: {e}", self.file.display()))
    }
}

fn fresh_id(wakes: &[Value]) -> String {
    loop {
        let id = format!("{:08x}", random::<u32>());
        if !wakes
            .iter()
            .any(|wake| wake.get("id").and_then(Value::as_str) == Some(id.as_str()))
        {
            return id;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Notify;
    use tokio::time::{Duration, sleep};

    fn dm<F, Fut>(f: F) -> WakeDm
    where
        F: Fn(String, String) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Result<(), String>> + Send + 'static,
    {
        Arc::new(move |to, text| Box::pin(f(to, text)))
    }

    fn at(now: f64) -> Value {
        json!({"prompt":"hello", "at": now + 60_000.0})
    }

    #[tokio::test]
    async fn add_persists_normalized_wake_and_restart_reads_it() {
        let dir = tempfile::tempdir().unwrap();
        let now = now_ms() as f64;
        let wakes = RangerWakes::new(dir.path());
        let wake = wakes
            .add(
                &json!({"prompt":"  hello  ", "at": now + 60_000.0}),
                None,
                "mini",
                |_| false,
            )
            .await
            .unwrap();
        assert_eq!(wake["by"], "ranger");
        assert_eq!(wake["prompt"], "hello");
        let restarted = RangerWakes::new(dir.path());
        assert_eq!(restarted.list().await.unwrap(), vec![wake]);
        let text = fs::read_to_string(dir.path().join("ranger/wakes.json"))
            .await
            .unwrap();
        assert!(text.ends_with('\n'));
        assert!(!text.contains(".0"));
    }

    #[tokio::test]
    async fn add_refuses_cron_from_run_and_unknown_run_with_backend() {
        let dir = tempfile::tempdir().unwrap();
        let wakes = RangerWakes::new(dir.path());
        let cron = json!({"prompt":"later", "cron":"0 8 * * *"});
        let error = wakes
            .add(&cron, Some("run-1"), "mini", |_| true)
            .await
            .unwrap_err();
        assert_eq!(error.status, 403);
        assert!(error.message.contains("one time"));
        let null_cron = json!({"prompt":"later", "cron":null, "at":now_ms()+10000});
        assert_eq!(
            wakes
                .add(&null_cron, Some("run-1"), "mini", |_| true)
                .await
                .unwrap_err()
                .status,
            403
        );
        let error = wakes
            .add(
                &json!({"prompt":"result", "run":"run-1"}),
                None,
                "mini",
                |_| false,
            )
            .await
            .unwrap_err();
        assert_eq!(error.status, 404);
        assert_eq!(error.message, "no run run-1 on mini");
    }

    #[tokio::test]
    async fn active_run_waits_then_delivers_its_status_and_removes() {
        let dir = tempfile::tempdir().unwrap();
        let wakes = RangerWakes::new(dir.path());
        let wake = wakes
            .add(
                &json!({"prompt":"read it", "run":"r1"}),
                None,
                "mini",
                |_| true,
            )
            .await
            .unwrap();
        let sent = Arc::new(Mutex::new(Vec::<String>::new()));
        let first = Arc::clone(&sent);
        assert!(
            !wakes
                .deliver_due(
                    "ranger",
                    |_| Some(json!({"active":true, "repo":"canopy", "status":"working"})),
                    dm(move |_, text| {
                        let first = Arc::clone(&first);
                        async move {
                            first.lock().await.push(text);
                            Ok(())
                        }
                    }),
                )
                .await
                .unwrap()
        );
        let second = Arc::clone(&sent);
        assert!(
            wakes
                .deliver_due(
                    "ranger",
                    |_| Some(json!({"active":false, "repo":"canopy", "status":"done"})),
                    dm(move |_, text| {
                        let second = Arc::clone(&second);
                        async move {
                            second.lock().await.push(text);
                            Ok(())
                        }
                    }),
                )
                .await
                .unwrap()
        );
        assert_eq!(
            sent.lock().await.as_slice(),
            &[format!(
                "[wake {}] run r1 in canopy ended done. read it",
                wake["id"].as_str().unwrap()
            )]
        );
        assert!(wakes.list().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_failed_later_dm_keeps_earlier_success_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let wakes = RangerWakes::new(dir.path());
        let now = now_ms() as f64;
        wakes.add(&at(now), None, "mini", |_| false).await.unwrap();
        wakes
            .add(
                &json!({"prompt":"second", "at": now + 60_000.0}),
                None,
                "mini",
                |_| false,
            )
            .await
            .unwrap();
        // Make both due without relying on the wall clock, and force the
        // second send to fail after the first one has been persisted.
        let sent = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&sent);
        assert!(
            wakes
                .deliver_coalesced(
                    "ranger",
                    &|_| None,
                    dm(move |_, _| {
                        let count = Arc::clone(&count);
                        async move {
                            if count.fetch_add(1, Ordering::SeqCst) == 1 {
                                Err("broker down".into())
                            } else {
                                Ok(())
                            }
                        }
                    }),
                    || now + 61_000.0,
                )
                .await
                .unwrap()
        );
        let remaining = RangerWakes::new(dir.path()).list().await.unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0]["prompt"], "second");
    }

    #[tokio::test]
    async fn concurrent_delivery_calls_share_one_dm_pass() {
        let dir = tempfile::tempdir().unwrap();
        let wakes = Arc::new(RangerWakes::new(dir.path()));
        wakes
            .add(&json!({"prompt":"once", "run":"r1"}), None, "mini", |_| {
                true
            })
            .await
            .unwrap();
        let sent = Arc::new(AtomicUsize::new(0));
        let first_entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let dm = {
            let sent = Arc::clone(&sent);
            let entered = Arc::clone(&first_entered);
            let release = Arc::clone(&release);
            dm(move |_, _| {
                let sent = Arc::clone(&sent);
                let entered = Arc::clone(&entered);
                let release = Arc::clone(&release);
                async move {
                    sent.fetch_add(1, Ordering::SeqCst);
                    entered.notify_one();
                    release.notified().await;
                    Ok(())
                }
            })
        };
        let first = {
            let wakes = Arc::clone(&wakes);
            let dm = Arc::clone(&dm);
            tokio::spawn(async move { wakes.deliver_due("ranger", |_| None, dm).await })
        };
        first_entered.notified().await;
        let second = {
            let wakes = Arc::clone(&wakes);
            let dm = Arc::clone(&dm);
            tokio::spawn(async move { wakes.deliver_due("ranger", |_| None, dm).await })
        };
        sleep(Duration::from_millis(5)).await;
        assert_eq!(sent.load(Ordering::SeqCst), 1);
        release.notify_waiters();
        assert!(first.await.unwrap().unwrap());
        assert!(second.await.unwrap().unwrap());
        assert!(wakes.list().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn interrupted_delivery_releases_the_next_attempt() {
        let dir = tempfile::tempdir().unwrap();
        let wakes = Arc::new(RangerWakes::new(dir.path()));
        wakes
            .add(&json!({"prompt":"result","run":"r"}), None, "mini", |_| {
                true
            })
            .await
            .unwrap();
        let sending = Arc::new(Notify::new());
        let leader = {
            let wakes = wakes.clone();
            let sending = sending.clone();
            tokio::spawn(async move {
                wakes
                    .deliver_due(
                        "ranger",
                        |_| None,
                        dm(move |_, _| {
                            sending.notify_one();
                            std::future::pending()
                        }),
                    )
                    .await
            })
        };
        sending.notified().await;
        leader.abort();
        assert!(leader.await.unwrap_err().is_cancelled());
        let retried = tokio::time::timeout(
            Duration::from_secs(2),
            wakes.deliver_due("ranger", |_| None, dm(|_, _| async { Ok(()) })),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(retried);
        assert!(wakes.list().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn failed_persistence_does_not_change_memory() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("blocked");
        fs::write(&blocker, "not a directory").await.unwrap();
        let wakes = RangerWakes::new(&blocker);
        let error = wakes
            .add(
                &json!({"prompt":"cannot save", "at": now_ms() as f64 + 60_000.0}),
                None,
                "mini",
                |_| false,
            )
            .await
            .unwrap_err();
        assert_eq!(error.status, 500);
        assert!(wakes.list().await.unwrap().is_empty());
    }
}
