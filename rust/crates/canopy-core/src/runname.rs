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
    re(
        r"(?i)^(?:please|pls|hey|hi|hello|ok|okay|so|now|also|can you|could you|would you|will you|i want you to|i need you to|i would like you to|i'd like you to|i want to|i need to|let's|lets|let us|we need to|we should|you should|go ahead and|go and)(?-u:\b)[\s,:]*",
    )
});
/// words a name does not end on
const TRAILING: [&str; 31] = [
    "a", "an", "the", "and", "or", "to", "of", "in", "on", "at", "for", "with", "by", "from",
    "into", "about", "that", "this", "what", "which", "is", "are", "be", "as", "so", "but", "if",
    "when", "my", "your", "our",
];
static LIST_MARK: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:(?:\s|[#>*-])+|[0-9]+[.)]\s+)+"));
static PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:[A-Za-z0-9_.@~-]*/){2,}([A-Za-z0-9_.@-]+)|[A-Za-z0-9_.@~-]+/([A-Za-z0-9_@-]+\.[A-Za-z0-9]{1,5})(?-u:\b)").unwrap()
});
static FENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)```.*?(?:```|\z)").unwrap());
static URL: LazyLock<Regex> = LazyLock::new(|| re(r"(?-u:\b)https?://(?:[^\s]|\x{85})+"));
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
    let line = raw
        .split('\n')
        .map(js_trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let collapsed = collapse(line);
    let head = CLEAN_HEAD.replace(&collapsed, "");
    let bare = CLEAN_TAIL.replace(&head, "");
    let words: Vec<String> = bare
        .split(' ')
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect();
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
        c.get(1)
            .or_else(|| c.get(2))
            .map_or(String::new(), |m| m.as_str().to_string())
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
        let next = format!(
            "{} {n}",
            fit(&words, RUN_NAME_MAX - n.to_string().len() - 1)
        );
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
pub const NAME_SYSTEM: &str =
    "You name tasks. You answer with the name alone and never do the task.";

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_first_words_of_the_first_line_lower_case_at_the_front() {
        assert_eq!(
            name_from_words("Fix the phone top bar overflow on small screens\nmore below"),
            "fix the phone top bar overflow"
        );
        assert_eq!(
            name_from_words("why is the build slow?"),
            "why is the build slow"
        );
    }

    #[test]
    fn drops_an_opener_that_says_nothing_about_the_task() {
        assert_eq!(
            name_from_words("please can you rename the store helper"),
            "rename the store helper"
        );
        assert_eq!(
            name_from_words("Hey, I want you to add a dark theme"),
            "add a dark theme"
        );
        assert_eq!(name_from_words("ok so let's ship it"), "ship it");
    }

    #[test]
    fn stops_at_the_first_sentence_and_never_ends_on_a_joining_word() {
        assert_eq!(
            name_from_words("Add retries. Then write the docs for it"),
            "add retries"
        );
        assert_eq!(
            name_from_words("look at the flaky test and the one in peers"),
            "look at the flaky test"
        );
        assert_eq!(
            name_from_words("Please tell me in one short sentence what the README says"),
            "tell me in one short sentence"
        );
        assert_eq!(
            name_from_words("runner.ts: it throws on a second start"),
            "runner.ts"
        );
    }

    #[test]
    fn keeps_a_paths_last_part_a_number_that_starts_the_line_and_drops_links() {
        assert_eq!(
            name_from_words("fix /Users/me/dev/canopy/src/core/runner.ts start"),
            "fix runner.ts start"
        );
        assert_eq!(
            name_from_words("read src/store.ts and/or the tests"),
            "read store.ts and/or the tests"
        );
        assert_eq!(
            name_from_words("3 tests fail on linux"),
            "3 tests fail on linux"
        );
        assert_eq!(
            name_from_words("see https://example.com/a/b for the bug in login"),
            "see for the bug in login"
        );
    }

    #[test]
    fn skips_list_marks_headings_and_fenced_code_to_reach_the_words() {
        assert_eq!(name_from_words("## Goal\n- make the pill smaller"), "goal");
        assert_eq!(
            name_from_words("```\nconst a = 1\n```\n1. Tidy the imports"),
            "tidy the imports"
        );
        assert_eq!(
            name_from_words("- [ ] check the deploy"),
            "check the deploy"
        );
    }

    #[test]
    fn leaves_an_acronym_or_a_cased_name_at_the_front_as_written() {
        assert_eq!(
            name_from_words("API keys rotate too often"),
            "API keys rotate too often"
        );
        assert_eq!(
            name_from_words("TopBar loses its second row"),
            "TopBar loses its second row"
        );
    }

    #[test]
    fn has_nothing_to_say_for_text_without_words() {
        assert_eq!(name_from_words(""), "");
        assert_eq!(name_from_words("   \n ... \n"), "");
    }

    #[test]
    fn never_passes_the_longest_name() {
        let long = name_from_words(&format!(
            "{} {} word",
            "supercalifragilistic".repeat(2),
            "antidisestablishment".repeat(2)
        ));
        assert!(js_len(&long) <= RUN_NAME_MAX);
        assert_eq!(js_len(&name_from_words(&"x".repeat(200))), RUN_NAME_MAX);
    }

    #[test]
    fn is_one_line_with_single_spaces_and_nothing_around_it() {
        assert_eq!(clean_name("  \"top   bar fix.\"  "), "top bar fix");
        assert_eq!(
            clean_name("**landing queue**\nsecond line"),
            "landing queue"
        );
        assert_eq!(clean_name("`peer sync`"), "peer sync");
        assert_eq!(clean_name(" \n "), "");
    }

    #[test]
    fn cuts_at_a_word_once_it_is_too_long() {
        let name = clean_name(&"word ".repeat(40));
        assert!(js_len(&name) <= RUN_NAME_MAX);
        assert!(name.ends_with("word"));
    }

    #[test]
    fn numbers_a_name_another_run_holds_whatever_its_case() {
        assert_eq!(unique_name("fix top bar", &[]), "fix top bar");
        assert_eq!(
            unique_name("fix top bar", &["Fix Top Bar".into()]),
            "fix top bar 2"
        );
        assert_eq!(
            unique_name(
                "fix top bar",
                &["fix top bar".into(), "fix top bar 2".into()]
            ),
            "fix top bar 3"
        );
    }

    #[test]
    fn makes_room_for_the_number_in_a_name_at_full_length() {
        let full = "a".repeat(RUN_NAME_MAX);
        assert!(js_len(&unique_name(&full, std::slice::from_ref(&full))) <= RUN_NAME_MAX);
    }

    #[test]
    fn takes_a_short_answer_less_its_label_quotes_and_full_stop() {
        assert_eq!(
            name_from_model("fix phone top bar overflow\n").as_deref(),
            Some("fix phone top bar overflow")
        );
        assert_eq!(
            name_from_model("Name: \"Landing queue retries.\"").as_deref(),
            Some("landing queue retries")
        );
    }

    #[test]
    fn refuses_a_paragraph_an_apology_and_nothing() {
        assert_eq!(
            name_from_model("This task is about fixing the top bar on a phone so it fits"),
            None
        );
        assert_eq!(name_from_model("I cannot name this"), None);
        assert_eq!(name_from_model("Sorry, no task given"), None);
        assert_eq!(name_from_model("  "), None);
    }

    #[test]
    fn the_namers_prompt_carries_the_task_cut_to_what_it_is_shown() {
        let prompt = name_prompt(&format!("  {}  ", "a".repeat(NAME_TEXT_MAX + 50)));
        assert!(prompt.contains("Task:\n"));
        assert_eq!(
            js_len(prompt.split("Task:\n").nth(1).unwrap()),
            NAME_TEXT_MAX
        );
    }

    #[test]
    fn a_run_goes_by_its_name_else_its_notes_first_line_else_its_verb() {
        assert_eq!(
            title_of(Some("peer sync"), "look at peers", "ask"),
            "peer sync"
        );
        assert_eq!(
            title_of(None, "look at peers\nand more", "ask"),
            "look at peers"
        );
        assert_eq!(title_of(None, "", "chat"), "chat");
        assert_eq!(subject_of(Some("peer sync"), "x"), "peer sync");
        assert_eq!(subject_of(None, ""), "");
    }

    #[test]
    fn an_older_backends_bare_404_on_a_rename_says_what_it_means_any_other_message_stays() {
        assert_eq!(
            name_failure("not found"),
            "this backend runs a canopy from before run names; deploy the current one to it and try again"
        );
        assert_eq!(
            name_failure("unknown run: ab12cd34"),
            "unknown run: ab12cd34"
        );
        assert_eq!(name_failure("the run has ended"), "the run has ended");
    }
}
