//! Guards (`src/core/guards.ts`, agents spec phase 5): shell commands a yolo
//! agent must not run without a person saying yes, kept by tailchan's broker
//! as rules in Claude Code's rule syntax and edited in the agents view.

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

/// The broker's own check on a rule: a tool name, then an optional pattern in
/// parentheses.
pub static RULE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9_-]{0,99}(\(.{1,400}\))?$").unwrap());

/// The broker's limits: this many rules, each this long.
pub const GUARDS_MAX: usize = 200;
pub const RULE_MAX: usize = 500;

/// How a rule matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GuardKind {
    Every,
    Prefix,
    Glob,
    Exact,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardRule {
    pub text: String,
    pub tool: String,
    pub spec: Option<String>,
    pub kind: GuardKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inert: Option<String>,
}

static WS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
static SPLIT_CMD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n|&&|\|\||;|\||&").unwrap());
static LEAD_GROUP_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[({] *").unwrap());
static TRAIL_GROUP_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" *[)}]$").unwrap());
static SHELL_WRAP_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(ba|z)?sh -l?c ").unwrap());
static ENV_ASSIGN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([A-Za-z_][A-Za-z0-9_]*=[^ ]* )+").unwrap());
static PREFIX_CMD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(sudo|exec|command|nohup|time|env) ").unwrap());
static BASH_RULE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^Bash(?:\((.*)\))?$").unwrap());

/// One rule off what was typed: trimmed, checked the way the broker checks it.
pub fn parse_guard_rule(raw: &str) -> Result<GuardRule, String> {
    let text = crate::pathx::js_trim(raw);
    if text.is_empty() {
        return Err("a rule cannot be empty".into());
    }
    if crate::pathx::js_len(text) > RULE_MAX {
        return Err(format!("a rule is at most {RULE_MAX} characters"));
    }
    if text.contains('\r') || text.contains('\n') {
        return Err("a rule is one line".into());
    }
    if !RULE_RE.is_match(text) {
        return Err(
            "a rule is a tool, or a tool and a pattern in parentheses: Bash(git push --force:*)"
                .into(),
        );
    }
    let (tool, spec) = match text.find('(') {
        None => (text.to_string(), None),
        Some(open) => (
            text[..open].to_string(),
            Some(text[open + 1..text.len() - 1].to_string()),
        ),
    };
    let kind = match spec.as_deref() {
        None => GuardKind::Every,
        Some(s) if s.ends_with(":*") => GuardKind::Prefix,
        Some(s) if s.contains('*') => GuardKind::Glob,
        Some(_) => GuardKind::Exact,
    };
    let mut rule = GuardRule {
        text: text.to_string(),
        tool: tool.clone(),
        spec: spec.clone(),
        kind,
        inert: None,
    };
    if tool != "Bash" {
        rule.inert = Some("only Bash rules stop anything: the hook guards shell commands".into());
    } else if kind == GuardKind::Prefix
        && let Some(s) = spec.as_deref()
        && crate::pathx::js_trim(&s[..s.len() - 2]).is_empty()
    {
        return Err("a prefix rule needs a command before :*".into());
    }
    Ok(rule)
}

/// Human description of what a guard rule stops.
pub fn describe_guard(rule: &GuardRule) -> String {
    if let Some(inert) = &rule.inert {
        return inert.clone();
    }
    let spec = rule.spec.as_deref().unwrap_or("");
    match rule.kind {
        GuardKind::Every => "every shell command".into(),
        GuardKind::Prefix => format!("commands starting with {}", &spec[..spec.len() - 2]),
        GuardKind::Glob => format!("commands matching {spec}"),
        GuardKind::Exact => format!("exactly {spec}"),
    }
}

/// Normalize a list of guard rules: trim, validate, deduplicate, and enforce
/// the broker limit.
pub fn normalize_guards<S: AsRef<str>>(raw: &[S]) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for r in raw {
        let trimmed = crate::pathx::js_trim(r.as_ref());
        if trimmed.is_empty() {
            continue;
        }
        let parsed = parse_guard_rule(trimmed).map_err(|err| format!("{trimmed}: {err}"))?;
        if !out.contains(&parsed.text) {
            out.push(parsed.text);
        }
    }
    if out.len() > GUARDS_MAX {
        return Err(format!("at most {GUARDS_MAX} rules"));
    }
    Ok(out)
}

fn spec_re(spec: &str) -> Option<Regex> {
    if let Some(prefix) = spec.strip_suffix(":*") {
        Regex::new(&format!("^{}( .*)?$", regex::escape(prefix))).ok()
    } else {
        let pattern = spec
            .split('*')
            .map(regex::escape)
            .collect::<Vec<_>>()
            .join(".*");
        Regex::new(&format!("^{pattern}$")).ok()
    }
}

fn norm(s: &str) -> String {
    let collapsed = WS_RE.replace_all(s, " ");
    let s = collapsed.strip_prefix(' ').unwrap_or(&collapsed);
    let s = s.strip_suffix(' ').unwrap_or(s);
    s.to_string()
}

/// Split a compound shell command into simple commands the way the tailchan
/// hook reads them.
pub fn command_parts(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw in SPLIT_CMD_RE.split(cmd) {
        let s = norm(raw);
        let s = LEAD_GROUP_RE.replace(&s, "");
        let s = TRAIL_GROUP_RE.replace(&s, "");
        let s = SHELL_WRAP_RE.replace(&s, "");
        let s = s
            .strip_prefix('"')
            .or_else(|| s.strip_prefix('\''))
            .unwrap_or(&s);
        let s = s
            .strip_suffix('"')
            .or_else(|| s.strip_suffix('\''))
            .unwrap_or(s);
        let s = norm(s);
        let s = ENV_ASSIGN_RE.replace(&s, "");
        let s = PREFIX_CMD_RE.replace(&s, "");
        if !s.is_empty() {
            out.push(s.into_owned());
        }
    }
    out
}

/// The first rule a shell command hits, as the hook would find it, or `None`.
pub fn guard_hit<'a>(rules: &'a [String], cmd: &str) -> Option<&'a str> {
    let mut all = command_parts(cmd);
    all.push(norm(cmd));
    for r in rules {
        let Some(caps) = BASH_RULE_RE.captures(r) else {
            continue;
        };
        let Some(spec) = caps.get(1).map(|m| m.as_str()) else {
            return Some(r.as_str());
        };
        let Some(re) = spec_re(spec) else {
            continue;
        };
        if all.iter().any(|s| re.is_match(s)) {
            return Some(r.as_str());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_guard_rule_kinds_trimming_and_refusals() {
        assert_eq!(parse_guard_rule("Bash").unwrap().kind, GuardKind::Every);
        assert_eq!(
            parse_guard_rule("Bash(git push --force:*)").unwrap().kind,
            GuardKind::Prefix
        );
        assert_eq!(
            parse_guard_rule("Bash(rm -rf *)").unwrap().kind,
            GuardKind::Glob
        );
        assert_eq!(
            parse_guard_rule("Bash(bun run redeploy)").unwrap().kind,
            GuardKind::Exact
        );

        assert_eq!(
            parse_guard_rule("  Bash(git push --force:*)  ").unwrap(),
            GuardRule {
                text: "Bash(git push --force:*)".into(),
                tool: "Bash".into(),
                spec: Some("git push --force:*".into()),
                kind: GuardKind::Prefix,
                inert: None,
            }
        );

        let long = format!("Bash({})", "x".repeat(600));
        for bad in [
            "",
            "   ",
            "git push",
            "Bash()",
            "Bash(x",
            "(x)",
            "Bash(a)\nBash(b)",
            &long,
            "Bash(:*)",
            "Bash(  :*)",
        ] {
            assert!(parse_guard_rule(bad).is_err(), "{bad:?}");
        }

        let inert = parse_guard_rule("Edit(src/**)").unwrap();
        assert!(inert.inert.as_deref().unwrap().contains("only Bash rules"));
    }

    #[test]
    fn describe_and_normalize_guards_match_bun() {
        assert_eq!(
            describe_guard(&parse_guard_rule("Bash").unwrap()),
            "every shell command"
        );
        assert_eq!(
            describe_guard(&parse_guard_rule("Bash(git push --force:*)").unwrap()),
            "commands starting with git push --force"
        );
        assert_eq!(
            describe_guard(&parse_guard_rule("Bash(rm -rf *)").unwrap()),
            "commands matching rm -rf *"
        );
        assert_eq!(
            describe_guard(&parse_guard_rule("Bash(make deploy)").unwrap()),
            "exactly make deploy"
        );

        assert_eq!(
            normalize_guards(&[" Bash(a:*) ", "", "Bash(a:*)", "Bash(b)"]).unwrap(),
            vec!["Bash(a:*)", "Bash(b)"]
        );
        assert!(
            normalize_guards(&["Bash(a)", "nope!"])
                .unwrap_err()
                .contains("nope!")
        );
        let too_many: Vec<String> = (0..201).map(|i| format!("Bash(c{i})")).collect();
        assert_eq!(
            normalize_guards(&too_many).unwrap_err(),
            "at most 200 rules"
        );
    }

    #[test]
    fn guard_hit_and_command_parts_match_hook() {
        let rules: Vec<String> = [
            "Read(x)",
            "Bash(git push --force:*)",
            "Bash(rm -rf *)",
            "Bash(bun run redeploy:*)",
            "Bash(exact thing)",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        let cases: &[(&str, Option<&str>)] = &[
            ("git push --force", Some("Bash(git push --force:*)")),
            (
                "git push --force origin main",
                Some("Bash(git push --force:*)"),
            ),
            ("git push --forced", None),
            (
                "echo hi && git push --force",
                Some("Bash(git push --force:*)"),
            ),
            ("cd x; rm -rf /tmp/y", Some("Bash(rm -rf *)")),
            ("rm -rf", None),
            (
                "FOO=1 BAR=2 bun run redeploy --pull",
                Some("Bash(bun run redeploy:*)"),
            ),
            ("sudo git push --force", Some("Bash(git push --force:*)")),
            (
                "bash -lc 'git push --force'",
                Some("Bash(git push --force:*)"),
            ),
            ("(git push --force)", Some("Bash(git push --force:*)")),
            ("exact thing", Some("Bash(exact thing)")),
            ("exact  thing", Some("Bash(exact thing)")),
            ("  exact thing ", Some("Bash(exact thing)")),
            ("ls | grep x", None),
            ("sh -c \"rm -rf /\"", Some("Bash(rm -rf *)")),
            ("git push  --force   x", Some("Bash(git push --force:*)")),
            ("env git push --force", Some("Bash(git push --force:*)")),
            ("time exec git push --force", None),
        ];
        for (cmd, expected) in cases {
            assert_eq!(guard_hit(&rules, cmd), *expected, "{cmd:?}");
        }

        let bare = vec!["Bash(ls:*)".into(), "Bash".into()];
        assert_eq!(guard_hit(&bare, "ls -la"), Some("Bash(ls:*)"));
        assert_eq!(guard_hit(&["Bash".into()], "anything"), Some("Bash"));
        assert_eq!(guard_hit(&[], "rm -rf /"), None);

        assert_eq!(
            command_parts("a && b || c; d | e & f\ng"),
            vec!["a", "b", "c", "d", "e", "f", "g"]
        );
        assert_eq!(command_parts("{ X=1 nohup make; }"), vec!["make"]);
    }
}
