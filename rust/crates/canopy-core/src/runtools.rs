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
        return Some(format!("run {} has ended, so it cannot start a child", p.id));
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
