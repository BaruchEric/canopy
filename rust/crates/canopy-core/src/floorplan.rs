//! Floorplan status, map run specifications and display text (FR-070).

use crate::js::{template, truthy};
use serde_json::Value;

use crate::actions::{ActionMode, ActionSpec, tool_set};
use serde_json::json;

pub const FLOORPLAN_VERSION: &str = "0.11.0";
pub const FLOORPLAN_ACTION: &str = "floorplan";
pub const FLOORPLAN_FOLDER: &str = "floorplan";
pub const FLOORPLAN_SCRIPTS: &[&str] = &[
    "status", "scan", "build", "describe", "refresh", "recent", "plan",
];

pub fn parse_floorplan_status(raw: &Value) -> Value {
    let valid = raw["schema"] == "floorplan/status-result@1";
    let state = match raw["state"].as_str() {
        Some(s @ ("none" | "unbuilt" | "map" | "blueprint" | "blueprint-started")) if valid => s,
        _ => "unknown",
    };
    let mut compared = false;
    let mut changed = 0.0;
    let mut uncommitted = 0.0;
    if valid && let Some(repos) = raw["repos"].as_array() {
        for repo in repos.iter().filter(|r| r["compared"] == true) {
            compared = true;
            changed += repo["changedFiles"].as_f64().unwrap_or(0.0);
            uncommitted += repo["uncommitted"].as_f64().unwrap_or(0.0);
        }
    }
    let number = |k: &str| raw[k].as_number().filter(|_| valid);
    let mut status = json!({"state":state, "builtAt":raw["builtAt"].as_str().filter(|_| valid),
        "files":number("files"), "nodes":number("nodes"),
        "changed":compared.then(|| crate::js::num(changed)), "uncommitted":compared.then(|| crate::js::num(uncommitted))});
    if state == "unknown" {
        status["error"] = json!(if valid {
            raw["error"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("status.mjs could not read the map")
        } else {
            "status.mjs said something canopy cannot read"
        });
    }
    status
}

#[derive(Debug, PartialEq)]
pub struct FloorplanServer {
    pub pid: f64,
    pub port: f64,
    pub token: String,
    pub hash: String,
}

pub fn parse_server_state(raw: &Value) -> Option<FloorplanServer> {
    Some(FloorplanServer {
        pid: raw["pid"].as_f64().filter(|pid| *pid > 0.0)?,
        port: raw["port"]
            .as_f64()
            .filter(|port| *port > 0.0 && *port <= 65535.0)?,
        token: raw["token"]
            .as_str()
            .filter(|token| !token.is_empty())?
            .into(),
        hash: raw["hash"].as_str()?.into(),
    })
}

pub fn is_update(state: &str) -> bool {
    matches!(state, "map" | "blueprint" | "unbuilt" | "blueprint-started")
}

pub fn start_word(state: &str) -> &'static str {
    if is_update(state) {
        "update the map"
    } else {
        "make the map"
    }
}

pub struct FloorplanStart<'a> {
    pub skill_dir: &'a str,
    pub root: &'a str,
    pub update: bool,
    pub developers: bool,
}

pub fn floorplan_tools(skill_dir: &str, root: &str) -> Vec<String> {
    let mut tools: Vec<_> = ["read", "git-read"]
        .into_iter()
        .filter_map(tool_set)
        .flatten()
        .map(|rule| rule.to_string())
        .collect();
    tools.push(format!("Edit(/{root}/{FLOORPLAN_FOLDER}/**)"));
    tools.extend(
        FLOORPLAN_SCRIPTS
            .iter()
            .map(|name| format!("Bash(node {skill_dir}/scripts/{name}.mjs:*)")),
    );
    tools.push(format!("Bash(node {FLOORPLAN_FOLDER}/query.mjs:*)"));
    tools
}

pub fn floorplan_task(start: &FloorplanStart<'_>) -> String {
    let action = if start.update {
        "update this repository's floorplan"
    } else {
        "make a floorplan of this repository"
    };
    let workflow = if start.update {
        r#"A map is there already: refresh it as the skill's "A map already exists?" section says, and describe only what refresh.mjs lists."#
    } else {
        "There is no map yet: follow the skill's first-run workflow."
    };
    let mut lines = vec![
        format!("Task: {action} with the floorplan:floorplan skill, which canopy loaded for this run (Floorplan {FLOORPLAN_VERSION}, from {}). A floorplan is an interactive map of the app's parts, files and endpoints, each with a plain-English name and description, kept in floorplan/ at the repository root. Invoke the skill first and follow it.", start.skill_dir),
        workflow.into(),
        format!("The codebase root is {}.", start.root),
        "Three things differ from the skill's own steps here:".into(),
        "- Skip open.mjs in step 8. canopy serves the map and shows it in this repository's map section once the build is done, so end with the report the skill asks for, without a URL.".into(),
        "- Never add the CLAUDE.local.md note and do not offer it: run build.mjs without --claude-md.".into(),
        "- Write only inside floorplan/, and commit nothing: the folder keeps itself out of git.".into(),
    ];
    if start.developers {
        lines.push(
            r#"Write the map for developers: set "audience": "developers" in architecture.json."#
                .into(),
        );
    }
    lines.join("\n")
}

pub fn floorplan_spec(start: &FloorplanStart<'_>) -> ActionSpec {
    ActionSpec {
        label: if start.update { "update the map" } else { "make the map" }.into(),
        verb: "map".into(),
        blurb: "Claude reads the code with Floorplan's scripts and draws a map of its parts, files and endpoints, each named in plain words, into floorplan/ (kept out of git). It asks before running anything beyond reading, git's reads and Floorplan's own scripts.".into(),
        note_placeholder: "anything the map should know (optional)".into(),
        note_required: false, allowed_tools: floorplan_tools(start.skill_dir, start.root), max_turns: 300,
        progress: "mapping".into(), expects_change: false, task: floorplan_task(start), mode: ActionMode::Ask,
        brief: None, unattended: None, permission_mode: None, flow_step: None, resume: None,
        message: None, detached: false,
    }
}

pub fn floorplan_head(info: &Value) -> String {
    if info.is_null() {
        return String::new();
    }
    if truthy(info.get("run")) {
        return "mapping".into();
    }
    match info["state"].as_str() {
        Some("map") if truthy(info.get("changed")) => {
            format!("{} changed", template(info.get("changed")))
        }
        Some("map") => "current".into(),
        Some("blueprint") => "blueprint".into(),
        Some("none") => String::new(),
        Some("unknown") => "unreadable".into(),
        _ => "unfinished".into(),
    }
}

/// `plural(n, one)`: the count and the word, an s added unless it is 1.
fn plural(n: Option<&Value>, one: &str) -> String {
    let word = if is_one(n) {
        one.to_string()
    } else {
        format!("{one}s")
    };
    format!("{} {word}", template(n))
}

/// `n === 1`.
fn is_one(n: Option<&Value>) -> bool {
    n.and_then(Value::as_f64) == Some(1.0)
}

/// `v !== null`: a missing field is undefined, which is not null.
fn not_null(v: Option<&Value>) -> bool {
    !matches!(v, Some(Value::Null))
}

/// `floorplanLine(info, ago)`: one line for a checkout's map, as the route
/// answers it. `ago` words a time from its ISO string.
pub fn floorplan_line(info: &Value, ago: impl Fn(&str) -> String) -> String {
    let built_at = info.get("builtAt");
    let built = if truthy(built_at) {
        format!(", built {}", ago(&template(built_at)))
    } else {
        String::new()
    };
    let (files, nodes) = (info.get("files"), info.get("nodes"));
    let size = if not_null(files) && not_null(nodes) {
        format!("{} in {}", plural(files, "file"), plural(nodes, "part"))
    } else {
        String::new()
    };
    match info.get("state").and_then(Value::as_str) {
        Some("none") => "no map yet".into(),
        Some("unbuilt") => "architecture.json is written but the map was never built".into(),
        Some("blueprint-started") => "a blueprint was started but never drawn".into(),
        Some("blueprint") => {
            let of = if size.is_empty() {
                String::new()
            } else {
                format!(" of {}", size.replacen("file", "planned file", 1))
            };
            format!("a blueprint{of}{built}")
        }
        Some("unknown") => {
            let error = info.get("error");
            if truthy(error) {
                format!("could not read the map: {}", template(error))
            } else {
                "could not read the map".into()
            }
        }
        Some("map") => {
            let (changed, uncommitted) = (info.get("changed"), info.get("uncommitted"));
            let mut since = Vec::new();
            if truthy(changed) {
                since.push(format!("{} changed since", plural(changed, "file")));
            }
            if truthy(uncommitted) {
                since.push(format!("{} uncommitted", template(uncommitted)));
            }
            let size = if size.is_empty() { "a map" } else { &size };
            let since = if since.is_empty() {
                String::new()
            } else {
                format!("; {}", since.join(", "))
            };
            format!("{size}{built}{since}")
        }
        // a state the switch does not name returns undefined, which prints
        _ => "undefined".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn status_preserves_build_facts_and_counts_compared_repos_only() {
        let st = parse_floorplan_status(
            &json!({"schema":"floorplan/status-result@1","state":"map","builtAt":"date","files":412,"nodes":7,
            "repos":[{"compared":true,"changedFiles":9,"uncommitted":2},{"compared":true,"uncommitted":1},{"compared":false,"changedFiles":20}]}),
        );
        assert_eq!(
            st,
            json!({"state":"map","builtAt":"date","files":412,"nodes":7,"changed":9,"uncommitted":3})
        );
        let blank =
            parse_floorplan_status(&json!({"schema":"floorplan/status-result@1","state":"none"}));
        assert_eq!(blank, base(json!({"state":"none"})));
        for invalid in [
            Value::Null,
            json!({"schema":"other","state":"map","files":2}),
        ] {
            assert_eq!(
                parse_floorplan_status(&invalid),
                base(
                    json!({"state":"unknown","error":"status.mjs said something canopy cannot read"})
                )
            );
        }
        for (state, reason, expected) in [
            ("unknown", "bad json", "bad json"),
            ("sideways", "", "status.mjs could not read the map"),
        ] {
            assert_eq!(
                parse_floorplan_status(
                    &json!({"schema":"floorplan/status-result@1","state":state,"error":reason})
                )["error"],
                expected
            );
        }
    }

    #[test]
    fn only_valid_server_records_are_read() {
        let raw = json!({"pid":41,"port":4378,"token":"abc","hash":"h1","url":"other"});
        let state = parse_server_state(&raw).unwrap();
        assert_eq!(
            (
                state.pid,
                state.port,
                state.token.as_str(),
                state.hash.as_str()
            ),
            (41.0, 4378.0, "abc", "h1")
        );
        for (key, bad) in [
            ("port", json!(70000)),
            ("pid", json!(0)),
            ("token", json!("")),
            ("hash", Value::Null),
        ] {
            let mut value = raw.clone();
            value[key] = bad;
            assert!(parse_server_state(&value).is_none());
        }
        assert!(parse_server_state(&json!("server")).is_none());
    }

    #[test]
    fn run_uses_the_map_skill_and_limits_writes_to_the_map_folder() {
        let start = FloorplanStart {
            skill_dir: "/plugin/skill",
            root: "/repo",
            update: false,
            developers: false,
        };
        let spec = floorplan_spec(&start);
        for rule in [
            "Read",
            "Bash(git status:*)",
            "Edit(//repo/floorplan/**)",
            "Bash(node floorplan/query.mjs:*)",
        ] {
            assert!(spec.allowed_tools.iter().any(|s| s == rule));
        }
        for script in FLOORPLAN_SCRIPTS {
            assert!(
                spec.allowed_tools
                    .contains(&format!("Bash(node /plugin/skill/scripts/{script}.mjs:*)"))
            );
        }
        assert!(
            spec.allowed_tools
                .iter()
                .all(|s| !s.starts_with("Write(") && !s.contains("open.mjs"))
        );
        assert!(matches!(spec.mode, ActionMode::Ask));
        assert_eq!(
            (spec.verb.as_str(), spec.progress.as_str(), spec.max_turns),
            ("map", "mapping", 300)
        );
        assert!(!spec.expects_change && !spec.note_required);
        for part in [
            "make a floorplan of this repository with the floorplan:floorplan skill",
            "first-run workflow",
            "The codebase root is /repo.",
            "Skip open.mjs",
            "without --claude-md",
        ] {
            assert!(spec.task.contains(part));
        }
        assert!(!spec.task.contains("audience"));
        let again = floorplan_task(&FloorplanStart {
            update: true,
            developers: true,
            ..start
        });
        for part in [
            "update this repository's floorplan",
            "A map already exists?",
            r#""audience": "developers""#,
        ] {
            assert!(again.contains(part));
        }
    }

    #[test]
    fn heads_and_start_labels_cover_every_state() {
        for (state, head, label) in [
            ("none", "", "make the map"),
            ("unknown", "unreadable", "make the map"),
            ("map", "current", "update the map"),
            ("blueprint", "blueprint", "update the map"),
            ("unbuilt", "unfinished", "update the map"),
            ("blueprint-started", "unfinished", "update the map"),
        ] {
            assert_eq!(floorplan_head(&json!({"state":state,"changed":0})), head);
            assert_eq!(start_word(state), label);
        }
        assert_eq!(floorplan_head(&Value::Null), "");
        assert_eq!(
            floorplan_head(&json!({"state":"map","changed":4})),
            "4 changed"
        );
        assert_eq!(
            floorplan_head(&json!({"state":"map","changed":4,"run":"r1"})),
            "mapping"
        );
    }

    /// the test's `ago`: "at" and the hour and minute of the ISO time
    fn ago(iso: &str) -> String {
        format!("at {}", iso.get(11..16).unwrap_or(""))
    }

    fn base(more: Value) -> Value {
        let mut v = json!({"builtAt": null, "files": null, "nodes": null, "changed": null, "uncommitted": null});
        for (k, x) in more.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    }

    #[test]
    fn a_map_says_its_size_its_age_and_what_changed_since() {
        let map = |more: Value| {
            let mut v = base(
                json!({"state": "map", "builtAt": "2026-11-20T10:00:00.000Z", "files": 412, "nodes": 7}),
            );
            for (k, x) in more.as_object().unwrap() {
                v[k] = x.clone();
            }
            v
        };
        assert_eq!(
            floorplan_line(&map(json!({"changed": 0, "uncommitted": 0})), ago),
            "412 files in 7 parts, built at 10:00"
        );
        assert_eq!(
            floorplan_line(&map(json!({"changed": 1, "uncommitted": 3})), ago),
            "412 files in 7 parts, built at 10:00; 1 file changed since, 3 uncommitted"
        );
        assert_eq!(
            floorplan_line(&map(json!({"files": 1, "nodes": 1})), ago),
            "1 file in 1 part, built at 10:00"
        );
    }

    #[test]
    fn the_other_states_say_what_is_there() {
        assert_eq!(
            floorplan_line(&base(json!({"state": "none"})), ago),
            "no map yet"
        );
        assert_eq!(
            floorplan_line(
                &base(
                    json!({"state": "blueprint", "files": 30, "nodes": 4, "builtAt": "2026-11-20T09:30:00.000Z"})
                ),
                ago
            ),
            "a blueprint of 30 planned files in 4 parts, built at 09:30"
        );
        assert_eq!(
            floorplan_line(&base(json!({"state": "unknown", "error": "boom"})), ago),
            "could not read the map: boom"
        );
        assert!(floorplan_line(&base(json!({"state": "unbuilt"})), ago).contains("never built"));
        assert_eq!(floorplan_line(&base(json!({"state": "map"})), ago), "a map");
        assert_eq!(
            floorplan_line(&base(json!({"state": "unknown"})), ago),
            "could not read the map"
        );
        assert_eq!(
            floorplan_line(&base(json!({"state": "blueprint-started"})), ago),
            "a blueprint was started but never drawn"
        );
        assert_eq!(floorplan_line(&json!({"state": "odd"}), ago), "undefined");
    }
}
