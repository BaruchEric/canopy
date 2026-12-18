//! Codex's app-server wire folded into a run (`src/core/codexfold.ts`):
//! the pure half of `codexrun.rs` (FR-043 plan 2).
//!
//! `fold_codex` turns one notification for the run's thread into what the
//! run shows: an agent message or a tool-like item as a step (a later
//! notice about the same item updates it), the token count, Codex's
//! warnings as notes, and a completed turn as its result. `codex_thread`
//! takes the answer to `thread/start` and `codex_turn` starts the count for
//! a message sent as a turn. The live driver calls these as the wire
//! arrives; the replay of a kept wire (wirereplay.rs) is
//! their other caller. Approvals, the turn limit, interrupts and the
//! process stay in the driver. The clock is passed in.
//!
//! codexfold.ts has no test file of its own: its cases are codexrun.test.ts's
//! "items as steps" and "the result", ported in `codexrun/tests.rs`.

use crate::actions::{describe_tool, tool_detail};
use crate::capacity::read_codex_limits;
use crate::claudefold::{FoldOut, clip};
use crate::explain::written_paths;
use crate::runtypes::{NewStep, RunResult, RunTokens, RunTool, ToolStatus};
use crate::shellwords::unwrap_shell;
use crate::touch::{normalize_absolute, rel_path, tool_touch};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

/// characters of tool output kept per step, as for a Claude run
pub const OUTPUT_CAP: usize = 2_000;

fn str_at<'a>(o: &'a Map<String, Value>, k: &str) -> &'a str {
    o.get(k).and_then(Value::as_str).unwrap_or("")
}

fn num_at(o: &Map<String, Value>, k: &str) -> Option<f64> {
    o.get(k).and_then(Value::as_f64)
}

fn rec(v: Option<&Value>) -> Map<String, Value> {
    v.and_then(Value::as_object).cloned().unwrap_or_default()
}

/// Paths inside the repo lose the repo prefix, as in actions.rs.
fn shorten(path: &str, root: &str) -> String {
    if !root.is_empty()
        && let Some(rest) = path.strip_prefix(&format!("{root}/"))
    {
        return rest.to_string();
    }
    path.to_string()
}

/// `path` from `root`, as node's `resolve(root, path)` reads it for an
/// absolute root. In a kept wire an absolute path under a redacted value
/// starts `<redacted:`, and is absolute still.
fn under(root: &str, path: &str) -> String {
    if path.starts_with('/') || path.starts_with("<redacted:") {
        normalize_absolute(path)
    } else {
        normalize_absolute(&format!("{root}/{path}"))
    }
}

/// `FileChange`: one file a file change touches.
#[derive(Debug, Clone, PartialEq)]
pub struct FileChange {
    pub path: String,
    pub kind: String,
    pub move_path: Option<String>,
    pub diff: String,
}

impl FileChange {
    /// its path, and where it moves to
    pub fn paths(&self) -> Vec<String> {
        let mut out = vec![self.path.clone()];
        if let Some(m) = &self.move_path {
            out.push(m.clone());
        }
        out
    }
}

/// `fileChanges()`: a file change item's changes.
pub fn file_changes(item: &Map<String, Value>) -> Vec<FileChange> {
    let Some(raw) = item.get("changes").and_then(Value::as_array) else {
        return vec![];
    };
    raw.iter()
        .filter_map(Value::as_object)
        .filter(|c| !str_at(c, "path").is_empty())
        .map(|c| {
            let kind = rec(c.get("kind"));
            FileChange {
                path: str_at(c, "path").to_string(),
                kind: str_at(&kind, "type").to_string(),
                move_path: Some(str_at(&kind, "move_path"))
                    .filter(|m| !m.is_empty())
                    .map(String::from),
                diff: str_at(c, "diff").to_string(),
            }
        })
        .collect()
}

/// `changesInput()`: a file change's files as the shared Edit tool's input,
/// so its title and diff are the words a Claude edit gets.
pub fn changes_input(changes: &[FileChange]) -> Map<String, Value> {
    let list: Vec<Value> = changes
        .iter()
        .map(|c| {
            json!({
                "path": c.path,
                "kind": c.kind,
                "movePath": c.move_path,
                "diff": c.diff,
            })
        })
        .collect();
    let mut m = Map::new();
    m.insert("changes".into(), Value::Array(list));
    m
}

/// Text out of an MCP result's content blocks.
fn content_text(content: Option<&Value>) -> String {
    let Some(list) = content.and_then(Value::as_array) else {
        return String::new();
    };
    list.iter()
        .filter_map(Value::as_object)
        .filter(|c| str_at(c, "type") == "text")
        .map(|c| str_at(c, "text"))
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// `Phase`: whether a notice is an item's start or its completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Started,
    Completed,
}

/// Codex's item status as a step's. An item with no status of its own (a
/// web search) is running until it completes.
fn tool_status(item: &Map<String, Value>, phase: Phase) -> ToolStatus {
    match str_at(item, "status") {
        "inProgress" => ToolStatus::Running,
        "failed" | "declined" | "interrupted" => ToolStatus::Error,
        "completed" => ToolStatus::Ok,
        _ if phase == Phase::Completed => ToolStatus::Ok,
        _ => ToolStatus::Running,
    }
}

fn tool(name: &str, title: String, status: ToolStatus) -> RunTool {
    RunTool {
        name: name.to_string(),
        title,
        status,
        output: None,
        paths: None,
        touches_unknown: false,
    }
}

fn with_output(mut t: RunTool, output: &str) -> RunTool {
    let text = crate::pathx::js_trim(output);
    if !text.is_empty() {
        t.output = Some(clip(text, OUTPUT_CAP));
    }
    t
}

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

/// `itemTool()`: a tool-like item as the timeline's tool step, or None for
/// an item that is not one (messages, reasoning, ...). Names follow
/// Claude's where one fits: a command is `Bash`, a file change `Edit`, an
/// MCP call `mcp__<server>__<tool>`.
pub fn item_tool(item: &Map<String, Value>, phase: Phase, root: &str) -> Option<RunTool> {
    let status = tool_status(item, phase);
    match str_at(item, "type") {
        "commandExecution" => {
            let script = unwrap_shell(str_at(item, "command"));
            let cwd = match item.get("cwd").and_then(Value::as_str) {
                Some(c) if c.starts_with('/') && !c.contains('\0') => normalize_absolute(c),
                _ => root.to_string(),
            };
            let exit = num_at(item, "exitCode");
            let failed = status == ToolStatus::Ok && exit.is_some_and(|e| e != 0.0);
            let declined = str_at(item, "status") == "declined";
            let mut t = tool(
                "Bash",
                describe_tool("Bash", &obj(json!({ "command": script })), None),
                if failed { ToolStatus::Error } else { status },
            );
            let (paths, unknown) = tool_touch(&written_paths(&script, root, &cwd));
            t.paths = paths;
            t.touches_unknown = unknown;
            let output = if declined {
                "declined"
            } else {
                str_at(item, "aggregatedOutput")
            };
            Some(with_output(t, output))
        }
        "fileChange" => {
            let changes = file_changes(item);
            let input = changes_input(&changes);
            let paths: Vec<String> = changes
                .iter()
                .flat_map(FileChange::paths)
                .map(|p| rel_path(&under(root, &p), root))
                .collect();
            let mut t = tool("Edit", describe_tool("Edit", &input, Some(root)), status);
            if !paths.is_empty() {
                t.paths = Some(paths);
            }
            let output = if str_at(item, "status") == "declined" {
                "declined".to_string()
            } else if phase == Phase::Completed {
                tool_detail("Edit", &input, Some(root))
            } else {
                String::new()
            };
            Some(with_output(t, &output))
        }
        "mcpToolCall" => {
            let name = format!("mcp__{}__{}", str_at(item, "server"), str_at(item, "tool"));
            let error = str_at(&rec(item.get("error")), "message").to_string();
            let t = tool(
                &name,
                describe_tool(&name, &rec(item.get("arguments")), Some(root)),
                status,
            );
            let output = if error.is_empty() {
                content_text(rec(item.get("result")).get("content"))
            } else {
                error
            };
            Some(with_output(t, &output))
        }
        "webSearch" => Some(tool(
            "WebSearch",
            describe_tool(
                "WebSearch",
                &obj(json!({ "query": str_at(item, "query") })),
                None,
            ),
            status,
        )),
        "dynamicToolCall" => {
            let name = match str_at(item, "tool") {
                "" => "tool",
                t => t,
            };
            let bad = item.get("success") == Some(&Value::Bool(false));
            Some(tool(
                name,
                describe_tool(name, &rec(item.get("arguments")), None),
                if bad { ToolStatus::Error } else { status },
            ))
        }
        "collabAgentToolCall" => {
            let first = str_at(item, "prompt").split('\n').next().unwrap_or("");
            let prompt = crate::js::slice_units(first, 0, Some(80));
            let description = if prompt.is_empty() {
                str_at(item, "tool").to_string()
            } else {
                prompt
            };
            Some(tool(
                "Agent",
                describe_tool("Agent", &obj(json!({ "description": description })), None),
                status,
            ))
        }
        "imageView" => Some(tool(
            "Read",
            format!("view {}", shorten(str_at(item, "path"), root)),
            status,
        )),
        "plan" => Some(with_output(
            tool("Plan", describe_tool("Plan", &Map::new(), None), status),
            str_at(item, "text"),
        )),
        _ => None,
    }
}

/* ---------- the result ---------- */

/// `NO_COST`: Codex reports no cost, but a page from before harnesses reads
/// a run's `costUsd` as always there; a zero keeps it drawing.
pub const NO_COST: f64 = 0.0;

/// `tokensOf()`: a token breakdown as a run's tokens.
pub fn tokens_of(breakdown: Option<&Value>) -> Option<RunTokens> {
    let b = breakdown?.as_object()?;
    let n = |k: &str| num_at(b, k).unwrap_or(0.0);
    Some(RunTokens {
        input: n("inputTokens"),
        cached_input: n("cachedInputTokens"),
        output: n("outputTokens"),
        reasoning: n("reasoningOutputTokens"),
        total: n("totalTokens"),
    })
}

/// The text a turn ended with: its final answer, else its last message,
/// else whatever the completed turn's own item summary holds.
fn closing_text(final_text: &str, last: &str, turn: &Map<String, Value>) -> String {
    if !final_text.is_empty() {
        return final_text.to_string();
    }
    if !last.is_empty() {
        return last.to_string();
    }
    let items = turn
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for it in items.iter().rev() {
        let it = rec(Some(it));
        let text = crate::pathx::js_trim(str_at(&it, "text"));
        if str_at(&it, "type") == "agentMessage" && !text.is_empty() {
            return text.to_string();
        }
    }
    String::new()
}

/// `turnResult()`: `turn/completed` as the run's result and, when it did
/// not complete, the problem the run reports. `turns` counts Codex turns
/// on the thread, one per message.
pub fn turn_result(
    turn: &Map<String, Value>,
    final_text: &str,
    last_text: &str,
    turns: f64,
    tokens: Option<RunTokens>,
    elapsed_ms: f64,
) -> (RunResult, Option<String>) {
    let status = str_at(turn, "status");
    let error = rec(turn.get("error"));
    let detail = [
        str_at(&error, "message"),
        str_at(&error, "additionalDetails"),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join("\n");
    let problem = match status {
        "completed" => None,
        "interrupted" => Some("the turn was interrupted".to_string()),
        "failed" => Some(if detail.is_empty() {
            "Codex reported an error".to_string()
        } else {
            detail
        }),
        s => Some(format!(
            "the turn ended as {}",
            if s.is_empty() { "unknown" } else { s }
        )),
    };
    (
        RunResult {
            text: closing_text(final_text, last_text, turn),
            cost_usd: Some(NO_COST),
            duration_ms: num_at(turn, "durationMs").unwrap_or(elapsed_ms),
            turns,
            tokens,
            model: None,
            provider: None,
        },
        problem,
    )
}

/* ---------- the fold ---------- */

/// `CodexFold`: what the fold keeps between notifications.
#[derive(Debug, Clone, Default)]
pub struct CodexFold {
    /// the run's folder: the prefix step titles drop, and the cwd a command
    /// without its own runs in
    pub cwd: String,
    /// the thread canopy started; a notification for another (a
    /// sub-agent's) is not this run's. None until thread/start answers.
    pub thread: Option<String>,
    /// turns started on the thread, one per message
    pub turns: f64,
    /// when the running turn's message was sent
    pub turn_at: i64,
    pub final_text: String,
    pub last_text: String,
    pub tokens: Option<RunTokens>,
    /// the model and provider thread/start answered with
    pub model: String,
    pub provider: String,
    /// item id → its tool step's id
    pub steps: HashMap<String, String>,
    /// item id → the last item seen under it, for approvals about it
    pub items: HashMap<String, Map<String, Value>>,
}

/// `codexFold()`.
pub fn codex_fold(cwd: &str) -> CodexFold {
    CodexFold {
        cwd: cwd.to_string(),
        ..Default::default()
    }
}

/// `codexThread()`: the answer to `thread/start`; the thread's id, "" when
/// it has none.
pub fn codex_thread(state: &mut CodexFold, started: &Map<String, Value>) -> String {
    let id = str_at(&rec(started.get("thread")), "id").to_string();
    if id.is_empty() {
        return id;
    }
    state.thread = Some(id.clone());
    state.model = str_at(started, "model").to_string();
    state.provider = str_at(started, "modelProvider").to_string();
    id
}

/// `codexTurn()`: a message went to Codex as a new turn at `now`.
pub fn codex_turn(state: &mut CodexFold, now: i64) {
    state.turns += 1.0;
    state.turn_at = now;
    state.final_text.clear();
    state.last_text.clear();
}

/// `ownThread()`: whether a notification is for the run's own thread.
pub fn own_thread(state: &CodexFold, params: &Map<String, Value>) -> bool {
    match (
        &state.thread,
        params.get("threadId").and_then(Value::as_str),
    ) {
        (None, _) | (_, None) => true,
        (Some(mine), Some(t)) => t == mine,
    }
}

/// `CodexFolded`: what a notification meant beyond the steps.
#[derive(Debug, Clone, PartialEq)]
pub enum CodexFolded {
    /// a command or file change finished (the turn limit counts it)
    Counted,
    /// a message that asks: from 0.178 a `request_user_input` call comes as
    /// an agent message with `questions`, and Codex sleeps for the answer
    Asked { item: String, questions: Vec<Value> },
    /// the turn completed with its result
    Completed {
        turn: Option<String>,
        result: RunResult,
        problem: Option<String>,
    },
}

/// `foldCodex()`: folds one notification for the run's thread into the run
/// through `out`. `now` times a turn that reports no duration of its own.
pub fn fold_codex(
    state: &mut CodexFold,
    method: &str,
    params: &Map<String, Value>,
    out: &mut dyn FoldOut,
    now: i64,
) -> Option<CodexFolded> {
    match method {
        "item/started" | "item/completed" => {
            let phase = if method == "item/started" {
                Phase::Started
            } else {
                Phase::Completed
            };
            fold_item(state, &rec(params.get("item")), phase, out)
        }
        "thread/tokenUsage/updated" => {
            if let Some(t) = tokens_of(rec(params.get("tokenUsage")).get("total")) {
                state.tokens = Some(t);
            }
            None
        }
        "account/rateLimits/updated" => {
            // the account's, so it names no thread: Codex's own count of the
            // plan's windows, the backend's capacity reading (FR-036)
            if let Some(heard) = read_codex_limits(&Value::Object(params.clone())) {
                out.windows(&heard);
            }
            None
        }
        "turn/completed" => {
            let turn = rec(params.get("turn"));
            state.steps.clear();
            state.items.clear();
            let (mut result, problem) = turn_result(
                &turn,
                &state.final_text,
                &state.last_text,
                state.turns,
                state.tokens,
                (now - state.turn_at) as f64,
            );
            if !state.model.is_empty() {
                result.model = Some(state.model.clone());
            }
            if !state.provider.is_empty() {
                result.provider = Some(state.provider.clone());
            }
            Some(CodexFolded::Completed {
                turn: Some(str_at(&turn, "id"))
                    .filter(|t| !t.is_empty())
                    .map(String::from),
                result,
                problem,
            })
        }
        "error" => {
            if params.get("willRetry") == Some(&Value::Bool(true)) {
                let m = str_at(&rec(params.get("error")), "message").to_string();
                let m = if m.is_empty() {
                    "unknown error".to_string()
                } else {
                    m
                };
                out.note(&format!("codex hit an error and is retrying: {m}"));
            }
            None
        }
        "warning" => {
            let m = str_at(params, "message");
            if !m.is_empty() {
                out.note(&format!("codex: {m}"));
            }
            None
        }
        "configWarning" => {
            let s = str_at(params, "summary");
            if !s.is_empty() {
                out.note(&format!("codex config: {s}"));
            }
            None
        }
        "model/rerouted" => {
            out.note(&format!(
                "codex moved this turn from {} to {}",
                str_at(params, "fromModel"),
                str_at(params, "toModel")
            ));
            None
        }
        _ => None,
    }
}

fn fold_item(
    state: &mut CodexFold,
    item: &Map<String, Value>,
    phase: Phase,
    out: &mut dyn FoldOut,
) -> Option<CodexFolded> {
    let id = str_at(item, "id").to_string();
    if id.is_empty() {
        return None;
    }
    state.items.insert(id.clone(), item.clone());
    let kind = str_at(item, "type");
    if kind == "agentMessage" {
        if phase != Phase::Completed {
            return None;
        }
        let text = crate::pathx::js_trim(str_at(item, "text")).to_string();
        if !text.is_empty() {
            state.last_text = text.clone();
            if str_at(item, "phase") == "final_answer" {
                state.final_text = text.clone();
            }
            out.step(NewStep::text(text, None));
            out.changed();
        }
        // the questions stay in the timeline as the message's text, so a
        // prompt that is taken back leaves what was asked
        let questions = item
            .get("questions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if questions.is_empty() {
            return None;
        }
        return Some(CodexFolded::Asked {
            item: id,
            questions,
        });
    }
    if kind == "contextCompaction" {
        if phase == Phase::Completed {
            out.note("codex compacted the conversation to fit");
        }
        return None;
    }
    let t = item_tool(item, phase, &state.cwd)?;
    match state.steps.get(&id) {
        Some(step) => {
            out.tool_set(step, t);
        }
        None => {
            let step = out.step(NewStep::tool(t, None));
            state.steps.insert(id.clone(), step);
        }
    }
    out.changed();
    if phase == Phase::Completed {
        state.items.remove(&id);
        if kind == "commandExecution" || kind == "fileChange" {
            return Some(CodexFolded::Counted);
        }
    }
    None
}
