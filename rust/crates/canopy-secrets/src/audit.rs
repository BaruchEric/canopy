//! The secrets service's append-only audit log (`src/secrets/audit.ts`).
//!
//! Audit records carry names and outcomes, never secret values.  The file is
//! kept at mode 0600 and each record is one JSON line so a damaged final line
//! does not hide the older records.

use canopy_core::secretfile::now_stamp;
use canopy_core::types::now_ms;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

/// The fields accepted by `Audit::add`; the timestamp is assigned by the log.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditFields {
    pub action: String,
    pub name: Option<String>,
    pub ok: bool,
    pub by: Option<String>,
    pub detail: Option<String>,
}

/// One line in the audit log.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditEntry {
    pub at: String,
    #[serde(flatten)]
    pub fields: AuditFields,
}

type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

pub struct Audit {
    file: PathBuf,
    now: Clock,
    io: Arc<Mutex<()>>,
}

impl Audit {
    pub fn new(file: impl Into<PathBuf>) -> Self {
        Self::with_clock(file, now_ms)
    }

    /// Test/integration hook for Bun's injectable `Date.now`.
    pub fn with_clock(
        file: impl Into<PathBuf>,
        now: impl Fn() -> i64 + Send + Sync + 'static,
    ) -> Self {
        Self {
            file: file.into(),
            now: Arc::new(now),
            io: Arc::new(Mutex::new(())),
        }
    }

    /// Append one typed record, setting the file to mode 0600 even when it
    /// already existed with a broader mode.
    pub async fn add(&self, fields: AuditFields) -> Result<(), std::io::Error> {
        let _guard = self.io.lock().await;
        let at = now_stamp(Some((self.now)() as f64)).map_err(std::io::Error::other)?;
        let line = serde_json::to_string(&AuditEntry { at, fields })? + "\n";
        let mut file = tokio::fs::OpenOptions::new();
        file.create(true).append(true).mode(0o600);
        let mut file = file.open(&self.file).await?;
        file.write_all(line.as_bytes()).await?;
        file.flush().await?;
        let mut permissions = file.metadata().await?.permissions();
        permissions.set_mode(0o600);
        file.set_permissions(permissions).await?;
        Ok(())
    }

    /// Return the newest `n` valid records, newest first.  Missing or
    /// unreadable logs are empty, matching Bun's catch-all read.
    pub async fn last(&self, n: usize) -> Vec<Value> {
        if n == 0 {
            return Vec::new();
        }
        let _guard = self.io.lock().await;
        let Ok(bytes) = tokio::fs::read(&self.file).await else {
            return Vec::new();
        };
        // Node's readFile(..., "utf8") replaces invalid byte sequences.
        let text = String::from_utf8_lossy(&bytes);
        text.lines()
            .rev()
            .filter(|line| !line.is_empty())
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .take(n)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicI64, Ordering};
    use tempfile::tempdir;

    fn fields(
        action: &str,
        name: Option<&str>,
        ok: bool,
        by: Option<&str>,
        detail: Option<&str>,
    ) -> AuditFields {
        AuditFields {
            action: action.into(),
            name: name.map(str::to_owned),
            ok,
            by: by.map(str::to_owned),
            detail: detail.map(str::to_owned),
        }
    }

    #[tokio::test]
    async fn appends_0600_and_reads_newest_first_with_iso_milliseconds() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("audit.jsonl");
        let now = AtomicI64::new(1_791_979_200_000);
        let audit = Audit::with_clock(&file, move || now.fetch_add(1000, Ordering::SeqCst));
        audit
            .add(fields("add", Some("cf_token"), true, Some("phone"), None))
            .await
            .unwrap();
        audit
            .add(fields(
                "reveal",
                Some("cf_token"),
                false,
                None,
                Some("no session"),
            ))
            .await
            .unwrap();
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let got = audit.last(10).await;
        assert_eq!(got[0]["action"], "reveal");
        assert_eq!(got[1]["action"], "add");
        assert_eq!(got[0]["at"], "2026-10-14T12:00:01.000Z");
    }

    #[tokio::test]
    async fn missing_and_torn_lines_do_not_hide_older_entries() {
        let dir = tempdir().unwrap();
        let missing = Audit::new(dir.path().join("none.jsonl"));
        assert!(missing.last(5).await.is_empty());

        let file = dir.path().join("audit.jsonl");
        std::fs::write(
            &file,
            format!(
                "{}\n{{torn\n",
                serde_json::to_string(&json!({
                    "at": "2026-10-14T12:00:00.000Z",
                    "action": "add",
                    "name": "cf_token",
                    "ok": true,
                    "by": null,
                    "detail": null
                }))
                .unwrap()
            ),
        )
        .unwrap();
        assert_eq!(missing.last(5).await.len(), 0);
        let audit = Audit::new(&file);
        assert_eq!(audit.last(5).await.len(), 1);
    }

    #[tokio::test]
    async fn keeps_unknown_fields_and_replaces_invalid_utf8_in_parseable_lines() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("audit.jsonl");
        let old = br#"{"at":"2026-10-14T12:00:00.000Z","action":"old","future":true}
{"at":"2026-10-14T12:00:01.000Z","action":"bad-byte","detail":""#;
        let mut bytes = old.to_vec();
        bytes.extend_from_slice(&[0xff, b'"', b'}', b'\n']);
        std::fs::write(&file, bytes).unwrap();
        let got = Audit::new(&file).last(5).await;
        assert_eq!(got.len(), 2);
        assert_eq!(got[1]["future"], true);
        assert_eq!(got[0]["detail"], "�");
    }

    #[tokio::test]
    async fn concurrent_appends_remain_parseable_and_do_not_expose_values() {
        let dir = tempdir().unwrap();
        let audit = Arc::new(Audit::new(dir.path().join("audit.jsonl")));
        let mut tasks = Vec::new();
        for i in 0..32 {
            let audit = audit.clone();
            tasks.push(tokio::spawn(async move {
                audit
                    .add(fields(
                        "sink-sync",
                        Some(&format!("name-{i}")),
                        i % 2 == 0,
                        None,
                        None,
                    ))
                    .await
                    .unwrap();
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
        assert_eq!(audit.last(100).await.len(), 32);
        assert!(
            !tokio::fs::read_to_string(&audit.file)
                .await
                .unwrap()
                .contains("value")
        );
    }
}
