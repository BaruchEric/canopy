//! An image pasted or dropped into a browser shell (`src/core/paste.ts`). The
//! browser uploads the bytes, the server files them under `pastes/` in the
//! config dir (the volume the shells container shares) and the browser types
//! the saved path in, which Claude Code takes as an attached image.

use crate::js::slice_units;
use crate::pathx::{join, js_trim};
use crate::store::config_dir;
use crate::types::now_ms;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::time::UNIX_EPOCH;

/// The image types Claude Code reads, by the extension each is saved under.
pub const PASTE_TYPES: &[(&str, &str)] = &[
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/gif", "gif"),
    ("image/webp", "webp"),
];

/// The largest image the server takes (20 MiB).
pub const PASTE_MAX: usize = 20 * 1024 * 1024;

/// How long a pasted image is kept before the next paste clears it.
pub const PASTE_DAYS: u64 = 7;

/// File extension for a supported paste MIME type (ignoring parameters).
pub fn paste_ext(content_type: &str) -> Option<&'static str> {
    let mime = js_trim(content_type.split(';').next().unwrap_or("")).to_ascii_lowercase();
    PASTE_TYPES
        .iter()
        .find_map(|&(k, ext)| (k == mime).then_some(ext))
}

/// The file a paste of `content_type` into shell `term` at `now` is saved as,
/// or `None` for a type that is not an image Claude Code reads.
pub fn paste_name(term: &str, content_type: &str, now: i64) -> Option<String> {
    let ext = paste_ext(content_type)?;
    Some(format!("{}-{now}.{ext}", slice_units(term, 0, Some(8))))
}

/// The path as it is typed into the shell: bare when every character is safe,
/// else with a backslash ahead of each unsafe one, the way a Mac terminal
/// writes a dropped file.
pub fn paste_text(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '~') {
            out.push(c);
        } else {
            out.push('\\');
            out.push(c);
        }
    }
    out
}

/// A file entry inspected for paste expiration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteFile {
    pub name: String,
    pub mtime: i64,
}

/// The names among `files` older than `PASTE_DAYS` at `now`.
pub fn expired_pastes(files: &[PasteFile], now: i64) -> Vec<String> {
    let cut = now - (PASTE_DAYS as i64) * 24 * 60 * 60 * 1000;
    files
        .iter()
        .filter(|f| f.mtime < cut)
        .map(|f| f.name.clone())
        .collect()
}

/// Directory where pasted images are stored inside `config`.
pub fn paste_dir_in(config: &str) -> String {
    join(config, "pastes")
}

/// Directory where pasted images are stored (`<configDir>/pastes`).
pub fn paste_dir() -> String {
    paste_dir_in(&config_dir())
}

/// Writes the image under `<config>/pastes/` with mode `0600` (creating the
/// directory with mode `0700`) and answers its path, clearing out expired ones
/// first.
pub async fn save_paste_in(config: &str, name: &str, bytes: &[u8]) -> io::Result<String> {
    let dir = paste_dir_in(config);
    let name = name.to_string();
    let bytes = bytes.to_vec();
    tokio::task::spawn_blocking(move || save_paste_sync(&dir, &name, &bytes))
        .await
        .map_err(|e| io::Error::other(e.to_string()))?
}

/// Writes the image under `paste_dir()` and answers its path, clearing out
/// expired ones first.
pub async fn save_paste(name: &str, bytes: &[u8]) -> io::Result<String> {
    let cfg = config_dir();
    save_paste_in(&cfg, name, bytes).await
}

fn save_paste_sync(dir: &str, name: &str, bytes: &[u8]) -> io::Result<String> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)?;

    let now = now_ms();
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let fname = entry.file_name().to_string_lossy().into_owned();
        let mtime = fs::metadata(join(dir, &fname))
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(now);
        files.push(PasteFile { name: fname, mtime });
    }
    for expired in expired_pastes(&files, now) {
        let target = join(dir, &expired);
        match fs::remove_file(&target) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) if e.kind() == io::ErrorKind::IsADirectory => {
                let _ = fs::remove_dir_all(&target);
            }
            Err(_) => {}
        }
    }

    let path = join(dir, name);
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&path)?;
    file.write_all(bytes)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::time::{Duration, SystemTime};

    const ID: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn paste_name_uses_shell_time_and_extension() {
        assert_eq!(paste_name(ID, "image/png", 42).as_deref(), Some("01234567-42.png"));
        assert_eq!(paste_name(ID, "image/jpeg", 42).as_deref(), Some("01234567-42.jpg"));
        assert_eq!(
            paste_name(ID, "IMAGE/WEBP; charset=binary", 42).as_deref(),
            Some("01234567-42.webp")
        );
    }

    #[test]
    fn paste_name_refuses_unsupported_types() {
        assert_eq!(paste_name(ID, "image/svg+xml", 42), None);
        assert_eq!(paste_name(ID, "text/plain", 42), None);
        assert_eq!(paste_name(ID, "", 42), None);
    }

    #[test]
    fn paste_text_leaves_plain_path_bare_and_escapes_shell_chars() {
        assert_eq!(
            paste_text("/config/pastes/01234567-42.png"),
            "/config/pastes/01234567-42.png"
        );
        assert_eq!(
            paste_text("/Users/a b/it's.png"),
            "/Users/a\\ b/it\\'s.png"
        );
    }

    #[test]
    fn expired_pastes_names_files_older_than_a_week() {
        let day: i64 = 24 * 60 * 60 * 1000;
        let now = 100 * day;
        assert_eq!(
            expired_pastes(
                &[
                    PasteFile {
                        name: "old".into(),
                        mtime: now - 8 * day,
                    },
                    PasteFile {
                        name: "new".into(),
                        mtime: now - day,
                    },
                ],
                now
            ),
            vec!["old"]
        );
    }

    #[tokio::test]
    async fn save_paste_writes_private_bytes_and_clears_expired() {
        let scratch = tempfile::tempdir().unwrap();
        let dir = scratch.path().to_string_lossy().into_owned();

        save_paste_in(&dir, "first.png", &[1]).await.unwrap();
        let pdir = paste_dir_in(&dir);
        let old = join(&pdir, "first.png");
        let long_ago = SystemTime::now() - Duration::from_secs(8 * 24 * 60 * 60);
        File::open(&old).unwrap().set_modified(long_ago).unwrap();
        fs::write(join(&pdir, "recent.png"), b"x").unwrap();

        let path = save_paste_in(&dir, "second.png", &[7, 8, 9]).await.unwrap();
        assert_eq!(path, join(&join(&dir, "pastes"), "second.png"));
        assert_eq!(fs::read(&path).unwrap(), vec![7, 8, 9]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let mut names: Vec<String> = fs::read_dir(&pdir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["recent.png", "second.png"]);
    }
}
