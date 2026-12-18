//! The file watcher per local source (`startWatcher`, `scheduleRefresh`,
//! `scheduleRescan` and `syncRepoHealthSoon` in the Bun server's
//! src/server/index.ts, last at 841a667b). A change under a source reads
//! the status of the repo it falls in once its burst of events has been
//! quiet for 400 ms, so a save shows on the board at once. The 30-second
//! rescan in `app.rs` stays as the net under it.
//!
//! What a changed path asks for (`route`), as the Bun server decided it:
//! - nothing when any part of it is on the ignore list (`DEFAULT_IGNORE`
//!   and the config's `ignore`, as the scan reads them), or when it is
//!   inside a `.git` and the part after `.git` is none of
//!   `WATCH_GIT_HINTS` (HEAD, index, ORIG_HEAD, refs, worktrees), so
//!   objects and logs move no card;
//! - else a status read of the deepest repo of the source that holds it
//!   (`runs::read_status`, the port of `refreshHeld`: a busy seed keeps its
//!   last status and is asked again a second later, and only the status
//!   and the error go onto the card), and a sync of the repos' health
//!   checks a second later when the path is the repo's
//!   `.canopy/health.json` or its `.canopy` folder;
//! - a `.git` outside every repo on the board (a clone or an init) asks
//!   for a rescan of the source, once for each folder it appears in: a
//!   repo deeper than the scan's `maxDepth` would otherwise ask again on
//!   every write.
//!
//! A read that finds the checkout gone from disk reports `canopy:gone`
//! healing and rescans its source, as `healGone` did.
//!
//! How a source is watched (`Strategy`):
//! - macOS: one recursive FSEvents stream on the source's folder. The
//!   kernel reports every path below it at no cost per folder, and the
//!   filter above drops what is ignored.
//! - Linux: inotify watches one folder at a time, and a recursive watch
//!   would put one in every folder under the source, `node_modules` and
//!   `target` included, against the limit of the mini's and De Soto's
//!   containers (524288 watches, on a bind mount of ~/dev). So canopy
//!   walks the source itself and watches each folder on its own, skipping
//!   the ignored ones and, inside a `.git`, every folder but `refs` and
//!   `worktrees` (the `.git` folder's own watch sees HEAD, index and
//!   ORIG_HEAD). A folder that appears later is walked and watched the
//!   same way, and what that walk finds is routed as if it had changed,
//!   since a `git init` writes its `.git` before the new folder's watch is
//!   in. Each folder is listed a second time once its watch is in
//!   (`watch_walked`), so what was made in it between its first listing
//!   and its watch is found too, and a `refs` made in that gap is watched.
//!
//! Both strategies are compiled on every OS and chosen at run time, so the
//! tests run the per-folder one on macOS as well. Events are asked for as
//! creates, removes and modifies only: on inotify, opens and closes would
//! include canopy's own `git status` reads, and each read would ask for
//! the next.
//!
//! The watchers start once the port is bound (`start`, from `serve`) and
//! then follow the sources each scan finds (`sync`, from `scan_locked`): a
//! new local source is watched, and a removed one's watcher, rescan and
//! probed folders go. The worktrees folder, which this port does not make,
//! is watched once a scan finds it. A remote source has no watcher.
//!
//! `canopy:watch:<source>` (`selfcheck.rs`) reads `probe`: ok while the
//! watcher starts or runs; down with the watcher's own words when it could
//! not start or stopped (an error from the watcher, the folder gone, or
//! out of watches), probed at once; off on a server that never started
//! its watchers. Its heal, `restart`, closes the watcher and starts it
//! again.

use canopy_core::health::ProbeResult;
use canopy_core::repohealth::HEALTH_FILE;
use canopy_core::scan::repo_rel;
use canopy_core::types::{SourcePlace, SourceState};
use notify::event::{EventKind, ModifyKind};
use notify::{Config, Event, EventKindMask, PathOp, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::JoinHandle;

use crate::app::AppState;
use crate::tree::{ScanSelection, TREES_SOURCE};

/// the parts of a `.git` whose change can move a card (`WATCH_GIT_HINTS`)
pub(crate) const WATCH_GIT_HINTS: &[&str] = &["HEAD", "index", "ORIG_HEAD", "refs", "worktrees"];
/// the hints that are folders, which the per-folder walk watches in a `.git`
const GIT_FOLDER_HINTS: &[&str] = &["refs", "worktrees"];
/// how long a repo's events stay quiet before its status is read
pub(crate) const REFRESH_WAIT: Duration = Duration::from_millis(400);
/// how long a new `.git` waits before its source is rescanned
const RESCAN_WAIT: Duration = Duration::from_secs(1);
/// how long a saved health file waits before the repos' checks sync
const HEALTH_WAIT: Duration = Duration::from_secs(1);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// the folder the health file sits in (`HEALTH_DIR`): its removal takes
/// the file too
fn health_dir() -> &'static str {
    HEALTH_FILE.split('/').next().unwrap_or(HEALTH_FILE)
}

/// How a source is watched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Strategy {
    /// one recursive watch on the source's folder: FSEvents on macOS
    Recursive,
    /// a watch per folder from canopy's own walk: inotify on Linux
    PerFolder,
}

impl Strategy {
    fn here() -> Strategy {
        if cfg!(target_os = "linux") {
            Strategy::PerFolder
        } else {
            Strategy::Recursive
        }
    }
}

/// What one changed path asks for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Route {
    /// an ignored folder, or a part of a `.git` no card follows, or a path
    /// outside every repo
    Nothing,
    /// read this repo's status again; `health` when the path is its health
    /// file or that file's folder
    Refresh { repo: String, health: bool },
    /// a `.git` outside every repo, in this folder under the source
    NewGit(String),
}

/// A path no card follows, read before the board: an ignored part, or a
/// part of a `.git` that is none of the hints.
fn quiet(parts: &[&str], ignore: &[String]) -> bool {
    if parts.iter().any(|p| ignore.iter().any(|i| i == p)) {
        return true;
    }
    match parts.iter().position(|p| *p == ".git") {
        Some(i) => !WATCH_GIT_HINTS.contains(parts.get(i + 1).unwrap_or(&"")),
        None => false,
    }
}

/// The Bun watcher's callback for one path. `rel` is the path under the
/// source ("" for its folder); `repos` are the source's repos as (id,
/// folder under the source), "." for a repo at the source's own folder.
pub(crate) fn route(rel: &str, ignore: &[String], repos: &[(String, String)]) -> Route {
    let parts: Vec<&str> = rel.split('/').collect();
    if quiet(&parts, ignore) {
        return Route::Nothing;
    }
    // the deepest repo whose folder holds the path; the source's own
    // folder counts as no depth, so a repo inside it wins
    let depth = |r: &str| if r == "." { 0 } else { r.len() };
    let mut best: Option<&(String, String)> = None;
    for repo in repos {
        let r = repo.1.as_str();
        let holds = r == "." || rel == r || rel.starts_with(&format!("{r}/"));
        if holds && best.is_none_or(|b| depth(r) > depth(&b.1)) {
            best = Some(repo);
        }
    }
    let Some((id, r)) = best else {
        return match parts.iter().position(|p| *p == ".git") {
            Some(i) => Route::NewGit(parts[..i].join("/")),
            None => Route::Nothing,
        };
    };
    let inner = if r == "." {
        rel
    } else {
        rel.get(r.len() + 1..).unwrap_or("")
    };
    Route::Refresh {
        repo: id.clone(),
        health: inner == HEALTH_FILE || inner == health_dir(),
    }
}

/// Where a folder sits, as the per-folder walk sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// a working tree's folder: every folder below it is watched but the
    /// ignored ones
    Tree,
    /// a `.git` folder: of its folders, only `refs` and `worktrees`
    Git,
    /// inside a `.git`'s `refs` or `worktrees`: every folder below
    Refs,
}

/// The place of a folder from its path under the source, or None for a
/// folder the per-folder strategy does not watch.
pub(crate) fn place_of(rel: &str, ignore: &[String]) -> Option<Place> {
    let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
    if parts.iter().any(|p| ignore.iter().any(|i| i == p)) {
        return None;
    }
    match parts.iter().position(|p| *p == ".git") {
        None => Some(Place::Tree),
        Some(i) => match parts.get(i + 1) {
            None => Some(Place::Git),
            Some(inner) if GIT_FOLDER_HINTS.contains(inner) => Some(Place::Refs),
            Some(_) => None,
        },
    }
}

/// The folders the per-folder strategy watches from `start` down, each with
/// its place, `start` first; with `seen`, every entry the walk listed. A
/// folder that will not list is left out, and so is a folder in `known`
/// with all below it, unless it is `start`. Symlinks are not followed.
pub(crate) fn folders(
    start: &Path,
    place: Place,
    ignore: &[String],
    known: &HashSet<PathBuf>,
    dirs: &mut Vec<(PathBuf, Place)>,
    mut seen: Option<&mut Vec<PathBuf>>,
) {
    let mut stack = vec![(start.to_path_buf(), place)];
    while let Some((dir, place)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        dirs.push((dir, place));
        for entry in entries.flatten() {
            let path = entry.path();
            if let Some(seen) = seen.as_deref_mut() {
                seen.push(path.clone());
            }
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if ignore.iter().any(|i| *i == name) {
                continue;
            }
            let next = match (place, name.as_ref()) {
                (Place::Tree, ".git") => Place::Git,
                (Place::Tree, _) => Place::Tree,
                (Place::Git, n) if GIT_FOLDER_HINTS.contains(&n) => Place::Refs,
                (Place::Git, _) => continue,
                (Place::Refs, _) => Place::Refs,
            };
            if known.contains(&path) {
                continue;
            }
            stack.push((path, next));
        }
    }
}

/// A watch on every folder under the `starts`, as `folders` walks them,
/// with nothing lost between a folder's listing and its watch. A watch
/// reports only what happens once it is in, and a `git init` writes `HEAD`
/// and makes `refs` while the walk that listed its empty `.git` is still on
/// its way to a watch. So each folder is listed once more after its watch
/// is in: what was made before the watch is found by that listing, and
/// what is made after it is the watch's to report. The passes end with one
/// that finds no folder without a watch, and a folder is listed twice.
/// `held` are the folders watched before the call, `watch` puts one pass's
/// watches in, and `found` takes each entry the walks listed, once.
fn watch_walked(
    starts: Vec<(PathBuf, Place)>,
    ignore: &[String],
    mut held: HashSet<PathBuf>,
    mut found: Option<&mut Vec<PathBuf>>,
    mut watch: impl FnMut(Vec<PathBuf>) -> Result<(), notify::Error>,
) -> Result<(), notify::Error> {
    let mut listed: HashSet<PathBuf> = HashSet::new();
    let mut next = starts;
    while !next.is_empty() {
        let (mut dirs, mut seen) = (vec![], vec![]);
        for (dir, place) in &next {
            let seen = found.is_some().then_some(&mut seen);
            folders(dir, *place, ignore, &held, &mut dirs, seen);
        }
        if let Some(found) = found.as_deref_mut() {
            found.extend(seen.into_iter().filter(|p| listed.insert(p.clone())));
        }
        dirs.retain(|(dir, _)| held.insert(dir.clone()));
        if !dirs.is_empty() {
            watch(dirs.iter().map(|(dir, _)| dir.clone()).collect())?;
        }
        next = dirs;
    }
    Ok(())
}

/// a watch that failed for one folder only: it went, or it is shut
fn skippable(e: &notify::Error) -> bool {
    use std::io::ErrorKind as Io;
    match &e.kind {
        notify::ErrorKind::PathNotFound => true,
        notify::ErrorKind::Io(io) => matches!(
            io.kind(),
            Io::NotFound | Io::PermissionDenied | Io::NotADirectory
        ),
        _ => false,
    }
}

/// A watch on each folder, one batch; a folder gone or shut between the
/// walk and its watch is skipped.
fn add_watches(w: &mut RecommendedWatcher, dirs: Vec<PathBuf>) -> Result<(), notify::Error> {
    let mut ops: Vec<PathOp> = dirs.into_iter().map(PathOp::watch_non_recursive).collect();
    while !ops.is_empty() {
        match w.update_paths(ops) {
            Ok(()) => return Ok(()),
            Err(e) if skippable(&e.source) => ops = e.remaining,
            Err(e) => return Err(e.source),
        }
    }
    Ok(())
}

/// A watcher's error in words for the check.
fn words(e: &notify::Error) -> String {
    match &e.kind {
        notify::ErrorKind::MaxFilesWatch => {
            "the system's limit on file watches is reached (fs.inotify.max_user_watches on Linux)"
                .into()
        }
        notify::ErrorKind::Io(io) => io.to_string(),
        _ => e.to_string(),
    }
}

/// a changed path under the source's folder, "" for the folder itself
fn rel_of(root: &str, path: &Path) -> Option<String> {
    let rest = path.strip_prefix(root).ok()?;
    Some(rest.to_string_lossy().into_owned())
}

enum Msg {
    Event {
        source: String,
        epoch: u64,
        event: notify::Result<Event>,
    },
    /// what a walk of a folder that appeared found in it, routed as changed
    Found {
        source: String,
        epoch: u64,
        paths: Vec<PathBuf>,
    },
    /// the walk of a folder that appeared could not watch it
    Lost {
        source: String,
        epoch: u64,
        why: String,
    },
}

enum Watch {
    Starting,
    Running(Arc<Mutex<RecommendedWatcher>>),
    /// the worktrees folder, not made yet: nothing under it to watch
    Unmade,
    /// why it could not start or stopped, in the check's words
    Down(String),
}

struct Source {
    label: String,
    path: String,
    /// this watcher's start; events and starts of an older one are dropped
    epoch: u64,
    strategy: Strategy,
    watch: Watch,
    /// `.git` folders already rescanned for (`rt.probed`)
    probed: HashSet<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Timer {
    Refresh,
    Rescan,
    Health,
}

#[derive(Default)]
struct Inner {
    sources: HashMap<String, Source>,
    ignore: Vec<String>,
    /// a pending wait by kind and key, and the stamp that tells it from a
    /// later one under the same key
    timers: HashMap<(Timer, String), (u64, JoinHandle<()>)>,
    stamp: u64,
    stopped: bool,
    #[cfg(test)]
    strategy: Option<Strategy>,
}

impl Inner {
    fn next(&mut self) -> u64 {
        self.stamp += 1;
        self.stamp
    }

    fn strategy(&self) -> Strategy {
        #[cfg(test)]
        if let Some(s) = self.strategy {
            return s;
        }
        Strategy::here()
    }
}

struct Live {
    app: Weak<AppState>,
    tx: UnboundedSender<Msg>,
}

/// The watchers of a server's local sources.
#[derive(Default)]
pub struct Watchers {
    inner: Mutex<Inner>,
    /// the app and the events' channel, once `start` ran after the bind
    live: OnceLock<Live>,
}

enum Opened {
    Running(RecommendedWatcher),
    Unmade,
}

/// A watcher on one source's folder, or why it could not start.
fn open(
    id: &str,
    path: &str,
    epoch: u64,
    strategy: Strategy,
    ignore: &[String],
    tx: UnboundedSender<Msg>,
) -> Result<Opened, String> {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        // this port does not make the trees folder (tree.rs); until a kept
        // tree does, nothing is under it
        Err(e) if id == TREES_SOURCE && e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Opened::Unmade);
        }
        Err(e) => return Err(format!("{path}: {e}")),
    };
    if !meta.is_dir() {
        return Err(format!("not a folder: {path}"));
    }
    let source = id.to_string();
    let handler = move |event: notify::Result<Event>| {
        let _ = tx.send(Msg::Event {
            source: source.clone(),
            epoch,
            event,
        });
    };
    let config = Config::default().with_event_kinds(EventKindMask::CORE);
    let mut w = RecommendedWatcher::new(handler, config).map_err(|e| words(&e))?;
    let root = Path::new(path);
    match strategy {
        Strategy::Recursive => w
            .watch(root, RecursiveMode::Recursive)
            .map_err(|e| words(&e))?,
        Strategy::PerFolder => {
            w.watch(root, RecursiveMode::NonRecursive)
                .map_err(|e| words(&e))?;
            watch_walked(
                vec![(root.to_path_buf(), Place::Tree)],
                ignore,
                HashSet::from([root.to_path_buf()]),
                None,
                |dirs| add_watches(&mut w, dirs),
            )
            .map_err(|e| words(&e))?;
        }
    }
    Ok(Opened::Running(w))
}

/// `canopy:watch:<source>` probed now, for a watcher that went down
fn probe_check(s: &AppState, id: &str) {
    let Some(h) = s.health.get() else {
        return;
    };
    let (hub, check) = (h.hub.clone(), format!("canopy:watch:{id}"));
    if let Ok(rt) = tokio::runtime::Handle::try_current() {
        rt.spawn(async move { hub.probe_now(&check).await });
    }
}

impl Watchers {
    /// The watchers in step with a tree just built: its local sources, and
    /// the ignore list its scan read. Nothing before `start`.
    pub(crate) fn sync(&self, sources: &[SourceState], ignore: Vec<String>) {
        let Some(live) = self.live.get() else {
            return;
        };
        let mut starts = vec![];
        let mut gone = vec![];
        {
            let mut inner = lock(&self.inner);
            if inner.stopped {
                return;
            }
            let strategy = inner.strategy();
            // a per-folder walk skipped what the old list ignored
            let walk_again = strategy == Strategy::PerFolder && inner.ignore != ignore;
            inner.ignore = ignore;
            let local: Vec<(&str, &str, &str)> = sources
                .iter()
                .filter_map(|s| match &s.source.place {
                    SourcePlace::Local { path } => {
                        Some((s.source.id.as_str(), s.source.label.as_str(), path.as_str()))
                    }
                    _ => None,
                })
                .collect();
            let held: Vec<String> = inner.sources.keys().cloned().collect();
            for id in held {
                if local.iter().any(|(x, _, _)| *x == id) {
                    continue;
                }
                if let Some(old) = inner.sources.remove(&id) {
                    gone.push(old.watch);
                }
                if let Some((_, t)) = inner.timers.remove(&(Timer::Rescan, id)) {
                    t.abort();
                }
            }
            for (id, label, path) in local {
                let again = match inner.sources.get(id) {
                    None => true,
                    Some(s) => {
                        s.path != path
                            || (matches!(s.watch, Watch::Unmade) && Path::new(path).is_dir())
                            || (walk_again && matches!(s.watch, Watch::Running(_)))
                    }
                };
                if !again {
                    if let Some(s) = inner.sources.get_mut(id) {
                        s.label = label.into();
                    }
                    continue;
                }
                let epoch = inner.next();
                let fresh = Source {
                    label: label.into(),
                    path: path.into(),
                    epoch,
                    strategy,
                    watch: Watch::Starting,
                    probed: HashSet::new(),
                };
                if let Some(mut old) = inner.sources.insert(id.into(), fresh) {
                    if old.path == path
                        && let Some(s) = inner.sources.get_mut(id)
                    {
                        s.probed = std::mem::take(&mut old.probed);
                    }
                    gone.push(old.watch);
                }
                starts.push((id.to_string(), path.to_string(), epoch));
            }
        }
        // a watcher closes outside the lock
        drop(gone);
        for (id, path, epoch) in starts {
            self.spawn_open(live, id, path, epoch);
        }
    }

    fn spawn_open(&self, live: &Live, id: String, path: String, epoch: u64) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (ignore, strategy) = {
            let inner = lock(&self.inner);
            let strategy = inner
                .sources
                .get(&id)
                .map_or(inner.strategy(), |s| s.strategy);
            (inner.ignore.clone(), strategy)
        };
        let (app, tx) = (live.app.clone(), live.tx.clone());
        rt.spawn(async move {
            let at = id.clone();
            let made =
                tokio::task::spawn_blocking(move || open(&at, &path, epoch, strategy, &ignore, tx))
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()));
            if let Some(s) = app.upgrade() {
                s.watchers.opened(&s, &id, epoch, made);
            }
        });
    }

    /// a start's outcome onto its source, unless a later start or the
    /// source's removal came meanwhile
    fn opened(&self, s: &AppState, id: &str, epoch: u64, made: Result<Opened, String>) {
        let mut stale = None;
        let down = {
            let mut inner = lock(&self.inner);
            let stopped = inner.stopped;
            match inner.sources.get_mut(id) {
                Some(src) if src.epoch == epoch && !stopped => match made {
                    Ok(Opened::Running(w)) => {
                        src.watch = Watch::Running(Arc::new(Mutex::new(w)));
                        false
                    }
                    Ok(Opened::Unmade) => {
                        src.watch = Watch::Unmade;
                        false
                    }
                    Err(why) => {
                        eprintln!("canopy: watcher unavailable for {}: {why}", src.label);
                        src.watch = Watch::Down(format!("it could not start: {why}"));
                        true
                    }
                },
                _ => {
                    stale = made.ok();
                    false
                }
            }
        };
        drop(stale);
        if down {
            probe_check(s, id);
        }
    }

    /// A running watcher that failed goes, and says so on its check at once.
    fn stopped(&self, s: &AppState, id: &str, epoch: u64, why: &str) {
        let old = {
            let mut inner = lock(&self.inner);
            let Some(src) = inner.sources.get_mut(id) else {
                return;
            };
            if src.epoch != epoch || !matches!(src.watch, Watch::Starting | Watch::Running(_)) {
                return;
            }
            eprintln!("canopy: watcher for {} stopped: {why}", src.label);
            std::mem::replace(&mut src.watch, Watch::Down(format!("it stopped: {why}")))
        };
        drop(old);
        probe_check(s, id);
    }

    /// What `canopy:watch:<id>` reads.
    pub(crate) fn probe(&self, id: &str) -> ProbeResult {
        if self.live.get().is_none() {
            return ProbeResult::Off {
                why: Some("this server has not started its watchers".into()),
            };
        }
        match lock(&self.inner).sources.get(id).map(|s| &s.watch) {
            None => ProbeResult::Down {
                why: "not watching".into(),
                detail: None,
            },
            Some(Watch::Down(why)) => ProbeResult::Down {
                why: why.clone(),
                detail: None,
            },
            Some(Watch::Starting | Watch::Running(_) | Watch::Unmade) => {
                ProbeResult::Ok { detail: None }
            }
        }
    }

    /// The check's heal: the source's watcher closed and started again. Ok
    /// once the start is over either way; the probe after the heal says how
    /// it went.
    pub(crate) async fn restart(&self, id: &str) -> Result<(), String> {
        let live = self
            .live
            .get()
            .ok_or("this server has not started its watchers")?;
        let (path, epoch, strategy, ignore, old) = {
            let mut inner = lock(&self.inner);
            if inner.stopped {
                return Err("the watchers are stopped".into());
            }
            let epoch = inner.next();
            let (strategy, ignore) = (inner.strategy(), inner.ignore.clone());
            let src = inner
                .sources
                .get_mut(id)
                .ok_or_else(|| format!("no local source {id}"))?;
            src.epoch = epoch;
            src.strategy = strategy;
            let old = std::mem::replace(&mut src.watch, Watch::Starting);
            (src.path.clone(), epoch, strategy, ignore, old)
        };
        drop(old);
        let (at, tx) = (id.to_string(), live.tx.clone());
        let made =
            tokio::task::spawn_blocking(move || open(&at, &path, epoch, strategy, &ignore, tx))
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
        let app = live.app.upgrade().ok_or("the server is gone")?;
        self.opened(&app, id, epoch, made);
        Ok(())
    }

    /// Every watcher closed and every wait dropped, as the server stops.
    pub(crate) fn stop(&self) {
        let (watches, timers) = {
            let mut inner = lock(&self.inner);
            inner.stopped = true;
            let watches: Vec<Watch> = inner.sources.drain().map(|(_, s)| s.watch).collect();
            let timers: Vec<JoinHandle<()>> = inner.timers.drain().map(|(_, (_, t))| t).collect();
            (watches, timers)
        };
        for t in timers {
            t.abort();
        }
        drop(watches);
    }

    /// the folder and strategy of the watcher that sent an event, while it
    /// is the source's current one
    fn current(&self, id: &str, epoch: u64) -> Option<(String, Strategy)> {
        let inner = lock(&self.inner);
        let src = inner.sources.get(id)?;
        (src.epoch == epoch && matches!(src.watch, Watch::Starting | Watch::Running(_)))
            .then(|| (src.path.clone(), src.strategy))
    }

    fn ignore(&self) -> Vec<String> {
        lock(&self.inner).ignore.clone()
    }

    /// true the first time a `.git` appears in this folder of the source
    fn first_probe(&self, id: &str, owner: String) -> bool {
        lock(&self.inner)
            .sources
            .get_mut(id)
            .is_some_and(|s| s.probed.insert(owner))
    }

    /// One wait under a key: a later call before it ends takes its place,
    /// as `clearTimeout` and `setTimeout` did. A wait that has ended runs
    /// its work to the end. It needs no watcher: a peer pass asks too.
    fn schedule<F, Fut>(&self, s: &Arc<AppState>, timer: Timer, key: &str, wait: Duration, work: F)
    where
        F: FnOnce(Arc<AppState>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut inner = lock(&self.inner);
        if inner.stopped {
            return;
        }
        let stamp = inner.next();
        let slot = (timer, key.to_string());
        let (app, mine) = (Arc::downgrade(s), slot.clone());
        let task = rt.spawn(async move {
            tokio::time::sleep(wait).await;
            let Some(s) = app.upgrade() else {
                return;
            };
            if s.watchers.due(&mine, stamp) {
                work(s).await;
            }
        });
        if let Some((_, old)) = inner.timers.insert(slot, (stamp, task)) {
            old.abort();
        }
    }

    /// the wait under this slot is this one: it is taken off and runs
    fn due(&self, slot: &(Timer, String), stamp: u64) -> bool {
        let mut inner = lock(&self.inner);
        if inner.timers.get(slot).is_some_and(|(s, _)| *s == stamp) {
            inner.timers.remove(slot);
            return true;
        }
        false
    }

    /// `scheduleRefresh`: one repo's status read once 400 ms pass with no
    /// other ask for it, from a file event or a peer pass that moved a
    /// branch here (`peers.rs`)
    pub(crate) fn refresh_soon(&self, s: &Arc<AppState>, repo: &str) {
        let id = repo.to_string();
        self.schedule(s, Timer::Refresh, repo, REFRESH_WAIT, move |s| async move {
            crate::runs::read_status(&s, &id, false).await;
            heal_if_gone(&s, &id).await;
        });
    }

    /// `scheduleRescan`: the source scanned again a second after its last ask
    fn rescan_soon(&self, s: &Arc<AppState>, source: &str) {
        let id = source.to_string();
        self.schedule(s, Timer::Rescan, source, RESCAN_WAIT, move |s| async move {
            if let Err(e) = s.scan(ScanSelection::One(&id)).await {
                eprintln!("canopy: rescan of {id} failed: {e}");
            }
        });
    }

    /// `syncRepoHealthSoon`: the repos' checks follow a saved health file
    fn health_soon(&self, s: &Arc<AppState>) {
        self.schedule(s, Timer::Health, "", HEALTH_WAIT, |s| async move {
            if let Some(h) = s.health.get() {
                h.repos.sync().await;
            }
        });
    }

    /// The per-folder watcher takes folders that appeared, walked as at its
    /// start; what the walk finds comes back as changed.
    fn walk_new(&self, id: &str, epoch: u64, new: Vec<(PathBuf, Place)>) {
        let Some(live) = self.live.get() else {
            return;
        };
        let (watcher, ignore) = {
            let inner = lock(&self.inner);
            let Some(src) = inner.sources.get(id).filter(|s| s.epoch == epoch) else {
                return;
            };
            let Watch::Running(w) = &src.watch else {
                return;
            };
            (w.clone(), inner.ignore.clone())
        };
        let (tx, source) = (live.tx.clone(), id.to_string());
        tokio::task::spawn_blocking(move || {
            let mut seen = vec![];
            let added = watch_walked(new, &ignore, HashSet::new(), Some(&mut seen), |dirs| {
                add_watches(&mut lock(&watcher), dirs)
            });
            let _ = tx.send(Msg::Found {
                source: source.clone(),
                epoch,
                paths: seen,
            });
            if let Err(e) = added {
                let _ = tx.send(Msg::Lost {
                    source,
                    epoch,
                    why: words(&e),
                });
            }
        });
    }
}

/// `healGone`: a read that finds its checkout gone from disk rescans the
/// source, which drops the card and finds the folder wherever it went.
async fn heal_if_gone(s: &Arc<AppState>, id: &str) {
    let (source, label) = {
        let board = s.result.read().await;
        let Some(repo) = board.repos.iter().find(|r| r.id == id) else {
            return;
        };
        if !crate::selfcheck::gone_repo(repo) {
            return;
        }
        let Some(src) = board.sources.iter().find(|x| x.source.id == repo.source) else {
            return;
        };
        (repo.source.clone(), src.source.label.clone())
    };
    if let Some(h) = s.health.get() {
        h.hub.report(
            crate::selfcheck::GONE_CHECK,
            ProbeResult::Healing {
                why: format!("{id} is gone from disk, rescanning {label}"),
            },
        );
    }
    s.watchers.rescan_soon(s, &source);
}

/// The changed paths of one source, each routed against its repos.
async fn route_paths(s: &Arc<AppState>, source: &str, root: &str, paths: &[PathBuf]) {
    let ignore = s.watchers.ignore();
    let rels: Vec<String> = paths
        .iter()
        .filter_map(|p| rel_of(root, p))
        .filter(|rel| !quiet(&rel.split('/').collect::<Vec<_>>(), &ignore))
        .collect();
    if rels.is_empty() {
        return;
    }
    let repos: Vec<(String, String)> = s
        .result
        .read()
        .await
        .repos
        .iter()
        .filter(|r| r.source == source)
        .map(|r| (r.id.clone(), repo_rel(&r.id, &r.source)))
        .collect();
    for rel in rels {
        match route(&rel, &ignore, &repos) {
            Route::Nothing => {}
            Route::Refresh { repo, health } => {
                s.watchers.refresh_soon(s, &repo);
                if health {
                    s.watchers.health_soon(s);
                }
            }
            Route::NewGit(owner) => {
                // a rescan that finds the repo makes later events match it
                if s.watchers.first_probe(source, owner) {
                    s.watchers.rescan_soon(s, source);
                }
            }
        }
    }
}

async fn on_event(s: &Arc<AppState>, source: &str, epoch: u64, event: Event) {
    let Some((root, strategy)) = s.watchers.current(source, epoch) else {
        return;
    };
    // events were dropped (an inotify queue overflow, FSEvents'
    // MustScanSubDirs): only a rescan knows what changed
    if event.need_rescan() {
        s.watchers.rescan_soon(s, source);
    }
    let named = matches!(
        event.kind,
        EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(_))
    );
    // the source's own folder gone: every watch under it went with it
    if (event.kind.is_remove() || named)
        && event.paths.iter().any(|p| p == Path::new(&root))
        && !Path::new(&root).is_dir()
    {
        s.watchers
            .stopped(s, source, epoch, &format!("{root} is gone"));
        return;
    }
    route_paths(s, source, &root, &event.paths).await;
    if strategy == Strategy::PerFolder && named {
        let ignore = s.watchers.ignore();
        let new: Vec<(PathBuf, Place)> = event
            .paths
            .iter()
            .filter(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()))
            .filter_map(|p| Some((p.clone(), place_of(&rel_of(&root, p)?, &ignore)?)))
            .collect();
        if !new.is_empty() {
            s.watchers.walk_new(source, epoch, new);
        }
    }
}

/// The events of every watcher, in the order they came.
async fn follow(app: Weak<AppState>, mut rx: UnboundedReceiver<Msg>) {
    while let Some(msg) = rx.recv().await {
        let Some(s) = app.upgrade() else {
            return;
        };
        match msg {
            Msg::Event {
                source,
                epoch,
                event: Ok(event),
            } => on_event(&s, &source, epoch, event).await,
            Msg::Event {
                source,
                epoch,
                event: Err(e),
            } => s.watchers.stopped(&s, &source, epoch, &words(&e)),
            Msg::Found {
                source,
                epoch,
                paths,
            } => {
                if let Some((root, _)) = s.watchers.current(&source, epoch) {
                    route_paths(&s, &source, &root, &paths).await;
                }
            }
            Msg::Lost { source, epoch, why } => s.watchers.stopped(&s, &source, epoch, &why),
        }
    }
}

/// The watchers start, once the port is bound (`startServer` starts them
/// only then, so a canopy that fails to bind watches nothing).
pub(crate) async fn start(state: &Arc<AppState>) {
    let (tx, rx) = unbounded_channel();
    let live = Live {
        app: Arc::downgrade(state),
        tx,
    };
    if state.watchers.live.set(live).is_err() {
        return;
    }
    tokio::spawn(follow(Arc::downgrade(state), rx));
    let ignore = (state.config)()
        .map(|c| crate::app::ignore_list(&c))
        .unwrap_or_else(|_| crate::app::default_ignore());
    let sources = state.result.read().await.sources.clone();
    state.watchers.sync(&sources, ignore);
}

#[cfg(test)]
impl Watchers {
    /// watch every source a folder at a time, as Linux does
    pub(crate) fn per_folder(&self) {
        lock(&self.inner).strategy = Some(Strategy::PerFolder);
    }

    /// whether the source's watcher runs now
    pub(crate) fn running(&self, id: &str) -> bool {
        lock(&self.inner)
            .sources
            .get(id)
            .is_some_and(|s| matches!(s.watch, Watch::Running(_)))
    }

    /// the folders the source's watcher watches
    pub(crate) fn watched(&self, id: &str) -> Vec<PathBuf> {
        let w = match lock(&self.inner).sources.get(id).map(|s| &s.watch) {
            Some(Watch::Running(w)) => w.clone(),
            _ => return vec![],
        };
        let mut paths: Vec<PathBuf> = lock(&w)
            .watched_paths()
            .map(|all| all.into_iter().map(|p| p.path).collect())
            .unwrap_or_default();
        paths.sort();
        paths
    }
}

#[cfg(test)]
mod tests;
