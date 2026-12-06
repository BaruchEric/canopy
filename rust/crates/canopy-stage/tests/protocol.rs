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
