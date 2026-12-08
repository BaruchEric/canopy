//! Where canopy keeps its state, and `config.json` (`src/core/store.ts`).
//!
//! Two reads: `load_config` gives the parts the ported code reads typed
//! (`CanopyConfig`, the scan's depth and ignore list) with the file kept
//! as raw JSON; `load_config_at` gives the whole config as `normalize`
//! makes it, every field repaired, as a JSON value in the TypeScript's key
//! order. `save_config_at` writes that value back as `saveConfig` does
//! (`JSON.stringify(cfg, null, 2)` and a newline, to a temporary file of
//! its own renamed over config.json), and `with_config_at` is
//! `withConfig`'s read, change and write, one at a time in this process.
//! So what either CLI writes is byte for byte what the other would, which
//! `store/config-shapes.json` (written by the TypeScript's own saveConfig,
//! `scripts/gen-config-fixtures.ts`) checks. The sources (`addSource`,
//! `removeSource` and their names) sit on top. The other setters
//! (`setHarness`, `setWarm`, `setRepoAgent` and the rest) and the readers
//! over the config (`agentFor`, `launchFor`, `tasksFor`) wait on the code
//! that calls them.
//!
//! A config.json JavaScript reads but serde_json cannot hold (a lone
//! surrogate escape, a number past a double, nesting past 128) is
//! `LoadError::Unheld`, never moved aside as unreadable: the TypeScript
//! would read it, so a caller hands such a run to the TypeScript CLI.
//! The capacity settings are normalized by `capacity.rs`, which ports
//! `normalizeCapacity` with the rest of core/capacity.ts.

pub mod workspaces;

use crate::fserr::{bun_message, bun_rename_message};
use crate::jsjson::{self, Unheld, stringify_pretty};
use crate::pathx::{join, js_trim};
use serde_json::{Map, Value, json};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// `$CANOPY_CONFIG_DIR`, else `~/.config/canopy`. An empty variable counts
/// as set, as `??` has it.
pub fn config_dir() -> String {
    if let Some(d) = std::env::var_os("CANOPY_CONFIG_DIR") {
        return d.to_string_lossy().into_owned();
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
    crate::pathx::join(&home, ".config/canopy")
}

pub fn config_path() -> String {
    crate::pathx::join(&config_dir(), "config.json")
}

/// The config, as far as the ported code reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct CanopyConfig {
    /// how deep the scan walks below a root
    pub max_depth: f64,
    /// folder names the scan skips, on top of the defaults
    pub ignore: Vec<String>,
    /// the whole file as read, for the parts not ported yet
    pub raw: Value,
}

impl Default for CanopyConfig {
    fn default() -> Self {
        Self {
            max_depth: 4.0,
            ignore: vec![],
            raw: Value::Object(Default::default()),
        }
    }
}

/// Merge over defaults, repairing fields whose type is wrong.
pub fn normalize(parsed: Value) -> CanopyConfig {
    let base = CanopyConfig::default();
    let max_depth = parsed
        .get("maxDepth")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .unwrap_or(base.max_depth);
    let ignore = parsed
        .get("ignore")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    CanopyConfig {
        max_depth,
        ignore,
        raw: parsed,
    }
}

/// Read the config's typed parts. A missing file is a first run. An
/// unreadable one is moved aside to `config.json.corrupt-<ms>` rather than
/// lost, as the TypeScript does, and defaults are used. A valid value that
/// is not an object spreads to nothing the typed parts read.
pub fn load_config() -> std::io::Result<CanopyConfig> {
    match read_parsed(&config_dir()) {
        Ok(Some(v)) => Ok(normalize(v)),
        Ok(None) => Ok(CanopyConfig::default()),
        Err(e) => Err(std::io::Error::other(e.to_string())),
    }
}

/* ---------- the whole config: normalize, load and save ---------- */

/// Why the config could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    /// the file would not read, in Bun's words
    Io(String),
    /// JavaScript reads the file but serde_json cannot hold what it holds
    Unheld,
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Io(e) => f.write_str(e),
            LoadError::Unheld => f.write_str(
                "config.json holds JSON the Rust port cannot read yet (a lone surrogate escape, a number past a double, or nesting past 128); run the TypeScript CLI",
            ),
        }
    }
}

/// The file in `dir` as `JSON.parse` reads it: None for a missing file and
/// for one that is not JSON, which is moved aside first, as `loadConfig`
/// does; both read as the defaults.
fn read_parsed(dir: &str) -> Result<Option<Value>, LoadError> {
    let path = join(dir, "config.json");
    let raw = match jsjson::read_text(&path) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::IsADirectory => {
            return Err(LoadError::Io(bun_message(&e, "read", "")));
        }
        Err(e) => return Err(LoadError::Io(bun_message(&e, "open", &path))),
    };
    match jsjson::parse(&raw) {
        // a string's characters spread one UTF-16 unit each, and half a
        // pair is nothing a Rust string holds
        Ok(Some(Value::String(s))) if s.chars().any(|c| c.len_utf16() > 1) => {
            Err(LoadError::Unheld)
        }
        Ok(Some(v)) => Ok(Some(v)),
        Ok(None) => {
            let backup = format!("{path}.corrupt-{}", crate::types::now_ms());
            let _ = std::fs::rename(&path, &backup);
            eprintln!("canopy: unreadable config, moved to {backup}");
            Ok(None)
        }
        Err(Unheld) => Err(LoadError::Unheld),
    }
}

/// Why the config here is one JavaScript reads and serde_json cannot hold,
/// or None when it is not. A verb that reads such a file is refused, so a
/// person can fix it, where `load_config` would move it aside as broken.
/// Reads only.
pub fn config_unheld() -> Option<String> {
    config_unheld_in(&jsjson::read_text(&config_path()).ok()?)
}

/// `config_unheld` on a config's text: serde_json's own words for a lone
/// surrogate escape, a number past f64 or nesting past 128 (each with its
/// line and column), or what is wrong with a file that is one string
/// whose characters JavaScript would spread one UTF-16 unit apiece.
pub fn config_unheld_in(raw: &str) -> Option<String> {
    match jsjson::parse(raw) {
        Err(Unheld) => Some(
            serde_json::from_str::<Value>(raw)
                .err()
                .map_or_else(|| "serde_json cannot hold it".into(), |e| e.to_string()),
        ),
        Ok(Some(Value::String(s))) if s.chars().any(|c| c.len_utf16() > 1) => {
            Some("it is one JSON string, not an object, with a character past U+FFFF in it".into())
        }
        _ => None,
    }
}

/// `DEFAULT_PORT`.
pub const DEFAULT_PORT: i64 = 7850;

/// `LIBRARY_SYNC_MODES` in core/libsync.ts.
pub const LIBRARY_SYNC_MODES: [&str; 3] = ["off", "dry", "on"];

/// `normalizeCapacity()` from canopy-core's `capacity.rs`, as the JSON the
/// config holds: the keys in `CapacitySettings`' order, a whole number
/// with no point.
fn capacity_json(v: Option<&Value>) -> Value {
    serde_json::to_value(crate::capacity::normalize_capacity(v)).unwrap_or(Value::Null)
}

/// `defaults()`: a fresh config, keys in the TypeScript's order. It has no
/// `agentWorkflows` or `agentTasks`: `normalize` adds those, so a config
/// saved from a missing file has neither and one saved from `{}` has both.
pub fn defaults() -> Value {
    let mut m = Map::new();
    let mut put = |k: &str, v: Value| {
        m.insert(k.into(), v);
    };
    put("port", json!(DEFAULT_PORT));
    put("maxDepth", json!(4));
    for k in ["ignore", "workspaces", "recentRoots", "sources"] {
        put(k, json!([]));
    }
    put("historyBin", Value::Null);
    for k in [
        "agents",
        "profiles",
        "agentRoles",
        "launchers",
        "tasks",
        "health",
        "warm",
    ] {
        put(k, json!({}));
    }
    put("capacity", capacity_json(None));
    put("archived", json!([]));
    put("favorites", json!([]));
    put("harness", Value::Null);
    put("fetch", json!(true));
    put("keepShells", json!(false));
    put("tailchanNotify", json!(false));
    put("self", Value::Null);
    put("peers", json!([]));
    put("peerSync", json!("off"));
    put("librarySync", json!("off"));
    put("seed", json!(crate::peers::DEFAULT_SEED));
    put("backends", json!([]));
    put("extendOwners", json!([]));
    put("ranger", crate::ranger::ranger_defaults());
    put("sweep", crate::sweep::default_sweep());
    put("awake", json!("off"));
    put("push", crate::types::normalize_push(None));
    Value::Object(m)
}

/// A map whose keys a normalizer assigned with `out[key] = value`: a
/// `__proto__` key set the object's prototype there and is no key of it.
fn assigned(mut m: Map<String, Value>) -> Value {
    m.shift_remove("__proto__");
    Value::Object(m)
}

/// `normalizeWarm()`: machine-owned warm worktree counts, only whole
/// counts from 1 to `WARM_MAX` under a path that is not empty.
fn normalize_warm(v: Option<&Value>) -> Value {
    let mut out = Map::new();
    if let Some(o) = v.and_then(Value::as_object) {
        for (path, count) in o {
            let ok = count
                .as_f64()
                .is_some_and(|n| n.fract() == 0.0 && (1.0..=crate::warm::WARM_MAX).contains(&n));
            if !path.is_empty() && ok {
                out.insert(path.clone(), count.clone());
            }
        }
    }
    // Object.fromEntries makes every key its own, `__proto__` too
    Value::Object(out)
}

/// `normalizeHealth()`: canopy's own checks per repo path; a bad entry
/// drops, the rest stay, and a repo with none is left out.
fn normalize_health(v: Option<&Value>) -> Value {
    let mut out = Map::new();
    if let Some(o) = v.and_then(Value::as_object) {
        for (path, list) in o {
            let (checks, _) = crate::repohealth::normalize_checks(list);
            if !checks.is_empty() {
                out.insert(path.clone(), Value::Array(checks));
            }
        }
    }
    assigned(out)
}

/// `normalizeTasks()`: task overrides by repo path, each patch checked as a
/// repo file's is; a patch that names its task and nothing else, and a
/// repo with none left, are left out.
fn normalize_tasks(v: Option<&Value>) -> Value {
    let mut out = Map::new();
    if let Some(o) = v.and_then(Value::as_object) {
        for (path, list) in o {
            let Some(list) = list.as_array() else {
                continue;
            };
            let kept: Vec<Value> = list
                .iter()
                .filter_map(|p| crate::tasks::normalize_task_patch(p).ok())
                .filter(|p| p.as_object().is_some_and(|o| o.len() > 1))
                .collect();
            if !kept.is_empty() {
                out.insert(path.clone(), Value::Array(kept));
            }
        }
    }
    assigned(out)
}

/// `isStoredSource()`: a hand-edited source survives only when every field
/// it needs is there; a half entry would later become a repo id nothing
/// can resolve.
pub fn is_stored_source(v: &Value) -> bool {
    let Some(s) = v.as_object() else { return false };
    let text = |k: &str| s.get(k).and_then(Value::as_str);
    if text("id").is_none_or(|i| i.is_empty() || i == crate::types::LAUNCH_SOURCE) {
        return false;
    }
    if text("label").is_none() {
        return false;
    }
    if text("kind") == Some("forgejo") {
        return text("url").is_some_and(|u| !u.is_empty())
            && s.get("tokenFile").is_none_or(Value::is_string);
    }
    if text("path").is_none() {
        return false;
    }
    match text("kind") {
        Some("local") => true,
        Some("ssh") => text("host").is_some_and(|h| !h.is_empty()),
        _ => false,
    }
}

/// `/^[A-Za-z0-9](?:[A-Za-z0-9-]{0,38})$/`: a GitHub login.
fn is_owner(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=39).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
}

/// `normalize()`: the parsed file merged over `defaults()` and every field
/// repaired, keys where `{ ...defaults(), ...parsed, repaired }` puts them:
/// the defaults' keys first, then the file's own others in its order, then
/// `agentWorkflows` and `agentTasks` when the file had neither.
pub fn normalize_config(parsed: &Value) -> Value {
    let Value::Object(mut cfg) = defaults() else {
        unreachable!("defaults() is an object")
    };
    for (k, v) in crate::js::spread(parsed) {
        cfg.insert(k, v);
    }
    let merged = cfg.clone();
    let got = |k: &str| merged.get(k);
    let raw = Value::Object(merged.clone());
    let null = Value::Null;
    let at = |k: &str| got(k).unwrap_or(&null);
    let list = |k: &str| {
        got(k)
            .filter(|v| v.is_array())
            .cloned()
            .unwrap_or(json!([]))
    };
    let number_or = |k: &str, d: i64| {
        got(k)
            .filter(|v| v.is_number())
            .cloned()
            .unwrap_or(json!(d))
    };
    let bool_or = |k: &str, d: bool| {
        got(k)
            .filter(|v| v.is_boolean())
            .cloned()
            .unwrap_or(json!(d))
    };
    let word_of = |k: &str, words: &[&str], d: &str| {
        got(k)
            .and_then(Value::as_str)
            .filter(|w| words.contains(w))
            .map_or_else(|| json!(d), |w| json!(w))
    };
    let mut put = |k: &str, v: Value| {
        cfg.insert(k.into(), v);
    };
    put("port", number_or("port", DEFAULT_PORT));
    put("maxDepth", number_or("maxDepth", 4));
    put("ignore", list("ignore"));
    put("recentRoots", list("recentRoots"));
    let sources: Vec<Value> = at("sources")
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| is_stored_source(s))
        .cloned()
        .collect();
    put("sources", Value::Array(sources));
    put(
        "historyBin",
        got("historyBin")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map_or(Value::Null, |s| json!(s)),
    );
    put("workspaces", Value::Array(workspaces(&raw)));
    put(
        "agents",
        assigned(crate::route::normalize_repo_agents(at("agents"))),
    );
    put(
        "profiles",
        Value::Object(crate::route::normalize_profiles(at("profiles"))),
    );
    put(
        "agentRoles",
        Value::Object(crate::route::normalize_roles(at("agentRoles"))),
    );
    put(
        "agentWorkflows",
        Value::Object(crate::route::normalize_named_picks(at("agentWorkflows"))),
    );
    put(
        "agentTasks",
        Value::Object(crate::route::normalize_named_picks(at("agentTasks"))),
    );
    put(
        "launchers",
        assigned(crate::launch::normalize_launchers(at("launchers"))),
    );
    put("tasks", normalize_tasks(got("tasks")));
    put("health", normalize_health(got("health")));
    put("warm", normalize_warm(got("warm")));
    put("capacity", capacity_json(got("capacity")));
    put("archived", json!(paths_of(&raw, "archived")));
    put("favorites", json!(paths_of(&raw, "favorites")));
    put(
        "harness",
        harness_paths(&raw).map_or(Value::Null, |h| json!(h)),
    );
    put("fetch", bool_or("fetch", true));
    put("keepShells", bool_or("keepShells", false));
    put("tailchanNotify", bool_or("tailchanNotify", false));
    put(
        "self",
        got("self")
            .and_then(Value::as_str)
            .filter(|s| crate::peers::is_peer_name(s))
            .map_or(Value::Null, |s| json!(s)),
    );
    put(
        "peers",
        // a peer serializes in normalizePeers' key order
        serde_json::to_value(crate::peers::normalize_peers(at("peers")))
            .unwrap_or_else(|_| Value::Array(Vec::new())),
    );
    put(
        "peerSync",
        word_of("peerSync", &crate::peers::PEER_SYNC, "off"),
    );
    put(
        "librarySync",
        word_of("librarySync", &LIBRARY_SYNC_MODES, "off"),
    );
    put(
        "seed",
        Value::Array(
            crate::peers::normalize_seed(Some(at("seed")))
                .into_iter()
                .map(Value::String)
                .collect(),
        ),
    );
    put(
        "backends",
        Value::Array(crate::backends::normalize_backends(at("backends"))),
    );
    let mut owners: Vec<Value> = vec![];
    for o in at("extendOwners").as_array().into_iter().flatten() {
        if o.as_str().is_some_and(is_owner) && !owners.contains(o) {
            owners.push(o.clone());
        }
    }
    put("extendOwners", Value::Array(owners));
    put("ranger", crate::ranger::normalize_ranger(got("ranger")));
    put("sweep", crate::sweep::normalize_sweep(got("sweep")));
    put("awake", word_of("awake", crate::types::AWAKE_MODES, "off"));
    put("push", crate::types::normalize_push(got("push")));
    Value::Object(cfg)
}

/// `loadConfig()` on the config in `dir`: the whole config as `normalize`
/// makes it. A missing file and one that is not JSON (moved aside first)
/// are `defaults()`.
pub fn load_config_at(dir: &str) -> Result<Value, LoadError> {
    Ok(match read_parsed(dir)? {
        Some(v) => normalize_config(&v),
        None => defaults(),
    })
}

/// `loadConfig()` on this machine's config.
pub fn load_config_value() -> Result<Value, LoadError> {
    load_config_at(&config_dir())
}

/// tells one write's temporary file from another's in the same process
static SAVES: AtomicU64 = AtomicU64::new(0);

/// `saveConfig()` into `dir`: the folder made if missing, then the config
/// as `JSON.stringify(cfg, null, 2)` and a newline, written to a temporary
/// file of its own (`config.json.tmp-<pid>-<n>`) and renamed over
/// config.json, so a crash mid-write leaves the old config whole and two
/// writes never share a file. Errors are Bun's words.
pub fn save_config_at(dir: &str, cfg: &Value) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| bun_message(&e, "mkdir", dir))?;
    let path = join(dir, "config.json");
    let n = SAVES.fetch_add(1, Ordering::SeqCst) + 1;
    let tmp = format!("{path}.tmp-{}-{n}", std::process::id());
    std::fs::write(&tmp, format!("{}\n", stringify_pretty(cfg)))
        .map_err(|e| bun_message(&e, "open", &tmp))?;
    std::fs::rename(&tmp, &path).map_err(|e| bun_rename_message(&e, &tmp, &path))
}

/// `saveConfig()` on this machine's config.
pub fn save_config(cfg: &Value) -> Result<(), String> {
    save_config_at(&config_dir(), cfg)
}

/// one read-change-write at a time in this process (`withConfig`'s queue)
static WRITING: Mutex<()> = Mutex::new(());

/// `withConfig()`: load the config in `dir`, hand it to `f`, and save what
/// `f` left, one call at a time in this process so two never load the same
/// base and clobber each other. A failed read, or `f` saying no, saves
/// nothing.
pub fn with_config_at<T>(
    dir: &str,
    f: impl FnOnce(&mut Value) -> Result<T, String>,
) -> Result<T, String> {
    let _turn = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let mut cfg = load_config_at(dir).map_err(|e| e.to_string())?;
    let out = f(&mut cfg)?;
    save_config_at(dir, &cfg)?;
    Ok(out)
}

/// Move a launch root to the front of the ten most recent roots.
pub fn remember_root_at(dir: &str, root: &str) -> Result<(), String> {
    with_config_at(dir, |cfg| {
        let roots = cfg["recentRoots"]
            .as_array_mut()
            .expect("normalized recentRoots");
        roots.retain(|entry| entry.as_str() != Some(root));
        roots.insert(0, Value::String(root.into()));
        roots.truncate(10);
        Ok(())
    })
}

/// The initial scan supplies the harness paths once. An explicitly empty
/// list is a saved choice, including when another caller has just set it.
pub fn seed_harness_at(dir: &str, found: &[String]) -> Result<Vec<String>, String> {
    with_config_at(dir, |cfg| {
        if cfg["harness"].is_null() {
            cfg["harness"] = json!(distinct_paths(found.iter().map(String::as_str)));
        }
        Ok(paths_of(cfg, "harness"))
    })
}

/// All four launcher lines for a checkout, including blank defaults.
pub fn launch_for(cfg: &Value, path: &str) -> Value {
    crate::launch::normalize_launch(&cfg["launchers"][path])
}

/// Save the settings for one checkout. Four blank lines remove the entry.
pub fn set_launch_at(dir: &str, path: &str, settings: &Value) -> Result<Value, String> {
    with_config_at(dir, |cfg| Ok(store_launch(cfg, path, settings)))
}

/// `setProfile`: saves or deletes a named profile and returns the full `AgentRoutes`.
pub fn set_profile_at(dir: &str, name: &str, settings: Option<Value>) -> Result<Value, String> {
    with_config_at(dir, |cfg| {
        let mut next = cfg["profiles"].as_object().cloned().unwrap_or_default();
        match settings {
            Some(s) => {
                next.insert(name.into(), s);
            }
            None => {
                next.shift_remove(name);
            }
        }
        cfg["profiles"] = Value::Object(crate::route::normalize_profiles(&Value::Object(next)));
        Ok(crate::route::Routing::from_config(cfg).routes())
    })
}

/// `setRole`: points a role at a pick, or clears it with `None`.
pub fn set_role_at(dir: &str, role: &str, pick: Option<Value>) -> Result<Value, String> {
    with_config_at(dir, |cfg| {
        let mut next = cfg["agentRoles"].as_object().cloned().unwrap_or_default();
        match pick.and_then(|p| crate::route::normalize_pick(&p)) {
            Some(p) => {
                next.insert(role.into(), p);
            }
            None => {
                next.shift_remove(role);
            }
        }
        cfg["agentRoles"] = Value::Object(next);
        Ok(crate::route::Routing::from_config(cfg).routes())
    })
}

/// `setAgentScope`: points a workflow or task scope at a pick, or clears it with `None`.
pub fn set_agent_scope_at(
    dir: &str,
    kind: &str,
    name: &str,
    pick: Option<Value>,
) -> Result<Value, String> {
    with_config_at(dir, |cfg| {
        let key = if kind == "workflow" {
            "agentWorkflows"
        } else {
            "agentTasks"
        };
        let mut next = cfg[key].as_object().cloned().unwrap_or_default();
        match pick {
            Some(p) => {
                next.insert(name.into(), p);
            }
            None => {
                next.shift_remove(name);
            }
        }
        cfg[key] = Value::Object(crate::route::normalize_named_picks(&Value::Object(next)));
        Ok(crate::route::Routing::from_config(cfg).routes())
    })
}

/// `setRepoAgent`: stores a repo's override; an empty one removes the entry.
pub fn set_repo_agent_at(dir: &str, path: &str, agent: &Value) -> Result<Value, String> {
    with_config_at(dir, |cfg| {
        let a = crate::route::normalize_repo_agent(agent);
        let agents = cfg["agents"].as_object_mut().expect("normalized agents");
        if crate::route::is_empty_repo_agent(&a) {
            agents.shift_remove(path);
        } else {
            agents.insert(path.into(), Value::Object(a));
        }
        Ok(crate::route::Routing::from_config(cfg).routes())
    })
}

/// `setRepoAll`: sets (or clears) only a repo's whole-repo pick, keeping per-role picks.
pub fn set_repo_all_at(dir: &str, path: &str, all: Option<Value>) -> Result<Value, String> {
    with_config_at(dir, |cfg| {
        let mut rest = crate::route::normalize_repo_agent(
            cfg["agents"]
                .as_object()
                .and_then(|m| m.get(path))
                .unwrap_or(&Value::Null),
        );
        match all {
            Some(a) => {
                rest.insert("all".into(), a);
            }
            None => {
                rest.shift_remove("all");
            }
        }
        let a = crate::route::normalize_repo_agent(&Value::Object(rest));
        let agents = cfg["agents"].as_object_mut().expect("normalized agents");
        if crate::route::is_empty_repo_agent(&a) {
            agents.shift_remove(path);
        } else {
            agents.insert(path.into(), Value::Object(a));
        }
        Ok(crate::route::Routing::from_config(cfg).routes())
    })
}

/// `setWarm`: sets or clears a repo's warm worktree count (0..=WARM_MAX).
pub fn set_warm_at(dir: &str, path: &str, n: Option<u32>) -> Result<u32, String> {
    let max = crate::warm::WARM_MAX as u32;
    if let Some(v) = n
        && v > max
    {
        return Err(format!("warm must be a whole number from 0 to {max}"));
    }
    with_config_at(dir, |cfg| {
        let warm = cfg["warm"].as_object_mut().expect("normalized warm");
        match n {
            None | Some(0) => {
                warm.shift_remove(path);
            }
            Some(v) => {
                warm.insert(path.into(), json!(v));
            }
        }
        Ok(crate::warm::warm_for(cfg, path) as u32)
    })
}

/// The local CLI may set any subset of the four lines. Merge against the
/// same locked config that is written, keeping changes from another command.
pub fn patch_launch_at(dir: &str, path: &str, lines: Map<String, Value>) -> Result<(), String> {
    with_config_at(dir, |cfg| {
        let mut settings = launch_for(cfg, path);
        settings
            .as_object_mut()
            .expect("normalized launcher")
            .extend(lines);
        store_launch(cfg, path, &settings);
        Ok(())
    })
}

fn store_launch(cfg: &mut Value, path: &str, settings: &Value) -> Value {
    let settings = crate::launch::normalize_launch(settings);
    let launchers = cfg["launchers"]
        .as_object_mut()
        .expect("normalized launchers");
    if crate::launch::is_default_launch(&settings) {
        launchers.shift_remove(path);
    } else {
        launchers.insert(path.into(), settings);
    }
    Value::Object(launchers.clone())
}

/// Replace one named entry from a per-checkout list. The config lock covers
/// reading the other entries as well as saving the new list.
fn set_named_at(
    dir: &str,
    section: &str,
    path: &str,
    name: &str,
    entry: Option<Value>,
) -> Result<(), String> {
    with_config_at(dir, |cfg| {
        let repos = cfg[section]
            .as_object_mut()
            .expect("normalized per-repo config");
        let mut list = repos
            .get(path)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        list.retain(|row| row["name"] != name);
        if let Some(value) = entry {
            list.push(value);
        }
        if list.is_empty() {
            repos.shift_remove(path);
        } else {
            repos.insert(path.into(), Value::Array(list));
        }
        Ok(())
    })
}

pub fn set_task_at(dir: &str, path: &str, name: &str, patch: Option<Value>) -> Result<(), String> {
    let value = patch
        .filter(|p| p.as_object().is_some_and(|p| p.len() > 1))
        .map(|mut p| {
            p["name"] = Value::from(name);
            p
        });
    set_named_at(dir, "tasks", path, name, value)
}

pub fn set_health_check_at(
    dir: &str,
    path: &str,
    name: &str,
    check: Option<Value>,
) -> Result<(), String> {
    set_named_at(dir, "health", path, name, check)
}

/* ---------- sources ---------- */

/// A folder to add (`SourceInput`): a local path, a path on an ssh host,
/// or a Forgejo forge by address with the path of its token's file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceInput {
    Local {
        path: String,
        label: Option<String>,
    },
    Ssh {
        host: String,
        path: String,
        label: Option<String>,
    },
    Forgejo {
        url: String,
        token_file: Option<String>,
        label: Option<String>,
    },
}

impl SourceInput {
    fn label(&self) -> Option<&str> {
        match self {
            SourceInput::Local { label, .. }
            | SourceInput::Ssh { label, .. }
            | SourceInput::Forgejo { label, .. } => label.as_deref(),
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            SourceInput::Local { .. } => "local",
            SourceInput::Ssh { .. } => "ssh",
            SourceInput::Forgejo { .. } => "forgejo",
        }
    }
}

/// `slugify()`: a label as an id, lowercase, one dash between words,
/// nothing a URL or a repo id would trip on; `source` when nothing is left.
pub fn slugify(label: &str) -> String {
    let mut slug = String::new();
    let mut dash = false;
    for c in label.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
            dash = false;
        } else if !dash {
            slug.push('-');
            dash = true;
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        "source".into()
    } else {
        slug.into()
    }
}

/// `uniqueId()`: the first of `base`, `base-2`, `base-3`… not taken, and
/// never the launch root's id.
pub fn unique_id(base: &str, taken: &[String]) -> String {
    let used = |id: &str| id == crate::types::LAUNCH_SOURCE || taken.iter().any(|t| t == id);
    if !used(base) {
        return base.into();
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|id| !used(id))
        .unwrap_or_default()
}

/// `defaultLabel()`: the folder's own name (with the host for ssh), or the
/// forge's hostname.
pub fn default_label(input: &SourceInput) -> String {
    match input {
        SourceInput::Forgejo { url, .. } => {
            // /^[a-z]+:\/\//i off the front
            let scheme = url.bytes().take_while(u8::is_ascii_alphabetic).count();
            let rest = if scheme > 0 && url[scheme..].starts_with("://") {
                &url[scheme + 3..]
            } else {
                url.as_str()
            };
            let host = rest.split('/').next().unwrap_or("");
            let name = host.split(':').next().unwrap_or("");
            if name.is_empty() {
                url.clone()
            } else {
                name.into()
            }
        }
        SourceInput::Local { path, .. } | SourceInput::Ssh { path, .. } => {
            let trimmed = path.trim_end_matches('/');
            let last = trimmed.rsplit('/').next().unwrap_or("");
            let base = if last.is_empty() { path.as_str() } else { last };
            match input {
                SourceInput::Ssh { host, .. } => format!("{host}:{base}"),
                _ => base.into(),
            }
        }
    }
}

/// `samePlace()`: a stored source at the place the input names.
fn same_place(a: &SourceInput, b: &Value) -> bool {
    let text = |k: &str| b.get(k).and_then(Value::as_str);
    if text("kind") != Some(a.kind()) {
        return false;
    }
    match a {
        SourceInput::Forgejo { url, .. } => text("url") == Some(url.as_str()),
        SourceInput::Local { path, .. } => text("path") == Some(path.as_str()),
        SourceInput::Ssh { host, path, .. } => {
            text("path") == Some(path.as_str()) && text("host") == Some(host.as_str())
        }
    }
}

/// `addSource()` in the config in `dir`: the source stored as given (the
/// caller resolves a local path), under an id made from its label, or a
/// refusal when its place is already a source. Returns what was stored.
pub fn add_source_at(dir: &str, input: &SourceInput) -> Result<Value, String> {
    with_config_at(dir, |cfg| {
        let sources = cfg["sources"].as_array().cloned().unwrap_or_default();
        if let Some(dup) = sources.iter().find(|s| same_place(input, s)) {
            return Err(format!(
                "already added as {}",
                crate::js::field(dup, "label")
            ));
        }
        let label = input
            .label()
            .map(js_trim)
            .filter(|l| !l.is_empty())
            .map_or_else(|| default_label(input), String::from);
        let taken: Vec<String> = sources.iter().map(|s| crate::js::field(s, "id")).collect();
        let id = unique_id(&slugify(&label), &taken);
        let stored = match input {
            SourceInput::Forgejo {
                url, token_file, ..
            } => {
                let mut s = json!({ "id": id, "label": label, "kind": "forgejo", "url": url });
                if let Some(t) = token_file.as_deref().filter(|t| !t.is_empty()) {
                    s["tokenFile"] = json!(t);
                }
                s
            }
            SourceInput::Ssh { host, path, .. } => {
                json!({ "id": id, "label": label, "kind": "ssh", "host": host, "path": path })
            }
            SourceInput::Local { path, .. } => {
                json!({ "id": id, "label": label, "kind": "local", "path": path })
            }
        };
        let mut list = sources;
        list.push(stored.clone());
        cfg["sources"] = Value::Array(list);
        Ok(stored)
    })
}

/// `removeSource()` in the config in `dir`: the config saved without the
/// source of that id (saved even when none had it), and the sources left.
pub fn remove_source_at(dir: &str, id: &str) -> Result<Vec<Value>, String> {
    with_config_at(dir, |cfg| {
        let left: Vec<Value> = cfg["sources"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| s.get("id").and_then(Value::as_str) != Some(id))
            .cloned()
            .collect();
        cfg["sources"] = Value::Array(left.clone());
        Ok(left)
    })
}

/// `loadConfigReadOnly()`: the config, read without ever writing anything:
/// no quarantine rename of a corrupt file, no folder made. A missing file
/// still means "this machine never configured anything" (the defaults); a
/// file that is there but will not read, is not JSON, or is JSON but not a
/// plain object is None, for the caller to refuse on. The peer gate
/// answers a peer's ssh key with it and must leave no mark on the machine
/// it serves.
pub fn load_config_read_only() -> Option<CanopyConfig> {
    let raw = match std::fs::read(config_path()) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(CanopyConfig::default()),
        Err(_) => return None,
    };
    let text = String::from_utf8_lossy(&raw);
    match serde_json::from_str::<Value>(&text) {
        Ok(v) if v.is_object() => Some(normalize(v)),
        _ => None,
    }
}

/// A number as JavaScript's `String(n)` prints it (`js::number_string`).
pub fn js_number(n: f64) -> String {
    crate::js::number_string(n)
}

/* ---------- the config's other fields, read from `raw` as `normalize` does ---------- */

/// the colors a workspace may carry
pub const WS_COLORS: [&str; 5] = ["moss", "lichen", "rust", "sky", "bark"];

/// One stored workspace, or None for junk; a primary that is not a member
/// and a color that is not one of `WS_COLORS` are left out.
pub fn normalize_workspace(v: &Value) -> Option<Value> {
    let w = v.as_object()?;
    let name = w.get("name")?.as_str()?;
    let repos: Vec<&str> = w
        .get("repos")?
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let mut out = serde_json::Map::new();
    out.insert("name".into(), Value::from(name));
    out.insert("repos".into(), Value::from(repos.clone()));
    if let Some(p) = w
        .get("primary")
        .and_then(Value::as_str)
        .filter(|p| repos.contains(p))
    {
        out.insert("primary".into(), Value::from(p));
    }
    if let Some(c) = w
        .get("color")
        .and_then(Value::as_str)
        .filter(|c| WS_COLORS.contains(c))
    {
        out.insert("color".into(), Value::from(c));
    }
    Some(Value::Object(out))
}

/// The config's workspaces, junk left out.
pub fn workspaces(raw: &Value) -> Vec<Value> {
    raw.get("workspaces")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(normalize_workspace).collect())
        .unwrap_or_default()
}

/// A boolean field, else its default.
pub fn flag(raw: &Value, key: &str, default: bool) -> bool {
    raw.get(key).and_then(Value::as_bool).unwrap_or(default)
}

/// A list of paths: strings, none empty, the first of each kept (`paths`).
pub fn paths_of(raw: &Value, key: &str) -> Vec<String> {
    distinct_paths(
        raw.get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str),
    )
}

fn distinct_paths<'a>(paths: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for p in paths {
        if !p.is_empty() && !out.iter().any(|x| x == p) {
            out.push(p.into());
        }
    }
    out
}

/// The config's `harness` list: null when the field is not a list yet.
pub fn harness_paths(raw: &Value) -> Option<Vec<String>> {
    raw.get("harness")
        .filter(|v| v.is_array())
        .map(|_| paths_of(raw, "harness"))
}

/// The extra folders the config names (`isStoredSource`): an id that is
/// not the launch root's, a label, and a local path, an ssh host and path,
/// or a forge url.
pub fn stored_sources(raw: &Value) -> Vec<crate::types::Source> {
    use crate::types::{Source, SourcePlace};
    let text = |s: &Value, k: &str| s.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    raw.get("sources")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|s| is_stored_source(s))
        .map(|s| Source {
            id: text(s, "id"),
            place: match s["kind"].as_str() {
                Some("forgejo") => SourcePlace::Forgejo {
                    url: text(s, "url"),
                    token_file: s.get("tokenFile").and_then(Value::as_str).map(String::from),
                },
                Some("ssh") => SourcePlace::Ssh {
                    host: text(s, "host"),
                    path: text(s, "path"),
                },
                _ => SourcePlace::Local {
                    path: text(s, "path"),
                },
            },
            label: text(s, "label"),
            launch: false,
        })
        .collect()
}

/// `providersDir()`: this machine's folder of Claude provider settings
/// files, `<configDir>/providers`.
pub fn providers_dir() -> String {
    crate::pathx::join(&config_dir(), "providers")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn workspaces_drop_junk_and_a_primary_or_color_that_does_not_fit() {
        let w = workspaces(&json!({ "workspaces": [
            { "name": "both", "repos": ["/a", 3, "/b"], "primary": "/c", "color": "nope" },
            { "name": "one", "repos": ["/a"], "primary": "/a", "color": "sky" },
            { "name": 5, "repos": [] },
            { "name": "no repos" }
        ]}));
        assert_eq!(
            w,
            vec![
                json!({ "name": "both", "repos": ["/a", "/b"] }),
                json!({ "name": "one", "repos": ["/a"], "primary": "/a", "color": "sky" }),
            ]
        );
    }

    #[test]
    fn stored_sources_keep_the_kinds_a_source_can_be() {
        let s = stored_sources(&json!({ "sources": [
            { "id": "x", "label": "X", "kind": "local", "path": "/x" },
            { "id": "launch", "label": "L", "kind": "local", "path": "/l" },
            { "id": "s", "label": "S", "kind": "ssh", "host": "", "path": "/s" },
            { "id": "f", "label": "F", "kind": "forgejo", "url": "https://git.example", "tokenFile": 3 },
            { "id": "g", "label": "G", "kind": "forgejo", "url": "https://git.example" }
        ]}));
        assert_eq!(
            s.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["x", "g"]
        );
    }

    #[test]
    fn paths_keep_the_first_of_each_and_harness_stays_null_until_a_list() {
        let raw = json!({ "favorites": ["/a", "", "/a", 3, "/b"], "harness": "x" });
        assert_eq!(paths_of(&raw, "favorites"), ["/a", "/b"]);
        assert_eq!(harness_paths(&raw), None);
        assert_eq!(harness_paths(&json!({ "harness": [] })), Some(vec![]));
    }

    #[test]
    fn repairs_wrong_types() {
        let c = normalize(json!({"maxDepth": "deep", "ignore": ["a", 3, "b"]}));
        assert_eq!(c.max_depth, 4.0);
        assert_eq!(c.ignore, vec!["a", "b"]);
        let c = normalize(json!({"maxDepth": 2, "ignore": null}));
        assert_eq!(c.max_depth, 2.0);
        assert!(c.ignore.is_empty());
    }

    #[test]
    fn numbers_print_like_javascript() {
        assert_eq!(js_number(5.0), "5");
        assert_eq!(js_number(3.5), "3.5");
    }
}

/// store.test.ts and the config shapes the TypeScript saved
#[cfg(test)]
mod config_tests;
