//! Claude Code's and Codex's sessions (`src/core/sessions.ts`). The server's
//! shell hand-off route needs the newest transcript on this machine; the
//! session lists and move helpers can grow here beside it.

use crate::pathx::join;
use jiff::{Span, Timestamp, tz::TimeZone};
use serde_json::Value;
use std::time::UNIX_EPOCH;
use tokio::io::AsyncReadExt;

/// Codex only files the last thirty local calendar days when it lists
/// sessions (`CODEX_DAYS`).
pub const CODEX_DAYS: i32 = 30;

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

fn home(env: &[(String, String)]) -> String {
    env_value(env, "HOME")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "/".into())
}

/// Where Claude Code keeps its state: `$CLAUDE_CONFIG_DIR`, else `~/.claude`.
pub fn default_claude_home() -> String {
    claude_home(&[])
}

/// Where Codex keeps its state: `$CODEX_HOME`, else `~/.codex`.
pub fn default_codex_home() -> String {
    codex_home(&[])
}

/// The day folders a rollout from the last `days` days is filed under,
/// newest first, by the local calendar Codex files them by (`codexDayDirs`).
pub fn codex_day_dirs(now_ms: i64, days: i32) -> Vec<String> {
    let Ok(timestamp) = Timestamp::from_millisecond(now_ms) else {
        return Vec::new();
    };
    let zone = TimeZone::system();
    let today = timestamp.to_zoned_datetime(zone).date();
    let mut out = Vec::with_capacity(days.max(0) as usize);
    for days_ago in 0..days {
        let Ok(date) = today.checked_add(Span::new().days(-i64::from(days_ago))) else {
            break;
        };
        out.push(format!(
            "{:04}/{:02}/{:02}",
            date.year(),
            date.month(),
            date.day()
        ));
    }
    out
}

fn claude_home(env: &[(String, String)]) -> String {
    env_value(env, "CLAUDE_CONFIG_DIR")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| join(&home(env), ".claude"))
}

fn codex_home(env: &[(String, String)]) -> String {
    env_value(env, "CODEX_HOME")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| join(&home(env), ".codex"))
}

fn modified_key(metadata: &std::fs::Metadata) -> Option<(u64, u32)> {
    let at = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((at.as_secs(), at.subsec_nanos()))
}

async fn head(file: &str, bytes: usize) -> Option<String> {
    let f = tokio::fs::File::open(file).await.ok()?;
    let mut buf = Vec::with_capacity(bytes);
    f.take(bytes as u64).read_to_end(&mut buf).await.ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn typed_message(rec: &Value) -> bool {
    if rec.get("type").and_then(Value::as_str) != Some("user")
        || rec.get("isMeta").and_then(Value::as_bool) == Some(true)
    {
        return false;
    }
    let Some(message) = rec.get("message").and_then(Value::as_object) else {
        return false;
    };
    let Some(text) = (match message.get("content") {
        Some(Value::String(text)) => Some(text.as_str()),
        Some(Value::Array(parts)) => parts.iter().find_map(|part| {
            let part = part.as_object()?;
            (part.get("type").and_then(Value::as_str) == Some("text"))
                .then(|| part.get("text").and_then(Value::as_str))
                .flatten()
        }),
        _ => None,
    }) else {
        return false;
    };
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!line.is_empty() && !line.starts_with('<') && !line.starts_with("Caveat:"))
        .then_some(())
        .is_some()
}

/// Whether the part of a Claude transcript that was read says it contains a
/// conversation canopy can offer. `claudeSessions` leaves empty sessions out
/// even when their file exists.
fn claude_head_has_content(text: &str) -> bool {
    text.split('\n').any(|raw| {
        let Ok(rec) = serde_json::from_str::<Value>(raw) else {
            return false;
        };
        (rec.get("type").and_then(Value::as_str) == Some("summary")
            && rec
                .get("summary")
                .and_then(Value::as_str)
                .is_some_and(|summary| !summary.is_empty()))
            || typed_message(&rec)
    })
}

async fn newest_claude_transcript(path: &str, home: &str) -> Option<String> {
    let dir = join(&join(home, "projects"), &project_folder(path));
    let mut entries = tokio::fs::read_dir(&dir).await.ok()?;
    let mut files = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_suffix(".jsonl") else {
            continue;
        };
        if !is_session_id(id) {
            continue;
        }
        let metadata = match entry.metadata().await {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        if !metadata.is_file() || metadata.len() == 0 {
            continue;
        }
        let Some(mtime) = modified_key(&metadata) else {
            continue;
        };
        files.push((mtime, join(&dir, &name)));
    }
    files.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (_, file) in files {
        let Some(text) = head(&file, 64 * 1024).await else {
            continue;
        };
        if claude_head_has_content(&text) {
            return Some(file);
        }
    }
    None
}

fn codex_meta(text: &str) -> Option<String> {
    let rec = serde_json::from_str::<Value>(text.lines().next()?).ok()?;
    if rec.get("type").and_then(Value::as_str) != Some("session_meta") {
        return None;
    }
    let payload = rec.get("payload").and_then(Value::as_object)?;
    let id = payload.get("id").and_then(Value::as_str)?;
    let cwd = payload.get("cwd").and_then(Value::as_str)?;
    if !is_session_id(id) || cwd.is_empty() {
        return None;
    }
    if payload
        .get("source")
        .and_then(Value::as_object)
        .is_some_and(|source| source.contains_key("subagent"))
    {
        return None;
    }
    Some(cwd.into())
}

async fn newest_codex_transcript(path: &str, home: &str, now: i64) -> Option<String> {
    let root = join(home, "sessions");
    let mut files = Vec::new();
    for day in codex_day_dirs(now, CODEX_DAYS) {
        let dir = join(&root, &day);
        let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
            continue;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name
                .strip_prefix("rollout-")
                .and_then(|n| n.strip_suffix(".jsonl"))
                .filter(|n| !n.is_empty())
                .is_some()
            {
                continue;
            }
            let metadata = match entry.metadata().await {
                Ok(metadata) if metadata.is_file() => metadata,
                _ => continue,
            };
            let Some(mtime) = modified_key(&metadata) else {
                continue;
            };
            let file = join(&dir, &name);
            let mut meta = match head(&file, 64 * 1024).await {
                Some(meta) => meta,
                None => continue,
            };
            if !meta.contains('\n') {
                meta = match head(&file, 256 * 1024).await {
                    Some(meta) => meta,
                    None => continue,
                };
            }
            if codex_meta(&meta).as_deref() == Some(path) {
                files.push((mtime, file));
            }
        }
    }
    files.sort_by_key(|a| std::cmp::Reverse(a.0));
    files.into_iter().next().map(|(_, file)| file)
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
    newest_transcript_at(harness, path, env, crate::types::now_ms()).await
}

/// Testable form of [`newest_transcript`] with a supplied clock.
pub async fn newest_transcript_at(
    harness: &str,
    path: &str,
    env: &[(String, String)],
    now: i64,
) -> Option<String> {
    match harness {
        "claude" => newest_claude_transcript(path, &claude_home(env)).await,
        "codex" => newest_codex_transcript(path, &codex_home(env), now).await,
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::path::Path;
    use std::time::{Duration, SystemTime};

    #[test]
    fn a_session_id_is_a_lowercase_uuid() {
        assert!(is_session_id("0f5e2c1a-1111-4222-8333-444455556666"));
        for bad in [
            "",
            "../x",
            "0F5E2C1A-1111-4222-8333-444455556666",
            "0f5e2c1a-1111-4222-8333-44445555666",
            "0f5e2c1a11114222833344445555666600000",
            "0f5e2c1a-1111-4222-8333-444455556666-0",
        ] {
            assert!(!is_session_id(bad), "{bad}");
        }
    }

    #[test]
    fn project_folder_matches_javascript_regex_units() {
        assert_eq!(project_folder("/tmp/é😀/app"), "-tmp-----app");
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
        let older = claude_dir.join("0f5e2c1a-1111-4222-8333-444455556666.jsonl");
        let empty = claude_dir.join("9a8b7c6d-aaaa-4bbb-8ccc-ddddeeeeffff.jsonl");
        let newer = claude_dir.join("12345678-0000-4000-8000-000000000000.jsonl");
        std::fs::write(
            &older,
            r#"{"type":"user","message":{"content":"older"}}
"#,
        )
        .unwrap();
        std::fs::write(
            &empty,
            r#"{"type":"system"}
"#,
        )
        .unwrap();
        std::fs::write(
            &newer,
            r#"{"type":"user","message":{"content":"newer"}}
"#,
        )
        .unwrap();
        File::open(&older)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1))
            .unwrap();
        File::open(&empty)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(3))
            .unwrap();
        File::open(&newer)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(2))
            .unwrap();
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
        let meta = |id: &str| {
            serde_json::json!({
                "type": "session_meta",
                "payload": { "id": id, "cwd": repo, "source": "cli" }
            })
            .to_string()
                + "\n"
        };
        std::fs::write(&codex_old, meta("0f5e2c1a-1111-4222-8333-444455556666")).unwrap();
        std::fs::write(&codex_new, meta("9a8b7c6d-aaaa-4bbb-8ccc-ddddeeeeffff")).unwrap();
        File::open(&codex_old)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(4))
            .unwrap();
        File::open(&codex_new)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(5))
            .unwrap();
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
