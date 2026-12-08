//! The PR watch's pre-merge scenario pass (FR-032 plan 3), the pure half
//! (`src/core/prscenarios.ts`): what a pass over a PR's head says to
//! auto-merge, and the watch once a pass ends.

use crate::js::{field, list_at, num_at, str_at, truthy_at};
use crate::landing::score_gate;
use serde_json::{Map, Value, json};

/// What a watch says when a pass threw: fixed words, since a thrown error
/// can name the set's folder or a scenario's line.
pub const PASS_FAILED: &str = "its scenarios could not run";

/// `scenarioHold()`: why a pass holds the head for Eric, or None when it
/// may merge: the first red command scenario, else the first judge that
/// could not answer, else a score under `minimum` with the judge scenarios
/// that were not satisfied.
pub fn scenario_hold(run: &Value, minimum: f64) -> Option<String> {
    let results = list_at(run, "results");
    if let Some(red) = results
        .iter()
        .find(|r| str_at(r, "kind") == Some("command") && !truthy_at(r, "ok"))
    {
        return Some(format!("scenario {} failed", field(red, "name")));
    }
    if let Some(unjudged) = results.iter().find(|r| r.get("unjudged").is_some()) {
        return Some(format!(
            "scenario {} needs a judge: {}",
            field(unjudged, "name"),
            field(unjudged, "unjudged")
        ));
    }
    let score = num_at(run, "score").unwrap_or(0.0);
    if score < minimum {
        let low: Vec<String> = results
            .iter()
            .filter(|r| str_at(r, "kind") == Some("judge") && !truthy_at(r, "ok"))
            .map(|r| field(r, "name"))
            .collect();
        let suffix = if low.is_empty() {
            String::new()
        } else {
            format!(", from {}", low.join(", "))
        };
        return Some(format!("{}{suffix}", score_gate(score, minimum)));
    }
    None
}

/// `holdPass()`: the watch with what a pass over `head` says, `why` or None
/// for "may go", as its hold. A hold the review rules set (files for Eric's
/// approval) stands whatever the pass says. Otherwise the pass's own hold
/// replaces the scenarios' last one, and a green pass lifts it.
pub fn hold_pass(w: &Value, head: &str, why: Option<&str>) -> Value {
    let mut rest = w.as_object().cloned().unwrap_or_default();
    let approve = rest.shift_remove("approve");
    let files = approve.filter(|a| str_at(a, "by") != Some("scenarios"));
    let hold = files.or_else(|| {
        why.map(|why| {
            let mut m = Map::new();
            m.insert("head".into(), json!(head));
            m.insert("why".into(), json!(why));
            m.insert("by".into(), json!("scenarios"));
            Value::Object(m)
        })
    });
    if let Some(hold) = hold {
        rest.insert("approve".into(), hold);
    }
    Value::Object(rest)
}

/// `settlePass()`: the watch once a pass over `head` ended: the pass kept
/// on it, the running mark gone, and the head held as `hold_pass` says.
pub fn settle_pass(w: &Value, head: &str, run: &Value, minimum: f64) -> Value {
    let mut rest = w.as_object().cloned().unwrap_or_default();
    rest.shift_remove("checking");
    rest.insert("scenarios".into(), run.clone());
    hold_pass(
        &Value::Object(rest),
        head,
        scenario_hold(run, minimum).as_deref(),
    )
}

/// `failPass()`: the watch once a pass over `head` could not run: held for
/// Eric with `why` (defaulting to `PASS_FAILED`) as `hold_pass` says, the
/// running mark gone and the last pass kept.
pub fn fail_pass(w: &Value, head: &str, why: Option<&str>) -> Value {
    let mut rest = w.as_object().cloned().unwrap_or_default();
    rest.shift_remove("checking");
    hold_pass(&Value::Object(rest), head, Some(why.unwrap_or(PASS_FAILED)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::num;

    fn cmd(name: &str, ok: bool, tail: &str) -> Value {
        let mut m = Map::new();
        m.insert("name".into(), json!(name));
        m.insert("kind".into(), json!("command"));
        m.insert("ok".into(), json!(ok));
        if !tail.is_empty() {
            m.insert("tail".into(), json!(tail));
        }
        Value::Object(m)
    }

    fn judge(name: &str, p: f64, ok: bool) -> Value {
        json!({ "name": name, "kind": "judge", "ok": ok, "p": num(p) })
    }

    fn run(results: Vec<Value>, score: f64, head: &str) -> Value {
        let passed = results.iter().filter(|r| truthy_at(r, "ok")).count();
        json!({
            "head": head,
            "at": 1,
            "total": results.len(),
            "passed": passed,
            "score": num(score),
            "results": results,
        })
    }

    fn watch(over: Value) -> Value {
        let mut base = json!({
            "id": "b1",
            "runId": "r1",
            "repoId": "repo",
            "repoPath": "/r",
            "branch": "run/x",
            "target": "main",
            "dir": "/w",
            "note": "",
            "slug": "o/r",
            "remote": "origin",
            "number": 7,
            "url": "",
            "autoFix": false,
            "autoMerge": true,
            "pushed": "h1",
            "attempts": {},
            "seenComment": 0,
            "openedAt": 1,
            "updatedAt": 1,
        });
        if let (Some(dst), Some(src)) = (base.as_object_mut(), over.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        base
    }

    #[test]
    fn a_green_pass_at_the_minimum_may_go() {
        assert_eq!(
            scenario_hold(&run(vec![cmd("checkout", true, "")], 1.0, "h1"), 1.0),
            None
        );
        assert_eq!(
            scenario_hold(
                &run(
                    vec![cmd("a", true, ""), judge("refund", 0.9, true)],
                    0.95,
                    "h1"
                ),
                0.9,
            ),
            None
        );
    }

    #[test]
    fn a_red_command_scenario_holds_by_its_name_never_its_output() {
        assert_eq!(
            scenario_hold(
                &run(vec![cmd("checkout", false, "expected 2, got 3")], 0.0, "h1"),
                1.0,
            ),
            Some("scenario checkout failed".into())
        );
        assert_eq!(
            scenario_hold(
                &run(
                    vec![cmd(
                        "broken.md",
                        false,
                        "broken.md: frontmatter line is not key: value"
                    )],
                    0.0,
                    "h1",
                ),
                1.0,
            ),
            Some("scenario broken.md failed".into())
        );
    }

    #[test]
    fn a_judge_that_could_not_answer_holds_after_any_red_command() {
        let unjudged = json!({
            "name": "refund",
            "kind": "judge",
            "ok": false,
            "unjudged": "no gateway key",
        });
        assert_eq!(
            scenario_hold(
                &run(vec![cmd("a", true, ""), unjudged.clone()], 0.5, "h1"),
                1.0
            ),
            Some("scenario refund needs a judge: no gateway key".into())
        );
        assert_eq!(
            scenario_hold(&run(vec![cmd("a", false, ""), unjudged], 0.0, "h1"), 1.0),
            Some("scenario a failed".into())
        );
    }

    #[test]
    fn a_score_under_the_minimum_holds_with_the_judge_scenarios_that_were_not_satisfied() {
        assert_eq!(
            scenario_hold(
                &run(
                    vec![
                        cmd("a", true, ""),
                        judge("refund", 0.4, false),
                        judge("tone", 0.95, true),
                    ],
                    0.78,
                    "h1",
                ),
                1.0,
            ),
            Some("satisfaction 0.78 < 1, from refund".into())
        );
        assert_eq!(
            scenario_hold(
                &run(
                    vec![cmd("a", true, ""), judge("tone", 0.9, true)],
                    0.95,
                    "h1"
                ),
                1.0,
            ),
            Some("satisfaction 0.95 < 1".into())
        );
    }

    #[test]
    fn settle_pass_keeps_the_pass_drops_the_running_mark_and_holds_only_a_held_head() {
        let green = run(vec![cmd("checkout", true, "")], 1.0, "h1");
        assert_eq!(
            settle_pass(
                &watch(json!({ "checking": { "head": "h1", "since": 5 } })),
                "h1",
                &green,
                1.0,
            ),
            watch(json!({ "scenarios": green }))
        );
        let red = run(vec![cmd("checkout", false, "boom")], 0.0, "h1");
        assert_eq!(
            settle_pass(
                &watch(json!({ "checking": { "head": "h1", "since": 5 } })),
                "h1",
                &red,
                1.0,
            ),
            watch(json!({
                "scenarios": red,
                "approve": { "head": "h1", "why": "scenario checkout failed", "by": "scenarios" }
            }))
        );
    }

    #[test]
    fn fail_pass_holds_the_head_with_fixed_words_unless_told_others_and_keeps_the_last_pass() {
        let last = run(vec![cmd("checkout", true, "")], 1.0, "h0");
        assert_eq!(
            fail_pass(
                &watch(json!({ "scenarios": last, "checking": { "head": "h1", "since": 5 } })),
                "h1",
                None,
            ),
            watch(json!({
                "scenarios": last,
                "approve": { "head": "h1", "why": PASS_FAILED, "by": "scenarios" }
            }))
        );
        assert_eq!(
            fail_pass(&watch(json!({})), "h1", Some("x"))["approve"],
            json!({ "head": "h1", "why": "x", "by": "scenarios" })
        );
    }

    #[test]
    fn a_files_hold_the_review_rules_set_stands_through_a_pass_on_this_head_or_the_one_the_pr_moved_to()
     {
        let red = run(vec![cmd("checkout", false, "")], 0.0, "h1");
        let moved = json!({ "head": "h2", "why": "src/auth.ts" });
        assert_eq!(
            settle_pass(
                &watch(json!({ "approve": moved, "checking": { "head": "h1", "since": 5 } })),
                "h1",
                &red,
                1.0,
            ),
            watch(json!({ "scenarios": red, "approve": moved }))
        );
        assert_eq!(
            fail_pass(
                &watch(json!({ "approve": moved, "checking": { "head": "h1", "since": 5 } })),
                "h1",
                None,
            )["approve"],
            moved
        );
        let same = json!({ "head": "h1", "why": "src/auth.ts" });
        assert_eq!(
            settle_pass(&watch(json!({ "approve": same })), "h1", &red, 1.0)["approve"],
            same
        );
        assert_eq!(
            settle_pass(
                &watch(json!({ "approve": same })),
                "h1",
                &run(vec![cmd("checkout", true, "")], 1.0, "h1"),
                1.0,
            )["approve"],
            same
        );
    }

    #[test]
    fn the_scenarios_own_hold_follows_the_pass() {
        let red = run(vec![cmd("checkout", false, "")], 0.0, "h1");
        let stale = json!({ "head": "h0", "why": "scenario a failed", "by": "scenarios" });
        assert_eq!(
            settle_pass(&watch(json!({ "approve": stale })), "h1", &red, 1.0)["approve"],
            json!({ "head": "h1", "why": "scenario checkout failed", "by": "scenarios" })
        );
        let own = json!({ "head": "h1", "why": "scenario checkout failed", "by": "scenarios" });
        assert!(
            settle_pass(
                &watch(json!({ "approve": own })),
                "h1",
                &run(vec![cmd("checkout", true, "")], 1.0, "h1"),
                1.0,
            )
            .get("approve")
            .is_none()
        );
    }
}
