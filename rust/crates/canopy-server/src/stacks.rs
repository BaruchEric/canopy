//! Compose stack lifecycle helpers for worktree tasks (`src/server/stacks.ts`).
//!
//! The caller supplies the task hub's command runner.  Keeping the runner
//! injectable is important here: `down -v` can remove data, so all lifecycle
//! tests use a fake and no server test is allowed to discover or contact a
//! real Docker daemon.

use canopy_core::compose::{
    COMPOSE_DOWN_MS, ComposeRoots, ParseComposeLs, compose_down_args, compose_ls_args,
    config_inside, foreign_volumes, parse_compose_ls, project_name, volume_ls_args,
};
use canopy_core::exec::{ExecOptions, exec, which};
use canopy_core::worktree::repo_key;
use futures_util::future::BoxFuture;
use std::future::Future;
use std::path::Path;

const READ_MS: u64 = 15_000;

/// The output a compose runner gives the lifecycle helper.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComposeOutput {
    pub code: i32,
    pub out: String,
}

/// A command runner used by a task hub.  The blanket implementation lets a
/// small closure be injected in tests while a server can keep one shared
/// runner object.
pub trait ComposeExec: Send + Sync {
    fn run(
        &self,
        args: Vec<String>,
        cwd: String,
        timeout_ms: u64,
    ) -> BoxFuture<'static, Result<ComposeOutput, String>>;

    /// A production adapter can probe Docker before a task launch. Fixtures
    /// use the default and remain entirely command-injected.
    fn missing(&self) -> BoxFuture<'static, Option<String>> {
        Box::pin(async { None })
    }
}

impl<F, Fut> ComposeExec for F
where
    F: Fn(Vec<String>, String, u64) -> Fut + Send + Sync,
    Fut: Future<Output = Result<ComposeOutput, String>> + Send + 'static,
{
    fn run(
        &self,
        args: Vec<String>,
        cwd: String,
        timeout_ms: u64,
    ) -> BoxFuture<'static, Result<ComposeOutput, String>> {
        Box::pin(self(args, cwd, timeout_ms))
    }
}

/// Options for a stack teardown.  `folders` contains the lexical worktree
/// path and, when it exists, its resolved alias for a symlinked checkout.
#[derive(Clone, Copy, Debug)]
pub struct TeardownOptions<'a> {
    pub volumes: bool,
    pub folders: &'a [String],
}

/// Docker's read-only checks are deliberately run from `/`, just like Bun's
/// server.  A task folder is used only as compose's project source argument
/// when the safe core helper builds the final `down` command.
pub async fn tear_down<C: ComposeExec + ?Sized>(
    c: &C,
    dir: &str,
    roots: ComposeRoots<'_>,
    opts: TeardownOptions<'_>,
) -> Vec<String> {
    let Some(name) = project_name(dir, &roots) else {
        return vec![format!(
            "refused to take down a stack in {dir}: canopy did not make that folder"
        )];
    };
    let finish = format!("run: docker compose -p {name} down");

    let result: Result<Vec<String>, String> = async {
        let listed = c.run(compose_ls_args(&name), "/".into(), READ_MS).await?;
        let project = if listed.code == 0 {
            parse_compose_ls(&listed.out, &name)
        } else {
            ParseComposeLs::Unreadable
        };
        if matches!(project, ParseComposeLs::Unreadable) {
            return Ok(vec![format!(
                "could not read compose project {name}, so it may still be up; {finish}"
            )]);
        }
        if let ParseComposeLs::Project(project) = &project
            && !config_inside(&project.files, opts.folders)
        {
            return Ok(vec![format!(
                "refused to take down {name}: its compose files are {}, not in {dir}",
                if project.files.is_empty() {
                    "unknown".to_string()
                } else {
                    project.files.join(", ")
                }
            )]);
        }

        let mut lines = Vec::new();
        let mut volumes = opts.volumes;
        if volumes {
            let listed = c.run(volume_ls_args(&name), "/".into(), READ_MS).await?;
            let fixed = (listed.code == 0).then(|| foreign_volumes(&listed.out, &name));
            match &fixed {
                None => lines.push(format!(
                    "could not read {name}'s volumes, so they were kept"
                )),
                Some(fixed) if !fixed.is_empty() => lines.push(format!(
                    "kept {name}'s volumes, because {} has a fixed name another stack may share",
                    fixed.join(", ")
                )),
                Some(_) => {}
            }
            volumes = fixed.is_some_and(|fixed| fixed.is_empty());
        }
        let Some(args) = compose_down_args(dir, &roots, volumes) else {
            return Ok(vec![format!(
                "refused to take down a stack in {dir}: canopy did not make that folder"
            )]);
        };
        let down = c.run(args, "/".into(), COMPOSE_DOWN_MS).await?;
        if down.code != 0 {
            let last = down.out.trim().rsplit('\n').next().unwrap_or("");
            lines.push(format!("compose down failed for {name}: {last}; {finish}"));
            return Ok(lines);
        }
        let said = if volumes {
            format!("removed compose stack {name} and its volumes")
        } else if opts.volumes {
            format!("removed compose stack {name}")
        } else {
            format!("stopped compose stack {name}")
        };
        lines.insert(0, said);
        Ok(lines)
    }
    .await;

    match result {
        Ok(lines) => lines,
        Err(error) => vec![format!("compose down failed for {name}: {error}; {finish}")],
    }
}

/// Whether a line means the stack was not safely taken down.  The task hub
/// turns these into its 502 response while still broadcasting the line.
pub fn not_down(line: &str) -> bool {
    line.starts_with("refused")
        || line.starts_with("could not read compose")
        || line.starts_with("compose down failed")
}

/// The folder names compose may report for a path that has disappeared or is
/// a symlink.  This mirrors the server's `namesOf` helper without touching a
/// live stack.
pub fn names_of(dir: &str) -> Vec<String> {
    let path = Path::new(dir);
    let real = std::fs::canonicalize(path).ok().or_else(|| {
        let parent = path.parent()?;
        Some(std::fs::canonicalize(parent).ok()?.join(path.file_name()?))
    });
    match real {
        Some(real) if real.to_string_lossy() != dir => {
            vec![dir.to_owned(), real.to_string_lossy().into_owned()]
        }
        _ => vec![dir.to_owned()],
    }
}

/// The repo whose own stack is deployed by redeploy, not a worktree task.
/// The path key check is intentionally lexical, matching the Bun core helper;
/// package metadata is only the final fallback for a checkout without that
/// conventional name.
pub async fn is_canopy_stack(repo_name: &str, repo_path: &str, self_path: &str) -> bool {
    if repo_name.to_lowercase() == "canopy" || repo_key(repo_path) == repo_key(self_path) {
        return true;
    }
    let package = tokio::fs::read_to_string(Path::new(repo_path).join("package.json")).await;
    let Ok(package) = package else {
        return false;
    };
    serde_json::from_str::<serde_json::Value>(&package)
        .ok()
        .and_then(|v| {
            v.get("name")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .is_some_and(|name| name == "canopy")
}

/// The real Docker adapter.  It is intentionally a tiny adapter around the
/// core process runner so task tests can inject every command and never need
/// Docker installed.
#[derive(Clone, Copy, Debug, Default)]
pub struct RealCompose;

impl RealCompose {
    pub async fn missing(self) -> Option<String> {
        if which("docker").is_none() {
            return Some("docker is not installed on this backend".into());
        }
        let r = exec(
            &["docker", "version", "--format", "{{.Server.Version}}"],
            &ExecOptions {
                cwd: Some("/".into()),
                timeout_ms: Some(5_000),
                ..ExecOptions::default()
            },
        )
        .await;
        (r.code != 0).then_some("docker is not running on this backend".into())
    }
}

impl ComposeExec for RealCompose {
    fn run(
        &self,
        args: Vec<String>,
        cwd: String,
        timeout_ms: u64,
    ) -> BoxFuture<'static, Result<ComposeOutput, String>> {
        Box::pin(async move {
            let mut argv = Vec::with_capacity(args.len() + 1);
            argv.push("docker".to_string());
            argv.extend(args);
            let r = exec(
                &argv,
                &ExecOptions {
                    cwd: Some(cwd),
                    timeout_ms: Some(timeout_ms),
                    ..ExecOptions::default()
                },
            )
            .await;
            Ok(ComposeOutput {
                code: r.code,
                out: format!("{}{}", r.stdout, r.stderr),
            })
        })
    }

    fn missing(&self) -> BoxFuture<'static, Option<String>> {
        Box::pin(RealCompose::missing(*self))
    }
}

pub fn real_compose() -> RealCompose {
    RealCompose
}

#[cfg(test)]
mod tests {
    use super::*;
    use canopy_core::compose::OWN_STACK;
    use std::sync::{Arc, Mutex};
    use tempfile::tempdir;

    const ROOTS: ComposeRoots<'static> = ComposeRoots {
        runs: "/c/worktrees",
        kept: "/c/trees",
    };
    const DIR: &str = "/c/worktrees/app-1a2b3c4d/ab12cd34";
    const NAME: &str = "cw-app-1a2b3c4d-ab12cd34";

    type ComposeCall = (Vec<String>, String, u64);

    #[derive(Clone, Default)]
    struct Fake {
        answers: Arc<Mutex<FakeAnswers>>,
        calls: Arc<Mutex<Vec<ComposeCall>>>,
    }

    #[derive(Clone)]
    struct FakeAnswers {
        ls: ComposeOutput,
        volumes: ComposeOutput,
        down: ComposeOutput,
    }

    impl Default for FakeAnswers {
        fn default() -> Self {
            Self {
                ls: ComposeOutput {
                    code: 0,
                    out: "[]".into(),
                },
                volumes: ComposeOutput {
                    code: 0,
                    out: String::new(),
                },
                down: ComposeOutput {
                    code: 0,
                    out: String::new(),
                },
            }
        }
    }

    impl ComposeExec for Fake {
        fn run(
            &self,
            args: Vec<String>,
            cwd: String,
            timeout_ms: u64,
        ) -> BoxFuture<'static, Result<ComposeOutput, String>> {
            let answers = self.answers.clone();
            self.calls
                .lock()
                .unwrap()
                .push((args.clone(), cwd, timeout_ms));
            Box::pin(async move {
                let answers = answers.lock().unwrap().clone();
                if args.first().map(String::as_str) == Some("volume") {
                    Ok(answers.volumes)
                } else if args.get(1).map(String::as_str) == Some("ls") {
                    Ok(answers.ls)
                } else {
                    Ok(answers.down)
                }
            })
        }
    }

    fn listed(files: &str) -> String {
        serde_json::json!([{
            "Name": NAME,
            "Status": "running(1)",
            "ConfigFiles": files,
        }])
        .to_string()
    }

    fn calls(fake: &Fake) -> Vec<Vec<String>> {
        fake.calls
            .lock()
            .unwrap()
            .iter()
            .map(|(args, _, _)| args.clone())
            .collect()
    }

    #[tokio::test]
    async fn tears_down_with_reads_and_volumes_from_root() {
        let fake = Fake {
            answers: Arc::new(Mutex::new(FakeAnswers {
                ls: ComposeOutput {
                    code: 0,
                    out: listed(&format!("{DIR}/compose.yml")),
                },
                volumes: ComposeOutput {
                    code: 0,
                    out: format!("{NAME}_data\n"),
                },
                ..FakeAnswers::default()
            })),
            ..Fake::default()
        };
        let folders = vec![DIR.to_string()];
        let lines = tear_down(
            &fake,
            DIR,
            ROOTS,
            TeardownOptions {
                volumes: true,
                folders: &folders,
            },
        )
        .await;
        assert_eq!(
            calls(&fake),
            vec![
                compose_ls_args(NAME),
                volume_ls_args(NAME),
                compose_down_args(DIR, &ROOTS, true).unwrap()
            ]
        );
        assert_eq!(
            lines,
            vec![format!("removed compose stack {NAME} and its volumes")]
        );
        assert!(
            fake.calls
                .lock()
                .unwrap()
                .iter()
                .all(|(_, cwd, _)| cwd == "/")
        );
    }

    #[tokio::test]
    async fn preserves_fixed_or_unreadable_volumes() {
        for volumes in [
            ComposeOutput {
                code: 0,
                out: format!("{NAME}_data\nshared-db\n"),
            },
            ComposeOutput {
                code: 1,
                out: String::new(),
            },
        ] {
            let fake = Fake {
                answers: Arc::new(Mutex::new(FakeAnswers {
                    ls: ComposeOutput {
                        code: 0,
                        out: listed(&format!("{DIR}/compose.yml")),
                    },
                    volumes,
                    ..FakeAnswers::default()
                })),
                ..Fake::default()
            };
            let folders = vec![DIR.to_string()];
            let lines = tear_down(
                &fake,
                DIR,
                ROOTS,
                TeardownOptions {
                    volumes: true,
                    folders: &folders,
                },
            )
            .await;
            let down = calls(&fake).pop().unwrap();
            assert_eq!(down, compose_down_args(DIR, &ROOTS, false).unwrap());
            assert!(
                lines
                    .iter()
                    .any(|line| line.contains("kept") || line.contains("could not read"))
            );
        }
    }

    #[tokio::test]
    async fn stops_without_volume_probe_and_cleans_a_project_without_containers() {
        let folders = vec![DIR.to_string()];
        let fake = Fake {
            answers: Arc::new(Mutex::new(FakeAnswers {
                ls: ComposeOutput {
                    code: 0,
                    out: listed(&format!("{DIR}/compose.yml")),
                },
                ..FakeAnswers::default()
            })),
            ..Fake::default()
        };
        let lines = tear_down(
            &fake,
            DIR,
            ROOTS,
            TeardownOptions {
                volumes: false,
                folders: &folders,
            },
        )
        .await;
        assert_eq!(lines, vec![format!("stopped compose stack {NAME}")]);
        assert_eq!(calls(&fake).len(), 2);
        assert_eq!(
            calls(&fake).pop().unwrap(),
            compose_down_args(DIR, &ROOTS, false).unwrap()
        );

        let fake = Fake {
            answers: Arc::new(Mutex::new(FakeAnswers {
                ls: ComposeOutput {
                    code: 0,
                    out: "[]".into(),
                },
                volumes: ComposeOutput {
                    code: 0,
                    out: format!("{NAME}_data\n"),
                },
                ..FakeAnswers::default()
            })),
            ..Fake::default()
        };
        let lines = tear_down(
            &fake,
            DIR,
            ROOTS,
            TeardownOptions {
                volumes: true,
                folders: &folders,
            },
        )
        .await;
        assert_eq!(
            lines,
            vec![format!("removed compose stack {NAME} and its volumes")]
        );
        assert_eq!(
            calls(&fake).pop().unwrap(),
            compose_down_args(DIR, &ROOTS, true).unwrap()
        );
    }

    #[tokio::test]
    async fn refuses_unowned_and_unreadable_projects_without_down() {
        let fake = Fake::default();
        let folders = vec![DIR.to_string()];
        let refused = tear_down(
            &fake,
            "/opt/stacks/canopy",
            ROOTS,
            TeardownOptions {
                volumes: true,
                folders: &folders,
            },
        )
        .await;
        assert!(refused[0].starts_with("refused"));
        assert!(calls(&fake).is_empty());

        let fake = Fake {
            answers: Arc::new(Mutex::new(FakeAnswers {
                ls: ComposeOutput {
                    code: 1,
                    out: String::new(),
                },
                ..FakeAnswers::default()
            })),
            ..Fake::default()
        };
        let lines = tear_down(
            &fake,
            DIR,
            ROOTS,
            TeardownOptions {
                volumes: true,
                folders: &folders,
            },
        )
        .await;
        assert_eq!(calls(&fake).len(), 1);
        assert!(lines[0].contains("could not read compose project"));
        assert!(lines[0].contains(&format!("docker compose -p {NAME} down")));

        let fake = Fake {
            answers: Arc::new(Mutex::new(FakeAnswers {
                ls: ComposeOutput {
                    code: 0,
                    out: "not json".into(),
                },
                ..FakeAnswers::default()
            })),
            ..Fake::default()
        };
        let lines = tear_down(
            &fake,
            DIR,
            ROOTS,
            TeardownOptions {
                volumes: true,
                folders: &folders,
            },
        )
        .await;
        assert_eq!(calls(&fake).len(), 1);
        assert!(lines[0].contains("could not read compose project"));

        let fake = Fake {
            answers: Arc::new(Mutex::new(FakeAnswers {
                ls: ComposeOutput {
                    code: 0,
                    out: listed("/opt/stacks/canopy/docker-compose.yml"),
                },
                ..FakeAnswers::default()
            })),
            ..Fake::default()
        };
        let lines = tear_down(
            &fake,
            DIR,
            ROOTS,
            TeardownOptions {
                volumes: true,
                folders: &folders,
            },
        )
        .await;
        assert_eq!(calls(&fake).len(), 1);
        assert!(lines[0].contains("refused"));
        assert!(lines[0].contains("/opt/stacks/canopy/docker-compose.yml"));
    }

    #[tokio::test]
    async fn handles_bad_down_and_runner_errors_without_throwing() {
        let fake = Fake {
            answers: Arc::new(Mutex::new(FakeAnswers {
                ls: ComposeOutput {
                    code: 0,
                    out: listed(&format!("{DIR}/compose.yml")),
                },
                down: ComposeOutput {
                    code: 1,
                    out: "first\nResource is still in use\n".into(),
                },
                ..FakeAnswers::default()
            })),
            ..Fake::default()
        };
        let folders = vec![DIR.to_string()];
        let lines = tear_down(
            &fake,
            DIR,
            ROOTS,
            TeardownOptions {
                volumes: false,
                folders: &folders,
            },
        )
        .await;
        assert!(lines.join(" ").contains("Resource is still in use"));
        assert!(not_down(&lines[0]));

        let throwing = |_: Vec<String>, _: String, _: u64| async {
            Err::<ComposeOutput, _>("spawn failed".into())
        };
        let lines = tear_down(
            &throwing,
            DIR,
            ROOTS,
            TeardownOptions {
                volumes: true,
                folders: &folders,
            },
        )
        .await;
        assert!(lines.join(" ").contains("spawn failed"));
    }

    #[tokio::test]
    async fn names_of_preserves_a_symlink_alias_and_missing_leaf() {
        let scratch = tempdir().unwrap();
        let real = scratch.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let alias = scratch.path().join("alias");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        #[cfg(unix)]
        {
            let got = names_of(alias.to_str().unwrap());
            assert_eq!(got.len(), 2);
            assert_eq!(got[0], alias.to_string_lossy());
            assert_eq!(
                std::path::PathBuf::from(&got[1]),
                std::fs::canonicalize(&real).unwrap()
            );
        }
        let missing = std::fs::canonicalize(&real).unwrap().join("gone");
        #[cfg(unix)]
        {
            let aliased = alias.join("gone");
            assert_eq!(
                names_of(aliased.to_str().unwrap()),
                [aliased.to_str().unwrap(), missing.to_str().unwrap()]
            );
        }
        let got = names_of(missing.to_str().unwrap());
        assert_eq!(got, vec![missing.to_string_lossy().into_owned()]);
    }

    #[tokio::test]
    async fn recognizes_canopy_by_name_package_or_own_key_only() {
        let scratch = tempdir().unwrap();
        let own = scratch.path().join("checkout");
        let package = scratch.path().join("package");
        let other = scratch.path().join("other");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::create_dir_all(&package).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(
            package.join("package.json"),
            serde_json::json!({"name":"canopy"}).to_string(),
        )
        .unwrap();
        let self_path = own.to_string_lossy();
        assert!(is_canopy_stack("canopy", other.to_str().unwrap(), &self_path).await);
        assert!(is_canopy_stack("app", package.to_str().unwrap(), &self_path).await);
        assert!(is_canopy_stack("app", own.to_str().unwrap(), &self_path).await);
        assert!(!is_canopy_stack("app", other.to_str().unwrap(), &self_path).await);
        assert_eq!(
            OWN_STACK,
            "canopy's own stack is deployed by redeploy, not run as a task"
        );
    }
}
