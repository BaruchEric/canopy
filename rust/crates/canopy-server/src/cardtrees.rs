//! Kept worktrees used by coordinator cards. The record is shared with Bun;
//! allocation and record changes are serialized across cards and the HTTP routes.
mod follow;

use crate::app::AppState;
use canopy_core::branchtrees::{TREES_RECORD, tree_slug};
use canopy_core::exec::{ExecOptions, exec, git};
use canopy_core::pathx::{dirname, join};
use canopy_core::types::Repo;
use canopy_core::worktree::{default_branch, repo_key, rev_of, why};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use tokio::fs;
use tokio::sync::Mutex;

#[derive(Default)]
pub struct CardTrees {
    pub(crate) writes: Mutex<()>,
    preparing: std::sync::Mutex<HashMap<String, tokio::sync::watch::Receiver<bool>>>,
    follow: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    waiting: std::sync::Mutex<HashMap<String, String>>,
    adopted: std::sync::atomic::AtomicBool,
}

impl CardTrees {
    pub fn preparing(&self, dir: &str) -> bool {
        self.preparing.lock().unwrap().contains_key(dir)
    }

    pub fn adopted(&self) -> bool {
        self.adopted.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn mark_adopted(&self) {
        self.adopted.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Start the kept-tree base follower once the server owns the flows lock.
    /// The task holds only a weak state reference, so dropping the server does
    /// not keep the process alive.
    pub(crate) fn start_follow(&self, me: &std::sync::OnceLock<std::sync::Weak<AppState>>) {
        let mut task = self.follow.lock().unwrap();
        if task.is_none()
            && let Some(state) = me.get().cloned()
        {
            *task = Some(tokio::spawn(follow::run(state)));
        }
    }

    pub(crate) fn stop_follow(&self) {
        if let Some(task) = self.follow.lock().unwrap().take() {
            task.abort();
        }
        self.waiting.lock().unwrap().clear();
    }

    pub(crate) fn set_waiting(&self, dir: &str, why: Option<&str>) -> bool {
        let mut waiting = self.waiting.lock().unwrap();
        let before = waiting.get(dir).cloned();
        match why {
            Some(why) => {
                waiting.insert(dir.to_owned(), why.to_owned());
            }
            None => {
                waiting.remove(dir);
            }
        };
        before.as_deref() != why
    }

    pub(crate) fn waiting(&self, dir: &str) -> Option<String> {
        self.waiting.lock().unwrap().get(dir).cloned()
    }
}

const PREPARE_CUT: &str =
    "the server restarted while the tree was being prepared; remove it and add it again";
const MERGE_CUT: &str = "merge stopped: the server restarted during the merge; merge again";

fn real_path(p: &str) -> String {
    std::fs::canonicalize(p)
        .map(|pb| pb.to_string_lossy().into_owned())
        .unwrap_or_else(|_| canopy_core::pathx::resolve(p))
}

fn settle_record(rec: &Value, why: &str, stopped: Option<&str>) -> Value {
    let mut m = rec.as_object().cloned().unwrap_or_default();
    if why.is_empty() {
        m.insert("state".into(), json!("ready"));
        m.remove("why");
    } else {
        m.insert("state".into(), json!("failed"));
        m.insert("why".into(), json!(why));
    }
    if let Some(s) = stopped {
        m.insert("stopped".into(), json!(s));
    }
    Value::Object(m)
}

/// Square kept-worktree records with on-disk worktrees on startup under the
/// flows lock (`BranchTrees.adopt()` in `src/server/branchtrees.ts:210-254`).
/// Returns whether any repo holds at least one kept tree after adoption.
pub async fn adopt(s: &AppState) -> bool {
    let repos: Vec<Repo> = s
        .result
        .read()
        .await
        .repos
        .iter()
        .filter(|r| r.host.is_none() && r.forge.is_none() && r.path.starts_with('/'))
        .cloned()
        .collect();
    let trees_root = canopy_core::pathx::resolve(&join(&s.config_dir, "trees"));
    let mut any_kept = false;
    for repo in repos {
        let _turn = s.card_trees.writes.lock().await;
        let repo_dir = join(&trees_root, &repo_key(&repo.path));
        let record_file = join(&repo_dir, TREES_RECORD);
        let parsed_rec = {
            let rf = record_file.clone();
            tokio::task::spawn_blocking(move || {
                std::fs::read_to_string(&rf)
                    .ok()
                    .and_then(|t| canopy_core::branchtrees::parse_trees_record(&t).ok())
                    .unwrap_or_default()
            })
            .await
            .unwrap_or_default()
        };
        let dirs = {
            let rd = repo_dir.clone();
            tokio::task::spawn_blocking(move || canopy_core::branchtrees::list_tree_dirs(&rd))
                .await
                .unwrap_or_default()
        };
        if parsed_rec.is_empty() && dirs.is_empty() {
            continue;
        }
        let list = git(&repo.path, &["worktree", "list", "--porcelain"]).await;
        let mut listed: HashMap<String, Option<String>> = HashMap::new();
        if list.code == 0 {
            for w in canopy_core::git::parse_worktree_list(&list.stdout)
                .into_iter()
                .skip(1)
            {
                if !w.bare && !w.prunable {
                    listed.insert(real_path(&w.path), w.branch);
                }
            }
        }
        let mut kept: Vec<Value> = Vec::new();
        let mut changed = false;
        for t in parsed_rec {
            let dir = join(&repo_dir, &t.slug);
            if !dirs.contains(&dir) || !listed.contains_key(&real_path(&dir)) {
                changed = true;
                continue;
            }
            if t.state == "merging" {
                if canopy_core::worktree::mid_rebase(&dir).await {
                    let _ = git(&dir, &["rebase", "--abort"]).await;
                }
                kept.push(settle_record(&t.json, "", Some(MERGE_CUT)));
                changed = true;
            } else if t.state == "preparing" {
                kept.push(settle_record(&t.json, PREPARE_CUT, None));
                changed = true;
            } else {
                kept.push(t.json);
            }
        }
        for dir in &dirs {
            let slug = canopy_core::pathx::basename(dir);
            if kept
                .iter()
                .any(|t| t.get("slug").and_then(Value::as_str) == Some(slug.as_str()))
            {
                continue;
            }
            let Some(Some(branch)) = listed.get(&real_path(dir)) else {
                continue;
            };
            if branch.is_empty() {
                continue;
            }
            let base = default_branch(&repo.path).await.unwrap_or_default();
            let port = allot(s, dir, branch).await;
            kept.push(json!({
                "slug": slug,
                "branch": branch,
                "base": base,
                "port": port,
                "madeAt": canopy_core::types::now_ms(),
                "caches": false,
                "state": "ready",
                "sync": true,
            }));
            changed = true;
        }
        if !kept.is_empty() {
            any_kept = true;
        }
        if changed {
            let _ = fs::create_dir_all(&repo_dir).await;
            let _ = save(&repo_dir, &kept).await;
        }
    }
    s.card_trees.mark_adopted();
    any_kept
}

fn root(s: &AppState, repo: &Repo) -> String {
    join(&join(&s.config_dir, "trees"), &repo_key(&repo.path))
}

async fn records(root: &str) -> Result<Vec<Value>, String> {
    let path = join(root, TREES_RECORD);
    let text = match fs::read_to_string(&path).await {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{path}: {e}")),
    };
    let mut value: Value = serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))?;
    value
        .get_mut("trees")
        .and_then(Value::as_array_mut)
        .map(std::mem::take)
        .ok_or_else(|| format!("{path}: expected a trees list"))
}

async fn save(root: &str, rows: &[Value]) -> Result<(), String> {
    let file = join(root, TREES_RECORD);
    let tmp = join(root, &format!(".trees-{:016x}.tmp", rand::random::<u64>()));
    let text = canopy_core::jsjson::stringify_pretty(&json!({"trees":rows})) + "\n";
    let result = async {
        fs::write(&tmp, text).await?;
        fs::rename(&tmp, &file).await
    }
    .await;
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp).await;
        return Err(format!("{file}: {e}"));
    }
    Ok(())
}

async fn allot(s: &AppState, owner: &str, branch: &str) -> Option<u16> {
    if s.ports.ports().is_empty() {
        return None;
    }
    let blocked = canopy_core::ports::listening_ports()
        .await
        .into_iter()
        .map(|l| l.port)
        .collect();
    s.ports
        .hold_with_taken(owner, branch, 1, &blocked)
        .and_then(|ports| ports.into_iter().next())
}

async fn prepare(repo: &str, dir: &str, caches: bool) -> Result<(), String> {
    let mut failures = Vec::new();
    if caches {
        let ignored = git(
            repo,
            &[
                "-c",
                "core.quotePath=false",
                "ls-files",
                "--others",
                "--ignored",
                "--exclude-standard",
                "--directory",
                "-z",
            ],
        )
        .await;
        if ignored.code != 0 {
            return Err(why(&ignored, "git ls-files"));
        }
        for entry in ignored
            .stdout
            .split('\0')
            .map(|s| s.trim_end_matches('/'))
            .filter(|s| !s.is_empty() && *s != ".git" && !s.starts_with(".git/"))
        {
            let from = join(repo, entry);
            let to = join(dir, entry);
            if !fs::try_exists(&from).await.unwrap_or(false)
                || fs::symlink_metadata(&to).await.is_ok()
            {
                continue;
            }
            fs::create_dir_all(dirname(&to))
                .await
                .map_err(|e| e.to_string())?;
            let mut args = vec!["cp", "-R"];
            if cfg!(target_os = "macos") {
                args.push("-c");
            } else if cfg!(target_os = "linux") {
                args.push("--reflink=auto");
            }
            args.extend([from.as_str(), to.as_str()]);
            let result = exec(
                &args,
                &ExecOptions {
                    timeout_ms: Some(600_000),
                    ..Default::default()
                },
            )
            .await;
            if result.code != 0 {
                failures.push(format!("{entry}: {}", why(&result, "cp")));
            }
        }
    }
    let repo = repo.to_owned();
    let gates = tokio::task::spawn_blocking(move || canopy_core::gates::read_gates(&repo))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.message)?;
    if let Some(cmd) = gates["setup"].as_str().filter(|s| !s.is_empty()) {
        let result = crate::landing::run_gate(dir, cmd).await;
        if result.exit != Some(0) {
            failures.push(format!(
                "setup exited {}",
                result
                    .exit
                    .map_or_else(|| "by signal".into(), |code| code.to_string())
            ));
            if !result.output.is_empty() {
                failures.push(result.output);
            }
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("\n"))
    }
}

pub async fn add(s: &Arc<AppState>, repo: &Repo, branch: &str) -> Result<(), String> {
    create(s, repo, branch, None, true, true)
        .await
        .map(|_| ())
        .map_err(|(_, why)| why)
}

async fn create(
    s: &Arc<AppState>,
    repo: &Repo,
    branch: &str,
    base: Option<&str>,
    caches: bool,
    sync: bool,
) -> Result<Value, (u16, String)> {
    if canopy_core::treewords::is_tree_card(&repo.source) {
        return Err((
            400,
            format!(
                "{} is a worktree; make trees from its repo's card",
                repo.name
            ),
        ));
    }
    if !canopy_core::treewords::is_branch_name(branch) {
        return Err((400, format!("{branch} is not a branch name git accepts")));
    }
    let slug = tree_slug(branch);
    if slug.is_empty() {
        return Err((400, format!("{branch} leaves nothing to name a folder by")));
    }
    let _guard = s.card_trees.writes.lock().await;
    if canopy_core::flowslock::held_elsewhere(&s.config_dir) {
        return Err((409, "another canopy holds the flows lock".into()));
    }
    let root = root(s, repo);
    fs::create_dir_all(&root)
        .await
        .map_err(|e| (500, e.to_string()))?;
    let mut rows = records(&root).await.map_err(|e| (500, e))?;
    if let Some(t) = rows
        .iter()
        .find(|t| t["slug"] == slug || t["branch"] == branch)
    {
        return Err((
            409,
            format!(
                "{} already has a tree in {}",
                t["branch"].as_str().unwrap_or(branch),
                repo.name
            ),
        ));
    }
    let dir = join(&root, &slug);
    if fs::symlink_metadata(&dir).await.is_ok() {
        return Err((409, format!("{dir} already exists")));
    }
    let from = match base {
        Some(b) => b.into(),
        None => default_branch(&repo.path).await.ok_or_else(|| {
            (
                400,
                format!(
                    "{} has no default branch to start from; say a base",
                    repo.name
                ),
            )
        })?,
    };
    let at = rev_of(&repo.path, &from)
        .await
        .ok_or_else(|| (400, format!("{from} is not a ref in {}", repo.name)))?;
    let owner = crate::portpool::PortPool::tree_owner(&dir);
    let port = allot(s, &owner, branch).await;
    let _ = git(&repo.path, &["worktree", "prune"]).await;
    let existing = rev_of(&repo.path, &format!("refs/heads/{branch}")).await;
    let result = if existing.is_some() {
        git(&repo.path, &["worktree", "add", &dir, branch]).await
    } else {
        git(&repo.path, &["worktree", "add", "-b", branch, &dir, &from]).await
    };
    if result.code != 0 {
        s.ports.release(&owner);
        return Err((409, why(&result, "git worktree add")));
    }
    let mut entry = json!({"slug":slug,"branch":branch,"base":from,"port":port,"madeAt":canopy_core::types::now_ms(),"caches":caches,"state":"preparing","sync":sync});
    if existing.as_ref().is_none_or(|tip| tip == &at) {
        entry["syncedTo"] = json!(at);
    }
    rows.push(entry.clone());
    if let Err(error) = save(&root, &rows).await {
        s.ports.release(&owner);
        let removed = git(&repo.path, &["worktree", "remove", &dir]).await;
        if removed.code == 0 && existing.is_none() {
            let _ = git(&repo.path, &["branch", "-d", branch]).await;
        }
        return Err((500, error));
    }
    let prepared_dir = dir.clone();
    let repo = repo.clone();
    let state = s.clone();
    let started = entry["madeAt"].clone();
    let (prepared, done) = tokio::sync::watch::channel(false);
    s.card_trees
        .preparing
        .lock()
        .unwrap()
        .insert(dir.clone(), done.clone());
    tokio::spawn(async move {
        let result = prepare(&repo.path, &prepared_dir, caches).await;
        prepared.send_replace(true);
        let guard = state.card_trees.writes.lock().await;
        let saved = async {
            let mut rows = records(&root).await?;
            let Some(t) = rows
                .iter_mut()
                .find(|r| r["slug"] == slug && r["madeAt"] == started && r["state"] == "preparing")
            else {
                return Ok::<_, String>(false);
            };
            // Reinsert state after sync/syncedTo, as the shared settled record does.
            t.as_object_mut().unwrap().shift_remove("state");
            match result {
                Ok(()) => t["state"] = json!("ready"),
                Err(msg) => {
                    t["state"] = json!("failed");
                    let len = canopy_core::pathx::js_len(&msg);
                    t["why"] = json!(if len > 2000 {
                        format!("…{}", canopy_core::js::slice_units(&msg, len - 2000, None))
                    } else {
                        msg
                    });
                }
            }
            save(&root, &rows).await?;
            Ok(true)
        }
        .await;
        // A forced removal followed by a new add can have another job in this folder.
        {
            let mut jobs = state.card_trees.preparing.lock().unwrap();
            if jobs
                .get(&prepared_dir)
                .is_some_and(|job| job.same_channel(&done))
            {
                jobs.remove(&prepared_dir);
            }
        }
        drop(guard);
        match saved {
            Ok(true) => {
                let _ = state.rescan().await;
                publish(&state).await;
            }
            Ok(false) => {}
            Err(e) => eprintln!("canopy-server: preparing tree {prepared_dir}: {e}"),
        }
    });
    entry["dir"] = json!(dir);
    if let Some(t) = entry.as_object_mut() {
        t.extend(canopy_core::branchtrees::tree_status(&dir, &from).await);
    }
    entry["shells"] = json!(0);
    Ok(entry)
}

async fn publish(s: &AppState) {
    s.coordinator.hub.on_trees();
    if s.events.receiver_count() > 0
        && let Some(info) = crate::work_reads::tree_info(s).await
    {
        let _ = s
            .events
            .send(json!({"type":"trees","trees":info}).to_string());
    }
}

pub(crate) async fn working(s: &AppState, dir: &str) -> Option<String> {
    let repos = s.result.read().await;
    let repo = repos.repos.iter().find(|r| r.path == dir)?;
    if let Some(flow) = s.flows.flows.active_for(&repo.id) {
        return Some(format!(
            "workflow {} ({})",
            flow.get("id")?.as_str()?,
            flow.get("verb")?.as_str()?
        ));
    }
    canopy_core::treewords::runs_in_trees(&[dir], &s.runs.runner.list(), |repo_id| {
        repos
            .repos
            .iter()
            .find(|r| r.id == repo_id)
            .map(|r| r.path.as_str())
    })
    .shift_remove(dir)
}

type TreeError = (u16, String);

fn field<'a>(row: &'a Value, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Only remove the linked checkout for this record. Never fall back to
/// deleting a directory Git no longer associates with the recorded branch.
async fn remove(s: &AppState, repo: &Repo, row: &Value, force: bool) -> Result<(), TreeError> {
    let branch = field(row, "branch");
    let name = field(row, "slug");
    if name.is_empty()
        || Path::new(name).components().count() != 1
        || !matches!(
            Path::new(name).components().next(),
            Some(std::path::Component::Normal(_))
        )
        || !canopy_core::treewords::is_branch_name(branch)
    {
        return Err((409, "invalid kept tree record".into()));
    }
    let root = root(s, repo);
    let dir = join(&root, name);
    let refuse_work = async || {
        if !force && let Some(work) = working(s, &dir).await {
            return Err((
                409,
                format!("{work} is at work in tree {branch}; stop it first"),
            ));
        }
        Ok(())
    };
    refuse_work().await?;
    if !force {
        let state = field(row, "state");
        if state == "preparing" || state == "merging" {
            let activity = if state == "preparing" {
                "still being prepared"
            } else {
                "being merged"
            };
            return Err((
                409,
                format!("the tree is {activity}; wait, or remove it with force"),
            ));
        }
    }
    if force {
        let job = s.card_trees.preparing.lock().unwrap().get(&dir).cloned();
        if let Some(mut job) = job {
            // Setup owns the checkout until its process exits. It signals before
            // acquiring the record lock, so it cannot write into a replacement.
            let _ = job.wait_for(|finished| *finished).await;
        }
    }
    let git_dir = fs::canonicalize(&dir)
        .await
        .map_err(|e| (409, e.to_string()))?;
    let parent = fs::canonicalize(&root)
        .await
        .map_err(|e| (409, e.to_string()))?;
    if git_dir.parent() != Some(&parent)
        || fs::symlink_metadata(&dir)
            .await
            .is_ok_and(|m| m.is_symlink())
    {
        return Err((
            409,
            format!("{dir} is not a checkout in this repo's trees folder"),
        ));
    }
    let listing = git(&repo.path, &["worktree", "list", "--porcelain"]).await;
    if listing.code != 0
        || !canopy_core::git::parse_worktree_list(&listing.stdout)
            .into_iter()
            .skip(1)
            .any(|w| {
                !w.bare
                    && !w.prunable
                    && w.branch.as_deref() == Some(branch)
                    && std::fs::canonicalize(w.path).ok().as_ref() == Some(&git_dir)
            })
    {
        return Err((409, format!("git no longer lists {branch} at {dir}")));
    }
    if !force {
        let base = field(row, "base");
        let (status, ahead) =
            tokio::join!(git(&dir, &["status", "--porcelain=v2", "-uall"]), async {
                git(&dir, &["rev-list", "--count", &format!("{base}..HEAD")]).await
            });
        if status.code != 0 || ahead.code != 0 {
            return Err((
                409,
                "cannot read the tree's changes against its base".into(),
            ));
        }
        let files = canopy_core::git::count_status_entries(&status.stdout) as u64;
        let ahead = ahead
            .stdout
            .trim()
            .parse::<u64>()
            .map_err(|e| (409, e.to_string()))?;
        let shells = match s.shells.get() {
            Some(terms) => terms.shells_in(&dir).await as u64,
            None => 0,
        };
        if let Some(why) = canopy_core::treewords::remove_refusal(files, ahead, shells) {
            return Err((409, why));
        }
    }
    refuse_work().await?;
    s.tasks
        .lock()
        .await
        .end_tree(&dir)
        .await
        .map_err(|error| (500, error))?;
    let removed = if force {
        git(&repo.path, &["worktree", "remove", "--force", &dir]).await
    } else {
        git(&repo.path, &["worktree", "remove", &dir]).await
    };
    if removed.code != 0 {
        return Err((409, why(&removed, "git worktree remove")));
    }
    Ok(())
}

/// Git refuses a branch that is checked out by another worktree. Its
/// deletion follows the removal of the checkout from the shared record.
async fn drop_branch(repo: &Repo, branch: &str) -> Result<(), TreeError> {
    let dropped = git(&repo.path, &["branch", "-D", branch]).await;
    if dropped.code == 0 {
        Ok(())
    } else {
        Err((409, why(&dropped, "git branch")))
    }
}

async fn mutate(s: &Arc<AppState>, path: &str, body: &Value) -> Result<(u16, Value), TreeError> {
    if !body.is_object() {
        return Err((400, "malformed body".into()));
    }
    if canopy_core::flowslock::held_elsewhere(&s.config_dir) {
        return Err((409, "another canopy holds the flows lock".into()));
    }
    let all = path == "/api/trees/clean" && body.get("repo").is_none();
    let repos: Vec<_> = s
        .result
        .read()
        .await
        .repos
        .iter()
        .filter(|r| {
            if all {
                r.host.is_none() && Path::new(&r.path).is_absolute()
            } else {
                body["repo"] == r.id
            }
        })
        .cloned()
        .collect();
    if !all && repos.is_empty() {
        return Err((404, "no repo by that id".into()));
    }
    let mut removed = Vec::new();
    for repo in repos {
        if repo.host.is_some() || !Path::new(&repo.path).is_absolute() {
            return Err((
                400,
                "a tree is kept only for a repo on this backend's own disk".into(),
            ));
        }
        if path == "/api/trees/add" {
            let branch = field(body, "branch").trim();
            if branch.is_empty() {
                return Err((400, "branch must be a name".into()));
            }
            let base = body.get("base").map(|v| v.as_str().unwrap_or("").trim());
            if base == Some("") {
                return Err((400, "base must be a ref".into()));
            }
            let row = create(
                s,
                &repo,
                branch,
                base,
                body["caches"] != false,
                body["sync"] != false,
            )
            .await?;
            return Ok((201, json!({"tree":row})));
        }
        let guard = s.card_trees.writes.lock().await;
        let root = root(s, &repo);
        let mut rows = records(&root).await.map_err(|e| (500, e))?;
        if path == "/api/trees/clean" {
            let mut remaining = Vec::new();
            let mut branches = Vec::new();
            for row in rows {
                if row["state"] == "ready" && remove(s, &repo, &row, false).await.is_ok() {
                    branches.push((
                        field(&row, "branch").to_owned(),
                        crate::portpool::PortPool::tree_owner(&join(&root, field(&row, "slug"))),
                    ));
                    removed
                        .push(json!({"repoId":repo.id,"slug":row["slug"],"branch":row["branch"]}));
                } else {
                    remaining.push(row);
                }
            }
            if !branches.is_empty() {
                save(&root, &remaining).await.map_err(|e| (500, e))?;
                for (branch, owner) in branches {
                    s.ports.release(&owner);
                    let _ = drop_branch(&repo, &branch).await;
                }
            }
            continue;
        }
        let name = field(body, "tree").trim();
        if name.is_empty() {
            return Err((400, "tree must be a tree's slug or branch".into()));
        }
        let index = rows
            .iter()
            .position(|r| r["slug"] == name || r["branch"] == name)
            .ok_or_else(|| (404, format!("{} keeps no tree named {name}", repo.name)))?;
        if path == "/api/trees/auto" {
            let Some(sync_val) = body.get("sync").and_then(Value::as_bool) else {
                return Err((400, "sync must be true or false".into()));
            };
            rows[index]["sync"] = json!(sync_val);
            let dir = join(&root, field(&rows[index], "slug"));
            if !sync_val {
                s.card_trees.set_waiting(&dir, None);
            }
            let base = field(&rows[index], "base").to_owned();
            let mut tree = rows[index].clone();
            save(&root, &rows).await.map_err(|e| (500, e))?;
            drop(guard);
            publish(s).await;
            tree["dir"] = json!(dir);
            if let Some(obj) = tree.as_object_mut() {
                obj.extend(canopy_core::branchtrees::tree_status(&dir, &base).await);
            }
            return Ok((200, json!({ "tree": tree })));
        }
        if path == "/api/trees/sync" {
            if canopy_core::treewords::is_tree_card(&repo.source) {
                return Err((
                    400,
                    format!("{} is a worktree; sync it from its repo's card", repo.name),
                ));
            }
            let state_word = field(&rows[index], "state");
            if state_word == "preparing" {
                return Err((409, "the tree is still being prepared; wait for it".into()));
            }
            if state_word == "merging" {
                return Err((409, "the tree is being merged, which rebases it".into()));
            }
            let slug = field(&rows[index], "slug").to_owned();
            let base = field(&rows[index], "base").to_owned();
            let dir = join(&root, &slug);
            let at = rev_of(&repo.path, &base).await;
            s.card_trees.set_waiting(&dir, None);
            let outcome = canopy_core::branchtrees::sync_tree(&dir, &base).await;
            if let Some(at) = at {
                rows[index]["syncedTo"] = json!(at);
            }
            let stopped_note = match outcome {
                canopy_core::branchtrees::SyncOutcome::Ok { .. } => {
                    if rows[index]
                        .get("stopped")
                        .and_then(Value::as_str)
                        .is_some_and(|t| t.starts_with("sync stopped: "))
                    {
                        rows[index].as_object_mut().unwrap().shift_remove("stopped");
                    }
                    None
                }
                canopy_core::branchtrees::SyncOutcome::Stopped(why) => {
                    let note = format!("sync stopped: {why}");
                    let len = canopy_core::pathx::js_len(&note);
                    let trimmed = if len > 2000 {
                        format!("…{}", canopy_core::js::slice_units(&note, len - 2000, None))
                    } else {
                        note
                    };
                    rows[index]["stopped"] = json!(trimmed);
                    Some(trimmed)
                }
            };
            let mut tree = rows[index].clone();
            save(&root, &rows).await.map_err(|e| (500, e))?;
            drop(guard);
            publish(s).await;
            if let Some(note) = stopped_note {
                return Err((409, note));
            }
            tree["dir"] = json!(dir);
            if let Some(obj) = tree.as_object_mut() {
                obj.extend(canopy_core::branchtrees::tree_status(&dir, &base).await);
            }
            return Ok((200, json!({ "tree": tree })));
        }
        let row = &rows[index];
        if path == "/api/trees/merge" {
            if canopy_core::treewords::is_tree_card(&repo.source) {
                return Err((
                    400,
                    format!("{} is a worktree; merge it from its repo's card", repo.name),
                ));
            }
            let state_word = field(row, "state");
            if state_word == "preparing" {
                return Err((409, "the tree is still being prepared; wait for it".into()));
            }
            if state_word == "merging" {
                return Err((409, "the tree is being merged already".into()));
            }
            let branch = field(row, "branch").to_owned();
            let slug = field(row, "slug").to_owned();
            let base = field(row, "base").to_owned();
            let dir = join(&root, &slug);
            if let Some(work) = working(s, &dir).await {
                return Err((
                    409,
                    format!("{work} is at work in tree {branch}; stop it first"),
                ));
            }
            let opts = canopy_core::branchtrees::MergeOptions {
                commit: body.get("commit").and_then(Value::as_bool).unwrap_or(true),
                squash: body.get("squash").and_then(Value::as_bool).unwrap_or(true),
                keep: body.get("keep").and_then(Value::as_bool).unwrap_or(false),
            };
            let prior = row.clone();
            rows[index].as_object_mut().unwrap().shift_remove("stopped");
            rows[index]["state"] = json!("merging");
            let mut merging_tree = rows[index].clone();
            save(&root, &rows).await.map_err(|e| (500, e))?;
            drop(guard);
            let state_bg = s.clone();
            let repo_bg = repo.clone();
            let root_bg = root.clone();
            let dir_bg = dir.clone();
            let slug_bg = slug.clone();
            let branch_bg = branch.clone();
            let base_bg = base.clone();
            tokio::spawn(async move {
                let repo_for_gates = repo_bg.path.clone();
                let state_for_stop = state_bg.clone();
                let outcome = canopy_core::branchtrees::merge_tree(
                    &repo_bg.path,
                    &dir_bg,
                    &branch_bg,
                    &base_bg,
                    opts,
                    move |tree_dir| async move {
                        let gates_val =
                            tokio::task::spawn_blocking(move || {
                                canopy_core::gates::read_gates(&repo_for_gates)
                            })
                            .await
                            .ok()
                            .and_then(Result::ok)
                            .unwrap_or_else(|| json!({}));
                        let gates = gates_val
                            .get("gates")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        for g in gates {
                            let name = g.get("name").and_then(Value::as_str).unwrap_or("");
                            let Some(run) = g.get("run").and_then(Value::as_str) else {
                                continue;
                            };
                            let r = exec(
                                &["sh", "-lc", run],
                                &ExecOptions {
                                    cwd: Some(tree_dir.clone()),
                                    timeout_ms: Some(10 * 60_000),
                                    ..Default::default()
                                },
                            )
                            .await;
                            if r.code != 0 {
                                let out = format!("{}{}", r.stdout, r.stderr);
                                let msg = format!("gate {name} exited {}\n{out}", r.code);
                                return Some(msg.trim().to_string());
                            }
                        }
                        None
                    },
                    Some(move |tree_dir: String| async move {
                        let _ = state_for_stop.tasks.lock().await.end_tree(&tree_dir).await;
                        Ok(())
                    }),
                )
                .await;
                let guard = state_bg.card_trees.writes.lock().await;
                if let Ok(mut rows) = records(&root_bg).await
                    && let Some(pos) = rows.iter().position(|r| r["slug"] == slug_bg)
                {
                    match outcome {
                        canopy_core::branchtrees::MergeOutcome::Ok { .. } if !opts.keep => {
                            rows.remove(pos);
                            let owner = crate::portpool::PortPool::tree_owner(&dir_bg);
                            state_bg.ports.release(&owner);
                        }
                        canopy_core::branchtrees::MergeOutcome::Ok { .. } => {
                            let mut back = prior;
                            back.as_object_mut().unwrap().shift_remove("stopped");
                            rows[pos] = back;
                        }
                        canopy_core::branchtrees::MergeOutcome::Stopped(why) => {
                            let mut back = prior;
                            let note = format!("merge stopped: {why}");
                            let len = canopy_core::pathx::js_len(&note);
                            let trimmed = if len > 2000 {
                                format!(
                                    "…{}",
                                    canopy_core::js::slice_units(&note, len - 2000, None)
                                )
                            } else {
                                note
                            };
                            back["stopped"] = json!(trimmed);
                            rows[pos] = back;
                        }
                    }
                    let _ = save(&root_bg, &rows).await;
                }
                drop(guard);
                let _ = state_bg.rescan().await;
                publish(&state_bg).await;
            });
            publish(s).await;
            merging_tree["dir"] = json!(dir);
            if let Some(obj) = merging_tree.as_object_mut() {
                obj.extend(canopy_core::branchtrees::tree_status(&dir, &base).await);
            }
            return Ok((200, json!({ "tree": merging_tree })));
        }
        remove(s, &repo, row, body["force"] == true).await?;
        let branch = field(row, "branch").to_owned();
        let owner = crate::portpool::PortPool::tree_owner(&join(&root, field(row, "slug")));
        let slug = rows.remove(index)["slug"].clone();
        save(&root, &rows).await.map_err(|e| (500, e))?;
        s.ports.release(&owner);
        let deleted = if body["deleteBranch"] == true {
            drop_branch(&repo, &branch).await
        } else {
            Ok(())
        };
        drop(guard);
        let _ = s.rescan().await;
        publish(s).await;
        deleted?;
        return Ok((200, json!({"removed":slug})));
    }
    if !removed.is_empty() {
        let _ = s.rescan().await;
        publish(s).await;
    }
    Ok((200, json!({"removed":removed})))
}

pub(crate) async fn route(
    axum::extract::State(s): axum::extract::State<Arc<AppState>>,
    uri: axum::http::Uri,
    body: axum::body::Bytes,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let (status, reply) = mutate(&s, uri.path(), &body)
        .await
        .unwrap_or_else(|(status, msg)| (status, json!({"error":msg})));
    if status == 501 {
        return crate::routes::not_ported(axum::http::Method::POST, uri).await;
    }
    (
        axum::http::StatusCode::from_u16(status).unwrap(),
        axum::Json(reply),
    )
        .into_response()
}
