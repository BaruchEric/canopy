//! The kept worktrees' base-follow pass (src/server/branchtrees.ts).
//!
//! A following tree is rebased only after its base ref moves and only while
//! no run, workflow, named job or other CPU work is in the tree. The process
//! sampler is called here, and nowhere in the manual remove path: a remove
//! is held by the flow/run checks in the parent module just as Bun's is.

use crate::app::AppState;
use canopy_core::branchtrees::{TREES_RECORD, parse_trees_record};
use canopy_core::exec::{GitTimeout, git_with};
use canopy_core::js::slice_units;
use canopy_core::jsjson::stringify_pretty;
use canopy_core::pathx::{join, js_len};
use canopy_core::treewords::{is_tree_card, runs_in_trees};
use canopy_core::treework::{WorkOptions, trees_at_work};
use canopy_core::types::Repo;
use canopy_core::worktree::{repo_key, rev_of, rewritten_under, why};
use indexmap::IndexMap;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::fs;

const FOLLOW_EVERY: Duration = Duration::from_secs(60);
const WHY_CAP: usize = 2_000;

#[derive(Debug, Default)]
struct Snapshot {
    watched: Vec<String>,
    due: Vec<Candidate>,
}

#[derive(Debug, Clone)]
struct Candidate {
    dir: String,
    slug: String,
    branch: String,
    base: String,
    at: String,
}

#[derive(Debug, Default)]
struct Pass {
    changed: bool,
    blocked: HashMap<String, String>,
}

/// The long-lived scheduler. Startup waits for the flows lock and adoption
/// before calling this, so a read-only server never rebases another canopy's
/// trees. The first tick is deliberately one period later, matching the
/// BranchTrees.start behavior; a checkout touch in Bun is only an optimization
/// for that same pass.
pub(crate) async fn run(state: Weak<AppState>) {
    let mut tick =
        tokio::time::interval_at(tokio::time::Instant::now() + FOLLOW_EVERY, FOLLOW_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let Some(state) = state.upgrade() else {
            return;
        };
        if pass(&state).await {
            super::publish(&state).await;
        }
    }
}

/// Run one deterministic follow pass. This is kept separate from the timer
/// so server tests can use scratch repositories without waiting a minute.
pub(crate) async fn pass(state: &Arc<AppState>) -> bool {
    let repos = state
        .result
        .read()
        .await
        .repos
        .iter()
        .filter(|repo| repo.host.is_none() && Path::new(&repo.path).is_absolute())
        .cloned()
        .collect::<Vec<_>>();
    let root = join(&state.config_dir, "trees");
    let mut changed = false;
    for repo in repos {
        // The same write stretch protects record reads, the work check and
        // the rebase from add/remove/prepare mutations for this repo.
        let _guard = state.card_trees.writes.lock().await;
        let snapshot = match snapshot(&root, &repo).await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                eprintln!("canopy-server: follow {}: {error}", repo.path);
                continue;
            }
        };
        if snapshot.due.is_empty() {
            for dir in snapshot.watched {
                changed |= state.card_trees.set_waiting(&dir, None);
            }
            continue;
        }
        let dirs = snapshot
            .due
            .iter()
            .map(|candidate| candidate.dir.clone())
            .collect::<Vec<_>>();
        let busy = working(state, &dirs).await;
        let outcome = match apply(&root, &repo, &snapshot.due, &busy).await {
            Ok(outcome) => outcome,
            Err(error) => {
                eprintln!("canopy-server: follow {}: {error}", repo.path);
                continue;
            }
        };
        for dir in snapshot.watched {
            changed |= state
                .card_trees
                .set_waiting(&dir, outcome.blocked.get(&dir).map(String::as_str));
        }
        changed |= outcome.changed || !outcome.blocked.is_empty();
    }
    changed
}

/// Read the same local records the card-tree routes use and find trees whose
/// base ref moved after syncedTo. A missing base is not a due tree: Bun
/// leaves it alone until the ref becomes readable again.
async fn snapshot(root: &str, repo: &Repo) -> Result<Snapshot, String> {
    let repo_root = join(root, &repo_key(&repo.path));
    let file = join(&repo_root, TREES_RECORD);
    let text = match fs::read_to_string(&file).await {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Snapshot::default());
        }
        Err(error) => return Err(format!("{file}: {error}")),
    };
    let raw: Value = serde_json::from_str(&text).map_err(|error| format!("{file}: {error}"))?;
    let records = parse_trees_record(&text).map_err(|error| format!("{file}: {error:?}"))?;
    let mut out = Snapshot::default();
    for tree in records {
        let dir = join(&repo_root, &tree.slug);
        let follows = tree.sync
            && (tree.state == "ready" || tree.state == "failed")
            && Path::new(&dir).is_dir();
        if !follows {
            continue;
        }
        out.watched.push(dir.clone());
        let Some(at) = rev_of(&repo.path, &tree.base).await else {
            continue;
        };
        if tree.synced_to.as_deref() == Some(at.as_str()) {
            continue;
        }
        // Keep the raw record check here as well: a malformed or duplicate
        // row must never make a fabricated candidate enter a rebase.
        let listed = raw
            .get("trees")
            .and_then(Value::as_array)
            .is_some_and(|rows| {
                rows.iter().any(|row| {
                    row.get("slug").and_then(Value::as_str) == Some(tree.slug.as_str())
                        && row.get("branch").and_then(Value::as_str) == Some(tree.branch.as_str())
                })
            });
        if listed {
            out.due.push(Candidate {
                dir,
                slug: tree.slug,
                branch: tree.branch,
                base: tree.base,
                at,
            });
        }
    }
    Ok(out)
}

/// Apply one pass' work check and sync operations, writing the record once.
async fn apply(
    root: &str,
    repo: &Repo,
    candidates: &[Candidate],
    busy: &IndexMap<String, String>,
) -> Result<Pass, String> {
    let repo_root = join(root, &repo_key(&repo.path));
    let file = join(&repo_root, TREES_RECORD);
    let text = fs::read_to_string(&file)
        .await
        .map_err(|error| format!("{file}: {error}"))?;
    let mut raw: Value = serde_json::from_str(&text).map_err(|error| format!("{file}: {error}"))?;
    let rows = raw
        .get_mut("trees")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| format!("{file}: expected a trees list"))?;
    let mut outcome = Pass::default();
    for candidate in candidates {
        if let Some(word) = busy.get(&candidate.dir) {
            outcome.blocked.insert(candidate.dir.clone(), word.clone());
            continue;
        }
        let Some(row) = rows.iter_mut().find(|row| {
            row.get("slug").and_then(Value::as_str) == Some(candidate.slug.as_str())
                && row.get("branch").and_then(Value::as_str) == Some(candidate.branch.as_str())
        }) else {
            continue;
        };
        let stopped = sync_tree(&candidate.dir, &candidate.base).await;
        row["syncedTo"] = json!(candidate.at);
        match stopped {
            Ok(()) => {
                if row
                    .get("stopped")
                    .and_then(Value::as_str)
                    .is_some_and(|text| text.starts_with("sync stopped: "))
                {
                    row.as_object_mut().unwrap().shift_remove("stopped");
                }
            }
            Err(error) => {
                row["stopped"] = json!(tail(&format!("sync stopped: {error}")));
            }
        }
        outcome.changed = true;
    }
    if outcome.changed {
        save(&file, &raw).await?;
    }
    Ok(outcome)
}

/// The production work check combines the process sampler with the two
/// in-memory holds that Bun adds after it reads process work: an in-place run
/// and a workflow between steps. Manual removal does not call this function.
async fn working(state: &Arc<AppState>, dirs: &[String]) -> IndexMap<String, String> {
    let mut found = trees_at_work(dirs, WorkOptions::default()).await;
    let result = state.result.read().await;
    let refs = dirs.iter().map(String::as_str).collect::<Vec<_>>();
    let runs = runs_in_trees(&refs, &state.runs.runner.list(), |repo_id| {
        result
            .repos
            .iter()
            .find(|repo| repo.id == repo_id)
            .map(|repo| repo.path.as_str())
    });
    let cards = dirs
        .iter()
        .filter_map(|dir| {
            result
                .repos
                .iter()
                .find(|repo| is_tree_card(&repo.source) && repo.path == *dir)
                .map(|repo| (dir.clone(), repo.id.clone()))
        })
        .collect::<HashMap<_, _>>();
    drop(result);
    for (dir, word) in runs {
        found.insert(dir, word);
    }
    for (dir, card_id) in cards {
        if let Some(flow) = state.flows.flows.active_for(&card_id)
            && let (Some(id), Some(verb)) = (
                flow.get("id").and_then(Value::as_str),
                flow.get("verb").and_then(Value::as_str),
            )
        {
            found.insert(dir, format!("workflow {id} ({verb})"));
        }
    }
    found
}

/// The exact git part of syncTree: retain dirty work with autostash,
/// discard only a base commit that rewrittenUnder proves was already held,
/// abort conflicts, and leave the record's note for the next pass.
async fn sync_tree(dir: &str, base: &str) -> Result<(), String> {
    if base.is_empty() {
        return Err("the tree has no base to sync from".into());
    }
    if canopy_core::worktree::mid_rebase(dir).await {
        let _ = git_with(dir, &["rebase", "--abort"], GitTimeout::from(30_000), &[]).await;
    }
    let range = format!("{base}...HEAD");
    let counts = git_with(
        dir,
        &["rev-list", "--left-right", "--count", &range],
        GitTimeout::from(30_000),
        &[],
    )
    .await;
    if counts.code != 0 {
        return Err(why(&counts, "git rev-list"));
    }
    let mut parts = counts.stdout.split_whitespace();
    let behind = parts
        .next()
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap_or(0);
    if behind == 0 {
        return Ok(());
    }
    let rewritten = rewritten_under(dir, base).await;
    let mut args = vec!["rebase".to_string(), "--autostash".to_string()];
    if let Some((from, _)) = &rewritten {
        args.extend(["--onto".into(), base.into(), from.clone()]);
    } else {
        args.push(base.into());
    }
    let rebased = git_with(
        dir,
        &args,
        GitTimeout::from(120_000),
        &[("GIT_EDITOR", "true")],
    )
    .await;
    if rebased.code == 0 {
        let output = format!("{}{}", rebased.stderr, rebased.stdout).to_lowercase();
        if output.contains("autostash resulted in conflicts") {
            return Err(format!(
                "rebased onto {base}, but the uncommitted work did not go back over it; it is kept in the stash (git stash pop in the tree)"
            ));
        }
        return Ok(());
    }
    let unresolved = git_with(
        dir,
        &["diff", "--name-only", "--diff-filter=U"],
        GitTimeout::from(30_000),
        &[],
    )
    .await;
    let files = unresolved
        .stdout
        .split('\n')
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    let _ = git_with(dir, &["rebase", "--abort"], GitTimeout::from(30_000), &[]).await;
    if !files.is_empty() {
        return Err(format!(
            "the rebase onto {base} stopped on {} and was aborted; rebase by hand in the tree",
            files.join(", ")
        ));
    }
    Err(why(&rebased, "git rebase"))
}

fn tail(text: &str) -> String {
    let len = js_len(text);
    if len > WHY_CAP {
        format!("…{}", slice_units(text, len - WHY_CAP, None))
    } else {
        text.to_owned()
    }
}

async fn save(file: &str, value: &Value) -> Result<(), String> {
    let tmp = format!("{file}.follow-{:016x}.tmp", rand::random::<u64>());
    let text = format!("{}\n", stringify_pretty(value));
    let result = async {
        fs::write(&tmp, text)
            .await
            .map_err(|error| error.to_string())?;
        fs::rename(&tmp, file)
            .await
            .map_err(|error| error.to_string())
    }
    .await;
    if let Err(error) = result {
        let _ = fs::remove_file(&tmp).await;
        return Err(format!("{file}: {error}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use canopy_core::exec::{ExecOptions, exec};
    use tempfile::TempDir;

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
        let result = exec(&argv, &ExecOptions::default()).await;
        assert_eq!(result.code, 0, "git {args:?}: {}", result.stderr);
        result.stdout.trim().to_owned()
    }

    async fn commit(dir: &str, name: &str, text: &str) -> String {
        std::fs::write(Path::new(dir).join(name), text).unwrap();
        sh(dir, &["add", "-A"]).await;
        sh(dir, &["commit", "-q", "-m", &format!("c {name}")]).await;
        sh(dir, &["rev-parse", "HEAD"]).await
    }

    fn repo(path: &str) -> Repo {
        Repo {
            id: "r".into(),
            name: "r".into(),
            path: path.into(),
            source: "root".into(),
            ..Repo::default()
        }
    }

    async fn fixture() -> (TempDir, Repo, String, String) {
        let temp = tempfile::tempdir().unwrap();
        let repo_path = temp.path().join("repo");
        let repo_path = repo_path.to_string_lossy().into_owned();
        let config = temp.path().join("config");
        let config = config.to_string_lossy().into_owned();
        exec(
            &["git", "init", "-q", "-b", "main", &repo_path],
            &ExecOptions::default(),
        )
        .await;
        commit(&repo_path, "base.txt", "base\n").await;
        let root = join(&config, "trees");
        let repo_root = join(&root, &repo_key(&repo_path));
        let dir = join(&repo_root, "feat");
        std::fs::create_dir_all(&repo_root).unwrap();
        sh(
            &repo_path,
            &["worktree", "add", "-q", "-b", "feat", &dir, "main"],
        )
        .await;
        let base = sh(&repo_path, &["rev-parse", "main"]).await;
        let record = json!({"trees":[{"slug":"feat","branch":"feat","base":"main","port":null,"madeAt":1,"caches":false,"state":"ready","sync":true,"syncedTo":base}]});
        std::fs::write(join(&repo_root, TREES_RECORD), record.to_string()).unwrap();
        (temp, repo(&repo_path), dir, config)
    }

    #[tokio::test]
    async fn follows_a_moved_base_and_restores_uncommitted_files() {
        let (_temp, repo, dir, config) = fixture().await;
        commit(&dir, "tree.txt", "tree\n").await;
        std::fs::write(Path::new(&dir).join("wip.txt"), "wip\n").unwrap();
        let moved = commit(&repo.path, "main.txt", "main\n").await;
        let root = join(&config, "trees");
        let snapshot = snapshot(&root, &repo).await.unwrap();
        assert_eq!(snapshot.due.len(), 1);
        let pass = apply(&root, &repo, &snapshot.due, &IndexMap::new())
            .await
            .unwrap();
        assert!(pass.changed);
        assert_eq!(sh(&dir, &["rev-parse", "main"]).await, moved);
        assert_eq!(
            std::fs::read_to_string(Path::new(&dir).join("wip.txt")).unwrap(),
            "wip\n"
        );
        let saved =
            std::fs::read_to_string(join(&root, &repo_key(&repo.path)) + "/trees.json").unwrap();
        let value: Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(value["trees"][0]["syncedTo"], moved);
        assert!(value["trees"][0].get("stopped").is_none());
    }

    #[tokio::test]
    async fn a_busy_tree_is_left_for_the_next_pass_and_reports_its_word() {
        let (_temp, repo, dir, config) = fixture().await;
        let moved = commit(&repo.path, "main.txt", "main\n").await;
        let root = join(&config, "trees");
        let snapshot = snapshot(&root, &repo).await.unwrap();
        let mut busy = IndexMap::new();
        busy.insert(dir.clone(), "bun test".into());
        let pass = apply(&root, &repo, &snapshot.due, &busy).await.unwrap();
        assert!(!pass.changed);
        assert_eq!(pass.blocked.get(&dir).map(String::as_str), Some("bun test"));
        assert!(!Path::new(&dir).join("main.txt").exists());
        let saved =
            std::fs::read_to_string(join(&root, &repo_key(&repo.path)) + "/trees.json").unwrap();
        let value: Value = serde_json::from_str(&saved).unwrap();
        assert_ne!(value["trees"][0]["syncedTo"], moved);
    }

    #[tokio::test]
    async fn a_conflict_aborts_and_records_the_base_revision_and_note() {
        let (_temp, repo, dir, config) = fixture().await;
        commit(&dir, "same.txt", "tree\n").await;
        let moved = commit(&repo.path, "same.txt", "main\n").await;
        let root = join(&config, "trees");
        let snapshot = snapshot(&root, &repo).await.unwrap();
        let pass = apply(&root, &repo, &snapshot.due, &IndexMap::new())
            .await
            .unwrap();
        assert!(pass.changed);
        let saved =
            std::fs::read_to_string(join(&root, &repo_key(&repo.path)) + "/trees.json").unwrap();
        let value: Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(value["trees"][0]["syncedTo"], moved);
        assert!(
            value["trees"][0]["stopped"]
                .as_str()
                .is_some_and(|note| note.contains("rebase onto main stopped on same.txt"))
        );
        assert_eq!(sh(&dir, &["status", "--porcelain"]).await, "");
    }
}
