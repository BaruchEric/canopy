//! Shell words and Claude's permission rules (`src/core/shellwords.ts`):
//! the page derives the rule a "remember" offers with the same words the
//! server matches it with. Codex's approvals, a run's own allowlist and the
//! remembered rules read commands through here, and explain.rs reads a
//! program's own exec options here.

use crate::pathx::js_trim;
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/* ---------- shell words: what an approval's command actually runs ---------- */

/// `shellWords`: a command line as words, the way a POSIX shell would
/// split it, or None when the shell would do more than run one simple
/// command: chain another (`;`, `|`, `&`, newline), redirect, open a
/// subshell or group, substitute anything or start a comment. Quotes are
/// honoured; `$` and backticks are refused in double quotes too.
pub fn shell_words(s: &str) -> Option<Vec<String>> {
    let c: Vec<char> = s.chars().collect();
    let mut out = vec![];
    let mut word = String::new();
    let mut in_word = false;
    let mut i = 0;
    let end = |out: &mut Vec<String>, word: &mut String, in_word: &mut bool| {
        if *in_word {
            out.push(std::mem::take(word));
        }
        word.clear();
        *in_word = false;
    };
    while i < c.len() {
        let ch = c[i];
        if ch == ' ' || ch == '\t' {
            end(&mut out, &mut word, &mut in_word);
            i += 1;
            continue;
        }
        if ch == '\'' {
            let close = c[i + 1..]
                .iter()
                .position(|x| *x == '\'')
                .map(|p| p + i + 1)?;
            word.extend(&c[i + 1..close]);
            in_word = true;
            i = close + 1;
            continue;
        }
        if ch == '"' {
            i += 1;
            in_word = true;
            let mut closed = false;
            while i < c.len() {
                let x = c[i];
                if x == '"' {
                    closed = true;
                    i += 1;
                    break;
                }
                if x == '$' || x == '`' {
                    return None;
                }
                if x == '\\' {
                    let n = c.get(i + 1).copied();
                    match n {
                        None | Some('\n') => return None,
                        Some(n @ ('$' | '`' | '"' | '\\')) => {
                            word.push(n);
                            i += 2;
                            continue;
                        }
                        Some(_) => {
                            word.push(x);
                            i += 1;
                            continue;
                        }
                    }
                }
                word.push(x);
                i += 1;
            }
            if !closed {
                return None;
            }
            continue;
        }
        if ch == '\\' {
            match c.get(i + 1).copied() {
                None | Some('\n') => return None,
                Some(n) => word.push(n),
            }
            in_word = true;
            i += 2;
            continue;
        }
        if ";|&<>(){}$`\n\r".contains(ch) {
            return None;
        }
        if ch == '#' && !in_word {
            return None;
        }
        word.push(ch);
        in_word = true;
        i += 1;
    }
    end(&mut out, &mut word, &mut in_word);
    Some(out)
}

const SHELLS: [&str; 4] = ["sh", "bash", "zsh", "dash"];
const SHELL_FLAGS: [&str; 3] = ["-c", "-lc", "-cl"];

/// `/bin/sh -lc '<script>'` and its kin as the script, else None.
fn wrapped(words: &[String]) -> Option<String> {
    if words.len() != 3 {
        return None;
    }
    let shell = &words[0];
    let base = shell.rsplit('/').next().unwrap_or("");
    (SHELLS.contains(&base) && SHELL_FLAGS.contains(&words[1].as_str())).then(|| words[2].clone())
}

/// `unwrapShell`: the script a command runs, for a step's title.
pub fn unwrap_shell(command: &str) -> String {
    shell_words(command)
        .and_then(|w| wrapped(&w))
        .unwrap_or_else(|| command.to_string())
}

/// `commandWords`: the words of the one simple command an approval would
/// run, unwrapped from its shell, or None when it is anything more.
pub fn command_words(command: &str) -> Option<Vec<String>> {
    let outer = shell_words(command)?;
    let words = match wrapped(&outer) {
        None => outer,
        Some(script) => shell_words(&script)?,
    };
    (!words.is_empty()).then_some(words)
}

/* ---------- allowed tools: Claude's rules, enforced by canopy ---------- */

/// `ToolRule`: a word prefix, an exact command, or a whole tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolRule {
    Bash { words: Vec<String>, prefix: bool },
    Tool { name: String },
}

/// `.` in a JavaScript regex: anything but a line terminator.
const DOT: &str = r"[^\n\r\x{2028}\x{2029}]";

static BASH_RULE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^Bash\(({DOT}+)\)$")).unwrap());
static LETTERS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z]+$").unwrap());

/// `parseRule`: one of Claude's permission rules as canopy can apply it,
/// or None for a rule scoped to paths or unreadable.
pub fn parse_rule(rule: &str) -> Option<ToolRule> {
    let trimmed = js_trim(rule);
    if let Some(c) = BASH_RULE.captures(trimmed) {
        let inner = c.get(1).map_or("", |m| m.as_str());
        let prefix = inner.ends_with(":*");
        let words = shell_words(if prefix {
            &inner[..inner.len() - 2]
        } else {
            inner
        })?;
        return (!words.is_empty()).then_some(ToolRule::Bash { words, prefix });
    }
    LETTERS.is_match(trimmed).then(|| ToolRule::Tool {
        name: trimmed.to_string(),
    })
}

/* ---------- remembering: the rule an allowed prompt can leave behind ---------- */

static PLAIN_WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_@%+=:,./-]+$").unwrap());

/// `quoteWord`: a word as a POSIX shell reads it back.
pub fn quote_word(w: &str) -> String {
    if PLAIN_WORD.is_match(w) {
        return w.to_string();
    }
    format!("'{}'", w.replace('\'', "'\\''"))
}

/// `ruleOf`: `Bash(<words>:*)` for a prefix, `Bash(<words>)` exactly.
pub fn rule_of(words: &[String], prefix: bool) -> String {
    let joined: Vec<String> = words.iter().map(|w| quote_word(w)).collect();
    format!(
        "Bash({}{})",
        joined.join(" "),
        if prefix { ":*" } else { "" }
    )
}

/// `RuleOffer`: rules from the broadest to the narrowest, the one picked,
/// and whether the command chains several.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleOffer {
    pub rules: Vec<String>,
    pub pick: usize,
    pub chain: bool,
}

/// tools whose second word is what they do
const SUBCOMMANDS: [&str; 24] = [
    "git",
    "gh",
    "bun",
    "npm",
    "pnpm",
    "yarn",
    "deno",
    "cargo",
    "go",
    "uv",
    "pip",
    "pip3",
    "docker",
    "podman",
    "kubectl",
    "brew",
    "make",
    "pacman",
    "systemctl",
    "launchctl",
    "tailscale",
    "vercel",
    "firebase",
    "aws",
];

/// programs that run whatever their words say
const RUNS_ANYTHING: [&str; 52] = [
    "python",
    "python3",
    "node",
    "ruby",
    "perl",
    "php",
    "lua",
    "rscript",
    "tclsh",
    "expect",
    "osascript",
    "deno",
    "sh",
    "bash",
    "zsh",
    "dash",
    "fish",
    "eval",
    "exec",
    "source",
    ".",
    "command",
    "builtin",
    "!",
    "sudo",
    "doas",
    "env",
    "xargs",
    "nohup",
    "time",
    "timeout",
    "nice",
    "stdbuf",
    "watch",
    "parallel",
    "flock",
    "chroot",
    "script",
    "strace",
    "ssh",
    "mosh",
    "awk",
    "gawk",
    "nawk",
    "sed",
    "find",
    "fd",
    "open",
    "xdg-open",
    "bunx",
    "npx",
    "pnpx",
];
/// the rest of `RUNS_ANYTHING`
const RUNS_ANYTHING_MORE: [&str; 2] = ["uvx", "pipx"];

/// a subcommand that runs whatever follows it
const RUNS_ANYTHING_SUB: [&str; 18] = [
    "docker run",
    "docker exec",
    "docker compose",
    "podman run",
    "podman exec",
    "podman compose",
    "kubectl exec",
    "kubectl run",
    "npm exec",
    "pnpm exec",
    "pnpm dlx",
    "yarn dlx",
    "yarn exec",
    "bun x",
    "uv run",
    "uv tool",
    "gh api",
    "aws ssm",
];

/// `progName`: a program's name as the lookups know it, the last part of
/// its path in lower case.
pub fn prog_name(word: &str) -> String {
    word.rsplit('/').next().unwrap_or("").to_lowercase()
}

/// installs and the like, which run the scripts of whatever they fetch
fn installs(prog: &str) -> Option<&'static [&'static str]> {
    Some(match prog {
        "npm" => &[
            "install",
            "i",
            "in",
            "ins",
            "isntall",
            "add",
            "ci",
            "update",
            "up",
            "upgrade",
            "rebuild",
            "link",
            "ln",
            "exec",
            "x",
            "init",
            "create",
            "pkg",
            "set-script",
            "config",
            "publish",
            "pack",
            "version",
            "dlx",
        ],
        "pnpm" => &[
            "install", "i", "add", "update", "up", "upgrade", "rebuild", "link", "exec", "dlx",
            "create", "init", "pkg", "config", "publish", "pack", "version",
        ],
        "yarn" => &[
            "install", "add", "upgrade", "up", "dlx", "exec", "create", "init", "link", "config",
            "publish", "pack", "version",
        ],
        "bun" => &[
            "install", "i", "add", "a", "update", "upgrade", "link", "x", "create", "init", "pm",
            "publish",
        ],
        "pip" | "pip3" => &["install", "download", "wheel"],
        "uv" => &["pip", "add", "sync", "lock", "run", "tool", "build"],
        "cargo" => &["install"],
        "go" => &["run", "generate", "install", "get", "tool"],
        "gem" => &["install", "update"],
        "bundle" => &["install", "exec", "update"],
        "brew" => &["install", "reinstall", "upgrade", "bundle", "tap"],
        "git" => &["config", "hook", "filter-branch", "send-email"],
        _ => return None,
    })
}

/// options that name a program to run, by the program they belong to
fn exec_options(prog: &str) -> &'static [&'static str] {
    match prog {
        "rg" => &["--pre"],
        "tar" => &[
            "--to-command",
            "--use-compress-program",
            "--checkpoint-action",
            "--info-script",
            "--new-volume-script",
            "--rsh-command",
            "--rmt-command",
        ],
        "git" => &[
            "--config-env",
            "--exec-path",
            "--upload-pack",
            "--receive-pack",
            "--exec",
            "--open-files-in-pager",
            "--extcmd",
            "--template",
            "--config",
        ],
        "make" => &[
            "--file",
            "--makefile",
            "--eval",
            "--directory",
            "--include-dir",
            "--environment-overrides",
        ],
        "find" => &[
            "-exec", "-execdir", "-ok", "-okdir", "-fprint", "-fprint0", "-fprintf", "-fls",
        ],
        "fd" => &["--exec", "--exec-batch"],
        "npm" | "pnpm" => &[
            "--script-shell",
            "--node-options",
            "--userconfig",
            "--globalconfig",
        ],
        "yarn" => &["--script-shell", "--node-options", "--use-yarnrc"],
        "bun" => &["--script-shell", "--preload", "--config"],
        "go" => &["-exec", "-toolexec", "-vettool", "-overlay"],
        "cargo" => &["--config"],
        _ => &[],
    }
}

static TAR_DASH_BUNDLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-[A-Za-z]+$").unwrap());
static TAR_IF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[IF]").unwrap());
static TAR_IF_ATTACHED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^-[IF]{DOT}")).unwrap());
static GIT_IDENTITY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^user\.(name|email)=").unwrap());
static GIT_C_ATTACHED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^-c{DOT}")).unwrap());
static GIT_O_ATTACHED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^-O{DOT}")).unwrap());
static MAKE_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-[fECIe]").unwrap());

const GIT_SKIP: [&str; 5] = ["-C", "-c", "--git-dir", "--work-tree", "--namespace"];

/// `execOption`: the option in `words` that runs another program, or None.
/// Fail closed: a short option is caught bundled and one with its value
/// attached.
pub fn exec_option(words: &[String]) -> Option<String> {
    let prog = prog_name(words.first().map_or("", String::as_str));
    let args = words.get(1..).unwrap_or(&[]);
    let long = exec_options(&prog);
    for a in args {
        let name = match a.find('=') {
            Some(at) => &a[..at],
            None => a.as_str(),
        };
        if long.contains(&name) {
            return Some(name.to_string());
        }
    }
    let sub_of = |skip: &[&str]| -> Option<String> {
        let mut i = 0;
        while i < args.len() {
            let a = &args[i];
            if a.starts_with('-') {
                if skip.contains(&a.as_str()) {
                    i += 1;
                }
                i += 1;
                continue;
            }
            return Some(a.to_lowercase());
        }
        None
    };
    if prog == "tar" {
        for (i, a) in args.iter().enumerate() {
            let bundle = TAR_DASH_BUNDLE.is_match(a) || (i == 0 && LETTERS.is_match(a));
            if bundle && TAR_IF.is_match(a) {
                return Some(a.clone());
            }
            if TAR_IF_ATTACHED.is_match(a) {
                return Some(a.clone());
            }
        }
    }
    if prog == "git" {
        for (i, a) in args.iter().enumerate() {
            if a == "-c" && GIT_IDENTITY.is_match(args.get(i + 1).map_or("", String::as_str)) {
                continue;
            }
            if a == "-c" || GIT_C_ATTACHED.is_match(a) || a == "-O" || GIT_O_ATTACHED.is_match(a) {
                return Some(a.clone());
            }
        }
        let sub = sub_of(&GIT_SKIP);
        let has = |w: &str| args.iter().any(|a| a == w);
        if let Some(sub) = sub.as_deref() {
            if [
                "fetch",
                "pull",
                "clone",
                "ls-remote",
                "submodule",
                "archive",
            ]
            .contains(&sub)
                && has("-u")
            {
                return Some("-u".into());
            }
            if ["rebase", "difftool", "mergetool"].contains(&sub)
                && args.iter().any(|a| {
                    a == "-x" || a == "-t" || a.starts_with("--tool") || a.starts_with("--exec")
                })
            {
                return Some("-x".into());
            }
            if sub == "bisect" && has("run") {
                return Some("bisect run".into());
            }
            if sub == "submodule" && has("foreach") {
                return Some("submodule foreach".into());
            }
        }
    }
    if prog == "make" {
        for a in args {
            if MAKE_FILE.is_match(a) || (!a.starts_with('-') && a.contains('=')) {
                return Some(a.clone());
            }
        }
    }
    if prog == "fd" {
        for a in args {
            if a == "-x" || a == "-X" {
                return Some(a.clone());
            }
        }
    }
    let sub = sub_of(if prog == "git" { &GIT_SKIP } else { &[] });
    // a bare `yarn` installs
    if prog == "yarn" && sub.is_none() {
        return Some("yarn".into());
    }
    if let (Some(list), Some(sub)) = (installs(&prog), sub)
        && list.contains(&sub.as_str())
    {
        return Some(format!("{prog} {sub}"));
    }
    None
}

/// `runsOther`: whether a simple command's words can run some other
/// program. A prefix rule never covers one, and is never offered for one.
pub fn runs_other(words: &[String]) -> bool {
    let first = prog_name(words.first().map_or("", String::as_str));
    if RUNS_ANYTHING.contains(&first.as_str()) || RUNS_ANYTHING_MORE.contains(&first.as_str()) {
        return true;
    }
    let second = words.get(1).map_or(String::new(), |w| w.to_lowercase());
    if RUNS_ANYTHING_SUB.contains(&format!("{first} {second}").as_str()) {
        return true;
    }
    exec_option(words).is_some()
}

/// tools that are never remembered
const NEVER: [&str; 5] = [
    "Permissions",
    "AskUserQuestion",
    "ExitPlanMode",
    "Network",
    "NotebookEdit",
];

static ASSIGNS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*=").unwrap());

/// `rememberable`: whether a rule may name this tool.
pub fn rememberable(tool: &str) -> bool {
    !NEVER.contains(&tool) && LETTERS.is_match(tool)
}

/// `ruleOffer`: the rules a "remember" can save for a prompt on `tool`
/// (with `command`, for a shell command), or None when none would ever
/// cover it.
pub fn rule_offer(tool: &str, command: Option<&str>) -> Option<RuleOffer> {
    if tool == "Bash" {
        let command = command.filter(|c| !js_trim(c).is_empty())?;
        let Some(words) = command_words(command) else {
            return Some(RuleOffer {
                rules: vec!["Bash".into()],
                pick: 0,
                chain: true,
            });
        };
        let exact = rule_of(&words, false);
        let first = &words[0];
        let second = words.get(1);
        let exact_only = RuleOffer {
            rules: vec![exact.clone()],
            pick: 0,
            chain: false,
        };
        if ASSIGNS.is_match(first) || first.contains('/') || runs_other(&words) {
            return Some(exact_only);
        }
        if second.is_some_and(|s| s.starts_with('-')) {
            return Some(exact_only);
        }
        let sub = SUBCOMMANDS.contains(&prog_name(first).as_str());
        if sub && second.is_none() {
            return Some(exact_only);
        }
        let flag = words.iter().position(|w| w.starts_with('-'));
        let lead = 3.min(flag.unwrap_or(words.len()));
        let from = if sub { 2 } else { 1 };
        let mut rules: Vec<String> = (from..=lead).map(|n| rule_of(&words[..n], true)).collect();
        rules.push(exact);
        return Some(RuleOffer {
            rules,
            pick: 0,
            chain: false,
        });
    }
    rememberable(tool).then(|| RuleOffer {
        rules: vec![tool.to_string()],
        pick: 0,
        chain: false,
    })
}

/// `EDIT_TOOLS`: the file tools that change a file.
pub const EDIT_TOOLS: [&str; 3] = ["Edit", "Write", "MultiEdit"];

/// `FILE_TOOLS`: every file tool, reading ones included.
pub const FILE_TOOLS: [&str; 8] = [
    "Edit",
    "Write",
    "MultiEdit",
    "Read",
    "NotebookRead",
    "Glob",
    "Grep",
    "LS",
];

/// `scopeWords`: where a remembered rule applies, in words, read off a
/// `RememberScope` as its JSON.
pub fn scope_words(s: &Value) -> String {
    let text = |k: &str| s.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    match s.get("kind").and_then(Value::as_str) {
        Some("step") => format!("{} · {}, in every project", text("workflow"), text("step")),
        Some("workflow") => format!("every step of {}", text("workflow")),
        _ => {
            let path = text("path");
            let bare = path.trim_end_matches('/');
            let last = bare.rsplit('/').next().unwrap_or("");
            format!("runs in {}", if last.is_empty() { &path } else { last })
        }
    }
}

/// `ruleWords`: a rule in words, for the remember line and the gear's list.
pub fn rule_words(rule: &str) -> String {
    match parse_rule(rule) {
        None => rule.to_string(),
        Some(ToolRule::Tool { name }) => {
            if name == "Bash" {
                "any shell command".into()
            } else if FILE_TOOLS.contains(&name.as_str()) {
                format!("any {name} inside the project")
            } else {
                format!("any {name}")
            }
        }
        Some(ToolRule::Bash { words, prefix }) => {
            let joined: Vec<String> = words.iter().map(|w| quote_word(w)).collect();
            let words = joined.join(" ");
            if prefix {
                format!("commands starting {words}")
            } else {
                format!("exactly {words}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn words(c: &str) -> Vec<String> {
        shell_words(c).unwrap_or_default()
    }

    fn rules(tool: &str, c: Option<&str>) -> Option<Vec<String>> {
        rule_offer(tool, c).map(|o| o.rules)
    }

    fn offer(list: &[&str]) -> Option<RuleOffer> {
        Some(RuleOffer {
            rules: list.iter().map(|s| s.to_string()).collect(),
            pick: 0,
            chain: false,
        })
    }

    #[test]
    fn plain_words_stay_bare_the_rest_are_single_quoted() {
        assert_eq!(quote_word("status"), "status");
        assert_eq!(quote_word("src/a.ts"), "src/a.ts");
        assert_eq!(quote_word("a b"), "'a b'");
        assert_eq!(quote_word("it's"), "'it'\\''s'");
        assert_eq!(quote_word(""), "''");
    }

    #[test]
    fn a_rule_built_from_words_parses_back_to_the_same_words() {
        for w in [
            vec!["git", "status"],
            vec!["echo", "a; b"],
            vec!["printf", "it's $HOME"],
            vec!["ls", "-la", "my dir"],
        ] {
            let w: Vec<String> = w.into_iter().map(String::from).collect();
            for prefix in [true, false] {
                assert_eq!(
                    parse_rule(&rule_of(&w, prefix)),
                    Some(ToolRule::Bash {
                        words: w.clone(),
                        prefix
                    })
                );
            }
        }
    }

    #[test]
    fn a_plain_command_offers_its_leading_words_as_prefixes_and_itself_one_word_by_default() {
        assert_eq!(
            rule_offer("Bash", Some("cat a.txt")),
            offer(&["Bash(cat:*)", "Bash(cat a.txt:*)", "Bash(cat a.txt)"])
        );
        assert_eq!(
            rule_offer("Bash", Some("make build docs")),
            offer(&[
                "Bash(make build:*)",
                "Bash(make build docs:*)",
                "Bash(make build docs)"
            ])
        );
    }

    #[test]
    fn a_flag_as_the_second_word_makes_the_offer_exact_only() {
        assert_eq!(
            rule_offer("Bash", Some("ls -la workspace/src")),
            offer(&["Bash(ls -la workspace/src)"])
        );
        assert_eq!(
            rule_offer("Bash", Some("git -C sub status")),
            offer(&["Bash(git -C sub status)"])
        );
        assert_eq!(
            rule_offer("Bash", Some("git --version")),
            offer(&["Bash(git --version)"])
        );
        assert_eq!(
            rule_offer("Bash", Some("bun -e 'console.log(1)'")),
            offer(&["Bash(bun -e 'console.log(1)')"])
        );
    }

    #[test]
    fn a_leading_assignment_makes_the_offer_exact_only() {
        assert_eq!(
            rule_offer("Bash", Some("FOO=1 bun test")),
            offer(&["Bash(FOO=1 bun test)"])
        );
    }

    #[test]
    fn a_tool_with_subcommands_offers_two_words_at_least_and_stops_at_a_flag() {
        assert_eq!(
            rule_offer("Bash", Some("git status --short")),
            offer(&["Bash(git status:*)", "Bash(git status --short)"])
        );
        assert_eq!(
            rule_offer("Bash", Some("bun test src/a.test.ts")),
            offer(&[
                "Bash(bun test:*)",
                "Bash(bun test src/a.test.ts:*)",
                "Bash(bun test src/a.test.ts)"
            ])
        );
        for c in ["git status", "git push origin main", "bun test"] {
            let r = rules("Bash", Some(c)).unwrap();
            assert!(!r.contains(&"Bash(git:*)".to_string()));
            assert!(!r.contains(&"Bash(bun:*)".to_string()));
        }
        assert_eq!(rule_offer("Bash", Some("git")), offer(&["Bash(git)"]));
    }

    #[test]
    fn whatever_runs_anything_else_is_exact_only() {
        for c in [
            "python3 scripts/count.py --all",
            "./build.sh",
            "command rm -rf x",
            "! true",
            "ssh host ls",
            "awk '{print}' a",
            "find . -name x",
            "sed s/a/b/ f",
            "docker run alpine sh",
            "docker exec box sh",
            "kubectl exec pod sh",
            "npm exec cowsay",
            "uv run anything",
            "gh api repos/x -X DELETE",
            "bunx some-tool",
            "xargs rm",
        ] {
            let r = rules("Bash", Some(c)).unwrap();
            assert_eq!(r.len(), 1, "{c}");
            assert!(!r[0].ends_with(":*)"), "{c}");
        }
    }

    #[test]
    fn a_programs_own_way_to_run_another_program_or_an_install_that_runs_package_scripts_is_exact_only()
     {
        for c in [
            "rg foo --pre ./x",
            "tar tf a.tar --to-command=x",
            "tar tf a.tar -I x",
            "tar xIf x a.tar",
            "git fetch --upload-pack=x origin",
            "git clone -u x a b",
            "git grep -O x",
            "git log -c alias.x=y",
            "git config core.hooksPath h",
            "make build CC=x",
            "make build -f other.mk",
            "npm install",
            "npm i x",
            "pnpm add x",
            "yarn add x",
            "bun install",
            "bun add x",
            "npm pkg set scripts.x=y",
            "pip install x",
            "uv pip install x",
            "cargo install x",
            "go run .",
            "go generate ./...",
            "go install x",
            "go test -exec x ./...",
        ] {
            let r = rules("Bash", Some(c)).unwrap_or_default();
            assert_eq!(r.len(), 1, "{c}");
            assert!(!r.iter().any(|x| x.ends_with(":*)")), "{c}");
            assert!(runs_other(&words(c)), "{c}");
        }
        for c in [
            "git log --oneline",
            "make build",
            "rg foo src",
            "bun test",
            "go test ./...",
            "tar tf a.tar",
        ] {
            assert!(!runs_other(&words(c)), "{c}");
        }
    }

    #[test]
    fn a_program_is_known_whatever_its_case_apfs_finds_python3_and_node() {
        for c in [
            "Python3 -c x",
            "NODE -e x",
            "Bash -c x",
            "XARGS rm",
            "Sudo ls",
            "Docker run x",
        ] {
            assert_eq!(rules("Bash", Some(c)).unwrap().len(), 1, "{c}");
            assert!(runs_other(&words(c)), "{c}");
        }
    }

    #[test]
    fn a_one_word_command_offers_the_prefix_and_the_exact_word() {
        assert_eq!(
            rule_offer("Bash", Some("pwd")),
            offer(&["Bash(pwd:*)", "Bash(pwd)"])
        );
    }

    #[test]
    fn never_more_than_three_words_of_prefix() {
        assert_eq!(
            rules("Bash", Some("a b c d e f")).unwrap(),
            vec![
                "Bash(a:*)",
                "Bash(a b:*)",
                "Bash(a b c:*)",
                "Bash(a b c d e f)"
            ]
        );
    }

    #[test]
    fn a_shell_wrapper_is_read_through() {
        assert_eq!(
            rules("Bash", Some("/bin/sh -lc 'git status'")).unwrap()[0],
            "Bash(git status:*)"
        );
    }

    #[test]
    fn a_chain_a_pipe_a_redirect_or_a_heredoc_can_only_be_covered_by_a_bare_bash() {
        for c in [
            "ls && cat a",
            "ls | head",
            "echo hi > out.txt",
            "python3 - <<'EOF'\nprint(1)\nEOF",
            "echo $HOME",
        ] {
            assert_eq!(
                rule_offer("Bash", Some(c)),
                Some(RuleOffer {
                    rules: vec!["Bash".into()],
                    pick: 0,
                    chain: true
                }),
                "{c}"
            );
        }
    }

    #[test]
    fn another_tool_offers_its_name_escalations_plan_mode_the_network_notebooks_and_odd_names_offer_nothing()
     {
        assert_eq!(rule_offer("Read", None), offer(&["Read"]));
        assert_eq!(rule_offer("Edit", None), offer(&["Edit"]));
        for t in [
            "Permissions",
            "AskUserQuestion",
            "ExitPlanMode",
            "Network",
            "NotebookEdit",
            "item/unknown/requestApproval",
        ] {
            assert_eq!(rule_offer(t, None), None, "{t}");
        }
        assert_eq!(rule_offer("Bash", Some("")), None);
        assert_eq!(rule_offer("Bash", None), None);
    }

    #[test]
    fn says_what_a_rule_lets_through() {
        assert_eq!(rule_words("Bash"), "any shell command");
        assert_eq!(
            rule_words("Bash(git status:*)"),
            "commands starting git status"
        );
        assert_eq!(
            rule_words("Bash(git status --short)"),
            "exactly git status --short"
        );
        assert_eq!(rule_words("Edit"), "any Edit inside the project");
        assert_eq!(rule_words("Write"), "any Write inside the project");
        assert_eq!(rule_words("Read"), "any Read inside the project");
        assert_eq!(rule_words("WebFetch"), "any WebFetch");
        assert_eq!(rule_words("Edit(src/**)"), "Edit(src/**)");
    }

    #[test]
    fn a_rules_scope_in_words() {
        assert_eq!(
            scope_words(&json!({"kind": "step", "workflow": "ship", "step": "gates"})),
            "ship · gates, in every project"
        );
        assert_eq!(
            scope_words(&json!({"kind": "workflow", "workflow": "ship"})),
            "every step of ship"
        );
        assert_eq!(
            scope_words(&json!({"kind": "repo", "path": "/home/me/proj/"})),
            "runs in proj"
        );
    }

    #[test]
    fn a_shell_wrapper_unwraps_for_a_title() {
        assert_eq!(unwrap_shell("/bin/sh -lc 'git status'"), "git status");
        assert_eq!(unwrap_shell("git status"), "git status");
        assert_eq!(unwrap_shell("ls && pwd"), "ls && pwd");
    }
}
