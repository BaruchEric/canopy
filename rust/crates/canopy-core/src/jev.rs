//! The Jev classifier through the Vercel AI Gateway (`src/core/jev.ts`), asked
//! the verdict, judge and scenario questions.
//!
//! The TypeScript calls `experimental_evaluate` of `ai@7.0.153` on a model
//! from `@ai-sdk/gateway@4.0.126`, so this file is those two packages' part
//! in that one call as well as jev.ts's own. It was read from their source
//! and checked against them with a stand-in gateway, and the tests below
//! hold the bytes that came out:
//!
//! - the request: `POST <base>/decision-model` with the key as a bearer
//!   token, the gateway's protocol, auth method, specification and model
//!   headers, the `ai-o11y-*` headers a Vercel deployment's environment
//!   gives, and a body of `stateParts`, `questions` and an empty
//!   `providerOptions`;
//! - the answer: the SDK's JSON read (a `__proto__` key is refused), the
//!   answer schema, then the checks on every answer (one per question, the
//!   question's type, a known option, a whole distribution that sums to 1
//!   and has the chosen option on top, a probability in [0, 1]) and a
//!   refusal;
//! - the words of every failure, because a flow parks on them and writes
//!   them into its record;
//! - jev.ts's own part: three attempts of six seconds, every failure tried
//!   again (the gateway package wraps each one, so `isRetryable` never
//!   sees the `APICallError` it asks about), and the answers cut down to
//!   the fields canopy reads.
//!
//! canopy-core has no HTTP client. The caller hands in a [`JevTransport`]
//! that makes one POST and says what came back as a [`JevWire`], and
//! everything else is decided here.
//!
//! Where this parts from the SDK, on purpose and in the open:
//!
//! - A body JavaScript reads and serde_json cannot hold (a lone surrogate
//!   escape, a number past f64, nesting past 128) is taken as an answer
//!   that could not be read. The SDK would read it.
//! - The question sets hold choice and boolean questions only, so the
//!   score and box checks are not here.
//! - The SDK refuses a body over 2 GiB. Nothing here counts the bytes.
//! - A failure below HTTP that Bun words itself (a certificate that does
//!   not verify, a header value fetch will not send) carries the Rust
//!   client's words, as [`JevWire::Other`] says.

use crate::js::{keys as js_keys, num as js_num, template, truthy};
use crate::jsjson;
use crate::pathx::js_trim;
use crate::verdict::{judge_questions, scenario_questions, verdict_questions};
use serde_json::{Map, Value, json};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

/// The gateway model id Jev runs under.
pub const JEV_MODEL: &str = "typesafe-ai/jev";

/// Jev answers in a few hundred ms; the gateway occasionally hangs, so each
/// attempt is short and retried.
pub const ATTEMPT_TIMEOUT_MS: u64 = 6_000;

/// Attempts per call.
pub const ATTEMPTS: usize = 3;

/// Where `createGateway()` sends when it is given no `baseURL`, which is
/// how jev.ts calls it.
pub const GATEWAY_BASE_URL: &str = "https://ai-gateway.vercel.sh/v4/ai";

/// The environment variables read, in order, for the gateway's key.
pub const GATEWAY_KEY_ENVS: [&str; 2] = ["AI_GATEWAY_API_KEY", "VERCEL_AI_GATEWAY_API_KEY"];

/// `createO11yHeaders()`: a Vercel deployment's variables and the header
/// each one becomes. The request id comes from Vercel's request context,
/// which only exists inside a Vercel function, so it has no row.
const O11Y_ENVS: [(&str, &str); 4] = [
    ("VERCEL_DEPLOYMENT_ID", "ai-o11y-deployment-id"),
    ("VERCEL_ENV", "ai-o11y-environment"),
    ("VERCEL_REGION", "ai-o11y-region"),
    ("VERCEL_PROJECT_ID", "ai-o11y-project-id"),
];

/// What `AbortSignal.timeout()` rejects a fetch with in Bun.
const TIMED_OUT: &str = "The operation timed out.";

/// `asGatewayError`'s default message.
const REQUEST_FAILED: &str = "Gateway request failed";

/// `tolerance` in the SDK's decision checks.
const TOLERANCE: f64 = 1e-6;

/// `GatewayAuthenticationError.createContextualError` when a key was given.
const BAD_KEY: &str = "AI Gateway authentication failed: Invalid API key or token.\n\nCreate a new API key: https://vercel.com/d?to=%2F%5Bteam%5D%2F%7E%2Fai%2Fapi-keys\n\nProvide an API key or Vercel access token via 'apiKey' option or 'AI_GATEWAY_API_KEY' environment variable.";

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The gateway's key out of a list of variables: the first of
/// [`GATEWAY_KEY_ENVS`] that is not blank, untrimmed.
pub fn gateway_api_key_in(env: &[(String, String)]) -> Option<String> {
    for name in GATEWAY_KEY_ENVS {
        if let Some((_, value)) = env.iter().find(|(k, _)| k == name)
            && !js_trim(value).is_empty()
        {
            return Some(value.clone());
        }
    }
    None
}

/// `gatewayApiKey()`: an empty or blank value is the same as no key at
/// all. It would only buy a doomed call, where an absent one parks the
/// gate as ask.
pub fn gateway_api_key() -> Option<String> {
    for name in GATEWAY_KEY_ENVS {
        if let Ok(value) = std::env::var(name)
            && !js_trim(&value).is_empty()
        {
            return Some(value);
        }
    }
    None
}

/// `hasGatewayKey()`
pub fn has_gateway_key() -> bool {
    gateway_api_key().is_some()
}

/// [`has_gateway_key`] against a list of variables.
pub fn has_gateway_key_in(env: &[(String, String)]) -> bool {
    gateway_api_key_in(env).is_some()
}

/// The `ai-o11y-*` headers this process's environment gives.
pub fn o11y_headers() -> Vec<(&'static str, String)> {
    O11Y_ENVS
        .iter()
        .filter_map(|(var, header)| {
            let value = std::env::var(var).ok().filter(|v| !v.is_empty())?;
            Some((*header, value))
        })
        .collect()
}

/// A call that gave no answers. `message` is the JavaScript error's
/// `message`, which is all a caller prints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JevError {
    pub message: String,
}

impl JevError {
    fn new(message: impl Into<String>) -> JevError {
        JevError {
            message: message.into(),
        }
    }
}

impl fmt::Display for JevError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for JevError {}

/// The one POST an attempt makes. A transport adds its own `user-agent`
/// (the SDK's names the SDK and Bun, which a Rust client is not) and
/// sends the rest as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JevRequest {
    pub url: String,
    /// lower-case names, values as fetch sends them
    pub headers: Vec<(&'static str, String)>,
    pub body: String,
}

/// What came back from one POST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JevWire {
    /// The gateway answered. The body is its bytes, whatever the status.
    Answer { status: u16, body: Vec<u8> },
    /// The socket failed: nothing listening, a reset, a connection closed
    /// before or in the middle of the answer. The SDK makes all of these
    /// one `APICallError` with no body.
    Network,
    /// A failure the SDK passes on in the failure's own words. A name that
    /// does not resolve is `getaddrinfo ENOTFOUND <host>` in Bun.
    Other(String),
}

/// One POST to the gateway. A transport sets no timeout of its own and
/// never tries twice: the attempt's clock and the retries are here.
pub trait JevTransport: Send + Sync {
    fn post<'a>(&'a self, req: &'a JevRequest) -> BoxFut<'a, JevWire>;
}

/// Where and how a [`JevClient`] asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JevConfig {
    /// `<base>/decision-model` is what gets the POST
    pub base_url: String,
    pub api_key: String,
    pub attempt_timeout: Duration,
    pub attempts: usize,
    pub o11y: Vec<(&'static str, String)>,
}

impl JevConfig {
    /// The gateway jev.ts reaches, with this key.
    pub fn new(api_key: impl Into<String>) -> JevConfig {
        JevConfig {
            base_url: GATEWAY_BASE_URL.into(),
            api_key: api_key.into(),
            attempt_timeout: Duration::from_millis(ATTEMPT_TIMEOUT_MS),
            attempts: ATTEMPTS,
            o11y: Vec::new(),
        }
    }
}

/// fetch drops the HTTP whitespace around a header's value.
fn header_value(v: &str) -> String {
    v.trim_matches([' ', '\t', '\r', '\n']).to_string()
}

/// The request `GatewayDecisionModel.doDecide` makes for these questions
/// and this state.
pub fn request(config: &JevConfig, questions: &Value, state: &str) -> JevRequest {
    let mut headers = vec![
        ("content-type", "application/json".to_string()),
        (
            "authorization",
            header_value(&format!("Bearer {}", config.api_key)),
        ),
        ("ai-gateway-protocol-version", "0.0.1".to_string()),
        ("ai-gateway-auth-method", "api-key".to_string()),
        ("ai-decision-model-specification-version", "4".to_string()),
        ("ai-model-id", JEV_MODEL.to_string()),
    ];
    for (name, value) in &config.o11y {
        headers.push((name, header_value(value)));
    }
    // `withoutTrailingSlash`
    let base = config
        .base_url
        .strip_suffix('/')
        .unwrap_or(&config.base_url);
    let body = json!({
        "stateParts": [{ "type": "text", "text": state }],
        "questions": questions,
        "providerOptions": {},
    });
    JevRequest {
        url: format!("{base}/decision-model"),
        headers,
        body: jsjson::stringify_compact(&body),
    }
}

/// `secureJsonParse`'s filter: an object with a `__proto__` key, or a
/// `constructor` key holding an object with a `prototype` key.
fn forbidden(v: &Value) -> bool {
    match v {
        Value::Object(m) => {
            m.contains_key("__proto__")
                || matches!(m.get("constructor"), Some(Value::Object(c)) if c.contains_key("prototype"))
                || m.values().any(forbidden)
        }
        Value::Array(a) => a.iter().any(forbidden),
        _ => false,
    }
}

/// `secureJsonParse(text)`, None where it throws (and where serde_json
/// cannot hold what JavaScript would read, as the header says).
fn secure_parse(text: &str) -> Option<Value> {
    let v = jsjson::parse(text).ok().flatten()?;
    (!forbidden(&v)).then_some(v)
}

/// `GatewayError`'s message: the generation id, when there is one, in
/// brackets after the words.
fn with_generation(message: &str, generation: Option<&Value>) -> String {
    if truthy(generation) {
        format!("{message} [{}]", template(generation))
    } else {
        message.to_string()
    }
}

/// `gatewayErrorResponseSchema`: the error's message, its type and the
/// generation id, or None when the value is not that shape.
fn error_shape(v: &Value) -> Option<(&str, Option<&str>, Option<&Value>)> {
    let nullish_string =
        |x: Option<&Value>| matches!(x, None | Some(Value::Null | Value::String(_)));
    let o = v.as_object()?;
    let error = o.get("error")?.as_object()?;
    let message = error.get("message")?.as_str()?;
    let code_ok = matches!(
        error.get("code"),
        None | Some(Value::Null | Value::String(_) | Value::Number(_))
    );
    if !nullish_string(error.get("type")) || !code_ok || !nullish_string(o.get("generationId")) {
        return None;
    }
    let kind = error.get("type").and_then(Value::as_str);
    Some((message, kind, o.get("generationId")))
}

/// `createGatewayErrorFromResponse`: the message of the error the gateway
/// package makes from a body that is not a decision, or from none at all.
fn gateway_error(response: Option<&Value>, default_message: &str) -> JevError {
    let Some((message, kind, generation)) = response.and_then(error_shape) else {
        let generation = response
            .and_then(Value::as_object)
            .and_then(|o| o.get("generationId"));
        return JevError::new(with_generation(
            &format!("Invalid error response format: {default_message}"),
            generation,
        ));
    };
    // every other type, known or not, keeps the gateway's own message
    let words = if kind == Some("authentication_error") {
        BAD_KEY
    } else {
        message
    };
    JevError::new(with_generation(words, generation))
}

/// a JSON number, which zod's `z.number()` takes
fn number(v: Option<&Value>) -> Option<f64> {
    v.filter(|x| x.is_number()).and_then(Value::as_f64)
}

/// an optional key that, when it is there, must pass `ok`
fn optional(v: Option<&Value>, ok: impl Fn(&Value) -> bool) -> bool {
    v.is_none_or(ok)
}

/// an optional object whose listed keys are optional numbers
fn optional_numbers(v: Option<&Value>, keys: &[&str]) -> bool {
    optional(v, |x| {
        x.as_object()
            .is_some_and(|o| keys.iter().all(|k| optional(o.get(*k), Value::is_number)))
    })
}

/// `gatewayDecisionWarningSchema`
fn warning_ok(v: &Value) -> bool {
    let Some(o) = v.as_object() else {
        return false;
    };
    let string = |k: &str| o.get(k).is_some_and(Value::is_string);
    let optional_string = |k: &str| optional(o.get(k), Value::is_string);
    match o.get("type").and_then(Value::as_str) {
        Some("unsupported" | "compatibility") => string("feature") && optional_string("details"),
        Some("deprecated") => string("setting") && string("message"),
        Some("other") => string("message"),
        _ => false,
    }
}

/// `gatewayDecisionAnswerSchema`: one answer with only the keys its type
/// has, or None when it is not an answer.
fn answer_shape(v: &Value) -> Option<Value> {
    let o = v.as_object()?;
    let probabilities = || -> Option<Option<&Value>> {
        match o.get("probabilities") {
            None => Some(None),
            Some(p) => p
                .as_object()
                .is_some_and(|m| m.values().all(Value::is_number))
                .then_some(Some(p)),
        }
    };
    let mut out = Map::new();
    let kind = o.get("type")?.as_str()?;
    out.insert("type".into(), json!(kind));
    match kind {
        "choice" => {
            out.insert("choice".into(), json!(o.get("choice")?.as_str()?));
            if let Some(p) = probabilities()? {
                out.insert("probabilities".into(), p.clone());
            }
        }
        "score" => {
            out.insert(
                "score".into(),
                o.get("score").filter(|x| x.is_number())?.clone(),
            );
            if let Some(p) = probabilities()? {
                out.insert("probabilities".into(), p.clone());
            }
        }
        "boolean" => {
            let p = o.get("probability").filter(|x| x.is_number())?;
            out.insert("probability".into(), p.clone());
        }
        "refusal" => {}
        _ => return None,
    }
    Some(Value::Object(out))
}

/// A body that passed `gatewayDecisionResponseSchema`.
struct Decision {
    answers: Map<String, Value>,
    probability_decimals: Option<f64>,
    score_decimals: Option<f64>,
}

/// `gatewayDecisionResponseSchema`, None when the body is not a decision.
fn decision(v: &Value) -> Option<Decision> {
    let o = v.as_object()?;
    let mut answers = Map::new();
    for (id, answer) in o.get("answers")?.as_object()? {
        answers.insert(id.clone(), answer_shape(answer)?);
    }
    let rest_ok = optional(o.get("model"), Value::is_string)
        && optional_numbers(o.get("rounding"), &["probabilityDecimals", "scoreDecimals"])
        && optional_numbers(o.get("usage"), &["inputTokens", "outputTokens"])
        && optional(o.get("warnings"), |w| {
            w.as_array().is_some_and(|a| a.iter().all(warning_ok))
        })
        && optional(o.get("providerMetadata"), |m| {
            m.as_object()
                .is_some_and(|m| m.values().all(Value::is_object))
        });
    if !rest_ok {
        return None;
    }
    let rounding = |key: &str| number(o.get("rounding").and_then(|r| r.get(key)));
    Some(Decision {
        answers,
        probability_decimals: rounding("probabilityDecimals"),
        score_decimals: rounding("scoreDecimals"),
    })
}

/// `roundingError(decimals)` in `validateDecisionAnswers`
fn rounding_error(decimals: Option<f64>) -> Result<f64, JevError> {
    match decimals {
        None => Ok(0.0),
        Some(d) if d.fract() != 0.0 || !(0.0..=15.0).contains(&d) => Err(JevError::new(
            "Decision rounding decimals must be integers between 0 and 15.",
        )),
        Some(d) => Ok(0.5 * 10f64.powf(-d)),
    }
}

/// `isProbability`
fn probability(v: Option<&Value>) -> Option<f64> {
    number(v).filter(|p| (0.0..=1.0).contains(p))
}

/// `validateDistribution`, then the chosen option against the rest.
fn check_distribution(
    id: &str,
    probabilities: &Value,
    criteria: &Map<String, Value>,
    choice: &str,
    rounding: f64,
) -> Result<(), JevError> {
    let given = probabilities.as_object();
    let whole = given.is_some_and(|g| {
        g.len() == criteria.len()
            && criteria.keys().all(|k| g.contains_key(k))
            && g.values().all(|p| probability(Some(p)).is_some())
    });
    let Some(given) = given.filter(|_| whole) else {
        return Err(JevError::new(format!(
            "Question \"{id}\" must have a complete distribution of finite probabilities in [0, 1]."
        )));
    };
    // `Object.values()` order, because a sum of doubles depends on it
    let values: Vec<f64> = js_keys(Some(probabilities))
        .into_iter()
        .filter_map(|k| given.get(k).and_then(Value::as_f64))
        .collect();
    let sum = values.iter().fold(0.0, |total, p| total + p);
    if (sum - 1.0).abs() > TOLERANCE + criteria.len() as f64 * rounding {
        return Err(JevError::new(format!(
            "Question \"{id}\" probabilities must sum to 1 within the declared rounding precision."
        )));
    }
    let selected = given
        .get(choice)
        .and_then(Value::as_f64)
        .unwrap_or(f64::NAN);
    if values
        .iter()
        .any(|p| *p > selected + TOLERANCE + 2.0 * rounding)
    {
        return Err(JevError::new(format!(
            "Question \"{id}\" did not select a highest-probability option."
        )));
    }
    Ok(())
}

/// `validateDecisionAnswers`, then `decide`'s refusal.
fn check_answers(questions: &Value, d: &Decision) -> Result<(), JevError> {
    let rounding = rounding_error(d.probability_decimals)?;
    // no question here is a score, but a bad precision for one fails the call
    rounding_error(d.score_decimals)?;
    let empty = Map::new();
    let questions = questions.as_object().unwrap_or(&empty);
    if d.answers.len() != questions.len() || !questions.keys().all(|k| d.answers.contains_key(k)) {
        return Err(JevError::new(
            "Decision must return exactly one answer for every question.",
        ));
    }
    let mut refused: Vec<&String> = Vec::new();
    for (id, question) in questions {
        let Some(answer) = d.answers.get(id) else {
            continue;
        };
        let kind = answer.get("type").and_then(Value::as_str);
        if kind == Some("refusal") {
            continue;
        }
        if kind != question.get("type").and_then(Value::as_str) {
            return Err(JevError::new(format!(
                "Question \"{id}\" returned an answer with the wrong type."
            )));
        }
        match kind {
            Some("choice") => {
                let criteria = question.get("criteria").and_then(Value::as_object);
                let choice = answer.get("choice").and_then(Value::as_str);
                let (Some(criteria), Some(choice)) = (criteria, choice) else {
                    continue;
                };
                if !criteria.contains_key(choice) {
                    return Err(JevError::new(format!(
                        "Question \"{id}\" selected an unknown option."
                    )));
                }
                if let Some(p) = answer.get("probabilities") {
                    check_distribution(id, p, criteria, choice, rounding)?;
                }
            }
            Some("boolean") if probability(answer.get("probability")).is_none() => {
                return Err(JevError::new(format!(
                    "Question \"{id}\" must return P(true) as a finite probability in [0, 1]."
                )));
            }
            _ => {}
        }
    }
    for id in questions.keys() {
        if d.answers.get(id).and_then(|a| a.get("type")) == Some(&json!("refusal")) {
            refused.push(id);
        }
    }
    if refused.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = refused
        .iter()
        .map(|id| serde_json::to_string(id).unwrap_or_default())
        .collect();
    Err(JevError::new(format!(
        "Decision model \"{JEV_MODEL}\" from provider \"gateway\" refused {} {}.",
        if names.len() == 1 {
            "question"
        } else {
            "questions"
        },
        names.join(", ")
    )))
}

/// The answers one POST's outcome holds for these questions, as `decide()`
/// hands them on, or the error it throws.
pub fn read(questions: &Value, wire: JevWire) -> Result<Map<String, Value>, JevError> {
    let (status, body) = match wire {
        JevWire::Answer { status, body } => (status, body),
        JevWire::Network => return Err(gateway_error(None, REQUEST_FAILED)),
        JevWire::Other(words) => {
            return Err(gateway_error(None, &format!("{REQUEST_FAILED}: {words}")));
        }
    };
    // `new TextDecoder().decode()`: bad bytes replaced, a leading mark dropped
    let text = String::from_utf8_lossy(&body);
    let parsed = secure_parse(text.strip_prefix('\u{feff}').unwrap_or(&text));
    let found = parsed
        .as_ref()
        .filter(|_| (200..300).contains(&status))
        .and_then(decision);
    let Some(found) = found else {
        return Err(gateway_error(parsed.as_ref(), REQUEST_FAILED));
    };
    check_answers(questions, &found)?;
    Ok(found.answers)
}

/// A number as JavaScript writes it back: `1.0` in the gateway's body is
/// `1` in a flow's record.
fn js_number(v: &Value) -> Value {
    v.as_f64().map_or(Value::Null, js_num)
}

/// `{ choice, probabilities }` for a choice question, the choice being one
/// of `allowed`.
fn choice_answer(
    answers: &Map<String, Value>,
    id: &str,
    allowed: [&str; 3],
) -> Result<Value, JevError> {
    let answer = answers.get(id);
    let choice = answer.and_then(|a| a.get("choice"));
    if !choice
        .and_then(Value::as_str)
        .is_some_and(|c| allowed.contains(&c))
    {
        return Err(JevError::new(format!(
            "unexpected {id}: {}",
            template(choice)
        )));
    }
    let mut out = Map::new();
    out.insert("choice".into(), choice.cloned().unwrap_or(Value::Null));
    if let Some(given) = answer.and_then(|a| a.get("probabilities")) {
        let empty = Map::new();
        let map = given.as_object().unwrap_or(&empty);
        let mut probabilities = Map::new();
        for key in js_keys(Some(given)) {
            if let Some(p) = map.get(key) {
                probabilities.insert(key.clone(), js_number(p));
            }
        }
        out.insert("probabilities".into(), Value::Object(probabilities));
    }
    Ok(Value::Object(out))
}

/// `{ probability }` for a boolean question
fn boolean_answer(answers: &Map<String, Value>, id: &str) -> Value {
    let p = answers.get(id).and_then(|a| a.get("probability"));
    json!({ "probability": p.map_or(Value::Null, js_number) })
}

/// `VerdictAnswers` out of the gateway's answers
fn verdict_answers(a: &Map<String, Value>) -> Result<Value, JevError> {
    Ok(json!({
        "outcome": choice_answer(a, "outcome", ["done", "partial", "blocked"])?,
        "needsYou": boolean_answer(a, "needsYou"),
        "offScope": boolean_answer(a, "offScope"),
    }))
}

/// `JudgeAnswers` out of the gateway's answers
fn judge_answers(a: &Map<String, Value>) -> Result<Value, JevError> {
    Ok(json!({
        "fit": choice_answer(a, "fit", ["meets", "partly", "misses"])?,
        "evidence": boolean_answer(a, "evidence"),
        "rules": boolean_answer(a, "rules"),
    }))
}

/// `ScenarioAnswers` out of the gateway's answers
fn scenario_answers(a: &Map<String, Value>) -> Result<Value, JevError> {
    Ok(json!({
        "satisfied": choice_answer(a, "satisfied", ["yes", "partly", "no"])?,
        "evidence": boolean_answer(a, "evidence"),
    }))
}

/// Jev behind a transport.
pub struct JevClient<T> {
    transport: T,
    config: JevConfig,
}

impl<T: JevTransport> JevClient<T> {
    pub fn new(transport: T, config: JevConfig) -> JevClient<T> {
        JevClient { transport, config }
    }

    /// `withRetries()` around one `evaluate()`: one short attempt at a
    /// time, and every failure tried again until the attempts run out.
    async fn ask(
        &self,
        questions: Value,
        state: &str,
        shape: fn(&Map<String, Value>) -> Result<Value, JevError>,
    ) -> Result<Value, JevError> {
        let req = request(&self.config, &questions, state);
        let mut attempt = 1;
        loop {
            let post = self.transport.post(&req);
            let wire = match tokio::time::timeout(self.config.attempt_timeout, post).await {
                Ok(wire) => wire,
                Err(_) => JevWire::Other(TIMED_OUT.into()),
            };
            match read(&questions, wire).and_then(|a| shape(&a)) {
                Ok(answers) => return Ok(answers),
                Err(e) if attempt >= self.config.attempts => return Err(e),
                Err(_) => attempt += 1,
            }
        }
    }

    /// `jev(state)`: the verdict questions.
    pub async fn jev(&self, state: &str) -> Result<Value, JevError> {
        self.ask(verdict_questions(), state, verdict_answers).await
    }

    /// `jevJudge(state)`: the same classifier asked the judge's questions.
    pub async fn jev_judge(&self, state: &str) -> Result<Value, JevError> {
        self.ask(judge_questions(), state, judge_answers).await
    }

    /// `jevScenario(state)`: a holdout scenario's questions.
    pub async fn jev_scenario(&self, state: &str) -> Result<Value, JevError> {
        self.ask(scenario_questions(), state, scenario_answers)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verdict::{decide, decide_judge, decide_scenario, verdict_state};
    use std::sync::{Arc, Mutex};

    /// A transport that answers attempt `n` with `answer(n)` and keeps
    /// every request it was sent.
    struct Fake {
        answer: Box<dyn Fn(usize) -> JevWire + Send + Sync>,
        delay: Duration,
        seen: Mutex<Vec<JevRequest>>,
    }

    impl Fake {
        fn new(answer: impl Fn(usize) -> JevWire + Send + Sync + 'static) -> Arc<Fake> {
            Arc::new(Fake {
                answer: Box::new(answer),
                delay: Duration::ZERO,
                seen: Mutex::new(Vec::new()),
            })
        }

        fn slow(delay: Duration) -> Arc<Fake> {
            Arc::new(Fake {
                answer: Box::new(|_| json_answer(200, &ok())),
                delay,
                seen: Mutex::new(Vec::new()),
            })
        }

        fn requests(&self) -> Vec<JevRequest> {
            self.seen.lock().unwrap().clone()
        }
    }

    impl JevTransport for Arc<Fake> {
        fn post<'a>(&'a self, req: &'a JevRequest) -> BoxFut<'a, JevWire> {
            Box::pin(async move {
                let n = {
                    let mut seen = self.seen.lock().unwrap();
                    seen.push(req.clone());
                    seen.len()
                };
                if !self.delay.is_zero() {
                    tokio::time::sleep(self.delay).await;
                }
                (self.answer)(n)
            })
        }
    }

    fn json_answer(status: u16, body: &Value) -> JevWire {
        text_answer(status, &body.to_string())
    }

    fn text_answer(status: u16, body: &str) -> JevWire {
        JevWire::Answer {
            status,
            body: body.as_bytes().to_vec(),
        }
    }

    fn ok() -> Value {
        json!({
            "answers": {
                "outcome": { "type": "choice", "choice": "done", "probabilities": { "done": 0.94, "partial": 0.04, "blocked": 0.02 } },
                "needsYou": { "type": "boolean", "probability": 0.03 },
                "offScope": { "type": "boolean", "probability": 0.02 },
            }
        })
    }

    /// `ok()` with one answer swapped
    fn ok_with(id: &str, answer: Value) -> Value {
        let mut v = ok();
        v["answers"][id] = answer;
        v
    }

    fn client(fake: &Arc<Fake>) -> JevClient<Arc<Fake>> {
        JevClient::new(fake.clone(), JevConfig::new("probe-key"))
    }

    /// what `jev()` gives for a gateway that always answers this, and how
    /// many requests it took
    async fn verdict_of(wire: JevWire) -> (Result<Value, String>, usize) {
        let fake = Fake::new(move |_| wire.clone());
        let got = client(&fake).jev("s").await.map_err(|e| e.message);
        (got, fake.requests().len())
    }

    async fn fails(wire: JevWire) -> String {
        let (got, requests) = verdict_of(wire).await;
        assert_eq!(requests, ATTEMPTS, "every failure is tried three times");
        got.unwrap_err()
    }

    // jev.test.ts

    #[test]
    fn an_empty_or_blank_key_reads_as_no_key_at_all() {
        let env = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        assert!(!has_gateway_key_in(&env(&[])));
        assert!(!has_gateway_key_in(&env(&[("AI_GATEWAY_API_KEY", "")])));
        assert!(!has_gateway_key_in(&env(&[("AI_GATEWAY_API_KEY", "   ")])));
        assert!(has_gateway_key_in(&env(&[
            ("AI_GATEWAY_API_KEY", "   "),
            ("VERCEL_AI_GATEWAY_API_KEY", "sk-real"),
        ])));
        assert_eq!(
            gateway_api_key_in(&env(&[
                ("AI_GATEWAY_API_KEY", "sk-primary"),
                ("VERCEL_AI_GATEWAY_API_KEY", "sk-fallback"),
            ])),
            Some("sk-primary".into())
        );
        // the value goes out as it was set: only the test for blank trims
        assert_eq!(
            gateway_api_key_in(&env(&[("VERCEL_AI_GATEWAY_API_KEY", " sk-keep-spaces ")])),
            Some(" sk-keep-spaces ".into())
        );
    }

    /// The TypeScript test asks the live gateway and is skipped without a
    /// key. This one asks a transport that answers as the gateway does.
    #[tokio::test]
    async fn a_clean_summary_is_a_go() {
        let fake = Fake::new(|_| json_answer(200, &ok()));
        let state = verdict_state(
            "Committed the two changed files as one commit, abc1234. Nothing left in git status.",
            None,
            Some(true),
        );
        let answers = client(&fake).jev(&state).await.unwrap();
        assert!(
            ["done", "partial", "blocked"]
                .contains(&answers["outcome"]["choice"].as_str().unwrap())
        );
        assert_eq!(decide(&answers)["go"], true);
        assert_eq!(fake.requests().len(), 1);
    }

    // the request, byte for byte as `ai@7.0.153` sent it to a stand-in

    #[tokio::test]
    async fn the_verdict_request_is_the_one_the_sdk_sends() {
        let fake = Fake::new(|_| json_answer(200, &ok()));
        client(&fake).jev("the state\nline two").await.unwrap();
        let req = fake.requests().remove(0);
        assert_eq!(req.url, "https://ai-gateway.vercel.sh/v4/ai/decision-model");
        assert_eq!(
            req.body,
            r#"{"stateParts":[{"type":"text","text":"the state\nline two"}],"questions":{"outcome":{"type":"choice","instructions":"Did the step finish its task?","criteria":{"done":"The task is complete and the summary reports what was done","partial":"Some of the task was done and the rest was left, deferred, or explained away","blocked":"Nothing or almost nothing was done because of an error, a conflict, or a missing decision"}},"needsYou":{"type":"boolean","instructions":"Does the summary ask the user to decide, confirm, or check something before going on?"},"offScope":{"type":"boolean","instructions":"Did the step touch anything outside the repository, or do something beyond what the task asked?"}},"providerOptions":{}}"#
        );
        let mut headers = req.headers.clone();
        headers.sort();
        assert_eq!(
            headers,
            vec![
                ("ai-decision-model-specification-version", "4".to_string()),
                ("ai-gateway-auth-method", "api-key".to_string()),
                ("ai-gateway-protocol-version", "0.0.1".to_string()),
                ("ai-model-id", "typesafe-ai/jev".to_string()),
                ("authorization", "Bearer probe-key".to_string()),
                ("content-type", "application/json".to_string()),
            ]
        );
    }

    #[tokio::test]
    async fn the_judge_and_scenario_requests_are_the_ones_the_sdk_sends() {
        let fake = Fake::new(|n| {
            json_answer(
                200,
                &if n == 1 {
                    json!({ "answers": {
                        "fit": { "type": "choice", "choice": "meets", "probabilities": { "meets": 0.88, "partly": 0.1, "misses": 0.02 } },
                        "evidence": { "type": "boolean", "probability": 0.52 },
                        "rules": { "type": "boolean", "probability": 0.04 },
                    } })
                } else {
                    json!({ "answers": {
                        "satisfied": { "type": "choice", "choice": "yes", "probabilities": { "yes": 0.91, "partly": 0.06, "no": 0.03 } },
                        "evidence": { "type": "boolean", "probability": 0.77 },
                    } })
                },
            )
        });
        let judged = client(&fake).jev_judge("judge state").await.unwrap();
        assert_eq!(
            judged.to_string(),
            r#"{"fit":{"choice":"meets","probabilities":{"meets":0.88,"partly":0.1,"misses":0.02}},"evidence":{"probability":0.52},"rules":{"probability":0.04}}"#
        );
        assert_eq!(decide_judge(&judged)["go"], true);
        let seen = client(&fake).jev_scenario("scenario state").await.unwrap();
        assert_eq!(
            seen.to_string(),
            r#"{"satisfied":{"choice":"yes","probabilities":{"yes":0.91,"partly":0.06,"no":0.03}},"evidence":{"probability":0.77}}"#
        );
        assert!(decide_scenario(&seen).ok);
        let reqs = fake.requests();
        assert_eq!(
            reqs[0].body,
            r#"{"stateParts":[{"type":"text","text":"judge state"}],"questions":{"fit":{"type":"choice","instructions":"Does the work meet the intent and the task it was judged against?","criteria":{"meets":"The work does what the intent and the task ask, and nothing important is missing","partly":"Some of what was asked is there, and some is missing, wrong, or only planned","misses":"The work does not do what was asked, or the idea itself does not hold up"}},"evidence":{"type":"boolean","instructions":"Is what was read (the summary, the check output and the files) enough to trust that answer?"},"rules":{"type":"boolean","instructions":"Does anything break the rules: a host not on the allowed list, a license that forbids this use, spending money, a public repository, or a change to a domain or DNS?"}},"providerOptions":{}}"#
        );
        assert_eq!(
            reqs[1].body,
            r#"{"stateParts":[{"type":"text","text":"scenario state"}],"questions":{"satisfied":{"type":"choice","instructions":"Does what was observed satisfy the story as a user would read it?","criteria":{"yes":"What was observed does what the story asks, as a user would read it","partly":"Some of the story is satisfied and some is missing, wrong, or unclear","no":"What was observed does not do what the story asks, or nothing useful was observed"}},"evidence":{"type":"boolean","instructions":"Is the output and the files enough to say?"}},"providerOptions":{}}"#
        );
    }

    #[test]
    fn a_base_url_loses_one_trailing_slash_and_a_header_its_outer_spaces() {
        let config = JevConfig {
            base_url: "http://127.0.0.1:9/v4/ai/".into(),
            api_key: " sk  two ".into(),
            o11y: vec![("ai-o11y-region", " iad1 ".into())],
            ..JevConfig::new("")
        };
        let req = request(&config, &json!({}), "s");
        assert_eq!(req.url, "http://127.0.0.1:9/v4/ai/decision-model");
        assert!(
            req.headers
                .contains(&("authorization", "Bearer  sk  two".into()))
        );
        assert!(req.headers.contains(&("ai-o11y-region", "iad1".into())));
    }

    // the answers, as the SDK hands them on and jev.ts cuts them down

    #[tokio::test]
    async fn answers_keep_what_canopy_reads_and_drop_the_rest() {
        let (got, requests) = verdict_of(json_answer(200, &ok())).await;
        assert_eq!(requests, 1);
        assert_eq!(
            got.unwrap().to_string(),
            r#"{"outcome":{"choice":"done","probabilities":{"done":0.94,"partial":0.04,"blocked":0.02}},"needsYou":{"probability":0.03},"offScope":{"probability":0.02}}"#
        );
        // keys the schema does not name, a model, usage and warnings change nothing
        let mut extra = ok_with(
            "outcome",
            json!({ "type": "choice", "choice": "done", "extra": 1, "probabilities": { "done": 0.94, "partial": 0.04, "blocked": 0.02 } }),
        );
        extra["model"] = json!("x/y");
        extra["usage"] = json!({ "inputTokens": 3, "outputTokens": 4 });
        extra["warnings"] = json!([{ "type": "other", "message": "careful" }]);
        extra["providerMetadata"] = json!({ "gateway": { "any": [1, null] } });
        let (got, _) = verdict_of(json_answer(200, &extra)).await;
        assert_eq!(
            got.unwrap()["outcome"].to_string(),
            r#"{"choice":"done","probabilities":{"done":0.94,"partial":0.04,"blocked":0.02}}"#
        );
        // no distribution is no `probabilities` key at all
        let bare = ok_with("outcome", json!({ "type": "choice", "choice": "done" }));
        let (got, _) = verdict_of(json_answer(200, &bare)).await;
        assert_eq!(
            got.unwrap().to_string(),
            r#"{"outcome":{"choice":"done"},"needsYou":{"probability":0.03},"offScope":{"probability":0.02}}"#
        );
    }

    #[tokio::test]
    async fn a_whole_number_is_written_as_javascript_writes_it() {
        let body = r#"{"answers":{"outcome":{"type":"choice","choice":"done","probabilities":{"done":1.0,"partial":0.0,"blocked":0}},"needsYou":{"type":"boolean","probability":0.0},"offScope":{"type":"boolean","probability":1.0}}}"#;
        let (got, _) = verdict_of(text_answer(200, body)).await;
        assert_eq!(
            got.unwrap().to_string(),
            r#"{"outcome":{"choice":"done","probabilities":{"done":1,"partial":0,"blocked":0}},"needsYou":{"probability":0},"offScope":{"probability":1}}"#
        );
    }

    #[tokio::test]
    async fn a_byte_order_mark_and_a_2xx_other_than_200_are_read() {
        let mut body = vec![0xef, 0xbb, 0xbf];
        body.extend_from_slice(ok().to_string().as_bytes());
        let (got, requests) = verdict_of(JevWire::Answer { status: 201, body }).await;
        assert!(got.is_ok());
        assert_eq!(requests, 1);
    }

    #[tokio::test]
    async fn declared_rounding_widens_the_sum_and_the_top_option() {
        let mut body = ok_with(
            "outcome",
            json!({ "type": "choice", "choice": "done", "probabilities": { "done": 0.9, "partial": 0.1, "blocked": 0.1 } }),
        );
        assert_eq!(
            fails(json_answer(200, &body)).await,
            "Question \"outcome\" probabilities must sum to 1 within the declared rounding precision."
        );
        body["rounding"] = json!({ "probabilityDecimals": 1 });
        let (got, _) = verdict_of(json_answer(200, &body)).await;
        assert_eq!(got.unwrap()["outcome"]["probabilities"]["done"], 0.9);
        body["rounding"] = json!({ "probabilityDecimals": 1.5 });
        assert_eq!(
            fails(json_answer(200, &body)).await,
            "Decision rounding decimals must be integers between 0 and 15."
        );
        body["rounding"] = json!({ "scoreDecimals": 16 });
        assert_eq!(
            fails(json_answer(200, &body)).await,
            "Decision rounding decimals must be integers between 0 and 15."
        );
    }

    // every failure's words, and three attempts for each

    #[tokio::test]
    async fn an_error_body_is_worded_by_its_type() {
        let error = |status: u16, kind: &str, message: &str| {
            json_answer(
                status,
                &json!({ "error": { "message": message, "type": kind } }),
            )
        };
        assert_eq!(
            fails(error(401, "authentication_error", "bad key")).await,
            BAD_KEY
        );
        assert_eq!(
            fails(error(400, "invalid_request_error", "the request was wrong")).await,
            "the request was wrong"
        );
        assert_eq!(
            fails(error(429, "rate_limit_exceeded", "slow down")).await,
            "slow down"
        );
        assert_eq!(
            fails(error(404, "model_not_found", "no such model")).await,
            "no such model"
        );
        assert_eq!(fails(error(500, "a type of its own", "odd")).await, "odd");
        let with_id = json!({ "error": { "message": "it broke", "type": "internal_server_error" }, "generationId": "gen_1" });
        assert_eq!(fails(json_answer(500, &with_id)).await, "it broke [gen_1]");
        // a type and a generation id may be null, and a code a number
        let nulls = json!({ "error": { "message": "m", "type": null, "code": 7, "param": [1] }, "generationId": null });
        assert_eq!(fails(json_answer(503, &nulls)).await, "m");
        // an error body is an error under a 200 too
        assert_eq!(
            fails(error(200, "rate_limit_exceeded", "slow down")).await,
            "slow down"
        );
    }

    #[tokio::test]
    async fn a_body_that_is_neither_an_answer_nor_an_error_is_an_invalid_format() {
        let invalid = "Invalid error response format: Gateway request failed";
        assert_eq!(fails(text_answer(502, "upstream down")).await, invalid);
        assert_eq!(
            fails(json_answer(500, &json!({ "oops": true }))).await,
            invalid
        );
        assert_eq!(fails(text_answer(200, "not json")).await, invalid);
        assert_eq!(fails(text_answer(200, "")).await, invalid);
        assert_eq!(fails(text_answer(500, "  ")).await, invalid);
        assert_eq!(fails(text_answer(500, "null")).await, invalid);
        // an answer with no `type` is not an answer
        let untyped = json!({ "answers": { "outcome": { "choice": "done" }, "needsYou": { "probability": 0.1 }, "offScope": { "probability": 0.1 } } });
        assert_eq!(fails(json_answer(200, &untyped)).await, invalid);
        // an optional key is absent or right, never null
        let mut null_model = ok();
        null_model["model"] = Value::Null;
        assert_eq!(fails(json_answer(200, &null_model)).await, invalid);
        let mut bad_warning = ok();
        bad_warning["warnings"] = json!([{ "type": "unsupported" }]);
        assert_eq!(fails(json_answer(200, &bad_warning)).await, invalid);
        let text_probability = ok_with(
            "needsYou",
            json!({ "type": "boolean", "probability": "0.1" }),
        );
        assert_eq!(fails(json_answer(200, &text_probability)).await, invalid);
        // a good answer under an error status is no answer
        assert_eq!(fails(json_answer(500, &ok())).await, invalid);
        // the id of a body that is no error still follows the words
        let stray = json!({ "oops": true, "generationId": "gen_2" });
        assert_eq!(
            fails(json_answer(500, &stray)).await,
            format!("{invalid} [gen_2]")
        );
        // a `__proto__` key is refused before anything reads the body
        let proto = r#"{"error":{"message":"m","type":"not_found"},"__proto__":{}}"#;
        assert_eq!(fails(text_answer(404, proto)).await, invalid);
    }

    #[tokio::test]
    async fn an_answer_set_is_checked_against_its_questions() {
        let missing = json!({ "answers": {
            "outcome": { "type": "choice", "choice": "done" },
            "needsYou": { "type": "boolean", "probability": 0.03 },
        } });
        let every = "Decision must return exactly one answer for every question.";
        assert_eq!(fails(json_answer(200, &missing)).await, every);
        let more = ok_with("more", json!({ "type": "boolean", "probability": 0.2 }));
        assert_eq!(fails(json_answer(200, &more)).await, every);
        let unknown = ok_with("outcome", json!({ "type": "choice", "choice": "maybe" }));
        assert_eq!(
            fails(json_answer(200, &unknown)).await,
            "Question \"outcome\" selected an unknown option."
        );
        let short = ok_with(
            "outcome",
            json!({ "type": "choice", "choice": "done", "probabilities": { "done": 0.5, "partial": 0.1, "blocked": 0.1 } }),
        );
        assert_eq!(
            fails(json_answer(200, &short)).await,
            "Question \"outcome\" probabilities must sum to 1 within the declared rounding precision."
        );
        let part = ok_with(
            "outcome",
            json!({ "type": "choice", "choice": "done", "probabilities": { "done": 0.9, "partial": 0.1 } }),
        );
        assert_eq!(
            fails(json_answer(200, &part)).await,
            "Question \"outcome\" must have a complete distribution of finite probabilities in [0, 1]."
        );
        let second = ok_with(
            "outcome",
            json!({ "type": "choice", "choice": "partial", "probabilities": { "done": 0.6, "partial": 0.3, "blocked": 0.1 } }),
        );
        assert_eq!(
            fails(json_answer(200, &second)).await,
            "Question \"outcome\" did not select a highest-probability option."
        );
        let over = ok_with("needsYou", json!({ "type": "boolean", "probability": 1.5 }));
        assert_eq!(
            fails(json_answer(200, &over)).await,
            "Question \"needsYou\" must return P(true) as a finite probability in [0, 1]."
        );
        let wrong = ok_with("needsYou", json!({ "type": "choice", "choice": "x" }));
        assert_eq!(
            fails(json_answer(200, &wrong)).await,
            "Question \"needsYou\" returned an answer with the wrong type."
        );
    }

    #[tokio::test]
    async fn a_refusal_names_the_questions_refused() {
        let one = ok_with("needsYou", json!({ "type": "refusal" }));
        assert_eq!(
            fails(json_answer(200, &one)).await,
            "Decision model \"typesafe-ai/jev\" from provider \"gateway\" refused question \"needsYou\"."
        );
        let mut two = one.clone();
        two["answers"]["outcome"] = json!({ "type": "refusal" });
        assert_eq!(
            fails(json_answer(200, &two)).await,
            "Decision model \"typesafe-ai/jev\" from provider \"gateway\" refused questions \"outcome\", \"needsYou\"."
        );
    }

    #[tokio::test]
    async fn a_failure_below_http_is_worded_as_the_sdk_words_it() {
        assert_eq!(
            fails(JevWire::Network).await,
            "Invalid error response format: Gateway request failed"
        );
        assert_eq!(
            fails(JevWire::Other(
                "getaddrinfo ENOTFOUND no-such-host.invalid".into()
            ))
            .await,
            "Invalid error response format: Gateway request failed: getaddrinfo ENOTFOUND no-such-host.invalid"
        );
    }

    #[tokio::test]
    async fn an_attempt_that_hangs_is_cut_off_and_tried_again() {
        let fake = Fake::slow(Duration::from_millis(200));
        let config = JevConfig {
            attempt_timeout: Duration::from_millis(15),
            ..JevConfig::new("k")
        };
        let err = JevClient::new(fake.clone(), config)
            .jev("s")
            .await
            .unwrap_err();
        assert_eq!(
            err.message,
            "Invalid error response format: Gateway request failed: The operation timed out."
        );
        assert_eq!(fake.requests().len(), 3);
    }

    #[tokio::test]
    async fn a_later_attempt_that_answers_ends_the_call() {
        let fake = Fake::new(|n| match n {
            1 => JevWire::Network,
            2 => text_answer(503, "busy"),
            _ => json_answer(200, &ok()),
        });
        assert!(client(&fake).jev("s").await.is_ok());
        assert_eq!(fake.requests().len(), 3);
        // a bad key is asked three times as well: nothing is told apart
        let (_, requests) = verdict_of(json_answer(
            401,
            &json!({ "error": { "message": "bad key", "type": "authentication_error" } }),
        ))
        .await;
        assert_eq!(requests, 3);
    }
}
