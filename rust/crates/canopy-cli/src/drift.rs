//! `canopy spec drift` (`src/cli/drift.ts`): the newest spec-converge
//! report per repo and where its fix stands, over the API of every backend
//! the home one lists (FR-041 plan 2). The report is the Check step's
//! closing text, kept on the trigger event as its summary; canopy-core's
//! `specdrift.rs` reads it and `treelines.rs` lays out the lines.

use crate::api::Caller;
use crate::ask::{Ask, Target, has, skipped_line, take, targets_of};
use crate::out::Out;
use crate::render::Paint;
use canopy_core::specdrift::{DriftRow, drift_reports};
use canopy_core::treelines::{Line, drift_lines};
use serde_json::Value;

/// `DRIFT_USAGE`.
pub const DRIFT_USAGE: &str = "usage: canopy spec drift [repo] [--all] [--backend URL]";

/// The rows a repo filter keeps: every repo, or the one named by its id or
/// its last path segment.
fn rows_for(events: &[Value], repo: Option<&str>) -> Vec<DriftRow> {
    drift_reports(events)
        .into_iter()
        .filter(|row| {
            let id = canopy_core::js::template(row.event.get("repoId"));
            repo.is_none_or(|r| id == r || id.rsplit('/').next() == Some(r))
        })
        .collect()
}

/// `driftReportLines()`: one backend's drift lines as plain text. Without
/// `all`, the clean ones are left out. Only the tests call it, as in the
/// TypeScript.
#[cfg(test)]
pub fn drift_report_lines(
    events: &[Value],
    repo: Option<&str>,
    now: f64,
    all: bool,
    backend: &str,
) -> Vec<String> {
    drift_lines(&rows_for(events, repo), now, all, backend)
        .iter()
        .map(|l| canopy_core::treelines::line_text(l))
        .collect()
}

/// `driftCommand()`. `paint` lays a line out for the terminal; a test
/// hands in the plain text.
pub(crate) async fn drift_cmd(
    mut args: Vec<String>,
    caller: &Caller,
    ask: &impl Ask,
    out: &mut Out,
    now: f64,
    paint: &dyn Fn(&Line) -> String,
) -> Result<(), String> {
    let given = take(&mut args, "--backend");
    let home = caller.api_base(given.as_deref());
    let home_target = Target::home(&home);
    let all = has(&mut args, "--all");
    let repo = if args.is_empty() {
        None
    } else {
        Some(args.remove(0))
    };
    if !args.is_empty() {
        return Err(DRIFT_USAGE.into());
    }
    // asked whether or not --backend was given, as the TypeScript asks it
    let listed = ask
        .ask(&home_target, "GET", "/api/backends", None)
        .await
        .ok();
    let self_name = listed
        .as_ref()
        .and_then(|l| l.get("self"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let targets = match (given.is_none(), self_name) {
        (true, Some(name)) => {
            let list = listed
                .as_ref()
                .and_then(|l| l.get("backends"))
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            targets_of(&home, name, list)
        }
        _ => vec![home_target],
    };
    let mut any = false;
    for t in &targets {
        let info = match ask.ask(t, "GET", "/api/triggers", None).await {
            Ok(v) => v,
            Err(e) => {
                out.line(skipped_line(&t.name, &e));
                continue;
            }
        };
        let events = canopy_core::js::list_at(&info, "events");
        let backend = if targets.len() > 1 {
            t.name.as_str()
        } else {
            ""
        };
        let lines = drift_lines(&rows_for(events, repo.as_deref()), now, all, backend);
        for line in &lines {
            out.line(paint(line));
        }
        any |= !lines.is_empty();
    }
    if !any {
        let found = if all { "report" } else { "found" };
        out.line(match repo.as_deref().filter(|r| !r.is_empty()) {
            Some(r) => format!("no spec drift {found} in {r}"),
            None => format!(
                "no spec drift {}; a schedule rule running spec-converge writes one per repo",
                if all { "reports" } else { "found" }
            ),
        });
    }
    Ok(())
}

/// A line painted for this terminal.
pub fn painted(paint: Paint) -> impl Fn(&Line) -> String {
    move |line: &Line| line.iter().map(|s| paint.seg(s)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ask::AskError;
    use crate::ask::tests::Fake;
    use canopy_core::treelines::line_text;
    use serde_json::json;
    use std::sync::Mutex;

    const HOUR: f64 = 3_600_000.0;
    /// 2026-11-02T12:00:00Z
    const NOW: f64 = 1_793_620_800_000.0;

    fn ev(over: Value) -> Value {
        let mut e = json!({
            "id": "e1", "rule": "spec-weekly", "source": "schedule", "service": "schedule",
            "key": "web/shop@2026-11-02T05:00:00.000Z", "short": "2026-11-02",
            "title": "spec-converge on shop, 2026-11-02", "note": "", "repoId": "web/shop",
            "workflow": "spec-converge", "land": "queue", "status": "ready", "count": 1,
            "firstAt": NOW - 2.0 * HOUR, "lastAt": NOW - HOUR,
            "summary": "drift: 2\n- stack: SPEC.md says Vite 8.3.2, bun.lock has 8.4.0\n- commands: SPEC.md lists bun run lint:fix, package.json has no such script"
        });
        for (k, v) in over.as_object().unwrap() {
            if v.is_null() {
                e.as_object_mut().unwrap().shift_remove(k);
            } else {
                e[k] = v.clone();
            }
        }
        e
    }

    fn pad(w: &str) -> String {
        canopy_core::pathx::pad_end(w, 18)
    }

    #[test]
    fn no_report_is_no_lines() {
        assert!(drift_report_lines(&[], None, NOW, false, "").is_empty());
        assert!(
            drift_report_lines(&[ev(json!({"summary": null}))], None, NOW, false, "").is_empty()
        );
    }

    #[test]
    fn the_stale_repo_first_with_its_items_the_clean_one_only_with_all_the_fixed_one_as_fixed() {
        let events = vec![
            ev(json!({"id": "a"})),
            ev(
                json!({"id": "b", "repoId": "web/api", "status": "no-fix", "summary": "drift: none", "firstAt": NOW - 3.0 * HOUR}),
            ),
            ev(
                json!({"id": "c", "repoId": "ai/bot", "status": "merged", "summary": "drift: 1\n- scope: a telemetry folder exists", "firstAt": NOW - 26.0 * HOUR}),
            ),
        ];
        assert_eq!(
            drift_report_lines(&events, None, NOW, false, ""),
            [
                format!(
                    "{} web/shop  drift: 2, fix waiting to land  checked 2h ago",
                    pad("stale")
                ),
                "    - stack: SPEC.md says Vite 8.3.2, bun.lock has 8.4.0".to_string(),
                "    - commands: SPEC.md lists bun run lint:fix, package.json has no such script"
                    .to_string(),
                format!(
                    "{} ai/bot  drift: 1, fix landed  checked 1d ago",
                    pad("fixed")
                ),
                "    - scope: a telemetry folder exists".to_string(),
            ]
        );
        assert!(
            drift_report_lines(&events, None, NOW, true, "").contains(&format!(
                "{} web/api  drift: none  checked 3h ago",
                pad("no drift")
            ))
        );
        let shop = drift_report_lines(&events, Some("shop"), NOW, true, "");
        assert_eq!(shop.len(), 3);
        assert!(shop[0].starts_with(&format!("{} web/shop", pad("stale"))));
        assert!(drift_report_lines(&events, Some("web/none"), NOW, true, "").is_empty());
        assert!(
            drift_report_lines(&events, Some("web/api"), NOW, true, "mini")[0]
                .contains("web/api on mini")
        );
    }

    #[test]
    fn the_newest_report_per_repo_stands_and_a_check_still_running_does_not_hide_it() {
        let events = vec![
            ev(
                json!({"id": "old", "summary": "drift: 1\n- stack: old", "firstAt": NOW - 50.0 * HOUR}),
            ),
            ev(
                json!({"id": "new", "summary": "drift: none", "status": "no-fix", "firstAt": NOW - HOUR}),
            ),
            ev(json!({"id": "running", "summary": null, "status": "working", "firstAt": NOW})),
        ];
        assert_eq!(
            drift_report_lines(&events, None, NOW, true, ""),
            [format!(
                "{} web/shop  drift: none  checked 1h ago",
                pad("no drift")
            )]
        );
    }

    fn plain(line: &Line) -> String {
        line_text(line)
    }

    fn words(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[tokio::test]
    async fn asks_every_listed_backend_for_its_triggers_and_prints_each_ones_lines() {
        let calls = Mutex::new(Vec::<String>::new());
        let fake = Fake(|t: &Target, _: &str, path: &str, _: Option<&Value>| {
            calls.lock().unwrap().push(format!("{}{path}", t.name));
            if path == "/api/backends" {
                return Ok(
                    json!({"self": "home", "backends": [{"name": "mini", "tailnet": "http://mini:7850"}]}),
                );
            }
            let events = if t.name == "home" {
                vec![ev(json!({}))]
            } else {
                vec![ev(
                    json!({"repoId": "ai/bot", "summary": "drift: none", "status": "no-fix"}),
                )]
            };
            Ok(json!({"rules": [], "problems": [], "keeping": true, "events": events}))
        });
        let mut out = Out::default();
        drift_cmd(
            words(&["--all"]),
            &Caller::default(),
            &fake,
            &mut out,
            NOW,
            &plain,
        )
        .await
        .unwrap();
        assert_eq!(
            *calls.lock().unwrap(),
            [
                "home/api/backends",
                "home/api/triggers",
                "mini/api/triggers"
            ]
        );
        let lines = out.printed();
        assert!(lines[0].contains("web/shop on home"));
        assert!(lines[3].contains("ai/bot on mini"));
    }

    #[tokio::test]
    async fn a_backend_that_does_not_answer_is_one_line_and_nothing_found_says_so() {
        let fake = Fake(|_: &Target, _: &str, _: &str, _: Option<&Value>| {
            Err(AskError::Unreachable("refused".into()))
        });
        let mut out = Out::default();
        drift_cmd(vec![], &Caller::default(), &fake, &mut out, NOW, &plain)
            .await
            .unwrap();
        assert_eq!(
            out.printed(),
            [
                "home: did not answer: refused",
                "no spec drift found; a schedule rule running spec-converge writes one per repo"
            ]
        );
        let empty =
            Fake(|_: &Target, _: &str, _: &str, _: Option<&Value>| Ok(json!({"events": []})));
        let mut out = Out::default();
        drift_cmd(
            words(&["app", "--all"]),
            &Caller::default(),
            &empty,
            &mut out,
            NOW,
            &plain,
        )
        .await
        .unwrap();
        assert_eq!(out.printed(), ["no spec drift report in app"]);
    }

    #[tokio::test]
    async fn more_than_a_repo_and_the_flags_is_the_usage_line() {
        let fake = Fake(|_: &Target, _: &str, _: &str, _: Option<&Value>| Ok(json!({})));
        let mut out = Out::default();
        assert_eq!(
            drift_cmd(
                words(&["a", "b"]),
                &Caller::default(),
                &fake,
                &mut out,
                NOW,
                &plain
            )
            .await,
            Err(DRIFT_USAGE.into())
        );
    }
}
