//! Directory picker listings (`src/core/browse.ts`).
//!
//! A listing is deliberately smaller than a scan: it reports only immediate
//! child folders and whether each one contains a `.git` entry.  Local paths
//! are resolved lexically like Node's `path.resolve`; remote paths are read
//! through the same POSIX shell command over SSH that the Bun server uses.

use crate::exec::{ExecOptions, ExecResult, on_host};
use crate::host::tilde_quote;
use crate::pathx::{dirname, js_trim, resolve};
use icu_collator::{
    Collator, CollatorBorrowed,
    options::{CollatorOptions, Strength},
};
use serde::{Deserialize, Serialize, Serializer};
#[cfg(test)]
use std::future::Future;
use std::{cmp::Ordering, sync::LazyLock};

/// Options for a directory listing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BrowseOptions {
    /// Include dot-folders (but never `.` or `..`).
    pub hidden: bool,
}

/// A decoded name normally contains Unicode text. A malformed SSH output
/// line can leave a leading low surrogate when JS removes its two-unit tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListingName {
    tail: String,
    low: Option<u16>,
}

impl From<String> for ListingName {
    fn from(tail: String) -> Self {
        Self { tail, low: None }
    }
}
impl From<&str> for ListingName {
    fn from(text: &str) -> Self {
        Self::from(text.to_owned())
    }
}

impl Serialize for ListingName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(low) = self.low {
            let units: Vec<_> = std::iter::once(low)
                .chain(self.tail.encode_utf16())
                .collect();
            crate::jsjson::quote_units(&units).serialize(serializer)
        } else {
            serializer.serialize_str(&self.tail)
        }
    }
}

impl<'de> Deserialize<'de> for ListingName {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let raw = Box::<serde_json::value::RawValue>::deserialize(deserializer)?;
        match serde_json::from_str::<String>(raw.get()) {
            Ok(text) => Ok(text.into()),
            Err(err) => {
                let text = raw.get();
                let escaped = text.strip_prefix("\"\\u").and_then(|s| s.get(..4));
                let low = escaped
                    .and_then(|digits| u16::from_str_radix(digits, 16).ok())
                    .filter(|v| (0xdc00..=0xdfff).contains(v))
                    .ok_or_else(|| D::Error::custom(err))?;
                let tail =
                    serde_json::from_str(&format!("\"{}", &text[7..])).map_err(D::Error::custom)?;
                Ok(Self {
                    low: Some(low),
                    tail,
                })
            }
        }
    }
}

impl ListingName {
    fn compare(&self, other: &Self) -> Ordering {
        static WORDS: LazyLock<CollatorBorrowed<'static>> = LazyLock::new(|| {
            Collator::try_new(Default::default(), Default::default())
                .expect("compiled root collator")
        });
        // ICU4C gives unpaired surrogates their own implicit weights just
        // before U+E000. ICU4X replaces them with U+FFFD, so compare their
        // leading unit separately before comparing the remaining text.
        static PRIMARY: LazyLock<CollatorBorrowed<'static>> = LazyLock::new(|| {
            let mut options = CollatorOptions::default();
            options.strength = Some(Strength::Primary);
            Collator::try_new(Default::default(), options).expect("compiled root collator")
        });
        let against_low = |text: &str| match PRIMARY.compare(text, "\u{e000}") {
            Ordering::Less => Ordering::Less,
            _ => Ordering::Greater,
        };
        match (self.low, other.low) {
            (None, None) => WORDS.compare(&self.tail, &other.tail),
            (Some(a), Some(b)) => a
                .cmp(&b)
                .then_with(|| WORDS.compare(&self.tail, &other.tail)),
            (None, Some(_)) => against_low(&self.tail),
            (Some(_), None) => against_low(&other.tail).reverse(),
        }
    }
}

/// One immediate child shown by the directory picker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListingDir {
    pub name: ListingName,
    pub repo: bool,
}

/// The folder and its immediate child folders.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listing {
    pub path: String,
    pub parent: Option<String>,
    pub dirs: Vec<ListingDir>,
}

/// Why a remote listing failed.  SSH connection failures are a 502; a
/// command that ran and refused the folder is a 400 at the HTTP layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowseError {
    Ssh { host: String, message: String },
    Request(String),
}

fn home_dir() -> String {
    std::env::var("HOME").unwrap_or_else(|_| "/".into())
}

/// `~` and `~/x` as the local home, else the path as given.
pub fn expand_home(path: &str) -> String {
    if path.is_empty() || path == "~" {
        home_dir()
    } else if let Some(rest) = path.strip_prefix("~/") {
        crate::pathx::join(&home_dir(), rest)
    } else {
        path.to_string()
    }
}

fn parent_of(path: &str) -> Option<String> {
    (path != "/").then(|| dirname(path))
}

/// List immediate local child folders, following directory symlinks as the
/// Node `Dirent` plus `stat` implementation does.
pub async fn browse_local(path: &str, opts: BrowseOptions) -> Result<Listing, String> {
    let absolute = resolve(&expand_home(path));
    let metadata = tokio::fs::metadata(&absolute).await.ok();
    if !metadata.is_some_and(|m| m.is_dir()) {
        return Err(format!("not a folder: {absolute}"));
    }

    let mut entries = tokio::fs::read_dir(&absolute)
        .await
        .map_err(|error| error.to_string())?;
    let mut dirs = Vec::new();
    while let Some(entry) = entries
        .next_entry()
        .await
        .map_err(|error| error.to_string())?
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !opts.hidden && name.starts_with('.') {
            continue;
        }
        let entry_path = entry.path();
        let file_type = entry.file_type().await.map_err(|error| error.to_string())?;
        let is_dir = file_type.is_dir()
            || (file_type.is_symlink()
                && tokio::fs::metadata(&entry_path)
                    .await
                    .is_ok_and(|metadata| metadata.is_dir()));
        if !is_dir {
            continue;
        }
        let repo = tokio::fs::metadata(entry_path.join(".git")).await.is_ok();
        dirs.push(ListingDir {
            name: name.into(),
            repo,
        });
    }
    dirs.sort_by(|a, b| a.name.compare(&b.name));
    Ok(Listing {
        path: absolute.clone(),
        parent: parent_of(&absolute),
        dirs,
    })
}

/// Build the one POSIX shell command used for a remote listing.
pub fn browse_command(path: &str, opts: BrowseOptions) -> Vec<String> {
    let loop_body = if opts.hidden {
        "for d in */ .*/; do d=${d%/}; case $d in .|..) continue;; esac; "
    } else {
        "for d in */; do d=${d%/}; "
    };
    let loop_body = format!(
        "{loop_body}[ -d \"$d\" ] || continue; if [ -e \"$d/.git\" ]; then printf \"r %s\\n\" \"$d\"; else printf \"d %s\\n\" \"$d\"; fi; done"
    );
    vec![
        "sh".into(),
        "-c".into(),
        format!("cd {} && pwd -P && {loop_body}", tilde_quote(path)),
    ]
}

/// Parse the path-first, `r`/`d`-line protocol from a local or remote shell.
pub fn parse_browse(text: &str) -> Result<Listing, String> {
    let mut lines = text.split('\n');
    let path = js_trim(lines.next().unwrap_or("")).to_string();
    if !path.starts_with('/') {
        return Err("could not read the folder".into());
    }
    let mut dirs = Vec::new();
    for line in lines {
        let mut chars = line.chars();
        let Some(kind) = chars.next() else {
            continue;
        };
        if !matches!(kind, 'r' | 'd') {
            continue;
        }
        // Bun uses `line.slice(2)` without checking the separator.  Count
        // UTF-16 units here too; a malformed separator must not change the
        // wire-compatible remainder.
        let Some(separator) = chars.next() else {
            continue;
        };
        let tail = chars.as_str().to_owned();
        let mut units = [0; 2];
        let low = separator.encode_utf16(&mut units).get(1).copied();
        if low.is_some() || !tail.is_empty() {
            dirs.push(ListingDir {
                name: ListingName { tail, low },
                repo: kind == 'r',
            });
        }
    }
    dirs.sort_by(|a, b| a.name.compare(&b.name));
    Ok(Listing {
        parent: parent_of(&path),
        path,
        dirs,
    })
}

fn remote_result(host: &str, path: &str, result: ExecResult) -> Result<Listing, BrowseError> {
    if result.code == 255 {
        let stderr = js_trim(&result.stderr);
        return Err(BrowseError::Ssh {
            host: host.to_string(),
            message: if stderr.is_empty() {
                "connection failed".into()
            } else {
                stderr.to_string()
            },
        });
    }
    if result.code != 0 {
        let stderr = js_trim(&result.stderr);
        return Err(BrowseError::Request(if stderr.is_empty() {
            format!("not a folder: {path}")
        } else {
            stderr.to_string()
        }));
    }
    parse_browse(&result.stdout).map_err(BrowseError::Request)
}

/// List an SSH folder through the shared host executor.
pub async fn browse_remote(
    host: &str,
    path: &str,
    opts: BrowseOptions,
) -> Result<Listing, BrowseError> {
    let command = browse_command(path, opts);
    let result = on_host(
        Some(host),
        &command,
        &ExecOptions {
            timeout_ms: Some(20_000),
            ..ExecOptions::default()
        },
    )
    .await;
    remote_result(host, path, result)
}

#[cfg(test)]
async fn browse_remote_fake<F, Fut>(
    host: &str,
    path: &str,
    opts: BrowseOptions,
    run: F,
) -> Result<Listing, BrowseError>
where
    F: FnOnce(Vec<String>, ExecOptions) -> Fut,
    Fut: Future<Output = ExecResult>,
{
    let result = run(
        browse_command(path, opts),
        ExecOptions {
            timeout_ms: Some(20_000),
            ..ExecOptions::default()
        },
    )
    .await;
    remote_result(host, path, result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::exec;
    use std::os::unix::fs::symlink;
    use tempfile::tempdir;

    async fn mkdir(path: &std::path::Path) {
        tokio::fs::create_dir_all(path).await.unwrap();
    }

    async fn fixture() -> tempfile::TempDir {
        let root = tempdir().unwrap();
        mkdir(&root.path().join("b-repo/.git")).await;
        mkdir(&root.path().join("a-plain")).await;
        mkdir(&root.path().join(".hidden")).await;
        mkdir(&root.path().join(".dotrepo/.git")).await;
        symlink(root.path().join("b-repo"), root.path().join("c-link")).unwrap();
        tokio::fs::write(root.path().join("file.txt"), "x")
            .await
            .unwrap();
        root
    }

    #[tokio::test]
    async fn local_listing_matches_bun_for_hidden_dirs_links_and_errors() {
        let root = fixture().await;
        let root_path = root.path().to_str().unwrap();
        assert_eq!(
            browse_local(root_path, BrowseOptions::default())
                .await
                .unwrap()
                .dirs,
            [
                ListingDir {
                    name: "a-plain".into(),
                    repo: false
                },
                ListingDir {
                    name: "b-repo".into(),
                    repo: true
                },
                ListingDir {
                    name: "c-link".into(),
                    repo: true
                },
            ]
        );
        assert_eq!(
            browse_local(root_path, BrowseOptions { hidden: true })
                .await
                .unwrap()
                .dirs,
            [
                ListingDir {
                    name: ".dotrepo".into(),
                    repo: true
                },
                ListingDir {
                    name: ".hidden".into(),
                    repo: false
                },
                ListingDir {
                    name: "a-plain".into(),
                    repo: false
                },
                ListingDir {
                    name: "b-repo".into(),
                    repo: true
                },
                ListingDir {
                    name: "c-link".into(),
                    repo: true
                },
            ]
        );
        assert_eq!(
            browse_local("/", BrowseOptions::default())
                .await
                .unwrap()
                .parent,
            None
        );
        assert_eq!(
            browse_local(
                &root.path().join("file.txt").to_string_lossy(),
                BrowseOptions::default()
            )
            .await
            .unwrap_err(),
            format!("not a folder: {}/file.txt", root_path)
        );
    }

    #[tokio::test]
    async fn remote_command_and_fake_ssh_round_trip_the_listing() {
        let root = fixture().await;
        let path = root.path().to_string_lossy().into_owned();
        let command = browse_command(&path, BrowseOptions { hidden: true });
        assert_eq!(&command[..2], ["sh", "-c"]);
        assert!(command[2].contains("for d in */ .*/;"));
        assert!(command[2].contains("case $d in .|..) continue;; esac"));
        let listing = browse_remote_fake(
            "fixture",
            &path,
            BrowseOptions { hidden: true },
            |command, options| async move { exec(&command, &options).await },
        )
        .await
        .unwrap();
        assert_eq!(
            listing.path,
            std::fs::canonicalize(&path)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        );
        assert_eq!(listing.dirs.len(), 5);
    }

    #[test]
    fn parser_and_remote_errors_match_bun() {
        assert_eq!(
            parse_browse("/home/me/dev\nr zeta\nd alpha\nr beta\n").unwrap(),
            Listing {
                path: "/home/me/dev".into(),
                parent: Some("/home/me".into()),
                dirs: vec![
                    ListingDir {
                        name: "alpha".into(),
                        repo: false
                    },
                    ListingDir {
                        name: "beta".into(),
                        repo: true
                    },
                    ListingDir {
                        name: "zeta".into(),
                        repo: true
                    },
                ],
            }
        );
        let split = parse_browse("\u{feff} /home/me/dev \nrxray\nd\u{1f600}name\n").unwrap();
        let wire = serde_json::to_string(&split).unwrap();
        assert_eq!(
            wire,
            r#"{"path":"/home/me/dev","parent":"/home/me","dirs":[{"name":"ray","repo":true},{"name":"\ude00name","repo":false}]}"#
        );
        assert_eq!(serde_json::from_str::<Listing>(&wire).unwrap(), split);
        assert_eq!(
            parse_browse("bash: cd: nope\n"),
            Err("could not read the folder".into())
        );
        assert_eq!(
            remote_result("mini", "/nope", ExecResult::fail(255, "")),
            Err(BrowseError::Ssh {
                host: "mini".into(),
                message: "connection failed".into()
            })
        );
        assert_eq!(
            remote_result(
                "mini",
                "/nope",
                ExecResult::fail(255, "\u{feff} no route \u{a0}")
            ),
            Err(BrowseError::Ssh {
                host: "mini".into(),
                message: "no route".into()
            })
        );
        assert_eq!(
            remote_result("mini", "/nope", ExecResult::fail(1, "")),
            Err(BrowseError::Request("not a folder: /nope".into()))
        );
    }
}
