//! A stage run's error said plainly, for a sprout's park
//! (`src/core/runerror.ts`). A run ends with the harness's own words: an
//! API status and its JSON body, a process's exit code and the tail of its
//! stderr. The park's line gets the plain sentence, and the words
//! themselves go on the park's record as its `detail`.

use crate::capacity::is_limit_text;
use crate::pathx::{js_len, js_trim};
use crate::redact::redact_line;
use crate::sprout::text_without_secrets;
use regex::Regex;
use std::sync::LazyLock;

/// the most of a raw error or a check's output a park keeps, from its end
pub const PARK_DETAIL_MAX: usize = 2000;
/// an error canopy has no plainer form of stays on the park's line up to this
pub const PARK_LINE_MAX: usize = 200;

static HARNESS_OF: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(Claude Code|Codex) exited(?-u:\b)").unwrap());
static EXIT_CODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"exited \(code (-?[0-9]+)\)").unwrap());

/// The harness that wrote an exit line, as the driver labels it.
fn harness_of(error: &str) -> String {
    HARNESS_OF
        .captures(error)
        .map_or("the harness".to_string(), |c| c[1].to_string())
}

type Say = fn(&str) -> String;

/// A JavaScript pattern with the `i` flag: `\b` is ASCII's word boundary.
fn ci(src: &str) -> Regex {
    Regex::new(&format!("(?i){}", src.replace(r"\b", r"(?-u:\b)"))).unwrap()
}

/// Each error the harnesses are known to end a run with, the first match
/// winning: an API's words come before the exit line that carries them.
static PLAIN: LazyLock<Vec<(Regex, Say)>> = LazyLock::new(|| {
    vec![
        (
            ci(r"\bAPI Error:? *529\b|\boverloaded(?:_error)?\b"),
            (|_| "Anthropic's API was overloaded".to_string()) as Say,
        ),
        (
            ci(r"\bAPI Error:? *429\b|\brate_limit_error\b|\brate[ -]limit(?:ed)?\b"),
            |_| "the model's API turned the request away for its rate limit".to_string(),
        ),
        (
            ci(
                r"\bAPI Error:? *5[0-9][0-9]\b|internal server error|bad gateway|service unavailable|gateway timeout",
            ),
            |_| "the model's API had a server error".to_string(),
        ),
        (
            ci(r"prompt is too long|context (?:window|length)|maximum context|too many tokens"),
            |_| "the conversation outgrew the model's context window".to_string(),
        ),
        (ci(r"request timed out"), |_| {
            "a request to the model's API timed out".to_string()
        }),
        (
            ci(
                r"\bECONNRESET\b|\bECONNREFUSED\b|\bENOTFOUND\b|\bEAI_AGAIN\b|socket hang up|fetch failed|connection error|network error",
            ),
            |_| "the connection to the model's API failed".to_string(),
        ),
        (
            ci(r"exited \(code (?:null|137|143)\)|\bSIGKILL\b|\bSIGTERM\b|out of memory|\bOOM\b"),
            |e| format!("{} was killed before it finished", harness_of(e)),
        ),
        (ci(r"exited \(code -?[0-9]+\) without a result"), |e| {
            let code = EXIT_CODE
                .captures(e)
                .map_or("?".to_string(), |c| c[1].to_string());
            format!(
                "{} quit with exit code {code} before it finished",
                harness_of(e)
            )
        }),
        (ci(r"\btimed out\b|\bETIMEDOUT\b"), |_| {
            "it timed out".to_string()
        }),
    ]
});

/// `plainRunError`: the plain sentence for a run's error, or None when
/// canopy knows no plainer one.
pub fn plain_run_error(error: &str) -> Option<String> {
    // a limit hit twice in a row fails the step rather than waiting again
    if is_limit_text(error) {
        return Some("the plan's usage limit ran out".into());
    }
    PLAIN
        .iter()
        .find(|(re, _)| re.is_match(error))
        .map(|(_, say)| say(error))
}

/// The last `n` UTF-16 units of `s`; a halved pair's half is dropped.
fn tail_units(s: &str, n: usize) -> String {
    let mut used = 0;
    let mut start = s.len();
    for (i, c) in s.char_indices().rev() {
        if used + c.len_utf16() > n {
            break;
        }
        used += c.len_utf16();
        start = i;
    }
    s[start..].to_string()
}

/// `parkDetail(text, max)`: a raw error or a check's output as a park keeps
/// it: the end, with a url's userinfo and canopy's own tokens taken out.
pub fn park_detail(text: &str, max: usize) -> String {
    let clean = text_without_secrets(js_trim(text))
        .split('\n')
        .map(|l| redact_line(l, &[]).0)
        .collect::<Vec<_>>()
        .join("\n");
    let len = js_len(&clean);
    if len <= max {
        clean
    } else {
        format!("…{}", tail_units(&clean, max - 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_harnesses_common_errors_read_plainly() {
        let cases = [
            (
                r#"API Error: 529 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
                "Anthropic's API was overloaded",
            ),
            (
                "API Error: 500 Internal server error",
                "the model's API had a server error",
            ),
            (
                "API Error: 429 rate_limit_error: Number of request tokens has exceeded your per-minute rate limit",
                "the model's API turned the request away for its rate limit",
            ),
            (
                "API Error: Request timed out.",
                "a request to the model's API timed out",
            ),
            (
                "API Error: Connection error.",
                "the connection to the model's API failed",
            ),
            (
                "fetch failed: ECONNRESET",
                "the connection to the model's API failed",
            ),
            (
                "Prompt is too long",
                "the conversation outgrew the model's context window",
            ),
            (
                "You've hit your limit · resets 3pm (America/Los_Angeles)",
                "the plan's usage limit ran out",
            ),
            (
                "Claude Code exited (code 137) without a result: Killed",
                "Claude Code was killed before it finished",
            ),
            (
                "Codex exited (code null) without a result",
                "Codex was killed before it finished",
            ),
            (
                "Claude Code exited (code 1) without a result: something odd",
                "Claude Code quit with exit code 1 before it finished",
            ),
            ("the stage runner timed out after 600000 ms", "it timed out"),
        ];
        for (raw, plain) in cases {
            assert_eq!((raw, plain_run_error(raw).as_deref()), (raw, Some(plain)));
        }
    }

    #[test]
    fn an_api_error_the_process_printed_before_it_quit_reads_as_the_apis_not_the_exits() {
        assert_eq!(
            plain_run_error(
                "Claude Code exited (code 1) without a result: API Error: 529 Overloaded"
            )
            .as_deref(),
            Some("Anthropic's API was overloaded")
        );
    }

    #[test]
    fn words_canopy_already_wrote_plainly_and_anything_it_does_not_know_are_left_as_they_are() {
        for raw in [
            "stopped after 40 turns without finishing",
            "stopped at the spending limit",
            "the run failed",
            "boom",
            "Failed to authenticate: OAuth session expired",
        ] {
            assert_eq!(plain_run_error(raw), None, "{raw}");
        }
    }

    #[test]
    fn keeps_the_end_where_an_error_or_a_check_says_what_failed_and_takes_secrets_out() {
        let token = format!("cnp_run_{}", "a".repeat(43));
        let text = format!(
            "{}\npush to https://eric:ghp_SECRET@github.com/eric/app failed\n{token}\nFAIL src/a.test.ts",
            "x".repeat(5000)
        );
        let d = park_detail(&text, PARK_DETAIL_MAX);
        assert!(js_len(&d) <= PARK_DETAIL_MAX);
        assert!(d.starts_with('…'));
        assert!(d.ends_with("FAIL src/a.test.ts"));
        assert!(!d.contains("ghp_SECRET"));
        assert!(!d.contains(&token));
        assert!(d.contains("https://github.com/eric/app"));
    }

    #[test]
    fn a_short_text_stays_whole_trimmed() {
        assert_eq!(park_detail("  error: one\n", PARK_DETAIL_MAX), "error: one");
    }
}
