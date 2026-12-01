//! Incubator record readers and the inputs index (`src/core/sprout.ts` and
//! `src/core/sproutstore.ts`). Records are returned as JSON values rather
//! than Rust structs so fields added by a newer TypeScript version survive a
//! read unchanged.

use super::{HOSTS, PICK_KINDS};
use crate::jsjson::{self, Unheld};
use crate::pathx::{join, js_cmp, js_squash_ws, js_trim};
use jiff::{Timestamp, tz::TimeZone};
use serde_json::{Map, Value};
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::SystemTime;
use tokio::runtime::Handle;
use tokio::sync::oneshot;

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
pub(super) const NO_SUMMARY: &str = "not summarized yet";
pub const DISMISSED_DIR: &str = ".dismissed";

static TEMP_FILES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn next_temp(name: &str, dir: &str) -> String {
    let n = TEMP_FILES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    join(
        dir,
        &format!(".{name}.{}.{}.tmp", std::process::id(), n + 1),
    )
}

fn bun_io(e: std::io::Error, syscall: &str, path: &str) -> String {
    crate::fserr::bun_message(&e, syscall, path)
}

fn mkdir_private(path: &str) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;

    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|e| bun_io(e, "mkdir", path))
}

fn write_private(path: &str, data: &[u8], exclusive: bool) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    let mut options = std::fs::OpenOptions::new();
    options.write(true).mode(0o600);
    if exclusive {
        options.create_new(true);
    } else {
        options.create(true).truncate(true);
    }
    let mut file = options.open(path).map_err(|e| bun_io(e, "open", path))?;
    file.write_all(data).map_err(|e| bun_io(e, "write", path))
}

fn write_atomic(path: &str, data: &[u8], temp_name: &str) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    let parent = std::path::Path::new(path)
        .parent()
        .and_then(|p| p.to_str())
        .unwrap_or("");
    mkdir_private(parent)?;
    let temp = next_temp(temp_name, parent);
    let result = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
            .map_err(|e| bun_io(e, "open", &temp))?;
        file.write_all(data)
            .map_err(|e| bun_io(e, "write", &temp))?;
        std::fs::rename(&temp, path).map_err(|e| crate::fserr::bun_rename_message(&e, &temp, path))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

fn valid_input_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn invalid_sprout(id: &str) -> String {
    format!("not a sprout id: {id}")
}

fn invalid_input(name: &str) -> String {
    format!("not an input name: {name}")
}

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

pub(super) fn local_stamp(at: f64) -> Result<String, Unheld> {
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
    SproutFiles::new(root, &join(config_dir, "incubator")).list()
}

fn record_text(record: &Value, root: &str) -> String {
    let mut file = record.as_object().cloned().unwrap_or_default();
    file.insert("root".into(), Value::String(root.into()));
    format!("{}\n", jsjson::stringify_pretty(&Value::Object(file)))
}

fn write_record(dir: &str, id: &str, text: &str) -> Result<(), String> {
    if !is_sprout_id(id) {
        return Err(invalid_sprout(id));
    }
    let home = join(dir, id);
    mkdir_private(&home)?;
    let path = join(&home, "sprout.json");
    write_atomic(&path, text.as_bytes(), "sprout")
}

struct PendingSave {
    text: String,
    done: oneshot::Sender<Result<(), String>>,
}

#[derive(Default)]
struct SaveQueue {
    pending: HashMap<String, VecDeque<PendingSave>>,
    writing: std::collections::HashSet<String>,
}

/// The result of one `SproutFiles::save`. The write is queued when `save` is
/// called, rather than when this future is first polled, like the TypeScript
/// method's Promise chain.
pub struct Save {
    rx: oneshot::Receiver<Result<(), String>>,
}

impl Future for Save {
    type Output = Result<(), String>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        Pin::new(&mut this.rx)
            .poll(cx)
            .map(|result| result.unwrap_or_else(|_| Err("sprout save worker stopped".into())))
    }
}

/// The incubator's files under `<config>/incubator`: one folder per sprout,
/// with the raw inputs kept out of the seed. Records and answer files are
/// written with the same JSON formatting, modes and trailing newline as the
/// TypeScript store.
#[derive(Clone)]
pub struct SproutFiles {
    root: String,
    dir: String,
    queue: Arc<Mutex<SaveQueue>>,
    runtime: Option<Handle>,
}

impl SproutFiles {
    /// `root` is the launch root all records in this store are written for;
    /// `dir` is normally `config_dir/incubator`.
    pub fn new(root: &str, dir: &str) -> Self {
        Self {
            root: root.into(),
            dir: dir.into(),
            queue: Arc::default(),
            runtime: Handle::try_current().ok(),
        }
    }

    fn home(&self, id: &str) -> Result<String, String> {
        if !is_sprout_id(id) {
            return Err(invalid_sprout(id));
        }
        Ok(join(&self.dir, id))
    }

    /// The records directory's path for a sprout's raw inputs.
    pub fn inputs_dir(&self, id: &str) -> Result<String, String> {
        Ok(join(&self.home(id)?, "inputs"))
    }

    fn input(&self, id: &str, name: &str) -> Result<String, String> {
        if !valid_input_name(name) {
            return Err(invalid_input(name));
        }
        Ok(join(&self.inputs_dir(id)?, name))
    }

    /// This root's records, in directory-name order. Foreign and rootless
    /// records stay on disk, and the storage-only `root` field is removed
    /// from records returned to the incubator.
    pub fn list(&self) -> Result<Vec<Value>, Unheld> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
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
            let file = join(&join(&self.dir, &name), "sprout.json");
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
            if record.get("root").and_then(Value::as_str) != Some(self.root.as_str()) {
                continue;
            }
            if let Some(o) = record.as_object_mut() {
                o.shift_remove("root");
            }
            out.push(record);
        }
        Ok(out)
    }

    /// Queue one complete record write. Saves for one id run in call order;
    /// a failed save does not prevent the next queued save from landing.
    pub fn save(&self, record: &Value) -> Save {
        let id = record
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("undefined")
            .to_string();
        let text = record_text(record, &self.root);
        let (done, rx) = oneshot::channel();
        let start = {
            let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            queue
                .pending
                .entry(id.clone())
                .or_default()
                .push_back(PendingSave { text, done });
            queue.writing.insert(id.clone())
        };
        if start {
            self.start_drain(id);
        }
        Save { rx }
    }

    fn take_next(&self, id: &str) -> Option<PendingSave> {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        let next = queue.pending.get_mut(id).and_then(VecDeque::pop_front);
        if queue.pending.get(id).is_some_and(VecDeque::is_empty) {
            queue.pending.remove(id);
        }
        if next.is_none() {
            queue.writing.remove(id);
        }
        next
    }

    fn start_drain(&self, id: String) {
        if let Some(runtime) = &self.runtime {
            let me = self.clone();
            runtime.spawn(async move {
                while let Some(job) = me.take_next(&id) {
                    let dir = me.dir.clone();
                    let job_id = id.clone();
                    let result =
                        tokio::task::spawn_blocking(move || write_record(&dir, &job_id, &job.text))
                            .await
                            .unwrap_or_else(|e| Err(e.to_string()));
                    let _ = job.done.send(result);
                }
            });
        } else {
            while let Some(job) = self.take_next(&id) {
                let result = write_record(&self.dir, &id, &job.text);
                let _ = job.done.send(result);
            }
        }
    }

    /// Waits until every save queued so far has completed.
    pub async fn idle(&self) {
        loop {
            let idle = {
                let queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                queue.writing.is_empty() && queue.pending.is_empty()
            };
            if idle {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    /// Write one raw input, never replacing an input already present.
    pub fn write_input(&self, id: &str, name: &str, data: &[u8]) -> Result<(), String> {
        let file = self.input(id, name)?;
        let parent = self.inputs_dir(id)?;
        mkdir_private(&parent)?;
        write_private(&file, data, true)
    }

    /// Remove one raw input; removing a missing input is harmless.
    pub fn remove_input(&self, id: &str, name: &str) -> Result<(), String> {
        let file = self.input(id, name)?;
        match std::fs::remove_file(&file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(bun_io(e, "rm", &file)),
        }
    }

    /// Read raw input bytes without decoding them as text.
    pub fn read_input(&self, id: &str, name: &str) -> Result<Vec<u8>, String> {
        let file = self.input(id, name)?;
        std::fs::read(&file).map_err(|e| bun_io(e, "open", &file))
    }

    /// The markdown input index sits beside `sprout.json`.
    pub fn write_index(&self, id: &str, text: &str) -> Result<(), String> {
        let home = self.home(id)?;
        mkdir_private(&home)?;
        write_private(&join(&home, "inputs.md"), text.as_bytes(), false)
    }

    fn is_run_answer(value: &Value) -> bool {
        let Some(record) = value.as_object() else {
            return false;
        };
        let Some(items) = record.get("items").and_then(Value::as_array) else {
            return false;
        };
        record.get("where").is_some_and(Value::is_string)
            && record.get("at").is_some_and(Value::is_number)
            && items.iter().all(|item| {
                let Some(item) = item.as_object() else {
                    return false;
                };
                item.get("question").is_some_and(Value::is_string)
                    && item.get("offered").is_some_and(|v| {
                        v.as_array().is_some_and(|a| a.iter().all(Value::is_string))
                    })
                    && item.get("picked").is_some_and(|v| {
                        v.as_array().is_some_and(|a| a.iter().all(Value::is_string))
                    })
                    && item.get("text").is_some_and(Value::is_string)
                    && item.get("answered").is_some_and(Value::is_boolean)
            })
    }

    /// Read valid run-answer records beside the sprout record. A missing,
    /// unreadable or non-array file is the empty list; an entry with a bad
    /// shape is dropped while all other fields remain untouched.
    pub fn read_run_answers(&self, id: &str) -> Result<Vec<Value>, Unheld> {
        let home = self.home(id).map_err(|_| Unheld)?;
        let file = join(&home, "run-answers.json");
        let Ok(text) = jsjson::read_text(&file) else {
            return Ok(vec![]);
        };
        let Some(raw) = jsjson::parse(&text)? else {
            return Ok(vec![]);
        };
        Ok(raw
            .as_array()
            .map(|records| {
                records
                    .iter()
                    .filter(|record| Self::is_run_answer(record))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Replace all saved run answers through a same-directory rename.
    pub fn write_run_answers(&self, id: &str, records: &[Value]) -> Result<(), String> {
        let home = self.home(id)?;
        let path = join(&home, "run-answers.json");
        let text = format!(
            "{}\n",
            jsjson::stringify_pretty(&Value::Array(records.to_vec()))
        );
        write_atomic(&path, text.as_bytes(), "run-answers")
    }

    /// Move a dismissed sprout under `.dismissed` and refresh its directory
    /// mtime so retention starts at dismissal, not the last record change.
    pub fn dismiss(&self, id: &str) -> Result<(), String> {
        let away = join(&self.dir, DISMISSED_DIR);
        mkdir_private(&away)?;
        let from = self.home(id)?;
        let to = join(&away, id);
        std::fs::rename(&from, &to)
            .map_err(|e| crate::fserr::bun_rename_message(&e, &from, &to))?;
        if let Ok(file) = std::fs::File::open(&to) {
            let _ = file.set_modified(SystemTime::now());
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "records_tests.rs"]
mod records_tests;
