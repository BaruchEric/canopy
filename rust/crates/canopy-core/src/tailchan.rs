//! Pure tailchan normalization and wire parsing from src/core/tailchan.ts.
//!
//! This module deliberately does not dial a broker. The HTTP client and stream
//! owner can use these functions to validate bare JSON and SSE data.

use crate::agentstatus::{AGENT_STATES, AgentState};
use crate::flow::Flow;
use crate::js::{encode_uri_component, truthy};
use crate::runtypes::{Outcome, PromptInput, Run, RunQuestion, RunQuestionOption, RunStatus};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const HANDLE_RE_MAX: usize = 40;
pub const CHANNEL_RE_MAX: usize = 64;

/// Where a post goes: a public channel or one handle's DM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChanTarget {
    Channel(String),
    To(String),
}

/// One message as the broker sends it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChanMessage {
    pub id: f64,
    pub channel: String,
    pub handle: String,
    pub node: String,
    pub kind: String,
    pub body: String,
    pub meta: Value,
    pub ts: f64,
}

/// One complete server-sent event. id is absent when the SSE block had no
/// id field, including when the block carried data without an id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: String,
    pub data: String,
    pub id: Option<String>,
}

/// The origin recorded on a broker registry card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentOrigin {
    CanopyShell,
    CanopyRun,
    Elsewhere,
    Scan,
}

/// The `where.canopy` part of a registry card.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCanopy {
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub term: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
}

/// The `where` part of a registry card. `where_` is named `where` on the
/// wire because `where` is reserved in Rust.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentWhere {
    pub os: String,
    pub container: bool,
    pub pid: Option<f64>,
    pub term: Option<String>,
    #[serde(rename = "canopy")]
    pub canopy: Option<AgentCanopy>,
}

/// One agent as tailchan's broker keeps it, with the same defaults as
/// `asAgentCard` in the TypeScript core.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCard {
    pub id: String,
    pub handle: String,
    pub node: String,
    pub harness: String,
    pub session: Option<String>,
    pub origin: AgentOrigin,
    pub cwd: String,
    pub repo: Option<String>,
    pub branch: Option<String>,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub state: AgentState,
    pub waiting: Option<String>,
    pub caps: Vec<String>,
    pub offers: Vec<String>,
    pub notify_idle: bool,
    #[serde(rename = "where")]
    pub where_: AgentWhere,
    pub transcript: Option<String>,
    pub started_at: f64,
    pub seen_at: f64,
    pub ended_at: Option<f64>,
}

/// A broker ask kind and state are kept as enums so invalid event data cannot
/// escape the normalizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AskKind {
    Permission,
    Question,
    Guard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AskState {
    Open,
    Answered,
    Expired,
    Withdrawn,
    Local,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AskRoute {
    Remote,
    Local,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AskBehavior {
    Allow,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskAnswer {
    pub behavior: AskBehavior,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<IndexMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub always: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ask {
    pub id: String,
    pub agent: String,
    pub handle: String,
    pub node: String,
    pub kind: AskKind,
    pub tool: Option<String>,
    pub title: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub questions: Option<Vec<RunQuestion>>,
    pub route: AskRoute,
    pub wait_until: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirrored: Option<bool>,
    pub state: AskState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<AskAnswer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    pub created_at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PresenceState {
    Here,
    Away,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Presence {
    pub state: PresenceState,
    pub at: f64,
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoticeTo {
    Human,
    Channel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    pub to: NoticeTo,
    pub text: String,
}

pub const AGENTS_CHANNEL: &str = "agents";
pub const BROKER_HANDLE: &str = "tailchan";
pub const ASKS_CHANNEL: &str = "asks";
pub const RETRO_FRESH: f64 = 5.0 * 60_000.0;

/// chanTarget: a hash name or a bare name is a channel, an at handle a DM.
/// A DM channel name is readable but is not a post target.
pub fn chan_target(raw: &str) -> Option<ChanTarget> {
    let target = raw.trim().to_lowercase();
    if let Some(handle) = target.strip_prefix('@') {
        return valid_handle(handle).then(|| ChanTarget::To(handle.to_string()));
    }
    let name = target.strip_prefix('#').unwrap_or(&target);
    (valid_channel(name) && !name.starts_with("dm.")).then(|| ChanTarget::Channel(name.to_string()))
}

/// readQuery: the query string GET /v1/messages takes for a target or a DM
/// channel name.
pub fn read_query(raw: &str) -> Option<String> {
    let target = raw.trim().to_lowercase();
    if valid_dm_channel(&target) {
        return Some(format!("channel={}", encode_uri_component(&target)));
    }
    match chan_target(&target) {
        Some(ChanTarget::To(handle)) => Some(format!("to={}", encode_uri_component(&handle))),
        Some(ChanTarget::Channel(channel)) => {
            Some(format!("channel={}", encode_uri_component(&channel)))
        }
        None => None,
    }
}

/// The other handle in a DM channel, or None for anything else.
pub fn dm_peer(channel: &str, me: &str) -> Option<String> {
    let rest = channel.strip_prefix("dm.")?;
    let (a, b) = rest.split_once('+')?;
    if !valid_dm_part(a) || !valid_dm_part(b) {
        return None;
    }
    if a == me {
        Some(b.to_string())
    } else if b == me {
        Some(a.to_string())
    } else {
        None
    }
}

/// The channel the CLI hook uses for a repository URL: the final two path
/// parts, lowercased byte-by-byte and sanitized as ASCII, capped at 59 bytes.
pub fn repo_channel(url: Option<&str>) -> Option<String> {
    let url = url.filter(|url| !url.is_empty())?;
    let mut parts = url.rsplit('/');
    let last = parts.next()?;
    let previous = parts.next()?;
    let pair = format!("{previous}-{last}\n");
    let mut slug = String::with_capacity(pair.len());
    for byte in pair.bytes() {
        let lower = if byte.is_ascii_uppercase() {
            byte.to_ascii_lowercase()
        } else {
            byte
        };
        let allowed = lower.is_ascii_lowercase()
            || lower.is_ascii_digit()
            || matches!(lower, b'.' | b'_' | b'-');
        slug.push(if allowed { char::from(lower) } else { '-' });
    }
    slug.truncate(59);
    if slug.ends_with('-') {
        slug.pop();
    }
    (!slug.is_empty()).then(|| format!("repo.{slug}"))
}

/// Parse whole SSE blocks from the front of a buffer. The returned remainder
/// is an event cut off by a chunk boundary. Comment blocks, such as tailchan's
/// ping, are skipped.
pub fn parse_sse(buffer: &str) -> (Vec<SseEvent>, String) {
    let text = buffer.replace("\r\n", "\n");
    let mut events = Vec::new();
    let mut at = 0;
    while let Some(relative) = text[at..].find("\n\n") {
        let end = at + relative;
        let block = &text[at..end];
        at = end + 2;
        let mut event = "message";
        let mut id = None;
        let mut data = Vec::new();
        for line in block.split('\n') {
            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            let (field, value) = match line.split_once(':') {
                Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
                None => (line, ""),
            };
            match field {
                "event" => event = value,
                "data" => data.push(value),
                "id" => id = Some(value.to_string()),
                _ => {}
            }
        }
        if !data.is_empty() {
            events.push(SseEvent {
                event: event.to_string(),
                data: data.join("\n"),
                id,
            });
        }
    }
    (events, text[at..].to_string())
}

/// Validate the fields the broker message consumers rely on. Non-object or
/// incomplete values are rejected; a non-object meta is normalized to {}.
pub fn as_chan_message(value: &Value) -> Option<ChanMessage> {
    let object = value.as_object()?;
    let id = number(object.get("id")?)?;
    let channel = object.get("channel")?.as_str()?.to_string();
    let handle = object.get("handle")?.as_str()?.to_string();
    let node = object.get("node")?.as_str()?.to_string();
    let kind = object.get("kind")?.as_str()?.to_string();
    let body = object.get("body")?.as_str()?.to_string();
    let ts = number(object.get("ts")?)?;
    let meta = match object.get("meta") {
        Some(value) if value.is_object() || value.is_array() => value.clone(),
        _ => Value::Object(Map::new()),
    };
    Some(ChanMessage {
        id,
        channel,
        handle,
        node,
        kind,
        body,
        meta,
        ts,
    })
}

/// Re-export the one shell-handle implementation owned by term.rs.
pub use crate::term::shell_handle;

/// Normalize one registry card from an untrusted broker event. The broker's
/// identity fields are strict; every other field gets the same field-by-field
/// fallback as the TypeScript reader.
pub fn as_agent_card(value: &Value) -> Option<AgentCard> {
    let object = value.as_object()?;
    let id = string(object.get("id"))?;
    if id.is_empty() {
        return None;
    }
    let node = string(object.get("node"))?;
    let seen_at = finite_number(Some(object.get("seenAt")?))?;
    let state = parse_agent_state(object.get("state")?.as_str()?)?;
    let where_value = object.get("where");
    let where_object = where_value.and_then(Value::as_object);
    let canopy_value = where_object.and_then(|o| o.get("canopy"));
    let canopy = if canopy_value.is_some_and(object_like) {
        Some(AgentCanopy {
            backend: canopy_value
                .and_then(|v| v.as_object())
                .and_then(|o| string(o.get("backend")))
                .unwrap_or_default(),
            term: canopy_value
                .and_then(Value::as_object)
                .and_then(|o| string(o.get("term")))
                .filter(|s| !s.is_empty()),
            run: canopy_value
                .and_then(Value::as_object)
                .and_then(|o| string(o.get("run")))
                .filter(|s| !s.is_empty()),
        })
    } else {
        None
    };
    Some(AgentCard {
        id,
        handle: string(object.get("handle")).unwrap_or_default(),
        node,
        harness: match object.get("harness").and_then(Value::as_str) {
            Some("claude" | "codex" | "antigravity") => object
                .get("harness")
                .and_then(Value::as_str)
                .unwrap_or("other")
                .to_string(),
            _ => "other".into(),
        },
        session: string(object.get("session")),
        origin: parse_origin(object.get("origin").and_then(Value::as_str)),
        cwd: string(object.get("cwd")).unwrap_or_default(),
        repo: string(object.get("repo")),
        branch: string(object.get("branch")),
        model: string(object.get("model")),
        mode: string(object.get("mode")),
        state,
        waiting: string(object.get("waiting")),
        caps: strings(object.get("caps")),
        offers: strings(object.get("offers")),
        notify_idle: object.get("notifyIdle") == Some(&Value::Bool(true)),
        where_: AgentWhere {
            os: where_object
                .and_then(|o| string(o.get("os")))
                .unwrap_or_default(),
            container: where_object
                .and_then(|o| o.get("container"))
                .is_some_and(|v| v == &Value::Bool(true)),
            pid: where_object.and_then(|o| finite_number(o.get("pid"))),
            term: where_object.and_then(|o| string(o.get("term"))),
            canopy,
        },
        transcript: string(object.get("transcript")),
        started_at: finite_number(object.get("startedAt")).unwrap_or(seen_at),
        seen_at,
        ended_at: finite_number(object.get("endedAt")),
    })
}

/// The card one of the broker's `#agents` events carries, or `None` for any
/// event that is not the broker's own agent event.
pub fn registry_card(message: &ChanMessage) -> Option<AgentCard> {
    if !broker_event(message, AGENTS_CHANNEL) {
        return None;
    }
    let data: Value = serde_json::from_str(&message.body).ok()?;
    let object = data.as_object()?;
    if object.get("type").and_then(Value::as_str) != Some("agent") {
        return None;
    }
    as_agent_card(object.get("card")?)
}

fn as_question(value: &Value) -> Option<RunQuestion> {
    let object = value.as_object()?;
    let question = string(object.get("question"))?;
    if question.is_empty() {
        return None;
    }
    let options = object
        .get("options")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let option = item.as_object()?;
                    let label = string(option.get("label"))?;
                    if label.is_empty() {
                        return None;
                    }
                    Some(RunQuestionOption {
                        label,
                        description: string(option.get("description")).unwrap_or_default(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(RunQuestion {
        question,
        header: string(object.get("header")).unwrap_or_default(),
        options,
        multi_select: object.get("multiSelect") == Some(&Value::Bool(true)),
    })
}

fn as_answer(value: &Value) -> Option<AskAnswer> {
    let object = value.as_object()?;
    let behavior = match object.get("behavior").and_then(Value::as_str) {
        Some("allow") => AskBehavior::Allow,
        Some("deny") => AskBehavior::Deny,
        _ => return None,
    };
    let answers = object.get("answers").and_then(Value::as_object).map(|raw| {
        raw.iter()
            .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_string())))
            .collect::<IndexMap<_, _>>()
    });
    let answers = answers.filter(|answers| !answers.is_empty());
    Some(AskAnswer {
        behavior,
        message: string(object.get("message")).filter(|s| !s.is_empty()),
        answers,
        always: (object.get("always") == Some(&Value::Bool(true))).then_some(true),
    })
}

/// Normalize one ask from an untrusted broker event.
pub fn as_ask(value: &Value) -> Option<Ask> {
    let object = value.as_object()?;
    let id = string(object.get("id"))?;
    if id.is_empty() {
        return None;
    }
    let created_at = finite_number(Some(object.get("createdAt")?))?;
    let kind = parse_ask_kind(object.get("kind")?.as_str()?)?;
    let state = parse_ask_state(object.get("state")?.as_str()?)?;
    let questions = object
        .get("questions")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(as_question).collect::<Vec<_>>());
    Some(Ask {
        id,
        agent: string(object.get("agent")).unwrap_or_default(),
        handle: string(object.get("handle")).unwrap_or_default(),
        node: string(object.get("node")).unwrap_or_default(),
        kind,
        tool: string(object.get("tool")),
        title: string(object.get("title")).unwrap_or_else(|| kind.as_str().into()),
        detail: string(object.get("detail")).unwrap_or_default(),
        questions,
        route: if object.get("route").and_then(Value::as_str) == Some("local") {
            AskRoute::Local
        } else {
            AskRoute::Remote
        },
        wait_until: finite_number(object.get("waitUntil")).unwrap_or(created_at),
        mirrored: (object.get("mirrored") == Some(&Value::Bool(true))).then_some(true),
        state,
        answer: object.get("answer").and_then(as_answer),
        answered_by: string(object.get("answeredBy")).filter(|s| !s.is_empty()),
        why: string(object.get("why")).filter(|s| !s.is_empty()),
        created_at,
        answered_at: finite_number(object.get("answeredAt")),
    })
}

/// The ask one of the broker's `#asks` events carries, or `None` otherwise.
pub fn ask_of(message: &ChanMessage) -> Option<Ask> {
    if !broker_event(message, ASKS_CHANNEL) {
        return None;
    }
    let data: Value = serde_json::from_str(&message.body).ok()?;
    let object = data.as_object()?;
    if object.get("type").and_then(Value::as_str) != Some("ask") {
        return None;
    }
    as_ask(object.get("ask")?)
}

/// Normalize the broker's human-presence response.
pub fn as_presence(value: &Value) -> Option<Presence> {
    let object = value.as_object()?;
    let state = match object.get("state").and_then(Value::as_str) {
        Some("here") => PresenceState::Here,
        Some("away") => PresenceState::Away,
        _ => return None,
    };
    Some(Presence {
        state,
        at: finite_number(object.get("at")).unwrap_or(0.0),
        pinned: object.get("pinned") == Some(&Value::Bool(true)),
        by: string(object.get("by")).filter(|s| !s.is_empty()),
    })
}

/// A run's words for a status transition. Prompts are DMs; a newly terminal
/// run is a quiet channel line.
pub fn run_notice(run: &Run, previous: Option<RunStatus>, repo: &str) -> Option<Notice> {
    if Some(run.status) == previous {
        return None;
    }
    if run.status == RunStatus::Waiting {
        let what = match run.prompt.as_ref().map(|prompt| &prompt.ask) {
            Some(PromptInput::Permission(permission)) => {
                format!("wants to {}", permission.title)
            }
            Some(PromptInput::Proposal { .. }) => "has a plan to approve".into(),
            Some(PromptInput::Question { .. }) | None => "has a question".into(),
        };
        return Some(Notice {
            to: NoticeTo::Human,
            text: format!("{repo}: {} {what}", run.verb),
        });
    }
    if run.status.terminal() && !previous.is_some_and(RunStatus::terminal) {
        return Some(Notice {
            to: NoticeTo::Channel,
            text: format!(
                "{repo}: {} {}",
                run.verb,
                ending(run.status, run.outcome, run.error.as_deref())
            ),
        });
    }
    None
}

/// The same transition words for a flow's JSON map.
pub fn flow_notice(flow: &Flow, previous: Option<&str>, repo: &str) -> Option<Notice> {
    let status = flow.get("status").and_then(Value::as_str)?;
    if Some(status) == previous {
        return None;
    }
    let workflow = flow.get("workflow").and_then(Value::as_str).unwrap_or("");
    if status == "gated" {
        let after =
            flow_step_name(flow).map_or_else(String::new, |name| format!(" after \"{name}\""));
        return Some(Notice {
            to: NoticeTo::Human,
            text: format!("{repo}: {workflow} waits at a gate{after}"),
        });
    }
    if ended_status(status) && !previous.is_some_and(ended_status) {
        return Some(Notice {
            to: NoticeTo::Channel,
            text: format!(
                "{repo}: {workflow} {}",
                ending_text(status, flow.get("outcome"), flow.get("error"))
            ),
        });
    }
    None
}

/// A fleet's terminal line, counting repos that were skipped.
pub fn fleet_notice(fleet: &Map<String, Value>, previous: Option<&str>) -> Option<Notice> {
    let status = fleet.get("status").and_then(Value::as_str)?;
    if Some(status) == previous || status == "working" {
        return None;
    }
    let skipped = fleet
        .get("repos")
        .and_then(Value::as_array)
        .map(|repos| {
            repos
                .iter()
                .filter(|repo| repo.as_object().is_some_and(|r| truthy(r.get("skipped"))))
                .count()
        })
        .unwrap_or(0);
    let repos = fleet
        .get("repos")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let ran = repos.saturating_sub(skipped);
    let workflow = fleet.get("workflow").and_then(Value::as_str).unwrap_or("");
    Some(Notice {
        to: NoticeTo::Channel,
        text: format!(
            "fleet {workflow} {status}: {ran} {}{}",
            if ran == 1 { "repo" } else { "repos" },
            if skipped > 0 {
                format!(", {skipped} skipped")
            } else {
                String::new()
            }
        ),
    })
}

/// A sprout's question/park/approval and terminal transition words. Sprout
/// records are already represented as JSON in the core incubator port.
pub fn sprout_notice(sprout: &Value, previous: Option<&Value>) -> Option<Notice> {
    let object = sprout.as_object()?;
    let asking = object
        .get("questions")
        .and_then(Value::as_array)
        .is_some_and(|questions| !questions.is_empty());
    let was_asking = previous
        .and_then(Value::as_object)
        .and_then(|p| p.get("asking"))
        .is_some_and(|v| v == &Value::Bool(true));
    let title = object.get("title").and_then(Value::as_str).unwrap_or("");
    if asking && !was_asking {
        let count = object
            .get("questions")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        return Some(Notice {
            to: NoticeTo::Human,
            text: format!(
                "{title}: {count} {} before research, in canopy's inbox",
                if count == 1 { "question" } else { "questions" }
            ),
        });
    }
    let status = object.get("status").and_then(Value::as_str).unwrap_or("");
    let previous_status = previous
        .and_then(Value::as_object)
        .and_then(|p| p.get("status"))
        .and_then(Value::as_str);
    if Some(status) == previous_status {
        return None;
    }
    let notice = match status {
        "parked" => Notice {
            to: NoticeTo::Human,
            text: format!(
                "{title} is parked: {}",
                object
                    .get("parked")
                    .and_then(Value::as_str)
                    .unwrap_or("no reason given")
            ),
        },
        "approving" => Notice {
            to: NoticeTo::Human,
            text: format!(
                "{title} waits for your yes to push {}, in canopy's inbox",
                object
                    .get("handOff")
                    .and_then(Value::as_object)
                    .and_then(|handoff| handoff.get("branch"))
                    .and_then(Value::as_str)
                    .unwrap_or("its branch")
            ),
        },
        "live" => Notice {
            to: NoticeTo::Channel,
            text: format!("{title} is live"),
        },
        "handed-off" => Notice {
            to: NoticeTo::Channel,
            text: format!("{title} is handed off as a branch"),
        },
        "rejected" => Notice {
            to: NoticeTo::Channel,
            text: format!("{title} was turned down at eval"),
        },
        _ => return None,
    };
    Some(notice)
}

/// A completed retro with advice is announced once and only while fresh.
pub fn retro_notice(sprout: &Value, previous: Option<&Value>, now: f64) -> Option<Notice> {
    let object = sprout.as_object()?;
    let retro = object.get("retro").and_then(Value::as_object)?;
    if retro.get("state").and_then(Value::as_str) != Some("done") {
        return None;
    }
    let lessons = retro
        .get("advice")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    if lessons == 0 {
        return None;
    }
    if let Some(previous) = previous {
        if previous
            .as_object()
            .and_then(|p| p.get("retro"))
            .and_then(Value::as_str)
            == Some("done")
        {
            return None;
        }
    } else if now - finite_number(retro.get("endedAt")).unwrap_or(0.0) > RETRO_FRESH {
        return None;
    }
    let title = object.get("title").and_then(Value::as_str).unwrap_or("");
    Some(Notice {
        to: NoticeTo::Channel,
        text: format!(
            "{title}: the retro left {lessons} {}, in canopy's inbox",
            if lessons == 1 { "lesson" } else { "lessons" }
        ),
    })
}

fn broker_event(message: &ChanMessage, channel: &str) -> bool {
    message.channel == channel
        && message.kind == "event"
        && message.handle == BROKER_HANDLE
        && message.node == BROKER_HANDLE
}

fn object_like(value: &Value) -> bool {
    value.is_object() || value.is_array()
}

fn string(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_string)
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(|item| string(Some(item))).collect())
        .unwrap_or_default()
}

fn finite_number(value: Option<&Value>) -> Option<f64> {
    let number = value.and_then(Value::as_f64)?;
    number.is_finite().then_some(number)
}

fn parse_agent_state(value: &str) -> Option<AgentState> {
    AGENT_STATES
        .iter()
        .copied()
        .find(|state| state.as_str() == value)
}

fn parse_origin(value: Option<&str>) -> AgentOrigin {
    match value {
        Some("canopy-shell") => AgentOrigin::CanopyShell,
        Some("canopy-run") => AgentOrigin::CanopyRun,
        Some("scan") => AgentOrigin::Scan,
        _ => AgentOrigin::Elsewhere,
    }
}

fn parse_ask_kind(value: &str) -> Option<AskKind> {
    Some(match value {
        "permission" => AskKind::Permission,
        "question" => AskKind::Question,
        "guard" => AskKind::Guard,
        _ => return None,
    })
}

fn parse_ask_state(value: &str) -> Option<AskState> {
    Some(match value {
        "open" => AskState::Open,
        "answered" => AskState::Answered,
        "expired" => AskState::Expired,
        "withdrawn" => AskState::Withdrawn,
        "local" => AskState::Local,
        _ => return None,
    })
}

impl AskKind {
    fn as_str(self) -> &'static str {
        match self {
            AskKind::Permission => "permission",
            AskKind::Question => "question",
            AskKind::Guard => "guard",
        }
    }
}

fn ended_status(status: &str) -> bool {
    matches!(status, "done" | "failed" | "limited" | "stopped")
}

fn flow_step_name(flow: &Flow) -> Option<String> {
    let current = flow.get("current").and_then(Value::as_u64)? as usize;
    flow.get("steps")?
        .as_array()?
        .get(current)?
        .as_object()?
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn ending(status: RunStatus, outcome: Option<Outcome>, error: Option<&str>) -> String {
    match status {
        RunStatus::Failed => error
            .filter(|error| !error.is_empty())
            .map_or_else(|| "failed".into(), |error| format!("failed: {error}")),
        RunStatus::Limited => error
            .filter(|error| !error.is_empty())
            .map_or_else(|| "limited".into(), |error| format!("limited: {error}")),
        _ => outcome.map_or_else(
            || status.word().into(),
            |outcome| {
                let outcome = match outcome {
                    Outcome::Changed => "changed",
                    Outcome::Unchanged => "unchanged",
                };
                format!("{}, {outcome}", status.word())
            },
        ),
    }
}

fn ending_text(status: &str, outcome: Option<&Value>, error: Option<&Value>) -> String {
    let error = error.and_then(Value::as_str);
    if status == "failed" {
        return error
            .filter(|error| !error.is_empty())
            .map_or_else(|| "failed".into(), |error| format!("failed: {error}"));
    }
    if status == "limited" {
        return error
            .filter(|error| !error.is_empty())
            .map_or_else(|| "limited".into(), |error| format!("limited: {error}"));
    }
    outcome
        .and_then(Value::as_str)
        .filter(|outcome| !outcome.is_empty())
        .map_or_else(|| status.into(), |outcome| format!("{status}, {outcome}"))
}

fn number(value: &Value) -> Option<f64> {
    let number = value.as_f64()?;
    number.is_finite().then_some(number)
}

fn valid_handle(value: &str) -> bool {
    valid_name(value, HANDLE_RE_MAX)
}

fn valid_channel(value: &str) -> bool {
    valid_name(value, CHANNEL_RE_MAX)
}

fn valid_name(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
        })
}

fn valid_dm_part(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
        })
}

fn valid_dm_channel(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("dm.") else {
        return false;
    };
    let Some((a, b)) = rest.split_once('+') else {
        return false;
    };
    valid_dm_part(a) && valid_dm_part(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn target_normalization_matches_the_broker() {
        assert_eq!(
            chan_target("#Builds"),
            Some(ChanTarget::Channel("builds".into()))
        );
        assert_eq!(
            chan_target("jobs"),
            Some(ChanTarget::Channel("jobs".into()))
        );
        assert_eq!(
            chan_target("@claude-4f763a"),
            Some(ChanTarget::To("claude-4f763a".into()))
        );
        for value in ["dm.a+b", "#a b", "@", ""] {
            assert_eq!(chan_target(value), None, "{value:?}");
        }
    }

    #[test]
    fn read_query_accepts_targets_and_dm_channels() {
        assert_eq!(
            read_query("dm.claude-1+eric"),
            Some("channel=dm.claude-1%2Beric".into())
        );
        assert_eq!(read_query("@eric"), Some("to=eric".into()));
        assert_eq!(read_query("#canopy"), Some("channel=canopy".into()));
        assert_eq!(read_query("dm.bad"), None);
    }

    #[test]
    fn dm_peer_names_the_other_side() {
        assert_eq!(dm_peer("dm.claude-1+eric", "eric"), Some("claude-1".into()));
        assert_eq!(dm_peer("dm.claude-1+eric", "claude-1"), Some("eric".into()));
        assert_eq!(dm_peer("dm.a+b", "eric"), None);
        assert_eq!(dm_peer("canopy", "eric"), None);
    }

    #[test]
    fn repository_channels_follow_the_cli_slug_pipeline() {
        let cases = [
            ("https://github.com/Eric/Demo", "repo.eric-demo"),
            ("https://github.com/eric/canopy", "repo.eric-canopy"),
            (
                "https://gitlab.com/group/sub/Name.With_Dots",
                "repo.sub-name.with_dots",
            ),
            (
                "https://github.com/some-org/a-very-long-repository-name-that-goes-on-and-on-and-on-forever",
                "repo.some-org-a-very-long-repository-name-that-goes-on-and-on-an",
            ),
            ("https://github.com/x/foo!", "repo.x-foo-"),
            ("https://git.example.com:8443/team/app", "repo.team-app"),
            ("https://github.com/Ünï/cödé", "repo.--n---c--d--"),
            (
                "https://github.com/owner/abcdefghijabcdefghijabcdefghijabcdefghijabcdefghij0123456",
                "repo.owner-abcdefghijabcdefghijabcdefghijabcdefghijabcdefghij012",
            ),
        ];
        for (url, expected) in cases {
            assert_eq!(repo_channel(Some(url)).as_deref(), Some(expected), "{url}");
        }
        assert_eq!(repo_channel(None), None);
        assert_eq!(repo_channel(Some("")), None);
        for (url, _) in cases {
            let channel = repo_channel(Some(url)).unwrap();
            assert!(chan_target(&format!("#{channel}")).is_some());
        }
    }

    #[test]
    fn parses_complete_sse_blocks_and_leaves_the_cut_one() {
        let (events, rest) = parse_sse(
            "event: ready\ndata: {\"a\":1}\n\n: ping\n\nid: 7\nevent: message\ndata: {\"id\":7}\n\nid: 8\nda",
        );
        assert_eq!(
            events,
            vec![
                SseEvent {
                    event: "ready".into(),
                    data: "{\"a\":1}".into(),
                    id: None,
                },
                SseEvent {
                    event: "message".into(),
                    data: "{\"id\":7}".into(),
                    id: Some("7".into()),
                },
            ]
        );
        assert_eq!(rest, "id: 8\nda");
    }

    #[test]
    fn normalizes_crlf_and_joins_multiline_data() {
        assert_eq!(
            parse_sse("data: a\r\ndata: b\r\n\r\n").0,
            vec![SseEvent {
                event: "message".into(),
                data: "a\nb".into(),
                id: None,
            }]
        );
    }

    #[test]
    fn validates_broker_message_fields_and_normalizes_meta() {
        let ok = json!({
            "id": 1,
            "channel": "c",
            "handle": "h",
            "node": "n",
            "kind": "text",
            "body": "hi",
            "meta": {"silent": true},
            "ts": 5
        });
        assert_eq!(
            as_chan_message(&ok),
            Some(ChanMessage {
                id: 1.0,
                channel: "c".into(),
                handle: "h".into(),
                node: "n".into(),
                kind: "text".into(),
                body: "hi".into(),
                meta: json!({"silent": true}),
                ts: 5.0,
            })
        );
        assert_eq!(
            as_chan_message(&json!({
                "id": 1,
                "channel": "c",
                "handle": "h",
                "node": "n",
                "kind": "text",
                "body": "hi",
                "meta": null,
                "ts": 5
            }))
            .unwrap()
            .meta,
            json!({})
        );
        assert!(
            as_chan_message(&json!({
                "id": "1",
                "channel": "c",
                "handle": "h",
                "node": "n",
                "kind": "text",
                "body": "hi",
                "meta": {},
                "ts": 5
            }))
            .is_none()
        );
        assert!(as_chan_message(&Value::Null).is_none());
    }

    #[test]
    fn normalizes_registry_cards_and_only_accepts_broker_agent_events() {
        let card = json!({
            "id": "claude:abc",
            "handle": "app-0123",
            "node": "macmini-2018",
            "harness": "claude",
            "session": "abc",
            "origin": "canopy-shell",
            "cwd": "/dev/app",
            "repo": "https://github.com/me/app",
            "branch": "main",
            "model": "opus",
            "mode": "default",
            "state": "waiting",
            "waiting": "your turn",
            "caps": ["os:linux", "container"],
            "offers": [],
            "notifyIdle": false,
            "where": {"os": "linux", "container": true, "pid": 41, "term": null, "canopy": {"backend": "mini", "term": "0123"}},
            "transcript": "/home/bun/.claude/projects/-dev-app/abc.jsonl",
            "startedAt": 1,
            "seenAt": 2,
            "endedAt": null
        });
        assert_eq!(
            as_agent_card(&card),
            Some(AgentCard {
                id: "claude:abc".into(),
                handle: "app-0123".into(),
                node: "macmini-2018".into(),
                harness: "claude".into(),
                session: Some("abc".into()),
                origin: AgentOrigin::CanopyShell,
                cwd: "/dev/app".into(),
                repo: Some("https://github.com/me/app".into()),
                branch: Some("main".into()),
                model: Some("opus".into()),
                mode: Some("default".into()),
                state: AgentState::Waiting,
                waiting: Some("your turn".into()),
                caps: vec!["os:linux".into(), "container".into()],
                offers: vec![],
                notify_idle: false,
                where_: AgentWhere {
                    os: "linux".into(),
                    container: true,
                    pid: Some(41.0),
                    term: None,
                    canopy: Some(AgentCanopy {
                        backend: "mini".into(),
                        term: Some("0123".into()),
                        run: None,
                    }),
                },
                transcript: Some("/home/bun/.claude/projects/-dev-app/abc.jsonl".into()),
                started_at: 1.0,
                seen_at: 2.0,
                ended_at: None,
            })
        );
        let sparse = json!({
            "id": "scan:mini:c:9", "node": "mini", "state": "idle", "seenAt": 5,
            "harness": "gemini", "origin": "?"
        });
        let sparse = as_agent_card(&sparse).unwrap();
        assert_eq!(sparse.harness, "other");
        assert_eq!(sparse.origin, AgentOrigin::Elsewhere);
        assert_eq!(sparse.started_at, 5.0);
        assert_eq!(sparse.where_.canopy, None);
        assert!(
            as_agent_card(&json!({"id": "", "node": "n", "state": "idle", "seenAt": 1})).is_none()
        );
        let message = ChanMessage {
            id: 9.0,
            channel: AGENTS_CHANNEL.into(),
            handle: BROKER_HANDLE.into(),
            node: BROKER_HANDLE.into(),
            kind: "event".into(),
            body: json!({"type": "agent", "card": card}).to_string(),
            meta: json!({"silent": true}),
            ts: 3.0,
        };
        assert_eq!(registry_card(&message).unwrap().id, "claude:abc");
        for wrong in [
            ChanMessage {
                channel: ASKS_CHANNEL.into(),
                ..message.clone()
            },
            ChanMessage {
                kind: "text".into(),
                ..message.clone()
            },
            ChanMessage {
                handle: "app-0123".into(),
                ..message.clone()
            },
            ChanMessage {
                node: "macmini-2018".into(),
                ..message.clone()
            },
        ] {
            assert!(registry_card(&wrong).is_none());
        }
        assert!(
            registry_card(&ChanMessage {
                body: "{".into(),
                ..message
            })
            .is_none()
        );
    }

    #[test]
    fn normalizes_asks_presence_and_filters_non_broker_events() {
        let raw = json!({
            "id": "6b72", "agent": "claude:s1", "handle": "app-0123", "node": "macmini-2018",
            "kind": "question", "tool": "AskUserQuestion", "title": "question: which?", "detail": "{}",
            "questions": [
                {"question": "Which?", "header": "Pick", "options": [{"label": "A", "description": "the first"}, {"nope": 1}], "multiSelect": true},
                {"bad": true}
            ],
            "route": "remote", "waitUntil": 2000, "state": "answered",
            "answer": {"behavior": "allow", "answers": {"Which?": "A", "n": 2}, "always": false},
            "answeredBy": "phone@canopy", "createdAt": 1000, "answeredAt": 1500
        });
        let ask = as_ask(&raw).unwrap();
        assert_eq!(ask.id, "6b72");
        assert_eq!(ask.kind, AskKind::Question);
        assert_eq!(ask.questions.as_ref().unwrap().len(), 1);
        assert_eq!(ask.questions.as_ref().unwrap()[0].options.len(), 1);
        assert_eq!(
            ask.answer.as_ref().unwrap().answers.as_ref().unwrap().len(),
            1
        );
        assert_eq!(ask.answer.as_ref().unwrap().always, None);
        assert_eq!(ask.route, AskRoute::Remote);
        assert_eq!(ask.state, AskState::Answered);
        assert_eq!(
            as_ask(&json!({"id": "6b72", "createdAt": 1000, "kind": "question", "state": "open", "mirrored": true}))
                .unwrap()
                .mirrored,
            Some(true)
        );
        assert_eq!(
            as_ask(&json!({"id": "6b72", "createdAt": 1000, "kind": "question", "state": "open", "mirrored": "yes"}))
                .unwrap()
                .mirrored,
            None
        );
        assert_eq!(
            as_ask(&json!({"id": "", "createdAt": 1, "kind": "question", "state": "open"})),
            None
        );
        assert_eq!(
            as_ask(&json!({"id": "x", "createdAt": 1, "kind": "vote", "state": "open"})),
            None
        );
        assert_eq!(
            as_ask(&json!({"id": "x", "createdAt": 1, "kind": "question", "state": "pending"})),
            None
        );
        assert_eq!(
            as_ask(&json!({"id": "x", "createdAt": "soon", "kind": "question", "state": "open"})),
            None
        );
        assert_eq!(as_ask(&Value::Null), None);
        let message = ChanMessage {
            id: 1.0,
            channel: ASKS_CHANNEL.into(),
            handle: BROKER_HANDLE.into(),
            node: BROKER_HANDLE.into(),
            kind: "event".into(),
            body: json!({"type": "ask", "ask": raw}).to_string(),
            meta: json!({"silent": true}),
            ts: 1.0,
        };
        assert_eq!(ask_of(&message).unwrap().id, "6b72");
        assert!(
            ask_of(&ChanMessage {
                channel: AGENTS_CHANNEL.into(),
                ..message.clone()
            })
            .is_none()
        );
        assert!(
            ask_of(&ChanMessage {
                kind: "text".into(),
                ..message.clone()
            })
            .is_none()
        );
        assert!(
            ask_of(&ChanMessage {
                handle: "claude-4f763a".into(),
                ..message.clone()
            })
            .is_none()
        );
        assert!(
            ask_of(&ChanMessage {
                node: "ericmac".into(),
                ..message.clone()
            })
            .is_none()
        );
        assert!(
            ask_of(&ChanMessage {
                body: "not json".into(),
                ..message
            })
            .is_none()
        );
        assert_eq!(
            as_presence(&json!({"state": "here", "at": 5, "pinned": false, "by": "canopy"})),
            Some(Presence {
                state: PresenceState::Here,
                at: 5.0,
                pinned: false,
                by: Some("canopy".into())
            })
        );
        assert_eq!(as_presence(&json!({"state": "gone"})), None);
    }

    fn test_run(over: Value) -> Run {
        let mut base = json!({
            "id": "r1", "repoId": "canopy", "action": "commit", "verb": "commit", "progress": "",
            "expectsChange": true, "chat": false, "harness": "claude", "note": "", "status": "working",
            "startedAt": 0, "steps": [], "prompt": null
        });
        for (key, value) in over.as_object().unwrap() {
            base[key] = value.clone();
        }
        serde_json::from_value(base).unwrap()
    }

    #[test]
    fn notices_match_run_flow_and_fleet_transitions() {
        let waiting = test_run(json!({
            "status": "waiting",
            "prompt": {"id": "p", "kind": "permission", "tool": "Bash", "title": "run git push", "detail": ""}
        }));
        assert_eq!(
            run_notice(&waiting, Some(RunStatus::Working), "canopy"),
            Some(Notice {
                to: NoticeTo::Human,
                text: "canopy: commit wants to run git push".into()
            })
        );
        let question = test_run(json!({
            "status": "waiting",
            "prompt": {"id": "q", "kind": "question", "questions": []}
        }));
        assert_eq!(
            run_notice(&question, Some(RunStatus::Working), "canopy"),
            Some(Notice {
                to: NoticeTo::Human,
                text: "canopy: commit has a question".into()
            })
        );
        let proposal = test_run(json!({
            "status": "waiting",
            "prompt": {"id": "p", "kind": "proposal", "plan": "1. x", "auto": false}
        }));
        assert_eq!(
            run_notice(&proposal, Some(RunStatus::Working), "canopy"),
            Some(Notice {
                to: NoticeTo::Human,
                text: "canopy: commit has a plan to approve".into()
            })
        );
        let done = test_run(json!({"status": "done", "outcome": "changed"}));
        assert_eq!(
            run_notice(&done, Some(RunStatus::Working), "canopy"),
            Some(Notice {
                to: NoticeTo::Channel,
                text: "canopy: commit done, changed".into()
            })
        );
        let failed = test_run(json!({"status": "failed", "error": "boom"}));
        assert_eq!(
            run_notice(&failed, Some(RunStatus::Working), "canopy")
                .unwrap()
                .text,
            "canopy: commit failed: boom"
        );
        let limited = test_run(json!({"status": "limited", "error": "usage limit reached"}));
        assert_eq!(
            run_notice(&limited, Some(RunStatus::Working), "canopy"),
            Some(Notice {
                to: NoticeTo::Channel,
                text: "canopy: commit limited: usage limit reached".into()
            })
        );
        let stopped = test_run(json!({"status": "stopped"}));
        assert_eq!(run_notice(&stopped, Some(RunStatus::Done), "canopy"), None);
        assert_eq!(
            run_notice(&test_run(json!({"status": "working"})), None, "canopy"),
            None
        );
        assert_eq!(
            run_notice(
                &test_run(json!({"status": "idle", "chat": true})),
                Some(RunStatus::Working),
                "canopy"
            ),
            None
        );
        assert_eq!(run_notice(&done, Some(RunStatus::Done), "canopy"), None);
        let flow = |over: Value| {
            let mut base = json!({
                "id": "f", "repoId": "canopy", "workflow": "ship", "verb": "ship", "note": "",
                "status": "working", "steps": [{"name": "tests", "status": "gated"}], "current": 0,
                "startedAt": 0
            });
            for (key, value) in over.as_object().unwrap() {
                base[key] = value.clone();
            }
            base.as_object().unwrap().clone()
        };
        assert_eq!(
            flow_notice(&flow(json!({"status": "gated"})), Some("working"), "canopy"),
            Some(Notice {
                to: NoticeTo::Human,
                text: "canopy: ship waits at a gate after \"tests\"".into()
            })
        );
        assert_eq!(
            flow_notice(
                &flow(json!({"status": "done", "outcome": "unchanged"})),
                Some("working"),
                "canopy"
            )
            .unwrap()
            .text,
            "canopy: ship done, unchanged"
        );
        assert_eq!(
            flow_notice(&flow(json!({"status": "working"})), Some("gated"), "canopy"),
            None
        );
        let fleet = json!({
            "workflow": "ship", "status": "done",
            "repos": [{"repoId": "a", "flowId": "1"}, {"repoId": "b", "skipped": "dirty"}, {"repoId": "c", "flowId": "2"}]
        });
        assert_eq!(
            fleet_notice(fleet.as_object().unwrap(), Some("working")),
            Some(Notice {
                to: NoticeTo::Channel,
                text: "fleet ship done: 2 repos, 1 skipped".into()
            })
        );
        assert_eq!(fleet_notice(fleet.as_object().unwrap(), Some("done")), None);
        let working_fleet = json!({"workflow": "ship", "status": "working", "repos": []});
        assert_eq!(fleet_notice(working_fleet.as_object().unwrap(), None), None);
    }

    #[test]
    fn notices_match_sprout_questions_parks_and_retros() {
        let base = json!({
            "title": "Coin counter", "status": "clarifying", "questions": [],
            "retro": null
        });
        let asking = json!({"title": "Coin counter", "status": "clarifying", "questions": [{"question": "Who?"}, {"question": "Where?"}]});
        let previous = json!({"status": "clarifying", "asking": false});
        assert_eq!(
            sprout_notice(&asking, Some(&previous)),
            Some(Notice {
                to: NoticeTo::Human,
                text: "Coin counter: 2 questions before research, in canopy's inbox".into()
            })
        );
        let already = json!({"status": "clarifying", "asking": true});
        assert_eq!(sprout_notice(&asking, Some(&already)), None);
        let parked = json!({"title": "Coin counter", "status": "parked", "parked": "the scout workflow is not installed"});
        assert_eq!(
            sprout_notice(&parked, Some(&previous)),
            Some(Notice {
                to: NoticeTo::Human,
                text: "Coin counter is parked: the scout workflow is not installed".into()
            })
        );
        let approving = json!({
            "title": "Coin counter", "status": "approving",
            "handOff": {"branch": "its-branch"}
        });
        assert_eq!(
            sprout_notice(&approving, Some(&previous)),
            Some(Notice {
                to: NoticeTo::Human,
                text: "Coin counter waits for your yes to push its-branch, in canopy's inbox"
                    .into()
            })
        );
        let live = json!({"title": "Coin counter", "status": "live"});
        assert_eq!(
            sprout_notice(
                &live,
                Some(&json!({"status": "deploying", "asking": false}))
            )
            .unwrap()
            .to,
            NoticeTo::Channel
        );
        let handed_off = json!({"title": "Coin counter", "status": "handed-off"});
        assert_eq!(
            sprout_notice(&handed_off, Some(&previous)).unwrap().text,
            "Coin counter is handed off as a branch"
        );
        let rejected = json!({"title": "Coin counter", "status": "rejected"});
        assert_eq!(
            sprout_notice(&rejected, Some(&previous)).unwrap().text,
            "Coin counter was turned down at eval"
        );
        let quiet = json!({"title": "Coin counter", "status": "researching"});
        assert_eq!(sprout_notice(&quiet, Some(&previous)), None);
        assert_eq!(
            sprout_notice(&parked, Some(&json!({"status": "parked", "asking": false}))),
            None
        );
        let retro = json!({
            "title": "Coin counter",
            "retro": {"state": "done", "endedAt": 1_000_000, "advice": [{"key": "a"}, {"key": "b"}]}
        });
        assert_eq!(
            retro_notice(&retro, Some(&json!({"retro": "running"})), 1_060_000.0),
            Some(Notice {
                to: NoticeTo::Channel,
                text: "Coin counter: the retro left 2 lessons, in canopy's inbox".into()
            })
        );
        assert_eq!(
            retro_notice(&retro, Some(&json!({"retro": "done"})), 1_060_000.0),
            None
        );
        assert_eq!(retro_notice(&retro, None, 4_600_000.0), None);
        assert_eq!(
            retro_notice(&base, Some(&json!({"retro": "running"})), 1_060_000.0),
            None
        );
        assert_eq!(
            retro_notice(
                &json!({"title": "Coin counter", "retro": {"state": "done", "endedAt": 1_000_000, "advice": []}}),
                Some(&json!({"retro": "running"})),
                1_060_000.0
            ),
            None
        );
        assert_eq!(
            retro_notice(
                &json!({"title": "Coin counter", "retro": {"state": "failed", "endedAt": 1_000_000, "advice": [{"key": "a"}]}}),
                Some(&json!({"retro": "running"})),
                1_060_000.0
            ),
            None
        );
    }
}
