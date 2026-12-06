//! Durable proposal queue (`src/secrets/pending.ts`).
//!
//! The sealed payload is copied and validated but never opened here.  Writes
//! use a 0600 sibling temporary file followed by rename, so a crash leaves
//! either the previous list or the complete replacement.

use canopy_core::jsjson::{parse, stringify_compact};
use canopy_core::secretwire::{parse_proposals, valid_id as wire_valid_id};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::AsyncWriteExt;

static WRITES: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KeptProposal {
    pub id: String,
    pub p: Value,
    /// Epoch milliseconds.
    pub expires: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PendingRead {
    pub list: Vec<KeptProposal>,
    pub dropped: usize,
}

fn entry(value: &Value) -> Option<KeptProposal> {
    let object = value.as_object()?;
    let id = object.get("id")?.as_str()?;
    if !wire_valid_id(id) {
        return None;
    }
    let expires = object.get("expires")?.as_f64()?;
    if !expires.is_finite() {
        return None;
    }
    // TS calls parseProposals([p]) and keeps the normalized proposal, which
    // drops any fields a future writer may have added to the input object.
    let proposal = object.get("p")?.clone();
    let mut parsed = parse_proposals(&Value::Array(vec![proposal])).ok()?;
    let p = parsed.pop()?;
    Some(KeptProposal {
        id: id.to_owned(),
        p,
        expires,
    })
}

/// The kept proposals and the number of entries that could not be retained.
/// A missing file is empty and loses nothing; an unreadable/malformed file is
/// one dropped list, as in the TypeScript reader.
pub async fn read_pending(path: impl AsRef<Path>) -> PendingRead {
    let path = path.as_ref();
    let text = match tokio::fs::read_to_string(path).await {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return PendingRead {
                list: Vec::new(),
                dropped: 0,
            };
        }
        Err(_) => {
            return PendingRead {
                list: Vec::new(),
                dropped: 1,
            };
        }
    };
    let value = match parse(&text) {
        Ok(Some(value)) => value,
        Ok(None) | Err(_) => {
            return PendingRead {
                list: Vec::new(),
                dropped: 1,
            };
        }
    };
    let Some(values) = value.as_array() else {
        return PendingRead {
            list: Vec::new(),
            dropped: 1,
        };
    };
    let list: Vec<KeptProposal> = values.iter().filter_map(entry).collect();
    PendingRead {
        dropped: values.len() - list.len(),
        list,
    }
}

/// Replace a pending list atomically with a mode-0600 file.
pub async fn write_pending(
    path: impl AsRef<Path>,
    list: &[KeptProposal],
) -> Result<(), std::io::Error> {
    let path = path.as_ref();
    let value = serde_json::to_value(list).map_err(std::io::Error::other)?;
    let text = format!("{}\n", stringify_compact(&value));
    let id = WRITES.fetch_add(1, Ordering::Relaxed);
    let tmp = PathBuf::from(format!(
        "{}.tmp-{}-{}",
        path.display(),
        std::process::id(),
        id
    ));

    let result = async {
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true).mode(0o600);
        let mut file = options.open(&tmp).await?;
        file.write_all(text.as_bytes()).await?;
        file.flush().await?;
        file.sync_all().await?;
        drop(file);
        tokio::fs::rename(&tmp, path).await
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&tmp).await;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::tempdir;

    const AGE: &str =
        "-----BEGIN AGE ENCRYPTED FILE-----\nfixture\n-----END AGE ENCRYPTED FILE-----\n";

    fn one(id: &str, key: &str, extra: Option<Value>) -> KeptProposal {
        let mut p = json!({
            "from": "mac",
            "source": "/Users/e/dev/.env",
            "key": key,
            "sealed": AGE,
            "merges": null,
        });
        if let Some(extra) = extra {
            p.as_object_mut().unwrap().insert("partial".into(), extra);
        }
        KeptProposal {
            id: id.into(),
            p,
            expires: 1_800_000_000_000.0,
        }
    }

    #[tokio::test]
    async fn writes_0600_atomically_round_trips_and_leaves_no_temp_file() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("proposals.json");
        let list = vec![one("a1", "A", None), one("b2", "B", Some(json!(true)))];
        write_pending(&file, &list).await.unwrap();
        assert_eq!(read_pending(&file).await, PendingRead { list, dropped: 0 });
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        write_pending(&file, &[]).await.unwrap();
        assert_eq!(
            read_pending(&file).await,
            PendingRead {
                list: vec![],
                dropped: 0
            }
        );
    }

    #[tokio::test]
    async fn missing_malformed_and_non_list_files_count_drops_like_bun() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("proposals.json");
        assert_eq!(
            read_pending(&file).await,
            PendingRead {
                list: vec![],
                dropped: 0
            }
        );
        tokio::fs::write(&file, "{ torn").await.unwrap();
        assert_eq!(
            read_pending(&file).await,
            PendingRead {
                list: vec![],
                dropped: 1
            }
        );
        tokio::fs::write(&file, r#"{"id":"a1"}"#).await.unwrap();
        assert_eq!(
            read_pending(&file).await,
            PendingRead {
                list: vec![],
                dropped: 1
            }
        );
        tokio::fs::remove_file(&file).await.unwrap();
        tokio::fs::create_dir(&file).await.unwrap();
        assert_eq!(
            read_pending(&file).await,
            PendingRead {
                list: vec![],
                dropped: 1
            }
        );
    }

    #[tokio::test]
    async fn invalid_entries_drop_and_valid_proposals_are_normalized() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("proposals.json");
        let good = one("a1", "A", None);
        let mut with_extra = serde_json::to_value(&good).unwrap();
        with_extra["p"]["same"] = json!("cf_token");
        with_extra["p"]["extra"] = json!(1);
        let mut bad_id = serde_json::to_value(&good).unwrap();
        bad_id["id"] = json!("has space");
        let mut bad_expiry = serde_json::to_value(&good).unwrap();
        bad_expiry["expires"] = json!("soon");
        let mut bad_path = serde_json::to_value(&good).unwrap();
        bad_path["p"]["source"] = json!("relative/.env");
        let mut bad_sealed = serde_json::to_value(&good).unwrap();
        bad_sealed["p"]["sealed"] = json!("plain text, not sealed");
        let mut bad_from = serde_json::to_value(&good).unwrap();
        bad_from["p"]["from"] = json!("../mac");
        let value = json!([
            serde_json::to_value(&good).unwrap(),
            with_extra,
            bad_id,
            bad_expiry,
            bad_path,
            bad_sealed,
            bad_from,
            "a string",
            null
        ]);
        tokio::fs::write(&file, stringify_compact(&value))
            .await
            .unwrap();
        let got = read_pending(&file).await;
        assert_eq!(got.dropped, 7);
        assert_eq!(got.list.len(), 2);
        assert_eq!(got.list[0], good);
        assert_eq!(got.list[1], good);
        assert!(got.list[1].p.get("same").is_none());
        assert!(got.list[1].p.get("extra").is_none());
    }
}
