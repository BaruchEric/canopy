//! Synchronize the managed keys in a single sink and record its successful rotations.
use crate::{
    applied::Applied,
    pathx::{dirname, join},
    secretcrypt::open_value,
    secretfile::{MCP_SERVER, SecretFile, SinkDef, get},
    sinks::{apply_keys, decide_key, read_keys, read_sink_file, write_sink_file},
};
use indexmap::IndexMap;
use serde::Serialize;
use std::{future::Future, path::Path};

pub trait SinkIo {
    fn read(&self, path: &str) -> impl Future<Output = Result<Option<String>, String>> + Send;
    fn write(&self, path: &str, text: String) -> impl Future<Output = Result<(), String>> + Send;
}

pub struct FileIo;
impl SinkIo for FileIo {
    async fn read(&self, path: &str) -> Result<Option<String>, String> {
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || read_sink_file(Path::new(&path)))
            .await
            .map_err(|e| e.to_string())?
    }
    async fn write(&self, path: &str, text: String) -> Result<(), String> {
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || write_sink_file(Path::new(&path), &text))
            .await
            .map_err(|e| e.to_string())?
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeyWrite {
    pub key: String,
    pub ok: bool,
}
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct SinkState {
    pub state: IndexMap<String, &'static str>,
    pub error: Option<String>,
    pub writes: Vec<KeyWrite>,
}

pub fn waiting_state(sink: &SinkDef) -> SinkState {
    SinkState {
        state: sink
            .keys
            .iter()
            .map(|(key, _)| (key.clone(), "waiting"))
            .collect(),
        ..Default::default()
    }
}

pub struct SinkSync<'a> {
    pub file: &'a SecretFile,
    pub id: &'a str,
    pub sink: &'a SinkDef,
    pub identity: &'a str,
    pub refusal: Option<&'a str>,
    pub notes: bool,
}

impl SinkSync<'_> {
    pub async fn sync(&self, applied: &mut Applied, io: &impl SinkIo) -> SinkState {
        let mut result = SinkState::default();
        if let Some(reason) = self.refusal.filter(|s| !s.is_empty()) {
            result.error = Some(reason.into());
            return result;
        }
        let sink = self.sink;
        let text = match io.read(&sink.path).await {
            Ok(v) => v,
            Err(e) => {
                result.error = Some(e);
                return result;
            }
        };
        let keys: Vec<_> = sink.keys.iter().map(|(k, _)| k.clone()).collect();
        let values = match text.as_deref() {
            Some(t) => match read_keys(t, &sink.format, &keys, self.notes) {
                Ok(v) => v,
                Err(e) => {
                    result.error = Some(format!("{}: {e}; left as it is", sink.path));
                    return result;
                }
            },
            None => vec![],
        };
        let mut stamps = applied.get(self.id).cloned().unwrap_or_default();
        let mut updates = Vec::new();
        for (key, name) in &sink.keys {
            let Some(secret) = get(&self.file.secrets, name) else {
                result.state.insert(key.clone(), "unknown");
                continue;
            };
            let value = match open_value(&secret.value, self.identity, name, &secret.rotated) {
                Ok(v) => v,
                Err(e) => {
                    result.error = Some(e);
                    result.state.insert(key.clone(), "unknown");
                    continue;
                }
            };
            let have = get(&values, key).and_then(|v| v.as_deref());
            let state = match decide_key(
                stamps.get(key).map(String::as_str),
                &secret.rotated,
                have,
                &value,
            ) {
                "write" => {
                    updates.push((key.clone(), value));
                    if have.is_some() { "waiting" } else { "missing" }
                }
                "same" => {
                    stamps.insert(key.clone(), secret.rotated.clone());
                    "same"
                }
                _ => "drift",
            };
            result.state.insert(key.clone(), state);
        }
        if !updates.is_empty() {
            let next = match apply_keys(text.as_deref(), &sink.format, &updates, self.notes) {
                Ok(v) => v,
                Err(e) => {
                    result.error = Some(format!("{}: {e}", sink.path));
                    return result;
                }
            };
            let write = io.write(&sink.path, next).await;
            for (key, _) in updates {
                if write.is_ok() {
                    let name = get(&sink.keys, &key).expect("key came from this sink");
                    let entry = get(&self.file.secrets, name).expect("opened before writing");
                    stamps.insert(key.clone(), entry.rotated.clone());
                    result.state.insert(key.clone(), "same");
                }
                result.writes.push(KeyWrite {
                    key,
                    ok: write.is_ok(),
                });
            }
            if let Err(e) = write {
                result.error = Some(format!("{} could not be written: {e}", sink.path));
            }
        }
        applied.insert(self.id.to_owned(), stamps);
        result
    }
}

pub fn mcp_env_keep(file: &SecretFile, machine: &str, dir: &str) -> Vec<String> {
    file.sinks
        .iter()
        .filter(|(_, s)| s.machine == machine && dirname(&s.path) == dir)
        .map(|(_, s)| s.path.clone())
        .collect()
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Pruned {
    pub removed: Vec<String>,
    pub failed: Vec<String>,
}

pub(crate) fn is_mcp_env_file(name: &str) -> bool {
    name.strip_suffix(".headers.json")
        .or_else(|| name.strip_suffix(".env"))
        .is_some_and(|server| MCP_SERVER.is_match(server))
}

pub async fn prune_mcp_env(dir: &str, keep: &[String]) -> Pruned {
    let mut result = Pruned::default();
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return result;
    };
    let mut names = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if is_mcp_env_file(&name) {
            let path = join(dir, &name);
            if !keep.contains(&path) {
                names.push(name);
            }
        }
    }
    names.sort();
    for name in names {
        let path = join(dir, &name);
        match tokio::fs::symlink_metadata(&path).await {
            Ok(meta) if !meta.file_type().is_file() => continue,
            Ok(_) => match tokio::fs::remove_file(&path).await {
                Ok(()) => result.removed.push(name),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => result.removed.push(name),
                Err(_) => result.failed.push(name),
            },
            _ => result.failed.push(name),
        }
    }
    result
}

#[cfg(test)]
mod tests;
