//! ACP v1's session wire folded into a run (`src/core/acpfold.ts`).
//!
//! ACP keeps the transport small: a prompt response only says why a turn
//! stopped, while text, tool calls, plans and usage arrive as
//! `session/update` notifications. This reducer is the pure half of the
//! Antigravity driver (`antigravity.rs`); the live driver and a kept-wire
//! replay (wirereplay.ts, not ported yet) can both feed it the same
//! notifications. The TypeScript's fold keeps the text steps it made and
//! grows them in place; this one keeps each message's id and text and
//! hands the grown text back through `FoldOut::text_set`.

use crate::actions::describe_tool;
use crate::claudefold::{FoldOut, clip};
use crate::runtypes::{
    NewStep, PermissionAsk, RunResult, RunTodo, RunTokens, RunTool, TodoStatus, ToolStatus,
};
use crate::touch::rel_path;
use serde_json::{Map, Value};
use std::collections::HashMap;

/// characters of tool output kept per step
pub const OUTPUT_CAP: usize = 2_000;

fn str_at<'a>(o: &'a Map<String, Value>, k: &str) -> &'a str {
    o.get(k).and_then(Value::as_str).unwrap_or("")
}

fn num_at(o: &Map<String, Value>, k: &str) -> Option<f64> {
    o.get(k).and_then(Value::as_f64).filter(|n| n.is_finite())
}

fn rec(v: Option<&Value>) -> Map<String, Value> {
    v.and_then(Value::as_object).cloned().unwrap_or_default()
}

fn content_text(value: Option<&Value>) -> String {
    let Some(list) = value.and_then(Value::as_array) else {
        return String::new();
    };
    list.iter()
        .filter_map(Value::as_object)
        .filter(|b| str_at(b, "type") == "text")
        .map(|b| str_at(b, "text"))
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn tool_status(status: &str, initial: bool) -> ToolStatus {
    match status {
        "completed" => ToolStatus::Ok,
        "failed" => ToolStatus::Error,
        "pending" | "in_progress" => ToolStatus::Running,
        _ if initial => ToolStatus::Running,
        _ => ToolStatus::Error,
    }
}

/// ACP's tool kind as the name the timeline already draws for Claude and
/// Codex; a kind ACP leaves open keeps the agent's own name.
fn tool_name(update: &Map<String, Value>) -> String {
    match str_at(update, "kind") {
        "execute" => "Bash".into(),
        "edit" => "Edit".into(),
        "read" => "Read".into(),
        "search" => "Search".into(),
        _ => match str_at(update, "name") {
            "" => "Tool".into(),
            n => n.into(),
        },
    }
}

/// A tool's output: ACP's content blocks, else the raw output agy sends.
fn tool_output(update: &Map<String, Value>) -> String {
    let content = content_text(update.get("content"));
    let content = crate::pathx::js_trim(&content);
    if !content.is_empty() {
        return content.to_string();
    }
    match update.get("rawOutput") {
        Some(Value::String(s)) => crate::pathx::js_trim(s).to_string(),
        Some(Value::Object(raw)) => match raw.get("output") {
            // a finished run_command's is {"output": "...", "exit_code": 0}
            Some(Value::String(o)) => crate::pathx::js_trim(o).to_string(),
            _ => crate::jsjson::stringify_pretty(&Value::Object(raw.clone())),
        },
        _ => String::new(),
    }
}

fn tool_paths(update: &Map<String, Value>, cwd: &str) -> Vec<String> {
    let Some(list) = update.get("locations").and_then(Value::as_array) else {
        return vec![];
    };
    list.iter()
        .filter_map(Value::as_object)
        .map(|l| str_at(l, "path"))
        .filter(|p| !p.is_empty())
        .map(|p| rel_path(p, cwd))
        .collect()
}

fn tool_from(update: &Map<String, Value>, cwd: &str, initial: bool) -> RunTool {
    let name = tool_name(update);
    let title = match str_at(update, "title") {
        "" => describe_tool(&name, &rec(update.get("rawInput")), Some(cwd)),
        t => t.to_string(),
    };
    let content = tool_output(update);
    let paths = tool_paths(update, cwd);
    RunTool {
        name,
        title,
        status: tool_status(str_at(update, "status"), initial),
        output: (!content.is_empty()).then(|| clip(&content, OUTPUT_CAP)),
        paths: (!paths.is_empty()).then_some(paths),
        touches_unknown: false,
    }
}

/// `AcpFold`: a run's ACP state between notifications.
#[derive(Debug, Clone, Default)]
pub struct AcpFold {
    pub cwd: String,
    pub session: Option<String>,
    pub turns: f64,
    pub turn_at: i64,
    /// the text from the current turn by ACP message id, in the order the
    /// messages began: (key, step id, text)
    messages: Vec<(String, String, String)>,
    /// the most recent text message's key, synthetic when ACP omits one
    text_key: Option<String>,
    pub final_text: String,
    pub last_text: String,
    /// tool call id → its step's id
    steps: HashMap<String, String>,
    /// the last tool call update under each id
    tools: HashMap<String, Map<String, Value>>,
    pub todos: Vec<RunTodo>,
    pub model: String,
    pub provider: String,
    /// ACP's usage_update cost is cumulative for the session; each turn
    /// reports only its own delta
    cumulative_cost_usd: Option<f64>,
    turn_cost_base_usd: Option<f64>,
    pub cost_usd: Option<f64>,
    usage: Option<RunTokens>,
    /// the tokens of the turns this fold has finished: agy counts each
    /// prompt alone, and a run's tokens are its whole spend
    spent: Option<RunTokens>,
}

/// `acpFold()`.
pub fn acp_fold(cwd: &str) -> AcpFold {
    AcpFold {
        cwd: cwd.to_string(),
        ..Default::default()
    }
}

/// `acpSession()`: the response to `session/new` or `session/load`.
pub fn acp_session(state: &mut AcpFold, response: &Map<String, Value>, fallback: &str) -> String {
    let id = match str_at(response, "sessionId") {
        "" => fallback,
        s => s,
    };
    if id.is_empty() {
        return String::new();
    }
    state.session = Some(id.to_string());
    let model = str_at(response, "model");
    if !model.is_empty() {
        state.model = model.to_string();
    }
    let current = str_at(response, "currentModelId");
    if !current.is_empty() {
        state.model = current.to_string();
    }
    id.to_string()
}

/// `acpTurn()`: starts the counter for one `session/prompt`.
pub fn acp_turn(state: &mut AcpFold, now: i64) {
    state.turns += 1.0;
    state.turn_at = now;
    state.messages.clear();
    state.text_key = None;
    state.final_text.clear();
    state.last_text.clear();
    state.steps.clear();
    state.tools.clear();
    state.turn_cost_base_usd = state.cumulative_cost_usd;
    state.cost_usd = None;
}

/// `ownSession()`: whether a notification belongs to this run's session.
pub fn own_session(state: &AcpFold, params: &Map<String, Value>) -> bool {
    match (
        &state.session,
        params.get("sessionId").and_then(Value::as_str),
    ) {
        (None, _) | (_, None) => true,
        (Some(mine), Some(s)) => s == mine,
    }
}

fn fold_text(state: &mut AcpFold, update: &Map<String, Value>, out: &mut dyn FoldOut) {
    let text = str_at(&rec(update.get("content")), "text").to_string();
    if text.is_empty() {
        return;
    }
    // ACP does not require messageId: consecutive unaddressed chunks are
    // one text step, not one step per chunk
    let explicit = str_at(update, "messageId");
    let id = if !explicit.is_empty() {
        explicit.to_string()
    } else if let Some(k) = &state.text_key {
        k.clone()
    } else {
        format!("message-{}", state.messages.len() + 1)
    };
    state.text_key = Some(id.clone());
    match state.messages.iter_mut().find(|(k, _, _)| *k == id) {
        Some((_, step, so_far)) => {
            so_far.push_str(&text);
            out.text_set(step, so_far);
        }
        None => {
            let step = out.step(NewStep::text(text.clone(), None));
            state.messages.push((id, step, text));
        }
    }
    let all: String = state.messages.iter().map(|(_, _, t)| t.as_str()).collect();
    state.last_text = crate::pathx::js_trim(&all).to_string();
    state.final_text = state.last_text.clone();
    out.changed();
}

fn plan_todos(update: &Map<String, Value>) -> Vec<RunTodo> {
    let Some(raw) = update.get("entries").and_then(Value::as_array) else {
        return vec![];
    };
    raw.iter()
        .enumerate()
        .filter_map(|(i, entry)| {
            let entry = entry.as_object()?;
            let subject = crate::pathx::js_trim(str_at(entry, "content")).to_string();
            if subject.is_empty() {
                return None;
            }
            let status = match str_at(entry, "status") {
                "completed" => TodoStatus::Completed,
                "in_progress" => TodoStatus::InProgress,
                _ => TodoStatus::Pending,
            };
            let id = match str_at(entry, "id") {
                "" => (i + 1).to_string(),
                s => s.to_string(),
            };
            Some(RunTodo {
                id,
                active: (status == TodoStatus::InProgress).then(|| subject.clone()),
                subject,
                status,
            })
        })
        .collect()
}

fn fold_tool(
    state: &mut AcpFold,
    update: &Map<String, Value>,
    out: &mut dyn FoldOut,
    initial: bool,
) {
    state.text_key = None;
    let id = str_at(update, "toolCallId").to_string();
    if id.is_empty() {
        return;
    }
    let previous = state.tools.get(&id).cloned();
    let fresh = previous.is_none();
    let mut merged = previous.unwrap_or_default();
    for (k, v) in update {
        merged.insert(k.clone(), v.clone());
    }
    let t = tool_from(&merged, &state.cwd, initial && fresh);
    state.tools.insert(id.clone(), merged);
    match state.steps.get(&id) {
        Some(step) => {
            out.tool_set(step, t);
        }
        None => {
            let step = out.step(NewStep::tool(t, None));
            state.steps.insert(id, step);
        }
    }
    out.changed();
}

/// `tokensOf()`: a prompt response's `usage` as a run's tokens. agy counts
/// cache reads and writes apart from inputTokens and thoughts inside
/// outputTokens (agy 1.5.15).
pub fn tokens_of(value: Option<&Value>) -> Option<RunTokens> {
    let v = value?.as_object()?;
    let n = |k: &str| num_at(v, k).unwrap_or(0.0);
    let cached_input = n("cachedReadTokens");
    let input = n("inputTokens") + cached_input + n("cachedWriteTokens");
    let output = n("outputTokens");
    Some(RunTokens {
        input,
        cached_input,
        output,
        reasoning: n("thoughtTokens"),
        total: num_at(v, "totalTokens").unwrap_or(input + output),
    })
}

fn add_tokens(a: Option<RunTokens>, b: RunTokens) -> RunTokens {
    match a {
        None => b,
        Some(a) => RunTokens {
            input: a.input + b.input,
            cached_input: a.cached_input + b.cached_input,
            output: a.output + b.output,
            reasoning: a.reasoning + b.reasoning,
            total: a.total + b.total,
        },
    }
}

/// `acpResult()`: a prompt response as the run's result. `problem` is the
/// driver's stop or interrupt, which wins over what the response says.
pub fn acp_result(
    state: &mut AcpFold,
    response: &Map<String, Value>,
    problem: Option<String>,
    now: i64,
) -> (RunResult, Option<String>) {
    let stop = str_at(response, "stopReason");
    let turn = tokens_of(response.get("usage")).or(state.usage);
    let usage = match turn {
        Some(t) => Some(add_tokens(state.spent, t)),
        None => state.spent,
    };
    state.spent = usage;
    let error = rec(response.get("error"));
    let detail = [str_at(&error, "message"), str_at(&error, "data")]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let reported = match stop {
        "end_turn" => None,
        "cancelled" => Some("the turn was cancelled".to_string()),
        "error" => Some(if detail.is_empty() {
            "Antigravity reported an error".to_string()
        } else {
            detail
        }),
        "" => Some("Antigravity returned no stop reason".to_string()),
        s => Some(format!("Antigravity stopped with {s}")),
    };
    let text = if state.final_text.is_empty() {
        state.last_text.clone()
    } else {
        state.final_text.clone()
    };
    (
        RunResult {
            text,
            cost_usd: state.cost_usd,
            duration_ms: (now - state.turn_at).max(0) as f64,
            turns: state.turns,
            tokens: usage,
            model: (!state.model.is_empty()).then(|| state.model.clone()),
            provider: (!state.provider.is_empty()).then(|| state.provider.clone()),
        },
        problem.or(reported),
    )
}

/// `foldAcp()`: the meaningful `session/update` variants. Unknown ones are
/// left alone, so a newer ACP cannot corrupt a known timeline.
pub fn fold_acp(
    state: &mut AcpFold,
    method: &str,
    params: &Map<String, Value>,
    out: &mut dyn FoldOut,
    _now: i64,
) {
    if method != "session/update" {
        return;
    }
    let update = rec(params.get("update"));
    match str_at(&update, "sessionUpdate") {
        "agent_message_chunk" => fold_text(state, &update, out),
        "tool_call" => fold_tool(state, &update, out, true),
        "tool_call_update" => fold_tool(state, &update, out, false),
        "plan" | "plan_update" => {
            let next = plan_todos(&update);
            state.todos = next.clone();
            out.todos(next);
        }
        "usage_update" => {
            let cost = rec(update.get("cost"));
            if let Some(amount) = num_at(&cost, "amount")
                && str_at(&cost, "currency").to_uppercase() == "USD"
            {
                // the first amount may hold a resumed session's turns: only
                // a known baseline gives a real delta
                if let Some(base) = state.turn_cost_base_usd
                    && amount >= base
                {
                    state.cost_usd = Some(amount - base);
                }
                if state.cumulative_cost_usd.is_none_or(|c| amount >= c) {
                    state.cumulative_cost_usd = Some(amount);
                }
            }
        }
        "config_option_update" => {
            let options = update
                .get("configOptions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let model = options
                .iter()
                .filter_map(Value::as_object)
                .find(|o| str_at(o, "category").to_lowercase() == "model");
            if let Some(current) = model
                .and_then(|m| m.get("currentValue"))
                .and_then(Value::as_str)
                .filter(|c| !c.is_empty())
            {
                state.model = current.to_string();
            }
        }
        _ => {}
    }
}

/// `acpCommand()`: the command an execute call runs: agy names it
/// CommandLine, other ACP agents command or cmd.
pub fn acp_command(input: Option<&Value>) -> Option<String> {
    let raw = rec(input);
    ["command", "cmd", "CommandLine"]
        .into_iter()
        .find_map(|k| raw.get(k).and_then(Value::as_str))
        .map(String::from)
}

/// `acpInputText()`: a tool call's input as a prompt shows it: the command
/// alone for a command, any other input as JSON.
pub fn acp_input_text(input: Option<&Value>, command: Option<&str>) -> String {
    if let Some(c) = command.filter(|c| !c.is_empty()) {
        return c.to_string();
    }
    match input {
        Some(Value::String(s)) => s.clone(),
        Some(v @ Value::Object(_)) => crate::jsjson::stringify_pretty(v),
        _ => String::new(),
    }
}

/// `acpPermissionPrompt()`: canopy's permission prompt from ACP's
/// `session/request_permission`.
pub fn acp_permission_prompt(params: &Map<String, Value>, cwd: &str) -> PermissionAsk {
    let call = rec(params.get("toolCall"));
    let kind = str_at(&call, "kind");
    let name = tool_name(&call);
    let tool = if kind == "execute" || name == "Bash" {
        "Bash".to_string()
    } else if kind == "edit" || name == "Edit" {
        "Edit".to_string()
    } else {
        name
    };
    let title = match str_at(&call, "title") {
        "" => describe_tool(&tool, &rec(call.get("rawInput")), Some(cwd)),
        t => t.to_string(),
    };
    let input = call.get("rawInput");
    let command = acp_command(input);
    let paths = tool_paths(&call, cwd);
    let detail = [
        acp_input_text(
            input,
            if tool == "Bash" {
                command.as_deref()
            } else {
                None
            },
        ),
        content_text(call.get("content")),
        paths.join(", "),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join("\n\n");
    let detail = crate::js::slice_units(&detail, 0, Some(4_000));
    PermissionAsk {
        tool,
        detail: if detail.is_empty() {
            title.clone()
        } else {
            detail
        },
        title,
        description: None,
        command: command.filter(|c| !c.is_empty()),
        cwd: None,
        paths: (!paths.is_empty()).then_some(paths),
        no_rule: None,
    }
}

/// acpfold.test.ts and antigravity.test.ts's fold cases, test by test.
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A fold's output that keeps the steps it is given, as a replay's does.
    #[derive(Default)]
    struct Steps(Vec<crate::runtypes::RunStep>);

    impl FoldOut for Steps {
        fn step(&mut self, step: NewStep) -> String {
            let id = (self.0.len() + 1).to_string();
            self.0.push(crate::runtypes::RunStep {
                id: id.clone(),
                at: 0,
                kind: step.kind,
                text: step.text,
                tool: step.tool,
                parent: step.parent,
            });
            id
        }
        fn tool_done(&mut self, _: &str, _: ToolStatus, _: Option<String>) -> bool {
            false
        }
        fn tool_set(&mut self, id: &str, tool: RunTool) -> bool {
            let Some(s) = self.0.iter_mut().find(|s| s.id == id) else {
                return false;
            };
            s.tool = Some(tool);
            true
        }
        fn text_set(&mut self, id: &str, text: &str) -> bool {
            let Some(s) = self.0.iter_mut().find(|s| s.id == id) else {
                return false;
            };
            s.text = Some(text.to_string());
            true
        }
        fn note(&mut self, _: &str) {}
        fn changed(&mut self) {}
        fn todos(&mut self, _: Vec<RunTodo>) {}
        fn result(&mut self, _: RunResult, _: Option<String>) {}
    }

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    fn update(u: Value) -> Map<String, Value> {
        obj(json!({ "update": u }))
    }

    fn text(t: &str) -> Value {
        json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": t } })
    }

    #[test]
    fn coalesces_unaddressed_text_chunks_and_starts_a_new_text_after_a_tool() {
        let mut state = acp_fold("/repo");
        let mut out = Steps::default();
        acp_turn(&mut state, 10);
        fold_acp(
            &mut state,
            "session/update",
            &update(text("hel")),
            &mut out,
            11,
        );
        fold_acp(
            &mut state,
            "session/update",
            &update(text("lo")),
            &mut out,
            12,
        );
        fold_acp(
            &mut state,
            "session/update",
            &update(
                json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "name": "Bash", "status": "pending" }),
            ),
            &mut out,
            13,
        );
        fold_acp(
            &mut state,
            "session/update",
            &update(
                json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed", "content": [{ "type": "text", "text": "ok" }] }),
            ),
            &mut out,
            14,
        );
        fold_acp(
            &mut state,
            "session/update",
            &update(text("!")),
            &mut out,
            15,
        );
        let kinds: Vec<_> = out.0.iter().map(|s| s.kind).collect();
        use crate::runtypes::StepKind;
        assert_eq!(kinds, [StepKind::Text, StepKind::Tool, StepKind::Text]);
        assert_eq!(out.0[0].text.as_deref(), Some("hello"));
        let t = out.0[1].tool.clone().unwrap();
        assert_eq!(
            (t.name.as_str(), t.status, t.output.as_deref()),
            ("Bash", ToolStatus::Ok, Some("ok"))
        );
        assert_eq!(out.0[2].text.as_deref(), Some("!"));
        assert_eq!(state.final_text, "hello!");
    }

    #[test]
    fn loads_a_response_with_no_session_id_using_the_requested_id() {
        let mut state = acp_fold("/repo");
        assert_eq!(acp_session(&mut state, &Map::new(), "resume-1"), "resume-1");
        assert_eq!(state.session.as_deref(), Some("resume-1"));
    }

    #[test]
    fn reports_the_per_turn_delta_of_acps_cumulative_usd_usage() {
        let mut state = acp_fold("/repo");
        let mut out = Steps::default();
        let usage = |amount: f64| {
            update(
                json!({ "sessionUpdate": "usage_update", "cost": { "amount": amount, "currency": "USD" } }),
            )
        };
        let end = obj(json!({ "stopReason": "end_turn" }));
        acp_turn(&mut state, 10);
        fold_acp(&mut state, "session/update", &usage(1.25), &mut out, 11);
        assert_eq!(acp_result(&mut state, &end, None, 20).0.cost_usd, None);
        acp_turn(&mut state, 30);
        fold_acp(&mut state, "session/update", &usage(1.5), &mut out, 31);
        assert_eq!(
            acp_result(&mut state, &end, None, 40).0.cost_usd,
            Some(0.25)
        );
        acp_turn(&mut state, 50);
        assert_eq!(acp_result(&mut state, &end, None, 60).0.cost_usd, None);
    }

    // antigravity.test.ts: agy's wire in the fold

    fn call() -> Value {
        json!({
            "toolCallId": "call_1",
            "name": "run_command",
            "kind": "execute",
            "title": "echo canopy-probe",
            "rawInput": { "CommandLine": "echo canopy-probe", "WaitMsBeforeAsync": 5000, "toolSummary": "Echo command" },
        })
    }

    fn with(base: Value, extra: Value) -> Value {
        let mut m = obj(base);
        for (k, v) in obj(extra) {
            m.insert(k, v);
        }
        Value::Object(m)
    }

    #[test]
    fn run_command_is_a_bash_step_and_a_denied_commands_reason_shows_from_rawoutput() {
        let mut state = acp_fold("/repo");
        let mut out = Steps::default();
        acp_turn(&mut state, 0);
        fold_acp(
            &mut state,
            "session/update",
            &update(with(
                call(),
                json!({ "sessionUpdate": "tool_call", "status": "in_progress" }),
            )),
            &mut out,
            1,
        );
        fold_acp(
            &mut state,
            "session/update",
            &update(with(
                call(),
                json!({ "sessionUpdate": "tool_call_update", "status": "failed", "rawOutput": "permission check failed: user denied permission" }),
            )),
            &mut out,
            2,
        );
        assert_eq!(out.0.len(), 1);
        let t = out.0[0].tool.clone().unwrap();
        assert_eq!(t.name, "Bash");
        assert_eq!(t.title, "echo canopy-probe");
        assert_eq!(t.status, ToolStatus::Error);
        assert_eq!(
            t.output.as_deref(),
            Some("permission check failed: user denied permission")
        );
    }

    #[test]
    fn the_permission_prompt_names_agys_commandline_as_the_command() {
        let p = acp_permission_prompt(
            &obj(
                json!({ "toolCall": with(call(), json!({ "status": "pending" })), "options": [] }),
            ),
            "/repo",
        );
        assert_eq!(p.tool, "Bash");
        assert_eq!(p.title, "echo canopy-probe");
        assert_eq!(p.command.as_deref(), Some("echo canopy-probe"));
        assert_eq!(p.detail, "echo canopy-probe");
    }

    #[test]
    fn a_prompt_for_anything_but_a_command_still_shows_agys_input_as_json() {
        let edit = json!({ "toolCallId": "call_2", "name": "write_to_file", "kind": "edit", "title": "File NOTES.md", "rawInput": { "TargetFile": "/repo/NOTES.md", "CodeContent": "hi" } });
        let p = acp_permission_prompt(
            &obj(json!({ "toolCall": with(edit, json!({ "status": "pending" })), "options": [] })),
            "/repo",
        );
        assert!(p.detail.contains("\"TargetFile\": \"/repo/NOTES.md\""));
    }

    #[test]
    fn a_finished_commands_output_is_rawoutputs_output_field() {
        let mut state = acp_fold("/repo");
        let mut out = Steps::default();
        acp_turn(&mut state, 0);
        fold_acp(
            &mut state,
            "session/update",
            &update(with(
                call(),
                json!({ "sessionUpdate": "tool_call_update", "status": "completed", "rawOutput": { "output": "Command output:\ncanopy-probe\r\n", "exit_code": 0 } }),
            )),
            &mut out,
            1,
        );
        let t = out.0[0].tool.clone().unwrap();
        assert_eq!(t.status, ToolStatus::Ok);
        assert_eq!(t.output.as_deref(), Some("Command output:\ncanopy-probe"));
    }

    fn tokens(input: f64, cached: f64, output: f64, reasoning: f64, total: f64) -> RunTokens {
        RunTokens {
            input,
            cached_input: cached,
            output,
            reasoning,
            total,
        }
    }

    #[test]
    fn tokens_come_from_the_prompt_responses_usage_cache_reads_into_input_thoughts_inside_output() {
        assert_eq!(
            tokens_of(Some(
                &json!({ "inputTokens": 11416, "outputTokens": 49, "cachedReadTokens": 7197, "cachedWriteTokens": 0, "totalTokens": 18662 })
            )),
            Some(tokens(18613.0, 7197.0, 49.0, 0.0, 18662.0))
        );
        let usage = json!({ "inputTokens": 9246, "outputTokens": 187, "cachedReadTokens": 0, "cachedWriteTokens": 0, "thoughtTokens": 150, "totalTokens": 9433 });
        assert_eq!(
            tokens_of(Some(&usage)),
            Some(tokens(9246.0, 0.0, 187.0, 150.0, 9433.0))
        );
        let mut state = acp_fold("/repo");
        acp_turn(&mut state, 0);
        let r = acp_result(
            &mut state,
            &obj(json!({ "stopReason": "end_turn", "usage": usage })),
            None,
            5,
        );
        assert_eq!(r.0.tokens.map(|t| t.total), Some(9433.0));
    }

    #[test]
    fn a_chats_tokens_add_up_over_its_turns_since_agy_counts_each_prompt_alone() {
        let mut state = acp_fold("/repo");
        acp_turn(&mut state, 0);
        acp_result(
            &mut state,
            &obj(
                json!({ "stopReason": "end_turn", "usage": { "inputTokens": 8600, "outputTokens": 36, "thoughtTokens": 29, "totalTokens": 8636 } }),
            ),
            None,
            1,
        );
        acp_turn(&mut state, 2);
        let second = acp_result(
            &mut state,
            &obj(json!({ "stopReason": "end_turn", "usage": { "inputTokens": 8700, "outputTokens": 50, "cachedReadTokens": 100, "totalTokens": 8850 } })),
            None,
            3,
        )
        .0;
        assert_eq!(
            second.tokens,
            Some(tokens(17400.0, 100.0, 86.0, 29.0, 17486.0))
        );
        acp_turn(&mut state, 4);
        let third = acp_result(
            &mut state,
            &obj(json!({ "stopReason": "end_turn" })),
            None,
            5,
        )
        .0;
        assert_eq!(third.tokens.map(|t| t.total), Some(17486.0));
    }
}
