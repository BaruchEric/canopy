//! A shell in a kept worktree (FR-051): where it lands and what its
//! environment names (`shellTree`, `treeAt` and `treeEnv` in
//! src/server/branchtrees.ts and index.ts).
//!
//! The trees are the keeper's records, which the Bun server holds in memory
//! once its adopt has run. This port has no keeper: it reads the records off
//! the disk for each lookup (`work_reads::kept_trees`) and answers only
//! where the adopt and its follow pass would leave them as they are.
//! Otherwise a lookup refuses with `kept_trees`'s status and words, under
//! the same conditions as `GET /api/trees`.

use crate::app::AppState;
use crate::work_reads::{KeptTree, kept_trees};
use canopy_core::js::number_string;
use canopy_core::pathx::{join, resolve};
use canopy_core::types::Repo;
use std::path::Path;

/// A refusal of `kept_trees` as a shell route gives it.
fn refusal((status, why): crate::work_reads::Unknown) -> (u16, String) {
    (
        status.as_u16(),
        format!("a shell cannot land in a kept worktree: {why}"),
    )
}

/// `treeEnv`: the tree's name, and its port under both names when it has one.
fn tree_env(t: &KeptTree) -> Vec<(String, String)> {
    let mut env = vec![("CANOPY_TREE".to_string(), t.slug.clone())];
    if let Some(port) = t.port {
        let port = number_string(port);
        env.push(("PORT".into(), port.clone()));
        env.push(("CANOPY_TREE_PORT".into(), port));
    }
    env
}

/// What a shell in `dir` adds to its environment when the folder is a kept
/// tree (`treeEnv(treeAt(dir))`), for a tree card's own shell and a shell
/// restored into one. A folder outside the trees' root is no tree whatever
/// the records hold, so nothing is read for it.
pub(super) async fn env_at(
    s: &AppState,
    dir: &str,
) -> Result<Vec<(String, String)>, (u16, String)> {
    let root = resolve(&join(&s.config_dir, "trees"));
    if !dir.starts_with(&format!("{root}/")) {
        return Ok(vec![]);
    }
    let trees = kept_trees(s).await.map_err(refusal)?;
    Ok(trees
        .iter()
        .find(|t| t.dir == dir)
        .map(tree_env)
        .unwrap_or_default())
}

/// Where a new shell on `repo` lands and what the tree adds to its
/// environment: the kept worktree `tree=` names by its slug or its branch,
/// else the repo's own folder, which for a card of the trees source is a
/// tree too. A name the repo keeps no tree under is the Bun server's 404.
pub(super) async fn shell_place(
    s: &AppState,
    repo: &Repo,
    tree: Option<&str>,
) -> Result<(String, Vec<(String, String)>), (u16, String)> {
    let Some(name) = tree.filter(|t| !t.is_empty()) else {
        let env = env_at(s, &repo.path).await?;
        return Ok((repo.path.clone(), env));
    };
    let none = || (404, format!("{} keeps no worktree named {name}", repo.name));
    // the keeper holds records for local repos alone
    if repo.host.is_some() || !repo.path.starts_with('/') {
        return Err(none());
    }
    let trees = kept_trees(s).await.map_err(refusal)?;
    let tree = trees
        .iter()
        .find(|t| t.repo_path == repo.path && (t.slug == name || t.branch == name))
        .filter(|t| Path::new(&t.dir).exists())
        .ok_or_else(none)?;
    Ok((tree.dir.clone(), tree_env(tree)))
}
