//! Cut and place Claude Code transcripts for run forks (src/core/forkcut.ts).
//!
//! The cut is pure: it finds the assistant line for a run step, keeps the
//! answering tool result when there is one, rewrites the session id, and
//! drops summaries whose leaf is after the cut. Filesystem helpers keep the
//! transcript lookup and placement rules in one place for the server caller.

use crate::actions::describe_tool;
use crate::jsjson;
use crate::pathx::{basename, dirname, join, js_trim};
use crate::runtypes::{RunStep, StepKind};
use regex::Regex;
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::io;
use std::sync::LazyLock;
use tokio::io::AsyncWriteExt;

type Line = Map<String, Value>;

static REDACTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<redacted:[^>]*>").expect("redacted marker regex"));

fn str_at<'a>(line: &'a Line, key: &str) -> &'a str {
    line.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Whether text contains the non-redacted words in step_text in order.
/// This is the kept-run comparison used when a secret was redacted from a
/// step title or text before the run was saved.
pub fn same_words(step_text: &str, text: &str) -> bool {
    if text == step_text {
        return true;
    }
    if !REDACTED.is_match(step_text) {
        return false;
    }
    let haystack: Vec<u16> = text.encode_utf16().collect();
    let mut from = 0;
    for part in REDACTED.split(step_text).filter(|part| !part.is_empty()) {
        let needle: Vec<u16> = part.encode_utf16().collect();
        let Some(at) = haystack
            .get(from..)
            .and_then(|rest| {
                rest.windows(needle.len())
                    .position(|window| window == needle)
            })
            .map(|at| at + from)
        else {
            return false;
        };
        from = at + needle.len();
    }
    true
}

fn blocks(line: &Line) -> Vec<&Line> {
    line.get("message")
        .and_then(Value::as_object)
        .and_then(|message| message.get("content"))
        .and_then(Value::as_array)
        .map(|content| content.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

fn matches_block(block: &Line, step: &RunStep, cwd: &str, loose: bool) -> bool {
    let kind = str_at(block, "type");
    match step.kind {
        StepKind::Text => {
            kind == "text"
                && same_words(
                    step.text.as_deref().unwrap_or(""),
                    js_trim(str_at(block, "text")),
                )
        }
        StepKind::Tool => {
            let Some(tool) = step.tool.as_ref() else {
                return false;
            };
            if kind != "tool_use" || str_at(block, "name") != tool.name {
                return false;
            }
            if loose {
                return true;
            }
            let empty = Map::new();
            let input = block
                .get("input")
                .and_then(Value::as_object)
                .unwrap_or(&empty);
            same_words(&tool.title, &describe_tool(&tool.name, input, Some(cwd)))
        }
        StepKind::Note | StepKind::User => false,
    }
}

fn same_step(a: &RunStep, b: &RunStep) -> bool {
    if a.kind != b.kind {
        return false;
    }
    match a.kind {
        StepKind::Text => a.text == b.text,
        StepKind::Tool => match (a.tool.as_ref(), b.tool.as_ref()) {
            (Some(a), Some(b)) => a.name == b.name && a.title == b.title,
            (None, None) => true,
            _ => false,
        },
        StepKind::Note | StepKind::User => false,
    }
}

fn parse_line(raw: &str) -> Option<Line> {
    jsjson::parse(raw)
        .ok()
        .flatten()
        .and_then(|value| value.as_object().cloned())
}

/// The transcript lines through step, or None when no matching assistant line
/// exists. before selects the matching occurrence when the transcript
/// contains duplicate text or tool steps.
pub fn cut_transcript(
    lines: &[String],
    step: &RunStep,
    cwd: &str,
    new_id: &str,
    before: &[RunStep],
) -> Option<Vec<String>> {
    let parsed: Vec<Option<Line>> = lines.iter().map(|line| parse_line(line)).collect();
    let side = step.parent.is_some();
    let candidates = |loose: bool| {
        parsed
            .iter()
            .enumerate()
            .filter_map(|(i, line)| {
                let line = line.as_ref()?;
                (str_at(line, "type") == "assistant"
                    && (line.get("isSidechain") == Some(&Value::Bool(true))) == side
                    && blocks(line)
                        .into_iter()
                        .any(|block| matches_block(block, step, cwd, loose)))
                .then_some(i)
            })
            .collect::<Vec<_>>()
    };
    let mut found = candidates(false);
    if found.is_empty() && step.kind == StepKind::Tool {
        found = candidates(true);
    }
    let last = found.last().copied()?;
    let occurrence = before
        .iter()
        .filter(|candidate| same_step(candidate, step))
        .count();
    let at = found.get(occurrence).copied().unwrap_or(last);
    let mut end = at;

    if step.kind == StepKind::Tool
        && let Some(line) = parsed[at].as_ref()
        && let Some(call_id) = blocks(line)
            .into_iter()
            .find(|block| {
                str_at(block, "type") == "tool_use" && matches_block(block, step, cwd, true)
            })
            .map(|call| str_at(call, "id"))
            .filter(|id| !id.is_empty())
        && let Some((i, _)) = parsed.iter().enumerate().skip(at + 1).find(|(_, line)| {
            let Some(line) = line.as_ref() else {
                return false;
            };
            str_at(line, "type") == "user"
                && blocks(line).into_iter().any(|block| {
                    str_at(block, "type") == "tool_result"
                        && str_at(block, "tool_use_id") == call_id
                })
        })
    {
        end = i;
    }

    let kept = &parsed[..=end];
    let uuids: HashSet<String> = kept
        .iter()
        .filter_map(|line| line.as_ref().map(|line| str_at(line, "uuid").to_string()))
        .collect();
    let mut out = Vec::with_capacity(kept.len());
    for (i, line) in kept.iter().enumerate() {
        let Some(mut line) = line.clone() else {
            out.push(lines[i].clone());
            continue;
        };
        let leaf = str_at(&line, "leafUuid");
        if str_at(&line, "type") == "summary" && !leaf.is_empty() && !uuids.contains(leaf) {
            continue;
        }
        if line.contains_key("sessionId") {
            line.insert("sessionId".into(), Value::String(new_id.into()));
        }
        out.push(jsjson::stringify_compact(&Value::Object(line)));
    }
    Some(out)
}

/// Where Claude Code files a session for cwd.
pub fn transcript_path(cwd: &str, session: &str, home: &str) -> String {
    join(
        &join(
            &join(home, "projects"),
            &crate::sessions::project_folder(cwd),
        ),
        &format!("{session}.jsonl"),
    )
}

/// Resolve a path like Node's realpath, retaining a missing tail after the
/// nearest existing ancestor has been resolved.
pub async fn real_dir(path: &str) -> io::Result<String> {
    let mut current = path.to_string();
    let mut tail = Vec::new();
    let resolved = loop {
        match tokio::fs::canonicalize(&current).await {
            Ok(path) => break path.to_string_lossy().into_owned(),
            Err(error) => {
                let parent = dirname(&current);
                if parent == current {
                    return Ok(current);
                }
                tail.push(basename(&current));
                current = parent;
                if current.is_empty() {
                    return Err(error);
                }
            }
        }
    };
    Ok(tail
        .into_iter()
        .rev()
        .fold(resolved, |path, part| join(&path, &part)))
}

/// The possible Claude transcript paths for cwd, under its written slug and
/// its resolved slug when symlinks make them differ.
pub async fn transcript_paths(cwd: &str, session: &str, home: &str) -> io::Result<Vec<String>> {
    let real = real_dir(cwd).await?;
    let direct = transcript_path(cwd, session, home);
    let resolved = transcript_path(&real, session, home);
    if direct == resolved {
        Ok(vec![direct])
    } else {
        Ok(vec![direct, resolved])
    }
}

/// Read non-empty transcript lines, replacing invalid UTF-8 as Node does, or
/// return None when the file cannot be read.
pub async fn read_transcript(file: &str) -> Option<Vec<String>> {
    let bytes = tokio::fs::read(file).await.ok()?;
    Some(
        String::from_utf8_lossy(&bytes)
            .split('\n')
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

/// Place a cut under the fork worktree's resolved Claude project folder with
/// the private mode Claude Code uses for its own transcript files.
pub async fn place_cut(cwd: &str, id: &str, lines: &[String], home: &str) -> io::Result<String> {
    let real = real_dir(cwd).await?;
    let file = transcript_path(&real, id, home);
    let parent = dirname(&file);
    tokio::fs::create_dir_all(&parent).await?;
    let mut options = tokio::fs::OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        options.mode(0o600);
    }
    let mut output = options.open(&file).await?;
    output.write_all(lines.join("\n").as_bytes()).await?;
    output.write_all(b"\n").await?;
    output.flush().await?;
    Ok(file)
}

/// Remove a placed cut; a missing file is already removed.
pub async fn remove_cut(file: &str) -> io::Result<()> {
    match tokio::fs::remove_file(file).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests;
