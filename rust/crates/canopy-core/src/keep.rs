//! Kept shells (`src/core/keep.ts`): the records and capped history under
//! `<config>/shells`, the restore commands, and which records are past the
//! retention window or have no live shell answering for them.

use serde_json::{Map, Value, json};
use std::io::Write;

use crate::harness::{continue_argv, resume_kind_argv, with_provider_file};
use crate::host::{shell_line, shell_quote};
use crate::js::num as js_num;
use crate::pathx::{join, js_trim, js_ws};
use crate::sessions::is_session_id;
use crate::store::providers_dir;
use crate::term::{is_term_id, term_place};

/// how often a held shell's history is written out
pub const KEEP_EVERY: u64 = 60_000;
/// lines of history kept per shell, the same depth a new client is handed
pub const KEEP_LINES: usize = 2_000;
/// the cap that really binds: colored, wrapped lines are not small
pub const KEEP_BYTES: usize = 256 * 1024;
/// days a kept record lasts
pub const KEEP_DAYS: f64 = 7.0;
/// days a record the sweep left lasts
pub const SWEPT_DAYS: f64 = 14.0;
/// the longest hand-given shell name (`LABEL_MAX` in core/types.ts)
pub const LABEL_MAX: usize = 40;

/// A hand-given shell name as kept: one line with no control characters,
/// trimmed, at most `LABEL_MAX` UTF-16 units; None when nothing is left
/// (`cleanLabel` in core/types.ts).
pub fn clean_label(raw: &str) -> Option<String> {
    let mut one = String::with_capacity(raw.len());
    let mut gap = false;
    for c in raw.chars() {
        if js_ws(c) || (c as u32) <= 0x1f || c == '\u{7f}' {
            if !gap {
                one.push(' ');
            }
            gap = true;
        } else {
            one.push(c);
            gap = false;
        }
    }
    let units: Vec<u16> = js_trim(&one).encode_utf16().take(LABEL_MAX).collect();
    let out = js_trim(&String::from_utf16_lossy(&units)).to_string();
    (!out.is_empty()).then_some(out)
}

/// One record read back, or None for one that does not check out. The
/// fields stay JSON in the TS's key order; `savedAt` is kept beside it for
/// the sort.
#[derive(Debug, Clone, PartialEq)]
pub struct KeptShell {
    pub id: String,
    pub saved_at: f64,
    pub swept: bool,
    pub json: Value,
}

pub fn parse_kept(raw: &str) -> Option<KeptShell> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let o = v.as_object()?;
    let text = |k: &str| o.get(k).and_then(Value::as_str).unwrap_or("");
    let (id, repo_id, path) = (text("id"), text("repoId"), text("path"));
    if !is_term_id(id) || repo_id.is_empty() || path.is_empty() {
        return None;
    }
    // a number that is there, else the fallback, kept as it was written
    let num = |k: &str, fallback: Value| {
        o.get(k)
            .filter(|x| x.is_number())
            .cloned()
            .unwrap_or(fallback)
    };
    let saved = num("savedAt", json!(0));
    let saved_at = saved.as_f64().unwrap_or(0.0);
    let agent = match o.get("agent").and_then(Value::as_str) {
        Some(a @ ("claude" | "codex" | "antigravity")) => json!(a),
        _ => Value::Null,
    };
    let lines = o
        .get("lines")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        .trunc()
        .max(0.0);
    let mut out = Map::new();
    out.insert("id".into(), json!(id));
    out.insert("repoId".into(), json!(repo_id));
    out.insert("path".into(), json!(path));
    out.insert(
        "place".into(),
        json!(term_place(o.get("place").and_then(Value::as_str))),
    );
    out.insert("startedAt".into(), num("startedAt", saved.clone()));
    out.insert("savedAt".into(), saved);
    out.insert("lines".into(), js_num(lines));
    out.insert("agent".into(), agent);
    if let Some(l) = o.get("label").and_then(Value::as_str).and_then(clean_label) {
        out.insert("label".into(), json!(l));
    }
    if let Some(s) = o
        .get("session")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        out.insert("session".into(), json!(s));
    }
    let swept = o.get("swept") == Some(&Value::Bool(true));
    if swept {
        out.insert("swept".into(), json!(true));
    }
    Some(KeptShell {
        id: id.into(),
        saved_at,
        swept,
        json: Value::Object(out),
    })
}

/// `<config>/shells`.
pub fn keep_dir(config_dir: &str) -> String {
    join(config_dir, "shells")
}

fn record_path(config_dir: &str, id: &str) -> String {
    join(&keep_dir(config_dir), &format!("{id}.json"))
}

fn history_path(config_dir: &str, id: &str) -> String {
    join(&keep_dir(config_dir), &format!("{id}.txt"))
}

fn replay_path(config_dir: &str, id: &str) -> String {
    join(&keep_dir(config_dir), &format!("{id}.replay.txt"))
}

/// Every record in `<config>/shells`, the newest first; a record that does
/// not read is skipped.
pub fn list_kept(config_dir: &str) -> Vec<KeptShell> {
    let dir = keep_dir(config_dir);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return vec![];
    };
    let mut kept: Vec<KeptShell> = entries
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.ends_with(".json"))
        .filter_map(|n| crate::jsjson::read_text(&join(&dir, &n)).ok())
        .filter_map(|raw| parse_kept(&raw))
        .collect();
    kept.sort_by(|a, b| b.saved_at.total_cmp(&a.saved_at));
    kept
}

fn create_keep_dir(config_dir: &str) -> Result<String, String> {
    let dir = keep_dir(config_dir);
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder
        .create(&dir)
        .map_err(|e| crate::fserr::bun_message(&e, "mkdir", &dir))?;
    Ok(dir)
}

fn write_private(path: &str, text: &str) -> Result<(), String> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|e| crate::fserr::bun_message(&e, "open", path))?;
    file.write_all(text.as_bytes())
        .map_err(|e| crate::fserr::bun_message(&e, "write", path))
}

/// One shell's record and capped history, written under the scratch or live
/// config directory. The record is compact JSON with no trailing newline,
/// as `JSON.stringify` writes it.
pub fn write_kept(config_dir: &str, record: &Value, history: &str) -> Result<(), String> {
    create_keep_dir(config_dir)?;
    write_private(
        &record_path(
            config_dir,
            record.get("id").and_then(Value::as_str).unwrap_or(""),
        ),
        &crate::jsjson::stringify_compact(record),
    )?;
    write_private(
        &history_path(
            config_dir,
            record.get("id").and_then(Value::as_str).unwrap_or(""),
        ),
        history,
    )
}

/// what a kept shell had on screen, or nothing when its history cannot read
pub fn read_kept_history(config_dir: &str, id: &str) -> String {
    if !is_term_id(id) {
        return String::new();
    }
    crate::jsjson::read_text(&history_path(config_dir, id)).unwrap_or_default()
}

/// A copy of a kept history for a restored session to print and then remove.
/// None means an invalid shell id or no history; file errors are returned.
pub fn replay_file(config_dir: &str, id: &str, history: &str) -> Result<Option<String>, String> {
    if !is_term_id(id) || history.is_empty() {
        return Ok(None);
    }
    create_keep_dir(config_dir)?;
    let path = replay_path(config_dir, id);
    write_private(&path, history)?;
    Ok(Some(path))
}

/// the ids past the retention window: `days` for a kept record,
/// `SWEPT_DAYS` for one the sweep left
pub fn expired_shells(kept: &[KeptShell], now: f64, days: f64) -> Vec<String> {
    let day = 24.0 * 60.0 * 60.0 * 1000.0;
    kept.iter()
        .filter(|k| k.saved_at < now - (if k.swept { SWEPT_DAYS } else { days }) * day)
        .map(|k| k.id.clone())
        .collect()
}

/// the records no live shell answers for, the newest first
pub fn lost_shells(kept: &[KeptShell], live: &[String]) -> Vec<KeptShell> {
    let mut out: Vec<KeptShell> = kept
        .iter()
        .filter(|k| !live.contains(&k.id))
        .cloned()
        .collect();
    out.sort_by(|a, b| b.saved_at.total_cmp(&a.saved_at));
    out
}

/// Drops a shell's record, its history and its replay copy (`forgetKept`).
/// A name that is not a shell's, or a file already gone, is no error.
pub fn forget_kept(config_dir: &str, id: &str) {
    if !is_term_id(id) {
        return;
    }
    for path in [
        record_path(config_dir, id),
        history_path(config_dir, id),
        replay_path(config_dir, id),
    ] {
        let _ = std::fs::remove_file(path);
    }
}

/// The harness an argv is, off its program and, for an interpreter, its
/// script (`argvAgent`). Only the first two words count, so an editor
/// opened on `/tmp/codex/notes` is no agent.
pub fn argv_agent(argv: &[String]) -> Option<&'static str> {
    use regex::Regex;
    use std::sync::LazyLock;
    static CODEX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"/@openai/codex/|(^|/)codex(\.js)?$").unwrap());
    static CLAUDE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"/@anthropic-ai/claude-code/|(^|/)claude$").unwrap());
    static AGY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|/)agy(\.js)?$").unwrap());
    for w in argv.iter().take(2) {
        if CODEX.is_match(w) {
            return Some("codex");
        }
        if CLAUDE.is_match(w) {
            return Some("claude");
        }
        if AGY.is_match(w) {
            return Some("antigravity");
        }
    }
    None
}

/// The agent running in a pane (`agentIn`), off what tmux says about it
/// and, when that is not enough, the argv of the processes under the pane.
/// A plain shell reports its own name, which rules out a shell sitting in a
/// folder called `claude-history`.
pub fn agent_in(command: &str, title: &str, argvs: &[Vec<String>]) -> Option<&'static str> {
    if crate::shellname::is_shell_command(command) {
        return None;
    }
    let lower = js_trim(command).to_lowercase();
    let name = lower.strip_prefix('-').unwrap_or(&lower);
    let t = js_trim(title).to_lowercase();
    let head = t
        .strip_prefix('✳')
        .map_or(t.as_str(), |r| r.trim_start_matches(|c: char| js_ws(c)));
    if name.starts_with("claude") || head.starts_with("claude") {
        return Some("claude");
    }
    if name.starts_with("codex") || head.starts_with("codex") {
        return Some("codex");
    }
    if name.starts_with("agy") || head.starts_with("agy") || head.starts_with("antigravity") {
        return Some("antigravity");
    }
    // Claude Code's process title is its version
    let version = name.split('.').take(3).collect::<Vec<_>>();
    if version.len() == 3
        && version[..2]
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        && version[2]
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_digit())
    {
        return Some("claude");
    }
    argvs.iter().find_map(|a| argv_agent(a))
}

fn provider_file(settings: Option<&Value>) -> Option<String> {
    settings.and_then(|a| {
        let providers = providers_dir();
        with_provider_file(a, Some(&providers))
    })
}

/// What canopy offers to run in a restored shell to pick the work back up:
/// `claude --continue`, `codex resume --last` or `agy --continue`, with the
/// settings and environment for that harness. None for a shell with no agent.
pub fn continue_line(
    agent: Option<&str>,
    settings: Option<&Value>,
    env: &[(String, String)],
) -> Option<String> {
    let agent = agent?;
    let provider = provider_file(settings);
    Some(shell_line(&continue_argv(
        agent,
        settings,
        &[],
        provider.as_deref(),
        env,
    )))
}

/// The line for a restored shell whose record names its conversation, so
/// each agent shell resumes its own session rather than the folder's newest.
pub fn resume_line(
    agent: &str,
    session: &str,
    settings: Option<&Value>,
    env: &[(String, String)],
) -> String {
    let provider = provider_file(settings);
    shell_line(&resume_kind_argv(
        agent,
        session,
        settings,
        &[],
        provider.as_deref(),
        env,
    ))
}

/// The conversation running in shell `term`, off the registry cards, newest
/// first. Only a real session id is taken, and a requested harness wins over
/// a newer card for another harness.
pub fn card_session(cards: &[Value], term: &str, agent: Option<&str>) -> Option<String> {
    cards.iter().find_map(|card| {
        let canopy = card.get("where")?.get("canopy")?.as_object()?;
        if canopy.get("term").and_then(Value::as_str) != Some(term) {
            return None;
        }
        if agent.is_some_and(|kind| card.get("harness").and_then(Value::as_str) != Some(kind)) {
            return None;
        }
        let session = card.get("session").and_then(Value::as_str)?;
        is_session_id(session).then(|| session.to_string())
    })
}

/// the line that opens a restored shell's history, so nobody mistakes it for
/// a shell that never stopped
pub fn restored_banner(when: &str) -> String {
    format!("\x1b[2m[restored by canopy] what this shell had until {when}\x1b[0m")
}

/// What a restored session runs instead of the shell: print the banner,
/// print the captured history, remove the replay file, then become the shell.
pub fn replay_command(file: &str, banner: &str, shell: &[String]) -> Vec<String> {
    let script = [
        format!("printf '%s\\n' {}", shell_quote(banner)),
        format!("cat {} 2>/dev/null", shell_quote(file)),
        format!("rm -f {}", shell_quote(file)),
        format!(
            "exec {}",
            shell
                .iter()
                .map(|word| shell_quote(word))
                .collect::<Vec<_>>()
                .join(" ")
        ),
    ]
    .join("; ");
    vec!["sh".into(), "-c".into(), script]
}

fn tail_units(text: &str, units: usize) -> String {
    let total = text.encode_utf16().count();
    let start = if units == 0 {
        0
    } else {
        total.saturating_sub(units)
    };
    let words: Vec<u16> = text.encode_utf16().skip(start).collect();
    String::from_utf16_lossy(&words)
}

/// the last `lines` of a capture, and never more than `bytes` of its UTF-8
/// representation, matching the TypeScript's whole-line-first clipping
pub fn clip(text: &str, lines: usize, bytes: usize) -> String {
    let text = text.strip_suffix('\n').unwrap_or(text);
    let rows: Vec<&str> = text.split('\n').collect();
    let start = rows.len().saturating_sub(lines);
    let mut kept = rows[start..].join("\n");
    while kept.len() > bytes {
        let Some(cut) = kept.find('\n') else {
            return tail_units(&kept, bytes);
        };
        kept = kept[cut + 1..].to_string();
    }
    kept
}

/// how many lines a capture holds, which is what a record reports
pub fn count_lines(text: &str) -> usize {
    if text.is_empty() {
        0
    } else {
        text.strip_suffix('\n').unwrap_or(text).split('\n').count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn a_record_reads_back_field_by_field() {
        let k = parse_kept(&format!(
            r#"{{"id":"{ID}","repoId":"app","path":"/r/app","place":"x","savedAt":5,"lines":-3.7,"agent":"gemini","label":"  my\n shell  ","session":"","swept":true}}"#
        ))
        .unwrap();
        assert_eq!(
            k.json,
            json!({ "id": ID, "repoId": "app", "path": "/r/app", "place": "strip", "startedAt": 5,
                    "savedAt": 5, "lines": 0, "agent": null, "label": "my shell", "swept": true })
        );
        assert!(parse_kept(r#"{"id":"short","repoId":"a","path":"/a"}"#).is_none());
        assert!(parse_kept("not json").is_none());
    }

    #[test]
    fn expired_and_lost_records_follow_the_windows_and_the_live_shells() {
        let day = 86_400_000.0;
        let rec = |id: &str, saved: f64, swept: bool| KeptShell {
            id: id.into(),
            saved_at: saved,
            swept,
            json: json!({}),
        };
        let now = 30.0 * day;
        let all = vec![
            rec("a", now - 8.0 * day, false),
            rec("b", now - 8.0 * day, true),
            rec("c", now - day, false),
        ];
        assert_eq!(expired_shells(&all, now, KEEP_DAYS), ["a"]);
        let lost = lost_shells(&all, &["c".into()]);
        assert_eq!(
            lost.iter().map(|k| k.id.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
    }

    fn argvs(v: &[&[&str]]) -> Vec<Vec<String>> {
        v.iter()
            .map(|a| a.iter().map(|w| w.to_string()).collect())
            .collect()
    }

    fn agent(command: &str, title: &str) -> Option<&'static str> {
        agent_in(command, title, &[])
    }

    // agentIn
    #[test]
    fn reads_the_shapes_this_machine_actually_reports() {
        assert_eq!(agent("2.1.278", "claude agents"), Some("claude"));
        assert_eq!(agent("codex", "canopy"), Some("codex"));
        assert_eq!(agent("agy", "canopy"), Some("antigravity"));
        assert_eq!(agent("zsh", "Erics-MacBook-Pro.local"), None);
    }

    #[test]
    fn either_field_naming_the_agent_is_enough() {
        assert_eq!(agent("claude", ""), Some("claude"));
        assert_eq!(agent("node", "Claude Code"), Some("claude"));
        assert_eq!(agent("codex-exec", ""), Some("codex"));
    }

    #[test]
    fn a_plain_shell_is_never_an_agent_whatever_the_folder_is_called() {
        assert_eq!(agent("zsh", "claude-history"), None);
        assert_eq!(agent("-bash", "codex"), None);
        assert_eq!(agent("", ""), None);
    }

    #[test]
    fn a_version_is_claude_code_anything_else_running_is_nobody_canopy_knows() {
        assert_eq!(agent("2.1.278", "canopy"), Some("claude"));
        assert_eq!(agent("vim", "README.md"), None);
        assert_eq!(agent("git", ""), None);
    }

    // agentIn off the processes under the pane
    #[test]
    fn a_bun_installed_codex_runs_as_node_which_only_its_argv_tells() {
        assert_eq!(agent("node", "app"), None);
        assert_eq!(
            agent_in(
                "node",
                "fix the scan | app",
                &argvs(&[
                    &["-bash"],
                    &[
                        "node",
                        "/home/bun/.bun/install/global/node_modules/@openai/codex/bin/codex.js",
                        "--no-daemon"
                    ]
                ])
            ),
            Some("codex")
        );
        assert_eq!(
            agent_in(
                "node",
                "app",
                &argvs(&[&["/home/bun/.bun/bin/codex", "resume"]])
            ),
            Some("codex")
        );
        assert_eq!(
            agent_in(
                "node",
                "app",
                &argvs(&[&["/home/bun/.bun/bin/agy", "--continue"]])
            ),
            Some("antigravity")
        );
        assert_eq!(
            agent_in(
                "node",
                "app",
                &argvs(&[&[
                    "node",
                    "/usr/lib/node_modules/@anthropic-ai/claude-code/cli.js"
                ]])
            ),
            Some("claude")
        );
    }

    #[test]
    fn claude_code_on_linux_its_own_name_and_its_asterisk_title() {
        assert_eq!(agent("claude", "✳ Claude Code"), Some("claude"));
        assert_eq!(agent("node", "✳ Claude Code"), Some("claude"));
    }

    #[test]
    fn an_argument_that_only_mentions_an_agent_is_not_one_and_a_shell_is_never_one() {
        assert_eq!(
            agent_in("vim", "notes", &argvs(&[&["vim", "/tmp/codex/notes.md"]])),
            None
        );
        assert_eq!(
            agent_in(
                "node",
                "app",
                &argvs(&[&["node", "server.js", "/srv/codex/x"]])
            ),
            None
        );
        assert_eq!(
            agent_in(
                "bash",
                "app",
                &argvs(&[&["node", "/x/@openai/codex/bin/codex.js"]])
            ),
            None
        );
    }

    #[test]
    fn forgetting_a_record_drops_its_three_files_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().to_str().unwrap();
        let shells = dir.path().join("shells");
        std::fs::create_dir_all(&shells).unwrap();
        for f in ["json", "txt", "replay.txt"] {
            std::fs::write(shells.join(format!("{ID}.{f}")), "x").unwrap();
        }
        std::fs::write(shells.join("other.json"), "x").unwrap();
        forget_kept(cfg, "not-a-shell");
        assert!(shells.join(format!("{ID}.json")).exists());
        forget_kept(cfg, ID);
        forget_kept(cfg, ID);
        let left: Vec<String> = std::fs::read_dir(&shells)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, ["other.json"]);
    }

    #[test]
    fn a_label_is_one_line_of_at_most_forty() {
        assert_eq!(clean_label(" \u{7}  "), None);
        assert_eq!(clean_label(&"x".repeat(50)).unwrap().len(), 40);
    }

    #[test]
    fn continue_lines_offer_each_harness_and_its_shell_environment() {
        assert_eq!(
            continue_line(Some("claude"), None, &[]),
            Some("claude --continue".into())
        );
        assert_eq!(
            continue_line(Some("codex"), None, &[]),
            Some("codex resume --last --no-daemon".into())
        );
        assert_eq!(
            continue_line(Some("antigravity"), None, &[]),
            Some("agy --continue".into())
        );
        assert_eq!(continue_line(None, None, &[]), None);
        let env = [("TAILCHAN_AS".into(), "app-1a2b".into())];
        assert_eq!(
            continue_line(Some("codex"), None, &env),
            Some(
                r#"codex resume --last --no-daemon -c 'shell_environment_policy.set.TAILCHAN_AS="app-1a2b"'"#.into()
            )
        );
    }

    #[test]
    fn continue_and_resume_lines_take_settings_only_for_their_harness() {
        let claude = json!({"harness": "claude", "yolo": true});
        let codex = json!({"harness": "codex", "effort": "high", "yolo": false});
        assert_eq!(
            continue_line(Some("claude"), Some(&claude), &[]),
            Some("claude --dangerously-skip-permissions --continue".into())
        );
        assert_eq!(
            continue_line(Some("codex"), Some(&codex), &[]),
            Some("codex resume --last -c model_reasoning_effort=high -a on-request -s workspace-write --no-daemon".into())
        );
        assert_eq!(
            resume_line("claude", "abc", Some(&claude), &[]),
            "claude --dangerously-skip-permissions --resume abc"
        );
        assert_eq!(
            resume_line("codex", "abc", Some(&claude), &[]),
            "codex resume --no-daemon abc"
        );
        assert_eq!(
            resume_line("antigravity", "abc", None, &[]),
            "agy --conversation abc"
        );
    }

    fn card(session: &str, harness: &str, term: Option<&str>) -> Value {
        json!({
            "harness": harness,
            "session": session,
            "where": { "canopy": term.map(|term| json!({"term": term})).unwrap_or(Value::Null) }
        })
    }

    #[test]
    fn card_session_uses_the_newest_matching_card_and_real_session_id() {
        let s1 = "0b1c2d3e-4f50-4617-8899-aabbccddeeff";
        let s2 = "1b1c2d3e-4f50-4617-8899-aabbccddeeff";
        let term = "0123456789abcdef0123456789abcdef";
        assert_eq!(
            card_session(
                &[
                    card(s2, "claude", Some(term)),
                    card(s1, "claude", Some(term))
                ],
                term,
                Some("claude")
            ),
            Some(s2.into())
        );
        assert_eq!(
            card_session(&[card(s1, "claude", Some(term))], term, None),
            Some(s1.into())
        );
        let other_term = "f".repeat(32);
        assert_eq!(
            card_session(
                &[card(s1, "claude", Some(&other_term))],
                term,
                Some("claude")
            ),
            None
        );
        assert_eq!(
            card_session(&[card(s1, "claude", None)], term, Some("claude")),
            None
        );
        assert_eq!(
            card_session(&[card(s1, "codex", Some(term))], term, Some("claude")),
            None
        );
        assert_eq!(
            card_session(
                &[card("abc; rm -rf ~", "claude", Some(term))],
                term,
                Some("claude")
            ),
            None
        );
        assert_eq!(
            card_session(
                &[
                    card(s2, "codex", Some(term)),
                    card(s1, "claude", Some(term))
                ],
                term,
                Some("claude")
            ),
            Some(s1.into())
        );
    }

    #[test]
    fn restored_banner_and_replay_command_are_safe_shell_words() {
        assert_eq!(
            restored_banner("22/09/2026, 07:31"),
            "\x1b[2m[restored by canopy] what this shell had until 22/09/2026, 07:31\x1b[0m"
        );
        assert_eq!(
            replay_command(
                "/cfg/shells/a.replay.txt",
                "[restored]",
                &["/bin/zsh".into(), "-l".into(), "-i".into()]
            ),
            vec![
                "sh",
                "-c",
                "printf '%s\\n' '[restored]'; cat '/cfg/shells/a.replay.txt' 2>/dev/null; rm -f '/cfg/shells/a.replay.txt'; exec '/bin/zsh' '-l' '-i'"
            ]
        );
        let command = replay_command("/tmp/it's here.txt", "don't", &["sh".into()]);
        assert!(command[2].contains(r#"'/tmp/it'\''s here.txt'"#));
        assert!(command[2].contains(r#"'don'\''t'"#));
    }

    #[test]
    fn clipping_keeps_recent_lines_then_removes_whole_lines_to_the_byte_cap() {
        let lines = (0..10)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(clip(&lines, 3, KEEP_BYTES), "line 7\nline 8\nline 9");
        assert_eq!(
            clip("line 0\nline 1\nline 2", 10, KEEP_BYTES),
            "line 0\nline 1\nline 2"
        );
        assert_eq!(clip("", 10, KEEP_BYTES), "");
        let fat = ["x".repeat(40), "y".repeat(40), "z".repeat(10)].join("\n");
        assert_eq!(
            clip(&fat, 100, 60),
            format!("{}\n{}", "y".repeat(40), "z".repeat(10))
        );
        assert_eq!(clip(&"q".repeat(100), 100, 10), "q".repeat(10));
        assert_eq!(count_lines("a\nb\nc"), 3);
        assert_eq!(count_lines("a\n"), 1);
        assert_eq!(count_lines(""), 0);
    }

    #[test]
    fn kept_history_and_replay_files_round_trip_in_scratch_state() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().to_str().unwrap();
        let record = json!({
            "id": ID,
            "repoId": "app",
            "path": "/dev/app",
            "place": "strip",
            "startedAt": 1_000,
            "savedAt": 2_000,
            "lines": 2,
            "agent": "claude",
            "label": "shell",
            "session": "0b1c2d3e-4f50-4617-8899-aabbccddeeff"
        });
        write_kept(config, &record, "old\nhistory\n").unwrap();
        let dir = root.path().join("shells");
        assert_eq!(
            fs::read_to_string(dir.join(format!("{ID}.json"))).unwrap(),
            crate::js::stringify(&record)
        );
        assert_eq!(read_kept_history(config, ID), "old\nhistory\n");
        assert_eq!(read_kept_history(config, "not-a-shell"), "");
        assert_eq!(list_kept(config)[0].json, record);

        let replay = replay_file(config, ID, "old\nhistory\n").unwrap().unwrap();
        assert_eq!(
            replay,
            dir.join(format!("{ID}.replay.txt"))
                .to_string_lossy()
                .to_string()
        );
        assert_eq!(fs::read_to_string(&replay).unwrap(), "old\nhistory\n");
        assert_eq!(replay_file(config, "not-a-shell", "history").unwrap(), None);
        assert_eq!(replay_file(config, ID, "").unwrap(), None);
        forget_kept(config, ID);
        assert!(!dir.join(format!("{ID}.json")).exists());
        assert!(!dir.join(format!("{ID}.txt")).exists());
        assert!(!dir.join(format!("{ID}.replay.txt")).exists());
    }

    #[test]
    fn a_claude_provider_is_resolved_to_this_machine_on_continue_and_resume() {
        let local = json!({"harness": "claude", "provider": "local", "yolo": true});
        let provider = format!("{}/local.json", crate::store::providers_dir());
        assert_eq!(
            continue_line(Some("claude"), Some(&local), &[]),
            Some(format!(
                "claude --settings {provider} --dangerously-skip-permissions --continue"
            ))
        );
        assert_eq!(
            resume_line("claude", ID, Some(&local), &[]),
            format!("claude --settings {provider} --dangerously-skip-permissions --resume {ID}")
        );
    }
}
