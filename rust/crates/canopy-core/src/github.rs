//! Pull-request counts and authored pull requests from GitHub's paged GraphQL responses.
use crate::{
    remote::{is_github, parse_remote},
    types::Repo,
};
use indexmap::IndexMap;
use serde_json::{Value, json};

pub type PullCounts = IndexMap<String, Value>;

pub const PULLS_QUERY: &str = r#"query($endCursor: String) {
  viewer {
    repositories(first: 100, after: $endCursor,
      affiliations: [OWNER, COLLABORATOR, ORGANIZATION_MEMBER],
      ownerAffiliations: [OWNER, COLLABORATOR, ORGANIZATION_MEMBER]) {
      pageInfo { hasNextPage endCursor }
      nodes { nameWithOwner url isArchived pullRequests(states: OPEN) { totalCount } }
    }
  }
}"#;

pub const AUTHORED_QUERY: &str = r#"query($endCursor: String) {
  viewer {
    pullRequests(states: OPEN, first: 100, after: $endCursor) {
      pageInfo { hasNextPage endCursor }
      nodes {
        number url title isDraft updatedAt headRefName
        autoMergeRequest { enabledAt }
        mergeQueueEntry { id }
        repository { nameWithOwner isArchived }
      }
    }
  }
}"#;

pub fn github_slug(url: &str) -> Option<String> {
    let remote = parse_remote(url)?;
    is_github(&remote.host).then(|| format!("{}/{}", remote.owner, remote.name).to_lowercase())
}

fn nodes<'a>(body: &'a Value, connection: &'a str) -> impl Iterator<Item = &'a Value> {
    let pages = body
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(body));
    pages
        .iter()
        .filter_map(move |p| p["data"]["viewer"][connection]["nodes"].as_array())
        .flatten()
}

pub fn parse_pull_counts(body: &Value) -> PullCounts {
    nodes(body, "repositories")
        .filter_map(|node| {
            let slug = node["nameWithOwner"].as_str()?.to_lowercase();
            let open = node["pullRequests"]["totalCount"].as_number()?;
            let url = node["url"].as_str()?;
            let mut count = json!({"open":open,"url":format!("{url}/pulls")});
            if node["isArchived"] == true {
                count["archived"] = Value::Bool(true);
            }
            Some((slug, count))
        })
        .collect()
}

pub fn parse_authored_pulls(body: &Value) -> Vec<Value> {
    nodes(body, "pullRequests")
        .filter_map(|node| {
            let repo = &node["repository"];
            let updated = crate::jsdate::parse_date_ms(node["updatedAt"].as_str()?)?;
            Some(json!({
                "slug": repo["nameWithOwner"].as_str()?.to_lowercase(),
                "number": node["number"].as_number()?,
                "url": node["url"].as_str()?,
                "title": node["title"].as_str()?,
                "branch": node["headRefName"].as_str()?,
                "draft": node["isDraft"] == true,
                "updatedAt": crate::js::num(updated),
                "autoMerge": !node["autoMergeRequest"].is_null(),
                "queued": !node["mergeQueueEntry"].is_null(),
                "archived": repo["isArchived"] == true
            }))
        })
        .collect()
}

pub fn pulls_for<'a>(repo: &Repo, counts: &'a PullCounts) -> Option<&'a Value> {
    repo.remotes
        .iter()
        .flatten()
        .filter_map(|url| github_slug(url))
        .find_map(|slug| counts.get(&slug))
}

/// Links in place to preserve the existing record when the count is unchanged.
pub fn link_pulls(repo: &mut Repo, counts: &PullCounts) -> bool {
    let next = if repo.forge.is_some() {
        None
    } else {
        pulls_for(repo, counts)
    };
    if ["open", "url", "archived"]
        .iter()
        .all(|key| next.and_then(|v| v.get(*key)) == repo.pulls.as_ref().and_then(|v| v.get(*key)))
    {
        return false;
    }
    repo.pulls = next.cloned();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combines_slurped_pages_and_skips_missing_fields() {
        let page = |slug: &str, n: u32, archived: bool| json!({"data":{"viewer":{"repositories":{"nodes":[null,{"nameWithOwner":"x/y"},{"nameWithOwner":slug,"pullRequests":{"totalCount":n},"url":format!("https://github.com/{slug}"),"isArchived":archived}]}}}});
        let a = page("Owner/Repo", 3, false);
        let b = page("Org/Old", 0, true);
        let counts = parse_pull_counts(&json!([a, b]));
        assert_eq!(
            counts.keys().map(String::as_str).collect::<Vec<_>>(),
            ["owner/repo", "org/old"]
        );
        assert_eq!(
            counts["org/old"],
            json!({"open":0,"url":"https://github.com/Org/Old/pulls","archived":true})
        );
        assert_eq!(
            counts["owner/repo"],
            json!({"open":3,"url":"https://github.com/Owner/Repo/pulls"})
        );
        assert_eq!(parse_pull_counts(&a).len(), 1);
        for body in [json!("junk"), json!({"errors":[]})] {
            assert!(parse_pull_counts(&body).is_empty());
        }
    }

    #[test]
    fn links_first_known_remote_clears_stale_counts_and_skips_forges() {
        let counts = PullCounts::from([("a/b".into(), json!({"open":0,"url":"p"}))]);
        let mut repo = Repo {
            remotes: Some(vec![
                "/tmp/local".into(),
                "ssh://git@host:22/a/b.git".into(),
                "https://github.com/x/y".into(),
                "git@github.com:A/B.git".into(),
            ]),
            ..Default::default()
        };
        assert_eq!(github_slug("https://github.com/A/B"), Some("a/b".into()));
        assert_eq!(github_slug("/tmp/local"), None);
        assert_eq!(github_slug("ssh://git@host:22/a/b.git"), None);
        assert!(link_pulls(&mut repo, &counts));
        assert_eq!(repo.pulls.as_ref(), counts.get("a/b"));
        assert!(!link_pulls(&mut repo, &counts));
        repo.forge = Some(json!({"kind":"forgejo"}));
        assert!(link_pulls(&mut repo, &counts));
        assert!(repo.pulls.is_none());
        assert!(pulls_for(&Repo::default(), &counts).is_none());
    }

    #[test]
    fn reads_authored_pr_facts_from_pages_and_discards_malformed_entries() {
        let first = json!({"number":7,"url":"u","title":"pr","updatedAt":"2026-10-01T12:00:00Z","headRefName":"run/fix","repository":{"nameWithOwner":"A/B"}});
        let mut bad = first.clone();
        bad["updatedAt"] = json!("invalid");
        let mut second = first.clone();
        second["autoMergeRequest"] = json!({});
        second["mergeQueueEntry"] = json!({"id":"q"});
        second["isDraft"] = json!(true);
        second["repository"]["isArchived"] = json!(true);
        let page = |nodes: Value| json!({"data":{"viewer":{"pullRequests":{"nodes":nodes}}}});
        let prs = parse_authored_pulls(&json!([
            page(json!([first, null, bad, {}])),
            page(json!([second]))
        ]));
        assert_eq!(prs.len(), 2);
        assert_eq!(
            prs[0],
            json!({"slug":"a/b","number":7,"url":"u","title":"pr","branch":"run/fix","draft":false,"updatedAt":1790856000000_i64,"autoMerge":false,"queued":false,"archived":false})
        );
        for key in ["autoMerge", "queued", "archived", "draft"] {
            assert_eq!(prs[1][key], true);
        }
        assert_eq!(parse_authored_pulls(&page(json!([first]))).len(), 1);
        assert!(parse_authored_pulls(&json!("junk")).is_empty());
        assert!(
            AUTHORED_QUERY.contains("pullRequests(states: OPEN, first: 100, after: $endCursor)")
        );
        assert!(PULLS_QUERY.contains("pageInfo { hasNextPage endCursor }"));
    }
}
