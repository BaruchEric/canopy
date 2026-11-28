//! What each agent-driven action means (`src/core/actions.ts`): the words
//! the pre-flight shows, the prompt a run's first message is framed in,
//! and how a tool call reads in the timeline, in one vocabulary for Claude
//! Code's tools and Codex's items. Every prompt is byte for byte the
//! TypeScript's, since the harness reads it on stdin.
//!
//! The flow engine reads `checkWhen` here, whether a workflow's
//! precondition holds on a repo (a fleet passes each repo through it, and
//! the trigger engine's schedule `only` filter reads it too). Text is cut
//! in UTF-16 units, as JavaScript's `slice` cuts it, with `js::slice_units`:
//! half of a surrogate pair left at a cut prints as U+FFFD, as Bun writes a
//! lone surrogate.

use crate::js::slice_units;
use crate::pathx::js_trim;
use crate::runtypes::{FlowStepName, RunBranch, WorkspaceScope};
use crate::types::Repo;
use crate::work::{HANDOFF_HEADING, WorkNote, handoff_fence, trailer_line};
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::LazyLock;

/// `ActionSpec["mode"]`: how the note is framed and how the prompt closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionMode {
    Job,
    Ask,
    Chat,
}

/// `ActionSpec`.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionSpec {
    /// menu label
    pub label: String,
    /// confirm-button verb, also the run's title
    pub verb: String,
    /// one short paragraph for the pre-flight dialog
    pub blurb: String,
    pub note_placeholder: String,
    /// the note is the whole prompt, so it cannot be empty
    pub note_required: bool,
    /// permission rules added for the session
    pub allowed_tools: Vec<String>,
    pub max_turns: i64,
    /// the card chip's word while the run is going
    pub progress: String,
    /// a run that leaves git status untouched is reported as "no change"
    pub expects_change: bool,
    /// the task paragraph of the prompt
    pub task: String,
    pub mode: ActionMode,
    /// what a run holding canopy's tools is told about them (FR-038)
    pub brief: Option<String>,
    /// no one answers this run: every prompt is denied with this message
    pub unattended: Option<String>,
    /// Claude's starting permission mode, `"plan"`
    pub permission_mode: Option<String>,
    /// a flow's step: which workflow and step
    pub flow_step: Option<FlowStepName>,
    /// a Claude session to resume rather than start
    pub resume: Option<String>,
    /// the whole first message, in place of the built prompt
    pub message: Option<String>,
    /// the agent works away from the repo (a coordinator)
    pub detached: bool,
}

fn safety_for(place: &str) -> String {
    format!(
        "- {place}
- Never rewrite published history, never force-push, never discard uncommitted work, never run destructive git commands (reset --hard, clean, checkout -- on tracked files).
- Do not add a Co-Authored-By trailer or any mention of Claude, Codex or an AI agent to commit messages.
- No backticks in commit messages."
    )
}

const DONE: &str = "- canopy shows this repo as \"changed\" for as long as git status lists anything at all: untracked files, and submodules with new commits, modified content, or untracked content inside them. The job is done when the list is empty and the branch is not ahead, or when the user has decided to leave something.";

const STUCK: &str = "- When you cannot finish the task as stated (nothing you would commit on your own, a decision only the user can make, a conflict), do not end the run by explaining. Ask with AskUserQuestion, giving the concrete options, then do what the user picks. Explaining is for the summary after the work.";

const SUMMARY: &str = "- Finish with a short plain-prose summary of what you did (commit hashes, remote, URL) and anything you left alone and why. No headings, no bullet lists.";

/// An incubator stage's step in place of DONE, STUCK and SUMMARY.
const STAGE: &str = "- No one watches this run: it is a stage of canopy's incubator. Ask the user nothing and wait on no answer; when you cannot finish the step as its task says, say what is missing and stop.
- Commit only what the task says to commit, and never push: canopy commits its own files under .canopy/ and makes every push itself.
- Finish with the closing words the task asks for.";

/// The rule sets of one safety wording.
struct Rules {
    job: String,
    ask: String,
    chat: String,
    stage: String,
}

fn rules_for(safety: &str) -> Rules {
    Rules {
        job: ["Ground rules:", safety, DONE, STUCK, SUMMARY].join("\n"),
        ask: ["Ground rules:", safety, STUCK, SUMMARY].join("\n"),
        chat: ["Ground rules:", safety].join("\n"),
        stage: ["Ground rules:", safety, STAGE].join("\n"),
    }
}

static RULES: LazyLock<Rules> = LazyLock::new(|| {
    rules_for(&safety_for(
        "Work only inside this repository (submodules under it included).",
    ))
});
static WS_RULES: LazyLock<Rules> = LazyLock::new(|| {
    rules_for(&safety_for(
        "Work only inside these folders (submodules under them included).",
    ))
});

const GIT_READ: [&str; 8] = [
    "Bash(git status:*)",
    "Bash(git diff:*)",
    "Bash(git log:*)",
    "Bash(git show:*)",
    "Bash(git branch:*)",
    "Bash(git remote:*)",
    "Bash(git rev-parse:*)",
    "Bash(git fetch:*)",
];
const GIT_COMMIT: [&str; 3] = [
    "Bash(git add:*)",
    "Bash(git commit:*)",
    "Bash(git restore --staged:*)",
];
const GIT_PUSH: [&str; 1] = ["Bash(git push:*)"];
const BUN: [&str; 5] = [
    "Bash(bun run:*)",
    "Bash(bun test:*)",
    "Bash(bun install)",
    "Bash(bun x:*)",
    "Bash(bunx:*)",
];
const READ: [&str; 3] = ["Read", "Glob", "Grep"];

/// `TOOL_SETS`: the names a workflow step's `tools:` line may use in place
/// of rules, in the TypeScript's order.
pub const TOOL_SETS: [(&str, &[&str]); 5] = [
    ("git-read", &GIT_READ),
    ("git-commit", &GIT_COMMIT),
    ("git-push", &GIT_PUSH),
    ("bun", &BUN),
    ("read", &READ),
];

/// `TOOL_SETS[name]`.
pub fn tool_set(name: &str) -> Option<&'static [&'static str]> {
    TOOL_SETS.iter().find(|(n, _)| *n == name).map(|(_, s)| *s)
}

fn owned(xs: &[&str]) -> Vec<String> {
    xs.iter().map(|s| s.to_string()).collect()
}

/// The built-in actions in `ACTIONS`' order.
pub const ACTION_NAMES: [&str; 5] = ["ask", "propose", "chat", "coordinate", "compare"];

/// `ACTIONS[action]`: ask, propose, chat, coordinate, compare.
pub fn action_spec(action: &str) -> Option<ActionSpec> {
    let base = |verb: &str| ActionSpec {
        label: String::new(),
        verb: verb.into(),
        blurb: String::new(),
        note_placeholder: String::new(),
        note_required: false,
        allowed_tools: vec![],
        max_turns: 0,
        progress: String::new(),
        expects_change: false,
        task: String::new(),
        mode: ActionMode::Job,
        brief: None,
        unattended: None,
        permission_mode: None,
        flow_step: None,
        resume: None,
        message: None,
        detached: false,
    };
    let read_git: Vec<String> = READ
        .iter()
        .chain(GIT_READ.iter())
        .map(|s| s.to_string())
        .collect();
    Some(match action {
        "ask" => ActionSpec {
            label: "ask the agent…".into(),
            blurb: "The repo's agent opens in this repo with your note as the task. It asks before running anything beyond reading files and git status.".into(),
            note_placeholder: "what should the agent do in this repo?".into(),
            note_required: true,
            allowed_tools: owned(&GIT_READ),
            max_turns: 60,
            progress: "working".into(),
            expects_change: false,
            mode: ActionMode::Ask,
            task: "Task: see the note below.".into(),
            ..base("ask")
        },
        "propose" => ActionSpec {
            label: "plan, then build…".into(),
            blurb: "The repo's agent reads the code and proposes a step-by-step plan without changing anything. You approve it, send it back with notes, or turn it down. Once approved it builds the plan in the same session, with a checklist you can watch.".into(),
            note_placeholder: "what should be built?".into(),
            note_required: true,
            allowed_tools: read_git,
            max_turns: 200,
            progress: "planning".into(),
            expects_change: true,
            mode: ActionMode::Ask,
            permission_mode: Some("plan".into()),
            task: "Task: plan, then build what the note below asks for. You start in plan mode. Read what you need, using subagents for wide reading, then present a step-by-step plan with ExitPlanMode. Change nothing before the plan is approved. The user may send the plan back with notes; revise it and present it again. Once it is approved: track each step of the plan with your task tool, hand steps that do not depend on each other to subagents running in parallel, run the repository's own checks (typecheck, lint, tests and build, as its scripts name them) at the end, and do not commit unless the note asks you to.".into(),
            ..base("plan")
        },
        "chat" => ActionSpec {
            label: "chat…".into(),
            blurb: "A conversation with the repo's agent in this repo, turn by turn, in canopy. It asks before running anything beyond reading files and git status.".into(),
            note_placeholder: "say something about this repo".into(),
            note_required: false,
            allowed_tools: owned(&GIT_READ),
            max_turns: 100,
            progress: "replying".into(),
            expects_change: false,
            mode: ActionMode::Chat,
            task: "Task: hold a conversation. The user is chatting with you about this repository from canopy's chat box, and every later message arrives the same way. Answer each message on its own; when a message asks for work, do it. Keep replies short and in plain prose unless the user asks for more. Ask with AskUserQuestion when a choice is theirs to make.".into(),
            ..base("chat")
        },
        "coordinate" => ActionSpec {
            label: "coordinate…".into(),
            blurb: "A chat that turns your goal into tasks, each one a branch run in one repo, and proposes them as cards you can edit. Nothing starts until you press start these; at most 3 run at once, and each one's outcome comes back into the chat.".into(),
            note_placeholder: "what should get done, across which repos?".into(),
            note_required: true,
            allowed_tools: vec![],
            max_turns: 100,
            progress: "coordinating".into(),
            expects_change: false,
            mode: ActionMode::Chat,
            detached: true,
            task: "Task: you are canopy's coordinator. Turn the user's goal into tasks, each one branch run's worth of work in one repo, and propose them to canopy. Start nothing yourself.".into(),
            ..base("coordinate")
        },
        "compare" => ActionSpec {
            label: "compare branches".into(),
            blurb: "Read and rank the ready branches from a best-of-N run.".into(),
            note_placeholder: String::new(),
            note_required: false,
            allowed_tools: read_git,
            max_turns: 40,
            progress: "comparing".into(),
            expects_change: false,
            mode: ActionMode::Job,
            unattended: Some("This comparison is read-only. Use only the listed reading tools; every other tool is refused.".into()),
            task: "Task: compare the best-of-N branch diffs and return the requested ranking.".into(),
            ..base("compare")
        },
        _ => return None,
    })
}

/// `planWords(action, workspace)`: the plan sheet's blurb and note
/// placeholder; a workspace run speaks of the workspace.
pub fn plan_words(action: &str, workspace: Option<&str>) -> Option<(String, String)> {
    let spec = action_spec(action)?;
    let Some(ws) = workspace.filter(|w| !w.is_empty()) else {
        return Some((spec.blurb, spec.note_placeholder));
    };
    let steady = "It asks before running anything beyond reading files and git status.";
    Some(match action {
        "ask" => (
            format!(
                "The agent opens in workspace {ws}'s primary with your note as the task, and can work in its other folders too. {steady}"
            ),
            format!("what should the agent do in workspace {ws}?"),
        ),
        "chat" => (
            format!(
                "A conversation with the agent across workspace {ws}'s folders, turn by turn, in canopy. {steady}"
            ),
            format!("say something about workspace {ws}"),
        ),
        "propose" => (
            format!(
                "The agent reads across workspace {ws}'s folders and proposes a step-by-step plan without changing anything. You approve it, send it back with notes, or turn it down. Once approved it builds the plan in the same session."
            ),
            format!("what should be built in workspace {ws}?"),
        ),
        _ => (spec.blurb, spec.note_placeholder),
    })
}

/// `repoFacts`: branch, changes, ahead, behind, no upstream.
pub fn repo_facts(repo: &Repo) -> Vec<String> {
    let Some(st) = &repo.status else {
        return vec![];
    };
    let mut facts = vec![st.branch.clone()];
    facts.push(if st.files.len() == 1 {
        "1 changed file".into()
    } else {
        format!("{} changed files", st.files.len())
    });
    if st.ahead != 0 {
        facts.push(format!("{} unpushed", st.ahead));
    }
    if st.behind != 0 {
        facts.push(format!("{} behind", st.behind));
    }
    if st.upstream.is_none() {
        facts.push("no upstream".into());
    }
    facts
}

/// `branchLine`: the paragraph a branch run's prompt ends with.
pub fn branch_line(name: &str, dir: &str, target: &str, work: Option<&str>) -> String {
    let line = format!(
        "You work on the branch {name}, in a worktree of its own at {dir}, cut from {target}. Commit your work on this branch with a message that says what changed, and do not push. Being ahead of {target} here is expected: canopy's landing queue rebases the branch and lands it on {target} once the user says so."
    );
    let Some(work) = work.filter(|w| !w.is_empty()) else {
        return line;
    };
    format!(
        "{line} End every commit message with the line \"{}\" after a blank line: the trailer that ties the commit to this work. Before you end, leave one or two lines for whoever picks this up next, under a {HANDOFF_HEADING} heading at the end of your closing message.",
        trailer_line(work)
    )
}

/// `branchPrompt(repo, spec, note, b)` with no work notes: a first run.
pub fn branch_prompt(repo: &Repo, spec: &ActionSpec, note: &str, b: &RunBranch) -> String {
    branch_prompt_with_notes(repo, spec, note, b, &[])
}

/// `branchPrompt(repo, spec, note, b, notes)`: the usual prompt framed by
/// the worktree, the branch paragraph last, and a later run's notes fenced
/// ahead of it.
pub fn branch_prompt_with_notes(
    repo: &Repo,
    spec: &ActionSpec,
    note: &str,
    b: &RunBranch,
    notes: &[WorkNote],
) -> String {
    let framed = Repo {
        path: b.dir.clone(),
        status: None,
        ..repo.clone()
    };
    let prompt = format!(
        "{}\n\n{}",
        build_prompt(&framed, spec, note, None, false, false),
        branch_line(&b.name, &b.dir, &b.target, b.work.as_deref())
    );
    let fence = handoff_fence(notes);
    if fence.is_empty() {
        prompt
    } else {
        format!("{fence}\n\n{prompt}")
    }
}

/// `checkWhen()`: Ok when the repo meets the workflow's `when`, else why
/// not. A repo that could not be read never does.
pub fn check_when(repo: &Repo, when: &str) -> Result<(), String> {
    // `if (repo.error)`: an empty error is no error
    if repo.error.as_deref().is_some_and(|e| !e.is_empty()) {
        return Err("not a readable repo".into());
    }
    let st = repo.status.as_ref();
    let dirty = st.map_or(0, |s| s.files.len()) > 0;
    let unpushed = st.map_or(0, |s| s.ahead) > 0
        || st
            .and_then(|s| s.upstream.as_deref())
            .is_none_or(str::is_empty);
    let why = match when {
        "dirty" if !dirty => "nothing to commit",
        "unpushed" if !unpushed => "nothing to push",
        "dirty-or-unpushed" if !dirty && !unpushed => "nothing to commit or push",
        _ => return Ok(()),
    };
    Err(why.into())
}

/// `busyWith`: what a start refused for a run already going says.
pub fn busy_with(name: &str, verb: &str) -> String {
    format!("{name} already has a run going ({verb})")
}

/// `checkoutFull`: what a start refused for a full checkout says (FR-073).
pub fn checkout_full(name: &str, most: usize) -> String {
    format!("{name} has {most} runs going in its checkout; end one first")
}

/// `SHARED_CHECKOUT`: the rule a run gets when others work in its checkout.
pub const SHARED_CHECKOUT: &str = "- Other agents are working in this checkout at the same time as you. Files you did not touch may change or show as uncommitted: leave them as they are. Do not revert, stash, reset, reformat or delete them, and commit only what your own task covers, naming the files you commit rather than adding everything.";

/// `sharingNote(workflows, runs, where)`: what a run's timeline says it
/// shares the checkout with as it begins; None when it has it alone.
/// `place` defaults to "the checkout".
pub fn sharing_note(workflows: &[String], runs: &[String], place: Option<&str>) -> Option<String> {
    let place = place.unwrap_or("the checkout");
    let flow = match workflows {
        [] => String::new(),
        [one] => format!("the {one} workflow"),
        [rest @ .., last] => format!("the {} and {last} workflows", rest.join(", ")),
    };
    if runs.is_empty() {
        return (!flow.is_empty()).then(|| format!("sharing {place} with {flow}"));
    }
    let others = if runs.len() == 1 {
        "another run".to_string()
    } else {
        format!("{} other runs", runs.len())
    };
    let lead = if flow.is_empty() {
        String::new()
    } else {
        format!("{flow} and ")
    };
    Some(format!(
        "sharing {place} with {lead}{others}: {}",
        runs.join(", ")
    ))
}

/// `splitMembers(ws, primary, repos, isSeed)` over the workspace's member
/// paths: the local repos a run adds as folders, and in words the members
/// it leaves out.
pub fn split_members(
    members: &[String],
    primary: &str,
    repos: &[Repo],
    is_seed: impl Fn(&Repo) -> bool,
) -> (Vec<Repo>, Vec<String>) {
    let mut others = vec![];
    let mut skipped = vec![];
    for p in members {
        if p == primary {
            continue;
        }
        match repos.iter().find(|x| &x.path == p) {
            None => skipped.push(format!("{p} (not found by the last scan)")),
            Some(r) if r.host.is_some() => {
                skipped.push(format!("{p} (on {})", r.host.as_deref().unwrap_or("")))
            }
            Some(r) if r.forge.is_some() => skipped.push(format!("{p} (on the forge)")),
            Some(r) if is_seed(r) => skipped.push(format!("{p} (an incubator seed)")),
            Some(r) => others.push(r.clone()),
        }
    }
    (others, skipped)
}

/// `FIRST_MESSAGE`: the line a chat's first message follows.
pub const FIRST_MESSAGE: &str = "First message from the user:";

/// `buildPrompt(repo, spec, note, scope, stage, shared)`: the full prompt
/// for a run.
pub fn build_prompt(
    repo: &Repo,
    spec: &ActionSpec,
    note: &str,
    scope: Option<&WorkspaceScope>,
    stage: bool,
    shared: bool,
) -> String {
    if spec.detached {
        let first = js_trim(note);
        return if first.is_empty() {
            spec.task.clone()
        } else {
            format!("{}\n\n{FIRST_MESSAGE}\n{first}", spec.task)
        };
    }
    let facts = repo_facts(repo);
    let rules: &Rules = if scope.is_some() { &WS_RULES } else { &RULES };
    let head_lines: Vec<String> = match scope {
        Some(s) => vec![
            format!(
                "You are working across the workspace {}, launched from canopy (a multi-repo git dashboard).",
                s.workspace
            ),
            format!(
                "Primary folder, where new code goes: {} (the git repository {}).",
                s.primary, repo.name
            ),
            if s.others.is_empty() {
                String::new()
            } else {
                format!(
                    "Other folders you may read and change: {}.",
                    s.others.join(", ")
                )
            },
            if facts.is_empty() {
                String::new()
            } else {
                format!("Primary's current state: {}.", facts.join(", "))
            },
        ],
        None => vec![
            format!(
                "You are in the git repository {} at {}, launched from canopy (a multi-repo git dashboard).",
                repo.name, repo.path
            ),
            if facts.is_empty() {
                String::new()
            } else {
                format!("Current state: {}.", facts.join(", "))
            },
        ],
    };
    let head = head_lines
        .into_iter()
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let trimmed = js_trim(note);
    let note_block = if trimmed.is_empty() {
        String::new()
    } else {
        match spec.mode {
            ActionMode::Ask => format!("Note from the user:\n{trimmed}"),
            ActionMode::Chat => format!("{FIRST_MESSAGE}\n{trimmed}"),
            ActionMode::Job => {
                format!("Note from the user (follow it where it applies):\n{trimmed}")
            }
        }
    };
    let own = match spec.mode {
        ActionMode::Chat => &rules.chat,
        ActionMode::Ask => &rules.ask,
        ActionMode::Job if stage => &rules.stage,
        ActionMode::Job => &rules.job,
    };
    let ground = if shared {
        format!("{own}\n{SHARED_CHECKOUT}")
    } else {
        own.clone()
    };
    let brief = spec.brief.clone().unwrap_or_default();
    let parts = if spec.mode == ActionMode::Chat {
        [head, spec.task.clone(), ground, brief, note_block]
    } else {
        [head, spec.task.clone(), note_block, ground, brief]
    };
    parts
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Paths inside the repo lose the repo prefix.
fn shorten(path: &str, root: Option<&str>) -> String {
    match root.filter(|r| !r.is_empty()) {
        Some(r) => match path.strip_prefix(&format!("{r}/")) {
            Some(rest) => rest.to_string(),
            None => path.to_string(),
        },
        None => path.to_string(),
    }
}

/// `FileChangeInput`: one file a Codex file change touches.
#[derive(Debug, Clone, PartialEq)]
pub struct FileChangeInput {
    pub path: String,
    pub kind: String,
    pub move_path: Option<String>,
    pub diff: String,
}

/// A tool input's `changes`, the ones well formed enough to name.
fn changes_of(input: &Map<String, Value>) -> Vec<FileChangeInput> {
    let Some(raw) = input.get("changes").and_then(Value::as_array) else {
        return vec![];
    };
    raw.iter()
        .filter_map(|c| {
            let o = c.as_object()?;
            let path = o
                .get("path")
                .and_then(Value::as_str)
                .filter(|p| !p.is_empty())?;
            Some(FileChangeInput {
                path: path.to_string(),
                kind: o
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("update")
                    .to_string(),
                move_path: o
                    .get("movePath")
                    .and_then(Value::as_str)
                    .filter(|p| !p.is_empty())
                    .map(String::from),
                diff: o
                    .get("diff")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            })
        })
        .collect()
}

/// "edit a.ts", "write b.ts", "move c.ts to d.ts", "edit a.ts, b.ts and 2 more"
fn changes_title(changes: &[FileChangeInput], root: Option<&str>) -> String {
    let Some(one) = changes.first() else {
        return "edit files".into();
    };
    if changes.len() == 1 {
        let path = shorten(&one.path, root);
        if one.kind == "add" {
            return format!("write {path}");
        }
        if one.kind == "delete" {
            return format!("delete {path}");
        }
        if let Some(to) = &one.move_path {
            return format!("move {path} to {}", shorten(to, root));
        }
        return format!("edit {path}");
    }
    let names: Vec<String> = changes
        .iter()
        .take(2)
        .map(|c| shorten(&c.path, root))
        .collect();
    let more = changes.len() - names.len();
    format!(
        "edit {}{}",
        names.join(", "),
        if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        }
    )
}

/// Each file under its path, its diff after it.
fn changes_diff(changes: &[FileChangeInput], root: Option<&str>) -> String {
    changes
        .iter()
        .map(|c| js_trim(&format!("{}\n{}", shorten(&c.path, root), js_trim(&c.diff))).to_string())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The access a sandbox permission request asks for, as words.
fn access_words(input: &Map<String, Value>, root: Option<&str>) -> String {
    let empty = Map::new();
    let rec = |v: Option<&Value>| {
        v.and_then(Value::as_object)
            .cloned()
            .unwrap_or_else(|| empty.clone())
    };
    let net = rec(input.get("network"));
    let fs = rec(input.get("fileSystem"));
    let paths = |k: &str| -> Vec<String> {
        fs.get(k)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut words = vec![];
    if net.get("enabled") == Some(&Value::Bool(true)) {
        words.push("network".to_string());
    }
    words.extend(
        paths("write")
            .iter()
            .map(|p| format!("write {}", shorten(p, root))),
    );
    words.extend(
        paths("read")
            .iter()
            .map(|p| format!("read {}", shorten(p, root))),
    );
    words.join(", ")
}

static MCP_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^mcp__(.+?)__(.+)$").unwrap());

/// The first string among a tool's input, in JavaScript's key order,
/// clipped to 80.
fn first_string(input: &Map<String, Value>) -> String {
    let obj = Value::Object(input.clone());
    crate::js::keys(Some(&obj))
        .into_iter()
        .find_map(|k| input.get(k).and_then(Value::as_str))
        .map(|s| slice_units(s, 0, Some(80)))
        .unwrap_or_default()
}

/// `describeTool(name, input, root)`: the one line the timeline shows for a
/// tool call.
pub fn describe_tool(name: &str, input: &Map<String, Value>, root: Option<&str>) -> String {
    let s = |k: &str| -> String {
        input
            .get(k)
            .and_then(Value::as_str)
            .map(|v| shorten(v, root))
            .unwrap_or_default()
    };
    match name {
        "Bash" => {
            let c = s("command");
            if c.is_empty() {
                "shell command".into()
            } else {
                c
            }
        }
        "Read" => format!("read {}", s("file_path")),
        "Edit" | "MultiEdit" => {
            if input.get("changes").is_some_and(Value::is_array) {
                changes_title(&changes_of(input), root)
            } else {
                format!("edit {}", s("file_path"))
            }
        }
        "Write" => format!("write {}", s("file_path")),
        "Glob" => format!("find {}", s("pattern")),
        "Grep" => format!("search {}", s("pattern")),
        "AskUserQuestion" => "ask you a question".into(),
        "Task" | "Agent" => {
            let d = s("description");
            format!("agent: {}", if d.is_empty() { "subtask".into() } else { d })
        }
        "Skill" => format!("skill {}", s("skill")),
        "TaskCreate" => format!("todo: {}", s("subject")),
        "TaskUpdate" => format!("todo {}: {}", s("taskId"), s("status")),
        "TodoWrite" | "Plan" => "update the plan".into(),
        "WebSearch" => {
            let q = s("query");
            if q.is_empty() {
                "web search".into()
            } else {
                format!("web search {q}")
            }
        }
        "Network" => {
            let h = s("host");
            format!(
                "network access to {}",
                if h.is_empty() {
                    "the network".into()
                } else {
                    h
                }
            )
        }
        "Permissions" => {
            let w = access_words(input, root);
            format!(
                "more access: {}",
                if w.is_empty() {
                    "sandbox permissions".into()
                } else {
                    w
                }
            )
        }
        _ => {
            let first = first_string(input);
            if let Some(c) = MCP_NAME.captures(name) {
                let tail = if first.is_empty() {
                    String::new()
                } else {
                    format!(" {first}")
                };
                return format!("{} {}{tail}", &c[1], &c[2]);
            }
            if first.is_empty() {
                name.to_string()
            } else {
                format!("{name} {first}")
            }
        }
    }
}

/// `toolDetail(name, input, root)`: the multi-line detail behind a
/// permission prompt.
pub fn tool_detail(name: &str, input: &Map<String, Value>, root: Option<&str>) -> String {
    let text = |k: &str| {
        input
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    if name == "Bash"
        && let Some(c) = input.get("command").and_then(Value::as_str)
    {
        return c.to_string();
    }
    let file = input.get("file_path").and_then(Value::as_str);
    if name == "Edit" {
        if input.get("changes").is_some_and(Value::is_array) {
            return slice_units(&changes_diff(&changes_of(input), root), 0, Some(4000));
        }
        if let (Some(f), Some(_)) = (file, input.get("diff").and_then(Value::as_str)) {
            let whole = format!("{}\n{}", shorten(f, root), js_trim(&text("diff")));
            return slice_units(js_trim(&whole), 0, Some(4000));
        }
    }
    if name == "Edit"
        && let Some(f) = file
    {
        let diff = |k: &str, sign: &str| -> Vec<String> {
            let v = text(k);
            if v.is_empty() {
                vec![]
            } else {
                v.split('\n').map(|l| format!("{sign} {l}")).collect()
            }
        };
        let mut lines = vec![shorten(f, root)];
        lines.extend(diff("old_string", "-"));
        lines.extend(diff("new_string", "+"));
        return slice_units(&lines.join("\n"), 0, Some(4000));
    }
    if name == "Write"
        && let Some(f) = file
    {
        let body = text("content");
        let lines: Vec<&str> = body.split('\n').collect();
        let shown = lines
            .iter()
            .take(40)
            .copied()
            .collect::<Vec<_>>()
            .join("\n");
        let more = if lines.len() > 40 {
            format!("\n… ({} more lines)", lines.len() - 40)
        } else {
            String::new()
        };
        return slice_units(
            &format!("{}\n{shown}{more}", shorten(f, root)),
            0,
            Some(4000),
        );
    }
    if name == "MultiEdit"
        && let Some(f) = file
    {
        return shorten(f, root);
    }
    if name == "Network" && !text("host").is_empty() {
        return js_trim(&format!("{} {}", text("protocol"), text("host"))).to_string();
    }
    let js = crate::jsjson::to_js(&Value::Object(input.clone()));
    slice_units(&crate::js::pretty(&js), 0, Some(4000))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{RepoFile, RepoStatus};
    use serde_json::json;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    fn status() -> RepoStatus {
        RepoStatus {
            branch: "main".into(),
            upstream: Some("origin/main".into()),
            ahead: 0,
            behind: 0,
            files: vec![],
            last_commit: None,
            user: None,
            tip: None,
            elsewhere: None,
            lines: None,
        }
    }

    fn repo_with(f: impl FnOnce(&mut RepoStatus)) -> Repo {
        let mut st = status();
        f(&mut st);
        Repo {
            id: "apps/orchard".into(),
            name: "orchard".into(),
            path: "/tmp/grove/apps/orchard".into(),
            group: "apps".into(),
            source: "launch".into(),
            status: Some(st),
            ..Default::default()
        }
    }

    fn repo() -> Repo {
        repo_with(|_| {})
    }

    fn file() -> RepoFile {
        RepoFile {
            path: "a.ts".into(),
            orig: None,
            index: ".".into(),
            worktree: "M".into(),
            untracked: false,
            conflicted: false,
            mtime: None,
        }
    }

    fn scope() -> WorkspaceScope {
        WorkspaceScope {
            workspace: "bike-trips".into(),
            primary: "/tmp/grove/apps/orchard".into(),
            others: vec!["/w/trips-analysis".into()],
            other_ids: None,
            skipped: vec![],
        }
    }

    fn spec(a: &str) -> ActionSpec {
        action_spec(a).unwrap()
    }

    fn branch(work: Option<&str>) -> RunBranch {
        RunBranch {
            name: "run/w-test2345-add-a-test".into(),
            target: "main".into(),
            base: "abc".into(),
            dir: "/w/x".into(),
            state: crate::runtypes::RunBranchState::Working,
            origin: "o1".into(),
            work: work.map(String::from),
            group: None,
            open_pr: false,
            held: false,
        }
    }

    fn sv(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn asks_for_the_work_trailer_on_every_commit_and_the_handoff_heading_and_nothing_of_either_without_an_item()
     {
        let line = branch_line(
            "run/w-test2345-add-a-test",
            "/w/x",
            "main",
            Some("w-test2345"),
        );
        assert!(line.starts_with("You work on the branch run/w-test2345-add-a-test, in a worktree of its own at /w/x, cut from main."));
        assert!(line.contains("End every commit message with the line \"Canopy-Work: w-test2345\" after a blank line: the trailer that ties the commit to this work."));
        assert!(line.ends_with(&format!("Before you end, leave one or two lines for whoever picks this up next, under a {HANDOFF_HEADING} heading at the end of your closing message.")));
        let bare = branch_line("run/x", "/w/x", "main", None);
        assert!(!bare.contains("Canopy-Work"));
        assert!(!bare.contains("Handoff"));
        assert!(
            branch_prompt(
                &repo(),
                &spec("ask"),
                "add a test",
                &branch(Some("w-test2345"))
            )
            .contains("\"Canopy-Work: w-test2345\"")
        );
    }

    fn notes() -> Vec<WorkNote> {
        vec![
            WorkNote {
                at: 1_793_008_800_000.0,
                by: "canopy".into(),
                text: "sent back: conflict in 2 files".into(),
            },
            WorkNote {
                at: 1_793_009_100_000.0,
                by: "agent".into(),
                text: "the conflict is in the lockfile; rerun install after the rebase".into(),
            },
        ]
    }

    #[test]
    fn a_later_run_on_the_branch_gets_the_items_notes_fenced_ahead_of_its_message() {
        let b = branch(Some("w-test2345"));
        let prompt = branch_prompt_with_notes(&repo(), &spec("ask"), "add a test", &b, &notes());
        assert!(prompt.starts_with(&format!("{}\n\n", handoff_fence(&notes()))));
        assert!(prompt.contains("2026-10-26 10:05 agent: the conflict is in the lockfile; rerun install after the rebase\n>>>"));
        assert!(prompt.ends_with(&branch_line(&b.name, &b.dir, &b.target, b.work.as_deref())));
        assert!(prompt.find(">>>").unwrap() < prompt.find("add a test").unwrap());
    }

    #[test]
    fn a_first_run_or_one_with_no_notes_yet_gets_no_fence() {
        let b = branch(Some("w-test2345"));
        let first = branch_prompt(&repo(), &spec("ask"), "add a test", &b);
        assert!(!first.contains("<<<"));
        assert_eq!(
            branch_prompt_with_notes(&repo(), &spec("ask"), "add a test", &b, &[]),
            first
        );
    }

    #[test]
    fn a_workspace_prompt_names_the_primary_and_the_other_folders_and_widens_the_safety_rule() {
        let p = build_prompt(
            &repo(),
            &spec("ask"),
            "add an endpoint",
            Some(&scope()),
            false,
            false,
        );
        assert!(p.contains("workspace bike-trips"));
        assert!(p.contains("Primary folder, where new code goes: /tmp/grove/apps/orchard"));
        assert!(p.contains("/w/trips-analysis"));
        assert!(p.contains("Work only inside these folders"));
        assert!(!p.contains("Work only inside this repository"));
        assert!(
            build_prompt(&repo(), &spec("ask"), "x", None, false, false)
                .contains("Work only inside this repository")
        );
        let job = build_prompt(
            &repo(),
            &ActionSpec {
                brief: Some("TOOLS BRIEF".into()),
                ..spec("ask")
            },
            "x",
            None,
            false,
            false,
        );
        assert!(job.ends_with("TOOLS BRIEF"));
        let chat = build_prompt(
            &repo(),
            &ActionSpec {
                brief: Some("TOOLS BRIEF".into()),
                ..spec("chat")
            },
            "hello",
            None,
            false,
            false,
        );
        assert!(chat.find("TOOLS BRIEF").unwrap() > 0);
        assert!(chat.ends_with(&format!("{FIRST_MESSAGE}\nhello")));
        assert!(
            !build_prompt(&repo(), &spec("ask"), "x", None, false, false).contains("TOOLS BRIEF")
        );
    }

    fn at(id: &str, path: &str) -> Repo {
        Repo {
            id: id.into(),
            name: id.into(),
            path: path.into(),
            ..repo()
        }
    }

    #[test]
    fn a_workspaces_members_split_into_local_folders_to_add_and_the_rest_left_out_in_words() {
        let repos = vec![
            at("api", "/w/api"),
            at("analysis", "/w/analysis"),
            Repo {
                host: Some("mini".into()),
                ..at("x", "ssh://mini/x")
            },
            Repo {
                forge: Some(json!({"kind": "forgejo"})),
                ..at("y", "https://forge.example/eric/y")
            },
        ];
        let members = sv(&[
            "/w/api",
            "/w/analysis",
            "ssh://mini/x",
            "https://forge.example/eric/y",
            "/w/gone",
        ]);
        let (others, skipped) = split_members(&members, "/w/analysis", &repos, |_| false);
        assert_eq!(
            others.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(),
            ["/w/api"]
        );
        assert_eq!(
            skipped,
            sv(&[
                "ssh://mini/x (on mini)",
                "https://forge.example/eric/y (on the forge)",
                "/w/gone (not found by the last scan)"
            ])
        );
        let (o, s) = split_members(&sv(&["/w/api"]), "/w/api", &repos, |_| false);
        assert!(o.is_empty() && s.is_empty());
    }

    #[test]
    fn a_member_the_caller_calls_a_seed_is_left_out_in_words_not_added() {
        let repos = vec![
            at("api", "/w/api"),
            at("_incubator/sprout", "/w/_incubator/sprout"),
            at("analysis", "/w/analysis"),
        ];
        let members = sv(&["/w/analysis", "/w/_incubator/sprout", "/w/api"]);
        let (others, skipped) = split_members(&members, "/w/analysis", &repos, |r| {
            r.path.contains("/_incubator/")
        });
        assert_eq!(
            others.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(),
            ["/w/api"]
        );
        assert_eq!(skipped, sv(&["/w/_incubator/sprout (an incubator seed)"]));
    }

    #[test]
    fn the_plan_sheets_words_name_the_workspace_on_a_workspace_run_and_stay_as_they_were_otherwise()
    {
        for action in ["ask", "chat"] {
            let s = spec(action);
            assert_eq!(
                plan_words(action, None),
                Some((s.blurb.clone(), s.note_placeholder.clone()))
            );
            let (blurb, placeholder) = plan_words(action, Some("bike")).unwrap();
            assert!(blurb.contains("workspace bike"));
            assert!(placeholder.contains("workspace bike"));
            assert!(!format!("{blurb} {placeholder}").contains("this repo"));
        }
    }

    #[test]
    fn the_coordinate_action_is_a_chat_that_changes_nothing_and_needs_a_goal() {
        let c = spec("coordinate");
        assert_eq!(c.mode, ActionMode::Chat);
        assert!(!c.expects_change);
        assert!(c.note_required);
        assert_eq!(c.verb, "coordinate");
    }

    #[test]
    fn its_plan_sheet_keeps_its_own_words_workspace_or_not() {
        let c = spec("coordinate");
        let words = Some((c.blurb.clone(), c.note_placeholder.clone()));
        assert_eq!(plan_words("coordinate", None), words);
        assert_eq!(plan_words("coordinate", Some("bike")), words);
    }

    #[test]
    fn its_prompt_is_the_brief_and_the_goal_without_the_repos_framing_or_ground_rules() {
        let s = ActionSpec {
            task: "You are the coordinator.".into(),
            ..spec("coordinate")
        };
        let p = build_prompt(
            &repo_with(|st| st.files = vec![file()]),
            &s,
            "ship the thing",
            None,
            false,
            false,
        );
        assert_eq!(
            p,
            "You are the coordinator.\n\nFirst message from the user:\nship the thing"
        );
    }

    #[test]
    fn the_compare_action_is_internal_read_only_and_denied_every_other_tool() {
        let c = spec("compare");
        assert!(c.unattended.is_some());
        assert_eq!(
            (c.verb.as_str(), c.max_turns, c.expects_change),
            ("compare", 40, false)
        );
        assert!(c.allowed_tools.contains(&"Read".to_string()));
        assert!(c.allowed_tools.contains(&"Bash(git diff:*)".to_string()));
        assert!(!c.allowed_tools.contains(&"Bash(git commit:*)".to_string()));
    }

    fn job(task: &str) -> ActionSpec {
        ActionSpec {
            mode: ActionMode::Job,
            task: task.into(),
            ..spec("ask")
        }
    }

    #[test]
    fn carries_the_repo_path_the_facts_the_task_and_the_rules() {
        let p = build_prompt(
            &repo_with(|st| {
                st.files = vec![file()];
                st.ahead = 1;
            }),
            &job("Task: commit the current changes."),
            "",
            None,
            false,
            false,
        );
        assert!(p.contains("/tmp/grove/apps/orchard"));
        assert!(p.contains("main, 1 changed file, 1 unpushed"));
        assert!(p.contains("Task: commit the current changes"));
        assert!(p.contains("Never rewrite published history"));
        assert!(!p.contains("Note from the user"));
    }

    #[test]
    fn a_note_is_quoted_and_trimmed() {
        let p = build_prompt(
            &repo(),
            &job("Task: x"),
            "  use the fork remote  ",
            None,
            false,
            false,
        );
        assert!(
            p.contains("Note from the user (follow it where it applies):\nuse the fork remote")
        );
    }

    #[test]
    fn a_chat_frames_the_first_message_and_keeps_the_safety_rules_only() {
        let p = build_prompt(
            &repo(),
            &spec("chat"),
            "what does this repo do?",
            None,
            false,
            false,
        );
        assert!(p.contains("hold a conversation"));
        assert!(p.contains("Never rewrite published history"));
        assert!(!p.contains("Finish with a short plain-prose summary"));
        assert!(p.ends_with("First message from the user:\nwhat does this repo do?"));
    }

    #[test]
    fn ask_puts_the_note_in_as_the_task() {
        let p = build_prompt(
            &repo(),
            &spec("ask"),
            "rename foo to bar",
            None,
            false,
            false,
        );
        assert!(p.contains("Task: see the note below."));
        assert!(p.contains("Note from the user:\nrename foo to bar"));
    }

    #[test]
    fn an_ask_is_done_when_the_note_is_not_when_the_repo_is_clean_and_pushed() {
        let ask = build_prompt(
            &repo_with(|st| {
                st.files = vec![file()];
                st.ahead = 1;
            }),
            &spec("ask"),
            "explain the build script",
            None,
            false,
            false,
        );
        assert!(ask.contains("Never rewrite published history"));
        assert!(ask.contains("Ask with AskUserQuestion"));
        assert!(!ask.contains("The job is done when the list is empty"));
        assert!(js_trim(&ask).ends_with("No headings, no bullet lists."));
        let j = build_prompt(&repo(), &job("Task: x"), "", None, false, false);
        assert!(j.contains("The job is done when the list is empty and the branch is not ahead"));
    }

    #[test]
    fn a_stages_rules_agree_with_its_prompts() {
        let s = job("Task: write .canopy/pick.json. Finish with one sentence: the pick and why.");
        let stage = build_prompt(&repo_with(|st| st.ahead = 1), &s, "", None, true, false);
        assert!(stage.contains("Never rewrite published history"));
        assert!(!stage.contains("AskUserQuestion"));
        assert!(!stage.contains("The job is done when the list is empty"));
        assert!(!stage.contains("short plain-prose summary"));
        assert!(stage.contains("No one watches this run"));
        assert!(stage.contains("never push"));
        assert!(js_trim(&stage).ends_with("Finish with the closing words the task asks for."));
        let j = build_prompt(&repo(), &s, "", None, false, false);
        assert!(j.contains("Ask with AskUserQuestion"));
        assert!(j.contains("The job is done when the list is empty"));
        assert!(
            build_prompt(&repo(), &spec("ask"), "explain", None, true, false)
                .contains("Ask with AskUserQuestion")
        );
    }

    #[test]
    fn every_action_has_a_spec_and_a_prompt() {
        for a in ["ask", "chat", "propose", "coordinate"] {
            assert!(!spec(a).label.is_empty());
            assert!(build_prompt(&repo(), &spec(a), "x", None, false, false).contains("Task:"));
        }
    }

    #[test]
    fn every_action_says_what_it_does_and_how_it_ends() {
        for a in ["ask", "chat", "propose", "coordinate"] {
            assert!(!spec(a).task.is_empty());
            assert!(!spec(a).progress.is_empty());
        }
        assert!(!spec("ask").expects_change);
        assert_eq!(spec("chat").mode, ActionMode::Chat);
        assert_eq!(spec("ask").mode, ActionMode::Ask);
    }

    #[test]
    fn a_job_prompt_ends_with_the_ground_rules_a_chat_prompt_ends_with_the_message() {
        let r = repo();
        let j = build_prompt(&r, &job("Task: x"), "be brief", None, false, false);
        assert!(j.contains("Note from the user (follow it where it applies):\nbe brief"));
        assert!(js_trim(&j).ends_with("No headings, no bullet lists."));
        let chat = build_prompt(&r, &spec("chat"), "hello", None, false, false);
        assert!(js_trim(&chat).ends_with("First message from the user:\nhello"));
        assert!(
            build_prompt(&r, &spec("ask"), "do x", None, false, false)
                .contains("Note from the user:\ndo x")
        );
    }

    #[test]
    fn names_what_is_missing_as_well_as_what_is_there() {
        let r = repo_with(|st| {
            st.upstream = None;
            st.behind = 3;
        });
        assert_eq!(
            repo_facts(&r),
            sv(&["main", "0 changed files", "3 behind", "no upstream"])
        );
    }

    #[test]
    fn shows_the_command_the_file_or_the_tool() {
        assert_eq!(
            describe_tool("Bash", &obj(json!({"command": "git status"})), None),
            "git status"
        );
        assert_eq!(
            describe_tool("Edit", &obj(json!({"file_path": "src/a.ts"})), None),
            "edit src/a.ts"
        );
        assert_eq!(
            describe_tool("Read", &obj(json!({"file_path": "README.md"})), None),
            "read README.md"
        );
        assert_eq!(
            describe_tool("AskUserQuestion", &obj(json!({})), None),
            "ask you a question"
        );
        assert_eq!(
            describe_tool("WebFetch", &obj(json!({"url": "https://x"})), None),
            "WebFetch https://x"
        );
        assert_eq!(
            describe_tool("Mystery", &obj(json!({"n": 1})), None),
            "Mystery"
        );
    }

    #[test]
    fn paths_inside_the_repo_lose_the_repo_prefix() {
        assert_eq!(
            describe_tool("Read", &obj(json!({"file_path": "/r/a/b.ts"})), Some("/r")),
            "read a/b.ts"
        );
        assert_eq!(
            describe_tool(
                "Read",
                &obj(json!({"file_path": "/other/b.ts"})),
                Some("/r")
            ),
            "read /other/b.ts"
        );
        assert_eq!(
            tool_detail("Edit", &obj(json!({"file_path": "/r/a.ts"})), Some("/r")),
            "a.ts"
        );
    }

    #[test]
    fn an_edit_shows_what_changes() {
        let d = tool_detail(
            "Edit",
            &obj(json!({"file_path": "/r/a.ts", "old_string": "x = 1", "new_string": "x = 2"})),
            Some("/r"),
        );
        assert_eq!(d, "a.ts\n- x = 1\n+ x = 2");
        assert_eq!(
            tool_detail(
                "Write",
                &obj(json!({"file_path": "/r/n.txt", "content": "hi\nthere"})),
                Some("/r")
            ),
            "n.txt\nhi\nthere"
        );
    }

    #[test]
    fn codexs_vocabulary_searches_mcp_calls_the_plan_sub_agents_and_the_prompt_only_access_requests()
     {
        assert_eq!(
            describe_tool("WebSearch", &obj(json!({"query": "bun spawn"})), None),
            "web search bun spawn"
        );
        assert_eq!(
            describe_tool("WebSearch", &obj(json!({})), None),
            "web search"
        );
        assert_eq!(
            describe_tool(
                "mcp__gh__get_issue",
                &obj(json!({"repo": "o/r", "n": 3})),
                None
            ),
            "gh get_issue o/r"
        );
        assert_eq!(
            describe_tool("mcp__my_server__list", &obj(json!({})), None),
            "my_server list"
        );
        assert_eq!(
            describe_tool("Plan", &obj(json!({})), None),
            "update the plan"
        );
        assert_eq!(
            describe_tool("Agent", &obj(json!({"description": "look at tests"})), None),
            "agent: look at tests"
        );
        assert_eq!(
            describe_tool(
                "Network",
                &obj(json!({"host": "npmjs.org", "protocol": "https"})),
                None
            ),
            "network access to npmjs.org"
        );
        assert_eq!(
            tool_detail(
                "Network",
                &obj(json!({"host": "npmjs.org", "protocol": "https"})),
                None
            ),
            "https npmjs.org"
        );
        assert_eq!(
            describe_tool(
                "Permissions",
                &obj(
                    json!({"network": {"enabled": true}, "fileSystem": {"write": ["/r/out"], "read": ["/etc"]}})
                ),
                Some("/r")
            ),
            "more access: network, write out, read /etc"
        );
        assert_eq!(
            describe_tool("Permissions", &obj(json!({})), None),
            "more access: sandbox permissions"
        );
        assert!(
            tool_detail(
                "Permissions",
                &obj(json!({"network": {"enabled": true}})),
                None
            )
            .contains("\"enabled\": true")
        );
    }

    #[test]
    fn an_edit_whose_detail_is_a_unified_diff_one_file_or_several() {
        assert_eq!(
            tool_detail(
                "Edit",
                &obj(json!({"file_path": "/r/a.ts", "diff": "@@\n-a\n+b\n"})),
                Some("/r")
            ),
            "a.ts\n@@\n-a\n+b"
        );
        let changes = json!([
            {"path": "/r/a.ts", "kind": "update", "diff": "-a\n+b"},
            {"path": "/r/n.ts", "kind": "add", "diff": "+x"}
        ]);
        assert_eq!(
            describe_tool("Edit", &obj(json!({"changes": changes})), Some("/r")),
            "edit a.ts, n.ts"
        );
        assert_eq!(
            tool_detail("Edit", &obj(json!({"changes": changes})), Some("/r")),
            "a.ts\n-a\n+b\n\nn.ts\n+x"
        );
        assert_eq!(
            describe_tool("Edit", &obj(json!({"changes": [changes[1]]})), Some("/r")),
            "write n.ts"
        );
        assert_eq!(
            describe_tool(
                "Edit",
                &obj(json!({"changes": [{"path": "/r/a", "kind": "delete"}]})),
                Some("/r")
            ),
            "delete a"
        );
        assert_eq!(
            describe_tool(
                "Edit",
                &obj(json!({"changes": [{"path": "/r/a", "kind": "update", "movePath": "/r/b"}]})),
                Some("/r")
            ),
            "move a to b"
        );
        assert_eq!(
            describe_tool("Edit", &obj(json!({"changes": []})), None),
            "edit files"
        );
        assert_eq!(
            describe_tool("Edit", &obj(json!({"file_path": "/r/a.ts"})), Some("/r")),
            "edit a.ts"
        );
    }

    #[test]
    fn tool_detail_keeps_the_whole_command_and_falls_back_to_json() {
        assert_eq!(
            tool_detail("Bash", &obj(json!({"command": "a && b"})), None),
            "a && b"
        );
        assert!(
            tool_detail("Grep", &obj(json!({"pattern": "x"})), None).contains("\"pattern\": \"x\"")
        );
        // JavaScript's key order and whole numbers
        assert_eq!(
            tool_detail(
                "X",
                &obj(json!({"b": 1.0, "2": "two", "a": [1, 2.5]})),
                None
            ),
            "{\n  \"2\": \"two\",\n  \"b\": 1,\n  \"a\": [\n    1,\n    2.5\n  ]\n}"
        );
    }

    #[test]
    fn propose_starts_in_plan_mode_with_room_for_plan_and_build() {
        let p = spec("propose");
        assert_eq!(p.permission_mode.as_deref(), Some("plan"));
        assert_eq!(p.max_turns, 200);
        assert!(p.expects_change);
        assert!(p.task.contains("ExitPlanMode"));
        assert!(p.task.contains("subagents"));
        assert!(!p.allowed_tools.iter().any(|t| t.starts_with("Bash(bun")));
    }

    #[test]
    fn the_sharing_note_names_the_workflow_by_its_verb_and_the_other_runs_by_name() {
        assert_eq!(sharing_note(&[], &[], None), None);
        assert_eq!(
            sharing_note(&[], &sv(&["peer sync"]), None).unwrap(),
            "sharing the checkout with another run: peer sync"
        );
        assert_eq!(
            sharing_note(&[], &sv(&["peer sync", "chat"]), None).unwrap(),
            "sharing the checkout with 2 other runs: peer sync, chat"
        );
        assert_eq!(
            sharing_note(&sv(&["deploy"]), &[], None).unwrap(),
            "sharing the checkout with the deploy workflow"
        );
        assert_eq!(
            sharing_note(&sv(&["deploy"]), &sv(&["peer sync"]), None).unwrap(),
            "sharing the checkout with the deploy workflow and another run: peer sync"
        );
        assert_eq!(
            sharing_note(&sv(&["deploy"]), &sv(&["a", "b", "c"]), None).unwrap(),
            "sharing the checkout with the deploy workflow and 3 other runs: a, b, c"
        );
        assert_eq!(
            sharing_note(&sv(&["deploy", "tidy"]), &[], Some("its folders")).unwrap(),
            "sharing its folders with the deploy and tidy workflows"
        );
        assert_eq!(
            sharing_note(&sv(&["a", "b", "c"]), &sv(&["chat"]), Some("its folders")).unwrap(),
            "sharing its folders with the a, b and c workflows and another run: chat"
        );
    }

    /// Every case `scripts/gen-prompts.ts` wrote from the TypeScript: each
    /// action and a job, a repo with a status, without one and with no
    /// upstream, a note or none, shared or not, a workspace with folders and
    /// one without, a stage, a brief, and a branch with a work item and
    /// without one.
    #[test]
    fn every_prompt_is_the_typescripts_byte_for_byte() {
        let cases: Vec<Value> = serde_json::from_str(include_str!("actions/prompts.json")).unwrap();
        assert!(cases.len() > 100);
        for (i, c) in cases.iter().enumerate() {
            let action = c["action"].as_str().unwrap();
            let base = if action == "job" {
                job("Task: commit the current changes.")
            } else {
                spec(action)
            };
            let repo: Repo = serde_json::from_value(c["repo"].clone()).unwrap();
            let note = c["note"].as_str().unwrap();
            let got = if c["kind"] == "branch" {
                let b: RunBranch = serde_json::from_value(c["branch"].clone()).unwrap();
                branch_prompt(&repo, &base, note, &b)
            } else {
                let scope: Option<WorkspaceScope> =
                    serde_json::from_value(c["scope"].clone()).unwrap();
                let s = ActionSpec {
                    brief: c["brief"].as_str().map(String::from).or(base.brief.clone()),
                    ..base
                };
                build_prompt(
                    &repo,
                    &s,
                    note,
                    scope.as_ref(),
                    c["stage"] == true,
                    c["shared"] == true,
                )
            };
            assert_eq!(got, c["expected"].as_str().unwrap(), "case {i}: {c}");
        }
    }

    /// checkWhen: "dirty, unpushed, either, any"
    #[test]
    fn dirty_unpushed_either_any() {
        let shaped = |files: Vec<RepoFile>, ahead: i64, upstream: Option<&str>| {
            repo_with(|st| {
                st.files = files;
                st.ahead = ahead;
                st.upstream = upstream.map(String::from);
            })
        };
        let clean = || shaped(vec![], 0, Some("origin/main"));
        assert_eq!(
            check_when(&clean(), "dirty"),
            Err("nothing to commit".into())
        );
        assert_eq!(
            check_when(&shaped(vec![file()], 0, Some("origin/main")), "dirty"),
            Ok(())
        );
        assert_eq!(
            check_when(&clean(), "unpushed"),
            Err("nothing to push".into())
        );
        assert_eq!(
            check_when(&shaped(vec![], 2, Some("origin/main")), "unpushed"),
            Ok(())
        );
        assert_eq!(check_when(&shaped(vec![], 0, None), "unpushed"), Ok(()));
        assert!(check_when(&clean(), "dirty-or-unpushed").is_err());
        assert!(check_when(&shaped(vec![], 1, Some("origin/main")), "dirty-or-unpushed").is_ok());
        assert_eq!(check_when(&clean(), "any"), Ok(()));
        let broken = Repo {
            error: Some("nope".into()),
            ..clean()
        };
        assert!(check_when(&broken, "any").is_err());
    }

    #[test]
    fn the_busy_message_names_the_runs_kind_without_an_article_that_depends_on_it() {
        assert_eq!(
            busy_with("beta", "ask"),
            "beta already has a run going (ask)"
        );
        assert_eq!(
            busy_with("beta", "plan"),
            "beta already has a run going (plan)"
        );
        assert_eq!(
            busy_with("beta", "update · gate"),
            "beta already has a run going (update · gate)"
        );
    }
}
