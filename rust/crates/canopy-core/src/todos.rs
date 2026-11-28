//! The agent's own checklist, read off its todo tools (`src/core/todos.ts`):
//! Claude Code's TaskCreate and TaskUpdate, and the TodoWrite of older
//! versions.

use crate::runtypes::{RunTodo, TodoStatus};
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::LazyLock;

/// `TODO_TOOLS`.
pub const TODO_TOOLS: [&str; 5] = ["TaskCreate", "TaskUpdate", "TaskList", "TaskGet", "TodoWrite"];

pub fn is_todo_tool(name: &str) -> bool {
    TODO_TOOLS.contains(&name)
}

static CREATED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Task #(\d+) created").unwrap());

fn status_of(v: Option<&Value>) -> Option<TodoStatus> {
    match v.and_then(Value::as_str) {
        Some("pending") => Some(TodoStatus::Pending),
        Some("in_progress") => Some(TodoStatus::InProgress),
        Some("completed") => Some(TodoStatus::Completed),
        _ => None,
    }
}

fn text(o: &Map<String, Value>, k: &str) -> String {
    crate::pathx::js_trim(o.get(k).and_then(Value::as_str).unwrap_or("")).to_string()
}

/// `todoCreated`: a TaskCreate whose result names its number.
pub fn todo_created(todos: &[RunTodo], input: &Map<String, Value>, result_text: &str) -> Vec<RunTodo> {
    let id = CREATED.captures(result_text).map(|c| c[1].to_string());
    let subject = text(input, "subject");
    let Some(id) = id else { return todos.to_vec() };
    if subject.is_empty() || todos.iter().any(|t| t.id == id) {
        return todos.to_vec();
    }
    let active = text(input, "activeForm");
    let mut out = todos.to_vec();
    out.push(RunTodo {
        id,
        subject,
        status: TodoStatus::Pending,
        active: (!active.is_empty()).then_some(active),
    });
    out
}

/// `todoUpdated`: a TaskUpdate's status or subject on the todo it names;
/// `deleted` takes it off.
pub fn todo_updated(todos: &[RunTodo], input: &Map<String, Value>) -> Vec<RunTodo> {
    let id = match input.get("taskId") {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(Value::Number(n)) => crate::js::number_string(n.as_f64().unwrap_or(f64::NAN)),
        _ => String::new(),
    };
    if !todos.iter().any(|t| t.id == id) {
        return todos.to_vec();
    }
    if input.get("status").and_then(Value::as_str) == Some("deleted") {
        return todos.iter().filter(|t| t.id != id).cloned().collect();
    }
    let status = status_of(input.get("status"));
    let subject = text(input, "subject");
    todos
        .iter()
        .map(|t| {
            if t.id != id {
                return t.clone();
            }
            let mut t = t.clone();
            if let Some(s) = status {
                t.status = s;
            }
            if !subject.is_empty() {
                t.subject = subject.clone();
            }
            t
        })
        .collect()
}

/// `todoWritten`: TodoWrite's whole list, numbered from 1.
pub fn todo_written(input: &Map<String, Value>) -> Option<Vec<RunTodo>> {
    let raw = input.get("todos")?.as_array()?;
    let mut out = vec![];
    for (i, t) in raw.iter().enumerate() {
        let Some(t) = t.as_object() else { continue };
        let subject = text(t, "content");
        if subject.is_empty() {
            continue;
        }
        let active = text(t, "activeForm");
        out.push(RunTodo {
            id: (i + 1).to_string(),
            subject,
            status: status_of(t.get("status")).unwrap_or(TodoStatus::Pending),
            active: (!active.is_empty()).then_some(active),
        });
    }
    Some(out)
}
