//! Each health check's record on disk (`src/server/healthstore.ts`, FR-088):
//! its last state changes and when it was last well, in
//! `<config dir>/health-history.json`, so a restart keeps the health page's
//! tapes. The hub asks for a check's record when it first adds the check,
//! and hands over every check after a change; the file is written only
//! when a record differs, through a temp file and a rename at 0600, byte
//! for byte as the TypeScript writes it.
//!
//! A check the hub does not hold keeps its record. After a restart a repo's
//! checks come back only once the repo is scanned, which can be after the
//! first write. A check still missing once the hub has run for `SETTLE` was
//! removed, and its record goes at the next write.

use canopy_core::health::{HISTORY_MAX, HealthCheck, HealthEvent, HealthRecord, HealthState};
use canopy_core::pathx::{basename, dirname, join};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::tree::locale_cmp;

/// how long after a start a check the hub has not added may still come
pub const SETTLE: f64 = 10.0 * 60_000.0;

pub type Clock = Arc<dyn Fn() -> f64 + Send + Sync>;

fn is_time(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n >= 0.0)
}

fn parse_event(v: &Value) -> Option<HealthEvent> {
    let o = v.as_object()?;
    let at = is_time(o.get("at"))?;
    let state = HealthState::parse(o.get("state")?.as_str()?)?;
    let why = match o.get("why")? {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        _ => return None,
    };
    Some(HealthEvent { at, state, why })
}

/// `parseRecords()`: the file read back, every record checked again: a bad
/// event is left out, the rest kept in time order and cut to the cap. The
/// records come in the file's order.
pub fn parse_records(raw: &str) -> Vec<(String, HealthRecord)> {
    let Ok(v) = serde_json::from_str::<Value>(raw) else {
        return vec![];
    };
    let Some(checks) = v.get("checks").and_then(Value::as_object) else {
        return vec![];
    };
    let mut out = vec![];
    for (id, r) in checks {
        let Some(list) = r.get("history").and_then(Value::as_array) else {
            continue;
        };
        let mut history: Vec<HealthEvent> = list.iter().filter_map(parse_event).collect();
        history.sort_by(|a, b| a.at.total_cmp(&b.at));
        let history = history[history.len().saturating_sub(HISTORY_MAX)..].to_vec();
        let last_ok = is_time(r.get("lastOk"));
        if !history.is_empty() || last_ok.is_some() {
            out.push((id.clone(), HealthRecord { last_ok, history }));
        }
    }
    out
}

fn record_value(r: &HealthRecord) -> Value {
    json!({
        "lastOk": r.last_ok.map(canopy_core::js::num),
        "history": serde_json::to_value(&r.history).unwrap_or(Value::Null),
    })
}

/// `text()`: the records sorted by id as `localeCompare` sorts them.
fn text(records: &HashMap<String, HealthRecord>) -> String {
    let mut ids: Vec<&String> = records.keys().collect();
    ids.sort_by(|a, b| locale_cmp(a, b));
    let mut checks = Map::new();
    for id in ids {
        checks.insert(id.clone(), record_value(&records[id]));
    }
    format!("{}\n", json!({ "checks": checks }))
}

struct State {
    kept: HashMap<String, HealthRecord>,
    written: String,
}

/// `HealthRecords`.
pub struct HealthRecords {
    file: String,
    now: Clock,
    started: f64,
    state: Mutex<State>,
    /// one write at a time, the newest text winning
    writing: tokio::sync::Mutex<()>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl HealthRecords {
    pub fn new(file: &str, now: Clock) -> HealthRecords {
        let raw = std::fs::read(file)
            .ok()
            .map(|b| String::from_utf8_lossy(&b).into_owned());
        let kept = raw
            .as_deref()
            .map(parse_records)
            .unwrap_or_default()
            .into_iter()
            .collect();
        HealthRecords {
            file: file.to_string(),
            started: now(),
            now,
            state: Mutex::new(State {
                kept,
                written: raw.unwrap_or_default(),
            }),
            writing: tokio::sync::Mutex::new(()),
        }
    }

    /// `<config dir>/health-history.json` on the system clock.
    pub fn in_config(config_dir: &str) -> HealthRecords {
        HealthRecords::new(
            &join(config_dir, "health-history.json"),
            Arc::new(|| canopy_core::types::now_ms() as f64),
        )
    }

    /// the record a check had, for the hub's first add of it
    pub fn restore(&self, id: &str) -> Option<HealthRecord> {
        lock(&self.state).kept.get(id).cloned()
    }

    /// Every check the hub holds, written when a record changed. Returns
    /// once the write is done; a failed write is said and the next change
    /// tries again.
    pub async fn save(&self, checks: &[HealthCheck]) {
        let body = {
            let mut st = lock(&self.state);
            let mut next: HashMap<String, HealthRecord> = HashMap::new();
            for c in checks {
                if !c.history.is_empty() || c.last_ok.is_some() {
                    next.insert(
                        c.id.clone(),
                        HealthRecord {
                            last_ok: c.last_ok,
                            history: c.history.clone(),
                        },
                    );
                }
            }
            if (self.now)() - self.started < SETTLE {
                for (id, r) in &st.kept {
                    if !checks.iter().any(|c| &c.id == id) {
                        next.insert(id.clone(), r.clone());
                    }
                }
            }
            let body = text(&next);
            st.kept = next;
            if body == st.written {
                None
            } else {
                st.written = body.clone();
                Some(body)
            }
        };
        let _turn = self.writing.lock().await;
        let Some(body) = body else {
            return;
        };
        // a newer text came while this one waited: that one is written
        if lock(&self.state).written != body {
            return;
        }
        let file = self.file.clone();
        let wrote = {
            let body = body.clone();
            tokio::task::spawn_blocking(move || write_private(&file, &body))
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
        };
        if let Err(e) = wrote {
            // the next change writes again rather than taking this as written
            let mut st = lock(&self.state);
            if st.written == body {
                st.written = String::new();
            }
            eprintln!("health: {} not written: {e}", self.file);
        }
    }
}

/// The text through a temp file and a rename, the file 0600 in a 0700 folder.
fn write_private(file: &str, body: &str) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let dir = dirname(file);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|e| e.to_string())?;
    let hex: String = (0..4)
        .map(|_| format!("{:02x}", rand::random::<u8>()))
        .collect();
    let tmp = join(
        &dir,
        &format!(".{}.{}.{hex}.tmp", basename(file), std::process::id()),
    );
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| e.to_string())?;
    f.write_all(body.as_bytes()).map_err(|e| e.to_string())?;
    drop(f);
    std::fs::rename(&tmp, file).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

#[cfg(test)]
mod tests;
