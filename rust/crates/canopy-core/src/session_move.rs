//! Moving an agent session to another machine (`src/core/move.ts`): the
//! transcript's working folders rewritten from the source repo's path to the
//! target's, and the file put where the target's harness looks for it. Claude
//! files a conversation under the folder of its `cwd`; Codex by day, with
//! `cwd` in its `session_meta` line. Only `cwd` fields move: message text and
//! tool input keep the paths they had, since that is what was said.

use crate::js::stringify;
use crate::pathx::{dirname, join, js_len, normalize};
use crate::sessions::{is_session_id, project_folder};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::fmt;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

/// The largest transcript a move carries (64 MiB of UTF-16 code units).
pub const MOVE_MAX: usize = 64 * 1024 * 1024;

const SPLIT: &str = "this machine already has a different copy of that conversation";

/// Kind of working-copy change in a move plan (`MoveFile["change"]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MoveChange {
    Added,
    Modified,
    Deleted,
    Renamed,
}

/// One changed file in a move plan (`MoveFile` in `src/core/types.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveFile {
    pub path: String,
    pub change: MoveChange,
    /// The path a rename had.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

/// Result of parsing `git status --porcelain=v1 -z --untracked-files=all --ignored=traditional`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveFileList {
    pub files: Vec<MoveFile>,
    pub changed: usize,
    pub ignored: usize,
}

/// A move plan's file list from `git status --porcelain=v1 -z
/// --untracked-files=all --ignored=traditional`: each change named the way the
/// working-copy snapshot carries it, ignored entries only counted. A rename or
/// copy in either column is followed by the path it had. A file added and then
/// deleted is in neither HEAD nor the working copy, so it moves nothing and is
/// left out.
pub fn move_file_list(status: &str) -> MoveFileList {
    let mut files = Vec::new();
    let mut changed = 0usize;
    let mut ignored = 0usize;
    let parts: Vec<&str> = status.split('\0').collect();
    let mut i = 0;
    while i < parts.len() {
        let e = parts[i];
        i += 1;
        let mut chars = e.chars();
        let (Some(x), Some(y), Some(_)) = (chars.next(), chars.next(), chars.next()) else {
            continue;
        };
        let path = chars.as_str();
        if path.is_empty() {
            continue;
        }
        if x == '!' && y == '!' {
            ignored += 1;
            continue;
        }
        let file = if x == 'R' || y == 'R' {
            let from = parts.get(i).copied().unwrap_or("").to_string();
            i += 1;
            Some(MoveFile {
                path: path.to_string(),
                change: MoveChange::Renamed,
                from: Some(from),
            })
        } else if x == 'C' || y == 'C' {
            i += 1; // the copy's source path
            Some(MoveFile {
                path: path.to_string(),
                change: MoveChange::Added,
                from: None,
            })
        } else if x == '?' && y == '?' {
            Some(MoveFile {
                path: path.to_string(),
                change: MoveChange::Added,
                from: None,
            })
        } else if x == 'A' && y == 'D' {
            None
        } else if x == 'D' || y == 'D' {
            Some(MoveFile {
                path: path.to_string(),
                change: MoveChange::Deleted,
                from: None,
            })
        } else if x == 'A' {
            Some(MoveFile {
                path: path.to_string(),
                change: MoveChange::Added,
                from: None,
            })
        } else {
            Some(MoveFile {
                path: path.to_string(),
                change: MoveChange::Modified,
                from: None,
            })
        };
        if let Some(f) = file {
            changed += 1;
            if files.len() < 200 {
                files.push(f);
            }
        }
    }
    MoveFileList {
        files,
        changed,
        ignored,
    }
}

/// A refusal with the HTTP status the route answers with (`MoveError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveError {
    pub status: u16,
    pub message: String,
}

impl MoveError {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

impl fmt::Display for MoveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for MoveError {}

/// Error returned by [`transcript_conflict`] and [`place_transcript`]: either
/// a semantic [`MoveError`] (HTTP 400/409/413/501) or an underlying I/O error
/// (e.g. `EACCES` on an unreadable existing transcript).
#[derive(Debug)]
pub enum PlaceError {
    Move(MoveError),
    Io(io::Error),
}

impl PlaceError {
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Move(e) => Some(e.status),
            Self::Io(_) => None,
        }
    }

    pub fn io_kind(&self) -> Option<io::ErrorKind> {
        match self {
            Self::Io(e) => Some(e.kind()),
            Self::Move(_) => None,
        }
    }
}

impl fmt::Display for PlaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Move(e) => e.fmt(f),
            Self::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for PlaceError {}

impl From<MoveError> for PlaceError {
    fn from(err: MoveError) -> Self {
        Self::Move(err)
    }
}

impl From<io::Error> for PlaceError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// `cwd` from the source repo to the target's: the repo itself and anything
/// under it; any other folder as it was.
pub fn move_path(cwd: &str, from: &str, to: &str) -> String {
    if cwd == from {
        return to.to_string();
    }
    if let Some(rest) = cwd.strip_prefix(from).filter(|r| r.starts_with('/')) {
        return format!("{to}{rest}");
    }
    cwd.to_string()
}

/// The `cwd` values a record carries: Claude's top-level one, Codex's in its
/// payload.
fn cwds_of(rec: &Value) -> Vec<String> {
    let Some(obj) = rec.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(top) = obj.get("cwd").and_then(Value::as_str) {
        out.push(top.to_string());
    }
    if let Some(inner) = obj
        .get("payload")
        .and_then(Value::as_object)
        .and_then(|p| p.get("cwd"))
        .and_then(Value::as_str)
    {
        out.push(inner.to_string());
    }
    out
}

/// The record with only its own `cwd` fields moved (top-level and payload).
fn move_cwds(rec: &Value, from: &str, to: &str) -> Value {
    let Some(obj) = rec.as_object() else {
        return rec.clone();
    };
    let mut out = obj.clone();
    if let Some(cwd) = out.get("cwd").and_then(Value::as_str).map(String::from) {
        out.insert("cwd".into(), Value::String(move_path(&cwd, from, to)));
    }
    if let Some(payload) = out.get("payload").and_then(Value::as_object).cloned()
        && let Some(cwd) = payload.get("cwd").and_then(Value::as_str).map(String::from)
    {
        let mut next_payload = payload;
        next_payload.insert("cwd".into(), Value::String(move_path(&cwd, from, to)));
        out.insert("payload".into(), Value::Object(next_payload));
    }
    Value::Object(out)
}

/// Every line checked as JSON and its own `cwd` fields moved. A line is edited
/// in place when that gives exactly the right record, so the rest stays byte
/// for byte; otherwise it is written out again.
pub fn rewrite_transcript(text: &str, from: &str, to: &str) -> Result<String, MoveError> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    let trailing = lines.last() == Some(&"");
    if trailing {
        lines.pop();
    }
    let mut out = Vec::with_capacity(lines.len());
    for (i, line) in lines.iter().enumerate() {
        let rec: Value = serde_json::from_str(line).map_err(|_| {
            MoveError::new(
                400,
                format!("line {} of the transcript is not JSON (cut off?)", i + 1),
            )
        })?;
        let mut next = (*line).to_string();
        let mut moves = false;
        let mut seen = HashSet::new();
        for cwd in cwds_of(&rec) {
            if !seen.insert(cwd.clone()) {
                continue;
            }
            let moved = move_path(&cwd, from, to);
            if moved == cwd {
                continue;
            }
            moves = true;
            let key = format!("\"cwd\":{}", serde_json::to_string(&cwd).unwrap());
            if let Some(at) = next.find(&key) {
                let repl = format!("\"cwd\":{}", serde_json::to_string(&moved).unwrap());
                next = format!("{}{}{}", &next[..at], repl, &next[at + key.len()..]);
            }
        }
        if moves {
            let want = move_cwds(&rec, from, to);
            let parsed_next = serde_json::from_str::<Value>(&next).ok();
            if parsed_next.as_ref() != Some(&want) {
                next = stringify(&want);
            }
        }
        out.push(next);
    }
    let mut joined = out.join("\n");
    if trailing {
        joined.push('\n');
    }
    Ok(joined)
}

static CODEX_ROLLOUT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9]{4}/[0-9]{2}/[0-9]{2}/rollout-[^/]+\.jsonl$").unwrap());

fn codex_name(name: &str, session: &str) -> bool {
    CODEX_ROLLOUT_RE.is_match(name)
        && name.ends_with(&format!("-{session}.jsonl"))
        && normalize(name) == name
}

fn default_home() -> String {
    std::env::var("HOME")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/".into())
}

fn default_claude_home() -> String {
    std::env::var("CLAUDE_CONFIG_DIR")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| join(&default_home(), ".claude"))
}

fn default_codex_home() -> String {
    std::env::var("CODEX_HOME")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| join(&default_home(), ".codex"))
}

/// Optional override homes for Claude and Codex transcript storage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlaceHomes {
    pub claude: Option<String>,
    pub codex: Option<String>,
}

/// Input for [`transcript_conflict`] and [`place_transcript`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceTranscript {
    pub harness: String,
    pub session: String,
    pub text: String,
    pub name: String,
    pub to: String,
    pub homes: PlaceHomes,
}

/// Output of [`place_transcript`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacedTranscript {
    pub file: String,
    pub replaced: bool,
}

struct Placing {
    file: String,
    had: Option<String>,
    split: bool,
}

async fn placing(o: &PlaceTranscript) -> Result<Placing, PlaceError> {
    if o.harness == "antigravity" {
        return Err(MoveError::new(501, "Antigravity session moves are unavailable").into());
    }
    if !is_session_id(&o.session) {
        return Err(MoveError::new(400, "session must be a session id").into());
    }
    let text_units = if o.text.is_ascii() {
        o.text.len()
    } else {
        js_len(&o.text)
    };
    if text_units > MOVE_MAX {
        return Err(MoveError::new(413, "the transcript is over 64 MB").into());
    }
    let file = if o.harness == "codex" {
        if !codex_name(&o.name, &o.session) {
            return Err(MoveError::new(400, "not a codex rollout name for that session").into());
        }
        let home = o.homes.codex.clone().unwrap_or_else(default_codex_home);
        join(&join(&home, "sessions"), &o.name)
    } else {
        let home = o.homes.claude.clone().unwrap_or_else(default_claude_home);
        join(
            &join(&join(&home, "projects"), &project_folder(&o.to)),
            &format!("{}.jsonl", o.session),
        )
    };
    let had = match tokio::fs::read_to_string(&file).await {
        Ok(content) => Some(content),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => return Err(PlaceError::Io(err)),
    };
    let split = match &had {
        Some(h) if h != &o.text => {
            !(o.text.starts_with(h.as_str()) && (h.is_empty() || h.ends_with('\n')))
        }
        _ => false,
    };
    Ok(Placing { file, had, split })
}

/// Why [`place_transcript`] would refuse this transcript, or `None` when it
/// would write it; writes nothing. A move asks before it lands any work, so a
/// refusal leaves the target as it was. Errors as `place_transcript` does for
/// a bad session id, size, codex name, or I/O error.
pub async fn transcript_conflict(o: &PlaceTranscript) -> Result<Option<String>, PlaceError> {
    Ok(if placing(o).await?.split {
        Some(SPLIT.to_string())
    } else {
        None
    })
}

/// Writes the transcript where the target's harness finds it, refusing a copy
/// that has split from this one.
pub async fn place_transcript(o: &PlaceTranscript) -> Result<PlacedTranscript, PlaceError> {
    let p = placing(o).await?;
    if p.split {
        return Err(MoveError::new(409, SPLIT).into());
    }
    tokio::fs::create_dir_all(dirname(&p.file)).await?;
    let tmp = format!("{}.moving-{}", p.file, std::process::id());
    tokio::fs::write(&tmp, &o.text).await?;
    tokio::fs::rename(&tmp, &p.file).await?;
    Ok(PlacedTranscript {
        file: p.file,
        replaced: p.had.is_some(),
    })
}

/// The size of a file in bytes, `None` when it is not there.
pub async fn size_of(file: &str) -> Option<u64> {
    tokio::fs::metadata(file).await.ok().map(|m| m.len())
}

/// What runs in a pane right now (`Harness | null | "unread"` in TS).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaneAgent {
    Harness(String),
    Shell,
    Unread,
}

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What a stop needs of a pane: keys in, and which agent runs there now.
pub trait PaneDriver: Send + Sync {
    fn keys<'a>(&'a self, keys: &'a [&'a str], literal: bool) -> BoxFut<'a, ()>;
    fn agent<'a>(&'a self) -> BoxFut<'a, PaneAgent>;
}

/// The command each harness quits on (`QUIT` in `src/core/move.ts`).
pub fn quit_command(harness: &str) -> &'static str {
    match harness {
        "codex" => "/quit",
        _ => "/exit",
    }
}

/// Timing options for [`end_agent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndAgentOptions {
    pub wait_ms: u64,
    pub beat_ms: u64,
}

impl Default for EndAgentOptions {
    fn default() -> Self {
        Self {
            wait_ms: 20_000,
            beat_ms: 300,
        }
    }
}

async fn back_at_shell(pane: &dyn PaneDriver, until: Instant, beat: Duration) -> bool {
    while Instant::now() < until {
        if pane.agent().await == PaneAgent::Shell {
            return true;
        }
        tokio::time::sleep(beat).await;
    }
    false
}

/// Quits the agent in a pane the way a person would. Escape stops a turn in
/// progress. Ctrl-C clears a half-typed draft (and Codex at an empty prompt
/// quits on Ctrl-C alone). Then the quit command, and Enter on its own.
/// Returns `Ok(true)` once back at the shell, `Ok(false)` on timeout, or
/// `Err(MoveError(409, ...))` if tmux would not read the pane or another
/// harness is running.
pub async fn end_agent(
    pane: &dyn PaneDriver,
    harness: &str,
    opts: EndAgentOptions,
) -> Result<bool, MoveError> {
    let beat = Duration::from_millis(opts.beat_ms);
    let wait = Duration::from_millis(opts.wait_ms);
    match pane.agent().await {
        PaneAgent::Unread => {
            return Err(MoveError::new(
                409,
                "tmux would not say what runs in that shell; nothing was touched",
            ));
        }
        PaneAgent::Shell => return Ok(true),
        PaneAgent::Harness(now) if now != harness => {
            return Err(MoveError::new(
                409,
                format!("{now} runs in that shell, not {harness}"),
            ));
        }
        PaneAgent::Harness(_) => {}
    }
    pane.keys(&["Escape"], false).await;
    tokio::time::sleep(beat).await;
    pane.keys(&["C-c"], false).await;
    if back_at_shell(pane, Instant::now() + beat * 3, beat).await {
        return Ok(true);
    }
    pane.keys(&[quit_command(harness)], true).await;
    tokio::time::sleep(beat).await;
    pane.keys(&["Enter"], false).await;
    Ok(back_at_shell(pane, Instant::now() + wait, beat).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::sync::Mutex;

    const S: &str = "0f5e2c1a-1111-4222-8333-444455556666";
    const FROM: &str = "/Users/e/dev/app";
    const TO: &str = "/home/e/dev/app";

    #[test]
    fn move_path_moves_repo_and_children_not_siblings() {
        assert_eq!(move_path(FROM, FROM, TO), TO);
        assert_eq!(
            move_path(&format!("{FROM}/ui/src"), FROM, TO),
            format!("{TO}/ui/src")
        );
        assert_eq!(move_path(&format!("{FROM}2"), FROM, TO), format!("{FROM}2"));
        assert_eq!(move_path("/tmp", FROM, TO), "/tmp");
    }

    #[test]
    fn rewrite_transcript_claude_moves_top_level_cwd_only() {
        let line = json!({
            "type": "user",
            "cwd": format!("{FROM}/ui"),
            "message": { "content": format!("look at {FROM}/x.ts") }
        })
        .to_string();
        let out = rewrite_transcript(&format!("{line}\n"), FROM, TO).unwrap();
        let rec: Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(rec["cwd"], format!("{TO}/ui"));
        assert_eq!(rec["message"]["content"], format!("look at {FROM}/x.ts"));
        assert!(out.ends_with('\n'));
    }

    #[test]
    fn rewrite_transcript_codex_moves_payload_cwd() {
        let meta =
            json!({ "type": "session_meta", "payload": { "id": S, "cwd": FROM } }).to_string();
        let turn = json!({ "type": "turn_context", "payload": { "cwd": format!("{FROM}/a") } })
            .to_string();
        let out = rewrite_transcript(&format!("{meta}\n{turn}\n"), FROM, TO).unwrap();
        let recs: Vec<Value> = out
            .trim()
            .split('\n')
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(recs[0]["payload"]["cwd"], TO);
        assert_eq!(recs[1]["payload"]["cwd"], format!("{TO}/a"));
    }

    #[test]
    fn rewrite_transcript_refuses_invalid_json_line() {
        let good = json!({ "cwd": FROM }).to_string();
        let err = rewrite_transcript(&format!("{good}\n{{\"cwd\":\"/Us"), FROM, TO).unwrap_err();
        assert_eq!(err.status, 400);
        assert!(err.message.contains("line 2"));
    }

    #[test]
    fn rewrite_transcript_moves_cwd_with_odd_spacing() {
        let spaced = format!(r#"{{"type":"user","cwd": "{FROM}"}}"#);
        let out = rewrite_transcript(&format!("{spaced}\n"), FROM, TO).unwrap();
        let rec: Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(rec["cwd"], TO);
    }

    #[test]
    fn rewrite_transcript_leaves_nested_cwd_alone() {
        let from_q = serde_json::to_string(FROM).unwrap();
        let line = format!(
            r#"{{"message":{{"content":[{{"input":{{"cwd":{from_q}}}}}]}},"cwd":{from_q}}}"#
        );
        let out = rewrite_transcript(&format!("{line}\n"), FROM, TO).unwrap();
        let rec: Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(rec["cwd"], TO);
        assert_eq!(rec["message"]["content"][0]["input"]["cwd"], FROM);
    }

    #[test]
    fn rewrite_transcript_unchanged_line_is_byte_for_byte() {
        let line = r#"{"type":"summary","summary":"caf\u00e9"}"#;
        assert_eq!(
            rewrite_transcript(&format!("{line}\n"), FROM, TO).unwrap(),
            format!("{line}\n")
        );
    }

    fn homes(scratch: &str) -> PlaceHomes {
        PlaceHomes {
            claude: Some(join(scratch, "claude")),
            codex: Some(join(scratch, "codex")),
        }
    }

    #[tokio::test]
    async fn place_transcript_claude_prefix_split_and_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = dir.path().to_string_lossy().into_owned();

        let first = place_transcript(&PlaceTranscript {
            harness: "claude".into(),
            session: S.into(),
            text: "{}\n".into(),
            name: format!("{S}.jsonl"),
            to: TO.into(),
            homes: homes(&scratch),
        })
        .await
        .unwrap();
        let expected_file = join(
            &join(&join(&scratch, "claude/projects"), &project_folder(TO)),
            &format!("{S}.jsonl"),
        );
        assert_eq!(first.file, expected_file);
        assert!(!first.replaced);
        assert_eq!(fs::read_to_string(&first.file).unwrap(), "{}\n");
        assert_eq!(size_of(&first.file).await, Some(3));

        // Prefix replacement succeeds
        let second = place_transcript(&PlaceTranscript {
            harness: "claude".into(),
            session: S.into(),
            text: "{}\n{}\n".into(),
            name: format!("{S}.jsonl"),
            to: TO.into(),
            homes: homes(&scratch),
        })
        .await
        .unwrap();
        assert!(second.replaced);

        // Split copy refused with 409
        let split = place_transcript(&PlaceTranscript {
            harness: "claude".into(),
            session: S.into(),
            text: "{\"a\":1}\n".into(),
            name: format!("{S}.jsonl"),
            to: TO.into(),
            homes: homes(&scratch),
        })
        .await
        .unwrap_err();
        assert_eq!(split.status(), Some(409));

        // transcript_conflict answers without writing
        let was = fs::read_to_string(&expected_file).unwrap();
        assert_eq!(
            transcript_conflict(&PlaceTranscript {
                harness: "claude".into(),
                session: S.into(),
                text: format!("{was}{{}}\n"),
                name: format!("{S}.jsonl"),
                to: TO.into(),
                homes: homes(&scratch),
            })
            .await
            .unwrap(),
            None
        );
        assert_eq!(
            transcript_conflict(&PlaceTranscript {
                harness: "claude".into(),
                session: S.into(),
                text: was.clone(),
                name: format!("{S}.jsonl"),
                to: TO.into(),
                homes: homes(&scratch),
            })
            .await
            .unwrap(),
            None
        );
        let conflict = transcript_conflict(&PlaceTranscript {
            harness: "claude".into(),
            session: S.into(),
            text: "{\"a\":1}\n".into(),
            name: format!("{S}.jsonl"),
            to: TO.into(),
            homes: homes(&scratch),
        })
        .await
        .unwrap();
        assert!(conflict.unwrap().contains("different copy"));
        assert_eq!(fs::read_to_string(&expected_file).unwrap(), was);
        assert_eq!(
            transcript_conflict(&PlaceTranscript {
                harness: "claude".into(),
                session: "0e0e0e0e-0000-4000-8000-000000000000".into(),
                text: "{}\n".into(),
                name: format!("{S}.jsonl"),
                to: TO.into(),
                homes: homes(&scratch),
            })
            .await
            .unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn place_transcript_codex_antigravity_validation_and_cap() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = dir.path().to_string_lossy().into_owned();

        let name = format!("2026/10/10/rollout-2026-10-10T09-00-00-{S}.jsonl");
        let got = place_transcript(&PlaceTranscript {
            harness: "codex".into(),
            session: S.into(),
            text: "{}\n".into(),
            name: name.clone(),
            to: TO.into(),
            homes: homes(&scratch),
        })
        .await
        .unwrap();
        assert_eq!(got.file, join(&join(&scratch, "codex/sessions"), &name));

        // Antigravity -> 501
        let agy = PlaceTranscript {
            harness: "antigravity".into(),
            session: S.into(),
            text: "{}\n".into(),
            name: format!("{S}.jsonl"),
            to: TO.into(),
            homes: homes(&scratch),
        };
        let err = place_transcript(&agy).await.unwrap_err();
        assert_eq!(err.status(), Some(501));
        assert_eq!(err.to_string(), "Antigravity session moves are unavailable");
        assert_eq!(
            transcript_conflict(&agy).await.unwrap_err().status(),
            Some(501)
        );

        // Bad codex names -> 400
        for bad_name in [
            "../../x.jsonl".to_string(),
            format!("2026/10/10/rollout-x-{}.jsonl", "1".repeat(8)),
        ] {
            let err = place_transcript(&PlaceTranscript {
                harness: "codex".into(),
                session: S.into(),
                text: "{}\n".into(),
                name: bad_name,
                to: TO.into(),
                homes: homes(&scratch),
            })
            .await
            .unwrap_err();
            assert_eq!(err.status(), Some(400));
        }

        // Over 64 MB -> 413
        let big = "x".repeat(MOVE_MAX + 1);
        let err = place_transcript(&PlaceTranscript {
            harness: "claude".into(),
            session: S.into(),
            text: big,
            name: format!("{S}.jsonl"),
            to: TO.into(),
            homes: homes(&scratch),
        })
        .await
        .unwrap_err();
        assert_eq!(err.status(), Some(413));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unreadable_existing_transcript_is_refused_and_preserved() {
        use std::os::unix::fs::PermissionsExt;
        if rustix::process::getuid().is_root() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let home = join(&dir.path().to_string_lossy(), "unreadable");
        let pdir = join(&join(&home, "projects"), &project_folder(TO));
        fs::create_dir_all(&pdir).unwrap();
        let file = join(&pdir, &format!("{S}.jsonl"));
        let original = "{\"different\":\"conversation\"}\n";
        fs::write(&file, original).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o0)).unwrap();

        let at = PlaceTranscript {
            harness: "claude".into(),
            session: S.into(),
            text: "{}\n".into(),
            name: format!("{S}.jsonl"),
            to: TO.into(),
            homes: PlaceHomes {
                claude: Some(home),
                codex: None,
            },
        };
        let conflict_err = transcript_conflict(&at).await.unwrap_err();
        let place_err = place_transcript(&at).await.unwrap_err();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();

        assert_eq!(
            conflict_err.io_kind(),
            Some(io::ErrorKind::PermissionDenied)
        );
        assert_eq!(place_err.io_kind(), Some(io::ErrorKind::PermissionDenied));
        assert_eq!(fs::read_to_string(&file).unwrap(), original);
    }

    struct FakePaneState {
        agent: Option<String>,
        draft: String,
        exits: bool,
        sent: Vec<Vec<String>>,
        said: Vec<String>,
        reads: usize,
        read_override: Option<Box<dyn FnMut(usize) -> PaneAgent + Send>>,
    }

    struct FakePane(Mutex<FakePaneState>);

    impl FakePane {
        fn new(
            runs: Option<&str>,
            exits: bool,
            draft: &str,
            read_override: Option<Box<dyn FnMut(usize) -> PaneAgent + Send>>,
        ) -> Self {
            Self(Mutex::new(FakePaneState {
                agent: runs.map(String::from),
                draft: draft.to_string(),
                exits,
                sent: Vec::new(),
                said: Vec::new(),
                reads: 0,
                read_override,
            }))
        }

        fn sent(&self) -> Vec<Vec<String>> {
            self.0.lock().unwrap().sent.clone()
        }

        fn said(&self) -> Vec<String> {
            self.0.lock().unwrap().said.clone()
        }
    }

    impl PaneDriver for FakePane {
        fn keys<'a>(&'a self, keys: &'a [&'a str], literal: bool) -> BoxFut<'a, ()> {
            let owned: Vec<String> = keys.iter().map(|s| (*s).to_string()).collect();
            Box::pin(async move {
                let mut st = self.0.lock().unwrap();
                let mut record = Vec::new();
                if literal {
                    record.push("-l".to_string());
                }
                record.extend(owned.iter().cloned());
                st.sent.push(record);
                let Some(agent) = st.agent.clone() else {
                    return;
                };
                if literal {
                    for k in &owned {
                        st.draft.push_str(k);
                    }
                } else if owned.first().map(String::as_str) == Some("C-c") {
                    if st.draft.is_empty() && agent == "codex" && st.exits {
                        st.agent = None;
                    }
                    st.draft.clear();
                } else if owned.first().map(String::as_str) == Some("Enter") {
                    if st.draft == quit_command(&agent) && st.exits {
                        st.agent = None;
                    } else if !st.draft.is_empty() {
                        let draft = st.draft.clone();
                        st.said.push(draft);
                    }
                    st.draft.clear();
                }
            })
        }

        fn agent<'a>(&'a self) -> BoxFut<'a, PaneAgent> {
            Box::pin(async move {
                let mut st = self.0.lock().unwrap();
                st.reads += 1;
                let n = st.reads;
                if let Some(f) = st.read_override.as_mut() {
                    return f(n);
                }
                match &st.agent {
                    Some(a) => PaneAgent::Harness(a.clone()),
                    None => PaneAgent::Shell,
                }
            })
        }
    }

    const QUICK: EndAgentOptions = EndAgentOptions {
        wait_ms: 200,
        beat_ms: 1,
    };

    #[tokio::test]
    async fn end_agent_claude_escape_ctrl_c_exit_enter() {
        let pane = FakePane::new(Some("claude"), true, "", None);
        assert!(end_agent(&pane, "claude", QUICK).await.unwrap());
        assert_eq!(
            pane.sent(),
            vec![
                vec!["Escape"],
                vec!["C-c"],
                vec!["-l", "/exit"],
                vec!["Enter"]
            ]
        );
        assert!(pane.said().is_empty());
    }

    #[tokio::test]
    async fn end_agent_clears_half_typed_draft() {
        let pane = FakePane::new(Some("claude"), true, "also fix the", None);
        assert!(end_agent(&pane, "claude", QUICK).await.unwrap());
        assert!(pane.said().is_empty());
    }

    #[tokio::test]
    async fn end_agent_codex_at_empty_prompt_quits_on_ctrl_c() {
        let pane = FakePane::new(Some("codex"), true, "", None);
        assert!(end_agent(&pane, "codex", QUICK).await.unwrap());
        assert_eq!(pane.sent(), vec![vec!["Escape"], vec!["C-c"]]);
    }

    #[tokio::test]
    async fn end_agent_codex_with_draft_quits_with_slash_quit() {
        let pane = FakePane::new(Some("codex"), true, "and then", None);
        assert!(end_agent(&pane, "codex", QUICK).await.unwrap());
        assert!(
            pane.sent()
                .contains(&vec!["-l".to_string(), "/quit".to_string()])
        );
        assert!(pane.said().is_empty());
    }

    #[tokio::test]
    async fn end_agent_nothing_running_sends_no_keys() {
        let pane = FakePane::new(None, true, "", None);
        assert!(end_agent(&pane, "claude", QUICK).await.unwrap());
        assert!(pane.sent().is_empty());
    }

    #[tokio::test]
    async fn end_agent_unread_pane_refused_before_any_key() {
        let pane = FakePane::new(
            Some("claude"),
            true,
            "",
            Some(Box::new(|_| PaneAgent::Unread)),
        );
        let err = end_agent(&pane, "claude", QUICK).await.unwrap_err();
        assert_eq!(err.status, 409);
        assert!(pane.sent().is_empty());
    }

    #[tokio::test]
    async fn end_agent_failed_read_while_waiting_is_not_shell() {
        let pane = FakePane::new(
            Some("claude"),
            false,
            "",
            Some(Box::new(|n| {
                if n == 1 {
                    PaneAgent::Harness("claude".into())
                } else {
                    PaneAgent::Unread
                }
            })),
        );
        assert!(!end_agent(&pane, "claude", QUICK).await.unwrap());
    }

    #[tokio::test]
    async fn end_agent_times_out_when_agent_never_exits() {
        let pane = FakePane::new(Some("claude"), false, "", None);
        assert!(!end_agent(&pane, "claude", QUICK).await.unwrap());
    }

    #[tokio::test]
    async fn end_agent_other_harness_refused_before_any_key() {
        let pane = FakePane::new(Some("codex"), true, "", None);
        let err = end_agent(&pane, "claude", QUICK).await.unwrap_err();
        assert_eq!(err.status, 409);
        assert!(pane.sent().is_empty());
    }

    fn z(entries: &[&str]) -> String {
        format!("{}\0", entries.join("\0"))
    }

    #[test]
    fn move_file_list_names_each_change() {
        let r = move_file_list(&z(&[
            " M changed.txt",
            "?? new.txt",
            " D gone.txt",
            "D  staged-gone.txt",
            "A  added.txt",
            "AM added-then-edited.txt",
            "MD edited-then-gone.txt",
        ]));
        assert_eq!(
            serde_json::to_value(&r.files).unwrap(),
            json!([
                { "path": "changed.txt", "change": "modified" },
                { "path": "new.txt", "change": "added" },
                { "path": "gone.txt", "change": "deleted" },
                { "path": "staged-gone.txt", "change": "deleted" },
                { "path": "added.txt", "change": "added" },
                { "path": "added-then-edited.txt", "change": "added" },
                { "path": "edited-then-gone.txt", "change": "deleted" },
            ])
        );
        assert_eq!(r.changed, 7);
    }

    #[test]
    fn move_file_list_renames_carry_from() {
        let r = move_file_list(&z(&[
            "R  to.txt",
            "from.txt",
            " R wt-to.txt",
            "wt-from.txt",
            " M after.txt",
        ]));
        assert_eq!(
            serde_json::to_value(&r.files).unwrap(),
            json!([
                { "path": "to.txt", "change": "renamed", "from": "from.txt" },
                { "path": "wt-to.txt", "change": "renamed", "from": "wt-from.txt" },
                { "path": "after.txt", "change": "modified" },
            ])
        );
        assert_eq!(r.changed, 3);
    }

    #[test]
    fn move_file_list_copy_is_added_and_skips_source() {
        let r = move_file_list(&z(&["C  copy.txt", "orig.txt", "?? x"]));
        assert_eq!(
            serde_json::to_value(&r.files).unwrap(),
            json!([
                { "path": "copy.txt", "change": "added" },
                { "path": "x", "change": "added" },
            ])
        );
    }

    #[test]
    fn move_file_list_counts_ignored_and_skips_added_then_deleted() {
        let r = move_file_list(&z(&["!! .env", "!! node_modules/", "AD never.txt", " M a"]));
        assert_eq!(
            serde_json::to_value(&r).unwrap(),
            json!({
                "files": [{ "path": "a", "change": "modified" }],
                "changed": 1,
                "ignored": 2,
            })
        );
    }

    #[test]
    fn move_file_list_caps_at_200_but_counts_all() {
        let entries: Vec<String> = (0..250).map(|i| format!("?? f{i}")).collect();
        let refs: Vec<&str> = entries.iter().map(String::as_str).collect();
        let r = move_file_list(&z(&refs));
        assert_eq!(r.files.len(), 200);
        assert_eq!(r.changed, 250);
    }
}
