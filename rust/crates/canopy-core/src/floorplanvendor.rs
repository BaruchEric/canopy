//! Pure helpers for `bun run floorplan:update` (`src/core/floorplanvendor.ts`),
//! shared with Archify and Understand-Anything vendor updaters: VENDOR.md pin
//! parsing and rewriting, release tag selection, three-way per-file planning,
//! text detection, URL discovery, and changelog headlines.

use regex::Regex;
use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;

/// Where canopy's copy of Floorplan comes from.
pub const FLOORPLAN_UPSTREAM: &str = "https://github.com/haydenschmitty/floorplan";

/// The upstream paths canopy keeps, as upstream lays them out.
pub const FLOORPLAN_KEPT: [&str; 3] = [
    ".claude-plugin/plugin.json",
    "LICENSE",
    "skills/floorplan",
];

/// Canopy's own files inside `lib/floorplan`, which a merge never touches.
pub const FLOORPLAN_OWN: [&str; 1] = ["VENDOR.md"];

/// The release and commit a vendored folder holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VendorPin {
    pub version: String,
    pub commit: String,
    /// The commit's date, `YYYY-MM-DD`.
    pub date: String,
}

static PIN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"at \*\*(\d+\.\d+\.\d+)\*\*, commit `([0-9a-f]{40})` \((\d{4}-\d{2}-\d{2})\)")
        .unwrap()
});

static VERSION_TRIPLE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d+)\.(\d+)\.(\d+)$").unwrap());

static RELEASE_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|--)v(\d+\.\d+\.\d+)$").unwrap());

static LS_REMOTE_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\trefs/tags/(.+)$").unwrap());

static ADDRESS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"https?://[^\s'"`<>)\]}]+"#).unwrap());

static CHANGELOG_HEAD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^## \[?(\d+\.\d+\.\d+)\b").unwrap());

static CHANGELOG_BULLET_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^- \*\*(.+?)\*\*").unwrap());

/// The pin in VENDOR.md's first paragraph, or `None` when the line is gone.
pub fn read_pin(vendor_md: &str) -> Option<VendorPin> {
    let caps = PIN_RE.captures(vendor_md)?;
    Some(VendorPin {
        version: caps.get(1)?.as_str().to_string(),
        commit: caps.get(2)?.as_str().to_string(),
        date: caps.get(3)?.as_str().to_string(),
    })
}

/// VENDOR.md with its pin moved to `pin`; errors when it has no pin line.
pub fn write_pin(vendor_md: &str, pin: &VendorPin) -> Result<String, String> {
    if !PIN_RE.is_match(vendor_md) {
        return Err("VENDOR.md has no line naming the release and commit".into());
    }
    let replacement = format!(
        "at **{}**, commit `{}` ({})",
        pin.version, pin.commit, pin.date
    );
    Ok(PIN_RE.replace(vendor_md, replacement.as_str()).into_owned())
}

/// A source file with its `export const <name> = "x.y.z";` set to `version`;
/// errors when the line is gone. Defaults `name` to `"FLOORPLAN_VERSION"` when
/// `None`.
pub fn write_version_const(
    source: &str,
    version: &str,
    name: Option<&str>,
) -> Result<String, String> {
    let name = name.unwrap_or("FLOORPLAN_VERSION");
    let pattern = format!(
        r#"(export const {} = ")(\d+\.\d+\.\d+)(";)"#,
        regex::escape(name)
    );
    let re = Regex::new(&pattern).map_err(|e| e.to_string())?;
    if !re.is_match(source) {
        return Err(format!("no {name} line to set"));
    }
    let replacement = format!("${{1}}{version}${{3}}");
    Ok(re.replace(source, replacement.as_str()).into_owned())
}

fn parts(version: &str) -> Option<(u64, u64, u64)> {
    let caps = VERSION_TRIPLE_RE.captures(version)?;
    Some((
        caps.get(1)?.as_str().parse().ok()?,
        caps.get(2)?.as_str().parse().ok()?,
        caps.get(3)?.as_str().parse().ok()?,
    ))
}

/// Negative when `a` is older than `b`, positive when newer, zero when equal.
pub fn compare_versions(a: &str, b: &str) -> i64 {
    let x = parts(a).unwrap_or((0, 0, 0));
    let y = parts(b).unwrap_or((0, 0, 0));
    if x.0 != y.0 {
        x.0 as i64 - y.0 as i64
    } else if x.1 != y.1 {
        x.1 as i64 - y.1 as i64
    } else {
        x.2 as i64 - y.2 as i64
    }
}

/// A release tag and the version it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub version: String,
}

/// The tag names in `git ls-remote --tags --refs` output.
pub fn release_tag_names(ls_remote: &str) -> Vec<String> {
    ls_remote
        .split('\n')
        .filter_map(|line| {
            LS_REMOTE_TAG_RE
                .captures(line.trim())
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().to_string())
        })
        .collect()
}

/// The newest release among tag names, or `None` when none names one.
pub fn newest_release(tags: &[&str]) -> Option<Release> {
    let mut best: Option<Release> = None;
    for tag in tags {
        let trimmed = tag.trim();
        let Some(version) = RELEASE_TAG_RE
            .captures(trimmed)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str())
        else {
            continue;
        };
        if best
            .as_ref()
            .is_none_or(|b| compare_versions(version, &b.version) > 0)
        {
            best = Some(Release {
                tag: trimmed.to_string(),
                version: version.to_string(),
            });
        }
    }
    best
}

/// What a file needs from its bytes at `base`, in `ours`, and at `theirs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStep {
    Same,
    Add,
    Take,
    Remove,
    Keep,
    Merge,
    Conflict,
}

pub fn same_bytes(a: Option<&[u8]>, b: Option<&[u8]>) -> bool {
    a == b
}

pub fn plan_file(
    base: Option<&[u8]>,
    ours: Option<&[u8]>,
    theirs: Option<&[u8]>,
) -> FileStep {
    if same_bytes(ours, theirs) {
        return FileStep::Same;
    }
    if same_bytes(ours, base) {
        if theirs.is_none() {
            return FileStep::Remove;
        }
        return if ours.is_none() {
            FileStep::Add
        } else {
            FileStep::Take
        };
    }
    if same_bytes(base, theirs) {
        return FileStep::Keep;
    }
    if base.is_none() || ours.is_none() || theirs.is_none() {
        return FileStep::Conflict;
    }
    FileStep::Merge
}

/// Whether bytes look like text: no NUL in the first 8000, as git judges it.
pub fn is_text(bytes: &[u8]) -> bool {
    let end = bytes.len().min(8000);
    !bytes[..end].contains(&0)
}

/// The web addresses in a text, without trailing punctuation, each once (in
/// first-seen order, matching JS `Set` insertion order).
pub fn addresses_in(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for m in ADDRESS_RE.find_iter(text) {
        let cleaned = m
            .as_str()
            .trim_end_matches(['.', ',', ';', ':', '!', '?'])
            .to_string();
        if seen.insert(cleaned.clone()) {
            out.push(cleaned);
        }
    }
    out
}

/// The addresses `after` holds that `before` did not, sorted.
pub fn new_addresses<'a>(
    before: impl IntoIterator<Item = &'a str>,
    after: impl IntoIterator<Item = &'a str>,
) -> Vec<String> {
    let had: HashSet<&str> = before.into_iter().collect();
    let mut fresh = BTreeSet::new();
    for addr in after {
        if !had.contains(addr) {
            fresh.insert(addr.to_string());
        }
    }
    fresh.into_iter().collect()
}

/// The changelog's releases after `from` up to and including `to`, newest
/// first, each as its heading and the bold title of each bullet.
pub fn changelog_headlines(changelog: &str, from: &str, to: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut keep = false;
    for line in changelog.split('\n') {
        if let Some(version) = CHANGELOG_HEAD_RE
            .captures(line)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str())
        {
            keep = compare_versions(version, from) > 0 && compare_versions(version, to) <= 0;
            if keep {
                out.push(line.trim().to_string());
            }
            continue;
        }
        if !keep {
            continue;
        }
        if let Some(title) = CHANGELOG_BULLET_RE
            .captures(line)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str())
        {
            let trimmed = title
                .strip_suffix('.')
                .or_else(|| title.strip_suffix(':'))
                .unwrap_or(title);
            out.push(format!("  - {trimmed}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::floorplan::FLOORPLAN_VERSION;
    use crate::version::canopy_dir;
    use std::path::Path;

    #[test]
    fn reads_and_moves_the_pin_and_sets_floorplan_version() {
        let md = "This folder is Floorplan at **0.11.0**, commit `94f81b463b7617e06d873ac71323ce71644c8399` (2026-11-16). canopy uses it.";
        assert_eq!(
            read_pin(md),
            Some(VendorPin {
                version: "0.11.0".into(),
                commit: "94f81b463b7617e06d873ac71323ce71644c8399".into(),
                date: "2026-11-16".into(),
            })
        );
        assert_eq!(read_pin("no pin here"), None);

        let moved = write_pin(
            md,
            &VendorPin {
                version: "0.12.0".into(),
                commit: "a".repeat(40),
                date: "2026-12-01".into(),
            },
        )
        .unwrap();
        assert_eq!(
            read_pin(&moved),
            Some(VendorPin {
                version: "0.12.0".into(),
                commit: "a".repeat(40),
                date: "2026-12-01".into(),
            })
        );
        assert!(moved.ends_with("canopy uses it."));
        assert!(
            write_pin(
                "nothing",
                &VendorPin {
                    version: "1.0.0".into(),
                    commit: "a".repeat(40),
                    date: "2026-01-01".into(),
                }
            )
            .is_err()
        );

        assert_eq!(
            write_version_const(
                "x\nexport const FLOORPLAN_VERSION = \"0.11.0\";\ny",
                "0.12.1",
                None
            )
            .unwrap(),
            "x\nexport const FLOORPLAN_VERSION = \"0.12.1\";\ny"
        );
        assert!(write_version_const("const other = 1;", "1.0.0", None).is_err());

        let root = canopy_dir();
        let lib = Path::new(&root).join("lib/floorplan");
        let plugin: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(lib.join(".claude-plugin/plugin.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(plugin["version"], FLOORPLAN_VERSION);
        let vendor = std::fs::read_to_string(lib.join("VENDOR.md")).unwrap();
        assert_eq!(
            read_pin(&vendor).map(|p| p.version).as_deref(),
            Some(FLOORPLAN_VERSION)
        );
    }

    #[test]
    fn releases_compare_and_parse_tags() {
        assert!(compare_versions("0.9.0", "0.10.0") < 0);
        assert!(compare_versions("1.0.0", "0.99.9") > 0);
        assert_eq!(compare_versions("0.11.0", "0.11.0"), 0);
        assert_eq!(
            newest_release(&[
                "floorplan--v0.9.0",
                "floorplan--v0.11.0",
                "floorplan--v0.10.0",
                "something-else",
                "",
            ]),
            Some(Release {
                tag: "floorplan--v0.11.0".into(),
                version: "0.11.0".into(),
            })
        );
        assert_eq!(
            newest_release(&["v1.2.3", "v1.10.0"]),
            Some(Release {
                tag: "v1.10.0".into(),
                version: "1.10.0".into(),
            })
        );
        assert_eq!(newest_release(&["main", "nightly"]), None);

        let out = "044cab95fb898b9788c4bf0d8b1c0711c226dd92\trefs/tags/floorplan--v0.8.0\nfcb2740d0063060151a35c562a55d113e7d9296c\trefs/tags/floorplan--v0.9.0\n\n";
        assert_eq!(
            release_tag_names(out),
            vec!["floorplan--v0.8.0", "floorplan--v0.9.0"]
        );
    }

    #[test]
    fn plans_three_way_file_steps() {
        let a = Some(b"a".as_slice());
        let b = Some(b"b".as_slice());
        let c = Some(b"c".as_slice());
        assert_eq!(plan_file(a, a, a), FileStep::Same);
        assert_eq!(plan_file(a, a, b), FileStep::Take);
        assert_eq!(plan_file(None, None, b), FileStep::Add);
        assert_eq!(plan_file(a, a, None), FileStep::Remove);
        assert_eq!(plan_file(a, None, None), FileStep::Same);

        assert_eq!(plan_file(a, b, a), FileStep::Keep);
        assert_eq!(plan_file(a, b, b), FileStep::Same);
        assert_eq!(plan_file(a, b, c), FileStep::Merge);

        assert_eq!(plan_file(a, b, None), FileStep::Conflict);
        assert_eq!(plan_file(a, None, c), FileStep::Conflict);
        assert_eq!(plan_file(None, b, c), FileStep::Conflict);
        assert_eq!(plan_file(a, None, a), FileStep::Keep);
    }

    #[test]
    fn text_addresses_and_changelog_headlines_match_bun() {
        assert!(is_text(b"plain"));
        assert!(!is_text(&[0x89, 0x50, 0, 1]));

        assert_eq!(
            addresses_in(
                "see https://example.com/a. and 'http://x.test/b?c=1', (https://y.test)"
            ),
            vec![
                "https://example.com/a",
                "http://x.test/b?c=1",
                "https://y.test",
            ]
        );
        assert_eq!(
            new_addresses(
                ["https://a.test"],
                ["https://b.test", "https://a.test", "https://b.test"]
            ),
            vec!["https://b.test"]
        );

        let log = [
            "# Changelog",
            "",
            "## 0.12.0 (2026-12-01)",
            "",
            "- **New thing:** long words",
            "  - **nested:** not a headline",
            "- **Other fix** more words",
            "",
            "## 0.11.0 (2026-11-16)",
            "",
            "- **Old thing:** words",
        ]
        .join("\n");
        assert_eq!(
            changelog_headlines(&log, "0.11.0", "0.12.0"),
            vec!["## 0.12.0 (2026-12-01)", "  - New thing", "  - Other fix"]
        );
        assert!(changelog_headlines(&log, "0.12.0", "0.12.0").is_empty());
    }
}
