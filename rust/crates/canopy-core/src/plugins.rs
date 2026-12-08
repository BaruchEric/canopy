//! Agent plugins in the kit (`src/core/plugins.ts`, FR-064):
//! what claude's and codex's plugin CLIs print, which ops a machine may
//! run, each op's argv, and what a commit of dotclaude's settings.json
//! holds. Every change goes through the agent's own CLI but one: codex has
//! no command that turns a plugin off and on, so canopy flips the `enabled`
//! line in that plugin's own config.toml table (`pluginscan::CODEX_SWITCH_SCRIPT`)
//! and keeps it only when the CLI then lists it so.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::js::stringify as js_stringify;
use crate::pathx::{js_len, js_trim, js_ws, locale_cmp};

/// An agent whose plugins the kit manages through the agent's own CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginAgent {
    Claude,
    Codex,
}

impl PluginAgent {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            _ => None,
        }
    }
}

impl fmt::Display for PluginAgent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One installed plugin as its agent's CLI lists it on one machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSeen {
    /// `name@marketplace`
    pub id: String,
    pub version: Option<String>,
    pub enabled: bool,
    /// claude's scope (user, project, local, managed); null for codex
    pub scope: Option<String>,
    /// the MCP servers it brings: name -> what runs, a command line or a url
    pub servers: BTreeMap<String, String>,
    pub errors: Vec<String>,
    pub notes: Vec<String>,
    /// codex: it comes with the ChatGPT account (the list's source is
    /// remote), and config.toml holds no switch for it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginMarketSeen {
    pub name: String,
    /// owner/repo, a git or https url, or a path; "" when the CLI names none
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginAgentSeen {
    pub agent: PluginAgent,
    /// the CLI's absolute path there; null: not found
    pub path: Option<String>,
    /// why the list could not be read; null when it was
    pub error: Option<String>,
    pub plugins: Vec<PluginSeen>,
    pub markets: Vec<PluginMarketSeen>,
    /// claude: settings.json's enabledPlugins. Empty for codex.
    pub declared: BTreeMap<String, bool>,
    /// claude: settings.json's extraKnownMarketplaces, name -> source
    pub declared_markets: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginMachineSeen {
    pub machine: String,
    pub at: i64,
    /// why the plugin scan failed there
    pub away: Option<String>,
    /// ~/.claude/settings.json is dotclaude's checked-out file here
    pub shared: bool,
    /// settings.json holds changes git has not committed
    pub settings_dirty: bool,
    /// dotclaude commits here that its upstream does not have yet; absent where not read
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unpushed: Option<u64>,
    /// kit.json names this machine as the one dotclaude is committed on
    pub commits: bool,
    pub agents: Vec<PluginAgentSeen>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PluginOp {
    #[serde(rename = "install")]
    Install,
    #[serde(rename = "uninstall")]
    Uninstall,
    #[serde(rename = "update")]
    Update,
    #[serde(rename = "enable")]
    Enable,
    #[serde(rename = "disable")]
    Disable,
    #[serde(rename = "market-add")]
    MarketAdd,
    #[serde(rename = "market-remove")]
    MarketRemove,
    #[serde(rename = "market-update")]
    MarketUpdate,
}

impl PluginOp {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Uninstall => "uninstall",
            Self::Update => "update",
            Self::Enable => "enable",
            Self::Disable => "disable",
            Self::MarketAdd => "market-add",
            Self::MarketRemove => "market-remove",
            Self::MarketUpdate => "market-update",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "install" => Some(Self::Install),
            "uninstall" => Some(Self::Uninstall),
            "update" => Some(Self::Update),
            "enable" => Some(Self::Enable),
            "disable" => Some(Self::Disable),
            "market-add" => Some(Self::MarketAdd),
            "market-remove" => Some(Self::MarketRemove),
            "market-update" => Some(Self::MarketUpdate),
            _ => None,
        }
    }
}

impl fmt::Display for PluginOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Request fields for an op on a specific machine (`Omit<PluginOpRequest, "machine">`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginOpSpec {
    pub agent: PluginAgent,
    pub op: PluginOp,
    /// a plugin's `name@marketplace`, for the plugin ops
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// market-add's source
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// market-remove's and market-update's marketplace
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// the sha256 of a marketplace-declared command a person was shown
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accept: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginOpRequest {
    pub machine: String,
    #[serde(flatten)]
    pub spec: PluginOpSpec,
}

/// What an op came to, in the CLI's own words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "lowercase")]
pub enum PluginOutcome {
    Ok {
        message: String,
    },
    Failed {
        message: String,
    },
    Confirm {
        message: String,
        command: String,
        sha256: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginOpResult {
    pub machine: String,
    pub agent: PluginAgent,
    pub op: PluginOp,
    #[serde(flatten)]
    pub outcome: PluginOutcome,
}

/// What dotclaude's settings.json holds that HEAD does not, by name only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsChange {
    pub on: Vec<String>,
    pub off: Vec<String>,
    pub dropped: Vec<String>,
    pub markets_added: Vec<String>,
    pub markets_removed: Vec<String>,
    pub markets_changed: Vec<String>,
    pub other: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCommitPreview {
    pub machine: String,
    pub sha: String,
    pub branch: String,
    pub change: SettingsChange,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "lowercase")]
pub enum PluginCommitResult {
    Pushed {
        machine: String,
        commit: String,
        message: String,
    },
    Committed {
        machine: String,
        commit: String,
        message: String,
    },
    Failed {
        machine: String,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginCatalogEntry {
    pub id: String,
    pub name: String,
    pub marketplace: String,
    pub description: String,
    pub version: Option<String>,
    pub installs: Option<f64>,
    pub installed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginCatalog {
    pub machine: String,
    pub agent: PluginAgent,
    pub total: usize,
    pub entries: Vec<PluginCatalogEntry>,
}

/// Result of `parse_settings`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedSettings {
    pub declared: BTreeMap<String, bool>,
    pub declared_markets: BTreeMap<String, String>,
}

/// How an op runs: the agent's CLI with these arguments, or codex's switch
/// in config.toml, which its CLI does not have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpPlan {
    Cli { args: Vec<String> },
    Config { id: String, on: bool },
}

/// Result of `search_catalog`.
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogSearch {
    pub total: usize,
    pub entries: Vec<PluginCatalogEntry>,
}

pub const PLUGIN_OPS: &[PluginOp] = &[
    PluginOp::Install,
    PluginOp::Uninstall,
    PluginOp::Update,
    PluginOp::Enable,
    PluginOp::Disable,
    PluginOp::MarketAdd,
    PluginOp::MarketRemove,
    PluginOp::MarketUpdate,
];

pub fn plugin_id_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]*@[A-Za-z0-9][A-Za-z0-9._-]*$").unwrap()
    })
}

pub fn market_name_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]*$").unwrap())
}

fn sha256_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[0-9a-f]{64}$").unwrap())
}

pub fn is_plugin_op(v: &str) -> bool {
    PluginOp::parse(v).is_some()
}

pub fn is_plugin_agent(v: &str) -> bool {
    PluginAgent::parse(v).is_some()
}

fn non_empty_str(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

fn str_list(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// A CLI's JSON: the whole text, or, when something printed before it, the
/// text from the first line that opens an object or an array.
pub fn json_of(text: &str) -> Option<Value> {
    let t = js_trim(text);
    if t.is_empty() {
        return None;
    }
    if let Ok(v) = serde_json::from_str::<Value>(t) {
        return Some(v);
    }
    let lines: Vec<&str> = t.split('\n').collect();
    let at = lines
        .iter()
        .position(|l| l.starts_with('{') || l.starts_with('['))?;
    if at == 0 {
        return None;
    }
    serde_json::from_str::<Value>(&lines[at..].join("\n")).ok()
}

/// The last line that parses as a JSON object: the result line an op prints with `--json`.
pub fn last_json_object(text: &str) -> Option<Map<String, Value>> {
    let lines: Vec<&str> = text
        .split('\n')
        .map(js_trim)
        .filter(|l| !l.is_empty())
        .collect();
    for l in lines.into_iter().rev() {
        if !l.starts_with('{') {
            continue;
        }
        if let Ok(Value::Object(m)) = serde_json::from_str::<Value>(l) {
            return Some(m);
        }
    }
    match json_of(text) {
        Some(Value::Object(m)) => Some(m),
        _ => None,
    }
}

/// What an MCP server runs: its url, or its command line.
pub fn server_line(def: &Value) -> String {
    let Some(obj) = def.as_object() else {
        return String::new();
    };
    if let Some(url) = non_empty_str(obj.get("url")) {
        return url;
    }
    let mut parts = Vec::new();
    parts.push(non_empty_str(obj.get("command")).unwrap_or_default());
    parts.extend(str_list(obj.get("args")));
    js_trim(&parts.join(" ")).to_string()
}

fn servers_of(v: Option<&Value>) -> BTreeMap<String, String> {
    let Some(obj) = v.and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    obj.iter()
        .map(|(name, def)| (name.clone(), server_line(def)))
        .collect()
}

/// `claude plugin list --json`: an array of installed plugins.
pub fn parse_claude_list(v: &Value) -> Option<Vec<PluginSeen>> {
    let arr = v.as_array()?;
    let mut out = Vec::new();
    for p in arr {
        let Some(obj) = p.as_object() else { continue };
        let Some(id) = non_empty_str(obj.get("id")) else {
            continue;
        };
        out.push(PluginSeen {
            id,
            version: non_empty_str(obj.get("version")),
            enabled: obj.get("enabled").and_then(Value::as_bool) == Some(true),
            scope: non_empty_str(obj.get("scope")),
            servers: servers_of(obj.get("mcpServers")),
            errors: str_list(obj.get("errors")),
            notes: str_list(obj.get("notes")),
            account: None,
        });
    }
    Some(out)
}

/// `codex plugin list --json`: `{installed, available}`, the installed ones.
pub fn parse_codex_list(v: &Value) -> Option<Vec<PluginSeen>> {
    let obj = v.as_object()?;
    let arr = obj.get("installed")?.as_array()?;
    let mut out = Vec::new();
    for p in arr {
        let Some(pobj) = p.as_object() else {
            continue;
        };
        if pobj.get("installed").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let Some(id) = non_empty_str(pobj.get("pluginId")) else {
            continue;
        };
        let account = pobj
            .get("source")
            .and_then(Value::as_object)
            .and_then(|s| s.get("source"))
            .and_then(Value::as_str)
            == Some("remote");
        out.push(PluginSeen {
            id,
            version: non_empty_str(pobj.get("version")),
            enabled: pobj.get("enabled").and_then(Value::as_bool) != Some(false),
            scope: None,
            servers: BTreeMap::new(),
            errors: Vec::new(),
            notes: Vec::new(),
            account: if account { Some(true) } else { None },
        });
    }
    Some(out)
}

/// `claude plugin marketplace list --json`: name with repo, url or path.
pub fn parse_claude_markets(v: &Value) -> Option<Vec<PluginMarketSeen>> {
    let arr = v.as_array()?;
    let mut out = Vec::new();
    for m in arr {
        let Some(obj) = m.as_object() else { continue };
        let Some(name) = non_empty_str(obj.get("name")) else {
            continue;
        };
        let source = non_empty_str(obj.get("repo"))
            .or_else(|| non_empty_str(obj.get("url")))
            .or_else(|| non_empty_str(obj.get("path")))
            .unwrap_or_default();
        out.push(PluginMarketSeen { name, source });
    }
    Some(out)
}

/// `codex plugin marketplace list --json`: `{marketplaces: [{name, root, marketplaceSource}]}`.
pub fn parse_codex_markets(v: &Value) -> Option<Vec<PluginMarketSeen>> {
    let obj = v.as_object()?;
    let arr = obj.get("marketplaces")?.as_array()?;
    let mut out = Vec::new();
    for m in arr {
        let Some(mobj) = m.as_object() else {
            continue;
        };
        let Some(name) = non_empty_str(mobj.get("name")) else {
            continue;
        };
        let src = mobj
            .get("marketplaceSource")
            .and_then(Value::as_object)
            .and_then(|s| non_empty_str(s.get("source")));
        let source = src
            .or_else(|| non_empty_str(mobj.get("root")))
            .unwrap_or_default();
        out.push(PluginMarketSeen { name, source });
    }
    Some(out)
}

fn source_text(v: &Value) -> String {
    let Some(s) = v
        .as_object()
        .and_then(|o| o.get("source"))
        .and_then(Value::as_object)
    else {
        return String::new();
    };
    non_empty_str(s.get("repo"))
        .or_else(|| non_empty_str(s.get("url")))
        .or_else(|| non_empty_str(s.get("path")))
        .unwrap_or_default()
}

/// `settings.json`'s `enabledPlugins` and `extraKnownMarketplaces`; empty for a file that does not parse.
pub fn parse_settings(text: &str) -> ParsedSettings {
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(text) else {
        return ParsedSettings::default();
    };
    let declared = obj
        .get("enabledPlugins")
        .and_then(Value::as_object)
        .map(|en| {
            en.iter()
                .filter_map(|(k, v)| v.as_bool().map(|b| (k.clone(), b)))
                .collect()
        })
        .unwrap_or_default();
    let declared_markets = obj
        .get("extraKnownMarketplaces")
        .and_then(Value::as_object)
        .map(|mk| {
            mk.iter()
                .map(|(name, v)| (name.clone(), source_text(v)))
                .collect()
        })
        .unwrap_or_default();
    ParsedSettings {
        declared,
        declared_markets,
    }
}

/// Whether an op writes `~/.claude/settings.json` (`enabledPlugins` or `extraKnownMarketplaces`).
pub fn edits_settings(
    a: &PluginAgentSeen,
    op: PluginOp,
    id: Option<&str>,
    source: Option<&str>,
) -> bool {
    if a.agent != PluginAgent::Claude {
        return false;
    }
    match op {
        PluginOp::Update | PluginOp::MarketUpdate => false,
        PluginOp::Install => match id {
            None => true,
            Some(id) => a.declared.get(id).copied() != Some(true),
        },
        PluginOp::MarketAdd => match source {
            None => true,
            Some(source) => !a.declared_markets.values().any(|v| v == source),
        },
        PluginOp::Uninstall | PluginOp::Enable | PluginOp::Disable | PluginOp::MarketRemove => true,
    }
}

/// A market source as an argument: one line, not an option.
pub fn source_problem(s: &str) -> Option<&'static str> {
    if js_trim(s).is_empty() {
        return Some("a marketplace source is required");
    }
    if js_len(s) > 512 {
        return Some("that source is too long");
    }
    if s.chars().any(|c| (c as u32) <= 0x1f || c == '\x7f') {
        return Some("a source is one line");
    }
    if s.starts_with('-') {
        return Some("a source cannot start with -");
    }
    None
}

const CODEX_ACCOUNT: &str =
    "it comes with the ChatGPT account, and codex keeps no switch for it in config.toml";
const CODEX_UPDATE: &str = "codex updates a plugin through its marketplace: update the marketplace";

/// Why a machine refuses an op, or `None` when it may run.
pub fn refusal(m: &PluginMachineSeen, req: &PluginOpSpec, committers: &[&str]) -> Option<String> {
    if let Some(away) = m.away.as_deref().filter(|s| !s.is_empty()) {
        return Some(format!("{} is away: {away}", m.machine));
    }
    let Some(a) = m.agents.iter().find(|x| x.agent == req.agent) else {
        return Some(format!(
            "the kit does not read {}'s plugins on {}",
            req.agent, m.machine
        ));
    };
    if a.path.as_deref().is_none_or(str::is_empty) {
        return Some(format!("{} is not installed on {}", req.agent, m.machine));
    }
    if req.agent == PluginAgent::Codex && matches!(req.op, PluginOp::Enable | PluginOp::Disable) {
        let p = req
            .id
            .as_deref()
            .and_then(|id| a.plugins.iter().find(|x| x.id == id));
        let Some(p) = p else {
            let name = req.id.as_deref().unwrap_or("that plugin");
            return Some(format!(
                "{name} is not installed for codex on {}",
                m.machine
            ));
        };
        if p.account == Some(true) {
            return Some(CODEX_ACCOUNT.to_string());
        }
    }
    if req.agent == PluginAgent::Codex && req.op == PluginOp::Update {
        return Some(CODEX_UPDATE.to_string());
    }
    if m.shared && !m.commits && edits_settings(a, req.op, req.id.as_deref(), req.source.as_deref())
    {
        let where_ = if !committers.is_empty() {
            committers.join(" or ")
        } else {
            "the machine dotclaude is committed on (none is marked: kit.json machines.<name>.commits)"
                .to_string()
        };
        return Some(format!(
            "{} reads dotclaude's shared settings.json, so a change there leaves an edit that stops its pulls. Make it on {where_}; {} follows once dotclaude is committed and pulled.",
            m.machine, m.machine
        ));
    }
    None
}

/// The argv an op runs, without the CLI's path, or why the request is bad.
pub fn op_args(req: &PluginOpSpec) -> Result<Vec<String>, String> {
    let is_plugin_op = matches!(
        req.op,
        PluginOp::Install
            | PluginOp::Uninstall
            | PluginOp::Update
            | PluginOp::Enable
            | PluginOp::Disable
    );
    if is_plugin_op
        && !req
            .id
            .as_deref()
            .is_some_and(|id| plugin_id_regex().is_match(id))
    {
        return Err("a plugin is named name@marketplace".into());
    }
    if matches!(req.op, PluginOp::MarketRemove | PluginOp::MarketUpdate)
        && !req
            .name
            .as_deref()
            .is_some_and(|name| market_name_regex().is_match(name))
    {
        return Err("a marketplace name is required".into());
    }
    if req.op == PluginOp::MarketAdd
        && let Some(bad) = source_problem(req.source.as_deref().unwrap_or(""))
    {
        return Err(bad.into());
    }
    if let Some(accept) = req.accept.as_deref()
        && !sha256_regex().is_match(accept)
    {
        return Err("accept is the sha256 the CLI showed".into());
    }
    let accept: Vec<String> = match req.accept.as_deref().filter(|s| !s.is_empty()) {
        Some(a) => vec!["--accept-command".into(), a.into()],
        None => Vec::new(),
    };
    let id = req.id.clone().unwrap_or_default();
    let name = req.name.clone().unwrap_or_default();
    let source = req.source.clone().unwrap_or_default();
    if req.agent == PluginAgent::Claude {
        let mut args = match req.op {
            PluginOp::Install => vec![
                "plugin".into(),
                "install".into(),
                id,
                "--scope".into(),
                "user".into(),
                "--json".into(),
            ],
            PluginOp::Update => vec![
                "plugin".into(),
                "update".into(),
                id,
                "--scope".into(),
                "user".into(),
                "--json".into(),
            ],
            PluginOp::Uninstall => vec![
                "plugin".into(),
                "uninstall".into(),
                id,
                "--scope".into(),
                "user".into(),
                "--json".into(),
            ],
            PluginOp::Enable => vec![
                "plugin".into(),
                "enable".into(),
                id,
                "--scope".into(),
                "user".into(),
                "--json".into(),
            ],
            PluginOp::Disable => vec![
                "plugin".into(),
                "disable".into(),
                id,
                "--scope".into(),
                "user".into(),
                "--json".into(),
            ],
            PluginOp::MarketAdd => vec![
                "plugin".into(),
                "marketplace".into(),
                "add".into(),
                source,
                "--scope".into(),
                "user".into(),
                "--json".into(),
            ],
            PluginOp::MarketRemove => vec![
                "plugin".into(),
                "marketplace".into(),
                "remove".into(),
                name,
                "--scope".into(),
                "user".into(),
                "--json".into(),
            ],
            PluginOp::MarketUpdate => vec![
                "plugin".into(),
                "marketplace".into(),
                "update".into(),
                name,
                "--json".into(),
            ],
        };
        if matches!(req.op, PluginOp::Install | PluginOp::Update) {
            args.extend(accept);
        }
        return Ok(args);
    }
    match req.op {
        PluginOp::Install => Ok(vec!["plugin".into(), "add".into(), id, "--json".into()]),
        PluginOp::Uninstall => Ok(vec!["plugin".into(), "remove".into(), id, "--json".into()]),
        PluginOp::MarketAdd => Ok(vec![
            "plugin".into(),
            "marketplace".into(),
            "add".into(),
            source,
            "--json".into(),
        ]),
        PluginOp::MarketRemove => Ok(vec![
            "plugin".into(),
            "marketplace".into(),
            "remove".into(),
            name,
            "--json".into(),
        ]),
        PluginOp::MarketUpdate => Ok(vec![
            "plugin".into(),
            "marketplace".into(),
            "upgrade".into(),
            name,
            "--json".into(),
        ]),
        PluginOp::Enable | PluginOp::Disable => Err(
            "codex turns a plugin on and off in config.toml, not through its CLI (opPlan)".into(),
        ),
        PluginOp::Update => Err(CODEX_UPDATE.into()),
    }
}

pub fn op_plan(req: &PluginOpSpec) -> Result<OpPlan, String> {
    if req.agent == PluginAgent::Codex && matches!(req.op, PluginOp::Enable | PluginOp::Disable) {
        let Some(id) = req
            .id
            .as_deref()
            .filter(|id| plugin_id_regex().is_match(id))
        else {
            return Err("a plugin is named name@marketplace".into());
        };
        return Ok(OpPlan::Config {
            id: id.into(),
            on: req.op == PluginOp::Enable,
        });
    }
    op_args(req).map(|args| OpPlan::Cli { args })
}

fn shown_command(v: &Value, depth: usize) -> Option<(String, String)> {
    let obj = v.as_object()?;
    if depth > 4 {
        return None;
    }
    let sha = non_empty_str(obj.get("sha256"));
    let command = non_empty_str(obj.get("command"))
        .or_else(|| non_empty_str(obj.get("text")))
        .or_else(|| non_empty_str(obj.get("display")));
    if let (Some(sha), Some(command)) = (sha, command)
        && sha256_regex().is_match(&sha)
    {
        return Some((command, sha));
    }
    for x in obj.values() {
        if let Some(found) = shown_command(x, depth + 1) {
            return Some(found);
        }
    }
    None
}

fn strip_mark(s: &str) -> &str {
    let mut chars = s.chars();
    match chars.next() {
        Some('✘' | '✔' | '✓' | '×') => chars.as_str().trim_start_matches(js_ws),
        _ => s,
    }
}

fn first_useful(a: &str, b: &str) -> String {
    for text in [a, b] {
        for line in text.split('\n') {
            let clean = js_trim(strip_mark(line));
            if !clean.is_empty() {
                return clean.to_string();
            }
        }
    }
    String::new()
}

/// What an op came to.
pub fn outcome_of(agent: PluginAgent, code: i32, stdout: &str, stderr: &str) -> PluginOutcome {
    let j = last_json_object(stdout);
    let message = j
        .as_ref()
        .and_then(|o| non_empty_str(o.get("message")))
        .unwrap_or_else(|| {
            let u = first_useful(stderr, stdout);
            if u.is_empty() {
                format!("exited {code}")
            } else {
                u
            }
        });
    if agent == PluginAgent::Claude
        && let Some(obj) = j
    {
        let is_ok = obj.get("outcome").and_then(Value::as_str) == Some("ok");
        let shown = if is_ok {
            None
        } else {
            shown_command(&Value::Object(obj.clone()), 0)
        };
        if let Some((command, sha256)) = shown {
            return PluginOutcome::Confirm {
                message,
                command,
                sha256,
            };
        }
        let already = obj.get("alreadyInGoalState").and_then(Value::as_bool) == Some(true);
        return if is_ok || already {
            PluginOutcome::Ok { message }
        } else {
            PluginOutcome::Failed { message }
        };
    }
    if code == 0 {
        PluginOutcome::Ok { message }
    } else {
        PluginOutcome::Failed { message }
    }
}

/// The catalog a `plugin list --json --available` prints, marking what is installed.
pub fn catalog_of(agent: PluginAgent, v: &Value) -> Vec<PluginCatalogEntry> {
    let Some(obj) = v.as_object() else {
        return Vec::new();
    };
    let Some(available) = obj.get("available").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut installed = HashSet::new();
    if let Some(inst) = obj.get("installed").and_then(Value::as_array) {
        for p in inst {
            if let Some(pobj) = p.as_object()
                && let Some(id) =
                    non_empty_str(pobj.get("id")).or_else(|| non_empty_str(pobj.get("pluginId")))
            {
                installed.insert(id);
            }
        }
    }
    let mut out = Vec::new();
    for p in available {
        let Some(pobj) = p.as_object() else {
            continue;
        };
        let Some(id) = non_empty_str(pobj.get("pluginId")) else {
            continue;
        };
        if !plugin_id_regex().is_match(&id) {
            continue;
        }
        let (def_name, def_mk) = match id.split_once('@') {
            Some((n, m)) => (n, m),
            None => (id.as_str(), ""),
        };
        let installs = pobj.get("installCount").and_then(Value::as_f64);
        let is_installed = installed.contains(&id)
            || (agent == PluginAgent::Codex
                && pobj.get("installed").and_then(Value::as_bool) == Some(true));
        out.push(PluginCatalogEntry {
            name: non_empty_str(pobj.get("name")).unwrap_or_else(|| def_name.into()),
            marketplace: non_empty_str(pobj.get("marketplaceName"))
                .unwrap_or_else(|| def_mk.into()),
            description: non_empty_str(pobj.get("description")).unwrap_or_default(),
            version: non_empty_str(pobj.get("version")),
            installs,
            installed: is_installed,
            id,
        });
    }
    out
}

/// Every word in the id, name or description; the most installed first.
pub fn search_catalog(entries: &[PluginCatalogEntry], q: &str, limit: usize) -> CatalogSearch {
    let lower_q = q.to_lowercase();
    let words: Vec<&str> = lower_q.split(js_ws).filter(|w| !w.is_empty()).collect();
    let mut hit: Vec<PluginCatalogEntry> = entries
        .iter()
        .filter(|e| {
            let hay = format!("{} {} {}", e.id, e.name, e.description).to_lowercase();
            words.iter().all(|w| hay.contains(w))
        })
        .cloned()
        .collect();
    hit.sort_by(|a, b| {
        let ai = a.installs.unwrap_or(-1.0);
        let bi = b.installs.unwrap_or(-1.0);
        let diff = bi - ai;
        if diff < 0.0 {
            std::cmp::Ordering::Less
        } else if diff > 0.0 {
            std::cmp::Ordering::Greater
        } else {
            locale_cmp(&a.id, &b.id)
        }
    });
    let total = hit.len();
    hit.truncate(limit);
    CatalogSearch {
        total,
        entries: hit,
    }
}

/// An op in words, for a result line.
pub fn op_text(op: PluginOp, what: &str) -> String {
    match op {
        PluginOp::Install => format!("install {what}"),
        PluginOp::Uninstall => format!("remove {what}"),
        PluginOp::Update => format!("update {what}"),
        PluginOp::Enable => format!("turn on {what}"),
        PluginOp::Disable => format!("turn off {what}"),
        PluginOp::MarketAdd => format!("add the marketplace {what}"),
        PluginOp::MarketRemove => format!("remove the marketplace {what}"),
        PluginOp::MarketUpdate => format!("update the marketplace {what}"),
    }
}

/* ---------- committing dotclaude's settings.json ---------- */

fn obj_of(text: &str) -> Map<String, Value> {
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

fn same_json(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => js_stringify(a) == js_stringify(b),
        _ => false,
    }
}

fn sorted(mut xs: Vec<String>) -> Vec<String> {
    xs.sort_by(|x, y| locale_cmp(x, y));
    xs
}

/// What `after` (the working file) holds that `before` (HEAD's) does not,
/// by name only. A file that does not parse reads as empty.
pub fn settings_change(before: &str, after: &str) -> SettingsChange {
    let b = obj_of(before);
    let a = obj_of(after);
    let empty = Map::new();
    let bp = b
        .get("enabledPlugins")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let ap = a
        .get("enabledPlugins")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let bm = b
        .get("extraKnownMarketplaces")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let am = a
        .get("extraKnownMarketplaces")
        .and_then(Value::as_object)
        .unwrap_or(&empty);

    let on = sorted(
        ap.iter()
            .filter(|(id, v)| {
                v.as_bool() == Some(true) && bp.get(*id).and_then(Value::as_bool) != Some(true)
            })
            .map(|(id, _)| id.clone())
            .collect(),
    );
    let off = sorted(
        ap.iter()
            .filter(|(id, v)| {
                v.as_bool() == Some(false) && bp.get(*id).and_then(Value::as_bool) != Some(false)
            })
            .map(|(id, _)| id.clone())
            .collect(),
    );
    let dropped = sorted(
        bp.keys()
            .filter(|id| !ap.contains_key(*id))
            .cloned()
            .collect(),
    );
    let markets_added = sorted(
        am.keys()
            .filter(|n| !bm.contains_key(*n))
            .cloned()
            .collect(),
    );
    let markets_removed = sorted(
        bm.keys()
            .filter(|n| !am.contains_key(*n))
            .cloned()
            .collect(),
    );
    let markets_changed = sorted(
        am.keys()
            .filter(|n| bm.contains_key(*n) && !same_json(am.get(*n), bm.get(*n)))
            .cloned()
            .collect(),
    );
    let mut other_keys = HashSet::new();
    for k in a.keys().chain(b.keys()) {
        if k != "enabledPlugins" && k != "extraKnownMarketplaces" && !same_json(a.get(k), b.get(k))
        {
            other_keys.insert(k.clone());
        }
    }
    let other = sorted(other_keys.into_iter().collect());

    SettingsChange {
        on,
        off,
        dropped,
        markets_added,
        markets_removed,
        markets_changed,
        other,
    }
}

/// A change as lines a person reads before the commit.
pub fn change_lines(c: &SettingsChange) -> Vec<String> {
    let mut named = Vec::new();
    let push_line = |out: &mut Vec<String>, label: &str, xs: &[String]| {
        if !xs.is_empty() {
            out.push(format!("{label} {}", xs.join(", ")));
        }
    };
    push_line(&mut named, "turns on", &c.on);
    push_line(&mut named, "turns off", &c.off);
    push_line(&mut named, "drops", &c.dropped);
    push_line(&mut named, "adds the marketplace", &c.markets_added);
    push_line(&mut named, "removes the marketplace", &c.markets_removed);
    push_line(
        &mut named,
        "changes the source of the marketplace",
        &c.markets_changed,
    );
    let other_label = if named.is_empty() {
        "changes"
    } else {
        "also changes"
    };
    push_line(&mut named, other_label, &c.other);
    named
}

/// The commit message: one change says itself in the subject, more than
/// one is counted there and listed in the body.
pub fn commit_message(c: &SettingsChange, machine: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    parts.extend(c.on.iter().map(|id| format!("turn on {id}")));
    parts.extend(c.off.iter().map(|id| format!("turn off {id}")));
    parts.extend(c.dropped.iter().map(|id| format!("drop {id}")));
    parts.extend(
        c.markets_added
            .iter()
            .map(|n| format!("add the marketplace {n}")),
    );
    parts.extend(
        c.markets_removed
            .iter()
            .map(|n| format!("remove the marketplace {n}")),
    );
    parts.extend(
        c.markets_changed
            .iter()
            .map(|n| format!("change the source of the marketplace {n}")),
    );
    if !c.other.is_empty() {
        parts.push(format!("change {}", c.other.join(", ")));
    }
    let subject = match parts.len() {
        0 => "settings.json: its layout only".to_string(),
        1 => format!("settings.json: {}", parts[0]),
        n => format!("settings.json: {n} changes"),
    };
    let mut out = vec![subject];
    if parts.len() > 1 {
        out.push(String::new());
        for p in &parts {
            out.push(format!("- {p}"));
        }
    }
    out.push(String::new());
    out.push(format!("Committed from canopy on {machine}."));
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn claude() -> PluginAgentSeen {
        PluginAgentSeen {
            agent: PluginAgent::Claude,
            path: Some("/bin/claude".into()),
            error: None,
            plugins: vec![],
            markets: vec![],
            declared: BTreeMap::new(),
            declared_markets: BTreeMap::new(),
        }
    }

    fn machine() -> PluginMachineSeen {
        PluginMachineSeen {
            machine: "gpd".into(),
            at: 0,
            away: None,
            shared: false,
            settings_dirty: false,
            unpushed: None,
            commits: false,
            agents: vec![claude()],
        }
    }

    fn req(agent: PluginAgent, op: PluginOp) -> PluginOpSpec {
        PluginOpSpec {
            agent,
            op,
            id: None,
            source: None,
            name: None,
            accept: None,
        }
    }

    #[test]
    fn claudes_list_id_state_scope_servers_errors_and_notes() {
        let list = parse_claude_list(&json!([
            {
                "id": "context-mode@context-mode",
                "version": "2.1.8",
                "scope": "user",
                "enabled": false,
                "mcpServers": {
                    "context-mode": {
                        "command": "node",
                        "args": ["${CLAUDE_PLUGIN_ROOT}/server.mjs"]
                    }
                },
                "errors": null,
                "notes": null
            },
            {
                "id": "vercel@claude-plugins-official",
                "enabled": true,
                "errors": ["x"],
                "notes": ["run update"]
            },
            { "version": "no id" }
        ]));
        assert_eq!(
            list,
            Some(vec![
                PluginSeen {
                    id: "context-mode@context-mode".into(),
                    version: Some("2.1.8".into()),
                    enabled: false,
                    scope: Some("user".into()),
                    servers: BTreeMap::from([(
                        "context-mode".into(),
                        "node ${CLAUDE_PLUGIN_ROOT}/server.mjs".into()
                    )]),
                    errors: vec![],
                    notes: vec![],
                    account: None,
                },
                PluginSeen {
                    id: "vercel@claude-plugins-official".into(),
                    version: None,
                    enabled: true,
                    scope: None,
                    servers: BTreeMap::new(),
                    errors: vec!["x".into()],
                    notes: vec!["run update".into()],
                    account: None,
                }
            ])
        );
        assert_eq!(parse_claude_list(&json!({})), None);
    }

    #[test]
    fn codexs_list_installed_enabled_unless_false_and_account_marked() {
        let list = parse_codex_list(&json!({
            "installed": [
                {
                    "pluginId": "pdf@openai-bundled",
                    "version": "1",
                    "installed": true,
                    "enabled": true,
                    "source": { "source": "local", "path": "/p" }
                },
                { "pluginId": "x@y", "installed": false }
            ],
            "available": []
        }));
        assert_eq!(
            list,
            Some(vec![PluginSeen {
                id: "pdf@openai-bundled".into(),
                version: Some("1".into()),
                enabled: true,
                scope: None,
                servers: BTreeMap::new(),
                errors: vec![],
                notes: vec![],
                account: None,
            }])
        );
        let remote = parse_codex_list(&json!({
            "installed": [
                {
                    "pluginId": "gmail@openai-curated-remote",
                    "enabled": true,
                    "source": { "source": "remote", "id": "plugin_x" }
                }
            ]
        }));
        assert_eq!(remote.unwrap()[0].account, Some(true));
        assert_eq!(parse_codex_list(&json!([])), None);
    }

    #[test]
    fn marketplaces_claude_and_codex() {
        assert_eq!(
            parse_claude_markets(&json!([
                { "name": "a", "repo": "o/a" },
                { "name": "b", "path": "/p" },
                { "name": "c" }
            ])),
            Some(vec![
                PluginMarketSeen {
                    name: "a".into(),
                    source: "o/a".into()
                },
                PluginMarketSeen {
                    name: "b".into(),
                    source: "/p".into()
                },
                PluginMarketSeen {
                    name: "c".into(),
                    source: "".into()
                }
            ])
        );
        assert_eq!(
            parse_codex_markets(&json!({
                "marketplaces": [
                    { "name": "x", "root": "/r", "marketplaceSource": { "sourceType": "git", "source": "o/x" } },
                    { "name": "y", "root": "/ry" }
                ]
            })),
            Some(vec![
                PluginMarketSeen {
                    name: "x".into(),
                    source: "o/x".into()
                },
                PluginMarketSeen {
                    name: "y".into(),
                    source: "/ry".into()
                }
            ])
        );
    }

    #[test]
    fn settings_enabled_plugins_and_extra_known_marketplaces() {
        let raw = json!({
            "enabledPlugins": { "a@m": true, "b@m": false, "c@m": "yes" },
            "extraKnownMarketplaces": {
                "m": { "source": { "source": "github", "repo": "o/m" } },
                "d": { "source": { "source": "directory", "path": "/x" } }
            }
        })
        .to_string();
        assert_eq!(
            parse_settings(&raw),
            ParsedSettings {
                declared: BTreeMap::from([("a@m".into(), true), ("b@m".into(), false)]),
                declared_markets: BTreeMap::from([
                    ("m".into(), "o/m".into()),
                    ("d".into(), "/x".into())
                ]),
            }
        );
        assert_eq!(parse_settings("{"), ParsedSettings::default());
    }

    #[test]
    fn json_after_warning_line_and_last_result_line() {
        assert_eq!(json_of("warning: old node\n[1, 2]"), Some(json!([1, 2])));
        assert_eq!(json_of(""), None);
        assert_eq!(
            last_json_object("Cloning...\n{\"outcome\":\"ok\"}\n").map(Value::Object),
            Some(json!({ "outcome": "ok" }))
        );
        assert_eq!(
            server_line(&json!({ "type": "http", "url": "https://x/mcp" })),
            "https://x/mcp"
        );
    }

    #[test]
    fn edits_settings_rules() {
        let mut a = claude();
        a.declared = BTreeMap::from([("a@m".into(), true), ("b@m".into(), false)]);
        a.declared_markets = BTreeMap::from([("m".into(), "o/m".into())]);
        assert!(!edits_settings(&a, PluginOp::Install, Some("a@m"), None));
        assert!(edits_settings(&a, PluginOp::Install, Some("b@m"), None));
        assert!(!edits_settings(&a, PluginOp::Update, Some("a@m"), None));
        assert!(edits_settings(&a, PluginOp::Enable, Some("a@m"), None));
        assert!(!edits_settings(&a, PluginOp::MarketAdd, None, Some("o/m")));
        assert!(edits_settings(&a, PluginOp::MarketAdd, None, Some("o/n")));
        let mut cx = a.clone();
        cx.agent = PluginAgent::Codex;
        assert!(!edits_settings(&cx, PluginOp::Uninstall, Some("a@m"), None));
    }

    #[test]
    fn shared_settings_refusal() {
        let mut a = claude();
        a.declared = BTreeMap::from([("a@m".into(), true)]);
        let m = PluginMachineSeen {
            shared: true,
            agents: vec![a],
            ..machine()
        };
        let disable = PluginOpSpec {
            id: Some("a@m".into()),
            ..req(PluginAgent::Claude, PluginOp::Disable)
        };
        let install = PluginOpSpec {
            id: Some("a@m".into()),
            ..req(PluginAgent::Claude, PluginOp::Install)
        };
        let update = PluginOpSpec {
            id: Some("a@m".into()),
            ..req(PluginAgent::Claude, PluginOp::Update)
        };
        assert!(
            refusal(&m, &disable, &["mac"])
                .unwrap()
                .contains("Make it on mac")
        );
        assert_eq!(refusal(&m, &install, &["mac"]), None);
        assert_eq!(refusal(&m, &update, &["mac"]), None);
        assert_eq!(
            refusal(
                &PluginMachineSeen {
                    commits: true,
                    ..m.clone()
                },
                &disable,
                &["mac"]
            ),
            None
        );
        assert_eq!(
            refusal(
                &PluginMachineSeen {
                    shared: false,
                    ..m.clone()
                },
                &disable,
                &[]
            ),
            None
        );
        assert!(
            refusal(&m, &disable, &[])
                .unwrap()
                .contains("none is marked")
        );
    }

    #[test]
    fn away_missing_cli_unread_agent_and_codex_switch() {
        let upd = PluginOpSpec {
            id: Some("a@m".into()),
            ..req(PluginAgent::Claude, PluginOp::Update)
        };
        assert_eq!(
            refusal(
                &PluginMachineSeen {
                    away: Some("no ssh".into()),
                    ..machine()
                },
                &upd,
                &[]
            ),
            Some("gpd is away: no ssh".into())
        );
        let mut no_path = claude();
        no_path.path = None;
        assert_eq!(
            refusal(
                &PluginMachineSeen {
                    agents: vec![no_path],
                    ..machine()
                },
                &upd,
                &[]
            ),
            Some("claude is not installed on gpd".into())
        );
        assert!(
            refusal(
                &machine(),
                &PluginOpSpec {
                    id: Some("a@m".into()),
                    ..req(PluginAgent::Codex, PluginOp::Install)
                },
                &[]
            )
            .unwrap()
            .contains("does not read codex")
        );

        let base_p = PluginSeen {
            id: String::new(),
            version: None,
            enabled: true,
            scope: None,
            servers: BTreeMap::new(),
            errors: vec![],
            notes: vec![],
            account: None,
        };
        let cx_agent = PluginAgentSeen {
            agent: PluginAgent::Codex,
            plugins: vec![
                PluginSeen {
                    id: "a@m".into(),
                    ..base_p.clone()
                },
                PluginSeen {
                    id: "g@r-remote".into(),
                    account: Some(true),
                    ..base_p
                },
            ],
            ..claude()
        };
        let cx = PluginMachineSeen {
            shared: true,
            agents: vec![cx_agent],
            ..machine()
        };
        assert_eq!(
            refusal(
                &cx,
                &PluginOpSpec {
                    id: Some("a@m".into()),
                    ..req(PluginAgent::Codex, PluginOp::Disable)
                },
                &[]
            ),
            None
        );
        assert!(
            refusal(
                &cx,
                &PluginOpSpec {
                    id: Some("g@r-remote".into()),
                    ..req(PluginAgent::Codex, PluginOp::Disable)
                },
                &[]
            )
            .unwrap()
            .contains("ChatGPT account")
        );
        assert_eq!(
            refusal(
                &cx,
                &PluginOpSpec {
                    id: Some("b@m".into()),
                    ..req(PluginAgent::Codex, PluginOp::Enable)
                },
                &[]
            ),
            Some("b@m is not installed for codex on gpd".into())
        );
        assert!(
            refusal(
                &cx,
                &PluginOpSpec {
                    id: Some("a@m".into()),
                    ..req(PluginAgent::Codex, PluginOp::Update)
                },
                &[]
            )
            .unwrap()
            .contains("update the marketplace")
        );
        assert_eq!(
            refusal(
                &cx,
                &PluginOpSpec {
                    id: Some("a@m".into()),
                    ..req(PluginAgent::Codex, PluginOp::Install)
                },
                &[]
            ),
            None
        );
    }

    #[test]
    fn plan_codex_switch_and_cli_argv() {
        assert_eq!(
            op_plan(&PluginOpSpec {
                id: Some("a@m".into()),
                ..req(PluginAgent::Codex, PluginOp::Disable)
            }),
            Ok(OpPlan::Config {
                id: "a@m".into(),
                on: false
            })
        );
        assert_eq!(
            op_plan(&PluginOpSpec {
                id: Some("a@m".into()),
                ..req(PluginAgent::Codex, PluginOp::Enable)
            }),
            Ok(OpPlan::Config {
                id: "a@m".into(),
                on: true
            })
        );
        assert_eq!(
            op_plan(&PluginOpSpec {
                id: Some("../x".into()),
                ..req(PluginAgent::Codex, PluginOp::Enable)
            }),
            Err("a plugin is named name@marketplace".into())
        );
        assert_eq!(
            op_plan(&PluginOpSpec {
                id: Some("a@m".into()),
                ..req(PluginAgent::Claude, PluginOp::Disable)
            }),
            Ok(OpPlan::Cli {
                args: vec![
                    "plugin".into(),
                    "disable".into(),
                    "a@m".into(),
                    "--scope".into(),
                    "user".into(),
                    "--json".into(),
                ]
            })
        );
        assert_eq!(
            op_plan(&PluginOpSpec {
                id: Some("a@m".into()),
                ..req(PluginAgent::Codex, PluginOp::Update)
            }),
            Err(CODEX_UPDATE.into())
        );
    }

    #[test]
    fn argv_validation_and_generation() {
        let sha = "a".repeat(64);
        assert_eq!(
            op_args(&PluginOpSpec {
                id: Some("a@m".into()),
                ..req(PluginAgent::Claude, PluginOp::Install)
            }),
            Ok(vec![
                "plugin".into(),
                "install".into(),
                "a@m".into(),
                "--scope".into(),
                "user".into(),
                "--json".into(),
            ])
        );
        assert_eq!(
            op_args(&PluginOpSpec {
                id: Some("a@m".into()),
                accept: Some(sha.clone()),
                ..req(PluginAgent::Claude, PluginOp::Install)
            }),
            Ok(vec![
                "plugin".into(),
                "install".into(),
                "a@m".into(),
                "--scope".into(),
                "user".into(),
                "--json".into(),
                "--accept-command".into(),
                sha,
            ])
        );
        assert_eq!(
            op_args(&PluginOpSpec {
                source: Some("o/m".into()),
                ..req(PluginAgent::Claude, PluginOp::MarketAdd)
            }),
            Ok(vec![
                "plugin".into(),
                "marketplace".into(),
                "add".into(),
                "o/m".into(),
                "--scope".into(),
                "user".into(),
                "--json".into(),
            ])
        );
        assert_eq!(
            op_args(&PluginOpSpec {
                id: Some("a@m".into()),
                ..req(PluginAgent::Codex, PluginOp::Uninstall)
            }),
            Ok(vec![
                "plugin".into(),
                "remove".into(),
                "a@m".into(),
                "--json".into(),
            ])
        );
        assert_eq!(
            op_args(&PluginOpSpec {
                name: Some("m".into()),
                ..req(PluginAgent::Codex, PluginOp::MarketUpdate)
            }),
            Ok(vec![
                "plugin".into(),
                "marketplace".into(),
                "upgrade".into(),
                "m".into(),
                "--json".into(),
            ])
        );
        assert_eq!(
            op_args(&PluginOpSpec {
                id: Some("--evil@m".into()),
                ..req(PluginAgent::Claude, PluginOp::Install)
            }),
            Err("a plugin is named name@marketplace".into())
        );
        assert_eq!(
            op_args(&PluginOpSpec {
                id: Some("a".into()),
                ..req(PluginAgent::Claude, PluginOp::Install)
            }),
            Err("a plugin is named name@marketplace".into())
        );
        assert_eq!(
            op_args(&PluginOpSpec {
                source: Some("--upload-pack=x".into()),
                ..req(PluginAgent::Claude, PluginOp::MarketAdd)
            }),
            Err("a source cannot start with -".into())
        );
        assert_eq!(
            op_args(&PluginOpSpec {
                id: Some("a@m".into()),
                accept: Some("nope".into()),
                ..req(PluginAgent::Claude, PluginOp::Install)
            }),
            Err("accept is the sha256 the CLI showed".into())
        );
        assert_eq!(source_problem("a\nb"), Some("a source is one line"));
    }

    #[test]
    fn outcomes_claude_confirm_and_codex() {
        assert_eq!(
            outcome_of(
                PluginAgent::Claude,
                0,
                r#"{"outcome":"ok","message":"Successfully enabled"}"#,
                ""
            ),
            PluginOutcome::Ok {
                message: "Successfully enabled".into()
            }
        );
        assert_eq!(
            outcome_of(
                PluginAgent::Claude,
                1,
                r#"{"outcome":"failed","message":"already enabled","alreadyInGoalState":true}"#,
                "✘ x"
            ),
            PluginOutcome::Ok {
                message: "already enabled".into()
            }
        );
        assert_eq!(
            outcome_of(
                PluginAgent::Claude,
                1,
                r#"{"outcome":"failed","message":"not found"}"#,
                ""
            ),
            PluginOutcome::Failed {
                message: "not found".into()
            }
        );
        assert_eq!(
            outcome_of(PluginAgent::Claude, 1, "", "✘ Failed to install: nope\n"),
            PluginOutcome::Failed {
                message: "Failed to install: nope".into()
            }
        );
        let sha = "b".repeat(64);
        assert_eq!(
            outcome_of(
                PluginAgent::Claude,
                1,
                &json!({
                    "outcome": "failed",
                    "message": "confirm",
                    "shownCommand": { "command": "npx thing", "sha256": sha }
                })
                .to_string(),
                ""
            ),
            PluginOutcome::Confirm {
                message: "confirm".into(),
                command: "npx thing".into(),
                sha256: sha,
            }
        );
        assert_eq!(
            outcome_of(PluginAgent::Codex, 0, r#"{"message":"added"}"#, ""),
            PluginOutcome::Ok {
                message: "added".into()
            }
        );
        assert_eq!(
            outcome_of(PluginAgent::Codex, 2, "", "error: no such plugin"),
            PluginOutcome::Failed {
                message: "error: no such plugin".into()
            }
        );
    }

    #[test]
    fn catalog_parsing_and_search() {
        let all = catalog_of(
            PluginAgent::Claude,
            &json!({
                "installed": [{ "id": "remember@o" }],
                "available": [
                    { "pluginId": "remember@o", "name": "remember", "description": "Continuous memory for Claude Code", "marketplaceName": "o", "installCount": 50 },
                    { "pluginId": "asana@o", "name": "asana", "description": "Connects Claude Code to Asana", "marketplaceName": "o", "installCount": 900 },
                    { "pluginId": "carbone@o", "name": "carbone", "description": "templating language reference", "marketplaceName": "o" },
                    { "pluginId": "not an id", "name": "x" }
                ]
            }),
        );
        let summary: Vec<(&str, bool, Option<f64>)> = all
            .iter()
            .map(|e| (e.id.as_str(), e.installed, e.installs))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("remember@o", true, Some(50.0)),
                ("asana@o", false, Some(900.0)),
                ("carbone@o", false, None),
            ]
        );
        let ids = |q: &str, limit: usize| -> Vec<String> {
            search_catalog(&all, q, limit)
                .entries
                .into_iter()
                .map(|e| e.id)
                .collect()
        };
        assert_eq!(ids("memory", 10), vec!["remember@o"]);
        assert_eq!(ids("templat", 10), vec!["carbone@o"]);
        let cut = search_catalog(&all, "", 1);
        assert_eq!(cut.total, 3);
        assert_eq!(cut.entries, vec![all[1].clone()]);
        assert_eq!(ids("claude code", 10), vec!["asana@o", "remember@o"]);
    }

    #[test]
    fn settings_json_commit_changes_and_messages() {
        let before = json!({
            "enabledPlugins": { "a@m": true, "b@m": true, "c@m": false, "d@m": true },
            "extraKnownMarketplaces": {
                "m": { "source": { "source": "github", "repo": "o/m" } },
                "gone": { "source": { "source": "github", "repo": "o/gone" } }
            },
            "env": { "TOKEN": "old" },
            "model": "opus"
        })
        .to_string();
        let after = json!({
            "enabledPlugins": { "a@m": false, "b@m": true, "c@m": true, "e@n": true, "f@n": false },
            "extraKnownMarketplaces": {
                "m": { "source": { "source": "github", "repo": "o/m2" } },
                "n": { "source": { "source": "github", "repo": "o/n" } }
            },
            "env": { "TOKEN": "new" },
            "model": "opus",
            "hooks": {}
        })
        .to_string();

        let c = settings_change(&before, &after);
        assert_eq!(
            c,
            SettingsChange {
                on: vec!["c@m".into(), "e@n".into()],
                off: vec!["a@m".into(), "f@n".into()],
                dropped: vec!["d@m".into()],
                markets_added: vec!["n".into()],
                markets_removed: vec!["gone".into()],
                markets_changed: vec!["m".into()],
                other: vec!["env".into(), "hooks".into()],
            }
        );
        let lines = change_lines(&c);
        assert_eq!(
            lines,
            vec![
                "turns on c@m, e@n",
                "turns off a@m, f@n",
                "drops d@m",
                "adds the marketplace n",
                "removes the marketplace gone",
                "changes the source of the marketplace m",
                "also changes env, hooks",
            ]
        );
        assert!(!serde_json::to_string(&lines).unwrap().contains("new"));
        assert_eq!(
            change_lines(&settings_change(
                &json!({ "model": "a" }).to_string(),
                &json!({ "model": "b" }).to_string()
            )),
            vec!["changes model"]
        );
        assert_eq!(
            settings_change(
                "",
                &json!({ "enabledPlugins": { "a@m": true } }).to_string()
            )
            .on,
            vec!["a@m"]
        );

        let one = settings_change(
            &json!({ "enabledPlugins": { "a@m": true } }).to_string(),
            &json!({ "enabledPlugins": { "a@m": false } }).to_string(),
        );
        assert_eq!(
            commit_message(&one, "mac"),
            "settings.json: turn off a@m\n\nCommitted from canopy on mac."
        );
        let many: Vec<String> = commit_message(&c, "mac")
            .split('\n')
            .map(String::from)
            .collect();
        assert_eq!(many[0], "settings.json: 9 changes");
        assert!(many.contains(&"- change env, hooks".to_string()));
        assert_eq!(
            commit_message(&settings_change("{}", "{ }"), "mac"),
            "settings.json: its layout only\n\nCommitted from canopy on mac."
        );
    }
}
