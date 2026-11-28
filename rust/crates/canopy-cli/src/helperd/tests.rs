//! helperd.test.ts against peers of the test's own on free ports: a
//! websocket server that answers (the helper stays put across ping
//! rounds), one that takes the handshake and goes silent (a backend whose
//! host went down: the helper must give up and dial again), a server that
//! closes and resends an intent (a late action answers nothing on the new
//! socket), and the ticket rounds. "against an enforce server a ticket
//! opens the socket once" checks the Bun server's ticket book, not the
//! helper, and stays with the server's port.

use super::*;
use crate::api::Caller;
use serde_json::json;
use std::sync::Mutex;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

type Lines = Arc<Mutex<Vec<String>>>;

fn options(port: u16, lines: &Lines, run: Run) -> HelperOptions {
    let l = lines.clone();
    HelperOptions {
        backend: format!("http://127.0.0.1:{port}"),
        name: "mbp".into(),
        openers: vec![],
        platform: "linux".into(),
        log: Arc::new(move |s| l.lock().unwrap().push(s)),
        run,
        emulators: None,
        ping: Duration::from_millis(20),
        dead: Duration::from_millis(60),
        token: Arc::new(|| None),
        ticket_timeout: Duration::from_millis(8_000),
        client: Arc::new(Client::new(Caller::default())),
    }
}

fn idle() -> Run {
    Arc::new(|_| Box::pin(async { Ok(None) }))
}

async fn until(what: &str, ms: u64, pred: impl Fn() -> bool) {
    let start = Instant::now();
    while !pred() {
        assert!(
            start.elapsed() < Duration::from_millis(ms),
            "gave up waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The head of an HTTP request on a socket, read without taking it.
async fn peek_head(s: &TcpStream) -> String {
    let mut buf = vec![0u8; 8192];
    loop {
        let n = s.peek(&mut buf).await.unwrap_or(0);
        let text = String::from_utf8_lossy(&buf[..n]).into_owned();
        if text.contains("\r\n\r\n") || n == 0 {
            return text;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

/// A websocket server: each socket gets its number, and `on` runs it.
async fn ws_server<F, Fut>(on: F) -> u16
where
    F: Fn(usize, tokio_tungstenite::WebSocketStream<TcpStream>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let on = Arc::new(on);
    tokio::spawn(async move {
        let mut n = 0;
        while let Ok((s, _)) = l.accept().await {
            n += 1;
            let on = on.clone();
            tokio::spawn(async move {
                if let Ok(ws) = tokio_tungstenite::accept_async(s).await {
                    on(n, ws).await;
                }
            });
        }
    });
    port
}

/// Reads a socket until it ends, flushing each pong the layer queues.
async fn answer(mut ws: tokio_tungstenite::WebSocketStream<TcpStream>) {
    while let Some(Ok(m)) = ws.next().await {
        if m.is_ping() {
            let _ = ws.flush().await;
        }
    }
}

// describe("a helper on a backend that answers")

#[tokio::test]
async fn stays_registered_across_ping_rounds() {
    let upgrades = Arc::new(Mutex::new(0));
    let u = upgrades.clone();
    let port = ws_server(move |_, ws| {
        *u.lock().unwrap() += 1;
        answer(ws)
    })
    .await;
    let lines: Lines = Arc::default();
    let helper = run_helper(options(port, &lines, idle()));
    until("the helper to register", 8_000, || helper.connected()).await;
    // several rounds of ping and pong, well past the deadline
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(helper.connected());
    assert_eq!(*upgrades.lock().unwrap(), 1);
    let registered = lines
        .lock()
        .unwrap()
        .iter()
        .filter(|l| l.starts_with("registered"))
        .count();
    assert_eq!(registered, 1);
    assert_eq!(
        lines.lock().unwrap()[0],
        format!("registered with http://127.0.0.1:{port} as mbp (no openers)")
    );
    helper.stopped().await;
}

// describe("a helper on a backend that went with its host")

#[tokio::test]
async fn a_request_completed_after_reconnect_cannot_acknowledge_the_new_sockets_request() {
    let replies: Arc<Mutex<Vec<(usize, Value)>>> = Arc::default();
    let r = replies.clone();
    let port = ws_server(move |n, mut ws| {
        let r = r.clone();
        async move {
            let intent = json!({ "id": 1, "open": { "app": "finder", "path": "/tmp" } });
            let _ = ws.send(Message::text(intent.to_string())).await;
            if n == 1 {
                // the first request is out; the socket goes before it is answered
                tokio::time::sleep(Duration::from_millis(100)).await;
                let _ = ws
                    .close(Some(CloseFrame {
                        code: CloseCode::Away,
                        reason: "reconnect".into(),
                    }))
                    .await;
                return;
            }
            while let Some(Ok(m)) = ws.next().await {
                if let Message::Text(t) = m {
                    r.lock()
                        .unwrap()
                        .push((n, serde_json::from_str(t.as_str()).unwrap()));
                }
            }
        }
    })
    .await;
    type Pending = Arc<Mutex<Vec<tokio::sync::oneshot::Sender<()>>>>;
    let pending: Pending = Arc::default();
    let p = pending.clone();
    let run: Run = Arc::new(move |_| {
        let (tx, rx) = tokio::sync::oneshot::channel();
        p.lock().unwrap().push(tx);
        Box::pin(async move {
            let _ = rx.await;
            Ok(None)
        })
    });
    let lines: Lines = Arc::default();
    let mut o = options(port, &lines, run);
    o.ping = Duration::from_secs(20);
    o.dead = Duration::from_secs(60);
    let helper = run_helper(o);
    until("the first request", 8_000, || {
        pending.lock().unwrap().len() == 1
    })
    .await;
    until("the new request with the reused id", 8_000, || {
        pending.lock().unwrap().len() == 2
    })
    .await;
    let first = pending.lock().unwrap().remove(0);
    let _ = first.send(());
    until("the old action to complete", 8_000, || {
        lines
            .lock()
            .unwrap()
            .iter()
            .any(|l| l.starts_with("opened "))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(replies.lock().unwrap().is_empty());
    let second = pending.lock().unwrap().remove(0);
    let _ = second.send(());
    until("the current request's reply", 8_000, || {
        !replies.lock().unwrap().is_empty()
    })
    .await;
    assert_eq!(
        *replies.lock().unwrap(),
        [(2, json!({ "id": 1, "ok": true }))]
    );
    assert!(
        lines
            .lock()
            .unwrap()
            .contains(&"lost the backend: reconnect, retrying in 1s".to_string())
    );
    helper.stopped().await;
}

/// A peer that completes the websocket handshake and then never writes
/// again: every frame it is sent, pings included, goes nowhere.
async fn silent_peer() -> (u16, Arc<Mutex<usize>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(0));
    let s2 = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let seen = s2.clone();
            tokio::spawn(async move {
                let head = peek_head(&s).await;
                let mut sink = vec![0u8; head.len()];
                let _ = s.read_exact(&mut sink).await;
                let key = head.lines().find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("sec-websocket-key")
                        .then(|| v.trim().to_string())
                });
                let Some(key) = key else { return };
                *seen.lock().unwrap() += 1;
                let accept = derive_accept_key(key.as_bytes());
                let _ = s
                    .write_all(
                        format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n")
                            .as_bytes(),
                    )
                    .await;
                // hold the socket, read what comes, answer nothing
                let mut buf = [0u8; 1024];
                while let Ok(n) = s.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                }
            });
        }
    });
    (port, seen)
}

#[tokio::test]
async fn gives_up_on_the_silent_socket_and_dials_again() {
    let (port, handshakes) = silent_peer().await;
    let lines: Lines = Arc::default();
    let helper = run_helper(options(port, &lines, idle()));
    until("the helper to register", 8_000, || helper.connected()).await;
    until("the helper to give up on a silent backend", 8_000, || {
        !helper.connected()
    })
    .await;
    // it had registered, so this is the backend going quiet under it
    until("the line", 2_000, || {
        lines
            .lock()
            .unwrap()
            .iter()
            .any(|l| l.starts_with("lost the backend: it stopped answering"))
    })
    .await;
    until("the helper to dial again", 8_000, || {
        *handshakes.lock().unwrap() > 1
    })
    .await;
    helper.stopped().await;
}

#[tokio::test]
async fn a_backend_that_is_not_there_is_said_and_tried_again() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    drop(l);
    let lines: Lines = Arc::default();
    let helper = run_helper(options(port, &lines, idle()));
    until("the line", 4_000, || !lines.lock().unwrap().is_empty()).await;
    assert_eq!(
        lines.lock().unwrap()[0],
        format!("cannot reach http://127.0.0.1:{port}, retrying in 1s")
    );
    helper.stopped().await;
}

// describe("a helper with a token")

/// What a ticket server saw: the tokens the tickets were asked with, the
/// bodies, and the ticket each socket came with.
#[derive(Default)]
struct Book {
    asked: Vec<String>,
    bodies: Vec<String>,
    tickets: Vec<Option<String>>,
    posts: usize,
}

/// A server on one port for both the ticket route and the socket. With
/// `answer` false the ticket route never answers.
async fn ticket_server(book: Arc<Mutex<Book>>, answer_tickets: bool, close_first: bool) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let book = book.clone();
            tokio::spawn(async move {
                let head = peek_head(&s).await;
                if head.starts_with("POST ") {
                    book.lock().unwrap().posts += 1;
                    let len: usize = head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse().ok())?
                        })
                        .unwrap_or(0);
                    let at = head.find("\r\n\r\n").unwrap() + 4;
                    let mut all = vec![0u8; at + len];
                    let _ = s.read_exact(&mut all).await;
                    let token = head.lines().find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("x-canopy-token")
                            .then(|| v.trim().to_string())
                    });
                    let n = {
                        let mut b = book.lock().unwrap();
                        b.asked.push(token.unwrap_or_default());
                        b.bodies
                            .push(String::from_utf8_lossy(&all[at..]).into_owned());
                        b.asked.len()
                    };
                    if !answer_tickets {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        return;
                    }
                    let body = json!({ "ticket": format!("t{n}") }).to_string();
                    let _ = s
                        .write_all(
                            format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len())
                                .as_bytes(),
                        )
                        .await;
                    return;
                }
                let first_line = head.lines().next().unwrap_or("").to_string();
                let ticket = first_line
                    .split(' ')
                    .nth(1)
                    .and_then(|path| path.split_once('?'))
                    .and_then(|(_, q)| {
                        canopy_core::helper::search_params(q)
                            .into_iter()
                            .find(|(k, _)| k == "ticket")
                            .map(|(_, v)| v)
                    });
                let n = {
                    let mut b = book.lock().unwrap();
                    b.tickets.push(ticket);
                    b.tickets.len()
                };
                let Ok(mut ws) = tokio_tungstenite::accept_async(s).await else {
                    return;
                };
                if close_first && n == 1 {
                    let _ = ws
                        .close(Some(CloseFrame {
                            code: CloseCode::Away,
                            reason: "again".into(),
                        }))
                        .await;
                    return;
                }
                answer(ws).await;
            });
        }
    });
    port
}

#[tokio::test]
async fn fetches_a_fresh_ticket_for_every_dial_and_adds_it_to_the_url() {
    let book: Arc<Mutex<Book>> = Arc::default();
    let port = ticket_server(book.clone(), true, true).await;
    let lines: Lines = Arc::default();
    let mut o = options(port, &lines, idle());
    o.token = Arc::new(|| Some("cnp_helper_x".into()));
    o.ping = Duration::from_secs(20);
    o.dead = Duration::from_secs(60);
    let helper = run_helper(o);
    until("the second dial", 8_000, || {
        book.lock().unwrap().tickets.len() == 2
    })
    .await;
    {
        let b = book.lock().unwrap();
        assert_eq!(b.tickets, [Some("t1".into()), Some("t2".into())]);
        assert_eq!(b.asked, ["cnp_helper_x", "cnp_helper_x"]);
        assert_eq!(b.bodies, [r#"{"for":"helper"}"#, r#"{"for":"helper"}"#]);
    }
    helper.stopped().await;
}

#[tokio::test]
async fn a_ticket_fetch_that_never_answers_times_out_and_counts_as_a_failed_dial() {
    let book: Arc<Mutex<Book>> = Arc::default();
    let port = ticket_server(book.clone(), false, false).await;
    let lines: Lines = Arc::default();
    let mut o = options(port, &lines, idle());
    o.token = Arc::new(|| Some("cnp_helper_x".into()));
    o.ticket_timeout = Duration::from_millis(100);
    let helper = run_helper(o);
    until(
        "a second ticket request after the first timed out",
        3_000,
        || book.lock().unwrap().asked.len() == 2,
    )
    .await;
    let said = lines.lock().unwrap().clone();
    assert!(said.iter().any(|l| l.contains("no ticket")), "{said:?}");
    assert_eq!(
        said[0],
        format!(
            "cannot reach http://127.0.0.1:{port}: no ticket (The operation timed out.), retrying in 1s"
        )
    );
    assert!(!helper.connected());
    helper.stopped().await;
}

#[tokio::test]
async fn no_token_means_no_ticket_request() {
    let book: Arc<Mutex<Book>> = Arc::default();
    let port = ticket_server(book.clone(), true, false).await;
    let lines: Lines = Arc::default();
    let helper = run_helper(options(port, &lines, idle()));
    until("the registration", 8_000, || helper.connected()).await;
    {
        let b = book.lock().unwrap();
        assert_eq!(b.posts, 0);
        assert_eq!(b.tickets, [None]);
    }
    helper.stopped().await;
}

#[tokio::test]
async fn an_intent_is_run_logged_and_answered_and_a_frame_it_does_not_read_is_named() {
    let replies: Arc<Mutex<Vec<Value>>> = Arc::default();
    let r = replies.clone();
    let port = ws_server(move |_, mut ws| {
        let r = r.clone();
        async move {
            for frame in [
                "not json".to_string(),
                json!({ "id": 7, "open": { "app": "code", "path": "/r" } }).to_string(),
                json!({ "id": 8, "file": { "path": "/r", "file": "a.ts", "line": 3 } }).to_string(),
            ] {
                let _ = ws.send(Message::text(frame)).await;
            }
            while let Some(Ok(m)) = ws.next().await {
                if let Message::Text(t) = m {
                    r.lock()
                        .unwrap()
                        .push(serde_json::from_str(t.as_str()).unwrap());
                }
            }
        }
    })
    .await;
    let run: Run = Arc::new(|i: Intent| {
        Box::pin(async move {
            match i.ask {
                canopy_core::helper::Ask::Open { .. } => Ok(None),
                _ => Err("the code CLI is not on PATH; opening a file needs it".into()),
            }
        })
    });
    let lines: Lines = Arc::default();
    let mut o = options(port, &lines, run);
    o.openers = vec!["code".into(), "finder".into()];
    let helper = run_helper(o);
    until("both replies", 8_000, || replies.lock().unwrap().len() == 2).await;
    let mut got = replies.lock().unwrap().clone();
    got.sort_by_key(|v| v["id"].as_i64());
    assert_eq!(
        got,
        [
            json!({ "id": 7, "ok": true }),
            json!({ "id": 8, "error": "the code CLI is not on PATH; opening a file needs it" }),
        ]
    );
    let said = lines.lock().unwrap().clone();
    assert_eq!(
        said[0],
        format!("registered with http://127.0.0.1:{port} as mbp (code, finder)")
    );
    assert!(said.contains(&"ignored a frame the helper does not read: not json".to_string()));
    assert!(said.contains(&"opened code at /r".to_string()));
    assert!(
        said.contains(
            &"could not open a.ts:3 in /r: the code CLI is not on PATH; opening a file needs it"
                .to_string()
        )
    );
    helper.stopped().await;
}
