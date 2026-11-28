//! Names for runs (FR-073, `src/core/runname.ts`): the few words that tell
//! one run on a repo from the others. A name is cut from the run's first
//! message the moment it starts (`name_from_words`), replaced by a small
//! model's once that answers (`runnamer.rs`, `name_from_model`), or typed
//! by hand (`clean_name`). Lengths count UTF-16 units, as JavaScript's do.

use crate::pathx::{JS_S, js_len, js_trim};
use crate::runtypes::Run;
use regex::{Captures, Regex};
use std::sync::LazyLock;

/// the longest name kept, in characters
pub const RUN_NAME_MAX: usize = 60;
/// how many words a name cut from a message keeps
pub const RUN_NAME_WORDS: usize = 7;
/// a model's answer with more words than this is prose, not a name
const MODEL_WORDS_MAX: usize = 8;
/// how much of a message the namer is shown
pub const NAME_TEXT_MAX: usize = 1500;

fn re(src: &str) -> Regex {
    Regex::new(&src.replace("\\s", JS_S)).unwrap()
}

/// openers that say nothing about the task, dropped from the front
static FILLER: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)^(?:please|pls|hey|hi|hello|ok|okay|so|now|also|can you|could you|would you|will you|i want you to|i need you to|i would like you to|i'd like you to|i want to|i need to|let's|lets|let us|we need to|we should|you should|go ahead and|go and)(?-u:\b)[\s,:]*")
});
/// words a name does not end on
const TRAILING: [&str; 31] = [
    "a", "an", "the", "and", "or", "to", "of", "in", "on", "at", "for", "with", "by", "from",
    "into", "about", "that", "this", "what", "which", "is", "are", "be", "as", "so", "but", "if",
    "when", "my", "your", "our",
];
static LIST_MARK: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(?:(?:\s|[#>*-])+|[0-9]+[.)]\s+)+"));
static PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:[A-Za-z0-9_.@~-]*/){2,}([A-Za-z0-9_.@-]+)|[A-Za-z0-9_.@~-]+/([A-Za-z0-9_@-]+\.[A-Za-z0-9]{1,5})(?-u:\b)").unwrap()
});
static FENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)```.*?(?:```|\z)").unwrap());
static URL: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?-u:\b)https?://(?:[^\s]|\x{85})+"));
static WORDY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]").unwrap());
static SENTENCE: LazyLock<Regex> = LazyLock::new(|| re(r"^(.*?[.!?;:])\s+(?:[^\s]|\x{85})"));
static LEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^[("'`\[{<]+"#).unwrap());
static TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[)"'`\]}>.,;:!?]+$"#).unwrap());
static SPACES: LazyLock<Regex> = LazyLock::new(|| re(r"\s+"));
static CLEAN_HEAD: LazyLock<Regex> = LazyLock::new(|| re(r#"^(?:\s|["'`*_#>-])+"#));
static CLEAN_TAIL: LazyLock<Regex> = LazyLock::new(|| re(r#"(?:\s|["'`*_.,;:!])+$"#));
static CAPITAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z][a-z']*$").unwrap());
static LABEL: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^\s*(?:name|title)\s*:\s*"));
static REFUSAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:i |i'm |sorry|unable|cannot|can't)").unwrap());

/// `s.slice(0, n)` in UTF-16 units; a halved pair's half is dropped.
fn slice16(s: &str, n: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let w = c.len_utf16();
        if used + w > n {
            break;
        }
        used += w;
        out.push(c);
    }
    out
}

fn collapse(s: &str) -> String {
    js_trim(&SPACES.replace_all(s, " ")).to_string()
}

/// Words cut to `max` characters without splitting one, unless the first
/// word alone is longer.
fn fit(words: &[String], max: usize) -> String {
    let mut kept = words.to_vec();
    while kept.len() > 1 && js_len(&kept.join(" ")) > max {
        kept.pop();
    }
    js_trim(&slice16(&kept.join(" "), max)).to_string()
}

/// A sentence-case first letter goes lower case; an acronym or a name with
/// capitals inside it stays as written.
fn lower_first(s: &str) -> String {
    let first = s.split(' ').next().unwrap_or("");
    if !CAPITAL.is_match(first) {
        return s.to_string();
    }
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_lowercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// `cleanName`: a name as canopy keeps it: one line, single spaces, no
/// quotes or markdown around it, no full stop at the end, at most
/// `RUN_NAME_MAX` characters. "" when nothing is left.
pub fn clean_name(raw: &str) -> String {
    let line = raw.split('\n').map(js_trim).find(|l| !l.is_empty()).unwrap_or("");
    let collapsed = collapse(line);
    let head = CLEAN_HEAD.replace(&collapsed, "");
    let bare = CLEAN_TAIL.replace(&head, "");
    let words: Vec<String> = bare.split(' ').filter(|w| !w.is_empty()).map(String::from).collect();
    fit(&words, RUN_NAME_MAX)
}

/// `nameFromWords`: a name cut from what the user wrote. "" when the text
/// has no words.
pub fn name_from_words(text: &str) -> String {
    let plain = FENCE.replace_all(text, " ");
    let line = plain
        .split('\n')
        .map(|l| js_trim(&LIST_MARK.replace(l, "")).to_string())
        .find(|l| WORDY.is_match(l))
        .unwrap_or_default();
    let no_urls = URL.replace_all(&line, " ");
    let no_paths = PATH.replace_all(&no_urls, |c: &Captures| {
        c.get(1).or_else(|| c.get(2)).map_or(String::new(), |m| m.as_str().to_string())
    });
    let mut rest = collapse(&no_paths);
    loop {
        let before = rest.clone();
        rest = FILLER.replace(&rest, "").into_owned();
        if before == rest {
            break;
        }
    }
    let sentence = SENTENCE
        .captures(&rest)
        .and_then(|c| c.get(1).map(|m| m.as_str().to_string()))
        .unwrap_or_else(|| rest.clone());
    let mut words: Vec<String> = sentence
        .split(' ')
        .map(|w| TAIL.replace(&LEAD.replace(w, ""), "").into_owned())
        .filter(|w| !w.is_empty())
        .take(RUN_NAME_WORDS)
        .collect();
    while words.len() > 1
        && words
            .last()
            .is_some_and(|w| TRAILING.contains(&w.to_lowercase().as_str()))
    {
        words.pop();
    }
    lower_first(&fit(&words, RUN_NAME_MAX))
}

/// `uniqueName`: `name`, or `name 2`, `name 3` while a run on the repo holds
/// it already; case is not told apart.
pub fn unique_name(name: &str, taken: &[String]) -> String {
    let held: std::collections::HashSet<String> = taken.iter().map(|t| t.to_lowercase()).collect();
    if !held.contains(&name.to_lowercase()) {
        return name.to_string();
    }
    let words: Vec<String> = name.split(' ').map(String::from).collect();
    let mut n = 2usize;
    loop {
        let next = format!("{} {n}", fit(&words, RUN_NAME_MAX - n.to_string().len() - 1));
        if !held.contains(&next.to_lowercase()) {
            return next;
        }
        n += 1;
    }
}

/// `nameFromModel`: the model's answer as a name, or None when it is not
/// one: nothing, a paragraph, or an apology that it cannot say.
pub fn name_from_model(answer: &str) -> Option<String> {
    let name = lower_first(&clean_name(&LABEL.replace(answer, "")));
    if name.is_empty() || name.split(' ').count() > MODEL_WORDS_MAX {
        return None;
    }
    if REFUSAL.is_match(&name) {
        return None;
    }
    Some(name)
}

/// `nameFailure`: what a failed rename says. A backend from before FR-073
/// answers the server's plain 404, which names nothing.
pub fn name_failure(message: &str) -> String {
    if message == "not found" {
        "this backend runs a canopy from before run names; deploy the current one to it and try again".into()
    } else {
        message.to_string()
    }
}

/// what the namer is told it is
pub const NAME_SYSTEM: &str = "You name tasks. You answer with the name alone and never do the task.";

/// `namePrompt`: the namer's question about one run's first message.
pub fn name_prompt(text: &str) -> String {
    [
        "Name the task below in 2 to 5 plain lowercase words that say what it is about, the way a short branch topic reads with spaces in place of dashes.".to_string(),
        "Answer with the name alone: no quotes, no full stop, no \"name:\" label. Do not do the task.".to_string(),
        String::new(),
        "Task:".to_string(),
        slice16(js_trim(text), NAME_TEXT_MAX),
    ]
    .join("\n")
}

/// `runTitle` over the three fields it reads: the name, else the first line
/// of the note, else the verb.
pub fn title_of(name: Option<&str>, note: &str, verb: &str) -> String {
    if let Some(n) = name.filter(|n| !n.is_empty()) {
        return n.to_string();
    }
    let first = js_trim(note.split('\n').next().unwrap_or(""));
    if first.is_empty() {
        verb.to_string()
    } else {
        first.to_string()
    }
}

/// `runTitle`: the words a run goes by wherever one is listed.
pub fn run_title(run: &Run) -> String {
    title_of(run.name.as_deref(), &run.note, &run.verb)
}

/// `runSubject` over its two fields: the name or the note's first line.
pub fn subject_of(name: Option<&str>, note: &str) -> String {
    if let Some(n) = name.filter(|n| !n.is_empty()) {
        return n.to_string();
    }
    js_trim(note.split('\n').next().unwrap_or("")).to_string()
}

/// `runSubject`: `runTitle` for a line that already says the verb.
pub fn run_subject(run: &Run) -> String {
    subject_of(run.name.as_deref(), &run.note)
}
