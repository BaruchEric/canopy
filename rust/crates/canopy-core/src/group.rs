//! Best-of-N run groups (src/core/group.ts): group records, fan-out
//! settlement, winner eligibility, reviewer parsing and prompt construction.

use crate::js::{field, list_at, num_at, str_at, template, to_fixed, truthy, truthy_at};
use crate::pathx::{js_cmp, js_trim, js_ws};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

/// the branch-run cap; kept in sync with BRANCH_RUNS_PER_REPO
pub const GROUP_MAX: usize = crate::runner::BRANCH_RUNS_PER_REPO;
/// how long an unpicked member may be kept after its winner lands
pub const LOSER_KEEP: i64 = 24 * 60 * 60 * 1000;
/// the most reviewers a group may ask; a second must agree with the first
pub const REVIEWERS_MAX: usize = 2;
/// the file names one line of the compare prompt lists
const FILES_LISTED: usize = 40;

fn object(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn nullish_field(value: &Value, key: &str, fallback: &str) -> String {
    value
        .get(key)
        .filter(|v| !v.is_null())
        .map_or_else(|| fallback.to_string(), |v| template(Some(v)))
}

pub fn settle_group(group: &Value, scores: &Value) -> Value {
    let members = list_at(group, "members");
    let score_map = scores.as_object();
    let expected = group.get("expectedMembers").and_then(Value::as_f64);
    let settled = expected == Some(members.len() as f64)
        && members.iter().all(|member| {
            let Some(origin) = member.get("origin").and_then(Value::as_str) else {
                return false;
            };
            let Some(score) = score_map.and_then(|scores| scores.get(origin)) else {
                return false;
            };
            str_at(score, "state") != Some("working")
        });

    let mut out = object(group);
    out.insert("scores".into(), scores.clone());
    if !settled {
        out.insert("state".into(), json!("working"));
    } else if !members.iter().any(|member| {
        member
            .get("origin")
            .and_then(Value::as_str)
            .and_then(|origin| score_map.and_then(|scores| scores.get(origin)))
            .and_then(|score| score.get("state"))
            == Some(&json!("ready"))
    }) {
        out.insert("state".into(), json!("needs-you"));
        out.insert("reason".into(), json!("nothing to pick from"));
    } else {
        out.insert("state".into(), json!("scoring"));
    }
    Value::Object(out)
}

pub fn pick_winner(group: &Value, ranking: &[String], minimum: f64) -> Option<String> {
    let members = list_at(group, "members");
    let scores = group.get("scores").and_then(Value::as_object);
    for branch in ranking {
        let Some(member) = members.iter().find(|member| {
            let Some(origin) = member.get("origin").and_then(Value::as_str) else {
                return false;
            };
            scores
                .and_then(|scores| scores.get(origin))
                .and_then(|score| str_at(score, "branch"))
                == Some(branch.as_str())
        }) else {
            continue;
        };
        let Some(origin) = member.get("origin").and_then(Value::as_str) else {
            continue;
        };
        let Some(score) = scores.and_then(|scores| scores.get(origin)) else {
            continue;
        };
        if str_at(score, "state") != Some("ready") {
            continue;
        }
        if score.get("gates").and_then(|gates| gates.get("ok")) != Some(&Value::Bool(true)) {
            continue;
        }
        if let Some(scenarios) = score.get("scenarios")
            && truthy(Some(scenarios))
            && !num_at(scenarios, "score").is_some_and(|score| score >= minimum)
        {
            continue;
        }
        return Some(origin.to_string());
    }
    None
}

pub fn member_profiles(profiles: Option<&Value>, times: usize) -> Value {
    let list = profiles
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let out = (0..times)
        .map(|index| {
            list.get(index.min(list.len().saturating_sub(1)))
                .filter(|value| !value.is_null())
                .cloned()
                .unwrap_or(Value::Null)
        })
        .collect();
    Value::Array(out)
}

pub fn agree(group: &Value, first: &[String], second: &[String], minimum: f64) -> Value {
    let a = pick_winner(group, first, minimum);
    let b = pick_winner(group, second, minimum);
    if a.is_some() && a == b {
        return json!({ "winner": a.unwrap_or_default() });
    }
    if a.is_none() && b.is_none() {
        return json!({ "reason": "no member passed the gates" });
    }
    let scores = group.get("scores").and_then(Value::as_object);
    let named = [a, b]
        .into_iter()
        .map(|origin| {
            origin.map_or_else(
                || "neither".to_string(),
                |origin| {
                    scores
                        .and_then(|scores| scores.get(&origin))
                        .and_then(|score| score.get("branch"))
                        .filter(|branch| !branch.is_null())
                        .map_or(origin.clone(), |branch| template(Some(branch)))
                },
            )
        })
        .collect::<Vec<_>>();
    json!({ "reason": format!("the reviewers disagree: {}", named.join(" or ")) })
}

pub fn file_spread(files: &Value) -> Value {
    let members: Vec<(String, Vec<String>)> = files
        .as_object()
        .map(|files| {
            files
                .iter()
                .map(|(key, raw)| {
                    let mut paths = Vec::new();
                    let mut seen = HashSet::new();
                    if let Some(raw_paths) = raw.as_array() {
                        for path in raw_paths.iter().filter_map(Value::as_str) {
                            if seen.insert(path) {
                                paths.push(path.to_string());
                            }
                        }
                    }
                    (key.clone(), paths)
                })
                .collect()
        })
        .unwrap_or_default();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for (_, paths) in &members {
        for path in paths {
            *counts.entry(path.clone()).or_default() += 1;
        }
    }
    let mut only = Map::new();
    for (key, paths) in &members {
        let mut alone: Vec<String> = paths
            .iter()
            .filter(|path| counts.get(*path) == Some(&1))
            .cloned()
            .collect();
        alone.sort_by(|a, b| js_cmp(a, b));
        if !alone.is_empty() && key != "__proto__" {
            only.insert(key.clone(), json!(alone));
        }
    }
    let mut every: Vec<String> = if members.len() > 1 {
        counts
            .iter()
            .filter(|(_, count)| **count == members.len())
            .map(|(path, _)| path.clone())
            .collect()
    } else {
        Vec::new()
    };
    every.sort_by(|a, b| js_cmp(a, b));
    json!({ "every": every, "only": Value::Object(only) })
}

fn file_list(paths: &[String]) -> String {
    let shown = paths
        .iter()
        .take(FILES_LISTED)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    if paths.len() > FILES_LISTED {
        format!("{shown} and {} more", paths.len() - FILES_LISTED)
    } else {
        shown
    }
}

fn one_sentence(value: &str) -> bool {
    let line = js_trim(value);
    if line.is_empty() || line.chars().any(|c| matches!(c, '\r' | '\n')) {
        return false;
    }
    let chars: Vec<char> = line.chars().collect();
    for (index, ch) in chars.iter().enumerate() {
        if !matches!(ch, '.' | '!' | '?') {
            continue;
        }
        let mut next = index + 1;
        if next >= chars.len() || !js_ws(chars[next]) {
            continue;
        }
        while next < chars.len() && js_ws(chars[next]) {
            next += 1;
        }
        if next < chars.len() {
            return false;
        }
    }
    true
}

fn compare_failure(error: &str, closing: String) -> Value {
    json!({ "ok": false, "error": error, "closing": closing })
}

pub fn parse_compare(
    text: &str,
    members: &[String],
    green: &[String],
) -> Result<Value, crate::jsjson::Unheld> {
    const MARKER: &str = "<<<compare";
    let Some(start) = text.rfind(MARKER) else {
        return Ok(compare_failure(
            "the compare block is missing",
            js_trim(text).to_string(),
        ));
    };
    let content_start = start + MARKER.len();
    let Some(relative_end) = text[content_start..].find(">>>") else {
        return Ok(compare_failure(
            "the compare block is not closed",
            js_trim(text).to_string(),
        ));
    };
    let end = content_start + relative_end;
    let after = js_trim(&text[end + 3..]);
    let closing = if after.is_empty() {
        js_trim(&text[..start]).to_string()
    } else {
        after.to_string()
    };
    let raw = js_trim(&text[content_start..end]);
    let value = match crate::jsjson::parse(raw) {
        Ok(Some(value)) => value,
        Ok(None) => {
            return Ok(compare_failure(
                "the compare block is not valid JSON",
                closing,
            ));
        }
        Err(unheld) => return Err(unheld),
    };
    let Some(object) = value.as_object() else {
        return Ok(compare_failure(
            "the compare block must be an object",
            closing,
        ));
    };
    let Some(raw_ranking) = object.get("ranking").and_then(Value::as_array) else {
        return Ok(compare_failure(
            "ranking must be a nonempty list of branch names",
            closing,
        ));
    };
    if raw_ranking.is_empty()
        || raw_ranking
            .iter()
            .any(|item| item.as_str().is_none_or(str::is_empty))
    {
        return Ok(compare_failure(
            "ranking must be a nonempty list of branch names",
            closing,
        ));
    }
    let ranking: Vec<String> = raw_ranking
        .iter()
        .filter_map(Value::as_str)
        .map(String::from)
        .collect();
    let mut seen = HashSet::new();
    if ranking.iter().any(|branch| !seen.insert(branch)) {
        return Ok(compare_failure("ranking repeats a branch", closing));
    }
    if ranking
        .iter()
        .any(|branch| !members.iter().any(|member| member == branch))
    {
        return Ok(compare_failure(
            "ranking names a branch outside the group",
            closing,
        ));
    }
    if green
        .iter()
        .any(|branch| !ranking.iter().any(|ranked| ranked == branch))
    {
        return Ok(compare_failure(
            "ranking must include every green member",
            closing,
        ));
    }
    let Some(raw_why) = object.get("why").and_then(Value::as_object) else {
        return Ok(compare_failure(
            "why must give one sentence for every ranked branch",
            closing,
        ));
    };
    let mut why = Map::new();
    for branch in &ranking {
        let Some(explanation) = raw_why.get(branch).and_then(Value::as_str) else {
            return Ok(compare_failure(
                &format!("why must give one sentence for {branch}"),
                closing,
            ));
        };
        if !one_sentence(explanation) {
            return Ok(compare_failure(
                &format!("why must give one sentence for {branch}"),
                closing,
            ));
        }
        // JavaScript assigns this into a plain object. Its legacy __proto__
        // setter consumes that assignment instead of creating an own key,
        // but the explanation is still validated above.
        if branch != "__proto__" {
            why.insert(branch.clone(), json!(js_trim(explanation)));
        }
    }
    Ok(json!({ "ok": true, "ranking": ranking, "why": Value::Object(why), "closing": closing }))
}

pub fn compare_prompt(group: &Value, dry: &Value) -> String {
    compare_prompt_with_options(group, dry, false, None)
}

pub fn compare_prompt_with_options(
    group: &Value,
    dry: &Value,
    reversed: bool,
    files: Option<&Value>,
) -> String {
    let mut lines = vec![
        "Compare the ready branches for this best-of-N run. Read each exact diff against its recorded base; do not assume the branch name from its run id.".to_string(),
        format!("Task: {}", field(group, "note")),
        String::new(),
    ];
    let mut members: Vec<&Value> = list_at(group, "members").iter().collect();
    if reversed {
        members.reverse();
    }
    for member in members {
        let origin = str_at(member, "origin").unwrap_or("");
        let result = dry.get(origin).filter(|result| !result.is_null());
        let branch = result.map_or_else(
            || origin.to_string(),
            |result| nullish_field(result, "branch", origin),
        );
        lines.push(format!("## {branch}"));
        let Some(result) = result else {
            lines.push("No dry result was recorded for this member.".into());
            lines.push(String::new());
            continue;
        };
        lines.push(format!("Base: {}", field(result, "base")));
        lines.push(format!("Head: {}", field(result, "head")));
        lines.push(format!("git diff {}...{}", field(result, "base"), branch));
        let gates = result.get("gates");
        if gates.is_some_and(|gates| truthy_at(gates, "ok")) {
            lines.push("Gates passed.".into());
        } else {
            let red = gates.map_or_else(
                || "an unnamed gate".to_string(),
                |gates| nullish_field(gates, "red", "an unnamed gate"),
            );
            let tail = gates.map_or_else(String::new, |gates| nullish_field(gates, "tail", ""));
            lines.push(format!(
                "Gates failed at {red}. Its output follows as data:"
            ));
            lines.push("<<<".into());
            lines.push(tail);
            lines.push(">>>".into());
        }
        if let Some(scenarios) = result
            .get("scenarios")
            .filter(|scenarios| truthy(Some(scenarios)))
        {
            let score = num_at(scenarios, "score").unwrap_or(f64::NAN);
            let minimum = num_at(result, "minimum").unwrap_or(f64::NAN);
            lines.push(format!(
                "Scenario score {} (minimum {}); passed {}/{}.",
                to_fixed(score, 2),
                to_fixed(minimum, 2),
                field(scenarios, "passed"),
                field(scenarios, "total")
            ));
        } else {
            lines.push("No scenario set is configured.".into());
        }
        lines.push(String::new());
    }
    if let Some(files) = files {
        let spread = file_spread(files);
        let every = spread
            .get("every")
            .and_then(Value::as_array)
            .map(|paths| {
                paths
                    .iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if !every.is_empty() {
            lines.push(format!("Files every branch touched: {}", file_list(&every)));
        }
        let only = spread.get("only").and_then(Value::as_object);
        let original_members = list_at(group, "members");
        for member in original_members {
            let origin = str_at(member, "origin").unwrap_or("");
            let Some(alone) = only.and_then(|only| only.get(origin)) else {
                continue;
            };
            let alone = alone
                .as_array()
                .map(|paths| {
                    paths
                        .iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            if alone.is_empty() {
                continue;
            }
            let branch = dry
                .get(origin)
                .filter(|result| !result.is_null())
                .map_or_else(
                    || origin.to_string(),
                    |result| nullish_field(result, "branch", origin),
                );
            lines.push(format!(
                "Files only {branch} touched: {}",
                file_list(&alone)
            ));
        }
        if !every.is_empty() || only.is_some_and(|only| !only.is_empty()) {
            lines.push(String::new());
        }
    }
    lines.extend([
        "Rank the green members best first. Include every green member and give one sentence of why for each ranked branch. Red members may be mentioned but cannot win.".into(),
        "Return one final block in this exact format:".into(),
        "<<<compare".into(),
        r#"{"ranking":["run/branch"],"why":{"run/branch":"One sentence."}}"#.into(),
        ">>>".into(),
    ]);
    lines.join("\n")
}

/// `groupWord()`: a group's state as the lists print it.
pub fn group_word(group: &Value) -> String {
    match str_at(group, "state").unwrap_or("") {
        "reviewing" => "comparing".into(),
        "picked" => "winner picked".into(),
        "needs-you" if truthy_at(group, "reason") => {
            format!("needs you: {}", field(group, "reason"))
        }
        "needs-you" => "needs you".into(),
        _ => field(group, "state"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn group() -> Value {
        json!({
            "id": "g-a1b2c3d4",
            "repoId": "apps/orchard",
            "repoPath": "/work/apps/orchard",
            "action": "propose",
            "note": "Add a retry to the import",
            "expectedMembers": 2,
            "members": [
                { "run": "run-red", "origin": "origin-red", "profile": null },
                { "run": "run-green", "origin": "origin-green", "profile": "codex-fast" },
            ],
            "state": "scoring",
            "autoLand": false,
            "scores": {
                "origin-red": { "branch": "run/red", "base": "base-sha", "state": "ready", "gates": { "ok": false, "red": "test", "tail": "assertion failed" } },
                "origin-green": { "branch": "run/green", "base": "base-sha", "state": "ready", "gates": { "ok": true }, "scenarios": { "score": 1, "passed": 2, "total": 2 } },
            },
            "startedAt": 1,
        })
    }

    fn member_score(state: &str) -> Value {
        json!({ "branch": format!("run/{state}"), "base": "base-sha", "state": state })
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).into()).collect()
    }

    #[test]
    fn a_group_in_words() {
        assert_eq!(group_word(&json!({"state": "working"})), "working");
        assert_eq!(group_word(&json!({"state": "scoring"})), "scoring");
        assert_eq!(group_word(&json!({"state": "reviewing"})), "comparing");
        assert_eq!(group_word(&json!({"state": "picked"})), "winner picked");
        assert_eq!(group_word(&json!({"state": "landed"})), "landed");
        assert_eq!(group_word(&json!({"state": "dropped"})), "dropped");
        assert_eq!(group_word(&json!({"state": "needs-you"})), "needs you");
        assert_eq!(
            group_word(&json!({"state": "needs-you", "reason": "a tie"})),
            "needs you: a tie"
        );
    }

    #[test]
    fn group_limits_and_lifecycle_match_the_branch_cap() {
        assert_eq!(GROUP_MAX, crate::runner::BRANCH_RUNS_PER_REPO);
        assert_eq!(LOSER_KEEP, 24 * 60 * 60 * 1000);
        let mut partial = group();
        partial["expectedMembers"] = json!(3);
        partial["members"] = json!([partial["members"][0].clone()]);
        let scores = json!({ "origin-red": member_score("ready") });
        assert_eq!(settle_group(&partial, &scores)["state"], json!("working"));

        let scores = json!({
            "origin-red": member_score("ready"),
            "origin-green": member_score("working"),
        });
        assert_eq!(settle_group(&group(), &scores)["state"], json!("working"));
    }

    #[test]
    fn every_settled_mix_with_a_ready_member_moves_to_scoring() {
        for second in ["ready", "uncommitted", "nothing", "stopped", "failed"] {
            let scores = json!({
                "origin-red": member_score("ready"),
                "origin-green": member_score(second),
            });
            assert_eq!(settle_group(&group(), &scores)["state"], json!("scoring"));
        }
    }

    #[test]
    fn no_ready_member_needs_the_user() {
        let scores = json!({
            "origin-red": member_score("uncommitted"),
            "origin-green": member_score("failed"),
        });
        let settled = settle_group(&group(), &scores);
        assert_eq!(settled["state"], json!("needs-you"));
        assert_eq!(settled["reason"], json!("nothing to pick from"));
        assert_eq!(settled["scores"], scores);
    }

    #[test]
    fn winner_eligibility_skips_red_and_low_scenario_scores() {
        let g = group();
        assert_eq!(
            pick_winner(&g, &strings(&["run/red", "run/green"]), 1.0),
            Some("origin-green".into())
        );

        let low = json!({
            "members": g["members"].clone(),
            "scores": {
                "origin-green": {
                    "branch": "run/green", "base": "base-sha", "state": "ready",
                    "gates": { "ok": true }, "scenarios": { "score": 0.8, "passed": 2, "total": 2 }
                }
            }
        });
        assert_eq!(pick_winner(&low, &strings(&["run/green"]), 0.9), None);

        let no_scenarios = json!({
            "members": g["members"].clone(),
            "scores": {
                "origin-green": { "branch": "run/green", "base": "base-sha", "state": "ready", "gates": { "ok": true } }
            }
        });
        assert_eq!(
            pick_winner(&no_scenarios, &strings(&["run/green"]), 1.0),
            Some("origin-green".into())
        );
    }

    #[test]
    fn compare_response_uses_the_last_block_and_returns_closing_text() {
        let members = strings(&["run/red", "run/green"]);
        let green = strings(&["run/green"]);
        let text = "First pass.\n<<<compare\n{\"ranking\":[\"run/green\"],\"why\":{\"run/green\":\"smaller change\"}}\n>>>\nThe green branch is the better fit.";
        assert_eq!(
            parse_compare(text, &members, &green).unwrap(),
            json!({
                "ok": true,
                "ranking": ["run/green"],
                "why": { "run/green": "smaller change" },
                "closing": "The green branch is the better fit."
            })
        );
        let last = format!(
            "{text}\n<<<compare\n{{\"ranking\":[\"run/red\",\"run/green\"],\"why\":{{\"run/red\":\"gate failed\",\"run/green\":\"keeps the importer simple\"}}}}\n>>>"
        );
        assert_eq!(
            parse_compare(&last, &members, &green).unwrap()["ranking"],
            json!(["run/red", "run/green"])
        );
    }

    #[test]
    fn compare_response_rejects_bad_blocks_and_whys() {
        let members = strings(&["run/red", "run/green"]);
        let green = strings(&["run/green"]);
        let cases = [
            "No compare block was returned.",
            "<<<compare\nnot json\n>>>",
            "<<<compare\n{\"ranking\":[\"run/other\",\"run/green\"],\"why\":{\"run/other\":\"not a member\",\"run/green\":\"okay\"}}\n>>>",
            "<<<compare\n{\"ranking\":[\"run/red\"],\"why\":{\"run/red\":\"fails a gate\"}}\n>>>",
            "<<<compare\n{\"ranking\":[\"run/green\"],\"why\":{}}\n>>>",
            "<<<compare\n{\"ranking\":[\"run/green\"],\"why\":{\"run/green\":\"First sentence. Second sentence.\"}}\n>>>",
        ];
        for text in cases {
            assert_eq!(
                parse_compare(text, &members, &green).unwrap()["ok"],
                json!(false),
                "{text}"
            );
        }
    }

    #[test]
    fn compare_response_preserves_json_own_properties_and_reports_unheld_json() {
        let members = strings(&["__proto__"]);
        let green = strings(&["__proto__"]);
        let text = r#"<<<compare
{"ranking":["__proto__"],"why":{"__proto__":"the own property wins"}}
>>>"#;
        let parsed = parse_compare(text, &members, &green).unwrap();
        assert_eq!(parsed["ranking"], json!(["__proto__"]));
        assert_eq!(parsed["why"], json!({}));
        let bad = r#"<<<compare
{"ranking":["__proto__"],"why":{"__proto__":"First. Second."}}
>>>"#;
        assert_eq!(
            parse_compare(bad, &members, &green).unwrap()["ok"],
            json!(false)
        );
        assert_eq!(
            file_spread(&json!({"__proto__": ["apple"]})),
            json!({"every": [], "only": {}})
        );

        let unheld = r#"<<<compare
{"ranking":["run/green"],"why":{"run/green":"ok"},"n":1e400}
>>>"#;
        assert_eq!(
            parse_compare(unheld, &strings(&["run/green"]), &strings(&["run/green"])),
            Err(crate::jsjson::Unheld)
        );
    }

    #[test]
    fn compare_prompt_keeps_exact_diffs_and_fences_red_tail() {
        let dry = json!({
            "origin-red": { "branch": "run/red", "base": "base-sha", "head": "red-head", "gates": { "ok": false, "red": "test", "tail": "assertion failed" }, "minimum": 1 },
            "origin-green": { "branch": "run/green", "base": "base-sha", "head": "green-head", "gates": { "ok": true }, "scenarios": { "score": 0.9, "passed": 1, "total": 1 }, "minimum": 0.8 },
        });
        let prompt = compare_prompt(&group(), &dry);
        assert!(prompt.contains("git diff base-sha...run/red"));
        assert!(prompt.contains("git diff base-sha...run/green"));
        assert!(prompt.contains("<<<\nassertion failed\n>>>"));
        assert!(prompt.contains("Scenario score 0.90 (minimum 0.80)"));
    }

    #[test]
    fn profiles_pad_with_the_last_entry_or_the_job_route() {
        assert_eq!(member_profiles(None, 3), json!([null, null, null]));
        let empty = json!([]);
        assert_eq!(member_profiles(Some(&empty), 2), json!([null, null]));
        let one = json!(["fast"]);
        assert_eq!(
            member_profiles(Some(&one), 3),
            json!(["fast", "fast", "fast"])
        );
        let two = json!(["a", "b"]);
        assert_eq!(member_profiles(Some(&two), 3), json!(["a", "b", "b"]));
        let exact = json!(["a", "b", "c"]);
        assert_eq!(
            member_profiles(Some(&exact), GROUP_MAX),
            json!(["a", "b", "c"])
        );
        let null_then_name = json!([null, "fast"]);
        assert_eq!(
            member_profiles(Some(&null_then_name), 3),
            json!([null, "fast", "fast"])
        );
        let name_then_null = json!(["fast", null]);
        assert_eq!(
            member_profiles(Some(&name_then_null), 3),
            json!(["fast", null, null])
        );
    }

    #[test]
    fn two_reviewers_agree_on_the_same_eligible_winner() {
        let mut two_green = group();
        two_green["scores"] = json!({
            "origin-red": { "branch": "run/red", "base": "base-sha", "state": "ready", "gates": { "ok": true } },
            "origin-green": { "branch": "run/green", "base": "base-sha", "state": "ready", "gates": { "ok": true } },
        });
        let mut three = two_green.clone();
        three["members"] = json!([
            { "run": "run-red", "origin": "origin-red", "profile": null },
            { "run": "run-green", "origin": "origin-green", "profile": "codex-fast" },
            { "run": "third", "origin": "origin-third", "profile": null },
        ]);
        three["scores"]["origin-third"] = json!({ "branch": "run/third", "base": "base-sha", "state": "ready", "gates": { "ok": true } });
        assert_eq!(
            agree(
                &three,
                &strings(&["run/green", "run/red", "run/third"]),
                &strings(&["run/green", "run/third", "run/red"]),
                1.0
            ),
            json!({ "winner": "origin-green" })
        );
        let g = group();
        assert_eq!(
            agree(
                &g,
                &strings(&["run/red", "run/green"]),
                &strings(&["run/green", "run/red"]),
                1.0
            ),
            json!({ "winner": "origin-green" })
        );
    }

    #[test]
    fn two_reviewers_split_or_report_no_eligible_member() {
        let mut two_green = group();
        two_green["scores"] = json!({
            "origin-red": { "branch": "run/red", "base": "base-sha", "state": "ready", "gates": { "ok": true } },
            "origin-green": { "branch": "run/green", "base": "base-sha", "state": "ready", "gates": { "ok": true } },
        });
        assert_eq!(
            agree(
                &two_green,
                &strings(&["run/red", "run/green"]),
                &strings(&["run/green", "run/red"]),
                1.0
            ),
            json!({ "reason": "the reviewers disagree: run/red or run/green" })
        );
        let g = group();
        assert_eq!(
            agree(&g, &strings(&["run/red"]), &strings(&["run/red"]), 1.0),
            json!({ "reason": "no member passed the gates" })
        );
    }

    #[test]
    fn file_spread_deduplicates_and_sorts_shared_and_unique_paths() {
        assert_eq!(
            file_spread(&json!({ "a": ["x.ts", "y.ts", "a.ts"], "b": ["y.ts", "x.ts", "b.ts"] })),
            json!({ "every": ["x.ts", "y.ts"], "only": { "a": ["a.ts"], "b": ["b.ts"] } })
        );
        assert_eq!(
            file_spread(&json!({ "a": ["two.ts"], "b": ["two.ts"], "c": ["c.ts"] })),
            json!({ "every": [], "only": { "c": ["c.ts"] } })
        );
        assert_eq!(
            file_spread(&json!({ "a": ["x.ts"] })),
            json!({ "every": [], "only": { "a": ["x.ts"] } })
        );
        assert_eq!(
            file_spread(&json!({ "a": ["x.ts", "x.ts"], "b": [] })),
            json!({ "every": [], "only": { "a": ["x.ts"] } })
        );
    }

    #[test]
    fn compare_prompt_can_reverse_members_and_list_file_spread() {
        let dry = json!({
            "origin-red": { "branch": "run/red", "base": "base-sha", "head": "h1", "gates": { "ok": true }, "minimum": 1 },
            "origin-green": { "branch": "run/green", "base": "base-sha", "head": "h2", "gates": { "ok": true }, "minimum": 1 },
        });
        let forward = compare_prompt(&group(), &dry);
        let backward = compare_prompt_with_options(&group(), &dry, true, None);
        assert!(forward.find("## run/red").unwrap() < forward.find("## run/green").unwrap());
        assert!(backward.find("## run/green").unwrap() < backward.find("## run/red").unwrap());
        let mut a = forward.lines().map(str::to_string).collect::<Vec<_>>();
        let mut b = backward.lines().map(str::to_string).collect::<Vec<_>>();
        a.sort();
        b.sort();
        assert_eq!(a, b);

        let files = json!({ "origin-red": ["x.ts", "r.ts"], "origin-green": ["x.ts"] });
        let text = compare_prompt_with_options(&group(), &dry, false, Some(&files));
        assert!(text.contains("Files every branch touched: x.ts"));
        assert!(text.contains("Files only run/red touched: r.ts"));
        assert!(!text.contains("Files only run/green touched"));

        let many = Value::Array((0..45).map(|i| json!(format!("f{i}.ts"))).collect());
        let text = compare_prompt_with_options(
            &group(),
            &dry,
            false,
            Some(&json!({ "origin-red": many, "origin-green": [] })),
        );
        assert!(text.contains("and 5 more"));
        assert!(!text.contains("f9.ts"));
        assert!(!compare_prompt(&group(), &dry).contains("Files "));
    }
}
