//! Pure compose-task helpers (`src/core/compose.ts`).
//!
//! This module only validates task arguments, derives the project name from a
//! canopy-created worktree, builds the docker argument vectors, and parses
//! docker's two read-only answers.  It deliberately does not invoke docker or
//! inspect shared state.

use crate::pathx::{js_trim, js_ws};
use serde_json::Value;

/// How long `compose down` gets, in milliseconds.
pub const COMPOSE_DOWN_MS: u64 = 60_000;

/// Canopy's own stack is deployed by redeploy, not run as a task.
pub const OWN_STACK: &str = "canopy's own stack is deployed by redeploy, not run as a task";

/// The two folders canopy makes worktrees under.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ComposeRoots<'a> {
    pub runs: &'a str,
    pub kept: &'a str,
}

/// The config files reported for a matching compose project.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComposeLs {
    pub files: Vec<String>,
}

/// The result of parsing `docker compose ls --format json`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ParseComposeLs {
    /// No project with the exact requested name was reported.
    NoContainers,
    /// A project with the exact name was reported.
    Project(ComposeLs),
    /// Docker did not return a JSON array.
    Unreadable,
}

fn js_tokens(s: &str) -> impl Iterator<Item = &str> {
    s.split(js_ws).filter(|token| !token.is_empty())
}

/// Whether a task is compose-backed.  An explicit `compose` flag wins over
/// the historical `docker compose` command detection.
pub fn is_compose_task(cmd: &str, compose: Option<bool>) -> bool {
    compose.unwrap_or_else(|| {
        let Some(rest) = cmd.strip_prefix("docker") else {
            return false;
        };
        if !rest.chars().next().is_some_and(js_ws) {
            return false;
        }
        let rest = rest.trim_start_matches(js_ws);
        let Some(after) = rest.strip_prefix("compose") else {
            return false;
        };
        after.is_empty() || after.chars().next().is_some_and(js_ws)
    })
}

/// Why a compose task's command cannot run in a worktree, or `None` when it
/// can.  Canopy owns the project name, so an explicit project name is refused.
pub fn compose_cmd_error(cmd: &str) -> Option<&'static str> {
    let names_project = js_tokens(cmd).any(|token| {
        token.starts_with("-p")
            || token == "--project-name"
            || token.starts_with("--project-name=")
            || token.starts_with("COMPOSE_PROJECT_NAME=")
    });
    names_project
        .then_some("this cmd names its own compose project; canopy names the project in a worktree")
}

/// A folder's name in what compose allows.  A dot becomes two dashes, which a
/// repo key or a slug never has, so two names stay two.
fn clean(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        if c == '.' {
            out.push_str("--");
        } else if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-') {
            out.push(c);
        } else {
            // JavaScript's regex has no `u` flag, so a non-BMP character is
            // replaced once per UTF-16 code unit rather than once per scalar.
            out.extend(std::iter::repeat_n('-', c.len_utf16()));
        }
    }
    out
}

/// `<root>/<repo key>/<leaf>` as its two parts; `None` for anything else.
fn under<'a>(dir: &'a str, root: &str) -> Option<(&'a str, &'a str)> {
    let prefix = format!("{root}/");
    let rest = dir.strip_prefix(&prefix)?;
    let mut parts = rest.split('/');
    let key = parts.next()?;
    let leaf = parts.next()?;
    if parts.next().is_some()
        || key.is_empty()
        || leaf.is_empty()
        || matches!(key, "." | "..")
        || matches!(leaf, "." | "..")
    {
        return None;
    }
    Some((key, leaf))
}

/// The project a worktree's stack runs as: `cw-` for a run's, `ck-` for a
/// kept one's.  `None` means the folder is not one of canopy's worktrees.
pub fn project_name(dir: &str, roots: &ComposeRoots<'_>) -> Option<String> {
    if let Some((key, leaf)) = under(dir, roots.runs) {
        return Some(format!("cw-{}-{}", clean(key), clean(leaf)));
    }
    under(dir, roots.kept).map(|(key, leaf)| format!("ck-{}-{}", clean(key), clean(leaf)))
}

/// The one safe way to run `down`: it takes the folder, never an arbitrary
/// project name.  Images are never removed.
pub fn compose_down_args(
    dir: &str,
    roots: &ComposeRoots<'_>,
    volumes: bool,
) -> Option<Vec<String>> {
    let name = project_name(dir, roots)?;
    let mut args = vec!["compose".into(), "-p".into(), name, "down".into()];
    if volumes {
        args.push("-v".into());
    }
    Some(args)
}

/// Arguments for the compose project listing.
pub fn compose_ls_args(name: &str) -> Vec<String> {
    vec![
        "compose".into(),
        "ls".into(),
        "-a".into(),
        "--format".into(),
        "json".into(),
        "--filter".into(),
        format!("name={name}"),
    ]
}

/// Arguments for the labelled volume listing.
pub fn volume_ls_args(name: &str) -> Vec<String> {
    vec![
        "volume".into(),
        "ls".into(),
        "--filter".into(),
        format!("label=com.docker.compose.project={name}"),
        "--format".into(),
        "{{.Name}}".into(),
    ]
}

/// Parse compose's project list, matching the requested project name exactly.
/// Docker's filter is a substring, so the extra exact-match check is required.
pub fn parse_compose_ls(out: &str, name: &str) -> ParseComposeLs {
    if js_trim(out).is_empty() {
        return ParseComposeLs::NoContainers;
    }
    let Ok(Value::Array(list)) = serde_json::from_str::<Value>(out) else {
        return ParseComposeLs::Unreadable;
    };
    let Some(hit) = list.iter().find(|entry| {
        entry
            .as_object()
            .and_then(|object| object.get("Name"))
            .and_then(Value::as_str)
            == Some(name)
    }) else {
        return ParseComposeLs::NoContainers;
    };
    let files = hit
        .as_object()
        .and_then(|object| object.get("ConfigFiles"))
        .and_then(Value::as_str)
        .map(|files| {
            files
                .split(',')
                .filter(|file| !file.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    ParseComposeLs::Project(ComposeLs { files })
}

/// Whether every compose file sits inside the folder, under any of its names
/// (a symlinked temporary folder has two).  With no files this cannot be told.
pub fn config_inside<F, D>(files: &[F], dirs: &[D]) -> bool
where
    F: AsRef<str>,
    D: AsRef<str>,
{
    !files.is_empty()
        && files.iter().all(|file| {
            dirs.iter().any(|dir| {
                let prefix = format!("{}/", dir.as_ref());
                file.as_ref().starts_with(&prefix)
            })
        })
}

/// Volumes labelled to the project but not named after it.  Such a volume was
/// given a fixed name by a compose file and may be shared with another stack.
pub fn foreign_volumes(out: &str, name: &str) -> Vec<String> {
    let prefix = format!("{name}_");
    out.split('\n')
        .map(js_trim)
        .filter(|volume| !volume.is_empty() && !volume.starts_with(&prefix))
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOTS: ComposeRoots<'static> = ComposeRoots {
        runs: "/c/worktrees",
        kept: "/c/trees",
    };

    #[test]
    fn compose_task_uses_explicit_flag_or_docker_compose_prefix() {
        assert!(is_compose_task("docker compose up", None));
        assert!(is_compose_task("docker  compose up -d", None));
        assert!(is_compose_task("docker compose", None));
        assert!(!is_compose_task("bun run dev", None));
        assert!(!is_compose_task("docker-compose up", None));
        assert!(!is_compose_task("docker composer", None));
        assert!(is_compose_task("./up.sh", Some(true)));
        assert!(!is_compose_task("docker compose up", Some(false)));
    }

    #[test]
    fn compose_command_refuses_a_named_project() {
        assert_eq!(compose_cmd_error("docker compose up -d"), None);
        assert_eq!(compose_cmd_error("docker compose --pull always up"), None);
        assert_eq!(compose_cmd_error("docker compose -f a.yml up"), None);
        for command in [
            "docker compose -p x up",
            "docker compose -px up",
            "docker compose --project-name x up",
            "docker compose --project-name=x up",
            "COMPOSE_PROJECT_NAME=x docker compose up",
        ] {
            assert!(
                compose_cmd_error(command)
                    .unwrap()
                    .contains("names its own compose project")
            );
        }
    }

    #[test]
    fn project_name_comes_from_the_worktree_and_kind() {
        assert_eq!(
            project_name("/c/worktrees/app-1a2b3c4d/ab12cd34", &ROOTS),
            Some("cw-app-1a2b3c4d-ab12cd34".into())
        );
        assert_eq!(
            project_name("/c/trees/app-1a2b3c4d/ab12cd34", &ROOTS),
            Some("ck-app-1a2b3c4d-ab12cd34".into())
        );
    }

    #[test]
    fn project_names_clean_without_collapsing_dots_or_distinct_slugs() {
        assert_eq!(
            project_name("/c/trees/My.App-1a2b3c4d/feat-x", &ROOTS),
            Some("ck-my--app-1a2b3c4d-feat-x".into())
        );
        assert_ne!(
            project_name("/c/trees/app-1/a.b", &ROOTS),
            project_name("/c/trees/app-1/a-b", &ROOTS)
        );
        assert_eq!(
            project_name("/c/trees/app-1/😀", &ROOTS),
            Some("ck-app-1---".into())
        );
    }

    #[test]
    fn project_name_is_none_outside_exactly_two_worktree_parts() {
        for dir in [
            "/opt/stacks/canopy",
            "/dev/app",
            "/c/worktrees",
            "/c/trees",
            "/c/worktrees/app-1",
            "/c/worktrees/app-1/ab/cd",
            "/c/worktrees-x/app-1/ab",
            "/c/worktrees/app-1/..",
            "/c/worktrees/../trees",
        ] {
            assert_eq!(project_name(dir, &ROOTS), None, "{dir}");
        }
    }

    #[test]
    fn down_names_only_the_folder_project_and_optionally_volumes() {
        let dir = "/c/worktrees/app-1a2b3c4d/ab12cd34";
        assert_eq!(
            compose_down_args(dir, &ROOTS, true),
            Some(
                ["compose", "-p", "cw-app-1a2b3c4d-ab12cd34", "down", "-v"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect()
            )
        );
        assert_eq!(
            compose_down_args(dir, &ROOTS, false),
            Some(
                ["compose", "-p", "cw-app-1a2b3c4d-ab12cd34", "down"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect()
            )
        );
        assert!(
            !compose_down_args(dir, &ROOTS, true)
                .unwrap()
                .contains(&"--rmi".to_owned())
        );
        for dir in ["/opt/stacks/canopy", "/home/eric/canopy", "canopy", "", "/"] {
            assert_eq!(compose_down_args(dir, &ROOTS, true), None);
            assert_eq!(compose_down_args(dir, &ROOTS, false), None);
        }
    }

    #[test]
    fn compose_and_volume_reads_name_the_requested_project() {
        assert_eq!(
            compose_ls_args("cw-a"),
            [
                "compose",
                "ls",
                "-a",
                "--format",
                "json",
                "--filter",
                "name=cw-a"
            ]
        );
        assert_eq!(
            volume_ls_args("cw-a"),
            [
                "volume",
                "ls",
                "--filter",
                "label=com.docker.compose.project=cw-a",
                "--format",
                "{{.Name}}"
            ]
        );
    }

    #[test]
    fn compose_list_requires_an_exact_name_and_reads_config_files() {
        let out = serde_json::json!([
            {"Name": "cw-app-1-ab", "Status": "running(1)", "ConfigFiles": "/w/a.yml,/w/b.yml"},
            {"Name": "cw-app-1-abc", "Status": "running(1)", "ConfigFiles": "/x/a.yml"}
        ])
        .to_string();
        assert_eq!(
            parse_compose_ls(&out, "cw-app-1-ab"),
            ParseComposeLs::Project(ComposeLs {
                files: vec!["/w/a.yml".into(), "/w/b.yml".into()]
            })
        );
        assert_eq!(
            parse_compose_ls(&out, "cw-app-1"),
            ParseComposeLs::NoContainers
        );
        assert_eq!(parse_compose_ls("[]", "x"), ParseComposeLs::NoContainers);
        assert_eq!(parse_compose_ls("", "x"), ParseComposeLs::NoContainers);
        assert_eq!(
            parse_compose_ls("not json", "x"),
            ParseComposeLs::Unreadable
        );
        assert_eq!(
            parse_compose_ls(r#"[{"Name":"x","ConfigFiles":"/a.yml,, /b.yml,"}]"#, "x"),
            ParseComposeLs::Project(ComposeLs {
                files: vec!["/a.yml".into(), " /b.yml".into()]
            })
        );
    }

    #[test]
    fn config_files_are_inside_any_known_spelling_of_the_folder() {
        assert!(config_inside(
            &["/private/w/a/x.yml"],
            &["/w/a", "/private/w/a"]
        ));
        assert!(config_inside(&["/w/a/x.yml", "/w/a/sub/y.yml"], &["/w/a"]));
        assert!(!config_inside(
            &["/w/a/x.yml", "/opt/stacks/canopy/docker-compose.yml"],
            &["/w/a"]
        ));
        assert!(!config_inside(&["/w/ab/x.yml"], &["/w/a"]));
        assert!(!config_inside::<&str, &str>(&[], &["/w/a"]));
    }

    #[test]
    fn foreign_volumes_are_nonempty_lines_not_named_after_the_project() {
        assert_eq!(
            foreign_volumes("cw-a_data\ncw-a_cache\n", "cw-a"),
            Vec::<String>::new()
        );
        assert_eq!(
            foreign_volumes("cw-a_data\nshared\n\n", "cw-a"),
            vec!["shared"]
        );
        assert_eq!(
            foreign_volumes("cw-a_data\r\nshared\r\n", "cw-a"),
            vec!["shared"]
        );
    }
}
