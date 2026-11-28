//! Worktrees canopy makes (`src/core/worktree.ts`): a branch run's own
//! checkout, and the git the landing queue does with it. Every git call
//! goes through `exec::git_with`, so a remote path would reach its host,
//! though only local repos get branch runs.
//!
//! A run's worktree lives at `<configDir>/worktrees/<repo key>/<run id>`
//! on a branch `run/<work id>-<slug>`; the landing queue rebases it,
//! fast-forwards the main checkout to it, and removes both.
//!
//! Ported: `repoKey`, `runTreeDir`, `defaultBranch`, `currentBranch`,
//! `revOf`, `addRunTree`, `midRebase`, `removeRunTree`, `listRunTreeDirs`,
//! `treeRepo`, `repoAtPath`, `aheadOf`, `dirtyFiles`, `treeState`,
//! `rebaseOnto`, `overwrittenFiles` and `ffMain`. The warm slots, the
//! pull request builds, the pushes and `rewrittenUnder` wait for the
//! modules that call them.

use crate::exec::{ExecResult, GitTimeout, git_with};
use crate::pathx::{basename, dirname, join, js_cmp, resolve, resolve_from};
use crate::types::Repo;
use crate::warm::is_warm_name;
use sha1::{Digest, Sha1};
use std::path::Path;

/// Runs before each mutation when a caller can lose ownership; an error
/// stops the work where it stands.
pub type AssertOwner<'a> = &'a (dyn Fn() -> Result<(), String> + Send + Sync);

/// `worktreesRoot()` under a config dir.
pub fn worktrees_root(config_dir: &str) -> String {
    join(config_dir, "worktrees")
}

/// `repoKey()`: a repo's folder name under the worktrees root and the
/// landing records, its basename and the first eight hex digits of its
/// path's sha1.
pub fn repo_key(path: &str) -> String {
    let hash = Sha1::digest(path.as_bytes());
    let hex: String = hash.iter().take(4).map(|b| format!("{b:02x}")).collect();
    let b = basename(path);
    format!("{}-{hex}", if b.is_empty() { "repo" } else { &b })
}

/// `runTreeDir()`
pub fn run_tree_dir(repo_path: &str, run_id: &str, root: &str) -> String {
    join(&join(root, &repo_key(repo_path)), run_id)
}

async fn git(dir: &str, args: &[&str], ms: u64) -> ExecResult {
    git_with(dir, args, GitTimeout::from(ms), &[]).await
}

fn out(r: &ExecResult) -> String {
    r.stdout.trim().to_string()
}

/// `why()`: git's last line of complaint, else "<what> exited <code>".
pub fn why(r: &ExecResult, what: &str) -> String {
    let text = if r.stderr.trim().is_empty() {
        r.stdout.trim()
    } else {
        r.stderr.trim()
    };
    text.split('\n')
        .rfind(|l| !l.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{what} exited {}", r.code))
}

/// `defaultBranch()`: what `origin/HEAD` names, else `main`, else
/// `master`; None when none exists.
pub async fn default_branch(repo: &str) -> Option<String> {
    let sym = git(
        repo,
        &["symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD"],
        30_000,
    )
    .await;
    if sym.code == 0 {
        let o = out(&sym);
        let name = o.strip_prefix("origin/").unwrap_or(&o);
        if !name.is_empty() {
            let r = format!("refs/heads/{name}");
            if git(repo, &["rev-parse", "-q", "--verify", &r], 30_000)
                .await
                .code
                == 0
            {
                return Some(name.to_string());
            }
        }
    }
    for name in ["main", "master"] {
        let r = format!("refs/heads/{name}");
        if git(repo, &["rev-parse", "-q", "--verify", &r], 30_000)
            .await
            .code
            == 0
        {
            return Some(name.to_string());
        }
    }
    None
}

/// `currentBranch()`: the branch a checkout is on, or None when detached.
pub async fn current_branch(path: &str) -> Option<String> {
    let r = git(path, &["symbolic-ref", "-q", "--short", "HEAD"], 30_000).await;
    let o = out(&r);
    (r.code == 0 && !o.is_empty()).then_some(o)
}

/// `revOf()`: a ref's commit, or None.
pub async fn rev_of(path: &str, reference: &str) -> Option<String> {
    let spec = format!("{reference}^{{commit}}");
    let r = git(path, &["rev-parse", "-q", "--verify", &spec], 30_000).await;
    let o = out(&r);
    (r.code == 0 && !o.is_empty()).then_some(o)
}

/// `addRunTree()`: a run's worktree on a new branch from `base`.
pub async fn add_run_tree(repo: &str, dir: &str, branch: &str, base: &str) -> Result<(), String> {
    git(repo, &["worktree", "prune"], 30_000).await;
    tokio::fs::create_dir_all(dirname(dir))
        .await
        .map_err(|e| e.to_string())?;
    let r = git(repo, &["worktree", "add", "-b", branch, dir, base], 120_000).await;
    if r.code != 0 {
        return Err(why(&r, "git worktree add"));
    }
    Ok(())
}

/// `midRebase()`: whether git has a rebase-merge or rebase-apply state in
/// this checkout.
pub async fn mid_rebase(dir: &str) -> bool {
    for state in ["rebase-merge", "rebase-apply"] {
        let r = git(dir, &["rev-parse", "--git-path", state], 30_000).await;
        let path = out(&r);
        if r.code == 0 && !path.is_empty() && Path::new(&resolve_from(dir, &path)).exists() {
            return true;
        }
    }
    false
}

/// `rm(dir, { recursive: true, force: true })`
async fn rm_rf(dir: &str) {
    let _ = match tokio::fs::symlink_metadata(dir).await {
        Ok(m) if m.is_dir() => tokio::fs::remove_dir_all(dir).await,
        Ok(_) => tokio::fs::remove_file(dir).await,
        Err(_) => Ok(()),
    };
}

/// `removeRunTree()`: a worktree and, when named, its branch. A folder git
/// no longer knows as a worktree is removed from disk all the same.
/// `assert_owner` runs before each mutation, the fallback removal included.
pub async fn remove_run_tree(
    repo: &str,
    dir: &str,
    branch: Option<&str>,
    assert_owner: Option<AssertOwner<'_>>,
) -> Result<(), String> {
    let check = || assert_owner.map_or(Ok(()), |f| f());
    check()?;
    let r = git(repo, &["worktree", "remove", "--force", dir], 60_000).await;
    if r.code != 0 {
        check()?;
        rm_rf(dir).await;
    }
    check()?;
    git(repo, &["worktree", "prune"], 30_000).await;
    if let Some(b) = branch.filter(|b| !b.is_empty()) {
        check()?;
        git(repo, &["branch", "-D", b], 30_000).await;
    }
    Ok(())
}

fn names_in(dir: &str) -> Option<Vec<String>> {
    let rd = std::fs::read_dir(dir).ok()?;
    Some(
        rd.flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect(),
    )
}

/// `listRunTreeDirs()`: every run worktree folder on disk,
/// `<root>/<repo key>/<run id>`, in JavaScript's sort order. Warm slots
/// are the pool's and are left out.
pub fn list_run_tree_dirs(root: &str) -> Vec<String> {
    let mut dirs = vec![];
    let Some(keys) = names_in(root) else {
        return dirs;
    };
    for k in keys {
        let Some(ids) = names_in(&join(root, &k)) else {
            continue;
        };
        for id in ids {
            if is_warm_name(&id) {
                continue;
            }
            let d = join(&join(root, &k), &id);
            if std::fs::metadata(&d).is_ok_and(|m| m.is_dir()) {
                dirs.push(d);
            }
        }
    }
    dirs.sort_by(|a, b| js_cmp(a, b));
    dirs
}

/// `treeRepo()`: the main checkout a linked worktree belongs to, from its
/// common git dir; None when the folder is not a worktree any more.
pub async fn tree_repo(dir: &str) -> Option<String> {
    let r = git(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        30_000,
    )
    .await;
    if r.code != 0 {
        return None;
    }
    let common = out(&r);
    (basename(&common) == ".git").then(|| dirname(&resolve(&common)))
}

/// `repoAtPath()`: the repo whose path is `path`, or whose real path is.
pub fn repo_at_path<'a>(repos: &'a [Repo], path: &str) -> Option<&'a Repo> {
    let real = |p: &str| {
        std::fs::canonicalize(p)
            .map(|x| x.to_string_lossy().into_owned())
            .unwrap_or_else(|_| p.to_string())
    };
    repos.iter().find(|r| r.path == path).or_else(|| {
        repos
            .iter()
            .find(|r| r.path.starts_with('/') && real(&r.path) == path)
    })
}

/// `aheadOf()`: how many commits `dir`'s HEAD has that `base` has not.
pub async fn ahead_of(dir: &str, base: &str) -> u64 {
    let range = format!("{base}..HEAD");
    let r = git(dir, &["rev-list", "--count", &range], 30_000).await;
    if r.code != 0 {
        return 0;
    }
    let n = crate::js::number_of(&out(&r));
    if n.is_finite() && n > 0.0 {
        n as u64
    } else {
        0
    }
}

/// `dirtyFiles()`: the files `status` lists, untracked ones included.
pub async fn dirty_files(dir: &str) -> Result<Vec<String>, String> {
    let r = git(dir, &["status", "--porcelain=v1", "-uall"], 30_000).await;
    if r.code != 0 {
        return Err(why(&r, "git status"));
    }
    Ok(r.stdout
        .split('\n')
        .filter(|l| !l.is_empty())
        .map(|l| l.get(3..).unwrap_or("").to_string())
        .collect())
}

/// What a branch run's worktree holds once it settles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeState {
    Ready,
    Uncommitted,
    Nothing,
}

/// `treeState()`
pub async fn tree_state(dir: &str, base: &str) -> TreeState {
    if !Path::new(dir).exists() {
        return TreeState::Nothing;
    }
    let dirty = dirty_files(dir).await.unwrap_or_else(|_| vec!["?".into()]);
    if !dirty.is_empty() {
        return TreeState::Uncommitted;
    }
    if ahead_of(dir, base).await > 0 {
        TreeState::Ready
    } else {
        TreeState::Nothing
    }
}

/// `RebaseResult`
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rebase {
    Ok,
    Conflict(Vec<String>),
    Error(String),
}

/// `rebaseOnto()`: the worktree's branch rebased onto `onto`, or with
/// `from` only the commits after it. A conflict is aborted, and the files
/// git stopped on are named. A rebase a crash left half done is aborted
/// first.
pub async fn rebase_onto(dir: &str, onto: &str, from: Option<&str>) -> Rebase {
    if mid_rebase(dir).await {
        git(dir, &["rebase", "--abort"], 30_000).await;
    }
    let args: Vec<&str> = match from {
        Some(f) => vec!["rebase", "--onto", onto, f],
        None => vec!["rebase", onto],
    };
    let r = git_with(
        dir,
        &args,
        GitTimeout::from(120_000),
        &[("GIT_EDITOR", "true")],
    )
    .await;
    if r.code == 0 {
        return Rebase::Ok;
    }
    let u = git(dir, &["diff", "--name-only", "--diff-filter=U"], 30_000).await;
    let files: Vec<String> = u
        .stdout
        .split('\n')
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    git(dir, &["rebase", "--abort"], 30_000).await;
    if !files.is_empty() {
        return Rebase::Conflict(files);
    }
    Rebase::Error(why(&r, "git rebase"))
}

/// `overwrittenFiles()`: the files after git's "would be overwritten" line,
/// one tab-indented path per line, up to the advice that follows them.
pub fn overwritten_files(stderr: &str) -> Vec<String> {
    let mut files = vec![];
    let mut on = false;
    for line in stderr.split('\n') {
        if line.contains("would be overwritten by merge") {
            on = true;
            continue;
        }
        if on {
            // `/^\s+\S/`
            let rest = line.trim_start_matches(crate::pathx::js_ws);
            if rest.len() < line.len() && !rest.is_empty() {
                files.push(crate::pathx::js_trim(line).to_string());
            } else if !files.is_empty() {
                on = false;
            }
        }
    }
    files
}

/// `FastForwardResult`
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FastForward {
    Ok,
    Busy(Vec<String>),
    Moved,
    Error(String),
}

/// `ffMain()`: the main checkout fast-forwarded to `branch`. Git refuses
/// when the checkout's own changes touch the same files (`Busy`), and when
/// the branch does not contain the checkout's HEAD (`Moved`).
pub async fn ff_main(repo: &str, branch: &str) -> FastForward {
    let r = git(repo, &["merge", "--ff-only", "--no-edit", branch], 120_000).await;
    if r.code == 0 {
        return FastForward::Ok;
    }
    let text = format!("{}{}", r.stderr, r.stdout);
    let busy = overwritten_files(&text);
    if !busy.is_empty() {
        return FastForward::Busy(busy);
    }
    if text
        .to_ascii_lowercase()
        .contains("not possible to fast-forward")
    {
        return FastForward::Moved;
    }
    FastForward::Error(why(&r, "git merge --ff-only"))
}

#[cfg(test)]
pub(crate) mod tests;
