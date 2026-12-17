//! The desktop openers (`src/core/openers.ts`): a repo, a file or a
//! workspace of repos opened in kitty, Terminal, VS Code, Finder (xdg-open
//! on Linux), the agent in a terminal, or herdr (`herdr.rs`), here or over
//! ssh for a repo on another host. The argv builders are pure and tested;
//! `open_in`, `open_file` and `open_group` run them through a `Desk`
//! (`desk.rs`), so a test hands in a recording fake and nothing opens on a
//! real desktop.
//!
//! Ported: everything the helper's `runIntent` reaches. An `AgentLaunch`
//! is the settings Value with an optional `dirs` list (and a resolved
//! `providerFile`), as the TypeScript spreads it. Where the TypeScript
//! defaults a builder's shell, kitty instance or provider folder from the
//! process (`userShell()`, `kittyInstanceArgs()`, `providersDir()`), the
//! Rust builder takes it as a parameter and the async openers read it off
//! the desk. `Promise.all` over a group's members runs them one after
//! another here; every member still runs, and the first error in the
//! list's order is the answer.
//!
//! The server adds a cached login-shell probe to the binaries visible here.

use crate::desk::Desk;
use crate::harness::{agent_argv, with_provider_file};
use crate::host::{parse_locator, shell_line, shell_quote};
use crate::pathx::join;
use serde_json::{Value, json};

/// where a harness's installer puts its binary, under HOME
const HARNESS_DIRS: [&str; 3] = [".local/bin", ".bun/bin", ".npm-global/bin"];
const SYSTEM_DIRS: [&str; 2] = ["/opt/homebrew/bin", "/usr/local/bin"];

/// Where a harness's binary is: on PATH, or where its installers put it.
pub fn find_binary(binary: &str) -> Option<String> {
    if let Some(p) = crate::exec::which(binary) {
        return Some(p);
    }
    let home = std::env::var("HOME").unwrap_or_default();
    HARNESS_DIRS
        .iter()
        .map(|d| join(&join(&home, d), binary))
        .chain(SYSTEM_DIRS.iter().map(|d| join(d, binary)))
        .find(|full| std::path::Path::new(full).exists())
}

pub fn has_binary(binary: &str) -> bool {
    find_binary(binary).is_some()
}

/// Agent harnesses visible to an ordinary local scan.
pub fn available_harnesses() -> Vec<&'static str> {
    crate::harness::present_harnesses(has_binary)
}

/// `hostOpeners`: a desktop to open apps on, on a Mac not told otherwise.
pub fn host_openers() -> bool {
    std::env::var("CANOPY_NO_DESKTOP").ok().as_deref() != Some("1") && cfg!(target_os = "macos")
}

/// What the tree says this backend can do (`backendCaps`).
pub fn backend_caps(harnesses: &[&str]) -> Value {
    let ssh = std::env::var("CANOPY_SSH_HOST")
        .ok()
        .filter(|s| !s.is_empty());
    json!({ "openers": host_openers(), "sshHost": ssh, "harnesses": harnesses, "labels": true, "attach": true })
}

/// how long one opener's command may take
const OPEN_TIMEOUT: u64 = 15_000;

fn sv(xs: &[&str]) -> Vec<String> {
    xs.iter().map(|s| s.to_string()).collect()
}

/// The folders an `AgentLaunch` carries beside its cwd.
fn launch_dirs(agent: &Value) -> Vec<String> {
    agent
        .get("dirs")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

/// `{ ...agent, dirs }`: the settings as one launch with these folders.
fn with_dirs(agent: &Value, dirs: &[String]) -> Value {
    let mut a = agent.clone();
    if let Some(o) = a.as_object_mut() {
        o.insert("dirs".into(), json!(dirs));
    }
    a
}

/// `agentLine()`: the settings' harness with their flags as one shell
/// line, the first message after them when there is one. `env` is what
/// the agent's own commands are to see; `providers` is this machine's
/// folder of Claude provider files, None for a line another host runs.
pub fn agent_line(
    agent: &Value,
    prompt: Option<&str>,
    env: &[(String, String)],
    providers: Option<&str>,
) -> String {
    let file = with_provider_file(agent, providers).or_else(|| {
        agent
            .get("providerFile")
            .and_then(Value::as_str)
            .map(String::from)
    });
    let mut words = agent_argv(agent, &launch_dirs(agent), file.as_deref(), env);
    if let Some(p) = prompt.filter(|p| !p.is_empty()) {
        words.push(p.to_string());
    }
    shell_line(&words)
}

/// `this machine's <configDir>/providers`, read off the desk.
fn providers_of(d: &dyn Desk) -> String {
    join(&d.config_dir(), "providers")
}

/* ---------- repos on another host: an ssh session in place of a cd ---------- */

/// What a terminal runs at a remote repo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Session {
    /// the login shell
    Shell,
    /// the agent there
    Agent,
}

/// `sshSessionArgs()`: what a terminal runs to land at a remote repo: the
/// agent there, or the login shell. `-t` gets a tty so either is
/// interactive. The agent line carries no provider file: the other host
/// has none of this machine's.
pub fn ssh_session_args(host: &str, path: &str, what: Session, agent: &Value) -> Vec<String> {
    let cmd = match what {
        Session::Agent => agent_line(agent, None, &[], None),
        Session::Shell => "exec \"$SHELL\" -l".to_string(),
    };
    vec![
        "ssh".into(),
        "-t".into(),
        "--".into(),
        host.into(),
        format!("cd {} && {cmd}", shell_quote(path)),
    ]
}

/// `remoteFolderUri()`: VS Code's Remote-SSH folder form.
pub fn remote_folder_uri(host: &str, path: &str) -> String {
    format!("vscode-remote://ssh-remote+{host}{path}")
}

/// `fileOpenArgs()`: VS Code at one file and line, `-g path:line` here and
/// behind `--remote` for a repo on another host.
pub fn file_open_args(
    host: Option<&str>,
    repo_path: &str,
    file: &str,
    line: i64,
    column: Option<i64>,
) -> Vec<String> {
    let repo = repo_path.strip_suffix('/').unwrap_or(repo_path);
    let target = match column {
        Some(c) => format!("{repo}/{file}:{line}:{c}"),
        None => format!("{repo}/{file}:{line}"),
    };
    match host {
        None => vec!["code".into(), "-g".into(), target],
        Some(h) => vec![
            "code".into(),
            "--remote".into(),
            format!("ssh-remote+{h}"),
            "-g".into(),
            target,
        ],
    }
}

/// `openFile()`: a file of a repo at a line in VS Code, wherever the repo
/// lives.
pub async fn open_file(
    d: &dyn Desk,
    repo_path: &str,
    file: &str,
    line: i64,
    column: Option<i64>,
) -> Result<(), String> {
    if d.which("code").is_none() {
        return Err("the code CLI is not on PATH; opening a file needs it".into());
    }
    let loc = parse_locator(repo_path);
    let r = d
        .exec(
            file_open_args(loc.host.as_deref(), &loc.path, file, line, column),
            OPEN_TIMEOUT,
        )
        .await;
    if r.code != 0 {
        return Err(or(r.stderr.trim(), "failed to open the file"));
    }
    Ok(())
}

/// `x.trim() || fallback`.
fn or(text: &str, fallback: &str) -> String {
    if text.is_empty() {
        fallback.to_string()
    } else {
        text.to_string()
    }
}

/* ---------- kitty tabs: remote control over a socket ---------- */

/// `kittySocketPrefix()`: where a kitty canopy starts listens; kitty adds
/// its pid to the name, so lookups go by prefix.
pub fn kitty_socket_prefix(config_dir: &str) -> String {
    join(config_dir, "kitty.sock")
}

/// `kittyInstanceArgs()`: one kitty instance of canopy's own that listens
/// socket-only on `prefix`, so a later tab can reach it.
pub fn kitty_instance_args(prefix: &str) -> Vec<String> {
    vec![
        "--single-instance".into(),
        "--instance-group".into(),
        "canopy".into(),
        "--listen-on".into(),
        format!("unix:{prefix}"),
        "-o".into(),
        "allow_remote_control=socket-only".into(),
    ]
}

fn instance_of(d: &dyn Desk) -> Vec<String> {
    kitty_instance_args(&kitty_socket_prefix(&d.config_dir()))
}

/// `kittenBin()`: the kitten on PATH, else inside the app bundle.
fn kitten_bin(d: &dyn Desk) -> String {
    d.which("kitten")
        .unwrap_or_else(|| "/Applications/kitty.app/Contents/MacOS/kitten".into())
}

/// `kittySocketCandidates()`: the sockets a running kitty may answer on,
/// canopy's own in the config dir and `/tmp/kitty*`, in the order the
/// folder lists them.
fn kitty_socket_candidates(config_dir: &str) -> Vec<String> {
    use std::os::unix::fs::FileTypeExt as _;
    let mut found = Vec::new();
    for (dir, prefix) in [(config_dir, "kitty.sock"), ("/tmp", "kitty")] {
        let Ok(names) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in names.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with(prefix) {
                continue;
            }
            let p = join(dir, &name);
            if std::fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_socket()) {
                found.push(p);
            }
        }
    }
    found
}

/// `kittySocket()`: the first socket a kitty answers on, or None.
async fn kitty_socket(d: &dyn Desk) -> Option<String> {
    let kitten = kitten_bin(d);
    for sock in kitty_socket_candidates(&d.config_dir()) {
        let r = d
            .exec(
                vec![
                    kitten.clone(),
                    "@".into(),
                    "--to".into(),
                    format!("unix:{sock}"),
                    "ls".into(),
                ],
                3_000,
            )
            .await;
        if r.code == 0 {
            return Some(sock);
        }
    }
    None
}

/// `kittyTabArgs()`: `kitten @ launch` for a tab in the front kitty
/// window, at `dir` running the shell or running `cmd`, held open after
/// when asked.
pub fn kitty_tab_args(
    kitten: &str,
    sock: &str,
    dir: Option<&str>,
    cmd: &[String],
    hold: bool,
) -> Vec<String> {
    let mut out = vec![
        kitten.to_string(),
        "@".into(),
        "--to".into(),
        format!("unix:{sock}"),
        "launch".into(),
        "--type=tab".into(),
    ];
    if let Some(dir) = dir {
        out.push(format!("--cwd={dir}"));
    }
    if hold {
        out.push("--hold".into());
    }
    out.extend(cmd.iter().cloned());
    out
}

async fn kitty_tab(
    d: &dyn Desk,
    sock: &str,
    dir: Option<&str>,
    cmd: &[String],
    hold: bool,
) -> Result<(), String> {
    let r = d
        .exec(
            kitty_tab_args(&kitten_bin(d), sock, dir, cmd, hold),
            OPEN_TIMEOUT,
        )
        .await;
    if r.code != 0 {
        return Err(or(r.stderr.trim(), "kitty refused the tab"));
    }
    // launch adds the tab; this brings the window forward
    d.exec(sv(&["open", "-a", "kitty.app"]), 5_000).await;
    Ok(())
}

/// The openers that are a plain app, everything but the two that start an
/// agent; anything else is not an opener canopy knows.
fn app_word(app: &str) -> Result<&str, String> {
    match app {
        "kitty" | "terminal" | "code" | "finder" => Ok(app),
        _ => Err(format!("unknown opener: {app}")),
    }
}

/// `remoteCommandFor()`: a Mac's opener at a repo on another host.
fn remote_command_for(
    d: &dyn Desk,
    app: &str,
    host: &str,
    path: &str,
    tab: bool,
) -> Result<Vec<String>, String> {
    let shell = || ssh_session_args(host, path, Session::Shell, &crate::agent::default_agent());
    match app_word(app)? {
        "kitty" => {
            let mut out = sv(&["open", "-na", "kitty.app", "--args"]);
            out.extend(instance_of(d));
            out.extend(shell());
            Ok(out)
        }
        "terminal" => Ok(terminal_line_args(
            &shell()
                .iter()
                .map(|w| shell_quote(w))
                .collect::<Vec<_>>()
                .join(" "),
            tab,
        )),
        "code" => {
            if d.which("code").is_none() {
                return Err("the code CLI is not on PATH; a remote folder needs it".into());
            }
            Ok(vec![
                "code".into(),
                "--folder-uri".into(),
                remote_folder_uri(host, path),
            ])
        }
        _ => Err("Finder cannot show a folder on another host".into()),
    }
}

/// `commandFor()`: a Mac's opener at a repo here.
fn command_for(d: &dyn Desk, app: &str, path: &str, tab: bool) -> Result<Vec<String>, String> {
    Ok(match app_word(app)? {
        "kitty" => {
            let mut out = sv(&["open", "-na", "kitty.app", "--args"]);
            out.extend(instance_of(d));
            out.extend(["--directory".to_string(), path.to_string()]);
            out
        }
        "terminal" if tab => terminal_line_args(&format!("cd {}", shell_quote(path)), true),
        "terminal" => vec!["open".into(), "-a".into(), "Terminal".into(), path.into()],
        "code" if d.which("code").is_some() => vec!["code".into(), path.into()],
        "code" => vec![
            "open".into(),
            "-a".into(),
            "Visual Studio Code".into(),
            path.into(),
        ],
        _ => vec!["open".into(), path.into()],
    })
}

/* ---------- the same openers on a Linux desktop (a helper there) ---------- */

/// `linuxCommandFor()`: kitty detached at the folder (the instance flags as
/// on a Mac), code and xdg-open on the path; Terminal.app is refused.
pub fn linux_command_for(
    app: &str,
    path: &str,
    instance: &[String],
) -> Result<Vec<String>, String> {
    match app_word(app)? {
        "kitty" => {
            let mut out = sv(&["kitty", "--detach"]);
            out.extend(instance.iter().cloned());
            out.extend(["--directory".to_string(), path.to_string()]);
            Ok(out)
        }
        "code" => Ok(vec!["code".into(), path.into()]),
        "finder" => Ok(vec!["xdg-open".into(), path.into()]),
        _ => Err("Terminal.app is a Mac app; use kitty on Linux".into()),
    }
}

/// `linuxRemoteCommandFor()`: kitty running the ssh session, code the
/// remote uri; xdg-open and Terminal.app are refused.
pub fn linux_remote_command_for(
    app: &str,
    host: &str,
    path: &str,
    instance: &[String],
) -> Result<Vec<String>, String> {
    match app_word(app)? {
        "kitty" => {
            let mut out = sv(&["kitty", "--detach"]);
            out.extend(instance.iter().cloned());
            out.extend(ssh_session_args(
                host,
                path,
                Session::Shell,
                &crate::agent::default_agent(),
            ));
            Ok(out)
        }
        "code" => Ok(vec![
            "code".into(),
            "--folder-uri".into(),
            remote_folder_uri(host, path),
        ]),
        "finder" => Err("xdg-open cannot show a folder on another host".into()),
        _ => Err("Terminal.app is a Mac app; use kitty on Linux".into()),
    }
}

/// `linuxAgentArgs()`: a held kitty window running the agent, here or over
/// ssh, on Linux.
pub fn linux_agent_args(
    path: &str,
    agent: &Value,
    shell: &str,
    instance: &[String],
    providers: Option<&str>,
) -> Vec<String> {
    let loc = parse_locator(path);
    let mut out = sv(&["kitty", "--detach"]);
    out.extend(instance.iter().cloned());
    out.push("--hold".into());
    match loc.host {
        None => {
            out.extend(["--directory".to_string(), loc.path.clone()]);
            out.extend(agent_shell_command(shell, agent, providers));
        }
        Some(h) => out.extend(ssh_session_args(&h, &loc.path, Session::Agent, agent)),
    }
    out
}

/* ---------- the agent: the repo's harness, interactive, in a terminal ---------- */

/// `userShell()`: the login shell the process was started with, or the
/// platform's default without one: zsh on a Mac, bash elsewhere.
pub fn user_shell(d: &dyn Desk) -> String {
    match d.env("SHELL").filter(|s| !s.is_empty()) {
        Some(s) => s,
        None if d.platform() == "darwin" => "/bin/zsh".into(),
        None => "/bin/bash".into(),
    }
}

/// `agentShellCommand()`: the agent through the login, interactive shell,
/// so the rc files apply.
pub fn agent_shell_command(shell: &str, agent: &Value, providers: Option<&str>) -> Vec<String> {
    vec![
        shell.into(),
        "-l".into(),
        "-i".into(),
        "-c".into(),
        agent_line(agent, None, &[], providers),
    ]
}

/// `kittyAgentArgs()`: a new kitty OS window at the repo running the
/// agent, held open at a shell prompt once the session ends.
pub fn kitty_agent_args(
    path: &str,
    shell: &str,
    agent: &Value,
    instance: &[String],
    providers: Option<&str>,
) -> Vec<String> {
    let mut out = sv(&["open", "-na", "kitty.app", "--args"]);
    out.extend(instance.iter().cloned());
    out.extend([
        "--hold".to_string(),
        "--directory".to_string(),
        path.to_string(),
    ]);
    out.extend(agent_shell_command(shell, agent, providers));
    out
}

/// `appleScriptString()`.
fn apple_script_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        if c == '\\' || c == '"' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// `terminalLineArgs()`: Terminal.app running `line` in a new window, or as
/// a tab through cmd-t in the front window, falling back to a new window
/// when none is open.
pub fn terminal_line_args(line: &str, tab: bool) -> Vec<String> {
    let script = apple_script_string(line);
    let lines: Vec<String> = if tab {
        vec![
            "tell application \"Terminal\"".into(),
            "activate".into(),
            "if (count of windows) is 0 then".into(),
            format!("do script {script}"),
            "else".into(),
            "tell application \"System Events\" to keystroke \"t\" using command down".into(),
            "delay 0.4".into(),
            format!("do script {script} in front window"),
            "end if".into(),
            "end tell".into(),
        ]
    } else {
        vec![
            "tell application \"Terminal\"".into(),
            format!("do script {script}"),
            "activate".into(),
            "end tell".into(),
        ]
    };
    let mut out = vec!["osascript".to_string()];
    for l in lines {
        out.push("-e".into());
        out.push(l);
    }
    out
}

/// `terminalAgentArgs()`: Terminal.app running the agent at the repo, or
/// an ssh session that runs it there for a remote repo.
pub fn terminal_agent_args(
    path: &str,
    agent: &Value,
    tab: bool,
    providers: Option<&str>,
) -> Vec<String> {
    let loc = parse_locator(path);
    let line = match loc.host {
        None => format!(
            "cd {} && {}",
            shell_quote(&loc.path),
            agent_line(agent, None, &[], providers)
        ),
        Some(h) => ssh_session_args(&h, &loc.path, Session::Agent, agent)
            .iter()
            .map(|w| shell_quote(w))
            .collect::<Vec<_>>()
            .join(" "),
    };
    terminal_line_args(&line, tab)
}

async fn open_agent_in_terminal(
    d: &dyn Desk,
    path: &str,
    agent: &Value,
    tab: bool,
) -> Result<(), String> {
    let providers = providers_of(d);
    let t = d
        .exec(
            terminal_agent_args(path, agent, tab, Some(&providers)),
            OPEN_TIMEOUT,
        )
        .await;
    if t.code != 0 {
        return Err(or(
            t.stderr.trim(),
            "failed to open a terminal for the agent",
        ));
    }
    Ok(())
}

/// `kittyAgentArgsFor()`: a held kitty window running the agent wherever
/// the repo is.
fn kitty_agent_args_for(d: &dyn Desk, path: &str, agent: &Value) -> Vec<String> {
    let loc = parse_locator(path);
    match loc.host {
        None => kitty_agent_args(
            &loc.path,
            &user_shell(d),
            agent,
            &instance_of(d),
            Some(&providers_of(d)),
        ),
        Some(h) => {
            let mut out = sv(&["open", "-na", "kitty.app", "--args"]);
            out.extend(instance_of(d));
            out.push("--hold".into());
            out.extend(ssh_session_args(&h, &loc.path, Session::Agent, agent));
            out
        }
    }
}

/// `kittyTabPlan()`: what a kitty tab at the repo runs: the shell at the
/// folder, or the agent, here or over ssh.
fn kitty_tab_plan(
    d: &dyn Desk,
    path: &str,
    what: Session,
    agent: &Value,
) -> (Option<String>, Vec<String>) {
    let loc = parse_locator(path);
    if let Some(h) = loc.host {
        return (None, ssh_session_args(&h, &loc.path, what, agent));
    }
    let cmd = match what {
        Session::Agent => agent_shell_command(&user_shell(d), agent, Some(&providers_of(d))),
        Session::Shell => vec![],
    };
    (Some(loc.path), cmd)
}

/// `tryKittyTab()`: a tab in a reachable kitty, or false when there is none
/// to add it to.
async fn try_kitty_tab(
    d: &dyn Desk,
    path: &str,
    what: Session,
    agent: &Value,
) -> Result<bool, String> {
    let Some(sock) = kitty_socket(d).await else {
        return Ok(false);
    };
    let (dir, cmd) = kitty_tab_plan(d, path, what, agent);
    kitty_tab(d, &sock, dir.as_deref(), &cmd, what == Session::Agent).await?;
    Ok(true)
}

/// `openAgent()`: kitty first and Terminal when `open` cannot find it on a
/// Mac; a held kitty window on Linux. As a tab, a kitty that answers gets
/// it.
async fn open_agent(d: &dyn Desk, path: &str, agent: &Value, tab: bool) -> Result<(), String> {
    if tab && try_kitty_tab(d, path, Session::Agent, agent).await? {
        return Ok(());
    }
    if d.platform() != "darwin" {
        if d.which("kitty").is_none() {
            return Err("the agent needs kitty on PATH here".into());
        }
        let argv = linux_agent_args(
            path,
            agent,
            &user_shell(d),
            &instance_of(d),
            Some(&providers_of(d)),
        );
        let r = d.exec(argv, OPEN_TIMEOUT).await;
        if r.code != 0 {
            return Err(or(r.stderr.trim(), "failed to open kitty for the agent"));
        }
        return Ok(());
    }
    let k = d
        .exec(kitty_agent_args_for(d, path, agent), OPEN_TIMEOUT)
        .await;
    if k.code == 0 {
        return Ok(());
    }
    open_agent_in_terminal(d, path, agent, tab).await
}

/// `openIn()`: one opener at one repo, here or on another host, in a new
/// window or (kitty, Terminal and the agent) a tab.
pub async fn open_in(
    d: &dyn Desk,
    app: &str,
    path: &str,
    agent: &Value,
    tab: bool,
) -> Result<(), String> {
    if app == "agent" {
        return open_agent(d, path, agent, tab).await;
    }
    if app == "herdr" {
        return crate::herdr::open_herdr(d, path, agent).await;
    }
    if app == "kitty" && tab && try_kitty_tab(d, path, Session::Shell, agent).await? {
        return Ok(());
    }
    let loc = parse_locator(path);
    let mac = d.platform() == "darwin";
    let cmd = match (&loc.host, mac) {
        (None, true) => command_for(d, app, &loc.path, tab)?,
        (None, false) => linux_command_for(app, &loc.path, &instance_of(d))?,
        (Some(h), true) => remote_command_for(d, app, h, &loc.path, tab)?,
        (Some(h), false) => linux_remote_command_for(app, h, &loc.path, &instance_of(d))?,
    };
    let first = cmd.first().cloned().unwrap_or_default();
    if !mac && d.which(&first).is_none() {
        return Err(format!("{first} is not on PATH here"));
    }
    let r = d.exec(cmd, OPEN_TIMEOUT).await;
    if r.code != 0 {
        return Err(or(r.stderr.trim(), &format!("failed to open {app}")));
    }
    Ok(())
}

/* ---------- a workspace of repos as one unit ---------- */

/// `safeFileName()`: a workspace's name as one harmless path segment, each
/// UTF-16 unit outside `[\w.-]` an underscore and a leading run of dots one
/// underscore.
pub fn safe_file_name(name: &str) -> Result<String, String> {
    let mut safe = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-' {
            safe.push(c);
        } else {
            for _ in 0..c.len_utf16() {
                safe.push('_');
            }
        }
    }
    let dots = safe.len() - safe.trim_start_matches('.').len();
    if dots > 0 {
        safe = format!("_{}", &safe[dots..]);
    }
    if safe.is_empty() {
        return Err(format!("unusable workspace name: {name}"));
    }
    Ok(safe)
}

/// One agent tab of a workspace: its repo and the folders beside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tab {
    pub path: String,
    pub dirs: Vec<String>,
}

/// `agentTabs()`: one tab at the primary with every other member on the
/// primary's machine beside it, by its path there, and a tab of its own
/// for each member elsewhere. A primary that is not a member gives way to
/// the first member.
pub fn agent_tabs(paths: &[String], primary: Option<&str>) -> Vec<Tab> {
    let at = match primary {
        Some(p) if paths.iter().any(|x| x == p) => p.to_string(),
        _ => match paths.first() {
            Some(p) => p.clone(),
            None => return vec![],
        },
    };
    let home = parse_locator(&at).host;
    let mut dirs = Vec::new();
    let mut apart = Vec::new();
    for p in paths {
        if *p == at {
            continue;
        }
        let loc = parse_locator(p);
        if loc.host == home {
            dirs.push(loc.path);
        } else {
            apart.push(Tab {
                path: p.clone(),
                dirs: vec![],
            });
        }
    }
    let mut out = vec![Tab { path: at, dirs }];
    out.extend(apart);
    out
}

/// Which kind of kitty session a workspace opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {
    /// a shell per repo
    Kitty,
    /// the agent at the primary
    Agent,
}

/// `kittySessionLines()`: the kitty session for a workspace, each tab at
/// its root: a shell per repo, or the agent at the primary (`agent_tabs`)
/// held open afterwards. A repo on another host opens an ssh session in
/// place of a cd.
pub fn kitty_session_lines(
    paths: &[String],
    app: SessionKind,
    shell: &str,
    agent_for: &(dyn Fn(&str) -> Value + Sync),
    primary: Option<&str>,
    providers: Option<&str>,
) -> String {
    let agent = app == SessionKind::Agent;
    let tabs = if agent {
        agent_tabs(paths, primary)
    } else {
        paths
            .iter()
            .map(|p| Tab {
                path: p.clone(),
                dirs: vec![],
            })
            .collect()
    };
    let lines: Vec<String> = tabs
        .iter()
        .map(|t| {
            let loc = parse_locator(&t.path);
            let name = loc.path.rsplit('/').next().unwrap_or("");
            let launch_agent = with_dirs(&agent_for(&t.path), &t.dirs);
            match loc.host {
                None => {
                    let launch = if agent {
                        format!(
                            "launch --hold {}",
                            shell_line(&agent_shell_command(shell, &launch_agent, providers))
                        )
                    } else {
                        "launch".into()
                    };
                    format!("new_tab {name}\ncd {}\n{launch}", loc.path)
                }
                Some(h) => {
                    let what = if agent {
                        Session::Agent
                    } else {
                        Session::Shell
                    };
                    let ssh = ssh_session_args(&h, &loc.path, what, &launch_agent)
                        .iter()
                        .map(|w| shell_quote(w))
                        .collect::<Vec<_>>()
                        .join(" ");
                    format!(
                        "new_tab {name}\nlaunch{} {ssh}",
                        if agent { " --hold" } else { "" }
                    )
                }
            }
        })
        .collect();
    format!("{}\n", lines.join("\n"))
}

/// A file write in Bun's words when it fails.
fn write(path: &str, text: &str) -> Result<(), String> {
    std::fs::write(path, text).map_err(|e| crate::fserr::bun_message(&e, "open", path))
}

/// `openGroup()`: a workspace of repos as one unit: VS Code on a generated
/// multi-root `.code-workspace`; kitty in one window with a tab per repo;
/// the agent in the same window, one tab at the primary (`agent_tabs`),
/// with Terminal windows when kitty is not installed; herdr a workspace per
/// repo, one at a time; Terminal or Finder a window per repo.
pub async fn open_group(
    d: &dyn Desk,
    app: &str,
    name: &str,
    paths: &[String],
    agent_for: &(dyn Fn(&str) -> Value + Sync),
    primary: Option<&str>,
) -> Result<(), String> {
    if paths.is_empty() {
        return Err("workspace has no repos".into());
    }
    // a newline in a stored path would inject extra `launch` lines into the
    // kitty session file, which kitty executes
    if let Some(p) = paths.iter().find(|p| p.contains(['\r', '\n'])) {
        return Err(format!("invalid repo path: {p}"));
    }
    let dir = join(&d.config_dir(), "workspaces");
    std::fs::create_dir_all(&dir).map_err(|e| crate::fserr::bun_message(&e, "mkdir", &dir))?;

    if app == "code" {
        let file = join(&dir, &format!("{}.code-workspace", safe_file_name(name)?));
        let folders: Vec<Value> = paths
            .iter()
            .map(|p| {
                let loc = parse_locator(p);
                match loc.host {
                    None => json!({ "path": loc.path }),
                    Some(h) => json!({ "uri": remote_folder_uri(&h, &loc.path) }),
                }
            })
            .collect();
        write(
            &file,
            &format!("{}\n", crate::js::pretty(&json!({ "folders": folders }))),
        )?;
        return open_in(d, "code", &file, &crate::agent::default_agent(), false).await;
    }
    if app == "kitty" || app == "agent" {
        let kind = if app == "agent" {
            SessionKind::Agent
        } else {
            SessionKind::Kitty
        };
        let file = join(&dir, &format!("{}.kitty-session", safe_file_name(name)?));
        let providers = providers_of(d);
        write(
            &file,
            &kitty_session_lines(
                paths,
                kind,
                &user_shell(d),
                agent_for,
                primary,
                Some(&providers),
            ),
        )?;
        let mac = d.platform() == "darwin";
        if !mac && d.which("kitty").is_none() {
            return Err("a workspace of shells needs kitty on PATH here".into());
        }
        let argv = if mac {
            vec![
                "open".into(),
                "-na".into(),
                "kitty.app".into(),
                "--args".into(),
                "--session".into(),
                file,
            ]
        } else {
            vec!["kitty".into(), "--detach".into(), "--session".into(), file]
        };
        let r = d.exec(argv, OPEN_TIMEOUT).await;
        if r.code == 0 {
            return Ok(());
        }
        if app == "kitty" || !mac {
            return Err(or(r.stderr.trim(), "failed to open kitty"));
        }
        let mut first = Ok(());
        for t in agent_tabs(paths, primary) {
            let r =
                open_agent_in_terminal(d, &t.path, &with_dirs(&agent_for(&t.path), &t.dirs), false)
                    .await;
            if first.is_ok() {
                first = r;
            }
        }
        return first;
    }
    if app == "herdr" {
        // one at a time: herdr focuses each new workspace
        for p in paths {
            crate::herdr::open_herdr(d, p, &agent_for(p)).await?;
        }
        return Ok(());
    }
    let mut first = Ok(());
    for p in paths {
        let r = open_in(d, app, p, &crate::agent::default_agent(), false).await;
        if first.is_ok() {
            first = r;
        }
    }
    first
}

#[cfg(test)]
mod tests;
