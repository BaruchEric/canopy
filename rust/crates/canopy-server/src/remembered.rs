//! Remembered rules in canopy-server (the `remembered` parts of
//! src/server/index.ts over `canopy_core::remember`): the rules an allow
//! said to keep, in `<config>/remembered.json`, and their say over a run's
//! permissions.
//!
//! - The runner asks `factory` for one hook per run. The hook reads the
//!   rules fresh at every permission, so a rule added mid-run counts at the
//!   run's next prompt, and checks the folder and the files on disk before
//!   a match answers (`runsInside`, `pathsInside`).
//! - `POST /api/runs/answer` with an allow that remembers keeps its rule
//!   through `runs.rs`, which calls `key_holds` for the one part left out:
//!   an answer key the broker would have to take. This port has no tailchan
//!   hub, so a keep that carries a key while a broker is set answers 501.
//!   Without a broker, or without the header, the Bun server keeps the rule
//!   unkeyed, and so does this one.
//! - `GET /api/remembered` lists the rules. `POST /api/remembered/check` is
//!   a terminal session's hook asking after a keyed rule for its own call
//!   (`canopy_core::sessionrules`). `POST /api/remembered/forget` drops a
//!   rule and tells the pages.

use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use canopy_core::driver::{ApprovalFacts, BoxFut, RememberHook};
use canopy_core::remember::{RememberedRules, RunScope, paths_inside, remembered_for};
use canopy_core::runner::RememberFactory;
use canopy_core::runtypes::{FlowStepName, PermissionAsk};
use canopy_core::shellwords::EDIT_TOOLS;
use serde_json::{Value, json};
use std::sync::Arc;

use crate::app::AppState;
use crate::routes::{BunJson, not_ported};

/// the header a browser's answer key rides in (`ANSWER_KEY_HEADER`)
#[cfg(test)]
pub const ANSWER_KEY_HEADER: &str = "x-canopy-answer-key";

fn refuse(status: u16, error: impl Into<String>) -> Response {
    (
        axum::http::StatusCode::from_u16(status)
            .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR),
        BunJson(json!({ "error": error.into() })),
    )
        .into_response()
}

/// One run's hook over the rules as they are now.
struct Hook {
    rules: Arc<RememberedRules>,
    scope: RunScope,
    path: String,
}

impl RememberHook for Hook {
    fn matched(&self, prompt: &PermissionAsk, facts: &ApprovalFacts) -> Option<String> {
        remembered_for(&self.rules.list(), &self.scope, prompt, facts, &self.path).map(|r| r.rule)
    }

    fn inside(&self, prompt: &PermissionAsk, facts: &ApprovalFacts) -> BoxFut<bool> {
        let (facts, root) = (facts.clone(), self.path.clone());
        let paths = prompt.paths.clone().unwrap_or_default();
        let guard = EDIT_TOOLS.contains(&prompt.tool.as_str());
        Box::pin(async move {
            let at = root.clone();
            let runs = tokio::task::spawn_blocking(move || {
                canopy_core::codexrun::runs_inside(&facts, &at)
            })
            .await
            .unwrap_or(false);
            runs && paths_inside(&paths, &root, guard).await
        })
    }
}

/// `rememberHook`: the runner's factory, one hook per run over its scope.
pub fn factory(rules: Arc<RememberedRules>) -> RememberFactory {
    Arc::new(move |flow_step: Option<&FlowStepName>, path: &str| {
        Arc::new(Hook {
            rules: rules.clone(),
            scope: RunScope {
                path: path.to_string(),
                flow_step: flow_step.cloned(),
            },
            path: path.to_string(),
        }) as Arc<dyn RememberHook>
    })
}

#[cfg(test)]
use axum::http::HeaderMap;

/// What `asks.keyHolds` would say of this request.
#[cfg(test)]
pub enum KeyHolds {
    /// no broker, no key, or a key `answerKeyOf` refuses: the rule is kept
    /// unkeyed, as the Bun server keeps it
    No,
    /// a key the broker would have to try
    Unported,
}

/// `keyHolds`, as far as it goes without tailchan: false wherever the Bun
/// server answers false without asking the broker.
#[cfg(test)]
pub fn key_holds(chan: bool, headers: &HeaderMap) -> KeyHolds {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let raw = header(ANSWER_KEY_HEADER).unwrap_or("");
    if !chan || raw.is_empty() {
        return KeyHolds::No;
    }
    if header("sec-fetch-site").is_some_and(|site| site != "same-origin") {
        return KeyHolds::No;
    }
    let key = canopy_core::pathx::js_trim(raw);
    let one_word = !key.is_empty()
        && key.encode_utf16().count() <= 512
        && !key.chars().any(canopy_core::pathx::js_ws);
    if !one_word {
        return KeyHolds::No;
    }
    KeyHolds::Unported
}

/// The `remembered` frame every page hears after a change.
pub fn broadcast(s: &AppState) {
    let _ = s
        .events
        .send(json!({ "type": "remembered", "rules": s.runs.remembered.list() }).to_string());
}

/// `GET /api/remembered`.
async fn list(State(s): State<Arc<AppState>>) -> Response {
    BunJson(json!({ "rules": s.runs.remembered.list() })).into_response()
}

/// `localRoots`: the folders of the repos on this machine.
async fn local_roots(s: &AppState) -> Vec<String> {
    let result = s.result.read().await;
    result
        .repos
        .iter()
        .filter(|r| r.host.is_none() && r.forge.is_none())
        .map(|r| r.path.clone())
        .collect()
}

/// `POST /api/remembered/check`: the rule that lets a session's call
/// through, if any.
async fn check(State(s): State<Arc<AppState>>, body: axum::body::Bytes) -> Response {
    let b = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
    let (Some(tool), Some(cwd), Some(input)) = (
        b.get("tool").and_then(Value::as_str),
        b.get("cwd").and_then(Value::as_str),
        b.get("input").and_then(Value::as_object),
    ) else {
        return refuse(400, "a check is {tool, input, cwd}");
    };
    let roots = local_roots(&s).await;
    let rule = canopy_core::sessionrules::session_rule(
        &s.runs.remembered.list(),
        &roots,
        tool,
        input,
        cwd,
    )
    .await;
    BunJson(json!({ "rule": rule })).into_response()
}

/// `POST /api/remembered/forget`.
async fn forget(State(s): State<Arc<AppState>>, body: axum::body::Bytes) -> Response {
    let Ok(b) = serde_json::from_slice::<Value>(&body) else {
        return refuse(500, "Failed to parse JSON");
    };
    if b.is_null() {
        // the Bun route reads `b.id` off whatever the body parsed to
        return refuse(500, "null is not an object (evaluating 'b.id')");
    }
    let Some(id) = b.get("id").and_then(Value::as_str) else {
        return refuse(400, "missing rule id");
    };
    match s.runs.remembered.forget(id).await {
        Ok(true) => {}
        Ok(false) => return refuse(404, "no such remembered rule"),
        Err(e) => return refuse(500, e),
    }
    broadcast(&s);
    BunJson(json!({ "rules": s.runs.remembered.list() })).into_response()
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/remembered", get(list).fallback(not_ported))
        .route("/api/remembered/check", post(check).fallback(not_ported))
        .route("/api/remembered/forget", post(forget).fallback(not_ported))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, v.parse().unwrap());
        }
        h
    }

    #[test]
    fn a_key_is_only_tried_where_the_bun_server_would_ask_the_broker() {
        let no = |chan: bool, h: &HeaderMap| matches!(key_holds(chan, h), KeyHolds::No);
        // no broker set, whatever the request carries
        assert!(no(false, &headers(&[(ANSWER_KEY_HEADER, "mac:secret")])));
        // a broker and no key
        assert!(no(true, &headers(&[])));
        // another site's page
        assert!(no(
            true,
            &headers(&[
                (ANSWER_KEY_HEADER, "mac:secret"),
                ("sec-fetch-site", "cross-site")
            ])
        ));
        // more than one word
        assert!(no(true, &headers(&[(ANSWER_KEY_HEADER, "mac secret")])));
        // a key from canopy's own page, or from curl
        for h in [
            headers(&[(ANSWER_KEY_HEADER, "mac:secret")]),
            headers(&[
                (ANSWER_KEY_HEADER, "mac:secret"),
                ("sec-fetch-site", "same-origin"),
            ]),
        ] {
            assert!(matches!(key_holds(true, &h), KeyHolds::Unported));
        }
    }
}
