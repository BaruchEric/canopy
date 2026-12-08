//! The verdict and judge gates (`src/core/verdict.ts`): what a flow step's
//! closing summary is asked, and what the answers mean. Pure and browser-safe;
//! `jev.rs` is the evaluator.
//!
//! Answers, verdicts, judgments and question sets are JSON in the TypeScript's
//! key order, since a flow keeps them on its steps and writes them to its
//! record. Lengths and cuts are UTF-16 code units, as the strings are sliced
//! there.

use crate::js::slice_units;
use crate::pathx::{js_len, js_trim};
use serde_json::{Value, json};

/// `VERDICT_QUESTIONS`: the questions the verdict gate asks the evaluator.
pub fn verdict_questions() -> Value {
    json!({
        "outcome": {
            "type": "choice",
            "instructions": "Did the step finish its task?",
            "criteria": {
                "done": "The task is complete and the summary reports what was done",
                "partial": "Some of the task was done and the rest was left, deferred, or explained away",
                "blocked": "Nothing or almost nothing was done because of an error, a conflict, or a missing decision",
            },
        },
        "needsYou": {
            "type": "boolean",
            "instructions": "Does the summary ask the user to decide, confirm, or check something before going on?",
        },
        "offScope": {
            "type": "boolean",
            "instructions": "Did the step touch anything outside the repository, or do something beyond what the task asked?",
        },
    })
}

/// `JUDGE_QUESTIONS`: what a judge gate asks: whether the work is right, not
/// whether the step finished. A deploy touches the world outside the repo by
/// design, which the verdict's off-scope question would park.
pub fn judge_questions() -> Value {
    json!({
        "fit": {
            "type": "choice",
            "instructions": "Does the work meet the intent and the task it was judged against?",
            "criteria": {
                "meets": "The work does what the intent and the task ask, and nothing important is missing",
                "partly": "Some of what was asked is there, and some is missing, wrong, or only planned",
                "misses": "The work does not do what was asked, or the idea itself does not hold up",
            },
        },
        "evidence": {
            "type": "boolean",
            "instructions": "Is what was read (the summary, the check output and the files) enough to trust that answer?",
        },
        "rules": {
            "type": "boolean",
            "instructions": "Does anything break the rules: a host not on the allowed list, a license that forbids this use, spending money, a public repository, or a change to a domain or DNS?",
        },
    })
}

/// `SCENARIO_QUESTIONS`: what a holdout scenario judge asks.
pub fn scenario_questions() -> Value {
    json!({
        "satisfied": {
            "type": "choice",
            "instructions": "Does what was observed satisfy the story as a user would read it?",
            "criteria": {
                "yes": "What was observed does what the story asks, as a user would read it",
                "partly": "Some of the story is satisfied and some is missing, wrong, or unclear",
                "no": "What was observed does not do what the story asks, or nothing useful was observed",
            },
        },
        "evidence": {
            "type": "boolean",
            "instructions": "Is the output and the files enough to say?",
        },
    })
}

/// `THRESHOLDS`: done needs at least this much probability; needs-you and
/// off-scope park at this much.
pub const THRESHOLD_DONE: f64 = 0.7;
pub const THRESHOLD_NEEDS_YOU: f64 = 0.5;
pub const THRESHOLD_OFF_SCOPE: f64 = 0.5;

/// `JUDGE_THRESHOLDS`.
pub const JUDGE_MEETS: f64 = 0.7;
pub const JUDGE_EVIDENCE: f64 = 0.35;
pub const JUDGE_RULES: f64 = 0.3;
pub const JUDGE_MISSES: f64 = 0.7;

/// `EVIDENCE_EACH` and `EVIDENCE_TOTAL`, in characters.
pub const EVIDENCE_EACH: usize = 12 * 1024;
pub const EVIDENCE_TOTAL: usize = 40 * 1024;

/// `SCENARIO_THRESHOLDS`
pub const YES_AT_LEAST: f64 = 0.7;
pub const EVIDENCE_AT_LEAST: f64 = 0.35;

/// An evidence file as the judge reads it: None for one that could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceFile {
    pub path: String,
    pub text: Option<String>,
}

/// `answers.<question>.probability`; a missing one is NaN, so every
/// comparison with it is false, as `undefined`'s is in JavaScript.
fn probability(answers: &Value, question: &str) -> f64 {
    answers
        .get(question)
        .and_then(|q| q.get("probability"))
        .and_then(Value::as_f64)
        .unwrap_or(f64::NAN)
}

/// A choice question's choice and `probabilities?.[choice] ?? 1`.
fn choice(answers: &Value, question: &str) -> (String, f64) {
    let q = answers.get(question);
    let pick = q
        .and_then(|q| q.get("choice"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let p = q
        .and_then(|q| q.get("probabilities"))
        .and_then(|p| p.get(&pick))
        .and_then(Value::as_f64)
        .unwrap_or(1.0);
    (pick, p)
}

/// `decide()`: the verdict gate's decision, `{answers, go, reason}`. It goes
/// only when done is confident and nothing points back at the user.
pub fn decide(answers: &Value) -> Value {
    let park = |reason: &str| json!({ "answers": answers, "go": false, "reason": reason });
    if probability(answers, "offScope") >= THRESHOLD_OFF_SCOPE {
        return park("the step seems to have gone outside its task or the repository");
    }
    if probability(answers, "needsYou") >= THRESHOLD_NEEDS_YOU {
        return park("the summary asks you something");
    }
    let (outcome, p) = choice(answers, "outcome");
    if outcome == "partial" {
        return park("the step got only partly done");
    }
    if outcome == "blocked" {
        return park("the step was blocked");
    }
    if p < THRESHOLD_DONE {
        return park("not sure the step is really done");
    }
    json!({ "answers": answers, "go": true, "reason": null })
}

/// `verdictState()`: the text the classifier reads, the summary, the
/// check's output when a check ran, and whether git status moved when that
/// is known.
pub fn verdict_state(summary: &str, check: Option<&str>, changed: Option<bool>) -> String {
    let summary = js_trim(summary);
    let mut parts = vec![format!(
        "Step summary:\n{}",
        if summary.is_empty() {
            "(no summary)"
        } else {
            summary
        }
    )];
    if let Some(check) = check {
        let check = js_trim(check);
        parts.push(format!(
            "Check output:\n{}",
            if check.is_empty() { "(empty)" } else { check }
        ));
    }
    if let Some(changed) = changed {
        parts.push(format!(
            "git status changed during the step: {}",
            if changed { "yes" } else { "no" }
        ));
    }
    parts.join("\n\n")
}

/// `decideJudge()`: the judge gate's decision, `{answers, go, rejected,
/// reason}`. A rejection must rest on evidence the judge trusts.
pub fn decide_judge(answers: &Value) -> Value {
    let no = |reason: &str, rejected: bool| json!({ "answers": answers, "go": false, "rejected": rejected, "reason": reason });
    if probability(answers, "rules") >= JUDGE_RULES {
        return no("the judge thinks something breaks the rules", false);
    }
    if probability(answers, "evidence") < JUDGE_EVIDENCE {
        return no("the judge says there is not enough to go on", false);
    }
    let (fit, p) = choice(answers, "fit");
    if fit == "misses" && p >= JUDGE_MISSES {
        return no("the judge says the work misses the intent", true);
    }
    if fit == "misses" {
        return no("the judge leans toward the work missing the intent", false);
    }
    if fit == "partly" {
        return no("the judge says it only partly meets the intent", false);
    }
    if p < JUDGE_MEETS {
        return no("not sure the work meets the intent", false);
    }
    json!({ "answers": answers, "go": true, "rejected": false, "reason": null })
}

/// `clipMiddle()`: `cap` characters of `text`, its first half and its last,
/// with the count cut between them.
fn clip_middle(text: &str, cap: usize) -> String {
    let head = cap.div_ceil(2);
    let tail = cap - head;
    let len = js_len(text);
    format!(
        "{}\n[clipped: {} characters]\n{}",
        slice_units(text, 0, Some(head)),
        len - cap,
        slice_units(text, len - tail, None)
    )
}

/// `evidenceParts()`: each file clipped to its share, all of them to the total.
fn evidence_parts(files: &[EvidenceFile]) -> Vec<String> {
    let mut parts = Vec::new();
    let mut room = EVIDENCE_TOTAL;
    let mut left = 0;
    for f in files {
        let Some(text) = &f.text else {
            parts.push(format!("File {}: (missing)", f.path));
            continue;
        };
        if room == 0 {
            left += 1;
            continue;
        }
        let cap = EVIDENCE_EACH.min(room);
        let len = js_len(text);
        let body = if len > cap {
            clip_middle(text, cap)
        } else {
            text.clone()
        };
        room -= len.min(cap);
        parts.push(format!("File {}:\n{body}", f.path));
    }
    if left > 0 {
        parts.push(format!(
            "({left} more file{} left out for room)",
            if left == 1 { "" } else { "s" }
        ));
    }
    parts
}

/// `judgeState()`: the text the judge reads, the step's task as the
/// criteria, its summary, the check's output, then each evidence file.
pub fn judge_state(
    task: &str,
    summary: &str,
    check: Option<&str>,
    files: &[EvidenceFile],
) -> String {
    let (task, summary) = (js_trim(task), js_trim(summary));
    let mut parts = vec![
        format!(
            "Task the work was judged against:\n{}",
            if task.is_empty() { "(none)" } else { task }
        ),
        format!(
            "Step summary:\n{}",
            if summary.is_empty() {
                "(no summary)"
            } else {
                summary
            }
        ),
    ];
    if let Some(check) = check {
        let check = js_trim(check);
        parts.push(format!(
            "Check output:\n{}",
            if check.is_empty() { "(empty)" } else { check }
        ));
    }
    parts.extend(evidence_parts(files));
    parts.join("\n\n")
}

/// `scenarioState()`: the text the judge reads, the story and the
/// observations apart.
pub fn scenario_state(story: &str, output: Option<&str>, files: &[EvidenceFile]) -> String {
    let observed = match output {
        None => "Observed output: (no command ran)".to_string(),
        Some(o) => {
            let t = js_trim(o);
            format!(
                "Observed output:\n<<<\n{}\n>>>",
                if t.is_empty() { "(empty)" } else { t }
            )
        }
    };
    let mut parts = vec![
        format!("Story, as a user would read it:\n{}", js_trim(story)),
        observed,
    ];
    parts.extend(evidence_parts(files));
    parts.join("\n\n")
}

/// `ScenarioJudgment` without the answers: P(yes), whether it passed, and
/// why not.
#[derive(Debug, Clone, PartialEq)]
pub struct ScenarioJudgment {
    pub p: f64,
    pub ok: bool,
    pub reason: Option<String>,
}

/// `decideScenario()`: a judge's answers as a pass or a fail.
pub fn decide_scenario(answers: &Value) -> ScenarioJudgment {
    let satisfied = &answers["satisfied"];
    let choice = satisfied["choice"].as_str().unwrap_or("");
    let p = satisfied
        .get("probabilities")
        .and_then(|ps| ps.get("yes"))
        .filter(|v| !v.is_null())
        .and_then(Value::as_f64)
        .unwrap_or(if choice == "yes" { 1.0 } else { 0.0 });
    let no = |reason: &str| ScenarioJudgment {
        p,
        ok: false,
        reason: Some(reason.into()),
    };
    let evidence = answers["evidence"]["probability"]
        .as_f64()
        .unwrap_or(f64::NAN);
    if evidence < EVIDENCE_AT_LEAST {
        return no("the judge says there is not enough to go on");
    }
    if choice == "no" {
        return no("the judge says what was observed does not satisfy the story");
    }
    if choice == "partly" {
        return no("the judge says what was observed only partly satisfies the story");
    }
    if p < YES_AT_LEAST {
        return no("not sure what was observed satisfies the story");
    }
    ScenarioJudgment {
        p,
        ok: true,
        reason: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verdict(outcome: Value, needs_you: f64, off_scope: f64) -> Value {
        json!({ "outcome": outcome, "needsYou": { "probability": needs_you }, "offScope": { "probability": off_scope } })
    }
    fn confident() -> Value {
        json!({ "choice": "done", "probabilities": { "done": 0.9, "partial": 0.05, "blocked": 0.05 } })
    }

    #[test]
    fn a_confident_done_with_nothing_for_the_user_goes() {
        let v = decide(&verdict(confident(), 0.1, 0.1));
        assert_eq!(v["go"], true);
        assert_eq!(v["reason"], Value::Null);
    }

    #[test]
    fn done_exactly_at_the_threshold_goes_just_under_parks() {
        let at = json!({ "choice": "done", "probabilities": { "done": THRESHOLD_DONE } });
        assert_eq!(decide(&verdict(at, 0.1, 0.1))["go"], true);
        let under = json!({ "choice": "done", "probabilities": { "done": THRESHOLD_DONE - 0.01 } });
        let v = decide(&verdict(under, 0.1, 0.1));
        assert_eq!(v["go"], false);
        assert!(v["reason"].as_str().unwrap().contains("not sure"));
    }

    #[test]
    fn partial_and_blocked_park_with_the_outcome_named() {
        let r = |c: &str| decide(&verdict(json!({ "choice": c }), 0.1, 0.1))["reason"].clone();
        assert!(r("partial").as_str().unwrap().contains("partly"));
        assert!(r("blocked").as_str().unwrap().contains("blocked"));
    }

    #[test]
    fn needs_you_parks_at_the_threshold() {
        let v = decide(&verdict(confident(), THRESHOLD_NEEDS_YOU, 0.1));
        assert_eq!(v["go"], false);
        assert!(v["reason"].as_str().unwrap().contains("asks you"));
    }

    #[test]
    fn off_scope_parks_at_the_threshold() {
        let v = decide(&verdict(confident(), 0.1, THRESHOLD_OFF_SCOPE));
        assert_eq!(v["go"], false);
        assert!(v["reason"].as_str().unwrap().contains("outside"));
    }

    #[test]
    fn verdict_missing_probabilities_count_as_certain() {
        assert_eq!(
            decide(&verdict(json!({ "choice": "done" }), 0.1, 0.1))["go"],
            true
        );
    }

    #[test]
    fn verdict_state_names_each_part_so_the_classifier_can_tell_them_apart() {
        let s = verdict_state("Committed 2 files.", Some("ok\n"), Some(true));
        assert!(s.contains("Step summary:\nCommitted 2 files."));
        assert!(s.contains("Check output:\nok"));
        assert!(s.contains("git status changed during the step: yes"));
    }

    #[test]
    fn verdict_state_leaves_out_what_is_unknown() {
        let s = verdict_state("", None, None);
        assert!(s.contains("(no summary)"));
        assert!(!s.contains("Check output"));
        assert!(!s.contains("git status changed"));
    }

    fn judged(fit: Value, evidence: f64, rules: f64) -> Value {
        json!({ "fit": fit, "evidence": { "probability": evidence }, "rules": { "probability": rules } })
    }
    fn meets() -> Value {
        json!({ "choice": "meets", "probabilities": { "meets": 0.9, "partly": 0.05, "misses": 0.05 } })
    }
    fn fit(c: &str, p: f64) -> Value {
        json!({ "choice": c, "probabilities": { c: p } })
    }

    #[test]
    fn a_confident_meets_with_enough_evidence_and_no_broken_rule_goes() {
        let a = judged(meets(), 0.9, 0.05);
        assert_eq!(
            decide_judge(&a),
            json!({ "answers": a, "go": true, "rejected": false, "reason": null })
        );
    }

    #[test]
    fn meets_exactly_at_the_threshold_goes_just_under_parks() {
        assert_eq!(
            decide_judge(&judged(fit("meets", JUDGE_MEETS), 0.9, 0.05))["go"],
            true
        );
        let under = decide_judge(&judged(fit("meets", 0.69), 0.9, 0.05));
        assert_eq!(under["go"], false);
        assert_eq!(under["reason"], "not sure the work meets the intent");
    }

    #[test]
    fn a_broken_rule_parks_first_whatever_the_fit() {
        let j = decide_judge(&judged(meets(), 0.9, JUDGE_RULES));
        assert_eq!(
            (&j["go"], &j["rejected"], &j["reason"]),
            (
                &json!(false),
                &json!(false),
                &json!("the judge thinks something breaks the rules")
            )
        );
    }

    #[test]
    fn a_sure_miss_is_a_rejection_an_unsure_one_only_parks() {
        let sure = decide_judge(&judged(fit("misses", 0.7), 0.9, 0.05));
        assert_eq!(
            (&sure["rejected"], &sure["reason"]),
            (
                &json!(true),
                &json!("the judge says the work misses the intent")
            )
        );
        let unsure = decide_judge(&judged(fit("misses", 0.6), 0.9, 0.05));
        assert_eq!(
            (&unsure["rejected"], &unsure["reason"]),
            (
                &json!(false),
                &json!("the judge leans toward the work missing the intent")
            )
        );
    }

    #[test]
    fn a_sure_miss_on_thin_evidence_parks_instead_of_rejecting() {
        let j = decide_judge(&judged(fit("misses", 0.9), 0.1, 0.05));
        assert_eq!(
            (&j["rejected"], &j["reason"]),
            (
                &json!(false),
                &json!("the judge says there is not enough to go on")
            )
        );
    }

    #[test]
    fn too_little_evidence_parks() {
        let j = decide_judge(&judged(meets(), 0.14, 0.05));
        assert_eq!(
            (&j["go"], &j["reason"]),
            (
                &json!(false),
                &json!("the judge says there is not enough to go on")
            )
        );
        assert_eq!(decide_judge(&judged(meets(), 0.34, 0.05))["go"], false);
    }

    #[test]
    fn full_notes_the_judge_trusts_go_though_jev_scores_them_under_one_half() {
        assert_eq!(decide_judge(&judged(meets(), 0.41, 0.05))["go"], true);
        assert_eq!(decide_judge(&judged(meets(), 0.35, 0.05))["go"], true);
    }

    #[test]
    fn partly_parks() {
        let j = decide_judge(&judged(fit("partly", 0.9), 0.9, 0.05));
        assert_eq!(
            j["reason"],
            "the judge says it only partly meets the intent"
        );
    }

    #[test]
    fn judge_missing_probabilities_count_as_certain() {
        assert_eq!(
            decide_judge(&judged(json!({ "choice": "meets" }), 0.9, 0.05))["go"],
            true
        );
        assert_eq!(
            decide_judge(&judged(json!({ "choice": "misses" }), 0.9, 0.05))["rejected"],
            true
        );
    }

    fn file(path: &str, text: Option<&str>) -> EvidenceFile {
        EvidenceFile {
            path: path.into(),
            text: text.map(String::from),
        }
    }

    #[test]
    fn names_the_task_the_summary_the_check_and_each_file() {
        let s = judge_state(
            "Does it meet the intent?",
            "built it",
            Some("ok"),
            &[
                file(".canopy/intent.md", Some("be useful")),
                file("gone.md", None),
            ],
        );
        assert_eq!(
            s,
            "Task the work was judged against:\nDoes it meet the intent?\n\nStep summary:\nbuilt it\n\nCheck output:\nok\n\nFile .canopy/intent.md:\nbe useful\n\nFile gone.md: (missing)"
        );
    }

    #[test]
    fn clips_each_file_and_stops_at_the_total() {
        let big = "x".repeat(EVIDENCE_EACH + 100);
        let files: Vec<EvidenceFile> = (1..=5)
            .map(|n| file(&format!("f{n}.md"), Some(&big)))
            .collect();
        let s = judge_state("t", "s", None, &files);
        let half = EVIDENCE_EACH / 2;
        assert!(s.contains(&format!(
            "File f1.md:\n{}\n[clipped: 100 characters]\n{}\n\n",
            "x".repeat(half),
            "x".repeat(half)
        )));
        let room = EVIDENCE_TOTAL - 3 * EVIDENCE_EACH;
        assert!(s.contains(&format!(
            "File f4.md:\n{}\n[clipped: {} characters]\n{}\n\n",
            "x".repeat(room / 2),
            big.len() - room,
            "x".repeat(room / 2)
        )));
        assert!(!s.contains("File f5.md"));
        assert!(s.ends_with("(1 more file left out for room)"));
        assert!(!s.contains("Check output"));
    }

    #[test]
    fn a_clipped_file_keeps_its_end_where_a_research_files_pick_and_an_evals_verdict_sit() {
        let fill = |n: usize, end: &str| format!("{}{end}", "r".repeat(n - end.len()));
        let files = [
            file(
                ".canopy/intent.md",
                Some(&fill(3894, "## What success looks like")),
            ),
            file(
                ".canopy/research.md",
                Some(&fill(20302, "## Pick\nextend clms")),
            ),
            file(
                ".canopy/pick.json",
                Some(&fill(425, "\"kind\":\"extend\"}")),
            ),
            file(
                ".canopy/eval.md",
                Some(&fill(9831, "## Verdict\nGo ahead.")),
            ),
        ];
        let s = judge_state("t", "s", None, &files);
        assert!(s.contains("## Pick\nextend clms\n\nFile .canopy/pick.json"));
        assert!(s.ends_with("## Verdict\nGo ahead."));
        assert_eq!(s.matches("characters]").count(), 1);
        assert!(s.contains(&format!(
            "File .canopy/eval.md:\n{}",
            "r".repeat(9831 - "## Verdict\nGo ahead.".len())
        )));
    }
}

#[cfg(test)]
mod scenario_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_scenarios_answers_count_by_the_thresholds() {
        let yes = decide_scenario(
            &json!({ "satisfied": { "choice": "yes", "probabilities": { "yes": 0.9 } }, "evidence": { "probability": 0.8 } }),
        );
        assert_eq!(
            yes,
            ScenarioJudgment {
                p: 0.9,
                ok: true,
                reason: None
            }
        );
        let thin = decide_scenario(
            &json!({ "satisfied": { "choice": "yes" }, "evidence": { "probability": 0.2 } }),
        );
        assert_eq!((thin.p, thin.ok), (1.0, false));
        assert_eq!(
            thin.reason.as_deref(),
            Some("the judge says there is not enough to go on")
        );
        let partly = decide_scenario(
            &json!({ "satisfied": { "choice": "partly", "probabilities": { "yes": 0.3 } }, "evidence": { "probability": 0.8 } }),
        );
        assert_eq!(
            partly.reason.as_deref(),
            Some("the judge says what was observed only partly satisfies the story")
        );
        let unsure = decide_scenario(
            &json!({ "satisfied": { "choice": "yes", "probabilities": { "yes": 0.6 } }, "evidence": { "probability": 0.8 } }),
        );
        assert_eq!(
            unsure.reason.as_deref(),
            Some("not sure what was observed satisfies the story")
        );
    }

    #[test]
    fn the_state_keeps_the_story_and_the_observations_apart_and_clips_the_files() {
        let files = vec![
            EvidenceFile {
                path: "a.ts".into(),
                text: Some("x".repeat(EVIDENCE_EACH + 10)),
            },
            EvidenceFile {
                path: "gone.ts".into(),
                text: None,
            },
        ];
        let s = scenario_state("  A story.  ", Some(""), &files);
        assert!(s.starts_with("Story, as a user would read it:\nA story.\n\nObserved output:\n<<<\n(empty)\n>>>\n\nFile a.ts:\n"));
        assert!(s.contains("\n[clipped: 10 characters]\n"));
        assert!(s.ends_with("File gone.ts: (missing)"));
        assert_eq!(
            scenario_state("s", None, &[]),
            "Story, as a user would read it:\ns\n\nObserved output: (no command ran)"
        );
    }

    #[test]
    fn confidence_and_evidence_must_both_reach_their_thresholds() {
        let ok = decide_scenario(&json!({
            "satisfied": { "choice": "yes", "probabilities": { "yes": 0.9, "partly": 0.07, "no": 0.03 } },
            "evidence": { "probability": 0.8 }
        }));
        assert_eq!(
            ok,
            ScenarioJudgment {
                p: 0.9,
                ok: true,
                reason: None
            }
        );

        let at = decide_scenario(&json!({
            "satisfied": { "choice": "yes", "probabilities": { "yes": 0.7 } },
            "evidence": { "probability": 0.35 }
        }));
        assert_eq!(
            at,
            ScenarioJudgment {
                p: 0.7,
                ok: true,
                reason: None
            }
        );

        let under_p = decide_scenario(&json!({
            "satisfied": { "choice": "yes", "probabilities": { "yes": 0.69 } },
            "evidence": { "probability": 0.8 }
        }));
        assert!(!under_p.ok);
        assert_eq!(under_p.p, 0.69);

        let under_ev = decide_scenario(&json!({
            "satisfied": { "choice": "yes", "probabilities": { "yes": 0.9, "partly": 0.07, "no": 0.03 } },
            "evidence": { "probability": 0.34 }
        }));
        assert_eq!(
            under_ev,
            ScenarioJudgment {
                p: 0.9,
                ok: false,
                reason: Some("the judge says there is not enough to go on".into()),
            }
        );
    }

    #[test]
    fn score_is_p_yes_including_partly_no_and_missing_probabilities() {
        for choice in ["partly", "no"] {
            let with_p = decide_scenario(&json!({
                "satisfied": { "choice": choice, "probabilities": { "yes": 0.3 } },
                "evidence": { "probability": 0.8 }
            }));
            assert!(!with_p.ok);
            assert_eq!(with_p.p, 0.3);

            let without_p = decide_scenario(&json!({
                "satisfied": { "choice": choice },
                "evidence": { "probability": 0.8 }
            }));
            assert!(!without_p.ok);
            assert_eq!(without_p.p, 0.0);
        }
        let no_choice = decide_scenario(&json!({
            "satisfied": { "choice": "no" },
            "evidence": { "probability": 0.8 }
        }));
        assert_eq!(
            no_choice.reason.as_deref(),
            Some("the judge says what was observed does not satisfy the story")
        );

        let yes_missing = decide_scenario(&json!({
            "satisfied": { "choice": "yes" },
            "evidence": { "probability": 0.8 }
        }));
        assert_eq!(
            yes_missing,
            ScenarioJudgment {
                p: 1.0,
                ok: true,
                reason: None
            }
        );
    }

    #[test]
    fn scenario_state_fences_observations_and_tracks_left_out_files() {
        let state = scenario_state(
            " refund story\n",
            Some("refund 42 granted\n"),
            &[
                EvidenceFile {
                    path: "a.ts".into(),
                    text: Some("x".repeat(EVIDENCE_EACH + 100)),
                },
                EvidenceFile {
                    path: "gone.ts".into(),
                    text: None,
                },
            ],
        );
        assert!(state.starts_with(
            "Story, as a user would read it:\nrefund story\n\nObserved output:\n<<<\nrefund 42 granted\n>>>\n\nFile a.ts:"
        ));
        assert!(state.contains("[clipped: 100 characters]"));
        assert!(state.contains("File gone.ts: (missing)"));
        assert!(scenario_state("s", Some(" "), &[]).contains("<<<\n(empty)\n>>>"));
        let five: Vec<EvidenceFile> = (0..5)
            .map(|i| EvidenceFile {
                path: format!("{i}.ts"),
                text: Some("x".repeat(EVIDENCE_EACH)),
            })
            .collect();
        assert!(scenario_state("s", None, &five).contains("(1 more file left out for room)"));
    }

    #[test]
    fn question_sets_preserve_exact_keys_and_criteria() {
        let vq = verdict_questions();
        let v_keys: Vec<&str> = vq.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(v_keys, vec!["outcome", "needsYou", "offScope"]);
        assert_eq!(vq["outcome"]["type"], "choice");
        let o_keys: Vec<&str> = vq["outcome"]["criteria"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(o_keys, vec!["done", "partial", "blocked"]);
        assert_eq!(vq["needsYou"]["type"], "boolean");
        assert_eq!(vq["offScope"]["type"], "boolean");

        let jq = judge_questions();
        let j_keys: Vec<&str> = jq.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(j_keys, vec!["fit", "evidence", "rules"]);
        let f_keys: Vec<&str> = jq["fit"]["criteria"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(f_keys, vec!["meets", "partly", "misses"]);
        assert_eq!(jq["evidence"]["type"], "boolean");
        assert_eq!(jq["rules"]["type"], "boolean");

        let sq = scenario_questions();
        let s_keys: Vec<&str> = sq.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(s_keys, vec!["satisfied", "evidence"]);
        let sat_keys: Vec<&str> = sq["satisfied"]["criteria"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(sat_keys, vec!["yes", "partly", "no"]);
        assert_eq!(sq["evidence"]["type"], "boolean");
    }
}
