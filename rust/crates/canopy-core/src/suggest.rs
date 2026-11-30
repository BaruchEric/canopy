//! Commit-message suggestions: the same prompt, command lines, heuristic and
//! fallback behavior used by the local CLI.

use serde_json::{Map, Value};

use crate::clips::js_slice;
use crate::codexrun::config_flags;
use crate::exec::{ExecOptions, ExecResult, exec, which};
use crate::harness::{harness, takes_provider, toml_string};
use crate::host::parse_locator;
use crate::pathx::{join, js_trim};
use crate::store::config_dir;
use crate::term::stage_env;
use crate::types::RepoFile;

const PROMPT: &str = "Write a git commit message for the changes below.
Output ONLY the commit message: an imperative subject line under 65 characters,
optionally followed by a blank line and up to 3 short \"- \" body lines.
No backticks, no quotes around the message, no commentary.";
const CODEX_PROMPT: &str = "Write a git commit message for the changes below.
Output ONLY the commit message: an imperative subject line under 65 characters,
optionally followed by a blank line and up to 3 short \"- \" body lines.
No backticks, no quotes around the message, no commentary.
Do not run any commands: everything you need is below.";
const SUGGEST_TIMEOUT_MS: u64 = 90_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestionSource {
    Ai,
    Heuristic,
}

impl SuggestionSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ai => "ai",
            Self::Heuristic => "heuristic",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub message: String,
    pub source: SuggestionSource,
}

#[derive(Debug, Clone, Default)]
pub struct SuggestOptions {
    pub seed: bool,
    pub binary: Option<String>,
    pub env: Option<Vec<(String, String)>>,
    pub config_dir: Option<String>,
}

pub fn heuristic_message(files: &[RepoFile]) -> String {
    if files.is_empty() {
        return "update".into();
    }
    let mut areas: Vec<(String, usize)> = Vec::new();
    for file in files {
        let area = file
            .path
            .find('/')
            .map_or_else(|| "root".to_string(), |i| file.path[..i].to_string());
        if let Some((_, count)) = areas.iter_mut().find(|(name, _)| *name == area) {
            *count += 1;
        } else {
            areas.push((area, 1));
        }
    }
    areas.sort_by_key(|a| std::cmp::Reverse(a.1));
    let parts = areas
        .into_iter()
        .take(3)
        .map(|(area, count)| format!("{area} ({count})"))
        .collect::<Vec<_>>();
    let verb = if files.iter().all(|file| file.untracked) {
        "add"
    } else {
        "update"
    };
    format!("{verb} {}", parts.join(", "))
}

pub fn claude_suggest_args(
    agent: &Value,
    prompt: &str,
    provider: &Map<String, Value>,
) -> Vec<String> {
    let mut settings = provider.clone();
    settings.insert("disableAllHooks".into(), Value::Bool(true));
    let mut out = vec![
        "-p".into(),
        prompt.into(),
        "--output-format".into(),
        "text".into(),
        "--settings".into(),
        serde_json::to_string(&Value::Object(settings))
            .unwrap_or_else(|_| r#"{"disableAllHooks":true}"#.into()),
    ];
    let model = setting(agent, "model");
    if model != "default" {
        out.extend(["--model".into(), model.into()]);
    }
    let effort = setting(agent, "effort");
    if effort != "default" {
        out.extend(["--effort".into(), effort.into()]);
    }
    out
}

pub fn codex_suggest_dir(repo_path: &str, scratch: &str) -> String {
    if parse_locator(repo_path).host.is_none() {
        repo_path.into()
    } else {
        scratch.into()
    }
}

pub fn codex_suggest_args(agent: &Value, dir: &str, out: &str, prompt: &str) -> Vec<String> {
    let mut argv = vec![
        "exec".into(),
        "--sandbox".into(),
        "read-only".into(),
        "--ephemeral".into(),
        "--skip-git-repo-check".into(),
        "--color".into(),
        "never".into(),
        "-C".into(),
        dir.into(),
        "-o".into(),
        out.into(),
    ];
    let model = setting(agent, "model");
    if model != "default" {
        argv.extend(["-m".into(), model.into()]);
    }
    if let Some(provider) = agent.get("provider").and_then(Value::as_str)
        && takes_provider("codex", provider)
    {
        argv.extend([
            "-c".into(),
            format!("model_provider={}", toml_string(provider)),
        ]);
    }
    let effort = setting(agent, "effort");
    if effort != "default" {
        argv.extend(["-c".into(), format!("model_reasoning_effort={effort}")]);
    }
    argv.extend(config_flags(setting(agent, "extra")));
    argv.push(prompt.into());
    argv
}

pub async fn suggest_message(
    repo_path: &str,
    files: &[RepoFile],
    agent: &Value,
    options: &SuggestOptions,
) -> Result<Suggestion, String> {
    let harness_id = setting(agent, "harness");
    let binary_name = harness(harness_id).map_or("claude", |info| info.binary);
    let binary = options.binary.clone().or_else(|| which(binary_name));
    if let Some(binary) = binary {
        let context = diff_context(repo_path).await;
        match harness_id {
            "codex" => {
                if let Some(message) =
                    ask_codex(&binary, repo_path, agent, &context, options).await?
                    && !message.is_empty()
                {
                    return Ok(Suggestion {
                        message,
                        source: SuggestionSource::Ai,
                    });
                }
            }
            "claude" => {
                let result = claude_suggest(&binary, agent, &context, options).await?;
                let message = js_trim(&result.stdout);
                if result.code == 0 && !message.is_empty() {
                    return Ok(Suggestion {
                        message: message.into(),
                        source: SuggestionSource::Ai,
                    });
                }
            }
            _ => {}
        }
    }
    Ok(Suggestion {
        message: heuristic_message(files),
        source: SuggestionSource::Heuristic,
    })
}

fn setting<'a>(agent: &'a Value, key: &str) -> &'a str {
    agent.get(key).and_then(Value::as_str).unwrap_or("default")
}

async fn diff_context(repo_path: &str) -> String {
    let (short, staged, unstaged, staged_diff, unstaged_diff) = tokio::join!(
        crate::exec::git(repo_path, &["status", "--short"]),
        crate::exec::git(repo_path, &["diff", "--cached", "--stat"]),
        crate::exec::git(repo_path, &["diff", "--stat"]),
        crate::exec::git(repo_path, &["diff", "--cached"]),
        crate::exec::git(repo_path, &["diff"]),
    );
    let has_staged = !staged.stdout.trim().is_empty();
    let diff = if has_staged {
        js_slice(&staged_diff.stdout, 12_000)
    } else {
        js_slice(&unstaged_diff.stdout, 12_000)
    };
    [
        "## git status --short",
        &short.stdout,
        "## diffstat",
        if has_staged {
            &staged.stdout
        } else {
            &unstaged.stdout
        },
        "## diff (truncated)",
        &diff,
    ]
    .join("\n")
}

fn provider_settings(agent: &Value, options: &SuggestOptions) -> Map<String, Value> {
    let Some(provider) = agent.get("provider").and_then(Value::as_str) else {
        return Map::new();
    };
    if !takes_provider("claude", provider) {
        return Map::new();
    }
    let base = options.config_dir.clone().unwrap_or_else(config_dir);
    let file = join(&join(&base, "providers"), &format!("{provider}.json"));
    let Ok(text) = std::fs::read_to_string(file) else {
        return Map::new();
    };
    serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

async fn claude_suggest(
    binary: &str,
    agent: &Value,
    context: &str,
    options: &SuggestOptions,
) -> Result<ExecResult, String> {
    let provider = provider_settings(agent, options);
    let prompt = format!("{PROMPT}\n\n{context}");
    let argv = {
        let mut out = vec![binary.into()];
        out.extend(claude_suggest_args(agent, &prompt, &provider));
        out
    };
    if !options.seed {
        return Ok(exec(
            &argv,
            &ExecOptions {
                timeout_ms: Some(SUGGEST_TIMEOUT_MS),
                ..Default::default()
            },
        )
        .await);
    }
    let dir = make_temp_dir("canopy-suggest-")?;
    let result = exec(
        &argv,
        &ExecOptions {
            cwd: Some(dir.clone()),
            timeout_ms: Some(SUGGEST_TIMEOUT_MS),
            base: Some(seed_base(options)),
            ..Default::default()
        },
    )
    .await;
    let _ = std::fs::remove_dir_all(dir);
    Ok(result)
}

async fn ask_codex(
    binary: &str,
    repo_path: &str,
    agent: &Value,
    context: &str,
    options: &SuggestOptions,
) -> Result<Option<String>, String> {
    let dir = make_temp_dir("canopy-suggest-")?;
    let out = join(&dir, "message.txt");
    let where_dir = if options.seed {
        dir.clone()
    } else {
        codex_suggest_dir(repo_path, &dir)
    };
    let prompt = format!("{CODEX_PROMPT}\n\n{context}");
    let mut argv = vec![binary.into()];
    argv.extend(codex_suggest_args(agent, &where_dir, &out, &prompt));
    let result = exec(
        &argv,
        &ExecOptions {
            cwd: Some(where_dir),
            timeout_ms: Some(SUGGEST_TIMEOUT_MS),
            base: options.seed.then(|| seed_base(options)),
            ..Default::default()
        },
    )
    .await;
    let message = if result.code == 0 {
        let text = tokio::fs::read_to_string(&out).await.unwrap_or_default();
        js_trim(&text).to_string()
    } else {
        String::new()
    };
    let _ = std::fs::remove_dir_all(dir);
    Ok((!message.is_empty()).then_some(message))
}

fn seed_base(options: &SuggestOptions) -> Vec<(String, String)> {
    let env = options
        .env
        .clone()
        .unwrap_or_else(|| std::env::vars().collect());
    stage_env(&env)
}

fn make_temp_dir(prefix: &str) -> Result<String, String> {
    use rand::Rng as _;
    use std::os::unix::fs::DirBuilderExt as _;
    let base = std::env::temp_dir().to_string_lossy().into_owned();
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut last = None;
    for _ in 0..100 {
        let mut bytes = [0u8; 6];
        rand::rng().fill_bytes(&mut bytes);
        let tail: String = bytes
            .iter()
            .map(|b| LETTERS[*b as usize % LETTERS.len()] as char)
            .collect();
        let dir = join(&base, &format!("{prefix}{tail}"));
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => {
                return Err(format!(
                    "mkdtemp {}: {e}",
                    join(&base, &format!("{prefix}XXXXXX"))
                ));
            }
        }
    }
    Err(last.map_or_else(|| "mkdtemp failed".into(), |e| e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::{ExecOptions, exec};
    use serde_json::json;
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    fn codex(over: Value) -> Value {
        let mut out = json!({
            "harness": "codex",
            "model": "default",
            "effort": "default",
            "yolo": true,
            "extra": ""
        });
        if let (Some(dst), Some(src)) = (out.as_object_mut(), over.as_object()) {
            for (key, value) in src {
                dst.insert(key.clone(), value.clone());
            }
        }
        out
    }

    fn file(path: &str, untracked: bool) -> RepoFile {
        RepoFile {
            path: path.into(),
            orig: None,
            index: ".".into(),
            worktree: "M".into(),
            untracked,
            conflicted: false,
            mtime: None,
        }
    }

    #[test]
    fn claude_at_the_defaults_is_print_mode_with_hooks_off() {
        let agent = json!({
            "harness": "claude",
            "model": "default",
            "effort": "default",
            "yolo": true,
            "extra": ""
        });
        let no_hooks = ["--settings", r#"{"disableAllHooks":true}"#];
        assert_eq!(
            claude_suggest_args(&agent, "P", &Map::new()),
            [
                "-p",
                "P",
                "--output-format",
                "text",
                no_hooks[0],
                no_hooks[1]
            ]
            .map(String::from)
            .to_vec()
        );
        let tuned = json!({
            "harness": "claude",
            "model": "haiku",
            "effort": "low",
            "yolo": true,
            "extra": "--x"
        });
        assert_eq!(
            claude_suggest_args(&tuned, "P", &Map::new()),
            [
                "-p",
                "P",
                "--output-format",
                "text",
                "--settings",
                r#"{"disableAllHooks":true}"#,
                "--model",
                "haiku",
                "--effort",
                "low"
            ]
            .map(String::from)
            .to_vec()
        );
    }

    #[test]
    fn codex_exec_is_read_only_ephemeral_and_writes_the_last_message() {
        let agent = codex(json!({}));
        assert_eq!(
            codex_suggest_args(&agent, "/r", "/tmp/o.txt", "P"),
            [
                "exec",
                "--sandbox",
                "read-only",
                "--ephemeral",
                "--skip-git-repo-check",
                "--color",
                "never",
                "-C",
                "/r",
                "-o",
                "/tmp/o.txt",
                "P"
            ]
            .map(String::from)
            .to_vec()
        );
        let tuned = codex(json!({
            "model": "gpt-5.5",
            "effort": "high",
            "extra": "-c a=1 --search"
        }));
        let args = codex_suggest_args(&tuned, "/r", "/o", "P");
        assert_eq!(
            &args[args.len() - 7..],
            [
                "-m",
                "gpt-5.5",
                "-c",
                "model_reasoning_effort=high",
                "-c",
                "a=1",
                "P"
            ]
            .map(String::from)
            .as_slice()
        );
        let provider = codex(json!({ "model": "gpt-5.5", "provider": "team_1" }));
        let provider_args = codex_suggest_args(&provider, "/r", "/o", "P");
        assert_eq!(
            &provider_args[provider_args.iter().position(|a| a == "-o").unwrap() + 2..],
            ["-m", "gpt-5.5", "-c", r#"model_provider="team_1""#, "P"]
                .map(String::from)
                .as_slice()
        );
        assert!(
            !codex_suggest_args(&codex(json!({ "yolo": true })), "/r", "/o", "P")
                .iter()
                .any(|a| a == "--dangerously-bypass-approvals-and-sandbox")
        );
    }

    #[test]
    fn codex_uses_the_repo_here_and_scratch_for_a_remote_locator() {
        assert_eq!(
            codex_suggest_dir("/srv/dev/app", "/tmp/canopy-suggest-x"),
            "/srv/dev/app"
        );
        assert_eq!(
            codex_suggest_dir("ssh://qnap/share/app", "/tmp/canopy-suggest-x"),
            "/tmp/canopy-suggest-x"
        );
    }

    #[test]
    fn heuristic_names_the_busiest_areas() {
        assert_eq!(heuristic_message(&[]), "update");
        assert_eq!(
            heuristic_message(&[
                file("src/a.ts", false),
                file("src/b.ts", false),
                file("README.md", false)
            ]),
            "update src (2), root (1)"
        );
        assert_eq!(
            heuristic_message(&[file("docs/x.md", true)]),
            "add docs (1)"
        );
    }

    fn standin(path: &Path, output: &str, exit: i32) {
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$PWD\" > '{}.cwd'\nprintf '%s\\n' \"${{GH_TOKEN-}}\" > '{}.token'\nprintf '%s\\n' \"$@\" > '{}.args'\nout=\nprev=\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"-o\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nif [ -n \"$out\" ]; then printf '%s\\n' '{}' > \"$out\"; fi\nprintf '%s\\n' '{}'\nexit {}\n",
            path.display(),
            path.display(),
            path.display(),
            output,
            output,
            exit
        );
        fs::write(path, script).unwrap();
        fs::set_permissions(path, Permissions::from_mode(0o700)).unwrap();
    }

    #[tokio::test]
    async fn seed_runs_both_harnesses_in_scratch_without_canopy_tokens() {
        let repo = tempfile::tempdir().unwrap();
        exec(
            &["git", "init", "-q"],
            &ExecOptions {
                cwd: Some(repo.path().display().to_string()),
                ..Default::default()
            },
        )
        .await;
        for harness in ["codex", "claude"] {
            let bin = tempfile::tempdir().unwrap();
            let path = bin.path().join(harness);
            standin(&path, "feat: a message", 0);
            let agent = if harness == "codex" {
                codex(json!({}))
            } else {
                json!({
                    "harness": "claude",
                    "model": "default",
                    "effort": "default",
                    "yolo": true,
                    "extra": ""
                })
            };
            let got = suggest_message(
                &repo.path().display().to_string(),
                &[],
                &agent,
                &SuggestOptions {
                    seed: true,
                    binary: Some(path.display().to_string()),
                    env: Some(vec![("GH_TOKEN".into(), "gh_secret".into())]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(
                got,
                Suggestion {
                    message: "feat: a message".into(),
                    source: SuggestionSource::Ai
                }
            );
            let cwd = fs::read_to_string(path.with_extension("cwd")).unwrap();
            assert!(!cwd.trim().is_empty());
            assert_ne!(cwd.trim(), repo.path().display().to_string());
            assert_eq!(
                fs::read_to_string(path.with_extension("token")).unwrap(),
                "\n"
            );
            if harness == "codex" {
                let args = fs::read_to_string(path.with_extension("args")).unwrap();
                let lines = args.lines().collect::<Vec<_>>();
                let c = lines.iter().position(|arg| *arg == "-C").unwrap();
                assert!(
                    lines
                        .get(c + 1)
                        .is_some_and(|arg| arg.contains("canopy-suggest-"))
                );
            }
        }
    }

    #[tokio::test]
    async fn missing_or_empty_agent_output_falls_back_to_the_heuristic() {
        let repo = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let path = bin.path().join("claude");
        standin(&path, "", 1);
        let agent = json!({
            "harness": "claude",
            "model": "default",
            "effort": "default",
            "yolo": true,
            "extra": ""
        });
        let got = suggest_message(
            &repo.path().display().to_string(),
            &[file("src/a.ts", false)],
            &agent,
            &SuggestOptions {
                binary: Some(path.display().to_string()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(
            got,
            Suggestion {
                message: "update src (1)".into(),
                source: SuggestionSource::Heuristic
            }
        );
    }

    #[tokio::test]
    async fn provider_file_is_read_from_config_and_broken_files_are_ignored() {
        let cfg = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        exec(
            &["git", "init", "-q"],
            &ExecOptions {
                cwd: Some(repo.path().display().to_string()),
                ..Default::default()
            },
        )
        .await;
        let providers = cfg.path().join("providers");
        fs::create_dir_all(&providers).unwrap();
        fs::write(
            providers.join("local.json"),
            r#"{"env":{"ANTHROPIC_MODEL":"m"}}"#,
        )
        .unwrap();
        fs::write(providers.join("bad.json"), "{").unwrap();
        let bin = tempfile::tempdir().unwrap();
        let path = bin.path().join("claude");
        standin(&path, "feat: x", 0);
        let args_file = path.with_extension("args").display().to_string();
        let settings = |name: &str| {
            let name = name.to_string();
            let repo_path = repo.path().display().to_string();
            let binary = path.display().to_string();
            let config_dir = cfg.path().display().to_string();
            let args_file = args_file.clone();
            async move {
                let agent = json!({
                    "harness": "claude",
                    "model": "default",
                    "effort": "default",
                    "provider": name,
                    "yolo": true,
                    "extra": ""
                });
                suggest_message(
                    &repo_path,
                    &[],
                    &agent,
                    &SuggestOptions {
                        binary: Some(binary),
                        config_dir: Some(config_dir),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
                fs::read_to_string(args_file)
                    .unwrap()
                    .lines()
                    .skip_while(|line| *line != "--settings")
                    .nth(1)
                    .unwrap_or("")
                    .to_string()
            }
        };
        assert_eq!(
            settings("local").await,
            r#"{"env":{"ANTHROPIC_MODEL":"m"},"disableAllHooks":true}"#
        );
        assert_eq!(settings("bad").await, r#"{"disableAllHooks":true}"#);
        assert_eq!(settings("gone").await, r#"{"disableAllHooks":true}"#);
    }

    #[test]
    fn claude_provider_settings_are_merged_before_hooks_are_disabled() {
        let provider = serde_json::from_value::<Map<String, Value>>(json!({
            "env": { "ANTHROPIC_BASE_URL": "http://x" },
            "disableAllHooks": false
        }))
        .unwrap();
        let agent = json!({
            "harness": "claude",
            "model": "default",
            "effort": "default",
            "yolo": true,
            "extra": ""
        });
        let args = claude_suggest_args(&agent, "P", &provider);
        assert_eq!(
            args[args.iter().position(|a| a == "--settings").unwrap() + 1],
            r#"{"env":{"ANTHROPIC_BASE_URL":"http://x"},"disableAllHooks":true}"#
        );
    }
}
