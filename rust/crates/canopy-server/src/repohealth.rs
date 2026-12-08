//! Repos' own health checks (`src/server/repohealth.ts`): each repo's
//! `.canopy/health.json` with canopy's layer over it (the config's
//! `health`), kept in the health hub as `repo:<id>:<name>`. canopy-core's
//! `repohealth.rs` says what may run where; this runs the probes and heals
//! and keeps the hub's list in step with the scan and the config.
//!
//! - A check whose def did not change keeps its timer and its history: a
//!   sync re-adds only what moved.
//! - A check canopy will not run here stays listed as off, saying why.
//! - A repo on another host has its file read over ssh at most every five
//!   minutes; a forge-only repo has canopy's layer alone.
//! - A run that stops working on a repo has that repo's down checks probed
//!   again at once (`on_run`), whatever their `every`; the runner's hooks call it (`branches.rs`).
//!
//! The probes run what the Bun server's run: an http check fetches with no
//! redirect followed and five seconds to answer, a port check opens a TCP
//! connection, a command check runs `sh -lc` in the checkout and a compose
//! check `docker compose ps --format json`, both with `CANOPY_CLI` laid
//! over the server's environment. A failure reads as
//! Bun's: a refused connection is "nothing listening", a name that does not
//! resolve is "getaddrinfo ENOTFOUND <host>", and a reset, a close before
//! the answer, an answer that is not HTTP, a failed TLS handshake, no route
//! and a URL fetch cannot parse carry Bun's fetch's words (`fetch_why`). A
//! port check says nothing listening for any connection that fails, as
//! `Bun.connect` does. A program that cannot start says what `Bun.spawn`
//! throws. A certificate the platform's verifier refuses keeps rustls's
//! words: BoringSSL's name for it hangs on the chain the server sent.
//! An `every` past a JavaScript timer's range polls every millisecond, as
//! the Bun hub's setInterval does.
//!
//! Repository ownership comes from the shared access checker. The task hub
//! supplies the status for task and conditional probes. Machine overrides
//! are saved to config.json on POST and DELETE. A task restart uses the same
//! action as a restart from the task panel.

use axum::http::StatusCode;
use canopy_core::exec::{ExecOptions, ExecResult, exec, on_host};
use canopy_core::health::{HealMode, HealthScope, ProbeResult, fail, is_bad, pass};
use canopy_core::host::parse_locator;
use canopy_core::pathx::{join, js_trim};
use canopy_core::repohealth::{
    CHECK_EVERY, CheckContext, HEALTH_FILE, heal_of, merge_checks, normalize_check,
    normalize_checks, parse_health_file, repo_check_id,
};
use canopy_core::types::Repo;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::health::{CheckDef, Heal, HealthHub};

const HTTP_TIMEOUT: Duration = Duration::from_secs(5);
const PORT_TIMEOUT: Duration = Duration::from_secs(5);
const COMPOSE_TIMEOUT: u64 = 15_000;
const COMMAND_TIMEOUT: u64 = 30_000;
/// how long a remote repo's file is trusted before it is read again
const REMOTE_FILE_TTL: Duration = Duration::from_secs(5 * 60);

/// `Run`: a command in a folder within a time.
pub type RunFn =
    Arc<dyn Fn(Vec<String>, String, u64) -> BoxFuture<'static, ExecResult> + Send + Sync>;
/// A task's status and exit code, None for no task by that name.
pub type TaskStatusFn = Arc<
    dyn Fn(Repo, String) -> BoxFuture<'static, Result<Option<(String, Option<f64>)>, String>>
        + Send
        + Sync,
>;
/// A task's restart.
pub type RestartFn =
    Arc<dyn Fn(Repo, String) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

/// `checkEnv()`: the variables a check gets beside the server's own:
/// `CANOPY_CLI`, canopy-rs by its path (`runtools::canopy_rs`), which a
/// check runs as `"$CANOPY_CLI" spec check .` where `canopy` is on no PATH.
pub fn check_env() -> Vec<(String, String)> {
    check_env_with(crate::runtools::canopy_rs())
}

fn check_env_with(cli: String) -> Vec<(String, String)> {
    vec![("CANOPY_CLI".into(), cli)]
}

/// through a login shell, as a workflow check runs, so the user's PATH
/// applies. A program that cannot start (no docker on PATH, a checkout gone)
/// fails with what `Bun.spawn` throws, as core/exec.ts hands it back.
pub fn run_here() -> RunFn {
    run_with_env(Arc::new(check_env))
}

/// `run_here` with the variables `env` gives laid over the server's own.
fn run_with_env(env: Arc<dyn Fn() -> Vec<(String, String)> + Send + Sync>) -> RunFn {
    Arc::new(move |argv, cwd, timeout_ms| {
        let env = env.clone();
        Box::pin(async move {
            let path = std::env::var("PATH").ok();
            let refusal = argv.first().and_then(|argv0| {
                canopy_core::fserr::bun_spawn_refusal(argv0, Some(&cwd), path.as_deref())
            });
            if let Some(words) = refusal {
                return ExecResult::fail(127, words);
            }
            exec(
                &argv,
                &ExecOptions {
                    cwd: Some(cwd),
                    timeout_ms: Some(timeout_ms),
                    env: env(),
                    ..ExecOptions::default()
                },
            )
            .await
        })
    })
}

/// What the probes reach beyond the network (`ProbeDeps`).
#[derive(Clone)]
pub struct ProbeDeps {
    pub task_status: Option<TaskStatusFn>,
    pub restart_task: Option<RestartFn>,
    pub run: RunFn,
}

/// `lastLine()`
fn last_line(r: &ExecResult) -> String {
    format!("{}\n{}", r.stdout, r.stderr)
        .split('\n')
        .map(js_trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or("")
        .to_string()
}

fn some(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

/// a JavaScript round of a millisecond count
fn ms_since(t0: Instant) -> String {
    canopy_core::js::number_string(canopy_core::js::round(t0.elapsed().as_secs_f64() * 1000.0))
}

/// Bun's fetch, for a connection that closed or reset before an answer.
const CLOSED: &str = "ECONNRESET: The socket connection was closed unexpectedly. For more information, pass `verbose: true` in the second argument to fetch()";
/// Bun's fetch, for a TLS handshake that failed other than on the
/// certificate (a server that does not speak TLS on the port).
const TLS_FAILED: &str =
    "EPROTO: The TLS handshake failed. Does the server speak TLS on this port?";
/// `connectWhy` of the TypeError Bun's fetch throws for a URL it cannot
/// parse: the message with its code after it.
const BAD_URL: &str = "fetch() URL is invalid (ERR_INVALID_URL)";
/// hyper's words for an answer it could not read, which Bun's fetch calls
/// a Malformed_HTTP_Response.
const HYPER_PARSE: [&str; 8] = [
    "invalid HTTP method parsed",
    "invalid HTTP version parsed",
    "invalid HTTP status-code parsed",
    "invalid HTTP header parsed",
    "invalid URI",
    "message head is too large",
    "unexpected transfer-encoding parsed",
    "content-length parsed multiple times",
];
/// hyper's words for a connection that ended before the answer's head.
const HYPER_CLOSED: &str = "connection closed before message completed";

/// Bun's fetch for an answer it could not read, naming the URL as the WHATWG
/// parser writes it back.
fn malformed(href: &str) -> String {
    format!(
        "Malformed_HTTP_Response fetching \"{href}\". For more information, pass `verbose: true` in the second argument to fetch()"
    )
}

/// libuv's name of a connect error Bun's fetch says is no route.
fn unreachable_code(e: &std::io::Error) -> Option<&'static str> {
    let errno = rustix::io::Errno::from_io_error(e)?;
    [
        (rustix::io::Errno::HOSTUNREACH, "EHOSTUNREACH"),
        (rustix::io::Errno::NETUNREACH, "ENETUNREACH"),
    ]
    .into_iter()
    .find(|(n, _)| *n == errno)
    .map(|(_, code)| code)
}

/// `connectWhy()` of what Bun's fetch throws for an I/O failure: a refusal
/// is nothing listening, a name that does not resolve is getaddrinfo's
/// words, a connection closed or reset before the answer is ECONNRESET, no
/// route to the host is the fetch's typo hint, and a TLS handshake that
/// fails on anything but the certificate is EPROTO.
fn fetch_io_why(e: &std::io::Error, host: &str) -> String {
    use std::io::ErrorKind as K;
    // reqwest wraps the stream's error in one of its own, and io::Error's
    // source() skips the error it holds, so walk in by hand
    if let Some(inner) = e.get_ref() {
        if let Some(io) = inner.downcast_ref::<std::io::Error>() {
            return fetch_io_why(io, host);
        }
        if let Some(tls) = inner.downcast_ref::<rustls::Error>() {
            return tls_why(tls);
        }
    }
    match e.kind() {
        K::ConnectionRefused => return "nothing listening".into(),
        K::ConnectionReset | K::ConnectionAborted | K::BrokenPipe | K::UnexpectedEof => {
            return CLOSED.into();
        }
        _ => {}
    }
    if let Some(code) = unreachable_code(e) {
        return format!("{code}: Was there a typo in the url or port?");
    }
    if dns_failed(&e.to_string()) {
        return format!("getaddrinfo ENOTFOUND {host}");
    }
    e.to_string()
}

/// A TLS failure: the handshake's own is Bun's EPROTO; one on the
/// certificate keeps rustls's words, since BoringSSL's name for it hangs on
/// the chain the server sent, which the error does not carry.
fn tls_why(e: &rustls::Error) -> String {
    match e {
        rustls::Error::InvalidCertificate(_) => e.to_string(),
        _ => TLS_FAILED.into(),
    }
}

/// `connectWhy()` of a probe's fetch that failed with no answer.
fn fetch_why(e: &reqwest::Error, href: &str, host: &str) -> String {
    if e.is_builder() {
        return BAD_URL.into();
    }
    let mut chain = vec![e.to_string()];
    let mut src = std::error::Error::source(e);
    while let Some(s) = src {
        if let Some(io) = s.downcast_ref::<std::io::Error>() {
            return fetch_io_why(io, host);
        }
        if let Some(tls) = s.downcast_ref::<rustls::Error>() {
            return tls_why(tls);
        }
        let words = s.to_string();
        if HYPER_PARSE.contains(&words.as_str()) {
            return malformed(href);
        }
        if words == HYPER_CLOSED {
            return CLOSED.into();
        }
        chain.push(words);
        src = s.source();
    }
    let words = chain.join(": ");
    if dns_failed(&words) {
        return format!("getaddrinfo ENOTFOUND {host}");
    }
    words
}

pub(crate) fn dns_failed(words: &str) -> bool {
    let w = words.to_ascii_lowercase();
    w.contains("dns error")
        || w.contains("failed to lookup address")
        || w.contains("name or service not known")
        || w.contains("nodename nor servname")
}

fn client() -> Option<reqwest::Client> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(HTTP_TIMEOUT)
        .build()
        .ok()
}

/// `probeHttp()`
pub async fn probe_http(url: &str, expect: Option<u16>) -> ProbeResult {
    let t0 = Instant::now();
    let Some(client) = client() else {
        return fail("no http client", None);
    };
    // the url crate is a WHATWG parser, as Bun's fetch is: a URL it refuses
    // Bun refuses too, and the href is what Bun names in its errors
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return fail(BAD_URL, None);
    };
    let host = parsed.host_str().map(String::from).unwrap_or_default();
    let href = parsed.as_str().to_string();
    match client.get(parsed).send().await {
        Ok(res) => {
            let status = res.status().as_u16();
            drop(res);
            let ms = ms_since(t0);
            let good = match expect {
                Some(e) => status == e,
                None => (200..400).contains(&status),
            };
            if good {
                pass(Some(&format!("{status} in {ms}ms")))
            } else {
                let not = expect.map_or(String::new(), |e| format!(", not {e}"));
                fail(&format!("answered {status}{not}"), Some(&format!("{ms}ms")))
            }
        }
        Err(e) if e.is_timeout() => {
            fail(&format!("no answer in {}s", HTTP_TIMEOUT.as_secs()), None)
        }
        Err(e) => fail(&fetch_why(&e, &href, &host), None),
    }
}

/// `probePort()`. `Bun.connect` throws ECONNREFUSED for every connection
/// that fails once the name resolves (no route to an IPv6 host included),
/// so every such failure is nothing listening. A host in brackets is the
/// address inside them, as Bun dials it.
pub async fn probe_port(host: &str, port: u16) -> ProbeResult {
    let t0 = Instant::now();
    let bare = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    let dial = async {
        let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((bare, port))
            .await
            .map_err(|_| format!("getaddrinfo ENOTFOUND {host}"))?
            .collect();
        let mut last = format!("getaddrinfo ENOTFOUND {host}");
        for a in addrs {
            match tokio::net::TcpStream::connect(a).await {
                Ok(s) => {
                    drop(s);
                    return Ok(());
                }
                Err(_) => last = "nothing listening".into(),
            }
        }
        Err(last)
    };
    match tokio::time::timeout(PORT_TIMEOUT, dial).await {
        Ok(Ok(())) => pass(Some(&format!("open in {}ms", ms_since(t0)))),
        Ok(Err(why)) => fail(&why, None),
        Err(_) => fail(&format!("no answer in {}s", PORT_TIMEOUT.as_secs()), None),
    }
}

/// What a task check says where this server has no task hub (a test's
/// deps; the server's own have one).
pub(crate) const NO_TASKS: &str = "this server has no task hub";

/// `probeTask()`: a task's status as a state.
async fn probe_task(repo: &Repo, task: &str, deps: &ProbeDeps) -> Result<ProbeResult, String> {
    let Some(status) = &deps.task_status else {
        return Err(NO_TASKS.into());
    };
    let Some((status, code)) = status(repo.clone(), task.to_string()).await? else {
        return Ok(fail(&format!("no task named {task}"), None));
    };
    Ok(match status.as_str() {
        "running" => pass(Some("running")),
        "backoff" => ProbeResult::Healing {
            why: "keep running restarts it".into(),
        },
        "gave-up" => ProbeResult::GaveUp {
            why: "keep running gave up on it".into(),
        },
        // the task hub's words: exited is a clean exit, failed any other
        "exited" => fail("exited cleanly", None),
        // a task nobody started, or one stopped by hand, is not a failure
        "idle" => ProbeResult::off_why("not started"),
        "stopped" => ProbeResult::off_why("stopped by hand"),
        _ => match code {
            Some(c) => fail(
                &format!("exited {}", canopy_core::js::number_string(c)),
                None,
            ),
            None => fail("died", None),
        },
    })
}

fn compose_argv(file: Option<&str>, rest: &[&str]) -> Vec<String> {
    let mut argv = vec!["docker".to_string(), "compose".to_string()];
    if let Some(f) = file {
        argv.push("-f".into());
        argv.push(f.into());
    }
    argv.extend(rest.iter().map(|s| s.to_string()));
    argv
}

/// One row of `docker compose ps --format json`, its three fields when
/// they are strings.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ComposeRow {
    pub state: Option<String>,
    pub health: Option<String>,
    pub status: Option<String>,
}

fn compose_row(v: &Value) -> Option<ComposeRow> {
    let o = v.as_object()?;
    let s = |k: &str| o.get(k).and_then(Value::as_str).map(String::from);
    Some(ComposeRow {
        state: s("State"),
        health: s("Health"),
        status: s("Status"),
    })
}

/// `composeRows()`: one object per line (newer) or one array (older);
/// either way, the service's rows.
pub fn compose_rows(out: &str) -> Vec<ComposeRow> {
    let text = js_trim(out);
    if text.is_empty() {
        return vec![];
    }
    let parse = |t: &str| serde_json::from_str::<Value>(t).ok();
    let items: Vec<Option<Value>> = match parse(text) {
        Some(Value::Array(a)) => a.into_iter().map(Some).collect(),
        Some(v) => vec![Some(v)],
        None => text.split('\n').map(parse).collect(),
    };
    items.iter().flatten().filter_map(compose_row).collect()
}

async fn probe_compose(repo: &Repo, service: &str, file: Option<&str>, run: &RunFn) -> ProbeResult {
    let argv = compose_argv(file, &["ps", "--format", "json", service]);
    let r = run(argv, repo.path.clone(), COMPOSE_TIMEOUT).await;
    if r.code != 0 {
        let line = last_line(&r);
        return fail(
            &some(line).unwrap_or_else(|| format!("docker compose exited {}", r.code)),
            None,
        );
    }
    let rows = compose_rows(&r.stdout);
    if rows.is_empty() {
        return fail(&format!("{service} is not running"), None);
    }
    let bad = rows.iter().find(|x| {
        x.state.as_deref() != Some("running")
            || x.health
                .as_deref()
                .is_some_and(|h| !h.is_empty() && h != "healthy")
    });
    if let Some(b) = bad {
        let health = b
            .health
            .as_deref()
            .filter(|h| !h.is_empty())
            .map_or(String::new(), |h| format!(", {h}"));
        return fail(
            &format!(
                "{service} {}{health}",
                b.state.as_deref().unwrap_or("unknown")
            ),
            b.status.as_deref(),
        );
    }
    pass(rows[0].status.as_deref())
}

async fn probe_command(repo: &Repo, cmd: &str, run: &RunFn) -> ProbeResult {
    let argv = vec!["sh".to_string(), "-lc".to_string(), cmd.to_string()];
    let r = run(argv, repo.path.clone(), COMMAND_TIMEOUT).await;
    let line = last_line(&r);
    if r.code == 0 {
        pass(some(line).as_deref())
    } else {
        fail(
            &some(line).unwrap_or_else(|| format!("exited {}", r.code)),
            Some(&format!("exit {}", r.code)),
        )
    }
}

fn word<'a>(c: &'a Value, key: &str) -> Option<&'a str> {
    c.get(key).and_then(Value::as_str)
}

async fn kind_probe(c: &Value, repo: &Repo, deps: &ProbeDeps) -> Result<ProbeResult, String> {
    Ok(match word(c, "kind").unwrap_or("") {
        "http" => {
            let expect = c
                .get("expect")
                .and_then(Value::as_u64)
                .and_then(|e| u16::try_from(e).ok());
            probe_http(word(c, "url").unwrap_or(""), expect).await
        }
        "port" => {
            let port = c
                .get("port")
                .and_then(Value::as_u64)
                .and_then(|p| u16::try_from(p).ok())
                .unwrap_or(0);
            probe_port(word(c, "host").unwrap_or("127.0.0.1"), port).await
        }
        "task" => return probe_task(repo, word(c, "task").unwrap_or(""), deps).await,
        "compose" => {
            probe_compose(
                repo,
                word(c, "service").unwrap_or(""),
                word(c, "file"),
                &deps.run,
            )
            .await
        }
        _ => probe_command(repo, word(c, "run").unwrap_or(""), &deps.run).await,
    })
}

/// `probeFor()`: what a check's probe does; with `while`, only while that
/// task runs.
pub fn probe_for(c: &Value, repo: &Repo, deps: &ProbeDeps) -> crate::health::ProbeFn {
    let (c, repo, deps) = (c.clone(), repo.clone(), deps.clone());
    Arc::new(move || {
        let (c, repo, deps) = (c.clone(), repo.clone(), deps.clone());
        Box::pin(async move {
            if let Some(during) = word(&c, "while") {
                let Some(status) = &deps.task_status else {
                    return Err(NO_TASKS.into());
                };
                let t = status(repo.clone(), during.to_string()).await?;
                // backoff is the task coming back: what it serves is meant to be up
                let up = t.is_some_and(|(s, _)| s == "running" || s == "backoff");
                if !up {
                    return Ok(ProbeResult::off_why(&format!("only while {during} runs")));
                }
            }
            kind_probe(&c, &repo, &deps).await
        })
    })
}

/// `healFor()`: its `fix`, else what its kind restarts, else nothing (an
/// http or port check with no fix heals by no hand of canopy's).
pub fn heal_for(c: &Value, repo: &Repo, deps: &ProbeDeps) -> Option<Heal> {
    let ran = |argv: Vec<String>| -> Heal {
        let (run, path) = (deps.run.clone(), repo.path.clone());
        Heal::Run(Arc::new(move || {
            let (run, path, argv) = (run.clone(), path.clone(), argv.clone());
            Box::pin(async move {
                let r = run(argv, path, 60_000).await;
                if r.code == 0 {
                    Ok(())
                } else {
                    Err(some(last_line(&r)).unwrap_or_else(|| format!("exited {}", r.code)))
                }
            })
        }))
    };
    if let Some(fix) = word(c, "fix") {
        return Some(ran(vec!["sh".into(), "-lc".into(), fix.into()]));
    }
    match word(c, "kind") {
        Some("task") => Some(match &deps.restart_task {
            Some(restart) => {
                let (restart, repo) = (restart.clone(), repo.clone());
                let task = word(c, "task").unwrap_or("").to_string();
                Heal::Run(Arc::new(move || restart(repo.clone(), task.clone())))
            }
            None => Heal::Unwired("this server cannot restart tasks".into()),
        }),
        Some("compose") => Some(ran(compose_argv(
            word(c, "file"),
            &["restart", word(c, "service").unwrap_or("")],
        ))),
        _ => None,
    }
}

/// a run in the middle of a turn
fn working(s: Option<&str>) -> bool {
    matches!(s, Some("working" | "waiting"))
}

fn probe_timeout(c: &Value) -> Duration {
    Duration::from_millis(match word(c, "kind") {
        Some("command") => COMMAND_TIMEOUT + 3_000,
        Some("compose") => COMPOSE_TIMEOUT + 3_000,
        _ => 8_000,
    })
}

pub type ReposFn = Arc<dyn Fn() -> BoxFuture<'static, Vec<Repo>> + Send + Sync>;
pub type ConfigFn = Arc<dyn Fn() -> Result<Value, String> + Send + Sync>;
pub type ReadFileFn = Arc<dyn Fn(Repo) -> BoxFuture<'static, Option<String>> + Send + Sync>;

/// What `RepoHealth` is started with (`RepoHealthDeps`).
pub struct RepoHealthDeps {
    pub hub: Arc<HealthHub>,
    pub probes: ProbeDeps,
    pub repos: ReposFn,
    pub own: crate::app::OwnRepoFn,
    pub seed: Arc<dyn Fn(&Repo) -> bool + Send + Sync>,
    /// the config's raw JSON, whose `health` is canopy's layer
    pub config: ConfigFn,
    /// a repo's health file's text, or None; the default reads it from disk
    /// or over ssh
    pub read_file: Option<ReadFileFn>,
    pub config_dir: Option<String>,
}

/// `{ checks, errors }`: a repo's merged checks and its file's errors.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RepoHealthInfo {
    pub checks: Vec<Value>,
    pub errors: Vec<String>,
}

impl RepoHealthInfo {
    pub fn to_json(&self) -> Value {
        json!({ "checks": self.checks, "errors": self.errors })
    }
}

/// `healthFor()`: canopy's checks for a repo, the config's `health` list
/// for its path normalized as `loadConfig` does.
pub fn health_for(raw: &Value, path: &str) -> Vec<Value> {
    raw.get("health")
        .filter(|h| h.is_object())
        .and_then(|h| h.get(path))
        .map(|list| normalize_checks(list).0)
        .unwrap_or_default()
}

/// `readRepoFile()`: the file from disk, or over ssh for a repo on another
/// host; a forge-only repo has none.
async fn read_repo_file(repo: &Repo) -> Option<String> {
    if repo.forge.is_some() {
        return None;
    }
    let loc = parse_locator(&repo.path);
    match loc.host {
        None => {
            let file = join(&loc.path, HEALTH_FILE);
            tokio::task::spawn_blocking(move || {
                std::fs::read(file)
                    .ok()
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
            })
            .await
            .ok()
            .flatten()
        }
        Some(host) => {
            let file = format!("{}/{HEALTH_FILE}", loc.path);
            let r = on_host(
                Some(&host),
                &["cat".to_string(), file],
                &ExecOptions {
                    timeout_ms: Some(15_000),
                    ..ExecOptions::default()
                },
            )
            .await;
            (r.code == 0).then_some(r.stdout)
        }
    }
}

#[derive(Default)]
struct Kept {
    /// the def each check was last added with, so a sync re-adds only what moved
    keys: HashMap<String, String>,
    info: HashMap<String, RepoHealthInfo>,
    remote_files: HashMap<String, (Instant, Option<String>)>,
    /// the status each live run last had, so the end of a turn is seen once
    run_status: HashMap<String, String>,
}

/// `RepoHealth`.
pub struct RepoHealth {
    deps: RepoHealthDeps,
    kept: Mutex<Kept>,
    syncing: tokio::sync::Mutex<()>,
    again: AtomicBool,
    stopped: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl RepoHealth {
    pub fn new(deps: RepoHealthDeps) -> Arc<RepoHealth> {
        Arc::new(RepoHealth {
            deps,
            kept: Mutex::new(Kept::default()),
            syncing: tokio::sync::Mutex::new(()),
            again: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
        })
    }

    /// Syncs every `every` until stopped.
    pub fn every(self: &Arc<Self>, every: Duration) {
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                let Some(rh) = me.upgrade() else {
                    return;
                };
                if rh.stopped.load(Ordering::SeqCst) {
                    return;
                }
                rh.sync().await;
            }
        });
    }

    /// what a repo's checks are, merged, with its file's errors
    pub fn of(&self, repo_id: &str) -> RepoHealthInfo {
        lock(&self.kept)
            .info
            .get(repo_id)
            .cloned()
            .unwrap_or_default()
    }

    /// One sync at a time; a call while one runs asks for one more after it.
    pub async fn sync(&self) {
        self.again.store(true, Ordering::SeqCst);
        let _turn = self.syncing.lock().await;
        while self.again.swap(false, Ordering::SeqCst) && !self.stopped.load(Ordering::SeqCst) {
            self.sync_once().await;
        }
    }

    /// `onRun()`: a run changed. When one stops working on a repo, that
    /// repo's checks that are down or gave up are probed again now. A run
    /// first seen at rest ended no turn.
    pub fn on_run(&self, run_id: &str, repo_id: &str, status: &str) {
        let was = {
            let mut k = lock(&self.kept);
            let was = k.run_status.get(run_id).cloned();
            if working(Some(status)) || status == "idle" {
                k.run_status.insert(run_id.into(), status.into());
            } else {
                k.run_status.remove(run_id);
            }
            was
        };
        if !working(was.as_deref()) || working(Some(status)) || self.stopped.load(Ordering::SeqCst)
        {
            return;
        }
        let hub = self.deps.hub.clone();
        for c in hub.list() {
            let mine = matches!(&c.scope, HealthScope::Repo { repo_id: r } if r == repo_id);
            if mine && is_bad(&c) {
                let (hub, id) = (hub.clone(), c.id.clone());
                tokio::spawn(async move { hub.probe_now(&id).await });
            }
        }
    }

    async fn file_of(&self, repo: &Repo) -> Option<String> {
        if let Some(read) = &self.deps.read_file {
            return read(repo.clone()).await;
        }
        if repo.host.is_none() {
            return read_repo_file(repo).await;
        }
        if let Some((at, text)) = lock(&self.kept).remote_files.get(&repo.path)
            && at.elapsed() < REMOTE_FILE_TTL
        {
            return text.clone();
        }
        let text = read_repo_file(repo).await;
        lock(&self.kept)
            .remote_files
            .insert(repo.path.clone(), (Instant::now(), text.clone()));
        text
    }

    async fn sync_once(&self) {
        let hub = self.deps.hub.clone();
        let cfg = (self.deps.config)().unwrap_or(Value::Null);
        let mut seen: Vec<String> = vec![];
        let mut repo_ids: Vec<String> = vec![];
        for repo in (self.deps.repos)().await {
            if self.stopped.load(Ordering::SeqCst) {
                return;
            }
            let text = self.file_of(&repo).await;
            let (file_checks, errors) = match &text {
                None => (vec![], vec![]),
                Some(t) => parse_health_file(t),
            };
            let canopy = health_for(&cfg, &repo.path);
            if file_checks.is_empty() && canopy.is_empty() && errors.is_empty() {
                continue;
            }
            repo_ids.push(repo.id.clone());
            let ctx = CheckContext {
                own: (self.deps.own)(repo.clone()).await,
                local: repo.host.is_none() && repo.forge.is_none(),
                seed: (self.deps.seed)(&repo),
            };
            let checks = merge_checks(&file_checks, &canopy, ctx);
            lock(&self.kept).info.insert(
                repo.id.clone(),
                RepoHealthInfo {
                    checks: checks.clone(),
                    errors,
                },
            );
            for c in &checks {
                let name = word(c, "name").unwrap_or("");
                let id = repo_check_id(&repo.id, name);
                seen.push(id.clone());
                let key = json!([c, repo.path]).to_string();
                {
                    let mut k = lock(&self.kept);
                    if k.keys.get(&id) == Some(&key) && hub.has(&id) {
                        continue;
                    }
                    k.keys.insert(id.clone(), key);
                }
                hub.add(self.def_of(&repo, c, &id));
                if let Some(why) = word(c, "blocked") {
                    hub.report(&id, ProbeResult::off_why(why));
                }
            }
        }
        lock(&self.kept).info.retain(|id, _| repo_ids.contains(id));
        for id in hub.ids("repo:") {
            if seen.contains(&id) {
                continue;
            }
            hub.remove(&id);
            lock(&self.kept).keys.remove(&id);
        }
    }

    fn def_of(&self, repo: &Repo, c: &Value, id: &str) -> CheckDef {
        let heal = HealMode::parse(&heal_of(c)).unwrap_or(HealMode::Button);
        let base = CheckDef::fed(
            id,
            word(c, "name").unwrap_or(""),
            HealthScope::Repo {
                repo_id: repo.id.clone(),
            },
            heal,
        );
        if c.get("blocked").is_some() {
            return base;
        }
        let every = c
            .get("every")
            .and_then(Value::as_f64)
            .unwrap_or(CHECK_EVERY as f64);
        let do_heal = heal_for(c, repo, &self.deps.probes);
        CheckDef {
            // the Bun hub's setInterval: an every past about 24.8 days polls
            // every millisecond there, where Duration::from_secs_f64 panicked
            // here and dropped the sync's later checks
            every: Some(canopy_core::js::timer_delay(every * 1000.0)),
            probe: Some(probe_for(c, repo, &self.deps.probes)),
            timeout: Some(probe_timeout(c)),
            heal_timeout: do_heal.as_ref().map(|_| Duration::from_secs(65)),
            do_heal,
            ..base
        }
    }

    /// `GET /api/repos/health?id=` a repo's merged checks; `POST` with a
    /// check stores it in canopy's layer; `DELETE ?id=&name=` takes one out.
    pub async fn handle(
        &self,
        method: &str,
        query: &HashMap<String, String>,
        body: &[u8],
        repo: Option<Repo>,
    ) -> (StatusCode, Value) {
        let id = query.get("id").cloned().unwrap_or_default();
        let Some(repo) = repo else {
            return (
                StatusCode::NOT_FOUND,
                json!({ "error": format!("no repo {id}") }),
            );
        };
        let known = |info: RepoHealthInfo| -> (StatusCode, Value) {
            // a health file whose JSON serde cannot hold (a number past a
            // double, a lone surrogate) leaves its checks unknown
            let unheld = info
                .errors
                .iter()
                .filter_map(|e| e.strip_prefix(&format!("{HEALTH_FILE} is not JSON: ")))
                .any(|detail| !detail.starts_with("JSON Parse error: "));
            if unheld {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": format!("{HEALTH_FILE} holds JSON this server cannot read") }),
                );
            }
            (StatusCode::OK, info.to_json())
        };
        match method {
            "GET" => known(self.of(&repo.id)),
            "POST" | "DELETE" => {
                let (name, check) = if method == "POST" {
                    // a body serde_json cannot hold (a number past a double,
                    // a lone surrogate) is malformed
                    let parsed = match canopy_core::jsjson::parse(&String::from_utf8_lossy(body)) {
                        Ok(v) => v.unwrap_or(Value::Null),
                        Err(_) => {
                            return (
                                StatusCode::BAD_REQUEST,
                                json!({ "error": "malformed body" }),
                            );
                        }
                    };
                    match normalize_check(&parsed) {
                        Ok(c) => (word(&c, "name").unwrap_or_default().to_owned(), Some(c)),
                        Err(e) => return (StatusCode::BAD_REQUEST, json!({"error":e})),
                    }
                } else {
                    (query.get("name").cloned().unwrap_or_default(), None)
                };
                let Some(config) = self.deps.config_dir.clone() else {
                    return (
                        StatusCode::NOT_IMPLEMENTED,
                        json!({ "error": "this server has no config folder to keep checks in" }),
                    );
                };
                let saved = tokio::task::spawn_blocking(move || {
                    canopy_core::store::set_health_check_at(&config, &repo.path, &name, check)
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r);
                if let Err(e) = saved {
                    return (StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": e }));
                }
                self.sync().await;
                known(self.of(&repo.id))
            }
            _ => (
                StatusCode::METHOD_NOT_ALLOWED,
                json!({ "error": "method not allowed" }),
            ),
        }
    }

    // a hook the runs port calls; until then only the tests do
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests;
