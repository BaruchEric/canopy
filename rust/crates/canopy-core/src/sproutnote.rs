//! The vault's view of a sprout (`src/core/sproutnote.ts`): project markdown,
//! daily-note lines and their retry queue, and the note paths and frontmatter
//! markers that keep two backends from overwriting one another.

use crate::js::{
    field, list_at, num_at, number_string, round, slice_units, str_at, template, truthy, truthy_at,
};
use crate::pathx::{JS_S, js_len, js_squash_ws, js_trim, js_ws};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::LazyLock;

/// The events that also put a line in the day's note.
pub const DAILY_EVENTS: &[&str] = &["started", "parked", "live", "rejected", "handed-off"];

/// The maximum number of daily lines kept while the vault is unreachable.
pub const DAILY_OWED_MAX: usize = 20;

/// The maximum length of the retro account in a project note, in UTF-16 units.
pub const RETRO_NOTE_MAX: usize = 4000;

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

fn local_date(at_ms: f64, tz: &TimeZone) -> Option<ZonedDateTime> {
    if !at_ms.is_finite() || at_ms.abs() > 8.64e15 {
        return None;
    }
    let ts = Timestamp::from_millisecond(at_ms.trunc() as i64).ok()?;
    Some(ts.to_zoned_datetime(tz.clone()))
}

fn pad2(n: f64) -> String {
    let text = number_string(n);
    if js_len(&text) < 2 {
        format!("0{text}")
    } else {
        text
    }
}

fn flat(text: &str) -> String {
    js_trim(&js_squash_ws(text)).to_string()
}

/// `ymd(new Date(at))`: the local day a millisecond timestamp falls on,
/// formatted `YYYY-MM-DD`.
pub fn ymd(at_ms: f64) -> String {
    ymd_in(at_ms, &TimeZone::system())
}

/// `ymd` in an explicit timezone, for deterministic tests.
pub fn ymd_in(at_ms: f64, tz: &TimeZone) -> String {
    local_date(at_ms, tz).map_or_else(
        || "NaN-NaN-NaN".into(),
        |z| format!("{}-{:02}-{:02}", z.year(), z.month(), z.day()),
    )
}

/// `sproutNotePath(slug)`.
pub fn sprout_note_path(slug: &str) -> String {
    format!("02 - Dev/incubator/{slug}.md")
}

/// `noteMark(s)`: the current frontmatter marker.
pub fn note_mark(s: &Value) -> String {
    format!("sprout: {}", field(s, "id"))
}

/// The legacy frontmatter markers used before the id marker was added.
pub fn note_legacy(s: &Value) -> Vec<String> {
    note_legacy_in(s, &TimeZone::system())
}

/// Legacy markers with an explicit timezone for deterministic tests.
pub fn note_legacy_in(s: &Value, tz: &TimeZone) -> Vec<String> {
    vec![
        "source: canopy incubator".into(),
        format!("seed: {}", field(s, "repoId")),
        format!(
            "created: {}",
            ymd_in(num_at(s, "createdAt").unwrap_or(f64::NAN), tz)
        ),
    ]
}

/// `noteElsewhere(s)`.
pub fn note_elsewhere(s: &Value) -> String {
    let id = field(s, "id");
    let suffix = crate::js::slice_units(&id, 3, None);
    sprout_note_path(&format!("{}-{suffix}", field(s, "slug")))
}

/// `notePathOf(s)`.
pub fn note_path_of(s: &Value) -> String {
    if truthy_at(s, "noteMoved") {
        note_elsewhere(s)
    } else {
        sprout_note_path(&field(s, "slug"))
    }
}

/// Whether an event belongs in the day's note.
pub fn is_daily_event(event: &str) -> bool {
    DAILY_EVENTS.contains(&event)
}

/// `dailyNotePath(d)`.
pub fn daily_note_path(at_ms: f64) -> String {
    daily_note_path_in(at_ms, &TimeZone::system())
}

/// `dailyNotePath(d)` in an explicit timezone for deterministic tests.
pub fn daily_note_path_in(at_ms: f64, tz: &TimeZone) -> String {
    let Some(z) = local_date(at_ms, tz) else {
        return format!(
            "01 - Daily Notes/{} -  NaN/{}.md",
            pad2(f64::NAN),
            ymd_in(at_ms, tz)
        );
    };
    let month = MONTHS.get(z.month() as usize - 1).copied().unwrap_or("");
    format!(
        "01 - Daily Notes/{} - {} {}/{}.md",
        pad2(f64::from(z.month())),
        month,
        z.year(),
        ymd_in(at_ms, tz)
    )
}

/// `dailyNoteHead(d)`.
pub fn daily_note_head(at_ms: f64) -> String {
    daily_note_head_in(at_ms, &TimeZone::system())
}

/// `dailyNoteHead(d)` in an explicit timezone for deterministic tests.
pub fn daily_note_head_in(at_ms: f64, tz: &TimeZone) -> String {
    let Some(z) = local_date(at_ms, tz) else {
        return [
            "---",
            "status: active",
            "project: personal",
            "type: log",
            &format!("created: {}", ymd_in(at_ms, tz)),
            "---",
            "# ,  NaN",
            "",
            "## Index",
            "",
        ]
        .join("\n");
    };
    let day = z.weekday().to_sunday_zero_offset() as usize;
    let month = MONTHS.get(z.month() as usize - 1).copied().unwrap_or("");
    [
        "---".into(),
        "status: active".into(),
        "project: personal".into(),
        "type: log".into(),
        format!("created: {}", ymd_in(at_ms, tz)),
        "---".into(),
        format!("# {}, {} {}, {}", DAYS[day], month, z.day(), z.year()),
        "".into(),
        "## Index".into(),
        "".into(),
    ]
    .join("\n")
}

fn nullish_field(o: &Value, key: &str, fallback: &str) -> String {
    match o.get(key) {
        None | Some(Value::Null) => fallback.into(),
        Some(value) => template(Some(value)),
    }
}

fn link(s: &Value) -> String {
    let path = note_path_of(s);
    let stem = path.strip_suffix(".md").unwrap_or(&path);
    format!("[[{stem}|{}]]", field(s, "slug"))
}

fn event_word(s: &Value, event: &str) -> String {
    let park_reason = || {
        let reason = flat(str_at(s, "parked").unwrap_or(""));
        if reason.is_empty() {
            "no reason given".into()
        } else {
            reason
        }
    };
    match event {
        "started" => format!("started in canopy's incubator as {}", field(s, "repoId")),
        "parked" => format!("parked: {}", park_reason()),
        "live" => format!(
            "live at {}",
            nullish_field(s, "url", "an address canopy did not keep")
        ),
        "handed-off" => format!(
            "handed off as the branch {}",
            nullish_field(s, "branch", "canopy did not keep")
        ),
        "rejected" => format!("turned down at eval: {}", park_reason()),
        other => other.into(),
    }
}

/// `dailyLine(s, event)`.
pub fn daily_line(s: &Value, event: &str) -> String {
    format!(
        "\n- **incubator: {}** - {}. Note: {}\n",
        field(s, "title"),
        event_word(s, event),
        link(s)
    )
}

/// `takeDaily(v, l)`: take a line unless it is the last one taken for the
/// same day's note, then cap the owed queue at `DAILY_OWED_MAX`.
pub fn take_daily(v: Option<&Value>, l: &Value) -> Option<Value> {
    let last = v
        .and_then(Value::as_object)
        .and_then(|o| o.get("last"))
        .and_then(Value::as_object);
    if last.and_then(|o| o.get("path")) == l.get("path")
        && last.and_then(|o| o.get("line")) == l.get("line")
        && last.is_some()
    {
        return None;
    }

    let mut out = v.and_then(Value::as_object).cloned().unwrap_or_default();
    let mut owed = out
        .get("owed")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    owed.push(l.clone());
    if owed.len() > DAILY_OWED_MAX {
        owed.drain(..owed.len() - DAILY_OWED_MAX);
    }
    let mut last_out = Map::new();
    if let Some(path) = l.get("path") {
        last_out.insert("path".into(), path.clone());
    }
    if let Some(line) = l.get("line") {
        last_out.insert("line".into(), line.clone());
    }
    out.insert("last".into(), Value::Object(last_out));
    out.insert("owed".into(), Value::Array(owed));
    Some(Value::Object(out))
}

fn status_word(status: &str) -> &'static str {
    match status {
        "queued" => "Waiting its turn.",
        "clarifying" => "Clarifying what is wanted.",
        "researching" => "Researching what exists.",
        "building" => "Building.",
        "testing" => "Testing.",
        "accepting" => "Checking the work against the intent.",
        "deploying" => "Deploying.",
        "approving" => "Waiting for the user's yes to push its branch.",
        "live" => "Live.",
        "parked" => "Parked.",
        "rejected" => "Rejected.",
        "handed-off" => "Handed off as a branch.",
        "stopped" => "Stopped by the user.",
        _ => "undefined",
    }
}

fn status_line(s: &Value) -> String {
    let status = field(s, "status");
    if status == "live" && truthy(s.get("url")) {
        return format!("Live at {}.", field(s, "url"));
    }
    if status == "handed-off" && truthy(s.get("branch")) {
        return format!("Handed off as the branch {}.", field(s, "branch"));
    }
    if status == "rejected" {
        let reason = flat(str_at(s, "parked").unwrap_or(""));
        return format!(
            "Turned down at eval: {}",
            if reason.is_empty() {
                "no reason given"
            } else {
                reason.as_str()
            }
        );
    }
    if status == "parked" {
        let reason = flat(str_at(s, "parked").unwrap_or(""));
        return format!(
            "Parked: {}",
            if reason.is_empty() {
                "no reason given"
            } else {
                reason.as_str()
            }
        );
    }
    let n = list_at(s, "questions").len();
    if n > 0 {
        format!(
            "{} {} {} for the user.",
            status_word(&status),
            n,
            if n == 1 {
                "question waits"
            } else {
                "questions wait"
            }
        )
    } else {
        status_word(&status).into()
    }
}

fn where_lines(s: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(pick) = s.get("pick").filter(|value| truthy(Some(value))) {
        lines.push(format!(
            "- Pick: {}, on {}. {}",
            field(pick, "kind"),
            field(pick, "host"),
            flat(str_at(pick, "why").unwrap_or(""))
        ));
    }
    if truthy_at(s, "privateRepo") {
        lines.push(format!(
            "- Repo: https://github.com/{} (private)",
            field(s, "privateRepo")
        ));
    }
    if truthy_at(s, "url") {
        lines.push(format!("- Url: {}", field(s, "url")));
    }
    if let Some(work) = s.get("work").filter(|value| truthy(Some(value))) {
        match str_at(work, "kind") {
            Some("extend") => lines.push(format!(
                "- Extends: {}, {}",
                field(work, "target"),
                field(work, "remote")
            )),
            Some("renovate") => lines.push(format!("- Renovates: {}", field(work, "from"))),
            _ => {}
        }
    }
    if truthy_at(s, "branch") {
        lines.push(format!("- Branch: {}", field(s, "branch")));
    }
    if lines.is_empty() {
        vec![]
    } else {
        let mut out = vec!["## Where it lives".into(), String::new()];
        out.extend(lines);
        out.push(String::new());
        out
    }
}

static RETRO_HEAD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^#{JS_S}+Retro(?-u:\b)[^\n]*(\n+|$)")).unwrap());

fn trim_tail_word(text: &str) -> String {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let byte_at = |index: usize| chars.get(index).map_or(text.len(), |(at, _)| *at);
    let mut end = chars.len();
    while end > 0 && js_ws(chars[end - 1].1) {
        end -= 1;
    }
    if end < chars.len() {
        let mut start = end;
        while start > 0 && js_ws(chars[start - 1].1) {
            start -= 1;
        }
        return text[..byte_at(start)].into();
    }

    let mut word_start = end;
    while word_start > 0 && !js_ws(chars[word_start - 1].1) {
        word_start -= 1;
    }
    let mut whitespace_start = word_start;
    while whitespace_start > 0 && js_ws(chars[whitespace_start - 1].1) {
        whitespace_start -= 1;
    }
    if whitespace_start == word_start {
        text.into()
    } else {
        text[..byte_at(whitespace_start)].into()
    }
}

fn retro_lines(s: &Value, retro: Option<&str>) -> Vec<String> {
    let Some(r) = s.get("retro").and_then(Value::as_object) else {
        return vec![];
    };
    let state = r.get("state").and_then(Value::as_str).unwrap_or("");
    if state != "done" && state != "failed" {
        return vec![];
    }
    if state == "failed" {
        let reason = match r.get("reason") {
            None | Some(Value::Null) => "no reason given".into(),
            Some(value) => template(Some(value)),
        };
        let reason = flat(&reason);
        return vec![
            "## Retro".into(),
            String::new(),
            format!(
                "The retro failed: {}",
                if reason.is_empty() {
                    "no reason given"
                } else {
                    &reason
                }
            ),
            String::new(),
        ];
    }

    let text = RETRO_HEAD.replace(retro.unwrap_or(""), "").into_owned();
    let text = js_trim(&text);
    let clipped = if js_len(text) > RETRO_NOTE_MAX {
        format!(
            "{}…",
            trim_tail_word(&slice_units(text, 0, Some(RETRO_NOTE_MAX)))
        )
    } else {
        text.to_string()
    };
    let advice = r
        .get("advice")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let lessons: Vec<String> = advice
        .iter()
        .map(|a| {
            format!(
                "- {}: {}",
                field(a, "key"),
                flat(str_at(a, "lesson").unwrap_or(""))
            )
        })
        .collect();
    let mut out = vec!["## Retro".into(), String::new()];
    if !clipped.is_empty() {
        out.push(clipped);
        out.push(String::new());
    }
    if lessons.is_empty() {
        out.push("No advice.".into());
    } else {
        out.push("Advice:".into());
        out.push(String::new());
        out.extend(lessons);
    }
    out.push(String::new());
    out
}

fn spent_line(s: &Value) -> String {
    let spent = s.get("spent").unwrap_or(&Value::Null);
    let runs = num_at(spent, "runs").unwrap_or(f64::NAN);
    let minutes = round(num_at(spent, "workMs").unwrap_or(f64::NAN) / 60_000.0);
    format!(
        "{} agent {}, {} {} of agent work.",
        number_string(runs),
        if runs == 1.0 { "run" } else { "runs" },
        number_string(minutes),
        if minutes == 1.0 { "minute" } else { "minutes" }
    )
}

/// `sproutNote(s, intent, retro)`.
pub fn sprout_note(s: &Value, intent: Option<&str>, retro: Option<&str>) -> String {
    sprout_note_in(s, intent, retro, &TimeZone::system())
}

/// `sproutNote` with an explicit timezone for deterministic tests.
pub fn sprout_note_in(
    s: &Value,
    intent: Option<&str>,
    retro: Option<&str>,
    tz: &TimeZone,
) -> String {
    let inputs: Vec<String> = list_at(s, "inputs")
        .iter()
        .map(|e| {
            let summary = str_at(e, "summary")
                .filter(|text| !text.is_empty())
                .or_else(|| str_at(e, "note").filter(|text| !text.is_empty()))
                .unwrap_or("not summarized yet");
            format!(
                "- [{}] {} {}: {}",
                field(e, "n"),
                field(e, "kind"),
                flat(str_at(e, "label").unwrap_or("")),
                flat(summary)
            )
        })
        .collect();
    let stages: Vec<String> = list_at(s, "flows")
        .iter()
        .map(|f| {
            format!(
                "- {}: {}",
                field(f, "workflow"),
                nullish_field(f, "outcome", "running")
            )
        })
        .collect();
    let intent = intent
        .map(js_trim)
        .filter(|text| !text.is_empty())
        .unwrap_or("Clarify has not written the intent yet.");

    let mut out = vec![
        "---".into(),
        "type: project".into(),
        format!("status: {}", field(s, "status")),
        format!(
            "created: {}",
            ymd_in(num_at(s, "createdAt").unwrap_or(f64::NAN), tz)
        ),
        "source: canopy incubator".into(),
        format!("seed: {}", field(s, "repoId")),
        note_mark(s),
        "---".into(),
        format!("# {}", field(s, "title")),
        String::new(),
        status_line(s),
        String::new(),
        "## Intent".into(),
        String::new(),
        intent.into(),
        String::new(),
        "## Inputs".into(),
        String::new(),
    ];
    if inputs.is_empty() {
        out.push("None yet.".into());
    } else {
        out.extend(inputs);
    }
    out.extend([String::new(), "## Stages".into(), String::new()]);
    if stages.is_empty() {
        out.push("None has run yet.".into());
    } else {
        out.extend(stages);
    }
    out.push(String::new());
    out.extend(where_lines(s));
    out.extend([
        "## Spent".into(),
        String::new(),
        spent_line(s),
        String::new(),
    ]);
    out.extend(retro_lines(s, retro));
    out.extend([
        "<!-- canopy rewrites this note at each change; edits here are replaced -->".into(),
        String::new(),
    ]);
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn at_utc() -> f64 {
        jiff::civil::date(2026, 10, 1)
            .at(9, 30, 0, 0)
            .to_zoned_datetime(TimeZone::UTC)
            .unwrap()
            .timestamp()
            .as_millisecond() as f64
    }

    fn sprout(extra: Value) -> Value {
        let day = at_utc();
        let mut base = json!({
            "id": "sp_0123456789ab",
            "slug": "change-counter",
            "title": "Change counter",
            "status": "clarifying",
            "repoId": "_incubator/change-counter",
            "seedPath": "/root/_incubator/change-counter",
            "prepared": true,
            "inputs": [
                {"n": 1, "kind": "text", "name": "001-text.md", "label": "text", "type": "text/markdown", "at": day, "via": "sheet", "bytes": 40, "summary": "count coins at the laundromat", "processed": true},
                {"n": 2, "kind": "audio", "name": "002-voice.webm", "label": "voice.webm", "type": "audio/webm", "at": day, "via": "sheet", "bytes": 9000, "summary": "", "processed": false, "note": "not transcribed: no speech model"}
            ],
            "clarified": false,
            "reclarify": false,
            "flows": [{"workflow": "clarify", "flowId": "abcdef01", "outcome": "done"}],
            "spent": {"runs": 1, "workMs": 180000},
            "createdAt": day,
            "updatedAt": day
        });
        for (k, v) in extra.as_object().unwrap() {
            base[k] = v.clone();
        }
        base
    }

    #[test]
    fn ymd_formats_in_requested_timezone() {
        let la = TimeZone::get("America/Los_Angeles").unwrap();
        // 2026-11-14T03:00:00Z is still 2026-11-13 in Los Angeles
        let at = jiff::civil::date(2026, 11, 14)
            .at(3, 0, 0, 0)
            .to_zoned_datetime(TimeZone::UTC)
            .unwrap()
            .timestamp()
            .as_millisecond() as f64;
        assert_eq!(ymd_in(at, &TimeZone::UTC), "2026-11-14");
        assert_eq!(ymd_in(at, &la), "2026-11-13");
    }

    #[test]
    fn names_and_legacy_markers_follow_the_note_paths_and_local_day() {
        let s = sprout(json!({}));
        assert_eq!(
            sprout_note_path("change-counter"),
            "02 - Dev/incubator/change-counter.md"
        );
        assert_eq!(note_mark(&s), "sprout: sp_0123456789ab");
        assert_eq!(
            note_legacy_in(&s, &TimeZone::UTC),
            vec![
                "source: canopy incubator".to_string(),
                "seed: _incubator/change-counter".to_string(),
                "created: 2026-10-01".to_string()
            ]
        );
        assert_eq!(
            note_elsewhere(&s),
            "02 - Dev/incubator/change-counter-0123456789ab.md"
        );
        assert_eq!(note_path_of(&s), "02 - Dev/incubator/change-counter.md");
        assert_eq!(
            note_path_of(&sprout(json!({"noteMoved": true}))),
            "02 - Dev/incubator/change-counter-0123456789ab.md"
        );
    }

    #[test]
    fn daily_path_head_and_lines_match_the_vault_fixture() {
        let tz = TimeZone::UTC;
        let day = at_utc();
        assert_eq!(
            daily_note_path_in(day, &tz),
            "01 - Daily Notes/10 - October 2026/2026-10-01.md"
        );
        assert_eq!(
            daily_note_head_in(day, &tz),
            "---\nstatus: active\nproject: personal\ntype: log\ncreated: 2026-10-01\n---\n# Thursday, October 1, 2026\n\n## Index\n"
        );
        let s = sprout(json!({}));
        assert_eq!(
            daily_line(&s, "started"),
            "\n- **incubator: Change counter** - started in canopy's incubator as _incubator/change-counter. Note: [[02 - Dev/incubator/change-counter|change-counter]]\n"
        );
        assert_eq!(
            daily_line(
                &sprout(json!({"status": "parked", "parked": "a reason\nwith lines"})),
                "parked"
            ),
            "\n- **incubator: Change counter** - parked: a reason with lines. Note: [[02 - Dev/incubator/change-counter|change-counter]]\n"
        );
        assert!(
            daily_line(
                &sprout(json!({"status": "live", "url": "https://example.test"})),
                "live"
            )
            .contains("live at https://example.test. Note:")
        );
        assert!(
            daily_line(
                &sprout(json!({"status": "rejected", "parked": "already exists"})),
                "rejected"
            )
            .contains("turned down at eval: already exists. Note:")
        );
        let branch = "https://github.com/eric/clms/tree/new/change-counter";
        assert!(daily_line(&sprout(json!({"status": "handed-off", "branch": branch})), "handed-off")
            .contains("handed off as the branch https://github.com/eric/clms/tree/new/change-counter. Note:"));
        assert!(is_daily_event("started"));
        assert!(is_daily_event("parked"));
        assert!(is_daily_event("live"));
        assert!(is_daily_event("rejected"));
        assert!(is_daily_event("handed-off"));
        assert!(!is_daily_event("input"));
    }

    #[test]
    fn daily_queue_skips_the_last_line_and_keeps_only_the_newest_twenty() {
        let line = json!({
            "path": "01 - Daily Notes/10 - October 2026/2026-10-01.md",
            "line": "line",
            "head": "head"
        });
        let first = take_daily(None, &line).unwrap();
        assert_eq!(
            first,
            json!({
                "last": {"path": line["path"], "line": line["line"]},
                "owed": [line]
            })
        );
        assert!(take_daily(Some(&first), &line).is_none());

        let tomorrow = json!({
            "path": "01 - Daily Notes/10 - October 2026/2026-10-02.md",
            "line": "line",
            "head": "head"
        });
        assert_eq!(
            take_daily(Some(&first), &tomorrow).unwrap()["owed"]
                .as_array()
                .unwrap()
                .len(),
            2
        );

        let existing = json!({"noteOwed": true, "extra": "kept", "last": {"path": "old", "line": "old"}, "owed": []});
        let kept = take_daily(Some(&existing), &line).unwrap();
        assert_eq!(kept["noteOwed"], true);
        assert_eq!(kept["extra"], "kept");

        let mut vault = first;
        for i in 0..(DAILY_OWED_MAX + 5) {
            let next = json!({"path": "p", "line": format!("line {i}"), "head": "h"});
            vault = take_daily(Some(&vault), &next).unwrap();
        }
        assert_eq!(vault["owed"].as_array().unwrap().len(), DAILY_OWED_MAX);
        assert_eq!(
            vault["owed"].as_array().unwrap().last().unwrap()["line"],
            "line 24"
        );
    }

    #[test]
    fn project_note_matches_the_typescript_markdown_fixture_byte_for_byte() {
        let expected = "---\n\
type: project\n\
status: clarifying\n\
created: 2026-10-01\n\
source: canopy incubator\n\
seed: _incubator/change-counter\n\
sprout: sp_0123456789ab\n\
---\n\
# Change counter\n\
\n\
Clarifying what is wanted.\n\
\n\
## Intent\n\
\n\
## What the user said\n\
\n\
Count coins.\n\
\n\
## Inputs\n\
\n\
- [1] text text: count coins at the laundromat\n\
- [2] audio voice.webm: not transcribed: no speech model\n\n\
## Stages\n\
\n\
- clarify: done\n\
\n\
## Spent\n\
\n\
1 agent run, 3 minutes of agent work.\n\
\n\
<!-- canopy rewrites this note at each change; edits here are replaced -->\n\
";
        assert_eq!(
            sprout_note_in(
                &sprout(json!({})),
                Some("## What the user said\n\nCount coins."),
                None,
                &TimeZone::UTC
            ),
            expected
        );
    }

    #[test]
    fn note_sections_cover_status_where_retro_and_legacy_safe_text() {
        let s = sprout(json!({
            "status": "live",
            "pick": {"kind": "new", "host": "vercel", "why": "nothing close exists"},
            "privateRepo": "eric/change-counter",
            "url": "https://change-counter.vercel.app",
            "retro": {"for": "end", "state": "done", "at": 1, "endedAt": 2, "flowsSeen": 1, "tries": 1, "advice": [{"key": "clarify-asks-less", "lesson": "Clarify asked\nwhat the brief said."}]}
        }));
        let md = sprout_note_in(
            &s,
            Some("Count coins."),
            Some("# Retro: Change counter\n\nWhat went well: clarify."),
            &TimeZone::UTC,
        );
        assert!(md.contains("Live at https://change-counter.vercel.app.\n"));
        assert!(md.contains("## Where it lives\n\n- Pick: new, on vercel. nothing close exists\n- Repo: https://github.com/eric/change-counter (private)\n- Url: https://change-counter.vercel.app\n"));
        assert!(md.contains("## Retro\n\nWhat went well: clarify.\n\nAdvice:\n\n- clarify-asks-less: Clarify asked what the brief said.\n"));

        let parked =
            sprout(json!({"status": "parked", "parked": "boom\n## not a heading\n- item"}));
        let parked_md = sprout_note_in(&parked, None, None, &TimeZone::UTC);
        assert!(parked_md.contains("Parked: boom ## not a heading - item\n"));
        assert!(!parked_md.contains("\n## not a heading"));
    }

    #[test]
    fn retro_is_omitted_until_done_then_clipped_and_its_failure_is_worded() {
        let base = sprout(json!({}));
        assert!(
            !sprout_note_in(&base, None, Some("# Retro: x\n\nwords"), &TimeZone::UTC)
                .contains("## Retro")
        );
        assert!(!sprout_note_in(
            &sprout(json!({"retro": {"for": "end", "state": "running", "at": 1, "flowsSeen": 1, "tries": 1}})),
            None,
            Some("words"),
            &TimeZone::UTC
        )
        .contains("## Retro"));

        let done = json!({
            "for": "end",
            "state": "done",
            "at": 1,
            "endedAt": 2,
            "flowsSeen": 1,
            "tries": 1,
            "advice": [{"key": "clarify-asks-less", "lesson": "Clarify asked\nwhat the brief said."}]
        });
        let long = format!(
            "# Retro: Change counter\n\nWhat went well: clarify.\n{}",
            "word ".repeat(2000)
        );
        let md = sprout_note_in(
            &sprout(json!({"status": "live", "retro": done.clone()})),
            None,
            Some(&long),
            &TimeZone::UTC,
        );
        assert!(md.contains("## Retro\n\nWhat went well: clarify."));
        assert!(!md.contains("# Retro: Change counter"));
        assert!(md.contains("…"));
        assert!(md.contains("Advice:\n\n- clarify-asks-less: Clarify asked what the brief said."));
        assert!(md[md.find("## Retro").unwrap()..].len() < 4300);

        let failed = sprout_note_in(
            &sprout(json!({
                "retro": {"for": "end", "state": "failed", "at": 1, "flowsSeen": 1, "tries": 1, "reason": "the retro failed: the run failed"}
            })),
            None,
            None,
            &TimeZone::UTC,
        );
        assert!(failed.contains("The retro failed: the retro failed: the run failed"));
        let no_advice = sprout_note_in(
            &sprout(json!({
                "retro": {"for": "end", "state": "done", "at": 1, "flowsSeen": 1, "tries": 1, "advice": []},
                "status": "live"
            })),
            None,
            Some("# Retro\n\nfine"),
            &TimeZone::UTC,
        );
        assert!(no_advice.contains("fine\n\nNo advice."));
    }
}
