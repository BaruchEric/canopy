//! Branch work items (`src/core/work.ts`). What `canopy work` prints and
//! parses is here (the states, an id, the id a run branch carries, where an
//! item came from, a note's minute), and the state an item derives from
//! what the hubs know (`stateOf`), which `GET /api/work` reads, and what the
//! ledger in canopy-server's `work.rs` builds an item from: a minted id, the
//! branch name a run carries, a title, a note added and folded, a run's
//! handoff and the item as markdown. Items are the JSON the TypeScript
//! keeps, so their keys stay in its order.

use crate::js::field;
use serde_json::Value;

/// `WORK_STATES`.
pub const WORK_STATES: &[&str] = &["open", "working", "review", "landed", "dropped"];

/// `[a-z2-7]`, the base32 a work id is written in.
fn base32(c: u8) -> bool {
    c.is_ascii_lowercase() || (b'2'..=b'7').contains(&c)
}

/// `isWorkId()`: `w-` and eight base32 letters.
pub fn is_work_id(v: &str) -> bool {
    v.len() == 10 && v.starts_with("w-") && v.bytes().skip(2).all(base32)
}

/// `workIdOf()`: the id a `run/<id>-<slug>` branch carries.
pub fn work_id_of(branch: Option<&str>) -> Option<String> {
    let rest = branch?.strip_prefix("run/")?;
    let id = rest.get(..10)?;
    let slug = rest.get(10..)?.strip_prefix('-')?;
    let slug_ok = !slug.is_empty()
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    (is_work_id(id) && slug_ok).then(|| id.to_string())
}

/// `fromWord()`: where an item came from, in a few words.
pub fn from_word(from: &Value) -> String {
    match from.get("kind").and_then(Value::as_str) {
        Some("note") => "a note".into(),
        Some("issue") => format!("{} issue {}", field(from, "service"), field(from, "key")),
        Some("coordinator") => format!(
            "coordinator {}, card {}",
            field(from, "run"),
            field(from, "card")
        ),
        Some("trigger") => format!("trigger event {}", field(from, "event")),
        // the switch hands the object back, which a template prints so
        _ => "[object Object]".into(),
    }
}

/// `noteStamp()`: a note's minute in UTC, `2026-11-27 18:05`.
pub fn note_stamp(at: f64) -> String {
    let ms = at as i64;
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let in_day = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        in_day / 3600,
        in_day % 3600 / 60
    )
}

/// The proleptic Gregorian date of a day count from 1970-01-01 (Howard
/// Hinnant's days_from_civil, run backwards).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// What a branch of a work item is now, as the hubs know it (`WorkFacts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchFact {
    /// the landing record's state
    pub state: String,
    /// its queue entry's state
    pub land: Option<String>,
    /// its PR's status
    pub pr: Option<String>,
}

/// What the server knows of an item's runs and branches.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkFacts {
    pub active: bool,
    pub branches: Vec<BranchFact>,
}

/// `stateOf()`: the state from the item's open or closed mark and the facts.
pub fn state_of<'a>(state: &'a str, closed: bool, facts: &WorkFacts) -> &'a str {
    if closed {
        return state;
    }
    let b = &facts.branches;
    if b.iter()
        .any(|x| x.land.as_deref() == Some("landed") || x.pr.as_deref() == Some("merged"))
    {
        return "landed";
    }
    if facts.active || b.iter().any(|x| x.state == "working") {
        return "working";
    }
    if b.iter().any(|x| {
        x.state == "ready"
            || x.state == "stopped"
            || x.land.is_some()
            || x.pr.as_deref() == Some("open")
    }) {
        return "review";
    }
    "open"
}

/// `WORK_TRAILER`: the commit trailer that ties a commit to its item.
pub const WORK_TRAILER: &str = "Canopy-Work";
/// how much of an item's notes a later run on its branch is handed
pub const HANDOFF_CHARS: usize = 3000;
/// the line that opens the fenced notes in a later run's message
pub const HANDOFF_LEAD: &str = "What the last hands left on this work:";
/// the heading an agent leaves its handoff under
pub const HANDOFF_HEADING: &str = "## Handoff";

/// `trailerLine()`: `Canopy-Work: <id>`.
pub fn trailer_line(id: &str) -> String {
    format!("{WORK_TRAILER}: {id}")
}

/// The last whole work-id trailer in a commit message.
pub fn trailer_of(message: &str) -> Option<&str> {
    message.lines().rev().find_map(|line| {
        let id = line.strip_prefix(WORK_TRAILER)?.strip_prefix(": ")?;
        is_work_id(id).then_some(id)
    })
}

/// `WorkNote`: one dated line on an item.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkNote {
    /// unix ms
    pub at: f64,
    pub by: String,
    pub text: String,
}

/// `oneLine`: a note's lines joined by single spaces, trimmed.
fn one_line(text: &str) -> String {
    static BREAK: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        let s = crate::pathx::JS_S;
        regex::Regex::new(&format!(r"{s}*\n{s}*")).unwrap()
    });
    crate::pathx::js_trim(&BREAK.replace_all(text, " ")).to_string()
}

/// `handoffFence()`: an item's notes fenced as data for a later run's
/// message, newest kept when they run past `HANDOFF_CHARS`. "" with none.
pub fn handoff_fence(notes: &[WorkNote]) -> String {
    if notes.is_empty() {
        return String::new();
    }
    let mut body = notes
        .iter()
        .map(|n| format!("{} {}: {}", note_stamp(n.at), n.by, one_line(&n.text)))
        .collect::<Vec<_>>()
        .join("\n");
    let units: Vec<u16> = body.encode_utf16().collect();
    if units.len() > HANDOFF_CHARS {
        let tail = &units[units.len() - HANDOFF_CHARS..];
        body = format!("…{}", String::from_utf16_lossy(tail));
    }
    format!("{HANDOFF_LEAD}\n<<<\n{body}\n>>>")
}

/// `NOTE_CHARS`: a note's length at most, in UTF-16 units.
pub const NOTE_CHARS: usize = 600;
/// `NOTES_MAX`: past this many notes the oldest fold into one.
pub const NOTES_MAX: usize = 40;
/// `TITLE_CHARS`: a title's length at most.
pub const TITLE_CHARS: usize = 120;

const BASE32: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";

/// `mintId()` over five given bytes.
pub fn mint_id_from(bytes: [u8; 5]) -> String {
    let mut encoded = String::from("w-");
    for i in 0..8 {
        let bit = i * 5;
        let byte = bit / 8;
        let offset = bit % 8;
        let hi = u32::from(bytes.get(byte).copied().unwrap_or(0));
        let lo = u32::from(bytes.get(byte + 1).copied().unwrap_or(0));
        let window = (hi << 8) | lo;
        encoded.push(BASE32[((window >> (11 - offset)) & 31) as usize] as char);
    }
    encoded
}

/// `mintId()`: `w-` and eight base32 letters from 40 random bits.
pub fn mint_id() -> String {
    let u = crate::js::random_uuid().replace('-', "");
    let mut b = [0u8; 5];
    for (i, x) in b.iter_mut().enumerate() {
        *x = u8::from_str_radix(&u[i * 2..i * 2 + 2], 16).unwrap_or(0);
    }
    mint_id_from(b)
}

/// `branchSlug()`: a branch name's middle from the run's note: lower case
/// words joined by dashes, at most 32 characters, "run" when nothing is left.
pub fn branch_slug(note: &str) -> String {
    let lower = note.to_lowercase();
    let mut s = String::new();
    let mut gap = false;
    for c in lower.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if gap {
                s.push('-');
                gap = false;
            }
            s.push(c);
        } else {
            gap = true;
        }
    }
    if gap {
        s.push('-');
    }
    let s = s.trim_matches('-');
    let cut: String = s.chars().take(32).collect();
    let cut = cut.trim_end_matches('-');
    if cut.is_empty() {
        "run".into()
    } else {
        cut.into()
    }
}

/// `workBranchName()`: `run/<id>-<slug>`.
pub fn work_branch_name(id: &str, note: &str) -> String {
    format!("run/{id}-{}", branch_slug(note))
}

/// `titleOf()`: the note's first line with words in it, whitespace folded
/// and cut to `TITLE_CHARS`; "untitled work" when there is none.
pub fn title_of(note: &str) -> String {
    static WS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(&format!("{}+", crate::pathx::JS_S)).unwrap()
    });
    let first = note
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .find(|l| !crate::pathx::js_trim(l).is_empty());
    let Some(first) = first else {
        return "untitled work".into();
    };
    let folded = WS.replace_all(crate::pathx::js_trim(first), " ");
    let cut = crate::js::slice_units(&folded, 0, Some(TITLE_CHARS));
    if cut.is_empty() {
        "untitled work".into()
    } else {
        cut
    }
}

/// `addNote()`: a note trimmed and cut to `NOTE_CHARS` appended, the oldest
/// folded into one "earlier:" line once there are more than `NOTES_MAX`;
/// an empty one is not added. Notes are `{at, by, text}` objects.
pub fn add_note(notes: &[Value], at: f64, by: &str, text: &str) -> Vec<Value> {
    let text = crate::js::slice_units(crate::pathx::js_trim(text), 0, Some(NOTE_CHARS));
    if text.is_empty() {
        return notes.to_vec();
    }
    let mut appended = notes.to_vec();
    appended.push(serde_json::json!({ "at": crate::js::num(at), "by": by, "text": text }));
    if appended.len() <= NOTES_MAX {
        return appended;
    }
    let fold = appended.len() - NOTES_MAX + 1;
    let retained = appended.split_off(fold);
    let earlier = appended
        .iter()
        .map(|n| {
            let t = field(n, "text");
            let t = t.strip_prefix("earlier: ").unwrap_or(&t).to_string();
            crate::js::slice_units(&t, 0, Some(80))
        })
        .collect::<Vec<_>>()
        .join(" · ");
    let last_at = appended
        .last()
        .and_then(|n| n.get("at"))
        .cloned()
        .unwrap_or(Value::Null);
    let folded = serde_json::json!({
        "at": last_at,
        "by": "canopy",
        "text": crate::js::slice_units(&format!("earlier: {earlier}"), 0, Some(NOTE_CHARS)),
    });
    let mut out = vec![folded];
    out.extend(retained);
    out
}

/// `handoffOf()`: the text under the last `## Handoff` heading of a run's
/// closing message, at any level and in any case, up to the next heading at
/// its level or above, cut to `NOTE_CHARS`; None without the heading or with
/// nothing under it.
pub fn handoff_of(text: &str) -> Option<String> {
    static HEAD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        let s = crate::pathx::JS_S;
        regex::Regex::new(&format!("^(#{{1,6}}){s}*(?i:handoff){s}*$")).unwrap()
    });
    static ANY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        let s = crate::pathx::JS_S;
        regex::Regex::new(&format!("^(#{{1,6}}){s}+[^\\s\\x{{FEFF}}]")).unwrap()
    });
    let lines: Vec<&str> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let mut start = None;
    let mut level = 0;
    for (i, l) in lines.iter().enumerate() {
        if let Some(m) = HEAD.captures(l) {
            start = Some(i);
            level = m[1].len();
        }
    }
    let start = start?;
    let mut under = vec![];
    for l in &lines[start + 1..] {
        if let Some(m) = ANY.captures(l)
            && m[1].len() <= level
        {
            break;
        }
        under.push(*l);
    }
    let joined = under.join("\n");
    let out = crate::js::slice_units(crate::pathx::js_trim(&joined), 0, Some(NOTE_CHARS));
    (!out.is_empty()).then_some(out)
}

/// `exportMarkdown()`: an item as markdown for FEATURES.md or an issue: the
/// title, its facts and links as a list, the notes dated, the trailer last.
pub fn export_markdown(item: &Value) -> String {
    let from_v = item.get("from").cloned().unwrap_or(Value::Null);
    let link = from_v
        .get("link")
        .and_then(Value::as_str)
        .filter(|l| !l.is_empty());
    let from = match link {
        Some(l) if from_v.get("kind").and_then(Value::as_str) == Some("issue") => {
            format!("[{}]({l})", from_word(&from_v))
        }
        _ => from_word(&from_v),
    };
    let strs = |k: &str| -> Vec<String> {
        item.get(k)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default()
    };
    let num = |k: &str| item.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let state = field(item, "state");
    let reason = item
        .get("reason")
        .and_then(Value::as_str)
        .filter(|r| !r.is_empty());
    let mut facts = vec![
        format!("id: {}", field(item, "id")),
        format!(
            "state: {state}{}",
            match reason {
                Some(r) if state == "dropped" => format!(" ({})", one_line(r)),
                _ => String::new(),
            }
        ),
        format!("repos: {}", {
            let r = strs("repos").join(", ");
            if r.is_empty() { "none".to_string() } else { r }
        }),
        format!("from: {from}"),
        format!("opened: {}", note_stamp(num("createdAt"))),
    ];
    if let Some(c) = item.get("closedAt").and_then(Value::as_f64) {
        facts.push(format!("closed: {}", note_stamp(c)));
    }
    for (k, word) in [("branches", "branches"), ("runs", "runs")] {
        let l = strs(k);
        if !l.is_empty() {
            facts.push(format!("{word}: {}", l.join(", ")));
        }
    }
    let prs: Vec<String> = item
        .get("prs")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|p| {
                    format!(
                        "[#{}]({})",
                        crate::js::template(p.get("number")),
                        field(p, "url")
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    if !prs.is_empty() {
        facts.push(format!("PRs: {}", prs.join(", ")));
    }
    let events = strs("events");
    if !events.is_empty() {
        facts.push(format!("events: {}", events.join(", ")));
    }
    let notes: Vec<String> = match item.get("notes").and_then(Value::as_array) {
        Some(a) if !a.is_empty() => a
            .iter()
            .map(|n| {
                format!(
                    "- {} {}: {}",
                    note_stamp(n.get("at").and_then(Value::as_f64).unwrap_or(0.0)),
                    field(n, "by"),
                    one_line(&field(n, "text"))
                )
            })
            .collect(),
        _ => vec!["(none yet)".into()],
    };
    let mut out = vec![format!("# {}", field(item, "title")), String::new()];
    out.extend(facts.iter().map(|f| format!("- {f}")));
    out.extend([String::new(), "## Notes".into(), String::new()]);
    out.extend(notes);
    out.extend([
        String::new(),
        trailer_line(&field(item, "id")),
        String::new(),
    ]);
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mint_id_is_w_and_eight_base32_characters_from_40_random_bits() {
        assert_eq!(mint_id_from([0, 0, 0, 0, 0]), "w-aaaaaaaa");
        assert_eq!(mint_id_from([255, 255, 255, 255, 255]), "w-77777777");
        let a = mint_id();
        assert!(is_work_id(&a));
        assert_ne!(mint_id(), a);
        assert!(is_work_id("w-test2345"));
        assert!(!is_work_id("w-test1234"));
        assert!(!is_work_id("W-TEST2345"));
        assert!(!is_work_id("w-test234"));
    }

    #[test]
    fn run_id_slug_and_the_id_read_back_off_it() {
        assert_eq!(
            branch_slug("Fix the README's typo!"),
            "fix-the-readme-s-typo"
        );
        assert_eq!(branch_slug("   "), "run");
        assert_eq!(branch_slug(&"a".repeat(50)).len(), 32);
        assert_eq!(
            work_branch_name("w-test2345", "add a test"),
            "run/w-test2345-add-a-test"
        );
        assert_eq!(
            work_id_of(Some("run/w-test2345-add-a-test")).as_deref(),
            Some("w-test2345")
        );
        assert_eq!(
            work_id_of(Some("run/w-test2345-run")).as_deref(),
            Some("w-test2345")
        );
        assert_eq!(work_id_of(Some("run/add-a-test-ab12cd34")), None);
        assert_eq!(work_id_of(Some("run/w-test1234-x")), None);
    }

    #[test]
    fn title_of_is_the_notes_first_line_folded_and_cut() {
        assert_eq!(title_of("\n\n  Add   a test\nmore\n"), "Add a test");
        assert_eq!(title_of(&"x".repeat(200)).len(), 120);
        assert_eq!(title_of("   "), "untitled work");
        assert_eq!(
            title_of("GitHub issue #12: Login redirect loops\nWork from this issue."),
            "GitHub issue #12: Login redirect loops"
        );
    }

    fn note(i: f64, text: &str) -> Value {
        json!({ "at": num_of(i), "by": "canopy", "text": text })
    }

    fn num_of(i: f64) -> Value {
        crate::js::num(i)
    }

    #[test]
    fn appends_trims_and_cuts_to_note_chars_an_empty_line_is_not_added() {
        let long = format!("  {}  ", "x".repeat(700));
        let out = add_note(&[note(1.0, "n1")], 2.0, "canopy", &long);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1]["at"], json!(2));
        assert_eq!(field(&out[1], "text").len(), NOTE_CHARS);
        assert_eq!(add_note(&out, 3.0, "canopy", "   "), out);
    }

    #[test]
    fn past_notes_max_the_oldest_fold_into_one_earlier_line_and_fold_again() {
        let mut notes: Vec<Value> = vec![];
        for i in 1..=NOTES_MAX + 1 {
            notes = add_note(&notes, i as f64, "canopy", &format!("n{i}"));
        }
        assert_eq!(notes.len(), NOTES_MAX);
        assert_eq!(
            notes[0],
            json!({ "at": 2, "by": "canopy", "text": "earlier: n1 · n2" })
        );
        assert_eq!(field(&notes[1], "text"), "n3");
        let i = NOTES_MAX + 2;
        notes = add_note(&notes, i as f64, "canopy", &format!("n{i}"));
        assert_eq!(notes.len(), NOTES_MAX);
        assert_eq!(
            notes[0],
            json!({ "at": 3, "by": "canopy", "text": "earlier: n1 · n2 · n3" })
        );
        assert_eq!(field(notes.last().unwrap(), "text"), format!("n{i}"));
    }

    #[test]
    fn a_folded_line_stays_within_note_chars() {
        let mut notes: Vec<Value> = vec![];
        for i in 1..=NOTES_MAX + 1 {
            notes = add_note(&notes, i as f64, "canopy", &"y".repeat(NOTE_CHARS));
        }
        let first = field(&notes[0], "text");
        assert!(first.encode_utf16().count() <= NOTE_CHARS);
        assert!(first.starts_with("earlier: "));
    }

    #[test]
    fn handoff_the_text_under_the_heading_trimmed_and_cut() {
        assert_eq!(
            handoff_of("Done. The tests pass.\n\n## Handoff\n\nThe types test is flaky on Linux; rerun it once before blaming the change.\n").as_deref(),
            Some("The types test is flaky on Linux; rerun it once before blaming the change.")
        );
        assert_eq!(
            handoff_of("## Handoff\nline one\nline two").as_deref(),
            Some("line one\nline two")
        );
        assert_eq!(
            handoff_of(&format!("## Handoff\n{}", "x".repeat(700))).map(|t| t.len()),
            Some(NOTE_CHARS)
        );
    }

    #[test]
    fn handoff_the_headings_level_and_case_do_not_matter_and_the_last_one_wins() {
        assert_eq!(
            handoff_of("### handoff\nlower and deeper").as_deref(),
            Some("lower and deeper")
        );
        assert_eq!(handoff_of("Handoff\nno heading mark"), None);
        assert_eq!(
            handoff_of("## Handoff\nfirst\n\n## Handoff\nsecond").as_deref(),
            Some("second")
        );
    }

    #[test]
    fn handoff_text_after_it_under_a_heading_of_its_own_level_or_above_is_not_the_handoff() {
        assert_eq!(
            handoff_of("## Handoff\nleave this\n\n## Next steps\nnot this").as_deref(),
            Some("leave this")
        );
        assert_eq!(
            handoff_of("## Handoff\nleave this\n\n### Detail\nand this too").as_deref(),
            Some("leave this\n\n### Detail\nand this too")
        );
    }

    #[test]
    fn handoff_nothing_without_the_heading_or_with_nothing_under_it() {
        assert_eq!(handoff_of("Done. The tests pass."), None);
        assert_eq!(handoff_of("## Handoff\n\n   \n"), None);
        assert_eq!(handoff_of(""), None);
    }

    fn export_item() -> Value {
        json!({
            "id": "w-test2345", "title": "Add a test", "repos": ["dev-tools/canopy"], "state": "review",
            "from": { "kind": "issue", "service": "github", "key": "o/r#12", "link": "https://github.com/o/r/issues/12" },
            "runs": ["r1", "fix1"], "branches": ["b1"], "prs": [{ "number": 7, "url": "https://github.com/o/r/pull/7" }],
            "events": ["e1"],
            "notes": [
                { "at": 1_793_008_800_000_i64, "by": "canopy", "text": "branch ready, lands on its own" },
                { "at": 1_793_009_100_000_i64, "by": "agent", "text": "the lockfile moved; rerun install" }
            ],
            "createdAt": 1_793_005_200_000_i64, "updatedAt": 1_793_009_100_000_i64
        })
    }

    #[test]
    fn export_title_state_links_and_the_notes_as_a_dated_list_with_the_trailer_last() {
        assert_eq!(
            export_markdown(&export_item()),
            [
                "# Add a test",
                "",
                "- id: w-test2345",
                "- state: review",
                "- repos: dev-tools/canopy",
                "- from: [github issue o/r#12](https://github.com/o/r/issues/12)",
                "- opened: 2026-10-26 09:00",
                "- branches: b1",
                "- runs: r1, fix1",
                "- PRs: [#7](https://github.com/o/r/pull/7)",
                "- events: e1",
                "",
                "## Notes",
                "",
                "- 2026-10-26 10:00 canopy: branch ready, lands on its own",
                "- 2026-10-26 10:05 agent: the lockfile moved; rerun install",
                "",
                "Canopy-Work: w-test2345",
                "",
            ]
            .join("\n")
        );
    }

    #[test]
    fn export_a_closed_item_says_when_and_why_an_empty_item_says_so() {
        let mut i = export_item();
        for (k, v) in [
            ("state", json!("dropped")),
            ("closedAt", json!(1_793_088_000_000_i64)),
            ("reason", json!("not worth it")),
            ("from", json!({ "kind": "note" })),
            ("runs", json!([])),
            ("branches", json!([])),
            ("prs", json!([])),
            ("events", json!([])),
            ("notes", json!([])),
        ] {
            i[k] = v;
        }
        let dropped = export_markdown(&i);
        assert!(dropped.contains("- state: dropped (not worth it)\n"));
        assert!(dropped.contains("- closed: 2026-10-27 08:00\n"));
        assert!(dropped.contains("- from: a note\n"));
        assert!(!dropped.contains("- branches:"));
        assert!(dropped.contains("## Notes\n\n(none yet)\n"));
    }

    #[test]
    fn ids_and_the_id_a_branch_carries() {
        assert!(is_work_id("w-abcdefg2"));
        assert!(!is_work_id("w-abcdefg1"));
        assert!(!is_work_id("w-abcdefgh2"));
        assert_eq!(
            work_id_of(Some("run/w-abcdefg2-fix-it")).as_deref(),
            Some("w-abcdefg2")
        );
        assert_eq!(work_id_of(Some("run/w-abcdefg2-")), None);
        assert_eq!(work_id_of(Some("run/w-abcdefg2-Fix")), None);
        assert_eq!(work_id_of(Some("main")), None);
        assert_eq!(work_id_of(None), None);
    }

    #[test]
    fn last_whole_work_trailer_accepts_lf_and_crlf() {
        let message =
            "subject\r\n\r\nCanopy-Work: w-test2345\r\nCanopy-Work: w-other234\r\nOther: value\r\n";
        assert_eq!(trailer_of(message), Some("w-other234"));
        assert_eq!(trailer_of(&trailer_line("w-test2345")), Some("w-test2345"));
        assert_eq!(
            trailer_of("Canopy-Work: w-test2345\nCanopy-Work: nope"),
            Some("w-test2345")
        );
        for message in [
            "subject",
            "see Canopy-Work: w-test2345",
            "Canopy-Work: w-test2345 ",
            "Canopy-Work: w-test2345\r",
        ] {
            assert_eq!(trailer_of(message), None);
        }
    }

    #[test]
    fn where_an_item_came_from() {
        assert_eq!(from_word(&json!({"kind": "note"})), "a note");
        assert_eq!(
            from_word(&json!({"kind": "issue", "service": "github", "key": "a/b#3"})),
            "github issue a/b#3"
        );
        assert_eq!(
            from_word(&json!({"kind": "coordinator", "run": "r1", "card": "c2"})),
            "coordinator r1, card c2"
        );
        assert_eq!(
            from_word(&json!({"kind": "trigger", "event": "e1"})),
            "trigger event e1"
        );
    }

    #[test]
    fn a_note_is_stamped_to_the_minute_in_utc() {
        assert_eq!(note_stamp(1_764_300_000_000.0), "2025-11-28 03:20");
        assert_eq!(note_stamp(0.0), "1970-01-01 00:00");
        assert_eq!(note_stamp(951_782_400_000.0), "2000-02-29 00:00");
    }

    fn fact(state: &str, land: Option<&str>, pr: Option<&str>) -> BranchFact {
        BranchFact {
            state: state.into(),
            land: land.map(Into::into),
            pr: pr.map(Into::into),
        }
    }

    #[test]
    fn state_of_derived_from_the_runs_and_branches_in_order() {
        let f = |active: bool, branches: Vec<BranchFact>| WorkFacts { active, branches };
        assert_eq!(state_of("open", false, &f(false, vec![])), "open");
        assert_eq!(state_of("open", false, &f(true, vec![])), "working");
        assert_eq!(
            state_of("open", false, &f(false, vec![fact("working", None, None)])),
            "working"
        );
        assert_eq!(
            state_of("open", false, &f(false, vec![fact("ready", None, None)])),
            "review"
        );
        assert_eq!(
            state_of(
                "open",
                false,
                &f(false, vec![fact("ready", Some("red"), None)])
            ),
            "review"
        );
        assert_eq!(
            state_of("open", false, &f(false, vec![fact("stopped", None, None)])),
            "review"
        );
        assert_eq!(
            state_of(
                "open",
                false,
                &f(false, vec![fact("ready", None, Some("open"))])
            ),
            "review"
        );
        assert_eq!(
            state_of(
                "open",
                false,
                &f(
                    false,
                    vec![fact("nothing", None, None), fact("uncommitted", None, None)]
                )
            ),
            "open"
        );
        assert_eq!(
            state_of(
                "open",
                false,
                &f(false, vec![fact("ready", Some("landed"), None)])
            ),
            "landed"
        );
        assert_eq!(
            state_of(
                "open",
                false,
                &f(false, vec![fact("ready", None, Some("merged"))])
            ),
            "landed"
        );
        // a run going beats a sent-back branch: the fix is on its way
        assert_eq!(
            state_of(
                "open",
                false,
                &f(true, vec![fact("ready", Some("conflict"), None)])
            ),
            "working"
        );
    }

    #[test]
    fn state_of_a_closed_item_keeps_its_state_whatever_the_facts_say() {
        let busy = WorkFacts {
            active: true,
            branches: vec![fact("working", None, None)],
        };
        assert_eq!(state_of("dropped", true, &busy), "dropped");
        assert_eq!(state_of("landed", true, &WorkFacts::default()), "landed");
    }
}
