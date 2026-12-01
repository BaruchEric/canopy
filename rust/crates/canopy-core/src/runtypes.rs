//! A run and its parts as src/core/types.ts declares them (`Run`, `RunStep`,
//! `RunPrompt`, `RunAnswer` and the rest), serialized as the TypeScript
//! serializes them: camelCase names, an absent field left out rather than
//! written as null, a whole number written with no point (`2`, not `2.0`).
//!
//! A field the TypeScript sets after a run is made (its session, its
//! result, its end) is an `Option` here. Its place in a serialized object
//! is fixed by this struct rather than by when it was set, so an answer
//! compared with the Bun server's is compared with its keys sorted; the run
//! log builds its own order (`runlog.rs`'s snapshot), as the TypeScript does.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

/// A number as `JSON.stringify` writes it: whole numbers with no point.
pub mod jsnum {
    use super::*;

    pub fn ser<S: Serializer>(n: &f64, s: S) -> Result<S::Ok, S::Error> {
        crate::js::num(*n).serialize(s)
    }

    pub fn ser_opt<S: Serializer>(n: &Option<f64>, s: S) -> Result<S::Ok, S::Error> {
        match n {
            Some(n) => crate::js::num(*n).serialize(s),
            None => s.serialize_none(),
        }
    }
}

/// `Run["status"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    Working,
    Waiting,
    Idle,
    Done,
    Failed,
    Limited,
    Stopped,
}

impl RunStatus {
    pub fn word(self) -> &'static str {
        match self {
            RunStatus::Working => "working",
            RunStatus::Waiting => "waiting",
            RunStatus::Idle => "idle",
            RunStatus::Done => "done",
            RunStatus::Failed => "failed",
            RunStatus::Limited => "limited",
            RunStatus::Stopped => "stopped",
        }
    }

    /// `activeStatus`: a live process, working, waiting on a prompt, or a
    /// chat between turns.
    pub fn active(self) -> bool {
        matches!(
            self,
            RunStatus::Working | RunStatus::Waiting | RunStatus::Idle
        )
    }

    /// The status a run's JSON names, if it is one.
    pub fn of(run: &Value) -> Option<RunStatus> {
        run.get("status")
            .and_then(Value::as_str)
            .and_then(|s| serde_json::from_value(Value::String(s.into())).ok())
    }

    /// One of the four a run ends in (`KeptRunHead["status"]`).
    pub fn terminal(self) -> bool {
        matches!(
            self,
            RunStatus::Done | RunStatus::Failed | RunStatus::Limited | RunStatus::Stopped
        )
    }
}

/// `isRunActive()`: a run that is working, waiting on someone or idle
/// between turns, read off a run's JSON as `GET /api/runs` answers it (and
/// as the hubs hear it). The one copy: the landing queue, the live
/// collisions, the work ledger, the trigger engine and the flows read it.
pub fn is_run_active(run: &Value) -> bool {
    RunStatus::of(run).is_some_and(RunStatus::active)
}

/// `RunTool["status"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolStatus {
    Running,
    Ok,
    Error,
}

/// `RunTool`: a tool call on the timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunTool {
    pub name: String,
    pub title: String,
    pub status: ToolStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paths: Option<Vec<String>>,
    /// `touchesUnknown?: true`
    #[serde(default, skip_serializing_if = "is_false")]
    pub touches_unknown: bool,
}

/// `RunStep["kind"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepKind {
    Text,
    Tool,
    Note,
    User,
}

/// `RunStep`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunStep {
    pub id: String,
    pub at: i64,
    pub kind: StepKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<RunTool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

/// A step before the run numbers and times it (`Omit<RunStep, "id" | "at">`).
#[derive(Debug, Clone, PartialEq)]
pub struct NewStep {
    pub kind: StepKind,
    pub text: Option<String>,
    pub tool: Option<RunTool>,
    pub parent: Option<String>,
}

impl NewStep {
    pub fn note(text: impl Into<String>) -> NewStep {
        NewStep {
            kind: StepKind::Note,
            text: Some(text.into()),
            tool: None,
            parent: None,
        }
    }

    pub fn user(text: impl Into<String>) -> NewStep {
        NewStep {
            kind: StepKind::User,
            text: Some(text.into()),
            tool: None,
            parent: None,
        }
    }

    pub fn text(text: impl Into<String>, parent: Option<String>) -> NewStep {
        NewStep {
            kind: StepKind::Text,
            text: Some(text.into()),
            tool: None,
            parent,
        }
    }

    pub fn tool(tool: RunTool, parent: Option<String>) -> NewStep {
        NewStep {
            kind: StepKind::Tool,
            text: None,
            tool: Some(tool),
            parent,
        }
    }
}

/// `RunTodo["status"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

/// `RunTodo`: one line of the agent's checklist.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunTodo {
    pub id: String,
    pub subject: String,
    pub status: TodoStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<String>,
}

/// `RunQuestionOption`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunQuestionOption {
    pub label: String,
    pub description: String,
}

/// `RunQuestion`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunQuestion {
    pub question: String,
    pub header: String,
    pub options: Vec<RunQuestionOption>,
    pub multi_select: bool,
}

/// `PermissionAsk`, less its `kind`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionAsk {
    pub tool: String,
    pub title: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paths: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_rule: Option<String>,
}

/// `PromptInput` in driver.ts: a prompt before the run numbers it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum PromptInput {
    Permission(PermissionAsk),
    Question { questions: Vec<RunQuestion> },
    Proposal { plan: String, auto: bool },
}

/// `RunPrompt`: a prompt with its id, `{ ...prompt, id }`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunPrompt {
    #[serde(flatten)]
    pub ask: PromptInput,
    pub id: String,
}

/// `ProposalState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProposalState {
    #[serde(rename = "waiting")]
    Waiting,
    #[serde(rename = "approved")]
    Approved,
    #[serde(rename = "approved-auto")]
    ApprovedAuto,
    #[serde(rename = "sent back")]
    SentBack,
    #[serde(rename = "turned down")]
    TurnedDown,
}

/// `RememberAsk`: an allow that also keeps a rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RememberAsk {
    pub rule: String,
    /// `"step" | "workflow" | "repo"`
    pub scope: String,
}

/// `RunAnswer`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum RunAnswer {
    #[serde(rename = "allow")]
    Allow {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remember: Option<RememberAsk>,
    },
    #[serde(rename = "allow-all")]
    AllowAll,
    #[serde(rename = "approve")]
    Approve { auto: bool },
    #[serde(rename = "deny")]
    Deny {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    #[serde(rename = "answers")]
    Answers { answers: Map<String, Value> },
}

impl RunAnswer {
    pub fn allow() -> RunAnswer {
        RunAnswer::Allow { remember: None }
    }

    pub fn deny() -> RunAnswer {
        RunAnswer::Deny { message: None }
    }

    pub fn deny_with(message: impl Into<String>) -> RunAnswer {
        RunAnswer::Deny {
            message: Some(message.into()),
        }
    }
}

/// `parseAnswer` (src/server/answers.ts): the browser's answer, or None
/// when it is malformed. A rule over 2,000 characters or a message over
/// 20,000 counts in UTF-16 units, as JavaScript's `length` does.
pub fn parse_answer(v: &Value) -> Option<RunAnswer> {
    let o = v.as_object()?;
    let kind = o.get("kind").and_then(Value::as_str)?;
    match kind {
        "allow" => {
            let Some(r) = o.get("remember") else {
                return Some(RunAnswer::allow());
            };
            let r = r.as_object()?;
            let rule = r.get("rule").and_then(Value::as_str)?;
            let scope = r.get("scope").and_then(Value::as_str)?;
            let trimmed = crate::pathx::js_trim(rule);
            if trimmed.is_empty() || crate::pathx::js_len(rule) > 2_000 {
                return None;
            }
            if !matches!(scope, "step" | "workflow" | "repo") {
                return None;
            }
            Some(RunAnswer::Allow {
                remember: Some(RememberAsk {
                    rule: trimmed.to_string(),
                    scope: scope.to_string(),
                }),
            })
        }
        "approve" => o
            .get("auto")
            .and_then(Value::as_bool)
            .map(|auto| RunAnswer::Approve { auto }),
        "deny" => match o.get("message") {
            None => Some(RunAnswer::deny()),
            Some(Value::String(m)) if crate::pathx::js_len(m) <= 20_000 => {
                let t = crate::pathx::js_trim(m);
                Some(if t.is_empty() {
                    RunAnswer::deny()
                } else {
                    RunAnswer::deny_with(t)
                })
            }
            Some(_) => None,
        },
        "allow-all" => Some(RunAnswer::AllowAll),
        "answers" => {
            let raw = o.get("answers")?.as_object()?;
            if raw.values().all(Value::is_string) {
                Some(RunAnswer::Answers {
                    answers: raw.clone(),
                })
            } else {
                None
            }
        }
        _ => None,
    }
}

/// `RunTokens`.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunTokens {
    #[serde(serialize_with = "jsnum::ser")]
    pub input: f64,
    #[serde(serialize_with = "jsnum::ser")]
    pub cached_input: f64,
    #[serde(serialize_with = "jsnum::ser")]
    pub output: f64,
    #[serde(serialize_with = "jsnum::ser")]
    pub reasoning: f64,
    #[serde(serialize_with = "jsnum::ser")]
    pub total: f64,
}

/// `RunResult`: a turn's result.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunResult {
    pub text: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "jsnum::ser_opt"
    )]
    pub cost_usd: Option<f64>,
    #[serde(serialize_with = "jsnum::ser")]
    pub duration_ms: f64,
    #[serde(serialize_with = "jsnum::ser")]
    pub turns: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<RunTokens>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

/// `Run["limited"]`: the last usage limit the harness reported.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunLimited {
    pub at: i64,
    pub text: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "jsnum::ser_opt"
    )]
    pub resets_at: Option<f64>,
    /// `"fiveHour" | "weekly"`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
}

/// `RunBranchState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunBranchState {
    Working,
    Ready,
    Uncommitted,
    Nothing,
    Stopped,
}

/// `RunBranch`: a branch run's own branch and worktree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunBranch {
    pub name: String,
    pub target: String,
    pub base: String,
    pub dir: String,
    pub state: RunBranchState,
    pub origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub open_pr: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub held: bool,
}

/// `RunStall`: the stall watchdog's marks.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunStall {
    pub warned: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<i64>,
}

/// `RunFork`: where a run was forked from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunFork {
    pub run: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    pub at: i64,
    /// `"cut" | "whole" | "brief"`
    pub how: String,
}

/// `RunSide`: the run a side question was asked beside.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunSide {
    pub run: String,
    pub title: String,
}

/// `FlowStepName`: a flow's step by name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowStepName {
    pub workflow: String,
    pub step: String,
    /// `"bundled" | "user" | "repo"`
    pub source: String,
}

/// `Pick<AgentSettings, "harness" | "model" | "effort" | "provider">`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunAgentSettings {
    pub harness: String,
    pub model: String,
    pub effort: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

/// `RunEquip`: what a loadout resolved to at a run's start. `from` is kept
/// as the JSON it was.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunEquip {
    pub loadout: String,
    pub model: String,
    pub effort: String,
    pub skills: Vec<String>,
    pub mcp: Vec<String>,
    pub off: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugins_off: Option<Vec<String>>,
    // the keys in the order `planLoadoutStart` and the start write them, so
    // a record that copies a run's equip reads byte for byte as Bun's
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Value>,
}

/// `RunNameBy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NameBy {
    Words,
    Model,
    Hand,
}

/// `Run["outcome"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Changed,
    Unchanged,
}

/// `Run`: a job or chat handed to an agent for one repo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub id: String,
    pub repo_id: String,
    pub action: String,
    pub verb: String,
    pub progress: String,
    pub expects_change: bool,
    pub chat: bool,
    pub harness: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_settings: Option<RunAgentSettings>,
    pub note: String,
    pub status: RunStatus,
    pub started_at: i64,
    pub steps: Vec<RunStep>,
    pub prompt: Option<RunPrompt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub who: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<i64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub canopy_tools: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub add_dirs: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equip: Option<RunEquip>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub unattended: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// `"interactive" | "normal" | "low"`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_of: Option<RunFork>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_of: Option<RunSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_by: Option<NameBy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub also_in: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow_step: Option<FlowStepName>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<RunBranch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal_state: Option<ProposalState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub todos: Option<Vec<RunTodo>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<RunResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limited: Option<RunLimited>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Outcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stall: Option<RunStall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub away: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub away_why: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub kept: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub held: bool,
    /// a coordinator's cards, kept as the JSON they are
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tasks: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_card: Option<i64>,
}

impl Run {
    /// `isRunActive`.
    pub fn active(&self) -> bool {
        self.status.active()
    }

    /// The run as the JSON the page gets.
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// `KeptRunHead`: one finished run in the transcript index.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeptRunHead {
    pub id: String,
    pub repo: String,
    pub action: String,
    pub verb: String,
    pub harness: String,
    pub status: RunStatus,
    pub started: i64,
    pub ended: i64,
    #[serde(serialize_with = "jsnum::ser_opt", deserialize_with = "opt_f64")]
    pub cost: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// `WireDir` in driver.ts: a raw line canopy sent the harness, or one it
/// heard back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireDir {
    In,
    Out,
}

/// An environment as JavaScript's objects keep one: names in the order they
/// were set, a later set of the same name replacing the value in place.
pub type Env = Vec<(String, String)>;

/// `{ ...a, ...b }` over two environments.
pub fn env_over(a: &[(String, String)], b: &[(String, String)]) -> Env {
    let mut out: Env = a.to_vec();
    for (k, v) in b {
        match out.iter_mut().find(|(x, _)| x == k) {
            Some(slot) => slot.1 = v.clone(),
            None => out.push((k.clone(), v.clone())),
        }
    }
    out
}

/// `WorkspaceScope`: a run that spans a workspace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceScope {
    pub workspace: String,
    /// absolute path, the run's cwd
    pub primary: String,
    /// the other local members, absolute paths, passed with --add-dir
    pub others: Vec<String>,
    /// those members' repo ids, in `others`' order
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_ids: Option<Vec<String>>,
    /// members left out, in words
    pub skipped: Vec<String>,
}

fn opt_f64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    Option::<f64>::deserialize(d)
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_prompt_carries_its_kind_and_id_flat() {
        let p = RunPrompt {
            ask: PromptInput::Proposal {
                plan: "do it".into(),
                auto: true,
            },
            id: "p1".into(),
        };
        assert_eq!(
            serde_json::to_value(&p).unwrap(),
            json!({"kind": "proposal", "plan": "do it", "auto": true, "id": "p1"})
        );
        let back: RunPrompt = serde_json::from_value(
            json!({"id": "p2", "kind": "permission", "tool": "Bash", "title": "ls", "detail": "ls"}),
        )
        .unwrap();
        assert!(matches!(back.ask, PromptInput::Permission(_)));
    }

    #[test]
    fn whole_numbers_are_written_with_no_point() {
        let r = RunResult {
            text: "x".into(),
            cost_usd: Some(0.5),
            duration_ms: 12.0,
            turns: 3.0,
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            r#"{"text":"x","costUsd":0.5,"durationMs":12,"turns":3}"#
        );
    }

    #[test]
    fn answers_parse_as_the_route_reads_them() {
        assert_eq!(
            parse_answer(&json!({"kind": "allow"})),
            Some(RunAnswer::allow())
        );
        assert_eq!(
            parse_answer(&json!({"kind": "deny", "message": "  no  "})),
            Some(RunAnswer::deny_with("no"))
        );
        assert_eq!(
            parse_answer(&json!({"kind": "deny", "message": "   "})),
            Some(RunAnswer::deny())
        );
        assert_eq!(parse_answer(&json!({"kind": "approve"})), None);
        assert_eq!(
            parse_answer(
                &json!({"kind": "allow", "remember": {"rule": " Bash(ls) ", "scope": "repo"}})
            ),
            Some(RunAnswer::Allow {
                remember: Some(RememberAsk {
                    rule: "Bash(ls)".into(),
                    scope: "repo".into()
                })
            })
        );
        assert_eq!(
            parse_answer(&json!({"kind": "answers", "answers": {"q": 1}})),
            None
        );
        assert_eq!(parse_answer(&json!({"kind": "nope"})), None);
    }
}
