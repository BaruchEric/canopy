//! Web Push model (`src/core/push.ts`, FR-042): "needs you" snapshot,
//! transitions, burst guard, presence hold, bounded payloads, and
//! subscription list management.

use crate::js::{encode_uri_component, slice_units};
use crate::pathx::{js_len, js_trim};
use crate::people::OWNER_ID;
use crate::webpush::{PushOutcome, PushUrgency};
use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::LazyLock;

/// The most devices one person can have push on.
pub const PUSH_SUBS: usize = 20;
pub const PUSH_FAILS: u64 = 3;
pub const PUSH_DEBOUNCE: u64 = 2_000;
pub const PUSH_PRESENT_HOLD: i64 = 90_000;
pub const PUSH_PRESENT_WINDOW: i64 = 120_000;
pub const PUSH_SOON: i64 = 120_000;
pub const PUSH_QUIET: i64 = 10_000;
pub const PUSH_BYTES: usize = 3072;
pub const PUSH_TTL: u64 = 3600;
const LINE_MAX: usize = 160;

static WS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
static SAFE_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9_-]{0,63}$").unwrap());
static CLIENT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{16}$").unwrap());
static B64URL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]+$").unwrap());
static FCM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_:-]{20,1024}$").unwrap());
static PAGE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{32}$").unwrap());
static HTTPS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^https://\S{1,2048}$").unwrap());

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushNote {
    pub key: String,
    pub title: String,
    pub body: String,
    pub url: String,
    pub urgency: PushUrgency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<i64>,
}

pub type PushSnapshot = IndexMap<String, PushNote>;

/// Snapshot inputs in JSON-record form (the same shapes the server hubs emit).
pub struct PushInput<'a> {
    pub asks: &'a [Value],
    pub runs: &'a [Value],
    pub flows: &'a [Value],
    pub landing: &'a [Value],
    pub notices: &'a [Value],
    pub prs: &'a [Value],
    pub triggers: &'a [Value],
    pub ranger: Option<&'a Value>,
    pub name_of: &'a dyn Fn(&str) -> String,
}

pub fn line(s: &str) -> String {
    let one = js_trim(&WS_RE.replace_all(s, " ")).to_string();
    if js_len(&one) > LINE_MAX {
        format!("{}…", slice_units(&one, 0, Some(LINE_MAX - 1)))
    } else {
        one
    }
}

pub fn trigger_needs_you(event: &Value) -> bool {
    if event.get("needsYou").is_some_and(|v| !v.is_null()) {
        return true;
    }
    matches!(
        event.get("status").and_then(Value::as_str),
        Some("waiting" | "stopped" | "failed" | "ready" | "closed" | "stalled")
    )
}

fn trigger_word(status: &str) -> &str {
    match status {
        "waiting" => "asking",
        "stopped" => "stopped",
        "failed" => "failed",
        "ready" => "committed, no PR",
        "closed" => "PR closed",
        "stalled" => "stalled",
        other => other,
    }
}

pub fn pr_red_no_fix(pr: &Value) -> bool {
    let Some(state) = pr.get("state").and_then(Value::as_object) else {
        return false;
    };
    if state.get("status").and_then(Value::as_str) != Some("open") {
        return false;
    }
    if pr.get("fixing").is_some_and(|v| !v.is_null()) {
        return false;
    }
    let has_fail = state
        .get("checks")
        .and_then(Value::as_array)
        .is_some_and(|checks| {
            checks
                .iter()
                .any(|c| c.get("state").and_then(Value::as_str) == Some("fail"))
        });
    if !has_fail {
        return false;
    }
    let auto_fix = pr.get("autoFix").and_then(Value::as_bool).unwrap_or(false);
    !auto_fix || pr.get("gaveUp").is_some_and(|v| !v.is_null())
}

fn repo_url(repo_id: &str) -> String {
    format!("/?repo={}", encode_uri_component(repo_id))
}

fn permission_line(tool: &str, description: Option<&str>) -> String {
    if let Some(d) = description.filter(|s| !s.is_empty()) {
        return d.to_string();
    }
    let known = match tool {
        "Bash" => Some("run a command"),
        "Read" => Some("read a file"),
        "Edit" | "MultiEdit" => Some("change a file"),
        "Write" => Some("write a file"),
        "NotebookEdit" => Some("change a notebook"),
        "Network" => Some("reach the network"),
        "Permissions" => Some("widen its permissions"),
        _ => None,
    };
    if let Some(words) = known {
        return format!("permission to {words}");
    }
    if SAFE_NAME_RE.is_match(tool) {
        format!("permission to use {tool}")
    } else {
        "a permission".into()
    }
}

fn prompt_line(run: &Value) -> String {
    let Some(p) = run.get("prompt").and_then(Value::as_object) else {
        return "waiting for you".into();
    };
    match p.get("kind").and_then(Value::as_str) {
        Some("permission") => permission_line(
            p.get("tool").and_then(Value::as_str).unwrap_or(""),
            p.get("description").and_then(Value::as_str),
        ),
        Some("proposal") => "plan to approve".into(),
        _ => {
            let q = p
                .get("questions")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|item| item.get("question"))
                .and_then(Value::as_str)
                .unwrap_or("a question");
            format!("question: {q}")
        }
    }
}

fn failed_line(action: &str) -> String {
    if SAFE_NAME_RE.is_match(action) {
        format!("{action} failed")
    } else {
        "the run failed".into()
    }
}

fn sent_back(entry: &Value) -> bool {
    matches!(
        entry.get("state").and_then(Value::as_str),
        Some("red" | "conflict" | "stopped")
    )
}

fn str_at<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn non_empty<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    str_at(v, key).filter(|s| !s.is_empty())
}

pub fn push_snapshot(input: &PushInput<'_>) -> PushSnapshot {
    let mut out = PushSnapshot::new();
    let named = |repo_id: Option<&str>, fallback: &str| -> String {
        if let Some(id) = repo_id.filter(|s| !s.is_empty()) {
            let name = (input.name_of)(id);
            if !name.is_empty() {
                return name;
            }
        }
        fallback.to_string()
    };

    for a in input.asks {
        if str_at(a, "state") != Some("open") {
            continue;
        }
        let id = str_at(a, "id").unwrap_or("");
        let key = format!("inbox:ask:{id}");
        let who = non_empty(a, "agent")
            .or_else(|| non_empty(a, "handle"))
            .unwrap_or("an agent");
        let title_text = line(str_at(a, "title").unwrap_or(""));
        let body = if title_text.is_empty() {
            "an ask".into()
        } else {
            title_text
        };
        out.insert(
            key.clone(),
            PushNote {
                key,
                title: format!("Waiting on you · {who}"),
                body,
                url: format!("/?view=agents&ask={}", encode_uri_component(id)),
                urgency: PushUrgency::High,
                until: a.get("waitUntil").and_then(Value::as_f64).map(|n| n as i64),
            },
        );
    }

    for r in input.runs {
        if r.get("kept").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let id = str_at(r, "id").unwrap_or("");
        let repo_id = str_at(r, "repoId").unwrap_or("");
        let status = str_at(r, "status").unwrap_or("");
        if status == "waiting" && r.get("prompt").is_some_and(|p| !p.is_null()) {
            let key = format!("inbox:run:{id}");
            out.insert(
                key.clone(),
                PushNote {
                    key,
                    title: format!("Waiting on you · {}", named(Some(repo_id), "a run")),
                    body: line(&prompt_line(r)),
                    url: repo_url(repo_id),
                    urgency: PushUrgency::Normal,
                    until: None,
                },
            );
        } else if status == "failed" {
            let key = format!("failed:run:{id}");
            out.insert(
                key.clone(),
                PushNote {
                    key,
                    title: format!("Failed · {}", named(Some(repo_id), "a run")),
                    body: failed_line(str_at(r, "action").unwrap_or("")),
                    url: repo_url(repo_id),
                    urgency: PushUrgency::Normal,
                    until: None,
                },
            );
        }
    }

    for f in input.flows {
        if str_at(f, "status") != Some("gated") {
            continue;
        }
        let id = str_at(f, "id").unwrap_or("");
        let repo_id = str_at(f, "repoId").unwrap_or("");
        let workflow = str_at(f, "workflow").unwrap_or("");
        let current = f.get("current").and_then(Value::as_u64).unwrap_or(0) as usize;
        let step_name = f
            .get("steps")
            .and_then(Value::as_array)
            .and_then(|steps| steps.get(current))
            .and_then(|step| str_at(step, "name"));
        let suffix = step_name
            .map(|n| format!(" after \"{n}\""))
            .unwrap_or_default();
        let key = format!("inbox:flow:{id}");
        out.insert(
            key.clone(),
            PushNote {
                key,
                title: format!("Waiting on you · {}", named(Some(repo_id), "a workflow")),
                body: line(&format!("{workflow} waits at a gate{suffix}")),
                url: repo_url(repo_id),
                urgency: PushUrgency::Normal,
                until: None,
            },
        );
    }

    for e in input.landing {
        if !sent_back(e) {
            continue;
        }
        let id = str_at(e, "id").unwrap_or("");
        let repo_id = str_at(e, "repoId").unwrap_or("");
        let branch = str_at(e, "branch").unwrap_or("");
        let detail = non_empty(e, "reason")
            .or_else(|| non_empty(e, "gate"))
            .or_else(|| str_at(e, "state"))
            .unwrap_or("");
        let key = format!("landing:{id}");
        out.insert(
            key.clone(),
            PushNote {
                key,
                title: format!("Sent back · {}", named(Some(repo_id), "a branch")),
                body: line(&format!("{branch}: {detail}")),
                url: repo_url(repo_id),
                urgency: PushUrgency::Normal,
                until: None,
            },
        );
    }

    for n in input.notices {
        if str_at(n, "kind") != Some("held") {
            continue;
        }
        let entry_id = str_at(n, "entry").unwrap_or("");
        let repo_id = str_at(n, "repoId").unwrap_or("");
        let branch = str_at(n, "branch").unwrap_or("");
        let why = non_empty(n, "why").unwrap_or("held for you");
        let key = format!("landing:held:{entry_id}");
        out.insert(
            key.clone(),
            PushNote {
                key,
                title: format!("Held · {}", named(Some(repo_id), "a branch")),
                body: line(&format!("{branch}: {why}")),
                url: repo_url(repo_id),
                urgency: PushUrgency::Normal,
                until: None,
            },
        );
    }

    for pr in input.prs {
        if pr.get("swept").is_some_and(|v| !v.is_null()) {
            continue;
        }
        let Some(state) = pr.get("state").and_then(Value::as_object) else {
            continue;
        };
        if state.get("status").and_then(Value::as_str) != Some("open") {
            continue;
        }
        let red = pr_red_no_fix(pr);
        let held = pr.get("approve").is_some_and(|v| !v.is_null());
        if !red && !held {
            continue;
        }
        let id = str_at(pr, "id").unwrap_or("");
        let repo_id = str_at(pr, "repoId").unwrap_or("");
        let slug = str_at(pr, "slug").unwrap_or("");
        let number = pr.get("number").and_then(Value::as_i64).unwrap_or(0);
        let body = if red {
            let names: Vec<&str> = state
                .get("checks")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|c| str_at(c, "state") == Some("fail"))
                .filter_map(|c| str_at(c, "name"))
                .collect();
            let tail = match pr.get("gaveUp").filter(|v| !v.is_null()) {
                Some(g) => format!("auto-fix gave up: {}", g.as_str().unwrap_or("")),
                None => "auto-fix is off".into(),
            };
            format!("{} failed; {tail}", names.join(", "))
        } else {
            let why = pr
                .get("approve")
                .and_then(|a| str_at(a, "why"))
                .unwrap_or("");
            format!("waits for your approval: {why}")
        };
        let key = format!("pr:{id}");
        out.insert(
            key.clone(),
            PushNote {
                key,
                title: format!("PR #{number} · {}", named(Some(repo_id), slug)),
                body: line(&body),
                url: repo_url(repo_id),
                urgency: PushUrgency::Normal,
                until: None,
            },
        );
    }

    for e in input.triggers {
        if !trigger_needs_you(e) {
            continue;
        }
        let id = str_at(e, "id").unwrap_or("");
        let rule = str_at(e, "rule").unwrap_or("");
        let status = str_at(e, "status").unwrap_or("");
        let what = str_at(e, "needsYou")
            .or_else(|| str_at(e, "reason"))
            .unwrap_or_else(|| trigger_word(status));
        let label = str_at(e, "short")
            .or_else(|| str_at(e, "title"))
            .unwrap_or("");
        let key = format!("trigger:{id}");
        out.insert(
            key.clone(),
            PushNote {
                key,
                title: format!("Needs you · {rule}"),
                body: line(&format!("{label}: {what}")),
                url: "/?view=triggers".into(),
                urgency: PushUrgency::Normal,
                until: None,
            },
        );
    }

    if let Some(ranger) = input.ranger
        && str_at(ranger, "state") == Some("gave-up")
    {
        let backend = str_at(ranger, "backend").unwrap_or("");
        let why = str_at(ranger, "why").unwrap_or("it exited too often");
        let key = format!("ranger:{backend}");
        out.insert(
            key.clone(),
            PushNote {
                key,
                title: "ranger gave up".into(),
                body: line(why),
                url: "/".into(),
                urgency: PushUrgency::Normal,
                until: None,
            },
        );
    }

    out
}

pub fn push_transitions(prev: &PushSnapshot, next: &PushSnapshot) -> Vec<PushNote> {
    next.iter()
        .filter(|(k, _)| !prev.contains_key(*k))
        .map(|(_, note)| note.clone())
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushGuard {
    pub snap: PushSnapshot,
    pub epoch: u64,
    pub quiet_until: i64,
}

pub fn push_guard(
    prev: Option<&PushGuard>,
    snap: PushSnapshot,
    epoch: u64,
    now: i64,
    quiet: i64,
) -> (PushGuard, Vec<PushNote>) {
    let Some(prev) = prev.filter(|p| p.epoch == epoch) else {
        return (
            PushGuard {
                snap,
                epoch,
                quiet_until: now + quiet,
            },
            Vec::new(),
        );
    };
    let notes = if now < prev.quiet_until {
        Vec::new()
    } else {
        push_transitions(&prev.snap, &snap)
    };
    (
        PushGuard {
            snap,
            epoch: prev.epoch,
            quiet_until: prev.quiet_until,
        },
        notes,
    )
}

pub fn push_due(until: Option<i64>, present: bool, now: i64, hold: i64) -> i64 {
    if !present {
        return now;
    }
    if let Some(u) = until
        && u - now < PUSH_SOON
    {
        return now;
    }
    now + hold
}

pub fn push_payload(note: &PushNote, count: usize, cap: usize) -> String {
    let mut body = note.body.clone();
    let make = |b: &str| {
        json!({
            "key": note.key,
            "title": note.title,
            "body": b,
            "url": note.url,
            "count": count,
        })
        .to_string()
    };
    let mut text = make(&body);
    while text.len() > cap && !body.is_empty() {
        let units = js_len(&body);
        let drop = (text.len() - cap).div_ceil(2) + 1;
        let next_units = units.saturating_sub(drop);
        body = slice_units(&body, 0, Some(next_units));
        text = make(&body);
    }
    text
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushKeys {
    pub p256dh: String,
    pub auth: String,
}

/// The Android app on one phone: its FCM token, and the id the phone made for this backend's
/// page. The phone keeps which backend an id stands for, so no address goes through Google,
/// and it drops a push whose id it no longer knows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FcmTarget {
    pub token: String,
    pub page: String,
}

/// Where a push goes: a browser's push service, or the Android app through FCM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PushTo {
    Web { endpoint: String, keys: PushKeys },
    Phone { fcm: FcmTarget },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushSubscription {
    pub client: String,
    /// Its fields sit beside the others in the file, so an entry from before phones reads as
    /// it is.
    #[serde(flatten)]
    pub to: PushTo,
    pub device: String,
    pub backend: String,
    pub created_at: i64,
    pub used_at: i64,
    pub failures: u64,
    /// Whose device it is. An entry from before people were kept has none and is the owner's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
    /// The sign-in that made it, by its caller id: the entry goes when that ends. None for
    /// the loopback page, which signs in with nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

impl PushSubscription {
    pub fn person(&self) -> &str {
        self.person.as_deref().unwrap_or(OWNER_ID)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushEntryView {
    pub client: String,
    pub person: String,
    pub device: String,
    pub backend: String,
    pub created_at: i64,
    pub used_at: i64,
    pub failures: u64,
    pub stale: bool,
}

pub fn is_stale(s: &PushSubscription) -> bool {
    s.failures >= PUSH_FAILS
}

pub fn entry_view(s: &PushSubscription) -> PushEntryView {
    PushEntryView {
        client: s.client.clone(),
        person: s.person().to_string(),
        device: s.device.clone(),
        backend: s.backend.clone(),
        created_at: s.created_at,
        used_at: s.used_at,
        failures: s.failures,
        stale: is_stale(s),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscribeBody {
    pub client: String,
    pub to: PushTo,
    pub device: String,
    pub replace: bool,
}

pub fn parse_subscribe(b: &Value) -> Result<SubscribeBody, String> {
    let Some(o) = b.as_object() else {
        return Err(
            "a subscription is {subscription: {endpoint, keys: {p256dh, auth}} or {fcm: {token, page}}, client, device}"
                .into(),
        );
    };
    let Some(client) = o
        .get("client")
        .and_then(Value::as_str)
        .filter(|c| CLIENT_RE.is_match(c))
    else {
        return Err("client must be this browser's 16-hex id".into());
    };
    let Some(sub) = o.get("subscription").and_then(Value::as_object) else {
        return Err("subscription must be the browser's PushSubscription".into());
    };
    let device = o
        .get("device")
        .and_then(Value::as_str)
        .map(|d| slice_units(js_trim(d), 0, Some(60)))
        .unwrap_or_default();
    let replace = o.get("replace").and_then(Value::as_bool) == Some(true);
    if let Some(fcm) = sub.get("fcm") {
        let field = |name: &str, re: &Regex| {
            fcm.get(name)
                .and_then(Value::as_str)
                .filter(|v| re.is_match(v))
                .map(str::to_string)
        };
        let (Some(token), Some(page)) = (field("token", &FCM_RE), field("page", &PAGE_RE)) else {
            return Err("a phone's subscription is an FCM token and the page's id".into());
        };
        return Ok(SubscribeBody {
            client: client.to_string(),
            to: PushTo::Phone {
                fcm: FcmTarget { token, page },
            },
            device,
            replace,
        });
    }
    let Some(endpoint) = sub
        .get("endpoint")
        .and_then(Value::as_str)
        .filter(|e| HTTPS_RE.is_match(e))
    else {
        return Err("the subscription's endpoint must be an https URL".into());
    };
    let Some(keys) = sub.get("keys").and_then(Value::as_object) else {
        return Err("the subscription has no keys".into());
    };
    let Some(p256dh) = keys
        .get("p256dh")
        .and_then(Value::as_str)
        .filter(|k| B64URL_RE.is_match(k))
    else {
        return Err("the subscription's keys must be base64url p256dh and auth".into());
    };
    let Some(auth) = keys
        .get("auth")
        .and_then(Value::as_str)
        .filter(|k| B64URL_RE.is_match(k))
    else {
        return Err("the subscription's keys must be base64url p256dh and auth".into());
    };
    Ok(SubscribeBody {
        client: client.to_string(),
        to: PushTo::Web {
            endpoint: endpoint.to_string(),
            keys: PushKeys {
                p256dh: p256dh.to_string(),
                auth: auth.to_string(),
            },
        },
        device,
        replace,
    })
}

/// The list with `entry` in it. It takes the place of the same person's older entry for that
/// browser, and of anyone's that goes to the same device, so a second person who signs in
/// there takes it over. Past the cap the same person's oldest goes, never another's.
pub fn with_subscription(
    list: &[PushSubscription],
    entry: PushSubscription,
    cap: usize,
) -> Vec<PushSubscription> {
    let mut kept: Vec<PushSubscription> = list
        .iter()
        .filter(|s| s.to != entry.to && (s.client != entry.client || s.person() != entry.person()))
        .cloned()
        .collect();
    let person = entry.person().to_string();
    kept.push(entry);
    loop {
        let theirs = kept
            .iter()
            .enumerate()
            .filter(|(_, s)| s.person() == person);
        if theirs.clone().count() <= cap {
            return kept;
        }
        if let Some((oldest, _)) = theirs.min_by_key(|(_, s)| s.used_at) {
            kept.remove(oldest);
        }
    }
}

pub fn after_send(
    list: &[PushSubscription],
    to: &PushTo,
    outcome: PushOutcome,
    now: i64,
) -> Vec<PushSubscription> {
    if outcome == PushOutcome::Gone {
        return list.iter().filter(|s| s.to != *to).cloned().collect();
    }
    list.iter()
        .map(|s| {
            if s.to != *to {
                return s.clone();
            }
            let mut next = s.clone();
            match outcome {
                PushOutcome::Sent => {
                    next.failures = 0;
                    next.used_at = now;
                }
                PushOutcome::Failed => {
                    next.failures += 1;
                }
                PushOutcome::Retry | PushOutcome::TooBig | PushOutcome::Gone => {}
            }
            next
        })
        .collect()
}

pub fn test_note() -> PushNote {
    PushNote {
        key: "test".into(),
        title: "canopy".into(),
        body: "A test push. The page is closed and you still heard this.".into(),
        url: "/".into(),
        urgency: PushUrgency::Normal,
        until: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name_of(id: &str) -> String {
        match id {
            "r1" => "ripe".into(),
            "r2" => "tally".into(),
            _ => String::new(),
        }
    }

    fn ask_v() -> Value {
        json!({
            "id": "a1", "agent": "claude", "handle": "mac", "node": "mac",
            "kind": "permission", "tool": "Bash", "title": "run bun test",
            "detail": "bun test", "route": "remote", "waitUntil": 10_000_000,
            "state": "open", "createdAt": 1
        })
    }

    fn pr_v() -> Value {
        json!({
            "id": "b3", "runId": "run3", "repoId": "r2", "repoPath": "/r2",
            "branch": "canopy/z", "target": "main", "dir": "/w3", "note": "",
            "slug": "eric/tally", "remote": "origin", "number": 7,
            "url": "https://github.com/eric/tally/pull/7", "openedAt": 1, "updatedAt": 1,
            "autoFix": false, "autoMerge": false, "pushed": "abc", "attempts": {},
            "seenComment": 0,
            "state": { "number": 7, "url": "", "status": "open", "draft": false,
                       "additions": 1, "deletions": 1, "files": 1, "head": "abc",
                       "mergeable": "MERGEABLE", "mergeState": "CLEAN", "review": "none",
                       "checks": [{ "name": "ci", "state": "fail" }] }
        })
    }

    #[test]
    fn push_snapshot_keys_titles_sanitization_and_redaction_match_bun() {
        let asks = vec![
            ask_v(),
            json!({ "id": "a2", "agent": "claude", "state": "answered", "title": "done" }),
        ];
        let runs = vec![
            json!({
                "id": "run1", "repoId": "r1", "action": "build", "status": "waiting",
                "prompt": { "id": "p", "kind": "permission", "tool": "Bash", "title": "rm -rf dist", "detail": "rm -rf dist", "description": "clear the build output" }
            }),
            json!({ "id": "run2", "repoId": "r1", "action": "build", "status": "failed", "error": "exit 1" }),
            json!({ "id": "run9", "repoId": "r1", "action": "build", "status": "failed", "kept": true }),
        ];
        let flows = vec![json!({
            "id": "f1", "repoId": "r2", "workflow": "ship", "status": "gated",
            "steps": [{ "name": "build", "status": "passed" }], "current": 0
        })];
        let landing = vec![
            json!({ "id": "b1", "repoId": "r1", "branch": "canopy/x", "state": "red", "gate": "typecheck" }),
            json!({ "id": "b9", "repoId": "r1", "branch": "canopy/q", "state": "queued" }),
        ];
        let notices = vec![
            json!({ "id": "n1", "entry": "b2", "repoId": "r1", "branch": "canopy/y", "kind": "held", "why": "review.json holds src/server" }),
            json!({ "id": "n2", "entry": "b8", "repoId": "r1", "branch": "canopy/w", "kind": "landed" }),
        ];
        let prs = vec![pr_v()];
        let triggers = vec![json!({
            "id": "t1", "rule": "sentry-prod", "short": "PROJ-1A", "title": "TypeError",
            "status": "failed", "reason": "the run failed"
        })];
        let ranger = json!({ "state": "gave-up", "backend": "mini", "why": "it exited too often" });
        let snap = push_snapshot(&PushInput {
            asks: &asks,
            runs: &runs,
            flows: &flows,
            landing: &landing,
            notices: &notices,
            prs: &prs,
            triggers: &triggers,
            ranger: Some(&ranger),
            name_of: &name_of,
        });
        let mut keys: Vec<&String> = snap.keys().collect();
        keys.sort();
        assert_eq!(
            keys,
            vec![
                "failed:run:run2",
                "inbox:ask:a1",
                "inbox:flow:f1",
                "inbox:run:run1",
                "landing:b1",
                "landing:held:b2",
                "pr:b3",
                "ranger:mini",
                "trigger:t1",
            ]
        );
        assert_eq!(snap["inbox:ask:a1"].title, "Waiting on you · claude");
        assert_eq!(snap["inbox:ask:a1"].urgency, PushUrgency::High);
        assert_eq!(snap["inbox:ask:a1"].until, Some(10_000_000));
        assert_eq!(snap["inbox:run:run1"].body, "clear the build output");
        assert_eq!(snap["failed:run:run2"].body, "build failed");
        assert!(!serde_json::to_string(&snap).unwrap().contains("exit 1"));
        assert_eq!(
            snap["inbox:flow:f1"].body,
            "ship waits at a gate after \"build\""
        );
        assert_eq!(snap["landing:b1"].body, "canopy/x: typecheck");
        assert_eq!(snap["pr:b3"].body, "ci failed; auto-fix is off");
        assert_eq!(snap["trigger:t1"].body, "PROJ-1A: the run failed");
        assert_eq!(snap["ranger:mini"].body, "it exited too often");
    }

    #[test]
    fn guard_due_payload_subscribe_and_list_rules_match_bun() {
        let a_asks = vec![ask_v()];
        let b_asks = vec![
            ask_v(),
            json!({ "id": "a2", "agent": "claude", "state": "open", "title": "two" }),
        ];
        let c_asks = vec![
            ask_v(),
            json!({ "id": "a2", "agent": "claude", "state": "open", "title": "two" }),
            json!({ "id": "a3", "agent": "claude", "state": "open", "title": "three" }),
        ];
        let mk = |asks: &[Value]| {
            push_snapshot(&PushInput {
                asks,
                runs: &[],
                flows: &[],
                landing: &[],
                notices: &[],
                prs: &[],
                triggers: &[],
                ranger: None,
                name_of: &name_of,
            })
        };
        let (g1, n1) = push_guard(None, mk(&a_asks), 0, 1000, PUSH_QUIET);
        assert!(n1.is_empty());
        assert_eq!(g1.quiet_until, 1000 + PUSH_QUIET);
        let (g2, n2) = push_guard(Some(&g1), mk(&b_asks), 0, 2000, PUSH_QUIET);
        assert!(n2.is_empty());
        let (g3, n3) = push_guard(Some(&g2), mk(&c_asks), 0, 1000 + PUSH_QUIET, PUSH_QUIET);
        assert_eq!(
            n3.iter().map(|n| n.key.as_str()).collect::<Vec<_>>(),
            vec!["inbox:ask:a3"]
        );
        let (g4, n4) = push_guard(Some(&g3), mk(&a_asks), 1, 50_000, PUSH_QUIET);
        assert!(n4.is_empty());
        assert_eq!(g4.quiet_until, 50_000 + PUSH_QUIET);

        assert_eq!(push_due(None, false, 1000, PUSH_PRESENT_HOLD), 1000);
        assert_eq!(
            push_due(None, true, 1000, PUSH_PRESENT_HOLD),
            1000 + PUSH_PRESENT_HOLD
        );
        assert_eq!(
            push_due(Some(1000 + 60_000), true, 1000, PUSH_PRESENT_HOLD),
            1000
        );

        let long_note = PushNote {
            key: "k".into(),
            title: "t".into(),
            body: "é".repeat(4000),
            url: "/".into(),
            urgency: PushUrgency::Normal,
            until: None,
        };
        let payload = push_payload(&long_note, 1, PUSH_BYTES);
        assert!(payload.len() <= PUSH_BYTES);
        let parsed: Value = serde_json::from_str(&payload).unwrap();
        assert!(parsed["body"].as_str().unwrap().chars().count() > 1000);

        let good = json!({
            "subscription": { "endpoint": "https://fcm.googleapis.com/fcm/send/abc", "keys": { "p256dh": "BAAA", "auth": "AAAA" } },
            "client": "0123456789abcdef",
            "device": "  Eric's iPhone "
        });
        let parsed = parse_subscribe(&good).unwrap();
        assert_eq!(parsed.device, "Eric's iPhone");
        assert!(!parsed.replace);
        assert!(parse_subscribe(&json!({ "client": "nope" })).is_err());

        let phone = |token: &str, page: &str| {
            parse_subscribe(&json!({
                "client": "0123456789abcdef",
                "device": "Fold",
                "subscription": { "fcm": { "token": token, "page": page } },
            }))
        };
        let page = "0123456789abcdef0123456789abcdef";
        let token = "d0abcDEF_-:APA91bExample-token_0123";
        assert_eq!(
            phone(token, page).unwrap().to,
            PushTo::Phone {
                fcm: FcmTarget {
                    token: token.into(),
                    page: page.into(),
                },
            }
        );
        assert!(phone("short", page).is_err());
        assert!(phone(&format!("{token}\n"), page).is_err());
        assert!(phone(token, "http://100.64.0.1:7850").is_err());

        let mk_sub = |c: &str, used_at: i64| PushSubscription {
            client: format!("{c:0>16}"),
            to: PushTo::Web {
                endpoint: format!("https://p/{c}"),
                keys: PushKeys {
                    p256dh: "B".into(),
                    auth: "A".into(),
                },
            },
            device: "d".into(),
            backend: "mac".into(),
            created_at: used_at,
            used_at,
            failures: 0,
            person: None,
            session: None,
        };
        let mut list = Vec::new();
        for i in 0..PUSH_SUBS {
            list = with_subscription(&list, mk_sub(&format!("c{i}"), (i + 1) as i64), PUSH_SUBS);
        }
        assert_eq!(list.len(), PUSH_SUBS);
        let over = with_subscription(&list, mk_sub("new", 999), PUSH_SUBS);
        assert_eq!(over.len(), PUSH_SUBS);
        assert!(!over.iter().any(|s| s.client == format!("{:0>16}", "c0")));
        assert!(over.iter().any(|s| s.client == format!("{:0>16}", "new")));

        let a = mk_sub("a", 1);
        let b = mk_sub("b", 1);
        assert_eq!(
            after_send(&[a.clone(), b.clone()], &a.to, PushOutcome::Gone, 9).len(),
            1
        );
        let mut failed = vec![a.clone(), b];
        for _ in 0..PUSH_FAILS {
            failed = after_send(&failed, &a.to, PushOutcome::Failed, 9);
        }
        assert!(is_stale(&failed[0]));
        let sent = after_send(&failed, &a.to, PushOutcome::Sent, 42);
        assert_eq!(sent[0].failures, 0);
        assert_eq!(sent[0].used_at, 42);
    }

    #[test]
    fn a_device_changes_hands_and_one_person_cannot_push_anothers_out() {
        let sub = |client: &str, to: &str, person: Option<&str>, used_at: i64| PushSubscription {
            client: client.into(),
            to: PushTo::Phone {
                fcm: FcmTarget {
                    token: to.into(),
                    page: "p".into(),
                },
            },
            device: String::new(),
            backend: "mac".into(),
            created_at: used_at,
            used_at,
            failures: 0,
            person: person.map(str::to_string),
            session: None,
        };
        let owners = sub("c1", "t1", None, 1);
        assert_eq!(owners.person(), OWNER_ID);
        let clients = |list: &[PushSubscription]| -> Vec<(String, String)> {
            list.iter()
                .map(|s| (s.client.clone(), s.person().to_string()))
                .collect()
        };
        // the same device under another person's sign-in: theirs now
        let list = with_subscription(
            std::slice::from_ref(&owners),
            sub("c1", "t1", Some("a"), 2),
            2,
        );
        assert_eq!(clients(&list), [("c1".into(), "a".into())]);
        // the same id with an address of its own is no reason to drop the owner's
        let mut list = with_subscription(&[owners], sub("c1", "t2", Some("a"), 2), 2);
        assert_eq!(list.len(), 2);
        // past the cap a person's own oldest goes
        list = with_subscription(&list, sub("c3", "t3", Some("a"), 3), 2);
        list = with_subscription(&list, sub("c4", "t4", Some("a"), 4), 2);
        let kept: Vec<String> = list.iter().map(|s| s.client.clone()).collect();
        assert_eq!(kept, ["c1", "c3", "c4"]);
        assert_eq!(list[0].person(), OWNER_ID);
    }

    #[test]
    fn a_file_from_before_phones_still_reads_and_a_phone_reads_back() {
        let old = json!({
            "client": "0123456789abcdef", "endpoint": "https://p/1",
            "keys": { "p256dh": "B", "auth": "A" }, "device": "d", "backend": "mac",
            "createdAt": 1, "usedAt": 2, "failures": 0,
        });
        let sub: PushSubscription = serde_json::from_value(old.clone()).unwrap();
        assert!(matches!(&sub.to, PushTo::Web { endpoint, .. } if endpoint == "https://p/1"));
        assert_eq!(serde_json::to_value(&sub).unwrap(), old);

        let phone = PushSubscription {
            to: PushTo::Phone {
                fcm: FcmTarget {
                    token: "t".into(),
                    page: "p".into(),
                },
            },
            ..sub
        };
        let kept = serde_json::to_value(&phone).unwrap();
        assert_eq!(kept["fcm"], json!({ "token": "t", "page": "p" }));
        assert_eq!(
            serde_json::from_value::<PushSubscription>(kept).unwrap(),
            phone
        );
        assert!(!json!(entry_view(&phone)).to_string().contains("token"));
    }
}
