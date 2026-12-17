//! What a prompt box offers after `/` or `$` (`src/core/mentions.ts`): the
//! slash commands and skills Claude Code lists for a repo, and Codex's skills,
//! read off the folders the agents read themselves, wherever the repo lives
//! (over ssh for a remote one).

use crate::exec::{ExecOptions, on_host};
use crate::host::{parse_locator, tilde_quote};
use crate::js::slice_units;
use crate::pathx::{js_len, js_squash_ws, js_trim, js_ws, locale_cmp};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::OnceCell;

/// How much of a file the scan hands back: its frontmatter and a first line.
pub const HEAD_BYTES: usize = 3000;

/// How long one repo's mention list is good for, in milliseconds.
pub const MENTIONS_TTL: u64 = 20_000;

pub use crate::finder::FinderError;

/// A mention offered in the prompt box (`Mention` in `src/core/types.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mention {
    /// What gets typed after the sigil: `"commit"`, `"superpowers:brainstorming"`.
    pub name: String,
    /// `"command" | "skill" | "builtin"`.
    pub kind: String,
    /// `"claude" | "codex" | "antigravity"`.
    pub harness: String,
    /// Where it came from: `"user"`, `"project"`, `"plugin:<name>"`, or `"builtin"`,
    /// with a command's subfolder after a colon (`"user:frontend"`).
    pub from: String,
    pub description: String,
    /// What its SKILL.md calls it, when that differs from the folder's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// A plugin's skill or command: the plugin's `name@marketplace` key, what
    /// `enabledPlugins` turns it on and off by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
}

/// One record of the scan's output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanRecord {
    pub kind: String,
    pub from: String,
    pub name: String,
    pub head: String,
}

/// Extracted `name` and `description` from a file's YAML frontmatter.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Frontmatter {
    pub name: Option<String>,
    pub description: Option<String>,
}

/// An installed plugin's name, key and folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginDir {
    pub name: String,
    /// `name@marketplace`, as `installed_plugins.json` and `enabledPlugins` key it.
    pub key: String,
    pub path: String,
}

fn scan_functions() -> [String; 14] {
    [
        format!(
            "emit() {{ printf '%s\\n%s\\n%s\\n' \"$1\" \"$2\" \"$3\"; head -c {HEAD_BYTES} \"$4\" 2>/dev/null; printf '\\0'; }}"
        ),
        "cmds() {".into(),
        "  [ -d \"$1\" ] || return 0".into(),
        "  find -L \"$1\" -maxdepth 3 -type f -name '*.md' 2>/dev/null | LC_ALL=C sort | while IFS= read -r f; do".into(),
        "    r=${f#\"$1\"/}; emit command \"$2\" \"${r%.md}\" \"$f\"".into(),
        "  done".into(),
        "}".into(),
        "skills() {".into(),
        "  [ -d \"$1\" ] || return 0".into(),
        "  find -L \"$1\" -mindepth 2 -maxdepth 2 -type f -name SKILL.md 2>/dev/null | LC_ALL=C sort | while IFS= read -r f; do".into(),
        "    d=${f%/SKILL.md}; emit skill \"$2\" \"${d##*/}\" \"$f\"".into(),
        "  done".into(),
        "}".into(),
        String::new(), // placeholder removed below
    ]
}

fn scan_function_lines() -> Vec<String> {
    let mut lines = scan_functions().to_vec();
    lines.pop();
    lines
}

/// The folders pass: the user's and the repo's commands and skills for each
/// agent, then the plugins' manifest and the user settings whole, for the
/// plugin pass to read. `$1` is the home to read, the shell's own when empty.
/// Exit 3: no repo folder.
pub fn scan_command(root: &str, home: &str) -> Vec<String> {
    let mut lines = scan_function_lines();
    lines.extend([
        format!(
            "R=$(cd {} 2>/dev/null && pwd -P) || exit 3",
            tilde_quote(root)
        ),
        "H=${1:-$HOME}".into(),
        "cmds \"$H/.claude/commands\" user".into(),
        "skills \"$H/.claude/skills\" user".into(),
        "cmds \"$R/.claude/commands\" project".into(),
        "skills \"$R/.claude/skills\" project".into(),
        "skills \"$H/.codex/skills\" codex-user".into(),
        "skills \"$H/.agents/skills\" agents-user".into(),
        "skills \"$R/.codex/skills\" codex-project".into(),
        "skills \"$R/.agents/skills\" agents-project".into(),
        "m=\"$H/.claude/plugins/installed_plugins.json\"".into(),
        "[ -f \"$m\" ] && { printf 'plugins\\n-\\n-\\n'; cat \"$m\"; printf '\\0'; }".into(),
        "s=\"$H/.claude/settings.json\"".into(),
        "[ -f \"$s\" ] && { printf 'settings\\n-\\n-\\n'; cat \"$s\"; printf '\\0'; }".into(),
        "exit 0".into(),
    ]);
    let script = lines.join("\n");
    vec![
        "sh".into(),
        "-c".into(),
        script,
        "sh".into(),
        home.to_string(),
    ]
}

/// The plugin pass: each plugin's commands and skills, from key and path pairs
/// on the command line. A record's source is `plugin:<key>`, the
/// `name@marketplace` key, which `mentions_of` splits.
pub fn plugin_command(plugins: &[PluginDir]) -> Vec<String> {
    let mut lines = scan_function_lines();
    lines.extend([
        "while [ $# -ge 2 ]; do".into(),
        "  k=$1; p=$2; shift 2".into(),
        "  cmds \"$p/commands\" \"plugin:$k\"".into(),
        "  skills \"$p/skills\" \"plugin:$k\"".into(),
        "done".into(),
    ]);
    let script = lines.join("\n");
    let mut argv = vec!["sh".into(), "-c".into(), script, "sh".into()];
    for p in plugins {
        argv.push(p.key.clone());
        argv.push(p.path.clone());
    }
    argv
}

/// One record per NUL-ended block: three header lines (`kind`, `from`, `name`)
/// then the file's head.
pub fn parse_scan(out: &str) -> Vec<ScanRecord> {
    let mut records = Vec::new();
    for rec in out.split('\0') {
        if rec.is_empty() {
            continue;
        }
        let Some(a) = rec.find('\n') else { continue };
        let Some(b_rel) = rec[a + 1..].find('\n') else {
            continue;
        };
        let b = a + 1 + b_rel;
        let Some(c_rel) = rec[b + 1..].find('\n') else {
            continue;
        };
        let c = b + 1 + c_rel;
        records.push(ScanRecord {
            kind: rec[..a].to_string(),
            from: rec[a + 1..b].to_string(),
            name: rec[b + 1..c].to_string(),
            head: rec[c + 1..].to_string(),
        });
    }
    records
}

fn unquote(v: &str) -> &str {
    let bytes = v.as_bytes();
    if bytes.len() > 1
        && (bytes[0] == b'"' || bytes[0] == b'\'')
        && bytes[bytes.len() - 1] == bytes[0]
    {
        &v[1..v.len() - 1]
    } else {
        v
    }
}

/// Match `/^([A-Za-z_][\w-]*):\s*(.*)$/` using ASCII `\w` and JS `\s`.
fn parse_fm_line(line: &str) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    let first = *bytes.first()?;
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return None;
    }
    let mut i = 1;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
            i += 1;
        } else {
            break;
        }
    }
    if bytes.get(i) != Some(&b':') {
        return None;
    }
    let key = &line[..i];
    let rest = line[i + 1..].trim_start_matches(js_ws);
    Some((key, rest))
}

fn is_indented_continuation(line: &str) -> bool {
    let mut chars = line.chars();
    matches!(chars.next(), Some(c) if js_ws(c)) && chars.any(|c| !js_ws(c))
}

/// The `name` and `description` of a file's YAML frontmatter, read as the
/// agents write them: one line, quoted or not, or a folded (`>-`) or literal
/// (`|`) block on the indented lines after, joined into one line.
pub fn frontmatter(head: &str) -> Frontmatter {
    let Some(after) = head.strip_prefix("---") else {
        return Frontmatter::default();
    };
    let body = match after.find("\n---") {
        Some(pos) => &after[..pos],
        None => after,
    };
    let mut fields: HashMap<String, String> = HashMap::new();
    let mut key: Option<String> = None;
    let mut acc: Vec<String> = Vec::new();
    let flush = |key: &Option<String>, acc: &[String], fields: &mut HashMap<String, String>| {
        if let Some(k) = key {
            let joined = acc.join(" ");
            let squashed = js_squash_ws(&joined);
            fields.insert(k.clone(), js_trim(&squashed).to_string());
        }
    };
    for line in body.split('\n') {
        if let Some((k, rest)) = parse_fm_line(line) {
            flush(&key, &acc, &mut fields);
            key = Some(k.to_string());
            let v = js_trim(rest);
            acc = if matches!(v, ">-" | ">" | "|" | "|-") {
                Vec::new()
            } else {
                vec![unquote(v).to_string()]
            };
        } else if key.is_some() && is_indented_continuation(line) {
            acc.push(js_trim(line).to_string());
        }
    }
    flush(&key, &acc, &mut fields);
    Frontmatter {
        name: fields.remove("name").filter(|s| !s.is_empty()),
        description: fields.remove("description").filter(|s| !s.is_empty()),
    }
}

/// A command file's first line of text past its frontmatter, as its
/// description when it gives none.
pub fn first_line(head: &str) -> String {
    let body = if let Some(after) = head.strip_prefix("---") {
        match after.find("\n---") {
            Some(pos) => &after[pos + 4..],
            None => "",
        }
    } else {
        head
    };
    let Some(line) = body
        .split('\n')
        .map(js_trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
    else {
        return String::new();
    };
    if js_len(line) > 120 {
        format!("{}…", slice_units(line, 0, Some(119)))
    } else {
        line.to_string()
    }
}

/// The mentions the records name, in the scan's order. `.agents/skills` is
/// read by Codex and by Antigravity, so each of its skills is both's.
pub fn mentions_of(records: &[ScanRecord]) -> Vec<Mention> {
    let mut out = Vec::new();
    for r in records {
        if let Some(whose) = r.from.strip_prefix("agents-") {
            for harness in ["codex", "antigravity"] {
                let own = ScanRecord {
                    from: format!("codex-{whose}"),
                    ..r.clone()
                };
                out.extend(mentions_of(&[own]).into_iter().map(|m| Mention {
                    harness: harness.into(),
                    ..m
                }));
            }
            continue;
        }
        if r.kind != "command" && r.kind != "skill" {
            continue;
        }
        let codex = r.from.starts_with("codex-");
        let harness = if codex { "codex" } else { "claude" };
        let source = r.from.strip_prefix("codex-").unwrap_or(&r.from);
        let key = source.strip_prefix("plugin:");
        let plugin = key.map(|k| match k.find('@') {
            Some(at) if at > 0 => &k[..at],
            _ => k,
        });
        let from = match plugin {
            Some(p) => format!("plugin:{p}"),
            None => source.to_string(),
        };
        let parts: Vec<&str> = r.name.split('/').collect();
        let leaf = parts.last().copied().unwrap_or("");
        if leaf.is_empty() {
            continue;
        }
        let name = match plugin {
            Some(p) => format!("{p}:{leaf}"),
            None => leaf.to_string(),
        };
        let fm = frontmatter(&r.head);
        let owner = key.map(String::from);
        if r.kind == "command" {
            let folder = parts[..parts.len() - 1].join("/");
            let from = if folder.is_empty() {
                from
            } else {
                format!("{from}:{folder}")
            };
            let description = fm.description.unwrap_or_else(|| first_line(&r.head));
            out.push(Mention {
                name,
                kind: "command".into(),
                harness: harness.into(),
                from,
                description,
                alias: None,
                plugin: owner,
            });
        } else {
            let alias = fm.name.filter(|n| n != leaf);
            let description = fm.description.unwrap_or_default();
            out.push(Mention {
                name,
                kind: "skill".into(),
                harness: harness.into(),
                from,
                description,
                alias,
                plugin: owner,
            });
        }
    }
    out
}

fn json_obj(text: &str) -> serde_json::Map<String, Value> {
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    }
}

/// The plugins Claude Code loads: every one in the manifest, less those the
/// settings (or the manifest itself) switch off. The manifest keys a plugin as
/// `name@marketplace` with one install per scope.
pub fn enabled_plugins(manifest: &str, settings: &str) -> Vec<PluginDir> {
    let m = json_obj(manifest);
    let s = json_obj(settings);
    let empty = serde_json::Map::new();
    let installed = m
        .get("plugins")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let on_by_settings = s
        .get("enabledPlugins")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let on_by_manifest = m
        .get("enabledPlugins")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let mut out = Vec::new();
    for (key, installs) in installed {
        let on = on_by_settings
            .get(key)
            .filter(|v| !v.is_null())
            .or_else(|| on_by_manifest.get(key).filter(|v| !v.is_null()));
        if on == Some(&Value::Bool(false)) {
            continue;
        }
        let path = match installs {
            Value::Array(list) => list.iter().find_map(|i| {
                i.as_object()
                    .and_then(|o| o.get("installPath"))
                    .and_then(Value::as_str)
                    .filter(|p| !p.is_empty())
            }),
            other => other
                .as_object()
                .and_then(|o| o.get("installPath"))
                .and_then(Value::as_str)
                .filter(|p| !p.is_empty()),
        };
        let Some(path) = path else { continue };
        let name = match key.find('@') {
            Some(at) if at > 0 => &key[..at],
            _ => key.as_str(),
        };
        out.push(PluginDir {
            name: name.to_string(),
            key: key.clone(),
            path: path.to_string(),
        });
    }
    out
}

/// Raw `(name, description)` table for `BUILTIN_MENTIONS`.
const BUILTIN_SPECS: &[(&str, &str)] = &[
    (
        "compact",
        "Summarize the conversation so far and go on from the summary",
    ),
    ("clear", "Forget the conversation so far"),
    ("init", "Write a CLAUDE.md for this repo"),
    ("code-review", "Review the current diff for bugs"),
    (
        "simplify",
        "Review the changed code for reuse and simplification, then apply the fixes",
    ),
    (
        "security-review",
        "Review the current diff for security problems",
    ),
];

/// The commands `agy` 1.6 lists for a session, to offer until one has said
/// its own.
const AGY_SPECS: &[(&str, &str)] = &[
    (
        "goal",
        "Run until the specified goal is completely finished.",
    ),
    ("plan", "Plan carefully before executing a task."),
    (
        "compact",
        "Compact the conversation now (summarize history to free up the context window).",
    ),
    (
        "schedule",
        "Run an instruction on a recurring schedule or as a one-time timer.",
    ),
    ("browser", "Invoke a browser agent for web tasks."),
    ("grill-me", "Interview me to align on a plan."),
    (
        "teamwork",
        "Invoke a team of agents to autonomously tackle large projects.",
    ),
    (
        "learn",
        "Reflect on recent successes or corrections to capture reusable skills or rules.",
    ),
    (
        "boost",
        "Invoke the Boost multi-agent orchestrator for complex tasks.",
    ),
    ("usage", "Show session token usage and account quota"),
];

/// All of the CLIs' own commands a headless run takes as a message
/// (`BUILTIN_MENTIONS` in `src/core/mentions.ts`).
pub fn all_builtin_mentions() -> Vec<Mention> {
    BUILTIN_SPECS
        .iter()
        .map(|spec| ("claude", spec))
        .chain(AGY_SPECS.iter().map(|spec| ("antigravity", spec)))
        .map(|(harness, &(name, description))| Mention {
            name: name.into(),
            kind: "builtin".into(),
            harness: harness.into(),
            from: "builtin".into(),
            description: description.into(),
            alias: None,
            plugin: None,
        })
        .collect()
}

fn from_rank(from: &str) -> u8 {
    if from.starts_with("project") {
        0
    } else if from.starts_with("user") {
        1
    } else if from == "builtin" {
        2
    } else {
        3
    }
}

fn kind_rank(kind: &str) -> u8 {
    match kind {
        "skill" => 0,
        "command" => 1,
        "builtin" => 2,
        _ => 3,
    }
}

/// The repo's own first, then the user's, the CLI's, the plugins', by name
/// within; one row per name for an agent, as the CLI lists them, so a repo's
/// skill hides the user's of the same name. A skill and a command of one name
/// keep the skill, which the CLI lists and a loadout turns off.
pub fn sort_mentions(words: &[Mention]) -> Vec<Mention> {
    let mut sorted = words.to_vec();
    sorted.sort_by(|a, b| {
        from_rank(&a.from)
            .cmp(&from_rank(&b.from))
            .then_with(|| locale_cmp(&a.name, &b.name))
            .then_with(|| kind_rank(&a.kind).cmp(&kind_rank(&b.kind)))
    });
    let mut seen = HashSet::new();
    sorted
        .into_iter()
        .filter(|w| seen.insert(format!("{} {}", w.harness, w.name)))
        .collect()
}

fn text_of<'a>(records: &'a [ScanRecord], kind: &str) -> &'a str {
    records
        .iter()
        .find(|r| r.kind == kind)
        .map(|r| r.head.as_str())
        .unwrap_or("")
}

struct CacheEntry {
    at: Instant,
    cell: Arc<OnceCell<Vec<Mention>>>,
}

/// Holds the CLI command sets observed from run init messages and the TTL
/// cache of scanned repo mentions. The top-level functions operate on a
/// process-wide singleton registry.
#[derive(Default)]
pub struct MentionsRegistry {
    cli_commands: Mutex<HashMap<String, HashSet<String>>>,
    /// the commands an agent lists for itself once a session is open, by
    /// harness (Antigravity's, over ACP)
    agent_commands: Mutex<HashMap<String, Vec<Mention>>>,
    cache: Mutex<HashMap<String, CacheEntry>>,
}

impl MentionsRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record what a run's init message listed as the CLI's commands. From then
    /// on the built-ins offered are those among them, and the held lists go
    /// when the set changed.
    pub fn note_cli_commands<S: AsRef<str>>(&self, harness: &str, names: &[S]) {
        let next: HashSet<String> = names.iter().map(|s| s.as_ref().to_string()).collect();
        let mut cmds = self.cli_commands.lock().unwrap_or_else(|e| e.into_inner());
        if cmds.get(harness) == Some(&next) {
            return;
        }
        cmds.insert(harness.to_string(), next);
        drop(cmds);
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// Records the commands an ACP agent listed for its session in `cwd`
    /// (`availableCommands`): its own, which its `/` menu offers from then
    /// on. It lists the folder's skills among them; those are read off the
    /// disk, and would not be there in another repo.
    pub fn note_agent_commands(
        &self,
        harness: &str,
        cwd: &str,
        listed: Option<&serde_json::Value>,
    ) {
        let skills = Path::new(cwd).join(".agents/skills");
        let next: Vec<Mention> = listed
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|c| {
                let name = c.get("name")?.as_str()?.trim_start_matches('/');
                let about = c.get("description").and_then(|d| d.as_str()).unwrap_or("");
                let own = !name.is_empty() && !skills.join(name).join("SKILL.md").is_file();
                own.then(|| Mention {
                    name: name.into(),
                    kind: "builtin".into(),
                    harness: harness.into(),
                    from: "builtin".into(),
                    description: first_line(about),
                    alias: None,
                    plugin: None,
                })
            })
            .collect();
        let mut held = self
            .agent_commands
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if held.get(harness) == Some(&next) {
            return;
        }
        held.insert(harness.to_string(), next);
        drop(held);
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// The built-ins to offer: all of them until a run's init has said which
    /// the CLI has, then those it named; for an agent that lists its own,
    /// that list in their place.
    pub fn builtin_mentions(&self) -> Vec<Mention> {
        let cmds = self.cli_commands.lock().unwrap_or_else(|e| e.into_inner());
        let listed = self
            .agent_commands
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        all_builtin_mentions()
            .into_iter()
            .filter(|w| !listed.contains_key(&w.harness))
            .filter(|w| cmds.get(&w.harness).is_none_or(|set| set.contains(&w.name)))
            .chain(listed.values().flatten().cloned())
            .collect()
    }

    /// Every mention for a repo, read where it lives: the folders pass, then
    /// the plugin pass for the plugins the manifest and settings enable, then
    /// the CLI's own commands. `home` is for tests; the host's own otherwise.
    pub async fn scan_mentions(
        &self,
        repo_path: &str,
        home: &str,
    ) -> Result<Vec<Mention>, FinderError> {
        let loc = parse_locator(repo_path);
        let opts = ExecOptions {
            timeout_ms: Some(30_000),
            ..Default::default()
        };
        let cmd = scan_command(&loc.path, home);
        let r = on_host(loc.host.as_deref(), &cmd, &opts).await;
        if r.code == 3 {
            return Err(FinderError::new(404, format!("no folder at {}", loc.path)));
        }
        if r.code == 255 && loc.host.is_some() {
            let host = loc.host.as_deref().unwrap_or("");
            let detail = js_trim(&r.stderr);
            let msg = if detail.is_empty() {
                "connection failed"
            } else {
                detail
            };
            return Err(FinderError::new(502, format!("ssh {host}: {msg}")));
        }
        if r.code != 0 {
            let detail = js_trim(&r.stderr);
            let msg = if detail.is_empty() {
                "could not read the agent's commands".to_string()
            } else {
                detail.to_string()
            };
            return Err(FinderError::new(500, msg));
        }
        let records = parse_scan(&r.stdout);
        let mut words = mentions_of(&records);
        let plugins = enabled_plugins(text_of(&records, "plugins"), text_of(&records, "settings"));
        if !plugins.is_empty() {
            let pcmd = plugin_command(&plugins);
            let p = on_host(loc.host.as_deref(), &pcmd, &opts).await;
            if p.code == 0 {
                words.extend(mentions_of(&parse_scan(&p.stdout)));
            }
        }
        words.extend(self.builtin_mentions());
        Ok(sort_mentions(&words))
    }

    /// `scan_mentions`, held for `MENTIONS_TTL` per repo so a menu that opens
    /// on every keystroke reads the folders once. A failed read is not held.
    pub async fn list_mentions(&self, repo_path: &str) -> Result<Vec<Mention>, FinderError> {
        self.list_mentions_with_home(repo_path, "").await
    }

    async fn list_mentions_with_home(
        &self,
        repo_path: &str,
        home: &str,
    ) -> Result<Vec<Mention>, FinderError> {
        let now = Instant::now();
        let ttl = Duration::from_millis(MENTIONS_TTL);
        let cell = {
            let mut map = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(hit) = map.get(repo_path)
                && now.duration_since(hit.at) < ttl
            {
                hit.cell.clone()
            } else {
                let cell = Arc::new(OnceCell::new());
                map.insert(
                    repo_path.to_string(),
                    CacheEntry {
                        at: now,
                        cell: cell.clone(),
                    },
                );
                cell
            }
        };
        match cell
            .get_or_try_init(|| self.scan_mentions(repo_path, home))
            .await
        {
            Ok(words) => Ok(words.clone()),
            Err(err) => {
                let mut map = self.cache.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(hit) = map.get(repo_path)
                    && Arc::ptr_eq(&hit.cell, &cell)
                {
                    map.remove(repo_path);
                }
                Err(err)
            }
        }
    }
}

fn global_registry() -> &'static MentionsRegistry {
    static REGISTRY: OnceLock<MentionsRegistry> = OnceLock::new();
    REGISTRY.get_or_init(MentionsRegistry::new)
}

/// What a run's init message listed as the CLI's commands: from then on the
/// built-ins offered are those among them, and the held lists go when the set
/// changed.
pub fn note_cli_commands<S: AsRef<str>>(harness: &str, names: &[S]) {
    global_registry().note_cli_commands(harness, names);
}

/// What an ACP agent listed as its session's commands.
pub fn note_agent_commands(harness: &str, cwd: &str, listed: Option<&serde_json::Value>) {
    global_registry().note_agent_commands(harness, cwd, listed);
}

/// The built-ins to offer: all of them until a run's init has said which the
/// CLI has, then those it named, or what an agent listed for itself.
pub fn builtin_mentions() -> Vec<Mention> {
    global_registry().builtin_mentions()
}

/// Every mention for a repo, read where it lives. `home` is for tests; pass
/// `""` to use the host's own `$HOME`.
pub async fn scan_mentions(repo_path: &str, home: &str) -> Result<Vec<Mention>, FinderError> {
    global_registry().scan_mentions(repo_path, home).await
}

/// `scan_mentions`, held for `MENTIONS_TTL` per repo so a menu that opens on
/// every keystroke reads the folders once. A failed read is not held.
pub async fn list_mentions(repo_path: &str) -> Result<Vec<Mention>, FinderError> {
    global_registry().list_mentions(repo_path).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pathx::join;
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    #[test]
    fn an_agents_own_list_of_commands_is_offered_once_it_has_said_it() {
        let reg = MentionsRegistry::new();
        let of = |reg: &MentionsRegistry| -> Vec<(String, String)> {
            reg.builtin_mentions()
                .into_iter()
                .filter(|w| w.harness == "antigravity")
                .map(|w| (w.name, w.description))
                .collect()
        };
        // until then, the ones it is known to have
        assert!(of(&reg).iter().any(|(name, _)| name == "goal"));
        assert!(of(&reg).iter().any(|(name, _)| name == "usage"));
        let repo = TempDir::new().unwrap();
        let skill = repo.path().join(".agents/skills/tidy");
        fs::create_dir_all(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), "---\nname: tidy\n---\n").unwrap();
        let cwd = repo.path().to_string_lossy();
        let listed = json!([
            { "name": "goal", "description": "Run until done.\nMore." },
            { "name": "/plan" },
            { "name": "tidy", "description": "this repo's, read off its disk" },
            { "description": "no name" },
        ]);
        reg.note_agent_commands("antigravity", &cwd, Some(&listed));
        assert_eq!(
            of(&reg),
            [
                ("goal".to_string(), "Run until done.".to_string()),
                ("plan".to_string(), String::new())
            ]
        );
        reg.note_agent_commands("antigravity", &cwd, None);
        assert!(of(&reg).is_empty());
    }

    #[test]
    fn frontmatter_plain_quoted_and_folded_values() {
        assert_eq!(
            frontmatter("---\nname: \"cli-anything-ripe\"\ndescription: Drive ripe\n---\n# body"),
            Frontmatter {
                name: Some("cli-anything-ripe".into()),
                description: Some("Drive ripe".into()),
            }
        );
        assert_eq!(
            frontmatter(
                "---\nname: app-video\ndescription: >-\n  Turns one of Eric's apps into\n  a video\nallowed-tools: Bash\n---\n"
            ),
            Frontmatter {
                name: Some("app-video".into()),
                description: Some("Turns one of Eric's apps into a video".into()),
            }
        );
        assert_eq!(
            frontmatter("---\ndescription: |\n  one\n  two\n---\n"),
            Frontmatter {
                name: None,
                description: Some("one two".into()),
            }
        );
    }

    #[test]
    fn frontmatter_none_or_unclosed() {
        assert_eq!(
            frontmatter("# just a command\n"),
            Frontmatter {
                name: None,
                description: None,
            }
        );
        assert_eq!(
            frontmatter("---\ndescription: open\n"),
            Frontmatter {
                name: None,
                description: Some("open".into()),
            }
        );
    }

    #[test]
    fn first_line_past_frontmatter_skips_headings_and_cuts_long_ones() {
        assert_eq!(
            first_line("---\nmodel: haiku\n---\n\n# Commit\n\nLet's commit the changes.\n"),
            "Let's commit the changes."
        );
        assert_eq!(
            first_line("Reply with PINEAPPLE.\n"),
            "Reply with PINEAPPLE."
        );
        let long = first_line(&"x".repeat(200));
        assert_eq!(js_len(&long), 120);
        assert!(long.ends_with('…'));
        assert_eq!(first_line("---\nopen\n"), "");
    }

    fn sample_scan_output() -> String {
        [
            "command\nuser\ncommit\n---\ndescription: Commit it\n---\nbody",
            "command\nuser\nfrontend/component\nMake a component.",
            "skill\nuser\nripe\n---\nname: cli-anything-ripe\ndescription: Drive ripe\n---\n",
            "skill\nproject\nredeploy\n---\nname: redeploy\ndescription: Redeploy the mini\n---\n",
            "skill\ncodex-user\nbuzz\n---\ndescription: Buzz\n---\n",
            "command\nplugin:vercel@official\ndeploy\n---\ndescription: Deploy\n---\n",
            "skill\nplugin:superpowers@market\nbrainstorming\n---\nname: brainstorming\ndescription: Think first\n---\n",
            "plugins\n-\n-\n{}",
            "garbage",
            "",
        ]
        .join("\0")
    }

    #[test]
    fn parse_scan_one_record_per_nul_block() {
        let records = parse_scan(&sample_scan_output());
        assert_eq!(records.len(), 8);
        assert_eq!(
            records[0],
            ScanRecord {
                kind: "command".into(),
                from: "user".into(),
                name: "commit".into(),
                head: "---\ndescription: Commit it\n---\nbody".into(),
            }
        );
        assert_eq!(
            records[7],
            ScanRecord {
                kind: "plugins".into(),
                from: "-".into(),
                name: "-".into(),
                head: "{}".into(),
            }
        );
    }

    #[test]
    fn mentions_of_names_sources_aliases_and_descriptions() {
        let words = mentions_of(&parse_scan(&sample_scan_output()));
        assert_eq!(
            serde_json::to_value(&words).unwrap(),
            json!([
                { "name": "commit", "kind": "command", "harness": "claude", "from": "user", "description": "Commit it" },
                { "name": "component", "kind": "command", "harness": "claude", "from": "user:frontend", "description": "Make a component." },
                { "name": "ripe", "kind": "skill", "harness": "claude", "from": "user", "description": "Drive ripe", "alias": "cli-anything-ripe" },
                { "name": "redeploy", "kind": "skill", "harness": "claude", "from": "project", "description": "Redeploy the mini" },
                { "name": "buzz", "kind": "skill", "harness": "codex", "from": "user", "description": "Buzz" },
                { "name": "vercel:deploy", "kind": "command", "harness": "claude", "from": "plugin:vercel", "description": "Deploy", "plugin": "vercel@official" },
                { "name": "superpowers:brainstorming", "kind": "skill", "harness": "claude", "from": "plugin:superpowers", "description": "Think first", "plugin": "superpowers@market" },
            ])
        );
    }

    #[test]
    fn sort_mentions_orders_project_user_builtin_plugin() {
        let mut combined = mentions_of(&parse_scan(&sample_scan_output()));
        combined.extend(all_builtin_mentions());
        let names: Vec<String> = sort_mentions(&combined)
            .into_iter()
            .map(|w| format!("{} {}", w.from, w.name))
            .collect();
        assert_eq!(&names[..2], &["project redeploy", "user buzz"]);
        let idx = |s: &str| names.iter().position(|n| n == s).unwrap();
        assert!(idx("builtin compact") < idx("plugin:superpowers superpowers:brainstorming"));
        assert!(idx("user ripe") < idx("builtin clear"));
    }

    #[test]
    fn sort_mentions_one_row_per_name_for_an_agent() {
        let twice = parse_scan(
            &[
                "skill\nuser\ndesk\n---\ndescription: Mail\n---\n",
                "command\nuser\ndesk\nMail",
                "skill\nproject\ndesk\n---\ndescription: This repo's\n---\n",
                "skill\ncodex-user\ndesk\n---\ndescription: Codex's\n---\n",
            ]
            .join("\0"),
        );
        let rows: Vec<String> = sort_mentions(&mentions_of(&twice))
            .into_iter()
            .map(|w| format!("{} {} {}: {}", w.harness, w.from, w.name, w.description))
            .collect();
        assert_eq!(
            rows,
            vec![
                "claude project desk: This repo's",
                "codex user desk: Codex's"
            ]
        );
    }

    #[test]
    fn sort_mentions_skill_beats_command_of_same_name() {
        let both = parse_scan(
            &[
                "command\nuser\nvisual-plan\nPlan it.",
                "skill\nuser\nvisual-plan\n---\ndescription: The skill\n---\n",
                "command\nplugin:vercel@official\nbootstrap\nBoot it.",
                "skill\nplugin:vercel@official\nbootstrap\n---\ndescription: The plugin's skill\n---\n",
            ]
            .join("\0"),
        );
        let rows: Vec<String> = sort_mentions(&mentions_of(&both))
            .into_iter()
            .map(|w| format!("{} {} {}", w.kind, w.from, w.name))
            .collect();
        assert_eq!(
            rows,
            vec![
                "skill user visual-plan",
                "skill plugin:vercel vercel:bootstrap"
            ]
        );
    }

    #[test]
    fn enabled_plugins_settings_wins_then_manifest_else_on() {
        let manifest = json!({
            "version": 2,
            "plugins": {
                "vercel@official": [{ "scope": "user", "installPath": "/p/vercel/1" }],
                "telegram@official": [{ "scope": "user", "installPath": "/p/telegram/1" }],
                "ctx@ctx": [{ "scope": "user", "installPath": "/p/ctx/1" }],
                "broken@x": [{ "scope": "user" }],
            },
            "enabledPlugins": { "ctx@ctx": false },
        })
        .to_string();
        let settings = json!({
            "enabledPlugins": { "telegram@official": false, "ctx@ctx": true }
        })
        .to_string();
        assert_eq!(
            enabled_plugins(&manifest, &settings),
            vec![
                PluginDir {
                    name: "vercel".into(),
                    key: "vercel@official".into(),
                    path: "/p/vercel/1".into(),
                },
                PluginDir {
                    name: "ctx".into(),
                    key: "ctx@ctx".into(),
                    path: "/p/ctx/1".into(),
                },
            ]
        );
        assert_eq!(
            enabled_plugins(&manifest, ""),
            vec![
                PluginDir {
                    name: "vercel".into(),
                    key: "vercel@official".into(),
                    path: "/p/vercel/1".into(),
                },
                PluginDir {
                    name: "telegram".into(),
                    key: "telegram@official".into(),
                    path: "/p/telegram/1".into(),
                },
            ]
        );
        assert_eq!(enabled_plugins("not json", "{"), vec![]);
    }

    #[test]
    fn enabled_plugins_two_marketplaces_keep_keys() {
        let two = json!({
            "plugins": {
                "foo@a": [{ "installPath": "/p/a/foo" }],
                "foo@b": [{ "installPath": "/p/b/foo" }],
            }
        })
        .to_string();
        assert_eq!(
            enabled_plugins(&two, ""),
            vec![
                PluginDir {
                    name: "foo".into(),
                    key: "foo@a".into(),
                    path: "/p/a/foo".into(),
                },
                PluginDir {
                    name: "foo".into(),
                    key: "foo@b".into(),
                    path: "/p/b/foo".into(),
                },
            ]
        );
    }

    fn setup_fixture() -> (TempDir, String, String) {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().to_string_lossy().into_owned();
        let home = join(&root, "home");
        let repo = join(&root, "repo");
        let plugin = join(&join(&root, "plugins"), "vercel");
        let off = join(&join(&root, "plugins"), "telegram");
        let linked = join(&join(&root, "elsewhere"), "ripe");
        for d in [
            join(&home, ".claude/commands/frontend"),
            join(&home, ".claude/skills/desk"),
            join(&home, ".codex/skills/buzz"),
            join(&repo, ".claude/skills/redeploy"),
            join(&repo, ".claude/skills/empty"),
            join(&plugin, "commands"),
            join(&plugin, "skills/eve"),
            join(&off, "skills/chat"),
            linked.clone(),
            join(&home, ".claude/plugins"),
        ] {
            fs::create_dir_all(&d).unwrap();
        }
        fs::write(
            join(&home, ".claude/commands/commit.md"),
            "---\ndescription: Commit it\n---\nCommit.\n",
        )
        .unwrap();
        fs::write(
            join(&home, ".claude/commands/frontend/component.md"),
            "Make a component.\n",
        )
        .unwrap();
        fs::write(
            join(&home, ".claude/skills/desk/SKILL.md"),
            "---\nname: desk\ndescription: >-\n  Triage the\n  mail\n---\n",
        )
        .unwrap();
        fs::write(
            join(&linked, "SKILL.md"),
            "---\nname: \"cli-anything-ripe\"\ndescription: Drive ripe\n---\n",
        )
        .unwrap();
        symlink(&linked, join(&home, ".claude/skills/ripe")).unwrap();
        fs::write(
            join(&home, ".codex/skills/buzz/SKILL.md"),
            "---\ndescription: Buzz\n---\n",
        )
        .unwrap();
        fs::write(
            join(&repo, ".claude/skills/redeploy/SKILL.md"),
            "---\nname: redeploy\ndescription: Redeploy the mini\n---\n",
        )
        .unwrap();
        fs::write(
            join(&plugin, "commands/deploy.md"),
            "---\ndescription: Deploy\n---\n",
        )
        .unwrap();
        fs::write(
            join(&plugin, "skills/eve/SKILL.md"),
            "---\nname: eve\ndescription: Eve\n---\n",
        )
        .unwrap();
        fs::write(
            join(&off, "skills/chat/SKILL.md"),
            "---\nname: chat\ndescription: Off\n---\n",
        )
        .unwrap();
        fs::write(
            join(&home, ".claude/plugins/installed_plugins.json"),
            json!({
                "plugins": {
                    "vercel@official": [{ "installPath": plugin }],
                    "telegram@official": [{ "installPath": off }],
                }
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            join(&home, ".claude/settings.json"),
            json!({ "enabledPlugins": { "telegram@official": false } }).to_string(),
        )
        .unwrap();
        (scratch, home, repo)
    }

    #[tokio::test]
    async fn scan_mentions_reads_user_repo_plugins_and_builtins_through_links() {
        let (_scratch, home, repo) = setup_fixture();
        let words = scan_mentions(&repo, &home).await.unwrap();
        let by: HashMap<String, &Mention> = words
            .iter()
            .map(|w| (format!("{} {}", w.harness, w.name), w))
            .collect();
        let m = by["claude commit"];
        assert_eq!(
            (m.kind.as_str(), m.from.as_str(), m.description.as_str()),
            ("command", "user", "Commit it")
        );
        let m = by["claude component"];
        assert_eq!(
            (m.kind.as_str(), m.from.as_str(), m.description.as_str()),
            ("command", "user:frontend", "Make a component.")
        );
        let m = by["claude desk"];
        assert_eq!(
            (m.kind.as_str(), m.from.as_str(), m.description.as_str()),
            ("skill", "user", "Triage the mail")
        );
        let m = by["claude ripe"];
        assert_eq!(
            (m.kind.as_str(), m.from.as_str(), m.alias.as_deref()),
            ("skill", "user", Some("cli-anything-ripe"))
        );
        let m = by["claude redeploy"];
        assert_eq!((m.kind.as_str(), m.from.as_str()), ("skill", "project"));
        let m = by["codex buzz"];
        assert_eq!(
            (m.kind.as_str(), m.from.as_str(), m.description.as_str()),
            ("skill", "user", "Buzz")
        );
        let m = by["claude vercel:deploy"];
        assert_eq!(
            (m.kind.as_str(), m.from.as_str(), m.plugin.as_deref()),
            ("command", "plugin:vercel", Some("vercel@official"))
        );
        let m = by["claude vercel:eve"];
        assert_eq!(
            (m.kind.as_str(), m.from.as_str(), m.plugin.as_deref()),
            ("skill", "plugin:vercel", Some("vercel@official"))
        );
        assert_eq!(by["claude compact"].kind, "builtin");
        assert!(!by.contains_key("claude telegram:chat"));
        assert!(!by.contains_key("claude empty"));
        assert_eq!(words[0].name, "redeploy");
    }

    #[tokio::test]
    async fn scan_mentions_missing_repo_returns_404() {
        let (scratch, home, _repo) = setup_fixture();
        let nope = join(&scratch.path().to_string_lossy(), "nope");
        let err = scan_mentions(&nope, &home).await.unwrap_err();
        assert_eq!(err.status, 404);
    }

    #[tokio::test]
    async fn note_cli_commands_filters_builtins_and_invalidates_cache() {
        let (_scratch, home, repo) = setup_fixture();
        let reg = MentionsRegistry::new();
        let names: Vec<String> = all_builtin_mentions().into_iter().map(|w| w.name).collect();
        reg.note_cli_commands("claude", &names);
        assert_eq!(
            reg.builtin_mentions()
                .into_iter()
                .map(|w| w.name)
                .collect::<Vec<_>>(),
            names
        );

        // Prime cache
        let cached = reg.list_mentions_with_home(&repo, &home).await.unwrap();
        assert_eq!(
            cached.iter().filter(|w| w.kind == "builtin").count(),
            names.len()
        );

        reg.note_cli_commands("claude", &["compact", "clear", "model", "zq"]);
        assert_eq!(
            reg.builtin_mentions()
                .into_iter()
                .filter(|w| w.harness == "claude")
                .map(|w| w.name)
                .collect::<Vec<_>>(),
            vec!["compact", "clear"]
        );
        // Codex's list says nothing about Claude's
        reg.note_cli_commands("codex", &[] as &[&str]);
        let words = reg.list_mentions_with_home(&repo, &home).await.unwrap();
        assert_eq!(
            words
                .iter()
                .filter(|w| w.kind == "builtin" && w.harness == "claude")
                .map(|w| w.name.as_str())
                .collect::<Vec<_>>(),
            vec!["clear", "compact"]
        );
        reg.note_cli_commands("claude", &names);
        assert_eq!(reg.builtin_mentions(), all_builtin_mentions());
    }

    #[tokio::test]
    async fn list_mentions_does_not_cache_failed_reads() {
        let (scratch, home, _repo) = setup_fixture();
        let reg = MentionsRegistry::new();
        let missing = join(&scratch.path().to_string_lossy(), "will-appear");
        assert_eq!(
            reg.list_mentions_with_home(&missing, &home)
                .await
                .unwrap_err()
                .status,
            404
        );
        fs::create_dir_all(&missing).unwrap();
        let ok = reg.list_mentions_with_home(&missing, &home).await.unwrap();
        assert!(!ok.is_empty());
    }
}
