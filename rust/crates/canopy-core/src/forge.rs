//! Forgejo repository sources, including Gitea's compatible API.
use crate::jsdate::parse_date_ms;
use crate::pathx::js_trim;
use crate::remote::parse_remote;
use crate::shipper::{FetchFn, HttpRequest, RedirectMode};
use crate::types::{Repo, Source};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fmt;
use url::Url;

pub const TOKEN_ENV: &str = "CANOPY_FORGEJO_TOKEN";
pub const PAGE: usize = 50;
const MAX_PAGES: usize = 40;

#[derive(Debug, PartialEq, Eq)]
pub enum ForgeError {
    Auth(String),
    Other(String),
}

impl fmt::Display for ForgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Auth(message) | Self::Other(message) => f.write_str(message),
        }
    }
}
impl std::error::Error for ForgeError {}

pub fn api_base(raw: &str) -> Result<String, String> {
    let text = js_trim(raw);
    let scheme = text.split_once("://").map(|(s, _)| s).filter(|s| {
        s.starts_with(|c: char| c.is_ascii_alphabetic())
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
    });
    let address = match scheme {
        Some(s) if s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https") => {
            text.to_owned()
        }
        Some(_) => return Err(format!("not an http address: {raw}")),
        None => format!("https://{text}"),
    };
    let mut url = Url::parse(&address).map_err(|_| format!("not a URL: {raw}"))?;
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    let mut path = url.path().trim_end_matches('/').to_owned();
    if path.to_ascii_lowercase().ends_with("/api/v1") {
        path.truncate(path.len() - "/api/v1".len());
    }
    url.set_path(&path);
    let address = url.as_str();
    Ok(address.strip_suffix('/').unwrap_or(address).into())
}

pub fn repos_url(base: &str, page: usize) -> String {
    format!("{base}/api/v1/user/repos?limit={PAGE}&page={page}")
}

#[derive(Debug, PartialEq, Eq)]
pub struct ForgeApiRepo {
    pub name: String,
    pub full_name: String,
    pub description: String,
    pub html_url: String,
    pub ssh_url: String,
    pub clone_url: String,
    pub default_branch: String,
    pub updated_at: String,
    pub private: bool,
    pub empty: bool,
}

pub fn parse_repo_page(body: &Value) -> Result<Vec<ForgeApiRepo>, ForgeError> {
    let rows = body
        .as_array()
        .ok_or_else(|| ForgeError::Other("the forge did not answer with a list of repos".into()))?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let text = |key: &str| {
                row.get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            let name = text("name");
            let html_url = text("html_url");
            if name.is_empty() || html_url.is_empty() {
                return None;
            }
            let mut full_name = text("full_name");
            if full_name.is_empty() {
                full_name.clone_from(&name);
            }
            Some(ForgeApiRepo {
                name,
                full_name,
                html_url,
                description: text("description"),
                ssh_url: text("ssh_url"),
                clone_url: text("clone_url"),
                default_branch: text("default_branch"),
                updated_at: text("updated_at"),
                private: row["private"] == true,
                empty: row["empty"] == true,
            })
        })
        .collect())
}

pub fn repo_key(url: &str) -> Option<String> {
    let r = parse_remote(url)?;
    Some(format!("{}/{}/{}", r.host, r.owner, r.name).to_lowercase())
}

pub fn forge_repo(source: &Source, api: ForgeApiRepo) -> Repo {
    let clone_url = if api.ssh_url.is_empty() {
        api.clone_url
    } else {
        api.ssh_url
    };
    let branch = if api.default_branch.is_empty() {
        "main".into()
    } else {
        api.default_branch
    };
    // JS timestamps are whole milliseconds, including dates before the epoch.
    let updated = parse_date_ms(&api.updated_at).unwrap_or_default() as i64;
    Repo {
        id: format!("{}:{}", source.id, api.full_name),
        name: api.name,
        path: api.html_url.clone(),
        group: source.label.clone(),
        source: source.id.clone(),
        link: Some(api.html_url),
        description: (!api.description.is_empty()).then_some(api.description),
        forge: Some(
            json!({"kind":"forgejo","slug":api.full_name,"clone":clone_url,"branch":branch,
            "updated":updated,"private":api.private,"empty":api.empty}),
        ),
        ..Repo::default()
    }
}

/// One `url.<base>.insteadOf` rule of the user's git config: git reads a
/// url that starts with `prefix` as `base` and the rest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsteadOf {
    pub base: String,
    pub prefix: String,
}

/// The rules out of `git config -z --get-regexp`, a `key\nvalue` a record.
pub fn parse_instead_of(out: &str) -> Vec<InsteadOf> {
    out.split('\0')
        .filter_map(|record| {
            let (key, prefix) = record.split_once('\n')?;
            // git prints the section and the variable in lowercase
            let base = key.strip_prefix("url.")?.strip_suffix(".insteadof")?;
            (!prefix.is_empty()).then(|| InsteadOf {
                base: base.into(),
                prefix: prefix.into(),
            })
        })
        .collect()
}

/// The rules git applies to a remote's url on this machine; none when git
/// has none or does not answer.
pub async fn read_instead_of(dir: &str) -> Vec<InsteadOf> {
    let args = ["config", "-z", "--get-regexp", r"^url\..*\.insteadof$"];
    let r = crate::exec::git(dir, &args).await;
    if r.code == 0 {
        parse_instead_of(&r.stdout)
    } else {
        vec![]
    }
}

/// The keys a url goes by: its own, and that of the url git makes of it. A
/// clone may name the forge by an ssh alias the forge's API never gives,
/// and the rule that rewrites one to the other is what ties them. The
/// longest prefix wins, as in git.
fn repo_keys(url: &str, rules: &[InsteadOf]) -> Vec<String> {
    let rewritten = rules
        .iter()
        .filter(|r| url.starts_with(&r.prefix))
        .max_by_key(|r| r.prefix.len())
        .map(|r| format!("{}{}", r.base, &url[r.prefix.len()..]));
    std::iter::once(url)
        .chain(rewritten.as_deref())
        .filter_map(repo_key)
        .collect()
}

/// Ties each forge repo to the first clone of it in the scan, which takes
/// the forge's page and description where it has none of its own.
pub fn link_forge_clones(repos: &mut [Repo], rules: &[InsteadOf]) {
    let mut by_key = HashMap::new();
    for repo in repos.iter().filter(|r| r.forge.is_none()) {
        for key in repo
            .remotes
            .iter()
            .flatten()
            .flat_map(|url| repo_keys(url, rules))
        {
            by_key.entry(key).or_insert_with(|| repo.id.clone());
        }
    }
    let mut links = HashMap::new();
    for repo in repos.iter_mut() {
        let Some(forge) = repo.forge.as_mut().and_then(Value::as_object_mut) else {
            continue;
        };
        let id = forge
            .get("clone")
            .and_then(Value::as_str)
            .into_iter()
            .chain(std::iter::once(repo.path.as_str()))
            .flat_map(|url| repo_keys(url, rules))
            .find_map(|key| by_key.get(&key));
        if let Some(id) = id {
            links.insert(id.clone(), (repo.path.clone(), repo.description.clone()));
            forge.insert("clonedAs".into(), Value::String(id.clone()));
        } else {
            forge.remove("clonedAs");
        }
    }
    let unset = |text: &Option<String>| text.as_deref().is_none_or(str::is_empty);
    for repo in repos.iter_mut().filter(|r| r.forge.is_none()) {
        let Some((link, description)) = links.get(&repo.id) else {
            continue;
        };
        if unset(&repo.link) {
            repo.link = Some(link.clone());
        }
        if unset(&repo.description) {
            repo.description.clone_from(description);
        }
    }
}

pub async fn read_token(file: Option<&str>) -> Result<Option<String>, ForgeError> {
    let Some(file) = file.map(js_trim).filter(|f| !f.is_empty()) else {
        return Ok(std::env::var(TOKEN_ENV)
            .ok()
            .map(|s| js_trim(&s).to_owned())
            .filter(|s| !s.is_empty()));
    };
    let path = match file.strip_prefix("~/") {
        Some(rest) => format!(
            "{}/{rest}",
            std::env::var("HOME").unwrap_or_else(|_| "/".into())
        ),
        None => file.to_owned(),
    };
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|_| ForgeError::Auth(format!("cannot read the token file {file}")))?;
    let text = String::from_utf8_lossy(&bytes);
    let token = js_trim(&text);
    if token.is_empty() {
        return Err(ForgeError::Auth(format!("the token file {file} is empty")));
    }
    Ok(Some(token.into()))
}

pub async fn list_forge_repos(
    url: &str,
    token_file: Option<&str>,
    timeout_ms: u64,
    fetch: &FetchFn,
) -> Result<Vec<ForgeApiRepo>, ForgeError> {
    let base = api_base(url).map_err(ForgeError::Other)?;
    let token = read_token(token_file).await?;
    let mut headers = vec![("accept".into(), "application/json".into())];
    if let Some(token) = &token {
        headers.push(("authorization".into(), format!("token {token}")));
    }
    let mut all = Vec::new();
    for page in 1..=MAX_PAGES {
        let response = fetch(HttpRequest {
            url: repos_url(&base, page),
            method: "GET".into(),
            headers: headers.clone(),
            body: None,
            redirect: RedirectMode::Follow,
            timeout_ms,
        })
        .await
        .map_err(|e| ForgeError::Other(format!("cannot reach {base}: {e}")))?;
        if matches!(response.status, 401 | 403) {
            return Err(ForgeError::Auth(if token.is_some() {
                format!("{base} rejected the token")
            } else {
                format!("{base} needs a token: {TOKEN_ENV} or a token file")
            }));
        }
        if !response.ok() {
            return Err(ForgeError::Other(format!(
                "{base} answered {}",
                response.status
            )));
        }
        let batch = parse_repo_page(&response.json().unwrap_or(Value::Null))?;
        let last = batch.len() < PAGE;
        all.extend(batch);
        if last {
            break;
        }
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shipper::HttpResponse;
    use crate::types::SourcePlace;
    use std::sync::{Arc, Mutex};

    fn api_row(name: &str) -> Value {
        json!({"name":name,"html_url":format!("https://forge.test/Owner/{name}")})
    }

    #[test]
    fn normalizes_addresses_and_repo_keys() {
        for input in [
            " example.test ",
            "https://user:pw@example.test/API/v1/?query#hash",
        ] {
            assert_eq!(api_base(input).unwrap(), "https://example.test");
        }
        assert_eq!(
            api_base("http://example.test:8080/prefix/api/v1/").unwrap(),
            "http://example.test:8080/prefix"
        );
        assert!(api_base("").unwrap_err().starts_with("not a URL"));
        assert!(
            api_base("ssh://@")
                .unwrap_err()
                .starts_with("not an http address")
        );
        assert_eq!(
            repos_url("http://local", 2),
            "http://local/api/v1/user/repos?limit=50&page=2"
        );
        for url in [
            "ssh://git@Forge.test:2222/Owner/App.git",
            "https://forge.test/owner/app",
            "git@forge.test:Owner/app.git",
        ] {
            assert_eq!(repo_key(url).as_deref(), Some("forge.test/owner/app"));
        }
        assert!(repo_key("/local/app").is_none());
    }

    #[test]
    fn makes_cards_links_first_clone_and_removes_stale_matches() {
        let source = Source {
            id: "work".into(),
            label: "Work".into(),
            place: SourcePlace::Forgejo {
                url: "https://forge.test".into(),
                token_file: None,
            },
            launch: false,
        };
        let mut row = api_row("app");
        row["updated_at"] = json!("2026-08-30T18:26:48-07:00");
        row["ssh_url"] = json!("ssh://git@mirror.test:22/Owner/app.git");
        row["description"] = json!("fixture");
        row["private"] = json!(true);
        let rows =
            parse_repo_page(&json!([row, null, {"name":"missing"}, api_row("other")])).unwrap();
        let mut cards: Vec<_> = rows.into_iter().map(|r| forge_repo(&source, r)).collect();
        assert_eq!(cards[0].id, "work:app");
        assert_eq!(
            cards[0].forge.as_ref().unwrap()["updated"],
            1788139608000_i64
        );
        assert_eq!(cards[1].forge.as_ref().unwrap()["updated"], 0);
        assert_eq!(cards[1].forge.as_ref().unwrap()["branch"], "main");
        assert!(cards[1].description.is_none());
        cards.push(Repo {
            id: "first".into(),
            remotes: Some(vec!["git@mirror.test:owner/app.git".into()]),
            ..Default::default()
        });
        cards.push(Repo {
            id: "second".into(),
            remotes: Some(vec!["git@forge.test:owner/app.git".into()]),
            link: Some("existing".into()),
            ..Default::default()
        });
        link_forge_clones(&mut cards, &[]);
        assert_eq!(cards[0].forge.as_ref().unwrap()["clonedAs"], "first");
        assert_eq!(cards[2].link, Some(cards[0].path.clone()));
        cards.remove(2);
        link_forge_clones(&mut cards, &[]);
        assert_eq!(cards[0].forge.as_ref().unwrap()["clonedAs"], "second");
        assert_eq!(cards[2].link.as_deref(), Some("existing"));
        cards.pop();
        link_forge_clones(&mut cards, &[]);
        assert!(cards.iter().all(|r| {
            !r.forge
                .as_ref()
                .unwrap()
                .as_object()
                .unwrap()
                .contains_key("clonedAs")
        }));
    }

    #[test]
    fn a_clone_named_by_an_ssh_alias_is_tied_by_gits_own_rewrite_rule() {
        let rules = parse_instead_of(
            "url.ssh://git@forge/.insteadof\nssh://git@10.0.0.7:2222/\0\
             url.ssh://git@wrong/.insteadof\nssh://git@10.0.0.7\0",
        );
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].base, "ssh://git@forge/");
        let source = Source {
            id: "work".into(),
            label: "Work".into(),
            place: SourcePlace::Forgejo {
                url: "https://forge.test".into(),
                token_file: None,
            },
            launch: false,
        };
        let card = |name: &str| {
            let mut row = api_row(name);
            row["ssh_url"] = json!(format!("ssh://git@10.0.0.7:2222/Owner/{name}.git"));
            row["description"] = json!(format!("{name} on the forge"));
            forge_repo(
                &source,
                parse_repo_page(&json!([row])).unwrap().pop().unwrap(),
            )
        };
        let clone = |id: &str, url: &str, description: Option<&str>| Repo {
            id: id.into(),
            remotes: Some(vec![url.into()]),
            description: description.map(Into::into),
            ..Default::default()
        };
        let mut cards = vec![
            card("app"),
            card("notes"),
            card("other"),
            clone("alias", "ssh://git@forge/owner/app.git", None),
            clone(
                "raw",
                "ssh://git@10.0.0.7:2222/owner/notes.git",
                Some("its own"),
            ),
            clone("elsewhere", "https://github.com/owner/other", None),
        ];
        link_forge_clones(&mut cards, &rules);
        assert_eq!(cards[0].forge.as_ref().unwrap()["clonedAs"], "alias");
        assert_eq!(cards[1].forge.as_ref().unwrap()["clonedAs"], "raw");
        assert!(cards[2].forge.as_ref().unwrap().get("clonedAs").is_none());
        assert_eq!(cards[3].link, Some(cards[0].path.clone()));
        assert_eq!(cards[3].description.as_deref(), Some("app on the forge"));
        assert_eq!(cards[4].description.as_deref(), Some("its own"));
        assert_eq!(cards[5].description, None);
        // without the rule nothing says the alias is the forge
        link_forge_clones(&mut cards, &[]);
        assert!(cards[0].forge.as_ref().unwrap().get("clonedAs").is_none());
    }

    #[tokio::test]
    async fn reads_the_rewrite_rules_git_has() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        for args in [
            vec!["init", "-q"],
            vec![
                "config",
                "url.ssh://git@canopy-test-alias/.insteadOf",
                "ssh://git@10.0.0.7:2222/",
            ],
        ] {
            assert_eq!(crate::exec::git(path, &args).await.code, 0);
        }
        assert!(read_instead_of(path).await.contains(&InsteadOf {
            base: "ssh://git@canopy-test-alias/".into(),
            prefix: "ssh://git@10.0.0.7:2222/".into(),
        }));
    }

    #[tokio::test]
    async fn pages_until_a_filtered_page_is_short_and_supplies_the_file_token() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("fixture.token");
        std::fs::write(&file, "\u{feff} fixture-token\n").unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let fetch: FetchFn = Arc::new({
            let calls = calls.clone();
            move |req| {
                let mut calls = calls.lock().unwrap();
                calls.push(req);
                let mut rows = vec![api_row("a"); PAGE];
                if calls.len() == 2 {
                    rows[0] = Value::Null;
                }
                assert!(calls.len() <= 2);
                Box::pin(async move {
                    Ok(HttpResponse {
                        status: 200,
                        headers: vec![],
                        body: json!(rows).to_string(),
                    })
                })
            }
        });
        let result = list_forge_repos("http://forge.test", file.to_str(), 17, &fetch)
            .await
            .unwrap();
        assert_eq!(result.len(), 99);
        let requests = calls.lock().unwrap();
        assert_eq!(requests[1].url, repos_url("http://forge.test", 2));
        assert_eq!(requests[0].timeout_ms, 17);
        assert!(
            requests[0]
                .headers
                .contains(&("authorization".into(), "token fixture-token".into()))
        );
    }

    #[tokio::test]
    async fn stops_an_endpoint_that_returns_a_full_page_forever() {
        let page = json!(vec![api_row("repo"); PAGE]).to_string();
        let fetch: FetchFn = Arc::new(move |req| {
            let page = page.clone();
            Box::pin(async move {
                assert!(req.url.contains("limit=50&page="));
                Ok(HttpResponse {
                    status: 200,
                    headers: vec![],
                    body: page,
                })
            })
        });
        let result = list_forge_repos("https://forge.test", None, 5, &fetch)
            .await
            .unwrap();
        assert_eq!(result.len(), 40 * 50);
    }

    #[tokio::test]
    async fn empty_or_missing_file_is_an_auth_error_before_fetch() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("token");
        let file = file.to_str().unwrap();
        assert_eq!(
            read_token(Some(file)).await,
            Err(ForgeError::Auth(format!(
                "cannot read the token file {file}"
            )))
        );
        std::fs::write(file, "  \n").unwrap();
        assert_eq!(
            read_token(Some(file)).await,
            Err(ForgeError::Auth(format!("the token file {file} is empty")))
        );
        assert!(parse_repo_page(&json!({"error":"down"})).is_err());
    }
}
