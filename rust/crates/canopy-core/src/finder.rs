//! Git file lists, directory entries and bounded file reads, on this machine or over SSH.
use crate::exec::{ExecOptions, ExecResult, git, on_host};
use crate::host::{parse_locator, tilde_quote};
use crate::pathx::{js_sorted_unique, js_trim};
use base64::Engine as _;
use serde_json::{Value, json};
use std::fmt;
use std::path::Path;
use std::time::SystemTime;

/// A refusal with the HTTP status the route answers with (`FinderError` in
/// `src/core/finder.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinderError {
    pub status: u16,
    pub message: String,
}

impl FinderError {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

impl fmt::Display for FinderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for FinderError {}

pub fn safe_rel(path: &str) -> Option<&str> {
    (!path.contains(['\0', '\\']) && path.split('/').all(|p| !matches!(p, "" | "." | "..")))
        .then_some(path)
}

pub const RAW_MAX: u64 = 200 * 1024 * 1024;
const REMOTE_MAX: u64 = 25 * 1024 * 1024;

pub async fn list_files(repo: &str) -> Result<Value, FinderError> {
    let r = git(
        repo,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    )
    .await;
    if r.code != 0 {
        return Err(FinderError::new(500, reason(&r, "git ls-files failed")));
    }
    Ok(parse_files(&r.stdout, 50_000))
}

fn parse_files(out: &str, limit: usize) -> Value {
    let mut files = js_sorted_unique(
        out.split('\0')
            .filter(|p| !p.is_empty())
            .map(String::from)
            .collect(),
    );
    let truncated = files.len() > limit;
    files.truncate(limit);
    json!({"files":files,"truncated":truncated})
}

fn reason<'a>(r: &'a ExecResult, fallback: &'a str) -> &'a str {
    let words = js_trim(&r.stderr);
    if words.is_empty() { fallback } else { words }
}

async fn script(
    host: Option<&str>,
    root: &str,
    script: &str,
    rel: &str,
    timeout: u64,
) -> ExecResult {
    let cmd = format!(
        "cd {} 2>/dev/null || exit 3\ntop=$(pwd -P)\n{script}",
        tilde_quote(root)
    );
    on_host(
        host,
        &["sh", "-c", &cmd, "sh", rel],
        &ExecOptions {
            timeout_ms: Some(timeout),
            ..Default::default()
        },
    )
    .await
}

fn ssh_failure(r: &ExecResult, host: &str) -> FinderError {
    FinderError::new(
        502,
        format!("ssh {host}: {}", reason(r, "connection failed")),
    )
}

pub async fn list_dir(repo: &str, rel: &str) -> Result<Value, FinderError> {
    if !rel.is_empty() && safe_rel(rel).is_none() {
        return Err(FinderError::new(
            400,
            "path must be a folder's path from the repo's root",
        ));
    }
    let loc = parse_locator(repo);
    let host = loc.host.as_deref();
    let r = script(
        host,
        &loc.path,
        r#"if [ -n "$1" ]; then cd "./$1" 2>/dev/null || exit 4; fi
here=$(pwd -P)
case "$here" in "$top"|"$top"/*) ;; *) exit 5 ;; esac
for f in * .[!.]* ..?*; do
  [ -e "$f" ] || [ -L "$f" ] || continue
  [ "$here" = "$top" ] && [ "$f" = .git ] && continue
  if [ -d "$f" ]; then printf 'd/%s\0' "$f"; else printf 'f/%s\0' "$f"; fi
done"#,
        rel,
        30000,
    )
    .await;
    match r.code {
        0 => Ok(parse_dir(&r.stdout, 5_000)),
        3 => Err(FinderError::new(404, format!("no folder at {}", loc.path))),
        4 => Err(FinderError::new(404, format!("no folder at {rel}"))),
        5 => Err(FinderError::new(
            403,
            format!("{rel} leads outside the repo"),
        )),
        255 if host.is_some() => Err(ssh_failure(&r, host.unwrap())),
        _ => Err(FinderError::new(
            500,
            reason(
                &r,
                &format!(
                    "could not list {}",
                    if rel.is_empty() { "the repo" } else { rel }
                ),
            ),
        )),
    }
}

#[derive(Debug)]
pub enum RawBody {
    Local(tokio::fs::File),
    Remote(Vec<u8>),
}
#[derive(Debug)]
pub struct RawFile {
    pub body: RawBody,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

fn too_big(rel: &str, size: u64, max: f64) -> FinderError {
    FinderError::new(
        413,
        format!(
            "{rel} is {size} bytes, more than the {} this view reads",
            crate::js::number_string(max)
        ),
    )
}

fn local(root: &str, rel: &str, max: f64) -> Result<RawFile, FinderError> {
    use rustix::fs::{Mode, OFlags, open, openat};
    let top = std::fs::canonicalize(root)
        .map_err(|_| FinderError::new(404, format!("no folder at {root}")))?;
    let missing = || FinderError::new(404, format!("no file at {rel}"));
    let target = std::fs::canonicalize(top.join(rel)).map_err(|_| missing())?;
    let outside = || FinderError::new(403, format!("{rel} leads outside the repo"));
    let inside = target.strip_prefix(&top).map_err(|_| outside())?;
    if inside.as_os_str().is_empty() {
        return Err(outside());
    }
    // Pin each directory while opening the canonical member. Replacing a
    // directory or file with a symlink cannot redirect the subsequent read.
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let mut dir = open(&top, flags | OFlags::DIRECTORY, Mode::empty()).map_err(|_| missing())?;
    let mut parts = inside.components().peekable();
    while let Some(part) = parts.next() {
        let additional = if parts.peek().is_some() {
            OFlags::DIRECTORY
        } else {
            OFlags::NONBLOCK
        };
        dir = openat(
            &dir,
            Path::new(part.as_os_str()),
            flags | additional,
            Mode::empty(),
        )
        .map_err(|_| missing())?;
    }
    let file = std::fs::File::from(dir);
    let meta = file
        .metadata()
        .map_err(|e| FinderError::new(500, e.to_string()))?;
    if !meta.is_file() {
        return Err(FinderError::new(400, format!("{rel} is not a file")));
    }
    if meta.len() as f64 > max {
        return Err(too_big(rel, meta.len(), max));
    }
    Ok(RawFile {
        body: RawBody::Local(tokio::fs::File::from_std(file)),
        size: meta.len(),
        modified: meta.modified().ok(),
    })
}

pub async fn read_raw(repo: &str, rel: &str, max: f64) -> Result<RawFile, FinderError> {
    if safe_rel(rel).is_none() {
        return Err(FinderError::new(
            400,
            "path must be a file's path from the repo's root",
        ));
    }
    let loc = parse_locator(repo);
    let Some(host) = loc.host.as_deref() else {
        let rel = rel.to_owned();
        return tokio::task::spawn_blocking(move || {
            local(&loc.path, &rel, max.min(RAW_MAX as f64))
        })
        .await
        .map_err(|e| FinderError::new(500, e.to_string()))?;
    };
    let cap = max.min(REMOTE_MAX as f64);
    let body = raw_script(cap);
    let r = script(Some(host), &loc.path, &body, rel, 120000).await;
    match r.code {
        0 => {
            if let Some((_, encoded)) = r.stdout.split_once('\n') {
                let compact: Vec<u8> = encoded
                    .bytes()
                    .filter(|b| !b.is_ascii_whitespace())
                    .collect();
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(compact)
                    .map_err(|_| FinderError::new(500, format!("could not read {rel}")))?;
                if bytes.len() as f64 > cap {
                    return Err(too_big(rel, bytes.len() as u64, cap));
                }
                return Ok(RawFile {
                    size: bytes.len() as u64,
                    modified: None,
                    body: RawBody::Remote(bytes),
                });
            }
        }
        3 => {
            return Err(FinderError::new(
                404,
                format!("no folder at {} on {host}", loc.path),
            ));
        }
        4 => return Err(FinderError::new(404, format!("no file at {rel}"))),
        5 => {
            return Err(FinderError::new(
                403,
                format!("{rel} leads outside the repo"),
            ));
        }
        6 => return Err(too_big(rel, r.stdout.trim().parse().unwrap_or(0), cap)),
        255 => return Err(ssh_failure(&r, host)),
        _ => {}
    }
    Err(FinderError::new(
        500,
        reason(&r, &format!("could not read {rel}")),
    ))
}

fn raw_script(cap: f64) -> String {
    format!(
        r#"[ -f "./$1" ] || exit 4
p=$(realpath "./$1") || exit 4
case "$p" in "$top"/*) ;; *) exit 5 ;; esac
n=$(wc -c < "$p" | tr -d ' ')
echo "$n"
[ "$n" -le {} ] || exit 6
base64 < "$p""#,
        crate::js::number_string(cap)
    )
}

fn parse_dir(out: &str, limit: usize) -> Value {
    Value::Array(
        out.split('\0')
            .filter_map(|entry| {
                let (kind, name) = entry.split_once('/')?;
                (!name.is_empty() && matches!(kind, "d" | "f"))
                    .then(|| json!({"name":name,"dir":kind=="d"}))
            })
            .take(limit)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn safe_relative_paths() {
        for p in ["src/a.ts", ".env"] {
            assert_eq!(safe_rel(p), Some(p));
        }
        for p in [
            "",
            "/etc/passwd",
            "../x",
            "src/../../x",
            "a//b",
            "./a",
            "a\\b",
            "a\0b",
            "src/",
        ] {
            assert_eq!(safe_rel(p), None);
        }
    }

    #[test]
    fn file_and_folder_listings() {
        assert_eq!(
            parse_files("c\0b\0a\0b\0", 2),
            json!({"files":["a","b"],"truncated":true})
        );
        assert_eq!(
            parse_files("a\0b\0a\0", 2),
            json!({"files":["a","b"],"truncated":false})
        );
        assert_eq!(
            parse_dir("bogus\0f/\0d/src\0f/f\0", 2),
            json!([{"name":"src","dir":true},{"name":"f","dir":false}])
        );
    }
    #[tokio::test]
    async fn checkout_files_and_remote_script() {
        use std::{fs, os::unix::fs::symlink};
        use tokio::io::AsyncReadExt;
        let scratch = tempfile::tempdir().unwrap();
        let repo = scratch.path().join("repo");
        fs::create_dir_all(repo.join("src")).unwrap();
        let root = repo.to_str().unwrap();
        assert_eq!(git(root, &["init", "-q"]).await.code, 0);
        fs::write(repo.join(".gitignore"), ".env\n").unwrap();
        fs::write(repo.join(".env"), "ignored").unwrap();
        fs::write(repo.join("src/a"), b"\x00hi\xff").unwrap();
        fs::write(repo.join("tracked"), "kept").unwrap();
        assert_eq!(git(root, &["add", "tracked"]).await.code, 0);
        symlink(scratch.path(), repo.join("outside")).unwrap();
        symlink(repo.join("src/a"), repo.join("link")).unwrap();
        let files = list_files(root).await.unwrap();
        assert_eq!(
            files["files"],
            json!([".gitignore", "link", "outside", "src/a", "tracked"])
        );
        let dir = list_dir(root, "").await.unwrap();
        let dir = dir.as_array().unwrap();
        assert!(dir.contains(&json!({"name":".env","dir":false})));
        assert!(!dir.iter().any(|p| p["name"] == ".git"));
        assert_eq!(list_dir(root, "outside").await.unwrap_err().status, 403);
        assert_eq!(list_dir(root, "missing").await.unwrap_err().status, 404);
        let raw = read_raw(root, "link", 4.0).await.unwrap();
        assert_eq!(raw.size, 4);
        let RawBody::Local(mut f) = raw.body else {
            panic!("local file")
        };
        let mut bytes = Vec::new();
        f.read_to_end(&mut bytes).await.unwrap();
        assert_eq!(bytes, b"\x00hi\xff");
        for (rel, cap, status) in [
            ("outside", 100, 403),
            ("src", 100, 400),
            ("missing", 100, 404),
            ("link", 3, 413),
        ] {
            assert_eq!(
                read_raw(root, rel, cap as f64).await.unwrap_err().status,
                status
            );
        }
        fs::write(scratch.path().join("remote"), "elsewhere").unwrap();
        for (rel, cap, expected) in [
            ("link", 4, 0),
            ("outside/remote", 100, 5),
            ("link", 3, 6),
            ("missing", 100, 4),
        ] {
            let r = script(None, root, &raw_script(cap as f64), rel, 2000).await;
            assert_eq!(r.code, expected);
            if expected == 0 {
                assert_eq!(r.stdout.trim(), "4\nAGhp/w==");
            }
        }
    }
}
