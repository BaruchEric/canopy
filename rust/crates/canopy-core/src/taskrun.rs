//! The disk and tmux side of tasks (src/core/taskrun.ts).
//!
//! The filesystem helpers take an explicit config directory so callers and
//! tests do not have to change process-wide environment. Tmux commands go
//! through TaskRunExec, which keeps the task engine useful to the server
//! while making its ordering and failure paths testable without a tmux
//! server.

use crate::exec::{ExecOptions, ExecResult, exec, on_host};
use crate::host::{parse_locator, shell_quote};
use crate::jsjson::stringify_pretty;
use crate::pathx::join;
use crate::tasks::{
    LogFile, TASK_FILES, TASK_FILES_SCRIPT, TaskFiles, parse_task_files, parse_task_state,
    start_mark,
};
use crate::term::TermSize;
use crate::tmux::{
    TaskCommand, TaskMeta, TaskPane, has_args, interrupt_args, is_duplicate, no_server,
    parse_task_panes, pipe_args, respawn_args, task_panes_args, task_session_args,
};
use crate::types::now_ms;
use futures_util::future::BoxFuture;
use indexmap::IndexMap;
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};
use std::time::UNIX_EPOCH;
use tokio::io::AsyncWriteExt;

/// The executor used for a task's tmux commands.
pub trait TaskRunExec: Send + Sync {
    fn run(&self, argv: Vec<String>, opts: ExecOptions) -> BoxFuture<'static, ExecResult>;
}

impl<F> TaskRunExec for F
where
    F: Fn(Vec<String>, ExecOptions) -> BoxFuture<'static, ExecResult> + Send + Sync,
{
    fn run(&self, argv: Vec<String>, opts: ExecOptions) -> BoxFuture<'static, ExecResult> {
        self(argv, opts)
    }
}

/// The production executor, kept as a value so the server can share the
/// same generic task functions with scratch tests.
#[derive(Clone, Copy, Debug, Default)]
pub struct RealTaskRun;

impl TaskRunExec for RealTaskRun {
    fn run(&self, argv: Vec<String>, opts: ExecOptions) -> BoxFuture<'static, ExecResult> {
        Box::pin(async move { exec(&argv, &opts).await })
    }
}

pub type TaskState = Map<String, Value>;

/// The stable task session id: the first 128 bits of SHA-256 over
/// path NUL name, as taskTermId does.
pub fn task_term_id(path: &str, name: &str) -> String {
    let digest = Sha256::digest(format!("{path}\0{name}").as_bytes());
    digest[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn tasks_dir(config_dir: &str) -> String {
    join(config_dir, "tasks")
}

pub fn log_dir(config_dir: &str) -> String {
    join(&tasks_dir(config_dir), "logs")
}

pub fn state_path(config_dir: &str) -> String {
    join(&tasks_dir(config_dir), "state.json")
}

pub fn log_path(config_dir: &str, term_id: &str) -> String {
    join(&log_dir(config_dir), &format!("{term_id}.log"))
}

fn old_log_path(config_dir: &str, term_id: &str) -> String {
    format!("{}.1", log_path(config_dir, term_id))
}

fn utf8(bytes: Vec<u8>) -> String {
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Read the task manifest files from a local or remote checkout.
pub async fn read_task_files(locator: &str) -> TaskFiles {
    let parsed = parse_locator(locator);
    if parsed.host.is_some() {
        let command = format!("cd {} && {}", shell_quote(&parsed.path), TASK_FILES_SCRIPT);
        let argv = vec!["sh".to_string(), "-c".to_string(), command];
        let options = ExecOptions {
            timeout_ms: Some(15_000),
            ..ExecOptions::default()
        };
        let answer = on_host(parsed.host.as_deref(), &argv, &options).await;
        return if answer.code == 0 {
            parse_task_files(&answer.stdout)
        } else {
            TaskFiles::default()
        };
    }

    let mut files = TaskFiles::default();
    for (key, name) in TASK_FILES {
        if let Ok(bytes) = tokio::fs::read(join(&parsed.path, name)).await
            && let Some(slot) = files.slot(key)
        {
            *slot = Some(utf8(bytes));
        }
    }
    files
}

/// Read and validate the task state. Missing, malformed and unreadable state
/// are deliberately the empty state, matching the supervisor's restart path.
pub async fn read_task_state(config_dir: &str) -> TaskState {
    let Ok(bytes) = tokio::fs::read(state_path(config_dir)).await else {
        return Map::new();
    };
    parse_task_state(&utf8(bytes))
}

/// Atomically write task state as JavaScript pretty JSON with a newline.
pub async fn write_task_state(config_dir: &str, state: &TaskState) -> Result<(), String> {
    let dir = tasks_dir(config_dir);
    let target = state_path(config_dir);
    let text = format!("{}\n", stringify_pretty(&Value::Object(state.clone())));
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        use std::io::Write;
        std::fs::create_dir_all(&dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(text.as_bytes())?;
        file.persist(target)?;
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// Append a run marker to a task log.
pub async fn append_mark(
    config_dir: &str,
    term_id: &str,
    at: u64,
    cmd: &str,
) -> Result<(), String> {
    tokio::fs::create_dir_all(log_dir(config_dir))
        .await
        .map_err(|error| error.to_string())?;
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path(config_dir, term_id))
        .await
        .map_err(|error| error.to_string())?;
    file.write_all(format!("{}\n", start_mark(at, cmd)).as_bytes())
        .await
        .map_err(|error| error.to_string())?;
    file.flush().await.map_err(|error| error.to_string())
}

/// Move a task log aside once it exceeds cap bytes.
pub async fn rotate_if_big(config_dir: &str, term_id: &str, cap: u64) -> Result<bool, String> {
    let path = log_path(config_dir, term_id);
    let Ok(metadata) = tokio::fs::metadata(&path).await else {
        return Ok(false);
    };
    if metadata.len() <= cap {
        return Ok(false);
    }
    tokio::fs::rename(&path, old_log_path(config_dir, term_id))
        .await
        .map_err(|error| error.to_string())?;
    Ok(true)
}

/// Read the old log followed by the current log. Node's UTF-8 decoder
/// replaces malformed bytes, so this does too.
pub async fn read_log(config_dir: &str, term_id: &str) -> String {
    let mut text = String::new();
    if let Ok(bytes) = tokio::fs::read(old_log_path(config_dir, term_id)).await {
        text.push_str(&utf8(bytes));
    }
    if let Ok(bytes) = tokio::fs::read(log_path(config_dir, term_id)).await {
        text.push_str(&utf8(bytes));
    }
    text
}

fn log_term_id(name: &str) -> Option<&str> {
    let id = name
        .strip_suffix(".log.1")
        .or_else(|| name.strip_suffix(".log"))?;
    (id.len() == 32
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
    .then_some(id)
}

fn modified_ms(metadata: &std::fs::Metadata) -> f64 {
    metadata
        .modified()
        .ok()
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .map_or(0.0, |duration| duration.as_secs_f64() * 1000.0)
}

/// List one entry per task id, retaining the newest mtime of .log and .log.1.
pub async fn list_logs(config_dir: &str) -> Vec<LogFile> {
    let Ok(mut entries) = tokio::fs::read_dir(log_dir(config_dir)).await else {
        return vec![];
    };
    let mut newest: IndexMap<String, f64> = IndexMap::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(term_id) = log_term_id(&name) else {
            continue;
        };
        let mtime = tokio::fs::metadata(entry.path())
            .await
            .as_ref()
            .map_or(0.0, modified_ms);
        newest
            .entry(term_id.to_string())
            .and_modify(|old| *old = (*old).max(mtime))
            .or_insert(mtime);
    }
    newest
        .into_iter()
        .map(|(term_id, mtime)| LogFile { term_id, mtime })
        .collect()
}

pub async fn remove_log(config_dir: &str, term_id: &str) -> Result<(), String> {
    for path in [
        log_path(config_dir, term_id),
        old_log_path(config_dir, term_id),
    ] {
        match tokio::fs::remove_file(path).await {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
}

fn timeout(ms: u64) -> ExecOptions {
    ExecOptions {
        timeout_ms: Some(ms),
        ..ExecOptions::default()
    }
}

fn command_error(result: &ExecResult, fallback: &str) -> String {
    let message = result.stderr.trim();
    if message.is_empty() {
        fallback.to_string()
    } else {
        message.to_string()
    }
}

/// Start or restart a task pane. The pipe is attached before the final
/// respawn so the first output line is durable, and an exited pane is held by
/// a harmless sleep before its pipe is installed again.
pub async fn start_task_session<C: TaskRunExec + ?Sized>(
    runner: &C,
    base: &[String],
    meta: &TaskMeta,
    task: &TaskCommand,
    env: &[(String, String)],
    config_dir: &str,
) -> Result<(), String> {
    tokio::fs::create_dir_all(log_dir(config_dir))
        .await
        .map_err(|error| error.to_string())?;

    let exists = runner.run(has_args(base, &meta.id), timeout(10_000)).await;
    if exists.code != 0 {
        let made = runner
            .run(
                task_session_args(
                    base,
                    meta,
                    TermSize {
                        cols: 120,
                        rows: 32,
                    },
                ),
                timeout(15_000),
            )
            .await;
        if made.code != 0 && !is_duplicate(&made.stderr) {
            return Err(command_error(
                &made,
                "tmux could not make the task's session",
            ));
        }
    }

    let log = log_path(config_dir, &meta.id);
    let mut piped = runner
        .run(pipe_args(base, &meta.id, &log), timeout(10_000))
        .await;
    if piped.code != 0 && piped.stderr.contains("has exited") {
        let held = runner
            .run(
                respawn_args(
                    base,
                    &meta.id,
                    &["sleep".into(), "2147483647".into()],
                    task.dir.as_deref(),
                    &[],
                ),
                timeout(10_000),
            )
            .await;
        if held.code != 0 {
            return Err(command_error(&held, "tmux could not reuse the task's pane"));
        }
        piped = runner
            .run(pipe_args(base, &meta.id, &log), timeout(10_000))
            .await;
    }
    if piped.code != 0 {
        return Err(command_error(
            &piped,
            "tmux could not pipe the task's output",
        ));
    }

    let started = runner
        .run(
            respawn_args(base, &meta.id, &task.command, task.dir.as_deref(), env),
            timeout(10_000),
        )
        .await;
    if started.code != 0 {
        return Err(command_error(&started, "tmux could not start the task"));
    }
    Ok(())
}

pub async fn repipe<C: TaskRunExec + ?Sized>(
    runner: &C,
    base: &[String],
    term_id: &str,
    config_dir: &str,
) -> Result<(), String> {
    let result = runner
        .run(
            pipe_args(base, term_id, &log_path(config_dir, term_id)),
            timeout(10_000),
        )
        .await;
    if result.code == 0 {
        Ok(())
    } else {
        Err(command_error(
            &result,
            "tmux could not pipe the task's output",
        ))
    }
}

pub async fn interrupt_task<C: TaskRunExec + ?Sized>(
    runner: &C,
    base: &[String],
    term_id: &str,
) -> Result<(), String> {
    let result = runner
        .run(interrupt_args(base, term_id), timeout(10_000))
        .await;
    if result.code == 0 {
        Ok(())
    } else {
        Err(command_error(&result, "tmux could not interrupt the task"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskPaneReading {
    List(Vec<TaskPane>),
    NoServer,
    Unavailable,
}

/// Read task panes, distinguishing a stopped tmux server from another tmux
/// failure. This is the Rust equivalent of the TS array/no-server/null union.
pub async fn list_task_panes<C: TaskRunExec + ?Sized>(
    runner: &C,
    base: &[String],
) -> TaskPaneReading {
    let result = runner.run(task_panes_args(base), timeout(10_000)).await;
    if result.code == 0 {
        TaskPaneReading::List(parse_task_panes(&result.stdout, now_ms()))
    } else if no_server(&result.stderr) {
        TaskPaneReading::NoServer
    } else {
        TaskPaneReading::Unavailable
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jsjson::stringify_pretty;
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    use tempfile::tempdir;

    #[derive(Clone, Default)]
    struct FakeTmux {
        calls: Arc<Mutex<Vec<Vec<String>>>>,
    }

    impl TaskRunExec for FakeTmux {
        fn run(&self, argv: Vec<String>, _opts: ExecOptions) -> BoxFuture<'static, ExecResult> {
            let calls = self.calls.clone();
            Box::pin(async move {
                calls.lock().unwrap().push(argv.clone());
                if argv.iter().any(|word| word == "has-session") {
                    return ExecResult::fail(1, "can't find session");
                }
                if argv.iter().any(|word| word == "pipe-pane")
                    && calls
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|call| call.iter().any(|word| word == "pipe-pane"))
                        .count()
                        == 1
                {
                    return ExecResult::fail(1, "pane has exited");
                }
                ExecResult::default()
            })
        }
    }

    #[tokio::test]
    async fn id_and_files_match_taskrun() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        tokio::fs::create_dir_all(repo.join(".canopy"))
            .await
            .unwrap();
        tokio::fs::write(
            repo.join("package.json"),
            b"{\"scripts\":{\"dev\":\"vite\"}}",
        )
        .await
        .unwrap();
        tokio::fs::write(repo.join(".canopy/tasks.json"), b"[]")
            .await
            .unwrap();
        let locator = repo.to_string_lossy().into_owned();
        let files = read_task_files(&locator).await;
        assert_eq!(
            files.pkg.as_deref(),
            Some("{\"scripts\":{\"dev\":\"vite\"}}")
        );
        assert_eq!(files.repo_file.as_deref(), Some("[]"));
        assert_eq!(task_term_id("/r/app", "dev").len(), 32);
        assert_ne!(
            task_term_id("/r/app", "dev"),
            task_term_id("/r/app", "test")
        );
    }

    #[tokio::test]
    async fn state_is_atomic_pretty_and_validated() {
        let dir = tempdir().unwrap();
        let config = dir.path().to_string_lossy().to_string();
        let id = task_term_id("/r", "dev");
        let mut state = Map::new();
        state.insert(
            id,
            json!({"repoId":"r","path":"/r","name":"dev","want":"running","startedAt":1}),
        );
        write_task_state(&config, &state).await.unwrap();
        assert_eq!(read_task_state(&config).await, state);
        let raw = tokio::fs::read_to_string(state_path(&config))
            .await
            .unwrap();
        assert_eq!(
            raw,
            format!("{}\n", stringify_pretty(&Value::Object(state)))
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = tokio::fs::metadata(state_path(&config))
                .await
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[tokio::test]
    async fn marks_rotate_read_and_list() {
        let dir = tempdir().unwrap();
        let config = dir.path().to_string_lossy().to_string();
        let id = task_term_id("/r", "log");
        append_mark(&config, &id, 1000, "a").await.unwrap();
        let previous = read_log(&config, &id).await;
        tokio::fs::write(
            log_path(&config, &id),
            format!("{previous}{}\n", "x".repeat(50)),
        )
        .await
        .unwrap();
        assert!(rotate_if_big(&config, &id, 10).await.unwrap());
        append_mark(&config, &id, 2000, "b").await.unwrap();
        assert!(!rotate_if_big(&config, &id, 1000).await.unwrap());
        let text = read_log(&config, &id).await;
        assert!(text.starts_with("--- started 1000 · a ---\n"));
        assert!(text.ends_with("--- started 2000 · b ---\n"));
        assert_eq!(list_logs(&config).await.len(), 1);
        remove_log(&config, &id).await.unwrap();
        assert!(list_logs(&config).await.is_empty());
        std::os::unix::fs::symlink(dir.path().join("absent"), log_path(&config, &id)).unwrap();
        let logs = list_logs(&config).await;
        assert_eq!(logs[0].term_id, id);
        assert_eq!(logs[0].mtime, 0.0);
    }

    #[tokio::test]
    async fn task_start_pipes_before_respawn_and_recovers_exited_pane() {
        let dir = tempdir().unwrap();
        let config = dir.path().to_string_lossy().to_string();
        let fake = FakeTmux::default();
        let id = task_term_id("/r", "dev");
        let meta = TaskMeta {
            id: id.clone(),
            repo_id: "repo".into(),
            path: "/r".into(),
            task: "dev".into(),
            tree: None,
        };
        start_task_session(
            &fake,
            &["tmux".into()],
            &meta,
            &crate::tmux::task_command("/r", "echo hi", None, None),
            &[("A".into(), "1".into())],
            &config,
        )
        .await
        .unwrap();
        let calls = fake.calls.lock().unwrap().clone();
        let names = calls
            .iter()
            .filter_map(|call| {
                call.iter().find(|word| {
                    matches!(
                        word.as_str(),
                        "has-session" | "new-session" | "pipe-pane" | "respawn-pane"
                    )
                })
            })
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                "has-session",
                "new-session",
                "pipe-pane",
                "respawn-pane",
                "pipe-pane",
                "respawn-pane"
            ]
        );
        assert!(calls[2].iter().any(|word| word.contains(&id)));
    }

    #[tokio::test]
    async fn task_pane_reading_distinguishes_no_server() {
        let runner = |argv: Vec<String>, _opts: ExecOptions| -> BoxFuture<'static, ExecResult> {
            Box::pin(async move {
                if argv.iter().any(|word| word == "list-sessions") {
                    ExecResult::fail(1, "no server running on /tmp/tmux.sock")
                } else {
                    ExecResult::default()
                }
            })
        };
        assert_eq!(
            list_task_panes(&runner, &["tmux".into()]).await,
            TaskPaneReading::NoServer
        );
    }
}
