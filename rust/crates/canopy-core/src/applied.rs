//! What a sink owner last wrote (`src/core/applied.ts`): per sink, per key,
//! the rotation stamp of the value it wrote. `decideKey` (`sinks.ts`) reads
//! it to tell a rotation that must be written from a hand edit that must not
//! be overwritten. Stamps only, never values.

use crate::jsjson::stringify_pretty;
use indexmap::IndexMap;
use serde_json::Value;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Kept in the order the file and later writes give, as a JavaScript object
/// keeps it, so a pass that changes nothing writes the same bytes back
/// (`stringify_pretty` puts array-index keys first, as JavaScript does).
pub type Applied = IndexMap<String, IndexMap<String, String>>;

static WRITES: AtomicU64 = AtomicU64::new(0);

/// Synchronous read of an applied stamps file (`readApplied`).
pub fn read_applied_sync(path: &Path) -> Applied {
    let Ok(bytes) = fs::read(path) else {
        return Applied::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&text) else {
        return Applied::new();
    };
    let mut out = Applied::new();
    for (id, keys) in map {
        let mut inner = IndexMap::new();
        match keys {
            Value::Object(entries) => {
                for (k, v) in entries {
                    if let Value::String(s) = v {
                        inner.insert(k, s);
                    }
                }
            }
            Value::Array(items) => {
                for (i, v) in items.into_iter().enumerate() {
                    if let Value::String(s) = v {
                        inner.insert(i.to_string(), s);
                    }
                }
            }
            _ => continue,
        }
        out.insert(id, inner);
    }
    out
}

/// Async read of an applied stamps file (`readApplied`).
pub async fn read_applied(path: impl AsRef<Path>) -> Applied {
    let path: PathBuf = path.as_ref().to_path_buf();
    tokio::task::spawn_blocking(move || read_applied_sync(&path))
        .await
        .unwrap_or_default()
}

/// Synchronous atomic write of an applied stamps file, mode `0600` (`writeApplied`).
pub fn write_applied_sync(path: &Path, a: &Applied) -> std::io::Result<()> {
    let n = WRITES.fetch_add(1, Ordering::Relaxed) + 1;
    let tmp = PathBuf::from(format!("{}.tmp-{}-{n}", path.display(), std::process::id()));
    let val = serde_json::to_value(a).unwrap_or_else(|_| Value::Object(serde_json::Map::new()));
    let text = format!("{}\n", stringify_pretty(&val));
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(text.as_bytes())?;
    drop(f);
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Async atomic write of an applied stamps file, mode `0600` (`writeApplied`).
pub async fn write_applied(path: impl AsRef<Path>, a: &Applied) -> std::io::Result<()> {
    let path: PathBuf = path.as_ref().to_path_buf();
    let cloned = a.clone();
    tokio::task::spawn_blocking(move || write_applied_sync(&path, &cloned))
        .await
        .map_err(std::io::Error::other)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;
    use tempfile::tempdir;

    #[tokio::test]
    async fn applied_stamps_round_trip_and_missing_file_is_empty() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("applied.json");
        assert_eq!(read_applied(&p).await, Applied::new());

        let mut want = Applied::new();
        want.insert(
            "dns".into(),
            IndexMap::from([("CF_TOKEN".into(), "2026-10-14T12:00:00.000Z".into())]),
        );
        write_applied(&p, &want).await.unwrap();
        assert_eq!(read_applied(&p).await, want);

        let meta = fs::metadata(&p).unwrap();
        assert_eq!(meta.mode() & 0o777, 0o600);
        let raw = fs::read_to_string(&p).unwrap();
        assert_eq!(
            raw,
            "{\n  \"dns\": {\n    \"CF_TOKEN\": \"2026-10-14T12:00:00.000Z\"\n  }\n}\n"
        );
    }

    #[tokio::test]
    async fn a_pass_that_changes_nothing_writes_the_file_back_byte_for_byte() {
        // as the Bun service leaves it: sinks and keys in the order they
        // were first written, not sorted; an index key goes first, as
        // JavaScript orders it
        let dir = tempdir().unwrap();
        let p = dir.path().join("applied.json");
        let text = "{\n  \"7\": {\n    \"B\": \"s3\"\n  },\n  \"tailchan\": {\n    \"ZED\": \"s1\",\n    \"ALPHA\": \"s2\"\n  },\n  \"buzz\": {\n    \"10\": \"s5\",\n    \"KEY\": \"s4\"\n  }\n}\n";
        fs::write(&p, text).unwrap();
        let mut a = read_applied(&p).await;
        write_applied(&p, &a).await.unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), text);

        // a rotation stamps a key where it sits; a new key and a new sink go last
        a.get_mut("tailchan")
            .unwrap()
            .insert("ZED".into(), "s6".into());
        a.get_mut("tailchan")
            .unwrap()
            .insert("NEW".into(), "s7".into());
        a.insert("dns".into(), IndexMap::from([("X".into(), "s8".into())]));
        a.retain(|id, _| id != "7");
        write_applied(&p, &a).await.unwrap();
        assert_eq!(
            fs::read_to_string(&p).unwrap(),
            "{\n  \"tailchan\": {\n    \"ZED\": \"s6\",\n    \"ALPHA\": \"s2\",\n    \"NEW\": \"s7\"\n  },\n  \"buzz\": {\n    \"10\": \"s5\",\n    \"KEY\": \"s4\"\n  },\n  \"dns\": {\n    \"X\": \"s8\"\n  }\n}\n"
        );
    }

    #[tokio::test]
    async fn malformed_or_non_object_applied_reads_empty_and_non_strings_filtered() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("applied.json");

        for bad in ["not json", "[]", "null", "\"str\"", "42"] {
            fs::write(&p, bad).unwrap();
            assert_eq!(read_applied(&p).await, Applied::new(), "input {bad}");
        }

        fs::write(
            &p,
            r#"{"dns":{"OK":"2026-10-14T12:00:00.000Z","NUM":1,"NULL":null},"bad":"nope","nil":null}"#,
        )
        .unwrap();
        let got = read_applied(&p).await;
        let want: Applied = IndexMap::from([(
            "dns".into(),
            IndexMap::from([("OK".into(), "2026-10-14T12:00:00.000Z".into())]),
        )]);
        assert_eq!(got, want);
    }
}
