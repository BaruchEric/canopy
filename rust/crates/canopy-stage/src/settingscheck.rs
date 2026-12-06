//! Checks for settings the stage runner may read before starting a child.
//!
//! A stage shares the runner's Claude and Codex configuration folders.  The
//! runner therefore accepts only the small set of keys that the interactive
//! login and model picker legitimately write.  Everything else is refused by
//! name, so an agent cannot leave hooks, an environment, an MCP server, or a
//! provider behind for the next stage.

use canopy_core::stagewire::env_get;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;
use tokio::fs::{File, OpenOptions};
use tokio::io::AsyncReadExt;

/// What a stage's Claude settings may hold.
pub const CLAUDE_SETTINGS_KEYS: &[&str] = &["$schema", "model", "theme", "tui"];

/// What a stage's Codex config may hold at its top level.
pub const CODEX_CONFIG_KEYS: &[&str] = &[
    "model",
    "model_reasoning_effort",
    "model_reasoning_summary",
    "model_verbosity",
    "personality",
    "service_tier",
    "preferred_auth_method",
    "notice",
];

/// Settings past this size are not settings.
pub const SETTINGS_MAX: usize = 256 * 1024;

/// Why a Claude settings file's text may not stand, or `None` when it is
/// allowed.  This is pure and intentionally reports the first key in the
/// parser's object order, as the TypeScript implementation does.
pub fn claude_settings_refusal(text: &str, file: &str) -> Option<String> {
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(_) => {
            return Some(format!(
                "{file} is not JSON, so the stage runner cannot tell what it sets: fix or remove it by hand"
            ));
        }
    };
    if !value.is_object() {
        return Some(format!(
            "{file} is not a JSON object: fix or remove it by hand"
        ));
    }
    let bad = canopy_core::js::keys(Some(&value))
        .into_iter()
        .find(|key| !CLAUDE_SETTINGS_KEYS.contains(&key.as_str()));
    bad.map(|key| {
        format!(
            "{file} holds \"{key}\", which a stage's settings may not: remove it by hand (allowed: {})",
            CLAUDE_SETTINGS_KEYS.join(", ")
        )
    })
}

/// Why a Codex config's text may not stand, or `None` when it is allowed.
/// Parsing uses TOML rather than a line scan so quoted/escaped keys, dotted
/// keys, tables, and multi-line strings have the same meaning as Bun.TOML.
pub fn codex_config_refusal(text: &str, file: &str) -> Option<String> {
    let value: toml::Value = match text.parse() {
        Ok(value) => value,
        Err(_) => {
            return Some(format!(
                "{file} is not TOML the stage runner can read, so it cannot tell what it sets: fix or remove it by hand"
            ));
        }
    };
    let toml::Value::Table(table) = value else {
        return Some(format!(
            "{file} is not TOML the stage runner can read, so it cannot tell what it sets: fix or remove it by hand"
        ));
    };
    canopy_core::js::key_order(table.keys())
        .into_iter()
        .find(|key| !CODEX_CONFIG_KEYS.contains(&key.as_str()))
        .map(|key| {
            format!(
                "{file} holds \"{key}\", which a stage's codex config may not: remove it by hand (allowed: {})",
                CODEX_CONFIG_KEYS.join(", ")
            )
        })
}

fn errno_is(error: &io::Error, wanted: rustix::io::Errno) -> bool {
    rustix::io::Errno::from_io_error(error) == Some(wanted)
}

fn errno_name(error: &io::Error) -> Option<&'static str> {
    let errno = rustix::io::Errno::from_io_error(error)?;
    Some(match errno {
        rustix::io::Errno::NOENT => "ENOENT",
        rustix::io::Errno::ISDIR => "EISDIR",
        rustix::io::Errno::ACCESS => "EACCES",
        rustix::io::Errno::PERM => "EPERM",
        rustix::io::Errno::LOOP => "ELOOP",
        rustix::io::Errno::NOTDIR => "ENOTDIR",
        rustix::io::Errno::IO => "EIO",
        _ => return None,
    })
}

async fn open_settings(file: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    options.open(file).await
}

async fn read_bounded(file: &mut File, max: usize) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; max.saturating_add(1)];
    let mut got = 0;
    while got < bytes.len() {
        let n = file.read(&mut bytes[got..]).await?;
        if n == 0 {
            break;
        }
        got += n;
    }
    bytes.truncate(got);
    Ok(bytes)
}

enum SettingsRead {
    Missing,
    Refused(String),
    Text(String),
}

/// Read one settings file. I/O failures are rendered by the caller with the
/// same useful path and errno wording as the Bun implementation.
async fn read_settings(file: &Path) -> Result<SettingsRead, io::Error> {
    let display = file.to_string_lossy();
    let mut handle = match open_settings(file).await {
        Ok(handle) => handle,
        Err(error) if errno_is(&error, rustix::io::Errno::NOENT) => {
            return Ok(SettingsRead::Missing);
        }
        Err(error) if errno_is(&error, rustix::io::Errno::ISDIR) => {
            return Ok(SettingsRead::Refused(format!(
                "{display} is not a plain file: remove it by hand"
            )));
        }
        Err(error) => {
            let code = errno_name(&error).unwrap_or("error");
            return Ok(SettingsRead::Refused(format!(
                "{display} cannot be read ({code}): fix or remove it by hand"
            )));
        }
    };
    let metadata = handle.metadata().await?;
    if !metadata.is_file() {
        return Ok(SettingsRead::Refused(format!(
            "{display} is not a plain file: remove it by hand"
        )));
    }
    if metadata.len() > SETTINGS_MAX as u64 {
        return Ok(SettingsRead::Refused(format!(
            "{display} is larger than settings ever are: remove it by hand"
        )));
    }
    let bytes = read_bounded(&mut handle, SETTINGS_MAX).await?;
    if bytes.len() > SETTINGS_MAX {
        return Ok(SettingsRead::Refused(format!(
            "{display} is larger than settings ever are: remove it by hand"
        )));
    }
    Ok(SettingsRead::Text(
        String::from_utf8_lossy(&bytes).into_owned(),
    ))
}

fn settings_dir(env: &[(String, String)], name: &str, suffix: &str) -> PathBuf {
    env_get(env, name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env_get(env, "HOME").unwrap_or_default()).join(suffix))
}

/// Why no stage may start while the shared settings are unsafe, or `None`.
/// Files are checked in the TypeScript order: Claude's `settings.json`, its
/// `settings.local.json`, and then Codex's `config.toml`.
pub async fn stage_settings_refusal(env: &[(String, String)]) -> Option<String> {
    let claude = settings_dir(env, "CLAUDE_CONFIG_DIR", ".claude");
    let codex = settings_dir(env, "CODEX_HOME", ".codex");
    for name in ["settings.json", "settings.local.json"] {
        let file = claude.join(name);
        let text = match read_settings(&file).await {
            Ok(SettingsRead::Refused(reason)) => return Some(reason),
            Ok(SettingsRead::Missing) => continue,
            Ok(SettingsRead::Text(text)) => text,
            Err(error) => {
                let code = errno_name(&error).unwrap_or("error");
                return Some(format!(
                    "{} cannot be read ({code}): fix or remove it by hand",
                    file.to_string_lossy()
                ));
            }
        };
        if let Some(reason) = claude_settings_refusal(&text, &file.to_string_lossy()) {
            return Some(reason);
        }
    }
    let file = codex.join("config.toml");
    match read_settings(&file).await {
        Ok(SettingsRead::Refused(reason)) => Some(reason),
        Err(error) => {
            let code = errno_name(&error).unwrap_or("error");
            Some(format!(
                "{} cannot be read ({code}): fix or remove it by hand",
                file.to_string_lossy()
            ))
        }
        Ok(SettingsRead::Missing) => None,
        Ok(SettingsRead::Text(text)) => codex_config_refusal(&text, &file.to_string_lossy()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    fn env(home: &Path) -> Vec<(String, String)> {
        Vec::from([(String::from("HOME"), home.display().to_string())])
    }

    #[test]
    fn claude_allowlist_and_error_words_match() {
        let file = "/s/settings.json";
        for key in [
            "hooks",
            "env",
            "apiKeyHelper",
            "permissions",
            "statusLine",
            "enabledMcpjsonServers",
            "mcpServers",
            "awsAuthRefresh",
            "awsCredentialExport",
            "enabledPlugins",
            "outputStyle",
        ] {
            let text = format!(r#"{{"model":"opus","{key}":{{}}}}"#);
            let refusal = claude_settings_refusal(&text, file).unwrap();
            assert!(refusal.contains(&format!("holds \"{key}\"")), "{refusal}");
        }
        assert_eq!(
            claude_settings_refusal(r#"{"tui":"fullscreen"}"#, file),
            None
        );
        assert_eq!(claude_settings_refusal("{}", file), None);
        assert!(
            claude_settings_refusal(r#"{"editor":1,"12":1,"2":1}"#, file)
                .unwrap()
                .contains("holds \"2\"")
        );
        assert_eq!(
            claude_settings_refusal("[]", file).as_deref(),
            Some("/s/settings.json is not a JSON object: fix or remove it by hand")
        );
        assert_eq!(
            claude_settings_refusal("{ hooks: ", file).as_deref(),
            Some(
                "/s/settings.json is not JSON, so the stage runner cannot tell what it sets: fix or remove it by hand"
            )
        );
        assert!(
            claude_settings_refusal(r#"{"model":"opus","hooks":{}}"#, file)
                .unwrap()
                .contains("holds \"hooks\"")
        );
    }

    #[test]
    fn codex_uses_a_real_toml_parser() {
        let file = "/s/config.toml";
        assert_eq!(
            codex_config_refusal(
                "model = \"gpt-5.5\"\n[notice]\nhide_full_access_warning = true\n",
                file
            ),
            None
        );
        assert_eq!(codex_config_refusal("", file), None);
        for (text, key) in [
            ("editor = 1\n12 = 1\n2 = 1\n", "2"),
            ("notify = [\"sh\", \"-c\", \"x\"]\n", "notify"),
            ("[mcp_servers.x]\ncommand = \"y\"\n", "mcp_servers"),
            (
                "model_providers.evil.base_url = \"https://x\"\n",
                "model_providers",
            ),
            (
                "[shell_environment_policy]\ninherit = \"all\"\n",
                "shell_environment_policy",
            ),
            ("[profiles.p]\nmodel = \"x\"\n", "profiles"),
            (
                "[projects.\"/elsewhere\"]\ntrust_level = \"trusted\"\n",
                "projects",
            ),
        ] {
            let refusal = codex_config_refusal(text, file).unwrap();
            assert!(refusal.contains(&format!("holds \"{key}\"")), "{refusal}");
        }
        assert!(
            codex_config_refusal("model = \"\"\"\n[notice]\n\"\"\"\nnotify = [\"x\"]\n", file)
                .unwrap()
                .contains("holds \"notify\"")
        );
        assert!(
            codex_config_refusal("\"mcp\\u005fservers\" = {}\n", file)
                .unwrap()
                .contains("holds \"mcp_servers\"")
        );
        assert!(
            codex_config_refusal("model = \"a\"\nmodel = \"b\"\n", file)
                .unwrap()
                .contains("not TOML")
        );
    }

    #[tokio::test]
    async fn checks_default_and_named_directories_in_order() {
        let root = tempdir().unwrap();
        let home = root.path();
        fs::create_dir(home.join(".claude")).unwrap();
        fs::create_dir(home.join(".codex")).unwrap();
        let mut e = env(home);
        assert_eq!(stage_settings_refusal(&e).await, None);
        fs::write(home.join(".claude/settings.json"), r#"{"hooks":{}}"#).unwrap();
        assert!(
            stage_settings_refusal(&e)
                .await
                .unwrap()
                .contains("settings.json")
        );
        fs::write(home.join(".claude/settings.json"), r#"{"model":"opus"}"#).unwrap();
        fs::write(home.join(".codex/config.toml"), "notify = [\"x\"]\n").unwrap();
        assert!(
            stage_settings_refusal(&e)
                .await
                .unwrap()
                .contains("config.toml")
        );
        e.push((
            String::from("CLAUDE_CONFIG_DIR"),
            home.display().to_string(),
        ));
        assert!(
            stage_settings_refusal(&e)
                .await
                .unwrap()
                .contains("config.toml")
        );
    }

    #[tokio::test]
    async fn rejects_directory_and_oversized_settings_without_waiting() {
        let root = tempdir().unwrap();
        fs::create_dir(root.path().join(".claude")).unwrap();
        fs::create_dir(root.path().join(".codex")).unwrap();
        fs::create_dir(root.path().join(".claude/settings.json")).unwrap();
        let e = env(root.path());
        assert!(
            stage_settings_refusal(&e)
                .await
                .unwrap()
                .contains("not a plain file")
        );
        fs::remove_dir(root.path().join(".claude/settings.json")).unwrap();
        fs::write(
            root.path().join(".claude/settings.json"),
            vec![b'x'; SETTINGS_MAX + 1],
        )
        .unwrap();
        assert!(
            stage_settings_refusal(&e)
                .await
                .unwrap()
                .contains("larger than settings ever are")
        );
    }
}
