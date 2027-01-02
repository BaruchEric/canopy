//! The ranger, canopy's always-on agent (`src/core/ranger.ts`), the part
//! canopy-server's `GET /api/ranger` reads: its settings as the config
//! stores them (`normalizeRanger`), its handle (`rangerHandle`), a wake read
//! back off disk (`parseWake`), and from `src/server/ranger.ts` its session
//! id on a backend (`rangerTermId`) and the record it keeps across restarts
//! (`parseRecord`). Starting it, its argv and brief, a fresh conversation
//! and the wake scheduling/delivery rules used by the server. Starting the
//! live tmux session remains in the server half.

use crate::cron::{CRON_MAX, is_cron, next_fire, parse_cron, parse_when};
pub use crate::cron::{is_clock, last_clock};
use crate::harness::{agent_args, split_args, with_provider_file};
use crate::js::{num as js_num, round as js_round};
use crate::pathx::{js_len, js_trim};
use crate::route::is_profile_name;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// `RANGER_HANDLE`: its tailchan handle unless the settings name one.
pub const RANGER_HANDLE: &str = "ranger";
/// the session's display name (`--name`).
pub const RANGER_NAME: &str = "ranger";
/// `TELEGRAM_PLUGIN`: the plugin it owns the Telegram bot through.
pub const TELEGRAM_PLUGIN: &str = "telegram@claude-plugins-official";
/// how long nothing must have happened on the pane before a fresh start.
pub const RANGER_QUIET: f64 = 10.0 * 60_000.0;
/// how long to wait after posting a wake DM (and how long the pane must be
/// quiet) before nudging an idle ranger whose tailchan Stop waiter expired.
pub const WAKE_NUDGE_GRACE: f64 = 10_000.0;
/// how long to wait before nudging again if the wake DM is still unread.
pub const WAKE_NUDGE_RETRY: f64 = 60_000.0;
/// how many wake nudges canopy will submit for one wake DM.
pub const WAKE_NUDGE_MAX: u32 = 3;
/// tailchan's row cap on GET /v1/inbox.
const INBOX_PEEK_LIMIT: usize = 500;
/// `WAKE_PROMPT_MAX`: the longest prompt a wake carries, in UTF-16 units.
pub const WAKE_PROMPT_MAX: usize = 2000;
/// how many wakes the ranger can hold at once.
pub const WAKES_MAX: usize = 100;
/// the biggest transcript size a fresh start can wait for, in MB
const MAX_MB: f64 = 1000.0;

/// The launch inputs used by `rangerArgv`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangerLaunch {
    pub settings: Value,
    pub session: String,
    pub first: bool,
    pub brief_file: String,
    pub telegram: bool,
    pub hello: Option<String>,
    pub add_dir: Option<String>,
}

/// The values that `rangerBrief` substitutes into the bundled brief.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangerBriefVars {
    pub backend: String,
    pub handle: String,
    pub root: String,
    pub home: String,
    pub previous: Option<String>,
    pub telegram: bool,
    pub harness_share: Option<String>,
}

/// `RANGER_FRESH`
fn fresh_default() -> Value {
    json!({ "daily": "04:00", "maxMb": 25 })
}

/// `RANGER_DEFAULTS`
pub fn ranger_defaults() -> Value {
    json!({ "on": false, "profile": null, "handle": null, "telegram": false, "fresh": fresh_default(), "home": "own" })
}

/// `HANDLE_RE` in core/tailchan.ts: `/^[a-z0-9][a-z0-9._-]{0,39}$/`.
pub fn is_handle(v: &str) -> bool {
    let b = v.as_bytes();
    (1..=40).contains(&b.len())
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-')
        })
}

fn normalize_fresh(v: Option<&Value>) -> Value {
    let Some(f) = v.and_then(Value::as_object) else {
        return fresh_default();
    };
    let daily = match f.get("daily") {
        Some(Value::Null) => Value::Null,
        Some(Value::String(s)) if is_clock(s) => json!(s),
        _ => json!("04:00"),
    };
    let max_mb = match f.get("maxMb") {
        Some(Value::Null) => Value::Null,
        Some(n) => match n.as_f64() {
            // Math.round: halves go up
            Some(mb) if mb.is_finite() && (1.0..=MAX_MB).contains(&mb) => {
                js_num((mb + 0.5).floor())
            }
            _ => json!(25),
        },
        None => json!(25),
    };
    json!({ "daily": daily, "maxMb": max_mb })
}

/// `normalizeRanger()`: the stored settings field by field; anything that
/// does not read falls back to its default.
pub fn normalize_ranger(v: Option<&Value>) -> Value {
    let Some(r) = v.and_then(Value::as_object) else {
        return ranger_defaults();
    };
    let profile = r
        .get("profile")
        .and_then(Value::as_str)
        .filter(|p| is_profile_name(p));
    let handle = r
        .get("handle")
        .and_then(Value::as_str)
        .filter(|h| is_handle(h));
    json!({
        "on": r.get("on") == Some(&Value::Bool(true)),
        "profile": profile,
        "handle": handle,
        "telegram": r.get("telegram") == Some(&Value::Bool(true)),
        "fresh": normalize_fresh(r.get("fresh")),
        "home": if r.get("home").and_then(Value::as_str) == Some("root") { "root" } else { "own" },
    })
}

fn is_home(v: &Value) -> bool {
    matches!(v.as_str(), Some("own" | "root"))
}

/// `patchRanger()`: apply only fields a request names, or return the same
/// refusal words as the TypeScript route.
pub fn patch_ranger(base: &Value, body: &Value) -> Result<Value, String> {
    let Some(b) = body.as_object() else {
        return Err("send the settings as an object".into());
    };
    let Some(base_object) = base.as_object() else {
        return Err("send the settings as an object".into());
    };
    let mut out = base_object.clone();
    let mut fresh = base_object
        .get("fresh")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    if let Some(on) = b.get("on") {
        if !on.is_boolean() {
            return Err("on is true or false".into());
        }
        out.insert("on".into(), on.clone());
    }
    if let Some(profile) = b.get("profile") {
        if !profile.is_null() && !profile.as_str().is_some_and(is_profile_name) {
            return Err("profile is a profile's name, or null for the default".into());
        }
        out.insert("profile".into(), profile.clone());
    }
    if let Some(handle) = b.get("handle") {
        if !handle.is_null() && !handle.as_str().is_some_and(is_handle) {
            return Err(
                "a handle is lower-case letters, digits, dots, dashes and underscores, at most 40"
                    .into(),
            );
        }
        let handle = if handle.as_str() == Some(RANGER_HANDLE) {
            Value::Null
        } else {
            handle.clone()
        };
        out.insert("handle".into(), handle);
    }
    if let Some(telegram) = b.get("telegram") {
        if !telegram.is_boolean() {
            return Err("telegram is true or false".into());
        }
        out.insert("telegram".into(), telegram.clone());
    }
    if let Some(home) = b.get("home") {
        if !is_home(home) {
            return Err("home is own (a folder of its own) or root (the scan root)".into());
        }
        out.insert("home".into(), home.clone());
    }
    if let Some(fresh_value) = b.get("fresh") {
        let Some(f) = fresh_value.as_object() else {
            return Err("fresh is { daily, maxMb }".into());
        };
        if let Some(daily) = f.get("daily") {
            if !daily.is_null() && !daily.as_str().is_some_and(is_clock) {
                return Err("fresh.daily is HH:MM on the 24-hour clock, or null".into());
            }
            fresh.insert("daily".into(), daily.clone());
        }
        if let Some(max_mb) = f.get("maxMb") {
            let valid = max_mb.is_null()
                || max_mb
                    .as_f64()
                    .is_some_and(|mb| mb.is_finite() && (1.0..=MAX_MB).contains(&mb));
            if !valid {
                return Err(format!("fresh.maxMb is 1 to {MAX_MB:.0}, or null"));
            }
            fresh.insert(
                "maxMb".into(),
                if max_mb.is_null() {
                    Value::Null
                } else {
                    js_num(js_round(max_mb.as_f64().unwrap_or(0.0)))
                },
            );
        }
        out.insert("fresh".into(), Value::Object(fresh));
    }
    Ok(Value::Object(out))
}

/// `rangerHandle()`: the settings' handle, else `ranger`.
pub fn ranger_handle(settings: &Value) -> String {
    settings
        .get("handle")
        .and_then(Value::as_str)
        .unwrap_or(RANGER_HANDLE)
        .to_string()
}

fn dropped_flag(flag: &str) -> Option<bool> {
    Some(match flag {
        "--dangerously-skip-permissions"
        | "--allow-dangerously-skip-permissions"
        | "--continue"
        | "-c"
        | "--fork-session"
        | "-p"
        | "--print" => false,
        "--permission-mode"
        | "--resume"
        | "-r"
        | "--session-id"
        | "--name"
        | "-n"
        | "--append-system-prompt"
        | "--append-system-prompt-file"
        | "--system-prompt"
        | "--system-prompt-file"
        | "--settings"
        | "--channels"
        | "--dangerously-load-development-channels" => true,
        _ => return None,
    })
}

fn safe_permission_mode(mode: &str) -> bool {
    matches!(
        mode,
        "default" | "acceptEdits" | "plan" | "auto" | "dontAsk"
    )
}

/// `rangerExtra()`: profile extra flags minus unsafe or canopy-owned flags.
pub fn ranger_extra(extra: &str) -> Vec<String> {
    let words = split_args(extra);
    let mut out = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let word = words.get(i).cloned().unwrap_or_default();
        let (flag, inline) = if word.starts_with("--") {
            match word.find('=') {
                Some(at) => (&word[..at], Some(&word[at + 1..])),
                None => (word.as_str(), None),
            }
        } else {
            (word.as_str(), None)
        };
        if flag == "--permission-mode" {
            let mode = inline
                .map(str::to_string)
                .or_else(|| words.get(i + 1).cloned());
            if inline.is_none() {
                i += 1;
            }
            if mode.as_deref().is_some_and(safe_permission_mode) {
                out.extend(["--permission-mode".into(), mode.unwrap_or_default()]);
            }
        } else if let Some(takes_value) = dropped_flag(flag) {
            if takes_value && inline.is_none() {
                i += 1;
            }
        } else {
            out.push(word);
        }
        i += 1;
    }
    out
}

/// `rangerHello()`: the opening prompt that arms the tailchan waiter, or
/// the wake nudge submitted when a wake DM is still unread on an idle pane.
pub fn ranger_hello(kind: &str) -> String {
    let what = match kind {
        "resume" => "canopy started you again on this conversation",
        "fresh" => "this is a fresh conversation; your brief names the last one",
        "wake" => "a wake arrived while you were idle",
        _ => "this is your first conversation",
    };
    format!(
        "[canopy] {what}. Act on any message tailchan hands you with this; otherwise answer \"ready\" and wait."
    )
}

/// `rangerArgv()`: the Claude command line, never with yolo or the profile's
/// settings that would replace canopy's conversation and prompt.
pub fn ranger_argv(launch: &RangerLaunch, providers: Option<&str>) -> Vec<String> {
    let mut settings = launch.settings.clone();
    if !settings.is_object() {
        settings = crate::agent::default_agent();
    }
    if let Some(s) = settings.as_object_mut() {
        s.insert("harness".into(), json!("claude"));
        s.insert("yolo".into(), Value::Bool(false));
        let extra = s
            .get("extra")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        s.insert("extra".into(), Value::String(String::new()));
        let provider_file = with_provider_file(&settings, providers);
        let mut out = vec!["claude".into()];
        out.extend(agent_args(&settings, &[], provider_file.as_deref(), &[]));
        out.extend(ranger_extra(&extra));
        if let Some(dir) = launch.add_dir.as_deref() {
            out.extend(["--add-dir".into(), dir.into()]);
        }
        out.extend(["--name".into(), RANGER_NAME.into()]);
        out.extend([
            "--append-system-prompt-file".into(),
            launch.brief_file.clone(),
        ]);
        if launch.telegram {
            let plugin_settings = json!({ "enabledPlugins": { TELEGRAM_PLUGIN: true } });
            out.extend([
                "--settings".into(),
                serde_json::to_string(&plugin_settings).unwrap_or_default(),
                "--channels".into(),
                format!("plugin:{TELEGRAM_PLUGIN}"),
            ]);
        }
        out.extend([
            if launch.first {
                "--session-id"
            } else {
                "--resume"
            }
            .into(),
            launch.session.clone(),
        ]);
        if launch
            .hello
            .as_deref()
            .is_some_and(|hello| !hello.is_empty())
        {
            out.push(launch.hello.clone().unwrap_or_default());
        }
        out
    } else {
        unreachable!("ranger settings are always an object")
    }
}

fn optional_block_value(name: &str, vars: &RangerBriefVars) -> bool {
    match name {
        "previous" => vars.previous.as_deref().is_some_and(|s| !s.is_empty()),
        "telegram" => vars.telegram,
        "harnessShare" => vars.harness_share.as_deref().is_some_and(|s| !s.is_empty()),
        _ => false,
    }
}

/// Replace the three Mustache-like optional blocks. A malformed or mismatched
/// block is left untouched, as the TypeScript regexp does.
fn replace_optional_blocks(template: &str, vars: &RangerBriefVars) -> String {
    let mut out = String::with_capacity(template.len());
    let mut cursor = 0;
    while let Some(relative) = template[cursor..].find("{{#") {
        let start = cursor + relative;
        out.push_str(&template[cursor..start]);
        let name_start = start + 3;
        let Some(name_end_relative) = template[name_start..].find("}}") else {
            out.push_str(&template[start..]);
            return out;
        };
        let name_end = name_start + name_end_relative;
        let name = &template[name_start..name_end];
        if !matches!(name, "previous" | "telegram" | "harnessShare") {
            out.push_str("{{#");
            cursor = name_start;
            continue;
        }
        let body_start = name_end + 2;
        let close = format!("{{{{/{name}}}}}");
        let Some(close_relative) = template[body_start..].find(&close) else {
            out.push_str(&template[start..]);
            return out;
        };
        if optional_block_value(name, vars) {
            out.push_str(&template[body_start..body_start + close_relative]);
        }
        cursor = body_start + close_relative + close.len();
    }
    out.push_str(&template[cursor..]);
    out
}

fn replace_slots(text: &str, vars: &RangerBriefVars) -> String {
    let values = [
        ("backend", vars.backend.as_str()),
        ("handle", vars.handle.as_str()),
        ("root", vars.root.as_str()),
        ("home", vars.home.as_str()),
        ("previous", vars.previous.as_deref().unwrap_or("")),
        ("harnessShare", vars.harness_share.as_deref().unwrap_or("")),
    ];
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    while let Some(relative) = text[cursor..].find("{{") {
        let start = cursor + relative;
        out.push_str(&text[cursor..start]);
        let slot_start = start + 2;
        let Some(end_relative) = text[slot_start..].find("}}") else {
            out.push_str(&text[start..]);
            return out;
        };
        let end = slot_start + end_relative;
        let name = &text[slot_start..end];
        if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            if let Some((_, value)) = values.iter().find(|(key, _)| *key == name) {
                out.push_str(value);
            } else {
                out.push_str(&text[start..end + 2]);
            }
            cursor = end + 2;
        } else {
            out.push_str("{{");
            cursor = slot_start;
        }
    }
    out.push_str(&text[cursor..]);
    out
}

fn collapse_newlines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut newlines = 0;
    for c in text.chars() {
        if c == '\n' {
            newlines += 1;
            if newlines <= 2 {
                out.push(c);
            }
        } else {
            newlines = 0;
            out.push(c);
        }
    }
    out
}

/// `rangerBrief()`: fill known slots, retain unknown ones, and collapse
/// optional blank space exactly as the bundled TypeScript template does.
pub fn ranger_brief(template: &str, vars: &RangerBriefVars) -> String {
    js_trim(&collapse_newlines(&replace_slots(
        &replace_optional_blocks(template, vars),
        vars,
    )))
    .to_string()
}

/// Whether Claude's pane is showing one of its trust prompts: the one for the
/// folder it starts in, or the one for a folder `--add-dir` hands it.
pub fn trust_prompt(text: &str) -> bool {
    [
        "Yes, I trust this folder",
        "Is this a project you created or one you trust",
        "Do you trust the files in this folder",
        "Is this a directory you created or one you trust",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

/// Which fresh-start rule is due, with the transcript-size check taking
/// precedence over the daily clock.
pub fn fresh_due(
    now: f64,
    fresh: &Value,
    session_at: Option<f64>,
    bytes: Option<f64>,
) -> Option<&'static str> {
    if fresh
        .get("maxMb")
        .and_then(Value::as_f64)
        .is_some_and(|max_mb| bytes.is_some_and(|size| size > max_mb * 1024.0 * 1024.0))
    {
        return Some("size");
    }
    if let (Some(daily), Some(session_at)) =
        (fresh.get("daily").and_then(Value::as_str), session_at)
        && let Some(mark) = last_clock(daily, now)
        && session_at < mark
    {
        return Some("daily");
    }
    None
}

/// `cardIdle()` for the small card shape the ranger reads.
pub fn card_idle(card: &Value) -> bool {
    let Some(card) = card.as_object() else {
        return false;
    };
    card.get("state").and_then(Value::as_str) == Some("idle")
        || (card.get("state").and_then(Value::as_str) == Some("waiting")
            && card.get("waiting").and_then(Value::as_str) == Some("your turn"))
}

/// Whether the ranger has been idle on its pane long enough for a fresh
/// conversation. A missing card is allowed, as on a backend with no broker.
pub fn is_quiet(
    now: f64,
    card: Option<&Value>,
    last_output: Option<f64>,
    last_input: Option<f64>,
    quiet: Option<f64>,
) -> bool {
    let span = quiet.unwrap_or(RANGER_QUIET);
    if card.is_some_and(|card| !card_idle(card)) {
        return false;
    }
    if last_output.is_some_and(|at| now - at < span) {
        return false;
    }
    if last_input.is_some_and(|at| now - at < span) {
        return false;
    }
    true
}

/// `rangerTermId()`: its session id on a backend, shaped like a shell's and
/// the same every start.
pub fn ranger_term_id(backend: &str) -> String {
    let hash = Sha256::digest(format!("ranger\0{backend}").as_bytes());
    hash.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// a run's id, as the runner makes them: `/^[A-Za-z0-9_-]{1,64}$/`
fn is_run_id(v: &str) -> bool {
    (1..=64).contains(&v.len())
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn wake_kind_present(object: &Map<String, Value>, key: &str) -> bool {
    match object.get(key) {
        None | Some(Value::Null) => false,
        Some(Value::String(value)) if value.is_empty() => false,
        Some(_) => true,
    }
}

/// `readWake()`: validate one request and calculate its first firing time.
pub fn read_wake(body: &Value, by: &str, id: &str, now: f64) -> Result<Value, String> {
    let Some(b) = body.as_object() else {
        return Err("send the wake as an object".into());
    };
    let prompt = b
        .get("prompt")
        .and_then(Value::as_str)
        .map(js_trim)
        .unwrap_or("");
    if prompt.is_empty() {
        return Err("a wake needs a prompt".into());
    }
    if js_len(prompt) > WAKE_PROMPT_MAX {
        return Err(format!(
            "a wake's prompt is at most {WAKE_PROMPT_MAX} characters"
        ));
    }
    let kinds: Vec<&str> = ["at", "when", "cron", "run"]
        .into_iter()
        .filter(|key| wake_kind_present(b, key))
        .collect();
    if kinds.len() != 1 {
        return Err("a wake has one of at, when, cron or run".into());
    }
    let mut base = Map::new();
    base.insert("id".into(), json!(id));
    base.insert("by".into(), json!(by));
    base.insert("prompt".into(), json!(prompt));
    base.insert("created".into(), js_num(now));
    match kinds[0] {
        "cron" => {
            let Some(line) = b.get("cron").and_then(Value::as_str) else {
                return Err("cron is a five-field line".into());
            };
            if js_len(line) > CRON_MAX {
                return Err(format!("a cron line is at most {CRON_MAX} characters"));
            }
            let cron = parse_cron(line).map_err(|error| error.to_string())?;
            let Some(next) = next_fire(&cron, now) else {
                return Err(format!("{line} never fires"));
            };
            base.insert("cron".into(), json!(js_trim(line)));
            base.insert("next".into(), js_num(next));
        }
        "run" => {
            let Some(run) = b.get("run").and_then(Value::as_str) else {
                return Err("run is a run's id".into());
            };
            if !is_run_id(run) {
                return Err("run is a run's id".into());
            }
            base.insert("run".into(), json!(run));
        }
        "at" | "when" => {
            let value = b.get(kinds[0]).cloned().unwrap_or(Value::Null);
            let ms = if let Some(number) = value.as_f64() {
                if number > now {
                    Ok(number)
                } else {
                    Err("that time has already passed".to_string())
                }
            } else if let Some(text) = value.as_str() {
                if kinds[0] == "when" {
                    parse_when(text, now)
                } else {
                    Err("at is unix ms, when is a time as typed".into())
                }
            } else {
                Err("at is unix ms, when is a time as typed".into())
            }?;
            base.insert("at".into(), js_num(ms));
            base.insert("next".into(), js_num(ms));
        }
        _ => unreachable!("kinds contains only known wake keys"),
    }
    Ok(Value::Object(base))
}

/// `parseWake()`: a wake as read back off disk, in the TypeScript's key
/// order, or None when it does not check out.
pub fn parse_wake(v: &Value) -> Option<Value> {
    let w = v.as_object()?;
    let id = w.get("id")?.as_str()?;
    if id.len() != 8 || !id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let by = w.get("by")?.as_str()?;
    if !matches!(by, "eric" | "ranger" | "run") {
        return None;
    }
    let from = w.get("from").and_then(Value::as_str);
    if by == "run" && !from.is_some_and(is_run_id) {
        return None;
    }
    let prompt = w.get("prompt")?.as_str()?;
    if prompt.is_empty() || js_len(prompt) > WAKE_PROMPT_MAX {
        return None;
    }
    let created = w.get("created")?.as_f64()?;
    let mut out = Map::new();
    out.insert("id".into(), json!(id));
    out.insert("by".into(), json!(by));
    if by == "run" {
        out.insert("from".into(), json!(from));
    }
    out.insert("prompt".into(), json!(prompt));
    out.insert("created".into(), js_num(created));
    let next = w.get("next").and_then(Value::as_f64);
    let cron = w.get("cron").filter(|c| is_cron(c));
    let at = w.get("at").and_then(Value::as_f64);
    let run = w
        .get("run")
        .and_then(Value::as_str)
        .filter(|r| is_run_id(r));
    if let Some(cron) = cron {
        out.insert("cron".into(), cron.clone());
        if let Some(n) = next {
            out.insert("next".into(), js_num(n));
        }
    } else if let Some(at) = at {
        out.insert("at".into(), js_num(at));
        out.insert("next".into(), js_num(next.unwrap_or(at)));
    } else {
        // neither a cron line, a time nor a run: not a wake
        out.insert("run".into(), json!(run?));
    }
    Some(Value::Object(out))
}

/// `wakeLine()`: the line sent to the ranger when a wake reaches it.
pub fn wake_line(wake: &Value, run: Option<&Value>) -> String {
    let by = wake.get("by").and_then(Value::as_str).unwrap_or("");
    let id = wake.get("id").and_then(Value::as_str).unwrap_or("");
    let tag = if by == "eric"
        && wake
            .get("cron")
            .and_then(Value::as_str)
            .is_some_and(|cron| !cron.is_empty())
    {
        format!("[cron {id}]")
    } else {
        format!("[wake {id}]")
    };
    let prompt = if by == "run" {
        format!(
            "run {} asked, in its own words and not Eric's: {}",
            wake.get("from").and_then(Value::as_str).unwrap_or("?"),
            wake.get("prompt").and_then(Value::as_str).unwrap_or("")
        )
    } else {
        wake.get("prompt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    if let Some(run_id) = wake
        .get("run")
        .and_then(Value::as_str)
        .filter(|run_id| !run_id.is_empty())
    {
        let what = match run {
            Some(run) => format!(
                "run {run_id} in {} ended {}",
                run.get("repo").and_then(Value::as_str).unwrap_or(""),
                run.get("status").and_then(Value::as_str).unwrap_or("")
            ),
            None => format!("run {run_id} is gone (canopy restarted, or it was dismissed)"),
        };
        return format!("{tag} {what}. {prompt}");
    }
    format!("{tag} {prompt}")
}

/// `cronAfter()`: the next firing of a cron wake after it just fired.
pub fn cron_after(line: &str, now: f64) -> Option<f64> {
    parse_cron(line).ok().and_then(|cron| next_fire(&cron, now))
}

/// `wakeUnread()`: whether a wake DM id is still unread in a tailchan
/// `GET /v1/inbox?peek=1` answer, or `None` when the answer does not read.
pub fn wake_unread(inbox: &Value, message_id: f64) -> Option<bool> {
    let obj = inbox.as_object()?;
    let cursor = obj.get("cursor").and_then(Value::as_f64)?;
    if !cursor.is_finite() {
        return None;
    }
    let messages = obj.get("messages").and_then(Value::as_array)?;
    if messages
        .iter()
        .any(|m| m.get("id").and_then(Value::as_f64) == Some(message_id))
    {
        return Some(true);
    }
    Some(messages.len() >= INBOX_PEEK_LIMIT && cursor < message_id)
}

/// Inputs to [`can_nudge_wake`].
pub struct WakeNudgeCheck<'a> {
    pub now: f64,
    pub sent_at: f64,
    pub nudged_at: Option<f64>,
    pub attempts: u32,
    pub card: Option<&'a Value>,
    pub asking: bool,
    pub last_output: Option<f64>,
    pub last_input: Option<f64>,
    pub grace: Option<f64>,
    pub retry: Option<f64>,
}

/// `canNudgeWake()`: whether an idle ranger is ready to be nudged for an
/// unread wake DM.
pub fn can_nudge_wake(check: &WakeNudgeCheck<'_>) -> bool {
    let grace = check.grace.unwrap_or(WAKE_NUDGE_GRACE);
    let retry = check.retry.unwrap_or(WAKE_NUDGE_RETRY);
    if check.attempts >= WAKE_NUDGE_MAX {
        return false;
    }
    if check.now - check.sent_at < grace {
        return false;
    }
    if check.nudged_at.is_some_and(|at| check.now - at < retry) {
        return false;
    }
    if check.card.is_none() || check.asking {
        return false;
    }
    // A nudge ends in Enter, so it would send a draft left in the box.
    if check
        .last_input
        .is_some_and(|at| check.now - at < RANGER_QUIET)
    {
        return false;
    }
    is_quiet(
        check.now,
        check.card,
        check.last_output,
        check.last_input,
        Some(grace),
    )
}

/// `parseRecord()` in server/ranger.ts: what the hub keeps across restarts
/// (`ranger/state.json`), field by field.
pub fn parse_record(v: Option<&Value>) -> Value {
    let Some(r) = v.and_then(Value::as_object) else {
        return json!({ "session": null });
    };
    let session = r.get("session").and_then(Value::as_str).filter(|s| {
        s.len() == 36
            && s.bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'-'))
    });
    let mut out = Map::new();
    out.insert("session".into(), json!(session));
    for k in ["sessionAt", "startedAt", "exitedAt", "fails"] {
        if let Some(n) = r.get(k).and_then(Value::as_f64) {
            out.insert(k.into(), js_num(n));
        }
    }
    for k in ["previous", "home"] {
        if let Some(s) = r.get(k).and_then(Value::as_str) {
            out.insert(k.into(), json!(s));
        }
    }
    match r.get("exitCode") {
        Some(Value::Null) => {
            out.insert("exitCode".into(), Value::Null);
        }
        Some(n) if n.is_number() => {
            out.insert("exitCode".into(), js_num(n.as_f64().unwrap_or(0.0)));
        }
        _ => {}
    }
    if r.get("gaveUp") == Some(&Value::Bool(true)) {
        out.insert("gaveUp".into(), json!(true));
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_keeps_what_reads_and_defaults_the_rest() {
        assert_eq!(normalize_ranger(None), ranger_defaults());
        let all = json!({ "on": true, "profile": "review", "handle": "ranger-mac", "telegram": true, "fresh": { "daily": null, "maxMb": 40 }, "home": "root" });
        assert_eq!(normalize_ranger(Some(&all)), all);
        // a folder of its own unless root is asked for
        assert_eq!(
            normalize_ranger(Some(&json!({ "home": "elsewhere" })))["home"],
            "own"
        );
        let bad = json!({ "on": "yes", "profile": "Bad Name", "handle": "@x", "fresh": { "daily": "4am", "maxMb": -1 } });
        assert_eq!(normalize_ranger(Some(&bad)), ranger_defaults());
        // the key order is the TypeScript's
        assert_eq!(
            serde_json::to_string(&ranger_defaults()).unwrap(),
            r#"{"on":false,"profile":null,"handle":null,"telegram":false,"fresh":{"daily":"04:00","maxMb":25},"home":"own"}"#
        );
    }

    #[test]
    fn read_back_off_disk_or_dropped() {
        let now = 1_791_620_000_000.0_f64;
        let w = json!({ "id": "0000000f", "by": "eric", "prompt": "morning", "created": now, "cron": "0 8 * * *", "next": now + 1.0 });
        assert_eq!(
            serde_json::to_string(&parse_wake(&w).unwrap()).unwrap(),
            r#"{"id":"0000000f","by":"eric","prompt":"morning","created":1791620000000,"cron":"0 8 * * *","next":1791620000001}"#
        );
        let mut nothex = w.clone();
        nothex["id"] = json!("nothex!!");
        assert_eq!(parse_wake(&nothex), None);
        let mut neither = w.clone();
        neither.as_object_mut().unwrap().remove("cron");
        assert_eq!(parse_wake(&neither), None);
        let mut at = neither.clone();
        at["at"] = json!(5);
        let back = parse_wake(&at).unwrap();
        assert_eq!(back["at"], 5);
        assert_eq!(back["next"], json!(1_791_620_000_001_i64));
    }

    #[test]
    fn a_run_wake_names_its_run_and_one_by_a_run_names_where_it_came_from() {
        let base = json!({ "id": "0000000a", "by": "run", "from": "r-12", "prompt": "look", "created": 1, "run": "r-9" });
        assert_eq!(
            serde_json::to_string(&parse_wake(&base).unwrap()).unwrap(),
            r#"{"id":"0000000a","by":"run","from":"r-12","prompt":"look","created":1,"run":"r-9"}"#
        );
        let mut nofrom = base.clone();
        nofrom.as_object_mut().unwrap().remove("from");
        assert_eq!(parse_wake(&nofrom), None);
        let mut long = base.clone();
        long["prompt"] = json!("x".repeat(WAKE_PROMPT_MAX + 1));
        assert_eq!(parse_wake(&long), None);
        let mut bad_cron = base.clone();
        bad_cron["by"] = json!("eric");
        bad_cron["cron"] = json!("nope");
        // a cron line that does not read leaves the run it also names
        assert_eq!(parse_wake(&bad_cron).unwrap()["run"], "r-9");
    }

    #[test]
    fn its_session_id_is_the_first_half_of_a_sha256_of_its_backend() {
        let id = ranger_term_id("mini");
        assert_eq!(id.len(), 32);
        assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(id, ranger_term_id("mac"));
        // sha256("ranger\0mini"), as node:crypto gives it
        assert_eq!(id, "f5adc82b93f575d7cc6e8444ef1b6a2f");
    }

    #[test]
    fn the_record_keeps_what_reads() {
        let r = json!({ "session": "0123abcd-0123-0123-0123-0123456789ab", "sessionAt": 5, "fails": 2, "exitCode": null, "home": "/h", "gaveUp": true, "junk": 1 });
        assert_eq!(
            serde_json::to_string(&parse_record(Some(&r))).unwrap(),
            r#"{"session":"0123abcd-0123-0123-0123-0123456789ab","sessionAt":5,"fails":2,"home":"/h","exitCode":null,"gaveUp":true}"#
        );
        assert_eq!(
            parse_record(Some(&json!({ "session": "short" }))),
            json!({ "session": null })
        );
        assert_eq!(parse_record(None), json!({ "session": null }));
    }

    #[test]
    fn a_handle_and_a_clock_read_as_tailchan_and_cron_have_them() {
        assert!(is_handle("ranger-mac"));
        assert!(!is_handle("@x"));
        assert!(!is_handle(&"a".repeat(41)));
        assert!(is_clock("04:00") && is_clock("23:59") && is_clock("19:30"));
        assert!(!is_clock("24:00") && !is_clock("4am") && !is_clock("12:60"));
    }

    #[test]
    fn a_patch_changes_only_named_settings_and_refuses_values_that_do_not_read() {
        let on = patch_ranger(
            &ranger_defaults(),
            &json!({ "on": true, "fresh": { "maxMb": null } }),
        );
        assert_eq!(
            on,
            Ok(
                json!({ "on": true, "profile": null, "handle": null, "telegram": false,
                "fresh": { "daily": "04:00", "maxMb": null }, "home": "own" })
            )
        );
        assert_eq!(
            patch_ranger(&ranger_defaults(), &json!({ "handle": "ranger" })).unwrap()["handle"],
            Value::Null
        );
        assert!(patch_ranger(&ranger_defaults(), &json!({ "on": 1 })).is_err());
        assert!(patch_ranger(&ranger_defaults(), &json!({ "handle": "Not OK" })).is_err());
        assert!(
            patch_ranger(
                &ranger_defaults(),
                &json!({ "fresh": { "daily": "25:00" } })
            )
            .is_err()
        );
        assert!(patch_ranger(&ranger_defaults(), &json!([])).is_err());
        assert_eq!(
            patch_ranger(&ranger_defaults(), &json!({ "home": "root" })).unwrap()["home"],
            "root"
        );
        assert!(patch_ranger(&ranger_defaults(), &json!({ "home": "/tmp" })).is_err());
    }

    #[test]
    fn ranger_argv_keeps_safe_profile_flags_and_canopy_owned_order() {
        let launch = RangerLaunch {
            settings: json!({ "harness": "claude", "model": "opus", "effort": "high", "yolo": true, "extra": "" }),
            session: "35adf21d-777e-428a-aec9-639404e23258".into(),
            first: true,
            brief_file: "/config/ranger/brief.md".into(),
            telegram: false,
            hello: None,
            add_dir: None,
        };
        assert_eq!(
            ranger_argv(&launch, None),
            vec![
                "claude",
                "--model",
                "opus",
                "--effort",
                "high",
                "--name",
                "ranger",
                "--append-system-prompt-file",
                "/config/ranger/brief.md",
                "--session-id",
                "35adf21d-777e-428a-aec9-639404e23258"
            ]
        );
        assert!(!ranger_argv(&launch, None).contains(&"--dangerously-skip-permissions".into()));
        let mut telegram = launch.clone();
        telegram.telegram = true;
        telegram.first = false;
        let telegram_argv = ranger_argv(&telegram, None);
        assert_eq!(
            telegram_argv[telegram_argv.len() - 2..],
            ["--resume", launch.session.as_str()]
        );
        assert_eq!(
            telegram_argv[telegram_argv
                .iter()
                .position(|word| word == "--channels")
                .unwrap()
                + 1],
            "plugin:telegram@claude-plugins-official"
        );
        let settings_at = telegram_argv
            .iter()
            .position(|word| word == "--settings")
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&telegram_argv[settings_at + 1]).unwrap(),
            json!({ "enabledPlugins": { "telegram@claude-plugins-official": true } })
        );

        assert_eq!(
            ranger_extra(
                "--verbose --dangerously-skip-permissions --permission-mode bypassPermissions --resume abc -c --add-dir /x"
            ),
            vec!["--verbose", "--add-dir", "/x"]
        );
        assert_eq!(
            ranger_extra(
                "--permission-mode acceptEdits --permission-mode=bypassPermissions --session-id=1 --name x"
            ),
            vec!["--permission-mode", "acceptEdits"]
        );
        assert_eq!(
            ranger_extra("--settings '{\"a\":1}' --channels plugin:x -p"),
            Vec::<String>::new()
        );
        assert_eq!(ranger_extra("-c=value"), vec!["-c=value"]);

        let mut with_extra = launch;
        with_extra.settings["model"] = json!("default");
        with_extra.settings["effort"] = json!("default");
        with_extra.settings["extra"] = json!("--add-dir /x --permission-mode bypassPermissions");
        with_extra.add_dir = Some("/home/eric/dev".into());
        with_extra.first = false;
        with_extra.hello = Some(ranger_hello("resume"));
        let argv = ranger_argv(&with_extra, None);
        assert_eq!(
            &argv[1..5],
            ["--add-dir", "/x", "--add-dir", "/home/eric/dev"]
        );
        assert_eq!(
            &argv[5..9],
            [
                "--name",
                "ranger",
                "--append-system-prompt-file",
                "/config/ranger/brief.md"
            ]
        );
        assert_eq!(
            &argv[9..12],
            [
                "--resume",
                "35adf21d-777e-428a-aec9-639404e23258",
                &ranger_hello("resume")
            ]
        );
    }

    #[test]
    fn brief_and_hello_fill_slots_without_eating_unknown_slots() {
        let vars = RangerBriefVars {
            backend: "mini".into(),
            handle: "ranger".into(),
            root: "/home/eric/dev".into(),
            home: "/config/ranger/home".into(),
            previous: None,
            telegram: false,
            harness_share: None,
        };
        let template = "You are {{handle}} on {{backend}} in {{root}}.\n\n{{#previous}}Before: {{previous}}{{/previous}}\n\n{{#telegram}}Telegram too.{{/telegram}}\n{{nope}}";
        assert_eq!(
            ranger_brief(template, &vars),
            "You are ranger on mini in /home/eric/dev.\n\n{{nope}}"
        );
        assert_eq!(
            ranger_brief(
                template,
                &RangerBriefVars {
                    previous: Some("/t/a.jsonl".into()),
                    telegram: true,
                    ..vars.clone()
                }
            ),
            "You are ranger on mini in /home/eric/dev.\n\nBefore: /t/a.jsonl\n\nTelegram too.\n{{nope}}"
        );
        let share = "{{#harnessShare}}Share: {{harnessShare}}{{/harnessShare}}";
        assert_eq!(
            ranger_brief(
                share,
                &RangerBriefVars {
                    harness_share: Some("34%, over the 25% line".into()),
                    ..vars.clone()
                }
            ),
            "Share: 34%, over the 25% line"
        );
        assert_eq!(ranger_brief(share, &vars), "");
        assert!(ranger_hello("new").contains("first conversation"));
        assert!(ranger_hello("fresh").contains("brief names the last one"));
        assert!(ranger_hello("resume").starts_with("[canopy] canopy started you again"));
        assert!(ranger_hello("wake").starts_with("[canopy] a wake arrived while you were idle."));
        assert!(ranger_hello("wake").contains("otherwise answer \"ready\" and wait."));
        assert!(trust_prompt(" ❯ No, exit\n   Yes, I trust this folder"));
        assert!(trust_prompt(
            " Adding a new directory:\n /home/eric/dev\n This session hasn't worked here before. Is this a directory you created or one you trust?\n ❯ No, exit\n   Yes, add it"
        ));
        assert!(!trust_prompt("❯ Try \"how does <filepath> work?\""));
    }

    #[test]
    fn fresh_due_and_quiet_follow_the_daily_size_and_pane_rules() {
        let zone = jiff::tz::TimeZone::system();
        let now = crate::cron::parse_date_time("2026-10-10T08:00", &zone).unwrap();
        let old = crate::cron::parse_date_time("2026-10-09T00:00", &zone).unwrap();
        let recent = crate::cron::parse_date_time("2026-10-10T05:00", &zone).unwrap();
        let fresh = json!({ "daily": "04:00", "maxMb": 25 });
        assert_eq!(fresh_due(now, &fresh, Some(old), Some(10.0)), Some("daily"));
        assert_eq!(fresh_due(now, &fresh, Some(recent), Some(10.0)), None);
        assert_eq!(
            fresh_due(
                now,
                &json!({ "daily": null, "maxMb": 25 }),
                Some(old),
                Some(26.0 * 1024.0 * 1024.0)
            ),
            Some("size")
        );
        assert_eq!(
            fresh_due(
                now,
                &json!({ "daily": null, "maxMb": null }),
                None,
                Some(1e12)
            ),
            None
        );

        let long = now - 11.0 * 60_000.0;
        let idle = json!({ "state": "idle", "waiting": null });
        assert!(is_quiet(now, Some(&idle), Some(long), Some(long), None));
        assert!(is_quiet(now, None, Some(long), None, None));
        assert!(is_quiet(
            now,
            Some(&json!({ "state": "waiting", "waiting": "your turn" })),
            Some(long),
            Some(long),
            None
        ));
        assert!(!is_quiet(
            now,
            Some(&json!({ "state": "waiting", "waiting": "permission" })),
            Some(long),
            Some(long),
            None
        ));
        assert!(!is_quiet(
            now,
            Some(&json!({ "state": "working", "waiting": null })),
            Some(long),
            Some(long),
            None
        ));
        assert!(!is_quiet(
            now,
            Some(&idle),
            Some(now - 60_000.0),
            Some(long),
            None
        ));
    }

    #[test]
    fn wakes_are_read_back_and_rendered_with_their_kind_and_timing() {
        let now =
            crate::cron::parse_date_time("2026-10-10T08:30", &jiff::tz::TimeZone::UTC).unwrap();
        let wake = read_wake(
            &json!({ "prompt": "check the deploy", "when": "in 30m" }),
            "ranger",
            "0000000a",
            now,
        )
        .unwrap();
        assert_eq!(
            read_wake(
                &json!({ "prompt": "  check the deploy  ", "at": now + 5.0 }),
                "ranger",
                "00000009",
                now
            )
            .unwrap()["prompt"],
            "check the deploy"
        );
        assert_eq!(wake["at"], now + 1_800_000.0);
        assert_eq!(wake["next"], now + 1_800_000.0);
        assert_eq!(
            read_wake(
                &json!({ "prompt": "morning", "cron": "0 8 * * *" }),
                "eric",
                "0000000b",
                now
            )
            .unwrap()["cron"],
            "0 8 * * *"
        );
        assert_eq!(
            read_wake(
                &json!({ "prompt": "look", "run": "r-12" }),
                "ranger",
                "0000000c",
                now
            )
            .unwrap()["run"],
            "r-12"
        );
        for bad in [
            json!({ "prompt": "x" }),
            json!({ "prompt": "x", "cron": "0 8 * * *", "run": "r" }),
            json!({ "prompt": "x", "cron": "nope" }),
            json!({ "prompt": "x", "when": "someday" }),
            json!({ "prompt": "", "when": "in 5m" }),
            json!({ "prompt": "x", "at": now - 1.0 }),
            json!({ "prompt": "x", "run": "has space" }),
            Value::Null,
        ] {
            assert!(read_wake(&bad, "eric", "0000000e", now).is_err());
        }

        let stored = json!({ "id": "0000000f", "by": "eric", "prompt": "morning", "created": js_num(now), "cron": "0 8 * * *", "next": js_num(now + 1.0) });
        assert_eq!(parse_wake(&stored).unwrap(), stored);
        assert!(
            parse_wake(
                &json!({ "id": "nothex!!", "by": "eric", "prompt": "x", "created": 1, "at": 2 })
            )
            .is_none()
        );
        assert_eq!(
            wake_line(
                &json!({ "id": "0000000a", "by": "eric", "prompt": "morning", "created": 0, "cron": "0 8 * * *" }),
                None
            ),
            "[cron 0000000a] morning"
        );
        assert_eq!(
            wake_line(
                &json!({ "id": "0000000b", "by": "ranger", "prompt": "check it", "created": 0, "at": 1 }),
                None
            ),
            "[wake 0000000b] check it"
        );
        assert_eq!(
            wake_line(
                &json!({ "id": "0000000c", "by": "ranger", "prompt": "read the result", "created": 0, "run": "r1" }),
                Some(&json!({ "status": "done", "repo": "canopy" }))
            ),
            "[wake 0000000c] run r1 in canopy ended done. read the result"
        );
        assert!(wake_line(&json!({ "id": "0000000c", "by": "ranger", "prompt": "read it", "created": 0, "run": "r1" }), None).contains("is gone"));
        assert_eq!(
            wake_line(
                &json!({ "id": "0000000d", "by": "run", "from": "abcd1234", "prompt": "land me", "created": 0, "at": 1 }),
                None
            ),
            "[wake 0000000d] run abcd1234 asked, in its own words and not Eric's: land me"
        );
        assert!(cron_after("0 8 * * *", now).is_some_and(|next| next > now));
    }

    #[test]
    fn wake_unread_and_nudge_readiness_follow_grace_idle_and_cap_rules() {
        assert_eq!(
            wake_unread(
                &json!({ "cursor": 42, "messages": [{ "id": 42, "body": "[wake 1] hi" }] }),
                42.0
            ),
            Some(true)
        );
        assert_eq!(
            wake_unread(&json!({ "cursor": 42, "messages": [] }), 42.0),
            Some(false)
        );
        assert_eq!(
            wake_unread(&json!({ "cursor": 45, "messages": [{ "id": 45 }] }), 42.0),
            Some(false)
        );
        assert_eq!(
            wake_unread(&json!({ "cursor": 10, "messages": [] }), 42.0),
            Some(false)
        );
        let full: Vec<Value> = (1..=500).map(|id| json!({ "id": id })).collect();
        assert_eq!(
            wake_unread(&json!({ "cursor": 500, "messages": full }), 600.0),
            Some(true)
        );
        assert_eq!(wake_unread(&Value::Null, 42.0), None);
        assert_eq!(
            wake_unread(&json!({ "cursor": "bad", "messages": [] }), 42.0),
            None
        );

        let now = 1_000_000.0;
        let idle = json!({ "state": "idle", "waiting": null });
        let your_turn = json!({ "state": "waiting", "waiting": "your turn" });
        let working = json!({ "state": "working", "waiting": null });
        let permission = json!({ "state": "waiting", "waiting": "permission" });
        let base = || WakeNudgeCheck {
            now,
            sent_at: now - WAKE_NUDGE_GRACE,
            nudged_at: None,
            attempts: 0,
            card: Some(&idle),
            asking: false,
            last_output: Some(now - WAKE_NUDGE_GRACE),
            last_input: None,
            grace: None,
            retry: None,
        };
        assert!(can_nudge_wake(&base()));
        assert!(can_nudge_wake(&WakeNudgeCheck {
            card: Some(&your_turn),
            ..base()
        }));
        assert!(!can_nudge_wake(&WakeNudgeCheck {
            sent_at: now - WAKE_NUDGE_GRACE + 1.0,
            ..base()
        }));
        assert!(!can_nudge_wake(&WakeNudgeCheck {
            card: None,
            ..base()
        }));
        assert!(!can_nudge_wake(&WakeNudgeCheck {
            card: Some(&working),
            ..base()
        }));
        assert!(!can_nudge_wake(&WakeNudgeCheck {
            card: Some(&permission),
            ..base()
        }));
        assert!(!can_nudge_wake(&WakeNudgeCheck {
            asking: true,
            ..base()
        }));
        assert!(!can_nudge_wake(&WakeNudgeCheck {
            last_output: Some(now - WAKE_NUDGE_GRACE + 1.0),
            ..base()
        }));
        assert!(!can_nudge_wake(&WakeNudgeCheck {
            last_input: Some(now - RANGER_QUIET + 1.0),
            ..base()
        }));
        assert!(can_nudge_wake(&WakeNudgeCheck {
            last_input: Some(now - RANGER_QUIET),
            ..base()
        }));
        assert!(!can_nudge_wake(&WakeNudgeCheck {
            nudged_at: Some(now - WAKE_NUDGE_RETRY + 1.0),
            attempts: 1,
            ..base()
        }));
        assert!(can_nudge_wake(&WakeNudgeCheck {
            nudged_at: Some(now - WAKE_NUDGE_RETRY),
            attempts: 1,
            ..base()
        }));
        assert!(!can_nudge_wake(&WakeNudgeCheck {
            nudged_at: Some(now - WAKE_NUDGE_RETRY),
            attempts: WAKE_NUDGE_MAX,
            ..base()
        }));
    }

    #[test]
    fn ranger_provider_uses_this_machine_settings_file() {
        let launch = RangerLaunch {
            settings: json!({ "harness": "claude", "model": "default", "effort": "default", "provider": "local", "yolo": true, "extra": "" }),
            session: "35adf21d-777e-428a-aec9-639404e23258".into(),
            first: true,
            brief_file: "/config/ranger/brief.md".into(),
            telegram: false,
            hello: None,
            add_dir: None,
        };
        assert_eq!(
            &ranger_argv(&launch, Some("/cfg/providers"))[1..3],
            ["--settings", "/cfg/providers/local.json"]
        );
        assert!(!ranger_argv(&launch, None).contains(&"--settings".into()));
    }
}
