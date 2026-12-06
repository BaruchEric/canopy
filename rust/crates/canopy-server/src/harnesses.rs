//! Which agent harnesses this backend can start (`findBinary`,
//! `LoginHarnesses`, `harnessesFrom` and `backendCaps` in
//! `src/core/openers.ts`): a binary this process finds, or one the user's
//! login shell finds, asked in the background every ten minutes. Until the
//! shell answers, or when it cannot, every harness is offered.

use canopy_core::exec::{ExecOptions, exec};
use canopy_core::harness::{HARNESSES, harness};
use canopy_core::host::shell_quote;
pub use canopy_core::openers::{backend_caps, find_binary, has_binary, host_openers};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// how long the login shell gets to answer
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// how long its answer holds before it is asked again
pub const PROBE_EVERY: Duration = Duration::from_secs(10 * 60);
/// how soon a start refused for a missing harness may ask again
pub const PROBE_AGAIN: Duration = Duration::from_secs(30);
const PROBE_MARK: &str = "canopy-has:";
/// `Bun.which`, kept in canopy-core for the CLI's Library too.
pub(crate) use canopy_core::exec::which;

/// `process.execPath` under the Bun server: this machine's `bun`, by its
/// real path, found once.
pub(crate) fn bun_path() -> String {
    static BUN: OnceLock<String> = OnceLock::new();
    BUN.get_or_init(|| {
        let found = find_binary("bun").unwrap_or_else(|| "bun".into());
        std::fs::canonicalize(&found)
            .ok()
            .map_or(found, |real| real.to_string_lossy().into_owned())
    })
    .clone()
}

/// The script the probe runs: one marker line per harness the shell can
/// run, as a binary, a function or an alias.
pub fn probe_script() -> String {
    let mut parts: Vec<String> = HARNESSES
        .iter()
        .filter_map(|h| harness(h))
        .map(|i| {
            let b = shell_quote(i.binary);
            format!("command -v {b} >/dev/null 2>&1 && printf '{PROBE_MARK}%s\\n' {b}")
        })
        .collect();
    parts.push("true".into());
    parts.join("; ")
}

/// The harnesses a probe's output names.
pub fn parse_probe(out: &str) -> Vec<&'static str> {
    let found: Vec<&str> = out
        .split('\n')
        .map(str::trim)
        .filter_map(|l| l.strip_prefix(PROBE_MARK))
        .collect();
    HARNESSES
        .into_iter()
        .filter(|h| harness(h).is_some_and(|i| found.contains(&i.binary)))
        .collect()
}

/// `process.env.SHELL`, else the platform's login shell.
pub fn user_shell() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if cfg!(target_os = "macos") {
                "/bin/zsh"
            } else {
                "/bin/bash"
            }
            .into()
        })
}

/// One answer from the login shell: what it found, or None when it did
/// not answer.
#[derive(Debug, Clone, PartialEq)]
pub struct LoginProbe {
    pub at: Instant,
    pub found: Option<Vec<&'static str>>,
    pub why: Option<String>,
}

pub async fn probe_login_shell(shell: &str) -> LoginProbe {
    let r = exec(
        &[shell, "-l", "-i", "-c", &probe_script()],
        &ExecOptions {
            timeout_ms: Some(PROBE_TIMEOUT.as_millis() as u64),
            ..Default::default()
        },
    )
    .await;
    let found = parse_probe(&r.stdout);
    // a shell that printed markers answered, whatever its rc files did to
    // the exit code; one that printed none and failed did not answer
    if r.code != 0 && found.is_empty() {
        let last = r
            .stderr
            .trim()
            .split('\n')
            .next_back()
            .unwrap_or("")
            .to_string();
        let why = if last.is_empty() {
            format!("{shell} exited with {}", r.code)
        } else {
            last
        };
        return LoginProbe {
            at: Instant::now(),
            found: None,
            why: Some(why),
        };
    }
    LoginProbe {
        at: Instant::now(),
        found: Some(found),
        why: None,
    }
}

/// What a backend offers: a harness this process finds, or one the login
/// shell found; every harness while the shell has not answered.
pub fn harnesses_from(has: impl Fn(&str) -> bool, probe: Option<&LoginProbe>) -> Vec<&'static str> {
    HARNESSES
        .into_iter()
        .filter(|h| {
            let Some(i) = harness(h) else { return false };
            has(i.binary)
                || probe
                    .and_then(|p| p.found.as_ref())
                    .is_none_or(|f| f.contains(h))
        })
        .collect()
}

/// The harnesses this backend offers, kept fresh: `list` answers at once
/// from the last probe and asks again in the background once it is old,
/// and `missing` asks again first when the last answer says a harness is
/// not there and is older than `PROBE_AGAIN`.
pub struct LoginHarnesses {
    shell: String,
    state: Mutex<(Option<LoginProbe>, bool)>,
    pending: tokio::sync::Mutex<()>,
}

impl LoginHarnesses {
    pub fn new(shell: String) -> Arc<LoginHarnesses> {
        Arc::new(LoginHarnesses {
            shell,
            state: Mutex::new((None, false)),
            pending: tokio::sync::Mutex::new(()),
        })
    }

    pub fn list(self: &Arc<Self>) -> Vec<&'static str> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let due = st.0.as_ref().is_none_or(|p| p.at.elapsed() >= PROBE_EVERY);
        if due && !st.1 {
            st.1 = true;
            let me = Arc::clone(self);
            tokio::spawn(async move {
                let _ = me.refresh().await;
            });
        }
        harnesses_from(has_binary, st.0.as_ref())
    }

    /// Asks the login shell again; concurrent callers share one probe.
    pub async fn refresh(self: &Arc<Self>) -> LoginProbe {
        let _guard = self.pending.lock().await;
        let p = probe_login_shell(&self.shell).await;
        if let (None, Some(why)) = (&p.found, &p.why) {
            eprintln!(
                "canopy: could not ask the login shell which agents it has ({why}); no start is refused for a missing one"
            );
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        *st = (Some(p.clone()), false);
        p
    }

    /// Whether `h` is known to be missing here: not on this process's PATH,
    /// and the login shell answered without it, asked again first when its
    /// answer is older than `PROBE_AGAIN`.
    #[allow(dead_code)]
    pub async fn missing(self: &Arc<Self>, h: &str) -> bool {
        if self.list().contains(&h) {
            return false;
        }
        let stale = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.0.as_ref().is_none_or(|p| p.at.elapsed() >= PROBE_AGAIN)
        };
        if stale {
            let _ = self.refresh().await;
        }
        !self.list().contains(&h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_probe_marks_each_harness_it_finds_and_reads_back_only_markers() {
        let s = probe_script();
        assert!(s.starts_with(
            "command -v 'claude' >/dev/null 2>&1 && printf 'canopy-has:%s\\n' 'claude'; "
        ));
        assert!(s.ends_with("; true"));
        assert_eq!(
            parse_probe("hello\n canopy-has:agy \ncanopy-has:claude\ncanopy-has:gemini"),
            ["claude", "antigravity"]
        );
    }

    #[test]
    fn every_harness_is_offered_until_the_shell_answers() {
        let none = |_: &str| false;
        assert_eq!(harnesses_from(none, None), HARNESSES);
        let failed = LoginProbe {
            at: Instant::now(),
            found: None,
            why: Some("x".into()),
        };
        assert_eq!(harnesses_from(none, Some(&failed)), HARNESSES);
        let answered = LoginProbe {
            at: Instant::now(),
            found: Some(vec!["codex"]),
            why: None,
        };
        assert_eq!(
            harnesses_from(|b| b == "agy", Some(&answered)),
            ["codex", "antigravity"]
        );
    }

    #[tokio::test]
    async fn a_shell_that_fails_without_markers_did_not_answer() {
        let p = probe_login_shell("/nonexistent/shell").await;
        assert!(p.found.is_none());
        assert!(p.why.is_some());
    }
}
