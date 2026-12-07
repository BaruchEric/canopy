//! A file system error worded as Bun words it, for the routes that answer
//! one as their 500 and the CLI verbs that print one: `ELOOP: too many
//! symbolic links encountered, open '/path'`, libuv's code and words, then
//! the call and its path. Bun words its node:fs calls (`open`, `read`,
//! `realpath`, `rename`) and `Bun.spawn`'s `posix_spawn` the same way. An
//! error with no errno, or one not in the table, keeps Rust's words.

use rustix::io::Errno;

/// `O_NOFOLLOW | O_NONBLOCK` for `OpenOptionsExt::custom_flags`, so callers in
/// other workspace crates can open plain files without following symlinks or
/// blocking on a FIFO.
pub const OPEN_NOFOLLOW_NONBLOCK: i32 =
    (rustix::fs::OFlags::NOFOLLOW.bits() | rustix::fs::OFlags::NONBLOCK.bits()) as i32;

/// libuv's code and words for the errors a state file's read or write
/// meets.
fn uv(e: Errno) -> Option<(&'static str, &'static str)> {
    let table = [
        (Errno::NOENT, "ENOENT", "no such file or directory"),
        (Errno::ACCESS, "EACCES", "permission denied"),
        (Errno::PERM, "EPERM", "operation not permitted"),
        (Errno::LOOP, "ELOOP", "too many symbolic links encountered"),
        (Errno::ISDIR, "EISDIR", "illegal operation on a directory"),
        (Errno::NOTDIR, "ENOTDIR", "not a directory"),
        (Errno::MFILE, "EMFILE", "too many open files"),
        (Errno::NFILE, "ENFILE", "file table overflow"),
        (Errno::NOSPC, "ENOSPC", "no space left on device"),
        (Errno::DQUOT, "EDQUOT", "disk quota exceeded"),
        (Errno::ROFS, "EROFS", "read-only file system"),
        (Errno::EXIST, "EEXIST", "file already exists"),
        (Errno::NOTEMPTY, "ENOTEMPTY", "directory not empty"),
        (Errno::IO, "EIO", "i/o error"),
        (Errno::NAMETOOLONG, "ENAMETOOLONG", "name too long"),
        (Errno::XDEV, "EXDEV", "cross-device link not permitted"),
        (Errno::BUSY, "EBUSY", "resource busy or locked"),
    ];
    table
        .into_iter()
        .find(|(n, _, _)| *n == e)
        .map(|(_, code, words)| (code, words))
}

/// The error of `syscall` on `path` (`open`, `mkdir`), as Bun's message
/// says it. `path` empty leaves the path out, as Bun's `read` does.
pub fn bun_message(e: &std::io::Error, syscall: &str, path: &str) -> String {
    let Some((code, words)) = Errno::from_io_error(e).and_then(uv) else {
        return e.to_string();
    };
    if path.is_empty() {
        format!("{code}: {words}, {syscall}")
    } else {
        format!("{code}: {words}, {syscall} '{path}'")
    }
}

/// A rename's error: both paths, as Bun gives them.
pub fn bun_rename_message(e: &std::io::Error, from: &str, to: &str) -> String {
    let Some((code, words)) = Errno::from_io_error(e).and_then(uv) else {
        return e.to_string();
    };
    format!("{code}: {words}, rename '{from}' -> '{to}'")
}

/// What `Bun.spawn` throws, as `String(err)` prints it, when it cannot
/// start `argv0` in `cwd` with `path` as the child's PATH, or None when the
/// start would get as far as the program. A bare name is looked up first,
/// as `Bun.which` looks: no executable file by that name in a folder of
/// `path` is `Executable not found in $PATH`. Then a folder or a program
/// path that is not there is the `posix_spawn` ENOENT. A Rust spawn says
/// only "No such file or directory (os error 2)" for all three.
pub fn bun_spawn_refusal(argv0: &str, cwd: Option<&str>, path: Option<&str>) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    let runnable = |p: &std::path::Path| {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if !argv0.contains('/') {
        let found = path
            .unwrap_or_default()
            .split(':')
            .filter(|dir| !dir.is_empty())
            .any(|dir| runnable(&std::path::Path::new(dir).join(argv0)));
        if !found {
            return Some(format!("Error: Executable not found in $PATH: \"{argv0}\""));
        }
    }
    let missing = |p: &str| {
        std::fs::metadata(p)
            .err()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    };
    let gone = cwd.is_some_and(|d| !std::path::Path::new(d).is_dir() && missing(d))
        || (argv0.contains('/') && missing(argv0));
    if gone {
        return Some(format!(
            "Error: ENOENT: no such file or directory, posix_spawn '{argv0}'"
        ));
    }
    (argv0.contains('/') && !runnable(std::path::Path::new(argv0)))
        .then(|| format!("Error: EACCES: permission denied, posix_spawn '{argv0}'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Bun 1.4 printed through core/exec.ts for each, on macOS.
    #[test]
    fn a_spawn_that_cannot_start_reads_as_buns() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().to_str().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let tool = bin.join("tool");
        std::fs::write(&tool, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&tool, std::os::unix::fs::PermissionsExt::from_mode(0o644))
            .unwrap();
        let path = bin.to_str().unwrap();
        assert_eq!(
            bun_spawn_refusal("docker", Some(d), Some(path)),
            Some("Error: Executable not found in $PATH: \"docker\"".into())
        );
        // a file that is not executable is not found either, as Bun.which says
        assert_eq!(
            bun_spawn_refusal("tool", Some(d), Some(path)),
            Some("Error: Executable not found in $PATH: \"tool\"".into())
        );
        let named = tool.to_str().unwrap();
        assert_eq!(
            bun_spawn_refusal(named, Some(d), Some(path)),
            Some(format!(
                "Error: EACCES: permission denied, posix_spawn '{named}'"
            ))
        );
        std::fs::set_permissions(&tool, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        assert_eq!(bun_spawn_refusal("tool", Some(d), Some(path)), None);
        assert_eq!(bun_spawn_refusal(named, Some(d), Some(path)), None);
        // the lookup comes before the folder, as Bun's does
        let gone = format!("{d}/gone");
        assert_eq!(
            bun_spawn_refusal("docker", Some(&gone), Some(path)),
            Some("Error: Executable not found in $PATH: \"docker\"".into())
        );
        assert_eq!(
            bun_spawn_refusal("tool", Some(&gone), Some(path)),
            Some("Error: ENOENT: no such file or directory, posix_spawn 'tool'".into())
        );
        let absent = format!("{d}/bin/absent");
        assert_eq!(
            bun_spawn_refusal(&absent, Some(d), Some(path)),
            Some(format!(
                "Error: ENOENT: no such file or directory, posix_spawn '{absent}'"
            ))
        );
        assert_eq!(
            bun_spawn_refusal("sh", Some(d), Some("/usr/bin:/bin")),
            None
        );
    }

    /// What Bun 1.3 said for each, read off its errors on Linux.
    #[test]
    fn an_error_reads_as_buns() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("loop");
        std::os::unix::fs::symlink("loop", &link).unwrap();
        let e = std::fs::read(&link).unwrap_err();
        let p = link.to_str().unwrap();
        assert_eq!(
            bun_message(&e, "open", p),
            format!("ELOOP: too many symbolic links encountered, open '{p}'")
        );
        let e = std::fs::read(dir.path()).unwrap_err();
        assert_eq!(
            bun_message(&e, "read", ""),
            "EISDIR: illegal operation on a directory, read"
        );
        // writeFile on a folder, as `canopy helper` saves its token
        let e = std::fs::write(dir.path(), "t").unwrap_err();
        let d = dir.path().to_str().unwrap();
        assert_eq!(
            bun_message(&e, "open", d),
            format!("EISDIR: illegal operation on a directory, open '{d}'")
        );
        let e = std::fs::canonicalize(link.join("x")).unwrap_err();
        assert_eq!(
            bun_message(&e, "realpath", "/r"),
            "ELOOP: too many symbolic links encountered, realpath '/r'"
        );
        let e = std::io::Error::other("odd");
        assert_eq!(bun_message(&e, "open", "/x"), "odd");
    }
}
