//! Processes started from recorded builds, tracked until their exit.
use super::{LaunchRepo, LauncherError, builds, read_state, repo_dir, state};
use crate::{
    desk::Here,
    exec::{ExecOptions, exec},
    launch::{BuildRef, parse_build_key},
    openers::user_shell,
    pathx::join,
};
use rustix::process::{Pid, Signal};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::process::Command;

type Key = (String, String);
struct Running {
    pid: Pid,
    app: Option<String>,
    stopping: std::sync::atomic::AtomicBool,
}

pub(super) struct Processes {
    running: Mutex<HashMap<Key, Arc<Running>>>,
    emit: Arc<dyn Fn(Value) + Send + Sync>,
    stopping: Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

fn system_error(e: impl ToString) -> LauncherError {
    LauncherError::new(500, e.to_string())
}

impl Processes {
    pub(super) fn new(emit: Arc<dyn Fn(Value) + Send + Sync>) -> Arc<Self> {
        Arc::new(Self {
            running: Default::default(),
            emit,
            stopping: Default::default(),
        })
    }

    pub(super) fn running(&self, path: &str, key: &str) -> bool {
        self.running
            .lock()
            .unwrap()
            .contains_key(&(path.into(), key.into()))
    }

    pub(super) async fn launch(
        self: &Arc<Self>,
        config: &str,
        repo: LaunchRepo<'_>,
        key: &str,
        settings: &Value,
    ) -> Result<Value, LauncherError> {
        let reference = parse_build_key(key)
            .ok_or_else(|| LauncherError::new(400, format!("not a build: {key}")))?;
        let mut row = builds(config, repo.path, repo.host.is_some(), settings, |k| {
            self.running(repo.path, k)
        })
        .await
        .into_iter()
        .find(|r| r["key"] == key)
        .ok_or_else(|| LauncherError::new(404, format!("{} has no build {key}", repo.name)))?;
        let label = row["label"].as_str().unwrap_or(key);
        if row["running"] == true {
            return Err(LauncherError::new(
                409,
                format!("{label} is already running"),
            ));
        }
        let dir = row["dir"].as_str().expect("build directory");
        let base = repo_dir(config, repo.path).await;
        let shell = user_shell(&Here);
        let shell_command = |line: &str| {
            let mut cmd = Command::new(&shell);
            cmd.args(["-l", "-c", line]);
            cmd
        };
        let mut app = None;
        let command = if matches!(reference, BuildRef::Release { .. }) {
            let record = &read_state(&base).await["builds"][key];
            let name = record["target"]["name"]
                .as_str()
                .or_else(|| record["asset"].as_str())
                .filter(|name| crate::launch::is_safe_asset_name(name))
                .ok_or_else(|| {
                    LauncherError::new(400, format!("nothing in {label} looks launchable"))
                })?;
            let file = join(dir, name);
            if let Some(template) = settings["launch"].as_str().filter(|s| !s.is_empty()) {
                Some(shell_command(&crate::launch::fill_launch(template, &file)))
            } else {
                match record["target"]["kind"].as_str() {
                    Some("bin") => Some(Command::new(file)),
                    Some("app") => {
                        let mut command = Command::new("open");
                        command.args(["-n", "-W", &file]);
                        app = Some(file);
                        Some(command)
                    }
                    _ => {
                        let result = exec(
                            &["open", &file],
                            &ExecOptions {
                                timeout_ms: Some(15_000),
                                ..Default::default()
                            },
                        )
                        .await;
                        if result.code != 0 {
                            let message = result.stderr.trim();
                            return Err(system_error(if message.is_empty() {
                                format!("could not open {name}")
                            } else {
                                message.into()
                            }));
                        }
                        None
                    }
                }
            }
        } else {
            let line = settings["run"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    LauncherError::new(400, "set a run line in the launch settings first")
                })?;
            Some(shell_command(line))
        };
        if let Some(mut command) = command {
            let logs = join(&base, "logs");
            tokio::fs::create_dir_all(&logs)
                .await
                .map_err(system_error)?;
            let filename: String = key
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            let log = tokio::fs::File::create(join(&logs, &format!("{filename}.log")))
                .await
                .map_err(system_error)?
                .into_std()
                .await;
            command.env_clear().envs(crate::exec::live_env());
            if app.is_none() {
                crate::exec::new_session(&mut command);
                command
                    .current_dir(dir)
                    .env("CANOPY_REPO", repo.path)
                    .env("CANOPY_BUILD", key);
            }
            let mut child = command
                .stdin(Stdio::null())
                .stdout(log.try_clone().map_err(system_error)?)
                .stderr(log)
                .spawn()
                .map_err(system_error)?;
            let live = Arc::new(Running {
                pid: Pid::from_raw(child.id().expect("new child") as i32).expect("child pid"),
                app,
                stopping: false.into(),
            });
            let id = (repo.path.to_string(), key.to_string());
            self.running
                .lock()
                .unwrap()
                .insert(id.clone(), live.clone());
            let this = self.clone();
            let repo_id = repo.id.to_owned();
            tokio::spawn(async move {
                let _ = child.wait().await;
                let mut running = this.running.lock().unwrap();
                if running.get(&id).is_some_and(|now| Arc::ptr_eq(now, &live)) {
                    running.remove(&id);
                    drop(running);
                    (this.emit)(
                        json!({"type":"builds","repoId":repo_id,"what":"exited","build":id.1}),
                    );
                }
            });
        }
        let event_key = key.to_owned();
        let at = crate::types::now_ms();
        if let Err(error) = state::update(&base, move |state| {
            let stat = &mut state["launches"][event_key];
            let count = stat["count"].as_u64().unwrap_or(0).saturating_add(1);
            *stat = json!({"count":count,"last":at});
        })
        .await
        {
            self.stop(repo.path, key);
            return Err(system_error(error));
        }
        (self.emit)(json!({"type":"builds","repoId":repo.id,"what":"launched","build":key}));
        let record = &read_state(&base).await["launches"][key];
        row["launches"] = record["count"].clone();
        row["lastLaunch"] = record["last"].clone();
        row["running"] = self.running(repo.path, key).into();
        Ok(row)
    }

    pub(super) fn stop(self: &Arc<Self>, path: &str, key: &str) -> bool {
        let entry = self
            .running
            .lock()
            .unwrap()
            .get(&(path.into(), key.into()))
            .cloned();
        if let Some(live) = entry {
            self.signal(live, false);
            true
        } else {
            false
        }
    }

    fn signal(self: &Arc<Self>, live: Arc<Running>, shutdown: bool) {
        if live
            .stopping
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            return;
        }
        let this = self.clone();
        let task = if let Some(app) = &live.app {
            let executable = regex::escape(&format!("{app}/Contents/MacOS/"));
            tokio::spawn(async move {
                let found = !shutdown
                    && exec(
                        &["pkill", "-f", &executable],
                        &ExecOptions {
                            timeout_ms: Some(5000),
                            ..Default::default()
                        },
                    )
                    .await
                    .code
                        == 0;
                if !found
                    && this
                        .running
                        .lock()
                        .unwrap()
                        .values()
                        .any(|r| Arc::ptr_eq(r, &live))
                {
                    let _ = rustix::process::kill_process(live.pid, Signal::TERM);
                }
            })
        } else {
            let _ = rustix::process::kill_process_group(live.pid, Signal::TERM);
            tokio::spawn(async move {
                let deadline = tokio::time::Instant::now() + crate::exec::KILL_GRACE;
                while tokio::time::Instant::now() < deadline {
                    tokio::time::sleep_until(
                        deadline.min(tokio::time::Instant::now() + Duration::from_millis(100)),
                    )
                    .await;
                    if rustix::process::test_kill_process_group(live.pid).is_err() {
                        return;
                    }
                }
                let reused = this
                    .running
                    .lock()
                    .unwrap()
                    .values()
                    .any(|r| r.pid == live.pid && !Arc::ptr_eq(r, &live));
                if !reused {
                    let _ = rustix::process::kill_process_group(live.pid, Signal::KILL);
                }
            })
        };
        let mut stopping = self.stopping.lock().unwrap();
        stopping.retain(|job| !job.is_finished());
        stopping.push(task);
    }

    pub(super) async fn shutdown(self: &Arc<Self>) {
        let children: Vec<_> = self.running.lock().unwrap().values().cloned().collect();
        for child in children {
            self.signal(child, true);
        }
        let pending = std::mem::take(&mut *self.stopping.lock().unwrap());
        for job in pending {
            let _ = job.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn launches_count_persist_and_the_server_can_stop_the_child_group() {
        let scratch = tempfile::tempdir().unwrap();
        let checkout = scratch.path().join("checkout");
        std::fs::create_dir(&checkout).unwrap();
        let config = scratch.path().join("config");
        let config = config.to_str().unwrap();
        let repo = LaunchRepo {
            path: checkout.to_str().unwrap(),
            id: "repo",
            name: "repo",
            host: None,
        };
        let (tx, mut events) = mpsc::unbounded_channel();
        let procs = Processes::new(Arc::new(move |ev| {
            let _ = tx.send(ev);
        }));
        // A background child must also leave when its launch is halted.
        let settings = json!({"run":"sleep 30 & echo $! > child.pid; wait"});
        let row = procs
            .launch(config, repo, "local", &settings)
            .await
            .unwrap();
        assert_eq!(row["running"], true);
        assert_eq!(row["launches"], 1);
        assert!(row["lastLaunch"].as_i64().unwrap() > 0);
        assert_eq!(events.recv().await.unwrap()["what"], "launched");
        assert_eq!(
            procs
                .launch(config, repo, "local", &settings)
                .await
                .unwrap_err()
                .status,
            409
        );
        let pid = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(word) = tokio::fs::read_to_string(checkout.join("child.pid")).await
                    && let Ok(pid) = word.trim().parse()
                {
                    break Pid::from_raw(pid).unwrap();
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert!(procs.stop(repo.path, "local"));
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), events.recv())
                .await
                .unwrap()
                .unwrap()["what"],
            "exited"
        );
        assert!(!procs.stop(repo.path, "local"));
        procs.shutdown().await;
        // A child being reaped can still have a PID, but cannot execute.
        let ps = exec(
            &["ps", "-p", &pid.as_raw_nonzero().to_string(), "-o", "stat="],
            &Default::default(),
        )
        .await;
        assert!(
            ps.code != 0 || ps.stdout.trim_start().starts_with('Z'),
            "{}",
            ps.stdout
        );
        let rows = builds(config, repo.path, false, &settings, |_| false).await;
        assert_eq!(rows[0]["launches"], 1);
        assert_eq!(rows[0]["running"], false);
    }

    #[tokio::test]
    async fn shutdown_reaps_background_children_even_if_the_shell_exits_first() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().to_str().unwrap();
        let repo = LaunchRepo {
            path,
            id: "repo",
            name: "repo",
            host: None,
        };
        let procs = Processes::new(Arc::new(|_| {}));
        let settings =
            json!({"run":"sh -c 'trap \"\" TERM; echo $$ > resistant.pid; exec sleep 30' & wait"});
        procs.launch(path, repo, "local", &settings).await.unwrap();
        let pid = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(word) =
                    tokio::fs::read_to_string(scratch.path().join("resistant.pid")).await
                    && let Ok(pid) = word.trim().parse::<i32>()
                {
                    break pid;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        procs.shutdown().await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ps = exec(
                    &["ps", "-p", &pid.to_string(), "-o", "stat="],
                    &Default::default(),
                )
                .await;
                if ps.code != 0 || ps.stdout.trim_start().starts_with('Z') {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("TERM-resistant child survived launcher shutdown");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn installed_app_is_watched_until_its_executable_is_stopped() {
        use std::os::unix::fs::PermissionsExt;
        const LSREGISTER: &str = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";
        struct Registration(std::path::PathBuf);
        impl Drop for Registration {
            fn drop(&mut self) {
                let _ = std::process::Command::new(LSREGISTER)
                    .arg("-u")
                    .arg(&self.0)
                    .output();
            }
        }

        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().to_str().unwrap();
        let repo = LaunchRepo {
            id: "repo",
            name: "repo",
            path,
            host: None,
        };
        let base = repo_dir(path, path).await;
        let app = std::path::Path::new(&base).join("release/v1/Fixture.app");
        let executable = app.join("Contents/MacOS/Fixture");
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
        std::fs::write(
            app.join("Contents/Info.plist"),
            format!(
                r#"<plist version="1.0"><dict>
            <key>CFBundleExecutable</key><string>Fixture</string>
            <key>CFBundleIdentifier</key><string>ca.beric.canopy.rustfixture.{}</string>
            <key>CFBundlePackageType</key><string>APPL</string>
            <key>LSBackgroundOnly</key><true/></dict></plist>"#,
                crate::js::random_uuid()
            ),
        )
        .unwrap();
        std::fs::write(&executable, "#!/bin/sh\n/bin/sleep 15 & child=$!\ntrap 'kill $child 2>/dev/null; exit' TERM\nwait\n").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _registration = Registration(app.clone());
        state::update(&base, |s| {
            s["builds"]["release:v1"] = json!({"at":1,"target":{"kind":"app","name":"Fixture.app"}})
        })
        .await
        .unwrap();
        let (tx, mut events) = mpsc::unbounded_channel();
        let procs = Processes::new(Arc::new(move |ev| {
            let _ = tx.send(ev);
        }));
        let row = procs
            .launch(path, repo, "release:v1", &Value::Null)
            .await
            .unwrap();
        assert_eq!(row["running"], true);
        let pattern = regex::escape(executable.to_str().unwrap());
        tokio::time::timeout(Duration::from_secs(8), async {
            while exec(&["pgrep", "-f", &pattern], &Default::default())
                .await
                .code
                != 0
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("Launch Services did not start the scratch app");
        assert!(procs.stop(path, "release:v1"));
        tokio::time::timeout(Duration::from_secs(6), async {
            while let Some(event) = events.recv().await {
                if event["what"] == "exited" {
                    break;
                }
            }
        })
        .await
        .expect("open -W did not report the scratch app's exit");
        assert!(!procs.running(path, "release:v1"));
        assert_ne!(
            exec(&["pgrep", "-f", &pattern], &Default::default())
                .await
                .code,
            0
        );
        procs.shutdown().await;
    }

    #[tokio::test]
    async fn invalid_builds_and_a_checkout_without_a_run_line_are_refused() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().to_str().unwrap();
        let repo = LaunchRepo {
            path,
            id: "repo",
            name: "repo",
            host: None,
        };
        let procs = Processes::new(Arc::new(|_| {}));
        for (key, status, word) in [
            ("junk", 400, "not a build"),
            ("local", 400, "set a run line"),
            ("release:v9", 404, "no build"),
        ] {
            let error = procs
                .launch(path, repo, key, &json!({"build":"make"}))
                .await
                .unwrap_err();
            assert_eq!(error.status, status);
            assert!(error.message.contains(word));
        }
    }
}
