//! Codex writes `[projects."<dir>"] trust_level = "trusted"` into its
//! config once it trusts a folder, and a trusted folder's own `.codex/`
//! config is read (`src/core/codextrust.ts`). A seed is written by agents,
//! so no seed stays trusted: canopy drops any seed's table before every
//! stage Codex run. `drop_seed_projects` is pure; `sweep_codex_trust`
//! touches the file, never through a link.

use regex::Regex;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::sync::LazyLock;

static HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"^{s}*\[projects\."([^"]+)"\]{s}*$"#,
        s = crate::pathx::JS_S
    ))
    .unwrap()
});
static ANY_HEADER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^{}*\[", crate::pathx::JS_S)).unwrap());

/// `dropSeedProjects()`: the config without any `[projects."<seeds>/…"]`
/// table.
pub fn drop_seed_projects(toml: &str, seeds: &str) -> String {
    let prefix = if seeds.ends_with('/') {
        seeds.to_string()
    } else {
        format!("{seeds}/")
    };
    let mut out: Vec<&str> = vec![];
    let mut skipping = false;
    for line in toml.split('\n') {
        if let Some(head) = HEADER.captures(line) {
            skipping = head.get(1).is_some_and(|m| m.as_str().starts_with(&prefix));
        } else if ANY_HEADER.is_match(line) {
            skipping = false;
        }
        if !skipping {
            out.push(line);
        }
    }
    out.join("\n")
}

/// The file's text and mode, or None when it is not a plain file of its
/// own: a link is never followed, so a link the stage planted at
/// config.toml cannot point the sweep at a file it could not write itself.
fn read_plain(file: &str) -> Option<(String, u32)> {
    let st = std::fs::symlink_metadata(file).ok()?;
    if !st.file_type().is_file() {
        return None;
    }
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(file)
        .ok()?;
    let now = f.metadata().ok()?;
    if !now.is_file() || now.ino() != st.ino() || now.dev() != st.dev() {
        return None;
    }
    let mut text = String::new();
    f.read_to_string(&mut text).ok()?;
    Some((text, now.permissions().mode() & 0o777))
}

/// `sweepCodexTrust()`: true when the file changed. Written aside and
/// renamed into place, so a write codex makes at the same moment is never
/// half overwritten; the new file keeps the old one's mode. The temp file
/// has a random name and is made exclusive, so a link planted at a guessed
/// name is never written through.
pub fn sweep_codex_trust(codex_home: &str, seeds: &str) -> std::io::Result<bool> {
    let file = crate::pathx::join(codex_home, "config.toml");
    let Some((was, mode)) = read_plain(&file) else {
        return Ok(false);
    };
    let next = drop_seed_projects(&was, seeds);
    if next == was {
        return Ok(false);
    }
    use rand::Rng as _;
    let mut bytes = [0u8; 8];
    rand::rng().fill_bytes(&mut bytes);
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let tmp = format!("{file}.canopy-{hex}.tmp");
    let mut made = false;
    let out = (|| -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)?;
        made = true;
        f.write_all(next.as_bytes())?;
        f.set_permissions(std::fs::Permissions::from_mode(mode))?;
        drop(f);
        std::fs::rename(&tmp, &file)
    })();
    if let Err(e) = out {
        if made {
            let _ = std::fs::remove_file(&tmp);
        }
        return Err(e);
    }
    Ok(true)
}

/// codextrust.test.ts, test by test.
#[cfg(test)]
mod tests {
    use super::*;

    const TRUSTED: &str = "[projects.\"/w/_incubator/coin\"]\ntrust_level = \"trusted\"\n";

    fn home() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("canopy-codexhome-")
            .tempdir()
            .unwrap()
    }

    fn mode(p: &std::path::Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn the_sweep_rewrites_the_file_only_when_a_seeds_table_is_there_and_leaves_no_temp_file() {
        let h = home();
        let dir = h.path().to_str().unwrap();
        let file = h.path().join("config.toml");
        std::fs::write(&file, TRUSTED).unwrap();
        assert!(sweep_codex_trust(dir, "/w/_incubator").unwrap());
        assert!(
            !std::fs::read_to_string(&file)
                .unwrap()
                .contains("_incubator")
        );
        let names: Vec<String> = std::fs::read_dir(h.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["config.toml"]);
        assert!(!sweep_codex_trust(dir, "/w/_incubator").unwrap());
        assert!(!sweep_codex_trust(&format!("{dir}/none"), "/w/_incubator").unwrap());
    }

    #[test]
    fn the_rewritten_file_keeps_the_mode_it_had() {
        let h = home();
        let file = h.path().join("config.toml");
        std::fs::write(&file, TRUSTED).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
        assert!(sweep_codex_trust(h.path().to_str().unwrap(), "/w/_incubator").unwrap());
        assert_eq!(mode(&file), 0o640);
    }

    #[test]
    fn a_link_at_config_toml_or_at_a_temp_name_is_never_followed() {
        let h = home();
        let dir = h.path().to_str().unwrap();
        let outside = h.path().join("outside");
        std::fs::write(&outside, TRUSTED).unwrap();
        std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o644)).unwrap();
        let config = h.path().join("config.toml");
        std::os::unix::fs::symlink(&outside, &config).unwrap();
        assert!(!sweep_codex_trust(dir, "/w/_incubator").unwrap());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), TRUSTED);
        assert!(
            std::fs::symlink_metadata(&config)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        std::fs::remove_file(&config).unwrap();
        std::fs::write(&config, TRUSTED).unwrap();
        std::os::unix::fs::symlink(
            &outside,
            h.path()
                .join(format!("config.toml.canopy-{}.tmp", std::process::id())),
        )
        .unwrap();
        assert!(sweep_codex_trust(dir, "/w/_incubator").unwrap());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), TRUSTED);
        assert_eq!(mode(&outside), 0o644);
        assert!(
            !std::fs::read_to_string(&config)
                .unwrap()
                .contains("_incubator")
        );
    }

    #[test]
    fn the_sweep_drops_a_seeds_project_table_and_keeps_the_rest_byte_for_byte() {
        let toml = [
            "model = \"gpt-5\"",
            "",
            "[projects.\"/w/dev/canopy\"]",
            "trust_level = \"trusted\"",
            "",
            "[projects.\"/w/_incubator/coin\"]",
            "trust_level = \"trusted\"",
            "",
            "[tui]",
            "x = 1",
            "",
        ]
        .join("\n");
        let out = drop_seed_projects(&toml, "/w/_incubator");
        assert!(out.contains("[projects.\"/w/dev/canopy\"]"));
        assert!(!out.contains("_incubator"));
        assert!(out.contains("[tui]\nx = 1"));
        assert_eq!(drop_seed_projects(&out, "/w/_incubator"), out);
    }
}
