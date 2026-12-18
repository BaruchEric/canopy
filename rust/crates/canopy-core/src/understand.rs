//! The words of `src/core/understand.ts` (FR-072), as `canopy understand`
//! prints them: graph readers, `understandLine`, `understandHead`,
//! `PREPARING_WORDS` and `isWait`. Run-spec and viewer lifecycle helpers are
//! server-owned; this module keeps their JSON-facing pure pieces here.

use crate::actions::{ActionMode, ActionSpec, tool_set};
use crate::js::{template, truthy};
use serde_json::{Map, Value, json};

/// The vendored Understand-Anything release canopy prepares.
pub const UNDERSTAND_VERSION: &str = "2.10.6";

/// The graph run's action name.
pub const UNDERSTAND_ACTION: &str = "understand";

/// The legacy folder is preferred when a checkout already has it.
pub const UNDERSTAND_FOLDERS: [&str; 2] = [".understand-anything", ".ua"];

/// The inputs shared by the graph run's prompt and permission rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnderstandStart<'a> {
    pub plugin_dir: &'a str,
    pub skill_dir: &'a str,
    pub scripts: &'a [String],
    pub root: &'a str,
    pub folder: &'a str,
    pub how: &'a str,
}

/// `PREPARING_WORDS`: what the page and the CLI say while the plugin is
/// being prepared.
pub const PREPARING_WORDS: &str = "getting Understand-Anything ready on this backend (the first time it installs and builds, a minute or two)";

fn text(v: Option<&Value>) -> Option<String> {
    let s = v?.as_str()?;
    (!s.is_empty()).then(|| s.to_string())
}

fn number(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64).filter(|n| n.is_finite())
}

/// `graphFolder()`: retain the legacy directory whenever it exists.
pub fn graph_folder(legacy_exists: bool) -> &'static str {
    if legacy_exists {
        UNDERSTAND_FOLDERS[0]
    } else {
        UNDERSTAND_FOLDERS[1]
    }
}

/// `parseGraph()`: summarize a graph file without trusting its contents.
pub fn parse_graph(raw: Option<&Value>) -> Value {
    let blank = json!({
        "analyzedAt": null,
        "commit": null,
        "nodes": null,
        "edges": null,
        "files": null,
        "layers": null,
        "tour": null,
    });
    let Some(raw) = raw.and_then(Value::as_object) else {
        let mut result = Map::new();
        result.insert("state".into(), "unknown".into());
        result.extend(blank.as_object().unwrap().clone());
        result.insert(
            "error".into(),
            "knowledge-graph.json is not a graph canopy can read".into(),
        );
        return Value::Object(result);
    };
    let Some(nodes) = raw.get("nodes").and_then(Value::as_array) else {
        let mut result = Map::new();
        result.insert("state".into(), "unknown".into());
        result.extend(blank.as_object().unwrap().clone());
        result.insert(
            "error".into(),
            "knowledge-graph.json is not a graph canopy can read".into(),
        );
        return Value::Object(result);
    };
    let Some(edges) = raw.get("edges").and_then(Value::as_array) else {
        let mut result = Map::new();
        result.insert("state".into(), "unknown".into());
        result.extend(blank.as_object().unwrap().clone());
        result.insert(
            "error".into(),
            "knowledge-graph.json is not a graph canopy can read".into(),
        );
        return Value::Object(result);
    };
    let project = raw.get("project").and_then(Value::as_object);
    let files = nodes
        .iter()
        .filter(|node| {
            node.as_object().and_then(|node| node.get("type"))
                == Some(&Value::String("file".into()))
        })
        .count();
    json!({
        "state": "graph",
        "analyzedAt": text(project.and_then(|project| project.get("analyzedAt"))),
        "commit": text(project.and_then(|project| project.get("gitCommitHash"))),
        "nodes": nodes.len(),
        "edges": edges.len(),
        "files": files,
        "layers": raw.get("layers").and_then(Value::as_array).map(Vec::len),
        "tour": raw.get("tour").and_then(Value::as_array).map(Vec::len),
    })
}

/// `parseMeta()`: the incremental analysis metadata, when it says anything.
pub fn parse_meta(raw: Option<&Value>) -> Option<Value> {
    let raw = raw?.as_object()?;
    let analyzed_at = text(raw.get("lastAnalyzedAt"));
    let commit = text(raw.get("gitCommitHash"));
    (analyzed_at.is_some() || commit.is_some())
        .then(|| json!({ "analyzedAt": analyzed_at, "commit": commit }))
}

/// Overlay `meta.json`'s newer timestamp/commit on a graph summary.
pub fn with_meta(graph: &Value, meta: Option<&Value>) -> Value {
    if graph.get("state").and_then(Value::as_str) != Some("graph") {
        return graph.clone();
    }
    let Some(meta) = meta.and_then(Value::as_object) else {
        return graph.clone();
    };
    let mut graph = graph.clone();
    if let Some(value) = meta.get("analyzedAt").filter(|value| !value.is_null()) {
        graph["analyzedAt"] = value.clone();
    }
    if let Some(value) = meta.get("commit").filter(|value| !value.is_null()) {
        graph["commit"] = value.clone();
    }
    graph
}

/// `graphRun()`: choose the first, incremental or full analysis.
pub fn graph_run(state: &str, full: bool) -> &'static str {
    if full {
        "rebuild"
    } else if state == "none" {
        "make"
    } else {
        "update"
    }
}

/// The label shown for a graph run.
pub fn start_word(how: &str) -> String {
    format!("{how} the graph")
}

/// The permission rules a graph run may use.  The graph folder is the only
/// writable checkout path; the vendored skill's scripts are the only shell
/// commands outside the normal read and git-read rules.
pub fn understand_tools(start: &UnderstandStart<'_>) -> Vec<String> {
    let mut tools = Vec::new();
    for set in ["read", "git-read"] {
        if let Some(rules) = tool_set(set) {
            tools.extend(rules.iter().map(|rule| (*rule).to_string()));
        }
    }
    let dir = format!("{}/{}", start.root, start.folder);
    tools.push(format!("Edit(/{dir}/**)"));
    tools.push(format!("Bash(mkdir -p {dir}:*)"));
    for name in start.scripts {
        if name.ends_with(".py") {
            tools.push(format!("Bash(python {}/{name}:*)", start.skill_dir));
            tools.push(format!("Bash(python3 {}/{name}:*)", start.skill_dir));
        } else {
            tools.push(format!("Bash(node {}/{name}:*)", start.skill_dir));
        }
    }
    tools
}

/// The prompt paragraph sent to the skill's first turn.
pub fn understand_task(start: &UnderstandStart<'_>) -> String {
    let args = if start.how == "rebuild" {
        format!("{} --full", start.root)
    } else {
        start.root.to_string()
    };
    let workflow = match start.how {
        "make" => "There is no graph yet: the skill runs its full analysis.",
        "update" => {
            "A graph is there already: the skill's pre-flight decides how much to redo. If it says the graph is current at this commit, ask with AskUserQuestion as the skill says."
        }
        "rebuild" => "Rebuild the graph from nothing (--full), whatever is there now.",
        _ => "Follow the skill's workflow for this graph run.",
    };
    [
        format!(
            "Task: {} with the understand-anything:understand skill, which canopy loaded for this run (Understand-Anything {UNDERSTAND_VERSION}, from {}). The graph maps the code's files, functions and classes and how they connect, sorted into layers, with a guided tour and a plain-English summary on every node, kept in {}/ at the repository root. Invoke the skill first with the arguments \"{args}\" and follow it.",
            if start.how == "make" {
                "make a knowledge graph of this repository"
            } else {
                match start.how {
                    "update" => "update this repository's knowledge graph",
                    "rebuild" => "rebuild this repository's knowledge graph",
                    _ => "work on this repository's knowledge graph",
                }
            },
            start.plugin_dir,
            start.folder,
        ),
        workflow.into(),
        format!("The project root is {}. The plugin root (PLUGIN_ROOT) is {}; canopy installed and built it, so never install or build it, and skip step 1.5's build.", start.root, start.plugin_dir),
        "Where canopy differs from the skill's own steps:".into(),
        "- Stop once the graph is saved and reported. Do not run /understand-dashboard or anything that serves or opens the graph (no npx, no vite, no browser): canopy serves it in this repository's map section, so end with the skill's report, without a URL.".into(),
        "- Leave two lines out of that report: the closing line about sharing the graph, and the update notice. canopy's copy has no understand-publish skill and no hooks/update-check.mjs, so never run either, and canopy keeps the plugin up to date itself.".into(),
        "- Phase 0.5: use the .understandignore the script writes as it is and go on without waiting for a confirmation.".into(),
        "- Never turn auto-update on: no --auto-update, and leave config.json's autoUpdate as it is.".into(),
        format!("- Write only inside {}/, and commit nothing: canopy keeps the folder out of git.", start.folder),
    ]
    .join("\n")
}

/// The read-mostly action specification for a graph run.
pub fn understand_spec(start: &UnderstandStart<'_>) -> ActionSpec {
    ActionSpec {
        label: start_word(start.how),
        verb: UNDERSTAND_ACTION.into(),
        blurb: "Claude reads the code with Understand-Anything's scripts and subagents and writes a knowledge graph of its files, functions, classes and layers, with a guided tour, into the repo's graph folder (kept out of git). It asks before running anything beyond reading, git's reads and the plugin's own scripts.".into(),
        note_placeholder: "anything the graph should know (optional)".into(),
        note_required: false,
        allowed_tools: understand_tools(start),
        max_turns: 400,
        progress: "understanding".into(),
        expects_change: false,
        task: understand_task(start),
        mode: ActionMode::Ask,
        brief: None,
        unattended: None,
        permission_mode: None,
        flow_step: None,
        resume: None,
        message: None,
        detached: false,
    }
}

/// `parseServerState()`: accept only a state record canopy could have made.
pub fn parse_server_state(raw: Option<&Value>) -> Option<Value> {
    let raw = raw?.as_object()?;
    let pid = number(raw.get("pid"));
    let port = number(raw.get("port"));
    let token = raw.get("token").and_then(Value::as_str);
    let root = raw.get("root").and_then(Value::as_str);
    let key = raw.get("key").and_then(Value::as_str);
    if pid.is_none_or(|pid| pid <= 0.0)
        || port.is_none_or(|port| port <= 0.0 || port > 65_535.0)
        || token.is_none_or(|token| {
            token.len() < 16
                || !token
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        || root.is_none_or(str::is_empty)
        || key.is_none_or(str::is_empty)
    {
        return None;
    }
    Some(json!({
        "pid": raw.get("pid")?,
        "port": raw.get("port")?,
        "token": token?,
        "root": root?,
        "key": key?,
    }))
}

/// `isWait()`: the route's 202 while it prepares the plugin, `{preparing:
/// true, plugin}`.
pub fn is_wait(v: &Value) -> bool {
    v.is_object() && v.get("preparing") == Some(&Value::Bool(true))
}

/// `plural(n, one)`.
fn plural(n: Option<&Value>, one: &str) -> String {
    if n.and_then(Value::as_f64) == Some(1.0) {
        format!("{} {one}", template(n))
    } else {
        format!("{} {one}s", template(n))
    }
}

/// `v !== null`: a missing field is undefined, which is not null.
fn not_null(v: Option<&Value>) -> bool {
    !matches!(v, Some(Value::Null))
}

/// `.replace(/ in (\d+ layers?)$/, ", $1")`: the layers after the files
/// read as a list, not as a third "in".
fn layers_listed(s: &str) -> String {
    let stem = s
        .strip_suffix(" layers")
        .or_else(|| s.strip_suffix(" layer"));
    if let Some(stem) = stem {
        let digits = stem.len() - stem.trim_end_matches(|c: char| c.is_ascii_digit()).len();
        let head = &stem[..stem.len() - digits];
        if digits > 0
            && let Some(before) = head.strip_suffix(" in ")
        {
            return format!("{before}, {}", &s[head.len()..]);
        }
    }
    s.to_string()
}

/// `understandLine(info, ago)`: one line for a checkout's graph. `ago`
/// words a time from its ISO string.
pub fn understand_line(info: &Value, ago: impl Fn(&str) -> String) -> String {
    match info.get("state").and_then(Value::as_str) {
        Some("none") => "no graph yet".into(),
        Some("unknown") => {
            let error = info.get("error");
            if truthy(error) {
                format!("could not read the graph: {}", template(error))
            } else {
                "could not read the graph".into()
            }
        }
        Some("graph") => {
            let (nodes, files, layers) = (info.get("nodes"), info.get("files"), info.get("layers"));
            let mut size = Vec::new();
            if not_null(nodes) {
                size.push(plural(nodes, "node"));
            }
            if not_null(files) {
                size.push(plural(files, "file"));
            }
            if truthy(layers) {
                size.push(plural(layers, "layer"));
            }
            let analyzed = info.get("analyzedAt");
            let made = if truthy(analyzed) {
                format!(", made {}", ago(&template(analyzed)))
            } else {
                String::new()
            };
            let (behind, changed) = (info.get("behind"), info.get("changed"));
            let since = if truthy(behind) {
                let files = if truthy(changed) {
                    format!(", {} changed", plural(changed, "file"))
                } else {
                    String::new()
                };
                format!("; {} since{files}", plural(behind, "commit"))
            } else {
                String::new()
            };
            let size = if size.is_empty() {
                "a graph".to_string()
            } else {
                layers_listed(&size.join(" in "))
            };
            format!("{size}{made}{since}")
        }
        // a state the switch does not name returns undefined, which prints
        _ => "undefined".into(),
    }
}

/// `understandHead()`: the compact state shown beside the section title.
pub fn understand_head(info: Option<&Value>) -> String {
    let Some(info) = info else {
        return String::new();
    };
    if truthy(info.get("run")) {
        return "understanding".into();
    }
    if info
        .get("plugin")
        .and_then(Value::as_object)
        .and_then(|plugin| plugin.get("state"))
        .and_then(Value::as_str)
        == Some("preparing")
    {
        return "getting ready".into();
    }
    match info.get("state").and_then(Value::as_str) {
        Some("graph") => {
            if truthy(info.get("behind")) {
                format!("{} behind", template(info.get("behind")))
            } else {
                "current".into()
            }
        }
        Some("unknown") => "unreadable".into(),
        Some("none") => String::new(),
        _ => "undefined".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn graph() -> Value {
        json!({
            "version": "1.0.0",
            "project": {"name": "shop", "languages": ["typescript"], "frameworks": [], "description": "", "analyzedAt": "2026-11-20T09:00:00.000Z", "gitCommitHash": "a".repeat(40)},
            "nodes": [
                {"id": "file:src/a.ts", "type": "file", "name": "a.ts"},
                {"id": "file:src/b.ts", "type": "file", "name": "b.ts"},
                {"id": "function:src/a.ts:add", "type": "function", "name": "add"}
            ],
            "edges": [{"source": "file:src/b.ts", "target": "file:src/a.ts", "type": "imports"}],
            "layers": [{"id": "core", "name": "Core", "nodeIds": []}],
            "tour": [{"order": 1}, {"order": 2}]
        })
    }

    /// parseGraph() of the test's graph: three nodes, two of them files,
    /// one edge, one layer, a tour of two
    fn base() -> Value {
        json!({"state": "graph", "analyzedAt": "2026-11-20T09:00:00.000Z", "commit": "a".repeat(40),
               "nodes": 3, "edges": 1, "files": 2, "layers": 1, "tour": 2})
    }

    fn with(mut v: Value, more: Value) -> Value {
        for (k, x) in more.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    }

    #[test]
    fn graph_readers_match_bun_and_reject_untrusted_shapes() {
        assert_eq!(
            parse_graph(Some(&graph())),
            json!({"state": "graph", "analyzedAt": "2026-11-20T09:00:00.000Z", "commit": "a".repeat(40), "nodes": 3, "edges": 1, "files": 2, "layers": 1, "tour": 2})
        );
        assert_eq!(
            parse_graph(Some(&json!({"nodes": [], "edges": []}))),
            json!({"state": "graph", "analyzedAt": null, "commit": null, "nodes": 0, "edges": 0, "files": 0, "layers": null, "tour": null})
        );
        for raw in [
            Value::Null,
            json!("x"),
            json!([]),
            json!({"nodes": []}),
            json!({"nodes": {}, "edges": []}),
        ] {
            assert_eq!(parse_graph(Some(&raw))["state"], "unknown");
            assert_eq!(parse_graph(Some(&raw))["nodes"], Value::Null);
            assert_eq!(
                parse_graph(Some(&raw))["error"],
                "knowledge-graph.json is not a graph canopy can read"
            );
        }
    }

    #[test]
    fn meta_folder_run_and_server_state_match_bun() {
        let meta = parse_meta(Some(
            &json!({"lastAnalyzedAt": "2026-11-21T10:00:00.000Z", "gitCommitHash": "b".repeat(40), "version": "1", "analyzedFiles": 2}),
        ));
        assert_eq!(
            meta,
            Some(json!({"analyzedAt": "2026-11-21T10:00:00.000Z", "commit": "b".repeat(40)}))
        );
        assert_eq!(
            with_meta(&parse_graph(Some(&graph())), meta.as_ref())["commit"],
            "b".repeat(40)
        );
        let unread = parse_graph(Some(&Value::Null));
        assert_eq!(with_meta(&unread, meta.as_ref()), unread);
        assert_eq!(parse_meta(Some(&json!({}))), None);
        assert_eq!(parse_meta(Some(&json!("x"))), None);
        assert_eq!(graph_folder(false), ".ua");
        assert_eq!(graph_folder(true), ".understand-anything");
        assert_eq!(graph_run("none", false), "make");
        assert_eq!(graph_run("graph", false), "update");
        assert_eq!(graph_run("unknown", false), "update");
        assert_eq!(graph_run("none", true), "rebuild");
        let ok = json!({"pid": 42, "port": 5180, "token": "0123456789abcdef0123456789abcdef", "root": "/r/shop", "key": "abc123def456"});
        assert_eq!(parse_server_state(Some(&ok)), Some(ok.clone()));
        assert!(parse_server_state(Some(&json!({"pid": 0, "port": 5180, "token": "0123456789abcdef", "root": "/r", "key": "k"}))).is_none());
        assert!(parse_server_state(Some(&json!({"pid": 42, "port": 70000, "token": "0123456789abcdef", "root": "/r", "key": "k"}))).is_none());
        assert!(
            parse_server_state(Some(
                &json!({"pid": 42, "port": 5180, "token": "not hex", "root": "/r", "key": "k"})
            ))
            .is_none()
        );
        assert!(parse_server_state(Some(&json!({"pid": 42, "port": 5180, "token": "0123456789abcdef", "root": "", "key": "k"}))).is_none());
        assert!(parse_server_state(Some(&json!({"pid": 42, "port": 5180, "token": "0123456789ABCDEF", "root": "/r", "key": "k"}))).is_none());
    }

    #[test]
    fn task_tools_and_spec_match_bun() {
        let scripts = vec!["compute-batches.mjs".into(), "merge-batch-graphs.py".into()];
        let start = UnderstandStart {
            plugin_dir: "/c/understand/plugin-2.9.8-abc",
            skill_dir: "/c/understand/plugin-2.9.8-abc/skills/understand",
            scripts: &scripts,
            root: "/r/shop",
            folder: ".ua",
            how: "make",
        };
        let tools = understand_tools(&start);
        assert!(tools.contains(&"Read".into()));
        assert!(tools.contains(&"Bash(git log:*)".into()));
        assert!(tools.contains(&"Edit(//r/shop/.ua/**)".into()));
        assert!(tools.contains(&"Bash(mkdir -p /r/shop/.ua:*)".into()));
        assert!(tools.contains(
            &"Bash(node /c/understand/plugin-2.9.8-abc/skills/understand/compute-batches.mjs:*)"
                .into()
        ));
        assert!(tools.contains(
            &"Bash(python /c/understand/plugin-2.9.8-abc/skills/understand/merge-batch-graphs.py:*)"
                .into()
        ));
        assert!(tools.contains(
            &"Bash(python3 /c/understand/plugin-2.9.8-abc/skills/understand/merge-batch-graphs.py:*)"
                .into()
        ));
        assert!(
            !tools
                .iter()
                .any(|tool| tool.starts_with("Edit(") && !tool.contains("/.ua/"))
        );
        let task = understand_task(&start);
        assert!(task.contains(
            "make a knowledge graph of this repository with the understand-anything:understand skill"
        ));
        assert!(task.contains(&format!("Understand-Anything {UNDERSTAND_VERSION}")));
        assert!(task.contains("Invoke the skill first with the arguments \"/r/shop\""));
        assert!(task.contains("There is no graph yet"));
        assert!(task.contains("never install or build it"));
        assert!(task.contains("Do not run /understand-dashboard"));
        assert!(task.contains("no understand-publish skill and no hooks/update-check.mjs"));
        assert!(task.contains("Phase 0.5"));
        assert!(task.contains("--auto-update"));
        assert!(task.contains("Write only inside .ua/"));
        let rebuild = UnderstandStart {
            how: "rebuild",
            folder: ".understand-anything",
            ..start.clone()
        };
        assert!(understand_task(&rebuild).contains("rebuild this repository's knowledge graph"));
        assert!(understand_task(&rebuild).contains("\"/r/shop --full\""));
        assert!(understand_task(&rebuild).contains("Write only inside .understand-anything/"));
        let spec = understand_spec(&UnderstandStart {
            how: "update",
            ..start.clone()
        });
        assert_eq!(spec.label, "update the graph");
        assert_eq!(spec.verb, "understand");
        assert_eq!(spec.mode, ActionMode::Ask);
        assert!(!spec.note_required);
        assert!(!spec.expects_change);
        assert_eq!(
            spec.allowed_tools,
            understand_tools(&UnderstandStart {
                how: "update",
                ..start.clone()
            })
        );
        assert_eq!(
            spec.task,
            understand_task(&UnderstandStart {
                how: "update",
                ..start
            })
        );
    }

    fn ago(iso: &str) -> String {
        if iso.starts_with("2026-11-20") {
            "3h ago".into()
        } else {
            iso.into()
        }
    }

    #[test]
    fn understand_line_words_each_state() {
        assert_eq!(
            understand_line(&with(base(), json!({"behind": 0, "changed": 0})), ago),
            "3 nodes in 2 files, 1 layer, made 3h ago"
        );
        assert_eq!(
            understand_line(&with(base(), json!({"behind": 4, "changed": 9})), ago),
            "3 nodes in 2 files, 1 layer, made 3h ago; 4 commits since, 9 files changed"
        );
        assert_eq!(
            understand_line(
                &with(base(), json!({"layers": 0, "behind": 1, "changed": 0})),
                ago
            ),
            "3 nodes in 2 files, made 3h ago; 1 commit since"
        );
        assert_eq!(
            understand_line(
                &with(
                    base(),
                    json!({"nodes": null, "files": null, "layers": null, "analyzedAt": null, "behind": null, "changed": null})
                ),
                ago
            ),
            "a graph"
        );
        // parseGraph(null): state unknown with its reason
        let unreadable = json!({"state": "unknown", "analyzedAt": null, "commit": null, "nodes": null, "edges": null,
                                "files": null, "layers": null, "tour": null, "error": "knowledge-graph.json is not a graph canopy can read",
                                "behind": null, "changed": null});
        assert_eq!(
            understand_line(&unreadable, ago),
            "could not read the graph: knowledge-graph.json is not a graph canopy can read"
        );
        let none = json!({"state": "none", "analyzedAt": null, "nodes": null, "edges": null, "files": null, "layers": null, "behind": null, "changed": null});
        assert_eq!(understand_line(&none, ago), "no graph yet");
    }

    #[test]
    fn understand_head_prioritizes_run_prepare_and_graph_state() {
        let ready = json!({"state": "ready"});
        assert_eq!(understand_head(None), "");
        assert_eq!(
            understand_head(Some(
                &json!({"state": "graph", "behind": 0, "run": "r1", "plugin": ready})
            )),
            "understanding"
        );
        assert_eq!(
            understand_head(Some(
                &json!({"state": "none", "behind": null, "run": null, "plugin": {"state": "preparing"}})
            )),
            "getting ready"
        );
        assert_eq!(
            understand_head(Some(
                &json!({"state": "graph", "behind": 0, "run": null, "plugin": {"state": "ready"}})
            )),
            "current"
        );
        assert_eq!(
            understand_head(Some(
                &json!({"state": "graph", "behind": 3, "run": null, "plugin": ready})
            )),
            "3 behind"
        );
        assert_eq!(
            understand_head(Some(
                &json!({"state": "unknown", "behind": null, "run": null, "plugin": ready})
            )),
            "unreadable"
        );
        assert_eq!(
            understand_head(Some(
                &json!({"state": "none", "behind": null, "run": null, "plugin": {"state": "failed", "error": "x"}})
            )),
            ""
        );
    }

    #[test]
    fn the_layers_join_as_a_list_only_after_a_count() {
        assert_eq!(
            understand_line(&with(base(), json!({"files": null, "layers": 4})), ago),
            "3 nodes, 4 layers, made 3h ago"
        );
        assert_eq!(
            understand_line(
                &with(base(), json!({"nodes": null, "files": null, "layers": 2})),
                ago
            ),
            "2 layers, made 3h ago"
        );
        assert_eq!(
            understand_line(&with(base(), json!({"layers": 1.5})), ago),
            "3 nodes in 2 files in 1.5 layers, made 3h ago"
        );
        assert_eq!(understand_line(&json!({"state": "odd"}), ago), "undefined");
    }

    #[test]
    fn is_wait_knows_the_routes_202() {
        assert!(is_wait(
            &json!({"preparing": true, "plugin": {"state": "preparing"}})
        ));
        assert!(!is_wait(&json!({"id": "r1"})));
        assert!(!is_wait(&Value::Null));
        assert!(!is_wait(&json!({"preparing": 1})));
    }
}
