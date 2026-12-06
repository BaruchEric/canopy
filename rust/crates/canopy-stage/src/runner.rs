//! The standalone stage runner.
//!
//! A runner is deliberately a small protocol server. Every unix socket
//! connection carries one request, and at most one child process is attached
//! to that connection. The child is entered into a checked seed by a shell,
//! placed in its own process group, and all output is framed back over the
//! socket as base64. Process-table and cwd sweeps catch double-forks which
//! leave that process group.

use crate::fencecheck::{Probe, ProbeResult, reach};
use crate::logincheck::{self, LoginProber};
use canopy_core::codextrust::sweep_codex_trust;
#[cfg(not(target_os = "linux"))]
use canopy_core::exec::{ExecOptions, exec, which_in};
use canopy_core::procs::{Proc, all_procs, descendants};
use canopy_core::runtypes::Env;
use canopy_core::seedgit::SEED_GIT_FLAGS;
use canopy_core::stagewire::{
    CHUNK, Fenced, RefusedFenced, StageFrame, StageLogin, StageRequest, WireMessage, child_env,
    chunk_b64, encode_frame, env_get, from_b64, git_env, login_env, parse_frame, pass_env_names,
    proxy_env, request_refusal,
};
use rustix::process::{Pid, Signal, kill_process, kill_process_group};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};

/// The shell script used for the check-and-enter operation.
pub const ENTER_SEED: &str = r#"cd -P -- "$1" 2>/dev/null && [ "$(pwd -P)" = "$1" ] || { echo "canopy: the seed is not where the stage runner checked it" >&2; exit 126; }; shift; exec "$@""#;

/// Return the command line which enters seed and execs argv.
pub fn enter_seed(shell: impl AsRef<str>, seed: impl AsRef<str>, argv: &[String]) -> Vec<String> {
    let mut out = vec![
        shell.as_ref().to_string(),
        "-c".into(),
        ENTER_SEED.into(),
        "canopy-stage".into(),
        seed.as_ref().into(),
    ];
    out.extend(argv.iter().cloned());
    out
}

/// Whether a file or folder is writable by uid with only one group.
pub fn writable_by(st: &Stat, uid: u32, gid: u32) -> bool {
    if st.uid == uid {
        st.mode & 0o200 != 0
    } else if st.gid == gid {
        st.mode & 0o020 != 0
    } else {
        st.mode & 0o002 != 0
    }
}

/// The small stat shape used by writable_by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    pub uid: u32,
    pub gid: u32,
    pub mode: u32,
}

/// The stage identity used when the runner itself starts as root.
#[derive(Debug, Clone)]
pub struct DropIdentity {
    pub uid: u32,
    pub gid: u32,
    pub setpriv: PathBuf,
}

pub type ProcFn = Arc<dyn Fn() -> ProcFuture + Send + Sync>;
pub type ProcFuture = Pin<Box<dyn Future<Output = Vec<Proc>> + Send>>;
pub type ProbeFn = Arc<dyn Fn(String) -> ProbeFuture + Send + Sync>;
pub type ProbeFuture = Pin<Box<dyn Future<Output = Probe> + Send>>;
pub type WritableFn = Arc<dyn Fn(&Path) -> bool + Send + Sync>;
pub type ChoresFn = Arc<dyn Fn(Env, Vec<String>) -> ChoresFuture + Send + Sync>;
pub type ChoresFuture = Pin<Box<dyn Future<Output = Option<String>> + Send>>;
pub type LoginFn = Arc<dyn Fn(Env) -> LoginFuture + Send + Sync>;
pub type LoginFuture = Pin<Box<dyn Future<Output = Option<StageLogin>> + Send>>;

/// Configuration for start_stage_runner. Required values are socket, root and
/// env. Hooks let local tests use fake process tables, probes and checks.
pub struct RunnerOptions {
    pub socket: PathBuf,
    pub root: PathBuf,
    pub env: Env,
    pub programs: HashMap<String, String>,
    pub procs: Option<ProcFn>,
    pub probe: Option<ProbeFn>,
    pub writable: Option<WritableFn>,
    pub chores: Option<ChoresFn>,
    pub login: Option<LoginFn>,
    pub login_probe: bool,
    pub self_argv: Option<Vec<String>>,
    pub sweep_orphans: bool,
    pub sweep_every: Duration,
    pub fence_every: Duration,
    pub identity: Option<DropIdentity>,
}

impl RunnerOptions {
    pub fn new(socket: impl Into<PathBuf>, root: impl Into<PathBuf>, env: Env) -> Self {
        Self {
            socket: socket.into(),
            root: root.into(),
            env,
            programs: HashMap::new(),
            procs: None,
            probe: None,
            writable: None,
            chores: None,
            login: None,
            login_probe: false,
            self_argv: None,
            sweep_orphans: false,
            sweep_every: Duration::from_secs(30),
            fence_every: Duration::from_secs(5 * 60),
            identity: None,
        }
    }
}

/// The handle returned after the unix socket is listening.
pub struct RunnerHandle {
    stop: watch::Sender<bool>,
    join: Mutex<Option<JoinHandle<()>>>,
    socket: PathBuf,
    aux: Arc<Mutex<HashSet<u32>>>,
    login_prober: Option<LoginProber>,
}

impl RunnerHandle {
    /// Stop accepting, terminate attached children, wait for sessions and
    /// remove the socket. Calling this more than once is harmless.
    pub async fn stop(&self) {
        self.stop.send_replace(true);
        let Some(join) = self.join.lock().ok().and_then(|mut j| j.take()) else {
            return;
        };
        if let Ok(aux) = self.aux.lock() {
            for pid in aux.iter().copied() {
                signal_group(pid, Signal::KILL);
                signal(pid, Signal::KILL);
            }
        }
        let _ = join.await;
        if let Some(prober) = &self.login_prober {
            let _ = tokio::time::timeout(Duration::from_secs(2), prober.settled()).await;
        }
        let _ = tokio::fs::remove_file(&self.socket).await;
    }
}

/// Start a runner and return once its socket has been bound.
pub async fn start_stage_runner(opts: RunnerOptions) -> Result<RunnerHandle, String> {
    let pass =
        pass_env_names(env_get(&opts.env, "CANOPY_STAGE_PASS_ENV")).map_err(|e| e.to_string())?;
    let net = proxy_env(env_get(&opts.env, "CANOPY_STAGE_PROXY")).map_err(|e| e.to_string())?;
    // The volume may be mounted after startup. Each request canonicalizes and
    // validates the physical root, as the Bun runner does.
    let root = opts.root.clone();
    let procs = opts.procs.clone().unwrap_or_else(|| {
        Arc::new(|| {
            Box::pin(async {
                tokio::task::spawn_blocking(all_procs)
                    .await
                    .unwrap_or_default()
            }) as ProcFuture
        })
    });
    let writable = opts
        .writable
        .clone()
        .unwrap_or_else(|| default_writable(opts.identity.as_ref()));
    validate_identity(opts.identity.as_ref(), &writable).await?;
    let mut programs = HashMap::from([
        ("claude".into(), "claude".into()),
        ("codex".into(), "codex".into()),
        ("sh".into(), "sh".into()),
        ("git".into(), "git".into()),
    ]);
    programs.extend(opts.programs.clone());
    let _ = tokio::fs::remove_file(&opts.socket).await;
    let listener = UnixListener::bind(&opts.socket)
        .map_err(|e| format!("could not listen on {}: {e}", opts.socket.display()))?;
    let (stop, stop_rx) = watch::channel(false);
    let orphan_stop = stop_rx.clone();
    let fence = Fence::start(&opts, stop_rx.clone());
    let shared = Arc::new(Shared {
        root,
        env: opts.env.clone(),
        programs,
        pass_names: pass,
        net,
        procs,
        writable,
        chores: opts.chores.clone(),
        login: opts.login.clone(),
        login_prober: Mutex::new(None),
        identity: opts.identity.clone(),
        self_argv: opts.self_argv.clone(),
        sweep_orphans: opts.sweep_orphans,
        fence,
        runs: Mutex::new(HashMap::new()),
        aux: Arc::new(Mutex::new(HashSet::new())),
    });
    let socket = opts.socket.clone();
    let mut login_prober = None;
    if opts.login_probe {
        let weak = Arc::downgrade(&shared);
        let prober = LoginProber::new(
            move || {
                let weak = weak.clone();
                async move {
                    let shared = weak.upgrade()?;
                    probe_login(&shared).await
                }
            },
            now_ms,
        );
        if let Ok(mut slot) = shared.login_prober.lock() {
            *slot = Some(prober.clone());
        }
        login_prober = Some(prober);
    }
    if opts.sweep_orphans {
        let orphan_state = shared.clone();
        tokio::spawn(async move {
            let mut stop = orphan_stop;
            let mut timer = tokio::time::interval(opts.sweep_every.max(Duration::from_millis(1)));
            // Tokio's first interval tick is immediate; Bun's first orphan
            // sweep is after the configured delay.
            timer.tick().await;
            loop {
                tokio::select! {
                    _ = stop.changed() => break,
                    _ = timer.tick() => sweep_orphans(&orphan_state).await,
                }
            }
        });
    }
    let aux = shared.aux.clone();
    let join = tokio::spawn(accept_loop(listener, shared.clone(), stop_rx));
    Ok(RunnerHandle {
        stop,
        join: Mutex::new(Some(join)),
        socket,
        aux,
        login_prober,
    })
}

/// Remove every codex trusted-project table under seeds. Settings checking is
/// supplied by RunnerOptions::chores so this module does not duplicate its
/// JSON/TOML policy.
pub async fn stage_chores(env: &Env, seeds: &[String]) -> Option<String> {
    let codex_home = env_get(env, "CODEX_HOME")
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| env_get(env, "HOME").map(|h| format!("{h}/.codex")));
    if let Some(home) = codex_home {
        for seed in seeds {
            if sweep_codex_trust(&home, seed).is_err() {
                return Some("codex's trust of the seeds could not be cleared".into());
            }
        }
    }
    crate::settingscheck::stage_settings_refusal(env).await
}

/// Parse the final JSON answer printed by a chores child.
pub fn chores_answer(output: &str) -> Option<Option<String>> {
    let line = output.trim().rsplit('\n').next()?;
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    let obj = value.as_object()?;
    let refused = obj.get("refused")?;
    match refused {
        serde_json::Value::Null => Some(None),
        serde_json::Value::String(s) => Some(Some(s.clone())),
        _ => None,
    }
}

/// The current state of the fence after one probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FenceState {
    pub fenced: Fenced,
    pub reason: Option<String>,
}

pub const FENCE_UNSET: &str = "the fence is unchecked: set CANOPY_FENCE_PROBE";
pub const FENCE_PENDING: &str = "the fence probe has not finished";

pub fn fence_of(url: &str, probe: &Probe) -> FenceState {
    match probe.result {
        ProbeResult::Blocked => FenceState {
            fenced: Fenced::True,
            reason: None,
        },
        ProbeResult::Open => FenceState {
            fenced: Fenced::False,
            reason: Some(format!("the fence is down: {url} answered")),
        },
        ProbeResult::Error => FenceState {
            fenced: Fenced::False,
            reason: Some(format!(
                "the fence probe of {url} failed{} so the fence is not confirmed",
                probe
                    .why
                    .as_deref()
                    .map(|w| format!(" ({w}),"))
                    .unwrap_or_else(|| ",".into())
            )),
        },
    }
}

/// Processes not owned by the runner, a live run or a process reparented
/// from outside the namespace. Zombies are left for their parent to reap.
pub fn orphans_of(procs: &[Proc], self_pid: u32, live: &[u32]) -> Vec<u32> {
    let mut keep = HashSet::from([1, self_pid]);
    for root in live {
        for p in descendants(procs, *root, usize::MAX) {
            keep.insert(p.pid);
        }
    }
    for top in procs.iter().filter(|p| p.ppid == 0 && p.pid != 1) {
        for p in descendants(procs, top.pid, usize::MAX) {
            keep.insert(p.pid);
        }
    }
    procs
        .iter()
        .filter(|p| p.state.as_deref() != Some("Z") && !keep.contains(&p.pid))
        .map(|p| p.pid)
        .collect()
}

/// Freeze children top-down over several process-table reads, then kill the
/// complete tree and its process group.
pub async fn kill_tree(pid: u32, procs: ProcFn) {
    let mut hit = HashSet::new();
    for _ in 0..5 {
        let fresh: Vec<u32> = descendants(&procs().await, pid, usize::MAX)
            .into_iter()
            .map(|p| p.pid)
            .filter(|p| *p != std::process::id() && !hit.contains(p))
            .collect();
        if fresh.is_empty() {
            break;
        }
        for child in fresh {
            hit.insert(child);
            signal(child, Signal::STOP);
        }
    }
    for child in hit {
        signal(child, Signal::KILL);
    }
    signal(pid, Signal::KILL);
    signal_group(pid, Signal::KILL);
}

fn signal(pid: u32, sig: Signal) {
    if let Some(p) = Pid::from_raw(pid as i32) {
        let _ = kill_process(p, sig);
    }
}

fn signal_group(pid: u32, sig: Signal) {
    if let Some(p) = Pid::from_raw(pid as i32) {
        let _ = kill_process_group(p, sig);
    }
}

struct Fence {
    state: Arc<RwLock<FenceState>>,
    first: watch::Receiver<bool>,
}

impl Fence {
    fn start(opts: &RunnerOptions, mut stop: watch::Receiver<bool>) -> Self {
        let target = env_get(&opts.env, "CANOPY_FENCE_PROBE")
            .unwrap_or_default()
            .trim()
            .to_string();
        let initial = if target.is_empty() {
            FenceState {
                fenced: Fenced::Unchecked,
                reason: Some(FENCE_UNSET.into()),
            }
        } else {
            FenceState {
                fenced: Fenced::Unchecked,
                reason: Some(FENCE_PENDING.into()),
            }
        };
        let state = Arc::new(RwLock::new(initial));
        let (first_tx, first_rx) = watch::channel(target.is_empty());
        if target.is_empty() {
            return Self {
                state,
                first: first_rx,
            };
        }
        let state_for_task = state.clone();
        let probe = opts.probe.clone().unwrap_or_else(|| {
            Arc::new(|url: String| Box::pin(async move { reach(&url).await }) as ProbeFuture)
        });
        let every = opts.fence_every;
        tokio::spawn(async move {
            let mut ticks = tokio::time::interval(every.max(Duration::from_millis(1)));
            ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    _ = stop.changed() => return,
                    _ = ticks.tick() => {}
                }
                let pending = probe(target.clone());
                tokio::pin!(pending);
                // Bun's interval shares the pending probe. A tick while it is
                // outstanding cannot schedule a second read on completion.
                let result = loop {
                    tokio::select! {
                        biased;
                        _ = stop.changed() => return,
                        _ = ticks.tick() => {},
                        result = &mut pending => break result,
                    }
                };
                if let Ok(mut current) = state_for_task.write() {
                    *current = fence_of(&target, &result);
                }
                first_tx.send_replace(true);
            }
        });
        Self {
            state,
            first: first_rx,
        }
    }

    async fn wait_first(&self) {
        let mut first = self.first.clone();
        if !*first.borrow() {
            let _ = first.wait_for(|done| *done).await;
        }
    }

    fn state(&self) -> FenceState {
        self.state.read().map(|s| s.clone()).unwrap_or(FenceState {
            fenced: Fenced::False,
            reason: Some(FENCE_PENDING.into()),
        })
    }
}

struct Shared {
    root: PathBuf,
    env: Env,
    programs: HashMap<String, String>,
    pass_names: Vec<String>,
    net: Env,
    procs: ProcFn,
    writable: WritableFn,
    chores: Option<ChoresFn>,
    login: Option<LoginFn>,
    login_prober: Mutex<Option<LoginProber>>,
    identity: Option<DropIdentity>,
    self_argv: Option<Vec<String>>,
    sweep_orphans: bool,
    fence: Fence,
    runs: Mutex<HashMap<u32, Arc<Live>>>,
    aux: Arc<Mutex<HashSet<u32>>>,
}

struct Live {
    pid: u32,
    seed: PathBuf,
    git: bool,
    running: AtomicBool,
}

async fn accept_loop(listener: UnixListener, shared: Arc<Shared>, mut stop: watch::Receiver<bool>) {
    let mut sessions = JoinSet::new();
    loop {
        tokio::select! {
            _ = stop.changed() => break,
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { break };
                let state = shared.clone();
                let shutdown = stop.clone();
                sessions.spawn(async move { handle_connection(stream, state, shutdown).await; });
            }
        }
    }
    while sessions.join_next().await.is_some() {}
}

async fn handle_connection(
    stream: UnixStream,
    shared: Arc<Shared>,
    mut stop: watch::Receiver<bool>,
) {
    let (reader, writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    let writer = Arc::new(tokio::sync::Mutex::new(writer));

    let first = tokio::select! {
        _ = stop.changed() => return,
        result = tokio::time::timeout(Duration::from_secs(10), read_frame(&mut reader)) => {
            result.ok().and_then(Result::ok).flatten()
        }
    };
    let Some(first) = first else { return };
    let mut run: Option<Arc<Live>> = None;
    let mut child: Option<Child> = None;
    let mut stdin_tx: Option<mpsc::UnboundedSender<Option<Vec<u8>>>> = None;
    let mut pumps: Vec<JoinHandle<()>> = Vec::new();

    let started = match first {
        WireMessage::Request(StageRequest::Hello) => {
            hello(&shared, &writer).await;
            false
        }
        WireMessage::Request(StageRequest::Busy { seed }) => {
            busy(&shared, &writer, &seed).await;
            false
        }
        WireMessage::Request(req @ StageRequest::Spawn { .. })
        | WireMessage::Request(req @ StageRequest::Git { .. }) => {
            start_request(
                &shared,
                &writer,
                req,
                &mut run,
                &mut child,
                &mut stdin_tx,
                &mut pumps,
            )
            .await
            .is_ok()
                && run.is_some()
        }
        WireMessage::Frame(_) => {
            send_frame(
                &writer,
                &StageFrame::Refused {
                    reason: "the first frame must be a request".into(),
                    fenced: None,
                },
            )
            .await
            .ok();
            false
        }
    };
    if !started {
        return;
    }

    let live = run.expect("start_request set run");
    let mut child = child.expect("start_request set child");
    let mut wait = Box::pin(child.wait());
    let mut killed = false;
    loop {
        tokio::select! {
            _ = stop.changed() => {
                killed = true;
                kill_live(&shared, &live).await;
                let _ = wait.as_mut().await;
                break;
            }
            status = &mut wait => {
                live.running.store(false, Ordering::SeqCst);
                finish_run(&shared, &live, &mut pumps, &writer, status).await;
                break;
            }
            frame = read_frame(&mut reader) => {
                let Ok(Some(message)) = frame else {
                    killed = true;
                    kill_live(&shared, &live).await;
                    let _ = wait.as_mut().await;
                    break;
                };
                let WireMessage::Frame(frame) = message else { continue };
                match frame {
                    StageFrame::In { d } if !killed => {
                        match from_b64(&d) {
                            Some(bytes) => {
                                if let Some(tx) = stdin_tx.as_ref() {
                                    let _ = tx.send(Some(bytes));
                                }
                            }
                            None => {
                                send_frame(
                                    &writer,
                                    &StageFrame::Refused {
                                        reason: "stdin that is not base64".into(),
                                        fenced: None,
                                    },
                                )
                                .await
                                .ok();
                                killed = true;
                                kill_live(&shared, &live).await;
                                let _ = wait.as_mut().await;
                                break;
                            }
                        }
                    }
                    StageFrame::Eof if !killed => {
                        if let Some(tx) = stdin_tx.take() {
                            let _ = tx.send(None);
                        }
                    }
                    StageFrame::Kill if !killed => {
                        killed = true;
                        kill_live(&shared, &live).await;
                    }
                    _ => {}
                }
            }
        }
    }
    drop(stdin_tx);
    if killed {
        for pump in pumps {
            pump.abort();
        }
    }
}

async fn hello(
    shared: &Shared,
    writer: &Arc<tokio::sync::Mutex<tokio::net::unix::OwnedWriteHalf>>,
) {
    let path = env_get(&shared.env, "PATH");
    let mut harnesses = Vec::new();
    for name in ["claude", "codex"] {
        let command = shared
            .programs
            .get(name)
            .map(String::as_str)
            .unwrap_or(name);
        if resolve_program(name, command, path, &shared.root, &shared.writable)
            .await
            .is_ok()
        {
            harnesses.push(name.to_string());
        }
    }
    let login = if let Some(provider) = &shared.login {
        (provider)(shared.env.clone()).await
    } else {
        logincheck::claude_login(
            &shared.env,
            now_ms(),
            if cfg!(target_os = "linux") {
                "linux"
            } else {
                std::env::consts::OS
            },
        )
        .await
    };
    let probe = if let Some(prober) = shared
        .login_prober
        .lock()
        .ok()
        .and_then(|prober| prober.clone())
    {
        let token = if matches!(login, Some(StageLogin::Token)) {
            logincheck::stage_token(&shared.env).await
        } else {
            None
        };
        let key = logincheck::login_key(login.as_ref(), token.as_deref());
        prober.observe(key.as_deref())
    } else {
        None
    };
    let state = shared.fence.state();
    send_frame(
        writer,
        &StageFrame::Hello {
            harnesses,
            fenced: state.fenced,
            reason: state.reason,
            claude: login,
            probe,
        },
    )
    .await
    .ok();
}

async fn busy(
    shared: &Shared,
    writer: &Arc<tokio::sync::Mutex<tokio::net::unix::OwnedWriteHalf>>,
    path: &str,
) {
    if let Some(reason) = request_refusal(&StageRequest::Busy {
        seed: path.to_owned(),
    }) {
        send_frame(
            writer,
            &StageFrame::Refused {
                reason,
                fenced: None,
            },
        )
        .await
        .ok();
        return;
    }
    let seed = match seed_of(&shared.root, path).await {
        Ok(seed) => seed,
        Err(reason) => {
            send_frame(
                writer,
                &StageFrame::Refused {
                    reason,
                    fenced: None,
                },
            )
            .await
            .ok();
            return;
        }
    };
    let table = (shared.procs)().await;
    let pids: Vec<u32> = table
        .iter()
        .filter(|process| process.pid != std::process::id())
        .map(|process| process.pid)
        .collect();
    let cwds = process_cwds(&shared.env, &pids).await;
    let busy = cwds.values().any(|cwd| inside(Path::new(cwd), &seed.seed));
    send_frame(writer, &StageFrame::Busy { busy }).await.ok();
}

async fn start_request(
    shared: &Shared,
    writer: &Arc<tokio::sync::Mutex<tokio::net::unix::OwnedWriteHalf>>,
    req: StageRequest,
    run: &mut Option<Arc<Live>>,
    child: &mut Option<Child>,
    stdin_tx: &mut Option<mpsc::UnboundedSender<Option<Vec<u8>>>>,
    pumps: &mut Vec<JoinHandle<()>>,
) -> Result<(), ()> {
    if let Some(reason) = request_refusal(&req) {
        send_frame(
            writer,
            &StageFrame::Refused {
                reason,
                fenced: None,
            },
        )
        .await
        .ok();
        return Ok(());
    }

    let (seed_path, seed_root, asked, name, args, git) = match &req {
        StageRequest::Spawn { argv, cwd, env } => {
            let where_ = match seed_of(&shared.root, cwd).await {
                Ok(where_) => where_,
                Err(reason) => {
                    send_frame(
                        writer,
                        &StageFrame::Refused {
                            reason,
                            fenced: None,
                        },
                    )
                    .await
                    .ok();
                    return Ok(());
                }
            };
            (
                where_.seed,
                where_.root,
                env.clone(),
                argv.first().cloned().unwrap_or_default(),
                argv[1..].to_vec(),
                false,
            )
        }
        StageRequest::Git { seed, args, env } => {
            let where_ = match seed_of(&shared.root, seed).await {
                Ok(where_) => where_,
                Err(reason) => {
                    send_frame(
                        writer,
                        &StageFrame::Refused {
                            reason,
                            fenced: None,
                        },
                    )
                    .await
                    .ok();
                    return Ok(());
                }
            };
            (
                where_.seed,
                where_.root,
                env.clone(),
                "git".to_string(),
                args.clone(),
                true,
            )
        }
        StageRequest::Hello | StageRequest::Busy { .. } => unreachable!(),
    };

    shared.fence.wait_first().await;
    let fence = shared.fence.state();
    if fence.fenced != Fenced::True {
        let refused_fence = match fence.fenced {
            Fenced::False => Some(RefusedFenced::False),
            Fenced::Unchecked => Some(RefusedFenced::Unchecked),
            Fenced::True => None,
        };
        send_frame(
            writer,
            &StageFrame::Refused {
                reason: fence.reason.unwrap_or_else(|| FENCE_UNSET.into()),
                fenced: refused_fence,
            },
        )
        .await
        .ok();
        return Ok(());
    }

    let path = env_get(&shared.env, "PATH");
    let command_name = if git { "git" } else { name.as_str() };
    let command = shared
        .programs
        .get(command_name)
        .map(String::as_str)
        .unwrap_or(command_name);
    let program =
        match resolve_program(command_name, command, path, &shared.root, &shared.writable).await {
            Ok(program) => program,
            Err(reason) => {
                send_frame(
                    writer,
                    &StageFrame::Refused {
                        reason,
                        fenced: None,
                    },
                )
                .await
                .ok();
                return Ok(());
            }
        };
    let shell_name = shared
        .programs
        .get("sh")
        .map(String::as_str)
        .unwrap_or("sh");
    let shell = match resolve_program("sh", shell_name, path, &shared.root, &shared.writable).await
    {
        Ok(shell) => shell,
        Err(reason) => {
            send_frame(
                writer,
                &StageFrame::Refused {
                    reason,
                    fenced: None,
                },
            )
            .await
            .ok();
            return Ok(());
        }
    };
    let roots = vec![
        shared.root.to_string_lossy().into_owned(),
        seed_root.to_string_lossy().into_owned(),
    ];
    let chores = run_chores(shared, roots).await;
    if let Some(reason) = chores {
        send_frame(
            writer,
            &StageFrame::Refused {
                reason,
                fenced: None,
            },
        )
        .await
        .ok();
        return Ok(());
    }

    let mut argv = vec![program];
    if git {
        argv.extend(SEED_GIT_FLAGS.iter().map(|s| s.to_string()));
        argv.extend(["-c".into(), "safe.directory=*".into()]);
    }
    argv.extend(args);
    let token = if !git && name == "claude" {
        logincheck::stage_token(&shared.env).await
    } else {
        None
    };
    let env = if git {
        git_env(&shared.env, &asked, &seed_root.to_string_lossy())
    } else {
        child_env(
            &shared.env,
            &asked,
            &shared.pass_names,
            &shared.net,
            &login_env(token.as_deref(), &name),
        )
    };
    let command = enter_seed(shell, seed_path.to_string_lossy(), &argv);
    let mut process = match spawn_process(command, env, shared.identity.as_ref()) {
        Ok(process) => process,
        Err(_) => {
            send_frame(
                writer,
                &StageFrame::Refused {
                    reason: format!("{name} could not be started"),
                    fenced: None,
                },
            )
            .await
            .ok();
            return Ok(());
        }
    };
    let pid = process.id().ok_or(())?;
    let live = Arc::new(Live {
        pid,
        seed: seed_path,
        git,
        running: AtomicBool::new(true),
    });
    if let Ok(mut table) = shared.runs.lock() {
        table.insert(pid, live.clone());
    }

    let (tx, mut rx) = mpsc::unbounded_channel::<Option<Vec<u8>>>();
    let Some(mut stdin) = process.stdin.take() else {
        return Err(());
    };
    tokio::spawn(async move {
        while let Some(item) = rx.recv().await {
            match item {
                Some(bytes) => {
                    if stdin.write_all(&bytes).await.is_err() {
                        break;
                    }
                }
                None => break,
            }
        }
    });
    *stdin_tx = Some(tx);
    if let Some(stdout) = process.stdout.take() {
        pumps.push(pump(stdout, writer.clone(), true));
    }
    if let Some(stderr) = process.stderr.take() {
        pumps.push(pump(stderr, writer.clone(), false));
    }
    *run = Some(live);
    *child = Some(process);
    Ok(())
}

async fn run_chores(shared: &Shared, seeds: Vec<String>) -> Option<String> {
    if let Some(chores) = &shared.chores {
        return (chores)(shared.env.clone(), seeds).await;
    }
    if let Some(identity) = &shared.identity {
        return run_privileged_chores(shared, identity, &seeds).await.err();
    }
    stage_chores(&shared.env, &seeds).await
}

/// Run the same executable's --stage-chores entry point as the stage user.
/// Nothing from its stdout is trusted except the final JSON answer.
async fn run_privileged_chores(
    shared: &Shared,
    identity: &DropIdentity,
    seeds: &[String],
) -> Result<(), String> {
    let failed = || "the stages' settings could not be checked as the stage user".to_owned();
    let mut command = Command::new(&identity.setpriv);
    command.args([
        format!("--reuid={}", identity.uid),
        format!("--regid={}", identity.gid),
        "--clear-groups".into(),
        "--no-new-privs".into(),
        "--".into(),
    ]);
    match shared.self_argv.as_deref() {
        Some([]) | None => command.arg(std::env::current_exe().map_err(|_| failed())?),
        Some(argv) => command.args(argv),
    };
    command
        .arg("--stage-chores")
        .arg(serde_json::to_string(seeds).map_err(|_| failed())?)
        .current_dir("/")
        .env_clear()
        .envs(shared.env.clone())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .process_group(0)
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|_| failed())?;
    let pid = child.id().ok_or_else(failed)?;
    let mut stdout = child.stdout.take().ok_or_else(failed)?;
    add_aux(shared, pid);
    let mut output = tokio::spawn(async move {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).await?;
        Ok::<_, io::Error>(bytes)
    });
    let status = tokio::time::timeout(Duration::from_secs(20), child.wait()).await;
    signal_group(pid, Signal::KILL);
    if status.is_err() {
        let _ = child.wait().await;
    }
    let read = tokio::time::timeout(Duration::from_secs(2), &mut output).await;
    if read.is_err() {
        output.abort();
    }
    remove_aux(shared, pid);
    if let Ok(Ok(status)) = status
        && status.success()
        && let Ok(Ok(Ok(bytes))) = read
        && let Some(answer) = chores_answer(&String::from_utf8_lossy(&bytes))
    {
        return answer.map_or(Ok(()), Err);
    }
    Err(failed())
}

async fn probe_login(shared: &Shared) -> Option<canopy_core::stagewire::LoginProbe> {
    let at = now_ms();
    shared.fence.wait_first().await;
    if shared.fence.state().fenced != Fenced::True {
        return None;
    }
    let path = env_get(&shared.env, "PATH");
    let command = shared
        .programs
        .get("claude")
        .map(String::as_str)
        .unwrap_or("claude");
    let program =
        match resolve_program("claude", command, path, &shared.root, &shared.writable).await {
            Ok(program) => program,
            Err(reason) => {
                return Some(canopy_core::stagewire::LoginProbe {
                    said: canopy_core::stagewire::ProbeSaid::Unrun,
                    at,
                    words: Some(reason),
                });
            }
        };
    if let Some(reason) = run_chores(shared, vec![shared.root.to_string_lossy().into_owned()]).await
    {
        return Some(canopy_core::stagewire::LoginProbe {
            said: canopy_core::stagewire::ProbeSaid::Unrun,
            at,
            words: Some(reason),
        });
    }
    let token = logincheck::stage_token(&shared.env).await;
    let env = child_env(
        &shared.env,
        &[],
        &shared.pass_names,
        &shared.net,
        &login_env(token.as_deref(), "claude"),
    );
    let mut argv = vec![program];
    argv.extend(logincheck::PROBE_ARGS.iter().map(|arg| (*arg).to_string()));
    let mut process = match spawn_probe_process(argv, env, shared.identity.as_ref()) {
        Ok(process) => process,
        Err(_) => {
            return Some(canopy_core::stagewire::LoginProbe {
                said: canopy_core::stagewire::ProbeSaid::Unrun,
                at,
                words: Some("claude could not be started".into()),
            });
        }
    };
    let Some(pid) = process.id() else {
        return Some(canopy_core::stagewire::LoginProbe {
            said: canopy_core::stagewire::ProbeSaid::Unrun,
            at,
            words: Some("claude could not be started".into()),
        });
    };
    add_aux(shared, pid);
    let mut stdout = process.stdout.take()?;
    let mut stderr = process.stderr.take()?;
    let out_task = tokio::spawn(async move {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes).await;
        bytes
    });
    let err_task = tokio::spawn(async move {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes).await;
        bytes
    });
    let mut timed_out = false;
    let status =
        match tokio::time::timeout(Duration::from_millis(logincheck::PROBE_MS), process.wait())
            .await
        {
            Ok(Ok(status)) => Some(status),
            Ok(Err(_)) => None,
            Err(_) => {
                timed_out = true;
                signal_group(pid, Signal::KILL);
                process.wait().await.ok()
            }
        };
    signal_group(pid, Signal::KILL);
    let out = match tokio::time::timeout(Duration::from_secs(2), out_task).await {
        Ok(Ok(out)) => String::from_utf8_lossy(&out).into_owned(),
        _ => String::new(),
    };
    let err = match tokio::time::timeout(Duration::from_secs(2), err_task).await {
        Ok(Ok(err)) => String::from_utf8_lossy(&err).into_owned(),
        _ => String::new(),
    };
    remove_aux(shared, pid);
    use std::os::unix::process::ExitStatusExt;
    let code = status.and_then(|status| {
        status
            .code()
            .or_else(|| status.signal().map(|signal| 128 + signal))
    });
    Some(logincheck::probe_result(code, &out, &err, timed_out, at))
}

fn spawn_process(
    argv: Vec<String>,
    env: Env,
    identity: Option<&DropIdentity>,
) -> io::Result<Child> {
    let mut full = Vec::new();
    if let Some(identity) = identity {
        full.push(identity.setpriv.to_string_lossy().into_owned());
        full.extend([
            format!("--reuid={}", identity.uid),
            format!("--regid={}", identity.gid),
            "--clear-groups".into(),
            "--no-new-privs".into(),
            "--".into(),
        ]);
    }
    full.extend(argv);
    let (program, args) = full
        .split_first()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty command"))?;
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir("/")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .env_clear()
        .envs(env);
    command.process_group(0);
    command.spawn()
}

fn spawn_probe_process(
    argv: Vec<String>,
    env: Env,
    identity: Option<&DropIdentity>,
) -> io::Result<Child> {
    let mut full = Vec::new();
    if let Some(identity) = identity {
        full.push(identity.setpriv.to_string_lossy().into_owned());
        full.extend([
            format!("--reuid={}", identity.uid),
            format!("--regid={}", identity.gid),
            "--clear-groups".into(),
            "--no-new-privs".into(),
            "--".into(),
        ]);
    }
    full.extend(argv);
    let (program, args) = full
        .split_first()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty command"))?;
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir("/")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .env_clear()
        .envs(env)
        .process_group(0);
    command.spawn()
}

fn pump<R>(
    mut reader: R,
    writer: Arc<tokio::sync::Mutex<tokio::net::unix::OwnedWriteHalf>>,
    stdout: bool,
) -> JoinHandle<()>
where
    R: AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut buffer = vec![0_u8; 16 * 1024];
        loop {
            let size = match reader.read(&mut buffer).await {
                Ok(0) | Err(_) => return,
                Ok(size) => size,
            };
            for data in chunk_b64(&buffer[..size], CHUNK) {
                let frame = if stdout {
                    StageFrame::Out { d: data }
                } else {
                    StageFrame::Err { d: data }
                };
                if send_frame(&writer, &frame).await.is_err() {
                    return;
                }
            }
        }
    })
}

async fn finish_run(
    shared: &Shared,
    live: &Arc<Live>,
    pumps: &mut Vec<JoinHandle<()>>,
    writer: &Arc<tokio::sync::Mutex<tokio::net::unix::OwnedWriteHalf>>,
    status: io::Result<std::process::ExitStatus>,
) {
    signal_group(live.pid, Signal::KILL);
    if !live.git {
        sweep_seed(shared, live).await;
    }
    if shared.sweep_orphans {
        sweep_orphans(shared).await;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let mut drained = true;
    for pump in pumps.iter_mut() {
        if tokio::time::timeout_at(deadline, pump).await.is_err() {
            drained = false;
            break;
        }
    }
    if !drained {
        for pump in pumps.iter() {
            pump.abort();
        }
    }
    pumps.clear();
    if let Ok(mut table) = shared.runs.lock() {
        table.remove(&live.pid);
    }
    send_frame(
        writer,
        &StageFrame::Exit {
            code: status.ok().and_then(|exit| exit.code()),
        },
    )
    .await
    .ok();
}

async fn kill_live(shared: &Shared, live: &Arc<Live>) {
    if live.running.load(Ordering::SeqCst) {
        kill_tree(live.pid, shared.procs.clone()).await;
    } else {
        signal_group(live.pid, Signal::KILL);
    }
    if !live.git {
        sweep_seed(shared, live).await;
    }
    if let Ok(mut table) = shared.runs.lock() {
        table.remove(&live.pid);
    }
    if shared.sweep_orphans {
        sweep_orphans(shared).await;
    }
}

async fn sweep_seed(shared: &Shared, live: &Arc<Live>) {
    for _ in 0..5 {
        let table = (shared.procs)().await;
        let mut keep = HashSet::from([std::process::id()]);
        if let Ok(runs) = shared.runs.lock() {
            for (pid, other) in runs.iter() {
                if *pid != live.pid && other.running.load(Ordering::SeqCst) {
                    keep.extend(
                        descendants(&table, *pid, usize::MAX)
                            .into_iter()
                            .map(|p| p.pid),
                    );
                }
            }
        }
        let pids: Vec<u32> = table
            .iter()
            .filter(|process| !keep.contains(&process.pid))
            .map(|process| process.pid)
            .collect();
        let cwds = process_cwds(&shared.env, &pids).await;
        let hit: Vec<u32> = cwds
            .into_iter()
            .filter(|(_, cwd)| inside(Path::new(cwd), &live.seed))
            .map(|(pid, _)| pid)
            .collect();
        if hit.is_empty() {
            return;
        }
        for pid in hit.iter().copied() {
            signal(pid, Signal::STOP);
        }
        for pid in hit {
            signal(pid, Signal::KILL);
        }
    }
}

async fn sweep_orphans(shared: &Shared) {
    for _ in 0..5 {
        let table = (shared.procs)().await;
        let live = shared
            .runs
            .lock()
            .map(|runs| {
                runs.values()
                    .filter(|run| run.running.load(Ordering::SeqCst))
                    .map(|run| run.pid)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut live = live;
        if let Ok(aux) = shared.aux.lock() {
            live.extend(aux.iter().copied());
        }
        let hit = orphans_of(&table, std::process::id(), &live);
        if hit.is_empty() {
            return;
        }
        for pid in hit.iter().copied() {
            signal(pid, Signal::STOP);
        }
        for pid in hit {
            signal(pid, Signal::KILL);
        }
    }
}

fn add_aux(shared: &Shared, pid: u32) {
    if let Ok(mut aux) = shared.aux.lock() {
        aux.insert(pid);
    }
}

fn remove_aux(shared: &Shared, pid: u32) {
    if let Ok(mut aux) = shared.aux.lock() {
        aux.remove(&pid);
    }
}

async fn send_frame(
    writer: &Arc<tokio::sync::Mutex<tokio::net::unix::OwnedWriteHalf>>,
    frame: &StageFrame,
) -> io::Result<()> {
    let mut writer = writer.lock().await;
    writer.write_all(encode_frame(frame).as_bytes()).await
}

async fn read_frame<R: AsyncBufRead + Unpin>(reader: &mut R) -> io::Result<Option<WireMessage>> {
    loop {
        let mut bytes = Vec::new();
        let line = loop {
            let available = reader.fill_buf().await?;
            if available.is_empty() {
                return Ok(None);
            }
            let newline = available.iter().position(|byte| *byte == b'\n');
            let take = newline.map_or(available.len(), |position| position + 1);
            if bytes.len() + take > 8 * 1024 * 1024 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "stage frame too large",
                ));
            }
            bytes.extend_from_slice(&available[..take]);
            reader.consume(take);
            if newline.is_some() {
                break String::from_utf8_lossy(&bytes).into_owned();
            }
        };
        let line = line.trim_end_matches(['\r', '\n']);
        if let Some(frame) = parse_frame(line) {
            return Ok(Some(frame));
        }
    }
}

async fn seed_of(root: &Path, path: &str) -> Result<Seed, String> {
    if !path.starts_with('/') {
        return Err("the folder must be an absolute path".into());
    }
    let real_root = tokio::fs::canonicalize(root)
        .await
        .map_err(|_| "the stage root does not exist".to_string())?;
    let seed = tokio::fs::canonicalize(path)
        .await
        .map_err(|_| "the folder does not exist".to_string())?;
    let name = seed
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if seed.parent() != Some(real_root.as_path()) || name.starts_with('.') {
        return Err(
            "the folder is not a seed: a direct child of the stage root whose name has no leading dot"
                .into(),
        );
    }
    if !tokio::fs::metadata(&seed)
        .await
        .map(|metadata| metadata.is_dir())
        .unwrap_or(false)
    {
        return Err("the seed is not a folder".into());
    }
    Ok(Seed {
        seed,
        root: real_root,
    })
}

struct Seed {
    seed: PathBuf,
    root: PathBuf,
}

fn inside(path: &Path, root: &Path) -> bool {
    path == root || path.strip_prefix(root).is_ok()
}

async fn process_cwds(_env: &Env, pids: &[u32]) -> HashMap<u32, String> {
    if pids.is_empty() {
        return HashMap::new();
    }
    #[cfg(target_os = "linux")]
    {
        let pids = pids.to_vec();
        return tokio::task::spawn_blocking(move || {
            pids.iter()
                .filter_map(|pid| canopy_core::procs::proc_cwd(*pid).map(|cwd| (*pid, cwd)))
                .collect()
        })
        .await
        .unwrap_or_default();
    }
    #[cfg(not(target_os = "linux"))]
    {
        let bin =
            which_in("lsof", env_get(_env, "PATH")).unwrap_or_else(|| "/usr/sbin/lsof".into());
        let joined = pids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let command = [bin.as_str(), "-a", "-d", "cwd", "-p", &joined, "-Fpn"];
        let result = exec(
            &command,
            &ExecOptions {
                timeout_ms: Some(5_000),
                base: Some(_env.clone()),
                ..ExecOptions::default()
            },
        )
        .await;
        let mut out = HashMap::new();
        let mut pid = None;
        for line in result.stdout.lines() {
            if let Some(value) = line.strip_prefix('p') {
                pid = value.parse().ok();
            } else if let Some(value) = line.strip_prefix('n')
                && let Some(pid) = pid
            {
                out.insert(pid, value.to_owned());
            }
        }
        out
    }
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn default_writable(identity: Option<&DropIdentity>) -> WritableFn {
    if let Some(identity) = identity {
        let uid = identity.uid;
        let gid = identity.gid;
        Arc::new(move |path| {
            std::fs::metadata(path)
                .map(|metadata| {
                    writable_by(
                        &Stat {
                            uid: metadata.uid(),
                            gid: metadata.gid(),
                            mode: metadata.permissions().mode(),
                        },
                        uid,
                        gid,
                    )
                })
                .unwrap_or(false)
        })
    } else {
        Arc::new(|path| rustix::fs::access(path, rustix::fs::Access::WRITE_OK).is_ok())
    }
}

async fn validate_identity(
    identity: Option<&DropIdentity>,
    writable: &WritableFn,
) -> Result<(), String> {
    let Some(identity) = identity else {
        return Ok(());
    };
    if identity.uid == 0 || identity.gid == 0 {
        return Err("a stage runner started as root needs a stage uid and gid other than 0".into());
    }
    if !identity.setpriv.is_absolute() {
        return Err("setpriv must be an absolute path".into());
    }
    if tokio::fs::canonicalize(&identity.setpriv).await.is_err() {
        return Err(format!("setpriv is not at {}", identity.setpriv.display()));
    }
    for path in path_chain(&identity.setpriv) {
        if writable(&path) {
            return Err(format!(
                "setpriv is not used: {} is writable by the stage user",
                path.display()
            ));
        }
    }
    Ok(())
}

fn path_chain(path: &Path) -> Vec<PathBuf> {
    let mut out = vec![path.to_path_buf()];
    let mut current = path.to_path_buf();
    while let Some(parent) = current.parent() {
        if parent == current {
            break;
        }
        out.push(parent.to_path_buf());
        current = parent.to_path_buf();
    }
    out
}

async fn resolve_program(
    name: &str,
    command: &str,
    path: Option<&str>,
    root: &Path,
    writable: &WritableFn,
) -> Result<String, String> {
    let missing = || format!("{name} is not installed where the stage runner can start it");
    let found = if command.starts_with('/') {
        let candidate = PathBuf::from(command);
        is_executable(&candidate).then_some(candidate)
    } else {
        path.unwrap_or("")
            .split(':')
            .filter(|part| part.starts_with('/'))
            .map(|part| Path::new(part).join(command))
            .find(|candidate| is_executable(candidate))
    }
    .ok_or_else(missing)?;
    let real = tokio::fs::canonicalize(&found)
        .await
        .map_err(|_| missing())?;
    let real_root = tokio::fs::canonicalize(root)
        .await
        .unwrap_or_else(|_| root.to_path_buf());
    if [root, &real_root]
        .iter()
        .any(|candidate| inside(&found, candidate) || inside(&real, candidate))
    {
        return Err(missing());
    }
    for path in path_chain(&found).into_iter().chain(path_chain(&real)) {
        if writable(&path) {
            return Err(format!(
                "{name} is not started: {} is writable by the stage user, so a stage could change it",
                path.display()
            ));
        }
    }
    Ok(found.to_string_lossy().into_owned())
}

fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use canopy_core::stagewire::{StageFrame, StageRequest, encode_request, parse_frame};
    use std::fs;
    use std::sync::Arc;
    use tempfile::tempdir;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixStream;

    fn p(pid: u32, ppid: u32, state: Option<&str>) -> Proc {
        Proc {
            pid,
            ppid,
            state: state.map(str::to_string),
            ..Proc::default()
        }
    }

    fn test_options(root: &Path, socket: &Path) -> RunnerOptions {
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let env = vec![
            ("PATH".into(), "/bin:/usr/bin".into()),
            ("HOME".into(), home.to_string_lossy().into_owned()),
            ("LANG".into(), "C".into()),
            ("CANOPY_FENCE_PROBE".into(), "http://fence.invalid".into()),
        ];
        let mut options = RunnerOptions::new(socket, root, env);
        options.programs.insert("sh".into(), "/bin/sh".into());
        options.programs.insert("claude".into(), "/bin/sh".into());
        options.programs.insert("codex".into(), "/bin/sh".into());
        options.programs.insert("git".into(), "/usr/bin/git".into());
        options.probe = Some(Arc::new(|_| {
            Box::pin(async {
                Probe {
                    result: ProbeResult::Blocked,
                    why: None,
                }
            })
        }));
        options
    }

    async fn next_frame(reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>) -> StageFrame {
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        match parse_frame(line.trim()).unwrap() {
            WireMessage::Frame(frame) => frame,
            WireMessage::Request(_) => panic!("runner sent a request"),
        }
    }

    #[test]
    fn writable_bits_follow_owner_group_then_other() {
        assert!(writable_by(
            &Stat {
                uid: 2,
                gid: 3,
                mode: 0o200
            },
            2,
            9
        ));
        assert!(!writable_by(
            &Stat {
                uid: 2,
                gid: 3,
                mode: 0o020
            },
            2,
            9
        ));
        assert!(writable_by(
            &Stat {
                uid: 2,
                gid: 3,
                mode: 0o020
            },
            9,
            3
        ));
        assert!(writable_by(
            &Stat {
                uid: 2,
                gid: 3,
                mode: 0o002
            },
            9,
            9
        ));
    }

    #[test]
    fn orphan_sweep_spares_namespace_roots_live_trees_and_zombies() {
        let table = vec![
            p(1, 0, None),
            p(10, 0, None),
            p(11, 10, None),
            p(20, 4, None),
            p(21, 20, Some("Z")),
            p(30, 4, None),
        ];
        assert_eq!(orphans_of(&table, 4, &[10]), vec![20, 30]);
    }

    #[tokio::test(start_paused = true)]
    async fn probe_runs_on_each_tick_and_ticks_during_a_read_share_that_read() {
        let tmp = tempdir().unwrap();
        let mut opts = test_options(tmp.path(), &tmp.path().join("socket"));
        opts.fence_every = Duration::from_secs(2);
        let (calls, mut observed) = tokio::sync::mpsc::unbounded_channel();
        opts.probe = Some(Arc::new(move |_| {
            let (answer, read) = tokio::sync::oneshot::channel();
            calls.send(answer).unwrap();
            Box::pin(async move { read.await.unwrap() })
        }));
        let (stop, stopped) = watch::channel(false);
        let fence = Fence::start(&opts, stopped);
        let first = observed.recv().await.unwrap();
        tokio::time::advance(Duration::from_secs(5)).await;
        tokio::task::yield_now().await;
        assert!(observed.try_recv().is_err());
        first
            .send(Probe {
                result: ProbeResult::Blocked,
                why: None,
            })
            .unwrap();
        fence.wait_first().await;
        assert!(observed.try_recv().is_err());
        for _ in 0..3 {
            let start = tokio::time::Instant::now();
            let answer = observed.recv().await.unwrap();
            assert!(start.elapsed() <= opts.fence_every);
            answer
                .send(Probe {
                    result: ProbeResult::Open,
                    why: None,
                })
                .unwrap();
            tokio::task::yield_now().await;
            assert_eq!(fence.state().fenced, Fenced::False);
        }
        stop.send_replace(true);
    }

    #[test]
    fn fence_words_match_wire_policy() {
        let blocked = fence_of(
            "http://x",
            &Probe {
                result: ProbeResult::Blocked,
                why: None,
            },
        );
        assert_eq!(blocked.fenced, Fenced::True);
        let open = fence_of(
            "http://x",
            &Probe {
                result: ProbeResult::Open,
                why: None,
            },
        );
        assert_eq!(
            open.reason.as_deref(),
            Some("the fence is down: http://x answered")
        );
    }

    #[test]
    fn chores_answer_uses_the_last_json_line() {
        assert_eq!(chores_answer("log\n{\"refused\":null}"), Some(None));
        assert_eq!(
            chores_answer("{\"refused\":\"bad\"}"),
            Some(Some("bad".into()))
        );
        assert_eq!(chores_answer("nope"), None);
    }

    #[test]
    fn enter_seed_keeps_arguments_literal() {
        let argv = vec!["/bin/echo".into(), "$HOME".into(), "a b".into()];
        let result = enter_seed("/bin/sh", "/tmp/seed", &argv);
        assert_eq!(result[0], "/bin/sh");
        assert_eq!(result[4], "/tmp/seed");
        assert_eq!(&result[5..], argv.as_slice());
    }

    #[tokio::test]
    async fn native_runner_enters_seed_streams_output_and_exits() {
        let temp = tempdir().unwrap();
        let root = temp.path().join("seeds");
        let seed = root.join("one");
        fs::create_dir_all(&seed).unwrap();
        let socket = temp.path().join("runner.sock");
        let runner = start_stage_runner(test_options(&root, &socket))
            .await
            .unwrap();
        let stream = UnixStream::connect(&socket).await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);
        let request = StageRequest::Spawn {
            argv: vec!["sh".into(), "-c".into(), "printf runner-ok".into()],
            cwd: seed.to_string_lossy().into_owned(),
            env: vec![],
        };
        write
            .write_all(encode_request(&request).as_bytes())
            .await
            .unwrap();
        let mut output = Vec::new();
        loop {
            match next_frame(&mut read).await {
                StageFrame::Out { d } => output.extend(from_b64(&d).unwrap()),
                StageFrame::Exit { code } => {
                    assert_eq!(code, Some(0));
                    break;
                }
                StageFrame::Err { d } => panic!(
                    "unexpected stderr: {}",
                    String::from_utf8_lossy(&from_b64(&d).unwrap())
                ),
                other => panic!("unexpected frame: {other:?}"),
            }
        }
        assert_eq!(output, b"runner-ok");
        runner.stop().await;
    }

    #[tokio::test]
    async fn native_runner_waits_for_fence_and_refuses_open() {
        let temp = tempdir().unwrap();
        let root = temp.path().join("seeds");
        let seed = root.join("one");
        fs::create_dir_all(&seed).unwrap();
        let socket = temp.path().join("runner.sock");
        let mut options = test_options(&root, &socket);
        options.probe = Some(Arc::new(|_| {
            Box::pin(async {
                Probe {
                    result: ProbeResult::Open,
                    why: None,
                }
            })
        }));
        let runner = start_stage_runner(options).await.unwrap();
        let stream = UnixStream::connect(&socket).await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);
        write
            .write_all(
                encode_request(&StageRequest::Spawn {
                    argv: vec!["sh".into()],
                    cwd: seed.to_string_lossy().into_owned(),
                    env: vec![],
                })
                .as_bytes(),
            )
            .await
            .unwrap();
        match next_frame(&mut read).await {
            StageFrame::Refused { reason, fenced } => {
                assert!(reason.contains("fence is down"));
                assert_eq!(fenced, Some(RefusedFenced::False));
            }
            frame => panic!("unexpected frame: {frame:?}"),
        }
        runner.stop().await;
    }

    #[tokio::test]
    async fn kill_frame_is_not_queued_behind_child_stdin() {
        let temp = tempdir().unwrap();
        let root = temp.path().join("seeds");
        let seed = root.join("one");
        fs::create_dir_all(&seed).unwrap();
        let socket = temp.path().join("runner.sock");
        let mut options = test_options(&root, &socket);
        // The foreground child has its own process group. This protocol test
        // does not need a process-table scan of the machine running it.
        options.procs = Some(Arc::new(|| Box::pin(async { Vec::new() })));
        let runner = start_stage_runner(options).await.unwrap();
        let stream = UnixStream::connect(&socket).await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);
        write
            .write_all(
                encode_request(&StageRequest::Spawn {
                    argv: vec!["sh".into(), "-c".into(), "exec sleep 30".into()],
                    cwd: seed.to_string_lossy().into_owned(),
                    env: vec![],
                })
                .as_bytes(),
            )
            .await
            .unwrap();
        let chunk = encode_frame(&StageFrame::In {
            d: canopy_core::stagewire::to_b64(&vec![b'x'; canopy_core::stagewire::CHUNK]),
        });
        for _ in 0..8 {
            write.write_all(chunk.as_bytes()).await.unwrap();
        }
        write
            .write_all(encode_frame(&StageFrame::Kill).as_bytes())
            .await
            .unwrap();
        let frame = tokio::time::timeout(Duration::from_secs(10), next_frame(&mut read))
            .await
            .unwrap();
        assert_eq!(frame, StageFrame::Exit { code: None });
        runner.stop().await;
    }

    #[tokio::test]
    async fn normal_runner_login_probe_uses_filtered_claude_and_reports_later() {
        let temp = tempdir().unwrap();
        let root = temp.path().join("seeds");
        fs::create_dir_all(root.join("one")).unwrap();
        let socket = temp.path().join("runner.sock");
        let config = temp.path().join("claude");
        fs::create_dir_all(&config).unwrap();
        fs::write(
            config.join("oauth-token.txt"),
            "sk-ant-stage-token-123456\n",
        )
        .unwrap();
        let argv_file = temp.path().join("argv");
        let token_file = temp.path().join("token");
        let claude = temp.path().join("fake-claude");
        fs::write(
            &claude,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" > '{}'\nprintf '%s\\n' \"$CLAUDE_CODE_OAUTH_TOKEN\" > '{}'\nprintf 'ok\\n'\n",
                argv_file.display(),
                token_file.display()
            ),
        )
        .unwrap();
        let mut mode = fs::metadata(&claude).unwrap().permissions();
        mode.set_mode(0o755);
        fs::set_permissions(&claude, mode).unwrap();
        let mut options = test_options(&root, &socket);
        options.env.push((
            "CLAUDE_CONFIG_DIR".into(),
            config.to_string_lossy().into_owned(),
        ));
        options
            .programs
            .insert("claude".into(), claude.to_string_lossy().into_owned());
        options.writable = Some(Arc::new(|_| false));
        options.login_probe = true;
        let runner = start_stage_runner(options).await.unwrap();
        for _ in 0..100 {
            let stream = UnixStream::connect(&socket).await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut read = BufReader::new(read);
            write
                .write_all(encode_request(&StageRequest::Hello).as_bytes())
                .await
                .unwrap();
            if let StageFrame::Hello {
                probe: Some(probe), ..
            } = next_frame(&mut read).await
            {
                assert_eq!(probe.said, canopy_core::stagewire::ProbeSaid::Ok);
                assert_eq!(
                    fs::read_to_string(&argv_file).unwrap().trim(),
                    "-p --model haiku --max-turns 1 --setting-sources user --strict-mcp-config Reply with the one word ok."
                );
                assert_eq!(
                    fs::read_to_string(&token_file).unwrap().trim(),
                    "sk-ant-stage-token-123456"
                );
                runner.stop().await;
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        runner.stop().await;
        panic!("login probe did not settle");
    }
}
