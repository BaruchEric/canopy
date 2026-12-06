//! Task definition edits from the repository sheet.
use super::{OwnRepoFn, TaskHub, task_json, viewers};
use crate::{app::AppState, gate::GateCaller, routes::repo_of};
use axum::{
    body::Bytes,
    extract::{Extension, State},
    http::{Method, StatusCode, Uri},
    response::Response,
};
use canopy_core::{
    jsjson::stringify_pretty,
    store::set_task_at,
    taskrun::read_task_files,
    tasks::{
        detect_tasks, merge_tasks, normalize_task_patch, override_of, parse_task_file, task_name,
    },
    types::Repo,
};
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags};
use rustix::io::Errno;
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Read, Write},
    sync::Arc,
};

type EditError = (StatusCode, String);
fn internal(error: impl ToString) -> EditError {
    (StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}
fn linked(path: &str) -> EditError {
    (
        StatusCode::CONFLICT,
        format!("{path} is a symbolic link; canopy will not write through it"),
    )
}

fn patch(body: &Value, name: &str) -> Result<Option<Value>, EditError> {
    let Some(raw) = body.get("def").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let mut obj = raw
        .as_object()
        .cloned()
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "def is an object or null".into()))?;
    obj.insert("name".into(), Value::from(name));
    normalize_task_patch(&Value::Object(obj))
        .map(Some)
        .map_err(|error| (StatusCode::BAD_REQUEST, error))
}

// Both lookups are relative to pinned directory descriptors. Saving replaces
// the directory entry atomically, including when the old file is hard-linked.
fn save_repo(path: &str, name: &str, patch: Option<Value>) -> Result<(), EditError> {
    const FILE: &str = "tasks.json";
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY;
    let root = fs::open(path, flags, Mode::empty()).map_err(internal)?;
    match fs::mkdirat(&root, ".canopy", Mode::from_raw_mode(0o777)) {
        Ok(()) | Err(Errno::EXIST) => (),
        Err(error) => return Err(internal(error)),
    }
    let dir =
        fs::openat(&root, ".canopy", flags | OFlags::NOFOLLOW, Mode::empty()).map_err(|e| {
            if fs::statat(&root, ".canopy", AtFlags::SYMLINK_NOFOLLOW)
                .is_ok_and(|s| FileType::from_raw_mode(s.st_mode).is_symlink())
            {
                linked(".canopy")
            } else {
                internal(e)
            }
        })?;
    let mut list = vec![];
    let mut mode = None;
    match fs::statat(&dir, FILE, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => {
            let kind = FileType::from_raw_mode(stat.st_mode);
            if kind.is_symlink() {
                return Err(linked(".canopy/tasks.json"));
            }
            if !kind.is_file() {
                return Err((
                    StatusCode::CONFLICT,
                    ".canopy/tasks.json is not a file".into(),
                ));
            }
            let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
            let fd = fs::openat(&dir, FILE, flags, Mode::empty()).map_err(internal)?;
            let mut old = File::from(fd);
            if !old.metadata().map_err(internal)?.is_file() {
                return Err((
                    StatusCode::CONFLICT,
                    ".canopy/tasks.json is not a file".into(),
                ));
            }
            let mut bytes = Vec::new();
            old.read_to_end(&mut bytes).map_err(internal)?;
            let (parsed, errors) = parse_task_file(&String::from_utf8_lossy(&bytes));
            if let Some(error) = errors.first() {
                return Err((
                    StatusCode::CONFLICT,
                    format!("fix .canopy/tasks.json first: {error}"),
                ));
            }
            list = parsed;
            mode = Some(Mode::from_raw_mode(stat.st_mode & 0o777));
        }
        Err(Errno::NOENT) => (),
        Err(e) => return Err(internal(e)),
    }
    let was = list
        .iter()
        .position(|entry| entry["name"] == name)
        .map(|i| list.remove(i));
    if let Some(Value::Object(mut obj)) = patch {
        if obj.get("cwd").and_then(Value::as_str) == Some(".") {
            obj.shift_remove("cwd");
        }
        if !obj.contains_key("env")
            && let Some(env) = was.and_then(|e| e.get("env").cloned())
        {
            obj.insert("env".into(), env);
        }
        list.push(Value::Object(obj));
    }
    let temp = format!(".tasks-{:032x}.tmp", rand::random::<u128>());
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
    let fd = fs::openat(
        &dir,
        temp.as_str(),
        flags,
        mode.unwrap_or(Mode::from_raw_mode(0o666)),
    )
    .map_err(internal)?;
    let mut output = File::from(fd);
    let result = (|| {
        if let Some(mode) = mode {
            fs::fchmod(&output, mode).map_err(internal)?;
        }
        writeln!(output, "{}", stringify_pretty(&Value::Array(list))).map_err(internal)?;
        fs::renameat(&dir, temp.as_str(), &dir, FILE).map_err(internal)
    })();
    if result.is_err() {
        let _ = fs::unlinkat(&dir, temp.as_str(), AtFlags::empty());
    }
    result
}

async fn save_override(
    config: String,
    repo: &Repo,
    own: &OwnRepoFn,
    name: String,
    patch: Option<Value>,
) -> Result<(), EditError> {
    let value = if let Some(patch) = patch {
        let files = read_task_files(&repo.path).await;
        let (patches, _) = files
            .repo_file
            .as_deref()
            .map(parse_task_file)
            .unwrap_or_default();
        let below = merge_tasks(
            &detect_tasks(&files),
            &patches,
            &[],
            own(repo.clone()).await,
        );
        Some(override_of(
            &patch,
            below.tasks.iter().find(|t| t["name"] == name),
        ))
    } else {
        None
    };
    let path = repo.path.clone();
    tokio::task::spawn_blocking(move || set_task_at(&config, &path, &name, value))
        .await
        .map_err(internal)?
        .map_err(internal)
}

impl TaskHub {
    pub(crate) fn tell(&mut self, s: &AppState, repo: &Repo, result: &super::TasksResult) {
        let frame = json!({"type":"tasks","repoId":repo.id,"tasks":result.tasks,
            "trees":result.trees.as_deref().unwrap_or_default()});
        if self.told.get(&repo.id) != Some(&frame) {
            let _ = s
                .events
                .send(canopy_core::jsjson::stringify_compact(&frame));
            self.told.insert(repo.id.clone(), frame);
        }
    }
}

pub(super) async fn route(
    State(s): State<Arc<AppState>>,
    method: Method,
    uri: Uri,
    caller: Option<Extension<GateCaller>>,
    body: Bytes,
) -> Response {
    let error = |status, message: &str| task_json(status, json!({"error":message}));
    if !s.gates.tmux {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "tasks need tmux on this backend",
        );
    }
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(repo) => repo,
        Err(e) if e.status() == StatusCode::NOT_FOUND => {
            return error(StatusCode::NOT_FOUND, "unknown repo");
        }
        Err(e) => return *e,
    };
    if repo.forge.is_some() {
        return error(
            StatusCode::BAD_REQUEST,
            &format!("{} is on the forge; there is nothing to run", repo.name),
        );
    }
    if method != Method::POST {
        return error(StatusCode::NOT_FOUND, "not found");
    }
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let Some(name) = body["name"].as_str().filter(|n| task_name(n)) else {
        return error(StatusCode::BAD_REQUEST, "name the task");
    };
    let target = body["target"].as_str();
    if !matches!(target, Some("canopy" | "repo")) {
        return error(StatusCode::BAD_REQUEST, "target is canopy or repo");
    }
    let patch = match patch(&body, name) {
        Ok(value) => value,
        Err((status, message)) => return error(status, &message),
    };
    let own = s.repo_owner();
    let mut hub = s.tasks.lock().await;
    let saved = if target == Some("canopy") {
        save_override(s.config_dir.clone(), &repo, &own, name.to_owned(), patch).await
    } else if repo.host.is_some() {
        Err((
            StatusCode::BAD_REQUEST,
            "the repo file can only be written for a repo on this machine".into(),
        ))
    } else {
        let path = repo.path.clone();
        let name = name.to_string();
        tokio::task::spawn_blocking(move || save_repo(&path, &name, patch))
            .await
            .map_err(internal)
            .and_then(|r| r)
    };
    if let Err((status, message)) = saved {
        return error(status, &message);
    }
    hub.start().await;
    hub.set_viewers(viewers(&s));
    let result = hub.tasks_of(&repo, true, &own).await;
    hub.tell(&s, &repo, &result);
    task_json(StatusCode::OK, json!(result))
}
