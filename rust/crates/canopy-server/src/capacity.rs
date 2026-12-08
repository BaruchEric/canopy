//! The capacity readings (`src/server/capacity.ts`): one `Capacity` per
//! harness from the harness's own CLI (Claude Code's statusline cache,
//! `codex app-server`'s `account/rateLimits/read`, `agy -p /usage`), a
//! run's stream (`on_heard`, `on_run`), the ledger and, when configured, a
//! usage endpoint; the hits and a run's count across restarts in
//! `capacity.json`, written as the TypeScript writes it; the governor's
//! `may` for the runs; and the routes and the `capacity` frame.
//!
//! The HTTP routes share the same settings, ledger and release callbacks as
//! the governor. A settings patch goes through the config store's write lock.
//!
//! The Bun server watches the statusline cache's folder; this port looks
//! at the file's size and time every second instead, and reads it within a
//! second and a fifth of a change.

use canopy_core::capacity::{
    Capacity, CapacitySettings, CapacitySource, DEFAULT_CAPACITY, Decision, FIVE_HOURS, HIT_GRACE,
    Heard, LedgerRow, Limited, READ_EVERY, READ_IDLE, Windows, decide_in, empty_capacity, fade,
    hear, hit_of_limited_in, hit_stands, info_value, kept_hit, kept_window, merge_cli, observe,
    patch_capacity, read_antigravity_usage, read_claude_status_limits, read_codex_limits,
    read_usage,
};
use canopy_core::harness::HARNESSES;
use canopy_core::pathx::{dirname, join};
use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use jiff::tz::TimeZone;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

use crate::healthstore::Clock;

/// One harness's windows read from its own CLI: None when the binary is
/// not installed (or the cache file is absent); an error's words otherwise.
pub type CliReader =
    Arc<dyn Fn(f64) -> BoxFuture<'static, Result<Option<Windows>, String>> + Send + Sync>;
/// The usage endpoint for one harness (P2), wired to nothing by the server.
pub type UsageReader =
    Arc<dyn Fn(&'static str) -> BoxFuture<'static, Result<Value, String>> + Send + Sync>;
pub type ReleaseFn = Arc<dyn Fn(String) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;
/// Ledger rows since a timestamp, in milliseconds.
pub type LedgerReader = Arc<dyn Fn(f64) -> BoxFuture<'static, Vec<LedgerRow>> + Send + Sync>;
pub type SaveSettingsFn = Arc<dyn Fn(&CapacitySettings) -> Result<(), String> + Send + Sync>;

pub const ANTIGRAVITY_USAGE_TIMEOUT: Duration = Duration::from_secs(15);
pub const CODEX_USAGE_TIMEOUT: Duration = Duration::from_secs(15);

/// `capacityFile()`
pub fn capacity_file(config_dir: &str) -> String {
    join(config_dir, "capacity.json")
}

/// `claudeRateLimitsFile()`: where Claude Code's statusline script caches
/// the latest `rate_limits`, under `CLAUDE_CONFIG_DIR` or `~/.claude`.
pub fn claude_rate_limits_file() -> String {
    let home = std::env::var("CLAUDE_CONFIG_DIR")
        .ok()
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| join(&std::env::var("HOME").unwrap_or_default(), ".claude"));
    join(&home, "cache/rate-limits.json")
}

/// `workEnv(process.env)`: the server's environment without `NODE_ENV`.
fn work_env() -> Vec<(String, String)> {
    canopy_core::term::work_env(&std::env::vars().collect::<Vec<_>>())
}

/// `os.tmpdir()`
fn tmpdir() -> String {
    std::env::var("TMPDIR")
        .ok()
        .filter(|d| !d.is_empty())
        .map(|d| {
            if d.len() > 1 {
                d.trim_end_matches('/').to_string()
            } else {
                d
            }
        })
        .unwrap_or_else(|| "/tmp".into())
}

/// `claudeStatusUsageReader()`: Claude Code's plan windows from the cache
/// file the user's statusLine script writes. None while the file is absent
/// or holds no window still open.
pub fn claude_status_usage_reader(file: String) -> CliReader {
    Arc::new(move |now| {
        let file = file.clone();
        Box::pin(async move {
            let read = tokio::task::spawn_blocking(move || {
                let meta = std::fs::metadata(&file)?;
                let raw = std::fs::read(&file)?;
                Ok::<_, std::io::Error>((meta, String::from_utf8_lossy(&raw).into_owned()))
            })
            .await
            .map_err(|e| e.to_string())?;
            let (meta, raw) = match read {
                Ok(x) => x,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e.to_string()),
            };
            let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
                return Ok(None);
            };
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0.0, |d| canopy_core::js::round(d.as_secs_f64() * 1000.0));
            Ok(read_claude_status_limits(&parsed, now, mtime))
        })
    })
}

/// The argv a reader runs: a command handed in, else the binary found.
fn argv_of(command: &Option<Vec<String>>, bin: &str, rest: &[&str]) -> Option<Vec<String>> {
    let mut argv = match command {
        Some(c) if !c.is_empty() => c.clone(),
        _ => vec![crate::harnesses::find_binary(bin)?],
    };
    argv.extend(rest.iter().map(|s| s.to_string()));
    Some(argv)
}

/// the reader's whole process group, so nothing it started keeps its pipes
fn kill_group(child: &tokio::process::Child) {
    canopy_core::exec::signal_group(child.id(), rustix::process::Signal::KILL);
}

/// what a pipe's reader read, given two seconds past the kill
async fn drained(mut task: JoinHandle<String>) -> String {
    match tokio::time::timeout(Duration::from_secs(2), &mut task).await {
        Ok(result) => result.unwrap_or_default(),
        Err(_) => {
            task.abort();
            String::new()
        }
    }
}

fn last_stderr_line(text: &str) -> Option<String> {
    text.trim()
        .split('\n')
        .next_back()
        .filter(|l| !l.is_empty())
        .map(String::from)
}

/// `codexUsageReader()`: Codex's plan windows through `codex app-server`'s
/// `account/rateLimits/read` with this backend's own login (no thread, no
/// turn, no token). None when `codex` is not installed.
pub fn codex_usage_reader(command: Option<Vec<String>>, timeout: Duration) -> CliReader {
    Arc::new(move |now| {
        let command = command.clone();
        Box::pin(async move {
            let Some(argv) = argv_of(&command, "codex", &["app-server", "--listen", "stdio://"])
            else {
                return Ok(None);
            };
            let mut child = Command::new(&argv[0])
                .args(&argv[1..])
                .current_dir(tmpdir())
                .env_clear()
                .envs(work_env())
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true)
                .process_group(0)
                .spawn()
                .map_err(|e| e.to_string())?;
            let mut stdin = child.stdin.take();
            let stdout = child.stdout.take();
            let mut stderr = child.stderr.take();
            let errs = tokio::spawn(async move {
                let mut text = String::new();
                if let Some(s) = stderr.as_mut() {
                    let mut buf = vec![];
                    let _ = s.read_to_end(&mut buf).await;
                    text = String::from_utf8_lossy(&buf).into_owned();
                }
                text
            });
            let talk = async {
                let hello = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "clientInfo": { "name": "canopy", "version": "0.2.0" }, "capabilities": {} } });
                if let Some(i) = stdin.as_mut() {
                    let _ = i.write_all(format!("{hello}\n").as_bytes()).await;
                    let _ = i.flush().await;
                }
                let mut lines = BufReader::new(stdout?).lines();
                let mut asked = false;
                while let Ok(Some(line)) = lines.next_line().await {
                    let line = line.trim().to_string();
                    let Ok(parsed) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    if !parsed.is_object() {
                        continue;
                    }
                    if parsed.get("id") == Some(&json!(1)) && !asked {
                        asked = true;
                        if parsed.get("error").is_some_and(Value::is_object) {
                            return Some(parsed);
                        }
                        let next = format!(
                            "{}\n{}\n",
                            json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }),
                            json!({ "jsonrpc": "2.0", "id": 2, "method": "account/rateLimits/read", "params": {} })
                        );
                        if let Some(i) = stdin.as_mut() {
                            let _ = i.write_all(next.as_bytes()).await;
                            let _ = i.flush().await;
                        }
                    } else if parsed.get("id") == Some(&json!(2)) {
                        return Some(parsed);
                    }
                }
                None
            };
            let (reply, timed_out) = match tokio::time::timeout(timeout, talk).await {
                Ok(r) => (r, false),
                Err(_) => (None, true),
            };
            drop(stdin);
            kill_group(&child);
            let code = child.wait().await.ok().and_then(|s| s.code());
            let stderr = drained(errs).await;
            if timed_out {
                return Err(format!(
                    "codex account/rateLimits/read timed out after {}ms",
                    timeout.as_millis()
                ));
            }
            let Some(reply) = reply else {
                let code = code.map_or("null".into(), |c| c.to_string());
                return Err(last_stderr_line(&stderr).unwrap_or_else(|| {
                    format!("codex app-server exited with {code} before returning rate limits")
                }));
            };
            if let Some(err) = reply.get("error").filter(|e| e.is_object()) {
                return Err(err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("codex account/rateLimits/read failed")
                    .to_string());
            }
            let Some(heard) = read_codex_limits(reply.get("result").unwrap_or(&Value::Null)) else {
                return Err(
                    "codex account/rateLimits/read returned no readable rate limits".into(),
                );
            };
            let window = |w: Option<canopy_core::capacity::HeardWindow>| {
                w.map(|w| canopy_core::capacity::Window {
                    used: w.used,
                    resets_at: Some(w.resets_at),
                    read_at: now,
                })
            };
            Ok(Some((window(heard.five_hour), window(heard.weekly))))
        })
    })
}

/// `antigravityUsageReader()`: Antigravity's plan windows through `agy -p
/// /usage --output-format json` with this backend's own login, killed at
/// once when it asks for an interactive login. None when `agy` is not
/// installed.
pub fn antigravity_usage_reader(command: Option<Vec<String>>, timeout: Duration) -> CliReader {
    Arc::new(move |now| {
        let command = command.clone();
        Box::pin(async move {
            let Some(argv) = argv_of(
                &command,
                "agy",
                &["-p", "/usage", "--output-format", "json"],
            ) else {
                return Ok(None);
            };
            let mut child = Command::new(&argv[0])
                .args(&argv[1..])
                .current_dir(tmpdir())
                .env_clear()
                .envs(work_env())
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true)
                .process_group(0)
                .spawn()
                .map_err(|e| e.to_string())?;
            let mut stdout = child.stdout.take();
            let stderr = child.stderr.take();
            let (auth_tx, mut auth_rx) = tokio::sync::watch::channel(false);
            let errs = tokio::spawn(async move {
                let mut text = String::new();
                let Some(mut s) = stderr else {
                    return text;
                };
                let mut buf = [0u8; 4096];
                while let Ok(n) = s.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    text.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if !*auth_tx.borrow() && text.to_lowercase().contains("authentication required")
                    {
                        let _ = auth_tx.send(true);
                    }
                }
                text
            });
            let out = tokio::spawn(async move {
                let mut buf = vec![];
                if let Some(s) = stdout.as_mut() {
                    let _ = s.read_to_end(&mut buf).await;
                }
                String::from_utf8_lossy(&buf).into_owned()
            });
            let mut timed_out = false;
            let mut auth = false;
            let mut listening = true;
            let deadline = tokio::time::sleep(timeout);
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    _ = child.wait() => break,
                    _ = &mut deadline => {
                        timed_out = true;
                        break;
                    }
                    said = auth_rx.changed(), if listening => match said {
                        Ok(()) if *auth_rx.borrow() => {
                            auth = true;
                            break;
                        }
                        Ok(()) => {}
                        // stderr closed; the exit or the deadline ends it
                        Err(_) => listening = false,
                    },
                }
            }
            if timed_out || auth {
                kill_group(&child);
            }
            let code = child.wait().await.ok().and_then(|s| s.code());
            let (stdout, stderr) = tokio::join!(drained(out), drained(errs));
            if auth || stderr.to_lowercase().contains("authentication required") {
                return Err(
                    "Antigravity authentication required; run `agy acp --login` first".into(),
                );
            }
            if timed_out {
                return Err(format!(
                    "agy /usage timed out after {}ms",
                    timeout.as_millis()
                ));
            }
            if code != Some(0) {
                let code = code.map_or("null".into(), |c| c.to_string());
                return Err(last_stderr_line(&stderr)
                    .unwrap_or_else(|| format!("agy /usage exited with {code}")));
            }
            let Ok(parsed) = serde_json::from_str::<Value>(&stdout) else {
                return Err("agy /usage returned invalid JSON".into());
            };
            match read_antigravity_usage(&parsed, now) {
                Some(w) => Ok(Some(w)),
                None => Err("agy /usage returned no readable quota windows".into()),
            }
        })
    })
}

/// What the hub is started with (`CapacityHubDeps`).
pub struct CapacityDeps {
    pub events: broadcast::Sender<String>,
    /// the ledger's rows since a time (`readCosts`)
    pub ledger: LedgerReader,
    pub config: Arc<dyn Fn() -> Result<CapacitySettings, String> + Send + Sync>,
    /// where the hits live across restarts: `capacity_file()`
    pub file: String,
    pub reader: Option<UsageReader>,
    /// per-harness CLI usage readers, used when `reader` is not set
    pub cli_readers: HashMap<&'static str, CliReader>,
    /// cache files to look at per harness, reading `cli_readers[harness]` on a change
    pub watch_files: HashMap<&'static str, String>,
    pub now: Clock,
    /// between a change and its frame, so a burst sends one; 250 ms
    pub debounce: Duration,
    /// READ_EVERY and READ_IDLE, in ms, for tests
    pub every: f64,
    pub idle: f64,
    /// the starts the pumps hold now, read from their owners' records
    pub held: Option<Arc<dyn Fn() -> Vec<Value> + Send + Sync>>,
    /// the readings or a hit changed: every pump looks at what it holds again
    pub wake: Option<Arc<dyn Fn() + Send + Sync>>,
    /// writes a settings patch to the config, `POST /api/capacity`
    pub save_settings: Option<SaveSettingsFn>,
    /// starts one held start now, as interactive
    pub release: Option<ReleaseFn>,
    /// the backend's own clock, for the governor's words
    pub tz: TimeZone,
}

impl CapacityDeps {
    /// The server's: the system clock and zone, the real readers, 250 ms.
    pub fn new(
        events: broadcast::Sender<String>,
        config_dir: &str,
        config: Arc<dyn Fn() -> Result<CapacitySettings, String> + Send + Sync>,
    ) -> CapacityDeps {
        let claude = claude_rate_limits_file();
        let mut cli_readers: HashMap<&'static str, CliReader> = HashMap::new();
        cli_readers.insert("claude", claude_status_usage_reader(claude.clone()));
        cli_readers.insert("codex", codex_usage_reader(None, CODEX_USAGE_TIMEOUT));
        cli_readers.insert(
            "antigravity",
            antigravity_usage_reader(None, ANTIGRAVITY_USAGE_TIMEOUT),
        );
        let mut watch_files = HashMap::new();
        watch_files.insert("claude", claude);
        let dir = config_dir.to_owned();
        let costs_dir = join(config_dir, "costs");
        CapacityDeps {
            events,
            ledger: Arc::new(move |since| {
                let dir = costs_dir.clone();
                Box::pin(async move {
                    canopy_core::costledger::read_costs_at(since, &dir)
                        .await
                        .into_iter()
                        .map(|r| LedgerRow {
                            at: r.at,
                            service: r.service,
                            usd: r.usd,
                        })
                        .collect()
                })
            }),
            config,
            file: capacity_file(config_dir),
            reader: None,
            cli_readers,
            watch_files,
            now: Arc::new(|| canopy_core::types::now_ms() as f64),
            debounce: Duration::from_millis(250),
            every: READ_EVERY,
            idle: READ_IDLE,
            held: None,
            wake: None,
            save_settings: Some(Arc::new(move |settings| {
                canopy_core::store::with_config_at(&dir, |cfg| {
                    cfg["capacity"] = json!(settings);
                    Ok(())
                })
            })),
            release: None,
            tz: TimeZone::system(),
        }
    }
}

struct Inner {
    readings: HashMap<&'static str, Capacity>,
    seen_runs: HashMap<String, f64>,
    seen_cli_runs: HashMap<String, String>,
    cli_in_flight: HashMap<&'static str, Shared<BoxFuture<'static, ()>>>,
    reader_failures: HashSet<&'static str>,
    settings: CapacitySettings,
    timer: Option<JoinHandle<()>>,
    pending: Option<JoinHandle<()>>,
    watchers: Vec<JoinHandle<()>>,
    sent: String,
    /// the readings and settings last woken on, so held-list changes alone
    /// never wake the pumps that made them
    woke: String,
    started: bool,
    stopped: bool,
}

/// `CapacityHub`.
pub struct CapacityHub {
    inner: Mutex<Inner>,
    deps: CapacityDeps,
    me: Weak<CapacityHub>,
    settings_write: Mutex<()>,
    /// one write of the file at a time, in order
    writing: tokio::sync::Mutex<()>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn harness_of(name: &str) -> Option<&'static str> {
    HARNESSES.iter().find(|h| **h == name).copied()
}

/// `hitSource()`: an endpoint's, run's or CLI's reading stays what it is,
/// and anything else is observed from the hit.
fn hit_source(source: CapacitySource) -> CapacitySource {
    match source {
        CapacitySource::Endpoint | CapacitySource::Run | CapacitySource::Cli => source,
        _ => CapacitySource::Observed,
    }
}

fn ms_duration(ms: f64) -> Duration {
    Duration::from_secs_f64(ms.max(0.0) / 1000.0)
}

impl CapacityHub {
    pub fn new(deps: CapacityDeps) -> Arc<CapacityHub> {
        let readings = HARNESSES.iter().map(|h| (*h, empty_capacity(h))).collect();
        Arc::new_cyclic(|me| CapacityHub {
            inner: Mutex::new(Inner {
                readings,
                seen_runs: HashMap::new(),
                seen_cli_runs: HashMap::new(),
                cli_in_flight: HashMap::new(),
                reader_failures: HashSet::new(),
                settings: DEFAULT_CAPACITY,
                timer: None,
                pending: None,
                watchers: vec![],
                sent: String::new(),
                woke: String::new(),
                started: false,
                stopped: false,
            }),
            deps,
            me: me.clone(),
            settings_write: Mutex::new(()),
            writing: tokio::sync::Mutex::new(()),
        })
    }

    fn now(&self) -> f64 {
        (self.deps.now)()
    }

    /// Reads the kept hits and counts, drops expired ones, reads current
    /// usage and starts the clock.
    pub async fn start(&self) -> Result<(), String> {
        {
            let mut inner = lock(&self.inner);
            if inner.started || inner.stopped {
                return Ok(());
            }
            inner.started = true;
        }
        self.read_kept().await;
        if self.drop_expired(self.now()) {
            self.persist().await;
        }
        self.start_watchers();
        self.refresh().await
    }

    // a hook the runs port calls; until then only the tests do
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn stop(&self) {
        let mut inner = lock(&self.inner);
        inner.stopped = true;
        if let Some(t) = inner.timer.take() {
            t.abort();
        }
        if let Some(p) = inner.pending.take() {
            p.abort();
        }
        for w in inner.watchers.drain(..) {
            w.abort();
        }
    }

    fn start_watchers(&self) {
        if self.deps.reader.is_some() {
            return;
        }
        for (name, file) in &self.deps.watch_files {
            if !self.deps.cli_readers.contains_key(name) {
                continue;
            }
            let (name, file) = (*name, file.clone());
            let me = self.me.clone();
            let stamp = |f: &str| {
                std::fs::metadata(f)
                    .ok()
                    .map(|m| (m.modified().ok(), m.len()))
            };
            let mut last = stamp(&file);
            let task = tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    let now = stamp(&file);
                    if now == last {
                        continue;
                    }
                    last = now;
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    let Some(hub) = me.upgrade() else {
                        return;
                    };
                    if lock(&hub.inner).stopped {
                        return;
                    }
                    hub.read_cli(name, true).await;
                }
            });
            lock(&self.inner).watchers.push(task);
        }
    }

    /// `onRun()`: a run change. A new limited mark becomes its harness's
    /// hit; a finished run or turn on a harness with a CLI reader reads that
    /// harness's count again. The runs port calls it with the run's JSON.
    pub fn on_run(&self, run: &Value) {
        let id = run.get("id").and_then(Value::as_str).unwrap_or("");
        let Some(harness) = run
            .get("harness")
            .and_then(Value::as_str)
            .and_then(harness_of)
        else {
            return;
        };
        if let Some(limited) = run.get("limited").and_then(Limited::from_value) {
            let seen = lock(&self.inner).seen_runs.get(id).copied();
            if seen != Some(limited.at)
                && let Some(hit) = hit_of_limited_in(&limited, &self.deps.tz)
            {
                {
                    let mut inner = lock(&self.inner);
                    inner.seen_runs.insert(id.into(), limited.at);
                    let current = inner.readings[harness].clone();
                    let source = hit_source(current.source);
                    inner.readings.insert(
                        harness,
                        Capacity {
                            hit: Some(hit),
                            source,
                            ..current
                        },
                    );
                }
                self.keep();
                self.changed();
                self.schedule(true);
            }
        }
        let status = run.get("status").and_then(Value::as_str).unwrap_or("");
        let turns = run
            .get("result")
            .and_then(|r| r.get("turns"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let ended = matches!(status, "done" | "limited") || (status == "idle" && turns > 0.0);
        if self.deps.reader.is_none() && self.deps.cli_readers.contains_key(harness) && ended {
            let ended_at = run.get("endedAt").and_then(Value::as_f64).unwrap_or(0.0);
            let mark = format!(
                "{status}:{}:{}",
                canopy_core::js::number_string(turns),
                canopy_core::js::number_string(ended_at)
            );
            let fresh = {
                let mut inner = lock(&self.inner);
                if inner.seen_cli_runs.get(id) == Some(&mark) {
                    false
                } else {
                    if inner.seen_cli_runs.len() >= 200 {
                        inner.seen_cli_runs.clear();
                    }
                    inner.seen_cli_runs.insert(id.into(), mark);
                    true
                }
            };
            if fresh && let Some(hub) = self.me.upgrade() {
                tokio::spawn(async move { hub.read_cli(harness, true).await });
            }
        }
    }

    /// `onHeard()`: a harness's own count of its windows, heard on the
    /// stream of a run here: the reading while no endpoint gives one, kept
    /// across a restart.
    pub fn on_heard(&self, harness: &str, heard: &Heard) {
        let Some(harness) = harness_of(harness) else {
            return;
        };
        let moved = {
            let mut inner = lock(&self.inner);
            let current = inner.readings[harness].clone();
            let next = hear(&current, heard, self.now());
            if next == current {
                return;
            }
            let moved = next.five_hour.as_ref().and_then(|w| w.resets_at)
                != current.five_hour.as_ref().and_then(|w| w.resets_at)
                || next.weekly.as_ref().and_then(|w| w.resets_at)
                    != current.weekly.as_ref().and_then(|w| w.resets_at);
            inner.readings.insert(harness, next);
            moved
        };
        self.keep();
        self.changed();
        // a new reset is a new time to read again
        if moved {
            self.schedule(false);
        }
    }

    pub fn get(&self, harness: &str) -> Capacity {
        harness_of(harness)
            .and_then(|h| lock(&self.inner).readings.get(h).cloned())
            .unwrap_or_else(|| empty_capacity(harness))
    }

    /// one per HARNESSES entry, in that order
    pub fn list(&self) -> Vec<Capacity> {
        HARNESSES.iter().map(|h| self.get(h)).collect()
    }

    pub fn settings(&self) -> CapacitySettings {
        lock(&self.inner).settings
    }

    fn held(&self) -> Vec<Value> {
        self.deps.held.as_ref().map(|h| h()).unwrap_or_default()
    }

    /// `{ capacity, held, settings }`
    pub fn info(&self) -> Value {
        info_value(&self.list(), &self.held(), &self.settings())
    }

    /// `may()`: the governor for one start: interactive always goes,
    /// anything else as `decide` reads this harness now.
    pub fn may(&self, harness: &str, priority: &str) -> Decision {
        decide_in(
            &self.get(harness),
            priority,
            &self.settings(),
            self.now(),
            &self.deps.tz,
        )
    }

    /// a held start appeared or went: the frame says so, once the burst is over
    pub fn touch(&self) {
        self.changed();
    }

    /// `refresh()`: each endpoint (when present), CLI reader, or the
    /// estimate from the ledger.
    pub async fn refresh(&self) -> Result<(), String> {
        let now = self.now();
        let settings = (self.deps.config)()?;
        lock(&self.inner).settings = settings;
        let rows = (self.deps.ledger)(now - FIVE_HOURS).await;
        let expired = self.drop_expired(now);
        let mut cli = vec![];
        for harness in HARNESSES {
            let current = self.get(harness);
            if let Some(reader) = &self.deps.reader {
                match reader(harness).await {
                    Ok(v) => {
                        let (five_hour, weekly) = read_usage(&v, now);
                        lock(&self.inner).readings.insert(
                            harness,
                            Capacity {
                                five_hour,
                                weekly,
                                source: CapacitySource::Endpoint,
                                ..current
                            },
                        );
                    }
                    Err(e) => {
                        if lock(&self.inner).reader_failures.insert(harness) {
                            eprintln!("capacity: {harness} usage read failed {e}");
                        }
                    }
                }
            } else {
                let next = observe(&current, &rows, settings.observed_five_hour_usd, now);
                lock(&self.inner).readings.insert(harness, next);
                if self.deps.cli_readers.contains_key(harness) {
                    cli.push(self.read_cli(harness, false));
                }
            }
        }
        futures_util::future::join_all(cli).await;
        if expired {
            self.persist().await;
        }
        self.changed();
        self.schedule(false);
        Ok(())
    }

    /// `readCli()`: one harness through its CLI reader, overlapping calls
    /// coalesced.
    fn read_cli(&self, harness: &'static str, standalone: bool) -> Shared<BoxFuture<'static, ()>> {
        let mut inner = lock(&self.inner);
        if let Some(f) = inner.cli_in_flight.get(harness) {
            return f.clone();
        }
        let reader = self.deps.cli_readers.get(harness).cloned();
        let (Some(reader), false) = (reader, inner.stopped) else {
            return futures_util::future::ready(()).boxed().shared();
        };
        let me = self.me.clone();
        let task: BoxFuture<'static, ()> = Box::pin(async move {
            let Some(hub) = me.upgrade() else {
                return;
            };
            let now = hub.now();
            match reader(now).await {
                Ok(Some(windows)) if !lock(&hub.inner).stopped => {
                    let changed = {
                        let mut inner = lock(&hub.inner);
                        let current = inner.readings[harness].clone();
                        let next = merge_cli(&current, &windows, now);
                        inner.reader_failures.remove(harness);
                        if next == current {
                            false
                        } else {
                            inner.readings.insert(harness, next);
                            true
                        }
                    };
                    if changed {
                        hub.keep();
                        if standalone {
                            hub.changed();
                            hub.schedule(false);
                        }
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    if lock(&hub.inner).reader_failures.insert(harness) {
                        eprintln!("capacity: {harness} usage read failed {e}");
                    }
                }
            }
            lock(&hub.inner).cli_in_flight.remove(harness);
        });
        let shared = task.shared();
        inner.cli_in_flight.insert(harness, shared.clone());
        // it runs whether or not a caller waits on it
        let run = shared.clone();
        tokio::spawn(run);
        shared
    }

    /// Return the status and body for a capacity route.
    pub async fn handle(&self, method: &str, path: &str, body: &[u8]) -> Option<(u16, Value)> {
        if !matches!(
            path,
            "/api/capacity" | "/api/capacity/read" | "/api/capacity/release"
        ) {
            return None;
        }
        if method == "GET" && path == "/api/capacity" {
            return Some((200, self.info()));
        }
        if method != "POST" {
            return Some((405, json!({ "error": "method not allowed" })));
        }
        let parsed = serde_json::from_slice::<Value>(body).ok();
        let body = parsed.unwrap_or(if path == "/api/capacity/read" {
            json!({})
        } else {
            Value::Null
        });
        if path == "/api/capacity" {
            let Some(save) = self.deps.save_settings.clone() else {
                return Some((
                    501,
                    json!({"error":"this backend cannot change the capacity settings"}),
                ));
            };
            let hub = self.me.upgrade()?;
            let saved = tokio::task::spawn_blocking(move || {
                let _guard = lock(&hub.settings_write);
                let current = (hub.deps.config)().map_err(|e| (500, e))?;
                let next = patch_capacity(&current, &body).map_err(|e| (400, e))?;
                save(&next).map_err(|e| (500, e))?;
                lock(&hub.inner).settings = next;
                Ok(())
            })
            .await;
            match saved {
                Ok(Ok(())) => {}
                Ok(Err((status, error))) => return Some((status, json!({ "error": error }))),
                Err(error) => return Some((500, json!({ "error": error.to_string() }))),
            }
            if let Err(e) = self.refresh().await {
                return Some((500, json!({ "error": e })));
            }
            return Some((200, self.info()));
        }
        if path == "/api/capacity/read" {
            if let Err(e) = self.refresh().await {
                return Some((500, json!({ "error": e })));
            }
            return Some((200, self.info()));
        }
        let id = body.get("id").and_then(Value::as_str).unwrap_or("");
        if id.is_empty() {
            return Some((400, json!({ "error": "name the held start by its id" })));
        }
        let Some(release) = self.deps.release.clone() else {
            return Some((501, json!({"error":"this backend holds no starts"})));
        };
        if !self
            .held()
            .iter()
            .any(|h| h.get("id").and_then(Value::as_str) == Some(id))
        {
            return Some((404, json!({ "error": format!("nothing is held as {id}") })));
        }
        if let Err(e) = release(id.to_string()).await {
            return Some((409, json!({ "error": e })));
        }
        self.changed();
        Some((200, self.info()))
    }

    /// `readKept()`: what `capacity.json` kept: each harness's hit, and the
    /// windows a run or CLI counted. A run that already spoke since the
    /// start is not overwritten.
    async fn read_kept(&self) {
        let file = self.deps.file.clone();
        let Ok(Ok(raw)) = tokio::task::spawn_blocking(move || std::fs::read(file)).await else {
            return;
        };
        let Ok(parsed) = serde_json::from_slice::<Value>(&raw) else {
            return;
        };
        if !parsed.is_object() {
            return;
        }
        let mut inner = lock(&self.inner);
        let empty = Map::new();
        let section = |key: &str| parsed.get(key).and_then(Value::as_object).unwrap_or(&empty);
        for (name, value) in canopy_core::tasks::js_entries(section("windows")) {
            let (Some(h), true) = (harness_of(name), value.is_object()) else {
                continue;
            };
            let current = inner.readings[h].clone();
            if current.source != CapacitySource::Unknown {
                continue;
            }
            let source = if value.get("source") == Some(&json!("cli")) {
                CapacitySource::Cli
            } else {
                CapacitySource::Run
            };
            let cli = source == CapacitySource::Cli;
            let five_hour = kept_window(value.get("fiveHour"), cli);
            let weekly = kept_window(value.get("weekly"), cli);
            if five_hour.is_some() || weekly.is_some() {
                inner.readings.insert(
                    h,
                    Capacity {
                        five_hour,
                        weekly,
                        source,
                        ..current
                    },
                );
            }
        }
        for (name, value) in canopy_core::tasks::js_entries(section("hits")) {
            let (Some(h), Some(hit)) = (harness_of(name), kept_hit(value)) else {
                continue;
            };
            let current = inner.readings[h].clone();
            let source = hit_source(current.source);
            inner.readings.insert(
                h,
                Capacity {
                    hit: Some(hit),
                    source,
                    ..current
                },
            );
        }
    }

    /// `dropExpired()`: a hit past its reset and grace, and a run's window
    /// past its reset. True when the kept file is now wrong.
    fn drop_expired(&self, now: f64) -> bool {
        let mut inner = lock(&self.inner);
        let mut dropped = false;
        for harness in HARNESSES {
            let current = inner.readings[harness].clone();
            let mut next = current.clone();
            if next.hit.as_ref().is_some_and(|h| !hit_stands(Some(h), now)) {
                let source = if harness != "claude" && next.source == CapacitySource::Observed {
                    CapacitySource::Unknown
                } else {
                    next.source
                };
                next = Capacity {
                    hit: None,
                    source,
                    ..next
                };
            }
            next = fade(&next, now);
            if next == current {
                continue;
            }
            inner.readings.insert(harness, next);
            dropped = true;
        }
        dropped
    }

    /// writes the file after a change; a failure is said and the reading stands
    fn keep(&self) {
        let Some(hub) = self.me.upgrade() else {
            return;
        };
        tokio::spawn(async move { hub.persist().await });
    }

    /// `persist()`: the hits and the run's or CLI's windows, as
    /// `JSON.stringify` writes them, at 0600.
    async fn persist(&self) {
        let content = {
            let inner = lock(&self.inner);
            let mut hits = Map::new();
            let mut windows = Map::new();
            for harness in HARNESSES {
                let c = &inner.readings[harness];
                if let Some(hit) = &c.hit {
                    hits.insert(
                        harness.into(),
                        serde_json::to_value(hit).unwrap_or(Value::Null),
                    );
                }
                let pair = |cli: bool| {
                    let mut m = Map::new();
                    m.insert(
                        "fiveHour".into(),
                        serde_json::to_value(&c.five_hour).unwrap_or(Value::Null),
                    );
                    m.insert(
                        "weekly".into(),
                        serde_json::to_value(&c.weekly).unwrap_or(Value::Null),
                    );
                    if cli {
                        m.insert("source".into(), json!("cli"));
                    }
                    Value::Object(m)
                };
                match c.source {
                    CapacitySource::Run => {
                        windows.insert(harness.into(), pair(false));
                    }
                    CapacitySource::Cli => {
                        windows.insert(harness.into(), pair(true));
                    }
                    _ => {}
                }
            }
            if windows.is_empty() {
                json!({ "hits": hits })
            } else {
                json!({ "hits": hits, "windows": windows })
            }
            .to_string()
        };
        let _turn = self.writing.lock().await;
        let file = self.deps.file.clone();
        let wrote = tokio::task::spawn_blocking(move || {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            std::fs::create_dir_all(dirname(&file))?;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&file)?;
            std::io::Write::write_all(&mut f, content.as_bytes())?;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600))
        })
        .await;
        match wrote {
            Ok(Ok(())) => {}
            Ok(Err(e)) => eprintln!("capacity: could not write {} {e}", self.deps.file),
            Err(e) => eprintln!("capacity: could not write {} {e}", self.deps.file),
        }
    }

    fn schedule(&self, force_every: bool) {
        let mut inner = lock(&self.inner);
        if inner.stopped {
            return;
        }
        if let Some(t) = inner.timer.take() {
            t.abort();
        }
        let now = self.now();
        let standing = HARNESSES
            .iter()
            .any(|h| hit_stands(inner.readings[h].hit.as_ref(), now));
        let mut wait = if force_every || standing {
            self.deps.every
        } else {
            self.deps.idle
        };
        // a hit's end comes at its reset plus the grace: read again then
        for harness in HARNESSES {
            let c = &inner.readings[harness];
            if let Some(hit) = c.hit.as_ref().filter(|h| hit_stands(Some(h), now)) {
                wait = wait.min((hit.resets_at + HIT_GRACE - now).max(0.0) + 250.0);
            }
            if !matches!(c.source, CapacitySource::Run | CapacitySource::Cli) {
                continue;
            }
            for w in [&c.five_hour, &c.weekly].into_iter().flatten() {
                if let Some(r) = w.resets_at {
                    wait = wait.min((r - now).max(0.0) + 250.0);
                }
            }
        }
        let me = self.me.clone();
        inner.timer = tokio::runtime::Handle::try_current().ok().map(|rt| {
            rt.spawn(async move {
                tokio::time::sleep(ms_duration(wait)).await;
                let Some(hub) = me.upgrade() else {
                    return;
                };
                lock(&hub.inner).timer = None;
                if let Err(e) = hub.refresh().await {
                    eprintln!("capacity: refresh failed {e}");
                    hub.schedule(false);
                }
            })
        });
    }

    /// the frame, once a burst settles, only when its text changed
    fn changed(&self) {
        let mut inner = lock(&self.inner);
        if inner.pending.is_some() || inner.stopped {
            return;
        }
        let me = self.me.clone();
        let wait = self.deps.debounce;
        inner.pending = tokio::runtime::Handle::try_current().ok().map(|rt| {
            rt.spawn(async move {
                tokio::time::sleep(wait).await;
                let Some(hub) = me.upgrade() else {
                    return;
                };
                {
                    let mut inner = lock(&hub.inner);
                    inner.pending = None;
                    if inner.stopped {
                        return;
                    }
                }
                let info = hub.info();
                let text = info.to_string();
                let readings =
                    json!({ "capacity": info["capacity"], "settings": info["settings"] })
                        .to_string();
                let wake = {
                    let mut inner = lock(&hub.inner);
                    if readings == inner.woke {
                        false
                    } else {
                        inner.woke = readings;
                        true
                    }
                };
                if wake && let Some(w) = &hub.deps.wake {
                    w();
                }
                {
                    let mut inner = lock(&hub.inner);
                    if text == inner.sent {
                        return;
                    }
                    inner.sent = text;
                }
                let frame = json!({ "type": "capacity", "capacity": info }).to_string();
                let _ = hub.deps.events.send(frame);
            })
        });
    }
}

/// Why the readings or the held list would leave out a held start, with
/// the status to refuse them with, or None: a record this server does not
/// keep (503) or that will not read (500) could bring one back.
pub fn held_refusal(
    config_dir: &str,
    landing_keeps: bool,
    prs_keeps: bool,
    prs_unsure: bool,
) -> Option<(u16, &'static str)> {
    if prs_unsure {
        return Some((500, "the PR watch's records will not read"));
    }
    let has = |sub: &str| crate::routes::has_json(&join(config_dir, sub));
    let landing = has("landing/runs") || has("landing/queue") || has("landing/groups");
    if (has("prs") && !prs_keeps) || (landing && !landing_keeps) {
        return Some((503, NOT_KEPT));
    }
    None
}

/// Why the held list is refused while another canopy keeps the records.
pub(crate) const NOT_KEPT: &str =
    "this server does not keep the landing or PR records that may hold starts";

async fn capacity_route(
    axum::extract::State(s): axum::extract::State<Arc<crate::app::AppState>>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    body: axum::body::Bytes,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let answer = |status: u16, v: Value| {
        let status = axum::http::StatusCode::from_u16(status)
            .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        (status, axum::Json(v)).into_response()
    };
    let Some(hub) = s.capacity.get().cloned() else {
        return crate::routes::cannot_answer(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            &method,
            &uri,
            "the capacity readings have not started yet",
        );
    };
    let dir = s.config_dir.clone();
    let (landing, prs, unsure) = (s.landing.keeping(), s.prs.keeps(), s.prs.unsure());
    let guard = tokio::task::spawn_blocking(move || held_refusal(&dir, landing, prs, unsure)).await;
    let refused = match guard {
        Ok(refused) => refused,
        Err(error) => return answer(500, json!({ "error": error.to_string() })),
    };
    if let Some((status, why)) = refused {
        let words = format!("{method} {} cannot answer: {why}", uri.path());
        return answer(status, json!({ "error": words }));
    }
    match hub.handle(method.as_str(), uri.path(), &body).await {
        Some((status, v)) => answer(status, v),
        _ => crate::routes::not_found().await,
    }
}

/// `/api/capacity`, `/api/capacity/read` and `/api/capacity/release`.
pub fn routes() -> axum::Router<Arc<crate::app::AppState>> {
    axum::Router::new()
        .route("/api/capacity", axum::routing::any(capacity_route))
        .route("/api/capacity/read", axum::routing::any(capacity_route))
        .route("/api/capacity/release", axum::routing::any(capacity_route))
}

#[cfg(test)]
mod tests;
