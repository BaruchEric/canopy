//! Atomic files shared by the ranger supervisor and its wake queue.
use std::io;
use std::path::Path;
use tokio::fs;
use tokio::io::AsyncWriteExt;

pub(super) async fn write_private(path: &Path, text: &str) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("ranger file has no parent"))?;
    fs::create_dir_all(dir).await?;
    let temp = dir.join(format!(
        ".ranger-{}-{:016x}.tmp",
        std::process::id(),
        rand::random::<u64>()
    ));
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&temp)
        .await?;
    let saved = async {
        file.write_all(text.as_bytes()).await?;
        file.flush().await?;
        drop(file);
        fs::rename(&temp, path).await
    }
    .await;
    if saved.is_err() {
        let _ = fs::remove_file(temp).await;
    }
    saved
}
