//! peersync.test.ts, case by case, on scratch repos in a folder of each
//! test's own. A TypeScript test that read what an earlier one left (the
//! "dirty" repo, the "ws" workspace) builds that state itself here, so
//! every test stands alone. The gate's and the CLI's cases, which run the
//! CLI, are canopy-cli's (tests/peers.rs).

use super::*;
use crate::peers::{HIDE_RUNS, NO_PUSH, PeerWipPath};
use std::os::unix::fs::PermissionsExt as _;
use std::sync::atomic::AtomicI64;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static CLOCK: AtomicI64 = AtomicI64::new(1_790_000_000);

fn tmp() -> (tempfile::TempDir, String) {
    let t = tempfile::Builder::new()
        .prefix("canopy-peers-")
        .tempdir()
        .unwrap();
    let root = t.path().to_string_lossy().into_owned();
    (t, root)
}

async fn git_in(cwd: Option<&str>, args: &[&str], env: &[(&str, &str)]) -> ExecResult {
    let mut argv = vec!["git"];
    argv.extend(args);
    exec(
        &argv,
        &ExecOptions {
            cwd: cwd.map(String::from),
            env: env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            ..Default::default()
        },
    )
    .await
}

/// git in `cwd`; panics on a failure, returns stdout trimmed
async fn sh(cwd: &str, args: &[&str]) -> String {
    let r = git_in(Some(cwd), args, &[]).await;
    assert_eq!(r.code, 0, "git {args:?}: {}", r.stderr);
    r.stdout.trim().to_string()
}

async fn try_git(cwd: &str, args: &[&str]) -> ExecResult {
    git_in(Some(cwd), args, &[]).await
}

async fn has_ref(cwd: &str, r: &str) -> bool {
    try_git(cwd, &["rev-parse", "-q", "--verify", r]).await.code == 0
}

/// Loose objects in the repo's real store (git count-objects, not packs).
async fn loose_objects(cwd: &str) -> u64 {
    sh(cwd, &["count-objects"])
        .await
        .split(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

fn write(path: &str, body: &str) {
    std::fs::create_dir_all(dirname(path)).unwrap();
    std::fs::write(path, body).unwrap();
}

fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap()
}

fn mkdir(path: &str) {
    std::fs::create_dir_all(path).unwrap();
}

fn symlink(target: &str, link: &str) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

fn is_symlink(path: &str) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

fn utimes(path: &str, at: SystemTime) {
    let times = std::fs::FileTimes::new().set_accessed(at).set_modified(at);
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(times)
        .unwrap();
}

async fn commit(cwd: &str, name: &str, body: &str) -> String {
    write(&join(cwd, name), body);
    sh(cwd, &["add", "-A"]).await;
    let at = format!("{} +0000", CLOCK.fetch_add(60, Ordering::SeqCst) + 60);
    let r = git_in(
        Some(cwd),
        &["commit", "-q", "-m", &format!("c {name}")],
        &[("GIT_AUTHOR_DATE", &at), ("GIT_COMMITTER_DATE", &at)],
    )
    .await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    sh(cwd, &["rev-parse", "HEAD"]).await
}

async fn init(dir: &str) {
    let r = git_in(None, &["init", "-q", "-b", "main", dir], &[]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
}

async fn ident(dir: &str) {
    sh(dir, &["config", "user.email", "t@t"]).await;
    sh(dir, &["config", "user.name", "t"]).await;
}

/// A fresh repo with one commit on main, identity set.
async fn repo(root: &str, name: &str) -> String {
    let dir = join(root, name);
    init(&dir).await;
    ident(&dir).await;
    commit(&dir, "a.txt", "one\n").await;
    dir
}

async fn clone(from: &str, to: &str) {
    let r = git_in(None, &["clone", "-q", from, to], &[]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
}

fn s(xs: &[&str]) -> Vec<String> {
    xs.iter().map(|x| x.to_string()).collect()
}

async fn snap(repo: &str, dry: bool) -> Option<Snapshot> {
    snapshot_wip(repo, "mac", dry).await.unwrap()
}

async fn snap_as(repo: &str, who: &str) -> Option<Snapshot> {
    snapshot_wip(repo, who, false).await.unwrap()
}

// describe("snapshotWip")

#[tokio::test]
async fn sees_a_same_size_edit_made_in_the_second_the_index_last_saw_the_file() {
    let (_t, root) = tmp();
    let repo = join(&root, "racy");
    init(&repo).await;
    ident(&repo).await;
    sh(&repo, &["config", "core.trustctime", "false"]).await;
    let file = join(&repo, "a.txt");
    write(&file, "one\n");
    let when = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    utimes(&file, when);
    sh(&repo, &["add", "a.txt"]).await;
    sh(&repo, &["commit", "-q", "-m", "one"]).await;
    // the size and the mtime both match what the index holds, so only git's
    // racy check, an entry as new as the index itself, can catch this edit
    write(&file, "two\n");
    utimes(&file, when);
    utimes(&join(&repo, ".git/index"), when);
    let w = snap(&repo, false).await.unwrap();
    assert_eq!((w.branch.as_str(), w.wrote), ("main", true));
}

#[tokio::test]
async fn a_clean_tree_writes_nothing() {
    let (_t, root) = tmp();
    let r = repo(&root, "clean").await;
    assert_eq!(snap(&r, false).await, None);
    assert!(!has_ref(&r, "refs/wip/main").await);
}

/// The "dirty" repo: an edit staged, a file untracked, and its snapshot.
async fn dirty(root: &str) -> String {
    let r = repo(root, "dirty").await;
    write(&join(&r, "a.txt"), "two\n");
    write(&join(&r, "new.txt"), "untracked\n");
    sh(&r, &["add", "a.txt"]).await; // something staged, so the index is not just HEAD
    let before = std::fs::read(join(&r, ".git/index")).unwrap();
    let w = snap(&r, false).await.unwrap();
    assert_eq!((w.branch.as_str(), w.wrote), ("main", true));
    assert_eq!(std::fs::read(join(&r, ".git/index")).unwrap(), before);
    r
}

#[tokio::test]
async fn a_dirty_tree_becomes_refs_wip_branch_and_the_real_index_is_untouched() {
    let (_t, root) = tmp();
    let r = dirty(&root).await;
    assert_eq!(
        sh(&r, &["show", "refs/wip/main:new.txt"]).await,
        "untracked"
    );
    assert_eq!(
        sh(&r, &["rev-parse", "refs/wip/main^"]).await,
        sh(&r, &["rev-parse", "HEAD"]).await
    );
    assert!(
        sh(&r, &["log", "-1", "--format=%s", "refs/wip/main"])
            .await
            .starts_with("wip mac ")
    );
}

#[tokio::test]
async fn node_modules_at_any_depth_stays_out_of_a_snapshot_even_when_nothing_ignores_it() {
    let (_t, root) = tmp();
    let r = repo(&root, "nodemods").await;
    write(&join(&r, "node_modules/x/i.js"), "1\n");
    write(&join(&r, "app/node_modules/y/i.js"), "2\n");
    write(&join(&r, "app/k.ts"), "3\n");
    assert!(snap(&r, false).await.unwrap().wrote);
    let mut files: Vec<String> = sh(&r, &["ls-tree", "-r", "--name-only", "refs/wip/main"])
        .await
        .split('\n')
        .map(String::from)
        .collect();
    files.sort();
    assert_eq!(files, s(&["a.txt", "app/k.ts"]));
}

#[tokio::test]
async fn a_tree_dirty_only_in_node_modules_writes_nothing_and_drops_an_old_snapshot() {
    let (_t, root) = tmp();
    let r = repo(&root, "onlymods").await;
    write(&join(&r, "b.txt"), "b\n");
    assert!(snap(&r, false).await.unwrap().wrote);
    std::fs::remove_file(join(&r, "b.txt")).unwrap();
    write(&join(&r, "node_modules/x/i.js"), "1\n");
    assert!(is_dirty(&r).await);
    assert!(!has_work(&r).await.unwrap());
    assert_eq!(snap(&r, false).await, None);
    assert!(!has_ref(&r, "refs/wip/main").await);
    write(&join(&r, "b.txt"), "b\n");
    assert!(has_work(&r).await.unwrap());
}

#[tokio::test]
async fn the_same_tree_again_writes_no_new_commit_and_reports_the_snapshots_own_time() {
    let (_t, root) = tmp();
    let r = dirty(&root).await;
    let first = sh(&r, &["rev-parse", "refs/wip/main"]).await;
    let committed_at: i64 = sh(&r, &["log", "-1", "--format=%ct", "refs/wip/main"])
        .await
        .parse::<i64>()
        .unwrap()
        * 1000;
    let w = snap(&r, false).await.unwrap();
    assert!(!w.wrote);
    assert_eq!(w.at, committed_at);
    assert_eq!(sh(&r, &["rev-parse", "refs/wip/main"]).await, first);
}

#[tokio::test]
async fn head_moving_past_the_snapshots_parent_forces_a_new_one_even_with_the_same_tree() {
    // "unrelated.txt" starts as part of the dirty overlay, so the first
    // snapshot's tree already contains it. Committing just that file moves
    // HEAD forward by exactly what the overlay already had, so the total
    // tree comes out identical; only the ref's parent changed.
    let (_t, root) = tmp();
    let r = repo(&root, "headmove").await;
    write(&join(&r, "a.txt"), "changed\n");
    write(&join(&r, "new.txt"), "untracked\n");
    write(&join(&r, "unrelated.txt"), "keep\n");
    assert!(snap(&r, false).await.unwrap().wrote);
    let stale_wip = sh(&r, &["rev-parse", "refs/wip/main"]).await;
    let old_head = sh(&r, &["rev-parse", "HEAD"]).await;
    sh(&r, &["add", "unrelated.txt"]).await;
    let at = format!("{} +0000", CLOCK.fetch_add(60, Ordering::SeqCst) + 60);
    let cr = git_in(
        Some(&r),
        &["commit", "-q", "-m", "c unrelated"],
        &[("GIT_AUTHOR_DATE", &at), ("GIT_COMMITTER_DATE", &at)],
    )
    .await;
    assert_eq!(cr.code, 0, "{}", cr.stderr);
    let new_head = sh(&r, &["rev-parse", "HEAD"]).await;
    assert_ne!(new_head, old_head);
    assert!(snap(&r, false).await.unwrap().wrote);
    assert_ne!(sh(&r, &["rev-parse", "refs/wip/main"]).await, stale_wip);
    assert_eq!(sh(&r, &["rev-parse", "refs/wip/main^"]).await, new_head);
}

#[tokio::test]
async fn ignored_files_stay_out() {
    let (_t, root) = tmp();
    let r = repo(&root, "ignored").await;
    commit(&r, ".gitignore", ".env\n").await;
    write(&join(&r, ".env"), "SECRET=1\n");
    write(&join(&r, "b.txt"), "b\n");
    snap(&r, false).await;
    assert_ne!(
        try_git(&r, &["cat-file", "-e", "refs/wip/main:.env"])
            .await
            .code,
        0
    );
}

#[tokio::test]
async fn clean_again_deletes_the_ref() {
    let (_t, root) = tmp();
    let r = dirty(&root).await;
    sh(&r, &["reset", "-q", "--hard"]).await;
    std::fs::remove_file(join(&r, "new.txt")).unwrap();
    assert_eq!(snap(&r, false).await, None);
    assert!(!has_ref(&r, "refs/wip/main").await);
}

#[tokio::test]
async fn a_slashed_branch_keeps_its_slashes() {
    let (_t, root) = tmp();
    let r = repo(&root, "slashed").await;
    sh(&r, &["checkout", "-q", "-b", "feat/x"]).await;
    write(&join(&r, "a.txt"), "changed\n");
    assert_eq!(snap(&r, false).await.unwrap().branch, "feat/x");
    sh(&r, &["rev-parse", "refs/wip/feat/x"]).await;
}

#[tokio::test]
async fn detached_head_and_an_unborn_repo_are_skipped() {
    let (_t, root) = tmp();
    let r = repo(&root, "detached").await;
    sh(&r, &["checkout", "-q", "--detach"]).await;
    write(&join(&r, "a.txt"), "x\n");
    assert_eq!(snap(&r, false).await, None);
    let empty = join(&root, "unborn");
    init(&empty).await;
    write(&join(&empty, "f"), "x");
    assert_eq!(snap(&empty, false).await, None);
}

#[tokio::test]
async fn dry_writes_nothing_not_even_loose_objects_in_the_real_store() {
    let (_t, root) = tmp();
    let r = repo(&root, "dry").await;
    write(&join(&r, "a.txt"), "dry\n");
    let before = loose_objects(&r).await;
    assert!(snap(&r, true).await.unwrap().wrote);
    assert!(!has_ref(&r, "refs/wip/main").await);
    assert_eq!(loose_objects(&r).await, before);
}

#[tokio::test]
async fn a_failed_update_ref_returns_null_instead_of_a_false_wrote() {
    let (_t, root) = tmp();
    let r = repo(&root, "locked").await;
    // Another git holding the ref's lock: update-ref refuses to take it.
    write(&join(&r, ".git/refs/wip/main.lock"), "");
    write(&join(&r, "a.txt"), "locked\n");
    assert_eq!(snap(&r, false).await, None);
}

#[tokio::test]
async fn switching_away_drops_the_old_branchs_snapshot_from_a_dirty_tree_or_a_clean_one() {
    let (_t, root) = tmp();
    let r = repo(&root, "switched").await;
    sh(&r, &["checkout", "-q", "-b", "feat"]).await;
    write(&join(&r, "a.txt"), "on feat\n");
    assert_eq!(snap(&r, false).await.unwrap().branch, "feat");
    sh(&r, &["checkout", "-q", "main"]).await; // the edit comes along
    assert_eq!(snap(&r, false).await.unwrap().branch, "main");
    assert!(!has_ref(&r, "refs/wip/feat").await);
    // the scratch repo's own stash, as the TypeScript's test does it
    sh(&r, &["stash", "-q"]).await;
    sh(&r, &["checkout", "-q", "feat"]).await;
    assert_eq!(snap(&r, false).await, None);
    assert!(!has_ref(&r, "refs/wip/main").await);
}

#[tokio::test]
async fn a_stale_ref_in_the_way_of_this_branchs_is_dropped_so_the_snapshot_lands() {
    let (_t, root) = tmp();
    let r = repo(&root, "inway").await;
    // refs/wip/feat, left by a branch "feat" that is gone: refs/wip/feat/x
    // can't be created next to it (a git ref D/F conflict) until it goes.
    let head = sh(&r, &["rev-parse", "HEAD"]).await;
    sh(&r, &["update-ref", "refs/wip/feat", &head]).await;
    sh(&r, &["checkout", "-q", "-b", "feat/x"]).await;
    write(&join(&r, "a.txt"), "feat/x change\n");
    assert!(snap(&r, false).await.unwrap().wrote);
    assert!(!has_ref(&r, "refs/wip/feat").await);
    assert!(has_ref(&r, "refs/wip/feat/x").await);
}

#[tokio::test]
async fn a_branch_another_worktree_is_on_rebasing_or_bisecting_keeps_its_snapshot() {
    let (_t, root) = tmp();
    let r = repo(&root, "worktrees").await;
    let base = sh(&r, &["rev-parse", "HEAD"]).await;
    for b in ["on", "rebasing", "bisecting"] {
        sh(
            &r,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                b,
                &join(&root, &format!("wt-{b}")),
            ],
        )
        .await;
        sh(&r, &["update-ref", &format!("refs/wip/{b}"), &base]).await;
    }
    sh(&r, &["update-ref", "refs/wip/gone", &base]).await;
    // A conflict stops the rebase with that worktree's HEAD detached.
    let wr = join(&root, "wt-rebasing");
    commit(&wr, "c.txt", "theirs\n").await;
    commit(&r, "c.txt", "ours\n").await;
    try_git(&wr, &["rebase", "main"]).await;
    // A bisect checks out a commit in the middle, also detached.
    let wb = join(&root, "wt-bisecting");
    for n in ["d1", "d2", "d3"] {
        commit(&wb, &format!("{n}.txt"), &format!("{n}\n")).await;
    }
    sh(&wb, &["bisect", "start", "HEAD", &base]).await;
    let listing = sh(&r, &["worktree", "list", "--porcelain"]).await;
    assert!(!listing.contains("refs/heads/rebasing"));
    assert!(!listing.contains("refs/heads/bisecting"));

    assert_eq!(snap(&r, false).await, None); // main itself is clean
    for b in ["on", "rebasing", "bisecting"] {
        assert!(has_ref(&r, &format!("refs/wip/{b}")).await, "{b}");
    }
    assert!(!has_ref(&r, "refs/wip/gone").await);
}

#[tokio::test]
async fn dry_drops_no_stale_snapshot() {
    let (_t, root) = tmp();
    let r = repo(&root, "drysweep").await;
    let head = sh(&r, &["rev-parse", "HEAD"]).await;
    sh(&r, &["update-ref", "refs/wip/gone", &head]).await;
    snap(&r, true).await;
    assert!(has_ref(&r, "refs/wip/gone").await);
}

#[tokio::test]
async fn commit_tree_gets_an_identity_even_without_any_git_config() {
    // The TypeScript also points HOME and GIT_CONFIG_GLOBAL at an empty
    // config for the call; a test here cannot change the process's
    // environment, so it takes the repo's identity away and checks that the
    // commit carries canopy's own from the environment, which wins over any
    // config.
    let (_t, root) = tmp();
    let r = repo(&root, "noidentity").await;
    sh(&r, &["config", "--unset", "user.email"]).await;
    sh(&r, &["config", "--unset", "user.name"]).await;
    write(&join(&r, "a.txt"), "no identity\n");
    assert!(snap(&r, false).await.unwrap().wrote);
    assert_eq!(
        sh(&r, &["log", "-1", "--format=%an <%ae>", "refs/wip/main"]).await,
        "canopy <canopy@mac>"
    );
}

// describe("isDirty fails closed")

#[tokio::test]
async fn a_path_git_cant_read_as_a_repo_counts_as_dirty() {
    let (_t, root) = tmp();
    assert!(is_dirty(&join(&root, "does-not-exist-at-all")).await);
}

/// Two machines' clones of one repo, wired as peers by path.
struct Pair {
    mac: String,
    mini: String,
    to_mini: Peer,
    mini_id: String,
}

async fn pair(root: &str, name: &str) -> Pair {
    let mac = repo(root, &format!("{name}-mac")).await;
    let mini = join(root, &format!("{name}-mini"));
    clone(&mac, &mini).await;
    ident(&mini).await;
    // Each names the other's parent folder as its peer root; the id is the
    // folder name.
    let to_mini = Peer::local("mini", root);
    let to_mac = Peer::local("mac", root);
    let mini_id = format!("{name}-mini");
    let mac_id = format!("{name}-mac");
    init_repo(&mac, &mini_id, std::slice::from_ref(&to_mini), false).await;
    init_repo(&mini, &mac_id, &[to_mac], false).await;
    Pair {
        mac,
        mini,
        to_mini,
        mini_id,
    }
}

async fn fetch(p: &Pair) -> FetchOutcome {
    fetch_peer(&p.mac, &p.mini_id, &p.to_mini, &[]).await
}

const MINI_FETCH: &str =
    "+refs/heads/*:refs/remotes/mini/*\n+refs/wip/*:refs/peer-wip/mini/*\n^refs/heads/run/*";

// describe("initRepo")

#[tokio::test]
async fn adds_the_remote_with_refspecs_no_tags_and_a_push_url_that_fails() {
    let (_t, root) = tmp();
    let Pair { mac, .. } = pair(&root, "init").await;
    assert_eq!(
        sh(&mac, &["config", "--get-all", "remote.mini.fetch"]).await,
        MINI_FETCH
    );
    assert_eq!(
        sh(&mac, &["config", "remote.mini.tagOpt"]).await,
        "--no-tags"
    );
    assert_eq!(sh(&mac, &["config", "remote.mini.pushurl"]).await, NO_PUSH);
    assert_ne!(try_git(&mac, &["push", "mini", "main"]).await.code, 0);
}

#[tokio::test]
async fn is_safe_to_run_twice() {
    let (_t, root) = tmp();
    let Pair { mac, .. } = pair(&root, "init").await;
    init_repo(&mac, "init-mini", &[Peer::local("mini", &root)], false).await;
    assert_eq!(
        sh(&mac, &["config", "--get-all", "remote.mini.fetch"])
            .await
            .split('\n')
            .count(),
        3
    );
}

#[tokio::test]
async fn leaves_a_same_named_remote_alone_when_it_is_not_the_no_push_marker_it_is_the_users_own() {
    let (_t, root) = tmp();
    let mac = repo(&root, "init-userowned-mac").await;
    sh(
        &mac,
        &["remote", "add", "mini", "https://example.invalid/mine.git"],
    )
    .await;
    init_repo(
        &mac,
        "init-userowned-mini",
        &[Peer::local("mini", &root)],
        false,
    )
    .await;
    assert_eq!(
        sh(&mac, &["remote", "get-url", "mini"]).await,
        "https://example.invalid/mine.git"
    );
    assert_ne!(
        try_git(&mac, &["config", "--get", "remote.mini.pushurl"])
            .await
            .code,
        0
    );
    assert_eq!(
        sh(&mac, &["config", "--get-all", "remote.mini.fetch"]).await,
        "+refs/heads/*:refs/remotes/mini/*"
    );
}

#[tokio::test]
async fn repairs_a_remote_a_crash_left_half_made_the_url_is_canopys_but_nothing_else_was_written_yet()
 {
    let (_t, root) = tmp();
    let mac = repo(&root, "init-crash-mac").await;
    let peer = Peer::local("mini", &root);
    let id = "init-crash-mini";
    // initRepo crashing right after `remote add`, before the marker or the
    // refspecs
    sh(&mac, &["remote", "add", "mini", &peer_url(&peer, id)]).await;
    assert_ne!(
        try_git(&mac, &["config", "--get", "remote.mini.pushurl"])
            .await
            .code,
        0
    );
    init_repo(&mac, id, &[peer], false).await;
    assert_eq!(sh(&mac, &["config", "remote.mini.pushurl"]).await, NO_PUSH);
    assert_eq!(
        sh(&mac, &["config", "--get-all", "remote.mini.fetch"]).await,
        MINI_FETCH
    );
    assert_eq!(
        sh(&mac, &["config", "remote.mini.tagOpt"]).await,
        "--no-tags"
    );
}

// describe("sweepTmpPacks")

#[tokio::test]
async fn a_killed_fetchs_partial_packs_go_a_stale_one_goes_a_strangers_fresh_one_stays() {
    let (_t, root) = tmp();
    let r = repo(&root, "sweep").await;
    let packs = join(&r, ".git/objects/pack");
    mkdir(&packs);
    for n in [
        "tmp_pack_stale",
        "tmp_pack_fresh",
        "tmp_pack_ours",
        "tmp_idx_ours",
        "pack-real.pack",
    ] {
        write(&join(&packs, n), "x");
    }
    let old = SystemTime::now() - Duration::from_millis((TMP_PACK_STALE_MS + 60_000) as u64);
    utimes(&join(&packs, "tmp_pack_stale"), old);
    // no fetch of ours failed: only the stale one goes
    assert_eq!(
        sweep_tmp_packs(&r, None, now_ms()).await,
        s(&["tmp_pack_stale"])
    );
    // a fetch of ours that saw `fresh` before it started, then failed: what
    // appeared during it goes
    let mut gone = sweep_tmp_packs(&r, Some(&s(&["tmp_pack_fresh"])), now_ms()).await;
    gone.sort();
    assert_eq!(gone, s(&["tmp_idx_ours", "tmp_pack_ours"]));
    let mut left: Vec<String> = std::fs::read_dir(&packs)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, s(&["pack-real.pack", "tmp_pack_fresh"]));
}

// describe("fetch and fast-forward")

fn moved(branch: &str, from: &str, to: &str, peer: &str) -> Moved {
    Moved {
        branch: branch.into(),
        from: from.into(),
        to: to.into(),
        peer: peer.into(),
    }
}

fn mini() -> Vec<String> {
    s(&["mini"])
}

#[tokio::test]
async fn a_clean_branch_behind_its_peer_fast_forwards() {
    let (_t, root) = tmp();
    let p = pair(&root, "ff").await;
    let before = sh(&p.mac, &["rev-parse", "HEAD"]).await;
    let tip = commit(&p.mini, "b.txt", "b\n").await;
    assert_eq!(fetch(&p).await, FetchOutcome::Ok);
    let r = fast_forward(&p.mac, &mini(), false).await;
    assert_eq!(r.moved, vec![moved("main", &before, &tip, "mini")]);
    assert_eq!(sh(&p.mac, &["rev-parse", "HEAD"]).await, tip);
}

#[tokio::test]
async fn a_branch_runs_run_branch_on_the_peer_is_not_fetched_and_not_fast_forwarded() {
    let (_t, root) = tmp();
    let p = pair(&root, "runs").await;
    // the same run branch on both sides, the peer's ahead: neither is touched
    sh(&p.mac, &["branch", "run/x-ab12"]).await;
    sh(&p.mini, &["branch", "run/x-ab12"]).await;
    sh(&p.mini, &["checkout", "-q", "-b", "run/y-cd34"]).await;
    commit(&p.mini, "y.txt", "y\n").await;
    sh(&p.mini, &["checkout", "-q", "run/x-ab12"]).await;
    commit(&p.mini, "x.txt", "x\n").await;
    sh(&p.mini, &["checkout", "-q", "main"]).await;
    let mine = sh(&p.mac, &["rev-parse", "run/x-ab12"]).await;
    assert_eq!(fetch(&p).await, FetchOutcome::Ok);
    assert!(!has_ref(&p.mac, "refs/remotes/mini/run/y-cd34").await);
    assert!(!has_ref(&p.mac, "refs/remotes/mini/run/x-ab12").await);
    assert_eq!(
        sh(&p.mac, &["rev-parse", "refs/remotes/mini/main"]).await,
        sh(&p.mini, &["rev-parse", "main"]).await
    );
    let r = fast_forward(&p.mac, &mini(), false).await;
    assert_eq!(r.moved, vec![]);
    assert_eq!(r.peer_only, vec![]);
    assert_eq!(sh(&p.mac, &["rev-parse", "run/x-ab12"]).await, mine);
}

#[tokio::test]
async fn the_gates_upload_pack_flag_hides_run_even_from_a_fetch_without_the_negative_refspec() {
    let (_t, root) = tmp();
    let p = pair(&root, "runs-hide").await;
    sh(&p.mini, &["branch", "run/z-9f9f"]).await;
    let upload = format!("git -c {HIDE_RUNS} upload-pack");
    let r = try_git(
        &p.mac,
        &[
            "fetch",
            "-q",
            "--upload-pack",
            &upload,
            &p.mini,
            "+refs/heads/*:refs/remotes/old/*",
        ],
    )
    .await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(
        sh(&p.mac, &["rev-parse", "refs/remotes/old/main"]).await,
        sh(&p.mini, &["rev-parse", "main"]).await
    );
    assert!(!has_ref(&p.mac, "refs/remotes/old/run/z-9f9f").await);
}

#[tokio::test]
async fn a_stale_run_remote_ref_from_before_the_refspec_is_ignored_all_the_same() {
    let (_t, root) = tmp();
    let p = pair(&root, "runs-stale").await;
    let head = sh(&p.mac, &["rev-parse", "HEAD"]).await;
    sh(
        &p.mac,
        &["update-ref", "refs/remotes/mini/run/old-ef56", &head],
    )
    .await;
    assert_eq!(fast_forward(&p.mac, &mini(), false).await.peer_only, vec![]);
}

#[tokio::test]
async fn a_dirty_tree_keeps_its_branch_where_it_is() {
    let (_t, root) = tmp();
    let p = pair(&root, "dirty-ff").await;
    let before = sh(&p.mac, &["rev-parse", "HEAD"]).await;
    commit(&p.mini, "b.txt", "b\n").await;
    write(&join(&p.mac, "a.txt"), "local edit\n");
    fetch(&p).await;
    assert_eq!(fast_forward(&p.mac, &mini(), false).await.moved, vec![]);
    assert_eq!(sh(&p.mac, &["rev-parse", "HEAD"]).await, before);
}

#[tokio::test]
async fn mid_rebase_nothing_moves() {
    let (_t, root) = tmp();
    let p = pair(&root, "busy").await;
    commit(&p.mini, "b.txt", "b\n").await;
    fetch(&p).await;
    write(
        &join(&p.mac, ".git/MERGE_HEAD"),
        "0000000000000000000000000000000000000000\n",
    );
    assert_eq!(fast_forward(&p.mac, &mini(), false).await.moved, vec![]);
}

#[tokio::test]
async fn a_real_rebase_stopped_on_a_conflict_blocks_the_move_even_by_compare_and_swap() {
    let (_t, root) = tmp();
    let mac = repo(&root, "realrebase-mac").await;
    sh(&mac, &["checkout", "-q", "-b", "other"]).await;
    commit(&mac, "a.txt", "other-change\n").await;
    sh(&mac, &["checkout", "-q", "main"]).await;
    let pre_rebase = commit(&mac, "a.txt", "main-change\n").await;
    let mini_dir = join(&root, "realrebase-mini");
    clone(&mac, &mini_dir).await;
    ident(&mini_dir).await;
    commit(&mini_dir, "b.txt", "b\n").await; // the peer's main strictly ahead: ff-eligible
    let to_mini = Peer::local("mini", &root);
    init_repo(
        &mac,
        "realrebase-mini",
        std::slice::from_ref(&to_mini),
        false,
    )
    .await;
    assert_ne!(try_git(&mac, &["rebase", "other"]).await.code, 0); // stopped on the conflict
    assert_ne!(
        try_git(&mac, &["symbolic-ref", "-q", "--short", "HEAD"])
            .await
            .code,
        0
    ); // detached
    assert!(is_busy(&mac).await); // .git/rebase-merge present
    assert_eq!(sh(&mac, &["rev-parse", "main"]).await, pre_rebase);
    fetch_peer(&mac, "realrebase-mini", &to_mini, &[]).await;
    let r = fast_forward(&mac, &mini(), false).await;
    assert_eq!(r.moved, vec![]);
    assert_eq!(sh(&mac, &["rev-parse", "main"]).await, pre_rebase);
    try_git(&mac, &["rebase", "--abort"]).await;
}

#[tokio::test]
async fn diverged_is_reported_and_nothing_moves() {
    let (_t, root) = tmp();
    let p = pair(&root, "div").await;
    commit(&p.mini, "b.txt", "b\n").await;
    let mine = commit(&p.mac, "c.txt", "c\n").await;
    fetch(&p).await;
    let r = fast_forward(&p.mac, &mini(), false).await;
    assert_eq!(r.moved, vec![]);
    assert_eq!(
        r.diverged,
        vec![PeerBranch {
            branch: "main".into(),
            peer: "mini".into(),
            ahead: 1,
            behind: 1
        }]
    );
    assert_eq!(sh(&p.mac, &["rev-parse", "HEAD"]).await, mine);
}

#[tokio::test]
async fn a_branch_that_is_not_checked_out_moves_by_compare_and_swap_even_with_a_dirty_tree() {
    let (_t, root) = tmp();
    let p = pair(&root, "side").await;
    sh(&p.mac, &["branch", "feat/x"]).await;
    sh(&p.mini, &["fetch", "-q", "mac"]).await;
    sh(
        &p.mini,
        &["checkout", "-q", "-b", "feat/x", "refs/remotes/mac/feat/x"],
    )
    .await;
    let tip = commit(&p.mini, "x.txt", "x\n").await;
    write(&join(&p.mac, "a.txt"), "dirty\n");
    fetch(&p).await;
    let r = fast_forward(&p.mac, &mini(), false).await;
    let branches: Vec<&str> = r.moved.iter().map(|m| m.branch.as_str()).collect();
    assert_eq!(branches, ["feat/x"]);
    assert_eq!(sh(&p.mac, &["rev-parse", "feat/x"]).await, tip);
}

#[tokio::test]
async fn a_branch_checked_out_in_a_linked_worktree_stays_put_and_dry_does_not_offer_it_either() {
    let (_t, root) = tmp();
    let p = pair(&root, "linked").await;
    sh(&p.mac, &["branch", "feat/wt"]).await;
    sh(
        &p.mac,
        &[
            "worktree",
            "add",
            "-q",
            &join(&root, "linked-wt"),
            "feat/wt",
        ],
    )
    .await;
    let mine = sh(&p.mac, &["rev-parse", "feat/wt"]).await;
    sh(&p.mini, &["fetch", "-q", "mac"]).await;
    sh(
        &p.mini,
        &[
            "checkout",
            "-q",
            "-b",
            "feat/wt",
            "refs/remotes/mac/feat/wt",
        ],
    )
    .await;
    commit(&p.mini, "wt.txt", "wt\n").await;
    fetch(&p).await;
    let dry = fast_forward(&p.mac, &mini(), true).await;
    assert_eq!(dry.would, Some(vec![]));
    let r = fast_forward(&p.mac, &mini(), false).await;
    assert_eq!(r.moved, vec![]);
    assert_eq!(r.diverged, vec![]);
    assert_eq!(sh(&p.mac, &["rev-parse", "feat/wt"]).await, mine);
}

#[tokio::test]
async fn a_branch_only_the_peer_has_is_listed_not_created() {
    let (_t, root) = tmp();
    let p = pair(&root, "only").await;
    sh(&p.mini, &["checkout", "-q", "-b", "peer-only"]).await;
    commit(&p.mini, "p.txt", "p\n").await;
    fetch(&p).await;
    let r = fast_forward(&p.mac, &mini(), false).await;
    assert_eq!(
        r.peer_only,
        vec![PeerOnly {
            peer: "mini".into(),
            branch: "peer-only".into()
        }]
    );
    assert!(!has_ref(&p.mac, "refs/heads/peer-only").await);
}

#[tokio::test]
async fn dry_reports_what_would_move_and_moves_nothing() {
    let (_t, root) = tmp();
    let p = pair(&root, "dryff").await;
    let before = sh(&p.mac, &["rev-parse", "HEAD"]).await;
    let tip = commit(&p.mini, "b.txt", "b\n").await;
    fetch(&p).await;
    let r = fast_forward(&p.mac, &mini(), true).await;
    assert_eq!(r.moved, vec![]);
    assert_eq!(
        r.would,
        Some(vec![Would {
            branch: "main".into(),
            to: tip,
            peer: "mini".into()
        }])
    );
    assert_eq!(sh(&p.mac, &["rev-parse", "HEAD"]).await, before);
}

#[tokio::test]
async fn a_peer_without_the_repo_is_missing_not_an_error() {
    let (_t, root) = tmp();
    let mac = repo(&root, "lonely").await;
    let ghost = Peer::local("gpd", &join(&root, "nowhere"));
    init_repo(&mac, "lonely", std::slice::from_ref(&ghost), false).await;
    assert_eq!(
        fetch_peer(&mac, "lonely", &ghost, &[]).await,
        FetchOutcome::Missing
    );
}

#[tokio::test]
async fn a_repo_with_no_peer_remote_configured_still_fetches_by_url_and_adds_no_remote() {
    let (_t, root) = tmp();
    let mac = repo(&root, "nopeer-mac").await;
    let mini_dir = join(&root, "nopeer-mini");
    clone(&mac, &mini_dir).await;
    ident(&mini_dir).await;
    let tip = commit(&mini_dir, "b.txt", "b\n").await;
    // init_repo skipped on purpose: dry mode never runs it, and the fetch
    // must still work with no remote configured at all.
    assert_ne!(
        try_git(&mac, &["config", "--get-regexp", "remote\\."])
            .await
            .code,
        0
    );
    let to_mini = Peer::local("mini", &root);
    assert_eq!(
        fetch_peer(&mac, "nopeer-mini", &to_mini, &[]).await,
        FetchOutcome::Ok
    );
    assert_eq!(
        sh(&mac, &["rev-parse", "refs/remotes/mini/main"]).await,
        tip
    );
    assert_ne!(
        try_git(&mac, &["config", "--get-regexp", "remote\\."])
            .await
            .code,
        0
    );
}

#[tokio::test]
async fn the_peers_wip_arrives_and_is_pruned_once_the_peer_is_clean() {
    let (_t, root) = tmp();
    let p = pair(&root, "wipx").await;
    write(&join(&p.mini, "a.txt"), "half done\n");
    write(&join(&p.mini, "new.txt"), "untracked\n");
    snap_as(&p.mini, "mini").await;
    fetch(&p).await;
    let w = peer_wips(&p.mac, &mini()).await;
    assert_eq!(w.len(), 1);
    assert_eq!(
        (w[0].peer.as_str(), w[0].branch.as_str(), w[0].files),
        ("mini", "main", 2)
    );
    assert_eq!(
        w[0].paths,
        Some(vec![
            PeerWipPath {
                status: "M".into(),
                path: "a.txt".into()
            },
            PeerWipPath {
                status: "A".into(),
                path: "new.txt".into()
            }
        ])
    );
    sh(&p.mini, &["checkout", "--", "a.txt"]).await;
    std::fs::remove_file(join(&p.mini, "new.txt")).unwrap();
    snap_as(&p.mini, "mini").await;
    fetch(&p).await;
    assert_eq!(peer_wips(&p.mac, &mini()).await, vec![]);
}

/// Two clones of a third repo, their origin, wired as peers under one id
/// in two roots: the shape the Mac and the mini actually have.
struct Triangle {
    up: String,
    mac: String,
    mini: String,
    to_mac: Peer,
    opts: PassOptions,
}

async fn triangle(root: &str, name: &str) -> Triangle {
    let up = repo(root, &format!("{name}-up")).await;
    let id = "repo";
    let side = |s: &str| join(&join(root, &format!("{name}-{s}")), id);
    let (mac, mini) = (side("mac"), side("mini"));
    for d in [&mac, &mini] {
        clone(&up, d).await;
        ident(d).await;
    }
    let to_mac = Peer::local("mac", &join(root, &format!("{name}-mac")));
    init_repo(&mini, id, std::slice::from_ref(&to_mac), false).await;
    let opts = PassOptions {
        self_name: "mini".into(),
        peers: vec![to_mac.clone()],
        root: join(root, &format!("{name}-mini")),
        ..Default::default()
    };
    Triangle {
        up,
        mac,
        mini,
        to_mac,
        opts,
    }
}

async fn ahead_of_upstream(cwd: &str) -> u64 {
    sh(cwd, &["rev-list", "--count", "@{u}..HEAD"])
        .await
        .parse()
        .unwrap()
}

fn up(r: &str, from: &str, to: &str, peer: &str) -> Upstream {
    Upstream {
        r#ref: r.into(),
        from: from.into(),
        to: to.into(),
        peer: peer.into(),
    }
}

async fn pass(id: &str, opts: &PassOptions) -> PeerState {
    sync_repo(id, Arc::new(opts.clone()), Arc::new(PassSeen::default())).await
}

// describe("origin tracking refs follow the peer's")

#[tokio::test]
async fn a_branch_the_pass_brought_in_is_not_unpushed_against_an_origin_this_clone_never_fetched() {
    let (_t, root) = tmp();
    let t = triangle(&root, "upff").await;
    let old = sh(&t.mini, &["rev-parse", "origin/main"]).await;
    commit(&t.up, "b.txt", "b\n").await;
    let tip = commit(&t.up, "c.txt", "c\n").await;
    sh(&t.mac, &["pull", "-q", "--ff-only"]).await;
    let st = pass("repo", &t.opts).await;
    assert_eq!(st.moved, vec![moved("main", &old, &tip, "mac")]);
    assert_eq!(
        st.upstreams,
        Some(vec![up("origin/main", &old, &tip, "mac")])
    );
    assert_eq!(sh(&t.mini, &["rev-parse", "origin/main"]).await, tip);
    assert_eq!(ahead_of_upstream(&t.mini).await, 0);
    // nothing left to carry: the next pass reports no upstream move
    assert_eq!(pass("repo", &t.opts).await.upstreams, None);
}

#[tokio::test]
async fn the_peers_origin_tip_is_fetched_when_this_clone_lacks_it_and_only_that_ref() {
    let (_t, root) = tmp();
    let t = triangle(&root, "upfetch").await;
    commit(&t.mini, "mine.txt", "mine\n").await; // ahead of origin here, so the upstream is looked at
    let tip = commit(&t.up, "b.txt", "b\n").await;
    sh(&t.up, &["branch", "elsewhere"]).await;
    sh(&t.mac, &["fetch", "-q"]).await; // the peer knows origin moved, but never pulled
    let old = sh(&t.mini, &["rev-parse", "origin/main"]).await;
    assert_eq!(
        advance_upstreams(&t.mini, "repo", &t.to_mac, &[], false, &[]).await,
        vec![up("origin/main", &old, &tip, "mac")]
    );
    assert_eq!(sh(&t.mini, &["rev-parse", "origin/main"]).await, tip);
    assert!(!has_ref(&t.mini, "refs/remotes/origin/elsewhere").await);
}

#[tokio::test]
async fn an_origin_fetched_here_more_recently_than_the_peers_is_never_moved_back() {
    let (_t, root) = tmp();
    let t = triangle(&root, "upfresh").await;
    commit(&t.up, "b.txt", "b\n").await;
    sh(&t.mac, &["fetch", "-q"]).await;
    let fresher = commit(&t.up, "c.txt", "c\n").await;
    sh(&t.mini, &["fetch", "-q"]).await;
    commit(&t.mini, "mine.txt", "mine\n").await;
    assert_eq!(
        advance_upstreams(&t.mini, "repo", &t.to_mac, &[], false, &[]).await,
        vec![]
    );
    assert_eq!(sh(&t.mini, &["rev-parse", "origin/main"]).await, fresher);
}

#[tokio::test]
async fn a_peer_origin_with_unrelated_history_moves_nothing() {
    let (_t, root) = tmp();
    let t = triangle(&root, "upother").await;
    let other = repo(&root, "upother-elsewhere").await;
    commit(&other, "z.txt", "z\n").await;
    sh(&t.mac, &["remote", "set-url", "origin", &other]).await;
    sh(
        &t.mac,
        &[
            "fetch",
            "-q",
            "--force",
            "origin",
            "+refs/heads/main:refs/remotes/origin/main",
        ],
    )
    .await;
    commit(&t.mini, "mine.txt", "mine\n").await;
    let old = sh(&t.mini, &["rev-parse", "origin/main"]).await;
    assert_eq!(
        advance_upstreams(&t.mini, "repo", &t.to_mac, &[], false, &[]).await,
        vec![]
    );
    assert_eq!(sh(&t.mini, &["rev-parse", "origin/main"]).await, old);
}

#[tokio::test]
async fn a_branch_level_with_its_upstream_asks_the_peer_nothing_and_dry_moves_nothing() {
    let (_t, root) = tmp();
    let t = triangle(&root, "upquiet").await;
    commit(&t.up, "b.txt", "b\n").await;
    sh(&t.mac, &["pull", "-q", "--ff-only"]).await;
    let old = sh(&t.mini, &["rev-parse", "origin/main"]).await;
    // level: not ahead, so origin is left to this clone's own fetch
    assert_eq!(
        advance_upstreams(&t.mini, "repo", &t.to_mac, &[], false, &[]).await,
        vec![]
    );
    commit(&t.mini, "mine.txt", "mine\n").await;
    assert_eq!(
        advance_upstreams(&t.mini, "repo", &t.to_mac, &[], true, &[]).await,
        vec![]
    );
    assert_eq!(sh(&t.mini, &["rev-parse", "origin/main"]).await, old);
}

#[tokio::test]
async fn a_branch_following_another_remote_a_fork_gets_that_remotes_ref_a_peer_remotes_is_left_alone()
 {
    let (_t, root) = tmp();
    let t = triangle(&root, "upfork").await;
    let fork = join(&root, "upfork-fork.git");
    let r = git_in(None, &["clone", "-q", "--bare", &t.up, &fork], &[]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    for side in [&t.mac, &t.mini] {
        sh(side, &["remote", "add", "fork", &fork]).await;
        sh(side, &["fetch", "-q", "fork"]).await;
    }
    // the Mac pushed its work to the fork; the mini has the commit but an
    // old fork ref
    let tip = commit(&t.mac, "mine.txt", "mine\n").await;
    sh(&t.mac, &["push", "-q", "fork", "main:main"]).await;
    sh(&t.mini, &["fetch", "-q", "mac", "main"]).await;
    sh(&t.mini, &["merge", "-q", "--ff-only", "mac/main"]).await;
    let old = sh(&t.mini, &["rev-parse", "fork/main"]).await;
    sh(&t.mini, &["branch", "-q", "-u", "fork/main"]).await;
    let peers = s(&["mac"]);
    assert_eq!(
        advance_upstreams(&t.mini, "repo", &t.to_mac, &[], false, &peers).await,
        vec![up("fork/main", &old, &tip, "mac")]
    );
    assert_eq!(ahead_of_upstream(&t.mini).await, 0);
    // following the peer's own remote: nothing to ask the peer
    commit(&t.mini, "more.txt", "more\n").await;
    sh(&t.mini, &["branch", "-q", "-u", "mac/main"]).await;
    assert_eq!(
        advance_upstreams(&t.mini, "repo", &t.to_mac, &[], false, &peers).await,
        vec![]
    );
}

#[tokio::test]
async fn a_peer_branch_named_origin_main_never_stands_in_for_the_peers_origin() {
    let (_t, root) = tmp();
    let t = triangle(&root, "upname").await;
    sh(&t.mac, &["checkout", "-q", "-b", "origin/main"]).await;
    commit(&t.mac, "decoy.txt", "decoy\n").await;
    commit(&t.mini, "mine.txt", "mine\n").await;
    let old = sh(&t.mini, &["rev-parse", "refs/remotes/origin/main"]).await;
    assert_eq!(
        advance_upstreams(&t.mini, "repo", &t.to_mac, &[], false, &[]).await,
        vec![]
    );
    assert_eq!(
        sh(&t.mini, &["rev-parse", "refs/remotes/origin/main"]).await,
        old
    );
}

// describe("gateCommand")

const HOME: &str = "/home/eric";
const ROOT_ABS: &str = "/home/eric/dev";

fn pack(path: &str) -> Result<GateCommand, String> {
    Ok(GateCommand::UploadPack {
        path: path.into(),
        mirror: None,
    })
}

fn served_as() -> Result<GateCommand, String> {
    Err(SEED_SERVED_AS.into())
}

#[test]
fn git_upload_pack_under_the_root_home_relative_or_absolute() {
    assert_eq!(
        gate_command("git-upload-pack 'dev/São Paulo'", ROOT_ABS, HOME),
        pack("/home/eric/dev/São Paulo")
    );
    assert_eq!(
        gate_command("git-upload-pack '/home/eric/dev/a'", ROOT_ABS, HOME),
        pack("/home/eric/dev/a")
    );
}

#[test]
fn a_seed_is_answered_with_canopys_mirror_of_it_and_nothing_else_in_the_seeds_folder_is() {
    let mirror = Ok(GateCommand::UploadPack {
        path: "/home/eric/dev/.canopy-mirrors/coin/.git".into(),
        mirror: Some("coin".into()),
    });
    assert_eq!(
        gate_command("git-upload-pack 'dev/_incubator/coin'", ROOT_ABS, HOME),
        mirror
    );
    assert_eq!(
        gate_command(
            "git-upload-pack '/home/eric/dev/_incubator/coin/.git/'",
            ROOT_ABS,
            HOME
        ),
        mirror
    );
    for p in [
        "dev/_incubator",
        "dev/_incubator/",
        "dev/_incubator/coin/src",
        "dev/_incubator/coin/.git/config",
        "dev/_incubator/.hidden",
        "dev/_incubator/coin.git",
    ] {
        assert_eq!(
            gate_command(&format!("git-upload-pack '{p}'"), ROOT_ABS, HOME),
            served_as(),
            "{p}"
        );
    }
    // a mirror is reached only through its seed's name, never by its own path
    for p in [
        "dev/.canopy-mirrors",
        "dev/.canopy-mirrors/coin",
        "dev/.canopy-mirrors/coin/.git",
    ] {
        assert_eq!(
            gate_command(&format!("git-upload-pack '{p}'"), ROOT_ABS, HOME),
            served_as(),
            "{p}"
        );
    }
}

#[test]
fn refuses_paths_outside_the_root_and_other_git_commands() {
    for line in [
        "git-upload-pack 'dev/../.ssh'",
        "git-upload-pack '/etc'",
        "git-receive-pack 'dev/a'",
        "sh -c id",
        "git-upload-pack 'dev/a'; id",
    ] {
        assert!(gate_command(line, ROOT_ABS, HOME).is_err(), "{line}");
    }
}

#[test]
fn the_three_queries() {
    assert_eq!(
        gate_command("'canopy-peer' 'list'", ROOT_ABS, HOME),
        Ok(GateCommand::List)
    );
    assert_eq!(
        gate_command("'canopy-peer' 'seeds' 'a/b'", ROOT_ABS, HOME),
        Ok(GateCommand::Seeds { id: "a/b".into() })
    );
    assert_eq!(
        gate_command("'canopy-peer' 'seed' 'a/b' '.env'", ROOT_ABS, HOME),
        Ok(GateCommand::Seed {
            id: "a/b".into(),
            file: ".env".into()
        })
    );
    assert!(gate_command("'canopy-peer' 'seed' 'a/b'", ROOT_ABS, HOME).is_err());
}

#[tokio::test]
async fn a_symlink_under_the_root_that_points_outside_it_is_refused_even_though_it_exists() {
    let (_t, root) = tmp();
    let ws = join(&root, "gate-escape-ws");
    mkdir(&ws);
    let outside = join(&root, "gate-escape-outside");
    git_in(None, &["init", "-q", &outside], &[]).await;
    let link = join(&ws, "link");
    symlink(&outside, &link);
    assert!(gate_command(&format!("git-upload-pack '{link}'"), &ws, HOME).is_err());
}

#[tokio::test]
async fn a_path_that_doesnt_exist_but_whose_git_suffixed_sibling_is_a_symlink_outside_the_root_is_refused_enter_repos_own_suffix_probing()
 {
    let (_t, root) = tmp();
    let ws = join(&root, "gate-escape-ws2");
    mkdir(&ws);
    let outside = join(&root, "gate-escape-outside2");
    git_in(None, &["init", "-q", &outside], &[]).await;
    let path = join(&ws, "x"); // never made
    symlink(&outside, &format!("{path}.git"));
    assert!(gate_command(&format!("git-upload-pack '{path}'"), &ws, HOME).is_err());
}

#[tokio::test]
async fn accepts_a_real_repo_directly_under_the_root_checked_by_real_path() {
    let (_t, root) = tmp();
    let ws = join(&root, "gate-accept-ws");
    let a = join(&ws, "a");
    init(&a).await;
    assert_eq!(
        gate_command(&format!("git-upload-pack '{a}'"), &ws, HOME),
        pack(&a)
    );
}

#[test]
fn a_directory_under_the_root_whose_git_is_a_gitfile_pointing_outside_it_is_refused() {
    let (_t, root) = tmp();
    let ws = join(&root, "gate-gitfile-ws");
    let outside_git_dir = join(&root, "gate-gitfile-outside/.git");
    mkdir(&outside_git_dir);
    let x = join(&ws, "x");
    mkdir(&x);
    write(&join(&x, ".git"), &format!("gitdir: {outside_git_dir}\n"));
    assert!(gate_command(&format!("git-upload-pack '{x}'"), &ws, HOME).is_err());
    // asked for as the gitfile itself, which enter_repo opens and follows
    assert!(gate_command(&format!("git-upload-pack '{x}/.git'"), &ws, HOME).is_err());
}

#[test]
fn a_directory_under_the_root_whose_gitfile_points_at_a_repo_inside_it_is_accepted() {
    let (_t, root) = tmp();
    let ws = join(&root, "gate-gitfile-ws2");
    let real_git_dir = join(&ws, "real/.git");
    mkdir(&real_git_dir);
    let x = join(&ws, "x");
    mkdir(&x);
    write(&join(&x, ".git"), &format!("gitdir: {real_git_dir}\n"));
    assert_eq!(
        gate_command(&format!("git-upload-pack '{x}'"), &ws, HOME),
        pack(&x)
    );
}

#[test]
fn a_gitdir_under_the_root_whose_commondir_points_outside_it_is_refused() {
    let (_t, root) = tmp();
    let ws = join(&root, "gate-commondir-ws");
    let wt_git_dir = join(&ws, "main/.git/worktrees/wt");
    mkdir(&wt_git_dir);
    let outside = join(&root, "gate-commondir-outside");
    mkdir(&outside);
    write(&join(&wt_git_dir, "commondir"), &format!("{outside}\n"));
    let checkout = join(&ws, "checkout");
    mkdir(&checkout);
    write(&join(&checkout, ".git"), &format!("gitdir: {wt_git_dir}\n"));
    assert!(gate_command(&format!("git-upload-pack '{checkout}'"), &ws, HOME).is_err());
}

#[tokio::test]
async fn a_real_git_worktree_add_under_the_root_is_refused_peer_sync_leaves_linked_worktrees_alone()
{
    let (_t, root) = tmp();
    let ws = join(&root, "gate-worktree-ws");
    mkdir(&ws);
    let main = join(&ws, "main");
    init(&main).await;
    ident(&main).await;
    commit(&main, "a.txt", "one\n").await;
    let wt = join(&ws, "wt");
    sh(&main, &["worktree", "add", "-q", "-b", "feat", &wt]).await;
    assert_eq!(
        gate_command(&format!("git-upload-pack '{wt}'"), &ws, HOME),
        Err(WORKTREE_NOT_SERVED.into())
    );
}

/// The "ws" workspace of the serve and gate cases: group/a with a commit
/// and a GitHub origin, a repo nested in it, and an empty repo b.
async fn ws_of(root: &str) -> String {
    let ws = join(root, "ws");
    mkdir(&join(&ws, "group"));
    let a = join(&ws, "group/a");
    init(&a).await;
    ident(&a).await;
    commit(&a, "r.txt", "r\n").await;
    sh(&a, &["remote", "add", "origin", "git@github.com:x/a.git"]).await;
    git_in(None, &["init", "-q", &join(&a, "vendor/inner")], &[]).await;
    git_in(None, &["init", "-q", &join(&ws, "b")], &[]).await;
    ws
}

fn listing(id: &str, origin: Option<&str>) -> PeerListing {
    PeerListing {
        id: id.into(),
        origin: origin.map(String::from),
    }
}

// describe("serve")

#[tokio::test]
async fn list_finds_repos_with_their_origin_not_below_a_repo() {
    let (_t, root) = tmp();
    let ws = ws_of(&root).await;
    assert_eq!(
        serve_list(&ws, 4.0).await,
        vec![
            listing("b", None),
            listing("group/a", Some("git@github.com:x/a.git"))
        ]
    );
}

#[tokio::test]
async fn seeds_lists_only_ignored_allowlisted_files_seed_refuses_anything_else() {
    let (_t, root) = tmp();
    let ws = ws_of(&root).await;
    let a = join(&ws, "group/a");
    write(&join(&a, ".gitignore"), ".env\nsecret.key\n");
    write(&join(&a, ".env"), "A=1\n");
    write(&join(&a, "secret.key"), "k\n");
    write(&join(&a, "tracked.env"), "t\n");
    let env = s(&[".env"]);
    assert_eq!(serve_seeds(&ws, "group/a", &env).await, Ok(s(&[".env"])));
    assert_eq!(
        serve_seed(&ws, "group/a", ".env", &env).await,
        Ok(b"A=1\n".to_vec())
    );
    assert!(
        serve_seed(&ws, "group/a", "secret.key", &env)
            .await
            .is_err()
    );
    assert!(
        serve_seed(&ws, "group/a", "../../../etc/passwd", &env)
            .await
            .is_err()
    );
    assert!(serve_seed(&ws, "../..", ".env", &env).await.is_err());
}

#[tokio::test]
async fn a_symlinked_repo_inside_the_root_that_points_outside_it_is_refused_by_safe_id() {
    let (_t, root) = tmp();
    let ws = join(&root, "safeid-escape-ws");
    mkdir(&ws);
    let outside = join(&root, "safeid-escape-outside");
    git_in(None, &["init", "-q", &outside], &[]).await;
    symlink(&outside, &join(&ws, "link"));
    assert_eq!(safe_id(&ws, "link"), None);
    assert!(serve_seeds(&ws, "link", &s(&[".env"])).await.is_err());
}

#[tokio::test]
async fn a_repo_id_whose_git_is_a_gitfile_pointing_outside_the_root_is_refused_by_safe_id() {
    let (_t, root) = tmp();
    let ws = join(&root, "safeid-gitfile-ws");
    let outside_git_dir = join(&root, "safeid-gitfile-outside/.git");
    mkdir(&outside_git_dir);
    let x = join(&ws, "x");
    mkdir(&x);
    write(&join(&x, ".git"), &format!("gitdir: {outside_git_dir}\n"));
    assert_eq!(safe_id(&ws, "x"), None);
    assert!(serve_seeds(&ws, "x", &s(&[".env"])).await.is_err());
}

// describe("clone and seed")

fn cloned(c: &[&str]) -> Cloned {
    Cloned {
        cloned: s(c),
        failed: vec![],
    }
}

#[tokio::test]
async fn a_repo_only_the_peer_has_is_cloned_origin_copied_other_peers_added_env_seeded_once() {
    let (_t, root) = tmp();
    let theirs = join(&root, "theirs");
    let src = join(&theirs, "proj");
    init(&src).await;
    ident(&src).await;
    commit(&src, ".gitignore", ".env\n").await;
    sh(
        &src,
        &["remote", "add", "origin", "git@github.com:x/proj.git"],
    )
    .await;
    write(&join(&src, ".env"), "TOKEN=1\n");
    let ours = join(&root, "ours");
    mkdir(&ours);
    let peer = Peer::local("mini", &theirs);
    let other = Peer::local("gpd", &join(&root, "gpd-none"));
    let env = s(&[".env"]);
    let r = clone_missing(&ours, &[peer.clone(), other], &env, false, &[], None).await;
    assert_eq!(r, cloned(&["proj"]));
    let here = join(&ours, "proj");
    assert_eq!(
        sh(&here, &["remote", "get-url", "origin"]).await,
        "git@github.com:x/proj.git"
    );
    assert_eq!(sh(&here, &["config", "remote.gpd.pushurl"]).await, NO_PUSH);
    assert_eq!(read(&join(&here, ".env")), "TOKEN=1\n");
    let mode = std::fs::symlink_metadata(join(&here, ".env"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    // a later seed never overwrites
    write(&join(&here, ".env"), "MINE=1\n");
    assert_eq!(
        seed_repo(&here, "proj", &[peer], &env, false).await,
        Vec::<String>::new()
    );
    assert_eq!(read(&join(&here, ".env")), "MINE=1\n");
}

#[tokio::test]
async fn peer_repos_outside_the_peers_globs_are_not_cloned_dry_clones_nothing() {
    let (_t, root) = tmp();
    let theirs = join(&root, "theirs2");
    let src = join(&theirs, "proj");
    init(&src).await;
    ident(&src).await;
    commit(&src, "a.txt", "one\n").await;
    let ours = join(&root, "ours2");
    mkdir(&ours);
    let peer = Peer {
        repos: Some(s(&["other/*"])),
        ..Peer::local("mini", &theirs)
    };
    let env = s(&[".env"]);
    assert_eq!(
        clone_missing(&ours, std::slice::from_ref(&peer), &env, false, &[], None).await,
        cloned(&[])
    );
    let all = Peer {
        repos: None,
        ..peer
    };
    assert_eq!(
        clone_missing(&ours, &[all], &env, true, &[], None)
            .await
            .cloned,
        s(&["proj"])
    );
    assert!(!exists(&join(&ours, "proj")));
}

// describe("a peer's listing is untrusted")

async fn one_commit_repo(dir: &str) {
    init(dir).await;
    ident(dir).await;
    commit(dir, "a.txt", "one\n").await;
}

#[tokio::test]
async fn a_listed_repo_named_like_a_flag_is_skipped_never_reaching_join_root_id() {
    let (_t, root) = tmp();
    let theirs = join(&root, "theirs-flag");
    for name in ["ok", "-evil"] {
        one_commit_repo(&join(&theirs, name)).await;
    }
    let ours = join(&root, "ours-flag");
    mkdir(&ours);
    let r = clone_missing(
        &ours,
        &[Peer::local("mini", &theirs)],
        &s(&[".env"]),
        false,
        &[],
        None,
    )
    .await;
    assert_eq!(r.failed, vec![]);
    assert_eq!(r.cloned, s(&["ok"]));
    assert!(!exists(&join(&ours, "-evil")));
}

#[tokio::test]
async fn an_origin_url_holding_a_double_colon_is_not_added_as_a_remote_though_the_clone_itself_proceeds()
 {
    let (_t, root) = tmp();
    let theirs = join(&root, "theirs-danger");
    let (dash, ext) = (join(&theirs, "dash"), join(&theirs, "ext"));
    for src in [&dash, &ext] {
        one_commit_repo(src).await;
    }
    // Written straight into .git/config: a value git's own CLI would
    // refuse to store this way is exactly what a hand-rolled listing from a
    // compromised peer could still send.
    for (dir, url) in [(&dash, "--evil"), (&ext, "ext::sh -c evil")] {
        let config = join(dir, ".git/config");
        let body = format!("{}[remote \"origin\"]\n\turl = {url}\n", read(&config));
        write(&config, &body);
    }
    let ours = join(&root, "ours-danger");
    mkdir(&ours);
    let mut r = clone_missing(
        &ours,
        &[Peer::local("mini", &theirs)],
        &s(&[".env"]),
        false,
        &[],
        None,
    )
    .await;
    assert_eq!(r.failed, vec![]);
    r.cloned.sort();
    assert_eq!(r.cloned, s(&["dash", "ext"]));
    for id in ["dash", "ext"] {
        assert_eq!(sh(&join(&ours, id), &["remote"]).await, "mini", "{id}");
    }
}

/// A repo under `theirs` with one commit and, when given, that origin.
async fn listed(theirs: &str, id: &str, origin: Option<&str>) {
    let src = join(theirs, id);
    one_commit_repo(&src).await;
    if let Some(o) = origin {
        sh(&src, &["remote", "add", "origin", o]).await;
    }
}

// describe("a peer's origin is kept only when it names a network remote")

#[tokio::test]
async fn a_local_path_a_bare_alias_path_or_a_file_url_clones_with_no_origin_a_forge_url_keeps_it() {
    let (_t, root) = tmp();
    let theirs = join(&root, "theirs-origin");
    for (id, origin) in [
        ("local", "/Users/ericbaruch/.claude"),
        ("alias", "qnap:/share/x"),
        ("fileurl", "file:///srv/x.git"),
        ("filehost", "file://localhost/srv/x.git"),
        ("helper", "fancy://host/o/n.git"),
        ("gh", "git@github.com:x/gh.git"),
        ("https", "https://github.com/x/h.git"),
        ("ssh", "ssh://git@forge.lan:2222/o/n.git"),
    ] {
        listed(&theirs, id, Some(origin)).await;
    }
    let ours = join(&root, "ours-origin");
    mkdir(&ours);
    let mut r = clone_missing(
        &ours,
        &[Peer::local("mini", &theirs)],
        &s(&[".env"]),
        false,
        &[],
        None,
    )
    .await;
    assert_eq!(r.failed, vec![]);
    r.cloned.sort();
    assert_eq!(
        r.cloned,
        s(&[
            "alias", "filehost", "fileurl", "gh", "helper", "https", "local", "ssh"
        ])
    );
    for id in ["local", "alias", "fileurl", "filehost", "helper"] {
        assert_eq!(sh(&join(&ours, id), &["remote"]).await, "mini", "{id}");
    }
    let origin = |id: &str| join(&ours, id);
    assert_eq!(
        sh(&origin("gh"), &["remote", "get-url", "origin"]).await,
        "git@github.com:x/gh.git"
    );
    assert_eq!(
        sh(&origin("https"), &["remote", "get-url", "origin"]).await,
        "https://github.com/x/h.git"
    );
    assert_eq!(
        sh(&origin("ssh"), &["remote", "get-url", "origin"]).await,
        "ssh://git@forge.lan:2222/o/n.git"
    );
}

#[tokio::test]
async fn serve_list_strips_the_userinfo_off_an_http_s_origin_and_leaves_an_ssh_user_alone() {
    let (_t, root) = tmp();
    let ws = join(&root, "ws-userinfo");
    listed(
        &ws,
        "tok",
        Some("https://eric:ghp_secret@github.com/x/tok.git"),
    )
    .await;
    listed(
        &ws,
        "bare",
        Some("https://ghp_secret@github.com/x/bare.git"),
    )
    .await;
    listed(&ws, "upper", Some("HTTP://u:p@forge.lan/o/upper.git")).await;
    listed(&ws, "ssh", Some("ssh://git@forge.lan/o/ssh.git")).await;
    assert_eq!(
        serve_list(&ws, 4.0).await,
        vec![
            listing("bare", Some("https://github.com/x/bare.git")),
            listing("ssh", Some("ssh://git@forge.lan/o/ssh.git")),
            listing("tok", Some("https://github.com/x/tok.git")),
            listing("upper", Some("HTTP://forge.lan/o/upper.git")),
        ]
    );
}

// describe("cloneMissing never clones inside a repo here")

#[tokio::test]
async fn a_listed_a_b_is_refused_when_a_is_a_repo_here_in_dry_and_for_real() {
    let (_t, root) = tmp();
    let theirs = join(&root, "theirs-nested");
    mkdir(&join(&theirs, "a"));
    listed(&theirs, "a/b", None).await;
    let ours = join(&root, "ours-nested");
    mkdir(&ours);
    init(&join(&ours, "a")).await;
    let peer = [Peer::local("mini", &theirs)];
    let env = s(&[".env"]);
    assert_eq!(
        clone_missing(&ours, &peer, &env, true, &[], None).await,
        cloned(&[])
    );
    assert_eq!(
        clone_missing(&ours, &peer, &env, false, &[], None).await,
        cloned(&[])
    );
    assert!(!exists(&join(&ours, "a/b")));
}

// describe("symlinks inside a repo or root are not followed")

#[tokio::test]
async fn a_symlinked_folder_inside_the_repo_is_not_followed_when_seeding() {
    let (_t, root) = tmp();
    let theirs_root = join(&root, "theirs-symlink-seed");
    let theirs = join(&theirs_root, "proj");
    init(&theirs).await;
    ident(&theirs).await;
    // A tracked file keeps "config/" from being collapsed into one entry by
    // ls-files --directory; only then is the ignored file inside it named.
    commit(&theirs, "config/tracked.txt", "keep\n").await;
    commit(&theirs, ".gitignore", "config/.env\n").await;
    write(&join(&theirs, "config/.env"), "SECRET=1\n");
    let here = join(&root, "ours-symlink-seed/proj");
    mkdir(&here);
    let outside = join(&root, "outside-symlink-seed");
    mkdir(&outside);
    symlink(&outside, &join(&here, "config")); // "config" inside the repo points outside it
    let peer = [Peer::local("mini", &theirs_root)];
    assert_eq!(
        seed_repo(&here, "proj", &peer, &s(&[".env"]), false).await,
        Vec::<String>::new()
    );
    assert!(!exists(&join(&outside, ".env")));
}

#[tokio::test]
async fn a_clone_whose_id_passes_through_a_symlinked_folder_in_root_is_skipped() {
    let (_t, root) = tmp();
    let theirs_root = join(&root, "theirs-symlink-clone");
    let nested = join(&theirs_root, "a/b/x");
    init(&nested).await;
    ident(&nested).await;
    commit(&nested, "f.txt", "one\n").await;
    let ours = join(&root, "ours-symlink-clone");
    mkdir(&join(&ours, "a"));
    let outside = join(&root, "outside-symlink-clone");
    mkdir(&outside);
    symlink(&outside, &join(&ours, "a/b")); // "a/b" inside root points outside it
    let r = clone_missing(
        &ours,
        &[Peer::local("mini", &theirs_root)],
        &s(&[".env"]),
        false,
        &[],
        None,
    )
    .await;
    assert_eq!(r, cloned(&[]));
    assert!(!exists(&join(&outside, "x")));
}

// describe("the seed temp file")

#[test]
fn wx_refuses_to_write_through_a_pre_existing_path_at_the_exact_temp_name() {
    let (_t, root) = tmp();
    let p = join(&root, "wx-exists/already-here");
    write(&p, "existing\n");
    assert!(write_new(&p, b"new\n").is_err());
    assert_eq!(read(&p), "existing\n");
}

/// A peer's proj with an ignored .env and this machine's empty proj.
async fn seedable(root: &str, name: &str, ignore: &str) -> (String, String) {
    let theirs_root = join(root, &format!("theirs-{name}"));
    let theirs = join(&theirs_root, "proj");
    init(&theirs).await;
    ident(&theirs).await;
    commit(&theirs, ".gitignore", ignore).await;
    let here = join(root, &format!("ours-{name}/proj"));
    mkdir(&here);
    (theirs_root, here)
}

#[tokio::test]
async fn a_dangling_symlink_at_dest_is_left_alone_and_not_counted_as_written() {
    let (_t, root) = tmp();
    let (theirs_root, here) = seedable(&root, "dangling", ".env\n").await;
    write(&join(&theirs_root, "proj/.env"), "SECRET=1\n");
    // exists() follows symlinks, so a dangling one reads as missing: the
    // hard link is what refuses it, the entry being there whatever it
    // points to.
    symlink(&join(&here, "does-not-exist"), &join(&here, ".env"));
    let peer = [Peer::local("mini", &theirs_root)];
    assert_eq!(
        seed_repo(&here, "proj", &peer, &s(&[".env"]), false).await,
        Vec::<String>::new()
    );
    assert!(is_symlink(&join(&here, ".env")));
}

#[tokio::test]
async fn a_containment_failure_on_one_seed_file_does_not_stop_the_next() {
    let (_t, root) = tmp();
    let theirs_root = join(&root, "theirs-multi-seed");
    let theirs = join(&theirs_root, "proj");
    init(&theirs).await;
    ident(&theirs).await;
    commit(&theirs, "config/tracked.txt", "keep\n").await;
    commit(&theirs, ".gitignore", "config/.env\n.env\n").await;
    write(&join(&theirs, "config/.env"), "BAD=1\n");
    write(&join(&theirs, ".env"), "GOOD=1\n");
    let here = join(&root, "ours-multi-seed/proj");
    mkdir(&here);
    let outside = join(&root, "outside-multi-seed");
    mkdir(&outside);
    symlink(&outside, &join(&here, "config"));
    let peer = [Peer::local("mini", &theirs_root)];
    assert_eq!(
        seed_repo(&here, "proj", &peer, &s(&[".env"]), false).await,
        s(&[".env"])
    );
    assert_eq!(read(&join(&here, ".env")), "GOOD=1\n");
    assert!(!exists(&join(&outside, ".env")));
}

// describe("cloneMissing keeps going after one repo fails")

#[tokio::test]
async fn a_clone_failure_for_one_repo_doesnt_stop_another_from_cloning() {
    let (_t, root) = tmp();
    let theirs_root = join(&root, "theirs-mixed");
    let good = join(&theirs_root, "good");
    init(&good).await;
    ident(&good).await;
    commit(&good, "f.txt", "one\n").await;
    // Looks like a repo to serve_list (it has a .git entry) but isn't one.
    mkdir(&join(&theirs_root, "bad/.git"));
    let ours = join(&root, "ours-mixed");
    mkdir(&ours);
    let r = clone_missing(
        &ours,
        &[Peer::local("mini", &theirs_root)],
        &s(&[".env"]),
        false,
        &[],
        None,
    )
    .await;
    assert_eq!(r.cloned, s(&["good"]));
    assert_eq!(
        r.failed.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(),
        ["bad"]
    );
    assert!(!r.failed[0].error.is_empty());
}

// describe("decodeBase64Strict")

#[test]
fn round_trips_real_content_and_treats_an_empty_string_as_an_empty_file() {
    let encoded = base64_of(b"SECRET=1\n");
    assert_eq!(decode_base64_strict(&encoded), Some(b"SECRET=1\n".to_vec()));
    assert_eq!(decode_base64_strict(""), Some(vec![]));
}

#[test]
fn refuses_anything_that_isnt_valid_base64_rather_than_a_lenient_decode() {
    assert_eq!(decode_base64_strict("not base64!!"), None);
    assert_eq!(decode_base64_strict("abc"), None); // wrong length, no valid padding
    assert_eq!(decode_base64_strict("ab==c"), None); // padding in the middle
    // Buffer.from takes the trailing bits of a last group as they come
    assert_eq!(decode_base64_strict("ab=="), Some(vec![0x69]));
}

// describe("take and track")

fn took(how: TakeHow, branch: Option<&str>) -> Result<Take, String> {
    Ok(Take {
        how,
        branch: branch.map(String::from),
    })
}

/// The pair with a WIP of mini's a.txt (and any `more` files) fetched to
/// mac.
async fn wip_pair(root: &str, name: &str, body: &str, more: &[(&str, &str)]) -> Pair {
    let p = pair(root, name).await;
    write(&join(&p.mini, "a.txt"), body);
    for (f, b) in more {
        write(&join(&p.mini, f), b);
    }
    snap_as(&p.mini, "mini").await;
    fetch(&p).await;
    p
}

async fn refetch(p: &Pair, body: &str) {
    write(&join(&p.mini, "a.txt"), body);
    snap_as(&p.mini, "mini").await;
    fetch(p).await;
}

#[tokio::test]
async fn clean_tree_on_the_wips_parent_the_files_arrive_uncommitted() {
    let (_t, root) = tmp();
    let p = wip_pair(&root, "take", "from mini\n", &[("n.txt", "new\n")]).await;
    assert_eq!(
        take_wip(&p.mac, "mini", "main").await,
        took(TakeHow::Files, None)
    );
    assert_eq!(read(&join(&p.mac, "a.txt")), "from mini\n");
    assert_eq!(read(&join(&p.mac, "n.txt")), "new\n");
    assert_eq!(sh(&p.mac, &["diff", "--cached", "--name-only"]).await, ""); // nothing staged
}

#[tokio::test]
async fn otherwise_it_becomes_a_branch() {
    let (_t, root) = tmp();
    let p = wip_pair(&root, "take2", "from mini\n", &[]).await;
    write(&join(&p.mac, "a.txt"), "mine\n");
    assert_eq!(
        take_wip(&p.mac, "mini", "main").await,
        took(TakeHow::Branch, Some("wip/mini/main"))
    );
    assert_eq!(read(&join(&p.mac, "a.txt")), "mine\n");
    sh(&p.mac, &["rev-parse", "wip/mini/main"]).await;
}

#[tokio::test]
async fn a_wip_whose_changes_head_already_has_lands_nowhere() {
    let (_t, root) = tmp();
    let p = wip_pair(&root, "present", "from mini\n", &[]).await;
    // The same edit is committed here, then the tree moves on, before the take.
    commit(&p.mac, "a.txt", "from mini\n").await;
    commit(&p.mac, "b.txt", "later\n").await;
    assert_eq!(
        take_wip(&p.mac, "mini", "main").await,
        took(TakeHow::Present, None)
    );
    assert!(!has_ref(&p.mac, "refs/heads/wip/mini/main").await);
}

#[tokio::test]
async fn a_wip_made_on_another_branch_is_never_taken_for_present_on_this_one() {
    let (_t, root) = tmp();
    let p = pair(&root, "present-elsewhere").await;
    sh(&p.mini, &["checkout", "-q", "-b", "feature"]).await;
    commit(&p.mini, "f.txt", "feature only\n").await;
    std::fs::remove_file(join(&p.mini, "f.txt")).unwrap();
    snap_as(&p.mini, "mini").await;
    fetch(&p).await;
    // main never had f.txt, so the WIP's deletion looks done here by chance
    assert_eq!(
        take_wip(&p.mac, "mini", "feature").await,
        took(TakeHow::Branch, Some("wip/mini/feature"))
    );
    assert!(has_ref(&p.mac, "refs/heads/wip/mini/feature").await);
}

#[tokio::test]
async fn head_holding_only_some_of_a_wips_changes_still_lands_it_on_a_branch() {
    let (_t, root) = tmp();
    let p = wip_pair(&root, "partial", "from mini\n", &[("n.txt", "new\n")]).await;
    commit(&p.mac, "a.txt", "from mini\n").await;
    assert_eq!(
        take_wip(&p.mac, "mini", "main").await,
        took(TakeHow::Branch, Some("wip/mini/main"))
    );
}

#[tokio::test]
async fn an_untouched_earlier_wip_branch_is_replaced_by_a_later_take() {
    let (_t, root) = tmp();
    let p = wip_pair(&root, "replace", "from mini 1\n", &[]).await;
    write(&join(&p.mac, "a.txt"), "mine\n"); // keeps mac dirty so every take lands on a branch
    let base = took(TakeHow::Branch, Some("wip/mini/main"));
    assert_eq!(take_wip(&p.mac, "mini", "main").await, base);
    let first = sh(&p.mac, &["rev-parse", "wip/mini/main"]).await;
    refetch(&p, "from mini 2\n").await;
    let second_wip = sh(&p.mac, &["rev-parse", "refs/peer-wip/mini/main"]).await;
    assert_ne!(second_wip, first);
    assert_eq!(take_wip(&p.mac, "mini", "main").await, base);
    assert_eq!(
        sh(&p.mac, &["rev-parse", "wip/mini/main"]).await,
        second_wip
    );
}

#[tokio::test]
async fn the_replace_path_never_moves_a_scratch_branch_checked_out_somewhere_else() {
    let (_t, root) = tmp();
    let p = wip_pair(&root, "inuse", "from mini 1\n", &[]).await;
    write(&join(&p.mac, "a.txt"), "mine\n");
    assert_eq!(
        take_wip(&p.mac, "mini", "main").await,
        took(TakeHow::Branch, Some("wip/mini/main"))
    );
    let first = sh(&p.mac, &["rev-parse", "wip/mini/main"]).await;
    // The user checks the scratch branch out into a second worktree to keep
    // working on it there; update-ref would not refuse to move it.
    sh(
        &p.mac,
        &[
            "worktree",
            "add",
            "-q",
            &join(&root, "inuse-wt"),
            "wip/mini/main",
        ],
    )
    .await;
    refetch(&p, "from mini 2\n").await;
    assert_eq!(
        take_wip(&p.mac, "mini", "main").await,
        took(TakeHow::Branch, Some("wip/mini/main-2"))
    );
    assert_eq!(sh(&p.mac, &["rev-parse", "wip/mini/main"]).await, first);
}

#[tokio::test]
async fn a_create_failure_other_than_the_name_already_being_taken_throws_instead_of_looping_forever()
 {
    let (_t, root) = tmp();
    let p = pair(&root, "createfail").await;
    // "wip/mini/feat" as a leaf ref conflicts with every nested candidate
    // under it, so a loop that only checks "does this name exist" before
    // retrying would never stop.
    sh(&p.mac, &["branch", "wip/mini/feat"]).await;
    sh(&p.mini, &["checkout", "-q", "-b", "feat/y"]).await;
    write(&join(&p.mini, "a.txt"), "from mini\n");
    snap_as(&p.mini, "mini").await;
    fetch(&p).await;
    write(&join(&p.mac, "a.txt"), "mine\n");
    assert!(take_wip(&p.mac, "mini", "feat/y").await.is_err());
}

#[tokio::test]
async fn a_user_commit_on_wip_mini_main_survives_a_second_take_which_lands_on_the_next_free_name() {
    let (_t, root) = tmp();
    let p = wip_pair(&root, "usertouch", "from mini 1\n", &[]).await;
    write(&join(&p.mac, "a.txt"), "mine\n");
    assert_eq!(
        take_wip(&p.mac, "mini", "main").await,
        took(TakeHow::Branch, Some("wip/mini/main"))
    );
    // The user builds on the scratch branch, without touching mac's own
    // working tree (which is mid-edit and must stay that way).
    let branch_tip = sh(&p.mac, &["rev-parse", "wip/mini/main"]).await;
    let tree = sh(&p.mac, &["rev-parse", &format!("{branch_tip}^{{tree}}")]).await;
    let user_commit = sh(
        &p.mac,
        &["commit-tree", &tree, "-p", &branch_tip, "-m", "user edit"],
    )
    .await;
    sh(
        &p.mac,
        &["update-ref", "refs/heads/wip/mini/main", &user_commit],
    )
    .await;
    refetch(&p, "from mini 2\n").await;
    assert_eq!(
        take_wip(&p.mac, "mini", "main").await,
        took(TakeHow::Branch, Some("wip/mini/main-2"))
    );
    assert_eq!(
        sh(&p.mac, &["rev-parse", "wip/mini/main"]).await,
        user_commit
    );
}

#[tokio::test]
async fn two_takes_of_the_same_wip_while_the_base_is_blocked_reuse_the_same_numbered_name() {
    let (_t, root) = tmp();
    let p = pair(&root, "samewip").await;
    sh(&p.mac, &["branch", "wip/mini/main"]).await; // occupies the base with a branch that isn't canopy's
    write(&join(&p.mini, "a.txt"), "from mini\n");
    snap_as(&p.mini, "mini").await;
    fetch(&p).await;
    write(&join(&p.mac, "a.txt"), "mine\n");
    let two = took(TakeHow::Branch, Some("wip/mini/main-2"));
    assert_eq!(take_wip(&p.mac, "mini", "main").await, two);
    assert_eq!(take_wip(&p.mac, "mini", "main").await, two);
    assert_eq!(
        sh(&p.mac, &["rev-parse", "wip/mini/main-2"]).await,
        sh(&p.mac, &["rev-parse", "refs/peer-wip/mini/main"]).await
    );
}

#[tokio::test]
async fn an_ignored_file_at_a_path_the_wip_adds_sends_the_take_to_a_branch_and_the_ignored_file_is_unchanged()
 {
    let (_t, root) = tmp();
    let p = pair(&root, "wipoccupied").await;
    write(&join(&p.mac, ".git/info/exclude"), "new.txt\n");
    write(&join(&p.mac, "new.txt"), "mac had this already\n");
    assert!(!is_dirty(&p.mac).await); // ignored, so the tree still reads clean
    write(&join(&p.mini, "new.txt"), "from mini\n");
    snap_as(&p.mini, "mini").await;
    fetch(&p).await;
    assert_eq!(
        take_wip(&p.mac, "mini", "main").await,
        took(TakeHow::Branch, Some("wip/mini/main"))
    );
    assert_eq!(read(&join(&p.mac, "new.txt")), "mac had this already\n");
    sh(&p.mac, &["rev-parse", "wip/mini/main"]).await;
}

#[tokio::test]
async fn a_directory_the_wip_needs_blocked_by_an_ignored_file_of_the_same_name_also_sends_the_take_to_a_branch()
 {
    let (_t, root) = tmp();
    let p = pair(&root, "wipoccupieddir").await;
    write(&join(&p.mac, ".git/info/exclude"), "sub\n");
    write(&join(&p.mac, "sub"), "mac had this already\n"); // a file, not the folder the WIP needs
    write(&join(&p.mini, "sub/file.txt"), "from mini\n");
    snap_as(&p.mini, "mini").await;
    fetch(&p).await;
    assert_eq!(
        take_wip(&p.mac, "mini", "main").await,
        took(TakeHow::Branch, Some("wip/mini/main"))
    );
    assert_eq!(read(&join(&p.mac, "sub")), "mac had this already\n");
}

#[tokio::test]
async fn a_symlinked_folder_where_the_wip_needs_a_real_one_also_sends_the_take_to_a_branch_and_leaves_the_symlink_and_its_target_alone()
 {
    let (_t, root) = tmp();
    let p = pair(&root, "wipoccupiedsymlink").await;
    let target = join(&root, "wipoccupiedsymlink-target");
    write(&join(&target, "existing.txt"), "target content\n");
    write(&join(&p.mac, ".git/info/exclude"), "sub\n");
    symlink(&target, &join(&p.mac, "sub")); // looks like a folder but is a symlink elsewhere
    write(&join(&p.mini, "sub/file.txt"), "from mini\n");
    snap_as(&p.mini, "mini").await;
    fetch(&p).await;
    // A leaf lstat alone would traverse the symlink, not find file.txt under
    // its target, and read the path as free: it is caught at "sub" itself.
    assert_eq!(
        take_wip(&p.mac, "mini", "main").await,
        took(TakeHow::Branch, Some("wip/mini/main"))
    );
    assert!(is_symlink(&join(&p.mac, "sub")));
    assert_eq!(read(&join(&target, "existing.txt")), "target content\n");
}

#[tokio::test]
async fn track_makes_a_local_branch_at_the_peers_tip_unknown_is_an_error() {
    let (_t, root) = tmp();
    let p = pair(&root, "track").await;
    sh(&p.mini, &["checkout", "-q", "-b", "feat/y"]).await;
    let tip = commit(&p.mini, "y.txt", "y\n").await;
    fetch(&p).await;
    track_branch(&p.mac, "mini", "feat/y").await.unwrap();
    assert_eq!(sh(&p.mac, &["rev-parse", "feat/y"]).await, tip);
    assert!(track_branch(&p.mac, "mini", "nope").await.is_err());
    assert!(take_wip(&p.mac, "mini", "nope").await.is_err());
}

#[tokio::test]
async fn a_bad_peer_name_is_refused() {
    let (_t, root) = tmp();
    let p = pair(&root, "badpeer").await;
    for peer in ["../x", "Origin"] {
        let want = Err(format!("not a peer name: {peer}"));
        assert_eq!(track_branch(&p.mac, peer, "main").await, want);
        assert_eq!(take_wip(&p.mac, peer, "main").await.map(|_| ()), want);
    }
}

#[tokio::test]
async fn a_bad_branch_name_is_refused() {
    let (_t, root) = tmp();
    let p = pair(&root, "badbranch").await;
    for branch in ["-D", "a..b"] {
        let want = Err(format!("not a branch name: {branch}"));
        assert_eq!(track_branch(&p.mac, "mini", branch).await, want);
        assert_eq!(take_wip(&p.mac, "mini", branch).await.map(|_| ()), want);
    }
}

#[tokio::test]
async fn a_branch_name_containing_at_brace_is_refused_even_when_check_ref_format_would_resolve_it()
{
    let (_t, root) = tmp();
    let p = pair(&root, "atref").await;
    // With a previous checkout in the reflog, check-ref-format --branch
    // @{-1} resolves to "other" rather than failing.
    sh(&p.mac, &["checkout", "-q", "-b", "other"]).await;
    sh(&p.mac, &["checkout", "-q", "main"]).await;
    let want = Err("not a branch name: @{-1}".to_string());
    assert_eq!(track_branch(&p.mac, "mini", "@{-1}").await, want);
    assert_eq!(take_wip(&p.mac, "mini", "@{-1}").await.map(|_| ()), want);
}

// describe("syncRepo")

struct Layout {
    ws_mac: String,
    mac: String,
    mini: String,
    peers_of_mac: Vec<Peer>,
}

async fn layout(root: &str, name: &str) -> Layout {
    let ws_mac = join(root, &format!("{name}-wsmac"));
    let ws_mini = join(root, &format!("{name}-wsmini"));
    let mac = join(&ws_mac, "proj");
    one_commit_repo(&mac).await;
    mkdir(&ws_mini);
    let mini = join(&ws_mini, "proj");
    clone(&mac, &mini).await;
    ident(&mini).await;
    let peers_of_mac = vec![Peer::local("mini", &ws_mini)];
    init_repo(&mac, "proj", &peers_of_mac, false).await;
    Layout {
        ws_mac,
        mac,
        mini,
        peers_of_mac,
    }
}

fn opts_of(root: &str, peers: &[Peer], seed: &[&str]) -> PassOptions {
    PassOptions {
        self_name: "mac".into(),
        peers: peers.to_vec(),
        seed: s(seed),
        root: root.into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn fast_forwards_lists_wip_and_says_the_peer_was_seen() {
    let (_t, root) = tmp();
    let l = layout(&root, "pass").await;
    let tip = commit(&l.mini, "b.txt", "b\n").await;
    write(&join(&l.mini, "a.txt"), "wip\n");
    snap_as(&l.mini, "mini").await;
    let seen = Arc::new(PassSeen::default());
    let st = sync_repo(
        "proj",
        Arc::new(opts_of(&l.ws_mac, &l.peers_of_mac, &[".env"])),
        seen.clone(),
    )
    .await;
    assert_eq!(
        st.moved.iter().map(|m| m.to.as_str()).collect::<Vec<_>>(),
        [tip.as_str()]
    );
    assert_eq!(
        st.wip.iter().map(|w| w.branch.as_str()).collect::<Vec<_>>(),
        ["main"]
    );
    assert!(!st.only_here);
    let list = seen.list();
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].name.as_str(), list[0].ok), ("mini", true));
    assert_eq!(sh(&l.mac, &["rev-parse", "HEAD"]).await, tip);
}

#[tokio::test]
async fn an_unreachable_peer_is_skipped_for_the_rest_of_the_pass() {
    let (_t, root) = tmp();
    let l = layout(&root, "asleep").await;
    commit(&l.mini, "b.txt", "b\n").await;
    let seen = Arc::new(PassSeen::default());
    for i in 0..PEER_DOWN_AFTER {
        seen.failed("mini", &format!("r{i}"), "timed out");
    }
    let st = sync_repo(
        "proj",
        Arc::new(opts_of(&l.ws_mac, &l.peers_of_mac, &[])),
        seen,
    )
    .await;
    assert_eq!(st.moved, vec![]);
    assert_eq!(st.error, None);
}

#[tokio::test]
async fn a_repo_no_peer_has_is_only_here() {
    let (_t, root) = tmp();
    let l = layout(&root, "solo").await;
    std::fs::remove_dir_all(join(&root, "solo-wsmini/proj")).unwrap();
    let st = pass("proj", &opts_of(&l.ws_mac, &l.peers_of_mac, &[])).await;
    assert!(st.only_here);
}

#[tokio::test]
async fn two_calls_at_once_share_one_run() {
    let (_t, root) = tmp();
    let l = layout(&root, "lock").await;
    let opts = Arc::new(opts_of(&l.ws_mac, &l.peers_of_mac, &[]));
    let seen = Arc::new(PassSeen::default());
    let (a, b) = (
        sync_repo("proj", opts.clone(), seen.clone()),
        sync_repo("proj", opts.clone(), seen.clone()),
    );
    assert!(a.ptr_eq(&b));
    a.await;
}

#[tokio::test]
async fn a_peer_that_never_answers_reads_as_offline_with_the_line_that_said_so() {
    // ssh is a stand-in that says what ssh says of a name that will not
    // resolve, so no lookup and no connection is ever tried.
    let (_t, root) = tmp();
    let l = layout(&root, "dead").await;
    let fake = join(&root, "fake-ssh");
    write(
        &fake,
        "#!/bin/sh\necho 'ssh: Could not resolve hostname canopy-peer-test-nowhere.invalid: Name or service not known' >&2\nexit 255\n",
    );
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let dead = Peer {
        alias: Some("canopy-peer-test-nowhere.invalid".into()),
        ..Peer::local("gone", "dev")
    };
    init_repo(&l.mac, "proj", std::slice::from_ref(&dead), false).await;
    let seen = Arc::new(PassSeen::default());
    let opts = PassOptions {
        ssh: Some(fake),
        ..opts_of(&l.ws_mac, &[dead], &[])
    };
    sync_repo("proj", Arc::new(opts), seen.clone()).await;
    let list = seen.list();
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].name.as_str(), list[0].ok), ("gone", false));
    assert!(list[0].error.as_deref().unwrap_or("").contains("ssh:"));
    assert_eq!(seen.slips(), vec![]);
}

// describe("PassSeen")

fn slip(peer: &str, id: &str, error: &str) -> PeerSlip {
    PeerSlip {
        peer: peer.into(),
        id: id.into(),
        error: error.into(),
    }
}

#[test]
fn a_repo_that_fails_after_the_peer_answered_leaves_the_peer_seen() {
    let seen = PassSeen::default();
    seen.answered("mini");
    seen.failed("mini", "one", "Connection closed by 100.1.2.3 port 22");
    assert!(!seen.offline("mini"));
    let list = seen.list();
    assert_eq!((list[0].name.as_str(), list[0].ok), ("mini", true));
    assert_eq!(list[0].error, None);
    assert_eq!(
        seen.slips(),
        vec![slip(
            "mini",
            "one",
            "Connection closed by 100.1.2.3 port 22"
        )]
    );
}

#[test]
fn an_answer_after_a_failure_clears_it() {
    let seen = PassSeen::default();
    seen.failed("mini", "one", "Connection reset");
    let list = seen.list();
    assert_eq!(
        (list[0].name.as_str(), list[0].ok, list[0].error.as_deref()),
        ("mini", false, Some("Connection reset"))
    );
    seen.answered("mini");
    assert!(seen.list()[0].ok);
    assert_eq!(seen.slips().len(), 1);
}

#[test]
fn a_peer_is_skipped_only_after_enough_failures_in_a_row() {
    let seen = PassSeen::default();
    for i in 0..PEER_DOWN_AFTER - 1 {
        seen.failed("mini", &format!("r{i}"), "timed out");
    }
    assert!(!seen.offline("mini"));
    seen.failed("mini", "last", "timed out");
    assert!(seen.offline("mini"));
    assert_eq!(seen.slips(), vec![]);
}

#[test]
fn an_answer_starts_the_count_again_and_a_peer_that_goes_down_mid_pass_reads_as_offline() {
    let seen = PassSeen::default();
    for i in 0..PEER_DOWN_AFTER - 1 {
        seen.failed("mini", &format!("a{i}"), "timed out");
    }
    seen.answered("mini");
    for i in 0..PEER_DOWN_AFTER - 1 {
        seen.failed("mini", &format!("b{i}"), "timed out");
    }
    assert!(seen.list()[0].ok);
    seen.failed("mini", "last", "No route to host");
    assert!(seen.offline("mini"));
    let list = seen.list();
    assert_eq!(
        (list[0].ok, list[0].error.as_deref()),
        (false, Some("No route to host"))
    );
}

#[test]
fn each_peer_keeps_its_own_count() {
    let seen = PassSeen::default();
    seen.answered("a");
    for i in 0..PEER_DOWN_AFTER {
        seen.failed("b", &format!("r{i}"), "timed out");
    }
    assert!(!seen.offline("a"));
    assert!(seen.offline("b"));
}

// describe("syncAll")

fn state_of<'a>(r: &'a SyncAllResult, id: &str) -> Option<&'a PeerState> {
    r.states.iter().find(|(k, _)| k == id).map(|(_, s)| s)
}

#[tokio::test]
async fn concurrency_0_still_syncs_every_repo() {
    let (_t, root) = tmp();
    let l = layout(&root, "concurrency0").await;
    let tip = commit(&l.mini, "b.txt", "b\n").await;
    let r = sync_all(
        s(&["proj"]),
        Arc::new(opts_of(&l.ws_mac, &l.peers_of_mac, &[])),
        0,
    )
    .await;
    let to: Vec<String> = state_of(&r, "proj")
        .unwrap()
        .moved
        .iter()
        .map(|m| m.to.clone())
        .collect();
    assert_eq!(to, [tip]);
    assert_eq!(r.failed, vec![]);
}

#[tokio::test]
async fn two_peers_failing_with_a_non_connection_error_are_both_reported_in_state_error() {
    let (_t, root) = tmp();
    let ws_mac = join(&root, "joinerr-wsmac");
    let mac = join(&ws_mac, "proj");
    one_commit_repo(&mac).await;
    // A peer with a commit mac hasn't seen yet, whose object is corrupted:
    // only a genuinely new commit makes the peer's pack-objects serve it,
    // which surfaces a generic protocol error rather than "missing" or
    // "unreachable". --no-hardlinks keeps the corruption out of mac's own
    // objects.
    let corrupt_peer = |name: &'static str| {
        let (root, mac) = (root.clone(), mac.clone());
        async move {
            let ws = join(&root, &format!("joinerr-ws-{name}"));
            let dest = join(&ws, "proj");
            let r = git_in(None, &["clone", "-q", "--no-hardlinks", &mac, &dest], &[]).await;
            assert_eq!(r.code, 0, "{}", r.stderr);
            ident(&dest).await;
            write(&join(&dest, "b.txt"), "b\n");
            sh(&dest, &["add", "-A"]).await;
            sh(&dest, &["commit", "-q", "-m", "b"]).await;
            let new_hash = sh(&dest, &["rev-parse", "HEAD"]).await;
            let obj = join(
                &dest,
                &format!(".git/objects/{}/{}", &new_hash[..2], &new_hash[2..]),
            );
            std::fs::set_permissions(&obj, std::fs::Permissions::from_mode(0o644)).unwrap();
            std::fs::write(&obj, "garbage").unwrap();
            ws
        }
    };
    let ws_a = corrupt_peer("a").await;
    let ws_b = corrupt_peer("b").await;
    let peers = vec![Peer::local("a", &ws_a), Peer::local("b", &ws_b)];
    init_repo(&mac, "proj", &peers, false).await;
    let st = pass("proj", &opts_of(&ws_mac, &peers, &[])).await;
    // Joined with "; ": both peers' messages survive as two segments.
    let heads: Vec<String> = st
        .error
        .unwrap_or_default()
        .split("; ")
        .map(|x| x.chars().take(2).collect())
        .collect();
    assert_eq!(heads, s(&["a:", "b:"]));
}

#[tokio::test]
async fn dry_mode_never_syncs_a_would_be_clone_sync_repo_does_not_run_against_a_folder_that_was_never_made()
 {
    let (_t, root) = tmp();
    let ws_mac = join(&root, "drynoclone-wsmac");
    let ws_mini = join(&root, "drynoclone-wsmini");
    mkdir(&ws_mac);
    one_commit_repo(&join(&ws_mini, "proj")).await;
    let peers = [Peer::local("mini", &ws_mini)];
    let opts = PassOptions {
        dry: true,
        ..opts_of(&ws_mac, &peers, &[])
    };
    let r = sync_all(vec![], Arc::new(opts), 4).await;
    assert_eq!(r.cloned, s(&["proj"]));
    assert!(state_of(&r, "proj").is_none());
    assert!(!exists(&join(&ws_mac, "proj")));
}

#[tokio::test]
async fn two_whole_passes_at_once_share_one_run() {
    // syncAll's "two calls at once share one run"
    let (_t, root) = tmp();
    let l = layout(&root, "synclock").await;
    let opts = Arc::new(opts_of(&l.ws_mac, &l.peers_of_mac, &[]));
    let (a, b) = (
        sync_all(s(&["proj"]), opts.clone(), 1),
        sync_all(s(&["proj"]), opts.clone(), 1),
    );
    assert!(a.ptr_eq(&b));
    a.await;
}

// describe("gitSshCommand")

#[tokio::test]
async fn quotes_a_control_path_holding_a_space_and_a_dollar_sign_as_one_shell_word_keeping_percent_c_literal_for_ssh_to_expand()
 {
    let cmd = git_ssh_command("/tmp/weird dir/$HOME");
    // printf stands in for ssh, so a real /bin/sh's own word-splitting is
    // what proves the ControlPath survived as one argument and "$HOME" was
    // never expanded.
    let probe = format!("printf '%s\\n' {}", cmd.strip_prefix("ssh ").unwrap());
    let r = exec(&["sh", "-c", &probe], &ExecOptions::default()).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let words: Vec<&str> = r.stdout.split('\n').filter(|w| !w.is_empty()).collect();
    assert_eq!(
        words,
        [
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            "-o",
            "ControlMaster=auto",
            "-o",
            "ControlPath=/tmp/weird dir/$HOME/ssh-%C",
            "-o",
            "ControlPersist=120",
        ]
    );
}

// describe("canopy peers gate"): the queries' own halves; the gate itself
// runs the CLI and is canopy-cli's.

#[tokio::test]
async fn list_names_a_seed_with_no_origin_and_runs_no_git_in_it_seeds_and_seed_refuse_it_a_skip_keeps_it_from_a_clone()
 {
    let (_t, root) = tmp();
    let ws = ws_of(&root).await;
    let seed = join(&ws, "_incubator/listed");
    mkdir(&seed);
    sh(&seed, &["init", "-q", "-b", "main"]).await;
    sh(
        &seed,
        &["remote", "add", "origin", "git@github.com:x/listed.git"],
    )
    .await;
    write(&join(&seed, ".env"), "S=1\n");
    write(&join(&seed, ".gitignore"), ".env\n");
    // any git run in the seed now fails on its config
    let config = join(&seed, ".git/config");
    let body = format!("{}[broken\n", read(&config));
    write(&config, &body);
    let list = serve_list(&ws, 4.0).await;
    assert!(list.contains(&listing("_incubator/listed", None)));
    assert_eq!(
        list.iter()
            .find(|r| r.id == "group/a")
            .and_then(|r| r.origin.clone())
            .as_deref(),
        Some("git@github.com:x/a.git")
    );
    let env = s(&[".env"]);
    let refused = Err("a seed's files are not served: _incubator/listed".to_string());
    assert_eq!(serve_seeds(&ws, "_incubator/listed", &env).await, refused);
    assert_eq!(
        serve_seed(&ws, "_incubator/listed", ".env", &env)
            .await
            .err()
            .as_deref(),
        Some("a seed's files are not served: _incubator/listed")
    );
    // nor through a link to it from outside the seeds folder
    mkdir(&join(&ws, "linked"));
    symlink(&join(&seed, ".git"), &join(&ws, "linked/.git"));
    assert_eq!(
        serve_seeds(&ws, "linked", &env).await,
        Err("a seed's files are not served: linked".to_string())
    );
    let peer = [Peer::local("mini", &ws)];
    let ours = join(&root, "ours-x");
    mkdir(&ours);
    let all = clone_missing(&ours, &peer, &env, true, &[], None)
        .await
        .cloned;
    assert!(all.contains(&"_incubator/listed".to_string()));
    let skip = |id: &str| id.starts_with("_incubator/");
    let kept = clone_missing(&ours, &peer, &env, true, &[], Some(&skip))
        .await
        .cloned;
    assert!(!kept.iter().any(|id| id.starts_with("_incubator/")));
    assert!(kept.contains(&"group/a".to_string()));
}

// describe("peers CLI dry mode: init and seed write nothing")

#[tokio::test]
async fn init_repo_under_dry_adds_no_remote() {
    let (_t, root) = tmp();
    let mac = repo(&root, "clidry-init-mac").await;
    init_repo(
        &mac,
        "clidry-init-mini",
        &[Peer::local("mini", &root)],
        true,
    )
    .await;
    assert_ne!(
        try_git(&mac, &["config", "--get", "remote.mini.pushurl"])
            .await
            .code,
        0
    );
    assert_eq!(sh(&mac, &["remote"]).await, "");
}

#[tokio::test]
async fn seed_repo_under_dry_reports_what_it_would_seed_and_writes_nothing() {
    let (_t, root) = tmp();
    let (theirs_root, here) = seedable(&root, "clidry-seed", ".env\n").await;
    write(&join(&theirs_root, "proj/.env"), "DRY=1\n");
    let peer = [Peer::local("mini", &theirs_root)];
    assert_eq!(
        seed_repo(&here, "proj", &peer, &s(&[".env"]), true).await,
        s(&[".env"])
    );
    assert!(!exists(&join(&here, ".env")));
}

// describe("resetTree")

const S: &str = "0f5e2c1a-1111-4222-8333-444455556666";

async fn wip_of(r: &str) -> String {
    let snap = snap(r, false).await.unwrap();
    sh(r, &["rev-parse", &format!("refs/wip/{}", snap.branch)]).await
}

async fn dirtied(root: &str, name: &str) -> (String, String) {
    let r = repo(root, name).await;
    commit(&r, ".gitignore", "secret.env\n").await;
    write(&join(&r, "a.txt"), "changed\n");
    write(&join(&r, "new.txt"), "new\n");
    write(&join(&r, "secret.env"), "x\n");
    let wip = wip_of(&r).await;
    (r, wip)
}

fn matches(r: Result<ResetDone, String>, word: &str) -> bool {
    r.is_err_and(|e| e.contains(word))
}

#[tokio::test]
async fn keeps_the_snapshot_then_cleans_tracked_and_untracked_files_but_not_ignored_ones() {
    let (_t, root) = tmp();
    let (r, wip) = dirtied(&root, "reset-ok").await;
    assert!(tree_is(&r, &wip).await.unwrap());
    assert_eq!(reset_tree(&r, &wip, S).await, Ok(ResetDone::Reset));
    assert_eq!(
        sh(&r, &["rev-parse", &format!("refs/canopy-moved/{S}")]).await,
        wip
    );
    assert_eq!(sh(&r, &["status", "--porcelain"]).await, "");
    assert_eq!(read(&join(&r, "a.txt")), "one\n");
    assert!(!exists(&join(&r, "new.txt")));
    assert!(exists(&join(&r, "secret.env")));
}

#[tokio::test]
async fn leaves_an_unignored_node_modules_in_place_since_the_snapshot_left_it_out() {
    let (_t, root) = tmp();
    let (r, wip) = dirtied(&root, "reset-mods").await;
    write(&join(&r, "app/node_modules/y/i.js"), "2\n");
    assert!(tree_is(&r, &wip).await.unwrap());
    assert_eq!(reset_tree(&r, &wip, S).await, Ok(ResetDone::Reset));
    assert!(!exists(&join(&r, "new.txt")));
    assert!(exists(&join(&r, "app/node_modules/y/i.js")));
}

#[tokio::test]
async fn keeps_a_staged_version_that_differs_from_the_tree_under_refs_canopy_moved_index() {
    let (_t, root) = tmp();
    let r = repo(&root, "reset-index").await;
    write(&join(&r, "a.txt"), "staged A\n");
    sh(&r, &["add", "a.txt"]).await;
    write(&join(&r, "a.txt"), "worktree B\n");
    let wip = wip_of(&r).await;
    assert_eq!(reset_tree(&r, &wip, S).await, Ok(ResetDone::Reset));
    let kept = format!("refs/canopy-moved-index/{S}");
    assert_eq!(
        sh(&r, &["show", &format!("{kept}:a.txt")]).await,
        "staged A"
    );
    assert_eq!(sh(&r, &["rev-parse", &format!("{kept}^")]).await, wip);
    assert_eq!(
        sh(&r, &["log", "-1", "--format=%an <%ae>", &kept]).await,
        "canopy <canopy@canopy>"
    );
    assert_eq!(read(&join(&r, "a.txt")), "one\n");
}

#[tokio::test]
async fn refuses_to_restore_head_over_a_formerly_tracked_file_that_is_now_ignored() {
    let (_t, root) = tmp();
    let r = repo(&root, "reset-ignored-tracked").await;
    commit(&r, ".env", "OLD=value\n").await;
    write(&join(&r, ".gitignore"), ".env\n");
    sh(&r, &["rm", "--cached", ".env"]).await;
    write(&join(&r, ".env"), "NEW=keep-this\n");
    let wip = wip_of(&r).await;
    assert!(
        reset_blocker(&r)
            .await
            .unwrap_or_default()
            .contains("ignored")
    );
    assert!(matches(reset_tree(&r, &wip, S).await, "ignored"));
    assert_eq!(read(&join(&r, ".env")), "NEW=keep-this\n");
    assert_eq!(read(&join(&r, ".gitignore")), ".env\n");
    assert!(!has_ref(&r, &format!("refs/canopy-moved/{S}")).await);
}

#[tokio::test]
async fn refuses_an_ignored_file_blocking_a_head_directory() {
    let (_t, root) = tmp();
    let r = repo(&root, "reset-ignored-parent").await;
    commit(&r, "dir/tracked.txt", "tracked\n").await;
    write(&join(&r, ".gitignore"), "dir\n");
    std::fs::remove_dir_all(join(&r, "dir")).unwrap();
    write(&join(&r, "dir"), "ignored contents\n");
    let wip = wip_of(&r).await;
    assert!(
        reset_blocker(&r)
            .await
            .unwrap_or_default()
            .contains("ignored")
    );
    assert!(matches(reset_tree(&r, &wip, S).await, "ignored"));
    assert_eq!(read(&join(&r, "dir")), "ignored contents\n");
}

#[tokio::test]
async fn refuses_an_ignored_case_variant_of_a_head_path_when_git_ignores_case() {
    let (_t, root) = tmp();
    let r = repo(&root, "reset-ignored-case").await;
    commit(&r, ".ENV", "OLD=value\n").await;
    sh(&r, &["config", "core.ignorecase", "true"]).await;
    write(&join(&r, ".gitignore"), ".env\n");
    sh(&r, &["rm", "--cached", ".ENV"]).await;
    std::fs::remove_file(join(&r, ".ENV")).unwrap();
    write(&join(&r, ".env"), "NEW=keep-this\n");
    let wip = wip_of(&r).await;
    assert!(
        reset_blocker(&r)
            .await
            .unwrap_or_default()
            .contains("ignored")
    );
    assert!(matches(reset_tree(&r, &wip, S).await, "ignored"));
    assert_eq!(read(&join(&r, ".env")), "NEW=keep-this\n");
}

#[tokio::test]
async fn refuses_ignored_contents_blocking_a_head_file() {
    let (_t, root) = tmp();
    let r = repo(&root, "reset-ignored-children").await;
    commit(&r, "config", "tracked\n").await;
    write(&join(&r, ".gitignore"), "config\n");
    std::fs::remove_file(join(&r, "config")).unwrap();
    write(&join(&r, "config/local.env"), "ignored contents\n");
    let wip = wip_of(&r).await;
    assert!(
        reset_blocker(&r)
            .await
            .unwrap_or_default()
            .contains("ignored")
    );
    assert!(matches(reset_tree(&r, &wip, S).await, "ignored"));
    assert_eq!(read(&join(&r, "config/local.env")), "ignored contents\n");
}

#[tokio::test]
async fn nothing_staged_writes_no_index_ref() {
    let (_t, root) = tmp();
    let (r, wip) = dirtied(&root, "reset-noindex").await;
    assert_eq!(reset_tree(&r, &wip, S).await, Ok(ResetDone::Reset));
    assert!(!has_ref(&r, &format!("refs/canopy-moved-index/{S}")).await);
}

#[tokio::test]
async fn tree_is_is_false_for_drift_and_writes_no_objects() {
    let (_t, root) = tmp();
    let (r, wip) = dirtied(&root, "reset-treeis").await;
    write(&join(&r, "new.txt"), "other\n");
    let before = sh(&r, &["count-objects", "-v"]).await;
    assert!(!tree_is(&r, &wip).await.unwrap());
    write(&join(&r, "brand-new.txt"), "zzz\n");
    assert!(!tree_is(&r, &wip).await.unwrap());
    assert_eq!(sh(&r, &["count-objects", "-v"]).await, before);
}

#[tokio::test]
async fn a_second_run_on_the_clean_tree_only_answers_clean() {
    let (_t, root) = tmp();
    let (r, wip) = dirtied(&root, "reset-twice").await;
    reset_tree(&r, &wip, S).await.unwrap();
    assert_eq!(reset_tree(&r, &wip, S).await, Ok(ResetDone::Clean));
}

#[tokio::test]
async fn an_edit_after_the_snapshot_is_refused_and_left_in_place() {
    let (_t, root) = tmp();
    let (r, wip) = dirtied(&root, "reset-drift").await;
    write(&join(&r, "new.txt"), "edited after\n");
    assert!(matches(reset_tree(&r, &wip, S).await, "changed since"));
    assert_eq!(read(&join(&r, "new.txt")), "edited after\n");
    assert_eq!(read(&join(&r, "a.txt")), "changed\n");
}

#[tokio::test]
async fn a_new_untracked_file_after_the_snapshot_is_refused_and_left_in_place() {
    let (_t, root) = tmp();
    let (r, wip) = dirtied(&root, "reset-extra").await;
    write(&join(&r, "late.txt"), "late\n");
    assert!(matches(reset_tree(&r, &wip, S).await, "changed since"));
    assert!(exists(&join(&r, "late.txt")));
    assert!(exists(&join(&r, "new.txt")));
}

#[tokio::test]
async fn head_moved_since_the_snapshot_is_refused_and_touches_nothing() {
    let (_t, root) = tmp();
    let (r, wip) = dirtied(&root, "reset-head").await;
    sh(&r, &["add", "-A"]).await;
    sh(&r, &["commit", "-qm", "moved on"]).await;
    write(&join(&r, "after.txt"), "after\n");
    assert!(matches(reset_tree(&r, &wip, S).await, "HEAD moved"));
    assert!(exists(&join(&r, "after.txt")));
    assert!(!has_ref(&r, &format!("refs/canopy-moved/{S}")).await);
}

#[tokio::test]
async fn a_merge_in_progress_is_refused_and_touches_nothing() {
    let (_t, root) = tmp();
    let (r, wip) = dirtied(&root, "reset-busy").await;
    write(&join(&r, ".git/MERGE_HEAD"), &format!("{wip}\n"));
    assert!(matches(reset_tree(&r, &wip, S).await, "in progress"));
    assert!(exists(&join(&r, "new.txt")));
    assert_eq!(read(&join(&r, "a.txt")), "changed\n");
    assert!(!has_ref(&r, &format!("refs/canopy-moved/{S}")).await);
}

#[tokio::test]
async fn a_rebase_in_progress_is_refused() {
    let (_t, root) = tmp();
    let (r, wip) = dirtied(&root, "reset-rebase").await;
    mkdir(&join(&r, ".git/rebase-merge"));
    assert!(matches(reset_tree(&r, &wip, S).await, "in progress"));
    assert!(exists(&join(&r, "new.txt")));
}

#[tokio::test]
async fn a_file_ignored_only_by_an_uncommitted_rule_survives() {
    let (_t, root) = tmp();
    let r = repo(&root, "reset-newrule").await;
    commit(&r, ".gitignore", "*.log\n").await;
    write(&join(&r, ".gitignore"), "*.log\n.env\n");
    write(&join(&r, ".env"), "k=v\n");
    write(&join(&r, "new.txt"), "new\n");
    let wip = wip_of(&r).await;
    assert_eq!(reset_tree(&r, &wip, S).await, Ok(ResetDone::Reset));
    assert!(exists(&join(&r, ".env")));
    assert!(!exists(&join(&r, "new.txt")));
}

#[tokio::test]
async fn an_assume_unchanged_file_is_refused_before_anything_is_written() {
    let (_t, root) = tmp();
    let r = repo(&root, "reset-assume").await;
    commit(&r, "b.txt", "b\n").await;
    sh(&r, &["update-index", "--assume-unchanged", "b.txt"]).await;
    write(&join(&r, "b.txt"), "hidden edit\n");
    write(&join(&r, "new.txt"), "new\n");
    let wip = wip_of(&r).await;
    assert!(matches(reset_tree(&r, &wip, S).await, "assume-unchanged"));
    assert_eq!(read(&join(&r, "b.txt")), "hidden edit\n");
    assert!(exists(&join(&r, "new.txt")));
    assert!(!has_ref(&r, &format!("refs/canopy-moved/{S}")).await);
}

#[tokio::test]
async fn reset_blocker_names_what_would_stop_the_reset_and_null_for_a_tree_it_can_reset() {
    let (_t, root) = tmp();
    let r = repo(&root, "reset-blocker").await;
    assert_eq!(reset_blocker(&r).await, None);
    sh(&r, &["checkout", "-q", "-b", "side"]).await;
    commit(&r, "a.txt", "side\n").await;
    sh(&r, &["checkout", "-q", "main"]).await;
    commit(&r, "a.txt", "main\n").await;
    assert_ne!(try_git(&r, &["merge", "-q", "side"]).await.code, 0);
    assert!(
        reset_blocker(&r)
            .await
            .unwrap_or_default()
            .contains("in progress")
    );
    // the merge's marker gone, its unmerged entries still in the index
    std::fs::remove_file(join(&r, ".git/MERGE_HEAD")).unwrap();
    assert!(
        reset_blocker(&r)
            .await
            .unwrap_or_default()
            .contains("unmerged")
    );
}

#[tokio::test]
async fn a_bad_session_id_is_refused_before_anything_is_written() {
    let (_t, root) = tmp();
    let (r, wip) = dirtied(&root, "reset-badid").await;
    assert!(matches(reset_tree(&r, &wip, "../x").await, "session id"));
    assert!(exists(&join(&r, "new.txt")));
}

// describe("linked worktrees are left alone")

struct Linked {
    ws_mac: String,
    main: String,
    wt: String,
    peer: Peer,
}

async fn linked_setup(root: &str, name: &str) -> Linked {
    let ws_mac = join(root, &format!("{name}-wsmac"));
    let ws_mini = join(root, &format!("{name}-wsmini"));
    mkdir(&ws_mini);
    let main = join(&ws_mac, "proj");
    one_commit_repo(&main).await;
    let wt = join(&ws_mac, "proj-wt");
    sh(&main, &["worktree", "add", "-q", "-b", "feat", &wt]).await;
    clone(&main, &join(&ws_mini, "proj")).await;
    // what the bug left on the mini: a clone of the worktree under its id,
    // carrying a branch the main repo here never had
    let mini_wt = join(&ws_mini, "proj-wt");
    clone(&main, &mini_wt).await;
    ident(&mini_wt).await;
    sh(&mini_wt, &["checkout", "-q", "-b", "only-wt"]).await;
    commit(&mini_wt, "w.txt", "w\n").await;
    Linked {
        ws_mac,
        main,
        wt,
        peer: Peer::local("mini", &ws_mini),
    }
}

#[tokio::test]
async fn serve_list_never_offers_one_and_clone_missing_on_the_other_side_never_clones_one() {
    let (_t, root) = tmp();
    let l = linked_setup(&root, "lw-list").await;
    assert!(!is_linked_worktree(&l.main));
    assert!(is_linked_worktree(&join(&l.ws_mac, "proj-wt")));
    assert_eq!(
        serve_list(&l.ws_mac, 4.0).await,
        vec![listing("proj", None)]
    );
    let ours = join(&root, "lw-list-ours");
    mkdir(&ours);
    let mac = Peer::local("mac", &l.ws_mac);
    assert_eq!(
        clone_missing(&ours, &[mac], &[], false, &[], None).await,
        cloned(&["proj"])
    );
    assert!(!exists(&join(&ours, "proj-wt")));
}

#[tokio::test]
async fn init_repo_and_a_pass_over_the_worktree_leave_the_main_repos_remote_refs_and_wips_alone() {
    let (_t, root) = tmp();
    let l = linked_setup(&root, "lw-pass").await;
    let peers = vec![l.peer.clone()];
    init_repo(&l.main, "proj", &peers, false).await;
    let url = sh(&l.main, &["config", "remote.mini.url"]).await;
    assert_eq!(url, peer_url(&l.peer, "proj"));
    let config = read(&join(&l.main, ".git/config"));
    init_repo(&l.wt, "proj-wt", &peers, false).await;
    assert_eq!(read(&join(&l.main, ".git/config")), config);
    write(&join(&l.wt, "dirty.txt"), "uncommitted\n");
    let r = sync_all(
        s(&["proj", "proj-wt"]),
        Arc::new(opts_of(&l.ws_mac, &peers, &[])),
        2,
    )
    .await;
    assert_eq!(
        r.states.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(),
        ["proj"]
    );
    assert_eq!(sh(&l.main, &["config", "remote.mini.url"]).await, url);
    assert!(!has_ref(&l.main, "refs/remotes/mini/only-wt").await);
    assert!(!has_ref(&l.main, "refs/wip/feat").await);
    // asked for by id, as a route or `canopy peers sync <id>` would
    let one = pass("proj-wt", &opts_of(&l.ws_mac, &peers, &[])).await;
    assert!(one.error.unwrap_or_default().contains("linked worktree"));
    assert!(!has_ref(&l.main, "refs/remotes/mini/only-wt").await);
    assert!(!has_ref(&l.main, "refs/wip/feat").await);
    assert_eq!(read(&join(&l.main, ".git/config")), config);
}

#[tokio::test]
async fn the_gate_refuses_a_worktrees_checkout_and_its_gitdir_and_safe_id_refuses_its_id() {
    let (_t, root) = tmp();
    let l = linked_setup(&root, "lw-gate").await;
    let home = dirname(&l.ws_mac);
    let ask = |p: &str| gate_command(&format!("git-upload-pack '{p}'"), &l.ws_mac, &home);
    let refused = Err(WORKTREE_NOT_SERVED.to_string());
    assert_eq!(ask(&l.main), pack(&l.main));
    assert_eq!(ask(&l.wt), refused);
    assert_eq!(ask(&format!("{}/.git", l.wt)), refused);
    assert_eq!(ask(&join(&l.main, ".git/worktrees/proj-wt")), refused);
    assert_eq!(safe_id(&l.ws_mac, "proj"), Some(l.main.clone()));
    assert_eq!(safe_id(&l.ws_mac, "proj-wt"), None);
    assert!(
        serve_seeds(&l.ws_mac, "proj-wt", &s(&[".env"]))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_separate_git_dir_repo_and_a_checked_out_submodule_are_still_listed_served_and_set_up() {
    let (_t, root) = tmp();
    let ws = join(&root, "lw-gitfiles-ws");
    let sep = join(&ws, "sep");
    mkdir(&join(&ws, ".gitdirs"));
    let gitdir = join(&ws, ".gitdirs/sep.git");
    let r = git_in(
        None,
        &[
            "init",
            "-q",
            "-b",
            "main",
            "--separate-git-dir",
            &gitdir,
            &sep,
        ],
        &[],
    )
    .await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    ident(&sep).await;
    commit(&sep, "a.txt", "one\n").await;
    let src = repo(&root, "lw-gitfiles-subsrc").await;
    let sup = join(&ws, "super");
    one_commit_repo(&sup).await;
    sh(
        &sup,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            &src,
            "sub",
        ],
    )
    .await;
    let sub = join(&sup, "sub");
    assert!(!is_linked_worktree(&sep));
    assert!(!is_linked_worktree(&sub));
    assert_eq!(
        serve_list(&ws, 4.0).await,
        vec![listing("sep", None), listing("super", None)]
    );
    let home = dirname(&ws);
    assert_eq!(
        gate_command(&format!("git-upload-pack '{sep}'"), &ws, &home),
        pack(&sep)
    );
    assert_eq!(
        gate_command(&format!("git-upload-pack '{sub}'"), &ws, &home),
        pack(&sub)
    );
    let peer = Peer::local("mini", &join(&root, "lw-gitfiles-mini"));
    init_repo(&sep, "sep", std::slice::from_ref(&peer), false).await;
    assert_eq!(
        sh(&sep, &["config", "remote.mini.url"]).await,
        peer_url(&peer, "sep")
    );
    init_repo(&sub, "super/sub", std::slice::from_ref(&peer), false).await;
    assert_eq!(
        sh(&sub, &["config", "remote.mini.url"]).await,
        peer_url(&peer, "super/sub")
    );
    assert_ne!(
        try_git(&sup, &["config", "--get", "remote.mini.url"])
            .await
            .code,
        0
    );
}
