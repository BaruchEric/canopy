//! herdr (herdr.dev), a terminal workspace manager for coding agents,
//! driven over its socket API through the `herdr` CLI (`src/core/herdr.ts`,
//! all of it). A repo opens as a herdr workspace at its folder with the
//! repo's agent (claude or codex, both herdr kinds) started in the
//! workspace's pane; a repo that already has a workspace focuses that one.
//! The argv builders and the JSON readers are pure and tested;
//! `open_herdr` runs the CLI through a `Desk` (`desk.rs`), so a test hands
//! in a recording fake.

use crate::desk::Desk;
use crate::exec::ExecResult;
use crate::harness::{agent_args, agent_argv, harness, with_provider_file};
use crate::host::{parse_locator, shell_line, shell_quote};
use crate::pathx::join;
use serde_json::Value;

/// `herdr agent start` waits for the agent to come up; its own default is 30s.
const START_TIMEOUT: u64 = 45_000;
const CALL_TIMEOUT: u64 = 15_000;
/// how long a fresh herdr gets to bring its server up
const BOOT_TIMEOUT: u64 = 20_000;

/// `herdrBinary()`: the herdr binary on PATH, else where its installer
/// puts it.
pub fn herdr_binary(d: &dyn Desk) -> Option<String> {
    if let Some(p) = d.which("herdr") {
        return Some(p);
    }
    let local = join(&d.home(), ".local/bin/herdr");
    std::path::Path::new(&local).exists().then_some(local)
}

/* ---------- pure: names, argv, and herdr's JSON ---------- */

/// `herdrAgentName()`: a herdr agent name for a repo,
/// `[a-z][a-z0-9_-]{0,31}`, unique among the live agents. A repo name with
/// no letter in it falls back to the harness's own name.
pub fn herdr_agent_name(repo_name: &str, taken: &[String], fallback: &str) -> String {
    // .replace(/[^a-z0-9_-]+/g, "-")
    let mut dashed = String::new();
    let mut in_run = false;
    for c in repo_name.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-' {
            dashed.push(c);
            in_run = false;
        } else if !in_run {
            dashed.push('-');
            in_run = true;
        }
    }
    // .replace(/^[^a-z]+/, "").replace(/-+$/, "").slice(0, 32)
    let trimmed = dashed
        .trim_start_matches(|c: char| !c.is_ascii_lowercase())
        .trim_end_matches('-');
    let cut: String = trimmed.chars().take(32).collect();
    let base = if cut.is_empty() {
        fallback.to_string()
    } else {
        cut
    };
    if !taken.contains(&base) {
        return base;
    }
    let mut n = 2;
    loop {
        let suffix = format!("-{n}");
        let keep = 32usize.saturating_sub(suffix.len());
        let name = format!("{}{suffix}", base.chars().take(keep).collect::<String>());
        if !taken.contains(&name) {
            return name;
        }
        n += 1;
    }
}

/// The settings' harness, as herdr's `--kind` names it.
fn kind_of(agent: &Value) -> &str {
    agent
        .get("harness")
        .and_then(Value::as_str)
        .unwrap_or("claude")
}

/// `herdrStartArgs()`: `herdr agent start` for the settings' harness, by
/// name, in an existing pane, with the flags after `--` where herdr passes
/// them on. `providers` is this machine's folder of Claude provider files.
pub fn herdr_start_args(
    name: &str,
    pane_id: &str,
    agent: &Value,
    providers: Option<&str>,
) -> Vec<String> {
    let file = with_provider_file(agent, providers);
    let flags = agent_args(agent, &[], file.as_deref(), &[]);
    let mut out: Vec<String> = [
        "agent",
        "start",
        name,
        "--kind",
        kind_of(agent),
        "--pane",
        pane_id,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if !flags.is_empty() {
        out.push("--".into());
        out.extend(flags);
    }
    out
}

/// `herdrRemoteLine()`: what a herdr pane runs for a repo on another host,
/// an ssh session that lands at the repo and starts the agent there (with
/// no provider file, which that host does not have).
pub fn herdr_remote_line(host: &str, path: &str, agent: &Value) -> String {
    let line = shell_line(&agent_argv(agent, &[], None, &[]));
    shell_line(&[
        "ssh".into(),
        "-t".into(),
        "--".into(),
        host.into(),
        format!("cd {} && {line}", shell_quote(path)),
    ])
}

/// One pane of `herdr pane list`, with the fields the lookup needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HerdrPane {
    pub pane_id: String,
    pub workspace_id: String,
    pub cwd: String,
    /// herdr's read of what runs there: "unknown" when no agent is detected
    pub agent_status: String,
}

/// `str()`: a string field, or "".
fn text(o: &Value, k: &str) -> String {
    o.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

/// `result()`: the `result` object of a herdr CLI reply, or None.
fn result(json: &str) -> Option<Value> {
    let parsed: Value = serde_json::from_str(json).ok()?;
    let r = parsed.get("result")?;
    r.is_object().then(|| r.clone())
}

/// `parsePanes()`: every pane with a pane id and a workspace id.
pub fn parse_panes(json: &str) -> Vec<HerdrPane> {
    let Some(r) = result(json) else { return vec![] };
    let Some(panes) = r.get("panes").and_then(Value::as_array) else {
        return vec![];
    };
    panes
        .iter()
        .filter(|p| {
            p.is_object() && !text(p, "pane_id").is_empty() && !text(p, "workspace_id").is_empty()
        })
        .map(|p| {
            let status = text(p, "agent_status");
            HerdrPane {
                pane_id: text(p, "pane_id"),
                workspace_id: text(p, "workspace_id"),
                cwd: text(p, "cwd"),
                agent_status: if status.is_empty() {
                    "unknown".into()
                } else {
                    status
                },
            }
        })
        .collect()
}

/// A workspace herdr created and its first pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Created {
    pub workspace: String,
    pub pane: String,
}

/// `parseCreated()`: `herdr workspace create`'s new workspace and pane.
pub fn parse_created(json: &str) -> Option<Created> {
    let r = result(json)?;
    let field = |k: &str, id: &str| {
        r.get(k)
            .filter(|v| v.is_object())
            .map(|v| text(v, id))
            .unwrap_or_default()
    };
    let workspace = field("workspace", "workspace_id");
    let pane = field("root_pane", "pane_id");
    (!workspace.is_empty() && !pane.is_empty()).then_some(Created { workspace, pane })
}

/// `parseAgentNames()`: the names `herdr agent list` says are in use.
pub fn parse_agent_names(json: &str) -> Vec<String> {
    let Some(r) = result(json) else { return vec![] };
    let Some(agents) = r.get("agents").and_then(Value::as_array) else {
        return vec![];
    };
    agents
        .iter()
        .filter(|a| a.is_object())
        .map(|a| text(a, "name"))
        .filter(|n| !n.is_empty())
        .collect()
}

/* ---------- talking to herdr ---------- */

/// `tail()`: the last three lines of what a call said.
fn tail(r: &ExecResult) -> String {
    let t = if r.stderr.trim().is_empty() {
        r.stdout.trim()
    } else {
        r.stderr.trim()
    };
    let lines: Vec<&str> = t.split('\n').collect();
    lines[lines.len().saturating_sub(3)..].join("\n")
}

fn or_exit(r: &ExecResult) -> String {
    let t = tail(r);
    if t.is_empty() {
        format!("exit {}", r.code)
    } else {
        t
    }
}

fn argv(bin: &str, args: &[&str]) -> Vec<String> {
    let mut out = vec![bin.to_string()];
    out.extend(args.iter().map(|s| s.to_string()));
    out
}

/// `call()`: one herdr command that must succeed.
async fn call(d: &dyn Desk, bin: &str, args: &[&str]) -> Result<ExecResult, String> {
    let r = d.exec(argv(bin, args), CALL_TIMEOUT).await;
    if r.code != 0 {
        let first: Vec<&str> = args.iter().take(2).copied().collect();
        return Err(format!("herdr {}: {}", first.join(" "), or_exit(&r)));
    }
    Ok(r)
}

/// `ensureServer()`: herdr's socket API answers only while its server
/// runs, and the server comes up with the first client: with none running,
/// start one in a terminal (kitty, else Terminal) and wait for the socket.
async fn ensure_server(d: &dyn Desk, bin: &str) -> Result<(), String> {
    let probe = || d.exec(argv(bin, &["pane", "list"]), CALL_TIMEOUT);
    if probe().await.code == 0 {
        return Ok(());
    }
    let kitty = d
        .exec(
            argv(
                "open",
                &["-na", "kitty.app", "--args", "--single-instance", bin],
            ),
            CALL_TIMEOUT,
        )
        .await;
    if kitty.code != 0 {
        let script = format!("do script \"{bin}\"");
        let t = d
            .exec(
                argv(
                    "osascript",
                    &[
                        "-e",
                        "tell application \"Terminal\"",
                        "-e",
                        &script,
                        "-e",
                        "activate",
                        "-e",
                        "end tell",
                    ],
                ),
                CALL_TIMEOUT,
            )
            .await;
        if t.code != 0 {
            return Err("herdr is not running and no terminal could start it".into());
        }
    }
    let until = std::time::Instant::now() + std::time::Duration::from_millis(BOOT_TIMEOUT);
    while std::time::Instant::now() < until {
        d.sleep(500).await;
        if probe().await.code == 0 {
            return Ok(());
        }
    }
    Err("herdr did not come up in time".into())
}

/// `startAgent()`: the agent in a pane. A pane not at a shell prompt is
/// left alone when `tolerate` is set (the workspace was already there);
/// herdr's `agent_not_ready` is an agent that came up and stopped on a
/// startup dialog, which is a running agent.
async fn start_agent(
    d: &dyn Desk,
    bin: &str,
    repo_name: &str,
    pane_id: &str,
    agent: &Value,
    tolerate: bool,
) -> Result<(), String> {
    let names = parse_agent_names(
        &d.exec(argv(bin, &["agent", "list"]), CALL_TIMEOUT)
            .await
            .stdout,
    );
    let name = herdr_agent_name(repo_name, &names, kind_of(agent));
    let providers = join(&d.config_dir(), "providers");
    let mut cmd = vec![bin.to_string()];
    cmd.extend(herdr_start_args(&name, pane_id, agent, Some(&providers)));
    let r = d.exec(cmd, START_TIMEOUT).await;
    if r.code == 0 || tolerate {
        return Ok(());
    }
    if format!("{}\n{}", r.stdout, r.stderr).contains("agent_not_ready") {
        return Ok(());
    }
    let label = harness(kind_of(agent)).map_or(kind_of(agent), |h| h.label);
    Err(format!("herdr could not start {label}: {}", or_exit(&r)))
}

/// `sameFolder()`: the same folder, by name or by its real path.
fn same_folder(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let real = |p: &str| {
        std::fs::canonicalize(p)
            .map(|r| r.to_string_lossy().into_owned())
            .unwrap_or_else(|_| p.to_string())
    };
    real(a) == real(b)
}

/// `openHerdr()`: the repo in herdr: its workspace focused when one exists
/// (the agent started there if nothing runs in it), else a new one at the
/// repo with the agent started in it. A repo on another host gets a
/// workspace whose pane runs the ssh session.
pub async fn open_herdr(d: &dyn Desk, path: &str, agent: &Value) -> Result<(), String> {
    let Some(bin) = herdr_binary(d) else {
        return Err("herdr is not installed (herdr.dev)".into());
    };
    ensure_server(d, &bin).await?;
    let loc = parse_locator(path);
    let dir = loc.path.clone();
    let name = dir
        .split('/')
        .rfind(|s| !s.is_empty())
        .unwrap_or(&dir)
        .to_string();

    if let Some(host) = loc.host {
        let label = format!("{host}:{name}");
        let out = call(
            d,
            &bin,
            &["workspace", "create", "--label", &label, "--focus"],
        )
        .await?;
        let Some(created) = parse_created(&out.stdout) else {
            return Err("herdr created a workspace but did not say which".into());
        };
        let line = herdr_remote_line(&host, &dir, agent);
        call(d, &bin, &["pane", "run", &created.pane, &line]).await?;
        return Ok(());
    }

    let panes = parse_panes(&call(d, &bin, &["pane", "list"]).await?.stdout);
    for p in panes {
        if p.cwd.is_empty() || !same_folder(&p.cwd, &dir) {
            continue;
        }
        call(d, &bin, &["workspace", "focus", &p.workspace_id]).await?;
        if p.agent_status == "unknown" {
            start_agent(d, &bin, &name, &p.pane_id, agent, true).await?;
        }
        return Ok(());
    }
    let out = call(
        d,
        &bin,
        &[
            "workspace",
            "create",
            "--cwd",
            &dir,
            "--label",
            &name,
            "--focus",
        ],
    )
    .await?;
    let Some(created) = parse_created(&out.stdout) else {
        return Err("herdr created a workspace but did not say which".into());
    };
    start_agent(d, &bin, &name, &created.pane, agent, false).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::default_agent;
    use crate::desk::Recorder;
    use serde_json::json;

    fn with(over: Value) -> Value {
        let mut a = default_agent();
        if let (Some(o), Some(m)) = (a.as_object_mut(), over.as_object()) {
            for (k, v) in m {
                o.insert(k.clone(), v.clone());
            }
        }
        a
    }

    fn s(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|x| x.to_string()).collect()
    }

    // herdr names and argv

    #[test]
    fn a_repo_name_becomes_a_legal_unique_agent_name() {
        assert_eq!(herdr_agent_name("canopy", &[], "claude"), "canopy");
        assert_eq!(herdr_agent_name("My Repo.v2", &[], "claude"), "my-repo-v2");
        assert_eq!(herdr_agent_name("123", &[], "claude"), "claude");
        assert_eq!(
            herdr_agent_name("canopy", &s(&["canopy"]), "claude"),
            "canopy-2"
        );
        assert_eq!(
            herdr_agent_name("canopy", &s(&["canopy", "canopy-2"]), "claude"),
            "canopy-3"
        );
        let long = herdr_agent_name(&"a".repeat(40), &[("a".repeat(32))], "claude");
        assert_eq!(long, format!("{}-2", "a".repeat(30)));
        assert!(long.len() <= 32);
    }

    #[test]
    fn agent_start_passes_the_settings_after_and_nothing_without_them() {
        assert_eq!(
            herdr_start_args("canopy", "wF:p1", &with(json!({"yolo": false})), None),
            s(&[
                "agent", "start", "canopy", "--kind", "claude", "--pane", "wF:p1"
            ])
        );
        assert_eq!(
            herdr_start_args(
                "canopy",
                "wF:p1",
                &json!({"harness": "claude", "model": "opus", "effort": "default", "yolo": true, "extra": ""}),
                None
            ),
            s(&[
                "agent",
                "start",
                "canopy",
                "--kind",
                "claude",
                "--pane",
                "wF:p1",
                "--",
                "--model",
                "opus",
                "--dangerously-skip-permissions"
            ])
        );
    }

    #[test]
    fn codex_is_a_herdr_kind_of_its_own_its_flags_after_the_same_way() {
        assert_eq!(
            herdr_start_args(
                "canopy",
                "wF:p1",
                &with(json!({"harness": "codex", "model": "gpt-5.5"})),
                None
            ),
            s(&[
                "agent",
                "start",
                "canopy",
                "--kind",
                "codex",
                "--pane",
                "wF:p1",
                "--",
                "-m",
                "gpt-5.5",
                "--dangerously-bypass-approvals-and-sandbox",
                "--no-daemon"
            ])
        );
        assert_eq!(
            herdr_remote_line("wsl", "/r", &with(json!({"harness": "codex"}))),
            "ssh -t -- wsl 'cd '\\''/r'\\'' && codex --dangerously-bypass-approvals-and-sandbox --no-daemon'"
        );
        assert_eq!(herdr_agent_name("123", &[], "codex"), "codex");
    }

    #[test]
    fn a_remote_repos_pane_runs_an_ssh_session_that_starts_claude_there() {
        assert_eq!(
            herdr_remote_line(
                "wsl",
                "/home/me/a repo",
                &with(json!({"model": "sonnet", "yolo": false}))
            ),
            "ssh -t -- wsl 'cd '\\''/home/me/a repo'\\'' && claude --model sonnet'"
        );
    }

    // herdr replies

    fn created() -> String {
        json!({
            "id": "cli:workspace:create",
            "result": {
                "type": "workspace_created",
                "root_pane": { "pane_id": "wF:p1", "workspace_id": "wF", "cwd": "/x" },
                "tab": { "tab_id": "wF:t1" },
                "workspace": { "workspace_id": "wF", "label": "x" },
            },
        })
        .to_string()
    }

    #[test]
    fn workspace_create_names_the_workspace_and_its_pane() {
        assert_eq!(
            parse_created(&created()),
            Some(Created {
                workspace: "wF".into(),
                pane: "wF:p1".into()
            })
        );
        assert_eq!(parse_created("not json"), None);
        assert_eq!(
            parse_created(&json!({"result": {"type": "ok"}}).to_string()),
            None
        );
    }

    #[test]
    fn pane_list_keeps_the_fields_the_lookup_needs() {
        let text = json!({
            "result": {
                "panes": [
                    { "pane_id": "w8:p1", "workspace_id": "w8", "cwd": "/Users/me", "agent_status": "unknown" },
                    { "pane_id": "wE:p1", "workspace_id": "wE", "cwd": "/Users/me/dev/x", "agent_status": "working" },
                    { "nonsense": true },
                ],
            },
        })
        .to_string();
        let pane = |p: &str, w: &str, cwd: &str, st: &str| HerdrPane {
            pane_id: p.into(),
            workspace_id: w.into(),
            cwd: cwd.into(),
            agent_status: st.into(),
        };
        assert_eq!(
            parse_panes(&text),
            [
                pane("w8:p1", "w8", "/Users/me", "unknown"),
                pane("wE:p1", "wE", "/Users/me/dev/x", "working"),
            ]
        );
        assert_eq!(parse_panes(""), []);
    }

    #[test]
    fn agent_list_yields_the_names_in_use_skipping_unnamed_agents() {
        let text = json!({ "result": { "agents": [{ "agent": "claude", "name": "reviewer" }, { "agent": "claude" }] } })
            .to_string();
        assert_eq!(parse_agent_names(&text), ["reviewer"]);
    }

    // a Claude provider in a herdr pane

    #[test]
    fn rides_as_this_machines_settings_file_and_not_over_ssh_where_it_does_not_exist() {
        let local = with(json!({"provider": "local", "yolo": false}));
        assert_eq!(
            herdr_start_args("canopy", "wF:p1", &local, Some("/cfg/providers")),
            s(&[
                "agent",
                "start",
                "canopy",
                "--kind",
                "claude",
                "--pane",
                "wF:p1",
                "--",
                "--settings",
                "/cfg/providers/local.json"
            ])
        );
        assert!(!herdr_remote_line("wsl", "/home/me/x", &local).contains("--settings"));
    }

    // open_herdr on a recording desk

    #[tokio::test]
    async fn a_repo_with_no_workspace_gets_one_and_its_agent_and_one_with_a_workspace_is_focused() {
        let mut d = Recorder::new("darwin", &["herdr"], "/cfg");
        let created = created();
        d.answer = Box::new(move |a| {
            let words: Vec<&str> = a.iter().map(String::as_str).collect();
            match words.get(1..3) {
                Some(["pane", "list"]) => Some(ExecResult {
                    code: 0,
                    stdout: json!({"result": {"panes": [{"pane_id": "w1:p1", "workspace_id": "w1", "cwd": "/r/seen", "agent_status": "unknown"}]}}).to_string(),
                    stderr: String::new(),
                }),
                Some(["workspace", "create"]) => Some(ExecResult {
                    code: 0,
                    stdout: created.clone(),
                    stderr: String::new(),
                }),
                Some(["agent", "list"]) => Some(ExecResult {
                    code: 0,
                    stdout: json!({"result": {"agents": [{"name": "app"}]}}).to_string(),
                    stderr: String::new(),
                }),
                _ => None,
            }
        });
        open_herdr(&d, "/r/app", &with(json!({"yolo": false})))
            .await
            .unwrap();
        let bin = "/fake/bin/herdr";
        assert_eq!(
            d.seen(),
            [
                s(&[bin, "pane", "list"]),
                s(&[bin, "pane", "list"]),
                s(&[
                    bin,
                    "workspace",
                    "create",
                    "--cwd",
                    "/r/app",
                    "--label",
                    "app",
                    "--focus"
                ]),
                s(&[bin, "agent", "list"]),
                s(&[
                    bin, "agent", "start", "app-2", "--kind", "claude", "--pane", "wF:p1"
                ]),
            ]
        );
        d.seen.lock().unwrap().clear();
        open_herdr(&d, "/r/seen", &with(json!({"yolo": false})))
            .await
            .unwrap();
        assert_eq!(
            d.seen()[2..],
            [
                s(&[bin, "workspace", "focus", "w1"]),
                s(&[bin, "agent", "list"]),
                s(&[
                    bin, "agent", "start", "seen", "--kind", "claude", "--pane", "w1:p1"
                ]),
            ]
        );
    }

    #[tokio::test]
    async fn a_failed_start_names_the_harness_and_herdr_missing_is_said() {
        let mut d = Recorder::new("darwin", &["herdr"], "/cfg");
        let created = created();
        d.answer = Box::new(move |a| match a.get(1).map(String::as_str) {
            Some("workspace") => Some(ExecResult {
                code: 0,
                stdout: created.clone(),
                stderr: String::new(),
            }),
            Some("agent") if a.get(2).map(String::as_str) == Some("start") => {
                Some(ExecResult::fail(2, "a\nb\nc\nd\n"))
            }
            _ => None,
        });
        assert_eq!(
            open_herdr(&d, "/r/app", &with(json!({"harness": "codex"}))).await,
            Err("herdr could not start codex: b\nc\nd".into())
        );
        let none = Recorder::new("darwin", &[], "/nowhere");
        assert_eq!(
            open_herdr(&none, "/r/app", &default_agent()).await,
            Err("herdr is not installed (herdr.dev)".into())
        );
        let mut refused = Recorder::new("darwin", &["herdr"], "/cfg");
        refused.answer = Box::new(|a| {
            (a.get(1).map(String::as_str) == Some("workspace")).then(|| ExecResult::fail(1, ""))
        });
        assert_eq!(
            open_herdr(&refused, "ssh://wsl/r/app", &default_agent()).await,
            Err("herdr workspace create: exit 1".into())
        );
    }
}
