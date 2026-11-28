//! The flows lock (`lockFlows`, `FlowsLock`, its helpers and `bootedAt`
//! from `src/core/flowstore.ts`): `<config dir>/flows/owner.lock`, a pid
//! file only the holder writes past. The server that holds it takes back
//! and writes the records two servers on one config dir would otherwise
//! both rerun: flows, the landing queue, the PR watch, the work ledger, the
//! kept trees and the trigger events. The rest of flowstore.ts (the flow
//! records themselves) is the flows module's.
//!
//! The lock is a whole file linked into place, so nobody reads it half
//! written: `{"pid":<pid>,"token":"<uuid>"}`, mode 0600, in a folder made
//! 0700. A lock whose process is gone is taken over, and so is one written
//! before the machine last booted, whatever holds its pid now. A lock under
//! this process's own pid counts as live only when its token is one this
//! process took (`held_here`), which tells a stale lock from before a
//! restart that reused the pid from a second server in the same process.

use crate::js::random_uuid;
use crate::pathx::join;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::io::Write as _;
use std::sync::{LazyLock, Mutex};

/// the lock's file name in the flows folder
pub const LOCK: &str = "owner.lock";

/// `flowsDir()`: the flows folder in a config dir.
pub fn flows_dir(config_dir: &str) -> String {
    join(config_dir, "flows")
}

/// the tokens of the locks this process holds
static HELD: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

fn held() -> std::sync::MutexGuard<'static, HashSet<String>> {
    HELD.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What taking the lock came to (`FlowsLock`).
#[derive(Debug)]
pub enum FlowsLock {
    /// this process holds the flows folder until it lets go
    Owner(Held),
    /// another canopy does, by its pid; 0 when the lock could not be taken
    /// and no holder could be named
    NotOwner { holder: i64 },
}

impl FlowsLock {
    pub fn owner(&self) -> bool {
        matches!(self, FlowsLock::Owner(_))
    }
}

/// A lock this process took. `release` lets it go; dropping it does not,
/// as a lock the TypeScript forgot to release stays until the process dies.
#[derive(Debug)]
pub struct Held {
    path: String,
    token: String,
    text: String,
}

impl Held {
    /// `releaseLock()`: the file removed when it is still ours; a lock
    /// another server took since is not ours to undo.
    pub fn release(&self) {
        held().remove(&self.token);
        if std::fs::read_to_string(&self.path).is_ok_and(|t| t == self.text) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// `readLock()`: the pid (a whole number above 0) and the token, or None.
fn read_lock(text: &str) -> Option<(i64, String)> {
    let v: Value = serde_json::from_str(text).ok()?;
    let pid = v.get("pid")?.as_f64()?;
    let token = v.get("token")?.as_str()?;
    (pid.fract() == 0.0 && pid > 0.0 && pid < 9_007_199_254_740_992.0)
        .then(|| (pid as i64, token.to_string()))
}

/// `alive()`: the process is there, whether or not it is ours to signal.
pub fn alive(pid: i64) -> bool {
    let Some(p) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    else {
        return false;
    };
    match rustix::process::test_kill_process(p) {
        Ok(()) => true,
        // refused means the process is there, just not ours to signal
        Err(e) => e == rustix::io::Errno::PERM,
    }
}

/// `os.uptime()` in seconds: `/proc/uptime` on Linux, the kernel's boot
/// time on a Mac.
fn uptime() -> f64 {
    if let Ok(text) = std::fs::read_to_string("/proc/uptime") {
        return text
            .split_whitespace()
            .next()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0.0);
    }
    // "{ sec = 1764300000, usec = 12345 } Fri Nov 28 ..."
    let out = std::process::Command::new("sysctl")
        .args(["-n", "kern.boottime"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let sec = out
        .split("sec = ")
        .nth(1)
        .and_then(|s| s.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|s| s.parse::<f64>().ok());
    match sec {
        Some(s) => (now_ms() / 1000.0 - s).max(0.0),
        None => 0.0,
    }
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_millis() as f64)
}

/// `bootedAt()`: when this machine booted, give or take a minute (the
/// uptime clock and the wall clock drift apart, so the minute keeps a lock
/// from this boot from looking older than it).
pub fn booted_at() -> f64 {
    now_ms() - uptime() * 1000.0 - 60_000.0
}

fn mtime_ms(path: &str) -> f64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

fn make_dir(dir: &str) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

fn write_private(path: &str, text: &str) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(text.as_bytes())
}

/// `lockFlows()`: takes the flows folder `dir` for this process, made
/// exclusively, taken over when the process that made it is gone or it was
/// written before `booted`. Three tries, as the TypeScript gives it.
pub fn lock_flows(dir: &str, booted: f64) -> std::io::Result<FlowsLock> {
    make_dir(dir)?;
    let path = join(dir, LOCK);
    let token = random_uuid();
    let text = json!({ "pid": std::process::id(), "token": token }).to_string();
    let tmp = format!("{path}.{token}");
    write_private(&tmp, &text)?;
    let out = (|| {
        let mut holder = 0;
        for _ in 0..3 {
            match std::fs::hard_link(&tmp, &path) {
                Ok(()) => {
                    held().insert(token.clone());
                    return Ok(FlowsLock::Owner(Held {
                        path: path.clone(),
                        token: token.clone(),
                        text: text.clone(),
                    }));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
            let lock = read_lock(&std::fs::read_to_string(&path).unwrap_or_default());
            let this_boot = mtime_ms(&path) >= booted;
            let live = lock.as_ref().is_some_and(|(pid, token)| {
                this_boot
                    && if *pid == i64::from(std::process::id()) {
                        held().contains(token)
                    } else {
                        alive(*pid)
                    }
            });
            if let (Some((pid, _)), true) = (&lock, live) {
                return Ok(FlowsLock::NotOwner { holder: *pid });
            }
            // a server that is gone left it (or it is no lock at all): take it over
            holder = lock.map_or(0, |(pid, _)| pid);
            let _ = std::fs::remove_file(&path);
        }
        Ok(FlowsLock::NotOwner { holder })
    })();
    let _ = std::fs::remove_file(&tmp);
    out
}

/// Whether the lock in `config_dir`'s flows folder is one this process
/// holds: its pid is ours and its token one this process took.
pub fn held_here(config_dir: &str) -> bool {
    let path = join(&flows_dir(config_dir), LOCK);
    let Some((pid, token)) = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| read_lock(&t))
    else {
        return false;
    };
    pid == i64::from(std::process::id()) && held().contains(&token)
}

/// Whether some canopy other than this process may hold the lock in
/// `config_dir`: the file is there and is not ours.
pub fn held_elsewhere(config_dir: &str) -> bool {
    std::path::Path::new(&join(&flows_dir(config_dir), LOCK)).exists() && !held_here(config_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> (tempfile::TempDir, String) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("flows").to_str().unwrap().to_string();
        (d, p)
    }

    fn not_owner(l: &FlowsLock) -> Option<i64> {
        match l {
            FlowsLock::NotOwner { holder } => Some(*holder),
            FlowsLock::Owner(_) => None,
        }
    }

    /// A pid no process has: a child's, once it has been reaped.
    fn dead_pid() -> i64 {
        let mut c = std::process::Command::new("true").spawn().unwrap();
        let pid = c.id();
        c.wait().unwrap();
        i64::from(pid)
    }

    fn put(dir: &str, text: &str) -> String {
        std::fs::create_dir_all(dir).unwrap();
        let path = join(dir, LOCK);
        std::fs::write(&path, text).unwrap();
        path
    }

    fn age(path: &str, ms: f64) {
        let f = std::fs::File::options().write(true).open(path).unwrap();
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_millis((now_ms() - ms) as u64);
        f.set_modified(t).unwrap();
    }

    #[test]
    fn one_holder_at_a_time_in_this_process_too_until_it_lets_go() {
        let (_d, dir) = dir();
        let first = lock_flows(&dir, booted_at()).unwrap();
        assert!(first.owner());
        let second = lock_flows(&dir, booted_at()).unwrap();
        assert_eq!(not_owner(&second), Some(i64::from(std::process::id())));
        if let FlowsLock::Owner(h) = &first {
            h.release();
        }
        let third = lock_flows(&dir, booted_at()).unwrap();
        assert!(third.owner());
        if let FlowsLock::Owner(h) = &third {
            h.release();
        }
        assert!(!std::path::Path::new(&join(&dir, LOCK)).exists());
        // and no temp file is left beside it
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn a_lock_held_by_a_live_process_is_left_alone() {
        let (_d, dir) = dir();
        // pid 1 is always up, and signalling it is refused, which still says alive
        put(&dir, r#"{"pid":1,"token":"theirs"}"#);
        assert_eq!(not_owner(&lock_flows(&dir, booted_at()).unwrap()), Some(1));
    }

    #[test]
    fn a_lock_a_dead_process_left_is_taken_over() {
        let (_d, dir) = dir();
        put(&dir, &format!(r#"{{"pid":{},"token":"gone"}}"#, dead_pid()));
        let lock = lock_flows(&dir, booted_at()).unwrap();
        assert!(lock.owner());
        if let FlowsLock::Owner(h) = &lock {
            h.release();
        }
    }

    #[test]
    fn a_lock_under_this_pid_that_this_process_never_took_is_a_stale_one_from_before() {
        let (_d, dir) = dir();
        // a restarted container can hand canopy the pid its last run had
        put(
            &dir,
            &format!(r#"{{"pid":{},"token":"from-before"}}"#, std::process::id()),
        );
        let lock = lock_flows(&dir, booted_at()).unwrap();
        assert!(lock.owner());
        if let FlowsLock::Owner(h) = &lock {
            h.release();
        }
    }

    #[test]
    fn a_lock_from_before_the_machine_booted_is_taken_over_whoever_has_its_pid_now() {
        let (_d, dir) = dir();
        // pid 1 is up, but the lock is older than the boot, so not its
        let path = put(&dir, r#"{"pid":1,"token":"last-boot"}"#);
        age(&path, 3_600_000.0);
        let lock = lock_flows(&dir, now_ms() - 60_000.0).unwrap();
        assert!(lock.owner());
        if let FlowsLock::Owner(h) = &lock {
            h.release();
        }
    }

    #[test]
    fn a_live_holders_lock_from_this_boot_is_left_alone() {
        let (_d, dir) = dir();
        put(&dir, r#"{"pid":1,"token":"theirs"}"#);
        assert_eq!(
            not_owner(&lock_flows(&dir, now_ms() - 3_600_000.0).unwrap()),
            Some(1)
        );
    }

    #[test]
    fn letting_go_leaves_a_lock_someone_else_took_since_alone() {
        let (_d, dir) = dir();
        let lock = lock_flows(&dir, booted_at()).unwrap();
        let path = put(&dir, r#"{"pid":1,"token":"theirs"}"#);
        if let FlowsLock::Owner(h) = &lock {
            h.release();
        }
        assert!(std::path::Path::new(&path).exists());
    }

    #[test]
    fn the_lock_is_a_private_file_in_a_private_folder_written_as_the_typescript_writes_it() {
        use std::os::unix::fs::PermissionsExt as _;
        let d = tempfile::tempdir().unwrap();
        let config = d.path().to_str().unwrap().to_string();
        let dir = flows_dir(&config);
        assert!(!held_elsewhere(&config));
        let lock = lock_flows(&dir, booted_at()).unwrap();
        let path = join(&dir, LOCK);
        let text = std::fs::read_to_string(&path).unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            text,
            format!(
                r#"{{"pid":{},"token":"{}"}}"#,
                std::process::id(),
                v["token"].as_str().unwrap()
            )
        );
        let mode = |p: &str| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&dir), 0o700);
        assert!(held_here(&config));
        assert!(!held_elsewhere(&config));
        if let FlowsLock::Owner(h) = &lock {
            h.release();
        }
        put(&dir, r#"{"pid":1,"token":"theirs"}"#);
        assert!(held_elsewhere(&config));
    }
}
