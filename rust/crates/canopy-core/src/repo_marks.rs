//! Path-based repository flags from core/archive.ts and core/favorite.ts.
use crate::{store::with_config_at, types::Repo};
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Clone, Copy)]
pub enum Mark {
    Archived,
    Favorite,
    Harness,
}

impl Mark {
    pub fn field(self) -> &'static str {
        match self {
            Self::Archived => "archived",
            Self::Favorite => "favorite",
            Self::Harness => "harness",
        }
    }

    pub fn config_key(self) -> &'static str {
        match self {
            Self::Favorite => "favorites",
            _ => self.field(),
        }
    }

    /// A positive local archive wins over GitHub's archive. Removing the
    /// local mark reveals the current GitHub state again.
    pub fn apply(self, repo: &mut Repo, on: bool) {
        match self {
            Self::Archived => {
                let archived = if on {
                    Some("canopy")
                } else if repo.pulls.as_ref().is_some_and(|p| p["archived"] == true) {
                    Some("github")
                } else {
                    None
                };
                if repo.archived.as_deref() != archived {
                    repo.archived = archived.map(String::from);
                }
            }
            Self::Favorite => repo.favorite = on.then_some(true),
            Self::Harness => repo.harness = on.then_some(true),
        }
    }

    pub fn link(self, repos: &mut [Repo], paths: &[String]) {
        let paths: HashSet<&str> = paths.iter().map(String::as_str).collect();
        for repo in repos {
            self.apply(repo, paths.contains(repo.path.as_str()));
        }
    }

    pub fn save(self, dir: &str, path: &str, on: bool) -> Result<Vec<String>, String> {
        with_config_at(dir, |cfg| {
            let key = self.config_key();
            let mut paths: Vec<String> = cfg[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|p| *p != path)
                .map(str::to_string)
                .collect();
            if on {
                paths.push(path.into());
            }
            cfg[key] = json!(paths);
            Ok(paths)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(name: &str) -> Repo {
        serde_json::from_value(json!({"id":name,"name":name,"path":format!("/dev/{name}"),"group":"","source":"root","status":null})).unwrap()
    }

    #[test]
    fn links_and_clears_marks_without_changing_sibling_fields() {
        for mark in [Mark::Archived, Mark::Favorite, Mark::Harness] {
            let mut repos = vec![repo("a"), repo("b"), repo("c")];
            mark.apply(&mut repos[1], true);
            mark.link(&mut repos, &["/dev/a".into()]);
            let stable = repos.clone();
            mark.link(&mut repos, &["/dev/a".into()]);
            assert_eq!(repos, stable);
            let out = json!(repos);
            assert!(out[0].get(mark.field()).is_some());
            assert!(out[1].get(mark.field()).is_none());
            assert_eq!(repos[2], repo("c"));
        }
        let mut r = repo("a");
        r.favorite = Some(true);
        Mark::Harness.apply(&mut r, false);
        assert_eq!(r.favorite, Some(true));
        r.pulls = Some(json!({"open":0,"archived":true}));
        for (on, who) in [(false, "github"), (true, "canopy"), (false, "github")] {
            Mark::Archived.apply(&mut r, on);
            assert_eq!(r.archived.as_deref(), Some(who));
        }
    }

    #[test]
    fn marks_persist_each_path_once_and_allow_a_remote_path() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_str().unwrap();
        for mark in [Mark::Archived, Mark::Favorite, Mark::Harness] {
            mark.save(dir, "/a", true).unwrap();
            mark.save(dir, "ssh://mini/dev/b", true).unwrap();
            assert_eq!(
                mark.save(dir, "/a", true).unwrap(),
                ["ssh://mini/dev/b", "/a"]
            );
            mark.save(dir, "/a", false).unwrap();
            let cfg = crate::store::load_config_at(dir).unwrap();
            assert_eq!(cfg[mark.config_key()], json!(["ssh://mini/dev/b"]));
        }
    }
}
