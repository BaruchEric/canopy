//! Read and update only the configured keys of a sink file (core/sinks.ts).
pub mod dotenv;
pub use dotenv::{loose_dotenv, parse_dotenv, quote_dotenv};
mod json;
use crate::{
    exec::{ExecOptions, exec},
    pathx::js_cmp,
    secretcrypt::same_value,
    secretfile::mcp_env_path,
};
pub use json::{apply_json_keys, read_json_keys};
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, chown},
    path::Path,
};

pub fn read_keys(
    text: &str,
    format: &str,
    keys: &[String],
    notes: bool,
) -> Result<Vec<(String, Option<String>)>, String> {
    match format {
        "dotenv" => dotenv::read_dotenv(text, keys, notes),
        "json" => read_json_keys(text, keys),
        _ => Err("unknown sink format".into()),
    }
}

pub fn apply_keys(
    text: Option<&str>,
    format: &str,
    updates: &[(String, String)],
    notes: bool,
) -> Result<String, String> {
    match format {
        "dotenv" => dotenv::apply_dotenv(text, updates, notes),
        "json" => apply_json_keys(text, updates),
        _ => Err("unknown sink format".into()),
    }
}

pub fn decide_key(
    applied: Option<&str>,
    rotated: &str,
    file: Option<&str>,
    value: &str,
) -> &'static str {
    if file.is_some_and(|v| same_value(v, value)) {
        "same"
    } else if file.is_none() || applied.is_some_and(|s| js_cmp(s, rotated).is_lt()) {
        "write"
    } else {
        "drift"
    }
}

fn errno(e: &io::Error) -> &'static str {
    use rustix::io::Errno;
    match Errno::from_io_error(e) {
        Some(Errno::ACCESS) => "EACCES",
        Some(Errno::PERM) => "EPERM",
        Some(Errno::NOTDIR) => "ENOTDIR",
        Some(Errno::ISDIR) => "EISDIR",
        Some(Errno::LOOP) => "ELOOP",
        Some(Errno::NAMETOOLONG) => "ENAMETOOLONG",
        Some(Errno::IO) => "EIO",
        _ => "error",
    }
}

fn symlink_error(path: &Path) -> String {
    format!(
        "{} is a symlink; canopy writes only plain files",
        path.display()
    )
}

pub fn read_sink_file(path: &Path) -> Result<Option<String>, String> {
    let opts = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let mut f = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(opts.bits() as i32)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) if rustix::io::Errno::from_io_error(&e) == Some(rustix::io::Errno::LOOP) => {
            return Err(symlink_error(path));
        }
        Err(e) => return Err(format!("{} cannot be read ({})", path.display(), errno(&e))),
    };
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes)
        .map_err(|e| format!("{} cannot be read ({})", path.display(), errno(&e)))?;
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

/// Only a missing mcp-env folder is created. A root writer keeps the original owner's UID and GID.
pub fn write_sink_file(path: &Path, text: &str) -> Result<(), String> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let io_error = |e: io::Error| format!("{}: {e}", path.display());
    let as_root = rustix::process::getuid().is_root();
    let owner = match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => return Err(symlink_error(path)),
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => match fs::metadata(dir) {
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    && dir.file_name().is_some_and(|s| s == "mcp-env") =>
            {
                let parent =
                    fs::metadata(dir.parent().unwrap_or(Path::new("."))).map_err(io_error)?;
                match fs::DirBuilder::new().mode(0o700).create(dir) {
                    Ok(()) => {
                        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
                            .map_err(io_error)?;
                        if as_root {
                            chown(dir, Some(parent.uid()), Some(parent.gid())).map_err(io_error)?;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(io_error(e)),
                }
                fs::metadata(dir).map_err(io_error)?
            }
            result => result.map_err(io_error)?,
        },
        Err(e) => return Err(io_error(e)),
    };
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(io_error)?;
    tmp.write_all(text.as_bytes()).map_err(io_error)?;
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(io_error)?;
    if as_root {
        std::os::unix::fs::fchown(tmp.as_file(), Some(owner.uid()), Some(owner.gid()))
            .map_err(io_error)?;
    }
    tmp.persist(path).map_err(|e| io_error(e.error))?;
    Ok(())
}

pub async fn repo_refusal(path: &str, roots: &[String]) -> Option<String> {
    let inside = |root: &str| {
        path.strip_prefix(root).and_then(|tail| {
            if root.ends_with('/') {
                Some(tail)
            } else {
                tail.strip_prefix('/')
            }
        })
    };
    let (root, relative) = roots
        .iter()
        .filter_map(|root| inside(root).map(|tail| (root, tail)))
        .max_by_key(|(root, _)| crate::pathx::js_len(root))?;
    let r = exec(
        &["git", "-C", root, "check-ignore", "-q", relative],
        &ExecOptions {
            timeout_ms: Some(10_000),
            ..Default::default()
        },
    )
    .await;
    (r.code != 0)
        .then(|| format!("{path} is inside the repo {root} and git does not ignore it there"))
}

pub async fn mcp_ignore_refusal(home: &str, server: &str) -> Option<String> {
    repo_refusal(
        &mcp_env_path(home, server, false),
        &[crate::pathx::join(home, ".claude")],
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_sink_writes_keep_permissions_and_refuse_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("mcp-env/sample.env");
        assert_eq!(read_sink_file(&file).unwrap(), None);
        write_sink_file(&file, "A=sample\n").unwrap();
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o600);
        assert_eq!(
            fs::metadata(file.parent().unwrap()).unwrap().mode() & 0o777,
            0o700
        );
        write_sink_file(&file, "A=changed\n").unwrap();
        assert_eq!(
            read_sink_file(&file).unwrap().as_deref(),
            Some("A=changed\n")
        );
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert_eq!(read_sink_file(&link).unwrap_err(), symlink_error(&link));
        assert_eq!(
            write_sink_file(&link, "").unwrap_err(),
            symlink_error(&link)
        );
        assert!(write_sink_file(&dir.path().join("elsewhere/new"), "").is_err());
    }
    #[test]
    fn rotations_distinguish_drift_from_a_newer_stamp() {
        assert_eq!(decide_key(None, "2", Some("a"), "a"), "same");
        assert_eq!(decide_key(None, "2", None, "a"), "write");
        assert_eq!(decide_key(Some("1"), "2", Some("b"), "a"), "write");
        assert_eq!(decide_key(Some("2"), "2", Some("b"), "a"), "drift");
    }
}
