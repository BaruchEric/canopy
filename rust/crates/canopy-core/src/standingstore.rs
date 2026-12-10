//! The standing managers' files (FR-089) under `<config dir>/managers/`:
//!
//! ```text
//! managers/<id>/manager.json           the record
//! managers/<id>/memory.md              the memory, plain text Eric may also edit by hand
//! managers/<id>/memory.versions.json   earlier texts, oldest first, at most 30
//! managers/.removed/<id>-<ms>/         a removed manager's folder, kept
//! ```
//!
//! Folders are 0700 and files 0600. Every write goes to a temp file beside
//! its target, named by the pid and a random word since two servers may
//! write one folder, and is renamed into place. One lock orders the calls
//! in this process, reads too, since a read records a hand edit of
//! `memory.md` as a version by `file` before it answers. A memory change
//! writes `memory.md` before the versions, so a crash between the two keeps
//! the new text, which the next read records by `file`.
//!
//! Every function takes the config dir, so tests use a temp dir, and `at`,
//! the time it stamps in unix ms. An id that is not `m-` and eight base32
//! characters is no manager, which keeps `?id=../x` inside `managers/`.

use crate::pathx::join;
use crate::standing::{
    LIMITS, ManagerMemory, ManagerRecord, NO_MANAGER, NOTHING_TO_REMEMBER_INTO, Proposed,
    StandingError, StandingManager, StoredVersion, check_name, check_repos, is_manager_id,
    manager_block, manager_view, memory_view, mint_id,
};
use crate::types::Repo;
use std::collections::HashSet;
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::sync::{LazyLock, Mutex, MutexGuard};

/// one call at a time in this process
static TURN: Mutex<()> = Mutex::new(());

fn turn() -> MutexGuard<'static, ()> {
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

/// the folders already logged as unreadable, so a list read every few
/// seconds says so once
static LOGGED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

fn log_once(key: &str, line: &str) {
    let mut seen = LOGGED.lock().unwrap_or_else(|e| e.into_inner());
    if seen.insert(key.to_string()) {
        eprintln!("standing managers: {line}");
    }
}

/// `<config dir>/managers`
pub fn managers_dir(config_dir: &str) -> String {
    join(config_dir, "managers")
}

/// `<config dir>/managers/.removed`
pub fn removed_dir(config_dir: &str) -> String {
    join(&managers_dir(config_dir), ".removed")
}

/// A manager's folder, or no such manager for an id that is not one.
fn dir_of(config_dir: &str, id: &str) -> Result<String, StandingError> {
    if !is_manager_id(id) {
        return Err(StandingError::NotFound(NO_MANAGER.into()));
    }
    Ok(join(&managers_dir(config_dir), id))
}

/// The memory file of a manager: the path Eric may edit by hand.
pub fn memory_path(config_dir: &str, id: &str) -> String {
    join(&join(&managers_dir(config_dir), id), "memory.md")
}

fn record_path(dir: &str) -> String {
    join(dir, "manager.json")
}

fn versions_path(dir: &str) -> String {
    join(dir, "memory.versions.json")
}

fn io(e: &std::io::Error, syscall: &str, path: &str) -> StandingError {
    StandingError::Io(crate::fserr::bun_message(e, syscall, path))
}

/// A folder and the ones above it, each 0700.
fn make_dir(path: &str) -> Result<(), StandingError> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|e| io(&e, "mkdir", path))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
        .map_err(|e| io(&e, "chmod", path))
}

/// A whole file through a 0600 temp file beside it and a rename.
fn write_file(path: &str, text: &str) -> Result<(), StandingError> {
    let word: String = crate::js::random_uuid().chars().take(8).collect();
    let tmp = format!("{path}.tmp-{}-{word}", std::process::id());
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .and_then(|()| std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)))
        .map_err(|e| io(&e, "open", &tmp))
        .and_then(|()| {
            std::fs::rename(&tmp, path)
                .map_err(|e| StandingError::Io(crate::fserr::bun_rename_message(&e, &tmp, path)))
        });
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

fn write_json<T: serde::Serialize>(path: &str, v: &T) -> Result<(), StandingError> {
    let value = serde_json::to_value(v).map_err(|e| StandingError::Io(e.to_string()))?;
    write_file(
        path,
        &format!("{}\n", crate::jsjson::stringify_pretty(&value)),
    )
}

/// A file's text, None when there is no file.
fn read_text(path: &str) -> Result<Option<String>, StandingError> {
    match std::fs::read_to_string(path) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io(&e, "open", path)),
    }
}

/// A manager's record, checked against its folder's name.
fn read_record(dir: &str, id: &str) -> Result<ManagerRecord, StandingError> {
    let path = record_path(dir);
    let Some(text) = read_text(&path)? else {
        return Err(StandingError::NotFound(NO_MANAGER.into()));
    };
    let record: ManagerRecord = serde_json::from_str(&text)
        .map_err(|e| StandingError::Io(format!("{path} will not read: {e}")))?;
    if record.id != id {
        return Err(StandingError::Io(format!(
            "{path} holds {}, not {id}",
            record.id
        )));
    }
    Ok(record)
}

/// A memory's versions, oldest first; none when there is no file yet. A
/// file that will not read is an error, never an empty list, so a write
/// never replaces kept versions.
fn read_versions(dir: &str) -> Result<Vec<StoredVersion>, StandingError> {
    let path = versions_path(dir);
    match read_text(&path)? {
        None => Ok(vec![]),
        Some(text) => serde_json::from_str(&text)
            .map_err(|e| StandingError::Io(format!("{path} will not read: {e}"))),
    }
}

/// One manager's files read, with a hand edit of `memory.md` recorded.
struct Loaded {
    dir: String,
    record: ManagerRecord,
    versions: Vec<StoredVersion>,
}

impl Loaded {
    fn view(&self) -> StandingManager {
        manager_view(&self.record, &self.versions)
    }

    fn memory(&self) -> &str {
        crate::standing::newest_text(&self.versions)
    }

    fn memory_view(&self, at_version: Option<u64>) -> Result<ManagerMemory, StandingError> {
        memory_view(
            &self.record.id,
            &self.versions,
            &join(&self.dir, "memory.md"),
            at_version,
        )
    }

    fn save_record(&self) -> Result<(), StandingError> {
        write_json(&record_path(&self.dir), &self.record)
    }

    /// `memory.md` as the newest version holds it, then the versions.
    fn save_memory(&self) -> Result<(), StandingError> {
        write_file(&join(&self.dir, "memory.md"), self.memory())?;
        write_json(&versions_path(&self.dir), &self.versions)
    }
}

/// Reads a manager and records a hand edit: when `memory.md` differs from
/// the newest version (a missing file reads as empty), its text becomes a
/// new version by `file`.
fn load(config_dir: &str, id: &str, at: i64) -> Result<Loaded, StandingError> {
    let dir = dir_of(config_dir, id)?;
    let record = read_record(&dir, id)?;
    let mut versions = read_versions(&dir)?;
    let file = read_text(&join(&dir, "memory.md"))?.unwrap_or_default();
    let edited = crate::standing::record_hand_edit(&mut versions, &file, at);
    let loaded = Loaded {
        dir,
        record,
        versions,
    };
    if edited {
        write_json(&versions_path(&loaded.dir), &loaded.versions)?;
    }
    Ok(loaded)
}

/// The ids of the folders under `managers/`, skipping `.removed` and
/// anything that is not a manager's id. No folder is no managers.
fn ids(config_dir: &str) -> Result<Vec<String>, StandingError> {
    let dir = managers_dir(config_dir);
    let entries = match std::fs::read_dir(&dir) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(io(&e, "scandir", &dir)),
    };
    let mut ids: Vec<String> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| is_manager_id(n))
        .collect();
    ids.sort();
    Ok(ids)
}

/// Every manager that reads, a hand edit of each recorded. One that will
/// not read is left out and logged once, so it never takes the list down.
fn load_all(config_dir: &str, at: i64) -> Result<Vec<Loaded>, StandingError> {
    let mut out = vec![];
    for id in ids(config_dir)? {
        match load(config_dir, &id, at) {
            Ok(l) => out.push(l),
            Err(e) => log_once(
                &join(&managers_dir(config_dir), &id),
                &format!("leaving {id} out: {e}"),
            ),
        }
    }
    out.sort_by(|a, b| {
        a.record
            .name
            .to_lowercase()
            .cmp(&b.record.name.to_lowercase())
            .then_with(|| a.record.id.cmp(&b.record.id))
    });
    Ok(out)
}

/// The records only, by name, for the server's own lookups.
pub fn records(config_dir: &str, at: i64) -> Result<Vec<ManagerRecord>, StandingError> {
    let _turn = turn();
    Ok(load_all(config_dir, at)?
        .into_iter()
        .map(|l| l.record)
        .collect())
}

/// `GET /api/managers`: every manager, by name.
pub fn list(config_dir: &str, at: i64) -> Result<Vec<StandingManager>, StandingError> {
    let _turn = turn();
    Ok(load_all(config_dir, at)?.iter().map(Loaded::view).collect())
}

/// One manager's record.
pub fn record(config_dir: &str, id: &str, at: i64) -> Result<ManagerRecord, StandingError> {
    let _turn = turn();
    Ok(load(config_dir, id, at)?.record)
}

/// One manager as the list sends it.
pub fn get(config_dir: &str, id: &str, at: i64) -> Result<StandingManager, StandingError> {
    let _turn = turn();
    Ok(load(config_dir, id, at)?.view())
}

/// `POST /api/managers`: a new manager with an empty `memory.md`. Refused
/// past `LIMITS.managers`, for a name that `check_name` refuses or repos
/// that `check_repos` refuses (`known` is the scan's repos, `root` the
/// backend's root).
pub fn create(
    config_dir: &str,
    name: &str,
    repos: &[String],
    known: &[Repo],
    root: &str,
    at: i64,
) -> Result<StandingManager, StandingError> {
    let _turn = turn();
    let all: Vec<ManagerRecord> = load_all(config_dir, at)?
        .into_iter()
        .map(|l| l.record)
        .collect();
    if ids(config_dir)?.len() >= LIMITS.managers {
        return Err(StandingError::Refused(format!(
            "a backend keeps {} standing managers at most",
            LIMITS.managers
        )));
    }
    let name = check_name(name, &all, None).map_err(StandingError::Refused)?;
    let repos = check_repos(repos, known, root).map_err(StandingError::Refused)?;
    let base = managers_dir(config_dir);
    let id = loop {
        let id = mint_id();
        if !std::path::Path::new(&join(&base, &id)).exists() {
            break id;
        }
    };
    let dir = join(&base, &id);
    make_dir(&base)?;
    make_dir(&dir)?;
    let loaded = Loaded {
        dir,
        record: ManagerRecord {
            id,
            name,
            repos,
            created_at: at,
            updated_at: at,
            goals: vec![],
            proposed: vec![],
            next_proposal: 1,
        },
        versions: vec![],
    };
    write_file(&join(&loaded.dir, "memory.md"), "")?;
    loaded.save_record()?;
    Ok(loaded.view())
}

/// `PATCH /api/managers`: a new name, new repos, or both, checked as
/// `create` checks them.
pub fn edit(
    config_dir: &str,
    id: &str,
    name: Option<&str>,
    repos: Option<&[String]>,
    known: &[Repo],
    root: &str,
    at: i64,
) -> Result<StandingManager, StandingError> {
    let _turn = turn();
    let mut l = load(config_dir, id, at)?;
    if let Some(name) = name {
        let others: Vec<ManagerRecord> = load_all(config_dir, at)?
            .into_iter()
            .map(|o| o.record)
            .collect();
        l.record.name = check_name(name, &others, Some(id)).map_err(StandingError::Refused)?;
    }
    if let Some(repos) = repos {
        l.record.repos = check_repos(repos, known, root).map_err(StandingError::Refused)?;
    }
    l.record.updated_at = at;
    l.save_record()?;
    Ok(l.view())
}

/// `DELETE /api/managers`: the folder moved to `managers/.removed/<id>-<ms>/`,
/// nothing deleted. Refused while one of its goals is going.
pub fn remove(config_dir: &str, id: &str, at: i64) -> Result<(), StandingError> {
    let _turn = turn();
    let l = load(config_dir, id, at)?;
    if let Some(g) = crate::standing::live_goal(&l.record) {
        return Err(StandingError::Conflict(format!(
            "{} has a goal going: {}; it can be removed once that ends",
            l.record.name, g.run
        )));
    }
    let gone = removed_dir(config_dir);
    make_dir(&gone)?;
    let mut to = join(&gone, &format!("{id}-{at}"));
    let mut n = 2;
    while std::path::Path::new(&to).exists() {
        to = join(&gone, &format!("{id}-{at}-{n}"));
        n += 1;
    }
    std::fs::rename(&l.dir, &to)
        .map_err(|e| StandingError::Io(crate::fserr::bun_rename_message(&e, &l.dir, &to)))
}

/// `GET /api/managers/memory`: the text and its versions, at the newest
/// version or at version `n`.
pub fn read_memory(
    config_dir: &str,
    id: &str,
    version: Option<u64>,
    at: i64,
) -> Result<ManagerMemory, StandingError> {
    let _turn = turn();
    load(config_dir, id, at)?.memory_view(version)
}

/// The memory's text alone, as the brief takes it.
pub fn memory_text(config_dir: &str, id: &str, at: i64) -> Result<String, StandingError> {
    let _turn = turn();
    Ok(load(config_dir, id, at)?.memory().to_string())
}

/// The block a goal under this manager gets in its brief, dated on the
/// server's time zone.
pub fn brief_block(config_dir: &str, id: &str, at: i64) -> Result<String, StandingError> {
    let _turn = turn();
    let l = load(config_dir, id, at)?;
    Ok(manager_block(&l.record, l.memory()))
}

/// Runs one change on a manager's memory and saves it when it changed.
fn change_memory(
    config_dir: &str,
    id: &str,
    at: i64,
    f: impl FnOnce(&mut Vec<StoredVersion>) -> Result<bool, StandingError>,
) -> Result<ManagerMemory, StandingError> {
    let _turn = turn();
    let mut l = load(config_dir, id, at)?;
    if f(&mut l.versions)? {
        l.save_memory()?;
    }
    l.memory_view(None)
}

/// `PUT /api/managers/memory`: a new text by `by` on version `base`. A text
/// equal to the newest changes nothing; a base that is not the newest is a
/// conflict (409).
pub fn save_memory(
    config_dir: &str,
    id: &str,
    text: &str,
    base: u64,
    by: &str,
    at: i64,
) -> Result<ManagerMemory, StandingError> {
    change_memory(config_dir, id, at, |v| {
        crate::standing::save_text(v, text, base, by, at)
    })
}

/// `POST /api/managers/memory/undo`: the text before the newest brought
/// back as a new version. A conflict (409) when there is none.
pub fn undo_memory(
    config_dir: &str,
    id: &str,
    by: &str,
    at: i64,
) -> Result<ManagerMemory, StandingError> {
    change_memory(config_dir, id, at, |v| {
        crate::standing::undo_text(v, by, at)
    })
}

/// `POST /api/managers/memory/restore`: version `n`'s text brought back as
/// a new version.
pub fn restore_memory(
    config_dir: &str,
    id: &str,
    n: u64,
    by: &str,
    at: i64,
) -> Result<ManagerMemory, StandingError> {
    change_memory(config_dir, id, at, |v| {
        crate::standing::restore_text(v, n, by, at)
    })
}

/// A line a goal of manager `id` proposes for its memory.
pub fn propose(
    config_dir: &str,
    id: &str,
    text: &str,
    run: &str,
    at: i64,
) -> Result<Proposed, StandingError> {
    let _turn = turn();
    let mut l = load(config_dir, id, at)?;
    propose_in(&mut l, text, run, at)
}

fn propose_in(l: &mut Loaded, text: &str, run: &str, at: i64) -> Result<Proposed, StandingError> {
    let memory = l.memory().to_string();
    let got = crate::standing::propose_line(&mut l.record, &memory, text, run, at)?;
    if matches!(got, Proposed::Added(_)) {
        l.save_record()?;
    }
    Ok(got)
}

/// `POST /api/coordinator/remember`: a line the goal of `run` proposes for
/// the manager it runs under. A conflict (409) when it runs under none.
pub fn propose_for_run(
    config_dir: &str,
    run: &str,
    text: &str,
    at: i64,
) -> Result<Proposed, StandingError> {
    let _turn = turn();
    let mut all = load_all(config_dir, at)?;
    let Some(l) = all
        .iter_mut()
        .find(|l| l.record.goals.iter().any(|g| g.run == run))
    else {
        return Err(StandingError::Conflict(NOTHING_TO_REMEMBER_INTO.into()));
    };
    propose_in(l, text, run, at)
}

/// A proposal kept or dropped, the manager after it, and the run of the
/// manager's live goal, whose chat canopy tells (`settle_note`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settled {
    pub proposal: crate::standing::MemoryProposal,
    pub manager: StandingManager,
    pub live_run: Option<String>,
}

/// `POST /api/managers/proposed`: keep (`- <text>` appended to the memory
/// as a version by `manager`; 409 when the memory is full) or drop.
pub fn settle_proposal(
    config_dir: &str,
    id: &str,
    proposal: &str,
    keep: bool,
    at: i64,
) -> Result<Settled, StandingError> {
    let _turn = turn();
    let mut l = load(config_dir, id, at)?;
    let p = if keep {
        let p = crate::standing::keep_line(&mut l.record, &mut l.versions, proposal, at)?;
        l.save_memory()?;
        p
    } else {
        crate::standing::drop_line(&mut l.record, proposal, at)?
    };
    l.save_record()?;
    Ok(Settled {
        proposal: p,
        live_run: crate::standing::live_goal(&l.record).map(|g| g.run.clone()),
        manager: l.view(),
    })
}

/// A goal of `run` starting under manager `id`. A conflict (409) with the
/// spec's words while another of its goals is going.
pub fn add_goal(
    config_dir: &str,
    id: &str,
    run: &str,
    goal: &str,
    at: i64,
) -> Result<StandingManager, StandingError> {
    let _turn = turn();
    let mut l = load(config_dir, id, at)?;
    crate::standing::start_goal(&mut l.record, run, goal, at)?;
    l.save_record()?;
    Ok(l.view())
}

/// `run` ended: its manager's live goal of it stamped and its cards (the
/// run's `tasks`) counted. None when no manager has a live goal of it.
pub fn end_goal(
    config_dir: &str,
    run: &str,
    at: i64,
    tasks: &[serde_json::Value],
) -> Result<Option<StandingManager>, StandingError> {
    let _turn = turn();
    for mut l in load_all(config_dir, at)? {
        if crate::standing::end_goal(&mut l.record, run, at, tasks) {
            l.save_record()?;
            return Ok(Some(l.view()));
        }
    }
    Ok(None)
}

/// At startup: every goal still open ended, since a coordinator never
/// survives a restart. How many it ended.
pub fn close_open_goals(config_dir: &str, at: i64) -> Result<usize, StandingError> {
    let _turn = turn();
    let mut n = 0;
    for mut l in load_all(config_dir, at)? {
        let closed = crate::standing::close_open_goals(&mut l.record, at);
        if closed > 0 {
            l.save_record()?;
            n += closed;
        }
    }
    Ok(n)
}

/// The manager a run's goal was started under, if any.
pub fn manager_of_run(
    config_dir: &str,
    run: &str,
    at: i64,
) -> Result<Option<ManagerRecord>, StandingError> {
    let _turn = turn();
    Ok(load_all(config_dir, at)?
        .into_iter()
        .map(|l| l.record)
        .find(|r| r.goals.iter().any(|g| g.run == run)))
}

#[cfg(test)]
mod tests;
