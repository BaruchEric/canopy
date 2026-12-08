//! Release and pull request reads shared by the CLI and the board.
mod download;
mod install;
mod jobs;
mod processes;
mod service;
mod unpack;
pub use jobs::{JobControl, LauncherJobs};
pub use service::Launcher;
mod state;
use state::save_build;

use crate::{
    exec::{ExecOptions, ExecResult, exec},
    meta::list_remotes,
    pathx::js_trim,
    remote::{is_github, parse_remote},
};
use serde_json::Value;

/// A checkout as both the server tree and the standalone CLI identify it.
#[derive(Clone, Copy, Debug)]
pub struct LaunchRepo<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub path: &'a str,
    pub host: Option<&'a str>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct LauncherError {
    pub status: u16,
    pub message: String,
}

impl LauncherError {
    fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct GithubRemote {
    pub remote: String,
    pub slug: String,
}

// Both segments are also used as directory names for installed builds.
fn safe_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= 100
        && !matches!(segment, "." | "..")
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

pub async fn github_remote(path: &str) -> Option<GithubRemote> {
    for remote in list_remotes(path).await {
        if let Some(repo) = parse_remote(&remote.url)
            && is_github(&repo.host)
            && safe_segment(&repo.owner)
            && safe_segment(&repo.name)
        {
            return Some(GithubRemote {
                remote: remote.name,
                slug: format!("{}/{}", repo.owner, repo.name),
            });
        }
    }
    None
}

fn gh_response(endpoint: &str, response: ExecResult) -> Result<Value, LauncherError> {
    let stderr = response.stderr.to_ascii_lowercase();
    if response.code == 127
        || stderr.contains("command not found")
        || stderr.contains("no such file")
    {
        return Err(LauncherError::new(
            503,
            "gh is not installed; releases and pull requests are read through it",
        ));
    }
    let body = serde_json::from_str::<Value>(&response.stdout);
    if response.code == 0 {
        return body
            .map_err(|_| LauncherError::new(502, "gh answered with something that is not JSON"));
    }
    let message = body
        .as_ref()
        .ok()
        .and_then(|v| v["message"].as_str())
        .unwrap_or_else(|| js_trim(&response.stderr));
    let status = if message.contains("Not Found") {
        404
    } else {
        502
    };
    if message.is_empty() {
        Err(LauncherError::new(
            status,
            format!("gh api {endpoint} failed"),
        ))
    } else {
        Err(LauncherError::new(status, message))
    }
}

async fn forge_list(
    name: &str,
    path: &str,
    resource: &str,
    what: &str,
) -> Result<Value, LauncherError> {
    let gh = github_remote(path).await.ok_or_else(|| {
        LauncherError::new(
            400,
            format!("{name} has no GitHub remote to read {what} from"),
        )
    })?;
    gh_api(&format!("repos/{}/{resource}", gh.slug)).await
}

async fn gh_api(endpoint: &str) -> Result<Value, LauncherError> {
    let response = exec(
        &["gh", "api", endpoint],
        &ExecOptions {
            timeout_ms: Some(30_000),
            ..Default::default()
        },
    )
    .await;
    gh_response(endpoint, response)
}

/// Builds with a GitHub remote share their installation folder across clones.
/// Local-only checkouts use the full locator's hash to distinguish hosts.
async fn repo_dir(config_dir: &str, path: &str) -> String {
    let builds = crate::pathx::join(config_dir, "builds");
    if let Some(gh) = github_remote(path).await {
        return crate::pathx::join(&builds, &gh.slug);
    }
    let name = crate::pathx::basename(&crate::host::parse_locator(path).path);
    crate::pathx::join(
        &crate::pathx::join(&builds, "_local"),
        &crate::worktree::repo_key_with_name(path, &name),
    )
}

async fn read_state(dir: &str) -> Value {
    tokio::fs::read(crate::pathx::join(dir, "state.json"))
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null)
}

fn release_line(dir: &str, record: &Value, settings: &Value) -> Option<String> {
    let target = &record["target"];
    let name = target["name"]
        .as_str()
        .or_else(|| record["asset"].as_str())
        .filter(|n| !n.is_empty())?;
    let file = crate::pathx::join(dir, name);
    if let Some(template) = settings["launch"].as_str().filter(|s| !s.is_empty()) {
        return Some(crate::launch::fill_launch(template, &file));
    }
    Some(match target["kind"].as_str() {
        Some("bin") => file,
        Some("app") => format!("open -n {}", crate::pathx::basename(&file)),
        _ => format!("open {}", crate::pathx::basename(&file)),
    })
}

/// Installed releases, PR worktrees and the local checkout. Running processes
/// belong to the caller's launcher and do not survive a backend restart.
pub async fn builds(
    config_dir: &str,
    path: &str,
    remote: bool,
    settings: &Value,
    running: impl Fn(&str) -> bool,
) -> Vec<Value> {
    use crate::{
        js,
        launch::{BuildRef, parse_build_key},
        pathx::join,
    };
    use serde_json::json;
    let dir = repo_dir(config_dir, path).await;
    let state = read_state(&dir).await;
    let records = &state["builds"];
    let run_line = settings["run"].as_str().filter(|s| !s.is_empty());
    let add_stats = |row: &mut Value, key: &str| {
        let stats = &state["launches"][key];
        row["launches"] = stats
            .get("count")
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or(json!(0));
        row["lastLaunch"] = stats["last"].clone();
        row["running"] = json!(running(key));
    };
    let mut rows = Vec::new();
    for key in js::keys(Some(records)) {
        let rec = &records[key];
        let (kind, label, folder, what) = match parse_build_key(key) {
            Some(BuildRef::Release { tag }) => {
                let folder = join(&join(&dir, "release"), &tag);
                let line = release_line(&folder, rec, settings);
                ("release", tag, folder, line)
            }
            Some(BuildRef::Pr { number }) => {
                let pr = js::number_string(number);
                (
                    "pr",
                    format!("PR #{pr}"),
                    join(&join(&dir, "pr"), &pr),
                    run_line.map(str::to_string),
                )
            }
            _ => continue,
        };
        if tokio::fs::metadata(&folder).await.is_err() {
            continue;
        }
        let mut row = json!({"key":key,"kind":kind,"label":label,"dir":folder,"what":what});
        if let Some(at) = rec.get("at") {
            row["at"] = at.clone();
        }
        add_stats(&mut row, key);
        if js::truthy_at(rec, "head") {
            row["head"] = rec["head"].clone();
        }
        rows.push(row);
    }
    rows.sort_by(|a, b| {
        if a["kind"] != b["kind"] {
            return (b["kind"] == "release").cmp(&(a["kind"] == "release"));
        }
        js::sort_order(b["at"].as_f64().unwrap_or(f64::NAN) - a["at"].as_f64().unwrap_or(f64::NAN))
    });
    if !remote && (run_line.is_some() || js::truthy_at(settings, "build")) {
        let at = records["local"]
            .get("at")
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or(json!(0));
        let mut row = json!({"key":"local","kind":"local","label":"this checkout","dir":path,"what":run_line,"at":at});
        add_stats(&mut row, "local");
        rows.push(row);
    }
    rows
}

pub fn this_platform() -> crate::launch::Platform {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "linux" => "linux",
        "windows" => "win32",
        _ => "other",
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        _ => "other",
    };
    crate::launch::Platform {
        os: os.into(),
        arch: arch.into(),
    }
}

pub async fn releases(
    name: &str,
    path: &str,
    settings: &Value,
) -> Result<Vec<Value>, LauncherError> {
    let body = forge_list(name, path, "releases?per_page=30", "releases").await?;
    let releases = crate::launch::parse_releases(&body).map_err(|e| LauncherError::new(500, e))?;
    let platform = this_platform();
    let glob = settings["asset"].as_str().unwrap_or("");
    let rows = releases
        .into_iter()
        .map(|release| {
            let names: Vec<_> = release.assets.iter().map(|a| a.name.clone()).collect();
            let pick = crate::launch::pick_asset(&names, &platform, glob);
            let mut row = serde_json::json!(release);
            row["pick"] = serde_json::json!(pick);
            row
        })
        .collect();
    Ok(rows)
}

pub async fn pulls(name: &str, path: &str) -> Result<Vec<crate::launch::Pull>, LauncherError> {
    let body = forge_list(name, path, "pulls?state=open&per_page=50", "pull requests").await?;
    crate::launch::parse_pulls(&body).map_err(|e| LauncherError::new(500, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_current_platform_and_architecture() {
        let platform = this_platform();
        assert!(matches!(
            platform.os.as_str(),
            "darwin" | "linux" | "win32" | "other"
        ));
        assert!(matches!(platform.arch.as_str(), "arm64" | "x64" | "other"));
    }

    #[tokio::test]
    async fn reads_github_remote_and_builds_under_the_config_directory() {
        let scratch = tempfile::tempdir().unwrap();
        let repo = scratch.path().join("checkout");
        let config = scratch.path().join("config");
        let folder = repo.to_str().unwrap();
        let config = config.to_str().unwrap();
        for args in [
            vec!["init", "-q", folder],
            vec![
                "-C",
                folder,
                "remote",
                "add",
                "origin",
                "https://github.com/someone/thing.git",
            ],
        ] {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        assert_eq!(
            github_remote(folder).await,
            Some(GithubRemote {
                remote: "origin".into(),
                slug: "someone/thing".into(),
            })
        );
        assert_eq!(
            repo_dir(config, folder).await,
            format!("{config}/builds/someone/thing")
        );
        let settings = serde_json::json!({});
        assert!(
            builds(config, folder, false, &settings, |_| false)
                .await
                .is_empty()
        );

        let settings = serde_json::json!({"run":"run it"});
        let rows = builds(config, folder, false, &settings, |key| key == "local").await;
        assert_eq!(
            rows,
            vec![
                serde_json::json!({"key":"local","kind":"local","label":"this checkout","dir":folder,"what":"run it","at":0,"launches":0,"lastLaunch":null,"running":true})
            ]
        );
        assert!(
            builds(config, folder, true, &settings, |_| false)
                .await
                .is_empty()
        );
        let other = scratch.path().join("other");
        assert!(
            std::process::Command::new("git")
                .arg("init")
                .arg("-q")
                .arg(&other)
                .status()
                .unwrap()
                .success()
        );
        assert_eq!(github_remote(other.to_str().unwrap()).await, None);
    }

    #[test]
    fn forge_responses_keep_status_and_error_words() {
        for (code, stdout, stderr, status, message) in [
            (
                127,
                "",
                "",
                503,
                "gh is not installed; releases and pull requests are read through it",
            ),
            (
                1,
                r#"{"message":"Not Found"}"#,
                "HTTP 404",
                404,
                "Not Found",
            ),
            (1, "", "  gh failed\n", 502, "gh failed"),
            (1, "null", "", 502, "gh api repos/a/b failed"),
            (
                0,
                "invalid",
                "",
                502,
                "gh answered with something that is not JSON",
            ),
        ] {
            let output = ExecResult {
                code,
                stdout: stdout.into(),
                stderr: stderr.into(),
            };
            let error = gh_response("repos/a/b", output).unwrap_err();
            assert_eq!((error.status, error.message.as_str()), (status, message));
        }
    }
}
