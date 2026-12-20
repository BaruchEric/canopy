//! The app's list of backend addresses, kept in config.json.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::addr::parse_entered;

/// The backends this device lists, one origin each.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    pub backends: Vec<String>,
}

impl Config {
    /// Reads the list. A missing or unreadable file is an empty list.
    /// Each entry must pass the address rules. Its origin is kept, and repeats are dropped.
    /// An entry that fails them is dropped with one log line that does not name it.
    pub fn load(path: &Path) -> Config {
        let mut config = Config::default();
        let Ok(text) = fs::read_to_string(path) else {
            return config;
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            return config;
        };
        let entries = value.get("backends").and_then(Value::as_array);
        for entry in entries.into_iter().flatten() {
            match entry.as_str().map(parse_entered) {
                Some(Ok(entered)) => {
                    config.add(&entered.origin);
                }
                _ => eprintln!("canopy dropped an entry of its backend list that it cannot open"),
            }
        }
        config
    }

    /// Writes the list to a private temp file beside the target, then renames it over.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temp = temp_path(path);
        let body = json!({ "backends": self.backends }).to_string();
        let mut file = private_file(&temp)?;
        file.write_all(body.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temp, path)
    }

    /// Adds an origin. Returns false when it is already listed.
    pub fn add(&mut self, origin: &str) -> bool {
        if self.lists(origin) {
            return false;
        }
        self.backends.push(origin.to_string());
        true
    }

    /// Removes an origin. Returns false when it was not listed.
    pub fn remove(&mut self, origin: &str) -> bool {
        let before = self.backends.len();
        self.backends.retain(|b| b != origin);
        self.backends.len() != before
    }

    /// True when the origin is listed.
    pub fn lists(&self, origin: &str) -> bool {
        self.backends.iter().any(|b| b == origin)
    }
}

fn temp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    path.with_file_name(name)
}

/// Opens a file for writing that only its owner can read, emptying it first.
fn private_file(path: &Path) -> std::io::Result<fs::File> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(0o600);
        let file = options.open(path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        Ok(file)
    }
    #[cfg(not(unix))]
    options.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn missing_or_corrupt_file_is_an_empty_list() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        assert!(
            Config::load(&dir.path().join("none.json"))
                .backends
                .is_empty()
        );
        std::fs::write(&p, "{not json").unwrap();
        assert!(Config::load(&p).backends.is_empty());
    }

    #[test]
    fn bad_and_repeated_entries_are_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        std::fs::write(
            &p,
            r#"{"backends":["http://127.0.0.1:7850","http://192.168.1.10:7850","nonsense://x","http://127.0.0.1:7850/",42,"https://*.example.com","https://(.*)"]}"#,
        )
        .unwrap();
        assert_eq!(Config::load(&p).backends, vec!["http://127.0.0.1:7850"]);
    }

    #[test]
    fn save_round_trips_and_is_private() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        let mut c = Config::default();
        assert!(c.add("https://canopy.example"));
        assert!(!c.add("https://canopy.example"));
        c.save(&p).unwrap();
        assert_eq!(Config::load(&p).backends, c.backends);
        #[cfg(unix)]
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn remove_and_lists() {
        let mut c = Config::default();
        assert!(c.add("https://canopy.example"));
        assert!(c.lists("https://canopy.example"));
        assert!(!c.lists("https://other.example"));
        assert!(c.remove("https://canopy.example"));
        assert!(!c.remove("https://canopy.example"));
        assert!(!c.lists("https://canopy.example"));
    }
}
