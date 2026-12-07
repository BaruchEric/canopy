//! One page, two backends (src/server/multi.test.ts at 841a667b): two
//! canopy-server processes on scratch roots, free ports and config dirs of
//! their own, each with a checkout of the same remote at `proj` and B with a
//! repo of its own. The page's api layer drives them from bun
//! (`src/core/testdata/multi-backends.ts`) with a registry that names both.
//! Shells are plain ptys (`CANOPY_TMUX=0`), so neither server starts a tmux
//! server. The gate is in its default log mode, as the TS test ran it, and
//! a request from loopback is the page's (`CANOPY_LOOPBACK_AUTH=1`). Each
//! server has a scratch HOME, and its PATH starts with stand-ins for
//! `claude`, `codex` and `agy` that fail, so no real harness runs.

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
        .args(["-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null"])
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
/// config dir under `scratch`. The port is read off its ready line.
fn start(scratch: &Path, name: &str, root: &Path) -> Server {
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
    let child = Command::new(SERVER)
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
        .env("CANOPY_LOOPBACK_AUTH", "1")
        .env("CANOPY_PREVIEW_PORTS", "0")
        .env("CANOPY_NO_DESKTOP", "1")
        .env("CANOPY_AGENT_SCAN", "0")
        .env("CANOPY_TAILCHAN_URL", "off")
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .spawn()
        .expect("canopy-server starts");
    let mut server = Server {
        child,
        log,
        base: String::new(),
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let text = server.log_text();
        if let Some(addr) = text
            .lines()
            .find_map(|l| l.strip_prefix("canopy-server on http://"))
            .and_then(|rest| rest.split(' ').next())
        {
            server.base = format!("http://{addr}");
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

/// The harness for one case against both servers: its output, and whether
/// it passed.
fn run_case(a: &Server, b: &Server, case: &str) -> (bool, String) {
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

#[test]
fn two_backends_behind_one_page() {
    let scratch = tempfile::Builder::new()
        .prefix("canopy-multi-")
        .tempdir()
        .unwrap();
    let s = scratch.path();
    let home = s.join("git-home");
    std::fs::create_dir_all(&home).unwrap();
    let origin = Some("https://github.com/o/proj");
    let root_a = s.join("a");
    let root_b = s.join("b");
    make_repo(&root_a.join("proj"), &home, "made on a", origin);
    make_repo(&root_b.join("proj"), &home, "made on b", origin);
    make_repo(&root_b.join("only-b"), &home, "only on b", None);
    std::fs::write(root_b.join("proj/new.txt"), "new\n").unwrap();

    let a = start(s, "a", &root_a);
    let b = start(s, "b", &root_b);

    // the four tests of multi.test.ts, in its order
    let cases = ["trees", "log-and-stage", "shell", "events"];
    let mut failed = Vec::new();
    for case in cases {
        let (passed, text) = run_case(&a, &b, case);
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
