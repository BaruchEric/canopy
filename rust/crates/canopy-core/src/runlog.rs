//! Local run transcripts (`src/core/runlog.ts`):
//! `<runs>/<id>/{wire.jsonl,wire.jsonl.gz,run.json}` and an atomic
//! `index.json`. canopy adds its own start, in, tick, cut and end lines to
//! the harness's wire. Payload redaction is `redact.rs`'s.
//!
//! What is written is what the TypeScript writes, byte for byte: run.json
//! is the snapshot's JSON with its own key order and a newline, index.json
//! the heads' JSON and a newline, each wire line as JavaScript stringifies
//! it. Files are 0600 and folders 0700, opened with O_NOFOLLOW and refused
//! when not a regular, singly linked file. The TypeScript's one promise
//! queue for index work is one global mutex here. The gzip is flate2's:
//! its compressed bytes differ from Bun's, the text inside is the same, and
//! the readers read either.
//!
//! Two places part from Bun on purpose: a head-only record (a wire with no
//! run.json) is timed by its file's mtime in whole milliseconds, where
//! Bun's `mtimeMs` keeps the fraction; and a wire line JavaScript would
//! parse but serde_json cannot hold (a lone surrogate escape, a number past
//! a double) is redacted as plain text rather than as JSON.

use crate::fserr::{bun_message, bun_rename_message};
use crate::harness::is_harness;
use crate::js::{num as js_num, number_string};
use crate::jsjson::to_js;
use crate::pathx::join;
use crate::redact::{
    Applied, Secret, is_plain_setting, redact_argv, redact_line, secret_values, secret_values_of,
};
use crate::runtypes::{KeptRunHead, Run, RunStatus, WireDir};
use crate::term::{PRIVATE_ENV, TRIGGER_ENV_PREFIX};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

/// a wire past this many bytes is cut
pub const RUN_LOG_MAX: u64 = 50 * 1024 * 1024;
/// Out lines carry no time of their own: one comes after a `tick` line once
/// this long has passed since canopy's last line, so a replay can space the
/// steps it folds out of the wire (FR-043 plan 2).
pub const WIRE_TICK: i64 = 250;
pub const WIRE: &str = "wire.jsonl";
pub const WIRE_GZ: &str = "wire.jsonl.gz";
pub const RUN_FILE: &str = "run.json";
pub const INDEX: &str = "index.json";
const REJECTED: &str = ".privacy-rejected";

/// `RUN_ID`: `^[A-Za-z0-9_-]{1,64}$`.
pub fn is_run_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `runsDir()`: `<config dir>/runs`.
pub fn runs_dir() -> String {
    join(&crate::store::config_dir(), "runs")
}

/// What a transcript says when it stops (`onError`).
pub type OnError = Arc<dyn Fn(String) + Send + Sync>;

/// A clock in unix ms (`now`).
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// `RunLogPrivacy`: routing and schema facts may coincide with ordinary
/// CANOPY context values (`secrets`); private and applied credentials and
/// caller tokens (`credentials`) never receive that exemption.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunLogPrivacy {
    pub secrets: Vec<Secret>,
    pub credentials: Vec<Secret>,
}

/// `RunLogger`: opens each run's transcript.
pub trait RunLogger: Send + Sync {
    /// `open(run, argv, env, onError)`: the run's log, or None when it could
    /// not be opened (`on_error` has said why).
    fn open(
        &self,
        run: &Run,
        argv: &[String],
        env: &[(String, String)],
        on_error: OnError,
    ) -> Option<Arc<RunLog>>;
}

/// Why a transcript operation failed: a credential that collides with a
/// required metadata fact, or anything else in words.
#[derive(Debug, Clone, PartialEq)]
enum LogErr {
    Collision,
    Msg(String),
}

impl LogErr {
    fn text(&self) -> String {
        match self {
            LogErr::Collision => "credential collides with required transcript metadata".into(),
            LogErr::Msg(m) => m.clone(),
        }
    }
}

impl From<String> for LogErr {
    fn from(m: String) -> LogErr {
        LogErr::Msg(m)
    }
}

impl From<&str> for LogErr {
    fn from(m: &str) -> LogErr {
        LogErr::Msg(m.to_string())
    }
}

type Res<T> = Result<T, LogErr>;

/// Test stand-ins for the fs calls the TypeScript tests spy on.
#[cfg(test)]
pub(crate) mod faults {
    use std::cell::RefCell;

    #[derive(Default)]
    pub struct Faults {
        /// an open of a path containing this fails
        pub open: Option<String>,
        /// a recursive removal of exactly this path fails
        pub rm: Option<String>,
        /// with `rm`: the removal takes the rejection marker first
        pub partial: bool,
        /// every append fails with these words
        pub write: Option<String>,
        /// removals of `rm` tried
        pub rm_tries: usize,
    }

    thread_local! {
        pub static FAULTS: RefCell<Faults> = RefCell::new(Faults::default());
    }

    pub fn reset() {
        FAULTS.with(|f| *f.borrow_mut() = Faults::default());
    }
}

#[cfg(test)]
fn fault_open(path: &str) -> std::io::Result<()> {
    faults::FAULTS.with(|f| match &f.borrow().open {
        Some(part) if path.contains(part.as_str()) => {
            Err(std::io::Error::other("synthetic marker creation failure"))
        }
        _ => Ok(()),
    })
}

#[cfg(not(test))]
fn fault_open(_path: &str) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
fn fault_rm(path: &str) -> std::io::Result<()> {
    faults::FAULTS.with(|f| {
        let mut f = f.borrow_mut();
        if f.rm.as_deref() != Some(path) {
            return Ok(());
        }
        f.rm_tries += 1;
        if f.partial {
            let _ = std::fs::remove_file(join(path, REJECTED));
        }
        Err(std::io::Error::other("synthetic removal failure"))
    })
}

#[cfg(not(test))]
fn fault_rm(_path: &str) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
fn fault_write() -> std::io::Result<()> {
    faults::FAULTS.with(|f| match &f.borrow().write {
        Some(words) => Err(std::io::Error::other(words.clone())),
        None => Ok(()),
    })
}

#[cfg(not(test))]
fn fault_write() -> std::io::Result<()> {
    Ok(())
}

/* ---------- the record's shape (isRun) ---------- */

const AGENT_EFFORTS: [&str; 7] = ["default", "low", "medium", "high", "xhigh", "max", "ultra"];
const PRIORITIES: [&str; 3] = ["interactive", "normal", "low"];

fn record(v: &Value) -> Option<&Map<String, Value>> {
    v.as_object()
}

fn text(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::String(_)))
}

fn number(v: Option<&Value>) -> bool {
    v.is_some_and(Value::is_number)
}

fn boolean(v: Option<&Value>) -> bool {
    v.is_some_and(Value::is_boolean)
}

fn strings(v: Option<&Value>) -> bool {
    v.and_then(Value::as_array)
        .is_some_and(|a| a.iter().all(Value::is_string))
}

fn one_of(v: Option<&Value>, values: &[&str]) -> bool {
    v.and_then(Value::as_str)
        .is_some_and(|s| values.contains(&s))
}

fn optional(o: &Map<String, Value>, key: &str, check: impl Fn(Option<&Value>) -> bool) -> bool {
    match o.get(key) {
        None => true,
        some => check(some),
    }
}

fn str_fields(o: &Map<String, Value>, keys: &[&str]) -> bool {
    keys.iter().all(|k| text(o.get(*k)))
}

fn opt_str_fields(o: &Map<String, Value>, keys: &[&str]) -> bool {
    keys.iter().all(|k| optional(o, k, text))
}

fn is_true(v: Option<&Value>) -> bool {
    v == Some(&Value::Bool(true))
}

fn terminal(v: Option<&Value>) -> bool {
    one_of(v, &["done", "failed", "stopped", "limited"])
}

fn harness(v: Option<&Value>) -> bool {
    v.and_then(Value::as_str).is_some_and(is_harness)
}

fn is_branch(v: Option<&Value>) -> bool {
    let Some(o) = v.and_then(record) else {
        return false;
    };
    str_fields(o, &["name", "target", "base", "dir", "origin"])
        && one_of(
            o.get("state"),
            &["working", "ready", "uncommitted", "nothing", "stopped"],
        )
        && opt_str_fields(o, &["work", "group"])
        && optional(o, "openPr", is_true)
        && optional(o, "held", is_true)
}

fn is_step(v: &Value) -> bool {
    let Some(o) = record(v) else { return false };
    text(o.get("id"))
        && number(o.get("at"))
        && one_of(o.get("kind"), &["text", "tool", "note", "user"])
        && opt_str_fields(o, &["text", "parent"])
        && optional(o, "tool", |x| {
            x.and_then(record).is_some_and(|t| {
                str_fields(t, &["name", "title"])
                    && one_of(t.get("status"), &["running", "ok", "error"])
                    && optional(t, "output", text)
                    && optional(t, "paths", strings)
                    && optional(t, "touchesUnknown", is_true)
            })
        })
}

fn is_prompt(v: Option<&Value>) -> bool {
    if v == Some(&Value::Null) {
        return true;
    }
    let Some(o) = v.and_then(record) else {
        return false;
    };
    if !text(o.get("id")) {
        return false;
    }
    match o.get("kind").and_then(Value::as_str) {
        Some("permission") => {
            str_fields(o, &["tool", "title", "detail"])
                && opt_str_fields(o, &["description", "command", "cwd", "noRule"])
                && optional(o, "paths", strings)
        }
        Some("proposal") => text(o.get("plan")) && boolean(o.get("auto")),
        Some("question") => o
            .get("questions")
            .and_then(Value::as_array)
            .is_some_and(|qs| {
                qs.iter().all(|q| {
                    record(q).is_some_and(|q| {
                        str_fields(q, &["question", "header"])
                            && boolean(q.get("multiSelect"))
                            && q.get("options")
                                .and_then(Value::as_array)
                                .is_some_and(|os| {
                                    os.iter().all(|o| {
                                        record(o).is_some_and(|o| {
                                            str_fields(o, &["label", "description"])
                                        })
                                    })
                                })
                    })
                })
            }),
        _ => false,
    }
}

/// `isRun`: a kept record's shape, as the TypeScript checks it.
fn is_run(v: &Value) -> bool {
    let Some(o) = record(v) else { return false };
    let base = str_fields(o, &["id", "repoId", "action", "verb", "progress", "note"])
        && harness(o.get("harness"))
        && terminal(o.get("status"))
        && boolean(o.get("expectsChange"))
        && boolean(o.get("chat"))
        && number(o.get("startedAt"))
        && optional(o, "endedAt", number)
        && o.get("steps")
            .and_then(Value::as_array)
            .is_some_and(|s| s.iter().all(is_step))
        && is_prompt(o.get("prompt"));
    if !base {
        return false;
    }
    opt_str_fields(
        o,
        &[
            "session",
            "by",
            "who",
            "workspace",
            "proposal",
            "error",
            "awayWhy",
            "parent",
            "group",
            "name",
        ],
    ) && optional(o, "nameBy", |x| one_of(x, &["words", "model", "hand"]))
        && optional(o, "kept", is_true)
        && optional(o, "away", boolean)
        && optional(o, "depth", number)
        && optional(o, "canopyTools", is_true)
        && optional(o, "unattended", is_true)
        && optional(o, "priority", |x| one_of(x, &PRIORITIES))
        && optional(o, "outcome", |x| one_of(x, &["changed", "unchanged"]))
        && optional(o, "proposalState", |x| {
            one_of(
                x,
                &[
                    "waiting",
                    "approved",
                    "approved-auto",
                    "sent back",
                    "turned down",
                ],
            )
        })
        && optional(o, "branch", is_branch)
        && optional(o, "limited", |x| {
            x.and_then(record).is_some_and(|l| {
                number(l.get("at"))
                    && text(l.get("text"))
                    && optional(l, "resetsAt", number)
                    && optional(l, "window", |w| one_of(w, &["fiveHour", "weekly"]))
            })
        })
        && optional(o, "flowStep", |x| {
            x.and_then(record).is_some_and(|f| {
                str_fields(f, &["workflow", "step"])
                    && one_of(f.get("source"), &["bundled", "user", "repo"])
            })
        })
        && optional(o, "sideOf", |x| {
            x.and_then(record)
                .is_some_and(|s| str_fields(s, &["run", "title"]))
        })
        && optional(o, "agentSettings", |x| {
            x.and_then(record).is_some_and(|a| {
                harness(a.get("harness"))
                    && text(a.get("model"))
                    && one_of(a.get("effort"), &AGENT_EFFORTS)
                    && optional(a, "provider", text)
            })
        })
        && optional(o, "equip", |x| {
            x.and_then(record).is_some_and(|e| {
                str_fields(e, &["loadout", "model"])
                    && one_of(e.get("effort"), &AGENT_EFFORTS)
                    && strings(e.get("skills"))
                    && strings(e.get("mcp"))
                    && number(e.get("off"))
                    && optional(e, "pluginsOff", strings)
            })
        })
        && optional(o, "todos", |x| {
            x.and_then(Value::as_array).is_some_and(|ts| {
                ts.iter().all(|t| {
                    record(t).is_some_and(|t| {
                        str_fields(t, &["id", "subject"])
                            && one_of(t.get("status"), &["pending", "in_progress", "completed"])
                            && optional(t, "active", text)
                    })
                })
            })
        })
        && optional(o, "result", |x| {
            x.and_then(record).is_some_and(|r| {
                text(r.get("text"))
                    && number(r.get("durationMs"))
                    && number(r.get("turns"))
                    && optional(r, "costUsd", number)
                    && opt_str_fields(r, &["model", "provider"])
                    && optional(r, "tokens", |t| {
                        t.and_then(record).is_some_and(|t| {
                            ["input", "cachedInput", "output", "reasoning", "total"]
                                .iter()
                                .all(|k| number(t.get(*k)))
                        })
                    })
            })
        })
        && optional(o, "tasks", |x| {
            x.and_then(Value::as_array).is_some_and(|ts| {
                ts.iter().all(|t| {
                    record(t).is_some_and(|t| {
                        str_fields(t, &["id", "title", "repo", "note"])
                            && one_of(t.get("action"), &["propose", "ask", "project"])
                            && one_of(
                                t.get("state"),
                                &["proposed", "queued", "running", "done", "failed", "dropped"],
                            )
                            && opt_str_fields(t, &["run", "work", "outcome", "group", "sprout"])
                            && optional(t, "times", number)
                    })
                })
            })
        })
}

/* ---------- privacy ---------- */

static CREDENTIAL_WORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|_)(?:TOKEN|KEY|SECRET|PASSWORD|CREDENTIAL|AUTH)(?:_|$)").unwrap()
});

/// `credentialName`: a name whose value is a credential, never a context
/// value a routing fact may coincide with.
fn credential_name(name: &str) -> bool {
    PRIVATE_ENV.contains(&name)
        || name == "CANOPY_TOKEN"
        || CREDENTIAL_WORD.is_match(name)
        || name.starts_with(TRIGGER_ENV_PREFIX)
        || !name.starts_with("CANOPY_")
}

/// `String(v)` of a JSON scalar.
fn scalar_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => number_string(n.as_f64().unwrap_or(f64::NAN)),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".into(),
        other => other.to_string(),
    }
}

/// `trusted`: a typed fact that must not hold a credential.
fn trusted_text(source: &str, privacy: &RunLogPrivacy) -> Res<()> {
    if redact_line(source, &privacy.credentials).1 > 0 {
        return Err(LogErr::Collision);
    }
    Ok(())
}

fn trusted(value: &str, privacy: &RunLogPrivacy) -> Res<String> {
    trusted_text(value, privacy)?;
    Ok(value.to_string())
}

/// `payload`: every arbitrary protocol scalar and dynamic key redacted.
fn payload(v: &Value, privacy: &RunLogPrivacy) -> Value {
    match v {
        Value::String(s) => Value::String(redact_line(s, &privacy.secrets).0),
        Value::Array(a) => Value::Array(a.iter().map(|x| payload(x, privacy)).collect()),
        Value::Object(o) => {
            let mut out = Map::new();
            for (k, x) in o {
                out.insert(redact_line(k, &privacy.secrets).0, payload(x, privacy));
            }
            Value::Object(out)
        }
        scalar => {
            let (line, count) = redact_line(&scalar_text(scalar), &privacy.secrets);
            if count > 0 {
                Value::String(line)
            } else {
                scalar.clone()
            }
        }
    }
}

/// `checkFacts`: only typed schema keys and numeric, boolean or null facts.
fn check_facts(v: &Value, privacy: &RunLogPrivacy) -> Res<()> {
    match v {
        Value::Number(_) | Value::Bool(_) | Value::Null => trusted_text(&scalar_text(v), privacy),
        Value::Array(a) => a.iter().try_for_each(|x| check_facts(x, privacy)),
        Value::Object(o) => o.iter().try_for_each(|(k, x)| {
            trusted_text(k, privacy)?;
            check_facts(x, privacy)
        }),
        Value::String(_) => Ok(()),
    }
}

/// `JSON.stringify(v)`.
fn stringify(v: &Value) -> String {
    serde_json::to_string(&to_js(v)).unwrap_or_default()
}

/// The word serde writes for a unit enum, as the TS's string.
fn word<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_default()
}

fn obj(pairs: Vec<(&str, Value)>) -> Value {
    let mut m = Map::new();
    for (k, v) in pairs {
        m.insert(k.to_string(), v);
    }
    Value::Object(m)
}

/// A field `r`edacted when it is text; anything else is kept for the
/// shape check to judge.
fn r_value(v: &Value, privacy: &RunLogPrivacy) -> Value {
    match v {
        Value::String(s) => Value::String(redact_line(s, &privacy.secrets).0),
        other => other.clone(),
    }
}

/// A field `t`rusted: a typed fact that must not hold a credential.
fn t_value(v: &Value, privacy: &RunLogPrivacy) -> Res<Value> {
    trusted_text(&scalar_text(v), privacy)?;
    Ok(v.clone())
}

/// A coordinator's card as the snapshot keeps it.
fn card(task: &Value, privacy: &RunLogPrivacy) -> Res<Value> {
    let Some(o) = task.as_object() else {
        return Ok(task.clone());
    };
    let get = |k: &str| o.get(k).unwrap_or(&Value::Null);
    let r = |v: &Value| r_value(v, privacy);
    let t = |v: &Value| t_value(v, privacy);
    let truthy = |k: &str| crate::js::truthy(o.get(k));
    let mut m = Map::new();
    m.insert("id".into(), t(get("id"))?);
    m.insert("title".into(), r(get("title")));
    m.insert("repo".into(), t(get("repo"))?);
    m.insert("note".into(), r(get("note")));
    m.insert("action".into(), t(get("action"))?);
    m.insert("state".into(), t(get("state"))?);
    if truthy("run") {
        m.insert("run".into(), t(get("run"))?);
    }
    if truthy("work") {
        m.insert("work".into(), t(get("work"))?);
    }
    if let Some(times) = o.get("times") {
        m.insert("times".into(), times.clone());
    }
    if truthy("group") {
        m.insert("group".into(), t(get("group"))?);
    }
    if let Some(outcome) = o.get("outcome") {
        m.insert("outcome".into(), r(outcome));
    }
    if let Some(limited) = o.get("limited") {
        m.insert("limited".into(), limited.clone());
    }
    if truthy("equip")
        && let Some(e) = get("equip").as_object()
    {
        let mut q = Map::new();
        if let Some(v) = e.get("loadout") {
            q.insert("loadout".into(), r(v));
        }
        if let Some(v) = e.get("model") {
            q.insert("model".into(), r(v));
        }
        if let Some(v) = e.get("effort") {
            q.insert("effort".into(), t(v)?);
        }
        for k in ["skills", "mcp"] {
            if crate::js::truthy(e.get(k))
                && let Some(list) = e.get(k).and_then(Value::as_array)
            {
                q.insert(k.into(), Value::Array(list.iter().map(r).collect()));
            }
        }
        m.insert("equip".into(), Value::Object(q));
    }
    if let Some(v) = o.get("workflow") {
        m.insert("workflow".into(), r(v));
    }
    if truthy("workflowRepo") {
        m.insert("workflowRepo".into(), Value::Bool(true));
    }
    if truthy("after")
        && let Some(list) = get("after").as_array()
    {
        let mut after = vec![];
        for x in list {
            after.push(t(x)?);
        }
        m.insert("after".into(), Value::Array(after));
    }
    for k in ["flow", "branch"] {
        if truthy(k) {
            m.insert(k.into(), t(get(k))?);
        }
    }
    if truthy("files")
        && let Some(list) = get("files").as_array()
    {
        m.insert("files".into(), Value::Array(list.iter().map(r).collect()));
    }
    if let Some(v) = o.get("tree") {
        m.insert("tree".into(), r(v));
    }
    if truthy("treeRepo") {
        m.insert("treeRepo".into(), t(get("treeRepo"))?);
    }
    if truthy("sprout") {
        m.insert("sprout".into(), t(get("sprout"))?);
    }
    Ok(Value::Object(m))
}

/// `snapshot(run, privacy)`: the run as run.json keeps it, every text
/// redacted, every typed fact checked against the credentials, in the
/// TypeScript's own key order.
fn snapshot(run: &Run, privacy: &RunLogPrivacy) -> Res<Value> {
    let r = |s: &str| Value::String(redact_line(s, &privacy.secrets).0);
    let t = |s: &str| -> Res<Value> { Ok(Value::String(trusted(s, privacy)?)) };
    let mut steps = vec![];
    for step in &run.steps {
        let mut s = Map::new();
        s.insert("id".into(), t(&step.id)?);
        s.insert("at".into(), json!(step.at));
        s.insert("kind".into(), t(&word(&step.kind))?);
        if let Some(text) = &step.text {
            s.insert("text".into(), r(text));
        }
        if let Some(parent) = &step.parent {
            s.insert("parent".into(), t(parent)?);
        }
        if let Some(tool) = &step.tool {
            let mut m = Map::new();
            m.insert("name".into(), r(&tool.name));
            m.insert("title".into(), r(&tool.title));
            m.insert("status".into(), t(&word(&tool.status))?);
            if let Some(o) = &tool.output {
                m.insert("output".into(), r(o));
            }
            if let Some(p) = &tool.paths {
                m.insert(
                    "paths".into(),
                    Value::Array(p.iter().map(|x| r(x)).collect()),
                );
            }
            if tool.touches_unknown {
                m.insert("touchesUnknown".into(), Value::Bool(true));
            }
            s.insert("tool".into(), Value::Object(m));
        }
        steps.push(Value::Object(s));
    }
    let mut safe = Map::new();
    safe.insert("id".into(), t(&run.id)?);
    safe.insert("repoId".into(), t(&run.repo_id)?);
    safe.insert("action".into(), r(&run.action));
    safe.insert("verb".into(), r(&run.verb));
    safe.insert("progress".into(), r(&run.progress));
    safe.insert("expectsChange".into(), Value::Bool(run.expects_change));
    safe.insert("chat".into(), Value::Bool(run.chat));
    safe.insert("harness".into(), t(&run.harness)?);
    safe.insert("note".into(), r(&run.note));
    safe.insert("status".into(), t(run.status.word())?);
    safe.insert("startedAt".into(), json!(run.started_at));
    safe.insert("steps".into(), Value::Array(steps));
    safe.insert("prompt".into(), Value::Null);
    for (key, value) in [
        ("session", &run.session),
        ("by", &run.by),
        ("who", &run.who),
        ("workspace", &run.workspace),
        ("proposal", &run.proposal),
        ("error", &run.error),
        ("awayWhy", &run.away_why),
        ("name", &run.name),
    ] {
        if let Some(v) = value {
            safe.insert(key.into(), r(v));
        }
    }
    if let Some(by) = &run.name_by {
        safe.insert("nameBy".into(), t(&word(by))?);
    }
    if let Some(e) = run.ended_at {
        safe.insert("endedAt".into(), json!(e));
    }
    if run.kept {
        safe.insert("kept".into(), Value::Bool(true));
    }
    if let Some(away) = run.away {
        safe.insert("away".into(), Value::Bool(away));
    }
    if let Some(o) = &run.outcome {
        safe.insert("outcome".into(), t(&word(o))?);
    }
    if let Some(p) = run.parent.as_deref().filter(|p| !p.is_empty()) {
        safe.insert("parent".into(), t(p)?);
    }
    if let Some(d) = run.depth {
        safe.insert("depth".into(), json!(d));
    }
    if run.canopy_tools {
        safe.insert("canopyTools".into(), Value::Bool(true));
    }
    if run.unattended {
        safe.insert("unattended".into(), Value::Bool(true));
    }
    if let Some(g) = &run.group {
        safe.insert("group".into(), t(g)?);
    }
    if let Some(p) = &run.priority {
        safe.insert("priority".into(), t(p)?);
    }
    if let Some(p) = &run.proposal_state {
        safe.insert("proposalState".into(), t(&word(p))?);
    }
    if let Some(a) = &run.agent_settings {
        let mut m = vec![
            ("harness", t(&a.harness)?),
            ("model", r(&a.model)),
            ("effort", t(&a.effort)?),
        ];
        if let Some(p) = &a.provider {
            m.push(("provider", r(p)));
        }
        safe.insert("agentSettings".into(), obj(m));
    }
    if let Some(e) = &run.equip {
        let mut m = vec![
            ("loadout", r(&e.loadout)),
            ("model", r(&e.model)),
            ("effort", t(&e.effort)?),
            (
                "skills",
                Value::Array(e.skills.iter().map(|x| r(x)).collect()),
            ),
            ("mcp", Value::Array(e.mcp.iter().map(|x| r(x)).collect())),
            ("off", json!(e.off)),
        ];
        if let Some(p) = &e.plugins_off {
            m.push(("pluginsOff", Value::Array(p.iter().map(|x| r(x)).collect())));
        }
        safe.insert("equip".into(), obj(m));
    }
    if let Some(f) = &run.flow_step {
        safe.insert(
            "flowStep".into(),
            obj(vec![
                ("workflow", r(&f.workflow)),
                ("step", r(&f.step)),
                ("source", t(&f.source)?),
            ]),
        );
    }
    if let Some(s) = &run.side_of {
        safe.insert(
            "sideOf".into(),
            obj(vec![("run", t(&s.run)?), ("title", r(&s.title))]),
        );
    }
    if let Some(l) = &run.limited {
        let mut m = vec![("at", json!(l.at)), ("text", r(&l.text))];
        if let Some(at) = l.resets_at {
            m.push(("resetsAt", js_num(at)));
        }
        if let Some(w) = l.window.as_deref().filter(|w| !w.is_empty()) {
            m.push(("window", t(w)?));
        }
        safe.insert("limited".into(), obj(m));
    }
    if let Some(b) = &run.branch {
        let mut m = vec![
            ("name", r(&b.name)),
            ("target", r(&b.target)),
            ("base", r(&b.base)),
            ("dir", r(&b.dir)),
            ("origin", t(&b.origin)?),
            ("state", t(&word(&b.state))?),
        ];
        if let Some(w) = &b.work {
            m.push(("work", t(w)?));
        }
        if let Some(g) = &b.group {
            m.push(("group", t(g)?));
        }
        if b.open_pr {
            m.push(("openPr", Value::Bool(true)));
        }
        if b.held {
            m.push(("held", Value::Bool(true)));
        }
        safe.insert("branch".into(), obj(m));
    }
    if let Some(res) = &run.result {
        let mut m = vec![
            ("text", r(&res.text)),
            ("durationMs", js_num(res.duration_ms)),
            ("turns", js_num(res.turns)),
        ];
        if let Some(c) = res.cost_usd {
            m.push(("costUsd", js_num(c)));
        }
        if let Some(tk) = &res.tokens {
            m.push((
                "tokens",
                obj(vec![
                    ("input", js_num(tk.input)),
                    ("cachedInput", js_num(tk.cached_input)),
                    ("output", js_num(tk.output)),
                    ("reasoning", js_num(tk.reasoning)),
                    ("total", js_num(tk.total)),
                ]),
            ));
        }
        if let Some(model) = &res.model {
            m.push(("model", r(model)));
        }
        if let Some(p) = &res.provider {
            m.push(("provider", r(p)));
        }
        safe.insert("result".into(), obj(m));
    }
    if let Some(todos) = &run.todos {
        let mut list = vec![];
        for todo in todos {
            let mut m = vec![
                ("id", t(&todo.id)?),
                ("subject", r(&todo.subject)),
                ("status", t(&word(&todo.status))?),
            ];
            if let Some(a) = &todo.active {
                m.push(("active", r(a)));
            }
            list.push(obj(m));
        }
        safe.insert("todos".into(), Value::Array(list));
    }
    if let Some(tasks) = &run.tasks {
        let mut list = vec![];
        for task in tasks {
            list.push(card(task, privacy)?);
        }
        safe.insert("tasks".into(), Value::Array(list));
    }
    if let Some(p) = &run.prompt {
        let pv = serde_json::to_value(p).unwrap_or(Value::Null);
        let po = pv.as_object().cloned().unwrap_or_default();
        let get = |k: &str| po.get(k).and_then(Value::as_str).unwrap_or("");
        let kind = get("kind");
        let prompt = match kind {
            "proposal" => Some(obj(vec![
                ("id", t(get("id"))?),
                ("kind", t(kind)?),
                ("plan", r(get("plan"))),
                (
                    "auto",
                    po.get("auto").cloned().unwrap_or(Value::Bool(false)),
                ),
            ])),
            "permission" => {
                let mut m = vec![
                    ("id", t(get("id"))?),
                    ("kind", t(kind)?),
                    ("tool", r(get("tool"))),
                    ("title", r(get("title"))),
                    ("detail", r(get("detail"))),
                ];
                for k in ["description", "command", "cwd", "noRule"] {
                    if let Some(v) = po.get(k).and_then(Value::as_str) {
                        m.push((k, r(v)));
                    }
                }
                if let Some(paths) = po.get("paths").and_then(Value::as_array) {
                    m.push((
                        "paths",
                        Value::Array(paths.iter().map(|x| r_value(x, privacy)).collect()),
                    ));
                }
                Some(obj(m))
            }
            "question" => {
                let qs = po
                    .get("questions")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let questions = qs
                    .iter()
                    .map(|q| {
                        let s = |k: &str| q.get(k).and_then(Value::as_str).unwrap_or("");
                        let options = q
                            .get("options")
                            .and_then(Value::as_array)
                            .map(|os| {
                                os.iter()
                                    .map(|o| {
                                        let s = |k: &str| {
                                            o.get(k).and_then(Value::as_str).unwrap_or("")
                                        };
                                        obj(vec![
                                            ("label", r(s("label"))),
                                            ("description", r(s("description"))),
                                        ])
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        obj(vec![
                            ("question", r(s("question"))),
                            ("header", r(s("header"))),
                            (
                                "multiSelect",
                                q.get("multiSelect").cloned().unwrap_or(Value::Bool(false)),
                            ),
                            ("options", Value::Array(options)),
                        ])
                    })
                    .collect();
                Some(obj(vec![
                    ("id", t(get("id"))?),
                    ("kind", t(kind)?),
                    ("questions", Value::Array(questions)),
                ]))
            }
            _ => None,
        };
        if let Some(p) = prompt {
            safe.insert("prompt".into(), p);
        }
    }
    let safe = Value::Object(safe);
    check_facts(&safe, privacy)?;
    if !is_run(&safe) {
        return Err("invalid run snapshot".into());
    }
    Ok(safe)
}

/// `wireText`: a JSON line re-stringified after payload redaction, any
/// other line redacted as text.
fn wire_text(line: &str, privacy: &RunLogPrivacy) -> String {
    match crate::jsjson::parse(line) {
        Ok(Some(value)) => stringify(&payload(&to_js(&value), privacy)),
        _ => redact_line(line, &privacy.secrets).0,
    }
}

/* ---------- the files ---------- */

static TEMP: AtomicU64 = AtomicU64::new(0);

fn next_temp() -> u64 {
    TEMP.fetch_add(1, Ordering::SeqCst) + 1
}

fn exists(path: &str) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

fn is_real_dir(path: &str) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

fn chmod(path: &str, mode: u32) -> Res<()> {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .map_err(|e| LogErr::Msg(bun_message(&e, "chmod", path)))
}

/// `directory(path, create)`: whether `path` is a real folder, made first
/// when asked.
fn directory(path: &str, create: bool) -> Res<bool> {
    if create {
        if exists(path) && !is_real_dir(path) {
            return Err("transcript directory is not a real directory".into());
        }
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
            .map_err(|e| LogErr::Msg(bun_message(&e, "mkdir", path)))?;
    }
    Ok(is_real_dir(path))
}

enum Flags {
    Read,
    Append,
    CreateNew,
}

/// `fileFd(path, flags)`: a regular, singly linked file, never through a
/// link, made private.
fn file_fd(path: &str, flags: Flags) -> Res<File> {
    fault_open(path).map_err(|e| LogErr::Msg(e.to_string()))?;
    let mut o = OpenOptions::new();
    match flags {
        Flags::Read => o.read(true),
        Flags::Append => o.append(true).create(true),
        Flags::CreateNew => o.write(true).create_new(true),
    };
    o.mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    let f = o
        .open(path)
        .map_err(|e| LogErr::Msg(bun_message(&e, "open", path)))?;
    let st = f
        .metadata()
        .map_err(|e| LogErr::Msg(bun_message(&e, "fstat", path)))?;
    if !st.is_file() || st.nlink() != 1 {
        return Err("transcript file is not singly owned and regular".into());
    }
    f.set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(|e| LogErr::Msg(bun_message(&e, "fchmod", path)))?;
    Ok(f)
}

fn read(path: &str) -> Option<String> {
    let mut f = file_fd(path, Flags::Read).ok()?;
    let mut bytes = vec![];
    f.read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn rm_force(path: &str) {
    let _ = std::fs::remove_file(path);
}

/// `atomic(path, text)`: written beside it and renamed over it.
fn atomic(path: &str, text: &str) -> Res<()> {
    let tmp = format!("{path}.tmp-{}-{}", std::process::id(), next_temp());
    let out = (|| -> Res<()> {
        let mut f = file_fd(&tmp, Flags::CreateNew)?;
        f.write_all(text.as_bytes())
            .map_err(|e| LogErr::Msg(bun_message(&e, "write", "")))?;
        drop(f);
        if exists(path) && !std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
            return Err("transcript target is not a regular file".into());
        }
        std::fs::rename(&tmp, path).map_err(|e| LogErr::Msg(bun_rename_message(&e, &tmp, path)))
    })();
    rm_force(&tmp);
    out
}

/// Failed disk exclusion must never reopen a record through a read path:
/// it stays quarantined in this process until a marker or removal succeeds.
static QUARANTINED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

fn quarantine() -> MutexGuard<'static, HashSet<String>> {
    QUARANTINED.lock().unwrap_or_else(|p| p.into_inner())
}

fn quarantine_key(folder: &str) -> String {
    std::fs::canonicalize(folder)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| crate::pathx::resolve(folder))
}

fn rm_tree(path: &str) -> std::io::Result<()> {
    fault_rm(path)?;
    std::fs::remove_dir_all(path)
}

/// `rejectFolder`: a record whose metadata collided with a credential is
/// marked and removed.
fn reject_folder(folder: &str) {
    let key = quarantine_key(folder);
    quarantine().insert(key.clone());
    // deletion is independent of marker creation
    let _ = atomic(&join(folder, REJECTED), "");
    // partial removal may also have erased the marker
    let _ = rm_tree(folder);
    let removed = matches!(
        std::fs::symlink_metadata(folder),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound
    );
    // released only on observed durable state, never an earlier write
    if removed || exists(&join(folder, REJECTED)) {
        quarantine().remove(&key);
    }
}

fn rejected(folder: &str) -> bool {
    let held = quarantine().contains(&quarantine_key(folder));
    if !held && !exists(&join(folder, REJECTED)) {
        return false;
    }
    // retry exclusion when the filesystem becomes writable
    reject_folder(folder);
    true
}

fn folders(dir: &str) -> Vec<String> {
    if !is_real_dir(dir) {
        return vec![];
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let mut ids: Vec<String> = entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|id| is_run_id(id) && is_real_dir(&join(dir, id)) && !rejected(&join(dir, id)))
        .collect();
    ids.sort();
    ids
}

fn parse(text: Option<&str>) -> Option<Value> {
    serde_json::from_str(text?).ok()
}

fn safe_folder(dir: &str, id: &str) -> Option<String> {
    (is_run_id(id) && is_real_dir(dir) && is_real_dir(&join(dir, id))).then(|| join(dir, id))
}

/// `gzip(folder)`: the wire compressed beside it, then the plain one gone.
fn gzip(folder: &str) -> Res<()> {
    let source = join(folder, WIRE);
    let target = join(folder, WIRE_GZ);
    let tmp = format!("{target}.tmp-{}-{}", std::process::id(), next_temp());
    let out = (|| -> Res<()> {
        let mut input = file_fd(&source, Flags::Read)?;
        let output = file_fd(&tmp, Flags::CreateNew)?;
        let mut enc = flate2::write::GzEncoder::new(output, flate2::Compression::default());
        std::io::copy(&mut input, &mut enc).map_err(|e| LogErr::Msg(e.to_string()))?;
        enc.finish().map_err(|e| LogErr::Msg(e.to_string()))?;
        drop(input);
        if exists(&target) && !std::fs::symlink_metadata(&target).is_ok_and(|m| m.is_file()) {
            return Err("transcript gzip target is not regular".into());
        }
        std::fs::rename(&tmp, &target)
            .map_err(|e| LogErr::Msg(bun_rename_message(&e, &tmp, &target)))?;
        std::fs::remove_file(&source).map_err(|e| LogErr::Msg(bun_message(&e, "unlink", &source)))
    })();
    rm_force(&tmp);
    out
}

/// The TypeScript's one queue for index work.
static SERIAL: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

fn serialized() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|p| p.into_inner())
}

/* ---------- reading the records ---------- */

/// `headOf(run)`: a terminal run as its index entry.
pub fn head_of(run: &Run) -> Result<KeptRunHead, String> {
    if !run.status.terminal() {
        return Err("a kept run must be terminal".into());
    }
    Ok(KeptRunHead {
        id: run.id.clone(),
        repo: run.repo_id.clone(),
        action: run.action.clone(),
        verb: run.verb.clone(),
        harness: run.harness.clone(),
        status: run.status,
        started: run.started_at,
        ended: run.ended_at.unwrap_or(run.started_at),
        cost: run.result.as_ref().and_then(|r| r.cost_usd),
        session: run.session.clone().filter(|s| !s.is_empty()),
        origin: run.branch.as_ref().map(|b| b.origin.clone()),
        name: run.name.clone().filter(|s| !s.is_empty()),
    })
}

/// The record as `readKeptRun` reads it: the JSON with `kept: true` laid
/// over it, or None.
fn read_kept_value(dir: &str, id: &str) -> Option<Value> {
    let folder = safe_folder(dir, id)?;
    if rejected(&folder) {
        return None;
    }
    chmod(&folder, 0o700).ok()?;
    let mut value = parse(read(&join(&folder, RUN_FILE)).as_deref())?;
    if !is_run(&value) || value.get("id").and_then(Value::as_str) != Some(id) {
        return None;
    }
    value
        .as_object_mut()?
        .insert("kept".into(), Value::Bool(true));
    Some(value)
}

/// `readKeptRun(dir, id)`: a kept run, or None when the folder is missing,
/// refused or holds no sound record. A record that passes the shape check
/// but that the typed run cannot hold (a fractional time) is None too.
pub fn read_kept_run(dir: &str, id: &str) -> Option<Run> {
    serde_json::from_value(read_kept_value(dir, id)?).ok()
}

/// `readWire(dir, id)`: a run's wire as its lines, the plain file while the
/// run is still being written or settled, else the gzip.
pub fn read_wire(dir: &str, id: &str) -> Option<Vec<String>> {
    let folder = safe_folder(dir, id)?;
    if rejected(&folder) {
        return None;
    }
    let lines = |t: &str| -> Vec<String> {
        t.split('\n')
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect()
    };
    if let Some(plain) = read(&join(&folder, WIRE)) {
        return Some(lines(&plain));
    }
    let f = file_fd(&join(&folder, WIRE_GZ), Flags::Read).ok()?;
    let mut bytes = vec![];
    flate2::read::GzDecoder::new(f)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(lines(&String::from_utf8_lossy(&bytes)))
}

/// `startOf(folder)`: the wire's first line, read no further than 1 MiB.
fn start_of(folder: &str) -> Option<Value> {
    let plain = exists(&join(folder, WIRE));
    let f = file_fd(
        &join(folder, if plain { WIRE } else { WIRE_GZ }),
        Flags::Read,
    )
    .ok()?;
    let mut reader: Box<dyn Read> = if plain {
        Box::new(f)
    } else {
        Box::new(flate2::read::GzDecoder::new(f))
    };
    let mut first: Vec<u8> = vec![];
    let mut chunk = [0u8; 65536];
    while first.len() < 1024 * 1024 {
        let n = reader.read(&mut chunk).ok()?;
        if n == 0 {
            return parse(Some(&String::from_utf8_lossy(&first)));
        }
        first.extend_from_slice(&chunk[..n]);
        if let Some(i) = first.iter().position(|b| *b == b'\n') {
            return parse(Some(&String::from_utf8_lossy(&first[..i])));
        }
    }
    None
}

/// A wire's start line, when it is one canopy wrote for `id`.
fn start_fields(start: &Value, id: &str) -> Option<(i64, String, String, String)> {
    let o = start.as_object()?;
    if o.get("canopy").and_then(Value::as_str) != Some("start")
        || o.get("run").and_then(Value::as_str) != Some(id)
        || !harness(o.get("harness"))
    {
        return None;
    }
    let at = o.get("at")?.as_f64()?;
    Some((
        at as i64,
        o.get("repo")?.as_str()?.to_string(),
        o.get("action")?.as_str()?.to_string(),
        o.get("harness")?.as_str()?.to_string(),
    ))
}

/// A stopped run with nothing but its identity.
fn bare_run(id: &str, repo: &str, action: &str, harness: &str, at: i64) -> Run {
    Run {
        id: id.into(),
        repo_id: repo.into(),
        action: action.into(),
        verb: action.into(),
        progress: String::new(),
        expects_change: false,
        chat: false,
        harness: harness.into(),
        agent_settings: None,
        note: String::new(),
        status: RunStatus::Stopped,
        started_at: at,
        steps: vec![],
        prompt: None,
        by: None,
        who: None,
        parent: None,
        depth: None,
        canopy_tools: false,
        add_dirs: None,
        equip: None,
        unattended: false,
        group: None,
        priority: None,
        fork_of: None,
        side_of: None,
        name: None,
        name_by: None,
        workspace: None,
        also_in: None,
        flow_step: None,
        branch: None,
        session: None,
        proposal: None,
        proposal_state: None,
        todos: None,
        result: None,
        error: None,
        ended_at: None,
        limited: None,
        outcome: None,
        stall: None,
        away: None,
        away_why: None,
        kept: false,
        held: false,
        tasks: None,
        next_card: None,
    }
}

/// `headOnly(folder, id)`: a record rebuilt from a wire's start line alone,
/// ended when its file last changed.
fn head_only(folder: &str, id: &str) -> Option<Run> {
    let (at, repo, action, harness) = start_fields(&start_of(folder)?, id)?;
    let file = join(
        folder,
        if exists(&join(folder, WIRE)) {
            WIRE
        } else {
            WIRE_GZ
        },
    );
    let st = std::fs::symlink_metadata(&file).ok()?;
    let ended = st.mtime() * 1000 + st.mtime_nsec() / 1_000_000;
    let mut run = bare_run(id, &repo, &action, &harness, at);
    run.ended_at = Some(at.max(ended));
    Some(run)
}

/// Look up one terminal run using the same record and wire fallback as the
/// index. A permissions check must not rewrite the entire index on each read.
pub fn read_kept_head(dir: &str, id: &str) -> Option<KeptRunHead> {
    let folder = safe_folder(dir, id)?;
    if rejected(&folder) {
        return None;
    }
    let run = read_kept_run(dir, id).or_else(|| head_only(&folder, id))?;
    head_of(&run).ok()
}

fn rebuild(dir: &str, strict: bool) -> Res<Vec<KeptRunHead>> {
    let mut heads = vec![];
    for id in folders(dir) {
        if let Some(head) = read_kept_head(dir, &id) {
            heads.push(head);
        }
    }
    if is_real_dir(dir) {
        let written = chmod(dir, 0o700).and_then(|_| {
            let v = serde_json::to_value(&heads).unwrap_or(Value::Array(vec![]));
            atomic(&join(dir, INDEX), &format!("{}\n", stringify(&v)))
        });
        if let Err(e) = written
            && strict
        {
            return Err(e);
        }
    }
    Ok(heads)
}

/// `rebuildIndex(dir)`: every safe folder's head, written to index.json.
pub fn rebuild_index(dir: &str) -> Vec<KeptRunHead> {
    let _q = serialized();
    rebuild(dir, false).unwrap_or_default()
}

/// `listKept(dir)`.
pub fn list_kept(dir: &str) -> Vec<KeptRunHead> {
    rebuild_index(dir)
}

fn drop_folder(dir: &str, id: &str) -> bool {
    let Some(folder) = safe_folder(dir, id) else {
        return false;
    };
    rm_tree(&folder).is_ok()
}

/// `dropKept(dir, id)`: one kept run removed, and the index with it.
pub fn drop_kept(dir: &str, id: &str) -> bool {
    let _q = serialized();
    let removed = drop_folder(dir, id);
    if removed {
        let _ = rebuild(dir, false);
    }
    removed
}

/// `pruneKept`'s answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pruned {
    pub removed: Vec<String>,
    pub kept: usize,
}

/// `pruneKept(dir, keepMs, live, now)`: every kept run ended more than
/// `keep_ms` ago and not live (by id or branch origin), removed.
pub fn prune_kept(dir: &str, keep_ms: f64, live: &HashSet<String>, now: i64) -> Pruned {
    let _q = serialized();
    let heads = rebuild(dir, false).unwrap_or_default();
    let mut removed = vec![];
    if keep_ms.is_finite() && keep_ms >= 0.0 {
        for head in &heads {
            let old = (now - head.ended) as f64 > keep_ms;
            let held = live.contains(&head.id)
                || head
                    .origin
                    .as_ref()
                    .is_some_and(|o| !o.is_empty() && live.contains(o));
            if old && !held && drop_folder(dir, &head.id) {
                removed.push(head.id.clone());
            }
        }
    }
    let _ = rebuild(dir, false);
    Pruned {
        kept: heads.len() - removed.len(),
        removed,
    }
}

/* ---------- writing one run ---------- */

/// `RunLogInit`: what a run's transcript is opened with.
pub struct RunLogInit {
    pub dir: String,
    pub id: String,
    pub repo_id: String,
    pub action: String,
    pub harness: String,
    pub argv: Vec<String>,
    pub secrets: Vec<Secret>,
    /// absent: the secrets whose names read as credentials
    pub credentials: Option<Vec<Secret>>,
    pub on_error: OnError,
    pub now: Option<Clock>,
    pub max: Option<u64>,
}

impl RunLogInit {
    /// A transcript for `run` in `dir`, with no argv, secrets or limits.
    pub fn new(dir: &str, run: &Run, on_error: OnError) -> RunLogInit {
        RunLogInit {
            dir: dir.into(),
            id: run.id.clone(),
            repo_id: run.repo_id.clone(),
            action: run.action.clone(),
            harness: run.harness.clone(),
            argv: vec![],
            secrets: vec![],
            credentials: None,
            on_error,
            now: None,
            max: None,
        }
    }
}

struct LogState {
    file: Option<File>,
    bytes: u64,
    failed: bool,
    cut: bool,
    settled: bool,
    /// when canopy last wrote a line of its own with a time
    last: i64,
}

/// `RunLog`: one run's transcript.
pub struct RunLog {
    pub folder: String,
    dir: String,
    id: String,
    privacy: RunLogPrivacy,
    now: Clock,
    max: u64,
    on_error: OnError,
    state: Mutex<LogState>,
}

impl RunLog {
    /// `new RunLog(init)`: the folder made private and the start line
    /// written. A start line past the size limit is cut before its argv,
    /// with a private provisional record kept for restart recovery.
    pub fn new(init: RunLogInit) -> Result<RunLog, String> {
        if !is_run_id(&init.id) {
            return Err("invalid run id".into());
        }
        let privacy = RunLogPrivacy {
            credentials: init.credentials.clone().unwrap_or_else(|| {
                init.secrets
                    .iter()
                    .filter(|s| credential_name(&s.name))
                    .cloned()
                    .collect()
            }),
            secrets: init.secrets.clone(),
        };
        let now: Clock = init
            .now
            .clone()
            .unwrap_or_else(|| Arc::new(crate::types::now_ms));
        let at = now();
        let fact = |s: &str| trusted(s, &privacy).map_err(|e| e.text());
        let start = obj(vec![
            ("canopy", json!("start")),
            ("at", json!(at)),
            ("run", json!(fact(&init.id)?)),
            ("repo", json!(fact(&init.repo_id)?)),
            ("action", json!(redact_line(&init.action, &init.secrets).0)),
            ("harness", json!(fact(&init.harness)?)),
            ("argv", json!(redact_argv(&init.argv, &init.secrets))),
        ]);
        directory(&init.dir, true).map_err(|e| e.text())?;
        chmod(&init.dir, 0o700).map_err(|e| e.text())?;
        let folder = join(&init.dir, &init.id);
        directory(&folder, true).map_err(|e| e.text())?;
        chmod(&folder, 0o700).map_err(|e| e.text())?;
        let log = RunLog {
            folder,
            dir: init.dir.clone(),
            id: init.id.clone(),
            privacy,
            now,
            max: init.max.unwrap_or(RUN_LOG_MAX),
            on_error: init.on_error.clone(),
            state: Mutex::new(LogState {
                file: None,
                bytes: 0,
                failed: false,
                cut: false,
                settled: false,
                last: at,
            }),
        };
        let opened = (|| -> Res<()> {
            let mut st = log.lock();
            let f = file_fd(&join(&log.folder, WIRE), Flags::Append)?;
            st.bytes = f.metadata().map(|m| m.len()).unwrap_or(0);
            st.file = Some(f);
            check_facts(&start, &log.privacy)?;
            trusted("start", &log.privacy)?;
            log.bounded(&mut st, &stringify(&start))?;
            if st.cut {
                // A header too large for the wire never writes its argv. A
                // private provisional snapshot retains enough identity for
                // restart recovery.
                let head = bare_run(&init.id, &init.repo_id, &init.action, &init.harness, at);
                let safe = snapshot(&head, &log.privacy)?;
                atomic(
                    &join(&log.folder, RUN_FILE),
                    &format!("{}\n", stringify(&safe)),
                )?;
            }
            Ok(())
        })();
        if let Err(e) = opened {
            log.lock().file = None;
            log.discard_credential_collision(&e);
            return Err(e.text());
        }
        Ok(log)
    }

    fn lock(&self) -> MutexGuard<'_, LogState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn discard_credential_collision(&self, e: &LogErr) {
        if *e == LogErr::Collision && safe_folder(&self.dir, &self.id).is_some() {
            reject_folder(&self.folder);
        }
    }

    fn error(&self, st: &mut LogState, e: &LogErr) {
        if st.failed {
            return;
        }
        st.failed = true;
        st.file = None;
        self.discard_credential_collision(e);
        // logging cannot fail the run
        let words = redact_line(&e.text(), &self.privacy.secrets).0;
        let say = self.on_error.clone();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| say(words)));
    }

    fn append(&self, st: &mut LogState, line: &str) -> Res<()> {
        let Some(f) = st.file.as_mut() else {
            return Ok(());
        };
        fault_write().map_err(|e| LogErr::Msg(e.to_string()))?;
        let bytes = format!("{line}\n");
        f.write_all(bytes.as_bytes())
            .map_err(|e| LogErr::Msg(bun_message(&e, "write", "")))?;
        st.bytes += bytes.len() as u64;
        Ok(())
    }

    fn bounded(&self, st: &mut LogState, line: &str) -> Res<()> {
        // the line and its newline fit under the limit
        if st.bytes + (line.len() as u64) < self.max {
            return self.append(st, line);
        }
        let cut = obj(vec![
            ("canopy", json!("cut")),
            ("at", json!((self.now)())),
            ("bytes", json!(st.bytes)),
        ]);
        check_facts(&cut, &self.privacy)?;
        trusted("cut", &self.privacy)?;
        self.append(st, &stringify(&cut))?;
        st.cut = true;
        st.file = None;
        Ok(())
    }

    /// `wire(dir, line)`: a raw line, redacted, onto the wire file; an out
    /// line after a quiet spell gets a tick first.
    pub fn wire(&self, dir: WireDir, line: &str) {
        let mut st = self.lock();
        if st.failed || st.cut || st.settled {
            return;
        }
        let out = (|| -> Res<()> {
            let sanitized = wire_text(line, &self.privacy);
            let at = (self.now)();
            match dir {
                WireDir::Out => {
                    if at - st.last >= WIRE_TICK {
                        let tick = obj(vec![("canopy", json!("tick")), ("at", json!(at))]);
                        check_facts(&tick, &self.privacy)?;
                        trusted("tick", &self.privacy)?;
                        self.bounded(&mut st, &stringify(&tick))?;
                        st.last = at;
                        if st.cut {
                            return Ok(());
                        }
                    }
                    self.bounded(&mut st, &sanitized)
                }
                WireDir::In => {
                    let incoming = obj(vec![
                        ("canopy", json!("in")),
                        ("at", json!(at)),
                        ("line", json!(sanitized)),
                    ]);
                    st.last = at;
                    check_facts(&incoming, &self.privacy)?;
                    trusted("in", &self.privacy)?;
                    self.bounded(&mut st, &stringify(&incoming))
                }
            }
        })();
        if let Err(e) = out {
            self.error(&mut st, &e);
        }
    }

    /// `settle(run)`: the end line, run.json, the index and the gzip, once.
    /// Blocking: an async caller runs it under `spawn_blocking`. A second
    /// call waits for the first and does nothing.
    pub fn settle(&self, run: &Run) {
        let mut st = self.lock();
        if st.settled {
            return;
        }
        st.settled = true;
        if let Err(e) = self.finish(&mut st, run) {
            self.error(&mut st, &e);
        }
    }

    fn finish(&self, st: &mut LogState, run: &Run) -> Res<()> {
        if st.failed {
            return Ok(());
        }
        let safe = snapshot(run, &self.privacy)?;
        if !terminal(safe.get("status")) {
            return Err("snapshot must be terminal".into());
        }
        if safe.get("id").and_then(Value::as_str) != Some(self.id.as_str()) {
            return Err("snapshot run id does not match log".into());
        }
        if !st.cut {
            let status = safe.get("status").and_then(Value::as_str).unwrap_or("");
            let mut end = vec![
                ("canopy", json!("end")),
                ("at", json!((self.now)())),
                ("status", json!(trusted(status, &self.privacy)?)),
            ];
            if let Some(err) = safe
                .get("error")
                .and_then(Value::as_str)
                .filter(|e| !e.is_empty())
            {
                end.push(("error", json!(err)));
            }
            let end = obj(end);
            check_facts(&end, &self.privacy)?;
            trusted("end", &self.privacy)?;
            self.bounded(st, &stringify(&end))?;
        }
        st.file = None;
        if safe_folder(&self.dir, &self.id).is_none() {
            return Err("transcript folder disappeared".into());
        }
        atomic(
            &join(&self.folder, RUN_FILE),
            &format!("{}\n", stringify(&safe)),
        )?;
        {
            let _q = serialized();
            rebuild(&self.dir, true)?;
        }
        gzip(&self.folder)
    }
}

/* ---------- the logger ---------- */

/// Where the server's environment is read from (`process.env`).
pub type EnvSource = Arc<dyn Fn() -> Vec<(String, Option<String>)> + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppliedState {
    Initial,
    Absent,
    Complete,
    Unavailable,
}

/// `DiskRunLogger`'s options.
#[derive(Default)]
pub struct DiskRunLoggerOpts {
    pub dir: Option<String>,
    pub env: Option<EnvSource>,
    pub applied_file: Option<String>,
    pub retained_secrets: Vec<Secret>,
    pub now: Option<Clock>,
    pub max: Option<u64>,
}

struct AppliedRead {
    applied: Applied,
    state: AppliedState,
}

/// `DiskRunLogger`: opens transcripts under the runs folder, redacting the
/// server's secrets, the run's and the names a secrets sink applied.
pub struct DiskRunLogger {
    dir: String,
    env: EnvSource,
    applied_file: String,
    retained: Vec<Secret>,
    now: Option<Clock>,
    max: Option<u64>,
    applied: Mutex<AppliedRead>,
}

fn process_env() -> Vec<(String, Option<String>)> {
    std::env::vars_os()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                Some(v.to_string_lossy().into_owned()),
            )
        })
        .collect()
}

impl DiskRunLogger {
    pub fn new(opts: DiskRunLoggerOpts) -> DiskRunLogger {
        DiskRunLogger {
            dir: opts.dir.unwrap_or_else(runs_dir),
            env: opts.env.unwrap_or_else(|| Arc::new(process_env)),
            applied_file: opts
                .applied_file
                .unwrap_or_else(|| join(&crate::store::config_dir(), "secrets-applied.json")),
            retained: opts
                .retained_secrets
                .into_iter()
                .filter(|s| !is_plain_setting(&s.name))
                .collect(),
            now: opts.now,
            max: opts.max,
            applied: Mutex::new(AppliedRead {
                applied: vec![],
                state: AppliedState::Initial,
            }),
        }
    }

    /// The runs folder this logger writes.
    pub fn dir(&self) -> &str {
        &self.dir
    }

    /// `refresh()`: read the applied names again.
    pub fn refresh(&self) {
        let mut a = self.applied.lock().unwrap_or_else(|p| p.into_inner());
        self.refresh_now(&mut a);
    }

    fn refresh_now(&self, a: &mut AppliedRead) {
        let source = match file_fd(&self.applied_file, Flags::Read) {
            Ok(mut f) => {
                let mut bytes = vec![];
                if f.read_to_end(&mut bytes).is_err() {
                    a.state = AppliedState::Unavailable;
                    return;
                }
                String::from_utf8_lossy(&bytes).into_owned()
            }
            Err(_) => {
                let absent = matches!(
                    std::fs::symlink_metadata(&self.applied_file),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound
                );
                let initially = matches!(a.state, AppliedState::Initial | AppliedState::Absent);
                a.state = if absent && initially {
                    AppliedState::Absent
                } else {
                    AppliedState::Unavailable
                };
                return;
            }
        };
        let Some(Value::Object(value)) = parse(Some(&source)) else {
            a.state = AppliedState::Unavailable;
            return;
        };
        let mut applied: Applied = vec![];
        for (sink, entries) in &value {
            let Some(entries) = entries.as_object() else {
                a.state = AppliedState::Unavailable;
                return;
            };
            if !entries.values().all(Value::is_string) {
                a.state = AppliedState::Unavailable;
                return;
            }
            let stamps = entries
                .iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect();
            applied.push((sink.clone(), stamps));
        }
        // never discard known credential names on a partial or failed read
        a.applied = applied;
        a.state = AppliedState::Complete;
    }

    /// `currentSecrets(env)`: what a recovery redacts with; refused while
    /// the applied names cannot be read.
    pub fn current_secrets(&self, env: &[(String, String)]) -> Result<RunLogPrivacy, String> {
        let mut a = self.applied.lock().unwrap_or_else(|p| p.into_inner());
        self.refresh_now(&mut a);
        if a.state == AppliedState::Unavailable {
            return Err("applied secret names unavailable; transcript disabled".into());
        }
        Ok(self.known_secrets(&a.applied, env))
    }

    fn known_secrets(&self, applied: &Applied, env: &[(String, String)]) -> RunLogPrivacy {
        let mut secrets = secret_values(&(self.env)(), applied);
        secrets.extend(secret_values_of(env, applied));
        secrets.extend(self.retained.iter().cloned());
        let names: HashSet<&str> = applied
            .iter()
            .flat_map(|(_, sink)| sink.iter().map(|(k, _)| k.as_str()))
            .collect();
        let credentials = secrets
            .iter()
            .filter(|s| credential_name(&s.name) || names.contains(s.name.as_str()))
            .cloned()
            .collect();
        RunLogPrivacy {
            secrets,
            credentials,
        }
    }
}

impl RunLogger for DiskRunLogger {
    fn open(
        &self,
        run: &Run,
        argv: &[String],
        env: &[(String, String)],
        on_error: OnError,
    ) -> Option<Arc<RunLog>> {
        let mut a = self.applied.lock().unwrap_or_else(|p| p.into_inner());
        self.refresh_now(&mut a);
        let privacy = self.known_secrets(&a.applied, env);
        let made = if a.state == AppliedState::Unavailable {
            Err("applied secret names unavailable; transcript disabled".to_string())
        } else {
            RunLog::new(RunLogInit {
                dir: self.dir.clone(),
                id: run.id.clone(),
                repo_id: run.repo_id.clone(),
                action: run.action.clone(),
                harness: run.harness.clone(),
                argv: argv.to_vec(),
                secrets: privacy.secrets.clone(),
                credentials: Some(privacy.credentials.clone()),
                on_error: on_error.clone(),
                now: self.now.clone(),
                max: self.max,
            })
        };
        self.refresh_now(&mut a);
        match made {
            Ok(log) => Some(Arc::new(log)),
            Err(why) => {
                let words = redact_line(&why, &privacy.secrets).0;
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_error(words)));
                None
            }
        }
    }
}

/* ---------- restart recovery ---------- */

/// What a restart knows of a run the transcript left open (`closeOpen`'s
/// hint).
#[derive(Debug, Clone, Default)]
pub struct RecoveryHint {
    pub verb: Option<String>,
    pub note: Option<String>,
    pub session: Option<String>,
    pub branch: Option<crate::runtypes::RunBranch>,
}

fn close_one(
    dir: &str,
    id: &str,
    hint: &dyn Fn(&str) -> Option<RecoveryHint>,
    privacy: &RunLogPrivacy,
    now: i64,
) -> Option<Res<bool>> {
    let folder = join(dir, id);
    let path = join(&folder, WIRE);
    let original = read(&path)?;
    let lines: Vec<&str> = original.split('\n').filter(|l| !l.is_empty()).collect();
    let first = parse(lines.first().copied());
    let existing = read_kept_value(dir, id);
    let existing_run: Option<Run> = existing
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let start = match (&first, &existing_run) {
        (Some(f), Some(e)) if f.get("canopy").and_then(Value::as_str) == Some("cut") => obj(vec![
            ("canopy", json!("start")),
            ("run", json!(id)),
            ("repo", json!(e.repo_id)),
            ("action", json!(e.action)),
            ("harness", json!(e.harness)),
            ("at", json!(e.started_at)),
        ]),
        _ => first.clone().unwrap_or(Value::Null),
    };
    let (at, repo, action, harness) = start_fields(&start, id)?;
    Some((|| -> Res<bool> {
        // validate every typed routing fact before retaining it
        if let Some(e) = &existing_run {
            snapshot(e, privacy)?;
        } else if existing.is_some() {
            return Ok(false);
        }
        let ended = lines.iter().any(|l| {
            parse(Some(l)).is_some_and(|v| {
                matches!(v.get("canopy").and_then(Value::as_str), Some("end" | "cut"))
            })
        });
        let hints = hint(id).unwrap_or_default();
        let mut recovered = bare_run(id, &repo, &action, &harness, at);
        recovered.verb = hints.verb.clone().unwrap_or_else(|| action.clone());
        recovered.note = hints.note.clone().unwrap_or_default();
        recovered.ended_at = Some(now);
        recovered.session = hints.session.clone();
        recovered.branch = hints.branch.clone();
        let mut recovery = privacy.clone();
        recovery.secrets.push(Secret::new("CANOPY_RUN", id));
        recovery.secrets.push(Secret::new("CANOPY_REPO", &repo));
        // Existing bytes already passed the old logger's boundary. Only new
        // hints and the new end marker are serialized here.
        let provisional = existing
            .as_ref()
            .is_some_and(|e| e.get("endedAt").is_none());
        let safe = match &existing {
            Some(e) if provisional => {
                let mut e = e.clone();
                if let Some(m) = e.as_object_mut() {
                    m.insert("endedAt".into(), json!(now));
                }
                e
            }
            Some(e) => e.clone(),
            None => snapshot(&recovered, &recovery)?,
        };
        if !terminal(safe.get("status")) {
            return Ok(false);
        }
        let field = |k: &str| {
            safe.get(k)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        trusted(id, privacy)?;
        trusted(&field("repoId"), privacy)?;
        trusted(&field("harness"), privacy)?;
        trusted(&field("status"), privacy)?;
        check_facts(&safe, privacy)?;
        let end = obj(vec![
            ("canopy", json!("end")),
            ("at", json!(now)),
            ("status", json!(field("status"))),
        ]);
        check_facts(&end, privacy)?;
        trusted("end", privacy)?;
        if !ended {
            let sep = if original.ends_with('\n') { "" } else { "\n" };
            atomic(&path, &format!("{original}{sep}{}\n", stringify(&end)))?;
        }
        if existing.is_none() || provisional {
            atomic(&join(&folder, RUN_FILE), &format!("{}\n", stringify(&safe)))?;
        }
        chmod(&folder, 0o700)?;
        gzip(&folder)?;
        Ok(true)
    })())
}

/// `closeOpen(dir, hint, privacy, now)`: every wire a restart left open is
/// closed as stopped, with an end line, a record and its gzip. Recovery
/// takes the current secrets explicitly, because hints are payload. A
/// record whose metadata collides with a credential is removed; any other
/// unsound one is left for its peers' sake.
pub fn close_open(
    dir: &str,
    hint: &dyn Fn(&str) -> Option<RecoveryHint>,
    privacy: &RunLogPrivacy,
    now: i64,
) -> Vec<String> {
    let _q = serialized();
    let mut closed = vec![];
    for id in folders(dir) {
        match close_one(dir, &id, hint, privacy, now) {
            Some(Ok(true)) => closed.push(id),
            Some(Err(LogErr::Collision)) => reject_folder(&join(dir, &id)),
            _ => {}
        }
    }
    let _ = rebuild(dir, false);
    closed
}

#[cfg(test)]
mod tests;
