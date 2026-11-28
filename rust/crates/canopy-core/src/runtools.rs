//! The rules a run's canopy tools live under (FR-038,
//! `src/core/runtools.ts`): how many children, how deep, who counts as kin,
//! and what the run's `mcp.json` holds.

use crate::runtypes::Run;
use serde_json::{Map, Value, json};

/// the live children one run may have
pub const RUN_CHILDREN: usize = 3;
/// how deep a chain goes
pub const RUN_DEPTH: i64 = 2;
/// the rule for canopy's own tools (probe P2)
pub const CANOPY_TOOL_RULE: &str = "mcp__canopy__*";
/// a child is a job on a branch
pub const RUN_CHILD_ACTIONS: [&str; 2] = ["ask", "propose"];

/// `mcpRule`: the rule that lets one MCP server's tools run with no ask.
pub fn mcp_rule(server: &str) -> String {
    format!("mcp__{server}__*")
}

/// `childRefusal`: why `parent` may not start a child with `live` going.
pub fn child_refusal(parent: Option<&Run>, live: usize) -> Option<String> {
    let Some(p) = parent else {
        return Some("that run is gone, so it cannot start a child".into());
    };
    if !p.active() {
        return Some(format!(
            "run {} has ended, so it cannot start a child",
            p.id
        ));
    }
    if p.unattended {
        return Some(format!(
            "run {} is unattended, and an unattended run does not start children",
            p.id
        ));
    }
    if p.depth.unwrap_or(0) + 1 >= RUN_DEPTH {
        return Some(format!(
            "run {} is itself a child, and a child does not start children",
            p.id
        ));
    }
    if live >= RUN_CHILDREN {
        return Some(format!(
            "run {} has {live} children going; wait for one to end",
            p.id
        ));
    }
    None
}

/// `McpLaunch`: how a harness that names the server on its command line
/// starts it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpLaunch {
    pub command: String,
    pub args: Vec<String>,
}

/// `areKin`: whether one run is the other's parent.
pub fn are_kin(a: &Run, b: &Run) -> bool {
    a.parent.as_deref() == Some(b.id.as_str()) || b.parent.as_deref() == Some(a.id.as_str())
}

/// `mcpConfigJson`: what a run's `mcp.json` holds.
pub fn mcp_config_json(servers: &Map<String, Value>) -> String {
    format!("{}\n", crate::js::pretty(&json!({ "mcpServers": servers })))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run from the fields a test names over a working one.
    fn run(over: Value) -> Run {
        let mut base = json!({
            "id": "aaaa1111", "repoId": "r", "action": "ask", "verb": "ask", "progress": "working",
            "expectsChange": false, "chat": false, "harness": "claude", "note": "", "status": "working",
            "startedAt": 0, "steps": [], "prompt": null
        });
        for (k, v) in over.as_object().unwrap() {
            base[k] = v.clone();
        }
        serde_json::from_value(base).unwrap()
    }

    #[test]
    fn a_run_at_depth_0_under_the_limit_may_start_a_child() {
        assert_eq!(RUN_CHILDREN, 3);
        assert_eq!(RUN_DEPTH, 2);
        assert_eq!(child_refusal(Some(&run(json!({}))), 0), None);
        assert_eq!(
            child_refusal(Some(&run(json!({"status": "idle"}))), 2),
            None
        );
    }

    #[test]
    fn a_gone_or_ended_parent_an_unattended_one_a_child_and_a_full_house_each_say_why() {
        assert!(child_refusal(None, 0).unwrap().contains("gone"));
        assert!(
            child_refusal(Some(&run(json!({"status": "done"}))), 0)
                .unwrap()
                .contains("has ended")
        );
        assert!(
            child_refusal(Some(&run(json!({"unattended": true}))), 0)
                .unwrap()
                .contains("unattended")
        );
        assert!(
            child_refusal(Some(&run(json!({"depth": 1}))), 0)
                .unwrap()
                .contains("a child does not start children")
        );
        assert!(
            child_refusal(Some(&run(json!({}))), RUN_CHILDREN)
                .unwrap()
                .contains("3 children going")
        );
    }

    #[test]
    fn kin_is_a_parent_and_its_child_either_way_round_and_nothing_wider() {
        let parent = run(json!({"id": "p"}));
        let child = run(json!({"id": "c", "parent": "p"}));
        let sibling = run(json!({"id": "s", "parent": "p"}));
        assert!(are_kin(&parent, &child));
        assert!(are_kin(&child, &parent));
        assert!(!are_kin(&child, &sibling));
        assert!(!are_kin(&parent, &run(json!({"id": "x"}))));
    }

    #[test]
    fn mcp_config_json_is_the_shape_claudes_mcp_config_reads() {
        let servers = json!({"canopy": {"command": "/bin/bun", "args": ["/c/bin/canopy-mcp.ts", "mcp"], "env": {"CANOPY_RUN": "r"}}});
        let text = mcp_config_json(servers.as_object().unwrap());
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            json!({"mcpServers": servers})
        );
        // JSON.stringify(_, null, 2) and a newline
        assert!(text.starts_with("{\n  \"mcpServers\": {\n    \"canopy\": {"));
        assert!(text.ends_with("}\n"));
    }

    #[test]
    fn mcp_json_holds_every_server_it_is_given() {
        let servers = json!({"canopy": {"command": "bun", "args": [], "env": {}}, "pdfcraft": {"type": "stdio", "command": "p", "args": ["mcp"]}});
        let text = mcp_config_json(servers.as_object().unwrap());
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            json!({"mcpServers": servers})
        );
    }

    #[test]
    fn a_servers_rule() {
        assert_eq!(mcp_rule("wiki-memory"), "mcp__wiki-memory__*");
        assert_eq!(CANOPY_TOOL_RULE, mcp_rule("canopy"));
    }
}
