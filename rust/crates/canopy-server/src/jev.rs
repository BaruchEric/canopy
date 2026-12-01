//! Jev over HTTP: the transport core's `jev.rs` asks for, and the one
//! gateway a server holds for its flows' verdict and judge gates, its
//! scenario sets, its landing queue and its PR watch (`jev`, `jevJudge` and
//! `jevScenario` as `src/server/index.ts` hands them out when
//! `hasGatewayKey()`).
//!
//! Core decides everything about a call: the request, how an answer is
//! read, the words of a failure, the attempts. This file sends the one
//! POST and says what came back. It names itself in `user-agent`, where
//! the SDK names itself and Bun, and that header is the only byte of the
//! request that differs from the Bun server's.
//!
//! `CANOPY_GATEWAY_URL` is a seam the TypeScript does not have. jev.ts
//! gives `createGateway()` no `baseURL`, so the Bun server always asks
//! `https://ai-gateway.vercel.sh/v4/ai`, and so does this one unless the
//! variable names another base. The parity scripts set it to a stand-in
//! gateway (and turn the Bun server's fetch to the same one), because no
//! test may ask the real gateway. A unit test that builds a gateway from
//! the environment without the variable gets an address nothing listens
//! on, never the real one.
//!
//! A failure below HTTP is one of three things to the SDK, and
//! `failure()` sorts reqwest's errors into them. A name that does not
//! resolve carries Bun's words for it. A socket that fails or closes is
//! the SDK's bodiless error. What is left (a certificate that does not
//! verify, a request that cannot be built) carries the Rust client's own
//! words where Bun has its own, which is the one place a parked gate's
//! reason can read differently here.

use canopy_core::flow::AnswersHook;
use canopy_core::jev::{
    BoxFut, GATEWAY_BASE_URL, JevClient, JevConfig, JevRequest, JevTransport, JevWire,
    gateway_api_key, o11y_headers,
};
use serde_json::Value;
use std::sync::Arc;

use crate::scenarios::{Fut, JudgeError, ScenarioJudge};

/// The base URL to ask in place of the gateway's own (see the header).
pub const GATEWAY_URL_ENV: &str = "CANOPY_GATEWAY_URL";

/// Where a unit test's gateway points when nothing names a stand-in: the
/// discard port on this machine, which refuses the connection.
const NOWHERE: &str = "http://127.0.0.1:9/v4/ai";

const USER_AGENT: &str = concat!("canopy-server/", env!("CARGO_PKG_VERSION"));

/// One POST with reqwest.
pub struct Http {
    client: Option<reqwest::Client>,
}

impl Http {
    fn new() -> Http {
        let _ = rustls::crypto::ring::default_provider().install_default();
        Http {
            client: reqwest::Client::builder().build().ok(),
        }
    }
}

/// What the SDK makes of a request that got no answer.
fn failure(e: &reqwest::Error) -> JevWire {
    let mut words = vec![e.to_string()];
    let mut tls = false;
    let mut src = std::error::Error::source(e);
    while let Some(s) = src {
        // an io error keeps what it wraps out of the source chain
        let wrapped = s
            .downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::get_ref);
        tls = tls || s.is::<rustls::Error>() || wrapped.is_some_and(|w| w.is::<rustls::Error>());
        words.push(s.to_string());
        src = s.source();
    }
    let words = words.join(": ");
    if crate::repohealth::dns_failed(&words) {
        let host = e
            .url()
            .and_then(|u| u.host_str().map(String::from))
            .unwrap_or_default();
        return JevWire::Other(format!("getaddrinfo ENOTFOUND {host}"));
    }
    if tls || e.is_builder() || e.is_redirect() {
        return JevWire::Other(words);
    }
    JevWire::Network
}

impl JevTransport for Http {
    fn post<'a>(&'a self, req: &'a JevRequest) -> BoxFut<'a, JevWire> {
        Box::pin(async move {
            let Some(client) = &self.client else {
                return JevWire::Other("no http client".into());
            };
            let mut post = client.post(&req.url).header("user-agent", USER_AGENT);
            for (name, value) in &req.headers {
                post = post.header(*name, value);
            }
            let res = match post.body(req.body.clone()).send().await {
                Ok(res) => res,
                Err(e) => return failure(&e),
            };
            let status = res.status().as_u16();
            match res.bytes().await {
                Ok(body) => JevWire::Answer {
                    status,
                    body: body.to_vec(),
                },
                Err(e) => failure(&e),
            }
        })
    }
}

/// The base a gateway built from the environment asks.
fn base_url(named: Option<String>) -> String {
    match named.filter(|u| !u.is_empty()) {
        Some(url) => url,
        None if cfg!(test) => NOWHERE.into(),
        None => GATEWAY_BASE_URL.into(),
    }
}

/// Jev for one server.
pub struct Gateway {
    client: JevClient<Http>,
}

impl Gateway {
    /// A gateway asked as `config` says.
    pub fn new(config: JevConfig) -> Arc<Gateway> {
        Arc::new(Gateway {
            client: JevClient::new(Http::new(), config),
        })
    }

    /// The gateway of a server that has a key (`Gates::evaluator`): the
    /// key and a deployment's headers as jev.ts and the SDK read them.
    pub fn from_env() -> Arc<Gateway> {
        let mut config = JevConfig::new(gateway_api_key().unwrap_or_default());
        config.base_url = base_url(std::env::var(GATEWAY_URL_ENV).ok());
        config.o11y = o11y_headers();
        Gateway::new(config)
    }

    /// `jev` as the flows' `evaluator` hook
    pub fn verdict_hook(self: &Arc<Self>) -> AnswersHook {
        let me = self.clone();
        Box::new(move |state: String| {
            let me = me.clone();
            Box::pin(async move { me.client.jev(&state).await.map_err(|e| e.message) })
        })
    }

    /// `jevJudge` as the flows' `judge` hook
    pub fn judge_hook(self: &Arc<Self>) -> AnswersHook {
        let me = self.clone();
        Box::new(move |state: String| {
            let me = me.clone();
            Box::pin(async move { me.client.jev_judge(&state).await.map_err(|e| e.message) })
        })
    }
}

/// `jevScenario` as a scenario pass's judge. A pass says "the judge did
/// not answer" for any failure, so the words stop here.
impl ScenarioJudge for Gateway {
    fn judge<'a>(&'a self, state: &'a str) -> Fut<'a, Result<Value, JudgeError>> {
        Box::pin(async move {
            self.client
                .jev_scenario(state)
                .await
                .map_err(|_| JudgeError::Failed)
        })
    }
}

/// A server's gateway as the scenario judge its hubs take.
pub fn scenario_judge(jev: &Option<Arc<Gateway>>) -> Option<Arc<dyn ScenarioJudge>> {
    jev.clone().map(|g| g as Arc<dyn ScenarioJudge>)
}

/// A stand-in gateway for this crate's tests: an HTTP server on a free
/// port that keeps what it was sent and answers as it is told.
#[cfg(test)]
pub mod standin {
    use super::*;
    use axum::body::Bytes;
    use axum::http::{HeaderMap, Method, StatusCode, Uri};
    use std::sync::Mutex;

    /// One request the stand-in got.
    #[derive(Debug, Clone)]
    pub struct Seen {
        pub method: String,
        pub path: String,
        pub headers: Vec<(String, String)>,
        pub body: String,
    }

    impl Seen {
        pub fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        }

        /// the state a call sent: the text of the body's one state part
        pub fn state(&self) -> String {
            let body: Value = serde_json::from_str(&self.body).unwrap_or_default();
            body["stateParts"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        }

        /// the question ids, in the order sent
        pub fn questions(&self) -> Vec<String> {
            let body: Value = serde_json::from_str(&self.body).unwrap_or_default();
            body["questions"]
                .as_object()
                .map(|q| q.keys().cloned().collect())
                .unwrap_or_default()
        }
    }

    type Answer = dyn Fn(&Seen) -> (u16, String) + Send + Sync;

    pub struct StandIn {
        pub base: String,
        seen: Arc<Mutex<Vec<Seen>>>,
    }

    impl StandIn {
        /// A stand-in that answers each request with `answer`'s status and body.
        pub async fn start(
            answer: impl Fn(&Seen) -> (u16, String) + Send + Sync + 'static,
        ) -> StandIn {
            let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
            let answer: Arc<Answer> = Arc::new(answer);
            let kept = seen.clone();
            let app = axum::Router::new().fallback(
                move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
                    let (kept, answer) = (kept.clone(), answer.clone());
                    async move {
                        let got = Seen {
                            method: method.to_string(),
                            path: uri.path().to_string(),
                            headers: headers
                                .iter()
                                .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
                                .collect(),
                            body: String::from_utf8_lossy(&body).into_owned(),
                        };
                        let (status, body) = answer(&got);
                        kept.lock().unwrap().push(got);
                        (
                            StatusCode::from_u16(status).unwrap(),
                            [("content-type", "application/json")],
                            body,
                        )
                    }
                },
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}/v4/ai", listener.local_addr().unwrap());
            tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });
            StandIn { base, seen }
        }

        /// A stand-in that says yes to whichever question set it is asked.
        pub async fn agreeing() -> StandIn {
            StandIn::start(|seen| (200, agree(&seen.questions()))).await
        }

        pub fn seen(&self) -> Vec<Seen> {
            self.seen.lock().unwrap().clone()
        }

        /// A gateway that asks this stand-in.
        pub fn gateway(&self) -> Arc<Gateway> {
            let mut config = JevConfig::new("standin-key");
            config.base_url = self.base.clone();
            Gateway::new(config)
        }
    }

    /// The body that passes the question set with these ids.
    pub fn agree(questions: &[String]) -> String {
        let first = questions.first().map(String::as_str);
        match first {
            Some("outcome") => verdict("done", 0.03, 0.02),
            Some("fit") => judged("meets", 0.9, 0.02),
            _ => scenario("yes", 0.9),
        }
    }

    /// a verdict answer whose chosen outcome holds 0.94
    pub fn verdict(outcome: &str, needs_you: f64, off_scope: f64) -> String {
        let p = |name: &str| if name == outcome { 0.94 } else { 0.03 };
        serde_json::json!({ "answers": {
            "outcome": { "type": "choice", "choice": outcome, "probabilities": { "done": p("done"), "partial": p("partial"), "blocked": p("blocked") } },
            "needsYou": { "type": "boolean", "probability": needs_you },
            "offScope": { "type": "boolean", "probability": off_scope },
        } })
        .to_string()
    }

    /// a judge answer whose chosen fit holds 0.9
    pub fn judged(fit: &str, evidence: f64, rules: f64) -> String {
        let p = |name: &str| if name == fit { 0.9 } else { 0.05 };
        serde_json::json!({ "answers": {
            "fit": { "type": "choice", "choice": fit, "probabilities": { "meets": p("meets"), "partly": p("partly"), "misses": p("misses") } },
            "evidence": { "type": "boolean", "probability": evidence },
            "rules": { "type": "boolean", "probability": rules },
        } })
        .to_string()
    }

    /// a scenario answer whose chosen reading holds 0.9
    pub fn scenario(satisfied: &str, evidence: f64) -> String {
        let p = |name: &str| if name == satisfied { 0.9 } else { 0.05 };
        serde_json::json!({ "answers": {
            "satisfied": { "type": "choice", "choice": satisfied, "probabilities": { "yes": p("yes"), "partly": p("partly"), "no": p("no") } },
            "evidence": { "type": "boolean", "probability": evidence },
        } })
        .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::standin::{StandIn, verdict};
    use super::*;
    use canopy_core::verdict::{decide, decide_judge, decide_scenario};
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const INVALID: &str = "Invalid error response format: Gateway request failed";

    /// a gateway on `base` whose attempts are short
    fn quick(base: &str) -> Arc<Gateway> {
        let mut config = JevConfig::new("k");
        config.base_url = base.into();
        config.attempt_timeout = Duration::from_millis(300);
        Gateway::new(config)
    }

    /// a listener that takes connections and treats each as `each` says
    async fn raw<F, Fut>(each: F) -> (String, Arc<std::sync::atomic::AtomicUsize>)
    where
        F: Fn(tokio::net::TcpStream) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v4/ai", listener.local_addr().unwrap());
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = count.clone();
        tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                tokio::spawn(each(sock));
            }
        });
        (base, count)
    }

    #[tokio::test]
    async fn the_gateway_gets_the_sdks_request_and_its_answers_come_back() {
        let gateway = StandIn::agreeing().await;
        let jev = gateway.gateway();
        let answers = (jev.verdict_hook())("the state\nline two".into())
            .await
            .unwrap();
        assert_eq!(decide(&answers)["go"], true);
        let judged = (jev.judge_hook())("judge state".into()).await.unwrap();
        assert_eq!(decide_judge(&judged)["go"], true);
        let seen = ScenarioJudge::judge(&*jev, "scenario state").await.unwrap();
        assert!(decide_scenario(&seen).ok);

        let got = gateway.seen();
        assert_eq!(got.len(), 3, "one request an answer");
        let first = &got[0];
        assert_eq!(
            (first.method.as_str(), first.path.as_str()),
            ("POST", "/v4/ai/decision-model")
        );
        assert_eq!(first.header("authorization"), Some("Bearer standin-key"));
        assert_eq!(first.header("content-type"), Some("application/json"));
        assert_eq!(first.header("ai-gateway-protocol-version"), Some("0.0.1"));
        assert_eq!(first.header("ai-gateway-auth-method"), Some("api-key"));
        assert_eq!(
            first.header("ai-decision-model-specification-version"),
            Some("4")
        );
        assert_eq!(first.header("ai-model-id"), Some("typesafe-ai/jev"));
        assert_eq!(first.header("user-agent"), Some(USER_AGENT));
        assert!(first.body.starts_with(r#"{"stateParts":[{"type":"text","text":"the state\nline two"}],"questions":{"outcome":{"type":"choice","#));
        assert!(first.body.ends_with(r#""providerOptions":{}}"#));
        assert_eq!(got[1].questions(), ["fit", "evidence", "rules"]);
        assert_eq!(got[2].questions(), ["satisfied", "evidence"]);
        assert_eq!(got[2].state(), "scenario state");
    }

    #[tokio::test]
    async fn an_error_from_the_gateway_is_three_requests_and_its_words() {
        let gateway = StandIn::start(|_| {
            let body = r#"{"error":{"message":"slow down","type":"rate_limit_exceeded"}}"#;
            (429, body.to_string())
        })
        .await;
        let jev = gateway.gateway();
        let err = (jev.verdict_hook())("s".into()).await.unwrap_err();
        assert_eq!(err, "slow down");
        assert_eq!(gateway.seen().len(), 3);
        // a scenario pass hears only that the judge failed
        let failed = ScenarioJudge::judge(&*jev, "s").await;
        assert_eq!(failed, Err(JudgeError::Failed));
        assert_eq!(gateway.seen().len(), 6);
    }

    #[tokio::test]
    async fn a_later_attempt_that_answers_is_the_answer() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = calls.clone();
        let gateway = StandIn::start(move |_| {
            if n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 2 {
                (502, "upstream down".into())
            } else {
                (200, verdict("partial", 0.1, 0.1))
            }
        })
        .await;
        let answers = (gateway.gateway().verdict_hook())("s".into())
            .await
            .unwrap();
        assert_eq!(answers["outcome"]["choice"], "partial");
        assert_eq!(gateway.seen().len(), 3);
    }

    #[tokio::test]
    async fn nothing_listening_is_the_sdks_bodiless_failure() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v4/ai", listener.local_addr().unwrap());
        drop(listener);
        let err = (quick(&base).verdict_hook())("s".into()).await.unwrap_err();
        assert_eq!(err, INVALID);
    }

    #[tokio::test]
    async fn a_connection_closed_before_or_inside_the_answer_is_the_same_failure() {
        let (base, count) = raw(|sock| async move { drop(sock) }).await;
        let err = (quick(&base).verdict_hook())("s".into()).await.unwrap_err();
        assert_eq!(err, INVALID);
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 3);

        let (base, count) = raw(|mut sock| async move {
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let head = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 500\r\n\r\n{\"answers\":";
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.shutdown().await;
        })
        .await;
        let err = (quick(&base).verdict_hook())("s".into()).await.unwrap_err();
        assert_eq!(err, INVALID);
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn a_gateway_that_never_answers_is_cut_off_three_times() {
        let (base, count) = raw(|mut sock| async move {
            let mut buf = [0u8; 4096];
            while sock.read(&mut buf).await.is_ok_and(|n| n > 0) {}
        })
        .await;
        let err = (quick(&base).verdict_hook())("s".into()).await.unwrap_err();
        assert_eq!(err, format!("{INVALID}: The operation timed out."));
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn a_name_that_does_not_resolve_carries_buns_words() {
        let jev = quick("http://no-such-host.invalid:9/v4/ai");
        let err = (jev.verdict_hook())("s".into()).await.unwrap_err();
        // a resolver that hangs instead of refusing the name runs the attempt out
        let timed_out = format!("{INVALID}: The operation timed out.");
        if err != timed_out {
            assert_eq!(
                err,
                format!("{INVALID}: getaddrinfo ENOTFOUND no-such-host.invalid")
            );
        }
    }

    #[test]
    fn a_test_never_reaches_the_real_gateway_by_default() {
        assert_eq!(base_url(None), NOWHERE);
        assert_eq!(base_url(Some(String::new())), NOWHERE);
        assert_eq!(
            base_url(Some("http://127.0.0.1:1/x".into())),
            "http://127.0.0.1:1/x"
        );
    }
}
