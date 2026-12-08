//! canopy's side of the stage runner (`src/core/stageclient.ts`): a process in
//! the stages container as the `Proc` the drivers already speak (stdin writer,
//! stdout and stderr streams, an exit future, kill), plus `exec` for a check,
//! `git` / `git_to_file` for canopy's git in a seed, `hello` for what the
//! runner can start, `busy` for whether anything still runs in a seed,
//! `seed_git_through` for `exec::set_seed_git`, and `hold_quiet` for keeping a
//! seed busy until its processes are gone.
//!
//! One unix-socket connection per request, as the wire says. The runner reads a
//! closed connection as a kill, so a process's stdin is ended with an `eof`
//! frame and the socket is never closed before the `exit` frame.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt, ReadBuf};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot, watch};

use crate::codexrpc::LineSplitter;
use crate::driver::{BoxFut, Proc, SpawnFn};
use crate::exec::{AbortSignal, ExecResult, SeedGitHook};
use crate::pathx::relative;
use crate::runtypes::Env;
use crate::seedgit::{SEED_AWAY, seed_top_of};
use crate::stagewire::{
    CHUNK, Fenced, LoginProbe, RefusedFenced, STAGE_AWAY, StageFrame, StageLogin, StageRequest,
    WireMessage, encode_frame, encode_request, from_b64, parse_frame, to_b64,
};

/// How long a kill waits for the exit frame before dropping the connection.
pub const KILL_GRACE_MS: u64 = 5_000;
pub const HELLO_TIMEOUT_MS: u64 = 2_000;
/// The runner's busy answer reads every process's cwd (lsof on a Mac).
pub const BUSY_TIMEOUT_MS: u64 = 5_000;

/// The code a run ended by a kill or a lost connection reads as.
pub const KILLED: i32 = 137;
/// A request the runner refused, as a shell answers a command it cannot run.
pub const REFUSED: i32 = 126;
/// The runner did not answer at all, as a shell answers a missing command.
pub const AWAY: i32 = 127;

/// First ask, then every `HOLD_POLL` ms until `wait` is up, then every `HOLD_REPOLL`.
pub const HOLD_POLL_MS: u64 = 100;
pub const HOLD_REPOLL_MS: u64 = 1_000;

/// The fence as the runner's last answer said it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FenceNow {
    pub fenced: Fenced,
    pub reason: Option<String>,
}

/// Result of `StageClient::exec`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageExecResult {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    pub unfenced: Option<String>,
}

/// Result of `StageClient::git` / `git_to_file`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageGitResult {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    pub away: Option<String>,
}

/// Unbounded byte-chunk reader, matching JS's `ReadableStream` `feed()` so
/// reading stdout before stderr (or ignoring stderr) can never deadlock the
/// socket reader loop.
struct ChanReader {
    rx: mpsc::UnboundedReceiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
}

impl ChanReader {
    fn pair() -> (mpsc::UnboundedSender<Vec<u8>>, Self) {
        let (tx, rx) = mpsc::unbounded_channel();
        (
            tx,
            Self {
                rx,
                buf: Vec::new(),
                pos: 0,
            },
        )
    }
}

impl AsyncRead for ChanReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        while self.pos >= self.buf.len() {
            match self.rx.poll_recv(cx) {
                Poll::Ready(Some(chunk)) => {
                    self.buf = chunk;
                    self.pos = 0;
                }
                Poll::Ready(None) => return Poll::Ready(Ok(())),
                Poll::Pending => return Poll::Pending,
            }
        }
        let n = (self.buf.len() - self.pos).min(out.remaining());
        out.put_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Poll::Ready(Ok(()))
    }
}

struct Watcher {
    id: u64,
    up: bool,
    on_up: Option<Arc<dyn Fn() + Send + Sync>>,
    on_down: Option<Arc<dyn Fn() + Send + Sync>>,
    on_answer: Option<Arc<dyn Fn() + Send + Sync>>,
}

struct ClientState {
    /// the newest hello whose answer is in `last`, by the order hellos were
    /// asked in, so an older hello that answers late never overwrites it
    applied: u64,
    last: Option<Vec<String>>,
    fence: Option<FenceNow>,
    claude: Option<StageLogin>,
    probe: Option<LoginProbe>,
    watchers: Vec<Watcher>,
}

impl ClientState {
    fn new() -> Self {
        Self {
            applied: 0,
            last: None,
            fence: None,
            claude: None,
            probe: None,
            watchers: Vec::new(),
        }
    }
}

/// Drops the `!Send` `watch::Ref` immediately so it can sit in `tokio::select!`.
async fn wait_true(rx: &mut watch::Receiver<bool>) -> bool {
    rx.wait_for(|v| *v).await.is_ok()
}

/// Handle returned by `StageClient::watch`; stops polling and notifications.
#[derive(Clone)]
pub struct WatchStop {
    stop: Arc<dyn Fn() + Send + Sync>,
}

impl WatchStop {
    pub fn stop(&self) {
        (self.stop)();
    }
}

/// canopy's client to one stage runner unix socket.
pub struct StageClient {
    socket: String,
    state: Mutex<ClientState>,
    next_watcher: AtomicU64,
    /// numbers each hello as it is asked
    next_hello: AtomicU64,
}

impl StageClient {
    pub fn new(socket: impl Into<String>) -> Arc<Self> {
        Arc::new(Self {
            socket: socket.into(),
            state: Mutex::new(ClientState::new()),
            next_watcher: AtomicU64::new(1),
            next_hello: AtomicU64::new(1),
        })
    }

    pub fn socket(&self) -> &str {
        &self.socket
    }

    /// A `SpawnFn` suitable for `RunCtx::spawn`.
    pub fn spawn_fn(self: &Arc<Self>) -> SpawnFn {
        let client = self.clone();
        Arc::new(move |argv, cwd, env| Ok(client.spawn(argv, cwd, env)))
    }

    /// A process in the stages container whose stdio rides the socket.
    pub fn spawn(self: &Arc<Self>, argv: &[String], cwd: &str, env: &Env) -> Proc {
        self.open(StageRequest::Spawn {
            argv: argv.to_vec(),
            cwd: cwd.to_string(),
            env: env.clone(),
        })
    }

    /// The runner's words when it refused this process for its fence, else None.
    pub fn fence_refusal(proc: &Proc) -> Option<String> {
        proc.fence_refusal
            .as_ref()
            .and_then(|slot| slot.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    /// Whether a hello asked now finds the runner gone: by its own answer,
    /// or by a newer hello's that answered first. A hello asked before the
    /// runner stopped can come back after one that found it gone, and that
    /// late "here" must not hide the newer word from a run or check asking
    /// why its process ended.
    pub async fn away_confirmed(self: &Arc<Self>) -> bool {
        self.hello(None).await.is_none() || self.harnesses_now().is_none()
    }

    /// The last hello's answer, which watch keeps fresh.
    pub fn harnesses_now(&self) -> Option<Vec<String>> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last
            .clone()
    }

    /// The fence as the runner last said it, or None while it has not answered.
    pub fn fence_now(&self) -> Option<FenceNow> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .fence
            .clone()
    }

    /// The runner's claude login as its last hello said it; None while it has
    /// not answered or says nothing of one.
    pub fn claude_now(&self) -> Option<StageLogin> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .claude
            .clone()
    }

    /// The runner's last check of that login with Anthropic, as its last hello
    /// said it.
    pub fn probe_now(&self) -> Option<LoginProbe> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .probe
            .clone()
    }

    fn open(self: &Arc<Self>, req: StageRequest) -> Proc {
        let (out_tx, out_rx) = ChanReader::pair();
        let (err_tx, err_rx) = ChanReader::pair();
        let (stdin_tx, mut stdin_rx) = tokio::io::duplex(CHUNK);
        let (write_tx, mut write_rx) = mpsc::unbounded_channel::<String>();
        let (exit_tx, exit_rx) = oneshot::channel::<Option<i32>>();
        let (destroy_tx, mut destroy_rx) = watch::channel(false);

        let done = Arc::new(AtomicBool::new(false));
        let killing = Arc::new(AtomicBool::new(false));
        let proc_fence = Arc::new(Mutex::new(None::<String>));

        // Queue the initial request before anything can send stdin or kill frames.
        let _ = write_tx.send(encode_request(&req));

        // Bridge `stdin` bytes into base64 `in` frames, then `eof` on shutdown/drop.
        let stdin_write_tx = write_tx.clone();
        let stdin_done = done.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; CHUNK];
            loop {
                match stdin_rx.read(&mut buf).await {
                    Ok(0) => {
                        if !stdin_done.load(Ordering::SeqCst) {
                            let _ = stdin_write_tx.send(encode_frame(&StageFrame::Eof));
                        }
                        break;
                    }
                    Ok(n) => {
                        if stdin_done.load(Ordering::SeqCst) {
                            break;
                        }
                        let _ = stdin_write_tx.send(encode_frame(&StageFrame::In {
                            d: to_b64(&buf[..n]),
                        }));
                    }
                    Err(_) => break,
                }
            }
        });

        let client = self.clone();
        let socket = self.socket.clone();
        let task_done = done.clone();
        let task_fence = proc_fence.clone();
        let task_destroy = destroy_tx.clone();
        tokio::spawn(async move {
            let stream = match UnixStream::connect(&socket).await {
                Ok(s) => s,
                Err(e) => {
                    let _ = err_tx.send(format!("{STAGE_AWAY}: {e}\n").into_bytes());
                    task_done.store(true, Ordering::SeqCst);
                    drop(out_tx);
                    drop(err_tx);
                    let _ = exit_tx.send(Some(AWAY));
                    return;
                }
            };
            let (mut reader, mut writer) = stream.into_split();
            let mut destroy_w = destroy_rx.clone();
            let writer_task = tokio::spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        stopped = wait_true(&mut destroy_w) => {
                            if stopped {
                                break;
                            }
                        }
                        msg = write_rx.recv() => {
                            let Some(line) = msg else { break; };
                            if writer.write_all(line.as_bytes()).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            });

            let mut splitter = LineSplitter::default();
            let mut buf = [0u8; 16 * 1024];
            let mut final_code: Option<i32> = None;

            'read: loop {
                let n = tokio::select! {
                    biased;
                    stopped = wait_true(&mut destroy_rx) => {
                        if stopped {
                            break 'read;
                        }
                        continue;
                    }
                    res = reader.read(&mut buf) => match res {
                        Ok(0) => break 'read,
                        Ok(n) => n,
                        Err(e) => {
                            let _ = err_tx.send(format!("{STAGE_AWAY}: {e}\n").into_bytes());
                            final_code = Some(AWAY);
                            break 'read;
                        }
                    }
                };
                for line in splitter.push(&buf[..n]) {
                    let Some(WireMessage::Frame(f)) = parse_frame(&line) else {
                        continue;
                    };
                    match f {
                        StageFrame::Out { d } => {
                            if let Some(bytes) = from_b64(&d) {
                                let _ = out_tx.send(bytes);
                            }
                        }
                        StageFrame::Err { d } => {
                            if let Some(bytes) = from_b64(&d) {
                                let _ = err_tx.send(bytes);
                            }
                        }
                        StageFrame::Exit { code } => {
                            final_code = code;
                            break 'read;
                        }
                        StageFrame::Refused { reason, fenced } => {
                            if let Some(f) = fenced {
                                *task_fence.lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some(reason.clone());
                                let mut st = client.state.lock().unwrap_or_else(|e| e.into_inner());
                                st.fence = Some(FenceNow {
                                    fenced: match f {
                                        RefusedFenced::False => Fenced::False,
                                        RefusedFenced::Unchecked => Fenced::Unchecked,
                                    },
                                    reason: Some(reason.clone()),
                                });
                            }
                            let _ = err_tx.send(format!("{reason}\n").into_bytes());
                            final_code = Some(REFUSED);
                            break 'read;
                        }
                        _ => {}
                    }
                }
            }

            task_done.store(true, Ordering::SeqCst);
            let _ = task_destroy.send(true);
            drop(out_tx);
            drop(err_tx);
            writer_task.abort();
            let _ = exit_tx.send(final_code);
        });

        let kill_done = done;
        let kill_flag = killing;
        let kill_write_tx = write_tx;
        let kill_destroy = destroy_tx;
        let kill: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if kill_done.load(Ordering::SeqCst) || kill_flag.swap(true, Ordering::SeqCst) {
                return;
            }
            let _ = kill_write_tx.send(encode_frame(&StageFrame::Kill));
            let d = kill_done.clone();
            let destroy = kill_destroy.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(KILL_GRACE_MS)).await;
                if !d.load(Ordering::SeqCst) {
                    let _ = destroy.send(true);
                }
            });
        });

        let exited: BoxFut<Option<i32>> = Box::pin(async move { exit_rx.await.unwrap_or(None) });

        Proc {
            stdin: Some(Box::pin(stdin_tx)),
            stdout: Some(Box::pin(out_rx)),
            stderr: Some(Box::pin(err_rx)),
            exited,
            kill,
            fence_refusal: Some(proc_fence),
        }
    }

    /// A check: runs the command to its end or the timeout, then code, stdout
    /// and stderr; 126 for a refusal and 127 when the runner is not answering;
    /// `unfenced` holds the runner's words when it refused for its fence.
    pub async fn exec(
        self: &Arc<Self>,
        argv: &[String],
        cwd: &str,
        env: &Env,
        timeout_ms: u64,
        signal: Option<AbortSignal>,
    ) -> StageExecResult {
        let p = self.open(StageRequest::Spawn {
            argv: argv.to_vec(),
            cwd: cwd.to_string(),
            env: env.clone(),
        });
        self.collect(p, timeout_ms, None, signal).await
    }

    /// Canopy's own git in a seed's top folder, run by the runner as the stage
    /// user. `away` holds why it did not run at all.
    pub async fn git(
        self: &Arc<Self>,
        seed: &str,
        args: &[String],
        env: &Env,
        timeout_ms: u64,
    ) -> StageGitResult {
        self.git_out(seed, args, env, timeout_ms, None).await
    }

    /// `git`, with stdout streamed into `file` (a bundle, which is bytes, not
    /// text); the result's stdout is empty.
    pub async fn git_to_file(
        self: &Arc<Self>,
        seed: &str,
        args: &[String],
        file: &str,
        env: &Env,
        timeout_ms: u64,
    ) -> StageGitResult {
        self.git_out(seed, args, env, timeout_ms, Some(file)).await
    }

    async fn git_out(
        self: &Arc<Self>,
        seed: &str,
        args: &[String],
        env: &Env,
        timeout_ms: u64,
        file: Option<&str>,
    ) -> StageGitResult {
        let p = self.open(StageRequest::Git {
            seed: seed.to_string(),
            args: args.to_vec(),
            env: env.clone(),
        });
        let r = self.collect(p, timeout_ms, file, None).await;
        let away = r.unfenced.or_else(|| {
            (r.code == AWAY && r.stderr.starts_with(STAGE_AWAY))
                .then(|| r.stderr.trim().to_string())
        });
        StageGitResult {
            code: r.code,
            stdout: r.stdout,
            stderr: r.stderr,
            away,
        }
    }

    async fn collect(
        &self,
        mut p: Proc,
        timeout_ms: u64,
        file: Option<&str>,
        signal: Option<AbortSignal>,
    ) -> StageExecResult {
        // Close stdin immediately so the child sees EOF.
        drop(p.stdin.take());

        let timed_out = Arc::new(AtomicBool::new(false));
        let kill_for_timeout = p.kill.clone();
        let to_flag = timed_out.clone();
        let timer_handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(timeout_ms)).await;
            to_flag.store(true, Ordering::SeqCst);
            (kill_for_timeout)();
        });

        let abort_handle = signal.map(|sig| {
            let kill_for_abort = p.kill.clone();
            tokio::spawn(async move {
                if sig.aborted() {
                    (kill_for_abort)();
                    return;
                }
                sig.wait().await;
                (kill_for_abort)();
            })
        });

        let fence_slot = p.fence_refusal.clone();
        let mut stdout_r = p.stdout.take();
        let mut stderr_r = p.stderr.take();
        let exited_fut = p.exited;
        let file_path = file.map(String::from);

        let out_fut = async move {
            let Some(mut r) = stdout_r.take() else {
                return Ok(String::new());
            };
            if let Some(dest) = file_path {
                let mut f = tokio::fs::File::create(dest).await?;
                tokio::io::copy(&mut r, &mut f).await?;
                f.flush().await?;
                Ok(String::new())
            } else {
                let mut bytes = Vec::new();
                r.read_to_end(&mut bytes).await?;
                Ok::<_, std::io::Error>(String::from_utf8_lossy(&bytes).into_owned())
            }
        };

        let err_fut = async move {
            let Some(mut r) = stderr_r.take() else {
                return String::new();
            };
            let mut bytes = Vec::new();
            let _ = r.read_to_end(&mut bytes).await;
            String::from_utf8_lossy(&bytes).into_owned()
        };

        let (stdout, stderr, code) = tokio::join!(out_fut, err_fut, exited_fut);
        timer_handle.abort();
        if let Some(h) = abort_handle {
            h.abort();
        }
        let said = if timed_out.load(Ordering::SeqCst) {
            format!("{stderr}timed out after {timeout_ms} ms\n")
        } else {
            stderr
        };
        let unfenced = fence_slot
            .as_ref()
            .and_then(|s| s.lock().unwrap_or_else(|e| e.into_inner()).clone());

        let stdout = match stdout {
            Ok(stdout) => stdout,
            Err(e) => {
                return StageExecResult {
                    code: 1,
                    stdout: String::new(),
                    stderr: format!("{said}{e}"),
                    unfenced,
                };
            }
        };
        StageExecResult {
            code: code.unwrap_or(KILLED),
            stdout,
            stderr: said,
            unfenced,
        }
    }

    async fn ask<T, F>(&self, req: StageRequest, mut pick: F, timeout_ms: u64) -> Option<T>
    where
        F: FnMut(StageFrame) -> Option<T>,
    {
        let work = async {
            let mut stream = UnixStream::connect(&self.socket).await.ok()?;
            stream
                .write_all(encode_request(&req).as_bytes())
                .await
                .ok()?;
            let mut splitter = LineSplitter::default();
            let mut buf = [0u8; 8192];
            loop {
                let n = stream.read(&mut buf).await.ok()?;
                if n == 0 {
                    return None;
                }
                for line in splitter.push(&buf[..n]) {
                    let Some(WireMessage::Frame(f)) = parse_frame(&line) else {
                        continue;
                    };
                    if matches!(f, StageFrame::Refused { .. }) {
                        return None;
                    }
                    if let Some(v) = pick(f) {
                        return Some(v);
                    }
                }
            }
        };
        tokio::time::timeout(Duration::from_millis(timeout_ms), work)
            .await
            .ok()
            .flatten()
    }

    /// The harnesses the runner can start, or None when it is not answering.
    pub async fn hello(self: &Arc<Self>, timeout_ms: Option<u64>) -> Option<Vec<String>> {
        let asked = self.next_hello.fetch_add(1, Ordering::SeqCst);
        let answer = self
            .ask(
                StageRequest::Hello,
                |f| match f {
                    StageFrame::Hello {
                        harnesses,
                        fenced,
                        reason,
                        claude,
                        probe,
                    } => Some((harnesses, FenceNow { fenced, reason }, claude, probe)),
                    _ => None,
                },
                timeout_ms.unwrap_or(HELLO_TIMEOUT_MS),
            )
            .await;

        let (result, callbacks) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if asked < st.applied {
                // A hello asked after this one has already answered: it saw
                // the runner later, so its word stands. A beat's hello sent
                // just before the runner stopped must not bring it back
                // after a newer hello found it gone. This one's own answer
                // is still what it returns.
                return answer.map(|(harnesses, ..)| harnesses);
            }
            st.applied = asked;
            let now = answer.is_some();
            if let Some((harnesses, fence, claude, probe)) = answer {
                st.last = Some(harnesses.clone());
                st.fence = Some(fence);
                st.claude = claude;
                st.probe = probe;
            } else {
                st.last = None;
                st.fence = None;
                st.claude = None;
                st.probe = None;
            }
            let mut cbs: Vec<(u64, Arc<dyn Fn() + Send + Sync>)> = Vec::new();
            for w in &mut st.watchers {
                let back = now && !w.up;
                let gone = !now && w.up;
                w.up = now;
                if back && let Some(f) = &w.on_up {
                    cbs.push((w.id, f.clone()));
                }
                if gone && let Some(f) = &w.on_down {
                    cbs.push((w.id, f.clone()));
                }
                if now && let Some(f) = &w.on_answer {
                    cbs.push((w.id, f.clone()));
                }
            }
            (st.last.clone(), cbs)
        };

        if !callbacks.is_empty() {
            let client = self.clone();
            tokio::spawn(async move {
                for (id, f) in callbacks {
                    let still_there = client
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .watchers
                        .iter()
                        .any(|w| w.id == id);
                    if !still_there {
                        continue;
                    }
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        f();
                    }));
                }
            });
        }

        result
    }

    /// Whether any process in the stages container has its cwd in the seed;
    /// None when the runner refused the path or did not answer.
    pub async fn busy(&self, seed: &str, timeout_ms: Option<u64>) -> Option<bool> {
        self.ask(
            StageRequest::Busy {
                seed: seed.to_string(),
            },
            |f| match f {
                StageFrame::Busy { busy } => Some(busy),
                _ => None,
            },
            timeout_ms.unwrap_or(BUSY_TIMEOUT_MS),
        )
        .await
    }

    /// A hello now and every `every_ms`, one at a time. Every hello tells the
    /// listeners: `on_up` on the first answer and each answer after a miss,
    /// `on_down` on each miss after an answer, `on_answer` on every answer.
    pub fn watch(
        self: &Arc<Self>,
        every_ms: u64,
        on_up: Option<Arc<dyn Fn() + Send + Sync>>,
        on_down: Option<Arc<dyn Fn() + Send + Sync>>,
        on_answer: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> WatchStop {
        let id = self.next_watcher.fetch_add(1, Ordering::SeqCst);
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.watchers.push(Watcher {
                id,
                up: false,
                on_up,
                on_down,
                on_answer,
            });
        }

        let (stop_tx, mut stop_rx) = watch::channel(false);
        let client = self.clone();
        tokio::spawn(async move {
            let period = Duration::from_millis(every_ms.max(1));
            let mut interval = tokio::time::interval(period);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    biased;
                    stopped = wait_true(&mut stop_rx) => {
                        if stopped {
                            break;
                        }
                    }
                    _ = interval.tick() => {
                        let active = client
                            .state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .watchers
                            .iter()
                            .any(|w| w.id == id);
                        if !active {
                            break;
                        }
                        let _ = client.hello(None).await;
                    }
                }
            }
        });

        let client_stop = self.clone();
        WatchStop {
            stop: Arc::new(move || {
                {
                    let mut st = client_stop.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.watchers.retain(|w| w.id != id);
                }
                let _ = stop_tx.send(true);
            }),
        }
    }
}

pub type CoversFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// `seedGitThrough()`: routes canopy's git in a seed through the stage runner.
pub fn seed_git_through(
    client: Arc<dyn Fn() -> Option<Arc<StageClient>> + Send + Sync>,
    why: Arc<dyn Fn() -> String + Send + Sync>,
    roots: Arc<dyn Fn() -> Vec<String> + Send + Sync>,
    covers: Option<CoversFn>,
) -> Arc<dyn SeedGitHook> {
    struct Hook {
        client: Arc<dyn Fn() -> Option<Arc<StageClient>> + Send + Sync>,
        why: Arc<dyn Fn() -> String + Send + Sync>,
        roots: Arc<dyn Fn() -> Vec<String> + Send + Sync>,
        covers: Option<CoversFn>,
    }

    impl SeedGitHook for Hook {
        fn covers(&self, path: &str) -> bool {
            self.covers.as_ref().is_none_or(|f| f(path))
        }

        fn run(
            &self,
            path: String,
            args: Vec<String>,
            timeout_ms: u64,
            env: Vec<(String, String)>,
        ) -> Pin<Box<dyn Future<Output = ExecResult> + Send>> {
            self.call(path, args, None, timeout_ms, env)
        }

        fn to_file(
            &self,
            path: String,
            args: Vec<String>,
            file: String,
            timeout_ms: u64,
            env: Env,
        ) -> Pin<Box<dyn Future<Output = ExecResult> + Send>> {
            self.call(path, args, Some(file), timeout_ms, env)
        }
    }

    impl Hook {
        fn call(
            &self,
            path: String,
            args: Vec<String>,
            file: Option<String>,
            timeout_ms: u64,
            env: Env,
        ) -> Pin<Box<dyn Future<Output = ExecResult> + Send>> {
            let client = (self.client)();
            let why = self.why.clone();
            let roots = (self.roots)();
            Box::pin(async move {
                let Some(c) = client else {
                    return ExecResult::fail(128, format!("{SEED_AWAY}: {}", why()));
                };
                let Some(top) = seed_top_of(&path, &roots) else {
                    return ExecResult::fail(128, format!("{path} is not in a seed"));
                };
                let rel = relative(&top, &path);
                let full = if rel.is_empty() {
                    args
                } else {
                    let mut v = Vec::with_capacity(args.len() + 2);
                    v.push("-C".into());
                    v.push(rel);
                    v.extend(args);
                    v
                };
                let r = c
                    .git_out(&top, &full, &env, timeout_ms, file.as_deref())
                    .await;
                if let Some(away) = r.away {
                    ExecResult::fail(128, format!("{SEED_AWAY}: {away}"))
                } else {
                    ExecResult {
                        code: r.code,
                        stdout: r.stdout,
                        stderr: r.stderr,
                    }
                }
            })
        }
    }

    Arc::new(Hook {
        client,
        why,
        roots,
        covers,
    })
}

/// How a hold on a seed came out by the end of its wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuietWord {
    Quiet,
    Away,
    Busy,
}

/// A hold on a seed until the stage runner says nothing runs there.
#[derive(Clone)]
pub struct QuietHold {
    settled_rx: watch::Receiver<Option<QuietWord>>,
    released_rx: watch::Receiver<bool>,
    cancel_fn: Arc<dyn Fn() + Send + Sync>,
}

impl QuietHold {
    /// Within `wait`: what the stage runner said by then.
    pub async fn settled(&self) -> QuietWord {
        let mut rx = self.settled_rx.clone();
        loop {
            if let Some(w) = *rx.borrow() {
                return w;
            }
            if rx.changed().await.is_err() {
                return QuietWord::Quiet;
            }
        }
    }

    /// Once the runner says no, or stops answering: until then canopy keeps
    /// the seeds busy and reads none of them.
    pub async fn released(&self) {
        let mut rx = self.released_rx.clone();
        let _ = rx.wait_for(|v| *v).await;
    }

    /// Lets go at once, for a server stopping.
    pub fn cancel(&self) {
        (self.cancel_fn)();
    }
}

/// `holdQuiet()`: asks the stage runner whether anything still runs in `seed`
/// until it says no.
pub fn hold_quiet(
    client: Arc<StageClient>,
    seed: impl Into<String>,
    wait_ms: u64,
    label: impl Into<String>,
    poll_ms: Option<u64>,
    repoll_ms: Option<u64>,
) -> QuietHold {
    let seed = seed.into();
    let label = label.into();
    let poll = poll_ms.unwrap_or(HOLD_POLL_MS);
    let repoll = repoll_ms.unwrap_or(HOLD_REPOLL_MS);

    let (settled_tx, settled_rx) = watch::channel(None::<QuietWord>);
    let (released_tx, released_rx) = watch::channel(false);
    let (cancel_tx, mut cancel_rx) = watch::channel(false);

    let cancel_settled = settled_tx.clone();
    let cancel_released = released_tx.clone();
    let cancel_signal = cancel_tx.clone();
    let cancel_fn: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = cancel_signal.send(true);
        cancel_settled.send_if_modified(|w| {
            if w.is_none() {
                *w = Some(QuietWord::Quiet);
                true
            } else {
                false
            }
        });
        cancel_released.send_replace(true);
    });

    tokio::spawn(async move {
        let start = Instant::now();
        let mut word: Option<QuietWord> = None;

        let say = |word: &mut Option<QuietWord>, w: QuietWord| {
            if word.is_some() {
                return;
            }
            *word = Some(w);
            settled_tx.send_if_modified(|slot| {
                if slot.is_none() {
                    *slot = Some(w);
                    true
                } else {
                    false
                }
            });
        };

        loop {
            if *cancel_rx.borrow() {
                break;
            }
            let held = start.elapsed().as_millis() as u64;
            if word.is_none() && held >= wait_ms {
                eprintln!(
                    "{label}: {seed} still has a process in it {wait_ms} ms after the run's own ended; every seed stays busy until it has none"
                );
                say(&mut word, QuietWord::Busy);
            }
            let timeout = if word.is_none() {
                Some(wait_ms.saturating_sub(held).max(1))
            } else {
                None
            };
            let busy = tokio::select! {
                biased;
                stopped = wait_true(&mut cancel_rx) => {
                    if stopped {
                        break;
                    }
                    continue;
                }
                b = client.busy(&seed, timeout) => b,
            };
            if *cancel_rx.borrow() {
                break;
            }
            match busy {
                Some(false) => {
                    say(&mut word, QuietWord::Quiet);
                    break;
                }
                None => {
                    eprintln!(
                        "{label}: the stage runner did not say whether {seed} is quiet; taking it as quiet"
                    );
                    say(&mut word, QuietWord::Away);
                    break;
                }
                Some(true) => {
                    let next = if word.is_none() {
                        let elapsed = start.elapsed().as_millis() as u64;
                        poll.min(wait_ms.saturating_sub(elapsed))
                    } else {
                        repoll
                    };
                    if next > 0 {
                        tokio::select! {
                            biased;
                            stopped = wait_true(&mut cancel_rx) => {
                                if stopped {
                                    break;
                                }
                            }
                            _ = tokio::time::sleep(Duration::from_millis(next)) => {}
                        }
                    }
                }
            }
        }
        released_tx.send_replace(true);
    });

    QuietHold {
        settled_rx,
        released_rx,
        cancel_fn,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::process::Stdio;
    use tokio::net::UnixListener;

    use crate::seedgit::SEED_GIT_FLAGS;
    use crate::stagewire::{ProbeSaid, request_refusal};

    pub(crate) struct FakeRunnerState {
        pub(crate) root: String,
        pub(crate) harnesses: Vec<String>,
        pub(crate) fenced: Fenced,
        pub(crate) reason: Option<String>,
        pub(crate) claude: Option<StageLogin>,
        pub(crate) probe: Option<LoginProbe>,
        pub(crate) live_by_seed: HashMap<String, usize>,
    }

    /// Minimal in-process stage runner speaking the exact wire protocol for
    /// unit tests without invoking Bun.
    pub(crate) async fn start_fake_runner(
        socket: &str,
        state: FakeRunnerState,
    ) -> (Arc<Mutex<FakeRunnerState>>, watch::Sender<bool>) {
        let _ = std::fs::remove_file(socket);
        let listener = UnixListener::bind(socket).unwrap();
        let (stop_tx, mut stop_rx) = watch::channel(false);
        let state = Arc::new(Mutex::new(state));
        let st = state.clone();
        let sock_path = socket.to_string();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    stopped = wait_true(&mut stop_rx) => {
                        if stopped {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { break; };
                        let st = st.clone();
                        tokio::spawn(serve_conn(stream, st));
                    }
                }
            }
            let _ = std::fs::remove_file(&sock_path);
        });
        (state, stop_tx)
    }

    fn seed_inside(root: &str, path: &str) -> bool {
        let prefix = format!("{}/", root.trim_end_matches('/'));
        path.starts_with(&prefix) && !path[prefix.len()..].is_empty()
    }

    async fn serve_conn(stream: UnixStream, state: Arc<Mutex<FakeRunnerState>>) {
        let (mut reader, mut writer) = stream.into_split();
        let mut splitter = LineSplitter::default();
        let mut buf = [0u8; 16 * 1024];
        let mut pending_lines: Vec<String> = Vec::new();

        let first = loop {
            if !pending_lines.is_empty() {
                break pending_lines.remove(0);
            }
            let Ok(n) = reader.read(&mut buf).await else {
                return;
            };
            if n == 0 {
                return;
            }
            pending_lines.extend(splitter.push(&buf[..n]));
        };

        let Some(WireMessage::Request(req)) = parse_frame(&first) else {
            return;
        };

        if let Some(why) = request_refusal(&req) {
            let _ = writer
                .write_all(
                    encode_frame(&StageFrame::Refused {
                        reason: why,
                        fenced: None,
                    })
                    .as_bytes(),
                )
                .await;
            return;
        }

        match req {
            StageRequest::Hello => {
                let frame = {
                    let s = state.lock().unwrap();
                    StageFrame::Hello {
                        harnesses: s.harnesses.clone(),
                        fenced: s.fenced,
                        reason: s.reason.clone(),
                        claude: s.claude.clone(),
                        probe: s.probe.clone(),
                    }
                };
                let _ = writer.write_all(encode_frame(&frame).as_bytes()).await;
            }
            StageRequest::Busy { seed } => {
                let (ok, busy) = {
                    let s = state.lock().unwrap();
                    let inside = seed_inside(&s.root, &seed);
                    let busy = s.live_by_seed.get(&seed).copied().unwrap_or(0) > 0;
                    (inside, busy)
                };
                if !ok {
                    let _ = writer
                        .write_all(
                            encode_frame(&StageFrame::Refused {
                                reason: "not a seed".into(),
                                fenced: None,
                            })
                            .as_bytes(),
                        )
                        .await;
                    return;
                }
                let _ = writer
                    .write_all(encode_frame(&StageFrame::Busy { busy }).as_bytes())
                    .await;
            }
            StageRequest::Spawn { argv, cwd, env } => {
                let (root, fenced, reason) = {
                    let s = state.lock().unwrap();
                    (s.root.clone(), s.fenced, s.reason.clone())
                };
                if fenced != Fenced::True {
                    let f = match fenced {
                        Fenced::False => RefusedFenced::False,
                        _ => RefusedFenced::Unchecked,
                    };
                    let _ = writer
                        .write_all(
                            encode_frame(&StageFrame::Refused {
                                reason: reason.unwrap_or_else(|| "unfenced".into()),
                                fenced: Some(f),
                            })
                            .as_bytes(),
                        )
                        .await;
                    return;
                }
                if !seed_inside(&root, &cwd) {
                    let _ = writer
                        .write_all(
                            encode_frame(&StageFrame::Refused {
                                reason: format!("{cwd} is not a seed"),
                                fenced: None,
                            })
                            .as_bytes(),
                        )
                        .await;
                    return;
                }
                let mut cmd = tokio::process::Command::new(&argv[0]);
                cmd.args(&argv[1..])
                    .current_dir(&cwd)
                    .envs(env)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                let Ok(mut child) = cmd.spawn() else {
                    return;
                };
                {
                    let mut s = state.lock().unwrap();
                    *s.live_by_seed.entry(cwd.clone()).or_insert(0) += 1;
                }
                run_child(&mut child, reader, writer, splitter, pending_lines).await;
                {
                    let mut s = state.lock().unwrap();
                    if let Some(c) = s.live_by_seed.get_mut(&cwd) {
                        *c = c.saturating_sub(1);
                    }
                }
            }
            StageRequest::Git { seed, args, env } => {
                let (root, fenced, reason) = {
                    let s = state.lock().unwrap();
                    (s.root.clone(), s.fenced, s.reason.clone())
                };
                if fenced != Fenced::True {
                    let f = match fenced {
                        Fenced::False => RefusedFenced::False,
                        _ => RefusedFenced::Unchecked,
                    };
                    let _ = writer
                        .write_all(
                            encode_frame(&StageFrame::Refused {
                                reason: reason.unwrap_or_else(|| "unfenced".into()),
                                fenced: Some(f),
                            })
                            .as_bytes(),
                        )
                        .await;
                    return;
                }
                if !seed_inside(&root, &seed) {
                    let _ = writer
                        .write_all(
                            encode_frame(&StageFrame::Refused {
                                reason: format!("{seed} is not a seed"),
                                fenced: None,
                            })
                            .as_bytes(),
                        )
                        .await;
                    return;
                }
                let mut cmd = tokio::process::Command::new("git");
                cmd.args(SEED_GIT_FLAGS)
                    .args(["-C", &seed])
                    .args(&args)
                    .envs(env)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                let Ok(mut child) = cmd.spawn() else {
                    return;
                };
                run_child(&mut child, reader, writer, splitter, pending_lines).await;
            }
        }
    }

    async fn run_child(
        child: &mut tokio::process::Child,
        mut reader: tokio::net::unix::OwnedReadHalf,
        mut writer: tokio::net::unix::OwnedWriteHalf,
        mut splitter: LineSplitter,
        pending_lines: Vec<String>,
    ) {
        let mut child_stdin = child.stdin.take();
        let mut child_stdout = child.stdout.take().unwrap();
        let mut child_stderr = child.stderr.take().unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();

        let out_tx = tx.clone();
        let out_task = tokio::spawn(async move {
            let mut b = vec![0u8; CHUNK];
            loop {
                match child_stdout.read(&mut b).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let _ = out_tx.send(encode_frame(&StageFrame::Out { d: to_b64(&b[..n]) }));
                    }
                }
            }
        });
        let err_tx = tx.clone();
        let err_task = tokio::spawn(async move {
            let mut b = vec![0u8; CHUNK];
            loop {
                match child_stderr.read(&mut b).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let _ = err_tx.send(encode_frame(&StageFrame::Err { d: to_b64(&b[..n]) }));
                    }
                }
            }
        });

        let writer_task = tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                if writer.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
        });

        let (kill_tx, mut kill_rx) = oneshot::channel::<()>();
        let in_task = tokio::spawn(async move {
            let mut kill_tx = Some(kill_tx);
            for line in pending_lines {
                if let Some(WireMessage::Frame(f)) = parse_frame(&line) {
                    match f {
                        StageFrame::In { d } => {
                            if let (Some(bytes), Some(stdin)) = (from_b64(&d), child_stdin.as_mut())
                            {
                                let _ = stdin.write_all(&bytes).await;
                            }
                        }
                        StageFrame::Eof => {
                            child_stdin = None;
                        }
                        StageFrame::Kill => {
                            if let Some(k) = kill_tx.take() {
                                let _ = k.send(());
                            }
                            return;
                        }
                        _ => {}
                    }
                }
            }
            let mut b = [0u8; 16 * 1024];
            loop {
                match reader.read(&mut b).await {
                    Ok(0) | Err(_) => {
                        if let Some(k) = kill_tx.take() {
                            let _ = k.send(());
                        }
                        return;
                    }
                    Ok(n) => {
                        for line in splitter.push(&b[..n]) {
                            if let Some(WireMessage::Frame(f)) = parse_frame(&line) {
                                match f {
                                    StageFrame::In { d } => {
                                        if let (Some(bytes), Some(stdin)) =
                                            (from_b64(&d), child_stdin.as_mut())
                                        {
                                            let _ = stdin.write_all(&bytes).await;
                                        }
                                    }
                                    StageFrame::Eof => {
                                        child_stdin = None;
                                    }
                                    StageFrame::Kill => {
                                        if let Some(k) = kill_tx.take() {
                                            let _ = k.send(());
                                        }
                                        return;
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
            }
        });

        let status = tokio::select! {
            st = child.wait() => st.ok(),
            _ = &mut kill_rx => {
                let _ = child.kill().await;
                child.wait().await.ok()
            }
        };
        in_task.abort();
        let _ = tokio::join!(out_task, err_task);
        let code = status.and_then(|s| s.code());
        let _ = tx.send(encode_frame(&StageFrame::Exit { code }));
        drop(tx);
        let _ = writer_task.await;
    }

    pub(crate) fn fenced_state(root: &str) -> FakeRunnerState {
        FakeRunnerState {
            root: root.into(),
            harnesses: vec!["claude".into(), "codex".into()],
            fenced: Fenced::True,
            reason: None,
            claude: None,
            probe: None,
            live_by_seed: HashMap::new(),
        }
    }

    async fn read_all(r: Option<Pin<Box<dyn AsyncRead + Send>>>) -> String {
        let Some(mut r) = r else {
            return String::new();
        };
        let mut buf = Vec::new();
        r.read_to_end(&mut buf).await.unwrap();
        String::from_utf8_lossy(&buf).into_owned()
    }

    async fn until(mut ok: impl FnMut() -> bool, ms: u64) {
        let end = Instant::now() + Duration::from_millis(ms);
        while !ok() && Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// A hello asked before the runner went away that answers after a newer
    /// hello found it gone leaves the client away: the newer word stands.
    #[tokio::test]
    async fn an_older_hello_that_answers_late_never_brings_the_runner_back() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = format!("{}/s.sock", tmp.path().display());
        let listener = UnixListener::bind(&sock).unwrap();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
        // the runner takes the first hello and holds its answer
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (mut reader, mut writer) = stream.into_split();
            let mut buf = [0u8; 4096];
            let _ = reader.read(&mut buf).await.unwrap();
            let _ = release_rx.await;
            let frame = StageFrame::Hello {
                harnesses: vec!["claude".into()],
                fenced: Fenced::True,
                reason: None,
                claude: None,
                probe: None,
            };
            writer
                .write_all(encode_frame(&frame).as_bytes())
                .await
                .unwrap();
            let _ = reader.read(&mut buf).await;
        });
        let client = StageClient::new(&sock);
        let older = tokio::spawn({
            let client = client.clone();
            async move { client.hello(Some(5_000)).await }
        });
        // the older hello is in: the runner stops listening, and a newer
        // hello finds it gone
        let deadline = Instant::now() + Duration::from_secs(5);
        while client.next_hello.load(Ordering::SeqCst) < 2 {
            assert!(Instant::now() < deadline, "the older hello never asked");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        std::fs::remove_file(&sock).unwrap();
        assert_eq!(client.hello(Some(1_000)).await, None);
        assert_eq!(client.harnesses_now(), None);
        release_tx.send(()).unwrap();
        // the older hello still returns what it heard, and changes nothing
        assert_eq!(older.await.unwrap(), Some(vec!["claude".to_string()]));
        assert_eq!(client.harnesses_now(), None);
        server.abort();
    }

    /// The run's or check's question after its process ended: a hello of its
    /// own that answers "here" late, after a newer hello found the runner
    /// gone, still confirms it away.
    #[tokio::test]
    async fn a_late_here_never_hides_a_newer_gone_from_the_away_check() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = format!("{}/s.sock", tmp.path().display());
        let listener = UnixListener::bind(&sock).unwrap();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (mut reader, mut writer) = stream.into_split();
            let mut buf = [0u8; 4096];
            let _ = reader.read(&mut buf).await.unwrap();
            let _ = release_rx.await;
            let frame = StageFrame::Hello {
                harnesses: vec!["claude".into()],
                fenced: Fenced::True,
                reason: None,
                claude: None,
                probe: None,
            };
            writer
                .write_all(encode_frame(&frame).as_bytes())
                .await
                .unwrap();
            let _ = reader.read(&mut buf).await;
        });
        let client = StageClient::new(&sock);
        let asking = tokio::spawn({
            let client = client.clone();
            async move { client.away_confirmed().await }
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while client.next_hello.load(Ordering::SeqCst) < 2 {
            assert!(Instant::now() < deadline, "the run's hello never asked");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        std::fs::remove_file(&sock).unwrap();
        assert_eq!(client.hello(Some(1_000)).await, None);
        release_tx.send(()).unwrap();
        assert!(asking.await.unwrap());
        server.abort();
    }

    #[tokio::test]
    async fn exec_spawn_kill_timeout_dead_socket_git_and_busy() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(tmp.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let root = format!("{dir}/_incubator");
        let seed = format!("{root}/coin");
        std::fs::create_dir_all(&seed).unwrap();
        let sock = format!("{dir}/s.sock");
        let (_st, stop) = start_fake_runner(&sock, fenced_state(&root)).await;
        let client = StageClient::new(&sock);

        // exec runs a check and hands back code, stdout and stderr
        let r = client
            .exec(
                &[
                    "sh".into(),
                    "-c".into(),
                    "echo out; echo err >&2; exit 4".into(),
                ],
                &seed,
                &vec![],
                5000,
                None,
            )
            .await;
        assert_eq!(r.code, 4);
        assert_eq!(r.stdout, "out\n");
        assert_eq!(r.stderr, "err\n");
        assert_eq!(r.unfenced, None);

        // refusal is exit 126 with the reason
        let r = client
            .exec(
                &["sh".into(), "-c".into(), "true".into()],
                &dir,
                &vec![],
                5000,
                None,
            )
            .await;
        assert_eq!(r.code, 126);
        assert!(r.stderr.contains("not a seed"));

        // spawn: JSON line written before child reads arrives whole, 1 MB comes back byte for byte
        let line = r#"{"type":"user","message":"hi"}"#;
        let mut p = client.spawn(
            &[
                "sh".into(),
                "-c".into(),
                "head -n1; head -c 1048576 /dev/zero | tr '\\0' a".into(),
            ],
            &seed,
            &vec![],
        );
        {
            let mut stdin = p.stdin.take().unwrap();
            stdin
                .write_all(format!("{line}\n").as_bytes())
                .await
                .unwrap();
            stdin.shutdown().await.unwrap();
        }
        let out = read_all(p.stdout.take()).await;
        assert!(out.starts_with(&format!("{line}\n")));
        assert_eq!(out.len(), line.len() + 1 + 1_048_576);
        assert!(out[line.len() + 1..].bytes().all(|b| b == b'a'));
        assert_eq!(p.exited.await, Some(0));

        // JSON line longer than one 64 KiB frame goes down and comes back whole
        let big = format!(r#"{{"type":"user","message":"{}"}}"#, "é".repeat(100_000));
        let mut p = client.spawn(&["sh".into(), "-c".into(), "cat".into()], &seed, &vec![]);
        let mut stdin = p.stdin.take().unwrap();
        let big_send = format!("{big}\n");
        let write_fut = async move {
            stdin.write_all(big_send.as_bytes()).await.unwrap();
            stdin.shutdown().await.unwrap();
        };
        let ((), out, code) = tokio::join!(write_fut, read_all(p.stdout.take()), p.exited);
        assert_eq!(out, format!("{big}\n"));
        assert_eq!(code, Some(0));

        // ending stdin is not ending the connection
        let mut p = client.spawn(
            &[
                "sh".into(),
                "-c".into(),
                "cat >/dev/null; sleep 0.2; echo after".into(),
            ],
            &seed,
            &vec![],
        );
        drop(p.stdin.take());
        assert_eq!(read_all(p.stdout.take()).await, "after\n");
        assert_eq!(p.exited.await, Some(0));

        // spawn carries stderr on its own stream
        let mut p = client.spawn(
            &["sh".into(), "-c".into(), "echo oops >&2".into()],
            &seed,
            &vec![],
        );
        drop(p.stdin.take());
        assert_eq!(read_all(p.stderr.take()).await, "oops\n");
        assert_eq!(p.exited.await, Some(0));

        // kill ends a spawned process
        let p = client.spawn(
            &["sh".into(), "-c".into(), "sleep 300".into()],
            &seed,
            &vec![],
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
        (p.kill)();
        assert_ne!(p.exited.await, Some(0));

        // timeout kills and says so
        let r = client
            .exec(
                &["sh".into(), "-c".into(), "sleep 300".into()],
                &seed,
                &vec![],
                200,
                None,
            )
            .await;
        assert_ne!(r.code, 0);
        assert!(r.stderr.contains("timed out after 200 ms"));

        // dead socket is exit 127 saying runner is not answering
        let dead = StageClient::new(format!("{dir}/none.sock"));
        let r = dead
            .exec(
                &["sh".into(), "-c".into(), "true".into()],
                &seed,
                &vec![],
                2000,
                None,
            )
            .await;
        assert_eq!(r.code, 127);
        assert!(r.stderr.contains(STAGE_AWAY));
        let mut p = dead.spawn(&["sh".into()], &seed, &vec![]);
        drop(p.stdin.take());
        assert_eq!(read_all(p.stdout.take()).await, "");
        assert_eq!(p.exited.await, Some(127));

        // git runs in seed and streams binary output to file
        assert!(
            tokio::process::Command::new("git")
                .args(["init", "-q", "-b", "main"])
                .current_dir(&seed)
                .status()
                .await
                .unwrap()
                .success()
        );
        let blob: Vec<u8> = (0..(1024 * 1024))
            .map(|i| ((i * 131 + 7) % 256) as u8)
            .collect();
        std::fs::write(format!("{seed}/blob.bin"), &blob).unwrap();
        assert!(
            tokio::process::Command::new("git")
                .args(["add", "blob.bin"])
                .current_dir(&seed)
                .status()
                .await
                .unwrap()
                .success()
        );
        let env: Env = vec![
            ("GIT_AUTHOR_NAME".into(), "canopy".into()),
            ("GIT_AUTHOR_EMAIL".into(), "c@x".into()),
            ("GIT_COMMITTER_NAME".into(), "canopy".into()),
            ("GIT_COMMITTER_EMAIL".into(), "c@x".into()),
        ];
        let made = client
            .git(
                &seed,
                &["commit".into(), "-q".into(), "-m".into(), "one".into()],
                &env,
                10_000,
            )
            .await;
        assert_eq!(made.code, 0);
        assert_eq!(made.away, None);
        let log = client
            .git(
                &seed,
                &["log".into(), "--format=%an %s".into()],
                &vec![],
                10_000,
            )
            .await;
        assert_eq!(log.stdout, "canopy one\n");
        let file = format!("{dir}/blob.out");
        let r = client
            .git_to_file(
                &seed,
                &["cat-file".into(), "blob".into(), "HEAD:blob.bin".into()],
                &file,
                &vec![],
                10_000,
            )
            .await;
        assert_eq!(r.code, 0);
        assert_eq!(std::fs::read(&file).unwrap(), blob);
        let bad = client
            .git_to_file(&seed, &["status".into()], &dir, &vec![], 5000)
            .await;
        assert_ne!(bad.code, 0, "writing git output to a directory must fail");
        // disallowed env name refused, not away
        let refused = client
            .git(
                &seed,
                &["add".into(), "-A".into()],
                &vec![("GIT_INDEX_FILE".into(), format!("{dir}/i"))],
                10_000,
            )
            .await;
        assert_eq!(refused.code, 126);
        assert_eq!(refused.away, None);

        // dead socket git is away
        let r = dead.git(&seed, &["status".into()], &vec![], 2000).await;
        assert_eq!(r.code, 127);
        assert!(r.away.as_deref().unwrap_or("").contains(STAGE_AWAY));

        // busy tracks live processes
        assert_eq!(client.busy(&seed, None).await, Some(false));
        let p = client.spawn(
            &["sh".into(), "-c".into(), "sleep 300".into()],
            &seed,
            &vec![],
        );
        until(|| true, 50).await;
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(client.busy(&seed, None).await, Some(true));
        (p.kill)();
        let _ = p.exited.await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(client.busy(&seed, None).await, Some(false));
        assert_eq!(client.busy(&dir, None).await, None);
        assert_eq!(dead.busy(&seed, Some(300)).await, None);

        let _ = stop.send(true);
    }

    #[tokio::test]
    async fn watch_up_down_answer_and_throwing_listener() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(tmp.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let root = format!("{dir}/_incubator");
        std::fs::create_dir_all(&root).unwrap();
        let sock = format!("{dir}/later.sock");
        let client = StageClient::new(&sock);

        let ups = Arc::new(AtomicU64::new(0));
        let downs = Arc::new(AtomicU64::new(0));
        let answers = Arc::new(AtomicU64::new(0));
        let u = ups.clone();
        let d = downs.clone();
        let a = answers.clone();
        let stop_watch = client.watch(
            30,
            Some(Arc::new(move || {
                u.fetch_add(1, Ordering::SeqCst);
            })),
            Some(Arc::new(move || {
                d.fetch_add(1, Ordering::SeqCst);
            })),
            Some(Arc::new(move || {
                a.fetch_add(1, Ordering::SeqCst);
            })),
        );
        tokio::time::sleep(Duration::from_millis(90)).await;
        assert_eq!(ups.load(Ordering::SeqCst), 0);
        assert_eq!(downs.load(Ordering::SeqCst), 0);
        assert_eq!(client.harnesses_now(), None);

        let (_st, stop1) = start_fake_runner(&sock, fenced_state(&root)).await;
        until(|| ups.load(Ordering::SeqCst) == 1, 2000).await;
        assert_eq!(ups.load(Ordering::SeqCst), 1);
        assert!(answers.load(Ordering::SeqCst) >= 1);
        assert!(client.harnesses_now().is_some());

        let _ = stop1.send(true);
        until(|| downs.load(Ordering::SeqCst) == 1, 2000).await;
        assert_eq!(client.harnesses_now(), None);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(downs.load(Ordering::SeqCst), 1);

        let (_st, stop2) = start_fake_runner(&sock, fenced_state(&root)).await;
        until(|| ups.load(Ordering::SeqCst) == 2, 2000).await;
        assert_eq!(ups.load(Ordering::SeqCst), 2);
        stop_watch.stop();
        let _ = stop2.send(true);
        tokio::time::sleep(Duration::from_millis(40)).await;
        let _ = client.hello(Some(200)).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(downs.load(Ordering::SeqCst), 1);

        // listener that panics does not break hello()
        let (_st, stop3) = start_fake_runner(&sock, fenced_state(&root)).await;
        let sw = client.watch(60_000, Some(Arc::new(|| panic!("boom"))), None, None);
        assert!(client.hello(None).await.is_some());
        tokio::time::sleep(Duration::from_millis(20)).await;
        sw.stop();
        let _ = stop3.send(true);
    }

    #[tokio::test]
    async fn fence_and_login_state_from_hello_and_refusals() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(tmp.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let root = format!("{dir}/_incubator");
        let seed = format!("{root}/coin");
        std::fs::create_dir_all(&seed).unwrap();

        // unfenced runner
        let sock = format!("{dir}/unfenced.sock");
        let mut st = fenced_state(&root);
        st.fenced = Fenced::Unchecked;
        st.reason = Some("the fence is unchecked: set CANOPY_FENCE_PROBE".into());
        st.claude = Some(StageLogin::Expired { until: Some(5.0) });
        st.probe = Some(LoginProbe {
            said: ProbeSaid::Refused,
            at: 100.0,
            words: Some("bad token".into()),
        });
        let (shared, stop) = start_fake_runner(&sock, st).await;
        let c = StageClient::new(&sock);
        assert!(c.hello(None).await.is_some());
        assert_eq!(
            c.fence_now(),
            Some(FenceNow {
                fenced: Fenced::Unchecked,
                reason: Some("the fence is unchecked: set CANOPY_FENCE_PROBE".into()),
            })
        );
        assert_eq!(
            c.claude_now(),
            Some(StageLogin::Expired { until: Some(5.0) })
        );
        assert_eq!(
            c.probe_now(),
            Some(LoginProbe {
                said: ProbeSaid::Refused,
                at: 100.0,
                words: Some("bad token".into()),
            })
        );

        let p = c.spawn(&["sh".into(), "-c".into(), "exit 0".into()], &seed, &vec![]);
        let slot = p.fence_refusal.clone();
        assert_eq!(p.exited.await, Some(126));
        assert_eq!(
            slot.unwrap().lock().unwrap().as_deref(),
            Some("the fence is unchecked: set CANOPY_FENCE_PROBE")
        );
        let r = c
            .exec(
                &["sh".into(), "-c".into(), "exit 0".into()],
                &seed,
                &vec![],
                5000,
                None,
            )
            .await;
        assert_eq!(r.code, 126);
        assert_eq!(
            r.unfenced.as_deref(),
            Some("the fence is unchecked: set CANOPY_FENCE_PROBE")
        );

        // flip login to token, then none
        shared.lock().unwrap().claude = Some(StageLogin::Token);
        c.hello(None).await;
        assert_eq!(c.claude_now(), Some(StageLogin::Token));
        shared.lock().unwrap().claude = None;
        c.hello(None).await;
        assert_eq!(c.claude_now(), None);

        // flip fenced -> true; a stage's own stderr that mentions the fence is NOT a fence refusal
        shared.lock().unwrap().fenced = Fenced::True;
        shared.lock().unwrap().reason = None;
        c.hello(None).await;
        assert_eq!(
            c.fence_now(),
            Some(FenceNow {
                fenced: Fenced::True,
                reason: None,
            })
        );
        let r = c
            .exec(
                &[
                    "sh".into(),
                    "-c".into(),
                    "echo 'the fence is down: x answered' >&2; exit 126".into(),
                ],
                &seed,
                &vec![],
                5000,
                None,
            )
            .await;
        assert_eq!(r.code, 126);
        assert_eq!(r.unfenced, None);

        let _ = stop.send(true);

        // old runner that omits fenced reads as unchecked
        let old_sock = format!("{dir}/old.sock");
        let listener = UnixListener::bind(&old_sock).unwrap();
        let old_task = tokio::spawn(async move {
            if let Ok((mut s, _)) = listener.accept().await {
                let mut b = [0u8; 256];
                let _ = s.read(&mut b).await;
                let _ = s
                    .write_all(b"{\"t\":\"hello\",\"harnesses\":[\"claude\"]}\n")
                    .await;
            }
        });
        let old_c = StageClient::new(&old_sock);
        assert_eq!(old_c.hello(None).await, Some(vec!["claude".into()]));
        assert_eq!(
            old_c.fence_now(),
            Some(FenceNow {
                fenced: Fenced::Unchecked,
                reason: None,
            })
        );
        let _ = old_task.await;
    }

    #[tokio::test]
    async fn hold_quiet_waits_for_seed_to_go_quiet_and_releases() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(tmp.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let root = format!("{dir}/_incubator");
        let seed = format!("{root}/coin");
        std::fs::create_dir_all(&seed).unwrap();
        let sock = format!("{dir}/hold.sock");
        let (st, stop) = start_fake_runner(&sock, fenced_state(&root)).await;
        let c = StageClient::new(&sock);

        // already quiet
        let h = hold_quiet(c.clone(), &seed, 500, "test", Some(20), Some(50));
        assert_eq!(h.settled().await, QuietWord::Quiet);
        h.released().await;

        // busy past wait -> settles Busy, then releases once no longer busy
        st.lock().unwrap().live_by_seed.insert(seed.clone(), 1);
        let h = hold_quiet(c.clone(), &seed, 80, "test", Some(20), Some(30));
        assert_eq!(h.settled().await, QuietWord::Busy);
        st.lock().unwrap().live_by_seed.insert(seed.clone(), 0);
        tokio::time::timeout(Duration::from_secs(2), h.released())
            .await
            .unwrap();

        // cancel releases immediately
        st.lock().unwrap().live_by_seed.insert(seed.clone(), 1);
        let h = hold_quiet(c.clone(), &seed, 5000, "test", Some(50), Some(50));
        h.cancel();
        assert_eq!(h.settled().await, QuietWord::Quiet);
        h.released().await;

        let _ = stop.send(true);
    }

    #[tokio::test]
    async fn seed_git_through_routes_git_and_reports_away() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(tmp.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let root = format!("{dir}/_incubator");
        let seed = format!("{root}/coin");
        std::fs::create_dir_all(&seed).unwrap();
        assert!(
            tokio::process::Command::new("git")
                .args(["init", "-q", "-b", "main"])
                .current_dir(&seed)
                .status()
                .await
                .unwrap()
                .success()
        );
        let sock = format!("{dir}/git.sock");
        let (_st, stop) = start_fake_runner(&sock, fenced_state(&root)).await;
        let client = StageClient::new(&sock);

        let r_root = root.clone();
        let hook_live = seed_git_through(
            Arc::new(move || Some(client.clone())),
            Arc::new(|| "away".into()),
            Arc::new(move || vec![r_root.clone()]),
            None,
        );
        let res = hook_live
            .run(
                seed.clone(),
                vec!["status".into(), "--porcelain".into()],
                5000,
                vec![],
            )
            .await;
        assert_eq!(res.code, 0);

        let r_root2 = root.clone();
        let hook_away = seed_git_through(
            Arc::new(|| None),
            Arc::new(|| "no runner".into()),
            Arc::new(move || vec![r_root2.clone()]),
            None,
        );
        let res = hook_away
            .run(seed.clone(), vec!["status".into()], 5000, vec![])
            .await;
        assert_eq!(res.code, 128);
        assert_eq!(res.stderr, format!("{SEED_AWAY}: no runner"));

        let _ = stop.send(true);
    }
}
