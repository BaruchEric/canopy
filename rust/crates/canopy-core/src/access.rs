//! GitHub push permissions and ownership of a repository's remotes (`src/core/access.ts`).
use crate::{
    exec::{ExecOptions, exec},
    meta::{Remote, list_remotes},
    pathx::js_trim,
    remote::{is_github, is_self_hosted, parse_remote},
    scan::is_seed_path,
    types::Repo,
};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::{Mutex, OnceCell};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PushAccess {
    Ok,
    Denied,
    Unknown,
}

#[derive(Default)]
enum Login {
    #[default]
    Unchecked,
    Unavailable,
    Known(String),
}

type Permission = Arc<OnceCell<Option<bool>>>;

/// One server's login and per-repository permission cache. An inconclusive
/// lookup is cached too. Unrelated repositories can resolve concurrently.
pub struct Access {
    gh: String,
    login: Mutex<Login>,
    permissions: Mutex<HashMap<String, Permission>>,
}
impl Default for Access {
    fn default() -> Self {
        Self::new("gh")
    }
}
impl Access {
    pub fn new(gh: &str) -> Self {
        Self {
            gh: gh.into(),
            login: Mutex::default(),
            permissions: Mutex::default(),
        }
    }

    async fn api(&self, path: &str, jq: &str) -> Option<String> {
        let r = exec(
            &[self.gh.as_str(), "api", path, "--jq", jq],
            &ExecOptions {
                timeout_ms: Some(15_000),
                ..Default::default()
            },
        )
        .await;
        let text = js_trim(&r.stdout);
        (r.code == 0 && !text.is_empty()).then(|| text.to_string())
    }

    pub async fn github_login(&self) -> Option<String> {
        let mut login = self.login.lock().await;
        if matches!(*login, Login::Unchecked) {
            *login = self
                .api("user", ".login")
                .await
                .map_or(Login::Unavailable, Login::Known);
        }
        match &*login {
            Login::Known(name) => Some(name.clone()),
            _ => None,
        }
    }

    /// The background activity pass retries a previously missing login. It
    /// leaves a server that has never needed GitHub alone.
    pub async fn retry_login(&self) -> bool {
        let mut login = self.login.lock().await;
        if matches!(*login, Login::Unavailable)
            && let Some(name) = self.api("user", ".login").await
        {
            self.permissions
                .lock()
                .await
                .retain(|_, v| v.get().is_none_or(Option::is_some));
            *login = Login::Known(name);
            return true;
        }
        false
    }

    async fn permission(&self, slug: &str) -> Option<bool> {
        let cell = self
            .permissions
            .lock()
            .await
            .entry(slug.to_owned())
            .or_default()
            .clone();
        *cell
            .get_or_init(|| async {
                match self
                    .api(&format!("repos/{slug}"), ".permissions.push")
                    .await
                    .as_deref()
                {
                    Some("true") => Some(true),
                    Some("false") => Some(false),
                    _ => None,
                }
            })
            .await
    }

    pub async fn access_from_urls(&self, urls: &[String]) -> PushAccess {
        let Some(login) = self.github_login().await else {
            return PushAccess::Unknown;
        };
        let mine = login.to_lowercase();
        let mut github = Vec::new();
        let mut unknown = urls.is_empty();
        for url in urls {
            match parse_remote(url).filter(|r| is_github(&r.host)) {
                Some(r) if r.owner.to_lowercase() == mine => return PushAccess::Ok,
                Some(r) => github.push(format!("{}/{}", r.owner, r.name)),
                None => unknown = true,
            }
        }
        for slug in github {
            match self.permission(&slug).await {
                Some(true) => return PushAccess::Ok,
                None => unknown = true,
                Some(false) => (),
            }
        }
        if unknown {
            PushAccess::Unknown
        } else {
            PushAccess::Denied
        }
    }

    pub async fn push_access(&self, repo_path: &str) -> PushAccess {
        let urls = list_remotes(repo_path)
            .await
            .into_iter()
            .map(|r| r.url)
            .collect::<Vec<_>>();
        self.access_from_urls(&urls).await
    }

    pub async fn own_remotes(&self, remotes: &[Remote]) -> Vec<String> {
        let mut names = Vec::new();
        for remote in remotes {
            if is_self_hosted(&remote.url)
                || self
                    .access_from_urls(std::slice::from_ref(&remote.url))
                    .await
                    == PushAccess::Ok
            {
                names.push(remote.name.clone());
            }
        }
        names
    }

    /// `ownRepo` in the server. Task definitions use this stricter test before
    /// accepting a repository's request to start a task automatically.
    pub async fn owns_repo(&self, root: &str, repo: &Repo) -> bool {
        let urls = repo.remotes.as_deref().unwrap_or_default();
        !is_seed_path(root, &repo.path)
            && !urls.is_empty()
            && self.access_from_urls(urls).await == PushAccess::Ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn owner_shortcut_and_memo_keep_remote_order_and_unknown_results() {
        let dir = tempfile::tempdir().unwrap();
        let gh = dir.path().join("gh");
        // Record exactly which fixture lookups happened, including misses.
        std::fs::write(&gh, "#!/bin/sh\nprintf '%s\\n' \"$2\" >> \"$0.calls\"\ncase \"$2\" in user) echo Me;; repos/team/app) echo true;; repos/other/app) echo false;; *) exit 1;; esac\n").unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o700)).unwrap();
        let access = Access::new(gh.to_str().unwrap());
        let mine = "git@github.com:me/app.git".to_owned();
        let requested = |owner: &str| format!("https://github.com/{owner}/app");
        let denied = requested("other");
        assert_eq!(
            access
                .access_from_urls(&[denied.clone(), mine.clone()])
                .await,
            PushAccess::Ok
        );
        assert_eq!(
            std::fs::read_to_string(gh.with_extension("calls")).unwrap(),
            "user\n"
        );
        assert_eq!(
            access.access_from_urls(std::slice::from_ref(&denied)).await,
            PushAccess::Denied
        );
        assert_eq!(
            access
                .access_from_urls(&[denied.clone(), "/local".into()])
                .await,
            PushAccess::Unknown
        );
        let org = requested("team");
        for _ in 0..2 {
            assert_eq!(
                access
                    .access_from_urls(&[requested("missing"), org.clone()])
                    .await,
                PushAccess::Ok
            );
        }
        let remotes = [
            ("upstream", denied),
            ("origin", mine),
            ("org", org),
            ("local", "/fixture".into()),
        ]
        .map(|(name, url)| Remote {
            name: name.into(),
            url,
        });
        assert_eq!(
            access.own_remotes(&remotes).await,
            ["origin", "org", "local"]
        );
        assert_eq!(
            std::fs::read_to_string(gh.with_extension("calls")).unwrap(),
            "user\nrepos/other/app\nrepos/missing/app\nrepos/team/app\n"
        );
    }
    #[tokio::test]
    async fn the_background_pass_recovers_a_missing_login_after_it_was_requested() {
        let root = tempfile::tempdir().unwrap();
        let gh = root.path().join("gh");
        std::fs::write(
            &gh,
            "#!/bin/sh\necho attempted >> \"$0.calls\"\ncat \"$0.login\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o700)).unwrap();
        let access = Access::new(gh.to_str().unwrap());
        access.retry_login().await;
        assert!(!gh.with_extension("calls").exists());
        let urls = ["https://github.com/test/app".into()];
        assert_eq!(access.access_from_urls(&urls).await, PushAccess::Unknown);
        std::fs::write(gh.with_extension("login"), "test\n").unwrap();
        assert_eq!(access.access_from_urls(&urls).await, PushAccess::Unknown);
        access.retry_login().await;
        assert_eq!(access.access_from_urls(&urls).await, PushAccess::Ok);
        access.retry_login().await;
        assert_eq!(
            std::fs::read_to_string(gh.with_extension("calls")).unwrap(),
            "attempted\nattempted\n"
        );
    }
}
