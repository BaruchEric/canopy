//! The words and names of `src/core/diagnosis.ts` (FR-075), as `canopy
//! diagnosis` reads and prints them: where the analysis and its page live,
//! the languages and a run's pick, `languageWord`, `diagnosisFailure`,
//! `diagnosisLine`, `changesLine`, `othersLine` and `diagnosisHead`. The
//! module also owns the bounded overview/settings readers and the analysis
//! command/receipt helpers used by the server.

use crate::js::{template, truthy};
use serde_json::{Value, json};
use std::collections::HashSet;

/// `DIAGNOSIS_FOLDER`: the analysis's folder under the checkout's
/// `.archify/`.
pub const DIAGNOSIS_FOLDER: &str = "diagnosis";

/// `DIAGNOSIS_PATH`: where the analysis lives, from the checkout's root
/// (`${ARCHIFY_FOLDER}/${DIAGNOSIS_FOLDER}`; a test holds the two equal).
pub const DIAGNOSIS_PATH: &str = ".archify/diagnosis";

/// `DIAGNOSIS_PAGE`: the analysis's page.
pub const DIAGNOSIS_PAGE: &str = "repo.analysis.html";

/// `DIAGNOSIS_LANGUAGES`: what Code Analysis reads, one per run.
pub const DIAGNOSIS_LANGUAGES: [&str; 7] = ["ts", "py", "java", "go", "rust", "c", "cpp"];

/// `isDiagnosisLanguage()`.
pub fn is_diagnosis_language(v: &str) -> bool {
    DIAGNOSIS_LANGUAGES.contains(&v)
}

/// `isDiagnosisPick()`: a run's language, one of the above or `auto`.
pub fn is_diagnosis_pick(v: &str) -> bool {
    v == "auto" || is_diagnosis_language(v)
}

const LEADS_MAX: usize = 5;
const OTHERS_MAX: usize = 10;
const TEXT_MAX: usize = 600;
const EXCLUDE_MAX: usize = 100;
const GLOB_MAX: usize = 200;
const IGNORED_MAX: usize = 300;

fn count(v: Option<&Value>) -> u64 {
    let Some(n) = v.and_then(Value::as_f64) else {
        return 0;
    };
    if (0.0..=9_007_199_254_740_991.0).contains(&n) && n.fract() == 0.0 {
        n as u64
    } else {
        0
    }
}

fn text(v: Option<&Value>, max: usize) -> Option<String> {
    let s = v?.as_str()?.trim();
    (!s.is_empty()).then(|| s.chars().take(max).collect())
}

fn array_len(v: Option<&Value>) -> u64 {
    v.and_then(Value::as_array)
        .map_or(0, |items| items.len() as u64)
}

/// The bounded facts canopy keeps from an untrusted `overview.json`.
pub fn parse_overview(raw: Option<&Value>) -> Option<Value> {
    let object = raw?.as_object()?;
    let counts = object.get("counts")?.as_object()?;
    let coverage = object.get("coverage").and_then(Value::as_object);
    let files = coverage
        .and_then(|coverage| coverage.get("files"))
        .and_then(Value::as_object);
    let investigation = object.get("investigation").and_then(Value::as_object);

    let mut leads = Vec::new();
    if let Some(items) = investigation
        .and_then(|investigation| investigation.get("leads"))
        .and_then(Value::as_array)
    {
        for item in items {
            if leads.len() >= LEADS_MAX {
                break;
            }
            let Some(item) = item.as_object() else {
                continue;
            };
            let Some(message) = text(item.get("message"), TEXT_MAX) else {
                continue;
            };
            let severity = match item.get("severity").and_then(Value::as_str) {
                Some("error") => "error",
                Some("warning") => "warning",
                Some("info") => "info",
                _ => "info",
            };
            leads.push(json!({
                "code": text(item.get("code"), 80).unwrap_or_else(|| "finding".into()),
                "severity": severity,
                "message": message,
                "where": text(item.get("where"), 300),
            }));
        }
    }

    let mut others = Vec::new();
    if let Some(items) = coverage
        .and_then(|coverage| coverage.get("otherLanguages"))
        .and_then(Value::as_array)
    {
        for item in items {
            if others.len() >= OTHERS_MAX {
                break;
            }
            let Some(item) = item.as_object() else {
                continue;
            };
            let Some(language) = text(item.get("adapter"), 20) else {
                continue;
            };
            let files = count(item.get("files"));
            if files > 0 {
                others.push(json!({ "language": language, "files": files }));
            }
        }
    }

    let comparison = object
        .get("review")
        .and_then(Value::as_object)
        .and_then(|review| review.get("comparison"))
        .and_then(Value::as_object);
    let changes = comparison.map(|comparison| {
        json!({
            "comparable": comparison.get("comparable") != Some(&Value::Bool(false)),
            "added": array_len(comparison.get("new")),
            "gone": array_len(comparison.get("notDetected")) + array_len(comparison.get("fixed")),
            "changed": array_len(comparison.get("evidenceChanged")),
        })
    });

    Some(json!({
        "language": text(coverage.and_then(|coverage| coverage.get("language")), 20),
        "files": count(files.and_then(|files| files.get("analyzed"))),
        "findings": count(counts.get("findings")),
        "errors": count(counts.get("error")),
        "warnings": count(counts.get("warning")),
        "leads": leads,
        "others": others,
        "changes": changes,
    }))
}

fn is_glob(v: &Value) -> Option<String> {
    let value = v.as_str()?;
    if value.trim().is_empty()
        || value.chars().count() > GLOB_MAX
        || value.chars().any(|c| matches!(c, '\0' | '\n' | '\r'))
    {
        return None;
    }
    let mut depth = 0usize;
    let mut escaped = false;
    for c in value.chars() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '{' {
            depth += 1;
        } else if c == '}' && depth > 0 {
            depth -= 1;
        }
    }
    (depth == 0).then(|| value.trim().to_string())
}

/// Leniently read the two safe settings from `.canopy/diagnosis.json`.
pub fn parse_diagnosis_settings(raw: Option<&Value>) -> Value {
    let Some(raw) = raw.and_then(Value::as_object) else {
        return json!({ "language": null, "exclude": [] });
    };
    let language = raw
        .get("language")
        .and_then(Value::as_str)
        .filter(|language| is_diagnosis_language(language));
    let mut values = Vec::new();
    if let Some(exclude) = raw.get("exclude").and_then(Value::as_array) {
        values.extend(exclude.iter().filter_map(is_glob));
    }
    values.truncate(EXCLUDE_MAX);
    let mut seen = HashSet::new();
    values.retain(|value| seen.insert(value.clone()));
    json!({ "language": language, "exclude": values })
}

fn literal(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        if matches!(c, '\\' | '*' | '?' | '{' | '}' | ',') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Convert Git's ignored path list to bounded, literal analysis globs.
pub fn ignored_globs(paths: &[String]) -> Vec<String> {
    let mut clean = paths
        .iter()
        .filter(|path| {
            !path.is_empty()
                && !path.starts_with('/')
                && !path.chars().any(|c| matches!(c, '\0' | '\n' | '\r'))
                && !path.split('/').any(|part| part == "..")
        })
        .cloned()
        .collect::<Vec<_>>();
    clean.sort();
    clean.dedup();
    let mut folders = Vec::new();
    let mut files = Vec::new();
    for path in clean {
        if folders
            .iter()
            .any(|folder: &String| path.starts_with(folder))
        {
            continue;
        }
        if path.ends_with('/') {
            folders.push(path);
        } else {
            files.push(path);
        }
    }
    folders
        .into_iter()
        .map(|folder| format!("{}**", literal(&folder)))
        .chain(files.into_iter().map(|file| literal(&file)))
        .filter(|glob| glob.chars().count() <= GLOB_MAX * 4)
        .take(IGNORED_MAX)
        .collect()
}

/// Build the config handed to Archify. Only its merged exclude list survives.
pub fn diagnosis_config(defaults: Option<&Value>, ignored: &[String], settings: &Value) -> Value {
    let mut excludes = Vec::new();
    let mut seen = HashSet::new();
    if let Some(values) = defaults
        .and_then(Value::as_object)
        .and_then(|object| object.get("exclude"))
        .and_then(Value::as_array)
    {
        for value in values.iter().filter_map(Value::as_str) {
            if seen.insert(value.to_string()) {
                excludes.push(value.to_string());
            }
        }
    }
    for value in ignored.iter().map(String::as_str).chain(
        settings
            .get("exclude")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str),
    ) {
        if seen.insert(value.to_string()) {
            excludes.push(value.to_string());
        }
    }
    json!({ "exclude": excludes })
}

/// Arguments for one local `code-analysis prepare` invocation.
pub fn diagnosis_args(
    cli: &str,
    root: &str,
    out: &str,
    config: &str,
    language: Option<&str>,
) -> Vec<String> {
    let mut args = vec![
        cli.into(),
        "code-analysis".into(),
        "prepare".into(),
        root.into(),
        "--out".into(),
        out.into(),
        "--locale".into(),
        "en".into(),
        "--config".into(),
        config.into(),
    ];
    if let Some(language) = language {
        args.extend(["--language".into(), language.into()]);
    }
    args
}

/// Parse the final JSON receipt from `code-analysis prepare`.
pub fn parse_receipt(stdout: &str, code: i32) -> Result<(), String> {
    let line = stdout.trim().rsplit('\n').next().unwrap_or("");
    let raw = serde_json::from_str::<Value>(line).ok();
    if raw
        .as_ref()
        .and_then(Value::as_object)
        .and_then(|object| object.get("status"))
        .and_then(Value::as_str)
        == Some("ok")
        && code == 0
    {
        return Ok(());
    }
    let first = raw
        .as_ref()
        .and_then(Value::as_object)
        .and_then(|object| object.get("diagnostics"))
        .and_then(Value::as_array)
        .and_then(|items| items.iter().find_map(Value::as_object));
    let Some(message) = first.and_then(|first| text(first.get("message"), TEXT_MAX)) else {
        return Err(format!("the analysis failed (exit {code})"));
    };
    let hint = if first
        .and_then(|first| first.get("code"))
        .and_then(Value::as_str)
        == Some("extract/adapter-ambiguous")
    {
        " Pick the language to read and analyze again."
    } else {
        ""
    };
    Err(format!("{message}{hint}"))
}

/// `languageWord()`: a language as the page says it; a name canopy does
/// not know stays as it is.
pub fn language_word(language: Option<&Value>) -> String {
    let word = match language.and_then(Value::as_str) {
        Some("ts") => "JS/TS",
        Some("py") => "Python",
        Some("java") => "Java",
        Some("go") => "Go",
        Some("rust") => "Rust",
        Some("c") => "C",
        Some("cpp") => "C++",
        _ => return template(language),
    };
    word.into()
}

/// `diagnosisFailure()`: an older backend's bare 404 says what it means;
/// any other message stays as it is.
pub fn diagnosis_failure(message: &str) -> String {
    if message == "not found" {
        "this backend runs a canopy from before the Architecture Diagnosis; deploy the current one to it and try again".into()
    } else {
        message.into()
    }
}

/// `n.toLocaleString("en-US")`: thousands grouped with commas, at most
/// three fraction digits, the shortest decimal rounded half away from
/// zero as ICU rounds it.
pub fn locale_number(x: f64) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    let sign = if x.is_sign_negative() { "-" } else { "" };
    if x.is_infinite() {
        return format!("{sign}∞");
    }
    // the shortest digits that read back as x, and where the point goes
    let sci = format!("{:e}", x.abs());
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let point = exp.parse::<i64>().unwrap_or(0) + 1;
    let (mut whole, frac) = if point <= 0 {
        (
            "0".to_string(),
            format!("{}{digits}", "0".repeat(point.unsigned_abs() as usize)),
        )
    } else if point as usize >= digits.len() {
        (
            format!("{digits}{}", "0".repeat(point as usize - digits.len())),
            String::new(),
        )
    } else {
        let (w, f) = digits.split_at(point as usize);
        (w.to_string(), f.to_string())
    };
    let mut kept = frac.chars().take(3).collect::<String>();
    if frac.as_bytes().get(3).is_some_and(|d| *d >= b'5') {
        // one more in the last kept place, carried through the whole part
        let mut all: Vec<u8> = format!("{whole}{kept}").into_bytes();
        let mut i = all.len();
        loop {
            if i == 0 {
                all.insert(0, b'1');
                break;
            }
            i -= 1;
            if all[i] == b'9' {
                all[i] = b'0';
            } else {
                all[i] += 1;
                break;
            }
        }
        let s = String::from_utf8(all).unwrap_or_default();
        let (w, f) = s.split_at(s.len() - kept.len());
        (whole, kept) = (w.to_string(), f.to_string());
    }
    let kept = kept.trim_end_matches('0');
    let mut grouped = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    if kept.is_empty() {
        format!("{sign}{grouped}")
    } else {
        format!("{sign}{grouped}.{kept}")
    }
}

/// `plural(n, one)`, the count as en-US writes it.
fn plural(n: Option<&Value>, one: &str) -> String {
    let count = match n.and_then(Value::as_f64) {
        Some(x) => locale_number(x),
        None => template(n),
    };
    if n.and_then(Value::as_f64) == Some(1.0) {
        format!("{count} {one}")
    } else {
        format!("{count} {one}s")
    }
}

/// `v !== null`: a missing field is undefined, which is not null.
fn not_null(v: Option<&Value>) -> bool {
    !matches!(v, Some(Value::Null))
}

/// `diagnosisLine(info, ago)`: one line for a checkout's diagnosis. `ago`
/// words a unix-ms time; a missing one is NaN.
pub fn diagnosis_line(info: &Value, ago: impl Fn(f64) -> String) -> String {
    let report = info.get("report");
    let Some(r) = report.filter(|r| truthy(Some(r))) else {
        return if not_null(info.get("running")) {
            "analyzing the code…".into()
        } else {
            "no diagnosis yet".into()
        };
    };
    let when = format!(
        "analyzed {}",
        ago(crate::js::num_at(r, "builtAt").unwrap_or(f64::NAN))
    );
    let Some(f) = r.get("facts").filter(|f| truthy(Some(f))) else {
        return format!("{when}; its summary cannot be read");
    };
    let findings = f.get("findings");
    let what = if findings.and_then(Value::as_f64) == Some(0.0) {
        "nothing found".to_string()
    } else {
        let errors = f.get("errors");
        let errs = if truthy(errors) {
            format!(" ({})", plural(errors, "error"))
        } else {
            String::new()
        };
        format!("{}{errs}", plural(findings, "finding"))
    };
    let language = f.get("language");
    let of = if truthy(language) {
        format!(" of {}", language_word(language))
    } else {
        String::new()
    };
    format!("{what} in {}{of}, {when}", plural(f.get("files"), "file"))
}

/// `diagnosisHead()`: the compact count shown beside the diagnosis section.
pub fn diagnosis_head(info: Option<&Value>) -> String {
    let Some(info) = info else {
        return String::new();
    };
    if !matches!(info.get("running"), Some(Value::Null)) {
        return "analyzing".into();
    }
    let Some(facts) = info
        .get("report")
        .and_then(Value::as_object)
        .and_then(|report| report.get("facts"))
        .and_then(Value::as_object)
    else {
        return String::new();
    };
    let errors = facts.get("errors");
    if truthy(errors) {
        return plural(errors, "error");
    }
    if truthy(facts.get("findings")) {
        plural(facts.get("findings"), "finding")
    } else {
        "clean".into()
    }
}

/// `changesLine()`: how this analysis differs from the last, in a line;
/// None for a first one.
pub fn changes_line(changes: Option<&Value>) -> Option<String> {
    let c = changes.filter(|c| truthy(Some(c)))?;
    if !truthy(c.get("comparable")) {
        return Some("not comparable with the analysis before: the config, the rules or the files read changed".into());
    }
    let parts: Vec<String> = [
        ("added", "new"),
        ("gone", "no longer detected"),
        ("changed", "with changed code"),
    ]
    .iter()
    .filter(|(k, _)| truthy(c.get(*k)))
    .map(|(k, words)| format!("{} {words}", template(c.get(*k))))
    .collect();
    Some(if parts.is_empty() {
        "no change since the analysis before".into()
    } else {
        format!("since the analysis before: {}", parts.join(", "))
    })
}

/// `othersLine()`: the languages a run left out, in a line; None when it
/// read them all.
pub fn others_line(others: &[Value]) -> Option<String> {
    if others.is_empty() {
        return None;
    }
    let each: Vec<String> = others
        .iter()
        .map(|o| {
            format!(
                "{} of {}",
                plural(o.get("files"), "file"),
                language_word(o.get("language"))
            )
        })
        .collect();
    Some(format!("not read in this run: {}", each.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archify::ARCHIFY_FOLDER;
    use serde_json::json;

    fn facts() -> Value {
        json!({
            "language": "ts", "files": 263, "findings": 270, "errors": 2, "warnings": 104,
            "leads": [
                {"code": "coupling/cycle", "severity": "error", "message": "2 modules depend on each other at package level: src → src/components → src.", "where": "src/App.tsx:1"},
                {"code": "complexity/function", "severity": "warning", "message": "handleApi has cyclomatic complexity 982.", "where": null},
            ],
            "others": [{"language": "py", "files": 26}],
            "changes": {"comparable": true, "added": 1, "gone": 2, "changed": 1},
        })
    }

    fn with(mut v: Value, more: Value) -> Value {
        for (k, x) in more.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    }

    fn overview() -> Value {
        json!({
            "verdict": "attention",
            "counts": {"findings": 270, "error": 2, "warning": 104, "info": 164, "accepted": 0},
            "review": {"baseline": null, "comparison": {"comparable": true, "reasons": [], "new": ["A"], "notDetected": ["B", "C"], "fixed": [], "evidenceChanged": ["D"], "unchanged": 266}},
            "investigation": {"leads": [
                {"id": "COUP-1", "code": "coupling/cycle", "severity": "error", "message": "2 modules depend on each other at package level: src → src/components → src.", "where": "src/App.tsx:1", "symbol": null},
                {"id": "COMP-1", "code": "complexity/function", "severity": "warning", "message": "handleApi has cyclomatic complexity 982.", "where": null}
            ]},
            "coverage": {"language": "ts", "adapter": "typescript@5.9.3", "files": {"analyzed": 263, "excludedByRole": 147}, "otherLanguages": [{"adapter": "py", "files": 26}, {"adapter": "go", "files": 0}]}
        })
    }

    #[test]
    fn overview_reader_matches_bun_and_trusts_nothing() {
        assert_eq!(
            parse_overview(Some(&overview())).unwrap(),
            json!({
                "language": "ts", "files": 263, "findings": 270, "errors": 2, "warnings": 104,
                "leads": [
                    {"code": "coupling/cycle", "severity": "error", "message": "2 modules depend on each other at package level: src → src/components → src.", "where": "src/App.tsx:1"},
                    {"code": "complexity/function", "severity": "warning", "message": "handleApi has cyclomatic complexity 982.", "where": null}
                ],
                "others": [{"language": "py", "files": 26}],
                "changes": {"comparable": true, "added": 1, "gone": 2, "changed": 1}
            })
        );
        assert!(parse_overview(Some(&Value::Null)).is_none());
        assert!(parse_overview(Some(&json!([]))).is_none());
        assert!(parse_overview(Some(&json!({"coverage": {}}))).is_none());
        let odd = json!({
            "counts": {"findings": -4, "error": "9", "warning": 1.5},
            "coverage": {"language": 7, "files": "all", "otherLanguages": "none"},
            "investigation": {"leads": [null, {"message": ""}, {"message": "x".repeat(5000), "severity": "fatal", "where": 3}, {"message": "m0"}, {"message": "m1"}, {"message": "m2"}, {"message": "m3"}, {"message": "m4"}, {"message": "m5"}]}
        });
        let odd = parse_overview(Some(&odd)).unwrap();
        assert_eq!(odd["language"], Value::Null);
        assert_eq!(odd["files"], 0);
        assert_eq!(odd["findings"], 0);
        assert_eq!(odd["errors"], 0);
        assert_eq!(odd["warnings"], 0);
        assert_eq!(odd["others"], json!([]));
        assert_eq!(odd["changes"], Value::Null);
        assert_eq!(odd["leads"].as_array().unwrap().len(), 5);
        assert_eq!(odd["leads"][0]["code"], "finding");
        assert_eq!(odd["leads"][0]["severity"], "info");
        assert_eq!(odd["leads"][0]["where"], Value::Null);
        assert_eq!(odd["leads"][0]["message"].as_str().unwrap().len(), 600);
    }

    #[test]
    fn settings_and_ignored_globs_match_bun() {
        assert_eq!(
            parse_diagnosis_settings(Some(
                &json!({"language": "py", "exclude": ["lib/**", " vendor/{a,b}/** ", "lib/**"]})
            )),
            json!({"language": "py", "exclude": ["lib/**", "vendor/{a,b}/**"]})
        );
        assert_eq!(
            parse_diagnosis_settings(Some(
                &json!({"language": "cobol", "exclude": ["", 3, "a\nb", "open/{brace/**", "x".repeat(300), "ok/**"], "duplicates": {"enabled": true, "executable": "/tmp/evil"}})
            )),
            json!({"language": null, "exclude": ["ok/**"]})
        );
        let many = (0..150).map(|i| format!("d{i:03}/**")).collect::<Vec<_>>();
        assert_eq!(
            parse_diagnosis_settings(Some(&json!({"exclude": many})))
                .get("exclude")
                .and_then(Value::as_array)
                .unwrap()
                .len(),
            100
        );
        let paths = [
            ".worktrees/",
            "dist/",
            "dist/web/",
            ".archify/",
            ".archify/.gitignore",
            ".DS_Store",
            "docs/.DS_Store",
            "",
        ]
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
        assert_eq!(
            ignored_globs(&paths),
            [
                ".archify/**",
                ".worktrees/**",
                "dist/**",
                ".DS_Store",
                "docs/.DS_Store"
            ]
        );
        let paths = [
            "out {old}/",
            "a*b.ts",
            "what?.js",
            "x,y/",
            "../up/",
            "/abs/",
            "a/../b.ts",
        ]
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
        assert_eq!(
            ignored_globs(&paths),
            ["out \\{old\\}/**", "x\\,y/**", "a\\*b.ts", "what\\?.js"]
        );
        let mut many = (0..400).map(|i| format!("f{i:03}.log")).collect::<Vec<_>>();
        many.push("build/".into());
        assert_eq!(ignored_globs(&many).len(), 300);
        assert_eq!(ignored_globs(&many)[0], "build/**");
    }

    #[test]
    fn config_args_and_receipts_match_bun() {
        let defaults = json!({"schema_version": 1, "include": ["**/*.ts"], "exclude": ["**/node_modules/**", "**/dist/**"], "typescript": {"sdk": "bundled"}});
        let ignored = vec![".worktrees/**".into(), "**/dist/**".into()];
        assert_eq!(
            diagnosis_config(Some(&defaults), &ignored, &json!({"exclude": ["lib/**"]})),
            json!({"exclude": ["**/node_modules/**", "**/dist/**", ".worktrees/**", "lib/**"]})
        );
        assert_eq!(
            diagnosis_config(None, &[], &json!({"exclude": []})),
            json!({"exclude": []})
        );
        let args = diagnosis_args(
            "/app/lib/archify/skills/archify/bin/archify.mjs",
            "/home/eric/dev/shop",
            "/home/eric/dev/shop/.archify/diagnosis",
            "/home/eric/dev/shop/.archify/diagnosis/canopy-config.json",
            None,
        );
        assert_eq!(
            args,
            [
                "/app/lib/archify/skills/archify/bin/archify.mjs",
                "code-analysis",
                "prepare",
                "/home/eric/dev/shop",
                "--out",
                "/home/eric/dev/shop/.archify/diagnosis",
                "--locale",
                "en",
                "--config",
                "/home/eric/dev/shop/.archify/diagnosis/canopy-config.json"
            ]
        );
        assert_eq!(
            diagnosis_args("cli", "root", "out", "config", Some("rust"))
                .into_iter()
                .rev()
                .take(2)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>(),
            ["--language", "rust"]
        );
        assert!(
            parse_receipt(
                r#"{"schemaVersion":1,"status":"ok","command":"prepare"}
"#,
                0
            )
            .is_ok()
        );
        assert_eq!(
            parse_receipt(r#"{"status":"ok"}"#, 2).unwrap_err(),
            "the analysis failed (exit 2)"
        );
        assert_eq!(
            parse_receipt(r#"{"status":"error","diagnostics":[{"code":"extract/adapter-undetected","message":"No language adapter matched the analyzed directory."}]}"#, 2).unwrap_err(),
            "No language adapter matched the analyzed directory."
        );
        assert_eq!(
            parse_receipt(r#"noise
{"status":"error","diagnostics":[{"code":"extract/adapter-ambiguous","message":"More than one language adapter matches (py: 1 file, ts: 1 file); choose one explicitly."}]}"#, 2).unwrap_err(),
            "More than one language adapter matches (py: 1 file, ts: 1 file); choose one explicitly. Pick the language to read and analyze again."
        );
        assert_eq!(
            parse_receipt("", 143).unwrap_err(),
            "the analysis failed (exit 143)"
        );
    }

    #[test]
    fn the_path_is_the_archify_folder_and_the_diagnosis_folder() {
        assert_eq!(
            DIAGNOSIS_PATH,
            format!("{ARCHIFY_FOLDER}/{DIAGNOSIS_FOLDER}")
        );
    }

    #[test]
    fn a_line_says_what_was_found_in_what_and_when() {
        let ago = |_: f64| "3h ago".to_string();
        let report = |facts: Value| json!({"report": {"builtAt": 1, "bytes": 9, "facts": facts}, "running": null});
        assert_eq!(
            diagnosis_line(&json!({"report": null, "running": null}), ago),
            "no diagnosis yet"
        );
        assert_eq!(
            diagnosis_line(&json!({"report": null, "running": 5}), ago),
            "analyzing the code…"
        );
        assert_eq!(
            diagnosis_line(&report(facts()), ago),
            "270 findings (2 errors) in 263 files of JS/TS, analyzed 3h ago"
        );
        assert_eq!(
            diagnosis_line(
                &report(with(
                    facts(),
                    json!({"findings": 1, "errors": 0, "files": 1204, "language": null})
                )),
                ago
            ),
            "1 finding in 1,204 files, analyzed 3h ago"
        );
        assert_eq!(
            diagnosis_line(
                &report(with(facts(), json!({"findings": 0, "errors": 0}))),
                ago
            ),
            "nothing found in 263 files of JS/TS, analyzed 3h ago"
        );
        assert_eq!(
            diagnosis_line(&report(Value::Null), ago),
            "analyzed 3h ago; its summary cannot be read"
        );
    }

    #[test]
    fn the_head_says_analyzing_errors_findings_or_clean() {
        let report = |facts: Value| json!({"report": {"builtAt": 1, "bytes": 9, "facts": facts}, "running": null});
        assert_eq!(diagnosis_head(None), "");
        assert_eq!(
            diagnosis_head(Some(&json!({"report": null, "running": null}))),
            ""
        );
        assert_eq!(
            diagnosis_head(Some(&json!({"report": report(facts()), "running": 5}))),
            "analyzing"
        );
        assert_eq!(diagnosis_head(Some(&report(facts()))), "2 errors");
        assert_eq!(
            diagnosis_head(Some(&report(with(facts(), json!({"errors": 0}),)))),
            "270 findings"
        );
        assert_eq!(
            diagnosis_head(Some(&report(with(
                facts(),
                json!({"errors": 0, "findings": 0}),
            )))),
            "clean"
        );
    }

    #[test]
    fn changes_languages_left_out_and_language_names() {
        assert_eq!(changes_line(None), None);
        assert_eq!(changes_line(Some(&Value::Null)), None);
        assert_eq!(
            changes_line(Some(
                &json!({"comparable": true, "added": 1, "gone": 2, "changed": 1})
            ))
            .as_deref(),
            Some("since the analysis before: 1 new, 2 no longer detected, 1 with changed code")
        );
        assert_eq!(
            changes_line(Some(
                &json!({"comparable": true, "added": 0, "gone": 0, "changed": 0})
            ))
            .as_deref(),
            Some("no change since the analysis before")
        );
        assert!(
            changes_line(Some(
                &json!({"comparable": false, "added": 4, "gone": 0, "changed": 0})
            ))
            .unwrap()
            .contains("not comparable")
        );
        assert_eq!(others_line(&[]), None);
        assert_eq!(
            others_line(&[
                json!({"language": "py", "files": 26}),
                json!({"language": "rust", "files": 1})
            ])
            .as_deref(),
            Some("not read in this run: 26 files of Python, 1 file of Rust")
        );
        assert_eq!(language_word(Some(&json!("cpp"))), "C++");
        assert_eq!(language_word(Some(&json!("zig"))), "zig");
        assert!(is_diagnosis_pick("auto"));
        assert!(is_diagnosis_pick("ts"));
        assert!(!is_diagnosis_pick("js"));
    }

    #[test]
    fn an_older_backends_404_says_what_it_means_and_any_other_failure_stays() {
        assert!(diagnosis_failure("not found").contains("from before the Architecture Diagnosis"));
        assert_eq!(
            diagnosis_failure("an analysis is going on this checkout already"),
            "an analysis is going on this checkout already"
        );
    }

    #[test]
    fn counts_read_as_en_us_writes_them() {
        assert_eq!(locale_number(0.0), "0");
        assert_eq!(locale_number(-0.0), "-0");
        assert_eq!(locale_number(999.0), "999");
        assert_eq!(locale_number(1204.0), "1,204");
        assert_eq!(locale_number(-1234.0), "-1,234");
        assert_eq!(locale_number(1_234_567.891), "1,234,567.891");
        assert_eq!(locale_number(0.0005), "0.001");
        assert_eq!(locale_number(1.0005), "1.001");
        assert_eq!(locale_number(0.9996), "1");
        assert_eq!(locale_number(999.9999), "1,000");
        assert_eq!(locale_number(2.5e21), "2,500,000,000,000,000,000,000");
        assert_eq!(locale_number(f64::NAN), "NaN");
        assert_eq!(locale_number(f64::INFINITY), "∞");
    }
}
