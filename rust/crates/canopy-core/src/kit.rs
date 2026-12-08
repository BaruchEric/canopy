//! The kit's pure core (`src/core/kit.ts`): the manifest, what each machine
//! should hold, and what to do about it.

use crate::js::num as js_num;
use crate::pathx::{js_cmp, js_ws};
use crate::secretfile::{
    DOTENV_KEY, HEADER_NAME, MCP_SERVER, MCP_SERVER_SRC, SECRET_NAME, SINK_ID, canonical,
    mcp_sink_id, parse_mcp_allow,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

pub static SKILL_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9._-]*$").unwrap());

/// any server's name: the server part of an `mcp:` allow entry
pub static MCP_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("^{MCP_SERVER_SRC}$")).unwrap());

static REF_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\$\{(env|secret):([^}]*)\}$").unwrap());
static HTTP_URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^https?://").unwrap());

pub const WRAPPER: &str = "~/.claude/bin/canopy-mcp-env";

/// why adopt waits: it keeps a hand-made entry in ~/.claude/.canopy-kit-mcp.json
pub const OWNED_NOT_IGNORED: &str =
    "dotclaude does not ignore .canopy-kit-mcp.json here; pull dotclaude";

pub const TOOL_TIMEOUT_S: u64 = 10;

/// fields the kit writes itself, so an option cannot set them
const RESERVED: [&str; 7] = [
    "type",
    "command",
    "args",
    "url",
    "env",
    "headers",
    "http_headers",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KitMode {
    Store,
    Link,
    Copy,
}

impl KitMode {
    fn from_str(s: &str) -> Option<Self> {
        match s {
            "store" => Some(Self::Store),
            "link" => Some(Self::Link),
            "copy" => Some(Self::Copy),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KitMachine {
    pub name: String,
    pub backend: Option<String>,
    pub ssh: Option<String>,
    pub via: Option<String>,
    pub dev: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commits: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KitMcpFormat {
    ClaudeJson,
    CodexToml,
}

impl KitMcpFormat {
    fn from_str(s: &str) -> Option<Self> {
        match s {
            "claude-json" => Some(Self::ClaudeJson),
            "codex-toml" => Some(Self::CodexToml),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KitMcpTarget {
    pub file: String,
    pub format: KitMcpFormat,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KitTarget {
    pub agent: String,
    pub skills: String,
    pub mode: KitMode,
    pub machines: Option<Vec<String>>,
    pub mcp: Option<KitMcpTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KitRule {
    pub agents: Vec<String>,
    pub machines: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KitOnlyRule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machines: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KitToolOs {
    Darwin,
    Arch,
    Debian,
}

impl KitToolOs {
    fn from_str(s: &str) -> Option<Self> {
        match s {
            "darwin" => Some(Self::Darwin),
            "arch" => Some(Self::Arch),
            "debian" => Some(Self::Debian),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KitTool {
    pub name: String,
    pub check: String,
    pub install: BTreeMap<KitToolOs, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KitToolSeen {
    pub name: String,
    pub code: Option<i32>,
    pub err: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum KitMcpValue {
    Literal { literal: String },
    Env { env: String },
    Secret { secret: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum KitMcpOption {
    Str(String),
    Num(f64),
    Bool(bool),
}

impl KitMcpOption {
    fn to_value_expanded(&self, home: &str) -> Value {
        match self {
            Self::Str(s) => Value::String(expand_home(s, home)),
            Self::Num(n) => js_num(*n),
            Self::Bool(b) => Value::Bool(*b),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KitMcpServer {
    pub name: String,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    pub env: BTreeMap<String, KitMcpValue>,
    pub headers: BTreeMap<String, KitMcpValue>,
    pub agents: Option<Vec<String>>,
    pub machines: Option<Vec<String>>,
    pub options: BTreeMap<String, BTreeMap<String, KitMcpOption>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginAgent {
    Claude,
    Codex,
}

impl PluginAgent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    fn from_str(s: &str) -> Option<Self> {
        match s {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KitManifest {
    pub machines: Vec<KitMachine>,
    pub targets: Vec<KitTarget>,
    pub default: KitRule,
    pub only: BTreeMap<String, KitOnlyRule>,
    pub exclude: Vec<String>,
    pub mcp: Vec<KitMcpServer>,
    pub tools: Vec<KitTool>,
    #[serde(default)]
    pub plugins: Vec<PluginAgent>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KitEntryKind {
    Dir,
    Link,
    File,
}

impl KitEntryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dir => "dir",
            Self::Link => "link",
            Self::File => "file",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "dir" => Some(Self::Dir),
            "link" => Some(Self::Link),
            "file" => Some(Self::File),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KitEntry {
    pub name: String,
    pub kind: KitEntryKind,
    pub link: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KitSeenTarget {
    pub agent: String,
    pub dir: String,
    pub exists: bool,
    pub parent_exists: bool,
    pub entries: Vec<KitEntry>,
    pub placed: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopted_from: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KitStoreState {
    pub tracked: Vec<String>,
    pub branch: Option<String>,
    pub ahead: i64,
    pub behind: i64,
    pub dirty: i64,
    pub fetch_failed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KitSeen {
    pub machine: String,
    pub at: i64,
    pub away: Option<String>,
    pub home: String,
    pub store: Option<KitStoreState>,
    pub targets: Vec<KitSeenTarget>,
    pub sources: BTreeMap<String, bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_like: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<KitToolSeen>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum KitAction {
    Mkdir {
        agent: String,
    },
    Link {
        agent: String,
        name: String,
        link: String,
    },
    Relink {
        agent: String,
        name: String,
        link: String,
    },
    Remove {
        agent: String,
        name: String,
    },
    Pull,
    McpSet {
        agent: String,
        name: String,
    },
    McpRemove {
        agent: String,
        name: String,
    },
    McpAdopt {
        agent: String,
        name: String,
    },
    McpRestore {
        agent: String,
        name: String,
    },
    SkillAdopt {
        agent: String,
        name: String,
        link: String,
    },
    SkillRestore {
        agent: String,
        name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum KitMcpAction {
    McpSet { agent: String, name: String },
    McpRemove { agent: String, name: String },
    McpAdopt { agent: String, name: String },
    McpRestore { agent: String, name: String },
}

impl KitMcpAction {
    pub fn agent(&self) -> &str {
        match self {
            Self::McpSet { agent, .. }
            | Self::McpRemove { agent, .. }
            | Self::McpAdopt { agent, .. }
            | Self::McpRestore { agent, .. } => agent,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::McpSet { name, .. }
            | Self::McpRemove { name, .. }
            | Self::McpAdopt { name, .. }
            | Self::McpRestore { name, .. } => name,
        }
    }
}

impl From<KitMcpAction> for KitAction {
    fn from(a: KitMcpAction) -> Self {
        match a {
            KitMcpAction::McpSet { agent, name } => Self::McpSet { agent, name },
            KitMcpAction::McpRemove { agent, name } => Self::McpRemove { agent, name },
            KitMcpAction::McpAdopt { agent, name } => Self::McpAdopt { agent, name },
            KitMcpAction::McpRestore { agent, name } => Self::McpRestore { agent, name },
        }
    }
}

impl TryFrom<&KitAction> for KitMcpAction {
    type Error = ();
    fn try_from(a: &KitAction) -> Result<Self, ()> {
        match a {
            KitAction::McpSet { agent, name } => Ok(Self::McpSet {
                agent: agent.clone(),
                name: name.clone(),
            }),
            KitAction::McpRemove { agent, name } => Ok(Self::McpRemove {
                agent: agent.clone(),
                name: name.clone(),
            }),
            KitAction::McpAdopt { agent, name } => Ok(Self::McpAdopt {
                agent: agent.clone(),
                name: name.clone(),
            }),
            KitAction::McpRestore { agent, name } => Ok(Self::McpRestore {
                agent: agent.clone(),
                name: name.clone(),
            }),
            _ => Err(()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KitCellState {
    Ok,
    Missing,
    Drift,
    Foreign,
    Local,
    Off,
    NoSource,
    Noagent,
    Away,
    NotAllowed,
    StaleAllowance,
    NoSink,
    Adoptable,
    Unsupported,
    Unresolved,
    CheckFailed,
    NoInstall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KitCellKind {
    Mcp,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KitCell {
    pub machine: String,
    pub agent: String,
    pub skill: String,
    pub state: KitCellState,
    pub why: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<KitCellKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sudo: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KitApplyFailed {
    pub action: KitAction,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KitApplyResult {
    pub machine: String,
    pub done: Vec<KitAction>,
    pub failed: Vec<KitApplyFailed>,
}

/// an MCP entry as an agent's file holds it, or as the kit would write it
pub type KitMcpEntry = Map<String, Value>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KitMcpFileSeen {
    pub agent: String,
    pub path: String,
    pub stamp: String,
    pub exists: bool,
    pub text: String,
    pub entries: Option<BTreeMap<String, KitMcpEntry>>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KitMcpOwned {
    pub placed: BTreeMap<String, Vec<String>>,
    pub adopted_from: BTreeMap<String, BTreeMap<String, KitMcpEntry>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KitMcpSeen {
    pub claude: Option<String>,
    pub ignored: bool,
    pub wrapper: bool,
    pub owned: KitMcpOwned,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owned_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owned_ignored: Option<bool>,
    pub files: Vec<KitMcpFileSeen>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SecretKeyState {
    Same,
    Drift,
    Missing,
    Waiting,
    Unknown,
}

impl SecretKeyState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Same => "same",
            Self::Drift => "drift",
            Self::Missing => "missing",
            Self::Waiting => "waiting",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretMeta {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub created: String,
    #[serde(default)]
    pub rotated: String,
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default)]
    pub used_by: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretSinkInfo {
    pub id: String,
    pub machine: String,
    pub path: String,
    pub format: String,
    pub keys: BTreeMap<String, String>,
    pub state: BTreeMap<String, SecretKeyState>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SecretsRole {
    Writer,
    Reader,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretsInfo {
    pub ok: bool,
    pub error: Option<String>,
    pub backend: String,
    pub role: SecretsRole,
    pub head: Option<String>,
    pub refused: Option<String>,
    pub lock: String,
    pub recipient: Option<String>,
    pub secrets: Vec<SecretMeta>,
    pub sinks: Vec<SecretSinkInfo>,
    #[serde(default)]
    pub session: bool,
    #[serde(default)]
    pub first_passkey: bool,
    #[serde(default)]
    pub gate: String,
    #[serde(default)]
    pub unpushed: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct KitMcpCtx {
    pub mcp: KitMcpSeen,
    pub hashes: BTreeMap<String, String>,
    pub secrets: Option<SecretsInfo>,
    pub home: String,
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KitMcpDef {
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    pub env: Vec<String>,
    pub headers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KitMcpSecrets {
    pub env: BTreeMap<String, String>,
    pub headers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BuildEntryResult {
    Entry(KitMcpEntry),
    Blocked { state: KitCellState, why: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Allowance {
    Allowed,
    Stale,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerReadyResult {
    Ok,
    Waiting,
    Blocked { state: KitCellState, why: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlanMcpResult {
    pub actions: Vec<KitAction>,
    pub entries: BTreeMap<String, KitMcpEntry>,
}

pub struct CellView<'a> {
    pub seen: &'a KitSeen,
    pub dev: &'a str,
    pub ctx: Option<&'a KitMcpCtx>,
    pub mcp_error: Option<&'a str>,
}

fn strs(v: Option<&Value>) -> Option<Vec<String>> {
    let arr = v?.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(item.as_str()?.to_string());
    }
    Some(out)
}

fn non_empty_str(v: Option<&Value>) -> Option<String> {
    let s = v?.as_str()?;
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

/// `parseMcpValue()`.
pub fn parse_mcp_value(v: &Value) -> Result<KitMcpValue, String> {
    let Some(s) = v.as_str() else {
        return Err("is not a string".into());
    };
    if let Some(caps) = REF_RE.captures(s) {
        let kind = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let name = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        if kind == "env" {
            return if DOTENV_KEY.is_match(name) {
                Ok(KitMcpValue::Env {
                    env: name.to_string(),
                })
            } else {
                Err(format!("${{env:{name}}} is not a variable name"))
            };
        }
        return if SECRET_NAME.is_match(name) {
            Ok(KitMcpValue::Secret {
                secret: name.to_string(),
            })
        } else {
            Err(format!("${{secret:{name}}} is not a secret name"))
        };
    }
    if s.contains("${") {
        return Err("holds ${ that is not one whole ${env:NAME} or ${secret:NAME}".into());
    }
    Ok(KitMcpValue::Literal {
        literal: s.to_string(),
    })
}

/// `hasSecrets()`.
pub fn has_secrets(s: &KitMcpServer) -> bool {
    s.env
        .values()
        .chain(s.headers.values())
        .any(|v| matches!(v, KitMcpValue::Secret { .. }))
}

fn secret_map(vals: &BTreeMap<String, KitMcpValue>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (k, v) in vals {
        if let KitMcpValue::Secret { secret } = v {
            out.insert(k.clone(), secret.clone());
        }
    }
    out
}

/// `secretsOf()`.
pub fn secrets_of(s: &KitMcpServer) -> KitMcpSecrets {
    KitMcpSecrets {
        env: secret_map(&s.env),
        headers: secret_map(&s.headers),
    }
}

/// `mcpDefOf()`.
pub fn mcp_def_of(s: &KitMcpServer) -> KitMcpDef {
    let mut env: Vec<String> = s.env.keys().cloned().collect();
    env.sort_by(|a, b| js_cmp(a, b));
    let mut headers: Vec<String> = s.headers.keys().cloned().collect();
    headers.sort_by(|a, b| js_cmp(a, b));
    KitMcpDef {
        command: s.command.clone(),
        args: s.args.clone(),
        url: s.url.clone(),
        env,
        headers,
    }
}

fn parse_server_fail<T>(errors: &mut Vec<String>, at: &str, why: String) -> Option<T> {
    errors.push(format!("{at}: {why}"));
    None
}

fn parse_server(
    name: &str,
    s: &Map<String, Value>,
    machines: &[KitMachine],
    targets: &[KitTarget],
    errors: &mut Vec<String>,
) -> Option<KitMcpServer> {
    let at = format!("mcp.{name}");
    let command = non_empty_str(s.get("command"));
    let url = non_empty_str(s.get("url"));
    if command.is_none() == url.is_none() {
        return parse_server_fail(errors, &at, "needs command or url, not both".into());
    }
    if let Some(u) = &url
        && !HTTP_URL.is_match(u)
    {
        return parse_server_fail(errors, &at, "url is http or https".into());
    }
    if url.is_some() && s.contains_key("args") {
        return parse_server_fail(errors, &at, "args are for a command only".into());
    }
    if url.is_some() && s.contains_key("env") {
        return parse_server_fail(errors, &at, "env is for a command only".into());
    }
    if command.is_some() && s.contains_key("headers") {
        return parse_server_fail(errors, &at, "headers are for a url only".into());
    }
    let args = match s.get("args") {
        None => Vec::new(),
        Some(v) => match strs(Some(v)) {
            Some(a) => a,
            None => return parse_server_fail(errors, &at, "args is a list of strings".into()),
        },
    };
    let parse_values = |field: &str,
                        re: &Regex,
                        errors: &mut Vec<String>|
     -> Option<BTreeMap<String, KitMcpValue>> {
        let Some(raw) = s.get(field) else {
            return Some(BTreeMap::new());
        };
        let Some(obj) = raw.as_object() else {
            errors.push(format!("{at}: {field} is an object"));
            return None;
        };
        let mut out = BTreeMap::new();
        for (k, v) in obj {
            if !re.is_match(k) {
                errors.push(format!("{at}: {field}.{k} is not a name"));
                return None;
            }
            match parse_mcp_value(v) {
                Ok(parsed) => {
                    out.insert(k.clone(), parsed);
                }
                Err(why) => {
                    errors.push(format!("{at}: {field}.{k} {why}"));
                    return None;
                }
            }
        }
        Some(out)
    };
    let env = parse_values("env", &DOTENV_KEY, errors);
    let headers = parse_values("headers", &HEADER_NAME, errors);
    let (Some(env), Some(headers)) = (env, headers) else {
        return None;
    };
    let agents = match s.get("agents") {
        None => None,
        Some(v) => match strs(Some(v)) {
            Some(a) => Some(a),
            None => {
                return parse_server_fail(
                    errors,
                    &at,
                    "agents and machines are lists of names".into(),
                );
            }
        },
    };
    let ms = match s.get("machines") {
        None => None,
        Some(v) => match strs(Some(v)) {
            Some(m) => Some(m),
            None => {
                return parse_server_fail(
                    errors,
                    &at,
                    "agents and machines are lists of names".into(),
                );
            }
        },
    };
    if let Some(a_list) = &agents
        && let Some(no_agent) = a_list
            .iter()
            .find(|a| !targets.iter().any(|t| t.agent == **a && t.mcp.is_some()))
    {
        return parse_server_fail(
            errors,
            &at,
            format!("agents names {no_agent}, which no target with an mcp file declares"),
        );
    }
    if let Some(m_list) = &ms
        && let Some(no_machine) = m_list
            .iter()
            .find(|m| !machines.iter().any(|x| x.name == **m))
    {
        return parse_server_fail(
            errors,
            &at,
            format!("machines names {no_machine}, which machines does not declare"),
        );
    }
    let mut options: BTreeMap<String, BTreeMap<String, KitMcpOption>> = BTreeMap::new();
    if let Some(raw_opts) = s.get("options") {
        let Some(raw_obj) = raw_opts.as_object() else {
            return parse_server_fail(
                errors,
                &at,
                "options is an object of agent to fields".into(),
            );
        };
        for (agent, o) in raw_obj {
            let Some(o_obj) = o.as_object() else {
                return parse_server_fail(errors, &at, format!("options.{agent} is an object"));
            };
            let mut fields = BTreeMap::new();
            for (k, v) in o_obj {
                if RESERVED.contains(&k.as_str()) {
                    return parse_server_fail(
                        errors,
                        &at,
                        format!("options.{agent}.{k} is reserved; the kit writes it"),
                    );
                }
                let opt = match v {
                    Value::String(st) => KitMcpOption::Str(st.clone()),
                    Value::Number(n) => KitMcpOption::Num(n.as_f64().unwrap_or(0.0)),
                    Value::Bool(b) => KitMcpOption::Bool(*b),
                    _ => {
                        return parse_server_fail(
                            errors,
                            &at,
                            format!("options.{agent}.{k} is a string, a number or a boolean"),
                        );
                    }
                };
                fields.insert(k.clone(), opt);
            }
            options.insert(agent.clone(), fields);
        }
    }
    let server = KitMcpServer {
        name: name.to_string(),
        command,
        args,
        url,
        env,
        headers,
        agents,
        machines: ms.clone(),
        options,
    };
    if has_secrets(&server) {
        if !MCP_SERVER.is_match(name) {
            return parse_server_fail(
                errors,
                &at,
                "a server with secrets has a name of a-z, 0-9 and -, at most 32 long".into(),
            );
        }
        if !server.options.is_empty() {
            return parse_server_fail(
                errors,
                &at,
                "options are for servers without secrets".into(),
            );
        }
        for m in machines {
            if let Some(m_list) = &ms
                && !m_list.contains(&m.name)
            {
                continue;
            }
            let id = mcp_sink_id(name, &m.name, true);
            if !SINK_ID.is_match(&id) {
                return parse_server_fail(
                    errors,
                    &at,
                    format!("the sink id {id} is too long; shorten the server's name"),
                );
            }
        }
    }
    Some(server)
}

fn parse_tools(raw: Option<&Value>, errors: &mut Vec<String>) -> Vec<KitTool> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    let Some(obj) = raw.as_object() else {
        errors.push("tools: an object of tool name to check and install".into());
        return Vec::new();
    };
    let mut out = Vec::new();
    for (name, t) in obj {
        let at = format!("tools.{name}");
        let Some(t_obj) = t.as_object().filter(|_| SKILL_NAME.is_match(name)) else {
            errors.push(format!("{at}: bad name or not an object"));
            continue;
        };
        let Some(check) = non_empty_str(t_obj.get("check")) else {
            errors.push(format!("{at}.check: a non-empty string"));
            continue;
        };
        let mut install = BTreeMap::new();
        let mut bad = false;
        if let Some(raw_install) = t_obj.get("install") {
            let Some(inst_obj) = raw_install.as_object() else {
                errors.push(format!("{at}.install: an object of os to line"));
                continue;
            };
            for (os, line) in inst_obj {
                let Some(tool_os) = KitToolOs::from_str(os) else {
                    errors.push(format!("{at}.install.{os}: not darwin, arch or debian"));
                    bad = true;
                    continue;
                };
                let Some(l) = non_empty_str(Some(line)) else {
                    errors.push(format!("{at}.install.{os}: a non-empty string"));
                    bad = true;
                    continue;
                };
                install.insert(tool_os, l);
            }
        }
        if !bad {
            out.push(KitTool {
                name: name.clone(),
                check,
                install,
            });
        }
    }
    out
}

fn parse_plugin_agents(
    v: Option<&Value>,
    targets: &[KitTarget],
    errors: &mut Vec<String>,
) -> Vec<PluginAgent> {
    let Some(v) = v else {
        return Vec::new();
    };
    let Some(list) = strs(Some(v)) else {
        errors.push("plugins: a list of agents, claude or codex".into());
        return Vec::new();
    };
    let mut out = Vec::new();
    for a in list {
        let Some(agent) = PluginAgent::from_str(&a) else {
            errors.push(format!(
                "plugins: {a} has no plugin CLI the kit knows; claude or codex"
            ));
            continue;
        };
        if !targets.iter().any(|t| t.agent == agent.as_str()) {
            errors.push(format!(
                "plugins: {} has no target, so no machine to read its plugins on",
                agent.as_str()
            ));
        } else if !out.contains(&agent) {
            out.push(agent);
        }
    }
    out
}

/// `parseKit()`.
pub fn parse_kit(raw: &Value) -> Result<KitManifest, Vec<String>> {
    let Some(raw) = raw.as_object() else {
        return Err(vec!["kit.json is not an object".into()]);
    };
    if raw.get("version").and_then(Value::as_f64) != Some(1.0) {
        return Err(vec!["version: only 1 is known".into()]);
    }
    let mut errors: Vec<String> = Vec::new();

    let mut machines = Vec::new();
    if let Some(raw_machines) = raw.get("machines").and_then(Value::as_object) {
        for (name, m) in raw_machines {
            let Some(m_obj) = m.as_object() else {
                errors.push(format!("machines.{name}: not an object"));
                continue;
            };
            let backend = non_empty_str(m_obj.get("backend"));
            let ssh = non_empty_str(m_obj.get("ssh"));
            let via = non_empty_str(m_obj.get("via"));
            let dev = non_empty_str(m_obj.get("dev"));
            if backend.is_none() && ssh.is_none() {
                errors.push(format!("machines.{name}: needs backend or ssh"));
            }
            if ssh.is_some() && (via.is_none() || dev.is_none()) {
                errors.push(format!("machines.{name}: an ssh machine needs via and dev"));
            }
            if let Some(c) = m_obj.get("commits")
                && !c.is_boolean()
            {
                errors.push(format!("machines.{name}.commits: true or false"));
            }
            let commits = if m_obj.get("commits") == Some(&Value::Bool(true)) {
                Some(true)
            } else {
                None
            };
            machines.push(KitMachine {
                name: name.clone(),
                backend,
                ssh,
                via,
                dev,
                commits,
            });
        }
    }

    let mut targets: Vec<KitTarget> = Vec::new();
    if let Some(raw_targets) = raw.get("targets").and_then(Value::as_array) {
        for (i, t) in raw_targets.iter().enumerate() {
            let Some(t_obj) = t.as_object() else {
                errors.push(format!("targets[{i}]: not an object"));
                continue;
            };
            let agent = non_empty_str(t_obj.get("agent"));
            let skills = non_empty_str(t_obj.get("skills"));
            let mode = t_obj
                .get("mode")
                .and_then(Value::as_str)
                .and_then(KitMode::from_str);
            let (Some(agent), Some(skills), Some(mode)) = (agent, skills, mode) else {
                errors.push(format!("targets[{i}]: needs agent, skills and mode"));
                continue;
            };
            if targets.iter().any(|x| x.agent == agent) {
                errors.push(format!("targets[{i}]: agent {agent} appears twice"));
                continue;
            }
            if mode == KitMode::Store && t_obj.contains_key("machines") {
                errors.push(format!(
                    "targets[{i}]: the store target is on every machine, so it takes no machines"
                ));
            }
            let mut mcp: Option<KitMcpTarget> = None;
            if let Some(raw_mcp) = t_obj.get("mcp") {
                let o = raw_mcp.as_object();
                let file = non_empty_str(o.and_then(|m| m.get("file")));
                let format = o
                    .and_then(|m| m.get("format"))
                    .and_then(Value::as_str)
                    .and_then(KitMcpFormat::from_str);
                let fits = matches!(
                    (format, agent.as_str()),
                    (Some(KitMcpFormat::ClaudeJson), "claude")
                        | (Some(KitMcpFormat::CodexToml), "codex")
                );
                match (file, format, fits) {
                    (Some(f), Some(fmt), true) => {
                        if fmt == KitMcpFormat::ClaudeJson && f != "~/.claude.json" {
                            errors.push(format!(
                                "targets[{i}].mcp: claude mcp writes ~/.claude.json, so the file is that"
                            ));
                        } else {
                            mcp = Some(KitMcpTarget {
                                file: f,
                                format: fmt,
                            });
                        }
                    }
                    _ => {
                        errors.push(format!(
                            "targets[{i}].mcp: needs a file, and the format claude-json for claude or codex-toml for codex"
                        ));
                    }
                }
            }
            targets.push(KitTarget {
                agent,
                skills,
                mode,
                machines: if t_obj.contains_key("machines") {
                    strs(t_obj.get("machines"))
                } else {
                    None
                },
                mcp,
            });
        }
    }
    if targets.iter().filter(|t| t.mode == KitMode::Store).count() != 1 {
        errors.push("targets: exactly one target has mode store".into());
    }

    let raw_skills = raw.get("skills").and_then(Value::as_object);
    let all = KitRule {
        agents: vec!["*".into()],
        machines: vec!["*".into()],
    };
    let default = {
        let o = raw_skills
            .and_then(|s| s.get("default"))
            .and_then(Value::as_object);
        KitRule {
            agents: strs(o.and_then(|x| x.get("agents"))).unwrap_or_else(|| all.agents.clone()),
            machines: strs(o.and_then(|x| x.get("machines")))
                .unwrap_or_else(|| all.machines.clone()),
        }
    };
    let mut only = BTreeMap::new();
    if let Some(raw_only) = raw_skills
        .and_then(|s| s.get("only"))
        .and_then(Value::as_object)
    {
        for (name, o) in raw_only {
            let Some(o_obj) = o.as_object().filter(|_| SKILL_NAME.is_match(name)) else {
                errors.push(format!("skills.only.{name}: bad name or not an object"));
                continue;
            };
            let entry = KitOnlyRule {
                agents: strs(o_obj.get("agents")),
                machines: strs(o_obj.get("machines")),
                source: non_empty_str(o_obj.get("source")),
            };
            only.insert(name.clone(), entry);
        }
    }
    let mut mcp = Vec::new();
    if let Some(raw_mcp) = raw.get("mcp") {
        let Some(mcp_obj) = raw_mcp.as_object() else {
            errors.push("mcp: an object of server name to definition".into());
            // skip loop
            let tools = parse_tools(raw.get("tools"), &mut errors);
            let plugins = parse_plugin_agents(raw.get("plugins"), &targets, &mut errors);
            let _ = (tools, plugins);
            return Err(errors);
        };
        for (name, s) in mcp_obj {
            let Some(s_obj) = s.as_object().filter(|_| MCP_NAME.is_match(name)) else {
                errors.push(format!("mcp.{name}: bad name or not an object"));
                continue;
            };
            if let Some(server) = parse_server(name, s_obj, &machines, &targets, &mut errors) {
                mcp.push(server);
            }
        }
    }
    let tools = parse_tools(raw.get("tools"), &mut errors);
    let plugins = parse_plugin_agents(raw.get("plugins"), &targets, &mut errors);
    if !errors.is_empty() {
        return Err(errors);
    }
    let exclude = strs(raw_skills.and_then(|s| s.get("exclude"))).unwrap_or_default();
    Ok(KitManifest {
        machines,
        targets,
        default,
        only,
        exclude,
        mcp,
        tools,
        plugins,
    })
}

/// `expandHome()`.
pub fn expand_home(path: &str, home: &str) -> String {
    if path == "~" {
        return home.to_string();
    }
    if let Some(rest) = path.strip_prefix("~/") {
        format!("{home}/{rest}")
    } else {
        path.to_string()
    }
}

/// `mcpHash()`: SHA-256 over the canonical JSON of the names-only definition.
pub fn mcp_hash(def: &KitMcpDef) -> String {
    let mut env = def.env.clone();
    env.sort_by(|a, b| js_cmp(a, b));
    let mut headers = def.headers.clone();
    headers.sort_by(|a, b| js_cmp(a, b));
    let mut obj = Map::new();
    obj.insert(
        "command".into(),
        def.command
            .as_ref()
            .map_or(Value::Null, |s| Value::String(s.clone())),
    );
    obj.insert(
        "args".into(),
        Value::Array(def.args.iter().cloned().map(Value::String).collect()),
    );
    obj.insert(
        "url".into(),
        def.url
            .as_ref()
            .map_or(Value::Null, |s| Value::String(s.clone())),
    );
    obj.insert(
        "env".into(),
        Value::Array(env.into_iter().map(Value::String).collect()),
    );
    obj.insert(
        "headers".into(),
        Value::Array(headers.into_iter().map(Value::String).collect()),
    );
    let text = canonical(&Value::Object(obj));
    let digest = Sha256::digest(text.as_bytes());
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn parts(p: &str) -> Vec<&str> {
    p.split('/')
        .filter(|x| !x.is_empty() && *x != ".")
        .collect()
}

/// `relPath()`: a posix relative path between two absolute dirs.
pub fn rel_path(from: &str, to: &str) -> String {
    let a = parts(from);
    let b = parts(to);
    let mut i = 0;
    while i < a.len() && i < b.len() && a[i] == b[i] {
        i += 1;
    }
    let mut segs: Vec<&str> = std::iter::repeat_n("..", a.len() - i).collect();
    segs.extend_from_slice(&b[i..]);
    if segs.is_empty() {
        ".".into()
    } else {
        segs.join("/")
    }
}

/// `storeTarget()`.
pub fn store_target(kit: &KitManifest) -> &KitTarget {
    kit.targets
        .iter()
        .find(|t| t.mode == KitMode::Store)
        .expect("kit manifest has a store target")
}

/// `targetsFor()`: keeps the store first and drops targets for other machines.
pub fn targets_for<'a>(kit: &'a KitManifest, machine: &str) -> Vec<&'a KitTarget> {
    let mine: Vec<&KitTarget> = kit
        .targets
        .iter()
        .filter(|t| {
            t.machines
                .as_ref()
                .is_none_or(|ms| ms.iter().any(|m| m == machine))
        })
        .collect();
    let mut out: Vec<&KitTarget> = mine
        .iter()
        .copied()
        .filter(|t| t.mode == KitMode::Store)
        .collect();
    out.extend(mine.into_iter().filter(|t| t.mode != KitMode::Store));
    out
}

/// `sourcePath()`.
pub fn source_path(source: &str, dev: &str) -> Option<String> {
    if source.starts_with('/') {
        return Some(source.to_string());
    }
    let rest = source.strip_prefix("dev:")?;
    let segs = parts(rest);
    if segs.contains(&"..") {
        return None;
    }
    Some(format!("{}/{}", dev.trim_end_matches('/'), segs.join("/")))
}

fn glob_match(pattern: &str, name: &str) -> bool {
    let re_str = format!(
        "^{}$",
        pattern
            .split('*')
            .map(regex::escape)
            .collect::<Vec<_>>()
            .join(".*")
    );
    Regex::new(&re_str).is_ok_and(|r| r.is_match(name))
}

fn excluded(kit: &KitManifest, name: &str) -> bool {
    kit.exclude.iter().any(|p| glob_match(p, name))
}

fn sources_of(kit: &KitManifest) -> Vec<String> {
    kit.only
        .iter()
        .filter(|(_, o)| o.source.as_ref().is_some_and(|s| !s.is_empty()))
        .map(|(n, _)| n.clone())
        .collect()
}

/// `skillNames()`.
pub fn skill_names(kit: &KitManifest, seen: &KitSeen) -> Vec<String> {
    let mut set: HashSet<String> = HashSet::new();
    if let Some(store) = &seen.store {
        for n in &store.tracked {
            if SKILL_NAME.is_match(n) && !excluded(kit, n) {
                set.insert(n.clone());
            }
        }
    }
    for n in sources_of(kit) {
        set.insert(n);
    }
    let mut out: Vec<String> = set.into_iter().collect();
    out.sort_by(|a, b| js_cmp(a, b));
    out
}

fn hits(list: &[String], v: &str) -> bool {
    list.iter().any(|x| x == "*" || x == v)
}

/// `wanted()`.
pub fn wanted(kit: &KitManifest, skill: &str, agent: &str, machine: &str) -> bool {
    let o = kit.only.get(skill);
    let agents = o
        .and_then(|x| x.agents.as_deref())
        .unwrap_or(&kit.default.agents);
    let machines = o
        .and_then(|x| x.machines.as_deref())
        .unwrap_or(&kit.default.machines);
    hits(agents, agent) && hits(machines, machine)
}

fn is_source(kit: &KitManifest, skill: &str) -> bool {
    kit.only
        .get(skill)
        .and_then(|o| o.source.as_deref())
        .is_some_and(|s| !s.is_empty())
}

/// `wantLink()`: the link text a managed entry should carry.
pub fn want_link(
    kit: &KitManifest,
    seen: &KitSeen,
    target: &KitSeenTarget,
    skill: &str,
    dev: &str,
) -> String {
    let store = &seen.targets[0];
    if target.agent == store.agent {
        let src = kit
            .only
            .get(skill)
            .and_then(|o| o.source.as_deref())
            .unwrap_or("");
        return source_path(src, dev).unwrap_or_default();
    }
    format!("{}/{skill}", rel_path(&target.dir, &store.dir))
}

fn present(kit: &KitManifest, seen: &KitSeen, skill: &str) -> bool {
    !is_source(kit, skill) || seen.sources.get(skill) == Some(&true)
}

fn plan_skills(kit: &KitManifest, seen: &KitSeen, dev: &str) -> Vec<KitAction> {
    if seen.away.is_some() {
        return Vec::new();
    }
    let Some(store) = &seen.store else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if store.behind > 0 && store.ahead == 0 {
        out.push(KitAction::Pull);
    }
    let names = skill_names(kit, seen);
    for (i, t) in seen.targets.iter().enumerate() {
        let is_store = i == 0;
        let manage: Vec<&String> = names
            .iter()
            .filter(|n| !is_store || is_source(kit, n))
            .collect();
        let want: Vec<&String> = manage
            .into_iter()
            .filter(|n| wanted(kit, n, &t.agent, &seen.machine) && present(kit, seen, n))
            .collect();
        if !t.exists {
            if t.parent_exists && !want.is_empty() {
                out.push(KitAction::Mkdir {
                    agent: t.agent.clone(),
                });
            } else {
                continue;
            }
        }
        let by_name: HashMap<&str, &KitEntry> =
            t.entries.iter().map(|e| (e.name.as_str(), e)).collect();
        let as_placed = |name: &str| -> bool {
            let Some(e) = by_name.get(name) else {
                return false;
            };
            e.kind == KitEntryKind::Link
                && e.link.as_deref() == t.placed.get(name).map(String::as_str)
        };
        for name in &want {
            let link = want_link(kit, seen, t, name, dev);
            match by_name.get(name.as_str()) {
                None => out.push(KitAction::Link {
                    agent: t.agent.clone(),
                    name: (*name).clone(),
                    link,
                }),
                Some(e)
                    if t.placed.contains_key(name.as_str())
                        && as_placed(name)
                        && e.link.as_deref() != Some(link.as_str()) =>
                {
                    out.push(KitAction::Relink {
                        agent: t.agent.clone(),
                        name: (*name).clone(),
                        link,
                    });
                }
                Some(_) => {}
            }
        }
        for name in t.placed.keys() {
            if want.contains(&name) {
                continue;
            }
            if as_placed(name) {
                out.push(KitAction::Remove {
                    agent: t.agent.clone(),
                    name: name.clone(),
                });
            }
        }
    }
    out
}

/// `adoptedPath()`: where adopt moves a hand-made skill.
pub fn adopted_path(dir: &str, name: &str) -> String {
    let trimmed = dir.trim_end_matches('/');
    let parent = match trimmed.rfind('/') {
        Some(idx) => &trimmed[..idx],
        None => trimmed,
    };
    format!("{parent}/.canopy-kit-adopted/{name}")
}

fn mode_of(kit: &KitManifest, agent: &str) -> Option<KitMode> {
    kit.targets
        .iter()
        .find(|t| t.agent == agent)
        .map(|t| t.mode)
}

fn cell(
    kit: &KitManifest,
    seen: &KitSeen,
    t: &KitSeenTarget,
    is_store: bool,
    skill: &str,
    dev: &str,
    names: &[String],
) -> (KitCellState, String) {
    let e = t.entries.iter().find(|x| x.name == skill);
    if !is_store && !names.iter().any(|n| n == skill) {
        return (
            KitCellState::Local,
            "not in the store; canopy leaves it alone".into(),
        );
    }
    let managed = !is_store || is_source(kit, skill);
    let is_wanted = wanted(kit, skill, &t.agent, &seen.machine);
    if is_store && !managed {
        if seen
            .store
            .as_ref()
            .is_some_and(|st| st.tracked.iter().any(|x| x == skill))
        {
            return if e.is_some() {
                (KitCellState::Ok, String::new())
            } else {
                (KitCellState::Missing, "tracked but not checked out".into())
            };
        }
        return (
            KitCellState::Local,
            "only on this machine, not tracked in dotclaude".into(),
        );
    }
    if !is_wanted {
        return if e.is_some() {
            (
                KitCellState::Local,
                "here, but the manifest does not give it to this agent".into(),
            )
        } else {
            (KitCellState::Off, String::new())
        };
    }
    if !present(kit, seen, skill) {
        let src = kit
            .only
            .get(skill)
            .and_then(|o| o.source.as_deref())
            .unwrap_or("");
        return (KitCellState::NoSource, format!("no {src} here"));
    }
    if !t.exists && !t.parent_exists {
        return (
            KitCellState::Noagent,
            format!("{} has no parent; agent not installed", t.dir),
        );
    }
    let Some(e) = e else {
        return (KitCellState::Missing, String::new());
    };
    if !t.placed.contains_key(skill) {
        if !is_store && mode_of(kit, &t.agent) == Some(KitMode::Link) {
            return (
                KitCellState::Adoptable,
                format!(
                    "a hand-made {}; adopt moves it aside and links the kit's",
                    e.kind.as_str()
                ),
            );
        }
        return (
            KitCellState::Foreign,
            format!("a {} canopy did not place", e.kind.as_str()),
        );
    }
    let link = want_link(kit, seen, t, skill, dev);
    if e.kind != KitEntryKind::Link || e.link.as_deref() != Some(link.as_str()) {
        let why = if e.kind == KitEntryKind::Link {
            format!("points at {}", e.link.as_deref().unwrap_or(""))
        } else {
            format!("now a {}", e.kind.as_str())
        };
        return (KitCellState::Drift, why);
    }
    (KitCellState::Ok, String::new())
}

/// `planKit()`.
pub fn plan_kit(
    kit: &KitManifest,
    seen: &KitSeen,
    dev: &str,
    ctx: Option<&KitMcpCtx>,
) -> Vec<KitAction> {
    let mut skills = plan_skills(kit, seen, dev);
    let Some(ctx) = ctx else {
        return skills;
    };
    if seen.away.is_some() || seen.store.is_none() {
        return skills;
    }
    skills.extend(plan_mcp(kit, seen, ctx).actions);
    skills
}

/// `cellsOf()`.
pub fn cells_of(kit: &KitManifest, views: &[CellView<'_>]) -> Vec<KitCell> {
    let mut out = Vec::new();
    for view in views {
        let seen = view.seen;
        if seen.away.is_some() || seen.store.is_none() {
            for t in targets_for(kit, &seen.machine) {
                out.push(KitCell {
                    machine: seen.machine.clone(),
                    agent: t.agent.clone(),
                    skill: "*".into(),
                    state: KitCellState::Away,
                    why: seen.away.clone().unwrap_or_else(|| "no store".into()),
                    kind: None,
                    restore: None,
                    install: None,
                    sudo: None,
                    container: None,
                });
            }
            out.extend(tool_cells(kit, seen));
            continue;
        }
        let names = skill_names(kit, seen);
        for (i, t) in seen.targets.iter().enumerate() {
            let local: Vec<String> = t
                .entries
                .iter()
                .map(|e| e.name.clone())
                .filter(|n| !names.contains(n) && !excluded(kit, n))
                .collect();
            let adopted = t.adopted_from.as_ref();
            for skill in names.iter().chain(local.iter()) {
                let (state, why) = cell(kit, seen, t, i == 0, skill, view.dev, &names);
                let restore = if adopted.is_some_and(|a| a.contains_key(skill)) {
                    Some(true)
                } else {
                    None
                };
                out.push(KitCell {
                    machine: seen.machine.clone(),
                    agent: t.agent.clone(),
                    skill: skill.clone(),
                    state,
                    why,
                    kind: None,
                    restore,
                    install: None,
                    sudo: None,
                    container: None,
                });
            }
            if let Some(adopted) = adopted {
                let mut orphans: Vec<&String> = adopted
                    .keys()
                    .filter(|n| SKILL_NAME.is_match(n) && !names.contains(n) && !local.contains(n))
                    .collect();
                orphans.sort_by(|a, b| js_cmp(a, b));
                for skill in orphans {
                    out.push(KitCell {
                        machine: seen.machine.clone(),
                        agent: t.agent.clone(),
                        skill: skill.clone(),
                        state: KitCellState::Off,
                        why: "canopy moved a hand-made one aside; put back restores it".into(),
                        kind: None,
                        restore: Some(true),
                        install: None,
                        sudo: None,
                        container: None,
                    });
                }
            }
        }
        out.extend(tool_cells(kit, seen));
        if let Some(ctx) = view.ctx {
            out.extend(mcp_cells(kit, seen, ctx));
        } else if let Some(mcp_error) = view.mcp_error
            && !mcp_error.is_empty()
        {
            for (t, _) in mcp_targets(kit, &seen.machine) {
                for s in kit
                    .mcp
                    .iter()
                    .filter(|x| mcp_wanted(x, &t.agent, &seen.machine))
                {
                    out.push(KitCell {
                        machine: seen.machine.clone(),
                        agent: t.agent.clone(),
                        skill: s.name.clone(),
                        state: KitCellState::Away,
                        why: mcp_error.to_string(),
                        kind: Some(KitCellKind::Mcp),
                        restore: None,
                        install: None,
                        sudo: None,
                        container: None,
                    });
                }
            }
        }
    }
    out
}

/* ---------- MCP servers ---------- */

/// `isMcpAction()`.
pub fn is_mcp_action(a: &KitAction) -> bool {
    matches!(
        a,
        KitAction::McpSet { .. }
            | KitAction::McpRemove { .. }
            | KitAction::McpAdopt { .. }
            | KitAction::McpRestore { .. }
    )
}

/// `mcpTargets()`.
pub fn mcp_targets<'a>(
    kit: &'a KitManifest,
    machine: &str,
) -> Vec<(&'a KitTarget, &'a KitMcpTarget)> {
    targets_for(kit, machine)
        .into_iter()
        .filter_map(|t| t.mcp.as_ref().map(|m| (t, m)))
        .collect()
}

/// `pluginAgentsOn()`.
pub fn plugin_agents_on(kit: &KitManifest, machine: &str) -> Vec<PluginAgent> {
    let ts = targets_for(kit, machine);
    kit.plugins
        .iter()
        .copied()
        .filter(|a| ts.iter().any(|t| t.agent == a.as_str()))
        .collect()
}

/// `mcpWanted()`.
pub fn mcp_wanted(s: &KitMcpServer, agent: &str, machine: &str) -> bool {
    s.agents
        .as_ref()
        .is_none_or(|xs| xs.iter().any(|a| a == agent))
        && s.machines
            .as_ref()
            .is_none_or(|xs| xs.iter().any(|m| m == machine))
}

/// `canopyServer()`.
pub fn canopy_server(machines: &[KitMachine]) -> KitMcpServer {
    KitMcpServer {
        name: "canopy".into(),
        command: Some("canopy".into()),
        args: vec!["mcp".into()],
        url: None,
        env: BTreeMap::new(),
        headers: BTreeMap::new(),
        agents: None,
        machines: Some(
            machines
                .iter()
                .filter(|m| m.backend.is_some())
                .map(|m| m.name.clone())
                .collect(),
        ),
        options: BTreeMap::new(),
    }
}

/// `withCanopyServer()`.
pub fn with_canopy_server(kit: &KitManifest) -> KitManifest {
    if kit.mcp.iter().any(|s| s.name == "canopy") {
        return kit.clone();
    }
    let mut out = kit.clone();
    out.mcp.push(canopy_server(&kit.machines));
    out
}

fn resolved(
    vals: &BTreeMap<String, KitMcpValue>,
    env: &BTreeMap<String, String>,
) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    for (k, v) in vals {
        match v {
            KitMcpValue::Secret { .. } => continue,
            KitMcpValue::Literal { literal } => {
                out.insert(k.clone(), Value::String(literal.clone()));
            }
            KitMcpValue::Env { env: name } => match env.get(name) {
                Some(x) => {
                    out.insert(k.clone(), Value::String(x.clone()));
                }
                None => return Err(name.clone()),
            },
        }
    }
    Ok(out)
}

/// `buildEntry()`.
pub fn build_entry(
    s: &KitMcpServer,
    agent: &str,
    format: KitMcpFormat,
    home: &str,
    env: &BTreeMap<String, String>,
) -> BuildEntryResult {
    let e = match resolved(&s.env, env) {
        Ok(v) => v,
        Err(unset) => {
            return BuildEntryResult::Blocked {
                state: KitCellState::Unresolved,
                why: format!("${{env:{unset}}} is not set for canopy here"),
            };
        }
    };
    let h = match resolved(&s.headers, env) {
        Ok(v) => v,
        Err(unset) => {
            return BuildEntryResult::Blocked {
                state: KitCellState::Unresolved,
                why: format!("${{env:{unset}}} is not set for canopy here"),
            };
        }
    };
    let sec = secrets_of(s);
    let wrapper = expand_home(WRAPPER, home);
    let opts: Vec<(String, Value)> = s
        .options
        .get(agent)
        .map(|o| {
            o.iter()
                .map(|(k, v)| (k.clone(), v.to_value_expanded(home)))
                .collect()
        })
        .unwrap_or_default();
    if let Some(cmd) = &s.command {
        let via_wrapper = !sec.env.is_empty();
        let command = if via_wrapper {
            wrapper
        } else {
            expand_home(cmd, home)
        };
        let args: Vec<Value> = if via_wrapper {
            let mut a = vec![
                Value::String(s.name.clone()),
                Value::String("--".into()),
                Value::String(expand_home(cmd, home)),
            ];
            a.extend(s.args.iter().map(|x| Value::String(expand_home(x, home))));
            a
        } else {
            s.args
                .iter()
                .map(|x| Value::String(expand_home(x, home)))
                .collect()
        };
        let mut entry = Map::new();
        if format == KitMcpFormat::ClaudeJson {
            entry.insert("type".into(), Value::String("stdio".into()));
        }
        entry.insert("command".into(), Value::String(command));
        entry.insert("args".into(), Value::Array(args));
        if !e.is_empty() {
            entry.insert("env".into(), Value::Object(e));
        }
        for (k, v) in opts {
            entry.insert(k, v);
        }
        return BuildEntryResult::Entry(entry);
    }
    let secret_headers = !sec.headers.is_empty();
    let url_val = s
        .url
        .as_ref()
        .map_or(Value::Null, |u| Value::String(u.clone()));
    if format == KitMcpFormat::CodexToml {
        if secret_headers {
            return BuildEntryResult::Blocked {
                state: KitCellState::Unsupported,
                why: "not supported for codex: a url server with secret headers".into(),
            };
        }
        let mut entry = Map::new();
        entry.insert("url".into(), url_val);
        if !h.is_empty() {
            entry.insert("http_headers".into(), Value::Object(h));
        }
        for (k, v) in opts {
            entry.insert(k, v);
        }
        return BuildEntryResult::Entry(entry);
    }
    let mut entry = Map::new();
    entry.insert("type".into(), Value::String("http".into()));
    entry.insert("url".into(), url_val);
    if !h.is_empty() {
        entry.insert("headers".into(), Value::Object(h));
    }
    if secret_headers {
        entry.insert(
            "headersHelper".into(),
            Value::String(format!("{wrapper} --headers {}", s.name)),
        );
    }
    for (k, v) in opts {
        entry.insert(k, v);
    }
    BuildEntryResult::Entry(entry)
}

fn bare(e: &KitMcpEntry) -> KitMcpEntry {
    let mut out = Map::new();
    for (k, v) in e {
        if k == "type" && v.as_str() == Some("stdio") {
            continue;
        }
        if v.as_array().is_some_and(Vec::is_empty) {
            continue;
        }
        if v.as_object().is_some_and(Map::is_empty) {
            continue;
        }
        out.insert(k.clone(), v.clone());
    }
    out
}

/// `sameEntry()`.
pub fn same_entry(a: &KitMcpEntry, b: &KitMcpEntry) -> bool {
    canonical(&Value::Object(bare(a))) == canonical(&Value::Object(bare(b)))
}

/// `allowanceOf()`.
pub fn allowance_of(s: &KitMcpServer, hash: &str, info: &SecretsInfo) -> Allowance {
    let sec = secrets_of(s);
    let names: Vec<&String> = sec.env.values().chain(sec.headers.values()).collect();
    let hashes: Vec<Option<String>> = names
        .iter()
        .map(|n| {
            info.secrets.iter().find(|m| m.name == **n).and_then(|m| {
                m.allow
                    .iter()
                    .filter_map(|a| parse_mcp_allow(a))
                    .find(|p| p.server == s.name)
                    .map(|p| p.hash)
            })
        })
        .collect();
    if hashes.iter().all(|x| x.as_deref() == Some(hash)) {
        Allowance::Allowed
    } else if hashes.iter().any(Option::is_some) {
        Allowance::Stale
    } else {
        Allowance::None
    }
}

const PULLED: &str = "in the store this machine last pulled";
const OR_WAIT: &str =
    "if it was allowed just now, wait for the next pull, and otherwise allow it from the kit view";

enum SinkReady {
    Ok,
    Waiting,
    Why(String),
}

fn sink_ready(info: &SecretsInfo, id: &str, keys: &[String]) -> SinkReady {
    let Some(k) = info.sinks.iter().find(|x| x.id == id) else {
        return SinkReady::Why(if info.role == SecretsRole::Writer {
            format!("no sink {id}; allow it again")
        } else {
            format!("no sink {id} {PULLED}; {OR_WAIT}")
        });
    };
    if let Some(err) = &k.error
        && !err.is_empty()
    {
        return SinkReady::Why(format!("sink {id}: {err}"));
    }
    if keys.iter().any(|key| !k.state.contains_key(key)) {
        return SinkReady::Why(format!(
            "sink {id} is not written here yet; this machine writes it on its next sink pass"
        ));
    }
    let states: Vec<SecretKeyState> = keys
        .iter()
        .map(|key| k.state.get(key).copied().unwrap_or(SecretKeyState::Unknown))
        .collect();
    if states.iter().all(|x| *x == SecretKeyState::Same) {
        return SinkReady::Ok;
    }
    if states.contains(&SecretKeyState::Waiting) {
        return SinkReady::Waiting;
    }
    let words: Vec<&str> = states.iter().map(|s| s.as_str()).collect();
    SinkReady::Why(format!("sink {id} reads {}", words.join(", ")))
}

/// `serverReady()`.
pub fn server_ready(s: &KitMcpServer, machine: &str, ctx: &KitMcpCtx) -> ServerReadyResult {
    if !has_secrets(s) {
        return ServerReadyResult::Ok;
    }
    let Some(secrets) = ctx.secrets.as_ref().filter(|x| x.ok) else {
        return ServerReadyResult::Blocked {
            state: KitCellState::NoSink,
            why: "this backend cannot read the secret store".into(),
        };
    };
    let hash = ctx.hashes.get(&s.name).map(String::as_str).unwrap_or("");
    let a = allowance_of(s, hash, secrets);
    let writer = secrets.role == SecretsRole::Writer;
    if a == Allowance::None {
        return ServerReadyResult::Blocked {
            state: KitCellState::NotAllowed,
            why: if writer {
                "not allowed; allow it from the kit view".into()
            } else {
                format!("not allowed {PULLED}; {OR_WAIT}")
            },
        };
    }
    if a == Allowance::Stale {
        return ServerReadyResult::Blocked {
            state: KitCellState::StaleAllowance,
            why: if writer {
                "allowed for an older definition; allow it again".into()
            } else {
                format!("allowed for an older definition {PULLED}; {OR_WAIT}")
            },
        };
    }
    if !ctx.mcp.ignored {
        return ServerReadyResult::Blocked {
            state: KitCellState::NoSink,
            why: "dotclaude does not ignore mcp-env/ here; pull dotclaude".into(),
        };
    }
    if !ctx.mcp.wrapper {
        return ServerReadyResult::Blocked {
            state: KitCellState::NoSink,
            why: "~/.claude/bin/canopy-mcp-env is missing; pull dotclaude".into(),
        };
    }
    let sec = secrets_of(s);
    let mut waiting = false;
    let pairs = [
        (
            mcp_sink_id(&s.name, machine, false),
            sec.env.keys().cloned().collect::<Vec<_>>(),
        ),
        (
            mcp_sink_id(&s.name, machine, true),
            sec.headers.keys().cloned().collect::<Vec<_>>(),
        ),
    ];
    for (id, keys) in &pairs {
        if keys.is_empty() {
            continue;
        }
        match sink_ready(secrets, id, keys) {
            SinkReady::Why(why) => {
                return ServerReadyResult::Blocked {
                    state: KitCellState::NoSink,
                    why,
                };
            }
            SinkReady::Waiting => waiting = true,
            SinkReady::Ok => {}
        }
    }
    if waiting {
        ServerReadyResult::Waiting
    } else {
        ServerReadyResult::Ok
    }
}

struct McpRow {
    agent: String,
    name: String,
    state: KitCellState,
    why: String,
    want: Option<KitMcpEntry>,
    restore: bool,
    action: Option<KitAction>,
}

fn mcp_rows(kit: &KitManifest, seen: &KitSeen, ctx: &KitMcpCtx) -> Vec<McpRow> {
    let mut out = Vec::new();
    let empty_vec: Vec<String> = Vec::new();
    let empty_adopted: BTreeMap<String, KitMcpEntry> = BTreeMap::new();
    for (t, mcp_target) in mcp_targets(kit, &seen.machine) {
        let file = ctx.mcp.files.iter().find(|x| x.agent == t.agent);
        let placed = ctx.mcp.owned.placed.get(&t.agent).unwrap_or(&empty_vec);
        let adopted = ctx
            .mcp
            .owned
            .adopted_from
            .get(&t.agent)
            .unwrap_or(&empty_adopted);
        let mine: Vec<&KitMcpServer> = kit
            .mcp
            .iter()
            .filter(|s| mcp_wanted(s, &t.agent, &seen.machine))
            .collect();
        let make_row = |name: &str,
                        state: KitCellState,
                        why: String,
                        want: Option<KitMcpEntry>,
                        action: Option<KitAction>|
         -> McpRow {
            McpRow {
                agent: t.agent.clone(),
                name: name.to_string(),
                state,
                why,
                want,
                restore: adopted.contains_key(name),
                action,
            }
        };
        let owned_err = ctx.mcp.owned_error.as_deref().filter(|s| !s.is_empty());
        if file.is_none() || file.is_some_and(|f| f.entries.is_none()) || owned_err.is_some() {
            let why = owned_err
                .map(str::to_string)
                .or_else(|| file.and_then(|f| f.error.clone()))
                .unwrap_or_else(|| format!("{} was not read", mcp_target.file));
            for s in &mine {
                out.push(make_row(
                    &s.name,
                    KitCellState::Drift,
                    why.clone(),
                    None,
                    None,
                ));
            }
            continue;
        }
        if mcp_target.format == KitMcpFormat::ClaudeJson
            && ctx.mcp.claude.as_deref().is_none_or(str::is_empty)
        {
            for s in &mine {
                out.push(make_row(
                    &s.name,
                    KitCellState::Noagent,
                    "no claude binary found here".into(),
                    None,
                    None,
                ));
            }
            continue;
        }
        let entries = file.unwrap().entries.as_ref().unwrap();
        let mut names_set: BTreeSet<String> = BTreeSet::new();
        for s in &kit.mcp {
            names_set.insert(s.name.clone());
        }
        for k in entries.keys() {
            names_set.insert(k.clone());
        }
        for k in placed {
            names_set.insert(k.clone());
        }
        for k in adopted.keys() {
            names_set.insert(k.clone());
        }
        let mut names: Vec<String> = names_set.into_iter().collect();
        names.sort_by(|a, b| js_cmp(a, b));
        for name in names {
            let s = mine.iter().copied().find(|x| x.name == name);
            let have = entries.get(&name);
            let owned = placed.contains(&name);
            let remove = if owned && have.is_some() {
                Some(KitAction::McpRemove {
                    agent: t.agent.clone(),
                    name: name.clone(),
                })
            } else {
                None
            };
            let Some(s) = s else {
                let known = kit.mcp.iter().any(|x| x.name == name);
                if owned && have.is_some() {
                    out.push(make_row(
                        &name,
                        KitCellState::Drift,
                        "kit.json no longer gives it here; apply removes it".into(),
                        None,
                        remove,
                    ));
                } else if have.is_some() {
                    out.push(make_row(
                        &name,
                        KitCellState::Local,
                        if known {
                            "here, but the manifest does not give it to this agent".into()
                        } else {
                            "hand-made; kit.json does not define it".into()
                        },
                        None,
                        None,
                    ));
                } else if adopted.contains_key(&name) {
                    out.push(make_row(
                        &name,
                        KitCellState::Off,
                        "canopy took it out; put back restores the hand-made one".into(),
                        None,
                        None,
                    ));
                } else if known {
                    out.push(make_row(
                        &name,
                        KitCellState::Off,
                        String::new(),
                        None,
                        None,
                    ));
                }
                continue;
            };
            let kept = |why: &str| -> String {
                if owned && have.is_some() {
                    format!("{why}; keeps what it has")
                } else if have.is_some() {
                    format!("{why}; a hand-made entry is there")
                } else {
                    why.to_string()
                }
            };
            let want = match build_entry(s, &t.agent, mcp_target.format, &ctx.home, &ctx.env) {
                BuildEntryResult::Blocked { state, why } => {
                    if state == KitCellState::Unsupported {
                        let msg = if have.is_some() && !owned {
                            format!("{why}; a hand-made entry is there")
                        } else {
                            why
                        };
                        out.push(make_row(&name, state, msg, None, remove));
                    } else {
                        out.push(make_row(&name, state, kept(&why), None, None));
                    }
                    continue;
                }
                BuildEntryResult::Entry(entry) => entry,
            };
            match server_ready(s, &seen.machine, ctx) {
                ServerReadyResult::Blocked { state, why } => {
                    let unwanted =
                        state == KitCellState::NotAllowed || state == KitCellState::StaleAllowance;
                    if unwanted {
                        let msg = if have.is_some() && !owned {
                            format!("{why}; a hand-made entry is there")
                        } else {
                            why
                        };
                        out.push(make_row(&name, state, msg, None, remove));
                    } else {
                        out.push(make_row(&name, state, kept(&why), None, None));
                    }
                    continue;
                }
                ServerReadyResult::Waiting => {
                    if owned && have.is_some() {
                        out.push(make_row(
                            &name,
                            KitCellState::Ok,
                            "waiting for unlock; keeps what it has".into(),
                            None,
                            None,
                        ));
                    } else {
                        out.push(make_row(
                            &name,
                            KitCellState::NoSink,
                            "waiting for unlock".into(),
                            None,
                            None,
                        ));
                    }
                    continue;
                }
                ServerReadyResult::Ok => {}
            }
            let set = KitAction::McpSet {
                agent: t.agent.clone(),
                name: name.clone(),
            };
            match have {
                None => out.push(make_row(
                    &name,
                    KitCellState::Missing,
                    String::new(),
                    Some(want),
                    Some(set),
                )),
                Some(have) if !owned => {
                    let same = same_entry(have, &want);
                    let hand = if same {
                        "a hand-made entry the same as the kit's"
                    } else {
                        "a hand-made entry"
                    };
                    let why = if ctx.mcp.owned_ignored == Some(false) {
                        format!("{hand}; adopt waits: {OWNED_NOT_IGNORED}")
                    } else if same {
                        format!("{hand}; adopt to manage it")
                    } else {
                        format!("{hand}; adopt shows both")
                    };
                    out.push(make_row(
                        &name,
                        KitCellState::Adoptable,
                        why,
                        Some(want),
                        None,
                    ));
                }
                Some(have) if same_entry(have, &want) => {
                    out.push(make_row(
                        &name,
                        KitCellState::Ok,
                        String::new(),
                        Some(want),
                        None,
                    ));
                }
                Some(_) => {
                    out.push(make_row(
                        &name,
                        KitCellState::Drift,
                        "differs from kit.json; apply writes the kit's version".into(),
                        Some(want),
                        Some(set),
                    ));
                }
            }
        }
    }
    out
}

/// `planMcp()`.
pub fn plan_mcp(kit: &KitManifest, seen: &KitSeen, ctx: &KitMcpCtx) -> PlanMcpResult {
    if seen.away.is_some() {
        return PlanMcpResult {
            actions: Vec::new(),
            entries: BTreeMap::new(),
        };
    }
    let rows = mcp_rows(kit, seen, ctx);
    let mut actions = Vec::new();
    let mut entries = BTreeMap::new();
    for r in rows {
        if let Some(a) = r.action {
            actions.push(a);
        }
        if let Some(w) = r.want {
            entries.insert(format!("{}/{}", r.agent, r.name), w);
        }
    }
    PlanMcpResult { actions, entries }
}

/// `mcpCells()`.
pub fn mcp_cells(kit: &KitManifest, seen: &KitSeen, ctx: &KitMcpCtx) -> Vec<KitCell> {
    if seen.away.is_some() {
        return Vec::new();
    }
    mcp_rows(kit, seen, ctx)
        .into_iter()
        .map(|r| KitCell {
            machine: seen.machine.clone(),
            agent: r.agent,
            skill: r.name,
            state: r.state,
            why: r.why,
            kind: Some(KitCellKind::Mcp),
            restore: if r.restore { Some(true) } else { None },
            install: None,
            sudo: None,
            container: None,
        })
        .collect()
}

static SECRETISH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)token|secret|password|passwd|auth|bearer|cookie|key").unwrap()
});
static LONG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z0-9_\-+/=]{24,}").unwrap());
static USERINFO: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)([a-z][a-z0-9+.-]*://)[^\s/?#]*@").unwrap());
static HEADER_ARG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([A-Za-z][A-Za-z0-9_-]*):\s").unwrap());

const DOT: &str = "•••";

fn mask_text(v: &str) -> String {
    let step1 = USERINFO.replace_all(v, format!("${{1}}{DOT}@"));
    LONG.replace_all(&step1, |caps: &regex::Captures<'_>| {
        let m = &caps[0];
        if m.bytes().any(|b| b.is_ascii_digit()) && m.bytes().any(|b| b.is_ascii_alphabetic()) {
            DOT.to_string()
        } else {
            m.to_string()
        }
    })
    .into_owned()
}

fn mask_arg(v: &str) -> String {
    if let Some(i) = v.find('=')
        && i > 0
        && SECRETISH.is_match(&v[..i])
    {
        return format!("{}{DOT}", &v[..=i]);
    }
    if let Some(caps) = HEADER_ARG.captures(v) {
        let h = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        if SECRETISH.is_match(h) {
            return format!("{h}: {DOT}");
        }
    }
    mask_text(v)
}

fn mask_args(xs: &[Value]) -> Vec<Value> {
    xs.iter()
        .enumerate()
        .map(|(i, x)| {
            if let Value::String(s) = x {
                if let Some(Value::String(prev)) = i.checked_sub(1).and_then(|j| xs.get(j))
                    && prev.starts_with('-')
                    && !prev.contains('=')
                    && SECRETISH.is_match(prev)
                {
                    return Value::String(DOT.into());
                }
                return Value::String(mask_arg(s));
            }
            if let Value::Object(o) = x {
                return Value::Object(mask_entry(o));
            }
            x.clone()
        })
        .collect()
}

fn mask_url(u: &str) -> String {
    let Some(i) = u.find('?') else {
        return mask_text(u);
    };
    let q: Vec<String> = u[i + 1..]
        .split('&')
        .map(|p| match p.find('=') {
            Some(eq) => format!("{}={DOT}", &p[..eq]),
            None => p.to_string(),
        })
        .collect();
    format!("{}?{}", mask_text(&u[..i]), q.join("&"))
}

/// `maskEntry()`.
pub fn mask_entry(e: &KitMcpEntry) -> KitMcpEntry {
    let mut out = Map::new();
    for (k, v) in e {
        if matches!(
            k.as_str(),
            "env" | "headers" | "http_headers" | "env_http_headers"
        ) && let Value::Object(o) = v
        {
            let mut masked = Map::new();
            for n in o.keys() {
                masked.insert(n.clone(), Value::String(DOT.into()));
            }
            out.insert(k.clone(), Value::Object(masked));
        } else if k == "url"
            && let Value::String(u) = v
        {
            out.insert(k.clone(), Value::String(mask_url(u)));
        } else if let Value::String(s) = v {
            let masked =
                if SECRETISH.is_match(k) && !k.ends_with("_env_var") && k != "headersHelper" {
                    DOT.to_string()
                } else {
                    mask_text(s)
                };
            out.insert(k.clone(), Value::String(masked));
        } else if let Value::Array(arr) = v {
            out.insert(k.clone(), Value::Array(mask_args(arr)));
        } else if let Value::Object(o) = v {
            out.insert(k.clone(), Value::Object(mask_entry(o)));
        } else {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

/* ---------- tools ---------- */

/// `needsSudo()`.
pub fn needs_sudo(line: &str) -> bool {
    line.split(|c: char| js_ws(c) || matches!(c, ';' | '&' | '|' | '(' | ')' | '`'))
        .any(|w| w == "sudo" || w.ends_with("/sudo"))
}

/// `installLine()`.
pub fn install_line(t: &KitTool, os: &str, like: &[String]) -> Option<String> {
    for k in std::iter::once(os).chain(like.iter().map(String::as_str)) {
        if let Some(tool_os) = KitToolOs::from_str(k)
            && let Some(l) = t.install.get(&tool_os)
            && !l.is_empty()
        {
            return Some(l.clone());
        }
    }
    None
}

/// `toolCells()`.
pub fn tool_cells(kit: &KitManifest, seen: &KitSeen) -> Vec<KitCell> {
    kit.tools
        .iter()
        .map(|t| {
            let make = |state: KitCellState,
                        why: String,
                        install: Option<String>,
                        sudo: Option<bool>,
                        container: Option<bool>|
             -> KitCell {
                KitCell {
                    machine: seen.machine.clone(),
                    agent: String::new(),
                    skill: t.name.clone(),
                    state,
                    why,
                    kind: Some(KitCellKind::Tool),
                    restore: None,
                    install,
                    sudo,
                    container,
                }
            };
            if let Some(away) = &seen.away {
                return make(KitCellState::Away, away.clone(), None, None, None);
            }
            if let Some(err) = &seen.tools_error
                && !err.is_empty()
            {
                return make(KitCellState::Away, err.clone(), None, None, None);
            }
            let Some(r) = seen
                .tools
                .as_ref()
                .and_then(|ts| ts.iter().find(|x| x.name == t.name))
            else {
                return make(
                    KitCellState::Away,
                    "not checked yet; rescan".into(),
                    None,
                    None,
                    None,
                );
            };
            if r.code == Some(0) {
                return make(KitCellState::Ok, String::new(), None, None, None);
            }
            let Some(code) = r.code else {
                return make(
                    KitCellState::CheckFailed,
                    format!("the check ran past {TOOL_TIMEOUT_S} s"),
                    None,
                    None,
                    None,
                );
            };
            if code != 127 {
                let suffix = if r.err.is_empty() {
                    String::new()
                } else {
                    format!(": {}", r.err)
                };
                return make(
                    KitCellState::CheckFailed,
                    format!("the check exited {code}{suffix}"),
                    None,
                    None,
                    None,
                );
            }
            let os = seen.os.as_deref().unwrap_or("");
            let like = seen.os_like.as_deref().unwrap_or(&[]);
            let Some(line) = install_line(t, os, like) else {
                let label = if os.is_empty() { "this os" } else { os };
                return make(
                    KitCellState::NoInstall,
                    format!("missing, and kit.json has no install line for {label}"),
                    None,
                    None,
                    None,
                );
            };
            if seen.container == Some(true) {
                return make(
                    KitCellState::Missing,
                    "missing from canopy's image; an install in the container would be gone at the next recreate".into(),
                    Some(line),
                    None,
                    Some(true),
                );
            }
            let sudo = needs_sudo(&line);
            make(
                KitCellState::Missing,
                if sudo {
                    "missing; its install line needs sudo, so run it in a terminal there".into()
                } else {
                    "missing; install runs its line".into()
                },
                Some(line),
                if sudo { Some(true) } else { None },
                None,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn raw() -> Value {
        json!({
            "version": 1,
            "machines": {
                "mac": { "backend": "mac" },
                "mini": { "backend": "mini" },
                "gpd": { "ssh": "gpd", "via": "mac", "dev": "/home/eric/dev" },
            },
            "targets": [
                { "agent": "claude", "skills": "~/.claude/skills", "mode": "store" },
                { "agent": "codex", "skills": "~/.codex/skills", "mode": "link" },
                { "agent": "hermes", "skills": "~/.hermes/skills", "mode": "link", "machines": ["mini"] },
            ],
            "skills": {
                "default": { "agents": ["*"], "machines": ["*"] },
                "only": {
                    "desk": { "agents": ["claude"] },
                    "craft": { "source": "dev:dev-tools/craft/skill" }
                },
                "exclude": ["*-workspace", "synced"],
            }
        })
    }

    fn kit() -> KitManifest {
        parse_kit(&raw()).expect("parse RAW")
    }

    fn entry(v: Value) -> KitMcpEntry {
        v.as_object().unwrap().clone()
    }

    fn tgt(agent: &str, dir: &str) -> KitSeenTarget {
        KitSeenTarget {
            agent: agent.into(),
            dir: dir.into(),
            exists: true,
            parent_exists: true,
            entries: vec![],
            placed: BTreeMap::new(),
            adopted_from: None,
        }
    }

    fn seen() -> KitSeen {
        let mut claude = tgt("claude", "/Users/e/.claude/skills");
        claude.entries = vec![
            KitEntry {
                name: "ship".into(),
                kind: KitEntryKind::Dir,
                link: None,
            },
            KitEntry {
                name: "desk".into(),
                kind: KitEntryKind::Dir,
                link: None,
            },
            KitEntry {
                name: "book-workspace".into(),
                kind: KitEntryKind::Dir,
                link: None,
            },
        ];
        KitSeen {
            machine: "mac".into(),
            at: 1,
            away: None,
            home: "/Users/e".into(),
            store: Some(KitStoreState {
                tracked: vec!["ship".into(), "desk".into(), "book-workspace".into()],
                branch: Some("main".into()),
                ahead: 0,
                behind: 0,
                dirty: 0,
                fetch_failed: false,
            }),
            targets: vec![claude, tgt("codex", "/Users/e/.codex/skills")],
            sources: BTreeMap::from([("craft".into(), false)]),
            os: None,
            os_like: None,
            container: None,
            tools: None,
            tools_error: None,
        }
    }

    fn mcp_targets_json() -> Value {
        json!([
            { "agent": "claude", "skills": "~/.claude/skills", "mode": "store", "mcp": { "file": "~/.claude.json", "format": "claude-json" } },
            { "agent": "codex", "skills": "~/.codex/skills", "mode": "link", "mcp": { "file": "~/.codex/config.toml", "format": "codex-toml" } },
            { "agent": "hermes", "skills": "~/.hermes/skills", "mode": "link", "machines": ["mini"] },
        ])
    }

    fn mcp_raw() -> Value {
        let mut r = raw();
        r.as_object_mut()
            .unwrap()
            .insert("targets".into(), mcp_targets_json());
        r.as_object_mut().unwrap().insert(
            "mcp".into(),
            json!({
                "github": { "command": "bunx", "args": ["-y", "@modelcontextprotocol/server-github"], "env": { "GITHUB_PERSONAL_ACCESS_TOKEN": "${secret:gh_token}" } },
                "excalidraw": { "command": "npx", "args": ["-y", "excalidraw-render"], "agents": ["claude"], "machines": ["mac"] },
                "executor": { "url": "https://mini.example/mcp", "options": { "claude": { "headersHelper": "~/.config/executor/mcp-headers.sh" }, "codex": { "bearer_token_env_var": "EXECUTOR_API_KEY" } } },
                "hook": { "url": "https://hook.example/mcp", "headers": { "Authorization": "${secret:hook_key}" } },
            }),
        );
        r
    }

    fn mkit() -> KitManifest {
        parse_kit(&mcp_raw()).expect("parse MCP_RAW")
    }

    const WRAP: &str = "/Users/e/.claude/bin/canopy-mcp-env";
    const STAMP_K: &str = "2026-10-14T12:00:00.000Z";

    fn gh_args() -> Value {
        json!([
            "github",
            "--",
            "bunx",
            "-y",
            "@modelcontextprotocol/server-github"
        ])
    }

    fn secrets_info(allow: Vec<String>, state: Option<SecretKeyState>) -> SecretsInfo {
        let meta = |name: &str, allow: Vec<String>| SecretMeta {
            name: name.into(),
            description: String::new(),
            tags: vec![],
            created: STAMP_K.into(),
            rotated: STAMP_K.into(),
            to: vec!["mac".into(), "mini".into()],
            allow,
            used_by: vec![],
        };
        SecretsInfo {
            ok: true,
            error: None,
            backend: "mac".into(),
            role: SecretsRole::Reader,
            head: Some("abc".into()),
            refused: None,
            lock: "open".into(),
            recipient: None,
            secrets: vec![meta("gh_token", allow), meta("hook_key", vec![])],
            sinks: match state {
                None => vec![],
                Some(st) => vec![SecretSinkInfo {
                    id: "mcp-github-mac".into(),
                    machine: "mac".into(),
                    path: "/Users/e/.claude/mcp-env/github.env".into(),
                    format: "dotenv".into(),
                    keys: BTreeMap::from([(
                        "GITHUB_PERSONAL_ACCESS_TOKEN".into(),
                        "gh_token".into(),
                    )]),
                    state: BTreeMap::from([("GITHUB_PERSONAL_ACCESS_TOKEN".into(), st)]),
                    error: None,
                }],
            },
            session: false,
            first_passkey: false,
            gate: String::new(),
            unpushed: 0,
        }
    }

    #[derive(Default)]
    struct CtxOver {
        allow: Option<&'static str>, // "current" | "old" | "none"
        sink: Option<Option<SecretKeyState>>,
        claude: Option<Option<BTreeMap<String, KitMcpEntry>>>,
        codex: Option<Option<BTreeMap<String, KitMcpEntry>>>,
        owned: Option<KitMcpOwned>,
        ignored: Option<bool>,
        wrapper: Option<bool>,
        env: BTreeMap<String, String>,
        owned_error: Option<String>,
        owned_ignored: Option<bool>,
    }

    fn mctx(k: &KitManifest, o: CtxOver) -> KitMcpCtx {
        let mut hashes = BTreeMap::new();
        for s in &k.mcp {
            hashes.insert(s.name.clone(), mcp_hash(&mcp_def_of(s)));
        }
        let allow = match o.allow {
            Some("none") => vec![],
            Some("old") => vec![
                format!("mcp:github#{}", "0".repeat(64)),
                "sink:mcp-github-mac".into(),
            ],
            _ => vec![
                format!(
                    "mcp:github#{}",
                    hashes.get("github").cloned().unwrap_or_default()
                ),
                "sink:mcp-github-mac".into(),
            ],
        };
        let make_file = |agent: &str,
                         path: &str,
                         entries: Option<Option<BTreeMap<String, KitMcpEntry>>>|
         -> KitMcpFileSeen {
            let entries = match entries {
                None => Some(BTreeMap::new()),
                Some(e) => e,
            };
            let error = if entries.is_none() {
                Some("config.toml does not parse".into())
            } else {
                None
            };
            KitMcpFileSeen {
                agent: agent.into(),
                path: path.into(),
                stamp: "1 2".into(),
                exists: true,
                text: String::new(),
                entries,
                error,
            }
        };
        let sink_state = o.sink.unwrap_or(Some(SecretKeyState::Same));
        KitMcpCtx {
            mcp: KitMcpSeen {
                claude: Some("/Users/e/.local/bin/claude".into()),
                ignored: o.ignored.unwrap_or(true),
                wrapper: o.wrapper.unwrap_or(true),
                owned: o.owned.unwrap_or_default(),
                owned_error: o.owned_error,
                owned_ignored: o.owned_ignored,
                files: vec![
                    make_file("claude", "/Users/e/.claude.json", o.claude),
                    make_file("codex", "/Users/e/.codex/config.toml", o.codex),
                ],
            },
            hashes,
            secrets: Some(secrets_info(allow, sink_state)),
            home: "/Users/e".into(),
            env: o.env,
        }
    }

    fn kinds(r: &PlanMcpResult) -> Vec<String> {
        r.actions
            .iter()
            .map(|a| match a {
                KitAction::McpSet { agent, name } => format!("mcp-set {agent}/{name}"),
                KitAction::McpRemove { agent, name } => format!("mcp-remove {agent}/{name}"),
                KitAction::McpAdopt { agent, name } => format!("mcp-adopt {agent}/{name}"),
                KitAction::McpRestore { agent, name } => format!("mcp-restore {agent}/{name}"),
                other => format!("{other:?}"),
            })
            .collect()
    }

    fn mcell<'a>(cells: &'a [KitCell], agent: &str, name: &str) -> Option<&'a KitCell> {
        cells.iter().find(|c| c.agent == agent && c.skill == name)
    }

    #[test]
    fn kit_adds_canopy_for_backend_machines_and_preserves_explicit_override() {
        let k = with_canopy_server(&kit());
        assert_eq!(k.mcp.len(), 1);
        let server = &k.mcp[0];
        assert_eq!(
            server,
            &KitMcpServer {
                name: "canopy".into(),
                command: Some("canopy".into()),
                args: vec!["mcp".into()],
                url: None,
                env: BTreeMap::new(),
                headers: BTreeMap::new(),
                agents: None,
                machines: Some(vec!["mac".into(), "mini".into()]),
                options: BTreeMap::new(),
            }
        );
        assert_eq!(
            build_entry(
                server,
                "claude",
                KitMcpFormat::ClaudeJson,
                "/h",
                &BTreeMap::new()
            ),
            BuildEntryResult::Entry(entry(
                json!({ "type": "stdio", "command": "canopy", "args": ["mcp"] })
            ))
        );
        assert_eq!(
            build_entry(
                server,
                "codex",
                KitMcpFormat::CodexToml,
                "/h",
                &BTreeMap::new()
            ),
            BuildEntryResult::Entry(entry(json!({ "command": "canopy", "args": ["mcp"] })))
        );
        let mut custom = raw();
        custom.as_object_mut().unwrap().insert(
            "mcp".into(),
            json!({ "canopy": { "command": "~/.bun/bin/canopy", "args": ["mcp"], "machines": ["mac"] } }),
        );
        let own = parse_kit(&custom).unwrap();
        let with = with_canopy_server(&own);
        assert_eq!(with.mcp.len(), 1);
        assert_eq!(with.mcp[0].name, "canopy");
        assert_eq!(with.mcp[0].command.as_deref(), Some("~/.bun/bin/canopy"));
        assert_eq!(with.mcp[0].machines, Some(vec!["mac".into()]));
    }

    #[test]
    fn parse_kit_reads_machines_targets_and_rules() {
        let k = kit();
        let names: Vec<&str> = k.machines.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["mac", "mini", "gpd"]);
        assert_eq!(
            k.machines[2],
            KitMachine {
                name: "gpd".into(),
                backend: None,
                ssh: Some("gpd".into()),
                via: Some("mac".into()),
                dev: Some("/home/eric/dev".into()),
                commits: None,
            }
        );
        assert_eq!(k.targets[2].machines, Some(vec!["mini".into()]));
        assert_eq!(
            k.only["craft"].source.as_deref(),
            Some("dev:dev-tools/craft/skill")
        );
    }

    #[test]
    fn parse_kit_refuses_missing_store_second_store_and_repeated_agent() {
        let bad = |targets: Value| {
            let mut r = raw();
            r.as_object_mut().unwrap().insert("targets".into(), targets);
            parse_kit(&r)
        };
        assert_eq!(
            bad(json!([{ "agent": "codex", "skills": "~/x", "mode": "link" }])),
            Err(vec!["targets: exactly one target has mode store".into()])
        );
        let mut dup = raw()["targets"].as_array().unwrap().clone();
        dup.push(json!({ "agent": "codex", "skills": "~/y", "mode": "link" }));
        assert!(bad(Value::Array(dup)).is_err());
    }

    #[test]
    fn parse_kit_refuses_store_target_limited_to_some_machines() {
        let mut r = raw();
        r.as_object_mut().unwrap().insert(
            "targets".into(),
            json!([
                { "agent": "claude", "skills": "~/.claude/skills", "mode": "store", "machines": ["mac"] },
                { "agent": "codex", "skills": "~/.codex/skills", "mode": "link" }
            ]),
        );
        assert_eq!(
            parse_kit(&r),
            Err(vec![
                "targets[0]: the store target is on every machine, so it takes no machines".into()
            ])
        );
    }

    #[test]
    fn parse_kit_refuses_ssh_machine_without_via_or_dev_and_non_object() {
        let mut r = raw();
        r.as_object_mut()
            .unwrap()
            .insert("machines".into(), json!({ "gpd": { "ssh": "gpd" } }));
        assert!(parse_kit(&r).is_err());
        assert_eq!(
            parse_kit(&Value::Null),
            Err(vec!["kit.json is not an object".into()])
        );
        let mut v2 = raw();
        v2.as_object_mut()
            .unwrap()
            .insert("version".into(), json!(2));
        assert_eq!(parse_kit(&v2), Err(vec!["version: only 1 is known".into()]));
    }

    #[test]
    fn parse_kit_plugins_and_commits() {
        let mut r = raw();
        r["machines"]["mac"] = json!({ "backend": "mac", "commits": true });
        r.as_object_mut()
            .unwrap()
            .insert("plugins".into(), json!(["claude", "codex", "claude"]));
        let parsed = parse_kit(&r).unwrap();
        assert_eq!(
            parsed.plugins,
            vec![PluginAgent::Claude, PluginAgent::Codex]
        );
        assert_eq!(
            parsed.machines[0],
            KitMachine {
                name: "mac".into(),
                backend: Some("mac".into()),
                ssh: None,
                via: None,
                dev: None,
                commits: Some(true),
            }
        );
        assert_eq!(
            plugin_agents_on(&parsed, "gpd"),
            vec![PluginAgent::Claude, PluginAgent::Codex]
        );
        assert_eq!(kit().plugins, vec![]);

        let mut bad_p = raw();
        bad_p
            .as_object_mut()
            .unwrap()
            .insert("plugins".into(), json!(["hermes"]));
        assert_eq!(
            parse_kit(&bad_p),
            Err(vec![
                "plugins: hermes has no plugin CLI the kit knows; claude or codex".into()
            ])
        );

        let mut str_p = raw();
        str_p
            .as_object_mut()
            .unwrap()
            .insert("plugins".into(), json!("claude"));
        assert_eq!(
            parse_kit(&str_p),
            Err(vec!["plugins: a list of agents, claude or codex".into()])
        );

        let mut bad_c = raw();
        bad_c.as_object_mut().unwrap().insert(
            "machines".into(),
            json!({ "mac": { "backend": "mac", "commits": "yes" } }),
        );
        assert_eq!(
            parse_kit(&bad_c),
            Err(vec!["machines.mac.commits: true or false".into()])
        );

        let mut only_claude = raw();
        only_claude
            .as_object_mut()
            .unwrap()
            .insert("targets".into(), json!([raw()["targets"][0]]));
        only_claude
            .as_object_mut()
            .unwrap()
            .insert("plugins".into(), json!(["codex"]));
        assert_eq!(
            parse_kit(&only_claude),
            Err(vec![
                "plugins: codex has no target, so no machine to read its plugins on".into()
            ])
        );
    }

    #[test]
    fn paths_expand_home_rel_path_and_source_path() {
        assert_eq!(expand_home("~/.codex/skills", "/h"), "/h/.codex/skills");
        assert_eq!(expand_home("~", "/h"), "/h");
        assert_eq!(expand_home("/opt/x", "/h"), "/opt/x");

        assert_eq!(
            rel_path("/h/.codex/skills", "/h/.claude/skills"),
            "../../.claude/skills"
        );
        assert_eq!(rel_path("/h/.claude/skills", "/h/.claude/skills"), ".");
        assert_eq!(
            rel_path("/opt/stacks/x/skills", "/h/.claude/skills"),
            "../../../../h/.claude/skills"
        );

        assert_eq!(
            source_path("dev:dev-tools/craft/skill", "/home/eric/dev").as_deref(),
            Some("/home/eric/dev/dev-tools/craft/skill")
        );
        assert_eq!(
            source_path("/abs/skill", "/d").as_deref(),
            Some("/abs/skill")
        );
        assert_eq!(source_path("~/x", "/d"), None);
        assert_eq!(source_path("dev:../escape", "/d"), None);
    }

    #[test]
    fn rules_targets_for_skill_names_and_wanted() {
        let k = kit();
        assert_eq!(
            targets_for(&k, "mac")
                .iter()
                .map(|t| t.agent.as_str())
                .collect::<Vec<_>>(),
            ["claude", "codex"]
        );
        assert_eq!(
            targets_for(&k, "mini")
                .iter()
                .map(|t| t.agent.as_str())
                .collect::<Vec<_>>(),
            ["claude", "codex", "hermes"]
        );
        assert_eq!(skill_names(&k, &seen()), ["craft", "desk", "ship"]);
        assert!(!wanted(&k, "desk", "codex", "mac"));
        assert!(wanted(&k, "desk", "claude", "mac"));
        assert!(wanted(&k, "ship", "codex", "gpd"));
    }

    #[test]
    fn plan_kit_skills() {
        let k = kit();
        assert_eq!(
            plan_kit(&k, &seen(), "/Users/e/dev", None),
            vec![KitAction::Link {
                agent: "codex".into(),
                name: "ship".into(),
                link: "../../.claude/skills/ship".into(),
            }]
        );

        // leaves a foreign entry alone
        let mut s = seen();
        s.targets[1].entries = vec![KitEntry {
            name: "ship".into(),
            kind: KitEntryKind::Dir,
            link: None,
        }];
        assert_eq!(plan_kit(&k, &s, "/d", None), vec![]);

        // relinks placed link still as placed whose wanted text moved, never a dir
        let mut s = seen();
        s.targets[1].placed = BTreeMap::from([
            ("ship".into(), "../old/skills/ship".into()),
            ("gone".into(), "../../.claude/skills/gone".into()),
        ]);
        s.targets[1].entries = vec![
            KitEntry {
                name: "ship".into(),
                kind: KitEntryKind::Link,
                link: Some("../old/skills/ship".into()),
            },
            KitEntry {
                name: "gone".into(),
                kind: KitEntryKind::Dir,
                link: None,
            },
        ];
        assert_eq!(
            plan_kit(&k, &s, "/d", None),
            vec![KitAction::Relink {
                agent: "codex".into(),
                name: "ship".into(),
                link: "../../.claude/skills/ship".into(),
            }]
        );

        // placed link pointed elsewhere by hand is drift
        let mut s = seen();
        s.targets[1].placed = BTreeMap::from([
            ("ship".into(), "../../.claude/skills/ship".into()),
            ("desk".into(), "../../.claude/skills/desk".into()),
        ]);
        s.targets[1].entries = vec![
            KitEntry {
                name: "desk".into(),
                kind: KitEntryKind::Link,
                link: Some("/mine/desk".into()),
            },
            KitEntry {
                name: "ship".into(),
                kind: KitEntryKind::Link,
                link: Some("/elsewhere".into()),
            },
        ];
        assert_eq!(plan_kit(&k, &s, "/d", None), vec![]);
        let cells = cells_of(
            &k,
            &[CellView {
                seen: &s,
                dev: "/d",
                ctx: None,
                mcp_error: None,
            }],
        );
        assert_eq!(
            cells
                .iter()
                .find(|c| c.agent == "codex" && c.skill == "ship")
                .map(|c| c.state),
            Some(KitCellState::Drift)
        );

        // removes placed link no longer wanted
        let mut s = seen();
        s.targets[1].placed = BTreeMap::from([
            ("desk".into(), "../../.claude/skills/desk".into()),
            ("ship".into(), "../../.claude/skills/ship".into()),
        ]);
        s.targets[1].entries = vec![
            KitEntry {
                name: "desk".into(),
                kind: KitEntryKind::Link,
                link: Some("../../.claude/skills/desk".into()),
            },
            KitEntry {
                name: "ship".into(),
                kind: KitEntryKind::Link,
                link: Some("../../.claude/skills/ship".into()),
            },
        ];
        assert_eq!(
            plan_kit(&k, &s, "/d", None),
            vec![KitAction::Remove {
                agent: "codex".into(),
                name: "desk".into(),
            }]
        );

        // mkdir only when parentExists
        let mut s = seen();
        s.targets[1].exists = false;
        assert_eq!(
            plan_kit(&k, &s, "/d", None)[0],
            KitAction::Mkdir {
                agent: "codex".into()
            }
        );
        s.targets[1].parent_exists = false;
        assert_eq!(plan_kit(&k, &s, "/d", None), vec![]);

        // links present source into store absolutely
        let mut s = seen();
        s.sources.insert("craft".into(), true);
        assert!(
            plan_kit(&k, &s, "/Users/e/dev", None).contains(&KitAction::Link {
                agent: "claude".into(),
                name: "craft".into(),
                link: "/Users/e/dev/dev-tools/craft/skill".into(),
            })
        );

        // pull when behind and not ahead; nothing for away machine
        let mut s = seen();
        s.store.as_mut().unwrap().behind = 5;
        assert_eq!(plan_kit(&k, &s, "/d", None)[0], KitAction::Pull);
        s.store.as_mut().unwrap().ahead = 1;
        assert!(!plan_kit(&k, &s, "/d", None).contains(&KitAction::Pull));
        let mut away = seen();
        away.away = Some("ssh: needs a browser check".into());
        away.targets.clear();
        away.store = None;
        assert_eq!(plan_kit(&k, &away, "/d", None), vec![]);
    }

    #[test]
    fn cells_of_skill_states_and_adopt_and_away() {
        let k = kit();
        let mut s = seen();
        s.targets[1].entries = vec![KitEntry {
            name: "desk".into(),
            kind: KitEntryKind::Dir,
            link: None,
        }];
        s.targets[0].entries.push(KitEntry {
            name: "omarchy".into(),
            kind: KitEntryKind::Link,
            link: Some("/usr/share/omarchy/x".into()),
        });
        let cells = cells_of(
            &k,
            &[CellView {
                seen: &s,
                dev: "/d",
                ctx: None,
                mcp_error: None,
            }],
        );
        let at = |agent: &str, skill: &str| {
            cells
                .iter()
                .find(|c| c.agent == agent && c.skill == skill)
                .map(|c| c.state)
        };
        assert_eq!(at("claude", "ship"), Some(KitCellState::Ok));
        assert_eq!(at("codex", "ship"), Some(KitCellState::Missing));
        assert_eq!(at("codex", "desk"), Some(KitCellState::Local));
        assert_eq!(at("claude", "omarchy"), Some(KitCellState::Local));
        assert_eq!(at("claude", "craft"), Some(KitCellState::NoSource));

        // local entries not in store
        let mut s = seen();
        s.targets[1].entries = vec![
            KitEntry {
                name: "diagnose-crash".into(),
                kind: KitEntryKind::Link,
                link: Some("/usr/share/omarchy/x".into()),
            },
            KitEntry {
                name: "qnap-nas-control".into(),
                kind: KitEntryKind::Dir,
                link: None,
            },
        ];
        let cells = cells_of(
            &k,
            &[CellView {
                seen: &s,
                dev: "/d",
                ctx: None,
                mcp_error: None,
            }],
        );
        let dc = cells
            .iter()
            .find(|c| c.agent == "codex" && c.skill == "diagnose-crash")
            .unwrap();
        assert_eq!(dc.state, KitCellState::Local);
        assert_eq!(dc.why, "not in the store; canopy leaves it alone");
        assert_eq!(
            cells
                .iter()
                .find(|c| c.agent == "codex" && c.skill == "qnap-nas-control")
                .map(|c| c.state),
            Some(KitCellState::Local)
        );

        // adoptable vs foreign
        let mut s = seen();
        s.targets[1].entries = vec![KitEntry {
            name: "ship".into(),
            kind: KitEntryKind::Dir,
            link: None,
        }];
        s.targets[0].entries.push(KitEntry {
            name: "craft".into(),
            kind: KitEntryKind::Dir,
            link: None,
        });
        s.sources.insert("craft".into(), true);
        let cells = cells_of(
            &k,
            &[CellView {
                seen: &s,
                dev: "/d",
                ctx: None,
                mcp_error: None,
            }],
        );
        let codex_ship = cells
            .iter()
            .find(|c| c.agent == "codex" && c.skill == "ship")
            .unwrap();
        assert_eq!(codex_ship.state, KitCellState::Adoptable);
        assert_eq!(
            codex_ship.why,
            "a hand-made dir; adopt moves it aside and links the kit's"
        );
        let claude_craft = cells
            .iter()
            .find(|c| c.agent == "claude" && c.skill == "craft")
            .unwrap();
        assert_eq!(claude_craft.state, KitCellState::Foreign);
        assert_eq!(claude_craft.why, "a dir canopy did not place");

        // copy target stays foreign
        let mut r = raw();
        let mut ts = r["targets"].as_array().unwrap()[..2].to_vec();
        ts.push(json!({ "agent": "openclaw", "skills": "~/.openclaw/skills", "mode": "copy" }));
        r.as_object_mut()
            .unwrap()
            .insert("targets".into(), Value::Array(ts));
        let kcopy = parse_kit(&r).unwrap();
        let mut s = seen();
        let mut oc = tgt("openclaw", "/Users/e/.openclaw/skills");
        oc.entries = vec![KitEntry {
            name: "ship".into(),
            kind: KitEntryKind::Dir,
            link: None,
        }];
        s.targets.push(oc);
        let cells = cells_of(
            &kcopy,
            &[CellView {
                seen: &s,
                dev: "/d",
                ctx: None,
                mcp_error: None,
            }],
        );
        assert_eq!(
            cells
                .iter()
                .find(|c| c.agent == "openclaw" && c.skill == "ship")
                .map(|c| c.state),
            Some(KitCellState::Foreign)
        );

        // adopted skill offers put back and keeps row after leaving store
        let mut s = seen();
        s.targets[1] = KitSeenTarget {
            agent: "codex".into(),
            dir: "/Users/e/.codex/skills".into(),
            exists: true,
            parent_exists: true,
            entries: vec![KitEntry {
                name: "ship".into(),
                kind: KitEntryKind::Link,
                link: Some("../../.claude/skills/ship".into()),
            }],
            placed: BTreeMap::from([("ship".into(), "../../.claude/skills/ship".into())]),
            adopted_from: Some(BTreeMap::from([
                (
                    "ship".into(),
                    "/Users/e/.codex/.canopy-kit-adopted/ship".into(),
                ),
                (
                    "gone".into(),
                    "/Users/e/.codex/.canopy-kit-adopted/gone".into(),
                ),
            ])),
        };
        let cells = cells_of(
            &k,
            &[CellView {
                seen: &s,
                dev: "/d",
                ctx: None,
                mcp_error: None,
            }],
        );
        let c_ship = cells
            .iter()
            .find(|c| c.agent == "codex" && c.skill == "ship")
            .unwrap();
        assert_eq!(c_ship.state, KitCellState::Ok);
        assert_eq!(c_ship.restore, Some(true));
        let c_gone = cells
            .iter()
            .find(|c| c.agent == "codex" && c.skill == "gone")
            .unwrap();
        assert_eq!(c_gone.state, KitCellState::Off);
        assert_eq!(c_gone.restore, Some(true));
        assert_eq!(
            cells
                .iter()
                .find(|c| c.agent == "codex" && c.skill == "desk")
                .and_then(|c| c.restore),
            None
        );

        // away machine is one away cell per agent
        let mut away = seen();
        away.machine = "gpd".into();
        away.away = Some("ssh exited 255".into());
        away.targets.clear();
        away.store = None;
        let cells = cells_of(
            &k,
            &[CellView {
                seen: &away,
                dev: "/d",
                ctx: None,
                mcp_error: None,
            }],
        );
        assert!(
            cells
                .iter()
                .all(|c| c.state == KitCellState::Away && c.skill == "*")
        );
        assert_eq!(
            cells.iter().map(|c| c.agent.as_str()).collect::<Vec<_>>(),
            ["claude", "codex"]
        );
    }

    #[test]
    fn mcp_hash_canonical_sorts_and_changes_per_field() {
        let def = KitMcpDef {
            command: Some("bunx".into()),
            args: vec!["-y".into(), "@modelcontextprotocol/server-github".into()],
            url: None,
            env: vec!["GITHUB_PERSONAL_ACCESS_TOKEN".into()],
            headers: vec![],
        };
        let text = r#"{"args":["-y","@modelcontextprotocol/server-github"],"command":"bunx","env":["GITHUB_PERSONAL_ACCESS_TOKEN"],"headers":[],"url":null}"#;
        let digest = Sha256::digest(text.as_bytes());
        let want: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(mcp_hash(&def), want);

        let a = KitMcpDef {
            env: vec!["B_TOKEN".into(), "A_TOKEN".into()],
            headers: vec!["X-B".into(), "Authorization".into()],
            ..def.clone()
        };
        let b = KitMcpDef {
            env: vec!["A_TOKEN".into(), "B_TOKEN".into()],
            headers: vec!["Authorization".into(), "X-B".into()],
            ..def.clone()
        };
        assert_eq!(mcp_hash(&a), mcp_hash(&b));
        assert_eq!(a.env, vec!["B_TOKEN", "A_TOKEN"]);

        let base = mcp_hash(&def);
        for d in [
            KitMcpDef {
                command: Some("npx".into()),
                ..def.clone()
            },
            KitMcpDef {
                args: vec!["-y".into()],
                ..def.clone()
            },
            KitMcpDef {
                command: None,
                args: vec![],
                url: Some("https://example.invalid/mcp".into()),
                ..def.clone()
            },
            KitMcpDef {
                env: vec!["GITHUB_TOKEN".into()],
                ..def.clone()
            },
            KitMcpDef {
                headers: vec!["Authorization".into()],
                ..def.clone()
            },
        ] {
            assert_ne!(mcp_hash(&d), base);
        }
    }

    #[test]
    fn mcp_block_values_parsing_and_refusals() {
        assert_eq!(
            parse_mcp_value(&json!("info")),
            Ok(KitMcpValue::Literal {
                literal: "info".into()
            })
        );
        assert_eq!(
            parse_mcp_value(&json!("${env:PATH}")),
            Ok(KitMcpValue::Env { env: "PATH".into() })
        );
        assert_eq!(
            parse_mcp_value(&json!("${secret:gh_token}")),
            Ok(KitMcpValue::Secret {
                secret: "gh_token".into()
            })
        );
        assert!(
            parse_mcp_value(&json!("Bearer ${secret:gh_token}"))
                .unwrap_err()
                .contains("not one whole")
        );
        assert!(
            parse_mcp_value(&json!("${secret:../x}"))
                .unwrap_err()
                .contains("not a secret name")
        );
        assert_eq!(parse_mcp_value(&json!(5)), Err("is not a string".into()));

        let parse_with = |mcp: Option<Value>, extra_machines: Option<Value>| {
            let mut r = raw();
            r.as_object_mut()
                .unwrap()
                .insert("targets".into(), mcp_targets_json());
            if let Some(m) = mcp {
                r.as_object_mut().unwrap().insert("mcp".into(), m);
            }
            if let Some(ms) = extra_machines {
                r.as_object_mut().unwrap().insert("machines".into(), ms);
            }
            parse_kit(&r)
        };
        let errs = |mcp: Value, ms: Option<Value>| -> String {
            match parse_with(Some(mcp), ms) {
                Ok(_) => String::new(),
                Err(es) => es.join("; "),
            }
        };

        let k = parse_with(
            Some(json!({
                "github": { "command": "bunx", "args": ["-y", "@modelcontextprotocol/server-github"], "env": { "GITHUB_PERSONAL_ACCESS_TOKEN": "${secret:gh_token}", "LOG": "info", "PATH_X": "${env:PATH}" } },
                "executor": { "url": "https://mini.example/mcp", "options": { "claude": { "headersHelper": "~/.config/executor/mcp-headers.sh" }, "codex": { "bearer_token_env_var": "EXECUTOR_API_KEY" } } },
                "excalidraw": { "command": "npx", "args": ["-y", "excalidraw-render"], "agents": ["claude"], "machines": ["mac"] },
            })),
            None,
        )
        .unwrap();
        assert_eq!(
            k.targets.iter().find(|t| t.agent == "claude").unwrap().mcp,
            Some(KitMcpTarget {
                file: "~/.claude.json".into(),
                format: KitMcpFormat::ClaudeJson
            })
        );
        assert_eq!(
            k.targets.iter().find(|t| t.agent == "hermes").unwrap().mcp,
            None
        );
        let gh = k.mcp.iter().find(|s| s.name == "github").unwrap();
        assert!(has_secrets(gh));
        assert_eq!(
            secrets_of(gh),
            KitMcpSecrets {
                env: BTreeMap::from([("GITHUB_PERSONAL_ACCESS_TOKEN".into(), "gh_token".into())]),
                headers: BTreeMap::new(),
            }
        );
        assert_eq!(
            mcp_def_of(gh),
            KitMcpDef {
                command: Some("bunx".into()),
                args: vec!["-y".into(), "@modelcontextprotocol/server-github".into()],
                url: None,
                env: vec![
                    "GITHUB_PERSONAL_ACCESS_TOKEN".into(),
                    "LOG".into(),
                    "PATH_X".into()
                ],
                headers: vec![],
            }
        );
        assert_eq!(parse_with(None, None).unwrap().mcp, vec![]);

        assert!(
            errs(json!({ "x": { "command": "a", "url": "https://b" } }), None)
                .contains("needs command or url")
        );
        assert!(
            errs(
                json!({ "x": { "url": "https://b", "env": { "A": "1" } } }),
                None
            )
            .contains("env is for a command")
        );
        assert!(
            errs(
                json!({ "x": { "command": "a", "headers": { "A": "1" } } }),
                None
            )
            .contains("headers are for a url")
        );
        assert!(errs(json!({ "x": { "url": "ftp://b" } }), None).contains("http or https"));
        assert!(
            errs(
                json!({ "x": { "command": "a", "env": { "A": "pre${secret:gh_token}" } } }),
                None
            )
            .contains("not one whole")
        );
        assert!(
            errs(
                json!({ "x.y": { "command": "a", "env": { "A": "${secret:gh_token}" } } }),
                None
            )
            .contains("a server with secrets")
        );
        assert!(errs(json!({ "x": { "command": "a", "env": { "A": "${secret:gh_token}" }, "options": { "claude": { "timeout": 5 } } } }), None).contains("options are for servers without secrets"));
        assert!(
            errs(
                json!({ "x": { "command": "a", "options": { "claude": { "command": "b" } } } }),
                None
            )
            .contains("reserved")
        );
        assert!(
            errs(
                json!({ "x": { "command": "a", "options": { "claude": { "deep": { "a": 1 } } } } }),
                None
            )
            .contains("a string, a number or a boolean")
        );

        let mut long_ms = raw()["machines"].as_object().unwrap().clone();
        long_ms.insert(
            "a-very-long-machine-name-xx".into(),
            json!({ "backend": "far" }),
        );
        let mut long_mcp = Map::new();
        long_mcp.insert(
            "a".repeat(32),
            json!({ "command": "a", "env": { "A": "${secret:gh_token}" } }),
        );
        assert!(errs(Value::Object(long_mcp), Some(Value::Object(long_ms))).contains("too long"));

        for bad in [json!([]), json!(null), json!("github"), json!(5)] {
            assert_eq!(
                errs(bad, None),
                "mcp: an object of server name to definition"
            );
        }
        assert_eq!(
            errs(
                json!({ "x": { "command": "a", "agents": ["claud"] } }),
                None
            ),
            "mcp.x: agents names claud, which no target with an mcp file declares"
        );
        assert_eq!(
            errs(
                json!({ "x": { "command": "a", "agents": ["hermes"] } }),
                None
            ),
            "mcp.x: agents names hermes, which no target with an mcp file declares"
        );
        assert_eq!(
            errs(
                json!({ "x": { "command": "a", "machines": ["mac", "macbook"] } }),
                None
            ),
            "mcp.x: machines names macbook, which machines does not declare"
        );
        assert_eq!(
            errs(
                json!({ "x": { "command": "a", "agents": ["codex"], "machines": ["mini"] } }),
                None
            ),
            ""
        );

        let one = |mcp: Value| -> String {
            let mut r = raw();
            r.as_object_mut().unwrap().insert(
                "targets".into(),
                json!([{ "agent": "claude", "skills": "~/.claude/skills", "mode": "store", "mcp": mcp }]),
            );
            match parse_kit(&r) {
                Ok(_) => String::new(),
                Err(es) => es.join("; "),
            }
        };
        assert!(
            one(json!({ "file": "~/.codex/config.toml", "format": "codex-toml" }))
                .contains("claude-json for claude")
        );
        assert!(
            one(json!({ "file": "~/other.json", "format": "claude-json" }))
                .contains("~/.claude.json")
        );
    }

    #[test]
    fn mcp_entries_build_same_and_mask() {
        let k = mkit();
        let s = |n: &str| k.mcp.iter().find(|x| x.name == n).unwrap();
        let empty = BTreeMap::new();
        assert_eq!(
            build_entry(
                s("github"),
                "claude",
                KitMcpFormat::ClaudeJson,
                "/Users/e",
                &empty
            ),
            BuildEntryResult::Entry(entry(
                json!({ "type": "stdio", "command": WRAP, "args": gh_args() })
            ))
        );
        assert_eq!(
            build_entry(
                s("github"),
                "codex",
                KitMcpFormat::CodexToml,
                "/Users/e",
                &empty
            ),
            BuildEntryResult::Entry(entry(json!({ "command": WRAP, "args": gh_args() })))
        );
        assert_eq!(
            build_entry(
                s("executor"),
                "claude",
                KitMcpFormat::ClaudeJson,
                "/Users/e",
                &empty
            ),
            BuildEntryResult::Entry(entry(
                json!({ "type": "http", "url": "https://mini.example/mcp", "headersHelper": "/Users/e/.config/executor/mcp-headers.sh" })
            ))
        );
        assert_eq!(
            build_entry(
                s("executor"),
                "codex",
                KitMcpFormat::CodexToml,
                "/Users/e",
                &empty
            ),
            BuildEntryResult::Entry(entry(
                json!({ "url": "https://mini.example/mcp", "bearer_token_env_var": "EXECUTOR_API_KEY" })
            ))
        );
        assert_eq!(
            build_entry(
                s("hook"),
                "claude",
                KitMcpFormat::ClaudeJson,
                "/Users/e",
                &empty
            ),
            BuildEntryResult::Entry(entry(
                json!({ "type": "http", "url": "https://hook.example/mcp", "headersHelper": format!("{WRAP} --headers hook") })
            ))
        );
        assert_eq!(
            build_entry(
                s("hook"),
                "codex",
                KitMcpFormat::CodexToml,
                "/Users/e",
                &empty
            ),
            BuildEntryResult::Blocked {
                state: KitCellState::Unsupported,
                why: "not supported for codex: a url server with secret headers".into(),
            }
        );

        let mut r_env = mcp_raw();
        r_env.as_object_mut().unwrap().insert(
            "mcp".into(),
            json!({ "x": { "command": "a", "env": { "T": "${env:NOT_SET_HERE}" } } }),
        );
        let k_env = parse_kit(&r_env).unwrap();
        assert_eq!(
            build_entry(
                &k_env.mcp[0],
                "claude",
                KitMcpFormat::ClaudeJson,
                "/Users/e",
                &empty
            ),
            BuildEntryResult::Blocked {
                state: KitCellState::Unresolved,
                why: "${env:NOT_SET_HERE} is not set for canopy here".into(),
            }
        );
        assert_eq!(
            build_entry(
                &k_env.mcp[0],
                "claude",
                KitMcpFormat::ClaudeJson,
                "/Users/e",
                &BTreeMap::from([("NOT_SET_HERE".into(), "v".into())])
            ),
            BuildEntryResult::Entry(entry(
                json!({ "type": "stdio", "command": "a", "args": [], "env": { "T": "v" } })
            ))
        );

        // env key named `unset`
        let mut r_unset = mcp_raw();
        r_unset.as_object_mut().unwrap().insert(
            "mcp".into(),
            json!({ "x": { "command": "a", "env": { "unset": "${env:SET_HERE}" } } }),
        );
        let k_unset = parse_kit(&r_unset).unwrap();
        let built = build_entry(
            &k_unset.mcp[0],
            "claude",
            KitMcpFormat::ClaudeJson,
            "/Users/e",
            &BTreeMap::from([("SET_HERE".into(), "value-0123".into())]),
        );
        assert_eq!(
            built,
            BuildEntryResult::Entry(entry(
                json!({ "type": "stdio", "command": "a", "args": [], "env": { "unset": "value-0123" } })
            ))
        );

        assert!(same_entry(
            &entry(json!({ "type": "stdio", "command": "a", "args": [], "env": {} })),
            &entry(json!({ "command": "a" }))
        ));
        assert!(!same_entry(
            &entry(json!({ "command": "a", "args": ["x"] })),
            &entry(json!({ "command": "a" }))
        ));

        let tok = "ghp_0123456789abcdefABCDEF0123456789";
        let m = mask_entry(&entry(json!({
            "command": "bunx",
            "args": [format!("--token={tok}"), "-y"],
            "env": { "GITHUB_PERSONAL_ACCESS_TOKEN": tok },
            "url": format!("https://x.example/mcp?key={tok}&mode=b"),
            "headers": { "Authorization": format!("Bearer {tok}") },
            "bearer_token_env_var": "EXECUTOR_API_KEY",
        })));
        assert!(!serde_json::to_string(&m).unwrap().contains(tok));
        assert_eq!(
            Value::Object(m),
            json!({
                "command": "bunx",
                "args": ["--token=•••", "-y"],
                "env": { "GITHUB_PERSONAL_ACCESS_TOKEN": "•••" },
                "url": "https://x.example/mcp?key=•••&mode=•••",
                "headers": { "Authorization": "•••" },
                "bearer_token_env_var": "EXECUTOR_API_KEY",
            })
        );
    }

    #[test]
    fn mcp_planning_all_cases() {
        let k = mkit();
        let c = mctx(&k, CtxOver::default());
        let r = plan_mcp(&k, &seen(), &c);
        let mut ks = kinds(&r);
        ks.sort();
        assert_eq!(
            ks,
            [
                "mcp-set claude/excalidraw",
                "mcp-set claude/executor",
                "mcp-set claude/github",
                "mcp-set codex/executor",
                "mcp-set codex/github",
            ]
        );
        assert_eq!(
            r.entries["claude/github"],
            entry(json!({ "type": "stdio", "command": WRAP, "args": gh_args() }))
        );
        let cells = mcp_cells(&k, &seen(), &c);
        assert_eq!(
            mcell(&cells, "claude", "hook").unwrap().state,
            KitCellState::NotAllowed
        );
        assert_eq!(
            mcell(&cells, "claude", "hook").unwrap().kind,
            Some(KitCellKind::Mcp)
        );
        assert_eq!(
            mcell(&cells, "codex", "hook").unwrap().state,
            KitCellState::Unsupported
        );
        assert_eq!(
            mcell(&cells, "codex", "excalidraw").unwrap().state,
            KitCellState::Off
        );

        // ownedError plans no MCP write
        let why = "~/.claude/.canopy-kit-mcp.json cannot be read or does not parse; fix or remove it by hand";
        let c = mctx(
            &k,
            CtxOver {
                owned_error: Some(why.into()),
                claude: Some(Some(BTreeMap::from([(
                    "github".into(),
                    entry(json!({ "type": "stdio", "command": WRAP, "args": gh_args() })),
                )]))),
                ..Default::default()
            },
        );
        assert_eq!(plan_mcp(&k, &seen(), &c).actions, vec![]);
        let cells = mcp_cells(&k, &seen(), &c);
        for (a, n) in [
            ("claude", "github"),
            ("claude", "excalidraw"),
            ("codex", "executor"),
        ] {
            let cell = mcell(&cells, a, n).unwrap();
            assert_eq!(cell.state, KitCellState::Drift);
            assert_eq!(cell.why, why);
        }

        // failed MCP scan paints every wanted server away
        let s_cur = seen();
        let cells: Vec<KitCell> = cells_of(
            &k,
            &[CellView {
                seen: &s_cur,
                dev: "/d",
                ctx: None,
                mcp_error: Some("the MCP scan failed: x"),
            }],
        )
        .into_iter()
        .filter(|c| c.kind == Some(KitCellKind::Mcp))
        .collect();
        let mut summary: Vec<String> = cells
            .iter()
            .map(|c| format!("{}/{} {:?}", c.agent, c.skill, c.state))
            .collect();
        summary.sort();
        assert_eq!(
            summary,
            [
                "claude/excalidraw Away",
                "claude/executor Away",
                "claude/github Away",
                "claude/hook Away",
                "codex/executor Away",
                "codex/github Away",
                "codex/hook Away",
            ]
        );
        assert!(cells.iter().all(|c| c.why == "the MCP scan failed: x"));

        // adoptable waits when ownedIgnored is false
        let hand = BTreeMap::from([(
            "github".into(),
            entry(json!({ "type": "stdio", "command": "bash", "args": ["-c", "x"] })),
        )]);
        let c1 = mctx(
            &k,
            CtxOver {
                claude: Some(Some(hand.clone())),
                ..Default::default()
            },
        );
        assert_eq!(
            mcell(&mcp_cells(&k, &seen(), &c1), "claude", "github")
                .unwrap()
                .why,
            "a hand-made entry; adopt shows both"
        );
        let c2 = mctx(
            &k,
            CtxOver {
                claude: Some(Some(hand)),
                owned_ignored: Some(false),
                ..Default::default()
            },
        );
        let c2_cells = mcp_cells(&k, &seen(), &c2);
        let cell = mcell(&c2_cells, "claude", "github").unwrap();
        assert_eq!(cell.state, KitCellState::Adoptable);
        assert_eq!(
            cell.why,
            "a hand-made entry; adopt waits: dotclaude does not ignore .canopy-kit-mcp.json here; pull dotclaude"
        );

        // not allowed or stale allowance
        let c_none = mctx(
            &k,
            CtxOver {
                allow: Some("none"),
                ..Default::default()
            },
        );
        assert!(!kinds(&plan_mcp(&k, &seen(), &c_none)).contains(&"mcp-set claude/github".into()));
        let written = BTreeMap::from([(
            "github".into(),
            entry(json!({ "type": "stdio", "command": WRAP, "args": gh_args() })),
        )]);
        let stale = mctx(
            &k,
            CtxOver {
                allow: Some("old"),
                claude: Some(Some(written.clone())),
                owned: Some(KitMcpOwned {
                    placed: BTreeMap::from([("claude".into(), vec!["github".into()])]),
                    adopted_from: BTreeMap::new(),
                }),
                ..Default::default()
            },
        );
        assert!(kinds(&plan_mcp(&k, &seen(), &stale)).contains(&"mcp-remove claude/github".into()));
        let stale_cells = mcp_cells(&k, &seen(), &stale);
        let stale_cell = mcell(&stale_cells, "claude", "github").unwrap();
        assert_eq!(stale_cell.state, KitCellState::StaleAllowance);
        assert_eq!(
            stale_cell.why,
            "allowed for an older definition in the store this machine last pulled; if it was allowed just now, wait for the next pull, and otherwise allow it from the kit view"
        );

        // locked Mac: fresh stays out, written stays in
        let fresh = mctx(
            &k,
            CtxOver {
                sink: Some(Some(SecretKeyState::Waiting)),
                ..Default::default()
            },
        );
        assert!(!kinds(&plan_mcp(&k, &seen(), &fresh)).contains(&"mcp-set claude/github".into()));
        let fresh_cells = mcp_cells(&k, &seen(), &fresh);
        let fc = mcell(&fresh_cells, "claude", "github").unwrap();
        assert_eq!(fc.state, KitCellState::NoSink);
        assert_eq!(fc.why, "waiting for unlock");

        let kept = mctx(
            &k,
            CtxOver {
                sink: Some(Some(SecretKeyState::Waiting)),
                claude: Some(Some(written)),
                owned: Some(KitMcpOwned {
                    placed: BTreeMap::from([("claude".into(), vec!["github".into()])]),
                    adopted_from: BTreeMap::new(),
                }),
                ..Default::default()
            },
        );
        assert!(
            kinds(&plan_mcp(&k, &seen(), &kept))
                .into_iter()
                .filter(|x| x.ends_with("claude/github"))
                .collect::<Vec<_>>()
                .is_empty()
        );
        assert_eq!(
            mcell(&mcp_cells(&k, &seen(), &kept), "claude", "github")
                .unwrap()
                .state,
            KitCellState::Ok
        );
    }

    #[test]
    fn mcp_planning_no_sink_hand_made_marked_table_and_reader_vs_writer() {
        let k = mkit();
        let why_cell = |o: CtxOver, machine: &str| {
            let mut s = seen();
            s.machine = machine.into();
            let c = mctx(&k, o);
            mcell(&mcp_cells(&k, &s, &c), "claude", "github")
                .unwrap()
                .clone()
        };
        let c1 = why_cell(
            CtxOver {
                sink: Some(None),
                ..Default::default()
            },
            "mac",
        );
        assert_eq!(c1.state, KitCellState::NoSink);
        assert_eq!(
            c1.why,
            "no sink mcp-github-mac in the store this machine last pulled; if it was allowed just now, wait for the next pull, and otherwise allow it from the kit view"
        );
        let c2 = why_cell(
            CtxOver {
                ignored: Some(false),
                ..Default::default()
            },
            "mac",
        );
        assert_eq!(
            c2.why,
            "dotclaude does not ignore mcp-env/ here; pull dotclaude"
        );
        let c3 = why_cell(
            CtxOver {
                wrapper: Some(false),
                ..Default::default()
            },
            "mac",
        );
        assert_eq!(
            c3.why,
            "~/.claude/bin/canopy-mcp-env is missing; pull dotclaude"
        );
        let c4 = why_cell(CtxOver::default(), "gpd");
        assert_eq!(c4.state, KitCellState::NoSink);
        assert!(c4.why.contains("no sink mcp-github-gpd"));

        // hand-made entry adoptable vs local
        let c = mctx(
            &k,
            CtxOver {
                claude: Some(Some(BTreeMap::from([(
                    "github".into(),
                    entry(
                        json!({ "type": "stdio", "command": "bash", "args": ["-c", "GITHUB_PERSONAL_ACCESS_TOKEN=$(gh auth token) exec bunx -y @modelcontextprotocol/server-github"] }),
                    ),
                )]))),
                codex: Some(Some(BTreeMap::from([(
                    "node_repl".into(),
                    entry(json!({ "command": "node" })),
                )]))),
                ..Default::default()
            },
        );
        let r = plan_mcp(&k, &seen(), &c);
        assert_eq!(
            kinds(&r)
                .into_iter()
                .filter(|x| x.ends_with("/github"))
                .collect::<Vec<_>>(),
            ["mcp-set codex/github"]
        );
        assert_eq!(
            r.entries["claude/github"],
            entry(json!({ "type": "stdio", "command": WRAP, "args": gh_args() }))
        );
        let cells = mcp_cells(&k, &seen(), &c);
        assert_eq!(
            mcell(&cells, "claude", "github").unwrap().why,
            "a hand-made entry; adopt shows both"
        );
        assert_eq!(
            mcell(&cells, "codex", "node_repl").unwrap().why,
            "hand-made; kit.json does not define it"
        );

        // A marked codex table is treated as canopy's even when its ownership
        // file is absent. The scanner that infers this marker is not part of
        // this pure module, so represent its in-memory result directly here.
        let text = "model = \"m\"\n\n# canopy-kit: managed\n[mcp_servers.github]\ncommand = \"~/.claude/bin/canopy-mcp-env\"\nargs = [\"github\", \"--\", \"bunx\", \"-y\", \"@modelcontextprotocol/server-github\"]\n";
        let out = vec![KitMcpFileSeen {
            agent: "codex".into(),
            path: "/Users/e/.codex/config.toml".into(),
            stamp: "1 2 3".into(),
            exists: true,
            text: text.into(),
            entries: Some(BTreeMap::from([(
                "github".into(),
                entry(json!({
                    "command": WRAP,
                    "args": gh_args(),
                })),
            )])),
            error: None,
        }];
        let mut c_marked = mctx(&k, CtxOver::default());
        c_marked.mcp.files = out;
        c_marked
            .mcp
            .owned
            .placed
            .insert("codex".into(), vec!["github".into()]);
        assert_eq!(
            mcell(&mcp_cells(&k, &seen(), &c_marked), "codex", "github")
                .unwrap()
                .state,
            KitCellState::Ok
        );

        // managed entry differs -> rewrite; dropped -> remove; adopted -> restore
        let c = mctx(
            &k,
            CtxOver {
                claude: Some(Some(BTreeMap::from([
                    (
                        "github".into(),
                        entry(json!({ "type": "stdio", "command": "old" })),
                    ),
                    ("gone".into(), entry(json!({ "command": "x" }))),
                ]))),
                owned: Some(KitMcpOwned {
                    placed: BTreeMap::from([(
                        "claude".into(),
                        vec!["github".into(), "gone".into()],
                    )]),
                    adopted_from: BTreeMap::from([(
                        "claude".into(),
                        BTreeMap::from([("github".into(), entry(json!({ "command": "bash" })))]),
                    )]),
                }),
                ..Default::default()
            },
        );
        let ks = kinds(&plan_mcp(&k, &seen(), &c));
        assert!(ks.contains(&"mcp-set claude/github".into()));
        assert!(ks.contains(&"mcp-remove claude/gone".into()));
        let c_cells = mcp_cells(&k, &seen(), &c);
        let gh_cell = mcell(&c_cells, "claude", "github").unwrap();
        assert_eq!(gh_cell.state, KitCellState::Drift);
        assert_eq!(gh_cell.restore, Some(true));

        // apply all never adopts or puts back
        let c = mctx(
            &k,
            CtxOver {
                claude: Some(Some(BTreeMap::from([(
                    "github".into(),
                    entry(json!({ "command": "bash" })),
                )]))),
                codex: Some(Some(BTreeMap::from([(
                    "github".into(),
                    entry(json!({ "type": "stdio", "command": "old" })),
                )]))),
                owned: Some(KitMcpOwned {
                    placed: BTreeMap::from([("codex".into(), vec!["github".into()])]),
                    adopted_from: BTreeMap::from([(
                        "codex".into(),
                        BTreeMap::from([("github".into(), entry(json!({ "command": "bash" })))]),
                    )]),
                }),
                ..Default::default()
            },
        );
        let cells = mcp_cells(&k, &seen(), &c);
        assert_eq!(
            mcell(&cells, "claude", "github").unwrap().state,
            KitCellState::Adoptable
        );
        assert_eq!(
            mcell(&cells, "codex", "github").unwrap().restore,
            Some(true)
        );
        let mut all = plan_mcp(&k, &seen(), &c).actions;
        all.extend(plan_kit(&k, &seen(), "/Users/e/dev", Some(&c)));
        assert!(all.iter().any(|a| matches!(a, KitAction::McpSet { .. })));
        assert!(
            !all.iter()
                .any(|a| matches!(a, KitAction::McpAdopt { .. } | KitAction::McpRestore { .. }))
        );

        // reader vs writer wording
        let cell_of = |o: CtxOver, edit: &dyn Fn(&mut KitMcpCtx)| {
            let mut c = mctx(&k, o);
            edit(&mut c);
            mcell(&mcp_cells(&k, &seen(), &c), "claude", "github")
                .unwrap()
                .clone()
        };
        assert_eq!(
            cell_of(
                CtxOver {
                    allow: Some("none"),
                    ..Default::default()
                },
                &|_| {}
            )
            .why,
            "not allowed in the store this machine last pulled; if it was allowed just now, wait for the next pull, and otherwise allow it from the kit view"
        );
        assert_eq!(
            cell_of(CtxOver::default(), &|c| {
                c.secrets.as_mut().unwrap().sinks[0].state.clear();
            })
            .why,
            "sink mcp-github-mac is not written here yet; this machine writes it on its next sink pass"
        );
        let as_writer = |c: &mut KitMcpCtx| {
            c.secrets.as_mut().unwrap().role = SecretsRole::Writer;
        };
        assert_eq!(
            cell_of(
                CtxOver {
                    allow: Some("none"),
                    ..Default::default()
                },
                &as_writer
            )
            .why,
            "not allowed; allow it from the kit view"
        );
        assert_eq!(
            cell_of(
                CtxOver {
                    allow: Some("old"),
                    ..Default::default()
                },
                &as_writer
            )
            .why,
            "allowed for an older definition; allow it again"
        );
        assert_eq!(
            cell_of(
                CtxOver {
                    sink: Some(None),
                    ..Default::default()
                },
                &as_writer
            )
            .why,
            "no sink mcp-github-mac; allow it again"
        );

        // adopt waits for allowance
        let hand = BTreeMap::from([("github".into(), entry(json!({ "command": "bash" })))]);
        let none = mctx(
            &k,
            CtxOver {
                allow: Some("none"),
                claude: Some(Some(hand.clone())),
                ..Default::default()
            },
        );
        assert_eq!(
            mcell(&mcp_cells(&k, &seen(), &none), "claude", "github")
                .unwrap()
                .why,
            "not allowed in the store this machine last pulled; if it was allowed just now, wait for the next pull, and otherwise allow it from the kit view; a hand-made entry is there"
        );
        assert!(
            !plan_mcp(&k, &seen(), &none)
                .entries
                .contains_key("claude/github")
        );
        let waiting = mctx(
            &k,
            CtxOver {
                sink: Some(Some(SecretKeyState::Waiting)),
                claude: Some(Some(hand.clone())),
                ..Default::default()
            },
        );
        assert_eq!(
            mcell(&mcp_cells(&k, &seen(), &waiting), "claude", "github")
                .unwrap()
                .why,
            "waiting for unlock"
        );
        assert!(
            !plan_mcp(&k, &seen(), &waiting)
                .entries
                .contains_key("claude/github")
        );
        let ok_ctx = mctx(
            &k,
            CtxOver {
                claude: Some(Some(hand)),
                ..Default::default()
            },
        );
        assert_eq!(
            plan_mcp(&k, &seen(), &ok_ctx).entries["claude/github"],
            entry(json!({ "type": "stdio", "command": WRAP, "args": gh_args() }))
        );

        // hand-made literal value never leaks
        let tok = "ghp_9876543210zyxwvuZYXWVU9876543210";
        let hand_tok = entry(json!({
            "type": "stdio",
            "command": "bunx",
            "args": ["-y", "@modelcontextprotocol/server-github"],
            "env": { "GITHUB_PERSONAL_ACCESS_TOKEN": tok },
        }));
        let c = mctx(
            &k,
            CtxOver {
                claude: Some(Some(BTreeMap::from([
                    ("github".into(), hand_tok.clone()),
                    (
                        "mine".into(),
                        entry(json!({ "command": "x", "env": { "K": tok } })),
                    ),
                ]))),
                ..Default::default()
            },
        );
        let cells = mcp_cells(&k, &seen(), &c);
        assert_eq!(
            mcell(&cells, "claude", "github").unwrap().state,
            KitCellState::Adoptable
        );
        assert_eq!(
            mcell(&cells, "claude", "mine").unwrap().state,
            KitCellState::Local
        );
        assert!(!serde_json::to_string(&cells).unwrap().contains(tok));
        assert!(
            !serde_json::to_string(&plan_mcp(&k, &seen(), &c).actions)
                .unwrap()
                .contains(tok)
        );
        let s_cur = seen();
        assert!(
            !serde_json::to_string(&cells_of(
                &k,
                &[CellView {
                    seen: &s_cur,
                    dev: "/Users/e/dev",
                    ctx: Some(&c),
                    mcp_error: None,
                }]
            ))
            .unwrap()
            .contains(tok)
        );
        assert!(
            !serde_json::to_string(&mask_entry(&hand_tok))
                .unwrap()
                .contains(tok)
        );

        // unparseable file plans nothing for that agent
        let c = mctx(
            &k,
            CtxOver {
                codex: Some(None),
                ..Default::default()
            },
        );
        assert!(
            kinds(&plan_mcp(&k, &seen(), &c))
                .into_iter()
                .filter(|x| x.contains("codex/"))
                .collect::<Vec<_>>()
                .is_empty()
        );
        let c_cells = mcp_cells(&k, &seen(), &c);
        let cx = mcell(&c_cells, "codex", "github").unwrap();
        assert_eq!(cx.state, KitCellState::Drift);
        assert_eq!(cx.why, "config.toml does not parse");

        // planKit and cellsOf carry MCP only when given ctx
        let c = mctx(&k, CtxOver::default());
        assert!(
            !plan_kit(&k, &seen(), "/Users/e/dev", None)
                .iter()
                .any(is_mcp_action)
        );
        assert!(
            plan_kit(&k, &seen(), "/Users/e/dev", Some(&c))
                .iter()
                .any(|a| matches!(a, KitAction::McpSet { .. }))
        );
        let s_cur = seen();
        assert!(
            cells_of(
                &k,
                &[CellView {
                    seen: &s_cur,
                    dev: "/Users/e/dev",
                    ctx: Some(&c),
                    mcp_error: None,
                }]
            )
            .iter()
            .any(|x| x.kind == Some(KitCellKind::Mcp))
        );
    }

    #[test]
    fn mcp_planning_keeps_written_server_unless_known_unwanted() {
        let k = mkit();
        let written = || {
            BTreeMap::from([(
                "github".into(),
                entry(json!({ "type": "stdio", "command": WRAP, "args": gh_args() })),
            )])
        };
        let owned = || KitMcpOwned {
            placed: BTreeMap::from([("claude".into(), vec!["github".into()])]),
            adopted_from: BTreeMap::new(),
        };
        let removes = |r: &PlanMcpResult, name: &str| -> Vec<String> {
            kinds(r)
                .into_iter()
                .filter(|x| x == &format!("mcp-remove claude/{name}"))
                .collect()
        };
        let keeps = |reason: &str, mk: &dyn Fn() -> CtxOver, edit: &dyn Fn(&mut KitMcpCtx)| {
            let mut over = mk();
            over.claude = Some(Some(written()));
            over.owned = Some(owned());
            let mut c = mctx(&k, over);
            edit(&mut c);
            assert_eq!(
                removes(&plan_mcp(&k, &seen(), &c), "github"),
                Vec::<String>::new()
            );
            let cells = mcp_cells(&k, &seen(), &c);
            let why = &mcell(&cells, "claude", "github").unwrap().why;
            assert!(why.contains(reason), "expected {reason} in {why}");
            assert!(why.contains("keeps what it has"), "expected keeps in {why}");
            let mut fresh = mctx(&k, mk());
            edit(&mut fresh);
            assert!(
                !kinds(&plan_mcp(&k, &seen(), &fresh)).contains(&"mcp-set claude/github".into())
            );
        };

        keeps(
            "this backend cannot read the secret store",
            &CtxOver::default,
            &|c| {
                c.secrets.as_mut().unwrap().ok = false;
            },
        );
        keeps("sink mcp-github-mac: boom", &CtxOver::default, &|c| {
            c.secrets.as_mut().unwrap().sinks[0].error = Some("boom".into());
        });
        keeps(
            "sink mcp-github-mac reads drift",
            &|| CtxOver {
                sink: Some(Some(SecretKeyState::Drift)),
                ..Default::default()
            },
            &|_| {},
        );
        keeps(
            "sink mcp-github-mac reads unknown",
            &|| CtxOver {
                sink: Some(Some(SecretKeyState::Unknown)),
                ..Default::default()
            },
            &|_| {},
        );
        keeps(
            "dotclaude does not ignore mcp-env/ here",
            &|| CtxOver {
                ignored: Some(false),
                ..Default::default()
            },
            &|_| {},
        );
        keeps(
            "~/.claude/bin/canopy-mcp-env is missing",
            &|| CtxOver {
                wrapper: Some(false),
                ..Default::default()
            },
            &|_| {},
        );

        // unresolved env reference keeps written server
        let mut r_env = mcp_raw();
        r_env.as_object_mut().unwrap().insert(
            "mcp".into(),
            json!({ "x": { "command": "a", "env": { "T": "${env:NOT_SET_HERE}" } } }),
        );
        let k_env = parse_kit(&r_env).unwrap();
        let c = mctx(
            &k_env,
            CtxOver {
                claude: Some(Some(BTreeMap::from([(
                    "x".into(),
                    entry(
                        json!({ "type": "stdio", "command": "a", "args": [], "env": { "T": "v" } }),
                    ),
                )]))),
                owned: Some(KitMcpOwned {
                    placed: BTreeMap::from([("claude".into(), vec!["x".into()])]),
                    adopted_from: BTreeMap::new(),
                }),
                ..Default::default()
            },
        );
        assert_eq!(
            removes(&plan_mcp(&k_env, &seen(), &c), "x"),
            Vec::<String>::new()
        );
        let cells = mcp_cells(&k_env, &seen(), &c);
        let why = &mcell(&cells, "claude", "x").unwrap().why;
        assert!(why.contains("${env:NOT_SET_HERE} is not set for canopy here"));
        assert!(why.contains("keeps what it has"));
        assert!(
            !kinds(&plan_mcp(
                &k_env,
                &seen(),
                &mctx(&k_env, CtxOver::default())
            ))
            .contains(&"mcp-set claude/x".into())
        );

        // unsupported takes it out
        let c = mctx(
            &k,
            CtxOver {
                codex: Some(Some(BTreeMap::from([(
                    "hook".into(),
                    entry(
                        json!({ "url": "https://hook.example/mcp", "http_headers": { "Authorization": "old" } }),
                    ),
                )]))),
                owned: Some(KitMcpOwned {
                    placed: BTreeMap::from([("codex".into(), vec!["hook".into()])]),
                    adopted_from: BTreeMap::new(),
                }),
                ..Default::default()
            },
        );
        assert!(kinds(&plan_mcp(&k, &seen(), &c)).contains(&"mcp-remove codex/hook".into()));
        let cells = mcp_cells(&k, &seen(), &c);
        let hc = mcell(&cells, "codex", "hook").unwrap();
        assert_eq!(hc.state, KitCellState::Unsupported);
        assert_eq!(
            hc.why,
            "not supported for codex: a url server with secret headers"
        );

        // revoked / stale allowance takes it out
        for allow in ["none", "old"] {
            let c = mctx(
                &k,
                CtxOver {
                    allow: Some(allow),
                    claude: Some(Some(written())),
                    owned: Some(owned()),
                    ..Default::default()
                },
            );
            assert_eq!(
                removes(&plan_mcp(&k, &seen(), &c), "github"),
                vec!["mcp-remove claude/github"]
            );
        }
    }

    #[test]
    fn mask_entry_hides_flag_values_headers_and_userinfo() {
        let m = mask_entry(&entry(
            json!({ "command": "x", "args": ["--api-key", "s3cret99", "-y", "plain"] }),
        ));
        assert!(!serde_json::to_string(&m).unwrap().contains("s3cret99"));
        assert_eq!(m["args"], json!(["--api-key", "•••", "-y", "plain"]));

        let m = mask_entry(&entry(
            json!({ "command": "x", "args": ["-H", "Authorization: Bearer abc123def", "-H", "Accept: text/plain"] }),
        ));
        assert!(!serde_json::to_string(&m).unwrap().contains("abc123def"));
        assert_eq!(
            m["args"],
            json!(["-H", "Authorization: •••", "-H", "Accept: text/plain"])
        );

        let m = mask_entry(&entry(
            json!({ "url": "https://user:pa55word@h.example/mcp", "args": ["https://tok3n@git.example/x"] }),
        ));
        assert!(!serde_json::to_string(&m).unwrap().contains("pa55word"));
        assert!(!serde_json::to_string(&m).unwrap().contains("tok3n"));
        assert_eq!(
            Value::Object(m),
            json!({ "url": "https://•••@h.example/mcp", "args": ["https://•••@git.example/x"] })
        );
    }

    #[test]
    fn tools_parsing_sudo_install_line_and_cells() {
        let with_tools = |tools: Value| {
            let mut r = raw();
            r.as_object_mut().unwrap().insert("tools".into(), tools);
            parse_kit(&r)
        };
        let k = with_tools(json!({
            "jq": { "check": "jq --version", "install": { "darwin": "brew install jq", "arch": "sudo pacman -S --noconfirm jq" } },
            "sops": { "check": "sops --version" }
        }))
        .unwrap();
        assert_eq!(
            k.tools,
            vec![
                KitTool {
                    name: "jq".into(),
                    check: "jq --version".into(),
                    install: BTreeMap::from([
                        (KitToolOs::Darwin, "brew install jq".into()),
                        (KitToolOs::Arch, "sudo pacman -S --noconfirm jq".into()),
                    ]),
                },
                KitTool {
                    name: "sops".into(),
                    check: "sops --version".into(),
                    install: BTreeMap::new(),
                },
            ]
        );
        assert_eq!(kit().tools, vec![]);

        assert_eq!(
            with_tools(json!([])),
            Err(vec![
                "tools: an object of tool name to check and install".into()
            ])
        );
        assert_eq!(
            with_tools(json!({ "jq": { "check": "" } })),
            Err(vec!["tools.jq.check: a non-empty string".into()])
        );
        assert_eq!(
            with_tools(json!({ "Bad Name": { "check": "x" } })),
            Err(vec!["tools.Bad Name: bad name or not an object".into()])
        );
        assert_eq!(
            with_tools(json!({ "jq": { "check": "x", "install": "brew install jq" } })),
            Err(vec!["tools.jq.install: an object of os to line".into()])
        );
        assert_eq!(
            with_tools(
                json!({ "jq": { "check": "x", "install": { "windows": "winget jq", "darwin": 3 } } })
            ),
            Err(vec![
                "tools.jq.install.windows: not darwin, arch or debian".into(),
                "tools.jq.install.darwin: a non-empty string".into(),
            ])
        );

        assert!(needs_sudo("sudo pacman -S jq"));
        assert!(needs_sudo("/usr/bin/sudo apt-get install -y jq"));
        assert!(needs_sudo("brew update && sudo port install jq"));
        assert!(needs_sudo("echo $(sudo id)"));
        assert!(!needs_sudo("pseudo-tool install jq"));
        assert!(!needs_sudo("brew install sudoku"));

        let t = KitTool {
            name: "jq".into(),
            check: "jq --version".into(),
            install: BTreeMap::from([
                (KitToolOs::Darwin, "brew install jq".into()),
                (KitToolOs::Debian, "sudo apt-get install -y jq".into()),
            ]),
        };
        assert_eq!(
            install_line(&t, "darwin", &[]).as_deref(),
            Some("brew install jq")
        );
        assert_eq!(
            install_line(&t, "ubuntu", &["debian".into()]).as_deref(),
            Some("sudo apt-get install -y jq")
        );
        assert_eq!(install_line(&t, "arch", &[]), None);

        let k = with_tools(json!({
            "jq": { "check": "jq --version", "install": { "arch": "mise use -g jq" } },
            "sops": { "check": "sops --version", "install": { "arch": "sudo pacman -S sops" } },
            "age": { "check": "age --version" },
            "git": { "check": "git --version" },
            "bad": { "check": "bad" },
            "slow": { "check": "slow" },
        }))
        .unwrap();
        let mut s = seen();
        s.machine = "gpd".into();
        s.os = Some("arch".into());
        s.os_like = Some(vec![]);
        s.tools = Some(vec![
            KitToolSeen {
                name: "jq".into(),
                code: Some(127),
                err: "sh: jq: not found".into(),
            },
            KitToolSeen {
                name: "sops".into(),
                code: Some(127),
                err: String::new(),
            },
            KitToolSeen {
                name: "age".into(),
                code: Some(127),
                err: String::new(),
            },
            KitToolSeen {
                name: "git".into(),
                code: Some(0),
                err: String::new(),
            },
            KitToolSeen {
                name: "bad".into(),
                code: Some(2),
                err: "boom".into(),
            },
            KitToolSeen {
                name: "slow".into(),
                code: None,
                err: String::new(),
            },
        ]);
        let cells = tool_cells(&k, &s);
        let at = |n: &str| cells.iter().find(|c| c.skill == n).unwrap();
        assert_eq!(
            at("jq"),
            &KitCell {
                machine: "gpd".into(),
                agent: String::new(),
                skill: "jq".into(),
                kind: Some(KitCellKind::Tool),
                state: KitCellState::Missing,
                why: "missing; install runs its line".into(),
                restore: None,
                install: Some("mise use -g jq".into()),
                sudo: None,
                container: None,
            }
        );
        assert_eq!(at("sops").state, KitCellState::Missing);
        assert_eq!(at("sops").install.as_deref(), Some("sudo pacman -S sops"));
        assert_eq!(at("sops").sudo, Some(true));
        assert_eq!(at("age").state, KitCellState::NoInstall);
        assert_eq!(
            at("age").why,
            "missing, and kit.json has no install line for arch"
        );
        assert_eq!(at("git").state, KitCellState::Ok);
        assert_eq!(at("bad").state, KitCellState::CheckFailed);
        assert_eq!(at("bad").why, "the check exited 2: boom");
        assert_eq!(at("slow").state, KitCellState::CheckFailed);
        assert_eq!(at("slow").why, "the check ran past 10 s");

        let mut in_box = s.clone();
        in_box.container = Some(true);
        let box_cells = tool_cells(&k, &in_box);
        let b_jq = box_cells.iter().find(|c| c.skill == "jq").unwrap();
        assert_eq!(b_jq.state, KitCellState::Missing);
        assert_eq!(b_jq.install.as_deref(), Some("mise use -g jq"));
        assert_eq!(b_jq.container, Some(true));
        assert!(b_jq.why.contains("canopy's image"));
        assert_eq!(
            box_cells
                .iter()
                .find(|c| c.skill == "sops")
                .unwrap()
                .container,
            Some(true)
        );
        assert_eq!(
            box_cells.iter().find(|c| c.skill == "git").unwrap().state,
            KitCellState::Ok
        );

        let mut terr = seen();
        terr.tools_error = Some("the tools check failed: exited 255".into());
        assert_eq!(tool_cells(&k, &terr)[0].state, KitCellState::Away);
        assert_eq!(
            tool_cells(&k, &terr)[0].why,
            "the tools check failed: exited 255"
        );

        let mut away = seen();
        away.away = Some("ssh exited 255".into());
        away.store = None;
        away.targets.clear();
        assert_eq!(tool_cells(&k, &away)[0].state, KitCellState::Away);
        assert_eq!(tool_cells(&k, &away)[0].why, "ssh exited 255");

        assert_eq!(
            cells_of(
                &k,
                &[CellView {
                    seen: &s,
                    dev: "/d",
                    ctx: None,
                    mcp_error: None,
                }]
            )
            .into_iter()
            .filter(|c| c.kind == Some(KitCellKind::Tool))
            .count(),
            6
        );
    }
}
