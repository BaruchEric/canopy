//! The launcher's pure half (`src/core/launch.ts`): settings, build keys,
//! forge response parsing, asset selection and the target a release opens.
//! Downloads, checkouts and processes remain in the launcher integration.

use crate::js::to_fixed;
use crate::pathx::js_trim;
use regex::{Regex, RegexBuilder};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

/// A field as one line: line breaks become a space, then trimmed.
fn line(v: Option<&Value>) -> String {
    let Some(s) = v.and_then(Value::as_str) else {
        return String::new();
    };
    let mut out = String::with_capacity(s.len());
    let mut in_break = false;
    for c in s.chars() {
        if c == '\r' || c == '\n' {
            if !in_break {
                out.push(' ');
            }
            in_break = true;
        } else {
            out.push(c);
            in_break = false;
        }
    }
    js_trim(&out).to_string()
}

/// Settings from a body or a hand-edited config, field by field.  This keeps
/// the value-based API used by the store and server settings code.
pub fn normalize_launch(v: &Value) -> Value {
    let o = v.as_object();
    let f = |k: &str| line(o.and_then(|o| o.get(k)));
    json!({ "asset": f("asset"), "build": f("build"), "run": f("run"), "launch": f("launch") })
}

pub fn is_default_launch(l: &Value) -> bool {
    l.as_object().is_some_and(|o| {
        ["asset", "build", "run", "launch"]
            .iter()
            .all(|k| o.get(*k).and_then(Value::as_str) == Some(""))
    })
}

/// One short line for the menu: which of the four lines are set.
pub fn describe_launch(l: &Value) -> String {
    let Some(o) = l.as_object() else {
        return "defaults".into();
    };
    let set: Vec<&str> = ["build", "run", "asset", "launch"]
        .into_iter()
        .filter(|key| {
            o.get(*key)
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
        })
        .collect();
    if set.is_empty() {
        "defaults".into()
    } else {
        set.join(" · ")
    }
}

/// `{file}` in a launch line, quoted for the shell it will run in.
pub fn fill_launch(template: &str, file: &str) -> String {
    let quoted = crate::host::shell_quote(file);
    // Keep the replacement literal. JavaScript's replacement-string form
    // treats `$&`, `$`` and `$'` specially, which would corrupt a pathname;
    // the Rust port preserves every pathname byte after shell quoting.
    template.replace("{file}", &quoted)
}

/// The build reference used by the launcher cache and routes.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum BuildRef {
    Release { tag: String },
    Pr { number: f64 },
    Local,
}

pub fn build_key(reference: &BuildRef) -> String {
    match reference {
        BuildRef::Release { tag } => format!("release:{tag}"),
        BuildRef::Pr { number } => format!("pr:{}", crate::js::number_string(*number)),
        BuildRef::Local => "local".into(),
    }
}

/// The ref a key names, or None for one nothing here would have made.
pub fn parse_build_key(key: &str) -> Option<BuildRef> {
    if key == "local" {
        return Some(BuildRef::Local);
    }
    if let Some(number) = key.strip_prefix("pr:")
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
    {
        // `Number(digits)` accepts zero, leading zeroes and values that turn
        // into Infinity; the key parser does not require the result finite.
        let number = number.parse::<f64>().unwrap_or(f64::INFINITY);
        return Some(BuildRef::Pr { number });
    }
    let tag = key.strip_prefix("release:")?;
    (is_safe_tag(tag)).then(|| BuildRef::Release { tag: tag.into() })
}

/// A tag that can be a folder name: no separators, no traversal, nothing a
/// shell would read.  The TypeScript regexp is deliberately ASCII-only.
pub fn is_safe_tag(tag: &str) -> bool {
    let mut chars = tag.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphanumeric() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '+' | '-'))
        && tag.len() <= 128
        && tag != ".."
        && !tag.starts_with('.')
}

/// An asset name that can be a file name under a release's folder.
pub fn is_safe_asset_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name.encode_utf16().count() <= 255
        && !name.chars().any(|c| matches!(c, '/' | '\\' | '\0'))
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub size: f64,
    pub url: String,
    #[serde(rename = "apiUrl")]
    pub api_url: String,
}

/// One release as the forge lists it.  `pick` is omitted until the platform
/// selector chooses an asset, matching `Omit<Release, "pick">` from TS.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Release {
    pub tag: String,
    pub name: String,
    pub prerelease: bool,
    #[serde(rename = "publishedAt")]
    pub published_at: f64,
    pub url: String,
    pub assets: Vec<ReleaseAsset>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pick: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Pull {
    pub number: f64,
    pub title: String,
    pub author: String,
    pub branch: String,
    pub draft: bool,
    #[serde(rename = "updatedAt")]
    pub updated_at: f64,
    pub url: String,
}

fn str_at(v: Option<&Value>) -> &str {
    v.and_then(Value::as_str).unwrap_or("")
}

fn finite_number(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .unwrap_or(0.0)
}

/// The ISO forms used by GitHub's release and pull endpoints are parsed with
/// the shared JavaScript-compatible date reader. Date-only values are UTC,
/// just as `Date.parse` specifies.
fn date_ms(value: &str) -> f64 {
    if value.len() == 10 {
        return crate::cron::parse_date_time(
            &format!("{value}T00:00:00Z"),
            &jiff::tz::TimeZone::UTC,
        )
        .unwrap_or(0.0);
    }
    crate::cron::parse_date_time(value, &jiff::tz::TimeZone::system()).unwrap_or(0.0)
}

fn date_field(v: Option<&Value>) -> f64 {
    date_ms(str_at(v))
}

/// `GET /repos/{owner}/{repo}/releases`: tag, name, when, and the assets.
/// Drafts are dropped (there is nothing to download), odd entries too.
pub fn parse_releases(body: &Value) -> Result<Vec<Release>, String> {
    let Some(items) = body.as_array() else {
        return Err("the forge did not answer with a list of releases".into());
    };
    let mut out = Vec::new();
    for item in items {
        let Some(r) = item.as_object() else {
            continue;
        };
        let tag = str_at(r.get("tag_name")).to_string();
        if tag.is_empty() || r.get("draft") == Some(&Value::Bool(true)) {
            continue;
        }
        let assets = r
            .get("assets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|asset| {
                let o = asset.as_object()?;
                let name = str_at(o.get("name"));
                let url = str_at(o.get("browser_download_url"));
                if name.is_empty() || url.is_empty() {
                    return None;
                }
                Some(ReleaseAsset {
                    name: name.into(),
                    size: finite_number(o.get("size")),
                    url: url.into(),
                    api_url: str_at(o.get("url")).into(),
                })
            })
            .collect();
        out.push(Release {
            name: {
                let name = str_at(r.get("name"));
                if name.is_empty() {
                    tag.clone()
                } else {
                    name.into()
                }
            },
            tag,
            prerelease: r.get("prerelease") == Some(&Value::Bool(true)),
            published_at: date_field(r.get("published_at")),
            url: str_at(r.get("html_url")).into(),
            assets,
            pick: None,
        });
    }
    Ok(out)
}

/// `GET /repos/{owner}/{repo}/pulls?state=open`.
pub fn parse_pulls(body: &Value) -> Result<Vec<Pull>, String> {
    let Some(items) = body.as_array() else {
        return Err("the forge did not answer with a list of pull requests".into());
    };
    let mut out = Vec::new();
    for item in items {
        let Some(p) = item.as_object() else {
            continue;
        };
        let number = finite_number(p.get("number"));
        if number <= 0.0 || number.fract() != 0.0 {
            continue;
        }
        let user = p.get("user").and_then(Value::as_object);
        let head = p.get("head").and_then(Value::as_object);
        out.push(Pull {
            number,
            title: str_at(p.get("title")).into(),
            author: str_at(user.and_then(|u| u.get("login"))).into(),
            branch: str_at(head.and_then(|h| h.get("ref"))).into(),
            draft: p.get("draft") == Some(&Value::Bool(true)),
            updated_at: date_field(p.get("updated_at")),
            url: str_at(p.get("html_url")).into(),
        });
    }
    Ok(out)
}

/// The platform words used by the release asset selector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Platform {
    pub os: String,
    pub arch: String,
}

static META: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\.(sha\d*|sha\d+sum|md5|sig|asc|sigstore|txt|json|ya?ml|blockmap|pem|spdx|sbom)$",
    )
    .expect("valid release metadata regex")
});
static NOT_APP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(source|src|symbols|dsym|debug|docs?|sdk|headers)\b")
        .expect("valid non-app regex")
});
static OS_DARWIN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(mac|macos|darwin|osx|apple)\b|\.(dmg|pkg|app)(\.|$)").unwrap()
});
static OS_LINUX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(linux|appimage)\b|\.(appimage|deb|rpm|flatpak)(\.|$)").unwrap()
});
static OS_WIN32: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(win|win32|win64|windows)\b|\.(exe|msi)(\.|$)").unwrap());
static OTHER_DARWIN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(linux|win|win32|win64|windows|appimage|android)\b|\.(exe|msi|deb|rpm|appimage)(\.|$)").unwrap()
});
static OTHER_LINUX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(mac|macos|darwin|osx|apple|win|win32|win64|windows|android)\b|\.(dmg|pkg|exe|msi)(\.|$)").unwrap()
});
static OTHER_WIN32: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(mac|macos|darwin|osx|apple|linux|appimage|android)\b|\.(dmg|pkg|deb|rpm|appimage)(\.|$)").unwrap()
});
static ARCH_ARM64: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(arm64|aarch64|apple[-_ ]?silicon|universal|arm)\b").unwrap()
});
static ARCH_X64: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(x64|x86[-_]64|amd64|intel|universal)\b").unwrap());
static OTHER_ARM64: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(x64|x86[-_]64|amd64|intel|i386|i686|x86)\b").unwrap());
static OTHER_X64: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(arm64|aarch64|armv\d+|arm)\b").unwrap());

fn os_words(os: &str) -> &'static Regex {
    match os {
        "darwin" => &OS_DARWIN,
        "linux" => &OS_LINUX,
        "win32" => &OS_WIN32,
        _ => unreachable!("other has no OS words"),
    }
}

fn other_os(os: &str) -> Option<&'static Regex> {
    match os {
        "darwin" => Some(&OTHER_DARWIN),
        "linux" => Some(&OTHER_LINUX),
        "win32" => Some(&OTHER_WIN32),
        _ => None,
    }
}

fn arch_words(arch: &str) -> Option<&'static Regex> {
    match arch {
        "arm64" => Some(&ARCH_ARM64),
        "x64" => Some(&ARCH_X64),
        _ => None,
    }
}

fn other_arch(arch: &str) -> Option<&'static Regex> {
    match arch {
        "arm64" => Some(&OTHER_ARM64),
        "x64" => Some(&OTHER_X64),
        _ => None,
    }
}

fn ext_order(os: &str) -> &'static [&'static str] {
    match os {
        "darwin" => &[
            ".dmg", ".zip", ".pkg", ".tar.gz", ".tgz", ".tar.xz", ".tar.bz2", ".tar",
        ],
        "linux" => &[
            ".appimage",
            ".tar.gz",
            ".tgz",
            ".tar.xz",
            ".tar.bz2",
            ".tar",
            ".zip",
            ".deb",
            ".rpm",
        ],
        "win32" => &[".exe", ".msi", ".zip"],
        _ => &[".tar.gz", ".tgz", ".zip"],
    }
}

fn extension(name: &str) -> String {
    let lower = name.to_lowercase();
    for ext in [".tar.gz", ".tar.xz", ".tar.bz2"] {
        if lower.ends_with(ext) {
            return ext.into();
        }
    }
    lower
        .rfind('.')
        .map_or_else(String::new, |i| lower[i..].into())
}

fn words(name: &str) -> String {
    name.chars()
        .map(|c| {
            if matches!(c, '_' | '.' | '-' | '+') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

/// A shell-style glob as a case-insensitive regexp over the whole name:
/// `*` is anything, `?` one character, and the rest literal.
pub fn glob_to_regexp(glob: &str) -> Regex {
    let mut src = String::new();
    for ch in glob.chars() {
        match ch {
            '*' => src.push_str(".*"),
            '?' => src.push('.'),
            other => src.push_str(&regex::escape(&other.to_string())),
        }
    }
    RegexBuilder::new(&format!("^{src}$"))
        .case_insensitive(true)
        .build()
        // A user-controlled glob can exceed regex's size limit.  Treat that
        // as no match rather than panicking while selecting a release asset.
        .unwrap_or_else(|_| Regex::new(r"^\z").expect("anchored empty regex"))
}

/// The asset for this machine, or None when nothing fits.
pub fn pick_asset(names: &[String], platform: &Platform, glob: &str) -> Option<String> {
    let candidates: Vec<&String> = names.iter().filter(|name| !META.is_match(name)).collect();
    let glob = js_trim(glob);
    if !glob.is_empty() {
        let re = glob_to_regexp(glob);
        return candidates
            .into_iter()
            .find(|name| re.is_match(name))
            .or_else(|| names.iter().find(|name| re.is_match(name)))
            .cloned();
    }
    let pool: Vec<&String> = candidates
        .into_iter()
        .filter(|name| !NOT_APP.is_match(&words(name)))
        .collect();
    if pool.len() == 1 {
        let only = pool[0];
        let wrong_os = other_os(&platform.os).is_some_and(|re| re.is_match(&words(only)));
        let wrong_arch = other_arch(&platform.arch).is_some_and(|re| re.is_match(&words(only)));
        return (!wrong_os && !wrong_arch).then(|| only.clone());
    }
    let mut best: Option<(&String, i32)> = None;
    for name in pool {
        let w = words(name);
        if other_os(&platform.os).is_some_and(|re| re.is_match(&w) || re.is_match(name))
            || other_arch(&platform.arch).is_some_and(|re| re.is_match(&w))
        {
            continue;
        }
        let os_hit = if platform.os == "other" {
            false
        } else {
            os_words(&platform.os).is_match(&w) || os_words(&platform.os).is_match(name)
        };
        if !os_hit {
            continue;
        }
        let mut score = 10;
        if arch_words(&platform.arch).is_some_and(|re| re.is_match(&w)) {
            score += 5;
        }
        if let Some(order) = ext_order(&platform.os)
            .iter()
            .position(|ext| *ext == extension(name))
        {
            score += ext_order(&platform.os).len() as i32 - order as i32;
        }
        if best.is_none_or(|(_, old)| score > old) {
            best = Some((name, score));
        }
    }
    best.map(|(name, _)| name.clone())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UnpackKind {
    Dmg,
    Zip,
    Tar,
    Exec,
    Keep,
}

pub fn unpack_kind(name: &str) -> UnpackKind {
    match extension(name).as_str() {
        ".dmg" => UnpackKind::Dmg,
        ".zip" => UnpackKind::Zip,
        ".tar.gz" | ".tgz" | ".tar.xz" | ".tar.bz2" | ".tar" => UnpackKind::Tar,
        ".appimage" | "" | ".bin" | ".run" => UnpackKind::Exec,
        _ => UnpackKind::Keep,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LaunchTargetKind {
    App,
    Bin,
    Open,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LaunchTarget {
    pub kind: LaunchTargetKind,
    pub name: String,
}

/// What to run out of an unpacked release folder: an app bundle first, then a
/// binary, then the asset itself for `open` to deal with.
pub fn launch_target(entries: &[String], asset: &str) -> Option<LaunchTarget> {
    if let Some(app) = entries
        .iter()
        .find(|name| name.to_lowercase().ends_with(".app"))
    {
        return Some(LaunchTarget {
            kind: LaunchTargetKind::App,
            name: app.clone(),
        });
    }
    let bins: Vec<&String> = entries
        .iter()
        .filter(|name| {
            matches!(
                extension(name).as_str(),
                "" | ".appimage" | ".bin" | ".run" | ".exe"
            ) && !name.starts_with('.')
        })
        .collect();
    if let Some(own) = bins.iter().find(|name| name.as_str() == asset) {
        return Some(LaunchTarget {
            kind: LaunchTargetKind::Bin,
            name: (*own).clone(),
        });
    }
    if bins.len() == 1 {
        return Some(LaunchTarget {
            kind: LaunchTargetKind::Bin,
            name: bins[0].clone(),
        });
    }
    if bins.len() > 1 {
        let stem = asset
            .to_lowercase()
            .split(['-', '_', '.'])
            .next()
            .unwrap_or("")
            .to_string();
        let named = bins
            .iter()
            .find(|name| !stem.is_empty() && name.to_lowercase().starts_with(&stem));
        return Some(LaunchTarget {
            kind: LaunchTargetKind::Bin,
            name: named.unwrap_or(&bins[0]).to_string(),
        });
    }
    entries
        .iter()
        .find(|name| name.as_str() == asset)
        .map(|name| LaunchTarget {
            kind: LaunchTargetKind::Open,
            name: name.clone(),
        })
}

/// A byte count the way a download dialog says it.
pub fn fmt_bytes(n: f64) -> String {
    if n < 1024.0 {
        return format!("{} B", crate::js::number_string(n));
    }
    if n < 1024.0 * 1024.0 {
        return format!("{} KB", to_fixed(n / 1024.0, 0));
    }
    if n < 1024.0 * 1024.0 * 1024.0 {
        return format!("{} MB", to_fixed(n / 1024.0 / 1024.0, 1));
    }
    format!("{} GB", to_fixed(n / 1024.0 / 1024.0 / 1024.0, 2))
}

/// The config's `launchers` by repo path, entries left at the defaults out.
pub fn normalize_launchers(v: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(o) = v.as_object() {
        for (path, raw) in o {
            let l = normalize_launch(raw);
            if !is_default_launch(&l) {
                out.insert(path.clone(), l);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|s| (*s).into()).collect()
    }

    fn platform(os: &str, arch: &str) -> Platform {
        Platform {
            os: os.into(),
            arch: arch.into(),
        }
    }

    #[test]
    fn ts_normalize_blank_for_non_objects() {
        let expected = json!({ "asset": "", "build": "", "run": "", "launch": "" });
        assert_eq!(normalize_launch(&Value::Null), expected);
        assert_eq!(normalize_launch(&json!("bun run dev")), expected);
    }

    #[test]
    fn ts_normalize_trims_lines_and_normalizes_launchers() {
        let l = normalize_launch(
            &json!({ "build": "  bun run build\n", "run": "bun\nrun dev", "asset": 7, "launch": "open {file}" }),
        );
        assert_eq!(
            l,
            json!({ "asset": "", "build": "bun run build", "run": "bun run dev", "launch": "open {file}" })
        );
        let all = normalize_launchers(&json!({ "/a": { "app": "kitty" }, "/b": { "run": "x" } }));
        assert_eq!(all.keys().collect::<Vec<_>>(), ["/b"]);
        assert!(normalize_launchers(&json!([])).is_empty());
    }

    #[test]
    fn ts_default_and_description() {
        let defaults = json!({ "asset": "", "build": "", "run": "", "launch": "" });
        assert!(is_default_launch(&defaults));
        assert_eq!(describe_launch(&defaults), "defaults");
        assert_eq!(
            describe_launch(&json!({ "asset": "*.dmg", "build": "", "run": "x", "launch": "" })),
            "run · asset"
        );
    }

    #[test]
    fn ts_fill_quotes_file_for_the_shell() {
        assert_eq!(
            fill_launch("open -a {file}", "/tmp/My App.app"),
            "open -a '/tmp/My App.app'"
        );
        assert_eq!(
            fill_launch("{file} --flag", "/tmp/it's"),
            "'/tmp/it'\\''s' --flag"
        );
        // Rust keeps replacement metacharacters literal so a pathname cannot
        // be rewritten by JavaScript's `$&`/`$``/`$'` replacement rules.
        assert_eq!(
            fill_launch("X {file} Y", "/tmp/$&.app"),
            "X '/tmp/$&.app' Y"
        );
    }

    #[test]
    fn ts_build_key_round_trips() {
        assert_eq!(
            parse_build_key(&build_key(&BuildRef::Release {
                tag: "v1.2.0".into()
            })),
            Some(BuildRef::Release {
                tag: "v1.2.0".into()
            })
        );
        assert_eq!(
            parse_build_key(&build_key(&BuildRef::Pr { number: 42.0 })),
            Some(BuildRef::Pr { number: 42.0 })
        );
        assert_eq!(
            parse_build_key(&build_key(&BuildRef::Local)),
            Some(BuildRef::Local)
        );
    }

    #[test]
    fn ts_build_key_refuses_unknown_values() {
        assert_eq!(parse_build_key("release:../x"), None);
        assert_eq!(parse_build_key("pr:x"), None);
        assert_eq!(parse_build_key("other"), None);
        assert_eq!(parse_build_key("pr:0"), Some(BuildRef::Pr { number: 0.0 }));
        assert_eq!(
            parse_build_key("pr:00042"),
            Some(BuildRef::Pr { number: 42.0 })
        );
        let huge = parse_build_key("pr:999999999999999999999999999999999999999999999999999999")
            .expect("digits are accepted as JavaScript Number");
        assert!(matches!(huge, BuildRef::Pr { number } if number.is_finite()));
    }

    #[test]
    fn ts_safe_tag_and_asset_names() {
        assert!(is_safe_tag("v1.0.0-rc.1+build"));
        assert!(!is_safe_tag(".."));
        assert!(!is_safe_tag(".hidden"));
        assert!(!is_safe_tag("a/b"));
        assert!(is_safe_asset_name("App-1.0.dmg"));
        assert!(!is_safe_asset_name("../App.dmg"));
        assert!(!is_safe_asset_name(""));
    }

    #[test]
    fn ts_parse_releases_keeps_assets_and_drops_drafts() {
        let rel = parse_releases(&json!([
            {
                "tag_name": "v2.0",
                "name": "Two",
                "prerelease": false,
                "draft": false,
                "published_at": "2026-09-17T15:23:22Z",
                "html_url": "https://github.com/o/n/releases/tag/v2.0",
                "assets": [
                    { "name": "app-macos.dmg", "size": 10, "browser_download_url": "https://x/app-macos.dmg", "url": "https://api/1" },
                    { "name": "", "size": 1, "browser_download_url": "https://x/none" }
                ]
            },
            { "tag_name": "v3.0", "draft": true, "assets": [] },
            { "tag_name": "weekly", "prerelease": true, "assets": "no" },
            "junk"
        ]))
        .unwrap();
        assert_eq!(
            rel.iter().map(|r| r.tag.as_str()).collect::<Vec<_>>(),
            ["v2.0", "weekly"]
        );
        assert_eq!(
            rel[0].assets,
            vec![ReleaseAsset {
                name: "app-macos.dmg".into(),
                size: 10.0,
                url: "https://x/app-macos.dmg".into(),
                api_url: "https://api/1".into(),
            }]
        );
        assert_eq!(rel[0].published_at, date_ms("2026-09-17T15:23:22Z"));
        assert_eq!(rel[1].name, "weekly");
        assert!(rel[1].prerelease);
    }

    #[test]
    fn ts_parse_releases_rejects_non_lists() {
        assert!(parse_releases(&json!({ "message": "Not Found" })).is_err());
    }

    #[test]
    fn ts_parse_pulls_keeps_number_and_nested_fields() {
        let pulls = parse_pulls(&json!([
            {
                "number": 7,
                "title": "Fix",
                "user": { "login": "ann" },
                "head": { "ref": "fix-it" },
                "draft": true,
                "updated_at": "2026-09-01T00:00:00Z",
                "html_url": "https://github.com/o/n/pull/7"
            },
            { "number": 0, "title": "no" }
        ]))
        .unwrap();
        assert_eq!(
            pulls,
            vec![Pull {
                number: 7.0,
                title: "Fix".into(),
                author: "ann".into(),
                branch: "fix-it".into(),
                draft: true,
                updated_at: date_ms("2026-09-01T00:00:00Z"),
                url: "https://github.com/o/n/pull/7".into(),
            }]
        );
    }

    #[test]
    fn ts_glob_is_case_insensitive_whole_name_and_escapes_literals() {
        let re = glob_to_regexp("*-macos-arm64.dmg");
        assert!(re.is_match("App-1.0-macOS-arm64.dmg"));
        assert!(!re.is_match("App-1.0-macos-arm64.dmg.sha256"));
        assert!(glob_to_regexp("app-?.zip").is_match("app-1.zip"));
        assert!(!glob_to_regexp("a.b").is_match("axb"));
        let too_long = "a".repeat(100_000);
        assert!(!glob_to_regexp(&too_long).is_match("a"));
    }

    #[test]
    fn ts_pick_asset_chooses_platform_and_arch() {
        let freecad = strings(&[
            "FreeCAD_1.0.0-conda-Linux-aarch64-py311.AppImage",
            "FreeCAD_1.0.0-conda-Linux-x86_64-py311.AppImage",
            "FreeCAD_1.0.0-conda-Linux-x86_64-py311.AppImage-SHA256.txt",
            "FreeCAD_1.0.0-conda-Windows-x86_64-py311.7z",
            "FreeCAD_1.0.0-conda-macOS-arm64-py311.dmg",
            "FreeCAD_1.0.0-conda-macOS-x86_64-py311.dmg",
            "FreeCAD_1.0.0-conda-macOS-arm64-py311.dmg-SHA256.txt",
        ]);
        assert_eq!(
            pick_asset(&freecad, &platform("darwin", "arm64"), ""),
            Some(freecad[4].clone())
        );
        assert_eq!(
            pick_asset(&freecad, &platform("darwin", "x64"), ""),
            Some(freecad[5].clone())
        );
        assert_eq!(
            pick_asset(&freecad, &platform("linux", "x64"), ""),
            Some(freecad[1].clone())
        );
    }

    #[test]
    fn ts_pick_asset_glob_wins_even_for_another_platform() {
        let freecad = strings(&[
            "FreeCAD_1.0.0-conda-Linux-aarch64-py311.AppImage",
            "FreeCAD_1.0.0-conda-Linux-x86_64-py311.AppImage",
            "FreeCAD_1.0.0-conda-Windows-x86_64-py311.7z",
        ]);
        assert_eq!(
            pick_asset(&freecad, &platform("darwin", "arm64"), "*Linux-aarch64*"),
            Some(freecad[0].clone())
        );
        assert_eq!(
            pick_asset(&freecad, &platform("darwin", "arm64"), "*.7z"),
            Some(freecad[2].clone())
        );
        assert_eq!(
            pick_asset(&freecad, &platform("darwin", "arm64"), "*.msi"),
            None
        );
    }

    #[test]
    fn ts_pick_asset_prefers_disk_image_and_universal() {
        let names = strings(&[
            "Tool-1.0-mac.zip",
            "Tool-1.0-mac.dmg",
            "Tool-1.0-linux.tar.gz",
        ]);
        assert_eq!(
            pick_asset(&names, &platform("darwin", "arm64"), ""),
            Some(names[1].clone())
        );
        let universal = strings(&["Tool-universal-macos.dmg", "Tool-linux-x64.tar.gz"]);
        assert_eq!(
            pick_asset(&universal, &platform("darwin", "arm64"), ""),
            Some(universal[0].clone())
        );
    }

    #[test]
    fn ts_pick_asset_returns_none_for_other_platforms_or_sources() {
        let names = strings(&["Tool-linux-x64.tar.gz", "Tool-win64.exe"]);
        assert_eq!(pick_asset(&names, &platform("darwin", "arm64"), ""), None);
        let source = strings(&["source.tar.gz", "checksums.txt"]);
        assert_eq!(pick_asset(&source, &platform("darwin", "arm64"), ""), None);
    }

    #[test]
    fn ts_pick_asset_takes_a_single_unqualified_candidate() {
        let names = strings(&["tool.jar", "tool.jar.sha256"]);
        assert_eq!(
            pick_asset(&names, &platform("darwin", "arm64"), ""),
            Some(names[0].clone())
        );
        let linux = strings(&["tool-linux.AppImage"]);
        assert_eq!(pick_asset(&linux, &platform("darwin", "arm64"), ""), None);
    }

    #[test]
    fn ts_pick_asset_drops_source_archives() {
        let names = strings(&["Tool-1.0-macos-arm64.zip", "Tool-1.0-source.zip"]);
        assert_eq!(
            pick_asset(&names, &platform("darwin", "arm64"), ""),
            Some(names[0].clone())
        );
    }

    #[test]
    fn ts_unpack_kind_uses_the_expected_extension() {
        assert_eq!(unpack_kind("App.dmg"), UnpackKind::Dmg);
        assert_eq!(unpack_kind("App.zip"), UnpackKind::Zip);
        assert_eq!(unpack_kind("app.tar.gz"), UnpackKind::Tar);
        assert_eq!(unpack_kind("app.tgz"), UnpackKind::Tar);
        assert_eq!(unpack_kind("App.AppImage"), UnpackKind::Exec);
        assert_eq!(unpack_kind("tool"), UnpackKind::Exec);
        assert_eq!(unpack_kind("App.pkg"), UnpackKind::Keep);
    }

    #[test]
    fn ts_launch_target_prefers_app_then_binary_then_open() {
        let app = strings(&["Foo.app", "readme.txt"]);
        assert_eq!(
            launch_target(&app, "Foo.zip"),
            Some(LaunchTarget {
                kind: LaunchTargetKind::App,
                name: "Foo.app".into()
            })
        );
        let image = strings(&["Foo.AppImage"]);
        assert_eq!(
            launch_target(&image, "Foo.AppImage"),
            Some(LaunchTarget {
                kind: LaunchTargetKind::Bin,
                name: "Foo.AppImage".into()
            })
        );
        let one = strings(&["foo", "LICENSE"]);
        assert_eq!(
            launch_target(&one, "foo-1.0-linux.tar.gz"),
            Some(LaunchTarget {
                kind: LaunchTargetKind::Bin,
                name: "foo".into()
            })
        );
        let many = strings(&["foo", "bar", "LICENSE"]);
        assert_eq!(
            launch_target(&many, "foo-1.0-linux.tar.gz"),
            Some(LaunchTarget {
                kind: LaunchTargetKind::Bin,
                name: "foo".into()
            })
        );
        let kept = strings(&["Foo.pkg"]);
        assert_eq!(
            launch_target(&kept, "Foo.pkg"),
            Some(LaunchTarget {
                kind: LaunchTargetKind::Open,
                name: "Foo.pkg".into()
            })
        );
        assert_eq!(launch_target(&strings(&["README.md"]), "Foo.zip"), None);
    }

    #[test]
    fn ts_fmt_bytes_uses_the_dialog_units() {
        assert_eq!(fmt_bytes(512.0), "512 B");
        assert_eq!(fmt_bytes(2048.0), "2 KB");
        assert_eq!(fmt_bytes(5.0 * 1024.0 * 1024.0), "5.0 MB");
        assert_eq!(fmt_bytes(3.0 * 1024.0 * 1024.0 * 1024.0), "3.00 GB");
    }
}
