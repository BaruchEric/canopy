//! A repo's named processes (`src/core/tasks.ts`). This contains the pure
//! task definitions and all deterministic supervisor decisions: validation,
//! manifest detection, layer merging, env slots, backoff/status, log text,
//! state filtering and sweep predicates. Process and tmux ownership remains
//! in the server task hub.
//!
//! A patch and a task are the JSON the TypeScript makes, keys in its order.

use crate::js::truthy;
use crate::pathx::{js_trim, js_ws};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::sync::LazyLock;

/// `TASK_NAME`: `^[a-z0-9][a-z0-9._-]{0,39}$`.
pub fn task_name(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 40
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b[1..]
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(c))
}

/// `isTaskName()`: a string that names a task.
pub fn is_task_name(v: Option<&Value>) -> bool {
    v.and_then(Value::as_str).is_some_and(task_name)
}

const FLAGS: [&str; 5] = ["dev", "keep", "withPanel", "hidden", "compose"];

/// `cwdError()`: why a cwd is refused, or None for one inside the repo.
pub fn cwd_error(cwd: &str) -> Option<&'static str> {
    if cwd.starts_with('/') {
        return Some("cwd is relative to the repo root");
    }
    if cwd.split('/').any(|seg| seg == "..") {
        return Some("cwd stays inside the repo");
    }
    None
}

/// `Object.entries(o)` in JavaScript's order: keys that read as array
/// indexes first, ascending, then the rest as written.
pub fn js_entries(o: &Map<String, Value>) -> Vec<(&String, &Value)> {
    let index = |k: &str| -> Option<u32> {
        let n: u32 = k.parse().ok()?;
        (n != u32::MAX && n.to_string() == k).then_some(n)
    };
    let mut ints: Vec<(u32, (&String, &Value))> = o
        .iter()
        .filter_map(|(k, v)| index(k).map(|n| (n, (k, v))))
        .collect();
    ints.sort_by_key(|(n, _)| *n);
    let mut out: Vec<(&String, &Value)> = ints.into_iter().map(|(_, e)| e).collect();
    out.extend(o.iter().filter(|(k, _)| index(k).is_none()));
    out
}

/// `JSON.stringify(v)`, `undefined` for a missing value.
fn stringify(v: Option<&Value>) -> String {
    v.map_or_else(|| "undefined".into(), Value::to_string)
}

static SLOT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$\{([^}]*)\}").unwrap());

/// `PORT_SLOT`: `^PORT(?:_([2-9]))?$`.
fn port_slot(s: &str) -> bool {
    match s.strip_prefix("PORT") {
        Some("") => true,
        Some(rest) => {
            let b = rest.as_bytes();
            b.len() == 2 && b[0] == b'_' && (b'2'..=b'9').contains(&b[1])
        }
        None => false,
    }
}

/// `ENV_NAME`: `^[A-Za-z_][A-Za-z0-9_]*$`.
fn env_name(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && (b[0].is_ascii_alphabetic() || b[0] == b'_')
        && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

/// `envError()`: why an env is refused, or None for one that reads.
fn env_error(v: &Value) -> Option<String> {
    let Some(o) = v.as_object() else {
        return Some("env is an object of names and values".into());
    };
    for (k, value) in js_entries(o) {
        if !env_name(k) {
            return Some(format!(
                "env: {} is not a variable name",
                Value::from(k.as_str())
            ));
        }
        let Some(value) = value.as_str().filter(|s| !s.contains(['\r', '\n'])) else {
            return Some(format!("env: {k} is one line of text"));
        };
        for cap in SLOT.captures_iter(value) {
            let slot = cap.get(1).map_or("", |m| m.as_str());
            if slot != "WORKTREE" && !port_slot(slot) {
                return Some(format!(
                    "env: ${{{slot}}} is not PORT, PORT_2 to PORT_9 or WORKTREE"
                ));
            }
        }
    }
    None
}

fn port_slot_index(slot: &str) -> Option<usize> {
    match slot.strip_prefix("PORT") {
        Some("") => Some(0),
        Some(rest) if rest.len() == 2 && rest.as_bytes()[0] == b'_' => {
            let digit = rest.as_bytes()[1];
            (b'2'..=b'9')
                .contains(&digit)
                .then_some((digit - b'1') as usize)
        }
        _ => None,
    }
}

/// `portSlots()`: the highest numbered port slot an environment asks for.
pub fn port_slots(env: Option<&Map<String, Value>>) -> usize {
    env.into_iter()
        .flat_map(|env| env.values())
        .filter_map(Value::as_str)
        .flat_map(|value| SLOT.captures_iter(value))
        .filter_map(|capture| capture.get(1).map(|slot| slot.as_str()))
        .filter_map(port_slot_index)
        .max()
        .map_or(0, |slot| slot + 1)
}

/// `fillEnv()`: replace each known slot, leaving an unprovided port slot as
/// its original `${PORT_n}` text.  The map is kept as a serde map so its
/// insertion order remains the JavaScript object's order.
pub fn fill_env<T: Display>(
    env: Option<&Map<String, Value>>,
    ports: &[T],
    dir: &str,
) -> Map<String, Value> {
    let mut out = Map::new();
    let Some(env) = env else { return out };
    for (key, value) in env {
        let Some(value) = value.as_str() else {
            continue;
        };
        let mut filled = String::new();
        let mut at = 0;
        for capture in SLOT.captures_iter(value) {
            let Some(whole) = capture.get(0) else {
                continue;
            };
            filled.push_str(&value[at..whole.start()]);
            let slot = capture.get(1).map_or("", |slot| slot.as_str());
            if slot == "WORKTREE" {
                filled.push_str(dir);
            } else if let Some(index) = port_slot_index(slot).and_then(|index| ports.get(index)) {
                filled.push_str(&index.to_string());
            } else {
                filled.push_str(whole.as_str());
            }
            at = whole.end();
        }
        filled.push_str(&value[at..]);
        out.insert(key.clone(), Value::String(filled));
    }
    out
}

/// `normalizeTaskPatch()`: one layer's word on a task, checked field by
/// field; Err says what is wrong.
pub fn normalize_task_patch(v: &Value) -> Result<Value, String> {
    let Some(o) = v.as_object() else {
        return Err("a task is an object".into());
    };
    if !is_task_name(o.get("name")) {
        return Err(format!("bad task name: {}", stringify(o.get("name"))));
    }
    let name = o["name"].as_str().unwrap_or_default();
    let mut out = Map::new();
    out.insert("name".into(), json!(name));
    if let Some(cmd) = o.get("cmd") {
        match cmd.as_str() {
            Some(c) if !js_trim(c).is_empty() && !c.contains(['\r', '\n']) => {
                out.insert("cmd".into(), json!(js_trim(c)));
            }
            _ => return Err(format!("{name}: cmd is one line")),
        }
    }
    if let Some(cwd) = o.get("cwd") {
        let Some(cwd) = cwd.as_str() else {
            return Err(format!("{name}: cwd is a folder name"));
        };
        let raw = js_trim(cwd);
        if raw.starts_with('/') {
            return Err(format!("{name}: {}", cwd_error(raw).unwrap_or_default()));
        }
        // ^\.\/+ off the front, \/+$ off the end
        let dir = match raw.strip_prefix("./") {
            Some(rest) => rest.trim_start_matches('/'),
            None => raw,
        }
        .trim_end_matches('/');
        if dir.is_empty() || dir == "." {
            out.insert("cwd".into(), json!("."));
        } else {
            if let Some(err) = cwd_error(dir) {
                return Err(format!("{name}: {err}"));
            }
            out.insert("cwd".into(), json!(dir));
        }
    }
    for f in FLAGS {
        let Some(flag) = o.get(f) else { continue };
        let Some(b) = flag.as_bool() else {
            return Err(format!("{name}: {f} is true or false"));
        };
        out.insert(f.into(), json!(b));
    }
    if let Some(env) = o.get("env") {
        if let Some(err) = env_error(env) {
            return Err(format!("{name}: {err}"));
        }
        let copy: Map<String, Value> = env
            .as_object()
            .map(|e| {
                js_entries(e)
                    .into_iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            })
            .unwrap_or_default();
        out.insert("env".into(), Value::Object(copy));
    }
    Ok(Value::Object(out))
}

/// `parseTaskFile()`: `.canopy/tasks.json`, a list of patches; a bad entry
/// is dropped with its reason.
pub fn parse_task_file(text: &str) -> (Vec<Value>, Vec<String>) {
    let Ok(raw) = serde_json::from_str::<Value>(text) else {
        return (Vec::new(), vec![".canopy/tasks.json is not JSON".into()]);
    };
    let Some(items) = raw.as_array() else {
        return (
            Vec::new(),
            vec![".canopy/tasks.json is a list of tasks".into()],
        );
    };
    let mut patches: Vec<Value> = Vec::new();
    let mut errors = Vec::new();
    for item in items {
        match normalize_task_patch(item) {
            Err(e) => errors.push(e),
            Ok(p) if patches.iter().any(|x| x["name"] == p["name"]) => {
                errors.push(format!(
                    "{}: named twice",
                    p["name"].as_str().unwrap_or_default()
                ));
            }
            Ok(p) => patches.push(p),
        }
    }
    (patches, errors)
}

/// `quote()`: a shell word in single quotes.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// `PLAIN`: `^[A-Za-z0-9_.:/@+-]+$`.
fn plain(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.:/@+-".contains(&c))
}

/// `taskNameOf()`: a manifest's own name for something as a task name;
/// None when nothing usable is left.
fn task_name_of(s: &str) -> Option<String> {
    let lower = s.to_lowercase();
    // [^a-z0-9._-]+ as one "-"
    let mut n = String::new();
    let mut run = false;
    for c in lower.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c) {
            n.push(c);
            run = false;
        } else if !run {
            n.push('-');
            run = true;
        }
    }
    // ^[^a-z0-9]+ off the front, then the first 40
    let n: String = n
        .trim_start_matches(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .chars()
        .take(40)
        .collect();
    task_name(&n).then_some(n)
}

const LIFECYCLE: [&str; 9] = [
    "preinstall",
    "install",
    "postinstall",
    "prepare",
    "prepublish",
    "prepublishOnly",
    "prepack",
    "postpack",
    "dependencies",
];

/// `.+$` for what follows a hook's pre or post: one or more characters,
/// none a line terminator.
fn rest_of_line(s: &str) -> Option<&str> {
    (!s.is_empty() && !s.contains(['\n', '\r', '\u{2028}', '\u{2029}'])).then_some(s)
}

/// `parseScripts()`: package.json's scripts, each through bun; npm's
/// lifecycle hooks and a pre or post hook of another script are not tasks
/// of their own.
pub fn parse_scripts(text: &str) -> Vec<Value> {
    let Ok(pkg) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let Some(scripts) = pkg.get("scripts").and_then(Value::as_object) else {
        return Vec::new();
    };
    let keys: Vec<&String> = js_entries(scripts)
        .into_iter()
        .filter(|(_, v)| v.is_string())
        .map(|(k, _)| k)
        .collect();
    let mut out: Vec<Value> = Vec::new();
    for key in &keys {
        if LIFECYCLE.contains(&key.as_str()) {
            continue;
        }
        let hook = key
            .strip_prefix("pre")
            .or_else(|| key.strip_prefix("post"))
            .and_then(rest_of_line);
        if hook.is_some_and(|h| keys.iter().any(|k| k.as_str() == h)) {
            continue;
        }
        let Some(name) = task_name_of(key) else {
            continue;
        };
        if out.iter().any(|t| t["name"] == name.as_str()) {
            continue;
        }
        let word = if plain(key) {
            key.to_string()
        } else {
            quote(key)
        };
        let mut t = json!({"name": name, "cmd": format!("bun run {word}")});
        if key.as_str() == "dev" {
            t["dev"] = json!(true);
        }
        out.push(t);
    }
    out
}

/// `/^\s*\[<section>\]/m`: a line, after the line terminators JavaScript's
/// `^` starts one at, that opens with the section.
fn has_section(text: &str, section: &str) -> bool {
    text.split(['\n', '\r', '\u{2028}', '\u{2029}'])
        .any(|line| line.trim_start_matches(js_ws).starts_with(section))
}

/// `parseCargo()`: build and test, and run for a package (a bare workspace
/// has nothing to run).
pub fn parse_cargo(text: &str) -> Vec<Value> {
    let pkg = has_section(text, "[package]");
    if !pkg && !has_section(text, "[workspace]") {
        return Vec::new();
    }
    let mut out = vec![
        json!({"name": "build", "cmd": "cargo build"}),
        json!({"name": "test", "cmd": "cargo test"}),
    ];
    if pkg {
        out.push(json!({"name": "run", "cmd": "cargo run"}));
    }
    out
}

/// `^([A-Za-z0-9][A-Za-z0-9._-]*)\s*:(?![=:])`: a line's plain target.
fn make_target(line: &str) -> Option<&str> {
    let b = line.as_bytes();
    if !b.first().is_some_and(u8::is_ascii_alphanumeric) {
        return None;
    }
    let end = b
        .iter()
        .position(|c| !(c.is_ascii_alphanumeric() || b"._-".contains(c)))
        .unwrap_or(b.len());
    let rest = line[end..].trim_start_matches(js_ws);
    let after = rest.strip_prefix(':')?;
    (!after.starts_with(['=', ':'])).then(|| &line[..end])
}

/// `parseMakeTargets()`: a Makefile's plain targets, not dotted, not
/// pattern rules, not variables.
pub fn parse_make_targets(text: &str) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for line in text.split('\n') {
        let Some(target) = make_target(line) else {
            continue;
        };
        let Some(name) = task_name_of(target) else {
            continue;
        };
        if out.iter().any(|t| t["name"] == name.as_str()) {
            continue;
        }
        out.push(json!({"name": name, "cmd": format!("make {target}")}));
    }
    out
}

/// `TASK_FILES`: the files a repo's tasks are read from, by the key
/// `TaskFiles` uses.
pub const TASK_FILES: [(&str, &str); 5] = [
    ("pkg", "package.json"),
    ("cargo", "Cargo.toml"),
    ("make", "Makefile"),
    ("repoFile", ".canopy/tasks.json"),
    ("gates", ".canopy/gates.json"),
];

/// The one remote shell line used to read all task files in one round trip.
pub const TASK_FILES_SCRIPT: &str = r#"for f in package.json Cargo.toml Makefile .canopy/tasks.json .canopy/gates.json; do if [ -f "$f" ]; then printf '\036%s\n' "$f"; cat "$f"; fi; done"#;

/// `TaskFiles`: each file's text, when it is there.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TaskFiles {
    pub pkg: Option<String>,
    pub cargo: Option<String>,
    pub make: Option<String>,
    pub repo_file: Option<String>,
    pub gates: Option<String>,
}

impl TaskFiles {
    /// the slot `TASK_FILES`' key names
    pub fn slot(&mut self, key: &str) -> Option<&mut Option<String>> {
        match key {
            "pkg" => Some(&mut self.pkg),
            "cargo" => Some(&mut self.cargo),
            "make" => Some(&mut self.make),
            "repoFile" => Some(&mut self.repo_file),
            "gates" => Some(&mut self.gates),
            _ => None,
        }
    }
}

/// `parseTaskFiles()`: what `TASK_FILES_SCRIPT` printed, each file after a
/// record separator and its name.
pub fn parse_task_files(out: &str) -> TaskFiles {
    let mut files = TaskFiles::default();
    for chunk in out.split('\u{1e}') {
        let Some((name, text)) = chunk.split_once('\n') else {
            continue;
        };
        if let Some((key, _)) = TASK_FILES.iter().find(|(_, n)| *n == name)
            && let Some(slot) = files.slot(key)
        {
            *slot = Some(text.to_string());
        }
    }
    files
}

/// a file's text when it has some: `files.pkg ?` in the TypeScript
fn some(f: &Option<String>) -> Option<&str> {
    f.as_deref().filter(|t| !t.is_empty())
}

/// `detectTasks()`: every manifest's tasks, the first to use a name
/// keeping it. A file of empty text counts as no file, as in the
/// TypeScript.
pub fn detect_tasks(files: &TaskFiles) -> Vec<Value> {
    let mut all = Vec::new();
    if let Some(t) = some(&files.pkg) {
        all.extend(parse_scripts(t));
    }
    if let Some(t) = some(&files.cargo) {
        all.extend(parse_cargo(t));
    }
    if let Some(t) = some(&files.make) {
        all.extend(parse_make_targets(t));
    }
    let mut out: Vec<Value> = Vec::new();
    for t in all {
        if !out.iter().any(|x| x["name"] == t["name"]) {
            out.push(t);
        }
    }
    out
}

const AUTO_FLAGS: [&str; 2] = ["keep", "withPanel"];

fn task_source_rank(source: &str) -> i32 {
    match source {
        "canopy" => 2,
        "repo" => 1,
        _ => 0,
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct MergedAcc {
    fields: Map<String, Value>,
    suggested: Map<String, Value>,
}

/// The merged tasks and the validation errors produced while merging them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MergeResult {
    pub tasks: Vec<Value>,
    pub errors: Vec<String>,
}

/// `mergeTasks()`: detected definitions, then the repo's file, then canopy's
/// per-machine answers, merged field by field in JavaScript insertion order.
pub fn merge_tasks(detected: &[Value], repo: &[Value], canopy: &[Value], own: bool) -> MergeResult {
    let mut order: Vec<String> = Vec::new();
    let mut acc: HashMap<String, MergedAcc> = HashMap::new();
    let mut dev_rank: HashMap<String, i32> = HashMap::new();

    let mut layer = |list: &[Value], source: &str| {
        let rank = task_source_rank(source);
        for patch in list {
            let Some(patch) = patch.as_object() else {
                continue;
            };
            let Some(name) = patch.get("name").and_then(Value::as_str) else {
                continue;
            };
            if patch.contains_key("dev") {
                dev_rank.insert(name.to_owned(), rank);
            }
            if !acc.contains_key(name) {
                order.push(name.to_owned());
            }
            let mut next = acc.remove(name).unwrap_or_default();
            for (key, value) in patch {
                if source == "repo" && !own && AUTO_FLAGS.contains(&key.as_str()) {
                    if truthy(Some(value)) {
                        next.suggested.insert(key.clone(), json!(true));
                    }
                    continue;
                }
                next.fields.insert(key.clone(), value.clone());
            }
            next.fields
                .insert("source".into(), Value::String(source.into()));
            acc.insert(name.to_owned(), next);
        }
    };
    layer(detected, "detected");
    layer(repo, "repo");
    layer(canopy, "canopy");

    let top = order
        .iter()
        .filter_map(|name| acc.get(name))
        .filter(|entry| truthy(entry.fields.get("dev")) && truthy(entry.fields.get("cmd")))
        .filter_map(|entry| entry.fields.get("name").and_then(Value::as_str))
        .filter_map(|name| dev_rank.get(name).copied())
        .max()
        .unwrap_or(-1);
    let mut result = MergeResult::default();
    let mut dev: Option<String> = None;
    for name in order {
        let Some(entry) = acc.get(&name) else {
            continue;
        };
        let Some(cmd) = entry.fields.get("cmd").cloned() else {
            result.errors.push(format!("{name}: no command"));
            continue;
        };
        if !truthy(Some(&cmd)) {
            result.errors.push(format!("{name}: no command"));
            continue;
        }
        let mut task = entry.fields.clone();
        task.remove("cmd");
        task.insert("cmd".into(), cmd);
        let mut suggested = Map::new();
        for flag in AUTO_FLAGS {
            if entry
                .suggested
                .get(flag)
                .is_some_and(|value| truthy(Some(value)))
                && !task.contains_key(flag)
            {
                suggested.insert(flag.into(), json!(true));
            }
        }
        if !suggested.is_empty() {
            task.insert("suggested".into(), Value::Object(suggested));
        }
        if truthy(task.get("dev")) {
            let rank = dev_rank.get(&name).copied().unwrap_or(0);
            if rank < top {
                task.remove("dev");
            } else if let Some(first) = &dev {
                result
                    .errors
                    .push(format!("{name}: only one dev task; {first} is it"));
                task.remove("dev");
            } else {
                dev = Some(name.clone());
            }
        }
        result.tasks.push(Value::Object(task));
    }
    result
}

/// `overrideOf()`: only fields whose canopy answer differs from the layer
/// beneath it are retained in the machine-local patch.
pub fn override_of(want: &Value, below: Option<&Value>) -> Value {
    let Some(want) = want.as_object() else {
        return json!({});
    };
    let below = below.and_then(Value::as_object);
    let mut out = Map::new();
    let name = want.get("name").cloned().unwrap_or(Value::Null);
    out.insert("name".into(), name);
    if let Some(value) = want.get("cmd")
        && below.and_then(|b| b.get("cmd")) != Some(value)
    {
        out.insert("cmd".into(), value.clone());
    }
    if let Some(value) = want.get("cwd") {
        let base = below
            .and_then(|b| b.get("cwd"))
            .cloned()
            .unwrap_or_else(|| json!("."));
        if *value != base {
            out.insert("cwd".into(), value.clone());
        }
    }
    if let Some(value) = want.get("env") {
        let base = below
            .and_then(|b| b.get("env"))
            .cloned()
            .unwrap_or_else(|| json!({}));
        if serde_json::to_string(value).ok() != serde_json::to_string(&base).ok() {
            out.insert("env".into(), value.clone());
        }
    }
    for flag in FLAGS {
        let Some(value) = want.get(flag) else {
            continue;
        };
        let base = below
            .and_then(|b| b.get(flag))
            .cloned()
            .unwrap_or(Value::Bool(false));
        if *value != base {
            out.insert(flag.into(), value.clone());
        }
    }
    Value::Object(out)
}

/// The timing knobs used by the task supervisor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskTimings {
    pub tick: u64,
    pub grace: u64,
    pub reap: u64,
    pub uptime: u64,
    pub sweep: u64,
    pub backoff: u64,
    pub backoff_cap: u64,
    pub give_up: u64,
    pub log_cap: u64,
    pub log_age: u64,
    pub no_server_grace: u64,
    pub read_back: u64,
}

pub const TASK_TIMINGS: TaskTimings = TaskTimings {
    tick: 2_000,
    grace: 5_000,
    reap: 60 * 60_000,
    uptime: 60_000,
    sweep: 60 * 60_000,
    backoff: 1_000,
    backoff_cap: 60_000,
    give_up: 5,
    log_cap: 2 * 1024 * 1024,
    log_age: 7 * 86_400_000,
    no_server_grace: 30_000,
    read_back: 10_000,
};

/// `nextDelay()`: the wait before the n-th restart in a row.
pub fn next_delay(fails: u64) -> u64 {
    next_delay_with(fails, TASK_TIMINGS.backoff, TASK_TIMINGS.backoff_cap)
}

pub fn next_delay_with(fails: u64, base: u64, cap: u64) -> u64 {
    let shift = fails.saturating_sub(1).min(63);
    base.saturating_mul(1u64 << shift).min(cap)
}

/// The information the supervisor uses to name a task's current state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StatusInput<'a> {
    pub live: bool,
    pub dead: bool,
    pub want: Option<&'a str>,
    pub exited_at: Option<u64>,
    pub exit_code: Option<f64>,
    pub retry_at: Option<u64>,
    pub gave_up: bool,
}

/// `taskStatus()`: a stopped task stays stopped regardless of the shell code.
pub fn task_status(input: &StatusInput<'_>) -> &'static str {
    if input.live && !input.dead {
        "running"
    } else if input.gave_up {
        "gave-up"
    } else if input.retry_at.is_some() {
        "backoff"
    } else if input.exited_at.is_none() {
        "idle"
    } else if input.want == Some("stopped") {
        "stopped"
    } else if input.exit_code == Some(0.0) {
        "exited"
    } else {
        "failed"
    }
}

pub fn listed_task(status: &str) -> bool {
    status != "idle"
}

/// The three outcomes of a tmux pane listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaneInput<P> {
    List(Vec<P>),
    NoServer,
    NoAnswer,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaneReadingResult<P> {
    pub panes: Option<Vec<P>>,
    pub since: Option<u64>,
}

/// `paneReading()`: do not mark a task dead while its shells container is
/// restarting immediately after a live pane list.
pub fn pane_reading<P>(
    got: PaneInput<P>,
    had_live: bool,
    since: Option<u64>,
    now: u64,
    grace: u64,
) -> PaneReadingResult<P> {
    match got {
        PaneInput::NoAnswer => PaneReadingResult { panes: None, since },
        PaneInput::List(panes) => PaneReadingResult {
            panes: Some(panes),
            since: None,
        },
        PaneInput::NoServer if !had_live => PaneReadingResult {
            panes: Some(Vec::new()),
            since: None,
        },
        PaneInput::NoServer => {
            let from = since.unwrap_or(now);
            if now.saturating_sub(from) >= grace {
                PaneReadingResult {
                    panes: Some(Vec::new()),
                    since: None,
                }
            } else {
                PaneReadingResult {
                    panes: None,
                    since: Some(from),
                }
            }
        }
    }
}

pub fn start_mark(at: u64, cmd: &str) -> String {
    format!("--- started {at} · {cmd} ---")
}

static ANSI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-Z\\-_]")
        .expect("valid ANSI expression")
});
static CONTROL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\x00-\x08\x0b-\x1f\x7f]").expect("valid control expression"));
static MARK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^--- started ([0-9]+) · [^\r\n\u{2028}\u{2029}]* ---$").expect("valid task mark")
});

/// `plainLines()`: strip terminal escapes and keep the last carriage-return
/// state of a progress line.
pub fn plain_lines(raw: &str) -> Vec<String> {
    let text = ANSI.replace_all(raw, "");
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|line| {
            let cut = line.trim_end_matches('\r');
            let state = cut.rfind('\r').map_or(cut, |at| &cut[at + 1..]);
            CONTROL.replace_all(state, "").into_owned()
        })
        .collect();
    if lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct TaskLogLine {
    pub n: usize,
    pub text: String,
    pub at: Option<f64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub mark: bool,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct TaskLogPage {
    pub lines: Vec<TaskLogLine>,
    pub more: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LogPageOptions<'a> {
    pub q: Option<&'a str>,
    pub before: Option<usize>,
    pub limit: Option<usize>,
}

/// `logPage()`: return the last matching page while carrying the run marker
/// over ordinary lines.
pub fn log_page(raw: &str, opts: LogPageOptions<'_>) -> TaskLogPage {
    let query = opts
        .q
        .map_or_else(String::new, |q| js_trim(q).to_lowercase());
    let mut at: Option<f64> = None;
    let mut all = Vec::new();
    for (index, text) in plain_lines(raw).into_iter().enumerate() {
        let mut mark = false;
        if let Some(capture) = MARK.captures(&text)
            && let Some(value) = capture.get(1).and_then(|value| value.as_str().parse().ok())
        {
            at = Some(value);
            mark = true;
        }
        let line = TaskLogLine {
            n: index + 1,
            text,
            at,
            mark,
        };
        if opts.before.is_none_or(|before| line.n < before)
            && (query.is_empty() || line.text.to_lowercase().contains(&query))
        {
            all.push(line);
        }
    }
    let limit = opts.limit.unwrap_or(500);
    let more = all.len() > limit;
    let lines = if limit == 0 {
        all
    } else {
        all.split_off(all.len().saturating_sub(limit))
    };
    TaskLogPage { lines, more }
}

fn valid_task_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn integer_number(value: &Value) -> bool {
    value.as_i64().is_some()
        || value
            .as_f64()
            .is_some_and(|number| number.is_finite() && number.fract() == 0.0)
}

/// `parseTaskState()`: retain only records safe for the task supervisor to
/// use.  Values are returned as a map to preserve the JSON object's order.
pub fn parse_task_state(text: &str) -> Map<String, Value> {
    let Ok(Value::Object(raw)) = serde_json::from_str::<Value>(text) else {
        return Map::new();
    };
    let mut out = Map::new();
    for (id, value) in raw {
        if !valid_task_id(&id) {
            continue;
        }
        let Some(record) = value.as_object() else {
            continue;
        };
        let (Some(repo_id), Some(path), Some(name), Some(want)) = (
            record.get("repoId").and_then(Value::as_str),
            record.get("path").and_then(Value::as_str),
            record.get("name").and_then(Value::as_str),
            record.get("want").and_then(Value::as_str),
        ) else {
            continue;
        };
        if !task_name(name) || !matches!(want, "running" | "stopped") {
            continue;
        }
        let mut clean = Map::new();
        clean.insert("repoId".into(), Value::String(repo_id.into()));
        clean.insert("path".into(), Value::String(path.into()));
        clean.insert("name".into(), Value::String(name.into()));
        clean.insert("want".into(), Value::String(want.into()));
        for field in ["startedAt", "exitedAt"] {
            if let Some(value) = record.get(field).filter(|value| value.is_number()) {
                clean.insert(field.into(), value.clone());
            }
        }
        if let Some(value) = record.get("exitCode")
            && (value.is_null() || value.is_number())
        {
            clean.insert("exitCode".into(), value.clone());
        }
        if let Some(value) = record.get("fails")
            && integer_number(value)
            && value.as_f64().is_some_and(|number| number > 0.0)
        {
            clean.insert("fails".into(), value.clone());
        }
        if record.get("gaveUp") == Some(&Value::Bool(true)) {
            clean.insert("gaveUp".into(), Value::Bool(true));
        }
        if let Some(tree) = record.get("tree").and_then(Value::as_object)
            && let (Some(id), Some(dir), Some(branch)) = (
                tree.get("id").and_then(Value::as_str),
                tree.get("dir").and_then(Value::as_str),
                tree.get("branch").and_then(Value::as_str),
            )
        {
            let mut clean_tree = Map::new();
            clean_tree.insert("id".into(), Value::String(id.into()));
            clean_tree.insert("dir".into(), Value::String(dir.into()));
            clean_tree.insert("branch".into(), Value::String(branch.into()));
            clean.insert("tree".into(), Value::Object(clean_tree));
        }
        if let Some(ports) = record.get("ports").and_then(Value::as_array)
            && !ports.is_empty()
            && ports.iter().all(integer_number)
        {
            clean.insert("ports".into(), Value::Array(ports.clone()));
        }
        if record.get("stack") == Some(&Value::Bool(true)) {
            clean.insert("stack".into(), Value::Bool(true));
        }
        out.insert(id, Value::Object(clean));
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct LogFile {
    pub term_id: String,
    pub mtime: f64,
}

/// `definedFrom()`: an unlooked-up id is gone, while a host lookup that could
/// not be answered remains unknown (`None`).
pub fn defined_from(known: &HashMap<String, Option<bool>>, id: &str) -> Option<bool> {
    known.get(id).copied().unwrap_or(Some(false))
}

/// Logs are removable only when their task has no live session, no definition
/// and has been untouched longer than the configured age.
pub fn expired_task_logs<F>(
    logs: &[LogFile],
    live: &HashSet<String>,
    defined: F,
    now: f64,
    age: f64,
) -> Vec<String>
where
    F: Fn(&str) -> Option<bool>,
{
    logs.iter()
        .filter(|log| {
            !live.contains(&log.term_id)
                && defined(&log.term_id) == Some(false)
                && now - log.mtime > age
        })
        .map(|log| log.term_id.clone())
        .collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReapInput {
    pub dead: bool,
    pub exited_at: Option<u64>,
    pub viewers: u64,
}

pub fn reapable(input: ReapInput, now: u64, reap_ms: u64) -> bool {
    input.dead
        && input
            .exited_at
            .is_some_and(|at| now.saturating_sub(at) > reap_ms)
        && input.viewers == 0
}

/// Records for tasks that are gone and have no session.
pub fn stale_wants<F>(state: &Map<String, Value>, live: &HashSet<String>, defined: F) -> Vec<String>
where
    F: Fn(&str) -> Option<bool>,
{
    state
        .keys()
        .filter(|id| !live.contains(*id) && defined(id) == Some(false))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_names() {
        let n = |s: &str| is_task_name(Some(&json!(s)));
        assert!(n("dev"));
        assert!(n("test.watch-2"));
        assert!(!n("Dev"));
        assert!(!n("-x"));
        assert!(!n(&"a".repeat(41)));
        assert!(!is_task_name(Some(&json!(1))));
        assert!(!is_task_name(None));
    }

    #[test]
    fn cwd_stays_inside_the_repo() {
        assert_eq!(cwd_error("ui"), None);
        assert!(cwd_error("/etc").is_some());
        assert!(cwd_error("ui/../..").is_some());
    }

    #[test]
    fn a_patch_is_validated_field_by_field() {
        assert_eq!(
            normalize_task_patch(&json!({"name": "dev", "cmd": " bun run dev ", "keep": true})),
            Ok(json!({"name": "dev", "cmd": "bun run dev", "keep": true}))
        );
        assert_eq!(
            normalize_task_patch(&json!({"name": "dev", "cwd": "./"})),
            Ok(json!({"name": "dev", "cwd": "."}))
        );
        assert_eq!(
            normalize_task_patch(&json!({"name": "dev", "cwd": ""})),
            Ok(json!({"name": "dev", "cwd": "."}))
        );
        assert!(normalize_task_patch(&json!({"name": "dev", "cmd": "a\nb"})).is_err());
        assert!(normalize_task_patch(&json!({"name": "dev", "keep": "yes"})).is_err());
        assert!(normalize_task_patch(&json!({"name": "Bad"})).is_err());
        assert!(normalize_task_patch(&json!({"name": "x", "cwd": "../out"})).is_err());
        assert_eq!(
            normalize_task_patch(&json!({"cmd": "x"})),
            Err("bad task name: undefined".into())
        );
        assert_eq!(
            normalize_task_patch(&json!({"name": "Bad"})),
            Err("bad task name: \"Bad\"".into())
        );
    }

    #[test]
    fn the_repo_file_keeps_good_entries_and_reports_bad_ones() {
        let (patches, errors) = parse_task_file(
            &json!([{"name": "a", "cmd": "x"}, {"name": "B"}, {"name": "a", "cmd": "y"}])
                .to_string(),
        );
        assert_eq!(patches, [json!({"name": "a", "cmd": "x"})]);
        assert_eq!(errors.len(), 2);
        assert_eq!(parse_task_file("{").1, [".canopy/tasks.json is not JSON"]);
        assert_eq!(
            parse_task_file("{}").1,
            [".canopy/tasks.json is a list of tasks"]
        );
    }

    #[test]
    fn package_json_scripts_run_through_bun_lifecycle_hooks_left_out() {
        let pkg = json!({"scripts": {"dev": "vite", "test:watch": "vitest", "prebuild": "x", "build": "tsc", "postinstall": "y", "my script": "z"}}).to_string();
        assert_eq!(
            parse_scripts(&pkg),
            [
                json!({"name": "dev", "cmd": "bun run dev", "dev": true}),
                json!({"name": "test-watch", "cmd": "bun run test:watch"}),
                json!({"name": "build", "cmd": "bun run build"}),
                json!({"name": "my-script", "cmd": "bun run 'my script'"}),
            ]
        );
        assert!(parse_scripts("not json").is_empty());
        assert!(parse_scripts("{}").is_empty());
    }

    #[test]
    fn cargo_a_package_runs_a_bare_workspace_does_not() {
        let cmds =
            |t: &str| -> Vec<Value> { parse_cargo(t).iter().map(|x| x["cmd"].clone()).collect() };
        assert_eq!(
            cmds("[package]\nname = \"x\""),
            [
                json!("cargo build"),
                json!("cargo test"),
                json!("cargo run")
            ]
        );
        assert_eq!(
            cmds("[workspace]\nmembers = []"),
            [json!("cargo build"), json!("cargo test")]
        );
        assert!(parse_cargo("").is_empty());
    }

    #[test]
    fn make_plain_targets_only() {
        let mk = [
            "all: build",
            ".PHONY: all",
            "%.o: %.c",
            "CC := gcc",
            "lint:",
            "\techo lint",
            "a b: c",
            "all: again",
        ]
        .join("\n");
        assert_eq!(
            parse_make_targets(&mk),
            [
                json!({"name": "all", "cmd": "make all"}),
                json!({"name": "lint", "cmd": "make lint"}),
            ]
        );
    }

    #[test]
    fn the_first_manifest_wins_a_name() {
        let t = detect_tasks(&TaskFiles {
            pkg: Some(json!({"scripts": {"build": "tsc"}}).to_string()),
            cargo: Some("[package]".into()),
            make: Some("build:\nextra:".into()),
            ..TaskFiles::default()
        });
        let got: Vec<String> = t
            .iter()
            .map(|x| {
                format!(
                    "{}={}",
                    x["name"].as_str().unwrap(),
                    x["cmd"].as_str().unwrap()
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                "build=bun run build",
                "test=cargo test",
                "run=cargo run",
                "extra=make extra"
            ]
        );
    }

    #[test]
    fn the_file_dump_splits_back_into_files() {
        let out = "\x1epackage.json\n{\"a\":1}\n\x1eMakefile\nall:\n\x1e.canopy/gates.json\n{}\n";
        assert_eq!(
            parse_task_files(out),
            TaskFiles {
                pkg: Some("{\"a\":1}\n".into()),
                make: Some("all:\n".into()),
                gates: Some("{}\n".into()),
                ..TaskFiles::default()
            }
        );
        assert_eq!(parse_task_files(""), TaskFiles::default());
    }

    #[test]
    fn a_good_env_reads_and_one_that_does_not_says_why_under_the_tasks_name() {
        assert_eq!(
            normalize_task_patch(&json!({"name": "dev", "env": {"PORT": "${PORT}", "DEBUG": "1"}})),
            Ok(json!({"name": "dev", "env": {"PORT": "${PORT}", "DEBUG": "1"}}))
        );
        for (env, want) in [
            (json!(["PORT"]), "dev: env is an object of names and values"),
            (
                json!({"1BAD": "x"}),
                "dev: env: \"1BAD\" is not a variable name",
            ),
            (json!({"A": 1}), "dev: env: A is one line of text"),
            (json!({"A": "x\ny"}), "dev: env: A is one line of text"),
            (
                json!({"A": "${HOME}"}),
                "dev: env: ${HOME} is not PORT, PORT_2 to PORT_9 or WORKTREE",
            ),
        ] {
            assert_eq!(
                normalize_task_patch(&json!({"name": "dev", "env": env})),
                Err(want.into())
            );
        }
    }

    #[test]
    fn a_plain_dollar_sign_is_the_shells_not_a_slot() {
        assert_eq!(
            normalize_task_patch(&json!({"name": "dev", "env": {"A": "$HOME/x"}})),
            Ok(json!({"name": "dev", "env": {"A": "$HOME/x"}}))
        );
    }

    #[test]
    fn keys_that_read_as_indexes_come_first_as_javascript_orders_them() {
        let pkg = r#"{"scripts": {"b": "x", "10": "y", "2": "z", "02": "w"}}"#;
        let names: Vec<Value> = parse_scripts(pkg)
            .iter()
            .map(|t| t["name"].clone())
            .collect();
        assert_eq!(names, [json!("2"), json!("10"), json!("b"), json!("02")]);
    }

    #[test]
    fn ports_are_counted_and_filled_in_slot_order() {
        let env = json!({
            "PORT": "${PORT}",
            "URL": "http://localhost:${PORT}/${WORKTREE}",
            "API": "${PORT_2}",
            "THIRD": "${PORT_3}",
            "DEBUG": "1"
        });
        let env = env.as_object().unwrap();
        assert_eq!(port_slots(Some(env)), 3);
        assert_eq!(
            fill_env(Some(env), &[7901, 7902], "/w"),
            json!({
                "PORT": "7901",
                "URL": "http://localhost:7901//w",
                "API": "7902",
                "THIRD": "${PORT_3}",
                "DEBUG": "1"
            })
            .as_object()
            .unwrap()
            .clone()
        );
        assert_eq!(port_slots(None), 0);
        assert!(fill_env::<u16>(None, &[], "/w").is_empty());
    }

    #[test]
    fn merge_layers_and_diff_overrides_match_bun() {
        let detected = vec![
            json!({"name": "dev", "cmd": "bun run dev", "dev": true}),
            json!({"name": "test", "cmd": "bun run test"}),
        ];
        let merged = merge_tasks(
            &detected,
            &[json!({"name": "test", "cmd": "bun test --bail"})],
            &[json!({"name": "dev", "keep": true})],
            true,
        );
        assert_eq!(
            merged.tasks,
            vec![
                json!({"name":"dev","cmd":"bun run dev","dev":true,"source":"canopy","keep":true}),
                json!({"name":"test","cmd":"bun test --bail","source":"repo"}),
            ]
        );
        assert_eq!(
            merge_tasks(
                &detected,
                &[json!({"name":"dev","keep":true,"withPanel":true})],
                &[],
                false,
            )
            .tasks,
            vec![
                json!({
                    "name":"dev",
                    "cmd":"bun run dev",
                    "dev":true,
                    "source":"repo",
                    "suggested":{"keep":true,"withPanel":true}
                }),
                json!({"name":"test","cmd":"bun run test","source":"detected"})
            ]
        );
        let moved = merge_tasks(
            &detected,
            &[json!({"name":"web","cmd":"x","dev":true})],
            &[],
            true,
        );
        assert_eq!(moved.tasks.iter().filter(|t| t["dev"] == true).count(), 1);
        assert!(moved.errors.is_empty());
        let duplicate = merge_tasks(
            &detected,
            &[
                json!({"name":"web","cmd":"x","dev":true}),
                json!({"name":"api","cmd":"y","dev":true}),
            ],
            &[],
            true,
        );
        assert_eq!(
            duplicate.errors,
            vec!["api: only one dev task; web is it".to_string()]
        );
        assert_eq!(
            merge_tasks(&[], &[json!({"name":"a","keep":true})], &[], true).errors,
            vec!["a: no command".to_string()]
        );

        let below = json!({"name":"dev","cmd":"bun run dev","dev":true});
        assert_eq!(
            override_of(
                &json!({"name":"dev","cmd":"bun run dev","dev":true,"keep":false,"withPanel":false}),
                Some(&below),
            ),
            json!({"name":"dev"})
        );
        assert_eq!(
            override_of(
                &json!({"name":"dev","cmd":"vite","dev":true,"keep":false}),
                Some(&below),
            ),
            json!({"name":"dev","cmd":"vite"})
        );
        assert_eq!(
            override_of(&json!({"name":"x","cmd":"a","cwd":"."}), None),
            json!({"name":"x","cmd":"a"})
        );
    }

    #[test]
    fn timing_status_and_pane_reading_match_bun() {
        assert_eq!(
            (1..=8).map(next_delay).collect::<Vec<_>>(),
            vec![1000, 2000, 4000, 8000, 16000, 32000, 60000, 60000]
        );
        assert_eq!(next_delay_with(3, 100, 250), 250);
        let base = StatusInput::default();
        assert_eq!(
            task_status(&StatusInput {
                live: true,
                ..base.clone()
            }),
            "running"
        );
        assert_eq!(
            task_status(&StatusInput {
                live: true,
                dead: true,
                want: Some("running"),
                exited_at: Some(1),
                ..base.clone()
            }),
            "failed"
        );
        assert_eq!(
            task_status(&StatusInput {
                want: Some("stopped"),
                exited_at: Some(1),
                ..base.clone()
            }),
            "stopped"
        );
        assert_eq!(
            task_status(&StatusInput {
                retry_at: Some(5),
                exited_at: Some(1),
                ..base.clone()
            }),
            "backoff"
        );
        for (exit_code, expected) in [(Some(0.0), "exited"), (Some(1.0), "failed")] {
            assert_eq!(
                task_status(&StatusInput {
                    exited_at: Some(1),
                    exit_code,
                    ..base.clone()
                }),
                expected
            );
        }
        assert_eq!(task_status(&base), "idle");
        assert!(listed_task("stopped"));
        assert!(!listed_task("idle"));

        let live = vec![1u8];
        assert_eq!(
            pane_reading(PaneInput::List(live.clone()), true, Some(5), 10, 30),
            PaneReadingResult {
                panes: Some(live),
                since: None
            }
        );
        assert_eq!(
            pane_reading::<u8>(PaneInput::NoAnswer, true, None, 10, 30),
            PaneReadingResult {
                panes: None,
                since: None
            }
        );
        assert_eq!(
            pane_reading::<u8>(PaneInput::NoServer, true, Some(10), 39, 30),
            PaneReadingResult {
                panes: None,
                since: Some(10)
            }
        );
        assert_eq!(
            pane_reading::<u8>(PaneInput::NoServer, true, Some(10), 40, 30),
            PaneReadingResult {
                panes: Some(Vec::new()),
                since: None
            }
        );
        assert_eq!(
            pane_reading::<u8>(PaneInput::NoServer, false, None, 10, 30),
            PaneReadingResult {
                panes: Some(Vec::new()),
                since: None
            }
        );
    }

    #[test]
    fn logs_are_cleaned_and_paged_with_run_markers() {
        assert_eq!(
            plain_lines("\x1b[32mok\x1b[0m\r\n10%\r50%\r100%\nend"),
            ["ok", "100%", "end"]
        );
        assert_eq!(plain_lines("\x1b]0;title\x07x"), ["x"]);
        let raw = [
            "before".to_string(),
            start_mark(1000, "a"),
            "one".into(),
            start_mark(2000, "b"),
            "two".into(),
        ]
        .join("\n");
        let page = log_page(&raw, LogPageOptions::default());
        assert_eq!(
            page.lines
                .iter()
                .map(|line| (line.n, line.text.as_str(), line.at, line.mark))
                .collect::<Vec<_>>(),
            vec![
                (1, "before", None, false),
                (2, "--- started 1000 · a ---", Some(1000.), true),
                (3, "one", Some(1000.), false),
                (4, "--- started 2000 · b ---", Some(2000.), true),
                (5, "two", Some(2000.), false),
            ]
        );
        let hits = log_page(
            "Error a\nfine\nerror b\nERROR c",
            LogPageOptions {
                q: Some("error"),
                limit: Some(2),
                ..LogPageOptions::default()
            },
        );
        assert_eq!(
            hits.lines.iter().map(|line| line.n).collect::<Vec<_>>(),
            [3, 4]
        );
        assert!(hits.more);
        assert_eq!(
            log_page(
                "Error a\nfine\nerror b\nERROR c",
                LogPageOptions {
                    q: Some("error"),
                    before: Some(3),
                    ..LogPageOptions::default()
                },
            )
            .lines
            .iter()
            .map(|line| line.n)
            .collect::<Vec<_>>(),
            [1]
        );
    }

    #[test]
    fn task_log_json_keeps_markers_and_javascript_query_whitespace() {
        let raw = "--- started 9007199254740993 · build ---\n\u{feff}Result\n--- started 42 · bad\u{2028}mark ---";
        let page = log_page(raw, LogPageOptions::default());
        assert!(page.lines[0].mark);
        assert_eq!(page.lines[2].at, Some(9007199254740992.0));
        let page = log_page(
            raw,
            LogPageOptions {
                q: Some("\u{feff}result\u{feff}"),
                ..Default::default()
            },
        );
        let body = serde_json::to_value(page).unwrap();
        assert_eq!(body["lines"].as_array().unwrap().len(), 1);
        assert!(body["lines"][0].get("mark").is_none());
    }

    #[test]
    fn state_and_sweep_discard_bad_records() {
        let a = "a".repeat(32);
        let b = "b".repeat(32);
        let c = "c".repeat(32);
        let mut raw = Map::new();
        raw.insert(
            a.clone(),
            json!({
                "repoId":"r", "path":"/p", "name":"dev", "want":"running",
                "exitCode":1, "exitedAt":5, "fails":2, "gaveUp":true
            }),
        );
        raw.insert(
            b,
            json!({"repoId":"r","path":"/p","name":"Bad","want":"running"}),
        );
        raw.insert(c, json!("nope"));
        raw.insert(
            "short".into(),
            json!({"repoId":"r","path":"/p","name":"dev","want":"running"}),
        );
        let text = Value::Object(raw).to_string();
        let clean = parse_task_state(&text);
        assert_eq!(clean.len(), 1);
        assert_eq!(clean[&a]["fails"], 2);
        let mut tree_raw = Map::new();
        tree_raw.insert(
            a.clone(),
            json!({
                "repoId":"r","path":"/p","name":"dev","want":"running",
                "tree":{"id":"t","dir":"/w/t","branch":"run/t"},
                "ports":[7901],
                "stack":true
            }),
        );
        let tree_state = parse_task_state(&Value::Object(tree_raw).to_string());
        assert_eq!(tree_state[&a]["stack"], true);
        assert_eq!(tree_state[&a]["tree"]["branch"], "run/t");

        let known = HashMap::from([("host".to_string(), None), ("yes".to_string(), Some(true))]);
        assert_eq!(
            [
                defined_from(&known, "host"),
                defined_from(&known, "yes"),
                defined_from(&known, "nobody")
            ],
            [None, Some(true), Some(false)]
        );
        let logs = vec![
            LogFile {
                term_id: "live".into(),
                mtime: 0.0,
            },
            LogFile {
                term_id: "defined".into(),
                mtime: 0.0,
            },
            LogFile {
                term_id: "unknown".into(),
                mtime: 0.0,
            },
            LogFile {
                term_id: "fresh".into(),
                mtime: 8.0 * 86_400_000.0 - 1.0,
            },
            LogFile {
                term_id: "gone".into(),
                mtime: 0.0,
            },
        ];
        let live = HashSet::from(["live".to_string()]);
        let defined = |id: &str| match id {
            "defined" => Some(true),
            "unknown" => None,
            _ => Some(false),
        };
        assert_eq!(
            expired_task_logs(
                &logs,
                &live,
                defined,
                8.0 * 86_400_000.0,
                7.0 * 86_400_000.0
            ),
            ["gone"]
        );
        assert!(reapable(
            ReapInput {
                dead: true,
                exited_at: Some(0),
                viewers: 0
            },
            3_600_001,
            3_600_000
        ));
        assert!(!reapable(
            ReapInput {
                dead: true,
                exited_at: Some(0),
                viewers: 1
            },
            3_600_001,
            3_600_000
        ));
        let mut state = Map::new();
        state.insert("a".into(), json!({"name":"a"}));
        state.insert("b".into(), json!({"name":"b"}));
        assert_eq!(
            stale_wants(&state, &HashSet::from(["a".to_string()]), |id| {
                if id == "b" { Some(true) } else { Some(false) }
            }),
            Vec::<String>::new()
        );
    }
}
