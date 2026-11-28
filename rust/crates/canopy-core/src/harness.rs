//! The harness table's pure half (`src/core/harness.ts`): each agent CLI's
//! binary, the models and efforts it takes, and the checks that keep a
//! value from another harness off a command line. The argv builders are
//! not ported yet.

use regex::Regex;
use std::sync::LazyLock;

/// every harness, in the TS's order
pub const HARNESSES: [&str; 3] = ["claude", "codex", "antigravity"];

/// claude's models, which are also the names no open list may take
pub const AGENT_MODELS: [&str; 5] = ["default", "fable", "opus", "sonnet", "haiku"];

pub struct HarnessInfo {
    pub id: &'static str,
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
    binary: "claude",
    models: &AGENT_MODELS,
    open_models: false,
    efforts: &["default", "low", "medium", "high", "xhigh", "max"],
};

const CODEX: HarnessInfo = HarnessInfo {
    id: "codex",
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
static PROVIDER_RE: LazyLock<Regex> =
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

/// `tomlString`: a TOML basic string, backslashes and quotes escaped.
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

/// `splitArgs`: the extra-flags box split as a shell would, on JavaScript's
/// whitespace, with quotes holding a word together. An unclosed quote runs
/// to the end.
pub fn split_args(s: &str) -> Vec<String> {
    let mut out = vec![];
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

fn text_at<'a>(a: &'a serde_json::Value, key: &str) -> &'a str {
    a.get(key).and_then(serde_json::Value::as_str).unwrap_or("")
}

/// `agentArgs` for a launch with no env (a run's): the model, provider,
/// effort and permission flags, what the harness always takes, the extra
/// flags and the added folders (`dirs`). A codex shell's env arguments are
/// not built here.
pub fn agent_args(a: &serde_json::Value) -> Vec<String> {
    let h = text_at(a, "harness");
    let model = text_at(a, "model");
    let effort = text_at(a, "effort");
    let provider = text_at(a, "provider");
    let yolo = a.get("yolo").and_then(serde_json::Value::as_bool) == Some(true);
    let mut out: Vec<String> = vec![];
    let s = |v: &str| v.to_string();
    match h {
        "codex" => {
            if !model.is_empty() && model != "default" {
                out.extend([s("-m"), s(model)]);
            }
            if takes_provider("codex", provider) {
                out.extend([s("-c"), format!("model_provider={}", toml_string(provider))]);
            }
            if !effort.is_empty() && effort != "default" {
                out.extend([s("-c"), format!("model_reasoning_effort={effort}")]);
            }
            if yolo {
                out.push(s("--dangerously-bypass-approvals-and-sandbox"));
            } else {
                out.extend([s("-a"), s("on-request"), s("-s"), s("workspace-write")]);
            }
            out.push(s("--no-daemon"));
        }
        _ => {
            if !model.is_empty() && model != "default" {
                out.extend([s("--model"), s(model)]);
            }
            let file = text_at(a, "providerFile");
            if h == "claude" && !file.is_empty() && takes_provider("claude", provider) {
                out.extend([s("--settings"), s(file)]);
            }
            if !effort.is_empty() && effort != "default" {
                out.extend([s("--effort"), s(effort)]);
            }
            if yolo {
                out.push(s("--dangerously-skip-permissions"));
            }
        }
    }
    out.extend(split_args(text_at(a, "extra")));
    if let Some(dirs) = a.get("dirs").and_then(serde_json::Value::as_array) {
        for d in dirs.iter().filter_map(serde_json::Value::as_str) {
            out.extend([s("--add-dir"), s(d)]);
        }
    }
    out
}

/// `withProviderFile`: a claude provider's settings file beside the
/// settings, when there is a providers folder and the provider is one.
pub fn with_provider_file(a: &serde_json::Value, providers: Option<&str>) -> serde_json::Value {
    let provider = text_at(a, "provider");
    match providers {
        Some(dir) if text_at(a, "harness") == "claude" && takes_provider("claude", provider) => {
            let mut out = a.clone();
            if let Some(m) = out.as_object_mut() {
                m.insert(
                    "providerFile".into(),
                    serde_json::Value::String(format!("{dir}/{provider}.json")),
                );
            }
            out
        }
        _ => a.clone(),
    }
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

    fn sv(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| s.to_string()).collect()
    }

    /// `DEFAULT_AGENT` with the fields a test names laid over it.
    fn agent(over: serde_json::Value) -> serde_json::Value {
        let mut a = crate::agent::default_agent();
        for (k, v) in over.as_object().unwrap() {
            a[k] = v.clone();
        }
        a
    }

    fn codex(over: serde_json::Value) -> serde_json::Value {
        let mut a = agent(serde_json::json!({"harness": "codex"}));
        for (k, v) in over.as_object().unwrap() {
            a[k] = v.clone();
        }
        a
    }

    use serde_json::json;

    #[test]
    fn claude_flags_only_for_what_is_set_yolo_is_set_by_default() {
        assert_eq!(
            agent_args(&agent(json!({}))),
            sv(&["--dangerously-skip-permissions"])
        );
        assert!(agent_args(&agent(json!({"yolo": false}))).is_empty());
        assert_eq!(
            agent_args(&agent(
                json!({"model": "fable", "effort": "xhigh", "extra": "--add-dir '../my lib'"})
            )),
            sv(&[
                "--model",
                "fable",
                "--effort",
                "xhigh",
                "--dangerously-skip-permissions",
                "--add-dir",
                "../my lib"
            ])
        );
    }

    #[test]
    fn codex_m_the_effort_as_config_yolo_or_ask_spelled_out_and_no_daemon_always() {
        assert_eq!(
            agent_args(&codex(json!({}))),
            sv(&["--dangerously-bypass-approvals-and-sandbox", "--no-daemon"])
        );
        assert_eq!(
            agent_args(&codex(json!({"yolo": false}))),
            sv(&["-a", "on-request", "-s", "workspace-write", "--no-daemon"])
        );
        assert_eq!(
            agent_args(&codex(
                json!({"model": "gpt-5.5", "effort": "high", "extra": "--search"})
            )),
            sv(&[
                "-m",
                "gpt-5.5",
                "-c",
                "model_reasoning_effort=high",
                "--dangerously-bypass-approvals-and-sandbox",
                "--no-daemon",
                "--search"
            ])
        );
    }

    #[test]
    fn a_named_codex_provider_overrides_model_provider_for_shells_resumes_and_continues() {
        assert_eq!(
            agent_args(&codex(json!({"provider": "team_1", "yolo": false}))),
            sv(&[
                "-c",
                "model_provider=\"team_1\"",
                "-a",
                "on-request",
                "-s",
                "workspace-write",
                "--no-daemon"
            ])
        );
        assert!(
            !agent_args(&codex(json!({"provider": "default"})))
                .contains(&"model_provider=\"default\"".to_string())
        );
        assert!(
            !agent_args(&codex(json!({"provider": "bad provider"})))
                .contains(&"model_provider=\"bad provider\"".to_string())
        );
        assert!(
            !agent_args(&agent(json!({"provider": "team_1"})))
                .contains(&"model_provider=\"team_1\"".to_string())
        );
    }

    #[test]
    fn a_launchs_folders_come_last_one_add_dir_each_in_both_harnesses() {
        let dirs = json!(["/a b", "/c"]);
        assert_eq!(
            agent_args(&agent(json!({"extra": "--verbose", "dirs": dirs}))),
            sv(&[
                "--dangerously-skip-permissions",
                "--verbose",
                "--add-dir",
                "/a b",
                "--add-dir",
                "/c"
            ])
        );
        let c = agent_args(&codex(json!({"dirs": dirs})));
        assert_eq!(
            c[c.len() - 4..],
            sv(&["--add-dir", "/a b", "--add-dir", "/c"])
        );
        assert_eq!(
            agent_args(&agent(json!({"dirs": []}))),
            agent_args(&agent(json!({})))
        );
    }

    #[test]
    fn every_effort_a_harness_takes_maps_to_its_flag_default_to_none() {
        for e in harness("claude").unwrap().efforts {
            let want = if *e == "default" {
                vec![]
            } else {
                sv(&["--effort", e])
            };
            assert_eq!(
                agent_args(&agent(json!({"effort": e, "yolo": false}))),
                want
            );
        }
        for e in harness("codex").unwrap().efforts {
            let want = if *e == "default" {
                sv(&["-a", "on-request"])
            } else {
                vec!["-c".to_string(), format!("model_reasoning_effort={e}")]
            };
            assert_eq!(
                agent_args(&codex(json!({"effort": e, "yolo": false})))[..2],
                want
            );
        }
        assert!(takes_provider("claude", "local"));
        assert!(!takes_provider("claude", "default"));
        assert!(!takes_provider("claude", "bad provider"));
    }

    #[test]
    fn a_claude_provider_is_a_settings_file_passed_as_settings_once_resolved_to_a_machines_folder()
    {
        let local = agent(json!({"provider": "local", "yolo": false}));
        assert!(agent_args(&local).is_empty());
        let resolved = with_provider_file(&local, Some("/cfg/providers"));
        let mut want = local.clone();
        want["providerFile"] = json!("/cfg/providers/local.json");
        assert_eq!(resolved, want);
        assert_eq!(
            agent_args(&resolved),
            sv(&["--settings", "/cfg/providers/local.json"])
        );
        assert_eq!(with_provider_file(&local, None), local);
        let plain = agent(json!({"yolo": false}));
        assert_eq!(with_provider_file(&plain, Some("/cfg/providers")), plain);
        let team = codex(json!({"provider": "team_1"}));
        assert_eq!(with_provider_file(&team, Some("/cfg/providers")), team);
        assert!(
            agent_args(&with_provider_file(
                &agent(json!({"provider": "default", "yolo": false})),
                Some("/cfg/providers")
            ))
            .is_empty()
        );
    }

    #[test]
    fn split_args_splits_as_a_shell_would_with_quotes_holding_a_word() {
        assert_eq!(
            split_args("--a 'b c' \"d e\"f  g"),
            sv(&["--a", "b c", "d ef", "g"])
        );
        assert_eq!(split_args("''"), sv(&[""]));
        assert_eq!(split_args("'unclosed rest"), sv(&["unclosed rest"]));
        assert!(split_args("  \t ").is_empty());
        assert_eq!(toml_string("a\"b\\c"), "\"a\\\"b\\\\c\"");
    }

    #[test]
    fn present_harnesses_keeps_the_tables_order() {
        assert_eq!(
            present_harnesses(|b| b == "agy" || b == "claude"),
            vec!["claude", "antigravity"]
        );
    }
}
