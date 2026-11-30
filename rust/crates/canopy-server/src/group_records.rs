//! Best-of-N group records on disk (`src/server/groups.ts`).
//! Validate the fields Bun checks at adoption and preserve unknown fields.

use canopy_core::actions::ACTION_NAMES;
use canopy_core::group::GROUP_MAX;
use canopy_core::js::sort_order;
use canopy_core::jsjson::{self, Unheld};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;

fn finite(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_f64)
        .is_some_and(|number| number.is_finite())
}

fn integer_at_least(value: Option<&Value>, minimum: f64) -> bool {
    value
        .and_then(Value::as_f64)
        .is_some_and(|number| number.is_finite() && number.fract() == 0.0 && number >= minimum)
}

fn strings(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_array)
        .is_some_and(|items| items.iter().all(Value::is_string))
}

fn verdict(value: &Value) -> bool {
    matches!(value.as_str(), Some("auto" | "land" | "approve"))
}

fn branch_state(value: &Value) -> bool {
    matches!(
        value.as_str(),
        Some("working" | "ready" | "uncommitted" | "nothing" | "stopped" | "failed")
    )
}

fn gates(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    object.get("ok").is_some_and(Value::is_boolean)
        && object.get("red").is_none_or(Value::is_string)
        && object.get("tail").is_none_or(Value::is_string)
}

fn scenarios(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    let score = object.get("score").and_then(Value::as_f64);
    score.is_some_and(|score| {
        score.is_finite()
            && (0.0..=1.0).contains(&score)
            && finite(object.get("passed"))
            && finite(object.get("total"))
    })
}

fn score(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    object.get("branch").is_some_and(Value::is_string)
        && object.get("base").is_some_and(Value::is_string)
        && object.get("state").is_some_and(branch_state)
        && object.get("gates").is_none_or(gates)
        && object.get("scenarios").is_none_or(scenarios)
        && object.get("verdict").is_none_or(verdict)
        && object.get("diffstat").is_none_or(|value| {
            let Some(diffstat) = value.as_object() else {
                return false;
            };
            finite(diffstat.get("files"))
                && finite(diffstat.get("added"))
                && finite(diffstat.get("removed"))
        })
        && object.get("cost").is_none_or(|value| {
            let Some(cost) = value.as_object() else {
                return false;
            };
            finite(cost.get("usd")) && finite(cost.get("tokens"))
        })
}

fn member(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    object.get("run").is_some_and(Value::is_string)
        && object.get("origin").is_some_and(Value::is_string)
        // `profile` is required by the TypeScript check, even when it is null.
        && object
            .get("profile")
            .is_some_and(|value| value.is_null() || value.is_string())
}

fn review_shape(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    if !object.get("run").is_some_and(Value::is_string) {
        return false;
    }
    // The TypeScript predicate short-circuits on a string error and does not
    // inspect ranking/why in that case.
    if object.get("error").is_some_and(Value::is_string) {
        return true;
    }
    strings(object.get("ranking"))
        && object.get("why").is_some_and(|value| {
            value
                .as_object()
                .is_some_and(|why| why.values().all(Value::is_string))
        })
}

fn retry(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    matches!(
        object.get("state").and_then(Value::as_str),
        Some("red" | "conflict" | "moved")
    ) && finite(object.get("updatedAt"))
        && finite(object.get("queuedAt"))
        && integer_at_least(object.get("tries"), 0.0)
}

fn dispatch(value: &Value, winner: &str) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    object.get("winner").and_then(Value::as_str) == Some(winner)
        && match (
            object.get("kind").and_then(Value::as_str),
            object.get("status").and_then(Value::as_str),
        ) {
            (Some("land" | "pr"), Some("pending" | "done")) | (Some("wait"), Some("waiting")) => {
                object.get("retry").is_none_or(retry)
            }
            _ => false,
        }
}

fn is_group_id(id: &str) -> bool {
    let Some(hex) = id.strip_prefix("g-") else {
        return false;
    };
    hex.len() == 8
        && hex
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_group_file(name: &str) -> bool {
    name.strip_suffix(".json").is_some_and(is_group_id)
}

/// `isGroup()`: validate only the shape the group hub depends on.  Unknown
/// fields intentionally do not participate in this check and remain in the
/// returned value.
fn is_group(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    let Some(id) = object.get("id").and_then(Value::as_str) else {
        return false;
    };
    let Some(expected) = object.get("expectedMembers").and_then(Value::as_f64) else {
        return false;
    };
    if !is_group_id(id)
        || !object.get("repoId").is_some_and(Value::is_string)
        || !object.get("repoPath").is_some_and(Value::is_string)
        || !object
            .get("action")
            .and_then(Value::as_str)
            .is_some_and(|action| ACTION_NAMES.contains(&action))
        || !object.get("note").is_some_and(Value::is_string)
        || !object.get("autoLand").is_some_and(Value::is_boolean)
        || !finite(object.get("startedAt"))
        || !expected.is_finite()
        || expected.fract() != 0.0
        || expected < 1.0
        || expected > GROUP_MAX as f64
    {
        return false;
    }

    let Some(members) = object.get("members").and_then(Value::as_array) else {
        return false;
    };
    if members.len() > expected as usize || !members.iter().all(member) {
        return false;
    }
    let origins: HashSet<&str> = members
        .iter()
        .filter_map(|m| m["origin"].as_str())
        .collect();
    if origins.len() != members.len() {
        return false;
    }

    matches!(
        value["state"].as_str(),
        Some("working" | "scoring" | "reviewing" | "picked" | "landed" | "dropped" | "needs-you")
    ) && object
        .get("minimum")
        .is_none_or(|v| v.as_f64().is_some_and(|n| (0.0..=1.0).contains(&n)))
        && object.get("scores").is_none_or(|v| {
            v.as_object()
                .is_some_and(|scores| scores.values().all(score))
        })
        && object
            .get("reviewers")
            .is_none_or(|v| matches!(v.as_f64(), Some(1.0 | 2.0)))
        && object.get("review").is_none_or(review_shape)
        && object.get("secondReview").is_none_or(review_shape)
        && object.get("reason").is_none_or(Value::is_string)
        && object
            .get("winner")
            .is_none_or(|v| v.as_str().is_some_and(|winner| origins.contains(winner)))
        && object
            .get("pickedBy")
            .is_none_or(|v| matches!(v.as_str(), Some("eric" | "reviewer")))
        && object.get("endedAt").is_none_or(|v| finite(Some(v)))
        && object.get("pr").is_none_or(|v| v.as_bool() == Some(true))
        && object.get("_dispatch").is_none_or(|journal| {
            value["winner"]
                .as_str()
                .is_some_and(|winner| dispatch(journal, winner))
        })
        && object.get("keptUntil").is_none_or(|v| {
            v.as_object().is_some_and(|kept| {
                kept.iter()
                    .all(|(origin, until)| origins.contains(origin.as_str()) && finite(Some(until)))
            })
        })
}

fn started_at(value: &Value) -> f64 {
    value
        .get("startedAt")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
}

/// The public projection used by the group routes and landing frames.  The
/// private journal is removed only at the top level; every other field,
/// including fields unknown to this port, is retained and deeply cloned.
pub(crate) fn public_group(record: &Value) -> Value {
    let Some(object) = record.as_object() else {
        return record.clone();
    };
    let mut public = object.clone();
    public.shift_remove("_dispatch");
    Value::Object(public)
}

/// Read valid group records from `landing/groups`.
///
/// A missing directory is the TypeScript server's empty set.  Files with
/// damaged JSON or a bad record shape are left alone and skipped, just as
/// `GroupHub.adopt` does.  A JSON value that JavaScript can parse but serde
/// cannot hold is different: silently skipping it could make a real group
/// disappear, so it is returned as `InvalidData` for the caller to gate.
pub(crate) fn load(dir: &Path) -> io::Result<Vec<Value>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut groups = Vec::new();
    for entry in entries {
        let entry = entry?;
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if !is_group_file(name) {
            continue;
        }
        let Ok(bytes) = fs::read(entry.path()) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let value = match jsjson::parse(&text) {
            Ok(Some(value)) => value,
            Ok(None) => continue,
            Err(Unheld) => {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    format!("{name} holds JSON the Rust port cannot read"),
                ));
            }
        };
        let named = value
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| format!("{id}.json") == name);
        if named && is_group(&value) {
            groups.push(value);
        }
    }
    // `Array.prototype.sort` is stable in Bun.  `sort_by` is stable too, so a
    // tie keeps the directory order that readdir gave the TypeScript hub.
    groups.sort_by(|a, b| sort_order(started_at(b) - started_at(a)));
    Ok(groups)
}

/// Whether `landing/groups` holds any group file whose JSON JavaScript can read
/// but serde cannot hold.
pub(crate) fn has_unheld(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if !is_group_file(name) {
            continue;
        }
        let Ok(bytes) = fs::read(entry.path()) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        if matches!(jsjson::parse(&text), Err(Unheld)) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn group(id: &str, started_at: f64) -> Value {
        json!({
            "id": id,
            "repoId": "repo",
            "repoPath": "/repo",
            "action": "ask",
            "note": "task",
            "autoLand": false,
            "startedAt": started_at,
            "expectedMembers": 1,
            "members": [{"run": "run", "origin": "origin", "profile": null}],
            "state": "working"
        })
    }

    #[test]
    fn no_groups_directory_is_empty() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            load(&root.path().join("groups")).unwrap(),
            Vec::<Value>::new()
        );
    }

    #[test]
    fn filenames_and_records_are_checked_but_unknown_fields_survive() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("groups");
        fs::create_dir_all(&dir).unwrap();

        let mut valid = group("g-1234abcd", 1.0);
        valid
            .as_object_mut()
            .unwrap()
            .insert("futureField".into(), json!({"kept": true}));
        fs::write(dir.join("g-1234abcd.json"), valid.to_string()).unwrap();
        // A valid group under another name is not adopted.
        fs::write(dir.join("g-abcdef12.json"), valid.to_string()).unwrap();
        // Neither a lookalike filename nor malformed JSON is adopted.
        fs::write(dir.join("g-ABCDEF12.json"), valid.to_string()).unwrap();
        fs::write(dir.join("g-00000000.json"), "{").unwrap();
        fs::write(dir.join("other.json"), valid.to_string()).unwrap();

        let loaded = load(&dir).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0]["futureField"]["kept"], json!(true));
    }

    #[test]
    fn invalid_group_fields_are_skipped() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("groups");
        fs::create_dir_all(&dir).unwrap();
        let cases = [
            ("action", json!("fleet")),
            ("expectedMembers", json!(4)),
            (
                "members",
                json!([{"run": "run", "origin": 1, "profile": null}]),
            ),
            (
                "members",
                json!([
                    {"run": "run", "origin": "same", "profile": null},
                    {"run": "run2", "origin": "same", "profile": null}
                ]),
            ),
            ("reviewers", json!(3)),
            ("secondReview", json!({"run": 1})),
            ("pr", json!(false)),
        ];
        for (i, (field, value)) in cases.into_iter().enumerate() {
            let id = format!("g-{i:08x}");
            let mut item = group(&id, i as f64);
            item.as_object_mut().unwrap().insert(field.into(), value);
            fs::write(dir.join(format!("{id}.json")), item.to_string()).unwrap();
        }
        assert!(load(&dir).unwrap().is_empty());
    }

    #[test]
    fn journal_is_retained_on_disk_value_and_removed_by_public_projection() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("groups");
        fs::create_dir_all(&dir).unwrap();
        let mut item = group("g-1234abcd", 1.0);
        let object = item.as_object_mut().unwrap();
        object.insert("state".into(), json!("picked"));
        object.insert("winner".into(), json!("origin"));
        object.insert(
            "_dispatch".into(),
            json!({"winner": "origin", "kind": "pr", "status": "pending"}),
        );
        fs::write(dir.join("g-1234abcd.json"), item.to_string()).unwrap();

        let loaded = load(&dir).unwrap();
        assert!(loaded[0].get("_dispatch").is_some());
        let public = public_group(&loaded[0]);
        assert!(public.get("_dispatch").is_none());
        assert_eq!(public["id"], json!("g-1234abcd"));
    }

    #[test]
    fn records_are_newest_first_and_equal_times_keep_directory_order() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("groups");
        fs::create_dir_all(&dir).unwrap();
        for (id, at) in [
            ("g-00000001", 2.0),
            ("g-00000002", 2.0),
            ("g-00000003", 1.0),
        ] {
            fs::write(dir.join(format!("{id}.json")), group(id, at).to_string()).unwrap();
        }
        let directory_order: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("g-") && name.ends_with(".json"))
            .collect();
        let expected_ties: Vec<String> = directory_order
            .iter()
            .filter(|name| name.as_str() != "g-00000003.json")
            .cloned()
            .collect();
        let loaded = load(&dir).unwrap();
        let ids: Vec<&str> = loaded
            .iter()
            .filter_map(|value| value.get("id").and_then(Value::as_str))
            .collect();
        assert_eq!(ids[2], "g-00000003");
        assert_eq!(
            ids[..2].to_vec(),
            expected_ties
                .iter()
                .map(|name| name.trim_end_matches(".json"))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn serde_unheld_json_is_an_error_not_an_empty_group_list() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("groups");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("g-1234abcd.json"),
            r#"{"id":"g-1234abcd","repoId":"repo","repoPath":"/repo","action":"ask","note":"\ud800","autoLand":false,"startedAt":1,"expectedMembers":1,"members":[{"run":"r","origin":"o","profile":null}],"state":"working"}"#,
        )
        .unwrap();
        let error = load(&dir).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
    }
}
