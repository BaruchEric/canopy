//! The agent's own checklist, read off its todo tools (`src/core/todos.ts`):
//! Claude Code's TaskCreate and TaskUpdate, and the TodoWrite of older
//! versions.

use crate::runtypes::{RunTodo, TodoStatus};
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::LazyLock;

/// `TODO_TOOLS`.
pub const TODO_TOOLS: [&str; 5] = [
    "TaskCreate",
    "TaskUpdate",
    "TaskList",
    "TaskGet",
    "TodoWrite",
];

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
pub fn todo_created(
    todos: &[RunTodo],
    input: &Map<String, Value>,
    result_text: &str,
) -> Vec<RunTodo> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    fn todo(id: &str, subject: &str, status: TodoStatus, active: Option<&str>) -> RunTodo {
        RunTodo {
            id: id.into(),
            subject: subject.into(),
            status,
            active: active.map(String::from),
        }
    }

    #[test]
    fn a_create_takes_its_id_from_the_result_text() {
        let t = todo_created(
            &[],
            &obj(json!({"subject": "Edit math.ts", "activeForm": "Editing math.ts"})),
            "Task #4 created successfully: Edit math.ts",
        );
        assert_eq!(
            t,
            vec![todo(
                "4",
                "Edit math.ts",
                TodoStatus::Pending,
                Some("Editing math.ts")
            )]
        );
    }

    #[test]
    fn a_result_without_an_id_adds_nothing() {
        assert!(todo_created(&[], &obj(json!({"subject": "x"})), "something else").is_empty());
    }

    #[test]
    fn an_update_moves_the_status_deleted_drops_it_an_unknown_id_is_ignored() {
        let one = vec![todo("1", "a", TodoStatus::Pending, None)];
        assert_eq!(
            todo_updated(&one, &obj(json!({"taskId": "1", "status": "in_progress"})))[0].status,
            TodoStatus::InProgress
        );
        assert!(todo_updated(&one, &obj(json!({"taskId": "1", "status": "deleted"}))).is_empty());
        assert_eq!(
            todo_updated(&one, &obj(json!({"taskId": "9", "status": "completed"}))),
            one
        );
        assert_eq!(
            todo_updated(&one, &obj(json!({"taskId": "1", "status": "bogus"}))),
            one
        );
        // a number names the same todo, as String(n) does
        assert_eq!(
            todo_updated(&one, &obj(json!({"taskId": 1, "status": "completed"})))[0].status,
            TodoStatus::Completed
        );
    }

    #[test]
    fn todo_write_replaces_the_list_ids_by_position() {
        assert_eq!(
            todo_written(&obj(json!({"todos": [
                {"content": "a", "status": "completed", "activeForm": "Aing"},
                {"content": "b", "status": "pending"}
            ]}))),
            Some(vec![
                todo("1", "a", TodoStatus::Completed, Some("Aing")),
                todo("2", "b", TodoStatus::Pending, None)
            ])
        );
        assert_eq!(todo_written(&obj(json!({"todos": "nope"}))), None);
    }
}
