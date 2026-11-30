//! The archive behind the rings (`src/core/history.ts`): where the
//! claude-history CLI is (`locateHistory`), the overview built from its JSON
//! reports, and the session reads that sit behind a repo's history view.

use crate::exec::{ExecOptions, exec, first_line};
use crate::js::{iso_string, num};
use crate::types::Repo;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fmt::{Display, Formatter};

/// `RING_DAYS`: the days the rings cover.
pub const RING_DAYS: u32 = 30;

/// What `locateHistory` says when it finds no CLI anywhere.
pub const NOT_FOUND: &str = "claude-history is not on PATH and not at ~/dev/dev-tools/claude-history; set historyBin in ~/.config/canopy/config.json";

/// A failure from one of claude-history's reports, carrying the same status
/// the TypeScript report helper would use. The overview handler turns it into
/// the available=false response that Bun serves for a failed fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryError {
    pub status: u16,
    pub message: String,
}

impl Display for HistoryError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HistoryError {}

/// The config's `historyBin` as `normalize` keeps it: a string that is not
/// empty.
pub fn history_bin(raw: &Value) -> Option<&str> {
    raw.get("historyBin")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// `locateHistory()`: the config's word first, then PATH (`which`), then
/// the checkout next to canopy in `~/dev`. `Err` carries the reason the
/// overview gives when there is none.
pub fn locate_history(
    history_bin: Option<&str>,
    which: &dyn Fn(&str) -> Option<String>,
    home: &str,
) -> Result<String, String> {
    if let Some(bin) = history_bin {
        return if std::path::Path::new(bin).exists() {
            Ok(bin.to_string())
        } else {
            Err(format!(
                "historyBin in config points at {bin}, which does not exist"
            ))
        };
    }
    if let Some(on_path) = which("claude-history") {
        return Ok(on_path);
    }
    let sibling = crate::pathx::join(home, "dev/dev-tools/claude-history/bin/claude-history");
    if std::path::Path::new(&sibling).exists() {
        return Ok(sibling);
    }
    Err(NOT_FOUND.into())
}

#[derive(Debug, Deserialize)]
struct ProjectRow {
    id: String,
    path: String,
    sessions: Value,
    tokens: Value,
    cost: Value,
    first: Value,
    last: Value,
    commits: Value,
}

#[derive(Debug, Deserialize)]
struct ActivityRow {
    project: String,
    day: String,
    sessions: Value,
    cost: Value,
}

/// The local calendar's last `n` dates, oldest first. The `_in` form keeps
/// clock-boundary tests deterministic; the public form follows Bun's system
/// timezone just as `new Date().getFullYear()` does.
pub fn local_days(n: u32, now_ms: f64) -> Vec<String> {
    local_days_in(n, now_ms, &TimeZone::system())
}

pub fn local_days_in(n: u32, now_ms: f64, tz: &TimeZone) -> Vec<String> {
    let Ok(ts) = Timestamp::from_millisecond(now_ms.trunc() as i64) else {
        return vec![];
    };
    let today = ts.to_zoned_datetime(tz.clone()).date();
    (0..n)
        .rev()
        .filter_map(|i| today.checked_add(Span::new().days(-i64::from(i))).ok())
        .map(date_key)
        .collect()
}

fn date_key(date: Date) -> String {
    format!("{}-{:02}-{:02}", date.year(), date.month(), date.day())
}

/// Local midnight of a date as the UTC ISO instant passed to `--since`.
pub fn local_midnight_iso(day: &str) -> Option<String> {
    local_midnight_iso_in(day, &TimeZone::system())
}

pub fn local_midnight_iso_in(day: &str, tz: &TimeZone) -> Option<String> {
    let mut parts = day.split('-');
    let year = parts.next()?.parse::<i16>().ok()?;
    let month = parts.next()?.parse::<i8>().ok()?;
    let date = parts.next()?.parse::<i8>().ok()?;
    let midnight = Date::new(year, month, date)
        .ok()?
        .at(0, 0, 0, 0)
        .to_zoned_datetime(tz.clone())
        .ok()?;
    iso_string(midnight.timestamp().as_millisecond() as f64)
}

fn history_error(status: u16, message: impl Into<String>) -> HistoryError {
    HistoryError {
        status,
        message: message.into(),
    }
}

fn crash_message(stderr: &str, stdout: &str, code: i32) -> String {
    for line in stderr.lines() {
        let line = line.trim();
        let Some((kind, message)) = line.split_once(':') else {
            continue;
        };
        let label = kind.trim();
        let is_error = label == "error"
            || (label.ends_with("Error")
                && !label.is_empty()
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
        let message = message.trim();
        if is_error && !message.is_empty() {
            return message.to_string();
        }
    }
    let stderr = first_line(stderr);
    if !stderr.is_empty() {
        return stderr;
    }
    let stdout = first_line(stdout);
    if !stdout.is_empty() {
        return stdout;
    }
    format!("claude-history exited {code}")
}

async fn report<T: DeserializeOwned>(bin: &str, args: &[String]) -> Result<T, HistoryError> {
    let mut command = Vec::with_capacity(args.len() + 2);
    command.push(bin.to_string());
    command.extend(args.iter().cloned());
    command.push("--json".into());
    let result = exec(
        &command,
        &ExecOptions {
            timeout_ms: Some(60_000),
            ..Default::default()
        },
    )
    .await;
    if result.code != 0 {
        let message = crash_message(&result.stderr, &result.stdout, result.code);
        let status = if message.to_ascii_lowercase().contains("fts5")
            || message.to_ascii_lowercase().contains("syntax error")
        {
            400
        } else {
            502
        };
        return Err(history_error(status, message));
    }
    serde_json::from_str(&result.stdout).map_err(|_| {
        let first = first_line(&result.stdout);
        history_error(
            404,
            if first.is_empty() {
                "claude-history returned nothing".into()
            } else {
                first
            },
        )
    })
}

/// `claude-history sessions --json`: the archive's rows pass through without
/// reshaping, just as the TypeScript's typed JSON cast does.
pub async fn history_sessions(
    bin: &str,
    project: &str,
    window: &str,
    limit: usize,
) -> Result<Value, HistoryError> {
    let mut args = vec![
        "sessions".into(),
        project.into(),
        "--limit".into(),
        limit.to_string(),
    ];
    if window != "all" {
        args.extend(["--since".into(), window.into()]);
    }
    report(bin, &args).await
}

fn is_session_id(id: &str) -> bool {
    let units = id.encode_utf16().count();
    (6..=80).contains(&units)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `claude-history show --json`, held to the project the caller selected.
pub async fn history_session(
    bin: &str,
    project: &str,
    session_id: &str,
) -> Result<Value, HistoryError> {
    if !is_session_id(session_id) {
        return Err(history_error(400, "malformed session id"));
    }
    let args = vec!["show".into(), session_id.into()];
    let detail: Value = report(bin, &args).await?;
    let belongs = detail
        .get("session")
        .and_then(Value::as_object)
        .and_then(|session| session.get("project_id"))
        .and_then(Value::as_str);
    if belongs != Some(project) {
        return Err(history_error(
            404,
            "that session belongs to another project",
        ));
    }
    Ok(detail)
}

/// `claude-history search --json`: search hits pass through in archive order.
pub async fn history_search(
    bin: &str,
    project: &str,
    query: &str,
    limit: usize,
) -> Result<Value, HistoryError> {
    let args = vec![
        "search".into(),
        query.into(),
        "--project".into(),
        project.into(),
        "--limit".into(),
        limit.to_string(),
    ];
    report(bin, &args).await
}

fn encode_component(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// Open a note through an explicit opener. The production wrapper below uses
/// macOS's `open`; the injected form keeps tests off the real desktop.
async fn open_history_note_with(
    bin: &str,
    project: &str,
    session_id: &str,
    opener: &str,
) -> Result<(), HistoryError> {
    let detail = history_session(bin, project, session_id).await?;
    let note = detail
        .get("session")
        .and_then(Value::as_object)
        .and_then(|session| session.get("note_path"))
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty());
    let Some(note) = note.filter(|path| std::path::Path::new(path).exists()) else {
        return Err(history_error(
            404,
            "no note for this session yet; run claude-history sync",
        ));
    };

    let obsidian = format!("obsidian://open?path={}", encode_component(note));
    let via_obsidian = exec(
        &[opener.to_string(), obsidian],
        &ExecOptions {
            timeout_ms: Some(15_000),
            ..Default::default()
        },
    )
    .await;
    if via_obsidian.code == 0 {
        return Ok(());
    }

    let plain = exec(
        &[opener.to_string(), note.to_string()],
        &ExecOptions {
            timeout_ms: Some(15_000),
            ..Default::default()
        },
    )
    .await;
    if plain.code != 0 {
        let message = crate::pathx::js_trim(&plain.stderr);
        return Err(history_error(
            500,
            if message.is_empty() {
                "could not open the note".to_string()
            } else {
                message.to_string()
            },
        ));
    }
    Ok(())
}

/// Open the session's vault note through Obsidian, falling back to the
/// system's markdown opener.
pub async fn open_history_note(
    bin: &str,
    project: &str,
    session_id: &str,
) -> Result<(), HistoryError> {
    open_history_note_with(bin, project, session_id, "open").await
}

async fn real(path: &str) -> String {
    tokio::fs::canonicalize(path)
        .await
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string())
}

fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.max(b)
    }
}

/// `claude-history projects --json` plus `activity --since ... --json`,
/// matched to the scanned repos by their real filesystem paths.
pub async fn history_overview(
    bin: &str,
    repos: &[Repo],
    now_ms: f64,
    days: u32,
) -> Result<Value, HistoryError> {
    history_overview_in(bin, repos, now_ms, days, &TimeZone::system()).await
}

pub async fn history_overview_in(
    bin: &str,
    scanned_repos: &[Repo],
    now_ms: f64,
    days: u32,
    tz: &TimeZone,
) -> Result<Value, HistoryError> {
    let dates = local_days_in(days, now_ms, tz);
    let first_day = dates
        .first()
        .cloned()
        .or_else(|| local_days_in(1, now_ms, tz).into_iter().next())
        .ok_or_else(|| history_error(500, "invalid history clock"))?;
    let since = local_midnight_iso_in(&first_day, tz)
        .ok_or_else(|| history_error(500, "invalid history day"))?;
    let projects_args = vec!["projects".into()];
    let activity_args = vec!["activity".into(), "--since".into(), since.clone()];
    let (projects, activity) = tokio::try_join!(
        report::<Vec<ProjectRow>>(bin, &projects_args),
        report::<Vec<ActivityRow>>(bin, &activity_args),
    )?;

    let mut by_path = HashMap::new();
    for project in projects {
        by_path.insert(real(&project.path).await, project);
    }

    let zeroes = || dates.iter().map(|_| num(0.0)).collect::<Vec<_>>();
    let mut repos = serde_json::Map::new();
    let mut repos_of: HashMap<String, Vec<String>> = HashMap::new();
    for repo in scanned_repos {
        let repo_path = real(&repo.path).await;
        let Some(project) = by_path.get(&repo_path) else {
            continue;
        };
        let entry = json!({
            "project": project.id,
            "sessions": project.sessions,
            "costUsd": project.cost,
            "tokens": project.tokens,
            "commits": project.commits,
            "first": project.first,
            "last": project.last,
            "days": zeroes(),
            "daySessions": zeroes(),
        });
        repos.insert(repo.id.clone(), entry);
        repos_of
            .entry(project.id.clone())
            .or_default()
            .push(repo.id.clone());
    }

    let day_index: HashMap<&str, usize> = dates
        .iter()
        .enumerate()
        .map(|(i, day)| (day.as_str(), i))
        .collect();
    let mut max_day = 0.0;
    for row in activity {
        let Some(&i) = day_index.get(row.day.as_str()) else {
            continue;
        };
        let cost = row.cost.as_f64().unwrap_or(f64::NAN);
        let sessions = row.sessions.as_f64().unwrap_or(f64::NAN);
        for id in repos_of.get(&row.project).into_iter().flatten() {
            let Some(Value::Object(entry)) = repos.get_mut(id) else {
                continue;
            };
            let Some(days) = entry.get_mut("days").and_then(Value::as_array_mut) else {
                continue;
            };
            let current = days[i].as_f64().unwrap_or(f64::NAN);
            let total = current + cost;
            days[i] = num(total);
            max_day = js_max(max_day, total);
            if let Some(day_sessions) = entry.get_mut("daySessions").and_then(Value::as_array_mut) {
                let current = day_sessions[i].as_f64().unwrap_or(f64::NAN);
                day_sessions[i] = num(current + sessions);
            }
        }
    }
    Ok(json!({
        "available": true,
        "days": dates,
        "maxDay": num(max_day),
        "repos": repos,
        "fetchedAt": num(now_ms),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::tz::TimeZone;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    fn utc(y: i16, m: i8, d: i8, h: i8, min: i8) -> f64 {
        jiff::civil::date(y, m, d)
            .at(h, min, 0, 0)
            .to_zoned_datetime(TimeZone::UTC)
            .unwrap()
            .timestamp()
            .as_millisecond() as f64
    }

    fn executable(path: &Path, script: &str) -> String {
        std::fs::write(path, script).unwrap();
        let mut mode = std::fs::metadata(path).unwrap().permissions();
        mode.set_mode(0o755);
        std::fs::set_permissions(path, mode).unwrap();
        path.to_str().unwrap().to_string()
    }

    #[test]
    fn the_configs_word_first_and_it_must_exist() {
        let none = |_: &str| -> Option<String> { Some("/on/path".into()) };
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("ch");
        std::fs::write(&bin, "").unwrap();
        let h = home.path().to_str().unwrap();
        assert_eq!(
            locate_history(Some(bin.to_str().unwrap()), &none, h),
            Ok(bin.to_str().unwrap().to_string())
        );
        assert_eq!(
            locate_history(Some("/nope/claude-history"), &none, h),
            Err("historyBin in config points at /nope/claude-history, which does not exist".into())
        );
    }

    #[test]
    fn then_path_then_the_checkout_beside_canopy() {
        let home = tempfile::tempdir().unwrap();
        let h = home.path().to_str().unwrap();
        let found = |_: &str| -> Option<String> { Some("/on/path/claude-history".into()) };
        let missing = |_: &str| -> Option<String> { None };
        assert_eq!(
            locate_history(None, &found, h),
            Ok("/on/path/claude-history".into())
        );
        assert_eq!(locate_history(None, &missing, h), Err(NOT_FOUND.into()));
        let sibling = home.path().join("dev/dev-tools/claude-history/bin");
        std::fs::create_dir_all(&sibling).unwrap();
        std::fs::write(sibling.join("claude-history"), "").unwrap();
        assert_eq!(
            locate_history(None, &missing, h),
            Ok(format!(
                "{h}/dev/dev-tools/claude-history/bin/claude-history"
            ))
        );
    }

    #[test]
    fn an_empty_or_odd_history_bin_is_none() {
        assert_eq!(history_bin(&json!({ "historyBin": "" })), None);
        assert_eq!(history_bin(&json!({ "historyBin": 3 })), None);
        assert_eq!(history_bin(&json!({ "historyBin": "/x" })), Some("/x"));
    }

    #[test]
    fn local_days_and_midnight_cross_a_month_boundary() {
        let days = local_days_in(5, utc(2026, 9, 2, 15, 30), &TimeZone::UTC);
        assert_eq!(
            days,
            [
                "2026-08-29",
                "2026-08-30",
                "2026-08-31",
                "2026-09-01",
                "2026-09-02"
            ]
        );
        assert_eq!(
            local_midnight_iso_in("2026-08-24", &TimeZone::UTC),
            Some("2026-08-24T00:00:00.000Z".into())
        );
    }

    #[tokio::test]
    async fn overview_uses_the_first_local_day_and_matches_projects_by_real_path() {
        let dir = tempfile::tempdir().unwrap();
        let bin = executable(
            &dir.path().join("claude-history"),
            &format!(
                "#!/bin/sh\ncase \"$1\" in\n  projects) printf '%s\\n' '{}';;\n  activity) printf '%s\\n' \"$3\" > '{}'; printf '%s\\n' '{}';;\nesac\n",
                json!([{
                    "id": "p1",
                    "name": "x",
                    "path": dir.path(),
                    "sessions": 1,
                    "tokens": 1,
                    "cost": 1,
                    "first": null,
                    "last": null,
                    "commits": 0
                }]),
                dir.path().join("since").display(),
                json!([{
                    "project": "p1",
                    "day": "2026-07-29",
                    "sessions": 1,
                    "cost": 1.5
                }])
            ),
        );
        let repos = vec![crate::types::Repo {
            id: "x".into(),
            name: "x".into(),
            path: dir.path().to_string_lossy().into_owned(),
            ..Default::default()
        }];
        let got = history_overview_in(&bin, &repos, utc(2026, 10, 26, 12, 0), 90, &TimeZone::UTC)
            .await
            .unwrap();
        assert_eq!(got["days"][0], "2026-07-29");
        assert_eq!(got["days"].as_array().unwrap().len(), 90);
        assert_eq!(got["repos"]["x"]["days"][0], 1.5);
        assert_eq!(got["repos"]["x"]["daySessions"][0], 1);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("since"))
                .unwrap()
                .trim(),
            local_midnight_iso_in("2026-07-29", &TimeZone::UTC).unwrap()
        );
    }

    #[tokio::test]
    async fn overview_reports_subprocess_and_plain_text_failures() {
        let dir = tempfile::tempdir().unwrap();
        let repos = vec![];
        let failed = executable(
            &dir.path().join("failed"),
            "#!/bin/sh\nprintf '%s\\n' 'TypeError: archive is down' >&2\nexit 3\n",
        );
        let error = history_overview(&failed, &repos, utc(2026, 10, 26, 12, 0), 30)
            .await
            .unwrap_err();
        assert_eq!(error.status, 502);
        assert_eq!(error.message, "archive is down");

        let plain = executable(
            &dir.path().join("plain"),
            "#!/bin/sh\nprintf '%s\\n' 'no project matches'\n",
        );
        let error = history_overview(&plain, &repos, utc(2026, 10, 26, 12, 0), 30)
            .await
            .unwrap_err();
        assert_eq!(error.status, 404);
        assert_eq!(error.message, "no project matches");
    }

    #[tokio::test]
    async fn session_adapters_keep_arguments_and_json_shapes() {
        let dir = tempfile::tempdir().unwrap();
        let args = dir.path().join("args");
        let detail = json!({
            "session": {
                "id": "session-1",
                "project_id": "p1",
                "note_path": null
            },
            "turns": [{ "idx": 0, "prompt": "hello" }],
            "tools": [],
            "subagents": [],
            "commits": []
        });
        let sessions = json!([{ "id": "session-1", "host": "mac" }]).to_string();
        let hits = json!([{
            "session_id": "session-1",
            "turn_idx": 2,
            "role": "user",
            "snippet": "[hello]",
            "project_id": "p1"
        }])
        .to_string();
        let bin = executable(
            &dir.path().join("claude-history"),
            &format!(
                "#!/bin/sh\nprintf '<%s>\\n' \"$@\" >> '{}'\ncase \"$1\" in\n  sessions) printf '%s\\n' '{}' ;;\n  show) printf '%s\\n' '{}' ;;\n  search) printf '%s\\n' '{}' ;;\nesac\n",
                args.display(),
                sessions,
                detail,
                hits
            ),
        );

        let sessions = history_sessions(&bin, "p 1", "90d", 12).await.unwrap();
        assert_eq!(sessions, json!([{ "id": "session-1", "host": "mac" }]));
        assert_eq!(
            std::fs::read_to_string(&args).unwrap(),
            "<sessions>\n<p 1>\n<--limit>\n<12>\n<--since>\n<90d>\n<--json>\n"
        );

        std::fs::write(&args, "").unwrap();
        let all = history_sessions(&bin, "p1", "all", 60).await.unwrap();
        assert_eq!(all, json!([{ "id": "session-1", "host": "mac" }]));
        assert_eq!(
            std::fs::read_to_string(&args).unwrap(),
            "<sessions>\n<p1>\n<--limit>\n<60>\n<--json>\n"
        );

        std::fs::write(&args, "").unwrap();
        let shown = history_session(&bin, "p1", "session-1").await.unwrap();
        assert_eq!(shown, detail);
        assert_eq!(
            std::fs::read_to_string(&args).unwrap(),
            "<show>\n<session-1>\n<--json>\n"
        );

        std::fs::write(&args, "").unwrap();
        let hits = history_search(&bin, "p1", "hello world", 7).await.unwrap();
        assert_eq!(
            hits,
            json!([{
                "session_id": "session-1",
                "turn_idx": 2,
                "role": "user",
                "snippet": "[hello]",
                "project_id": "p1"
            }])
        );
        assert_eq!(
            std::fs::read_to_string(&args).unwrap(),
            "<search>\n<hello world>\n<--project>\n<p1>\n<--limit>\n<7>\n<--json>\n"
        );
    }

    #[tokio::test]
    async fn session_detail_validates_id_and_project_before_returning() {
        let dir = tempfile::tempdir().unwrap();
        let args = dir.path().join("args");
        let bin = executable(
            &dir.path().join("claude-history"),
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\nprintf '%s\\n' '{}'\n",
                args.display(),
                json!({ "session": { "project_id": "other" } })
            ),
        );

        let malformed = history_session(&bin, "p1", "bad/id").await.unwrap_err();
        assert_eq!(malformed.status, 400);
        assert_eq!(malformed.message, "malformed session id");
        assert!(!args.exists());

        let wrong_project = history_session(&bin, "p1", "session-1").await.unwrap_err();
        assert_eq!(wrong_project.status, 404);
        assert_eq!(
            wrong_project.message,
            "that session belongs to another project"
        );
    }

    #[tokio::test]
    async fn session_report_keeps_fts_and_plain_output_errors() {
        let dir = tempfile::tempdir().unwrap();
        let fts = executable(
            &dir.path().join("fts"),
            "#!/bin/sh\nprintf '%s\\n' 'fts5: syntax error' >&2\nexit 1\n",
        );
        let error = history_search(&fts, "p1", "[", 40).await.unwrap_err();
        assert_eq!(error.status, 400);
        assert_eq!(error.message, "fts5: syntax error");

        let plain = executable(
            &dir.path().join("plain"),
            "#!/bin/sh\nprintf '%s\\n' 'no session starts with that id'\n",
        );
        let error = history_session(&plain, "p1", "session-1")
            .await
            .unwrap_err();
        assert_eq!(error.status, 404);
        assert_eq!(error.message, "no session starts with that id");
    }

    #[tokio::test]
    async fn open_note_tries_obsidian_then_plain_and_reports_open_errors() {
        let dir = tempfile::tempdir().unwrap();
        let note = dir.path().join("session note.md");
        std::fs::write(&note, "note").unwrap();
        let detail = json!({
            "session": { "project_id": "p1", "note_path": note },
            "turns": [],
            "tools": [],
            "subagents": [],
            "commits": []
        });
        let bin = executable(
            &dir.path().join("claude-history"),
            &format!("#!/bin/sh\nprintf '%s\\n' '{}'\n", detail),
        );
        let opened = dir.path().join("opened");
        let opener = executable(
            &dir.path().join("open"),
            &format!(
                "#!/bin/sh\nprintf '<%s>\\n' \"$1\" >> '{}'\ncase \"$1\" in\n  obsidian://*) printf '%s\\n' 'obsidian unavailable' >&2; exit 1 ;;\nesac\n",
                opened.display()
            ),
        );

        open_history_note_with(&bin, "p1", "session-1", &opener)
            .await
            .unwrap();
        let opened_text = std::fs::read_to_string(&opened).unwrap();
        assert!(opened_text.starts_with("<obsidian://open?path=%2F"));
        assert!(opened_text.ends_with(&format!("<{}>\n", note.display())));

        let failing = executable(
            &dir.path().join("open-failing"),
            "#!/bin/sh\nprintf '%s\\n' 'could not open the note' >&2\nexit 1\n",
        );
        let error = open_history_note_with(&bin, "p1", "session-1", &failing)
            .await
            .unwrap_err();
        assert_eq!(error.status, 500);
        assert_eq!(error.message, "could not open the note");
    }
}
