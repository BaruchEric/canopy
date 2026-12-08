//! A goal's files folder (`src/server/goalfiles.ts`, FR-067): the files Eric
//! brings to a goal started from the top, kept under the coordinator's seeds
//! at `<CANOPY_COORD_ROOT>/goal-files/<run id>/`, the same path in the canopy
//! and coordinator containers. It outlives the coordinator's run, so a card's
//! worker still reads it, and `prune_goal_files` takes it a week after its
//! newest file once the run is gone and no run or branch record names it.
//!
//! Items here await Wave 3 `server/coordinator.rs` wiring.

#![allow(dead_code)]

use canopy_core::fserr::OPEN_NOFOLLOW_NONBLOCK;
use canopy_core::pathx::{basename, dirname, join, js_cmp, resolve, resolve_from};
use canopy_core::runtypes::Run;
use serde_json::Value;
use std::collections::HashSet;
use std::future::Future;
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::pin::Pin;

/// the folder under the seeds that holds every goal's files folder
const GOAL_FILES: &str = "goal-files";

/// how long a goal's files stay after their newest change, once its run is not live
pub const GOAL_FILES_KEEP: i64 = 7 * 24 * 60 * 60_000;

const MB: u64 = 1024 * 1024;

/// a run's id, the only folder name a prune or drop takes (`/^[0-9a-f]{8}$/`)
fn is_run_id(s: &str) -> bool {
    s.len() == 8 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('\0')
        && basename(name) == name
}

fn size_words(n: u64) -> String {
    if n.is_multiple_of(MB) {
        format!("{} MB", n / MB)
    } else {
        format!("{n} bytes")
    }
}

/// One file brought to a goal (`GoalFile`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalFile {
    /// a name from `goal_file_names`: one plain path part
    pub name: String,
    pub data: Vec<u8>,
}

/// `goalFilesDir()`: where the goal started as run `run_id` keeps its files.
pub fn goal_files_dir(seeds: &str, run_id: &str) -> String {
    join(&join(seeds, GOAL_FILES), run_id)
}

/// `writeGoalFiles()`: writes a goal's files into `dir`, made here 0700 and
/// never one that is there already, each file 0600 and new. A name that is
/// not one plain path part is refused before anything is made, and a write
/// that fails partway removes the folder it made, so an error leaves nothing
/// of this call's.
pub async fn write_goal_files(dir: &str, files: &[GoalFile]) -> Result<(), String> {
    for f in files {
        if !plain_name(&f.name) {
            return Err(format!("not a plain file name: {}", f.name));
        }
    }
    let dir = dir.to_string();
    let files = files.to_vec();
    tokio::task::spawn_blocking(move || {
        use std::io::Write as _;
        let parent = dirname(&dir);
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&parent)
            .map_err(|e| e.to_string())?;
        // Must not be recursive: an existing folder is never written into.
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| e.to_string())?;
        let res = (|| -> std::io::Result<()> {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
            for f in &files {
                let path = join(&dir, &f.name);
                let mut fh = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&path)?;
                fh.write_all(&f.data)?;
            }
            Ok(())
        })();
        if let Err(err) = res {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(err.to_string());
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// `goalFileList()`: the plain files in a goal's folder by name, sorted; none
/// when there is no folder. A link or a folder inside is never one of them.
pub async fn goal_file_list(dir: &str) -> Vec<String> {
    let dir = dir.to_string();
    tokio::task::spawn_blocking(move || {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|ft| ft.is_file()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort_by(|a, b| js_cmp(a, b));
        names
    })
    .await
    .unwrap_or_default()
}

/// Async hook for `GoalReadRace` test seams.
pub type RaceHook =
    Box<dyn FnOnce() -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send>;

/// Test seams (`GoalReadRace`): a step run between the folder's check and the
/// open, where a swap of the folder would land, and one run just after the
/// open file's stat, where a swap back or a write that grows the file would.
#[derive(Default)]
pub struct GoalReadRace {
    pub before_open: Option<RaceHook>,
    pub after_open: Option<RaceHook>,
}

/// Running-total budget passed by `read_goal_files`.
pub struct GoalReadRoom {
    pub bytes: u64,
    pub over: String,
}

/// Options for `read_goal_file` (`GoalReadMore`).
#[derive(Default)]
pub struct GoalReadMore {
    pub room: Option<GoalReadRoom>,
    pub race: Option<GoalReadRace>,
}

enum ReadErr {
    /// A refusal in words a card's outcome carries.
    Refused(String),
    /// Any other error on the way (EACCES, EIO), hidden behind "<name> could not be read".
    Raw(String),
}

/// `readGoalFile()`: one goal file's bytes, for a project card's intake in the
/// incubator (FR-067). Refuses links, swapped folders, non-plain files, files
/// over `max` or `room`, and files that grow while being read. Any other host
/// error is logged to stderr and returned as `"<name> could not be read"`.
pub async fn read_goal_file(
    seeds: &str,
    run_id: &str,
    name: &str,
    max: u64,
    more: GoalReadMore,
) -> Result<Vec<u8>, String> {
    match read_checked(seeds, run_id, name, max, more).await {
        Ok(data) => Ok(data),
        Err(ReadErr::Refused(msg)) => Err(msg),
        Err(ReadErr::Raw(msg)) => {
            eprintln!("goal files: {name} for {run_id} could not be read: {msg}");
            Err(format!("{name} could not be read"))
        }
    }
}

async fn read_checked(
    seeds: &str,
    run_id: &str,
    name: &str,
    max: u64,
    mut more: GoalReadMore,
) -> Result<Vec<u8>, ReadErr> {
    if !plain_name(name) {
        return Err(ReadErr::Refused(format!("not a plain file name: {name}")));
    }
    let dir = goal_files_dir(seeds, run_id);
    let real = tokio::fs::canonicalize(&dir)
        .await
        .map_err(|e| {
            if e.kind() == ErrorKind::NotFound {
                ReadErr::Refused("the goal's files folder is gone".into())
            } else {
                ReadErr::Raw(e.to_string())
            }
        })?
        .to_string_lossy()
        .into_owned();
    let real_seeds = tokio::fs::canonicalize(seeds)
        .await
        .map_err(|e| ReadErr::Raw(e.to_string()))?
        .to_string_lossy()
        .into_owned();
    let expected = goal_files_dir(&real_seeds, run_id);
    if real != expected {
        return Err(ReadErr::Refused(
            "the goal's files folder is a link; canopy reads no goal file through one".into(),
        ));
    }
    let path = join(&expected, name);

    if let Some(before) = more.race.as_mut().and_then(|r| r.before_open.take()) {
        before().await.map_err(ReadErr::Raw)?;
    }

    let open_path = path.clone();
    let open_name = name.to_string();
    let (file, dev, ino, is_file, size) = tokio::task::spawn_blocking(move || {
        // non-blocking, so a fifo swapped in cannot hang the read
        let fh = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(OPEN_NOFOLLOW_NONBLOCK)
            .open(&open_path)
            .map_err(|e| {
                if rustix::io::Errno::from_io_error(&e) == Some(rustix::io::Errno::LOOP) {
                    ReadErr::Refused(format!(
                        "{open_name} is a link; canopy reads no goal file through one"
                    ))
                } else if e.kind() == ErrorKind::NotFound {
                    ReadErr::Refused(format!(
                        "{open_name} is no longer in the goal's files folder"
                    ))
                } else {
                    ReadErr::Raw(e.to_string())
                }
            })?;
        let st = fh.metadata().map_err(|e| ReadErr::Raw(e.to_string()))?;
        Ok((fh, st.dev(), st.ino(), st.is_file(), st.len()))
    })
    .await
    .map_err(|e| ReadErr::Raw(e.to_string()))??;

    if let Some(after) = more.race.as_mut().and_then(|r| r.after_open.take()) {
        after().await.map_err(ReadErr::Raw)?;
    }

    let check_name = name.to_string();
    let room = more.room;
    tokio::task::spawn_blocking(move || {
        let mut file = file;
        if !still_here(&file, dev, ino, &dir, &expected, &path) {
            return Err(ReadErr::Refused(format!(
                "the goal's files folder changed while canopy opened {check_name}; canopy reads no goal file through a link"
            )));
        }
        if !is_file {
            return Err(ReadErr::Refused(format!("{check_name} is not a plain file")));
        }
        if size > max {
            return Err(ReadErr::Refused(format!(
                "{check_name} is over {}",
                size_words(max)
            )));
        }
        if let Some(room) = &room
            && size > room.bytes
        {
            return Err(ReadErr::Refused(room.over.clone()));
        }
        let cap = usize::try_from(size.saturating_add(1))
            .map_err(|e| ReadErr::Raw(e.to_string()))?;
        let data = read_up_to(&mut file, cap).map_err(|e| ReadErr::Raw(e.to_string()))?;
        if data.len() as u64 > size {
            return Err(ReadErr::Refused(format!(
                "{check_name} grew while canopy read it"
            )));
        }
        Ok(data)
    })
    .await
    .map_err(|e| ReadErr::Raw(e.to_string()))?
}

/// Whether the open file is still the goal's own at `path`: the same device
/// and inode as an lstat there, the folder still resolving to itself, and,
/// where the kernel says it (Linux's `/proc/self/fd`), the open file's own
/// path.
fn still_here(
    file: &std::fs::File,
    dev: u64,
    ino: u64,
    dir: &str,
    expected: &str,
    path: &str,
) -> bool {
    let Ok(at) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if at.dev() != dev || at.ino() != ino {
        return false;
    }
    let Ok(real_dir) = std::fs::canonicalize(dir) else {
        return false;
    };
    if real_dir.to_string_lossy() != expected {
        return false;
    }
    if let Ok(held) = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())) {
        return held == Path::new(path);
    }
    true
}

/// At most `cap` bytes from the start of the file, and no more.
fn read_up_to(file: &mut std::fs::File, cap: usize) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let mut buf = Vec::with_capacity(cap.min(64 * 1024));
    let mut chunk = [0u8; 8192];
    while buf.len() < cap {
        let want = (cap - buf.len()).min(chunk.len());
        match file.read(&mut chunk[..want]) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(buf)
}

/// `readGoalFiles()`: a card's goal files for its intake, in order, each read
/// as `read_goal_file` reads it and handed back with what it came with, under
/// a running total: the file that would take the card's files past `total`
/// bytes is refused before it is read.
pub async fn read_goal_files<T>(
    seeds: &str,
    run_id: &str,
    files: Vec<T>,
    mut name_of: impl FnMut(&T) -> &str,
    max: u64,
    total: u64,
) -> Result<Vec<(T, Vec<u8>)>, String> {
    let over = format!("the card's goal files come to over {}", size_words(total));
    let mut out = Vec::with_capacity(files.len());
    let mut used: u64 = 0;
    for f in files {
        let name = name_of(&f).to_string();
        let data = read_goal_file(
            seeds,
            run_id,
            &name,
            max,
            GoalReadMore {
                room: Some(GoalReadRoom {
                    bytes: total.saturating_sub(used),
                    over: over.clone(),
                }),
                race: None,
            },
        )
        .await?;
        used = used.saturating_add(data.len() as u64);
        out.push((f, data));
    }
    Ok(out)
}

fn mtime_ms(meta: &std::fs::Metadata) -> f64 {
    meta.mtime() as f64 * 1000.0 + meta.mtime_nsec() as f64 / 1_000_000.0
}

/// the newest mtime (in ms) of anything in `dir`, or its own when it is empty;
/// None when it does not read
fn newest_in(dir: &str) -> Option<f64> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut max_time: Option<f64> = None;
    for entry in entries {
        let entry = entry.ok()?;
        let meta = std::fs::symlink_metadata(entry.path()).ok()?;
        let t = mtime_ms(&meta);
        max_time = Some(max_time.map_or(t, |cur| cur.max(t)));
    }
    match max_time {
        Some(t) => Some(t),
        None => std::fs::symlink_metadata(dir).ok().map(|m| mtime_ms(&m)),
    }
}

/// `dropGoalFiles()`: removes the goal started as run `run_id`'s files folder
/// at once, and answers whether it did: for a goal that ended before any card
/// could read it. Only a real folder named like a run id under absolute seeds
/// is taken, never a link or a file.
pub async fn drop_goal_files(seeds: &str, run_id: &str) -> bool {
    if !seeds.starts_with('/') || !is_run_id(run_id) {
        return false;
    }
    let dir = goal_files_dir(seeds, run_id);
    tokio::task::spawn_blocking(move || {
        let Ok(meta) = std::fs::symlink_metadata(&dir) else {
            return false;
        };
        if !meta.file_type().is_dir() {
            return false;
        }
        std::fs::remove_dir_all(&dir).is_ok()
    })
    .await
    .unwrap_or(false)
}

/// A live run or landing record reference passed to `live_goal_ids`.
#[derive(Debug, Clone, Default)]
pub struct GoalActive {
    pub id: String,
    pub action: Option<String>,
    pub add_dirs: Vec<String>,
}

impl GoalActive {
    pub fn from_run(run: &Run) -> Self {
        Self {
            id: run.id.clone(),
            action: Some(run.action.clone()),
            add_dirs: run.add_dirs.clone().unwrap_or_default(),
        }
    }

    pub fn from_value(v: &Value) -> Self {
        Self {
            id: v
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            action: v.get("action").and_then(Value::as_str).map(String::from),
            add_dirs: v
                .get("addDirs")
                .and_then(Value::as_array)
                .map(|xs| {
                    xs.iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
}

/// `liveGoalIds()`: the run ids whose files folder a prune keeps, from the
/// runs at work now and the branches the landing records keep: every
/// coordinator, and every goal whose folder a run reads through its added
/// folders or a branch's record holds for its next run.
pub fn live_goal_ids(seeds: &str, active: &[GoalActive]) -> HashSet<String> {
    let root = resolve_from(seeds, GOAL_FILES);
    let mut live = HashSet::new();
    for run in active {
        if run.action.as_deref() == Some("coordinate") {
            live.insert(run.id.clone());
        }
        for dir in &run.add_dirs {
            if !dir.starts_with('/') {
                continue;
            }
            let full = resolve(dir);
            let base = basename(&full);
            if dirname(&full) == root && is_run_id(&base) {
                live.insert(base);
            }
        }
    }
    live
}

/// `pruneGoalFiles()`: removes each goal's files folder whose run is not in
/// `live` and whose newest entry is more than `GOAL_FILES_KEEP` before `now`,
/// and answers the run ids it removed. Only a real folder named like a run id
/// is taken, never a link or a file, and a seeds path that is not absolute
/// takes nothing. It makes nothing: with no `goal-files` folder there is
/// nothing to do.
pub async fn prune_goal_files(seeds: &str, live: &HashSet<String>, now: i64) -> Vec<String> {
    if !seeds.starts_with('/') {
        return Vec::new();
    }
    let root = join(seeds, GOAL_FILES);
    let live = live.clone();
    tokio::task::spawn_blocking(move || {
        let Ok(entries) = std::fs::read_dir(&root) else {
            return Vec::new();
        };
        let mut removed = Vec::new();
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !ft.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if !is_run_id(&name) || live.contains(&name) {
                continue;
            }
            let dir = join(&root, &name);
            let Some(newest) = newest_in(&dir) else {
                continue;
            };
            if (now as f64) - newest <= GOAL_FILES_KEEP as f64 {
                continue;
            }
            if std::fs::remove_dir_all(&dir).is_ok() {
                removed.push(name);
            }
        }
        removed
    })
    .await
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    const DAY: i64 = 24 * 60 * 60_000;

    fn gf(name: &str, data: &str) -> GoalFile {
        GoalFile {
            name: name.into(),
            data: data.as_bytes().to_vec(),
        }
    }

    fn set_mtime_ms(path: &str, ms: i64) {
        let at = UNIX_EPOCH + Duration::from_millis(ms.max(0) as u64);
        let times = std::fs::FileTimes::new().set_accessed(at).set_modified(at);
        std::fs::File::open(path)
            .expect("open for set_times")
            .set_times(times)
            .expect("set_times");
    }

    #[test]
    fn sits_under_the_seeds_goal_files_by_the_runs_id() {
        assert_eq!(
            goal_files_dir("/seeds", "ab12cd34"),
            "/seeds/goal-files/ab12cd34"
        );
    }

    #[tokio::test]
    async fn start_writes_files_0600_in_0700_dir_and_list_reads_them_back() {
        let scratch = tempfile::tempdir().unwrap();
        let seeds = scratch.path().join("write");
        let dir = goal_files_dir(seeds.to_str().unwrap(), "ab12cd34");
        assert_eq!(goal_file_list(&dir).await, Vec::<String>::new());

        write_goal_files(&dir, &[gf("shot.png", "png"), gf("notes.md", "# notes")])
            .await
            .unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(join(&dir, "shot.png"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::read_to_string(join(&dir, "notes.md")).unwrap(),
            "# notes"
        );
        assert_eq!(goal_file_list(&dir).await, ["notes.md", "shot.png"]);

        // the list holds plain files alone
        std::fs::create_dir(join(&dir, "sub")).unwrap();
        std::os::unix::fs::symlink(join(&dir, "shot.png"), join(&dir, "link.png")).unwrap();
        assert_eq!(goal_file_list(&dir).await, ["notes.md", "shot.png"]);
    }

    #[tokio::test]
    async fn non_plain_name_refused_and_nothing_written_outside() {
        let scratch = tempfile::tempdir().unwrap();
        let seeds = scratch.path().join("escape");
        let seeds_str = seeds.to_str().unwrap();
        for name in ["../out.md", "a/b.md", "..", ".", ""] {
            let dir = goal_files_dir(seeds_str, "ab12cd34");
            let err = write_goal_files(&dir, &[gf(name, "x")]).await.unwrap_err();
            assert_eq!(err, format!("not a plain file name: {name}"));
            let _ = std::fs::remove_dir_all(&dir);
        }
        assert!(!Path::new(&join(seeds_str, "goal-files/out.md")).exists());
        assert!(!Path::new(&join(seeds_str, "out.md")).exists());
    }

    #[tokio::test]
    async fn write_that_fails_partway_removes_the_folder_it_made() {
        let scratch = tempfile::tempdir().unwrap();
        let seeds = scratch.path().join("partway");
        let dir = goal_files_dir(seeds.to_str().unwrap(), "ab12cd34");
        assert!(
            write_goal_files(&dir, &[gf("shot.png", "x"), gf("shot.png", "y")])
                .await
                .is_err()
        );
        assert!(!Path::new(&dir).exists());
    }

    #[tokio::test]
    async fn folder_that_is_there_already_is_never_written_into() {
        let scratch = tempfile::tempdir().unwrap();
        let seeds = scratch.path().join("taken");
        let dir = goal_files_dir(seeds.to_str().unwrap(), "ab12cd34");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(
            write_goal_files(&dir, &[gf("shot.png", "x")])
                .await
                .is_err()
        );
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn plain_file_reads_missing_link_folder_or_over_cap_refused() {
        let scratch = tempfile::tempdir().unwrap();
        let seeds = scratch.path().join("read");
        let seeds_str = seeds.to_str().unwrap();
        let dir = goal_files_dir(seeds_str, "ab12cd34");
        write_goal_files(
            &dir,
            &[gf("idea.md", "# idea"), gf("big.md", &"x".repeat(11))],
        )
        .await
        .unwrap();
        let secret = scratch.path().join("secret.md");
        std::fs::write(&secret, "not the goal's").unwrap();
        std::os::unix::fs::symlink(&secret, join(&dir, "link.md")).unwrap();
        std::fs::create_dir(join(&dir, "sub.md")).unwrap();

        let got = read_goal_file(
            seeds_str,
            "ab12cd34",
            "idea.md",
            10,
            GoalReadMore::default(),
        )
        .await
        .unwrap();
        assert_eq!(String::from_utf8(got).unwrap(), "# idea");
        assert_eq!(
            read_goal_file(
                seeds_str,
                "ab12cd34",
                "gone.md",
                10,
                GoalReadMore::default()
            )
            .await
            .unwrap_err(),
            "gone.md is no longer in the goal's files folder"
        );
        assert_eq!(
            read_goal_file(
                seeds_str,
                "ab12cd34",
                "link.md",
                10,
                GoalReadMore::default()
            )
            .await
            .unwrap_err(),
            "link.md is a link; canopy reads no goal file through one"
        );
        assert_eq!(
            read_goal_file(seeds_str, "ab12cd34", "sub.md", 10, GoalReadMore::default())
                .await
                .unwrap_err(),
            "sub.md is not a plain file"
        );
        assert_eq!(
            read_goal_file(seeds_str, "ab12cd34", "big.md", 10, GoalReadMore::default())
                .await
                .unwrap_err(),
            "big.md is over 10 bytes"
        );
        assert_eq!(
            read_goal_file(
                seeds_str,
                "ab12cd34",
                "../secret.md",
                10,
                GoalReadMore::default()
            )
            .await
            .unwrap_err(),
            "not a plain file name: ../secret.md"
        );
    }

    #[tokio::test]
    async fn goal_folder_that_is_a_link_or_gone_is_refused() {
        let scratch = tempfile::tempdir().unwrap();
        let seeds = scratch.path().join("read-link");
        let seeds_str = seeds.to_str().unwrap();
        let elsewhere = scratch.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("idea.md"), "not the goal's").unwrap();
        std::fs::create_dir_all(seeds.join("goal-files")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, goal_files_dir(seeds_str, "ab12cd34")).unwrap();

        assert_eq!(
            read_goal_file(
                seeds_str,
                "ab12cd34",
                "idea.md",
                100,
                GoalReadMore::default()
            )
            .await
            .unwrap_err(),
            "the goal's files folder is a link; canopy reads no goal file through one"
        );
        assert_eq!(
            read_goal_file(
                seeds_str,
                "00000000",
                "idea.md",
                100,
                GoalReadMore::default()
            )
            .await
            .unwrap_err(),
            "the goal's files folder is gone"
        );
    }

    const SWAPPED: &str = "the goal's files folder changed while canopy opened idea.md; canopy reads no goal file through a link";

    async fn setup_swappable(scratch: &Path, at: &str) -> (String, String, String) {
        let seeds = scratch.join(at).to_str().unwrap().to_string();
        let dir = goal_files_dir(&seeds, "ab12cd34");
        write_goal_files(&dir, &[gf("idea.md", "# idea")])
            .await
            .unwrap();
        let elsewhere = scratch
            .join(format!("{at}-elsewhere"))
            .to_str()
            .unwrap()
            .to_string();
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(join(&elsewhere, "idea.md"), "not the goal's").unwrap();
        (seeds, dir, elsewhere)
    }

    fn do_swap(dir: &str, elsewhere: &str) -> Result<(), String> {
        std::fs::rename(dir, format!("{dir}.kept")).map_err(|e| e.to_string())?;
        std::os::unix::fs::symlink(elsewhere, dir).map_err(|e| e.to_string())
    }

    fn do_back(dir: &str) -> Result<(), String> {
        std::fs::remove_file(dir).map_err(|e| e.to_string())?;
        std::fs::rename(format!("{dir}.kept"), dir).map_err(|e| e.to_string())
    }

    #[tokio::test]
    async fn folder_swapped_for_link_between_check_and_open_is_refused() {
        let scratch = tempfile::tempdir().unwrap();
        let (seeds, dir, elsewhere) = setup_swappable(scratch.path(), "race-swap").await;
        let d = dir.clone();
        let e = elsewhere.clone();
        let err = read_goal_file(
            &seeds,
            "ab12cd34",
            "idea.md",
            100,
            GoalReadMore {
                room: None,
                race: Some(GoalReadRace {
                    before_open: Some(Box::new(move || Box::pin(async move { do_swap(&d, &e) }))),
                    after_open: None,
                }),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err, SWAPPED);
        do_back(&dir).unwrap();
        let got = read_goal_file(&seeds, "ab12cd34", "idea.md", 100, GoalReadMore::default())
            .await
            .unwrap();
        assert_eq!(String::from_utf8(got).unwrap(), "# idea");
    }

    #[tokio::test]
    async fn folder_swapped_before_open_and_back_after_open_is_refused_too() {
        let scratch = tempfile::tempdir().unwrap();
        let (seeds, dir, elsewhere) = setup_swappable(scratch.path(), "race-back").await;
        let d1 = dir.clone();
        let e1 = elsewhere.clone();
        let d2 = dir.clone();
        let err = read_goal_file(
            &seeds,
            "ab12cd34",
            "idea.md",
            100,
            GoalReadMore {
                room: None,
                race: Some(GoalReadRace {
                    before_open: Some(Box::new(move || Box::pin(async move { do_swap(&d1, &e1) }))),
                    after_open: Some(Box::new(move || Box::pin(async move { do_back(&d2) }))),
                }),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err, SWAPPED);
    }

    #[tokio::test]
    async fn on_linux_file_opened_through_swapped_folder_refused_even_when_hardlinked_back() {
        if !Path::new("/proc/self/fd").exists() {
            return;
        }
        let scratch = tempfile::tempdir().unwrap();
        let (seeds, dir, elsewhere) = setup_swappable(scratch.path(), "race-kernel").await;
        let d1 = dir.clone();
        let e1 = elsewhere.clone();
        let d2 = dir.clone();
        let e2 = elsewhere.clone();
        let err = read_goal_file(
            &seeds,
            "ab12cd34",
            "idea.md",
            100,
            GoalReadMore {
                room: None,
                race: Some(GoalReadRace {
                    before_open: Some(Box::new(move || Box::pin(async move { do_swap(&d1, &e1) }))),
                    after_open: Some(Box::new(move || {
                        Box::pin(async move {
                            do_back(&d2)?;
                            std::fs::remove_file(join(&d2, "idea.md"))
                                .map_err(|e| e.to_string())?;
                            std::fs::hard_link(join(&e2, "idea.md"), join(&d2, "idea.md"))
                                .map_err(|e| e.to_string())
                        })
                    })),
                }),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err, SWAPPED);
    }

    #[tokio::test]
    async fn file_that_grows_after_stat_is_refused() {
        let scratch = tempfile::tempdir().unwrap();
        let seeds = scratch.path().join("grows");
        let seeds_str = seeds.to_str().unwrap();
        let dir = goal_files_dir(seeds_str, "ab12cd34");
        write_goal_files(&dir, &[gf("idea.md", "# idea")])
            .await
            .unwrap();
        let p = join(&dir, "idea.md");
        let err = read_goal_file(
            seeds_str,
            "ab12cd34",
            "idea.md",
            10_000,
            GoalReadMore {
                room: None,
                race: Some(GoalReadRace {
                    before_open: None,
                    after_open: Some(Box::new(move || {
                        Box::pin(async move {
                            use std::io::Write as _;
                            let mut f = std::fs::OpenOptions::new()
                                .append(true)
                                .open(&p)
                                .map_err(|e| e.to_string())?;
                            f.write_all("x".repeat(1000).as_bytes())
                                .map_err(|e| e.to_string())
                        })
                    })),
                }),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err, "idea.md grew while canopy read it");
    }

    #[tokio::test]
    async fn host_error_is_put_as_could_not_be_read_with_no_path() {
        let scratch = tempfile::tempdir().unwrap();
        let seeds = scratch.path().join("raw");
        let seeds_str = seeds.to_str().unwrap();
        let dir = goal_files_dir(seeds_str, "ab12cd34");
        write_goal_files(&dir, &[gf("idea.md", "# idea")])
            .await
            .unwrap();
        let raw_msg = format!("EIO: i/o error, read '{}'", join(&dir, "idea.md"));
        let err = read_goal_file(
            seeds_str,
            "ab12cd34",
            "idea.md",
            100,
            GoalReadMore {
                room: None,
                race: Some(GoalReadRace {
                    before_open: None,
                    after_open: Some(Box::new(move || Box::pin(async move { Err(raw_msg) }))),
                }),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err, "idea.md could not be read");
    }

    #[tokio::test]
    async fn folder_canopy_may_not_search_is_put_as_could_not_be_read() {
        if rustix::process::getuid().is_root() {
            return;
        }
        let scratch = tempfile::tempdir().unwrap();
        let seeds = scratch.path().join("eacces");
        let seeds_str = seeds.to_str().unwrap();
        let dir = goal_files_dir(seeds_str, "ab12cd34");
        write_goal_files(&dir, &[gf("idea.md", "# idea")])
            .await
            .unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
        let res = read_goal_file(
            seeds_str,
            "ab12cd34",
            "idea.md",
            100,
            GoalReadMore::default(),
        )
        .await;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(res.unwrap_err(), "idea.md could not be read");
    }

    #[tokio::test]
    async fn card_files_keep_a_running_total() {
        let scratch = tempfile::tempdir().unwrap();
        let seeds = scratch.path().join("total");
        let seeds_str = seeds.to_str().unwrap();
        let dir = goal_files_dir(seeds_str, "ab12cd34");
        write_goal_files(
            &dir,
            &[
                gf("a.md", "aaaa"),
                gf("b.md", "bbbb"),
                gf("c.md", "cc"),
                gf("d.md", "d"),
            ],
        )
        .await
        .unwrap();

        let read = read_goal_files(
            seeds_str,
            "ab12cd34",
            vec!["a.md", "b.md", "c.md"],
            |n| n,
            5,
            10,
        )
        .await
        .unwrap();
        let pairs: Vec<(&str, String)> = read
            .into_iter()
            .map(|(n, d)| (n, String::from_utf8(d).unwrap()))
            .collect();
        assert_eq!(
            pairs,
            [
                ("a.md", "aaaa".into()),
                ("b.md", "bbbb".into()),
                ("c.md", "cc".into()),
            ]
        );
        assert_eq!(
            read_goal_files(
                seeds_str,
                "ab12cd34",
                vec!["a.md", "b.md", "c.md", "d.md"],
                |n| n,
                5,
                10,
            )
            .await
            .unwrap_err(),
            "the card's goal files come to over 10 bytes"
        );
        // the cap on one file still speaks for that file
        assert_eq!(
            read_goal_files(seeds_str, "ab12cd34", vec!["a.md", "b.md"], |n| n, 3, 100)
                .await
                .unwrap_err(),
            "a.md is over 3 bytes"
        );
    }

    async fn seeded_folder(seeds: &str, id: &str, now: i64, age: i64) -> String {
        let dir = goal_files_dir(seeds, id);
        write_goal_files(&dir, &[gf("shot.png", "x")])
            .await
            .unwrap();
        set_mtime_ms(&join(&dir, "shot.png"), now - age);
        dir
    }

    #[tokio::test]
    async fn prune_takes_old_non_live_folders_and_leaves_the_rest() {
        let scratch = tempfile::tempdir().unwrap();
        let now = (SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64)
            * 1000;
        let seeds = scratch.path().join("prune");
        let seeds_str = seeds.to_str().unwrap();

        let old = seeded_folder(seeds_str, "0000000a", now, 8 * DAY).await;
        let recent = seeded_folder(seeds_str, "0000000b", now, 6 * DAY).await;
        let live = seeded_folder(seeds_str, "0000000c", now, 30 * DAY).await;
        let mixed = seeded_folder(seeds_str, "0000000d", now, 30 * DAY).await;
        std::fs::write(join(&mixed, "new.md"), "x").unwrap();

        let empty = goal_files_dir(seeds_str, "0000000e");
        std::fs::create_dir_all(&empty).unwrap();
        set_mtime_ms(&empty, now - 9 * DAY);

        let stray = join(seeds_str, "goal-files/0000000f");
        std::fs::write(&stray, "x").unwrap();
        set_mtime_ms(&stray, now - 30 * DAY);

        let target = seeded_folder(
            scratch.path().join("elsewhere").to_str().unwrap(),
            "00000001",
            now,
            30 * DAY,
        )
        .await;
        std::os::unix::fs::symlink(&target, join(seeds_str, "goal-files/00000002")).unwrap();

        let named = join(seeds_str, "goal-files/keep-me");
        std::fs::create_dir(&named).unwrap();
        set_mtime_ms(&named, now - 30 * DAY);

        let live_set: HashSet<String> = ["0000000c".to_string()].into_iter().collect();
        let mut removed = prune_goal_files(seeds_str, &live_set, now).await;
        removed.sort();
        assert_eq!(removed, ["0000000a", "0000000e"]);
        assert_eq!(
            [
                Path::new(&old).exists(),
                Path::new(&recent).exists(),
                Path::new(&live).exists(),
                Path::new(&mixed).exists(),
                Path::new(&empty).exists(),
            ],
            [false, true, true, true, false]
        );
        assert_eq!(
            [
                Path::new(&stray).exists(),
                Path::new(&target).exists(),
                Path::new(&join(seeds_str, "goal-files/00000002")).exists(),
                Path::new(&named).exists(),
            ],
            [true, true, true, true]
        );
    }

    #[tokio::test]
    async fn prune_keeps_a_week_to_the_day() {
        let scratch = tempfile::tempdir().unwrap();
        let now = (SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64)
            * 1000;
        let seeds = scratch.path().join("edge");
        let seeds_str = seeds.to_str().unwrap();
        let dir = seeded_folder(seeds_str, "0000000a", now, GOAL_FILES_KEEP).await;
        assert_eq!(
            prune_goal_files(seeds_str, &HashSet::new(), now).await,
            Vec::<String>::new()
        );
        assert!(Path::new(&dir).exists());
    }

    #[tokio::test]
    async fn prune_with_no_goal_files_folder_or_relative_path_takes_and_makes_nothing() {
        let scratch = tempfile::tempdir().unwrap();
        let now = (SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64)
            * 1000;
        let seeds = scratch.path().join("bare");
        std::fs::create_dir(&seeds).unwrap();
        assert_eq!(
            prune_goal_files(seeds.to_str().unwrap(), &HashSet::new(), now).await,
            Vec::<String>::new()
        );
        assert_eq!(std::fs::read_dir(&seeds).unwrap().count(), 0);
        assert_eq!(
            prune_goal_files("relative/seeds", &HashSet::new(), now).await,
            Vec::<String>::new()
        );
    }

    #[tokio::test]
    async fn live_goal_ids_and_prune_integration() {
        let run = |id: &str, action: Option<&str>, add_dirs: &[&str]| GoalActive {
            id: id.into(),
            action: action.map(String::from),
            add_dirs: add_dirs.iter().map(|s| (*s).to_string()).collect(),
        };
        let a_dir = goal_files_dir("/seeds", "0000000a");
        let b_dir = format!("{}/", goal_files_dir("/seeds", "0000000b"));
        let active = vec![
            run("c0000001", Some("coordinate"), &[]),
            run("r0000001", Some("ask"), &[&a_dir]),
            run("r0000002", Some("ask"), &[&b_dir]),
            run(
                "r0000003",
                Some("ask"),
                &[
                    "/seeds/goal-files",
                    "/seeds/0000000c",
                    "/other/goal-files/0000000d",
                    "/seeds/goal-files/keep-me",
                    "/seeds/goal-files/0000000e/inner",
                    "relative/0000000f",
                ],
            ),
            run("r0000004", Some("ask"), &[]),
        ];
        let mut ids: Vec<String> = live_goal_ids("/seeds", &active).into_iter().collect();
        ids.sort();
        assert_eq!(ids, ["0000000a", "0000000b", "c0000001"]);

        // landing record with no action
        let record = GoalActive::from_value(&serde_json::json!({
            "id": "r0000005",
            "addDirs": [a_dir]
        }));
        let rec_ids: Vec<String> = live_goal_ids("/seeds", &[record]).into_iter().collect();
        assert_eq!(rec_ids, ["0000000a"]);

        // prune with live_goal_ids keeps old folder while running card reads it
        let scratch = tempfile::tempdir().unwrap();
        let seeds = scratch.path().join("kept-by-a-card");
        let seeds_str = seeds.to_str().unwrap();
        let dir = goal_files_dir(seeds_str, "0000000a");
        write_goal_files(&dir, &[gf("shot.png", "png")])
            .await
            .unwrap();
        let now = canopy_core::types::now_ms();
        set_mtime_ms(&join(&dir, "shot.png"), now - 9 * DAY);
        let live = live_goal_ids(seeds_str, &[run("r0000001", Some("ask"), &[&dir])]);
        assert_eq!(
            prune_goal_files(seeds_str, &live, now).await,
            Vec::<String>::new()
        );
        assert!(Path::new(&dir).exists());
        assert_eq!(
            prune_goal_files(seeds_str, &live_goal_ids(seeds_str, &[]), now).await,
            ["0000000a"]
        );
    }

    #[tokio::test]
    async fn dropping_one_goals_files() {
        let scratch = tempfile::tempdir().unwrap();
        let seeds = scratch.path().join("drop");
        let seeds_str = seeds.to_str().unwrap();
        let dir = goal_files_dir(seeds_str, "0000000a");
        let other = goal_files_dir(seeds_str, "0000000b");
        write_goal_files(&dir, &[gf("shot.png", "png")])
            .await
            .unwrap();
        write_goal_files(&other, &[gf("shot.png", "png")])
            .await
            .unwrap();
        assert!(drop_goal_files(seeds_str, "0000000a").await);
        assert_eq!(
            [Path::new(&dir).exists(), Path::new(&other).exists()],
            [false, true]
        );
        assert!(!drop_goal_files(seeds_str, "0000000a").await);

        // guards
        let guard = scratch.path().join("drop-guard");
        let guard_str = guard.to_str().unwrap();
        let target = goal_files_dir(
            scratch.path().join("drop-elsewhere").to_str().unwrap(),
            "00000001",
        );
        write_goal_files(&target, &[gf("keep.md", "x")])
            .await
            .unwrap();
        std::fs::create_dir_all(guard.join("goal-files")).unwrap();
        std::os::unix::fs::symlink(&target, join(guard_str, "goal-files/00000002")).unwrap();
        std::fs::write(join(guard_str, "goal-files/00000003"), "x").unwrap();
        for id in ["00000002", "00000003", "..", "../goal-files", "keep-me"] {
            assert!(!drop_goal_files(guard_str, id).await, "{id}");
        }
        assert!(!drop_goal_files("relative/seeds", "00000001").await);
        assert!(Path::new(&join(&target, "keep.md")).exists());
        assert!(Path::new(&join(guard_str, "goal-files/00000003")).exists());
    }
}
