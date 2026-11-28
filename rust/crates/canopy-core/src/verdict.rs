//! What a judge scenario's judge reads and how its answers count
//! (`src/core/verdict.ts`): `scenarioState`, the evidence clips, and
//! `decideScenario`. A step judge's (`judgeState`, `decideJudge`) and the
//! evaluator's questions wait for the flows port.

use crate::js::number_string;
use crate::pathx::js_trim;
use serde_json::Value;

/// `EVIDENCE_EACH`: one evidence file's characters (UTF-16 units).
pub const EVIDENCE_EACH: usize = 12 * 1024;
/// `EVIDENCE_TOTAL`: all the evidence files' characters.
pub const EVIDENCE_TOTAL: usize = 40 * 1024;

/// `SCENARIO_THRESHOLDS`
pub const YES_AT_LEAST: f64 = 0.7;
pub const EVIDENCE_AT_LEAST: f64 = 0.35;

/// `EvidenceFile`: a path and its text, None when it could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceFile {
    pub path: String,
    pub text: Option<String>,
}

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// `clipMiddle()`: `cap` characters of `text`, its first half and its last
/// with the count cut between them.
fn clip_middle(text: &[u16], cap: usize) -> String {
    let head = cap.div_ceil(2);
    let tail = cap - head;
    format!(
        "{}\n[clipped: {} characters]\n{}",
        String::from_utf16_lossy(&text[..head]),
        number_string((text.len() - cap) as f64),
        String::from_utf16_lossy(&text[text.len() - tail..])
    )
}

/// `evidenceParts()`
fn evidence_parts(files: &[EvidenceFile]) -> Vec<String> {
    let mut parts = vec![];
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
        let u = units(text);
        let cap = EVIDENCE_EACH.min(room);
        let body = if u.len() > cap {
            clip_middle(&u, cap)
        } else {
            text.clone()
        };
        room -= u.len().min(cap);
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
}
