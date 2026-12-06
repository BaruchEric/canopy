//! Holdout scenarios (`src/core/scenario.ts`): test files kept outside
//! every checkout, under `<configDir>/scenarios/<repo key>/`, that the
//! landing queue runs after a repo's gates. A set is a folder of markdown
//! files, one scenario each:
//!
//! ```text
//! ---
//! name: checkout-flow        short name, the same rule as a gate name
//! kind: command              command (default) or judge
//! run: bun test "$SCENARIO_DIR/checkout.test.ts"   command only, optional
//! evidence: src/a.ts src/b.ts                      judge only, repo paths
//! ---
//! A judge scenario's story goes here.
//! ```
//!
//! A command scenario without a run line runs the set's default. The repo
//! may tune the set in `.canopy/scenarios.json`. A settings file that is
//! not JSON carries the JSON.parse diagnostic; `SettingsError::unheld` marks
//! a value or diagnostic the wire model cannot retain.

use crate::gates::is_gate_name;
use crate::js::{number_string, truthy_at};
use crate::pathx::{JS_S, js_trim};
use crate::workflow::frontmatter;
use serde_json::Value;

/// `SCENARIOS_FILE`
pub const SCENARIOS_FILE: &str = ".canopy/scenarios.json";
/// `SCENARIO_DIR_VAR`: the variable a line finds the set's copy in.
pub const SCENARIO_DIR_VAR: &str = "SCENARIO_DIR";
/// `DEFAULT_RUN`
pub const DEFAULT_RUN: &str = "bun test \"$SCENARIO_DIR\"";
/// `MAX_TIMEOUT`: the whole set's seconds, and one scenario's most.
pub const MAX_TIMEOUT: f64 = 1800.0;

/// `Scenario`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scenario {
    pub name: String,
    /// "command" or "judge"
    pub kind: String,
    /// the shell line; a command scenario without one runs the set's default
    pub run: Option<String>,
    /// judge only: files the judge reads from the worktree
    pub evidence: Vec<String>,
    /// judge only: the story
    pub body: String,
}

/// `ScenarioSet`: the scenarios in file name order, and the files that
/// could not be read, each named with why (never a line of the file).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScenarioSet {
    pub scenarios: Vec<Scenario>,
    pub errors: Vec<(String, String)>,
}

/// `ScenarioSettings`
#[derive(Debug, Clone, PartialEq)]
pub struct ScenarioSettings {
    pub run: String,
    /// "jev" or "off"
    pub judge: String,
    pub minimum: f64,
    /// seconds
    pub timeout: f64,
}

impl Default for ScenarioSettings {
    /// `DEFAULT_SETTINGS`
    fn default() -> Self {
        Self {
            run: DEFAULT_RUN.into(),
            judge: "jev".into(),
            minimum: 1.0,
            timeout: 600.0,
        }
    }
}

/// `parseScenario()`: one file's scenario, or why it cannot be read.
pub fn parse_scenario(file: &str, text: &str) -> Result<Scenario, String> {
    let (keys, body) = match frontmatter(text) {
        Ok(fm) => fm,
        Err(msg) => {
            // the parser's message may quote a line of the file; name the problem, never the text
            return Err(if msg.starts_with("no frontmatter") {
                format!("{file}: no frontmatter: the file must start with a --- block")
            } else if msg.starts_with("frontmatter never closes") {
                format!("{file}: frontmatter never closes: no second --- line")
            } else {
                format!("{file}: frontmatter line is not key: value")
            });
        }
    };
    let name = match keys.get("name") {
        Some(n) if is_gate_name(n) => n.to_string(),
        _ => {
            return Err(format!(
                "{file}: name must be a short name of letters, digits, dots, dashes or underscores"
            ));
        }
    };
    let kind = match keys
        .get("kind")
        .filter(|k| !k.is_empty())
        .unwrap_or("command")
    {
        k @ ("command" | "judge") => k.to_string(),
        _ => return Err(format!("{file}: kind must be command or judge")),
    };
    let run = keys.get("run").unwrap_or("").to_string();
    if run.contains("CANOPY_") {
        return Err(format!("{file}: run must not name a CANOPY_ variable"));
    }
    let ws = regex::Regex::new(&format!("{JS_S}+")).expect("JS_S is a class");
    let evidence: Vec<String> = ws
        .split(keys.get("evidence").unwrap_or(""))
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    if !evidence.is_empty() && kind != "judge" {
        return Err(format!("{file}: evidence is only read by kind: judge"));
    }
    if evidence
        .iter()
        .any(|p| p.starts_with('/') || p.split('/').any(|x| x == ".."))
    {
        return Err(format!("{file}: evidence must be paths inside the repo"));
    }
    let body = js_trim(&body).to_string();
    if kind == "judge" && body.is_empty() {
        return Err(format!(
            "{file}: a judge scenario needs a story below the frontmatter"
        ));
    }
    Ok(Scenario {
        name,
        kind,
        run: (!run.is_empty()).then_some(run),
        evidence,
        body,
    })
}

/// `parseScenarioSet()`: every file's scenario in file name order (by code
/// unit, as the TypeScript compares), a bad file named and the rest kept,
/// and a second file with a name taken refused.
pub fn parse_scenario_set(files: &[(String, String)]) -> ScenarioSet {
    let mut sorted: Vec<&(String, String)> = files.iter().collect();
    sorted.sort_by(|a, b| crate::pathx::js_cmp(&a.0, &b.0));
    let mut set = ScenarioSet::default();
    let mut seen: Vec<(String, String)> = vec![];
    for (file, text) in sorted {
        match parse_scenario(file, text) {
            Err(e) => set.errors.push((file.clone(), e)),
            Ok(s) => {
                if let Some((_, first)) = seen.iter().find(|(n, _)| *n == s.name) {
                    set.errors.push((
                        file.clone(),
                        format!("{file}: a scenario named {} is in {first} already", s.name),
                    ));
                    continue;
                }
                seen.push((s.name.clone(), file.clone()));
                set.scenarios.push(s);
            }
        }
    }
    set
}

/// Why `.canopy/scenarios.json` cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsError {
    pub error: String,
    /// The input or diagnostic exceeds what the JSON wire model can retain.
    pub unheld: bool,
}

fn bad(error: String) -> SettingsError {
    SettingsError {
        error,
        unheld: false,
    }
}

/// `parseScenariosFile()`: the settings, the defaults for what it leaves
/// out, or why it cannot be.
pub fn parse_scenarios_file(text: &str) -> Result<ScenarioSettings, SettingsError> {
    let raw: Value = serde_json::from_str(text).map_err(|e| {
        let words = crate::jsjson::syntax_error_text(text);
        SettingsError {
            unheld: words.is_none(),
            error: format!(
                "{SCENARIOS_FILE} is not JSON: {}",
                words.unwrap_or_else(|| e.to_string())
            ),
        }
    })?;
    let Some(obj) = raw.as_object() else {
        return Err(bad(format!("{SCENARIOS_FILE} must be an object")));
    };
    let mut out = ScenarioSettings::default();
    if let Some(run) = obj.get("run") {
        let Some(r) = run.as_str().filter(|r| !js_trim(r).is_empty()) else {
            return Err(bad(format!("{SCENARIOS_FILE}: run must be a shell line")));
        };
        if r.contains("CANOPY_") {
            return Err(bad(format!(
                "{SCENARIOS_FILE}: run must not name a CANOPY_ variable"
            )));
        }
        out.run = js_trim(r).to_string();
    }
    if let Some(judge) = obj.get("judge") {
        match judge.as_str() {
            Some(j @ ("jev" | "off")) => out.judge = j.to_string(),
            _ => return Err(bad(format!("{SCENARIOS_FILE}: judge must be jev or off"))),
        }
    }
    if let Some(minimum) = obj.get("minimum") {
        match minimum.as_f64() {
            Some(m) if (0.0..=1.0).contains(&m) => out.minimum = m,
            _ => {
                return Err(bad(format!(
                    "{SCENARIOS_FILE}: minimum must be a number from 0 to 1"
                )));
            }
        }
    }
    if let Some(timeout) = obj.get("timeout") {
        let Some(t) = timeout.as_f64().filter(|t| t.fract() == 0.0 && *t >= 1.0) else {
            return Err(bad(format!(
                "{SCENARIOS_FILE}: timeout must be a positive whole number of seconds"
            )));
        };
        if t > MAX_TIMEOUT {
            return Err(bad(format!(
                "{SCENARIOS_FILE}: timeout must be at most {} seconds",
                number_string(MAX_TIMEOUT)
            )));
        }
        out.timeout = t;
    }
    Ok(out)
}

/// `scenarioTemplate()`: the file `canopy scenarios add` writes.
pub fn scenario_template(name: &str, kind: &str, run: Option<&str>) -> String {
    let run_line = run
        .filter(|r| !r.is_empty())
        .map(|r| format!("run: {r}\n"))
        .unwrap_or_default();
    let head = format!("---\nname: {name}\nkind: {kind}\n{run_line}---\n");
    if kind == "judge" {
        format!("{head}What a user does, and what they should see when it works.\n")
    } else {
        head
    }
}

/// `scoreOf()`: the mean satisfaction over `total` scenarios; a result not
/// run counts 0; 1 when total is 0.
pub fn score_of(results: &[Value], total: usize) -> f64 {
    if total == 0 {
        return 1.0;
    }
    let sum: f64 = results
        .iter()
        .map(
            |r| match r.get("p").filter(|p| !p.is_null()).and_then(Value::as_f64) {
                Some(p) => p,
                None if truthy_at(r, "ok") => 1.0,
                None => 0.0,
            },
        )
        .sum();
    sum / total as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CMD: &str = "---\nname: checkout-flow\nkind: command\nrun: bun test \"$SCENARIO_DIR/checkout.test.ts\"\n---\n";
    const JUDGE: &str = "---\nname: refund\nkind: judge\nevidence: src/refund.ts src/mail.ts\n---\nA customer asks for a refund.\n";

    fn sc(name: &str, kind: &str, run: Option<&str>, evidence: &[&str], body: &str) -> Scenario {
        Scenario {
            name: name.into(),
            kind: kind.into(),
            run: run.map(str::to_string),
            evidence: evidence.iter().map(|s| s.to_string()).collect(),
            body: body.into(),
        }
    }

    #[test]
    fn both_kinds() {
        assert_eq!(
            parse_scenario("checkout-flow.md", CMD),
            Ok(sc(
                "checkout-flow",
                "command",
                Some("bun test \"$SCENARIO_DIR/checkout.test.ts\""),
                &[],
                ""
            ))
        );
        assert_eq!(
            parse_scenario("refund.md", JUDGE),
            Ok(sc(
                "refund",
                "judge",
                None,
                &["src/refund.ts", "src/mail.ts"],
                "A customer asks for a refund."
            ))
        );
    }

    #[test]
    fn kind_defaults_to_command_and_run_is_optional() {
        assert_eq!(
            parse_scenario("a.md", "---\nname: a\n---\n"),
            Ok(sc("a", "command", None, &[], ""))
        );
    }

    #[test]
    fn a_missing_or_bad_name() {
        let want = Err(
            "a.md: name must be a short name of letters, digits, dots, dashes or underscores"
                .to_string(),
        );
        assert_eq!(parse_scenario("a.md", "---\nkind: command\n---\n"), want);
        assert_eq!(parse_scenario("a.md", "---\nname: ../x\n---\n"), want);
    }

    #[test]
    fn a_run_line_naming_a_canopy_variable_is_refused() {
        assert_eq!(
            parse_scenario(
                "a.md",
                "---\nname: a\nrun: cat $CANOPY_CONFIG_DIR/callers.json\n---\n"
            ),
            Err("a.md: run must not name a CANOPY_ variable".into())
        );
    }

    #[test]
    fn evidence_outside_the_repo_or_on_a_command_scenario_is_refused() {
        assert_eq!(
            parse_scenario(
                "a.md",
                "---\nname: a\nkind: judge\nevidence: /etc/passwd\n---\nstory\n"
            ),
            Err("a.md: evidence must be paths inside the repo".into())
        );
        assert_eq!(
            parse_scenario(
                "a.md",
                "---\nname: a\nkind: judge\nevidence: src/../../x\n---\nstory\n"
            ),
            Err("a.md: evidence must be paths inside the repo".into())
        );
        assert_eq!(
            parse_scenario("a.md", "---\nname: a\nevidence: src/x.ts\n---\n"),
            Err("a.md: evidence is only read by kind: judge".into())
        );
    }

    #[test]
    fn a_judge_scenario_needs_a_story() {
        assert_eq!(
            parse_scenario("a.md", "---\nname: a\nkind: judge\n---\n\n"),
            Err("a.md: a judge scenario needs a story below the frontmatter".into())
        );
    }

    #[test]
    fn no_frontmatter_or_one_that_never_closes_names_the_file() {
        assert_eq!(
            parse_scenario("a.md", "name: a\n"),
            Err("a.md: no frontmatter: the file must start with a --- block".into())
        );
        assert_eq!(
            parse_scenario("a.md", "---\nname: a\n"),
            Err("a.md: frontmatter never closes: no second --- line".into())
        );
    }

    #[test]
    fn a_bad_kind_names_the_file_and_not_the_value() {
        assert_eq!(
            parse_scenario("a.md", "---\nname: a\nkind: secret-word\n---\n"),
            Err("a.md: kind must be command or judge".into())
        );
    }

    #[test]
    fn a_story_line_above_the_closing_names_the_file_and_never_quotes_the_line() {
        let e = parse_scenario(
            "refund.md",
            "---\nname: refund\nkind: judge\nThe customer gets the refund within a day.\n---\n",
        )
        .unwrap_err();
        assert_eq!(e, "refund.md: frontmatter line is not key: value");
        assert!(!e.contains("customer") && !e.contains("refund within a day"));
    }

    fn files(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    #[test]
    fn a_bad_file_is_named_and_the_rest_are_kept_in_file_name_order() {
        let set = parse_scenario_set(&files(&[
            ("b.md", &CMD.replace("checkout-flow", "b")),
            ("broken.md", "nope"),
            ("a.md", &CMD.replace("checkout-flow", "a")),
        ]));
        let names: Vec<&str> = set.scenarios.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["a", "b"]);
        assert_eq!(
            set.errors,
            vec![(
                "broken.md".to_string(),
                "broken.md: no frontmatter: the file must start with a --- block".to_string()
            )]
        );
    }

    #[test]
    fn two_files_with_one_name_the_second_is_an_error() {
        let set = parse_scenario_set(&files(&[("a.md", CMD), ("b.md", CMD)]));
        assert_eq!(set.scenarios.len(), 1);
        assert_eq!(
            set.errors,
            vec![(
                "b.md".to_string(),
                "b.md: a scenario named checkout-flow is in a.md already".to_string()
            )]
        );
    }

    #[test]
    fn defaults_and_limits() {
        assert_eq!(parse_scenarios_file("{}"), Ok(ScenarioSettings::default()));
        assert_eq!(
            ScenarioSettings::default(),
            ScenarioSettings {
                run: DEFAULT_RUN.into(),
                judge: "jev".into(),
                minimum: 1.0,
                timeout: 600.0
            }
        );
        assert_eq!(
            parse_scenarios_file(
                r#"{"run": "make e2e", "judge": "off", "minimum": 0.8, "timeout": 1800}"#
            ),
            Ok(ScenarioSettings {
                run: "make e2e".into(),
                judge: "off".into(),
                minimum: 0.8,
                timeout: 1800.0
            })
        );
        let e = |t: &str| parse_scenarios_file(t).unwrap_err().error;
        assert_eq!(
            e(r#"{"timeout": 1801}"#),
            ".canopy/scenarios.json: timeout must be at most 1800 seconds"
        );
        assert_eq!(
            e(r#"{"minimum": 2}"#),
            ".canopy/scenarios.json: minimum must be a number from 0 to 1"
        );
        assert_eq!(
            e(r#"{"judge": "claude"}"#),
            ".canopy/scenarios.json: judge must be jev or off"
        );
        assert_eq!(
            e(r#"{"run": "echo $CANOPY_API"}"#),
            ".canopy/scenarios.json: run must not name a CANOPY_ variable"
        );
        assert_eq!(e("[]"), ".canopy/scenarios.json must be an object");
        assert_eq!(
            e("{"),
            ".canopy/scenarios.json is not JSON: JSON Parse error: Expected '}'"
        );
        assert!(parse_scenarios_file("😀").unwrap_err().unheld);
    }

    #[test]
    fn scenario_template_writes_the_files_the_cli_adds() {
        assert_eq!(
            scenario_template("checkout-flow", "command", None),
            "---\nname: checkout-flow\nkind: command\n---\n"
        );
        assert_eq!(
            scenario_template("checkout-flow", "command", Some("make e2e")),
            "---\nname: checkout-flow\nkind: command\nrun: make e2e\n---\n"
        );
        assert_eq!(
            scenario_template("refund", "judge", None),
            "---\nname: refund\nkind: judge\n---\nWhat a user does, and what they should see when it works.\n"
        );
    }

    #[test]
    fn score_of_is_the_mean_over_total_with_unrun_scenarios_at_0() {
        let r = |ok: bool, p: Option<f64>| {
            let mut v = json!({ "name": "x", "kind": "command", "ok": ok });
            if let Some(p) = p {
                v["p"] = json!(p);
            }
            v
        };
        assert_eq!(score_of(&[], 0), 1.0);
        assert!(
            (score_of(&[r(true, None), r(false, None), r(true, None)], 3) - 2.0 / 3.0).abs() < 1e-9
        );
        assert!((score_of(&[r(true, None), r(true, Some(0.5))], 4) - 0.375).abs() < 1e-9);
    }
}
