//! The harness table's pure half (`src/core/harness.ts`): each agent CLI's
//! binary, the models and efforts it takes, and the checks that keep a
//! value from another harness off a command line, and the argv builders
//! (`agentArgs`, `agentArgv`, `resumeArgv`, `continueArgv`,
//! `resumeKindArgv`, `splitArgs`, `withProviderFile`) that the openers,
//! herdr, the shells and a run's print-mode line (`claudedrive.rs`) read.
//! An `AgentLaunch` is the settings Value with its folders and resolved
//! provider file passed beside it.

use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/// every harness, in the TS's order
pub const HARNESSES: [&str; 3] = ["claude", "codex", "antigravity"];

/// claude's models, which are also the names no open list may take
pub const AGENT_MODELS: [&str; 5] = ["default", "fable", "opus", "sonnet", "haiku"];

pub struct HarnessInfo {
    pub id: &'static str,
    /// the word the UI and the error messages use
    pub label: &'static str,
    /// the binary on PATH
    pub binary: &'static str,
    /// the models the form offers; for a closed list the only ones taken
    pub models: &'static [&'static str],
    /// whether a plain name outside `models` is taken
    pub open_models: bool,
    /// the efforts it takes, "default" first
    pub efforts: &'static [&'static str],
}

const CLAUDE: HarnessInfo = HarnessInfo {
    id: "claude",
    label: "claude",
    binary: "claude",
    models: &AGENT_MODELS,
    open_models: false,
    efforts: &["default", "low", "medium", "high", "xhigh", "max"],
};

const CODEX: HarnessInfo = HarnessInfo {
    id: "codex",
    label: "codex",
    binary: "codex",
    models: &[
        "default",
        "gpt-6-astra",
        "gpt-6-sol",
        "gpt-6-luna",
        "gpt-5.6-sol",
        "gpt-5.6-terra",
        "gpt-5.6-luna",
        "gpt-5.5",
    ],
    open_models: true,
    efforts: &["default", "low", "medium", "high", "xhigh", "max", "ultra"],
};

const ANTIGRAVITY: HarnessInfo = HarnessInfo {
    id: "antigravity",
    label: "antigravity",
    binary: "agy",
    models: &["default"],
    open_models: true,
    efforts: &["default", "low", "medium", "high", "xhigh", "max"],
};

pub fn is_harness(v: &str) -> bool {
    HARNESSES.contains(&v)
}

/// The table entry for a harness id; None for a word that is not one.
pub fn harness(h: &str) -> Option<&'static HarnessInfo> {
    match h {
        "claude" => Some(&CLAUDE),
        "codex" => Some(&CODEX),
        "antigravity" => Some(&ANTIGRAVITY),
        _ => None,
    }
}

static MODEL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._:/-]{0,79}$").unwrap());
pub static PROVIDER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9_-]{0,63}$").unwrap());

/// Whether `h` takes this model: "default" always, a listed one, or for an
/// open list a plain name that is none of claude's.
pub fn takes_model(h: &str, model: &str) -> bool {
    if model == "default" {
        return true;
    }
    let Some(info) = harness(h) else { return false };
    if info.models.contains(&model) {
        return true;
    }
    if !info.open_models || AGENT_MODELS.contains(&model) {
        return false;
    }
    MODEL_RE.is_match(model)
}

pub fn takes_effort(h: &str, effort: &str) -> bool {
    harness(h).is_some_and(|i| i.efforts.contains(&effort))
}

/// A configured provider id: never antigravity's, never "default".
pub fn takes_provider(h: &str, provider: &str) -> bool {
    is_harness(h) && h != "antigravity" && provider != "default" && PROVIDER_RE.is_match(provider)
}

/// The harnesses whose binary `has` finds (`presentHarnesses`).
pub fn present_harnesses(has: impl Fn(&str) -> bool) -> Vec<&'static str> {
    HARNESSES
        .into_iter()
        .filter(|h| harness(h).is_some_and(|i| has(i.binary)))
        .collect()
}

/// `ENV_NAME`: a variable name codex's policy table takes.
static ENV_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").unwrap());

/// `tomlString()`: a TOML basic string, for a codex `-c` value.
pub fn toml_string(v: &str) -> String {
    let mut out = String::from("\"");
    for c in v.chars() {
        if c == '\\' || c == '"' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// A string field of the settings, "default" when it is not one.
fn setting<'a>(agent: &'a Value, key: &str) -> &'a str {
    agent.get(key).and_then(Value::as_str).unwrap_or("default")
}

/// `withProviderFile()`: the settings file a Claude provider resolves to
/// in `providers`, this machine's folder of them; None for an agent that
/// starts on another host (no folder), for codex (its id stays its own
/// config's) and for an id the table does not take.
pub fn with_provider_file(agent: &Value, providers: Option<&str>) -> Option<String> {
    let providers = providers?;
    let provider = agent.get("provider").and_then(Value::as_str)?;
    (setting(agent, "harness") == "claude" && takes_provider("claude", provider))
        .then(|| format!("{providers}/{provider}.json"))
}

/// `splitArgs()`: the extra-flags box split the way a shell would, on
/// JavaScript's whitespace, with single or double quotes holding a word
/// together. Quotes are removed; an unclosed quote runs to the end.
pub fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    for ch in s.chars() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                word.push(ch);
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            in_word = true;
            continue;
        }
        if crate::pathx::js_ws(ch) {
            if in_word {
                out.push(std::mem::take(&mut word));
            }
            word.clear();
            in_word = false;
            continue;
        }
        word.push(ch);
        in_word = true;
    }
    if in_word {
        out.push(word);
    }
    out
}

fn sv(xs: &[&str]) -> Vec<String> {
    xs.iter().map(|s| s.to_string()).collect()
}

/// The harness the settings name, claude when they name none it knows.
fn info_of(agent: &Value) -> &'static HarnessInfo {
    harness(setting(agent, "harness")).unwrap_or(&CLAUDE)
}

fn model_args(h: &HarnessInfo, m: &str) -> Vec<String> {
    match (h.id, m) {
        (_, "default") => vec![],
        ("codex", m) => sv(&["-m", m]),
        (_, m) => sv(&["--model", m]),
    }
}

fn provider_args(h: &HarnessInfo, provider: Option<&str>, file: Option<&str>) -> Vec<String> {
    let Some(p) = provider else { return vec![] };
    match h.id {
        "claude" => match file {
            Some(f) if !f.is_empty() && takes_provider("claude", p) => sv(&["--settings", f]),
            _ => vec![],
        },
        "codex" if takes_provider("codex", p) => {
            vec!["-c".into(), format!("model_provider={}", toml_string(p))]
        }
        _ => vec![],
    }
}

fn effort_args(h: &HarnessInfo, e: &str) -> Vec<String> {
    match (h.id, e) {
        (_, "default") => vec![],
        ("codex", e) => vec!["-c".into(), format!("model_reasoning_effort={e}")],
        (_, e) => sv(&["--effort", e]),
    }
}

fn permission_args(h: &HarnessInfo, yolo: bool) -> Vec<String> {
    match (h.id, yolo) {
        ("codex", true) => sv(&["--dangerously-bypass-approvals-and-sandbox"]),
        ("codex", false) => sv(&["-a", "on-request", "-s", "workspace-write"]),
        (_, true) => sv(&["--dangerously-skip-permissions"]),
        (_, false) => vec![],
    }
}

/// what the harness takes on every line canopy writes for it
fn always(h: &HarnessInfo) -> Vec<String> {
    if h.id == "codex" {
        sv(&["--no-daemon"])
    } else {
        vec![]
    }
}

/// The flags that hand `env` to the commands the agent runs: codex's
/// policy `set` table, each variable a plain name with no control
/// character, the shell's own token as a reference the typed line's shell
/// expands; nothing for a harness whose commands inherit the shell's env.
fn env_args(h: &HarnessInfo, env: &[(String, String)]) -> Vec<String> {
    if h.id != "codex" {
        return vec![];
    }
    env.iter()
        .filter(|(k, v)| ENV_NAME.is_match(k) && !v.encode_utf16().any(|c| c < 0x20))
        .flat_map(|(k, v)| {
            if k == "CANOPY_TOKEN" && v == crate::host::TOKEN_REF {
                vec!["-c".to_string(), crate::host::TOKEN_SET_WORD.clone()]
            } else {
                vec![
                    "-c".to_string(),
                    format!("shell_environment_policy.set.{k}={}", toml_string(v)),
                ]
            }
        })
        .collect()
}

/// `agentArgs()`: the flags an interactive agent gets for these settings,
/// in the harness's own spelling: model, provider, effort, permissions,
/// what it always takes, the environment its commands are to see, the
/// extra flags as typed, then the launch's folders, one `--add-dir` each
/// (claude's `--add-dir` takes every plain word after it, so they go last).
pub fn agent_args(
    agent: &Value,
    dirs: &[String],
    provider_file: Option<&str>,
    env: &[(String, String)],
) -> Vec<String> {
    let h = info_of(agent);
    let yolo = crate::js::truthy(agent.get("yolo"));
    let extra = agent.get("extra").and_then(Value::as_str).unwrap_or("");
    let provider = agent.get("provider").and_then(Value::as_str);
    let mut out = model_args(h, setting(agent, "model"));
    out.extend(provider_args(h, provider, provider_file));
    out.extend(effort_args(h, setting(agent, "effort")));
    out.extend(permission_args(h, yolo));
    out.extend(always(h));
    out.extend(env_args(h, env));
    out.extend(split_args(extra));
    for d in dirs {
        out.push("--add-dir".into());
        out.push(d.clone());
    }
    out
}

/// `agentArgv()`: the binary, then `agent_args`.
pub fn agent_argv(
    agent: &Value,
    dirs: &[String],
    provider_file: Option<&str>,
    env: &[(String, String)],
) -> Vec<String> {
    let mut out = vec![info_of(agent).binary.to_string()];
    out.extend(agent_args(agent, dirs, provider_file, env));
    out
}

/// A harness's argv that picks conversation `session` back up after
/// `flags`: claude and agy after the flags, codex's subcommand ahead.
fn resume_with(h: &HarnessInfo, flags: Vec<String>, session: &str) -> Vec<String> {
    let mut out = vec![h.binary.to_string()];
    match h.id {
        "codex" => {
            out.push("resume".into());
            out.extend(flags);
            out.push(session.into());
        }
        "antigravity" => {
            out.extend(flags);
            out.extend(["--conversation".to_string(), session.to_string()]);
        }
        _ => {
            out.extend(flags);
            out.extend(["--resume".to_string(), session.to_string()]);
        }
    }
    out
}

/// `resumeArgv()`: the argv that picks conversation `session` back up with
/// these settings.
pub fn resume_argv(
    agent: &Value,
    dirs: &[String],
    provider_file: Option<&str>,
    session: &str,
    env: &[(String, String)],
) -> Vec<String> {
    resume_with(
        info_of(agent),
        agent_args(agent, dirs, provider_file, env),
        session,
    )
}

/// `flagsFor()`: the settings' flags when they are this harness's, else
/// only what the harness always takes and the env (a restored shell whose
/// settings are not known).
fn flags_for(
    h: &HarnessInfo,
    agent: Option<&Value>,
    dirs: &[String],
    provider_file: Option<&str>,
    env: &[(String, String)],
) -> Vec<String> {
    match agent {
        Some(a) if setting(a, "harness") == h.id => agent_args(a, dirs, provider_file, env),
        _ => {
            let mut out = always(h);
            out.extend(env_args(h, env));
            out
        }
    }
}

/// `continueArgv()`: the argv that picks the folder's last conversation of
/// harness `kind` back up, with `flagsFor`'s flags.
pub fn continue_argv(
    kind: &str,
    agent: Option<&Value>,
    dirs: &[String],
    provider_file: Option<&str>,
    env: &[(String, String)],
) -> Vec<String> {
    let h = harness(kind).unwrap_or(&CLAUDE);
    let flags = flags_for(h, agent, dirs, provider_file, env);
    let mut out = vec![h.binary.to_string()];
    if h.id == "codex" {
        out.extend(["resume".to_string(), "--last".to_string()]);
        out.extend(flags);
    } else {
        out.extend(flags);
        out.push("--continue".into());
    }
    out
}

/// `resumeKindArgv()`: `resume_argv` for a shell whose settings may be
/// another harness's or not known at all.
pub fn resume_kind_argv(
    kind: &str,
    session: &str,
    agent: Option<&Value>,
    dirs: &[String],
    provider_file: Option<&str>,
    env: &[(String, String)],
) -> Vec<String> {
    let h = harness(kind).unwrap_or(&CLAUDE);
    resume_with(h, flags_for(h, agent, dirs, provider_file, env), session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_takes_only_its_own_models_and_codex_takes_any_plain_name_but_claudes() {
        assert!(takes_model("claude", "opus"));
        assert!(!takes_model("claude", "gpt-5.5"));
        assert!(takes_model("codex", "gpt-5.5"));
        assert!(takes_model("codex", "my-model:1"));
        assert!(!takes_model("codex", "opus"));
        assert!(!takes_model("codex", "-bad"));
        assert!(takes_model("antigravity", "default"));
    }

    #[test]
    fn efforts_and_providers_follow_each_harness() {
        assert!(takes_effort("codex", "ultra"));
        assert!(!takes_effort("claude", "ultra"));
        assert!(takes_provider("claude", "local"));
        assert!(!takes_provider("antigravity", "local"));
        assert!(!takes_provider("codex", "default"));
        assert!(!takes_provider("codex", "1x"));
    }

    #[test]
    fn present_harnesses_keeps_the_tables_order() {
        assert_eq!(
            present_harnesses(|b| b == "agy" || b == "claude"),
            vec!["claude", "antigravity"]
        );
    }

    // harness.test.ts, "the argv table"

    const U: &str = "01a0938a-afea-7710-9c30-f6d510a9d23e";

    /// `{ ...DEFAULT_AGENT, ...over }`
    fn with(over: serde_json::Value) -> Value {
        let mut a = crate::agent::default_agent();
        if let (Some(o), Some(m)) = (a.as_object_mut(), over.as_object()) {
            for (k, v) in m {
                o.insert(k.clone(), v.clone());
            }
        }
        a
    }
    fn claude(over: serde_json::Value) -> Value {
        with(over)
    }
    fn codex(over: serde_json::Value) -> Value {
        let mut a = with(serde_json::json!({"harness": "codex"}));
        if let (Some(o), Some(m)) = (a.as_object_mut(), over.as_object()) {
            for (k, v) in m {
                o.insert(k.clone(), v.clone());
            }
        }
        a
    }
    fn args(a: &Value) -> Vec<String> {
        agent_args(a, &[], None, &[])
    }
    fn argv(a: &Value) -> Vec<String> {
        agent_argv(a, &[], None, &[])
    }
    fn env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }
    use serde_json::json;

    #[test]
    fn claude_flags_only_for_what_is_set_yolo_is_set_by_default() {
        assert_eq!(args(&claude(json!({}))), ["--dangerously-skip-permissions"]);
        assert!(args(&claude(json!({"yolo": false}))).is_empty());
        assert_eq!(
            args(&claude(
                json!({"model": "fable", "effort": "xhigh", "extra": "--add-dir '../my lib'"})
            )),
            [
                "--model",
                "fable",
                "--effort",
                "xhigh",
                "--dangerously-skip-permissions",
                "--add-dir",
                "../my lib"
            ]
        );
        assert_eq!(argv(&claude(json!({"yolo": false}))), ["claude"]);
    }

    #[test]
    fn codex_m_the_effort_as_config_yolo_or_ask_spelled_out_and_no_daemon_always() {
        assert_eq!(
            args(&codex(json!({}))),
            ["--dangerously-bypass-approvals-and-sandbox", "--no-daemon"]
        );
        assert_eq!(
            args(&codex(json!({"yolo": false}))),
            ["-a", "on-request", "-s", "workspace-write", "--no-daemon"]
        );
        assert_eq!(
            argv(&codex(
                json!({"model": "gpt-5.5", "effort": "high", "extra": "--search"})
            )),
            [
                "codex",
                "-m",
                "gpt-5.5",
                "-c",
                "model_reasoning_effort=high",
                "--dangerously-bypass-approvals-and-sandbox",
                "--no-daemon",
                "--search"
            ]
        );
    }

    #[test]
    fn a_named_codex_provider_overrides_model_provider_for_shells_resumes_and_continues() {
        let selected = codex(json!({"provider": "team_1", "yolo": false}));
        let ask = [
            "-c",
            "model_provider=\"team_1\"",
            "-a",
            "on-request",
            "-s",
            "workspace-write",
            "--no-daemon",
        ];
        let mut want = vec!["codex"];
        want.extend(ask);
        assert_eq!(argv(&selected), want);
        let mut want = vec!["codex", "resume"];
        want.extend(ask);
        want.push(U);
        assert_eq!(resume_argv(&selected, &[], None, U, &[]), want);
        assert_eq!(
            resume_kind_argv("codex", U, Some(&selected), &[], None, &[]),
            want
        );
        let mut want = vec!["codex", "resume", "--last"];
        want.extend(ask);
        assert_eq!(
            continue_argv("codex", Some(&selected), &[], None, &[]),
            want
        );
        let bare = |a: &Value, p: &str| !args(a).contains(&format!("model_provider=\"{p}\""));
        assert!(bare(&codex(json!({"provider": "default"})), "default"));
        assert!(bare(
            &codex(json!({"provider": "bad provider"})),
            "bad provider"
        ));
        assert!(bare(&claude(json!({"provider": "team_1"})), "team_1"));
    }

    #[test]
    fn a_launchs_folders_come_last_one_add_dir_each_in_both_harnesses() {
        let dirs = vec!["/a b".to_string(), "/c".to_string()];
        assert_eq!(
            agent_args(&claude(json!({"extra": "--verbose"})), &dirs, None, &[]),
            [
                "--dangerously-skip-permissions",
                "--verbose",
                "--add-dir",
                "/a b",
                "--add-dir",
                "/c"
            ]
        );
        let c = agent_args(&codex(json!({})), &dirs, None, &[]);
        assert_eq!(c[c.len() - 4..], ["--add-dir", "/a b", "--add-dir", "/c"]);
        assert_eq!(
            agent_args(&claude(json!({})), &[], None, &[]),
            args(&claude(json!({})))
        );
    }

    #[test]
    fn every_effort_a_harness_takes_maps_to_its_flag_default_to_none() {
        for e in CLAUDE.efforts {
            let want: Vec<String> = if *e == "default" {
                vec![]
            } else {
                vec!["--effort".into(), e.to_string()]
            };
            assert_eq!(args(&claude(json!({"effort": e, "yolo": false}))), want);
        }
        for e in CODEX.efforts {
            let got = args(&codex(json!({"effort": e, "yolo": false})));
            let want: Vec<String> = if *e == "default" {
                vec!["-a".into(), "on-request".into()]
            } else {
                vec!["-c".into(), format!("model_reasoning_effort={e}")]
            };
            assert_eq!(got[..2], want[..]);
        }
        let all = ["default", "low", "medium", "high", "xhigh", "max", "ultra"];
        let both: Vec<&str> = all
            .into_iter()
            .filter(|e| takes_effort("claude", e))
            .collect();
        assert_eq!(both, ["default", "low", "medium", "high", "xhigh", "max"]);
        assert!(takes_effort("codex", "ultra"));
        assert!(!takes_effort("claude", "ultra"));
    }

    #[test]
    fn resume_claudes_resume_after_the_flags_codexs_subcommand_ahead_of_them() {
        assert_eq!(
            resume_argv(&claude(json!({})), &[], None, U, &[]),
            ["claude", "--dangerously-skip-permissions", "--resume", U]
        );
        assert_eq!(
            resume_argv(&codex(json!({"model": "gpt-5.5"})), &[], None, U, &[]),
            [
                "codex",
                "resume",
                "-m",
                "gpt-5.5",
                "--dangerously-bypass-approvals-and-sandbox",
                "--no-daemon",
                U
            ]
        );
    }

    #[test]
    fn continue_the_folders_last_conversation_with_the_flags_only_when_the_settings_are_that_harnesss()
     {
        assert_eq!(
            continue_argv("claude", None, &[], None, &[]),
            ["claude", "--continue"]
        );
        let opus = claude(json!({"model": "opus"}));
        assert_eq!(
            continue_argv("claude", Some(&opus), &[], None, &[]),
            [
                "claude",
                "--model",
                "opus",
                "--dangerously-skip-permissions",
                "--continue"
            ]
        );
        assert_eq!(
            continue_argv("codex", None, &[], None, &[]),
            ["codex", "resume", "--last", "--no-daemon"]
        );
        assert_eq!(
            continue_argv("codex", Some(&opus), &[], None, &[]),
            ["codex", "resume", "--last", "--no-daemon"]
        );
        assert_eq!(
            continue_argv(
                "codex",
                Some(&codex(json!({"yolo": false}))),
                &[],
                None,
                &[]
            ),
            [
                "codex",
                "resume",
                "--last",
                "-a",
                "on-request",
                "-s",
                "workspace-write",
                "--no-daemon"
            ]
        );
    }

    #[test]
    fn the_environment_canopy_means_the_agents_commands_to_have_codexs_policy_set_table_nothing_for_claude()
     {
        let e = env(&[("TAILCHAN_AS", "app-1a2b")]);
        assert_eq!(
            agent_args(&claude(json!({})), &[], None, &e),
            ["--dangerously-skip-permissions"]
        );
        assert_eq!(
            agent_args(&codex(json!({})), &[], None, &e),
            [
                "--dangerously-bypass-approvals-and-sandbox",
                "--no-daemon",
                "-c",
                "shell_environment_policy.set.TAILCHAN_AS=\"app-1a2b\""
            ]
        );
        let more = env(&[
            ("CANOPY_TERM", "a\"b\\c"),
            ("bad-name", "x"),
            ("CANOPY_API", "x\ny"),
        ]);
        let got = agent_args(&codex(json!({"yolo": false})), &[], None, &more);
        assert_eq!(
            got[got.len() - 2..],
            [
                "-c".to_string(),
                "shell_environment_policy.set.CANOPY_TERM=\"a\\\"b\\\\c\"".to_string()
            ]
        );
        assert_eq!(
            resume_argv(&codex(json!({})), &[], None, U, &e),
            [
                "codex",
                "resume",
                "--dangerously-bypass-approvals-and-sandbox",
                "--no-daemon",
                "-c",
                "shell_environment_policy.set.TAILCHAN_AS=\"app-1a2b\"",
                U
            ]
        );
        assert_eq!(
            continue_argv("codex", None, &[], None, &e),
            [
                "codex",
                "resume",
                "--last",
                "--no-daemon",
                "-c",
                "shell_environment_policy.set.TAILCHAN_AS=\"app-1a2b\""
            ]
        );
    }

    #[test]
    fn a_claude_provider_is_a_settings_file_passed_as_settings_once_resolved_to_a_machines_folder()
    {
        let local = claude(json!({"provider": "local", "yolo": false}));
        assert!(args(&local).is_empty(), "unresolved, the id is dropped");
        let file = with_provider_file(&local, Some("/cfg/providers"));
        assert_eq!(file.as_deref(), Some("/cfg/providers/local.json"));
        let f = file.as_deref();
        assert_eq!(
            agent_argv(&local, &[], f, &[]),
            ["claude", "--settings", "/cfg/providers/local.json"]
        );
        assert_eq!(
            resume_argv(&local, &[], f, U, &[]),
            [
                "claude",
                "--settings",
                "/cfg/providers/local.json",
                "--resume",
                U
            ]
        );
        assert_eq!(
            continue_argv("claude", Some(&local), &[], f, &[]),
            [
                "claude",
                "--settings",
                "/cfg/providers/local.json",
                "--continue"
            ]
        );
        assert_eq!(
            resume_kind_argv("claude", U, Some(&local), &[], f, &[]),
            [
                "claude",
                "--settings",
                "/cfg/providers/local.json",
                "--resume",
                U
            ]
        );
        // another host starts the agent on its own login: no folder, no flag
        assert_eq!(with_provider_file(&local, None), None);
        assert_eq!(
            with_provider_file(&claude(json!({"yolo": false})), Some("/cfg/providers")),
            None
        );
        // codex's id stays its own config's, never a file
        assert_eq!(
            with_provider_file(
                &codex(json!({"provider": "team_1"})),
                Some("/cfg/providers")
            ),
            None
        );
        let dflt = claude(json!({"provider": "default", "yolo": false}));
        let f = with_provider_file(&dflt, Some("/cfg/providers"));
        assert!(agent_args(&dflt, &[], f.as_deref(), &[]).is_empty());
    }

    #[test]
    fn antigravity_shells_use_agy_with_model_effort_permissions_and_conversation_flags() {
        let a = with(
            json!({"harness": "antigravity", "model": "gemini-pro", "effort": "high", "yolo": false}),
        );
        assert_eq!(
            argv(&a),
            ["agy", "--model", "gemini-pro", "--effort", "high"]
        );
        let r = resume_argv(&a, &[], None, "conversation-id", &[]);
        assert_eq!(r[r.len() - 2..], ["--conversation", "conversation-id"]);
        assert_eq!(
            continue_argv("antigravity", Some(&a), &[], None, &[])
                .last()
                .map(String::as_str),
            Some("--continue")
        );
        assert!(!takes_provider("antigravity", "local"));
    }

    #[test]
    fn split_args_keeps_quoted_words_whole_and_an_unclosed_quote_runs_to_the_end() {
        assert_eq!(
            split_args("--a 'b c'  \"d\"e 'open end"),
            ["--a", "b c", "de", "open end"]
        );
        assert_eq!(split_args("''"), [""]);
        assert!(split_args(" \t\u{a0}").is_empty());
    }
}
