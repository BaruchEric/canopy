//! What an agent did, read from its session's transcript on this machine
//! (`src/core/activity.ts`): the drill-down of a registry card
//! (`GET /api/agents/activity`).
//!
//! Claude Code keeps `~/.claude/projects/<folder>/<session>.jsonl`, a record
//! per message block, with its own title, last prompt and cost records beside
//! them; Codex keeps a rollout under `$CODEX_HOME/sessions/YYYY/MM/DD/` whose
//! name ends in the session id, with response items and events (and, from
//! 0.159, completed items that say some of the same things again).
//!
//! A file is found by harness and session id alone, so a path from the page
//! never reaches the disk. A transcript runs to megabytes, so it is read once
//! and then only from where the last reading stopped; the tally is pure
//! (`feed_line`, `activity_of`).

use crate::js::{number_string, round, slice_units};
use crate::pathx::{JS_DOT, JS_S, dirname, join, js_len, js_squash_ws, js_trim, locale_cmp};
use crate::sessions::{
    CODEX_DAYS, claude_home, codex_day_dirs, codex_home, is_session_id, project_folder,
};
use crate::types::now_ms;
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::str::FromStr as _;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::UNIX_EPOCH;

/// Records further apart than this are a pause, not work (`ACTIVE_GAP`).
pub const ACTIVE_GAP: i64 = 5 * 60_000;
/// How many of the newest events a reading hands out (`ACTIVITY_EVENTS`).
pub const ACTIVITY_EVENTS: usize = 40;
/// How many tools and files a reading names.
const TOOLS_SHOWN: usize = 12;
const FILES_KEPT: usize = 30;
/// How long an event's line and the last prompt or reply may run.
const LINE_CHARS: usize = 160;
const SAID_CHARS: usize = 400;
/// The same words twice within this are one message said two ways (codex).
const SAME_SPAN: i64 = 5_000;
/// How many ended task ids a tally remembers.
const SETTLED_MAX: usize = 500;
/// How many sessions' readings are kept, the least lately asked dropped.
const HELD_MAX: usize = 32;
/// How much is read at a time; a record past it (an image, a huge output)
/// is passed over rather than held whole.
const CHUNK: usize = 4 << 20;

const EDIT_TOOLS: &[&str] = &["Edit", "Write", "MultiEdit", "NotebookEdit"];
const ENDED: &[&str] = &["completed", "failed", "killed", "stopped"];
const CODEX_AGENT_ENDED: &[&str] = &[
    "completed",
    "failed",
    "errored",
    "error",
    "interrupted",
    "shutdown",
    "closed",
    "cancelled",
    "canceled",
    "aborted",
    "killed",
    "stopped",
];
const CODEX_EXEC_TOOLS: &[&str] = &[
    "exec",
    "exec_command",
    "write_stdin",
    "shell",
    "unified_exec",
];
const STOPS: &[&str] = &["TaskStop", "KillShell", "KillBash"];

static PATCH_FILE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?m)^\*\*\* (?:Add|Update|Delete) File: ({JS_DOT}+)$"
    ))
    .unwrap()
});
static CMD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"\bcmd{JS_S}*:{JS_S}*"((?:[^"\\]|\\{JS_DOT})*)""#
    ))
    .unwrap()
});
static TOOLS_FN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\btools\.([A-Za-z0-9_]+)\(").unwrap());
static CODEX_EXEC_RESULT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#""wall_time_seconds"{JS_S}*:{JS_S}*[-\d.eE+]+{JS_S}*,((?:{JS_S}*"(?:exit_code|session_id)"{JS_S}*:{JS_S}*-?[0-9]+{JS_S}*,?)*)"#
    ))
    .unwrap()
});
static SESSION_ID_FIELD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r#""session_id"{JS_S}*:{JS_S}*([0-9]+)"#)).unwrap());
static CODEX_EXEC_WORDS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^Process running with session ID ([0-9]+)").unwrap());
static BACKGROUND_WORDS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^{JS_S}*Command running in background with ID: ([A-Za-z0-9_-]+)"
    ))
    .unwrap()
});
static TASK_NOTIFICATION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)<task-notification>(.*?)(?:</task-notification>|\z)").unwrap()
});
static TASK_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<task-id>([A-Za-z0-9_-]+)</task-id>").unwrap());
static TASK_STATUS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<status>([A-Za-z0-9_]+)</status>").unwrap());

/// Token totals kept apart (`input`, `output`, `cacheRead`, `cacheWrite`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tokens {
    pub input: i64,
    pub output: i64,
    pub cache_read: i64,
    pub cache_write: i64,
}

/// One thing an agent did (`ActivityEvent` in `src/core/types.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityEvent {
    pub at: Option<i64>,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    pub text: String,
}

/// One piece of background work a session started (`BackgroundTask`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundTask {
    pub id: String,
    pub kind: String,
    pub at: Option<i64>,
    pub until: Option<i64>,
}

/// A tool name and call count in `AgentActivity.tools`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCount {
    pub name: String,
    pub count: usize,
}

/// An open tool call in progress (`AgentActivity.tool`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenTool {
    pub name: String,
    pub at: Option<i64>,
}

/// `GET /api/agents/activity` (`AgentActivity` in `src/core/types.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentActivity {
    pub harness: String,
    pub session: String,
    pub bytes: u64,
    pub written_at: i64,
    pub title: Option<String>,
    pub first_prompt: Option<String>,
    pub last_prompt: Option<String>,
    pub last_reply: Option<String>,
    pub first_at: Option<i64>,
    pub last_at: Option<i64>,
    pub active_ms: i64,
    pub prompts: usize,
    pub tool_calls: usize,
    pub tool_errors: usize,
    pub tools: Vec<ToolCount>,
    pub files: Vec<String>,
    pub files_touched: usize,
    pub tokens: Tokens,
    pub models: Vec<String>,
    pub cost_usd: Option<f64>,
    pub lines_added: Option<i64>,
    pub lines_removed: Option<i64>,
    pub subagents: usize,
    pub events: Vec<ActivityEvent>,
    pub background: Vec<BackgroundTask>,
    pub tool: Option<OpenTool>,
}

/// A transcript read so far (`Tally`). Plain data kept by the reader between
/// readings and fed one line at a time.
#[derive(Debug, Clone)]
pub struct Tally {
    pub harness: String,
    pub ai_title: Option<String>,
    pub agent_name: Option<String>,
    pub summary: Option<String>,
    pub first_prompt: Option<String>,
    pub last_prompt: Option<String>,
    pub last_prompt_at: Option<i64>,
    /// Claude Code's own last-prompt record, for a file whose prompts were cut
    pub prompt_hint: Option<String>,
    pub last_reply: Option<String>,
    pub last_reply_at: Option<i64>,
    pub first_at: Option<i64>,
    pub last_at: Option<i64>,
    pub active_ms: i64,
    pub prompts: usize,
    pub tool_calls: usize,
    pub tool_errors: usize,
    pub tools: HashMap<String, usize>,
    /// the latest first, each once
    pub files: Vec<String>,
    pub touched: HashSet<String>,
    /// Claude writes a message a record per block, each carrying the usage so
    /// far: the message in hand's latest, added in when the next one starts
    pub tokens: Tokens,
    pub msg_id: Option<String>,
    pub msg_usage: Option<Tokens>,
    /// latest Claude assistant message id, so a new message drops any call left open by an earlier one
    pub assistant_id: Option<String>,
    /// Codex writes its running total; the latest stands
    pub totals: Option<Tokens>,
    /// insertion-ordered unique model names
    pub models: Vec<String>,
    pub cost_usd: Option<f64>,
    pub lines_added: Option<i64>,
    pub lines_removed: Option<i64>,
    /// call ids to the tool and when it was called (insertion-ordered)
    pub calls: Vec<(String, OpenTool)>,
    pub events: Vec<ActivityEvent>,
    /// background work started and not yet reported back, insertion-ordered
    pub background: Vec<BackgroundTask>,
    /// task ids a notification said ended, oldest first
    pub settled: VecDeque<String>,
}

/// `newTally(harness)`.
pub fn new_tally(harness: &str) -> Tally {
    Tally {
        harness: harness.to_string(),
        ai_title: None,
        agent_name: None,
        summary: None,
        first_prompt: None,
        last_prompt: None,
        last_prompt_at: None,
        prompt_hint: None,
        last_reply: None,
        last_reply_at: None,
        first_at: None,
        last_at: None,
        active_ms: 0,
        prompts: 0,
        tool_calls: 0,
        tool_errors: 0,
        tools: HashMap::new(),
        files: Vec::new(),
        touched: HashSet::new(),
        tokens: Tokens::default(),
        msg_id: None,
        msg_usage: None,
        assistant_id: None,
        totals: None,
        models: Vec::new(),
        cost_usd: None,
        lines_added: None,
        lines_removed: None,
        calls: Vec::new(),
        events: Vec::new(),
        background: Vec::new(),
        settled: VecDeque::new(),
    }
}

fn str_val(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str).filter(|s| !js_trim(s).is_empty())
}

fn num_f64(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64).filter(|n| n.is_finite())
}

fn num_i64(v: Option<&Value>) -> Option<i64> {
    num_f64(v).map(|n| n as i64)
}

fn one_line(s: &str, max: usize) -> String {
    let squashed = js_squash_ws(s);
    let l = js_trim(&squashed);
    if js_len(l) > max {
        format!("{}…", slice_units(l, 0, Some(max - 1)))
    } else {
        l.to_string()
    }
}

fn parse_time(v: Option<&Value>) -> Option<i64> {
    let s = v.and_then(Value::as_str)?;
    if let Ok(ts) = Timestamp::from_str(s) {
        return Some(ts.as_millisecond());
    }
    crate::cron::parse_date_time(s, &TimeZone::system())
        .map(|ms| ms as i64)
        .or_else(|| {
            let date = s.parse::<Date>().ok()?;
            date.at(0, 0, 0, 0)
                .to_zoned_datetime(TimeZone::UTC)
                .ok()
                .map(|z| z.timestamp().as_millisecond())
        })
}

/// Words a person typed, or None for the harness's own: a tag-wrapped block
/// (a slash command, its output, a reminder), Claude's caveat, a note that
/// the turn was interrupted.
fn typed_line(text: &str) -> Option<String> {
    let squashed = js_squash_ws(text);
    let l = js_trim(&squashed);
    if l.is_empty()
        || l.starts_with('<')
        || l.starts_with("Caveat:")
        || l.starts_with("[Request interrupted")
    {
        return None;
    }
    Some(l.to_string())
}

/// The files an `apply_patch` names, each once (`patchFiles`).
pub fn patch_files(patch: &str) -> Vec<String> {
    let mut out = Vec::new();
    for cap in PATCH_FILE_RE.captures_iter(patch) {
        if let Some(m) = cap.get(1) {
            let f = js_trim(m.as_str());
            if !f.is_empty() && !out.iter().any(|x| x == f) {
                out.push(f.to_string());
            }
        }
    }
    out
}

/// A command's words as one line: codex's `bash -lc '<line>'` is its line.
fn argv_line(argv: &[Value]) -> String {
    let words: Vec<&str> = argv.iter().filter_map(Value::as_str).collect();
    if words.len() >= 3 && matches!(words[1], "-c" | "-lc") {
        words[2..].join(" ")
    } else {
        words.join(" ")
    }
}

/// One line for a tool call (`toolText`).
pub fn tool_text(name: &str, input: &Value) -> String {
    if let Some(s) = input.as_str() {
        let files = patch_files(s);
        if !files.is_empty() {
            return one_line(&files.join(", "), LINE_CHARS);
        }
        if let Some(cap) = CMD_RE.captures(s)
            && let Some(raw) = cap.get(1)
        {
            let raw = raw.as_str();
            let decoded = serde_json::from_str::<String>(&format!("\"{raw}\""))
                .unwrap_or_else(|_| raw.to_string());
            return one_line(&decoded, LINE_CHARS);
        }
        if let Some(cap) = TOOLS_FN_RE.captures(s)
            && let Some(fn_name) = cap.get(1)
        {
            return fn_name.as_str().to_string();
        }
        let line = one_line(s, LINE_CHARS);
        return if line.is_empty() {
            name.to_string()
        } else {
            line
        };
    }
    let Some(obj) = input.as_object() else {
        return name.to_string();
    };
    if let Some(patch) = str_val(obj.get("input")).or_else(|| str_val(obj.get("patch"))) {
        let files = patch_files(patch);
        if !files.is_empty() {
            return one_line(&files.join(", "), LINE_CHARS);
        }
    }
    for k in ["command", "cmd"] {
        if let Some(arr) = obj.get(k).and_then(Value::as_array) {
            let line = one_line(&argv_line(arr), LINE_CHARS);
            return if line.is_empty() {
                name.to_string()
            } else {
                line
            };
        }
    }
    for k in [
        "command",
        "cmd",
        "file_path",
        "notebook_path",
        "pattern",
        "path",
        "query",
        "url",
        "description",
        "prompt",
        "skill",
    ] {
        if let Some(v) = str_val(obj.get(k)) {
            return one_line(v, LINE_CHARS);
        }
    }
    name.to_string()
}

/// The files a tool call writes: a Claude file tool's path, a patch's files.
fn files_of(name: &str, input: &Value) -> Vec<String> {
    if let Some(s) = input.as_str() {
        return patch_files(s);
    }
    let Some(obj) = input.as_object() else {
        return Vec::new();
    };
    if EDIT_TOOLS.contains(&name) {
        return str_val(obj.get("file_path"))
            .or_else(|| str_val(obj.get("notebook_path")))
            .map(|f| vec![f.to_string()])
            .unwrap_or_default();
    }
    str_val(obj.get("input"))
        .or_else(|| str_val(obj.get("patch")))
        .map(patch_files)
        .unwrap_or_default()
}

/// Text out of a content list: a string, or the first part with text.
fn text_of(content: Option<&Value>) -> Option<&str> {
    match content? {
        Value::String(s) => Some(s.as_str()),
        Value::Array(parts) => parts.iter().find_map(|part| {
            part.as_object()
                .and_then(|o| o.get("text"))
                .and_then(Value::as_str)
        }),
        _ => None,
    }
}

fn stamp(t: &mut Tally, at: Option<i64>) {
    let Some(at) = at else { return };
    if t.first_at.is_none() {
        t.first_at = Some(at);
    }
    if let Some(last) = t.last_at
        && at > last
        && at - last <= ACTIVE_GAP
    {
        t.active_ms += at - last;
    }
    if t.last_at.is_none_or(|last| at > last) {
        t.last_at = Some(at);
    }
}

fn push_event(t: &mut Tally, ev: ActivityEvent) {
    t.events.push(ev);
    if t.events.len() > ACTIVITY_EVENTS * 2 {
        let drop_n = t.events.len() - ACTIVITY_EVENTS;
        t.events.drain(0..drop_n);
    }
}

fn near(a: Option<i64>, b: Option<i64>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => (a - b).abs() < SAME_SPAN,
        _ => true,
    }
}

fn prompt(t: &mut Tally, at: Option<i64>, text: &str) {
    let Some(line) = typed_line(text) else {
        return;
    };
    let said = one_line(&line, SAID_CHARS);
    if t.last_prompt.as_deref() == Some(said.as_str()) && near(at, t.last_prompt_at) {
        return;
    }
    t.prompts += 1;
    if t.first_prompt.is_none() {
        t.first_prompt = Some(said.clone());
    }
    t.last_prompt = Some(said);
    t.last_prompt_at = at;
    push_event(
        t,
        ActivityEvent {
            at,
            kind: "prompt".into(),
            tool: None,
            text: one_line(&line, LINE_CHARS),
        },
    );
}

fn reply(t: &mut Tally, at: Option<i64>, text: &str) {
    if js_trim(text).is_empty() {
        return;
    }
    let said = one_line(text, SAID_CHARS);
    if t.last_reply.as_deref() == Some(said.as_str()) && near(at, t.last_reply_at) {
        return;
    }
    t.last_reply = Some(said);
    t.last_reply_at = at;
    push_event(
        t,
        ActivityEvent {
            at,
            kind: "reply".into(),
            tool: None,
            text: one_line(text, LINE_CHARS),
        },
    );
}

fn set_call(t: &mut Tally, id: &str, name: &str, at: Option<i64>) {
    let entry = OpenTool {
        name: name.to_string(),
        at,
    };
    if let Some((_, existing)) = t.calls.iter_mut().find(|(k, _)| k == id) {
        *existing = entry;
    } else {
        t.calls.push((id.to_string(), entry));
    }
}

fn take_call_name(t: &mut Tally, id: &str) -> Option<String> {
    let pos = t.calls.iter().position(|(k, _)| k == id)?;
    Some(t.calls.remove(pos).1.name)
}

fn call(t: &mut Tally, at: Option<i64>, name: &str, input: &Value, id: Option<&Value>) {
    t.tool_calls += 1;
    *t.tools.entry(name.to_string()).or_insert(0) += 1;
    if let Some(id) = id.and_then(Value::as_str).filter(|s| !s.is_empty()) {
        set_call(t, id, name, at);
    }
    // a task stopped by hand gets no notice of its own
    if STOPS.contains(&name)
        && let Some(obj) = input.as_object()
        && let Some(task) = str_val(obj.get("task_id"))
            .or_else(|| str_val(obj.get("shell_id")))
            .or_else(|| str_val(obj.get("bash_id")))
    {
        end_task(t, task);
    }
    for f in files_of(name, input) {
        if t.touched.contains(&f) {
            t.files.retain(|x| x != &f);
        }
        t.touched.insert(f.clone());
        t.files.insert(0, f);
    }
    if t.files.len() > FILES_KEPT {
        t.files.truncate(FILES_KEPT);
    }
    push_event(
        t,
        ActivityEvent {
            at,
            kind: "tool".into(),
            tool: Some(name.to_string()),
            text: tool_text(name, input),
        },
    );
}

fn codex_shell(session: &str) -> String {
    format!("exec:{session}")
}

fn start_task(t: &mut Tally, task: BackgroundTask) {
    if t.settled.iter().any(|x| x == &task.id) || t.background.iter().any(|b| b.id == task.id) {
        return;
    }
    t.background.push(task);
}

fn end_task(t: &mut Tally, id: &str) {
    t.background.retain(|b| b.id != id);
    t.settled.retain(|x| x != id);
    t.settled.push_back(id.to_string());
    if t.settled.len() > SETTLED_MAX {
        t.settled.pop_front();
    }
}

fn started_tasks(t: &mut Tally, result: Option<&Value>, at: Option<i64>) {
    let Some(obj) = result.and_then(Value::as_object) else {
        return;
    };
    if let Some(shell) = str_val(obj.get("backgroundTaskId")) {
        start_task(
            t,
            BackgroundTask {
                id: shell.to_string(),
                kind: "shell".into(),
                at,
                until: None,
            },
        );
        return;
    }
    if let Some(monitor) = str_val(obj.get("taskId"))
        && (obj.contains_key("timeoutMs") || obj.contains_key("persistent"))
    {
        let ms = num_i64(obj.get("timeoutMs"));
        let persistent = obj.get("persistent") == Some(&Value::Bool(true));
        let until = if persistent {
            None
        } else {
            at.zip(ms).map(|(a, m)| a + m)
        };
        start_task(
            t,
            BackgroundTask {
                id: monitor.to_string(),
                kind: "monitor".into(),
                at,
                until,
            },
        );
        return;
    }
    if let Some(agent) = str_val(obj.get("agentId"))
        && obj.get("isAsync") == Some(&Value::Bool(true))
    {
        start_task(
            t,
            BackgroundTask {
                id: agent.to_string(),
                kind: "agent".into(),
                at,
                until: None,
            },
        );
    }
}

/// Every task a notification in this raw line says ended (`settleTasks`).
pub fn settle_tasks(t: &mut Tally, line: &str) {
    for cap in TASK_NOTIFICATION_RE.captures_iter(line) {
        let body = cap.get(1).map_or("", |m| m.as_str());
        let id = TASK_ID_RE
            .captures(body)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str());
        let status = TASK_STATUS_RE
            .captures(body)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str());
        if let (Some(id), Some(status)) = (id, status)
            && ENDED.contains(&status)
        {
            end_task(t, id);
        }
    }
}

fn all_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|x| all_text(Some(x)))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Some(Value::Object(obj)) => {
            if let Some(s) = obj.get("text").and_then(Value::as_str) {
                s.to_string()
            } else {
                all_text(obj.get("content"))
            }
        }
        _ => String::new(),
    }
}

fn codex_execs(t: &mut Tally, text: &str, at: Option<i64>) {
    for cap in CODEX_EXEC_RESULT_RE.captures_iter(text) {
        let fields = cap.get(1).map_or("", |m| m.as_str());
        let Some(session) = SESSION_ID_FIELD_RE
            .captures(fields)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str())
        else {
            continue;
        };
        if fields.contains("\"exit_code\"") {
            end_task(t, &codex_shell(session));
        } else {
            start_task(
                t,
                BackgroundTask {
                    id: codex_shell(session),
                    kind: "shell".into(),
                    at,
                    until: None,
                },
            );
        }
    }
    if let Some(words) = CODEX_EXEC_WORDS_RE
        .captures(text)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())
    {
        start_task(
            t,
            BackgroundTask {
                id: codex_shell(words),
                kind: "shell".into(),
                at,
                until: None,
            },
        );
    }
}

fn codex_item(t: &mut Tally, item: &Map<String, Value>, at: Option<i64>) {
    let kind_type = item.get("type").and_then(Value::as_str);
    if kind_type == Some("CommandExecution") {
        let pid = str_val(item.get("process_id"))
            .map(String::from)
            .or_else(|| num_f64(item.get("process_id")).map(number_string));
        if let Some(pid) = pid {
            end_task(t, &codex_shell(&pid));
        }
        return;
    }
    if kind_type != Some("SubAgentActivity") {
        return;
    }
    let (Some(agent), Some(kind)) = (
        str_val(item.get("agent_thread_id")),
        str_val(item.get("kind")),
    ) else {
        return;
    };
    if kind == "started" {
        start_task(
            t,
            BackgroundTask {
                id: agent.to_string(),
                kind: "agent".into(),
                at,
                until: None,
            },
        );
    } else if CODEX_AGENT_ENDED.contains(&kind) {
        end_task(t, agent);
    }
}

fn record_model(t: &mut Tally, v: Option<&Value>) {
    if let Some(m) = str_val(v)
        && !m.starts_with('<')
        && !t.models.iter().any(|x| x == m)
    {
        t.models.push(m.to_string());
    }
}

fn add_tokens(a: Tokens, b: Tokens) -> Tokens {
    Tokens {
        input: a.input + b.input,
        output: a.output + b.output,
        cache_read: a.cache_read + b.cache_read,
        cache_write: a.cache_write + b.cache_write,
    }
}

fn claude_usage(u: Option<&Value>) -> Option<Tokens> {
    let u = u.and_then(Value::as_object)?;
    Some(Tokens {
        input: num_i64(u.get("input_tokens")).unwrap_or(0),
        output: num_i64(u.get("output_tokens")).unwrap_or(0),
        cache_read: num_i64(u.get("cache_read_input_tokens")).unwrap_or(0),
        cache_write: num_i64(u.get("cache_creation_input_tokens")).unwrap_or(0),
    })
}

fn codex_usage(u: Option<&Value>) -> Option<Tokens> {
    let u = u.and_then(Value::as_object)?;
    let cached = num_i64(u.get("cached_input_tokens")).unwrap_or(0);
    let raw_input = num_i64(u.get("input_tokens")).unwrap_or(0);
    Some(Tokens {
        input: (raw_input - cached).max(0),
        output: num_i64(u.get("output_tokens")).unwrap_or(0),
        cache_read: cached,
        cache_write: num_i64(u.get("cache_write_input_tokens")).unwrap_or(0),
    })
}

fn feed_claude(t: &mut Tally, rec: &Map<String, Value>) {
    match rec.get("type").and_then(Value::as_str) {
        Some("ai-title") => {
            if let Some(v) = str_val(rec.get("aiTitle")) {
                t.ai_title = Some(v.to_string());
            }
            return;
        }
        Some("agent-name") => {
            if let Some(v) = str_val(rec.get("agentName")) {
                t.agent_name = Some(v.to_string());
            }
            return;
        }
        Some("summary") => {
            if let Some(v) = str_val(rec.get("summary")) {
                t.summary = Some(v.to_string());
            }
            return;
        }
        Some("last-prompt") => {
            if let Some(v) = str_val(rec.get("lastPrompt")) {
                t.prompt_hint = Some(v.to_string());
            }
            return;
        }
        Some("cost-state") => {
            if let Some(v) = num_f64(rec.get("totalCostUSD")) {
                t.cost_usd = Some(v);
            }
            if let Some(v) = num_i64(rec.get("totalLinesAdded")) {
                t.lines_added = Some(v);
            }
            if let Some(v) = num_i64(rec.get("totalLinesRemoved")) {
                t.lines_removed = Some(v);
            }
            return;
        }
        Some("user" | "assistant") => {}
        _ => return,
    }

    if rec.get("isSidechain") == Some(&Value::Bool(true)) {
        return;
    }
    let Some(msg) = rec.get("message").and_then(Value::as_object) else {
        return;
    };
    let at = parse_time(rec.get("timestamp"));
    stamp(t, at);

    if rec.get("type").and_then(Value::as_str) == Some("user") {
        started_tasks(t, rec.get("toolUseResult"), at);
        if rec.get("isMeta") == Some(&Value::Bool(true)) {
            return;
        }
        match msg.get("content") {
            Some(Value::String(s)) => {
                prompt(t, at, s);
            }
            Some(Value::Array(parts)) => {
                let mut typed = false;
                for part in parts {
                    let Some(part) = part.as_object() else {
                        continue;
                    };
                    match part.get("type").and_then(Value::as_str) {
                        Some("text") if !typed => {
                            if let Some(text) = part.get("text").and_then(Value::as_str) {
                                typed = true;
                                prompt(t, at, text);
                            }
                        }
                        Some("tool_result") => {
                            let id = part
                                .get("tool_use_id")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            let tool = take_call_name(t, id);
                            if tool.is_none() || tool.as_deref() == Some("Bash") {
                                let content_text = text_of(part.get("content")).unwrap_or("");
                                if let Some(shell) = BACKGROUND_WORDS_RE
                                    .captures(content_text)
                                    .and_then(|c| c.get(1))
                                    .map(|m| m.as_str())
                                {
                                    start_task(
                                        t,
                                        BackgroundTask {
                                            id: shell.to_string(),
                                            kind: "shell".into(),
                                            at,
                                            until: None,
                                        },
                                    );
                                }
                            }
                            if part.get("is_error") != Some(&Value::Bool(true)) {
                                continue;
                            }
                            t.tool_errors += 1;
                            let err_text =
                                one_line(text_of(part.get("content")).unwrap_or(""), LINE_CHARS);
                            push_event(
                                t,
                                ActivityEvent {
                                    at,
                                    kind: "error".into(),
                                    tool,
                                    text: if err_text.is_empty() {
                                        "failed".into()
                                    } else {
                                        err_text
                                    },
                                },
                            );
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        return;
    }

    let assistant_id = msg.get("id").and_then(Value::as_str);
    if let Some(aid) = assistant_id
        && t.assistant_id.as_deref() != Some(aid)
    {
        t.calls.clear();
        t.assistant_id = Some(aid.to_string());
    }
    record_model(t, msg.get("model"));
    if let Some(usage) = claude_usage(msg.get("usage")) {
        let id = msg.get("id").and_then(Value::as_str);
        if id.is_none() || id != t.msg_id.as_deref() {
            if let Some(prev) = t.msg_usage {
                t.tokens = add_tokens(t.tokens, prev);
            }
            t.msg_id = id.map(String::from);
        }
        t.msg_usage = Some(usage);
    }
    let Some(parts) = msg.get("content").and_then(Value::as_array) else {
        return;
    };
    for part in parts {
        let Some(part) = part.as_object() else {
            continue;
        };
        match part.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    reply(t, at, text);
                }
            }
            Some("tool_use") => {
                if let Some(name) = part.get("name").and_then(Value::as_str) {
                    let input = part.get("input").unwrap_or(&Value::Null);
                    call(t, at, name, input, part.get("id"));
                }
            }
            _ => {}
        }
    }
}

fn feed_codex(t: &mut Tally, rec: &Map<String, Value>) {
    let Some(p) = rec.get("payload").and_then(Value::as_object) else {
        return;
    };
    let at = parse_time(rec.get("timestamp"));
    let rec_type = rec.get("type").and_then(Value::as_str);
    if rec_type == Some("turn_context") {
        record_model(t, p.get("model"));
        return;
    }
    if rec_type == Some("event_msg") {
        match p.get("type").and_then(Value::as_str) {
            Some("user_message") => {
                stamp(t, at);
                if let Some(msg) = p.get("message").and_then(Value::as_str) {
                    prompt(t, at, msg);
                }
            }
            Some("agent_message") => {
                stamp(t, at);
                if let Some(msg) = p.get("message").and_then(Value::as_str) {
                    reply(t, at, msg);
                }
            }
            Some("item_completed") => {
                stamp(t, at);
                let item = p.get("item").and_then(Value::as_object);
                let text = item.and_then(|i| text_of(i.get("content")));
                let item_type = item.and_then(|i| i.get("type")).and_then(Value::as_str);
                if let (Some(text), Some("UserMessage")) = (text, item_type) {
                    prompt(t, at, text);
                } else if let (Some(text), Some("AgentMessage")) = (text, item_type) {
                    reply(t, at, text);
                } else if let Some(item) = item {
                    codex_item(t, item, at);
                }
            }
            Some("token_count") => {
                let info = p.get("info").and_then(Value::as_object);
                if let Some(totals) = info.and_then(|i| codex_usage(i.get("total_token_usage"))) {
                    t.totals = Some(totals);
                }
            }
            Some("thread_settings_applied") => {
                if let Some(ts) = p.get("thread_settings").and_then(Value::as_object) {
                    record_model(t, ts.get("model"));
                }
            }
            Some("task_started" | "task_complete") => {
                stamp(t, at);
            }
            Some("turn_aborted") => {
                stamp(t, at);
                t.calls.clear();
            }
            _ => {}
        }
        return;
    }
    if rec_type != Some("response_item") {
        return;
    }
    match p.get("type").and_then(Value::as_str) {
        Some("function_call") => {
            stamp(t, at);
            let raw_args = p.get("arguments").cloned().unwrap_or(Value::Null);
            let input = match &raw_args {
                Value::String(s) => serde_json::from_str::<Value>(s).unwrap_or(raw_args),
                _ => raw_args,
            };
            let name = str_val(p.get("name")).unwrap_or("function");
            call(t, at, name, &input, p.get("call_id"));
        }
        Some("custom_tool_call") => {
            stamp(t, at);
            let name = str_val(p.get("name")).unwrap_or("tool");
            let input = p.get("input").unwrap_or(&Value::Null);
            call(t, at, name, input, p.get("call_id"));
        }
        Some("local_shell_call") => {
            stamp(t, at);
            let input = p
                .get("action")
                .filter(|v| v.is_object())
                .unwrap_or(&Value::Null);
            call(t, at, "shell", input, p.get("call_id"));
        }
        Some("web_search_call") => {
            stamp(t, at);
            let input = p
                .get("action")
                .filter(|v| v.is_object())
                .unwrap_or(&Value::Null);
            call(t, at, "web_search", input, None);
        }
        Some("function_call_output" | "custom_tool_call_output") => {
            stamp(t, at);
            let tool = p
                .get("call_id")
                .and_then(Value::as_str)
                .and_then(|id| take_call_name(t, id));
            if tool.is_none()
                || tool
                    .as_deref()
                    .is_some_and(|n| CODEX_EXEC_TOOLS.contains(&n))
            {
                codex_execs(t, &all_text(p.get("output")), at);
            }
        }
        _ => {}
    }
}

/// One transcript line into the tally; a line that does not parse (the last one
/// cut mid-write, a stray) says nothing (`feedLine`).
pub fn feed_line(t: &mut Tally, line: &str) {
    if js_trim(line).is_empty() {
        return;
    }
    let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line) else {
        return;
    };
    if t.harness == "codex" {
        feed_codex(t, &rec);
        return;
    }
    if t.harness != "claude" {
        return;
    }
    let carrier = matches!(
        rec.get("type").and_then(Value::as_str),
        Some("user" | "queue-operation" | "attachment")
    );
    if carrier
        && rec.get("isSidechain") != Some(&Value::Bool(true))
        && line.contains("<task-notification>")
    {
        settle_tasks(t, line);
    }
    feed_claude(t, &rec);
}

fn open_call(t: &Tally) -> Option<OpenTool> {
    let mut first: Option<&OpenTool> = None;
    for (_, c) in &t.calls {
        let take = match first {
            None => true,
            Some(f) => match (c.at, f.at) {
                (Some(ca), None) => {
                    let _ = ca;
                    true
                }
                (Some(ca), Some(fa)) => ca < fa,
                _ => false,
            },
        };
        if take {
            first = Some(c);
        }
    }
    first.cloned()
}

/// What the tally says, as the page reads it (`activityOf`).
pub fn activity_of(
    t: &Tally,
    session: &str,
    bytes: u64,
    written_at: i64,
    subagents: usize,
) -> AgentActivity {
    let tokens = t.totals.unwrap_or_else(|| {
        t.msg_usage
            .map_or(t.tokens, |usage| add_tokens(t.tokens, usage))
    });
    let title = t
        .ai_title
        .as_deref()
        .or(t.agent_name.as_deref())
        .or(t.summary.as_deref())
        .map(|s| one_line(s, LINE_CHARS));
    let mut tools: Vec<ToolCount> = t
        .tools
        .iter()
        .map(|(name, &count)| ToolCount {
            name: name.clone(),
            count,
        })
        .collect();
    tools.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| locale_cmp(&a.name, &b.name))
    });
    tools.truncate(TOOLS_SHOWN);
    let events_start = t.events.len().saturating_sub(ACTIVITY_EVENTS);
    AgentActivity {
        harness: t.harness.clone(),
        session: session.to_string(),
        bytes,
        written_at,
        title,
        first_prompt: t.first_prompt.clone(),
        last_prompt: t
            .last_prompt
            .clone()
            .or_else(|| t.prompt_hint.as_deref().map(|s| one_line(s, SAID_CHARS))),
        last_reply: t.last_reply.clone(),
        first_at: t.first_at,
        last_at: t.last_at,
        active_ms: t.active_ms,
        prompts: t.prompts,
        tool_calls: t.tool_calls,
        tool_errors: t.tool_errors,
        tools,
        files: t.files.clone(),
        files_touched: t.touched.len(),
        tokens,
        models: t.models.clone(),
        cost_usd: t.cost_usd,
        lines_added: t.lines_added,
        lines_removed: t.lines_removed,
        subagents,
        events: t.events[events_start..].to_vec(),
        background: t.background.clone(),
        tool: open_call(t),
    }
}

/* ---------- the files ---------- */

/// Override paths for Claude Code and Codex state directories (`AgentHomes`).
#[derive(Debug, Clone, Default)]
pub struct AgentHomes {
    pub claude: Option<String>,
    pub codex: Option<String>,
}

async fn is_file(path: &str) -> bool {
    tokio::fs::metadata(path).await.is_ok_and(|m| m.is_file())
}

/// Where a session's transcript is on this machine (`findTranscript`).
pub async fn find_transcript(
    harness: &str,
    session: &str,
    cwd: &str,
    homes: &AgentHomes,
    now: i64,
) -> Option<String> {
    if !is_session_id(session) {
        return None;
    }
    if harness == "claude" {
        let base = homes.claude.clone().unwrap_or_else(claude_home);
        let projects = join(&base, "projects");
        let name = format!("{session}.jsonl");
        if !cwd.is_empty() {
            let f = join(&join(&projects, &project_folder(cwd)), &name);
            if is_file(&f).await {
                return Some(f);
            }
        }
        if let Ok(mut entries) = tokio::fs::read_dir(&projects).await {
            while let Ok(Some(entry)) = entries.next_entry().await {
                let d = entry.file_name().to_string_lossy().into_owned();
                let f = join(&join(&projects, &d), &name);
                if is_file(&f).await {
                    return Some(f);
                }
            }
        }
        return None;
    }
    if harness != "codex" {
        return None;
    }
    let base = homes.codex.clone().unwrap_or_else(codex_home);
    let root = join(&base, "sessions");
    let tail = format!("-{session}.jsonl");
    for day in codex_day_dirs(now, CODEX_DAYS) {
        let dir = join(&root, &day);
        let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
            continue;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("rollout-") && name.ends_with(&tail) {
                return Some(join(&dir, &name));
            }
        }
    }
    None
}

async fn subagents_of(file: &str, session: &str) -> usize {
    let dir = join(&join(&dirname(file), session), "subagents");
    let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
        return 0;
    };
    let mut count = 0;
    while let Ok(Some(entry)) = entries.next_entry().await {
        if entry.file_name().to_string_lossy().ends_with(".jsonl") {
            count += 1;
        }
    }
    count
}

#[derive(Debug, Clone)]
struct Held {
    file: String,
    offset: u64,
    skipping: bool,
    tally: Tally,
}

struct ActivityCache {
    /// LRU list: oldest at front, newest at back (max `HELD_MAX`)
    held: Mutex<Vec<(String, Held)>>,
    /// Per-key async lock so concurrent reads on the same session serialize
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

static CACHE: LazyLock<ActivityCache> = LazyLock::new(|| ActivityCache {
    held: Mutex::new(Vec::new()),
    locks: Mutex::new(HashMap::new()),
});

fn key_lock(key: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut locks = CACHE.locks.lock().unwrap_or_else(|e| e.into_inner());
    locks
        .entry(key.to_string())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

fn cache_get(key: &str) -> Option<Held> {
    let held = CACHE.held.lock().unwrap_or_else(|e| e.into_inner());
    held.iter().find(|(k, _)| k == key).map(|(_, h)| h.clone())
}

fn cache_remove(key: &str) {
    let mut held = CACHE.held.lock().unwrap_or_else(|e| e.into_inner());
    held.retain(|(k, _)| k != key);
}

fn cache_put(key: String, h: Held) {
    let mut held = CACHE.held.lock().unwrap_or_else(|e| e.into_inner());
    held.retain(|(k, _)| k != &key);
    held.push((key, h));
    while held.len() > HELD_MAX {
        held.remove(0);
    }
}

fn advance_blocking(mut h: Held, size: u64) -> std::io::Result<Held> {
    let mut fh = std::fs::File::open(&h.file)?;
    while h.offset < size {
        let len = (CHUNK as u64).min(size - h.offset) as usize;
        let mut buf = vec![0u8; len];
        fh.seek(SeekFrom::Start(h.offset))?;
        let mut bytes_read = 0;
        while bytes_read < len {
            let n = fh.read(&mut buf[bytes_read..])?;
            if n == 0 {
                break;
            }
            bytes_read += n;
        }
        let got = &buf[..bytes_read];
        let Some(end) = got.iter().rposition(|&b| b == b'\n') else {
            if bytes_read < CHUNK {
                return Ok(h);
            }
            h.offset += bytes_read as u64;
            h.skipping = true;
            // a record past a chunk is often a huge tool_result (a PDF, an image),
            // so passing over it must not leave its call open forever
            h.tally.calls.clear();
            continue;
        };
        let mut start = 0;
        if h.skipping {
            start = got.iter().position(|&b| b == b'\n').unwrap_or(end) + 1;
            h.skipping = false;
        }
        if start <= end {
            let text = String::from_utf8_lossy(&got[start..end]);
            for line in text.split('\n') {
                feed_line(&mut h.tally, line);
            }
        }
        h.offset += (end + 1) as u64;
    }
    Ok(h)
}

async fn read_once(
    key: &str,
    harness: &str,
    session: &str,
    cwd: &str,
    homes: &AgentHomes,
    now: i64,
) -> Option<AgentActivity> {
    let mut h = cache_get(key);
    let mut meta = match &h {
        Some(existing) => tokio::fs::metadata(&existing.file)
            .await
            .ok()
            .filter(|m| m.is_file()),
        None => None,
    };
    if h.is_none() || meta.is_none() {
        let file = find_transcript(harness, session, cwd, homes, now).await;
        meta = match &file {
            Some(f) => tokio::fs::metadata(f).await.ok().filter(|m| m.is_file()),
            None => None,
        };
        let (Some(file), Some(_)) = (file, &meta) else {
            cache_remove(key);
            return None;
        };
        h = Some(Held {
            file,
            offset: 0,
            skipping: false,
            tally: new_tally(harness),
        });
    }
    let meta = meta?;
    let size = meta.len();
    let mut h = h?;
    // a file shorter than where the last reading stopped was written anew
    if size < h.offset {
        h = Held {
            file: h.file,
            offset: 0,
            skipping: false,
            tally: new_tally(harness),
        };
    }
    if size > h.offset {
        h = tokio::task::spawn_blocking(move || advance_blocking(h, size))
            .await
            .ok()?
            .ok()?;
    }
    let file_path = h.file.clone();
    let tally_snapshot = h.tally.clone();
    cache_put(key.to_string(), h);
    let subagents = if harness == "claude" {
        subagents_of(&file_path, session).await
    } else {
        0
    };
    let written_at = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| round(d.as_secs_f64() * 1000.0) as i64)
        .unwrap_or(0);
    Some(activity_of(
        &tally_snapshot,
        session,
        size,
        written_at,
        subagents,
    ))
}

/// A session's activity on this machine, or None when its transcript is not
/// here (`readActivity`). Concurrent readings for the same session serialize so
/// two never feed the same tally twice.
pub async fn read_activity(
    harness: &str,
    session: &str,
    cwd: &str,
    homes: &AgentHomes,
) -> Option<AgentActivity> {
    read_activity_at(harness, session, cwd, homes, now_ms()).await
}

/// Testable form of [`read_activity`] with an explicit clock (`now` unix ms).
pub async fn read_activity_at(
    harness: &str,
    session: &str,
    cwd: &str,
    homes: &AgentHomes,
    now: i64,
) -> Option<AgentActivity> {
    if !is_session_id(session) || harness == "antigravity" {
        return None;
    }
    let home = if harness == "codex" {
        homes.codex.clone().unwrap_or_else(codex_home)
    } else {
        homes.claude.clone().unwrap_or_else(claude_home)
    };
    let key = format!("{harness}\0{home}\0{session}");
    let lock = key_lock(&key);
    let _guard = lock.lock().await;
    read_once(&key, harness, session, cwd, homes, now).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::iso_string;
    use serde_json::json;
    use std::fs::OpenOptions;
    use std::io::Write as _;

    const S1: &str = "11111111-2222-4333-8444-555555555555";
    const S2: &str = "22222222-3333-4444-8555-666666666666";
    const S3: &str = "33333333-4444-4555-8666-777777777777";
    const S4: &str = "44444444-5555-4666-8777-888888888888";

    // Date.UTC(2026, 9, 6, 10, 0, sec) -> 2026-10-06T10:00:00Z + sec
    fn ms(sec: i64) -> i64 {
        let base = Timestamp::from_str("2026-10-06T10:00:00Z")
            .unwrap()
            .as_millisecond();
        base + sec * 1000
    }

    fn at(sec: i64) -> String {
        iso_string(ms(sec) as f64).unwrap()
    }

    fn user(sec: i64, content: Value, extra: Value) -> String {
        let mut o = json!({
            "type": "user",
            "timestamp": at(sec),
            "message": { "role": "user", "content": content }
        });
        if let (Some(dst), Some(src)) = (o.as_object_mut(), extra.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        o.to_string()
    }

    fn assistant(sec: i64, id: &str, content: Value, usage: Option<Value>, model: &str) -> String {
        let mut msg = json!({
            "id": id,
            "role": "assistant",
            "model": model,
            "content": content
        });
        if let Some(u) = usage {
            msg["usage"] = u;
        }
        json!({
            "type": "assistant",
            "timestamp": at(sec),
            "message": msg
        })
        .to_string()
    }

    fn claude(lines: &[String]) -> AgentActivity {
        let mut t = new_tally("claude");
        for l in lines {
            feed_line(&mut t, l);
        }
        activity_of(&t, S1, 100, 200, 0)
    }

    fn ev(sec: i64, payload: Value) -> String {
        json!({ "timestamp": at(sec), "type": "event_msg", "payload": payload }).to_string()
    }

    fn item(sec: i64, payload: Value) -> String {
        json!({ "timestamp": at(sec), "type": "response_item", "payload": payload }).to_string()
    }

    fn codex(lines: &[String]) -> AgentActivity {
        let mut t = new_tally("codex");
        for l in lines {
            feed_line(&mut t, l);
        }
        activity_of(&t, S2, 0, 0, 0)
    }

    /* ---------- Claude Code (activity.test.ts) ---------- */

    #[test]
    fn counts_typed_prompts_not_tool_results_meta_lines_or_harness_blocks() {
        let a = claude(&[
            user(0, json!("fix the login bug"), json!({})),
            user(1, json!("<command-name>/clear</command-name>"), json!({})),
            user(
                2,
                json!(
                    "Caveat: the messages below were generated by the user while running local commands."
                ),
                json!({}),
            ),
            user(
                3,
                json!([{ "type": "text", "text": "[Request interrupted by user]" }]),
                json!({}),
            ),
            user(4, json!("a reminder"), json!({ "isMeta": true })),
            user(
                5,
                json!([
                    { "type": "text", "text": "and  the\nsignup one" },
                    { "type": "text", "text": "second part" }
                ]),
                json!({}),
            ),
            user(
                6,
                json!([{ "type": "tool_result", "tool_use_id": "x", "content": "ok" }]),
                json!({}),
            ),
        ]);
        assert_eq!(a.prompts, 2);
        assert_eq!(a.first_prompt.as_deref(), Some("fix the login bug"));
        assert_eq!(a.last_prompt.as_deref(), Some("and the signup one"));
        assert_eq!(
            a.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
            ["prompt", "prompt"]
        );
    }

    #[test]
    fn tools_by_use_files_a_tool_wrote_failures_named_by_their_tool() {
        let a = claude(&[
            assistant(
                0,
                "m1",
                json!([{ "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": "bun test", "description": "Run tests" } }]),
                None,
                "claude-opus-5-5",
            ),
            user(
                1,
                json!([{ "type": "tool_result", "tool_use_id": "t1", "is_error": true, "content": "Exit code 1\n3 failed" }]),
                json!({}),
            ),
            assistant(
                2,
                "m2",
                json!([{ "type": "tool_use", "id": "t2", "name": "Edit", "input": { "file_path": "/r/a.ts", "old_string": "x", "new_string": "y" } }]),
                None,
                "claude-opus-5-5",
            ),
            assistant(
                3,
                "m3",
                json!([{ "type": "tool_use", "id": "t3", "name": "Write", "input": { "file_path": "/r/b.ts", "content": "" } }]),
                None,
                "claude-opus-5-5",
            ),
            assistant(
                4,
                "m4",
                json!([{ "type": "tool_use", "id": "t4", "name": "Edit", "input": { "file_path": "/r/a.ts", "old_string": "y", "new_string": "z" } }]),
                None,
                "claude-opus-5-5",
            ),
            assistant(
                5,
                "m5",
                json!([{ "type": "tool_use", "id": "t5", "name": "Read", "input": { "file_path": "/r/c.ts" } }]),
                None,
                "claude-opus-5-5",
            ),
            assistant(
                6,
                "m6",
                json!([{ "type": "tool_use", "id": "t6", "name": "Bash", "input": { "command": "git status" } }]),
                None,
                "claude-opus-5-5",
            ),
        ]);
        assert_eq!(a.tool_calls, 6);
        assert_eq!(
            a.tools,
            vec![
                ToolCount {
                    name: "Bash".into(),
                    count: 2
                },
                ToolCount {
                    name: "Edit".into(),
                    count: 2
                },
                ToolCount {
                    name: "Read".into(),
                    count: 1
                },
                ToolCount {
                    name: "Write".into(),
                    count: 1
                },
            ]
        );
        assert_eq!(a.files, ["/r/a.ts", "/r/b.ts"]);
        assert_eq!(a.files_touched, 2);
        assert_eq!(a.tool_errors, 1);
        assert_eq!(
            a.events[1],
            ActivityEvent {
                at: Some(ms(1)),
                kind: "error".into(),
                tool: Some("Bash".into()),
                text: "Exit code 1 3 failed".into(),
            }
        );
        assert_eq!(a.events[0].text, "bun test");
    }

    #[test]
    fn a_messages_usage_counts_once_the_latest_of_its_blocks() {
        let a = claude(&[
            assistant(
                0,
                "m1",
                json!([{ "type": "thinking", "thinking": "…" }]),
                Some(
                    json!({ "input_tokens": 5, "output_tokens": 10, "cache_read_input_tokens": 100, "cache_creation_input_tokens": 20 }),
                ),
                "claude-opus-5-5",
            ),
            assistant(
                1,
                "m1",
                json!([{ "type": "text", "text": "Looking." }]),
                Some(
                    json!({ "input_tokens": 5, "output_tokens": 30, "cache_read_input_tokens": 100, "cache_creation_input_tokens": 20 }),
                ),
                "claude-opus-5-5",
            ),
            assistant(
                2,
                "m2",
                json!([{ "type": "text", "text": "Done." }]),
                Some(
                    json!({ "input_tokens": 1, "output_tokens": 7, "cache_read_input_tokens": 400, "cache_creation_input_tokens": 0 }),
                ),
                "claude-opus-5-5",
            ),
            assistant(
                3,
                "m3",
                json!([{ "type": "text", "text": "x" }]),
                None,
                "<synthetic>",
            ),
        ]);
        assert_eq!(
            a.tokens,
            Tokens {
                input: 6,
                output: 37,
                cache_read: 500,
                cache_write: 20,
            }
        );
        assert_eq!(a.models, ["claude-opus-5-5"]);
        assert_eq!(a.last_reply.as_deref(), Some("x"));
    }

    #[test]
    fn its_title_last_prompt_and_cost_records_the_latest_of_each_standing() {
        let a = claude(&[
            json!({ "type": "summary", "summary": "an old summary" }).to_string(),
            json!({ "type": "agent-name", "agentName": "Login fixes" }).to_string(),
            json!({ "type": "ai-title", "aiTitle": "Login bug" }).to_string(),
            json!({ "type": "ai-title", "aiTitle": "Login and signup bugs" }).to_string(),
            json!({ "type": "last-prompt", "lastPrompt": "ship it" }).to_string(),
            json!({ "type": "cost-state", "totalCostUSD": 1.25, "totalLinesAdded": 40, "totalLinesRemoved": 3 }).to_string(),
        ]);
        assert_eq!(a.title.as_deref(), Some("Login and signup bugs"));
        assert_eq!(a.last_prompt.as_deref(), Some("ship it"));
        assert_eq!(a.prompts, 0);
        assert_eq!(a.cost_usd, Some(1.25));
        assert_eq!(a.lines_added, Some(40));
        assert_eq!(a.lines_removed, Some(3));
        assert_eq!(
            claude(&[json!({ "type": "summary", "summary": "only a summary" }).to_string()])
                .title
                .as_deref(),
            Some("only a summary")
        );
    }

    #[test]
    fn busy_time_adds_the_gaps_under_active_gap_and_a_pause_adds_nothing() {
        let mut t = new_tally("claude");
        feed_line(&mut t, &user(0, json!("go"), json!({})));
        feed_line(
            &mut t,
            &assistant(
                30,
                "m1",
                json!([{ "type": "text", "text": "on it" }]),
                None,
                "claude-opus-5-5",
            ),
        );
        feed_line(
            &mut t,
            &assistant(
                90,
                "m2",
                json!([{ "type": "text", "text": "done" }]),
                None,
                "claude-opus-5-5",
            ),
        );
        // an hour later
        feed_line(&mut t, &user(3690, json!("next"), json!({})));
        feed_line(
            &mut t,
            &assistant(
                3700,
                "m3",
                json!([{ "type": "text", "text": "ok" }]),
                None,
                "claude-opus-5-5",
            ),
        );
        let a = activity_of(&t, S1, 0, 0, 0);
        assert_eq!(a.active_ms, 100_000);
        assert_eq!(a.first_at, Some(ms(0)));
        assert_eq!(a.last_at, Some(ms(3700)));
        const { assert!(ACTIVE_GAP < 3_600_000) };
    }

    #[test]
    fn a_sidechain_a_cut_line_and_a_stray_are_passed_over() {
        let a = claude(&[
            user(0, json!("subagent work"), json!({ "isSidechain": true })),
            r#"{"type":"user","message":{"content":"cut"#.to_string(),
            "not json".to_string(),
            "[]".to_string(),
            String::new(),
        ]);
        assert_eq!(a.prompts, 0);
        assert_eq!(a.first_at, None);
    }

    #[test]
    fn keeps_the_newest_events_only() {
        let lines: Vec<String> = (0..ACTIVITY_EVENTS * 3)
            .map(|i| {
                assistant(
                    i as i64,
                    &format!("m{i}"),
                    json!([{ "type": "tool_use", "id": format!("t{i}"), "name": "Bash", "input": { "command": format!("echo {i}") } }]),
                    None,
                    "claude-opus-5-5",
                )
            })
            .collect();
        let a = claude(&lines);
        assert_eq!(a.events.len(), ACTIVITY_EVENTS);
        assert_eq!(
            a.events.last().map(|e| e.text.as_str()),
            Some(format!("echo {}", ACTIVITY_EVENTS * 3 - 1).as_str())
        );
        assert_eq!(a.tool_calls, ACTIVITY_EVENTS * 3);
    }

    /* ---------- background work and the call in progress ---------- */

    fn notice(id: &str, status: &str) -> String {
        format!(
            "<task-notification>\n<task-id>{id}</task-id>\n<status>{status}</status>\n<summary>done</summary>\n</task-notification>"
        )
    }

    fn tool_result(sec: i64, id: &str, tool_use_result: Value, text: &str) -> String {
        user(
            sec,
            json!([{ "type": "tool_result", "tool_use_id": id, "content": text }]),
            json!({ "toolUseResult": tool_use_result }),
        )
    }

    #[test]
    fn a_shell_a_monitor_and_an_agent_stay_open_until_a_notice_ends_them() {
        let a = claude(&[
            assistant(
                0,
                "m1",
                json!([{ "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": "bun test", "run_in_background": true } }]),
                None,
                "claude-opus-5-5",
            ),
            tool_result(1, "t1", json!({ "stdout": "", "backgroundTaskId": "bash1" }), "ok"),
            assistant(
                2,
                "m2",
                json!([{ "type": "tool_use", "id": "t2", "name": "Monitor", "input": { "command": "tail -f log" } }]),
                None,
                "claude-opus-5-5",
            ),
            tool_result(3, "t2", json!({ "taskId": "mon1", "timeoutMs": 600_000 }), "ok"),
            assistant(
                4,
                "m3",
                json!([{ "type": "tool_use", "id": "t3", "name": "Agent", "input": { "description": "look", "prompt": "x" } }]),
                None,
                "claude-opus-5-5",
            ),
            tool_result(5, "t3", json!({ "agentId": "ag1", "isAsync": true }), "ok"),
            assistant(
                6,
                "m4",
                json!([{ "type": "tool_use", "id": "t4", "name": "Agent", "input": { "description": "look", "prompt": "x" } }]),
                None,
                "claude-opus-5-5",
            ),
            tool_result(7, "t4", json!({ "agentId": "ag2", "isAsync": false }), "ok"),
            json!({ "type": "queue-operation", "operation": "enqueue", "timestamp": at(8), "content": notice("bash1", "completed") }).to_string(),
        ]);
        assert_eq!(
            a.background,
            vec![
                BackgroundTask {
                    id: "mon1".into(),
                    kind: "monitor".into(),
                    at: Some(ms(3)),
                    until: Some(ms(3) + 600_000),
                },
                BackgroundTask {
                    id: "ag1".into(),
                    kind: "agent".into(),
                    at: Some(ms(5)),
                    until: None,
                },
            ]
        );
        assert_eq!(a.tool, None);
    }

    #[test]
    fn a_notice_written_before_its_start_still_ends_it_a_running_note_ends_nothing() {
        let a = claude(&[
            json!({
                "type": "attachment",
                "timestamp": at(1),
                "attachment": { "type": "queued_command", "prompt": notice("bash2", "killed") }
            })
            .to_string(),
            tool_result(2, "t1", json!({ "backgroundTaskId": "bash2" }), "ok"),
            tool_result(3, "t2", json!({ "backgroundTaskId": "bash3" }), "ok"),
            user(4, json!(notice("bash3", "running")), json!({})),
        ]);
        assert_eq!(
            a.background
                .iter()
                .map(|b| b.id.as_str())
                .collect::<Vec<_>>(),
            ["bash3"]
        );
    }

    #[test]
    fn an_older_result_names_its_shell_only_in_its_words_a_persistent_monitor_never_times_out() {
        let a = claude(&[
            user(
                1,
                json!([{ "type": "tool_result", "tool_use_id": "t1", "content": "Command running in background with ID: bash9. Output is being written to: /tmp/x" }]),
                json!({}),
            ),
            tool_result(
                2,
                "t2",
                json!({ "taskId": "mon2", "persistent": true }),
                "ok",
            ),
        ]);
        assert_eq!(
            a.background,
            vec![
                BackgroundTask {
                    id: "bash9".into(),
                    kind: "shell".into(),
                    at: Some(ms(1)),
                    until: None,
                },
                BackgroundTask {
                    id: "mon2".into(),
                    kind: "monitor".into(),
                    at: Some(ms(2)),
                    until: None,
                },
            ]
        );
    }

    #[test]
    fn a_task_stopped_by_hand_ends_with_its_stop_call_which_sends_no_notice() {
        let a = claude(&[
            tool_result(1, "t1", json!({ "backgroundTaskId": "bash4" }), "ok"),
            tool_result(2, "t2", json!({ "backgroundTaskId": "bash5" }), "ok"),
            tool_result(3, "t3", json!({ "backgroundTaskId": "bash6" }), "ok"),
            assistant(
                4,
                "m1",
                json!([{ "type": "tool_use", "id": "t4", "name": "TaskStop", "input": { "task_id": "bash4" } }]),
                None,
                "claude-opus-5-5",
            ),
            user(
                5,
                json!([{ "type": "tool_result", "tool_use_id": "t4", "content": r#"{"message":"Successfully stopped task: bash4"}"# }]),
                json!({}),
            ),
            assistant(
                6,
                "m2",
                json!([{ "type": "tool_use", "id": "t5", "name": "KillShell", "input": { "shell_id": "bash5" } }]),
                None,
                "claude-opus-5-5",
            ),
        ]);
        assert_eq!(
            a.background
                .iter()
                .map(|b| b.id.as_str())
                .collect::<Vec<_>>(),
            ["bash6"]
        );
    }

    #[test]
    fn the_words_quoted_inside_some_output_start_nothing() {
        let a = claude(&[
            assistant(
                0,
                "m1",
                json!([{ "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": "grep task-id old.jsonl" } }]),
                None,
                "claude-opus-5-5",
            ),
            user(
                1,
                json!([{ "type": "tool_result", "tool_use_id": "t1", "content": "old.jsonl: Command running in background with ID: bx1" }]),
                json!({}),
            ),
            assistant(
                2,
                "m2",
                json!([{ "type": "tool_use", "id": "t2", "name": "Read", "input": { "file_path": "/r/log.txt" } }]),
                None,
                "claude-opus-5-5",
            ),
            user(
                3,
                json!([{ "type": "tool_result", "tool_use_id": "t2", "content": "Command running in background with ID: bx2" }]),
                json!({}),
            ),
        ]);
        assert!(a.background.is_empty());
    }

    #[test]
    fn the_tool_call_still_open_the_oldest_of_several() {
        let a = claude(&[
            assistant(
                0,
                "m1",
                json!([{ "type": "tool_use", "id": "t1", "name": "Read", "input": { "file_path": "/r/a.ts" } }]),
                None,
                "claude-opus-5-5",
            ),
            user(
                1,
                json!([{ "type": "tool_result", "tool_use_id": "t1", "content": "x" }]),
                json!({}),
            ),
            assistant(
                2,
                "m2",
                json!([{ "type": "tool_use", "id": "t2", "name": "Bash", "input": { "command": "bun test" } }]),
                None,
                "claude-opus-5-5",
            ),
            assistant(
                2,
                "m2",
                json!([{ "type": "tool_use", "id": "t3", "name": "Grep", "input": { "pattern": "x" } }]),
                None,
                "claude-opus-5-5",
            ),
            user(
                3,
                json!([{ "type": "tool_result", "tool_use_id": "t3", "content": "x" }]),
                json!({}),
            ),
        ]);
        assert_eq!(
            a.tool,
            Some(OpenTool {
                name: "Bash".into(),
                at: Some(ms(2)),
            })
        );
    }

    #[test]
    fn a_later_claude_assistant_message_drops_calls_left_open_by_an_earlier_one() {
        let a = claude(&[
            assistant(
                0,
                "m1",
                json!([{ "type": "tool_use", "id": "t1", "name": "Read", "input": { "file_path": "/r/big.pdf" } }]),
                None,
                "claude-opus-5-5",
            ),
            assistant(
                5,
                "m2",
                json!([{ "type": "text", "text": "looks good" }]),
                None,
                "claude-opus-5-5",
            ),
        ]);
        assert_eq!(a.tool, None);
        let b = claude(&[
            assistant(
                0,
                "m1",
                json!([{ "type": "tool_use", "id": "t1", "name": "Read", "input": { "file_path": "/r/big.pdf" } }]),
                None,
                "claude-opus-5-5",
            ),
            assistant(
                5,
                "m2",
                json!([{ "type": "tool_use", "id": "t2", "name": "Bash", "input": { "command": "bun test" } }]),
                None,
                "claude-opus-5-5",
            ),
        ]);
        assert_eq!(
            b.tool,
            Some(OpenTool {
                name: "Bash".into(),
                at: Some(ms(5)),
            })
        );
    }

    #[test]
    fn a_codex_calls_output_closes_it() {
        let a = codex(&[
            item(
                1,
                json!({ "type": "function_call", "name": "shell", "arguments": "{}", "call_id": "c1" }),
            ),
            item(
                2,
                json!({ "type": "custom_tool_call", "name": "exec", "input": "x", "call_id": "c2" }),
            ),
            item(
                3,
                json!({ "type": "function_call_output", "call_id": "c1", "output": "ok" }),
            ),
        ]);
        assert_eq!(
            a.tool,
            Some(OpenTool {
                name: "exec".into(),
                at: Some(ms(2)),
            })
        );
    }

    /* ---------- Codex (activity.test.ts) ---------- */

    #[test]
    fn a_prompt_said_as_an_event_and_as_a_completed_item_counts_once() {
        let a = codex(&[
            json!({ "timestamp": at(0), "type": "session_meta", "payload": { "id": S2, "cwd": "/r" } }).to_string(),
            json!({ "timestamp": at(0), "type": "turn_context", "payload": { "model": "gpt-6" } }).to_string(),
            ev(1, json!({ "type": "task_started" })),
            ev(1, json!({ "type": "user_message", "message": "add a test" })),
            ev(
                1,
                json!({ "type": "item_completed", "item": { "type": "UserMessage", "content": [{ "type": "text", "text": "add a test" }] } }),
            ),
            item(
                1,
                json!({ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "add a test" }] }),
            ),
            ev(9, json!({ "type": "agent_message", "message": "Added it." })),
            ev(
                9,
                json!({ "type": "item_completed", "item": { "type": "AgentMessage", "content": [{ "type": "Text", "text": "Added it." }] } }),
            ),
            ev(
                9,
                json!({ "type": "task_complete", "last_agent_message": "Added it." }),
            ),
            ev(60, json!({ "type": "user_message", "message": "add a test" })),
        ]);
        assert_eq!(a.prompts, 2);
        assert_eq!(a.last_reply.as_deref(), Some("Added it."));
        assert_eq!(a.models, ["gpt-6"]);
        assert_eq!(
            a.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
            ["prompt", "reply", "prompt"]
        );
    }

    #[test]
    fn tool_calls_of_every_shape_and_the_files_a_patch_names() {
        let a = codex(&[
            item(
                1,
                json!({ "type": "function_call", "name": "shell", "arguments": json!({ "command": ["bash", "-lc", "ls -la"] }).to_string(), "call_id": "c1" }),
            ),
            item(
                2,
                json!({ "type": "custom_tool_call", "name": "exec", "input": r#"text(await tools.exec_command({cmd:"rg \"todo\" src"}));"#, "call_id": "c2" }),
            ),
            item(
                3,
                json!({ "type": "custom_tool_call", "name": "apply_patch", "input": "*** Begin Patch\n*** Update File: src/a.ts\n@@\n-x\n+y\n*** Add File: src/b.ts\n+z\n*** End Patch" }),
            ),
            item(
                4,
                json!({ "type": "local_shell_call", "action": { "command": ["git", "status"] } }),
            ),
            item(
                5,
                json!({ "type": "web_search_call", "action": { "query": "bun test docs" } }),
            ),
            item(
                6,
                json!({ "type": "function_call", "name": "apply_patch", "arguments": json!({ "input": "*** Begin Patch\n*** Delete File: old.ts\n*** End Patch" }).to_string() }),
            ),
            item(
                7,
                json!({ "type": "custom_tool_call", "name": "exec", "input": r#"text(await tools.write_stdin({session_id:5,chars:""}));"# }),
            ),
        ]);
        assert_eq!(a.tool_calls, 7);
        assert_eq!(
            a.events.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(),
            [
                "ls -la",
                r#"rg "todo" src"#,
                "src/a.ts, src/b.ts",
                "git status",
                "bun test docs",
                "old.ts",
                "write_stdin",
            ]
        );
        assert_eq!(a.files, ["old.ts", "src/b.ts", "src/a.ts"]);
    }

    #[test]
    fn a_terminal_still_running_after_its_exec_and_a_subagent_are_background_work() {
        let exec = |sec: i64, id: &str| {
            item(
                sec,
                json!({ "type": "custom_tool_call", "name": "exec", "input": r#"text(await tools.exec_command({cmd:"bun run dev"}));"#, "call_id": id }),
            )
        };
        let out = |sec: i64, id: &str, result: Value| {
            item(
                sec,
                json!({
                    "type": "custom_tool_call_output",
                    "call_id": id,
                    "output": [
                        { "type": "input_text", "text": "Script completed\nWall time 10.3 seconds\nOutput:\n" },
                        { "type": "input_text", "text": result.to_string() }
                    ]
                }),
            )
        };
        let sub = |sec: i64, kind: &str| {
            ev(
                sec,
                json!({ "type": "item_completed", "item": { "type": "SubAgentActivity", "id": format!("call_{sec}"), "kind": kind, "agent_thread_id": "thread-a1", "agent_path": "/root/fix" } }),
            )
        };
        let done = |sec: i64, pid: &str| {
            ev(
                sec,
                json!({ "type": "item_completed", "item": { "type": "CommandExecution", "id": format!("exec-{sec}"), "process_id": pid, "status": "completed", "exit_code": 0 } }),
            )
        };

        let a = codex(&[
            exec(1, "c1"),
            out(
                2,
                "c1",
                json!({ "chunk_id": "5e09ad", "wall_time_seconds": 10.003, "session_id": 7010, "original_token_count": 39, "output": "listening on :5173" }),
            ),
            exec(3, "c2"),
            out(
                4,
                "c2",
                json!({ "chunk_id": "a9149f", "wall_time_seconds": 0.07, "exit_code": 0, "session_id": 7011, "output": "ok" }),
            ),
            item(
                5,
                json!({ "type": "function_call", "name": "spawn_agent", "arguments": json!({ "task_name": "fix" }).to_string(), "call_id": "c3" }),
            ),
            sub(5, "started"),
            item(
                5,
                json!({ "type": "function_call_output", "call_id": "c3", "output": json!({ "task_name": "/root/fix" }).to_string() }),
            ),
            sub(6, "interacted"),
            item(
                7,
                json!({ "type": "function_call", "name": "exec_command", "arguments": json!({ "cmd": "tail -f log" }).to_string(), "call_id": "c4" }),
            ),
            item(
                8,
                json!({ "type": "function_call_output", "call_id": "c4", "output": "Chunk ID: 1\nWall time: 10.0 seconds\nProcess running with session ID 9001\nOutput:\n" }),
            ),
            item(
                9,
                json!({ "type": "function_call", "name": "mcp__files__read", "arguments": "{}", "call_id": "c5" }),
            ),
            item(
                10,
                json!({ "type": "function_call_output", "call_id": "c5", "output": r#"{"wall_time_seconds":1.0,"session_id":4242,"output":""}"# }),
            ),
        ]);
        assert_eq!(
            a.background,
            vec![
                BackgroundTask {
                    id: "exec:7010".into(),
                    kind: "shell".into(),
                    at: Some(ms(2)),
                    until: None,
                },
                BackgroundTask {
                    id: "thread-a1".into(),
                    kind: "agent".into(),
                    at: Some(ms(5)),
                    until: None,
                },
                BackgroundTask {
                    id: "exec:9001".into(),
                    kind: "shell".into(),
                    at: Some(ms(8)),
                    until: None,
                },
            ]
        );
        let ended = codex(&[
            exec(1, "c1"),
            out(
                2,
                "c1",
                json!({ "wall_time_seconds": 10, "session_id": 7010, "output": "" }),
            ),
            sub(3, "started"),
            done(20, "7010"),
            sub(21, "completed"),
        ]);
        assert!(ended.background.is_empty());
    }

    #[test]
    fn an_aborted_turn_closes_the_calls_it_left_open_a_call_after_it_stays_open() {
        let aborted = vec![
            item(
                1,
                json!({ "type": "function_call", "name": "spawn_agent", "namespace": "collaboration", "arguments": "{}", "call_id": "c1" }),
            ),
            ev(
                2,
                json!({ "type": "turn_aborted", "reason": "interrupted" }),
            ),
        ];
        assert_eq!(codex(&aborted).tool, None);
        let mut after_lines = aborted;
        after_lines.push(item(
            3,
            json!({ "type": "custom_tool_call", "name": "exec", "input": "x", "call_id": "c2" }),
        ));
        assert_eq!(
            codex(&after_lines).tool,
            Some(OpenTool {
                name: "exec".into(),
                at: Some(ms(3)),
            })
        );
    }

    #[test]
    fn its_running_token_total_stands_cached_input_apart() {
        let a = codex(&[
            ev(
                1,
                json!({ "type": "token_count", "info": { "total_token_usage": { "input_tokens": 100, "cached_input_tokens": 60, "output_tokens": 5 } } }),
            ),
            ev(
                2,
                json!({ "type": "token_count", "info": { "total_token_usage": { "input_tokens": 300, "cached_input_tokens": 200, "output_tokens": 20 } } }),
            ),
            ev(3, json!({ "type": "token_count", "info": null })),
        ]);
        assert_eq!(
            a.tokens,
            Tokens {
                input: 100,
                output: 20,
                cache_read: 200,
                cache_write: 0,
            }
        );
    }

    /* ---------- toolText and patchFiles (activity.test.ts) ---------- */

    #[test]
    fn tool_text_picks_the_line_a_person_reads() {
        assert_eq!(
            tool_text("Grep", &json!({ "pattern": "TODO", "path": "src" })),
            "TODO"
        );
        assert_eq!(tool_text("LS", &json!({ "path": "src" })), "src");
        assert_eq!(
            tool_text(
                "WebFetch",
                &json!({ "url": "https://x.dev", "prompt": "read" })
            ),
            "https://x.dev"
        );
        assert_eq!(
            tool_text(
                "Task",
                &json!({ "description": "Explore auth", "prompt": "…" })
            ),
            "Explore auth"
        );
        assert_eq!(tool_text("Odd", &json!({ "n": 1 })), "Odd");
        assert_eq!(tool_text("Odd", &Value::Null), "Odd");
        assert_eq!(
            js_len(&tool_text("Bash", &json!({ "command": "a".repeat(400) }))),
            160
        );
    }

    #[test]
    fn patch_files_each_once() {
        assert_eq!(
            patch_files("*** Update File: a\n*** Update File: a\n*** Add File: b c\n"),
            ["a", "b c"]
        );
        assert!(patch_files("no patch here").is_empty());
    }

    /* ---------- finding and reading a transcript (activity.test.ts) ---------- */

    #[tokio::test]
    async fn claudes_under_cwd_folder_else_any_codexs_by_id_tail() {
        let scratch = tempfile::tempdir().unwrap();
        let claude_home = scratch.path().join("claude");
        let codex_home = scratch.path().join("codex");
        let homes = AgentHomes {
            claude: Some(claude_home.to_string_lossy().into_owned()),
            codex: Some(codex_home.to_string_lossy().into_owned()),
        };

        let mine = claude_home
            .join("projects")
            .join(project_folder("/dev/app"));
        let other = claude_home.join("projects").join("-a-shortened-name-1a2b");
        std::fs::create_dir_all(&mine).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(mine.join(format!("{S1}.jsonl")), "").unwrap();
        std::fs::write(other.join(format!("{S2}.jsonl")), "").unwrap();

        assert_eq!(
            find_transcript("claude", S1, "/dev/app", &homes, ms(0)).await,
            Some(
                mine.join(format!("{S1}.jsonl"))
                    .to_string_lossy()
                    .into_owned()
            )
        );
        assert_eq!(
            find_transcript("claude", S2, "/dev/app", &homes, ms(0)).await,
            Some(
                other
                    .join(format!("{S2}.jsonl"))
                    .to_string_lossy()
                    .into_owned()
            )
        );
        assert_eq!(
            find_transcript("claude", S3, "/dev/app", &homes, ms(0)).await,
            None
        );
        // a path is never a session
        assert_eq!(
            find_transcript("claude", "../../etc/passwd", "/dev/app", &homes, ms(0)).await,
            None
        );

        // local noon on 2026-10-06
        let now = Date::constant(2026, 10, 6)
            .at(12, 0, 0, 0)
            .to_zoned_datetime(TimeZone::system())
            .unwrap()
            .timestamp()
            .as_millisecond();
        let day = codex_home.join("sessions/2026/10/05");
        std::fs::create_dir_all(&day).unwrap();
        let rollout = day.join(format!("rollout-2026-10-05T09-00-00-{S3}.jsonl"));
        std::fs::write(&rollout, "").unwrap();
        assert_eq!(
            find_transcript("codex", S3, "", &homes, now).await,
            Some(rollout.to_string_lossy().into_owned())
        );
        assert_eq!(find_transcript("codex", S1, "", &homes, now).await, None);
    }

    #[tokio::test]
    async fn antigravity_has_no_disk_activity_even_when_a_claude_file_is_present() {
        let scratch = tempfile::tempdir().unwrap();
        let claude_home = scratch.path().join("claude");
        let homes = AgentHomes {
            claude: Some(claude_home.to_string_lossy().into_owned()),
            codex: None,
        };
        let dir = claude_home
            .join("projects")
            .join(project_folder("/dev/agy"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(format!("{S3}.jsonl")),
            format!("{}\n", user(0, json!("do not read this"), json!({}))),
        )
        .unwrap();
        assert_eq!(
            find_transcript("antigravity", S3, "/dev/agy", &homes, ms(0)).await,
            None
        );
        assert_eq!(
            read_activity("antigravity", S3, "/dev/agy", &homes).await,
            None
        );
        let mut tally = new_tally("antigravity");
        feed_line(
            &mut tally,
            &user(1, json!("do not parse this either"), json!({})),
        );
        assert_eq!(activity_of(&tally, S3, 0, 0, 0).prompts, 0);
    }

    #[tokio::test]
    async fn reads_on_from_where_it_stopped_cut_last_line_and_rewritten_file_anew() {
        let scratch = tempfile::tempdir().unwrap();
        let claude_home = scratch.path().join("claude");
        let homes = AgentHomes {
            claude: Some(claude_home.to_string_lossy().into_owned()),
            codex: None,
        };
        let dir = claude_home
            .join("projects")
            .join(project_folder("/dev/inc"));
        let file = dir.join(format!("{S4}.jsonl"));
        std::fs::create_dir_all(dir.join(S4).join("subagents")).unwrap();
        std::fs::write(dir.join(S4).join("subagents/agent-a1.jsonl"), "").unwrap();
        std::fs::write(&file, format!("{}\n", user(0, json!("one"), json!({})))).unwrap();
        assert_eq!(
            read_activity("claude", S4, "/dev/inc", &homes)
                .await
                .unwrap()
                .prompts,
            1
        );

        let cut = user(5, json!("two"), json!({}));
        OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(&cut.as_bytes()[..20])
            .unwrap();
        assert_eq!(
            read_activity("claude", S4, "/dev/inc", &homes)
                .await
                .unwrap()
                .prompts,
            1
        );

        OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(
                format!("{}\n{}\n", &cut[20..], user(9, json!("three"), json!({}))).as_bytes(),
            )
            .unwrap();
        let a = read_activity("claude", S4, "/dev/inc", &homes)
            .await
            .unwrap();
        assert_eq!(a.prompts, 3);
        assert_eq!(a.last_prompt.as_deref(), Some("three"));
        assert_eq!(a.subagents, 1);

        // two readings at once feed the tally once
        OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(format!("{}\n", user(12, json!("four"), json!({}))).as_bytes())
            .unwrap();
        let (x, y) = tokio::join!(
            read_activity("claude", S4, "/dev/inc", &homes),
            read_activity("claude", S4, "/dev/inc", &homes)
        );
        assert_eq!((x.unwrap().prompts, y.unwrap().prompts), (4, 4));

        // rewritten shorter file restarts tally
        std::fs::write(&file, format!("{}\n", user(20, json!("fresh"), json!({})))).unwrap();
        let b = read_activity("claude", S4, "/dev/inc", &homes)
            .await
            .unwrap();
        assert_eq!((b.prompts, b.first_prompt.as_deref()), (1, Some("fresh")));

        std::fs::remove_file(&file).unwrap();
        assert!(
            read_activity("claude", S4, "/dev/inc", &homes)
                .await
                .is_none()
        );
        assert!(
            read_activity("claude", "nope", "/dev/inc", &homes)
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn skipping_an_oversized_tool_result_line_clears_the_open_call() {
        let s5 = "55555555-6666-4777-8888-999999999999";
        let scratch = tempfile::tempdir().unwrap();
        let claude_home = scratch.path().join("claude");
        let homes = AgentHomes {
            claude: Some(claude_home.to_string_lossy().into_owned()),
            codex: None,
        };
        let dir = claude_home
            .join("projects")
            .join(project_folder("/dev/big"));
        let file = dir.join(format!("{s5}.jsonl"));
        std::fs::create_dir_all(&dir).unwrap();
        let huge = user(
            1,
            json!([{ "type": "tool_result", "tool_use_id": "t1", "content": "x".repeat((4 << 20) + 1024) }]),
            json!({}),
        );
        let first = assistant(
            0,
            "m1",
            json!([{ "type": "tool_use", "id": "t1", "name": "Read", "input": { "file_path": "/r/big.pdf" } }]),
            None,
            "claude-opus-5-5",
        );
        std::fs::write(&file, format!("{first}\n{huge}\n")).unwrap();
        let a = read_activity("claude", s5, "/dev/big", &homes)
            .await
            .unwrap();
        assert_eq!(a.tool, None);
    }
}
