//! The sweep's small durable store (`src/core/sweepstore.ts`): swept chats,
//! the capped pass log, the scheduled ask and the last fire time. Values stay
//! JSON because the server's sweep planner already speaks the wire shapes.

use crate::harness::is_harness;
use crate::jsjson::{self, stringify_pretty};
use crate::keep::SWEPT_DAYS;
use crate::pathx::join;
use crate::sweep::SWEEP_KINDS;
use crate::types::now_ms;
use serde_json::{Map, Value, json};
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

const DAY_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;
const LOG_KEEP: usize = 50;

static WRITE_COUNT: AtomicU64 = AtomicU64::new(0);
static STORE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

/// `<config>/sweep`.
pub fn sweep_dir(config_dir: &str) -> String {
    join(config_dir, "sweep")
}

/// `AGENT_EFFORTS` in types.ts.
pub const AGENT_EFFORTS: &[&str] = &["default", "low", "medium", "high", "xhigh", "max", "ultra"];

fn strings(v: Option<&Value>) -> Option<&Vec<Value>> {
    v.and_then(Value::as_array)
        .filter(|a| a.iter().all(Value::is_string))
}

/// `parseEquip()`: the equip rebuilt in its own key order, `pluginsOff`
/// only when it is a list of strings, or None for one of another shape.
pub fn parse_equip(v: &Value) -> Option<Value> {
    let o = v.as_object()?;
    let loadout = o.get("loadout").filter(|x| x.is_string())?;
    let model = o.get("model").filter(|x| x.is_string())?;
    let effort = o
        .get("effort")
        .filter(|x| x.as_str().is_some_and(|e| AGENT_EFFORTS.contains(&e)))?;
    let skills = strings(o.get("skills"))?;
    let mcp = strings(o.get("mcp"))?;
    let off = o.get("off").filter(|x| x.is_number())?;
    let mut out = Map::new();
    out.insert("loadout".into(), loadout.clone());
    out.insert("model".into(), model.clone());
    out.insert("effort".into(), effort.clone());
    out.insert("skills".into(), json!(skills));
    out.insert("mcp".into(), json!(mcp));
    out.insert("off".into(), off.clone());
    if let Some(p) = strings(o.get("pluginsOff")) {
        out.insert("pluginsOff".into(), json!(p));
    }
    Some(Value::Object(out))
}

fn is_time(v: Option<&Value>) -> bool {
    v.and_then(Value::as_f64).is_some_and(|n| n.is_finite())
}

fn is_bool(v: Option<&Value>) -> bool {
    v.is_some_and(Value::is_boolean)
}

fn parse_chat(v: &Value) -> Option<Value> {
    let o = v.as_object()?;
    let run_id = o.get("runId").and_then(Value::as_str)?;
    let repo_id = o.get("repoId").and_then(Value::as_str)?;
    let harness = o.get("harness").and_then(Value::as_str)?;
    let session = o.get("session").and_then(Value::as_str)?;
    let title = o.get("title").and_then(Value::as_str)?;
    if !is_harness(harness) || !is_time(o.get("sweptAt")) {
        return None;
    }
    let mut out = Map::new();
    out.insert("runId".into(), Value::String(run_id.into()));
    out.insert("repoId".into(), Value::String(repo_id.into()));
    out.insert("harness".into(), Value::String(harness.into()));
    out.insert("session".into(), Value::String(session.into()));
    out.insert("title".into(), Value::String(title.into()));
    out.insert(
        "sweptAt".into(),
        o.get("sweptAt").cloned().unwrap_or(Value::Null),
    );
    if let Some(equip) = o.get("equip").and_then(parse_equip) {
        out.insert("equip".into(), equip);
    }
    if let Some(name) = o
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        out.insert("name".into(), Value::String(name.into()));
    }
    Some(Value::Object(out))
}

fn parse_outcome(v: &Value) -> Option<Value> {
    let o = v.as_object()?;
    o.get("key").and_then(Value::as_str)?;
    let result = o.get("result").and_then(Value::as_str)?;
    if !["closed", "in use now", "gone", "failed"].contains(&result) {
        return None;
    }
    if o.get("why").is_some_and(|why| !why.is_string()) {
        return None;
    }
    Some(v.clone())
}

fn parse_item(v: &Value) -> Option<Value> {
    let o = v.as_object()?;
    let kind = o.get("kind").and_then(Value::as_str)?;
    let repo_id_ok = o
        .get("repoId")
        .is_some_and(|id| id.is_null() || id.is_string());
    if o.get("key").and_then(Value::as_str).is_none()
        || !SWEEP_KINDS.contains(&kind)
        || o.get("id").and_then(Value::as_str).is_none()
        || !repo_id_ok
        || o.get("where").and_then(Value::as_str).is_none()
        || o.get("title").and_then(Value::as_str).is_none()
        || !is_time(o.get("idleSince"))
        || o.get("why").and_then(Value::as_str).is_none()
        || !is_bool(o.get("closable"))
        || !is_bool(o.get("checked"))
        || (o.get("handOnly").is_some() && !is_bool(o.get("handOnly")))
        || !is_bool(o.get("auto"))
    {
        return None;
    }
    let mut out = o.clone();
    out.insert(
        "handOnly".into(),
        Value::Bool(o.get("handOnly").and_then(Value::as_bool).unwrap_or(false)),
    );
    Some(Value::Object(out))
}

fn parse_entry(v: &Value) -> Option<Value> {
    let o = v.as_object()?;
    let at = o.get("at").cloned().filter(|_| is_time(o.get("at")))?;
    let by = o.get("by").and_then(Value::as_str)?;
    if !matches!(by, "eric" | "schedule") {
        return None;
    }
    let outcomes = o
        .get("outcomes")?
        .as_array()?
        .iter()
        .filter_map(parse_outcome)
        .collect();
    let items = o
        .get("items")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_item).collect())
        .unwrap_or_default();
    let mut out = Map::new();
    out.insert("at".into(), at);
    out.insert("by".into(), Value::String(by.into()));
    out.insert("outcomes".into(), Value::Array(outcomes));
    out.insert("items".into(), Value::Array(items));
    Some(Value::Object(out))
}

fn read_json(config_dir: &str, name: &str) -> Option<Value> {
    let text = jsjson::read_text(&join(&sweep_dir(config_dir), name)).ok()?;
    jsjson::parse(&text).ok().flatten()
}

fn read_list(config_dir: &str, name: &str, parse: fn(&Value) -> Option<Value>) -> Vec<Value> {
    read_json(config_dir, name)
        .and_then(|value| value.as_array().cloned())
        .map(|values| values.iter().filter_map(parse).collect())
        .unwrap_or_default()
}

fn write_json(config_dir: &str, name: &str, value: &Value) -> Result<(), String> {
    let dir = sweep_dir(config_dir);
    std::fs::create_dir_all(&dir).map_err(|e| crate::fserr::bun_message(&e, "mkdir", &dir))?;
    let path = join(&dir, name);
    let suffix = WRITE_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    let temporary = format!("{path}.tmp-{}-{suffix}", std::process::id());
    let text = format!("{}\n", stringify_pretty(value));
    let result = std::fs::write(&temporary, text)
        .map_err(|e| crate::fserr::bun_message(&e, "open", &temporary))
        .and_then(|()| {
            std::fs::rename(&temporary, &path)
                .map_err(|e| crate::fserr::bun_rename_message(&e, &temporary, &path))
        });
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

fn locked<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let lock = STORE_LOCK.get_or_init(|| Mutex::new(())).lock();
    let _guard = lock.unwrap_or_else(|poisoned| poisoned.into_inner());
    f()
}

fn fresh(value: &Value, now: f64) -> bool {
    value
        .get("sweptAt")
        .and_then(Value::as_f64)
        .is_some_and(|at| at >= now - SWEPT_DAYS * DAY_MS)
}

/// Read valid swept chats still inside the fourteen-day retention window.
pub fn read_swept_chats(config_dir: &str) -> Vec<Value> {
    read_swept_chats_at(config_dir, now_ms().max(0) as f64)
}

/// Deterministic form of [`read_swept_chats`] for fixtures.
pub fn read_swept_chats_at(config_dir: &str, now: f64) -> Vec<Value> {
    read_list(config_dir, "chats.json", parse_chat)
        .into_iter()
        .filter(|chat| fresh(chat, now))
        .collect()
}

/// Add or replace one swept chat, preserving the file's list order.
pub fn add_swept_chat(config_dir: &str, chat: &Value) -> Result<(), String> {
    locked(|| {
        let run_id = chat.get("runId").and_then(Value::as_str);
        let rest: Vec<Value> = read_swept_chats(config_dir)
            .into_iter()
            .filter(|old| old.get("runId").and_then(Value::as_str) != run_id)
            .collect();
        let mut all = rest;
        all.push(chat.clone());
        write_json(config_dir, "chats.json", &Value::Array(all))
    })
}

/// Remove and return one swept chat, or None when it is absent/expired.
pub fn take_swept_chat(config_dir: &str, run_id: &str) -> Result<Option<Value>, String> {
    locked(|| {
        let all = read_swept_chats(config_dir);
        let Some(index) = all
            .iter()
            .position(|chat| chat.get("runId").and_then(Value::as_str) == Some(run_id))
        else {
            return Ok(None);
        };
        let mut rest = all;
        let hit = rest.remove(index);
        write_json(config_dir, "chats.json", &Value::Array(rest))?;
        Ok(Some(hit))
    })
}

/// Append a pass log and retain only its newest fifty entries.
pub fn append_log(config_dir: &str, entry: &Value) -> Result<(), String> {
    locked(|| {
        let mut log = read_log(config_dir);
        log.push(entry.clone());
        if log.len() > LOG_KEEP {
            log.drain(..log.len() - LOG_KEEP);
        }
        write_json(config_dir, "log.json", &Value::Array(log))
    })
}

/// Read valid pass-log entries; malformed entries and nested values are
/// discarded at the same level as Bun's `each` helper.
pub fn read_log(config_dir: &str) -> Vec<Value> {
    read_list(config_dir, "log.json", parse_entry)
}

/// Read the scheduled ask, or None when the file/list has no valid entries.
pub fn read_ask(config_dir: &str) -> Option<Vec<Value>> {
    let items = read_list(config_dir, "ask.json", parse_item);
    (!items.is_empty()).then_some(items)
}

/// Replace the scheduled ask; None or an empty slice clears it.
pub fn write_ask(config_dir: &str, items: Option<&[Value]>) -> Result<(), String> {
    locked(|| {
        let value = match items.filter(|items| !items.is_empty()) {
            Some(items) => Value::Array(items.to_vec()),
            None => Value::Null,
        };
        write_json(config_dir, "ask.json", &value)
    })
}

/// Read the last scheduled fire time, or None when its state does not read.
pub fn read_last_fire(config_dir: &str) -> Option<f64> {
    read_json(config_dir, "state.json")
        .as_ref()
        .and_then(|state| state.as_object())
        .and_then(|state| state.get("lastFire"))
        .and_then(Value::as_f64)
        .filter(|at| at.is_finite())
}

/// Record the last scheduled fire time. Non-finite Rust inputs match
/// `JSON.stringify`'s conversion of NaN/Infinity to null.
pub fn write_last_fire(config_dir: &str, at: f64) -> Result<(), String> {
    let value = if at.is_finite() {
        Value::from(at)
    } else {
        Value::Null
    };
    locked(|| write_json(config_dir, "state.json", &json!({"lastFire": value})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn an_equip_is_rebuilt_in_its_own_order_and_a_wrong_one_is_none() {
        let equip = json!({ "off": 2, "loadout": "quick", "model": "haiku", "effort": "low", "skills": ["a"], "mcp": ["probe"], "extra": 1 });
        assert_eq!(
            serde_json::to_string(&parse_equip(&equip).unwrap()).unwrap(),
            r#"{"loadout":"quick","model":"haiku","effort":"low","skills":["a"],"mcp":["probe"],"off":2}"#
        );
        let with = json!({ "loadout": "q", "model": "m", "effort": "max", "skills": [], "mcp": [], "off": 0, "pluginsOff": ["p"] });
        assert_eq!(parse_equip(&with).unwrap()["pluginsOff"], json!(["p"]));
        for bad in [
            json!({ "loadout": "q", "model": "m", "effort": "loud", "skills": [], "mcp": [], "off": 0 }),
            json!({ "loadout": "q", "model": "m", "effort": "low", "skills": [], "mcp": "probe", "off": 0 }),
            json!({ "loadout": "q", "model": "m", "effort": "low", "skills": [], "mcp": [], "off": "2" }),
            json!("quick"),
            Value::Null,
        ] {
            assert_eq!(parse_equip(&bad), None);
        }
    }

    fn chat(run_id: &str, swept_at: f64) -> Value {
        json!({
            "runId": run_id,
            "repoId": "r",
            "harness": "claude",
            "session": format!("s-{run_id}"),
            "title": format!("chat {run_id}"),
            "sweptAt": swept_at,
        })
    }

    fn item(id: &str) -> Value {
        json!({
            "key": format!("shell:{id}"),
            "kind": "shell",
            "id": id,
            "repoId": "r",
            "where": "r",
            "title": "shell",
            "idleSince": 1,
            "why": "running vim, no input or output for 30h",
            "closable": true,
            "checked": false,
            "handOnly": true,
            "auto": false,
        })
    }

    fn put(config: &str, name: &str, value: &str) {
        let dir = sweep_dir(config);
        fs::create_dir_all(&dir).unwrap();
        fs::write(join(&dir, name), value).unwrap();
    }

    #[test]
    fn swept_chats_are_added_taken_and_expired_without_bad_records() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().to_str().unwrap();
        let now = now_ms().max(0) as f64;
        add_swept_chat(config, &chat("a", now)).unwrap();
        add_swept_chat(config, &chat("b", now)).unwrap();
        let chats = read_swept_chats_at(config, now);
        assert_eq!(
            chats
                .iter()
                .map(|v| v["runId"].as_str())
                .collect::<Vec<_>>(),
            vec![Some("a"), Some("b")]
        );
        assert_eq!(
            take_swept_chat(config, "a").unwrap().unwrap()["session"],
            "s-a"
        );
        assert!(take_swept_chat(config, "a").unwrap().is_none());

        put(
            config,
            "chats.json",
            &serde_json::to_string(&json!([
                null,
                {"runId":"bad","repoId":"r","harness":"gpt","session":"s","title":"t","sweptAt":now},
                chat("old", now - (SWEPT_DAYS + 1.0) * DAY_MS),
                chat("new", now - (SWEPT_DAYS - 1.0) * DAY_MS),
            ]))
            .unwrap(),
        );
        assert_eq!(
            read_swept_chats_at(config, now)
                .iter()
                .map(|v| v["runId"].as_str())
                .collect::<Vec<_>>(),
            vec![Some("new")]
        );
    }

    #[test]
    fn malformed_nested_log_values_are_filtered_and_log_is_capped() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().to_str().unwrap();
        let good = json!({
            "at": 4,
            "by": "schedule",
            "outcomes": [
                {"key":"shell:t","result":"closed"},
                {"key":5,"result":"closed"},
                {"key":"run:r","result":"exploded"},
                null,
            ],
            "items": [item("t"), {"key":"x"}, null],
        });
        put(
            config,
            "log.json",
            &serde_json::to_string(&json!([
                null,
                {"at":1,"by":"eric","items":[]},
                {"at":2,"by":"eric","outcomes":"closed","items":[]},
                {"at":3,"by":"someone","outcomes":[],"items":[]},
                good,
            ]))
            .unwrap(),
        );
        assert_eq!(
            read_log(config),
            vec![json!({
                "at": 4,
                "by": "schedule",
                "outcomes": [{"key":"shell:t","result":"closed"}],
                "items": [item("t")],
            })]
        );
        for at in 5..=55 {
            append_log(
                config,
                &json!({"at":at,"by":"eric","outcomes":[],"items":[]}),
            )
            .unwrap();
        }
        let log = read_log(config);
        assert_eq!(log.len(), LOG_KEEP);
        assert_eq!(log.first().unwrap()["at"], 6);
        assert_eq!(log.last().unwrap()["at"], 55);
    }

    #[test]
    fn ask_and_last_fire_round_trip_and_clear_atomically() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().to_str().unwrap();
        assert!(read_ask(config).is_none());
        let items = vec![item("a"), item("b")];
        write_ask(config, Some(&items)).unwrap();
        assert_eq!(read_ask(config), Some(items));
        write_ask(config, None).unwrap();
        assert!(read_ask(config).is_none());

        put(
            config,
            "ask.json",
            &serde_json::to_string(&json!([
                {"key":"x"},
                {"key":"bad","kind":"shell","id":"bad","repoId":"r","where":"r","title":"shell","idleSince":1,"why":"w","closable":"yes","checked":false,"handOnly":false,"auto":false},
                item("ok"),
            ]))
            .unwrap(),
        );
        assert_eq!(read_ask(config), Some(vec![item("ok")]));
        put(config, "ask.json", "[null,3]");
        assert!(read_ask(config).is_none());
        put(config, "ask.json", r#"{"key":"shell:a"}"#);
        assert!(read_ask(config).is_none());

        assert!(read_last_fire(config).is_none());
        write_last_fire(config, 1234.0).unwrap();
        assert_eq!(read_last_fire(config), Some(1234.0));
        put(config, "state.json", r#"{"lastFire":"soon"}"#);
        assert!(read_last_fire(config).is_none());

        let text = fs::read_to_string(join(&sweep_dir(config), "state.json")).unwrap();
        assert!(text.contains("lastFire"));
        assert!(fs::read_dir(sweep_dir(config)).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".tmp-")
        }));
    }
}
