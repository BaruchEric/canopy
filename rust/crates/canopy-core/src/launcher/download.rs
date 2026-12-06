//! Download an asset into the install's private staging directory.
use crate::exec::{AbortSignal, ExecOptions, exec};
use crate::launch::ReleaseAsset;
use reqwest::{Client, Url};
use std::{path::Path, sync::OnceLock, time::Duration};
use tokio::io::AsyncWriteExt;

struct Clients {
    public: Client,
    first: Client,
}

fn clients() -> Result<&'static Clients, String> {
    static CLIENTS: OnceLock<Result<Clients, String>> = OnceLock::new();
    CLIENTS
        .get_or_init(|| {
            let _ = rustls::crypto::ring::default_provider().install_default();
            let make = || {
                Client::builder()
                    .connect_timeout(Duration::from_secs(15))
                    .user_agent("canopy")
            };
            Ok(Clients {
                public: make().build().map_err(|e| e.to_string())?,
                first: make()
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .map_err(|e| e.to_string())?,
            })
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn github_asset_api(url: &str) -> Option<Url> {
    let u = Url::parse(url).ok()?;
    (u.scheme() == "https"
        && u.host_str() == Some("api.github.com")
        && u.port_or_known_default() == Some(443)
        && u.username().is_empty()
        && u.password().is_none())
    .then_some(u)
}

async fn token() -> Option<&'static str> {
    static TOKEN: tokio::sync::OnceCell<Option<String>> = tokio::sync::OnceCell::const_new();
    TOKEN
        .get_or_init(|| async {
            let r = exec(
                &["gh", "auth", "token"],
                &ExecOptions {
                    timeout_ms: Some(10_000),
                    ..Default::default()
                },
            )
            .await;
            (r.code == 0 && !r.stdout.trim().is_empty()).then(|| r.stdout.trim().to_owned())
        })
        .await
        .as_deref()
}

// Transport errors may carry a temporary signed download URL.
fn network_error(error: reqwest::Error) -> String {
    error.without_url().to_string()
}

async fn fetch(asset: &ReleaseAsset) -> Result<reqwest::Response, String> {
    let clients = clients()?;
    if let Some(api) = github_asset_api(&asset.api_url)
        && let Some(token) = token().await
    {
        let first = clients
            .first
            .get(api)
            .header("Accept", "application/octet-stream")
            .bearer_auth(token)
            .send()
            .await
            .map_err(network_error)?;
        if first.status().is_redirection()
            && let Some(to) = first.headers().get(reqwest::header::LOCATION)
        {
            let location = first
                .url()
                .join(to.to_str().map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
            return clients
                .public
                .get(location)
                .send()
                .await
                .map_err(network_error);
        }
        return Ok(first);
    }
    clients
        .public
        .get(&asset.url)
        .send()
        .await
        .map_err(network_error)
}

pub(super) async fn download(
    asset: &ReleaseAsset,
    dir: &Path,
    signal: &AbortSignal,
    progress: impl Fn(u64, u64),
) -> Result<u64, String> {
    let transfer = async {
        let mut response = fetch(asset).await?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!(
                "download failed: {} {}",
                status.as_u16(),
                status.canonical_reason().unwrap_or("")
            ));
        }
        let total = response
            .content_length()
            .filter(|n| *n > 0)
            .unwrap_or(asset.size as u64);
        let part = dir.join(format!("{}.part", asset.name));
        let mut file = tokio::fs::File::create_new(&part)
            .await
            .map_err(|e| e.to_string())?;
        let mut done = 0;
        progress(done, total);
        while let Some(bytes) = response.chunk().await.map_err(network_error)? {
            file.write_all(&bytes).await.map_err(|e| e.to_string())?;
            done += bytes.len() as u64;
            progress(done, total);
        }
        file.flush().await.map_err(|e| e.to_string())?;
        drop(file);
        tokio::fs::rename(part, dir.join(&asset.name))
            .await
            .map_err(|e| e.to_string())?;
        Ok(done)
    };
    tokio::select! {biased; _ = signal.wait() => Err("stopped".into()), result = transfer => result }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn credentials_go_only_to_the_github_https_api_origin() {
        assert!(github_asset_api("https://api.github.com/repos/a/b/releases/assets/1").is_some());
        for other in [
            "http://api.github.com/",
            "https://elsewhere.example/",
            "https://api.github.com:8000/",
        ] {
            assert!(github_asset_api(other).is_none());
        }
    }
}
