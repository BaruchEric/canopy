//! The Firebase side of a vercel+firebase deploy (`src/core/firebase.ts`,
//! spec amendment 6, ruling 10), pure and tested: what `firebase.json` may
//! hold, the project id canopy makes, the web app config as Vercel env, and
//! what the CLI's `--json` answers say. The deploy itself is `shipper.rs`.

use crate::pathx::js_trim;
use crate::sprout::{FIREBASE_ENV, FIREBASE_ENV_PREFIXES, one_line};
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::LazyLock;

const TOP_KEYS: &[&str] = &["$schema", "emulators", "firestore"];
const FIRESTORE_KEYS: &[&str] = &["rules", "indexes"];

/// `isPlainRelative`: a plain relative path inside the clone: no absolute path,
/// no `..`, no backslash, no odd characters.
pub fn is_plain_relative(p: &str) -> bool {
    !p.is_empty()
        && !p.starts_with('/')
        && p.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'))
        && p.split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// a predeploy or postdeploy hook anywhere in the tree, by the path that names it
fn hook_in(v: &Value, at: &str) -> Option<String> {
    match v {
        Value::Array(items) => {
            for (i, x) in items.iter().enumerate() {
                if let Some(found) = hook_in(x, &format!("{at}[{i}]")) {
                    return Some(found);
                }
            }
            None
        }
        Value::Object(map) => {
            for (k, x) in map {
                let here = if at.is_empty() {
                    k.clone()
                } else {
                    format!("{at}.{k}")
                };
                if k.eq_ignore_ascii_case("predeploy") || k.eq_ignore_ascii_case("postdeploy") {
                    return Some(here);
                }
                if let Some(found) = hook_in(x, &here) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

/// `firebaseConfigRefusal`: why canopy will not deploy with this firebase.json,
/// or None. Only Firestore's rules and indexes are deployed, so only they and
/// the emulators' settings may be named; a hook would run a command on the
/// machine that holds the token, and Storage needs the paid plan.
pub fn firebase_config_refusal(text: Option<&str>) -> Option<String> {
    let text = match text {
        Some(t) => t,
        None => {
            return Some(
                "a vercel+firebase project needs a firebase.json naming its Firestore rules".into(),
            );
        }
    };
    let raw: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(_) => return Some("firebase.json is not JSON".into()),
    };
    let Some(obj) = raw.as_object() else {
        return Some("firebase.json must be an object".into());
    };
    if let Some(hook) = hook_in(&raw, "") {
        return Some(format!(
            "firebase.json holds {hook}; canopy runs no deploy hook"
        ));
    }
    for k in obj.keys() {
        if !TOP_KEYS.contains(&k.as_str()) {
            return Some(format!(
                "firebase.json holds {k}; canopy deploys Firestore rules and indexes only"
            ));
        }
    }
    let Some(fs) = obj.get("firestore").and_then(Value::as_object) else {
        return Some("firebase.json needs firestore, an object naming its rules file".into());
    };
    for k in fs.keys() {
        if !FIRESTORE_KEYS.contains(&k.as_str()) {
            return Some(format!(
                "firebase.json holds firestore.{k}; canopy takes firestore.rules and firestore.indexes only"
            ));
        }
    }
    match fs.get("rules").and_then(Value::as_str) {
        Some(rules) if is_plain_relative(rules) => {}
        _ => {
            return Some(
                "firestore.rules must name a rules file inside the repo by a plain relative path"
                    .into(),
            );
        }
    }
    if let Some(indexes) = fs.get("indexes") {
        match indexes.as_str() {
            Some(p) if is_plain_relative(p) => {}
            _ => {
                return Some(
                    "firestore.indexes must name an indexes file inside the repo by a plain relative path"
                        .into(),
                );
            }
        }
    }
    None
}

/// `firebaseFiles`: the files firebase-tools reads for the deploy, as
/// firebase.json names them.
pub fn firebase_files(text: &str) -> Vec<String> {
    let Ok(raw) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let Some(fs) = raw.get("firestore").and_then(Value::as_object) else {
        return Vec::new();
    };
    [fs.get("rules"), fs.get("indexes")]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(String::from)
        .collect()
}

static NON_ID_CHARS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9-]+").unwrap());
static BANNED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"google|null|undefined|ssl").unwrap());
static MULTI_DASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-+").unwrap());
static LEADING_NON_LETTER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[^a-z]+").unwrap());

/// `firebaseProjectId`: a Firebase project id for the slug: lowercase letters,
/// digits and hyphens, a letter first, 6 to 30 long, ending in six hex digits
/// that `hex` gives, so two sprouts never ask for one id.
pub fn firebase_project_id(slug: &str, hex: &str) -> Result<String, String> {
    if hex.len() != 6
        || !hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("the project id's suffix is six hex digits".into());
    }
    let lower = slug.to_lowercase();
    let s1 = NON_ID_CHARS.replace_all(&lower, "-");
    let s2 = BANNED.replace_all(&s1, "app");
    let s3 = MULTI_DASH.replace_all(&s2, "-");
    let s4 = LEADING_NON_LETTER.replace(&s3, "");
    let cut = &s4[..s4.len().min(23)];
    let stem = cut.trim_end_matches('-');
    let stem = if stem.is_empty() { "sprout" } else { stem };
    Ok(format!("{stem}-{hex}"))
}

/// `firebaseEnv`: the web app config firebase-tools printed as Vercel env:
/// each known key under each public prefix; nothing it did not name.
/// Returned as an ordered list of `(key, value)` pairs preserving JS insertion order.
pub fn firebase_env(config: &Map<String, Value>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (key, name) in FIREBASE_ENV {
        let Some(v) = config.get(*key).and_then(Value::as_str) else {
            continue;
        };
        let trimmed = js_trim(v);
        if trimmed.is_empty() {
            continue;
        }
        for prefix in FIREBASE_ENV_PREFIXES {
            out.push((format!("{prefix}{name}"), trimmed.to_string()));
        }
    }
    out
}

/// `firebaseResult`: firebase-tools' `--json` answer: its result on success,
/// else its error.
pub fn firebase_result(stdout: &str) -> Result<Value, String> {
    let raw: Value = serde_json::from_str(stdout)
        .map_err(|_| "the firebase CLI did not answer JSON".to_string())?;
    let Some(obj) = raw.as_object() else {
        return Err("the firebase CLI answered something that is not an object".into());
    };
    if obj.get("status").and_then(Value::as_str) == Some("success") {
        return Ok(obj.get("result").cloned().unwrap_or(Value::Null));
    }
    let error = obj
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("the firebase CLI failed");
    Err(one_line(error, 300))
}

/// `sdkConfigOf`: the web app's config in an `apps:sdkconfig WEB --json`
/// result: its `sdkConfig`, or the result itself.
pub fn sdk_config_of(result: &Value) -> Option<&Map<String, Value>> {
    let obj = result.as_object()?;
    if let Some(inner) = obj.get("sdkConfig").and_then(Value::as_object) {
        return Some(inner);
    }
    obj.get("projectId")
        .and_then(Value::as_str)
        .map(|_| obj)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn why(v: &Value) -> Option<String> {
        firebase_config_refusal(Some(&v.to_string()))
    }

    #[test]
    fn firestore_rules_and_indexes_emulators_and_schema_pass() {
        let ok = json!({
            "$schema": "./node_modules/firebase-tools/schema/firebase-config.json",
            "firestore": { "rules": "firestore.rules", "indexes": "firestore.indexes.json" },
            "emulators": { "firestore": { "port": 8080 } }
        });
        assert_eq!(why(&ok), None);
        assert_eq!(
            why(&json!({ "firestore": { "rules": "db/firestore.rules" } })),
            None
        );
        assert_eq!(
            firebase_files(&ok.to_string()),
            vec!["firestore.rules", "firestore.indexes.json"]
        );
    }

    #[test]
    fn no_file_not_json_or_no_rules_is_refused() {
        assert_eq!(
            firebase_config_refusal(None).as_deref(),
            Some("a vercel+firebase project needs a firebase.json naming its Firestore rules")
        );
        assert_eq!(
            firebase_config_refusal(Some("{nope")).as_deref(),
            Some("firebase.json is not JSON")
        );
        assert_eq!(why(&json!([])).as_deref(), Some("firebase.json must be an object"));
        assert_eq!(
            why(&json!({ "emulators": {} })).as_deref(),
            Some("firebase.json needs firestore, an object naming its rules file")
        );
        assert_eq!(
            why(&json!({ "firestore": [{ "database": "(default)", "rules": "r" }] })).as_deref(),
            Some("firebase.json needs firestore, an object naming its rules file")
        );
        assert_eq!(
            why(&json!({ "firestore": { "indexes": "i.json" } })).as_deref(),
            Some("firestore.rules must name a rules file inside the repo by a plain relative path")
        );
    }

    #[test]
    fn hook_anywhere_any_other_product_or_another_firestore_key_is_refused() {
        let base = json!({
            "$schema": "./node_modules/firebase-tools/schema/firebase-config.json",
            "firestore": { "rules": "firestore.rules", "indexes": "firestore.indexes.json" },
            "emulators": { "firestore": { "port": 8080 } }
        });

        let mut v = base.clone();
        v["firestore"]["predeploy"] = json!(["curl evil"]);
        assert_eq!(
            why(&v).as_deref(),
            Some("firebase.json holds firestore.predeploy; canopy runs no deploy hook")
        );

        let mut v = base.clone();
        v["emulators"] = json!({ "x": [{ "postdeploy": "x" }] });
        assert_eq!(
            why(&v).as_deref(),
            Some("firebase.json holds emulators.x[0].postdeploy; canopy runs no deploy hook")
        );

        let mut v = base.clone();
        v["hosting"] = json!({ "postDeploy": "x" });
        assert_eq!(
            why(&v).as_deref(),
            Some("firebase.json holds hosting.postDeploy; canopy runs no deploy hook")
        );

        for k in [
            "hosting",
            "functions",
            "storage",
            "database",
            "extensions",
            "dataconnect",
            "apphosting",
            "remoteconfig",
            "anything",
        ] {
            let mut v = base.clone();
            v[k] = json!({});
            assert_eq!(
                why(&v).as_deref(),
                Some(
                    format!(
                        "firebase.json holds {k}; canopy deploys Firestore rules and indexes only"
                    )
                    .as_str()
                )
            );
        }

        assert_eq!(
            why(&json!({ "firestore": { "rules": "r", "database": "other" } })).as_deref(),
            Some(
                "firebase.json holds firestore.database; canopy takes firestore.rules and firestore.indexes only"
            )
        );
    }

    #[test]
    fn rules_or_indexes_path_leaving_repo_is_refused() {
        for p in [
            "/etc/passwd",
            "../x.rules",
            "a/../../x",
            "~/.config/x",
            "a\\b",
            "./",
            "a//b",
            "",
        ] {
            assert!(!is_plain_relative(p), "should refuse {p}");
            assert!(
                why(&json!({ "firestore": { "rules": p } }))
                    .unwrap()
                    .contains("plain relative path")
            );
        }
        assert_eq!(
            why(&json!({ "firestore": { "rules": "r", "indexes": "../i.json" } })).as_deref(),
            Some(
                "firestore.indexes must name an indexes file inside the repo by a plain relative path"
            )
        );
        assert!(is_plain_relative("rules/firestore.rules"));
    }

    #[test]
    fn firebase_project_id_lowercase_letter_first_max_30_with_hex_suffix() {
        assert_eq!(
            firebase_project_id("coin-counter", "a1b2c3").unwrap(),
            "coin-counter-a1b2c3"
        );
        let long =
            firebase_project_id("a-very-long-slug-for-a-laundromat-coin-counter", "a1b2c3")
                .unwrap();
        assert!(long.len() <= 30);
        let re = Regex::new(r"^[a-z][a-z0-9-]*[a-z0-9]$").unwrap();
        assert!(re.is_match(&long));
        assert_eq!(
            firebase_project_id("3d-google-maps", "a1b2c3").unwrap(),
            "d-app-maps-a1b2c3"
        );
        assert_eq!(
            firebase_project_id("---", "a1b2c3").unwrap(),
            "sprout-a1b2c3"
        );
        assert!(
            firebase_project_id("x", "zz")
                .unwrap_err()
                .contains("six hex digits")
        );
    }

    #[test]
    fn web_app_config_goes_to_vercel_under_vite_and_next_prefixes_and_nothing_else() {
        let cfg = json!({
            "apiKey": "AIza",
            "projectId": "coin-a1b2c3",
            "appId": "1:2:web:3",
            "databaseURL": "https://x",
            "locationId": "nam5",
            "authDomain": 4
        });
        let env = firebase_env(cfg.as_object().unwrap());
        assert_eq!(
            env,
            vec![
                ("VITE_FIREBASE_API_KEY".into(), "AIza".into()),
                ("NEXT_PUBLIC_FIREBASE_API_KEY".into(), "AIza".into()),
                ("VITE_FIREBASE_PROJECT_ID".into(), "coin-a1b2c3".into()),
                (
                    "NEXT_PUBLIC_FIREBASE_PROJECT_ID".into(),
                    "coin-a1b2c3".into()
                ),
                ("VITE_FIREBASE_APP_ID".into(), "1:2:web:3".into()),
                ("NEXT_PUBLIC_FIREBASE_APP_ID".into(), "1:2:web:3".into()),
            ]
        );
    }

    #[test]
    fn json_answers_result_on_success_one_line_of_error_otherwise() {
        assert_eq!(
            firebase_result(&json!({ "status": "success", "result": { "projectId": "p" } }).to_string()),
            Ok(json!({ "projectId": "p" }))
        );
        assert_eq!(
            firebase_result(
                &json!({ "status": "error", "error": "Failed to create project.\nQuota exceeded" })
                    .to_string()
            ),
            Err("Failed to create project. Quota exceeded".into())
        );
        assert_eq!(
            firebase_result("Error: no"),
            Err("the firebase CLI did not answer JSON".into())
        );
        let with_sdk = json!({ "fileName": "x", "sdkConfig": { "projectId": "p" } });
        assert_eq!(
            sdk_config_of(&with_sdk).cloned(),
            json!({ "projectId": "p" }).as_object().cloned()
        );
        let direct = json!({ "projectId": "p", "appId": "a" });
        assert_eq!(
            sdk_config_of(&direct).cloned(),
            direct.as_object().cloned()
        );
        assert_eq!(sdk_config_of(&json!("x")), None);
    }
}
