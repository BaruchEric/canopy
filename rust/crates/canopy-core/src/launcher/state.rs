//! The per-repository state.json shared with the Bun launcher.
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path};

/// Lock the directory so two Rust processes updating the same build state
/// serialize even across the atomic rename of state.json. A reader therefore
/// always sees a complete old or new document.
pub(super) async fn update(
    dir: &str,
    change: impl FnOnce(&mut Value) + Send + 'static,
) -> Result<(), String> {
    let dir = dir.to_owned();
    tokio::task::spawn_blocking(move || edit(Path::new(&dir), change))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

/// Serialize a release-directory swap and its state change across native
/// CLI and server processes. The ordinary state lock only covers state.json.
pub(super) async fn release_lock(base: &str) -> Result<fs::File, String> {
    let dir = Path::new(base).join("release");
    tokio::task::spawn_blocking(move || -> std::io::Result<_> {
        fs::create_dir_all(&dir)?;
        let file = fs::File::open(dir)?;
        file.lock()?;
        Ok(file)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

fn edit(dir: &Path, change: impl FnOnce(&mut Value)) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let lock = fs::File::open(dir)?;
    lock.lock()?;
    let path = dir.join("state.json");
    let current: Value = match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Value::Null,
        Err(e) => return Err(e),
    };
    let map = |k: &str| current[k].as_object().cloned().unwrap_or_default();
    let mut state = json!({"builds":map("builds"), "launches":map("launches")});
    change(&mut state);
    let tmp = dir.join(format!(
        "state.json.tmp-{}-{:016x}",
        std::process::id(),
        rand::random::<u64>()
    ));
    let mut f = fs::File::create_new(&tmp)?;
    let result = writeln!(f, "{}", crate::jsjson::stringify_pretty(&state))
        .and_then(|_| fs::rename(&tmp, &path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

pub(super) async fn save_build(dir: &str, key: &str, head: Option<&str>) -> Result<(), String> {
    let key = key.to_owned();
    let head = head.map(str::to_owned);
    update(dir, move |state| {
        let mut record = json!({"at":crate::types::now_ms()});
        if let Some(head) = head {
            record["head"] = head.into();
        }
        state["builds"][key] = record;
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn simultaneous_changes_preserve_both_records_and_bun_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_str().unwrap();
        let (a, b) = tokio::join!(
            update(dir, |s| s["builds"]["local"] = json!({"at":1})),
            update(dir, |s| s["launches"]["local"] =
                json!({"count":1,"last":2})),
        );
        a.unwrap();
        b.unwrap();
        let expected =
            json!({"builds":{"local":{"at":1}},"launches":{"local":{"count":1,"last":2}}});
        assert_eq!(
            fs::read_to_string(tmp.path().join("state.json")).unwrap(),
            format!("{}\n", serde_json::to_string_pretty(&expected).unwrap())
        );
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    }
}
