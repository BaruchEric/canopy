//! The registry's long-lived tailchan SSE follower.
//!
//! `src/core/chan.ts` deliberately keeps the stream client small: one GET is
//! made with the bot identity, complete `message` events are decoded, and a
//! monotonically increasing message id is sent back as `since` after a
//! reconnect.  This module owns that transport loop.  Registry reconciliation
//! stays in the parent module, which receives a `ChanMessage` through the
//! callback passed to [`RegistryFollow::new`].

use crate::broker::BrokerConfig;
use canopy_core::tailchan::{ChanMessage, as_chan_message, parse_sse};
use reqwest::header::ACCEPT;
use serde_json::Value;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::watch;

const INITIAL_RECONNECT: Duration = Duration::from_secs(1);
const MAX_RECONNECT: Duration = Duration::from_secs(30);
const FOLLOW_SILENCE: Duration = Duration::from_secs(60);

type MessageHandler = dyn Fn(ChanMessage) + Send + Sync + 'static;
type StreamHandler = dyn Fn(bool) + Send + Sync + 'static;

/// Reconnect and silence timings for a registry follower.
///
/// The public constructor uses the Bun timings (one second initially, capped
/// at thirty seconds, and a one-minute quiet-stream timeout).  Keeping this
/// value injectable makes loopback tests deterministic without changing the
/// production behavior.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    pub initial: Duration,
    pub maximum: Duration,
    pub silence: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            initial: INITIAL_RECONNECT,
            maximum: MAX_RECONNECT,
            silence: FOLLOW_SILENCE,
        }
    }
}

/// A failure from one stream attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FollowError {
    /// The configured broker URL could not be extended with `/v1/stream`.
    InvalidUrl(String),
    /// The process could not construct its shared HTTP client.
    Client(String),
    /// The broker answered with a non-2xx status.
    Http(u16),
    /// The request or response body failed before a clean EOF.
    Transport(String),
    /// No bytes arrived during the configured silence interval.
    Silence,
    /// The caller cancelled the follower.
    #[cfg(test)]
    Stopped,
}

impl fmt::Display for FollowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(error) => write!(f, "invalid tailchan URL: {error}"),
            Self::Client(error) => write!(f, "no tailchan HTTP client: {error}"),
            Self::Http(status) => write!(f, "HTTP {status}"),
            Self::Transport(error) => f.write_str(error),
            Self::Silence => f.write_str("tailchan stream went silent"),
            #[cfg(test)]
            Self::Stopped => f.write_str("tailchan stream stopped"),
        }
    }
}

impl std::error::Error for FollowError {}

/// One configured tailchan stream.  The follower does not interpret registry
/// cards itself; its message callback is where the owning registry updates its
/// map and broadcasts a card delta.
pub(crate) struct RegistryFollow {
    config: BrokerConfig,
    as_handle: String,
    channels: Vec<String>,
    cursor: Mutex<f64>,
    on_message: Arc<MessageHandler>,
    on_stream: Arc<StreamHandler>,
    stop_tx: watch::Sender<bool>,
    started: AtomicBool,
    retry: RetryPolicy,
}

impl RegistryFollow {
    /// Build a follower using Bun's production reconnect timings and an
    /// explicit `x-tailchan-as` handle.
    pub(crate) fn new_as<I, S, M, T>(
        config: BrokerConfig,
        as_handle: impl Into<String>,
        channels: I,
        on_message: M,
        on_stream: T,
    ) -> Arc<Self>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
        M: Fn(ChanMessage) + Send + Sync + 'static,
        T: Fn(bool) + Send + Sync + 'static,
    {
        Self::with_retry_as(
            config,
            as_handle,
            channels,
            on_message,
            on_stream,
            RetryPolicy::default(),
        )
    }

    /// Build a follower using Bun's production reconnect timings.
    pub(crate) fn new<I, S, M, T>(
        config: BrokerConfig,
        channels: I,
        on_message: M,
        on_stream: T,
    ) -> Arc<Self>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
        M: Fn(ChanMessage) + Send + Sync + 'static,
        T: Fn(bool) + Send + Sync + 'static,
    {
        let bot = config.bot.clone();
        Self::with_retry_as(
            config,
            bot,
            channels,
            on_message,
            on_stream,
            RetryPolicy::default(),
        )
    }

    /// Build a follower with explicit timings.  The server uses [`Self::new`]
    /// while local tests use short delays.
    #[cfg(test)]
    pub(crate) fn with_retry<I, S, M, T>(
        config: BrokerConfig,
        channels: I,
        on_message: M,
        on_stream: T,
        retry: RetryPolicy,
    ) -> Arc<Self>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
        M: Fn(ChanMessage) + Send + Sync + 'static,
        T: Fn(bool) + Send + Sync + 'static,
    {
        let bot = config.bot.clone();
        Self::with_retry_as(config, bot, channels, on_message, on_stream, retry)
    }

    pub(crate) fn with_retry_as<I, S, M, T>(
        config: BrokerConfig,
        as_handle: impl Into<String>,
        channels: I,
        on_message: M,
        on_stream: T,
        retry: RetryPolicy,
    ) -> Arc<Self>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
        M: Fn(ChanMessage) + Send + Sync + 'static,
        T: Fn(bool) + Send + Sync + 'static,
    {
        let (stop_tx, _) = watch::channel(false);
        Arc::new(Self {
            config,
            as_handle: as_handle.into(),
            channels: channels.into_iter().map(Into::into).collect(),
            cursor: Mutex::new(0.0),
            on_message: Arc::new(on_message),
            on_stream: Arc::new(on_stream),
            stop_tx,
            started: AtomicBool::new(false),
            retry,
        })
    }

    /// Start the reconnect loop once.  Repeated starts are intentionally
    /// ignored: the Bun `follow` owner has one stop closure for one follower.
    pub(crate) fn start(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::AcqRel) {
            return;
        }
        let this = Arc::clone(self);
        tokio::spawn(async move { this.run().await });
    }

    /// Cancel the current request and prevent future reconnects.
    pub(crate) fn stop(&self) {
        // `send` only notifies current receivers.  `start` creates the first
        // receiver inside its spawned task, so a shutdown that wins that race
        // must leave the value latched for the late subscriber.
        self.stop_tx.send_replace(true);
    }

    /// The last valid message id observed by this follower.
    pub(crate) fn last_id(&self) -> f64 {
        *self.cursor.lock().unwrap()
    }

    /// Run exactly one HTTP attempt.  This is useful to the registry tests and
    /// deliberately does not perform the reconnect sleep.  A cancelled
    /// attempt returns [`FollowError::Stopped`].
    #[cfg(test)]
    pub(crate) async fn run_once(&self) -> Result<(), FollowError> {
        let mut stop = self.stop_tx.subscribe();
        match self.attempt(&mut stop).await {
            Attempt::Stopped => Err(FollowError::Stopped),
            Attempt::Ended { result, .. } => result,
        }
    }

    async fn run(self: Arc<Self>) {
        let mut stop = self.stop_tx.subscribe();
        let mut delay = self.retry.initial;
        loop {
            if *stop.borrow() {
                return;
            }
            let attempt = self.attempt(&mut stop).await;
            let Attempt::Ended { result, connected } = attempt else {
                return;
            };

            // `result` is intentionally not logged here.  Bun's follower
            // swallows stream failures, and URLs/HTTP errors can contain
            // deployment-specific details that should not become logs.
            let _ = result;
            if connected {
                delay = self.retry.initial;
            }
            if !sleep_or_stop(delay, &mut stop).await {
                return;
            }
            delay = delay
                .saturating_mul(2)
                .min(self.retry.maximum.max(self.retry.initial));
        }
    }

    async fn attempt(&self, stop: &mut watch::Receiver<bool>) -> Attempt {
        if *stop.borrow() {
            return Attempt::Stopped;
        }
        let url = match self.stream_url() {
            Ok(url) => url,
            Err(error) => return self.ended(stop, Err(error), false),
        };
        let client = match http_client() {
            Ok(client) => client,
            Err(error) => return self.ended(stop, Err(error), false),
        };
        let request = client
            .get(url)
            .header("x-tailchan-as", self.as_handle.as_str())
            .header(ACCEPT, "text/event-stream");
        let response = tokio::select! {
            changed = stop.changed() => {
                let _ = changed;
                return Attempt::Stopped;
            }
            response = request.send() => response,
        };
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                return self.ended(stop, Err(FollowError::Transport(error.to_string())), false);
            }
        };
        if !response.status().is_success() {
            return self.ended(
                stop,
                Err(FollowError::Http(response.status().as_u16())),
                false,
            );
        }

        (self.on_stream)(true);
        if *stop.borrow() {
            return Attempt::Stopped;
        }
        let result = self.read_body(response, stop).await;
        match result {
            BodyResult::Stopped => Attempt::Stopped,
            BodyResult::Ended(result) => self.ended(stop, result, true),
        }
    }

    fn ended(
        &self,
        stop: &watch::Receiver<bool>,
        result: Result<(), FollowError>,
        connected: bool,
    ) -> Attempt {
        if *stop.borrow() {
            Attempt::Stopped
        } else {
            (self.on_stream)(false);
            Attempt::Ended { result, connected }
        }
    }

    async fn read_body(
        &self,
        mut response: reqwest::Response,
        stop: &mut watch::Receiver<bool>,
    ) -> BodyResult {
        let mut decoder = Utf8Decoder::default();
        let mut buffer = String::new();
        loop {
            if *stop.borrow() {
                return BodyResult::Stopped;
            }
            let next = tokio::select! {
                changed = stop.changed() => {
                    let _ = changed;
                    return BodyResult::Stopped;
                }
                next = tokio::time::timeout(self.retry.silence, response.chunk()) => next,
            };
            let chunk = match next {
                Err(_) => return BodyResult::Ended(Err(FollowError::Silence)),
                Ok(Err(error)) => {
                    return BodyResult::Ended(Err(FollowError::Transport(error.to_string())));
                }
                Ok(Ok(None)) => {
                    buffer.push_str(&decoder.finish());
                    self.deliver_buffer(&mut buffer);
                    return BodyResult::Ended(Ok(()));
                }
                Ok(Ok(Some(chunk))) => chunk,
            };
            buffer.push_str(&decoder.feed(&chunk));
            self.deliver_buffer(&mut buffer);
        }
    }

    fn deliver_buffer(&self, buffer: &mut String) {
        let (events, remainder) = parse_sse(buffer);
        *buffer = remainder;
        for event in events {
            if event.event != "message" {
                continue;
            }
            let Ok(value) = serde_json::from_str::<Value>(&event.data) else {
                continue;
            };
            let Some(message) = as_chan_message(&value) else {
                continue;
            };
            {
                let mut cursor = self.cursor.lock().unwrap();
                if message.id > *cursor {
                    *cursor = message.id;
                }
            }
            (self.on_message)(message);
        }
    }

    fn stream_url(&self) -> Result<reqwest::Url, FollowError> {
        let endpoint = format!("{}/v1/stream", self.config.url.trim_end_matches('/'));
        let mut url = reqwest::Url::parse(&endpoint)
            .map_err(|error| FollowError::InvalidUrl(error.to_string()))?;
        {
            let mut query = url.query_pairs_mut();
            if !self.channels.is_empty() {
                query.append_pair("channels", &self.channels.join(","));
            }
            let cursor = self.last_id();
            if cursor != 0.0 {
                query.append_pair("since", &cursor.to_string());
            }
        }
        Ok(url)
    }
}

enum Attempt {
    Stopped,
    Ended {
        result: Result<(), FollowError>,
        connected: bool,
    },
}

enum BodyResult {
    Stopped,
    Ended(Result<(), FollowError>),
}

async fn sleep_or_stop(delay: Duration, stop: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(delay) => !*stop.borrow(),
        changed = stop.changed() => changed.is_err() || !*stop.borrow(),
    }
}

fn http_client() -> Result<&'static reqwest::Client, FollowError> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            let _ = rustls::crypto::ring::default_provider().install_default();
            reqwest::Client::builder()
                // Bun's fetch follows redirects (and permits a long chain),
                // unlike the shared one-shot client used by broker calls.
                .redirect(reqwest::redirect::Policy::limited(126))
                .build()
                .map_err(|error| error.to_string())
        })
        .as_ref()
        .map_err(|error| FollowError::Client(error.clone()))
}

/// Preserve an incomplete UTF-8 sequence when a broker splits it across HTTP
/// chunks, while matching TextDecoder's replacement behavior for invalid
/// bytes.
struct Utf8Decoder {
    pending: Vec<u8>,
    at_start: bool,
}

impl Default for Utf8Decoder {
    fn default() -> Self {
        Self {
            pending: Vec::new(),
            at_start: true,
        }
    }
}

impl Utf8Decoder {
    fn feed(&mut self, bytes: &[u8]) -> String {
        let mut combined = std::mem::take(&mut self.pending);
        combined.extend_from_slice(bytes);
        let mut rest = combined.as_slice();
        let mut text = String::with_capacity(rest.len());
        loop {
            match std::str::from_utf8(rest) {
                Ok(valid) => {
                    text.push_str(valid);
                    break;
                }
                Err(error) => {
                    let (valid, invalid) = rest.split_at(error.valid_up_to());
                    text.push_str(std::str::from_utf8(valid).expect("validated prefix"));
                    let Some(length) = error.error_len() else {
                        self.pending.extend_from_slice(invalid);
                        break;
                    };
                    text.push(char::REPLACEMENT_CHARACTER);
                    rest = &invalid[length..];
                }
            }
        }
        self.text_at_start(&text)
    }

    fn finish(&mut self) -> String {
        if self.pending.is_empty() {
            return String::new();
        }
        let text = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        self.text_at_start(&text)
    }

    fn text_at_start(&mut self, text: &str) -> String {
        if !self.at_start || text.is_empty() {
            return text.to_string();
        }
        self.at_start = false;
        text.strip_prefix('\u{feff}').unwrap_or(text).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use canopy_core::tailchan::AGENTS_CHANNEL;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::{mpsc, oneshot};

    fn config(url: String) -> BrokerConfig {
        BrokerConfig {
            url,
            identity: "human".into(),
            bot: "canopy-bot".into(),
            channel: "canopy".into(),
        }
    }

    fn message(id: u64) -> String {
        json!({
            "id": id,
            "channel": AGENTS_CHANNEL,
            "handle": "agent",
            "node": "node",
            "kind": "text",
            "body": format!("hello-{id}"),
            "meta": {},
            "ts": id,
        })
        .to_string()
    }

    async fn stream_fixture() -> (
        String,
        Arc<Mutex<Vec<String>>>,
        oneshot::Sender<()>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::new(AtomicUsize::new(0));
        let (shutdown, mut stop) = oneshot::channel();
        let requests_for_server = Arc::clone(&requests);
        let seen_for_server = Arc::clone(&seen);
        let server = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut stop => break,
                    accepted = listener.accept() => {
                        let Ok((mut socket, _)) = accepted else { break };
                        let requests = Arc::clone(&requests_for_server);
                        let number = seen_for_server.fetch_add(1, Ordering::SeqCst) + 1;
                        tokio::spawn(async move {
                            let mut request = Vec::new();
                            let mut chunk = [0_u8; 1024];
                            loop {
                                let Ok(read) = socket.read(&mut chunk).await else { return };
                                if read == 0 { return; }
                                request.extend_from_slice(&chunk[..read]);
                                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                                    break;
                                }
                            }
                            requests.lock().unwrap().push(String::from_utf8_lossy(&request).into_owned());
                            let header = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                            if socket.write_all(header).await.is_err() { return; }
                            if number == 1 {
                                let first = format!("id: 1\nevent: message\ndata: {}\n\n", message(1));
                                let old = format!("data: {}\n\n", message(0));
                                if socket.write_all(first.as_bytes()).await.is_err() { return; }
                                let _ = socket.write_all(old.as_bytes()).await;
                            } else {
                                let second = format!("id: 2\ndata: {}\n\n", message(2));
                                if socket.write_all(second.as_bytes()).await.is_err() { return; }
                                tokio::time::sleep(Duration::from_secs(5)).await;
                            }
                        });
                    }
                }
            }
        });
        (url, requests, shutdown, server)
    }

    #[tokio::test]
    async fn follows_events_with_a_cursor_and_stops_reconnecting() {
        let (url, requests, shutdown, server) = stream_fixture().await;
        let (messages, mut received) = mpsc::unbounded_channel();
        let (states, mut state_changes) = mpsc::unbounded_channel();
        let follower = RegistryFollow::with_retry(
            config(url),
            [AGENTS_CHANNEL],
            move |message| messages.send(message).unwrap(),
            move |up| states.send(up).unwrap(),
            RetryPolicy {
                initial: Duration::from_millis(5),
                maximum: Duration::from_millis(20),
                silence: Duration::from_millis(200),
            },
        );
        follower.start();

        let first = tokio::time::timeout(Duration::from_secs(2), received.recv())
            .await
            .unwrap()
            .unwrap();
        let old = tokio::time::timeout(Duration::from_secs(2), received.recv())
            .await
            .unwrap()
            .unwrap();
        let second = tokio::time::timeout(Duration::from_secs(2), received.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first.id, 1.0);
        assert_eq!(old.id, 0.0);
        assert_eq!(second.id, 2.0);
        assert_eq!(follower.last_id(), 2.0);
        assert_eq!(state_changes.recv().await, Some(true));
        assert_eq!(state_changes.recv().await, Some(false));
        assert_eq!(state_changes.recv().await, Some(true));

        follower.stop();
        tokio::time::sleep(Duration::from_millis(40)).await;
        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].contains("GET /v1/stream?channels=agents HTTP/1.1"));
        assert!(requests[1].contains("GET /v1/stream?channels=agents&since=1 HTTP/1.1"));
        assert!(
            requests[0]
                .to_ascii_lowercase()
                .contains("x-tailchan-as: canopy-bot")
        );

        let _ = shutdown.send(());
        server.abort();
    }

    #[tokio::test]
    async fn reports_http_failure_and_stream_down_without_external_hosts() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 2048];
            let _ = socket.read(&mut request).await;
            socket
                .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
        });
        let (states, mut state_changes) = mpsc::unbounded_channel();
        let follower = RegistryFollow::new(
            config(url),
            [AGENTS_CHANNEL],
            |_| {},
            move |up| states.send(up).unwrap(),
        );
        assert_eq!(follower.run_once().await, Err(FollowError::Http(503)));
        assert_eq!(state_changes.recv().await, Some(false));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn follows_a_loopback_redirect_like_fetch() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let requests_for_server = Arc::clone(&requests);
        let server = tokio::spawn(async move {
            for redirect in [true, false] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut chunk = [0_u8; 1024];
                loop {
                    let read = socket.read(&mut chunk).await.unwrap();
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..read]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                requests_for_server
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&request).into_owned());
                if redirect {
                    socket
                        .write_all(
                            b"HTTP/1.1 302 Found\r\nLocation: /redirected-stream?channels=agents\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                        )
                        .await
                        .unwrap();
                } else {
                    let body = format!("data: {}\n\n", message(7));
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    socket.write_all(response.as_bytes()).await.unwrap();
                }
            }
        });
        let (messages, mut received) = mpsc::unbounded_channel();
        let follower = RegistryFollow::new(
            config(url),
            [AGENTS_CHANNEL],
            move |message| messages.send(message).unwrap(),
            |_| {},
        );
        assert_eq!(follower.run_once().await, Ok(()));
        assert_eq!(received.recv().await.unwrap().id, 7.0);
        server.await.unwrap();
        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].contains("GET /v1/stream?channels=agents HTTP/1.1"));
        assert!(requests[1].contains("GET /redirected-stream?channels=agents HTTP/1.1"));
        assert!(
            requests[1]
                .to_ascii_lowercase()
                .contains("x-tailchan-as: canopy-bot")
        );
    }

    #[tokio::test]
    async fn stop_is_latched_before_the_first_receiver_or_dial() {
        let follower =
            RegistryFollow::new(config("not a URL".into()), [AGENTS_CHANNEL], |_| {}, |_| {});
        follower.stop();
        assert_eq!(follower.run_once().await, Err(FollowError::Stopped));
        follower.start();
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert_eq!(follower.last_id(), 0.0);
    }

    #[test]
    fn invalid_byte_does_not_discard_a_following_split_codepoint() {
        let mut decoder = Utf8Decoder::default();
        assert_eq!(decoder.feed(&[0xff, b'a', 0xe2]), "�a");
        assert_eq!(decoder.feed(&[0x82, 0xac]), "€");
    }

    #[test]
    fn decoder_keeps_a_split_utf8_codepoint() {
        let mut decoder = Utf8Decoder::default();
        assert_eq!(decoder.feed(&[b'a', 0xe2]), "a");
        assert_eq!(decoder.feed(&[0x82, 0xac]), "€");
        assert_eq!(decoder.finish(), "");
    }

    #[test]
    fn decoder_strips_a_bom_split_across_chunks() {
        let mut decoder = Utf8Decoder::default();
        assert_eq!(decoder.feed(&[0xef]), "");
        assert_eq!(decoder.feed(&[0xbb, 0xbf, b'd', b'a', b't', b'a']), "data");
    }
}
