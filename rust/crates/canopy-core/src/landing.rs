//! The landing queue's model (`src/core/landing.ts`), pure: entries, the
//! states they move through, the refusals and the words a list shows for
//! them. canopy-server's hub (`landing.rs` there) does the git and the
//! gates and feeds each outcome back through `advance`, and the CLI's
//! `canopy queue` and `canopy land` print with the words here.
//!
//! Entries, runs and notices are JSON values, as the TypeScript's records
//! are objects: every function here keeps their keys in the order the
//! TypeScript's spreads leave them (a key set again keeps its place, a new
//! one goes at the end, a key dropped is dropped with `shift_remove`), so a
//! record written from these values is the TypeScript's byte for byte.
//!
//! One queue per repo. For each entry in order: rebase onto the main
//! checkout's HEAD, run `setup` when the rebase changed a lockfile, run the
//! gates one at a time, then the repo's scenarios, whose judge may hold an
//! entry for Eric, then fast-forward main. A conflict, a red gate, or main
//! moving under it three times sends the entry back to its run.
//!
//! Two places part from the TypeScript, both outside what an entry holds in
//! practice: a red gate's tail cut through a surrogate pair keeps U+FFFD
//! where JavaScript keeps half the pair, and ties in the queue's order
//! (`localeCompare` on ids) follow `pathx::locale_cmp`, ICU's order for
//! ASCII.

use crate::js::{field, list_at, num, num_at, number_string, str_at, to_fixed, truthy_at};
use crate::pathx::locale_cmp;
use crate::touch::{Touched, from_files, overlap};
use serde_json::{Map, Value, json};

/// `MAX_TRIES`: how many times main may move under one entry before it is
/// sent back.
pub const MAX_TRIES: f64 = 3.0;
/// `TAIL_CHARS`: the characters of a red gate's output an entry keeps.
pub const TAIL_CHARS: usize = 4000;
/// `KEEP_LANDED`: landed entries kept for the list, per repo.
pub const KEEP_LANDED: usize = 10;
/// `MAX_NOTICES`: notices kept, newest first.
pub const MAX_NOTICES: usize = 50;

/// `SCENARIO_GATE`: the prefix a red entry's gate carries when a scenario
/// sent it back.
pub const SCENARIO_GATE: &str = "scenario: ";
/// `SCORE_GATE`: the gate a red entry carries when its satisfaction score
/// sent it back.
pub const SCORE_GATE: &str = "satisfaction ";

/// `scoreGate()`: "satisfaction 0.67 < 0.8".
pub fn score_gate(score: f64, minimum: f64) -> String {
    format!(
        "{SCORE_GATE}{} < {}",
        to_fixed(score, 2),
        number_string(minimum)
    )
}

/// `scoreOutput()`: the failed judges' whys, else every judge's score, each
/// with the end of what it observed. No story enters it.
pub fn score_output(results: &[Value]) -> String {
    let judges: Vec<&Value> = results
        .iter()
        .filter(|r| str_at(r, "kind") == Some("judge"))
        .collect();
    let failed: Vec<&Value> = judges
        .iter()
        .copied()
        .filter(|r| !truthy_at(r, "ok"))
        .collect();
    let any_failed = !failed.is_empty();
    let list = if any_failed { failed } else { judges };
    list.iter()
        .map(|r| {
            let why = if any_failed {
                // `why ?? unjudged ?? "did not run"`
                r.get("why")
                    .filter(|v| !v.is_null())
                    .or_else(|| r.get("unjudged").filter(|v| !v.is_null()))
                    .map(|v| crate::js::template(Some(v)))
                    .unwrap_or_else(|| "did not run".into())
            } else {
                let p = r
                    .get("p")
                    .filter(|v| !v.is_null())
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                format!("satisfaction {}", to_fixed(p, 2))
            };
            let tail = if truthy_at(r, "tail") {
                format!("\n{}", field(r, "tail"))
            } else {
                String::new()
            };
            format!("scenario {}: {why}{tail}", field(r, "name"))
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// `scenarioOf()`: the scenario a red entry names, or None when a gate did.
pub fn scenario_of(gate: Option<&str>) -> Option<&str> {
    gate.and_then(|g| g.strip_prefix(SCENARIO_GATE))
}

/// `SENT_BACK`: conflict, red and moved.
pub const SENT_BACK: &[&str] = &["conflict", "red", "moved"];
/// `WORKING`: the states the loop is working an entry through.
pub const WORKING: &[&str] = &["rebasing", "setup", "gate", "scenarios", "landing"];

fn state(e: &Value) -> &str {
    str_at(e, "state").unwrap_or("")
}

/// Whether the loop is working an entry through its turn.
pub fn working(e: &Value) -> bool {
    WORKING.contains(&state(e))
}

/// `inQueue()`: waiting its turn, being worked, or holding its place.
pub fn in_queue(e: &Value) -> bool {
    matches!(state(e), "queued" | "waiting" | "judge") || working(e)
}

/// `sentBack()`: conflict, red or moved.
pub fn sent_back(e: &Value) -> bool {
    SENT_BACK.contains(&state(e))
}

/// `LandEvent`: what the loop found, fed back through `advance`.
#[derive(Debug, Clone, PartialEq)]
pub enum LandEvent {
    Begin,
    Conflict(Vec<String>),
    /// rebased; `setup` when the lockfile changed and the repo has a setup line
    Rebased {
        setup: bool,
        first: Option<String>,
        no_gates: bool,
    },
    SetUp(Option<String>),
    Red {
        gate: String,
        output: String,
    },
    GateOk(Option<String>),
    Scenarios(String),
    ScenarioOk(Option<String>),
    Unjudged {
        name: String,
        why: String,
    },
    Moved,
    Busy(Vec<String>),
    Hold(String),
    Landed(String),
}

/// `tail()`: the last `TAIL_CHARS` UTF-16 units of a gate's output.
pub fn tail(output: &str) -> String {
    let units: Vec<u16> = output.encode_utf16().collect();
    if units.len() > TAIL_CHARS {
        String::from_utf16_lossy(&units[units.len() - TAIL_CHARS..])
    } else {
        output.to_string()
    }
}

fn obj(e: &Value) -> Map<String, Value> {
    e.as_object().cloned().unwrap_or_default()
}

fn strs(list: &[String]) -> Value {
    json!(list)
}

/// `{ ...e, ...extra }` with `drop` taken out first.
fn spread(e: &Value, drop: &[&str], set: Vec<(&str, Value)>) -> Value {
    let mut m = obj(e);
    for k in drop {
        m.shift_remove(*k);
    }
    for (k, v) in set {
        m.insert(k.to_string(), v);
    }
    Value::Object(m)
}

/// `advance()`: one entry's next state after an outcome. Fields that
/// belonged to the last state (gate, reason, files) are dropped unless the
/// event sets them.
pub fn advance(e: &Value, ev: &LandEvent, now: f64) -> Value {
    let base = &["gate", "reason", "files"];
    let next = |st: &str, extra: Vec<(&str, Value)>| -> Value {
        let mut set = vec![("state", json!(st)), ("updatedAt", num(now))];
        set.extend(extra);
        spread(e, base, set)
    };
    let target = field(e, "target");
    match ev {
        LandEvent::Begin => next("rebasing", vec![]),
        LandEvent::Conflict(files) => next(
            "conflict",
            vec![
                (
                    "reason",
                    json!(format!("conflicts with {target} in {}", files.join(", "))),
                ),
                ("files", strs(files)),
            ],
        ),
        LandEvent::Rebased {
            setup,
            first,
            no_gates,
        } => {
            let mut flag = vec![];
            if *no_gates {
                flag.push(("noGates", json!(true)));
            }
            if *setup {
                return next("setup", flag);
            }
            match first {
                Some(g) => {
                    flag.push(("gate", json!(g)));
                    next("gate", flag)
                }
                None => next("landing", flag),
            }
        }
        LandEvent::SetUp(first) => match first {
            Some(g) => next("gate", vec![("gate", json!(g))]),
            None => next("landing", vec![]),
        },
        LandEvent::Red { gate, output } => next(
            "red",
            vec![("gate", json!(gate)), ("reason", json!(tail(output)))],
        ),
        LandEvent::GateOk(n) => match n {
            Some(g) => next("gate", vec![("gate", json!(g))]),
            None => next("landing", vec![]),
        },
        LandEvent::Scenarios(first) => next("scenarios", vec![("gate", json!(first))]),
        LandEvent::ScenarioOk(n) => match n {
            Some(g) => next("scenarios", vec![("gate", json!(g))]),
            None => next("landing", vec![]),
        },
        LandEvent::Unjudged { name, why } => next(
            "judge",
            vec![
                ("gate", json!(name)),
                (
                    "reason",
                    json!(format!("scenario {name} needs a judge: {why}")),
                ),
            ],
        ),
        LandEvent::Moved => {
            let tries = num_at(e, "tries").unwrap_or(f64::NAN) + 1.0;
            if tries >= MAX_TRIES {
                next(
                    "moved",
                    vec![
                        ("tries", num(tries)),
                        (
                            "reason",
                            json!(format!(
                                "{target} kept moving while the gates ran ({} times)",
                                number_string(tries)
                            )),
                        ),
                    ],
                )
            } else {
                next("rebasing", vec![("tries", num(tries))])
            }
        }
        LandEvent::Busy(files) => next(
            "waiting",
            vec![
                (
                    "reason",
                    json!(format!("main checkout busy: {}", files.join(", "))),
                ),
                ("files", strs(files)),
            ],
        ),
        LandEvent::Hold(why) => next("waiting", vec![("reason", json!(why))]),
        LandEvent::Landed(head) => next(
            "landed",
            vec![("head", json!(head)), ("landedAt", num(now))],
        ),
    }
}

/// `entryFor()`: a new entry for a branch run, at the end of its repo's
/// queue. A field the run lacks is left out, as JSON drops an undefined.
pub fn entry_for(run: &Value, now: f64) -> Value {
    let mut m = Map::new();
    for k in [
        "id", "repoId", "repoPath", "branch", "target", "dir", "note",
    ] {
        if let Some(v) = run.get(k) {
            m.insert(k.into(), v.clone());
        }
    }
    m.insert("state".into(), json!("queued"));
    m.insert("tries".into(), json!(0));
    m.insert("queuedAt".into(), num(now));
    m.insert("updatedAt".into(), num(now));
    Value::Object(m)
}

/// `LandError`: a refusal with its status (409 unless said).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LandError {
    pub message: String,
    pub status: u16,
}

impl LandError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status: 409,
        }
    }

    pub fn with(message: impl Into<String>, status: u16) -> Self {
        Self {
            message: message.into(),
            status,
        }
    }
}

impl std::fmt::Display for LandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// `QueueFlags`: how an entry came to be queued: on its own (`auto`), and
/// with which sensitive patch id Eric approved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueueFlags {
    pub auto: bool,
    pub approved: Option<String>,
}

fn id_of(e: &Value) -> &str {
    str_at(e, "id").unwrap_or("")
}

/// `enqueue()`: a ready run at the end of the queue, a new entry or one
/// that was sent back rejoining. Refused while it is already queued or
/// landed. A rejoining entry keeps the flags it had unless new ones are
/// given (`flags` None).
pub fn enqueue(
    entries: &[Value],
    run: &Value,
    now: f64,
    flags: Option<&QueueFlags>,
    working: &[Touched],
) -> Result<Vec<Value>, LandError> {
    if state(run) != "ready" {
        return Err(LandError::new(format!(
            "only a ready run lands; this one is {}",
            field(run, "state")
        )));
    }
    let id = id_of(run);
    let had = entries.iter().find(|e| id_of(e) == id);
    if had.is_some_and(in_queue) {
        return Err(LandError::new("it is in the queue already"));
    }
    if had.is_some_and(|h| state(h) == "landed") {
        return Err(LandError::new("it has landed already"));
    }
    let kept;
    let f = match flags {
        Some(f) => f,
        None => {
            kept = QueueFlags {
                auto: had.is_some_and(|h| truthy_at(h, "auto")),
                approved: had
                    .filter(|h| truthy_at(h, "approved"))
                    .map(|h| field(h, "approved")),
            };
            &kept
        }
    };
    let files = run
        .get("review")
        .map(|r| list_at(r, "files"))
        .unwrap_or(&[]);
    let touched = from_files(
        &field(run, "runId"),
        id,
        &field(run, "branch"),
        files,
        str_at(run, "group"),
    );
    let shared = working.iter().find_map(|side| {
        let paths = overlap(&touched, side);
        (!paths.is_empty()).then(|| json!({ "with": side.name, "paths": paths }))
    });
    let remembered = run
        .get("overlap")
        .filter(|v| !v.is_null())
        .or_else(|| had.and_then(|h| h.get("overlap")).filter(|v| !v.is_null()));
    let mark = shared.or_else(|| {
        remembered.map(|r| json!({ "with": r.get("with").cloned().unwrap_or(Value::Null), "paths": r.get("paths").cloned().unwrap_or(json!([])) }))
    });
    let mut entry = obj(&entry_for(run, now));
    if f.auto {
        entry.insert("auto".into(), json!(true));
    }
    if let Some(a) = f.approved.as_ref().filter(|a| !a.is_empty()) {
        entry.insert("approved".into(), json!(a));
    }
    if let Some(m) = mark {
        entry.insert("overlap".into(), m);
    }
    let mut out: Vec<Value> = entries.iter().filter(|e| id_of(e) != id).cloned().collect();
    out.push(Value::Object(entry));
    Ok(out)
}

/// `unqueue()`: an entry out of the queue; its run waits as ready again.
pub fn unqueue(entries: &[Value], id: &str) -> Vec<Value> {
    entries.iter().filter(|e| id_of(e) != id).cloned().collect()
}

/// `rejoins()`: whether a "fix it" run that settled ready goes back in the
/// queue on its own; Err carries why not.
pub fn rejoins(review: &Value, entry: &Value) -> Result<(), String> {
    match str_at(review, "verdict") {
        Some("auto") => return Ok(()),
        Some("land") => {
            return if truthy_at(entry, "auto") {
                Err(
                    "the fix changed more than docs, comments or format, so it needs your land"
                        .into(),
                )
            } else {
                Ok(())
            };
        }
        _ => {}
    }
    let approved = truthy_at(entry, "approved");
    if approved && entry.get("approved") == review.get("sensitiveId") {
        return Ok(());
    }
    Err(if approved {
        "the fix changed the sensitive files you approved; look again".into()
    } else {
        "the fix touches sensitive files; look at them and approve".into()
    })
}

/// `BRANCH_BUSY`: the refusal while a writer works on a branch.
pub const BRANCH_BUSY: &str = "a run is working on this branch; say to it instead";

/// `PR_HELD`: the refusal while the PR watch holds a branch's open PR.
pub const PR_HELD: &str =
    "it has an open pull request; comment on the PR and the PR watch fixes it";

/// `FollowupHolds`: what else keeps a follow-up off a branch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FollowupHolds {
    pub pr: bool,
    pub flow_stopped: bool,
}

/// `entryRefusal()`: why a branch's landing entry keeps a later writer off
/// the branch, or None.
pub fn entry_refusal(entry: Option<&Value>) -> Option<String> {
    let e = entry?;
    if state(e) == "landed" {
        return Some("it has landed".into());
    }
    if in_queue(e) {
        return Some(format!(
            "it is in the landing queue ({}); wait for it, or drop it from the queue first",
            field(e, "state")
        ));
    }
    if sent_back(e) {
        return Some(format!(
            "it was sent back ({}); fix it from the landing queue instead",
            field(e, "state")
        ));
    }
    None
}

/// `followupRefusal()`: why a later run with a person's words may not start
/// on a branch, as a status and words, or None when it may.
pub fn followup_refusal(
    rec: Option<&Value>,
    entry: Option<&Value>,
    busy: bool,
    id: &str,
    holds: FollowupHolds,
) -> Option<(u16, String)> {
    if rec.is_none() {
        return Some((
            404,
            format!("canopy holds no branch {id}; it was dropped or never ran"),
        ));
    }
    if busy {
        return Some((409, BRANCH_BUSY.into()));
    }
    if let Some(held) = entry_refusal(entry) {
        return Some((409, held));
    }
    if holds.flow_stopped {
        return Some((409, "its flow is stopped; pick the flow up instead".into()));
    }
    if holds.pr {
        return Some((409, PR_HELD.into()));
    }
    None
}

/// `pickupRefusal()`: why a stopped branch flow may not be picked up now.
pub fn pickup_refusal(entry: Option<&Value>, busy: bool, pr_held: bool) -> Option<String> {
    if busy {
        return Some(BRANCH_BUSY.into());
    }
    entry_refusal(entry).or_else(|| pr_held.then(|| PR_HELD.into()))
}

/// `canLand()`: whether "land" may queue a run as sorted now; `approve` is
/// the id the sheet was opened with.
pub fn can_land(review: &Value, approve: Option<&str>) -> Result<(), LandError> {
    if str_at(review, "verdict") != Some("approve") {
        return Ok(());
    }
    let Some(approve) = approve.filter(|a| !a.is_empty()) else {
        return Err(LandError::new(format!(
            "it {}; look at the files and approve",
            review_word(review)
        )));
    };
    if Some(approve) != str_at(review, "sensitiveId") {
        return Err(LandError::new(
            "the branch changed since you looked; look again",
        ));
    }
    Ok(())
}

/// `reviewWord()`: what a sort says, with its why.
pub fn review_word(r: &Value) -> String {
    let why = if truthy_at(r, "why") {
        format!(": {}", field(r, "why"))
    } else {
        String::new()
    };
    match str_at(r, "verdict") {
        Some("auto") => "lands on its own".into(),
        Some("land") => format!("needs your land{why}"),
        _ => {
            let n = list_at(r, "files")
                .iter()
                .filter(|f| truthy_at(f, "sensitive"))
                .count();
            if n > 0 {
                format!(
                    "needs your approval: {n} sensitive file{}",
                    if n == 1 { "" } else { "s" }
                )
            } else {
                format!("needs your approval{why}")
            }
        }
    }
}

/// `addNotice()`: a notice at the head of the list, the newest fifty kept.
pub fn add_notice(list: &[Value], n: Value) -> Vec<Value> {
    let id = id_of(&n).to_string();
    let mut out = vec![n];
    out.extend(list.iter().filter(|x| id_of(x) != id).cloned());
    out.truncate(MAX_NOTICES);
    out
}

/// `landAllPick()`: a repo's ready runs not in the queue yet, split as
/// "land all" takes them. A run with a PR is neither.
pub fn land_all_pick(runs: &[Value], entries: &[Value], repo_id: &str) -> (Vec<Value>, Vec<Value>) {
    let has: Vec<&str> = entries
        .iter()
        .filter(|e| str_at(e, "repoId") == Some(repo_id))
        .map(id_of)
        .collect();
    let ready: Vec<&Value> = runs
        .iter()
        .filter(|r| {
            str_at(r, "repoId") == Some(repo_id)
                && state(r) == "ready"
                && r.get("pr").is_none()
                && !has.contains(&id_of(r))
        })
        .collect();
    let approve = |r: &Value| r.get("review").and_then(|x| str_at(x, "verdict")) == Some("approve");
    (
        ready
            .iter()
            .filter(|r| !approve(r))
            .map(|r| (*r).clone())
            .collect(),
        ready
            .iter()
            .filter(|r| approve(r))
            .map(|r| (*r).clone())
            .collect(),
    )
}

/// `stoppedWhole()`: a run a restart stopped whose worktree the hub last
/// found whole.
pub fn stopped_whole(r: &Value) -> bool {
    state(r) == "stopped"
        && r.get("whole")
            .and_then(|w| w.get("ok"))
            .and_then(Value::as_bool)
            == Some(true)
}

/// `byOrder()`: by when each joined, then by id.
fn by_order(mut list: Vec<&Value>) -> Vec<&Value> {
    list.sort_by(|a, b| {
        let d =
            num_at(a, "queuedAt").unwrap_or(f64::NAN) - num_at(b, "queuedAt").unwrap_or(f64::NAN);
        // `d || localeCompare`: zero and NaN fall through to the ids
        if d < 0.0 {
            std::cmp::Ordering::Less
        } else if d > 0.0 {
            std::cmp::Ordering::Greater
        } else {
            locale_cmp(id_of(a), id_of(b))
        }
    });
    list
}

/// `nextEntry()`: the entry the loop takes next in one repo, the first
/// queued one in order. Waiting entries keep their place but are passed
/// over.
pub fn next_entry<'a>(entries: &'a [Value], repo_id: &str) -> Option<&'a Value> {
    by_order(
        entries
            .iter()
            .filter(|e| str_at(e, "repoId") == Some(repo_id) && state(e) == "queued")
            .collect(),
    )
    .first()
    .copied()
}

/// `stripReason()`
fn strip_reason(e: &Value) -> Map<String, Value> {
    let mut m = obj(e);
    for k in ["reason", "files", "gate"] {
        m.shift_remove(k);
    }
    m
}

fn requeued(e: &Value, now: f64) -> Value {
    let mut m = strip_reason(e);
    m.insert("state".into(), json!("queued"));
    m.insert("updatedAt".into(), num(now));
    Value::Object(m)
}

/// `retryWaiting()`: waiting entries go back to queued at their old place.
pub fn retry_waiting(entries: &[Value], repo_id: &str, now: f64) -> Vec<Value> {
    entries
        .iter()
        .map(|e| {
            if str_at(e, "repoId") == Some(repo_id) && state(e) == "waiting" {
                requeued(e, now)
            } else {
                e.clone()
            }
        })
        .collect()
}

/// `holdAll()`: every queued entry in a repo holds with the same reason.
pub fn hold_all(entries: &[Value], repo_id: &str, why: &str, now: f64) -> Vec<Value> {
    entries
        .iter()
        .map(|e| {
            if str_at(e, "repoId") == Some(repo_id) && state(e) == "queued" {
                advance(e, &LandEvent::Hold(why.into()), now)
            } else {
                e.clone()
            }
        })
        .collect()
}

/// `restartWorking()`: entries a restart cut off mid-turn start again.
pub fn restart_working(entries: &[Value], now: f64) -> Vec<Value> {
    entries
        .iter()
        .map(|e| {
            if working(e) {
                requeued(e, now)
            } else {
                e.clone()
            }
        })
        .collect()
}

/// `pruneLanded()`: landed entries past the newest `KEEP_LANDED` per repo
/// are dropped.
pub fn prune_landed(entries: &[Value]) -> Vec<Value> {
    let mut by_repo: Vec<(String, Vec<&Value>)> = vec![];
    for e in entries.iter().filter(|e| state(e) == "landed") {
        let repo = field(e, "repoId");
        match by_repo.iter_mut().find(|(r, _)| *r == repo) {
            Some((_, list)) => list.push(e),
            None => by_repo.push((repo, vec![e])),
        }
    }
    let mut keep: Vec<&str> = vec![];
    for (_, mut list) in by_repo {
        let at = |e: &Value| num_at(e, "landedAt").unwrap_or(0.0);
        list.sort_by(|a, b| {
            (at(b) - at(a))
                .partial_cmp(&0.0)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        keep.extend(list.iter().take(KEEP_LANDED).map(|e| id_of(e)));
    }
    entries
        .iter()
        .filter(|e| state(e) != "landed" || keep.contains(&id_of(e)))
        .cloned()
        .collect()
}

/// `landAnyway()`: resume only an explicit judge hold, without changing
/// its place in the queue.
pub fn land_anyway(entries: &[Value], id: &str, now: f64) -> Result<Vec<Value>, LandError> {
    let Some(entry) = entries.iter().find(|e| id_of(e) == id) else {
        return Err(LandError::with("no entry by that id", 404));
    };
    if state(entry) != "judge" {
        return Err(LandError::new("it is not held for a judge"));
    }
    Ok(entries
        .iter()
        .map(|e| {
            if id_of(e) != id {
                return e.clone();
            }
            let mut m = strip_reason(e);
            m.insert("state".into(), json!("queued"));
            m.insert("skipJudge".into(), json!(true));
            m.insert("updatedAt".into(), num(now));
            Value::Object(m)
        })
        .collect())
}

/// `queueOf()`: a repo's queue in order: the entries in it, not the sent
/// back or landed.
pub fn queue_of<'a>(entries: &'a [Value], repo_id: &str) -> Vec<&'a Value> {
    by_order(
        entries
            .iter()
            .filter(|e| str_at(e, "repoId") == Some(repo_id) && in_queue(e))
            .collect(),
    )
}

/// `ordinal()`: 1st, 2nd, 3rd, then 4th and on (11th, 21th: the
/// TypeScript's own words).
fn ordinal(n: usize) -> String {
    match n {
        1 => "1st".into(),
        2 => "2nd".into(),
        3 => "3rd".into(),
        _ => format!("{n}th"),
    }
}

/// `landWord()`: an entry's state in a few words.
pub fn land_word(e: &Value, entries: &[Value]) -> String {
    let gate = || str_at(e, "gate");
    match state(e) {
        "queued" => {
            let repo = str_at(e, "repoId").unwrap_or("");
            let id = str_at(e, "id");
            let pos = queue_of(entries, repo)
                .iter()
                .position(|x| str_at(x, "id") == id)
                .map_or(0, |i| i + 1);
            if pos > 0 {
                format!("queued {}", ordinal(pos))
            } else {
                "queued".into()
            }
        }
        "gate" => format!("gate: {}", gate().unwrap_or("?")),
        "scenarios" => format!("scenario: {}", gate().unwrap_or("?")),
        "judge" => "needs a judge".into(),
        "setup" => "setting up".into(),
        "landing" => "landing".into(),
        "red" => format!("red: {}", gate().unwrap_or("gate")),
        "moved" => "main kept moving".into(),
        _ => field(e, "state"),
    }
}

/// `landCounts()`: how many entries a repo has in its queue and sent back.
pub fn land_counts(entries: &[Value], repo_id: &str) -> (usize, usize) {
    let mut queued = 0;
    let mut back = 0;
    for e in entries
        .iter()
        .filter(|e| str_at(e, "repoId") == Some(repo_id))
    {
        if in_queue(e) {
            queued += 1;
        } else if sent_back(e) {
            back += 1;
        }
    }
    (queued, back)
}

/// `fixPrompt()`: the message a "fix it" run starts with, the reason the
/// entry came back.
pub fn fix_prompt(e: &Value) -> String {
    let branch = field(e, "branch");
    let target = field(e, "target");
    let head = format!("canopy's landing queue sent this branch ({branch}) back");
    let overlap = e.get("overlap").filter(|o| o.is_object()).map(|o| {
        let paths: Vec<String> = list_at(o, "paths")
            .iter()
            .map(|p| crate::js::template(Some(p)))
            .collect();
        format!(
            "canopy saw {} editing these files while you worked: {}.",
            field(o, "with"),
            paths.join(", ")
        )
    });
    let inline = overlap
        .as_ref()
        .map(|s| format!(" {s}"))
        .unwrap_or_default();
    let block = overlap
        .as_ref()
        .map(|s| format!("{s}\n\n"))
        .unwrap_or_default();
    // `e.reason ?? ""`
    let reason = e
        .get("reason")
        .filter(|v| !v.is_null())
        .map(|v| crate::js::template(Some(v)))
        .unwrap_or_default();
    match state(e) {
        "conflict" => {
            let files: Vec<String> = list_at(e, "files")
                .iter()
                .map(|p| crate::js::template(Some(p)))
                .collect();
            format!(
                "{head}: rebasing it onto {target} conflicts in {}.{inline} Rebase it onto {target} yourself, resolve the conflicts, run the checks, and commit. Do not push.",
                files.join(", ")
            )
        }
        "red" => {
            let gate = str_at(e, "gate");
            if gate.is_some_and(|g| g.starts_with(SCORE_GATE)) {
                return format!(
                    "{head}: its holdout scenarios scored {} after a rebase onto {target}. The scenarios are kept outside the repository and are not shown; the end of what each one observed, and what the judge said, is below:\n\n{reason}\n\n{block}Rebase onto {target}, fix what the output shows, run the repo's checks, and commit. Do not push.",
                    field(e, "gate")
                );
            }
            if let Some(scenario) = scenario_of(gate) {
                return format!(
                    "{head}: scenario {scenario} failed after a rebase onto {target}. The scenario is kept outside the repository and is not shown; the end of what it observed is below:\n\n{reason}\n\n{block}Rebase onto {target}, fix what the output shows, run the repo's checks, and commit. Do not push."
                );
            }
            format!(
                "{head}: the {} gate failed after a rebase onto {target}. The end of its output:\n\n{reason}\n\n{block}Rebase onto {target}, fix what failed, run that gate again, and commit. Do not push.",
                gate.unwrap_or("")
            )
        }
        "moved" => format!(
            "{head}: {target} kept moving while its gates ran.{inline} Rebase it onto {target}, run the checks, and commit. Do not push."
        ),
        _ => format!("{head}. Look at why, fix it, and commit. Do not push."),
    }
}

#[cfg(test)]
mod tests;
