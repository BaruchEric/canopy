//! Forgejo issue views and API paths (`src/core/forgejoissues.ts`).
//!
//! This module is deliberately HTTP-free.  The server owns fetching and
//! authentication; core owns the paths, shape validation, normalization and
//! write payloads shared by every caller.  Gitea speaks the same API.

use crate::js::{encode_uri_component, number_string, truthy};
use serde_json::{Map, Value, json};

/// Forgejo's issue-list page ceiling.
pub const FORGE_PAGE: usize = 50;

/// One issue as Forgejo's API gives it, normalized to the fields canopy reads.
#[derive(Debug, Clone, PartialEq)]
pub struct ForgejoIssue {
    pub number: f64,
    pub title: String,
    pub body: String,
    pub url: String,
    pub labels: Vec<String>,
    pub comments: Vec<ForgejoComment>,
    pub created_at: String,
}

/// One Forgejo comment, normalized to the author/body pair canopy carries.
#[derive(Debug, Clone, PartialEq)]
pub struct ForgejoComment {
    pub author: String,
    pub body: String,
}

/// `repoPath(api, slug)`: each owner/name part is an encoded path segment.
pub fn repo_path(api: &str, slug: &str) -> String {
    format!(
        "{}/api/v1/repos/{}",
        api.trim_end_matches('/'),
        slug.split('/')
            .map(encode_uri_component)
            .collect::<Vec<_>>()
            .join("/")
    )
}

/// The open issues carrying `label`, oldest first, one Forgejo page.
pub fn issues_path(api: &str, slug: &str, label: &str, page: usize) -> String {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("labels", label)
        .append_pair("state", "open")
        .append_pair("type", "issues")
        .append_pair("sort", "oldest")
        .append_pair("limit", &FORGE_PAGE.to_string())
        .append_pair("page", &page.to_string())
        .finish();
    format!("{}/issues?{query}", repo_path(api, slug))
}

/// One issue: read in full, then patched closed.
pub fn issue_path(api: &str, slug: &str, number: f64) -> String {
    format!("{}/issues/{}", repo_path(api, slug), number_string(number))
}

/// An issue's comments: read from and posted to.
pub fn comments_path(api: &str, slug: &str, number: f64) -> String {
    format!("{}/comments", issue_path(api, slug, number))
}

/// Parse an issue-list response, retaining open issues carrying `label`.
pub fn parse_issue_list(body: &Value, label: &str) -> Result<Vec<ForgejoIssue>, String> {
    let Some(items) = body.as_array() else {
        return Err("the forge did not answer with a list of issues".into());
    };
    let want = label.to_lowercase();
    Ok(items
        .iter()
        .filter(|item| item.get("state").and_then(Value::as_str) == Some("open"))
        .filter_map(parse_issue_view)
        .filter(|issue| issue.labels.iter().any(|name| name.to_lowercase() == want))
        .collect())
}

/// Parse one issue view.  Pull requests and records without a numeric number
/// or string title are not issues for a trigger rule.
pub fn parse_issue_view(body: &Value) -> Option<ForgejoIssue> {
    let object = body.as_object()?;
    let number = object.get("number")?.as_f64()?;
    let title = object.get("title")?.as_str()?;
    if truthy(object.get("pull_request")) {
        return None;
    }
    let labels = object
        .get("labels")
        .and_then(Value::as_array)
        .map(|labels| {
            labels
                .iter()
                .filter_map(|label| label.get("name").and_then(Value::as_str))
                .filter(|name| !name.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    Some(ForgejoIssue {
        number,
        title: title.into(),
        body: object
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or("")
            .into(),
        url: object
            .get("html_url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .into(),
        labels,
        comments: vec![],
        created_at: object
            .get("created_at")
            .and_then(Value::as_str)
            .unwrap_or("")
            .into(),
    })
}

/// Parse the comments response, using the login, username, or `someone`.
pub fn parse_issue_comments(body: &Value) -> Result<Vec<ForgejoComment>, String> {
    let Some(items) = body.as_array() else {
        return Err("the forge did not answer with a list of comments".into());
    };
    Ok(items
        .iter()
        .filter_map(|item| {
            let object = item.as_object()?;
            let user = object.get("user").and_then(Value::as_object);
            let author = user
                .and_then(|user| {
                    user.get("login")
                        .and_then(Value::as_str)
                        .filter(|author| !author.is_empty())
                        .or_else(|| {
                            user.get("username")
                                .and_then(Value::as_str)
                                .filter(|author| !author.is_empty())
                        })
                })
                .unwrap_or("someone");
            Some(ForgejoComment {
                author: author.into(),
                body: object
                    .get("body")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .into(),
            })
        })
        .collect())
}

/// Merge label listings by number and return the oldest `limit`, with an
/// unreadable creation time sorting first just as JavaScript `Date.parse`
/// does in the Bun helper.
pub fn oldest_issues(lists: &[Vec<ForgejoIssue>], limit: usize) -> Vec<ForgejoIssue> {
    let mut merged = Vec::new();
    for list in lists {
        for issue in list {
            if !merged
                .iter()
                .any(|old: &ForgejoIssue| old.number == issue.number)
            {
                merged.push(issue.clone());
            }
        }
    }
    merged.sort_by(|a, b| {
        date_ms(&a.created_at)
            .cmp(&date_ms(&b.created_at))
            .then_with(|| a.number.total_cmp(&b.number))
    });
    merged.truncate(limit);
    merged
}

/// The normalized issue as the trigger core's issue-view converter expects.
pub fn issue_view(issue: &ForgejoIssue) -> Value {
    let labels = issue.labels.iter().cloned().map(Value::String).collect();
    let comments = issue
        .comments
        .iter()
        .map(|comment| json!({ "author": comment.author, "body": comment.body }))
        .collect();
    let mut view = Map::new();
    view.insert("number".into(), json!(issue.number));
    view.insert("title".into(), json!(issue.title));
    view.insert("body".into(), json!(issue.body));
    view.insert("url".into(), json!(issue.url));
    view.insert("labels".into(), Value::Array(labels));
    view.insert("comments".into(), Value::Array(comments));
    Value::Object(view)
}

/// The comment on the issue once a PR opens.
pub fn opened_comment(number: f64, branch: &str) -> String {
    format!("Opened #{} from {branch}.", number_string(number))
}

/// The trigger-facing version of [`opened_comment`] for a historical event
/// record.  Keep JavaScript's template coercion for malformed values instead
/// of treating the value as a validated issue number.
pub fn opened_comment_value(number: &Value, branch: &str) -> String {
    format!(
        "Opened #{} from {branch}.",
        crate::js::template(Some(number))
    )
}

/// The comment on the issue once its PR merges.
pub fn fixed_comment(number: f64) -> String {
    format!("Fixed by #{}.", number_string(number))
}

/// The trigger-facing version of [`fixed_comment`], preserving JavaScript's
/// string conversion for old or malformed event records.
pub fn fixed_comment_value(number: &Value) -> String {
    format!("Fixed by #{}.", crate::js::template(Some(number)))
}

/// The comment after a branch lands through the queue.
pub fn landed_comment(head: &str, target: &str, unpushed: Option<&str>) -> String {
    let short = crate::js::slice_units(head, 0, Some(7));
    let more = unpushed
        .filter(|remote| !remote.is_empty())
        .map(|remote| format!(", not yet pushed to {remote}"))
        .unwrap_or_default();
    format!("Fixed by {short} on {target}{more}.")
}

/// The body Forgejo accepts to close an issue.
pub fn closed_body() -> Value {
    json!({ "state": "closed" })
}

/// The body Forgejo accepts for a new issue comment.
pub fn comment_body(body: &str) -> Value {
    json!({ "body": body })
}

fn date_ms(value: &str) -> i64 {
    value
        .parse::<jiff::Timestamp>()
        .map(|timestamp| timestamp.as_millisecond())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue(over: Value) -> Value {
        let mut value = json!({
            "id": 91,
            "number": 7,
            "title": "Show the last sync time",
            "body": "On the settings page, under the sync toggle.",
            "state": "open",
            "html_url": "https://git.example.com/acme/shop/issues/7",
            "labels": [{ "id": 3, "name": "canopy", "color": "5e6ad2" }],
            "pull_request": null,
            "created_at": "2026-10-20T10:00:00Z"
        });
        if let (Some(base), Some(extra)) = (value.as_object_mut(), over.as_object()) {
            for (key, value) in extra {
                base.insert(key.clone(), value.clone());
            }
        }
        value
    }

    #[test]
    fn the_list_path_asks_for_open_oldest_issues_and_a_page() {
        let url = url::Url::parse(&issues_path(
            "https://git.example.com",
            "acme/shop",
            "canopy",
            1,
        ))
        .unwrap();
        assert_eq!(
            format!("{}{}", url.origin().ascii_serialization(), url.path()),
            "https://git.example.com/api/v1/repos/acme/shop/issues"
        );
        let query: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(query.get("labels"), Some(&"canopy".into()));
        assert_eq!(query.get("state"), Some(&"open".into()));
        assert_eq!(query.get("type"), Some(&"issues".into()));
        assert_eq!(query.get("sort"), Some(&"oldest".into()));
        assert_eq!(query.get("limit"), Some(&"50".into()));
        assert_eq!(query.get("page"), Some(&"1".into()));
        assert_eq!(
            url::Url::parse(&issues_path(
                "https://git.example.com",
                "acme/shop",
                "canopy",
                3
            ))
            .unwrap()
            .query_pairs()
            .find(|(k, _)| k == "page")
            .map(|(_, v)| v.into_owned()),
            Some("3".into())
        );
    }

    #[test]
    fn issue_and_comment_paths_are_under_the_issue() {
        assert_eq!(
            issue_path("https://git.example.com", "acme/shop", 7.0),
            "https://git.example.com/api/v1/repos/acme/shop/issues/7"
        );
        assert_eq!(
            comments_path("https://git.example.com", "acme/shop", 7.0),
            "https://git.example.com/api/v1/repos/acme/shop/issues/7/comments"
        );
    }

    #[test]
    fn trailing_api_slash_and_odd_slug_parts_are_encoded() {
        assert_eq!(
            issue_path("https://git.example.com/", "acme/my shop", 7.0),
            "https://git.example.com/api/v1/repos/acme/my%20shop/issues/7"
        );
    }

    #[test]
    fn list_keeps_open_issues_with_the_label() {
        let list = parse_issue_list(
            &json!([
                issue(json!({})),
                issue(json!({ "number": 8, "title": "Second" }))
            ]),
            "canopy",
        )
        .unwrap();
        assert_eq!(
            list.iter().map(|i| i.number).collect::<Vec<_>>(),
            [7.0, 8.0]
        );
        assert_eq!(
            list[0],
            ForgejoIssue {
                number: 7.0,
                title: "Show the last sync time".into(),
                body: "On the settings page, under the sync toggle.".into(),
                url: "https://git.example.com/acme/shop/issues/7".into(),
                labels: vec!["canopy".into()],
                comments: vec![],
                created_at: "2026-10-20T10:00:00Z".into(),
            }
        );
    }

    #[test]
    fn list_label_matches_case_insensitively() {
        assert_eq!(
            parse_issue_list(
                &json!([issue(json!({ "labels": [{ "name": "Canopy" }] }))]),
                "canopy",
            )
            .unwrap()
            .len(),
            1
        );
    }

    #[test]
    fn list_drops_closed_pull_requests_other_labels_and_bad_records() {
        let list = parse_issue_list(
            &json!([
                issue(json!({ "number": 1, "state": "closed" })),
                issue(json!({ "number": 2, "pull_request": { "merged": false } })),
                issue(json!({ "number": 3, "labels": [{ "id": 4, "name": "bug" }] })),
                { "number": "4", "title": "no number" },
                null,
                issue(json!({ "number": 5 }))
            ]),
            "canopy",
        )
        .unwrap();
        assert_eq!(list.iter().map(|i| i.number).collect::<Vec<_>>(), [5.0]);
    }

    #[test]
    fn a_non_list_says_so() {
        assert_eq!(
            parse_issue_list(&json!({ "message": "token is required" }), "canopy"),
            Err("the forge did not answer with a list of issues".into())
        );
    }

    #[test]
    fn view_maps_an_issue_without_comments_until_they_are_read() {
        assert_eq!(
            parse_issue_view(&issue(
                json!({ "labels": [{ "name": "canopy" }, { "name": "bug" }] })
            )),
            Some(ForgejoIssue {
                number: 7.0,
                title: "Show the last sync time".into(),
                body: "On the settings page, under the sync toggle.".into(),
                url: "https://git.example.com/acme/shop/issues/7".into(),
                labels: vec!["canopy".into(), "bug".into()],
                comments: vec![],
                created_at: "2026-10-20T10:00:00Z".into(),
            })
        );
    }

    #[test]
    fn missing_body_url_or_created_at_reads_as_empty() {
        assert_eq!(
            parse_issue_view(&issue(
                json!({ "body": null, "html_url": null, "created_at": 5 })
            ))
            .unwrap(),
            ForgejoIssue {
                number: 7.0,
                title: "Show the last sync time".into(),
                body: "".into(),
                url: "".into(),
                labels: vec!["canopy".into()],
                comments: vec![],
                created_at: "".into(),
            }
        );
    }

    #[test]
    fn pull_request_or_missing_number_and_title_is_null() {
        assert_eq!(
            parse_issue_view(&issue(json!({ "pull_request": { "merged": false } }))),
            None
        );
        assert_eq!(parse_issue_view(&json!({ "number": 7 })), None);
        assert_eq!(parse_issue_view(&json!("7")), None);
    }

    #[test]
    fn comments_use_login_username_or_someone_and_drop_non_objects() {
        assert_eq!(
            parse_issue_comments(&json!([
                { "id": 1, "user": { "login": "eric", "username": "eric" }, "body": "Still happens on main." },
                { "id": 2, "user": { "username": "bot" }, "body": "Triaged." },
                { "id": 3, "body": "" },
                "not a comment"
            ])),
            Ok(vec![
                ForgejoComment {
                    author: "eric".into(),
                    body: "Still happens on main.".into()
                },
                ForgejoComment {
                    author: "bot".into(),
                    body: "Triaged.".into()
                },
                ForgejoComment {
                    author: "someone".into(),
                    body: "".into()
                }
            ])
        );
    }

    #[test]
    fn a_non_comment_list_says_so() {
        assert_eq!(
            parse_issue_comments(&json!({ "message": "not found" })),
            Err("the forge did not answer with a list of comments".into())
        );
    }

    #[test]
    fn write_words_and_close_payload_match() {
        assert_eq!(opened_comment(12.0, "run/fix"), "Opened #12 from run/fix.");
        assert_eq!(fixed_comment(12.0), "Fixed by #12.");
        assert_eq!(
            opened_comment_value(&json!(null), "run/fix"),
            "Opened #null from run/fix."
        );
        assert_eq!(fixed_comment_value(&json!(["old", 2])), "Fixed by #old,2.");
        assert_eq!(
            comment_body("Opened #12."),
            json!({ "body": "Opened #12." })
        );
        assert_eq!(closed_body(), json!({ "state": "closed" }));
    }

    #[test]
    fn landed_comment_names_commit_and_unpushed_remote() {
        assert_eq!(
            landed_comment("1a2b3c4d5e6f7890", "main", None),
            "Fixed by 1a2b3c4 on main."
        );
        assert_eq!(
            landed_comment("1a2b3c4d5e6f7890", "main", Some("origin")),
            "Fixed by 1a2b3c4 on main, not yet pushed to origin."
        );
    }
}
