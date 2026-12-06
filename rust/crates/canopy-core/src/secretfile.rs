//! The secret store's file (`src/core/secretfile.ts`,
//! docs/superpowers/specs/2026-10-14-secrets-design.md): its shape, its
//! canonical form, the ed25519 signature over that form, which machines
//! each value is sealed to, and what is wrong with a file that parses.
//!
//! The metadata helpers describe which sinks, servers and compose projects
//! depend on each secret. The signed values stay in the store.
//!
//! An object's keys keep the order JavaScript gives them (`Obj`): the
//! file's own order, array-index keys first, which is the order a
//! recovery walks the secrets and so the order its first refusal comes in.
//! A name check that reads `name in keys` also takes the names every
//! JavaScript object has (`constructor`, `toString`), as the TypeScript's
//! `in` does. A file JavaScript reads that serde_json cannot hold (a lone
//! surrogate escape) is refused as one this port cannot read.

use crate::js::number_string;
use crate::secretcrypt::{AGE_HEAD, SigningKey, atob, verify};
use base64::Engine as _;
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::LazyLock;

pub const STACKS_ROOT: &str = "/opt/stacks";
pub const NO_RESTART: &str = "none";

pub fn now_stamp(ms: Option<f64>) -> Result<String, &'static str> {
    crate::js::iso_string(ms.unwrap_or_else(|| crate::types::now_ms() as f64)).ok_or("Invalid Date")
}

pub mod metadata;
pub use metadata::{
    SecretImpact, SecretImpactServer, SecretImpactSink, SecretMeta, SecretStack, format_of,
    impact_of, impact_of_with, is_server_sink, join_list, meta_list, meta_list_with, meta_of,
    meta_of_with, reach_list, reach_refusal, reach_text, set_stack, stack_for,
};

fn re(s: &str) -> Regex {
    Regex::new(s).expect("a fixed pattern")
}

/// a letter first, so no name is an integer-like key that JSON reorders
pub static SECRET_NAME: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z][A-Za-z0-9_.-]{0,99}$"));
pub static SINK_ID: LazyLock<Regex> = LazyLock::new(|| re(r"^[a-z][a-z0-9-]{0,62}$"));
pub static MACHINE: LazyLock<Regex> = LazyLock::new(|| re(r"^[a-z][a-z0-9-]{0,29}$"));
pub static DOTENV_KEY: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z_][A-Za-z0-9_]{0,127}$"));
pub static JSON_PATH: LazyLock<Regex> =
    LazyLock::new(|| re(r"^[A-Za-z_][A-Za-z0-9_-]*(\.[A-Za-z_][A-Za-z0-9_-]*){0,15}$"));
/// the server part of an `mcp:<server>#<hash>` entry, and the hash part
pub const MCP_SERVER_SRC: &str = "[a-z0-9][a-z0-9._-]{0,63}";
pub const HASH_SRC: &str = "[0-9a-f]{64}";
pub static ALLOW: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        "^(sink:[a-z][a-z0-9-]{{0,62}}|mcp:{MCP_SERVER_SRC}#{HASH_SRC})$"
    ))
});
static MCP_ALLOW: LazyLock<Regex> =
    LazyLock::new(|| re(&format!("^mcp:({MCP_SERVER_SRC})#({HASH_SRC})$")));
/// a kit MCP server that may hold secrets: its sink ids must pass SINK_ID
pub const MCP_SERVER_STRICT_SRC: &str = "[a-z][a-z0-9-]{0,31}";
pub static MCP_SERVER: LazyLock<Regex> =
    LazyLock::new(|| re(&format!("^{MCP_SERVER_STRICT_SRC}$")));
/// an http header a secret can fill; also a one-segment JSON_PATH
pub static HEADER_NAME: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z][A-Za-z0-9-]{0,63}$"));
/// an X25519 recipient; a post-quantum one is longer and not taken yet
pub static AGE_RECIPIENT: LazyLock<Regex> = LazyLock::new(|| re(r"^age1[02-9ac-hj-np-z]{58}$"));
static STAMP: LazyLock<Regex> =
    LazyLock::new(|| re(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]{3})?Z$"));
/// a compose project name; also what a sink's `restart` may be
pub static PROJECT: LazyLock<Regex> = LazyLock::new(|| re(r"^[a-z0-9][a-z0-9_-]{0,63}$"));

/// A JavaScript object's own keys and values, in the order it gives them.
pub type Obj<T> = Vec<(String, T)>;

pub fn get<'a, T>(o: &'a Obj<T>, key: &str) -> Option<&'a T> {
    o.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn set<T>(o: &mut Obj<T>, key: &str, value: T) {
    match o.iter_mut().find(|(k, _)| k == key) {
        Some(slot) => slot.1 = value,
        None => o.push((key.to_string(), value)),
    }
}

/// The names `name in {}` is true of in JavaScript: Object.prototype's.
const PROTO: [&str; 12] = [
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
    "__proto__",
    "constructor",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toLocaleString",
    "toString",
    "valueOf",
];

/// `key in o` for an object literal.
fn js_in<T>(o: &Obj<T>, key: &str) -> bool {
    get(o, key).is_some() || PROTO.contains(&key)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretEntry {
    pub description: String,
    pub tags: Vec<String>,
    pub created: String,
    pub rotated: String,
    pub to: Vec<String>,
    pub allow: Vec<String>,
    /// armored age, sealed to `to`
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SinkDef {
    pub machine: String,
    pub path: String,
    pub format: String,
    pub keys: Obj<String>,
    /// the compose project a write restarts, or "none"
    pub restart: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretSignature {
    pub by: String,
    pub sig: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretFile {
    /// raised by one at every signed write
    pub seq: u64,
    /// machine name to age recipient; `mini` and `breakglass` always
    pub keys: Obj<String>,
    pub secrets: Obj<SecretEntry>,
    pub sinks: Obj<SinkDef>,
    /// None only in memory, between a change and its signing
    pub signature: Option<SecretSignature>,
}

/// `emptyFile()`.
pub fn empty_file(keys: &[(&str, &str)]) -> SecretFile {
    SecretFile {
        seq: 0,
        keys: keys
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        secrets: vec![],
        sinks: vec![],
        signature: None,
    }
}

fn strs(xs: &[String]) -> Value {
    Value::Array(xs.iter().map(|s| Value::String(s.clone())).collect())
}

fn obj_strs(o: &Obj<String>) -> Value {
    Value::Object(
        o.iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect(),
    )
}

impl SecretEntry {
    pub fn to_value(&self) -> Value {
        let mut m = Map::new();
        m.insert("description".into(), self.description.clone().into());
        m.insert("tags".into(), strs(&self.tags));
        m.insert("created".into(), self.created.clone().into());
        m.insert("rotated".into(), self.rotated.clone().into());
        m.insert("to".into(), strs(&self.to));
        m.insert("allow".into(), strs(&self.allow));
        m.insert("value".into(), self.value.clone().into());
        Value::Object(m)
    }
}

impl SinkDef {
    pub fn to_value(&self) -> Value {
        let mut m = Map::new();
        m.insert("machine".into(), self.machine.clone().into());
        m.insert("path".into(), self.path.clone().into());
        m.insert("format".into(), self.format.clone().into());
        m.insert("keys".into(), obj_strs(&self.keys));
        if let Some(r) = &self.restart {
            m.insert("restart".into(), r.clone().into());
        }
        Value::Object(m)
    }
}

impl SecretFile {
    /// The file as a JSON value, in the TypeScript's key order.
    pub fn to_value(&self) -> Value {
        let mut m = Map::new();
        m.insert("version".into(), 1.into());
        m.insert("seq".into(), self.seq.into());
        m.insert("keys".into(), obj_strs(&self.keys));
        m.insert(
            "secrets".into(),
            Value::Object(
                self.secrets
                    .iter()
                    .map(|(k, e)| (k.clone(), e.to_value()))
                    .collect(),
            ),
        );
        m.insert(
            "sinks".into(),
            Value::Object(
                self.sinks
                    .iter()
                    .map(|(k, s)| (k.clone(), s.to_value()))
                    .collect(),
            ),
        );
        m.insert(
            "signature".into(),
            match &self.signature {
                None => Value::Null,
                Some(s) => serde_json::json!({ "by": s.by, "alg": "ed25519", "sig": s.sig }),
            },
        );
        Value::Object(m)
    }
}

/// `canonical()`: sorted keys at every depth, no whitespace.
pub fn canonical(v: &Value) -> String {
    match v {
        Value::Null | Value::Bool(_) | Value::String(_) => {
            serde_json::to_string(v).unwrap_or_default()
        }
        Value::Number(n) => number_string(n.as_f64().unwrap_or(f64::NAN)),
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(canonical).collect::<Vec<_>>().join(",")
        ),
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort_by(|a, b| crate::pathx::js_cmp(a, b));
            let parts: Vec<String> = keys
                .iter()
                .map(|k| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(k).unwrap_or_default(),
                        canonical(&o[k.as_str()])
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

/// What the signature covers: everything but the signature.
fn signed_bytes(f: &SecretFile) -> Vec<u8> {
    let mut v = f.to_value();
    if let Value::Object(m) = &mut v {
        m.remove("signature");
    }
    canonical(&v).into_bytes()
}

/// `serializeFile()`: the file as written to disk, canonical order, two
/// spaces, a newline at the end, so a diff in Forgejo reads line by line.
pub fn serialize_file(f: &SecretFile) -> String {
    let back: Value = serde_json::from_str(&canonical(&f.to_value())).unwrap_or(Value::Null);
    format!("{}\n", crate::js::pretty(&crate::jsjson::to_js(&back)))
}

/// `signFile()`.
pub fn sign_file(f: &SecretFile, key: &SigningKey, by: &str) -> SecretFile {
    let sig = key.sign(&signed_bytes(f));
    SecretFile {
        signature: Some(SecretSignature {
            by: by.to_string(),
            sig: base64::engine::general_purpose::STANDARD.encode(sig),
        }),
        ..f.clone()
    }
}

/// `verifyFile()`: true only when the pinned public key (raw, base64)
/// signed this content.
pub fn verify_file(f: &SecretFile, public_b64: &str) -> bool {
    let Some(s) = &f.signature else { return false };
    match (atob(public_b64), atob(&s.sig)) {
        (Some(public), Some(sig)) => verify(&public, &signed_bytes(f), &sig),
        _ => false,
    }
}

fn is_obj(v: Option<&Value>) -> Option<&Map<String, Value>> {
    v.and_then(Value::as_object)
}

fn all_strs(v: Option<&Value>) -> Option<Vec<String>> {
    v?.as_array()?
        .iter()
        .map(|x| x.as_str().map(String::from))
        .collect()
}

fn stamp(v: Option<&Value>) -> Option<String> {
    v?.as_str().filter(|s| STAMP.is_match(s)).map(String::from)
}

/// `String(v)` for a value read off JSON.
fn js_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(js_string).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".into(),
        Value::Number(n) => number_string(n.as_f64().unwrap_or(f64::NAN)),
        other => other.to_string(),
    }
}

fn parse_entry(name: &str, e: &Value, keys: &Obj<String>) -> Result<SecretEntry, String> {
    if !SECRET_NAME.is_match(name) {
        return Err(format!(
            "secret name {name} is not allowed (a letter, then letters, digits, _ . -)"
        ));
    }
    let Some(o) = is_obj(Some(e)) else {
        return Err(format!("secret {name} is not an object"));
    };
    let s = |k: &str| o.get(k).and_then(Value::as_str).map(String::from);
    let parts = (
        s("description"),
        all_strs(o.get("tags")),
        stamp(o.get("created")),
        stamp(o.get("rotated")),
        all_strs(o.get("to")),
        all_strs(o.get("allow")),
        s("value"),
    );
    let (
        Some(description),
        Some(tags),
        Some(created),
        Some(rotated),
        Some(to),
        Some(allow),
        Some(value),
    ) = parts
    else {
        return Err(format!(
            "secret {name} is missing a field or has one of the wrong type"
        ));
    };
    if !value.starts_with(AGE_HEAD) {
        return Err(format!("secret {name}'s value is not an age file"));
    }
    if let Some(bad) = allow.iter().find(|a| !ALLOW.is_match(a)) {
        return Err(format!(
            "secret {name} allows {bad}, which is neither sink:<id> nor mcp:<server>#<sha256>"
        ));
    }
    if to.iter().any(|m| !js_in(keys, m)) {
        return Err(format!("secret {name} is sealed to a machine with no key"));
    }
    Ok(SecretEntry {
        description,
        tags,
        created,
        rotated,
        to,
        allow,
        value,
    })
}

fn parse_sink(id: &str, s: &Value, secrets: &Obj<SecretEntry>) -> Result<SinkDef, String> {
    if !SINK_ID.is_match(id) {
        return Err(format!(
            "sink id {id} is not allowed (a lowercase letter, then lowercase letters, digits, -)"
        ));
    }
    let Some(o) = is_obj(Some(s)) else {
        return Err(format!("sink {id} is not an object"));
    };
    let machine = o
        .get("machine")
        .and_then(Value::as_str)
        .filter(|m| MACHINE.is_match(m) && *m != "breakglass");
    let Some(machine) = machine else {
        return Err(format!("sink {id} names no machine it could live on"));
    };
    let path = o
        .get("path")
        .and_then(Value::as_str)
        .filter(|p| p.starts_with('/') && !p.split('/').any(|seg| seg == ".."));
    let Some(path) = path else {
        return Err(format!("sink {id}'s path must be absolute with no .."));
    };
    let format = match o.get("format").and_then(Value::as_str) {
        Some(f @ ("dotenv" | "json")) => f,
        _ => return Err(format!("sink {id}'s format is neither dotenv nor json")),
    };
    let Some(keys) = is_obj(o.get("keys")) else {
        return Err(format!("sink {id} has no keys object"));
    };
    let mut out: Obj<String> = vec![];
    for (k, n) in keys {
        let ok = if format == "dotenv" {
            DOTENV_KEY.is_match(k)
        } else {
            JSON_PATH.is_match(k)
        };
        if !ok {
            let what = if format == "dotenv" {
                "dotenv name"
            } else {
                "dotted JSON path"
            };
            return Err(format!("sink {id}'s key {k} is not a {what}"));
        }
        match n.as_str() {
            Some(name) if js_in(secrets, name) => out.push((k.clone(), name.to_string())),
            _ => {
                return Err(format!(
                    "sink {id} maps {k} to {}, a secret the file does not hold",
                    js_string(n)
                ));
            }
        }
    }
    let restart = match o.get("restart") {
        None => None,
        Some(Value::String(r)) if PROJECT.is_match(r) => Some(r.clone()),
        Some(_) => return Err(format!("sink {id}'s restart is not a stack name")),
    };
    Ok(SinkDef {
        machine: machine.to_string(),
        path: path.to_string(),
        format: format.to_string(),
        keys: out,
        restart,
    })
}

/// `parseSecretFile()`: the file, or the first thing wrong with it.
pub fn parse_secret_file(text: &str) -> Result<SecretFile, String> {
    let raw = match crate::jsjson::parse(text) {
        Ok(Some(v)) => crate::jsjson::to_js(&v),
        Ok(None) => return Err("secrets.json is not JSON".into()),
        Err(_) => return Err("secrets.json holds text this port cannot read".into()),
    };
    let Some(raw) = raw.as_object() else {
        return Err("secrets.json is not an object".into());
    };
    if raw.get("version").and_then(Value::as_f64) != Some(1.0) {
        return Err("secrets.json has a version this canopy does not read".into());
    }
    let seq = raw
        .get("seq")
        .and_then(Value::as_f64)
        .filter(|n| n.fract() == 0.0 && *n >= 0.0 && *n <= 9_007_199_254_740_991.0);
    let Some(seq) = seq else {
        return Err("secrets.json needs seq, a whole number from 0".into());
    };
    let (Some(keys), Some(secrets), Some(sinks)) = (
        is_obj(raw.get("keys")),
        is_obj(raw.get("secrets")),
        is_obj(raw.get("sinks")),
    ) else {
        return Err("secrets.json needs keys, secrets and sinks objects".into());
    };
    let mut out_keys: Obj<String> = vec![];
    for (m, r) in keys {
        match r.as_str() {
            Some(r) if MACHINE.is_match(m) && AGE_RECIPIENT.is_match(r) => {
                out_keys.push((m.clone(), r.to_string()))
            }
            _ => {
                return Err(format!(
                    "key {m} is not a machine name with an X25519 age recipient"
                ));
            }
        }
    }
    if get(&out_keys, "mini").is_none() || get(&out_keys, "breakglass").is_none() {
        return Err("secrets.json needs the mini and breakglass keys".into());
    }
    let mut out_secrets: Obj<SecretEntry> = vec![];
    for (name, e) in secrets {
        out_secrets.push((name.clone(), parse_entry(name, e, &out_keys)?));
    }
    let mut out_sinks: Obj<SinkDef> = vec![];
    for (id, s) in sinks {
        out_sinks.push((id.clone(), parse_sink(id, s, &out_secrets)?));
    }
    let signature = match raw.get("signature") {
        None | Some(Value::Null) => None,
        Some(sig) => {
            let o = sig.as_object();
            let by = o.and_then(|o| o.get("by")).and_then(Value::as_str);
            let alg = o.and_then(|o| o.get("alg")).and_then(Value::as_str);
            let s = o.and_then(|o| o.get("sig")).and_then(Value::as_str);
            match (by, alg, s) {
                (Some(by), Some("ed25519"), Some(s)) => Some(SecretSignature {
                    by: by.to_string(),
                    sig: s.to_string(),
                }),
                _ => return Err("secrets.json's signature is not {by, alg: ed25519, sig}".into()),
            }
        }
    };
    Ok(SecretFile {
        seq: seq as u64,
        keys: out_keys,
        secrets: out_secrets,
        sinks: out_sinks,
        signature,
    })
}

/// `usedBy()`: the sinks that map a key to `name`, sorted.
pub fn used_by(f: &SecretFile, name: &str) -> Vec<String> {
    let mut ids: Vec<String> = f
        .sinks
        .iter()
        .filter(|(_, s)| s.keys.iter().any(|(_, n)| n == name))
        .map(|(id, _)| id.clone())
        .collect();
    ids.sort_by(|a, b| crate::pathx::js_cmp(a, b));
    ids
}

/// `recipientsFor()`: the machines a value is sealed to: the mini and the
/// break-glass key always, and each machine that owns a sink using it. The
/// Mac writes gpd's sinks, so a gpd sink adds the Mac. Sorted.
pub fn recipients_for(f: &SecretFile, name: &str) -> Vec<String> {
    let mut to = vec!["mini".to_string(), "breakglass".to_string()];
    for id in used_by(f, name) {
        if let Some(s) = get(&f.sinks, &id) {
            let m = if s.machine == "gpd" {
                "mac".to_string()
            } else {
                s.machine.clone()
            };
            if !to.contains(&m) {
                to.push(m);
            }
        }
    }
    to.sort_by(|a, b| crate::pathx::js_cmp(a, b));
    to
}

/// `recipientKeys()`: the age recipients for those machines, or the
/// machines that have no key yet.
pub fn recipient_keys(f: &SecretFile, machines: &[String]) -> Result<Vec<String>, Vec<String>> {
    let missing: Vec<String> = machines
        .iter()
        .filter(|m| get(&f.keys, m).is_none_or(|k| k.is_empty()))
        .cloned()
        .collect();
    if !missing.is_empty() {
        return Err(missing);
    }
    Ok(machines
        .iter()
        .filter_map(|m| get(&f.keys, m).cloned())
        .collect())
}

/// `fileProblems()`: what is wrong with a file that parses: a sink outside
/// its secret's allowlist, a value sealed to other machines than the rule
/// says.
pub fn file_problems(f: &SecretFile) -> Vec<String> {
    let mut out = vec![];
    for (id, s) in &f.sinks {
        for (key, name) in &s.keys {
            match get(&f.secrets, name) {
                None => out.push(format!("sink {id} maps {key} to {name}, which is gone")),
                Some(e) if !e.allow.contains(&format!("sink:{id}")) => out.push(format!(
                    "sink {id} uses {name}, whose allowlist does not hold sink:{id}"
                )),
                Some(_) => {}
            }
        }
    }
    for (name, e) in &f.secrets {
        let want = recipients_for(f, name).join(", ");
        let mut have = e.to.clone();
        have.sort_by(|a, b| crate::pathx::js_cmp(a, b));
        let have = have.join(", ");
        if want != have {
            out.push(format!("{name} is sealed to {have}, not {want}"));
        }
    }
    out
}

/// `mcpSinkId()`: the sink that carries one MCP server's env, or its headers, on one machine.
pub fn mcp_sink_id(server: &str, machine: &str, headers: bool) -> String {
    if headers {
        format!("mcp-{server}-{machine}-headers")
    } else {
        format!("mcp-{server}-{machine}")
    }
}

/// `mcpEnvPath()`: where that sink lives under a machine's home.
pub fn mcp_env_path(home: &str, server: &str, headers: bool) -> String {
    let base = home.trim_end_matches('/');
    let ext = if headers { ".headers.json" } else { ".env" };
    format!("{base}/.claude/mcp-env/{server}{ext}")
}

/// Parsed `mcp:<server>#<hash>` allowlist entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpAllow {
    pub server: String,
    pub hash: String,
}

/// `parseMcpAllow()`.
pub fn parse_mcp_allow(entry: &str) -> Option<McpAllow> {
    let caps = MCP_ALLOW.captures(entry)?;
    Some(McpAllow {
        server: caps.get(1).map(|m| m.as_str()).unwrap_or("").to_string(),
        hash: caps.get(2).map(|m| m.as_str()).unwrap_or("").to_string(),
    })
}

/// Put a machine's recipient into the keys, where it was or at the end, as
/// `{ ...keys, mini: r }` does.
pub fn with_key(keys: &Obj<String>, machine: &str, recipient: &str) -> Obj<String> {
    let mut out = keys.clone();
    set(&mut out, machine, recipient.to_string());
    out
}

#[cfg(test)]
mod tests;
