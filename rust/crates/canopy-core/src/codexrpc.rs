//! JSON-RPC over a child process's stdio (`src/core/codexrpc.ts`), the
//! dialect `codex app-server` speaks: one JSON object per line, JSON-RPC
//! 2.0 without the `jsonrpc` field (`agy acp` wants it, `RpcOptions`
//! adds it). Both ends make requests. canopy asks for threads and turns,
//! and the server asks canopy for approvals and answers, under ids of its
//! own that start at 0. So a reply is matched by id alone, and 0 is a real
//! id.
//!
//! The pure half (`parse_message`, `LineSplitter`, `stderr_tail`) is what
//! `canopy mcp` reads its requests through too. `RpcClient` is the
//! connection the codex and Antigravity drivers hold: a writer task owns
//! stdin (every line in the order it was sent, then the close), a reader
//! task cuts stdout into lines, taps each one and hands it on, and once
//! stdout has ended, stderr is drained and the process has exited, every
//! request still waiting fails as closed and `on_done` hears the exit.
//! The handlers are set before `start`, so no line reaches the client
//! before they are there, as no chunk reaches the TypeScript's before its
//! synchronous setup ends. A handler returns an error where the
//! TypeScript's would throw.
//!
//! The TypeScript's handlers call the server's hooks in place, so those
//! have heard what one line changed before the next is dispatched. The
//! runner's hooks here go to a task of the server's, so the read loop
//! awaits `RpcOptions::drained` after each line, as Claude Code's driver
//! does after each of its lines (`ClaudeOptions::drained`).

use regex::Regex;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, watch};

/// `RpcMessage`: what one line holds. An id is a number or a string, kept
/// as the JSON it was.
#[derive(Debug, Clone, PartialEq)]
pub enum RpcMessage {
    Response {
        id: Value,
        result: Value,
    },
    Error {
        id: Value,
        code: f64,
        message: String,
        data: Option<Value>,
    },
    /// `params` is None when the line had none (`undefined`).
    Request {
        id: Value,
        method: String,
        params: Option<Value>,
    },
    Notification {
        method: String,
        params: Option<Value>,
    },
}

fn is_id(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Number(_) | Value::String(_)))
}

/// `parseMessage()`: one line as a message, or None for anything that is
/// not one: blank lines, log chatter, JSON that is not a JSON-RPC object.
/// A `jsonrpc` field is allowed and ignored.
pub fn parse_message(line: &str) -> Option<RpcMessage> {
    let text = crate::pathx::js_trim(line);
    if !text.starts_with('{') {
        return None;
    }
    let o: Value = serde_json::from_str(text).ok()?;
    let o = o.as_object()?;
    let id = o.get("id");
    if let Some(method) = o.get("method").and_then(Value::as_str) {
        let params = o.get("params").cloned();
        return Some(if is_id(id) {
            RpcMessage::Request {
                id: id.cloned().unwrap_or(Value::Null),
                method: method.into(),
                params,
            }
        } else {
            RpcMessage::Notification {
                method: method.into(),
                params,
            }
        });
    }
    if !is_id(id) {
        return None;
    }
    let id = id.cloned().unwrap_or(Value::Null);
    if let Some(e) = o.get("error").and_then(Value::as_object) {
        return Some(RpcMessage::Error {
            id,
            code: e.get("code").and_then(Value::as_f64).unwrap_or(0.0),
            message: e
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("error")
                .into(),
            data: e.get("data").cloned(),
        });
    }
    o.get("result").map(|r| RpcMessage::Response {
        id,
        result: r.clone(),
    })
}

/// `LineSplitter`: cuts a byte stream into lines. A chunk may end mid-line
/// or mid-character: the bytes wait until their line ends. A line is read
/// as UTF-8 with a bad sequence replaced, as `TextDecoder` reads it.
#[derive(Debug, Default)]
pub struct LineSplitter {
    buf: Vec<u8>,
}

impl LineSplitter {
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(nl) = self.buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=nl).collect();
            let mut text = String::from_utf8_lossy(&line[..nl]).into_owned();
            if text.ends_with('\r') {
                text.pop();
            }
            out.push(text);
        }
        out
    }

    /// What is left once the stream has ended: a last line with no newline.
    pub fn flush(&mut self) -> Vec<String> {
        let rest = String::from_utf8_lossy(&std::mem::take(&mut self.buf)).into_owned();
        if crate::pathx::js_trim(&rest).is_empty() {
            vec![]
        } else {
            vec![rest]
        }
    }
}

/// stderr kept for an error message, after ANSI colour codes are stripped
pub const STDERR_CAP: usize = 2_000;

static ANSI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]").unwrap());

/// `stderrTail()`: stderr fit for an error message: colour codes gone, the
/// last `cap` characters (UTF-16 units) kept, trimmed.
pub fn stderr_tail(text: &str, cap: usize) -> String {
    let plain = ANSI.replace_all(text, "");
    let len = crate::pathx::js_len(&plain);
    let kept = if len > cap {
        crate::js::slice_units(&plain, len - cap, None)
    } else {
        plain.into_owned()
    };
    crate::pathx::js_trim(&kept).to_string()
}

/// `RpcExit`: how the process ended.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcExit {
    /// None when a signal ended it
    pub code: Option<i32>,
    /// the last of stderr, colour codes stripped
    pub stderr: String,
}

/// Why a request got no result: `RpcError` (the other end answered with an
/// error) or `RpcClosed` (the process went away first).
#[derive(Debug, Clone, PartialEq)]
pub enum RpcFail {
    Error {
        method: String,
        code: f64,
        message: String,
        data: Option<Value>,
    },
    Closed {
        method: String,
        code: Option<i32>,
        stderr: String,
    },
}

impl RpcFail {
    /// `instanceof RpcClosed`
    pub fn closed(&self) -> bool {
        matches!(self, RpcFail::Closed { .. })
    }

    /// The error's `message`.
    pub fn message(&self) -> String {
        match self {
            RpcFail::Error { message, .. } => message.clone(),
            RpcFail::Closed {
                method,
                code,
                stderr,
            } => {
                let code = code.map_or_else(|| "null".to_string(), |c| c.to_string());
                let more = if stderr.is_empty() {
                    String::new()
                } else {
                    format!(": {stderr}")
                };
                format!("the process exited (code {code}) before answering {method}{more}")
            }
        }
    }
}

impl std::fmt::Display for RpcFail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

/// `RpcRequest`: a request the server sent. Answer it exactly once,
/// through the client, under its `id` as it came.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcRequest {
    pub id: Value,
    pub method: String,
    pub params: Option<Value>,
}

/// A notification's handler; an error is a handler's bug, and the read
/// loop goes on.
pub type NotifyFn = Arc<dyn Fn(&str, Option<Value>) -> Result<(), String> + Send + Sync>;
/// A server request's handler; an error answers the request -32603.
pub type RequestFn = Arc<dyn Fn(RpcRequest) -> Result<(), String> + Send + Sync>;
/// What hears the exit once every waiting request has failed.
pub type DoneFn = Box<dyn FnOnce(RpcExit) + Send>;

/// The client's options.
#[derive(Clone, Default)]
pub struct RpcOptions {
    /// stderr kept for an error message; `STDERR_CAP` when None
    pub stderr_cap: Option<usize>,
    /// every line both ways, as it is written or before it is dispatched
    pub tap: Option<crate::driver::WireTap>,
    /// the JSON-RPC 2.0 marker on what canopy sends: codex's app-server
    /// leaves it off, ACP requires it
    pub jsonrpc: bool,
    /// awaited after each stdout line is dispatched, before the next is:
    /// settles once the server's hooks have heard every change the line's
    /// handler made (the TypeScript's hooks run in place, inside the
    /// handler)
    pub drained: Option<crate::driver::DrainFn>,
}

enum WriteOp {
    Line(String),
    End,
}

type Waiter = (String, oneshot::Sender<Result<Value, RpcFail>>);
/// An answer on its way to the request waiting on it.
type Answer = (
    oneshot::Sender<Result<Value, RpcFail>>,
    Result<Value, RpcFail>,
);
type Reader = Option<Pin<Box<dyn tokio::io::AsyncRead + Send>>>;

struct Parts {
    stdout: Reader,
    stderr: Reader,
    exited: crate::driver::BoxFut<Option<i32>>,
}

#[derive(Default)]
struct ClientSt {
    next: u64,
    waiting: HashMap<String, Waiter>,
    notified: Option<NotifyFn>,
    asked: Option<RequestFn>,
    on_done: Vec<DoneFn>,
    /// raw stderr, a margin over the cap kept
    stderr: Vec<u8>,
    /// stdout has ended: no answer can come, and nothing more is sent
    ended: bool,
    exit: Option<RpcExit>,
    parts: Option<Parts>,
}

struct Inner {
    opts: RpcOptions,
    kill: Arc<dyn Fn() + Send + Sync>,
    tx: Option<mpsc::UnboundedSender<WriteOp>>,
    st: Mutex<ClientSt>,
    exit_tx: watch::Sender<Option<RpcExit>>,
}

/// `RpcClient`: one connection to one child process. Requests are answered
/// in any order; notifications and server requests go to the handlers set
/// on it. A clone shares the one connection.
#[derive(Clone)]
pub struct RpcClient {
    me: Arc<Inner>,
}

/// The waiting map's key for an id: `1` and `"1"` are different ids.
fn id_key(id: &Value) -> String {
    match id {
        Value::Number(n) => format!("n:{}", n.as_f64().unwrap_or(f64::NAN)),
        Value::String(s) => format!("s:{s}"),
        other => format!("x:{other}"),
    }
}

impl RpcClient {
    /// Takes the process's pipes. Sends work at once; nothing is read
    /// until `start`.
    pub fn new(mut proc: crate::driver::Proc, opts: RpcOptions) -> RpcClient {
        let tx = proc.stdin.take().map(|mut stdin| {
            let (tx, mut rx) = mpsc::unbounded_channel::<WriteOp>();
            tokio::spawn(async move {
                while let Some(op) = rx.recv().await {
                    match op {
                        WriteOp::Line(text) => {
                            let line = format!("{text}\n");
                            if stdin.write_all(line.as_bytes()).await.is_err()
                                || stdin.flush().await.is_err()
                            {
                                // the pipe is gone; the read loop ends and the exit says why
                                while rx.recv().await.is_some() {}
                                return;
                            }
                        }
                        WriteOp::End => {
                            let _ = stdin.shutdown().await;
                            return;
                        }
                    }
                }
            });
            tx
        });
        let (exit_tx, _) = watch::channel(None);
        RpcClient {
            me: Arc::new(Inner {
                opts,
                kill: proc.kill.clone(),
                tx,
                st: Mutex::new(ClientSt {
                    next: 1,
                    parts: Some(Parts {
                        stdout: proc.stdout.take(),
                        stderr: proc.stderr.take(),
                        exited: proc.exited,
                    }),
                    ..Default::default()
                }),
                exit_tx,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, ClientSt> {
        self.me.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `onNotification`.
    pub fn on_notification(&self, f: NotifyFn) {
        self.lock().notified = Some(f);
    }

    /// `onRequest`: without a handler each server request is refused with
    /// "method not found", so the server never waits on canopy for nothing.
    pub fn on_request(&self, f: RequestFn) {
        self.lock().asked = Some(f);
    }

    /// `done.then(f)`: `f` hears the exit once the process is gone and
    /// every waiting request has failed; at once when it is gone already.
    pub fn on_done(&self, f: DoneFn) {
        let mut st = self.lock();
        match st.exit.clone() {
            Some(exit) => {
                drop(st);
                f(exit);
            }
            None => st.on_done.push(f),
        }
    }

    /// `done`: settles with the exit once stdout has ended, stderr is
    /// drained and the process has exited.
    pub async fn done(&self) -> RpcExit {
        let mut rx = self.me.exit_tx.subscribe();
        loop {
            if let Some(exit) = rx.borrow_and_update().clone() {
                return exit;
            }
            if rx.changed().await.is_err() {
                return RpcExit {
                    code: None,
                    stderr: String::new(),
                };
            }
        }
    }

    /// `closed`: true once the process has gone and the exit is known.
    pub fn closed(&self) -> bool {
        self.lock().exit.is_some()
    }

    /// `stderrTail()`: the stderr read so far, fit for a message.
    pub fn stderr_tail(&self) -> String {
        let st = self.lock();
        self.tail_of(&st)
    }

    fn tail_of(&self, st: &ClientSt) -> String {
        let cap = self.me.opts.stderr_cap.unwrap_or(STDERR_CAP);
        stderr_tail(&String::from_utf8_lossy(&st.stderr), cap)
    }

    /// Starts the read loop, the stderr drain and the wait on the exit.
    pub fn start(&self) {
        let Some(parts) = self.lock().parts.take() else {
            return;
        };
        let me = self.clone();
        tokio::spawn(async move {
            let Parts {
                stdout,
                stderr,
                exited,
            } = parts;
            let (_, _, code) = tokio::join!(me.read(stdout), me.drain(stderr), exited);
            me.finish(code);
        });
    }

    fn finish(&self, code: Option<i32>) {
        let (waiting, dones, exit) = {
            let mut st = self.lock();
            let exit = RpcExit {
                code,
                stderr: self.tail_of(&st),
            };
            st.exit = Some(exit.clone());
            st.ended = true;
            // the handlers hold the driver, which holds this client
            st.notified = None;
            st.asked = None;
            let waiting: Vec<Waiter> = st.waiting.drain().map(|(_, w)| w).collect();
            (waiting, std::mem::take(&mut st.on_done), exit)
        };
        for (method, tx) in waiting {
            let _ = tx.send(Err(RpcFail::Closed {
                method,
                code: exit.code,
                stderr: exit.stderr.clone(),
            }));
        }
        for f in dones {
            f(exit.clone());
        }
        self.me.exit_tx.send_replace(Some(exit));
    }

    async fn read(&self, stdout: Reader) {
        let mut split = LineSplitter::default();
        if let Some(mut out) = stdout {
            let mut chunk = vec![0u8; 64 * 1024];
            loop {
                let n = match out.read(&mut chunk).await {
                    // a broken pipe ends the stream the same way EOF does
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                self.chunk(split.push(&chunk[..n])).await;
            }
        }
        self.chunk(split.flush()).await;
        // no more answers can come; later sends go nowhere
        self.lock().ended = true;
    }

    /// One chunk's lines, each tapped and dispatched in turn, with a wait
    /// on `drained` after each; the answers they carry reach their waiters
    /// after the last of them, as a promise settled in the TypeScript's
    /// read loop runs its continuation once the loop over the chunk is
    /// done.
    async fn chunk(&self, lines: Vec<String>) {
        let mut answers: Vec<Answer> = vec![];
        for line in lines {
            if let Some(tap) = &self.me.opts.tap {
                tap(crate::runtypes::WireDir::Out, &line);
            }
            if let Some(a) = self.dispatch(&line) {
                answers.push(a);
            }
            if let Some(drained) = &self.me.opts.drained {
                drained().await;
            }
        }
        for (tx, result) in answers {
            let _ = tx.send(result);
        }
    }

    async fn drain(&self, stderr: Reader) {
        let Some(mut err) = stderr else { return };
        // raw text holds colour codes, so keep a margin over the cap
        let keep = self.me.opts.stderr_cap.unwrap_or(STDERR_CAP) * 16;
        let mut chunk = vec![0u8; 16 * 1024];
        loop {
            let n = match err.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            let mut st = self.lock();
            st.stderr.extend_from_slice(&chunk[..n]);
            if st.stderr.len() > keep {
                let over = st.stderr.len() - keep;
                st.stderr.drain(..over);
            }
        }
    }

    /// One line: a notification or a server request goes to its handler
    /// now; an answer comes back for its waiter.
    fn dispatch(&self, line: &str) -> Option<Answer> {
        let m = parse_message(line)?;
        match m {
            RpcMessage::Response { id, result } => {
                let w = self.lock().waiting.remove(&id_key(&id));
                return w.map(|(_, tx)| (tx, Ok(result)));
            }
            RpcMessage::Error {
                id,
                code,
                message,
                data,
            } => {
                let w = self.lock().waiting.remove(&id_key(&id));
                return w.map(|(method, tx)| {
                    let fail = RpcFail::Error {
                        method,
                        code,
                        message,
                        data,
                    };
                    (tx, Err(fail))
                });
            }
            RpcMessage::Notification { method, params } => {
                let handler = self.lock().notified.clone();
                if let Some(h) = handler {
                    // a handler's bug must not stop the read loop
                    let _ = h(&method, params);
                }
            }
            RpcMessage::Request { id, method, params } => {
                let handler = self.lock().asked.clone();
                match handler {
                    None => {
                        self.reply_error(&id, -32601, &format!("canopy does not handle {method}"))
                    }
                    Some(h) => {
                        let req = RpcRequest {
                            id: id.clone(),
                            method,
                            params,
                        };
                        if let Err(e) = h(req) {
                            self.reply_error(&id, -32603, &e);
                        }
                    }
                }
            }
        }
        None
    }

    /// Writes one message: the tap, then the writer, in one order. Nothing
    /// goes once stdout has ended.
    fn send(&self, msg: Map<String, Value>) {
        let st = self.lock();
        if st.ended {
            return;
        }
        let wire = if self.me.opts.jsonrpc {
            let mut m = Map::new();
            m.insert("jsonrpc".into(), Value::String("2.0".into()));
            m.extend(msg);
            m
        } else {
            msg
        };
        let text = crate::js::stringify(&Value::Object(wire));
        if let Some(tap) = &self.me.opts.tap {
            tap(crate::runtypes::WireDir::In, &text);
        }
        if let Some(tx) = &self.me.tx {
            let _ = tx.send(WriteOp::Line(text));
        }
        drop(st);
    }

    /// `request()`: sends a request at once; the future gives its result,
    /// an `RpcFail::Error` for an error answer, `RpcFail::Closed` when the
    /// process goes first (or has gone already).
    pub fn request(
        &self,
        method: &str,
        params: Option<Value>,
    ) -> crate::driver::BoxFut<Result<Value, RpcFail>> {
        let (tx, rx) = oneshot::channel();
        let id = {
            let mut st = self.lock();
            if st.ended || st.exit.is_some() {
                let fail = RpcFail::Closed {
                    method: method.to_string(),
                    code: st.exit.as_ref().and_then(|e| e.code),
                    stderr: self.tail_of(&st),
                };
                return Box::pin(async move { Err(fail) });
            }
            let id = st.next;
            st.next += 1;
            st.waiting
                .insert(id_key(&Value::from(id)), (method.to_string(), tx));
            id
        };
        let mut m = Map::new();
        m.insert("id".into(), Value::from(id));
        m.insert("method".into(), Value::String(method.into()));
        if let Some(p) = params {
            m.insert("params".into(), p);
        }
        self.send(m);
        let method = method.to_string();
        Box::pin(async move {
            rx.await.unwrap_or(Err(RpcFail::Closed {
                method,
                code: None,
                stderr: String::new(),
            }))
        })
    }

    /// `notify()`.
    pub fn notify(&self, method: &str, params: Option<Value>) {
        let mut m = Map::new();
        m.insert("method".into(), Value::String(method.into()));
        if let Some(p) = params {
            m.insert("params".into(), p);
        }
        self.send(m);
    }

    /// `reply()`: a result under the request's own id.
    pub fn reply(&self, id: &Value, result: Value) {
        let mut m = Map::new();
        m.insert("id".into(), id.clone());
        m.insert("result".into(), result);
        self.send(m);
    }

    /// `replyError()`.
    pub fn reply_error(&self, id: &Value, code: i64, message: &str) {
        let mut m = Map::new();
        m.insert("id".into(), id.clone());
        let mut e = Map::new();
        e.insert("code".into(), Value::from(code));
        e.insert("message".into(), Value::String(message.into()));
        m.insert("error".into(), Value::Object(e));
        self.send(m);
    }

    /// `end()`: closes stdin. `codex app-server` exits on its own at EOF.
    pub fn end(&self) {
        if let Some(tx) = &self.me.tx {
            let _ = tx.send(WriteOp::End);
        }
    }

    /// `kill()`: SIGTERM.
    pub fn kill(&self) {
        (self.me.kill)();
    }
}

/// codexrpc.test.ts, test by test. The client's cases run on a process
/// made of in-memory pipes.
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_line_split_across_chunks_comes_out_whole_once() {
        let mut s = LineSplitter::default();
        assert!(s.push(br#"{"id":1,"res"#).is_empty());
        assert_eq!(
            s.push(b"ult\":{}}\n{\"method\":\"a\"}\n{\"meth"),
            [r#"{"id":1,"result":{}}"#, r#"{"method":"a"}"#]
        );
        assert_eq!(s.push(b"od\":\"b\"}\r\n"), [r#"{"method":"b"}"#]);
        assert!(s.flush().is_empty());
    }

    #[test]
    fn a_character_split_across_byte_chunks_survives_and_a_last_line_without_a_newline_is_kept() {
        let mut s = LineSplitter::default();
        let bytes = "{\"t\":\"\u{e9}\"}\n{\"t\":\"z\"}".as_bytes();
        // inside the two bytes of é
        let cut = bytes.iter().position(|b| *b == 0xc3).unwrap() + 1;
        assert!(s.push(&bytes[..cut]).is_empty());
        assert_eq!(s.push(&bytes[cut..]), ["{\"t\":\"\u{e9}\"}"]);
        assert_eq!(s.flush(), [r#"{"t":"z"}"#]);
    }

    #[test]
    fn requests_notifications_results_and_errors_with_or_without_jsonrpc() {
        assert_eq!(
            parse_message(r#"{"id":0,"method":"item/tool/requestUserInput","params":{"a":1}}"#),
            Some(RpcMessage::Request {
                id: json!(0),
                method: "item/tool/requestUserInput".into(),
                params: Some(json!({"a": 1}))
            })
        );
        assert_eq!(
            parse_message(r#"{"method":"turn/started","params":{},"emittedAtMs":5}"#),
            Some(RpcMessage::Notification {
                method: "turn/started".into(),
                params: Some(json!({}))
            })
        );
        assert_eq!(
            parse_message(r#"{"jsonrpc":"2.0","id":3,"result":null}"#),
            Some(RpcMessage::Response {
                id: json!(3),
                result: Value::Null
            })
        );
        assert_eq!(
            parse_message(r#"{"id":"x","error":{"code":-32600,"message":"bad","data":{"k":1}}}"#),
            Some(RpcMessage::Error {
                id: json!("x"),
                code: -32600.0,
                message: "bad".into(),
                data: Some(json!({"k": 1}))
            })
        );
        // a request with no params reads as undefined, an id of 0 is an id
        assert_eq!(
            parse_message(r#"  {"jsonrpc":"2.0","id":1,"method":"ping"}"#),
            Some(RpcMessage::Request {
                id: json!(1),
                method: "ping".into(),
                params: None
            })
        );
    }

    #[test]
    fn anything_else_is_not_a_message() {
        for line in [
            "",
            "WARNING: failed to clean up",
            "[1,2]",
            r#"{"id":1}"#,
            r#"{"result":1}"#,
            "{broken",
            r#"{"id":true,"result":1}"#,
        ] {
            assert_eq!(parse_message(line), None, "{line}");
        }
    }

    #[test]
    fn stderr_loses_its_colour_codes_and_keeps_its_end() {
        assert_eq!(
            stderr_tail("\x1b[2m2026\x1b[0m \x1b[31mERROR\x1b[0m boom\n", STDERR_CAP),
            "2026 ERROR boom"
        );
        assert_eq!(stderr_tail("abcdef", 3), "def");
    }

    use std::sync::Mutex as StdMutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, BufReader, DuplexStream};

    /// A child process made of in-memory pipes: `emit` writes what the
    /// server would print, `sent` is what the client wrote, `exit` ends it.
    struct Fake {
        sent: Arc<StdMutex<Vec<Value>>>,
        ended: Arc<AtomicBool>,
        killed: Arc<AtomicBool>,
        out: Option<DuplexStream>,
        err: Option<DuplexStream>,
        exit: Option<oneshot::Sender<Option<i32>>>,
    }

    fn fake_proc() -> (crate::driver::Proc, Fake) {
        let (stdin_client, stdin_test) = tokio::io::duplex(1 << 16);
        let (stdout_test, stdout_client) = tokio::io::duplex(1 << 16);
        let (stderr_test, stderr_client) = tokio::io::duplex(1 << 16);
        let sent: Arc<StdMutex<Vec<Value>>> = Arc::default();
        let ended = Arc::new(AtomicBool::new(false));
        {
            let (sent, ended) = (sent.clone(), ended.clone());
            tokio::spawn(async move {
                let mut lines = BufReader::new(stdin_test).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    sent.lock()
                        .unwrap()
                        .push(serde_json::from_str(&line).unwrap());
                }
                ended.store(true, Ordering::SeqCst);
            });
        }
        let killed = Arc::new(AtomicBool::new(false));
        let (tx, rx) = oneshot::channel::<Option<i32>>();
        let k = killed.clone();
        let proc = crate::driver::Proc {
            stdin: Some(Box::pin(stdin_client)),
            stdout: Some(Box::pin(stdout_client)),
            stderr: Some(Box::pin(stderr_client)),
            exited: Box::pin(async move { rx.await.unwrap_or(None) }),
            kill: Arc::new(move || k.store(true, Ordering::SeqCst)),
            fence_refusal: None,
        };
        (
            proc,
            Fake {
                sent,
                ended,
                killed,
                out: Some(stdout_test),
                err: Some(stderr_test),
                exit: Some(tx),
            },
        )
    }

    impl Fake {
        async fn emit(&mut self, text: &str) {
            self.out
                .as_mut()
                .unwrap()
                .write_all(text.as_bytes())
                .await
                .unwrap();
        }
        async fn stderr(&mut self, text: &str) {
            self.err
                .as_mut()
                .unwrap()
                .write_all(text.as_bytes())
                .await
                .unwrap();
        }
        fn exit(&mut self, code: Option<i32>) {
            self.out = None;
            self.err = None;
            if let Some(tx) = self.exit.take() {
                let _ = tx.send(code);
            }
        }
        async fn sent_n(&self, n: usize) -> Vec<Value> {
            for _ in 0..200 {
                if self.sent.lock().unwrap().len() >= n {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            self.sent.lock().unwrap().clone()
        }
    }

    async fn tick() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    #[tokio::test]
    async fn answers_are_matched_by_id_in_any_order_and_errors_reject_with_the_servers_words() {
        let (proc, mut f) = fake_proc();
        let rpc = RpcClient::new(proc, RpcOptions::default());
        rpc.start();
        let a = rpc.request("thread/start", Some(json!({"cwd": "/r"})));
        let b = rpc.request("turn/start", None);
        assert_eq!(
            f.sent_n(2).await,
            vec![
                json!({"id": 1, "method": "thread/start", "params": {"cwd": "/r"}}),
                json!({"id": 2, "method": "turn/start"})
            ]
        );
        f.emit("{\"id\":2,\"result\":{\"turn\":{\"id\":\"t\"}}}\n{\"id\":1,\"error\":{\"code\":-32600,\"message\":\"no such model\"}}\n").await;
        assert_eq!(b.await, Ok(json!({"turn": {"id": "t"}})));
        let err = a.await.unwrap_err();
        assert_eq!(
            err,
            RpcFail::Error {
                method: "thread/start".into(),
                code: -32600.0,
                message: "no such model".into(),
                data: None
            }
        );
        assert_eq!(err.message(), "no such model");
        f.exit(Some(0));
        rpc.done().await;
    }

    #[tokio::test]
    async fn notifications_go_to_their_handler_a_notification_carries_no_id() {
        let (proc, mut f) = fake_proc();
        let rpc = RpcClient::new(proc, RpcOptions::default());
        type Got = Vec<(String, Option<Value>)>;
        let got: Arc<StdMutex<Got>> = Arc::default();
        let g = got.clone();
        rpc.on_notification(Arc::new(move |m, p| {
            g.lock().unwrap().push((m.to_string(), p));
            Ok(())
        }));
        rpc.start();
        rpc.notify("initialized", None);
        assert_eq!(f.sent_n(1).await, vec![json!({"method": "initialized"})]);
        f.emit("{\"method\":\"item/started\",\"params\":{\"item\":{\"id\":\"i\"}}}\nnot json\n{\"method\":\"turn/com").await;
        f.emit("pleted\",\"params\":{}}\n").await;
        tick().await;
        assert_eq!(
            *got.lock().unwrap(),
            vec![
                (
                    "item/started".to_string(),
                    Some(json!({"item": {"id": "i"}}))
                ),
                ("turn/completed".to_string(), Some(json!({})))
            ]
        );
        f.exit(Some(0));
        rpc.done().await;
    }

    #[tokio::test]
    async fn a_server_request_under_id_0_is_answered_under_id_0_with_a_result_or_an_error() {
        let (proc, mut f) = fake_proc();
        let rpc = RpcClient::new(proc, RpcOptions::default());
        let me = rpc.clone();
        rpc.on_request(Arc::new(move |req| {
            if req.method == "item/commandExecution/requestApproval" {
                me.reply(&req.id, json!({"decision": "accept"}));
            } else {
                me.reply_error(&req.id, -32000, "no");
            }
            Ok(())
        }));
        rpc.start();
        f.emit("{\"id\":0,\"method\":\"item/commandExecution/requestApproval\",\"params\":{}}\n{\"id\":1,\"method\":\"other\",\"params\":{}}\n").await;
        assert_eq!(
            f.sent_n(2).await,
            vec![
                json!({"id": 0, "result": {"decision": "accept"}}),
                json!({"id": 1, "error": {"code": -32000, "message": "no"}})
            ]
        );
        f.exit(Some(0));
        rpc.done().await;
    }

    #[tokio::test]
    async fn without_a_request_handler_the_server_is_told_the_method_is_not_handled_not_left_waiting()
     {
        let (proc, mut f) = fake_proc();
        let rpc = RpcClient::new(proc, RpcOptions::default());
        rpc.start();
        f.emit("{\"id\":7,\"method\":\"attestation/generate\",\"params\":{}}\n")
            .await;
        assert_eq!(
            f.sent_n(1).await,
            vec![
                json!({"id": 7, "error": {"code": -32601, "message": "canopy does not handle attestation/generate"}})
            ]
        );
        f.exit(Some(0));
        rpc.done().await;
    }

    #[tokio::test]
    async fn a_handler_that_throws_answers_an_internal_error_and_the_read_loop_goes_on() {
        let (proc, mut f) = fake_proc();
        let rpc = RpcClient::new(proc, RpcOptions::default());
        let seen: Arc<StdMutex<Vec<String>>> = Arc::default();
        rpc.on_request(Arc::new(|_| Err("bug".into())));
        let s = seen.clone();
        rpc.on_notification(Arc::new(move |m, _| {
            s.lock().unwrap().push(m.to_string());
            Err("also a bug".into())
        }));
        rpc.start();
        f.emit(
            "{\"id\":0,\"method\":\"x\",\"params\":{}}\n{\"method\":\"a\"}\n{\"method\":\"b\"}\n",
        )
        .await;
        assert_eq!(
            f.sent_n(1).await,
            vec![json!({"id": 0, "error": {"code": -32603, "message": "bug"}})]
        );
        tick().await;
        assert_eq!(*seen.lock().unwrap(), vec!["a", "b"]);
        f.exit(Some(0));
        rpc.done().await;
    }

    #[tokio::test]
    async fn an_exit_rejects_what_still_waits_with_the_code_and_the_stderr_tail() {
        let (proc, mut f) = fake_proc();
        let rpc = RpcClient::new(proc, RpcOptions::default());
        rpc.start();
        let pending = rpc.request("turn/start", Some(json!({})));
        f.stderr("\x1b[31mERROR\x1b[0m not signed in\n").await;
        tick().await;
        f.exit(Some(3));
        let err = pending.await.unwrap_err();
        assert_eq!(
            err,
            RpcFail::Closed {
                method: "turn/start".into(),
                code: Some(3),
                stderr: "ERROR not signed in".into()
            }
        );
        assert_eq!(
            rpc.done().await,
            RpcExit {
                code: Some(3),
                stderr: "ERROR not signed in".into()
            }
        );
        assert!(rpc.closed());
        // after the end, a request fails at once rather than hanging
        assert!(rpc.request("turn/start", None).await.unwrap_err().closed());
    }

    #[tokio::test]
    async fn end_closes_stdin_and_kill_kills() {
        let (proc, mut f) = fake_proc();
        let rpc = RpcClient::new(proc, RpcOptions::default());
        rpc.start();
        rpc.end();
        for _ in 0..200 {
            if f.ended.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(f.ended.load(Ordering::SeqCst));
        rpc.kill();
        assert!(f.killed.load(Ordering::SeqCst));
        f.exit(None);
        assert_eq!(rpc.done().await.code, None);
    }

    #[tokio::test]
    async fn wire_taps_sends_before_writing_and_stdout_before_dispatch_including_non_json_and_flush()
     {
        let (proc, mut f) = fake_proc();
        let wire: Arc<StdMutex<Vec<(String, String)>>> = Arc::default();
        let early: Arc<StdMutex<Vec<bool>>> = Arc::default();
        let (w, e, sent) = (wire.clone(), early.clone(), f.sent.clone());
        let tap: crate::driver::WireTap = Arc::new(move |d, l| {
            if d == crate::runtypes::WireDir::In {
                e.lock().unwrap().push(sent.lock().unwrap().is_empty());
            }
            let dir = if d == crate::runtypes::WireDir::In {
                "in"
            } else {
                "out"
            };
            w.lock().unwrap().push((dir.into(), l.into()));
        });
        let rpc = RpcClient::new(
            proc,
            RpcOptions {
                tap: Some(tap),
                ..Default::default()
            },
        );
        let last: Arc<StdMutex<Vec<(String, String)>>> = Arc::default();
        let (w, l) = (wire.clone(), last.clone());
        rpc.on_notification(Arc::new(move |_, _| {
            let at = w.lock().unwrap().last().cloned().unwrap();
            l.lock().unwrap().push(at);
            Ok(())
        }));
        rpc.start();
        rpc.notify("initialized", None);
        f.emit("not JSON\n{\"method\":\"notice\"}\nlast chatter")
            .await;
        f.exit(Some(0));
        rpc.done().await;
        assert_eq!(*early.lock().unwrap(), vec![true]);
        assert_eq!(
            *last.lock().unwrap(),
            vec![("out".to_string(), "{\"method\":\"notice\"}".to_string())]
        );
        let pairs = |v: &[(&str, &str)]| -> Vec<(String, String)> {
            v.iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect()
        };
        assert_eq!(
            *wire.lock().unwrap(),
            pairs(&[
                ("in", "{\"method\":\"initialized\"}"),
                ("out", "not JSON"),
                ("out", "{\"method\":\"notice\"}"),
                ("out", "last chatter")
            ])
        );
    }

    /// Not a TypeScript test: its handlers call the server's hooks in place,
    /// so here the read loop waits on `drained` after each line before it
    /// dispatches the next, and a chunk's answers still reach their waiters
    /// after the chunk's last line.
    #[tokio::test]
    async fn the_read_loop_waits_on_drained_after_each_line_and_answers_after_the_chunk() {
        let (proc, mut f) = fake_proc();
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let drained: crate::driver::DrainFn = {
            let (gate, calls) = (gate.clone(), calls.clone());
            Arc::new(move || -> crate::driver::BoxFut<()> {
                calls.fetch_add(1, Ordering::SeqCst);
                let gate = gate.clone();
                Box::pin(async move { gate.acquire().await.unwrap().forget() })
            })
        };
        let rpc = RpcClient::new(
            proc,
            RpcOptions {
                drained: Some(drained),
                ..Default::default()
            },
        );
        let got: Arc<StdMutex<Vec<String>>> = Arc::default();
        let g = got.clone();
        rpc.on_notification(Arc::new(move |m, _| {
            g.lock().unwrap().push(m.to_string());
            Ok(())
        }));
        rpc.start();
        let mut answer = rpc.request("turn/start", None);
        f.sent_n(1).await;
        f.emit("{\"method\":\"a\"}\n{\"id\":1,\"result\":{}}\n{\"method\":\"b\"}\n")
            .await;
        // what the handler has heard, and how many waits have begun
        let now = || {
            let heard = got.lock().unwrap().clone();
            (heard, calls.load(Ordering::SeqCst))
        };
        tick().await;
        assert_eq!(now(), (vec!["a".to_string()], 1));
        gate.add_permits(1);
        tick().await;
        // the answer's line is dispatched and waited on; its waiter is not told yet
        assert_eq!(now(), (vec!["a".to_string()], 2));
        let early = tokio::time::timeout(Duration::from_millis(20), &mut answer).await;
        assert!(early.is_err());
        gate.add_permits(1);
        tick().await;
        assert_eq!(now(), (vec!["a".to_string(), "b".to_string()], 3));
        let early = tokio::time::timeout(Duration::from_millis(20), &mut answer).await;
        assert!(early.is_err());
        gate.add_permits(1);
        assert_eq!(answer.await, Ok(json!({})));
        assert_eq!(now().1, 3);
        f.exit(Some(0));
        rpc.done().await;
    }
}
