//! Actions on a repo (`src/core/actions.ts`, in part): `checkWhen`, whether
//! a repo is in the state a workflow's `when` asks for, which a schedule
//! rule's `only` filters read. The action specs are not ported.

use crate::types::Repo;

/// `checkWhen()`: Ok when the repo is in the state `when` names (dirty,
/// unpushed, dirty-or-unpushed or any), else why not. An unknown word is
/// any.
pub fn check_when(repo: &Repo, when: &str) -> Result<(), &'static str> {
    if repo.error.as_deref().is_some_and(|e| !e.is_empty()) {
        return Err("not a readable repo");
    }
    let st = repo.status.as_ref();
    let dirty = st.is_some_and(|s| !s.files.is_empty());
    let unpushed = st.is_none_or(|s| s.ahead > 0 || s.upstream.is_none());
    match when {
        "dirty" if !dirty => Err("nothing to commit"),
        "unpushed" if !unpushed => Err("nothing to push"),
        "dirty-or-unpushed" if !dirty && !unpushed => Err("nothing to commit or push"),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{RepoFile, RepoStatus};

    fn repo(files: usize, ahead: i64, upstream: Option<&str>) -> Repo {
        let files = (0..files)
            .map(|i| RepoFile {
                path: format!("f{i}"),
                orig: None,
                index: "M".into(),
                worktree: ".".into(),
                untracked: false,
                conflicted: false,
                mtime: None,
            })
            .collect();
        Repo {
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

    #[test]
    fn dirty_unpushed_either_any() {
        let clean = || repo(0, 0, Some("origin/main"));
        assert_eq!(check_when(&clean(), "dirty"), Err("nothing to commit"));
        assert_eq!(
            check_when(&repo(1, 0, Some("origin/main")), "dirty"),
            Ok(())
        );
        assert_eq!(check_when(&clean(), "unpushed"), Err("nothing to push"));
        assert_eq!(
            check_when(&repo(0, 2, Some("origin/main")), "unpushed"),
            Ok(())
        );
        assert_eq!(check_when(&repo(0, 0, None), "unpushed"), Ok(()));
        assert!(check_when(&clean(), "dirty-or-unpushed").is_err());
        assert!(check_when(&repo(0, 1, Some("origin/main")), "dirty-or-unpushed").is_ok());
        assert_eq!(check_when(&clean(), "any"), Ok(()));
        let broken = Repo {
            error: Some("nope".into()),
            ..clean()
        };
        assert!(check_when(&broken, "any").is_err());
    }
}
