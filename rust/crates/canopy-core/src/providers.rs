//! Providers from kit.json (`src/core/providers.ts`, FR-069): the `providers`
//! block parsed, a Claude provider's settings resolved against a backend's
//! env, and the plan that keeps each backend's `providers/<id>.json` in step
//! with it. Pure.

use crate::harness::{PROVIDER_RE, is_harness};
use crate::jsjson::stringify_pretty;
use crate::kit::KitMachine;
use crate::pathx::{js_cmp, js_len};
use crate::secretfile::DOTENV_KEY;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

const FIELDS: [&str; 4] = ["note", "harness", "machines", "settings"];
static ENV_REF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\$\{env:([^}]*)\}$").unwrap());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderState {
    Ok,
    Hand,
    Drift,
    Missing,
    Unresolved,
    Refused,
    Declared,
    Off,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KitProvider {
    pub id: String,
    pub note: String,
    pub harness: String,
    pub machines: Option<Vec<String>>,
    pub settings: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderView {
    pub id: String,
    pub note: String,
    pub harness: String,
    pub machines: Option<Vec<String>>,
    pub central: bool,
    pub env_names: Vec<String>,
    pub keys: Vec<String>,
    pub state: ProviderState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopted: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvidersRecord {
    pub written: BTreeMap<String, String>,
    pub adopted: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ProviderAction {
    Write {
        id: String,
        text: String,
        hash: String,
    },
    Remove {
        id: String,
    },
    Forget {
        id: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParseProvidersResult {
    pub providers: Vec<KitProvider>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveProviderResult {
    Text(String),
    Unresolved(Vec<String>),
}

pub struct PlanProvidersInput<'a, H> {
    pub providers: &'a [KitProvider],
    pub machine: Option<&'a str>,
    pub container: bool,
    pub env: &'a BTreeMap<String, String>,
    pub files: &'a BTreeMap<String, String>,
    pub record: &'a ProvidersRecord,
    pub hash: H,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanProvidersResult {
    pub actions: Vec<ProviderAction>,
    pub views: Vec<ProviderView>,
}

fn refs_of(v: &Value, at: &str, names: &mut HashSet<String>, errors: &mut Vec<String>) {
    match v {
        Value::String(s) => {
            if let Some(caps) = ENV_REF.captures(s) {
                let name = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                if DOTENV_KEY.is_match(name) {
                    names.insert(name.to_string());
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
        Value::Array(arr) => {
            for (i, x) in arr.iter().enumerate() {
                refs_of(x, &format!("{at}[{i}]"), names, errors);
            }
        }
        Value::Object(obj) => {
            for (k, x) in obj {
                refs_of(x, &format!("{at}.{k}"), names, errors);
            }
        }
        _ => {}
    }
}

/// `envNamesOf()`: the env variables a provider's settings read, sorted.
pub fn env_names_of(p: &KitProvider) -> Vec<String> {
    let mut names = HashSet::new();
    if let Some(settings) = &p.settings {
        let val = Value::Object(settings.clone());
        refs_of(&val, "", &mut names, &mut Vec::new());
    }
    let mut out: Vec<String> = names.into_iter().collect();
    out.sort_by(|a, b| js_cmp(a, b));
    out
}

/// `parseProviders()`: kit.json's `providers` block.
pub fn parse_providers(raw: Option<&Value>, machines: &[KitMachine]) -> ParseProvidersResult {
    let mut errors = Vec::new();
    let Some(raw) = raw else {
        return ParseProvidersResult {
            providers: Vec::new(),
            errors,
        };
    };
    let Some(raw_obj) = raw.as_object() else {
        return ParseProvidersResult {
            providers: Vec::new(),
            errors: vec!["providers: an object of provider id to definition".into()],
        };
    };
    let mut providers = Vec::new();
    for (id, def) in raw_obj {
        let at = format!("providers.{id}");
        if !PROVIDER_RE.is_match(id) || id == "default" {
            errors.push(format!(
                "{at}: an id of letters, digits, _ and -, starting with a letter, and not default"
            ));
            continue;
        }
        let Some(def_obj) = def.as_object() else {
            errors.push(format!("{at}: not an object"));
            continue;
        };
        let before = errors.len();
        for k in def_obj.keys() {
            if !FIELDS.contains(&k.as_str()) {
                errors.push(format!("{at}.{k}: not a provider field"));
            }
        }
        let mut note = String::new();
        if let Some(n) = def_obj.get("note") {
            match n.as_str() {
                Some(s) if js_len(s) <= 200 => note = s.to_string(),
                _ => errors.push(format!("{at}.note: a line of at most 200 characters")),
            }
        }
        let mut harness = "claude".to_string();
        if let Some(h) = def_obj.get("harness") {
            match h.as_str() {
                Some(s) if is_harness(s) && s != "antigravity" => harness = s.to_string(),
                _ => errors.push(format!("{at}.harness: claude or codex")),
            }
        }
        let mut ms: Option<Vec<String>> = None;
        if let Some(raw_ms) = def_obj.get("machines") {
            let parsed = raw_ms.as_array().and_then(|arr| {
                arr.iter()
                    .map(|x| x.as_str().map(str::to_string))
                    .collect::<Option<Vec<String>>>()
            });
            match parsed {
                None => errors.push(format!("{at}.machines: a list of machine names")),
                Some(list) => {
                    if let Some(unknown) = list
                        .iter()
                        .find(|m| !machines.iter().any(|x| x.name == **m))
                    {
                        errors.push(format!(
                            "{at}.machines: names {unknown}, which machines does not declare"
                        ));
                    } else {
                        ms = Some(list);
                    }
                }
            }
        }
        let mut settings: Option<Map<String, Value>> = None;
        if let Some(raw_s) = def_obj.get("settings") {
            if harness != "claude" {
                errors.push(format!(
                    "{at}.settings: a codex provider lives in codex's own config.toml, so it takes no settings"
                ));
            } else if let Some(s_obj) = raw_s.as_object() {
                refs_of(
                    raw_s,
                    &format!("{at}.settings"),
                    &mut HashSet::new(),
                    &mut errors,
                );
                settings = Some(s_obj.clone());
            } else {
                errors.push(format!("{at}.settings: a Claude Code settings object"));
            }
        }
        if errors.len() == before {
            providers.push(KitProvider {
                id: id.clone(),
                note,
                harness,
                machines: ms,
                settings,
            });
        }
    }
    ParseProvidersResult { providers, errors }
}

/// `providerHere()`: whether a provider is for this backend.
pub fn provider_here(machines: Option<&[String]>, machine: Option<&str>) -> bool {
    match machines {
        None => true,
        Some(ms) => machine.is_some_and(|m| ms.iter().any(|x| x == m)),
    }
}

fn fill_value(v: &Value, env: &BTreeMap<String, String>) -> Value {
    match v {
        Value::String(s) => {
            if let Some(caps) = ENV_REF.captures(s) {
                let name = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                Value::String(env.get(name).cloned().unwrap_or_default())
            } else {
                Value::String(s.clone())
            }
        }
        Value::Array(arr) => Value::Array(arr.iter().map(|x| fill_value(x, env)).collect()),
        Value::Object(obj) => {
            let mut out = Map::new();
            for (k, x) in obj {
                out.insert(k.clone(), fill_value(x, env));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// `resolveProvider()`.
pub fn resolve_provider(p: &KitProvider, env: &BTreeMap<String, String>) -> ResolveProviderResult {
    let Some(settings) = &p.settings else {
        return ResolveProviderResult::Unresolved(Vec::new());
    };
    let missing: Vec<String> = env_names_of(p)
        .into_iter()
        .filter(|n| env.get(n).is_none_or(String::is_empty))
        .collect();
    if !missing.is_empty() {
        return ResolveProviderResult::Unresolved(missing);
    }
    let filled = fill_value(&Value::Object(settings.clone()), env);
    ResolveProviderResult::Text(format!("{}\n", stringify_pretty(&filled)))
}

/// `parseProvidersRecord()`: lenient read of a providers record off disk.
pub fn parse_providers_record(v: Option<&Value>) -> ProvidersRecord {
    let Some(obj) = v.and_then(Value::as_object) else {
        return ProvidersRecord::default();
    };
    let mut written = BTreeMap::new();
    if let Some(w) = obj.get("written").and_then(Value::as_object) {
        for (id, h) in w {
            if PROVIDER_RE.is_match(id)
                && let Some(hs) = h.as_str()
            {
                written.insert(id.clone(), hs.to_string());
            }
        }
    }
    let adopted = obj
        .get("adopted")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str())
                .filter(|s| PROVIDER_RE.is_match(s))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    ProvidersRecord { written, adopted }
}

/// `planProviders()`: plan a backend's providers folder against kit.json.
pub fn plan_providers<H: Fn(&str) -> String>(o: PlanProvidersInput<'_, H>) -> PlanProvidersResult {
    let mut actions = Vec::new();
    let mut views = Vec::new();
    let mut kept: HashSet<String> = HashSet::new();

    for p in o.providers {
        let env_names = env_names_of(p);
        let keys: Vec<String> = match &p.settings {
            None => Vec::new(),
            Some(s) => {
                let mut ks: Vec<String> = s.keys().cloned().collect();
                if let Some(env_obj) = s.get("env").and_then(Value::as_object) {
                    ks.extend(env_obj.keys().map(|k| format!("env.{k}")));
                }
                ks
            }
        };
        let adopted = if o.record.adopted.contains(&p.id) {
            Some(true)
        } else {
            None
        };
        let push_view =
            |views: &mut Vec<ProviderView>, state: ProviderState, why: Option<String>| {
                let why = why.filter(|w| !w.is_empty());
                views.push(ProviderView {
                    id: p.id.clone(),
                    note: p.note.clone(),
                    harness: p.harness.clone(),
                    machines: p.machines.clone(),
                    central: p.settings.is_some(),
                    env_names: env_names.clone(),
                    keys: keys.clone(),
                    state,
                    why,
                    adopted,
                });
            };
        let have = o.files.get(&p.id).map(String::as_str);
        let ours = o.record.written.get(&p.id).map(String::as_str);
        if !provider_here(p.machines.as_deref(), o.machine) {
            if p.harness == "claude" && have.is_some() && have != ours {
                views.push(ProviderView {
                    id: p.id.clone(),
                    note: p.note.clone(),
                    harness: p.harness.clone(),
                    machines: p.machines.clone(),
                    central: false,
                    env_names,
                    keys,
                    state: ProviderState::Hand,
                    why: Some(format!(
                        "kit.json's {} is for {}; this machine keeps its own providers/{}.json",
                        p.id,
                        p.machines.as_deref().unwrap_or(&[]).join(", "),
                        p.id
                    )),
                    adopted: None,
                });
            } else {
                push_view(&mut views, ProviderState::Off, None);
            }
            continue;
        }
        if p.harness == "codex" {
            push_view(
                &mut views,
                ProviderState::Declared,
                Some("a model_providers entry in codex's own config.toml".into()),
            );
            continue;
        }
        if p.settings.is_none() {
            let goes = have.is_some() && ours.is_some() && have == ours;
            if have.is_none() || goes {
                push_view(
                    &mut views,
                    ProviderState::Missing,
                    Some(format!(
                        "declared without settings, and this machine has no providers/{}.json",
                        p.id
                    )),
                );
            } else {
                push_view(
                    &mut views,
                    ProviderState::Hand,
                    Some("this machine keeps its own file".into()),
                );
            }
            continue;
        }
        if have.is_some() && ours.is_none() {
            push_view(
                &mut views,
                ProviderState::Hand,
                Some(format!(
                    "this machine keeps its own providers/{}.json; adopt to use kit.json's",
                    p.id
                )),
            );
            continue;
        }
        if have.is_some() && ours.is_some() && have != ours {
            kept.insert(p.id.clone());
            push_view(
                &mut views,
                ProviderState::Drift,
                Some(format!(
                    "providers/{}.json changed since the kit wrote it; remove it to let the kit write it again",
                    p.id
                )),
            );
            continue;
        }
        if o.container && !env_names.is_empty() {
            kept.insert(p.id.clone());
            push_view(
                &mut views,
                ProviderState::Refused,
                Some(format!(
                    "reads {} from the env, and this backend's config is on the volume the shells read",
                    env_names.join(", ")
                )),
            );
            continue;
        }
        match resolve_provider(p, o.env) {
            ResolveProviderResult::Unresolved(missing) => {
                kept.insert(p.id.clone());
                push_view(
                    &mut views,
                    ProviderState::Unresolved,
                    Some(format!(
                        "the backend's env does not set {}",
                        missing.join(", ")
                    )),
                );
                continue;
            }
            ResolveProviderResult::Text(text) => {
                let hash = (o.hash)(&text);
                kept.insert(p.id.clone());
                if have != Some(hash.as_str()) {
                    actions.push(ProviderAction::Write {
                        id: p.id.clone(),
                        text,
                        hash,
                    });
                }
                push_view(&mut views, ProviderState::Ok, None);
            }
        }
    }

    for (id, h) in &o.record.written {
        if kept.contains(id) {
            continue;
        }
        let have = o.files.get(id).map(String::as_str);
        if have.is_none() || have != Some(h.as_str()) {
            actions.push(ProviderAction::Forget { id: id.clone() });
        } else {
            actions.push(ProviderAction::Remove { id: id.clone() });
        }
    }

    PlanProvidersResult { actions, views }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn machines() -> Vec<KitMachine> {
        vec![
            KitMachine {
                name: "mac".into(),
                backend: Some("mac".into()),
                ssh: None,
                via: None,
                dev: None,
                commits: None,
            },
            KitMachine {
                name: "mini".into(),
                backend: Some("mini".into()),
                ssh: None,
                via: None,
                dev: None,
                commits: None,
            },
        ]
    }

    fn hash(t: &str) -> String {
        let prefix: String = t.chars().take(40).collect();
        format!("h{}:{prefix}", t.len())
    }

    fn gw() -> KitProvider {
        KitProvider {
            id: "gw".into(),
            note: String::new(),
            harness: "claude".into(),
            machines: None,
            settings: Some(
                json!({ "env": { "URL": "http://x", "TOKEN": "${env:GW_TOKEN}" }, "model": "opus" })
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        }
    }

    fn gw_text() -> String {
        match resolve_provider(&gw(), &BTreeMap::from([("GW_TOKEN".into(), "t".into())])) {
            ResolveProviderResult::Text(t) => t,
            ResolveProviderResult::Unresolved(_) => panic!("expected resolved"),
        }
    }

    #[test]
    fn no_block_is_no_providers_and_no_errors() {
        let got = parse_providers(None, &machines());
        assert_eq!(got.providers, vec![]);
        assert_eq!(got.errors, Vec::<String>::new());
    }

    #[test]
    fn provider_parses_with_defaults_and_env_refs() {
        let raw = json!({
            "local": { "note": "llama", "machines": ["mac"] },
            "gw": { "settings": { "env": { "ANTHROPIC_BASE_URL": "http://x:4000", "ANTHROPIC_AUTH_TOKEN": "${env:GW_TOKEN}" } } },
            "or": { "harness": "codex" },
        });
        let got = parse_providers(Some(&raw), &machines());
        assert_eq!(got.errors, Vec::<String>::new());
        assert_eq!(
            got.providers,
            vec![
                KitProvider {
                    id: "local".into(),
                    note: "llama".into(),
                    harness: "claude".into(),
                    machines: Some(vec!["mac".into()]),
                    settings: None,
                },
                KitProvider {
                    id: "gw".into(),
                    note: String::new(),
                    harness: "claude".into(),
                    machines: None,
                    settings: Some(
                        json!({ "env": { "ANTHROPIC_BASE_URL": "http://x:4000", "ANTHROPIC_AUTH_TOKEN": "${env:GW_TOKEN}" } })
                            .as_object()
                            .unwrap()
                            .clone()
                    ),
                },
                KitProvider {
                    id: "or".into(),
                    note: String::new(),
                    harness: "codex".into(),
                    machines: None,
                    settings: None,
                },
            ]
        );
        assert_eq!(env_names_of(&got.providers[1]), vec!["GW_TOKEN"]);
    }

    #[test]
    fn invalid_providers_refused_and_only_that_provider_goes() {
        let cases: Vec<(Value, &str)> = vec![
            (
                json!({ "1bad": {} }),
                "providers.1bad: an id of letters, digits, _ and -, starting with a letter, and not default",
            ),
            (
                json!({ "default": {} }),
                "providers.default: an id of letters, digits, _ and -, starting with a letter, and not default",
            ),
            (json!({ "a": "x" }), "providers.a: not an object"),
            (
                json!({ "a": { "env": {} } }),
                "providers.a.env: not a provider field",
            ),
            (
                json!({ "a": { "harness": "gpt" } }),
                "providers.a.harness: claude or codex",
            ),
            (
                json!({ "a": { "machines": ["desk"] } }),
                "providers.a.machines: names desk, which machines does not declare",
            ),
            (
                json!({ "a": { "machines": "mac" } }),
                "providers.a.machines: a list of machine names",
            ),
            (
                json!({ "a": { "harness": "codex", "settings": {} } }),
                "providers.a.settings: a codex provider lives in codex's own config.toml, so it takes no settings",
            ),
            (
                json!({ "a": { "settings": [] } }),
                "providers.a.settings: a Claude Code settings object",
            ),
            (
                json!({ "a": { "settings": { "env": { "T": "${secret:gw}" } } } }),
                "providers.a.settings.env.T: a secret is not taken here yet; read it from the backend's env with ${env:NAME}",
            ),
            (
                json!({ "a": { "settings": { "env": { "T": "Bearer ${env:X}" } } } }),
                "providers.a.settings.env.T: holds ${ that is not one whole ${env:NAME}",
            ),
            (
                json!({ "a": { "settings": { "env": { "T": "${env:1x}" } } } }),
                "providers.a.settings.env.T: ${env:1x} is not a variable name",
            ),
        ];
        let ms = machines();
        for (mut bad, why) in cases {
            bad.as_object_mut()
                .unwrap()
                .insert("good".into(), json!({}));
            let got = parse_providers(Some(&bad), &ms);
            assert_eq!(got.errors, vec![why]);
            assert_eq!(
                got.providers
                    .iter()
                    .map(|p| p.id.as_str())
                    .collect::<Vec<_>>(),
                vec!["good"]
            );
        }
    }

    #[test]
    fn non_object_block_is_one_error() {
        let got = parse_providers(Some(&json!([])), &machines());
        assert_eq!(got.providers, vec![]);
        assert_eq!(
            got.errors,
            vec!["providers: an object of provider id to definition"]
        );
    }

    #[test]
    fn provider_here_matches_machine_or_none() {
        assert!(provider_here(None, None));
        let mac = vec!["mac".to_string()];
        assert!(provider_here(Some(&mac), Some("mac")));
        assert!(!provider_here(Some(&mac), Some("mini")));
        assert!(!provider_here(Some(&mac), None));
    }

    #[test]
    fn resolving_reads_env_or_names_missing() {
        assert_eq!(
            resolve_provider(&gw(), &BTreeMap::new()),
            ResolveProviderResult::Unresolved(vec!["GW_TOKEN".into()])
        );
        assert_eq!(
            resolve_provider(&gw(), &BTreeMap::from([("GW_TOKEN".into(), String::new())])),
            ResolveProviderResult::Unresolved(vec!["GW_TOKEN".into()])
        );
        let got = resolve_provider(&gw(), &BTreeMap::from([("GW_TOKEN".into(), "t0k".into())]));
        let ResolveProviderResult::Text(text) = got else {
            panic!("expected text");
        };
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            json!({ "env": { "URL": "http://x", "TOKEN": "t0k" }, "model": "opus" })
        );
    }

    #[test]
    fn plan_central_provider_write_in_step_out_of_step() {
        let ps = vec![gw()];
        let env = BTreeMap::from([("GW_TOKEN".into(), "t".into())]);
        let empty = ProvidersRecord::default();
        let files = BTreeMap::new();
        let got = plan_providers(PlanProvidersInput {
            providers: &ps,
            machine: Some("mac"),
            container: false,
            env: &env,
            files: &files,
            record: &empty,
            hash,
        });
        let t = gw_text();
        assert_eq!(
            got.actions,
            vec![ProviderAction::Write {
                id: "gw".into(),
                text: t.clone(),
                hash: hash(&t),
            }]
        );
        let v = &got.views[0];
        assert_eq!(v.id, "gw");
        assert_eq!(v.state, ProviderState::Ok);
        assert!(v.central);
        assert_eq!(v.env_names, vec!["GW_TOKEN"]);
        assert_eq!(v.keys, vec!["env", "model", "env.URL", "env.TOKEN"]);

        // in step
        let h = hash(&t);
        let in_step_files = BTreeMap::from([("gw".into(), h.clone())]);
        let in_step_rec = ProvidersRecord {
            written: BTreeMap::from([("gw".into(), h)]),
            adopted: vec![],
        };
        let got = plan_providers(PlanProvidersInput {
            providers: &ps,
            machine: Some("mac"),
            container: false,
            env: &env,
            files: &in_step_files,
            record: &in_step_rec,
            hash,
        });
        assert_eq!(got.actions, vec![]);

        // out of step
        let old = "h2:{}";
        let old_files = BTreeMap::from([("gw".into(), old.into())]);
        let old_rec = ProvidersRecord {
            written: BTreeMap::from([("gw".into(), old.into())]),
            adopted: vec![],
        };
        let got = plan_providers(PlanProvidersInput {
            providers: &ps,
            machine: Some("mac"),
            container: false,
            env: &env,
            files: &old_files,
            record: &old_rec,
            hash,
        });
        assert_eq!(
            got.actions,
            vec![ProviderAction::Write {
                id: "gw".into(),
                text: t.clone(),
                hash: hash(&t),
            }]
        );
    }

    #[test]
    fn plan_hand_drift_unresolved_and_container() {
        let ps = vec![gw()];
        let env = BTreeMap::from([("GW_TOKEN".into(), "t".into())]);
        let empty = ProvidersRecord::default();

        // hand
        let hand_files = BTreeMap::from([("gw".into(), "mine".into())]);
        let got = plan_providers(PlanProvidersInput {
            providers: &ps,
            machine: Some("mac"),
            container: false,
            env: &env,
            files: &hand_files,
            record: &empty,
            hash,
        });
        assert_eq!(got.actions, vec![]);
        assert_eq!(got.views[0].state, ProviderState::Hand);

        // drift
        let edited_files = BTreeMap::from([("gw".into(), "edited".into())]);
        let kit_rec = ProvidersRecord {
            written: BTreeMap::from([("gw".into(), "kit".into())]),
            adopted: vec![],
        };
        let got = plan_providers(PlanProvidersInput {
            providers: &ps,
            machine: Some("mac"),
            container: false,
            env: &env,
            files: &edited_files,
            record: &kit_rec,
            hash,
        });
        assert_eq!(got.actions, vec![]);
        assert_eq!(got.views[0].state, ProviderState::Drift);

        // unresolved
        let no_env = BTreeMap::new();
        let no_files = BTreeMap::new();
        let got = plan_providers(PlanProvidersInput {
            providers: &ps,
            machine: Some("mac"),
            container: false,
            env: &no_env,
            files: &no_files,
            record: &empty,
            hash,
        });
        assert_eq!(got.actions, vec![]);
        assert_eq!(got.views[0].state, ProviderState::Unresolved);
        assert_eq!(
            got.views[0].why.as_deref(),
            Some("the backend's env does not set GW_TOKEN")
        );

        // container refuses env ref and keeps written file
        let kit_files = BTreeMap::from([("gw".into(), "kit".into())]);
        let got = plan_providers(PlanProvidersInput {
            providers: &ps,
            machine: Some("mac"),
            container: true,
            env: &env,
            files: &kit_files,
            record: &kit_rec,
            hash,
        });
        assert_eq!(got.actions, vec![]);
        assert_eq!(got.views[0].state, ProviderState::Refused);

        // literal settings fine in container
        let mut lit = gw();
        lit.settings = Some(
            json!({ "env": { "URL": "http://x" } })
                .as_object()
                .unwrap()
                .clone(),
        );
        let got = plan_providers(PlanProvidersInput {
            providers: &[lit],
            machine: Some("mac"),
            container: true,
            env: &env,
            files: &no_files,
            record: &empty,
            hash,
        });
        assert_eq!(got.views[0].state, ProviderState::Ok);
    }

    #[test]
    fn plan_other_machine_hand_beats_far_gone_declared_codex_and_adopted() {
        let env = BTreeMap::from([("GW_TOKEN".into(), "t".into())]);
        let empty = ProvidersRecord::default();
        let no_files = BTreeMap::new();

        // another machine -> off, kit file removed
        let mut far = gw();
        far.machines = Some(vec!["mini".into()]);
        let kit_files = BTreeMap::from([("gw".into(), "kit".into())]);
        let kit_rec = ProvidersRecord {
            written: BTreeMap::from([("gw".into(), "kit".into())]),
            adopted: vec![],
        };
        let got = plan_providers(PlanProvidersInput {
            providers: std::slice::from_ref(&far),
            machine: Some("mac"),
            container: false,
            env: &env,
            files: &kit_files,
            record: &kit_rec,
            hash,
        });
        assert_eq!(got.views[0].state, ProviderState::Off);
        assert_eq!(
            got.actions,
            vec![ProviderAction::Remove { id: "gw".into() }]
        );

        // FR-083: this machine's own file beats kit.json provider for other machines
        let own_files = BTreeMap::from([("gw".into(), "mine".into())]);
        let own = plan_providers(PlanProvidersInput {
            providers: std::slice::from_ref(&far),
            machine: Some("mac"),
            container: false,
            env: &env,
            files: &own_files,
            record: &empty,
            hash,
        });
        assert_eq!(own.views[0].state, ProviderState::Hand);
        assert!(!own.views[0].central);
        assert_eq!(
            own.views[0].why.as_deref(),
            Some("kit.json's gw is for mini; this machine keeps its own providers/gw.json")
        );
        assert_eq!(own.actions, vec![]);

        let edited_files = BTreeMap::from([("gw".into(), "edited".into())]);
        let changed = plan_providers(PlanProvidersInput {
            providers: std::slice::from_ref(&far),
            machine: Some("mac"),
            container: false,
            env: &env,
            files: &edited_files,
            record: &kit_rec,
            hash,
        });
        assert_eq!(changed.views[0].state, ProviderState::Hand);
        assert_eq!(
            changed.actions,
            vec![ProviderAction::Forget { id: "gw".into() }]
        );

        // codex far -> off even with file
        let mut far_codex = far;
        far_codex.harness = "codex".into();
        let got = plan_providers(PlanProvidersInput {
            providers: &[far_codex],
            machine: Some("mac"),
            container: false,
            env: &env,
            files: &own_files,
            record: &empty,
            hash,
        });
        assert_eq!(got.views[0].state, ProviderState::Off);

        // provider gone from kit.json
        assert_eq!(
            plan_providers(PlanProvidersInput {
                providers: &[],
                machine: Some("mac"),
                container: false,
                env: &env,
                files: &kit_files,
                record: &kit_rec,
                hash,
            })
            .actions,
            vec![ProviderAction::Remove { id: "gw".into() }]
        );
        assert_eq!(
            plan_providers(PlanProvidersInput {
                providers: &[],
                machine: Some("mac"),
                container: false,
                env: &env,
                files: &edited_files,
                record: &kit_rec,
                hash,
            })
            .actions,
            vec![ProviderAction::Forget { id: "gw".into() }]
        );
        assert_eq!(
            plan_providers(PlanProvidersInput {
                providers: &[],
                machine: Some("mac"),
                container: false,
                env: &env,
                files: &no_files,
                record: &kit_rec,
                hash,
            })
            .actions,
            vec![ProviderAction::Forget { id: "gw".into() }]
        );

        // declared without settings
        let local = KitProvider {
            id: "local".into(),
            note: String::new(),
            harness: "claude".into(),
            machines: Some(vec!["mac".into()]),
            settings: None,
        };
        let local_files = BTreeMap::from([("local".into(), "x".into())]);
        assert_eq!(
            plan_providers(PlanProvidersInput {
                providers: std::slice::from_ref(&local),
                machine: Some("mac"),
                container: false,
                env: &env,
                files: &local_files,
                record: &empty,
                hash,
            })
            .views[0]
                .state,
            ProviderState::Hand
        );
        assert_eq!(
            plan_providers(PlanProvidersInput {
                providers: std::slice::from_ref(&local),
                machine: Some("mac"),
                container: false,
                env: &env,
                files: &no_files,
                record: &empty,
                hash,
            })
            .views[0]
                .state,
            ProviderState::Missing
        );
        let local_kit_files = BTreeMap::from([("local".into(), "kit".into())]);
        let local_kit_rec = ProvidersRecord {
            written: BTreeMap::from([("local".into(), "kit".into())]),
            adopted: vec![],
        };
        let got = plan_providers(PlanProvidersInput {
            providers: &[local],
            machine: Some("mac"),
            container: false,
            env: &env,
            files: &local_kit_files,
            record: &local_kit_rec,
            hash,
        });
        assert_eq!(got.views[0].state, ProviderState::Missing);
        assert_eq!(
            got.actions,
            vec![ProviderAction::Remove { id: "local".into() }]
        );

        // codex provider is declared only
        let or = KitProvider {
            id: "or".into(),
            note: String::new(),
            harness: "codex".into(),
            machines: None,
            settings: None,
        };
        let got = plan_providers(PlanProvidersInput {
            providers: &[or],
            machine: Some("mac"),
            container: false,
            env: &env,
            files: &no_files,
            record: &empty,
            hash,
        });
        assert_eq!(got.actions, vec![]);
        assert_eq!(got.views[0].state, ProviderState::Declared);

        // adopted provider says so
        let adopted_rec = ProvidersRecord {
            written: BTreeMap::new(),
            adopted: vec!["gw".into()],
        };
        let got = plan_providers(PlanProvidersInput {
            providers: &[gw()],
            machine: Some("mac"),
            container: false,
            env: &env,
            files: &no_files,
            record: &adopted_rec,
            hash,
        });
        assert_eq!(got.views[0].adopted, Some(true));
    }

    #[test]
    fn record_reads_leniently() {
        assert_eq!(
            parse_providers_record(Some(&Value::Null)),
            ProvidersRecord::default()
        );
        let raw = json!({
            "written": { "gw": "h", "../x": "h", "n": 1 },
            "adopted": ["gw", 2, "../y"]
        });
        assert_eq!(
            parse_providers_record(Some(&raw)),
            ProvidersRecord {
                written: BTreeMap::from([("gw".into(), "h".into())]),
                adopted: vec!["gw".into()],
            }
        );
    }
}
