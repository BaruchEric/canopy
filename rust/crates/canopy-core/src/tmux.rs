//! canopy's tmux server (`src/core/tmux.ts`): the thing that lets a shell
//! outlive the canopy process. Every shell is a session named for its id on
//! a socket under the config dir, started with `lib/tmux.conf` (no status bar,
//! no prefix). Tasks and the ranger run in sessions of their own with
//! `remain-on-exit`, and steering sends words through per-steer named paste
//! buffers. Every argv starts with `tmux_argv`'s front, which names canopy's
//! own socket, so nothing here reaches another tmux server.

use crate::exec::{ExecOptions, exec, which};
use crate::host::{parse_locator, shell_quote};
use crate::js::{random_uuid, slice_units};
use crate::pathx::{join, js_squash_ws, js_trim};
use crate::store::config_dir;
use crate::term::{TermSize, is_term_id, js_number, term_place};
use crate::types::now_ms;
use regex::Regex;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

/// What a session knows about the shell it holds.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TmuxMeta {
    pub id: String,
    pub repo_id: String,
    /// the repo's locator, where the shell landed
    pub path: String,
    pub place: String,
    /// the tailchan handle the shell runs under (`TAILCHAN_AS`)
    pub handle: Option<String>,
    /// the name a tab gave the shell by hand (`@canopy_label`)
    pub label: Option<String>,
    /// more of the session's environment, in order
    pub env: Vec<(String, String)>,
}

const PREFIX: &str = "canopy-";

/// the session for a shell: its id is tmux-name-safe (hex, no dots or colons)
pub fn session_name(id: &str) -> String {
    format!("{PREFIX}{id}")
}

/// the shell a session name is for, or None for one canopy did not make
pub fn session_id(name: &str) -> Option<String> {
    let id = name.strip_prefix(PREFIX)?;
    is_term_id(id).then(|| id.to_string())
}

fn strings(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

/// The front of every tmux argv: the binary, `-u` to force UTF-8, canopy's
/// socket and its config.
pub fn tmux_argv(bin: &str, socket: &str, conf: &str) -> Vec<String> {
    strings(&[bin, "-u", "-S", socket, "-f", conf])
}

/// Leaves a session's mouse to the browser terminal: tmux 3.8 turns `mouse`
/// on, and a tmux that has the mouse takes the drag, the wheel and the
/// right button for its own selection, so xterm selects nothing.
pub fn mouse_off_args(name: &str) -> Vec<String> {
    strings(&[";", "set-option", "-t", name, "mouse", "off"])
}

fn option(name: &str, key: &str, value: &str) -> Vec<String> {
    strings(&[";", "set-option", "-t", name, key, value])
}

/// A detached session for a shell, sized for the terminal that will show
/// it, running `command`, then the repo, place and path set on it in the
/// same call. A local folder is the session's start directory; a remote
/// shell is an ssh line and starts here. A handle goes into the session's
/// environment as `TAILCHAN_AS` and onto it as an option; `env` goes in
/// beside it.
pub fn new_session_args(
    base: &[String],
    meta: &TmuxMeta,
    size: TermSize,
    command: &[String],
) -> Vec<String> {
    let name = session_name(&meta.id);
    let l = parse_locator(&meta.path);
    let mut out = base.to_vec();
    out.extend(strings(&["new-session", "-d", "-s", &name]));
    if l.host.is_none() {
        out.extend(strings(&["-c", &l.path]));
    }
    if let Some(h) = &meta.handle {
        out.extend(["-e".into(), format!("TAILCHAN_AS={h}")]);
    }
    for (k, v) in &meta.env {
        out.extend(["-e".into(), format!("{k}={v}")]);
    }
    out.extend([
        "-x".into(),
        size.cols.to_string(),
        "-y".into(),
        size.rows.to_string(),
        command
            .iter()
            .map(|w| shell_quote(w))
            .collect::<Vec<_>>()
            .join(" "),
    ]);
    out.extend(option(&name, "@canopy_repo", &meta.repo_id));
    out.extend(option(&name, "@canopy_place", &meta.place));
    out.extend(option(&name, "@canopy_path", &meta.path));
    out.extend(mouse_off_args(&name));
    if let Some(h) = &meta.handle {
        out.extend(option(&name, "@canopy_handle", h));
    }
    if let Some(l) = &meta.label {
        out.extend(option(&name, "@canopy_label", l));
    }
    out
}

fn with(base: &[String], rest: &[&str]) -> Vec<String> {
    let mut out = base.to_vec();
    out.extend(strings(rest));
    out
}

/// names a session's shell by hand, or takes the name off when `label` is empty
pub fn label_args(base: &[String], id: &str, label: &str) -> Vec<String> {
    let name = session_name(id);
    if label.is_empty() {
        with(base, &["set-option", "-u", "-t", &name, "@canopy_label"])
    } else {
        with(base, &["set-option", "-t", &name, "@canopy_label", label])
    }
}

/// moves a session's shell to the strip or a repo's panel
pub fn place_args(base: &[String], id: &str, place: &str) -> Vec<String> {
    with(
        base,
        &[
            "set-option",
            "-t",
            &session_name(id),
            "@canopy_place",
            place,
        ],
    )
}

pub fn supports_hyperlinks(version: &str) -> bool {
    static VERSION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^tmux\s+([0-9]+)\.([0-9]+)").unwrap());
    let Some(v) = VERSION.captures(crate::pathx::js_trim(version)) else {
        return false;
    };
    let (Ok(major), Ok(minor)) = (v[1].parse::<f64>(), v[2].parse::<f64>()) else {
        return false;
    };
    major.is_finite() && minor.is_finite() && (major > 3.0 || (major == 3.0 && minor >= 4.0))
}

pub fn attach_args(base: &[String], id: &str, hyperlinks: bool) -> Vec<String> {
    let mut args = base.to_vec();
    if hyperlinks {
        args.extend(["-T", "hyperlinks"].map(String::from));
    }
    args.extend(["attach-session".into(), "-t".into(), session_name(id)]);
    args
}

pub fn kill_args(base: &[String], id: &str) -> Vec<String> {
    with(base, &["kill-session", "-t", &session_name(id)])
}

pub fn has_args(base: &[String], id: &str) -> Vec<String> {
    with(base, &["has-session", "-t", &session_name(id)])
}

/// how many lines of history a new client is handed
pub const HISTORY_LINES: usize = 2000;

pub fn history_size_args(base: &[String], id: &str) -> Vec<String> {
    with(
        base,
        &[
            "display-message",
            "-p",
            "-t",
            &session_name(id),
            "#{history_size}",
        ],
    )
}

/// the last `lines` of history before the screen, colors kept, wrapped
/// lines joined so the client wraps them at its own width
pub fn capture_args(base: &[String], id: &str, lines: usize) -> Vec<String> {
    with(
        base,
        &[
            "capture-pane",
            "-p",
            "-e",
            "-J",
            "-t",
            &session_name(id),
            "-S",
            &format!("-{lines}"),
            "-E",
            "-1",
        ],
    )
}

/// The same capture, plus the screen the pane shows now: what is on screen
/// is redrawn for a client that attaches, so `capture_args` leaves it out,
/// but nothing redraws it after the machine goes down. This is the shape
/// kept on disk.
pub fn snapshot_args(base: &[String], id: &str, lines: usize) -> Vec<String> {
    with(
        base,
        &[
            "capture-pane",
            "-p",
            "-e",
            "-J",
            "-t",
            &session_name(id),
            "-S",
            &format!("-{lines}"),
            "-E",
            "-",
        ],
    )
}

/// what tmux can say about the pane: its command, its title, whether a
/// full-screen program has the alternate screen, and the pane's own pid
pub const PANE_FORMAT: &str =
    "#{pane_current_command}\t#{pane_title}\t#{alternate_on}\t#{pane_pid}";

pub fn pane_args(base: &[String], id: &str) -> Vec<String> {
    with(
        base,
        &[
            "display-message",
            "-p",
            "-t",
            &session_name(id),
            PANE_FORMAT,
        ],
    )
}

/// keys to the pane: tmux key names (Escape, Enter), or with `literal` text typed as is
pub fn keys_args(base: &[String], id: &str, keys: &[&str], literal: bool) -> Vec<String> {
    let mut out = with(base, &["send-keys", "-t", &session_name(id)]);
    if literal {
        out.push("-l".into());
    }
    out.extend(strings(keys));
    out
}

/// A line typed into a shell, ended with C-j rather than Enter, which
/// ble.sh runs whatever waits behind it.
pub fn send_line_args(base: &[String], id: &str, line: &str) -> Vec<String> {
    with(base, &["send-keys", "-t", &session_name(id), line, "C-j"])
}

/// what ends a line canopy types into a shell on a plain pty: C-j, for the
/// same reason as `send_line_args`
pub const LINE_END: &str = "\n";

/* ---------- tasks: a session that runs one command and keeps its pane when it ends ---------- */

/// Metadata for a task's tmux session.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TaskMeta {
    pub id: String,
    pub repo_id: String,
    pub path: String,
    pub task: String,
    /// the worktree it runs in; `path` stays the repo's main checkout
    pub tree: Option<String>,
}

/// A task's session: a placeholder `sleep` until `respawn_args` swaps the real
/// command in, so the log's pipe can be attached first and catch the
/// command's first line. Tagged like a shell plus `@canopy_task`, which is
/// what keeps it out of every shell list, and set to keep its pane when the
/// command exits, so the exit code can be read.
pub fn task_session_args(base: &[String], meta: &TaskMeta, size: TermSize) -> Vec<String> {
    let name = session_name(&meta.id);
    let l = parse_locator(&meta.path);
    let mut out = base.to_vec();
    out.extend(strings(&["new-session", "-d", "-s", &name]));
    if l.host.is_none() {
        out.extend(strings(&["-c", &l.path]));
    }
    out.extend([
        "-x".into(),
        size.cols.to_string(),
        "-y".into(),
        size.rows.to_string(),
        ["sleep", "2147483647"]
            .iter()
            .map(|w| shell_quote(w))
            .collect::<Vec<_>>()
            .join(" "),
    ]);
    out.extend(option(&name, "@canopy_repo", &meta.repo_id));
    out.extend(option(&name, "@canopy_place", "strip"));
    out.extend(option(&name, "@canopy_path", &meta.path));
    out.extend(option(&name, "@canopy_task", &meta.task));
    if let Some(tree) = meta.tree.as_deref().filter(|t| !t.is_empty()) {
        out.extend(option(&name, "@canopy_worktree", tree));
    }
    out.extend(mouse_off_args(&name));
    out.extend(strings(&[
        ";",
        "set-option",
        "-w",
        "-t",
        &name,
        "remain-on-exit",
        "on",
    ]));
    out
}

/// everything the pane writes, appended to the log; given again it replaces the pipe
pub fn pipe_args(base: &[String], id: &str, log: &str) -> Vec<String> {
    let name = session_name(id);
    let cmd = format!("cat >> {}", shell_quote(log));
    with(base, &["pipe-pane", "-t", &name, &cmd])
}

/// the pane's process swapped for `command`, killing whatever ran there;
/// `env` goes into the new process's environment
pub fn respawn_args(
    base: &[String],
    id: &str,
    command: &[String],
    dir: Option<&str>,
    env: &[(String, String)],
) -> Vec<String> {
    let mut out = with(base, &["respawn-pane", "-k", "-t", &session_name(id)]);
    if let Some(dir) = dir {
        out.extend(["-c".into(), dir.to_string()]);
    }
    for (k, v) in env {
        out.extend(["-e".into(), format!("{k}={v}")]);
    }
    out.push(
        command
            .iter()
            .map(|w| shell_quote(w))
            .collect::<Vec<_>>()
            .join(" "),
    );
    out
}

/// ^C to the pane, the polite first half of a stop
pub fn interrupt_args(base: &[String], id: &str) -> Vec<String> {
    with(base, &["send-keys", "-t", &session_name(id), "C-c"])
}

/// one line per session on the server, its pane's fields off its active pane
/// (a task's session has only the one): session, task, repo, path, dead,
/// exit status, created, worktree
pub const TASK_PANE_FORMAT: &str = "#{session_name}\t#{@canopy_task}\t#{@canopy_repo}\t#{@canopy_path}\t#{pane_dead}\t#{pane_dead_status}\t#{session_created}\t#{@canopy_worktree}";

/// `list-sessions` rather than `list-panes -a`: the shells container's server
/// outlives its last session, and `list-panes` there fails ("no current
/// target") where this answers an empty list
pub fn task_panes_args(base: &[String]) -> Vec<String> {
    with(base, &["list-sessions", "-F", TASK_PANE_FORMAT])
}

/// One task pane read from `task_panes_args`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskPane {
    pub term_id: String,
    pub task: String,
    pub repo_id: String,
    pub path: String,
    pub dead: bool,
    /// the exit status once dead; `None` while alive or when tmux did not say
    pub code: Option<i32>,
    /// ms
    pub created_at: i64,
    /// the worktree it runs in, when not the repo's main checkout
    pub tree: Option<String>,
}

/// reads `task_panes_args`, keeping the panes of task sessions canopy made
pub fn parse_task_panes(out: &str, now: i64) -> Vec<TaskPane> {
    let mut panes = vec![];
    for line in out.split('\n') {
        if line.is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        let at = |i: usize| f.get(i).copied().unwrap_or("");
        let Some(term_id) = session_id(at(0)) else {
            continue;
        };
        let (task, repo_id, path) = (at(1), at(2), at(3));
        if task.is_empty() || repo_id.is_empty() || path.is_empty() {
            continue;
        }
        let dead = at(4) == "1";
        let status = at(5);
        let code_num = js_number(status);
        let secs = js_number(at(6));
        let tree = at(7);
        panes.push(TaskPane {
            term_id,
            task: task.into(),
            repo_id: repo_id.into(),
            path: path.into(),
            dead,
            code: if dead && !status.is_empty() && code_num.is_finite() {
                Some(code_num as i32)
            } else {
                None
            },
            created_at: if secs.is_finite() && secs > 0.0 {
                (secs * 1000.0) as i64
            } else {
                now
            },
            tree: (!tree.is_empty()).then(|| tree.to_string()),
        });
    }
    panes
}

/* ---------- the ranger: canopy's always-on agent, one session of its own ---------- */

/// The ranger's session: a placeholder `sleep` until `respawn_args` swaps its
/// claude in, kept when claude exits so the hub reads the exit. It has no
/// `@canopy_repo`, so neither the shell list nor the task list reads it, and
/// `@canopy_ranger` is what the ranger's own list keys on.
pub fn ranger_session_args(base: &[String], id: &str, root: &str, size: TermSize) -> Vec<String> {
    let name = session_name(id);
    let mut out = base.to_vec();
    out.extend(strings(&["new-session", "-d", "-s", &name, "-c", root]));
    out.extend([
        "-x".into(),
        size.cols.to_string(),
        "-y".into(),
        size.rows.to_string(),
        ["sleep", "2147483647"]
            .iter()
            .map(|w| shell_quote(w))
            .collect::<Vec<_>>()
            .join(" "),
    ]);
    out.extend(option(&name, "@canopy_ranger", "1"));
    out.extend(option(&name, "@canopy_path", root));
    out.extend(mouse_off_args(&name));
    out.extend(strings(&[
        ";",
        "set-option",
        "-w",
        "-t",
        &name,
        "remain-on-exit",
        "on",
    ]));
    out
}

/// one line per session: name, ranger mark, dead, exit status, created, and
/// the window's last output (unix seconds), which says how long it has been quiet
pub const RANGER_FORMAT: &str = "#{session_name}\t#{@canopy_ranger}\t#{pane_dead}\t#{pane_dead_status}\t#{session_created}\t#{window_activity}";

pub fn ranger_panes_args(base: &[String]) -> Vec<String> {
    with(base, &["list-sessions", "-F", RANGER_FORMAT])
}

/// One ranger pane read from `ranger_panes_args`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangerPane {
    pub term_id: String,
    pub dead: bool,
    /// the exit status once dead; `None` while alive or when tmux did not say
    pub code: Option<i32>,
    /// ms
    pub created_at: i64,
    /// ms; when the pane last wrote anything
    pub activity_at: Option<i64>,
}

/// reads `ranger_panes_args`, keeping the ranger's sessions only
pub fn parse_ranger_panes(out: &str, now: i64) -> Vec<RangerPane> {
    let mut panes = vec![];
    for line in out.split('\n') {
        if line.is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        let at = |i: usize| f.get(i).copied().unwrap_or("");
        let Some(term_id) = session_id(at(0)) else {
            continue;
        };
        if at(1) != "1" {
            continue;
        }
        let dead = at(2) == "1";
        let status = at(3);
        let code_num = js_number(status);
        let secs = js_number(at(4));
        let act = js_number(at(5));
        panes.push(RangerPane {
            term_id,
            dead,
            code: if dead && !status.is_empty() && code_num.is_finite() {
                Some(code_num as i32)
            } else {
                None
            },
            created_at: if secs.is_finite() && secs > 0.0 {
                (secs * 1000.0) as i64
            } else {
                now
            },
            activity_at: if act.is_finite() && act > 0.0 {
                Some((act * 1000.0) as i64)
            } else {
                None
            },
        });
    }
    panes
}

/// A setup line a task runs first in a checkout with no node_modules, and
/// the files, any one of which must be at the root for it to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskSetup {
    pub line: String,
    pub if_any: Option<Vec<String>>,
}

/// The setup a repo with a bun lockfile and no setup line of its own gets.
pub fn bun_setup() -> TaskSetup {
    TaskSetup {
        line: "bun install --frozen-lockfile".into(),
        if_any: Some(vec!["bun.lock".into(), "bun.lockb".into()]),
    }
}

/// What a task's shell runs ahead of its command, so a checkout that has a
/// package.json and no node_modules (a fresh clone) installs before its
/// first build: the setup line, at the checkout's root, announced so the log
/// says why the start is slow. A setup that fails ends the task with its
/// exit code. The check runs where the task runs, so it holds on another
/// host too. Each part sits on a line of its own, so a trailing comment in
/// the line cuts nothing off.
pub fn setup_first(root: &str, setup: &TaskSetup) -> String {
    let q = shell_quote(root);
    let any = match setup.if_any.as_deref() {
        Some(files) if !files.is_empty() => {
            let checks = files
                .iter()
                .map(|f| format!("[ -f {q}/{} ]", shell_quote(f)))
                .collect::<Vec<_>>()
                .join(" || ");
            format!(" && {{ {checks}; }}")
        }
        _ => String::new(),
    };
    let banner = shell_quote(&format!(
        "canopy: no node_modules, so the setup line runs first: {}",
        setup.line
    ));
    [
        format!("if [ -f {q}/package.json ] && [ ! -d {q}/node_modules ]{any}; then"),
        format!("printf '%s\\n' {banner}"),
        "(".into(),
        format!("cd -- {q} || exit"),
        setup.line.clone(),
        ") || exit $?".into(),
        "fi".into(),
    ]
    .join("\n")
}

/// Command and optional local working directory for a task pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskCommand {
    pub command: Vec<String>,
    pub dir: Option<String>,
}

/// What a task's pane runs: a cd to its folder, then `sh -lc` there, or an
/// ssh line that does the same on the other host, so the pane's exit status
/// is the command's own either way. The cd is in the command rather than
/// left to `respawn-pane -c`, since tmux quietly starts in the home folder
/// when that one is missing; this way a missing folder fails the task.
/// With `setup`, `setup_first` runs ahead of the command.
pub fn task_command(
    locator: &str,
    cmd: &str,
    cwd: Option<&str>,
    setup: Option<&TaskSetup>,
) -> TaskCommand {
    let l = parse_locator(locator);
    let dir = match cwd.filter(|c| !c.is_empty()) {
        Some(c) => join(&l.path, c),
        None => l.path.clone(),
    };
    let script = match setup {
        Some(s) => format!("{}\n{cmd}", setup_first(&l.path, s)),
        None => cmd.to_string(),
    };
    let run = format!("BROWSER=none exec sh -lc {}", shell_quote(&script));
    match l.host {
        None => TaskCommand {
            command: vec![
                "sh".into(),
                "-c".into(),
                format!("cd -- {} && {run}", shell_quote(&dir)),
            ],
            dir: Some(dir),
        },
        Some(host) => TaskCommand {
            command: vec![
                "ssh".into(),
                "-t".into(),
                "--".into(),
                host,
                format!("cd {} && {run}", shell_quote(&dir)),
            ],
            dir: None,
        },
    }
}

/// What a client is sent before tmux draws for it: the captured history as
/// terminal lines, then enough newlines to push them off a screen of
/// `rows`, since tmux's first draw clears the screen. Empty when there is
/// no history.
pub fn prime_text(captured: &str, rows: u16) -> String {
    let lines = captured
        .strip_suffix("\r\n")
        .or_else(|| captured.strip_suffix('\n'))
        .unwrap_or(captured);
    if lines.is_empty() {
        return String::new();
    }
    format!(
        "{}\x1b[0m{}",
        lines.split('\n').collect::<Vec<_>>().join("\r\n"),
        "\r\n".repeat(usize::from(rows.max(1)))
    )
}

/// one line per session: name, repo, place, created (unix seconds), path,
/// handle, task, label
pub const LIST_FORMAT: &str = "#{session_name}\t#{@canopy_repo}\t#{@canopy_place}\t#{session_created}\t#{@canopy_path}\t#{@canopy_handle}\t#{@canopy_task}\t#{@canopy_label}";

pub fn list_args(base: &[String]) -> Vec<String> {
    with(base, &["list-sessions", "-F", LIST_FORMAT])
}

/// A session as the list prints it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmuxSession {
    pub id: String,
    pub repo_id: String,
    pub path: String,
    pub place: String,
    /// ms since the epoch
    pub created_at: i64,
    pub handle: Option<String>,
    /// the task a task's session runs; None for a shell
    pub task: Option<String>,
    pub label: Option<String>,
}

/// Reads `list-sessions -F LIST_FORMAT`. Sessions canopy did not make, or
/// that lost their repo, are left out; a time that does not read is `now`.
pub fn parse_sessions(out: &str, now: i64) -> Vec<TmuxSession> {
    let mut sessions = vec![];
    for line in out.split('\n') {
        if line.is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        let at = |i: usize| f.get(i).copied().unwrap_or("");
        let Some(id) = session_id(at(0)) else {
            continue;
        };
        let (repo_id, path) = (at(1), at(4));
        if repo_id.is_empty() || path.is_empty() {
            continue;
        }
        let secs = js_number(at(3));
        let some = |s: &str| (!s.is_empty()).then(|| s.to_string());
        sessions.push(TmuxSession {
            id,
            repo_id: repo_id.into(),
            path: path.into(),
            place: term_place(f.get(2).copied()).into(),
            created_at: if secs.is_finite() && secs > 0.0 {
                (secs * 1000.0) as i64
            } else {
                now
            },
            handle: some(at(5)),
            task: some(at(6)),
            label: some(at(7)),
        });
    }
    sessions
}

/// where a duplicate `new-session` is what tmux said, so the shell is there already
pub fn is_duplicate(stderr: &str) -> bool {
    stderr.contains("duplicate session")
}

/// where a list failing is only the server not running yet
pub fn no_server(stderr: &str) -> bool {
    stderr.contains("no server running") || stderr.contains("No such file")
}

/// What tmux says about a pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneInfo {
    pub command: String,
    pub title: String,
    pub fullscreen: bool,
    pub pid: Option<u32>,
}

/// reads one `PANE_FORMAT` line
pub fn parse_pane(line: &str) -> PaneInfo {
    let line = line.strip_suffix('\n').unwrap_or(line);
    let f: Vec<&str> = line.split('\t').collect();
    let at = |i: usize| f.get(i).copied().unwrap_or("");
    let pid = at(3);
    let n = js_number(pid);
    PaneInfo {
        command: at(0).into(),
        title: at(1).into(),
        fullscreen: at(2) == "1",
        pid: (!pid.is_empty() && n.fract() == 0.0 && n > 0.0 && n <= f64::from(u32::MAX))
            .then_some(n as u32),
    }
}

/// the pane as plain text, for a copy: the history and screen, or the
/// screen alone while a full-screen program is up
pub fn text_args(base: &[String], id: &str, fullscreen: bool, lines: usize) -> Vec<String> {
    let mut out = with(base, &["capture-pane", "-p", "-J", "-t", &session_name(id)]);
    if !fullscreen {
        out.extend(strings(&["-S", &format!("-{lines}"), "-E", "-"]));
    }
    out
}

/// the screen the pane shows now and nothing above it, colours kept and
/// lines left as the pane wraps them: what a peek at a shell draws
pub fn screen_args(base: &[String], id: &str) -> Vec<String> {
    with(base, &["capture-pane", "-p", "-e", "-t", &session_name(id)])
}

/* ---------- the server on this machine ---------- */

/// where tmux sits when PATH does not say (a launchd job gets a bare one)
const TMUX_PLACES: [&str; 3] = [
    "/opt/homebrew/bin/tmux",
    "/usr/local/bin/tmux",
    "/usr/bin/tmux",
];

/// the tmux binary, or `None` when there is none to find
pub fn find_tmux() -> Option<String> {
    if let Some(bin) = which("tmux") {
        return Some(bin);
    }
    for place in TMUX_PLACES {
        if Path::new(place).exists() {
            return Some(place.to_string());
        }
    }
    None
}

/// The argv front for canopy's tmux server, or `None` when tmux is not on
/// this machine or `CANOPY_TMUX=0` asked for plain ptys.
pub fn tmux_base(conf: &str) -> Option<Vec<String>> {
    if std::env::var("CANOPY_TMUX").ok().as_deref() == Some("0") {
        return None;
    }
    let bin = find_tmux()?;
    Some(tmux_argv(&bin, &join(&config_dir(), "tmux.sock"), conf))
}

/// one line per session: its name and the time of its last window activity,
/// which tmux counts in seconds since the epoch
pub const ACTIVITY_FORMAT: &str = "#{session_name}\t#{window_activity}";

/// session name to last activity in ms; a line with no numeric time is skipped
pub fn parse_activity(out: &str) -> HashMap<String, i64> {
    let mut seen = HashMap::new();
    for line in out.split('\n') {
        let mut parts = line.split('\t');
        let (Some(name), Some(secs)) = (parts.next(), parts.next()) else {
            continue;
        };
        if name.is_empty() || secs.is_empty() || !secs.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if let Ok(n) = secs.parse::<i64>() {
            seen.insert(name.to_string(), n * 1000);
        }
    }
    seen
}

fn opts_ms(ms: u64) -> ExecOptions {
    ExecOptions {
        timeout_ms: Some(ms),
        ..ExecOptions::default()
    }
}

/// each session's last activity; empty when the server is not running, and
/// an error when tmux fails for any other reason, so a caller can tell "no
/// shells" from "tmux did not answer"
pub async fn list_activity(base: &[String]) -> Result<HashMap<String, i64>, String> {
    let args = with(base, &["list-sessions", "-F", ACTIVITY_FORMAT]);
    let r = exec(&args, &opts_ms(10_000)).await;
    if r.code != 0 {
        if no_server(&r.stderr) {
            return Ok(HashMap::new());
        }
        let msg = js_trim(&r.stderr);
        return Err(if msg.is_empty() {
            "tmux could not list session activity".into()
        } else {
            msg.to_string()
        });
    }
    Ok(parse_activity(&r.stdout))
}

/// the sessions canopy's server holds; none when it is not running
pub async fn list_sessions(base: &[String]) -> Result<Vec<TmuxSession>, String> {
    let r = exec(&list_args(base), &opts_ms(10_000)).await;
    if r.code != 0 {
        if no_server(&r.stderr) {
            return Ok(vec![]);
        }
        let msg = js_trim(&r.stderr);
        return Err(if msg.is_empty() {
            "tmux could not list its sessions".into()
        } else {
            msg.to_string()
        });
    }
    Ok(parse_sessions(&r.stdout, now_ms()))
}

/// Whether canopy's tmux server is answering at all.
pub async fn server_up(base: &[String]) -> bool {
    exec(&list_args(base), &opts_ms(10_000)).await.code == 0
}

/// ends canopy's tmux server and every shell on it (tests)
pub async fn kill_server(base: &[String]) {
    let _ = exec(&with(base, &["kill-server"]), &opts_ms(10_000)).await;
}

/// The session for a shell, made when there is none by that name.
pub async fn new_session(
    base: &[String],
    meta: &TmuxMeta,
    size: TermSize,
    command: &[String],
) -> Result<(), String> {
    let r = exec(
        &new_session_args(base, meta, size, command),
        &opts_ms(15_000),
    )
    .await;
    if r.code != 0 && !is_duplicate(&r.stderr) {
        let msg = js_trim(&r.stderr);
        return Err(if msg.is_empty() {
            "tmux could not start the shell".into()
        } else {
            msg.to_string()
        });
    }
    Ok(())
}

pub async fn has_session(base: &[String], id: &str) -> bool {
    exec(&has_args(base, id), &opts_ms(10_000)).await.code == 0
}

/// ends a shell's session; the clients on it exit on their own
pub async fn kill_session(base: &[String], id: &str) {
    let _ = exec(&kill_args(base, id), &opts_ms(10_000)).await;
}

/// names a session's shell by hand (empty takes the name off); false when
/// tmux refused, as for a session that is gone
pub async fn set_label(base: &[String], id: &str, label: &str) -> bool {
    exec(&label_args(base, id, label), &opts_ms(10_000))
        .await
        .code
        == 0
}

/// Moves a session to `place`; false when tmux refused, as for a session
/// that is gone
pub async fn set_place(base: &[String], id: &str, place: &str) -> bool {
    exec(&place_args(base, id, place), &opts_ms(10_000))
        .await
        .code
        == 0
}

/// How much the session has scrolled off its screen; 0 for one that has not yet.
pub async fn history_size(base: &[String], id: &str) -> usize {
    let r = exec(&history_size_args(base, id), &opts_ms(10_000)).await;
    if r.code != 0 {
        return 0;
    }
    let n = js_number(js_trim(&r.stdout));
    if n.is_finite() && n > 0.0 {
        n as usize
    } else {
        0
    }
}

/// What a new client is sent before tmux draws for it (see `prime_text`).
pub async fn history(base: &[String], id: &str, rows: u16, lines: usize) -> String {
    if history_size(base, id).await == 0 {
        return String::new();
    }
    let r = exec(&capture_args(base, id, lines), &opts_ms(10_000)).await;
    if r.code == 0 {
        prime_text(&r.stdout, rows)
    } else {
        String::new()
    }
}

/// the pane's command and title, `None` when tmux will not say
pub async fn pane_info(base: &[String], id: &str) -> Option<PaneInfo> {
    let r = exec(&pane_args(base, id), &opts_ms(10_000)).await;
    (r.code == 0).then(|| parse_pane(&r.stdout))
}

/// the pane's screen for a peek, `None` when tmux will not say
pub async fn pane_screen(base: &[String], id: &str) -> Option<String> {
    let r = exec(&screen_args(base, id), &opts_ms(10_000)).await;
    (r.code == 0).then_some(r.stdout)
}

/// Captured pane text and whether the pane was on the alternate screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneText {
    pub text: String,
    pub fullscreen: bool,
}

/// the pane's text for a copy, `None` when tmux will not say
pub async fn pane_text(base: &[String], id: &str) -> Option<PaneText> {
    let pane = pane_info(base, id).await?;
    let r = exec(
        &text_args(base, id, pane.fullscreen, HISTORY_LINES),
        &opts_ms(10_000),
    )
    .await;
    (r.code == 0).then_some(PaneText {
        text: r.stdout,
        fullscreen: pane.fullscreen,
    })
}

/// the session's history and screen as they stand, for the record on disk;
/// `None` when tmux will not say, which is not the same as an empty screen
pub async fn snapshot(base: &[String], id: &str, lines: usize) -> Option<String> {
    let r = exec(&snapshot_args(base, id, lines), &opts_ms(10_000)).await;
    (r.code == 0).then_some(r.stdout)
}

/// types a line into a shell, as though the user had
pub async fn send_line(base: &[String], id: &str, line: &str) {
    let _ = exec(&send_line_args(base, id, line), &opts_ms(10_000)).await;
}

pub async fn send_keys(base: &[String], id: &str, keys: &[&str], literal: bool) {
    let _ = exec(&keys_args(base, id, keys, literal), &opts_ms(10_000)).await;
}

/* ---------- a person's words into a pane (core/steer.ts) ---------- */

/// the buffer one steer passes through: its own, so two steers never share
/// one, not even from two servers on one tmux (a redeploy's overlap)
pub fn say_buffer(id: &str, tag: &str) -> String {
    format!("canopy-say-{id}-{tag}")
}

/// the words into a named buffer, read from stdin (`-`). As argv, tmux took
/// a trailing `;` for its command separator, dropped the backslash of a
/// `\;`, and refused a command over 16 KB.
pub fn load_buffer_args(base: &[String], name: &str) -> Vec<String> {
    with(base, &["load-buffer", "-b", name, "-"])
}

/// a buffer a failed paste left behind
pub fn delete_buffer_args(base: &[String], name: &str) -> Vec<String> {
    with(base, &["delete-buffer", "-b", name])
}

/// the buffer into the pane as one paste, then gone (`-d`). `-p` brackets it
/// when the program asked for bracketed paste, as Claude Code and Codex do,
/// so a line break stays in their box instead of sending it early
pub fn paste_args(base: &[String], id: &str, name: &str) -> Vec<String> {
    with(
        base,
        &[
            "paste-buffer",
            "-p",
            "-d",
            "-b",
            name,
            "-t",
            &session_name(id),
        ],
    )
}

/// the pause between a paste and the Enter that sends it, so the program
/// has read the paste whole before the key comes
pub const SAY_GAP_MS: u64 = 150;

/// how much of the words' start is looked for in the input box: a narrow
/// pane wraps the rest onto the next line
const TYPED_START: usize = 12;

static TYPED_LINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\s│┃|]*[❯›>]\s+(\S.*)$").unwrap());

/// The screen as `choiceOnScreen` should read it once the words are typed:
/// the line that shows them in the input box reads as an empty box. With
/// text in it the box no longer anchors that check, so a sent prompt above
/// it that starts "1. ", or words of the person's own that do, would read
/// as a choice. A dialog drawn below the box, or in its place, still
/// counts. Claude Code and Codex show a long paste as `[Pasted text #1 +3
/// lines]` or `[Pasted Content 9000 chars]`. `screen` has no escapes.
pub fn typed_as_empty(screen: &str, words: &str) -> String {
    let first = words
        .split('\n')
        .find(|l| !js_trim(l).is_empty())
        .unwrap_or("");
    let squashed = js_squash_ws(first);
    let start = slice_units(js_trim(&squashed), 0, Some(TYPED_START));
    let mut lines: Vec<&str> = screen.split('\n').collect();
    let at = lines.iter().rposition(|l| {
        let Some(caps) = TYPED_LINE_RE.captures(l) else {
            return false;
        };
        let rest = js_squash_ws(&caps[1]);
        (!start.is_empty() && rest.starts_with(&start)) || rest.starts_with("[Pasted ")
    });
    let Some(idx) = at else {
        return screen.to_string();
    };
    lines[idx] = "❯";
    lines.join("\n")
}

/// Matches `choiceOnScreen` in `src/core/steer.ts` for `say_to`.
fn choice_on_screen(screen: &str) -> bool {
    const CHOICE_TAIL: usize = 25;
    static ESCAPES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)").unwrap()
    });
    static INPUT_PROMPT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^[\s│┃|]*[❯›>](?:\s+(?:Try ".*"|Ask Codex to do anything))?[\s│┃|]*$"#)
            .unwrap()
    });
    static OPTION_OR_CONFIRM: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[\s│┃|]*[❯›>]\s*\d+\.\s|\bEnter to confirm\b").unwrap());

    let clean = ESCAPES.replace_all(screen, "");
    let non_empty: Vec<&str> = clean
        .split('\n')
        .filter(|l| !js_trim(l).is_empty())
        .collect();
    let tail = if non_empty.len() > CHOICE_TAIL {
        &non_empty[non_empty.len() - CHOICE_TAIL..]
    } else {
        &non_empty[..]
    };
    let start = tail
        .iter()
        .rposition(|l| INPUT_PROMPT.is_match(l))
        .map_or(0, |i| i + 1);
    tail[start..].iter().any(|l| OPTION_OR_CONFIRM.is_match(l))
}

/// what a steer into a pane came to: sent; failed, because tmux would not
/// take it (the shell is gone); or held back by a choice on the screen
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SayResult {
    Sent,
    Failed,
    Choice,
}

/// per shell, a mutex so steers into one shell run one at a time
static SAY_LOCKS: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

async fn choice_now(base: &[String], id: &str, words: Option<&str>) -> bool {
    let r = exec(&text_args(base, id, true, HISTORY_LINES), &opts_ms(10_000)).await;
    if r.code != 0 {
        return false;
    }
    match words {
        None => choice_on_screen(&r.stdout),
        Some(w) => choice_on_screen(&typed_as_empty(&r.stdout, w)),
    }
}

async fn say_once(base: &[String], id: &str, text: &str) -> SayResult {
    if choice_now(base, id, None).await {
        return SayResult::Choice;
    }
    let name = say_buffer(id, &random_uuid());
    let load_opts = ExecOptions {
        input: Some(text.to_string()),
        timeout_ms: Some(10_000),
        ..ExecOptions::default()
    };
    if exec(&load_buffer_args(base, &name), &load_opts).await.code != 0 {
        return SayResult::Failed;
    }
    if exec(&paste_args(base, id, &name), &opts_ms(10_000))
        .await
        .code
        != 0
    {
        let _ = exec(&delete_buffer_args(base, &name), &opts_ms(10_000)).await;
        return SayResult::Failed;
    }
    tokio::time::sleep(Duration::from_millis(SAY_GAP_MS)).await;
    if choice_now(base, id, Some(text)).await {
        return SayResult::Choice;
    }
    if exec(&keys_args(base, id, &["Enter"], false), &opts_ms(10_000))
        .await
        .code
        == 0
    {
        SayResult::Sent
    } else {
        SayResult::Failed
    }
}

/// Types a person's words into a pane and sends them: one paste, then
/// Enter, as a person at the terminal would. Steers into one shell run one
/// at a time, and each looks for a choice on the screen before its paste and
/// again before its Enter.
pub async fn say_to(base: &[String], id: &str, text: &str) -> SayResult {
    let key = format!("{}\0{id}", base.join("\0"));
    let lock = {
        let mut map = SAY_LOCKS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        map.entry(key.clone())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    };
    let result = {
        let _guard = lock.lock().await;
        say_once(base, id, text).await
    };
    let mut map = SAY_LOCKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(entry) = map.get(&key)
        && Arc::strong_count(entry) == 2
    {
        // Only our local `lock` and the map hold references; safe to remove.
        map.remove(&key);
    }
    result
}

/// `say_to`, true only when the words were sent
pub async fn say_into(base: &[String], id: &str, text: &str) -> bool {
    say_to(base, id, text).await == SayResult::Sent
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn hyperlink_clients_need_tmux_3_4() {
        for version in ["tmux 3.4", "tmux 3.8", "tmux 4.0", "tmux 3.4a"] {
            assert!(supports_hyperlinks(version));
        }
        for version in ["tmux 3.3", "tmux 3.1", "unknown"] {
            assert!(!supports_hyperlinks(version));
        }
    }

    fn base() -> Vec<String> {
        tmux_argv(
            "/opt/homebrew/bin/tmux",
            "/cfg/tmux.sock",
            "/app/lib/tmux.conf",
        )
    }

    fn after(argv: &[String], n: usize) -> Vec<&str> {
        argv[n..].iter().map(String::as_str).collect()
    }

    fn meta(repo: &str, path: &str, place: &str) -> TmuxMeta {
        TmuxMeta {
            id: ID.into(),
            repo_id: repo.into(),
            path: path.into(),
            place: place.into(),
            ..TmuxMeta::default()
        }
    }

    fn size(cols: u16, rows: u16) -> TermSize {
        TermSize { cols, rows }
    }

    fn sh(words: &[&str]) -> Vec<String> {
        strings(words)
    }

    // session names
    #[test]
    fn a_shells_session_is_its_id_under_canopys_prefix_and_back() {
        assert_eq!(session_name(ID), format!("canopy-{ID}"));
        assert_eq!(session_id(&format!("canopy-{ID}")).as_deref(), Some(ID));
    }

    #[test]
    fn a_session_canopy_did_not_make_has_no_shell() {
        assert_eq!(session_id("main"), None);
        assert_eq!(session_id("canopy-t1"), None);
        assert_eq!(session_id(&format!("other-{ID}")), None);
    }

    // argv
    #[test]
    fn every_command_runs_on_canopys_socket_with_its_config() {
        let b = base();
        let name = format!("canopy-{ID}");
        assert_eq!(
            b,
            [
                "/opt/homebrew/bin/tmux",
                "-u",
                "-S",
                "/cfg/tmux.sock",
                "-f",
                "/app/lib/tmux.conf"
            ]
        );
        assert_eq!(
            after(&attach_args(&b, ID, true), 6),
            ["-T", "hyperlinks", "attach-session", "-t", &name]
        );
        assert_eq!(
            after(&attach_args(&b, ID, false), 6),
            ["attach-session", "-t", &name]
        );
        assert_eq!(after(&kill_args(&b, ID), 6), ["kill-session", "-t", &name]);
        assert_eq!(
            after(&list_args(&b), 6),
            ["list-sessions", "-F", LIST_FORMAT]
        );
        assert_eq!(after(&has_args(&b, ID), 6), ["has-session", "-t", &name]);
        let hs = history_size_args(&b, ID);
        assert_eq!(
            after(&hs, hs.len() - 4),
            ["-p", "-t", &name, "#{history_size}"]
        );
        assert_eq!(
            after(&capture_args(&b, ID, 500), 6),
            [
                "capture-pane",
                "-p",
                "-e",
                "-J",
                "-t",
                &name,
                "-S",
                "-500",
                "-E",
                "-1"
            ]
        );
        assert_eq!(
            after(&snapshot_args(&b, ID, 500), 6),
            [
                "capture-pane",
                "-p",
                "-e",
                "-J",
                "-t",
                &name,
                "-S",
                "-500",
                "-E",
                "-"
            ]
        );
    }

    #[test]
    fn a_local_shells_session_starts_in_its_folder_sized_with_the_repo_place_and_path_set() {
        let b = base();
        let name = format!("canopy-{ID}");
        let m = meta("web-apps/ripe", "/Users/me/dev/web-apps/ripe", "panel");
        let argv = new_session_args(&b, &m, size(132, 40), &sh(&["/bin/zsh", "-l", "-i"]));
        assert_eq!(argv[..6], b[..]);
        let rest = after(&argv, 6);
        assert_eq!(
            rest[..11],
            [
                "new-session",
                "-d",
                "-s",
                &name,
                "-c",
                "/Users/me/dev/web-apps/ripe",
                "-x",
                "132",
                "-y",
                "40",
                "'/bin/zsh' '-l' '-i'"
            ]
        );
        // the options ride the same call, each after a separator tmux reads
        assert_eq!(
            rest[11..],
            [
                ";",
                "set-option",
                "-t",
                &name,
                "@canopy_repo",
                "web-apps/ripe",
                ";",
                "set-option",
                "-t",
                &name,
                "@canopy_place",
                "panel",
                ";",
                "set-option",
                "-t",
                &name,
                "@canopy_path",
                "/Users/me/dev/web-apps/ripe",
                // tmux 3.8 takes the mouse unless told not to
                ";",
                "set-option",
                "-t",
                &name,
                "mouse",
                "off"
            ]
        );
    }

    #[test]
    fn a_handle_and_the_env_go_into_the_sessions_environment() {
        let mut m = meta("app", "/dev/app", "strip");
        m.handle = Some("app-0123".into());
        m.env = vec![
            ("CANOPY_TERM".into(), ID.into()),
            ("CANOPY_BACKEND".into(), "mini".into()),
        ];
        let argv = new_session_args(&base(), &m, size(80, 24), &sh(&["/bin/bash"]));
        let at = argv.iter().position(|w| w == "-e").unwrap();
        assert_eq!(
            argv[at..at + 6],
            [
                "-e".to_string(),
                "TAILCHAN_AS=app-0123".into(),
                "-e".into(),
                format!("CANOPY_TERM={ID}"),
                "-e".into(),
                "CANOPY_BACKEND=mini".into()
            ]
        );
        assert_eq!(argv[at + 6], "-x");
    }

    #[test]
    fn a_remote_shells_session_is_the_ssh_line_started_here() {
        let m = meta("wsl:app", "ssh://wsl/home/me/app", "strip");
        let argv = new_session_args(
            &base(),
            &m,
            size(80, 24),
            &sh(&[
                "ssh",
                "-t",
                "--",
                "wsl",
                "cd '/home/me/app' && exec \"$SHELL\" -l",
            ]),
        );
        assert!(!argv.iter().any(|w| w == "-c"));
        let y = argv.iter().position(|w| w == "-y").unwrap();
        assert_eq!(
            argv[y + 2],
            r#"'ssh' '-t' '--' 'wsl' 'cd '\''/home/me/app'\'' && exec "$SHELL" -l'"#
        );
    }

    // parseSessions
    #[test]
    fn reads_canopys_sessions_and_skips_the_rest() {
        let out = [
            format!("canopy-{ID}\tweb-apps/ripe\tpanel\t1790000000\t/Users/me/dev/web-apps/ripe\t"),
            "main\t\t\t1790000001\t\t".into(),
            format!("canopy-{}\t\tstrip\t1790000002\t/x\t", ID.replace('0', "f")),
            String::new(),
        ]
        .join("\n");
        assert_eq!(
            parse_sessions(&out, 0),
            [TmuxSession {
                id: ID.into(),
                repo_id: "web-apps/ripe".into(),
                path: "/Users/me/dev/web-apps/ripe".into(),
                place: "panel".into(),
                created_at: 1_790_000_000_000,
                handle: None,
                task: None,
                label: None,
            }]
        );
    }

    #[test]
    fn an_unknown_place_is_the_strip_a_bad_time_is_now() {
        let s = parse_sessions(&format!("canopy-{ID}\tapp\twindow\tsoon\t/app\t"), 42);
        assert_eq!(s[0].place, "strip");
        assert_eq!(s[0].created_at, 42);
    }

    #[test]
    fn nothing_from_nothing() {
        assert_eq!(parse_sessions("", 0), []);
    }

    #[test]
    fn a_handle_reads_back_when_the_session_has_one() {
        let s = parse_sessions(
            &format!("canopy-{ID}\tapp\tstrip\t1790000000\t/app\tapp-0123\t"),
            0,
        );
        assert_eq!(s[0].handle.as_deref(), Some("app-0123"));
    }

    // a shell's tailchan handle
    #[test]
    fn rides_the_sessions_environment_and_an_option() {
        let mut m = meta("app", "/app", "strip");
        m.handle = Some("app-0123".into());
        let rest = new_session_args(&[], &m, size(80, 24), &sh(&["/bin/bash"]));
        let name = format!("canopy-{ID}");
        assert_eq!(
            after(&rest, 0)[..8],
            [
                "new-session",
                "-d",
                "-s",
                &name,
                "-c",
                "/app",
                "-e",
                "TAILCHAN_AS=app-0123"
            ]
        );
        assert_eq!(
            after(&rest, rest.len() - 6),
            [";", "set-option", "-t", &name, "@canopy_handle", "app-0123"]
        );
    }

    #[test]
    fn none_no_e_and_no_option() {
        let rest = new_session_args(
            &[],
            &meta("app", "/app", "strip"),
            size(80, 24),
            &sh(&["/bin/bash"]),
        );
        assert!(!rest.iter().any(|w| w == "-e"));
        assert!(!rest.iter().any(|w| w == "@canopy_handle"));
    }

    // a shell's hand-given name
    #[test]
    fn set_at_the_start_read_back_from_the_list() {
        let mut m = meta("app", "/app", "strip");
        m.label = Some("loot".into());
        let rest = new_session_args(&[], &m, size(80, 24), &sh(&["/bin/bash"]));
        let name = format!("canopy-{ID}");
        assert_eq!(
            after(&rest, rest.len() - 6),
            [";", "set-option", "-t", &name, "@canopy_label", "loot"]
        );
        let s = parse_sessions(
            &format!("canopy-{ID}\tapp\tstrip\t1790000000\t/app\t\t\tWeapons and loot"),
            0,
        );
        assert_eq!(s[0].label.as_deref(), Some("Weapons and loot"));
        let s = parse_sessions(
            &format!("canopy-{ID}\tapp\tstrip\t1790000000\t/app\t\t\t"),
            0,
        );
        assert_eq!(s[0].label, None);
    }

    #[test]
    fn renamed_later_or_taken_off_with_an_empty_name() {
        let b = base();
        let name = format!("canopy-{ID}");
        assert_eq!(
            after(&label_args(&b, ID, "maps"), 6),
            ["set-option", "-t", &name, "@canopy_label", "maps"]
        );
        assert_eq!(
            after(&label_args(&b, ID, ""), 6),
            ["set-option", "-u", "-t", &name, "@canopy_label"]
        );
    }

    #[test]
    fn moved_to_the_strip_or_a_panel_later() {
        let name = format!("canopy-{ID}");
        assert_eq!(
            after(&place_args(&base(), ID, "panel"), 6),
            ["set-option", "-t", &name, "@canopy_place", "panel"]
        );
        let s = parse_sessions(
            &format!("canopy-{ID}\tapp\tpanel\t1790000000\t/app\t\t\t"),
            0,
        );
        assert_eq!(s[0].place, "panel");
    }

    // a pane's text for a copy
    #[test]
    fn the_pane_line_says_when_a_full_screen_program_is_up() {
        let pane = |c: &str, t: &str, f: bool, pid: Option<u32>| PaneInfo {
            command: c.into(),
            title: t.into(),
            fullscreen: f,
            pid,
        };
        assert_eq!(
            parse_pane("2.1.285\t✳ fixing\t1\n"),
            pane("2.1.285", "✳ fixing", true, None)
        );
        assert_eq!(parse_pane("zsh\thost\t0"), pane("zsh", "host", false, None));
        assert_eq!(parse_pane("zsh\thost"), pane("zsh", "host", false, None));
        assert_eq!(
            parse_pane("node\tapp\t0\t4242\n"),
            pane("node", "app", false, Some(4242))
        );
        assert_eq!(
            parse_pane("node\tapp\t0\tx"),
            pane("node", "app", false, None)
        );
    }

    #[test]
    fn a_plain_shell_copies_its_history_a_full_screen_one_its_screen_alone() {
        let b = base();
        let name = session_name(ID);
        assert_eq!(
            after(&text_args(&b, ID, false, 50), 6),
            [
                "capture-pane",
                "-p",
                "-J",
                "-t",
                &name,
                "-S",
                "-50",
                "-E",
                "-"
            ]
        );
        assert_eq!(
            after(&text_args(&b, ID, true, HISTORY_LINES), 6),
            ["capture-pane", "-p", "-J", "-t", &name]
        );
        assert_eq!(
            after(&screen_args(&b, ID), 6),
            ["capture-pane", "-p", "-e", "-t", &name]
        );
    }

    // what tmux said
    #[test]
    fn a_duplicate_session_means_the_shell_is_there_already() {
        assert!(is_duplicate("duplicate session: canopy-abc"));
        assert!(!is_duplicate("can't find session"));
    }

    #[test]
    fn no_server_is_not_an_error_for_a_list() {
        assert!(no_server("no server running on /cfg/tmux.sock"));
        assert!(no_server(
            "error connecting to /cfg/tmux.sock (No such file or directory)"
        ));
        assert!(!no_server("bad option"));
    }

    // primeText
    #[test]
    fn history_lines_become_terminal_lines_pushed_off_a_screen_of_the_clients_rows() {
        assert_eq!(prime_text("one\ntwo\n", 3), "one\r\ntwo\x1b[0m\r\n\r\n\r\n");
    }

    #[test]
    fn no_history_nothing_to_send() {
        assert_eq!(prime_text("", 24), "");
        assert_eq!(prime_text("\n", 24), "");
    }

    // tasks on tmux
    #[test]
    fn a_task_session_holds_a_placeholder_carries_its_tags_and_keeps_its_pane_when_it_dies() {
        let b = sh(&["tmux", "-S", "/s"]);
        let m = TaskMeta {
            id: ID.into(),
            repo_id: "app".into(),
            path: "/r/app".into(),
            task: "dev".into(),
            tree: None,
        };
        let name = format!("canopy-{ID}");
        assert_eq!(
            task_session_args(&b, &m, size(120, 32)),
            [
                "tmux",
                "-S",
                "/s",
                "new-session",
                "-d",
                "-s",
                &name,
                "-c",
                "/r/app",
                "-x",
                "120",
                "-y",
                "32",
                "'sleep' '2147483647'",
                ";",
                "set-option",
                "-t",
                &name,
                "@canopy_repo",
                "app",
                ";",
                "set-option",
                "-t",
                &name,
                "@canopy_place",
                "strip",
                ";",
                "set-option",
                "-t",
                &name,
                "@canopy_path",
                "/r/app",
                ";",
                "set-option",
                "-t",
                &name,
                "@canopy_task",
                "dev",
                ";",
                "set-option",
                "-t",
                &name,
                "mouse",
                "off",
                ";",
                "set-option",
                "-w",
                "-t",
                &name,
                "remain-on-exit",
                "on"
            ]
        );
    }

    #[test]
    fn pipe_respawn_and_interrupt() {
        let b = sh(&["tmux", "-S", "/s"]);
        let name = format!("canopy-{ID}");
        assert_eq!(
            pipe_args(&b, ID, "/c/it's.log"),
            [
                "tmux",
                "-S",
                "/s",
                "pipe-pane",
                "-t",
                &name,
                r"cat >> '/c/it'\''s.log'"
            ]
        );
        assert_eq!(
            respawn_args(
                &b,
                ID,
                &sh(&["sh", "-lc", "echo 'a b'"]),
                Some("/r/app"),
                &[]
            ),
            [
                "tmux",
                "-S",
                "/s",
                "respawn-pane",
                "-k",
                "-t",
                &name,
                "-c",
                "/r/app",
                r"'sh' '-lc' 'echo '\''a b'\'''"
            ]
        );
        assert_eq!(
            respawn_args(&b, ID, &sh(&["ssh", "h"]), None, &[]),
            [
                "tmux",
                "-S",
                "/s",
                "respawn-pane",
                "-k",
                "-t",
                &name,
                "'ssh' 'h'"
            ]
        );
        assert_eq!(
            interrupt_args(&b, ID),
            ["tmux", "-S", "/s", "send-keys", "-t", &name, "C-c"]
        );
    }

    #[test]
    fn the_pane_list_keeps_task_panes_only() {
        let name = format!("canopy-{ID}");
        let out = [
            format!("{name}\tdev\tapp\t/r/app\t1\t3\t100"),
            format!("{}\t\tapp\t/r/app\t0\t\t100", name.replace("0123", "ffff")),
            "other\tdev\tapp\t/r/app\t0\t\t100".into(),
        ]
        .join("\n");
        assert_eq!(
            parse_task_panes(&out, 0),
            [TaskPane {
                term_id: ID.into(),
                task: "dev".into(),
                repo_id: "app".into(),
                path: "/r/app".into(),
                dead: true,
                code: Some(3),
                created_at: 100_000,
                tree: None,
            }]
        );
    }

    #[test]
    fn a_task_command_here_cds_to_its_folder_first_elsewhere_over_ssh() {
        assert_eq!(
            task_command("/r/app", "bun run dev", None, None),
            TaskCommand {
                command: sh(&[
                    "sh",
                    "-c",
                    "cd -- '/r/app' && BROWSER=none exec sh -lc 'bun run dev'"
                ]),
                dir: Some("/r/app".into()),
            }
        );
        assert_eq!(
            task_command("/r/app", "x", Some("ui"), None),
            TaskCommand {
                command: sh(&[
                    "sh",
                    "-c",
                    "cd -- '/r/app/ui' && BROWSER=none exec sh -lc 'x'"
                ]),
                dir: Some("/r/app/ui".into()),
            }
        );
        assert_eq!(
            task_command("ssh://mini/r/app", "x", Some("ui"), None),
            TaskCommand {
                command: sh(&[
                    "ssh",
                    "-t",
                    "--",
                    "mini",
                    "cd '/r/app/ui' && BROWSER=none exec sh -lc 'x'"
                ]),
                dir: None,
            }
        );
    }

    #[test]
    fn a_setup_line_goes_ahead_of_the_command_checked_at_the_checkouts_root() {
        let setup = TaskSetup {
            line: "bun install".into(),
            if_any: None,
        };
        let tc = task_command(
            "ssh://mini/r/app",
            "bun run build",
            Some("ui"),
            Some(&setup),
        );
        assert_eq!(
            tc.command[4],
            format!(
                "cd '/r/app/ui' && BROWSER=none exec sh -lc {}",
                shell_quote(&format!("{}\nbun run build", setup_first("/r/app", &setup)))
            )
        );
        assert!(setup_first("/r/app", &setup).contains("[ ! -d '/r/app'/node_modules ]; then"));
        assert!(setup_first("/r/app", &bun_setup()).contains(
            "[ ! -d '/r/app'/node_modules ] && { [ -f '/r/app'/'bun.lock' ] || [ -f '/r/app'/'bun.lockb' ]; }; then"
        ));
    }

    #[test]
    fn a_fresh_checkout_runs_the_setup_line_once_and_a_setup_that_fails_ends_the_task() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_string_lossy().into_owned();
        std::fs::create_dir(dir.path().join("ui")).unwrap();
        std::fs::write(dir.path().join("package.json"), "{}").unwrap();
        let run = |cmd: &str, setup: &TaskSetup| -> (i32, String) {
            let tc = task_command(&root, cmd, Some("ui"), Some(setup));
            let o = std::process::Command::new(&tc.command[0])
                .args(&tc.command[1..])
                .output()
                .unwrap();
            (
                o.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&o.stdout).into_owned(),
            )
        };
        // a trailing comment in the setup line must not swallow the rest
        let setup = TaskSetup {
            line: "mkdir node_modules && echo installed # from gates.json".into(),
            if_any: None,
        };
        let (code, out) = run("echo built in $(basename \"$PWD\")", &setup);
        assert_eq!(code, 0);
        assert!(out.contains("canopy: no node_modules, so the setup line runs first"));
        assert!(out.contains("installed"));
        assert!(out.contains("built in ui"));

        let (_, again) = run("echo built again", &setup);
        assert!(!again.contains("installed"));
        assert!(again.contains("built again"));

        std::fs::remove_dir_all(dir.path().join("node_modules")).unwrap();
        let fail_setup = TaskSetup {
            line: "exit 7".into(),
            if_any: None,
        };
        let (code, out) = run("echo should not run", &fail_setup);
        assert_eq!(code, 7);
        assert!(!out.contains("should not run"));

        // a setup that needs a lockfile waits for one
        let locked = TaskSetup {
            line: "mkdir node_modules && echo installed".into(),
            if_any: Some(vec!["bun.lock".into(), "bun.lockb".into()]),
        };
        assert!(!run("echo plain", &locked).1.contains("installed"));
        std::fs::write(dir.path().join("bun.lockb"), "").unwrap();
        assert!(run("echo locked", &locked).1.contains("installed"));

        // no package.json: nothing to install, the setup line never runs
        std::fs::remove_dir_all(dir.path().join("node_modules")).unwrap();
        std::fs::remove_file(dir.path().join("package.json")).unwrap();
        assert!(!run("echo plain", &setup).1.contains("installed"));
    }

    #[test]
    fn the_session_list_reads_the_task_tag() {
        let name = session_name(ID);
        let line = format!("{name}\tapp\tstrip\t100\t/r/app\t\tdev");
        assert_eq!(parse_sessions(&line, 0)[0].task.as_deref(), Some("dev"));
        let line = format!("{name}\tapp\tstrip\t100\t/r/app\t\t");
        assert_eq!(parse_sessions(&line, 0)[0].task, None);
    }

    // the ranger's session
    #[test]
    fn a_placeholder_kept_on_exit_marked_as_the_rangers_and_never_as_a_shell_or_task() {
        let b = base();
        let name = session_name(ID);
        assert_eq!(
            after(
                &ranger_session_args(&b, ID, "/home/eric/dev", size(160, 45)),
                6
            ),
            [
                "new-session",
                "-d",
                "-s",
                &name,
                "-c",
                "/home/eric/dev",
                "-x",
                "160",
                "-y",
                "45",
                "'sleep' '2147483647'",
                ";",
                "set-option",
                "-t",
                &name,
                "@canopy_ranger",
                "1",
                ";",
                "set-option",
                "-t",
                &name,
                "@canopy_path",
                "/home/eric/dev",
                ";",
                "set-option",
                "-t",
                &name,
                "mouse",
                "off",
                ";",
                "set-option",
                "-w",
                "-t",
                &name,
                "remain-on-exit",
                "on"
            ]
        );
        // no repo option: the shell and task lists both pass over it
        assert_eq!(
            parse_sessions(&format!("{name}\t\tstrip\t100\t/home/eric/dev\t\t"), 0),
            []
        );
        assert_eq!(
            parse_task_panes(&format!("{name}\t\t\t/home/eric/dev\t0\t\t100"), 0),
            []
        );
    }

    #[test]
    fn the_respawn_carries_its_environment() {
        let b = base();
        let name = session_name(ID);
        assert_eq!(
            after(
                &respawn_args(
                    &b,
                    ID,
                    &sh(&["bash", "-lic", "x"]),
                    Some("/d"),
                    &[("TAILCHAN_AS".into(), "ranger".into())]
                ),
                6
            ),
            [
                "respawn-pane",
                "-k",
                "-t",
                &name,
                "-c",
                "/d",
                "-e",
                "TAILCHAN_AS=ranger",
                "'bash' '-lic' 'x'"
            ]
        );
    }

    #[test]
    fn its_list_keeps_the_rangers_sessions_with_their_exit_and_last_output() {
        let b = base();
        let name = session_name(ID);
        assert_eq!(
            after(&ranger_panes_args(&b), 6),
            ["list-sessions", "-F", RANGER_FORMAT]
        );
        let out = [
            format!("{name}\t1\t1\t0\t100\t160"),
            format!("{}\t\t0\t\t100\t160", name.replace("0123", "ffff")),
            "other\t1\t0\t\t100\t160".into(),
            format!("{name}\t1\t0\t\t100\t"),
        ]
        .join("\n");
        assert_eq!(
            parse_ranger_panes(&out, 0),
            [
                RangerPane {
                    term_id: ID.into(),
                    dead: true,
                    code: Some(0),
                    created_at: 100_000,
                    activity_at: Some(160_000),
                },
                RangerPane {
                    term_id: ID.into(),
                    dead: false,
                    code: None,
                    created_at: 100_000,
                    activity_at: None,
                },
            ]
        );
    }

    #[test]
    fn keys_args_named_keys_as_they_are_literal_text_after_l() {
        let b = sh(&["tmux", "-S", "/s"]);
        let name = session_name("ab");
        assert_eq!(
            keys_args(&b, "ab", &["Escape"], false),
            ["tmux", "-S", "/s", "send-keys", "-t", &name, "Escape"]
        );
        assert_eq!(
            keys_args(&b, "ab", &["/exit"], true),
            ["tmux", "-S", "/s", "send-keys", "-t", &name, "-l", "/exit"]
        );
    }

    #[test]
    fn a_line_typed_into_a_shell_ends_with_cj() {
        let b = sh(&["tmux", "-S", "/s"]);
        let name = session_name("ab");
        assert_eq!(
            send_line_args(&b, "ab", "codex --no-daemon"),
            [
                "tmux",
                "-S",
                "/s",
                "send-keys",
                "-t",
                &name,
                "codex --no-daemon",
                "C-j"
            ]
        );
        assert_eq!(LINE_END, "\n");
    }

    #[test]
    fn parse_activity_reads_seconds_into_ms_and_skips_junk() {
        let got = parse_activity("abc\t1729598400\nbad\tx\n");
        assert_eq!(got.len(), 1);
        assert_eq!(got.get("abc"), Some(&1_729_598_400_000));
    }

    #[test]
    fn a_task_in_a_worktree_carries_the_folder_and_reads_it_back() {
        let b = sh(&["tmux"]);
        let m = TaskMeta {
            id: ID.into(),
            repo_id: "app".into(),
            path: "/repo".into(),
            task: "dev".into(),
            tree: Some("/w/t1".into()),
        };
        let args = task_session_args(&b, &m, size(80, 24));
        assert!(args.join(" ").contains("@canopy_worktree /w/t1"));
        let plain = TaskMeta { tree: None, ..m };
        assert!(
            !task_session_args(&b, &plain, size(80, 24))
                .join(" ")
                .contains("@canopy_worktree")
        );
        let panes = parse_task_panes(&format!("canopy-{ID}\tdev\tapp\t/repo\t0\t\t100\t/w/t1"), 0);
        assert_eq!(panes[0].tree.as_deref(), Some("/w/t1"));
        let panes = parse_task_panes(&format!("canopy-{ID}\tdev\tapp\t/repo\t0\t\t100\t"), 0);
        assert_eq!(panes[0].tree, None);
    }

    // steer buffers and typedAsEmpty (from steer.test.ts)
    #[test]
    fn steer_buffer_load_and_paste_args() {
        let b = sh(&["tmux", "-S", "/s"]);
        assert_eq!(say_buffer(ID, "t1"), format!("canopy-say-{ID}-t1"));
        assert_eq!(
            load_buffer_args(&b, "b"),
            ["tmux", "-S", "/s", "load-buffer", "-b", "b", "-"]
        );
        assert_eq!(
            paste_args(&b, ID, "b"),
            [
                "tmux",
                "-S",
                "/s",
                "paste-buffer",
                "-p",
                "-d",
                "-b",
                "b",
                "-t",
                &session_name(ID)
            ]
        );
    }

    #[test]
    fn once_the_words_are_typed_the_box_line_reads_as_an_empty_box() {
        let sent = ["❯ 1. read the config", "", "⏺ Done."];
        let box_screen = |l: &str| {
            [
                sent[0],
                sent[1],
                sent[2],
                "────",
                l,
                "────",
                "  ? for shortcuts",
            ]
            .join("\n")
        };
        assert!(choice_on_screen(&box_screen("❯ 1. run the tests")));
        assert!(!choice_on_screen(&typed_as_empty(
            &box_screen("❯ 1. run the tests"),
            "1. run the tests\n2. push"
        )));
        assert!(!choice_on_screen(&typed_as_empty(
            &box_screen("❯ [Pasted text #1 +40 lines]"),
            "1. a long one"
        )));
        assert!(!choice_on_screen(&typed_as_empty(
            "› [Pasted Content 9000 chars]\n  gpt-6.1 · ~/dev",
            "1. x"
        )));
        let dialog = [
            sent[0],
            sent[1],
            sent[2],
            " Do you want to proceed?",
            " ❯ 1. Yes",
            "   2. No",
        ]
        .join("\n");
        assert!(choice_on_screen(&typed_as_empty(&dialog, "go on")));
        assert_eq!(typed_as_empty(&dialog, "something else"), dialog);
    }

    #[tokio::test]
    async fn real_tmux_say_to_and_say_into() {
        let Some(tmux_bin) = which("tmux") else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("s").to_string_lossy().into_owned();
        let real = vec![tmux_bin, "-S".into(), sock, "-f".into(), "/dev/null".into()];

        // 1. A shell that is gone says so
        assert!(!say_into(&real, ID, "hello").await);

        // 2. A real pane gets the words and the Enter that sends them, quotes and all
        let words = r#"it's "quoted" $HOME \; -flag;"#;
        let start = exec(
            &[
                real[0].as_str(),
                "-S",
                &real[2],
                "-f",
                "/dev/null",
                "new-session",
                "-d",
                "-s",
                &session_name(ID),
                "-x",
                "120",
                "-y",
                "20",
                "cat",
            ],
            &opts_ms(10_000),
        )
        .await;
        assert_eq!(start.code, 0, "stderr: {}", start.stderr);
        let ok = say_into(&real, ID, words).await;
        let mut count = 0usize;
        for _ in 0..50 {
            let cap = exec(
                &[
                    real[0].as_str(),
                    "-S",
                    &real[2],
                    "-f",
                    "/dev/null",
                    "capture-pane",
                    "-p",
                    "-t",
                    &session_name(ID),
                ],
                &opts_ms(10_000),
            )
            .await;
            count = cap.stdout.split('\n').filter(|l| *l == words).count();
            if count >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        let bufs = exec(
            &[
                real[0].as_str(),
                "-S",
                &real[2],
                "-f",
                "/dev/null",
                "list-buffers",
                "-F",
                "#{buffer_name}",
            ],
            &opts_ms(10_000),
        )
        .await;
        kill_server(&real).await;
        assert!(ok);
        assert_eq!(count, 2);
        assert!(!bufs.stdout.contains("canopy-say-"));
    }

    #[tokio::test]
    async fn real_tmux_two_steers_and_choice_holdback() {
        let Some(tmux_bin) = which("tmux") else {
            return;
        };
        // Two steers at once into one shell go one after the other, each whole
        {
            let dir = tempfile::tempdir().unwrap();
            let sock = dir.path().join("s").to_string_lossy().into_owned();
            let out_path = dir.path().join("out").to_string_lossy().into_owned();
            let real = vec![
                tmux_bin.clone(),
                "-S".into(),
                sock,
                "-f".into(),
                "/dev/null".into(),
            ];
            let prog = format!("stty raw -echo; printf ready; exec cat > '{out_path}'");
            let start = exec(
                &[
                    real[0].as_str(),
                    "-S",
                    &real[2],
                    "-f",
                    "/dev/null",
                    "new-session",
                    "-d",
                    "-s",
                    &session_name(ID),
                    "-x",
                    "120",
                    "-y",
                    "20",
                    "sh",
                    "-c",
                    &prog,
                ],
                &opts_ms(10_000),
            )
            .await;
            assert_eq!(start.code, 0);
            for _ in 0..75 {
                let s = exec(&text_args(&real, ID, true, HISTORY_LINES), &opts_ms(10_000))
                    .await
                    .stdout;
                if s.contains("ready") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            let (a, b) = tokio::join!(
                say_into(&real, ID, "first words"),
                say_into(&real, ID, "second words")
            );
            let mut got = String::new();
            for _ in 0..75 {
                got = std::fs::read_to_string(&out_path).unwrap_or_default();
                if got.split('\r').count() > 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            kill_server(&real).await;
            assert!(a && b);
            assert_eq!(got, "first words\rsecond words\r");
        }

        // Words that start like an option, typed after a prompt, still go
        {
            let dir = tempfile::tempdir().unwrap();
            let sock = dir.path().join("s").to_string_lossy().into_owned();
            let real = vec![tmux_bin, "-S".into(), sock, "-f".into(), "/dev/null".into()];
            let words = "1. run the tests";
            let start = exec(
                &[
                    real[0].as_str(),
                    "-S",
                    &real[2],
                    "-f",
                    "/dev/null",
                    "new-session",
                    "-d",
                    "-s",
                    &session_name(ID),
                    "-x",
                    "120",
                    "-y",
                    "20",
                    "sh",
                    "-c",
                    "printf '> '; exec cat",
                ],
                &opts_ms(10_000),
            )
            .await;
            assert_eq!(start.code, 0);
            for _ in 0..75 {
                let s = exec(&text_args(&real, ID, true, HISTORY_LINES), &opts_ms(10_000))
                    .await
                    .stdout;
                if s.starts_with('>') {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            let res = say_to(&real, ID, words).await;
            let mut screen = String::new();
            for _ in 0..75 {
                screen = exec(&text_args(&real, ID, true, HISTORY_LINES), &opts_ms(10_000))
                    .await
                    .stdout;
                if screen.contains(&format!("\n{words}")) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            kill_server(&real).await;
            assert_eq!(res, SayResult::Sent);
            let lines: Vec<&str> = screen.split('\n').take(2).collect();
            assert_eq!(lines, [format!("> {words}").as_str(), words]);
        }
    }

    #[tokio::test]
    async fn real_tmux_over_16kb_and_choice_mid_paste() {
        let Some(tmux_bin) = which("tmux") else {
            return;
        };
        // 1. Words over tmux's 16 KB command limit go whole
        {
            let dir = tempfile::tempdir().unwrap();
            let sock = dir.path().join("s").to_string_lossy().into_owned();
            let out_path = dir.path().join("out").to_string_lossy().into_owned();
            let real = vec![
                tmux_bin.clone(),
                "-S".into(),
                sock,
                "-f".into(),
                "/dev/null".into(),
            ];
            let prog = format!("stty raw -echo; printf ready; exec cat > '{out_path}'");
            let start = exec(
                &[
                    real[0].as_str(),
                    "-S",
                    &real[2],
                    "-f",
                    "/dev/null",
                    "new-session",
                    "-d",
                    "-s",
                    &session_name(ID),
                    "-x",
                    "120",
                    "-y",
                    "20",
                    "sh",
                    "-c",
                    &prog,
                ],
                &opts_ms(10_000),
            )
            .await;
            assert_eq!(start.code, 0);
            for _ in 0..75 {
                let s = exec(&text_args(&real, ID, true, HISTORY_LINES), &opts_ms(10_000))
                    .await
                    .stdout;
                if s.contains("ready") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            let words = "界".repeat(6_000);
            let ok = say_into(&real, ID, &words).await;
            let mut got = String::new();
            for _ in 0..75 {
                got = std::fs::read_to_string(&out_path).unwrap_or_default();
                if got.ends_with('\r') {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            kill_server(&real).await;
            assert!(ok);
            assert_eq!(got, format!("{words}\r"));
        }

        // 2. A choice that comes up while the words go in gets no Enter
        {
            let dir = tempfile::tempdir().unwrap();
            let sock = dir.path().join("s").to_string_lossy().into_owned();
            let out_path = dir.path().join("out").to_string_lossy().into_owned();
            let real = vec![tmux_bin, "-S".into(), sock, "-f".into(), "/dev/null".into()];
            let prog = format!(
                "stty raw -echo; printf ready; dd bs=1 count=1 >/dev/null 2>&1; printf '\\r\\n Do you want to proceed?\\r\\n > 1. Yes\\r\\n   2. No\\r\\n'; exec cat > '{out_path}'"
            );
            let start = exec(
                &[
                    real[0].as_str(),
                    "-S",
                    &real[2],
                    "-f",
                    "/dev/null",
                    "new-session",
                    "-d",
                    "-s",
                    &session_name(ID),
                    "-x",
                    "120",
                    "-y",
                    "20",
                    "sh",
                    "-c",
                    &prog,
                ],
                &opts_ms(10_000),
            )
            .await;
            assert_eq!(start.code, 0);
            for _ in 0..75 {
                let s = exec(&text_args(&real, ID, true, HISTORY_LINES), &opts_ms(10_000))
                    .await
                    .stdout;
                if s.contains("ready") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            let res = say_to(&real, ID, "go on").await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            let mut got = String::new();
            for _ in 0..75 {
                got = std::fs::read_to_string(&out_path).unwrap_or_default();
                if got == "o on" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            kill_server(&real).await;
            assert_eq!(res, SayResult::Choice);
            assert_eq!(got, "o on");
        }
    }
}
