//! Linear issue updates, agent session messages, and OAuth grants used by the trigger hub.
use crate::triggers::{AgentSay, LinearInstall, OutsideError};
use canopy_core::js::template;
use canopy_core::shipper::{FetchFn, HttpRequest, RedirectMode};
use canopy_core::trigger::{LINEAR_APP_SCOPES, TriggerRule};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const COMMENT: &str = "mutation($issueId: String!, $body: String!) { commentCreate(input: { issueId: $issueId, body: $body }) { success } }";
const STATES: &str = r#"query($id: String!) { issue(id: $id) { state { type } team { states(filter: { type: { eq: "completed" } }) { nodes { id name position } } } } }"#;
const MOVE: &str = "mutation($id: String!, $stateId: String!) { issueUpdate(id: $id, input: { stateId: $stateId }) { success } }";
const ACTIVITY: &str = "mutation($input: AgentActivityCreateInput!) { agentActivityCreate(input: $input) { success } }";
const LINKS: &str = "mutation($id: String!, $data: AgentSessionUpdateInput!) { agentSessionUpdate(id: $id, input: $data) { success } }";
const WHO: &str = "query { viewer { id name } organization { id name urlKey } }";

struct Minted {
    token: String,
    until: f64,
}
pub(super) struct Linear {
    fetch: FetchFn,
    // A configured API base and its client have their own credential.
    tokens: Mutex<HashMap<(String, String), Minted>>,
}

impl Linear {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            fetch: crate::outfetch::fetch(),
            tokens: Default::default(),
        })
    }

    async fn call(
        &self,
        rule: &TriggerRule,
        token: &str,
        query: &str,
        variables: Value,
    ) -> Result<Value, OutsideError> {
        let auth = if token.starts_with("lin_api_") {
            token.to_owned()
        } else {
            format!("Bearer {token}")
        };
        let response = (self.fetch)(HttpRequest {
            url: format!("{}/graphql", rule.api),
            method: "POST".into(),
            headers: vec![
                ("authorization".into(), auth),
                ("content-type".into(), "application/json".into()),
            ],
            body: Some(json!({"query":query,"variables":variables}).to_string()),
            redirect: RedirectMode::Follow,
            timeout_ms: 15_000,
        })
        .await?;
        let body: Value = serde_json::from_str(&response.body).unwrap_or_default();
        let errors = body["errors"]
            .as_array()
            .filter(|errors| !errors.is_empty());
        if !response.ok() || errors.is_some() {
            let why = errors
                .and_then(|errors| errors.iter().find(|e| e.is_object()))
                .and_then(|error| error["message"].as_str())
                .map(|message| format!(": {message}"))
                .unwrap_or_default();
            return Err(OutsideError {
                status: Some(response.status),
                message: format!("Linear answered {}{why}", response.status),
            });
        }
        Ok(body["data"].clone())
    }

    pub(super) async fn note(
        &self,
        rule: &TriggerRule,
        event: &Value,
        token: &str,
        body: &str,
    ) -> Result<(), String> {
        let result = self
            .call(
                rule,
                token,
                COMMENT,
                json!({"issueId":event["key"], "body":body}),
            )
            .await
            .map_err(|e| e.message)?;
        success(&result, "commentCreate", "Linear did not take the comment")
    }

    pub(super) async fn link(
        &self,
        rule: &TriggerRule,
        event: &Value,
        token: &str,
    ) -> Result<(), String> {
        let Some(pr) = event.get("pr").filter(|p| !p.is_null()) else {
            return Ok(());
        };
        let body = format!(
            "canopy opened [pull request #{}]({}) for this issue.",
            template(pr.get("number")),
            template(pr.get("url"))
        );
        self.note(rule, event, token, &body).await
    }

    pub(super) async fn done(
        &self,
        rule: &TriggerRule,
        event: &Value,
        token: &str,
    ) -> Result<(), String> {
        let result = self
            .call(rule, token, STATES, json!({"id":event["key"]}))
            .await
            .map_err(|e| e.message)?;
        let issue = result["issue"]
            .as_object()
            .ok_or("Linear has no such issue, or the key cannot see it")?;
        if issue.get("state").and_then(|s| s["type"].as_str()) == Some("completed") {
            return Ok(());
        }
        let states = issue
            .get("team")
            .and_then(|t| t["states"]["nodes"].as_array())
            .into_iter()
            .flatten();
        let position = |s: &Value| s["position"].as_f64().unwrap_or(0.);
        let state = states
            .filter(|s| s["id"].is_string())
            .min_by(|a, b| position(a).total_cmp(&position(b)))
            .ok_or("the issue's team has no done state")?;
        let updated = self
            .call(
                rule,
                token,
                MOVE,
                json!({"id":event["key"],"stateId":state["id"]}),
            )
            .await
            .map_err(|e| e.message)?;
        success(
            &updated,
            "issueUpdate",
            &format!(
                "Linear did not move the issue to {}",
                state["name"].as_str().unwrap_or("done")
            ),
        )
    }

    pub(super) async fn agent(
        &self,
        rule: &TriggerRule,
        token: &str,
        session: &str,
        say: AgentSay,
    ) -> Result<(), OutsideError> {
        let (query, vars, field, refusal) = match say {
            AgentSay::Activity(activity) => (
                ACTIVITY,
                json!({"input":{"agentSessionId":session,"content":activity.to_json()}}),
                "agentActivityCreate",
                "Linear did not take the activity",
            ),
            AgentSay::Links(links) if links.is_empty() => return Ok(()),
            AgentSay::Links(links) => {
                let links: Vec<_> = links
                    .into_iter()
                    .map(|(label, url)| json!({ "label":label,"url":url }))
                    .collect();
                (
                    LINKS,
                    json!({"id":session,"data":{"addedExternalUrls":links}}),
                    "agentSessionUpdate",
                    "Linear did not take the links",
                )
            }
        };
        let data = self.call(rule, token, query, vars).await?;
        Ok(success(&data, field, refusal)?)
    }

    async fn grant(
        &self,
        rule: &TriggerRule,
        fields: &[(&str, &str)],
        mint: bool,
    ) -> Result<(String, f64), String> {
        let form = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields.iter().copied())
            .finish();
        let response = (self.fetch)(HttpRequest {
            url: format!("{}/oauth/token", rule.api),
            method: "POST".into(),
            headers: vec![(
                "content-type".into(),
                "application/x-www-form-urlencoded".into(),
            )],
            body: Some(form),
            redirect: RedirectMode::SameOrigin,
            timeout_ms: 15_000,
        })
        .await?;
        let body: Value = serde_json::from_str(&response.body).unwrap_or_default();
        if let Some(token) = body["access_token"]
            .as_str()
            .filter(|s| !s.is_empty() && response.ok())
        {
            return Ok((token.into(), body["expires_in"].as_f64().unwrap_or(86400.)));
        }
        let why = body["error_description"]
            .as_str()
            .or_else(|| if mint { body["error"].as_str() } else { None })
            .map(|s| format!(": {s}"))
            .unwrap_or_default();
        let action = if mint {
            "mint the app's token"
        } else {
            "finish the install"
        };
        Err(format!(
            "Linear would not {action} ({}{why})",
            response.status
        ))
    }

    pub(super) async fn app_token(
        &self,
        rule: &TriggerRule,
        secret: &str,
        now: f64,
    ) -> Result<String, String> {
        let id = client_id(rule)?;
        let key = (rule.api.clone(), id.to_owned());
        if let Some(held) = self
            .tokens
            .lock()
            .unwrap()
            .get(&key)
            .filter(|held| held.until > now)
        {
            return Ok(held.token.clone());
        }
        let (token, life) = self
            .grant(
                rule,
                &[
                    ("grant_type", "client_credentials"),
                    ("client_id", id),
                    ("client_secret", secret),
                    ("scope", LINEAR_APP_SCOPES),
                ],
                true,
            )
            .await?;
        self.tokens.lock().unwrap().insert(
            key,
            Minted {
                token: token.clone(),
                until: now + (life * 1000. - 3600000.).max(60000.),
            },
        );
        Ok(token)
    }

    pub(super) fn forget(&self, rule: &TriggerRule) {
        if let Some(id) = &rule.client_id {
            self.tokens
                .lock()
                .unwrap()
                .remove(&(rule.api.clone(), id.clone()));
        }
    }

    pub(super) async fn install(
        &self,
        rule: &TriggerRule,
        secret: &str,
        code: &str,
        redirect: &str,
    ) -> Result<LinearInstall, String> {
        let id = client_id(rule)?;
        let (token, _) = self
            .grant(
                rule,
                &[
                    ("grant_type", "authorization_code"),
                    ("code", code),
                    ("redirect_uri", redirect),
                    ("client_id", id),
                    ("client_secret", secret),
                ],
                false,
            )
            .await?;
        let data = self
            .call(rule, &token, WHO, json!({}))
            .await
            .map_err(|e| e.message)?;
        let org = &data["organization"];
        let id = org["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or("Linear did not say which workspace the app went into")?;
        Ok(LinearInstall {
            organization_id: id.into(),
            organization_url_key: org["urlKey"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            app_id: data["viewer"]["id"].as_str().unwrap_or_default().into(),
            organization_name: org["name"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(id)
                .into(),
            app_name: data["viewer"]["name"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("canopy")
                .into(),
        })
    }
}

fn success(data: &Value, field: &str, error: &str) -> Result<(), String> {
    if data[field]["success"] == true {
        Ok(())
    } else {
        Err(error.into())
    }
}
fn client_id(rule: &TriggerRule) -> Result<&str, String> {
    rule.client_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{} has no Linear app", rule.name))
}

#[cfg(test)]
mod tests;
