//! What the desktop openers (`openers.rs`, `herdr.rs`, `emulatord.rs`) do
//! to the machine they run on, behind one trait, so a test or a parity step
//! hands in a fake and nothing ever opens on a real desktop. The TypeScript
//! reaches these through `exec`, `Bun.which`, `Bun.spawn`, `process.platform`,
//! `process.env`, `homedir()` and `configDir()`; `Here` is that machine.

use crate::exec::{ExecOptions, ExecResult, exec, which};
use std::future::Future;
use std::pin::Pin;
use std::process::Stdio;
use std::time::Duration;

/// A boxed future that may cross a thread.
pub type Fut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A process started to outlive the call that started it (an Android
/// emulator), unreferenced: only its exit code is ever read.
pub trait Detached: Send {
    /// `proc.exitCode`: None while it runs.
    fn exit_code(&mut self) -> Option<i32>;
}

/// The machine the openers act on.
pub trait Desk: Send + Sync {
    /// `exec(argv, { timeoutMs })` from core/exec.ts: never fails, a
    /// failure is a code and stderr.
    fn exec(&self, argv: Vec<String>, timeout_ms: u64) -> Fut<'_, ExecResult>;
    /// `Bun.which(name)`: the full path of an executable on PATH.
    fn which(&self, name: &str) -> Option<String>;
    /// `process.platform`: "darwin" on a Mac, "linux" on Linux.
    fn platform(&self) -> String;
    /// `process.env[name]`.
    fn env(&self, name: &str) -> Option<String>;
    /// `homedir()`.
    fn home(&self) -> String;
    /// `configDir()` from core/store.ts.
    fn config_dir(&self) -> String;
    /// `Bun.spawn(argv, { stdio: ignore, detached: true }).unref()`.
    fn spawn_detached(&self, argv: Vec<String>) -> std::io::Result<Box<dyn Detached>>;
    /// `Bun.sleep(ms)`; a test's fake may return at once.
    fn sleep(&self, ms: u64) -> Fut<'_, ()> {
        Box::pin(tokio::time::sleep(Duration::from_millis(ms)))
    }
}

/// `process.platform` for the platform this binary was built for.
pub fn this_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    }
}

/// A pretend machine for tests: it records every command it is asked to
/// run and answers each from `answer` (exit 0 with no output when that
/// says nothing), finds only the binaries in `on_path` (at `/fake/bin/`),
/// and sleeps no time. Nothing it does reaches a desktop.
pub struct Recorder {
    pub platform: String,
    pub on_path: Vec<String>,
    pub env: Vec<(String, String)>,
    pub home: String,
    pub config_dir: String,
    /// every argv `exec` and `spawn_detached` were handed, in order
    pub seen: std::sync::Mutex<Vec<Vec<String>>>,
    /// the answer for an argv; None is exit 0, no output
    #[allow(clippy::type_complexity)]
    pub answer: Box<dyn Fn(&[String]) -> Option<ExecResult> + Send + Sync>,
}

impl Recorder {
    /// A Linux machine with these binaries on PATH, home `/home/u` and the
    /// config dir `config_dir`, where every command succeeds.
    pub fn new(platform: &str, on_path: &[&str], config_dir: &str) -> Self {
        Self {
            platform: platform.into(),
            on_path: on_path.iter().map(|s| s.to_string()).collect(),
            env: vec![],
            home: "/home/u".into(),
            config_dir: config_dir.into(),
            seen: std::sync::Mutex::new(vec![]),
            answer: Box::new(|_| None),
        }
    }
    /// What was run so far.
    pub fn seen(&self) -> Vec<Vec<String>> {
        self.seen.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

struct Exited;
impl Detached for Exited {
    fn exit_code(&mut self) -> Option<i32> {
        None
    }
}

impl Desk for Recorder {
    fn exec(&self, argv: Vec<String>, _timeout_ms: u64) -> Fut<'_, ExecResult> {
        let r = (self.answer)(&argv).unwrap_or_default();
        if let Ok(mut s) = self.seen.lock() {
            s.push(argv);
        }
        Box::pin(async move { r })
    }
    fn which(&self, name: &str) -> Option<String> {
        self.on_path
            .iter()
            .any(|b| b == name)
            .then(|| format!("/fake/bin/{name}"))
    }
    fn platform(&self) -> String {
        self.platform.clone()
    }
    fn env(&self, name: &str) -> Option<String> {
        self.env
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    }
    fn home(&self) -> String {
        self.home.clone()
    }
    fn config_dir(&self) -> String {
        self.config_dir.clone()
    }
    fn spawn_detached(&self, argv: Vec<String>) -> std::io::Result<Box<dyn Detached>> {
        if let Ok(mut s) = self.seen.lock() {
            s.push(argv);
        }
        Ok(Box::new(Exited))
    }
    fn sleep(&self, _ms: u64) -> Fut<'_, ()> {
        Box::pin(async {})
    }
}

/// The real machine.
#[derive(Debug, Default, Clone, Copy)]
pub struct Here;

struct Child(std::process::Child);

impl Detached for Child {
    fn exit_code(&mut self) -> Option<i32> {
        match self.0.try_wait() {
            Ok(Some(s)) => Some(s.code().unwrap_or(1)),
            _ => None,
        }
    }
}

impl Desk for Here {
    fn exec(&self, argv: Vec<String>, timeout_ms: u64) -> Fut<'_, ExecResult> {
        Box::pin(async move {
            let opts = ExecOptions {
                timeout_ms: Some(timeout_ms),
                ..Default::default()
            };
            exec(&argv, &opts).await
        })
    }
    fn which(&self, name: &str) -> Option<String> {
        which(name)
    }
    fn platform(&self) -> String {
        this_platform().to_string()
    }
    fn env(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
    fn home(&self) -> String {
        std::env::var("HOME").unwrap_or_else(|_| "/".into())
    }
    fn config_dir(&self) -> String {
        crate::store::config_dir()
    }
    fn spawn_detached(&self, argv: Vec<String>) -> std::io::Result<Box<dyn Detached>> {
        use std::os::unix::process::CommandExt as _;
        let (bin, rest) = argv
            .split_first()
            .ok_or_else(|| std::io::Error::other("nothing to spawn"))?;
        let child = std::process::Command::new(bin)
            .args(rest)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        Ok(Box::new(Child(child)))
    }
}
