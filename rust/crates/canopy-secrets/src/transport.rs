//! The secrets service exchanges a single JSON line per Unix connection.
use canopy_core::secretwire::{
    encode_line,
    line::{Direction, LineBuffer, ReadLine},
    parse_request,
};
use serde_json::{Value, json};
use std::{future::Future, io, path::Path, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    time::timeout,
};

const IDLE: Duration = Duration::from_secs(30);

/// Set permissions before accepting the first request. An existing live listener
/// or an unrelated file at the configured path belongs to its current owner.
pub async fn bind(socket: &Path, caller_gid: u32) -> io::Result<UnixListener> {
    use canopy_core::unixsocket::socket_modes;
    use std::os::unix::fs::FileTypeExt;
    let dir = socket
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "the writer socket needs its own directory",
            )
        })?;
    tokio::fs::create_dir_all(dir).await?;
    match tokio::fs::symlink_metadata(socket).await {
        Ok(meta) if meta.file_type().is_socket() => match UnixStream::connect(socket).await {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "writer socket already in use",
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
                tokio::fs::remove_file(socket).await?
            }
            Err(e) => return Err(e),
        },
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "writer socket path is occupied",
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    socket_modes(dir, None, caller_gid)?;
    let listener = UnixListener::bind(socket)?;
    if let Err(e) = socket_modes(dir, Some(socket), caller_gid) {
        drop(listener);
        tokio::fs::remove_file(socket).await?;
        return Err(e);
    }
    Ok(listener)
}

/// Used by the writer container's health probe.
pub async fn healthy(socket: &Path) -> bool {
    canopy_core::secretsclient::ask_secrets(
        socket,
        &json!({"t":"info","token":null}),
        Duration::from_secs(4),
    )
    .await["ok"]
        == true
}

pub async fn serve_connection<F>(
    mut stream: UnixStream,
    handle: impl FnOnce(Value) -> F,
) -> io::Result<()>
where
    F: Future<Output = Result<Value, String>> + Send + 'static,
{
    let mut line = LineBuffer::default();
    let mut chunk = [0; 8192];
    let request = loop {
        let n = timeout(IDLE, stream.read(&mut chunk)).await??;
        if n == 0 {
            return Ok(());
        }
        match line.push(&chunk[..n], Direction::Request) {
            ReadLine::More => {}
            ReadLine::TooLong => break Err("the request is too long".to_owned()),
            ReadLine::Complete(text) => break parse_request(&text),
        }
    };
    let reply = match request {
        Err(error) => json!({"ok":false,"error":error}),
        // A slow accepted mutation can finish after its caller disconnects.
        Ok(request) => {
            let mut work = tokio::spawn(handle(request));
            match timeout(IDLE, &mut work).await {
                Ok(result) => result
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_else(|| json!({"ok":false,"error":"failed"})),
                Err(elapsed) => {
                    // End the connection at the idle deadline. Keep tracking the
                    // accepted write so shutdown waits for its commit and audit.
                    drop(stream);
                    let _ = work.await;
                    return Err(elapsed.into());
                }
            }
        }
    };
    timeout(IDLE, stream.write_all(encode_line(&reply).as_bytes())).await??;
    stream.shutdown().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use canopy_core::secretwire::MAX_LINE;
    #[tokio::test]
    async fn occupied_writer_path_never_replaces_a_file_or_a_running_service() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let path = dir.path().join("writer.sock");
        std::fs::write(&path, "existing").unwrap();
        assert_eq!(
            bind(&path, 42).await.unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "existing");
        std::fs::remove_file(&path).unwrap();
        let listener = UnixListener::bind(&path).unwrap();
        assert_eq!(
            bind(&path, 42).await.unwrap_err().kind(),
            io::ErrorKind::AddrInUse
        );
        let (probe, _) = listener.accept().await.unwrap();
        drop(probe);
        let service = tokio::spawn(async move {
            let (conn, _) = listener.accept().await.unwrap();
            serve_connection(conn, |req| async move {
                assert_eq!(req, json!({"t":"info","token":null}));
                Ok(json!({"ok":true,"data":{}}))
            })
            .await
            .unwrap();
        });
        assert!(healthy(&path).await);
        service.await.unwrap();
        assert!(!healthy(&path).await);
    }

    #[tokio::test]
    async fn sends_one_reply_and_removes_unrecognized_fields() {
        let (mut client, server) = UnixStream::pair().unwrap();
        let service = tokio::spawn(serve_connection(server, |req| async move {
            Ok(json!({"ok":true,"data":req}))
        }));
        client
            .write_all(b"{\"t\":\"info\",\"unused\":1}\n{\"t\":\"audit\"}\n")
            .await
            .unwrap();
        let mut ans = String::new();
        client.read_to_string(&mut ans).await.unwrap();
        assert_eq!(
            ans,
            "{\"ok\":true,\"data\":{\"t\":\"info\",\"token\":null}}\n"
        );
        service.await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn idle_deadline_closes_the_client_but_shutdown_tracks_an_accepted_write() {
        let (mut client, server) = UnixStream::pair().unwrap();
        let (entered, received) = tokio::sync::oneshot::channel();
        let (release, wait) = tokio::sync::oneshot::channel();
        let service = tokio::spawn(serve_connection(server, move |_| async move {
            entered.send(()).unwrap();
            wait.await.unwrap();
            Ok(json!({"ok":true,"data":null}))
        }));
        client.write_all(b"{\"t\":\"info\"}\n").await.unwrap();
        received.await.unwrap();
        tokio::time::advance(IDLE + Duration::from_secs(1)).await;
        let mut reply = String::new();
        client.read_to_string(&mut reply).await.unwrap();
        assert!(reply.is_empty());
        assert!(!service.is_finished());
        release.send(()).unwrap();
        assert_eq!(
            service.await.unwrap().unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }
    #[tokio::test]
    async fn oversized_and_invalid_requests_never_reach_the_service() {
        for (input, why) in [
            (vec![b'x'; MAX_LINE + 1], "the request is too long"),
            (b"!\n".to_vec(), "the request is not JSON"),
        ] {
            let (mut client, server) = UnixStream::pair().unwrap();
            let service = tokio::spawn(serve_connection(server, |_| async {
                panic!("unexpected call")
            }));
            client.write_all(&input).await.unwrap();
            let mut ans = String::new();
            client.read_to_string(&mut ans).await.unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&ans).unwrap(),
                json!({"ok":false,"error":why})
            );
            service.await.unwrap().unwrap();
        }
    }
}
