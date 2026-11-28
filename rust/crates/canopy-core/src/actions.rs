//! The parts of `src/core/actions.ts` the flow engine reads: whether a
//! workflow's precondition holds on a repo (`checkWhen`, which a fleet
//! passes each repo through) and what a start refused for a busy checkout
//! says (`busyWith`); the trigger engine's schedule `only` filter reads
//! `checkWhen` too. The actions themselves, the prompts and the tool
//! words are not ported yet.

use crate::types::Repo;

/// `checkWhen()`: Ok when the repo meets the workflow's `when`, else why
/// not. A repo that could not be read never does.
pub fn check_when(repo: &Repo, when: &str) -> Result<(), String> {
    // `if (repo.error)`: an empty error is no error
    if repo.error.as_deref().is_some_and(|e| !e.is_empty()) {
        return Err("not a readable repo".into());
    }
    let st = repo.status.as_ref();
    let dirty = st.map_or(0, |s| s.files.len()) > 0;
    let unpushed = st.map_or(0, |s| s.ahead) > 0
        || st
            .and_then(|s| s.upstream.as_deref())
            .is_none_or(str::is_empty);
    let why = match when {
        "dirty" if !dirty => "nothing to commit",
        "unpushed" if !unpushed => "nothing to push",
        "dirty-or-unpushed" if !dirty && !unpushed => "nothing to commit or push",
        _ => return Ok(()),
    };
    Err(why.into())
}

/// `busyWith()`: what a start refused for a run at work in the checkout says.
pub fn busy_with(name: &str, verb: &str) -> String {
    format!("{name} already has a run going ({verb})")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{RepoFile, RepoStatus};

    fn repo(files: Vec<RepoFile>, ahead: i64, upstream: Option<&str>) -> Repo {
        Repo {
            id: "r".into(),
            name: "r".into(),
            path: "/tmp/r".into(),
            status: Some(RepoStatus {
                branch: "main".into(),
                upstream: upstream.map(String::from),
                ahead,
                behind: 0,
                files,
                last_commit: None,
                user: None,
                tip: None,
                elsewhere: None,
                lines: None,
            }),
            ..Repo::default()
        }
    }

    fn file() -> RepoFile {
        RepoFile {
            path: "a".into(),
            orig: None,
            index: "M".into(),
            worktree: ".".into(),
            untracked: false,
            conflicted: false,
            mtime: None,
        }
    }

    /// checkWhen: "dirty, unpushed, either, any"
    #[test]
    fn dirty_unpushed_either_any() {
        let clean = || repo(vec![], 0, Some("origin/main"));
        assert_eq!(
            check_when(&clean(), "dirty"),
            Err("nothing to commit".into())
        );
        assert_eq!(
            check_when(&repo(vec![file()], 0, Some("origin/main")), "dirty"),
            Ok(())
        );
        assert_eq!(
            check_when(&clean(), "unpushed"),
            Err("nothing to push".into())
        );
        assert_eq!(
            check_when(&repo(vec![], 2, Some("origin/main")), "unpushed"),
            Ok(())
        );
        assert_eq!(check_when(&repo(vec![], 0, None), "unpushed"), Ok(()));
        assert!(check_when(&clean(), "dirty-or-unpushed").is_err());
        assert!(check_when(&repo(vec![], 1, Some("origin/main")), "dirty-or-unpushed").is_ok());
        assert_eq!(check_when(&clean(), "any"), Ok(()));
        let broken = Repo {
            error: Some("nope".into()),
            ..clean()
        };
        assert!(check_when(&broken, "any").is_err());
    }

    #[test]
    fn the_busy_message_names_the_runs_kind_without_an_article_that_depends_on_it() {
        assert_eq!(
            busy_with("beta", "ask"),
            "beta already has a run going (ask)"
        );
        assert_eq!(
            busy_with("beta", "plan"),
            "beta already has a run going (plan)"
        );
        assert_eq!(
            busy_with("beta", "update · gate"),
            "beta already has a run going (update · gate)"
        );
    }
}
