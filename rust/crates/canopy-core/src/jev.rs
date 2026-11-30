//! The Jev classifier through the Vercel AI Gateway (`src/core/jev.ts`), asked
//! the verdict, judge, and scenario questions.
//!
//! `canopy-core` intentionally has no HTTP client dependency; callers (such as
//! `canopy-server`) supply a [`JevTransport`] implementation while this module
//! owns key lookup, request construction, answer validation/parsing, per-attempt
//! timeouts, and retry policy.

use crate::js::template;
use crate::pathx::js_trim;
use crate::verdict::{judge_questions, scenario_questions, verdict_questions};
use serde::{Deserialize, Serialize};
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

/// Maximum attempts per evaluation call.
pub const ATTEMPTS: usize = 3;

/// Default Vercel AI Gateway base URL (`@ai-sdk/gateway` v3).
pub const GATEWAY_BASE_URL: &str = "https://ai-gateway.vercel.sh/v3/ai";

/// Environment variables checked in order for the gateway API key.
pub const GATEWAY_KEY_ENVS: &[&str] = &["AI_GATEWAY_API_KEY", "VERCEL_AI_GATEWAY_API_KEY"];

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Look up the gateway API key in a supplied environment list. An empty or
/// whitespace-only value reads as no key at all.
pub fn gateway_api_key_in(env: &[(String, String)]) -> Option<String> {
    for &name in GATEWAY_KEY_ENVS {
        if let Some((_, value)) = env.iter().find(|(k, _)| k == name)
            && !js_trim(value).is_empty()
        {
            return Some(value.clone());
        }
    }
    None
}

/// Look up the gateway API key in the current process environment. An empty or
/// blank value is the same as no key at all: it would only buy a doomed call,
/// where an absent one parks the gate as ask.
pub fn gateway_api_key() -> Option<String> {
    for &name in GATEWAY_KEY_ENVS {
        if let Ok(value) = std::env::var(name)
            && !js_trim(&value).is_empty()
        {
            return Some(value);
        }
    }
    None
}

/// Whether the process environment holds a non-blank gateway API key.
pub fn has_gateway_key() -> bool {
    gateway_api_key().is_some()
}

/// Pure form of [`has_gateway_key`] against a supplied environment list.
pub fn has_gateway_key_in(env: &[(String, String)]) -> bool {
    gateway_api_key_in(env).is_some()
}

/// Error returned by a Jev transport or answer validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JevError {
    pub message: String,
    pub status_code: Option<u16>,
    pub retryable: bool,
}

impl JevError {
    pub fn retryable(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status_code: None,
            retryable: true,
        }
    }

    pub fn non_retryable(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status_code: None,
            retryable: false,
        }
    }

    /// Mirrors AI SDK's `APICallError(statusCode, message, isRetryable)`.
    pub fn api_call(status_code: u16, message: impl Into<String>, retryable: bool) -> Self {
        Self {
            message: message.into(),
            status_code: Some(status_code),
            retryable,
        }
    }

    /// Classifies an HTTP status code using the same retryability rules as AI
    /// SDK's `APICallError` (408, 409, 429, and 5xx are retryable).
    pub fn from_http_status(status_code: u16, message: impl Into<String>) -> Self {
        let retryable = matches!(status_code, 408 | 409 | 429) || status_code >= 500;
        Self::api_call(status_code, message, retryable)
    }

    pub fn timeout() -> Self {
        Self::retryable(format!("jev attempt timed out after {ATTEMPT_TIMEOUT_MS}ms"))
    }

    pub fn is_retryable(&self) -> bool {
        self.retryable
    }
}

impl fmt::Display for JevError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for JevError {}

/// One evaluation request sent to the gateway transport.
#[derive(Debug, Clone, PartialEq)]
pub struct JevRequest {
    pub model: String,
    pub state: String,
    pub questions: Value,
    pub api_key: Option<String>,
    pub timeout: Duration,
}

impl JevRequest {
    /// JSON body carrying `state` and `questions` (the evaluation model wire payload).
    pub fn body(&self) -> Value {
        json!({
            "state": self.state,
            "questions": self.questions,
        })
    }
}

/// Async transport that sends a single evaluation attempt to the gateway and
/// returns the parsed JSON response (either `{ "answers": { ... } }` or the
/// `answers` object directly). Retries are handled by this module, so
/// implementations should run with `max_retries = 0`.
pub trait JevTransport: Send + Sync {
    fn evaluate<'a>(&'a self, req: &'a JevRequest) -> BoxFut<'a, Result<Value, JevError>>;
}

/// Configuration for [`JevClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JevConfig {
    pub model: String,
    /// Explicit API key; when `None`, falls back to [`gateway_api_key()`].
    pub api_key: Option<String>,
    pub attempt_timeout: Duration,
    pub attempts: usize,
}

impl Default for JevConfig {
    fn default() -> Self {
        Self {
            model: JEV_MODEL.to_string(),
            api_key: None,
            attempt_timeout: Duration::from_millis(ATTEMPT_TIMEOUT_MS),
            attempts: ATTEMPTS,
        }
    }
}

/// Choice outcome for the verdict gate (`VerdictOutcome` in `src/core/types.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VerdictOutcome {
    Done,
    Partial,
    Blocked,
}

/// Choice outcome for the judge gate (`JudgeFit` in `src/core/types.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JudgeFit {
    Meets,
    Partly,
    Misses,
}

/// Choice outcome for a holdout scenario (`ScenarioSatisfied` in `src/core/types.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScenarioSatisfied {
    Yes,
    Partly,
    No,
}

/// A choice question's parsed answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChoiceAnswer<T> {
    pub choice: T,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probabilities: Option<Map<String, Value>>,
}

/// A boolean question's parsed answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoolAnswer {
    pub probability: f64,
}

/// Parsed answers for `VERDICT_QUESTIONS` (`VerdictAnswers` in `src/core/types.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerdictAnswers {
    pub outcome: ChoiceAnswer<VerdictOutcome>,
    pub needs_you: BoolAnswer,
    pub off_scope: BoolAnswer,
}

impl VerdictAnswers {
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("VerdictAnswers serialization cannot fail")
    }
}

/// Parsed answers for `JUDGE_QUESTIONS` (`JudgeAnswers` in `src/core/types.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JudgeAnswers {
    pub fit: ChoiceAnswer<JudgeFit>,
    pub evidence: BoolAnswer,
    pub rules: BoolAnswer,
}

impl JudgeAnswers {
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("JudgeAnswers serialization cannot fail")
    }
}

/// Parsed answers for `SCENARIO_QUESTIONS` (`ScenarioAnswers` in `src/core/types.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScenarioAnswers {
    pub satisfied: ChoiceAnswer<ScenarioSatisfied>,
    pub evidence: BoolAnswer,
}

impl ScenarioAnswers {
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("ScenarioAnswers serialization cannot fail")
    }
}

fn unwrap_answers(raw: &Value) -> &Value {
    raw.get("answers").unwrap_or(raw)
}

fn parse_probabilities(question: Option<&Value>) -> Option<Map<String, Value>> {
    question
        .and_then(|q| q.get("probabilities"))
        .and_then(Value::as_object)
        .cloned()
}

fn parse_bool_probability(answers: &Value, key: &str) -> Result<BoolAnswer, JevError> {
    let p = answers
        .get(key)
        .and_then(|q| q.get("probability"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .ok_or_else(|| JevError::retryable(format!("missing or invalid probability for {key}")))?;
    Ok(BoolAnswer { probability: p })
}

/// Validate and extract [`VerdictAnswers`] from a gateway evaluation response.
pub fn parse_verdict_answers(raw: &Value) -> Result<VerdictAnswers, JevError> {
    let a = unwrap_answers(raw);
    let outcome_q = a.get("outcome");
    let choice_val = outcome_q.and_then(|q| q.get("choice"));
    let choice = match choice_val.and_then(Value::as_str) {
        Some("done") => VerdictOutcome::Done,
        Some("partial") => VerdictOutcome::Partial,
        Some("blocked") => VerdictOutcome::Blocked,
        _ => {
            return Err(JevError::retryable(format!(
                "unexpected outcome: {}",
                template(choice_val)
            )));
        }
    };
    Ok(VerdictAnswers {
        outcome: ChoiceAnswer {
            choice,
            probabilities: parse_probabilities(outcome_q),
        },
        needs_you: parse_bool_probability(a, "needsYou")?,
        off_scope: parse_bool_probability(a, "offScope")?,
    })
}

/// Validate and extract [`JudgeAnswers`] from a gateway evaluation response.
pub fn parse_judge_answers(raw: &Value) -> Result<JudgeAnswers, JevError> {
    let a = unwrap_answers(raw);
    let fit_q = a.get("fit");
    let choice_val = fit_q.and_then(|q| q.get("choice"));
    let choice = match choice_val.and_then(Value::as_str) {
        Some("meets") => JudgeFit::Meets,
        Some("partly") => JudgeFit::Partly,
        Some("misses") => JudgeFit::Misses,
        _ => {
            return Err(JevError::retryable(format!(
                "unexpected fit: {}",
                template(choice_val)
            )));
        }
    };
    Ok(JudgeAnswers {
        fit: ChoiceAnswer {
            choice,
            probabilities: parse_probabilities(fit_q),
        },
        evidence: parse_bool_probability(a, "evidence")?,
        rules: parse_bool_probability(a, "rules")?,
    })
}

/// Validate and extract [`ScenarioAnswers`] from a gateway evaluation response.
pub fn parse_scenario_answers(raw: &Value) -> Result<ScenarioAnswers, JevError> {
    let a = unwrap_answers(raw);
    let sat_q = a.get("satisfied");
    let choice_val = sat_q.and_then(|q| q.get("choice"));
    let choice = match choice_val.and_then(Value::as_str) {
        Some("yes") => ScenarioSatisfied::Yes,
        Some("partly") => ScenarioSatisfied::Partly,
        Some("no") => ScenarioSatisfied::No,
        _ => {
            return Err(JevError::retryable(format!(
                "unexpected satisfied: {}",
                template(choice_val)
            )));
        }
    };
    Ok(ScenarioAnswers {
        satisfied: ChoiceAnswer {
            choice,
            probabilities: parse_probabilities(sat_q),
        },
        evidence: parse_bool_probability(a, "evidence")?,
    })
}

/// One short attempt at a time, retried while the error says it may help.
pub async fn with_retries<T, F, Fut>(
    attempts: usize,
    attempt_timeout: Duration,
    mut attempt_once: F,
) -> Result<T, JevError>
where
    F: FnMut(Duration) -> Fut,
    Fut: Future<Output = Result<T, JevError>>,
{
    let max_attempts = attempts.max(1);
    for attempt in 1..=max_attempts {
        let res = match tokio::time::timeout(attempt_timeout, attempt_once(attempt_timeout)).await {
            Ok(inner) => inner,
            Err(_) => Err(JevError::retryable(format!(
                "jev attempt timed out after {}ms",
                attempt_timeout.as_millis()
            ))),
        };
        match res {
            Ok(value) => return Ok(value),
            Err(err) => {
                if attempt >= max_attempts || !err.is_retryable() {
                    return Err(err);
                }
            }
        }
    }
    unreachable!()
}

/// Configured Jev evaluator backed by a [`JevTransport`].
pub struct JevClient<T> {
    transport: T,
    config: JevConfig,
}

impl<T: JevTransport> JevClient<T> {
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            config: JevConfig::default(),
        }
    }

    pub fn with_config(transport: T, config: JevConfig) -> Self {
        Self { transport, config }
    }

    fn build_request(&self, state: &str, questions: Value, timeout: Duration) -> JevRequest {
        JevRequest {
            model: self.config.model.clone(),
            state: state.to_string(),
            questions,
            api_key: self.config.api_key.clone().or_else(gateway_api_key),
            timeout,
        }
    }

    /// Ask Jev the verdict gate questions (`jev` in `src/core/jev.ts`).
    pub async fn jev(&self, state: &str) -> Result<VerdictAnswers, JevError> {
        let questions = verdict_questions();
        with_retries(self.config.attempts, self.config.attempt_timeout, |timeout| {
            let req = self.build_request(state, questions.clone(), timeout);
            async move {
                let raw = self.transport.evaluate(&req).await?;
                parse_verdict_answers(&raw)
            }
        })
        .await
    }

    /// Ask Jev the judge gate questions (`jevJudge` in `src/core/jev.ts`).
    pub async fn jev_judge(&self, state: &str) -> Result<JudgeAnswers, JevError> {
        let questions = judge_questions();
        with_retries(self.config.attempts, self.config.attempt_timeout, |timeout| {
            let req = self.build_request(state, questions.clone(), timeout);
            async move {
                let raw = self.transport.evaluate(&req).await?;
                parse_judge_answers(&raw)
            }
        })
        .await
    }

    /// Ask Jev the holdout scenario questions (`jevScenario` in `src/core/jev.ts`).
    pub async fn jev_scenario(&self, state: &str) -> Result<ScenarioAnswers, JevError> {
        let questions = scenario_questions();
        with_retries(self.config.attempts, self.config.attempt_timeout, |timeout| {
            let req = self.build_request(state, questions.clone(), timeout);
            async move {
                let raw = self.transport.evaluate(&req).await?;
                parse_scenario_answers(&raw)
            }
        })
        .await
    }

    /// JSON [`Value`] form of [`Self::jev`] for flow/server hooks.
    pub async fn jev_value(&self, state: &str) -> Result<Value, JevError> {
        Ok(self.jev(state).await?.to_value())
    }

    /// JSON [`Value`] form of [`Self::jev_judge`] for flow/server hooks.
    pub async fn jev_judge_value(&self, state: &str) -> Result<Value, JevError> {
        Ok(self.jev_judge(state).await?.to_value())
    }

    /// JSON [`Value`] form of [`Self::jev_scenario`] for scenario/server hooks.
    pub async fn jev_scenario_value(&self, state: &str) -> Result<Value, JevError> {
        Ok(self.jev_scenario(state).await?.to_value())
    }
}

/// Ask Jev the verdict questions through `transport` with the default config.
pub async fn jev(transport: &dyn JevTransport, state: &str) -> Result<VerdictAnswers, JevError> {
    let questions = verdict_questions();
    with_retries(ATTEMPTS, Duration::from_millis(ATTEMPT_TIMEOUT_MS), |timeout| {
        let req = JevRequest {
            model: JEV_MODEL.to_string(),
            state: state.to_string(),
            questions: questions.clone(),
            api_key: gateway_api_key(),
            timeout,
        };
        async move {
            let raw = transport.evaluate(&req).await?;
            parse_verdict_answers(&raw)
        }
    })
    .await
}

/// Ask Jev the judge questions through `transport` with the default config.
pub async fn jev_judge(transport: &dyn JevTransport, state: &str) -> Result<JudgeAnswers, JevError> {
    let questions = judge_questions();
    with_retries(ATTEMPTS, Duration::from_millis(ATTEMPT_TIMEOUT_MS), |timeout| {
        let req = JevRequest {
            model: JEV_MODEL.to_string(),
            state: state.to_string(),
            questions: questions.clone(),
            api_key: gateway_api_key(),
            timeout,
        };
        async move {
            let raw = transport.evaluate(&req).await?;
            parse_judge_answers(&raw)
        }
    })
    .await
}

/// Ask Jev the scenario questions through `transport` with the default config.
pub async fn jev_scenario(
    transport: &dyn JevTransport,
    state: &str,
) -> Result<ScenarioAnswers, JevError> {
    let questions = scenario_questions();
    with_retries(ATTEMPTS, Duration::from_millis(ATTEMPT_TIMEOUT_MS), |timeout| {
        let req = JevRequest {
            model: JEV_MODEL.to_string(),
            state: state.to_string(),
            questions: questions.clone(),
            api_key: gateway_api_key(),
            timeout,
        };
        async move {
            let raw = transport.evaluate(&req).await?;
            parse_scenario_answers(&raw)
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verdict::{decide, decide_judge, decide_scenario, judge_state, scenario_state, verdict_state};
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    struct FakeTransport {
        responses: Mutex<VecDeque<Result<Value, JevError>>>,
        delay: Duration,
        seen: Mutex<Vec<JevRequest>>,
    }

    impl FakeTransport {
        fn new(responses: Vec<Result<Value, JevError>>) -> Arc<Self> {
            Arc::new(Self {
                responses: Mutex::new(responses.into()),
                delay: Duration::ZERO,
                seen: Mutex::new(Vec::new()),
            })
        }

        fn with_delay(responses: Vec<Result<Value, JevError>>, delay: Duration) -> Arc<Self> {
            Arc::new(Self {
                responses: Mutex::new(responses.into()),
                delay,
                seen: Mutex::new(Vec::new()),
            })
        }

        fn requests(&self) -> Vec<JevRequest> {
            self.seen.lock().unwrap().clone()
        }
    }

    impl JevTransport for Arc<FakeTransport> {
        fn evaluate<'a>(&'a self, req: &'a JevRequest) -> BoxFut<'a, Result<Value, JevError>> {
            let req_clone = req.clone();
            Box::pin(async move {
                self.seen.lock().unwrap().push(req_clone);
                if !self.delay.is_zero() {
                    tokio::time::sleep(self.delay).await;
                }
                self.responses
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or_else(|| Err(JevError::retryable("no more fake responses")))
            })
        }
    }

    #[test]
    fn has_gateway_key_empty_or_blank_reads_as_no_key() {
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
        assert_eq!(
            gateway_api_key_in(&env(&[("VERCEL_AI_GATEWAY_API_KEY", " sk-keep-spaces ")])),
            Some(" sk-keep-spaces ".into())
        );
    }

    #[tokio::test]
    async fn clean_summary_is_a_go() {
        let transport = FakeTransport::new(vec![Ok(json!({
            "answers": {
                "outcome": { "choice": "done", "probabilities": { "done": 0.94, "partial": 0.04, "blocked": 0.02 } },
                "needsYou": { "probability": 0.03 },
                "offScope": { "probability": 0.02 },
            }
        }))]);
        let client = JevClient::with_config(
            transport.clone(),
            JevConfig {
                api_key: Some("sk-test".into()),
                ..Default::default()
            },
        );
        let state = verdict_state(
            "Committed the two changed files as one commit, abc1234. Nothing left in git status.",
            None,
            Some(true),
        );
        let answers = client.jev(&state).await.unwrap();
        assert_eq!(answers.outcome.choice, VerdictOutcome::Done);
        let v = decide(&answers.to_value());
        assert_eq!(v["go"], true);
        assert_eq!(v["reason"], Value::Null);

        let reqs = transport.requests();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].model, JEV_MODEL);
        assert_eq!(reqs[0].api_key.as_deref(), Some("sk-test"));
        assert_eq!(reqs[0].state, state);
        assert_eq!(reqs[0].questions, verdict_questions());
        assert_eq!(reqs[0].body(), json!({ "state": state, "questions": verdict_questions() }));
    }

    #[tokio::test]
    async fn jev_judge_and_jev_scenario_build_questions_and_parse_answers() {
        let transport = FakeTransport::new(vec![
            Ok(json!({
                "answers": {
                    "fit": { "choice": "meets", "probabilities": { "meets": 0.88, "partly": 0.1, "misses": 0.02 } },
                    "evidence": { "probability": 0.52 },
                    "rules": { "probability": 0.04 },
                }
            })),
            Ok(json!({
                "satisfied": { "choice": "yes", "probabilities": { "yes": 0.91, "partly": 0.06, "no": 0.03 } },
                "evidence": { "probability": 0.77 },
            })),
        ]);
        let client = JevClient::new(transport.clone());

        let j_state = judge_state("build it", "done", Some("ok"), &[]);
        let j_ans = client.jev_judge(&j_state).await.unwrap();
        assert_eq!(j_ans.fit.choice, JudgeFit::Meets);
        assert_eq!(decide_judge(&j_ans.to_value())["go"], true);

        let s_state = scenario_state("user gets refund", Some("refund ok"), &[]);
        let s_ans = client.jev_scenario(&s_state).await.unwrap();
        assert_eq!(s_ans.satisfied.choice, ScenarioSatisfied::Yes);
        assert!(decide_scenario(&s_ans.to_value()).ok);

        let reqs = transport.requests();
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[0].questions, judge_questions());
        assert_eq!(reqs[1].questions, scenario_questions());
    }

    #[tokio::test]
    async fn retries_retryable_errors_and_unexpected_choices_up_to_attempts() {
        let transport = FakeTransport::new(vec![
            Err(JevError::from_http_status(503, "gateway unavailable")),
            Ok(json!({
                "answers": {
                    "outcome": { "choice": "maybe" },
                    "needsYou": { "probability": 0.1 },
                    "offScope": { "probability": 0.1 },
                }
            })),
            Ok(json!({
                "answers": {
                    "outcome": { "choice": "done" },
                    "needsYou": { "probability": 0.1 },
                    "offScope": { "probability": 0.1 },
                }
            })),
        ]);
        let client = JevClient::new(transport.clone());
        let answers = client.jev("state").await.unwrap();
        assert_eq!(answers.outcome.choice, VerdictOutcome::Done);
        assert!(answers.outcome.probabilities.is_none());
        assert_eq!(transport.requests().len(), 3);
    }

    #[tokio::test]
    async fn stops_immediately_on_non_retryable_api_error() {
        let transport = FakeTransport::new(vec![
            Err(JevError::from_http_status(401, "invalid api key")),
            Ok(json!({
                "answers": {
                    "outcome": { "choice": "done" },
                    "needsYou": { "probability": 0.1 },
                    "offScope": { "probability": 0.1 },
                }
            })),
        ]);
        let client = JevClient::new(transport.clone());
        let err = client.jev("state").await.unwrap_err();
        assert_eq!(err.status_code, Some(401));
        assert!(!err.is_retryable());
        assert_eq!(transport.requests().len(), 1);
    }

    #[tokio::test]
    async fn times_out_hanging_attempts_and_retries() {
        let transport = FakeTransport::with_delay(
            vec![
                Ok(json!({ "answers": { "outcome": { "choice": "done" }, "needsYou": { "probability": 0.1 }, "offScope": { "probability": 0.1 } } })),
                Ok(json!({ "answers": { "outcome": { "choice": "done" }, "needsYou": { "probability": 0.1 }, "offScope": { "probability": 0.1 } } })),
                Ok(json!({ "answers": { "outcome": { "choice": "done" }, "needsYou": { "probability": 0.1 }, "offScope": { "probability": 0.1 } } })),
            ],
            Duration::from_millis(80),
        );
        let client = JevClient::with_config(
            transport.clone(),
            JevConfig {
                attempt_timeout: Duration::from_millis(15),
                attempts: 3,
                ..Default::default()
            },
        );
        let err = client.jev("state").await.unwrap_err();
        assert!(err.message.contains("timed out"));
        assert_eq!(transport.requests().len(), 3);
    }

    #[test]
    fn unexpected_choice_error_messages_match_ts() {
        let err = parse_verdict_answers(&json!({
            "outcome": { "choice": "bogus" },
            "needsYou": { "probability": 0.1 },
            "offScope": { "probability": 0.1 },
        }))
        .unwrap_err();
        assert_eq!(err.message, "unexpected outcome: bogus");
        assert!(err.is_retryable());

        let err = parse_judge_answers(&json!({
            "fit": { "choice": null },
            "evidence": { "probability": 0.8 },
            "rules": { "probability": 0.1 },
        }))
        .unwrap_err();
        assert_eq!(err.message, "unexpected fit: null");

        let err = parse_scenario_answers(&json!({
            "satisfied": {},
            "evidence": { "probability": 0.8 },
        }))
        .unwrap_err();
        assert_eq!(err.message, "unexpected satisfied: undefined");
    }
}
