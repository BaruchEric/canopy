//! Pure helpers for `bun run understand:update` (`src/core/understandvendor.ts`, FR-072).

use regex::Regex;
use std::sync::LazyLock;

/// Where canopy's copy of Understand-Anything comes from.
pub const UNDERSTAND_UPSTREAM: &str = "https://github.com/KnowifyLab/Understand-Anything";

/// The plugin's folder upstream, which canopy's copy holds the inside of.
pub const UNDERSTAND_PLUGIN_DIR: &str = "understand-anything-plugin";

/// Upstream files outside the plugin's folder that canopy keeps at the top of
/// its copy.
pub const UNDERSTAND_TOP: [&str; 1] = ["LICENSE"];

/// Paths inside the plugin's folder that canopy leaves out.
pub const UNDERSTAND_LEFT_OUT: [&str; 5] = [
    "hooks/",
    "packages/mcp/",
    "skills/understand-publish/",
    "pnpm-lock.yaml",
    "pnpm-workspace.yaml",
];

/// Canopy's own files inside `lib/understand-anything`, untouched by merges.
pub const UNDERSTAND_OWN: [&str; 2] = ["VENDOR.md", "bun.lock"];

static VERSION_CONST_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(export const UNDERSTAND_VERSION = ")(\d+\.\d+\.\d+)(";)"#).unwrap()
});

/// Where an upstream file lands in canopy's copy, relative to it, or `None`
/// when canopy does not keep it.
pub fn local_path(upstream: &str) -> Option<String> {
    if UNDERSTAND_TOP.contains(&upstream) {
        return Some(upstream.to_string());
    }
    let prefix = format!("{UNDERSTAND_PLUGIN_DIR}/");
    let rel = upstream.strip_prefix(&prefix)?;
    if rel.is_empty()
        || UNDERSTAND_LEFT_OUT.iter().any(|p| {
            if p.ends_with('/') {
                rel.starts_with(p)
            } else {
                rel == *p
            }
        })
    {
        return None;
    }
    if UNDERSTAND_OWN.contains(&rel) {
        return None;
    }
    Some(rel.to_string())
}

/// The upstream path a file of canopy's copy came from.
pub fn upstream_path(local: &str) -> String {
    if UNDERSTAND_TOP.contains(&local) {
        local.to_string()
    } else {
        format!("{UNDERSTAND_PLUGIN_DIR}/{local}")
    }
}

/// `src/core/understand.ts` with `UNDERSTAND_VERSION` set; errors when missing.
pub fn write_version_const(source: &str, version: &str) -> Result<String, String> {
    if !VERSION_CONST_RE.is_match(source) {
        return Err("src/core/understand.ts has no UNDERSTAND_VERSION line".into());
    }
    let replacement = format!("${{1}}{version}${{3}}");
    Ok(VERSION_CONST_RE
        .replace(source, replacement.as_str())
        .into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::floorplanvendor::read_pin;
    use crate::understand::UNDERSTAND_VERSION;
    use crate::version::canopy_dir;
    use std::path::Path;

    #[test]
    fn maps_upstream_and_local_paths_and_sets_version_const() {
        assert_eq!(
            local_path("understand-anything-plugin/skills/understand/SKILL.md").as_deref(),
            Some("skills/understand/SKILL.md")
        );
        assert_eq!(
            local_path("understand-anything-plugin/packages/viewer/bin/viewer.mjs").as_deref(),
            Some("packages/viewer/bin/viewer.mjs")
        );
        assert_eq!(
            local_path("understand-anything-plugin/package.json").as_deref(),
            Some("package.json")
        );
        assert_eq!(local_path("LICENSE").as_deref(), Some("LICENSE"));
        assert_eq!(local_path("README.md"), None);
        assert_eq!(local_path("homepage/index.html"), None);
        assert_eq!(
            local_path("understand-anything-plugin/hooks/hooks.json"),
            None
        );
        assert_eq!(
            local_path("understand-anything-plugin/packages/mcp/package.json"),
            None
        );
        assert_eq!(
            local_path("understand-anything-plugin/skills/understand-publish/publish.mjs"),
            None
        );
        assert_eq!(
            local_path("understand-anything-plugin/pnpm-lock.yaml"),
            None
        );
        assert_eq!(
            local_path("understand-anything-plugin/pnpm-workspace.yaml"),
            None
        );
        assert_eq!(local_path("understand-anything-plugin/VENDOR.md"), None);
        assert_eq!(local_path("understand-anything-plugin/bun.lock"), None);
        assert_eq!(
            local_path("understand-anything-plugin/hooks.md").as_deref(),
            Some("hooks.md")
        );

        assert_eq!(
            upstream_path("skills/understand/SKILL.md"),
            "understand-anything-plugin/skills/understand/SKILL.md"
        );
        assert_eq!(upstream_path("LICENSE"), "LICENSE");

        assert_eq!(
            write_version_const("export const UNDERSTAND_VERSION = \"2.9.8\";\n", "3.0.0").unwrap(),
            "export const UNDERSTAND_VERSION = \"3.0.0\";\n"
        );
        assert!(
            write_version_const("nothing here", "3.0.0")
                .unwrap_err()
                .contains("no UNDERSTAND_VERSION line")
        );
    }

    #[test]
    fn vendored_copy_pin_and_version_agree() {
        let root = canopy_dir();
        let lib = Path::new(&root).join("lib/understand-anything");
        let pin = read_pin(&std::fs::read_to_string(lib.join("VENDOR.md")).unwrap()).unwrap();
        assert_eq!(pin.version, UNDERSTAND_VERSION);
        assert_eq!(pin.commit.len(), 40);
        assert!(
            pin.commit
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        for file in [
            ".claude-plugin/plugin.json",
            "package.json",
            "packages/viewer/package.json",
        ] {
            let got: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(lib.join(file)).unwrap()).unwrap();
            assert_eq!(got["version"], UNDERSTAND_VERSION, "{file}");
        }
    }
}
