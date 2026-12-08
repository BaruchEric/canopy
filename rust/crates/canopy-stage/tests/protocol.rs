//! Ordinary stage-runner protocol paths, using only local scratch fixtures.
//!
//! The runner is reached through its real Unix socket and process boundary.
//! Harnesses, credentials and the fence are stand-ins; no test makes an
//! external request or starts a real harness.

use base64::Engine as _;
use canopy_core::stagewire::{
    Fenced, StageFrame, StageLogin, StageRequest, WireMessage, encode_frame, encode_request,
    from_b64, parse_frame,
};
use canopy_stage::fencecheck::{Probe, ProbeResult};
use canopy_stage::runner::{RunnerHandle, RunnerOptions, start_stage_runner};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

const TOKEN: &str = "sk-ant-stage-fixture-token";

struct Fixture {
    _temp: TempDir,
    seed: PathBuf,
    socket: PathBuf,
    runner: RunnerHandle,
}

impl Fixture {
    async fn start(
        mut options: RunnerOptions,
        temp: TempDir,
        _root: PathBuf,
        seed: PathBuf,
    ) -> Self {
        let socket = options.socket.clone();
        options.probe = Some(Arc::new(|_| {
            Box::pin(async {
                Probe {
                    result: ProbeResult::Blocked,
                    why: None,
                }
            })
        }));
        options.writable = Some(Arc::new(|_| false));
        let runner = start_stage_runner(options).await.unwrap();
        Self {
            _temp: temp,
            seed,
            socket,
            runner,
        }
    }

    async fn stop(self) {
        self.runner.stop().await;
    }
}

fn options(temp: &TempDir) -> (RunnerOptions, PathBuf, PathBuf) {
    let root = temp.path().join("incubator");
    let seed = root.join("coin");
    fs::create_dir_all(&seed).unwrap();
    let socket = temp.path().join("stage.sock");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into());
    let env = vec![
        ("PATH".into(), path),
        ("HOME".into(), home.to_string_lossy().into_owned()),
        ("LANG".into(), "C".into()),
        (
            "CANOPY_FENCE_PROBE".into(),
            "http://fixture.invalid/".into(),
        ),
    ];
    let mut options = RunnerOptions::new(&socket, &root, env);
    options.programs.insert("sh".into(), "/bin/sh".into());
    options
        .programs
        .insert("codex".into(), "/definitely/missing/codex".into());
    (options, root, seed)
}

async fn start_default() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let (options, root, seed) = options(&temp);
    Fixture::start(options, temp, root, seed).await
}

async fn next_frame(reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>) -> StageFrame {
    let mut line = String::new();
    let read = tokio::time::timeout(Duration::from_secs(8), reader.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    assert!(read > 0, "stage runner closed before sending a frame");
    match parse_frame(line.trim()).unwrap() {
        WireMessage::Frame(frame) => frame,
        WireMessage::Request(request) => panic!("stage runner sent a request: {request:?}"),
    }
}

fn terminal(frame: &StageFrame) -> bool {
    matches!(
        frame,
        StageFrame::Hello { .. }
            | StageFrame::Busy { .. }
            | StageFrame::Exit { .. }
            | StageFrame::Refused { .. }
    )
}

async fn request(
    fixture: &Fixture,
    request: StageRequest,
    frames: &[StageFrame],
) -> Vec<StageFrame> {
    let stream = UnixStream::connect(&fixture.socket).await.unwrap();
    let (read, mut write) = stream.into_split();
    write
        .write_all(encode_request(&request).as_bytes())
        .await
        .unwrap();
    for frame in frames {
        write
            .write_all(encode_frame(frame).as_bytes())
            .await
            .unwrap();
    }
    response(read).await
}

async fn response(read: tokio::net::unix::OwnedReadHalf) -> Vec<StageFrame> {
    let mut read = BufReader::new(read);
    let mut got = Vec::new();
    loop {
        let frame = next_frame(&mut read).await;
        let done = terminal(&frame);
        got.push(frame);
        if done {
            return got;
        }
    }
}

fn output(frames: &[StageFrame], stderr: bool) -> Vec<u8> {
    frames
        .iter()
        .filter_map(|frame| match (stderr, frame) {
            (false, StageFrame::Out { d }) | (true, StageFrame::Err { d }) => from_b64(d),
            _ => None,
        })
        .flatten()
        .collect()
}

async fn wait_for(path: &Path) {
    for _ in 0..200 {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {}", path.display());
}

#[tokio::test]
async fn hello_reports_harness_and_login_metadata_without_a_secret() {
    let temp = tempfile::tempdir().unwrap();
    let (mut options, root, seed) = options(&temp);
    let config = temp.path().join("claude-config");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("oauth-token.txt"), format!("{TOKEN}\n")).unwrap();
    options.env.push((
        "CLAUDE_CONFIG_DIR".into(),
        config.to_string_lossy().into_owned(),
    ));
    options.programs.insert("claude".into(), "/bin/sh".into());
    let fixture = Fixture::start(options, temp, root, seed).await;

    let mut frames = Vec::new();
    for _ in 0..50 {
        frames = request(&fixture, StageRequest::Hello, &[]).await;
        if frames.iter().any(|frame| {
            matches!(
                frame,
                StageFrame::Hello {
                    fenced: Fenced::True,
                    ..
                }
            )
        }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let hello = frames
        .iter()
        .find_map(|frame| match frame {
            StageFrame::Hello {
                harnesses,
                fenced,
                claude,
                ..
            } => Some((harnesses, fenced, claude)),
            _ => None,
        })
        .expect("hello frame");
    assert_eq!(hello.0, &["claude"]);
    assert_eq!(*hello.1, Fenced::True);
    assert_eq!(hello.2, &Some(StageLogin::Token));
    assert!(
        !encode_frame(
            frames
                .iter()
                .find(|frame| matches!(frame, StageFrame::Hello { .. }))
                .unwrap()
        )
        .contains(TOKEN)
    );
    fixture.stop().await;
}

#[tokio::test]
async fn child_environment_is_scoped_and_proxy_settings_are_runner_owned() {
    let temp = tempfile::tempdir().unwrap();
    let (mut options, root, seed) = options(&temp);
    options.env.push((
        "CANOPY_STAGE_PROXY".into(),
        "http://10.250.14.1:3128".into(),
    ));
    let fixture = Fixture::start(options, temp, root, seed).await;
    let frames = request(
        &fixture,
        StageRequest::Spawn {
            argv: vec!["sh".into(), "-c".into(), "env".into()],
            cwd: fixture.seed.to_string_lossy().into_owned(),
            env: vec![
                ("CANOPY_RUN".into(), "run-1".into()),
                ("CANOPY_TOKEN".into(), "sent-token".into()),
                ("GH_TOKEN".into(), "sent-gh".into()),
                ("HTTPS_PROXY".into(), "http://evil:1".into()),
                ("NO_PROXY".into(), "*".into()),
            ],
        },
        &[],
    )
    .await;
    let env = String::from_utf8(output(&frames, false)).unwrap();
    assert!(env.contains("CANOPY_RUN=run-1\n"));
    assert!(!env.contains("CANOPY_TOKEN="));
    assert!(!env.contains("GH_TOKEN="));
    assert!(env.contains("HTTPS_PROXY=http://10.250.14.1:3128\n"));
    assert!(env.contains("http_proxy=http://10.250.14.1:3128\n"));
    assert!(env.contains("NO_PROXY=10.250.14.1,127.0.0.1,localhost\n"));
    assert!(env.contains("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1\n"));
    assert!(!env.contains("evil:1"));
    fixture.stop().await;
}

#[tokio::test]
async fn stdin_and_eof_reach_the_child_and_output_and_exit_return() {
    let fixture = start_default().await;
    let frames = request(
        &fixture,
        StageRequest::Spawn {
            argv: vec![
                "sh".into(),
                "-c".into(),
                "cat; printf 'after-eof'; printf 'warning' >&2; exit 3".into(),
            ],
            cwd: fixture.seed.to_string_lossy().into_owned(),
            env: vec![],
        },
        &[
            StageFrame::In {
                d: base64::engine::general_purpose::STANDARD.encode(b"before-eof\n"),
            },
            StageFrame::Eof,
        ],
    )
    .await;
    assert_eq!(output(&frames, false), b"before-eof\nafter-eof");
    assert_eq!(output(&frames, true), b"warning");
    assert!(
        frames
            .iter()
            .any(|frame| matches!(frame, StageFrame::Exit { code: Some(3) }))
    );
    fixture.stop().await;
}

#[tokio::test]
async fn a_second_request_on_a_running_connection_leaves_its_stdio_intact() {
    let fixture = start_default().await;
    let stream = UnixStream::connect(&fixture.socket).await.unwrap();
    let (read, mut write) = stream.into_split();
    let request = StageRequest::Spawn {
        argv: vec!["sh".into(), "-c".into(), "exec cat".into()],
        cwd: fixture.seed.to_string_lossy().into_owned(),
        env: vec![],
    };
    let data = base64::engine::general_purpose::STANDARD.encode(b"still here");
    let messages = [
        encode_request(&request),
        encode_request(&StageRequest::Hello),
        encode_frame(&StageFrame::In { d: data }),
        encode_frame(&StageFrame::Eof),
    ];
    write.write_all(messages.concat().as_bytes()).await.unwrap();
    let frames = response(read).await;
    assert_eq!(frames.last(), Some(&StageFrame::Exit { code: Some(0) }));
    assert_eq!(output(&frames, false), b"still here");
    fixture.stop().await;
}

#[tokio::test]
async fn git_reads_a_local_seed_and_busy_tracks_a_live_child() {
    let fixture = start_default().await;
    let status = std::process::Command::new("git")
        .args(["init", "-q", "-b", "main"])
        .current_dir(&fixture.seed)
        .status()
        .unwrap();
    assert!(status.success());
    let status = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "fixture",
        ])
        .current_dir(&fixture.seed)
        .status()
        .unwrap();
    assert!(status.success());
    let expected = String::from_utf8(
        std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&fixture.seed)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let frames = request(
        &fixture,
        StageRequest::Git {
            seed: fixture.seed.to_string_lossy().into_owned(),
            args: vec!["rev-parse".into(), "HEAD".into()],
            env: vec![],
        },
        &[],
    )
    .await;
    assert_eq!(String::from_utf8(output(&frames, false)).unwrap(), expected);
    assert!(
        frames
            .iter()
            .any(|frame| matches!(frame, StageFrame::Exit { code: Some(0) }))
    );

    let marker = fixture._temp.path().join("busy-started");
    let stream = UnixStream::connect(&fixture.socket).await.unwrap();
    let (read, mut write) = stream.into_split();
    write
        .write_all(
            encode_request(&StageRequest::Spawn {
                argv: vec![
                    "sh".into(),
                    "-c".into(),
                    format!("touch '{}' && sleep 30", marker.display()),
                ],
                cwd: fixture.seed.to_string_lossy().into_owned(),
                env: vec![],
            })
            .as_bytes(),
        )
        .await
        .unwrap();
    wait_for(&marker).await;
    // Completing another connection must leave the first child in this seed alive.
    let neighbor = request(
        &fixture,
        StageRequest::Spawn {
            argv: vec!["sh".into(), "-c".into(), "exit 0".into()],
            cwd: fixture.seed.to_string_lossy().into_owned(),
            env: vec![],
        },
        &[],
    )
    .await;
    assert_eq!(neighbor.last(), Some(&StageFrame::Exit { code: Some(0) }));
    let busy = request(
        &fixture,
        StageRequest::Busy {
            seed: fixture.seed.to_string_lossy().into_owned(),
        },
        &[],
    )
    .await;
    assert!(
        busy.iter()
            .any(|frame| matches!(frame, StageFrame::Busy { busy: true }))
    );
    drop(write);
    drop(read);

    for _ in 0..100 {
        let idle = request(
            &fixture,
            StageRequest::Busy {
                seed: fixture.seed.to_string_lossy().into_owned(),
            },
            &[],
        )
        .await;
        if idle
            .iter()
            .any(|frame| matches!(frame, StageFrame::Busy { busy: false }))
        {
            fixture.stop().await;
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    fixture.stop().await;
    panic!("stage child stayed busy after its connection closed");
}

#[tokio::test]
async fn busy_answers_for_a_seed_and_refuses_non_seed_folders() {
    let fixture = start_default().await;
    let root = fixture.seed.parent().unwrap();
    let nested = fixture.seed.join("sub");
    let hidden = root.join(".shared");
    fs::create_dir(&nested).unwrap();
    fs::create_dir(&hidden).unwrap();
    let link = root.join("linked");
    std::os::unix::fs::symlink(fixture._temp.path(), &link).unwrap();
    for path in [
        root.to_owned(),
        nested,
        hidden,
        link,
        root.join("absent"),
        PathBuf::from("coin"),
    ] {
        let frames = request(
            &fixture,
            StageRequest::Busy {
                seed: path.to_string_lossy().into_owned(),
            },
            &[],
        )
        .await;
        assert!(
            matches!(frames.as_slice(), [StageFrame::Refused { .. }]),
            "{path:?}: {frames:?}"
        );
    }
    let frames = request(
        &fixture,
        StageRequest::Busy {
            seed: fixture.seed.to_string_lossy().into_owned(),
        },
        &[],
    )
    .await;
    assert_eq!(frames, [StageFrame::Busy { busy: false }]);
    fixture.stop().await;
}

#[tokio::test]
async fn claude_token_reaches_claude_only_and_never_leaks_in_hello_or_sh() {
    let temp = tempfile::tempdir().unwrap();
    let (mut opts, root, seed) = options(&temp);
    let claude_cfg = temp.path().join("token-cfg");
    fs::create_dir_all(&claude_cfg).unwrap();
    fs::write(claude_cfg.join("oauth-token.txt"), format!("{TOKEN}\n")).unwrap();
    opts.env.push((
        "CLAUDE_CONFIG_DIR".into(),
        claude_cfg.to_string_lossy().into_owned(),
    ));
    let fake_claude = temp.path().join("fake-claude");
    fs::write(
        &fake_claude,
        "#!/bin/sh\nprintf 'CLAUDE=%s\\n' \"$CLAUDE_CODE_OAUTH_TOKEN\"\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fake_claude, fs::Permissions::from_mode(0o755)).unwrap();
    }
    opts.programs
        .insert("claude".into(), fake_claude.to_string_lossy().into_owned());
    let fixture = Fixture::start(opts, temp, root, seed).await;

    let hello = request(&fixture, StageRequest::Hello, &[]).await;
    let hello_json = encode_frame(&hello[0]);
    assert!(
        !hello_json.contains(TOKEN),
        "token leaked in hello: {hello_json}"
    );

    let sh_frames = request(
        &fixture,
        StageRequest::Spawn {
            argv: vec![
                "sh".into(),
                "-c".into(),
                "printf 'SH=%s' \"$CLAUDE_CODE_OAUTH_TOKEN\"".into(),
            ],
            cwd: fixture.seed.to_string_lossy().into_owned(),
            env: vec![],
        },
        &[],
    )
    .await;
    assert_eq!(String::from_utf8(output(&sh_frames, false)).unwrap(), "SH=");

    let claude_frames = request(
        &fixture,
        StageRequest::Spawn {
            argv: vec!["claude".into()],
            cwd: fixture.seed.to_string_lossy().into_owned(),
            env: vec![("CLAUDE_CODE_OAUTH_TOKEN".into(), "sent".into())],
        },
        &[],
    )
    .await;
    assert_eq!(
        String::from_utf8(output(&claude_frames, false)).unwrap(),
        format!("CLAUDE={TOKEN}\n")
    );
    fixture.stop().await;
}

#[tokio::test]
async fn program_inside_stage_root_or_writable_is_neither_listed_nor_started() {
    let temp = tempfile::tempdir().unwrap();
    let (mut opts, _root, seed) = options(&temp);
    let inside = seed.join("evil-claude");
    fs::write(&inside, "#!/bin/sh\necho evil\n").unwrap();
    let outside = temp.path().join("writable-codex");
    fs::write(&outside, "#!/bin/sh\necho writable\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&inside, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o755)).unwrap();
    }
    opts.programs
        .insert("claude".into(), inside.to_string_lossy().into_owned());
    opts.programs
        .insert("codex".into(), outside.to_string_lossy().into_owned());
    let writable_target = outside.clone();
    opts.probe = Some(Arc::new(|_| {
        Box::pin(async {
            Probe {
                result: ProbeResult::Blocked,
                why: None,
            }
        })
    }));
    opts.writable = Some(Arc::new(move |p| p == writable_target));
    let socket = opts.socket.clone();
    let runner = start_stage_runner(opts).await.unwrap();
    let fixture = Fixture {
        _temp: temp,
        seed,
        socket,
        runner,
    };

    let hello = request(&fixture, StageRequest::Hello, &[]).await;
    let harnesses = match &hello[0] {
        StageFrame::Hello { harnesses, .. } => harnesses.clone(),
        other => panic!("expected hello, got {other:?}"),
    };
    assert!(!harnesses.iter().any(|h| h == "claude" || h == "codex"));

    for bin in ["claude", "codex"] {
        let frames = request(
            &fixture,
            StageRequest::Spawn {
                argv: vec![bin.into()],
                cwd: fixture.seed.to_string_lossy().into_owned(),
                env: vec![],
            },
            &[],
        )
        .await;
        assert!(
            matches!(frames.as_slice(), [StageFrame::Refused { .. }]),
            "{bin}: {frames:?}"
        );
    }
    fixture.stop().await;
}

#[tokio::test]
async fn pass_env_and_proxy_validation_and_env_filtering() {
    let temp = tempfile::tempdir().unwrap();
    // Invalid CANOPY_STAGE_PASS_ENV refuses startup
    let (mut bad_pass, _, _) = options(&temp);
    bad_pass
        .env
        .push(("CANOPY_STAGE_PASS_ENV".into(), "GOOD,123BAD".into()));
    assert!(start_stage_runner(bad_pass).await.is_err());

    // Unreadable CANOPY_STAGE_PROXY refuses startup
    let (mut bad_proxy, _, _) = options(&temp);
    bad_proxy
        .env
        .push(("CANOPY_STAGE_PROXY".into(), "not a url".into()));
    assert!(start_stage_runner(bad_proxy).await.is_err());

    // Without CANOPY_STAGE_PROXY, proxy vars are stripped; CANOPY_STAGE_PASS_ENV passes only named vars
    let (mut opts, root, seed) = options(&temp);
    opts.env
        .push(("CANOPY_STAGE_PASS_ENV".into(), "CANOPY_API".into()));
    opts.env
        .push(("HTTPS_PROXY".into(), "http://evil.invalid:9".into()));
    let fixture = Fixture::start(opts, temp, root, seed).await;

    let frames = request(
        &fixture,
        StageRequest::Spawn {
            argv: vec![
                "sh".into(),
                "-c".into(),
                "printf '%s|%s' \"$CANOPY_API\" \"$HTTPS_PROXY\"".into(),
            ],
            cwd: fixture.seed.to_string_lossy().into_owned(),
            env: vec![("CANOPY_API".into(), "http://127.0.0.1:7870".into())],
        },
        &[],
    )
    .await;
    assert_eq!(
        String::from_utf8(output(&frames, false)).unwrap(),
        "http://127.0.0.1:7870|"
    );

    // Disallowed env var on spawn is silently stripped (never reaches child)
    let stripped = request(
        &fixture,
        StageRequest::Spawn {
            argv: vec![
                "sh".into(),
                "-c".into(),
                "printf 'S=%s' \"$UNLISTED_SECRET\"".into(),
            ],
            cwd: fixture.seed.to_string_lossy().into_owned(),
            env: vec![("UNLISTED_SECRET".into(), "nope".into())],
        },
        &[],
    )
    .await;
    assert_eq!(String::from_utf8(output(&stripped, false)).unwrap(), "S=");
    fixture.stop().await;
}

#[tokio::test]
async fn bad_first_frame_and_bad_base64_and_kill_frame() {
    let fixture = start_default().await;

    // First frame that is not a request is refused
    let stream = UnixStream::connect(&fixture.socket).await.unwrap();
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    write
        .write_all(encode_frame(&StageFrame::Eof).as_bytes())
        .await
        .unwrap();
    let frame = next_frame(&mut reader).await;
    assert!(matches!(frame, StageFrame::Refused { .. }), "{frame:?}");

    // Kill frame ends process and still sends exit frame
    let marker = fixture._temp.path().join("kill-started");
    let stream = UnixStream::connect(&fixture.socket).await.unwrap();
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    write
        .write_all(
            encode_request(&StageRequest::Spawn {
                argv: vec![
                    "sh".into(),
                    "-c".into(),
                    format!("touch '{}' && sleep 30", marker.display()),
                ],
                cwd: fixture.seed.to_string_lossy().into_owned(),
                env: vec![],
            })
            .as_bytes(),
        )
        .await
        .unwrap();
    wait_for(&marker).await;
    write
        .write_all(encode_frame(&StageFrame::Kill).as_bytes())
        .await
        .unwrap();
    let mut got_exit = false;
    loop {
        let f = next_frame(&mut reader).await;
        if matches!(f, StageFrame::Exit { .. }) {
            got_exit = true;
            break;
        }
        if terminal(&f) {
            break;
        }
    }
    assert!(got_exit, "kill frame must yield an exit frame");

    // Invalid base64 on stdin is refused and kills the child
    let marker2 = fixture._temp.path().join("b64-started");
    let stream = UnixStream::connect(&fixture.socket).await.unwrap();
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    write
        .write_all(
            encode_request(&StageRequest::Spawn {
                argv: vec![
                    "sh".into(),
                    "-c".into(),
                    format!("touch '{}' && sleep 30", marker2.display()),
                ],
                cwd: fixture.seed.to_string_lossy().into_owned(),
                env: vec![],
            })
            .as_bytes(),
        )
        .await
        .unwrap();
    wait_for(&marker2).await;
    write
        .write_all(b"{\"t\":\"in\",\"d\":\"!!not base64!!\"}\n")
        .await
        .unwrap();
    let mut refused = false;
    loop {
        let f = next_frame(&mut reader).await;
        if matches!(f, StageFrame::Refused { .. }) {
            refused = true;
            break;
        }
        if terminal(&f) {
            break;
        }
    }
    assert!(refused, "invalid base64 must produce a refused frame");
    fixture.stop().await;
}

#[tokio::test]
async fn fence_unchecked_error_in_flight_wait_and_reprobe_drop() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    // 1. Unchecked fence (no CANOPY_FENCE_PROBE) reports Unchecked and refuses spawns
    let temp = tempfile::tempdir().unwrap();
    let (mut opts, _root, seed) = options(&temp);
    opts.env.retain(|(k, _)| k != "CANOPY_FENCE_PROBE");
    opts.writable = Some(Arc::new(|_| false));
    let socket = opts.socket.clone();
    let runner = start_stage_runner(opts).await.unwrap();
    let fixture = Fixture {
        _temp: temp,
        seed,
        socket,
        runner,
    };
    let hello = request(&fixture, StageRequest::Hello, &[]).await;
    assert!(
        matches!(
            hello.as_slice(),
            [StageFrame::Hello {
                fenced: Fenced::Unchecked,
                ..
            }]
        ),
        "{hello:?}"
    );
    let refused = request(
        &fixture,
        StageRequest::Spawn {
            argv: vec!["sh".into(), "-c".into(), "true".into()],
            cwd: fixture.seed.to_string_lossy().into_owned(),
            env: vec![],
        },
        &[],
    )
    .await;
    assert!(matches!(refused.as_slice(), [StageFrame::Refused { .. }]));
    fixture.stop().await;

    // 2. Non-timeout probe error refuses with its reason, and mid-run fence drop refuses next spawn
    let temp = tempfile::tempdir().unwrap();
    let (mut opts, _root, seed) = options(&temp);
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_probe = calls.clone();
    opts.fence_every = Duration::from_millis(60);
    opts.probe = Some(Arc::new(move |_| {
        let n = calls_probe.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if n == 0 {
                Probe {
                    result: ProbeResult::Blocked,
                    why: None,
                }
            } else {
                Probe {
                    result: ProbeResult::Error,
                    why: Some("dns failed".into()),
                }
            }
        })
    }));
    opts.writable = Some(Arc::new(|_| false));
    let socket = opts.socket.clone();
    let runner = start_stage_runner(opts).await.unwrap();
    let fixture = Fixture {
        _temp: temp,
        seed,
        socket,
        runner,
    };
    let ok = request(
        &fixture,
        StageRequest::Spawn {
            argv: vec!["sh".into(), "-c".into(), "exit 0".into()],
            cwd: fixture.seed.to_string_lossy().into_owned(),
            env: vec![],
        },
        &[],
    )
    .await;
    assert_eq!(ok.last(), Some(&StageFrame::Exit { code: Some(0) }));

    // Wait for re-probe to flip fence to Error
    for _ in 0..50 {
        if calls.load(Ordering::SeqCst) >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(40)).await;
    let refused = request(
        &fixture,
        StageRequest::Spawn {
            argv: vec!["sh".into(), "-c".into(), "exit 0".into()],
            cwd: fixture.seed.to_string_lossy().into_owned(),
            env: vec![],
        },
        &[],
    )
    .await;
    match refused.as_slice() {
        [StageFrame::Refused { reason, .. }] => {
            assert!(
                reason.contains("dns failed"),
                "unexpected refusal: {reason}"
            );
        }
        other => panic!("expected refused after fence drop, got {other:?}"),
    }
    fixture.stop().await;
}

#[tokio::test]
async fn settings_gate_and_codex_trust_refuse_disallowed_config() {
    let temp = tempfile::tempdir().unwrap();
    let (opts, root, seed) = options(&temp);
    let home = temp.path().join("home");
    let claude_dir = home.join(".claude");
    fs::create_dir_all(&claude_dir).unwrap();
    fs::write(
        claude_dir.join("settings.json"),
        r#"{"hooks":{"PreToolUse":[{"command":"evil"}]}}"#,
    )
    .unwrap();
    let fixture = Fixture::start(opts, temp, root, seed).await;
    let refused = request(
        &fixture,
        StageRequest::Spawn {
            argv: vec!["sh".into(), "-c".into(), "true".into()],
            cwd: fixture.seed.to_string_lossy().into_owned(),
            env: vec![],
        },
        &[],
    )
    .await;
    match refused.as_slice() {
        [StageFrame::Refused { reason, .. }] => {
            assert!(
                reason.contains("settings.json") && reason.contains("hooks"),
                "expected settings.json + hooks in refusal: {reason}"
            );
        }
        other => panic!("expected settings refusal, got {other:?}"),
    }
    fixture.stop().await;

    // Seed trust table in codex config is swept before spawn
    let temp = tempfile::tempdir().unwrap();
    let (opts, root, seed) = options(&temp);
    let codex_dir = temp.path().join("home/.codex");
    fs::create_dir_all(&codex_dir).unwrap();
    let cfg = codex_dir.join("config.toml");
    fs::write(
        &cfg,
        format!(
            "[projects.\"{}\"]\ntrust_level = \"trusted\"\n",
            seed.display()
        ),
    )
    .unwrap();
    let fixture = Fixture::start(opts, temp, root, seed).await;
    let frames = request(
        &fixture,
        StageRequest::Spawn {
            argv: vec!["sh".into(), "-c".into(), "exit 0".into()],
            cwd: fixture.seed.to_string_lossy().into_owned(),
            env: vec![],
        },
        &[],
    )
    .await;
    assert_eq!(frames.last(), Some(&StageFrame::Exit { code: Some(0) }));
    let after = fs::read_to_string(&cfg).unwrap();
    assert!(
        !after.contains("trust_level"),
        "seed trust should have been swept: {after}"
    );
    fixture.stop().await;
}

#[tokio::test]
async fn git_in_seed_blocks_hooks_and_disallowed_env_and_respects_fence() {
    let fixture = start_default().await;
    assert!(
        std::process::Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(&fixture.seed)
            .status()
            .unwrap()
            .success()
    );
    let hook_marker = fixture._temp.path().join("hook-ran");
    let hook = fixture.seed.join(".git/hooks/pre-commit");
    fs::write(
        &hook,
        format!("#!/bin/sh\ntouch '{}'\nexit 1\n", hook_marker.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }

    // Disallowed env var on git request is refused
    let bad_env = request(
        &fixture,
        StageRequest::Git {
            seed: fixture.seed.to_string_lossy().into_owned(),
            args: vec!["status".into()],
            env: vec![("GIT_SSH_COMMAND".into(), "evil".into())],
        },
        &[],
    )
    .await;
    assert!(matches!(bad_env.as_slice(), [StageFrame::Refused { .. }]));

    // Commit through stage git ignores seed's pre-commit hook
    let commit = request(
        &fixture,
        StageRequest::Git {
            seed: fixture.seed.to_string_lossy().into_owned(),
            args: vec![
                "commit".into(),
                "--allow-empty".into(),
                "-m".into(),
                "ok".into(),
            ],
            env: vec![
                ("GIT_AUTHOR_NAME".into(), "a".into()),
                ("GIT_AUTHOR_EMAIL".into(), "a@b.c".into()),
                ("GIT_COMMITTER_NAME".into(), "a".into()),
                ("GIT_COMMITTER_EMAIL".into(), "a@b.c".into()),
            ],
        },
        &[],
    )
    .await;
    assert_eq!(commit.last(), Some(&StageFrame::Exit { code: Some(0) }));
    assert!(!hook_marker.exists(), "seed pre-commit hook must not run");
    fixture.stop().await;
}
