//! Archify's own pure pieces for `bun run archify:update` (`src/core/archifyvendor.ts`, FR-071).

use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/// Where canopy's copy of Archify comes from.
pub const ARCHIFY_UPSTREAM: &str = "https://github.com/tt-a1i/archify";

/// The folder upstream keeps the skill in.
pub const ARCHIFY_SOURCE: &str = "archify";

/// Where that folder sits inside `lib/archify`.
pub const ARCHIFY_SKILL_PATH: &str = "skills/archify";

/// The files whose change means the license may have changed.
pub const LICENSE_FILES: [&str; 3] = ["LICENSE", "LICENSE-MIT", "NOTICE"];

static LEFT_OUT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^examples/[^/]+\.html$").unwrap());

static PLUGIN_VERSION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"("version"\s*:\s*")(\d+\.\d+\.\d+)(")"#).unwrap());

static SEMVER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+\.\d+\.\d+$").unwrap());

/// Whether canopy leaves a file of upstream's `archify/` out.
pub fn is_left_out(path: &str) -> bool {
    LEFT_OUT_RE.is_match(path)
}

/// Canopy's `.claude-plugin/plugin.json` with its version set; errors when it
/// has no version.
pub fn write_plugin_version(json: &str, version: &str) -> Result<String, String> {
    if !PLUGIN_VERSION_RE.is_match(json) {
        return Err("lib/archify/.claude-plugin/plugin.json has no version".into());
    }
    let replacement = format!("${{1}}{version}${{3}}");
    Ok(PLUGIN_VERSION_RE
        .replace(json, replacement.as_str())
        .into_owned())
}

/// The `x.y.z` a `package.json` names, or `None`.
pub fn package_version(json: &str) -> Option<String> {
    let pkg: Value = serde_json::from_str(json).ok()?;
    let v = pkg.as_object()?.get("version")?.as_str()?;
    SEMVER_RE.is_match(v).then(|| v.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::floorplanvendor::{changelog_headlines, write_version_const};

    #[test]
    fn only_rendered_example_pages_are_left_out() {
        assert!(is_left_out("examples/web-app.architecture.html"));
        assert!(!is_left_out("examples/web-app.architecture.json"));
        assert!(!is_left_out("examples/locales/de.html"));
        assert!(!is_left_out("assets/template.html"));
    }

    #[test]
    fn plugin_manifest_version_moves_and_package_version_validates() {
        let json =
            "{\n  \"name\": \"archify\",\n  \"version\": \"3.2.0\",\n  \"license\": \"MIT\"\n}\n";
        assert_eq!(
            write_plugin_version(json, "3.3.0").unwrap(),
            "{\n  \"name\": \"archify\",\n  \"version\": \"3.3.0\",\n  \"license\": \"MIT\"\n}\n"
        );
        assert!(write_plugin_version("{ \"name\": \"archify\" }", "3.3.0").is_err());

        assert_eq!(
            package_version("{ \"version\": \"3.2.0\" }").as_deref(),
            Some("3.2.0")
        );
        assert_eq!(package_version("{ \"version\": \"3.3.0-beta.1\" }"), None);
        assert_eq!(package_version("not json"), None);

        assert_eq!(
            write_version_const(
                "export const ARCHIFY_VERSION = \"3.2.0\";\n",
                "3.3.0",
                Some("ARCHIFY_VERSION")
            )
            .unwrap(),
            "export const ARCHIFY_VERSION = \"3.3.0\";\n"
        );
        assert!(
            write_version_const(
                "export const FLOORPLAN_VERSION = \"1.0.0\";\n",
                "3.3.0",
                Some("ARCHIFY_VERSION")
            )
            .unwrap_err()
            .contains("no ARCHIFY_VERSION line")
        );
    }

    #[test]
    fn archify_changelog_headings_and_bold_titles_read() {
        let log = [
            "## [Unreleased]",
            "",
            "## [3.3.0] — 2026-12-01",
            "",
            "### Added",
            "",
            "- **One-page answers (explainer) (#993).** Ask your agent to answer as a page.",
            "  - **Authoring and delivery:** not a headline",
            "",
            "## [3.2.0] — 2026-10-18",
            "",
            "- **Old thing.** words",
        ]
        .join("\n");
        assert_eq!(
            changelog_headlines(&log, "3.2.0", "3.3.0"),
            vec![
                "## [3.3.0] — 2026-12-01",
                "  - One-page answers (explainer) (#993)",
            ]
        );
    }
}
