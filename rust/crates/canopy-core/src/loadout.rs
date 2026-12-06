//! Loadout parsing, default selection and per-run equipment planning from
//! src/core/loadout.ts. This module is pure: it validates the manifest and
//! produces the settings/equipment a caller can hand to a run, but it does
//! not apply either to a live process.

use crate::harness::{is_harness, takes_effort, takes_model};
use crate::js::template;
use crate::pathx::{js_cmp, js_len, locale_cmp};
use crate::runtypes::RunEquip;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

pub use crate::coordinator::NO_LOADOUT;
pub const DEFAULT_PROVIDER: &str = "default";
pub use crate::treewords::TREES_SOURCE;
pub use crate::types::LAUNCH_SOURCE;

pub const AGENT_LAYERS: [&str; 10] = [
    "explicit",
    "repo-workflow",
    "workflow",
    "repo-task",
    "task",
    "repo-role",
    "repo",
    "role",
    "default",
    "builtin",
];

static LOADOUT_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,39}$").unwrap());
static SKILL_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z0-9][A-Za-z0-9_.-]*(?::[A-Za-z0-9][A-Za-z0-9_.-]*)?$").unwrap()
});
static BASE_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z0-9][A-Za-z0-9_.-]*(?::(?:[A-Za-z0-9][A-Za-z0-9_.-]*|\*))?$").unwrap()
});
static REPO_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._*-]+(?:/[A-Za-z0-9._*-]+)*$").unwrap());
static PROVIDER_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9_-]{0,63}$").unwrap());
static ENV_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]{0,127}$").unwrap());

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct KitMcpServer {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<Vec<String>>,
}

/// The part of a parsed kit manifest loadouts need.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct KitManifest {
    pub machines: Vec<String>,
    pub mcp: Vec<KitMcpServer>,
}

impl KitManifest {
    /// Read the parsed kit shape used by the server into the loadout view.
    pub fn from_value(raw: &Value) -> Option<Self> {
        let object = raw.as_object()?;
        let machines = match object.get("machines") {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|item| {
                    item.as_str()
                        .map(str::to_owned)
                        .or_else(|| item.get("name").and_then(Value::as_str).map(str::to_owned))
                })
                .collect(),
            Some(Value::Object(items)) => items.keys().cloned().collect(),
            _ => Vec::new(),
        };
        let mcp = match object.get("mcp") {
            Some(Value::Object(items)) => items
                .iter()
                .map(|(name, item)| KitMcpServer {
                    name: name.clone(),
                    agents: item.get("agents").and_then(|agents| {
                        if agents.is_null() {
                            None
                        } else {
                            agents.as_array().map(|xs| {
                                xs.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_owned)
                                    .collect()
                            })
                        }
                    }),
                })
                .collect(),
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|item| {
                    Some(KitMcpServer {
                        name: item.get("name")?.as_str()?.to_owned(),
                        agents: item.get("agents").and_then(|agents| {
                            if agents.is_null() {
                                None
                            } else {
                                agents.as_array().map(|xs| {
                                    xs.iter()
                                        .filter_map(Value::as_str)
                                        .map(str::to_owned)
                                        .collect()
                                })
                            }
                        }),
                    })
                })
                .collect(),
            _ => Vec::new(),
        };
        Some(Self { machines, mcp })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct KitProvider {
    pub id: String,
    pub note: String,
    pub harness: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machines: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LoadoutServer {
    pub name: String,
    pub here: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Loadout {
    pub name: String,
    pub note: String,
    pub harness: String,
    pub model: String,
    pub effort: String,
    pub skills: Vec<String>,
    pub mcp: Vec<String>,
    pub canopy_tools: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LoadoutDefaults {
    pub loadout: Option<String>,
    pub machines: BTreeMap<String, String>,
    pub repos: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LoadoutsInfo {
    pub base: Vec<String>,
    pub loadouts: Vec<Loadout>,
    pub errors: Vec<String>,
    pub servers: Vec<LoadoutServer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defaults: Option<LoadoutDefaults>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub providers: Option<Vec<KitProvider>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LoadoutDefault {
    pub name: Option<String>,
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CardEquip {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loadout: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Mention {
    pub name: String,
    pub kind: String,
    pub harness: String,
    pub from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SkillPlan {
    pub overrides: BTreeMap<String, String>,
    pub plugins: BTreeMap<String, bool>,
    pub plugins_off: Vec<String>,
    pub off: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadoutStartPlan {
    pub agent: Value,
    pub overrides: BTreeMap<String, String>,
    pub plugins: BTreeMap<String, bool>,
    pub servers: Map<String, Value>,
    pub canopy_tools: bool,
    pub equip: RunEquip,
}

pub type ProviderRefusal<'a> = dyn Fn(&str) -> Option<String> + 'a;

pub struct LoadoutStartOptions<'a> {
    pub name: &'a str,
    pub info: &'a LoadoutsInfo,
    pub agent: &'a Value,
    pub skills: &'a [Mention],
    pub machine: &'a str,
    pub entry_of: &'a dyn Fn(&str) -> Result<Value, String>,
    pub provider_refusal: Option<&'a ProviderRefusal<'a>>,
}

fn empty_loadouts() -> LoadoutsInfo {
    LoadoutsInfo::default()
}

fn is_obj(value: &Value) -> bool {
    value.is_object()
}

fn strings(value: &Value, predicate: impl Fn(&str) -> bool) -> Option<Vec<String>> {
    let values = value.as_array()?;
    let strings = values
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()?;
    if strings.iter().all(|value| predicate(value)) {
        Some(strings.into_iter().map(str::to_owned).collect())
    } else {
        None
    }
}

fn base_key(value: &str) -> bool {
    BASE_KEY.is_match(value)
}

fn skill_key(value: &str) -> bool {
    SKILL_KEY.is_match(value)
}

fn loadout_name(value: &str) -> bool {
    LOADOUT_NAME.is_match(value)
}

fn provider_id(value: &str) -> bool {
    PROVIDER_ID.is_match(value) && value != DEFAULT_PROVIDER
}

/// Whether loadoutBase.skills keeps a skill on.
pub fn base_covers<T: AsRef<str>>(base: &[T], skill: &str) -> bool {
    base.iter().any(|b| {
        let b = b.as_ref();
        b == skill
            || b.strip_suffix(":*")
                .is_some_and(|prefix| skill.starts_with(&format!("{prefix}:")))
    })
}

fn refs_of(value: &Value, at: &str, names: &mut HashSet<String>, errors: &mut Vec<String>) {
    match value {
        Value::String(s) => {
            if let Some(name) = s.strip_prefix("${env:").and_then(|x| x.strip_suffix('}')) {
                if ENV_NAME.is_match(name) {
                    names.insert(name.to_owned());
                } else {
                    errors.push(format!("{at}: ${{env:{name}}} is not a variable name"));
                }
            } else if s.starts_with("${secret:") {
                errors.push(format!(
                    "{at}: a secret is not taken here yet; read it from the backend's env with ${{env:NAME}}"
                ));
            } else if s.contains("${") {
                errors.push(format!(
                    "{at}: holds ${{ that is not one whole ${{env:NAME}}"
                ));
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                refs_of(item, &format!("{at}[{i}]"), names, errors);
            }
        }
        Value::Object(items) => {
            for (key, item) in items {
                refs_of(item, &format!("{at}.{key}"), names, errors);
            }
        }
        _ => {}
    }
}

fn parse_providers(raw: Option<&Value>, machines: &[String]) -> (Vec<KitProvider>, Vec<String>) {
    let Some(raw) = raw else {
        return (Vec::new(), Vec::new());
    };
    let Some(items) = raw.as_object() else {
        return (
            Vec::new(),
            vec!["providers: an object of provider id to definition".into()],
        );
    };
    let fields = ["note", "harness", "machines", "settings"];
    let mut providers = Vec::new();
    let mut errors = Vec::new();
    for (id, definition) in items {
        let at = format!("providers.{id}");
        if !provider_id(id) {
            errors.push(format!(
                "{at}: an id of letters, digits, _ and -, starting with a letter, and not default"
            ));
            continue;
        }
        let Some(definition) = definition.as_object() else {
            errors.push(format!("{at}: not an object"));
            continue;
        };
        let before = errors.len();
        for key in definition.keys() {
            if !fields.contains(&key.as_str()) {
                errors.push(format!("{at}.{key}: not a provider field"));
            }
        }
        let note = match definition.get("note") {
            None => String::new(),
            Some(Value::String(note)) if js_len(note) <= 200 => note.clone(),
            Some(_) => {
                errors.push(format!("{at}.note: a line of at most 200 characters"));
                String::new()
            }
        };
        let mut harness = "claude".to_string();
        if let Some(value) = definition.get("harness") {
            if value
                .as_str()
                .is_some_and(|h| is_harness(h) && h != "antigravity")
            {
                harness = value.as_str().unwrap_or("claude").to_string();
            } else {
                errors.push(format!("{at}.harness: claude or codex"));
            }
        }
        let machines_value = definition.get("machines").and_then(|value| {
            let values = value.as_array()?;
            let names = values
                .iter()
                .map(Value::as_str)
                .collect::<Option<Vec<_>>>()?;
            Some(names.into_iter().map(str::to_owned).collect::<Vec<_>>())
        });
        let declared_machines = match machines_value {
            None if definition.contains_key("machines") => {
                errors.push(format!("{at}.machines: a list of machine names"));
                None
            }
            None => None,
            Some(names) => {
                if let Some(unknown) = names.iter().find(|name| !machines.contains(name)) {
                    errors.push(format!(
                        "{at}.machines: names {unknown}, which machines does not declare"
                    ));
                    None
                } else {
                    Some(names)
                }
            }
        };
        let settings = match definition.get("settings") {
            None => None,
            Some(_) if harness != "claude" => {
                errors.push(format!(
                    "{at}.settings: a codex provider lives in codex's own config.toml, so it takes no settings"
                ));
                None
            }
            Some(value) if !is_obj(value) => {
                errors.push(format!("{at}.settings: a Claude Code settings object"));
                None
            }
            Some(value) => {
                refs_of(
                    value,
                    &format!("{at}.settings"),
                    &mut HashSet::new(),
                    &mut errors,
                );
                Some(value.clone())
            }
        };
        if errors.len() == before {
            providers.push(KitProvider {
                id: id.clone(),
                note,
                harness,
                machines: declared_machines,
                settings,
            });
        }
    }
    (providers, errors)
}

fn parse_one(
    name: &str,
    object: &Map<String, Value>,
    kit: &KitManifest,
    providers: &[KitProvider],
    errors: &mut Vec<String>,
) -> Option<Loadout> {
    let at = format!("loadouts.{name}");
    let before = errors.len();
    let mut bad = |field: &str, why: &str| errors.push(format!("{at}.{field}: {why}"));
    let fields = [
        "note",
        "harness",
        "model",
        "effort",
        "skills",
        "mcp",
        "canopyTools",
        "provider",
    ];
    for key in object.keys() {
        if !fields.contains(&key.as_str()) {
            bad(key, "not a loadout field");
        }
    }
    let note = match object.get("note") {
        None => String::new(),
        Some(Value::String(note)) if js_len(note) <= 200 => note.clone(),
        Some(Value::String(_)) => {
            bad("note", "at most 200 characters");
            String::new()
        }
        Some(_) => {
            bad("note", "a line of text");
            String::new()
        }
    };
    let mut harness = "claude".to_string();
    let mut harness_ok = true;
    if let Some(value) = object.get("harness") {
        if value.as_str().is_some_and(is_harness) {
            harness = value.as_str().unwrap_or("claude").to_string();
        } else {
            harness_ok = false;
            bad("harness", "claude, codex or antigravity");
        }
    }
    let model = match object.get("model") {
        None => "default".to_string(),
        Some(value) if harness_ok && value.as_str().is_some_and(|v| takes_model(&harness, v)) => {
            value.as_str().unwrap_or_default().to_string()
        }
        Some(value) if harness_ok => {
            bad(
                "model",
                &format!("{harness} does not take {}", template(Some(value))),
            );
            "default".to_string()
        }
        Some(_) => "default".to_string(),
    };
    let effort = match object.get("effort") {
        None => "default".to_string(),
        Some(value) if harness_ok && value.as_str().is_some_and(|v| takes_effort(&harness, v)) => {
            value.as_str().unwrap_or_default().to_string()
        }
        Some(value) if harness_ok => {
            bad(
                "effort",
                &format!("{harness} does not take {}", template(Some(value))),
            );
            "default".to_string()
        }
        Some(_) => "default".to_string(),
    };
    let skills = match object.get("skills") {
        None => Vec::new(),
        Some(value) => match strings(value, skill_key) {
            None => {
                bad("skills", "a list of skill names");
                Vec::new()
            }
            Some(list) if harness != "claude" && !list.is_empty() => {
                bad(
                    "skills",
                    if harness == "antigravity" {
                        "an Antigravity loadout takes no skills"
                    } else {
                        "a codex loadout takes no skills"
                    },
                );
                Vec::new()
            }
            Some(list) => list,
        },
    };
    let mcp = match object.get("mcp") {
        None => Vec::new(),
        Some(value) => match strings(value, |_| true) {
            None => {
                bad("mcp", "a list of server names");
                Vec::new()
            }
            Some(list) if harness != "claude" && !list.is_empty() => {
                bad(
                    "mcp",
                    if harness == "antigravity" {
                        "an Antigravity loadout takes no servers"
                    } else {
                        "a codex loadout takes no servers"
                    },
                );
                Vec::new()
            }
            Some(list) => {
                let why = list.iter().find_map(|name| {
                    if name == "canopy" {
                        return Some("canopy's own server comes with canopyTools".to_string());
                    }
                    let Some(server) = kit.mcp.iter().find(|server| server.name == *name) else {
                        return Some(format!("no server named {name} in the kit"));
                    };
                    if harness_ok
                        && server
                            .agents
                            .as_ref()
                            .is_some_and(|agents| !agents.iter().any(|agent| agent == &harness))
                    {
                        Some(format!("{name} is not for {harness}"))
                    } else {
                        None
                    }
                });
                if let Some(why) = why {
                    bad("mcp", &why);
                    Vec::new()
                } else {
                    list
                }
            }
        },
    };
    let canopy_tools = match object.get("canopyTools") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            bad("canopyTools", "true or false");
            false
        }
    };
    let provider = match object.get("provider") {
        None => None,
        Some(_) if !harness_ok => None,
        Some(value) => {
            let provider = value
                .as_str()
                .and_then(|id| providers.iter().find(|provider| provider.id == id));
            let Some(provider) = provider else {
                bad(
                    "provider",
                    &format!(
                        "no provider {} in kit.json's providers",
                        template(Some(value))
                    ),
                );
                return None;
            };
            if provider.harness != harness {
                bad(
                    "provider",
                    &format!(
                        "{} is a {} provider; the loadout runs {harness}",
                        provider.id, provider.harness
                    ),
                );
                None
            } else {
                Some(provider.id.clone())
            }
        }
    };
    if errors.len() != before {
        return None;
    }
    Some(Loadout {
        name: name.into(),
        note,
        harness,
        model,
        effort,
        skills,
        mcp,
        canopy_tools,
        provider,
    })
}

fn default_value(
    value: &Value,
    at: &str,
    loadouts: &[Loadout],
    errors: &mut Vec<String>,
) -> Option<String> {
    if value.as_str() == Some(NO_LOADOUT) {
        return Some(NO_LOADOUT.into());
    }
    let Some(name) = value.as_str().filter(|name| loadout_name(name)) else {
        errors.push(format!("{at}: a loadout's name or none"));
        return None;
    };
    if !loadouts.iter().any(|loadout| loadout.name == name) {
        errors.push(format!("{at}: no loadout {name} that parsed"));
        return None;
    }
    Some(name.into())
}

fn parse_defaults(
    raw: Option<&Value>,
    kit: &KitManifest,
    loadouts: &[Loadout],
    errors: &mut Vec<String>,
) -> Option<LoadoutDefaults> {
    let raw = raw?;
    let Some(raw) = raw.as_object() else {
        errors.push("defaults: an object with loadout, machines and repos".into());
        return None;
    };
    for key in raw.keys() {
        if !["loadout", "machines", "repos"].contains(&key.as_str()) {
            errors.push(format!("defaults.{key}: not a defaults field"));
        }
    }
    let mut out = LoadoutDefaults::default();
    if let Some(value) = raw.get("loadout") {
        out.loadout = default_value(value, "defaults.loadout", loadouts, errors);
    }
    for (field, repo) in [("machines", false), ("repos", true)] {
        let Some(value) = raw.get(field) else {
            continue;
        };
        let Some(items) = value.as_object() else {
            errors.push(format!(
                "defaults.{field}: an object of {} to loadout",
                if repo { "repo path" } else { "machine" }
            ));
            continue;
        };
        for (key, value) in items {
            let valid_key = if repo {
                REPO_KEY.is_match(key) && !key.split('/').any(|part| part == "..")
            } else {
                kit.machines.iter().any(|machine| machine == key)
            };
            if !valid_key {
                errors.push(format!(
                    "defaults.{field}.{key}: {}",
                    if repo {
                        "a repo's path under the dev folder, like dev-tools/canopy, or a glob like dev-tools/*"
                    } else {
                        "not a machine kit.json declares"
                    }
                ));
                continue;
            }
            if let Some(name) =
                default_value(value, &format!("defaults.{field}.{key}"), loadouts, errors)
            {
                if repo {
                    out.repos.insert(key.clone(), name);
                } else {
                    out.machines.insert(key.clone(), name);
                }
            }
        }
    }
    Some(out)
}

/// Parse loadoutBase, loadouts, providers and defaults. Invalid entries are
/// reported and omitted while valid siblings remain usable.
pub fn parse_loadouts(raw: &Value, kit: Option<&KitManifest>) -> LoadoutsInfo {
    let Some(raw) = raw.as_object() else {
        return empty_loadouts();
    };
    if !["loadouts", "loadoutBase", "defaults", "providers"]
        .iter()
        .any(|key| raw.contains_key(*key))
    {
        return empty_loadouts();
    }
    let Some(kit) = kit else {
        return LoadoutsInfo {
            errors: vec!["loadouts: kit.json did not parse, so no loadout can be checked".into()],
            ..LoadoutsInfo::default()
        };
    };
    let (providers, mut errors) = parse_providers(raw.get("providers"), &kit.machines);
    let base = match raw.get("loadoutBase") {
        None => Vec::new(),
        Some(value) => {
            let list = value
                .as_object()
                .and_then(|object| match object.get("skills") {
                    None | Some(Value::Null) => Some(Vec::new()),
                    Some(value) => strings(value, base_key),
                });
            match list {
                Some(list) => list,
                None => {
                    errors.push("loadoutBase.skills: a list of skill names".into());
                    Vec::new()
                }
            }
        }
    };
    let mut loadouts = Vec::new();
    if let Some(block) = raw.get("loadouts") {
        let Some(items) = block.as_object() else {
            errors.push("loadouts: an object of loadout name to definition".into());
            let defaults = parse_defaults(raw.get("defaults"), kit, &loadouts, &mut errors);
            return LoadoutsInfo {
                base,
                loadouts,
                errors,
                servers: Vec::new(),
                defaults,
                providers: None,
            };
        };
        for (name, definition) in items {
            if !loadout_name(name) {
                errors.push(format!(
                    "loadouts.{name}: a name of lowercase letters, digits and dashes"
                ));
            } else if name == NO_LOADOUT {
                errors.push(format!(
                    "loadouts.{name}: {NO_LOADOUT} is kept to mean no loadout"
                ));
            } else if !is_obj(definition) {
                errors.push(format!("loadouts.{name}: not an object"));
            } else if let Some(loadout) = definition
                .as_object()
                .and_then(|object| parse_one(name, object, kit, &providers, &mut errors))
            {
                loadouts.push(loadout);
            }
        }
    }
    let defaults = parse_defaults(raw.get("defaults"), kit, &loadouts, &mut errors);
    LoadoutsInfo {
        base,
        loadouts,
        errors,
        servers: Vec::new(),
        defaults,
        providers: None,
    }
}

fn glob_match(pattern: &str, value: &str) -> bool {
    let expression = format!(
        "^{}$",
        pattern
            .split('*')
            .map(regex::escape)
            .collect::<Vec<_>>()
            .join(&format!("{}*", crate::pathx::JS_DOT))
    );
    Regex::new(&expression).is_ok_and(|regex| regex.is_match(value))
}

/// Matching repo defaults: exact, then matching globs longest first.
pub fn repo_keys_for(repos: &BTreeMap<String, String>, rel: &str) -> Vec<String> {
    let mut exact = Vec::new();
    let mut globs = Vec::new();
    for key in repos.keys() {
        if key == rel {
            exact.push(key.clone());
        } else if key.contains('*') && glob_match(key, rel) {
            globs.push(key.clone());
        }
    }
    globs.sort_by(|a, b| js_len(b).cmp(&js_len(a)).then_with(|| locale_cmp(a, b)));
    exact.extend(globs);
    exact
}

fn default_level(from: &str) -> Option<&'static str> {
    match from {
        "repo" => Some("repo"),
        "machine" => Some("default"),
        "default" => Some("builtin"),
        _ => None,
    }
}

fn route_word(route: &str) -> Option<&'static str> {
    Some(match route {
        "explicit" => "agent picked for this start",
        "repo-workflow" => "repo's route for this workflow",
        "workflow" => "route for this workflow",
        "repo-task" => "repo's route for this task",
        "task" => "route for this task",
        "repo-role" => "repo's route for this role",
        "repo" => "repo's route",
        "role" => "route for this role",
        "default" => "default profile",
        "builtin" => "builtin agent",
        _ => return None,
    })
}

/// Why a route beats a default at a broader level.
pub fn route_beats_default(route: Option<&str>, from: &str) -> Option<String> {
    let route = route?;
    let route_at = AGENT_LAYERS.iter().position(|layer| *layer == route)?;
    let default_at = AGENT_LAYERS
        .iter()
        .position(|layer| Some(*layer) == default_level(from))?;
    let word = route_word(route)?;
    (route_at < default_at).then(|| format!("gives way to the {word}"))
}

fn with_skipped(mut result: LoadoutDefault, skipped: Vec<String>) -> LoadoutDefault {
    if !skipped.is_empty() {
        result.skipped = Some(skipped);
    }
    result
}

/// Select repo, machine and global defaults, recording defaults that were
/// passed over because a route, missing loadout or harness restriction won.
pub fn default_loadout<F>(
    info: &LoadoutsInfo,
    machine: Option<&str>,
    rel: Option<&str>,
    route: Option<&str>,
    fits: F,
) -> LoadoutDefault
where
    F: Fn(&Loadout) -> Option<String>,
{
    let Some(defaults) = info.defaults.as_ref() else {
        return LoadoutDefault::default();
    };
    let mut tries: Vec<(&str, Option<String>, String)> = Vec::new();
    if let Some(rel) = rel {
        for key in repo_keys_for(&defaults.repos, rel) {
            if let Some(name) = defaults.repos.get(&key) {
                tries.push(("repo", Some(key), name.clone()));
            }
        }
    }
    if let Some(machine) =
        machine.and_then(|machine| defaults.machines.get(machine).map(|name| (machine, name)))
    {
        tries.push(("machine", Some(machine.0.to_string()), machine.1.clone()));
    }
    if let Some(name) = defaults.loadout.clone() {
        tries.push(("default", None, name));
    }
    let mut skipped = Vec::new();
    for (from, key, name) in tries {
        let where_word = key
            .as_ref()
            .map_or_else(|| from.to_string(), |key| format!("{from} {key}"));
        if name == NO_LOADOUT {
            return with_skipped(
                LoadoutDefault {
                    name: None,
                    from: Some(from.into()),
                    key,
                    skipped: None,
                },
                skipped,
            );
        }
        if let Some(why) = route_beats_default(route, from) {
            skipped.push(format!("{where_word}: {name} {why}"));
            continue;
        }
        let Some(loadout) = info.loadouts.iter().find(|loadout| loadout.name == name) else {
            skipped.push(format!("{where_word}: no loadout {name} in kit.json"));
            continue;
        };
        if let Some(why) = fits(loadout) {
            skipped.push(format!("{where_word}: {name} {why}"));
            continue;
        }
        return with_skipped(
            LoadoutDefault {
                name: Some(loadout.name.clone()),
                from: Some(from.into()),
                key,
                skipped: None,
            },
            skipped,
        );
    }
    with_skipped(LoadoutDefault::default(), skipped)
}

/// The repo path under its source root used by defaults.repos.
pub fn defaults_key(id: &str, source: &str) -> Option<String> {
    if source == TREES_SOURCE {
        return None;
    }
    let rel = if source == LAUNCH_SOURCE {
        id.to_string()
    } else {
        id.strip_prefix(&format!("{source}:"))
            .unwrap_or(id)
            .to_string()
    };
    (!rel.is_empty() && rel != ".").then_some(rel)
}

/// The coordinator-facing view omits errors and machine/server state.
pub fn loadouts_view(info: &LoadoutsInfo, caller: Option<&str>) -> Value {
    if caller == Some("coordinator") {
        let mut out = Map::new();
        out.insert("base".into(), json!(info.base));
        out.insert("loadouts".into(), json!(info.loadouts));
        if let Some(defaults) = &info.defaults {
            out.insert("defaults".into(), json!(defaults));
        }
        Value::Object(out)
    } else {
        serde_json::to_value(info).unwrap_or(Value::Null)
    }
}

/// Resolve a coordinator card's loadout with its per-card overrides.
pub fn card_loadout(equip: &CardEquip, info: &LoadoutsInfo) -> Result<Loadout, String> {
    let name = equip.loadout.as_deref().unwrap_or_default();
    let Some(loadout) = info.loadouts.iter().find(|loadout| loadout.name == name) else {
        return Err(format!("no loadout {name} in kit.json"));
    };
    if loadout.harness != "claude" && (equip.skills.is_some() || equip.mcp.is_some()) {
        return Err(if loadout.harness == "antigravity" {
            "an Antigravity loadout takes no skills or servers".into()
        } else {
            "a codex loadout takes no skills or servers".into()
        });
    }
    if equip
        .mcp
        .as_ref()
        .is_some_and(|servers| servers.iter().any(|server| server == "canopy"))
    {
        return Err("a card's worker never holds canopy's own server".into());
    }
    if equip
        .model
        .as_ref()
        .is_some_and(|model| !takes_model(&loadout.harness, model))
    {
        return Err(format!(
            "{} does not take {}",
            loadout.harness,
            equip.model.as_deref().unwrap_or_default()
        ));
    }
    if equip
        .effort
        .as_ref()
        .is_some_and(|effort| !takes_effort(&loadout.harness, effort))
    {
        return Err(format!(
            "{} does not take {}",
            loadout.harness,
            equip.effort.as_deref().unwrap_or_default()
        ));
    }
    if let Some(provider) = equip
        .provider
        .as_deref()
        .filter(|provider| *provider != DEFAULT_PROVIDER)
    {
        let Some(known) = info
            .providers
            .as_ref()
            .and_then(|providers| providers.iter().find(|known| known.id == provider))
        else {
            return Err(format!("no provider {provider} in kit.json"));
        };
        if known.harness != loadout.harness {
            return Err(format!(
                "{} is a {} provider; {} runs {}",
                known.id, known.harness, loadout.name, loadout.harness
            ));
        }
    }
    let mut out = loadout.clone();
    out.model = equip.model.clone().unwrap_or_else(|| loadout.model.clone());
    out.effort = equip
        .effort
        .clone()
        .unwrap_or_else(|| loadout.effort.clone());
    out.skills = equip
        .skills
        .clone()
        .unwrap_or_else(|| loadout.skills.clone());
    out.mcp = equip.mcp.clone().unwrap_or_else(|| loadout.mcp.clone());
    out.canopy_tools = false;
    out.provider = equip.provider.clone().or_else(|| loadout.provider.clone());
    Ok(out)
}

/// Rebuild the loadout stored in a run's equip record; the lists are copies.
pub fn loadout_of_equip(equip: &RunEquip, harness: &str) -> Loadout {
    Loadout {
        name: equip.loadout.clone(),
        note: String::new(),
        harness: harness.into(),
        model: equip.model.clone(),
        effort: equip.effort.clone(),
        skills: equip.skills.clone(),
        mcp: equip.mcp.clone(),
        canopy_tools: false,
        provider: equip.provider.clone(),
    }
}

fn plugin_name(key: &str) -> String {
    key.find('@')
        .filter(|index| *index > 0)
        .map_or_else(|| key.to_string(), |index| key[..index].to_string())
}

/// Plan Claude's skill and plugin switches for one loadout.
pub fn skill_overrides_for(
    loadout_skills: &[String],
    base: &[String],
    skills: &[Mention],
) -> SkillPlan {
    let claude: Vec<&Mention> = skills
        .iter()
        .filter(|skill| skill.kind == "skill" && skill.harness == "claude")
        .collect();
    let repo: HashSet<&str> = claude
        .iter()
        .filter(|skill| skill.from == "project")
        .map(|skill| skill.name.as_str())
        .collect();
    let user: HashSet<&str> = claude
        .iter()
        .filter(|skill| skill.from == "user" && !repo.contains(skill.name.as_str()))
        .map(|skill| skill.name.as_str())
        .collect();
    let mut names: Vec<String> = claude.iter().map(|skill| skill.name.clone()).collect();
    names.sort_by(|a, b| js_cmp(a, b));
    names.dedup();
    let mut overrides = BTreeMap::new();
    let mut off = 0;
    for name in names {
        if loadout_skills.iter().any(|skill| skill == &name) {
            overrides.insert(name, "on".into());
        } else if user.contains(name.as_str()) && !base_covers(base, &name) {
            overrides.insert(name, "off".into());
            off += 1;
        }
    }
    let mut plugin_keys: Vec<String> = claude
        .iter()
        .filter_map(|skill| skill.plugin.clone())
        .collect();
    plugin_keys.sort_by(|a, b| js_cmp(a, b));
    plugin_keys.dedup();
    let mut plugins = BTreeMap::new();
    let mut plugins_off = Vec::new();
    for key in plugin_keys {
        let own: Vec<&str> = claude
            .iter()
            .filter(|skill| skill.plugin.as_deref() == Some(key.as_str()))
            .map(|skill| skill.name.as_str())
            .collect();
        if own
            .iter()
            .any(|name| loadout_skills.iter().any(|skill| skill == name) || base_covers(base, name))
        {
            continue;
        }
        plugins.insert(key.clone(), false);
        let name = plugin_name(&key);
        if !plugins_off.contains(&name) {
            plugins_off.push(name);
        }
        off += own.len() as i64;
    }
    SkillPlan {
        overrides,
        plugins,
        plugins_off,
        off,
    }
}

/// Plan a loadout start without touching a live run.
pub fn plan_loadout_start(options: &LoadoutStartOptions<'_>) -> Result<LoadoutStartPlan, String> {
    let Some(loadout) = options
        .info
        .loadouts
        .iter()
        .find(|loadout| loadout.name == options.name)
    else {
        let have = if options.info.loadouts.is_empty() {
            "none".to_string()
        } else {
            options
                .info
                .loadouts
                .iter()
                .map(|loadout| loadout.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let error = options
            .info
            .errors
            .first()
            .map(|error| format!(" ({error})"))
            .unwrap_or_default();
        return Err(format!(
            "no loadout named {}; kit.json has {have}{error}",
            options.name
        ));
    };
    for skill in &loadout.skills {
        if !options
            .skills
            .iter()
            .any(|known| known.name == *skill && known.kind == "skill" && known.harness == "claude")
        {
            return Err(format!(
                "loadout {} names {skill}, which {} does not have",
                loadout.name, options.machine
            ));
        }
    }
    let mut servers = Map::new();
    for name in &loadout.mcp {
        match (options.entry_of)(name) {
            Ok(entry) => {
                servers.insert(name.clone(), entry);
            }
            Err(why) => return Err(format!("loadout {}: {why}", loadout.name)),
        }
    }
    let refusal = loadout.provider.as_deref().and_then(|provider| {
        options
            .provider_refusal
            .and_then(|refusal| refusal(provider))
    });
    if let Some(why) = refusal {
        return Err(format!("loadout {}: {why}", loadout.name));
    }
    let own_settings = loadout.harness != "claude";
    let mut kept = options.agent.as_object().cloned().unwrap_or_default();
    if options.agent.get("harness").and_then(Value::as_str) != Some(loadout.harness.as_str()) {
        kept.remove("provider");
        kept.insert("extra".into(), json!(""));
    }
    kept.insert("harness".into(), json!(loadout.harness));
    kept.insert("model".into(), json!(loadout.model));
    kept.insert("effort".into(), json!(loadout.effort));
    if let Some(provider) = &loadout.provider {
        kept.insert("provider".into(), json!(provider));
    }
    let agent = Value::Object(kept);
    let skills = if own_settings {
        SkillPlan::default()
    } else {
        skill_overrides_for(&loadout.skills, &options.info.base, options.skills)
    };
    let mut equip = RunEquip {
        loadout: loadout.name.clone(),
        model: loadout.model.clone(),
        effort: loadout.effort.clone(),
        skills: loadout.skills.clone(),
        mcp: loadout.mcp.clone(),
        provider: loadout.provider.clone(),
        from: None,
        off: skills.off,
        plugins_off: None,
    };
    if !skills.plugins_off.is_empty() {
        equip.plugins_off = Some(skills.plugins_off.clone());
    }
    Ok(LoadoutStartPlan {
        agent,
        overrides: skills.overrides,
        plugins: skills.plugins,
        servers: if own_settings { Map::new() } else { servers },
        canopy_tools: loadout.canopy_tools,
        equip,
    })
}

/// Merge a provider's settings with the per-run skill/plugin switches.
pub fn merge_provider_settings(
    provider: Option<&Value>,
    overrides: &BTreeMap<String, String>,
    plugins: &BTreeMap<String, bool>,
) -> Value {
    let mut out = provider
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut own = out
        .get("skillOverrides")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (key, value) in overrides {
        own.insert(key.clone(), json!(value));
    }
    out.insert("skillOverrides".into(), Value::Object(own));
    if !plugins.is_empty() {
        let mut enabled = out
            .get("enabledPlugins")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (key, value) in plugins {
            enabled.insert(key.clone(), json!(value));
        }
        out.insert("enabledPlugins".into(), Value::Object(enabled));
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtypes::RunEquip;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    fn map(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        entries
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect()
    }

    fn server(name: &str, agents: Option<&[&str]>) -> KitMcpServer {
        KitMcpServer {
            name: name.into(),
            agents: agents.map(|xs| xs.iter().map(|x| (*x).into()).collect()),
        }
    }

    fn kit() -> KitManifest {
        KitManifest {
            machines: vec!["mac".into()],
            mcp: vec![
                server("executor", None),
                server("wiki-memory", None),
                server("codex-only", Some(&["codex"])),
                server("canopy", None),
            ],
        }
    }

    fn names(info: &LoadoutsInfo) -> Vec<&str> {
        info.loadouts.iter().map(|l| l.name.as_str()).collect()
    }

    fn lo(name: &str, harness: &str, model: &str, effort: &str) -> Loadout {
        Loadout {
            name: name.into(),
            note: String::new(),
            harness: harness.into(),
            model: model.into(),
            effort: effort.into(),
            skills: vec![],
            mcp: vec![],
            canopy_tools: false,
            provider: None,
        }
    }

    fn info(loadouts: Vec<Loadout>) -> LoadoutsInfo {
        LoadoutsInfo {
            base: vec![],
            loadouts,
            errors: vec![],
            servers: vec![],
            defaults: None,
            providers: None,
        }
    }

    fn m(name: &str, from: &str, kind: &str, harness: &str) -> Mention {
        Mention {
            name: name.into(),
            kind: kind.into(),
            harness: harness.into(),
            from: from.into(),
            plugin: None,
        }
    }

    fn plugin(name: &str, key: &str, kind: &str) -> Mention {
        Mention {
            name: name.into(),
            kind: kind.into(),
            harness: "claude".into(),
            from: format!("plugin:{}", key.split('@').next().unwrap_or_default()),
            plugin: Some(key.into()),
        }
    }

    fn mentions() -> Vec<Mention> {
        vec![
            m("ripe", "user", "skill", "claude"),
            m("grill-me", "user", "skill", "claude"),
            plugin("homelab:tailchan", "homelab@hl", "skill"),
            plugin("homelab:macmini", "homelab@hl", "skill"),
            plugin("superpowers:brainstorming", "superpowers@sp", "skill"),
            m("redeploy", "project", "skill", "claude"),
            m("verify-build", "user", "skill", "claude"),
            m("commit", "user", "command", "claude"),
            m("codex-thing", "user", "skill", "codex"),
            m("compact", "builtin", "builtin", "builtin"),
        ]
    }

    fn agent() -> Value {
        json!({"harness":"claude", "model":"default", "effort":"default", "yolo":true, "extra":""})
    }

    fn entry(_: &str) -> Result<Value, String> {
        Ok(json!({"type":"stdio", "command":"bash", "args":[]}))
    }

    fn start<'a>(
        info: &'a LoadoutsInfo,
        name: &'a str,
        a: &'a Value,
        skills: &'a [Mention],
        entry_of: &'a dyn Fn(&str) -> Result<Value, String>,
        provider_refusal: Option<&'a ProviderRefusal<'a>>,
    ) -> Result<LoadoutStartPlan, String> {
        plan_loadout_start(&LoadoutStartOptions {
            name,
            info,
            agent: a,
            skills,
            machine: "mini",
            entry_of,
            provider_refusal,
        })
    }

    #[test]
    fn invalid_manifests_keep_valid_loadouts_and_name_each_problem() {
        let bad = [
            (
                json!({"harness":"gpt"}),
                "loadouts.a.harness: claude, codex or antigravity",
            ),
            (
                json!({"model":"gpt-5"}),
                "loadouts.a.model: claude does not take gpt-5",
            ),
            (
                json!({"effort":"turbo"}),
                "loadouts.a.effort: claude does not take turbo",
            ),
            (
                json!({"skills":"x"}),
                "loadouts.a.skills: a list of skill names",
            ),
            (
                json!({"harness":"codex","skills":["x"]}),
                "loadouts.a.skills: a codex loadout takes no skills",
            ),
            (
                json!({"harness":"codex","mcp":["executor"]}),
                "loadouts.a.mcp: a codex loadout takes no servers",
            ),
            (
                json!({"mcp":["nope"]}),
                "loadouts.a.mcp: no server named nope in the kit",
            ),
            (
                json!({"mcp":["canopy"]}),
                "loadouts.a.mcp: canopy's own server comes with canopyTools",
            ),
            (
                json!({"mcp":["codex-only"]}),
                "loadouts.a.mcp: codex-only is not for claude",
            ),
            (
                json!({"canopyTools":"yes"}),
                "loadouts.a.canopyTools: true or false",
            ),
        ];
        for (definition, why) in bad {
            let raw = json!({"loadouts":{"a":definition,"good":{}}});
            let parsed = parse_loadouts(&raw, Some(&kit()));
            assert_eq!(parsed.errors, vec![why]);
            assert_eq!(names(&parsed), vec!["good"]);
        }
    }

    #[test]
    fn mcp_errors_keep_definition_order_and_harness_changes_match_route_settings() {
        let parsed = parse_loadouts(
            &json!({"loadouts":{"bad":{"mcp":["nope","canopy"]}}}),
            Some(&kit()),
        );
        assert_eq!(
            parsed.errors,
            vec!["loadouts.bad.mcp: no server named nope in the kit"]
        );

        let claude = info(vec![lo("claude", "claude", "default", "default")]);
        let changed = start(
            &claude,
            "claude",
            &json!({"harness":"codex","model":"default","effort":"default","provider":"zai","extra":"--verbose","yolo":true}),
            &[],
            &entry,
            None,
        )
        .unwrap();
        assert_eq!(
            changed.agent,
            json!({"harness":"claude","model":"default","effort":"default","extra":"","yolo":true})
        );

        let codex = info(vec![lo("codex", "codex", "gpt-5.5", "low")]);
        let same = start(
            &codex,
            "codex",
            &json!({"harness":"codex","model":"default","effort":"default","provider":"zai","extra":"--verbose","yolo":true}),
            &[],
            &entry,
            None,
        )
        .unwrap();
        assert_eq!(same.agent["provider"], "zai");
        assert_eq!(same.agent["extra"], "--verbose");
    }

    #[test]
    fn parsing_defaults_and_the_no_kit_boundary_matches_typescript() {
        let raw = json!({"loadouts":{"feature":{},"quick":{},"cx":{"harness":"codex"}},"defaults":{
            "loadout":"quick","machines":{"mac":"feature"},"repos":{"web-apps/clms":"feature","dev-tools/*":"none"}
        }});
        let parsed = parse_loadouts(&raw, Some(&kit()));
        assert!(parsed.errors.is_empty());
        assert_eq!(
            parsed.defaults.as_ref().unwrap().loadout.as_deref(),
            Some("quick")
        );
        assert_eq!(parsed.defaults.as_ref().unwrap().machines["mac"], "feature");
        assert_eq!(
            parsed.defaults.as_ref().unwrap().repos["dev-tools/*"],
            "none"
        );
        let no_kit = parse_loadouts(&json!({"loadouts":{"a":{}}}), None);
        assert_eq!(
            no_kit.errors,
            vec!["loadouts: kit.json did not parse, so no loadout can be checked"]
        );
        assert!(no_kit.loadouts.is_empty());
    }

    #[test]
    fn base_covers_a_skill_or_a_plugin_prefix() {
        assert!(base_covers(&["verify-build", "homelab:*"], "verify-build"));
        assert!(base_covers(&["homelab:*"], "homelab:tailchan"));
        assert!(!base_covers(&["homelab:*"], "homelab"));
        assert!(!base_covers(&["homelab:*"], "homelabx:a"));
    }

    #[test]
    fn skill_overrides_keep_base_and_repo_skills_and_disable_plugins_whole() {
        let got = skill_overrides_for(
            &["homelab:tailchan".into()],
            &["verify-build".into(), "homelab:*".into()],
            &mentions(),
        );
        assert_eq!(got.overrides["grill-me"], "off");
        assert_eq!(got.overrides["homelab:tailchan"], "on");
        assert_eq!(got.overrides["ripe"], "off");
        assert!(!got.plugins["superpowers@sp"]);
        assert_eq!(got.plugins_off, vec!["superpowers"]);
        assert_eq!(got.off, 3);

        let got = skill_overrides_for(
            &[],
            &[],
            &[
                plugin("foo:x", "foo@a", "skill"),
                plugin("foo:y", "foo@b", "skill"),
                plugin("foo:z", "foo@b", "skill"),
            ],
        );
        assert_eq!(got.plugins_off, vec!["foo"]);
        assert_eq!(got.off, 3);
    }

    #[test]
    fn skill_overrides_shadowed_repo_names_and_commands_are_not_turned_off() {
        assert_eq!(
            skill_overrides_for(
                &[],
                &[],
                &[
                    m("redeploy", "user", "skill", "claude"),
                    m("redeploy", "project", "skill", "claude")
                ]
            )
            .overrides,
            BTreeMap::new()
        );
        let got = skill_overrides_for(
            &[],
            &[],
            &[
                m("visual-plan", "user", "skill", "claude"),
                m("visual-plan", "user", "command", "claude"),
            ],
        );
        assert_eq!(got.overrides["visual-plan"], "off");
        let got = skill_overrides_for(
            &[],
            &[],
            &[
                plugin("vercel:deploy", "vercel@official", "command"),
                m("ripe", "user", "skill", "claude"),
            ],
        );
        assert!(!got.plugins.contains_key("vercel@official"));
        assert_eq!(got.off, 1);
    }

    #[test]
    fn default_selection_uses_repo_globs_machine_then_global_and_route_precedence() {
        let raw = json!({"loadouts":{"feature":{},"quick":{},"cx":{"harness":"codex"}},"defaults":{
            "loadout":"quick","machines":{"mac":"feature"},"repos":{"dev-tools/canopy":"cx","dev-tools/*":"feature","dev-*/*":"none","web-apps/*":"quick"}
        }});
        let info = parse_loadouts(&raw, Some(&kit()));
        let nofit = |_: &Loadout| None;
        assert_eq!(
            default_loadout(&info, Some("mac"), Some("dev-tools/canopy"), None, nofit)
                .name
                .as_deref(),
            Some("cx")
        );
        assert_eq!(
            default_loadout(&info, Some("mac"), Some("dev-tools/other"), None, nofit)
                .name
                .as_deref(),
            Some("feature")
        );
        assert_eq!(
            default_loadout(&info, Some("mac"), Some("games/x"), None, nofit)
                .name
                .as_deref(),
            Some("feature")
        );
        assert_eq!(
            default_loadout(&info, None, None, None, nofit)
                .name
                .as_deref(),
            Some("quick")
        );
        assert_eq!(
            default_loadout(&info, Some("mac"), Some("dev-stuff/x"), None, nofit)
                .from
                .as_deref(),
            Some("repo")
        );
        assert_eq!(
            default_loadout(&info, Some("mac"), Some("dev-stuff/x"), None, nofit).name,
            None
        );

        let skipped = default_loadout(&info, Some("mac"), Some("dev-tools/canopy"), None, |l| {
            (l.harness == "codex").then(|| "runs codex; plan, then build needs Claude Code".into())
        });
        assert_eq!(skipped.name.as_deref(), Some("feature"));
        assert_eq!(
            skipped.skipped,
            Some(vec![
                "repo dev-tools/canopy: cx runs codex; plan, then build needs Claude Code".into()
            ])
        );

        assert_eq!(route_beats_default(None, "default"), None);
        assert_eq!(route_beats_default(Some("builtin"), "default"), None);
        assert_eq!(route_beats_default(Some("repo"), "repo"), None);
        assert_eq!(
            route_beats_default(Some("repo-role"), "repo").as_deref(),
            Some("gives way to the repo's route for this role")
        );
        assert_eq!(
            route_beats_default(Some("explicit"), "repo").as_deref(),
            Some("gives way to the agent picked for this start")
        );
        assert_eq!(
            default_loadout(&info, Some("mac"), Some("games/x"), Some("repo"), nofit).name,
            None
        );
        assert_eq!(
            default_loadout(&info, Some("mac"), Some("games/x"), Some("default"), nofit)
                .name
                .as_deref(),
            Some("feature")
        );
    }

    #[test]
    fn repo_keys_and_defaults_keys_match_source_rules() {
        let unicode = map(&[("界*", "x"), ("*ab", "y")]);
        assert_eq!(repo_keys_for(&unicode, "界ab"), vec!["*ab", "界*"]);
        assert!(!glob_match("a*b", "a\rb"));

        let repos = map(&[
            ("a/*", "x"),
            ("a/b", "x"),
            ("*", "x"),
            ("a/b*", "x"),
            ("c/*", "x"),
        ]);
        assert_eq!(
            repo_keys_for(&repos, "a/b"),
            vec!["a/b", "a/b*", "a/*", "*"]
        );
        assert_eq!(
            defaults_key("dev-tools/canopy", "launch").as_deref(),
            Some("dev-tools/canopy")
        );
        assert_eq!(
            defaults_key("extra:web-apps/x", "extra").as_deref(),
            Some("web-apps/x")
        );
        assert_eq!(defaults_key("trees:canopy-1/b", "trees"), None);
        assert_eq!(defaults_key(".", "launch"), None);
    }

    #[test]
    fn start_planning_checks_skills_servers_and_carries_plugin_off_and_equip() {
        let mut docs = lo("docs", "claude", "haiku", "low");
        let mut homelab = lo("homelab-ops", "claude", "sonnet", "medium");
        homelab.skills = vec!["homelab:tailchan".into()];
        homelab.mcp = vec!["executor".into(), "wiki-memory".into()];
        let missing = Loadout {
            name: "needs-missing".into(),
            skills: vec!["nope:gone".into()],
            ..lo("needs-missing", "claude", "default", "default")
        };
        let mut codex = lo("codex-fast", "codex", "gpt-5.5", "low");
        let mut all = info(vec![docs.clone(), homelab.clone(), missing, codex.clone()]);
        all.base = vec!["verify-build".into(), "homelab:*".into()];
        let skills = mentions();
        assert_eq!(
            start(&all, "needs-missing", &agent(), &skills, &entry, None),
            Err("loadout needs-missing names nope:gone, which mini does not have".into())
        );
        let plan = start(&all, "docs", &agent(), &skills, &entry, None).unwrap();
        assert!(!plan.plugins["superpowers@sp"]);
        assert_eq!(plan.equip.plugins_off, Some(vec!["superpowers".into()]));
        assert_eq!(plan.equip.off, 3);
        let bad_entry = |name: &str| {
            if name == "executor" {
                Err("the kit does not put executor on mini".into())
            } else {
                entry(name)
            }
        };
        assert_eq!(
            start(&all, "homelab-ops", &agent(), &skills, &bad_entry, None),
            Err("loadout homelab-ops: the kit does not put executor on mini".into())
        );
        docs.provider = Some("local".into());
        all.loadouts[0] = docs;
        let refusal = |_: &str| Some("provider local is not on mini".into());
        assert_eq!(
            start(&all, "docs", &agent(), &skills, &entry, Some(&refusal)),
            Err("loadout docs: provider local is not on mini".into())
        );
        codex.provider = None;
    }

    #[test]
    fn harness_changes_drop_route_provider_and_extra() {
        let loadout = lo("codex-fast", "codex", "gpt-5.5", "low");
        let info = info(vec![loadout]);
        let routed = json!({"harness":"claude","model":"default","effort":"default","provider":"zai","yolo":true,"extra":"--verbose"});
        let plan = start(&info, "codex-fast", &routed, &[], &entry, None).unwrap();
        assert_eq!(
            plan.agent,
            json!({"harness":"codex","model":"gpt-5.5","effort":"low","yolo":true,"extra":""})
        );
        assert!(plan.overrides.is_empty());
        assert!(plan.plugins.is_empty());
        assert!(plan.servers.is_empty());
        assert_eq!(plan.equip.plugins_off, None);
    }

    #[test]
    fn card_and_run_equipment_enforce_harnesses_and_copy_lists() {
        let mut feature = lo("feature", "claude", "opus", "high");
        feature.note = "build a feature".into();
        feature.skills = vec!["grill-me".into()];
        feature.mcp = vec!["executor".into()];
        feature.canopy_tools = true;
        let cx = lo("cx", "codex", "gpt-5.5", "low");
        let info = info(vec![feature.clone(), cx]);
        let card = CardEquip {
            loadout: Some("feature".into()),
            model: Some("sonnet".into()),
            effort: None,
            skills: Some(vec!["unslop".into()]),
            mcp: None,
            provider: None,
        };
        let got = card_loadout(&card, &info).unwrap();
        assert_eq!(got.skills, vec!["unslop"]);
        assert_eq!(got.mcp, vec!["executor"]);
        assert!(!got.canopy_tools);
        assert_eq!(
            card_loadout(
                &CardEquip {
                    loadout: Some("cx".into()),
                    skills: Some(vec!["unslop".into()]),
                    ..Default::default()
                },
                &info
            ),
            Err("a codex loadout takes no skills or servers".into())
        );
        assert_eq!(
            card_loadout(
                &CardEquip {
                    loadout: Some("feature".into()),
                    mcp: Some(vec!["canopy".into()]),
                    ..Default::default()
                },
                &info
            ),
            Err("a card's worker never holds canopy's own server".into())
        );
        assert_eq!(
            card_loadout(
                &CardEquip {
                    loadout: Some("cx".into()),
                    model: Some("sonnet".into()),
                    ..Default::default()
                },
                &info
            ),
            Err("codex does not take sonnet".into())
        );
        let equip = RunEquip {
            loadout: "feature".into(),
            model: "sonnet".into(),
            effort: "high".into(),
            skills: vec!["unslop".into()],
            mcp: vec!["executor".into()],
            provider: None,
            from: None,
            off: 3,
            plugins_off: Some(vec!["kitplug".into()]),
        };
        let rebuilt = loadout_of_equip(&equip, "claude");
        assert_eq!(rebuilt.skills, vec!["unslop"]);
        assert!(!rebuilt.canopy_tools);
        let mut copy = rebuilt;
        copy.skills.push("more".into());
        assert_eq!(equip.skills, vec!["unslop"]);
    }

    #[test]
    fn provider_validation_settings_and_merges_match_precedence() {
        let raw = json!({"providers": {
            "local": {"machines":["mac"]},
            "gw": {"settings":{"env":{"ANTHROPIC_BASE_URL":"http://x"}}},
            "or": {"harness":"codex"}
        }, "loadouts":{"off":{"provider":"local"},"cx":{"harness":"codex","provider":"or"}}});
        let parsed = parse_loadouts(&raw, Some(&kit()));
        assert!(parsed.errors.is_empty());
        assert_eq!(parsed.loadouts[0].provider.as_deref(), Some("local"));
        assert_eq!(parsed.loadouts[1].provider.as_deref(), Some("or"));
        for (bad, why) in [
            (
                json!({"provider":"nope"}),
                "loadouts.a.provider: no provider nope in kit.json's providers",
            ),
            (
                json!({"provider":"or"}),
                "loadouts.a.provider: or is a codex provider; the loadout runs claude",
            ),
            (
                json!({"harness":"codex","provider":"gw"}),
                "loadouts.a.provider: gw is a claude provider; the loadout runs codex",
            ),
        ] {
            let got = parse_loadouts(
                &json!({"providers":raw["providers"].clone(),"loadouts":{"a":bad,"good":{}}}),
                Some(&kit()),
            );
            assert_eq!(got.errors, vec![why]);
            assert_eq!(names(&got), vec!["good"]);
        }
        let mut overrides = BTreeMap::new();
        overrides.insert("ripe".into(), "off".into());
        let mut plugins = BTreeMap::new();
        plugins.insert("b@m".into(), false);
        assert_eq!(
            merge_provider_settings(
                Some(&json!({"env":{"A":"1"},"skillOverrides":{"ripe":"on","x":"off"}})),
                &overrides,
                &BTreeMap::new()
            ),
            json!({"env":{"A":"1"},"skillOverrides":{"ripe":"off","x":"off"}})
        );
        assert_eq!(
            merge_provider_settings(None, &overrides, &BTreeMap::new()),
            json!({"skillOverrides":{"ripe":"off"}})
        );
        assert_eq!(
            merge_provider_settings(
                Some(&json!({"enabledPlugins":{"a@m":true,"b@m":true}})),
                &BTreeMap::new(),
                &plugins
            ),
            json!({"skillOverrides":{},"enabledPlugins":{"a@m":true,"b@m":false}})
        );
    }

    #[test]
    fn antigravity_loadouts_take_models_but_no_claude_equipment() {
        let parsed = parse_loadouts(
            &json!({"loadouts":{"google":{"harness":"antigravity","model":"gemini-pro","effort":"high"}}}),
            Some(&kit()),
        );
        assert!(parsed.errors.is_empty());
        assert_eq!(parsed.loadouts[0].harness, "antigravity");
        let bad = parse_loadouts(
            &json!({"loadouts":{"google":{"harness":"antigravity","skills":["review"],"mcp":["executor"]}}}),
            Some(&kit()),
        );
        assert_eq!(
            bad.errors,
            vec![
                "loadouts.google.skills: an Antigravity loadout takes no skills",
                "loadouts.google.mcp: an Antigravity loadout takes no servers"
            ]
        );
    }
}
