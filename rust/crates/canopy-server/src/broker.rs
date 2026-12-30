//! The small tailchan client used by the server's ranger hook.
//!
//! This is the server-side half of `src/core/chan.ts` needed before the full
//! tailchan routes are ported: config discovery and a direct-message post.
//! The client is deliberately cheap to clone so startup can keep one value and
//! hand it to the caller that owns ranger notifications.  Supplying an
//! explicit config never reads the CLI config file, which keeps tests and
//! disabled gates inert.

use canopy_core::js::template;
use canopy_core::pathx::{js_trim, js_trim_start, js_ws};
use canopy_core::shipper::{HttpRequest, RedirectMode};
use canopy_core::tailchan::{ChanMessage, as_chan_message};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;

/// A tailchan config, matching `ChanConfig` in `src/core/chan.ts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokerConfig {
    /// The broker's normalized HTTP(S) base URL.
    pub url: String,
    /// The server/UI handle (`ChanConfig.as`).
    pub identity: String,
    /// The handle canopy posts as, including ranger DMs.
    pub bot: String,
    /// The channel canopy uses for ordinary notices.
    pub channel: String,
}

/// A lookup over process environment values, where an empty value is absent.
pub type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

impl BrokerConfig {
    /// Resolve config from an explicit environment lookup and CLI config file.
    /// This is the injectable form used by tests and by the gate.
    pub fn from_parts(env: Env<'_>, file: &HashMap<String, String>) -> Option<Self> {
        let url = chan_address(env, file)?;
        let identity = env("CANOPY_TAILCHAN_AS")
            .or_else(|| env("TAILCHAN_HUMAN"))
            .or_else(|| {
                file.get("TAILCHAN_HUMAN")
                    .filter(|value| !value.is_empty())
                    .cloned()
            })
            .unwrap_or_else(|| "canopy-user".into());
        let channel = env("CANOPY_TAILCHAN_CHANNEL").unwrap_or_else(|| "canopy".into());
        Some(Self {
            url,
            identity: identity.to_lowercase(),
            bot: env("CANOPY_TAILCHAN_BOT")
                .unwrap_or_else(|| "canopy".into())
                .to_lowercase(),
            channel: channel.strip_prefix('#').unwrap_or(&channel).to_lowercase(),
        })
    }

    /// Resolve config from the process environment, consulting the CLI file
    /// unless `NODE_ENV=test`, just as `loadChanConfig` does.
    pub fn from_env() -> Option<Self> {
        let lookup = |name: &str| env_var(name);
        let file = if std::env::var("NODE_ENV").ok().as_deref() == Some("test") {
            HashMap::new()
        } else {
            cli_env_file()
        };
        Self::from_parts(&lookup, &file)
    }
}

/// A broker HTTP or protocol error (`ChanError` in `src/core/chan.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChanError {
    pub status: u16,
    pub message: String,
}

impl std::fmt::Display for ChanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// The config/client value a server can hold for its lifetime.
#[derive(Debug, Clone, Default)]
pub struct Broker {
    config: Option<BrokerConfig>,
}

impl Broker {
    /// Construct without reading environment or files.  Pass `None` when the
    /// gate is off or a test has no broker.
    pub fn new(config: Option<BrokerConfig>) -> Self {
        Self { config }
    }

    /// The resolved config, if the broker gate is on.
    pub fn config(&self) -> Option<&BrokerConfig> {
        self.config.as_ref()
    }

    /// A broker JSON call with explicit handle, method and optional Bearer token.
    pub(crate) async fn request_json(
        &self,
        as_handle: &str,
        method: &str,
        path: &str,
        body: Option<String>,
        token: Option<&str>,
    ) -> Result<Value, ChanError> {
        let config = self.config.as_ref().ok_or_else(|| ChanError {
            status: 503,
            message: "no tailchan broker".into(),
        })?;
        let mut headers = vec![("x-tailchan-as".into(), as_handle.to_string())];
        if let Some(tok) = token {
            headers.push(("authorization".into(), format!("Bearer {tok}")));
        }
        if body.is_some() {
            headers.push(("content-type".into(), "application/json".into()));
        }
        let response = crate::outfetch::request(HttpRequest {
            url: format!("{}{path}", config.url),
            method: method.into(),
            headers,
            body,
            redirect: RedirectMode::Follow,
            timeout_ms: 10_000,
        })
        .await
        .map_err(|failure| ChanError {
            status: 502,
            message: match failure {
                crate::outfetch::Failed::Head(why) => {
                    format!("tailchan unreachable at {}: {why}", config.url)
                }
                crate::outfetch::Failed::Body { why, .. } => why,
            },
        })?;

        let parsed = if response.body.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&response.body)
                .unwrap_or_else(|_| Value::String(response.body.clone()))
        };
        if !response.ok() {
            let error = parsed
                .as_object()
                .and_then(|object| object.get("error"))
                .map(|value| template(Some(value)))
                .unwrap_or_else(|| response.body.clone());
            return Err(ChanError {
                status: response.status,
                message: format!("tailchan: {error}"),
            });
        }
        Ok(parsed)
    }

    /// Upload a raw blob (`PUT /v1/blobs`).
    pub(crate) async fn put_blob(
        &self,
        as_handle: &str,
        data: Vec<u8>,
        content_type: &str,
        filename: &str,
    ) -> Result<Value, ChanError> {
        let config = self.config.as_ref().ok_or_else(|| ChanError {
            status: 503,
            message: "no tailchan broker".into(),
        })?;
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .map_err(|e| ChanError {
                status: 502,
                message: format!("tailchan unreachable at {}: {e}", config.url),
            })?;
        let res = client
            .put(format!("{}/v1/blobs", config.url))
            .header("x-tailchan-as", as_handle)
            .header("content-type", content_type)
            .header("x-filename", filename)
            .body(data)
            .send()
            .await
            .map_err(|e| ChanError {
                status: 502,
                message: format!("tailchan unreachable at {}: {e}", config.url),
            })?;
        let status = res.status().as_u16();
        let ok = res.status().is_success();
        let text = res.text().await.unwrap_or_default();
        let parsed: Value = if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or_else(|_| Value::String(text.clone()))
        };
        if !ok {
            let err = parsed
                .as_object()
                .and_then(|o| o.get("error"))
                .map(|v| template(Some(v)))
                .unwrap_or(text);
            return Err(ChanError {
                status,
                message: format!("tailchan: {err}"),
            });
        }
        Ok(parsed)
    }

    /// Download a blob (`GET /v1/blobs/:id`), returning headers and bytes.
    pub(crate) async fn get_blob(
        &self,
        as_handle: &str,
        id: &str,
    ) -> Result<(reqwest::header::HeaderMap, axum::body::Bytes), ChanError> {
        let config = self.config.as_ref().ok_or_else(|| ChanError {
            status: 503,
            message: "no tailchan broker".into(),
        })?;
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder().build().map_err(|e| ChanError {
            status: 502,
            message: format!("tailchan unreachable at {}: {e}", config.url),
        })?;
        let url = format!(
            "{}/v1/blobs/{}",
            config.url,
            canopy_core::js::encode_uri_component(id)
        );
        let res = client
            .get(url)
            .header("x-tailchan-as", as_handle)
            .send()
            .await
            .map_err(|e| ChanError {
                status: 502,
                message: format!("tailchan unreachable at {}: {e}", config.url),
            })?;
        if !res.status().is_success() {
            let status = if res.status().as_u16() == 404 {
                404
            } else {
                502
            };
            return Err(ChanError {
                status,
                message: "no such blob (expired?)".into(),
            });
        }
        let headers = res.headers().clone();
        let bytes = res.bytes().await.map_err(|_| ChanError {
            status: 502,
            message: "no such blob (expired?)".into(),
        })?;
        Ok((headers, bytes))
    }

    /// A broker JSON call under the configured bot identity.
    pub(crate) async fn call(&self, path: &str, body: Option<String>) -> Result<Value, String> {
        let bot = self
            .config
            .as_ref()
            .map(|c| c.bot.clone())
            .ok_or_else(|| "no tailchan broker".to_string())?;
        let method = if body.is_some() { "POST" } else { "GET" };
        self.request_json(&bot, method, path, body, None)
            .await
            .map_err(|e| e.message)
    }

    /// Send a text DM as canopy's bot.  This mirrors `ChanHub.dm`: no notify
    /// switch is consulted, and an absent broker is an error so the caller can
    /// keep the wake for its next attempt.
    pub async fn dm(&self, to: &str, text: &str) -> Result<(), String> {
        self.post_dm(to, text).await.map(|_| ())
    }

    pub(crate) async fn post_dm(&self, to: &str, text: &str) -> Result<ChanMessage, String> {
        let body = serde_json::to_string(&DirectMessage::new(to, text))
            .map_err(|e| format!("could not encode tailchan message: {e}"))?;
        let parsed = self.call("/v1/messages", Some(body)).await?;
        as_chan_message(&parsed)
            .ok_or_else(|| "tailchan answered a post with something that is not a message".into())
    }

    /// Read a handle's unread inbox without advancing its cursor (`GET /v1/inbox?peek=1`).
    pub(crate) async fn peek_inbox(&self, as_handle: &str) -> Result<Value, ChanError> {
        self.request_json(as_handle, "GET", "/v1/inbox?peek=1", None, None)
            .await
    }

    /// Deliver a notice to the configured human, echoing a self-DM to the UI.
    pub(crate) fn notify_human(
        &self,
        text: String,
        events: tokio::sync::broadcast::Sender<String>,
    ) {
        let Some(config) = self.config.clone() else {
            return;
        };
        let broker = self.clone();
        tokio::spawn(async move {
            match broker.post_dm(&config.identity, &text).await {
                Ok(message) if config.bot == config.identity => {
                    let frame = serde_json::json!({"type":"chan","message":message});
                    let _ = events.send(canopy_core::jsjson::stringify_compact(&frame));
                }
                Ok(_) => {}
                Err(error) => eprintln!("tailchan post failed: {error}"),
            }
        });
    }
}

/// The broker request body.  A struct keeps JSON field order the same as the
/// JS object literal: target, kind, body, then the empty metadata object.
#[derive(Serialize)]
struct DirectMessage<'a> {
    to: &'a str,
    kind: &'static str,
    body: &'a str,
    meta: HashMap<&'static str, &'static str>,
}

impl<'a> DirectMessage<'a> {
    fn new(to: &'a str, body: &'a str) -> Self {
        Self {
            to,
            kind: "text",
            body,
            meta: HashMap::new(),
        }
    }
}

/// Parse the CLI's `KEY=value` file (`parseEnvFile` in core/chan.ts).
pub fn parse_env_file(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in text.split('\n') {
        if line
            .chars()
            .any(|character| matches!(character, '\r' | '\u{2028}' | '\u{2029}'))
        {
            continue;
        }
        let t = js_trim_start(line);
        let t = match t.strip_prefix("export") {
            Some(rest) if rest.chars().next().is_some_and(js_ws) => js_trim_start(rest),
            _ => t,
        };
        let Some((key, raw)) = t.split_once('=') else {
            continue;
        };
        let valid = key
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_uppercase() || b == b'_')
            && key
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
        if !valid {
            continue;
        }
        let value = js_trim(raw);
        let bytes = value.as_bytes();
        let quoted = bytes.len() >= 2
            && (bytes[0] == b'"' || bytes[0] == b'\'')
            && bytes[bytes.len() - 1] == bytes[0];
        out.insert(
            key.to_string(),
            if quoted {
                value[1..value.len() - 1].to_string()
            } else {
                value.to_string()
            },
        );
    }
    out
}

/// Resolve the broker URL (`chanConfig`), preferring the process environment
/// over the CLI file and rejecting anything other than an HTTP(S) URL without
/// whitespace.
pub fn chan_address(env: Env<'_>, file: &HashMap<String, String>) -> Option<String> {
    let url = env("CANOPY_TAILCHAN_URL")
        .or_else(|| env("TAILCHAN_URL"))
        .or_else(|| {
            file.get("TAILCHAN_URL")
                .filter(|value| !value.is_empty())
                .cloned()
        })
        .unwrap_or_default();
    let url = url.trim_end_matches('/');
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    (!rest.is_empty() && !rest.chars().any(js_ws)).then(|| url.to_string())
}

/// Read the CLI's optional tailchan env file.
pub fn cli_env_file() -> HashMap<String, String> {
    let dir = env_var("XDG_CONFIG_HOME")
        .unwrap_or_else(|| format!("{}/.config", std::env::var("HOME").unwrap_or_default()));
    std::fs::read_to_string(format!("{dir}/tailchan/env"))
        .map(|text| parse_env_file(&text))
        .unwrap_or_default()
}

fn env_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, extract::Request, http::StatusCode, routing::post};
    use serde_json::json;
    use tokio::net::TcpListener;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
                .filter(|value| !value.is_empty())
        }
    }

    #[test]
    fn config_matches_chan_precedence_defaults_and_normalization() {
        let file =
            parse_env_file("TAILCHAN_URL=\"http://broker.example///\"\nTAILCHAN_HUMAN='ErIc'\n");
        assert_eq!(
            BrokerConfig::from_parts(&env(&[]), &file),
            Some(BrokerConfig {
                url: "http://broker.example".into(),
                identity: "eric".into(),
                bot: "canopy".into(),
                channel: "canopy".into(),
            })
        );
        assert_eq!(
            BrokerConfig::from_parts(
                &env(&[
                    ("CANOPY_TAILCHAN_URL", "http://override:1"),
                    ("CANOPY_TAILCHAN_AS", "Me"),
                    ("CANOPY_TAILCHAN_BOT", "CanopyBot"),
                    ("CANOPY_TAILCHAN_CHANNEL", "#Drop"),
                ]),
                &file,
            ),
            Some(BrokerConfig {
                url: "http://override:1".into(),
                identity: "me".into(),
                bot: "canopybot".into(),
                channel: "drop".into(),
            })
        );
        assert!(
            BrokerConfig::from_parts(&env(&[("TAILCHAN_URL", "not a url")]), &HashMap::new())
                .is_none()
        );
        assert!(BrokerConfig::from_parts(&env(&[]), &HashMap::new()).is_none());
    }

    #[test]
    fn config_file_parser_matches_shell_env_lines() {
        let file = parse_env_file(
            " # comment\nexport TAILCHAN_URL=\"https://chan.example/\"\nTAILCHAN_HUMAN='eric'\nlower=x\n",
        );
        assert_eq!(
            file.get("TAILCHAN_URL").map(String::as_str),
            Some("https://chan.example/")
        );
        assert_eq!(file.get("TAILCHAN_HUMAN").map(String::as_str), Some("eric"));
        assert!(!file.contains_key("lower"));
    }

    #[test]
    fn config_parser_uses_javascript_whitespace_and_line_rules() {
        assert!(parse_env_file("A=abc\r\n").is_empty());
        assert_eq!(
            parse_env_file("\u{feff}A=one").get("A").map(String::as_str),
            Some("one")
        );
        assert_eq!(
            parse_env_file("export\u{feff}A=two")
                .get("A")
                .map(String::as_str),
            Some("two")
        );
        assert_eq!(
            parse_env_file("A=\u{85}three").get("A").map(String::as_str),
            Some("\u{85}three")
        );
        assert!(parse_env_file("A=four\u{2028}five").is_empty());
        assert!(
            BrokerConfig::from_parts(
                &env(&[("CANOPY_TAILCHAN_URL", "http://broker\u{feff}")]),
                &HashMap::new()
            )
            .is_none()
        );
    }

    async fn broker_with(
        status: StatusCode,
        body: Value,
        to: &'static str,
    ) -> (Broker, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new().fallback(post(move |req: Request| {
            let body = body.clone();
            async move {
                assert_eq!(req.uri().path(), "/v1/messages");
                assert_eq!(
                    req.headers().get("x-tailchan-as"),
                    Some(&"canopy".parse().unwrap())
                );
                assert_eq!(
                    req.headers()
                        .get("content-type")
                        .and_then(|v| v.to_str().ok()),
                    Some("application/json")
                );
                let bytes = axum::body::to_bytes(req.into_body(), 1024).await.unwrap();
                let sent: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(
                    sent,
                    json!({ "to": to, "kind": "text", "body": "wake", "meta": {} })
                );
                (status, axum::Json(body))
            }
        }));
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        (
            Broker::new(Some(BrokerConfig {
                url,
                identity: "human".into(),
                bot: "canopy".into(),
                channel: "canopy".into(),
            })),
            server,
        )
    }

    fn message() -> Value {
        json!({ "id": 1, "channel": "dm.canopy+eric", "handle": "canopy", "node": "node", "kind": "text", "body": "wake", "meta": {}, "ts": 1 })
    }

    #[tokio::test]
    async fn registry_keeps_last_good_cards_when_a_refresh_fails() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let reads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = reads.clone();
        let app = Router::new().route("/v1/agents", axum::routing::get(move |req: Request| {
            let count = count.clone();
            async move {
                assert_eq!(req.uri().query(), Some("state=all"));
                assert_eq!(req.headers()["x-tailchan-as"], "canopy");
                if count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    (StatusCode::OK, axum::Json(json!([{"id":"first","node":"mini","handle":"ranger","seenAt":1,"state":"idle"}])))
                } else {
                    (StatusCode::SERVICE_UNAVAILABLE, axum::Json(Value::Null))
                }
            }
        }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let broker = Broker::new(Some(BrokerConfig {
            url,
            bot: "canopy".into(),
            identity: "human".into(),
            channel: "canopy".into(),
        }));
        let registry = crate::registry::Registry::default();
        let (events, _) = tokio::sync::broadcast::channel(4);
        registry.relist(&broker, &events).await.unwrap();
        let first = registry.list();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].id, "first");
        assert!(registry.relist(&broker, &events).await.is_err());
        assert_eq!(registry.list(), first);
        assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 2);
        server.abort();
    }

    #[tokio::test]
    async fn dm_posts_as_the_bot_and_validates_a_message_response() {
        let (broker, server) = broker_with(StatusCode::CREATED, message(), "eric").await;
        assert_eq!(broker.dm("eric", "wake").await, Ok(()));
        server.abort();
    }

    #[tokio::test]
    async fn a_self_addressed_notice_echoes_the_normalized_message() {
        let mut raw = message();
        raw["extra"] = true.into();
        let (mut broker, server) = broker_with(StatusCode::CREATED, raw, "canopy").await;
        broker.config.as_mut().unwrap().identity = "canopy".into();
        let (events, mut rx) = tokio::sync::broadcast::channel(2);
        broker.notify_human("wake".into(), events);
        let frame = tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&frame).unwrap(),
            json!({"type":"chan","message":message()})
        );
        server.abort();
    }

    #[tokio::test]
    async fn dm_preserves_bun_error_words_for_http_and_bad_successes() {
        let (broker, server) =
            broker_with(StatusCode::BAD_REQUEST, json!({ "error": "nope" }), "eric").await;
        assert_eq!(
            broker.dm("eric", "wake").await,
            Err("tailchan: nope".into())
        );
        server.abort();

        let (broker, server) = broker_with(StatusCode::OK, json!({ "id": 1 }), "eric").await;
        assert_eq!(
            broker.dm("eric", "wake").await,
            Err("tailchan answered a post with something that is not a message".into())
        );
        server.abort();
    }

    #[tokio::test]
    async fn peek_inbox_reads_as_the_target_handle_with_peek() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().route(
            "/v1/inbox",
            axum::routing::get(|req: Request| async move {
                assert_eq!(req.uri().query(), Some("peek=1"));
                assert_eq!(req.headers()["x-tailchan-as"], "ranger");
                axum::Json(json!({ "cursor": 7, "messages": [{ "id": 7 }] }))
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let broker = Broker::new(Some(BrokerConfig {
            url,
            identity: "human".into(),
            bot: "canopy".into(),
            channel: "canopy".into(),
        }));
        let inbox = broker.peek_inbox("ranger").await.unwrap();
        assert_eq!(inbox, json!({ "cursor": 7, "messages": [{ "id": 7 }] }));
        server.abort();
    }

    #[tokio::test]
    async fn disabled_dm_does_not_read_or_contact_a_broker() {
        assert_eq!(
            Broker::new(None).dm("eric", "wake").await,
            Err("no tailchan broker".into())
        );
    }
}
