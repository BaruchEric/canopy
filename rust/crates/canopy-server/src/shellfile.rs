//! Resolve a shell's printed file reference on the machine where it runs.
use canopy_core::{
    desk::{Desk, Here},
    exec::{ExecOptions, exec, on_host},
    finder::safe_rel,
    host::{parse_locator, to_locator},
    pathx::{basename, dirname, js_trim_end, relative, resolve_from},
    tmux::session_name,
};

#[derive(Debug, PartialEq)]
pub struct ShellFile {
    pub path: String,
    pub file: String,
    pub preview: Option<String>,
}

pub async fn resolve(
    term: &str,
    launch_path: &str,
    tmux: Option<Vec<String>>,
    repo: &str,
    file: &str,
    reported: Option<&str>,
) -> Result<ShellFile, String> {
    let loc = parse_locator(launch_path);
    let host = loc.host.as_deref();
    let cwd = reported.filter(|v| v.starts_with('/')).unwrap_or(&loc.path);
    let absolute = if let Some(file) = file.strip_prefix("~/") {
        let home = if let Some(host) = host {
            let res = on_host(
                Some(host),
                &["printenv", "HOME"],
                &ExecOptions {
                    timeout_ms: Some(5000),
                    ..Default::default()
                },
            )
            .await;
            let home = js_trim_end(&res.stdout);
            if res.code != 0 || !home.starts_with('/') {
                return Err("The shell's home directory is unavailable".into());
            }
            home.to_owned()
        } else {
            Here.home()
        };
        resolve_from(&home, file)
    } else if !file.starts_with('/')
        && host.is_none()
        && let Some(mut cmd) = tmux
    {
        cmd.extend(["display-message", "-p", "-t"].map(String::from));
        cmd.push(session_name(term));
        cmd.push("#{pane_current_path}".into());
        let res = exec(
            &cmd,
            &ExecOptions {
                timeout_ms: Some(3000),
                ..Default::default()
            },
        )
        .await;
        let pane = res.stdout.strip_suffix('\n').unwrap_or(&res.stdout);
        resolve_from(
            if res.code == 0 && pane.starts_with('/') {
                pane
            } else {
                cwd
            },
            file,
        )
    } else {
        resolve_from(cwd, file)
    };
    let root = parse_locator(repo);
    let inside = |root: &str| safe_rel(&relative(root, &absolute)).map(String::from);
    let mut preview = if loc.host == root.host {
        inside(&root.path)
    } else {
        None
    };
    if preview.is_none()
        && host.is_none()
        && root.host.is_none()
        && let Ok(root) = tokio::fs::canonicalize(&root.path).await
    {
        preview = inside(&root.to_string_lossy());
    }
    Ok(ShellFile {
        path: to_locator(host, &dirname(&absolute)),
        file: basename(&absolute),
        preview,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const REPO: &str = "/repos/demo";
    #[tokio::test]
    async fn repo_and_worktree_file_references() {
        let f = resolve(
            "abc",
            REPO,
            None,
            REPO,
            "../main.ts",
            Some("/repos/demo/src/nested"),
        )
        .await
        .unwrap();
        assert_eq!(
            f,
            ShellFile {
                path: "/repos/demo/src".into(),
                file: "main.ts".into(),
                preview: Some("src/main.ts".into())
            }
        );
        let f = resolve("abc", "/trees/demo-branch", None, REPO, "./main.ts", None)
            .await
            .unwrap();
        assert_eq!(f.path, "/trees/demo-branch");
        assert_eq!(f.preview, None);
    }

    #[tokio::test]
    async fn home_and_remote_files_open_on_the_shells_machine() {
        let f = resolve("abc", REPO, None, REPO, "~/notes.md", None)
            .await
            .unwrap();
        assert_eq!(f.path, Here.home());
        assert_eq!(f.file, "notes.md");
        let f = resolve(
            "abc",
            "ssh://dev/repos/demo",
            None,
            "ssh://dev/repos/demo",
            "/var/tmp/report.txt",
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            f,
            ShellFile {
                path: "ssh://dev/var/tmp".into(),
                file: "report.txt".into(),
                preview: None
            }
        );
    }
}
