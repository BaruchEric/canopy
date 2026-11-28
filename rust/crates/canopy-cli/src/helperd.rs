//! The helper daemon's loop (`runHelper` in src/core/helperd.ts): `canopy
//! helper` on a client machine keeps one websocket to the backend's
//! `/api/helper` for as long as the process runs, registered by the query
//! canopy-core `helperd::helper_url` builds, and runs each intent the
//! backend sends through the desktop openers, answering under its id.
//!
//! As the TypeScript does: a ticket for each dial when there is a helper
//! token (`POST /api/auth/ticket` through `ask::Client`, with the ticket's
//! own timeout), none without; a drop retried at doubling waits from 1 s up
//! to 30 s, each said as "lost the backend" once it had registered or
//! "cannot reach <backend>" before; a ping every `ping`, and a backend not
//! heard from (a frame, a ping or a pong) inside `dead` given up on, since
//! a peer whose host went down sends no close; an intent's reply sent only
//! on the socket that carried it, so an action that finishes after a
//! reconnect answers nothing on the new one.
//!
//! What an intent does is `run`: the real openers (`run_intent` over the
//! `Desk`) in the CLI, a fake in the tests. Nothing here opens anything.

use crate::ask::{Client, encode_component, fetch_words};
use canopy_core::emulators::Emulator;
use canopy_core::harness::HARNESSES;
use canopy_core::helper::{Intent, Reply, parse_helper_intent};
use canopy_core::helperd::helper_url;
use canopy_core::js::number_string;
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;

pub type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send>>;
/// where a line of progress goes
pub type Log = Arc<dyn Fn(String) + Send + Sync>;
/// runs one intent; Ok(Some(note)) is a success with a note to hear
pub type Run = Arc<dyn Fn(Intent) -> BoxFut<Result<Option<String>, String>> + Send + Sync>;
/// the simulators and emulators to offer, read again at every dial
pub type Devices = Arc<dyn Fn() -> BoxFut<Vec<Emulator>> + Send + Sync>;
/// the helper token, read before every dial
pub type Token = Arc<dyn Fn() -> Option<String> + Send + Sync>;

pub struct HelperOptions {
    /// the backend's http(s) origin
    pub backend: String,
    pub name: String,
    pub openers: Vec<String>,
    /// `process.platform`
    pub platform: String,
    pub log: Log,
    pub run: Run,
    /// none: the registration lists no devices at all
    pub emulators: Option<Devices>,
    pub ping: Duration,
    pub dead: Duration,
    pub token: Token,
    pub ticket_timeout: Duration,
    pub client: Arc<Client>,
}

/// A running helper: stop it, or ask whether it is registered now.
pub struct Handle {
    stop: watch::Sender<bool>,
    // the CLI only stops it; the tests watch it register and give up
    #[cfg_attr(not(test), allow(dead_code))]
    connected: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

impl Handle {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    /// `stop()`: no more dials, and the socket closed.
    pub fn stop(&self) {
        self.stop.send_replace(true);
    }

    /// Stops and waits for the socket to close.
    pub async fn stopped(self) {
        self.stop();
        let _ = self.task.await;
    }
}

/// `runHelper()`: keep one helper connected until `stop()`. The first
/// connection (or its failure) is logged, not awaited.
pub fn run_helper(opts: HelperOptions) -> Handle {
    let (stop, rx) = watch::channel(false);
    let connected = Arc::new(AtomicBool::new(false));
    let task = tokio::spawn(lifecycle(Arc::new(opts), connected.clone(), rx));
    Handle {
        stop,
        connected,
        task,
    }
}

/// How one socket ended.
enum Ended {
    /// stop() was called
    Stopped,
    /// it went; it had registered when `was` is true
    Gone { was: bool, why: String },
}

/// Resolves once stop() is called.
async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|s| *s).await;
}

/// Waits for `ms`, or less when stop() comes first; true when stopped.
async fn rest(stop: &mut watch::Receiver<bool>, ms: u64) -> bool {
    if *stop.borrow() {
        return true;
    }
    let cut = tokio::select! {
        _ = tokio::time::sleep(Duration::from_millis(ms)) => false,
        _ = stopped(stop) => true,
    };
    cut || *stop.borrow()
}

async fn lifecycle(
    opts: Arc<HelperOptions>,
    connected: Arc<AtomicBool>,
    mut stop: watch::Receiver<bool>,
) {
    let mut wait: u64 = 1_000;
    loop {
        if *stop.borrow() {
            return;
        }
        let ended = dial(&opts, &connected, &mut wait, stop.clone()).await;
        connected.store(false, Ordering::SeqCst);
        let (was, why) = match ended {
            Ended::Stopped => return,
            Ended::Gone { was, why } => (was, why),
        };
        if *stop.borrow() {
            return;
        }
        let secs = number_string(wait as f64 / 1000.0);
        (opts.log)(if was {
            format!("lost the backend{why}, retrying in {secs}s")
        } else {
            format!("cannot reach {}{why}, retrying in {secs}s", opts.backend)
        });
        if rest(&mut stop, wait).await {
            return;
        }
        wait = (wait * 2).min(30_000);
    }
}

/// `ticketFor()`: a one-use ticket for this dial, or None without a
/// token. A refusal, a dead backend or one too slow is the failure.
async fn ticket_for(opts: &HelperOptions) -> Result<Option<String>, String> {
    let Some(token) = (opts.token)().filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    let url = reqwest::Url::parse(&opts.backend)
        .and_then(|b| b.join("/api/auth/ticket"))
        .map_err(|_| "Invalid URL".to_string())?
        .to_string();
    let res = opts
        .client
        .request_as(
            reqwest::Method::POST,
            &url,
            Some(opts.ticket_timeout),
            Some(&token),
        )
        .header("content-type", "application/json")
        .body(r#"{"for":"helper"}"#)
        .send()
        .await
        .map_err(|e| fetch_words(&e, &url))?;
    let status = res.status().as_u16();
    let body: Option<Value> = res
        .text()
        .await
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    let got = |k: &str| body.as_ref().and_then(|b| b.get(k)).and_then(Value::as_str);
    match got("ticket") {
        Some(t) if (200..300).contains(&status) => Ok(Some(t.to_string())),
        _ => Err(match got("error") {
            Some(e) => format!("{status} {e}"),
            None => status.to_string(),
        }),
    }
}

/// TLS for a `wss://` backend: rustls with ring and the platform's roots,
/// as `ask::Client` has them.
fn connector() -> Option<tokio_tungstenite::Connector> {
    use rustls_platform_verifier::ConfigVerifierExt as _;
    let _ = rustls::crypto::ring::default_provider().install_default();
    rustls::ClientConfig::with_platform_verifier()
        .ok()
        .map(|c| tokio_tungstenite::Connector::Rustls(Arc::new(c)))
}

/// `s.slice(0, n)` in UTF-16 units, a halved pair dropped.
fn head(s: &str, n: usize) -> String {
    let mut units: Vec<u16> = s.encode_utf16().take(n).collect();
    if units.last().is_some_and(|u| (0xd800..0xdc00).contains(u)) {
        units.pop();
    }
    String::from_utf16_lossy(&units)
}

/// One dial: the ticket, the devices, the socket, and its life until it
/// goes.
async fn dial(
    opts: &Arc<HelperOptions>,
    connected: &AtomicBool,
    wait: &mut u64,
    mut stop: watch::Receiver<bool>,
) -> Ended {
    // everything before the socket is up gives way to stop() at once
    let up = async {
        let ticket = ticket_for(opts).await.map_err(|e| Ended::Gone {
            was: false,
            why: format!(": no ticket ({e})"),
        })?;
        let emulators = match &opts.emulators {
            Some(list) => Some(list().await),
            None => None,
        };
        let failed = || Ended::Gone {
            was: false,
            why: String::new(),
        };
        let url = helper_url(
            &opts.backend,
            &opts.name,
            &opts.platform,
            &opts.openers,
            &HARNESSES,
            emulators.as_deref(),
        )
        .map_err(|_| failed())?;
        let url = match ticket {
            Some(t) => format!("{url}&ticket={}", encode_component(&t)),
            None => url,
        };
        let (ws, _) =
            tokio_tungstenite::connect_async_tls_with_config(url, None, false, connector())
                .await
                .map_err(|_| failed())?;
        Ok::<_, Ended>((ws, emulators))
    };
    let (mut ws, emulators) = tokio::select! {
        r = up => match r {
            Ok(x) => x,
            Err(e) => return e,
        },
        _ = stopped(&mut stop) => return Ended::Stopped,
    };
    connected.store(true, Ordering::SeqCst);
    *wait = 1_000;
    let mut seen = Instant::now();
    let devices = match &emulators {
        Some(list) if !list.is_empty() => format!("; {} simulators and emulators", list.len()),
        _ => String::new(),
    };
    let openers = if opts.openers.is_empty() {
        "no openers".to_string()
    } else {
        opts.openers.join(", ")
    };
    (opts.log)(format!(
        "registered with {} as {} ({openers}{devices})",
        opts.backend, opts.name
    ));
    // this socket's replies: a run that ends after it went sends into nothing
    let (tx, mut replies) = mpsc::unbounded_channel::<Reply>();
    let mut heart = tokio::time::interval_at(tokio::time::Instant::now() + opts.ping, opts.ping);
    loop {
        tokio::select! {
            _ = stopped(&mut stop) => {
                let _ = tokio::time::timeout(Duration::from_secs(2), ws.close(None)).await;
                return Ended::Stopped;
            }
            _ = heart.tick() => {
                if seen.elapsed() > opts.dead {
                    return Ended::Gone { was: true, why: ": it stopped answering".into() };
                }
                let _ = ws.send(Message::Ping(Default::default())).await;
            }
            Some(r) = replies.recv() => {
                let _ = ws.send(Message::text(r.to_json())).await;
            }
            msg = ws.next() => match msg {
                Some(Ok(Message::Text(text))) => {
                    seen = Instant::now();
                    take(opts, text.as_str(), &tx);
                }
                Some(Ok(Message::Close(frame))) => {
                    let why = frame
                        .map(|f| f.reason.to_string())
                        .filter(|r| !r.is_empty())
                        .map(|r| format!(": {r}"))
                        .unwrap_or_default();
                    return Ended::Gone { was: true, why };
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {
                    seen = Instant::now();
                    // the pong tungstenite queued goes out now
                    let _ = ws.flush().await;
                }
                Some(Ok(_)) => seen = Instant::now(),
                Some(Err(_)) | None => return Ended::Gone { was: true, why: String::new() },
            },
        }
    }
}

/// One text frame: an intent run apart, its outcome logged and answered on
/// this socket, or a frame the helper does not read.
fn take(opts: &Arc<HelperOptions>, text: &str, tx: &mpsc::UnboundedSender<Reply>) {
    let Some(intent) = parse_helper_intent(text) else {
        (opts.log)(format!(
            "ignored a frame the helper does not read: {}",
            head(text, 120)
        ));
        return;
    };
    let what = intent.ask.what();
    let id = intent.id;
    let (run, log, tx) = (opts.run.clone(), opts.log.clone(), tx.clone());
    tokio::spawn(async move {
        match run(intent).await {
            Ok(note) => {
                let note = note.filter(|n| !n.is_empty());
                log(match &note {
                    Some(n) => format!("{what}: {n}"),
                    None => format!("opened {what}"),
                });
                let _ = tx.send(Reply::Ok { id, note });
            }
            Err(error) => {
                log(format!("could not open {what}: {error}"));
                let _ = tx.send(Reply::Error { id, error });
            }
        }
    });
}

#[cfg(test)]
mod tests;
