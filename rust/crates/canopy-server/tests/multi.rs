//! One page, two backends (src/server/multi.test.ts at 841a667b): two
//! canopy-server processes on scratch roots, free ports and config dirs of
//! their own, each with a checkout of the same remote at `proj` and B with a
//! repo of its own. The page's api layer drives them from bun
//! (`src/core/testdata/multi-backends.ts`) with a registry that names both.
//! Shells are plain ptys (`CANOPY_TMUX=0`), so neither server starts a tmux
//! server. Each server has a scratch HOME, and its PATH starts with
//! stand-ins for `claude`, `codex` and `agy` that fail, so no real harness
//! runs.
//!
//! The gate runs two ways. `two_backends_behind_one_page` keeps it in its
//! default log mode, as the TS test ran it, and a request from loopback is
//! the page's (`CANOPY_LOOPBACK_AUTH=1`). The `_under_enforce` test runs it
//! as production does (`CANOPY_CALLERS=enforce`, no loopback sign-in): the
//! page signs in to each backend with the first code its log printed,
//! through the page's own pair, first-code and claim calls, and keeps each
//! token under that backend's origin. Its calls carry A's origin, which B
//! lists in `CANOPY_ORIGINS` as a second backend behind one page does. The
//! same four cases then run with those tokens and the tickets they ask for,
//! and a fifth checks what each gate refuses.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const SERVER: &str = env!("CARGO_BIN_EXE_canopy-server");

fn harness() -> String {
    format!(
        "{}/../../../src/core/testdata/multi-backends.ts",
        env!("CARGO_MANIFEST_DIR")
    )
}

fn repo_root() -> String {
    format!("{}/../../..", env!("CARGO_MANIFEST_DIR"))
}

fn bun() -> String {
    canopy_core::exec::which("bun").unwrap_or_else(|| "/usr/local/bin/bun".into())
}

/// git in `dir` with a scratch HOME, so no global config (signing, hooks)
/// reaches the fixture.
fn git(dir: &Path, home: &Path, words: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(words)
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::null())
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {words:?} in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A repo at `dir` with one commit and `origin` set, when given.
fn make_repo(dir: &Path, home: &Path, subject: &str, origin: Option<&str>) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, home, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("README.md"), format!("{subject}\n")).unwrap();
    git(dir, home, &["add", "README.md"]);
    git(
        dir,
        home,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-m",
            subject,
        ],
    );
    if let Some(origin) = origin {
        git(dir, home, &["remote", "add", "origin", origin]);
    }
}

/// A server this test started, killed when it goes.
struct Server {
    child: Child,
    log: PathBuf,
    base: String,
    /// the first sign-in code its log printed, under enforce
    first_code: Option<String>,
}

/// How a server checks who calls.
enum Gate<'a> {
    /// `CANOPY_CALLERS` unset, so the check only logs, and a request from
    /// loopback is the page's (`CANOPY_LOOPBACK_AUTH=1`)
    Log,
    /// `CANOPY_CALLERS=enforce` with no loopback sign-in, and the other
    /// pages' origins allowed to drive it (`CANOPY_ORIGINS`), when any
    Enforce { origins: Option<&'a str> },
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn log_text(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }
}

/// A bin folder whose `claude`, `codex` and `agy` fail at once. It heads a
/// server's PATH, so the capacity readers and the harness probe never run
/// the real ones (`find_binary` looks on PATH first).
fn stand_ins(scratch: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let bin = scratch.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for name in ["claude", "codex", "agy"] {
        let path = bin.join(name);
        std::fs::write(&path, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    bin
}

/// canopy-server on a free port for `root`, with `name`'s own HOME and
/// config dir under `scratch`, checking callers as `gate` says. The port is
/// read off its ready line, and under enforce the first sign-in code off
/// the line that prints it.
fn start(scratch: &Path, name: &str, root: &Path, gate: &Gate<'_>) -> Server {
    let home = scratch.join(format!("home-{name}"));
    let config = scratch.join(format!("config-{name}"));
    let web = scratch.join("web");
    let tmp = scratch.join(format!("tmp-{name}"));
    for d in [&home, &config, &web, &tmp] {
        std::fs::create_dir_all(d).unwrap();
    }
    let path = format!(
        "{}:/usr/local/bin:/usr/bin:/bin",
        stand_ins(scratch).display()
    );
    // the shared remote is not real; no background fetch should try it
    std::fs::write(config.join("config.json"), r#"{"fetch":false}"#).unwrap();
    let log = scratch.join(format!("server-{name}.log"));
    let out = std::fs::File::create(&log).unwrap();
    let err = out.try_clone().unwrap();
    let mut command = Command::new(SERVER);
    command
        .args(["--port", "0", "--host", "127.0.0.1", "--web"])
        .arg(&web)
        .arg(root)
        .env_clear()
        .env("PATH", path)
        .env("HOME", &home)
        .env("TMPDIR", &tmp)
        .env("SHELL", "/bin/sh")
        .env("TERM", "xterm-256color")
        .env("LANG", "C.UTF-8")
        .env("NODE_ENV", "test")
        .env("CANOPY_CONFIG_DIR", &config)
        .env("CANOPY_TMUX", "0")
        .env("CANOPY_PREVIEW_PORTS", "0")
        .env("CANOPY_NO_DESKTOP", "1")
        .env("CANOPY_AGENT_SCAN", "0")
        .env("CANOPY_TAILCHAN_URL", "off");
    let enforce = match gate {
        Gate::Log => {
            command.env("CANOPY_LOOPBACK_AUTH", "1");
            false
        }
        Gate::Enforce { origins } => {
            command.env("CANOPY_CALLERS", "enforce");
            if let Some(origins) = origins {
                command.env("CANOPY_ORIGINS", origins);
            }
            true
        }
    };
    let child = command
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .spawn()
        .expect("canopy-server starts");
    let mut server = Server {
        child,
        log,
        base: String::new(),
        first_code: None,
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let text = server.log_text();
        let addr = text
            .lines()
            .find_map(|l| l.strip_prefix("canopy-server on http://"))
            .and_then(|rest| rest.split(' ').next());
        // under enforce the way in is the code the log prints, whichever
        // line comes first
        let code = canopy_core::tenant::first_code_in(&text);
        if let Some(addr) = addr
            && (!enforce || code.is_some())
        {
            server.base = format!("http://{addr}");
            server.first_code = code.filter(|_| enforce);
            return server;
        }
        if let Ok(Some(status)) = server.child.try_wait() {
            panic!("canopy-server {name} exited ({status}) before it was ready:\n{text}");
        }
        assert!(
            Instant::now() < deadline,
            "canopy-server {name} was not ready in 60 s:\n{text}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The harness for one case against both servers, with `env` on top: its
/// output, and whether it passed.
fn run_case(a: &Server, b: &Server, case: &str, env: &[(&str, &str)]) -> (bool, String) {
    let mut child = Command::new(bun())
        .current_dir(repo_root())
        .arg(harness())
        .arg(case)
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        // the real HOME, so a version manager's bun shim still finds bun
        .env("HOME", std::env::var("HOME").unwrap_or_default())
        .env("MULTI_A", &a.base)
        .env("MULTI_B", &b.base)
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("bun runs the harness");
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut timed_out = false;
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            timed_out = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let out = child.wait_with_output().unwrap();
    let mut text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    // a hang says so, not an empty failure
    if timed_out {
        text.push_str(&format!("FAIL {case}: timed out after 60 s\n"));
    }
    let passed = out.status.success() && text.lines().any(|l| l == format!("ok {case}"));
    (passed, text)
}

/// The two roots under `s`: A with `proj`, B with its own `proj` (with a
/// new file in it) and `only-b`. Both `proj` checkouts name one remote.
fn roots(s: &Path) -> (PathBuf, PathBuf) {
    let home = s.join("git-home");
    std::fs::create_dir_all(&home).unwrap();
    let origin = Some("https://github.com/o/proj");
    let root_a = s.join("a");
    let root_b = s.join("b");
    make_repo(&root_a.join("proj"), &home, "made on a", origin);
    make_repo(&root_b.join("proj"), &home, "made on b", origin);
    make_repo(&root_b.join("only-b"), &home, "only on b", None);
    std::fs::write(root_b.join("proj/new.txt"), "new\n").unwrap();
    (root_a, root_b)
}

/// Runs each case in order with its env on top, then fails when any did,
/// with both servers' logs printed.
fn run_all(a: &Server, b: &Server, cases: &[(&str, &[(&str, &str)])]) {
    let mut failed = Vec::new();
    for (case, env) in cases {
        let (passed, text) = run_case(a, b, case, env);
        print!("{text}");
        if !passed {
            failed.push(format!("{case}:\n{text}"));
        }
    }
    // cargo shows these only on a failure or with --nocapture
    print!(
        "--- server a ---\n{}--- server b ---\n{}",
        a.log_text(),
        b.log_text()
    );
    let _ = std::io::stdout().flush();
    assert!(
        failed.is_empty(),
        "{} of {} cases failed (the servers' logs are above):\n{}",
        failed.len(),
        cases.len(),
        failed.join("\n")
    );
}

fn scratch() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("canopy-multi-")
        .tempdir()
        .unwrap()
}

#[test]
fn two_backends_behind_one_page() {
    let scratch = scratch();
    let s = scratch.path();
    let (root_a, root_b) = roots(s);
    let a = start(s, "a", &root_a, &Gate::Log);
    let b = start(s, "b", &root_b, &Gate::Log);

    // the four tests of multi.test.ts, in its order
    run_all(
        &a,
        &b,
        &[
            ("trees", &[]),
            ("log-and-stage", &[]),
            ("shell", &[]),
            ("events", &[]),
        ],
    );
}

#[test]
fn two_backends_behind_one_page_under_enforce() {
    let scratch = scratch();
    let s = scratch.path();
    let (root_a, root_b) = roots(s);
    let a = start(s, "a", &root_a, &Gate::Enforce { origins: None });
    // the page is A's, so B lets A's origin drive it, as a second backend
    // behind one page does
    let b = start(
        s,
        "b",
        &root_b,
        &Gate::Enforce {
            origins: Some(&a.base),
        },
    );
    let (Some(code_a), Some(code_b)) = (a.first_code.as_deref(), b.first_code.as_deref()) else {
        panic!("an enforcing server is ready only once it prints its first code");
    };
    // the browser's storage, where the page keeps its tokens between the
    // cases, and the origin every call and socket carries
    let storage = s.join("page-storage.json");
    let storage = storage.to_str().unwrap();
    let page = [
        ("MULTI_STORAGE", storage),
        ("MULTI_ORIGIN", a.base.as_str()),
    ];
    let signin = [
        page[0],
        page[1],
        ("MULTI_A_CODE", code_a),
        ("MULTI_B_CODE", code_b),
    ];

    run_all(
        &a,
        &b,
        &[
            ("signin", &signin),
            ("trees", &page),
            ("log-and-stage", &page),
            ("shell", &page),
            ("events", &page),
            ("refusals", &page),
        ],
    );
}
