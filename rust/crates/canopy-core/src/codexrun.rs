//! Runs on Codex (`src/core/codexrun.ts`): one `codex app-server` process
//! per run, spoken to over stdio with JSON-RPC (`codexrpc.rs`).
//!
//! `codex exec` would be simpler, but it forces approvals to "never", and
//! a run in canopy asks the browser before it does anything the rules do
//! not cover. The app-server asks the client instead: a command or a file
//! change outside the sandbox comes to canopy as a server request, parks
//! the run like a Claude permission prompt does, and goes back as accept or
//! decline.
//!
//! The wire, as measured against codex-cli 0.158.0 (the tests' stand-in,
//! src/core/testdata/fake-codex-app-server.ts, pins this subset):
//! `initialize` then the `initialized` notification; `thread/start` (or
//! `thread/fork` for a fork) whose thread id is the run's session;
//! `turn/start` per message; `item/started` and `item/completed` folded by
//! `codexfold.rs`; `turn/completed` with the turn's status; server requests
//! for approvals and questions, each followed by `serverRequest/resolved`;
//! `turn/interrupt` to end a running turn; exit at stdin EOF.
//!
//! Measured again against 0.166.0 and 0.178.0 (2026-12-17), which differ
//! in two things this driver reads. A command approval carries
//! `availableDecisions`, which the generated schema does not list. And
//! from 0.178 a `request_user_input` call is no server request: it comes
//! as an agent message with `delivery: "async"` and `questions`, Codex
//! sleeps (a `sleep` item) for the answer, and a `turn/steer` with the
//! answer's text wakes it. 0.166 still sends the request, so both are read.
//!
//! In Rust the driver's state sits behind one mutex, always taken before
//! the run's own (`RunCtx`), never the other way round. What the
//! TypeScript does synchronously before its first await (spawning the
//! server and sending `initialize`, a turn's `turn/start`, parking a prompt)
//! happens in the call itself; what follows an answer runs on a task of its
//! own. A prompt answered by the runner's stop (`ctx.stopping`, then
//! `deny_all`, then `stop`) waits for `stop` before it replies, so the
//! reply says `cancel` and goes after the stop's `turn/interrupt`, as the
//! TypeScript's promise continuation does. `CodexOptions::drained` hands
//! the client the wait on the server's hook task after each line, so a
//! line's hooks are heard before the next line is read, as the
//! TypeScript's run in place.

use crate::claudedrive::CtxOut;
use crate::codexfold::{
    CodexFold, CodexFolded, NO_COST, changes_input, codex_fold, codex_thread, codex_turn,
    file_changes, fold_codex, own_thread,
};
use crate::codexrpc::{RpcClient, RpcFail, RpcOptions, RpcRequest};
use crate::driver::{
    ApprovalFacts, BoxFut, DrainFn, DriveExit, DriverCaps, RunCtx, RunDriver, SpawnFn, WireTap,
    plain_spawn, spawn_env,
};
use crate::runtools::McpLaunch;
use crate::runtypes::{
    Env, PermissionAsk, PromptInput, RunAnswer, RunQuestion, RunQuestionOption, RunResult,
};
use crate::shellwords::{EDIT_TOOLS, ToolRule, command_words, parse_rule, unwrap_shell};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::Notify;

/// characters of a prompt's detail
const DETAIL_CAP: usize = 4_000;
/// from an interrupt or a polite close to a kill
pub const GRACE_MS: u64 = 5_000;

/// `CODEX_TESTED`: the versions this driver was measured against, from
/// 0.158.0, below 0.179.0: 0.158.0 when it was written, then 0.166.0 (the
/// shared backends' image) and 0.178.0 on 2026-12-17. Anything outside
/// gets a note, not a refusal.
pub const CODEX_TESTED: (&str, &str) = ("0.158.0", "0.179.0");

/// Claude's model aliases: a setting carried over from a Claude run cannot
/// name a Codex model, so it is left to Codex's own default.
const CLAUDE_MODELS: [&str; 4] = ["fable", "opus", "sonnet", "haiku"];

/// What canopy's prompts need Codex to know.
const DEVELOPER: &str = "You are running inside canopy, a multi-repo git dashboard. A person reads this run in canopy's browser console and answers your questions and approval requests there.\nWhere your instructions say to ask with AskUserQuestion, use your request_user_input tool instead: canopy shows its questions to the user and returns the answer.";

/// `DISMISSED`: the answer for every question in a set the user closed.
pub const DISMISSED: &str = "The user closed the question without answering. Stop and summarize.";

fn str_at<'a>(o: &'a Map<String, Value>, k: &str) -> &'a str {
    o.get(k).and_then(Value::as_str).unwrap_or("")
}

fn rec(v: Option<&Value>) -> Map<String, Value> {
    v.and_then(Value::as_object).cloned().unwrap_or_default()
}

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn nonempty(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_string())
}

/// A field of the normalized agent settings, "" when it is not a string.
fn agent_str<'a>(agent: &'a Value, k: &str) -> &'a str {
    agent.get(k).and_then(Value::as_str).unwrap_or("")
}

/// `codexBinary()`: where the codex binary is on PATH.
pub fn codex_binary() -> Option<String> {
    crate::exec::which("codex")
}

/* ---------- version ---------- */

static CLI_VERSION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"codex-cli{}+(\d+\.\d+\.\d+)", crate::pathx::JS_S)).unwrap()
});
static AGENT_VERSION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^[^/\s{s}]+/(\d+\.\d+\.\d+)",
        s = "\u{FEFF}\u{a0}"
    ))
    .unwrap()
});

/// `codexVersion()`: the version in `codex --version` output or in the
/// app-server's user agent, or None.
pub fn codex_version(text: &str) -> Option<String> {
    if let Some(c) = CLI_VERSION.captures(text) {
        return c.get(1).map(|m| m.as_str().to_string());
    }
    AGENT_VERSION
        .captures(crate::pathx::js_trim(text))
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

/// `compareVersions()`: negative, zero or positive, part by part.
pub fn compare_versions(a: &str, b: &str) -> f64 {
    let pa: Vec<f64> = a.split('.').map(crate::js::number_of).collect();
    let pb: Vec<f64> = b.split('.').map(crate::js::number_of).collect();
    for i in 0..pa.len().max(pb.len()) {
        let d = pa.get(i).copied().unwrap_or(0.0) - pb.get(i).copied().unwrap_or(0.0);
        if d != 0.0 {
            return d;
        }
    }
    0.0
}

/// `versionNote()`: the run's first note when the codex here is not one
/// this driver was measured against.
pub fn version_note(version: Option<&str>) -> Option<String> {
    let (from, below) = CODEX_TESTED;
    let range = format!("{from} up to {below}");
    let Some(v) = version else {
        return Some(format!(
            "codex did not say its version; canopy is tested with {range}, so this run may misbehave"
        ));
    };
    if compare_versions(v, from) < 0.0 {
        return Some(format!(
            "codex {v} is older than canopy is tested with ({range}); update codex if this run misbehaves"
        ));
    }
    if compare_versions(v, below) >= 0.0 {
        return Some(format!(
            "codex {v} is newer than canopy is tested with ({range}); its app-server protocol may have changed"
        ));
    }
    None
}

/* ---------- the process and the thread ---------- */

/// `ThreadPolicy`: the approval policy and the sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadPolicy {
    /// `"untrusted" | "on-request" | "never"`
    pub approval_policy: String,
    /// `"read-only" | "workspace-write" | "danger-full-access"`
    pub sandbox: String,
}

/// `Partial<ThreadPolicy>`: what an override replaces.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PolicyOverride {
    pub approval_policy: Option<String>,
    pub sandbox: Option<String>,
}

/// `threadPolicy()`: yolo is the bypass pair; otherwise `untrusted`, which
/// asks for every command Codex does not itself know to be read-only and
/// for every patch, in the `read-only` sandbox unless the rules allow
/// editing.
pub fn thread_policy(yolo: bool, rules: &[String]) -> ThreadPolicy {
    if yolo {
        return ThreadPolicy {
            approval_policy: "never".into(),
            sandbox: "danger-full-access".into(),
        };
    }
    ThreadPolicy {
        approval_policy: "untrusted".into(),
        sandbox: if allows_edits(rules) {
            "workspace-write"
        } else {
            "read-only"
        }
        .into(),
    }
}

/// `configFlags()`: the extra-flags box cut down to what `codex
/// app-server` takes: `-c key=value` (or `--config`), `--enable` and
/// `--disable`.
pub fn config_flags(extra: &str) -> Vec<String> {
    const TAKES: [&str; 4] = ["-c", "--config", "--enable", "--disable"];
    let words = crate::harness::split_args(extra);
    let mut out = vec![];
    let mut i = 0;
    while i < words.len() {
        let w = &words[i];
        if let Some((flag, value)) = w.split_once('=')
            && TAKES.contains(&flag)
            && !value.is_empty()
        {
            out.push(flag.to_string());
            out.push(value.to_string());
            i += 1;
            continue;
        }
        if TAKES.contains(&w.as_str())
            && let Some(next) = words.get(i + 1)
        {
            out.push(w.clone());
            out.push(next.clone());
            i += 2;
            continue;
        }
        i += 1;
    }
    out
}

/// `appServerArgs()`: argv after the binary. The transport is named, so a
/// change of default cannot move canopy off stdio.
pub fn app_server_args(extra: &str, mcp: Option<&McpLaunch>) -> Vec<String> {
    let mut out: Vec<String> = ["app-server", "--listen", "stdio://"]
        .map(String::from)
        .to_vec();
    out.extend(config_flags(extra));
    if let Some(m) = mcp {
        out.extend(codex_mcp_flags(m));
    }
    out
}

/// `codexMcpFlags()`: canopy's own server as `-c` lines, after the box so
/// they win. The token stays in the file `args` names.
pub fn codex_mcp_flags(mcp: &McpLaunch) -> Vec<String> {
    use crate::harness::toml_string;
    let args: Vec<String> = mcp.args.iter().map(|a| toml_string(a)).collect();
    vec![
        "-c".into(),
        format!("mcp_servers.canopy.command={}", toml_string(&mcp.command)),
        "-c".into(),
        format!("mcp_servers.canopy.args=[{}]", args.join(", ")),
        "-c".into(),
        "mcp_servers.canopy.default_tools_approval_mode=\"approve\"".into(),
    ]
}

fn codex_model(model: &str) -> Option<&str> {
    (!model.is_empty() && model != "default" && !CLAUDE_MODELS.contains(&model)).then_some(model)
}

fn codex_effort(effort: &str) -> Option<&str> {
    (!effort.is_empty() && effort != "default").then_some(effort)
}

/// `ThreadOptions`.
#[derive(Debug, Clone, Default)]
pub struct ThreadOptions {
    /// let Codex ask questions (request_user_input) outside plan mode
    pub ask_questions: bool,
    /// the job's allowed-tools rules, which pick the sandbox
    pub rules: Vec<String>,
    /// replaces the policy the agent settings imply
    pub policy: Option<PolicyOverride>,
    /// variables the commands Codex runs are to see (canopy's CANOPY_*)
    pub env: Env,
}

static ENV_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").unwrap());

/// `canopyEnv()`: the part of a run's environment that is canopy's own,
/// which the commands Codex runs are handed too.
pub fn canopy_env(env: &[(String, String)]) -> Env {
    env.iter()
        .filter(|(k, v)| {
            k.starts_with("CANOPY_")
                && ENV_NAME.is_match(k)
                && !v.chars().any(|c| (c as u32) < 0x20)
        })
        .cloned()
        .collect()
}

/// `threadParams()`: `thread/start`'s params.
pub fn thread_params(cwd: &str, agent: &Value, opts: &ThreadOptions) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("cwd".into(), Value::String(cwd.into()));
    if let Some(m) = codex_model(agent_str(agent, "model")) {
        out.insert("model".into(), Value::String(m.into()));
    }
    let provider = agent_str(agent, "provider");
    if crate::harness::takes_provider("codex", provider) {
        out.insert("modelProvider".into(), Value::String(provider.into()));
    }
    let yolo = agent.get("yolo").and_then(Value::as_bool) == Some(true);
    let policy = thread_policy(yolo, &opts.rules);
    let over = opts.policy.clone().unwrap_or_default();
    out.insert(
        "approvalPolicy".into(),
        Value::String(over.approval_policy.unwrap_or(policy.approval_policy)),
    );
    out.insert(
        "sandbox".into(),
        Value::String(over.sandbox.unwrap_or(policy.sandbox)),
    );
    let mut config = Map::new();
    if opts.ask_questions {
        config.insert(
            "features.default_mode_request_user_input".into(),
            Value::Bool(true),
        );
        config.insert(
            "suppress_unstable_features_warning".into(),
            Value::Bool(true),
        );
    }
    for (k, v) in canopy_env(&opts.env) {
        config.insert(
            format!("shell_environment_policy.set.{k}"),
            Value::String(v),
        );
    }
    if !config.is_empty() {
        out.insert("config".into(), Value::Object(config));
    }
    if opts.ask_questions {
        out.insert(
            "developerInstructions".into(),
            Value::String(DEVELOPER.into()),
        );
    }
    out
}

/// One message as Codex takes it: the text, then each picture sent with it.
fn message_input(text: &str) -> Value {
    let mut input = vec![json!({ "type": "text", "text": text, "text_elements": [] })];
    for (path, _) in crate::attach::attached_images(text) {
        input.push(json!({ "type": "localImage", "path": path }));
    }
    Value::Array(input)
}

/// `turnParams()`: `turn/start`'s params for one message.
pub fn turn_params(thread: &str, text: &str, agent: &Value) -> Map<String, Value> {
    let mut out = obj(json!({ "threadId": thread, "input": message_input(text) }));
    if let Some(e) = codex_effort(agent_str(agent, "effort")) {
        out.insert("effort".into(), Value::String(e.into()));
    }
    out
}

/* ---------- allowed tools, enforced by canopy ---------- */

/// `allowsEdits()`: whether the rules let a run edit files at all.
pub fn allows_edits(rules: &[String]) -> bool {
    rules.iter().any(|r| {
        matches!(parse_rule(r), Some(ToolRule::Tool { name }) if EDIT_TOOLS.contains(&name.as_str()))
    })
}

/// `within()`: `path` is `root` or under it, by the words of both.
pub fn within(path: &str, root: &str) -> bool {
    let r = crate::pathx::resolve(root);
    let p = crate::pathx::resolve_from(&r, path);
    p == r
        || p.starts_with(&if r == "/" {
            "/".to_string()
        } else {
            format!("{r}/")
        })
}

/// `autoAnswer()`: whether a job's rules answer this approval without
/// asking.
pub fn auto_answer(rules: &[String], facts: &ApprovalFacts, cwd: &str) -> bool {
    let parsed: Vec<ToolRule> = rules.iter().filter_map(|r| parse_rule(r)).collect();
    match facts {
        ApprovalFacts::Command { command, cwd: at } => {
            if let Some(at) = at
                && !within(at, cwd)
            {
                return false;
            }
            // a bare `Bash` allows every command, as it does for Claude
            if parsed
                .iter()
                .any(|r| matches!(r, ToolRule::Tool { name } if name == "Bash"))
            {
                return true;
            }
            let Some(words) = command.as_deref().and_then(command_words) else {
                return false;
            };
            parsed.iter().any(|r| match r {
                ToolRule::Bash { words: w, prefix } => {
                    (if *prefix {
                        words.len() >= w.len()
                    } else {
                        words.len() == w.len()
                    }) && w.iter().zip(words.iter()).all(|(a, b)| a == b)
                }
                ToolRule::Tool { .. } => false,
            })
        }
        ApprovalFacts::FileChange { paths, grant_root } => {
            let Some(paths) = paths.as_ref().filter(|p| !p.is_empty()) else {
                return false;
            };
            if grant_root.as_ref().is_some_and(|g| !g.is_empty()) {
                return false;
            }
            if !parsed.iter().any(
                |r| matches!(r, ToolRule::Tool { name } if EDIT_TOOLS.contains(&name.as_str())),
            ) {
                return false;
            }
            let root = crate::pathx::resolve(cwd);
            paths
                .iter()
                .all(|p| crate::pathx::resolve_from(cwd, p) != root && within(p, cwd))
        }
        ApprovalFacts::Other => false,
    }
}

/* ---------- approvals and questions ---------- */

/// What Codex says when a command its sandbox refused asks to run again
/// outside it.
static ESCALATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)retry without sandbox").unwrap());

/// `NOT_PLAIN`: why a request canopy cannot read as plainly inside the
/// sandbox keeps no rule.
pub const NOT_PLAIN: &str =
    "codex did not ask it as a plain request inside its sandbox, so no remembered rule answers it";

/// The answers a plain request offers. Codex names one as a string, and
/// the one that carries a value as an object with that one key.
const PLAIN_DECISIONS: [&str; 5] = [
    "accept",
    "acceptForSession",
    "acceptWithExecpolicyAmendment",
    "decline",
    "cancel",
];

/// Whether `availableDecisions` offers only answers canopy knows. The
/// field is on every live command approval (0.166 and 0.178 send accept,
/// acceptWithExecpolicyAmendment and cancel) though no schema lists it; an
/// answer canopy has never seen may be how a later Codex says more.
fn plain_decisions(offered: &Value) -> bool {
    let Value::Array(offered) = offered else {
        return false;
    };
    offered.iter().all(|d| {
        let name = match d {
            Value::String(s) => Some(s.as_str()),
            Value::Object(o) if o.len() == 1 => o.keys().next().map(String::as_str),
            _ => None,
        };
        name.is_some_and(|n| PLAIN_DECISIONS.contains(&n))
    })
}

/// The fields a plain request carries, from Codex 0.159's schema (0.178's
/// lists the same ones).
fn plain_fields(method: &str) -> Option<&'static [&'static str]> {
    match method {
        "item/commandExecution/requestApproval" => Some(&[
            "threadId",
            "turnId",
            "itemId",
            "startedAtMs",
            "environmentId",
            "command",
            "cwd",
            "commandActions",
            "proposedExecpolicyAmendment",
            "kind",
        ]),
        "item/fileChange/requestApproval" => Some(&["threadId", "turnId", "itemId", "startedAtMs"]),
        _ => None,
    }
}

/// Whether an approval is one canopy recognises as a plain request inside
/// Codex's sandbox: only known fields set, and a command's `kind` a command.
fn plain_in_sandbox(method: &str, params: &Map<String, Value>) -> bool {
    let Some(known) = plain_fields(method) else {
        return false;
    };
    let set = |v: &Value| match v {
        Value::Null => false,
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        _ => true,
    };
    if params.iter().any(|(k, v)| {
        set(v) && !known.contains(&k.as_str()) && !(k == "availableDecisions" && plain_decisions(v))
    }) {
        return false;
    }
    matches!(str_at(params, "kind"), "" | "command")
}

/// `approvalPrompt()`: a server request's params as the permission prompt
/// the browser shows. `item` is the item the request is about, when canopy
/// has seen it: a file change's paths and diff arrive with the item.
pub fn approval_prompt(
    method: &str,
    params: &Map<String, Value>,
    item: Option<&Map<String, Value>>,
    root: &str,
) -> PermissionAsk {
    let reason = str_at(params, "reason");
    let why = (!reason.is_empty() && !ESCALATION.is_match(reason))
        .then(|| crate::js::slice_units(reason, 0, Some(500)));
    let mut prompt = approval_prompt_of(method, params, item, root, reason, why);
    let no_rule =
        if method == "item/commandExecution/requestApproval" && ESCALATION.is_match(reason) {
            Some("it asks to run outside codex's sandbox, which is granted one time at a time")
        } else if method == "execCommandApproval" || method == "applyPatchApproval" {
            Some("an older codex approval, which canopy cannot match a rule against")
        } else if plain_in_sandbox(method, params) {
            None
        } else {
            Some(NOT_PLAIN)
        };
    if let Some(n) = no_rule {
        prompt.no_rule = Some(n.to_string());
    }
    prompt
}

fn tail(lines: &[&str]) -> String {
    let joined = lines
        .iter()
        .filter(|l| !l.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("\n\n");
    crate::js::slice_units(&joined, 0, Some(DETAIL_CAP))
}

fn permission(tool: &str, title: String, detail: String, why: Option<String>) -> PermissionAsk {
    PermissionAsk {
        tool: tool.to_string(),
        title,
        detail,
        description: why,
        command: None,
        cwd: None,
        paths: None,
        no_rule: None,
    }
}

fn approval_prompt_of(
    method: &str,
    params: &Map<String, Value>,
    item: Option<&Map<String, Value>>,
    root: &str,
    reason: &str,
    why: Option<String>,
) -> PermissionAsk {
    use crate::actions::{describe_tool, tool_detail};
    match method {
        "item/commandExecution/requestApproval" | "execCommandApproval" => {
            let net = rec(params.get("networkApprovalContext"));
            if !str_at(&net, "host").is_empty() {
                let input = obj(
                    json!({ "host": str_at(&net, "host"), "protocol": str_at(&net, "protocol") }),
                );
                return permission(
                    "Network",
                    describe_tool("Network", &input, None),
                    tail(&[&tool_detail("Network", &input, None), reason]),
                    why,
                );
            }
            let command = match params.get("command") {
                Some(Value::Array(a)) => join_argv(a),
                _ => str_at(params, "command").to_string(),
            };
            let script = unwrap_shell(&command);
            let cwd = str_at(params, "cwd");
            let place = if !cwd.is_empty() && cwd != root {
                format!("in {cwd}")
            } else {
                String::new()
            };
            if str_at(params, "kind") == "writeStdin" {
                return permission(
                    "Bash",
                    format!("send input to {script}"),
                    tail(&[&script, &place, reason]),
                    why,
                );
            }
            let input = obj(json!({ "command": script }));
            let mut p = permission(
                "Bash",
                describe_tool("Bash", &input, None),
                tail(&[&tool_detail("Bash", &input, None), &place, reason]),
                why,
            );
            p.command = Some(script);
            p.cwd = nonempty(cwd);
            p
        }
        "item/fileChange/requestApproval" | "applyPatchApproval" => {
            let changes = if method == "applyPatchApproval" {
                legacy_changes(params.get("fileChanges"))
            } else {
                file_changes(item.unwrap_or(&Map::new()))
            };
            let input = changes_input(&changes);
            let paths: Vec<String> = changes.iter().flat_map(|c| c.paths()).collect();
            let grant = str_at(params, "grantRoot");
            let title = format!(
                "{}{}",
                describe_tool("Edit", &input, Some(root)),
                if grant.is_empty() {
                    String::new()
                } else {
                    format!(", and write access under {grant}")
                }
            );
            let also = if grant.is_empty() {
                String::new()
            } else {
                format!("also asks to write anywhere under {grant} for the rest of the run")
            };
            let mut p = permission(
                "Edit",
                title,
                tail(&[&tool_detail("Edit", &input, Some(root)), &also, reason]),
                why,
            );
            if !paths.is_empty() {
                p.paths = Some(paths);
            }
            p
        }
        "item/permissions/requestApproval" => {
            let perms = rec(params.get("permissions"));
            permission(
                "Permissions",
                crate::actions::describe_tool("Permissions", &perms, Some(root)),
                tail(&[
                    &crate::actions::tool_detail("Permissions", &perms, Some(root)),
                    reason,
                ]),
                why,
            )
        }
        _ => permission(
            method,
            method.to_string(),
            tail(&[&crate::jsjson::stringify_pretty(&Value::Object(
                params.clone(),
            ))]),
            None,
        ),
    }
}

static PLAIN_WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_@%+=:,./-]+$").unwrap());

/// The legacy approval's argv as one line, quoted where a word needs it.
fn join_argv(argv: &[Value]) -> String {
    argv.iter()
        .map(|a| crate::js::template(Some(a)))
        .map(|w| {
            if PLAIN_WORD.is_match(&w) {
                w
            } else {
                format!("'{}'", w.replace('\'', "'\"'\"'"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The legacy applyPatchApproval's `{path: FileChange}` map as changes.
fn legacy_changes(raw: Option<&Value>) -> Vec<crate::codexfold::FileChange> {
    let Some(map) = raw.and_then(Value::as_object) else {
        return vec![];
    };
    crate::js::keys(raw)
        .into_iter()
        .map(|path| {
            let o = rec(map.get(path.as_str()));
            let diff = match str_at(&o, "unified_diff") {
                "" => str_at(&o, "content"),
                d => d,
            };
            crate::codexfold::FileChange {
                path: path.clone(),
                kind: str_at(&o, "type").to_string(),
                move_path: nonempty(str_at(&o, "move_path")),
                diff: diff.to_string(),
            }
        })
        .collect()
}

/// `approvalFacts()`: what canopy's rules can judge an approval by.
pub fn approval_facts(
    method: &str,
    params: &Map<String, Value>,
    item: Option<&Map<String, Value>>,
) -> ApprovalFacts {
    if method == "item/commandExecution/requestApproval" {
        // a network prompt carries no command, and input for a running
        // program is not the command it runs
        if params
            .get("networkApprovalContext")
            .is_some_and(Value::is_object)
            || str_at(params, "kind") == "writeStdin"
        {
            return ApprovalFacts::Other;
        }
        return ApprovalFacts::Command {
            command: nonempty(str_at(params, "command")),
            cwd: nonempty(str_at(params, "cwd")),
        };
    }
    if method == "item/fileChange/requestApproval" {
        return ApprovalFacts::FileChange {
            paths: item.map(|i| file_changes(i).iter().flat_map(|c| c.paths()).collect()),
            grant_root: nonempty(str_at(params, "grantRoot")),
        };
    }
    ApprovalFacts::Other
}

/// `runsInside()`: a command's folder is inside the repo on disk too, not
/// only by its words. A folder that does not exist yet is judged by its
/// words.
pub fn runs_inside(facts: &ApprovalFacts, root: &str) -> bool {
    let ApprovalFacts::Command { cwd: Some(cwd), .. } = facts else {
        return true;
    };
    let abs = crate::pathx::resolve_from(root, cwd);
    let real = |p: &str| {
        std::fs::canonicalize(p)
            .ok()
            .map(|r| r.to_string_lossy().into_owned())
    };
    match (real(&abs), real(root)) {
        (Some(c), Some(r)) => within(&c, &r),
        _ => within(&abs, root),
    }
}

/// `escalationNote()`: the note a run gets the first time a command asks
/// to leave the sandbox.
pub fn escalation_note(method: &str, params: &Map<String, Value>) -> Option<String> {
    if method != "item/commandExecution/requestApproval"
        || !ESCALATION.is_match(str_at(params, "reason"))
    {
        return None;
    }
    Some("a command failed in codex's sandbox and asks to run outside it (in a container without user namespaces, that is every command); the job's rules still answer the ones they cover, and the rest ask you".into())
}

/// `approvalReply()`: the reply to an approval request. "allow all" is
/// `acceptForSession` where the request offers it; a deny while the run is
/// being stopped is `cancel`.
pub fn approval_reply(
    method: &str,
    params: &Map<String, Value>,
    a: &RunAnswer,
    stopping: bool,
) -> Value {
    let all = matches!(a, RunAnswer::AllowAll);
    let allow = all || matches!(a, RunAnswer::Allow { .. });
    match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            let session = match params.get("availableDecisions") {
                Some(Value::Array(offered)) => offered
                    .iter()
                    .any(|d| d.as_str() == Some("acceptForSession")),
                _ => true,
            };
            let decision = if all {
                if session {
                    "acceptForSession"
                } else {
                    "accept"
                }
            } else if allow {
                "accept"
            } else if stopping {
                "cancel"
            } else {
                "decline"
            };
            json!({ "decision": decision })
        }
        "item/permissions/requestApproval" => {
            if !allow {
                return json!({ "permissions": {}, "scope": "turn" });
            }
            // grant exactly what was asked for, nulls left out
            let asked = params.get("permissions").filter(|v| v.is_object());
            let mut granted = Map::new();
            if let Some(map) = asked.and_then(Value::as_object) {
                for k in crate::js::keys(asked) {
                    if let Some(v) = map.get(k.as_str()).filter(|v| !v.is_null()) {
                        granted.insert(k.clone(), v.clone());
                    }
                }
            }
            json!({ "permissions": granted, "scope": if all { "session" } else { "turn" } })
        }
        "execCommandApproval" | "applyPatchApproval" => {
            if all {
                json!({ "decision": "approved_for_session" })
            } else if allow {
                json!({ "decision": "approved" })
            } else if stopping {
                json!({ "decision": "abort" })
            } else {
                let rejection = match a {
                    RunAnswer::Deny { message: Some(m) } if !m.is_empty() => m.clone(),
                    _ => "The user declined this in canopy.".to_string(),
                };
                json!({ "decision": { "denied": { "rejection": rejection } } })
            }
        }
        _ => json!({}),
    }
}

/// `questionPrompt()`: `item/tool/requestUserInput` as a question prompt,
/// with each question's Codex id in the same order. A repeated text gets a
/// counter; a secret question says the answer will show.
pub fn question_prompt(params: &Map<String, Value>) -> (Vec<RunQuestion>, Vec<String>) {
    let mut questions = vec![];
    let mut ids = vec![];
    let mut seen: Vec<(String, u32)> = vec![];
    let raw = params
        .get("questions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for q in raw.iter().filter_map(Value::as_object) {
        let id = str_at(q, "id");
        if id.is_empty() {
            continue;
        }
        let mut text = [str_at(q, "question"), str_at(q, "header"), "?"]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or("?")
            .to_string();
        if q.get("isSecret") == Some(&Value::Bool(true)) {
            text.push_str(" (the answer will show in canopy's timeline)");
        }
        let n = match seen.iter_mut().find(|(t, _)| *t == text) {
            Some(slot) => {
                slot.1 += 1;
                slot.1
            }
            None => {
                seen.push((text.clone(), 1));
                1
            }
        };
        if n > 1 {
            text = format!("{text} ({n})");
        }
        let options = q
            .get("options")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_object)
                    .filter(|o| !str_at(o, "label").is_empty())
                    .map(|o| RunQuestionOption {
                        label: str_at(o, "label").to_string(),
                        description: str_at(o, "description").to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        questions.push(RunQuestion {
            question: text,
            header: str_at(q, "header").to_string(),
            options,
            multi_select: false,
        });
        ids.push(id.to_string());
    }
    (questions, ids)
}

/// The questions an agent message carries (`AsyncUserInputQuestion`: a
/// `title` and, when Codex offers choices, `options` as plain strings), as
/// a question prompt. A repeated title gets a counter, since answers come
/// back under the question's text.
pub fn message_questions(raw: &[Value]) -> Vec<RunQuestion> {
    let mut questions = vec![];
    let mut seen: Vec<&str> = vec![];
    for q in raw.iter().filter_map(Value::as_object) {
        let title = crate::pathx::js_trim(str_at(q, "title"));
        if title.is_empty() {
            continue;
        }
        seen.push(title);
        let n = seen.iter().filter(|t| **t == title).count();
        let options = q
            .get("options")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .filter(|label| !label.is_empty())
                    .map(|label| RunQuestionOption {
                        label: label.to_string(),
                        description: String::new(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        questions.push(RunQuestion {
            question: if n > 1 {
                format!("{title} ({n})")
            } else {
                title.to_string()
            },
            header: String::new(),
            options,
            multi_select: false,
        });
    }
    questions
}

/// The text a message's questions are answered with, steered into the
/// turn: the answer alone for one question, a line a question for several.
/// A closed set says so, in the words a closed request gets.
pub fn message_answer(questions: &[RunQuestion], a: &RunAnswer) -> String {
    let answers = match a {
        RunAnswer::Answers { answers } => answers,
        RunAnswer::Deny { message: Some(m) } if !crate::pathx::js_trim(m).is_empty() => {
            return m.clone();
        }
        _ => return DISMISSED.into(),
    };
    let given: Vec<(&str, &str)> = questions
        .iter()
        .filter_map(|q| {
            let said = crate::pathx::js_trim(answers.get(&q.question)?.as_str()?);
            (!said.is_empty()).then_some((q.question.as_str(), said))
        })
        .collect();
    match (questions.len(), given.as_slice()) {
        (_, []) => DISMISSED.into(),
        (1, [(_, said)]) => (*said).to_string(),
        _ => given
            .iter()
            .map(|(q, said)| format!("{q}: {said}"))
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// `questionReply()`: each question's answer under its id; a dismissed set
/// tells Codex so in every answer.
pub fn question_reply(questions: &[RunQuestion], ids: &[String], a: &RunAnswer) -> Value {
    let mut answers = Map::new();
    for (i, q) in questions.iter().enumerate() {
        let Some(id) = ids.get(i) else { continue };
        let given = match a {
            RunAnswer::Answers { answers } => answers
                .get(&q.question)
                .and_then(Value::as_str)
                .map(|s| crate::pathx::js_trim(s).to_string()),
            RunAnswer::Deny { message } => message.clone(),
            _ => None,
        };
        let given = given.filter(|g| !g.is_empty()).unwrap_or(DISMISSED.into());
        answers.insert(id.clone(), json!({ "answers": [given] }));
    }
    // an object's integer-like keys come first, as JavaScript orders them
    let whole = Value::Object(answers.clone());
    let mut ordered = Map::new();
    for k in crate::js::keys(Some(&whole)) {
        if let Some(v) = answers.get(k.as_str()) {
            ordered.insert(k.clone(), v.clone());
        }
    }
    json!({ "answers": ordered })
}

/* ---------- the driver ---------- */

/// Who canopy says it is in `initialize`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientInfo {
    pub name: String,
    pub title: String,
    pub version: String,
}

impl ClientInfo {
    /// canopy, at `version`
    pub fn canopy(version: &str) -> ClientInfo {
        ClientInfo {
            name: "canopy".into(),
            title: "canopy".into(),
            version: version.into(),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({ "name": self.name, "title": self.title, "version": self.version })
    }
}

/// `CodexOptions`.
#[derive(Clone, Default)]
pub struct CodexOptions {
    /// argv that starts codex, before `app-server`; the default is the
    /// codex binary on PATH
    pub command: Option<Vec<String>>,
    pub spawn: Option<SpawnFn>,
    /// who canopy says it is in `initialize`
    pub client: Option<ClientInfo>,
    /// from an interrupt or a polite close to a kill
    pub grace_ms: Option<u64>,
    /// let Codex ask questions outside plan mode (default on)
    pub ask_questions: Option<bool>,
    /// replaces the approval policy and sandbox the agent settings imply
    pub policy: Option<PolicyOverride>,
    /// the env the process starts from, in place of this process's own;
    /// tests hand in a clean one
    pub base_env: Option<Env>,
    /// awaited after each stdout line (`RpcOptions::drained`): settles once
    /// the server's hooks have heard every change that line made
    pub drained: Option<DrainFn>,
}

/// Notifications canopy never reads, left off the wire.
const QUIET: [&str; 7] = [
    "item/agentMessage/delta",
    "item/commandExecution/outputDelta",
    "item/fileChange/outputDelta",
    "item/reasoning/textDelta",
    "item/reasoning/summaryTextDelta",
    "item/reasoning/summaryPartAdded",
    "item/plan/delta",
];

const APPROVALS: [&str; 5] = [
    "item/commandExecution/requestApproval",
    "item/fileChange/requestApproval",
    "item/permissions/requestApproval",
    "execCommandApproval",
    "applyPatchApproval",
];

/// A completed turn, folded, kept while a steer is still out.
type Done = (Option<String>, RunResult, Option<String>);

/// What a parked prompt's answer goes to.
type Then = Box<dyn FnOnce(&mut St, RunAnswer) + Send>;

#[derive(Default)]
struct St {
    ctx: Option<Arc<RunCtx>>,
    rpc: Option<RpcClient>,
    fold: CodexFold,
    /// the running turn, from turn/start's answer or turn/started
    turn: Option<String>,
    /// the thread or the first turn is still being set up
    starting: bool,
    /// server requests the server cleared before canopy answered
    resolved: HashSet<String>,
    /// requests canopy is still deciding
    asking: HashSet<String>,
    /// questions that came as a message and still wait, by their key
    questions: HashSet<String>,
    /// the last turn that completed
    ended: Option<String>,
    /// a stop came while a turn ran or the thread was being set up
    interrupting: bool,
    /// the grace timer ended a process canopy had asked to go
    grace_killed: bool,
    timer: Option<u64>,
    timer_seq: u64,
    /// why canopy killed the process itself
    failure: Option<String>,
    /// the run has had its note about commands leaving the sandbox
    escalated: bool,
    /// the running turn's finished commands and file changes
    tool_calls: i64,
    /// why canopy interrupted the running turn itself
    capped: Option<String>,
    /// a person's messages for the next turn
    next: Vec<String>,
    /// `turn/steer` requests still out
    steering: u32,
    /// the completion that waited for those requests
    parked: Option<Done>,
    /// a person stopped the running turn
    cut: bool,
    /// the model the next `turn/start` names
    next_model: Option<String>,
    /// `stop` has run
    stop_called: bool,
}

struct Shared {
    opts: CodexOptions,
    st: Mutex<St>,
    /// `stop` has run: a prompt its stop answered may reply now
    stop_seen: Notify,
}

/// Why opening the thread failed.
enum OpenErr {
    Rpc(RpcFail),
    Plain(String),
}

impl OpenErr {
    fn closed(&self) -> bool {
        matches!(self, OpenErr::Rpc(e) if e.closed())
    }
    fn message(&self) -> String {
        match self {
            OpenErr::Rpc(e) => e.message(),
            OpenErr::Plain(m) => m.clone(),
        }
    }
}

/// `CodexDriver`.
pub struct CodexDriver {
    me: Arc<Shared>,
}

impl CodexDriver {
    pub fn new(opts: CodexOptions) -> CodexDriver {
        CodexDriver {
            me: Arc::new(Shared {
                opts,
                st: Mutex::new(St::default()),
                stop_seen: Notify::new(),
            }),
        }
    }
}

impl Default for CodexDriver {
    fn default() -> Self {
        Self::new(CodexOptions::default())
    }
}

fn interrupt_params(thread: &str, turn: &str) -> Option<Value> {
    Some(json!({ "threadId": thread, "turnId": turn }))
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, St> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Spawns the server and sends `initialize`; the rest of the thread's
    /// setup runs on a task once it answers.
    fn open(self: &Arc<Self>, message: String) {
        let mut st = self.lock();
        let Some(ctx) = st.ctx.clone() else { return };
        // the stage runner starts programs by bare name, out of its own PATH
        let command: Vec<String> = if ctx.spawn.is_some() {
            vec!["codex".into()]
        } else if let Some(c) = self.opts.command.clone().filter(|c| !c.is_empty()) {
            c
        } else {
            vec![codex_binary().unwrap_or_else(|| "codex".into())]
        };
        let base: Env = self
            .opts
            .base_env
            .clone()
            .unwrap_or_else(|| std::env::vars().collect());
        let env = spawn_env(
            &ctx.env,
            ctx.stage,
            ctx.spawn.is_some(),
            ctx.pass.as_ref(),
            &base,
        );
        // a seed codex trusts would have its own .codex/ config read
        if ctx.stage && ctx.spawn.is_none() {
            let home = env
                .iter()
                .find(|(k, _)| k == "CODEX_HOME")
                .map(|(_, v)| v.clone())
                .unwrap_or_else(|| {
                    crate::pathx::join(&std::env::var("HOME").unwrap_or_default(), ".codex")
                });
            let _ = crate::codextrust::sweep_codex_trust(&home, &crate::pathx::dirname(&ctx.cwd));
        }
        let mut argv = command;
        argv.extend(app_server_args(
            agent_str(&ctx.agent, "extra"),
            ctx.spec.mcp_server.as_ref(),
        ));
        let spawn: SpawnFn = ctx
            .spawn
            .clone()
            .or_else(|| self.opts.spawn.clone())
            .unwrap_or_else(|| Arc::new(plain_spawn));
        let started = match spawn(&argv, &ctx.cwd, &env) {
            Ok(p) => p,
            Err(e) => {
                drop(st);
                ctx.exited(DriveExit {
                    code: None,
                    stderr: String::new(),
                    error: Some(format!("could not start codex: {e}")),
                });
                return;
            }
        };
        let proc = match &ctx.track {
            Some(t) => t(started),
            None => started,
        };
        let tap: WireTap = {
            let c = ctx.clone();
            Arc::new(move |d, l| c.wire(d, l))
        };
        let rpc = RpcClient::new(
            proc,
            RpcOptions {
                tap: Some(tap),
                drained: self.opts.drained.clone(),
                ..Default::default()
            },
        );
        st.rpc = Some(rpc.clone());
        let me = self.clone();
        rpc.on_notification(Arc::new(move |method, params| {
            me.notified(method, rec(params.as_ref()));
            Ok(())
        }));
        let me = self.clone();
        rpc.on_request(Arc::new(move |req| {
            me.requested(req);
            Ok(())
        }));
        let me = self.clone();
        rpc.on_done(Box::new(move |exit| me.gone(exit)));
        rpc.start();
        if st.interrupting {
            rpc.kill();
            return;
        }
        st.starting = true;
        let client = self
            .opts
            .client
            .clone()
            .unwrap_or_else(|| ClientInfo::canopy("0"));
        let init = rpc.request(
            "initialize",
            Some(json!({
                "clientInfo": client.to_json(),
                "capabilities": { "experimentalApi": false, "optOutNotificationMethods": QUIET },
            })),
        );
        drop(st);
        let me = self.clone();
        tokio::spawn(async move { me.opened(init, message).await });
    }

    async fn opened(self: Arc<Self>, init: BoxFut<Result<Value, RpcFail>>, message: String) {
        let init = match init.await {
            Ok(v) => v,
            Err(e) => return self.start_failed(OpenErr::Rpc(e)),
        };
        let (rpc, ctx, asked) = {
            let st = self.lock();
            let (Some(rpc), Some(ctx)) = (st.rpc.clone(), st.ctx.clone()) else {
                return;
            };
            rpc.notify("initialized", None);
            let version = codex_version(str_at(&rec(Some(&init)), "userAgent"));
            if let Some(warn) = version_note(version.as_deref()) {
                ctx.note(&warn);
            }
            // a fork (FR-043 plan 3): thread/fork takes thread/start's
            // params and the thread to fork, and answers in the same shape
            let fork = ctx
                .spec
                .resume
                .clone()
                .filter(|r| ctx.spec.fork && !r.is_empty());
            let mut params = Map::new();
            if let Some(f) = &fork {
                params.insert("threadId".into(), Value::String(f.clone()));
            }
            params.extend(thread_params(
                &ctx.cwd,
                &ctx.agent,
                &ThreadOptions {
                    ask_questions: self.opts.ask_questions.unwrap_or(true),
                    rules: ctx.spec.allowed_tools.clone(),
                    policy: self.opts.policy.clone(),
                    env: ctx.env.clone(),
                },
            ));
            let method = if fork.is_some() {
                "thread/fork"
            } else {
                "thread/start"
            };
            let asked = rpc.request(method, Some(Value::Object(params)));
            (rpc, ctx, asked)
        };
        let started = match asked.await {
            Ok(v) => rec(Some(&v)),
            Err(e) => return self.start_failed(OpenErr::Rpc(e)),
        };
        let mut st = self.lock();
        let id = codex_thread(&mut st.fold, &started);
        if id.is_empty() {
            drop(st);
            return self.start_failed(OpenErr::Plain(
                "codex started a thread without an id".into(),
            ));
        }
        ctx.session(&id);
        if st.interrupting {
            rpc.kill();
            return;
        }
        self.send(&mut st, message, true);
    }

    fn start_failed(&self, e: OpenErr) {
        let mut st = self.lock();
        st.starting = false;
        Self::fail(&mut st, e, "could not start the codex thread");
    }

    /// One message as a turn: `turn/start` goes at once, its answer is
    /// read on a task. The first one's failure fails the run; a later one
    /// in a chat is a failed reply, and in a job fails the job.
    fn send(self: &Arc<Self>, st: &mut St, text: String, first: bool) {
        let (Some(rpc), Some(ctx), Some(thread)) =
            (st.rpc.clone(), st.ctx.clone(), st.fold.thread.clone())
        else {
            return;
        };
        codex_turn(&mut st.fold, crate::types::now_ms());
        st.tool_calls = 0;
        st.capped = None;
        let model = st.next_model.take();
        let mut params = turn_params(&thread, &text, &ctx.agent);
        if let Some(m) = model {
            params.insert("model".into(), Value::String(m));
        }
        let asked = rpc.request("turn/start", Some(Value::Object(params)));
        let me = self.clone();
        tokio::spawn(async move {
            let r = asked.await;
            let mut st = me.lock();
            match r {
                Ok(v) => {
                    // turn/started may have said so already, and
                    // turn/completed may have been handled first
                    let id = nonempty(str_at(&rec(rec(Some(&v)).get("turn")), "id"));
                    if id != st.ended && st.turn.is_none() {
                        st.turn = id;
                    }
                    st.starting = false;
                    if st.interrupting
                        && let Some(turn) = st.turn.clone()
                    {
                        drop(rpc.request("turn/interrupt", interrupt_params(&thread, &turn)));
                        me.kill_later(&mut st);
                    }
                }
                Err(e) => {
                    st.starting = false;
                    if first || e.closed() {
                        Self::fail(&mut st, OpenErr::Rpc(e), "codex refused the message");
                        return;
                    }
                    let turns = st.fold.turns;
                    ctx.result(
                        RunResult {
                            text: String::new(),
                            cost_usd: Some(NO_COST),
                            duration_ms: 0.0,
                            turns,
                            ..Default::default()
                        },
                        Some(format!("codex refused the message: {}", e.message())),
                    );
                    // the job ended on that result; left open, the server
                    // would never exit
                    if !ctx.chat() {
                        me.close(&mut st);
                    }
                }
            }
        });
    }

    /// A failure canopy found itself: the process goes, and its exit
    /// reports the failure with what stderr said.
    fn fail(st: &mut St, err: OpenErr, what: &str) {
        if err.closed() {
            return;
        }
        if !st.interrupting {
            st.failure = Some(format!("{what}: {}", err.message()));
        }
        if let Some(rpc) = &st.rpc {
            rpc.kill();
        }
    }

    fn gone(&self, exit: crate::codexrpc::RpcExit) {
        let (ctx, code, failure) = {
            let mut st = self.lock();
            st.timer = None;
            st.turn = None;
            // a process told to go that lingered past the grace went as asked
            let code = if st.grace_killed { Some(0) } else { exit.code };
            (st.ctx.clone(), code, st.failure.clone())
        };
        if let Some(ctx) = ctx {
            ctx.exited(DriveExit {
                code,
                stderr: exit.stderr,
                error: failure,
            });
        }
    }

    /// Stdin closed: the server exits on its own. The kill is for one that
    /// does not.
    fn close(self: &Arc<Self>, st: &mut St) {
        if let Some(rpc) = &st.rpc {
            rpc.end();
        }
        self.kill_later(st);
    }

    fn kill_later(self: &Arc<Self>, st: &mut St) {
        if st.timer.is_some() {
            return;
        }
        let Some(rpc) = st.rpc.clone() else { return };
        if rpc.closed() {
            return;
        }
        st.timer_seq += 1;
        let mine = st.timer_seq;
        st.timer = Some(mine);
        let ms = self.opts.grace_ms.unwrap_or(GRACE_MS);
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            let mut st = me.lock();
            if st.timer != Some(mine) {
                return;
            }
            st.grace_killed = !st.interrupting;
            rpc.kill();
        });
    }

    fn notified(self: &Arc<Self>, method: &str, params: Map<String, Value>) {
        let mut st = self.lock();
        let Some(ctx) = st.ctx.clone() else { return };
        // a request is parked whichever thread sent it, so its clearing is
        // heard from any thread: request ids are the connection's
        if method == "serverRequest/resolved" {
            let key = crate::js::template(params.get("requestId"));
            if st.asking.contains(&key) {
                st.resolved.insert(key.clone());
                ctx.withdraw(&key);
            }
            return;
        }
        // notifications for another thread (a sub-agent's) are not this run's
        if !own_thread(&st.fold, &params) {
            return;
        }
        if method == "turn/started" {
            if let Some(id) = nonempty(str_at(&rec(params.get("turn")), "id")) {
                st.turn = Some(id);
            }
            return;
        }
        let folded = fold_codex(
            &mut st.fold,
            method,
            &params,
            &mut CtxOut(&ctx),
            crate::types::now_ms(),
        );
        match folded {
            Some(CodexFolded::Counted) => self.counted(&mut st, &ctx),
            Some(CodexFolded::Asked { item, questions }) => {
                self.asked(&mut st, &ctx, &item, &questions);
            }
            Some(CodexFolded::Completed {
                turn,
                result,
                problem,
            }) => self.completed(&mut st, (turn, result, problem)),
            None => {}
        }
    }

    /// Codex has no turn limit of its own: each finished command or file
    /// change counts as one against a job's `maxTurns`, and a turn past it
    /// is interrupted, its result failing in words.
    fn counted(&self, st: &mut St, ctx: &RunCtx) {
        let max = ctx.spec.max_turns;
        st.tool_calls += 1;
        if max <= 0 || st.tool_calls <= max || st.capped.is_some() || st.interrupting {
            return;
        }
        st.capped = Some(format!(
            "stopped after {} commands and file changes without finishing (the limit is {max})",
            st.tool_calls
        ));
        ctx.note(&format!(
            "reached the limit of {max} commands and file changes for one turn; interrupting codex"
        ));
        if let (Some(rpc), Some(thread), Some(turn)) = (&st.rpc, &st.fold.thread, &st.turn) {
            drop(rpc.request("turn/interrupt", interrupt_params(thread, turn)));
        }
    }

    /// A completed turn, folded: its result is the run's unless canopy's
    /// own stop interrupted it.
    fn completed(self: &Arc<Self>, st: &mut St, done: Done) {
        let Some(ctx) = st.ctx.clone() else { return };
        let (turn, result, problem) = done;
        st.ended = turn.clone();
        st.turn = None;
        // a question the turn ended without hearing: its message stays in
        // the timeline, and an answer now is the chat's next message
        Self::drop_questions(st, &ctx);
        if st.interrupting {
            // the stop's own interrupt: the process goes, and its exit is the stop
            self.close(st);
            return;
        }
        if st.steering > 0 {
            // a steer still out may come back refused, and then it is the next turn
            st.parked = Some((turn, result, problem));
            return;
        }
        let cut = std::mem::take(&mut st.cut);
        let chat = ctx.chat();
        if !st.next.is_empty() {
            let text = std::mem::take(&mut st.next).join("\n\n");
            self.send(st, text, false);
            return;
        }
        if cut {
            ctx.result(result, (!chat).then(|| "interrupted".to_string()));
            if !chat {
                self.close(st);
            }
            return;
        }
        let problem = if problem.is_some() && st.capped.is_some() {
            st.capped.clone()
        } else {
            problem
        };
        ctx.result(result, problem);
        // a job is one turn; a chat keeps the thread for the next message
        if !chat {
            self.close(st);
        }
    }

    /// A question that came as a message: the run parks on it as it does
    /// on `item/tool/requestUserInput`, and the answer goes into the turn
    /// as a steer, which wakes Codex from the sleep it waits in.
    fn asked(self: &Arc<Self>, st: &mut St, ctx: &Arc<RunCtx>, item: &str, raw: &[Value]) {
        let questions = message_questions(raw);
        let key = format!("message:{item}");
        if questions.is_empty() || st.interrupting || !st.questions.insert(key.clone()) {
            return;
        }
        let me = self.clone();
        let mine = key.clone();
        let shown = PromptInput::Question {
            questions: questions.clone(),
        };
        self.ask(
            st,
            ctx,
            shown,
            key,
            None,
            Box::new(move |st: &mut St, a: RunAnswer| {
                st.questions.remove(&mine);
                // a stop answers every prompt; its interrupt is what Codex hears
                if st.interrupting || st.turn.is_none() {
                    return;
                }
                me.steer_in(st, &message_answer(&questions, &a));
            }),
        );
    }

    /// Takes back the questions still waiting: their turn has ended, or the
    /// person's own message has answered them.
    fn drop_questions(st: &mut St, ctx: &RunCtx) {
        for key in std::mem::take(&mut st.questions) {
            st.resolved.insert(key.clone());
            ctx.withdraw(&key);
        }
    }

    /// `text` into the running turn: `turn/steer`. When the turn has ended
    /// first, or takes no steer, or the person has just stopped it, the
    /// text is the next turn instead.
    fn steer_in(self: &Arc<Self>, st: &mut St, text: &str) -> bool {
        let (Some(ctx), Some(rpc), Some(thread)) =
            (st.ctx.clone(), st.rpc.clone(), st.fold.thread.clone())
        else {
            return false;
        };
        if rpc.closed() || st.interrupting || !ctx.status().active() {
            return false;
        }
        let turn = match st.turn.clone() {
            Some(t) if !st.cut => t,
            _ => {
                st.next.push(text.to_string());
                return true;
            }
        };
        st.steering += 1;
        let asked = rpc.request(
            "turn/steer",
            Some(json!({
                "threadId": thread,
                "input": message_input(text),
                "expectedTurnId": turn,
            })),
        );
        let me = self.clone();
        let text = text.to_string();
        tokio::spawn(async move {
            let r = asked.await;
            let mut st = me.lock();
            if r.is_err() {
                st.next.push(text);
            }
            st.steering -= 1;
            if st.steering == 0
                && let Some(parked) = st.parked.take()
            {
                me.completed(&mut st, parked);
            }
        });
        true
    }

    fn requested(self: &Arc<Self>, req: RpcRequest) {
        let mut st = self.lock();
        let (Some(rpc), Some(ctx)) = (st.rpc.clone(), st.ctx.clone()) else {
            return;
        };
        let params = rec(req.params.as_ref());
        let key = crate::js::template(Some(&req.id));
        let method = req.method.clone();
        let id = req.id.clone();
        if APPROVALS.contains(&method.as_str()) {
            let item = st.fold.items.get(str_at(&params, "itemId")).cloned();
            let escalation = if st.escalated {
                None
            } else {
                escalation_note(&method, &params)
            };
            if let Some(n) = escalation {
                st.escalated = true;
                ctx.note(&n);
            }
            let facts = approval_facts(&method, &params, item.as_ref());
            if auto_answer(&ctx.spec.allowed_tools, &facts, &ctx.cwd)
                && runs_inside(&facts, &ctx.cwd)
            {
                rpc.reply(
                    &id,
                    approval_reply(&method, &params, &RunAnswer::allow(), false),
                );
                return;
            }
            let prompt = approval_prompt(&method, &params, item.as_ref(), &ctx.cwd);
            self.ask(
                &mut st,
                &ctx,
                PromptInput::Permission(prompt),
                key,
                Some(facts),
                Box::new(move |st: &mut St, a: RunAnswer| {
                    let stopping = st.interrupting;
                    rpc.reply(&id, approval_reply(&method, &params, &a, stopping));
                }),
            );
            return;
        }
        match method.as_str() {
            "item/tool/requestUserInput" => {
                let (questions, ids) = question_prompt(&params);
                if questions.is_empty() {
                    rpc.reply(&id, json!({ "answers": {} }));
                    return;
                }
                let shown = PromptInput::Question {
                    questions: questions.clone(),
                };
                self.ask(
                    &mut st,
                    &ctx,
                    shown,
                    key,
                    None,
                    Box::new(move |_st: &mut St, a: RunAnswer| {
                        rpc.reply(&id, question_reply(&questions, &ids, &a));
                    }),
                );
            }
            "mcpServer/elicitation/request" => {
                // a form or a link from an MCP server: canopy has no way to show one
                let server = match str_at(&params, "serverName") {
                    "" => "an MCP server",
                    s => s,
                };
                ctx.note(&format!(
                    "declined {server}'s request for input: canopy cannot show it"
                ));
                rpc.reply(
                    &id,
                    json!({ "action": "decline", "content": null, "_meta": null }),
                );
            }
            other => rpc.reply_error(&id, -32601, &format!("canopy does not handle {other}")),
        }
    }

    /// Parks the run on a prompt now; the answer is handed to `then` on a
    /// task, unless the server cleared the request first.
    fn ask(
        self: &Arc<Self>,
        st: &mut St,
        ctx: &Arc<RunCtx>,
        prompt: PromptInput,
        key: String,
        facts: Option<ApprovalFacts>,
        then: Then,
    ) {
        st.asking.insert(key.clone());
        let asked = ctx.ask(prompt, &key, facts);
        let me = self.clone();
        let ctx = ctx.clone();
        tokio::spawn(async move {
            let a = asked.await;
            me.after_stop(&ctx).await;
            let mut st = me.lock();
            let cleared = st.resolved.contains(&key);
            st.asking.remove(&key);
            st.resolved.remove(&key);
            if !cleared {
                then(&mut st, a);
            }
        });
    }

    /// A prompt the runner's stop answered waits for `stop` itself, as the
    /// TypeScript's continuation runs after the stop's synchronous call.
    async fn after_stop(&self, ctx: &RunCtx) {
        if !ctx.lock().stopping {
            return;
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        loop {
            let seen = self.stop_seen.notified();
            tokio::pin!(seen);
            seen.as_mut().enable();
            if self.lock().stop_called {
                return;
            }
            if tokio::time::timeout_at(deadline, seen).await.is_err() {
                return;
            }
        }
    }
}

impl RunDriver for CodexDriver {
    fn harness(&self) -> &'static str {
        "codex"
    }

    fn label(&self) -> &'static str {
        "Codex"
    }

    fn caps(&self) -> DriverCaps {
        DriverCaps {
            nudge: false,
            steer: true,
            interrupt: true,
            model: true,
        }
    }

    fn check(&self) -> Option<String> {
        if self.me.opts.command.as_ref().is_some_and(|c| !c.is_empty()) {
            return None;
        }
        codex_binary()
            .is_none()
            .then(|| "the codex CLI is not on PATH; install Codex and sign in first".into())
    }

    fn start(&self, ctx: Arc<RunCtx>, message: String) {
        {
            let mut st = self.me.lock();
            st.fold = codex_fold(&ctx.cwd);
            st.ctx = Some(ctx);
        }
        self.me.open(message);
    }

    fn say(&self, text: String) {
        let mut st = self.me.lock();
        self.me.send(&mut st, text, false);
    }

    /// A person's message into the running turn (`steer_in`). It is also
    /// their answer to a question still waiting, so that prompt goes.
    fn steer(&self, text: &str) -> bool {
        let mut st = self.me.lock();
        let sent = self.me.steer_in(&mut st, text);
        if sent && let Some(ctx) = st.ctx.clone() {
            Shared::drop_questions(&mut st, &ctx);
        }
        sent
    }

    /// Stops the running turn and keeps the thread (`turn/interrupt`).
    fn interrupt(&self) -> bool {
        let mut st = self.me.lock();
        let (Some(_), Some(rpc), Some(thread), Some(turn)) = (
            st.ctx.clone(),
            st.rpc.clone(),
            st.fold.thread.clone(),
            st.turn.clone(),
        ) else {
            return false;
        };
        if rpc.closed() || st.interrupting {
            return false;
        }
        st.cut = true;
        drop(rpc.request("turn/interrupt", interrupt_params(&thread, &turn)));
        true
    }

    /// Another model from the next turn on; Codex's configured default has
    /// no name to go back to by.
    fn model(&self, model: String) -> BoxFut<Option<String>> {
        let why = if model == "default" {
            Some("Codex has no name for its configured default; pick a model by its name".into())
        } else {
            let mut st = self.me.lock();
            let open = st.rpc.as_ref().is_some_and(|r| !r.closed()) && st.fold.thread.is_some();
            if open {
                st.next_model = Some(model);
                None
            } else {
                Some("its thread is not open".into())
            }
        };
        Box::pin(async move { why })
    }

    fn stop(&self) {
        let mut st = self.me.lock();
        match st.rpc.clone() {
            // still spawning: open() sees this and goes no further
            None => st.interrupting = true,
            Some(rpc) if st.turn.is_some() || st.starting => {
                st.interrupting = true;
                match (st.turn.clone(), st.fold.thread.clone()) {
                    (Some(turn), Some(thread)) => {
                        drop(rpc.request("turn/interrupt", interrupt_params(&thread, &turn)));
                        self.me.kill_later(&mut st);
                    }
                    // nothing to interrupt yet: the thread is still being set up
                    _ => rpc.kill(),
                }
            }
            // a chat between turns: close stdin and let the server exit
            Some(_) => self.me.close(&mut st),
        }
        st.stop_called = true;
        drop(st);
        self.me.stop_seen.notify_waiters();
    }
}

#[cfg(test)]
mod tests;
