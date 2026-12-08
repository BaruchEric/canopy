//! The only code that writes an agent's MCP config (`src/core/kitmcp.ts`).
//! Codex's `config.toml` is spliced as text so every byte outside canopy's
//! marked tables stays, and written in place. Claude's servers go through its
//! own CLI.

use crate::exec::{ExecOptions, ExecResult, first_line, on_host};
use crate::kit::{
    KitAction, KitApplyFailed, KitMcpAction, KitMcpEntry, KitMcpFormat, KitMcpOwned, KitMcpSeen,
};
use crate::pathx::js_trim;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::LazyLock;

pub const MARKER: &str = "# canopy-kit: managed";
pub const OWNED_FILE: &str = ".canopy-kit-mcp.json";

pub type HostRun = Box<
    dyn Fn(
            Option<String>,
            Vec<String>,
            ExecOptions,
        ) -> Pin<Box<dyn Future<Output = ExecResult> + Send>>
        + Send
        + Sync,
>;

pub struct McpIo<'a> {
    pub host: Option<&'a str>,
    pub env: &'a [(String, String)],
    pub run: Option<&'a HostRun>,
}

impl<'a> McpIo<'a> {
    pub async fn exec(&self, cmd: Vec<String>, opts: ExecOptions) -> ExecResult {
        if let Some(run) = self.run {
            run(self.host.map(str::to_string), cmd, opts).await
        } else {
            on_host(self.host, &cmd, &opts).await
        }
    }
}

static TABLE_HEADER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*\[([^\[\]]*)\]\s*(#.*)?$").unwrap());
static ARRAY_TABLE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*\[\[").unwrap());
static BARE_KEY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]+$").unwrap());

fn toml_path(line: &str) -> Option<Vec<String>> {
    let caps = TABLE_HEADER_RE.captures(line)?;
    let s = caps.get(1)?.as_str();
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let seg = if bytes[i] == b'"' {
            let start = i;
            i += 1;
            let mut esc = false;
            while i < bytes.len() {
                if esc {
                    esc = false;
                } else if bytes[i] == b'\\' {
                    esc = true;
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            serde_json::from_str::<String>(&s[start..i]).ok()?
        } else if bytes[i] == b'\'' {
            i += 1;
            let start = i;
            while i < bytes.len() && bytes[i] != b'\'' {
                i += 1;
            }
            if i >= bytes.len() {
                return None;
            }
            let seg = s[start..i].to_string();
            i += 1;
            seg
        } else {
            let start = i;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-')
            {
                i += 1;
            }
            if i == start {
                return None;
            }
            s[start..i].to_string()
        };
        out.push(seg);
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() {
            if bytes[i] == b'.' {
                i += 1;
            } else {
                return None;
            }
        }
    }
    Some(out)
}

fn under(path: Option<&[String]>, name: &str) -> bool {
    matches!(path, Some([first, second, ..]) if first == "mcp_servers" && second == name)
}

fn toml_to_json(v: &toml::Value) -> Value {
    match v {
        toml::Value::String(s) => Value::String(s.clone()),
        toml::Value::Integer(n) => json!(*n),
        toml::Value::Float(f) => json!(*f),
        toml::Value::Boolean(b) => Value::Bool(*b),
        toml::Value::Datetime(d) => Value::String(d.to_string()),
        toml::Value::Array(arr) => Value::Array(arr.iter().map(toml_to_json).collect()),
        toml::Value::Table(tbl) => {
            let mut m = Map::new();
            for (k, val) in tbl {
                m.insert(k.clone(), toml_to_json(val));
            }
            Value::Object(m)
        }
    }
}

/// The servers `config.toml` defines, or `None` when it does not parse.
pub fn codex_servers(text: &str) -> Option<BTreeMap<String, KitMcpEntry>> {
    let parsed: toml::Value = text.parse().ok()?;
    let toml::Value::Table(root) = parsed else {
        return Some(BTreeMap::new());
    };
    let Some(toml::Value::Table(servers)) = root.get("mcp_servers") else {
        return Some(BTreeMap::new());
    };
    let mut out = BTreeMap::new();
    for (k, v) in servers {
        if let toml::Value::Table(tbl) = v {
            let mut entry = Map::new();
            for (ek, ev) in tbl {
                entry.insert(ek.clone(), toml_to_json(ev));
            }
            out.insert(k.clone(), entry);
        }
    }
    Some(out)
}

fn table_end(lines: &[&str], from: usize, name: &str) -> usize {
    let mut j = from;
    while j < lines.len() {
        let l = lines[j];
        if js_trim(l) == MARKER || ARRAY_TABLE_RE.is_match(l) {
            break;
        }
        let p = toml_path(l);
        if p.is_some() && !under(p.as_deref(), name) {
            break;
        }
        j += 1;
    }
    while j > from {
        let l = js_trim(lines[j - 1]);
        if !l.is_empty() && (!l.starts_with('#') || l == MARKER) {
            break;
        }
        j -= 1;
    }
    j
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexBlock {
    pub name: String,
    pub start: usize,
    pub end: usize,
}

/// Canopy's marked `[mcp_servers.<name>]` blocks in `config.toml`.
pub fn codex_blocks(text: &str) -> Vec<CodexBlock> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if js_trim(lines[i]) != MARKER {
            i += 1;
            continue;
        }
        let head = lines.get(i + 1).and_then(|l| toml_path(l));
        if let Some(head) = head
            && head.len() == 2
            && head[0] == "mcp_servers"
        {
            let name = head[1].clone();
            let end = table_end(&lines, i + 2, &name);
            out.push(CodexBlock {
                name,
                start: i,
                end,
            });
            i = end;
            continue;
        }
        i += 1;
    }
    out
}

enum ForeignRegion {
    None,
    Found(usize, usize),
    Error(String),
}

fn foreign_region(lines: &[&str], name: &str) -> ForeignRegion {
    let Some(start) = lines.iter().position(|l| {
        let p = toml_path(l);
        under(p.as_deref(), name) && p.as_ref().is_some_and(|v| v.len() == 2)
    }) else {
        return ForeignRegion::None;
    };
    let end = table_end(lines, start + 1, name);
    if lines[end..]
        .iter()
        .any(|l| under(toml_path(l).as_deref(), name))
    {
        return ForeignRegion::Error(format!(
            "config.toml splits [mcp_servers.{name}] across the file; adopt it by hand"
        ));
    }
    ForeignRegion::Found(start, end)
}

fn toml_key(k: &str) -> String {
    if BARE_KEY_RE.is_match(k) {
        k.to_string()
    } else {
        serde_json::to_string(k).unwrap_or_else(|_| format!("\"{k}\""))
    }
}

fn toml_value(v: &Value) -> Result<String, String> {
    match v {
        Value::String(s) => Ok(serde_json::to_string(s)
            .unwrap()
            .replace('\u{007f}', "\\u007f")),
        Value::Number(n) => Ok(n.to_string()),
        Value::Bool(b) => Ok(b.to_string()),
        Value::Array(arr) => {
            let items: Result<Vec<String>, String> = arr.iter().map(toml_value).collect();
            Ok(format!("[{}]", items?.join(", ")))
        }
        Value::Object(obj) => {
            let mut parts = Vec::with_capacity(obj.len());
            for (k, val) in obj {
                parts.push(format!("{} = {}", toml_key(k), toml_value(val)?));
            }
            Ok(format!("{{ {} }}", parts.join(", ")))
        }
        Value::Null => Err("config.toml takes strings, numbers, booleans, lists and tables".into()),
    }
}

/// One server as TOML: its own table, env and headers as inline tables.
pub fn codex_table(name: &str, entry: &KitMcpEntry, marked: bool) -> Result<String, String> {
    let mut lines = Vec::new();
    if marked {
        lines.push(MARKER.to_string());
    }
    lines.push(format!("[mcp_servers.{}]", toml_key(name)));
    for (k, v) in entry {
        lines.push(format!("{} = {}", toml_key(k), toml_value(v)?));
    }
    Ok(lines.join("\n"))
}

fn append_table(text: &str, table: &str) -> Vec<String> {
    let body = text.trim_end_matches('\n');
    let mut out = Vec::new();
    if !body.is_empty() {
        out.push(body.to_string());
        out.push(String::new());
    }
    out.extend(table.split('\n').map(str::to_string));
    out.push(String::new());
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpliceHow {
    Kit,
    Adopt,
    Restore,
}

/// Splice one server change into `config.toml`.
pub fn splice_codex(
    text: &str,
    name: &str,
    entry: Option<&KitMcpEntry>,
    how: SpliceHow,
) -> Result<String, String> {
    let Some(have) = codex_servers(text) else {
        return Err("config.toml does not parse; left as it is".into());
    };
    let lines: Vec<&str> = text.split('\n').collect();
    let block = codex_blocks(text).into_iter().find(|b| b.name == name);
    let next: Vec<String> = match how {
        SpliceHow::Adopt => {
            let Some(entry) = entry else {
                return Err(format!("[mcp_servers.{name}] is canopy's already"));
            };
            if block.is_some() {
                return Err(format!("[mcp_servers.{name}] is canopy's already"));
            }
            match foreign_region(&lines, name) {
                ForeignRegion::None => {
                    return Err(format!("config.toml has no [mcp_servers.{name}] to adopt"));
                }
                ForeignRegion::Error(e) => return Err(e),
                ForeignRegion::Found(start, end) => {
                    let tbl = codex_table(name, entry, true)?;
                    lines[..start]
                        .iter()
                        .map(|s| (*s).to_string())
                        .chain(tbl.split('\n').map(str::to_string))
                        .chain(lines[end..].iter().map(|s| (*s).to_string()))
                        .collect()
                }
            }
        }
        SpliceHow::Restore => {
            let Some(entry) = entry else {
                return Err(format!("nothing to put back for {name}"));
            };
            let tbl = codex_table(name, entry, false)?;
            if let Some(b) = block {
                lines[..b.start]
                    .iter()
                    .map(|s| (*s).to_string())
                    .chain(tbl.split('\n').map(str::to_string))
                    .chain(lines[b.end..].iter().map(|s| (*s).to_string()))
                    .collect()
            } else if have.contains_key(name) {
                return Err(format!(
                    "config.toml has a [mcp_servers.{name}] canopy did not write; it is back already"
                ));
            } else {
                append_table(text, &tbl)
            }
        }
        SpliceHow::Kit => {
            if let Some(b) = block {
                if let Some(entry) = entry {
                    let tbl = codex_table(name, entry, true)?;
                    lines[..b.start]
                        .iter()
                        .map(|s| (*s).to_string())
                        .chain(tbl.split('\n').map(str::to_string))
                        .chain(lines[b.end..].iter().map(|s| (*s).to_string()))
                        .collect()
                } else {
                    let mut n: Vec<String> = lines[..b.start]
                        .iter()
                        .chain(lines[b.end..].iter())
                        .map(|s| (*s).to_string())
                        .collect();
                    if b.start > 0
                        && n[b.start - 1].is_empty()
                        && n.get(b.start).is_none_or(|s| s.is_empty())
                    {
                        n.remove(b.start - 1);
                    }
                    n
                }
            } else if let Some(entry) = entry {
                if have.contains_key(name) {
                    return Err(format!(
                        "config.toml has a [mcp_servers.{name}] canopy did not write; adopt it instead"
                    ));
                }
                append_table(text, &codex_table(name, entry, true)?)
            } else {
                return Ok(text.to_string());
            }
        }
    };
    let out = next.join("\n");
    if codex_servers(&out).is_none() {
        return Err("the change would leave config.toml unparseable; left as it is".into());
    }
    Ok(out)
}

pub const STAT_FN: &str = r#"st() {
  [ -e "$1" ] || return 0
  st_m=$(stat -c '%Y %s' "$1" 2>/dev/null || stat -f '%m %z' "$1" 2>/dev/null) || st_m='?'
  st_c=$(cksum < "$1" 2>/dev/null) || st_c='?'
  printf '%s %s\n' "$st_m" "${st_c%% *}"
}"#;

fn inplace_script() -> String {
    format!(
        r#"{STAT_FN}
f=$1; want=$2
tmp="$f.canopy-$$"
umask 077
cat > "$tmp" || {{ rm -f "$tmp"; echo "could not stage the new text"; exit 0; }}
if [ "$(st "$f")" != "$want" ]; then rm -f "$tmp"; echo moved; exit 0; fi
if cat "$tmp" > "$f"; then rm -f "$tmp"; echo ok; else printf 'staged %s\n' "$tmp"; fi
"#
    )
}

pub async fn inplace_write(io: &McpIo<'_>, path: &str, stamp: &str, text: &str) -> Option<String> {
    let r = io
        .exec(
            vec![
                "sh".into(),
                "-c".into(),
                inplace_script(),
                "kit-write".into(),
                path.into(),
                stamp.into(),
            ],
            ExecOptions {
                env: io.env.to_vec(),
                input: Some(text.to_string()),
                timeout_ms: Some(30_000),
                ..Default::default()
            },
        )
        .await;
    let said = js_trim(&r.stdout);
    if said == "ok" {
        return None;
    }
    if said == "moved" {
        return Some("config.toml changed since the scan; rescan and apply again".into());
    }
    if let Some(rest) = said.strip_prefix("staged ") {
        return Some(format!(
            "config.toml was not written in full; the new text is in {rest}; copy it over config.toml to restore it"
        ));
    }
    if !said.is_empty() {
        return Some(said.to_string());
    }
    let err = first_line(&r.stderr);
    if !err.is_empty() {
        Some(err)
    } else {
        Some(format!("the write exited {}", r.code))
    }
}

fn sensitive(e: Option<&KitMcpEntry>) -> Vec<String> {
    let Some(e) = e else {
        return Vec::new();
    };
    let mut raw = Vec::new();
    for k in ["env", "headers", "http_headers"] {
        if let Some(obj) = e.get(k).and_then(Value::as_object) {
            for val in obj.values() {
                if let Some(s) = val.as_str()
                    && crate::pathx::js_len(s) >= 4
                {
                    raw.push(s.to_string());
                }
            }
        }
    }
    if let Some(url) = e.get("url").and_then(Value::as_str) {
        raw.push(url.to_string());
    }
    if let Some(args) = e.get("args").and_then(Value::as_array) {
        for a in args {
            if let Some(s) = a.as_str()
                && crate::pathx::js_len(s) >= 16
            {
                raw.push(s.to_string());
            }
        }
    }
    let mut out = Vec::with_capacity(raw.len() * 2);
    for s in raw {
        let escaped = serde_json::to_string(&s).unwrap_or_default();
        let inner = escaped
            .strip_prefix('"')
            .and_then(|x| x.strip_suffix('"'))
            .unwrap_or(&escaped)
            .to_string();
        out.push(s);
        out.push(inner);
    }
    out
}

pub fn scrub(text: &str, entries: &[Option<&KitMcpEntry>]) -> String {
    let mut needles: Vec<String> = entries.iter().flat_map(|e| sensitive(*e)).collect();
    needles.sort_by_key(|a| std::cmp::Reverse(a.len()));
    let mut out = text.to_string();
    for s in needles {
        if !s.is_empty() {
            out = out.replace(&s, "•••");
        }
    }
    out
}

pub async fn claude_set(
    io: &McpIo<'_>,
    claude: &str,
    name: &str,
    entry: &KitMcpEntry,
    old: Option<&KitMcpEntry>,
) -> Option<String> {
    let opts = ExecOptions {
        env: io.env.to_vec(),
        timeout_ms: Some(60_000),
        ..Default::default()
    };
    if let Some(old_entry) = old {
        let r = io
            .exec(
                vec![
                    claude.into(),
                    "mcp".into(),
                    "remove".into(),
                    "--scope".into(),
                    "user".into(),
                    name.into(),
                ],
                opts.clone(),
            )
            .await;
        if r.code != 0 {
            let msg = scrub(&first_line(&r.stderr), &[Some(old_entry)]);
            return Some(if msg.is_empty() {
                format!("claude mcp remove exited {}", r.code)
            } else {
                msg
            });
        }
    }
    let entry_json = Value::Object(entry.clone()).to_string();
    let r = io
        .exec(
            vec![
                claude.into(),
                "mcp".into(),
                "add-json".into(),
                "--scope".into(),
                "user".into(),
                name.into(),
                entry_json,
            ],
            opts.clone(),
        )
        .await;
    if r.code == 0 {
        return None;
    }
    let scrubbed = scrub(&first_line(&r.stderr), &[Some(entry), old]);
    let why = if scrubbed.is_empty() {
        format!("claude mcp add-json exited {}", r.code)
    } else {
        scrubbed
    };
    let Some(old_entry) = old else {
        return Some(why);
    };
    let old_json = Value::Object(old_entry.clone()).to_string();
    let back = io
        .exec(
            vec![
                claude.into(),
                "mcp".into(),
                "add-json".into(),
                "--scope".into(),
                "user".into(),
                name.into(),
                old_json,
            ],
            opts,
        )
        .await;
    if back.code == 0 {
        return Some(why);
    }
    let back_msg = scrub(&first_line(&back.stderr), &[Some(entry), Some(old_entry)]);
    let back_why = if back_msg.is_empty() {
        format!("claude mcp add-json exited {}", back.code)
    } else {
        back_msg
    };
    Some(format!(
        "{why}; the old entry could not be put back: {back_why}"
    ))
}

pub async fn claude_remove(
    io: &McpIo<'_>,
    claude: &str,
    name: &str,
    old: Option<&KitMcpEntry>,
) -> Option<String> {
    let r = io
        .exec(
            vec![
                claude.into(),
                "mcp".into(),
                "remove".into(),
                "--scope".into(),
                "user".into(),
                name.into(),
            ],
            ExecOptions {
                env: io.env.to_vec(),
                timeout_ms: Some(60_000),
                ..Default::default()
            },
        )
        .await;
    if r.code == 0 {
        return None;
    }
    let msg = scrub(&first_line(&r.stderr), &[old]);
    Some(if msg.is_empty() {
        format!("claude mcp remove exited {}", r.code)
    } else {
        msg
    })
}

const OWNED_WRITE: &str = r#"f=$1
tmp="$f.tmp-$$"
umask 077
trap 'rm -f "$tmp"' EXIT
cat > "$tmp" && mv -f "$tmp" "$f" && chmod 600 "$f" && echo ok"#;

fn file_label(format: KitMcpFormat) -> &'static str {
    match format {
        KitMcpFormat::ClaudeJson => "~/.claude.json",
        KitMcpFormat::CodexToml => "config.toml",
    }
}

struct CodexBatch {
    text: String,
    actions: Vec<KitMcpAction>,
    records: Vec<(KitMcpAction, Option<KitMcpEntry>)>,
}

fn apply_record(owned: &mut KitMcpOwned, a: &KitMcpAction, current: Option<&KitMcpEntry>) {
    let set_own =
        |placed: &mut BTreeMap<String, Vec<String>>, agent: &str, name: &str, on: bool| {
            let entry = placed.entry(agent.to_string()).or_default();
            entry.retain(|n| n != name);
            if on {
                entry.push(name.to_string());
                entry.sort();
            }
        };
    match a {
        KitMcpAction::McpSet { agent, name } => set_own(&mut owned.placed, agent, name, true),
        KitMcpAction::McpRemove { agent, name } => set_own(&mut owned.placed, agent, name, false),
        KitMcpAction::McpAdopt { agent, name } => {
            if let Some(cur) = current {
                set_own(&mut owned.placed, agent, name, true);
                owned
                    .adopted_from
                    .entry(agent.clone())
                    .or_default()
                    .insert(name.clone(), cur.clone());
            }
        }
        KitMcpAction::McpRestore { agent, name } => {
            set_own(&mut owned.placed, agent, name, false);
            if let Some(map) = owned.adopted_from.get_mut(agent) {
                map.remove(name);
            }
        }
    }
}

async fn save_owned(
    io: &McpIo<'_>,
    home: &str,
    owned: &KitMcpOwned,
    entries: &BTreeMap<String, KitMcpEntry>,
) -> Option<String> {
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(owned).unwrap_or_else(|_| "{}".into())
    );
    let r = io
        .exec(
            vec![
                "sh".into(),
                "-c".into(),
                OWNED_WRITE.into(),
                "kit-owned".into(),
                format!("{home}/.claude/{OWNED_FILE}"),
            ],
            ExecOptions {
                env: io.env.to_vec(),
                input: Some(text),
                timeout_ms: Some(30_000),
                ..Default::default()
            },
        )
        .await;
    if js_trim(&r.stdout) == "ok" {
        return None;
    }
    let mut to_scrub: Vec<Option<&KitMcpEntry>> = entries.values().map(Some).collect();
    for map in owned.adopted_from.values() {
        for e in map.values() {
            to_scrub.push(Some(e));
        }
    }
    let msg = scrub(&first_line(&r.stderr), &to_scrub);
    Some(if msg.is_empty() {
        format!("exited {}", r.code)
    } else {
        msg
    })
}

/// Carry out MCP actions on one machine.
pub async fn apply_mcp(
    mcp: &KitMcpSeen,
    home: &str,
    actions: &[KitMcpAction],
    entries: &BTreeMap<String, KitMcpEntry>,
    formats: &HashMap<String, KitMcpFormat>,
    io: &McpIo<'_>,
) -> (Vec<KitAction>, Vec<KitApplyFailed>) {
    let mut done: Vec<KitAction> = Vec::new();
    let mut failed: Vec<KitApplyFailed> = Vec::new();
    if let Some(err) = &mcp.owned_error {
        return (
            done,
            actions
                .iter()
                .map(|a| KitApplyFailed {
                    action: a.clone().into(),
                    why: err.clone(),
                })
                .collect(),
        );
    }

    let mut owned = mcp.owned.clone();
    let mut codex: BTreeMap<String, CodexBatch> = BTreeMap::new();

    for a in actions {
        let agent = a.agent();
        let name = a.name();
        let file = mcp.files.iter().find(|f| f.agent == agent);
        let format = formats.get(agent).copied();
        let (Some(file), Some(format)) = (file, format) else {
            failed.push(KitApplyFailed {
                action: a.clone().into(),
                why: format!("{agent} has no MCP file here"),
            });
            continue;
        };
        if file.stamp.contains('?') {
            failed.push(KitApplyFailed {
                action: a.clone().into(),
                why: format!("{} is not readable here; left as it is", file_label(format)),
            });
            continue;
        }
        let Some(file_entries) = &file.entries else {
            failed.push(KitApplyFailed {
                action: a.clone().into(),
                why: file
                    .error
                    .clone()
                    .unwrap_or_else(|| format!("{} does not parse", file_label(format))),
            });
            continue;
        };
        let current = file_entries.get(name);
        let mine = mcp
            .owned
            .placed
            .get(agent)
            .is_some_and(|list| list.iter().any(|n| n == name));
        let want = entries.get(&format!("{agent}/{name}"));
        let before = owned
            .adopted_from
            .get(agent)
            .and_then(|m| m.get(name))
            .cloned();
        let refuse = match a {
            KitMcpAction::McpSet { .. } if want.is_none() => {
                Some("nothing to write for it; rescan")
            }
            KitMcpAction::McpAdopt { .. } if want.is_none() => {
                Some("nothing to write for it; rescan")
            }
            KitMcpAction::McpSet { .. } if current.is_some() && !mine => {
                Some("a hand-made entry canopy did not write; adopt it instead")
            }
            KitMcpAction::McpRemove { .. } if current.is_some() && !mine => {
                Some("a hand-made entry canopy did not write; left as it is")
            }
            KitMcpAction::McpAdopt { .. } if mine => Some("canopy manages it already"),
            KitMcpAction::McpAdopt { .. } if current.is_none() => {
                Some("no hand-made entry to adopt; rescan")
            }
            KitMcpAction::McpRestore { .. } if before.is_none() => {
                Some("canopy keeps no hand-made entry for it")
            }
            _ => None,
        };
        if let Some(why) = refuse {
            failed.push(KitApplyFailed {
                action: a.clone().into(),
                why: why.into(),
            });
            continue;
        }

        if format == KitMcpFormat::ClaudeJson {
            let Some(claude) = &mcp.claude else {
                failed.push(KitApplyFailed {
                    action: a.clone().into(),
                    why: "no claude binary found here".into(),
                });
                continue;
            };
            if matches!(a, KitMcpAction::McpAdopt { .. })
                && let Some(cur) = current
            {
                let prev = owned
                    .adopted_from
                    .get(agent)
                    .and_then(|m| m.get(name))
                    .cloned();
                owned
                    .adopted_from
                    .entry(agent.to_string())
                    .or_default()
                    .insert(name.to_string(), cur.clone());
                if let Some(why) = save_owned(io, home, &owned, entries).await {
                    if let Some(p) = prev {
                        owned
                            .adopted_from
                            .entry(agent.to_string())
                            .or_default()
                            .insert(name.to_string(), p);
                    } else if let Some(m) = owned.adopted_from.get_mut(agent) {
                        m.remove(name);
                    }
                    failed.push(KitApplyFailed {
                        action: a.clone().into(),
                        why: format!(
                            "the hand-made entry could not be kept in ~/.claude/{OWNED_FILE}; left as it is: {why}"
                        ),
                    });
                    continue;
                }
            }
            let empty = Map::new();
            let why = match a {
                KitMcpAction::McpRemove { .. } => match current {
                    Some(cur) => claude_remove(io, claude, name, Some(cur)).await,
                    None => None,
                },
                KitMcpAction::McpRestore { .. } => {
                    claude_set(io, claude, name, before.as_ref().unwrap_or(&empty), current).await
                }
                KitMcpAction::McpSet { .. } | KitMcpAction::McpAdopt { .. } => {
                    claude_set(io, claude, name, want.unwrap_or(&empty), current).await
                }
            };
            if let Some(why) = why {
                failed.push(KitApplyFailed {
                    action: a.clone().into(),
                    why,
                });
            } else {
                apply_record(&mut owned, a, current);
                done.push(a.clone().into());
            }
            continue;
        }

        let batch = codex
            .entry(file.path.clone())
            .or_insert_with(|| CodexBatch {
                text: file.text.clone(),
                actions: Vec::new(),
                records: Vec::new(),
            });
        let how = match a {
            KitMcpAction::McpAdopt { .. } => SpliceHow::Adopt,
            KitMcpAction::McpRestore { .. } => SpliceHow::Restore,
            _ => SpliceHow::Kit,
        };
        let target_entry = match a {
            KitMcpAction::McpRemove { .. } => None,
            KitMcpAction::McpRestore { .. } => before.as_ref(),
            _ => want,
        };
        let next_text = match splice_codex(&batch.text, name, target_entry, how) {
            Ok(t) => t,
            Err(why) => {
                failed.push(KitApplyFailed {
                    action: a.clone().into(),
                    why,
                });
                continue;
            }
        };
        if matches!(a, KitMcpAction::McpAdopt { .. })
            && let Some(cur) = current
        {
            let prev = owned
                .adopted_from
                .get(agent)
                .and_then(|m| m.get(name))
                .cloned();
            owned
                .adopted_from
                .entry(agent.to_string())
                .or_default()
                .insert(name.to_string(), cur.clone());
            if let Some(why) = save_owned(io, home, &owned, entries).await {
                if let Some(p) = prev {
                    owned
                        .adopted_from
                        .entry(agent.to_string())
                        .or_default()
                        .insert(name.to_string(), p);
                } else if let Some(m) = owned.adopted_from.get_mut(agent) {
                    m.remove(name);
                }
                failed.push(KitApplyFailed {
                    action: a.clone().into(),
                    why: format!(
                        "the hand-made entry could not be kept in ~/.claude/{OWNED_FILE}; left as it is: {why}"
                    ),
                });
                continue;
            }
        }
        batch.text = next_text;
        batch.actions.push(a.clone());
        batch.records.push((a.clone(), current.cloned()));
    }

    for (path, batch) in codex {
        if batch.actions.is_empty() {
            continue;
        }
        let stamp = mcp
            .files
            .iter()
            .find(|f| f.path == path)
            .map(|f| f.stamp.as_str())
            .unwrap_or("");
        if let Some(why) = inplace_write(io, &path, stamp, &batch.text).await {
            for a in batch.actions {
                failed.push(KitApplyFailed {
                    action: a.into(),
                    why: why.clone(),
                });
            }
        } else {
            for (a, cur) in batch.records {
                apply_record(&mut owned, &a, cur.as_ref());
            }
            done.extend(batch.actions.into_iter().map(KitAction::from));
        }
    }

    if !done.is_empty()
        && let Some(not) = save_owned(io, home, &owned, entries).await
    {
        let why = format!("written, but ~/.claude/{OWNED_FILE} was not: {not}");
        for action in done {
            failed.push(KitApplyFailed {
                action,
                why: why.clone(),
            });
        }
        return (Vec::new(), failed);
    }

    (done, failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(v: Value) -> KitMcpEntry {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn codex_splice_sets_updates_adopts_restores_and_removes() {
        let base = "model = \"gpt-5\"\n";
        let gh =
            entry(json!({ "command": "npx", "args": ["-y", "gh-mcp"], "env": { "TOKEN": "abc" } }));
        let added = splice_codex(base, "github", Some(&gh), SpliceHow::Kit).unwrap();
        assert!(added.contains(MARKER));
        assert!(added.contains("[mcp_servers.github]"));
        assert!(added.contains("model = \"gpt-5\""));
        assert_eq!(codex_blocks(&added).len(), 1);
        assert_eq!(codex_servers(&added).unwrap()["github"]["command"], "npx");

        let removed = splice_codex(&added, "github", None, SpliceHow::Kit).unwrap();
        assert!(!removed.contains("mcp_servers"));
        assert!(removed.contains("model = \"gpt-5\""));

        let hand = "model = \"gpt-5\"\n\n[mcp_servers.github]\ncommand = \"old\"\n";
        assert!(
            splice_codex(hand, "github", Some(&gh), SpliceHow::Kit)
                .unwrap_err()
                .contains("adopt it instead")
        );
        let adopted = splice_codex(hand, "github", Some(&gh), SpliceHow::Adopt).unwrap();
        assert_eq!(codex_blocks(&adopted).len(), 1);
        assert_eq!(codex_servers(&adopted).unwrap()["github"]["command"], "npx");

        let old = entry(json!({ "command": "old" }));
        let restored = splice_codex(&adopted, "github", Some(&old), SpliceHow::Restore).unwrap();
        assert!(codex_blocks(&restored).is_empty());
        assert_eq!(
            codex_servers(&restored).unwrap()["github"]["command"],
            "old"
        );
    }

    #[test]
    fn scrub_redacts_secrets_urls_and_long_args() {
        let e = entry(json!({
            "url": "https://secret.example/hook",
            "env": { "API_KEY": "sk-live-12345" },
            "args": ["--short", "a-very-long-bearer-token-argument"]
        }));
        let msg = "failed calling https://secret.example/hook with sk-live-12345 and a-very-long-bearer-token-argument";
        let cleaned = scrub(msg, &[Some(&e)]);
        assert!(!cleaned.contains("secret.example"));
        assert!(!cleaned.contains("sk-live-12345"));
        assert!(!cleaned.contains("a-very-long-bearer-token-argument"));
        assert!(cleaned.contains("•••"));
    }
}
