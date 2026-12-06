//! The helper protocol (`src/core/helper.ts`). `canopy helper` runs on a
//! client machine (a laptop next to a headless backend), dials the backend
//! at `GET /api/helper` as a websocket, and registers what it can open
//! there: its name, platform and openers ride in the query. From then on
//! the backend sends it intents, one JSON text frame each with an `id`, and
//! the helper answers each with `ok` or `error` under the same id. Nothing
//! here touches a process; this is the wire shape and the pure decisions.
//!
//! All of helper.ts is here: the registration a backend reads off the query
//! (`parse_helper_query`, which the server's relay will call), the intent a
//! helper reads off a frame and the reply it sends, the refusal of a codex
//! start to a helper older than harnesses, which openers a platform offers,
//! how a helper reaches a backend's repo, and the default gateway. A
//! registration and an intent are JSON values in the TypeScript's key
//! order, so what crosses the wire is what the TypeScript sends.

use crate::agent::normalize_agent;
use crate::clips::js_slice;
use crate::emulators::{EMULATOR_KINDS, emulator_id_ok, emulator_url_ok, parse_emulators_param};
use crate::harness::{HARNESSES, harness};
use crate::host::parse_locator;
use crate::js::num;
use crate::types::is_opener_id;
use serde_json::{Map, Value, json};

/// how long the backend waits for a helper to answer an intent
pub const HELPER_TIMEOUT: u64 = 20_000;
/// how long it waits on an emulator intent
pub const EMULATOR_TIMEOUT: u64 = 60_000;
/// how often each end pings the other
pub const HELPER_PING: u64 = 20_000;
/// how long unanswered before that end treats the socket as gone
pub const HELPER_DEAD: u64 = 60_000;

/// `staleHelpers()`: the peers not heard from inside the deadline, by name.
pub fn stale_helpers<'a>(
    peers: impl IntoIterator<Item = (&'a str, f64)>,
    now: f64,
    dead: f64,
) -> Vec<String> {
    peers
        .into_iter()
        .filter(|(_, seen)| now - seen > dead)
        .map(|(name, _)| name.to_string())
        .collect()
}

/// `URLSearchParams.get(name)`: the first value of that name.
fn param(pairs: &[(String, String)], name: &str) -> Option<String> {
    pairs
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.clone())
}

/// A query string read as `new URLSearchParams(query)` reads it.
pub fn search_params(query: &str) -> Vec<(String, String)> {
    let q = query.strip_prefix('?').unwrap_or(query);
    url::form_urlencoded::parse(q.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

fn plain_name(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-')
}

/// `parseHelperQuery()`: the registration off the socket's query (a name of
/// up to 64 plain characters, a platform word, the openers canopy knows,
/// the harnesses it can start when it says, the devices it lists), as
/// HelperInfo in the TypeScript's key order, or the reason it is refused.
pub fn parse_helper_query(
    params: &[(String, String)],
    address: &str,
    now: f64,
) -> Result<Value, String> {
    let name = param(params, "name").unwrap_or_default();
    let name = crate::pathx::js_trim(&name);
    if name.is_empty() || name.encode_utf16().count() > 64 || !plain_name(name) {
        return Err("name= must be 1 to 64 letters, digits, dots or dashes".into());
    }
    let platform = param(params, "platform").unwrap_or_default();
    let platform = crate::pathx::js_trim(&platform);
    let word = !platform.is_empty()
        && platform.len() <= 16
        && platform
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    if !word {
        return Err("platform= must be a platform word (darwin, linux)".into());
    }
    let mut openers: Vec<String> = vec![];
    for raw in param(params, "openers").unwrap_or_default().split(',') {
        let v = crate::pathx::js_trim(raw);
        if v.is_empty() {
            continue;
        }
        if !is_opener_id(v) {
            return Err(format!(
                "openers= names an opener canopy does not know: {v}"
            ));
        }
        if !openers.iter().any(|o| o == v) {
            openers.push(v.to_string());
        }
    }
    let harnesses = param(params, "harnesses").map(|listed| {
        HARNESSES
            .iter()
            .filter(|h| {
                listed
                    .split(',')
                    .any(|raw| crate::pathx::js_trim(raw) == **h)
            })
            .map(|h| json!(h))
            .collect::<Vec<_>>()
    });
    let emulators = parse_emulators_param(param(params, "emulators").as_deref());
    let mut m = Map::new();
    m.insert("name".into(), json!(name));
    m.insert("platform".into(), json!(platform));
    m.insert("openers".into(), json!(openers));
    if let Some(h) = harnesses {
        m.insert("harnesses".into(), Value::Array(h));
    }
    if let Some(e) = emulators {
        m.insert(
            "emulators".into(),
            serde_json::to_value(e).unwrap_or(Value::Array(vec![])),
        );
    }
    m.insert("since".into(), num(now));
    m.insert("address".into(), json!(address));
    Ok(Value::Object(m))
}

/// What the backend asks of a helper, before the backend numbers it.
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    /// one opener at one repo
    Open {
        app: String,
        path: String,
        agent: Value,
        tab: bool,
    },
    /// a file at a line in VS Code
    File {
        path: String,
        file: String,
        line: i64,
        column: Option<i64>,
    },
    /// a workspace of repos as one unit
    Group {
        app: String,
        name: String,
        repos: Vec<String>,
        /// each repo's settings, in the order the frame gave them
        agents: Vec<(String, Value)>,
        primary: Option<String>,
    },
    /// a page in one of the simulators or emulators the helper listed
    Emulator {
        kind: String,
        device: String,
        url: String,
        turned: Option<bool>,
    },
}

/// `HelperIntent`: an ask with the id its reply goes under. The id is any
/// JavaScript number, as the helper reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct Intent {
    pub id: f64,
    pub ask: Ask,
}

impl Ask {
    /// The ask as its frame's JSON, in the TypeScript's key order.
    pub fn to_value(&self) -> Value {
        match self {
            Ask::Open {
                app,
                path,
                agent,
                tab,
            } => json!({ "open": { "app": app, "path": path, "agent": agent, "tab": tab } }),
            Ask::File {
                path,
                file,
                line,
                column,
            } => {
                let mut f = json!({ "path": path, "file": file, "line": line });
                if let Some(column) = column {
                    f["column"] = json!(column);
                }
                json!({ "file": f })
            }
            Ask::Group {
                app,
                name,
                repos,
                agents,
                primary,
            } => {
                let mut g = Map::new();
                g.insert("app".into(), json!(app));
                g.insert("name".into(), json!(name));
                g.insert("repos".into(), json!(repos));
                g.insert(
                    "agents".into(),
                    Value::Object(agents.iter().cloned().collect()),
                );
                if let Some(p) = primary {
                    g.insert("primary".into(), json!(p));
                }
                json!({ "group": g })
            }
            Ask::Emulator {
                kind,
                device,
                url,
                turned,
            } => {
                let mut e = Map::new();
                e.insert("kind".into(), json!(kind));
                e.insert("device".into(), json!(device));
                e.insert("url".into(), json!(url));
                if let Some(t) = turned {
                    e.insert("turned".into(), json!(t));
                }
                json!({ "emulator": e })
            }
        }
    }

    /// What the helper's log calls it: "kitty at /r", "a.ts:3 in /r".
    pub fn what(&self) -> String {
        match self {
            Ask::Open { app, path, .. } => format!("{app} at {path}"),
            Ask::File {
                path, file, line, ..
            } => format!("{file}:{line} in {path}"),
            Ask::Group { app, repos, .. } => format!("{app} for {} repos", repos.len()),
            Ask::Emulator {
                kind, device, url, ..
            } => format!("{url} in {kind} {device}"),
        }
    }
}

impl Intent {
    /// The intent as its frame's JSON, the id first.
    pub fn to_value(&self) -> Value {
        let mut m = Map::new();
        m.insert("id".into(), num(self.id));
        if let Value::Object(rest) = self.ask.to_value() {
            m.extend(rest);
        }
        Value::Object(m)
    }
}

/// `HelperReply`: ok, with a note to hear on a success, or an error.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Ok { id: f64, note: Option<String> },
    Error { id: f64, error: String },
}

impl Reply {
    /// The reply's frame as `JSON.stringify` writes it.
    pub fn to_json(&self) -> String {
        let v = match self {
            Reply::Ok { id, note: None } => json!({ "id": num(*id), "ok": true }),
            Reply::Ok { id, note: Some(n) } => json!({ "id": num(*id), "ok": true, "note": n }),
            Reply::Error { id, error } => json!({ "id": num(*id), "error": error }),
        };
        crate::js::stringify(&v)
    }
}

/// The openers that start the agent, and so read an intent's harness.
const STARTS_AGENT: [&str; 2] = ["agent", "herdr"];

/// `helperRefusal()`: why a helper must not be sent an intent, or None. A
/// helper older than harnesses reads an intent's settings without their
/// harness and keeps the rest, so a codex intent would start claude with
/// codex's flags; it is refused, in words that say what to do.
pub fn helper_refusal(name: &str, harnesses: Option<&[String]>, ask: &Ask) -> Option<String> {
    let harness_of = |a: &Value| {
        a.get("harness")
            .and_then(Value::as_str)
            .unwrap_or("claude")
            .to_string()
    };
    let needs: Vec<String> = match ask {
        Ask::Open { app, agent, .. } if STARTS_AGENT.contains(&app.as_str()) => {
            vec![harness_of(agent)]
        }
        Ask::Group { app, agents, .. } if STARTS_AGENT.contains(&app.as_str()) => {
            agents.iter().map(|(_, a)| harness_of(a)).collect()
        }
        _ => vec![],
    };
    let missing = needs
        .into_iter()
        .find(|h| h != "claude" && !harnesses.unwrap_or(&[]).contains(h))?;
    let label = harness(&missing).map_or(missing.as_str(), |h| h.label);
    Some(match harnesses {
        None => format!(
            "the helper on {name} is older than {label} support and would start claude in its place: update canopy there and restart canopy helper"
        ),
        Some(_) => format!("the helper on {name} cannot start {label}"),
    })
}

/// A JSON number that is a whole number, as `Number.isInteger` reads it.
fn whole(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64)
        .filter(|n| n.is_finite() && n.fract() == 0.0)
}

/// A positive, exact JavaScript integer, used for file locations.
pub fn positive_safe_integer(v: Option<&Value>) -> Option<i64> {
    whole(v)
        .filter(|n| (1.0..=9_007_199_254_740_991.0).contains(n))
        .map(|n| n as i64)
}

/// `parseHelperReply()`: a reply frame from the helper, or None for
/// anything malformed.
pub fn parse_helper_reply(text: &str) -> Option<Reply> {
    let v = crate::jsjson::parse(text).ok()??;
    let o = v.as_object()?;
    let id = whole(o.get("id"))?;
    if o.get("ok") == Some(&Value::Bool(true)) {
        let note = o
            .get("note")
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty())
            .map(|n| js_slice(n, 300));
        return Some(Reply::Ok { id, note });
    }
    let error = o.get("error")?.as_str()?;
    Some(Reply::Error {
        id,
        error: js_slice(error, 500),
    })
}

/// `typeof x === "object" && x !== null`: an object or an array.
fn js_object(v: Option<&Value>) -> Option<&Value> {
    v.filter(|x| x.is_object() || x.is_array())
}

/// A field of an object, or of an array by its index, as `x.key` reads it.
fn field<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(m) => m.get(key),
        Value::Array(a) => key.parse::<usize>().ok().and_then(|i| a.get(i)),
        _ => None,
    }
}

/// `Object.entries(x)` of an object or an array.
fn entries(v: &Value) -> Vec<(String, Value)> {
    match v {
        Value::Object(m) => crate::js::keys(Some(v))
            .into_iter()
            .map(|k| (k.clone(), m[k.as_str()].clone()))
            .collect(),
        Value::Array(a) => a
            .iter()
            .enumerate()
            .map(|(i, x)| (i.to_string(), x.clone()))
            .collect(),
        _ => vec![],
    }
}

fn opener(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .filter(|s| is_opener_id(s))
        .map(String::from)
}

/// `parseHelperIntent()`: an intent frame as the helper reads it, or None
/// for anything malformed. Agent settings go through `normalize_agent`
/// field by field, so nothing off the wire reaches a command line as a flag.
pub fn parse_helper_intent(text: &str) -> Option<Intent> {
    let v = crate::jsjson::parse(text).ok()??;
    let o = v.as_object()?;
    let id = o.get("id")?.as_f64()?;
    let ask = if let Some(x) = js_object(o.get("open")) {
        let app = opener(field(x, "app"))?;
        let path = field(x, "path")?.as_str()?.to_string();
        Ask::Open {
            app,
            path,
            agent: normalize_agent(field(x, "agent").unwrap_or(&Value::Null)),
            tab: field(x, "tab") == Some(&Value::Bool(true)),
        }
    } else if let Some(x) = js_object(o.get("file")) {
        let path = field(x, "path")?.as_str()?.to_string();
        let file = field(x, "file")?.as_str()?.to_string();
        let line = whole(field(x, "line")).filter(|n| *n > 0.0).unwrap_or(1.0);
        Ask::File {
            path,
            file,
            line: line as i64,
            column: positive_safe_integer(field(x, "column")),
        }
    } else if let Some(x) = js_object(o.get("group")) {
        let app = opener(field(x, "app"))?;
        let name = field(x, "name")?.as_str()?.to_string();
        let repos = field(x, "repos")?
            .as_array()?
            .iter()
            .map(|r| r.as_str().map(String::from))
            .collect::<Option<Vec<_>>>()?;
        let agents = js_object(field(x, "agents"))
            .map(|a| {
                entries(a)
                    .into_iter()
                    .map(|(k, v)| (k, normalize_agent(&v)))
                    .collect()
            })
            .unwrap_or_default();
        let primary = field(x, "primary")
            .and_then(Value::as_str)
            .filter(|p| repos.iter().any(|r| r == p))
            .map(String::from);
        Ask::Group {
            app,
            name,
            repos,
            agents,
            primary,
        }
    } else {
        let x = js_object(o.get("emulator"))?;
        let kind = field(x, "kind")
            .and_then(Value::as_str)
            .filter(|k| EMULATOR_KINDS.contains(k))?
            .to_string();
        let device = field(x, "device")
            .and_then(Value::as_str)
            .filter(|d| emulator_id_ok(&kind, d))?
            .to_string();
        let url = emulator_url_ok(field(x, "url")?.as_str()?)?;
        Ask::Emulator {
            kind,
            device,
            url,
            turned: field(x, "turned").and_then(Value::as_bool),
        }
    };
    Some(Intent { id, ask })
}

/// `helperOpeners()`: which openers a helper on a platform offers, given
/// what is installed there. A Mac has Terminal and Finder always and the
/// agent falls back to Terminal; Linux needs kitty for a shell and the
/// agent and xdg-open for the folder, and herdr is a Mac app.
pub fn helper_openers(platform: &str, has: impl Fn(&str) -> bool) -> Vec<&'static str> {
    let mut out = vec![];
    match platform {
        "darwin" => {
            if has("kitty") {
                out.push("kitty");
            }
            out.push("terminal");
            if has("code") {
                out.push("code");
            }
            out.extend(["finder", "agent"]);
            if has("herdr") {
                out.push("herdr");
            }
        }
        "linux" => {
            if has("kitty") {
                out.push("kitty");
            }
            if has("code") {
                out.push("code");
            }
            if has("xdg-open") {
                out.push("finder");
            }
            if has("kitty") {
                out.push("agent");
            }
        }
        _ => {}
    }
    out
}

/// `reachFrom()`: where a helper finds a repo the backend holds. A helper
/// on the backend's own machine takes the path as it is; one elsewhere
/// reaches a local repo over ssh through the backend's alias; a repo
/// already on another host keeps its own locator.
pub fn reach_from(path: &str, ssh_host: Option<&str>, local: bool) -> Result<String, String> {
    if local || parse_locator(path).host.is_some() {
        return Ok(path.to_string());
    }
    match ssh_host.filter(|h| !h.is_empty()) {
        Some(h) => Ok(format!("ssh://{h}{path}")),
        None => Err(
            "the backend has no CANOPY_SSH_HOST, so a helper cannot reach its repos over ssh"
                .into(),
        ),
    }
}

/// `parseDefaultGateway()`: the default gateway out of `/proc/net/route`,
/// the row whose destination is 0.0.0.0, its gateway little-endian hex.
pub fn parse_default_gateway(text: &str) -> Option<String> {
    for line in text.split('\n').skip(1) {
        let f: Vec<&str> = crate::pathx::js_trim(line)
            .split(crate::pathx::js_ws)
            .filter(|w| !w.is_empty())
            .collect();
        if f.len() < 3 || f[1] != "00000000" {
            continue;
        }
        let hex = f[2];
        if hex.len() != 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let octets: Vec<String> = (0..4)
            .rev()
            .map(|i| {
                u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)
                    .unwrap_or(0)
                    .to_string()
            })
            .collect();
        return Some(octets.join("."));
    }
    None
}

#[cfg(test)]
mod tests;
