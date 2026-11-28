//! A side question (FR-077, `src/core/sidequestion.ts`): a message that
//! opens with `btw` in a run's box goes to a chat forked from the run's
//! session, beside the run, and the run gets no word of it. What counts as
//! one, why a run takes none now, and what the forked session is told first.

use crate::runtypes::Run;
use regex::Regex;
use std::sync::LazyLock;

/// the word a side question opens with
pub const SIDE_WORD: &str = "btw";

/// `btw` as a message's first word, any case, then a comma or a colon or
/// white space, then the question. `\s` is JavaScript's white space.
static SIDE: LazyLock<Regex> = LazyLock::new(|| {
    let s = crate::pathx::JS_S;
    Regex::new(&format!(r"(?is)^{s}*btw(?:[,:]{s}*|{s}+)(.*)$")).unwrap()
});

static BARE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^btw$").unwrap());

/// `sideQuestion`: the question a box's text asks beside the run, or None
/// when the text is no side question.
pub fn side_question(text: &str) -> Option<String> {
    SIDE.captures(text)
        .map(|c| crate::pathx::js_trim(c.get(1).map_or("", |m| m.as_str())).to_string())
}

/// `withSideWord`: a box's text as a side question.
pub fn with_side_word(text: &str) -> String {
    if side_question(text).is_some() {
        return text.to_string();
    }
    let rest = crate::pathx::js_trim_start(text);
    if BARE.is_match(crate::pathx::js_trim(rest)) {
        format!("{SIDE_WORD} ")
    } else {
        format!("{SIDE_WORD} {rest}")
    }
}

/// `withoutSideWord`: a side question's text as a plain message.
pub fn without_side_word(text: &str) -> String {
    match SIDE.captures(text) {
        Some(c) => c.get(1).map_or("", |m| m.as_str()).to_string(),
        None => text.to_string(),
    }
}

/// `sideRefusal`: why a run takes no side question now, or None.
pub fn side_refusal(run: &Run) -> Option<String> {
    if run.kept || !run.active() {
        return Some("the run has ended, and a side question is asked beside one that is going; fork it to go on from its end".into());
    }
    if run.action == "coordinate" {
        return Some("a coordinator takes no side question".into());
    }
    if run.harness == "antigravity" {
        return Some("Antigravity session forking is not supported yet".into());
    }
    if run.side_of.is_some() {
        return Some(
            "this is a side question already: ask it here, or beside the run it started from"
                .into(),
        );
    }
    if run.session.as_deref().unwrap_or("").is_empty() {
        return Some("the run has no session to fork yet: ask once it has begun".into());
    }
    None
}

/// `sideNote`: the note that opens a side question's own timeline.
pub fn side_note(title: &str) -> String {
    format!(
        "a side question beside \"{title}\", on a fork of its session as it stood; that run got no message and works on"
    )
}

/// `sideMessage`: the first message of the forked session.
pub fn side_message(question: &str) -> String {
    [
        "This is a side question. This conversation is a fork of a run that is still at work in this folder: everything above is that run's session as it stood when the question was asked, and that run carries on with its task by itself.",
        "",
        "Rules for this side conversation:",
        "- Answer the question below, and any later message here. Do not carry on the run's task, and do not finish, repeat or retry anything it had started.",
        "- A tool call shown above as interrupted, or with no result, is still running in the run you were forked from. Do not run it again.",
        "- Change no file and run nothing that changes the repository, its git state or anything outside it, unless a message here asks for that in so many words.",
        "- The run and other agents are working in this folder at the same time as you. Files may change or show as uncommitted while you read: leave them as they are.",
        "- Keep the answer short and in plain prose unless more is asked for.",
        "",
        "The side question:",
        crate::pathx::js_trim(question),
    ]
    .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn q(text: &str) -> Option<String> {
        side_question(text)
    }

    fn some(s: &str) -> Option<String> {
        Some(s.to_string())
    }

    /// A run from the fields a test names over a working ask with a session.
    fn run(over: Value) -> Run {
        let mut base = json!({
            "id": "r1", "repoId": "r", "action": "ask", "verb": "ask", "progress": "working",
            "expectsChange": false, "chat": false, "harness": "claude", "note": "", "status": "working",
            "startedAt": 0, "steps": [], "prompt": null, "session": "s-1"
        });
        for (k, v) in over.as_object().unwrap() {
            if v.is_null() {
                base.as_object_mut().unwrap().remove(k);
            } else {
                base[k] = v.clone();
            }
        }
        serde_json::from_value(base).unwrap()
    }

    #[test]
    fn a_message_whose_first_word_is_btw_is_one_and_the_rest_is_the_question() {
        assert_eq!(
            q("btw what does retryBackoff default to"),
            some("what does retryBackoff default to")
        );
        assert_eq!(
            q("btw, where is the port set?"),
            some("where is the port set?")
        );
        assert_eq!(
            q("btw: which test covers this"),
            some("which test covers this")
        );
        assert_eq!(
            q("btw,no space after the comma"),
            some("no space after the comma")
        );
    }

    #[test]
    fn the_word_is_taken_in_any_case_and_after_leading_space() {
        assert_eq!(q("BTW what is this"), some("what is this"));
        assert_eq!(q("Btw what is this"), some("what is this"));
        assert_eq!(q("  \n btw what is this"), some("what is this"));
    }

    #[test]
    fn the_question_keeps_its_own_lines() {
        assert_eq!(
            q("btw two things:\n1. the port\n2. the host\n"),
            some("two things:\n1. the port\n2. the host")
        );
        assert_eq!(q("btw\nwhat is the port"), some("what is the port"));
    }

    #[test]
    fn the_word_with_its_space_and_nothing_after_is_one_with_no_question_yet() {
        assert_eq!(q("btw "), some(""));
        assert_eq!(q("btw,"), some(""));
        assert_eq!(q("btw:  "), some(""));
    }

    #[test]
    fn the_word_alone_a_longer_word_or_the_word_further_in_is_none() {
        for t in [
            "btw",
            "btween the lines",
            "btw.",
            "btw? no",
            "fix it, btw the port is wrong",
            "",
            "what does btw mean",
        ] {
            assert_eq!(q(t), None, "{t}");
        }
    }

    #[test]
    fn puts_the_word_in_front_of_what_is_typed() {
        assert_eq!(with_side_word("what is the port"), "btw what is the port");
        assert_eq!(with_side_word(""), "btw ");
        assert_eq!(with_side_word("  what is the port"), "btw what is the port");
        assert_eq!(
            q(&with_side_word("what is the port")),
            some("what is the port")
        );
    }

    #[test]
    fn leaves_a_side_question_as_it_is_and_makes_the_word_alone_one() {
        assert_eq!(
            with_side_word("btw, what is the port"),
            "btw, what is the port"
        );
        assert_eq!(with_side_word("btw"), "btw ");
        assert_eq!(with_side_word("BTW"), "btw ");
    }

    #[test]
    fn takes_the_word_off_again() {
        assert_eq!(
            without_side_word("btw what is the port"),
            "what is the port"
        );
        assert_eq!(
            without_side_word("btw, what is\nthe port"),
            "what is\nthe port"
        );
        assert_eq!(without_side_word("btw "), "");
        assert_eq!(without_side_word("what is the port"), "what is the port");
    }

    #[test]
    fn a_run_that_is_going_and_has_a_session_takes_one_mid_turn_or_between_turns_or_waiting() {
        assert_eq!(side_refusal(&run(json!({}))), None);
        assert_eq!(
            side_refusal(&run(json!({"status": "idle", "action": "chat"}))),
            None
        );
        assert_eq!(side_refusal(&run(json!({"status": "waiting"}))), None);
    }

    #[test]
    fn an_ended_run_or_a_kept_record_of_one_takes_none() {
        for status in ["done", "failed", "stopped", "limited"] {
            assert!(
                side_refusal(&run(json!({"status": status})))
                    .unwrap()
                    .contains("the run has ended")
            );
        }
        assert!(
            side_refusal(&run(json!({"kept": true})))
                .unwrap()
                .contains("the run has ended")
        );
    }

    #[test]
    fn a_run_with_no_session_yet_takes_none() {
        assert_eq!(
            side_refusal(&run(
                json!({"status": "idle", "action": "chat", "session": null})
            ))
            .as_deref(),
            Some("the run has no session to fork yet: ask once it has begun")
        );
    }

    #[test]
    fn a_coordinator_takes_none_and_a_side_question_takes_none_of_its_own() {
        assert_eq!(
            side_refusal(&run(json!({"action": "coordinate"}))).as_deref(),
            Some("a coordinator takes no side question")
        );
        assert!(
            side_refusal(&run(json!({"sideOf": {"run": "p", "title": "the parent"}})))
                .unwrap()
                .contains("a side question already")
        );
    }

    #[test]
    fn that_it_is_a_side_question_that_the_run_works_on_to_change_nothing_unasked_and_the_question_last()
     {
        let m = side_message("  what does retryBackoff default to?\n");
        assert!(m.contains("This is a side question."));
        assert!(m.contains("still at work in this folder"));
        assert!(m.contains("Do not carry on the run's task"));
        assert!(m.contains("is still running in the run you were forked from"));
        assert!(m.contains("Change no file"));
        assert!(m.ends_with("The side question:\nwhat does retryBackoff default to?"));
    }

    #[test]
    fn the_side_threads_first_note_names_the_run_it_started_from() {
        assert_eq!(
            side_note("migrate checkout"),
            "a side question beside \"migrate checkout\", on a fork of its session as it stood; that run got no message and works on"
        );
    }

    #[test]
    fn antigravity_side_questions_refuse_session_forks() {
        assert!(
            side_refusal(&run(json!({"harness": "antigravity"})))
                .unwrap()
                .contains("Antigravity session forking")
        );
    }
}
