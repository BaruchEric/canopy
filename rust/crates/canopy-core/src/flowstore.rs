//! Flows on disk (`src/core/flowstore.ts`, all but the lock): one JSON
//! record per flow under the config dir's `flows/`, written through a temp
//! file and a rename so a crash never leaves half a record under the real
//! name. `lockFlows`, `FlowsLock`, the lock's helpers and `bootedAt` are
//! the triggers port's, in `flowslock.rs`.
//!
//! A record is the engine's (`flow::FlowRecord`, JSON in the TypeScript's
//! key order) with the launch root of the server that wrote it, `root`,
//! last. What this writes is what `FlowFiles` writes in the TypeScript, byte
//! for byte: `JSON.stringify` of the record with `root` laid on.

use crate::flow::{is_flow_id, is_request_id};
use crate::harness::is_harness;
use crate::js::stringify;
use crate::pathx::{join, js_cmp};
use crate::sweepstore::parse_equip;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// `flowsDir()`
pub fn flows_dir() -> String {
    join(&crate::store::config_dir(), "flows")
}

/// a temp file this old is a crash's leftover; a younger one may be mid-write
const STRAY_TMP_MS: u128 = 60_000;

/// `SESSION`: `^[0-9A-Za-z][0-9A-Za-z_-]{0,127}$`, never something argv reads as a flag.
fn is_session(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && s.len() <= 128
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// `isStep`: a step's name and status, and the session it may hand to `--resume`.
fn is_step(s: &Value) -> bool {
    let Some(o) = s.as_object() else {
        return false;
    };
    o.get("name").is_some_and(Value::is_string)
        && o.get("status").is_some_and(Value::is_string)
        && o.get("session")
            .is_none_or(|v| v.as_str().is_some_and(is_session))
        && o.get("harness")
            .is_none_or(|v| v.as_str().is_some_and(is_harness))
}

/// `Number.isInteger(v)` for a JSON value.
fn whole(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| n.is_finite() && n.fract() == 0.0)
}

/// `parseFlowRecord()`: a record this canopy can run, or None. It checks
/// the shape the engine relies on (an id fit for a file name, one flow step
/// per workflow step, each an object with a name and a status, a current
/// step in range, the repo's path and the root, and a session, harness,
/// request and card flow's equip of the right shape where there is one);
/// the rest is the engine's own output. A card flow's equip comes back
/// rebuilt as `parseEquip` builds it.
pub fn parse_flow_record(text: &str) -> Option<Value> {
    let mut v: Value = serde_json::from_str(text).ok()?;
    let rec = v.as_object_mut()?;
    if rec.get("v").and_then(whole) != Some(1.0) || !rec.get("before").is_some_and(Value::is_string)
    {
        return None;
    }
    if !rec.get("repoPath").is_some_and(Value::is_string)
        || !rec.get("root").is_some_and(Value::is_string)
    {
        return None;
    }
    if !rec.get("workflow").is_some_and(Value::is_object) {
        return None;
    }
    let wsteps = rec
        .get("workflow")
        .and_then(|w| w.get("steps"))
        .and_then(Value::as_array)
        .map(Vec::len);
    let flow = rec.get_mut("flow").and_then(Value::as_object_mut)?;
    if !flow
        .get("id")
        .and_then(Value::as_str)
        .is_some_and(is_flow_id)
        || !flow.get("repoId").is_some_and(Value::is_string)
    {
        return None;
    }
    let steps = flow.get("steps").and_then(Value::as_array)?;
    if Some(steps.len()) != wsteps || !steps.iter().all(is_step) {
        return None;
    }
    if flow
        .get("request")
        .is_some_and(|r| !r.as_str().is_some_and(is_request_id))
    {
        return None;
    }
    if flow.get("who").is_some_and(|w| !w.is_string()) {
        return None;
    }
    let current = flow.get("current").and_then(whole)?;
    if current < 0.0 || current >= steps.len() as f64 {
        return None;
    }
    if let Some(equip) = flow.get("equip") {
        let equip = parse_equip(equip)?;
        flow.insert("equip".into(), equip);
    }
    Some(v)
}

/// The record as `FlowFiles` writes it: `JSON.stringify({ ...rec, root })`.
pub fn record_text(rec: &Value, root: &str) -> String {
    let mut file: Map<String, Value> = rec.as_object().cloned().unwrap_or_default();
    file.insert("root".into(), Value::String(root.into()));
    stringify(&Value::Object(file))
}

/// `loadFlowRecords()`: the records written for `root`, by file name. One
/// written for another root is left on disk as it is, for the server that
/// runs there; one that cannot be read, or sits under another flow's name,
/// is skipped with a line naming it. Temp files a crash left are cleared
/// first. Blocking: the server reads them once, at its start.
pub fn load_flow_records(root: &str, dir: &str) -> Vec<Value> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    for name in names.iter().filter(|n| n.ends_with(".json.tmp")) {
        let path = join(dir, name);
        let old = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age.as_millis() > STRAY_TMP_MS);
        if old {
            let _ = std::fs::remove_file(&path);
        }
    }
    names.retain(|n| n.ends_with(".json"));
    names.sort_by(|a, b| js_cmp(a, b));
    let mut out = Vec::new();
    for name in names {
        let rec = crate::jsjson::read_text(&join(dir, &name))
            .ok()
            .and_then(|text| parse_flow_record(&text));
        let id = rec
            .as_ref()
            .and_then(|r| r["flow"]["id"].as_str())
            .map(String::from);
        match rec {
            Some(rec) if id.is_some_and(|id| name == format!("{id}.json")) => {
                if rec["root"].as_str() == Some(root) {
                    out.push(rec);
                }
            }
            _ => eprintln!("flows: skipping {name}, not a flow record this canopy can read"),
        }
    }
    out
}

#[derive(Default)]
struct Queue {
    /// the next text to write per id; "" means delete
    pending: HashMap<String, String>,
    writing: HashSet<String>,
}

/// `FlowFiles`: writes records as the engine saves them. Each save is
/// serialized at once and only the newest per flow is written, one write
/// per flow at a time. A failed write goes on to the newer text queued
/// behind it, which is often a flow's last word.
#[derive(Clone)]
pub struct FlowFiles {
    root: String,
    dir: String,
    queue: Arc<Mutex<Queue>>,
    rt: tokio::runtime::Handle,
    /// where a failed write's line goes: stderr, as console.error
    log: Arc<dyn Fn(&str) + Send + Sync>,
}

impl FlowFiles {
    /// `root` is the launch root every record is written for. It must be
    /// made inside a tokio runtime, which runs the writes.
    pub fn new(root: &str, dir: &str) -> FlowFiles {
        FlowFiles::with_log(root, dir, Arc::new(|line: &str| eprintln!("{line}")))
    }

    /// `new`, with a failed write's line handed to `log` instead of stderr.
    pub fn with_log(root: &str, dir: &str, log: Arc<dyn Fn(&str) + Send + Sync>) -> FlowFiles {
        FlowFiles {
            root: root.into(),
            dir: dir.into(),
            queue: Arc::default(),
            rt: tokio::runtime::Handle::current(),
            log,
        }
    }

    fn queue(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn save(&self, rec: &Value) {
        let Some(id) = rec["flow"]["id"].as_str() else {
            return;
        };
        let text = record_text(rec, &self.root);
        self.queue().pending.insert(id.into(), text);
        self.drain(id);
    }

    pub fn forget(&self, id: &str) {
        self.queue().pending.insert(id.into(), String::new());
        self.drain(id);
    }

    /// Resolves once every write queued so far is done.
    pub async fn idle(&self) {
        loop {
            {
                let q = self.queue();
                if q.writing.is_empty() && q.pending.is_empty() {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// One writer per id. The first text is taken now, as the TypeScript's
    /// drain takes it before its first await; a newer one queued meanwhile
    /// follows it.
    fn drain(&self, id: &str) {
        let first = {
            let mut q = self.queue();
            if q.writing.contains(id) {
                return;
            }
            let Some(text) = q.pending.remove(id) else {
                return;
            };
            q.writing.insert(id.into());
            Some(text)
        };
        let me = self.clone();
        let id = id.to_string();
        self.rt.spawn(async move {
            let mut next = first;
            while let Some(text) = next {
                let (dir, file) = (me.dir.clone(), id.clone());
                let wrote = tokio::task::spawn_blocking(move || write(&dir, &file, &text))
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()));
                if let Err(e) = wrote {
                    (me.log)(&format!("flows: could not save {id}: {e}"));
                }
                // one lock for the read and the let-go, so a save between
                // them cannot be left unwritten
                let mut q = me.queue();
                next = q.pending.remove(&id);
                if next.is_none() {
                    q.writing.remove(&id);
                }
            }
        });
    }
}

/// One record's write: the text through `<id>.json.tmp` and a rename, or
/// the file removed for "".
fn write(dir: &str, id: &str, text: &str) -> Result<(), String> {
    use crate::fserr::{bun_message, bun_rename_message};
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let path = join(dir, &format!("{id}.json"));
    if text.is_empty() {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(bun_message(&e, "rm", &path)),
            _ => Ok(()),
        };
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| bun_message(&e, "mkdir", dir))?;
    let tmp = format!("{path}.tmp");
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .map_err(|e| bun_message(&e, "open", &tmp))?;
    std::fs::rename(&tmp, &path).map_err(|e| bun_rename_message(&e, &tmp, &path))
}

#[cfg(test)]
mod tests;
