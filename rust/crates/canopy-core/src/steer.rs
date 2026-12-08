//! Steering what runs (`src/core/steer.ts`): a person's words into a run, a
//! chat, a shell's agent or a task's terminal while it works. Pure and
//! browser-safe, shared by the server and the page.

use crate::pathx::{js_len, js_trim};
use regex::Regex;
use std::sync::LazyLock;

/// The most one steer carries: a person's message, not a file.
pub const STEER_MAX: usize = 8_000;

/// How far up a screen a live choice is looked for: a dialog draws in the
/// pane's last lines.
const CHOICE_TAIL: usize = 25;

/// What a terminal's escape sequences are, so a screen reads as its words.
static ESCAPES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)").unwrap()
});

/// An agent's input box with nothing typed in it: the prompt alone, or the
/// placeholder it shows (Claude Code's `Try "…"`, Codex's "Ask Codex to do
/// anything"), boxed or not.
static INPUT_PROMPT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^[\s\u{feff}│┃|]*[❯›>](?:[\s\u{feff}]+(?:Try "[^\r\n]*"|Ask Codex to do anything))?[\s\u{feff}│┃|]*$"#).unwrap()
});

static CHOICE_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[\s\u{feff}│┃|]*[❯›>][\s\u{feff}]*[0-9]+\.[\s\u{feff}]").unwrap()
});

static ENTER_CONFIRM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bEnter to confirm\b").unwrap());

static AGENT_CENTER_TITLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\s\u{feff}]*Agent command center\b").unwrap());

static AGENT_CENTER_KEYS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[\s\u{feff}]*\?[\s\u{feff}]+help[\s\u{feff}]+esc back\b").unwrap()
});

/// Whether a terminal agent's screen shows a choice waiting on a person: a
/// numbered pick with the cursor on one of its options (Claude Code's
/// permission and its questions, `❯ 1. Yes`; Codex's approval, `› 1. Yes,
/// proceed`) or Claude Code's "Enter to confirm" (a folder's trust). Both
/// agents draw a choice in place of their input box, while a prompt sent or
/// queued sits above the box behind the same `❯ `: with an empty input box on
/// screen, only what is under it counts. `screen` is the pane as tmux captures
/// it, escapes and all.
pub fn choice_on_screen(screen: &str) -> bool {
    let cleaned = ESCAPES.replace_all(screen, "");
    let all_lines: Vec<&str> = cleaned
        .split('\n')
        .filter(|l| !js_trim(l).is_empty())
        .collect();
    let tail_start = all_lines.len().saturating_sub(CHOICE_TAIL);
    let lines = &all_lines[tail_start..];
    let below_start = lines
        .iter()
        .rposition(|l| INPUT_PROMPT.is_match(l))
        .map_or(0, |i| i + 1);
    let below = &lines[below_start..];
    below
        .iter()
        .any(|l| CHOICE_LINE.is_match(l) || ENTER_CONFIRM.is_match(l))
}

/// Whether Codex's agent list fills the screen: its "Agent command center",
/// which `←` at an empty prompt opens, as does `esc` at its folder-trust
/// question. Codex 0.169 draws the title on the first line and its keys
/// (`? help  esc back  ↑/↓ move  enter open`) on the last.
pub fn codex_agent_list_on_screen(screen: &str) -> bool {
    let cleaned = ESCAPES.replace_all(screen, "");
    let lines: Vec<&str> = cleaned
        .split('\n')
        .filter(|l| !js_trim(l).is_empty())
        .collect();
    if lines
        .first()
        .is_some_and(|l| AGENT_CENTER_TITLE.is_match(l))
    {
        return true;
    }
    let tail_start = lines.len().saturating_sub(3);
    lines[tail_start..]
        .iter()
        .any(|l| AGENT_CENTER_KEYS.is_match(l))
}

/// The words a person typed, ready to send: trimmed, or why they cannot go.
pub fn steer_words(text: &str) -> Result<String, String> {
    let words = js_trim(text);
    if words.is_empty() {
        return Err("say something first".into());
    }
    if js_len(words) > STEER_MAX {
        return Err(format!("a message is at most {STEER_MAX} characters"));
    }
    Ok(words.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pathx::pad_end;

    #[test]
    fn claude_code_permission_boxed_or_not_is_a_choice() {
        let lines = [
            "⏺ Bash(git push origin main)",
            "",
            " Bash command",
            "   git push origin main",
            " Do you want to proceed?",
            " ❯ 1. Yes",
            "   2. Yes, and don't ask again for git push",
            "   3. No, and tell Claude what to do differently (esc)",
        ];
        assert!(choice_on_screen(&lines.join("\n")));
        let mut boxed = vec!["╭────────╮".to_string()];
        boxed.extend(lines.iter().map(|l| format!("│{}│", pad_end(l, 56))));
        boxed.push("╰────────╯".to_string());
        assert!(choice_on_screen(&boxed.join("\n")));
    }

    #[test]
    fn codex_approval_and_folder_trust_are_choices_with_colors() {
        assert!(choice_on_screen(
            "  Would you like to run the following command?\n\x1b[36m› 1. Yes, proceed (y)\x1b[0m\n  2. No, and tell Codex what to do differently (esc)\n"
        ));
        assert!(choice_on_screen(
            " Do you trust the files in this folder?\n\n Enter to confirm · Esc to exit\n"
        ));
    }

    #[test]
    fn working_or_waiting_agent_shows_no_choice() {
        assert!(!choice_on_screen(
            "⏺ The plan:\n  1. Read the config\n  2. Fix the test\n\n✻ Working… (12s · esc to interrupt)\n"
        ));
        assert!(!choice_on_screen(
            "╭────────────╮\n│ >          │\n╰────────────╯\n  ? for shortcuts\n"
        ));
        assert!(!choice_on_screen(""));
    }

    #[test]
    fn choice_scrolled_far_up_is_gone() {
        let rest: Vec<String> = (0..40).map(|i| format!("line {i}")).collect();
        let old = format!("❯ 1. Yes\n{}", rest.join("\n"));
        assert!(!choice_on_screen(&old));
    }

    fn sent_prompt() -> Vec<String> {
        [
            "❯ 1. fix the failing test",
            "  2. push",
            "",
            "⏺ Running the tests first.",
            "",
            "✻ Working… (esc to interrupt)",
            "",
        ]
        .into_iter()
        .map(String::from)
        .collect()
    }

    #[test]
    fn numbered_prompt_above_empty_input_box_is_no_choice() {
        let sent = sent_prompt();
        let rule = "─".repeat(40);

        let mut bare = sent.clone();
        bare.extend([
            rule.clone(),
            "❯ ".into(),
            rule.clone(),
            "  ? for shortcuts".into(),
        ]);
        assert!(!choice_on_screen(&bare.join("\n")));

        let mut ascii: Vec<String> = sent.iter().map(|l| l.replace('❯', ">")).collect();
        ascii.extend([rule.clone(), ">".into(), rule.clone()]);
        assert!(!choice_on_screen(&ascii.join("\n")));

        let mut boxed = sent.clone();
        boxed.extend([
            "╭────────────╮".into(),
            "│ >          │".into(),
            "╰────────────╯".into(),
        ]);
        assert!(!choice_on_screen(&boxed.join("\n")));

        let mut placeholder = sent.clone();
        placeholder.extend([
            rule.clone(),
            "❯ Try \"how does <filepath> work?\"".into(),
            rule,
        ]);
        assert!(!choice_on_screen(&placeholder.join("\n")));

        let codex_echo = [
            "› 1. fix the failing test",
            "  2. push",
            "",
            "• Working (3s • esc to interrupt)",
            "",
            "› Ask Codex to do anything",
            "  gpt-6.1-sol default · ~/dev/demo",
        ]
        .join("\n");
        assert!(!choice_on_screen(&codex_echo));
    }

    #[test]
    fn dialog_in_input_box_place_with_numbered_prompt_above_is_a_choice() {
        let mut lines = sent_prompt();
        lines.extend(
            [
                "⏺ Bash(git push origin main)",
                "",
                " Do you want to proceed?",
                " ❯ 1. Yes",
                "   2. No, and tell Claude what to do differently (esc)",
            ]
            .into_iter()
            .map(String::from),
        );
        assert!(choice_on_screen(&lines.join("\n")));
    }

    #[test]
    fn codex_agent_list_detected_by_title_or_bottom_keys() {
        let list = [
            "\x1b[1m  Agent command center\x1b[0m  Group: Project  g",
            "   All 4   Needs you 0   Working 0        ›",
            "  ──────────────────────────────────────────",
            "      Tasks",
            "  ~/dev/demo  2",
            "  › ○ Untitled task",
            "    ○ Respond to greeting",
            "  ↓",
            "",
            "  ? help  esc back  ↑/↓ move  enter open  n…",
        ];
        assert!(codex_agent_list_on_screen(&list.join("\n")));
        assert!(codex_agent_list_on_screen(&list[3..].join("\n")));
        assert!(codex_agent_list_on_screen(
            &[
                list[0],
                "  Task shortcuts",
                "  Navigate  Tasks  View",
                "  esc back"
            ]
            .join("\n")
        ));
    }

    #[test]
    fn codex_agent_list_not_prompt_trust_or_transcript() {
        let prompt = [
            "  >_ OpenAI Codex (v0.169.0)",
            "› Ask Codex to do anything",
            "  gpt-6.1-sol default · ~/dev/demo",
            "  ← for agents      ⚠ 5 warnings · f2 to view",
        ]
        .join("\n");
        assert!(!codex_agent_list_on_screen(&prompt));
        assert!(!codex_agent_list_on_screen(
            "  Trust this folder?\n› 1. Trust and continue\n  2. Back to Agent Command Center\n  enter continue · esc back\n"
        ));
        assert!(!codex_agent_list_on_screen(
            "⏺ The fix:\n  Codex's Agent command center eats letters.\n\n✻ Working… (3s · esc to interrupt)\n"
        ));
        assert!(!codex_agent_list_on_screen(""));
    }

    #[test]
    fn steer_words_trimmed_and_validated() {
        assert_eq!(steer_words("  go on  "), Ok("go on".into()));
        assert_eq!(steer_words(" \n "), Err("say something first".into()));
        assert_eq!(
            steer_words(&"x".repeat(STEER_MAX + 1)),
            Err(format!("a message is at most {STEER_MAX} characters"))
        );
        assert!(steer_words(&"x".repeat(STEER_MAX)).is_ok());
    }
}
