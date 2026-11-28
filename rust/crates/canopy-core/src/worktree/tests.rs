//! The tests of `src/core/worktree.test.ts` that cover what is ported,
//! against real repos in a temp folder.

use super::*;
use crate::exec::{ExecOptions, exec};

/// git in `cwd` with an identity of its own, failing the test on an error.
pub async fn sh(cwd: &str, args: &[&str]) -> String {
    let mut argv = vec![
        "git",
        "-C",
        cwd,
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

/// `commit()`: a file written and committed; the new HEAD.
pub async fn commit(cwd: &str, name: &str, body: &str) -> String {
    let path = join(cwd, name);
    std::fs::create_dir_all(dirname(&path)).unwrap();
    std::fs::write(&path, body).unwrap();
    sh(cwd, &["add", "-A"]).await;
    sh(cwd, &["commit", "-q", "-m", &format!("c {name}")]).await;
    sh(cwd, &["rev-parse", "HEAD"]).await
}

/// A fresh repo with one commit on main.
pub async fn repo(root: &str, name: &str) -> String {
    let dir = join(root, name);
    let r = exec(
        &["git", "init", "-q", "-b", "main", &dir],
        &ExecOptions::default(),
    )
    .await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    sh(&dir, &["config", "user.email", "t@t"]).await;
    sh(&dir, &["config", "user.name", "t"]).await;
    commit(&dir, "a.txt", "one\ntwo\nthree\n").await;
    dir
}

fn temp() -> (tempfile::TempDir, String) {
    let t = tempfile::tempdir().unwrap();
    let p = std::fs::canonicalize(t.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();
    (t, p)
}

#[test]
fn a_repo_key_keeps_the_folder_name_and_hashes_the_path() {
    let k = repo_key("/a/b/canopy");
    assert!(k.starts_with("canopy-") && k.len() == "canopy-".len() + 8);
    assert!(
        k["canopy-".len()..]
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    assert_ne!(repo_key("/a/b/canopy"), repo_key("/c/canopy"));
    assert_eq!(
        run_tree_dir("/a/b/canopy", "abc123", "/w"),
        format!("/w/{}/abc123", repo_key("/a/b/canopy"))
    );
    assert!(repo_key("/").starts_with("repo-"));
}

#[test]
fn overwritten_files_are_read_off_gits_message() {
    let msg = "error: Your local changes to the following files would be overwritten by merge:\n\ta.txt\n\tdocs/b.md\nPlease commit your changes or stash them before you merge.\nAborting\n";
    assert_eq!(overwritten_files(msg), ["a.txt", "docs/b.md"]);
    assert!(overwritten_files("fatal: Not possible to fast-forward, aborting.").is_empty());
}

#[tokio::test]
async fn add_settle_states_list_and_remove_with_the_branch() {
    let (_t, root) = temp();
    let r = repo(&root, "r1").await;
    let base = rev_of(&r, "main").await.unwrap();
    assert_eq!(default_branch(&r).await.as_deref(), Some("main"));
    let wts = join(&root, "wts");
    let dir = run_tree_dir(&r, "run1", &wts);
    add_run_tree(&r, &dir, "run/x-run1", &base).await.unwrap();
    assert_eq!(current_branch(&dir).await.as_deref(), Some("run/x-run1"));
    assert_eq!(
        tree_repo(&dir).await,
        Some(sh(&r, &["rev-parse", "--show-toplevel"]).await)
    );
    assert_eq!(tree_state(&dir, &base).await, TreeState::Nothing);
    std::fs::write(join(&dir, "b.txt"), "b\n").unwrap();
    assert_eq!(dirty_files(&dir).await.unwrap(), ["b.txt"]);
    assert_eq!(tree_state(&dir, &base).await, TreeState::Uncommitted);
    commit(&dir, "b.txt", "b\n").await;
    assert_eq!(ahead_of(&dir, &base).await, 1);
    assert_eq!(tree_state(&dir, &base).await, TreeState::Ready);
    assert_eq!(list_run_tree_dirs(&wts), std::slice::from_ref(&dir));
    remove_run_tree(&r, &dir, Some("run/x-run1"), None)
        .await
        .unwrap();
    assert!(!Path::new(&dir).exists());
    assert_eq!(rev_of(&r, "run/x-run1").await, None);
}

#[tokio::test]
async fn a_clean_rebase_then_a_fast_forward_of_main() {
    let (_t, root) = temp();
    let r = repo(&root, "r").await;
    let dir = join(&root, "wt-clean");
    add_run_tree(&r, &dir, "run/clean", "main").await.unwrap();
    commit(&dir, "b.txt", "b\n").await;
    commit(&r, "c.txt", "c\n").await;
    let head = rev_of(&r, "HEAD").await.unwrap();
    assert_eq!(rebase_onto(&dir, &head, None).await, Rebase::Ok);
    assert_eq!(ahead_of(&dir, &head).await, 1);
    assert_eq!(ff_main(&r, "run/clean").await, FastForward::Ok);
    assert_eq!(rev_of(&r, "HEAD").await, rev_of(&dir, "HEAD").await);
    assert!(Path::new(&join(&r, "b.txt")).exists());
}

#[tokio::test]
async fn a_conflict_is_aborted_and_names_its_files() {
    let (_t, root) = temp();
    let r = repo(&root, "r").await;
    let dir = join(&root, "wt-conflict");
    add_run_tree(&r, &dir, "run/conflict", "main")
        .await
        .unwrap();
    commit(&dir, "a.txt", "one\nTWO from the run\nthree\n").await;
    commit(&r, "a.txt", "one\nTWO from main\nthree\n").await;
    let before = rev_of(&dir, "HEAD").await;
    let head = rev_of(&r, "HEAD").await.unwrap();
    assert_eq!(
        rebase_onto(&dir, &head, None).await,
        Rebase::Conflict(vec!["a.txt".into()])
    );
    assert_eq!(rev_of(&dir, "HEAD").await, before);
    assert!(dirty_files(&dir).await.unwrap().is_empty());
}

#[tokio::test]
async fn rebase_checks_detect_a_linked_worktrees_interrupted_rebase() {
    let (_t, root) = temp();
    let r = repo(&root, "r").await;
    let base = rev_of(&r, "main").await.unwrap();
    let dir = join(&root, "wt-interrupted");
    add_run_tree(&r, &dir, "run/interrupted", &base)
        .await
        .unwrap();
    commit(&dir, "a.txt", "run version\n").await;
    commit(&r, "a.txt", "main version\n").await;
    let failed = exec(
        &[
            "git",
            "-C",
            &dir,
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "rebase",
            "main",
        ],
        &ExecOptions::default(),
    )
    .await;
    assert_ne!(failed.code, 0);
    assert!(mid_rebase(&dir).await);
    assert_eq!(rebase_onto(&dir, &base, None).await, Rebase::Ok);
    assert!(!mid_rebase(&dir).await);
    assert_eq!(
        current_branch(&dir).await.as_deref(),
        Some("run/interrupted")
    );
}

#[tokio::test]
async fn only_valid_warm_slots_are_excluded_from_run_orphans() {
    let (_t, root) = temp();
    let r = repo(&root, "r").await;
    let wts = join(&root, "wts-list");
    let run = run_tree_dir(&r, "run1", &wts);
    add_run_tree(&r, &run, "run/x-run1", "main").await.unwrap();
    let repo_dir = join(&wts, &repo_key(&r));
    std::fs::create_dir_all(join(&repo_dir, "warm-1")).unwrap();
    std::fs::create_dir_all(join(&repo_dir, "warm-2")).unwrap();
    std::fs::create_dir_all(join(&repo_dir, "warm-0")).unwrap();
    std::fs::write(join(&repo_dir, "warm.json"), "{}").unwrap();
    assert_eq!(list_run_tree_dirs(&wts), [run, join(&repo_dir, "warm-0")]);
}

#[tokio::test]
async fn a_dirty_main_checkout_refuses_the_fast_forward_and_names_the_files() {
    let (_t, root) = temp();
    let r = repo(&root, "r").await;
    let dir = join(&root, "wt-busy");
    add_run_tree(&r, &dir, "run/busy", "main").await.unwrap();
    commit(&dir, "a.txt", "one\nchanged\nthree\n").await;
    std::fs::write(join(&r, "a.txt"), "one\nlocal edit\nthree\n").unwrap();
    assert_eq!(
        ff_main(&r, "run/busy").await,
        FastForward::Busy(vec!["a.txt".into()])
    );
}

#[tokio::test]
async fn main_moved_past_the_branch_not_a_fast_forward() {
    let (_t, root) = temp();
    let r = repo(&root, "r").await;
    let dir = join(&root, "wt-moved");
    add_run_tree(&r, &dir, "run/moved", "main").await.unwrap();
    commit(&dir, "b.txt", "b\n").await;
    commit(&r, "c.txt", "c\n").await;
    assert_eq!(ff_main(&r, "run/moved").await, FastForward::Moved);
}

#[tokio::test]
async fn a_checkout_off_its_branch_reads_as_detached() {
    let (_t, root) = temp();
    let r = repo(&root, "r").await;
    sh(&r, &["checkout", "-q", "--detach"]).await;
    assert_eq!(current_branch(&r).await, None);
}

fn repo_at(id: &str, path: &str) -> Repo {
    serde_json::from_value(serde_json::json!({ "id": id, "name": id, "path": path, "group": "", "source": "root", "status": null })).unwrap()
}

#[tokio::test]
async fn a_repo_scanned_through_a_symlink_matches_gits_real_path_and_an_exact_path_wins() {
    let (_t, root) = temp();
    let (_r, real) = temp();
    let link = join(&root, "linked");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let via = repo_at("a", &link);
    let remote = repo_at("r", "ssh://box/x");
    let list = [remote.clone(), via.clone()];
    assert_eq!(repo_at_path(&list, &real).map(|r| r.id.as_str()), Some("a"));
    let exact = repo_at("b", &real);
    let list2 = [via, exact];
    assert_eq!(
        repo_at_path(&list2, &real).map(|r| r.id.as_str()),
        Some("b")
    );
    assert!(repo_at_path(&list, "/nowhere").is_none());
}

#[tokio::test]
async fn remove_run_tree_stops_before_pruning_or_deleting_the_branch_after_ownership_loss() {
    let (_t, root) = temp();
    let r = repo(&root, "r").await;
    let dir = join(&root, "guard-remove/run");
    let ghost = join(&root, "guard-remove/ghost");
    add_run_tree(&r, &dir, "run/guard-remove", "main")
        .await
        .unwrap();
    sh(&r, &["worktree", "add", "-q", "--detach", &ghost, "main"]).await;
    std::fs::remove_dir_all(&ghost).unwrap();
    let checks = std::sync::atomic::AtomicUsize::new(0);
    let guard = || {
        if checks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 == 2 {
            Err("ownership revoked".to_string())
        } else {
            Ok(())
        }
    };
    let e = remove_run_tree(&r, &dir, Some("run/guard-remove"), Some(&guard))
        .await
        .unwrap_err();
    assert_eq!(e, "ownership revoked");
    assert!(!Path::new(&dir).exists());
    assert!(rev_of(&r, "refs/heads/run/guard-remove").await.is_some());
    assert!(
        sh(&r, &["worktree", "list", "--porcelain"])
            .await
            .contains(&ghost)
    );
}
