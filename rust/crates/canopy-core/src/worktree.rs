//! Worktrees canopy makes (`src/core/worktree.ts`): a branch run's own
//! checkout, and the git the landing queue does with it. Every git call
//! goes through `exec::git_with`, so a remote path would reach its host,
//! though only local repos get branch runs.
//!
//! A run's worktree lives at `<configDir>/worktrees/<repo key>/<run id>`
//! on a branch `run/<work id>-<slug>`; the landing queue rebases it,
//! fast-forwards the main checkout to it, and removes both.
//!
//! A warm slot is `<configDir>/worktrees/<repo key>/warm-<n>`, detached,
//! with `setup` run, ready for the next branch run (`detachedTree` makes
//! one, `takeWarm` moves it onto a run's branch).
//!
//! Every function of the TypeScript module is here, with its tests.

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
    repo_key_with_name(path, &basename(path))
}

pub(crate) fn repo_key_with_name(path: &str, name: &str) -> String {
    let hash = Sha1::digest(path.as_bytes());
    let hex: String = hash.iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!("{}-{hex}", if name.is_empty() { "repo" } else { name })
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

/// The ref a kept tree's commits are counted against: its base while that
/// still names a commit, else the default branch. A feature branch is
/// deleted once it lands, and a tree cut from it would have nothing left to
/// be counted against. No default branch either, and the base comes back as
/// it is.
pub async fn counted_base(repo: &str, base: &str) -> String {
    if base.is_empty() || rev_of(repo, base).await.is_some() {
        return base.to_string();
    }
    default_branch(repo)
        .await
        .unwrap_or_else(|| base.to_string())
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

/// `detachedTree()`: a detached worktree at `head`, or an existing one
/// moved there: a warm slot, and the launcher's pull request builds. The
/// lines it ran, for a job's log. `assert_owner` fences every mutation.
pub async fn detached_tree(
    repo: &str,
    dir: &str,
    head: &str,
    assert_owner: Option<AssertOwner<'_>>,
) -> Result<Vec<String>, String> {
    let check = || assert_owner.map_or(Ok(()), |f| f());
    let short: String = head.chars().take(10).collect();
    if Path::new(&join(dir, ".git")).exists() {
        check()?;
        let co = git(dir, &["checkout", "--detach", head], 30_000).await;
        if co.code != 0 {
            let e = co.stderr.trim();
            return Err(if e.is_empty() {
                "checkout failed".into()
            } else {
                e.into()
            });
        }
        return Ok(vec![format!(
            "$ git checkout --detach {short} (in the worktree)"
        )]);
    }
    check()?;
    rm_rf(dir).await;
    check()?;
    tokio::fs::create_dir_all(dirname(dir))
        .await
        .map_err(|e| e.to_string())?;
    check()?;
    git(repo, &["worktree", "prune"], 30_000).await;
    check()?;
    let wt = git(repo, &["worktree", "add", "--detach", dir, head], 120_000).await;
    if wt.code != 0 {
        let e = wt.stderr.trim();
        return Err(if e.is_empty() {
            "worktree add failed".into()
        } else {
            e.into()
        });
    }
    Ok(vec![format!("$ git worktree add --detach {dir} {short}")])
}

/// `takeWarm()`: a detached warm tree moved to a run's path, then the run's
/// new branch made at `base`. `-b` refuses an existing ref rather than
/// resetting it. A failed ownership check after the move leaves a detached
/// destination.
pub async fn take_warm(
    repo: &str,
    from: &str,
    to: &str,
    branch: &str,
    base: &str,
    assert_owner: Option<AssertOwner<'_>>,
) -> Result<(), String> {
    let check = || assert_owner.map_or(Ok(()), |f| f());
    if Path::new(to).exists() {
        return Err(format!("worktree destination already exists: {to}"));
    }
    check()?;
    let moved = git(repo, &["worktree", "move", from, to], 60_000).await;
    if moved.code != 0 {
        return Err(why(&moved, "git worktree move"));
    }
    check()?;
    let checked = git(to, &["checkout", "-q", "-b", branch, base], 120_000).await;
    if checked.code != 0 {
        return Err(why(&checked, "git checkout"));
    }
    Ok(())
}

/// `treeSize()`: a folder's size in bytes, or 0 when `du` cannot read it.
pub async fn tree_size(dir: &str) -> f64 {
    let r = crate::exec::exec(&["du", "-sk", dir], &crate::exec::ExecOptions::default()).await;
    if r.code != 0 {
        return 0.0;
    }
    let first = r.stdout.split_whitespace().next().unwrap_or("");
    let kb = crate::js::number_of(first);
    let bytes = kb * 1024.0;
    let safe = |n: f64| n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0;
    if safe(kb) && kb >= 0.0 && safe(bytes) {
        bytes
    } else {
        0.0
    }
}

/// `listWarmTreeDirs()`: a repo's warm slot folders on disk, in slot name
/// order.
pub fn list_warm_tree_dirs(repo_path: &str, root: &str) -> Vec<String> {
    let repo_dir = join(root, &repo_key(repo_path));
    let Some(names) = names_in(&repo_dir) else {
        return vec![];
    };
    let mut dirs: Vec<String> = names
        .into_iter()
        .filter(|n| is_warm_name(n))
        .map(|n| join(&repo_dir, &n))
        .filter(|d| std::fs::metadata(d).is_ok_and(|m| m.is_dir()))
        .collect();
    dirs.sort_by(|a, b| js_cmp(a, b));
    dirs
}

/// `PushResult`
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Push {
    Ok,
    Rejected(String),
}

/// `pushBranch()`: a run's branch pushed to `remote` under its own name,
/// never with force: a remote branch someone else moved refuses it.
pub async fn push_branch(dir: &str, remote: &str, branch: &str) -> Push {
    let spec = format!("refs/heads/{branch}:refs/heads/{branch}");
    let r = git(dir, &["push", "--porcelain", remote, &spec], 120_000).await;
    if r.code == 0 {
        Push::Ok
    } else {
        Push::Rejected(why(&r, "git push"))
    }
}

/// `pushBranchLease()`: a branch rebased in its own worktree pushed with
/// force, but only while the remote branch is still at `expect`. A push
/// from anyone else since, or a branch that is gone, refuses it, in git's
/// own words for the ref.
pub async fn push_branch_lease(dir: &str, remote: &str, branch: &str, expect: &str) -> Push {
    let reference = format!("refs/heads/{branch}");
    let lease = format!("--force-with-lease={reference}:{expect}");
    let spec = format!("{reference}:{reference}");
    let r = git(
        dir,
        &["push", "--porcelain", &lease, remote, &spec],
        120_000,
    )
    .await;
    if r.code == 0 {
        return Push::Ok;
    }
    // with --porcelain the ref's own line is on stdout:
    // "!\t<from>:<to>\t[rejected] (stale info)"
    let reason = r
        .stdout
        .split('\n')
        .find(|l| l.starts_with('!'))
        .and_then(|l| l.split('\t').nth(2));
    Push::Rejected(match reason {
        Some(x) => format!("git push: {x}"),
        None => why(&r, "git push"),
    })
}

/// `pushRemote()`: the remote a run's branch is pushed to: the one
/// `target`'s upstream names, else `origin`, else the only remote; None
/// when there is none.
pub async fn push_remote(repo: &str, target: &str) -> Option<String> {
    let key = format!("branch.{target}.remote");
    let up = git(repo, &["config", "--get", &key], 30_000).await;
    let named = out(&up);
    let listed = git(repo, &["remote"], 30_000).await;
    let list: Vec<&str> = listed
        .stdout
        .split('\n')
        .filter(|l| !l.is_empty())
        .collect();
    if !named.is_empty() && list.contains(&named.as_str()) {
        return Some(named);
    }
    if list.contains(&"origin") {
        return Some("origin".into());
    }
    (list.len() == 1).then(|| list[0].to_string())
}

/// A landed issue mentions the remote when its target still lacks the
/// landed revision. An unreachable remote gives no evidence either way.
pub async fn landed_missing_from(repo: &str, target: &str, head: &str) -> Option<String> {
    let remote = push_remote(repo, target).await?;
    if git(repo, &["fetch", "--quiet", "--", &remote, target], 60_000)
        .await
        .code
        != 0
    {
        return None;
    }
    let check = git(
        repo,
        &["merge-base", "--is-ancestor", "--", head, "FETCH_HEAD"],
        30_000,
    )
    .await;
    (check.code != 0).then_some(remote)
}

/// `showAtHead()`: a file's text as HEAD holds it, not as the folder does;
/// None when HEAD has no such file.
pub async fn show_at_head(repo: &str, path: &str) -> Option<String> {
    let spec = format!("HEAD:{path}");
    let r = git(repo, &["show", &spec], 30_000).await;
    (r.code == 0).then_some(r.stdout)
}

/// `subjectsSince()`: the subjects of the commits `dir`'s HEAD has that
/// `base` has not, oldest first.
pub async fn subjects_since(dir: &str, base: &str) -> Vec<String> {
    let range = format!("{base}..HEAD");
    let r = git(dir, &["log", "--reverse", "--format=%s", &range], 30_000).await;
    if r.code != 0 {
        return vec![];
    }
    r.stdout
        .split('\n')
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// `rewrittenUnder()`: the commits under the branch's own that it took from
/// `base` and the base has since rewritten (an amend or a rebase on main
/// after the tree's last sync). `from` is where the branch's own work
/// starts, for `rebase --onto <base> <from>`. None when there is nothing to
/// drop, or when one of those commits has no twin on the base (the same
/// subject, author and author time).
pub async fn rewritten_under(dir: &str, base: &str) -> Option<(String, usize)> {
    use crate::stalecopy::{COMMIT_FORMAT, parse_commits, subject_of};
    let (a, b) = (
        ["merge-base", base, "HEAD"],
        ["merge-base", "--fork-point", base, "HEAD"],
    );
    let (mb, fp) = tokio::join!(git(dir, &a, 30_000), git(dir, &b, 30_000));
    let (merge, fork) = (out(&mb), out(&fp));
    if mb.code != 0 || fp.code != 0 || merge.is_empty() || fork.is_empty() || fork == merge {
        return None;
    }
    if git(dir, &["merge-base", "--is-ancestor", &merge, &fork], 30_000)
        .await
        .code
        != 0
    {
        return None;
    }
    let format = format!("--format={COMMIT_FORMAT}");
    let since = |to: String| {
        let (merge, format) = (merge.clone(), format.clone());
        async move {
            let range = format!("{merge}..{to}");
            git(
                dir,
                &["log", "--no-show-signature", &format, &range],
                30_000,
            )
            .await
        }
    };
    let (held, now) = tokio::join!(since(fork.clone()), since(base.to_string()));
    if held.code != 0 || now.code != 0 {
        return None;
    }
    let old = parse_commits(&held.stdout);
    let theirs = parse_commits(&now.stdout);
    let twin = |c: &crate::stalecopy::CommitFacts| {
        theirs
            .iter()
            .any(|t| t.at == c.at && t.email == c.email && subject_of(t) == subject_of(c))
    };
    if old.is_empty() || !old.iter().all(twin) {
        return None;
    }
    Some((fork, old.len()))
}

#[cfg(test)]
pub(crate) mod tests;
