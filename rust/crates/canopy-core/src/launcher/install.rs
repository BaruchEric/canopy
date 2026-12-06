//! Fetch release metadata, stage the asset beside the previous install, and
//! replace it only after a complete download and unpack.
use super::{
    LaunchRepo, LauncherError, download::download, gh_api, github_remote, state, this_platform,
    unpack::unpack,
};
use crate::{
    exec::AbortSignal,
    js::encode_uri_component,
    launch::{self, ReleaseAsset},
};
use serde_json::{Value, json};
use std::path::Path;
use tokio::fs;

pub(super) async fn asset(
    repo: LaunchRepo<'_>,
    tag: &str,
    selected: Option<&str>,
    settings: &Value,
) -> Result<ReleaseAsset, LauncherError> {
    if !launch::is_safe_tag(tag) {
        return Err(LauncherError::new(
            400,
            format!("not a tag canopy can install: {tag}"),
        ));
    }
    let remote = github_remote(repo.path).await.ok_or_else(|| {
        LauncherError::new(
            400,
            format!(
                "{} has no GitHub remote to install releases from",
                repo.name
            ),
        )
    })?;
    let body = gh_api(&format!(
        "repos/{}/releases/tags/{}",
        remote.slug,
        encode_uri_component(tag)
    ))
    .await?;
    let release = launch::parse_releases(&Value::Array(vec![body]))
        .map_err(|e| LauncherError::new(500, e))?
        .into_iter()
        .next()
        .ok_or_else(|| LauncherError::new(404, format!("no release tagged {tag}")))?;
    let names: Vec<_> = release.assets.iter().map(|a| a.name.clone()).collect();
    let name = selected.map(str::to_owned).or_else(|| {
        launch::pick_asset(
            &names,
            &this_platform(),
            settings["asset"].as_str().unwrap_or_default(),
        )
    });
    let name = name.filter(|s| !s.is_empty()).ok_or_else(|| {
        LauncherError::new(
            400,
            format!(
                "{tag} has no asset for this machine; set an asset glob in the launch settings"
            ),
        )
    })?;
    let chosen = release
        .assets
        .into_iter()
        .find(|a| a.name == name)
        .ok_or_else(|| LauncherError::new(400, format!("{tag} has no asset named {name}")))?;
    if !launch::is_safe_asset_name(&name) {
        return Err(LauncherError::new(400, format!("odd asset name: {name}")));
    }
    Ok(chosen)
}

pub(super) async fn install(
    dir: &str,
    tag: &str,
    id: &str,
    asset: &ReleaseAsset,
    signal: &AbortSignal,
    say: impl Fn(&str),
    progress: impl Fn(u64, u64),
) -> Result<(), String> {
    let release = Path::new(dir).join("release");
    fs::create_dir_all(&release)
        .await
        .map_err(|e| e.to_string())?;
    let stage = release.join(format!(".{tag}.install-{id}"));
    let backup = release.join(format!(".{tag}.previous-{id}"));
    let dest = release.join(tag);
    fs::create_dir(&stage).await.map_err(|e| e.to_string())?;
    let result = async {
        let size = if asset.size != 0.0 {
            format!(" ({})", launch::fmt_bytes(asset.size))
        } else {
            String::new()
        };
        say(&format!("downloading {}{size}", asset.name));
        let done = download(asset, &stage, signal, progress).await?;
        say(&format!("downloaded {}", launch::fmt_bytes(done as f64)));
        let target = unpack(
            stage.to_str().ok_or("invalid staging directory")?,
            &asset.name,
            &say,
            signal,
        )
        .await?;
        if let Some(t) = &target {
            say(&format!("ready: {}", t.name));
        } else {
            say("unpacked, but nothing in it looks launchable");
        }
        if signal.aborted() {
            return Err("stopped".into());
        }
        let _commit = state::release_lock(dir).await?;
        if signal.aborted() {
            return Err("stopped".into());
        }
        let existed = match fs::rename(&dest, &backup).await {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.to_string()),
        };
        if let Err(e) = fs::rename(&stage, &dest).await {
            if existed {
                fs::rename(&backup, &dest)
                    .await
                    .map_err(|restore| format!("{e}; restoring previous install: {restore}"))?;
            }
            return Err(e.to_string());
        }
        let key = format!("release:{tag}");
        let asset_name = asset.name.clone();
        let persist = if signal.aborted() {
            Err("stopped".to_owned())
        } else {
            state::update(dir, move |s| {
                let mut record = json!({"at":crate::types::now_ms(),"asset":asset_name});
                if let Some(target) = target {
                    record["target"] = json!(target);
                }
                s["builds"][key] = record;
            })
            .await
        };
        if let Err(error) = persist {
            fs::rename(&dest, &stage).await.map_err(|e| {
                format!(
                    "{error}; retaining previous install at {}: {e}",
                    backup.display()
                )
            })?;
            if existed {
                fs::rename(&backup, &dest)
                    .await
                    .map_err(|e| format!("{error}; restoring previous install: {e}"))?;
            }
            return Err(error);
        }
        if existed {
            let _ = fs::remove_dir_all(&backup).await;
        }
        Ok(())
    }
    .await;
    let _ = fs::remove_dir_all(stage).await;
    result
}

impl super::Launcher {
    pub async fn install(
        &self,
        config: &str,
        repo: LaunchRepo<'_>,
        tag: &str,
        selected: Option<&str>,
        settings: &Value,
    ) -> Result<Value, LauncherError> {
        let key = format!("release:{tag}");
        let _turn = self.turn(repo, &key).await;
        self.jobs.refuse_busy(repo.id, &key)?;
        let chosen = asset(repo, tag, selected, settings).await?;
        let base = super::repo_dir(config, repo.path).await;
        let tag = tag.to_owned();
        self.jobs
            .start_install(
                repo.id,
                &key,
                &format!("install {tag}"),
                move |job| async move {
                    install(
                        &base,
                        &tag,
                        &job.id(),
                        &chosen,
                        &job.signal(),
                        |line| job.say(line),
                        |done, total| job.progress(done, total),
                    )
                    .await
                },
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::AbortController;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn failed_reinstall_preserves_the_old_release_and_success_replaces_it() {
        let scratch = tempfile::tempdir().unwrap();
        let base = scratch.path().to_str().unwrap();
        let release = scratch.path().join("release/v1");
        fs::create_dir_all(&release).await.unwrap();
        fs::write(release.join("old-tool"), "old contents")
            .await
            .unwrap();
        let old = json!({"builds":{"release:v1":{"at":1,"asset":"old-tool"}},"launches":{"release:v1":{"count":4,"last":5}}});
        let bytes = old.to_string();
        let path = scratch.path().join("state.json");
        fs::write(&path, &bytes).await.unwrap();

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for response in [
                b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n".as_slice(),
                b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nnew".as_slice(),
            ] {
                let (mut peer, _) = listener.accept().await.unwrap();
                let mut buffer = [0; 1024];
                let n = peer.read(&mut buffer).await.unwrap();
                assert!(n > 0);
                peer.write_all(response).await.unwrap();
                peer.shutdown().await.unwrap();
            }
        });
        let asset = ReleaseAsset {
            name: "new-tool".into(),
            size: 3.,
            url: format!("http://{addr}/tool"),
            api_url: String::new(),
        };
        let control = AbortController::new();
        assert_eq!(
            install(
                base,
                "v1",
                "aaaaaaaa",
                &asset,
                &control.signal(),
                |_| {},
                |_, _| {}
            )
            .await
            .unwrap_err(),
            "download failed: 503 Service Unavailable"
        );
        assert_eq!(fs::read_to_string(&path).await.unwrap(), bytes);
        assert_eq!(
            fs::read(release.join("old-tool")).await.unwrap(),
            b"old contents"
        );
        install(
            base,
            "v1",
            "bbbbbbbb",
            &asset,
            &control.signal(),
            |_| {},
            |_, _| {},
        )
        .await
        .unwrap();
        server.await.unwrap();
        assert!(!release.join("old-tool").exists());
        assert_eq!(fs::read(release.join("new-tool")).await.unwrap(), b"new");
        let state = super::super::read_state(base).await;
        assert_eq!(
            state["builds"]["release:v1"]["target"],
            json!({"kind":"bin","name":"new-tool"})
        );
        assert_eq!(state["launches"], old["launches"]);
        assert_eq!(
            std::fs::read_dir(release.parent().unwrap())
                .unwrap()
                .count(),
            1
        );
    }
}
