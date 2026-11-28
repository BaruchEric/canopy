//! Claude Code's stream-json folded into a run (`src/core/claudefold.ts`):
//! the pure half of `claudedrive.rs`.
//!
//! `fold_claude` turns one message from the CLI's stdout into what the run
//! shows: Claude's words and tool calls as steps, a tool's result on its
//! call, the main thread's checklist, the model the init names and a turn's
//! result. The live driver calls it on every message it folds; the replay
//! of a kept wire (wirereplay.ts, not ported yet) is its other caller. The
//! home folder and the clock are passed in.

use crate::actions::describe_tool;
use crate::capacity::{Heard, RateLimitInfo, read_rate_limit};
use crate::explain::written_paths;
use crate::runtypes::{NewStep, RunResult, RunTodo, RunTokens, RunTool, ToolStatus};
use crate::todos::{is_todo_tool, todo_created, todo_updated, todo_written};
use crate::touch::{rel_path, tool_touch};
use serde_json::{Map, Value};
use std::collections::HashMap;

/// characters of tool output kept per step
pub const OUTPUT_CAP: usize = 2_000;

/// `FoldOut`: what a fold writes into, the live run's ctx or the plain list
/// a replay builds. The TypeScript's folds hold the step `step` hands back
/// and change it in place; here a fold keeps the id and changes the step
/// through `tool_done`, `tool_set` and `text_set` (codexfold.rs and
/// acpfold.rs use the last two).
pub trait FoldOut {
    /// appends a step and returns its id
    fn step(&mut self, step: NewStep) -> String;
    /// sets a tool step's status, and its output when given; false when the
    /// step is no longer on the timeline
    fn tool_done(&mut self, id: &str, status: ToolStatus, output: Option<String>) -> bool;
    /// replaces a tool step's tool; false when the step is gone
    fn tool_set(&mut self, id: &str, tool: RunTool) -> bool;
    /// replaces a step's text; false when the step is gone
    fn text_set(&mut self, id: &str, text: &str) -> bool;
    /// a one-line remark from canopy, broadcast at once
    fn note(&mut self, text: &str);
    /// broadcasts the run as it is now
    fn changed(&mut self);
    fn todos(&mut self, next: Vec<RunTodo>);
    fn result(&mut self, result: RunResult, problem: Option<String>);
    fn rate_limit(&mut self, _info: &RateLimitInfo) {}
    fn windows(&mut self, _heard: &Heard) {}
}

fn str_at<'a>(o: &'a Map<String, Value>, k: &str) -> &'a str {
    o.get(k).and_then(Value::as_str).unwrap_or("")
}

fn num_at(o: &Map<String, Value>, k: &str) -> f64 {
    o.get(k).and_then(Value::as_f64).unwrap_or(0.0)
}

fn nonnegative(o: &Map<String, Value>, k: &str) -> f64 {
    o.get(k)
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n > 0.0)
        .unwrap_or(0.0)
}

/// What `claudeAccounting` reads off a result.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Accounting {
    pub tokens: Option<RunTokens>,
    pub model: Option<String>,
    pub provider: Option<String>,
}

/// `claudeAccounting`: the result's `modelUsage`, cumulative across the
/// query pipeline, subagents included.
pub fn claude_accounting(m: &Map<String, Value>) -> Accounting {
    let Some(by_model) = m.get("modelUsage").and_then(Value::as_object) else {
        return Accounting::default();
    };
    let (mut input, mut cached_input, mut output) = (0.0, 0.0, 0.0);
    let mut has_tokens = false;
    let mut models: Vec<String> = vec![];
    let mut providers: Vec<String> = vec![];
    let whole = Value::Object(by_model.clone());
    for name in crate::js::keys(Some(&whole)) {
        let Some(raw) = by_model.get(name.as_str()).and_then(Value::as_object) else {
            continue;
        };
        let model = raw
            .get("canonicalModel")
            .and_then(Value::as_str)
            .unwrap_or(name.as_str())
            .to_string();
        if !model.is_empty() && !models.contains(&model) {
            models.push(model);
        }
        if let Some(p) = raw
            .get("provider")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty())
        {
            let p = if p == "firstParty" { "anthropic" } else { p }.to_string();
            if !providers.contains(&p) {
                providers.push(p);
            }
        }
        let fresh = nonnegative(raw, "inputTokens");
        let cached = nonnegative(raw, "cacheReadInputTokens");
        let created = nonnegative(raw, "cacheCreationInputTokens");
        let generated = nonnegative(raw, "outputTokens");
        has_tokens = has_tokens || fresh + cached + created + generated > 0.0;
        input += fresh + cached + created;
        cached_input += cached;
        output += generated;
    }
    let one = |list: Vec<String>| match list.len() {
        0 => None,
        1 => list.into_iter().next(),
        _ => Some("multiple".to_string()),
    };
    Accounting {
        tokens: has_tokens.then_some(RunTokens {
            input,
            cached_input,
            output,
            reasoning: 0.0,
            total: input + output,
        }),
        model: one(models),
        provider: one(providers),
    }
}

/// Text of a tool_result block, whatever shape it arrived in.
fn result_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|c| c.as_object().map(|o| str_at(o, "text").to_string()))
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// `clip`: the first `max` characters and how many more there were.
pub(crate) fn clip(s: &str, max: usize) -> String {
    let len = crate::pathx::js_len(s);
    if len > max {
        format!(
            "{}\n… ({} more characters)",
            crate::js::slice_units(s, 0, Some(max)),
            len - max
        )
    } else {
        s.to_string()
    }
}

/// `.` and `..` folded out of an absolute path.
fn normal(path: &str) -> String {
    crate::touch::normalize_absolute(path)
}

/// `absolutePath`: a tool's path as the file it names: `~` is the home
/// folder, a relative path is under the run's folder, `..` folded.
pub fn absolute_path(file: &str, cwd: &str, home: &str) -> String {
    if file == "~" || file.starts_with("~/") {
        let rest = if file.len() >= 2 { &file[2..] } else { "" };
        return normal(&format!("{home}/{rest}"));
    }
    if file.starts_with('/') || file.starts_with("<redacted:") {
        normal(file)
    } else {
        normal(&format!("{cwd}/{file}"))
    }
}

/// `toolPaths`: what a tool call touches (FR-040): a file tool's path from
/// the run's folder, a Bash line's written paths, nothing for a read.
pub fn tool_paths(
    tool: &str,
    input: &Map<String, Value>,
    cwd: &str,
    home: &str,
) -> (Option<Vec<String>>, bool) {
    if tool == "Bash" {
        return tool_touch(&written_paths(str_at(input, "command"), cwd, cwd));
    }
    if !["Edit", "Write", "MultiEdit", "NotebookEdit"].contains(&tool) {
        return (None, false);
    }
    let file = if tool == "NotebookEdit" {
        str_at(input, "notebook_path")
    } else {
        str_at(input, "file_path")
    };
    if file.is_empty() {
        return (None, false);
    }
    (
        Some(vec![rel_path(&absolute_path(file, cwd, home), cwd)]),
        false,
    )
}

/// `ClaudeFold`: what the fold keeps between messages.
#[derive(Debug, Clone, Default)]
pub struct ClaudeFold {
    /// the run's folder
    pub cwd: String,
    /// the home folder a `~` path names
    pub home: String,
    /// tool_use id → its step's id
    pub tools: HashMap<String, String>,
    /// main-thread todo tool calls by id, read once their result arrives
    pub todo_inputs: HashMap<String, (String, Map<String, Value>)>,
    pub todos: Vec<RunTodo>,
    /// the model the CLI's init named
    pub model: String,
    /// the turns of results held and outrun by a later one
    pub held_turns: Option<f64>,
    /// when the message that began this turn went down stdin
    pub turn_start: i64,
}

/// `claudeFold(cwd, home, turnStart)`.
pub fn claude_fold(cwd: &str, home: &str, turn_start: i64) -> ClaudeFold {
    ClaudeFold {
        cwd: cwd.to_string(),
        home: home.to_string(),
        turn_start,
        ..Default::default()
    }
}

/// The words the CLI puts in a user message of its own when an interrupt
/// stops a turn.
pub const INTERRUPT_MARK: &str = "[Request interrupted by user";

/// `isReplay`: the CLI's echo of a message canopy sent.
pub fn is_replay(m: &Map<String, Value>) -> bool {
    m.get("type").and_then(Value::as_str) == Some("user")
        && m.get("isReplay").and_then(Value::as_bool) == Some(true)
}

/// `ClaudeFoldOpts`.
#[derive(Debug, Clone, Default)]
pub struct FoldOpts {
    /// for a result only: the problem that overrides what it says
    pub failure: Option<String>,
    /// for a result only: the turn ended on canopy's own interrupt
    pub interrupted: bool,
    /// the time now, for a result that outran a held one
    pub now: Option<i64>,
}

/// `foldClaude`: folds one message into the run through `out`.
pub fn fold_claude(
    state: &mut ClaudeFold,
    m: &Map<String, Value>,
    out: &mut dyn FoldOut,
    opts: FoldOpts,
) {
    let kind = str_at(m, "type");
    if kind == "system" {
        if str_at(m, "subtype") == "init" {
            let model = str_at(m, "model");
            if !model.is_empty() {
                state.model = model.to_string();
            }
        }
        return;
    }
    if kind == "assistant" || kind == "user" {
        if is_replay(m) {
            return;
        }
        let Some(content) = m
            .get("message")
            .and_then(Value::as_object)
            .and_then(|msg| msg.get("content"))
            .and_then(Value::as_array)
        else {
            return;
        };
        let mut changed = false;
        let parent_use = str_at(m, "parent_tool_use_id");
        let parent = if parent_use.is_empty() {
            None
        } else {
            state.tools.get(parent_use).cloned()
        };
        for block in content {
            let Some(block) = block.as_object() else {
                continue;
            };
            match str_at(block, "type") {
                "text" => {
                    let text = crate::pathx::js_trim(str_at(block, "text"));
                    if kind == "user" && text.starts_with(INTERRUPT_MARK) {
                        continue;
                    }
                    if !text.is_empty() {
                        out.step(NewStep::text(text, parent.clone()));
                        changed = true;
                    }
                }
                "tool_use" => {
                    let input = block
                        .get("input")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    let name = str_at(block, "name").to_string();
                    let (paths, touches_unknown) =
                        tool_paths(&name, &input, &state.cwd, &state.home);
                    let tool = RunTool {
                        title: describe_tool(&name, &input, Some(&state.cwd)),
                        name: name.clone(),
                        status: ToolStatus::Running,
                        output: None,
                        paths,
                        touches_unknown,
                    };
                    let id = out.step(NewStep::tool(tool, parent.clone()));
                    let use_id = str_at(block, "id").to_string();
                    state.tools.insert(use_id.clone(), id);
                    if parent_use.is_empty() && is_todo_tool(&name) {
                        if name == "TodoWrite" {
                            if let Some(next) = todo_written(&input) {
                                state.todos = next.clone();
                                out.todos(next);
                            }
                        } else {
                            state.todo_inputs.insert(use_id, (name, input));
                        }
                    }
                    changed = true;
                }
                "tool_result" => {
                    let use_id = str_at(block, "tool_use_id");
                    let is_error = block.get("is_error").and_then(Value::as_bool) == Some(true);
                    if let Some((name, input)) = state.todo_inputs.remove(use_id)
                        && !is_error
                    {
                        if name == "TaskCreate" {
                            state.todos = todo_created(
                                &state.todos,
                                &input,
                                &result_text(block.get("content")),
                            );
                        } else if name == "TaskUpdate" {
                            state.todos = todo_updated(&state.todos, &input);
                        }
                        if name == "TaskCreate" || name == "TaskUpdate" {
                            out.todos(state.todos.clone());
                        }
                    }
                    let Some(step) = state.tools.get(use_id).cloned() else {
                        continue;
                    };
                    let text = result_text(block.get("content"));
                    let text = crate::pathx::js_trim(&text);
                    let output = (!text.is_empty()).then(|| clip(text, OUTPUT_CAP));
                    out.tool_done(
                        &step,
                        if is_error {
                            ToolStatus::Error
                        } else {
                            ToolStatus::Ok
                        },
                        output,
                    );
                    changed = true;
                }
                _ => {}
            }
        }
        if changed {
            out.changed();
        }
        return;
    }
    if kind == "rate_limit_event" {
        if let Some(info) = read_rate_limit(&Value::Object(m.clone())) {
            out.rate_limit(&info);
            if let Some(w) = &info.windows {
                out.windows(w);
            }
        }
        return;
    }
    if kind == "result" {
        let subtype = str_at(m, "subtype");
        let is_error = m.get("is_error").and_then(Value::as_bool) == Some(true);
        let errors: Vec<&str> = m
            .get("errors")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let text = if opts.interrupted {
            String::new()
        } else if subtype == "success" {
            str_at(m, "result").to_string()
        } else {
            errors.join("\n")
        };
        let own = num_at(m, "num_turns");
        let outran = state.held_turns.is_some();
        let turns = own + state.held_turns.unwrap_or(0.0);
        let duration_ms = if outran {
            (opts.now.unwrap_or(state.turn_start) - state.turn_start) as f64
        } else {
            num_at(m, "duration_ms")
        };
        state.held_turns = None;
        let ok = subtype == "success" && !is_error;
        let trimmed = crate::pathx::js_trim(&text).to_string();
        let problem = if subtype == "error_max_turns" {
            format!(
                "stopped after {} turns without finishing",
                crate::js::number_string(own)
            )
        } else if subtype == "error_max_budget_usd" {
            "stopped at the spending limit".into()
        } else if trimmed.is_empty() {
            "Claude Code reported an error".into()
        } else {
            trimmed.clone()
        };
        let accounting = claude_accounting(m);
        let model = accounting
            .model
            .or_else(|| (!state.model.is_empty()).then(|| state.model.clone()));
        out.result(
            RunResult {
                text: trimmed,
                cost_usd: Some(num_at(m, "total_cost_usd")),
                duration_ms,
                turns,
                tokens: accounting.tokens,
                model,
                provider: accounting.provider,
            },
            if opts.failure.is_some() {
                opts.failure
            } else if ok || opts.interrupted {
                None
            } else {
                Some(problem)
            },
        );
    }
}
