//! Incubator record readers and the inputs index (`src/core/sprout.ts` and
//! `src/core/sproutstore.ts`). Records are returned as JSON values rather
//! than Rust structs so fields added by a newer TypeScript version survive a
//! read unchanged.

use super::{HOSTS, PICK_KINDS};
use crate::jsjson::{self, Unheld};
use crate::pathx::{join, js_cmp, js_squash_ws, js_trim};
use jiff::{tz::TimeZone, Timestamp};
use serde_json::{Map, Value};

const SPROUT_STATUSES: &[&str] = &[
    "queued",
    "clarifying",
    "researching",
    "building",
    "testing",
    "accepting",
    "deploying",
    "approving",
    "live",
    "parked",
    "rejected",
    "handed-off",
    "stopped",
];
const INPUT_KINDS: &[&str] = &[
    "text",
    "audio",
    "image",
    "url",
    "file",
    "transcript",
    "answers",
];
const INPUT_VIA: &[&str] = &["sheet", "cli", "answer", "coordinator"];
const INPUTS_HEAD: &str = "# Inputs\n\nEvery input given for this project, in order. The raw files stay on the canopy backend; this index and its one-line summaries are what is kept here.\n";
const NO_SUMMARY: &str = "not summarized yet";

/// `isSproutId`: the folder name used for one incubator record.
pub fn is_sprout_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 15
        && bytes[..3] == *b"sp_"
        && bytes[3..]
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
}

fn finite_number(v: Option<&Value>) -> bool {
    v.and_then(Value::as_f64).is_some_and(f64::is_finite)
}

fn optional_string(o: &Map<String, Value>, key: &str) -> bool {
    o.get(key).is_none_or(Value::is_string)
}

fn optional_number(o: &Map<String, Value>, key: &str) -> bool {
    !o.contains_key(key) || finite_number(o.get(key))
}

fn is_step_digest(v: &Value) -> bool {
    let Some(o) = v.as_object() else { return false };
    o.get("name").is_some_and(Value::is_string)
        && o.get("status").is_some_and(Value::is_string)
        && finite_number(o.get("tries"))
        && optional_string(o, "reason")
}

fn is_digest(v: &Value) -> bool {
    let Some(o) = v.as_object() else { return false };
    o.get("status").is_some_and(Value::is_string)
        && finite_number(o.get("startedAt"))
        && optional_number(o, "endedAt")
        && optional_string(o, "error")
        && o
            .get("steps")
            .and_then(Value::as_array)
            .is_some_and(|steps| steps.iter().all(is_step_digest))
        // Flow rewinds are opaque to the sprout record reader, as they are
        // to the TypeScript predicate too.
        && o.get("rewinds").is_some_and(Value::is_array)
}

fn is_sprout_flow(v: &Value) -> bool {
    let Some(o) = v.as_object() else { return false };
    o.get("workflow").is_some_and(Value::is_string)
        && o.get("flowId").is_some_and(Value::is_string)
        && optional_string(o, "outcome")
        && o.get("digest").is_none_or(is_digest)
}

fn is_park(v: &Value) -> bool {
    let Some(o) = v.as_object() else { return false };
    finite_number(o.get("at")) && o.get("reason").is_some_and(Value::is_string)
}

fn is_lesson(v: &Value) -> bool {
    let Some(o) = v.as_object() else { return false };
    o.get("key").is_some_and(Value::is_string) && o.get("lesson").is_some_and(Value::is_string)
}

fn is_retro(v: &Value) -> bool {
    let Some(o) = v.as_object() else { return false };
    o.get("for")
        .and_then(Value::as_str)
        .is_some_and(|kind| ["end", "park"].contains(&kind))
        && o.get("state")
            .and_then(Value::as_str)
            .is_some_and(|state| ["due", "running", "done", "failed"].contains(&state))
        && finite_number(o.get("at"))
        && optional_number(o, "endedAt")
        && optional_string(o, "flowId")
        && finite_number(o.get("flowsSeen"))
        && finite_number(o.get("tries"))
        && optional_string(o, "reason")
        && o.get("advice")
            .is_none_or(|advice| advice.as_array().is_some_and(|a| a.iter().all(is_lesson)))
}

fn is_work(v: &Value) -> bool {
    let Some(o) = v.as_object() else { return false };
    if !o.get("from").is_some_and(Value::is_string)
        || !o.get("base").is_some_and(Value::is_string)
        || !finite_number(o.get("at"))
    {
        return false;
    }
    match o.get("kind").and_then(Value::as_str) {
        Some("renovate") => true,
        Some("extend") => {
            o.get("target").is_some_and(Value::is_string)
                && o.get("remote").is_some_and(Value::is_string)
                && o.get("branch").is_some_and(Value::is_string)
        }
        _ => false,
    }
}

fn is_hand_off(v: &Value) -> bool {
    let Some(o) = v.as_object() else { return false };
    ["head", "base", "remote", "branch"]
        .iter()
        .all(|key| o.get(*key).is_some_and(Value::is_string))
        && o.get("commits")
            .and_then(Value::as_array)
            .is_some_and(|commits| {
                commits.iter().all(|commit| {
                    commit.as_object().is_some_and(|c| {
                        c.get("sha").is_some_and(Value::is_string)
                            && c.get("subject").is_some_and(Value::is_string)
                    })
                })
            })
        && o.get("files")
            .and_then(Value::as_array)
            .is_some_and(|files| {
                files.iter().all(|file| {
                    file.as_object()
                        .is_some_and(|f| f.get("path").is_some_and(Value::is_string))
                })
            })
        && o.get("flagged")
            .and_then(Value::as_array)
            .is_some_and(|flagged| flagged.iter().all(Value::is_string))
        && finite_number(o.get("moreCommits"))
        && finite_number(o.get("moreFiles"))
        && finite_number(o.get("at"))
        && o.get("approved").is_none_or(|v| v == &Value::Bool(true))
}

fn is_firebase(v: &Value) -> bool {
    let Some(o) = v.as_object() else { return false };
    o.get("project").is_some_and(Value::is_string)
        && o.get("created").is_none_or(Value::is_boolean)
        && o.get("database").is_none_or(Value::is_boolean)
        && optional_string(o, "app")
        && o.get("env").is_none_or(Value::is_boolean)
}

fn is_pick(v: &Value) -> bool {
    let Some(o) = v.as_object() else { return false };
    o.get("kind")
        .and_then(Value::as_str)
        .is_some_and(|kind| PICK_KINDS.contains(&kind))
        && o.get("host")
            .and_then(Value::as_str)
            .is_some_and(|host| HOSTS.contains(&host))
        && o.get("why").is_some_and(Value::is_string)
        && optional_string(o, "target")
        && optional_string(o, "license")
}

fn is_option(v: &Value) -> bool {
    let Some(o) = v.as_object() else { return false };
    o.get("label").is_some_and(Value::is_string)
        && o.get("description").is_some_and(Value::is_string)
}

fn is_question(v: &Value) -> bool {
    let Some(o) = v.as_object() else { return false };
    o.get("question").is_some_and(Value::is_string)
        && o.get("header").is_some_and(Value::is_string)
        && o.get("options")
            .and_then(Value::as_array)
            .is_some_and(|options| options.iter().all(is_option))
        && o.get("multiSelect").is_some_and(Value::is_boolean)
}

/// `parseSproutRecord`: invalid JSON or a record with a malformed part is
/// `Ok(None)`, while JSON that JavaScript can read but serde cannot hold is
/// `Err(Unheld)`. A valid record is returned exactly as parsed, so fields a
/// newer TypeScript version adds remain available to its caller.
pub fn parse_sprout_record(text: &str) -> Result<Option<Value>, Unheld> {
    let Some(raw) = jsjson::parse(text)? else {
        return Ok(None);
    };
    let Some(o) = raw.as_object() else {
        return Ok(None);
    };

    let valid = o
        .get("id")
        .and_then(Value::as_str)
        .is_some_and(is_sprout_id)
        && o.get("slug").is_some_and(Value::is_string)
        && o.get("title").is_some_and(Value::is_string)
        && o.get("repoId").is_some_and(Value::is_string)
        && o.get("seedPath").is_some_and(Value::is_string)
        && finite_number(o.get("createdAt"))
        && finite_number(o.get("updatedAt"))
        && o.get("status")
            .and_then(Value::as_str)
            .is_some_and(|status| SPROUT_STATUSES.contains(&status))
        && o.get("prepared").is_some_and(Value::is_boolean)
        && o.get("clarified").is_some_and(Value::is_boolean)
        && o.get("reclarify").is_some_and(Value::is_boolean)
        && o.get("spent")
            .and_then(Value::as_object)
            .is_some_and(|spent| {
                finite_number(spent.get("runs")) && finite_number(spent.get("workMs"))
            })
        && o.get("inputs")
            .and_then(Value::as_array)
            .is_some_and(|inputs| inputs.iter().all(|input| input_for_index(input).is_ok()))
        && o.get("flows")
            .and_then(Value::as_array)
            .is_some_and(|flows| flows.iter().all(is_sprout_flow))
        && o.get("questions").is_none_or(|questions| {
            questions
                .as_array()
                .is_some_and(|q| q.iter().all(is_question))
        })
        && optional_number(o, "questionsAt")
        && optional_string(o, "repo")
        && optional_string(o, "parked")
        && optional_string(o, "noteRev")
        && o.get("noteMoved").is_none_or(Value::is_boolean)
        && o.get("pick").is_none_or(is_pick)
        && optional_string(o, "privateRepo")
        && optional_string(o, "vercelProject")
        && optional_string(o, "url")
        && o.get("shipAsked").is_none_or(|asked| {
            asked
                .as_object()
                .is_some_and(|a| optional_string(a, "repo") && optional_string(a, "project"))
        })
        && optional_number(o, "parkedAt")
        && o.get("parks")
            .is_none_or(|parks| parks.as_array().is_some_and(|p| p.iter().all(is_park)))
        && o.get("retro").is_none_or(is_retro)
        && o.get("work").is_none_or(is_work)
        && optional_string(o, "branch")
        && o.get("firebase").is_none_or(is_firebase)
        && o.get("rework").is_none_or(|rework| {
            rework.as_object().is_some_and(|r| {
                r.get("work").is_some_and(is_work) && r.get("head").is_some_and(Value::is_string)
            })
        })
        && o.get("handOff").is_none_or(is_hand_off);

    Ok(if valid { Some(raw) } else { None })
}

fn local_stamp(at: f64) -> Result<String, Unheld> {
    // JavaScript's Date getters return NaN for an invalid Date. The string
    // interpolation and padStart in localStamp preserve those words.
    if !at.is_finite() || at.abs() > 8.64e15 {
        return Ok("NaN-NaN-NaN NaN:NaN".into());
    }
    let timestamp = Timestamp::from_millisecond(at.trunc() as i64).map_err(|_| Unheld)?;
    let local = timestamp.to_zoned_datetime(TimeZone::system());
    let pad2 = |n: i64| format!("{n:02}");
    Ok(format!(
        "{}-{}-{} {}:{}",
        local.year(),
        pad2(i64::from(local.month())),
        pad2(i64::from(local.day())),
        pad2(i64::from(local.hour())),
        pad2(i64::from(local.minute()))
    ))
}

struct IndexEntry<'a> {
    number: f64,
    kind: &'a str,
    name: &'a str,
    label: &'a str,
    at: f64,
    via: &'a str,
    bytes: f64,
    summary: &'a str,
    note: Option<&'a str>,
    from: Option<f64>,
}

fn input_for_index(v: &Value) -> Result<IndexEntry<'_>, Unheld> {
    let Some(o) = v.as_object() else {
        return Err(Unheld);
    };
    let number = o
        .get("n")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .ok_or(Unheld)?;
    let kind = o
        .get("kind")
        .and_then(Value::as_str)
        .filter(|kind| INPUT_KINDS.contains(kind))
        .ok_or(Unheld)?;
    let name = o.get("name").and_then(Value::as_str).ok_or(Unheld)?;
    let label = o.get("label").and_then(Value::as_str).ok_or(Unheld)?;
    o.get("type").and_then(Value::as_str).ok_or(Unheld)?;
    let at = o
        .get("at")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .ok_or(Unheld)?;
    let via = o
        .get("via")
        .and_then(Value::as_str)
        .filter(|via| INPUT_VIA.contains(via))
        .ok_or(Unheld)?;
    let bytes = o
        .get("bytes")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .ok_or(Unheld)?;
    let summary = o.get("summary").and_then(Value::as_str).ok_or(Unheld)?;
    o.get("processed").and_then(Value::as_bool).ok_or(Unheld)?;
    let from = o
        .get("from")
        .map(|from| from.as_f64().filter(|n| n.is_finite()).ok_or(Unheld))
        .transpose()?;
    let note = o
        .get("note")
        .map(|note| note.as_str().ok_or(Unheld))
        .transpose()?;
    Ok(IndexEntry {
        number,
        kind,
        name,
        label,
        at,
        via,
        bytes,
        summary,
        note,
        from,
    })
}

fn size_word(bytes: f64) -> String {
    if bytes < 1024.0 {
        return format!("{} B", crate::js::number_string(bytes));
    }
    if bytes < 1024.0 * 1024.0 {
        return format!(
            "{} KB",
            crate::js::number_string(crate::js::round(bytes / 1024.0))
        );
    }
    format!("{} MB", crate::js::to_fixed(bytes / 1024.0 / 1024.0, 1))
}

fn one_line_held(s: &str, max: usize) -> Result<String, Unheld> {
    jsjson::slice_units(js_trim(&js_squash_ws(s)), max).ok_or(Unheld)
}

/// `inputsIndex`: the checked record entries rendered as the markdown index
/// Clarify reads. Values outside the JSON subset this Rust port can print
/// return `Err(Unheld)`.
pub fn inputs_index(entries: &[Value]) -> Result<String, Unheld> {
    let mut lines = Vec::with_capacity(entries.len());
    for entry in entries {
        let entry = input_for_index(entry)?;
        let shown = if !entry.summary.is_empty() {
            entry.summary
        } else if entry.note.is_some_and(|n| !n.is_empty()) {
            entry.note.unwrap_or("")
        } else {
            NO_SUMMARY
        };
        let mut extra = vec![
            size_word(entry.bytes),
            match entry.via {
                "sheet" => "from the page",
                "cli" => "from the command line",
                "answer" => "an answer in the inbox",
                "coordinator" => "from a coordinator's card",
                _ => return Err(Unheld),
            }
            .to_string(),
            local_stamp(entry.at)?,
        ];
        if let Some(from) = entry.from.filter(|from| *from != 0.0) {
            extra.push(format!(
                "transcript of [{}]",
                crate::js::number_string(from)
            ));
        }
        if entry.kind != "text" && entry.kind != "answers" && entry.label != entry.name {
            let shown_label = one_line_held(entry.label, 200)?;
            if !shown_label.is_empty() {
                extra.push(shown_label);
            }
        }
        lines.push(format!(
            "- [{}] {} {}: {}\n  {}",
            crate::js::number_string(entry.number),
            entry.kind,
            entry.name,
            one_line_held(shown, 200)?,
            extra.join(", ")
        ));
    }
    Ok(format!("{INPUTS_HEAD}\n{}\n", lines.join("\n")))
}

/// `SproutFiles.list()`: records under `<config>/incubator` written for this
/// launch root, in directory-name order. The storage-only `root` field is
/// removed from each returned object; every other field is kept verbatim.
pub fn list_records(config_dir: &str, root: &str) -> Result<Vec<Value>, Unheld> {
    let dir = join(config_dir, "incubator");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Ok(vec![]);
    };
    let mut names: Vec<String> = entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| is_sprout_id(name))
        .collect();
    names.sort_by(|a, b| js_cmp(a, b));

    let mut out = Vec::new();
    for name in names {
        let file = join(&join(&dir, &name), "sprout.json");
        let Ok(text) = jsjson::read_text(&file) else {
            eprintln!("incubator: skipped {name}/sprout.json, which is missing or unreadable");
            continue;
        };
        let Some(mut record) = parse_sprout_record(&text)? else {
            eprintln!("incubator: skipped {name}/sprout.json, which is missing or unreadable");
            continue;
        };
        if record.get("id").and_then(Value::as_str) != Some(name.as_str()) {
            eprintln!("incubator: skipped {name}/sprout.json, which is missing or unreadable");
            continue;
        }
        if record.get("root").and_then(Value::as_str) != Some(root) {
            continue;
        }
        if let Some(o) = record.as_object_mut() {
            o.shift_remove("root");
        }
        out.push(record);
    }
    Ok(out)
}
