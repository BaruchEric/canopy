//! A standing manager per project (FR-089,
//! docs/superpowers/specs/2026-12-09-standing-manager-design.md): a named
//! record on one backend with a set of its repos, a memory Eric keeps, the
//! memory lines a goal proposed and the goals run under it. It is not a
//! process: each goal is still a fresh coordinator run.
//!
//! This half reads and writes no file. It holds the limits, the record and
//! the shapes the server sends, ids, the checks that refuse in words, memory
//! versions, proposals, goal records, the block a goal's brief gains and the
//! status digest. `standingstore.rs` keeps the files.
//!
//! Characters are counted and cut by code point, as `src/core/standing.ts`
//! counts them, so a text the page takes is one the server takes.

use crate::js::{list_at, num_at, str_at, truthy};
use crate::pathx::js_trim;
use crate::runtypes::Run;
use crate::scan::is_seed_path;
use crate::types::Repo;
use indexmap::IndexMap;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The spec's limits table (`STANDING_LIMITS` in `src/core/standing.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// standing managers on one backend
    pub managers: usize,
    /// characters in a name, trimmed
    pub name: usize,
    /// repos one manager names
    pub repos: usize,
    /// characters in the memory
    pub memory: usize,
    /// characters in one proposed line
    pub proposal: usize,
    /// proposed lines waiting at once
    pub proposed: usize,
    /// memory versions kept, the oldest dropped
    pub versions: usize,
    /// goals kept, the oldest dropped
    pub goals: usize,
    /// characters of a goal's first line
    pub goal_line: usize,
}

pub const LIMITS: Limits = Limits {
    managers: 30,
    name: 60,
    repos: 20,
    memory: 16000,
    proposal: 400,
    proposed: 10,
    versions: 30,
    goals: 50,
    goal_line: 160,
};

/// characters of a version's first line
pub const FIRST_CHARS: usize = 120;
/// ended goals the brief lists
pub const BRIEF_GOALS: usize = 5;
/// entries one list of the digest shows before "+N more"
pub const DIGEST_LIST: usize = 8;
/// characters the whole digest is cut at
pub const DIGEST_CHARS: usize = 12000;
/// repos the digest covers for a goal from the top with no manager
pub const BUSY_REPOS: usize = 20;

/// The words for a manager id the backend does not hold. The coordinator's
/// new-goal form answers them with a 400, the manager routes with a 404.
pub const NO_MANAGER: &str = "no such standing manager";
/// The words for a goal with no standing manager that proposes a line.
pub const NOTHING_TO_REMEMBER_INTO: &str =
    "this goal has no standing manager, so there is nothing to remember into";
/// The words for a kept line that would take the memory past its limit.
pub const MEMORY_FULL: &str = "the memory is full: cut it down first";
/// The words for a save whose base is not the newest version.
pub const MEMORY_MOVED: &str =
    "the memory changed since this text was read: load the newer text first";
/// The words for an undo with nothing before the newest version.
pub const NO_EARLIER: &str = "there is no earlier version to go back to";

/// The words for a goal that proposes past the cap.
pub fn proposals_full() -> String {
    format!(
        "Eric has {} of your memory lines to look at; wait until he keeps or drops some",
        LIMITS.proposed
    )
}

/// The words for a manager that already has a goal going.
pub fn goal_going_words(name: &str, run: &str) -> String {
    format!("{name} already has a goal going: {run}")
}

/// Why a standing manager call was refused. The server answers `status()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StandingError {
    /// no such manager, proposal or version (404)
    NotFound(String),
    /// the state refuses it: a stale base, nothing to undo, a full memory,
    /// the proposal cap, a live goal (409)
    Conflict(String),
    /// the request itself is refused, in words (400)
    Refused(String),
    /// a file would not read or write (500)
    Io(String),
}

impl StandingError {
    /// The HTTP status a route answers.
    pub fn status(&self) -> u16 {
        match self {
            StandingError::NotFound(_) => 404,
            StandingError::Conflict(_) => 409,
            StandingError::Refused(_) => 400,
            StandingError::Io(_) => 500,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            StandingError::NotFound(m)
            | StandingError::Conflict(m)
            | StandingError::Refused(m)
            | StandingError::Io(m) => m,
        }
    }
}

impl std::fmt::Display for StandingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for StandingError {}

// ---- the record and the shapes the server sends ----

/// A memory line a goal proposed, waiting for Eric to keep or drop it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryProposal {
    /// `p` and a number the manager counts up
    pub id: String,
    pub text: String,
    pub at: i64,
    /// the goal's run that proposed it
    pub run: String,
}

/// One goal run under a standing manager. A goal with no `ended_at` is live.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagerGoal {
    pub run: String,
    /// the goal's first line, cut to `LIMITS.goal_line`
    pub goal: String,
    pub started_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<i64>,
    /// the run's cards counted by state when it ended
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cards: Option<IndexMap<String, u64>>,
}

fn first_proposal() -> u64 {
    1
}

/// `managers/<id>/manager.json`. Goals are kept in the order they started,
/// oldest first; proposals in the order they came.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagerRecord {
    pub id: String,
    pub name: String,
    pub repos: Vec<String>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub goals: Vec<ManagerGoal>,
    #[serde(default)]
    pub proposed: Vec<MemoryProposal>,
    #[serde(default = "first_proposal")]
    pub next_proposal: u64,
}

/// One entry of `managers/<id>/memory.versions.json`, which lists them
/// oldest first. The newest one's text is what `memory.md` holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredVersion {
    /// counts up from 1 and is never reused
    pub n: u64,
    pub at: i64,
    /// the caller's name or kind, `manager` for a kept proposal, `file` for
    /// a hand edit
    pub by: String,
    pub text: String,
    /// on an undo or a restore, the version whose text was brought back
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<u64>,
}

/// A memory in a few numbers, as the list sends it. `version` is 0 and
/// `updated_at` is null (not left out) while the memory was never written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryFacts {
    pub chars: usize,
    pub lines: usize,
    pub version: u64,
    pub updated_at: Option<i64>,
}

/// `StandingManager`: one record of `GET /api/managers` and the `managers`
/// event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StandingManager {
    pub id: String,
    pub name: String,
    pub repos: Vec<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub memory: MemoryFacts,
    /// oldest first
    pub proposed: Vec<MemoryProposal>,
    /// newest first
    pub goals: Vec<ManagerGoal>,
}

/// `MemoryVersion`: one kept text of a memory, without the text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryVersion {
    pub n: u64,
    pub at: i64,
    pub by: String,
    pub chars: usize,
    /// the text's first line that is not blank, cut to `FIRST_CHARS`
    pub first: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<u64>,
}

/// `ManagerMemory`: `GET /api/managers/memory` and every memory change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagerMemory {
    pub id: String,
    pub text: String,
    pub version: u64,
    /// newest first
    pub versions: Vec<MemoryVersion>,
    /// the memory file on the backend, which Eric may also edit by hand
    pub path: String,
}

/// The manager a status digest covers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagerRef {
    pub id: String,
    pub name: String,
}

/// `ManagerStatus`: the digest for a person and for a goal's token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagerStatus {
    pub text: String,
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manager: Option<ManagerRef>,
}

impl ManagerStatus {
    /// A digest's answer, naming the manager when there is one.
    pub fn new(text: String, at: i64, manager: Option<&ManagerRecord>) -> Self {
        ManagerStatus {
            text,
            at,
            manager: manager.map(|m| ManagerRef {
                id: m.id.clone(),
                name: m.name.clone(),
            }),
        }
    }
}

// ---- ids ----

fn base32(c: u8) -> bool {
    c.is_ascii_lowercase() || (b'2'..=b'7').contains(&c)
}

/// `m-` and eight base32 characters.
pub fn is_manager_id(v: &str) -> bool {
    v.len() == 10 && v.starts_with("m-") && v.bytes().skip(2).all(base32)
}

/// An id from five given bytes, encoded as `work.rs` encodes a `w-` id.
pub fn mint_id_from(bytes: [u8; 5]) -> String {
    let w = crate::work::mint_id_from(bytes);
    format!("m-{}", &w[2..])
}

/// An id from 40 random bits.
pub fn mint_id() -> String {
    let w = crate::work::mint_id();
    format!("m-{}", &w[2..])
}

// ---- characters and lines ----

/// How many characters a text holds, by code point.
pub fn char_count(text: &str) -> usize {
    text.chars().count()
}

fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// A text's lines, split on `\n` with a `\r` before it dropped.
fn lines_of(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l))
}

/// How many lines of a text are not blank.
pub fn memory_lines(text: &str) -> usize {
    lines_of(text).filter(|l| !js_trim(l).is_empty()).count()
}

/// A text's first line that is not blank, trimmed and cut to `max`
/// characters; "" when every line is blank.
pub fn first_line(text: &str, max: usize) -> String {
    lines_of(text)
        .map(js_trim)
        .find(|l| !l.is_empty())
        .map(|l| cut(l, max))
        .unwrap_or_default()
}

/// A memory line as two lines are compared: trimmed, without a leading
/// `- `, in lower case.
fn line_key(s: &str) -> String {
    let t = js_trim(s);
    js_trim(t.strip_prefix("- ").unwrap_or(t)).to_lowercase()
}

/// Whether two memory lines say the same thing (`sameLine`).
pub fn same_line(a: &str, b: &str) -> bool {
    line_key(a) == line_key(b)
}

/// Each run of control characters as one space, so a name or a state from
/// a record never breaks a line of the digest or the brief.
fn one_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut gap = false;
    for c in s.chars() {
        if c.is_control() {
            if !gap {
                out.push(' ');
            }
            gap = true;
        } else {
            out.push(c);
            gap = false;
        }
    }
    out
}

// ---- checks that refuse in words ----

/// A name trimmed, or why it is refused: empty, more than one line, past
/// `LIMITS.name`, or another manager's name in any case. `others` are the
/// backend's records; the one named `own` (a rename) is left out.
pub fn check_name(
    name: &str,
    others: &[ManagerRecord],
    own: Option<&str>,
) -> Result<String, String> {
    let n = js_trim(name);
    if n.is_empty() {
        return Err("write a name first".into());
    }
    if n.chars().any(char::is_control) {
        return Err("a name is one line".into());
    }
    if char_count(n) > LIMITS.name {
        return Err(format!("a name is {} characters at most", LIMITS.name));
    }
    let key = n.to_lowercase();
    let taken = others
        .iter()
        .filter(|m| Some(m.id.as_str()) != own)
        .any(|m| js_trim(&m.name).to_lowercase() == key);
    if taken {
        return Err("another standing manager has that name".into());
    }
    Ok(n.to_string())
}

/// The repos a manager names, trimmed with repeats dropped, or why they are
/// refused: none, more than `LIMITS.repos`, or one that is not a local,
/// scanned repo of this backend or is an incubator seed. The same rule and
/// words as a goal's repos (`new_goal` in canopy-server's `coordrunner.rs`).
pub fn check_repos(named: &[String], known: &[Repo], root: &str) -> Result<Vec<String>, String> {
    if named.len() > LIMITS.repos {
        return Err(format!("at most {} repos", LIMITS.repos));
    }
    let mut repos: Vec<String> = vec![];
    for id in named.iter().map(|s| js_trim(s)).filter(|s| !s.is_empty()) {
        if !repos.iter().any(|r| r == id) {
            repos.push(id.to_string());
        }
    }
    if repos.is_empty() {
        return Err("name at least one repo".into());
    }
    for id in &repos {
        let Some(repo) = known.iter().find(|r| &r.id == id) else {
            return Err(format!("no repo {id} on this backend"));
        };
        if repo.host.is_some() || truthy(repo.forge.as_ref()) {
            return Err(format!("{id} is not a folder on this machine"));
        }
        if is_seed_path(root, &repo.path) {
            return Err(format!(
                "{id} is an incubator seed; a standing manager names repos"
            ));
        }
    }
    Ok(repos)
}

/// Why a memory text is refused (past `LIMITS.memory`), or Ok. An empty
/// memory is a memory.
pub fn check_memory(text: &str) -> Result<(), String> {
    let over = char_count(text).saturating_sub(LIMITS.memory);
    if over == 0 {
        return Ok(());
    }
    Err(format!(
        "the memory holds {} characters at most, and this is {over} {} over",
        LIMITS.memory,
        if over == 1 { "character" } else { "characters" }
    ))
}

/// A proposed line trimmed and without a leading `- `, or why it is
/// refused: empty, more than one line, or past `LIMITS.proposal`.
pub fn check_line(text: &str) -> Result<String, String> {
    let t = js_trim(text);
    if t.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        return Err("a memory line is one line".into());
    }
    // a dash alone is a list marker with nothing after it
    let t = js_trim(t.strip_prefix("- ").unwrap_or(t));
    if t.is_empty() || t == "-" {
        return Err("the memory line is empty".into());
    }
    if char_count(t) > LIMITS.proposal {
        return Err(format!(
            "a memory line is {} characters at most",
            LIMITS.proposal
        ));
    }
    Ok(t.to_string())
}

// ---- memory versions ----

/// The newest version's text, "" when the memory was never written.
pub fn newest_text(versions: &[StoredVersion]) -> &str {
    versions.last().map_or("", |v| v.text.as_str())
}

/// The newest version's number, 0 when the memory was never written.
pub fn newest_n(versions: &[StoredVersion]) -> u64 {
    versions.last().map_or(0, |v| v.n)
}

/// Adds a version unless its text equals the newest, the oldest past
/// `LIMITS.versions` dropped. Its `n` is one past the highest, so a number
/// is never reused while the newest is kept. True when it added one.
pub fn add_version(
    versions: &mut Vec<StoredVersion>,
    text: &str,
    by: &str,
    at: i64,
    from: Option<u64>,
) -> bool {
    if text == newest_text(versions) {
        return false;
    }
    let n = versions.iter().map(|v| v.n).max().unwrap_or(0) + 1;
    versions.push(StoredVersion {
        n,
        at,
        by: by.to_string(),
        text: text.to_string(),
        from,
    });
    if versions.len() > LIMITS.versions {
        let drop = versions.len() - LIMITS.versions;
        versions.drain(..drop);
    }
    true
}

/// A hand edit of `memory.md`: the file's text as a new version by `file`
/// when it differs from the newest, so it is never lost and can be undone.
pub fn record_hand_edit(versions: &mut Vec<StoredVersion>, file_text: &str, at: i64) -> bool {
    add_version(versions, file_text, "file", at, None)
}

/// A save. A text equal to the newest changes nothing, whatever `base`
/// says; otherwise `base` must be the newest version's number and the text
/// within `LIMITS.memory`. True when it added a version.
pub fn save_text(
    versions: &mut Vec<StoredVersion>,
    text: &str,
    base: u64,
    by: &str,
    at: i64,
) -> Result<bool, StandingError> {
    if text == newest_text(versions) {
        return Ok(false);
    }
    check_memory(text).map_err(StandingError::Refused)?;
    if base != newest_n(versions) {
        return Err(StandingError::Conflict(MEMORY_MOVED.into()));
    }
    Ok(add_version(versions, text, by, at, None))
}

/// An undo: the text of the version before the newest, as a new version
/// with `from` naming it. A second undo brings back what the first one
/// replaced. Refused when there is no version before the newest.
pub fn undo_text(
    versions: &mut Vec<StoredVersion>,
    by: &str,
    at: i64,
) -> Result<bool, StandingError> {
    let Some(before) = versions.len().checked_sub(2).map(|i| versions[i].clone()) else {
        return Err(StandingError::Conflict(NO_EARLIER.into()));
    };
    Ok(add_version(versions, &before.text, by, at, Some(before.n)))
}

/// A restore: version `n`'s text as a new version with `from` naming it.
/// Bringing back the text the memory already holds changes nothing.
pub fn restore_text(
    versions: &mut Vec<StoredVersion>,
    n: u64,
    by: &str,
    at: i64,
) -> Result<bool, StandingError> {
    let Some(v) = versions.iter().find(|v| v.n == n).cloned() else {
        return Err(StandingError::NotFound(no_version(n)));
    };
    Ok(add_version(versions, &v.text, by, at, Some(n)))
}

fn no_version(n: u64) -> String {
    format!("no version {n} of this memory")
}

/// One version as the page lists it, without its text.
pub fn version_view(v: &StoredVersion) -> MemoryVersion {
    MemoryVersion {
        n: v.n,
        at: v.at,
        by: v.by.clone(),
        chars: char_count(&v.text),
        first: first_line(&v.text, FIRST_CHARS),
        from: v.from,
    }
}

/// The memory as the list sends it.
pub fn memory_facts(versions: &[StoredVersion]) -> MemoryFacts {
    let text = newest_text(versions);
    MemoryFacts {
        chars: char_count(text),
        lines: memory_lines(text),
        version: newest_n(versions),
        updated_at: versions.last().map(|v| v.at),
    }
}

/// `ManagerMemory` at the newest version, or at version `n` when given:
/// then `text` is that version's and `version` is `n`.
pub fn memory_view(
    id: &str,
    versions: &[StoredVersion],
    path: &str,
    at_version: Option<u64>,
) -> Result<ManagerMemory, StandingError> {
    let (text, version) = match at_version {
        None => (newest_text(versions).to_string(), newest_n(versions)),
        Some(n) => match versions.iter().find(|v| v.n == n) {
            Some(v) => (v.text.clone(), n),
            None => return Err(StandingError::NotFound(no_version(n))),
        },
    };
    Ok(ManagerMemory {
        id: id.to_string(),
        text,
        version,
        versions: versions.iter().rev().map(version_view).collect(),
        path: path.to_string(),
    })
}

/// A record and its memory's versions as the list sends them.
pub fn manager_view(record: &ManagerRecord, versions: &[StoredVersion]) -> StandingManager {
    StandingManager {
        id: record.id.clone(),
        name: record.name.clone(),
        repos: record.repos.clone(),
        created_at: record.created_at,
        updated_at: record.updated_at,
        memory: memory_facts(versions),
        proposed: record.proposed.clone(),
        goals: record.goals.iter().rev().cloned().collect(),
    }
}

// ---- proposals ----

/// What a proposed line came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Proposed {
    /// it waits for Eric (201)
    Added(MemoryProposal),
    /// it is already waiting or already a line of the memory (200)
    Known,
}

/// A line a goal proposes for the manager's memory. It is checked first
/// (400), then known when the same line already waits or is a line of
/// `memory`, then refused at the cap (409), so a known line at the cap
/// still answers known.
pub fn propose_line(
    record: &mut ManagerRecord,
    memory: &str,
    text: &str,
    run: &str,
    at: i64,
) -> Result<Proposed, StandingError> {
    let line = check_line(text).map_err(StandingError::Refused)?;
    let known = record.proposed.iter().any(|p| same_line(&p.text, &line))
        || lines_of(memory).any(|l| same_line(l, &line));
    if known {
        return Ok(Proposed::Known);
    }
    if record.proposed.len() >= LIMITS.proposed {
        return Err(StandingError::Conflict(proposals_full()));
    }
    let mut n = record.next_proposal.max(1);
    while record.proposed.iter().any(|p| p.id == format!("p{n}")) {
        n += 1;
    }
    let proposal = MemoryProposal {
        id: format!("p{n}"),
        text: line,
        at,
        run: run.to_string(),
    };
    record.next_proposal = n + 1;
    record.proposed.push(proposal.clone());
    record.updated_at = at;
    Ok(Proposed::Added(proposal))
}

/// `memory` with `- <line>` as a new last line.
pub fn append_line(memory: &str, line: &str) -> String {
    let sep = if memory.is_empty() || memory.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    format!("{memory}{sep}- {line}")
}

fn take_proposal(
    record: &ManagerRecord,
    proposal: &str,
) -> Result<(usize, MemoryProposal), StandingError> {
    record
        .proposed
        .iter()
        .position(|p| p.id == proposal)
        .map(|i| (i, record.proposed[i].clone()))
        .ok_or_else(|| StandingError::NotFound(format!("no proposed line {proposal}")))
}

/// Keeps a proposed line: `- <text>` appended to the memory as a new
/// version by `manager`, and the proposal gone. Refused, with the proposal
/// left waiting, when it would take the memory past its limit.
pub fn keep_line(
    record: &mut ManagerRecord,
    versions: &mut Vec<StoredVersion>,
    proposal: &str,
    at: i64,
) -> Result<MemoryProposal, StandingError> {
    let (i, p) = take_proposal(record, proposal)?;
    let next = append_line(newest_text(versions), &p.text);
    if char_count(&next) > LIMITS.memory {
        return Err(StandingError::Conflict(MEMORY_FULL.into()));
    }
    add_version(versions, &next, "manager", at, None);
    record.proposed.remove(i);
    record.updated_at = at;
    Ok(p)
}

/// Drops a proposed line.
pub fn drop_line(
    record: &mut ManagerRecord,
    proposal: &str,
    at: i64,
) -> Result<MemoryProposal, StandingError> {
    let (i, p) = take_proposal(record, proposal)?;
    record.proposed.remove(i);
    record.updated_at = at;
    Ok(p)
}

/// The note a live goal's chat gets when Eric keeps or drops its line.
pub fn settle_note(kept: bool, text: &str) -> String {
    format!(
        "canopy: Eric {} your memory line: \"{text}\"",
        if kept { "kept" } else { "dropped" }
    )
}

// ---- goals ----

/// A goal's line: its first line that is not blank, cut to
/// `LIMITS.goal_line`.
pub fn goal_line(goal: &str) -> String {
    first_line(goal, LIMITS.goal_line)
}

/// The manager's goal that is going; there is one at most.
pub fn live_goal(record: &ManagerRecord) -> Option<&ManagerGoal> {
    record.goals.iter().find(|g| g.ended_at.is_none())
}

/// Why a new goal cannot start under this manager, or None.
pub fn goal_going(record: &ManagerRecord) -> Option<String> {
    live_goal(record).map(|g| goal_going_words(&record.name, &g.run))
}

/// A goal that starts under the manager, the oldest past `LIMITS.goals`
/// dropped. Refused while another goal of the manager is going.
pub fn start_goal(
    record: &mut ManagerRecord,
    run: &str,
    goal: &str,
    at: i64,
) -> Result<(), StandingError> {
    if let Some(words) = goal_going(record) {
        return Err(StandingError::Conflict(words));
    }
    record.goals.push(ManagerGoal {
        run: run.to_string(),
        goal: goal_line(goal),
        started_at: at,
        ended_at: None,
        cards: None,
    });
    if record.goals.len() > LIMITS.goals {
        let drop = record.goals.len() - LIMITS.goals;
        record.goals.drain(..drop);
    }
    record.updated_at = at;
    Ok(())
}

/// A coordinator run's cards counted by their `state`.
pub fn count_cards(tasks: &[Value]) -> IndexMap<String, u64> {
    let mut counts: IndexMap<String, u64> = IndexMap::new();
    for state in tasks.iter().filter_map(|t| str_at(t, "state")) {
        *counts.entry(state.to_string()).or_default() += 1;
    }
    counts
}

/// Ends the live goal of `run`: `ended_at` stamped and its cards counted
/// by state, a card still running counted under that state. False when no
/// live goal of the manager is that run's.
pub fn end_goal(record: &mut ManagerRecord, run: &str, at: i64, tasks: &[Value]) -> bool {
    let Some(goal) = record
        .goals
        .iter_mut()
        .find(|g| g.run == run && g.ended_at.is_none())
    else {
        return false;
    };
    goal.ended_at = Some(at);
    goal.cards = Some(count_cards(tasks));
    record.updated_at = at;
    true
}

/// Ends every goal still open, as startup does: a coordinator never
/// survives a restart. Their cards are not known then and stay absent.
/// How many it ended.
pub fn close_open_goals(record: &mut ManagerRecord, at: i64) -> usize {
    let mut n = 0;
    for g in record.goals.iter_mut().filter(|g| g.ended_at.is_none()) {
        g.ended_at = Some(at);
        n += 1;
    }
    if n > 0 {
        record.updated_at = at;
    }
    n
}

/// The standing manager a run's goal was started under, live or ended.
pub fn manager_of_run<'a>(records: &'a [ManagerRecord], run: &str) -> Option<&'a ManagerRecord> {
    records
        .iter()
        .find(|m| m.goals.iter().any(|g| g.run == run))
}

/// "4 done, 1 failed": a goal's cards by state, done first, then failed,
/// then the other states by name, as the page's `cardsWords` orders them.
/// A state counted 0 is left out, and "no cards" stands for none.
pub fn cards_words(cards: Option<&IndexMap<String, u64>>) -> String {
    let mut counted: Vec<(&String, u64)> = cards
        .into_iter()
        .flatten()
        .filter(|(_, n)| **n > 0)
        .map(|(s, n)| (s, *n))
        .collect();
    let rank = |s: &str| match s {
        "done" => 0,
        "failed" => 1,
        _ => 2,
    };
    counted.sort_by(|(a, _), (b, _)| rank(a).cmp(&rank(b)).then_with(|| a.cmp(b)));
    if counted.is_empty() {
        return "no cards".into();
    }
    counted
        .iter()
        .map(|(s, n)| format!("{n} {}", one_line(s)))
        .collect::<Vec<_>>()
        .join(", ")
}

// ---- the brief ----

fn local(at: i64, tz: &TimeZone) -> Option<jiff::ZonedDateTime> {
    Some(
        Timestamp::from_millisecond(at)
            .ok()?
            .to_zoned_datetime(tz.clone()),
    )
}

fn ymd_in(at: i64, tz: &TimeZone) -> String {
    local(at, tz).map_or_else(
        || "NaN-NaN-NaN".into(),
        |z| format!("{}-{:02}-{:02}", z.year(), z.month(), z.day()),
    )
}

fn stamp_in(at: i64, tz: &TimeZone) -> String {
    local(at, tz).map_or_else(
        || "NaN-NaN-NaN NaN:NaN".into(),
        |z| {
            format!(
                "{}-{:02}-{:02} {:02}:{:02}",
                z.year(),
                z.month(),
                z.day(),
                z.hour(),
                z.minute()
            )
        },
    )
}

/// The block a goal under a standing manager gets after Eric's standing
/// rules: who it is, its repos, its memory and the newest `BRIEF_GOALS`
/// goals that ended, each dated by the day it started in `tz`.
pub fn manager_block_in(record: &ManagerRecord, memory: &str, tz: &TimeZone) -> String {
    let memory = js_trim(memory);
    let earlier: Vec<String> = record
        .goals
        .iter()
        .rev()
        .filter(|g| g.ended_at.is_some())
        .take(BRIEF_GOALS)
        .map(|g| {
            format!(
                "- {}: {} ({})",
                ymd_in(g.started_at, tz),
                one_line(&g.goal),
                cards_words(g.cards.as_ref())
            )
        })
        .collect();
    format!(
        "## You are the standing manager \"{}\"\n\n\
         You stay with these repos across goals: {}. Each goal is a fresh conversation, so what follows is all you carry over.\n\n\
         ### What you remember\n\n{}\n\n\
         ### Earlier goals\n\n{}",
        one_line(&record.name),
        record.repos.join(", "),
        if memory.is_empty() {
            "Nothing yet."
        } else {
            memory
        },
        if earlier.is_empty() {
            "None yet.".to_string()
        } else {
            earlier.join("\n")
        }
    )
}

/// `manager_block_in` on the server's own time zone.
pub fn manager_block(record: &ManagerRecord, memory: &str) -> String {
    manager_block_in(record, memory, &TimeZone::system())
}

/// The brief with a standing manager's block after it, as
/// `with_standing_rules` puts Eric's rules after the brief: apply that
/// first, then this. The brief alone when there is no block.
pub fn with_standing_manager(brief: &str, block: Option<&str>) -> String {
    match block.filter(|b| !js_trim(b).is_empty()) {
        Some(b) => format!("{brief}\n\n{b}"),
        None => brief.to_string(),
    }
}

// ---- the status digest ----

/// What the status digest folds. The three sources are exactly what
/// `GET /api/trees`, `GET /api/prs` and `GET /api/landing` answer on this
/// server, or None where that route answers 503 here.
#[derive(Debug, Clone, Copy)]
pub struct DigestInput<'a> {
    /// the standing manager's name, None for a coordinator with none
    pub manager: Option<&'a str>,
    /// the repos to cover, in this order
    pub repo_ids: &'a [String],
    /// the scan's repos
    pub repos: &'a [Repo],
    /// the live runs (a run that ended is passed over)
    pub runs: &'a [Run],
    pub trees: Option<&'a Value>,
    pub prs: Option<&'a Value>,
    pub landing: Option<&'a Value>,
    /// when, unix ms
    pub at: i64,
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// A repo's first line, as `canopy status` has it: the branch, then ahead,
/// behind and changed when there are any. A repo the scan could not read
/// says "error" and never git's words.
fn repo_head(id: &str, repo: Option<&Repo>) -> String {
    let Some(r) = repo else {
        return format!("{id}  not in the scan");
    };
    if r.error.is_some() {
        return format!("{id}  error");
    }
    let Some(st) = &r.status else {
        return format!("{id}  no status");
    };
    let mut parts = vec![one_line(&st.branch)];
    if st.ahead > 0 {
        parts.push(format!("{} ahead", st.ahead));
    }
    if st.behind > 0 {
        parts.push(format!("{} behind", st.behind));
    }
    if !st.files.is_empty() {
        parts.push(format!("{} changed", st.files.len()));
    }
    format!("{id}  {}", parts.join(", "))
}

/// One labelled list: the first `DIGEST_LIST` entries, "+N more" for the
/// rest, then `tail` when there is one. None when there is nothing to say.
fn list_line(label: &str, entries: &[String], tail: Option<String>) -> Option<String> {
    if entries.is_empty() && tail.is_none() {
        return None;
    }
    let mut shown: Vec<String> = entries.iter().take(DIGEST_LIST).cloned().collect();
    if entries.len() > DIGEST_LIST {
        shown.push(format!("+{} more", entries.len() - DIGEST_LIST));
    }
    shown.extend(tail);
    Some(format!("  {label}: {}", shown.join("; ")))
}

fn names_repo(run: &Run, id: &str) -> bool {
    run.repo_id == id
        || run
            .also_in
            .as_ref()
            .is_some_and(|a| a.iter().any(|x| x == id))
}

/// A live run: its name (its verb when it has none), its status, and its
/// branch when it has one. Never its note, steps, result or error.
fn run_entry(run: &Run) -> String {
    let name = run
        .name
        .as_deref()
        .filter(|n| !js_trim(n).is_empty())
        .unwrap_or(&run.verb);
    let branch = run
        .branch
        .as_ref()
        .map(|b| format!(" on {}", one_line(&b.name)))
        .unwrap_or_default();
    format!("{} {}{branch}", one_line(name), run.status.word())
}

fn count_at(v: &Value, key: &str) -> u64 {
    num_at(v, key).filter(|n| *n > 0.0).map_or(0, |n| n as u64)
}

/// A kept tree: its branch, its state, ahead and behind, and the shells in
/// it. Never why it failed, why it stopped or what it waits on.
fn tree_entry(t: &Value) -> String {
    let name = str_at(t, "branch")
        .or_else(|| str_at(t, "slug"))
        .unwrap_or("?");
    let state = str_at(t, "state")
        .filter(|s| matches!(*s, "preparing" | "ready" | "failed" | "merging"))
        .unwrap_or("unknown");
    let mut parts = vec![format!("{} {state}", one_line(name))];
    let ahead = count_at(t, "ahead");
    if ahead > 0 {
        parts.push(format!("{ahead} ahead"));
    }
    let behind = count_at(t, "behind");
    if behind > 0 {
        parts.push(format!("{behind} behind"));
    }
    let shells = count_at(t, "shells") as usize;
    if shells > 0 {
        parts.push(plural(shells, "shell", "shells"));
    }
    parts.join(", ")
}

/// The trees answer's trees for one repo.
fn trees_of<'a>(trees: &'a Value, id: &str) -> &'a [Value] {
    list_at(trees, "repos")
        .iter()
        .find(|r| str_at(r, "repoId") == Some(id))
        .map_or(&[][..], |r| list_at(r, "trees"))
}

/// The PR watch's list, whether it came bare or under `prs`.
fn watches(prs: &Value) -> &[Value] {
    match prs.as_array() {
        Some(a) => a,
        None => list_at(prs, "prs"),
    }
}

fn pr_status(w: &Value) -> Option<&'static str> {
    match w.get("state").and_then(|s| str_at(s, "status")) {
        Some("open") => Some("open"),
        Some("merged") => Some("merged"),
        Some("closed") => Some("closed"),
        _ => None,
    }
}

/// A watched PR that is open: its last read says so, or it has not been
/// read yet and the sweep has not closed it.
fn pr_open(w: &Value) -> bool {
    match w.get("state") {
        Some(Value::Object(_)) => pr_status(w) == Some("open"),
        _ => w.get("swept").is_none(),
    }
}

/// A watched PR: its number, open or merged or closed, its checks and its
/// review. Never its note, its comments, an error or why it waits.
fn pr_entry(w: &Value) -> String {
    let number = num_at(w, "number").map_or_else(|| "?".to_string(), |n| format!("{}", n as i64));
    let Some(state) = w.get("state").filter(|s| s.is_object()) else {
        return format!("#{number} not read yet");
    };
    let mut parts = vec![format!("#{number} {}", pr_status(w).unwrap_or("unknown"))];
    let checks = list_at(state, "checks");
    let has = |want: &str| checks.iter().any(|c| str_at(c, "state") == Some(want));
    if has("fail") {
        parts.push("checks failing".into());
    } else if has("pending") {
        parts.push("checks running".into());
    } else if !checks.is_empty() {
        parts.push("checks passing".into());
    }
    match str_at(state, "review") {
        Some("approved") => parts.push("approved".into()),
        Some("changes") => parts.push("changes asked".into()),
        _ => {}
    }
    parts.join(", ")
}

/// A landing entry's state in a few words, never a gate's name or a
/// reason.
fn land_state_word(state: &str) -> &'static str {
    match state {
        "queued" => "queued",
        "rebasing" => "rebasing",
        "setup" => "setting up",
        "gate" => "at the gate",
        "scenarios" => "at the scenarios",
        "landing" => "landing",
        "waiting" => "waiting",
        "judge" => "needs a judge",
        "conflict" => "sent back: conflict",
        "red" => "sent back: a gate went red",
        "moved" => "sent back: main kept moving",
        "landed" => "landed",
        _ => "in an unknown state",
    }
}

fn land_entries(landing: &Value) -> &[Value] {
    list_at(landing, "entries")
}

fn not_landed(e: &Value) -> bool {
    str_at(e, "state") != Some("landed")
}

fn pulls_open(r: &Repo) -> u64 {
    r.pulls.as_ref().map_or(0, |p| count_at(p, "open"))
}

/// One repo's block: its first line, then a line for each of runs, trees,
/// PRs, landing and elsewhere that has anything, or "nothing live".
fn repo_block(id: &str, d: &DigestInput<'_>) -> Vec<String> {
    let repo = d.repos.iter().find(|r| r.id == id);
    let mut lines = vec![repo_head(id, repo)];
    let mut body: Vec<String> = vec![];
    let runs: Vec<String> = d
        .runs
        .iter()
        .filter(|r| r.active() && names_repo(r, id))
        .map(run_entry)
        .collect();
    body.extend(list_line("runs", &runs, None));
    if let Some(trees) = d.trees {
        let entries: Vec<String> = trees_of(trees, id).iter().map(tree_entry).collect();
        body.extend(list_line("trees", &entries, None));
    }
    let mut prs: Vec<String> = vec![];
    if let Some(p) = d.prs {
        prs = watches(p)
            .iter()
            .filter(|w| str_at(w, "repoId") == Some(id))
            .map(pr_entry)
            .collect();
    }
    let forge = repo
        .map(pulls_open)
        .filter(|n| *n > 0)
        .map(|n| format!("{n} open on the forge"));
    body.extend(list_line("PRs", &prs, forge));
    if let Some(l) = d.landing {
        let entries: Vec<String> = land_entries(l)
            .iter()
            .filter(|e| str_at(e, "repoId") == Some(id) && not_landed(e))
            .map(|e| {
                format!(
                    "{} {}",
                    one_line(str_at(e, "branch").unwrap_or("?")),
                    land_state_word(str_at(e, "state").unwrap_or(""))
                )
            })
            .collect();
        body.extend(list_line("landing", &entries, None));
    }
    if let Some(e) = repo
        .and_then(|r| r.status.as_ref())
        .and_then(|s| s.elsewhere.as_ref())
    {
        let mut parts = vec![];
        if !e.worktrees.is_empty() {
            parts.push(plural(e.worktrees.len(), "worktree", "worktrees"));
        }
        if !e.branches.is_empty() {
            parts.push(plural(e.branches.len(), "branch", "branches"));
        }
        if let Some(s) = e.stash.as_ref().filter(|s| s.count > 0) {
            parts.push(plural(s.count as usize, "stash", "stashes"));
        }
        if !parts.is_empty() {
            body.push(format!("  elsewhere: {}", parts.join(", ")));
        }
    }
    if body.is_empty() {
        body.push("  nothing live".into());
    }
    lines.extend(body);
    lines
}

/// The text cut to `DIGEST_CHARS` characters: whole lines kept and a last
/// line that says it was cut.
fn cut_digest(text: String) -> String {
    if char_count(&text) <= DIGEST_CHARS {
        return text;
    }
    let mark = format!("… cut at {DIGEST_CHARS} characters");
    let room = DIGEST_CHARS - char_count(&mark) - 1;
    let head = cut(&text, room);
    let head = match head.rfind('\n') {
        Some(i) => &head[..i],
        None => head.as_str(),
    };
    format!("{head}\n{mark}")
}

/// The status digest in `tz`: a header with the manager's name (or
/// `status`), the repo count and the local time; a line naming the sources
/// this server does not keep; then a block per repo. It holds only what
/// canopy composes from its own records: names, branch names, numbers and
/// states.
pub fn status_digest_in(d: &DigestInput<'_>, tz: &TimeZone) -> String {
    let who = d.manager.map_or_else(|| "status".to_string(), one_line);
    let mut lines = vec![format!(
        "{who}: {}, {}",
        plural(d.repo_ids.len(), "repo", "repos"),
        stamp_in(d.at, tz)
    )];
    let missing: Vec<&str> = [
        (d.trees.is_none(), "kept trees"),
        (d.prs.is_none(), "PR watch"),
        (d.landing.is_none(), "landing queue"),
    ]
    .iter()
    .filter(|(gone, _)| *gone)
    .map(|(_, name)| *name)
    .collect();
    if !missing.is_empty() {
        lines.push(format!("not kept on this server: {}", missing.join(", ")));
    }
    lines.push(String::new());
    for id in d.repo_ids {
        lines.extend(repo_block(id, d));
    }
    cut_digest(lines.join("\n"))
}

/// `status_digest_in` on the server's own time zone.
pub fn status_digest(d: &DigestInput<'_>) -> String {
    status_digest_in(d, &TimeZone::system())
}

/// The repos a goal from the top with no manager reads about: every
/// scanned repo with a live run, a kept tree, a watched PR that is open or
/// a landing entry that has not landed, by id, `BUSY_REPOS` at most.
pub fn busy_repos(
    repos: &[Repo],
    runs: &[Run],
    trees: Option<&Value>,
    prs: Option<&Value>,
    landing: Option<&Value>,
) -> Vec<String> {
    let mut ids: Vec<String> = repos
        .iter()
        .map(|r| r.id.as_str())
        .filter(|id| {
            runs.iter().any(|r| r.active() && names_repo(r, id))
                || trees.is_some_and(|t| !trees_of(t, id).is_empty())
                || prs.is_some_and(|p| {
                    watches(p)
                        .iter()
                        .any(|w| str_at(w, "repoId") == Some(id) && pr_open(w))
                })
                || landing.is_some_and(|l| {
                    land_entries(l)
                        .iter()
                        .any(|e| str_at(e, "repoId") == Some(id) && not_landed(e))
                })
        })
        .map(String::from)
        .collect();
    ids.sort();
    ids.dedup();
    ids.truncate(BUSY_REPOS);
    ids
}

#[cfg(test)]
mod tests;
