//! The coordinator's pure half (`src/core/coordinator.ts`, FR-010): checking a
//! plan it proposes, editing cards, which queued cards start now, settling
//! children (runs, flows, groups, kept trees, incubator projects), the notes a
//! settled card sends back into its chat, the goal's anchor and file names, and
//! the facts line and counts a UI or CLI prints.

use crate::group::GROUP_MAX;
use crate::harness::{takes_effort, takes_model};
use crate::js::{field, list_at, str_at, template, truthy, truthy_at};
use crate::landing::{in_queue, land_word, sent_back};
use crate::loadout::{DEFAULT_PROVIDER, LoadoutsInfo};
use crate::pathx::{js_len, js_squash_ws, js_trim};
use crate::runtypes::is_run_active;
use crate::sprout::{input_type, is_seed_id};
use crate::treewords::is_branch_name;
use crate::types::Repo;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

/// `NO_LOADOUT` (`core/types.ts`): the loadout that is none, not even the
/// one the repo, machine or kit would give.
pub const NO_LOADOUT: &str = "none";

/// tasks one plan call may add
pub const MAX_PLAN: usize = 8;
/// tasks one coordinator may hold in all
pub const MAX_TASKS: usize = 20;
/// children working at once per coordinator: the fleet's cap (`FLEET_CONCURRENCY`)
pub const COORD_AT_ONCE: usize = 3;
pub const MAX_TITLE: usize = 120;
pub const MAX_NOTE: usize = 4000;

/// Limits for a goal started from canopy's top (`GOAL_LIMITS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GoalLimits {
    pub goal: usize,
    pub repos: usize,
    pub files: usize,
    pub bytes: usize,
}

/// what a goal started from the top may carry: its text, the repos it names,
/// the files it brings, and their bytes in all (25 MB)
pub const GOAL_LIMITS: GoalLimits = GoalLimits {
    goal: 20_000,
    repos: 20,
    files: 10,
    bytes: 26_214_400,
};

/// `GOAL_ANCHOR`: the stand-in repo a top goal's coordinator is held at.
pub const GOAL_ANCHOR: &str = "~goal";

/// the characters of a child's result line a settle note keeps, its head
/// and its tail together (`one_line`)
pub const RESULT_CHARS: usize = 1200;

/// outcomes that may turn `landed` after the card settled, when Eric lands
/// the branch or merges its PR later (`MAY_LAND_LATER`)
pub const MAY_LAND_LATER: &[&str] = &["ready", "PR opened", "winner picked"];

/// How a project card reads when its sprout is dismissed (`PROJECT_GONE`).
pub const PROJECT_GONE: &str = "the project was dismissed";

/// what a note's last line starts with: every card's state as it is said
pub const CARDS_NOW: &str = "cards now: ";

/// Every outcome word `childOutcome` and `groupSettled` produce.
pub const OUTCOME_WORDS: &[&str] = &[
    "landed",
    "ready",
    "PR opened",
    "PR closed",
    "sent back",
    "failed",
    "stopped",
    "uncommitted",
    "plan turned down",
    "no change",
    "waiting for capacity",
    "winner picked",
    "needs you",
    "dropped",
];

/// `isProjectCard()`: a card that makes a new project in the incubator rather
/// than starting a run (FR-067 plan 3).
pub fn is_project_card(t: &Value) -> bool {
    t.get("action").and_then(Value::as_str) == Some("project")
}

/// `isRunCard()`: whether a card starts a run of its own: any card but a
/// project card.
pub fn is_run_card(t: &Value) -> bool {
    !is_project_card(t)
}

/// Where a card works, in a note's words: its repo, or that it makes a new
/// project.
fn card_where(t: &Value) -> String {
    if is_project_card(t) {
        "new project".into()
    } else {
        format!("repo {}", field(t, "repo"))
    }
}

/// Whether `obj[key]` is present and not `null`.
fn has_defined(v: &Value, key: &str) -> bool {
    v.get(key).is_some_and(|x| !x.is_null())
}

fn non_empty_trim(s: Option<&str>) -> Option<&str> {
    s.map(js_trim).filter(|s| !s.is_empty())
}

/// Where a known repo lives on this backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoLocation {
    Local,
    Remote,
}

/// Who proposed or edited a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanBy {
    Coordinator,
    Person,
}

/// A workflow entry a card in a repo may name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanWorkflow {
    pub name: String,
    pub from_repo: bool,
}

/// What a plan or an edit is checked against (`PlanContext`).
pub struct PlanContext<'a> {
    pub known: &'a dyn Fn(&str) -> Option<RepoLocation>,
    /// every card the coordinator holds now
    pub cards: &'a [Value],
    /// the number the next new card takes: the plan's cards are `t<next>`, `t<next+1>`, ...
    pub next: usize,
    pub loadouts: &'a LoadoutsInfo,
    /// the workflows a card in this repo may name
    pub workflows: &'a dyn Fn(&str) -> Vec<PlanWorkflow>,
    pub by: PlanBy,
    /// the goal's file names, which a card's `files` may list (empty for a repo-card goal)
    pub files: &'a [String],
    /// whether a repo id is itself a kept worktree, which no card may name as its repo
    pub tree_card: &'a dyn Fn(&str) -> bool,
    /// why this backend's incubator cannot take a new project now, in the
    /// server's own words, or None when it can; every project card is refused
    /// with them (FR-067 plan 3)
    pub projects: &'a dyn Fn() -> Option<String>,
}

/// the fields a project card refuses: it starts no run, so nothing shapes one
const NOT_ON_A_PROJECT: &[&str] = &["times", "workflow", "workflowRepo", "tree", "equip"];

const EQUIP_KEYS: &[&str] = &["loadout", "model", "effort", "skills", "mcp", "provider"];

/// One text field of a task, trimmed, or why it cannot be.
fn text(
    t: &Map<String, Value>,
    at: &str,
    key: &str,
    max: usize,
) -> Result<String, String> {
    let Some(v) = t.get(key).and_then(Value::as_str) else {
        return Err(format!("{at}.{key} must be text"));
    };
    let s = js_trim(v);
    if s.is_empty() {
        return Err(format!("{at}.{key} is empty"));
    }
    if js_len(s) > max {
        return Err(format!("{at}.{key} is over {max} characters"));
    }
    Ok(s.to_string())
}

/// A card's `equip` off the wire: a coordinator names a loadout and nothing
/// else; Eric may override the loadout's model, effort, skills, servers and
/// provider, and only with what the loadout's harness takes. `none` says
/// the card takes no loadout, not even the one it would inherit (FR-069).
fn check_equip(v: &Value, at: &str, ctx: &PlanContext<'_>) -> Result<Option<Value>, String> {
    let Some(obj) = v.as_object() else {
        return Err(format!("{at}.equip must be an object"));
    };
    for k in crate::js::keys(Some(v)) {
        if !EQUIP_KEYS.contains(&k.as_str()) {
            return Err(format!("{at}.equip.{k}: not a card field"));
        }
    }
    let has_other_fields = obj.keys().any(|k| k != "loadout");
    if ctx.by == PlanBy::Coordinator && has_other_fields {
        return Err(format!(
            "{at}.equip: a coordinator names a loadout; its fields are Eric's"
        ));
    }
    let Some(name_val) = obj.get("loadout") else {
        if has_other_fields {
            return Err(format!(
                "{at}.equip: name a loadout before changing its fields"
            ));
        }
        return Ok(None);
    };
    let Some(name) = name_val.as_str().filter(|s| !s.is_empty()) else {
        return Err(format!("{at}.equip.loadout must be a loadout name"));
    };
    if name == NO_LOADOUT {
        if has_other_fields {
            return Err(format!("{at}.equip: {NO_LOADOUT} takes no fields"));
        }
        return Ok(Some(json!({ "loadout": NO_LOADOUT })));
    }
    let Some(lo) = ctx.loadouts.loadouts.iter().find(|l| l.name == name) else {
        return Err(format!("{at}.equip.loadout: no loadout {name} in kit.json"));
    };
    let mut equip = Map::new();
    equip.insert("loadout".into(), json!(name));
    if lo.harness != "claude" && (obj.contains_key("skills") || obj.contains_key("mcp")) {
        let who = if lo.harness == "antigravity" {
            "an Antigravity"
        } else {
            "a codex"
        };
        return Err(format!(
            "{at}.equip: {who} loadout takes no skills or servers"
        ));
    }
    if let Some(model) = obj.get("model") {
        if model
            .as_str()
            .is_none_or(|m| !takes_model(&lo.harness, m))
        {
            return Err(format!(
                "{at}.equip.model: {} does not take {}",
                lo.harness,
                template(Some(model))
            ));
        }
        equip.insert("model".into(), model.clone());
    }
    if let Some(effort) = obj.get("effort") {
        if effort
            .as_str()
            .is_none_or(|e| !takes_effort(&lo.harness, e))
        {
            return Err(format!(
                "{at}.equip.effort: {} does not take {}",
                lo.harness,
                template(Some(effort))
            ));
        }
        equip.insert("effort".into(), effort.clone());
    }
    for k in ["skills", "mcp"] {
        let Some(l) = obj.get(k) else { continue };
        let ok = l
            .as_array()
            .is_some_and(|xs| xs.iter().all(|x| x.as_str().is_some_and(|s| !s.is_empty())));
        if !ok {
            return Err(format!("{at}.equip.{k} must be a list of names"));
        }
        equip.insert(k.into(), l.clone());
    }
    if let Some(provider) = obj.get("provider") {
        if provider.as_str() == Some(DEFAULT_PROVIDER) {
            equip.insert("provider".into(), json!(DEFAULT_PROVIDER));
        } else {
            let found = provider.as_str().and_then(|id| {
                ctx.loadouts
                    .providers
                    .as_deref()?
                    .iter()
                    .find(|p| p.id == id)
            });
            let Some(p) = found else {
                return Err(format!(
                    "{at}.equip.provider: no provider {} in kit.json",
                    template(Some(provider))
                ));
            };
            if p.harness != lo.harness {
                return Err(format!(
                    "{at}.equip.provider: {} is a {} provider; {} runs {}",
                    p.id, p.harness, lo.name, lo.harness
                ));
            }
            equip.insert("provider".into(), json!(p.id));
        }
    }
    Ok(Some(Value::Object(equip)))
}

/// Why a card's loadout cannot run what the card asks of it, or None: plan,
/// then build and every step of a card's flow need Claude Code, so a codex
/// loadout fits neither. A loadout kit.json no longer holds is not read.
fn harness_refusal(
    at: &str,
    loadout: Option<&str>,
    action: Option<&str>,
    workflow: Option<&Value>,
    ctx: &PlanContext<'_>,
) -> Option<String> {
    let lo = loadout.and_then(|name| ctx.loadouts.loadouts.iter().find(|l| l.name == name))?;
    if lo.harness == "claude" {
        return None;
    }
    if workflow.is_some_and(|w| !w.is_null()) {
        return Some(format!(
            "{at}.equip.loadout: {} runs {}; a card's flow needs Claude Code",
            lo.name, lo.harness
        ));
    }
    if action == Some("propose") {
        return Some(format!(
            "{at}.equip.loadout: {} runs {}; plan, then build needs Claude Code",
            lo.name, lo.harness
        ));
    }
    None
}

/// The repo a card runs in, or why it cannot be. A project card names
/// none (or the goal's anchor) and takes no field that shapes a run; it is
/// kept at the anchor. Any other card names a local repo that is neither
/// an incubator seed nor a kept worktree, and asks or plans, then builds.
fn card_repo(
    t: &Map<String, Value>,
    at: &str,
    ctx: &PlanContext<'_>,
    holds: Option<&str>,
) -> Result<(String, String), String> {
    let repo = t.get("repo");
    let action = t.get("action").and_then(Value::as_str);
    if action == Some("project") {
        if repo.is_some() && repo.and_then(Value::as_str) != Some(GOAL_ANCHOR) {
            return Err(format!("{at}.repo: a project card names no repo"));
        }
        if NOT_ON_A_PROJECT.iter().any(|k| t.contains_key(*k)) {
            return Err(format!(
                "{at}: a project card takes no times, workflow, tree or loadout"
            ));
        }
        return Ok((GOAL_ANCHOR.into(), "project".into()));
    }
    let Some(repo) = repo.and_then(Value::as_str).filter(|s| !s.is_empty()) else {
        return Err(format!("{at}.repo must be a repo id"));
    };
    let held = holds == Some(repo);
    let where_ = if held {
        Some(RepoLocation::Local)
    } else {
        (ctx.known)(repo)
    };
    match where_ {
        None => return Err(format!("{at}.repo: no repo {repo} on this backend")),
        Some(RepoLocation::Remote) => {
            return Err(format!(
                "{at}.repo: {repo} is on another host; a task runs in a local repo"
            ));
        }
        Some(RepoLocation::Local) => {}
    }
    // the incubator's agents build a seed; nothing of a goal does (the leaf rule)
    if !held && is_seed_id(repo) {
        return Err(format!(
            "{at}.repo: {repo} is an incubator seed; a card cannot work in it"
        ));
    }
    // a tree's own card is no checkout to cut a branch from or to name a tree on
    if !held && (ctx.tree_card)(repo) {
        return Err(format!(
            "{at}.repo: {repo} is a kept worktree; name its repo and put the branch in \"tree\""
        ));
    }
    let Some(action) = action.filter(|a| *a == "propose" || *a == "ask") else {
        return Err(format!("{at}.action must be propose, ask or project"));
    };
    Ok((repo.into(), action.into()))
}

/// One card off the wire, checked on its own. `self_id` is the id it will have
/// and `ids` every id its `after` may name.
fn check_card(
    t: &Value,
    at: &str,
    self_id: &str,
    ids: &HashSet<String>,
    ctx: &PlanContext<'_>,
    extra_files: &[String],
    holds: Option<&str>,
) -> Result<Value, String> {
    let Some(obj) = t.as_object() else {
        return Err(format!("{at} must be an object"));
    };
    let title = text(obj, at, "title", MAX_TITLE)?;
    let note = text(obj, at, "note", MAX_NOTE)?;
    let (repo, action) = card_repo(obj, at, ctx, holds)?;
    let mut times_kept: Option<u64> = None;
    if let Some(times) = obj.get("times") {
        let valid = times.as_f64().filter(|n| {
            n.is_finite() && n.fract() == 0.0 && *n >= 1.0 && *n <= GROUP_MAX as f64
        });
        let Some(n) = valid else {
            return Err(format!("{at}.times must be 1 to {GROUP_MAX}"));
        };
        if n > 1.0 {
            times_kept = Some(n as u64);
        }
    }
    let mut out = Map::new();
    out.insert("title".into(), json!(title));
    out.insert("repo".into(), json!(repo));
    out.insert("note".into(), json!(note));
    out.insert("action".into(), json!(action));
    if let Some(times) = times_kept {
        out.insert("times".into(), json!(times));
    }

    if let Some(eq) = obj.get("equip")
        && let Some(got) = check_equip(eq, at, ctx)?
    {
        out.insert("equip".into(), got);
    }

    if let Some(wf) = obj.get("workflow") {
        let Some(workflow) = wf.as_str().filter(|s| !s.is_empty()) else {
            return Err(format!("{at}.workflow must be a workflow name"));
        };
        let own = obj.get("workflowRepo");
        if own.is_some() && own != Some(&Value::Bool(true)) {
            return Err(format!("{at}.workflowRepo must be true"));
        }
        let own_true = own == Some(&Value::Bool(true));
        if own_true && ctx.by == PlanBy::Coordinator {
            return Err(format!(
                "{at}.workflowRepo: a repo's own workflow is Eric's to pick"
            ));
        }
        let all = (ctx.workflows)(&repo);
        let named: Vec<&PlanWorkflow> = all.iter().filter(|w| w.name == workflow).collect();
        // a coordinator gets the bundled or user workflow of that name, never the repo's
        let matched = match ctx.by {
            PlanBy::Coordinator => named.iter().find(|w| !w.from_repo).copied(),
            PlanBy::Person => {
                if own_true {
                    named.iter().find(|w| w.from_repo).copied()
                } else {
                    named
                        .iter()
                        .find(|w| !w.from_repo)
                        .or_else(|| named.first())
                        .copied()
                }
            }
        };
        let Some(m) = matched else {
            return Err(format!("{at}.workflow: no workflow {workflow} for {repo}"));
        };
        if out.contains_key("times") {
            return Err(format!("{at}: a card with a workflow starts one run"));
        }
        out.insert("workflow".into(), json!(workflow));
        if m.from_repo {
            out.insert("workflowRepo".into(), json!(true));
        }
    }

    if let Some(after) = obj.get("after") {
        let Some(arr) = after.as_array().filter(|xs| xs.iter().all(Value::is_string)) else {
            return Err(format!("{at}.after must be a list of card ids"));
        };
        let mut seen = HashSet::new();
        for item in arr {
            let id = item.as_str().unwrap_or("");
            if id == self_id {
                return Err(format!("{at}.after: a card cannot wait for itself"));
            }
            if !seen.insert(id) {
                return Err(format!("{at}.after: {id} is named twice"));
            }
            if !ids.contains(id) {
                return Err(format!("{at}.after: no card {id}"));
            }
        }
        if !arr.is_empty() {
            out.insert("after".into(), after.clone());
        }
    }

    if let Some(files) = obj.get("files") {
        let Some(arr) = files.as_array().filter(|xs| xs.iter().all(Value::is_string)) else {
            return Err(format!(
                "{at}.files must be a list of the goal's file names"
            ));
        };
        if arr.len() > GOAL_LIMITS.files {
            return Err(format!("{at}.files: at most {} files", GOAL_LIMITS.files));
        }
        let no_goal_files = ctx.files.is_empty() && extra_files.is_empty();
        let mut deduped: Vec<String> = Vec::new();
        for item in arr {
            let name = item.as_str().unwrap_or("");
            if no_goal_files {
                return Err(format!("{at}.files: the goal has no files"));
            }
            if !ctx.files.iter().any(|f| f == name) && !extra_files.iter().any(|f| f == name) {
                return Err(format!("{at}.files: the goal has no file {name}"));
            }
            if !deduped.iter().any(|x| x == name) {
                deduped.push(name.to_string());
            }
        }
        if !deduped.is_empty() {
            if out.contains_key("times") || out.contains_key("workflow") {
                return Err(format!(
                    "{at}.files: a card with files runs once, without a workflow"
                ));
            }
            out.insert("files".into(), json!(deduped));
        }
    }

    if let Some(tree) = obj.get("tree") {
        let Some(tree) = tree.as_str() else {
            return Err(format!("{at}.tree must be a branch name"));
        };
        if !is_branch_name(tree) {
            return Err(format!("{at}.tree: {tree} is not a branch name git accepts"));
        }
        if out.contains_key("times") || out.contains_key("workflow") {
            return Err(format!(
                "{at}.tree: a card in a tree runs once, without a workflow"
            ));
        }
        out.insert("tree".into(), json!(tree));
    }

    let out_val = Value::Object(out);
    if is_project_card(&out_val) {
        for item in list_at(&out_val, "files") {
            let name = item.as_str().unwrap_or("");
            if input_type("", name).is_none() {
                return Err(format!(
                    "{at}.files: the incubator takes audio, images, pdf, text and markdown; {name} is none of them"
                ));
            }
        }
        if let Some(no) = (ctx.projects)() {
            return Err(format!("{at}: {no}"));
        }
    }
    let loadout_name = out_val
        .get("equip")
        .and_then(|e| str_at(e, "loadout"));
    if let Some(refused) = harness_refusal(
        at,
        loadout_name,
        str_at(&out_val, "action"),
        out_val.get("workflow"),
        ctx,
    ) {
        return Err(refused);
    }
    Ok(out_val)
}

fn and_list(ids: &[String]) -> String {
    if ids.len() < 2 {
        ids.first().cloned().unwrap_or_default()
    } else {
        format!(
            "{} and {}",
            ids[..ids.len() - 1].join(", "),
            ids[ids.len() - 1]
        )
    }
}

/// The cards in a loop of `after`s that `start` is part of, in the order the
/// walk first finds them, or None when `start` waits for no loop through itself.
fn wait_loop(start: &str, after: &HashMap<String, Vec<String>>) -> Option<Vec<String>> {
    let mut path: Vec<String> = Vec::new();
    let mut dead: HashSet<String> = HashSet::new();
    fn walk(
        id: &str,
        start: &str,
        after: &HashMap<String, Vec<String>>,
        path: &mut Vec<String>,
        dead: &mut HashSet<String>,
    ) -> bool {
        if id == start && !path.is_empty() {
            return true;
        }
        if dead.contains(id) || path.iter().any(|p| p == id) {
            return false;
        }
        path.push(id.to_string());
        if let Some(nexts) = after.get(id) {
            for n in nexts {
                if walk(n, start, after, path, dead) {
                    return true;
                }
            }
        }
        path.pop();
        dead.insert(id.to_string());
        false
    }
    if walk(start, start, after, &mut path, &mut dead) {
        Some(path)
    } else {
        None
    }
}

fn str_list_at(v: &Value, key: &str) -> Vec<String> {
    list_at(v, key)
        .iter()
        .filter_map(Value::as_str)
        .map(String::from)
        .collect()
}

/// `validatePlan()`: a plan's tasks off the wire, checked against the limits:
/// at most 8 in a call and 20 in all, a title of at most 120 characters, a
/// note of at most 4000, `propose` or `ask` in a repo this backend knows on
/// this machine (never a seed or a kept worktree), or `project` with no repo,
/// which the incubator must be able to take and which carries only `files` it
/// reads and `after`; a `times` of 1 to `GROUP_MAX`, and the card fields: an
/// `equip` (a coordinator names only a loadout), a `workflow` the repo can run
/// (alone in its card, never with `times`) and an `after` of cards that exist,
/// in the plan or already held, with no card waiting on itself or in a loop.
/// An error names the task's index and the field, so the coordinator can fix
/// its plan.
pub fn validate_plan(input: &Value, ctx: &PlanContext<'_>) -> Result<Vec<Value>, String> {
    let Some(list) = input.as_array() else {
        return Err("tasks must be a list".into());
    };
    if list.is_empty() {
        return Err("a plan needs at least one task".into());
    }
    if list.len() > MAX_PLAN {
        return Err(format!(
            "at most {MAX_PLAN} tasks per plan; this one has {}",
            list.len()
        ));
    }
    let have = ctx.cards.len();
    if have + list.len() > MAX_TASKS {
        return Err(format!(
            "a coordinator holds at most {MAX_TASKS} tasks; it has {have} and this plan adds {}",
            list.len()
        ));
    }
    let mut ids: HashSet<String> = ctx
        .cards
        .iter()
        .filter_map(|c| str_at(c, "id").map(String::from))
        .collect();
    for i in 0..list.len() {
        ids.insert(format!("t{}", ctx.next + i));
    }
    let mut tasks = Vec::with_capacity(list.len());
    for (i, t) in list.iter().enumerate() {
        let got = check_card(
            t,
            &format!("tasks[{i}]"),
            &format!("t{}", ctx.next + i),
            &ids,
            ctx,
            &[],
            None,
        )?;
        tasks.push(got);
    }
    let mut graph: HashMap<String, Vec<String>> = ctx
        .cards
        .iter()
        .filter_map(|c| str_at(c, "id").map(|id| (id.to_string(), str_list_at(c, "after"))))
        .collect();
    for (i, t) in tasks.iter().enumerate() {
        graph.insert(format!("t{}", ctx.next + i), str_list_at(t, "after"));
    }
    for i in 0..tasks.len() {
        if let Some(loop_ids) = wait_loop(&format!("t{}", ctx.next + i), &graph) {
            return Err(format!(
                "tasks[{i}].after: {} wait for each other",
                and_list(&loop_ids)
            ));
        }
    }
    Ok(tasks)
}

/// `editCard()`: edits to a card that has not started. A proposed card changes
/// in every field the plan has; a queued card only in its `equip` and `after`;
/// any other state changes nothing. No edit turns a card into a project card
/// or back, since the two carry different fields. `b` holds the fields to
/// change (`null` clears `equip`, `workflow`, `after`, `files` and `tree`),
/// and `ctx.cards` every card of the coordinator, the edited one included.
/// A move to another repo checks the card's workflow there, as a new card's
/// is. Errors name the card by its id.
pub fn edit_card(
    t: &Value,
    b: &Map<String, Value>,
    ctx: &PlanContext<'_>,
) -> Result<Value, String> {
    let id = str_at(t, "id").unwrap_or("");
    let state = str_at(t, "state").unwrap_or("");
    if state != "proposed" && state != "queued" {
        return Err(format!(
            "{id} is {state}; only a proposed or queued card changes"
        ));
    }
    if state == "queued" {
        for k in [
            "title",
            "note",
            "repo",
            "action",
            "times",
            "workflow",
            "workflowRepo",
            "files",
            "tree",
        ] {
            if b.contains_key(k) {
                return Err(format!("{id} is queued; only its loadout and after change"));
            }
        }
    }
    if let Some(act) = b.get("action")
        && (act.as_str() == Some("project")) != is_project_card(t)
    {
        return Err(format!(
            "{id}: a card's action cannot change to or from project"
        ));
    }
    // only what `b` supplies is checked; every other field is carried as stored,
    // so a loadout, workflow or repo gone since the card was made does not stop an edit of `after`
    let has = |k: &str| b.contains_key(k);
    let equip_set = has("equip");
    // a card that moves to another repo has its workflow checked there, as a new card's is
    let flow_set = has("workflow")
        || has("workflowRepo")
        || (has("repo") && b.get("repo") != t.get("repo") && t.get("workflow").is_some());
    let after_set = has("after");
    let files_set = has("files");
    let tree_set = has("tree");

    let nullish = |k: &str| -> Option<Value> {
        b.get(k)
            .filter(|v| !v.is_null())
            .or_else(|| t.get(k))
            .cloned()
    };

    let mut merged = Map::new();
    for k in ["title", "note", "repo", "action", "times"] {
        if let Some(v) = nullish(k) {
            merged.insert(k.into(), v);
        }
    }
    if equip_set
        && let Some(v) = b.get("equip").filter(|v| !v.is_null())
    {
        merged.insert("equip".into(), v.clone());
    }
    if flow_set && b.get("workflow") != Some(&Value::Null) {
        if let Some(w) = nullish("workflow") {
            merged.insert("workflow".into(), w);
        }
        let wr = if has("workflow") {
            b.get("workflowRepo").cloned()
        } else {
            nullish("workflowRepo")
        };
        if let Some(wr) = wr {
            merged.insert("workflowRepo".into(), wr);
        }
    }
    if after_set
        && let Some(v) = b.get("after").filter(|v| !v.is_null())
    {
        merged.insert("after".into(), v.clone());
    }
    if files_set {
        if let Some(v) = b.get("files").filter(|v| !v.is_null()) {
            merged.insert("files".into(), v.clone());
        }
    } else if truthy_at(t, "files")
        && let Some(v) = t.get("files")
    {
        merged.insert("files".into(), v.clone());
    }
    if tree_set {
        if let Some(v) = b.get("tree").filter(|v| !v.is_null()) {
            merged.insert("tree".into(), v.clone());
        }
    } else if truthy_at(t, "tree")
        && let Some(v) = t.get("tree")
    {
        merged.insert("tree".into(), v.clone());
    }

    // `merged` carries the stored workflow only when the edit names one, so a
    // stored workflow is checked against new files or a new tree here
    if files_set && b.get("files") != Some(&Value::Null) && !flow_set && t.get("workflow").is_some()
    {
        return Err(format!(
            "{id}.files: a card with files runs once, without a workflow"
        ));
    }
    if tree_set && b.get("tree") != Some(&Value::Null) && !flow_set && t.get("workflow").is_some() {
        return Err(format!(
            "{id}.tree: a card in a tree runs once, without a workflow"
        ));
    }
    if !flow_set
        && t.get("workflow").is_some()
        && merged
            .get("times")
            .and_then(Value::as_f64)
            .is_some_and(|n| n > 1.0)
    {
        return Err(format!("{id}: a card with a workflow starts one run"));
    }

    let mut ids: HashSet<String> = ctx
        .cards
        .iter()
        .filter_map(|c| str_at(c, "id").map(String::from))
        .collect();
    ids.insert(id.to_string());

    let extra_files = if files_set {
        Vec::new()
    } else {
        str_list_at(t, "files")
    };
    let holds = if !has("repo") { str_at(t, "repo") } else { None };

    let got = check_card(
        &Value::Object(merged),
        id,
        id,
        &ids,
        ctx,
        &extra_files,
        holds,
    )?;

    // the loadout, action and workflow the card ends up with, when the edit
    // changes any of them: `merged` leaves out a stored workflow and loadout
    if equip_set || has("action") || flow_set {
        let loadout_name = if equip_set {
            got.get("equip")
        } else {
            t.get("equip")
        }
        .and_then(|e| str_at(e, "loadout"));
        let wf = if flow_set {
            got.get("workflow")
        } else {
            t.get("workflow")
        };
        if let Some(refused) = harness_refusal(id, loadout_name, str_at(&got, "action"), wf, ctx) {
            return Err(refused);
        }
    }

    let after = if after_set {
        got.get("after").cloned()
    } else {
        t.get("after").cloned()
    };
    if after_set {
        let mut graph: HashMap<String, Vec<String>> = ctx
            .cards
            .iter()
            .filter_map(|c| str_at(c, "id").map(|cid| (cid.to_string(), str_list_at(c, "after"))))
            .collect();
        let next_after: Vec<String> = after
            .as_ref()
            .and_then(Value::as_array)
            .map(|xs| {
                xs.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        graph.insert(id.to_string(), next_after);
        if let Some(loop_ids) = wait_loop(id, &graph) {
            return Err(format!(
                "{id}.after: {} wait for each other",
                and_list(&loop_ids)
            ));
        }
    }

    let mut out = t.as_object().cloned().unwrap_or_default();
    for k in [
        "times",
        "equip",
        "workflow",
        "workflowRepo",
        "after",
        "files",
        "tree",
        "treeRepo",
    ] {
        out.shift_remove(k);
    }
    if let Some(g) = got.as_object() {
        for (k, v) in g {
            if !matches!(
                k.as_str(),
                "equip" | "workflow" | "workflowRepo" | "after" | "files" | "tree"
            ) {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    let equip = if equip_set {
        got.get("equip")
    } else {
        t.get("equip")
    };
    let workflow = if flow_set {
        got.get("workflow")
    } else {
        t.get("workflow")
    };
    let workflow_repo = if flow_set {
        got.get("workflowRepo")
    } else {
        t.get("workflowRepo")
    };
    let files = if files_set {
        got.get("files")
    } else {
        t.get("files")
    };
    let tree = if tree_set {
        got.get("tree")
    } else {
        t.get("tree")
    };

    if let Some(v) = equip.filter(|v| truthy(Some(v))) {
        out.insert("equip".into(), v.clone());
    }
    if let Some(v) = workflow.filter(|v| truthy(Some(v))) {
        out.insert("workflow".into(), v.clone());
    }
    if let Some(v) = workflow_repo.filter(|v| truthy(Some(v))) {
        out.insert("workflowRepo".into(), v.clone());
    }
    if let Some(v) = after.filter(|v| v.as_array().is_some_and(|xs| !xs.is_empty())) {
        out.insert("after".into(), v);
    }
    if let Some(v) = files.filter(|v| v.as_array().is_some_and(|xs| !xs.is_empty())) {
        out.insert("files".into(), v.clone());
    }
    if let Some(v) = tree.filter(|v| truthy(Some(v))) {
        out.insert("tree".into(), v.clone());
        if !tree_set
            && let Some(tr) = t.get("treeRepo").filter(|x| truthy(Some(x)))
        {
            out.insert("treeRepo".into(), tr.clone());
        }
    }

    Ok(Value::Object(out))
}

/// `cardLanded()`: whether a card has landed, the only state `after` waits
/// for: its branch landed or its PR merged. Ready, PR opened and a picked
/// winner do not count.
pub fn card_landed(t: &Value) -> bool {
    str_at(t, "state") == Some("done") && str_at(t, "outcome") == Some("landed")
}

/// `afterMet()`: whether a card is done as far as `after` goes: it landed, or
/// it ran in a kept tree or is a project card and settled done (there is
/// nothing of it to land). `card_landed` keeps its own meaning for `adopt`
/// and the page.
pub fn after_met(t: &Value) -> bool {
    card_landed(t)
        || ((has_defined(t, "tree") || str_at(t, "action") == Some("project"))
            && str_at(t, "state") == Some("done"))
}

/// Whether a settled card may reopen: a later run on its branch takes it
/// (the hub's `adopt`), so it needs a branch, one not dropped. A group card
/// has no branch of its own to match. A tree card reopens on a later run
/// in its tree that names its coordinator (`adoptInTree`), so it needs to
/// have run there (`treeRepo`): one whose tree failed while being made
/// never did, and nothing reopens it.
fn may_reopen(c: &Value) -> bool {
    !is_project_card(c)
        && if has_defined(c, "tree") {
            has_defined(c, "treeRepo")
        } else {
            has_defined(c, "branch")
        }
        && str_at(c, "outcome") != Some("dropped")
}

/// `groupNeedsEric()`: a group card that settled "needs you": its group waits
/// on Eric, who may still pick a winner and land it, so the hub reads the card
/// again.
pub fn group_needs_eric(c: &Value) -> bool {
    has_defined(c, "group")
        && str_at(c, "state") == Some("failed")
        && str_at(c, "outcome") == Some("needs you")
}

/// What a card waits for (`afterWait`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AfterWait {
    pub words: String,
    pub blocked: bool,
    pub reopens: Option<String>,
    pub reopens_tree: Option<String>,
}

/// `afterWait()`: what a card waits for, in words, or None when it waits for
/// nothing (no `after`, or every card named is done as `after_met` counts it:
/// landed, or done in its kept tree / incubator). `blocked` says a card it
/// waits for will not get there by itself: it failed, ended done without
/// landing (no change), was dropped or was removed. A group card that needs
/// Eric is not blocked, since he may still pick its winner and land it, and is
/// said only when no other card it waits for blocks. `reopens` names that card
/// when a new run may still reopen it (`may_reopen`): on its branch, or, for a
/// tree card, in its tree, which `reopens_tree` then names.
pub fn after_wait(task: &Value, cards: &[Value]) -> Option<AfterWait> {
    let open: Vec<String> = str_list_at(task, "after")
        .into_iter()
        .filter(|id| {
            let c = cards.iter().find(|x| str_at(x, "id") == Some(id.as_str()));
            c.is_none_or(|c| !after_met(c))
        })
        .collect();
    if open.is_empty() {
        return None;
    }
    // a group that needs Eric is said only when no other card blocks
    let mut eric_picks: Option<&str> = None;
    for id in &open {
        let Some(c) = cards.iter().find(|x| str_at(x, "id") == Some(id.as_str())) else {
            return Some(AfterWait {
                words: format!("waits for {id}, which was removed"),
                blocked: true,
                reopens: None,
                reopens_tree: None,
            });
        };
        let (reopens, reopens_tree) = if may_reopen(c) {
            (Some(id.clone()), str_at(c, "tree").map(String::from))
        } else {
            (None, None)
        };
        let c_state = str_at(c, "state").unwrap_or("");
        // Eric picks a winner, or lands one, and the card is read again
        if c_state == "failed" && group_needs_eric(c) {
            if eric_picks.is_none() {
                eric_picks = Some(id.as_str());
            }
            continue;
        }
        if c_state == "failed" {
            return Some(AfterWait {
                words: format!("waits for {id}, which failed"),
                blocked: true,
                reopens,
                reopens_tree,
            });
        }
        if c_state == "dropped" {
            return Some(AfterWait {
                words: format!("waits for {id}, which was dropped"),
                blocked: true,
                reopens: None,
                reopens_tree: None,
            });
        }
        if c_state == "done"
            && !str_at(c, "outcome").is_some_and(|o| MAY_LAND_LATER.contains(&o))
        {
            let outcome = c
                .get("outcome")
                .filter(|v| !v.is_null())
                .map(|v| template(Some(v)))
                .unwrap_or_else(|| "no change".into());
            return Some(AfterWait {
                words: format!("waits for {id}, which ended with {outcome}"),
                blocked: true,
                reopens,
                reopens_tree,
            });
        }
    }
    if let Some(id) = eric_picks {
        return Some(AfterWait {
            words: format!("waits for {id}, whose group needs Eric"),
            blocked: false,
            reopens: None,
            reopens_tree: None,
        });
    }
    Some(AfterWait {
        words: format!("waits for {}", and_list(&open)),
        blocked: false,
        reopens: None,
        reopens_tree: None,
    })
}

/// Context for `next_to_start`.
pub struct NextToStartCtx<'a> {
    pub working: usize,
    pub repo_full: &'a mut dyn FnMut(&str, usize) -> bool,
    pub cards: &'a [Value],
    pub held: bool,
    pub first: &'a [String],
}

/// `nextToStart()`: the queued cards to start now, in order, without passing 3
/// working. A card with `times` counts as that many children and needs that
/// many branch slots. A project card takes no place among the 3 and no branch
/// slot, so `repo_full` is never read for it and it may start while 3 or more
/// work: the incubator holds it to its own limit. A card that does not fit,
/// whether its repo is short of slots or the 3 are short of room, waits for
/// this pass, and a later card may go ahead of it. A card that waits for
/// another card to land (`after_wait`) is passed over, and a held coordinator
/// starts none. `first` names cards to try before the rest, in that order (a
/// start with ids).
pub fn next_to_start(tasks: &[Value], ctx: &mut NextToStartCtx<'_>) -> Vec<Value> {
    if ctx.held {
        return Vec::new();
    }
    let mut ordered: Vec<&Value> = tasks.iter().collect();
    ordered.sort_by_key(|t| {
        let id = str_at(t, "id").unwrap_or("");
        ctx.first
            .iter()
            .position(|x| x == id)
            .unwrap_or(ctx.first.len())
    });
    let mut out = Vec::new();
    let mut going = ctx.working;
    for t in ordered {
        // a project card works in the incubator, which holds it to its own limit
        let need = if is_project_card(t) {
            0
        } else {
            t.get("times").and_then(Value::as_u64).unwrap_or(1) as usize
        };
        // `going` may pass three (an adopted run counts), which holds no project card
        if str_at(t, "state") != Some("queued")
            || after_wait(t, ctx.cards).is_some()
            || (need > 0 && going + need > COORD_AT_ONCE)
        {
            continue;
        }
        if !is_project_card(t)
            && !has_defined(t, "tree")
            && (ctx.repo_full)(str_at(t, "repo").unwrap_or(""), need)
        {
            continue;
        }
        out.push(t.clone());
        going += need;
    }
    out
}

/// What the landing queue and the PR watch know of a child's branch, read
/// by the hub when the child settles (`ChildLanding`).
#[derive(Debug, Clone, Default)]
pub struct ChildLanding<'a> {
    /// the branch's queue entry, once it has one
    pub entry: Option<&'a Value>,
    /// every entry, for the entry's place in its queue ("queued 2nd")
    pub entries: Option<&'a [Value]>,
    /// the PR the branch opened, by its address
    pub pr_url: Option<&'a str>,
    /// the PR was merged, which lands the card as the queue would
    pub pr_merged: bool,
}

/// What the hub reads of a child's branch (`ChildBranch`).
#[derive(Debug, Clone, Default)]
pub struct ChildBranch<'a> {
    pub entry: Option<&'a Value>,
    pub entries: Option<&'a [Value]>,
    pub pr_url: Option<&'a str>,
    pub pr_merged: bool,
    /// `"auto" | "land" | "approve"`
    pub verdict: Option<&'a str>,
    pub open_pr: bool,
    /// the landing queue keeps no record of the branch
    pub gone: bool,
    /// the PR the branch opened closed without merging
    pub pr_closed: bool,
    /// the landing record's branch state
    pub branch_state: Option<&'a str>,
    /// the landing record's last run's end
    pub branch_ended: Option<i64>,
    /// the card's work item closed landed (FR-037)
    pub work_landed: bool,
}

impl<'a> ChildBranch<'a> {
    pub fn landing(&self) -> ChildLanding<'a> {
        ChildLanding {
            entry: self.entry,
            entries: self.entries,
            pr_url: self.pr_url,
            pr_merged: self.pr_merged,
        }
    }
}

/// Terminal state of a settled card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettledState {
    Done,
    Failed,
}

impl SettledState {
    pub fn word(self) -> &'static str {
        match self {
            SettledState::Done => "done",
            SettledState::Failed => "failed",
        }
    }
}

/// How a child settled (`{ state: "done" | "failed", outcome }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardSettlement {
    pub state: SettledState,
    pub outcome: String,
}

impl CardSettlement {
    fn done(outcome: impl Into<String>) -> Self {
        Self {
            state: SettledState::Done,
            outcome: outcome.into(),
        }
    }

    fn failed(outcome: impl Into<String>) -> Self {
        Self {
            state: SettledState::Failed,
            outcome: outcome.into(),
        }
    }
}

/// `childOutcome()`: a settled child as its card's state and outcome word.
/// None while the child is going, or ended with its branch still being read.
pub fn child_outcome(run: &Value, landing: &ChildLanding<'_>) -> Option<CardSettlement> {
    if is_run_active(run) {
        return None;
    }
    match str_at(run, "status") {
        Some("failed") => return Some(CardSettlement::failed("failed")),
        Some("stopped") => return Some(CardSettlement::failed("stopped")),
        Some("limited") => return Some(CardSettlement::failed("waiting for capacity")),
        _ => {}
    }
    let branch_state = run
        .get("branch")
        .and_then(|b| str_at(b, "state"))
        .unwrap_or("nothing");
    branch_outcome(
        branch_state,
        landing,
        str_at(run, "proposalState") == Some("turned down"),
    )
}

/// How a branch whose work has ended settles its card, shared by a run and a
/// flow. None while the branch still works.
fn branch_outcome(
    b: &str,
    landing: &ChildLanding<'_>,
    turned_down: bool,
) -> Option<CardSettlement> {
    if b == "working" {
        return None;
    }
    let e = landing.entry;
    if e.and_then(|e| str_at(e, "state")) == Some("landed") || landing.pr_merged {
        return Some(CardSettlement::done("landed"));
    }
    if e.is_some_and(sent_back) {
        return Some(CardSettlement::failed("sent back"));
    }
    if b == "ready" && landing.pr_url.is_some_and(|u| !u.is_empty()) {
        return Some(CardSettlement::done("PR opened"));
    }
    if b == "ready" {
        return Some(CardSettlement::done("ready"));
    }
    if b == "uncommitted" {
        return Some(CardSettlement::failed("uncommitted"));
    }
    if b == "stopped" {
        return Some(CardSettlement::failed("stopped"));
    }
    if turned_down {
        return Some(CardSettlement::failed("plan turned down"));
    }
    Some(CardSettlement::done("no change"))
}

/// The wait a ready branch adds to its outcome (see `child_settled`).
fn ready_settled(
    out: Option<CardSettlement>,
    b: &ChildBranch<'_>,
    overdue: bool,
) -> Option<CardSettlement> {
    let out = out?;
    if out.outcome != "ready" {
        return Some(out);
    }
    if b.entry.is_some_and(in_queue) {
        return None;
    }
    if overdue {
        return Some(out);
    }
    if b.open_pr || b.verdict.is_none() || b.verdict == Some("auto") {
        return None;
    }
    Some(out)
}

/// `childSettled()`: whether a child has settled for its card and its note,
/// and how. None while it should wait.
pub fn child_settled(run: &Value, b: &ChildBranch<'_>, overdue: bool) -> Option<CardSettlement> {
    ready_settled(child_outcome(run, &b.landing()), b, overdue)
}

/// `laterOutcome()`: what became of the branch of a card that settled ready or
/// with a PR open, read again on the landing and PR broadcasts.
pub fn later_outcome(b: &ChildBranch<'_>) -> Option<CardSettlement> {
    if b.entry.and_then(|e| str_at(e, "state")) == Some("landed") || b.pr_merged || b.work_landed {
        return Some(CardSettlement::done("landed"));
    }
    if b.gone && !b.pr_url.is_some_and(|u| !u.is_empty()) {
        return Some(CardSettlement::failed("dropped"));
    }
    if b.pr_closed && !b.entry.is_some_and(in_queue) {
        return Some(CardSettlement::failed("PR closed"));
    }
    None
}

/// Return value of `flow_gone_settled`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlowGone {
    Settled(CardSettlement),
    Waits,
    Unknown,
}

/// `flowGoneSettled()`: how a flow card settles once its flow's record is gone
/// while it waited on the landing queue, read off its branch alone.
pub fn flow_gone_settled(b: &ChildBranch<'_>, overdue: bool) -> FlowGone {
    if b.entry.and_then(|e| str_at(e, "state")) == Some("landed") || b.pr_merged || b.work_landed {
        return FlowGone::Settled(CardSettlement::done("landed"));
    }
    if b.entry.is_some_and(in_queue) {
        return FlowGone::Waits;
    }
    if b.entry.is_some_and(sent_back) {
        return FlowGone::Settled(CardSettlement::failed("sent back"));
    }
    let has_pr = b.pr_url.is_some_and(|u| !u.is_empty());
    if has_pr && !b.pr_closed {
        return FlowGone::Settled(CardSettlement::done("PR opened"));
    }
    let Some(bs) = b.branch_state.filter(|s| !s.is_empty()) else {
        return FlowGone::Unknown;
    };
    if b.gone || b.entry.is_some() || has_pr {
        return FlowGone::Unknown;
    }
    match ready_settled(branch_outcome(bs, &b.landing(), false), b, overdue) {
        Some(s) => FlowGone::Settled(s),
        None => FlowGone::Waits,
    }
}

/// How a flow ended, as its card's outcome. None while the flow works, waits
/// or sits at a gate. A done flow's branch settles as a run's does.
fn flow_outcome(flow: &Value, landing: &ChildLanding<'_>) -> Option<CardSettlement> {
    match str_at(flow, "status") {
        Some("failed") => Some(CardSettlement::failed("failed")),
        Some("stopped") => Some(CardSettlement::failed("stopped")),
        Some("done") => {
            let bs = flow
                .get("branch")
                .and_then(|b| str_at(b, "state"))
                .unwrap_or("nothing");
            branch_outcome(bs, landing, false)
        }
        _ => None,
    }
}

/// `flowSettled()`: whether a card's flow has settled it, by the same rules as
/// `child_settled` for the flow's branch.
pub fn flow_settled(flow: &Value, b: &ChildBranch<'_>, overdue: bool) -> Option<CardSettlement> {
    ready_settled(flow_outcome(flow, &b.landing()), b, overdue)
}

/// `groupSettled()`: whether a group card has settled, on the group's word.
pub fn group_settled(group: &Value) -> Option<CardSettlement> {
    match str_at(group, "state") {
        Some("landed") => Some(CardSettlement::done("landed")),
        Some("picked") => Some(CardSettlement::done("winner picked")),
        Some("needs-you") => Some(CardSettlement::failed("needs you")),
        Some("dropped") => Some(CardSettlement::failed("dropped")),
        _ => None,
    }
}

/// `startNote()`: the note a card that could not start sends into the chat.
pub fn start_note(task: &Value, error: &str) -> String {
    let line = one_line(error);
    [
        "canopy: a task you started could not start".to_string(),
        format!(
            "task {}: {} ({})",
            field(task, "id"),
            field(task, "title"),
            card_where(task)
        ),
        "outcome: failed".to_string(),
        format!("result: {}", if line.is_empty() { "(none)" } else { &line }),
    ]
    .join("\n")
}

/// `treeMakingWords()`: what a queued card says while its tree is made.
pub fn tree_making_words(branch: &str) -> String {
    format!("making tree {branch}")
}

/// `treeBusyWords()`: what a queued card says while another run or a merge
/// holds its tree.
pub fn tree_busy_words(branch: &str) -> String {
    format!("waiting for tree {branch} to be free")
}

/// `treeDoneWords()`: how a tree card settles done.
pub fn tree_done_words(branch: &str) -> String {
    format!("done in tree {branch}")
}

/// `treeFailWords()`: how a tree card fails when its tree does: the non-empty
/// lines of `why` joined with "; ", or that its setup failed when none is left.
pub fn tree_fail_words(branch: &str, why: Option<&str>) -> String {
    let lines: Vec<&str> = why
        .unwrap_or("")
        .split('\n')
        .map(js_trim)
        .filter(|l| !l.is_empty())
        .collect();
    let tail = if lines.is_empty() {
        "its setup failed".to_string()
    } else {
        lines.join("; ")
    };
    format!("tree {branch} failed: {tail}")
}

/// What a project card does next, from its sprout's status (`ProjectStep`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectStep {
    Wait { wait: String, needs_you: bool },
    Done(String),
    Fail(String),
}

/// `projectStep()`: maps a sprout's status to a wait, done or fail step.
pub fn project_step(s: &Value) -> ProjectStep {
    let where_ = if truthy_at(s, "privateRepo") {
        format!(", {}", field(s, "privateRepo"))
    } else {
        String::new()
    };
    match str_at(s, "status").unwrap_or("") {
        "clarifying" => {
            if !list_at(s, "questions").is_empty() {
                ProjectStep::Wait {
                    wait: "the project waits on your answers in the incubator".into(),
                    needs_you: true,
                }
            } else {
                ProjectStep::Wait {
                    wait: "in the incubator: clarifying".into(),
                    needs_you: false,
                }
            }
        }
        "approving" => ProjectStep::Wait {
            wait: "the project waits on your yes in the incubator".into(),
            needs_you: true,
        },
        "parked" => {
            let parked = s
                .get("parked")
                .filter(|v| !v.is_null())
                .map(|v| template(Some(v)))
                .unwrap_or_else(|| "see the incubator".into());
            ProjectStep::Wait {
                wait: format!("the project is parked: {parked}"),
                needs_you: true,
            }
        }
        "live" => ProjectStep::Done(format!("live as {}{where_}", field(s, "slug"))),
        "handed-off" => ProjectStep::Done(format!("handed off as {}{where_}", field(s, "slug"))),
        "rejected" => ProjectStep::Fail("the project was rejected".into()),
        "stopped" => ProjectStep::Fail("the project was stopped".into()),
        other => ProjectStep::Wait {
            wait: format!("in the incubator: {other}"),
            needs_you: false,
        },
    }
}

/// `isProjectWait()`: whether a project card's outcome is a wait on Eric: the
/// answers, the yes or a park.
pub fn is_project_wait(outcome: Option<&str>) -> bool {
    matches!(
        outcome,
        Some(
            "the project waits on your answers in the incubator"
                | "the project waits on your yes in the incubator"
        )
    ) || outcome.is_some_and(|o| o.starts_with("the project is parked: "))
}

/// The card's wait words as the manager reads them: the answers and the yes
/// are Eric's, not the agent's. A park's own words pass as they are.
fn erics_wait(words: &str) -> String {
    words
        .strip_prefix("the project waits on your ")
        .map_or_else(
            || words.to_string(),
            |rest| format!("the project waits on Eric's {rest}"),
        )
}

/// State argument for `project_note`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectNoteState {
    Waits,
    Done,
    Failed,
}

/// `projectNote()`: the note a project card sends into its coordinator's chat:
/// one line in the house form while it waits on Eric, `settleNote`'s four
/// lines once it is done or failed.
pub fn project_note(task: &Value, words: &str, state: ProjectNoteState) -> String {
    if state == ProjectNoteState::Waits {
        return format!(
            "canopy: task {} (new project \"{}\") needs Eric: {}",
            field(task, "id"),
            field(task, "title"),
            erics_wait(words)
        );
    }
    let outcome = match state {
        ProjectNoteState::Done => "done",
        ProjectNoteState::Failed => "failed",
        ProjectNoteState::Waits => unreachable!(),
    };
    let line = one_line(words);
    [
        "canopy: a task you started has settled".to_string(),
        format!(
            "task {}: {} ({})",
            field(task, "id"),
            field(task, "title"),
            card_where(task)
        ),
        format!("outcome: {outcome}"),
        format!("result: {}", if line.is_empty() { "(none)" } else { &line }),
    ]
    .join("\n")
}

/// `isTreeWait()`: whether a card's outcome is a wait for its tree (making it,
/// or busy).
pub fn is_tree_wait(outcome: Option<&str>) -> bool {
    let Some(o) = outcome else { return false };
    if o.starts_with("making tree ") {
        return true;
    }
    let Some(mid) = o
        .strip_prefix("waiting for tree ")
        .and_then(|s| s.strip_suffix(" to be free"))
    else {
        return false;
    };
    !mid.is_empty()
        && !mid
            .chars()
            .any(|c| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
}

/// What a queued tree card does next (`TreeStep`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeStep {
    Add,
    Wait(String),
    Fail(String),
    Start,
}

/// `treeStep()`: what a queued tree card does next, from its tree's record
/// (None when the backend holds none) and whether a run or the coordinator's
/// own work is in it.
pub fn tree_step(branch: &str, tree: Option<&Value>, in_use: bool) -> TreeStep {
    let Some(tree) = tree else {
        return TreeStep::Add;
    };
    match str_at(tree, "state") {
        Some("preparing") => TreeStep::Wait(tree_making_words(branch)),
        Some("merging") => TreeStep::Wait(tree_busy_words(branch)),
        Some("failed") => TreeStep::Fail(tree_fail_words(branch, str_at(tree, "why"))),
        Some("ready") => {
            if in_use {
                TreeStep::Wait(tree_busy_words(branch))
            } else {
                TreeStep::Start
            }
        }
        _ => TreeStep::Add,
    }
}

/// `treeSettled()`: a tree card's run settled, on the run alone: no branch to
/// land, so a done run is done in its tree, and a failed, stopped or
/// turned-down one fails as `child_outcome` says. None while the run is going.
pub fn tree_settled(run: &Value, branch: &str) -> Option<CardSettlement> {
    let got = child_outcome(run, &ChildLanding::default())?;
    if got.state == SettledState::Done {
        Some(CardSettlement::done(tree_done_words(branch)))
    } else {
        Some(got)
    }
}

/// `treeNote()`: the user message a settled tree card sends into its
/// coordinator's chat, in `settleNote`'s four lines, then the tree its worker
/// left for Eric.
pub fn tree_note(task: &Value, run: &Value, outcome: &str) -> String {
    let result = non_empty_trim(run.get("result").and_then(|r| str_at(r, "text")))
        .or_else(|| non_empty_trim(str_at(run, "error")))
        .unwrap_or("");
    let tree = str_at(task, "tree").unwrap_or("");
    [
        "canopy: a task you started has settled".to_string(),
        format!(
            "task {}: {} ({})",
            field(task, "id"),
            field(task, "title"),
            card_where(task)
        ),
        format!("outcome: {outcome}"),
        format!(
            "result: {}",
            if result.is_empty() {
                "(none)".to_string()
            } else {
                one_line(result)
            }
        ),
        format!("tree: {tree}, a kept worktree; Eric merges it from there"),
    ]
    .join("\n")
}

/// a branch's own state in words, as the run sheet says it
fn branch_word(state: &str) -> &'static str {
    match state {
        "working" => "working",
        "ready" => "ready to land",
        "uncommitted" => "changes left uncommitted",
        "nothing" => "no commits",
        "stopped" => "stopped by a restart",
        _ => "",
    }
}

/// what a cut result puts between the head and the tail it keeps
const RESULT_GAP: &str = " … ";

/// A result on one line. A longer one keeps its head and its tail within
/// `RESULT_CHARS` (in UTF-16 code units, matching JavaScript), cut at words
/// with `RESULT_GAP` between.
fn one_line(s: &str) -> String {
    let squashed = js_squash_ws(s);
    let flat = js_trim(&squashed);
    let units: Vec<u16> = flat.encode_utf16().collect();
    if units.len() <= RESULT_CHARS {
        return flat.to_string();
    }
    let gap_len = js_len(RESULT_GAP);
    let room = RESULT_CHARS - gap_len;
    let head_max = ((room as f64) * 0.6).ceil() as usize;
    let tail_max = room - head_max;
    // a word cut short at either end goes, unless that loses a fifth of the room
    let space_u16 = b' ' as u16;
    let end = units[..=head_max.min(units.len() - 1)]
        .iter()
        .rposition(|&u| u == space_u16);
    let head_end = match end {
        Some(e) if (e as f64) > (head_max as f64) * 0.8 => e,
        _ => head_max,
    };
    let head = String::from_utf16_lossy(&units[..head_end]);
    let from = units.len() - tail_max;
    let search_start = from.saturating_sub(1);
    let space = units[search_start..]
        .iter()
        .position(|&u| u == space_u16)
        .map(|off| search_start + off);
    let tail_start = match space {
        Some(sp) if (sp as f64) < (from as f64) + (tail_max as f64) * 0.2 => sp + 1,
        _ => from,
    };
    let tail = String::from_utf16_lossy(&units[tail_start..]);
    format!("{head}{RESULT_GAP}{tail}")
}

/// `groupNote()`: the user message a settled group card sends into its
/// coordinator's chat: the card, how it went, why, and the winner's branch
/// once there is one.
pub fn group_note(task: &Value, group: &Value, outcome: &str) -> String {
    let winner = str_at(group, "winner")
        .filter(|w| !w.is_empty())
        .and_then(|w| group.get("scores")?.get(w))
        .and_then(|s| str_at(s, "branch"));
    let why = winner
        .and_then(|w| group.get("review")?.get("why")?.get(w))
        .and_then(Value::as_str);
    let result = group
        .get("reason")
        .filter(|v| !v.is_null())
        .map(|v| template(Some(v)))
        .or_else(|| why.map(String::from))
        .unwrap_or_default();
    let mut lines = vec![
        "canopy: a task you started has settled".to_string(),
        format!(
            "task {}: {} ({})",
            field(task, "id"),
            field(task, "title"),
            card_where(task)
        ),
        format!("outcome: {outcome}"),
        format!(
            "result: best of {}{}",
            field(group, "expectedMembers"),
            if result.is_empty() {
                String::new()
            } else {
                format!(", {}", one_line(&result))
            }
        ),
    ];
    if let Some(w) = winner {
        let how = if outcome == "landed" {
            "landed"
        } else {
            "the winner, waiting for Eric to land it"
        };
        lines.push(format!("branch: {w}, {how}"));
    }
    lines.join("\n")
}

/// `settleNote()`: the user message a settled child sends into its
/// coordinator's chat: the card, how it went, the child's result line (its
/// error when it has none), and where its work is: the PR's address, or the
/// branch and its landing state. `outcome` stands in for the child's own word
/// where the card's differs: a second limit fails the card, while the run
/// reads limited.
pub fn settle_note(
    task: &Value,
    run: &Value,
    landing: &ChildLanding<'_>,
    outcome: Option<&str>,
) -> String {
    let how_outcome = outcome
        .map(String::from)
        .or_else(|| child_outcome(run, landing).map(|s| s.outcome))
        .unwrap_or_else(|| field(run, "status"));
    let result = if str_at(run, "status") == Some("limited") {
        non_empty_trim(run.get("limited").and_then(|l| str_at(l, "text")))
            .or_else(|| non_empty_trim(str_at(run, "error")))
            .or_else(|| non_empty_trim(run.get("result").and_then(|r| str_at(r, "text"))))
            .unwrap_or("")
    } else {
        non_empty_trim(run.get("result").and_then(|r| str_at(r, "text")))
            .or_else(|| non_empty_trim(str_at(run, "error")))
            .unwrap_or("")
    };
    let mut lines = vec![
        "canopy: a task you started has settled".to_string(),
        format!(
            "task {}: {} ({})",
            field(task, "id"),
            field(task, "title"),
            card_where(task)
        ),
        format!("outcome: {how_outcome}"),
        format!(
            "result: {}",
            if result.is_empty() {
                "(none)".to_string()
            } else {
                one_line(result)
            }
        ),
    ];
    if let Some(url) = landing.pr_url.filter(|u| !u.is_empty()) {
        lines.push(format!("PR: {url}"));
    } else if let Some(br) = run.get("branch").filter(|v| !v.is_null()) {
        let state_words = match landing.entry {
            Some(e) => {
                let single;
                let entries = match landing.entries {
                    Some(es) => es,
                    None => {
                        single = [e.clone()];
                        &single
                    }
                };
                land_word(e, entries)
            }
            None => branch_word(str_at(br, "state").unwrap_or("")).to_string(),
        };
        lines.push(format!("branch: {}, {state_words}", field(br, "name")));
    }
    lines.join("\n")
}

/// `flowNote()`: the user message a settled card's flow sends into its
/// coordinator's chat, in `settleNote`'s lines: the result is the workflow and
/// its status, and the last reason or summary a step left, with that step's
/// name.
pub fn flow_note(task: &Value, flow: &Value, landing: &ChildLanding<'_>) -> String {
    let how_outcome = flow_outcome(flow, landing)
        .map(|s| s.outcome)
        .unwrap_or_else(|| field(flow, "status"));
    let step = list_at(flow, "steps").iter().rev().find(|s| {
        non_empty_trim(str_at(s, "reason")).is_some()
            || non_empty_trim(str_at(s, "summary")).is_some()
    });
    let line = step
        .map(|s| {
            one_line(
                non_empty_trim(str_at(s, "reason"))
                    .or_else(|| non_empty_trim(str_at(s, "summary")))
                    .unwrap_or(""),
            )
        })
        .unwrap_or_default();
    let step_tail = match step {
        Some(s) if !line.is_empty() => format!(", {}: {line}", field(s, "name")),
        _ => String::new(),
    };
    let mut lines = vec![
        "canopy: a task you started has settled".to_string(),
        format!(
            "task {}: {} ({})",
            field(task, "id"),
            field(task, "title"),
            card_where(task)
        ),
        format!("outcome: {how_outcome}"),
        format!(
            "result: {} {}{step_tail}",
            field(flow, "workflow"),
            field(flow, "status")
        ),
    ];
    if let Some(url) = landing.pr_url.filter(|u| !u.is_empty()) {
        lines.push(format!("PR: {url}"));
    } else if let Some(br) = flow.get("branch").filter(|v| !v.is_null()) {
        let state_words = match landing.entry {
            Some(e) => {
                let single;
                let entries = match landing.entries {
                    Some(es) => es,
                    None => {
                        single = [e.clone()];
                        &single
                    }
                };
                land_word(e, entries)
            }
            None => branch_word(str_at(br, "state").unwrap_or("")).to_string(),
        };
        lines.push(format!("branch: {}, {state_words}", field(br, "name")));
    }
    lines.join("\n")
}

/// `flowGoneNote()`: the note a flow card whose flow is no longer kept sends
/// once its branch settles it (`flow_gone_settled`), in `flowNote`'s lines.
pub fn flow_gone_note(task: &Value, outcome: &str, landing: &ChildLanding<'_>) -> String {
    let wf = task
        .get("workflow")
        .filter(|v| !v.is_null())
        .map(|v| template(Some(v)))
        .unwrap_or_else(|| "its workflow".into());
    let mut lines = vec![
        "canopy: a task you started has settled".to_string(),
        format!(
            "task {}: {} ({})",
            field(task, "id"),
            field(task, "title"),
            card_where(task)
        ),
        format!("outcome: {outcome}"),
        format!("result: {wf} ended; its flow is no longer kept"),
    ];
    if let Some(url) = landing.pr_url.filter(|u| !u.is_empty()) {
        lines.push(format!("PR: {url}"));
    } else if let Some(e) = landing.entry {
        let single;
        let entries = match landing.entries {
            Some(es) => es,
            None => {
                single = [e.clone()];
                &single
            }
        };
        lines.push(format!(
            "branch: {}, {}",
            field(e, "branch"),
            land_word(e, entries)
        ));
    }
    lines.join("\n")
}

/// `landedNote()`: the note a landed card sends: the cards that wait for it
/// can start.
pub fn landed_note(task: &Value) -> String {
    format!(
        "canopy: task {} ({}) landed; cards that wait for it can start",
        field(task, "id"),
        field(task, "title")
    )
}

/// `lateFailNote()`: the note a card that settled ready, PR opened or winner
/// picked sends when its work will not land as it stood (`later_outcome`, or
/// its group's word).
pub fn late_fail_note(task: &Value, outcome: &str) -> String {
    let settled = task
        .get("outcome")
        .filter(|v| !v.is_null())
        .map(|v| template(Some(v)))
        .unwrap_or_else(|| "done".into());
    format!(
        "canopy: task {} ({}) settled {settled}, then failed: {outcome}",
        field(task, "id"),
        field(task, "title")
    )
}

/// `blockedNote()`: the note for a queued card whose `after` can never be met
/// by itself. `reopens` names the card it waits for when a new run may still
/// reopen it (`after_wait`): one on its branch, or, when `tree` names its kept
/// tree, a follow-up there, since only a run that names the coordinator
/// reopens a tree card.
pub fn blocked_note(
    task: &Value,
    words: &str,
    reopens: Option<&str>,
    tree: Option<&str>,
) -> String {
    let reopen = match (reopens.filter(|r| !r.is_empty()), tree) {
        (None, _) => String::new(),
        (Some(r), Some(tr)) => format!(", or a follow-up in {r}'s tree {tr} reopens {r}"),
        (Some(r), None) => format!(", or a new run on {r}'s branch reopens {r}"),
    };
    format!(
        "canopy: task {} ({}) {words}; it stays queued until Eric takes its after off or removes it{reopen}",
        field(task, "id"),
        field(task, "title")
    )
}

/// `isOutcomeWord()`: whether a card's outcome is one of `childOutcome`'s
/// words. Anything else in `outcome` is a sentence: why it waits, or why it
/// failed to start.
pub fn is_outcome_word(outcome: Option<&str>) -> bool {
    outcome.is_some_and(|o| OUTCOME_WORDS.contains(&o))
}

/// A card's state in a word for `cards_line`: a settled card's outcome when
/// it is one of `childOutcome`'s words, else its state.
fn card_word(t: &Value) -> String {
    let state = str_at(t, "state").unwrap_or("");
    if state != "done" && state != "failed" {
        return field(t, "state");
    }
    let outcome = str_at(t, "outcome");
    if is_outcome_word(outcome) {
        outcome.unwrap_or(state).to_string()
    } else {
        field(t, "state")
    }
}

/// `cardsLine()`: every card's state on one line, `"cards now: t1 proposed, t2 ready"`,
/// or `""` with no cards.
pub fn cards_line(tasks: &[Value]) -> String {
    if tasks.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = tasks
        .iter()
        .map(|t| format!("{} {}", field(t, "id"), card_word(t)))
        .collect();
    format!("{CARDS_NOW}{}", parts.join(", "))
}

/// `withCards()`: a note with `cards_line` under it, as the coordinator hears
/// it.
pub fn with_cards(note: &str, tasks: &[Value]) -> String {
    let line = cards_line(tasks);
    if line.is_empty() {
        note.to_string()
    } else {
        format!("{note}\n{line}")
    }
}

/// `holdNote()`: the note a hold or a resume sends.
pub fn hold_note(held: bool) -> &'static str {
    if held {
        "canopy: Eric held the goal; no new card starts until he resumes it"
    } else {
        "canopy: Eric resumed the goal; queued cards start again"
    }
}

/// A step summary in `CoordWorkflow`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordWorkflowStep {
    pub name: String,
    pub gate: String,
    pub mode: String,
}

/// A workflow as the coordinator reads it: what a card may name and what it
/// will run, with no file path and no step prompt (`CoordWorkflow`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordWorkflow {
    pub name: String,
    pub label: String,
    pub blurb: String,
    pub source: String,
    pub steps: Vec<CoordWorkflowStep>,
}

/// `coordWorkflows()`: the workflows a coordinator may name: parsed, listed,
/// bundled and user entries. A repo's own workflow is Eric's to set from the
/// page.
pub fn coord_workflows(entries: &[Value]) -> Vec<CoordWorkflow> {
    let mut out = Vec::new();
    for e in entries {
        if e.get("ok") != Some(&Value::Bool(true)) {
            continue;
        }
        let Some(w) = e.get("workflow") else {
            continue;
        };
        if w.get("listed") == Some(&Value::Bool(false)) {
            continue;
        }
        let source = str_at(w, "source").unwrap_or("");
        if source != "bundled" && source != "user" {
            continue;
        }
        let steps = list_at(w, "steps")
            .iter()
            .map(|st| CoordWorkflowStep {
                name: field(st, "name"),
                gate: field(st, "gate"),
                mode: field(st, "mode"),
            })
            .collect();
        out.push(CoordWorkflow {
            name: field(w, "name"),
            label: field(w, "label"),
            blurb: field(w, "blurb"),
            source: source.to_string(),
            steps,
        });
    }
    out
}

/// `goalRepoLine()`: the line that tells a coordinator which repo its goal
/// started at, so it plans there instead of asking.
pub fn goal_repo_line(repo_id: &str) -> String {
    format!(
        "Eric started this goal at the repo {repo_id}. Plan its cards there unless the goal names other repos; do not ask which repo."
    )
}

/// `isGoalAnchor()`: whether a repo id is the goal anchor, bare or qualified
/// `<backend>|~goal`.
pub fn is_goal_anchor(repo_id: &str) -> bool {
    repo_id == GOAL_ANCHOR || repo_id.ends_with(&format!("|{GOAL_ANCHOR}"))
}

/// `goalAnchor()`: the stand-in repo a top goal's coordinator is held at:
/// `root` is the folder its chat runs in, and every other field is empty.
pub fn goal_anchor(root: &str) -> Repo {
    Repo {
        id: GOAL_ANCHOR.into(),
        name: "goal".into(),
        path: root.into(),
        group: String::new(),
        source: String::new(),
        status: None,
        ..Repo::default()
    }
}

/// `goalTopLine()`: the last line of a top goal's brief: where Eric started
/// it, which repos he named and where his files are.
pub fn goal_top_line(
    repos: &[impl AsRef<str>],
    files_dir: Option<&str>,
    files: &[impl AsRef<str>],
) -> String {
    let mut parts = vec!["Eric started this goal from canopy's top, at no repo.".to_string()];
    if !repos.is_empty() {
        let joined = repos
            .iter()
            .map(AsRef::as_ref)
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(format!("He named these repos: {joined}. Plan there first."));
    }
    if let Some(dir) = files_dir
        && !files.is_empty()
    {
        let joined = files
            .iter()
            .map(AsRef::as_ref)
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(format!(
            "His files are in {dir}: {joined}. Read each before you plan, and list the ones a card's worker needs in its \"files\"."
        ));
    }
    parts.push("When the goal leaves the repo open, ask which.".to_string());
    parts.join(" ")
}

/// the most characters, and the most UTF-8 bytes, a goal's file name keeps
/// before a repeat's number: a disk takes 255 bytes a name, and the bytes
/// left over hold " (10)"
const NAME_CHARS: usize = 200;
const NAME_BYTES: usize = 240;
/// the longest tail a cut name keeps as its extension
const EXT_CHARS: usize = 16;

fn name_fits(s: &str) -> bool {
    s.chars().count() <= NAME_CHARS && s.len() <= NAME_BYTES
}

/// a name without the dots and spaces it ends in, which some disks drop
fn trim_tail(s: &str) -> &str {
    s.trim_end_matches(['.', ' '])
}

/// A name cut to `NAME_CHARS` and `NAME_BYTES`, a whole character at a time,
/// its extension kept when it is a short one.
fn clamp_name(name: &str) -> String {
    if name_fits(name) {
        return name.to_string();
    }
    let ext = match name.rfind('.') {
        Some(dot) if dot > 0 && js_len(&name[dot..]) <= EXT_CHARS => &name[dot..],
        _ => "",
    };
    let ext_chars = ext.chars().count();
    let mut stem: String = name[..name.len() - ext.len()]
        .chars()
        .take(NAME_CHARS.saturating_sub(ext_chars))
        .collect();
    while !stem.is_empty() {
        let candidate_chars = stem.chars().count() + ext_chars;
        let candidate_bytes = stem.len() + ext.len();
        if candidate_chars <= NAME_CHARS && candidate_bytes <= NAME_BYTES {
            break;
        }
        stem.pop();
    }
    format!("{}{ext}", trim_tail(&stem))
}

/// `goalFileNames()`: plain, unique names for the files a goal brings: each
/// label stripped of control characters, cut to its last path part, its
/// trailing dots and spaces dropped, an empty name made `file`, a long one
/// cut to fit (`clamp_name`), and a repeat `name (2).ext`. Same length and
/// order as the input.
pub fn goal_file_names(labels: &[impl AsRef<str>]) -> Vec<String> {
    let mut seen = HashSet::new();
    labels
        .iter()
        .map(|label| {
            let cleaned: String = label
                .as_ref()
                .chars()
                .filter(|c| !c.is_control())
                .collect();
            let last = cleaned.rsplit(['/', '\\']).next().unwrap_or("");
            let plain = clamp_name(trim_tail(last));
            let base = if plain.is_empty() {
                "file".to_string()
            } else {
                plain
            };
            let (stem, ext) = match base.rfind('.') {
                Some(dot) if dot > 0 => (&base[..dot], &base[dot..]),
                _ => (base.as_str(), ""),
            };
            let mut name = base.clone();
            let mut n = 2usize;
            while seen.contains(&name) {
                name = format!("{stem} ({n}){ext}");
                n += 1;
            }
            seen.insert(name.clone());
            name
        })
        .collect()
}

/// `cardFilesLine()`: the line that tells a card's worker where Eric's files
/// for it are.
pub fn card_files_line(dir: &str, files: &[impl AsRef<str>]) -> String {
    let paths = files
        .iter()
        .map(|f| format!("{dir}/{}", f.as_ref()))
        .collect::<Vec<_>>()
        .join(", ");
    format!("Files from Eric for this task: {paths}")
}

/// `withStandingRules()`: the brief with Eric's standing rules from
/// `~/.claude/manager.md` under their own heading; the brief alone when there
/// are none.
pub fn with_standing_rules(brief: &str, rules: Option<&str>) -> String {
    match non_empty_trim(rules) {
        Some(text) => format!("{brief}\n\n## Eric's standing rules\n\n{text}"),
        None => brief.to_string(),
    }
}

/// `CardCarries`: what a card carries, in the words its facts line shows.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CardCarries {
    /// the loadout's word and its title
    pub loadout: Option<(String, String)>,
    pub workflow: Option<String>,
    pub after: Option<String>,
    pub files: Option<String>,
    pub tree: Option<String>,
    pub project: Option<String>,
}

/// `overrides()`: the fields of a loadout Eric changed on the card. A field
/// counts when it is there at all, null included, as `!== undefined` has it.
fn overrides(e: &Value) -> Vec<String> {
    let list = |v: &Value| {
        let l = v.as_array().map_or(&[][..], Vec::as_slice);
        if l.is_empty() {
            "none".to_string()
        } else {
            crate::js::join(l, ", ")
        }
    };
    let mut out = Vec::new();
    if let Some(m) = e.get("model") {
        out.push(format!("model {}", template(Some(m))));
    }
    if let Some(m) = e.get("effort") {
        out.push(format!("effort {}", template(Some(m))));
    }
    if let Some(s) = e.get("skills") {
        out.push(format!("skills {}", list(s)));
    }
    if let Some(s) = e.get("mcp") {
        out.push(format!("servers {}", list(s)));
    }
    if let Some(p) = e.get("provider") {
        out.push(format!("provider {}", template(Some(p))));
    }
    out
}

/// `cardCarries()`: the words a card's facts line adds: its loadout (with
/// "changed" when Eric overrode a field, the overrides in its title), its
/// workflow, "after t1, t3" for the cards it waits for, "files: shot.png,
/// notes.md" for the goal's files its worker takes (FR-067), "in tree
/// feat/x" for a card that runs in a kept worktree, and "new project" for a
/// card that makes one in the incubator.
pub fn card_carries(task: &Value) -> CardCarries {
    let mut out = CardCarries::default();
    let e = task.get("equip").filter(|e| !e.is_null());
    let loadout = e.and_then(|e| e.get("loadout"));
    if loadout.and_then(Value::as_str) == Some(NO_LOADOUT) {
        out.loadout = Some((
            "no loadout".into(),
            "no loadout, not even the one the repo, machine or kit would give it".into(),
        ));
    } else if let (Some(e), true) = (e, truthy(loadout)) {
        let name = template(loadout);
        let set = overrides(e);
        let word = if set.is_empty() {
            name.clone()
        } else {
            format!("{name}, changed")
        };
        let mut title = vec![format!("loadout {name}")];
        title.extend(set);
        out.loadout = Some((word, title.join("; ")));
    }
    if truthy_at(task, "workflow") {
        out.workflow = Some(field(task, "workflow"));
    }
    let after = list_at(task, "after");
    if !after.is_empty() {
        out.after = Some(format!("after {}", crate::js::join(after, ", ")));
    }
    let files = list_at(task, "files");
    if !files.is_empty() {
        out.files = Some(format!("files: {}", crate::js::join(files, ", ")));
    }
    if truthy_at(task, "tree") {
        out.tree = Some(format!("in tree {}", field(task, "tree")));
    }
    if is_project_card(task) {
        out.project = Some("new project".into());
    }
    out
}

/// `cardCounts()`: the cards in a few words for the block's head: "3 cards
/// · 1 proposed, 2 running".
pub fn card_counts(tasks: &[Value]) -> String {
    let order = ["proposed", "queued", "running", "done", "failed", "dropped"];
    let parts: Vec<String> = order
        .iter()
        .map(|s| {
            let n = tasks
                .iter()
                .filter(|t| t.get("state").and_then(Value::as_str) == Some(s))
                .count();
            (s, n)
        })
        .filter(|(_, n)| *n > 0)
        .map(|(s, n)| format!("{n} {s}"))
        .collect();
    let head = format!(
        "{} {}",
        tasks.len(),
        if tasks.len() == 1 { "card" } else { "cards" }
    );
    if parts.is_empty() {
        head
    } else {
        format!("{head} · {}", parts.join(", "))
    }
}

#[cfg(test)]
mod tests;
