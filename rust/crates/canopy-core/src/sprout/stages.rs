//! The parts of `src/core/sprout.ts` the incubator's keeper reads: intake's
//! slug, titles and input names, the summaries clarify writes back into the
//! inputs index, the answers as text and as canopy's own record, the notes a
//! stage starts with, which sprouts hold a running slot, the status a
//! workflow's step shows, and the tools a stage's workflow is given.
//! A sprout, a pick, a question, an answer record and a workflow are the
//! JSON the TypeScript holds, read as it reads them.

use super::records;
use super::{ANSWERS_FILE, FIREBASE_ENV, GithubRepo, HAND_OFF, SHIP, github_repo, one_line};
use crate::clips::js_slice;
use crate::js::{
    field, list_at, num as js_num, num_at, number_of, slice_units, str_at, template, truthy,
    truthy_at,
};
use crate::jsjson;
use crate::pathx::{JS_DOT, js_len, js_squash_ws, js_trim, js_trim_end, js_trim_start, js_ws};
use crate::verdict::EvidenceFile;
use icu_normalizer::DecomposingNormalizerBorrowed;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

/// how many sprouts run a stage at once; the rest wait their turn
pub const SPROUT_CONCURRENCY: usize = 2;
/// one upload, and everything one sprout was given
pub const INPUT_FILE_MAX: usize = 25 * 1024 * 1024;
pub const INPUT_TOTAL_MAX: usize = 100 * 1024 * 1024;

/// under a seed's run button: what it starts, and as whom
pub const SEED_RUN_NOTE: &str = "this runs code the incubator's agents wrote, with your tokens";

pub const SEED_AGENT_REFUSAL: &str =
    "a seed's agents run through the incubator; open a plain shell to work in it yourself";

const STOP_WORDS: &[&str] = &[
    "a", "an", "the", "to", "for", "of", "and", "or", "with", "my", "i", "we", "that", "this", "it",
];
const SLUG_WORDS: usize = 6;
const SLUG_MAX: usize = 40;

/// `text.normalize("NFKD").replace(/[̀-ͯ]/g, "")`: the
/// compatibility decomposition, with the combining marks U+0300 to U+036F
/// taken out. A Vietnamese `ệ` reads as "e", a full-width `ａ` as "a" and a
/// circled `①` as "1"; a mark already apart from its letter goes too.
fn without_accents(text: &str) -> String {
    DecomposingNormalizerBorrowed::new_nfkd()
        .normalize_iter(text.chars())
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect()
}

/// `sproutSlug()`: a folder name from the first words of the idea;
/// `idea-<id>` when there are none (a voice memo alone), then `-2`, `-3`
/// while the name is taken. Fixed at intake: flows and the scan know the
/// seed by it.
pub fn sprout_slug(text: &str, id: &str, taken: &dyn Fn(&str) -> bool) -> String {
    // lower case first, then the decomposition, as the TypeScript does: a
    // capital letter the decomposition leaves (the "TEL" of `℡`) splits a word
    let plain = without_accents(&text.to_lowercase());
    let words: Vec<&str> = plain
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|w| !w.is_empty() && !STOP_WORDS.contains(w))
        .take(SLUG_WORDS)
        .collect();
    // ASCII by now, so a byte is a UTF-16 unit
    let joined = words.join("-");
    let cut = &joined[..joined.len().min(SLUG_MAX)];
    let base = match cut.trim_end_matches('-') {
        "" => format!("idea-{}", slice_units(id, 3, Some(9))),
        some => some.to_string(),
    };
    let mut slug = base.clone();
    let mut i = 2u64;
    while taken(&slug) {
        slug = format!("{base}-{i}");
        i += 1;
    }
    slug
}

/// `clip(t, max)`: `t` when it fits in `max` UTF-16 units, else its first
/// `max - 1` cut back to the end of a word, with an ellipsis.
fn clip(t: &str, max: usize) -> String {
    let len = js_len(t);
    if len <= max {
        return t.to_string();
    }
    // slice(0, max - 1); at a max of 0 that is slice(0, -1), all but the last unit
    let head = js_slice(t, if max == 0 { len - 1 } else { max - 1 });
    // .replace(/\s+\S*$/, ""): the last run of whitespace and what follows it
    let kept: &str = match head.rfind(js_ws) {
        Some(i) => js_trim_end(&head[..i]),
        None => &head,
    };
    format!("{kept}…")
}

/// `sproutTitle()`: the first non-empty line, heading marks dropped, up to
/// 80 characters.
pub fn sprout_title(text: &str, fallback: &str) -> String {
    let line = text
        .split('\n')
        .map(|l| js_trim(l.trim_start_matches('#')))
        .find(|l| !l.is_empty());
    let fallback = js_trim(fallback);
    let title = match line {
        Some(line) => line,
        None if !fallback.is_empty() => fallback,
        None => "a new project",
    };
    clip(title, 80)
}

/// `briefTitle()`: the brief's `# ` heading, which clarify writes as the
/// project's name.
pub fn brief_title(md: &str) -> Option<String> {
    // /^#\s+\S/: one `#`, whitespace, then something
    let heading = md.split('\n').find_map(|l| {
        let after = l.strip_prefix('#')?;
        let rest = js_trim_start(after);
        (rest.len() < after.len() && !rest.is_empty()).then_some(rest)
    })?;
    Some(clip(&one_line(heading, 200), 80))
}

/// `firstLine(text, max)`: the first line with something on it, as one
/// line, clipped. The TypeScript's default `max` is 120.
pub fn first_line(text: &str, max: usize) -> String {
    let line = text
        .split('\n')
        .find(|l| !js_trim(l).is_empty())
        .unwrap_or("");
    clip(&one_line(line, 1000), max)
}

/// `inputKindOf()`: what an upload of this type is kept as.
pub fn input_kind_of(media_type: &str) -> &'static str {
    if media_type.starts_with("audio/") {
        "audio"
    } else if media_type.starts_with("image/") {
        "image"
    } else {
        "file"
    }
}

/// `safeInputName()`: `003-voice.webm`, the order, then the name with
/// anything but letters, digits, dot, dash and underscore made a dash;
/// never a path.
pub fn safe_input_name(n: u64, label: &str) -> String {
    let base = label.rsplit(['/', '\\']).next().unwrap_or("");
    let mut clean = String::with_capacity(base.len());
    let mut in_run = false;
    for c in base.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            clean.push(c);
            in_run = false;
        } else if !in_run {
            clean.push('-');
            in_run = true;
        }
    }
    // ASCII by now, so a byte is a UTF-16 unit
    let clean = clean.trim_start_matches(['.', '-']);
    let clean = &clean[..clean.len().min(80)];
    format!("{n:03}-{}", if clean.is_empty() { "input" } else { clean })
}

/// 400 Gregorian years in milliseconds, after which the calendar repeats
const CALENDAR_CYCLE_MS: f64 = 146_097.0 * 86_400_000.0;

/// `localStamp()`: `2026-10-01 14:03`, the backend's local wall clock.
///
/// jiff holds the years -9999 to 9999 and a JavaScript Date about 27 times
/// as many. A time jiff cannot hold is read whole 400-year cycles nearer,
/// where the calendar and the zone's standing rule give the same month, day
/// and clock, and the years taken off are put back.
pub fn local_stamp(at: f64) -> String {
    if let Ok(stamp) = records::local_stamp(at) {
        return stamp;
    }
    let (step, years) = if at > 0.0 {
        (-CALENDAR_CYCLE_MS, 400)
    } else {
        (CALENDAR_CYCLE_MS, -400)
    };
    let mut near = at.trunc();
    // a Date's last year, 275760, is 665 cycles past the last jiff holds
    for cycle in 1..=700i64 {
        near += step;
        if let Ok(stamp) = records::local_stamp(near) {
            // the year ends at the first `-` past its own sign
            let cut = stamp[1..].find('-').map_or(stamp.len(), |i| i + 1);
            let year: i64 = stamp[..cut].parse().unwrap_or(0);
            return format!("{}{}", year + years * cycle, &stamp[cut..]);
        }
    }
    "NaN-NaN-NaN NaN:NaN".into()
}

/// `/^- \[(\d+)\] [a-z]+ [^:\n]*: (.+)$/`, with JavaScript's `\d` and `.`
static SUMMARY_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"^- \[([0-9]+)\] [a-z]+ [^:\n]*: ({JS_DOT}+)$")).unwrap()
});

/// `parseSummaries()`: the summaries clarify wrote into the index, by input
/// number, in the order met. The TypeScript keeps a Map, so where a number
/// comes twice the later pair is the one that counts.
pub fn parse_summaries(md: &str) -> Vec<(f64, String)> {
    let mut out = Vec::new();
    for line in md.split('\n') {
        let Some(m) = SUMMARY_LINE.captures(js_trim_end(line)) else {
            continue;
        };
        let summary = one_line(&m[2], 200);
        // the two placeholders the index is written with read as nothing
        if summary.is_empty()
            || summary == records::NO_SUMMARY
            || summary.starts_with("not transcribed")
        {
            continue;
        }
        out.push((number_of(&m[1]), summary));
    }
    out
}

/// the kinds whose summary clarify writes; text and answers carry their own
const SUMMARIZED: &[&str] = &["url", "image", "file", "transcript"];

/// `withSummaries()`: each entry clarify summarized, with its summary and
/// `processed` set; every other entry as it was.
pub fn with_summaries(entries: &[Value], map: &[(f64, String)]) -> Vec<Value> {
    entries
        .iter()
        .map(|e| {
            let summary = num_at(e, "n")
                .and_then(|n| map.iter().rev().find(|(key, _)| *key == n))
                .map(|(_, summary)| summary.as_str())
                .filter(|summary| !summary.is_empty());
            let summarized = str_at(e, "kind").is_some_and(|kind| SUMMARIZED.contains(&kind));
            match (summary, e.as_object()) {
                (Some(summary), Some(entry)) if summarized => {
                    // { ...e, summary, processed: true }: a key e has keeps its place
                    let mut next = entry.clone();
                    next.insert("summary".into(), json!(summary));
                    next.insert("processed".into(), json!(true));
                    Value::Object(next)
                }
                _ => e.clone(),
            }
        })
        .collect()
}

/// `Object.hasOwn(answers, q.question) ? (answers[q.question] ?? "") : ""`.
/// An answer that is not a string, which the TypeScript's types rule out,
/// reads as none.
fn answer_to<'a>(answers: &'a Map<String, Value>, question: &Value) -> &'a str {
    answers
        .get(&field(question, "question"))
        .and_then(Value::as_str)
        .unwrap_or("")
}

/// `answersText()`: the answers as they go into intent.md and the inputs:
/// each question with its answer, or that the user went on assumptions
/// (`answers` None).
pub fn answers_text(questions: &[Value], answers: Option<&Map<String, Value>>, at: f64) -> String {
    let head = format!("## Answers, {}", local_stamp(at));
    let Some(answers) = answers else {
        return format!(
            "{head}\n\nThe user chose to go on assumptions: research goes on with what this file assumes.\n"
        );
    };
    let lines: Vec<String> = questions
        .iter()
        .map(|q| {
            let said = one_line(answer_to(answers, q), 1000);
            format!(
                "- {}\n  {}",
                field(q, "question"),
                if said.is_empty() {
                    "(no answer)"
                } else {
                    &said
                }
            )
        })
        .collect();
    format!("{head}\n\n{}\n", lines.join("\n"))
}

/// `quoted(s, max)`: `JSON.stringify(oneLine(s, max))`, a text the agent
/// wrote, or the user, as one quoted line, so no newline in it can start a
/// heading or an entry of its own. Where the cut halves a surrogate pair,
/// `JSON.stringify` writes the half left as a `\ud83d` escape, and so does
/// this.
fn quoted(s: &str, max: usize) -> String {
    let squashed = js_squash_ws(s);
    let flat = js_trim(&squashed);
    if let Some(cut) = jsjson::slice_units(flat, max) {
        return jsjson::stringify_compact(&Value::String(cut));
    }
    let units: Vec<u16> = flat.encode_utf16().take(max).collect();
    let (half, whole) = units.split_last().map_or((0, &[][..]), |(h, w)| (*h, w));
    let head = jsjson::stringify_compact(&Value::String(String::from_utf16_lossy(whole)));
    format!("{}\\u{half:04x}\"", &head[..head.len() - 1])
}

/// `splitAnswer()`: `raw` as the page sends it, the picked labels first,
/// joined with ", ", then anything the user wrote. The longest label that
/// fits is taken first; what is left is the user's own words. Returns the
/// labels picked and that text.
pub fn split_answer(raw: &str, labels: &[String]) -> (Vec<String>, String) {
    let mut rest = js_trim(raw);
    let mut sorted: Vec<&str> = Vec::new();
    for label in labels {
        if !js_trim(label).is_empty() && !sorted.contains(&label.as_str()) {
            sorted.push(label);
        }
    }
    // (a, b) => b.length - a.length, in a sort that keeps ties in place
    sorted.sort_by_key(|label| std::cmp::Reverse(js_len(label)));
    let mut picked: Vec<String> = Vec::new();
    loop {
        let hit = sorted.iter().copied().find(|label| {
            !picked.iter().any(|p| p == label)
                && (rest == *label
                    || rest
                        .strip_prefix(*label)
                        .is_some_and(|after| after.starts_with(", ")))
        });
        let Some(hit) = hit else { break };
        picked.push(hit.to_string());
        rest = if rest == hit {
            ""
        } else {
            js_trim(&rest[hit.len() + 2..])
        };
    }
    (picked, rest.to_string())
}

/// `withStoredAnswers()`: a judge's evidence with the seed's answers.md put
/// back as canopy's own record; `stored` None reads as missing, whatever
/// the seed holds.
pub fn with_stored_answers(files: Vec<EvidenceFile>, stored: Option<&str>) -> Vec<EvidenceFile> {
    files
        .into_iter()
        .map(|f| {
            if f.path == ANSWERS_FILE {
                EvidenceFile {
                    text: stored.map(String::from),
                    ..f
                }
            } else {
                f
            }
        })
        .collect()
}

/// `runAnswerRecord()`: one answer given inside a run, as canopy's store
/// keeps it: `{where, at, items: [{question, offered, picked, text,
/// answered}]}`.
pub fn run_answer_record(
    where_: &str,
    questions: &[Value],
    answers: &Map<String, Value>,
    at: f64,
) -> Value {
    let items: Vec<Value> = questions
        .iter()
        .map(|q| {
            let raw = answer_to(answers, q);
            let offered: Vec<String> = list_at(q, "options")
                .iter()
                .filter_map(|option| str_at(option, "label"))
                .map(String::from)
                .collect();
            let (picked, text) = split_answer(raw, &offered);
            let mut item = Map::new();
            if let Some(question) = q.get("question") {
                item.insert("question".into(), question.clone());
            }
            item.insert("offered".into(), json!(offered));
            item.insert("picked".into(), json!(picked));
            item.insert("text".into(), json!(text));
            item.insert("answered".into(), json!(!js_trim(raw).is_empty()));
            Value::Object(item)
        })
        .collect();
    json!({"where": where_, "at": js_num(at), "items": items})
}

/// `pickedWords()`: each label quoted, with a comma between.
fn picked_words(labels: &[Value]) -> String {
    labels
        .iter()
        .map(|label| quoted(&template(Some(label)), 120))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `## ${oneLine(r.where, 120)}, ${localStamp(r.at)}`, the heading a
/// record's section goes under.
fn section_head(record: &Value) -> String {
    format!(
        "## {}, {}",
        one_line(&field(record, "where"), 120),
        local_stamp(num_at(record, "at").unwrap_or(f64::NAN))
    )
}

pub const SEED_ANSWERS_HEAD: &str = "# Answers\n\ncanopy's summary of what the user answered while a stage ran, rewritten whole from canopy's own record each time. An answer in the user's own words stays with canopy and is not shown here.\n";

/// `seedAnswersText()`: the seed's answers.md, whole, from canopy's records.
pub fn seed_answers_text(records: &[Value]) -> String {
    let mut parts = vec![SEED_ANSWERS_HEAD.to_string()];
    parts.extend(records.iter().map(seed_answers_section));
    parts.join("\n")
}

/// `seedAnswersSection` (`seedSection()`): canopy's summary of one record
/// for the seed, which is also its input file: the questions and the labels
/// picked, never the user's own words.
pub fn seed_answers_section(record: &Value) -> String {
    let lines: Vec<String> = list_at(record, "items")
        .iter()
        .map(|item| {
            let picked = list_at(item, "picked");
            let mut parts: Vec<String> = Vec::new();
            if !picked.is_empty() {
                parts.push(format!(
                    "picked {} ({} the agent offered)",
                    picked_words(picked),
                    if picked.len() == 1 {
                        "an option"
                    } else {
                        "options"
                    }
                ));
            }
            if truthy_at(item, "text") {
                parts.push("answered in the user's own words, kept by canopy".into());
            }
            format!(
                "- {}: {}",
                quoted(&field(item, "question"), 300),
                if parts.is_empty() {
                    "no answer".to_string()
                } else {
                    parts.join(", and ")
                }
            )
        })
        .collect();
    format!("{}\n\n{}\n", section_head(record), lines.join("\n"))
}

const JUDGE_ANSWERS_HEAD: &str = "# Answers\n\ncanopy wrote this from its own record of what the user answered while a stage ran; no agent wrote it or can change it. Questions and option labels are the agent's words, quoted; only the lines in the user's own words are the user's.\n";

/// `judgeAnswersText()`: the judge's answers.md, built from canopy's
/// records at the gate, never read from the seed; None when there are none.
pub fn judge_answers_text(records: &[Value]) -> Option<String> {
    if records.is_empty() {
        return None;
    }
    let mut parts = vec![JUDGE_ANSWERS_HEAD.to_string()];
    for record in records {
        let mut lines: Vec<String> = Vec::new();
        for item in list_at(record, "items") {
            let (offered, picked) = (list_at(item, "offered"), list_at(item, "picked"));
            lines.push(format!(
                "- The agent asked: {}",
                quoted(&field(item, "question"), 300)
            ));
            lines.push(format!(
                "  Options the agent offered: {}",
                if offered.is_empty() {
                    "none".to_string()
                } else {
                    picked_words(offered)
                }
            ));
            if !picked.is_empty() {
                lines.push(format!(
                    "  The user picked (labels the agent wrote): {}",
                    picked_words(picked)
                ));
            }
            if truthy_at(item, "text") {
                lines.push(format!(
                    "  In the user's own words: {}",
                    quoted(&field(item, "text"), 1000)
                ));
            }
            if !truthy_at(item, "answered") {
                lines.push("  (no answer)".into());
            }
        }
        parts.push(format!(
            "{}\n\n{}\n",
            section_head(record),
            lines.join("\n")
        ));
    }
    Some(parts.join("\n"))
}

/// `runAnswersSummary()`: the same answer as the inputs index's and the
/// vault note's one line, with none of the user's own words.
pub fn run_answers_summary(record: &Value) -> String {
    let items = list_at(record, "items");
    let answered = items
        .iter()
        .filter(|item| truthy_at(item, "answered"))
        .count();
    let own = items.iter().filter(|item| truthy_at(item, "text")).count();
    let mut parts = vec![format!(
        "answered {answered} of {} {} in {}",
        items.len(),
        if items.len() == 1 {
            "question"
        } else {
            "questions"
        },
        one_line(&field(record, "where"), 60)
    )];
    parts.extend(
        items
            .iter()
            .map(|item| list_at(item, "picked"))
            .filter(|picked| !picked.is_empty())
            .map(|picked| format!("picked {}", picked_words(picked))),
    );
    if own > 0 {
        parts.push(format!("{own} in the user's own words, kept by canopy"));
    }
    one_line(&parts.join("; "), 200)
}

/// `briefText()`: the seed's first brief, until clarify rewrites it.
pub fn brief_text(title: &str, text: &str) -> String {
    let body = match js_trim(text) {
        "" => "No text was given; clarify writes the brief from the other inputs.",
        body => body,
    };
    format!("# {title}\n\n{body}\n")
}

/// `stageNote()`: the note every stage's flow starts with, which each
/// step's prompt carries. `s` is the sprout's record.
pub fn stage_note(s: &Value, inputs_dir: &str) -> String {
    let mut parts = vec![
        format!(
            "This is the incubator project \"{}\" ({}).",
            field(s, "title"),
            field(s, "id")
        ),
        format!(
            "The user's raw inputs are in {inputs_dir}; .canopy/inputs.md in this repo indexes them."
        ),
    ];
    if truthy_at(s, "repo") {
        parts.push(format!(
            "The seed is a clone of {}; its remote is called upstream.",
            field(s, "repo")
        ));
    }
    if let Some(work) = s.get("work") {
        match str_at(work, "kind") {
            Some("renovate") => parts.push(format!(
                "The seed is a clone of {}; its remote is called upstream, and the incubator's earlier notes are on the branch incubator/notes.",
                field(work, "from")
            )),
            Some("extend") => parts.push(format!(
                "The seed is a clone of the user's own repo {}, on the branch {}; it has no remote, the files under .canopy/ stay out of git, and canopy pushes the branch once Accept passes.",
                field(work, "target"),
                field(work, "branch")
            )),
            _ => {}
        }
    }
    parts.join(" ")
}

/// the statuses with a stage in progress
pub const RUNNING_STATUSES: &[&str] = &[
    "clarifying",
    "researching",
    "building",
    "testing",
    "accepting",
    "deploying",
];

/// `holdsSlot()`: whether a sprout holds one of the running slots: a stage
/// in progress, except clarify waiting on the user's answers, which frees
/// it. A sprout parked at a gate keeps it while its flow (`current`, the
/// status of the stage's flow) is gated and alive, so resuming that flow
/// never makes one more than `SPROUT_CONCURRENCY` run; so does one parked
/// while its flow's run waits on a prompt, which an answer sets going again.
pub fn holds_slot(s: &Value, current: Option<&str>) -> bool {
    let status = str_at(s, "status").unwrap_or("");
    let asking = status == "clarifying" && !list_at(s, "questions").is_empty();
    (RUNNING_STATUSES.contains(&status) && !asking)
        || (status == "parked" && matches!(current, Some("gated" | "waiting")))
}

/// `BUILD_WORKFLOW`: the build workflow each kind of pick runs
const BUILD_WORKFLOWS: &[(&str, &str)] = &[
    ("new", "build-new"),
    ("renovate", "renovate"),
    ("extend", "extend"),
];

/// `BUILD_WORKFLOW[kind]`: the build workflow a pick of this kind runs.
pub fn build_workflow(kind: &str) -> Option<&'static str> {
    BUILD_WORKFLOWS
        .iter()
        .find(|(pick, _)| *pick == kind)
        .map(|(_, workflow)| *workflow)
}

/// `isBuildWorkflow()`: whether a workflow is one of the builds a pick runs.
pub fn is_build_workflow(name: &str) -> bool {
    BUILD_WORKFLOWS
        .iter()
        .any(|(_, workflow)| *workflow == name)
}

/// `WORKFLOW_STATUS`, its own keys only: the status a sprout shows while a
/// workflow runs for it.
pub fn workflow_status(workflow: &str) -> Option<&'static str> {
    Some(match workflow {
        "clarify" => "clarifying",
        "scout" => "researching",
        "build-new" | "renovate" | "extend" => "building",
        SHIP | HAND_OFF => "deploying",
        _ => return None,
    })
}

/// `STEP_STATUS`, its own keys only: within a workflow, the status each
/// step shows; a step not named here shows the workflow's.
fn step_status(workflow: &str, step: &str) -> Option<&'static str> {
    Some(match (workflow, step) {
        ("build-new", "Scaffold") | ("renovate", "Renovate") | ("extend", "Build") => "building",
        ("build-new" | "renovate" | "extend", "Test") => "testing",
        ("build-new" | "renovate" | "extend", "Accept") => "accepting",
        _ => return None,
    })
}

/// `statusFor()`: the status a sprout shows while this step of this
/// workflow runs.
pub fn status_for(workflow: &str, step: Option<&str>) -> &'static str {
    step.and_then(|step| step_status(workflow, step))
        .or_else(|| workflow_status(workflow))
        .unwrap_or("researching")
}

/// `githubUrl()`: the https remote canopy clones and pushes a github.com
/// repo through.
pub fn github_url(r: &GithubRepo) -> String {
    format!("https://github.com/{}/{}.git", r.owner, r.name)
}

/// `sameGithub()`: the same github.com repo, whatever form each url names
/// it in. An owner and a name are ASCII, so that is the case folded.
fn same_github(a: &str, b: &str) -> bool {
    match (github_repo(a), github_repo(b)) {
        (Some(x), Some(y)) => {
            x.owner.eq_ignore_ascii_case(&y.owner) && x.name.eq_ignore_ascii_case(&y.name)
        }
        _ => false,
    }
}

/// `workRefusal()`: why a pick cannot be built on a seed canopy already
/// rebuilt, or None: a rebuilt seed holds one source, so a pick of another
/// kind or source needs a project of its own. `work` is the record's
/// `SproutWork` and `pick` its `SproutPick`.
pub fn work_refusal(work: Option<&Value>, pick: &Value) -> Option<String> {
    let work = work.filter(|w| truthy(Some(w)))?;
    let target = js_trim(str_at(pick, "target").unwrap_or(""));
    let (held, asked) = (str_at(work, "kind"), str_at(pick, "kind"));
    if held == Some("renovate")
        && asked == Some("renovate")
        && same_github(str_at(work, "from").unwrap_or(""), target)
    {
        return None;
    }
    if held == Some("extend") && asked == Some("extend") {
        let own = str_at(work, "target").unwrap_or("");
        if target == own || Some(target) == own.rsplit('/').next() {
            return None;
        }
    }
    Some(format!(
        "this seed already holds {}; start a new project for another pick",
        field(
            work,
            if held == Some("extend") {
                "target"
            } else {
                "from"
            }
        )
    ))
}

/// `hostLine()`: the build stage note's line saying what the pick's host
/// needs, so the workflow files stay host-free.
pub fn host_line(pick: &Value) -> String {
    if str_at(pick, "kind") == Some("extend") {
        return "This build becomes a branch of the user's own repo, which canopy pushes once Accept passes; it deploys nothing, so leave the project's own build and deploy setup as it is.".into();
    }
    match str_at(pick, "host") {
        Some("vercel") => "The host is Vercel with no database: a site Vercel builds from the repo on its own, holding no server state.".into(),
        Some("vercel+firebase") => {
            let names: Vec<String> = FIREBASE_ENV
                .iter()
                .map(|(_, env)| format!("VITE_FIREBASE_{env}"))
                .collect();
            [
                "The host is Vercel with Firestore for data, read in the browser through the Firebase web SDK.".to_string(),
                format!(
                    "Canopy makes the Firebase project and web app and sets {} on Vercel (NEXT_PUBLIC_FIREBASE_ for Next.js); read the config from those.",
                    names.join(", ")
                ),
                "Keep firebase.json to firestore (rules and indexes files inside the repo) and emulators: canopy refuses hosting, functions, storage and any predeploy or postdeploy script.".to_string(),
                "Write firestore.rules that let the app work and nothing more, and never write a .firebaserc or a key into the repo.".to_string(),
            ]
            .join(" ")
        }
        _ => format!("The host is {}.", field(pick, "host")),
    }
}

/// The stages that build: on an isolated backend each of their steps may
/// run any command (`with_shell`). Clarify, scout and retro keep their lists.
pub const SHELL_STAGES: &[&str] = &["build-new", "renovate", "extend"];

/// A copy of the workflow whose every step also has `tool` in its `tools`;
/// with `once`, a step that has it already is left as it is. A step with no
/// `tools`, which the TypeScript's `Workflow` type rules out, gets the list.
fn with_tool(wf: &Value, tool: &str, once: bool) -> Value {
    let mut next = wf.clone();
    let steps = next.get_mut("steps").and_then(Value::as_array_mut);
    for step in steps.into_iter().flatten() {
        let Some(step) = step.as_object_mut() else {
            continue;
        };
        let tools = step.entry("tools").or_insert_with(|| json!([]));
        if let Some(tools) = tools.as_array_mut()
            && !(once && tools.iter().any(|t| t.as_str() == Some(tool)))
        {
            tools.push(json!(tool));
        }
    }
    next
}

/// `Read(/${dir}/**)`: with an absolute `dir` the rule starts `//`, which
/// makes it an absolute path for Claude Code.
fn read_rule(dir: &str) -> String {
    format!("Read(/{dir}/**)")
}

/// `withInputsRead()`: a copy of the workflow whose every step may also
/// read the sprout's raw inputs.
pub fn with_inputs_read(wf: &Value, dir: &str) -> Value {
    with_tool(wf, &read_rule(dir), false)
}

/// `withWorkspaceRead()`: a copy of the workflow whose every step may also
/// read the workspace snapshot canopy copied for it
/// (`.shared/workspace/<id>`), and nothing else: the launch root holds a
/// shared `.env`.
pub fn with_workspace_read(wf: &Value, dir: &str) -> Value {
    with_tool(wf, &read_rule(dir), false)
}

/// `withRecordRead()`: a copy of the workflow whose every step may also
/// read the record canopy shared for the sprout's retro
/// (`.shared/record/<id>`), and nothing else.
pub fn with_record_read(wf: &Value, dir: &str) -> Value {
    with_tool(wf, &read_rule(dir), false)
}

/// `withShell()`: a copy of the workflow whose every step may also run any
/// shell command without asking. Only for a stage behind the stage runner's
/// fence, whose container holds no token and reaches no private network.
pub fn with_shell(wf: &Value) -> Value {
    with_tool(wf, "Bash", true)
}

/// `workspaceLine()`: the stage note's sentence naming what
/// `with_workspace_read` opens.
pub fn workspace_line(dir: &str) -> String {
    format!(
        "The workspace's project manifest, from canopy's Library, is {dir}/manifest.json, its saved references are {dir}/references.json and each project's README is in {dir}/READMEs/."
    )
}

#[cfg(test)]
#[path = "stages_tests.rs"]
mod stages_tests;
