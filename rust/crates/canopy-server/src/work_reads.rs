//! First-load reads for kept trees and work ledger. Their
//! keepers adopt records under the flows lock and can change them as work
//! runs. These fallback reads serve only states they can reconstruct.
//!
//! - `/api/work` and the routes under it are the work ledger's
//!   (`work.rs`) while it keeps the records. Otherwise `GET /api/work` is
//!   the ledger under `work/` while no flow on a branch, trigger event or
//!   landing record would move it, where every item's facts are empty: the
//!   items as stored, unless an open one holds a state other than "open",
//!   which the keeper would rewrite.
//! - `/api/trees` is the kept trees (core/branchtrees.ts) where the keeper's
//!   adopt would change no record (every tree's folder there and listed by
//!   git, none caught preparing or merging, no unrecorded worktree on a
//!   branch) and its follow pass would rebase none (no tree that follows a
//!   base whose commit moved past `syncedTo`), each with the shells the
//!   shell routes hold in it. With trees on record and a flows lock another
//!   canopy holds it is 503, since a canopy without the lock lists none, and
//!   so it is while the keeper has yet to take the records back. Wherever a
//!   route here reads the lock, the one this server took is no lock at all.
//! - `/api/health` is `selfcheck.rs`'s.
//!
//! A record that will not read answers 500 (`UNREAD`). Other methods on the
//! read-only paths answer 404. The landing queue is `landing.rs`'s.

use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use canopy_core::branchtrees::{
    TREE_PORTS_DEFAULT, TREES_RECORD, TreeRecord, list_tree_dirs, parse_trees_record, tree_status,
};
use canopy_core::exec::git;
use canopy_core::git::parse_worktree_list;
use canopy_core::jsjson::{self, Unheld};
use canopy_core::pathx::{basename, join, resolve};
use canopy_core::types::Repo;
use canopy_core::work::{WORK_STATES, WorkFacts, state_of};
use canopy_core::workstore::{read_work_items, work_dir};
use canopy_core::worktree::rev_of;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use crate::app::AppState;
use crate::routes::{cannot_answer, param};
use crate::tree::repo_key;

/// Why a read of the kept records cannot answer: its status and words.
pub(crate) type Unknown = (StatusCode, &'static str);

/// A record on disk that will not read.
pub(crate) const UNREAD: Unknown = (
    StatusCode::INTERNAL_SERVER_ERROR,
    "a record on disk will not read",
);
/// Records on disk while another canopy holds the flows lock.
const ELSEWHERE: Unknown = (
    StatusCode::SERVICE_UNAVAILABLE,
    "another canopy holds the flows lock and keeps the records",
);
/// Kept trees the keeper has yet to take back.
const UNSETTLED: Unknown = (
    StatusCode::SERVICE_UNAVAILABLE,
    "the kept trees are still being taken back",
);
/// Kept trees whose shells the shell routes have yet to count.
const UNCOUNTED: Unknown = (
    StatusCode::SERVICE_UNAVAILABLE,
    "the shells in the kept trees are not counted yet",
);
/// A ledger another keeper's work could move.
const LEDGER_MOVES: Unknown = (
    StatusCode::SERVICE_UNAVAILABLE,
    "this server does not keep the work ledger, and work in flight may move its items",
);

/// An answer, or why not.
type Answer = Result<Value, Unknown>;

fn answer(a: Answer, method: Method, uri: Uri) -> Response {
    match a {
        Ok(v) => Json(v).into_response(),
        Err((status, why)) => cannot_answer(status, &method, &uri, why),
    }
}

/// File work off the async workers; a task that panicked is a 500.
async fn blocking<F: FnOnce() -> Answer + Send + 'static>(f: F) -> Answer {
    tokio::task::spawn_blocking(f)
        .await
        .unwrap_or(Err((StatusCode::INTERNAL_SERVER_ERROR, "the read failed")))
}

use crate::routes::has_json;

/// Whether the flows lock is there and not this server's: some other canopy
/// took it, and whether one still holds it is not this port's to tell, so
/// whether a Bun server here would keep the records is not known. A lock
/// this server took at its start (`AppState::keep_flows`) is the one a Bun
/// server in its place would have taken, so with it the keeper's answer is
/// the Bun server's.
fn lock_elsewhere(config_dir: &str) -> bool {
    canopy_core::flowslock::held_elsewhere(config_dir)
}

/// Whether `triggers/events.json` keeps an event queued, which the trigger
/// hub starts as a run when it takes the events back.
fn queued_trigger_events(config_dir: &str) -> bool {
    queued_events_where(config_dir, |_| true)
}

/// Whether a queued event matches `pick`; a file serde cannot hold counts.
fn queued_events_where(config_dir: &str, pick: impl Fn(&Value) -> bool) -> bool {
    let Ok(text) = jsjson::read_text(&join(config_dir, "triggers/events.json")) else {
        return false;
    };
    match jsjson::parse(&text) {
        Err(Unheld) => true,
        Ok(None) => false,
        Ok(Some(v)) => v
            .get("events")
            .and_then(Value::as_array)
            .is_some_and(|list| {
                list.iter().any(|e| {
                    e.get("id").is_some_and(Value::is_string)
                        && e.get("key").is_some_and(Value::is_string)
                        && e.get("status").and_then(Value::as_str) == Some("queued")
                        && pick(e)
                })
            }),
    }
}

/// Whether `flows/` keeps a record of a flow on a branch whose flow matches
/// `pick`; a record that will not read counts too.
fn branch_flows_where(config_dir: &str, pick: impl Fn(&Value) -> bool) -> bool {
    let dir = join(config_dir, "flows");
    std::fs::read_dir(&dir).is_ok_and(|d| {
        d.flatten().any(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".json") {
                return false;
            }
            match jsjson::read_text(&join(&dir, &name)).map(|t| jsjson::parse(&t)) {
                Ok(Ok(Some(v))) => v
                    .get("flow")
                    .filter(|f| f.get("branch").is_some_and(|b| !b.is_null()))
                    .is_some_and(&pick),
                _ => true,
            }
        })
    })
}

/// Whether `flows/` keeps a record of a flow on a branch, whose steps move
/// the work ledger and the landing queue.
fn branch_flow_records(config_dir: &str) -> bool {
    branch_flows_where(config_dir, |_| true)
}

/// Whether `flows/` keeps a record of a flow on a branch that this server
/// leaves on disk and the Bun server takes back (a coordinator card's flow:
/// flows.rs's `card_flow`), whose branch the Bun server's landing queue
/// would be handed. This is asked before the flows come back, when no
/// coordinator is live, so only a record that will not read counts.
pub(crate) fn left_branch_flows(config_dir: &str) -> bool {
    branch_flows_where(config_dir, |f| {
        crate::flows::card_flow(&[], f.get("id").and_then(Value::as_str).unwrap_or(""))
    })
}

/// Nothing the keeper takes back at its start would move the work ledger:
/// no flow record on a branch and no trigger event queued (its start cuts
/// a branch). The ledger's fallback read answers under it.
fn quiet(config_dir: &str) -> bool {
    !branch_flow_records(config_dir) && !queued_trigger_events(config_dir)
}

/// Whether `landing/` keeps a branch run, a queue or a best-of-N group.
fn landing_records(config_dir: &str) -> bool {
    ["runs", "queue", "groups"]
        .iter()
        .any(|sub| has_json(&join(&join(config_dir, "landing"), sub)))
}

/* ---------- the PR watch ---------- */

/// Whether a landing record opens a PR once it settles, which the PR watch
/// does.
pub(crate) fn landing_opens_pr(config_dir: &str) -> bool {
    let runs = join(config_dir, "landing/runs");
    std::fs::read_dir(&runs).is_ok_and(|d| {
        d.flatten().any(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.ends_with(".json")
                && jsjson::read_text(&join(&runs, &name))
                    .ok()
                    .and_then(|t| jsjson::parse(&t).ok().flatten())
                    .is_some_and(|v| {
                        canopy_core::js::truthy_at(&v, "openPr") && v.get("pr").is_none()
                    })
        })
    })
}

/// A live landing hub handles its own automatic PR opens. When it could
/// not adopt the landing records we still have to check those on disk.
pub(crate) fn pr_sources_idle(config_dir: &str, landing_kept: bool) -> bool {
    !branch_flows_where(config_dir, |f| {
        canopy_core::js::truthy(f.get("branch").and_then(|b| b.get("openPr")))
    }) && !queued_events_where(config_dir, canopy_core::trigger::opens_pr)
        && (landing_kept || !landing_opens_pr(config_dir))
}

pub(crate) fn pr_watch_idle(config_dir: &str, landing_kept: bool) -> bool {
    pr_sources_idle(config_dir, landing_kept) && !has_json(&join(config_dir, "prs"))
}

/* ---------- the work ledger ---------- */

/// `GET /api/work?repo=&state=`'s list, where every item's facts are empty.
fn work_answer(config_dir: &str, repo: Option<String>, state: Option<String>) -> Answer {
    if !quiet(config_dir) || landing_records(config_dir) {
        return Err(LEDGER_MOVES);
    }
    let items = read_work_items(&work_dir(config_dir)).map_err(|_| UNREAD)?;
    if !items.is_empty() && lock_elsewhere(config_dir) {
        return Err(ELSEWHERE);
    }
    let none = WorkFacts::default();
    let moves = items.iter().any(|i| {
        let stored = i["state"].as_str().unwrap_or("");
        state_of(stored, i.get("closedAt").is_some(), &none) != stored
    });
    if moves {
        return Err(LEDGER_MOVES);
    }
    let mut items: Vec<Value> = items
        .into_iter()
        .filter(|i| {
            repo.as_ref().is_none_or(|r| {
                i["repos"]
                    .as_array()
                    .is_some_and(|rs| rs.iter().any(|x| x.as_str() == Some(r)))
            })
        })
        .filter(|i| {
            state
                .as_ref()
                .is_none_or(|st| i["state"].as_str() == Some(st))
        })
        .collect();
    let updated = |i: &Value| i["updatedAt"].as_f64().unwrap_or(0.0);
    items.sort_by(|a, b| {
        (updated(b) - updated(a))
            .partial_cmp(&0.0)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let items: Vec<Value> = items.iter().map(jsjson::to_js).collect();
    Ok(json!({ "items": items, "archived": 0 }))
}

pub(crate) async fn work(State(s): State<Arc<AppState>>, method: Method, uri: Uri) -> Response {
    let state = param(&uri, "state");
    if let Some(st) = &state
        && !WORK_STATES.contains(&st.as_str())
    {
        let error = format!("state must be one of {}", WORK_STATES.join(", "));
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": error }))).into_response();
    }
    let repo = param(&uri, "repo").filter(|r| !r.is_empty());
    let dir = s.config_dir.clone();
    let a = blocking(move || work_answer(&dir, repo, state)).await;
    answer(a, method, uri)
}

/* ---------- the kept worktrees ---------- */

/// `real()`: the path with its links followed, else resolved as it stands.
fn real(path: &str) -> String {
    std::fs::canonicalize(path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| resolve(path))
}

/// One repo with trees on record or folders beside its record.
struct RepoTrees {
    repo: Repo,
    repo_dir: String,
    trees: Vec<TreeRecord>,
    dirs: Vec<String>,
}

/// Each local repo's record and folders, as `adopt` reads them; None where
/// a record would not read (the Bun server's start fails on it, or it holds
/// what serde_json cannot).
fn trees_on_disk(root: &str, repos: Vec<Repo>) -> Option<Vec<RepoTrees>> {
    let mut out = vec![];
    for repo in repos {
        let repo_dir = join(root, &repo_key(&repo.path));
        let file = join(&repo_dir, TREES_RECORD);
        let trees = if Path::new(&file).exists() {
            parse_trees_record(&jsjson::read_text(&file).ok()?).ok()?
        } else {
            vec![]
        };
        let dirs = list_tree_dirs(&repo_dir);
        if trees.is_empty() && dirs.is_empty() {
            continue;
        }
        out.push(RepoTrees {
            repo,
            repo_dir,
            trees,
            dirs,
        });
    }
    Some(out)
}

/// Whether the keeper's adopt would take this repo's record as it stands,
/// and its follow pass would leave every tree where it is.
async fn settled(s: &AppState, rt: &RepoTrees, waits: &mut HashMap<String, String>) -> bool {
    let list = git(&rt.repo.path, &["worktree", "list", "--porcelain"]).await;
    let mut listed: HashMap<String, Option<String>> = HashMap::new();
    if list.code == 0 {
        for w in parse_worktree_list(&list.stdout).into_iter().skip(1) {
            if !w.bare && !w.prunable {
                listed.insert(real(&w.path), w.branch);
            }
        }
    }
    for t in &rt.trees {
        let dir = join(&rt.repo_dir, &t.slug);
        if !rt.dirs.contains(&dir) || !listed.contains_key(&real(&dir)) {
            return false;
        }
        if t.state == "merging" || (t.state == "preparing" && !s.card_trees.preparing(&dir)) {
            return false;
        }
    }
    for dir in &rt.dirs {
        let slug = basename(dir);
        if rt.trees.iter().any(|t| t.slug == slug) {
            continue;
        }
        if listed
            .get(&real(dir))
            .is_some_and(|b| b.as_deref().is_some_and(|b| !b.is_empty()))
        {
            return false;
        }
    }
    for t in &rt.trees {
        let dir = join(&rt.repo_dir, &t.slug);
        let follows =
            t.sync && (t.state == "ready" || t.state == "failed") && Path::new(&dir).exists();
        if follows
            && let Some(at) = rev_of(&rt.repo.path, &t.base).await
            && t.synced_to.as_deref() != Some(at.as_str())
        {
            if let Some(work) = crate::cardtrees::working(s, &dir)
                .await
                .or_else(|| s.card_trees.waiting(&dir))
            {
                waits.insert(dir, work);
            } else {
                return false;
            }
        }
    }
    true
}

/// One kept tree as a shell in it needs it (`shellTree`, `treeAt`): the
/// checkout it was made from, its folder and the port on its record.
pub(crate) struct KeptTree {
    pub(crate) repo_path: String,
    pub(crate) slug: String,
    pub(crate) branch: String,
    pub(crate) dir: String,
    pub(crate) port: Option<f64>,
}

/// The kept trees as the keeper's records hold them once its adopt has run
/// (`BranchTrees.records`), for a shell in one (`terms/trees.rs`), or why
/// not, under the conditions `GET /api/trees` refuses: a record that will
/// not read, trees on record with a flows lock another canopy holds, or a
/// record the adopt or its follow pass would change.
pub(crate) async fn kept_trees(s: &AppState) -> Result<Vec<KeptTree>, Unknown> {
    let root = resolve(&join(&s.config_dir, "trees"));
    let local: Vec<Repo> = s
        .result
        .read()
        .await
        .repos
        .iter()
        .filter(|r| r.host.is_none() && r.path.starts_with('/'))
        .cloned()
        .collect();
    let on_disk = tokio::task::spawn_blocking(move || trees_on_disk(&root, local))
        .await
        .ok()
        .flatten()
        .ok_or(UNREAD)?;
    if !on_disk.is_empty() && lock_elsewhere(&s.config_dir) {
        return Err(ELSEWHERE);
    }
    let mut out = vec![];
    let adopted = s.card_trees.adopted();
    for rt in &on_disk {
        if !adopted && !settled(s, rt, &mut HashMap::new()).await {
            return Err(UNSETTLED);
        }
        for t in &rt.trees {
            out.push(KeptTree {
                repo_path: rt.repo.path.clone(),
                slug: t.slug.clone(),
                branch: t.branch.clone(),
                dir: join(&rt.repo_dir, &t.slug),
                port: t.json.get("port").and_then(Value::as_f64),
            });
        }
    }
    Ok(out)
}

pub(crate) async fn tree_info(s: &AppState) -> Answer {
    let root = resolve(&join(&s.config_dir, "trees"));
    let ports = std::env::var("CANOPY_TREE_PORTS").unwrap_or_else(|_| TREE_PORTS_DEFAULT.into());
    let local: Vec<Repo> = s
        .result
        .read()
        .await
        .repos
        .iter()
        .filter(|r| r.host.is_none() && r.path.starts_with('/'))
        .cloned()
        .collect();
    let at = root.clone();
    let on_disk = tokio::task::spawn_blocking(move || trees_on_disk(&at, local))
        .await
        .ok()
        .flatten();
    let on_disk = on_disk.ok_or(UNREAD)?;
    // the shells in a tree are the shell routes' to count (`terms.rs`)
    let uncounted = s.gates.tmux && s.shells.get().is_none();
    if !on_disk.is_empty() && lock_elsewhere(&s.config_dir) {
        return Err(ELSEWHERE);
    }
    if !on_disk.is_empty() && uncounted {
        return Err(UNCOUNTED);
    }
    let mut repos = vec![];
    let adopted = s.card_trees.adopted();
    for rt in &on_disk {
        let mut waits = HashMap::new();
        if adopted {
            for t in &rt.trees {
                let dir = join(&rt.repo_dir, &t.slug);
                let follows = t.sync
                    && (t.state == "ready" || t.state == "failed")
                    && Path::new(&dir).exists();
                if follows
                    && let Some(at) = rev_of(&rt.repo.path, &t.base).await
                    && t.synced_to.as_deref() != Some(at.as_str())
                    && let Some(work) = crate::cardtrees::working(s, &dir)
                        .await
                        .or_else(|| s.card_trees.waiting(&dir))
                {
                    waits.insert(dir, work);
                } else if let Some(w) = s.card_trees.waiting(&dir) {
                    waits.insert(dir, w);
                }
            }
        } else if !settled(s, rt, &mut waits).await {
            return Err(UNSETTLED);
        }
        if rt.trees.is_empty() {
            continue;
        }
        let mut trees = vec![];
        for t in &rt.trees {
            let dir = join(&rt.repo_dir, &t.slug);
            let mut tree = t.json.as_object().cloned().unwrap_or_default();
            tree.insert("dir".into(), json!(dir));
            let st = if Path::new(&dir).exists() {
                tree_status(&dir, &t.base).await
            } else {
                json!({ "head": "", "ahead": 0, "behind": 0, "files": 0 })
                    .as_object()
                    .cloned()
                    .unwrap_or_default()
            };
            tree.extend(st);
            // the shells held in it (`shellsIn`); a server with no shell
            // routes holds none
            let shells = match s.shells.get() {
                Some(t) => t.shells_in(&dir).await,
                None => 0,
            };
            tree.insert("shells".into(), json!(shells));
            if let Some(work) = waits.get(&dir) {
                tree.insert("waiting".into(), json!(work));
            }
            trees.push(Value::Object(tree));
        }
        repos.push(json!({ "repoId": rt.repo.id, "repoPath": rt.repo.path, "trees": trees }));
    }
    Ok(json!({ "root": root, "ports": ports, "repos": repos }))
}

async fn trees(State(s): State<Arc<AppState>>, method: Method, uri: Uri) -> Response {
    answer(tree_info(&s).await, method, uri)
}

pub fn routes() -> Router<Arc<AppState>> {
    use crate::routes::plain_not_found;
    Router::new()
        .route("/api/work", axum::routing::any(crate::work::route))
        .route("/api/work/{*rest}", axum::routing::any(crate::work::route))
        .route(
            "/api/trees",
            axum::routing::get(trees).fallback(plain_not_found),
        )
        .route(
            "/api/trees/add",
            axum::routing::post(crate::cardtrees::route).fallback(plain_not_found),
        )
        .route(
            "/api/trees/remove",
            axum::routing::post(crate::cardtrees::route).fallback(plain_not_found),
        )
        .route(
            "/api/trees/merge",
            axum::routing::post(crate::cardtrees::route).fallback(plain_not_found),
        )
        .route(
            "/api/trees/clean",
            axum::routing::post(crate::cardtrees::route).fallback(plain_not_found),
        )
        .route(
            "/api/trees/sync",
            axum::routing::post(crate::cardtrees::route).fallback(plain_not_found),
        )
        .route(
            "/api/trees/auto",
            axum::routing::post(crate::cardtrees::route).fallback(plain_not_found),
        )
        .route("/api/trees/", axum::routing::any(plain_not_found))
        .route("/api/trees/{*rest}", axum::routing::any(plain_not_found))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> (tempfile::TempDir, String) {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().to_str().unwrap().to_string();
        (t, p)
    }

    fn put(base: &str, rel: &str, text: &str) {
        let path = join(base, rel);
        std::fs::create_dir_all(canopy_core::pathx::dirname(&path)).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn no_pr_is_watched_until_a_record_or_a_run_could_bring_one() {
        let (_t, c) = dir();
        assert!(pr_watch_idle(&c, false));
        put(&c, "prs/p.json", "{}");
        assert!(!pr_watch_idle(&c, false));
    }

    fn item(id: &str, state: &str, updated: f64, repos: &[&str], closed: bool) -> Value {
        let mut v = json!({ "id": id, "title": id, "repos": repos, "state": state, "from": { "kind": "note" }, "runs": [], "branches": [], "prs": [], "events": [], "notes": [], "createdAt": 1, "updatedAt": updated });
        if closed {
            v["closedAt"] = json!(updated);
        }
        v
    }

    #[test]
    fn the_ledger_is_listed_newest_first_with_its_filters_while_no_fact_would_move_an_item() {
        let (_t, c) = dir();
        assert_eq!(
            work_answer(&c, None, None),
            Ok(json!({ "items": [], "archived": 0 }))
        );
        for v in [
            item("w-testaaaa", "open", 5.0, &["app"], false),
            item("w-testbbbb", "dropped", 9.0, &["web"], true),
            item("w-testcccc", "open", 7.0, &["app", "web"], false),
        ] {
            put(
                &c,
                &format!("work/{}.json", v["id"].as_str().unwrap()),
                &v.to_string(),
            );
        }
        let ids = |a: Answer| -> Vec<Value> {
            a.unwrap()["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["id"].clone())
                .collect()
        };
        assert_eq!(
            ids(work_answer(&c, None, None)),
            vec![
                json!("w-testbbbb"),
                json!("w-testcccc"),
                json!("w-testaaaa")
            ]
        );
        assert_eq!(
            ids(work_answer(&c, Some("app".into()), None)),
            vec![json!("w-testcccc"), json!("w-testaaaa")]
        );
        assert_eq!(
            ids(work_answer(&c, None, Some("dropped".into()))),
            vec![json!("w-testbbbb")]
        );
        // an open item stored as working would be rewritten at the start
        put(
            &c,
            "work/w-testdddd.json",
            &item("w-testdddd", "working", 1.0, &["app"], false).to_string(),
        );
        assert_eq!(work_answer(&c, None, None), Err(LEDGER_MOVES));
        std::fs::remove_file(join(&c, "work/w-testdddd.json")).unwrap();
        put(&c, "landing/runs/r.json", "{}");
        assert_eq!(work_answer(&c, None, None), Err(LEDGER_MOVES));
        std::fs::remove_file(join(&c, "landing/runs/r.json")).unwrap();
        put(&c, "flows/owner.lock", "{}");
        assert_eq!(work_answer(&c, None, None), Err(ELSEWHERE));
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
        let r = canopy_core::exec::exec(&argv, &canopy_core::exec::ExecOptions::default()).await;
        assert_eq!(r.code, 0, "git {args:?}: {}", r.stderr);
        r.stdout.trim().to_string()
    }

    /// GET or POST on a served router; the status and the body.
    async fn call(addr: &str, method: &str, path: &str) -> (u16, Value) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let raw = format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
        );
        s.write_all(raw.as_bytes()).await.unwrap();
        let mut reply = String::new();
        s.read_to_string(&mut reply).await.unwrap();
        let status = reply[9..12].parse().unwrap();
        let body = reply.split_once("\r\n\r\n").map_or("", |(_, b)| b);
        (status, serde_json::from_str(body).unwrap_or(Value::Null))
    }

    #[tokio::test]
    async fn the_kept_trees_answer_while_the_keepers_start_would_change_none() {
        let t = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(t.path()).unwrap();
        let base = base.to_str().unwrap();
        let root = format!("{base}/root");
        let config = format!("{base}/config");
        let app = format!("{root}/app");
        std::fs::create_dir_all(&config).unwrap();
        canopy_core::exec::exec(
            &["git", "init", "-q", "-b", "main", &app],
            &canopy_core::exec::ExecOptions::default(),
        )
        .await;
        std::fs::write(format!("{app}/a.txt"), "one\n").unwrap();
        sh(&app, &["add", "-A"]).await;
        sh(&app, &["commit", "-q", "-m", "one"]).await;
        let repo_dir = format!("{config}/trees/{}", repo_key(&app));
        let tree = format!("{repo_dir}/feat");
        sh(
            &app,
            &["worktree", "add", "-q", "-b", "feat", &tree, "main"],
        )
        .await;
        let record = |extra: Value| {
            let mut t = json!({ "slug": "feat", "branch": "feat", "base": "main", "port": 7901, "madeAt": 5, "caches": false, "state": "ready", "sync": false });
            if let (Some(o), Some(x)) = (t.as_object_mut(), extra.as_object()) {
                o.extend(x.clone());
            }
            std::fs::write(
                format!("{repo_dir}/{TREES_RECORD}"),
                json!({ "trees": [t] }).to_string(),
            )
            .unwrap();
        };
        record(json!({}));
        let off = crate::gated::Gates {
            tmux: false,
            chan: false,
            voice: false,
            evaluator: false,
        };
        let state = Arc::new(
            AppState::start(crate::app::Setup {
                root: root.clone(),
                config_dir: config.clone(),
                about: json!({}),
                config: Box::new(|| Ok(canopy_core::store::CanopyConfig::default())),
                harnesses: Box::new(Vec::new),
                people: Arc::new(crate::people::People::new(&config)),
                gates: off,
            })
            .await
            .unwrap(),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let router = routes().with_state(state);
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        let (status, body) = call(&addr, "GET", "/api/trees").await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["root"], json!(format!("{config}/trees")));
        assert_eq!(body["ports"], "7900-7949");
        assert_eq!(body["repos"][0]["repoPath"], json!(app));
        let got = &body["repos"][0]["trees"][0];
        let keys: Vec<&String> = got.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            [
                "slug", "branch", "base", "port", "madeAt", "caches", "state", "sync", "dir",
                "head", "ahead", "behind", "files", "at", "shells"
            ]
        );
        assert_eq!(
            (
                got["dir"].clone(),
                got["ahead"].clone(),
                got["files"].clone(),
                got["shells"].clone()
            ),
            (json!(tree), json!(0), json!(0), json!(0))
        );
        assert_eq!(
            call(&addr, "POST", "/api/trees").await,
            (404, json!({ "error": "not found" }))
        );

        // a tree that follows a base it was never synced to would be rebased
        record(json!({ "sync": true }));
        assert_eq!(call(&addr, "GET", "/api/trees").await.0, 503);
        let main = sh(&app, &["rev-parse", "main"]).await;
        record(json!({ "sync": true, "syncedTo": main }));
        assert_eq!(call(&addr, "GET", "/api/trees").await.0, 200);
        // one caught preparing fails at the start
        record(json!({ "state": "preparing" }));
        assert_eq!(call(&addr, "GET", "/api/trees").await.0, 503);
        // one whose folder git no longer lists is dropped
        record(json!({ "slug": "gone", "branch": "gone" }));
        assert_eq!(call(&addr, "GET", "/api/trees").await.0, 503);
        // an unrecorded worktree on a branch is adopted
        std::fs::remove_file(format!("{repo_dir}/{TREES_RECORD}")).unwrap();
        assert_eq!(call(&addr, "GET", "/api/trees").await.0, 503);
        // and with no tree at all the list is empty, lock or not
        sh(&app, &["worktree", "remove", "--force", &tree]).await;
        put(&config, "flows/owner.lock", "{}");
        let (status, body) = call(&addr, "GET", "/api/trees").await;
        assert_eq!((status, body["repos"].clone()), (200, json!([])));
        // with trees on record and the lock there, a canopy without it lists none
        sh(&app, &["worktree", "add", "-q", &tree, "feat"]).await;
        record(json!({}));
        let (status, body) = call(&addr, "GET", "/api/trees").await;
        assert_eq!(
            (status, body["error"].clone()),
            (
                503,
                json!(
                    "GET /api/trees cannot answer: another canopy holds the flows lock and keeps the records"
                )
            )
        );
    }
}
