//! The words and names of `src/core/archify.ts` (FR-071), as `canopy
//! archify` reads and prints them: the diagram types and a start's pick,
//! what a plain folder name is, `archifyLine`, `checksWord` and `typeWord`,
//! and the receipt/page facts the server reads from a checkout.

use crate::actions::{ActionMode, ActionSpec, tool_set};
use crate::js::template;
use crate::pathx::{js_squash_ws, js_trim};
use icu_normalizer::DecomposingNormalizerBorrowed;
use jiff::{Timestamp, tz::TimeZone};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::LazyLock;

/// The vendored Archify release canopy loads for a diagram run.
pub const ARCHIFY_VERSION: &str = "3.3.5";

/// The action name used by the run card and active-run lookup.
pub const ARCHIFY_ACTION: &str = "archify";

/// Commands the run may invoke without asking for another permission.
pub const ARCHIFY_COMMANDS: [&str; 17] = [
    "finalize",
    "validate",
    "deliver",
    "check",
    "browser-check",
    "visual-check",
    "render",
    "inspect",
    "patch",
    "compare",
    "migrate",
    "export-svg",
    "story",
    "guide",
    "brands",
    "examples",
    "doctor",
];

/// `ARCHIFY_FOLDER`: the diagrams' folder at the checkout's root.
pub const ARCHIFY_FOLDER: &str = ".archify";

/// `ARCHIFY_TYPES`: Archify's ten native diagrams and the one-page
/// explainer.
pub const ARCHIFY_TYPES: [&str; 11] = [
    "architecture",
    "workflow",
    "sequence",
    "dataflow",
    "lifecycle",
    "erd",
    "class",
    "tree",
    "timeline",
    "waterfall",
    "explainer",
];

/// The largest page the server will send as a framed diagram.
pub const ARCHIFY_HTML_MAX: u64 = 32 * 1024 * 1024;

/// One page-backed diagram in `.archify/`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchifyDiagram {
    pub id: String,
    pub file: String,
    pub title: Option<String>,
    #[serde(rename = "type")]
    pub type_name: Option<String>,
    pub bytes: u64,
    pub built_at: i64,
    pub checks: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracked: Option<bool>,
}

/// The part of a finalize receipt used by the diagram list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinalizeSummary {
    pub type_name: Option<String>,
    pub checks: String,
    pub file: Option<String>,
}

/// The location and source policy a diagram run's prompt carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchifyWhere {
    pub skill_dir: String,
    pub root: String,
    pub folder: String,
    pub origin: bool,
}

/// A new or revising diagram run.  `type_name` is set for a new diagram;
/// `revise` is set for a revision and names the selected page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchifyStart {
    pub where_: ArchifyWhere,
    pub type_name: Option<String>,
    pub revise: Option<String>,
}

impl ArchifyStart {
    pub fn new(where_: ArchifyWhere, type_name: impl Into<String>) -> Self {
        Self {
            where_,
            type_name: Some(type_name.into()),
            revise: None,
        }
    }

    pub fn revision(where_: ArchifyWhere, page: impl Into<String>) -> Self {
        Self {
            where_,
            type_name: None,
            revise: Some(page.into()),
        }
    }
}

/// `isArchifyType()`.
pub fn is_archify_type(v: &str) -> bool {
    ARCHIFY_TYPES.contains(&v)
}

/// `isArchifyPick()`: a start's type, one of the types or `auto`.
pub fn is_archify_pick(v: &str) -> bool {
    v == "auto" || is_archify_type(v)
}

/// `slugOf()`: a short lowercase folder slug cut at a dash where possible.
pub fn slug_of(words: &str) -> String {
    let lower = words.to_lowercase();
    let folded: String = DecomposingNormalizerBorrowed::new_nfkd()
        .normalize_iter(lower.chars())
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect();
    let mut flat = String::new();
    let mut pending_dash = false;
    for c in folded.chars() {
        if c.is_ascii_alphanumeric() {
            if pending_dash && !flat.is_empty() {
                flat.push('-');
            }
            flat.push(c.to_ascii_lowercase());
            pending_dash = false;
        } else if !flat.is_empty() {
            pending_dash = true;
        }
    }
    if flat.len() <= 32 {
        return flat;
    }
    let cut = &flat[..33];
    let dash = cut.rfind('-');
    let clipped = if dash.is_some_and(|at| at >= 12) {
        &cut[..dash.unwrap()]
    } else {
        &flat[..32]
    };
    clipped.trim_end_matches('-').to_string()
}

/// `archifyFolder()`: `<type>-<slug>-<YYYYMMDD-HHMMSS>` in local time.
/// `at_ms` is the JavaScript `Date.getTime()` equivalent.
pub fn archify_folder(type_name: &str, note: &str, repo_name: &str, at_ms: f64) -> String {
    let slug = {
        let note_slug = slug_of(note);
        if note_slug.is_empty() {
            let repo_slug = slug_of(repo_name);
            if repo_slug.is_empty() {
                "repo".to_string()
            } else {
                repo_slug
            }
        } else {
            note_slug
        }
    };
    let stamp = Timestamp::from_millisecond(at_ms.trunc() as i64)
        .ok()
        .map(|at| at.to_zoned_datetime(TimeZone::system()))
        .map(|at| {
            format!(
                "{:04}{:02}{:02}-{:02}{:02}{:02}",
                at.year(),
                at.month(),
                at.day(),
                at.hour(),
                at.minute(),
                at.second()
            )
        })
        .unwrap_or_else(|| "NaNNaNNaN-NaNNaNNaN".into());
    format!(
        "{}-{slug}-{stamp}",
        if type_name == "auto" {
            "diagram"
        } else {
            type_name
        }
    )
}

/// `archifyTools()`: read/git-read plus an absolute Edit rule and the
/// explicitly permitted Archify commands.
pub fn archify_tools(skill_dir: &str, root: &str, folder: &str) -> Vec<String> {
    let mut tools = Vec::new();
    if let Some(read) = tool_set("read") {
        tools.extend(read.iter().map(|tool| (*tool).to_string()));
    }
    if let Some(git_read) = tool_set("git-read") {
        tools.extend(git_read.iter().map(|tool| (*tool).to_string()));
    }
    tools.push(format!("Edit(/{root}/{ARCHIFY_FOLDER}/{folder}/**)"));
    let cli = format!("node {skill_dir}/bin/archify.mjs");
    tools.extend(
        ARCHIFY_COMMANDS
            .iter()
            .map(|command| format!("Bash({cli} {command}:*)")),
    );
    tools
}

fn archify_differences(s: &ArchifyStart) -> Vec<String> {
    let cli = format!("{}/bin/archify.mjs", s.where_.skill_dir);
    let folder = format!("{ARCHIFY_FOLDER}/{}/", s.where_.folder);
    let mut lines = vec![
        "Where canopy differs from the skill's own steps:".into(),
        format!("- The skill's bin/archify.mjs is {cli}. Call it as `node {cli} …` with that absolute path every time: canopy's permission rules let exactly that run without asking, for the commands that draw, check and repair a page."),
        "- Run each archify.mjs call as one plain command with literal paths, relative to the codebase root: no cd, no shell variables, no &&, ; or pipes. Anything else stops to ask the user.".into(),
        "- Read the skill's references and the code with the Read, Grep and Glob tools, not cat, sed or other shell commands, and write or change the candidate with the Write and Edit tools, never sed, python or a shell redirect. Those are what canopy allows without asking.".into(),
    ];
    if s.revise.is_some() {
        lines.push(format!(
            "- This request's folder is {folder}, which canopy chose: keep the candidate and the HTML there."
        ));
    } else {
        lines.push(format!(
            "- This request's folder is {folder}, which canopy chose: keep the candidate and the HTML there (for a native diagram, meta.output is {folder}<slug>.html)."
        ));
    }
    lines.push(if s.where_.origin {
        format!("- Pass --repo-root {} to finalize for a diagram backed by this code.", s.where_.root)
    } else {
        "- This repository has no origin remote, and Archify's source evidence needs one: leave meta.repository and every sources entry out, name files and lines in the text only, and finalize without --repo-root. Do not add a remote, and do not ask about it.".into()
    });
    lines.extend([
        "- A finalize that exits 2 with validate, deliver and check passed and browser-check skipped (viewer/chrome-unavailable) found no Chrome on this machine. The diagram is delivered and checked: say the browser check was skipped and stop, without repairing or retrying for it.".into(),
        "- Do not open, preview or serve the HTML, and give no file link: canopy shows the diagram in this repository's map section.".into(),
        "- Skip the update notice: canopy turns the skill's update check off and updates its own copy.".into(),
        "- Make only the page this task asks for: no explainer page beside it, which the skill would otherwise add unasked, and never write an [archify explainer: …] line into any rules file.".into(),
        "- Leave the Architecture Diagnosis section out of the summary, and do not run the CLI's start, code-analysis or pr commands unless the user's note asks for one: they serve a local page, run other toolchains or post to a pull request, and each stops to ask the user.".into(),
        format!("- Write only inside {folder}, and commit nothing: {ARCHIFY_FOLDER}/ keeps itself out of git."),
    ]);
    lines
}

fn type_word_for_prompt(kind: &str) -> &'static str {
    match kind {
        "architecture" => "an architecture diagram",
        "workflow" => "a workflow diagram",
        "sequence" => "a sequence diagram",
        "dataflow" => "a data-flow diagram",
        "lifecycle" => "a lifecycle (state) diagram",
        "erd" => "an ERD",
        "class" => "a class diagram",
        "tree" => "a tree diagram",
        "timeline" => "a timeline",
        "waterfall" => "a waterfall",
        "explainer" => "a one-page explainer",
        _ => "a diagram",
    }
}

/// `archifyTask()`: the task paragraph passed to the run's agent.
pub fn archify_task(s: &ArchifyStart) -> String {
    let loaded = format!(
        "with the archify:archify skill, which canopy loaded for this run (Archify {ARCHIFY_VERSION}, from {}). Invoke the skill first and follow it.",
        s.where_.skill_dir
    );
    let mut lines = Vec::new();
    if let Some(page) = &s.revise {
        let folder = format!("{ARCHIFY_FOLDER}/{}/", s.where_.folder);
        lines.push(format!(
            "Task: revise the Archify diagram in {folder} (its page is {page}) {loaded}"
        ));
        lines.push(format!(
            "The change to make is the note from the user below. Edit the candidate in that folder (candidate.json, or an explainer's candidate.archify.md), keep the same output path, and rerun the complete finalize command; once a run there has reached browser-check, give each later run its own --out-dir {folder}review-<n>, as the skill says."
        ));
    } else {
        let kind = s.type_name.as_deref().unwrap_or("auto");
        let what = if kind == "explainer" {
            "Answer as one page, by the skill's explainer path: the question is the note from the user below, or with no note, how this repository works, its main parts and how they fit.".into()
        } else {
            let first = if kind == "auto" {
                "Choose the diagram type with the skill's Type router.".to_string()
            } else {
                format!("Make it {}.", type_word_for_prompt(kind))
            };
            format!(
                "{first} What to draw is the note from the user below. With no note, draw the repository's architecture: its main parts, what they call, and how a request or a job moves through them. Back it with the source, as the skill's repository authoring reference says."
            )
        };
        lines.push(format!(
            "Task: draw an Archify diagram of this repository {loaded}"
        ));
        lines.push(what);
    }
    lines.push(format!(
        "The codebase root is {}, and the commands run from there.",
        s.where_.root
    ));
    lines.extend(archify_differences(s));
    lines.join("\n")
}

/// `archifySpec()`: a read-mostly ask with a long enough turn cap for
/// finalize and repair rounds.
pub fn archify_spec(s: &ArchifyStart) -> ActionSpec {
    let revising = s.revise.is_some();
    ActionSpec {
        label: if revising {
            "revise the diagram".into()
        } else {
            "draw a diagram".into()
        },
        verb: if revising { "revise" } else { "diagram" }.into(),
        blurb: if revising {
            "Claude edits the diagram's JSON as your note asks and runs Archify's finalize again, which renders and checks it. It asks before running anything beyond reading, git's reads and Archify's drawing and checking commands.".into()
        } else {
            "Claude reads the code and draws a checked, interactive diagram with Archify into .archify/ (kept out of git). It asks before running anything beyond reading, git's reads and Archify's drawing and checking commands.".into()
        },
        note_placeholder: if revising {
            "what to change".into()
        } else {
            "what to draw (optional: the repo's architecture)".into()
        },
        note_required: revising,
        allowed_tools: archify_tools(&s.where_.skill_dir, &s.where_.root, &s.where_.folder),
        max_turns: 200,
        progress: "drawing".into(),
        expects_change: false,
        task: archify_task(s),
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

/// `isPageName()`: a page is one plain, bounded `.html` file name.
pub fn is_page_name(name: &str) -> bool {
    is_plain_name(name) && name.ends_with(".html")
}

/// The type named by a diagram folder, or none for an `auto` folder or an
/// unrecognised name.
pub fn type_of_folder(id: &str) -> Option<&'static str> {
    ARCHIFY_TYPES
        .iter()
        .copied()
        .find(|kind| id.starts_with(&format!("{kind}-")))
}

/// Parse the finalize receipt's verdict, type and artifact page name.
pub fn parse_finalize_summary(raw: &Value) -> Option<FinalizeSummary> {
    let object = raw.as_object()?;
    if object.get("command").and_then(Value::as_str) != Some("finalize") {
        return None;
    }
    let gates = object.get("gates").and_then(Value::as_object);
    let passed =
        |gate: &str| gates.and_then(|g| g.get(gate)).and_then(Value::as_str) == Some("pass");
    let checks = match object.get("status").and_then(Value::as_str) {
        Some("pass") => "pass",
        Some("skipped")
            if passed("deliver")
                && passed("check")
                && gates
                    .and_then(|g| g.get("browser-check"))
                    .and_then(Value::as_str)
                    == Some("skipped") =>
        {
            "browser-skipped"
        }
        _ => "fail",
    };
    let type_name = object
        .get("type")
        .and_then(Value::as_str)
        .filter(|s| is_archify_type(s))
        .map(str::to_string);
    let file = object
        .get("artifact")
        .and_then(Value::as_object)
        .and_then(|a| a.get("path"))
        .and_then(Value::as_str)
        .and_then(|path| path.rsplit(['/', '\\']).next())
        .filter(|name| is_page_name(name))
        .map(str::to_string);
    Some(FinalizeSummary {
        type_name,
        checks: checks.into(),
        file,
    })
}

static TITLE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<title>([^<]{1,400})</title>").expect("valid title pattern"));
static ENTITY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)&(#\d+|#x[0-9a-f]+|[a-z]+);").expect("valid entity pattern"));

fn decode_entity(entity: &str) -> String {
    let name = &entity[1..entity.len() - 1];
    let known = match name.to_ascii_lowercase().as_str() {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" | "#39" => Some('\''),
        "nbsp" => Some(' '),
        _ => None,
    };
    if let Some(c) = known {
        return c.to_string();
    }
    let code = if let Some(hex) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        name.strip_prefix('#').and_then(|n| n.parse::<u32>().ok())
    };
    code.filter(|n| *n > 0 && *n < 0x11_0000)
        .and_then(char::from_u32)
        .map_or_else(|| entity.to_string(), |c| c.to_string())
}

/// The page's first title, with the entities and whitespace normalized as
/// the browser-facing TypeScript reader does.
pub fn title_of_page(head: &str) -> Option<String> {
    let captures = TITLE_RE.captures(head)?;
    let decoded = ENTITY_RE.replace_all(&captures[1], |m: &regex::Captures<'_>| {
        decode_entity(m.get(0).map_or("", |v| v.as_str()))
    });
    let squashed = js_squash_ws(&decoded);
    let title = js_trim(&squashed);
    (!title.is_empty()).then(|| title.to_string())
}

/// `isPlainName()`: one plain part, `/^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/`
/// with no `..`, so no slash, backslash or NUL ever reaches a path join.
pub fn is_plain_name(name: &str) -> bool {
    let b = name.as_bytes();
    let Some((first, rest)) = b.split_first() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && rest.len() <= 127
        && rest
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
        && !name.contains("..")
}

/// `plural(n, one)`.
fn plural(n: usize, one: &str) -> String {
    if n == 1 {
        format!("{n} {one}")
    } else {
        format!("{n} {one}s")
    }
}

/// `archifyLine(info, ago)`: one line for a checkout's diagrams. `ago`
/// words a unix-ms time; a missing one is NaN, as `now - undefined` is.
pub fn archify_line(info: &Value, ago: impl Fn(f64) -> String) -> String {
    let diagrams = crate::js::list_at(info, "diagrams");
    let newest = match diagrams.first() {
        None | Some(Value::Null) => return "no diagrams yet".into(),
        Some(d) => d,
    };
    let at = ago(built_at(newest));
    match diagrams.len() {
        1 => format!("1 diagram, built {at}"),
        n => format!("{}; the newest built {at}", plural(n, "diagram")),
    }
}

/// `archifyHead()`: the section's short status word.
pub fn archify_head(info: Option<&Value>) -> String {
    let Some(info) = info else {
        return String::new();
    };
    if crate::js::truthy(info.get("run")) {
        return "drawing".into();
    }
    let diagrams = crate::js::list_at(info, "diagrams");
    if diagrams.is_empty() {
        String::new()
    } else {
        plural(diagrams.len(), "diagram")
    }
}

/// A diagram's `builtAt`, NaN when it has none.
pub fn built_at(d: &Value) -> f64 {
    crate::js::num_at(d, "builtAt").unwrap_or(f64::NAN)
}

/// `checksWord()`: finalize's verdict in a few words. A value the switch
/// does not name returns undefined, which prints.
pub fn checks_word(checks: Option<&Value>) -> String {
    match checks {
        Some(Value::String(s)) if s == "pass" => "checked".into(),
        Some(Value::String(s)) if s == "browser-skipped" => "checked, no browser check".into(),
        Some(Value::String(s)) if s == "fail" => "a check failed".into(),
        Some(Value::Null) => "not checked".into(),
        _ => "undefined".into(),
    }
}

/// `typeWord()`: a type as the list says it.
pub fn type_word(t: Option<&Value>) -> String {
    match t {
        Some(Value::Null) => "diagram".into(),
        Some(Value::String(s)) if s == "dataflow" => "data flow".into(),
        Some(Value::String(s)) if s == "erd" => "ERD".into(),
        other => template(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const FOLDER: &str = "architecture-shop-20261121-101500";

    #[test]
    fn a_plain_name_is_one_safe_part_never_a_way_out() {
        assert!(is_plain_name(FOLDER));
        assert!(is_plain_name("review-2"));
        let long = "x".repeat(129);
        for bad in [
            "", ".", "..", "../x", "a/b", "a\\b", ".hidden", "a..b", "x\0y", "a b", &long,
        ] {
            assert!(!is_plain_name(bad), "{bad:?}");
        }
        assert!(is_plain_name(&"x".repeat(128)));
        assert!(!is_plain_name("é"));
        assert!(
            !is_plain_name("a\n"),
            "$ is the end of the string, not a line"
        );
    }

    #[test]
    fn a_pick_is_auto_or_one_of_the_eleven_types() {
        assert_eq!(ARCHIFY_TYPES.len(), 11);
        assert!(is_archify_pick("auto"));
        assert!(is_archify_pick("waterfall"));
        assert!(!is_archify_pick("mindmap"));
        // isArchifyPick(3): a number is not a &str, so the type refuses it
        assert!(!is_archify_type("auto"));
    }

    fn where_() -> ArchifyWhere {
        ArchifyWhere {
            skill_dir: "/app/lib/archify/skills/archify".into(),
            root: "/home/eric/dev/shop".into(),
            folder: FOLDER.into(),
            origin: true,
        }
    }

    fn wall_clock() -> f64 {
        jiff::civil::date(2026, 11, 21)
            .at(9, 5, 7, 0)
            .to_zoned_datetime(TimeZone::system())
            .unwrap()
            .timestamp()
            .as_millisecond() as f64
    }

    #[test]
    fn slugs_and_new_folders_match_the_bun_names() {
        assert_eq!(
            slug_of("The checkout's request path!"),
            "the-checkout-s-request-path"
        );
        assert_eq!(slug_of("Ünïcode  café"), "unicode-cafe");
        assert_eq!(
            slug_of("how the landing queue rebases a branch and runs the gates"),
            "how-the-landing-queue-rebases-a"
        );
        assert_eq!(slug_of(&"x".repeat(40)), "x".repeat(32));
        assert_eq!(slug_of("!!!"), "");

        assert_eq!(
            archify_folder("sequence", "login request", "shop", wall_clock()),
            "sequence-login-request-20261121-090507"
        );
        assert_eq!(
            archify_folder("auto", "", "Shop App", wall_clock()),
            "diagram-shop-app-20261121-090507"
        );
        assert_eq!(
            archify_folder("architecture", "  ", "###", wall_clock()),
            "architecture-repo-20261121-090507"
        );
    }

    #[test]
    fn a_diagram_prompt_and_spec_keep_the_skill_rules() {
        let start = ArchifyStart::new(where_(), "sequence");
        let tools = archify_tools(
            &start.where_.skill_dir,
            &start.where_.root,
            &start.where_.folder,
        );
        let edit = format!("Edit(//home/eric/dev/shop/.archify/{FOLDER}/**)");
        assert!(tools.contains(&edit));
        assert!(
            tools.contains(
                &"Bash(node /app/lib/archify/skills/archify/bin/archify.mjs browser-check:*)"
                    .to_string()
            )
        );
        assert!(tools.contains(&"Read".to_string()));
        assert!(tools.contains(&"Bash(git rev-parse:*)".to_string()));
        assert!(!tools.iter().any(|tool| tool.starts_with("Write(")));

        let task = archify_task(&start);
        assert!(
            task.contains(
                "draw an Archify diagram of this repository with the archify:archify skill"
            )
        );
        assert!(task.contains("Make it a sequence diagram."));
        assert!(
            task.contains("meta.output is .archify/architecture-shop-20261121-101500/<slug>.html")
        );
        assert!(task.contains("--repo-root /home/eric/dev/shop"));
        assert!(task.contains("no cd, no shell variables, no &&, ; or pipes"));
        assert!(
            task.contains("with the Write and Edit tools, never sed, python or a shell redirect")
        );
        assert!(task.contains("browser-check skipped (viewer/chrome-unavailable)"));
        assert!(task.contains("Do not open, preview or serve the HTML"));
        assert!(task.contains("Skip the update notice"));
        assert!(task.contains("no explainer page beside it"));
        assert!(task.contains("Leave the Architecture Diagnosis section out"));
        assert!(task.contains("Write only inside .archify/architecture-shop-20261121-101500/"));

        let spec = archify_spec(&start);
        assert_eq!(spec.mode, ActionMode::Ask);
        assert_eq!(spec.verb, "diagram");
        assert!(!spec.note_required);
        assert!(!spec.expects_change);
        assert_eq!(spec.progress, "drawing");
        assert_eq!(spec.max_turns, 200);
        assert_eq!(spec.task, task);

        let no_origin = ArchifyStart {
            where_: ArchifyWhere {
                origin: false,
                ..where_()
            },
            ..start.clone()
        };
        let no_origin_task = archify_task(&no_origin);
        assert!(!no_origin_task.contains("--repo-root /home/eric/dev/shop"));
        assert!(no_origin_task.contains("has no origin remote"));
        assert!(no_origin_task.contains("Do not add a remote, and do not ask about it."));

        let auto = ArchifyStart::new(where_(), "auto");
        assert!(
            archify_task(&auto).contains("Choose the diagram type with the skill's Type router.")
        );
        let explainer = ArchifyStart::new(where_(), "explainer");
        assert!(archify_task(&explainer).contains("Answer as one page"));
        assert!(!archify_task(&explainer).contains("Type router"));

        let revise = ArchifyStart::revision(where_(), "shop.html");
        let revise_task = archify_task(&revise);
        assert!(revise_task.contains("revise the Archify diagram in .archify/architecture-shop-20261121-101500/ (its page is shop.html)"));
        assert!(
            revise_task.contains("--out-dir .archify/architecture-shop-20261121-101500/review-<n>")
        );
        assert!(!revise_task.contains("meta.output is"));
        assert_eq!(archify_spec(&revise).label, "revise the diagram");
        assert!(archify_spec(&revise).note_required);
    }

    fn diagram(built_at: i64) -> Value {
        json!({"id": FOLDER, "file": "shop.html", "title": "Shop", "type": "architecture", "bytes": 1, "builtAt": built_at, "checks": "pass"})
    }

    #[test]
    fn the_line_counts_the_diagrams_and_dates_the_newest() {
        let ago = |ms: f64| format!("{ms}ms ago");
        assert_eq!(
            archify_line(&json!({"diagrams": []}), ago),
            "no diagrams yet"
        );
        assert_eq!(
            archify_line(&json!({"diagrams": [diagram(5)]}), ago),
            "1 diagram, built 5ms ago"
        );
        assert_eq!(
            archify_line(&json!({"diagrams": [diagram(9), diagram(5)]}), ago),
            "2 diagrams; the newest built 9ms ago"
        );
    }

    #[test]
    fn the_head_says_drawing_while_a_run_goes_else_the_count() {
        assert_eq!(archify_head(None), "");
        assert_eq!(
            archify_head(Some(&json!({"diagrams": [], "run": null}))),
            ""
        );
        assert_eq!(
            archify_head(Some(&json!({"diagrams": [diagram(1)], "run": "r1"}))),
            "drawing"
        );
        assert_eq!(
            archify_head(Some(&json!({
                "diagrams": [diagram(1), diagram(2)],
                "run": null
            }))),
            "2 diagrams"
        );
    }

    #[test]
    fn a_verdict_in_a_few_words() {
        assert_eq!(checks_word(Some(&json!("pass"))), "checked");
        assert_eq!(
            checks_word(Some(&json!("browser-skipped"))),
            "checked, no browser check"
        );
        assert_eq!(checks_word(Some(&json!("fail"))), "a check failed");
        assert_eq!(checks_word(Some(&Value::Null)), "not checked");
        assert_eq!(checks_word(None), "undefined");
    }

    #[test]
    fn a_type_as_the_list_says_it() {
        assert_eq!(type_word(Some(&Value::Null)), "diagram");
        assert_eq!(type_word(Some(&json!("dataflow"))), "data flow");
        assert_eq!(type_word(Some(&json!("erd"))), "ERD");
        assert_eq!(type_word(Some(&json!("sequence"))), "sequence");
        assert_eq!(type_word(None), "undefined");
    }

    #[test]
    fn page_names_receipts_and_titles_match_the_bun_readers() {
        assert!(is_page_name("app.html"));
        assert!(!is_page_name(".html"));
        assert!(!is_page_name("app.htm"));
        assert_eq!(type_of_folder(FOLDER), Some("architecture"));
        assert_eq!(type_of_folder("diagram-shop-20261121-101500"), None);
        assert_eq!(type_of_folder("erd-shop-20261121-101500"), Some("erd"));

        let summary = parse_finalize_summary(&json!({
            "command": "finalize",
            "status": "skipped",
            "type": "architecture",
            "gates": {"deliver": "pass", "check": "pass", "browser-check": "skipped"},
            "artifact": {"path": ".archify/shop/app.html"}
        }))
        .unwrap();
        assert_eq!(summary.type_name.as_deref(), Some("architecture"));
        assert_eq!(summary.checks, "browser-skipped");
        assert_eq!(summary.file.as_deref(), Some("app.html"));
        assert_eq!(parse_finalize_summary(&json!({"command": "other"})), None);

        assert_eq!(
            title_of_page("<!doctype html><title> Shop &amp; API &#x1F4C8; </title>"),
            Some("Shop & API 📈".into())
        );
        assert_eq!(title_of_page("<title>\n\t</title>"), None);
        assert_eq!(
            title_of_page("<TITLE>one &unknown; two</TITLE>"),
            Some("one &unknown; two".into())
        );
    }
}
