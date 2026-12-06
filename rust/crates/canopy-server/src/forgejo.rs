//! Forgejo's issue API, the server half of `src/server/forgejo.ts`.
//!
//! The issue-view conversion deliberately goes through core's
//! `incoming_from_issue_view`, so webhook and poll deliveries carry the same
//! shape.  Gitea speaks the same API as Forgejo.

use canopy_core::forgejoissues;
use canopy_core::js::{number_of, number_string};
use canopy_core::remote::parse_remote;
use canopy_core::shipper::{FetchFn, HttpRequest, RedirectMode};
use canopy_core::trigger::{Incoming, TriggerRule, incoming_from_issue_view};
use canopy_core::types::{Repo, SourcePlace};
use reqwest::Url;
use serde_json::Value;
use std::sync::{Arc, OnceLock, Weak};

use crate::app::AppState;

/// Forgejo's page ceiling and the server's maximum poll listing.
pub(crate) const LIST_ISSUES: usize = 500;
const TIMEOUT_MS: u64 = 20_000;

/// The server's shared outbound fetch for Forgejo calls.  It carries Bun's
/// redirect and failure semantics, while the adapter supplies the API's
/// authentication and JSON shape.
#[derive(Clone)]
pub(crate) struct Forgejo {
    fetch: FetchFn,
}

impl Forgejo {
    pub(crate) fn new() -> Forgejo {
        Forgejo {
            fetch: crate::outfetch::fetch(),
        }
    }

    /// The rule's Forgejo target, its slug and token.  This is the same
    /// `issueForge()` gate the Bun server uses: the repository must have a
    /// remote on the rule's API host, and credentials are checked only after
    /// that match.
    pub(crate) async fn target(
        &self,
        me: &Arc<OnceLock<Weak<AppState>>>,
        rule: &TriggerRule,
        repo: &Repo,
        own: Option<String>,
    ) -> Result<(String, String, String), String> {
        let host = api_host(&rule.api)?;
        let urls = match repo.remotes.clone() {
            Some(urls) => urls,
            None => canopy_core::meta::list_remotes(&repo.path)
                .await
                .into_iter()
                .map(|r| r.url)
                .collect(),
        };
        let Some(remote) = urls
            .iter()
            .filter_map(|url| parse_remote(url))
            .find(|remote| remote.host.to_lowercase() == host)
        else {
            return Err(format!("{} has no remote on {host}", repo.id));
        };
        let source = if let Some(state) = me.get().and_then(Weak::upgrade) {
            state
                .result
                .read()
                .await
                .sources
                .iter()
                .find(|source| {
                    let SourcePlace::Forgejo { url, .. } = &source.source.place else {
                        return false;
                    };
                    api_host(url).ok().as_deref() == Some(host.as_str())
                })
                .cloned()
        } else {
            None
        };
        let file = source.as_ref().and_then(|s| match &s.source.place {
            SourcePlace::Forgejo { token_file, .. } => token_file.as_deref(),
            _ => None,
        });
        let token = match own
            .as_deref()
            .map(canopy_core::pathx::js_trim)
            .filter(|value| !value.is_empty())
        {
            Some(token) => token.to_owned(),
            None => canopy_core::forge::read_token(file)
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| no_token(&host, rule))?,
        };
        Ok((
            rule.api.clone(),
            format!("{}/{}", remote.owner, remote.name),
            token,
        ))
    }

    pub(crate) async fn list_issues(
        &self,
        api: &str,
        slug: &str,
        labels: &[String],
        token: &str,
    ) -> Result<Vec<Incoming>, String> {
        let mut lists = Vec::with_capacity(labels.len());
        for label in labels {
            let mut found = Vec::new();
            let mut page = 1;
            while found.len() < LIST_ISSUES {
                let path = forgejoissues::issues_path(api, slug, label, page);
                let body = self.call(api, &path, token, "GET", None).await?;
                let count = body.as_array().map_or(0, Vec::len);
                found.extend(forgejoissues::parse_issue_list(&body, label)?);
                if count < forgejoissues::FORGE_PAGE {
                    break;
                }
                page += 1;
            }
            lists.push(found);
        }
        let merged = forgejoissues::oldest_issues(&lists, LIST_ISSUES);
        Ok(merged
            .into_iter()
            .take(LIST_ISSUES)
            .map(|issue| incoming_from_issue_view(&forgejoissues::issue_view(&issue)))
            .collect())
    }

    pub(crate) async fn read_issue(
        &self,
        api: &str,
        slug: &str,
        number: f64,
        token: &str,
    ) -> Result<Incoming, String> {
        let path = forgejoissues::issue_path(api, slug, number);
        let issue = self.call(api, &path, token, "GET", None).await?;
        let Some(mut issue) = forgejoissues::parse_issue_view(&issue) else {
            return Err(format!("#{} is not an issue", number_string(number)));
        };
        let comments_path = forgejoissues::comments_path(api, slug, number);
        let comments = self.call(api, &comments_path, token, "GET", None).await?;
        issue.comments = forgejoissues::parse_issue_comments(&comments)?;
        Ok(incoming_from_issue_view(&forgejoissues::issue_view(&issue)))
    }

    pub(crate) async fn comment(
        &self,
        api: &str,
        slug: &str,
        number: f64,
        token: &str,
        body: &str,
    ) -> Result<(), String> {
        let path = forgejoissues::comments_path(api, slug, number);
        self.call(
            api,
            &path,
            token,
            "POST",
            Some(forgejoissues::comment_body(body)),
        )
        .await
        .map(|_| ())
    }

    pub(crate) async fn close(
        &self,
        api: &str,
        slug: &str,
        number: f64,
        token: &str,
    ) -> Result<(), String> {
        let path = forgejoissues::issue_path(api, slug, number);
        self.call(
            api,
            &path,
            token,
            "PATCH",
            Some(forgejoissues::closed_body()),
        )
        .await
        .map(|_| ())
    }

    async fn call(
        &self,
        api: &str,
        path: &str,
        token: &str,
        method: &str,
        body: Option<Value>,
    ) -> Result<Value, String> {
        let url = api_url(api, path)?;
        let mut headers = vec![
            ("accept".into(), "application/json".into()),
            ("authorization".into(), format!("token {token}")),
        ];
        if body.is_some() {
            headers.push(("content-type".into(), "application/json".into()));
        }
        let response = (self.fetch)(HttpRequest {
            url: url.to_string(),
            method: method.into(),
            headers,
            body: body.map(|body| body.to_string()),
            redirect: RedirectMode::Follow,
            timeout_ms: TIMEOUT_MS,
        })
        .await
        .map_err(|err| format!("cannot reach {api}: {err}"))?;
        let status = response.status;
        if status == 401 || status == 403 {
            return Err(format!("{api} rejected the token"));
        }
        if !response.ok() {
            return Err(format!("{api} answered {status}"));
        }
        Ok(response.json().unwrap_or(Value::Null))
    }
}

fn no_token(host: &str, rule: &TriggerRule) -> String {
    format!(
        "no token for {host}: set tokenEnv on the {} rule, or add the forge as a source with a token file",
        rule.name
    )
}

fn api_host(api: &str) -> Result<String, String> {
    let base = canopy_core::forge::api_base(api)?;
    Url::parse(&base)
        .ok()
        .and_then(|url| url.host_str().map(str::to_lowercase))
        .ok_or_else(|| format!("not a URL: {api}"))
}

fn raw_api_base(api: &str) -> Result<String, String> {
    let trimmed = api.trim();
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let mut url = Url::parse(&with_scheme).map_err(|_| format!("not a URL: {api}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!("not an http address: {api}"));
    }
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    Ok(url.to_string().trim_end_matches('/').into())
}

fn api_url(api: &str, path: &str) -> Result<Url, String> {
    let full = if path.starts_with("http://") || path.starts_with("https://") {
        path.to_owned()
    } else {
        format!("{}{path}", raw_api_base(api)?)
    };
    Url::parse(&full).map_err(|_| format!("not a URL: {api}"))
}

pub(crate) fn issue_number(key: &str) -> f64 {
    number_of(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::oneshot;

    #[derive(Debug, Clone)]
    struct Call {
        method: String,
        path: String,
        auth: String,
        content_type: String,
        body: String,
    }

    #[derive(Clone)]
    struct Answer {
        status: u16,
        body: Value,
    }

    struct Mock {
        api: String,
        calls: Arc<Mutex<Vec<Call>>>,
        answers: Arc<Mutex<HashMap<String, Answer>>>,
        stop: Option<oneshot::Sender<()>>,
    }

    impl Mock {
        async fn new() -> Mock {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let calls = Arc::new(Mutex::new(Vec::new()));
            let answers = Arc::new(Mutex::new(HashMap::new()));
            let (tx, mut rx) = oneshot::channel();
            let shared_calls = calls.clone();
            let shared_answers = answers.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = &mut rx => break,
                        accepted = listener.accept() => {
                            let Ok((stream, _)) = accepted else { break };
                            let calls = shared_calls.clone();
                            let answers = shared_answers.clone();
                            tokio::spawn(async move { serve_one(stream, calls, answers).await });
                        }
                    }
                }
            });
            Mock {
                api: format!("http://{addr}"),
                calls,
                answers,
                stop: Some(tx),
            }
        }

        fn answer(&self, path: impl Into<String>, status: u16, body: Value) {
            self.answers
                .lock()
                .unwrap()
                .insert(path.into(), Answer { status, body });
        }

        fn calls(&self) -> Vec<Call> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Drop for Mock {
        fn drop(&mut self) {
            if let Some(stop) = self.stop.take() {
                let _ = stop.send(());
            }
        }
    }

    async fn serve_one(
        mut stream: TcpStream,
        calls: Arc<Mutex<Vec<Call>>>,
        answers: Arc<Mutex<HashMap<String, Answer>>>,
    ) {
        let mut bytes = Vec::new();
        let mut chunk = [0; 4096];
        let header_end;
        loop {
            let Ok(n) = stream.read(&mut chunk).await else {
                return;
            };
            if n == 0 {
                return;
            }
            bytes.extend_from_slice(&chunk[..n]);
            if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = end + 4;
                break;
            }
        }
        let header = String::from_utf8_lossy(&bytes[..header_end]).into_owned();
        let content_length = header
            .lines()
            .find_map(|line| {
                line.strip_prefix("Content-Length:")
                    .or_else(|| line.strip_prefix("content-length:"))
            })
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(0);
        while bytes.len() < header_end + content_length {
            let Ok(n) = stream.read(&mut chunk).await else {
                return;
            };
            if n == 0 {
                return;
            }
            bytes.extend_from_slice(&chunk[..n]);
        }
        let mut lines = header.lines();
        let Some(first) = lines.next() else { return };
        let mut first_parts = first.split_whitespace();
        let method = first_parts.next().unwrap_or("").into();
        let path: String = first_parts.next().unwrap_or("").into();
        let auth = header
            .lines()
            .find_map(|line| {
                line.strip_prefix("Authorization:")
                    .or_else(|| line.strip_prefix("authorization:"))
            })
            .unwrap_or("")
            .trim()
            .into();
        let content_type = header
            .lines()
            .find_map(|line| {
                line.strip_prefix("Content-Type:")
                    .or_else(|| line.strip_prefix("content-type:"))
            })
            .unwrap_or("")
            .trim()
            .into();
        let body = String::from_utf8_lossy(&bytes[header_end..header_end + content_length]).into();
        let call = Call {
            method,
            path: path.clone(),
            auth,
            content_type,
            body,
        };
        calls.lock().unwrap().push(call);
        let answer = answers
            .lock()
            .unwrap()
            .get(&path)
            .cloned()
            .unwrap_or(Answer {
                status: 404,
                body: json!({ "message": "not found" }),
            });
        let payload = answer.body.to_string();
        let response = format!(
            "HTTP/1.1 {} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            answer.status,
            payload.len(),
            payload
        );
        let _ = stream.write_all(response.as_bytes()).await;
    }

    fn issue(number: usize, day: usize, labels: &[&str]) -> Value {
        json!({
            "number": number,
            "title": format!("Issue {number}"),
            "body": "Steps.",
            "state": "open",
            "html_url": format!("https://git.example.com/o/r/issues/{number}"),
            "labels": labels.iter().enumerate().map(|(id, name)| json!({"id": id, "name": name})).collect::<Vec<_>>(),
            "pull_request": Value::Null,
            "created_at": format!("2026-10-{day:02}T10:00:00Z")
        })
    }

    fn path(label: &str, page: usize) -> String {
        format!(
            "/api/v1/repos/o/r/issues?labels={label}&state=open&type=issues&sort=oldest&limit=50&page={page}"
        )
    }

    #[tokio::test]
    async fn lists_each_label_merges_oldest_and_authenticates() {
        let mock = Mock::new().await;
        mock.answer(
            path("canopy", 1),
            200,
            json!([issue(3, 3, &["canopy"]), issue(1, 1, &["canopy"])]),
        );
        mock.answer(
            path("fix-me", 1),
            200,
            json!([issue(2, 2, &["fix-me"]), issue(1, 1, &["canopy", "fix-me"])]),
        );
        let got = Forgejo::new()
            .list_issues(&mock.api, "o/r", &["canopy".into(), "fix-me".into()], "tok")
            .await
            .unwrap();
        assert_eq!(
            got.iter().map(|i| i.key.as_str()).collect::<Vec<_>>(),
            ["1", "2", "3"]
        );
        let calls = mock.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].auth, "token tok");
    }

    #[tokio::test]
    async fn follows_full_pages_until_short() {
        let mock = Mock::new().await;
        for (page_no, count, start) in [(1, 50, 1), (2, 50, 51), (3, 3, 101)] {
            let values = (0..count)
                .map(|offset| issue(start + offset, 1, &["canopy"]))
                .collect::<Vec<_>>();
            mock.answer(path("canopy", page_no), 200, json!(values));
        }
        let got = Forgejo::new()
            .list_issues(&mock.api, "o/r", &["canopy".into()], "tok")
            .await
            .unwrap();
        assert_eq!(got.len(), 103);
        assert_eq!(got[102].key, "103");
        assert_eq!(mock.calls().len(), 3);
    }

    #[tokio::test]
    async fn caps_a_long_listing_at_five_hundred() {
        let mock = Mock::new().await;
        for page_no in 1..=11 {
            let values = (0..50)
                .map(|offset| issue((page_no - 1) * 50 + offset + 1, 1, &["canopy"]))
                .collect::<Vec<_>>();
            mock.answer(path("canopy", page_no), 200, json!(values));
        }
        let got = Forgejo::new()
            .list_issues(&mock.api, "o/r", &["canopy".into()], "tok")
            .await
            .unwrap();
        assert_eq!(got.len(), LIST_ISSUES);
        assert_eq!(mock.calls().len(), 10);
    }

    #[tokio::test]
    async fn list_errors_match_the_bun_messages() {
        let mock = Mock::new().await;
        mock.answer(
            path("canopy", 1),
            401,
            json!({ "message": "token is required" }),
        );
        let err = Forgejo::new()
            .list_issues(&mock.api, "o/r", &["canopy".into()], "tok")
            .await
            .unwrap_err();
        assert!(err.contains("rejected the token"));
        mock.answer(path("canopy", 1), 500, json!({}));
        let err = Forgejo::new()
            .list_issues(&mock.api, "o/r", &["canopy".into()], "tok")
            .await
            .unwrap_err();
        assert!(err.contains("answered 500"));
        mock.answer(path("canopy", 1), 200, json!({ "message": "odd" }));
        let err = Forgejo::new()
            .list_issues(&mock.api, "o/r", &["canopy".into()], "tok")
            .await
            .unwrap_err();
        assert!(err.contains("list of issues"));
        let err = Forgejo::new()
            .list_issues("http://127.0.0.1:0", "o/r", &["canopy".into()], "tok")
            .await
            .unwrap_err();
        assert!(err.starts_with("cannot reach http://127.0.0.1:0:"));
    }

    #[tokio::test]
    async fn reads_issue_and_comments_in_order() {
        let mock = Mock::new().await;
        mock.answer("/api/v1/repos/o/r/issues/7", 200, issue(7, 7, &["canopy"]));
        mock.answer(
            "/api/v1/repos/o/r/issues/7/comments",
            200,
            json!([
                { "user": { "login": "eric" }, "body": "Still happens." },
                { "user": { "login": "", "username": "bot" }, "body": "Triaged." },
                { "body": "" },
                "not a comment"
            ]),
        );
        let got = Forgejo::new()
            .read_issue(&mock.api, "o/r", 7.0, "tok")
            .await
            .unwrap();
        assert_eq!(got.key, "7");
        assert_eq!(
            got.comments,
            Some(vec![
                ("eric".into(), "Still happens.".into()),
                ("bot".into(), "Triaged.".into()),
                ("someone".into(), "".into())
            ])
        );
        let calls = mock.calls();
        assert_eq!(
            calls.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(),
            [
                "/api/v1/repos/o/r/issues/7",
                "/api/v1/repos/o/r/issues/7/comments"
            ]
        );
    }

    #[tokio::test]
    async fn rejects_pull_requests_and_missing_issues() {
        let mock = Mock::new().await;
        let mut pull = issue(8, 8, &["canopy"]);
        pull["pull_request"] = json!({ "merged": false });
        mock.answer("/api/v1/repos/o/r/issues/8", 200, pull);
        let err = Forgejo::new()
            .read_issue(&mock.api, "o/r", 8.0, "tok")
            .await
            .unwrap_err();
        assert_eq!(err, "#8 is not an issue");
        let err = Forgejo::new()
            .read_issue(&mock.api, "o/r", 9.0, "tok")
            .await
            .unwrap_err();
        assert!(err.contains("answered 404"));
    }

    #[tokio::test]
    async fn comments_and_close_send_json_with_auth() {
        let mock = Mock::new().await;
        mock.answer(
            "/api/v1/repos/o/r/issues/7/comments",
            201,
            json!({ "id": 1 }),
        );
        mock.answer("/api/v1/repos/o/r/issues/7", 200, issue(7, 7, &["canopy"]));
        let forgejo = Forgejo::new();
        forgejo
            .comment(&mock.api, "o/r", 7.0, "tok", "Opened #3 from run/fix.")
            .await
            .unwrap();
        forgejo.close(&mock.api, "o/r", 7.0, "tok").await.unwrap();
        let calls = mock.calls();
        assert_eq!(calls[0].method, "POST");
        assert_eq!(calls[0].body, r#"{"body":"Opened #3 from run/fix."}"#);
        assert_eq!(calls[1].method, "PATCH");
        assert_eq!(calls[1].body, r#"{"state":"closed"}"#);
        assert!(calls.iter().all(|c| c.auth == "token tok"));
        assert!(calls.iter().all(|c| c.content_type == "application/json"));
    }

    #[tokio::test]
    async fn write_errors_match_the_bun_messages() {
        let mock = Mock::new().await;
        mock.answer("/api/v1/repos/o/r/issues/7/comments", 403, json!({}));
        let forgejo = Forgejo::new();
        let err = forgejo
            .comment(&mock.api, "o/r", 7.0, "tok", "x")
            .await
            .unwrap_err();
        assert!(err.contains("rejected the token"));
        mock.answer("/api/v1/repos/o/r/issues/7", 500, json!({}));
        let err = forgejo
            .close(&mock.api, "o/r", 7.0, "tok")
            .await
            .unwrap_err();
        assert!(err.contains("answered 500"));
        let err = forgejo
            .close(&mock.api, "o/r", 9.0, "tok")
            .await
            .unwrap_err();
        assert!(err.contains("answered 404"));
    }
}
