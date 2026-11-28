//! `.canopy/workflows.json`'s workflow and step modes laid over a workflow
//! (`src/core/flowmodes.ts`). `FLOW_MODES_FILE`, `applyModes`, which the
//! workflows list's graph reads, and `parseFlowModes`, which the trigger
//! engine reads the file at a repo's HEAD with (`readFlowModes` in
//! workflows.rs). A file that is not JSON is said without JavaScriptCore's
//! words (`MODES_NOT_JSON`).
//!
//! Modes are the JSON the file holds, `modes[workflow][step]`, the
//! workflow `"*"` for any workflow; a workflow is the JSON `parseWorkflow`
//! makes.

use serde_json::{Value, json};

pub const FLOW_MODES_FILE: &str = ".canopy/workflows.json";

/// `modes[key]` when the object has it as its own key.
fn own<'a>(modes: &'a Value, key: &str) -> Option<&'a Value> {
    modes.as_object()?.get(key)
}

/// `applyModes()`: the workflow with the repo's say over it, without
/// changing the input, and a warning for each entry of its own that names
/// no step.
pub fn apply_modes(wf: &Value, modes: &Value) -> (Value, Vec<String>) {
    let name = wf.get("name").and_then(Value::as_str).unwrap_or("");
    let empty = json!({});
    let specific = own(modes, name).filter(|v| !v.is_null()).unwrap_or(&empty);
    let wildcard = own(modes, "*").filter(|v| !v.is_null()).unwrap_or(&empty);
    let steps: &[Value] = wf
        .get("steps")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice);
    let step_name = |s: &Value| {
        s.get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let names: Vec<String> = steps.iter().map(step_name).collect();
    let warnings: Vec<String> = specific
        .as_object()
        .map(|o| {
            o.keys()
                .filter(|k| !names.contains(k))
                .map(|k| format!("{FLOW_MODES_FILE}: modes.{name}.{k} names no step of {name}"))
                .collect()
        })
        .unwrap_or_default();
    let steps: Vec<Value> = steps
        .iter()
        .map(|step| {
            let n = step_name(step);
            let mode = own(specific, &n)
                .filter(|v| !v.is_null())
                .or_else(|| own(wildcard, &n).filter(|v| !v.is_null()));
            match mode {
                None => step.clone(),
                Some(mode) => {
                    let mut s = step.clone();
                    if let Some(o) = s.as_object_mut() {
                        o.insert("mode".into(), mode.clone());
                        o.insert("modeFrom".into(), json!("repo"));
                    }
                    s
                }
            }
        })
        .collect();
    let mut workflow = wf.clone();
    if let Some(o) = workflow.as_object_mut() {
        o.insert("steps".into(), json!(steps));
    }
    (workflow, warnings)
}

/// What `parse_flow_modes` says of a file that is not JSON. The TypeScript
/// adds JavaScriptCore's words after a colon, which are not copied here.
pub const MODES_NOT_JSON: &str = ".canopy/workflows.json is not JSON";

/// `parseFlowModes()`: the file's text as modes, or why it cannot be; a
/// missing `modes` is empty. Each workflow's steps keep the order the file
/// gave them.
pub fn parse_flow_modes(text: &str) -> Result<Value, String> {
    let value: Value = match crate::jsjson::parse(text) {
        Ok(Some(v)) => v,
        // JavaScriptCore's words for what does not parse are its own and
        // not copied: the caller tells this answer by `MODES_NOT_JSON`
        _ => return Err(MODES_NOT_JSON.to_string()),
    };
    let Some(obj) = value.as_object() else {
        return Err(format!("{FLOW_MODES_FILE} must be an object"));
    };
    let Some(raw_modes) = obj.get("modes") else {
        return Ok(json!({}));
    };
    let Some(raw_modes) = raw_modes.as_object() else {
        return Err(format!(
            "{FLOW_MODES_FILE}: modes must be an object of workflow names"
        ));
    };
    let mut out = serde_json::Map::new();
    for workflow in crate::js::keys(Some(&Value::Object(raw_modes.clone()))) {
        let raw_steps = &raw_modes[workflow];
        let Some(steps) = raw_steps.as_object() else {
            return Err(format!(
                "{FLOW_MODES_FILE}: modes.{workflow} must be an object of step names"
            ));
        };
        let mut picked = serde_json::Map::new();
        for step in crate::js::keys(Some(raw_steps)) {
            let raw = &steps[step];
            match raw.as_str() {
                Some(m @ ("auto" | "manual")) => {
                    picked.insert(step.clone(), json!(m));
                }
                _ => {
                    return Err(format!(
                        "{FLOW_MODES_FILE}: modes.{workflow}.{step} must be auto or manual, not {}",
                        crate::js::template(Some(raw))
                    ));
                }
            }
        }
        out.insert(workflow.clone(), Value::Object(picked));
    }
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::{WorkflowMeta, parse_workflow};

    const SHIP: &str = "---\nblurb: b\n---\n\n## Gates\ncheck: @gates\n\n## Commit\n\ncommit\n\n## Push\nmode: manual\n\npush\n";

    fn ship() -> Value {
        let e = parse_workflow(
            SHIP,
            &WorkflowMeta {
                name: "ship".into(),
                source: "bundled".into(),
                file: "/ship.md".into(),
            },
        );
        e["workflow"].clone()
    }

    fn column(wf: &Value, key: &str) -> Vec<Value> {
        wf["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.get(key).cloned().unwrap_or(Value::Null))
            .collect()
    }

    #[test]
    fn the_workflows_entry_wins_over_star_the_repos_say_is_marked_and_a_mode_can_go_back_to_auto() {
        let wf = ship();
        let (workflow, warnings) = apply_modes(
            &wf,
            &json!({"ship": {"Commit": "manual", "Push": "auto"}, "*": {"Commit": "auto", "Gates": "manual"}}),
        );
        assert_eq!(
            column(&workflow, "mode"),
            [json!("manual"), json!("manual"), json!("auto")]
        );
        assert_eq!(
            column(&workflow, "modeFrom"),
            [json!("repo"), json!("repo"), json!("repo")]
        );
        assert!(warnings.is_empty());
        assert_eq!(
            column(&wf, "mode"),
            [json!("auto"), json!("auto"), json!("manual")]
        );
        assert!(wf["steps"][0].get("modeFrom").is_none());
    }

    #[test]
    fn an_entry_that_names_no_step_is_a_warning_and_star_never_warns() {
        let (workflow, warnings) = apply_modes(
            &ship(),
            &json!({"ship": {"Deploy": "manual"}, "*": {"Nowhere": "manual"}}),
        );
        assert_eq!(
            warnings,
            [format!(
                "{FLOW_MODES_FILE}: modes.ship.Deploy names no step of ship"
            )]
        );
        assert_eq!(
            column(&workflow, "mode"),
            [json!("auto"), json!("auto"), json!("manual")]
        );
    }

    #[test]
    fn no_modes_leaves_the_workflow_as_it_was() {
        let wf = ship();
        assert_eq!(apply_modes(&wf, &json!({})), (wf, vec![]));
    }

    #[test]
    fn a_step_named_after_an_object_property_does_not_inherit_a_mode() {
        let mut wf = ship();
        wf["steps"][1]["name"] = json!("toString");
        let (workflow, _) = apply_modes(&wf, &json!({"ship": {"Commit": "manual"}}));
        assert_eq!(workflow["steps"][1]["mode"], "auto");
    }

    #[test]
    fn the_shape_and_an_empty_file() {
        assert_eq!(
            parse_flow_modes(r#"{"modes":{"ship":{"Push":"manual"},"*":{"Deploy":"manual"}}}"#),
            Ok(json!({ "ship": { "Push": "manual" }, "*": { "Deploy": "manual" } }))
        );
        assert_eq!(parse_flow_modes("{}"), Ok(json!({})));
    }

    #[test]
    fn refuses_s() {
        for (text, error) in [
            ("[]", format!("{FLOW_MODES_FILE} must be an object")),
            (
                r#"{"modes":[]}"#,
                format!("{FLOW_MODES_FILE}: modes must be an object of workflow names"),
            ),
            (
                r#"{"modes":{"ship":"manual"}}"#,
                format!("{FLOW_MODES_FILE}: modes.ship must be an object of step names"),
            ),
            (
                r#"{"modes":{"ship":{"Push":"sometimes"}}}"#,
                format!("{FLOW_MODES_FILE}: modes.ship.Push must be auto or manual, not sometimes"),
            ),
        ] {
            assert_eq!(parse_flow_modes(text), Err(error), "{text}");
        }
    }

    /// The TypeScript checks the words start with the file's name and "is
    /// not JSON: "; JavaScriptCore's words after it are not copied here.
    #[test]
    fn not_json() {
        assert_eq!(parse_flow_modes("{"), Err(MODES_NOT_JSON.to_string()));
        assert!(MODES_NOT_JSON.starts_with(&format!("{FLOW_MODES_FILE} is not JSON")));
    }
}
