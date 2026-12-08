//! src/cli/mcp.test.ts's "the shells bundle answers initialize and refuses
//! commands other than mcp", for the shim that is left of it:
//! bin/canopy-mcp.ts, bundled with bun as the canopy service bundles it
//! into /config/bin, hands `mcp` to the canopy-rs beside it and refuses
//! every other word. Each run gets a cleared environment with a scratch
//! HOME and config dir, and the only backend is a stand-in on a port of
//! the test's own.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_canopy-rs");

/// bun's own executable, resolved once with this process's PATH so a run
/// under a scratch HOME needs no version manager's shim.
fn bun() -> String {
    let out = Command::new("bun")
        .args(["-e", "process.stdout.write(process.execPath)"])
        .env_remove("CANOPY_API")
        .env_remove("CANOPY_TOKEN")
        .env_remove("CANOPY_RUN")
        .env_remove("CANOPY_CONFIG_DIR")
        .stdin(Stdio::null())
        .output()
        .expect("bun is on PATH");
    assert!(
        out.status.success(),
        "bun: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// A backend that answers every request as GET /api/auth does for a shell.
fn auth_backend() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                let lower = line.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; length];
            let _ = reader.read_exact(&mut body);
            let answer = r#"{"you":"shell"}"#;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            );
        }
    });
    base
}

/// `bun <bundle> <words>` with only this environment, `input` on stdin.
fn shim(bun: &str, bundle: &str, words: &[&str], env: &[(&str, &str)], input: &str) -> Output {
    let mut child = Command::new(bun)
        .arg(bundle)
        .args(words)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[test]
fn the_shells_bundle_answers_initialize_and_refuses_commands_other_than_mcp() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = std::fs::canonicalize(dir.path()).unwrap();
    let scratch = scratch.to_string_lossy();
    let config = format!("{scratch}/config");
    std::fs::create_dir_all(&config).unwrap();
    let out = format!("{scratch}/bundle");
    let bun = bun();
    let entry = format!("{}/../../../bin/canopy-mcp.ts", env!("CARGO_MANIFEST_DIR"));
    let built = Command::new(&bun)
        .args(["build", &entry, "--target", "bun", "--outdir", &out])
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", scratch.as_ref())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(built.status.success(), "bun build: {}", text(&built.stderr));
    let file = format!("{out}/canopy-mcp.js");
    let base = auth_backend();
    let env = [
        ("HOME", scratch.as_ref()),
        ("CANOPY_API", base.as_str()),
        ("CANOPY_TOKEN", "env-token"),
        ("CANOPY_CONFIG_DIR", config.as_str()),
    ];

    let refused = shim(&bun, &file, &["status"], &env, "");
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        text(&refused.stderr).contains("only canopy mcp runs here"),
        "{}",
        text(&refused.stderr)
    );

    // with no canopy-rs beside it, or under ../rust/target/release, mcp says so
    let alone = shim(&bun, &file, &["mcp"], &env, "");
    assert_eq!(alone.status.code(), Some(1));
    assert!(
        text(&alone.stderr).contains(&format!("canopy mcp: no canopy-rs beside {out}")),
        "{}",
        text(&alone.stderr)
    );

    // with this build's canopy-rs beside it, initialize is answered
    let rs = format!("{out}/canopy-rs");
    std::os::unix::fs::symlink(BIN, &rs).unwrap();
    let init = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2024-11-05\"}}\n";
    let answered = shim(&bun, &file, &["mcp"], &env, init);
    assert_eq!(
        answered.status.code(),
        Some(0),
        "{}",
        text(&answered.stderr)
    );
    assert_eq!(text(&answered.stderr), "");
    let reply: serde_json::Value = serde_json::from_str(text(&answered.stdout).trim()).unwrap();
    assert_eq!(reply["id"], 1);
    assert_eq!(reply["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(reply["result"]["serverInfo"]["name"], "canopy");

    // the words after mcp, stdin and the exit code all pass through
    std::fs::remove_file(&rs).unwrap();
    std::fs::write(&rs, "#!/bin/sh\necho \"rs: $*\"\ncat\nexit 3\n").unwrap();
    std::fs::set_permissions(&rs, std::fs::Permissions::from_mode(0o755)).unwrap();
    let handed = shim(
        &bun,
        &file,
        &["mcp", "--backend", "http://b"],
        &env,
        "hello\n",
    );
    assert_eq!(text(&handed.stdout), "rs: mcp --backend http://b\nhello\n");
    assert_eq!(handed.status.code(), Some(3));
    let again = shim(&bun, &file, &["status"], &env, "");
    assert!(text(&again.stderr).contains("only canopy mcp runs here"));
    assert!(Path::new(&rs).exists());
}
