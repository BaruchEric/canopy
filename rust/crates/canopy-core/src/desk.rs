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
