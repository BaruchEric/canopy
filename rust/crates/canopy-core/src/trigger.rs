//! Triggers (`src/core/trigger.ts`): outside Sentry, Linear, GitHub and
//! Forgejo events, or a schedule rule's clock, start unattended branch
//! work. This is the model, the payload readers, the schedule clock and
//! the event reducers, all pure; the server's hub (canopy-server
//! `triggers.rs`) keeps the records and starts the work.
//!
//! A rule is a struct read from `triggers.json` and written back as the
//! JSON the TypeScript builds, key for key (`TriggerRule::to_json`). An
//! event is the JSON record itself (`serde_json::Value`, an object), since
//! it goes to disk and to the page as it is and keeps fields this port does
//! not name: every reducer builds its answer as JavaScript's spread and
//! `delete` would, a new key at the end and a changed one in its place.
//! Runs, flows, PR watches and landing records come in as JSON too. A
//! reducer that returns `None` returns the event itself, unchanged, which
//! the TypeScript tells by identity.
//!
//! Numbers go in through `js::num`, so a whole one prints with no point.
//! JavaScript strings may hold a lone surrogate and Rust strings cannot:
//! where a cut at 300, 2000 or 6000 UTF-16 units halves a pair, the half
//! left is U+FFFD here (`js::slice_units`), as in the rest of the port.
//! Bun keeps the half: it writes it as a `\ud83d` escape in JSON (the
//! events file, the page's frames, the run's first message on the
//! harness's stdin) and as U+FFFD in text, and a reader shows it as U+FFFD.
//! So the cut keeps the TypeScript's length and what a reader sees, though
//! not the escape's bytes.
//! Malformed triggers.json carries the JSON.parse diagnostic in the problems list.

use crate::actions::check_when;
use crate::cron::{CRON_MAX, next_fire_in, parse_cron};
use crate::js::{
    ascii_ci, iso_string, num, number_string, random_uuid, sort_order, template, truthy,
};
use crate::pathx::{JS_S, js_len, js_squash_ws, js_trim};
use crate::pr::{approve_words, fence};
use crate::stall::{STALL_AFTER, stall_reason};
use crate::term::TRIGGER_ENV_PREFIX;
use crate::types::{Repo, SpecState};
use crate::workflow::unattended_refusal;
use jiff::tz::TimeZone;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::LazyLock;

/* ---------- the model ---------- */

pub const TRIGGER_SOURCES: [&str; 5] = ["sentry", "linear", "github", "forgejo", "schedule"];

/// `SERVICE_NAME`: a source as people read it.
pub fn service_name(source: &str) -> &'static str {
    match source {
        "linear" => "Linear",
        "github" => "GitHub",
        "forgejo" => "Forgejo",
        "schedule" => "Schedule",
        _ => "Sentry",
    }
}

pub const TRIGGER_LANDS: [&str; 2] = ["queue", "pr"];
pub const SCHEDULE_ONLY: [&str; 4] = ["spec-adopted", "dirty", "unpushed", "clean"];

pub const TRIGGER_STATUSES: [&str; 14] = [
    "queued", "working", "waiting", "stopped", "failed", "no-fix", "ready", "review", "rebasing",
    "conflict", "merged", "closed", "stalled", "ignored",
];

/// A repo passed over by a schedule fire, for its rule's card.
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduleSkip {
    pub repo: String,
    pub why: String,
    pub at: f64,
}

impl ScheduleSkip {
    pub fn to_json(&self) -> Value {
        json!({ "repo": self.repo, "why": self.why, "at": num(self.at) })
    }
}

/// One line of `<config dir>/triggers.json`, as `parseRule` makes it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TriggerRule {
    pub name: String,
    pub source: String,
    pub repo: String,
    pub workflow: String,
    pub secret_env: Option<String>,
    pub cron: Option<String>,
    pub land: String,
    pub only: Vec<String>,
    pub poll: Option<String>,
    /// github and forgejo only; true by default there
    pub write: Option<bool>,
    pub projects: Vec<String>,
    pub levels: Vec<String>,
    pub labels: Vec<String>,
    pub ignore: Vec<String>,
    pub token_env: Option<String>,
    pub org: Option<String>,
    pub api: String,
    pub client_id: Option<String>,
    pub client_secret_env: Option<String>,
    pub organization: Option<String>,
}

impl TriggerRule {
    /// The rule as the TypeScript's object, its keys in `parseRule`'s order.
    pub fn to_json(&self) -> Map<String, Value> {
        let mut m = Map::new();
        let opt = |m: &mut Map<String, Value>, k: &str, v: &Option<String>| {
            if let Some(v) = v.as_ref().filter(|v| !v.is_empty()) {
                m.insert(k.into(), json!(v));
            }
        };
        m.insert("name".into(), json!(self.name));
        m.insert("source".into(), json!(self.source));
        m.insert("repo".into(), json!(self.repo));
        m.insert("workflow".into(), json!(self.workflow));
        opt(&mut m, "secretEnv", &self.secret_env);
        opt(&mut m, "cron", &self.cron);
        m.insert("land".into(), json!(self.land));
        m.insert("only".into(), json!(self.only));
        opt(&mut m, "poll", &self.poll);
        if let Some(w) = self.write {
            m.insert("write".into(), json!(w));
        }
        m.insert("projects".into(), json!(self.projects));
        m.insert("levels".into(), json!(self.levels));
        m.insert("labels".into(), json!(self.labels));
        m.insert("ignore".into(), json!(self.ignore));
        opt(&mut m, "tokenEnv", &self.token_env);
        opt(&mut m, "org", &self.org);
        m.insert("api".into(), json!(self.api));
        if let (Some(id), Some(env)) = (&self.client_id, &self.client_secret_env)
            && !id.is_empty()
            && !env.is_empty()
        {
            m.insert("clientId".into(), json!(id));
            m.insert("clientSecretEnv".into(), json!(env));
        }
        opt(&mut m, "organization", &self.organization);
        m
    }
}

/// An outside issue as a rule reads it, before it is an event.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Incoming {
    pub key: String,
    pub short: Option<String>,
    pub title: String,
    pub culprit: Option<String>,
    pub level: Option<String>,
    pub project: Option<String>,
    pub link: Option<String>,
    /// the exception's type and message, the file and function Sentry
    /// names; a Linear issue's state, priority and labels
    pub detail: Vec<String>,
    /// in-app stack frames, innermost last
    pub frames: Vec<String>,
    pub description: Option<String>,
    pub state_type: Option<String>,
    pub context: Option<String>,
    /// a GitHub or Forgejo issue's newest comments, oldest first, as
    /// (author, body)
    pub comments: Option<Vec<(String, String)>>,
}

pub const KEEP_EVENTS: usize = 200;
/// the most of an issue's description the run's note carries
pub const MAX_DESCRIPTION: usize = 6000;
/// the most of one comment the run's note carries
const MAX_COMMENT: usize = 4000;
/// how many open issues one poll reads in full per rule, oldest first
pub const POLL_ISSUES: usize = 50;
/// `ISSUE_COMMENTS` (core/issue.ts): the newest comments a note carries
pub const ISSUE_COMMENTS: usize = 10;
/// how far a Linear delivery's `webhookTimestamp` may sit from canopy's clock
pub const LINEAR_SKEW: f64 = 60_000.0;
const DEFAULT_POLL: &str = "*/15 * * * *";

/// What `parse_rules` names a `triggers.json` that is not JSON. The
/// TypeScript adds JavaScriptCore's words after a colon.
pub const TRIGGERS_NOT_JSON: &str = "triggers.json is not JSON";

struct Defaults {
    workflow: &'static str,
    api: &'static str,
    labels: &'static [&'static str],
    levels: &'static [&'static str],
}

fn defaults(source: &str) -> Defaults {
    match source {
        "linear" => Defaults {
            workflow: "linear-issue",
            api: "https://api.linear.app",
            labels: &["canopy"],
            levels: &[],
        },
        "github" => Defaults {
            workflow: "issue-fix",
            api: "https://api.github.com",
            labels: &["canopy"],
            levels: &[],
        },
        "forgejo" => Defaults {
            workflow: "issue-fix",
            api: "",
            labels: &["canopy"],
            levels: &[],
        },
        "schedule" => Defaults {
            workflow: "spec-converge",
            api: "",
            labels: &[],
            levels: &[],
        },
        _ => Defaults {
            workflow: "sentry-fix",
            api: "https://sentry.io",
            labels: &[],
            levels: &["error", "fatal"],
        },
    }
}

static NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("^[a-z0-9][a-z0-9-]{0,39}$").expect("NAME"));
static ENV: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Z_][A-Z0-9_]*$").expect("ENV"));
static HTTP: LazyLock<Regex> = LazyLock::new(|| Regex::new("^https?://").expect("HTTP"));

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// `str()`: a field that is a string with something in it, trimmed, or a
/// number as `String(n)`; anything else is None.
pub fn str_of(o: &Value, k: &str) -> Option<String> {
    match o.get(k) {
        Some(Value::String(s)) => {
            let t = js_trim(s);
            (!t.is_empty()).then(|| t.to_string())
        }
        Some(Value::Number(n)) => Some(number_string(n.as_f64().unwrap_or(f64::NAN))),
        _ => None,
    }
}

/// `strings()`: a list of strings, trimmed, the empty ones dropped; absent
/// is empty, anything else is refused.
fn strings(v: Option<&Value>, what: &str) -> Result<Vec<String>, String> {
    let Some(v) = v else {
        return Ok(vec![]);
    };
    let list = v
        .as_array()
        .filter(|a| a.iter().all(Value::is_string))
        .ok_or_else(|| format!("{what} must be a list of strings"))?;
    Ok(list
        .iter()
        .filter_map(Value::as_str)
        .map(|s| js_trim(s).to_string())
        .filter(|s| !s.is_empty())
        .collect())
}

/// `parseRules()`: `triggers.json` as rules, each line on its own: a bad
/// one is kept out and named, the rest still fire.
pub fn parse_rules(text: Option<&str>) -> (Vec<TriggerRule>, Vec<String>) {
    let Some(text) = text.filter(|t| !js_trim(t).is_empty()) else {
        return (vec![], vec![]);
    };
    let raw = match serde_json::from_str::<Value>(text) {
        Ok(v) => v,
        Err(_) => {
            let error = crate::jsjson::syntax_error_text(text).map_or_else(
                || TRIGGERS_NOT_JSON.to_owned(),
                |why| format!("{TRIGGERS_NOT_JSON}: {why}"),
            );
            return (vec![], vec![error]);
        }
    };
    let Some(list) = raw
        .as_object()
        .and_then(|o| o.get("rules"))
        .and_then(Value::as_array)
    else {
        return (vec![], vec!["triggers.json needs a rules list".into()]);
    };
    let mut rules: Vec<TriggerRule> = vec![];
    let mut problems = vec![];
    for (i, item) in list.iter().enumerate() {
        let got = parse_rule(item).and_then(|rule| {
            if rules.iter().any(|r| r.name == rule.name) {
                Err(format!(
                    "the name {} is taken by an earlier rule",
                    rule.name
                ))
            } else {
                Ok(rule)
            }
        });
        match got {
            Ok(rule) => rules.push(rule),
            Err(e) => problems.push(format!("rule {}: {e}", i + 1)),
        }
    }
    (rules, problems)
}

fn parse_rule(item: &Value) -> Result<TriggerRule, String> {
    let Some(obj) = item.as_object() else {
        return Err("must be an object".into());
    };
    let has = |k: &str| obj.contains_key(k);
    let name = str_of(item, "name").unwrap_or_default();
    if !NAME.is_match(&name) {
        let shown = if name.is_empty() { "empty" } else { &name };
        return Err(format!(
            "name must be lowercase letters, digits and -, not {shown}"
        ));
    }
    let raw = str_of(item, "source").unwrap_or_else(|| "sentry".into());
    let Some(source) = TRIGGER_SOURCES.iter().find(|s| **s == raw).copied() else {
        return Err(format!(
            "source must be one of {}, not {raw}",
            TRIGGER_SOURCES.join(", ")
        ));
    };
    let d = defaults(source);
    let Some(repo) = str_of(item, "repo") else {
        return Err("repo is required: the repo's id or absolute path".into());
    };
    let workflow = str_of(item, "workflow").unwrap_or_else(|| d.workflow.into());
    let issues = source == "github" || source == "forgejo";
    let schedule = source == "schedule";
    if repo == "*" && !schedule {
        return Err("repo \"*\" is allowed only on a schedule rule".into());
    }
    let cron = str_of(item, "cron");
    if schedule {
        let Some(c) = &cron else {
            return Err("cron is required on a schedule rule: five fields, minute hour day-of-month month day-of-week".into());
        };
        if js_len(c) > CRON_MAX {
            return Err(format!("cron must be at most {CRON_MAX} characters"));
        }
        if let Err(e) = parse_cron(c) {
            return Err(format!("cron: {e}"));
        }
    } else if has("cron") {
        return Err("cron is for a schedule rule".into());
    }
    let secret_env = str_of(item, "secretEnv");
    if schedule {
        if has("secretEnv") {
            return Err("secretEnv is not read by a schedule rule: nothing signs a clock".into());
        }
    } else {
        if (secret_env.is_none() && !issues)
            || secret_env.as_ref().is_some_and(|s| !ENV.is_match(s))
        {
            return Err(
                "secretEnv must name the environment variable holding the hook's secret".into(),
            );
        }
        if let Some(s) = secret_env
            .as_ref()
            .filter(|s| !s.starts_with(TRIGGER_ENV_PREFIX))
        {
            return Err(format!(
                "secretEnv must start with {TRIGGER_ENV_PREFIX}, so canopy keeps it from every run and shell, not {s}"
            ));
        }
    }
    let raw_land = obj.get("land");
    if let Some(l) = raw_land
        && l.as_str() != Some("queue")
        && l.as_str() != Some("pr")
    {
        return Err(format!(
            "land must be queue or pr, not {}",
            template(Some(l))
        ));
    }
    let land = match raw_land.and_then(Value::as_str) {
        Some(l) => l.to_string(),
        None if schedule || source == "forgejo" => "queue".into(),
        None => "pr".into(),
    };
    if has("only") && !schedule {
        return Err("only is for a schedule rule".into());
    }
    let mut only = vec![];
    for value in strings(obj.get("only"), "only")? {
        if !SCHEDULE_ONLY.contains(&value.as_str()) {
            return Err(format!(
                "only must be some of {}, not {value}",
                SCHEDULE_ONLY.join(", ")
            ));
        }
        only.push(value);
    }
    if schedule {
        for key in ["projects", "levels", "ignore", "org", "api"] {
            if has(key) {
                return Err(format!("{key} is not read by a schedule rule"));
            }
        }
        for key in ["labels", "clientId", "clientSecretEnv", "organization"] {
            if has(key) {
                return Err(format!("{key} is for a linear rule"));
            }
        }
    }
    let client_id = str_of(item, "clientId");
    let client_secret_env = str_of(item, "clientSecretEnv");
    if client_id.is_none() != client_secret_env.is_none() {
        return Err(
            "clientId and clientSecretEnv go together: both turn the Linear agent on".into(),
        );
    }
    if client_id.is_some() && source != "linear" {
        return Err("clientId is for a linear rule".into());
    }
    if let Some(s) = &client_secret_env {
        if !ENV.is_match(s) {
            return Err(format!(
                "clientSecretEnv must name an environment variable, not {s}"
            ));
        }
        if !s.starts_with(TRIGGER_ENV_PREFIX) {
            return Err(format!(
                "clientSecretEnv must start with {TRIGGER_ENV_PREFIX}, so canopy keeps it from every run and shell, not {s}"
            ));
        }
    }
    let organization = str_of(item, "organization");
    if organization.is_some() && source != "linear" {
        return Err("organization is for a linear rule".into());
    }
    let token_env = str_of(item, "tokenEnv");
    if let Some(s) = &token_env {
        if !ENV.is_match(s) {
            return Err(format!(
                "tokenEnv must name an environment variable, not {s}"
            ));
        }
        if !s.starts_with(TRIGGER_ENV_PREFIX) {
            return Err(format!(
                "tokenEnv must start with {TRIGGER_ENV_PREFIX}, so canopy keeps it from every run and shell, not {s}"
            ));
        }
    }
    let levels: Vec<String> = strings(obj.get("levels"), "levels")?
        .into_iter()
        .map(|l| l.to_lowercase())
        .collect();
    let labels = strings(obj.get("labels"), "labels")?;
    if !labels.is_empty() && source == "sentry" {
        return Err("labels is for a linear rule, or a github or forgejo one".into());
    }
    let org = str_of(item, "org");
    let projects = strings(obj.get("projects"), "projects")?;
    if issues {
        if !projects.is_empty() {
            return Err(format!("projects is not for a {source} rule"));
        }
        if !levels.is_empty() {
            return Err(format!("levels is not for a {source} rule"));
        }
        if org.is_some() {
            return Err(format!("org is not for a {source} rule"));
        }
    }
    let write = obj.get("write");
    if write.is_some() && !issues {
        return Err("write is for a github or forgejo rule".into());
    }
    if write.is_some_and(|w| !w.is_boolean()) {
        return Err("write must be true or false".into());
    }
    let poll_raw = obj.get("poll");
    if poll_raw.is_some() && !issues {
        return Err("poll is for a github or forgejo rule".into());
    }
    if poll_raw.is_some_and(|p| p.as_str().is_none_or(|s| js_trim(s).is_empty())) {
        return Err("poll must be a cron line such as */15 * * * *".into());
    }
    let given = poll_raw
        .and_then(Value::as_str)
        .map(|s| js_trim(s).to_string());
    if let Some(g) = &given {
        if js_len(g) > CRON_MAX {
            return Err(format!("poll must be at most {CRON_MAX} characters"));
        }
        if let Err(e) = parse_cron(g) {
            return Err(format!("poll is not a cron line: {e}"));
        }
    }
    let poll = given.or_else(|| (issues && secret_env.is_none()).then(|| DEFAULT_POLL.into()));
    let api_raw = str_of(item, "api");
    if source == "forgejo" && api_raw.is_none() {
        return Err("api is required for a forgejo rule: the server's address, such as https://git.example.com".into());
    }
    let api = api_raw
        .unwrap_or_else(|| d.api.into())
        .trim_end_matches('/')
        .to_string();
    if !schedule && !HTTP.is_match(&api) {
        return Err(format!("api must be an http(s) address, not {api}"));
    }
    Ok(TriggerRule {
        name,
        source: source.into(),
        repo,
        workflow,
        secret_env,
        cron,
        land,
        only,
        poll,
        write: issues.then(|| write.and_then(Value::as_bool).unwrap_or(true)),
        projects,
        levels: if levels.is_empty() {
            strs(d.levels)
        } else {
            levels
        },
        labels: if labels.is_empty() {
            strs(d.labels)
        } else {
            labels
        },
        ignore: strings(obj.get("ignore"), "ignore")?,
        token_env,
        org,
        api,
        client_id: client_id.clone().filter(|_| client_secret_env.is_some()),
        client_secret_env: client_secret_env.filter(|_| client_id.is_some()),
        organization,
    })
}

/* ---------- the payload readers ---------- */

/// `s.slice(0, n)` in UTF-16 units; half of a pair left at the cut prints
/// as U+FFFD (`js::slice_units`).
pub fn cut(s: &str, n: usize) -> String {
    crate::js::slice_units(s, 0, Some(n))
}

fn is_http(link: &str) -> bool {
    HTTP.is_match(link)
}

fn rec<'a>(o: &'a Value, k: &str) -> Option<&'a Value> {
    o.get(k).filter(|v| v.is_object())
}

fn empty() -> &'static Value {
    static EMPTY: LazyLock<Value> = LazyLock::new(|| json!({}));
    &EMPTY
}

/// `parseSentry()`: a Sentry webhook's body as an issue, from the three
/// resources that carry one: `issue` (created), `event_alert` (an alert
/// rule fired) and `error`. Anything else is None.
pub fn parse_sentry(resource: &str, body: &Value) -> Option<Incoming> {
    if !body.is_object() {
        return None;
    }
    let action = str_of(body, "action");
    let data = rec(body, "data")?;
    if resource == "issue" {
        if action.as_deref() != Some("created") && action.as_deref() != Some("unresolved") {
            return None;
        }
        let issue = rec(data, "issue")?;
        let key = str_of(issue, "id")?;
        let project = rec(issue, "project").and_then(|p| str_of(p, "slug"));
        let link = str_of(issue, "permalink").or_else(|| str_of(issue, "web_url"));
        return Some(incoming(issue, key, project, link));
    }
    if resource == "event_alert" || resource == "error" {
        let ev = rec(data, "event").or_else(|| rec(data, "error"))?;
        let key = str_of(ev, "issue_id").or_else(|| str_of(ev, "group_id"))?;
        let project = str_of(ev, "project_slug")
            .or_else(|| rec(ev, "project").and_then(|p| str_of(p, "slug")));
        let link = str_of(ev, "web_url").or_else(|| str_of(ev, "issue_url"));
        return Some(incoming(ev, key, project, link));
    }
    None
}

fn incoming(o: &Value, key: String, project: Option<String>, link: Option<String>) -> Incoming {
    let meta = rec(o, "metadata").unwrap_or(empty());
    let typ = str_of(meta, "type");
    let value = str_of(meta, "value");
    let first = match (&typ, &value) {
        (Some(t), Some(v)) => Some(format!("{t}: {v}")),
        _ => value.clone().or_else(|| str_of(meta, "title")),
    };
    let detail: Vec<String> = [
        first,
        str_of(meta, "filename").map(|f| format!("file: {f}")),
        str_of(meta, "function").map(|f| format!("function: {f}")),
    ]
    .into_iter()
    .flatten()
    .collect();
    let short = str_of(o, "shortId").or_else(|| str_of(o, "short_id"));
    let title = str_of(o, "title").unwrap_or_else(|| {
        detail
            .first()
            .filter(|d| !d.is_empty())
            .cloned()
            .unwrap_or_else(|| "an untitled Sentry issue".into())
    });
    Incoming {
        key,
        title: cut(&title, 300),
        short,
        culprit: str_of(o, "culprit"),
        level: str_of(o, "level").map(|l| l.to_lowercase()),
        project,
        link: link.filter(|l| is_http(l)),
        frames: frames_of(o),
        detail,
        ..Default::default()
    }
}

/// The in-app frames of the first exception that has any, innermost last,
/// at most 15, as `file:line in function`.
fn frames_of(o: &Value) -> Vec<String> {
    let values = rec(o, "exception")
        .and_then(|e| e.get("values"))
        .and_then(Value::as_array);
    for v in values.into_iter().flatten() {
        let frames: Vec<&Value> = rec(v, "stacktrace")
            .and_then(|st| st.get("frames"))
            .and_then(Value::as_array)
            .map(|f| f.iter().filter(|x| x.is_object()).collect())
            .unwrap_or_default();
        let own: Vec<&Value> = frames
            .iter()
            .copied()
            .filter(|f| f.get("in_app") == Some(&Value::Bool(true)))
            .collect();
        let pick = if own.is_empty() { &frames } else { &own };
        let lines: Vec<String> = pick
            .iter()
            .map(|f| {
                let file = str_of(f, "filename")
                    .or_else(|| str_of(f, "abs_path"))
                    .unwrap_or_else(|| "?".into());
                let line = str_of(f, "lineno")
                    .map(|l| format!(":{l}"))
                    .unwrap_or_default();
                let func = str_of(f, "function")
                    .map(|x| format!(" in {x}"))
                    .unwrap_or_default();
                format!("{file}{line}{func}")
            })
            .collect();
        if !lines.is_empty() {
            let from = lines.len().saturating_sub(15);
            return lines[from..].to_vec();
        }
    }
    vec![]
}

fn ids_of(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

/// `parseLinear()`: a Linear webhook's body as an issue, when one of
/// `labels` is new on it: created with it, or an update added it. A label
/// matches by name, ignoring case, or by id.
pub fn parse_linear(body: &Value, labels: &[String]) -> Option<Incoming> {
    if !body.is_object() || str_of(body, "type").as_deref() != Some("Issue") {
        return None;
    }
    let action = str_of(body, "action");
    let data = rec(body, "data")?;
    if action.as_deref() != Some("create") && action.as_deref() != Some("update") {
        return None;
    }
    let key = str_of(data, "id")?;
    let want: Vec<String> = labels.iter().map(|l| l.to_lowercase()).collect();
    let named: Vec<&Value> = data
        .get("labels")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter(|x| x.is_object()).collect())
        .unwrap_or_default();
    let mut ids: Vec<String> = vec![];
    for id in ids_of(data.get("labelIds"))
        .into_iter()
        .chain(named.iter().filter_map(|l| str_of(l, "id")))
    {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let hits: Vec<&String> = ids
        .iter()
        .filter(|id| {
            want.contains(&id.to_lowercase())
                || named.iter().any(|l| {
                    str_of(l, "id").as_deref() == Some(id.as_str())
                        && want.contains(&str_of(l, "name").unwrap_or_default().to_lowercase())
                })
        })
        .collect();
    if action.as_deref() == Some("update") {
        let from = rec(body, "updatedFrom")?;
        if !from.get("labelIds").is_some_and(Value::is_array) {
            return None;
        }
        let before = ids_of(from.get("labelIds"));
        if !hits.iter().any(|id| !before.contains(id)) {
            return None;
        }
    } else if hits.is_empty() {
        return None;
    }
    let short = str_of(data, "identifier");
    let team = rec(data, "team").unwrap_or(empty());
    let state = rec(data, "state").unwrap_or(empty());
    let project = str_of(team, "key").or_else(|| short.as_ref().map(|s| first_part(s)));
    let link = str_of(body, "url").or_else(|| str_of(data, "url"));
    let names: Vec<String> = named.iter().filter_map(|l| str_of(l, "name")).collect();
    let detail: Vec<String> = [
        str_of(state, "name").map(|n| format!("state: {n}")),
        str_of(data, "priorityLabel").map(|p| format!("priority: {p}")),
        (!names.is_empty()).then(|| format!("labels: {}", names.join(", "))),
    ]
    .into_iter()
    .flatten()
    .collect();
    Some(Incoming {
        key,
        title: cut(
            &str_of(data, "title").unwrap_or_else(|| "an untitled Linear issue".into()),
            300,
        ),
        short,
        project,
        link: link.filter(|l| is_http(l)),
        detail,
        frames: vec![],
        description: str_of(data, "description")
            .map(|d| cut(&d, MAX_DESCRIPTION))
            .filter(|d| !d.is_empty()),
        state_type: str_of(state, "type"),
        ..Default::default()
    })
}

/// `short.split("-")[0]`
fn first_part(s: &str) -> String {
    s.split('-').next().unwrap_or("").to_string()
}

/// whether one of the rule's labels is among `names`, by name, ignoring case
fn has_label(labels: &[String], names: &[String]) -> bool {
    names
        .iter()
        .any(|n| labels.iter().any(|l| l.to_lowercase() == n.to_lowercase()))
}

/// `openIssue()`: the issue a GitHub or Forgejo delivery carries, as an
/// issue view (`{number, title, body, url, labels, comments: []}`), or
/// None when it is closed, a pull request or not an issue at all.
fn open_issue(v: Option<&Value>) -> Option<Value> {
    let v = v.filter(|v| v.is_object())?;
    let number = v.get("number").filter(|n| n.is_number())?;
    if str_of(v, "state").as_deref() != Some("open") || truthy(v.get("pull_request")) {
        return None;
    }
    let labels: Vec<String> = v
        .get("labels")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter(|l| l.is_object())
                .filter_map(|l| str_of(l, "name"))
                .collect()
        })
        .unwrap_or_default();
    Some(json!({
        "number": number,
        "title": str_of(v, "title").unwrap_or_default(),
        "body": v.get("body").and_then(Value::as_str).unwrap_or(""),
        "url": str_of(v, "html_url").unwrap_or_default(),
        "labels": labels,
        "comments": [],
    }))
}

/// `parseGithubIssue()`: a GitHub `issues` delivery as an issue, when the
/// label added is one of `labels` and the issue is open and not a PR.
pub fn parse_github_issue(body: &Value, labels: &[String]) -> Option<Incoming> {
    if !body.is_object() || str_of(body, "action").as_deref() != Some("labeled") {
        return None;
    }
    let added = rec(body, "label").and_then(|l| str_of(l, "name"))?;
    if !has_label(labels, &[added]) {
        return None;
    }
    open_issue(body.get("issue")).map(|i| incoming_from_issue_view(&i))
}

/// `parseForgejoIssue()`: a Forgejo `issues` delivery as an issue: its
/// labels were updated, or it was opened with labels on, and one of
/// `labels` is on the open issue.
pub fn parse_forgejo_issue(body: &Value, labels: &[String]) -> Option<Incoming> {
    if !body.is_object() {
        return None;
    }
    let action = str_of(body, "action");
    if action.as_deref() != Some("label_updated") && action.as_deref() != Some("opened") {
        return None;
    }
    let issue = open_issue(body.get("issue"))?;
    let names: Vec<String> = ids_of(issue.get("labels"));
    has_label(labels, &names).then(|| incoming_from_issue_view(&issue))
}

/// `incomingFromIssueView()`: an issue as gh or the Forgejo API gives it
/// (`{number, title, body, url, labels, comments: [{author, body}],
/// leftOut?}`) as the incoming shape a hook delivery takes.
pub fn incoming_from_issue_view(issue: &Value) -> Incoming {
    let s = |k: &str| issue.get(k).and_then(Value::as_str).unwrap_or("");
    let title = js_trim(&js_squash_ws(s("title"))).to_string();
    let description = cut(js_trim(s("body")), MAX_DESCRIPTION);
    let all = crate::js::list_at(issue, "comments");
    let from = all.len().saturating_sub(ISSUE_COMMENTS);
    let comments: Vec<(String, String)> = all[from..]
        .iter()
        .map(|c| {
            (
                c.get("author")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                cut(
                    js_trim(c.get("body").and_then(Value::as_str).unwrap_or("")),
                    MAX_COMMENT,
                ),
            )
        })
        .collect();
    let number = template(issue.get("number"));
    let labels = ids_of(issue.get("labels"));
    let mut detail = vec![];
    if !labels.is_empty() {
        detail.push(format!("labels: {}", labels.join(", ")));
    }
    if truthy(issue.get("leftOut")) {
        detail.push(format!(
            "comments left out: {}, from outside the repo's collaborators",
            template(issue.get("leftOut"))
        ));
    }
    let url = s("url");
    Incoming {
        key: number.clone(),
        short: Some(format!("#{number}")),
        title: cut(
            if title.is_empty() {
                "an untitled issue"
            } else {
                &title
            },
            300,
        ),
        link: (!url.is_empty() && is_http(url)).then(|| url.to_string()),
        detail,
        frames: vec![],
        description: (!description.is_empty()).then_some(description),
        comments: (!comments.is_empty()).then_some(comments),
        ..Default::default()
    }
}

/// A Linear agent session event (`AgentDelivery`).
#[derive(Debug, Clone, PartialEq)]
pub enum AgentDelivery {
    /// a new session; `inc` is None when it is not on an issue
    Created {
        session: String,
        inc: Option<Box<Incoming>>,
    },
    /// a message in one; `stop` is the user's stop button
    Prompted {
        session: String,
        text: String,
        stop: bool,
    },
}

impl AgentDelivery {
    pub fn session(&self) -> &str {
        match self {
            AgentDelivery::Created { session, .. } | AgentDelivery::Prompted { session, .. } => {
                session
            }
        }
    }
}

/// `parseAgentEvent()`: an `AgentSessionEvent` delivery, read tolerantly.
pub fn parse_agent_event(body: &Value) -> Option<AgentDelivery> {
    if !body.is_object() || str_of(body, "type").as_deref() != Some("AgentSessionEvent") {
        return None;
    }
    let agent_session = rec(body, "agentSession")?;
    let session = str_of(agent_session, "id")?;
    let action = str_of(body, "action");
    if action.as_deref() == Some("prompted") {
        let act = rec(body, "agentActivity").unwrap_or(empty());
        let content = rec(act, "content").unwrap_or(empty());
        let text = cut(
            &str_of(act, "body")
                .or_else(|| str_of(content, "body"))
                .unwrap_or_default(),
            MAX_DESCRIPTION,
        );
        let stop = str_of(act, "signal").as_deref() == Some("stop");
        return Some(AgentDelivery::Prompted {
            session,
            text,
            stop,
        });
    }
    if action.as_deref() != Some("created") {
        return None;
    }
    let issue = rec(agent_session, "issue");
    let Some((issue, key)) = issue.and_then(|i| str_of(i, "id").map(|k| (i, k))) else {
        return Some(AgentDelivery::Created { session, inc: None });
    };
    let short = str_of(issue, "identifier");
    let team = rec(issue, "team").unwrap_or(empty());
    let state = rec(issue, "state").unwrap_or(empty());
    let project = str_of(team, "key").or_else(|| short.as_ref().map(|s| first_part(s)));
    let context = str_of(body, "promptContext")
        .or_else(|| str_of(agent_session, "promptContext"))
        .map(|c| cut(&c, MAX_DESCRIPTION))
        .filter(|c| !c.is_empty());
    let comment = rec(agent_session, "comment").and_then(|c| str_of(c, "body"));
    let detail: Vec<String> = [
        str_of(state, "name").map(|n| format!("state: {n}")),
        comment.map(|c| format!("asked in a comment: {}", cut(&c, 2000))),
    ]
    .into_iter()
    .flatten()
    .collect();
    Some(AgentDelivery::Created {
        session,
        inc: Some(Box::new(Incoming {
            key,
            title: cut(
                &str_of(issue, "title").unwrap_or_else(|| "an untitled Linear issue".into()),
                300,
            ),
            short,
            project,
            link: str_of(issue, "url").filter(|l| is_http(l)),
            detail,
            frames: vec![],
            description: str_of(issue, "description")
                .map(|d| cut(&d, MAX_DESCRIPTION))
                .filter(|d| !d.is_empty()),
            state_type: str_of(state, "type"),
            context,
            ..Default::default()
        })),
    })
}

/// `otherWorkspace()`: whether a Linear delivery comes from a workspace
/// other than the rule's, when the rule names one.
pub fn other_workspace(rule: &TriggerRule, body: &Value) -> bool {
    let Some(org) = rule.organization.as_ref().filter(|o| !o.is_empty()) else {
        return false;
    };
    !body.is_object() || str_of(body, "organizationId").as_ref() != Some(org)
}

/// where Linear asks a workspace admin to install an app
pub const LINEAR_AUTHORIZE: &str = "https://linear.app/oauth/authorize";
/// what the app may do: read and write, and be delegated issues and mentioned
pub const LINEAR_APP_SCOPES: &str = "read,write,app:assignable,app:mentionable";

/// `linearInstallUrl()`: the address that installs a rule's Linear app as
/// itself; a workspace admin consents there, and Linear sends them back to
/// `redirect`.
pub fn linear_install_url(rule: &TriggerRule, redirect: &str, state: &str) -> Option<String> {
    let id = rule.client_id.as_ref().filter(|c| !c.is_empty())?;
    let q = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id", id)
        .append_pair("redirect_uri", redirect)
        .append_pair("response_type", "code")
        .append_pair("scope", LINEAR_APP_SCOPES)
        .append_pair("actor", "app")
        .append_pair("state", state)
        .append_pair("prompt", "consent")
        .finish();
    Some(format!("{LINEAR_AUTHORIZE}?{q}"))
}

/// `linearFresh()`: whether a Linear delivery was sent within `LINEAR_SKEW`
/// of now, by its `webhookTimestamp`.
pub fn linear_fresh(body: &Value, now: f64) -> bool {
    body.get("webhookTimestamp")
        .and_then(Value::as_f64)
        .is_some_and(|at| (now - at).abs() <= LINEAR_SKEW)
}

/// `ignoreReason()`: why a rule passes this issue over, or None when it
/// takes it.
pub fn ignore_reason(rule: &TriggerRule, inc: &Incoming) -> Option<String> {
    if !rule.projects.is_empty()
        && inc
            .project
            .as_ref()
            .is_none_or(|p| !rule.projects.contains(p))
    {
        let what = if rule.source == "linear" {
            "team"
        } else {
            "project"
        };
        return Some(format!(
            "{what} {} is not one this rule takes",
            inc.project.as_deref().unwrap_or("unknown")
        ));
    }
    if let Some(t) = inc
        .state_type
        .as_deref()
        .filter(|t| *t == "completed" || *t == "canceled")
    {
        return Some(format!("the issue is already {t}"));
    }
    if let Some(level) = inc.level.as_ref().filter(|l| !l.is_empty())
        && !rule.levels.contains(level)
    {
        return Some(format!("level {level} is not one this rule takes"));
    }
    let title = inc.title.to_lowercase();
    rule.ignore
        .iter()
        .find(|w| title.contains(&w.to_lowercase()))
        .map(|hit| format!("the title holds \"{hit}\", on the rule's ignore list"))
}

/* ---------- events ---------- */

/// A field of an event as a string.
pub fn s<'a>(e: &'a Value, k: &str) -> Option<&'a str> {
    e.get(k).and_then(Value::as_str)
}

/// A field of an event as a number.
pub fn n(e: &Value, k: &str) -> Option<f64> {
    e.get(k).and_then(Value::as_f64)
}

/// `e.k` read with `??`: absent and null are both nothing.
fn given<'a>(e: &'a Value, k: &str) -> Option<&'a Value> {
    e.get(k).filter(|v| !v.is_null())
}

/// JavaScript's `===` on two fields: numbers by value, strings by text,
/// absent equal to absent only.
fn same(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(Value::Number(x)), Some(Value::Number(y))) => x.as_f64() == y.as_f64(),
        (Some(x), Some(y)) => match (x, y) {
            (Value::Object(_) | Value::Array(_), _) | (_, Value::Object(_) | Value::Array(_)) => {
                false
            }
            _ => x == y,
        },
        _ => false,
    }
}

/// `next.k = v`: a value set in place or at the end; `undefined`, which
/// JSON.stringify leaves out, drops the key.
fn set_or_drop(next: &mut Map<String, Value>, k: &str, v: Option<&Value>) {
    match v {
        Some(v) => {
            next.insert(k.into(), v.clone());
        }
        None => {
            next.shift_remove(k);
        }
    }
}

fn obj(e: &Value) -> Map<String, Value> {
    e.as_object().cloned().unwrap_or_default()
}

fn status(e: &Value) -> &str {
    s(e, "status").unwrap_or("")
}

/// States after which the same issue coming in again starts a new event.
const AGAIN: [&str; 4] = ["failed", "merged", "closed", "ignored"];

/// `anyEvent()`: the newest event this issue has under this rule, in any
/// state, by `firstAt`.
pub fn any_event<'a>(events: &'a [Value], rule: &str, key: &str) -> Option<&'a Value> {
    let mut same: Vec<&Value> = events
        .iter()
        .filter(|e| s(e, "rule") == Some(rule) && s(e, "key") == Some(key))
        .collect();
    let first = |e: &Value| n(e, "firstAt").unwrap_or(f64::NAN);
    same.sort_by(|a, b| sort_order(first(b) - first(a)));
    same.first().copied()
}

/// `existing()`: the event this issue already has under this rule, when one
/// counts.
pub fn existing<'a>(events: &'a [Value], rule: &str, key: &str) -> Option<&'a Value> {
    any_event(events, rule, key).filter(|e| !AGAIN.contains(&status(e)))
}

/// `knownEvent()`: the event a delivery bumps instead of starting another:
/// `existing`, but on Forgejo any event at all.
pub fn known_event<'a>(events: &'a [Value], rule: &TriggerRule, key: &str) -> Option<&'a Value> {
    if rule.source == "forgejo" {
        any_event(events, &rule.name, key)
    } else {
        existing(events, &rule.name, key)
    }
}

/// `noteFor()`: the run's first message after the workflow's task, the
/// issue fenced as data.
pub fn note_for(inc: &Incoming, source: &str, service: &str) -> String {
    let mut lines: Vec<String> = vec![format!("title: {}", inc.title)];
    let mut add = |line: Option<String>| {
        if let Some(l) = line.filter(|l| !l.is_empty()) {
            lines.push(l);
        }
    };
    add(inc
        .short
        .as_ref()
        .filter(|x| !x.is_empty())
        .map(|x| format!("id: {x}")));
    add(inc
        .culprit
        .as_ref()
        .filter(|x| !x.is_empty())
        .map(|x| format!("culprit: {x}")));
    add(inc
        .level
        .as_ref()
        .filter(|x| !x.is_empty())
        .map(|x| format!("level: {x}")));
    let what = if service == "linear" {
        "team"
    } else {
        "project"
    };
    add(inc
        .project
        .as_ref()
        .filter(|x| !x.is_empty())
        .map(|x| format!("{what}: {x}")));
    add(inc
        .link
        .as_ref()
        .filter(|x| !x.is_empty())
        .map(|x| format!("link: {x}")));
    for d in &inc.detail {
        add(Some(d.clone()));
    }
    if !inc.frames.is_empty() {
        let frames: Vec<String> = inc.frames.iter().map(|f| format!("  {f}")).collect();
        add(Some(format!(
            "stack, innermost last:\n{}",
            frames.join("\n")
        )));
    }
    add(inc
        .description
        .as_ref()
        .filter(|x| !x.is_empty())
        .map(|x| format!("description:\n{x}")));
    add(inc
        .context
        .as_ref()
        .filter(|x| !x.is_empty())
        .map(|x| format!("context from Linear:\n{x}")));
    for (author, body) in inc.comments.iter().flatten() {
        add(Some(format!("comment by {author}:\n{body}")));
    }
    let id = inc
        .short
        .as_ref()
        .filter(|x| !x.is_empty())
        .unwrap_or(&inc.key);
    let from = if source == "manual" {
        format!("Trigger test {id}, fired by hand to try the trigger.")
    } else {
        format!("{} issue {id} came in.", service_name(service))
    };
    format!("{from} {}", fence("The issue", &lines.join("\n")))
}

/// An event's id: `crypto.randomUUID().slice(0, 8)`.
pub fn event_id() -> String {
    random_uuid()[..8].to_string()
}

/// `newEvent()`: a new event for an issue the rule takes or ignores.
pub fn new_event(
    rule: &TriggerRule,
    inc: &Incoming,
    repo_id: &str,
    source: &str,
    now: f64,
    ignored: Option<&str>,
) -> Value {
    let mut m = Map::new();
    let opt = |m: &mut Map<String, Value>, k: &str, v: &Option<String>| {
        if let Some(v) = v.as_ref().filter(|v| !v.is_empty()) {
            m.insert(k.into(), json!(v));
        }
    };
    m.insert("id".into(), json!(event_id()));
    m.insert("rule".into(), json!(rule.name));
    m.insert("source".into(), json!(source));
    m.insert("service".into(), json!(rule.source));
    m.insert("key".into(), json!(inc.key));
    opt(&mut m, "short", &inc.short);
    m.insert("title".into(), json!(inc.title));
    opt(&mut m, "culprit", &inc.culprit);
    opt(&mut m, "level", &inc.level);
    opt(&mut m, "project", &inc.project);
    opt(&mut m, "link", &inc.link);
    m.insert("note".into(), json!(note_for(inc, source, &rule.source)));
    m.insert("repoId".into(), json!(repo_id));
    m.insert("workflow".into(), json!(rule.workflow));
    m.insert("land".into(), json!(rule.land));
    let ignored = ignored.filter(|i| !i.is_empty());
    m.insert(
        "status".into(),
        json!(if ignored.is_some() {
            "ignored"
        } else {
            "queued"
        }),
    );
    if let Some(why) = ignored {
        m.insert("reason".into(), json!(why));
        m.insert("endedAt".into(), num(now));
    }
    m.insert("count".into(), json!(1));
    m.insert("firstAt".into(), num(now));
    m.insert("lastAt".into(), num(now));
    Value::Object(m)
}

/// How a workflow runs on a branch of its own (`workflowPlan`).
#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    /// one plain step: a branch run with that step's task, tools and turns
    Run {
        task: String,
        tools: Vec<String>,
        turns: f64,
    },
    /// anything more: a flow on the branch
    Flow,
    /// why it cannot run
    Refused(String),
}

/// `workflowPlan()`: one step with a prompt and nothing after it is a
/// branch run; anything more is a flow; no step, or no step with a prompt,
/// is refused.
pub fn workflow_plan(wf: &Value) -> Plan {
    let name = s(wf, "name").unwrap_or("");
    let steps = crate::js::list_at(wf, "steps");
    if steps.is_empty() {
        return Plan::Refused(format!("{name} has no steps"));
    }
    if !steps.iter().any(|st| truthy(st.get("body"))) {
        return Plan::Refused(format!("{name} has no step with a prompt"));
    }
    if let [only] = steps
        && truthy(only.get("body"))
        && !truthy(only.get("check"))
        && s(only, "gate") == Some("continue")
        && s(only, "mode") == Some("auto")
    {
        return Plan::Run {
            task: s(only, "body").unwrap_or("").to_string(),
            tools: ids_of(only.get("tools")),
            turns: n(only, "turns").unwrap_or(f64::NAN),
        };
    }
    Plan::Flow
}

/// `triggerPlan()`: `workflowPlan`, after refusing a step that asks, or
/// waits for a go, since no one is there.
pub fn trigger_plan(wf: &Value) -> Plan {
    match unattended_refusal(wf, "a trigger's run") {
        Some(why) => Plan::Refused(why),
        None => workflow_plan(wf),
    }
}

/// `fromRun()`: the event's state as its latest run says. None leaves the
/// event as it is.
pub fn from_run(e: &Value, run: &Value, now: f64) -> Option<Value> {
    if !same(e.get("runId"), run.get("id"))
        || truthy(e.get("pr"))
        || truthy(e.get("flowId"))
        || status(e) == "merged"
    {
        return None;
    }
    let rstatus = s(run, "status").unwrap_or("");
    if status(e) == "stalled" && rstatus == "stopped" {
        return None;
    }
    let mut next = obj(e);
    let branch = given(run, "branch").filter(|b| truthy(Some(b)));
    if let Some(b) = branch {
        set_or_drop(&mut next, "branch", b.get("origin"));
    }
    match rstatus {
        "working" | "idle" => {
            next.insert("status".into(), json!("working"));
        }
        "waiting" => {
            next.insert("status".into(), json!("waiting"));
        }
        "stopped" => {
            next.insert("status".into(), json!("stopped"));
            let stalled = given(run, "stall").is_some_and(|st| st.get("stopped").is_some());
            let why = if stalled {
                stall_reason(STALL_AFTER)
            } else {
                "stopped before it finished".into()
            };
            next.insert("reason".into(), json!(why));
        }
        "limited" => {
            let run_id = s(run, "id").unwrap_or("");
            let limited = given(e, "limited");
            let row = if limited.and_then(|l| s(l, "run")) == Some(run_id) {
                limited.and_then(|l| n(l, "row")).unwrap_or(f64::NAN)
            } else {
                limited.and_then(|l| n(l, "row")).unwrap_or(0.0) + 1.0
            };
            let text = given(run, "limited")
                .and_then(|l| s(l, "text"))
                .filter(|t| !t.is_empty())
                .or_else(|| s(run, "error").filter(|t| !t.is_empty()))
                .unwrap_or("the plan's usage limit");
            next.insert("limited".into(), json!({ "run": run_id, "row": num(row) }));
            if row >= 2.0 {
                next.insert("status".into(), json!("failed"));
                next.insert(
                    "reason".into(),
                    json!(format!("{text} (limited twice in a row)")),
                );
            } else {
                next.insert("status".into(), json!("stopped"));
                next.insert(
                    "reason".into(),
                    json!(format!("waiting for capacity: {text}")),
                );
            }
        }
        "failed" => {
            next.insert("status".into(), json!("failed"));
            let why =
                given(run, "error").map_or("the run failed".to_string(), |v| template(Some(v)));
            next.insert("reason".into(), json!(why));
        }
        "done" => {
            if let Some(text) = given(run, "result").and_then(|r| s(r, "text")) {
                let t = js_trim(text);
                if !t.is_empty() {
                    next.insert("summary".into(), json!(cut(t, 2000)));
                }
            }
            let state = branch.and_then(|b| s(b, "state"));
            let st = match state {
                Some("working") => "working",
                Some("nothing") => "no-fix",
                Some("uncommitted") => "stopped",
                _ => "ready",
            };
            next.insert("status".into(), json!(st));
            match state {
                Some("nothing") => {
                    next.insert(
                        "reason".into(),
                        json!("the agent committed nothing: it found no fix to make"),
                    );
                }
                Some("uncommitted") => {
                    next.insert(
                        "reason".into(),
                        json!("the run ended with changes it did not commit"),
                    );
                }
                Some("working") => {}
                _ => {
                    next.insert("reason".into(), json!(ready_reason(e)));
                }
            }
        }
        _ => {}
    }
    if matches!(rstatus, "done" | "failed" | "stopped") {
        next.shift_remove("limited");
    }
    let st = next.get("status").and_then(Value::as_str).unwrap_or("");
    if st == "no-fix" || st == "failed" {
        next.insert("endedAt".into(), num(now));
    } else {
        next.shift_remove("endedAt");
    }
    Some(Value::Object(next))
}

fn ready_reason(e: &Value) -> &'static str {
    if opens_pr(e) {
        "committed; canopy opens the PR once the landing queue has sorted the branch"
    } else {
        "committed; the landing queue sorts the branch"
    }
}

/// `carriedEvent()`: a run the stall watchdog stopped was resumed as `to`:
/// the event that followed it follows `to`, working again.
pub fn carried_event(e: &Value, from: &str, to: &Value, now: f64) -> Option<Value> {
    if s(e, "runId") != Some(from) || truthy(e.get("pr")) || truthy(e.get("flowId")) {
        return None;
    }
    let mut next = obj(e);
    next.insert("runId".into(), to.get("id").cloned().unwrap_or(Value::Null));
    next.insert("status".into(), json!("working"));
    next.insert("lastAt".into(), num(now));
    for k in ["reason", "endedAt", "needsYou"] {
        next.shift_remove(k);
    }
    Some(Value::Object(next))
}

/// `stalledEvent()`: a run the stall watchdog stopped and left for Eric:
/// the event that followed it reads `stalled`, with why as what it needs.
pub fn stalled_event(e: &Value, run_id: &str, why: &str, now: f64) -> Option<Value> {
    if s(e, "runId") != Some(run_id) || truthy(e.get("pr")) || truthy(e.get("flowId")) {
        return None;
    }
    let mut next = obj(e);
    next.insert("status".into(), json!("stalled"));
    next.insert("reason".into(), json!(why));
    next.insert("needsYou".into(), json!(why));
    next.insert("endedAt".into(), num(now));
    Some(Value::Object(next))
}

/// `waitsForCapacity()`: queued while the governor holds its start, or
/// stopped on its branch after its run hit the limit.
pub fn waits_for_capacity(e: &Value) -> bool {
    (status(e) == "queued" || (status(e) == "stopped" && e.get("limited").is_some()))
        && s(e, "reason").is_some_and(|r| r.starts_with("waiting for capacity"))
}

/// `fromFlow()`: the event's state as its flow says, while it follows one.
pub fn from_flow(e: &Value, flow: &Value, now: f64) -> Option<Value> {
    if !same(e.get("flowId"), flow.get("id")) || truthy(e.get("pr")) || status(e) == "merged" {
        return None;
    }
    let mut next = obj(e);
    let steps = crate::js::list_at(flow, "steps");
    if let Some(run_id) = steps
        .iter()
        .rev()
        .find_map(|st| st.get("runId").filter(|r| truthy(Some(r))))
    {
        next.insert("runId".into(), run_id.clone());
    }
    if let Some(b) = given(flow, "branch").filter(|b| truthy(Some(b))) {
        set_or_drop(&mut next, "branch", b.get("origin"));
    }
    if s(e, "workflow") == Some(SPEC_CONVERGE)
        && let Some(report) = steps
            .first()
            .and_then(|st| s(st, "summary"))
            .map(js_trim)
            .filter(|r| !r.is_empty())
    {
        next.insert("summary".into(), json!(cut(report, 2000)));
    }
    next.shift_remove("reason");
    let fstatus = s(flow, "status").unwrap_or("");
    let going = matches!(fstatus, "working" | "waiting" | "gated");
    let current = n(flow, "current")
        .filter(|c| *c >= 0.0 && c.fract() == 0.0)
        .and_then(|c| steps.get(c as usize));
    let step = current
        .and_then(|st| s(st, "name"))
        .filter(|x| !x.is_empty());
    match step {
        Some(name) if going && steps.len() > 1 => {
            next.insert("step".into(), json!(name));
        }
        _ => {
            next.shift_remove("step");
        }
    }
    let set = |next: &mut Map<String, Value>, st: &str, why: Option<String>| {
        next.insert("status".into(), json!(st));
        if let Some(w) = why {
            next.insert("reason".into(), json!(w));
        }
    };
    match fstatus {
        "working" => set(&mut next, "working", None),
        "waiting" => set(&mut next, "waiting", None),
        "gated" => {
            let why = current
                .and_then(|st| given(st, "reason"))
                .map_or("the flow waits at a gate".to_string(), |r| {
                    template(Some(r))
                });
            set(&mut next, "waiting", Some(why));
        }
        "stopped" => set(
            &mut next,
            "stopped",
            Some("stopped before it finished".into()),
        ),
        "failed" => {
            let why =
                given(flow, "error").map_or("the flow failed".to_string(), |r| template(Some(r)));
            set(&mut next, "failed", Some(why));
        }
        _ => {
            let state = given(flow, "branch").and_then(|b| s(b, "state"));
            match state {
                Some("working") | None => set(&mut next, "working", None),
                Some("nothing") => set(
                    &mut next,
                    "no-fix",
                    Some("the agent committed nothing: it found no fix to make".into()),
                ),
                Some("uncommitted" | "stopped") => set(
                    &mut next,
                    "stopped",
                    Some("the flow ended with changes it did not commit".into()),
                ),
                Some(_) => set(&mut next, "ready", Some(ready_reason(e).into())),
            }
        }
    }
    let st = next.get("status").and_then(Value::as_str).unwrap_or("");
    if st == "no-fix" || st == "failed" {
        next.insert("endedAt".into(), num(now));
    } else {
        next.shift_remove("endedAt");
    }
    Some(Value::Object(next))
}

/// `needsYouFromPr()`: what an open PR waits on Eric for, as a sentence.
pub fn needs_you_from_pr(w: &Value) -> Option<String> {
    let state = given(w, "state");
    let head = state.and_then(|st| st.get("head"));
    if let Some(a) = given(w, "approve").filter(|a| truthy(Some(a)))
        && same(a.get("head"), head)
    {
        return Some(approve_words(
            s(a, "by").unwrap_or(""),
            &template(a.get("why")),
        ));
    }
    if let Some(g) = w.get("gaveUp") {
        return Some(format!("auto-fix gave up: {}", template(Some(g))));
    }
    if (truthy(w.get("autoFix")) || truthy(w.get("autoMerge")))
        && truthy(state)
        && !same(head, w.get("pushed"))
    {
        return Some("the branch has a commit canopy did not push; from here you rebase, fix and merge it yourself".into());
    }
    let c = crate::js::list_at(w, "untrusted").last();
    if let Some(c) = c.filter(|c| truthy(Some(c)))
        && !truthy(w.get("fixing"))
        && !truthy(w.get("rebasing"))
    {
        return Some(format!(
            "a review comment by {}, who has no write access, waits for you",
            template(c.get("author"))
        ));
    }
    None
}

/// `fromPr()`: the event's state as its branch's PR says, and what the PR
/// needs Eric for while it is open.
pub fn from_pr(e: &Value, w: &Value, now: f64) -> Option<Value> {
    let branch = s(e, "branch").filter(|b| !b.is_empty())?;
    if s(w, "id") != Some(branch) {
        return None;
    }
    let pr_status = given(w, "state").and_then(|st| s(st, "status"));
    let st = match pr_status {
        Some("merged") => "merged",
        Some("closed") => "closed",
        _ if truthy(w.get("rebasing")) => "rebasing",
        _ if given(w, "fixing")
            .and_then(|f| s(f, "key"))
            .is_some_and(|k| k.starts_with("rebase:")) =>
        {
            "conflict"
        }
        _ => "review",
    };
    let needs_you = if pr_status == Some("open") {
        needs_you_from_pr(w)
    } else {
        None
    };
    let needs_value = needs_you.as_ref().map(|x| json!(x));
    if status(e) == st
        && same(
            given(e, "pr").and_then(|p| p.get("number")),
            w.get("number"),
        )
        && same(e.get("runId"), w.get("runId"))
        && same(e.get("needsYou"), needs_value.as_ref())
    {
        return None;
    }
    let mut next = obj(e);
    next.insert("status".into(), json!(st));
    let mut pr = Map::new();
    if let Some(v) = w.get("number") {
        pr.insert("number".into(), v.clone());
    }
    if let Some(v) = w.get("url") {
        pr.insert("url".into(), v.clone());
    }
    next.insert("pr".into(), Value::Object(pr));
    match w.get("runId") {
        Some(r) => {
            next.insert("runId".into(), r.clone());
        }
        // `runId: undefined`, which JSON.stringify leaves out
        None => {
            next.shift_remove("runId");
        }
    }
    next.shift_remove("reason");
    match needs_value {
        None => {
            next.shift_remove("needsYou");
        }
        Some(v) => {
            next.insert("needsYou".into(), v);
        }
    }
    if matches!(st, "review" | "rebasing" | "conflict") {
        next.shift_remove("endedAt");
    } else if next.get("endedAt").is_none_or(Value::is_null) {
        next.insert("endedAt".into(), num(now));
    }
    Some(Value::Object(next))
}

/// `opensPr()`: whether an event's run opens a PR when it settles ready.
pub fn opens_pr(e: &Value) -> bool {
    match e.get("land") {
        Some(l) => l.as_str() == Some("pr"),
        None => {
            let service = s(e, "service");
            service != Some("forgejo") && service != Some("schedule")
        }
    }
}

/// `fromLanding()`: a committed event follows its landing entry; the
/// newest queue or approval observation wins.
pub fn from_landing(e: &Value, notices: &[Value], entries: &[Value]) -> Option<Value> {
    if status(e) != "ready" {
        return None;
    }
    let branch = s(e, "branch").filter(|b| !b.is_empty())?;
    let entry = entries.iter().find(|x| s(x, "id") == Some(branch));
    let newest = |kind: &str, need_why: bool| -> Option<&Value> {
        let mut found: Vec<&Value> = notices
            .iter()
            .filter(|x| {
                s(x, "entry") == Some(branch)
                    && s(x, "kind") == Some(kind)
                    && (!need_why || truthy(x.get("why")))
            })
            .collect();
        let at = |x: &Value| n(x, "at").unwrap_or(f64::NAN);
        found.sort_by(|a, b| sort_order(at(b) - at(a)));
        found.first().copied()
    };
    let landed = newest("landed", false);
    if entry.and_then(|x| s(x, "state")) == Some("landed") || landed.is_some() {
        let mut next = obj(e);
        next.insert("status".into(), json!("merged"));
        let ended = entry
            .and_then(|x| given(x, "landedAt"))
            .or_else(|| landed.and_then(|x| given(x, "at")))
            .or_else(|| e.get("lastAt"))
            .cloned()
            .unwrap_or(Value::Null);
        next.insert("endedAt".into(), ended);
        next.shift_remove("reason");
        return Some(Value::Object(next));
    }
    let held = newest("held", true);
    let queue_why = entry
        .filter(|x| {
            ["waiting", "judge", "conflict", "red", "moved"].contains(&s(x, "state").unwrap_or(""))
        })
        .and_then(|x| x.get("reason"));
    let queue_wins = queue_why.is_some_and(|q| truthy(Some(q)))
        && held.is_none_or(|h| {
            entry
                .and_then(|x| given(x, "updatedAt"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                >= n(h, "at").unwrap_or(f64::NAN)
        });
    let reason = if queue_wins {
        queue_why
    } else {
        held.and_then(|h| h.get("why"))
    };
    let reason = reason.filter(|r| truthy(Some(r)))?;
    if same(Some(reason), e.get("reason")) {
        return None;
    }
    let mut next = obj(e);
    next.insert("reason".into(), reason.clone());
    Some(Value::Object(next))
}

/// `afterRestart()`: an event whose run the last server held reads as
/// stopped after a restart; one following a flow the new server took back
/// stays as it is.
pub fn after_restart(
    e: &Value,
    run_known: &dyn Fn(&str) -> bool,
    flow_known: &dyn Fn(&str) -> bool,
) -> Option<Value> {
    let flow = s(e, "flowId").filter(|f| !f.is_empty());
    if flow.is_some_and(flow_known) {
        return None;
    }
    let run = s(e, "runId").filter(|r| !r.is_empty());
    let live = matches!(status(e), "working" | "waiting");
    if live && (flow.is_some() || run.is_none_or(|r| !run_known(r))) {
        let mut next = obj(e);
        next.insert("status".into(), json!("stopped"));
        next.insert("reason".into(), json!("a restart cut the run short"));
        return Some(Value::Object(next));
    }
    None
}

/// What a Linear agent session is shown: Linear's activity content types.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentActivity {
    Thought(String),
    Action { action: String, parameter: String },
    Response(String),
    Error(String),
}

impl AgentActivity {
    pub fn to_json(&self) -> Value {
        match self {
            AgentActivity::Thought(b) => json!({ "type": "thought", "body": b }),
            AgentActivity::Action { action, parameter } => {
                json!({ "type": "action", "action": action, "parameter": parameter })
            }
            AgentActivity::Response(b) => json!({ "type": "response", "body": b }),
            AgentActivity::Error(b) => json!({ "type": "error", "body": b }),
        }
    }
}

fn working(parameter: String) -> AgentActivity {
    AgentActivity::Action {
        action: "Working".into(),
        parameter,
    }
}

/// `activityFor()`: the activity an event's move tells its agent session,
/// or None. `prev` is the event before the move.
pub fn activity_for(prev: Option<&Value>, next: &Value) -> Option<AgentActivity> {
    if !truthy(next.get("session")) {
        return None;
    }
    let moved = !same(prev.and_then(|p| p.get("status")), next.get("status"));
    let pr = given(next, "pr").filter(|p| truthy(Some(p))).map_or_else(
        || "the pull request".to_string(),
        |p| {
            format!(
                "[pull request #{}]({})",
                template(p.get("number")),
                template(p.get("url"))
            )
        },
    );
    let summary = s(next, "summary").filter(|x| !x.is_empty());
    let said = |lead: String| match summary {
        Some(sm) => format!("{lead}\n\n{sm}"),
        None => lead,
    };
    let step = s(next, "step").filter(|x| !x.is_empty());
    let reason = given(next, "reason").map(|r| template(Some(r)));
    if !moved {
        let step_moved = !same(prev.and_then(|p| p.get("step")), next.get("step"));
        return (status(next) == "working" && step.is_some() && step_moved)
            .then(|| working(format!("step {}", step.unwrap_or(""))));
    }
    let repo = template(next.get("repoId"));
    Some(match status(next) {
        "queued" => {
            prev?;
            let why = reason.map(|r| format!(": {r}")).unwrap_or_default();
            AgentActivity::Thought(format!("Waiting for a free branch slot in {repo}{why}."))
        }
        "working" => working(match step {
            Some(st) => format!("step {st}"),
            None => format!("{repo}, on a branch of its own"),
        }),
        "waiting" => AgentActivity::Thought(format!(
            "Waiting in canopy: {}.",
            reason.unwrap_or_else(|| "the run asks something".into())
        )),
        "stopped" => {
            let more = if truthy(next.get("branch")) {
                " Write here to carry on from where it stopped, on the same branch."
            } else {
                ""
            };
            AgentActivity::Response(format!(
                "Stopped: {}.{more}",
                reason.unwrap_or_else(|| "the run ended early".into())
            ))
        }
        "failed" => AgentActivity::Error(reason.unwrap_or_else(|| "the run failed".into())),
        "no-fix" => {
            AgentActivity::Response(said("Nothing committed: the run made no change.".into()))
        }
        "ready" => AgentActivity::Thought(
            "Committed on the branch; canopy opens the pull request once its checks pass.".into(),
        ),
        "review" => {
            let from = prev.map(status);
            if from == Some("rebasing") || from == Some("conflict") {
                if let Some(needs) = given(next, "needsYou").map(|v| template(Some(v))) {
                    let mut chars = needs.chars();
                    let first: String = chars
                        .next()
                        .map(|c| c.to_uppercase().collect())
                        .unwrap_or_default();
                    return Some(AgentActivity::Error(format!(
                        "{first}{} ({pr}).",
                        chars.as_str()
                    )));
                }
                return Some(AgentActivity::Response(format!("Rebased and pushed {pr}.")));
            }
            AgentActivity::Response(said(format!("Opened {pr}.")))
        }
        "rebasing" => {
            AgentActivity::Thought(format!("Rebasing the branch: {pr} fell behind its target."))
        }
        "conflict" => working("the rebase's conflicts on the branch".into()),
        "merged" => AgentActivity::Response(format!("Merged {pr}.")),
        "closed" => AgentActivity::Response(format!("Closed {pr} without merging it.")),
        "stalled" => AgentActivity::Error(format!(
            "Stopped: {}.",
            reason.unwrap_or_else(|| "the run went quiet".into())
        )),
        "ignored" => AgentActivity::Response(format!(
            "Not taking this one: {}.",
            reason.unwrap_or_else(|| "the rule passes it over".into())
        )),
        _ => return None,
    })
}

/// `issueNoteFor()`: the comment a labeled Linear, GitHub or Forgejo issue
/// gets when its run ends without a PR, or None. `origin` is canopy's
/// public address, for the way to retry.
pub fn issue_note_for(prev: Option<&Value>, next: &Value, origin: Option<&str>) -> Option<String> {
    let service = s(next, "service").filter(|x| !x.is_empty())?;
    if !["linear", "github", "forgejo"].contains(&service)
        || s(next, "source") == Some("manual")
        || truthy(next.get("session"))
        || same(prev.and_then(|p| p.get("status")), next.get("status"))
    {
        return None;
    }
    let lead = match status(next) {
        "no-fix" => "canopy ran on this issue and committed nothing.".to_string(),
        "failed" => {
            let why =
                given(next, "reason").map_or("the run failed".to_string(), |r| template(Some(r)));
            format!(
                "canopy's run on this issue failed: {}.",
                why.trim_end_matches('.')
            )
        }
        _ => return None,
    };
    let said = match s(next, "summary").filter(|x| !x.is_empty()) {
        Some(sm) if status(next) == "no-fix" => format!("\n\n{sm}"),
        _ => String::new(),
    };
    let retry = origin
        .filter(|o| !o.is_empty())
        .map(|o| {
            format!(
                "\n\nTo try again, use Retry on [canopy's triggers page]({}/?view=triggers).",
                o.trim_end_matches('/')
            )
        })
        .unwrap_or_default();
    Some(format!("{lead}{said}{retry}"))
}

/// `resumable()`: its run stopped, by hand, a restart or the stall
/// watchdog, and its branch is kept.
pub fn resumable(e: &Value) -> bool {
    matches!(status(e), "stopped" | "stalled") && e.get("branch").is_some()
}

/// `retryable()`: it can be started again from scratch, on a new branch.
pub fn retryable(e: &Value) -> bool {
    matches!(status(e), "failed" | "no-fix")
        || (status(e) == "stopped" && e.get("branch").is_none())
}

/// `eventLive()`: the run behind it is still going, or canopy is on its branch.
pub fn event_live(e: &Value) -> bool {
    matches!(status(e), "working" | "waiting" | "rebasing" | "conflict")
}

/// `pruneEvents()`: kept newest first, at most `KEEP_EVENTS`, but never one
/// still going.
pub fn prune_events(events: &[Value]) -> Vec<Value> {
    let mut sorted: Vec<&Value> = events.iter().collect();
    let last = |e: &Value| n(e, "lastAt").unwrap_or(f64::NAN);
    sorted.sort_by(|a, b| sort_order(last(b) - last(a)));
    sorted
        .into_iter()
        .enumerate()
        .filter(|(i, e)| *i < KEEP_EVENTS || status(e) == "queued" || event_live(e))
        .map(|(_, e)| e.clone())
        .collect()
}

/// `SAMPLE_TITLE`: the title a test fire takes when none is typed.
pub fn sample_title(service: &str) -> &'static str {
    match service {
        "linear" | "github" | "forgejo" => "Show the last sync time on the settings page",
        "schedule" => "fired by hand",
        _ => "TypeError: Cannot read properties of undefined (reading 'percent')",
    }
}

/// `n.toString(36)` for a whole number.
fn base36(n: f64) -> String {
    let mut v = n.trunc().abs() as u128;
    if v == 0 {
        return "0".into();
    }
    let mut out = vec![];
    while v > 0 {
        let d = (v % 36) as u32;
        out.push(std::char::from_digit(d, 36).unwrap_or('0'));
        v /= 36;
    }
    if n < 0.0 {
        out.push('-');
    }
    out.iter().rev().collect()
}

/// `sampleIncoming()`: a made-up issue for "try it".
pub fn sample_incoming(title: &str, now: f64, service: &str) -> Incoming {
    let t = cut(js_trim(title), 300);
    Incoming {
        key: format!("manual-{}", base36(now)),
        short: Some("MANUAL".into()),
        title: if t.is_empty() {
            sample_title(service).into()
        } else {
            t
        },
        level: (service == "sentry").then(|| "error".into()),
        detail: vec!["fired by hand from canopy".into()],
        frames: vec![],
        ..Default::default()
    }
}

/* ---------- the spec-converge report (FR-041 plan 2) ---------- */

/// The bundled workflow whose Check step reads SPEC.md against the code.
pub const SPEC_CONVERGE: &str = "spec-converge";

/// A Check step's report read back: how many lines drifted (0 for `drift:
/// none`) and the item lines under the first one.
#[derive(Debug, Clone, PartialEq)]
pub struct DriftReport {
    pub drift: f64,
    pub lines: Vec<String>,
}

static DRIFT_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        "^{}:{JS_S}*({}|[0-9]+){JS_S}*$",
        ascii_ci("drift"),
        ascii_ci("none")
    ))
    .expect("DRIFT_LINE")
});

/// `driftOf()`: the report in a converge event's summary, or None.
pub fn drift_of(summary: Option<&str>) -> Option<DriftReport> {
    let summary = summary.filter(|x| !x.is_empty())?;
    let lines: Vec<&str> = summary.split('\n').map(js_trim).collect();
    let at = lines.iter().position(|l| DRIFT_LINE.is_match(l))?;
    let word = DRIFT_LINE
        .captures(lines[at])
        .and_then(|c| c.get(1))
        .map_or("none".to_string(), |m| m.as_str().to_lowercase());
    Some(DriftReport {
        drift: if word == "none" {
            0.0
        } else {
            word.parse().unwrap_or(f64::NAN)
        },
        lines: lines[at + 1..]
            .iter()
            .filter(|l| !l.is_empty())
            .map(|l| l.to_string())
            .collect(),
    })
}

/// `driftReports()`: the newest report per repo, by `repoId`, in the order
/// the TypeScript's Map holds them.
pub fn drift_reports(events: &[Value]) -> Vec<(String, Value, DriftReport)> {
    let mut sorted: Vec<&Value> = events
        .iter()
        .filter(|e| s(e, "workflow") == Some(SPEC_CONVERGE))
        .collect();
    let at = |e: &Value, k: &str| n(e, k).unwrap_or(f64::NAN);
    sorted.sort_by(|a, b| {
        // `b.firstAt - a.firstAt || b.lastAt - a.lastAt`: 0 and NaN fall through
        let d = at(b, "firstAt") - at(a, "firstAt");
        let d = if d == 0.0 || d.is_nan() {
            at(b, "lastAt") - at(a, "lastAt")
        } else {
            d
        };
        sort_order(d)
    });
    let mut out: Vec<(String, Value, DriftReport)> = vec![];
    for e in sorted {
        let repo = s(e, "repoId").unwrap_or("").to_string();
        if out.iter().any(|(r, _, _)| *r == repo) {
            continue;
        }
        if let Some(report) = drift_of(s(e, "summary")) {
            out.push((repo, e.clone(), report));
        }
    }
    out
}

/// `fixWord()`: where a converge event's fix stands, from its state.
pub fn fix_word(e: &Value) -> String {
    match status(e) {
        "merged" => "fix landed".into(),
        "ready" => "fix waiting to land".into(),
        "review" => match given(e, "pr").filter(|p| truthy(Some(p))) {
            Some(p) => format!("fix in PR #{}", template(p.get("number"))),
            None => "fix in review".into(),
        },
        "rebasing" | "conflict" => "fix rebasing".into(),
        "queued" | "working" | "waiting" => "fix in progress".into(),
        "stopped" | "stalled" => "fix stopped".into(),
        "failed" => "fix failed".into(),
        "no-fix" => "no fix made".into(),
        "closed" => "fix's PR closed".into(),
        "ignored" => "ignored".into(),
        // every status is named above; JavaScript would return undefined
        _ => "undefined".into(),
    }
}

/// `driftStale()`: drift that no fix has landed for yet.
pub fn drift_stale(event: &Value, report: &DriftReport) -> bool {
    report.drift > 0.0 && status(event) != "merged"
}

/// `driftWords()`: "none", or the count and where the fix stands.
pub fn drift_words(event: &Value, report: &DriftReport) -> String {
    if report.drift == 0.0 {
        "none".into()
    } else {
        format!("{}, {}", number_string(report.drift), fix_word(event))
    }
}

/* ---------- the schedule source (FR-041) ---------- */

pub const SCHEDULE_CATCH_UP: f64 = 60.0 * 60.0 * 1000.0;
pub const SKIPS_KEPT: usize = 20;

/// `fireMinute()`
pub fn fire_minute(at: f64) -> f64 {
    (at / 60_000.0).floor() * 60_000.0
}

/// `scheduleKey()`: the repo's key and the fire's minute.
pub fn schedule_key(repo_key: &str, at: f64) -> String {
    format!(
        "{repo_key}@{}",
        iso_string(fire_minute(at)).unwrap_or_else(|| "Invalid Date".into())
    )
}

/// `lastFire()`: the newest schedule event's creation time for a rule.
pub fn last_fire(rule: &str, events: &[Value]) -> Option<f64> {
    let mut latest: Option<f64> = None;
    for e in events {
        if s(e, "rule") == Some(rule)
            && s(e, "service") == Some("schedule")
            && let Some(at) = n(e, "firstAt").filter(|t| t.is_finite())
        {
            latest = Some(latest.map_or(at, |l| l.max(at)));
        }
    }
    latest
}

/// `nextFireOf()` in the zone given.
pub fn next_fire_of(rule: &TriggerRule, last: f64, tz: &TimeZone) -> Option<f64> {
    if rule.source != "schedule" || !last.is_finite() {
        return None;
    }
    let cron = parse_cron(rule.cron.as_deref().filter(|c| !c.is_empty())?).ok()?;
    next_fire_in(&cron, last, tz)
}

fn errored(repo: &Repo) -> bool {
    repo.error.as_deref().is_some_and(|e| !e.is_empty())
}

/// `takesRepo()`: every wildcard filter holds; an unreadable repo never
/// qualifies.
pub fn takes_repo(rule: &TriggerRule, repo: &Repo) -> bool {
    if errored(repo) {
        return false;
    }
    rule.only.iter().all(|only| match only.as_str() {
        "spec-adopted" => repo
            .spec
            .as_ref()
            .is_some_and(|s| *s != SpecState::NotAdopted),
        "dirty" => check_when(repo, "dirty").is_ok(),
        "unpushed" => check_when(repo, "unpushed").is_ok(),
        "clean" => check_when(repo, "dirty").is_err(),
        _ => true,
    })
}

/// `isSeedRepoId()` (core/sprout.ts): a repo under the incubator's seeds.
pub fn is_seed_repo_id(id: &str) -> bool {
    id.starts_with("_incubator/")
}

/// `scheduleRepos()`: the local repos a schedule rule fires on.
pub fn schedule_repos(rule: &TriggerRule, repos: &[Repo]) -> Vec<Repo> {
    let local = repos.iter().filter(|r| {
        r.host.as_deref().is_none_or(str::is_empty)
            && !truthy(r.forge.as_ref())
            && !is_seed_repo_id(&r.id)
            && !errored(r)
    });
    if rule.repo == "*" {
        local.filter(|r| takes_repo(rule, r)).cloned().collect()
    } else {
        local
            .filter(|r| r.id == rule.repo || r.path == rule.repo)
            .cloned()
            .collect()
    }
}

/// `scheduleBusy()`: the rule's newest event on the repo is still going.
pub fn schedule_busy(events: &[Value], rule: &str, repo_id: &str) -> bool {
    let mut latest: Option<&Value> = None;
    for e in events {
        if s(e, "rule") == Some(rule)
            && s(e, "repoId") == Some(repo_id)
            && latest.is_none_or(|l| {
                n(e, "lastAt").unwrap_or(f64::NAN) > n(l, "lastAt").unwrap_or(f64::NAN)
            })
        {
            latest = Some(e);
        }
    }
    latest.is_some_and(|l| ["queued", "working", "waiting", "ready", "review"].contains(&status(l)))
}

/// The hub's schedule clock: when it began keeping, and each rule's mark.
pub struct ScheduleClock<'a> {
    pub since: f64,
    pub marks: &'a HashMap<String, f64>,
}

/// One rule's due slot.
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduleFire {
    pub rule: TriggerRule,
    pub at: f64,
    pub repos: Vec<Repo>,
    pub skipped: Vec<ScheduleSkip>,
    pub waits: Option<f64>,
}

/// `dueRules()`: one due slot per rule; the hub records a mark even when
/// it starts nothing.
pub fn due_rules(
    rules: &[TriggerRule],
    events: &[Value],
    now: f64,
    repos: &[Repo],
    clock: &ScheduleClock,
    tz: &TimeZone,
) -> Vec<ScheduleFire> {
    let mut fires = vec![];
    for rule in rules.iter().filter(|r| r.source == "schedule") {
        let event_at = last_fire(&rule.name, events);
        let mark = clock.marks.get(&rule.name).copied();
        if event_at.is_none() && mark.is_none() {
            continue;
        }
        let last = event_at
            .unwrap_or(f64::NEG_INFINITY)
            .max(mark.unwrap_or(f64::NEG_INFINITY));
        let Some(next) = next_fire_of(rule, last, tz) else {
            continue;
        };
        if next > now {
            continue;
        }
        let mut at = next;
        if next < clock.since {
            at = fire_minute(now);
            if let Some(upcoming) = next_fire_of(rule, now, tz)
                && upcoming - now < SCHEDULE_CATCH_UP
            {
                fires.push(ScheduleFire {
                    rule: rule.clone(),
                    at,
                    repos: vec![],
                    skipped: vec![],
                    waits: Some(upcoming),
                });
                continue;
            }
        }
        let matching = schedule_repos(rule, repos);
        let mut skipped = vec![];
        let mut free = vec![];
        for repo in &matching {
            if schedule_busy(events, &rule.name, &repo.id) {
                skipped.push(ScheduleSkip {
                    repo: repo.name.clone(),
                    why: "last run still going".into(),
                    at,
                });
            } else {
                free.push(repo.clone());
            }
        }
        if rule.repo != "*" && matching.is_empty() {
            skipped.push(ScheduleSkip {
                repo: rule.repo.clone(),
                why: format!("no repo {} in the tree", rule.repo),
                at,
            });
        }
        fires.push(ScheduleFire {
            rule: rule.clone(),
            at,
            repos: free,
            skipped,
            waits: None,
        });
    }
    fires
}

/// `scheduleNote()`
pub fn schedule_note(rule: &TriggerRule, repo_name: &str, at: f64) -> String {
    format!(
        "{} on {repo_name}: scheduled by canopy's {} rule ({}) for {}. No outside issue came in; work from the repository as it is.",
        rule.workflow,
        rule.name,
        rule.cron.as_deref().unwrap_or(""),
        iso_string(fire_minute(at)).unwrap_or_else(|| "Invalid Date".into())
    )
}

/// `scheduleEvent()`: a queued event for one repo of a schedule fire; its
/// day is `at`'s local date in `tz`.
pub fn schedule_event(
    rule: &TriggerRule,
    repo: &Repo,
    repo_key: &str,
    at: f64,
    now: f64,
    source: &str,
    tz: &TimeZone,
) -> Value {
    let day = jiff::Timestamp::from_millisecond(at.floor() as i64)
        .map(|t| {
            let z = t.to_zoned_datetime(tz.clone());
            format!("{}-{:02}-{:02}", z.year(), z.month(), z.day())
        })
        .unwrap_or_else(|_| "NaN-NaN-NaN".into());
    let mut m = Map::new();
    m.insert("id".into(), json!(event_id()));
    m.insert("rule".into(), json!(rule.name));
    m.insert("source".into(), json!(source));
    m.insert("service".into(), json!("schedule"));
    m.insert("key".into(), json!(schedule_key(repo_key, at)));
    m.insert("short".into(), json!(day));
    m.insert(
        "title".into(),
        json!(format!("{} on {}, {day}", rule.workflow, repo.name)),
    );
    m.insert("note".into(), json!(schedule_note(rule, &repo.name, at)));
    m.insert("repoId".into(), json!(repo.id));
    m.insert("workflow".into(), json!(rule.workflow));
    m.insert("land".into(), json!(rule.land));
    m.insert("status".into(), json!("queued"));
    m.insert("count".into(), json!(1));
    m.insert("firstAt".into(), num(now));
    m.insert("lastAt".into(), num(now));
    Value::Object(m)
}

#[cfg(test)]
mod tests;
