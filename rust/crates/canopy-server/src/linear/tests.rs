use super::*;
use axum::{
    Router,
    extract::Request,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use canopy_core::trigger::{AgentActivity, parse_rules};
use std::collections::VecDeque;
use tokio::sync::mpsc;

struct Fake {
    api: String,
    replies: Arc<Mutex<VecDeque<(u16, Value)>>>,
    calls: mpsc::UnboundedReceiver<(String, HeaderMap, String)>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.server.abort()
    }
}

impl Fake {
    async fn new() -> Self {
        let socket = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let api = format!("http://{}", socket.local_addr().unwrap());
        let replies = Arc::new(Mutex::new(VecDeque::<(u16, Value)>::new()));
        let send = replies.clone();
        let (tx, calls) = mpsc::unbounded_channel();
        let router = Router::new().fallback(post(move |req: Request| {
            let tx = tx.clone();
            let reply = send
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected request");
            async move {
                let (parts, body) = req.into_parts();
                let bytes = axum::body::to_bytes(body, 8192).await.unwrap();
                tx.send((
                    parts.uri.path().into(),
                    parts.headers,
                    String::from_utf8(bytes.to_vec()).unwrap(),
                ))
                .unwrap();
                (StatusCode::from_u16(reply.0).unwrap(), axum::Json(reply.1))
            }
        }));
        let server = tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });
        Self {
            api,
            replies,
            calls,
            server,
        }
    }
    fn rule(&self) -> TriggerRule {
        let (mut rules, issues) = parse_rules(Some(
            r#"{"rules":[{"name":"lin","source":"linear","repo":"app","secretEnv":"CANOPY_TRIGGER_KEY"}]}"#,
        ));
        assert!(issues.is_empty(), "{issues:?}");
        let mut rule = rules.pop().unwrap();
        rule.api.clone_from(&self.api);
        rule.client_id = Some("client".into());
        rule
    }
    fn reply(&self, status: u16, body: Value) {
        self.replies.lock().unwrap().push_back((status, body));
    }
    async fn graph(&mut self, auth: &str, query: &str, vars: Value) {
        let (path, headers, body) = self.calls.recv().await.unwrap();
        assert_eq!(path, "/graphql");
        assert_eq!(headers["authorization"], auth);
        assert_eq!(headers["content-type"], "application/json");
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap(),
            json!({"query":query,"variables":vars})
        );
    }
    async fn form(&mut self, fields: &[(&str, &str)]) {
        let (path, headers, body) = self.calls.recv().await.unwrap();
        assert_eq!(path, "/oauth/token");
        assert_eq!(headers["content-type"], "application/x-www-form-urlencoded");
        assert_eq!(
            form_urlencoded::parse(body.as_bytes()).collect::<Vec<_>>(),
            fields
                .iter()
                .map(|(k, v)| ((*k).into(), (*v).into()))
                .collect::<Vec<_>>()
        );
    }
}

#[tokio::test]
async fn links_comments_states_and_graphql_refusals_match_linear() {
    let mut fake = Fake::new().await;
    let api = Linear::new();
    let rule = fake.rule();
    let e = json!({"key":"I1", "pr":{"number":3,"url":"https://example.invalid/pr/3"}});
    fake.reply(200, json!({"data":{"commentCreate":{"success":true}}}));
    api.link(&rule, &e, "lin_api_test").await.unwrap();
    fake.graph("lin_api_test",COMMENT,json!({"issueId":"I1","body":"canopy opened [pull request #3](https://example.invalid/pr/3) for this issue."})).await;
    api.link(&rule, &json!({"key":"I1"}), "fixture")
        .await
        .unwrap();
    for (status, body, error) in [
        (
            200,
            json!({"errors":[7,{"message":"denied"}]}),
            "Linear answered 200: denied",
        ),
        (403, Value::Null, "Linear answered 403"),
        (200, json!({}), "Linear did not take the comment"),
    ] {
        fake.reply(status, body);
        assert_eq!(
            api.note(&rule, &e, "oauth", "hello").await,
            Err(error.into())
        );
        fake.graph(
            "Bearer oauth",
            COMMENT,
            json!({"issueId":"I1","body":"hello"}),
        )
        .await;
    }
    for (issue, error) in [
        (
            Value::Null,
            Some("Linear has no such issue, or the key cannot see it"),
        ),
        (json!({}), Some("the issue's team has no done state")),
        (json!({"state":{"type":"completed"}}), None),
    ] {
        fake.reply(200, json!({"data":{"issue":issue}}));
        assert_eq!(api.done(&rule, &e, "oauth").await.err().as_deref(), error);
        fake.graph("Bearer oauth", STATES, json!({"id":"I1"})).await;
    }
    for accepted in [true, false] {
        fake.reply(200,json!({"data":{"issue":{"team":{"states":{"nodes":[null,{"position":-99},{"id":"late","position":8},{"id":"first","name":"Finished"}]}}}}}));
        fake.reply(200, json!({"data":{"issueUpdate":{"success":accepted}}}));
        let result = api.done(&rule, &e, "oauth").await;
        assert_eq!(
            result.err().as_deref(),
            (!accepted).then_some("Linear did not move the issue to Finished")
        );
        fake.graph("Bearer oauth", STATES, json!({"id":"I1"})).await;
        fake.graph("Bearer oauth", MOVE, json!({"id":"I1","stateId":"first"}))
            .await;
    }
}

#[tokio::test]
async fn session_messages_and_links_use_the_api_status_to_retry_unauthorized_calls() {
    let mut fake = Fake::new().await;
    let api = Linear::new();
    let rule = fake.rule();
    let say = || AgentSay::Activity(AgentActivity::Thought("hello".into()));
    for (status, body) in [
        (
            401,
            json!({"errors":[{"message":"Authentication required"}]}),
        ),
        (
            200,
            json!({"data":{"agentActivityCreate":{"success":true}}}),
        ),
    ] {
        fake.reply(status, body);
        let response = api.agent(&rule, "token", "S1", say()).await;
        if status == 401 {
            assert_eq!(response.unwrap_err().status, Some(401))
        } else {
            response.unwrap()
        }
        fake.graph(
            "Bearer token",
            ACTIVITY,
            json!({"input":{"agentSessionId":"S1","content":{"type":"thought","body":"hello"}}}),
        )
        .await;
    }
    api.agent(&rule, "token", "S1", AgentSay::Links(vec![]))
        .await
        .unwrap();
    fake.reply(200, json!({"data":{"agentSessionUpdate":{"success":true}}}));
    api.agent(
        &rule,
        "token",
        "S1",
        AgentSay::Links(vec![("PR".into(), "https://example.invalid".into())]),
    )
    .await
    .unwrap();
    fake.graph("Bearer token",LINKS,json!({"id":"S1","data":{"addedExternalUrls":[{"label":"PR","url":"https://example.invalid"}]}})).await;
}

#[tokio::test]
async fn oauth_forms_mint_refresh_forget_and_exchange_a_one_time_code() {
    let mut fake = Fake::new().await;
    let api = Linear::new();
    let rule = fake.rule();
    let fields = [
        ("grant_type", "client_credentials"),
        ("client_id", "client"),
        ("client_secret", "a + b"),
        ("scope", LINEAR_APP_SCOPES),
    ];
    for (now, token) in [(0., "first"), (3600000., "second")] {
        fake.reply(200, json!({"access_token":token,"expires_in":7200}));
        assert_eq!(api.app_token(&rule, "a + b", now).await.unwrap(), token);
        fake.form(&fields).await;
        assert_eq!(
            api.app_token(&rule, "a + b", now + 3599999.).await.unwrap(),
            token
        );
    }
    api.forget(&rule);
    fake.reply(
        400,
        json!({"error":"unsupported","error_description":"bad client"}),
    );
    assert_eq!(
        api.app_token(&rule, "a + b", 3600001.).await,
        Err("Linear would not mint the app's token (400: bad client)".into())
    );
    fake.form(&fields).await;
    let fields = [
        ("grant_type", "authorization_code"),
        ("code", "c"),
        ("redirect_uri", "http://example.invalid/cb"),
        ("client_id", "client"),
        ("client_secret", "a + b"),
    ];
    fake.reply(400, json!({"error_description":"expired"}));
    assert_eq!(
        api.install(&rule, "a + b", "c", "http://example.invalid/cb")
            .await
            .unwrap_err(),
        "Linear would not finish the install (400: expired)"
    );
    fake.form(&fields).await;
    for org in [
        json!({"id":"org","name":"Acme","urlKey":"acme"}),
        json!(null),
    ] {
        fake.reply(
            200,
            json!({"access_token":"one-time","refresh_token":"unused"}),
        );
        fake.reply(
            200,
            json!({"data":{"viewer":{"id":"app-user","name":"user"},"organization":org}}),
        );
        let result = api
            .install(&rule, "a + b", "c", "http://example.invalid/cb")
            .await;
        if org.is_null() {
            assert_eq!(
                result.unwrap_err(),
                "Linear did not say which workspace the app went into"
            );
        } else {
            assert_eq!(
                result.unwrap(),
                LinearInstall {
                    organization_id: "org".into(),
                    organization_url_key: Some("acme".into()),
                    app_id: "app-user".into(),
                    organization_name: "Acme".into(),
                    app_name: "user".into()
                }
            );
        }
        fake.form(&fields).await;
        fake.graph("Bearer one-time", WHO, json!({})).await;
    }
}
