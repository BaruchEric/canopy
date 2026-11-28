//! The spec-converge report (FR-041 plan 2), from `src/core/trigger.ts`:
//! the Check step's closing text kept on a converge event's summary, read
//! back (`driftOf`), the newest per repo (`driftReports`), where its fix
//! stands (`fixWord`), and the words `canopy spec drift` and the chip use
//! (`driftStale`, `driftWords`). Events are the JSON `/api/triggers`
//! answers, read field by field. The rest of trigger.ts (rules, sources,
//! the engine) is not here.

use crate::js::{num_at, str_at, template};
use crate::pathx::{js_trim, js_ws};
use serde_json::Value;

/// `SPEC_CONVERGE`: the bundled workflow whose Check step reads SPEC.md
/// against the code.
pub const SPEC_CONVERGE: &str = "spec-converge";

/// `DriftReport`: how many lines drifted (0 for `drift: none`) and the
/// item lines under the first.
#[derive(Debug, Clone, PartialEq)]
pub struct DriftReport {
    pub drift: f64,
    pub lines: Vec<String>,
}

/// `DriftRow`: a repo's newest converge event that carries a report.
#[derive(Debug, Clone, PartialEq)]
pub struct DriftRow {
    pub event: Value,
    pub report: DriftReport,
}

/// `DRIFT_LINE`, `/^drift:\s*(none|\d+)\s*$/i` on a trimmed line: the word
/// after it, lower case. The `i` flag folds ASCII only, as a JavaScript
/// regex without `u` does.
fn drift_word(line: &str) -> Option<String> {
    let head = line.get(..6)?;
    if !head.eq_ignore_ascii_case("drift:") {
        return None;
    }
    let word = line[6..].trim_matches(js_ws);
    if word.eq_ignore_ascii_case("none") {
        return Some("none".into());
    }
    (!word.is_empty() && word.bytes().all(|b| b.is_ascii_digit())).then(|| word.to_string())
}

/// `driftOf()`: the report in a converge event's summary, or None when the
/// summary is absent or no line of it reads `drift: none` or `drift: <n>`.
/// The report starts at the first such line, so a sentence before it is
/// dropped; the lines after it, trimmed and not empty, are the items.
pub fn drift_of(summary: Option<&str>) -> Option<DriftReport> {
    let summary = summary.filter(|s| !s.is_empty())?;
    let lines: Vec<&str> = summary.split('\n').map(js_trim).collect();
    let (at, word) = lines
        .iter()
        .enumerate()
        .find_map(|(i, l)| drift_word(l).map(|w| (i, w)))?;
    Some(DriftReport {
        drift: if word == "none" {
            0.0
        } else {
            crate::js::number_of(&word)
        },
        lines: lines[at + 1..]
            .iter()
            .filter(|l| !l.is_empty())
            .map(|l| l.to_string())
            .collect(),
    })
}

/// `driftReports()`: the newest report per repo, by `repoId`, in the order
/// a JavaScript Map keeps them: the newest `spec-converge` event (by
/// `firstAt`, then `lastAt`) whose summary reads as a report. An event
/// still checking has no summary yet, so the one before it stands.
pub fn drift_reports(events: &[Value]) -> Vec<DriftRow> {
    let mut sorted: Vec<&Value> = events
        .iter()
        .filter(|e| str_at(e, "workflow") == Some(SPEC_CONVERGE))
        .collect();
    let at = |e: &Value, k: &str| num_at(e, k).unwrap_or(f64::NAN);
    sorted.sort_by(|a, b| {
        let first = at(b, "firstAt") - at(a, "firstAt");
        let d = if first != 0.0 && !first.is_nan() {
            first
        } else {
            at(b, "lastAt") - at(a, "lastAt")
        };
        d.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut out: Vec<DriftRow> = vec![];
    let mut seen: Vec<String> = vec![];
    for event in sorted {
        let repo = template(event.get("repoId"));
        if seen.contains(&repo) {
            continue;
        }
        if let Some(report) = drift_of(str_at(event, "summary")) {
            seen.push(repo);
            out.push(DriftRow {
                event: event.clone(),
                report,
            });
        }
    }
    out
}

/// `fixWord()`: where a converge event's fix stands, from its state, for
/// the words after "drift: n". A state it does not know prints as
/// `undefined`, as the TypeScript's switch falls through to.
pub fn fix_word(e: &Value) -> String {
    match str_at(e, "status").unwrap_or("") {
        "merged" => "fix landed".into(),
        "ready" => "fix waiting to land".into(),
        "review" => match e.get("pr").filter(|p| crate::js::truthy(Some(p))) {
            Some(pr) => format!("fix in PR #{}", template(pr.get("number"))),
            None => "fix in review".into(),
        },
        "rebasing" | "conflict" => "fix rebasing".into(),
        "queued" | "working" | "waiting" => "fix in progress".into(),
        "stopped" | "stalled" => "fix stopped".into(),
        "failed" => "fix failed".into(),
        "no-fix" => "no fix made".into(),
        "closed" => "fix's PR closed".into(),
        "ignored" => "ignored".into(),
        _ => "undefined".into(),
    }
}

/// `driftStale()`: the report found drift that no fix has landed for yet.
pub fn drift_stale(row: &DriftRow) -> bool {
    row.report.drift > 0.0 && str_at(&row.event, "status") != Some("merged")
}

/// `driftWords()`: "none", or the count and where the fix stands.
pub fn drift_words(row: &DriftRow) -> String {
    if row.report.drift == 0.0 {
        "none".into()
    } else {
        format!(
            "{}, {}",
            crate::js::number_string(row.report.drift),
            fix_word(&row.event)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// trigger.test.ts's `event()`: a Sentry event on web/shop
    fn event(over: Value) -> Value {
        let mut e = json!({
            "id": "e1", "rule": "shop", "source": "sentry", "service": "sentry",
            "key": "4242", "title": "TypeError", "note": "", "repoId": "web/shop",
            "workflow": "sentry-triage-fix", "status": "queued", "count": 1,
            "firstAt": 1000, "lastAt": 1000
        });
        for (k, v) in over.as_object().unwrap() {
            e[k] = v.clone();
        }
        e
    }

    fn converge(over: Value) -> Value {
        let mut base = json!({ "id": "c1", "rule": "spec-weekly", "source": "schedule", "service": "schedule",
            "workflow": SPEC_CONVERGE, "land": "queue", "repoId": "web/shop", "status": "ready",
            "firstAt": 100, "lastAt": 200 });
        for (k, v) in over.as_object().unwrap() {
            base[k] = v.clone();
        }
        event(base)
    }

    fn report(drift: f64, lines: &[&str]) -> DriftReport {
        DriftReport {
            drift,
            lines: lines.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn drift_of_reads_both_shapes_skips_a_preamble_and_refuses_anything_else() {
        assert_eq!(drift_of(Some("drift: none")), Some(report(0.0, &[])));
        assert_eq!(
            drift_of(Some(
                "drift: 3\n- stack: SPEC.md says Vite 8.3.2, bun.lock has 8.4.0\n- commands: no lint:fix\n\n- decisions: no dated line\n"
            )),
            Some(report(
                3.0,
                &[
                    "- stack: SPEC.md says Vite 8.3.2, bun.lock has 8.4.0",
                    "- commands: no lint:fix",
                    "- decisions: no dated line"
                ]
            ))
        );
        assert_eq!(
            drift_of(Some(
                "Here is the report.\n\nDrift: 1\n- scope: a telemetry folder"
            )),
            Some(report(1.0, &["- scope: a telemetry folder"]))
        );
        assert_eq!(drift_of(None), None);
        assert_eq!(drift_of(Some("")), None);
        assert_eq!(drift_of(Some("not adopted: no SPEC.md")), None);
        assert_eq!(drift_of(Some("drift: some")), None);
        assert_eq!(drift_of(Some("  DRIFT:\tNone  ")), Some(report(0.0, &[])));
    }

    #[test]
    fn drift_reports_keeps_the_newest_report_per_repo_past_a_check_still_running() {
        let events = vec![
            converge(json!({ "id": "old", "summary": "drift: 1\n- stack: old", "firstAt": 10 })),
            converge(
                json!({ "id": "new", "summary": "drift: none", "status": "no-fix", "firstAt": 50 }),
            ),
            converge(json!({ "id": "running", "status": "working", "firstAt": 90 })),
            converge(
                json!({ "id": "api", "repoId": "web/api", "summary": "drift: 2\n- a\n- b", "firstAt": 20 }),
            ),
            event(json!({ "id": "sentry", "summary": "drift: 9" })),
        ];
        let got = drift_reports(&events);
        let mut repos: Vec<&str> = got
            .iter()
            .map(|r| r.event["repoId"].as_str().unwrap())
            .collect();
        repos.sort();
        assert_eq!(repos, ["web/api", "web/shop"]);
        let shop = got
            .iter()
            .find(|r| r.event["repoId"] == "web/shop")
            .unwrap();
        assert_eq!(shop.event["id"], "new");
        let api = got.iter().find(|r| r.event["repoId"] == "web/api").unwrap();
        assert_eq!(api.report, report(2.0, &["- a", "- b"]));
        assert!(drift_reports(&[converge(json!({}))]).is_empty());
    }

    #[test]
    fn where_the_fix_stands_whether_the_drift_is_stale_and_the_words_after_drift() {
        assert_eq!(
            fix_word(&json!({ "status": "ready" })),
            "fix waiting to land"
        );
        assert_eq!(fix_word(&json!({ "status": "merged" })), "fix landed");
        assert_eq!(
            fix_word(&json!({ "status": "review", "pr": { "number": 7, "url": "u" } })),
            "fix in PR #7"
        );
        assert_eq!(fix_word(&json!({ "status": "working" })), "fix in progress");
        assert_eq!(fix_word(&json!({ "status": "failed" })), "fix failed");
        assert_eq!(fix_word(&json!({ "status": "no-fix" })), "no fix made");
        let row = DriftRow {
            event: converge(json!({})),
            report: report(2.0, &[]),
        };
        assert!(drift_stale(&row));
        let merged = DriftRow {
            event: converge(json!({ "status": "merged" })),
            ..row.clone()
        };
        assert!(!drift_stale(&merged));
        let clean = DriftRow {
            report: report(0.0, &[]),
            ..row.clone()
        };
        assert!(!drift_stale(&clean));
        assert_eq!(drift_words(&row), "2, fix waiting to land");
        assert_eq!(drift_words(&clean), "none");
    }
}
