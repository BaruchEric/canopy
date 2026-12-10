//! A kept tree whose base branch was deleted, as a feature branch is once it
//! lands. Its commits are counted against the default branch from then on.
use super::tree_holds::{page, tree};
use super::*;
use crate::keeper::testkit::until;
use std::path::Path;

/// A tree cut from `feat/base`, which is then deleted. Returns its folder.
async fn tree_on_a_deleted_base(s: &Up, branch: &str) -> String {
    let app = join(&s.state.root, "app");
    let made = canopy_core::exec::git(&app, &["branch", "feat/base"]).await;
    assert_eq!(made.code, 0, "{}", made.stderr);
    let (status, row) = page(
        s,
        "/api/trees/add",
        json!({"repo":"app","branch":branch,"base":"feat/base"}),
    )
    .await;
    assert_eq!(status, 201, "{row}");
    until("tree ready", async || {
        tree(s, branch).await.is_some_and(|t| t["state"] == "ready")
    })
    .await;
    let gone = canopy_core::exec::git(&app, &["branch", "-D", "feat/base"]).await;
    assert_eq!(gone.code, 0, "{}", gone.stderr);
    row["tree"]["dir"].as_str().unwrap().to_owned()
}

/// One commit in the tree that main does not have.
async fn commit_in(dir: &str) {
    std::fs::write(Path::new(dir).join("unlanded.txt"), "work\n").unwrap();
    super::loadouts::commit(dir, "unlanded work").await;
}

#[tokio::test]
async fn clean_removes_a_tree_on_a_deleted_base_when_main_has_its_commits() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let dir = tree_on_a_deleted_base(&s, "feat/landed").await;
    let (status, body) = page(&s, "/api/trees/clean", json!({"repo":"app"})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["removed"][0]["branch"], "feat/landed", "{body}");
    assert!(!Path::new(&dir).exists());
    let app = join(&s.state.root, "app");
    assert_eq!(
        canopy_core::worktree::rev_of(&app, "feat/landed").await,
        None
    );
}

#[tokio::test]
async fn a_tree_on_a_deleted_base_keeps_the_commits_main_lacks() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let dir = tree_on_a_deleted_base(&s, "feat/unlanded").await;
    commit_in(&dir).await;
    assert_eq!(
        page(
            &s,
            "/api/trees/remove",
            json!({"repo":"app","tree":"feat/unlanded"})
        )
        .await,
        (
            409,
            json!({"error":"the tree holds 1 commit its base lacks; remove it with force to lose that"})
        )
    );
    assert_eq!(
        page(&s, "/api/trees/clean", json!({"repo":"app"})).await,
        (200, json!({"removed":[]}))
    );
    assert!(Path::new(&dir).exists());
}

#[tokio::test]
async fn a_tree_on_a_deleted_base_lists_its_commits_ahead_of_main() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let dir = tree_on_a_deleted_base(&s, "feat/counted").await;
    commit_in(&dir).await;
    let listed = tree(&s, "feat/counted").await.unwrap();
    assert_eq!(listed["ahead"], 1, "{listed}");
}

#[tokio::test]
async fn turning_follow_off_on_a_deleted_base_answers_with_the_listed_count() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let dir = tree_on_a_deleted_base(&s, "feat/unfollowed").await;
    commit_in(&dir).await;
    let (status, body) = page(
        &s,
        "/api/trees/auto",
        json!({"repo":"app","tree":"feat/unfollowed","sync":false}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["tree"]["ahead"], 1, "{body}");
}
