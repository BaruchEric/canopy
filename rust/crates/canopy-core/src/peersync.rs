//! Peer sync, the half that runs git (`src/core/peersync.ts`): WIP
//! snapshots, fetches by URL, fast-forwards, origin tracking refs carried
//! forward, clones of what a peer has and this machine lacks, the seed
//! copy of ignored files, a take of a peer's WIP and a track of its
//! branch, a move's reset, and the gate's checks of what a peer's ssh key
//! may reach. Every git call goes through exec.rs's `git()`. The decisions
//! and parsers are in peers.rs.
//!
//! Where the Rust differs in form:
//! - `syncRepo` and `syncAll` hand back a shared future (`Shared`) where
//!   the TypeScript hands back a shared promise: a second call for the same
//!   repo, or the same root, while one runs gets the running one. A shared
//!   future starts at its first poll, a promise at once; every caller
//!   awaits it straight away, so nothing tells the two apart.
//! - `PassOptions::ssh` stands in for the ssh command git's fetches and
//!   clones use, for a test that needs a peer that does not answer. The
//!   TypeScript's test ran the real ssh at a name that cannot resolve; a
//!   test here never runs ssh. None, as the CLI and the server pass it, is
//!   canopy's own (`git_ssh_command(config_dir())`).
//! - A function that throws in the TypeScript returns `Err` with the same
//!   words; one that cannot fail here (git() never throws) returns its
//!   value.

use crate::exec::{ExecOptions, ExecResult, GitTimeout, exec, git, git_with, on_host};
use crate::fserr::bun_message;
use crate::host::shell_quote;
use crate::jsdate::iso_string;
use crate::pathx::{
    JS_DOT, JS_S, dirname, join, js_cmp, js_trim, locale_cmp, normalize, relative, resolve,
    resolve_from,
};
use crate::peers::{
    BUSY_MARKERS, Moved, NO_PUSH, PEER_SKIP_RUNS, Peer, PeerBranch, PeerOnly, PeerRole, PeerSeen,
    PeerState, PeerWip, RefLine, Tip, Upstream, WIP_PATHS, Would, ff_target, is_peer_name,
    is_run_branch, is_safe_rel, parse_name_status, parse_quoted_words, parse_ref_lines,
    parse_wip_lines, peer_missing, peer_refspecs, peer_unreachable, peer_url, repo_wanted,
    seed_wanted, unreachable_line,
};
use crate::remote::parse_remote;
use crate::scan::SEEDS_DIR;
use crate::seedgit::{seeds_dir_of, seeds_root_of};
use crate::seedmirror::{MIRRORS_DIR, mirror_path, mirror_slug};
use crate::sessions::is_session_id;
use crate::store::config_dir;
use crate::types::now_ms;
use futures_util::FutureExt as _;
use futures_util::future::{BoxFuture, Shared};
use regex::Regex;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

fn trim(s: &str) -> String {
    js_trim(s).to_string()
}

fn exists(p: &str) -> bool {
    std::path::Path::new(p).exists()
}

/// `realpathSync()`, None where it throws.
fn real(p: &str) -> Option<String> {
    std::fs::canonicalize(p)
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

fn pairs(env: &[(String, String)]) -> Vec<(&str, &str)> {
    env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `currentBranch()`: the branch HEAD is on, None when HEAD is detached or
/// the branch has no commit yet.
pub async fn current_branch(repo: &str) -> Option<String> {
    let r = git(repo, &["symbolic-ref", "-q", "--short", "HEAD"]).await;
    if r.code != 0 {
        return None;
    }
    let head = git(repo, &["rev-parse", "-q", "--verify", "HEAD"]).await;
    (head.code == 0).then(|| trim(&r.stdout))
}

/// `isDirty()`: fails closed. A repo git can't read status for is treated
/// as dirty, since "clean" is what lets a take write straight into the
/// working tree, and a status git can't answer is not a promise of a clean
/// one.
pub async fn is_dirty(repo: &str) -> bool {
    let r = git(
        repo,
        &["status", "--porcelain", "-z", "--untracked-files=normal"],
    )
    .await;
    r.code != 0 || !r.stdout.is_empty()
}

async fn git_path(repo: &str, name: &str) -> String {
    let r = git(repo, &["rev-parse", "--git-path", name]).await;
    let p = trim(&r.stdout);
    if p.starts_with('/') {
        p
    } else {
        join(repo, &p)
    }
}

/// `isBusy()`: a merge, rebase, cherry-pick, revert, bisect or held index
/// anywhere in the repo.
pub async fn is_busy(repo: &str) -> bool {
    for m in BUSY_MARKERS {
        if exists(&git_path(repo, m).await) {
            return true;
        }
    }
    false
}

/// The committer time of a ref's commit, in ms; None when the ref or its
/// log entry cannot be read.
async fn commit_time_ms(repo: &str, r: &str) -> Option<i64> {
    let out = git(repo, &["log", "-1", "--format=%ct", r]).await;
    if out.code != 0 {
        return None;
    }
    let secs = crate::js::number_of(js_trim(&out.stdout));
    secs.is_finite().then_some((secs * 1000.0) as i64)
}

/// What a snapshot picks up: the whole worktree except node_modules at any
/// depth. A repo whose .gitignore misses node_modules (or lost the nested
/// .gitignore that listed it) would otherwise snapshot and ship every
/// installed package to each peer. Tracked files under node_modules keep
/// their indexed version; changes to them are not carried.
const SNAPSHOT_PATHS: [&str; 3] = [
    ":(top)",
    ":(top,exclude,glob)**/node_modules",
    ":(top,exclude,glob)**/node_modules/**",
];

/// `mkdtemp(join(tmpdir(), prefix))`: a new folder of this process's own,
/// mode 0700.
fn make_temp_dir(prefix: &str) -> Result<String, String> {
    use rand::Rng as _;
    use std::os::unix::fs::DirBuilderExt as _;
    let base = std::env::temp_dir().to_string_lossy().into_owned();
    let base = if base.len() > 1 {
        base.trim_end_matches('/').to_string()
    } else {
        base
    };
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut last = None;
    for _ in 0..100 {
        let mut bytes = [0u8; 6];
        rand::rng().fill_bytes(&mut bytes);
        let tail: String = bytes
            .iter()
            .map(|b| LETTERS[*b as usize % LETTERS.len()] as char)
            .collect();
        let dir = join(&base, &format!("{prefix}{tail}"));
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => {
                return Err(bun_message(
                    &e,
                    "mkdtemp",
                    &join(&base, &format!("{prefix}XXXXXX")),
                ));
            }
        }
    }
    Err(last.map_or_else(|| "mkdtemp failed".into(), |e| e.to_string()))
}

/// The tree the working copy would commit, built in a copy of the index so
/// the user's own index is never written or locked. Dry runs also keep new
/// objects out of the repo's real store: new blobs and the tree land in a
/// scratch object directory that reads existing objects through the real
/// one as an alternate, so nothing is written there.
async fn worktree_tree(repo: &str, dry: bool) -> Result<Option<String>, String> {
    let dir = make_temp_dir("canopy-wip-")?;
    let out = worktree_tree_in(repo, dry, &dir).await;
    let _ = std::fs::remove_dir_all(&dir);
    out
}

async fn worktree_tree_in(repo: &str, dry: bool, dir: &str) -> Result<Option<String>, String> {
    let index = join(dir, "index");
    let real_index = git_path(repo, "index").await;
    if exists(&real_index) {
        std::fs::copy(&real_index, &index).map_err(|e| bun_message(&e, "copyfile", &real_index))?;
        // The copy keeps the real index's time, rounded down. git rereads an
        // entry as new as its index, and a copy stamped now would pass off a
        // same-size edit made in the entry's own second as unchanged.
        let modified = std::fs::metadata(&real_index)
            .and_then(|m| m.modified())
            .map_err(|e| bun_message(&e, "stat", &real_index))?;
        let secs = modified
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        let times = std::fs::FileTimes::new().set_accessed(at).set_modified(at);
        std::fs::File::options()
            .write(true)
            .open(&index)
            .and_then(|f| f.set_times(times))
            .map_err(|e| bun_message(&e, "utime", &index))?;
    }
    let mut env: Vec<(String, String)> = vec![("GIT_INDEX_FILE".into(), index)];
    if dry {
        let scratch_objects = join(dir, "objects");
        std::fs::create_dir_all(&scratch_objects)
            .map_err(|e| bun_message(&e, "mkdir", &scratch_objects))?;
        env.push(("GIT_OBJECT_DIRECTORY".into(), scratch_objects));
        env.push((
            "GIT_ALTERNATE_OBJECT_DIRECTORIES".into(),
            git_path(repo, "objects").await,
        ));
    }
    let mut add = vec!["add", "-A", "--"];
    add.extend(SNAPSHOT_PATHS);
    if git_with(repo, &add, GitTimeout::from(60_000), &pairs(&env))
        .await
        .code
        != 0
    {
        return Ok(None);
    }
    let t = git_with(
        repo,
        &["write-tree"],
        GitTimeout::from(30_000),
        &pairs(&env),
    )
    .await;
    Ok((t.code == 0).then(|| trim(&t.stdout)))
}

/// `readState()`: a file's text, "" when it is genuinely not there
/// (ENOENT, or ENOTDIR under a path that is a file). Anything else is an
/// error: a state file that can't be read is not proof of no state.
fn read_state(path: &str) -> std::io::Result<String> {
    match std::fs::read(path) {
        Ok(b) => Ok(String::from_utf8_lossy(&b).into_owned()),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(String::new())
        }
        Err(e) => Err(e),
    }
}

/// Branches some worktree here is on, the main one or a linked one: the
/// ones `git worktree list` names, plus any a worktree is rebasing or
/// bisecting. Both detach HEAD, which drops the branch from that listing,
/// though git itself still counts it as checked out (and so does this).
/// None when git can't list the worktrees or a state file can't be read.
async fn occupied_branches(repo: &str) -> Option<HashSet<String>> {
    let list = git(repo, &["worktree", "list", "--porcelain"]).await;
    let c = git(repo, &["rev-parse", "--git-common-dir"]).await;
    if list.code != 0 || c.code != 0 {
        return None;
    }
    let mut out: HashSet<String> = list
        .stdout
        .split('\n')
        .filter_map(|l| l.strip_prefix("branch refs/heads/"))
        .map(String::from)
        .collect();
    let common_raw = trim(&c.stdout);
    let common = if common_raw.starts_with('/') {
        common_raw
    } else {
        join(repo, &common_raw)
    };
    let linked: Vec<String> = match std::fs::read_dir(join(&common, "worktrees")) {
        Ok(rd) => rd
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
        Err(_) => return None,
    };
    let mut dirs = vec![common.clone()];
    dirs.extend(linked.iter().map(|d| join(&join(&common, "worktrees"), d)));
    for dir in dirs {
        for f in ["rebase-merge/head-name", "rebase-apply/head-name"] {
            let head = trim(&read_state(&join(&dir, f)).ok()?);
            if let Some(b) = head.strip_prefix("refs/heads/") {
                out.insert(b.into());
            }
        }
        // The branch's short name, or a hash when the bisect began detached.
        let start = trim(&read_state(&join(&dir, "BISECT_START")).ok()?);
        if !start.is_empty() {
            out.insert(start);
        }
    }
    Some(out)
}

/// A snapshot is one checkout's uncommitted work, so once no worktree here
/// is on its branch (switched away from, or merged and deleted) it is
/// stale, and nothing else would ever clear it, here or on a peer that
/// fetched it. Each delete is a compare-and-swap on the hash just read.
/// When the occupied branches can't be told, nothing goes: keeping a stale
/// snapshot is the safe side.
async fn drop_stale_wips(repo: &str, current: &str) {
    let Some(busy) = occupied_branches(repo).await else {
        return;
    };
    let r = git(
        repo,
        &[
            "for-each-ref",
            "--format=%(objectname) %(refname)",
            "refs/wip/",
        ],
    )
    .await;
    if r.code != 0 {
        return;
    }
    for RefLine { r#ref, hash } in parse_ref_lines(&r.stdout) {
        let branch = &r#ref["refs/wip/".len().min(r#ref.len())..];
        if branch != current && !busy.contains(branch) {
            git(repo, &["update-ref", "-d", &r#ref, &hash]).await;
        }
    }
}

/// What a snapshot of the branch checked out came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub branch: String,
    pub at: i64,
    pub wrote: bool,
}

/// `snapshotWip()`: this checkout's uncommitted work as
/// `refs/wip/<branch>`, a commit on HEAD. None for a detached HEAD, a run
/// branch, a clean tree (which drops the old snapshot) or a write that
/// failed. Err where the TypeScript throws (the scratch index will not
/// copy).
pub async fn snapshot_wip(
    repo: &str,
    self_name: &str,
    dry: bool,
) -> Result<Option<Snapshot>, String> {
    let Some(branch) = current_branch(repo).await else {
        return Ok(None);
    };
    // a checkout on a run branch keeps its work here, like the branch itself
    if is_run_branch(&branch) {
        return Ok(None);
    }
    // First, so a stale ref in the way of this branch's (refs/wip/feat under
    // feat/x) is gone before the write below.
    if !dry {
        drop_stale_wips(repo, &branch).await;
    }
    let r = format!("refs/wip/{branch}");
    let had = git(repo, &["rev-parse", "-q", "--verify", &r]).await;
    if !is_dirty(repo).await {
        if had.code == 0 && !dry {
            let d = git(repo, &["update-ref", "-d", &r, js_trim(&had.stdout)]).await;
            if d.code != 0 {
                let still = git(repo, &["rev-parse", "-q", "--verify", &r]).await;
                if still.code == 0 {
                    return Ok(None); // real failure, the ref is still there
                }
            }
        }
        return Ok(None);
    }
    let Some(tree) = worktree_tree(repo, dry).await? else {
        return Ok(None);
    };
    // Dirty only in what a snapshot leaves out (an untracked node_modules):
    // nothing to carry, so treat it like a clean tree.
    let head_tree = git(repo, &["rev-parse", "HEAD^{tree}"]).await;
    if head_tree.code == 0 && js_trim(&head_tree.stdout) == tree {
        if had.code == 0 && !dry {
            git(repo, &["update-ref", "-d", &r, js_trim(&had.stdout)]).await;
        }
        return Ok(None);
    }
    if had.code == 0 {
        let last = git(repo, &["rev-parse", &format!("{r}^{{tree}}")]).await;
        if js_trim(&last.stdout) == tree {
            // Same tree, but only a no-op when HEAD hasn't moved past the
            // snapshot's own parent; otherwise a fresh snapshot is still due.
            let parent = git(repo, &["rev-parse", &format!("{r}^")]).await;
            let head = git(repo, &["rev-parse", "HEAD"]).await;
            if parent.code == 0
                && head.code == 0
                && js_trim(&parent.stdout) == js_trim(&head.stdout)
            {
                let at = commit_time_ms(repo, &r).await.unwrap_or_else(now_ms);
                return Ok(Some(Snapshot {
                    branch,
                    at,
                    wrote: false,
                }));
            }
        }
    }
    let at = now_ms();
    if dry {
        return Ok(Some(Snapshot {
            branch,
            at,
            wrote: true,
        }));
    }
    // Environment identity, not config: a machine's own git identity may be
    // unset (a container with no user.email), and a wip snapshot is canopy's
    // commit, not the user's.
    let email = format!("canopy@{self_name}");
    let identity = [
        ("GIT_AUTHOR_NAME", "canopy"),
        ("GIT_AUTHOR_EMAIL", email.as_str()),
        ("GIT_COMMITTER_NAME", "canopy"),
        ("GIT_COMMITTER_EMAIL", email.as_str()),
    ];
    let message = format!(
        "wip {self_name} {}",
        iso_string(at as f64).unwrap_or_default()
    );
    let c = git_with(
        repo,
        &["commit-tree", &tree, "-p", "HEAD", "-m", &message],
        GitTimeout::from(30_000),
        &identity,
    )
    .await;
    if c.code != 0 {
        return Ok(None);
    }
    let new = trim(&c.stdout);
    let old = trim(&had.stdout);
    let mut args = vec!["update-ref", "-m", "canopy wip", r.as_str(), new.as_str()];
    if had.code == 0 {
        args.push(old.as_str());
    }
    if git(repo, &args).await.code != 0 {
        return Ok(None);
    }
    Ok(Some(Snapshot {
        branch,
        at,
        wrote: true,
    }))
}

/// `gitSshCommand()`: ssh for git's own fetches, sharing canopy's per-host
/// connection. git runs GIT_SSH_COMMAND through a shell, so the
/// ControlPath is quoted as one word: unquoted, a controlDir with a space
/// or a shell metacharacter would split or expand into something else.
/// Single quotes also keep "%C" literal text for ssh itself to expand.
pub fn git_ssh_command(control_dir: &str) -> String {
    format!(
        "ssh -o BatchMode=yes -o ConnectTimeout=10 -o ControlMaster=auto -o {} -o ControlPersist=120",
        shell_quote(&format!("ControlPath={}", join(control_dir, "ssh-%C")))
    )
}

/// Whether the repo at `repo` keeps a config of its own: its gitdir is its
/// common dir. A linked worktree's common dir is its main repo's .git, so a
/// remote written there would rewrite the main repo's. A checked-out
/// submodule or a --separate-git-dir repo keeps its gitdir somewhere else,
/// but that gitdir is its own common dir too, so both still pass.
async fn owns_config(repo: &str) -> bool {
    let r = git(
        repo,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
        ],
    )
    .await;
    if r.code != 0 {
        return false;
    }
    let out = trim(&r.stdout);
    let mut lines = out.split('\n');
    let (Some(git_dir), Some(common)) = (lines.next(), lines.next()) else {
        return false;
    };
    if git_dir.is_empty() || common.is_empty() {
        return false;
    }
    match (real(git_dir), real(common)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// `initRepo()`: adds or repairs each git peer's remote. Safe to repeat.
/// Writes nothing in a repo whose config is not its own (`owns_config`),
/// whatever led here.
pub async fn init_repo(repo: &str, id: &str, peers: &[Peer], dry: bool) {
    if dry || !owns_config(repo).await {
        return;
    }
    for p in peers.iter().filter(|p| p.role == PeerRole::Git) {
        let url = peer_url(p, id);
        let got = git(repo, &["remote", "get-url", &p.name]).await;
        let has = got.code == 0;
        if has {
            // A remote already named for this peer counts as canopy's own
            // when either its pushurl is the no-push marker, or its url is
            // exactly what canopy would have written here: the second case
            // is what a crash between `remote add` and the marker looks
            // like, and is repaired rather than mistaken for a stranger's
            // forever. Neither match means the user's own remote; leave it
            // alone and skip this peer for this repo (the fetch goes by URL
            // and explicit refspecs, so the pass still reaches this peer).
            if js_trim(&got.stdout) != url {
                let pushurl = git(
                    repo,
                    &["config", "--get", &format!("remote.{}.pushurl", p.name)],
                )
                .await;
                if pushurl.code != 0 || js_trim(&pushurl.stdout) != NO_PUSH {
                    continue;
                }
            }
        }
        let verb = if has { "set-url" } else { "add" };
        git(repo, &["remote", verb, &p.name, &url]).await;
        // Written right after the add/set-url, before the refspecs and
        // tagOpt: a crash here leaves a remote whose url alone already marks
        // it as canopy's own (the check above), so the next init repairs it.
        let key = |k: &str| format!("remote.{}.{k}", p.name);
        git(repo, &["config", &key("pushurl"), NO_PUSH]).await;
        let [heads, wip] = peer_refspecs(&p.name);
        git(repo, &["config", "--replace-all", &key("fetch"), &heads]).await;
        git(repo, &["config", "--add", &key("fetch"), &wip]).await;
        git(repo, &["config", "--add", &key("fetch"), PEER_SKIP_RUNS]).await;
        git(repo, &["config", &key("tagOpt"), "--no-tags"]).await;
    }
}

/// What one peer's fetch came to; `Unreachable` holds the stderr line that
/// said so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchOutcome {
    Ok,
    Missing,
    Unreachable(String),
    Error(String),
}

/// A peer fetch ends after this long without a byte of progress, and at
/// the cap however busy it is. The fixed 60 s these replaced ended every
/// fetch of a big upstream update, and each kill left its partial pack
/// behind (85 passes, 100 GiB, a full root disk on the mini, 2026-10-25).
pub const FETCH_IDLE_MS: u64 = 90_000;
pub const FETCH_CAP_MS: u64 = 30 * 60_000;
/// a tmp pack nothing has written for this long has no index-pack behind it
pub const TMP_PACK_STALE_MS: i64 = 60 * 60_000;
const FETCH_TIMEOUT: GitTimeout = GitTimeout {
    total: FETCH_CAP_MS,
    idle: Some(FETCH_IDLE_MS),
};

fn is_tmp_pack(name: &str) -> bool {
    name.starts_with("tmp_pack_") || name.starts_with("tmp_idx_")
}

async fn pack_dir_of(repo: &str) -> String {
    git_path(repo, "objects/pack").await
}

/// The tmp packs in a pack folder, as it lists them; none when it will not
/// list.
fn tmp_packs(pack_dir: &str) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(pack_dir) else {
        return vec![];
    };
    rd.filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| is_tmp_pack(n))
        .collect()
}

/// `sweepTmpPacks()`: removes what a killed fetch leaves in objects/pack:
/// the tmp packs that appeared during a fetch of ours that failed (`before`
/// is what was there when it started), and any tmp pack older than
/// `TMP_PACK_STALE_MS` from an earlier kill. A live index-pack writes its
/// pack continuously, so a fresh one that is not ours (the user's own
/// fetch) stays. Returns the names removed.
pub async fn sweep_tmp_packs(repo: &str, before: Option<&[String]>, now: i64) -> Vec<String> {
    let pack_dir = pack_dir_of(repo).await;
    let mut gone = vec![];
    for name in tmp_packs(&pack_dir) {
        let file = join(&pack_dir, &name);
        let mut ours = before.is_some_and(|b| !b.contains(&name));
        if !ours {
            let Ok(m) = std::fs::symlink_metadata(&file) else {
                continue; // gone already
            };
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_millis() as i64);
            ours = now - mtime > TMP_PACK_STALE_MS;
        }
        if !ours {
            continue;
        }
        match std::fs::remove_file(&file) {
            Ok(()) => gone.push(name),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => gone.push(name),
            // held by something else: the next pass looks again
            Err(_) => {}
        }
    }
    gone
}

/// fetch's progress lines, which `--progress` puts on stderr so the idle
/// timeout has something to watch; not what an error should quote
fn is_progress(line: &str) -> bool {
    const WORDS: [&str; 10] = [
        "Enumerating",
        "Counting",
        "Compressing",
        "Receiving",
        "Resolving",
        "Unpacking",
        "Updating",
        "Writing",
        "Finding",
        "Total",
    ];
    let rest = line.strip_prefix("remote: ").unwrap_or(line);
    let starts = |s: &str| {
        WORDS.iter().any(|w| {
            s.strip_prefix(w).is_some_and(|after| {
                !after
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
            })
        })
    };
    starts(rest) || starts(line)
}

fn fetch_error(stderr: &str, code: i32) -> String {
    stderr
        .split(['\r', '\n'])
        .map(js_trim)
        .rfind(|l| !l.is_empty() && !is_progress(l))
        .map(String::from)
        .unwrap_or_else(|| {
            format!(
                "git fetch exited {code} (silent {}s, or past {} min)",
                FETCH_IDLE_MS / 1000,
                FETCH_CAP_MS / 60_000
            )
        })
}

/// `fetchPeer()`: fetches a peer by URL and explicit refspecs rather than
/// by remote name, so it works whether or not `init_repo` has ever run:
/// dry mode skips it, and a named-remote fetch would then read every repo
/// as "missing" for having no such remote.
pub async fn fetch_peer(
    repo: &str,
    id: &str,
    peer: &Peer,
    env: &[(String, String)],
) -> FetchOutcome {
    let [heads, wip] = peer_refspecs(&peer.name);
    let before = tmp_packs(&pack_dir_of(repo).await);
    let mut fenv: Vec<(&str, &str)> = vec![("GIT_TERMINAL_PROMPT", "0")];
    fenv.extend(pairs(env));
    let url = peer_url(peer, id);
    let r = git_with(
        repo,
        &[
            "fetch",
            "--prune",
            "--no-tags",
            "--progress",
            &url,
            &heads,
            &wip,
            PEER_SKIP_RUNS,
        ],
        FETCH_TIMEOUT,
        &fenv,
    )
    .await;
    sweep_tmp_packs(repo, (r.code != 0).then_some(before.as_slice()), now_ms()).await;
    if r.code == 0 {
        FetchOutcome::Ok
    } else if peer_unreachable(&r.stderr) {
        FetchOutcome::Unreachable(unreachable_line(&r.stderr))
    } else if peer_missing(&r.stderr) {
        FetchOutcome::Missing
    } else {
        FetchOutcome::Error(fetch_error(&r.stderr, r.code))
    }
}

/// This repo's branches and each peer's, in for-each-ref's order, run
/// branches left out on both sides.
#[derive(Debug, Clone, Default)]
pub struct Tips {
    pub local: Vec<(String, String)>,
    pub by_peer: Vec<(String, Vec<(String, String)>)>,
}

/// `peerTips()`.
pub async fn peer_tips(repo: &str, peers: &[String]) -> Tips {
    let fmt = "--format=%(objectname) %(refname)";
    let heads = git(repo, &["for-each-ref", fmt, "refs/heads/"]).await;
    let local = parse_ref_lines(&heads.stdout)
        .into_iter()
        .filter_map(|l| {
            let name = l.r#ref.strip_prefix("refs/heads/")?.to_string();
            (!is_run_branch(&name)).then_some((name, l.hash))
        })
        .collect();
    let mut by_peer = vec![];
    for p in peers {
        let prefix = format!("refs/remotes/{p}/");
        let r = git(repo, &["for-each-ref", fmt, &prefix]).await;
        let m: Vec<(String, String)> = parse_ref_lines(&r.stdout)
            .into_iter()
            .filter_map(|l| {
                let name = l.r#ref.strip_prefix(&prefix)?.to_string();
                (l.r#ref != format!("{prefix}HEAD") && !is_run_branch(&name))
                    .then_some((name, l.hash))
            })
            .collect();
        by_peer.push((p.clone(), m));
    }
    Tips { local, by_peer }
}

/// ahead and behind as seen from the peer tip's side: ahead is commits the
/// peer has that we don't, behind is commits we have that the peer doesn't.
async fn counts(repo: &str, local: &str, tip: &str) -> (u64, u64) {
    let r = git(
        repo,
        &[
            "rev-list",
            "--left-right",
            "--count",
            &format!("{local}...{tip}"),
        ],
    )
    .await;
    let mut n = js_trim(&r.stdout)
        .split_whitespace()
        .map(|w| w.parse::<u64>().unwrap_or(0));
    let behind = n.next().unwrap_or(0);
    let ahead = n.next().unwrap_or(0);
    (ahead, behind)
}

async fn ancestor(repo: &str, a: &str, b: &str) -> bool {
    a == b || git(repo, &["merge-base", "--is-ancestor", b, a]).await.code == 0
}

/// What a fast-forward pass did to one repo.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FfOut {
    pub moved: Vec<Moved>,
    pub diverged: Vec<PeerBranch>,
    pub peer_only: Vec<PeerOnly>,
    /// dry mode's moves; None when not dry
    pub would: Option<Vec<Would>>,
}

/// `fastForward()`: each branch moved to the peer tip that contains every
/// other one ahead of it, the checked-out branch by `merge --ff-only` and
/// any other by compare-and-swap.
pub async fn fast_forward(repo: &str, peers: &[String], dry: bool) -> FfOut {
    let mut out = FfOut {
        would: Some(vec![]),
        ..Default::default()
    };
    let tips = peer_tips(repo, peers).await;
    for (peer, branches) in &tips.by_peer {
        for (b, _) in branches {
            if !tips.local.iter().any(|(n, _)| n == b) {
                out.peer_only.push(PeerOnly {
                    peer: peer.clone(),
                    branch: b.clone(),
                });
            }
        }
    }
    let head = current_branch(repo).await;
    let busy = is_busy(repo).await;
    let dirty = is_dirty(repo).await;
    for (branch, mine) in &tips.local {
        let mut list: Vec<Tip> = vec![];
        for (peer, branches) in &tips.by_peer {
            if let Some((_, h)) = branches.iter().find(|(n, _)| n == branch)
                && h != mine
            {
                let (ahead, behind) = counts(repo, mine, h).await;
                list.push(Tip {
                    peer: peer.clone(),
                    hash: h.clone(),
                    ahead,
                    behind,
                });
            }
        }
        if list.is_empty() {
            continue;
        }
        // Pairwise containment among the tips, asked once each.
        let mut known: HashMap<String, bool> = HashMap::new();
        for a in &list {
            for b in &list {
                let yes = ancestor(repo, &a.hash, &b.hash).await;
                known.insert(format!("{}>{}", a.hash, b.hash), yes);
            }
        }
        let d = ff_target(branch, &list, |a, b| {
            a == b || known.get(&format!("{a}>{b}")) == Some(&true)
        });
        out.diverged.extend(d.diverged);
        let Some((to_peer, to_hash)) = d.to else {
            continue;
        };
        // Busy (a rebase, merge, cherry-pick... anywhere in the repo) blocks
        // every branch, checked out or not: a detached-HEAD rebase reports
        // no current branch at all, so the branch it is rewriting would
        // otherwise slip through the checked-out-only guard below. Dirty
        // only ever threatens the branch actually checked out. A branch
        // checked out in a linked worktree is left alone like a dirty one:
        // update-ref would move it under that worktree, whose next commit
        // would then undo the peer's.
        let is_head = head.as_deref() == Some(branch.as_str());
        if busy || (is_head && dirty) {
            continue;
        }
        if !is_head && branch_in_use(repo, branch).await {
            continue;
        }
        if dry {
            if let Some(w) = out.would.as_mut() {
                w.push(Would {
                    branch: branch.clone(),
                    to: to_hash,
                    peer: to_peer,
                });
            }
            continue;
        }
        let r = if is_head {
            git(repo, &["merge", "--ff-only", "--quiet", &to_hash]).await
        } else {
            git(
                repo,
                &[
                    "update-ref",
                    "-m",
                    &format!("canopy: fast-forward from {to_peer}"),
                    &format!("refs/heads/{branch}"),
                    &to_hash,
                    mine,
                ],
            )
            .await
        };
        if r.code == 0 {
            out.moved.push(Moved {
                branch: branch.clone(),
                from: mine.clone(),
                to: to_hash,
                peer: to_peer,
            });
        }
    }
    if !dry {
        out.would = None;
    }
    out
}

const TRACKING: &str = "refs/remotes/";

/// `advanceUpstreams()`: carries a peer's view of a branch's upstream
/// forward onto this clone's own tracking ref: `origin`, or whatever remote
/// the branch follows. The pass fast-forwards a branch from the peer, but
/// nothing here fetches that remote when it is someone else's repo or a
/// private one this machine has no credentials for, so `origin/main` would
/// stay wherever the clone left it and every commit the pass brought in
/// would read as unpushed. A branch that follows a peer remote itself
/// (`peer_remotes`) is the fast-forward's business.
///
/// Only a branch that reads ahead of (or diverged from) its upstream is
/// looked at, and only that upstream is asked of the peer, by name. The
/// upstream moves only forward (the current ref an ancestor of the peer's),
/// by compare-and-swap, so a fresher fetch of origin here is never undone.
/// Read-only on the peer: an ls-remote and, when the peer's tip is not here
/// yet, a fetch of that one ref into nothing but the object store. Best
/// effort: any failure leaves the ref where it was.
pub async fn advance_upstreams(
    repo: &str,
    id: &str,
    peer: &Peer,
    env: &[(String, String)],
    dry: bool,
    peer_remotes: &[String],
) -> Vec<Upstream> {
    let mut out = vec![];
    if dry {
        return out;
    }
    let r = git(
        repo,
        &[
            "for-each-ref",
            "--format=%(upstream)%00%(upstream:trackshort)",
            "refs/heads/",
        ],
    )
    .await;
    if r.code != 0 {
        return out;
    }
    let mut wanted: Vec<String> = vec![];
    for line in r.stdout.split('\n') {
        let mut parts = line.split('\0');
        let up = parts.next().unwrap_or("");
        let track = parts.next().unwrap_or("");
        let Some(rest) = up.strip_prefix(TRACKING) else {
            continue;
        };
        if track != ">" && track != "<>" {
            continue;
        }
        let remote = rest.split('/').next().unwrap_or("");
        let skip = remote == peer.name || peer_remotes.iter().any(|p| p == remote);
        if !remote.is_empty() && !skip && !wanted.iter().any(|w| w == up) {
            wanted.push(up.to_string());
        }
    }
    if wanted.is_empty() {
        return out;
    }
    let mut fetch_env: Vec<(&str, &str)> = vec![("GIT_TERMINAL_PROMPT", "0")];
    fetch_env.extend(pairs(env));
    let url = peer_url(peer, id);
    let mut ls_args: Vec<&str> = vec!["ls-remote", "--refs", &url];
    ls_args.extend(wanted.iter().map(String::as_str));
    let ls = git_with(repo, &ls_args, GitTimeout::from(60_000), &fetch_env).await;
    if ls.code != 0 {
        return out;
    }
    for RefLine { r#ref, hash } in parse_ls_remote(&ls.stdout) {
        // ls-remote matches a pattern's tail, not the whole name
        if !wanted.contains(&r#ref) {
            continue;
        }
        let cur = git(
            repo,
            &[
                "rev-parse",
                "-q",
                "--verify",
                &format!("{}^{{commit}}", r#ref),
            ],
        )
        .await;
        if cur.code != 0 {
            continue;
        }
        let old = trim(&cur.stdout);
        if old == hash {
            continue;
        }
        if !has_commit(repo, &hash).await {
            let before = tmp_packs(&pack_dir_of(repo).await);
            let f = git_with(
                repo,
                &[
                    "fetch",
                    "--no-tags",
                    "--no-write-fetch-head",
                    "--progress",
                    &url,
                    &r#ref,
                ],
                FETCH_TIMEOUT,
                &fetch_env,
            )
            .await;
            if f.code != 0 {
                sweep_tmp_packs(repo, Some(&before), now_ms()).await;
            }
            if !has_commit(repo, &hash).await {
                continue; // the peer's ref moved between the two asks
            }
        }
        if git(repo, &["merge-base", "--is-ancestor", &old, &hash])
            .await
            .code
            != 0
        {
            continue;
        }
        let short = &r#ref[TRACKING.len()..];
        let u = git(
            repo,
            &[
                "update-ref",
                "-m",
                &format!("canopy: {short} as {} last fetched it", peer.name),
                &r#ref,
                &hash,
                &old,
            ],
        )
        .await;
        if u.code == 0 {
            out.push(Upstream {
                r#ref: short.to_string(),
                from: old,
                to: hash,
                peer: peer.name.clone(),
            });
        }
    }
    out
}

async fn has_commit(repo: &str, hash: &str) -> bool {
    git(repo, &["cat-file", "-e", &format!("{hash}^{{commit}}")])
        .await
        .code
        == 0
}

fn parse_ls_remote(s: &str) -> Vec<RefLine> {
    s.split('\n')
        .filter_map(|line| {
            let tab = line.find('\t').filter(|t| *t > 0)?;
            Some(RefLine {
                hash: line[..tab].to_string(),
                r#ref: line[tab + 1..].to_string(),
            })
        })
        .collect()
}

/// `peerWips()`: the WIP snapshots fetched from each peer, with the paths
/// each touches against its parent.
pub async fn peer_wips(repo: &str, peers: &[String]) -> Vec<PeerWip> {
    let mut out = vec![];
    for p in peers {
        let r = git(
            repo,
            &[
                "for-each-ref",
                "--format=%(objectname) %(committerdate:unix) %(parent) %(refname)",
                &format!("refs/peer-wip/{p}/"),
            ],
        )
        .await;
        for mut w in parse_wip_lines(&r.stdout, p) {
            let d = git(
                repo,
                &[
                    "diff",
                    "--name-status",
                    "-z",
                    "--no-renames",
                    &w.parent,
                    &w.hash,
                ],
            )
            .await;
            let (files, paths) = parse_name_status(&d.stdout, WIP_PATHS);
            w.files = files;
            w.paths = Some(paths);
            out.push(w);
        }
    }
    out
}

// What a forced peer key may reach: git-upload-pack under the workspace
// root, and three read-only queries. This is the security boundary between
// a peer's ssh key and the rest of the machine, so every check here refuses
// on doubt rather than best-guessing.

/// One repo a peer may list, and its origin with no userinfo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PeerListing {
    pub id: String,
    pub origin: Option<String>,
}

/// Whether `to` lies outside `from`, once both are resolved to real paths.
/// A symlink inside the root can point anywhere; this is what keeps it from
/// taking a peer key with it.
fn escapes(from: &str, to: &str) -> bool {
    let rel = relative(from, to);
    rel == ".." || rel.starts_with("../") || rel.starts_with('/')
}

static GITDIR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("^gitdir:{JS_S}*({JS_DOT}+)$")).unwrap());

/// The target of a gitfile (a regular file holding `gitdir: <path>`, the
/// form a worktree checkout or a submodule leaves in place of a real `.git`
/// folder), resolved against the file's own folder. None when the file
/// can't be read or doesn't look like a gitfile.
fn gitfile_target(file: &str) -> Option<String> {
    let content = String::from_utf8_lossy(&std::fs::read(file).ok()?).into_owned();
    let first = js_trim(content.split('\n').next().unwrap_or(""));
    let m = GITDIR.captures(first)?;
    let raw = js_trim(m.get(1)?.as_str());
    if raw.is_empty() {
        return None;
    }
    Some(if raw.starts_with('/') {
        raw.to_string()
    } else {
        resolve_from(&dirname(file), raw)
    })
}

/// Where `git_dir`'s own `commondir` file (present on a linked worktree's
/// gitdir, pointing back at the main repo's real one) leads, by real path:
/// None with no commondir file, Some(None) when it is unreadable or leads
/// nowhere.
fn commondir_real(git_dir: &str) -> Option<Option<String>> {
    let common_file = join(git_dir, "commondir");
    if !exists(&common_file) {
        return None;
    }
    let Ok(bytes) = std::fs::read(&common_file) else {
        return Some(None);
    };
    let content = String::from_utf8_lossy(&bytes).into_owned();
    let rel = js_trim(&content);
    if rel.is_empty() {
        return Some(None);
    }
    let target = if rel.starts_with('/') {
        rel.to_string()
    } else {
        resolve_from(git_dir, rel)
    };
    Some(real(&target))
}

/// `isLinkedWorktree()`: whether `dir` is a linked worktree's checkout
/// (`git worktree add`): its `.git` is a gitfile whose gitdir has a
/// `commondir` file. Such a checkout shares its main repo's config, refs
/// and objects, so a remote, a fetch or a wip snapshot made there lands in
/// the main repo, and a peer already reaches its branches through that main
/// repo. Peer sync leaves it alone. A checked-out submodule and a
/// --separate-git-dir repo have a gitfile too, but it points at a full
/// gitdir with no commondir, whose config is their own: neither counts. A
/// gitfile that can't be read or leads nowhere does count, since nothing
/// tells it apart from one.
pub fn is_linked_worktree(dir: &str) -> bool {
    let git_entry = join(dir, ".git");
    let Ok(st) = std::fs::metadata(&git_entry) else {
        return false;
    };
    if !st.is_file() {
        return false;
    }
    match gitfile_target(&git_entry) {
        None => true,
        Some(t) => !exists(&t) || exists(&join(&t, "commondir")),
    }
}

/// the gate's answer for a linked worktree, its checkout or its gitdir
pub const WORKTREE_NOT_SERVED: &str =
    "a linked worktree is not served: peers reach its branches through its main checkout";

/// a pass's answer for a linked worktree asked for by id
pub const WORKTREE_NOT_SYNCED: &str =
    "a linked worktree: peer sync covers its main checkout instead";

/// Every real path a candidate repo folder leads git to once gitfiles and
/// commondirs are followed: `dir` itself (already real), which may be a
/// gitdir with a commondir, and `dir/.git`, which may be a gitfile pointing
/// anywhere, whose own gitdir may in turn have a commondir. None when
/// anything along the way is missing or unreadable, which refuses instead
/// of guessing.
fn candidate_reach(dir: &str) -> Option<Vec<String>> {
    let mut out = vec![dir.to_string()];
    let common = |git_dir: &str, out: &mut Vec<String>| match commondir_real(git_dir) {
        Some(None) => false,
        Some(Some(c)) => {
            out.push(c);
            true
        }
        None => true,
    };
    if !common(dir, &mut out) {
        return None;
    }
    let git_entry = join(dir, ".git");
    let Ok(st) = std::fs::metadata(&git_entry) else {
        return Some(out); // no .git entry here: nothing further to follow
    };
    let found = if st.is_file() {
        // unreadable or malformed, or a missing target: refuse
        real(&gitfile_target(&git_entry)?)?
    } else if st.is_dir() {
        real(&git_entry)?
    } else {
        return Some(out);
    };
    out.push(found.clone());
    common(&found, &mut out).then_some(out)
}

/// Whether a candidate repo folder (already known to be under `real_root`
/// itself) reaches outside it once gitfiles and commondirs are followed. A
/// worktree checkout or a checked-out submodule under the root is exactly
/// this shape and must still be accepted, so this follows rather than
/// refusing gitfiles outright.
fn candidate_escapes(dir: &str, real_root: &str) -> bool {
    match candidate_reach(dir) {
        None => true,
        Some(reach) => reach.iter().any(|p| escapes(real_root, p)),
    }
}

/// What a gitfile itself, opened as a repo path, leads git to: the file and
/// every real path its gitdir reaches. None when the file is not a readable
/// gitfile or its gitdir is missing, which refuses.
fn gitfile_reach(file: &str) -> Option<Vec<String>> {
    let found = real(&gitfile_target(file)?)?;
    let inner = candidate_reach(&found)?;
    let mut out = vec![file.to_string()];
    out.extend(inner);
    Some(out)
}

/// the gate's answer for any path into the seeds dir but a seed's own
pub const SEED_SERVED_AS: &str =
    "a seed is served only as _incubator/<name>, from canopy's mirror of it";

/// Whether `path` is one of the seeds dirs `seeds` or lies under one.
fn in_seeds(path: &str, seeds: &[String]) -> bool {
    seeds_dir_of(path, seeds).is_some() || seeds_root_of(path, seeds).is_some()
}

/// Whether the repo at `dir` is a seed under `root`, or leads git into one
/// by a link, a gitfile or a commondir. Whatever cannot be followed counts
/// as a seed.
fn reaches_seed(root: &str, dir: &str) -> bool {
    let seeds = dirs_under(root, SEEDS_DIR);
    if in_seeds(dir, &seeds) {
        return true;
    }
    let Some(found) = real(dir) else {
        return true;
    };
    match candidate_reach(&found) {
        None => true,
        Some(reach) => reach.iter().any(|p| in_seeds(p, &seeds)),
    }
}

/// The folder `name` under `root`, its real path when that differs, and
/// the same under the root's real path.
fn dirs_under(root: &str, name: &str) -> Vec<String> {
    let dir = join(root, name);
    let found = real(&dir).unwrap_or_else(|| dir.clone());
    let mut out = vec![dir];
    let mut add = |p: String| {
        if !out.contains(&p) {
            out.push(p);
        }
    };
    add(found);
    if let Some(r) = real(root) {
        add(join(&r, name));
    }
    out
}

/// `safeId()`: the repo folder for an id, or None when the id leaves the
/// root, is not a repo there, or reaches outside the root through a
/// symlink, a gitfile, or a commondir.
pub fn safe_id(root: &str, id: &str) -> Option<String> {
    if id.is_empty()
        || id.starts_with('/')
        || id.split('/').any(|s| s == ".." || s == "." || s.is_empty())
    {
        return None;
    }
    let dir = resolve_from(root, id);
    if relative(root, &dir).starts_with("..") || !exists(&join(&dir, ".git")) {
        return None;
    }
    // gone between the exists check and here: not a repo
    let real_root = real(root)?;
    let real_dir = real(&dir)?;
    if escapes(&real_root, &real_dir)
        || candidate_escapes(&real_dir, &real_root)
        || is_linked_worktree(&real_dir)
    {
        return None;
    }
    Some(dir)
}

static USERINFO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        "^({}[sS]?://)[^@/]+@",
        crate::js::ascii_ci("http")
    ))
    .unwrap()
});

/// `withoutUserinfo()`: an http(s) url without its userinfo: a token in
/// "https://user:token@host" stays on the machine it was typed on and never
/// reaches a peer. An ssh url's user is a login name, not a secret, and is
/// left alone.
pub fn without_userinfo(url: &str) -> String {
    USERINFO.replace(url, "$1").into_owned()
}

static NETWORK_SCHEMES: LazyLock<Regex> = LazyLock::new(|| {
    use crate::js::ascii_ci;
    Regex::new(&format!(
        "^(?:{}|{}|{}[sS]?|{}|{})://",
        ascii_ci("ssh"),
        ascii_ci("git"),
        ascii_ci("http"),
        ascii_ci("git+ssh"),
        ascii_ci("ssh+git"),
    ))
    .unwrap()
});

/// `networkOrigin()`: whether a peer-listed origin names a remote on the
/// network (a forge, a server), which is all `clone_missing` will add. A
/// path on the peer's disk, a file url or a bare alias:path is not: the
/// background fetch treats a remote like that as self-hosted and fetches
/// it, and the peer would then read those refs back through the gate. A
/// "/" ahead of the first ":" is a local path to git whatever follows, and
/// a scheme outside the list runs a git-remote-<scheme> helper.
pub fn network_origin(url: &str) -> bool {
    if url.starts_with('-') || url.contains("::") || parse_remote(url).is_none() {
        return false;
    }
    if url.contains("://") {
        return NETWORK_SCHEMES.is_match(url);
    }
    // slice(0, indexOf(":")): with no ":" that is all but the last unit
    let end = url
        .find(':')
        .unwrap_or_else(|| url.char_indices().last().map_or(0, |(i, _)| i));
    !url[..end].contains('/')
}

/// `serveList()`: the repos under `root` a peer may list. A seed is listed
/// with no origin and no git run in it (a seed never has an origin, and its
/// config is the agents' to write), and so is any repo that leads git into
/// one. A linked worktree is not listed at all: a peer would clone it as a
/// repo of its own, and clone it back after it is removed here.
pub async fn serve_list(root: &str, max_depth: f64) -> Vec<PeerListing> {
    enum Found {
        Seed(String),
        Repo(String, String),
    }
    fn walk(root: &str, dir: &str, depth: f64, max_depth: f64, out: &mut Vec<Found>) {
        if exists(&join(dir, ".git")) && dir != root {
            let id = relative(root, dir);
            if reaches_seed(root, dir) {
                out.push(Found::Seed(id));
                return;
            }
            if is_linked_worktree(dir) {
                return;
            }
            out.push(Found::Repo(id, dir.to_string()));
            return; // never below a repo
        }
        if depth >= max_depth {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut names: Vec<String> = rd
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort_by(|a, b| js_cmp(a, b));
        for n in names {
            if n.starts_with('.') || n == "node_modules" {
                continue;
            }
            let p = join(dir, &n);
            if std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir()) {
                walk(root, &p, depth + 1.0, max_depth, out);
            }
        }
    }
    let (r, d) = (root.to_string(), max_depth);
    let found = tokio::task::spawn_blocking(move || {
        let mut found = vec![];
        walk(&r, &r, 0.0, d, &mut found);
        found
    })
    .await
    .unwrap_or_default();
    let mut out = vec![];
    for f in found {
        match f {
            Found::Seed(id) => out.push(PeerListing { id, origin: None }),
            Found::Repo(id, dir) => {
                let o = git(&dir, &["remote", "get-url", "origin"]).await;
                let origin = (o.code == 0).then(|| without_userinfo(js_trim(&o.stdout)));
                out.push(PeerListing { id, origin });
            }
        }
    }
    out.sort_by(|a, b| locale_cmp(&a.id, &b.id));
    out
}

/// `serveSeeds()`: a repo's ignored files a peer may copy (.env and the
/// like); never a seed's, whose files reach a peer only through its
/// mirror's commits.
pub async fn serve_seeds(root: &str, id: &str, allow: &[String]) -> Result<Vec<String>, String> {
    let dir = safe_id(root, id).ok_or_else(|| format!("not a repo: {id}"))?;
    if reaches_seed(root, &dir) {
        return Err(format!("a seed's files are not served: {id}"));
    }
    let r = git(
        &dir,
        &[
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ],
    )
    .await;
    let mut files: Vec<String> = r
        .stdout
        .split('\0')
        .filter(|f| !f.is_empty() && !f.ends_with('/') && seed_wanted(allow, f))
        .map(String::from)
        .collect();
    files.sort_by(|a, b| js_cmp(a, b));
    Ok(files)
}

/// `path.normalize()` as Node has it, a trailing slash kept.
fn node_normalize(p: &str) -> String {
    let n = normalize(p);
    if p.ends_with('/') && !n.ends_with('/') {
        format!("{n}/")
    } else {
        n
    }
}

/// `serveSeed()`: one allowlisted ignored file's bytes.
pub async fn serve_seed(
    root: &str,
    id: &str,
    file: &str,
    allow: &[String],
) -> Result<Vec<u8>, String> {
    let dir = safe_id(root, id).ok_or_else(|| format!("not a repo: {id}"))?;
    let norm = node_normalize(file);
    if norm.starts_with("..") || norm.starts_with('/') || !seed_wanted(allow, &norm) {
        return Err(format!("not seedable: {file}"));
    }
    if !serve_seeds(root, id, allow).await?.contains(&norm) {
        return Err(format!("not seedable: {file}"));
    }
    let path = join(&dir, &norm);
    let st = std::fs::symlink_metadata(&path).map_err(|e| bun_message(&e, "lstat", &path))?;
    if !st.is_file() {
        return Err(format!("not a file: {file}"));
    }
    std::fs::read(&path).map_err(|e| bun_message(&e, "open", &path))
}

/// What the forced command may run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateCommand {
    /// `mirror` is the seed's name when `path` is canopy's mirror of a seed
    UploadPack {
        path: String,
        mirror: Option<String>,
    },
    List,
    Seeds {
        id: String,
    },
    Seed {
        id: String,
        file: String,
    },
}

/// Without --strict, git's own enter_repo() does not stop at the literal
/// path: it tries these suffixes in order and chdirs into the first one
/// that is a folder. A path that doesn't exist can still resolve this way
/// (a bare `<path>.git` symlink needs no `<path>` at all), so the gate has
/// to check what upload-pack would actually open, not just the literal
/// argument.
pub const ENTER_REPO_SUFFIXES: [&str; 4] = ["/.git", "", ".git/.git", ".git"];

/// `gateCommand()`: what the forced command may run. `root` is the absolute
/// workspace root. git-upload-pack under the root is checked lexically
/// first, then every path enter_repo's suffix probing could resolve it to
/// is checked by real path too, and for a gitfile or commondir it leads to,
/// so nothing under the root can hand a symlink, a worktree's gitfile or a
/// commondir off to something outside it. A resolved path with no existing
/// candidate at all is left to the lexical check alone: upload-pack itself
/// will fail on it.
///
/// A seed is never opened (spec 2026-10-01 amendment 4, ruling 8): its
/// config is the agents' to write, and upload-pack reads it. A seed asked
/// for as `_incubator/<slug>` or `_incubator/<slug>/.git` is answered with
/// canopy's mirror of it, which the caller checks is there; any other path
/// that is in the seeds dir, or leads into it by a link, a suffix, a
/// gitfile or a commondir, is refused.
pub fn gate_command(line: &str, root: &str, home: &str) -> Result<GateCommand, String> {
    let Some(w) = parse_quoted_words(line).filter(|w| !w.is_empty()) else {
        return Err("refused".into());
    };
    if w[0] == "git-upload-pack" && w.len() == 2 {
        let raw = w[1].strip_prefix("~/").unwrap_or(&w[1]);
        let path = resolve(&if raw.starts_with('/') {
            raw.to_string()
        } else {
            join(home, raw)
        });
        let rel = relative(root, &path);
        if rel.is_empty() || rel.starts_with("..") || rel.starts_with('/') {
            return Err("outside the workspace".into());
        }
        let seeds = dirs_under(root, SEEDS_DIR);
        if let Some(under) = seeds_root_of(&path, &seeds) {
            let inner = relative(&under, &path);
            let parts: Vec<&str> = inner.split('/').collect();
            let slug = mirror_slug(parts[0]);
            if let Some(slug) = slug
                && (parts.len() == 1 || (parts.len() == 2 && parts[1] == ".git"))
            {
                return Ok(GateCommand::UploadPack {
                    path: mirror_path(root, slug),
                    mirror: Some(slug.to_string()),
                });
            }
            return Err(SEED_SERVED_AS.into());
        }
        // the mirrors are reached through their seeds' names alone, so the
        // gate's checks (--strict, the mirror's refusal) always apply
        let mut closed = seeds.clone();
        closed.extend(dirs_under(root, MIRRORS_DIR));
        if in_seeds(&path, &closed) {
            return Err(SEED_SERVED_AS.into());
        }
        let mut real_root: Option<String> = None;
        for suffix in ENTER_REPO_SUFFIXES {
            let candidate = format!("{path}{suffix}");
            let Ok(st) = std::fs::metadata(&candidate) else {
                continue;
            };
            // enter_repo opens a regular file it lands on as a gitfile, so a
            // path asked for as `<checkout>/.git` is followed to its gitdir
            if !st.is_dir() && !st.is_file() {
                continue;
            }
            if real_root.is_none() {
                // the root itself is gone
                real_root = Some(real(root).ok_or("outside the workspace")?);
            }
            let within = real_root.clone().unwrap_or_default();
            let Some(real_candidate) = real(&candidate) else {
                continue; // gone between the stat and here
            };
            let reach = if st.is_file() {
                gitfile_reach(&real_candidate)
            } else {
                candidate_reach(&real_candidate)
            };
            let Some(reach) = reach.filter(|reach| {
                !escapes(&within, &real_candidate) && !reach.iter().any(|p| escapes(&within, p))
            }) else {
                return Err("outside the workspace".into());
            };
            if reach.iter().any(|p| in_seeds(p, &closed)) {
                return Err(SEED_SERVED_AS.into());
            }
            // a gitdir with a commondir is a linked worktree's
            if reach.iter().any(|p| exists(&join(p, "commondir"))) {
                return Err(WORKTREE_NOT_SERVED.into());
            }
        }
        return Ok(GateCommand::UploadPack { path, mirror: None });
    }
    if w[0] == "canopy-peer" {
        match (w.get(1).map(String::as_str), w.len()) {
            (Some("list"), 2) => return Ok(GateCommand::List),
            (Some("seeds"), 3) => return Ok(GateCommand::Seeds { id: w[2].clone() }),
            (Some("seed"), 4) => {
                return Ok(GateCommand::Seed {
                    id: w[2].clone(),
                    file: w[3].clone(),
                });
            }
            _ => {}
        }
    }
    Err("refused".into())
}

/// Why a peer's query got no answer: whether ssh said the peer cannot be
/// reached, and the words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerFail {
    pub unreachable: bool,
    pub error: String,
}

/// The standard alphabet with padding, as `Buffer.toString("base64")`
/// writes it and, past the strict pattern, reads it (trailing bits taken
/// as they come).
fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
    )
}

/// `Buffer.from(bytes).toString("base64")`: a seed's bytes as the gate
/// answers them.
pub fn base64_of(bytes: &[u8]) -> String {
    use base64::Engine as _;
    b64().encode(bytes)
}

/// `askPeer()`: a peer query, in this process for a local peer (no
/// alias), else over ssh to the gate, which answers `canopy-peer …`.
pub async fn ask_peer(
    peer: &Peer,
    words: &[&str],
    seed_allow: &[String],
) -> Result<String, PeerFail> {
    let Some(alias) = &peer.alias else {
        let fail = |error: String| PeerFail {
            unreachable: false,
            error,
        };
        let a = words.get(1).copied().filter(|s| !s.is_empty());
        let b = words.get(2).copied().filter(|s| !s.is_empty());
        return match (words.first().copied(), a, b) {
            (Some("list"), _, _) => {
                let list = serve_list(&peer.root, 4.0).await;
                Ok(serde_json::to_string(&list).unwrap_or_default())
            }
            (Some("seeds"), Some(a), _) => serve_seeds(&peer.root, a, seed_allow)
                .await
                .map(|l| serde_json::to_string(&l).unwrap_or_default())
                .map_err(fail),
            (Some("seed"), Some(a), Some(b)) => serve_seed(&peer.root, a, b, seed_allow)
                .await
                .map(|bytes| base64_of(&bytes))
                .map_err(fail),
            _ => Err(fail("refused".into())),
        };
    };
    let mut cmd = vec!["canopy-peer"];
    cmd.extend(words);
    let r = on_host(
        Some(alias.as_str()),
        &cmd,
        &ExecOptions {
            timeout_ms: Some(60_000),
            ..Default::default()
        },
    )
    .await;
    if r.code == 0 {
        return Ok(r.stdout);
    }
    let stderr = trim(&r.stderr);
    Err(PeerFail {
        unreachable: peer_unreachable(&r.stderr),
        error: if stderr.is_empty() {
            format!("exit {}", r.code)
        } else {
            stderr
        },
    })
}

/// `asListing()`: a listing entry with a string id, kept whatever else is
/// wrong with it; a peer's answer is untrusted, so nothing here assumes the
/// shape holds.
fn as_listing(v: &serde_json::Value) -> Option<Vec<PeerListing>> {
    Some(
        v.as_array()?
            .iter()
            .filter_map(|e| {
                let id = e.as_object()?.get("id")?.as_str()?.to_string();
                let origin = e.get("origin").and_then(|o| o.as_str()).map(String::from);
                Some(PeerListing { id, origin })
            })
            .collect(),
    )
}

/// `listPeer()`: the repos a peer lists.
pub async fn list_peer(peer: &Peer, seed_allow: &[String]) -> Result<Vec<PeerListing>, PeerFail> {
    let out = ask_peer(peer, &["list"], seed_allow).await?;
    serde_json::from_str::<serde_json::Value>(&out)
        .ok()
        .and_then(|v| as_listing(&v))
        .ok_or(PeerFail {
            unreachable: false,
            error: "unreadable listing".into(),
        })
}

/// The real path of `p` itself, or of the first ancestor of `p` that
/// exists, walking up as far as the filesystem root (which always exists).
/// None only on a race: an ancestor existed at the exists check and was
/// gone by the realpath a moment later.
fn deepest_real_ancestor(p: &str) -> Option<String> {
    let mut cur = p.to_string();
    loop {
        if exists(&cur) {
            return real(&cur);
        }
        let parent = dirname(&cur);
        if parent == cur {
            return None;
        }
        cur = parent;
    }
}

/// Whether `p`'s deepest existing ancestor resolves inside `container_real`
/// (the already-resolved real path of the workspace root or repo it must
/// stay under). A symlink anywhere along the way, already there or created
/// in a race between two calls of this, is what this refuses.
fn stays_inside(p: &str, container_real: &str) -> bool {
    deepest_real_ancestor(p)
        .is_some_and(|r| r == container_real || r.starts_with(&format!("{container_real}/")))
}

static STRICT_BASE64: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$").unwrap()
});

/// `decodeBase64Strict()`: None for anything that isn't valid base64,
/// rather than a lenient best-effort decode of what is, over ssh, a peer's
/// untrusted reply. An empty string is an empty file.
pub fn decode_base64_strict(s: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    if s.is_empty() {
        return Some(vec![]);
    }
    if !STRICT_BASE64.is_match(s) {
        return None;
    }
    b64().decode(s).ok()
}

/// `seedRepo()`: copies each allowlisted ignored file a peer has and this
/// repo lacks. Written beside the target under a random name and linked
/// into place, so a file that appeared meanwhile is never replaced. A
/// peer's answer is untrusted twice over: a file name that fails
/// `is_safe_rel` is skipped before it ever becomes a path, and even a
/// safe-looking name is checked against the repo's real path before and
/// after the folder it lives in is made, since a symlink already sitting
/// inside the repo (or one that lands there in a race) can point anywhere a
/// lexical check alone would not catch.
pub async fn seed_repo(
    repo: &str,
    id: &str,
    peers: &[Peer],
    allow: &[String],
    dry: bool,
) -> Vec<String> {
    let mut wrote: Vec<String> = vec![];
    let Some(repo_real) = real(repo) else {
        return wrote; // the repo is gone: nothing to seed into
    };
    for p in peers.iter().filter(|p| p.role == PeerRole::Git) {
        let Ok(list) = ask_peer(p, &["seeds", id], allow).await else {
            continue;
        };
        let Some(files) = serde_json::from_str::<serde_json::Value>(&list)
            .ok()
            .and_then(|v| {
                v.as_array().map(|a| {
                    a.iter()
                        .filter_map(|f| f.as_str().map(String::from))
                        .collect::<Vec<String>>()
                })
            })
        else {
            continue;
        };
        for f in files {
            let dest = join(repo, &f);
            if !is_safe_rel(&f) || !seed_wanted(allow, &f) || exists(&dest) || wrote.contains(&f) {
                continue;
            }
            if !stays_inside(&dest, &repo_real) {
                continue; // before making anything
            }
            if dry {
                wrote.push(f);
                continue;
            }
            let Ok(got) = ask_peer(p, &["seed", id, &f], allow).await else {
                continue;
            };
            let Some(bytes) = decode_base64_strict(js_trim(&got)) else {
                continue;
            };
            let dir = dirname(&dest);
            let tmp = {
                use rand::Rng as _;
                let mut b = [0u8; 8];
                rand::rng().fill_bytes(&mut b);
                let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
                format!("{dest}.canopy-seed-{hex}")
            };
            if std::fs::create_dir_all(&dir).is_ok()
                // again: the mkdir may have followed a symlink made meanwhile
                && stays_inside(&dest, &repo_real)
                && write_new(&tmp, &bytes).is_ok()
                // fails if dest now exists, even as a dangling symlink:
                // someone made it meanwhile, and theirs stands
                && std::fs::hard_link(&tmp, &dest).is_ok()
            {
                wrote.push(f);
            }
            let _ = std::fs::remove_file(&tmp);
        }
    }
    wrote
}

/// `writeFile(tmp, bytes, {flag: "wx", mode: 0o600})` and a chmod: refuses
/// to write through anything already at `tmp`.
fn write_new(tmp: &str, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(tmp)?;
    f.write_all(bytes)?;
    drop(f);
    std::fs::set_permissions(tmp, std::fs::Permissions::from_mode(0o600))
}

/// Whether a folder between root and root/id (not root itself, not the
/// destination) is a repo here, a .git folder or gitfile either way. A
/// clone there would land inside that repo's own tree.
fn under_repo(root: &str, id: &str) -> bool {
    let parts: Vec<&str> = id.split('/').collect();
    (1..parts.len()).any(|i| exists(&join(&join(root, &parts[..i].join("/")), ".git")))
}

/// A repo a clone could not make.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CloneFail {
    pub id: String,
    pub error: String,
}

/// What `clone_missing` cloned (or, dry, would), and what failed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Cloned {
    pub cloned: Vec<String>,
    pub failed: Vec<CloneFail>,
}

/// A test of an id the pass leaves alone.
pub type Skip = dyn Fn(&str) -> bool + Send + Sync;

/// `cloneMissing()`: clones every repo a peer has and this workspace lacks.
/// A peer's listing is untrusted: an id that fails `is_safe_rel` is skipped
/// before it ever becomes a path; an id that passes but still resolves
/// outside root once symlinks are followed is skipped by the same
/// `stays_inside` check `seed_repo` uses; an id whose path passes through a
/// repo here is skipped too; and an origin is added only when
/// `network_origin` says it names a network remote, which also keeps out a
/// url that starts with "-" or holds "::". The clone itself takes "--"
/// ahead of the url and destination for the same reason. A failure cloning
/// one repo is recorded in `failed` and the loop moves on. An id `skip`
/// names is never cloned (a seed, on an isolated backend).
pub async fn clone_missing(
    root: &str,
    peers: &[Peer],
    allow: &[String],
    dry: bool,
    env: &[(String, String)],
    skip: Option<&Skip>,
) -> Cloned {
    let mut out = Cloned::default();
    let git_peers: Vec<Peer> = peers
        .iter()
        .filter(|p| p.role == PeerRole::Git)
        .cloned()
        .collect();
    let Some(root_real) = real(root) else {
        return out; // the root is gone
    };
    for p in &git_peers {
        let Ok(listing) = list_peer(p, allow).await else {
            continue;
        };
        for PeerListing { id, origin } in listing {
            if !is_safe_rel(&id) || skip.is_some_and(|s| s(&id)) {
                continue;
            }
            let dest = join(root, &id);
            if !repo_wanted(p, &id) || exists(&dest) || out.cloned.contains(&id) {
                continue;
            }
            if under_repo(root, &id) || !stays_inside(&dest, &root_real) {
                continue;
            }
            if dry {
                out.cloned.push(id);
                continue;
            }
            let mut cenv: Vec<(String, String)> = vec![("GIT_TERMINAL_PROMPT".into(), "0".into())];
            cenv.extend(env.iter().cloned());
            let url = peer_url(p, &id);
            let r = exec(
                &[
                    "git", "clone", "--quiet", "--origin", &p.name, "--", &url, &dest,
                ],
                &ExecOptions {
                    timeout_ms: Some(600_000),
                    env: cenv,
                    ..Default::default()
                },
            )
            .await;
            if r.code != 0 {
                let _ = std::fs::remove_dir_all(&dest);
                let last = trim(&r.stderr)
                    .rsplit('\n')
                    .next()
                    .unwrap_or("")
                    .to_string();
                out.failed.push(CloneFail {
                    id,
                    error: if last.is_empty() {
                        "clone failed".into()
                    } else {
                        last
                    },
                });
                continue;
            }
            if let Some(o) = origin.filter(|o| !o.is_empty() && network_origin(o)) {
                git(&dest, &["remote", "add", "origin", &o]).await;
            }
            init_repo(&dest, &id, &git_peers, false).await;
            seed_repo(&dest, &id, &git_peers, allow, false).await;
            out.cloned.push(id);
        }
    }
    out
}

// Peer and branch names below arrive from a request (a server route, the
// CLI), so both are checked before anything touches git. The leading-"-"
// and "@{" checks on the branch are explicit rather than left to
// check-ref-format, since the point of both is to keep a request-supplied
// name from ever reaching a later git call looking like a flag or a
// shorthand git resolves against the repo's own reflog (check-ref-format
// --branch accepts "@{-1}", the previous branch, and expands it).

fn assert_peer_name(peer: &str) -> Result<(), String> {
    if is_peer_name(peer) {
        Ok(())
    } else {
        Err(format!("not a peer name: {peer}"))
    }
}

async fn assert_branch_name(repo: &str, branch: &str) -> Result<(), String> {
    let bad = || Err(format!("not a branch name: {branch}"));
    if branch.starts_with('-') || branch.contains("@{") {
        return bad();
    }
    if git(repo, &["check-ref-format", "--branch", branch])
        .await
        .code
        != 0
    {
        return bad();
    }
    Ok(())
}

/// Whether landing `wip` as files here (a read-tree onto the worktree)
/// would silently drop or corrupt part of it: true when any path the WIP
/// adds relative to HEAD is blocked on disk, checked component by component
/// from the repo root down. The leaf existing at all is occupied; a parent
/// component that exists but isn't a real folder (an ignored file, or an
/// ignored symlink to one elsewhere) is occupied too, since read-tree would
/// remove it silently to make room. Every check is an lstat, which never
/// follows a symlink.
async fn wip_occupies_path(repo: &str, wip: &str) -> bool {
    let d = git(
        repo,
        &[
            "diff-tree",
            "-r",
            "-z",
            "--name-only",
            "--diff-filter=A",
            "HEAD",
            wip,
        ],
    )
    .await;
    for p in d.stdout.split('\0').filter(|p| !p.is_empty()) {
        let segments: Vec<&str> = p.split('/').filter(|s| !s.is_empty()).collect();
        let mut prefix = String::new();
        for (i, seg) in segments.iter().enumerate() {
            prefix = if prefix.is_empty() {
                seg.to_string()
            } else {
                format!("{prefix}/{seg}")
            };
            match std::fs::symlink_metadata(join(repo, &prefix)) {
                // only "genuinely not there" clears it, and everything below
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                // anything else can't be told apart from occupied
                Err(_) => return true,
                Ok(st) => {
                    if i == segments.len() - 1 || !st.is_dir() {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Whether HEAD already holds every path the WIP changes, as the WIP has
/// it: the same edit was committed here while the WIP was in flight. HEAD
/// must descend from the WIP's parent: on another branch the paths can
/// match by chance. Any path that differs, or a git call that fails, counts
/// as not present.
async fn wip_already_in_head(repo: &str, wip: &str) -> bool {
    let parent = format!("{wip}^");
    if git(repo, &["merge-base", "--is-ancestor", &parent, "HEAD"])
        .await
        .code
        != 0
    {
        return false;
    }
    let names = ["diff-tree", "-r", "-z", "--name-only", "--no-renames"];
    let touched = git(repo, &[&names[..], &[parent.as_str(), wip]].concat()).await;
    let differs = git(repo, &[&names[..], &["HEAD", wip]].concat()).await;
    if touched.code != 0 || differs.code != 0 {
        return false;
    }
    let off: HashSet<&str> = differs
        .stdout
        .split('\0')
        .filter(|p| !p.is_empty())
        .collect();
    touched
        .stdout
        .split('\0')
        .filter(|p| !p.is_empty())
        .all(|p| !off.contains(p))
}

/// Creates branch `name` at `hash`. Ok(Some) on success; Ok(None) only when
/// someone else made that exact name meanwhile (a race a caller can retry
/// under the next name); any other failure is an error, since retrying
/// would never make it succeed and a loop on it would never stop.
async fn create_branch(repo: &str, name: &str, hash: &str) -> Result<Option<String>, String> {
    let c = git(repo, &["branch", name, hash]).await;
    if c.code == 0 {
        return Ok(Some(name.to_string()));
    }
    let now = git(
        repo,
        &["rev-parse", "-q", "--verify", &format!("refs/heads/{name}")],
    )
    .await;
    if now.code == 0 {
        return Ok(None); // someone else landed here first: try the next name
    }
    Err(trim(&c.stderr))
}

/// Whether `name` is the branch some worktree here, the main one or a
/// linked one, has checked out. update-ref, unlike checkout, does not
/// refuse to move a branch out from under whoever has it checked out. A
/// listing git can't produce counts as in use.
async fn branch_in_use(repo: &str, name: &str) -> bool {
    let r = git(repo, &["worktree", "list", "--porcelain"]).await;
    if r.code != 0 {
        return true;
    }
    let want = format!("branch refs/heads/{name}");
    r.stdout.split('\n').any(|l| l == want)
}

/// Lands a WIP hash on a scratch branch. wip/<peer>/<branch> is used when
/// it is free, or replaced in place (a compare-and-swap on its tip) when it
/// already exists, is not checked out anywhere, and is untouched since
/// canopy last put a WIP there (its tip's committer is "canopy"). A branch
/// the user has since committed onto, or is looking at in another worktree,
/// is never moved: the take lands on wip/<peer>/<branch>-2 and up instead,
/// reusing one already at this exact hash, otherwise the first free one.
async fn land_wip(repo: &str, peer: &str, branch: &str, hash: &str) -> Result<String, String> {
    let base = format!("wip/{peer}/{branch}");
    let cur = git(
        repo,
        &["rev-parse", "-q", "--verify", &format!("refs/heads/{base}")],
    )
    .await;
    if cur.code != 0 {
        if let Some(made) = create_branch(repo, &base, hash).await? {
            return Ok(made);
        }
    } else {
        let old = trim(&cur.stdout);
        if old == hash {
            return Ok(base); // already exactly this WIP
        }
        let committer = git(
            repo,
            &["log", "-1", "--format=%cn", &format!("refs/heads/{base}")],
        )
        .await;
        if committer.code == 0
            && js_trim(&committer.stdout) == "canopy"
            && !branch_in_use(repo, &base).await
        {
            let r = git(
                repo,
                &["update-ref", &format!("refs/heads/{base}"), hash, &old],
            )
            .await;
            if r.code == 0 {
                return Ok(base);
            }
        }
    }
    let mut n = 2;
    loop {
        let name = format!("{base}-{n}");
        n += 1;
        let found = git(
            repo,
            &["rev-parse", "-q", "--verify", &format!("refs/heads/{name}")],
        )
        .await;
        if found.code == 0 {
            if js_trim(&found.stdout) == hash {
                return Ok(name); // already exactly this WIP
            }
            continue;
        }
        if let Some(made) = create_branch(repo, &name, hash).await? {
            return Ok(made);
        }
    }
}

/// How a take landed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TakeHow {
    Present,
    Files,
    Branch,
}

/// `takeWip()`'s answer: how, and the branch when it went to one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Take {
    pub how: TakeHow,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

/// `takeWip()`: lands a peer's WIP here: nowhere when HEAD already has its
/// changes ("present"), as uncommitted files when the tree is clean, HEAD
/// is the WIP's parent, and nothing on disk already occupies a path it
/// adds; otherwise as a scratch branch (see `land_wip`).
pub async fn take_wip(repo: &str, peer: &str, branch: &str) -> Result<Take, String> {
    assert_peer_name(peer)?;
    assert_branch_name(repo, branch).await?;
    let r = format!("refs/peer-wip/{peer}/{branch}");
    let wip = git(repo, &["rev-parse", "-q", "--verify", &r]).await;
    if wip.code != 0 {
        return Err(format!("no WIP from {peer} on {branch}"));
    }
    let hash = trim(&wip.stdout);
    let parent = git(repo, &["rev-parse", "-q", "--verify", &format!("{hash}^")]).await;
    let head = git(repo, &["rev-parse", "-q", "--verify", "HEAD"]).await;
    if parent.code == 0 && head.code == 0 && wip_already_in_head(repo, &hash).await {
        return Ok(Take {
            how: TakeHow::Present,
            branch: None,
        });
    }
    let on_parent =
        parent.code == 0 && head.code == 0 && js_trim(&head.stdout) == js_trim(&parent.stdout);
    let clear = on_parent
        && !is_dirty(repo).await
        && !is_busy(repo).await
        && !wip_occupies_path(repo, &hash).await;
    if clear {
        let r = git(repo, &["read-tree", "-u", "-m", "HEAD", &hash]).await;
        if r.code != 0 {
            return Err(trim(&r.stderr));
        }
        let done = git(repo, &["reset", "--quiet"]).await;
        if done.code != 0 {
            return Err(trim(&done.stderr));
        }
        return Ok(Take {
            how: TakeHow::Files,
            branch: None,
        });
    }
    Ok(Take {
        how: TakeHow::Branch,
        branch: Some(land_wip(repo, peer, branch, &hash).await?),
    })
}

/// `hasWork()`: whether the working copy holds anything a snapshot would
/// carry: dirty, and not only in what a snapshot leaves out.
pub async fn has_work(repo: &str) -> Result<bool, String> {
    if !is_dirty(repo).await {
        return Ok(false);
    }
    let head = git(repo, &["rev-parse", "-q", "--verify", "HEAD^{tree}"]).await;
    if head.code != 0 {
        return Ok(true);
    }
    Ok(worktree_tree(repo, true).await?.as_deref() != Some(js_trim(&head.stdout)))
}

/// `treeIs()`: whether the working copy, untracked files included and
/// ignored ones not, is exactly `commit`'s tree; built in scratch, writing
/// nothing.
pub async fn tree_is(repo: &str, commit: &str) -> Result<bool, String> {
    let want = git(
        repo,
        &["rev-parse", "-q", "--verify", &format!("{commit}^{{tree}}")],
    )
    .await;
    if want.code != 0 {
        return Ok(false);
    }
    Ok(worktree_tree(repo, true).await?.as_deref() == Some(js_trim(&want.stdout)))
}

/// What was staged, when it is not just HEAD: the snapshot holds the
/// working copy only, so a staged version that differs from the file on
/// disk would go with the reset. Kept as a commit (the index's tree, the
/// snapshot as its parent) under refs/canopy-moved-index/<session>, with
/// canopy's own identity from the environment.
async fn keep_index(repo: &str, wip: &str, session: &str) -> Result<(), String> {
    let tree = git(repo, &["write-tree"]).await;
    if tree.code != 0 {
        return Err("the index has unmerged entries; nothing was reset".into());
    }
    let tree_hash = trim(&tree.stdout);
    let head = git(repo, &["rev-parse", "-q", "--verify", "HEAD^{tree}"]).await;
    if head.code == 0 && js_trim(&head.stdout) == tree_hash {
        return Ok(());
    }
    let identity = [
        ("GIT_AUTHOR_NAME", "canopy"),
        ("GIT_AUTHOR_EMAIL", "canopy@canopy"),
        ("GIT_COMMITTER_NAME", "canopy"),
        ("GIT_COMMITTER_EMAIL", "canopy@canopy"),
    ];
    let message = format!("index at move {session}");
    let c = git_with(
        repo,
        &["commit-tree", &tree_hash, "-p", wip, "-m", &message],
        GitTimeout::from(30_000),
        &identity,
    )
    .await;
    if c.code != 0 {
        let e = trim(&c.stderr);
        return Err(if e.is_empty() {
            "the staged changes could not be kept; nothing was reset".into()
        } else {
            e
        });
    }
    let u = git(
        repo,
        &[
            "update-ref",
            &format!("refs/canopy-moved-index/{session}"),
            js_trim(&c.stdout),
        ],
    )
    .await;
    if u.code != 0 {
        return Err(trim(&u.stderr));
    }
    Ok(())
}

fn or_words(r: &ExecResult, fallback: &str) -> String {
    let e = trim(&r.stderr);
    if e.is_empty() { fallback.into() } else { e }
}

/// `resetBlocker()`: why a move could not clean this tree up after its
/// session went, or None when it could: what `reset_tree` refuses on before
/// it writes anything.
pub async fn reset_blocker(repo: &str) -> Option<String> {
    if is_busy(repo).await {
        return Some("a merge, rebase or similar is in progress".into());
    }
    let listed = git(repo, &["ls-files", "-v", "-z"]).await;
    if listed.code != 0 {
        return Some(or_words(&listed, "git ls-files failed"));
    }
    // assume-unchanged (lowercase tag) and skip-worktree (S) files hide
    // edits from status and add -A, yet reset --hard would overwrite them
    if listed
        .stdout
        .split('\0')
        .any(|l| l.starts_with(|c: char| c.is_ascii_lowercase() || c == 'S'))
    {
        return Some("files marked assume-unchanged or skip-worktree".into());
    }
    // the staged half is kept with write-tree, which an unmerged index fails
    let unmerged = git(repo, &["ls-files", "-u", "-z"]).await;
    if unmerged.code != 0 {
        return Some(or_words(&unmerged, "git ls-files failed"));
    }
    if !unmerged.stdout.is_empty() {
        return Some("the index has unmerged entries".into());
    }
    // clean leaves ignored files, but reset --hard can overwrite them when
    // HEAD restores a removed tracked path or a file/folder obstruction.
    // These bytes are in neither the working-copy nor the index snapshot.
    let ignored = git(
        repo,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "-z",
        ],
    )
    .await;
    if ignored.code != 0 {
        return Some(or_words(&ignored, "git could not list ignored files"));
    }
    let paths: Vec<&str> = ignored
        .stdout
        .split('\0')
        .filter(|p| !p.is_empty())
        .collect();
    if paths.is_empty() {
        return None;
    }
    let head = git(repo, &["ls-tree", "-r", "--name-only", "-z", "HEAD"]).await;
    if head.code != 0 {
        return Some(or_words(&head, "git could not list HEAD's files"));
    }
    let ignorecase = git(repo, &["config", "--bool", "core.ignorecase"]).await;
    if ignorecase.code != 0 && ignorecase.code != 1 {
        return Some(or_words(&ignorecase, "git could not read core.ignorecase"));
    }
    let fold = js_trim(&ignorecase.stdout) == "true";
    let key = |p: &str| {
        if fold {
            p.to_lowercase()
        } else {
            p.to_string()
        }
    };
    let files: HashSet<String> = head
        .stdout
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(key)
        .collect();
    let mut dirs: HashSet<String> = HashSet::new();
    for file in &files {
        for (slash, _) in file.match_indices('/') {
            dirs.insert(file[..slash].to_string());
        }
    }
    for path in paths {
        let comparable = key(path);
        let blocked = files.contains(&comparable)
            || dirs.contains(&comparable)
            || comparable
                .match_indices('/')
                .any(|(slash, _)| files.contains(&comparable[..slash]));
        if blocked {
            return Some(format!("ignored file {path} would be replaced by HEAD"));
        }
    }
    None
}

/// Whether a reset went through or found the tree clean already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetDone {
    Reset,
    Clean,
}

/// `resetTree()`: after a move, the source tree back to HEAD, its
/// uncommitted work kept first under refs/canopy-moved/<session> (and what
/// was staged under refs/canopy-moved-index/<session>), namespaces peer
/// sync neither fetches nor prunes. Refuses when anything changed since the
/// snapshot `wip`, so an edit made after the move began is never thrown
/// away. The caller must hold the peer lock with the agent already stopped.
pub async fn reset_tree(repo: &str, wip: &str, session: &str) -> Result<ResetDone, String> {
    if !is_session_id(session) {
        return Err("session must be a session id".into());
    }
    let parent = git(repo, &["rev-parse", "-q", "--verify", &format!("{wip}^")]).await;
    let head = git(repo, &["rev-parse", "-q", "--verify", "HEAD"]).await;
    if parent.code != 0 || head.code != 0 || js_trim(&parent.stdout) != js_trim(&head.stdout) {
        return Err("HEAD moved since the move began; nothing was reset".into());
    }
    if let Some(blocker) = reset_blocker(repo).await {
        return Err(format!("{blocker}; nothing was reset"));
    }
    let keep = git(
        repo,
        &["update-ref", &format!("refs/canopy-moved/{session}"), wip],
    )
    .await;
    if keep.code != 0 {
        return Err(trim(&keep.stderr));
    }
    if !is_dirty(repo).await {
        return Ok(ResetDone::Clean);
    }
    if !tree_is(repo, wip).await? {
        return Err("the tree changed since the move began; nothing was reset".into());
    }
    keep_index(repo, wip, session).await?;
    // clean first: it must see the same ignore rules the snapshot used, and
    // reset --hard can restore an older .gitignore that un-ignores a file.
    // The snapshot also left node_modules out, so clean leaves it too.
    let clean = git(
        repo,
        &["clean", "-f", "-d", "--quiet", "-e", "node_modules"],
    )
    .await;
    if clean.code != 0 {
        return Err(trim(&clean.stderr));
    }
    let reset = git(
        repo,
        &[
            "-c",
            "submodule.recurse=false",
            "reset",
            "--hard",
            "--quiet",
            "HEAD",
        ],
    )
    .await;
    if reset.code != 0 {
        return Err(trim(&reset.stderr));
    }
    Ok(ResetDone::Reset)
}

/// `trackBranch()`: a local branch at a peer's tip, following nothing.
pub async fn track_branch(repo: &str, peer: &str, branch: &str) -> Result<(), String> {
    assert_peer_name(peer)?;
    assert_branch_name(repo, branch).await?;
    let tip = git(
        repo,
        &[
            "rev-parse",
            "-q",
            "--verify",
            &format!("refs/remotes/{peer}/{branch}"),
        ],
    )
    .await;
    if tip.code != 0 {
        return Err(format!("{peer} has no branch {branch}"));
    }
    let r = git(
        repo,
        &["branch", "--no-track", branch, js_trim(&tip.stdout)],
    )
    .await;
    if r.code != 0 {
        return Err(trim(&r.stderr));
    }
    Ok(())
}

/// What a pass works with.
#[derive(Clone, Default)]
pub struct PassOptions {
    pub self_name: String,
    pub peers: Vec<Peer>,
    pub seed: Vec<String>,
    pub dry: bool,
    pub root: String,
    /// ids the pass leaves alone, here and on the peers: neither synced nor
    /// cloned (the seeds, on an isolated backend)
    pub skip: Option<Arc<Skip>>,
    /// the ssh command git's fetches and clones use; None is canopy's own
    /// (see the module header)
    pub ssh: Option<String>,
}

impl PassOptions {
    fn ssh_env(&self) -> Vec<(String, String)> {
        let ssh = self
            .ssh
            .clone()
            .unwrap_or_else(|| git_ssh_command(&config_dir()));
        vec![("GIT_SSH_COMMAND".into(), ssh)]
    }

    fn skips(&self, id: &str) -> bool {
        self.skip.as_ref().is_some_and(|s| s(id))
    }
}

/// Failures in a row that take a peer out of the rest of a pass. More than
/// a pass's workers, so one burst of fetches that all fail together, as
/// they can when they race for the shared ssh connection, does not decide
/// it alone.
pub const PEER_DOWN_AFTER: u32 = 5;

/// One repo's fetch that failed in a pass whose peer otherwise answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PeerSlip {
    pub peer: String,
    pub id: String,
    pub error: String,
}

#[derive(Default)]
struct SeenInner {
    seen: Vec<PeerSeen>,
    fails: HashMap<String, u32>,
    missed: Vec<PeerSlip>,
}

/// `PassSeen`: what a pass learned of each peer; shared by the repos of a
/// pass so an asleep peer costs a few timeouts per pass, not one per repo.
/// One repo's failed fetch says little about the peer: it reads as offline
/// only when nothing answered, or after `PEER_DOWN_AFTER` failures in a
/// row.
#[derive(Default)]
pub struct PassSeen {
    inner: Mutex<SeenInner>,
}

impl SeenInner {
    fn offline(&self, name: &str) -> bool {
        self.fails.get(name).copied().unwrap_or(0) >= PEER_DOWN_AFTER
    }

    /// `seen.set()`: a name keeps its first place.
    fn set(&mut self, s: PeerSeen) {
        match self.seen.iter_mut().find(|x| x.name == s.name) {
            Some(slot) => *slot = s,
            None => self.seen.push(s),
        }
    }
}

impl PassSeen {
    pub fn offline(&self, name: &str) -> bool {
        lock(&self.inner).offline(name)
    }

    pub fn answered(&self, name: &str) {
        let mut s = lock(&self.inner);
        s.fails.remove(name);
        s.set(PeerSeen {
            name: name.into(),
            ok: true,
            at: now_ms(),
            error: None,
        });
    }

    pub fn failed(&self, name: &str, id: &str, error: &str) {
        let mut s = lock(&self.inner);
        *s.fails.entry(name.into()).or_insert(0) += 1;
        s.missed.push(PeerSlip {
            peer: name.into(),
            id: id.into(),
            error: error.into(),
        });
        let was_ok = s.seen.iter().any(|x| x.name == name && x.ok);
        if was_ok && !s.offline(name) {
            return;
        }
        s.set(PeerSeen {
            name: name.into(),
            ok: false,
            at: now_ms(),
            error: Some(error.into()),
        });
    }

    pub fn list(&self) -> Vec<PeerSeen> {
        lock(&self.inner).seen.clone()
    }

    /// failed fetches of the peers that still read as seen when the pass
    /// ended
    pub fn slips(&self) -> Vec<PeerSlip> {
        let s = lock(&self.inner);
        s.missed
            .iter()
            .filter(|m| s.seen.iter().any(|x| x.name == m.peer && x.ok))
            .cloned()
            .collect()
    }
}

/// One repo's pass, shared by every caller while it runs.
pub type RepoPass = Shared<BoxFuture<'static, PeerState>>;

static RUNNING: LazyLock<Mutex<HashMap<String, RepoPass>>> = LazyLock::new(Default::default);

/// `syncRepo()`: a per-repo lock: a second call for the same repo while one
/// runs gets the running pass instead of starting a second over it.
pub fn sync_repo(id: &str, opts: Arc<PassOptions>, seen: Arc<PassSeen>) -> RepoPass {
    let key = join(&opts.root, id);
    let mut running = lock(&RUNNING);
    if let Some(busy) = running.get(&key) {
        return busy.clone();
    }
    let (id, k) = (id.to_string(), key.clone());
    let run = async move {
        let st = pass_one(&id, &opts, &seen).await;
        lock(&RUNNING).remove(&k);
        st
    }
    .boxed()
    .shared();
    running.insert(key, run.clone());
    run
}

async fn pass_one(id: &str, opts: &PassOptions, seen: &PassSeen) -> PeerState {
    let repo = join(&opts.root, id);
    let mut state = PeerState {
        at: now_ms(),
        ..Default::default()
    };
    // A linked worktree shares its main repo's refs: a snapshot or a fetch
    // here would write into the main repo's, from a url naming the worktree.
    if is_linked_worktree(&repo) {
        state.error = Some(WORKTREE_NOT_SYNCED.into());
        return state;
    }
    if let Err(msg) = pass_body(&repo, id, opts, seen, &mut state).await {
        // Appended, not overwritten: a fetch error already recorded (from a
        // peer that answered but failed) is still worth keeping.
        state.error = Some(match state.error.take() {
            Some(e) => format!("{e}; {msg}"),
            None => msg,
        });
    }
    state
}

async fn pass_body(
    repo: &str,
    id: &str,
    opts: &PassOptions,
    seen: &PassSeen,
    state: &mut PeerState,
) -> Result<(), String> {
    if let Some(own) = snapshot_wip(repo, &opts.self_name, opts.dry).await? {
        state.own_wip = Some(crate::peers::OwnWip {
            branch: own.branch,
            at: own.at,
        });
    }
    let env = opts.ssh_env();
    let git_peers: Vec<&Peer> = opts
        .peers
        .iter()
        .filter(|p| p.role == PeerRole::Git && repo_wanted(p, id))
        .collect();
    let mut absent = 0;
    let mut errors: Vec<String> = vec![];
    let mut answered: Vec<&Peer> = vec![];
    for p in &git_peers {
        if seen.offline(&p.name) {
            continue;
        }
        match fetch_peer(repo, id, p, &env).await {
            FetchOutcome::Ok => {
                seen.answered(&p.name);
                answered.push(*p);
            }
            FetchOutcome::Missing => {
                seen.answered(&p.name);
                absent += 1;
            }
            FetchOutcome::Unreachable(line) => seen.failed(&p.name, id, &line),
            FetchOutcome::Error(e) => errors.push(format!("{}: {e}", p.name)),
        }
    }
    if !errors.is_empty() {
        state.error = Some(errors.join("; "));
    }
    state.only_here = !git_peers.is_empty() && absent == git_peers.len();
    // Refs already fetched from a peer that is offline now still count.
    let names: Vec<String> = git_peers.iter().map(|p| p.name.clone()).collect();
    let ff = fast_forward(repo, &names, opts.dry).await;
    state.moved = ff.moved;
    state.diverged = ff.diverged;
    state.peer_only = ff.peer_only;
    if ff.would.is_some() {
        state.would = ff.would;
    }
    // After the fast-forward, which is what leaves a branch ahead of an
    // origin this machine never fetched. Peers in turn: each moves the ref
    // only forward from wherever the one before left it.
    let mut ups = vec![];
    for p in &answered {
        ups.extend(advance_upstreams(repo, id, p, &env, opts.dry, &names).await);
    }
    if !ups.is_empty() {
        state.upstreams = Some(ups);
    }
    state.wip = peer_wips(repo, &names).await;
    Ok(())
}

/// What a whole pass learned: each repo's state in the order the passes
/// finished, the peers seen, the slips, and the clones.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SyncAllResult {
    pub states: Vec<(String, PeerState)>,
    pub seen: Vec<PeerSeen>,
    pub slips: Vec<PeerSlip>,
    pub cloned: Vec<String>,
    pub failed: Vec<CloneFail>,
}

/// A whole pass, shared by every caller while it runs.
pub type AllPass = Shared<BoxFuture<'static, SyncAllResult>>;

static RUNNING_ALL: LazyLock<Mutex<HashMap<String, AllPass>>> = LazyLock::new(Default::default);

/// `syncAll()`: a whole-pass lock keyed by the workspace root: a second
/// call while one runs gets the running pass instead of starting a second
/// `clone_missing` over the same root (which could clone the same repo
/// twice).
pub fn sync_all(ids: Vec<String>, opts: Arc<PassOptions>, concurrency: usize) -> AllPass {
    let key = opts.root.clone();
    let mut running = lock(&RUNNING_ALL);
    if let Some(busy) = running.get(&key) {
        return busy.clone();
    }
    let k = key.clone();
    let run = async move {
        let r = sync_all_once(ids, opts, concurrency).await;
        lock(&RUNNING_ALL).remove(&k);
        r
    }
    .boxed()
    .shared();
    running.insert(key, run.clone());
    run
}

async fn sync_all_once(
    ids: Vec<String>,
    opts: Arc<PassOptions>,
    concurrency: usize,
) -> SyncAllResult {
    let seen = Arc::new(PassSeen::default());
    let Cloned { cloned, failed } = clone_missing(
        &opts.root,
        &opts.peers,
        &opts.seed,
        opts.dry,
        &opts.ssh_env(),
        opts.skip.as_deref(),
    )
    .await;
    // A linked worktree is left out rather than answered with an error: its
    // branches already sync through its main checkout.
    let here: Vec<String> = ids
        .into_iter()
        .filter(|id| !opts.skips(id) && !is_linked_worktree(&join(&opts.root, id)))
        .collect();
    // In dry mode, the clone lists what it would clone without making the
    // folder; syncing one of those ids would run git against a path that
    // does not exist. Only a real clone joins the worker list.
    let mut all = here.clone();
    if !opts.dry {
        all.extend(cloned.iter().filter(|c| !here.contains(c)).cloned());
    }
    let next = AtomicUsize::new(0);
    let states: Mutex<Vec<(String, PeerState)>> = Mutex::new(vec![]);
    let workers = concurrency.min(all.len()).max(1);
    {
        let (next, all, states, opts, seen) = (&next, &all, &states, &opts, &seen);
        let worker = move || async move {
            while let Some(id) = all.get(next.fetch_add(1, Ordering::SeqCst)) {
                let st = sync_repo(id, opts.clone(), seen.clone()).await;
                let mut s = lock(states);
                match s.iter_mut().find(|(k, _)| k == id) {
                    Some(slot) => slot.1 = st,
                    None => s.push((id.clone(), st)),
                }
            }
        };
        futures_util::future::join_all((0..workers).map(|_| worker())).await;
    }
    SyncAllResult {
        states: states.into_inner().unwrap_or_else(|e| e.into_inner()),
        seen: seen.list(),
        slips: seen.slips(),
        cloned,
        failed,
    }
}

#[cfg(test)]
mod tests;
