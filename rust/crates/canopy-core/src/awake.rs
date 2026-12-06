//! Keep the host awake while one of this backend's agents is working.
//!
//! The state machine is independent of the server.  The server supplies a
//! change callback and updates the working count; tests can supply a
//! synthetic child so no platform process is needed.

use crate::agentscan;
use crate::agentstatus::AgentState;
use crate::exec;
use crate::runtypes::RunStatus;
use crate::tailchan::AgentCard;
use crate::types::AwakeInfo;
use std::future::Future;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

/// The argv that holds this machine awake until `pid` exits.
pub fn awake_command(platform: &str, pid: u32) -> Option<Vec<String>> {
    match platform {
        "darwin" => Some(vec![
            "caffeinate".into(),
            "-i".into(),
            "-w".into(),
            pid.to_string(),
        ]),
        "linux" => Some(vec![
            "systemd-inhibit".into(),
            "--what=idle:sleep".into(),
            "--who=canopy".into(),
            "--why=an agent is working".into(),
            "--mode=block".into(),
            "tail".into(),
            format!("--pid={pid}"),
            "-f".into(),
            "/dev/null".into(),
        ]),
        _ => None,
    }
}

fn current_platform() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "darwin"
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::env::consts::OS
    }
}

/// Whether a registry card belongs to this backend or to a node known to host
/// it. Registry cards are tailnet-wide, so another node must not hold us
/// awake.
pub fn own_card(card: &AgentCard, backend: &str, host: &str, cards: &[AgentCard]) -> bool {
    let same_backend = |candidate: &AgentCard| {
        candidate
            .where_
            .canopy
            .as_ref()
            .is_some_and(|place| place.backend == backend)
    };
    if same_backend(card) {
        return true;
    }
    let node = card.node.to_lowercase();
    if node.is_empty() {
        return false;
    }
    let host_lower = host.to_lowercase();
    let short = host_lower.split('.').next().unwrap_or("");
    node == backend.to_lowercase()
        || (!short.is_empty() && node == short)
        || cards
            .iter()
            .any(|candidate| same_backend(candidate) && candidate.node.to_lowercase() == node)
}

/// Count working runs and live working cards belonging to this backend.
pub fn working_count<I, S>(runs: I, cards: &[AgentCard], backend: &str, host: &str) -> usize
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let runs = runs
        .into_iter()
        .filter(|status| status.as_ref() == RunStatus::Working.word())
        .count();
    let cards = cards
        .iter()
        .filter(|card| {
            card.state == AgentState::Working
                && card.ended_at.is_none()
                && own_card(card, backend, host, cards)
        })
        .count();
    runs + cards
}

/// The small part of a spawned hold the state machine needs.
pub struct AwakeChild {
    pub exited: Pin<Box<dyn Future<Output = i32> + Send + 'static>>,
    pub kill: Arc<dyn Fn() + Send + Sync + 'static>,
    pub stderr: Option<Arc<dyn Fn() -> String + Send + Sync + 'static>>,
}

pub type AwakeChange = Arc<dyn Fn(AwakeInfo) + Send + Sync + 'static>;
pub type AwakeSpawn =
    Arc<dyn Fn(Vec<String>) -> Result<AwakeChild, String> + Send + Sync + 'static>;
pub type AwakeWhich = Arc<dyn Fn(&str) -> Option<String> + Send + Sync + 'static>;
pub type AwakeContainer = Arc<dyn Fn() -> bool + Send + Sync + 'static>;

/// Injectable platform operations used by deterministic tests.
#[derive(Clone, Default)]
pub struct AwakeDeps {
    pub spawn: Option<AwakeSpawn>,
    pub which: Option<AwakeWhich>,
    pub platform: Option<String>,
    pub container: Option<AwakeContainer>,
    pub pid: Option<u32>,
}

struct ChildState {
    generation: u64,
    kill: Arc<dyn Fn() + Send + Sync + 'static>,
}

struct Availability {
    available: bool,
    why: Option<String>,
}

struct Inner {
    mode: String,
    deps: AwakeDeps,
    callback: AwakeChange,
    child: Option<ChildState>,
    started: bool,
    stopped: bool,
    working: usize,
    ended: Option<String>,
    reason: Option<Availability>,
    generation: u64,
    last: Option<AwakeInfo>,
}

/// One host keep-awake hold per server.
#[derive(Clone)]
pub struct Awake {
    inner: Arc<Mutex<Inner>>,
}

impl Awake {
    /// Construct the production state machine. No process is spawned until
    /// [`Awake::start`] is called.
    pub fn new(mode: &str, callback: AwakeChange) -> Self {
        Self::with_deps(mode, callback, AwakeDeps::default())
    }

    /// Construct with platform operations overridden, primarily for tests.
    pub fn with_deps(mode: &str, callback: AwakeChange, deps: AwakeDeps) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                mode: mode.to_string(),
                deps,
                callback,
                child: None,
                started: false,
                stopped: false,
                working: 0,
                ended: None,
                reason: None,
                generation: 0,
                last: None,
            })),
        }
    }

    /// The current keep-awake status.
    pub fn status(&self) -> AwakeInfo {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        inner.info()
    }

    /// Begin reconciling the configured mode. This is separate from
    /// construction so route setup and tests do not spawn a child.
    pub fn start(&self) {
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            inner.started = true;
        }
        self.reconcile();
    }

    /// Stop permanently and release a held child. A release is not reported
    /// as a spontaneous hold failure.
    pub fn stop(&self) {
        let kill = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            inner.stopped = true;
            inner.generation = inner.generation.wrapping_add(1);
            inner.child.take().map(|child| child.kill)
        };
        if let Some(kill) = kill {
            kill();
        }
    }

    pub fn set_mode(&self, mode: &str) {
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            inner.mode = mode.to_string();
        }
        self.reconcile();
    }

    pub fn set_working(&self, count: usize) {
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if inner.working == count {
                return;
            }
            inner.working = count;
        }
        self.reconcile();
    }

    fn reconcile(&self) {
        let (kill, monitor, notification) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let want = inner.wanted();
            let mut kill = None;
            let mut monitor = None;

            if want && inner.child.is_none() {
                let argv = inner.argv();
                if let Some(argv) = argv {
                    let spawn = inner
                        .deps
                        .spawn
                        .clone()
                        .unwrap_or_else(|| Arc::new(spawn_hold));
                    match spawn(argv.clone()) {
                        Ok(child) => {
                            inner.generation = inner.generation.wrapping_add(1);
                            let generation = inner.generation;
                            let exited = child.exited;
                            let stderr = child.stderr.clone();
                            inner.child = Some(ChildState {
                                generation,
                                kill: child.kill,
                            });
                            inner.ended = None;
                            monitor = Some((generation, argv[0].clone(), exited, stderr));
                        }
                        Err(error) => {
                            inner.ended = Some(format!(
                                "{} did not start: {error}",
                                argv.first().map(String::as_str).unwrap_or("hold")
                            ));
                        }
                    }
                }
            } else if !want {
                inner.generation = inner.generation.wrapping_add(1);
                kill = inner.child.take().map(|child| child.kill);
            }

            let notification = inner.changed_info();
            (kill, monitor, notification)
        };

        if let Some(kill) = kill {
            kill();
        }
        self.notify(notification);
        if let Some((generation, command, exited, stderr)) = monitor {
            self.monitor(generation, command, exited, stderr);
        }
    }

    fn monitor(
        &self,
        generation: u64,
        command: String,
        exited: Pin<Box<dyn Future<Output = i32> + Send + 'static>>,
        stderr: Option<Arc<dyn Fn() -> String + Send + Sync + 'static>>,
    ) {
        let owner = self.clone();
        let task = async move {
            let code = exited.await;
            let notification = {
                let mut inner = owner
                    .inner
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                if inner
                    .child
                    .as_ref()
                    .is_none_or(|child| child.generation != generation)
                {
                    return;
                }
                inner.child = None;
                let said = stderr.as_ref().and_then(|get| nonempty_last_line(&get()));
                inner.ended = Some(match said {
                    Some(said) => format!("{command} exited ({code}): {said}"),
                    None => format!("{command} exited ({code})"),
                });
                inner.changed_info()
            };
            owner.notify(notification);
        };

        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(task);
        }
    }

    fn notify(&self, notification: Option<(AwakeChange, AwakeInfo)>) {
        if let Some((callback, info)) = notification {
            callback(info);
        }
    }
}

impl Inner {
    fn platform(&self) -> &str {
        self.deps
            .platform
            .as_deref()
            .unwrap_or_else(|| current_platform())
    }

    fn pid(&self) -> u32 {
        self.deps.pid.unwrap_or_else(std::process::id)
    }

    fn argv(&self) -> Option<Vec<String>> {
        awake_command(self.platform(), self.pid())
    }

    fn availability(&mut self) -> &Availability {
        if self.reason.is_none() {
            let argv = self.argv();
            let result = if self
                .deps
                .container
                .as_ref()
                .map_or_else(agentscan::in_container, |check| check())
            {
                Availability {
                    available: false,
                    why: Some("running in a container, which cannot hold its host awake".into()),
                }
            } else if argv.as_ref().and_then(|args| args.first()).is_none() {
                Availability {
                    available: false,
                    why: Some(format!(
                        "no way to hold a {} machine awake",
                        self.platform()
                    )),
                }
            } else {
                let binary = argv.as_ref().and_then(|args| args.first()).unwrap();
                let found = self
                    .deps
                    .which
                    .as_ref()
                    .map_or_else(|| exec::which(binary), |find| find(binary));
                if found.is_none() {
                    Availability {
                        available: false,
                        why: Some(format!("{binary} is not installed")),
                    }
                } else {
                    Availability {
                        available: true,
                        why: None,
                    }
                }
            };
            self.reason = Some(result);
        }
        self.reason.as_ref().unwrap()
    }

    fn wanted(&mut self) -> bool {
        if !self.started || self.stopped {
            return false;
        }
        self.availability().available
            && (self.mode == "always" || (self.mode == "working" && self.working > 0))
    }

    fn info(&mut self) -> AwakeInfo {
        let mode = self.mode.clone();
        let holding = self.child.is_some();
        let ended = self.ended.clone();
        let (available, why) = {
            let reason = self.availability();
            (reason.available, reason.why.clone())
        };
        AwakeInfo {
            mode,
            holding,
            available,
            why: why.or(ended),
            working: self.working as f64,
        }
    }

    fn changed_info(&mut self) -> Option<(AwakeChange, AwakeInfo)> {
        let info = self.info();
        if self.last.as_ref() == Some(&info) {
            return None;
        }
        self.last = Some(info.clone());
        Some((Arc::clone(&self.callback), info))
    }
}

fn spawn_hold(argv: Vec<String>) -> Result<AwakeChild, String> {
    let binary = argv
        .first()
        .ok_or_else(|| "empty awake command".to_string())?
        .clone();
    let mut command = Command::new(&binary);
    command
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    let pid = child.id();
    let stderr = Arc::new(Mutex::new(String::new()));
    let stderr_reader = if let Some(mut pipe) = child.stderr.take() {
        let captured = Arc::clone(&stderr);
        Some(tokio::spawn(async move {
            let mut bytes = [0_u8; 1024];
            let mut text = String::new();
            loop {
                match pipe.read(&mut bytes).await {
                    Ok(0) | Err(_) => break,
                    Ok(size) => {
                        text.push_str(&String::from_utf8_lossy(&bytes[..size]));
                        if text.len() > 8_000 {
                            text = tail_chars(&text, 2_000);
                        }
                    }
                }
            }
            let text = tail_chars(&text, 2_000);
            if let Ok(mut value) = captured.lock() {
                *value = text;
            }
        }))
    } else {
        None
    };
    let killed_pid = pid;
    let kill: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        if let Some(pid) = killed_pid.and_then(|pid| rustix::process::Pid::from_raw(pid as i32)) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
    });
    let stderr_get: Arc<dyn Fn() -> String + Send + Sync> =
        Arc::new(move || stderr.lock().map(|value| value.clone()).unwrap_or_default());
    let exited = Box::pin(async move {
        let code = child.wait().await.map_or(1, exit_code);
        if let Some(reader) = stderr_reader {
            let _ = reader.await;
        }
        code
    });
    Ok(AwakeChild {
        exited,
        kill,
        stderr: Some(stderr_get),
    })
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        128 + status.signal().unwrap_or(0)
    }
    #[cfg(not(unix))]
    {
        1
    }
}

fn tail_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    text.chars().skip(count.saturating_sub(max)).collect()
}

fn nonempty_last_line(text: &str) -> Option<String> {
    text.trim()
        .split('\n')
        .rfind(|line| !line.trim().is_empty())
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tailchan::{AgentCanopy, AgentOrigin, AgentWhere};
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::sync::oneshot;

    struct FakeRecord {
        argv: Vec<String>,
        killed: Arc<AtomicBool>,
        end: Option<oneshot::Sender<i32>>,
    }

    #[allow(clippy::type_complexity)]
    fn fake_awake() -> (
        Awake,
        Arc<Mutex<Vec<FakeRecord>>>,
        Arc<Mutex<Vec<AwakeInfo>>>,
    ) {
        let records = Arc::new(Mutex::new(Vec::<FakeRecord>::new()));
        let seen = Arc::new(Mutex::new(Vec::<AwakeInfo>::new()));
        let for_spawn = Arc::clone(&records);
        let spawn: AwakeSpawn = Arc::new(move |argv| {
            let (tx, rx) = oneshot::channel();
            let killed = Arc::new(AtomicBool::new(false));
            for_spawn.lock().unwrap().push(FakeRecord {
                argv,
                killed: Arc::clone(&killed),
                end: Some(tx),
            });
            let stderr: Arc<dyn Fn() -> String + Send + Sync> =
                Arc::new(|| "Failed to inhibit: Access denied\n".into());
            Ok(AwakeChild {
                exited: Box::pin(async move { rx.await.unwrap_or(143) }),
                kill: Arc::new(move || {
                    killed.store(true, Ordering::SeqCst);
                }),
                stderr: Some(stderr),
            })
        });
        let callback = {
            let seen = Arc::clone(&seen);
            Arc::new(move |info| seen.lock().unwrap().push(info))
        };
        let deps = AwakeDeps {
            spawn: Some(spawn),
            which: Some(Arc::new(|_| Some("/usr/bin/caffeinate".into()))),
            platform: Some("darwin".into()),
            container: Some(Arc::new(|| false)),
            pid: Some(42),
        };
        (Awake::with_deps("off", callback, deps), records, seen)
    }

    fn card(id: &str, node: &str, backend: Option<&str>) -> AgentCard {
        AgentCard {
            id: id.into(),
            handle: "h".into(),
            node: node.into(),
            harness: "claude".into(),
            session: Some(id.into()),
            origin: AgentOrigin::CanopyShell,
            cwd: "/r".into(),
            repo: None,
            branch: None,
            model: None,
            mode: None,
            state: AgentState::Working,
            waiting: None,
            caps: vec![],
            offers: vec![],
            notify_idle: false,
            where_: AgentWhere {
                os: "darwin".into(),
                container: false,
                pid: Some(1.0),
                term: None,
                canopy: backend.map(|backend| AgentCanopy {
                    backend: backend.into(),
                    term: None,
                    run: None,
                }),
            },
            transcript: None,
            started_at: 0.0,
            seen_at: 0.0,
            ended_at: None,
        }
    }

    #[test]
    fn command_matches_bun() {
        assert_eq!(
            awake_command("darwin", 7),
            Some(
                vec!["caffeinate", "-i", "-w", "7"]
                    .into_iter()
                    .map(str::to_string)
                    .collect()
            )
        );
        let linux = awake_command("linux", 7).unwrap();
        assert_eq!(linux[0], "systemd-inhibit");
        assert_eq!(&linux[5..], ["tail", "--pid=7", "-f", "/dev/null"]);
        assert_eq!(awake_command("win32", 7), None);
    }

    #[tokio::test]
    async fn holds_only_after_start_and_tracks_mode() {
        let (awake, records, _) = fake_awake();
        awake.set_mode("always");
        assert!(records.lock().unwrap().is_empty());
        awake.start();
        assert_eq!(records.lock().unwrap().len(), 1);
        assert_eq!(
            records.lock().unwrap()[0].argv,
            ["caffeinate", "-i", "-w", "42"]
        );
        awake.set_mode("off");
        assert!(!awake.status().holding);
        assert!(records.lock().unwrap()[0].killed.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn working_holds_and_duplicate_changes_are_deduped() {
        let (awake, records, seen) = fake_awake();
        awake.start();
        awake.set_mode("working");
        assert!(records.lock().unwrap().is_empty());
        awake.set_working(2);
        assert_eq!(records.lock().unwrap().len(), 1);
        awake.set_working(1);
        assert_eq!(records.lock().unwrap().len(), 1);
        let before = seen.lock().unwrap().len();
        awake.set_mode("working");
        assert_eq!(seen.lock().unwrap().len(), before);
        awake.set_working(0);
        assert!(!awake.status().holding);
        awake.set_mode("always");
        assert_eq!(records.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn spontaneous_exit_reports_last_stderr_line() {
        let (awake, records, _) = fake_awake();
        awake.set_mode("always");
        awake.start();
        let end = records.lock().unwrap().remove(0).end;
        end.unwrap().send(1).unwrap();
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        assert_eq!(
            awake.status().why.as_deref(),
            Some("caffeinate exited (1): Failed to inhibit: Access denied")
        );
        assert!(!awake.status().holding);
    }

    #[tokio::test]
    async fn release_and_stop_are_not_spontaneous_failures() {
        let (awake, records, _) = fake_awake();
        awake.set_mode("always");
        awake.start();
        awake.set_mode("off");
        assert_eq!(awake.status().why, None);
        awake.stop();
        awake.set_mode("always");
        awake.set_working(3);
        assert_eq!(records.lock().unwrap().len(), 1);
    }

    #[test]
    fn availability_matches_bun_words() {
        let callback: AwakeChange = Arc::new(|_| {});
        let cases = [
            (
                AwakeDeps {
                    platform: Some("darwin".into()),
                    container: Some(Arc::new(|| true)),
                    ..Default::default()
                },
                "running in a container",
            ),
            (
                AwakeDeps {
                    platform: Some("win32".into()),
                    container: Some(Arc::new(|| false)),
                    ..Default::default()
                },
                "no way to hold a win32 machine awake",
            ),
            (
                AwakeDeps {
                    platform: Some("darwin".into()),
                    container: Some(Arc::new(|| false)),
                    which: Some(Arc::new(|_| None)),
                    ..Default::default()
                },
                "caffeinate is not installed",
            ),
        ];
        for (deps, part) in cases {
            let awake = Awake::with_deps("always", Arc::clone(&callback), deps);
            awake.start();
            let status = awake.status();
            assert!(!status.available);
            assert!(status.why.unwrap().contains(part));
        }
    }

    #[test]
    fn own_card_matches_backend_host_and_known_node_only() {
        let canopy = card("a", "m3max", Some("mac"));
        let cards = vec![canopy.clone()];
        assert!(own_card(&canopy, "mac", "Erics-MacBook.local", &cards));
        assert!(own_card(
            &card("b", "M3Max", None),
            "mac",
            "Erics-MacBook.local",
            &cards
        ));
        assert!(own_card(&card("c", "mac", None), "mac", "x", &[]));
        assert!(own_card(
            &card("d", "erics-macbook", None),
            "mac",
            "Erics-MacBook.local",
            &[]
        ));
        let mini = card("m", "macmini-2018", Some("mini"));
        assert!(!own_card(
            &mini,
            "mac",
            "Erics-MacBook.local",
            &[canopy, mini.clone()]
        ));
    }

    #[test]
    fn working_count_matches_runs_and_live_owned_cards() {
        let cards = vec![
            card("a", "mac", None),
            {
                let mut c = card("b", "mac", None);
                c.state = AgentState::Idle;
                c
            },
            {
                let mut c = card("c", "mac", None);
                c.ended_at = Some(5.0);
                c
            },
            card("d", "mini", None),
        ];
        assert_eq!(working_count(["working", "done"], &cards, "mac", "host"), 2);
    }
}
