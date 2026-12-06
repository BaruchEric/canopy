//! Worktrees kept by hand (FR-051, `src/core/branchtrees.ts`): the record a
//! repo's trees folder holds (`parseTreesRecord`), the folders beside it
//! (`listTreeDirs`) and where a tree stands against its base
//! (`treeStatus`), which is what `GET /api/trees` lists. Making, preparing,
//! merging, syncing and removing trees, slugs and ports stay in the
//! TypeScript.

use crate::exec::{GitTimeout, git, git_with};
use crate::git::{count_status_entries, parse_worktree_list};
use crate::js::num as js_num;
use crate::jsjson::{self, Unheld};
use crate::pathx::{join, js_cmp, js_trim};
use crate::worktree::{
    FastForward, Rebase, dirty_files, ff_main, mid_rebase, rebase_onto, rev_of, rewritten_under,
    subjects_since, why,
};
use serde_json::{Map, Value, json};

/// the record's file name in a repo's trees folder
pub const TREES_RECORD: &str = "trees.json";
/// the ports a tree's shells get when `CANOPY_TREE_PORTS` is unset
pub const TREE_PORTS_DEFAULT: &str = "7900-7949";

/// Maximum length of the folder derived from a branch name.
pub const SLUG_MAX: usize = 48;

pub fn tree_slug(branch: &str) -> String {
    let mut name = String::new();
    let mut dash = false;
    for c in branch.to_lowercase().chars() {
        let valid = c.is_ascii_alphanumeric() || matches!(c, '.' | '_');
        if name.is_empty() && (!valid || c == '.') {
            continue;
        }
        if valid {
            name.push(c);
            dash = false;
        } else if !dash {
            name.push('-');
            dash = true;
        }
        if name.len() == SLUG_MAX {
            break;
        }
    }
    let name = name.trim_end_matches(['-', '.']);
    if name == TREES_RECORD || name.contains("..") {
        String::new()
    } else {
        name.into()
    }
}

pub fn branch_hash(key: &str) -> u32 {
    key.bytes().fold(0x811c9dc5u32, |h, byte| {
        (h ^ u32::from(byte)).wrapping_mul(0x01000193)
    })
}

/// Pick free, distinct ports in branch-hash order as a single reservation.
pub fn tree_ports_for(
    key: &str,
    count: usize,
    ports: &[u16],
    taken: &std::collections::HashSet<u16>,
) -> Option<Vec<u16>> {
    if count == 0 {
        return Some(Vec::new());
    }
    if count > ports.len() {
        return None;
    }
    let start = branch_hash(key) as usize % ports.len();
    let mut seen = taken.clone();
    let free: Vec<_> = ports[start..]
        .iter()
        .chain(&ports[..start])
        .copied()
        .filter(|port| seen.insert(*port))
        .take(count)
        .collect();
    (free.len() == count).then_some(free)
}

const STATES: [&str; 4] = ["preparing", "ready", "failed", "merging"];

/// One tree as the record keeps it: the fields the server reads, and the
/// entry as `parseTreesRecord` builds it, in its key order.
#[derive(Debug, Clone, PartialEq)]
pub struct TreeRecord {
    pub slug: String,
    pub branch: String,
    pub base: String,
    pub state: String,
    pub sync: bool,
    pub synced_to: Option<String>,
    pub json: Value,
}

/// `parseTreesRecord()`: entries that lack a slug or a branch are dropped
/// rather than failing the file; junk reads as no trees.
pub fn parse_trees_record(text: &str) -> Result<Vec<TreeRecord>, Unheld> {
    let Some(raw) = jsjson::parse(text)? else {
        return Ok(vec![]);
    };
    let Some(list) = raw.get("trees").and_then(Value::as_array) else {
        return Ok(vec![]);
    };
    let mut out = vec![];
    for t in list {
        let (Some(slug), Some(branch)) = (
            t.get("slug").and_then(Value::as_str),
            t.get("branch").and_then(Value::as_str),
        ) else {
            continue;
        };
        let str_of = |k: &str| t.get(k).and_then(Value::as_str);
        let state = str_of("state")
            .filter(|s| STATES.contains(s))
            .unwrap_or("ready");
        let base = str_of("base").unwrap_or("");
        let port = t
            .get("port")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && n.fract() == 0.0)
            .map_or(Value::Null, js_num);
        let made_at = t.get("madeAt").and_then(Value::as_f64).unwrap_or(0.0);
        let sync = t.get("sync") != Some(&Value::Bool(false));
        let synced_to = str_of("syncedTo").filter(|s| !s.is_empty());
        let mut o = Map::new();
        o.insert("slug".into(), json!(slug));
        o.insert("branch".into(), json!(branch));
        o.insert("base".into(), json!(base));
        o.insert("port".into(), port);
        o.insert("madeAt".into(), js_num(made_at));
        o.insert(
            "caches".into(),
            json!(t.get("caches") != Some(&Value::Bool(false))),
        );
        o.insert("state".into(), json!(state));
        if let Some(why) = str_of("why").filter(|_| state == "failed") {
            o.insert("why".into(), json!(why));
        }
        if let Some(stopped) = str_of("stopped").filter(|s| !s.is_empty()) {
            o.insert("stopped".into(), json!(stopped));
        }
        o.insert("sync".into(), json!(sync));
        if let Some(s) = synced_to {
            o.insert("syncedTo".into(), json!(s));
        }
        out.push(TreeRecord {
            slug: slug.into(),
            branch: branch.into(),
            base: base.into(),
            state: state.into(),
            sync,
            synced_to: synced_to.map(Into::into),
            json: Value::Object(o),
        });
    }
    Ok(out)
}

/// `listTreeDirs()`: the folders under a repo's trees folder (`repo_dir`,
/// the root joined with the repo's key), the record aside, sorted.
pub fn list_tree_dirs(repo_dir: &str) -> Vec<String> {
    let Ok(names) = std::fs::read_dir(repo_dir) else {
        return vec![];
    };
    let mut dirs: Vec<String> = names
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n != TREES_RECORD)
        .map(|n| join(repo_dir, &n))
        .filter(|d| std::fs::metadata(d).is_ok_and(|m| m.is_dir()))
        .collect();
    dirs.sort_by(|a, b| js_cmp(a, b));
    dirs
}

/// `Number(s) || 0` for the counts git prints.
fn count(s: Option<&str>) -> f64 {
    s.and_then(|x| x.parse::<f64>().ok())
        .filter(|n| n.is_finite())
        .unwrap_or(0.0)
}

/// `treeStatus()`: HEAD short, ahead and behind of its base (both zero when
/// the base is gone or none is named), changed entries and the last
/// commit's time, as `{ head, ahead, behind, files, at? }`.
pub async fn tree_status(dir: &str, base: &str) -> Map<String, Value> {
    let range = format!("{base}...HEAD");
    let counts = async {
        if base.is_empty() {
            None
        } else {
            Some(git(dir, &["rev-list", "--left-right", "--count", &range]).await)
        }
    };
    let (head, counts, status, log) = tokio::join!(
        git(dir, &["rev-parse", "--short", "HEAD"]),
        counts,
        git(
            dir,
            &[
                "-c",
                "core.quotePath=false",
                "status",
                "--porcelain=v2",
                "-uall"
            ]
        ),
        git(dir, &["log", "-1", "--format=%ct"]),
    );
    let (behind, ahead) = match counts.filter(|c| c.code == 0) {
        Some(c) => {
            let mut w = c.stdout.split_whitespace();
            (count(w.next()), count(w.next()))
        }
        None => (0.0, 0.0),
    };
    let at = if log.code == 0 {
        count(Some(log.stdout.trim())) * 1000.0
    } else {
        0.0
    };
    let mut o = Map::new();
    let head = if head.code == 0 {
        head.stdout.trim()
    } else {
        ""
    };
    o.insert("head".into(), json!(head));
    o.insert("ahead".into(), js_num(ahead));
    o.insert("behind".into(), js_num(behind));
    let files = if status.code == 0 {
        count_status_entries(&status.stdout)
    } else {
        0
    };
    o.insert("files".into(), json!(files));
    if at > 0.0 {
        o.insert("at".into(), js_num(at));
    }
    o
}

/// Options for `merge_tree` (`MergeOptions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MergeOptions {
    pub commit: bool,
    pub squash: bool,
    pub keep: bool,
}

/// Outcome of `merge_tree` (`MergeOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeOutcome {
    Ok { head: String, commits: usize },
    Stopped(String),
}

/// Outcome of `sync_tree` (`SyncOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncOutcome {
    Ok { replayed: usize, behind: usize },
    Stopped(String),
}

/// `squashMessage()`: first subject as title, rest as a bulleted list;
/// `branch` when there is no subject.
pub fn squash_message(subjects: &[String], branch: &str) -> String {
    let Some((first, rest)) = subjects.split_first() else {
        return branch.to_string();
    };
    if rest.is_empty() {
        first.clone()
    } else {
        let bullets: Vec<String> = rest.iter().map(|s| format!("- {s}")).collect();
        format!("{first}\n\n{}", bullets.join("\n"))
    }
}

/// `commitAll()`: stages everything and commits it; false when nothing to commit.
pub async fn commit_all(dir: &str, message: &str) -> Result<bool, String> {
    let add = git_with(dir, &["add", "-A"], GitTimeout::from(60_000), &[]).await;
    if add.code != 0 {
        return Err(why(&add, "git add"));
    }
    if git(dir, &["diff", "--cached", "--quiet"]).await.code == 0 {
        return Ok(false);
    }
    let c = git_with(
        dir,
        &["commit", "-q", "-m", message],
        GitTimeout::from(60_000),
        &[],
    )
    .await;
    if c.code != 0 {
        return Err(why(&c, "git commit"));
    }
    Ok(true)
}

/// `squashSince()`: folds every commit since the merge base with `base` into one.
pub async fn squash_since(dir: &str, base: &str, message: &str) -> Result<(), String> {
    let mb = git(dir, &["merge-base", base, "HEAD"]).await;
    if mb.code != 0 {
        return Err(why(&mb, "git merge-base"));
    }
    let mb_sha = js_trim(&mb.stdout).to_string();
    let reset = git(dir, &["reset", "-q", "--soft", &mb_sha]).await;
    if reset.code != 0 {
        return Err(why(&reset, "git reset"));
    }
    let c = git_with(
        dir,
        &["commit", "-q", "-m", message],
        GitTimeout::from(60_000),
        &[],
    )
    .await;
    if c.code != 0 {
        return Err(why(&c, "git commit"));
    }
    Ok(())
}

/// `checkedOutAt()`: the worktree `branch` is checked out in, as a real path;
/// None when none.
pub async fn checked_out_at(repo: &str, branch: &str) -> Option<String> {
    let list = git(repo, &["worktree", "list", "--porcelain"]).await;
    if list.code != 0 {
        return None;
    }
    for w in parse_worktree_list(&list.stdout) {
        if !w.bare && !w.prunable && w.branch.as_deref() == Some(branch) {
            let real = std::fs::canonicalize(&w.path)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or(w.path);
            return Some(real);
        }
    }
    None
}

/// `removeBranchTree()`: removes the tree (falling back to rm -rf), prunes,
/// and optionally deletes the branch.
pub async fn remove_branch_tree(
    repo: &str,
    dir: &str,
    branch: &str,
    delete_branch: bool,
) -> Result<(), String> {
    let r = git_with(
        repo,
        &["worktree", "remove", "--force", dir],
        GitTimeout::from(60_000),
        &[],
    )
    .await;
    if r.code != 0 {
        let _ = tokio::fs::remove_dir_all(dir).await;
    }
    let _ = git(repo, &["worktree", "prune"]).await;
    if delete_branch {
        let d = git(repo, &["branch", "-D", branch]).await;
        if d.code != 0 {
            return Err(why(&d, "git branch -D"));
        }
    }
    Ok(())
}

/// `syncTree()`: rebases the tree onto `base` with `--autostash`.
pub async fn sync_tree(dir: &str, base: &str) -> SyncOutcome {
    if base.is_empty() {
        return SyncOutcome::Stopped("the tree has no base to sync from".into());
    }
    if mid_rebase(dir).await {
        let _ = git(dir, &["rebase", "--abort"]).await;
    }
    let range = format!("{base}...HEAD");
    let counts = git(dir, &["rev-list", "--left-right", "--count", &range]).await;
    if counts.code != 0 {
        return SyncOutcome::Stopped(why(&counts, "git rev-list"));
    }
    let mut parts = counts.stdout.split_whitespace();
    let behind = parts
        .next()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let ahead = parts
        .next()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    if behind == 0 {
        return SyncOutcome::Ok {
            replayed: 0,
            behind: 0,
        };
    }
    let rewritten = rewritten_under(dir, base).await;
    let mut args: Vec<String> = vec!["rebase".into(), "--autostash".into()];
    if let Some((from, _)) = &rewritten {
        args.extend(["--onto".into(), base.into(), from.clone()]);
    } else {
        args.push(base.into());
    }
    let r = git_with(
        dir,
        &args,
        GitTimeout::from(120_000),
        &[("GIT_EDITOR", "true")],
    )
    .await;
    if r.code == 0 {
        let combined = format!("{}{}", r.stderr, r.stdout).to_lowercase();
        if combined.contains("autostash resulted in conflicts") {
            return SyncOutcome::Stopped(format!(
                "rebased onto {base}, but the uncommitted work did not go back over it; it is kept in the stash (git stash pop in the tree)"
            ));
        }
        let dropped = rewritten.map(|(_, d)| d).unwrap_or(0);
        return SyncOutcome::Ok {
            replayed: ahead.saturating_sub(dropped),
            behind,
        };
    }
    let u = git(dir, &["diff", "--name-only", "--diff-filter=U"]).await;
    let files: Vec<&str> = u.stdout.lines().filter(|l| !l.is_empty()).collect();
    let _ = git(dir, &["rebase", "--abort"]).await;
    if !files.is_empty() {
        return SyncOutcome::Stopped(format!(
            "the rebase onto {base} stopped on {} and was aborted; rebase by hand in the tree",
            files.join(", ")
        ));
    }
    SyncOutcome::Stopped(why(&r, "git rebase"))
}

/// `mergeTree()`: commit, squash, rebase, check gates, fast-forward base, and
/// optionally remove tree and branch.
pub async fn merge_tree<FCheck, FutCheck, FBefore, FutBefore>(
    repo: &str,
    dir: &str,
    branch: &str,
    base: &str,
    opts: MergeOptions,
    check: FCheck,
    before_remove: Option<FBefore>,
) -> MergeOutcome
where
    FCheck: FnOnce(String) -> FutCheck,
    FutCheck: std::future::Future<Output = Option<String>>,
    FBefore: FnOnce(String) -> FutBefore,
    FutBefore: std::future::Future<Output = Result<(), String>>,
{
    if branch == base {
        return MergeOutcome::Stopped(format!("the tree is on {base} itself"));
    }
    if base.is_empty() || rev_of(repo, base).await.is_none() {
        let label = if base.is_empty() { "its base" } else { base };
        return MergeOutcome::Stopped(format!("{label} is no longer a branch of the repo"));
    }
    if mid_rebase(dir).await {
        let _ = git(dir, &["rebase", "--abort"]).await;
    }
    let rewritten = rewritten_under(dir, base).await;
    let from = rewritten
        .as_ref()
        .map(|(f, _)| f.as_str())
        .unwrap_or(base);
    let subjects = subjects_since(dir, from).await;
    let mut swept = false;
    if opts.commit {
        let msg = if subjects.is_empty() {
            branch.to_string()
        } else {
            format!("Uncommitted work on {branch}")
        };
        match commit_all(dir, &msg).await {
            Ok(did) => swept = did,
            Err(e) => return MergeOutcome::Stopped(e),
        }
    } else {
        match dirty_files(dir).await {
            Ok(dirty) if !dirty.is_empty() => {
                return MergeOutcome::Stopped(
                    "the tree holds uncommitted changes; commit them, or merge with the commit step on"
                        .into(),
                );
            }
            Err(e) => return MergeOutcome::Stopped(e),
            Ok(_) => {}
        }
    }
    let count = subjects.len() + usize::from(swept);
    let squashed = opts.squash && count > 1;
    if squashed
        && let Err(e) = squash_since(dir, from, &squash_message(&subjects, branch)).await
    {
        return MergeOutcome::Stopped(e);
    }
    if count > 0 {
        match rebase_onto(dir, base, rewritten.as_ref().map(|(f, _)| f.as_str())).await {
            Rebase::Ok => {}
            Rebase::Conflict(files) => {
                return MergeOutcome::Stopped(format!(
                    "the rebase onto {base} stopped on {} and was aborted; rebase by hand in the tree, then merge again",
                    files.join(", ")
                ));
            }
            Rebase::Error(e) => return MergeOutcome::Stopped(e),
        }
        if let Some(failed) = check(dir.to_string()).await {
            return MergeOutcome::Stopped(failed);
        }
        let where_out = checked_out_at(repo, base).await;
        let main = std::fs::canonicalize(repo)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| repo.to_string());
        if where_out.as_deref() == Some(main.as_str()) {
            match ff_main(repo, branch).await {
                FastForward::Ok => {}
                FastForward::Busy(files) => {
                    return MergeOutcome::Stopped(format!(
                        "{base} is checked out with changes to {}; commit or stash them, then merge again",
                        files.join(", ")
                    ));
                }
                FastForward::Moved => {
                    return MergeOutcome::Stopped(format!(
                        "{base} moved while the merge ran; merge again"
                    ));
                }
                FastForward::Error(e) => return MergeOutcome::Stopped(e),
            }
        } else if let Some(where_path) = where_out {
            return MergeOutcome::Stopped(format!(
                "{base} is checked out at {where_path}; the fast-forward needs it in the main checkout or in no worktree"
            ));
        } else {
            if git(repo, &["merge-base", "--is-ancestor", base, branch])
                .await
                .code
                != 0
            {
                return MergeOutcome::Stopped(format!(
                    "{base} cannot fast-forward to {branch}"
                ));
            }
            let moved = git(repo, &["branch", "-f", base, branch]).await;
            if moved.code != 0 {
                return MergeOutcome::Stopped(why(&moved, "git branch -f"));
            }
        }
    }
    let head = git(repo, &["rev-parse", "--short", base]).await;
    if !opts.keep {
        if let Some(cb) = before_remove
            && let Err(e) = cb(dir.to_string()).await
        {
            return MergeOutcome::Stopped(e);
        }
        if let Err(e) = remove_branch_tree(repo, dir, branch, true).await {
            return MergeOutcome::Stopped(e);
        }
    }
    MergeOutcome::Ok {
        head: if head.code == 0 {
            js_trim(&head.stdout).to_string()
        } else {
            String::new()
        },
        commits: if squashed { 1 } else { count },
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn branch_names_and_reservations_follow_the_same_range_on_every_machine() {
        use std::collections::HashSet;
        assert_eq!(tree_slug("../Feature: DEV__1.."), "feature-dev__1");
        assert_eq!(tree_slug("one..two"), "");
        assert_eq!(tree_slug("trees.json"), "");
        assert_eq!(tree_slug("...---"), "");
        assert_eq!(tree_slug(&"A".repeat(60)), "a".repeat(SLUG_MAX));
        assert_eq!(branch_hash("hello"), 0x4f9f2cab);
        let ports = [7900, 7901, 7901, 7902];
        let occupied = HashSet::from([7902]);
        let held = tree_ports_for("dev", 2, &ports, &occupied).unwrap();
        assert_eq!(
            held.iter().copied().collect::<HashSet<_>>(),
            HashSet::from([7900, 7901])
        );
        assert!(tree_ports_for("dev", 3, &ports, &occupied).is_none());
        assert_eq!(tree_ports_for("dev", 0, &[], &occupied), Some(vec![]));
    }

    use super::*;
    use crate::exec::{ExecOptions, exec};

    #[test]
    fn junk_reads_as_empty_and_bad_entries_are_dropped() {
        assert_eq!(parse_trees_record("not json"), Ok(vec![]));
        assert_eq!(parse_trees_record("[]"), Ok(vec![]));
        let text = json!({ "trees": [{ "slug": "a" }, 3, { "branch": "b" }] }).to_string();
        assert_eq!(parse_trees_record(&text), Ok(vec![]));
    }

    #[test]
    fn an_entry_keeps_its_fields_defaults_the_rest_and_why_only_when_failed() {
        let text = json!({ "trees": [
            { "slug": "feat", "branch": "feat", "base": "main", "port": 7912, "madeAt": 5, "caches": false, "state": "failed", "why": "bun install exited 1" },
            { "slug": "x", "branch": "x", "why": "stale", "state": "ready" },
            { "slug": "y", "branch": "y", "state": "bogus", "port": "no", "sync": false },
        ] })
        .to_string();
        let rec: Vec<Value> = parse_trees_record(&text)
            .unwrap()
            .into_iter()
            .map(|t| t.json)
            .collect();
        assert_eq!(
            Value::Array(rec).to_string(),
            json!([
                { "slug": "feat", "branch": "feat", "base": "main", "port": 7912, "madeAt": 5, "caches": false, "state": "failed", "why": "bun install exited 1", "sync": true },
                { "slug": "x", "branch": "x", "base": "", "port": null, "madeAt": 0, "caches": true, "state": "ready", "sync": true },
                { "slug": "y", "branch": "y", "base": "", "port": null, "madeAt": 0, "caches": true, "state": "ready", "sync": false },
            ])
            .to_string()
        );
        let kept = json!({ "trees": [{ "slug": "z", "branch": "z", "port": 7.5, "stopped": "merge stopped", "syncedTo": "abc" }] }).to_string();
        let z = &parse_trees_record(&kept).unwrap()[0];
        assert_eq!(z.json["port"], Value::Null);
        assert_eq!(z.json["stopped"], "merge stopped");
        assert_eq!(z.synced_to.as_deref(), Some("abc"));
    }

    async fn sh(dir: &str, args: &[&str]) -> String {
        let mut argv = vec![
            "git",
            "-C",
            dir,
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
        ];
        argv.extend_from_slice(args);
        let r = exec(&argv, &ExecOptions::default()).await;
        assert_eq!(r.code, 0, "git {args:?}: {}", r.stderr);
        r.stdout.trim().to_string()
    }

    async fn commit(dir: &str, name: &str, body: &str) {
        std::fs::write(format!("{dir}/{name}"), body).unwrap();
        sh(dir, &["add", "-A"]).await;
        sh(dir, &["commit", "-q", "-m", &format!("c {name}")]).await;
    }

    #[tokio::test]
    async fn status_counts_ahead_behind_and_changed_files_against_the_base() {
        let t = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(t.path()).unwrap();
        let root = root.to_str().unwrap();
        let r = format!("{root}/r1");
        exec(
            &["git", "init", "-q", "-b", "main", &r],
            &ExecOptions::default(),
        )
        .await;
        commit(&r, "a.txt", "one\n").await;
        let trees = format!("{root}/t1/r1-key");
        let dir = format!("{trees}/feat");
        sh(&r, &["worktree", "add", "-q", "-b", "feat", &dir, "main"]).await;
        std::fs::write(format!("{trees}/{TREES_RECORD}"), "{}").unwrap();
        assert_eq!(list_tree_dirs(&trees), vec![dir.clone()]);
        let fresh = tree_status(&dir, "main").await;
        assert_eq!(
            (
                fresh["ahead"].clone(),
                fresh["behind"].clone(),
                fresh["files"].clone()
            ),
            (json!(0), json!(0), json!(0))
        );
        let head = fresh["head"].as_str().unwrap();
        assert!(
            head.len() >= 7 && head.bytes().all(|b| b.is_ascii_hexdigit()),
            "{head}"
        );
        assert!(fresh["at"].as_f64().is_some_and(|a| a > 0.0));
        commit(&dir, "b.txt", "two\n").await;
        commit(&r, "c.txt", "three\n").await;
        std::fs::write(format!("{dir}/d.txt"), "dirty\n").unwrap();
        let moved = tree_status(&dir, "main").await;
        assert_eq!(
            (
                moved["ahead"].clone(),
                moved["behind"].clone(),
                moved["files"].clone()
            ),
            (json!(1), json!(1), json!(1))
        );
        let no_base = tree_status(&dir, "").await;
        assert_eq!(
            (
                no_base["ahead"].clone(),
                no_base["behind"].clone(),
                no_base["files"].clone()
            ),
            (json!(0), json!(0), json!(1))
        );
        assert_eq!(
            list_tree_dirs(&format!("{root}/none")),
            Vec::<String>::new()
        );
    }

    #[tokio::test]
    async fn sync_tree_and_merge_tree_squash_rebase_and_ff_main() {
        assert_eq!(squash_message(&[], "feat/a"), "feat/a");
        assert_eq!(squash_message(&["one".into()], "feat/a"), "one");
        assert_eq!(
            squash_message(&["one".into(), "two".into(), "three".into()], "feat/a"),
            "one\n\n- two\n- three"
        );

        let t = tempfile::tempdir().unwrap();
        let root = t.path().to_str().unwrap();
        let r = format!("{root}/repo");
        std::fs::create_dir_all(&r).unwrap();
        assert_eq!(git(&r, &["init", "-q", "-b", "main"]).await.code, 0);
        for (k, v) in [("user.email", "t@t"), ("user.name", "t")] {
            assert_eq!(git(&r, &["config", k, v]).await.code, 0);
        }
        commit(&r, "a.txt", "one\n").await;
        let dir = format!("{root}/trees/feat");
        assert_eq!(
            git(&r, &["worktree", "add", "-q", "-b", "feat", &dir, "main"])
                .await
                .code,
            0
        );
        commit(&dir, "b.txt", "two\n").await;
        commit(&r, "c.txt", "three\n").await;

        let synced = sync_tree(&dir, "main").await;
        assert_eq!(
            synced,
            SyncOutcome::Ok {
                replayed: 1,
                behind: 1
            }
        );

        // Uncommitted work committed, squashed, fast-forwarded, and tree removed
        std::fs::write(format!("{dir}/d.txt"), "four\n").unwrap();
        let merged = merge_tree(
            &r,
            &dir,
            "feat",
            "main",
            MergeOptions {
                commit: true,
                squash: true,
                keep: false,
            },
            |_| async { None },
            None::<fn(String) -> std::future::Ready<Result<(), String>>>,
        )
        .await;
        match merged {
            MergeOutcome::Ok { head, commits } => {
                assert!(!head.is_empty());
                assert_eq!(commits, 1);
            }
            MergeOutcome::Stopped(why) => panic!("merge stopped: {why}"),
        }
        assert!(!std::path::Path::new(&dir).exists());
        assert_eq!(std::fs::read_to_string(format!("{r}/d.txt")).unwrap(), "four\n");
    }
}
