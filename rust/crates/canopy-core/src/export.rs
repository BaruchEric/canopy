//! A kept run as markdown (`src/core/export.ts`): an excerpt for a
//! FEATURES.md source line or a bug report, from run.json's settled steps.
//! It reads the kept run, not the wire. Prompts appear as their settle
//! notes. The whole text is redacted, and its foot says how many values
//! were taken out.

use crate::redact::{Secret, redact_line};
use crate::runtypes::{Run, RunStep, RunTool, StepKind, ToolStatus};

/// The first lines of a tool's output the export keeps.
pub const EXPORT_OUTPUT: usize = 40;

/// `ExportInfo`.
#[derive(Debug, Clone, Default)]
pub struct ExportInfo {
    /// The repo's name, else its id.
    pub repo_name: String,
    /// Where a branch run's work went, in words.
    pub place: Option<String>,
    /// The current time for an unfinished run, in unix ms.
    pub now: Option<i64>,
}

fn agent_name(harness: &str) -> &str {
    match harness {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "antigravity" => "Google Antigravity",
        other => other,
    }
}

/// `new Date(ms).toISOString()` for a time between the years 0 and 9999.
fn iso(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let of_day = ms.rem_euclid(86_400_000);
    let date = jiff::civil::date(1970, 1, 1)
        .checked_add(jiff::Span::new().days(days))
        .unwrap_or(jiff::civil::date(1970, 1, 1));
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        date.year(),
        date.month(),
        date.day(),
        of_day / 3_600_000,
        of_day / 60_000 % 60,
        of_day / 1000 % 60,
        of_day % 1000
    )
}

fn tool_status(s: ToolStatus) -> &'static str {
    match s {
        ToolStatus::Running => "running",
        ToolStatus::Ok => "ok",
        ToolStatus::Error => "error",
    }
}

fn render_tool(tool: &RunTool) -> String {
    let mut lines = vec![
        "<details>".to_string(),
        format!(
            "<summary>{}: {} ({})</summary>",
            tool.name,
            tool.title,
            tool_status(tool.status)
        ),
    ];
    if let Some(output) = tool.output.as_deref().filter(|o| !o.is_empty()) {
        let normal = output.replace("\r\n", "\n");
        let mut output_lines: Vec<&str> = normal.split('\n').collect();
        if output_lines.last() == Some(&"") && output.ends_with('\n') {
            output_lines.pop();
        }
        let shown = output_lines.len().min(EXPORT_OUTPUT);
        lines.push(String::new());
        lines.push("```".into());
        lines.extend(output_lines[..shown].iter().map(|l| l.to_string()));
        lines.push("```".into());
        let more = output_lines.len() - shown;
        if more > 0 {
            lines.push(String::new());
            lines.push(format!("… {more} more lines"));
        }
    }
    lines.push(String::new());
    lines.push("</details>".into());
    lines.join("\n")
}

fn render_step(step: &RunStep) -> String {
    let text = step.text.as_deref().unwrap_or("");
    let rendered = match step.kind {
        StepKind::Text => text.to_string(),
        StepKind::Note if !text.is_empty() => text
            .split('\n')
            .map(|l| format!("> {l}"))
            .collect::<Vec<_>>()
            .join("\n"),
        StepKind::User if !text.is_empty() => format!("**you:** {text}"),
        StepKind::Tool => step.tool.as_ref().map(render_tool).unwrap_or_default(),
        _ => String::new(),
    };
    if step.parent.as_deref().is_some_and(|p| !p.is_empty()) && !rendered.is_empty() {
        return rendered
            .split('\n')
            .map(|l| format!("  {l}"))
            .collect::<Vec<_>>()
            .join("\n");
    }
    rendered
}

/// `exportRun(run, secrets, info)`.
pub fn export_run(run: &Run, secrets: &[Secret], info: &ExportInfo) -> String {
    let ended_at = run
        .ended_at
        .or(info.now)
        .unwrap_or_else(crate::types::now_ms);
    let end_label = run.ended_at.map_or("now".to_string(), iso);
    let elapsed = ((ended_at - run.started_at) as f64 / 1000.0)
        .floor()
        .max(0.0) as i64;
    let duration = format!("{}:{:02}", elapsed / 60, elapsed % 60);
    let result = run.result.as_ref();
    let model = result
        .and_then(|r| r.model.clone())
        .unwrap_or_else(|| "unknown".into());
    let cost = match result {
        Some(r) if r.cost_usd.is_some() => {
            format!("${}", crate::js::to_fixed(r.cost_usd.unwrap_or(0.0), 2))
        }
        Some(r) if r.tokens.is_some() => format!(
            "{} tokens",
            crate::diagnosis::locale_number(r.tokens.map_or(0.0, |t| t.total))
        ),
        _ => "unknown".into(),
    };
    let mut header = vec![
        format!("# {} in {}", run.verb, info.repo_name),
        String::new(),
        format!("- run: {}", run.id),
        format!("- action: {}", run.action),
        format!("- agent: {}, model {model}", agent_name(&run.harness)),
        format!("- when: {} to {end_label}, {duration}", iso(run.started_at)),
        format!("- cost: {cost}"),
    ];
    if !run.note.is_empty() {
        header.push(format!("- note: {}", run.note));
    }
    if let Some(b) = &run.branch {
        let state = serde_json::to_value(b.state)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default();
        header.push(format!(
            "- branch: {} onto {}, {}",
            b.name,
            b.target,
            info.place.clone().unwrap_or(state)
        ));
    }
    let timeline = run
        .steps
        .iter()
        .map(render_step)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    let result_text = result
        .map(|r| r.text.clone())
        .unwrap_or_else(|| format!("No result: the run {}.", run.status.word()));
    let document = format!(
        "{}\n\n## Timeline{}\n\n## Result\n\n{result_text}",
        header.join("\n"),
        if timeline.is_empty() {
            String::new()
        } else {
            format!("\n\n{timeline}")
        }
    );
    let (line, count) = redact_line(&document, secrets);
    let footer = match count {
        0 => "nothing redacted".to_string(),
        1 => "1 value redacted".to_string(),
        n => format!("{n} values redacted"),
    };
    format!("{line}\n\n---\n{footer}\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtypes::*;

    fn tok() -> String {
        format!("cnp_shell_{}", "c".repeat(43))
    }

    fn utc(y: i16, mo: i8, d: i8, h: i8, mi: i8, s: i8) -> i64 {
        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_millisecond()
    }

    fn step(
        id: &str,
        kind: StepKind,
        text: Option<&str>,
        tool: Option<RunTool>,
        parent: Option<&str>,
    ) -> RunStep {
        RunStep {
            id: id.into(),
            at: id.parse().unwrap_or(0),
            kind,
            text: text.map(String::from),
            tool,
            parent: parent.map(String::from),
        }
    }

    fn tool(name: &str, title: &str, output: Option<String>) -> RunTool {
        RunTool {
            name: name.into(),
            title: title.into(),
            status: ToolStatus::Ok,
            output,
            paths: None,
            touches_unknown: false,
        }
    }

    fn base() -> Run {
        let output = (1..=50)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        serde_json::from_value::<Run>(serde_json::json!({
            "id": "ab12cd34", "repoId": "dev-tools/canopy", "action": "build", "verb": "Build",
            "progress": "", "expectsChange": true, "chat": false, "harness": "claude",
            "note": "add the thing", "status": "done",
            "startedAt": utc(2026, 10, 26, 10, 0, 0), "endedAt": utc(2026, 10, 26, 10, 2, 5),
            "steps": [], "prompt": null,
            "result": {"text": "Done, two tests added.", "costUsd": 0.4219, "durationMs": 125000, "turns": 3, "model": "claude-opus-5-5"},
            "branch": {"name": "run/add-ab12cd34", "target": "main", "base": "deadbeef", "dir": "/w", "state": "ready", "origin": "ab12cd34"}
        }))
        .map(|mut r| {
            r.steps = vec![
                step("1", StepKind::Text, Some("I will look first."), None, None),
                step("2", StepKind::Tool, None, Some(tool("Bash", "git status", Some(output.clone()))), None),
                step("3", StepKind::Note, Some("allowed: Bash git push"), None, None),
                step("4", StepKind::Tool, None, Some(tool("Agent", "find the tests", None)), None),
                step("5", StepKind::Text, Some("Found two."), None, Some("4")),
                step("6", StepKind::Tool, None, Some(tool("Read", "src/a.ts", Some(format!("token {}", tok())))), Some("4")),
                step("7", StepKind::User, Some("thanks"), None, None),
            ];
            r
        })
        .unwrap()
    }

    #[test]
    fn the_head_the_ordered_timeline_the_result_and_the_redaction_count() {
        let md = export_run(
            &base(),
            &[Secret::new("CANOPY_TOKEN", tok())],
            &ExportInfo {
                repo_name: "canopy".into(),
                place: Some("landed on main".into()),
                now: None,
            },
        );
        let lines: Vec<&str> = md.split('\n').collect();
        assert_eq!(
            lines[..9],
            [
                "# Build in canopy",
                "",
                "- run: ab12cd34",
                "- action: build",
                "- agent: Claude Code, model claude-opus-5-5",
                "- when: 2026-10-26T10:00:00.000Z to 2026-10-26T10:02:05.000Z, 2:05",
                "- cost: $0.42",
                "- note: add the thing",
                "- branch: run/add-ab12cd34 onto main, landed on main",
            ]
        );
        assert!(md.contains("\n## Timeline\n\nI will look first.\n\n<details>\n<summary>Bash: git status (ok)</summary>\n\n```\nline 1\n"));
        assert!(md.contains(&format!(
            "line {EXPORT_OUTPUT}\n```\n\n… 10 more lines\n\n</details>\n"
        )));
        assert!(!md.contains("line 41"));
        assert!(md.contains("\n> allowed: Bash git push\n"));
        let agent_start = md
            .find("<details>\n<summary>Agent: find the tests (ok)</summary>")
            .unwrap();
        let agent_end = agent_start + md[agent_start..].find("\n</details>").unwrap();
        assert!(!md[agent_start..agent_end].contains("```"));
        assert!(md.contains("\n  Found two.\n"));
        assert!(md.contains("\n  <details>\n  <summary>Read: src/a.ts (ok)</summary>\n"));
        let positions: Vec<usize> = [
            "I will look first.",
            "<summary>Bash: git status (ok)</summary>",
            "> allowed: Bash git push",
            "<summary>Agent: find the tests (ok)</summary>",
            "Found two.",
            "<summary>Read: src/a.ts (ok)</summary>",
            "**you:** thanks",
        ]
        .iter()
        .map(|m| md.find(m).unwrap())
        .collect();
        let mut sorted = positions.clone();
        sorted.sort();
        assert_eq!(positions, sorted);
        assert!(md.contains("\n**you:** thanks\n"));
        assert!(md.contains("\n## Result\n\nDone, two tests added.\n"));
        assert!(md.ends_with("\n---\n1 value redacted\n"));
        assert!(!md.contains(&tok()));
        assert!(md.contains("<redacted:CANOPY_TOKEN>"));
    }

    fn tokens(total: f64) -> RunTokens {
        RunTokens {
            input: total - 1.0,
            cached_input: 0.0,
            output: 1.0,
            reasoning: 0.0,
            total,
        }
    }

    #[test]
    fn a_codex_run_uses_grouped_token_cost_and_falls_back_to_branch_state() {
        let mut run = base();
        run.harness = "codex".into();
        run.note = String::new();
        run.steps = vec![];
        run.result = Some(RunResult {
            text: "ok".into(),
            duration_ms: 1000.0,
            turns: 1.0,
            tokens: Some(tokens(1234.0)),
            ..Default::default()
        });
        let md = export_run(
            &run,
            &[],
            &ExportInfo {
                repo_name: "canopy".into(),
                ..Default::default()
            },
        );
        assert!(md.contains("- agent: Codex, model unknown\n"));
        assert!(md.contains("- cost: 1,234 tokens\n"));
        assert!(md.contains("- branch: run/add-ab12cd34 onto main, ready\n"));
        assert!(md.contains("\n## Timeline\n\n## Result\n"));
        assert!(!md.contains("- note:"));
        assert!(md.ends_with("\n---\nnothing redacted\n"));
    }

    #[test]
    fn an_antigravity_run_is_named_google_antigravity() {
        let mut run = base();
        run.harness = "antigravity".into();
        run.steps = vec![];
        run.result = Some(RunResult {
            text: "ok".into(),
            duration_ms: 1.0,
            turns: 1.0,
            tokens: Some(tokens(2.0)),
            ..Default::default()
        });
        let md = export_run(
            &run,
            &[],
            &ExportInfo {
                repo_name: "canopy".into(),
                ..Default::default()
            },
        );
        assert!(md.contains("- agent: Google Antigravity, model unknown\n"));
    }

    #[test]
    fn a_stopped_run_with_no_result_or_end_uses_the_supplied_current_time() {
        let mut run = base();
        run.status = RunStatus::Stopped;
        run.ended_at = None;
        run.result = None;
        run.branch = None;
        run.steps = vec![RunStep {
            id: "trim".into(),
            at: 0,
            kind: StepKind::Note,
            text: Some("earlier steps trimmed".into()),
            tool: None,
            parent: None,
        }];
        let md = export_run(
            &run,
            &[],
            &ExportInfo {
                repo_name: "canopy".into(),
                place: None,
                now: Some(utc(2026, 10, 26, 10, 1, 0)),
            },
        );
        assert!(md.contains("- when: 2026-10-26T10:00:00.000Z to now, 1:00\n"));
        assert!(md.contains("- cost: unknown\n"));
        assert!(md.contains("\n> earlier steps trimmed\n"));
        assert!(md.contains("\n## Result\n\nNo result: the run stopped.\n"));
    }

    #[test]
    fn usd_cost_takes_precedence_over_tokens_and_formats_to_two_decimals() {
        let mut run = base();
        run.result = Some(RunResult {
            text: "ok".into(),
            cost_usd: Some(1.5),
            duration_ms: 0.0,
            turns: 0.0,
            tokens: Some(tokens(2.0)),
            ..Default::default()
        });
        let md = export_run(
            &run,
            &[],
            &ExportInfo {
                repo_name: "canopy".into(),
                ..Default::default()
            },
        );
        assert!(md.contains("- cost: $1.50\n"));
    }
}
