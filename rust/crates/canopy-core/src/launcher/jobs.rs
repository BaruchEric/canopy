//! The launcher's local build jobs.
//!
//! This is the process-owning half of the TypeScript launcher: a local
//! checkout or a fetched pull request can be built in the background, its
//! output is retained as a bounded tail and sent to the server as job frames,
//! and a caller can stop or dismiss it without racing the task which owns the
//! process.

use super::{LaunchRepo, LauncherError};
use crate::exec::{AbortController, GitTimeout, KILL_GRACE, git, git_with, signal_group};
use crate::launch::{BuildRef, build_key};
use crate::pathx::join;
use serde_json::{Value, json};
use std::future::Future;
use std::os::unix::process::ExitStatusExt;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::Notify;

const JOB_TAIL: usize = 400;
const PROGRESS_STEP: u64 = 8 * 1024 * 1024;

fn lock<'a, T>(mutex: &'a Mutex<T>) -> MutexGuard<'a, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Clone, Debug)]
struct OwnedRepo {
    path: String,
}

impl<'a> From<&LaunchRepo<'a>> for OwnedRepo {
    fn from(repo: &LaunchRepo<'a>) -> Self {
        Self {
            path: repo.path.into(),
        }
    }
}

struct LiveJob {
    id: String,
    job: Mutex<Value>,
    cancel: AbortController,
    pid: Mutex<Option<u32>>,
    scheduled: AtomicBool,
    progress_announced: AtomicU64,
    dismissed: AtomicBool,
}

type Schedule = Arc<dyn Fn(Arc<LiveJob>) + Send + Sync>;

impl LiveJob {
    fn snapshot(&self) -> Value {
        lock(&self.job).clone()
    }

    fn status(&self) -> String {
        lock(&self.job)["status"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    fn is_working(&self) -> bool {
        self.status() == "working"
    }

    fn is_dismissed(&self) -> bool {
        self.dismissed.load(Ordering::Acquire)
    }

    fn set_pid(&self, pid: Option<u32>) {
        *lock(&self.pid) = pid;
    }

    fn push_line(&self, line: &str) {
        if line.trim().is_empty() {
            return;
        }
        let mut job = lock(&self.job);
        push_line_locked(&mut job, line);
    }

    fn mark_dismissed(&self) {
        self.dismissed.store(true, Ordering::Release);
    }
}

fn push_line_locked(job: &mut Value, line: &str) {
    if line.trim().is_empty() {
        return;
    }
    let Some(lines) = job["lines"].as_array_mut() else {
        return;
    };
    lines.push(Value::String(line.trim_end_matches('\r').to_string()));
    if lines.len() > JOB_TAIL {
        let drop = lines.len() - JOB_TAIL;
        lines.drain(..drop);
    }
}

fn mark_end_locked(job: &mut Value) {
    if job.get("endedAt").is_none() {
        job["endedAt"] = json!(crate::types::now_ms());
    }
}

/// Controls an install job supplied by the release installer. The same
/// cancellation signal and bounded output state are used by checkout builds.
#[derive(Clone)]
pub struct JobControl {
    live: Arc<LiveJob>,
    schedule: Schedule,
}

impl JobControl {
    pub fn id(&self) -> String {
        self.live.id.clone()
    }

    pub fn signal(&self) -> crate::exec::AbortSignal {
        self.live.cancel.signal()
    }

    pub fn say(&self, text: &str) {
        for line in text.lines() {
            self.live.push_line(line);
        }
        (self.schedule)(Arc::clone(&self.live));
    }

    pub fn progress(&self, done: u64, total: u64) {
        lock(&self.live.job)["progress"] = json!({ "done": done, "total": total });
        // The TypeScript launcher keeps the live byte count on every chunk,
        // but broadcasts progress only after another 8 MiB.  The final
        // `downloaded` line schedules the last snapshot when the remainder
        // is smaller than that step.
        let mut last = self.live.progress_announced.load(Ordering::Acquire);
        loop {
            if done.saturating_sub(last) <= PROGRESS_STEP {
                break;
            }
            match self.live.progress_announced.compare_exchange(
                last,
                done,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    (self.schedule)(Arc::clone(&self.live));
                    break;
                }
                Err(observed) => last = observed,
            }
        }
    }
}

/// Background local and PR build jobs shared by the server and CLI.
pub struct LauncherJobs {
    jobs: Mutex<Vec<Arc<LiveJob>>>,
    emit: Arc<dyn Fn(Value) + Send + Sync>,
    active: AtomicUsize,
    idle_notify: Notify,
}

impl LauncherJobs {
    /// Create a reusable job engine. The callback receives complete server
    /// frames: job updates and job-gone notifications.
    pub fn new(emit: impl Fn(Value) + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            jobs: Mutex::new(Vec::new()),
            emit: Arc::new(emit),
            active: AtomicUsize::new(0),
            idle_notify: Notify::new(),
        })
    }

    /// A snapshot of all jobs, preserving opening order.
    pub fn list(&self) -> Vec<Value> {
        lock(&self.jobs).iter().map(|job| job.snapshot()).collect()
    }

    /// Refuse another operation for the same repo/build while its job works.
    pub fn refuse_busy(&self, repo_id: &str, key: &str) -> Result<(), LauncherError> {
        let title = lock(&self.jobs).iter().find_map(|live| {
            let job = live.snapshot();
            (live.is_working()
                && job["repoId"].as_str() == Some(repo_id)
                && job["build"].as_str() == Some(key))
            .then(|| job["title"].as_str().unwrap_or("build").to_owned())
        });
        if let Some(title) = title {
            return Err(LauncherError::new(409, format!("{title} is already going")));
        }
        Ok(())
    }

    /// Start a local checkout or PR build and return its initial job payload.
    /// The command runs in a detached task; output and terminal status arrive
    /// through the emitter as job frames.
    pub async fn build(
        self: &Arc<Self>,
        config_dir: &str,
        repo: &LaunchRepo<'_>,
        reference: &BuildRef,
        settings: &Value,
    ) -> Result<Value, LauncherError> {
        if let Some(host) = repo.host {
            return Err(LauncherError::new(
                400,
                format!(
                    "builds run on this machine only; {} is on {}",
                    repo.name, host
                ),
            ));
        }
        if matches!(reference, BuildRef::Release { .. }) {
            return Err(LauncherError::new(400, "a release is installed, not built"));
        }
        let key = build_key(reference);
        self.refuse_busy(repo.id, &key)?;
        let build_line = settings
            .get("build")
            .and_then(Value::as_str)
            .filter(|line| !line.is_empty())
            .map(str::to_owned);
        if matches!(reference, BuildRef::Local) && build_line.is_none() {
            return Err(LauncherError::new(
                400,
                "set a build line in the launch settings first",
            ));
        }

        let remote = if let BuildRef::Pr { .. } = reference {
            Some(
                super::github_remote(repo.path)
                    .await
                    .ok_or_else(|| {
                        LauncherError::new(
                            400,
                            format!(
                                "{} has no GitHub remote to fetch a pull request from",
                                repo.name
                            ),
                        )
                    })?
                    .remote,
            )
        } else {
            None
        };
        let base = super::repo_dir(config_dir, repo.path).await;
        let title = match reference {
            BuildRef::Pr { number } => format!("build PR #{}", crate::js::number_string(*number)),
            BuildRef::Local => "build this checkout".into(),
            BuildRef::Release { .. } => unreachable!("release refs are refused above"),
        };
        let live = self.open(repo.id, "build", &key, &title);
        match (&reference, remote.as_deref(), build_line.as_deref()) {
            (BuildRef::Pr { number }, Some(remote), _) => self.say(
                &live,
                &format!(
                    "$ git fetch {remote} pull/{}/head",
                    crate::js::number_string(*number)
                ),
            ),
            (BuildRef::Local, _, Some(line)) => self.say(&live, &format!("$ {line}")),
            _ => {}
        }
        let initial = live.snapshot();
        let this = Arc::clone(self);
        let owned = OwnedRepo::from(repo);
        let reference = reference.clone();
        let base = base.clone();
        self.active.fetch_add(1, Ordering::AcqRel);
        tokio::spawn(async move {
            this.run_build(live, owned, base, reference, remote, build_line)
                .await;
        });
        Ok(initial)
    }

    /// Start an installer-owned job under the same cancellation, output and
    /// lifecycle machinery as a build.
    pub async fn start_install<F, Fut>(
        self: &Arc<Self>,
        repo_id: &str,
        key: &str,
        title: &str,
        work: F,
    ) -> Result<Value, LauncherError>
    where
        F: FnOnce(JobControl) -> Fut + Send + 'static,
        Fut: Future<Output = Result<(), String>> + Send + 'static,
    {
        self.refuse_busy(repo_id, key)?;
        let live = self.open(repo_id, "install", key, title);
        let initial = live.snapshot();
        let control = JobControl {
            live: Arc::clone(&live),
            schedule: {
                let this = Arc::clone(self);
                Arc::new(move |live| this.schedule(live))
            },
        };
        let this = Arc::clone(self);
        self.active.fetch_add(1, Ordering::AcqRel);
        tokio::spawn(async move {
            let result = work(control).await;
            this.finish(live, result);
        });
        Ok(initial)
    }

    /// Stop a running job. The status changes synchronously; the task then
    /// drains the process and emits its final snapshot without changing it
    /// back to failed.
    pub fn stop(&self, id: &str) -> Result<Value, LauncherError> {
        let live = lock(&self.jobs)
            .iter()
            .find(|job| job.id == id)
            .cloned()
            .ok_or_else(|| LauncherError::new(404, "no such job"))?;
        let snapshot = {
            let mut job = lock(&live.job);
            if job["status"] != "working" {
                return Ok(job.clone());
            }
            job["status"] = Value::String("stopped".into());
            mark_end_locked(&mut job);
            job.clone()
        };
        if !live.is_dismissed() {
            live.cancel.abort();
            if let Some(pid) = *lock(&live.pid) {
                signal_group(Some(pid), rustix::process::Signal::TERM);
            }
            self.emit_snapshot(&live, snapshot);
        }
        Ok(live.snapshot())
    }

    /// Remove a completed/stopped job, or stop it first when still running.
    pub fn dismiss(&self, id: &str) {
        let live = lock(&self.jobs).iter().find(|job| job.id == id).cloned();
        let Some(live) = live else { return };
        if live.is_working() {
            let _ = self.stop(id);
        }
        live.mark_dismissed();
        lock(&self.jobs).retain(|job| job.id != id);
        (self.emit)(json!({ "type": "job-gone", "id": id }));
    }

    /// Stop every running job. Process groups are signalled immediately and
    /// their async tasks finish in the background.
    pub fn shutdown(&self) {
        let ids: Vec<String> = lock(&self.jobs)
            .iter()
            .filter(|job| job.is_working())
            .map(|job| job.id.clone())
            .collect();
        for id in ids {
            let _ = self.stop(&id);
        }
    }

    /// Wait for all started work futures, including an install rollback that
    /// is still unwinding after its job was stopped.
    pub async fn idle(&self) {
        while self.active.load(Ordering::Acquire) != 0 {
            let notified = self.idle_notify.notified();
            if self.active.load(Ordering::Acquire) == 0 {
                return;
            }
            notified.await;
        }
    }

    fn open(&self, repo_id: &str, kind: &str, key: &str, title: &str) -> Arc<LiveJob> {
        let mut jobs = lock(&self.jobs);
        let id = loop {
            let candidate = format!("{:08x}", rand::random::<u32>());
            if !jobs.iter().any(|live| live.id == candidate) {
                break candidate;
            }
        };
        let live = Arc::new(LiveJob {
            id: id.clone(),
            job: Mutex::new(json!({
                "id": id,
                "repoId": repo_id,
                "kind": kind,
                "build": key,
                "title": title,
                "status": "working",
                "startedAt": crate::types::now_ms(),
                "lines": [],
            })),
            cancel: AbortController::new(),
            pid: Mutex::new(None),
            scheduled: AtomicBool::new(false),
            progress_announced: AtomicU64::new(0),
            dismissed: AtomicBool::new(false),
        });
        jobs.push(Arc::clone(&live));
        drop(jobs);
        self.emit_job(&live);
        live
    }

    fn emit_job(&self, live: &LiveJob) {
        self.emit_snapshot(live, live.snapshot());
    }

    fn emit_snapshot(&self, live: &LiveJob, job: Value) {
        if !live.is_dismissed() {
            (self.emit)(json!({ "type": "job", "job": job }));
        }
    }

    fn finish(&self, live: Arc<LiveJob>, result: Result<(), String>) {
        let (job, done) = {
            let mut job = lock(&live.job);
            if job["status"] == "working" {
                match result {
                    Ok(()) => job["status"] = Value::String("done".into()),
                    Err(error) => {
                        job["status"] = Value::String("failed".into());
                        job["error"] = Value::String(error.clone());
                        push_line_locked(&mut job, &format!("✗ {error}"));
                    }
                }
            }
            mark_end_locked(&mut job);
            let done = job["status"] == "done";
            (job.clone(), done)
        };
        self.emit_snapshot(&live, job.clone());
        if done && !live.is_dismissed() {
            let what = if job["kind"] == "install" {
                "installed"
            } else {
                "built"
            };
            (self.emit)(json!({
                "type": "builds",
                "repoId": job["repoId"].clone(),
                "what": what,
                "build": job["build"].clone(),
            }));
        }
        self.active.fetch_sub(1, Ordering::AcqRel);
        self.idle_notify.notify_one();
    }

    fn say(&self, live: &Arc<LiveJob>, text: &str) {
        for line in text.lines() {
            live.push_line(line);
        }
        self.schedule(Arc::clone(live));
    }

    fn schedule(&self, live: Arc<LiveJob>) {
        schedule_emit(live, Arc::clone(&self.emit));
    }

    async fn run_build(
        self: Arc<Self>,
        live: Arc<LiveJob>,
        repo: OwnedRepo,
        base: String,
        reference: BuildRef,
        remote: Option<String>,
        build_line: Option<String>,
    ) {
        let result = self
            .perform_build(
                &live,
                &repo,
                &base,
                &reference,
                remote.as_deref(),
                build_line.as_deref(),
            )
            .await;
        self.finish(live, result);
    }

    async fn perform_build(
        &self,
        live: &Arc<LiveJob>,
        repo: &OwnedRepo,
        base: &str,
        reference: &BuildRef,
        remote: Option<&str>,
        build_line: Option<&str>,
    ) -> Result<(), String> {
        let mut dir = repo.path.clone();
        let mut head = None;
        if let BuildRef::Pr { number } = reference {
            let remote = remote.ok_or_else(|| "missing GitHub remote".to_string())?;
            let number = crate::js::number_string(*number);
            let args = vec![
                "fetch".to_string(),
                remote.to_string(),
                format!("pull/{number}/head"),
            ];
            let fetched = git_with(&repo.path, &args, GitTimeout::from(120_000), &[]).await;
            let output = format!("{}{}", fetched.stderr, fetched.stdout);
            self.say(live, output.trim());
            if fetched.code != 0 {
                return Err(format!("fetch failed ({})", fetched.code));
            }
            let resolved = git(&repo.path, &["rev-parse", "FETCH_HEAD"]).await;
            if resolved.code != 0 {
                return Err("could not resolve FETCH_HEAD".into());
            }
            let resolved = resolved.stdout.trim().to_string();
            if resolved.is_empty() {
                return Err("could not resolve FETCH_HEAD".into());
            }
            head = Some(resolved.clone());
            dir = join(&join(base, "pr"), &number);
            for line in crate::worktree::detached_tree(&repo.path, &dir, &resolved, None).await? {
                self.say(live, &line);
            }
        }

        if let Some(line) = build_line.filter(|line| !line.is_empty()) {
            if matches!(reference, BuildRef::Pr { .. }) {
                self.say(live, &format!("$ {line}"));
            }
            let code = self.run_shell(live, line, &dir).await?;
            if code != 0 {
                return Err(format!("build exited {code}"));
            }
        } else {
            self.say(live, "no build line set; the checkout is ready as fetched");
        }
        super::save_build(base, &build_key(reference), head.as_deref()).await
    }

    async fn run_shell(&self, live: &Arc<LiveJob>, line: &str, cwd: &str) -> Result<i32, String> {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| {
            if cfg!(windows) {
                "cmd.exe".into()
            } else {
                "/bin/sh".into()
            }
        });
        let mut command = Command::new(shell);
        if cfg!(windows) {
            command.args(["/C", line]);
        } else {
            command.args(["-l", "-c", line]);
        }
        command
            .current_dir(cwd)
            .env_clear()
            .envs(crate::exec::live_env())
            .env(
                "CANOPY_BUILD",
                live.snapshot()["build"].as_str().unwrap_or_default(),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        crate::exec::new_session(&mut command);
        let mut child = command.spawn().map_err(|error| error.to_string())?;
        let pid = child.id();
        live.set_pid(pid);
        let schedule: Schedule = {
            let emit = Arc::clone(&self.emit);
            Arc::new(move |live| schedule_emit(live, Arc::clone(&emit)))
        };
        let out_task = child
            .stdout
            .take()
            .map(|stream| spawn_reader(Arc::clone(live), Arc::clone(&schedule), stream));
        let err_task = child
            .stderr
            .take()
            .map(|stream| spawn_reader(Arc::clone(live), Arc::clone(&schedule), stream));
        let signal = live.cancel.signal();
        let status = tokio::select! {
            result = child.wait() => result.map_err(|error| error.to_string())?,
            _ = signal.wait() => {
                signal_group(pid, rustix::process::Signal::TERM);
                match tokio::time::timeout(KILL_GRACE, child.wait()).await {
                    Ok(result) => result.map_err(|error| error.to_string())?,
                    Err(_) => {
                        signal_group(pid, rustix::process::Signal::KILL);
                        child.wait().await.map_err(|error| error.to_string())?
                    }
                }
            }
        };
        live.set_pid(None);
        if let Some(task) = out_task {
            let _ = task.await;
        }
        if let Some(task) = err_task {
            let _ = task.await;
        }
        Ok(status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)))
    }
}

fn schedule_emit(live: Arc<LiveJob>, emit: Arc<dyn Fn(Value) + Send + Sync>) {
    if live.is_dismissed() {
        return;
    }
    if live.scheduled.swap(true, Ordering::AcqRel) {
        return;
    }
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        live.scheduled.store(false, Ordering::Release);
        if live.is_working() && !live.is_dismissed() {
            emit(json!({ "type": "job", "job": live.snapshot() }));
        }
    });
}

fn spawn_reader(
    live: Arc<LiveJob>,
    schedule: Schedule,
    stream: impl tokio::io::AsyncRead + Unpin + Send + 'static,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut lines = BufReader::new(stream).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            live.push_line(&line);
            schedule(Arc::clone(&live));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::process::Command as StdCommand;
    use tempfile::TempDir;

    fn repo<'a>(path: &'a Path) -> LaunchRepo<'a> {
        LaunchRepo {
            id: "thing",
            name: "thing",
            path: path.to_str().unwrap(),
            host: None,
        }
    }

    fn events() -> (Arc<Mutex<Vec<Value>>>, Arc<LauncherJobs>) {
        let frames = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&frames);
        (
            Arc::clone(&frames),
            LauncherJobs::new(move |frame| lock(&sink).push(frame)),
        )
    }

    async fn wait_done(jobs: &LauncherJobs, id: &str) -> Value {
        for _ in 0..200 {
            if let Some(job) = jobs
                .list()
                .into_iter()
                .find(|job| job["id"].as_str() == Some(id))
                && job["status"].as_str() != Some("working")
            {
                return job;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("job {id} did not settle: {:?}", jobs.list());
    }

    fn git(path: &Path, args: &[&str]) {
        let result = StdCommand::new("git")
            .args(args)
            .current_dir(path)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "git {:?}: {}",
            args,
            String::from_utf8_lossy(&result.stderr)
        );
    }

    fn make_repo(base: &TempDir) -> std::path::PathBuf {
        let path = base.path().join("repo");
        std::fs::create_dir_all(&path).unwrap();
        git(&path, &["init", "-q"]);
        git(&path, &["config", "user.email", "test@example.com"]);
        git(&path, &["config", "user.name", "Test"]);
        std::fs::write(path.join("README"), "one\n").unwrap();
        git(&path, &["add", "README"]);
        git(&path, &["commit", "-qm", "one"]);
        path
    }

    #[tokio::test]
    async fn builds_a_local_checkout_streams_output_and_saves_state() {
        let base = TempDir::new().unwrap();
        let path = make_repo(&base);
        let (frames, jobs) = events();
        let settings = json!({ "build": "printf 'building\\n'; printf made > built.txt" });
        let started = jobs
            .build(
                base.path().join("config").to_str().unwrap(),
                &repo(&path),
                &BuildRef::Local,
                &settings,
            )
            .await
            .unwrap();
        assert_eq!(started["kind"], "build");
        assert_eq!(started["status"], "working");
        let done = wait_done(&jobs, started["id"].as_str().unwrap()).await;
        assert_eq!(done["status"], "done");
        assert!(
            done["lines"]
                .as_array()
                .unwrap()
                .iter()
                .any(|line| line == "building")
        );
        assert_eq!(
            std::fs::read_to_string(path.join("built.txt")).unwrap(),
            "made"
        );
        assert!(
            frames
                .lock()
                .unwrap()
                .iter()
                .any(|frame| frame["type"] == "job" && frame["job"]["status"] == "done")
        );
        assert!(base.path().join("config/builds/_local").exists());
    }

    #[tokio::test]
    async fn failed_build_keeps_stderr_and_exit_reason() {
        let base = TempDir::new().unwrap();
        let path = make_repo(&base);
        let (_, jobs) = events();
        let started = jobs
            .build(
                base.path().to_str().unwrap(),
                &repo(&path),
                &BuildRef::Local,
                &json!({ "build": "printf nope >&2; exit 3" }),
            )
            .await
            .unwrap();
        let done = wait_done(&jobs, started["id"].as_str().unwrap()).await;
        assert_eq!(done["status"], "failed");
        assert_eq!(done["error"], "build exited 3");
        assert!(
            done["lines"]
                .as_array()
                .unwrap()
                .iter()
                .any(|line| line == "nope")
        );
    }

    #[tokio::test]
    async fn refuses_missing_build_release_remote_and_busy_jobs() {
        let base = TempDir::new().unwrap();
        let path = make_repo(&base);
        let (_, jobs) = events();
        let local = repo(&path);
        let error = jobs
            .build(
                base.path().to_str().unwrap(),
                &local,
                &BuildRef::Local,
                &json!({}),
            )
            .await
            .unwrap_err();
        assert_eq!(error.status, 400);
        assert!(error.message.contains("build line"));
        let error = jobs
            .build(
                base.path().to_str().unwrap(),
                &local,
                &BuildRef::Release { tag: "v1".into() },
                &json!({}),
            )
            .await
            .unwrap_err();
        assert!(error.message.contains("installed"));
        let error = jobs
            .build(
                base.path().to_str().unwrap(),
                &LaunchRepo {
                    host: Some("box"),
                    ..local
                },
                &BuildRef::Local,
                &json!({ "build": "true" }),
            )
            .await
            .unwrap_err();
        assert!(error.message.contains("this machine only"));
        let started = jobs
            .build(
                base.path().to_str().unwrap(),
                &local,
                &BuildRef::Local,
                &json!({ "build": "sleep 30" }),
            )
            .await
            .unwrap();
        let error = jobs
            .build(
                base.path().to_str().unwrap(),
                &local,
                &BuildRef::Local,
                &json!({ "build": "true" }),
            )
            .await
            .unwrap_err();
        assert_eq!(error.status, 409);
        let _ = jobs.stop(started["id"].as_str().unwrap());
        let _ = wait_done(&jobs, started["id"].as_str().unwrap()).await;
    }

    #[tokio::test]
    async fn stopping_and_dismissing_a_job_kills_the_build() {
        let base = TempDir::new().unwrap();
        let path = make_repo(&base);
        let (_, jobs) = events();
        let started = jobs
            .build(
                base.path().to_str().unwrap(),
                &repo(&path),
                &BuildRef::Local,
                &json!({ "build": "sleep 30" }),
            )
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        let stopped = jobs.stop(started["id"].as_str().unwrap()).unwrap();
        assert_eq!(stopped["status"], "stopped");
        assert_eq!(
            wait_done(&jobs, started["id"].as_str().unwrap()).await["status"],
            "stopped"
        );
        assert_eq!(jobs.list().len(), 1);
        jobs.dismiss(started["id"].as_str().unwrap());
        assert!(jobs.list().is_empty());
    }

    #[tokio::test]
    async fn install_control_streams_progress_and_idle_waits_for_rollback() {
        let (_, jobs) = events();
        let rolled_back = Arc::new(AtomicBool::new(false));
        let rolled_back_in_work = Arc::clone(&rolled_back);
        let started = jobs
            .start_install(
                "thing",
                "release:v1",
                "install v1",
                move |control| async move {
                    control.say("downloading asset");
                    control.progress(3, 9);
                    control.signal().wait().await;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    rolled_back_in_work.store(true, Ordering::Release);
                    Err("stopped".into())
                },
            )
            .await
            .unwrap();
        assert_eq!(started["kind"], "install");
        let _ = jobs.stop(started["id"].as_str().unwrap());
        jobs.idle().await;
        assert!(rolled_back.load(Ordering::Acquire));
        assert_eq!(jobs.list()[0]["status"], "stopped");
    }

    #[tokio::test]
    async fn builds_a_pull_request_in_a_detached_worktree() {
        let base = TempDir::new().unwrap();
        let path = make_repo(&base);
        let bare = base.path().join("remote.git");
        git(base.path(), &["init", "--bare", bare.to_str().unwrap()]);
        git(
            &path,
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/someone/thing.git",
            ],
        );
        git(
            &path,
            &[
                "-c",
                "protocol.allow=never",
                "-c",
                "protocol.file.allow=always",
                "push",
                "-q",
                bare.to_str().unwrap(),
                "HEAD:refs/heads/fixture",
            ],
        );
        git(&path, &["config", "protocol.allow", "never"]);
        git(&path, &["config", "protocol.file.allow", "always"]);
        let head = String::from_utf8(
            StdCommand::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(&path)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_owned();
        git(
            base.path(),
            &[
                "--git-dir",
                bare.to_str().unwrap(),
                "update-ref",
                "refs/pull/1/head",
                &head,
            ],
        );
        git(
            &path,
            &[
                "config",
                &format!("url.{}.insteadOf", bare.display()),
                "https://github.com/someone/thing.git",
            ],
        );
        let origin = StdCommand::new("git")
            .args(["remote", "get-url", "origin"])
            .current_dir(&path)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&origin.stdout).trim(),
            bare.to_str().unwrap()
        );
        let (frames, jobs) = events();
        let settings = json!({
            "build": format!("echo pr; test \"$(git rev-parse HEAD)\" = {head}")
        });
        let started = jobs
            .build(
                base.path().join("config").to_str().unwrap(),
                &repo(&path),
                &BuildRef::Pr { number: 1.0 },
                &settings,
            )
            .await
            .unwrap();
        let done = wait_done(&jobs, started["id"].as_str().unwrap()).await;
        assert_eq!(done["status"], "done", "{done}");
        assert!(
            done["lines"]
                .as_array()
                .unwrap()
                .iter()
                .any(|line| line == "pr")
        );
        let tree = base.path().join("config/builds/someone/thing/pr/1");
        assert!(tree.join(".git").exists());
        assert!(
            frames
                .lock()
                .unwrap()
                .iter()
                .any(|frame| frame["job"]["build"] == "pr:1")
        );
    }
}
