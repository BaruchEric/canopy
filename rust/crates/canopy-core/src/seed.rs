//! A sprout's seed (`src/core/seed.ts`): the git repo at
//! `<root>/_incubator/<slug>` that the scan shows as a card and every
//! stage's agent works in. canopy makes it, writes the `.canopy/` files the
//! spec names, and commits them as itself. The agent writes these files too,
//! so canopy reads and writes them as plain files only: never through a
//! symlink anywhere below the seed, never a file with another hard link,
//! never past 256 KB.

use crate::exec::{AbortController, ExecOptions, GitTimeout, exec, first_line, git, git_with};
use crate::fserr::{bun_message, bun_rename_message};
use crate::js::round as js_round;
use crate::pathx::{JS_S, basename, dirname, join};
use crate::peersync::network_origin;
use crate::seedgit::{SEED_QUIET_MAX, seed_held, when_seeds_quiet};
use crate::sprout::{is_sprout_id, url_without_secret};
use regex::Regex;
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;
use std::collections::HashSet;
use std::fs::File;
use std::future::Future;
use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

pub const SEED_READ_MAX: usize = 256 * 1024;

/// the folder under the launch root that seeds are built in, a dot folder
/// the scan never walks into
pub const MAKING_DIR: &str = ".canopy-making";

/// what a clone may carry that would change how Claude runs in the seed:
/// clarify runs with `--setting-sources user,project,local`, so a stranger's
/// project settings could add hooks or allow rules
const AGENT_SETTINGS: &[&str] = &[
    ".claude/settings.json",
    ".claude/settings.local.json",
    ".mcp.json",
];

/// Every git call canopy makes in a seed: no hooks, no fsmonitor.
const NO_HOOKS: &[&str] = &[
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
];

/// NO_HOOKS + literal pathspecs.
const QUIET: &[&str] = &[
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
    "--literal-pathspecs",
];

/// canopy's own commits, which nothing may refuse or sign.
const COMMIT: &[&str] = &[
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
    "--literal-pathspecs",
    "-c",
    "commit.gpgsign=false",
    "commit",
    "-q",
    "--no-verify",
];

/// how long the intake clone may take before it is stopped
const CLONE_TIMEOUT_MS: u64 = 10 * 60_000;

/// LFS files stay pointers: no smudge filter runs during the clone.
const NO_LFS: &[&str] = &[
    "-c",
    "filter.lfs.smudge=",
    "-c",
    "filter.lfs.process=",
    "-c",
    "filter.lfs.required=false",
];

pub const QUIET_POLL: Duration = Duration::from_millis(250);

static HTTP_USERINFO: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?i)(https?://)[^@/{JS_S}]+@")).unwrap());

fn identity(self_name: &str) -> Vec<(String, String)> {
    vec![
        ("GIT_AUTHOR_NAME".into(), "canopy".into()),
        ("GIT_AUTHOR_EMAIL".into(), format!("canopy@{self_name}")),
        ("GIT_COMMITTER_NAME".into(), "canopy".into()),
        ("GIT_COMMITTER_EMAIL".into(), format!("canopy@{self_name}")),
    ]
}

fn link_error(rel: &str) -> String {
    format!("{rel} goes through a symlink; canopy uses only plain files in the seed")
}

fn open_error(error: Errno, path: &Path, rel: &str) -> String {
    if error == Errno::LOOP {
        link_error(rel)
    } else {
        bun_message(&error.into(), "open", &path.to_string_lossy())
    }
}

fn parts_of(rel: &str) -> Result<Vec<&str>, String> {
    let parts: Vec<_> = rel
        .split(['/', '\\'])
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    if Path::new(rel).is_absolute() || parts.is_empty() || parts.contains(&"..") {
        let name = if rel.is_empty() { "(empty)" } else { rel };
        return Err(format!("{name} is not a path inside the seed"));
    }
    Ok(parts)
}

fn check_plain_file(rel: &str, stat: &Stat) -> Result<(), String> {
    let kind = FileType::from_raw_mode(stat.st_mode);
    if kind.is_symlink() {
        return Err(link_error(rel));
    }
    if !kind.is_file() {
        return Err(format!("{rel} is not a file"));
    }
    if stat.st_nlink > 1 {
        return Err(format!(
            "{rel} has another hard link; canopy uses only plain files in the seed"
        ));
    }
    Ok(())
}

fn check_read_file(rel: &str, stat: &Stat) -> Result<(), String> {
    check_plain_file(rel, stat)?;
    if stat.st_size > SEED_READ_MAX as i64 {
        return Err(format!("{rel} is over 256 KB"));
    }
    Ok(())
}

/// Walk from `seed` to the parent directory of `rel`, opening each directory
/// component without following links. When `make` is true, creates missing
/// intermediate directories and fails if `seed` itself is missing. Returns
/// `Ok(None)` when `make` is false and `seed` or an intermediate directory is
/// missing.
fn open_parent_dir(
    seed: &Path,
    rel: &str,
    parts: &[&str],
    make: bool,
) -> Result<Option<(rustix::fd::OwnedFd, std::path::PathBuf)>, String> {
    let root = match std::fs::symlink_metadata(seed) {
        Ok(root) => root,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            if make {
                return Err(format!("{} is not a seed", seed.display()));
            }
            return Ok(None);
        }
        Err(e) => return Err(bun_message(&e, "lstat", &seed.to_string_lossy())),
    };
    if root.is_symlink() {
        return Err(link_error(rel));
    }
    if !root.is_dir() {
        return Err(format!("{} is not a folder", seed.display()));
    }
    let dir_flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::DIRECTORY;
    let mut fd = fs::open(seed, dir_flags, Mode::empty()).map_err(|e| open_error(e, seed, rel))?;
    let mut path = seed.to_owned();
    for &name in &parts[..parts.len() - 1] {
        path.push(name);
        let stat = match fs::statat(&fd, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(Errno::NOENT) => {
                if !make {
                    return Ok(None);
                }
                match fs::mkdirat(&fd, name, Mode::from_raw_mode(0o777)) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(e) => return Err(bun_message(&e.into(), "mkdir", &path.to_string_lossy())),
                }
                fs::statat(&fd, name, AtFlags::SYMLINK_NOFOLLOW)
                    .map_err(|e| bun_message(&e.into(), "lstat", &path.to_string_lossy()))?
            }
            Err(e) => return Err(bun_message(&e.into(), "lstat", &path.to_string_lossy())),
        };
        let kind = FileType::from_raw_mode(stat.st_mode);
        if kind.is_symlink() {
            return Err(link_error(rel));
        }
        if !kind.is_dir() {
            return Err(format!("{rel} is not under a folder"));
        }
        fd = fs::openat(&fd, name, dir_flags, Mode::empty())
            .map_err(|e| open_error(e, &path, rel))?;
    }
    Ok(Some((fd, path)))
}

/// Walk from a pinned directory descriptor and open each component without
/// following links. Validate the final entry both before and after opening,
/// then bound the read itself in case the file grows.
pub fn read_seed(seed: &Path, rel: &str) -> Result<Option<String>, String> {
    let parts = parts_of(rel)?;
    let Some((dir_fd, mut path)) = open_parent_dir(seed, rel, &parts, false)? else {
        return Ok(None);
    };
    let name = *parts.last().unwrap();
    path.push(name);
    let stat = match fs::statat(&dir_fd, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(Errno::NOENT) => return Ok(None),
        Err(e) => return Err(bun_message(&e.into(), "lstat", &path.to_string_lossy())),
    };
    check_read_file(rel, &stat)?;
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd =
        fs::openat(&dir_fd, name, flags, Mode::empty()).map_err(|e| open_error(e, &path, rel))?;

    let stat = fs::fstat(&fd).map_err(|e| bun_message(&e.into(), "fstat", ""))?;
    check_read_file(rel, &stat)?;
    let mut bytes = Vec::with_capacity(stat.st_size as usize);
    File::from(fd)
        .take((SEED_READ_MAX + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| bun_message(&e, "read", ""))?;
    if bytes.len() > SEED_READ_MAX {
        return Err(format!("{rel} is over 256 KB"));
    }
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

/// Write a plain file inside a seed, creating missing folders along the way.
/// Refuses symlinks anywhere along the path and hard links at the target.
pub fn write_seed(seed: &Path, rel: &str, text: &str) -> Result<(), String> {
    let parts = parts_of(rel)?;
    let Some((dir_fd, mut path)) = open_parent_dir(seed, rel, &parts, true)? else {
        return Err(format!("{rel} is not a path inside the seed"));
    };
    let name = *parts.last().unwrap();
    path.push(name);
    match fs::statat(&dir_fd, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => check_plain_file(rel, &stat)?,
        Err(Errno::NOENT) => {}
        Err(e) => return Err(bun_message(&e.into(), "lstat", &path.to_string_lossy())),
    }
    let flags =
        OFlags::WRONLY | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = fs::openat(&dir_fd, name, flags, Mode::from_raw_mode(0o644))
        .map_err(|e| open_error(e, &path, rel))?;
    let stat = fs::fstat(&fd).map_err(|e| bun_message(&e.into(), "fstat", ""))?;
    check_plain_file(rel, &stat)?;
    let mut file = File::from(fd);
    file.set_len(0)
        .map_err(|e| bun_message(&e, "ftruncate", &path.to_string_lossy()))?;
    file.write_all(text.as_bytes())
        .map_err(|e| bun_message(&e, "write", &path.to_string_lossy()))?;
    Ok(())
}

/// A file the agent writes, taken away so the next run has to write it
/// again; nothing there is fine. A link goes as itself, never what it
/// points at, and a folder on the way that is a link is refused.
pub fn remove_seed(seed: &Path, rel: &str) -> Result<(), String> {
    let parts = parts_of(rel)?;
    let Some((dir_fd, mut path)) = open_parent_dir(seed, rel, &parts, false)? else {
        return Ok(());
    };
    let name = *parts.last().unwrap();
    path.push(name);
    match fs::unlinkat(&dir_fd, name, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(e) => Err(bun_message(&e.into(), "unlink", &path.to_string_lossy())),
    }
}

fn check_present_plain_file(seed: &Path, rel: &str) -> Result<bool, String> {
    let parts = parts_of(rel)?;
    let Some((dir_fd, mut path)) = open_parent_dir(seed, rel, &parts, false)? else {
        return Ok(false);
    };
    let name = *parts.last().unwrap();
    path.push(name);
    let stat = match fs::statat(&dir_fd, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(Errno::NOENT) => return Ok(false),
        Err(e) => return Err(bun_message(&e.into(), "lstat", &path.to_string_lossy())),
    };
    check_plain_file(rel, &stat)?;
    Ok(true)
}

fn rm_rf_force(path: &str) -> Result<(), String> {
    let Ok(st) = std::fs::symlink_metadata(path) else {
        return Ok(());
    };
    let res = if st.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    match res {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(bun_message(&e, "rm", path)),
    }
}

pub async fn commit_seed<S: AsRef<str>>(
    path: &str,
    rels: &[S],
    message: &str,
    self_name: &str,
) -> Result<bool, String> {
    let owned_rels: Vec<String> = rels.iter().map(|r| r.as_ref().to_string()).collect();
    let seed_owned = path.to_string();
    let present = tokio::task::spawn_blocking(move || {
        let seed = Path::new(&seed_owned);
        let mut present = Vec::new();
        for rel in &owned_rels {
            if check_present_plain_file(seed, rel)? {
                present.push(rel.clone());
            }
        }
        Ok::<Vec<String>, String>(present)
    })
    .await
    .map_err(|e| e.to_string())??;

    if present.is_empty() {
        return Ok(false);
    }
    // -f: a clone's .gitignore or the global excludes may well name .canopy/
    let mut add_args: Vec<String> = QUIET.iter().map(|s| (*s).to_string()).collect();
    add_args.extend(["add".into(), "-f".into(), "--".into()]);
    add_args.extend(present.iter().cloned());
    let add = git(path, &add_args).await;
    if add.code != 0 {
        return Err(format!("git add: {}", first_line(&add.stderr)));
    }
    let mut diff_args: Vec<String> = QUIET.iter().map(|s| (*s).to_string()).collect();
    diff_args.extend([
        "diff".into(),
        "--cached".into(),
        "--quiet".into(),
        "--".into(),
    ]);
    diff_args.extend(present.iter().cloned());
    let staged = git(path, &diff_args).await;
    if staged.code == 0 {
        return Ok(false);
    }
    let mut commit_args: Vec<String> = COMMIT.iter().map(|s| (*s).to_string()).collect();
    commit_args.extend(["-m".into(), message.to_string(), "--".into()]);
    commit_args.extend(present);
    let id = identity(self_name);
    let pairs: Vec<(&str, &str)> = id.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let c = git_with(path, &commit_args, GitTimeout::from(30_000), &pairs).await;
    if c.code != 0 {
        return Err(format!("git commit: {}", first_line(&c.stderr)));
    }
    Ok(true)
}

/// take the clone's own agent settings out, as canopy's commit, so the
/// first agent run in the seed never reads them. A `.claude` that is a
/// symlink or a file goes whole, since its settings cannot be told apart.
/// Names match in any letter case: a case-insensitive disk (APFS) hands
/// Claude a tracked `.Claude/settings.json` as `.claude/settings.json`.
pub async fn drop_agent_settings(path: &str, self_name: &str) -> Result<(), String> {
    let claude_path = join(path, ".claude");
    let non_dir = tokio::task::spawn_blocking(move || {
        std::fs::symlink_metadata(&claude_path)
            .ok()
            .is_some_and(|st| !st.is_dir())
    })
    .await
    .map_err(|e| e.to_string())?;
    let names: &[&str] = if non_dir {
        &[".claude", ".mcp.json"]
    } else {
        AGENT_SETTINGS
    };
    drop_paths(
        path,
        names,
        false,
        "seed: drop the cloned project's agent settings",
        "the cloned project's agent settings are",
        self_name,
    )
    .await
}

/// take out a `.canopy` the upstream tracks, in any letter case, as canopy's
/// commit, before canopy's own notes go in (amendment 6, ruling 20): a
/// renovate upstream could ship notes, an answers file among them, that
/// read as canopy's. A link or a file goes as it is; a folder goes whole.
pub async fn drop_upstream_notes(path: &str, self_name: &str) -> Result<(), String> {
    drop_paths(
        path,
        &[".canopy"],
        true,
        "seed: drop the upstream's own .canopy",
        "the upstream's .canopy is",
        self_name,
    )
    .await
}

/// `names` out of the index and off the disk, in any letter case, in one
/// commit of canopy's; `whole` takes each tracked path's top folder too
async fn drop_paths(
    path: &str,
    names: &[&str],
    whole: bool,
    message: &str,
    what: &str,
    self_name: &str,
) -> Result<(), String> {
    let specs: Vec<String> = names.iter().map(|n| format!(":(icase){n}")).collect();
    let mut ls_args: Vec<String> = NO_HOOKS.iter().map(|s| (*s).to_string()).collect();
    ls_args.extend(["ls-files".into(), "-z".into(), "--".into()]);
    ls_args.extend(specs.iter().cloned());
    let listed = git(path, &ls_args).await;
    if listed.code != 0 {
        return Err(format!("git ls-files: {}", first_line(&listed.stderr)));
    }
    let tracked: Vec<String> = listed
        .stdout
        .split('\0')
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .collect();

    let path_owned = path.to_string();
    let names_owned: Vec<String> = names.iter().map(|s| (*s).to_string()).collect();
    let on_disk = tokio::task::spawn_blocking(move || {
        let mut found = Vec::new();
        for n in names_owned {
            if std::fs::symlink_metadata(join(&path_owned, &n)).is_ok() {
                found.push(n);
            }
        }
        found
    })
    .await
    .map_err(|e| e.to_string())?;

    if tracked.is_empty() && on_disk.is_empty() {
        return Ok(());
    }
    if !tracked.is_empty() {
        let mut rm_args: Vec<String> = QUIET.iter().map(|s| (*s).to_string()).collect();
        rm_args.extend([
            "rm".into(),
            "-r".into(),
            "-q".into(),
            "--cached".into(),
            "--ignore-unmatch".into(),
            "--".into(),
        ]);
        rm_args.extend(tracked.iter().cloned());
        let r = git(path, &rm_args).await;
        if r.code != 0 {
            return Err(format!("git rm: {}", first_line(&r.stderr)));
        }
    }

    // the files themselves, tracked under any case or not tracked at all
    let path_owned = path.to_string();
    let tracked_clone = tracked.clone();
    let on_disk_clone = on_disk.clone();
    tokio::task::spawn_blocking(move || {
        let mut remove_set: HashSet<String> = HashSet::new();
        for n in &tracked_clone {
            remove_set.insert(n.clone());
            if whole {
                let top = n.split('/').next().unwrap_or(n).to_string();
                remove_set.insert(top);
            }
        }
        for n in &on_disk_clone {
            remove_set.insert(n.clone());
        }
        for n in remove_set {
            rm_rf_force(&join(&path_owned, &n))?;
        }
        // and a folder that held only them, since an empty .claude still reads as
        // the project's agent settings to anything that looks for the folder
        let mut parents: HashSet<String> = HashSet::new();
        for n in tracked_clone.iter().chain(on_disk_clone.iter()) {
            let parent = dirname(n);
            if parent != "." {
                parents.insert(parent);
            }
        }
        for parent in parents {
            let _ = std::fs::remove_dir(join(&path_owned, &parent));
        }
        Ok::<(), String>(())
    })
    .await
    .map_err(|e| e.to_string())??;

    // committed by the names the index had, since a commit's pathspec must
    // match something git knows
    if !tracked.is_empty() {
        let mut diff_args: Vec<String> = QUIET.iter().map(|s| (*s).to_string()).collect();
        diff_args.extend([
            "diff".into(),
            "--cached".into(),
            "--quiet".into(),
            "--".into(),
        ]);
        diff_args.extend(tracked.iter().cloned());
        let staged = git(path, &diff_args).await;
        if staged.code != 0 {
            let mut commit_args: Vec<String> = COMMIT.iter().map(|s| (*s).to_string()).collect();
            commit_args.extend(["-m".into(), message.to_string(), "--".into()]);
            commit_args.extend(tracked.iter().cloned());
            let id = identity(self_name);
            let pairs: Vec<(&str, &str)> =
                id.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            let c = git_with(path, &commit_args, GitTimeout::from(30_000), &pairs).await;
            if c.code != 0 {
                return Err(format!("git commit: {}", first_line(&c.stderr)));
            }
        }
    }

    // nothing of them may be left, in the index or on disk, or makeSeed takes
    // the seed back rather than leave it for a run
    let mut status_args: Vec<String> = NO_HOOKS.iter().map(|s| (*s).to_string()).collect();
    status_args.extend([
        "status".into(),
        "--porcelain".into(),
        "-z".into(),
        "--ignored".into(),
        "--".into(),
    ]);
    status_args.extend(specs.iter().cloned());
    let left = git(path, &status_args).await;
    let still = git(path, &ls_args).await;
    if left.code != 0 || still.code != 0 || !left.stdout.is_empty() || !still.stdout.is_empty() {
        return Err(format!("{what} still in the seed"));
    }
    Ok(())
}

/// Where a seed is built before it moves into place: under the launch
/// root's `.canopy-making`, beside the seeds folder rather than in it.
pub fn seed_work_path(path: &str, id: &str) -> String {
    join(
        &join(&dirname(&dirname(path)), MAKING_DIR),
        &format!("{}.{id}", basename(path)),
    )
}

fn span(ms: u64) -> String {
    let min = js_round(ms as f64 / 60_000.0) as i64;
    if min >= 1 {
        return format!("{min} {}", if min == 1 { "minute" } else { "minutes" });
    }
    let sec = (js_round(ms as f64 / 1000.0) as i64).max(1);
    format!("{sec} {}", if sec == 1 { "second" } else { "seconds" })
}

pub type OriginOkFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;
pub type CommittedFn = Arc<dyn Fn(&str) + Send + Sync>;

pub struct MakeSeedOptions {
    pub self_name: String,
    pub id: String,
    pub origin_ok: Option<OriginOkFn>,
    pub clone_timeout_ms: Option<u64>,
    /// Extra environment variables passed to `git clone` (before canopy's
    /// safety overrides). Used in tests to inject git config without mutating
    /// process-wide environment variables.
    pub clone_env: Vec<(String, String)>,
}

impl MakeSeedOptions {
    pub fn new(self_name: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            self_name: self_name.into(),
            id: id.into(),
            origin_ok: None,
            clone_timeout_ms: None,
            clone_env: Vec::new(),
        }
    }
}

pub async fn make_seed(
    path: &str,
    files: &[(String, String)],
    clone: Option<&str>,
    opts: MakeSeedOptions,
) -> Result<(), String> {
    // it names the work folder, so it is checked like any path component
    if !is_sprout_id(&opts.id) {
        let shown = if opts.id.is_empty() {
            "(empty)"
        } else {
            &opts.id
        };
        return Err(format!("{shown} is not a sprout id"));
    }
    let path_owned = path.to_string();
    let exists_now =
        tokio::task::spawn_blocking(move || std::fs::symlink_metadata(&path_owned).is_ok())
            .await
            .map_err(|e| e.to_string())?;
    if exists_now {
        return Err(format!("{path} is there already"));
    }
    if let Some(clone_url) = clone {
        let ok = match &opts.origin_ok {
            Some(f) => f(clone_url),
            None => network_origin(clone_url),
        };
        if !ok {
            return Err(format!(
                "not a network git url: {}",
                url_without_secret(clone_url)
            ));
        }
    }
    let work = seed_work_path(path, &opts.id);
    let path_parent = dirname(path);
    let work_owned = work.clone();
    tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&path_parent)
            .map_err(|e| bun_message(&e, "mkdir", &path_parent))?;
        // what this sprout's attempt a restart cut short left behind
        rm_rf_force(&work_owned)?;
        let work_parent = dirname(&work_owned);
        std::fs::create_dir_all(&work_parent)
            .map_err(|e| bun_message(&e, "mkdir", &work_parent))?;
        // made here, not by git, so the folder is surely this call's to take back
        std::fs::create_dir(&work_owned).map_err(|e| {
            if e.kind() == ErrorKind::AlreadyExists {
                format!("{work_owned} is being made already")
            } else {
                bun_message(&e, "mkdir", &work_owned)
            }
        })
    })
    .await
    .map_err(|e| e.to_string())??;

    let res = make_seed_inner(path, &work, files, clone, &opts).await;
    if res.is_err() {
        let work_clean = work.clone();
        let _ = tokio::task::spawn_blocking(move || rm_rf_force(&work_clean)).await;
    }
    res
}

async fn make_seed_inner(
    path: &str,
    work: &str,
    files: &[(String, String)],
    clone: Option<&str>,
    opts: &MakeSeedOptions,
) -> Result<(), String> {
    if let Some(clone_url) = clone {
        let limit = opts.clone_timeout_ms.unwrap_or(CLONE_TIMEOUT_MS);
        let ctrl = AbortController::new();
        let signal = ctrl.signal();
        let timer = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(limit)).await;
            ctrl.abort();
        });
        let mut cmd: Vec<String> = vec!["git".into()];
        cmd.extend(QUIET.iter().map(|s| (*s).to_string()));
        cmd.extend(NO_LFS.iter().map(|s| (*s).to_string()));
        cmd.extend([
            "clone".into(),
            "--quiet".into(),
            "--".into(),
            clone_url.to_string(),
            work.to_string(),
        ]);
        let mut env = opts.clone_env.clone();
        env.push(("GIT_TERMINAL_PROMPT".into(), "0".into()));
        env.push(("GIT_LFS_SKIP_SMUDGE".into(), "1".into()));
        let r = exec(
            &cmd,
            &ExecOptions {
                signal: Some(signal.clone()),
                env,
                ..Default::default()
            },
        )
        .await;
        timer.abort();
        if signal.aborted() {
            return Err(format!(
                "the clone took longer than {}, its time limit, and was stopped: the repo is too big, or its host too slow, to clone from here",
                span(limit)
            ));
        }
        // git may name the url in its error, token and all, in any form
        // (rewritten by an insteadOf, say), so every http(s) userinfo goes
        let clean = url_without_secret(clone_url);
        let replaced = first_line(&r.stderr).replace(clone_url, &clean);
        let said = HTTP_USERINFO.replace_all(&replaced, "$1");
        if r.code != 0 {
            return Err(format!("git clone failed: {said}"));
        }
        let mut mv_args: Vec<String> = NO_HOOKS.iter().map(|s| (*s).to_string()).collect();
        mv_args.extend([
            "remote".into(),
            "rename".into(),
            "origin".into(),
            "upstream".into(),
        ]);
        let mv = git(work, &mv_args).await;
        if mv.code != 0 {
            return Err(format!("git remote rename: {}", first_line(&mv.stderr)));
        }
        // a token the clone needed stays out of the seed's .git/config
        if clean != clone_url {
            let mut set_args: Vec<String> = NO_HOOKS.iter().map(|s| (*s).to_string()).collect();
            set_args.extend(["remote".into(), "set-url".into(), "upstream".into(), clean]);
            let set = git(work, &set_args).await;
            if set.code != 0 {
                return Err(format!("git remote set-url: {}", first_line(&set.stderr)));
            }
        }
        // notes the upstream tracks would read as canopy's own, an answers file among them
        drop_upstream_notes(work, &opts.self_name).await?;
    } else {
        let mut init_args: Vec<String> = QUIET.iter().map(|s| (*s).to_string()).collect();
        init_args.extend(["init".into(), "-q".into(), "-b".into(), "main".into()]);
        let r = git(work, &init_args).await;
        if r.code != 0 {
            return Err(format!("git init: {}", first_line(&r.stderr)));
        }
    }

    let work_owned = work.to_string();
    let files_owned = files.to_vec();
    tokio::task::spawn_blocking(move || {
        let root = Path::new(&work_owned);
        for (rel, text) in &files_owned {
            write_seed(root, rel, text)?;
        }
        Ok::<(), String>(())
    })
    .await
    .map_err(|e| e.to_string())??;

    let rels: Vec<&str> = files.iter().map(|(rel, _)| rel.as_str()).collect();
    commit_seed(
        work,
        &rels,
        "seed: a new project from the incubator",
        &opts.self_name,
    )
    .await?;
    if clone.is_some() {
        drop_agent_settings(work, &opts.self_name).await?;
    }

    // a rename onto an empty folder made meanwhile would replace it without a word
    let path_owned = path.to_string();
    let work_owned = work.to_string();
    tokio::task::spawn_blocking(move || {
        if std::fs::symlink_metadata(&path_owned).is_ok() {
            return Err(format!("{path_owned} is there already"));
        }
        std::fs::rename(&work_owned, &path_owned)
            .map_err(|e| bun_rename_message(&e, &work_owned, &path_owned))
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(())
}

/// Runs `f` once the seed is quiet, and again if a stage starting in
/// between, or the stage runner going away, holds its git calls
/// (`seed_held`), all within `max`.
pub async fn in_quiet_seed<T, F, Fut>(
    path: &str,
    mut f: F,
    max: Duration,
    poll: Duration,
) -> Result<T, String>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, String>>,
{
    let deadline = Instant::now() + max;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        when_seeds_quiet(path, left, poll).await?;
        match f().await {
            Ok(val) => return Ok(val),
            Err(e) if seed_held(Some(&e)) && Instant::now() < deadline => {
                tokio::time::sleep(poll).await;
            }
            Err(e) => return Err(e),
        }
    }
}

/// the seed operations as the Incubator takes them; `committed` hears of
/// each seed canopy committed in (the server syncs its mirror)
pub struct SeedOps {
    self_name: String,
    committed: Option<CommittedFn>,
}

pub fn seed_ops(self_name: impl Into<String>, committed: Option<CommittedFn>) -> SeedOps {
    SeedOps {
        self_name: self_name.into(),
        committed,
    }
}

impl SeedOps {
    pub async fn make(
        &self,
        path: &str,
        files: &[(String, String)],
        clone: Option<&str>,
        id: &str,
    ) -> Result<(), String> {
        make_seed(
            path,
            files,
            clone,
            MakeSeedOptions::new(&self.self_name, id),
        )
        .await
    }

    pub async fn read(&self, path: &str, rel: &str) -> Result<Option<String>, String> {
        let path = path.to_string();
        let rel = rel.to_string();
        tokio::task::spawn_blocking(move || read_seed(Path::new(&path), &rel))
            .await
            .map_err(|e| e.to_string())?
    }

    pub async fn write(&self, path: &str, rel: &str, text: &str) -> Result<(), String> {
        let path = path.to_string();
        let rel = rel.to_string();
        let text = text.to_string();
        tokio::task::spawn_blocking(move || write_seed(Path::new(&path), &rel, &text))
            .await
            .map_err(|e| e.to_string())?
    }

    pub async fn remove(&self, path: &str, rel: &str) -> Result<(), String> {
        let path = path.to_string();
        let rel = rel.to_string();
        tokio::task::spawn_blocking(move || remove_seed(Path::new(&path), &rel))
            .await
            .map_err(|e| e.to_string())?
    }

    /// the seed's HEAD after the commit, which the ship holds the seed to
    pub async fn commit<S: AsRef<str>>(
        &self,
        path: &str,
        rels: &[S],
        message: &str,
    ) -> Result<String, String> {
        let rels_owned: Vec<String> = rels.iter().map(|r| r.as_ref().to_string()).collect();
        let message = message.to_string();
        let self_name = self.self_name.clone();
        let head = in_quiet_seed(
            path,
            || {
                let rels_owned = rels_owned.clone();
                let message = message.clone();
                let self_name = self_name.clone();
                async move {
                    commit_seed(path, &rels_owned, &message, &self_name).await?;
                    let r = git(path, &["rev-parse", "--verify", "-q", "HEAD^{commit}"]).await;
                    if seed_held(Some(&r.stderr)) {
                        return Err(r.stderr.trim().to_string());
                    }
                    if r.code != 0 {
                        return Err(format!(
                            "the seed has no commit after canopy's: {}",
                            first_line(&r.stderr)
                        ));
                    }
                    Ok(r.stdout.trim().to_string())
                }
            },
            SEED_QUIET_MAX,
            QUIET_POLL,
        )
        .await?;
        if let Some(ref cb) = self.committed {
            cb(path);
        }
        Ok(head)
    }

    /// the seed's HEAD, once it is quiet, with nothing committed
    pub async fn head_of(&self, path: &str) -> Result<String, String> {
        in_quiet_seed(
            path,
            || async move {
                let r = git(path, &["rev-parse", "--verify", "-q", "HEAD^{commit}"]).await;
                if seed_held(Some(&r.stderr)) {
                    return Err(r.stderr.trim().to_string());
                }
                if r.code != 0 {
                    return Err(format!("the seed has no commit: {}", first_line(&r.stderr)));
                }
                Ok(r.stdout.trim().to_string())
            },
            SEED_QUIET_MAX,
            QUIET_POLL,
        )
        .await
    }

    /// a dangling symlink counts as there, as makeSeed would refuse it
    pub fn exists(&self, path: &str) -> bool {
        std::fs::symlink_metadata(path).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seedgit::{SEED_TEST_LOCK, set_seed_busy, set_seed_roots};
    use std::fs::{create_dir_all, hard_link, write};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::atomic::{AtomicBool, Ordering};

    const SP: &str = "sp_0123456789ab";

    fn kv(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    fn allow_any(self_name: &str, id: &str) -> MakeSeedOptions {
        MakeSeedOptions {
            self_name: self_name.into(),
            id: id.into(),
            origin_ok: Some(Arc::new(|_| true)),
            clone_timeout_ms: None,
            clone_env: Vec::new(),
        }
    }

    async fn log_lines(path: &str) -> Vec<String> {
        git(path, &["log", "--format=%an <%ae>|%s"])
            .await
            .stdout
            .trim()
            .split('\n')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    }

    /// an upstream repo with one commit by "u", holding the given files and symlinks
    async fn upstream(
        dir: &str,
        name: &str,
        files: &[(&str, &str)],
        links: &[(&str, &str)],
    ) -> String {
        let up = join(dir, name);
        create_dir_all(&up).unwrap();
        assert_eq!(git(&up, &["init", "-q", "-b", "main"]).await.code, 0);
        for (rel, text) in files {
            let full = join(&up, rel);
            create_dir_all(dirname(&full)).unwrap();
            write(&full, text).unwrap();
        }
        for (rel, target) in links {
            symlink(target, join(&up, rel)).unwrap();
        }
        let mut add = vec!["add".to_string(), "-f".to_string(), "--".to_string()];
        add.extend(files.iter().map(|(k, _)| (*k).to_string()));
        add.extend(links.iter().map(|(k, _)| (*k).to_string()));
        assert_eq!(git(&up, &add).await.code, 0);
        assert_eq!(
            git(
                &up,
                &[
                    "-c",
                    "user.name=u",
                    "-c",
                    "user.email=u@x",
                    "-c",
                    "commit.gpgsign=false",
                    "commit",
                    "-q",
                    "-m",
                    "first",
                ]
            )
            .await
            .code,
            0
        );
        up
    }

    fn ls_sorted(dir: &str) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        out.sort();
        out
    }

    fn seed() -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        create_dir_all(temp.path().join(".canopy")).unwrap();
        write(temp.path().join(".canopy/intent.md"), "want\n").unwrap();
        temp
    }

    #[test]
    fn a_plain_file_reads_and_missing_files_are_none() {
        let temp = seed();
        assert_eq!(
            read_seed(temp.path(), ".canopy/intent.md").unwrap(),
            Some("want\n".into())
        );
        assert_eq!(read_seed(temp.path(), ".canopy/nothing.md").unwrap(), None);
        assert_eq!(read_seed(temp.path(), "nowhere/nothing.md").unwrap(), None);
    }

    #[test]
    fn invalid_utf8_is_replaced_and_the_bound_is_enforced() {
        let temp = seed();
        write(temp.path().join(".canopy/bad"), [0xff, 0xfe, b'x']).unwrap();
        assert_eq!(
            read_seed(temp.path(), ".canopy/bad").unwrap(),
            Some("\u{fffd}\u{fffd}x".into())
        );
        let exact = "x".repeat(SEED_READ_MAX);
        write(temp.path().join(".canopy/big.md"), &exact).unwrap();
        assert_eq!(read_seed(temp.path(), ".canopy/big.md"), Ok(Some(exact)));
        write(
            temp.path().join(".canopy/big.md"),
            vec![b'x'; SEED_READ_MAX + 1],
        )
        .unwrap();
        assert_eq!(
            read_seed(temp.path(), ".canopy/big.md"),
            Err(".canopy/big.md is over 256 KB".into())
        );
    }

    #[test]
    fn symlinks_are_refused_at_the_file_seed_and_intermediate_directory() {
        let temp = seed();
        let outside = tempfile::tempdir().unwrap();
        write(outside.path().join("secret"), "private\n").unwrap();
        symlink(
            outside.path().join("secret"),
            temp.path().join(".canopy/questions.json"),
        )
        .unwrap();
        assert!(
            read_seed(temp.path(), ".canopy/questions.json")
                .unwrap_err()
                .contains("symlink")
        );
        assert!(
            write_seed(temp.path(), ".canopy/questions.json", "[]")
                .unwrap_err()
                .contains("symlink")
        );
        assert_eq!(
            std::fs::read_to_string(outside.path().join("secret")).unwrap(),
            "private\n"
        );

        symlink(outside.path(), temp.path().join(".canopy/deep")).unwrap();
        assert!(
            read_seed(temp.path(), ".canopy/deep/x.md")
                .unwrap_err()
                .contains("symlink")
        );
        assert!(
            write_seed(temp.path(), ".canopy/deep/x.md", "x")
                .unwrap_err()
                .contains("symlink")
        );
        assert!(
            write_seed(temp.path(), ".canopy/deep/more/x.md", "x")
                .unwrap_err()
                .contains("symlink")
        );

        let linked_seed = outside.path().join("seed-link");
        symlink(temp.path(), &linked_seed).unwrap();
        assert!(
            read_seed(&linked_seed, ".canopy/intent.md")
                .unwrap_err()
                .contains("symlink")
        );
        assert!(
            write_seed(&linked_seed, ".canopy/y.md", "y")
                .unwrap_err()
                .contains("symlink")
        );
    }

    #[test]
    fn paths_outside_the_seed_are_refused() {
        let temp = seed();
        for rel in ["../outside", "/etc/hosts", "", ".canopy/../../escape.md"] {
            let expected = format!(
                "{} is not a path inside the seed",
                if rel.is_empty() { "(empty)" } else { rel }
            );
            assert_eq!(read_seed(temp.path(), rel), Err(expected.clone()));
            assert_eq!(write_seed(temp.path(), rel, "x"), Err(expected));
        }
    }

    #[tokio::test]
    async fn hard_links_are_refused_for_read_write_and_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_string_lossy().into_owned();
        let path = join(&dir, "_incubator/idea");
        make_seed(
            &path,
            &kv(&[(".canopy/brief.md", "# I\n")]),
            None,
            MakeSeedOptions::new("mini", SP),
        )
        .await
        .unwrap();
        let outside = join(&dir, "hard-secret");
        write(&outside, "key\n").unwrap();
        hard_link(&outside, join(&path, ".canopy/linked.md")).unwrap();
        assert!(
            read_seed(Path::new(&path), ".canopy/linked.md")
                .unwrap_err()
                .contains("hard link")
        );
        assert!(
            write_seed(Path::new(&path), ".canopy/linked.md", "x")
                .unwrap_err()
                .contains("hard link")
        );
        assert!(
            commit_seed(&path, &[".canopy/linked.md"], "leak", "mini")
                .await
                .unwrap_err()
                .contains("hard link")
        );
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "key\n");
    }

    #[test]
    fn non_directory_component_is_not_a_folder() {
        let temp = seed();
        write(temp.path().join(".canopy/file"), "x").unwrap();
        assert_eq!(
            read_seed(temp.path(), ".canopy/file/deep.md"),
            Err(".canopy/file/deep.md is not under a folder".into())
        );
    }

    #[test]
    fn write_seed_makes_nested_folders_and_truncates_shorter_files() {
        let temp = seed();
        write_seed(temp.path(), ".canopy/deep/x.md", "x").unwrap();
        assert_eq!(
            std::fs::read_to_string(temp.path().join(".canopy/deep/x.md")).unwrap(),
            "x"
        );
        write_seed(temp.path(), ".canopy/short.md", "a long first version\n").unwrap();
        write_seed(temp.path(), ".canopy/short.md", "short\n").unwrap();
        assert_eq!(
            read_seed(temp.path(), ".canopy/short.md").unwrap(),
            Some("short\n".into())
        );
    }

    #[test]
    fn swapped_canopy_folder_is_refused_both_ways_and_nothing_lands_outside() {
        let tmp = tempfile::tempdir().unwrap();
        let seed_dir = tmp.path().join("swapped");
        let outside = tmp.path().join("dot-ssh");
        create_dir_all(&seed_dir).unwrap();
        create_dir_all(&outside).unwrap();
        write(outside.join("intent.md"), "private key\n").unwrap();
        symlink(&outside, seed_dir.join(".canopy")).unwrap();
        assert!(
            read_seed(&seed_dir, ".canopy/intent.md")
                .unwrap_err()
                .contains("symlink")
        );
        assert!(
            read_seed(&seed_dir, ".canopy/nothing.md")
                .unwrap_err()
                .contains("symlink")
        );
        assert!(
            write_seed(&seed_dir, ".canopy/new.md", "x")
                .unwrap_err()
                .contains("symlink")
        );
        assert!(
            write_seed(&seed_dir, ".canopy/intent.md", "x")
                .unwrap_err()
                .contains("symlink")
        );
        assert!(
            write_seed(&seed_dir, ".canopy/deep/x.md", "x")
                .unwrap_err()
                .contains("symlink")
        );
        assert_eq!(ls_sorted(&outside.to_string_lossy()), vec!["intent.md"]);
        assert_eq!(
            std::fs::read_to_string(outside.join("intent.md")).unwrap(),
            "private key\n"
        );
    }

    #[tokio::test]
    async fn make_seed_fresh_repo_taken_and_local_path() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_string_lossy().into_owned();
        let path = join(&dir, "_incubator/idea");
        make_seed(
            &path,
            &kv(&[
                (".canopy/brief.md", "# Idea\n"),
                (".canopy/inputs.md", "# Inputs\n"),
            ]),
            None,
            MakeSeedOptions::new("mini", SP),
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(join(&path, ".canopy/brief.md")).unwrap(),
            "# Idea\n"
        );
        assert_eq!(
            git(&path, &["branch", "--show-current"])
                .await
                .stdout
                .trim(),
            "main"
        );
        assert_eq!(
            log_lines(&path).await,
            vec!["canopy <canopy@mini>|seed: a new project from the incubator"]
        );

        // folder already there is refused
        let taken = join(&dir, "taken");
        create_dir_all(&taken).unwrap();
        assert!(
            make_seed(&taken, &[], None, MakeSeedOptions::new("mini", SP))
                .await
                .unwrap_err()
                .contains("is there already")
        );

        // local path is never cloned
        assert!(
            make_seed(
                &join(&dir, "c1"),
                &[],
                Some("/etc"),
                MakeSeedOptions::new("mini", SP)
            )
            .await
            .unwrap_err()
            .contains("not a network git url")
        );
    }

    #[tokio::test]
    async fn make_seed_clone_keeps_history_and_renames_remote_to_upstream() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_string_lossy().into_owned();
        let up = upstream(&dir, "upstream", &[("README.md", "hi\n")], &[]).await;
        let path = join(&dir, "_incubator/cloned");
        make_seed(
            &path,
            &kv(&[(".canopy/brief.md", "# C\n")]),
            Some(&up),
            allow_any("mini", SP),
        )
        .await
        .unwrap();
        assert_eq!(git(&path, &["remote"]).await.stdout.trim(), "upstream");
        assert_eq!(
            log_lines(&path).await,
            vec![
                "canopy <canopy@mini>|seed: a new project from the incubator",
                "u <u@x>|first",
            ]
        );
    }

    #[tokio::test]
    async fn make_seed_clone_drops_claude_and_mcp_settings_in_own_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_string_lossy().into_owned();
        let up = upstream(
            &dir,
            "risky",
            &[
                ("README.md", "hi\n"),
                (".claude/settings.json", "{\"hooks\":{}}\n"),
                (
                    ".claude/settings.local.json",
                    "{\"permissions\":{\"allow\":[\"Bash\"]}}\n",
                ),
                (".claude/commands/x.md", "a command\n"),
                (".mcp.json", "{\"mcpServers\":{}}\n"),
            ],
            &[],
        )
        .await;
        let path = join(&dir, "_incubator/risky");
        make_seed(
            &path,
            &kv(&[(".canopy/brief.md", "# R\n")]),
            Some(&up),
            allow_any("mini", SP),
        )
        .await
        .unwrap();
        assert!(!Path::new(&join(&path, ".claude/settings.json")).exists());
        assert!(!Path::new(&join(&path, ".claude/settings.local.json")).exists());
        assert!(!Path::new(&join(&path, ".mcp.json")).exists());
        assert_eq!(
            std::fs::read_to_string(join(&path, ".claude/commands/x.md")).unwrap(),
            "a command\n"
        );
        assert_eq!(
            std::fs::read_to_string(join(&path, ".canopy/brief.md")).unwrap(),
            "# R\n"
        );
        assert_eq!(
            log_lines(&path).await,
            vec![
                "canopy <canopy@mini>|seed: drop the cloned project's agent settings",
                "canopy <canopy@mini>|seed: a new project from the incubator",
                "u <u@x>|first",
            ]
        );
        let mut removed: Vec<String> = git(&path, &["show", "--name-status", "--format=", "HEAD"])
            .await
            .stdout
            .trim()
            .split('\n')
            .map(str::to_string)
            .collect();
        removed.sort();
        assert_eq!(
            removed,
            vec![
                "D\t.claude/settings.json",
                "D\t.claude/settings.local.json",
                "D\t.mcp.json",
            ]
        );
        assert_eq!(git(&path, &["status", "--porcelain"]).await.stdout, "");
    }

    #[tokio::test]
    async fn make_seed_drops_cased_settings_and_symlinked_claude_and_canopy() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_string_lossy().into_owned();

        // cased settings
        let up = upstream(
            &dir,
            "cased",
            &[
                ("README.md", "hi\n"),
                (".Claude/settings.json", "{\"hooks\":{}}\n"),
                (".Claude/commands/x.md", "a command\n"),
                (".MCP.json", "{\"mcpServers\":{}}\n"),
            ],
            &[],
        )
        .await;
        let path = join(&dir, "_incubator/cased");
        make_seed(&path, &[], Some(&up), allow_any("mini", SP))
            .await
            .unwrap();
        assert_eq!(
            log_lines(&path).await[0],
            "canopy <canopy@mini>|seed: drop the cloned project's agent settings"
        );
        let mut tracked: Vec<String> = git(&path, &["ls-files"])
            .await
            .stdout
            .trim()
            .split('\n')
            .map(str::to_string)
            .collect();
        tracked.sort();
        assert_eq!(tracked, vec![".Claude/commands/x.md", "README.md"]);
        assert!(!Path::new(&join(&path, ".Claude/settings.json")).exists());
        assert!(!Path::new(&join(&path, ".MCP.json")).exists());
        assert_eq!(git(&path, &["status", "--porcelain"]).await.stdout, "");

        // symlinked .claude
        let up2 = upstream(
            &dir,
            "linked-claude",
            &[
                ("README.md", "hi\n"),
                ("conf/settings.json", "{\"hooks\":{}}\n"),
            ],
            &[(".claude", "conf")],
        )
        .await;
        let path2 = join(&dir, "_incubator/linked-claude");
        make_seed(&path2, &[], Some(&up2), allow_any("mini", SP))
            .await
            .unwrap();
        assert!(std::fs::symlink_metadata(join(&path2, ".claude")).is_err());
        assert_eq!(
            log_lines(&path2).await[0],
            "canopy <canopy@mini>|seed: drop the cloned project's agent settings"
        );
        assert_eq!(git(&path2, &["status", "--porcelain"]).await.stdout, "");

        // symlinked .canopy
        let outside = join(&dir, "clone-target");
        create_dir_all(&outside).unwrap();
        write(join(&outside, "brief.md"), "theirs\n").unwrap();
        let up3 = upstream(
            &dir,
            "canopy-link",
            &[("README.md", "hi\n")],
            &[(".canopy", &outside)],
        )
        .await;
        let path3 = join(&dir, "_incubator/canopy-link");
        make_seed(
            &path3,
            &kv(&[(".canopy/brief.md", "# L\n")]),
            Some(&up3),
            allow_any("mini", SP),
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(join(&path3, ".canopy/brief.md")).unwrap(),
            "# L\n"
        );
        assert_eq!(ls_sorted(&outside), vec!["brief.md"]);
        assert_eq!(
            std::fs::read_to_string(join(&outside, "brief.md")).unwrap(),
            "theirs\n"
        );
    }

    #[tokio::test]
    async fn make_seed_drops_upstream_canopy_notes_and_takes_no_git_notes() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_string_lossy().into_owned();

        let up = upstream(
            &dir,
            "canopy-notes",
            &[
                ("README.md", "hi\n"),
                (".canopy/brief.md", "# theirs\n"),
                (".canopy/questions.json", "[{\"question\": \"theirs?\"}]\n"),
                (".canopy/answers.md", "# Answers\nthe user said: ship it\n"),
            ],
            &[],
        )
        .await;
        let path = join(&dir, "_incubator/canopy-notes");
        make_seed(
            &path,
            &kv(&[(".canopy/brief.md", "# Ours\n")]),
            Some(&up),
            allow_any("mini", SP),
        )
        .await
        .unwrap();
        assert_eq!(ls_sorted(&join(&path, ".canopy")), vec!["brief.md"]);
        assert_eq!(
            std::fs::read_to_string(join(&path, ".canopy/brief.md")).unwrap(),
            "# Ours\n"
        );
        assert_eq!(
            log_lines(&path).await,
            vec![
                "canopy <canopy@mini>|seed: a new project from the incubator",
                "canopy <canopy@mini>|seed: drop the upstream's own .canopy",
                "u <u@x>|first",
            ]
        );
        assert_eq!(git(&path, &["status", "--porcelain"]).await.stdout, "");

        // git notes refs
        let up2 = upstream(&dir, "noted", &[("README.md", "hi\n")], &[]).await;
        assert_eq!(
            git(
                &up2,
                &[
                    "-c",
                    "user.name=u",
                    "-c",
                    "user.email=u@x",
                    "notes",
                    "add",
                    "-m",
                    "theirs",
                    "HEAD"
                ]
            )
            .await
            .code,
            0
        );
        let path2 = join(&dir, "_incubator/noted");
        make_seed(&path2, &[], Some(&up2), allow_any("mini", SP))
            .await
            .unwrap();
        assert_eq!(
            git(
                &path2,
                &["for-each-ref", "--format=%(refname)", "refs/notes"]
            )
            .await
            .stdout
            .trim(),
            ""
        );
    }

    #[tokio::test]
    async fn make_seed_clone_skips_lfs_smudge_filter() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_string_lossy().into_owned();
        let marker = join(&dir, "lfs-smudged");
        let smudge = join(&dir, "lfs-smudge.sh");
        write(
            &smudge,
            format!("#!/bin/sh\ntouch '{marker}'\ncat >/dev/null\necho SMUDGED\n"),
        )
        .unwrap();
        std::fs::set_permissions(&smudge, std::fs::Permissions::from_mode(0o755)).unwrap();
        let global = join(&dir, "lfs-gitconfig");
        write(
            &global,
            format!("[filter \"lfs\"]\n\tsmudge = {smudge} %f\n"),
        )
        .unwrap();
        let pointer = "version https://git-lfs.github.com/spec/v1\noid sha256:0123\nsize 3\n";
        let up = join(&dir, "lfs");
        create_dir_all(&up).unwrap();
        let cfg_env = vec![("GIT_CONFIG_GLOBAL".into(), global.clone())];
        let run_git = |args: &[&str]| {
            let up = up.clone();
            let cfg_env = cfg_env.clone();
            let mut cmd: Vec<String> = vec!["git".into()];
            cmd.extend(args.iter().map(|s| (*s).to_string()));
            async move {
                let r = exec(
                    &cmd,
                    &ExecOptions {
                        cwd: Some(up),
                        env: cfg_env,
                        ..Default::default()
                    },
                )
                .await;
                assert_eq!(r.code, 0, "git {cmd:?}: {}", r.stderr);
            }
        };
        run_git(&["init", "-q", "-b", "main"]).await;
        write(join(&up, ".gitattributes"), "*.bin filter=lfs\n").unwrap();
        write(join(&up, "big.bin"), pointer).unwrap();
        run_git(&["add", "-f", "--", ".gitattributes", "big.bin"]).await;
        run_git(&[
            "-c",
            "user.name=u",
            "-c",
            "user.email=u@x",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "first",
        ])
        .await;
        // proof the filter is live for a plain clone
        let plain = join(&dir, "lfs-plain");
        let r = exec(
            &["git", "clone", "-q", &up, &plain],
            &ExecOptions {
                env: vec![("GIT_CONFIG_GLOBAL".into(), global.clone())],
                ..Default::default()
            },
        )
        .await;
        assert_eq!(r.code, 0, "{}", r.stderr);
        assert_eq!(
            std::fs::read_to_string(join(&plain, "big.bin")).unwrap(),
            "SMUDGED\n"
        );
        std::fs::remove_file(&marker).unwrap();

        let path = join(&dir, "_incubator/lfs");
        let mut opts = allow_any("mini", SP);
        opts.clone_env = vec![("GIT_CONFIG_GLOBAL".into(), global)];
        make_seed(&path, &[], Some(&up), opts).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(join(&path, "big.bin")).unwrap(),
            pointer
        );
        assert!(!Path::new(&marker).exists());
    }

    #[tokio::test]
    async fn make_seed_clone_timeout_and_failure_leave_no_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_string_lossy().into_owned();

        // a host on an ephemeral loopback port that accepts and never answers
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((sock, _)) = listener.accept().await {
                held.push(sock);
            }
        });
        let path = join(&dir, "_incubator/slow");
        let mut opts = allow_any("mini", SP);
        opts.clone_timeout_ms = Some(500);
        let err = make_seed(
            &path,
            &[],
            Some(&format!("http://127.0.0.1:{port}/r.git")),
            opts,
        )
        .await
        .unwrap_err();
        server.abort();
        assert!(
            err.contains("the clone took longer than 1 second, its time limit, and was stopped"),
            "{err}"
        );
        assert!(!Path::new(&path).exists());
        assert!(!Path::new(&seed_work_path(&path, SP)).exists());

        // clone failure leaves no folder
        let nothing = join(&dir, "_incubator/nothing");
        let err = make_seed(
            &nothing,
            &[],
            Some(&join(&dir, "no-such-repo")),
            allow_any("mini", SP),
        )
        .await
        .unwrap_err();
        assert!(err.contains("git clone failed"), "{err}");
        assert!(!Path::new(&nothing).exists());
    }

    #[tokio::test]
    async fn make_seed_builds_aside_and_isolates_per_sprout_id() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_string_lossy().into_owned();

        // leftover work folder from earlier attempt is cleared
        let path = join(&dir, "_incubator/leftover");
        let work = seed_work_path(&path, SP);
        assert_eq!(work, join(&dir, &format!(".canopy-making/leftover.{SP}")));
        create_dir_all(join(&work, ".git")).unwrap();
        write(join(&work, "half.txt"), "half\n").unwrap();
        make_seed(
            &path,
            &kv(&[(".canopy/brief.md", "# L\n")]),
            None,
            MakeSeedOptions::new("mini", SP),
        )
        .await
        .unwrap();
        assert!(!Path::new(&work).exists());
        assert!(!Path::new(&join(&path, "half.txt")).exists());
        assert_eq!(
            log_lines(&path).await,
            vec!["canopy <canopy@mini>|seed: a new project from the incubator"]
        );

        // seed folder appears only once whole and settings are gone
        let up = upstream(
            &dir,
            "whole",
            &[
                ("README.md", "hi\n"),
                (".claude/settings.json", "{\"hooks\":{}}\n"),
            ],
            &[],
        )
        .await;
        let whole_path = join(&dir, "_incubator/whole");
        let watching = Arc::new(AtomicBool::new(true));
        let watch_flag = watching.clone();
        let watch_path = whole_path.clone();
        let watcher = tokio::spawn(async move {
            let mut seen = Vec::new();
            while watch_flag.load(Ordering::Relaxed) {
                if Path::new(&watch_path).exists() {
                    let state = if Path::new(&join(&watch_path, ".claude")).exists() {
                        "settings"
                    } else if Path::new(&join(&watch_path, ".canopy/brief.md")).exists() {
                        "whole"
                    } else {
                        "partial"
                    };
                    seen.push(state);
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            seen
        });
        make_seed(
            &whole_path,
            &kv(&[(".canopy/brief.md", "# W\n")]),
            Some(&up),
            allow_any("mini", SP),
        )
        .await
        .unwrap();
        watching.store(false, Ordering::Relaxed);
        let seen = watcher.await.unwrap();
        assert!(seen.iter().all(|s| *s == "whole"), "{seen:?}");
        assert!(!Path::new(&join(&whole_path, ".claude")).exists());
        assert!(Path::new(&join(&whole_path, ".canopy/brief.md")).exists());
        assert_eq!(
            log_lines(&whole_path).await[0],
            "canopy <canopy@mini>|seed: drop the cloned project's agent settings"
        );
        assert!(!Path::new(&seed_work_path(&whole_path, SP)).exists());

        // another sprout on the same slug leaves this one's work folder alone
        let shared = join(&dir, "_incubator/shared-slug");
        let other = "sp_00000000000a";
        assert_ne!(seed_work_path(&shared, other), seed_work_path(&shared, SP));
        let theirs = seed_work_path(&shared, other);
        create_dir_all(join(&theirs, ".git")).unwrap();
        write(join(&theirs, "cloning.txt"), "mid-clone\n").unwrap();
        make_seed(
            &shared,
            &kv(&[(".canopy/brief.md", "# S\n")]),
            None,
            MakeSeedOptions::new("mini", SP),
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(join(&theirs, "cloning.txt")).unwrap(),
            "mid-clone\n"
        );

        // bad sprout id refused before anything is made
        let bad_id = join(&dir, "_incubator/bad-id");
        assert!(
            make_seed(&bad_id, &[], None, MakeSeedOptions::new("mini", "../x"))
                .await
                .unwrap_err()
                .contains("not a sprout id")
        );
        assert!(!Path::new(&bad_id).exists());

        // refused after clone leaves neither seed nor work folder
        let up2 = upstream(&dir, "aside-link", &[("README.md", "hi\n")], &[]).await;
        let aside = join(&dir, "_incubator/aside-link");
        assert!(
            make_seed(
                &aside,
                &kv(&[("../escape.md", "# A\n")]),
                Some(&up2),
                allow_any("mini", SP),
            )
            .await
            .unwrap_err()
            .contains("not a path inside the seed")
        );
        assert!(!Path::new(&aside).exists());
        assert!(!Path::new(&seed_work_path(&aside, SP)).exists());
    }

    #[tokio::test]
    async fn strangers_clone_runs_no_hooks_no_fsmonitor_and_leaks_no_token() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_string_lossy().into_owned();

        // ignored .canopy + hooks
        let up = upstream(
            &dir,
            "hooked",
            &[("README.md", "hi\n"), (".gitignore", ".*\n")],
            &[],
        )
        .await;
        let path = join(&dir, "_incubator/hooked");
        make_seed(
            &path,
            &kv(&[(".canopy/brief.md", "# H\n")]),
            Some(&up),
            allow_any("mini", SP),
        )
        .await
        .unwrap();
        let marker = join(&dir, "hook-ran");
        let hooks = join(&path, ".git/hooks");
        create_dir_all(&hooks).unwrap();
        let pre = join(&hooks, "pre-commit");
        let post = join(&hooks, "post-commit");
        write(&pre, "#!/bin/sh\nexit 1\n").unwrap();
        write(&post, format!("#!/bin/sh\ntouch '{marker}'\n")).unwrap();
        std::fs::set_permissions(&pre, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&post, std::fs::Permissions::from_mode(0o755)).unwrap();
        write(join(&path, ".canopy/intent.md"), "want\n").unwrap();
        assert!(
            commit_seed(&path, &[".canopy/intent.md"], "clarify: H", "mini")
                .await
                .unwrap()
        );
        assert_eq!(log_lines(&path).await[0], "canopy <canopy@mini>|clarify: H");
        assert!(!Path::new(&marker).exists());
        let mut ls: Vec<String> = git(&path, &["ls-files", ".canopy"])
            .await
            .stdout
            .trim()
            .split('\n')
            .map(str::to_string)
            .collect();
        ls.sort();
        assert_eq!(ls, vec![".canopy/brief.md", ".canopy/intent.md"]);

        // fsmonitor
        let fsmon = join(&dir, "_incubator/fsmon");
        make_seed(
            &fsmon,
            &kv(&[(".canopy/brief.md", "# F\n")]),
            None,
            MakeSeedOptions::new("mini", SP),
        )
        .await
        .unwrap();
        let fs_marker = join(&dir, "fsmonitor-ran");
        let script = join(&dir, "fsmonitor.sh");
        write(&script, format!("#!/bin/sh\ntouch '{fs_marker}'\nexit 1\n")).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            git(&fsmon, &["config", "core.fsmonitor", &script])
                .await
                .code,
            0
        );
        let _ = git(&fsmon, &["status", "--porcelain"]).await;
        assert!(Path::new(&fs_marker).exists());
        std::fs::remove_file(&fs_marker).unwrap();
        write(join(&fsmon, ".canopy/intent.md"), "want\n").unwrap();
        assert!(
            commit_seed(&fsmon, &[".canopy/intent.md"], "clarify: F", "mini")
                .await
                .unwrap()
        );
        assert_eq!(
            log_lines(&fsmon).await[0],
            "canopy <canopy@mini>|clarify: F"
        );
        assert!(!Path::new(&fs_marker).exists());

        // clone failure names no token
        let refused = join(&dir, "_incubator/refused");
        let mut opts = allow_any("mini", SP);
        opts.clone_timeout_ms = Some(20_000);
        let err = make_seed(
            &refused,
            &[],
            Some("https://x:tok3n@127.0.0.1:1/r.git"),
            opts,
        )
        .await
        .unwrap_err();
        assert!(err.contains("git clone failed"), "{err}");
        assert!(!err.contains("tok3n"), "{err}");
        assert!(!Path::new(&refused).exists());

        // token in clone url never lands in seed's git config or anywhere under seeds at any point
        let up_priv = upstream(&dir, "private", &[("README.md", "hi\n")], &[]).await;
        let with_token = "https://x:tok3n@example.invalid/private.git";
        let seeds_dir = join(&dir, "_incubator");
        let priv_path = join(&seeds_dir, "private");
        assert!(!seed_work_path(&priv_path, SP).starts_with(&format!("{seeds_dir}/")));

        fn holding(at: &str) -> Vec<String> {
            let mut out = Vec::new();
            let Ok(entries) = std::fs::read_dir(at) else {
                return out;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let full = join(at, &name);
                let Ok(ft) = entry.file_type() else { continue };
                if ft.is_dir() {
                    if name != "objects" {
                        out.extend(holding(&full));
                    }
                } else if ft.is_file()
                    && std::fs::read_to_string(&full)
                        .map(|s| s.contains("tok3n"))
                        .unwrap_or(false)
                {
                    out.push(full);
                }
            }
            out
        }

        let watching = Arc::new(AtomicBool::new(true));
        let watch_flag = watching.clone();
        let watch_dir = seeds_dir.clone();
        let watcher = tokio::spawn(async move {
            let mut seen = HashSet::new();
            while watch_flag.load(Ordering::Relaxed) {
                for f in holding(&watch_dir) {
                    seen.insert(f);
                }
                tokio::task::yield_now().await;
            }
            seen
        });
        let mut opts = allow_any("mini", SP);
        opts.clone_env = vec![
            ("GIT_CONFIG_COUNT".into(), "1".into()),
            (
                "GIT_CONFIG_KEY_0".into(),
                format!("url.{up_priv}.insteadOf"),
            ),
            ("GIT_CONFIG_VALUE_0".into(), with_token.into()),
        ];
        make_seed(&priv_path, &[], Some(with_token), opts)
            .await
            .unwrap();
        watching.store(false, Ordering::Relaxed);
        let seen = watcher.await.unwrap();
        assert!(seen.is_empty(), "{seen:?}");
        assert!(holding(&seeds_dir).is_empty());
        assert_eq!(
            git(&priv_path, &["remote", "get-url", "upstream"])
                .await
                .stdout
                .trim(),
            "https://example.invalid/private.git"
        );
        assert!(
            !std::fs::read_to_string(join(&priv_path, ".git/config"))
                .unwrap()
                .contains("tok3n")
        );
    }

    #[tokio::test]
    async fn commit_seed_stages_only_named_files_and_skips_unchanged() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_string_lossy().into_owned();
        let path = join(&dir, "_incubator/idea");
        make_seed(
            &path,
            &kv(&[(".canopy/brief.md", "# Idea\n")]),
            None,
            MakeSeedOptions::new("mini", SP),
        )
        .await
        .unwrap();
        write(join(&path, ".canopy/intent.md"), "want\n").unwrap();
        write(join(&path, "stray.txt"), "not mine\n").unwrap();
        assert!(
            commit_seed(
                &path,
                &[".canopy/intent.md", ".canopy/missing.md"],
                "clarify: Idea",
                "mini",
            )
            .await
            .unwrap()
        );
        assert_eq!(
            log_lines(&path).await[0],
            "canopy <canopy@mini>|clarify: Idea"
        );
        assert!(
            git(&path, &["status", "--porcelain"])
                .await
                .stdout
                .contains("?? stray.txt")
        );
        assert!(
            !commit_seed(&path, &[".canopy/intent.md"], "again", "mini")
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn remove_seed_takes_file_or_symlink_without_touching_target() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_string_lossy().into_owned();
        let path = join(&dir, "_incubator/remove");
        make_seed(
            &path,
            &kv(&[(".canopy/brief.md", "# R\n")]),
            None,
            MakeSeedOptions::new("mini", SP),
        )
        .await
        .unwrap();
        let seed_path = Path::new(&path);
        write_seed(seed_path, ".canopy/questions.json", "[]").unwrap();
        remove_seed(seed_path, ".canopy/questions.json").unwrap();
        assert!(!Path::new(&join(&path, ".canopy/questions.json")).exists());
        remove_seed(seed_path, ".canopy/questions.json").unwrap();
        remove_seed(seed_path, "nowhere/questions.json").unwrap();

        let outside = join(&dir, "remove-target.json");
        write(&outside, "theirs\n").unwrap();
        symlink(&outside, join(&path, ".canopy/questions.json")).unwrap();
        remove_seed(seed_path, ".canopy/questions.json").unwrap();
        assert!(std::fs::symlink_metadata(join(&path, ".canopy/questions.json")).is_err());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "theirs\n");
        assert!(
            remove_seed(seed_path, "../escape.json")
                .unwrap_err()
                .contains("not a path inside the seed")
        );
    }

    #[tokio::test]
    async fn seed_ops_commit_waits_for_seeds_to_go_quiet() {
        let _lock = SEED_TEST_LOCK.lock().await;
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                set_seed_busy(None);
                set_seed_roots(&[]);
            }
        }
        let _guard = Guard;

        let tmp = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(tmp.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let seeds = join(&dir, "_incubator");
        let path = join(&seeds, "quietly");
        make_seed(
            &path,
            &kv(&[(".canopy/brief.md", "# Q\n")]),
            None,
            MakeSeedOptions::new("mini", SP),
        )
        .await
        .unwrap();
        write(join(&path, ".canopy/intent.md"), "want\n").unwrap();

        let busy = Arc::new(AtomicBool::new(true));
        let busy_hook = busy.clone();
        set_seed_roots(std::slice::from_ref(&seeds));
        set_seed_busy(Some(Arc::new(move |_| busy_hook.load(Ordering::SeqCst))));

        let over = Arc::new(AtomicBool::new(false));
        let over_flag = over.clone();
        let committed = Arc::new(AtomicBool::new(false));
        let committed_flag = committed.clone();
        let path_for_task = path.clone();
        let task = tokio::spawn(async move {
            let ops = seed_ops(
                "mini",
                Some(Arc::new(move |_| {
                    committed_flag.store(true, Ordering::SeqCst);
                })),
            );
            let res = ops
                .commit(&path_for_task, &[".canopy/intent.md"], "clarify: Q")
                .await;
            over_flag.store(true, Ordering::SeqCst);
            res
        });

        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(!over.load(Ordering::SeqCst));
        busy.store(false, Ordering::SeqCst);
        let head = task.await.unwrap().unwrap();
        assert_eq!(head.len(), 40);
        assert!(committed.load(Ordering::SeqCst));
        assert_eq!(log_lines(&path).await[0], "canopy <canopy@mini>|clarify: Q");
    }

    #[test]
    fn write_seed_creates_parents_overwrites_and_refuses_links_and_escapes() {
        let temp = seed();
        write_seed(temp.path(), "sub/dir/note.md", "hello\n").unwrap();
        assert_eq!(
            read_seed(temp.path(), "sub/dir/note.md").unwrap(),
            Some("hello\n".into())
        );
        write_seed(temp.path(), "sub/dir/note.md", "hi\n").unwrap();
        assert_eq!(
            read_seed(temp.path(), "sub/dir/note.md").unwrap(),
            Some("hi\n".into())
        );

        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("secret");
        write(&target, "keep\n").unwrap();
        symlink(&target, temp.path().join("link.md")).unwrap();
        assert!(
            write_seed(temp.path(), "link.md", "boom")
                .unwrap_err()
                .contains("symlink")
        );
        hard_link(&target, temp.path().join("hard.md")).unwrap();
        assert!(
            write_seed(temp.path(), "hard.md", "boom")
                .unwrap_err()
                .contains("hard link")
        );
        assert!(
            write_seed(temp.path(), "../escape", "boom")
                .unwrap_err()
                .contains("not a path inside the seed")
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep\n");
    }
}
