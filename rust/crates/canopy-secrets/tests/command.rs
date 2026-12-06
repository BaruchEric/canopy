//! Exercise the native writer's process entry point without changing socket ownership.
use std::process::Command;
use tempfile::tempdir_in;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixListener,
};

fn writer() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_canopy-secrets"));
    cmd.env_clear();
    cmd
}

#[tokio::test]
async fn health_checks_the_configured_socket_without_opening_a_store() {
    let scratch = tempdir_in("/tmp").unwrap();
    let socket = scratch.path().join("health.sock");
    let data = scratch.path().join("unused");
    let listener = UnixListener::bind(&socket).unwrap();
    let responder = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut line = String::new();
        BufReader::new(&mut stream)
            .read_line(&mut line)
            .await
            .unwrap();
        let req: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(req, serde_json::json!({"t":"info","token":null}));
        stream
            .write_all(b"{\"ok\":true,\"data\":{}}\n")
            .await
            .unwrap();
    });
    let mut cmd = writer();
    cmd.arg("--health")
        .env("CANOPY_SECRETS_CALLER_GID", "42")
        .env("CANOPY_SECRETS_SOCKET", &socket)
        .env("CANOPY_SECRETS_DATA", &data);
    let cmd = tokio::task::spawn_blocking(move || {
        assert!(cmd.status().unwrap().success());
        cmd
    })
    .await
    .unwrap();
    responder.await.unwrap();
    let output = tokio::process::Command::from(cmd).output().await.unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(!data.exists());
}

#[test]
fn invalid_configuration_stops_before_health_or_startup() {
    for args in [vec![], vec!["--health"]] {
        let output = writer().args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            "secrets: CANOPY_SECRETS_CALLER_GID must be the group canopy reaches the socket with, set and not 0\n"
        );
    }
}
