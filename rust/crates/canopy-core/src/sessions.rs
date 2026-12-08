//! Agent conversations on this machine (`src/core/sessions.ts`), so one
//! started in any shell, on any device, can be picked back up in another.
//! Claude Code keeps each one as `<session id>.jsonl` under
//! `~/.claude/projects/<folder>/`, the folder being the working directory
//! with every character that is not a letter or digit turned into `-`. Codex
//! keeps a rollout per session under `$CODEX_HOME/sessions/YYYY/MM/DD/`,
//! filed by day rather than by folder, with the folder in its first line.
//! Only the head of a file is read: the first prompt and any summary are
//! near the top, and a long conversation runs to megabytes.

use crate::harness::{resume_argv, with_provider_file};
use crate::host::shell_line;
use crate::js::slice_units;
use crate::pathx::{join, js_len, js_squash_ws, js_trim, relative};
use crate::store::providers_dir;
use crate::types::now_ms;
use futures_util::stream::{self, StreamExt};
use jiff::civil::Date;
use jiff::{Span, Timestamp, tz::TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::sync::{LazyLock, Mutex};
use tokio::io::AsyncReadExt;

/// how many conversations a repo's list offers, newest first
pub const SESSION_LIMIT: usize = 20;

/// how much of each Claude file is read for its first prompt
const HEAD_BYTES: usize = 64 * 1024;

/// how long a prompt line may run before it is clipped
const PROMPT_CHARS: usize = 160;

/// Codex only files the last thirty local calendar days when it lists
/// sessions (`CODEX_DAYS`).
pub const CODEX_DAYS: i32 = 30;

/// Codex writes its whole system prompt into the first line, which runs to
/// tens of kilobytes, and the first typed prompt can sit past a hundred
/// more; the folder check needs only the first line, the prompt this much.
const CODEX_META_BYTES: usize = 64 * 1024;
const CODEX_HEAD_BYTES: usize = 256 * 1024;

/// rollouts read at once: a month of them can run to hundreds, and one
/// open file each at a time would run into the process's limit (EMFILE)
const CODEX_READS: usize = 16;

/// One agent conversation started at a repo on the backend (`AgentSession` in `types.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentSession {
    pub harness: String,
    pub id: String,
    /// when its file was last written, unix ms (including the filesystem's
    /// fractional milliseconds, as Bun's `mtimeMs` does)
    pub at: f64,
    /// the file's size in bytes
    pub size: u64,
    pub prompt: Option<String>,
    pub summary: Option<String>,
    pub branch: Option<String>,
}

/// What the head of one Claude session file says (`parseSessionHead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionHead {
    pub prompt: Option<String>,
    pub summary: Option<String>,
    pub branch: Option<String>,
}

/// What a Codex rollout's first line (`session_meta`) says (`CodexMeta`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexMeta {
    pub id: String,
    pub cwd: String,
    /// "cli", "vscode", "exec", or "other"
    pub source: String,
    pub branch: Option<String>,
}

/// What the lines after a Codex rollout's meta say (`parseCodexHead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexHead {
    pub prompt: Option<String>,
    pub turns: bool,
}

/// A transcript file path paired with the relative name a move carries it under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptFile {
    pub file: String,
    pub name: String,
}

/// `isSessionId()`: a lowercase uuid, as both harnesses name a session
/// (`/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/`).
pub fn is_session_id(v: &str) -> bool {
    let groups: Vec<&str> = v.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(g, n)| g.len() == n && g.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

/// Claude Code's project-folder spelling: every non-ASCII-alphanumeric UTF-16
/// code unit becomes one `-`, as `/[^A-Za-z0-9]/g` does for the paths canopy
/// hands it. The regex has no `u` flag, so a non-BMP scalar becomes two `-`
/// characters, too.
pub fn project_folder(path: &str) -> String {
    path.encode_utf16()
        .map(|c| {
            if c <= 0x7f && (c as u8).is_ascii_alphanumeric() {
                char::from(c as u8)
            } else {
                '-'
            }
        })
        .collect()
}

fn env_value(env: &[(String, String)], name: &str) -> Option<String> {
    env.iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.clone())
        .or_else(|| std::env::var(name).ok())
}

fn home_dir(env: &[(String, String)]) -> String {
    env_value(env, "HOME")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "/".into())
}

/// where Claude Code keeps its state: `$CLAUDE_CONFIG_DIR`, else `~/.claude`
pub fn claude_home() -> String {
    claude_home_in(&[])
}

/// Environment-parameterized form of [`claude_home`].
pub fn claude_home_in(env: &[(String, String)]) -> String {
    env_value(env, "CLAUDE_CONFIG_DIR")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| join(&home_dir(env), ".claude"))
}

/// where Codex keeps its state: `$CODEX_HOME`, else `~/.codex`
pub fn codex_home() -> String {
    codex_home_in(&[])
}

/// Environment-parameterized form of [`codex_home`].
pub fn codex_home_in(env: &[(String, String)]) -> String {
    env_value(env, "CODEX_HOME")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| join(&home_dir(env), ".codex"))
}

fn clip_prompt(s: &str) -> String {
    if js_len(s) > PROMPT_CHARS {
        format!("{}…", slice_units(s, 0, Some(PROMPT_CHARS - 1)))
    } else {
        s.to_string()
    }
}

/// the text of a user message, or `None` for one that is a tool result,
/// a slash command or harness chatter rather than something typed
fn typed(message: Option<&Value>) -> Option<String> {
    let message = message?.as_object()?;
    let text = match message.get("content") {
        Some(Value::String(s)) => Some(s.as_str()),
        Some(Value::Array(parts)) => parts.iter().find_map(|part| {
            let part = part.as_object()?;
            (part.get("type").and_then(Value::as_str) == Some("text"))
                .then(|| part.get("text").and_then(Value::as_str))
                .flatten()
        }),
        _ => None,
    }?;
    let line = js_trim(&js_squash_ws(text)).to_string();
    if line.is_empty() || line.starts_with('<') || line.starts_with("Caveat:") {
        return None;
    }
    Some(line)
}

/// What the head of one Claude session file says: its first typed prompt, a
/// summary line if Claude Code wrote one, and the branch it was on. The
/// last line of the head may be cut mid-record and is skipped when it does
/// not parse.
pub fn parse_session_head(text: &str) -> SessionHead {
    let mut prompt: Option<String> = None;
    let mut summary: Option<String> = None;
    let mut branch: Option<String> = None;
    for raw in text.split('\n') {
        if js_trim(raw).is_empty() {
            continue;
        }
        let Ok(rec) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        let Some(obj) = rec.as_object() else {
            continue;
        };
        if summary.as_deref().is_none_or(str::is_empty)
            && obj.get("type").and_then(Value::as_str) == Some("summary")
            && let Some(s) = obj.get("summary").and_then(Value::as_str)
        {
            summary = Some(s.to_string());
        }
        if branch.is_none()
            && let Some(b) = obj
                .get("gitBranch")
                .and_then(Value::as_str)
                .filter(|b| !b.is_empty())
        {
            branch = Some(b.to_string());
        }
        if prompt.is_none()
            && obj.get("type").and_then(Value::as_str) == Some("user")
            && obj.get("isMeta") != Some(&Value::Bool(true))
        {
            prompt = typed(obj.get("message"));
        }
        if prompt.as_deref().is_some_and(|p| !p.is_empty())
            && summary.as_deref().is_some_and(|s| !s.is_empty())
            && branch.is_some()
        {
            break;
        }
    }
    SessionHead {
        prompt: prompt.filter(|p| !p.is_empty()).map(|p| clip_prompt(&p)),
        summary: summary.filter(|s| !s.is_empty()).map(|s| clip_prompt(&s)),
        branch,
    }
}

/// The settings' harness picking the conversation back up with the repo's
/// flags: `claude … --resume <id>`, `codex resume … <id>`.
pub fn resume_line(session: &str, agent: &Value, env: &[(String, String)]) -> String {
    resume_line_with_providers(session, agent, &providers_dir(), env)
}

/// Explicit-providers-dir form of [`resume_line`].
pub fn resume_line_with_providers(
    session: &str,
    agent: &Value,
    providers: &str,
    env: &[(String, String)],
) -> String {
    let pf = with_provider_file(agent, Some(providers));
    shell_line(&resume_argv(agent, &[], pf.as_deref(), session, env))
}

fn modified_key(metadata: &std::fs::Metadata) -> ((i64, i64), f64) {
    // `mtimeMs` is computed from the two stat fields in Bun. Keep the same
    // floating-point evaluation order; converting the total nanoseconds
    // first rounds differently for some real files at current epoch values.
    let seconds = metadata.mtime();
    let nanos = metadata.mtime_nsec();
    (
        (seconds, nanos),
        seconds as f64 * 1000.0 + nanos as f64 / 1_000_000.0,
    )
}

async fn head(file: &str, bytes: usize) -> Option<String> {
    let f = tokio::fs::File::open(file).await.ok()?;
    let mut buf = Vec::with_capacity(bytes.min(HEAD_BYTES));
    f.take(bytes as u64).read_to_end(&mut buf).await.ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// The Claude Code conversations started in `path` on this machine, newest
/// first, at most `limit`. A folder Claude Code has never run in has none.
pub async fn claude_sessions(path: &str, limit: usize, home: Option<&str>) -> Vec<AgentSession> {
    let home = home.map(String::from).unwrap_or_else(claude_home);
    let dir = join(&join(&home, "projects"), &project_folder(path));
    let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
        return vec![];
    };
    let mut files = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_suffix(".jsonl") else {
            continue;
        };
        if !is_session_id(id) {
            continue;
        }
        let metadata = match tokio::fs::metadata(join(&dir, &name)).await {
            Ok(m) if m.is_file() && m.len() > 0 => m,
            _ => continue,
        };
        let (key, at_ms) = modified_key(&metadata);
        files.push((key, at_ms, metadata.len(), id.to_string()));
    }
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    let mut out = Vec::new();
    for (_, at, size, id) in files {
        if out.len() >= limit {
            break;
        }
        let text = head(&join(&dir, &format!("{id}.jsonl")), HEAD_BYTES)
            .await
            .unwrap_or_default();
        let facts = parse_session_head(&text);
        if facts.prompt.is_none() && facts.summary.is_none() {
            continue;
        }
        out.push(AgentSession {
            harness: "claude".into(),
            id,
            at,
            size,
            prompt: facts.prompt,
            summary: facts.summary,
            branch: facts.branch,
        });
    }
    out
}

/// whether `session` is one of the Claude conversations started in `path`
pub async fn has_claude_session(path: &str, session: &str, home: Option<&str>) -> bool {
    if !is_session_id(session) {
        return false;
    }
    let home = home.map(String::from).unwrap_or_else(claude_home);
    let file = join(
        &join(&join(&home, "projects"), &project_folder(path)),
        &format!("{session}.jsonl"),
    );
    tokio::fs::metadata(file).await.is_ok_and(|m| m.is_file())
}

/* ---------- codex: rollouts filed by day ---------- */

/// What a rollout's first line (`session_meta`) says, or `None` for a file
/// that is not a session canopy offers: unreadable, not a session, or a
/// subagent's (codex's own reviewer runs), which nobody resumes.
pub fn parse_codex_meta(line: &str) -> Option<CodexMeta> {
    let rec: Value = serde_json::from_str(line).ok()?;
    let obj = rec.as_object()?;
    if obj.get("type").and_then(Value::as_str) != Some("session_meta") {
        return None;
    }
    let p = obj.get("payload")?.as_object()?;
    let id = p.get("id").and_then(Value::as_str)?;
    let cwd = p.get("cwd").and_then(Value::as_str)?;
    if !is_session_id(id) || cwd.is_empty() {
        return None;
    }
    let source = p.get("source");
    if source
        .and_then(Value::as_object)
        .is_some_and(|s| s.contains_key("subagent"))
    {
        return None;
    }
    let branch = p
        .get("git")
        .and_then(Value::as_object)
        .and_then(|g| g.get("branch"))
        .and_then(Value::as_str)
        .filter(|b| !b.is_empty())
        .map(String::from);
    Some(CodexMeta {
        id: id.into(),
        cwd: cwd.into(),
        source: source
            .and_then(Value::as_str)
            .unwrap_or("other")
            .to_string(),
        branch,
    })
}

/// The first thing typed into a codex session, from the lines after its
/// meta: a `user_message` event, or a user message item that is not one of
/// the harness's own `<environment_context>`-style blocks. Also whether it
/// has any turn at all, since a session opened and quit has only its meta.
/// A last line cut mid-record is skipped.
pub fn parse_codex_head(text: &str) -> CodexHead {
    let mut turns = false;
    for raw in text.split('\n').skip(1) {
        if js_trim(raw).is_empty() {
            continue;
        }
        let Ok(rec) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        let Some(obj) = rec.as_object() else {
            continue;
        };
        let Some(p) = obj.get("payload").and_then(Value::as_object) else {
            continue;
        };
        let rec_type = obj.get("type").and_then(Value::as_str);
        if matches!(rec_type, Some("response_item" | "event_msg")) {
            turns = true;
        }
        let mut msg: Option<&str> = None;
        if rec_type == Some("event_msg")
            && p.get("type").and_then(Value::as_str) == Some("user_message")
            && let Some(m) = p.get("message").and_then(Value::as_str)
        {
            msg = Some(m);
        }
        if rec_type == Some("response_item")
            && p.get("type").and_then(Value::as_str) == Some("message")
            && p.get("role").and_then(Value::as_str) == Some("user")
            && let Some(parts) = p.get("content").and_then(Value::as_array)
        {
            for part in parts {
                if let Some(t) = part.as_object()
                    && matches!(
                        t.get("type").and_then(Value::as_str),
                        Some("input_text" | "text")
                    )
                    && let Some(s) = t.get("text").and_then(Value::as_str)
                {
                    msg = Some(s);
                    break;
                }
            }
        }
        let Some(msg) = msg else {
            continue;
        };
        let line = js_trim(&js_squash_ws(msg)).to_string();
        if line.is_empty() || line.starts_with('<') {
            continue;
        }
        return CodexHead {
            prompt: Some(clip_prompt(&line)),
            turns: true,
        };
    }
    CodexHead {
        prompt: None,
        turns,
    }
}

/// The day folders a rollout from the last `days` days is filed under,
/// newest first, by the local calendar codex files them by.
pub fn codex_day_dirs(now: i64, days: i32) -> Vec<String> {
    let Ok(ts) = Timestamp::from_millisecond(now) else {
        return vec![];
    };
    let today = ts.to_zoned_datetime(TimeZone::system()).date();
    codex_day_dirs_from(today, days)
}

/// Calendar-date form of [`codex_day_dirs`].
pub fn codex_day_dirs_from(today: Date, days: i32) -> Vec<String> {
    let mut out = Vec::with_capacity(days.max(0) as usize);
    for i in 0..days {
        if let Ok(d) = today.checked_add(Span::new().days(-i64::from(i))) {
            out.push(format!("{:04}/{:02}/{:02}", d.year(), d.month(), d.day()));
        }
    }
    out
}

#[derive(Debug, Clone)]
struct CodexSeen {
    mtime_key: (i64, i64),
    mtime_ms: f64,
    size: u64,
    meta: Option<CodexMeta>,
    head: Option<CodexHead>,
}

static CODEX_SEEN: LazyLock<Mutex<HashMap<String, CodexSeen>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

async fn codex_file(file: &str) -> Option<CodexSeen> {
    let metadata = tokio::fs::metadata(file).await.ok()?;
    if !metadata.is_file() {
        return None;
    }
    let (mtime_key, mtime_ms) = modified_key(&metadata);
    let size = metadata.len();
    {
        let cache = CODEX_SEEN
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(was) = cache.get(file)
            && was.mtime_key == mtime_key
            && was.size == size
        {
            return Some(was.clone());
        }
    }
    let mut chunk = head(file, CODEX_META_BYTES).await?;
    if !chunk.is_empty() && !chunk.contains('\n') {
        chunk = head(file, CODEX_HEAD_BYTES).await?;
    }
    let first_line = chunk.split('\n').next().unwrap_or("");
    let seen = CodexSeen {
        mtime_key,
        mtime_ms,
        size,
        meta: parse_codex_meta(first_line),
        head: None,
    };
    let mut cache = CODEX_SEEN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.insert(file.to_string(), seen.clone());
    Some(seen)
}

async fn typed_head(file: &str, seen: &CodexSeen) -> Option<CodexHead> {
    let h = match &seen.head {
        Some(h) => h.clone(),
        None => {
            let text = head(file, CODEX_HEAD_BYTES).await?;
            let parsed = parse_codex_head(&text);
            let mut cache = CODEX_SEEN
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(entry) = cache.get_mut(file)
                && entry.mtime_key == seen.mtime_key
                && entry.size == seen.size
            {
                entry.head = Some(parsed.clone());
            }
            parsed
        }
    };
    (h.prompt.is_some() || h.turns).then_some(h)
}

fn is_rollout(name: &str) -> bool {
    name.strip_prefix("rollout-")
        .and_then(|n| n.strip_suffix(".jsonl"))
        .is_some_and(|n| !n.is_empty())
}

async fn codex_rollouts(path: &str, home: &str, now: i64) -> Vec<(String, CodexSeen, CodexMeta)> {
    let root = join(home, "sessions");
    let mut files = Vec::new();
    for day in codex_day_dirs(now, CODEX_DAYS) {
        let dir = join(&root, &day);
        let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
            continue;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_rollout(&name) {
                files.push(join(&dir, &name));
            }
        }
    }
    let read: Vec<(String, Option<CodexSeen>)> = stream::iter(files)
        .map(|file| async move {
            let s = codex_file(&file).await;
            (file, s)
        })
        .buffer_unordered(CODEX_READS)
        .collect()
        .await;
    let mut mine: Vec<(String, CodexSeen, CodexMeta)> = read
        .into_iter()
        .filter_map(|(file, s)| {
            let s = s?;
            let meta = s.meta.clone()?;
            (meta.cwd == path).then_some((file, s, meta))
        })
        .collect();
    mine.sort_by_key(|(_, s, _)| std::cmp::Reverse(s.mtime_key));
    mine
}

/// The Codex sessions started in `path` on this machine in the last
/// `CODEX_DAYS`, newest first, at most `limit`; a subagent's and one with
/// nothing typed in it are left out.
pub async fn codex_sessions(
    path: &str,
    limit: usize,
    home: Option<&str>,
    now: Option<i64>,
) -> Vec<AgentSession> {
    let home = home.map(String::from).unwrap_or_else(codex_home);
    let now = now.unwrap_or_else(now_ms);
    let mine = codex_rollouts(path, &home, now).await;
    let mut out = Vec::new();
    for (file, s, meta) in mine {
        if out.len() >= limit {
            break;
        }
        let Some(typed) = typed_head(&file, &s).await else {
            continue;
        };
        out.push(AgentSession {
            harness: "codex".into(),
            id: meta.id,
            at: s.mtime_ms,
            size: s.size,
            prompt: typed.prompt,
            summary: None,
            branch: meta.branch,
        });
    }
    out
}

/// whether `session` is one of the codex sessions started in `path`
pub async fn has_codex_session(
    path: &str,
    session: &str,
    home: Option<&str>,
    now: Option<i64>,
) -> bool {
    if !is_session_id(session) {
        return false;
    }
    codex_sessions(path, usize::MAX, home, now)
        .await
        .iter()
        .any(|s| s.id == session)
}

/// Both harnesses' conversations at `path`, newest first, at most `limit`.
pub async fn agent_sessions(path: &str, limit: usize) -> Vec<AgentSession> {
    let (c, x) = tokio::join!(
        claude_sessions(path, limit, None),
        codex_sessions(path, limit, None, None),
    );
    let mut all = c;
    all.extend(x);
    // JavaScript's Array#sort is stable, and `at` is Bun's fractional
    // `mtimeMs`; total_cmp gives the same descending order without dropping
    // the sub-millisecond part to an integer.
    all.sort_by(|a, b| b.at.total_cmp(&a.at));
    all.truncate(limit);
    all
}

/// whether `session` is a conversation of `harness` started in `path`
pub async fn has_agent_session(harness: &str, path: &str, session: &str) -> bool {
    match harness {
        "antigravity" => false,
        "codex" => has_codex_session(path, session, None, None).await,
        _ => has_claude_session(path, session, None).await,
    }
}

/// The newest transcript for `harness` in `path`, using the environment the
/// shell server inherited. Claude's empty sessions are skipped; Codex's
/// newest rollout is selected from the last thirty local calendar days, as
/// `newestTranscript` does. Antigravity has no local transcript lookup.
pub async fn newest_transcript(
    harness: &str,
    path: &str,
    env: &[(String, String)],
) -> Option<String> {
    newest_transcript_at(harness, path, env, now_ms()).await
}

/// Testable form of [`newest_transcript`] with a supplied clock.
pub async fn newest_transcript_at(
    harness: &str,
    path: &str,
    env: &[(String, String)],
    now: i64,
) -> Option<String> {
    match harness {
        "claude" => {
            newest_transcript_in("claude", path, Some(&claude_home_in(env)), None, Some(now)).await
        }
        "codex" => {
            newest_transcript_in("codex", path, None, Some(&codex_home_in(env)), Some(now)).await
        }
        _ => None,
    }
}

/// Home-override form of [`newest_transcript`].
pub async fn newest_transcript_in(
    harness: &str,
    path: &str,
    claude_home_override: Option<&str>,
    codex_home_override: Option<&str>,
    now: Option<i64>,
) -> Option<String> {
    if harness == "antigravity" {
        return None;
    }
    if harness == "codex" {
        let home = codex_home_override
            .map(String::from)
            .unwrap_or_else(codex_home);
        let now = now.unwrap_or_else(now_ms);
        return codex_rollouts(path, &home, now)
            .await
            .into_iter()
            .next()
            .map(|(file, _, _)| file);
    }
    let home = claude_home_override
        .map(String::from)
        .unwrap_or_else(claude_home);
    let newest = claude_sessions(path, 1, Some(&home))
        .await
        .into_iter()
        .next()?;
    Some(join(
        &join(&join(&home, "projects"), &project_folder(path)),
        &format!("{}.jsonl", newest.id),
    ))
}

/// The file `session` of `harness` is kept in for `path` on this machine,
/// with the name a move carries it under: `<id>.jsonl` for Claude, the
/// path under `sessions/` for Codex. `None` when there is none, and for a
/// Codex rollout with nothing typed in it, which the target's resume would
/// not find among its sessions (`codex_sessions` leaves it out).
pub async fn transcript_file(
    harness: &str,
    path: &str,
    session: &str,
    claude_home_override: Option<&str>,
    codex_home_override: Option<&str>,
    now: Option<i64>,
) -> Option<TranscriptFile> {
    if !is_session_id(session) || harness == "antigravity" {
        return None;
    }
    if harness == "codex" {
        let home = codex_home_override
            .map(String::from)
            .unwrap_or_else(codex_home);
        let now = now.unwrap_or_else(now_ms);
        let (file, s, _) = codex_rollouts(path, &home, now)
            .await
            .into_iter()
            .find(|(_, _, meta)| meta.id == session)?;
        typed_head(&file, &s).await?;
        let name = relative(&join(&home, "sessions"), &file);
        return Some(TranscriptFile { file, name });
    }
    let home = claude_home_override
        .map(String::from)
        .unwrap_or_else(claude_home);
    let file = join(
        &join(&join(&home, "projects"), &project_folder(path)),
        &format!("{session}.jsonl"),
    );
    let meta = tokio::fs::metadata(&file).await.ok()?;
    meta.is_file().then(|| TranscriptFile {
        file,
        name: format!("{session}.jsonl"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::default_agent;
    use jiff::civil::DateTime;
    use serde_json::json;
    use std::fs::File;
    use std::path::Path;
    use std::time::{Duration, SystemTime};

    const A: &str = "0f5e2c1a-1111-4222-8333-444455556666";
    const B: &str = "9a8b7c6d-aaaa-4bbb-8ccc-ddddeeeeffff";
    const C: &str = "12345678-0000-4000-8000-000000000000";

    const X: &str = "01a0938a-afea-7710-9c30-f6d510a9d23e";
    const Y: &str = "01a0939c-5183-7e53-9449-e35b72645d29";
    const Z: &str = "01a0939c-5185-7dc0-aa1b-1e2472587235";
    const SUB: &str = "01a0939c-518a-79b0-a27d-f424b7577e49";
    const OLD: &str = "01a0939c-518f-7a83-ae7b-636505b61f4f";

    fn line(v: Value) -> String {
        v.to_string()
    }

    fn set_mtime_ms(path: &Path, ms: u64) {
        set_mtime_ms_fractional(path, ms as f64);
    }

    fn set_mtime_ms_fractional(path: &Path, ms: f64) {
        let delta = Duration::from_secs_f64(ms.abs() / 1_000.0);
        let at = if ms.is_sign_negative() {
            SystemTime::UNIX_EPOCH.checked_sub(delta).unwrap()
        } else {
            SystemTime::UNIX_EPOCH + delta
        };
        File::open(path).unwrap().set_modified(at).unwrap();
    }

    fn local_ms(year: i16, month: i8, day: i8, hour: i8) -> i64 {
        let dt = DateTime::new(year, month, day, hour, 0, 0, 0).unwrap();
        TimeZone::system()
            .to_ambiguous_zoned_datetime(dt)
            .compatible()
            .unwrap()
            .timestamp()
            .as_millisecond()
    }

    fn codex_meta_line(id: &str, cwd: &str, source: Value, git: Option<Value>) -> String {
        let mut payload = serde_json::Map::new();
        payload.insert("id".into(), json!(id));
        payload.insert("session_id".into(), json!(id));
        payload.insert("timestamp".into(), json!("2026-09-27T00:20:04.910Z"));
        payload.insert("cwd".into(), json!(cwd));
        payload.insert("originator".into(), json!("codex-tui"));
        payload.insert("cli_version".into(), json!("0.158.0"));
        payload.insert("source".into(), source);
        payload.insert(
            "base_instructions".into(),
            json!({ "text": "x".repeat(20_000) }),
        );
        if let Some(g) = git {
            payload.insert("git".into(), g);
        }
        line(json!({
            "timestamp": "2026-09-27T00:20:37.125Z",
            "type": "session_meta",
            "payload": Value::Object(payload),
        }))
    }

    fn env_item(cwd: &str) -> String {
        line(json!({
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "user",
                "content": [{ "type": "input_text", "text": format!("<environment_context>\n  <cwd>{cwd}</cwd>\n</environment_context>") }]
            }
        }))
    }

    fn typed_item(text: &str) -> String {
        line(json!({
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "user",
                "content": [{ "type": "input_text", "text": text }]
            }
        }))
    }

    fn user_msg(text: &str) -> String {
        line(json!({
            "type": "event_msg",
            "payload": { "type": "user_message", "message": text }
        }))
    }

    // which conversations a repo has
    #[test]
    fn a_folder_is_filed_under_its_path_with_every_non_alphanumeric_as_a_dash() {
        assert_eq!(
            project_folder("/Users/eric/dev/my_app.v2"),
            "-Users-eric-dev-my-app-v2"
        );
        assert_eq!(project_folder("/tmp/é😀/app"), "-tmp-----app");
    }

    #[test]
    fn a_session_id_is_a_lowercase_uuid_nothing_else() {
        assert!(is_session_id(A));
        for bad in [
            "",
            &A.to_uppercase(),
            "../etc/passwd",
            &format!("{A} ; rm -rf /"),
            "0f5e2c1a-1111-4222-8333-44445555666",
            "0f5e2c1a11114222833344445555666600000",
            "0f5e2c1a-1111-4222-8333-444455556666-0",
        ] {
            assert!(!is_session_id(bad), "{bad}");
        }
    }

    #[test]
    fn the_head_gives_the_first_typed_prompt_skipping_commands_meta_and_tool_results() {
        let text = [
            line(json!({ "type": "summary", "summary": "Fix the flaky scan", "leafUuid": "x" })),
            line(json!({ "type": "user", "isMeta": true, "message": { "role": "user", "content": "Caveat: the messages below…" } })),
            line(json!({ "type": "user", "message": { "role": "user", "content": "<command-name>/clear</command-name>" } })),
            line(json!({ "type": "user", "gitBranch": "main", "message": { "role": "user", "content": [{ "type": "text", "text": "  why is the\n scan slow?  " }] } })),
            line(json!({ "type": "user", "message": { "role": "user", "content": "second" } })),
            r#"{"type":"assistant","cut mid-rec"#.to_string(),
        ]
        .join("\n");
        assert_eq!(
            parse_session_head(&text),
            SessionHead {
                prompt: Some("why is the scan slow?".into()),
                summary: Some("Fix the flaky scan".into()),
                branch: Some("main".into()),
            }
        );
    }

    #[test]
    fn a_tool_result_is_not_a_prompt_and_a_long_prompt_is_clipped() {
        let long = "x".repeat(400);
        let text = [
            line(json!({ "type": "user", "message": { "role": "user", "content": [{ "type": "tool_result", "content": "ok" }] } })),
            line(json!({ "type": "user", "message": { "role": "user", "content": long } })),
        ]
        .join("\n");
        let h = parse_session_head(&text);
        let p = h.prompt.unwrap();
        assert_eq!(js_len(&p), 160);
        assert!(p.ends_with('…'));
        assert_eq!(h.summary, None);
    }

    #[test]
    fn the_resume_line_carries_the_repos_flags_and_the_id_last() {
        let def = default_agent();
        assert!(resume_line(A, &def, &[]).contains(&format!("--resume {A}")));
        let mut opus = def.clone();
        opus["model"] = json!("opus");
        let l = resume_line(A, &opus, &[]);
        assert!(l.starts_with("claude "));
        assert!(l.contains("--model opus"));
        assert!(l.ends_with(&format!("--resume {A}")));
    }

    #[test]
    fn codex_resumes_through_its_subcommand_the_id_last() {
        let mut codex = default_agent();
        codex["harness"] = json!("codex");
        codex["model"] = json!("gpt-5.5");
        assert_eq!(
            resume_line(A, &codex, &[]),
            format!(
                "codex resume -m gpt-5.5 --dangerously-bypass-approvals-and-sandbox --no-daemon {A}"
            )
        );
    }

    #[test]
    fn a_claude_provider_rides_as_this_machines_settings_file() {
        let mut local = default_agent();
        local["provider"] = json!("local");
        let dir = "/cfg/providers";
        assert_eq!(
            resume_line_with_providers(A, &local, dir, &[]),
            format!(
                "claude --settings {dir}/local.json --dangerously-skip-permissions --resume {A}"
            )
        );
    }

    #[tokio::test]
    async fn antigravity_session_files_are_unavailable_rather_than_claude_fallback() {
        let home = tempfile::tempdir().unwrap();
        let home_str = home.path().to_string_lossy().into_owned();
        let dir = join(
            &join(&home_str, "projects"),
            &project_folder("/srv/dev/app"),
        );
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            join(&dir, &format!("{A}.jsonl")),
            line(json!({ "type": "user", "message": { "content": "Claude transcript" } })),
        )
        .unwrap();
        assert!(!has_agent_session("antigravity", "/srv/dev/app", A).await);
        assert_eq!(
            newest_transcript_in("antigravity", "/srv/dev/app", Some(&home_str), None, None).await,
            None
        );
        assert_eq!(
            transcript_file(
                "antigravity",
                "/srv/dev/app",
                A,
                Some(&home_str),
                None,
                None
            )
            .await,
            None
        );
    }

    // reading Claude sessions off disk
    #[tokio::test]
    async fn claude_sessions_newest_first_empty_and_misnamed_left_out() {
        let home = tempfile::tempdir().unwrap();
        let home_str = home.path().to_string_lossy().into_owned();
        let repo = "/srv/dev/app";
        let dir_path = join(&join(&home_str, "projects"), &project_folder(repo));
        let dir = Path::new(&dir_path);
        std::fs::create_dir_all(dir).unwrap();
        let user =
            |t: &str| line(json!({ "type": "user", "message": { "role": "user", "content": t } }));
        let fa = dir.join(format!("{A}.jsonl"));
        let fb = dir.join(format!("{B}.jsonl"));
        let fc = dir.join(format!("{C}.jsonl"));
        let fn_other = dir.join("notes.jsonl");
        std::fs::write(&fa, user("older one")).unwrap();
        std::fs::write(&fb, user("newer one")).unwrap();
        std::fs::write(&fc, line(json!({ "type": "system" }))).unwrap();
        std::fs::write(&fn_other, user("not a session")).unwrap();
        // Keep the older session before the epoch and retain the fractional
        // milliseconds on both values, as Bun's stat().mtimeMs does.
        set_mtime_ms_fractional(&fa, -1_000_000.25);
        set_mtime_ms_fractional(&fb, 2_000_000.75);

        let list = claude_sessions(repo, 20, Some(&home_str)).await;
        let summary: Vec<(&str, &str, Option<&str>)> = list
            .iter()
            .map(|s| (s.harness.as_str(), s.id.as_str(), s.prompt.as_deref()))
            .collect();
        assert_eq!(
            summary,
            [
                ("claude", B, Some("newer one")),
                ("claude", A, Some("older one")),
            ]
        );
        assert_eq!(list[0].at, 2_000_000.75);
        assert_eq!(list[1].at, -1_000_000.25);

        // limit takes newest
        let one = claude_sessions(repo, 1, Some(&home_str)).await;
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].id, B);

        // folder Claude never ran in has none
        assert!(
            claude_sessions("/nowhere", 20, Some(&home_str))
                .await
                .is_empty()
        );

        // a session belongs to the repo it was started in
        assert!(has_claude_session(repo, A, Some(&home_str)).await);
        assert!(!has_claude_session("/srv/dev/other", A, Some(&home_str)).await);
        assert!(!has_claude_session(repo, "../../x", Some(&home_str)).await);
    }

    // codex rollout head
    #[test]
    fn codex_meta_names_session_folder_branch_and_skips_subagents() {
        assert_eq!(
            parse_codex_meta(&codex_meta_line(
                X,
                "/srv/dev/app",
                json!("cli"),
                Some(json!({ "branch": "main", "commit_hash": "abc" }))
            )),
            Some(CodexMeta {
                id: X.into(),
                cwd: "/srv/dev/app".into(),
                source: "cli".into(),
                branch: Some("main".into()),
            })
        );
        assert_eq!(
            parse_codex_meta(&codex_meta_line(X, "/srv/dev/app", json!("vscode"), None))
                .map(|m| m.source),
            Some("vscode".into())
        );
        assert_eq!(
            parse_codex_meta(&codex_meta_line(
                X,
                "/srv/dev/app",
                json!({ "subagent": { "other": "guardian" } }),
                None
            )),
            None
        );
        assert_eq!(
            parse_codex_meta(&line(json!({ "type": "event_msg", "payload": {} }))),
            None
        );
        assert_eq!(
            parse_codex_meta(&codex_meta_line(
                "not-a-uuid",
                "/srv/dev/app",
                json!("cli"),
                None
            )),
            None
        );
        assert_eq!(
            parse_codex_meta(r#"{"type":"session_meta","payload":{"id":"cut mid"#),
            None
        );
    }

    #[test]
    fn codex_head_finds_first_typed_prompt_skipping_env_context() {
        let m = codex_meta_line(X, "/a", json!("cli"), None);
        let text = [
            m.clone(),
            env_item("/a"),
            typed_item("  fix the\n flaky scan "),
            user_msg("later"),
        ]
        .join("\n");
        assert_eq!(
            parse_codex_head(&text),
            CodexHead {
                prompt: Some("fix the flaky scan".into()),
                turns: true,
            }
        );
        assert_eq!(
            parse_codex_head(&[m.clone(), env_item("/a"), user_msg("from the event")].join("\n"))
                .prompt
                .as_deref(),
            Some("from the event")
        );
        // opened and quit: meta alone
        assert_eq!(
            parse_codex_head(&m),
            CodexHead {
                prompt: None,
                turns: false,
            }
        );
        // turns but nothing typed within head: still a session
        assert_eq!(
            parse_codex_head(&[m, env_item("/a")].join("\n")),
            CodexHead {
                prompt: None,
                turns: true,
            }
        );
    }

    #[test]
    fn the_day_folders_of_the_last_days_newest_first() {
        assert_eq!(
            codex_day_dirs(local_ms(2026, 9, 30, 15), 3),
            ["2026/09/30", "2026/09/29", "2026/09/28"]
        );
        assert_eq!(
            codex_day_dirs(local_ms(2026, 3, 1, 0), 2),
            ["2026/03/01", "2026/02/28"]
        );
    }

    #[tokio::test]
    async fn codex_sessions_off_disk_memo_retry_and_transcript_file() {
        let home = tempfile::tempdir().unwrap();
        let home_str = home.path().to_string_lossy().into_owned();
        let repo = "/srv/dev/app";
        let now = local_ms(2026, 9, 30, 12);
        let day = |d: &str| join(&join(&home_str, "sessions"), d);
        for d in ["2026/09/30", "2026/09/12", "2026/07/01"] {
            std::fs::create_dir_all(day(d)).unwrap();
        }
        let put = |d: &str, id: &str, lines: Vec<String>, at: u64| {
            let f = join(&day(d), &format!("rollout-2026-09-30T10-00-00-{id}.jsonl"));
            std::fs::write(&f, format!("{}\n", lines.join("\n"))).unwrap();
            set_mtime_ms(Path::new(&f), at);
        };
        put(
            "2026/09/12",
            X,
            vec![
                codex_meta_line(X, repo, json!("cli"), None),
                env_item(repo),
                typed_item("older one"),
            ],
            1_000_000,
        );
        put(
            "2026/09/30",
            Y,
            vec![
                codex_meta_line(Y, repo, json!("vscode"), Some(json!({ "branch": "dev" }))),
                env_item(repo),
                user_msg("newer one"),
            ],
            3_000_000,
        );
        put(
            "2026/09/30",
            Z,
            vec![
                codex_meta_line(Z, "/srv/dev/other", json!("cli"), None),
                typed_item("elsewhere"),
            ],
            4_000_000,
        );
        put(
            "2026/09/30",
            SUB,
            vec![
                codex_meta_line(
                    SUB,
                    repo,
                    json!({ "subagent": { "other": "guardian" } }),
                    None,
                ),
                typed_item("review"),
            ],
            5_000_000,
        );
        // opened and quit: nothing to resume
        let empty_id = "01a0939c-51bd-7522-9511-0346d9bb8e98";
        put(
            "2026/09/30",
            empty_id,
            vec![codex_meta_line(empty_id, repo, json!("cli"), None)],
            6_000_000,
        );
        // past the thirty days looked at
        put(
            "2026/07/01",
            OLD,
            vec![
                codex_meta_line(OLD, repo, json!("cli"), None),
                typed_item("too old"),
            ],
            500_000,
        );
        std::fs::write(
            join(&day("2026/09/30"), "notes.jsonl"),
            codex_meta_line(X, repo, json!("cli"), None),
        )
        .unwrap();

        let list = codex_sessions(repo, 20, Some(&home_str), Some(now)).await;
        let summary: Vec<(&str, &str, Option<&str>, Option<&str>)> = list
            .iter()
            .map(|s| {
                (
                    s.harness.as_str(),
                    s.id.as_str(),
                    s.prompt.as_deref(),
                    s.branch.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("codex", Y, Some("newer one"), Some("dev")),
                ("codex", X, Some("older one"), None),
            ]
        );
        assert_eq!(list[0].at, 3_000_000.0);
        assert_eq!(list[0].summary, None);

        // limit takes newest, and a second read answers the same off the memo
        let one: Vec<String> = codex_sessions(repo, 1, Some(&home_str), Some(now))
            .await
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(one, [Y]);
        let two: Vec<String> = codex_sessions(repo, 20, Some(&home_str), Some(now))
            .await
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(two, [Y, X]);

        // unreadable rollout is read again next time, not remembered as no session
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let w = "01a0939c-0000-7000-8000-00000000000a";
            let f = join(
                &day("2026/09/30"),
                &format!("rollout-2026-09-30T11-00-00-{w}.jsonl"),
            );
            std::fs::write(
                &f,
                format!(
                    "{}\n{}\n",
                    codex_meta_line(w, repo, json!("cli"), None),
                    typed_item("locked one")
                ),
            )
            .unwrap();
            set_mtime_ms(Path::new(&f), 2_000_000);
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o000)).unwrap();
            let hidden: Vec<String> = codex_sessions(repo, 20, Some(&home_str), Some(now))
                .await
                .into_iter()
                .map(|s| s.id)
                .collect();
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
            if !rustix::process::getuid().is_root() {
                assert_eq!(hidden, [Y, X]);
            }
            let shown: Vec<String> = codex_sessions(repo, 20, Some(&home_str), Some(now))
                .await
                .into_iter()
                .map(|s| s.id)
                .collect();
            assert_eq!(shown, [Y, w, X]);
            std::fs::remove_file(&f).unwrap();
        }

        // a folder codex never ran in has none, and a missing home is no error
        assert!(
            codex_sessions("/nowhere", 20, Some(&home_str), Some(now))
                .await
                .is_empty()
        );
        assert!(
            codex_sessions(repo, 20, Some(&join(&home_str, "missing")), Some(now))
                .await
                .is_empty()
        );

        // hasCodexSession
        assert!(has_codex_session(repo, X, Some(&home_str), Some(now)).await);
        assert!(!has_codex_session(repo, OLD, Some(&home_str), Some(now)).await);
        assert!(!has_codex_session("/srv/dev/other", Y, Some(&home_str), Some(now)).await);
        assert!(!has_codex_session(repo, "../../x", Some(&home_str), Some(now)).await);

        // transcriptFile
        assert_eq!(
            transcript_file("codex", repo, Y, None, Some(&home_str), Some(now)).await,
            Some(TranscriptFile {
                file: join(
                    &day("2026/09/30"),
                    &format!("rollout-2026-09-30T10-00-00-{Y}.jsonl")
                ),
                name: format!("2026/09/30/rollout-2026-09-30T10-00-00-{Y}.jsonl"),
            })
        );
        assert_eq!(
            transcript_file("codex", repo, empty_id, None, Some(&home_str), Some(now)).await,
            None
        );
        assert_eq!(
            transcript_file("codex", repo, SUB, None, Some(&home_str), Some(now)).await,
            None
        );
    }

    #[tokio::test]
    async fn newest_transcripts_skip_empty_claude_sessions_and_follow_codex_mtime() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().to_string_lossy().into_owned();
        let repo = "/srv/dev/app";
        let env = vec![("HOME".into(), home.clone())];

        let claude_dir_path = join(&join(&home, ".claude/projects"), &project_folder(repo));
        let claude_dir = Path::new(&claude_dir_path);
        std::fs::create_dir_all(claude_dir).unwrap();
        let older = claude_dir.join(format!("{A}.jsonl"));
        let empty = claude_dir.join(format!("{B}.jsonl"));
        let newer = claude_dir.join(format!("{C}.jsonl"));
        std::fs::write(
            &older,
            "{\"type\":\"user\",\"message\":{\"content\":\"older\"}}\n",
        )
        .unwrap();
        std::fs::write(&empty, "{\"type\":\"system\"}\n").unwrap();
        std::fs::write(
            &newer,
            "{\"type\":\"user\",\"message\":{\"content\":\"newer\"}}\n",
        )
        .unwrap();
        set_mtime_ms(&older, 1_000);
        set_mtime_ms(&empty, 3_000);
        set_mtime_ms(&newer, 2_000);
        assert_eq!(
            newest_transcript_at("claude", repo, &env, 0).await,
            Some(newer.to_string_lossy().into_owned())
        );

        let now = Timestamp::now().as_millisecond();
        let date = Timestamp::from_millisecond(now)
            .unwrap()
            .to_zoned_datetime(TimeZone::system())
            .date();
        let codex_dir_path = join(
            &join(&home, ".codex/sessions"),
            &format!("{:04}/{:02}/{:02}", date.year(), date.month(), date.day()),
        );
        let codex_dir = Path::new(&codex_dir_path);
        std::fs::create_dir_all(codex_dir).unwrap();
        let codex_old = codex_dir.join("rollout-old.jsonl");
        let codex_new = codex_dir.join("rollout-new.jsonl");
        let mk = |id: &str| {
            json!({
                "type": "session_meta",
                "payload": { "id": id, "cwd": repo, "source": "cli" }
            })
            .to_string()
                + "\n"
        };
        std::fs::write(&codex_old, mk(A)).unwrap();
        std::fs::write(&codex_new, mk(B)).unwrap();
        set_mtime_ms(&codex_old, 4_000);
        set_mtime_ms(&codex_new, 5_000);
        assert_eq!(
            newest_transcript_at("codex", repo, &env, now).await,
            Some(codex_new.to_string_lossy().into_owned())
        );
        assert_eq!(
            newest_transcript_at("antigravity", repo, &env, now).await,
            None
        );
    }
}
