//! The stage runner's Claude login and Anthropic probe checks.
//!
//! Only login state and probe words leave this module.  Tokens are read from
//! a singly-linked, non-symlink file and are used only to key a probe; the
//! token itself is never put in a stage frame or a log.

use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use canopy_core::fserr::OPEN_NOFOLLOW_NONBLOCK;
use canopy_core::js::{number_string, slice_units};
use canopy_core::pathx::{js_squash_ws, js_trim};
use canopy_core::spec::sha256;
use canopy_core::stagewire::{
    LOGIN_TOKEN_FILE, LoginProbe, PROBE_WORDS_MAX, ProbeSaid, StageLogin, refuses_login,
};
use serde_json::Value;
use tokio::fs::OpenOptions;
use tokio::io::AsyncReadExt;
use tokio::sync::Notify;

use canopy_core::stagewire::env_get;

/// A login file past this size is not one.
pub const LOGIN_MAX: usize = 64 * 1024;
/// A token file past this size is not one.
pub const TOKEN_MAX: usize = 4096;

fn filled(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|text| !js_trim(text).is_empty())
}

fn positive_time(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|time| time.is_finite() && *time > 0.0)
}

fn with_until(how: LoginHow, until: Option<f64>) -> StageLogin {
    match how {
        LoginHow::Login => StageLogin::Login { until },
        LoginHow::Expired => StageLogin::Expired { until },
    }
}

#[derive(Clone, Copy)]
enum LoginHow {
    Login,
    Expired,
}

/// The login a `.credentials.json` text holds at `now`.
pub fn login_of(text: Option<&str>, now: f64) -> StageLogin {
    let Some(text) = text else {
        return StageLogin::None;
    };
    let Ok(parsed) = serde_json::from_str::<Value>(text) else {
        return StageLogin::None;
    };
    let Some(oauth) = parsed
        .as_object()
        .and_then(|object| object.get("claudeAiOauth"))
        .and_then(Value::as_object)
    else {
        return StageLogin::None;
    };
    let refresh_until = positive_time(oauth.get("refreshTokenExpiresAt"));
    let access_until = positive_time(oauth.get("expiresAt"));
    if filled(oauth.get("refreshToken")) {
        return if refresh_until.is_some_and(|until| until <= now) {
            with_until(LoginHow::Expired, refresh_until)
        } else {
            with_until(LoginHow::Login, refresh_until)
        };
    }
    if filled(oauth.get("accessToken")) && access_until.is_some_and(|until| until > now) {
        return with_until(LoginHow::Login, access_until);
    }
    with_until(LoginHow::Expired, refresh_until.or(access_until))
}

enum PlainRead {
    Missing,
    Invalid,
    Text(String),
}

fn errno_is(error: &io::Error, wanted: rustix::io::Errno) -> bool {
    rustix::io::Errno::from_io_error(error) == Some(wanted)
}

async fn read_bounded(file: &mut tokio::fs::File, max: usize) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; max.saturating_add(1)];
    let mut got = 0;
    while got < bytes.len() {
        let n = file.read(&mut bytes[got..]).await?;
        if n == 0 {
            break;
        }
        got += n;
    }
    bytes.truncate(got);
    Ok(bytes)
}

/// Read a regular, singly-linked file without following its final symlink.
/// `Missing` is the only absent case; every other open/stat/read shape is
/// intentionally just `Invalid`, because the hello cannot safely say what it
/// holds.
async fn read_plain(file: &Path, max: usize) -> PlainRead {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        options.custom_flags(OPEN_NOFOLLOW_NONBLOCK);
    }
    let mut handle = match options.open(file).await {
        Ok(handle) => handle,
        Err(error) if errno_is(&error, rustix::io::Errno::NOENT) => return PlainRead::Missing,
        Err(_) => return PlainRead::Invalid,
    };
    let metadata = match handle.metadata().await {
        Ok(metadata) => metadata,
        Err(_) => return PlainRead::Invalid,
    };
    #[cfg(unix)]
    let nlink = {
        use std::os::unix::fs::MetadataExt as _;
        metadata.nlink()
    };
    #[cfg(not(unix))]
    let nlink = 1;
    if !metadata.is_file() || nlink != 1 || metadata.len() > max as u64 {
        return PlainRead::Invalid;
    }
    let bytes = match read_bounded(&mut handle, max).await {
        Ok(bytes) if bytes.len() <= max => bytes,
        Ok(_) | Err(_) => return PlainRead::Invalid,
    };
    PlainRead::Text(String::from_utf8_lossy(&bytes).into_owned())
}

fn config_dir(env: &[(String, String)]) -> Option<PathBuf> {
    env_get(env, "CLAUDE_CONFIG_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env_get(env, "HOME")
                .filter(|value| !value.is_empty())
                .map(|home| PathBuf::from(home).join(".claude"))
        })
}

fn token_text(text: PlainRead) -> Option<String> {
    let PlainRead::Text(text) = text else {
        return None;
    };
    let token = js_trim(&text);
    if token.len() < 20 || !token.bytes().all(|byte| (0x21..=0x7e).contains(&byte)) {
        return None;
    }
    Some(token.to_owned())
}

/// The runner's own Claude token, when its token file contains exactly one
/// printable token.  A missing, linked, oversized, or malformed file is no
/// token.
pub async fn stage_token(env: &[(String, String)]) -> Option<String> {
    let dir = config_dir(env)?;
    token_text(read_plain(&dir.join(LOGIN_TOKEN_FILE), TOKEN_MAX).await)
}

/// The login the runner can report in a hello.  On non-Linux systems a
/// missing credentials file says nothing because Claude keeps that login in
/// the Keychain; on Linux the same missing file is an explicit `none`.
pub async fn claude_login(
    env: &[(String, String)],
    now: f64,
    platform: &str,
) -> Option<StageLogin> {
    if stage_token(env).await.is_some() {
        return Some(StageLogin::Token);
    }
    let dir = config_dir(env)?;
    match read_plain(&dir.join(".credentials.json"), LOGIN_MAX).await {
        PlainRead::Invalid => None,
        PlainRead::Missing if platform != "linux" => None,
        PlainRead::Missing => Some(login_of(None, now)),
        PlainRead::Text(text) => Some(login_of(Some(&text), now)),
    }
}

/// The check's command line after `claude`: one turn of the cheapest model,
/// with the stages' user settings and no MCP server.
pub const PROBE_ARGS: &[&str] = &[
    "-p",
    "--model",
    "haiku",
    "--max-turns",
    "1",
    "--setting-sources",
    "user",
    "--strict-mcp-config",
    "Reply with the one word ok.",
];
/// A successful check is repeated at most once a day while its login key is
/// unchanged.
pub const PROBE_EVERY: f64 = 24.0 * 3600.0 * 1000.0;
/// A refused or otherwise unrun check is retried within an hour.
pub const PROBE_AGAIN: f64 = 3600.0 * 1000.0;
/// Maximum time a probe subprocess may answer.
pub const PROBE_MS: u64 = 120_000;

fn redact_tokenish(text: &str) -> String {
    const PREFIX: &str = "sk-ant-";
    let mut output = String::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        if text[at..].starts_with(PREFIX) {
            let mut end = at + PREFIX.len();
            while end < text.len() {
                let Some(character) = text[end..].chars().next() else {
                    break;
                };
                if character.is_ascii_alphanumeric() || matches!(character, '_' | '-') {
                    end += character.len_utf8();
                } else {
                    break;
                }
            }
            if end > at + PREFIX.len() {
                output.push_str("(a token)");
                at = end;
                continue;
            }
        }
        let character = text[at..]
            .chars()
            .next()
            .expect("the index is on a character boundary");
        output.push(character);
        at += character.len_utf8();
    }
    output
}

fn one_line(text: &str) -> String {
    js_trim(&js_squash_ws(text)).to_owned()
}

/// Convert one subprocess result into the short, token-free probe frame.
pub fn probe_result(
    code: Option<i32>,
    out: &str,
    err: &str,
    timed_out: bool,
    at: f64,
) -> LoginProbe {
    if timed_out {
        return LoginProbe {
            said: ProbeSaid::Unrun,
            at,
            words: Some(format!(
                "claude -p did not answer within {} s",
                PROBE_MS / 1000
            )),
        };
    }
    if code == Some(0) {
        return LoginProbe {
            said: ProbeSaid::Ok,
            at,
            words: None,
        };
    }
    let raw = format!("{err}\n{out}");
    let words = slice_units(&one_line(&redact_tokenish(&raw)), 0, Some(PROBE_WORDS_MAX));
    if refuses_login(&words) {
        return LoginProbe {
            said: ProbeSaid::Refused,
            at,
            words: Some(words),
        };
    }
    let words = if words.is_empty() {
        format!(
            "claude -p ended with exit {} and said nothing",
            code.map_or_else(|| "unknown".to_owned(), |code| code.to_string())
        )
    } else {
        words
    };
    LoginProbe {
        said: ProbeSaid::Unrun,
        at,
        words: Some(words),
    }
}

/// Which login a probe is checking. A token is keyed by a short hash; a
/// refresh login is keyed by its expiry. Dead or unknown logins have no key.
pub fn login_key(login: Option<&StageLogin>, token: Option<&str>) -> Option<String> {
    match login {
        Some(StageLogin::Token) => Some(format!(
            "token:{}",
            sha256(token.unwrap_or_default())
                .get(..16)
                .unwrap_or_default()
        )),
        Some(StageLogin::Login { until }) => Some(format!(
            "login:{}",
            until.map(number_string).unwrap_or_default()
        )),
        Some(StageLogin::Expired { .. }) | Some(StageLogin::None) | None => None,
    }
}

type ProbeFuture = Pin<Box<dyn Future<Output = Option<LoginProbe>> + Send + 'static>>;
type ProbeRun = Arc<dyn Fn() -> ProbeFuture + Send + Sync + 'static>;
type ProbeNow = Arc<dyn Fn() -> f64 + Send + Sync + 'static>;

#[derive(Default)]
struct ProbeState {
    last: Option<(String, LoginProbe)>,
    running: bool,
}

/// The one-at-a-time login checker used by the runner's hello path.  The
/// callback is boxed so a caller can run a subprocess, fence check, and
/// chores without this pure state machine knowing those details.
#[derive(Clone)]
pub struct LoginProber {
    state: Arc<Mutex<ProbeState>>,
    run: ProbeRun,
    now: ProbeNow,
    settled: Arc<Notify>,
}

impl LoginProber {
    pub fn new<F, Fut, N>(run: F, now: N) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Option<LoginProbe>> + Send + 'static,
        N: Fn() -> f64 + Send + Sync + 'static,
    {
        Self {
            state: Arc::new(Mutex::new(ProbeState::default())),
            run: Arc::new(move || Box::pin(run())),
            now: Arc::new(now),
            settled: Arc::new(Notify::new()),
        }
    }

    /// Return the last probe for this key and start one when it is due.  This
    /// method is synchronous like the TypeScript `observe`; the callback runs
    /// in the background on the current Tokio runtime.
    pub fn observe(&self, key: Option<&str>) -> Option<LoginProbe> {
        let key = key?;
        let now = (self.now)();
        let mut start = false;
        let last = {
            let mut state = self.state.lock().expect("login prober mutex poisoned");
            let last = state
                .last
                .as_ref()
                .filter(|(last_key, _)| last_key == key)
                .map(|(_, probe)| probe.clone());
            let wait = if last
                .as_ref()
                .is_some_and(|probe| probe.said == ProbeSaid::Ok)
            {
                PROBE_EVERY
            } else {
                PROBE_AGAIN
            };
            if !state.running
                && (last.is_none() || now - last.as_ref().expect("checked above").at >= wait)
            {
                state.running = true;
                start = true;
            }
            last
        };
        if start {
            let state = Arc::clone(&self.state);
            let notify = Arc::clone(&self.settled);
            let run = Arc::clone(&self.run);
            let key = key.to_owned();
            tokio::spawn(async move {
                if let Some(probe) = (run)().await {
                    let mut state = state.lock().expect("login prober mutex poisoned");
                    state.last = Some((key, probe));
                    state.running = false;
                } else {
                    let mut state = state.lock().expect("login prober mutex poisoned");
                    state.running = false;
                }
                notify.notify_waiters();
            });
        }
        last
    }

    /// Wait for the callback currently under way, if any, to settle.
    pub async fn settled(&self) {
        loop {
            let notified = self.settled.notified();
            if !self
                .state
                .lock()
                .expect("login prober mutex poisoned")
                .running
            {
                return;
            }
            notified.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::tempdir;

    fn file(oauth: &str) -> String {
        format!(r#"{{"claudeAiOauth":{oauth}}}"#)
    }

    #[test]
    fn login_state_never_contains_tokens() {
        let now = 1_800_000_000_000.0;
        let login = login_of(
            Some(&file(&format!(
                r#"{{"accessToken":"sk-ant-secret","refreshToken":"r","refreshTokenExpiresAt":{}}}"#,
                now + 86_400_000.0
            ))),
            now,
        );
        assert_eq!(
            login,
            StageLogin::Login {
                until: Some(now + 86_400_000.0)
            }
        );
        assert!(!format!("{login:?}").contains("secret"));
    }

    #[test]
    fn login_state_matches_refresh_access_and_missing_cases() {
        let now = 1_800_000_000_000.0;
        assert_eq!(login_of(None, now), StageLogin::None);
        assert_eq!(login_of(Some("not json"), now), StageLogin::None);
        assert_eq!(
            login_of(
                Some(&file(r#"{"accessToken":"a","refreshToken":"r"}"#)),
                now
            ),
            StageLogin::Login { until: None }
        );
        assert_eq!(
            login_of(
                Some(&file(&format!(
                    r#"{{"accessToken":"a","expiresAt":{}}}"#,
                    now + 1.0
                ))),
                now
            ),
            StageLogin::Login {
                until: Some(now + 1.0)
            }
        );
        assert_eq!(
            login_of(
                Some(&file(&format!(
                    r#"{{"accessToken":"a","expiresAt":{}}}"#,
                    now - 1.0
                ))),
                now
            ),
            StageLogin::Expired {
                until: Some(now - 1.0)
            }
        );
        assert_eq!(
            login_of(
                Some(&file(&format!(
                    r#"{{"refreshToken":"r","refreshTokenExpiresAt":{}}}"#,
                    now - 1.0
                ))),
                now
            ),
            StageLogin::Expired {
                until: Some(now - 1.0)
            }
        );
    }

    #[tokio::test]
    async fn token_and_credentials_files_are_plain_and_bounded() {
        let dir = tempdir().unwrap();
        let mut env = Vec::from([(
            String::from("CLAUDE_CONFIG_DIR"),
            dir.path().display().to_string(),
        )]);
        let token = format!("sk-ant-oat01-{}", "a1B2_c3-".repeat(8));
        fs::write(dir.path().join(LOGIN_TOKEN_FILE), format!("  {token}\n")).unwrap();
        assert_eq!(stage_token(&env).await.as_deref(), Some(token.as_str()));
        assert_eq!(
            claude_login(&env, 1_800_000_000_000.0, "darwin").await,
            Some(StageLogin::Token)
        );
        fs::write(dir.path().join(LOGIN_TOKEN_FILE), "short").unwrap();
        assert_eq!(stage_token(&env).await, None);
        assert_eq!(
            claude_login(&env, 1_800_000_000_000.0, "linux").await,
            Some(StageLogin::None)
        );
        fs::write(
            dir.path().join(".credentials.json"),
            file(r#"{"accessToken":"a","refreshToken":"r"}"#),
        )
        .unwrap();
        assert_eq!(
            claude_login(&env, 1_800_000_000_000.0, "linux").await,
            Some(StageLogin::Login { until: None })
        );
        env.clear();
        assert_eq!(stage_token(&env).await, None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn malformed_or_linked_token_files_are_not_tokens() {
        use std::os::unix::fs::symlink;

        let dir = tempdir().unwrap();
        let env = Vec::from([(
            String::from("CLAUDE_CONFIG_DIR"),
            dir.path().display().to_string(),
        )]);
        let token = format!("sk-ant-oat01-{}", "a1B2_c3-".repeat(8));
        let bads = vec![
            String::new(),
            "  \n".into(),
            "short".into(),
            format!("{token}\nexport EVIL=1"),
            format!("two {token}"),
            format!("{token}\u{0}"),
            "x".repeat(TOKEN_MAX + 1),
        ];
        for bad in bads {
            fs::write(dir.path().join(LOGIN_TOKEN_FILE), bad).unwrap();
            assert_eq!(stage_token(&env).await, None);
        }
        let real = dir.path().join("real-token");
        fs::write(&real, &token).unwrap();
        fs::remove_file(dir.path().join(LOGIN_TOKEN_FILE)).unwrap();
        symlink(real, dir.path().join(LOGIN_TOKEN_FILE)).unwrap();
        assert_eq!(stage_token(&env).await, None);
    }

    #[tokio::test]
    async fn credentials_fall_back_to_home_and_respect_platform_and_size() {
        let root = tempdir().unwrap();
        let home = root.path().join("home");
        fs::create_dir(&home).unwrap();
        fs::create_dir(home.join(".claude")).unwrap();
        let credentials = file(r#"{"accessToken":"a","refreshToken":"r"}"#);
        fs::write(home.join(".claude/.credentials.json"), &credentials).unwrap();
        let env = Vec::from([(String::from("HOME"), home.display().to_string())]);
        assert_eq!(
            claude_login(&env, 1_800_000_000_000.0, "linux").await,
            Some(StageLogin::Login { until: None })
        );

        let empty = Vec::new();
        assert_eq!(
            claude_login(&empty, 1_800_000_000_000.0, "linux").await,
            None
        );
        assert_eq!(
            claude_login(&env, 1_800_000_000_000.0, "darwin").await,
            Some(StageLogin::Login { until: None })
        );

        let oversized = format!(
            r#"{{"claudeAiOauth":{{"accessToken":"a","refreshToken":"r"}}}}{}"#,
            " ".repeat(LOGIN_MAX)
        );
        fs::write(home.join(".claude/.credentials.json"), &oversized).unwrap();
        assert_eq!(claude_login(&env, 1_800_000_000_000.0, "linux").await, None);
        let exact = format!("{credentials}{}", " ".repeat(LOGIN_MAX - credentials.len()));
        assert_eq!(exact.len(), LOGIN_MAX);
        fs::write(home.join(".claude/.credentials.json"), exact).unwrap();
        assert_eq!(
            claude_login(&env, 1_800_000_000_000.0, "linux").await,
            Some(StageLogin::Login { until: None })
        );
    }

    #[test]
    fn probe_words_are_short_and_token_free() {
        let now = 1_800_000_000_000.0;
        assert_eq!(PROBE_ARGS[0], "-p");
        let args = PROBE_ARGS.join(" ");
        assert!(args.contains("--model haiku"));
        assert!(args.contains("--max-turns 1"));
        assert!(args.contains("--setting-sources user"));
        assert!(args.contains("--strict-mcp-config"));
        assert!(!args.contains("sk-ant"));
        assert_eq!(
            probe_result(Some(0), "ok\n", "", false, now),
            LoginProbe {
                said: ProbeSaid::Ok,
                at: now,
                words: None
            }
        );
        let revoked = "Failed to authenticate. API Error: 401 OAuth token has been revoked.";
        assert_eq!(
            probe_result(Some(1), &format!("{revoked}\n"), "", false, now),
            LoginProbe {
                said: ProbeSaid::Refused,
                at: now,
                words: Some(revoked.into()),
            }
        );
        assert_eq!(
            probe_result(
                Some(1),
                "",
                "Invalid API key · Please run /login\n",
                false,
                now
            ),
            LoginProbe {
                said: ProbeSaid::Refused,
                at: now,
                words: Some("Invalid API key · Please run /login".into()),
            }
        );
        assert_eq!(
            probe_result(Some(1), "", "API Error: Connection error.\n", false, now),
            LoginProbe {
                said: ProbeSaid::Unrun,
                at: now,
                words: Some("API Error: Connection error.".into()),
            }
        );
        assert_eq!(
            probe_result(Some(3), "", "", false, now),
            LoginProbe {
                said: ProbeSaid::Unrun,
                at: now,
                words: Some("claude -p ended with exit 3 and said nothing".into()),
            }
        );
        let result = probe_result(
            Some(1),
            &format!(
                "Invalid bearer token sk-ant-{}\n{}",
                "secret".repeat(5),
                "more ".repeat(200)
            ),
            "",
            false,
            now,
        );
        assert_eq!(result.said, ProbeSaid::Refused);
        let words = result.words.unwrap();
        assert!(!words.contains("secret"));
        assert!(words.len() <= PROBE_WORDS_MAX);
        assert_eq!(
            probe_result(None, "", "", true, now).words.as_deref(),
            Some("claude -p did not answer within 120 s")
        );
    }

    #[test]
    fn keys_hash_tokens_and_ignore_dead_logins() {
        let token = "sk-ant-oat01-a1B2_c3-";
        let key = login_key(Some(&StageLogin::Token), Some(token)).unwrap();
        assert!(key.starts_with("token:"));
        assert!(!key.contains(token));
        assert_eq!(
            login_key(Some(&StageLogin::Login { until: Some(42.0) }), None).as_deref(),
            Some("login:42")
        );
        assert_eq!(
            login_key(Some(&StageLogin::Login { until: None }), None).as_deref(),
            Some("login:")
        );
        assert_eq!(
            login_key(Some(&StageLogin::Expired { until: None }), Some(token)),
            None
        );
    }

    #[tokio::test]
    async fn prober_checks_once_then_respects_windows_and_keys() {
        let clock = Arc::new(Mutex::new(1_800_000_000_000.0));
        let runs = Arc::new(AtomicUsize::new(0));
        let answer = Arc::new(Mutex::new(Some(ProbeSaid::Ok)));
        let c = Arc::clone(&clock);
        let r = Arc::clone(&runs);
        let a = Arc::clone(&answer);
        let prober = LoginProber::new(
            move || {
                r.fetch_add(1, Ordering::SeqCst);
                let at = *c.lock().unwrap();
                let said = *a.lock().unwrap();
                async move {
                    said.map(|said| LoginProbe {
                        said,
                        at,
                        words: None,
                    })
                }
            },
            {
                let clock = Arc::clone(&clock);
                move || *clock.lock().unwrap()
            },
        );
        assert_eq!(prober.observe(Some("token:a")), None);
        prober.settled().await;
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert_eq!(prober.observe(Some("token:a")).unwrap().said, ProbeSaid::Ok);
        *clock.lock().unwrap() += PROBE_EVERY - 60_000.0;
        assert_eq!(prober.observe(Some("token:a")).unwrap().said, ProbeSaid::Ok);
        *clock.lock().unwrap() += 120_000.0;
        *answer.lock().unwrap() = Some(ProbeSaid::Refused);
        prober.observe(Some("token:a"));
        prober.settled().await;
        assert_eq!(runs.load(Ordering::SeqCst), 2);
        assert_eq!(
            prober.observe(Some("token:a")).unwrap().said,
            ProbeSaid::Refused
        );
        *clock.lock().unwrap() += PROBE_AGAIN + 1.0;
        *answer.lock().unwrap() = Some(ProbeSaid::Ok);
        prober.observe(Some("token:a"));
        prober.settled().await;
        assert_eq!(runs.load(Ordering::SeqCst), 3);
        assert_eq!(prober.observe(Some("token:a")).unwrap().said, ProbeSaid::Ok);
        assert_eq!(prober.observe(Some("token:b")), None);
        prober.settled().await;
        assert_eq!(runs.load(Ordering::SeqCst), 4);
        assert_eq!(prober.observe(None), None);
    }

    #[tokio::test]
    async fn prober_does_not_keep_an_unrun_result_or_start_twice() {
        let runs = Arc::new(AtomicUsize::new(0));
        let r = Arc::clone(&runs);
        let prober = LoginProber::new(
            move || {
                r.fetch_add(1, Ordering::SeqCst);
                async { None }
            },
            || 1_800_000_000_000.0,
        );
        assert_eq!(prober.observe(Some("token:a")), None);
        prober.settled().await;
        assert_eq!(prober.observe(Some("token:a")), None);
        prober.settled().await;
        assert_eq!(runs.load(Ordering::SeqCst), 2);

        let runs = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(Mutex::new(None));
        let ready = Arc::new(Notify::new());
        let r = Arc::clone(&runs);
        let rel = Arc::clone(&release);
        let signal = Arc::clone(&ready);
        let prober = LoginProber::new(
            move || {
                r.fetch_add(1, Ordering::SeqCst);
                let rel = Arc::clone(&rel);
                let signal = Arc::clone(&signal);
                async move {
                    let (send, receive) = tokio::sync::oneshot::channel();
                    *rel.lock().unwrap() = Some(send);
                    signal.notify_one();
                    let _ = receive.await;
                    Some(LoginProbe {
                        said: ProbeSaid::Ok,
                        at: 1_800_000_000_000.0,
                        words: None,
                    })
                }
            },
            || 1_800_000_000_000.0,
        );
        let wait_ready = ready.notified();
        for _ in 0..5 {
            assert_eq!(prober.observe(Some("token:a")), None);
        }
        wait_ready.await;
        release
            .lock()
            .unwrap()
            .take()
            .expect("probe was started")
            .send(())
            .unwrap();
        prober.settled().await;
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }
}
