//! The work a restart would cut off (`src/core/going.ts`).
//!
//! This projection is deliberately small.  `/api/going` is open because the
//! deployment script asks it without a token, so it names only an id, a repo
//! (or a bounded list of repos) and a coarse state.  Agent words, notes,
//! branches, paths and step/scenario names never cross this boundary.

use serde::{Deserialize, Serialize};
use serde_json::Value;

const FLEET_SHOWN: usize = 3;

/// The kind of live work a going line describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GoingKind {
    Run,
    Flow,
    Fleet,
    Landing,
}

/// What a backend has going that recreating it would cut off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Going {
    pub kind: GoingKind,
    pub id: String,
    /// The repo id, or a bounded list for a fleet.
    pub repo: String,
    /// The coarse state in the deployment script's words.
    pub doing: String,
}

fn str_at<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn field(value: &Value, key: &str) -> String {
    str_at(value, key).unwrap_or_default().to_string()
}

/// The work a restart would cut off.
///
/// The inputs are the same JSON records exposed by the server's live hubs:
/// runs, flows, fleets and landing entries.  Keeping this helper on JSON
/// avoids a second set of public record types and preserves the exact fields
/// the TypeScript projection reads from each record.
pub fn going_of(
    runs: &[Value],
    flows: &[Value],
    fleets: &[Value],
    landing: &[Value],
) -> Vec<Going> {
    let mut out = Vec::new();

    for run in runs {
        let cards = run
            .get("tasks")
            .and_then(Value::as_array)
            .map(|tasks| {
                tasks
                    .iter()
                    .filter(|task| {
                        matches!(str_at(task, "state"), Some("queued") | Some("running"))
                    })
                    .count()
            })
            .unwrap_or(0);
        let status = str_at(run, "status");
        let between =
            str_at(run, "action") == Some("coordinate") && status == Some("idle") && cards > 0;
        if !matches!(status, Some("working") | Some("waiting")) && !between {
            continue;
        }
        let state = if status == Some("waiting") {
            "waiting on a prompt".to_string()
        } else if between {
            format!(
                "idle with {cards} {} queued or running",
                if cards == 1 { "card" } else { "cards" }
            )
        } else {
            "working".to_string()
        };
        out.push(Going {
            kind: GoingKind::Run,
            id: field(run, "id"),
            repo: field(run, "repoId"),
            doing: format!("{}, {state}", field(run, "verb")),
        });
    }

    for flow in flows {
        let status = str_at(flow, "status");
        if !matches!(status, Some("working") | Some("waiting")) {
            continue;
        }
        let current = flow
            .get("current")
            .and_then(Value::as_f64)
            .unwrap_or(f64::NAN);
        let steps = flow
            .get("steps")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let waiting = if status == Some("waiting") {
            ", waiting on a prompt"
        } else {
            ""
        };
        out.push(Going {
            kind: GoingKind::Flow,
            id: field(flow, "id"),
            repo: field(flow, "repoId"),
            doing: format!(
                "{}, at step {} of {}{}",
                field(flow, "verb"),
                crate::js::number_string(current + 1.0),
                steps,
                waiting
            ),
        });
    }

    for fleet in fleets {
        if str_at(fleet, "status") != Some("working") {
            continue;
        }
        let ids: Vec<String> = fleet
            .get("repos")
            .and_then(Value::as_array)
            .map(|repos| repos.iter().map(|repo| field(repo, "repoId")).collect())
            .unwrap_or_default();
        let mut repo = ids
            .iter()
            .take(FLEET_SHOWN)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        if ids.len() > FLEET_SHOWN {
            repo.push_str(&format!(" and {} more", ids.len() - FLEET_SHOWN));
        }
        out.push(Going {
            kind: GoingKind::Fleet,
            id: field(fleet, "id"),
            repo,
            doing: field(fleet, "verb"),
        });
    }

    for entry in landing {
        if !crate::landing::working(entry) {
            continue;
        }
        let state = field(entry, "state");
        let gate = (state == "gate")
            .then(|| str_at(entry, "gate").filter(|gate| !gate.is_empty()))
            .flatten();
        let doing = match gate {
            Some(gate) => format!("{state} ({gate})"),
            None => state,
        };
        out.push(Going {
            kind: GoingKind::Landing,
            id: field(entry, "id"),
            repo: field(entry, "repoId"),
            doing,
        });
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn json_lines(runs: &[Value], flows: &[Value], fleets: &[Value], landing: &[Value]) -> Value {
        serde_json::to_value(going_of(runs, flows, fleets, landing)).unwrap()
    }

    #[test]
    fn runs_include_work_wait_and_coordinator_cards_only() {
        let runs = vec![
            json!({"id":"a","repoId":"apps/web","action":"ask","verb":"asking","status":"working"}),
            json!({"id":"b","repoId":"apps/web","action":"ask","verb":"asking","status":"waiting"}),
            json!({"id":"c","repoId":"apps/web","action":"chat","verb":"chatting","status":"idle"}),
            json!({"id":"d","repoId":"apps/web","action":"coordinate","verb":"coordinating","status":"idle","tasks":[{"state":"queued"},{"state":"running"},{"state":"done"}]}),
            json!({"id":"e","repoId":"apps/web","action":"coordinate","verb":"coordinating","status":"idle","tasks":[{"state":"done"}]}),
        ];
        assert_eq!(
            json_lines(&runs, &[], &[], &[]),
            json!([
                {"kind":"run","id":"a","repo":"apps/web","doing":"asking, working"},
                {"kind":"run","id":"b","repo":"apps/web","doing":"asking, waiting on a prompt"},
                {"kind":"run","id":"d","repo":"apps/web","doing":"coordinating, idle with 2 cards queued or running"}
            ])
        );
    }

    #[test]
    fn flows_use_step_place_and_wait_word_only() {
        let flows = vec![
            json!({"id":"f1","repoId":"apps/web","verb":"shipping","status":"working","current":1,"steps":[{},{}],"note":"secret"}),
            json!({"id":"f2","repoId":"apps/web","verb":"shipping","status":"waiting","current":0,"steps":[{},{}]}),
            json!({"id":"f3","repoId":"apps/web","verb":"shipping","status":"gated","current":0,"steps":[{}]}),
        ];
        assert_eq!(
            json_lines(&[], &flows, &[], &[]),
            json!([
                {"kind":"flow","id":"f1","repo":"apps/web","doing":"shipping, at step 2 of 2"},
                {"kind":"flow","id":"f2","repo":"apps/web","doing":"shipping, at step 1 of 2, waiting on a prompt"}
            ])
        );
    }

    #[test]
    fn flow_step_place_uses_javascript_number_formatting() {
        let flows = vec![
            json!({"id":"f1","repoId":"apps/web","verb":"shipping","status":"working","current":2.0,"steps":[{}, {}, {}]}),
            json!({"id":"f2","repoId":"apps/web","verb":"shipping","status":"waiting","current":-1,"steps":[{}, {}]}),
        ];
        assert_eq!(
            json_lines(&[], &flows, &[], &[]),
            json!([
                {"kind":"flow","id":"f1","repo":"apps/web","doing":"shipping, at step 3 of 3"},
                {"kind":"flow","id":"f2","repo":"apps/web","doing":"shipping, at step 0 of 2, waiting on a prompt"}
            ])
        );
    }

    #[test]
    fn fleets_show_three_repo_ids_and_count_the_rest() {
        let fleets = vec![
            json!({"id":"g1","verb":"shipping","status":"working","repos":[{"repoId":"a"},{"repoId":"b"},{"repoId":"c"},{"repoId":"d"},{"repoId":"e"}]}),
            json!({"id":"g2","verb":"shipping","status":"working","repos":[{"repoId":"a"},{"repoId":"b"}]}),
            json!({"id":"g3","verb":"shipping","status":"done","repos":[{"repoId":"a"}]}),
        ];
        assert_eq!(
            json_lines(&[], &[], &fleets, &[]),
            json!([
                {"kind":"fleet","id":"g1","repo":"a, b, c and 2 more","doing":"shipping"},
                {"kind":"fleet","id":"g2","repo":"a, b","doing":"shipping"}
            ])
        );
    }

    #[test]
    fn landing_names_only_working_state_and_gate() {
        let states = [
            "queued",
            "rebasing",
            "setup",
            "gate",
            "scenarios",
            "landing",
            "landed",
            "waiting",
            "judge",
            "conflict",
            "red",
            "moved",
        ];
        let entries: Vec<Value> = states
            .iter()
            .enumerate()
            .map(|(i, state)| {
                let mut entry = json!({"id":format!("l{i}"),"repoId":"apps/web","state":state});
                if *state == "gate" {
                    entry["gate"] = json!("typecheck");
                }
                entry
            })
            .collect();
        let got = going_of(&[], &[], &[], &entries);
        assert_eq!(
            got.iter()
                .map(|line| format!("{} {}", line.id, line.doing))
                .collect::<Vec<_>>(),
            [
                "l1 rebasing",
                "l2 setup",
                "l3 gate (typecheck)",
                "l4 scenarios",
                "l5 landing"
            ]
        );
    }

    #[test]
    fn projection_does_not_leak_agent_words_or_paths() {
        let runs = vec![json!({
            "id":"r1", "repoId":"apps/web", "action":"ask", "verb":"asking",
            "status":"working", "progress":"reading .env", "note":"secret note",
            "branch":{"name":"canopy/fix-the-login","dir":"/tmp/work"}
        })];
        let flows = vec![json!({
            "id":"f1", "repoId":"apps/web", "verb":"shipping", "status":"working",
            "current":0, "steps":[{"name":"deploy"}], "note":"secret plan"
        })];
        let entries = vec![json!({
            "id":"l1", "repoId":"apps/web", "state":"scenarios", "gate":"refund-holdout",
            "repoPath":"/dev/apps/web", "dir":"/tmp/x", "note":"fix the login"
        })];
        let text = serde_json::to_string(&going_of(&runs, &flows, &[], &entries)).unwrap();
        for leak in [
            "reading .env",
            "secret note",
            "fix-the-login",
            "fix the login",
            "deploy",
            "/dev/apps/web",
            "/tmp/x",
            "refund-holdout",
        ] {
            assert!(!text.contains(leak), "leaked {leak}: {text}");
        }
    }
}
