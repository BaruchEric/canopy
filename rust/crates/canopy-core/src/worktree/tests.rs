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

fn real(p: &str) -> String {
    std::fs::canonicalize(p)
        .map(|x| x.to_string_lossy().into_owned())
        .unwrap_or_else(|_| p.to_string())
}

#[tokio::test]
async fn a_warm_tree_moves_onto_a_run_branch_and_keeps_ignored_setup_files() {
    let (_t, root) = temp();
    let r = repo(&root, "r").await;
    commit(&r, ".gitignore", "node_modules/\n").await;
    let wts = join(&root, "wts-warm");
    let warm = join(&join(&wts, &repo_key(&r)), "warm-1");
    let base = rev_of(&r, "main").await.unwrap();
    detached_tree(&r, &warm, &base, None).await.unwrap();
    assert_eq!(current_branch(&warm).await, None);
    std::fs::create_dir_all(join(&warm, "node_modules")).unwrap();
    std::fs::write(join(&warm, "node_modules/x"), "x").unwrap();
    let tip = commit(&r, "c.txt", "c\n").await;
    let dir = run_tree_dir(&r, "run9", &wts);
    take_warm(&r, &warm, &dir, "run/x-run9", &tip, None)
        .await
        .unwrap();
    assert!(!Path::new(&warm).exists());
    assert_eq!(current_branch(&dir).await.as_deref(), Some("run/x-run9"));
    assert_eq!(rev_of(&dir, "HEAD").await, Some(tip));
    assert_eq!(
        std::fs::read_to_string(join(&dir, "node_modules/x")).unwrap(),
        "x"
    );
    assert!(Path::new(&join(&dir, "c.txt")).exists());
    assert!(dirty_files(&dir).await.unwrap().is_empty());
    assert!(
        sh(&r, &["worktree", "list", "--porcelain"])
            .await
            .contains(&format!("worktree {}", real(&dir)))
    );
    assert!(tree_size(&dir).await > 0.0);
    assert_eq!(tree_size(&join(&root, "nowhere")).await, 0.0);
    assert!(!mid_rebase(&dir).await);
}

#[tokio::test]
async fn move_failures_keep_source_and_destination_ownership_intact() {
    let (_t, root) = temp();
    let r = repo(&root, "r").await;
    let wts = join(&root, "wts-move-fail");
    let key = join(&wts, &repo_key(&r));
    let warm = join(&key, "warm-1");
    let base = rev_of(&r, "main").await.unwrap();
    detached_tree(&r, &warm, &base, None).await.unwrap();
    let occupied = join(&key, "run-occupied");
    std::fs::create_dir_all(&occupied).unwrap();
    std::fs::write(join(&occupied, "keep.txt"), "keep").unwrap();
    assert!(
        take_warm(&r, &warm, &occupied, "run/occupied", &base, None)
            .await
            .is_err()
    );
    assert!(Path::new(&warm).exists());
    assert_eq!(
        std::fs::read_to_string(join(&occupied, "keep.txt")).unwrap(),
        "keep"
    );
    assert!(
        sh(&r, &["worktree", "list", "--porcelain"])
            .await
            .contains(&format!("worktree {}", real(&warm)))
    );
    let moved = join(&key, "run-bad-ref");
    assert!(
        take_warm(&r, &warm, &moved, "run/bad-ref", "missing-ref", None)
            .await
            .is_err()
    );
    assert!(!Path::new(&warm).exists());
    assert_eq!(current_branch(&moved).await, None);
    assert_eq!(rev_of(&moved, "HEAD").await, Some(base.clone()));
    assert!(
        sh(&r, &["worktree", "list", "--porcelain"])
            .await
            .contains(&format!("worktree {}", real(&moved)))
    );
    let never = join(&wts, "never-made");
    assert!(
        take_warm(
            &r,
            &join(&wts, "missing"),
            &never,
            "run/missing",
            &base,
            None
        )
        .await
        .is_err()
    );
    assert!(!Path::new(&never).exists());
}

#[tokio::test]
async fn a_warm_take_refuses_an_existing_run_ref_without_moving_its_commit() {
    let (_t, root) = temp();
    let r = repo(&root, "r").await;
    let wts = join(&root, "wts-existing-ref");
    let warm = join(&join(&wts, &repo_key(&r)), "warm-1");
    let base = rev_of(&r, "main").await.unwrap();
    detached_tree(&r, &warm, &base, None).await.unwrap();
    let other = commit(&r, "unrelated.txt", "other branch's work\n").await;
    sh(&r, &["branch", "run/existing", &other]).await;
    let to = run_tree_dir(&r, "existing", &wts);
    assert!(
        take_warm(&r, &warm, &to, "run/existing", &base, None)
            .await
            .is_err()
    );
    assert_eq!(rev_of(&r, "run/existing").await, Some(other));
    assert!(!Path::new(&warm).exists());
    assert_eq!(current_branch(&to).await, None);
    assert_eq!(rev_of(&to, "HEAD").await, Some(base));
    assert!(
        sh(&r, &["worktree", "list", "--porcelain"])
            .await
            .contains(&format!("worktree {}", real(&to)))
    );
}

#[tokio::test]
async fn a_repos_warm_slots_are_listed_in_slot_order() {
    let (_t, root) = temp();
    let r = repo(&root, "r").await;
    let wts = join(&root, "wts-list");
    let key = join(&wts, &repo_key(&r));
    for d in ["warm-2", "warm-1", "warm-0", "run1"] {
        std::fs::create_dir_all(join(&key, d)).unwrap();
    }
    assert_eq!(
        list_warm_tree_dirs(&r, &wts),
        vec![join(&key, "warm-1"), join(&key, "warm-2")]
    );
    assert!(list_warm_tree_dirs(&join(&root, "other"), &wts).is_empty());
}

/// `withRemote()`: a repo pushed to a bare remote of its own.
async fn with_remote(root: &str, name: &str, remote: &str) -> (String, String) {
    let r = repo(root, name).await;
    let bare = join(root, &format!("{name}.git"));
    let x = exec(
        &["git", "init", "-q", "--bare", &bare],
        &ExecOptions::default(),
    )
    .await;
    assert_eq!(x.code, 0);
    sh(&r, &["remote", "add", remote, &bare]).await;
    sh(&r, &["push", "-q", remote, "main"]).await;
    (r, bare)
}

async fn clone_of(root: &str, name: &str, bare: &str, branch: &str) -> String {
    let other = join(root, name);
    let x = exec(
        &["git", "clone", "-q", "-b", branch, bare, &other],
        &ExecOptions::default(),
    )
    .await;
    assert_eq!(x.code, 0, "{}", x.stderr);
    sh(&other, &["config", "user.email", "t@t"]).await;
    sh(&other, &["config", "user.name", "t"]).await;
    other
}

#[tokio::test]
async fn pushes_the_branch_under_its_own_name_and_refuses_a_push_that_is_not_a_fast_forward() {
    let (_t, root) = temp();
    let (r, bare) = with_remote(&root, "r", "origin").await;
    let dir = run_tree_dir(&r, "p1", &join(&root, "wts-push"));
    add_run_tree(&r, &dir, "run/p-p1", "main").await.unwrap();
    let head = commit(&dir, "b.txt", "b\n").await;
    assert_eq!(push_branch(&dir, "origin", "run/p-p1").await, Push::Ok);
    assert_eq!(sh(&bare, &["rev-parse", "refs/heads/run/p-p1"]).await, head);
    let other = clone_of(&root, "clone", &bare, "run/p-p1").await;
    commit(&other, "c.txt", "c\n").await;
    sh(&other, &["push", "-q", "origin", "run/p-p1"]).await;
    commit(&dir, "d.txt", "d\n").await;
    assert!(matches!(
        push_branch(&dir, "origin", "run/p-p1").await,
        Push::Rejected(_)
    ));
}

/// `rebased()`: a run branch pushed, then main moved under it and the
/// branch rebased onto main in its worktree, as the PR watch does.
async fn rebased(root: &str) -> (String, String, String) {
    let (r, bare) = with_remote(root, "r", "origin").await;
    let dir = run_tree_dir(&r, "p1", &join(root, "wts-lease"));
    add_run_tree(&r, &dir, "run/p-p1", "main").await.unwrap();
    let pushed = commit(&dir, "b.txt", "b\n").await;
    assert_eq!(push_branch(&dir, "origin", "run/p-p1").await, Push::Ok);
    commit(&r, "m.txt", "m\n").await;
    sh(&dir, &["rebase", "main"]).await;
    assert_ne!(sh(&dir, &["rev-parse", "HEAD"]).await, pushed);
    (bare, dir, pushed)
}

#[tokio::test]
async fn push_branch_lease_pushes_a_rebased_branch_while_the_remote_is_at_the_sha_canopy_pushed() {
    let (_t, root) = temp();
    let (bare, dir, pushed) = rebased(&root).await;
    assert_eq!(
        push_branch_lease(&dir, "origin", "run/p-p1", &pushed).await,
        Push::Ok
    );
    assert_eq!(
        sh(&bare, &["rev-parse", "refs/heads/run/p-p1"]).await,
        sh(&dir, &["rev-parse", "HEAD"]).await
    );
}

#[tokio::test]
async fn refused_with_stale_info_once_another_clone_moved_the_remote_branch_and_push_branch_refuses_the_same_push_without_a_lease()
 {
    let (_t, root) = temp();
    let (bare, dir, pushed) = rebased(&root).await;
    let other = clone_of(&root, "clone", &bare, "run/p-p1").await;
    let theirs = commit(&other, "c.txt", "c\n").await;
    sh(&other, &["push", "-q", "origin", "run/p-p1"]).await;
    match push_branch_lease(&dir, "origin", "run/p-p1", &pushed).await {
        Push::Rejected(why) => assert!(why.contains("stale info"), "{why}"),
        Push::Ok => panic!("the lease let it through"),
    }
    assert!(matches!(
        push_branch(&dir, "origin", "run/p-p1").await,
        Push::Rejected(_)
    ));
    assert_eq!(
        sh(&bare, &["rev-parse", "refs/heads/run/p-p1"]).await,
        theirs
    );
}

#[tokio::test]
async fn refused_when_the_remote_branch_is_gone() {
    let (_t, root) = temp();
    let (bare, dir, pushed) = rebased(&root).await;
    sh(&bare, &["update-ref", "-d", "refs/heads/run/p-p1"]).await;
    assert!(matches!(
        push_branch_lease(&dir, "origin", "run/p-p1", &pushed).await,
        Push::Rejected(_)
    ));
    assert!(rev_of(&bare, "refs/heads/run/p-p1").await.is_none());
}

#[tokio::test]
async fn push_remote_the_targets_upstream_remote_else_origin_else_the_only_one_else_none() {
    let (_t, root) = temp();
    let (r, _bare) = with_remote(&root, "r", "up").await;
    assert_eq!(push_remote(&r, "main").await.as_deref(), Some("up"));
    sh(&r, &["branch", "-q", "--set-upstream-to=up/main", "main"]).await;
    sh(
        &r,
        &["remote", "add", "origin", &join(&root, "nowhere.git")],
    )
    .await;
    assert_eq!(push_remote(&r, "main").await.as_deref(), Some("up"));
    sh(&r, &["branch", "-q", "--unset-upstream", "main"]).await;
    assert_eq!(push_remote(&r, "main").await.as_deref(), Some("origin"));
    assert_eq!(push_remote(&repo(&root, "lone").await, "main").await, None);
}

#[tokio::test]
async fn show_at_head_reads_a_file_as_head_holds_it_not_as_the_folder_does() {
    let (_t, root) = temp();
    let r = repo(&root, "r").await;
    commit(&r, ".canopy/prs.json", "{\"autoMerge\": true}").await;
    std::fs::write(join(&r, ".canopy/prs.json"), "{}").unwrap();
    assert_eq!(
        show_at_head(&r, ".canopy/prs.json").await.as_deref(),
        Some("{\"autoMerge\": true}")
    );
    assert_eq!(show_at_head(&r, ".canopy/none.json").await, None);
}

#[tokio::test]
async fn subjects_since_lists_the_branchs_commit_subjects_oldest_first() {
    let (_t, root) = temp();
    let r = repo(&root, "r").await;
    sh(&r, &["checkout", "-q", "-b", "topic"]).await;
    commit(&r, "x.txt", "x").await;
    commit(&r, "y.txt", "y").await;
    assert_eq!(subjects_since(&r, "main").await, vec!["c x.txt", "c y.txt"]);
}

#[tokio::test]
async fn take_warm_stops_after_its_move_when_ownership_is_revoked_before_checkout() {
    let (_t, root) = temp();
    let r = repo(&root, "r").await;
    let warm = join(&root, "guard-take/warm-1");
    let to = join(&root, "guard-take/run");
    detached_tree(&r, &warm, "main", None).await.unwrap();
    let n = std::sync::atomic::AtomicUsize::new(0);
    let guard = || {
        if n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 == 2 {
            Err("ownership revoked".to_string())
        } else {
            Ok(())
        }
    };
    let e = take_warm(&r, &warm, &to, "run/guarded", "main", Some(&guard))
        .await
        .unwrap_err();
    assert_eq!(e, "ownership revoked");
    assert!(!Path::new(&warm).exists());
    assert_eq!(current_branch(&to).await, None);
    assert_eq!(rev_of(&r, "refs/heads/run/guarded").await, None);
    assert!(
        sh(&r, &["worktree", "list", "--porcelain"])
            .await
            .contains(&real(&to))
    );
}

#[tokio::test]
async fn detached_tree_checks_ownership_after_prune_and_before_adding_a_checkout() {
    let (_t, root) = temp();
    let r = repo(&root, "r").await;
    let dir = join(&root, "guard-create/warm-1");
    let n = std::sync::atomic::AtomicUsize::new(0);
    // four boundaries: remove, mkdir, prune, then add
    let guard = || {
        if n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 >= 4 {
            Err("ownership revoked".to_string())
        } else {
            Ok(())
        }
    };
    let e = detached_tree(&r, &dir, "main", Some(&guard))
        .await
        .unwrap_err();
    assert_eq!(e, "ownership revoked");
    assert!(!Path::new(&join(&dir, ".git")).exists());
    assert!(
        !sh(&r, &["worktree", "list", "--porcelain"])
            .await
            .contains(&dir)
    );
}

#[tokio::test]
async fn rewritten_under_finds_mains_amended_commits_under_a_branch_and_none_without() {
    let (_t, root) = temp();
    let r = repo(&root, "r").await;
    commit(&r, "m.txt", "m\n").await;
    sh(&r, &["checkout", "-q", "-b", "topic"]).await;
    let own = commit(&r, "t.txt", "t\n").await;
    assert_eq!(rewritten_under(&r, "main").await, None);
    sh(&r, &["checkout", "-q", "main"]).await;
    std::fs::write(join(&r, "m.txt"), "m amended\n").unwrap();
    sh(&r, &["add", "-A"]).await;
    sh(&r, &["commit", "-q", "--amend", "--no-edit"]).await;
    sh(&r, &["checkout", "-q", "topic"]).await;
    let (from, dropped) = rewritten_under(&r, "main").await.unwrap();
    assert_eq!(dropped, 1);
    assert_eq!(sh(&r, &["rev-parse", &format!("{own}~1")]).await, from);
}

#[tokio::test]
async fn a_landed_issue_checks_the_fetched_target_for_its_commit() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().to_str().unwrap();
    let source = repo(root, "fixture").await;
    let remote = scratch.path().join("fixture.git");
    let origin = remote.to_str().unwrap();
    let first = sh(&source, &["rev-parse", "HEAD"]).await;
    assert_eq!(landed_missing_from(&source, "main", &first).await, None);
    sh(
        root,
        &[
            "-c",
            "protocol.allow=never",
            "-c",
            "protocol.file.allow=always",
            "clone",
            "--bare",
            &source,
            origin,
        ],
    )
    .await;
    sh(&source, &["config", "protocol.allow", "never"]).await;
    sh(&source, &["config", "protocol.file.allow", "always"]).await;
    sh(&source, &["remote", "add", "origin", origin]).await;
    assert_eq!(landed_missing_from(&source, "main", &first).await, None);
    let landed = commit(&source, "new", "landed locally").await;
    assert_eq!(
        landed_missing_from(&source, "main", &landed)
            .await
            .as_deref(),
        Some("origin")
    );
    assert_eq!(
        landed_missing_from(&source, "unknown-target", &landed).await,
        None
    );
    assert_eq!(
        landed_missing_from(&source, "main", "unknown-commit")
            .await
            .as_deref(),
        Some("origin")
    );
}
