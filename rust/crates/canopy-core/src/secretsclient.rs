//! One line each way over the secrets service's Unix socket (core/secretsclient.ts).

use crate::secretwire::line::{Direction, LineBuffer, ReadLine};
use crate::secretwire::{encode_line, parse_reply};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

pub const SECRETS_AWAY: &str = "the secrets service is not answering";
#[cfg(test)]
const MAX_REPLY: usize = crate::secretwire::MAX_LINE * 2;

fn error(words: &str) -> Value {
    json!({ "ok": false, "error": words })
}

pub async fn ask_secrets(socket: &Path, request: &Value, timeout: Duration) -> Value {
    let query = async {
        let mut stream = UnixStream::connect(socket).await?;
        let line = encode_line(request);
        stream.write_all(line.as_bytes()).await?;
        let mut reply = LineBuffer::default();
        let mut chunk = [0; 8192];
        loop {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                return Ok(error(SECRETS_AWAY));
            }
            match reply.push(&chunk[..n], Direction::Reply) {
                ReadLine::More => {}
                ReadLine::TooLong => {
                    return Ok(error(
                        "the secrets service answered more than a reply holds",
                    ));
                }
                ReadLine::Complete(line) => {
                    return Ok(parse_reply(&line).unwrap_or_else(|| {
                        error("the secrets service answered something unreadable")
                    }));
                }
            }
        }
    };
    tokio::time::timeout(timeout, query)
        .await
        .ok()
        .and_then(std::io::Result::ok)
        .unwrap_or_else(|| error(SECRETS_AWAY))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    async fn exchange(parts: Vec<Vec<u8>>) -> Value {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let path = dir.path().join("service.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let service = tokio::spawn(async move {
            let (mut conn, _) = listener.accept().await.unwrap();
            let expected = b"{\"t\":\"audit\",\"limit\":200}\n";
            let mut request = vec![0; expected.len()];
            conn.read_exact(&mut request).await.unwrap();
            assert_eq!(request, expected);
            for part in parts {
                if conn.write_all(&part).await.is_err() {
                    break;
                }
                tokio::task::yield_now().await;
            }
        });
        let result = ask_secrets(
            &path,
            &json!({"t":"audit","limit":200}),
            Duration::from_secs(5),
        )
        .await;
        service.await.unwrap();
        result
    }

    #[tokio::test]
    async fn reads_one_reply_and_keeps_only_protocol_fields() {
        let mut part = b"{\"ok\":true,\"data\":\"".to_vec();
        let split = "📖".as_bytes();
        part.extend_from_slice(&split[..2]);
        let mut tail = split[2..].to_vec();
        tail.extend_from_slice(b"\",\"extra\":1}\nignored");
        assert_eq!(
            exchange(vec![part, tail]).await,
            json!({"ok":true,"data":"📖"})
        );
        assert_eq!(
            exchange(vec![
                b"{\"ok\":false,\"error\":\"closed\",\"gate\":\"passkey\",\"extra\":2}\n".to_vec()
            ])
            .await,
            json!({"ok":false,"error":"closed","gate":"passkey"})
        );
        assert_eq!(parse_reply(r#"{"ok":true}"#), Some(json!({"ok":true})));
        assert_eq!(parse_reply(r#"{"ok":false}"#), None);
    }

    #[tokio::test]
    async fn returns_service_errors_for_missing_closed_silent_and_unreadable_replies() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let path = dir.path().join("service.sock");
        let info = json!({"t":"info","token":null});
        assert_eq!(
            ask_secrets(&path, &info, Duration::from_secs(1)).await,
            error(SECRETS_AWAY)
        );
        let _listener = UnixListener::bind(&path).unwrap();
        assert_eq!(
            ask_secrets(&path, &info, Duration::from_millis(20)).await,
            error(SECRETS_AWAY)
        );
        assert_eq!(
            exchange(vec![b"partial".to_vec()]).await,
            error(SECRETS_AWAY)
        );
        assert_eq!(
            exchange(vec![b"not json\n".to_vec()]).await,
            error("the secrets service answered something unreadable")
        );
        assert_eq!(
            exchange(vec![vec![b'x'; MAX_REPLY + 1]]).await,
            error("the secrets service answered more than a reply holds")
        );
    }
}
