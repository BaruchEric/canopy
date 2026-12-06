//! A shell on a plain pty (`openPtyTerm` and `startTerm` in the Bun
//! server): what a backend with no tmux, or with `CANOPY_TMUX=0`, runs. One
//! process for the shell, shared by every socket that names it, with the
//! last stretch of its output kept for the next socket (`Scrollback`). It
//! lives in this server and ends with it.
//!
//! The shell's pump owns the pty. A socket hands it keystrokes and resizes
//! over `PtyShell::input` and reads output from a channel of its own, which
//! it joins under the same lock the pump writes the scrollback under, so a
//! socket misses nothing and reads nothing twice.

use super::{Actor, Live, Sink, Socket, TermInfo, Terms, close, lock};
use crate::app::AppState;
use crate::pty::{PtyCommand, PtyEvent, PtyProcess, spawn_on_pty};
use axum::extract::ws::{Message, WebSocket};
use canopy_auth::CallerKind;
use canopy_core::host::parse_locator;
use canopy_core::people::OWNER_ID;
use canopy_core::term::{
    SCROLLBACK_CAP, Scrollback, TermSize, is_keystroke, parse_term_message, shell_args,
    shell_handle, term_env,
};
use canopy_core::types::now_ms;
use futures_util::stream::SplitStream;
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

/// What a socket, or the server, sends the shell.
pub(super) enum PtyIn {
    Write(Vec<u8>),
    Resize(TermSize),
    /// ends the shell; its exit still reaches every socket
    Close,
}

/// What the shell sends a socket on it.
enum PtyOut {
    Data(Vec<u8>),
    Exit(i32),
}

/// A shell a socket is on: its identity, the way in, and what it shares.
type Joined = (
    Arc<AtomicBool>,
    mpsc::UnboundedSender<PtyIn>,
    Arc<Mutex<Shared>>,
);

/// What the pump and the sockets share.
struct Shared {
    scrollback: Scrollback,
    outs: HashMap<u64, mpsc::UnboundedSender<PtyOut>>,
}

/// A shell's own pty, as its `Live` holds it.
pub(super) struct PtyShell {
    pub(super) input: mpsc::UnboundedSender<PtyIn>,
    shared: Arc<Mutex<Shared>>,
}

/// The environment of a new pty shell (`shellEnv` and `treeEnv` over
/// `termEnv`): this server's, its tailchan handle, where it runs and a
/// token of its own.
fn shell_env(s: &AppState, t: &Terms, ctx: &Socket, handle: Option<&str>) -> Vec<(String, String)> {
    let mut env = term_env(&t.env);
    let mut put = |k: String, v: String| match env.iter_mut().find(|(name, _)| *name == k) {
        Some(slot) => slot.1 = v,
        None => env.push((k, v)),
    };
    // the outer tmux's names, which only a tmux client must not see
    for (k, v) in &t.outer_tmux {
        put(k.clone(), v.clone());
    }
    if let Some(h) = handle {
        put("TAILCHAN_AS".into(), h.to_string());
    }
    let user = Some(ctx.actor.person.as_str());
    for (k, v) in t.session_env(s, &ctx.repo_id, &ctx.path, &ctx.id, user) {
        put(k, v);
    }
    for (k, v) in &ctx.tree_env {
        put(k.clone(), v.clone());
    }
    env
}

/// Starts the shell under the socket's name and takes it into the map
/// (`openPtyTerm`). Fails when the spawn does (a folder that is gone, a
/// shell that is not there).
fn open(
    s: &Arc<AppState>,
    t: &Arc<Terms>,
    ctx: &Socket,
    first: (u64, mpsc::UnboundedSender<PtyOut>),
) -> std::io::Result<Joined> {
    let local = parse_locator(&ctx.path).host.is_none();
    let handle = (s.gates.chan && local).then(|| shell_handle(&ctx.repo_name, &ctx.id));
    let proc = spawn_on_pty(
        &PtyCommand {
            argv: shell_args(&ctx.path, &t.shell),
            cwd: local.then(|| ctx.path.clone()),
            env: shell_env(s, t, ctx, handle.as_deref()),
        },
        ctx.size,
    )?;
    let (input, inbox) = mpsc::unbounded_channel();
    let shared = Arc::new(Mutex::new(Shared {
        scrollback: Scrollback::new(SCROLLBACK_CAP),
        outs: HashMap::from([first]),
    }));
    let mut live = Live::new(TermInfo {
        id: ctx.id.clone(),
        repo_id: ctx.repo_id.clone(),
        path: ctx.path.clone(),
        place: ctx.place.clone(),
        attached: false,
        viewers: vec![],
        started_at: now_ms(),
        ranger: false,
        restored_at: None,
        handle,
        task: None,
        label: ctx.label.clone(),
        who: None,
    });
    live.pty = Some(PtyShell {
        input: input.clone(),
        shared: shared.clone(),
    });
    let held = live.ending.clone();
    lock(&t.live).insert(ctx.id.clone(), live);
    tokio::spawn(pump(
        s.clone(),
        t.clone(),
        ctx.id.clone(),
        held.clone(),
        proc,
        inbox,
        shared.clone(),
    ));
    t.tell_terms(s);
    t.note_shell(s, Some(&ctx.actor), &ctx.repo_id, &ctx.repo_name);
    Ok((held, input, shared))
}

/// Starts a plain-pty shell for a server-side resume.  There is no browser
/// socket to supply the first output receiver, but the regular `open` path is
/// still used so environment, token and shell bookkeeping stay identical to
/// a browser's first connection.  The output receiver is intentionally
/// dropped: the live shell's scrollback and the next browser socket own its
/// subsequent output.
#[allow(clippy::too_many_arguments)]
pub(super) fn open_resume(
    s: &Arc<AppState>,
    t: &Arc<Terms>,
    repo_id: &str,
    repo_name: &str,
    path: &str,
    id: &str,
    place: &str,
    size: TermSize,
) -> std::io::Result<mpsc::UnboundedSender<PtyIn>> {
    let (out, _rx) = mpsc::unbounded_channel();
    let ctx = Socket {
        caller_token: Default::default(),
        repo_id: repo_id.to_string(),
        repo_name: repo_name.to_string(),
        path: path.to_string(),
        id: id.to_string(),
        place: place.to_string(),
        attach: false,
        ranger: false,
        start: None,
        refused: None,
        prompt: String::new(),
        label: None,
        size,
        device: None,
        actor: Actor {
            person: OWNER_ID.to_string(),
            kind: CallerKind::None,
        },
        tree_env: vec![],
    };
    let (_, input, _) = open(s, t, &ctx, (0, out))?;
    Ok(input)
}

/// The shell's output to its scrollback and every socket on it, what they
/// send to the shell, and its exit to them all (`startTerm`'s hooks).
async fn pump(
    s: Arc<AppState>,
    t: Arc<Terms>,
    id: String,
    held: Arc<AtomicBool>,
    mut proc: PtyProcess,
    mut inbox: mpsc::UnboundedReceiver<PtyIn>,
    shared: Arc<Mutex<Shared>>,
) {
    let mut hung = false;
    let code = loop {
        tokio::select! {
            ev = proc.next() => match ev {
                PtyEvent::Data(d) => {
                    let mut sh = lock(&shared);
                    sh.scrollback.push(&d);
                    sh.outs.retain(|_, tx| tx.send(PtyOut::Data(d.clone())).is_ok());
                }
                PtyEvent::Exit(code) => break code,
            },
            msg = inbox.recv(), if !hung => match msg {
                Some(PtyIn::Write(b)) => proc.write(&b).await,
                Some(PtyIn::Resize(size)) => proc.resize(size),
                // what it still had to say is read after it is gone
                Some(PtyIn::Close) | None => {
                    hung = true;
                    proc.hang_up().await;
                }
            },
        }
    };
    t.drop_live(&id, Some(&held));
    let outs = std::mem::take(&mut lock(&shared).outs);
    for tx in outs.values() {
        let _ = tx.send(PtyOut::Exit(code));
    }
    t.tell_terms(&s);
}

/// A socket onto a shell on a plain pty: the shell started when this is
/// the first socket to name it, else what it wrote while no one was looking
/// and then the socket's size, so a full-screen program repaints.
pub(super) async fn join(
    s: Arc<AppState>,
    t: Arc<Terms>,
    ctx: Socket,
    mut sink: Sink,
    mut stream: SplitStream<WebSocket>,
) {
    let id = ctx.id.clone();
    let key = t.next_socket.fetch_add(1, Ordering::SeqCst);
    let (tx, mut rx) = mpsc::unbounded_channel::<PtyOut>();
    // a held shell: the scrollback read and the channel joined in one step
    let joined = {
        let live = lock(&t.live);
        live.get(&id).and_then(|l| {
            let pty = l.pty.as_ref()?;
            let mut sh = lock(&pty.shared);
            sh.outs.insert(key, tx.clone());
            let on: Joined = (l.ending.clone(), pty.input.clone(), pty.shared.clone());
            Some((on, sh.scrollback.bytes()))
        })
    };
    let (held, input, shared) = match joined {
        Some(((held, input, shared), missed)) => {
            if let Some(l) = lock(&t.live).get_mut(&id)
                && Arc::ptr_eq(&l.ending, &held)
            {
                l.sockets.insert(key, ctx.device.clone());
            }
            if !missed.is_empty() && sink.send(Message::Binary(missed.into())).await.is_err() {
                unhook(&s, &t, &id, key, &held);
                return;
            }
            let _ = input.send(PtyIn::Resize(ctx.size));
            t.tell_terms(&s);
            (held, input, shared)
        }
        None => {
            let on = match open(&s, &t, &ctx, (key, tx)) {
                Ok(v) => v,
                Err(e) => return close(&mut sink, 1011, &e.to_string()).await,
            };
            if let Some(start) = &ctx.start {
                tokio::spawn(super::type_agent(
                    s.clone(),
                    t.clone(),
                    id.clone(),
                    start.clone(),
                    ctx.prompt.clone(),
                ));
            }
            if let Some(l) = lock(&t.live).get_mut(&id)
                && Arc::ptr_eq(&l.ending, &on.0)
            {
                l.sockets.insert(key, ctx.device.clone());
            }
            t.tell_terms(&s);
            on
        }
    };
    let revoked = ctx.caller_token.closed();
    tokio::pin!(revoked);
    loop {
        tokio::select! {
            _ = &mut revoked => {
                close(&mut sink, 1008, "caller revoked").await;
                break;
            }
            out = rx.recv() => match out {
                Some(PtyOut::Data(d)) => {
                    if sink.send(Message::Binary(d.into())).await.is_err() {
                        break;
                    }
                }
                // the pump has let go of the shell and its sockets already
                Some(PtyOut::Exit(code)) => {
                    let _ = sink
                        .send(Message::Text(json!({ "exit": code }).to_string().into()))
                        .await;
                    return close(&mut sink, 1000, "the shell exited").await;
                }
                None => break,
            },
            msg = stream.next() => match msg {
                Some(Ok(Message::Binary(b))) => {
                    // a person at the keyboard, not the terminal answering a query
                    if is_keystroke(&b)
                        && let Some(l) = lock(&t.live).get_mut(&id)
                    {
                        l.last_input = Some(now_ms());
                    }
                    let _ = input.send(PtyIn::Write(b.to_vec()));
                }
                Some(Ok(Message::Text(text))) => {
                    if let Some(size) = parse_term_message(text.as_str()) {
                        let _ = input.send(PtyIn::Resize(size));
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Close(_)) | Err(_)) | None => break,
            },
        }
    }
    // the browser going away leaves the shell running for the next socket
    lock(&shared).outs.remove(&key);
    unhook(&s, &t, &id, key, &held);
}

/// takes a socket off its shell and says so when it was on it
fn unhook(s: &AppState, t: &Terms, id: &str, key: u64, held: &Arc<AtomicBool>) {
    let was = lock(&t.live)
        .get_mut(id)
        .filter(|l| Arc::ptr_eq(&l.ending, held))
        .is_some_and(|l| l.sockets.remove(&key).is_some());
    if was {
        t.tell_terms(s);
    }
}
