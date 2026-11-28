//! What each agent-driven action means (`src/core/actions.ts`): the words,
//! the prompt it turns into, and how a tool call reads in the timeline.
//! STUB: the helpers port replaces this file and keeps these names.

use crate::runtypes::{FlowStepName, RunBranch, WorkspaceScope};
use crate::types::Repo;
use serde_json::{Map, Value};

/// `ActionSpec["mode"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionMode {
    Job,
    Ask,
    Chat,
}

/// `ActionSpec`.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionSpec {
    pub label: String,
    pub verb: String,
    pub blurb: String,
    pub note_placeholder: String,
    pub note_required: bool,
    pub allowed_tools: Vec<String>,
    pub max_turns: i64,
    pub progress: String,
    pub expects_change: bool,
    pub task: String,
    pub mode: ActionMode,
    pub brief: Option<String>,
    pub unattended: Option<String>,
    /// `"plan"`
    pub permission_mode: Option<String>,
    pub flow_step: Option<FlowStepName>,
    pub resume: Option<String>,
    pub message: Option<String>,
    pub detached: bool,
}

/// `ACTIONS[action]`: ask, propose, chat, coordinate, compare.
pub fn action_spec(_action: &str) -> Option<ActionSpec> {
    todo!("helpers port")
}

/// `buildPrompt(repo, spec, note, scope, stage, shared)`.
pub fn build_prompt(
    _repo: &Repo,
    _spec: &ActionSpec,
    _note: &str,
    _scope: Option<&WorkspaceScope>,
    _stage: bool,
    _shared: bool,
) -> String {
    todo!("helpers port")
}

/// `branchPrompt(repo, spec, note, b)` with no work notes.
pub fn branch_prompt(_repo: &Repo, _spec: &ActionSpec, _note: &str, _b: &RunBranch) -> String {
    todo!("helpers port")
}

/// `busyWith`.
pub fn busy_with(name: &str, verb: &str) -> String {
    format!("{name} already has a run going ({verb})")
}

/// `checkoutFull`.
pub fn checkout_full(name: &str, most: usize) -> String {
    format!("{name} has {most} runs going in its checkout; end one first")
}

/// `sharingNote(workflows, runs, where)`.
pub fn sharing_note(_workflows: &[String], _runs: &[String], _place: Option<&str>) -> Option<String> {
    todo!("helpers port")
}

/// `describeTool(name, input, root)`.
pub fn describe_tool(_name: &str, _input: &Map<String, Value>, _root: Option<&str>) -> String {
    todo!("helpers port")
}

/// `toolDetail(name, input, root)`.
pub fn tool_detail(_name: &str, _input: &Map<String, Value>, _root: Option<&str>) -> String {
    todo!("helpers port")
}
