//! One incoming writer request. Only validated fields cross into the service.
use crate::js::{field, keys, slice_units};
use crate::pathx::{js_len, js_trim};
use crate::secretcrypt::AGE_HEAD;
use crate::secretfile::{
    AGE_RECIPIENT, ALLOW, DOTENV_KEY, HEADER_NAME, JSON_PATH, MACHINE, MCP_SERVER, PROJECT,
    SECRET_NAME, SINK_ID,
};
use regex::Regex;
use serde_json::{Map, Value, json};

pub const MAX_LINE: usize = 1 << 20;
pub const FIELD_LIMIT: usize = 512;
pub const VALUE_LIMIT: usize = 64 * 1024;
pub const SEALED_LIMIT: usize = 16 * 1024;
pub const DESCRIPTION_LIMIT: usize = 500;
pub const TAGS_LIMIT: usize = 20;
pub const ACT_KINDS: &[&str] = &[
    "reveal",
    "add",
    "edit",
    "rotate",
    "delete",
    "allow",
    "sink-set",
    "sink-remove",
    "mcp-allow",
    "mcp-revoke",
    "sink-write",
    "take",
    "import-scan",
    "approve",
    "reject",
    "machine-key",
    "passkey-remove",
    "passkey-label",
    "stack-restart",
];

pub fn valid_id(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub fn encode_line(v: &Value) -> String {
    let mut line = crate::jsjson::stringify_compact(v);
    line.push('\n');
    line
}

fn matches(v: &Value, re: &Regex) -> bool {
    v.as_str().is_some_and(|s| re.is_match(s))
}

fn bounded(v: &Value, min: usize, max: usize) -> bool {
    v.as_str().is_some_and(|s| (min..=max).contains(&js_len(s)))
}

fn absolute(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        s.starts_with('/') && js_len(s) <= FIELD_LIMIT && !s.split('/').any(|p| p == "..")
    })
}

fn select(v: &Value, fields: &[&str]) -> Value {
    Value::Object(
        fields
            .iter()
            .filter_map(|&k| v.get(k).map(|x| (k.to_owned(), x.clone())))
            .collect(),
    )
}

fn tags(v: &Value) -> bool {
    v.as_array().is_some_and(|a| {
        a.len() <= TAGS_LIMIT
            && a.iter().all(|t| {
                t.as_str().is_some_and(|s| {
                    (1..=32).contains(&s.len())
                        && !s.starts_with('-')
                        && s.bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                })
            })
    })
}

pub fn parse_proposals(v: &Value) -> Result<Vec<Value>, String> {
    let rows = v
        .as_array()
        .filter(|a| a.len() <= super::PROPOSALS)
        .ok_or_else(|| format!("a batch is at most {} proposals", super::PROPOSALS))?;
    rows.iter()
        .map(|p| {
            if !p.is_object() {
                return Err("a proposal is an object".into());
            }
            if !matches(&p["from"], &MACHINE)
                || !absolute(&p["source"])
                || !bounded(&p["key"], 1, FIELD_LIMIT)
            {
                return Err("a proposal needs from, an absolute source and a key".into());
            }
            if !p["sealed"].as_str().is_some_and(|s| {
                js_len(s) <= SEALED_LIMIT && (s.is_empty() || s.starts_with(AGE_HEAD))
            }) {
                return Err("a proposal's value is sealed with age, at most 16 KiB".into());
            }
            if p.get("merges") != Some(&Value::Null) && !matches(&p["merges"], &SECRET_NAME) {
                return Err("merges is a secret name or null".into());
            }
            if p.get("partial").is_some_and(|v| !v.is_boolean()) {
                return Err("partial is true, false or left out".into());
            }
            let mut item = select(p, &["from", "source", "key", "sealed", "merges"]);
            if p["partial"] == true {
                item["partial"] = Value::Bool(true);
            }
            Ok(item)
        })
        .collect()
}

fn sink_set(v: &Value) -> Result<Value, String> {
    if !matches(&v["id"], &SINK_ID)
        || !matches(&v["machine"], &MACHINE)
        || v["machine"] == "breakglass"
        || !absolute(&v["path"])
    {
        return Err("sink-set: an id, a machine and an absolute path with no ..".into());
    }
    let pattern = match v["format"].as_str() {
        Some("dotenv") => &*DOTENV_KEY,
        Some("json") => &*JSON_PATH,
        _ => return Err("sink-set: a format, dotenv or json".into()),
    };
    let map = &v["keys"];
    if !map.as_object().is_some_and(|m| m.len() <= 64) {
        return Err("sink-set: keys".into());
    }
    let mut out = Map::new();
    for k in keys(Some(map)) {
        if !pattern.is_match(k) || !matches(&map[k], &SECRET_NAME) {
            return Err(format!("sink-set: the key {k}"));
        }
        // The Bun implementation assigns into a plain object.
        if k != "__proto__" {
            out.insert(k.clone(), map[k].clone());
        }
    }
    let mut result = select(v, &["a", "id", "machine", "path", "format"]);
    result["keys"] = Value::Object(out);
    if let Some(restart) = v.get("restart") {
        if !matches(restart, &PROJECT) {
            return Err("sink-set: restart, a compose project name or none".into());
        }
        result["restart"] = restart.clone();
    }
    Ok(result)
}

fn definition(v: &Value) -> Option<Value> {
    let command = v.get("command")?;
    let url = v.get("url")?;
    if command.is_null() == url.is_null()
        || !(command.is_null() || bounded(command, 1, FIELD_LIMIT))
        || !(url.is_null()
            || url.as_str().is_some_and(|s| {
                js_len(s) <= 2048 && (s.starts_with("http://") || s.starts_with("https://"))
            }))
    {
        return None;
    }
    let args = v["args"].as_array()?;
    if args.len() > 64 || !args.iter().all(|a| bounded(a, 0, FIELD_LIMIT)) {
        return None;
    }
    let names = |key: &str, pattern: &Regex| -> Option<Vec<&str>> {
        let a = v[key].as_array()?;
        if a.len() > 64 {
            return None;
        }
        let mut names: Vec<&str> = a
            .iter()
            .map(|x| x.as_str().filter(|s| pattern.is_match(s)))
            .collect::<Option<_>>()?;
        names.sort_unstable(); // these names are ASCII
        Some(names)
    };
    Some(
        json!({"command":command,"args":args,"url":url,"env":names("env",&DOTENV_KEY)?,"headers":names("headers",&HEADER_NAME)?}),
    )
}

fn name_map(v: &Value, within: &Value) -> Option<Map<String, Value>> {
    let map = v.as_object().filter(|m| m.len() <= 64)?;
    let allowed = within.as_array()?;
    let mut out = Map::new();
    for (k, n) in map {
        if !allowed.iter().any(|a| a.as_str() == Some(k)) || !matches(n, &SECRET_NAME) {
            return None;
        }
        if k != "__proto__" {
            out.insert(k.clone(), n.clone());
        }
    }
    Some(out)
}

fn mcp_allow(v: &Value) -> Result<Value, String> {
    let d = definition(&v["def"])
        .filter(|_| {
            matches(&v["server"], &MCP_SERVER)
                && v["hash"].as_str().is_some_and(|s| {
                    s.len() == 64
                        && s.bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                })
        })
        .ok_or("mcp-allow: a server, a hash and the definition it covers")?;
    let map_error = "mcp-allow: env and headers mapping the definition's names to secrets";
    let env = name_map(&v["env"], &d["env"]).ok_or(map_error)?;
    let headers = name_map(&v["headers"], &d["headers"]).ok_or(map_error)?;
    if env.is_empty() && headers.is_empty() {
        return Err(map_error.into());
    }
    let homes = &v["homes"];
    if !homes
        .as_object()
        .is_some_and(|h| (1..=8).contains(&h.len()))
    {
        return Err("mcp-allow: the home of each machine".into());
    }
    for m in keys(Some(homes)) {
        if !MACHINE.is_match(m) || !absolute(&homes[m]) {
            return Err(format!("mcp-allow: the home of {m}"));
        }
    }
    Ok(
        json!({"a":"mcp-allow","server":v["server"],"hash":v["hash"],"def":d,"env":env,"headers":headers,"homes":homes}),
    )
}

pub fn parse_act(v: &Value) -> Result<Value, String> {
    if !v.is_object() {
        return Err("an act is an object".into());
    }
    let a = v["a"].as_str().unwrap_or_default();
    let name = || matches(&v["name"], &SECRET_NAME);
    let value = || bounded(&v["value"], 1, VALUE_LIMIT);
    let meta = || bounded(&v["description"], 0, DESCRIPTION_LIMIT) && tags(&v["tags"]);
    let id = |key: &str| v[key].as_str().is_some_and(valid_id);
    let check = |ok: bool, fields: &[&str], why: &str| {
        if ok {
            Ok(select(v, fields))
        } else {
            Err(format!("{a}: {why}"))
        }
    };
    match a {
        "reveal" | "delete" => check(name(), &["a", "name"], "a secret name"),
        "add" => check(
            name() && value() && meta(),
            &["a", "name", "value", "description", "tags"],
            "a name, a value, a description and tags",
        ),
        "edit" => check(
            name() && meta(),
            &["a", "name", "description", "tags"],
            "a name, a description and tags",
        ),
        "rotate" => check(
            name() && value(),
            &["a", "name", "value"],
            "a name and a value",
        ),
        "allow" => check(
            name()
                && v["allow"]
                    .as_array()
                    .is_some_and(|a| a.len() <= 64 && a.iter().all(|x| matches(x, &ALLOW))),
            &["a", "name", "allow"],
            "a name and sink:<id> or mcp:<server>#<sha256> entries",
        ),
        "sink-set" => sink_set(v),
        "sink-remove" => check(matches(&v["id"], &SINK_ID), &["a", "id"], "a sink id"),
        "sink-write" | "take" => check(
            matches(&v["id"], &SINK_ID)
                && (matches(&v["key"], &DOTENV_KEY) || matches(&v["key"], &JSON_PATH)),
            &["a", "id", "key"],
            "a sink id and a key",
        ),
        "import-scan" => Ok(json!({"a":a})),
        "approve" => {
            let mut out = check(
                id("proposal") && name() && meta(),
                &["a", "proposal", "name", "description", "tags", "value"],
                "a proposal, a name, a description and tags",
            )?;
            if v.get("value") != Some(&Value::Null) && !value() {
                return Err("approve: a value or null".into());
            }
            if v.get("sink") == Some(&Value::Null) {
                out["sink"] = Value::Null;
            } else if matches(&v["sink"]["id"], &SINK_ID) {
                out["sink"] = select(&v["sink"], &["id"]);
            } else {
                return Err("approve: a sink id or null".into());
            }
            Ok(out)
        }
        "reject" => check(id("proposal"), &["a", "proposal"], "a proposal"),
        "mcp-allow" => mcp_allow(v),
        "mcp-revoke" => check(
            matches(&v["server"], &MCP_SERVER),
            &["a", "server"],
            "a server name",
        ),
        "machine-key" => check(
            matches(&v["machine"], &MACHINE)
                && !matches!(v["machine"].as_str(), Some("mini" | "breakglass"))
                && matches(&v["recipient"], &AGE_RECIPIENT),
            &["a", "machine", "recipient"],
            "a machine other than mini or breakglass, and an age recipient",
        ),
        "passkey-remove" => check(id("id"), &["a", "id"], "a passkey id"),
        "passkey-label" => {
            let label = js_trim(v["label"].as_str().unwrap_or_default());
            let mut out = check(
                id("id") && !label.is_empty() && bounded(&v["label"], 1, 60),
                &["a", "id"],
                "a passkey id and a label of 1 to 60 characters",
            )?;
            out["label"] = json!(label);
            Ok(out)
        }
        "stack-restart" => check(
            matches(&v["project"], &PROJECT),
            &["a", "project"],
            "a compose project name",
        ),
        _ => Err(format!("unknown act {}", field(v, "a"))),
    }
}

pub fn parse_request(line: &str) -> Result<Value, String> {
    if js_len(line) > MAX_LINE {
        return Err("the request is too long".into());
    }
    let v: Value = serde_json::from_str(line).map_err(|_| "the request is not JSON")?;
    if !v.is_object() {
        return Err("the request is not an object".into());
    }
    let token = &v["token"];
    let code = &v["code"];
    if !(token.is_null() || token.is_string()) || !(code.is_null() || code.is_string()) {
        return Err("token and code are strings or null".into());
    }
    let kind = &v["kind"];
    match v["t"].as_str() {
        Some("info") => Ok(json!({"t":"info","token":token})),
        Some("audit") => Ok(
            json!({"t":"audit","limit":v["limit"].as_f64().map_or(100,|n| n.floor().clamp(1.0,500.0) as i32)}),
        ),
        Some(t @ ("begin" | "finish")) => {
            if !matches!(kind.as_str(), Some("login" | "register")) {
                return Err(format!("{t} needs kind login or register"));
            }
            let mut out = json!({"t":t, "kind":kind,"token":token,"code":code});
            if t == "finish" {
                if let Some(response) = v.get("response") {
                    out["response"] = response.clone();
                }
                out["label"] = json!(slice_units(
                    v["label"].as_str().unwrap_or_default(),
                    0,
                    Some(60)
                ));
            }
            Ok(out)
        }
        Some("logout") if token.as_str().is_some_and(|s| !s.is_empty()) => {
            Ok(json!({"t":"logout","token":token}))
        }
        Some("logout") => Err("logout needs a token".into()),
        Some("act") => Ok(json!({"t":"act","token":token,"act":parse_act(&v["act"])?})),
        Some("propose") => Ok(json!({"t":"propose","items":parse_proposals(&v["items"])?})),
        _ => Err(format!("unknown request {}", field(&v, "t"))),
    }
}
