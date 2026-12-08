//! What the incubator's deploy needs and what it answers (`src/core/deploy.ts`,
//! spec 2026-10-01-incubator-design.md, amendment 2), pure and tested. The
//! deploy itself is `shipper.rs`: canopy's own code, never an agent's step.

use crate::clips::js_slice;
use crate::pathx::{JS_S, js_trim, locale_cmp};
use crate::sprout::{CONVEX_PARKED, MINI_PARKED};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/// What this backend has available to deploy a sprout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeployEnv {
    pub vercel_token: bool,
    pub vercel_cli: bool,
    /// whether FIREBASE_TOKEN is set, and the firebase CLI found; only vercel+firebase asks
    pub firebase_token: bool,
    pub firebase_cli: bool,
    /// the backend's name, for the reason a park gives
    pub backend: String,
}

/// `deployReady`: None when `host` can be deployed to from here, else the
/// one-line park reason.
pub fn deploy_ready(host: &str, env: &DeployEnv) -> Option<String> {
    if host == "vercel+convex" {
        return Some(CONVEX_PARKED.into());
    }
    if host == "mini" {
        return Some(MINI_PARKED.into());
    }
    if !env.vercel_token {
        return Some(format!("add VERCEL_TOKEN to {}'s .env", env.backend));
    }
    if !env.vercel_cli {
        return Some(format!(
            "the vercel CLI is not installed on {}",
            env.backend
        ));
    }
    if host == "vercel+firebase" {
        if !env.firebase_token {
            return Some(format!("add FIREBASE_TOKEN to {}'s .env", env.backend));
        }
        if !env.firebase_cli {
            return Some(format!(
                "the firebase CLI is not installed on {}",
                env.backend
            ));
        }
    }
    None
}

static COMBINING_MARKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{M}+").unwrap());
static SAFE_NON_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9._-]+").unwrap());
static TRIPLE_DASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-{3,}").unwrap());
static VERCEL_APP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^https://[a-z0-9-]+(?:\.[a-z0-9-]+)*\.vercel\.app/?$").unwrap());
static JS_LEADING_WS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^[{JS_S}]+")).unwrap());

/// Zero-dependency NFKD compatibility folding for accented Latin letters,
/// ligatures, superscript fractions, and fullwidth ASCII, matching
/// `c.normalize("NFKD").replace(/\p{M}/gu, "").toLowerCase()`.
fn nfkd_latin_fold(c: char) -> Option<&'static str> {
    match c as u32 {
        0x149 => Some("-n"),
        0xB9 => Some("1"),
        0xBD => Some("1-2"),
        0xBC => Some("1-4"),
        0xB2 => Some("2"),
        0xB3 => Some("3"),
        0xBE => Some("3-4"),
        0xAA
        | 0xC0..=0xC5
        | 0xE0..=0xE5
        | 0x100..=0x105
        | 0x1CD..=0x1CE
        | 0x1DE..=0x1E1
        | 0x1FA..=0x1FB
        | 0x200..=0x203
        | 0x226..=0x227
        | 0x1E00..=0x1E01
        | 0x1EA0..=0x1EB7 => Some("a"),
        0x1E9A => Some("a-"),
        0x1E02..=0x1E07 => Some("b"),
        0xC7 | 0xE7 | 0x106..=0x10D | 0x1E08..=0x1E09 => Some("c"),
        0x10E..=0x10F | 0x1E0A..=0x1E13 => Some("d"),
        0x1C4..=0x1C6 | 0x1F1..=0x1F3 => Some("dz"),
        0xC8..=0xCB
        | 0xE8..=0xEB
        | 0x112..=0x11B
        | 0x204..=0x207
        | 0x228..=0x229
        | 0x1E14..=0x1E1D
        | 0x1EB8..=0x1EC7 => Some("e"),
        0x1E1E..=0x1E1F => Some("f"),
        0xFB00 => Some("ff"),
        0xFB03 => Some("ffi"),
        0xFB04 => Some("ffl"),
        0xFB01 => Some("fi"),
        0xFB02 => Some("fl"),
        0x11C..=0x123 | 0x1E6..=0x1E7 | 0x1F4..=0x1F5 | 0x1E20..=0x1E21 => Some("g"),
        0x124..=0x125 | 0x21E..=0x21F | 0x1E22..=0x1E2B | 0x1E96 => Some("h"),
        0xCC..=0xCF
        | 0xEC..=0xEF
        | 0x128..=0x130
        | 0x1CF..=0x1D0
        | 0x208..=0x20B
        | 0x1E2C..=0x1E2F
        | 0x1EC8..=0x1ECB => Some("i"),
        0x132..=0x133 => Some("ij"),
        0x134..=0x135 | 0x1F0 => Some("j"),
        0x136..=0x137 | 0x1E8..=0x1E9 | 0x1E30..=0x1E35 => Some("k"),
        0x139..=0x13E | 0x1E36..=0x1E3D => Some("l"),
        0x13F..=0x140 => Some("l-"),
        0x1C7..=0x1C9 => Some("lj"),
        0x1E3E..=0x1E43 => Some("m"),
        0xD1 | 0xF1 | 0x143..=0x148 | 0x1F8..=0x1F9 | 0x1E44..=0x1E4B => Some("n"),
        0x1CA..=0x1CC => Some("nj"),
        0xBA
        | 0xD2..=0xD6
        | 0xF2..=0xF6
        | 0x14C..=0x151
        | 0x1A0..=0x1A1
        | 0x1D1..=0x1D2
        | 0x1EA..=0x1ED
        | 0x20C..=0x20F
        | 0x22A..=0x231
        | 0x1E4C..=0x1E53
        | 0x1ECC..=0x1EE3 => Some("o"),
        0x1E54..=0x1E57 => Some("p"),
        0x154..=0x159 | 0x210..=0x213 | 0x1E58..=0x1E5F => Some("r"),
        0x15A..=0x161 | 0x17F | 0x218..=0x219 | 0x1E60..=0x1E69 | 0x1E9B => Some("s"),
        0xFB05..=0xFB06 => Some("st"),
        0x162..=0x165 | 0x21A..=0x21B | 0x1E6A..=0x1E71 | 0x1E97 => Some("t"),
        0xD9..=0xDC
        | 0xF9..=0xFC
        | 0x168..=0x173
        | 0x1AF..=0x1B0
        | 0x1D3..=0x1DC
        | 0x214..=0x217
        | 0x1E72..=0x1E7B
        | 0x1EE4..=0x1EF1 => Some("u"),
        0x1E7C..=0x1E7F => Some("v"),
        0x174..=0x175 | 0x1E80..=0x1E89 | 0x1E98 => Some("w"),
        0x1E8A..=0x1E8D => Some("x"),
        0xDD
        | 0xFD
        | 0xFF
        | 0x176..=0x178
        | 0x232..=0x233
        | 0x1E8E..=0x1E8F
        | 0x1E99
        | 0x1EF2..=0x1EF9 => Some("y"),
        0x179..=0x17E | 0x1E90..=0x1E95 => Some("z"),
        _ => None,
    }
}

fn safe_name(s: &str) -> String {
    let stripped = COMBINING_MARKS.replace_all(s, "");
    let mut folded = String::with_capacity(stripped.len());
    for c in stripped.chars() {
        if c.is_ascii() {
            folded.push(c.to_ascii_lowercase());
        } else if (0xFF01..=0xFF5E).contains(&(c as u32)) {
            let ascii = (c as u32 - 0xFEE0) as u8 as char;
            folded.push(ascii.to_ascii_lowercase());
        } else if let Some(rep) = nfkd_latin_fold(c) {
            folded.push_str(rep);
        } else {
            folded.push('-');
        }
    }
    let dashed = SAFE_NON_WORD.replace_all(&folded, "-");
    dashed
        .trim_matches(|c| matches!(c, '-' | '.' | '_'))
        .to_string()
}

/// `repoCandidates`: GitHub repo names to try for a seed: its slug, then -2 to -9.
pub fn repo_candidates(slug: &str) -> Vec<String> {
    let safe = safe_name(slug);
    let base = if safe.is_empty() {
        "sprout"
    } else {
        &safe[..safe.len().min(90)]
    };
    let mut out = Vec::with_capacity(9);
    out.push(base.to_string());
    for i in 2..=9 {
        out.push(format!("{base}-{i}"));
    }
    out
}

/// `vercelProject`: a Vercel project name: lowercase letters, digits, `.`, `_`
/// and `-`, at most 100, never `---`.
pub fn vercel_project(name: &str) -> String {
    let safe = safe_name(name);
    let collapsed = TRIPLE_DASH.replace_all(&safe, "--");
    let cut = &collapsed[..collapsed.len().min(100)];
    if cut.is_empty() {
        "sprout".into()
    } else {
        cut.to_string()
    }
}

/// `isVercelAppUrl`: the only addresses a sprout goes live at: no custom domain
/// is ever involved.
pub fn is_vercel_app_url(u: &str) -> bool {
    VERCEL_APP.is_match(u)
}

/// `deployment.url` from vercel's json output: `None` when the output is not
/// json, `Some(None)` when it is json but names no vercel.app url.
fn deployment_json_url(stdout: &str) -> Option<Option<String>> {
    let parsed: Value = serde_json::from_str(stdout).ok()?;
    let url = parsed
        .as_object()
        .and_then(|o| o.get("deployment"))
        .and_then(Value::as_object)
        .and_then(|d| d.get("url"))
        .and_then(Value::as_str);
    Some(
        url.and_then(|u| {
            is_vercel_app_url(u).then(|| u.strip_suffix('/').unwrap_or(u).to_string())
        }),
    )
}

/// `deploymentUrl`: the deployment url `vercel deploy` printed: off a terminal,
/// vercel 61 prints json and the url is its `deployment.url`; older ones print
/// the url as their last vercel.app line.
pub fn deployment_url(stdout: &str) -> Option<String> {
    if let Some(json) = deployment_json_url(stdout) {
        return json;
    }
    let last = stdout
        .split('\n')
        .map(js_trim)
        .rfind(|l| is_vercel_app_url(l))?;
    Some(last.strip_suffix('/').unwrap_or(last).to_string())
}

/// `productionUrl`: the production url among a deployment's aliases: the
/// shortest vercel.app one, else the deployment's own.
pub fn production_url(aliases: &[String], fallback: &str) -> String {
    let mut own: Vec<String> = aliases
        .iter()
        .map(|a| {
            if a.starts_with("https://") {
                a.clone()
            } else {
                format!("https://{a}")
            }
        })
        .filter(|u| is_vercel_app_url(u))
        .collect();
    own.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| locale_cmp(a, b)));
    own.first()
        .map(|u| u.strip_suffix('/').unwrap_or(u).to_string())
        .unwrap_or_else(|| fallback.to_string())
}

/// `smokeRefusal`: what a smoke GET's status says about going live; None is live.
pub fn smoke_refusal(status: u16, url: &str) -> Option<String> {
    if (200..400).contains(&status) {
        return None;
    }
    if status == 401 || status == 403 {
        return Some(format!(
            "{url} answers {status}: Vercel's deployment protection may cover it; turn it off for production in the project's settings, then resume"
        ));
    }
    Some(format!("{url} answers {status}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VercelCmd {
    Link,
    Deploy,
}

/// `vercelArgs`: the vercel argv; the token rides in the child's env, never
/// here, where `ps` would show it.
pub fn vercel_args(cmd: VercelCmd, project: &str, scope: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = match cmd {
        VercelCmd::Link => vec![
            "vercel".into(),
            "link".into(),
            "--yes".into(),
            "--project".into(),
            project.into(),
        ],
        VercelCmd::Deploy => vec![
            "vercel".into(),
            "deploy".into(),
            "--prod".into(),
            "--yes".into(),
        ],
    };
    if let Some(s) = scope.filter(|s| !s.is_empty()) {
        args.push("--scope".into());
        args.push(s.into());
    }
    args
}

/// `VERCEL_JSON_KEYS`: the vercel.json keys a sprout's deploy may carry: how to
/// build and serve it, nothing that names a domain, an alias, a team or a git link.
pub const VERCEL_JSON_KEYS: &[&str] = &[
    "$schema",
    "buildCommand",
    "outputDirectory",
    "installCommand",
    "framework",
    "cleanUrls",
    "trailingSlash",
    "rewrites",
    "redirects",
    "headers",
];

/// `VERCEL_OTHER_CONFIGS`: the other config files the vercel CLI reads: the
/// script forms run code in a process that holds the token, and none of them
/// is checked here.
pub const VERCEL_OTHER_CONFIGS: &[&str] = &[
    "now.json",
    "vercel.toml",
    "vercel.ts",
    "vercel.mts",
    "vercel.js",
    "vercel.mjs",
    "vercel.cjs",
];

/// `vercelConfigRefusal`: None when the deploy's own config may go to the CLI,
/// else why not. `names` are the files at the deploy's root, `vercel_json` its
/// vercel.json. Names compare lowercased so a Mac's case-insensitive filesystem
/// cannot slip a config past by casing.
pub fn vercel_config_refusal(names: &[String], vercel_json: Option<&str>) -> Option<String> {
    if let Some(other) = names
        .iter()
        .find(|n| VERCEL_OTHER_CONFIGS.contains(&n.to_lowercase().as_str()))
    {
        return Some(format!(
            "{other} is a Vercel config canopy does not read; use vercel.json"
        ));
    }
    if let Some(odd) = names
        .iter()
        .find(|n| n.to_lowercase() == "vercel.json" && n.as_str() != "vercel.json")
    {
        return Some(format!(
            "{odd} differs from vercel.json only by case; name it vercel.json"
        ));
    }
    let vercel_json = vercel_json?;
    let parsed: Value = match serde_json::from_str(vercel_json) {
        Ok(v) => v,
        Err(_) => return Some("vercel.json is not JSON".into()),
    };
    let Some(obj) = parsed.as_object() else {
        return Some("vercel.json is not a JSON object".into());
    };
    if obj.contains_key("alias") {
        return Some(
            "vercel.json sets alias, and a sprout never goes live on a domain of its own".into(),
        );
    }
    let off: Vec<&str> = obj
        .keys()
        .map(String::as_str)
        .filter(|k| !VERCEL_JSON_KEYS.contains(k))
        .collect();
    if !off.is_empty() {
        return Some(format!(
            "vercel.json sets {}, which canopy does not deploy with; it takes {}",
            off.join(", "),
            VERCEL_JSON_KEYS.join(", ")
        ));
    }
    None
}

/// `frameworkOf`: the Vercel framework preset package.json makes clear: Next,
/// else Vite, else None.
pub fn framework_of(package_json: Option<&str>) -> Option<&'static str> {
    let parsed: Value = serde_json::from_str(package_json?).ok()?;
    let pkg = parsed.as_object()?;
    let has = |name: &str| -> bool {
        ["dependencies", "devDependencies"].iter().any(|k| {
            pkg.get(*k)
                .and_then(Value::as_object)
                .is_some_and(|deps| deps.contains_key(name))
        })
    };
    if has("next") {
        return Some("nextjs");
    }
    if has("vite") {
        return Some("vite");
    }
    None
}

/// `withCanopyIgnored`: a `.vercelignore` that keeps `.canopy/` out of the
/// upload: canopy's line last, so no negation before it brings a note back.
pub fn with_canopy_ignored(text: Option<&str>) -> String {
    let mut lines: Vec<&str> = text
        .unwrap_or("")
        .split('\n')
        .filter(|l| js_trim(l) != ".canopy/")
        .collect();
    while lines.last().is_some_and(|l| js_trim(l).is_empty()) {
        lines.pop();
    }
    lines.push(".canopy/");
    lines.push("");
    lines.join("\n")
}

/// `strangeAliases`: the aliases a deployment answered that are not vercel.app
/// addresses.
pub fn strange_aliases(aliases: &[String]) -> Vec<String> {
    aliases
        .iter()
        .filter(|a| {
            let full = if a.starts_with("https://") {
                (*a).clone()
            } else {
                format!("https://{a}")
            };
            !is_vercel_app_url(&full)
        })
        .cloned()
        .collect()
}

/// `servesFile`: whether a page's body is the file itself, served as it is:
/// what a 200 for a `.canopy/` note means, as against an app's own fallback page.
pub fn serves_file(body: &str, file: &str) -> bool {
    let head = js_slice(js_trim(file), 200);
    if head.is_empty() {
        return false;
    }
    let trimmed_body = JS_LEADING_WS.replace(body, "");
    trimmed_body.starts_with(&head)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sv(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn deploy_ready_checks_vercel_and_firebase_gaps() {
        let env = DeployEnv {
            vercel_token: true,
            vercel_cli: true,
            firebase_token: false,
            firebase_cli: false,
            backend: "mini".into(),
        };
        assert_eq!(deploy_ready("vercel", &env), None);
        assert_eq!(
            deploy_ready(
                "vercel",
                &DeployEnv {
                    vercel_token: false,
                    ..env.clone()
                }
            )
            .as_deref(),
            Some("add VERCEL_TOKEN to mini's .env")
        );
        assert_eq!(
            deploy_ready(
                "vercel",
                &DeployEnv {
                    vercel_cli: false,
                    ..env.clone()
                }
            )
            .as_deref(),
            Some("the vercel CLI is not installed on mini")
        );
        assert_eq!(
            deploy_ready("vercel+convex", &env).as_deref(),
            Some(CONVEX_PARKED)
        );
        assert_eq!(deploy_ready("mini", &env).as_deref(), Some(MINI_PARKED));
        // vercel+firebase needs Vercel's two, then Firebase's token and CLI
        assert_eq!(
            deploy_ready(
                "vercel+firebase",
                &DeployEnv {
                    vercel_token: false,
                    ..env.clone()
                }
            )
            .as_deref(),
            Some("add VERCEL_TOKEN to mini's .env")
        );
        assert_eq!(
            deploy_ready("vercel+firebase", &env).as_deref(),
            Some("add FIREBASE_TOKEN to mini's .env")
        );
        assert_eq!(
            deploy_ready(
                "vercel+firebase",
                &DeployEnv {
                    firebase_token: true,
                    ..env.clone()
                }
            )
            .as_deref(),
            Some("the firebase CLI is not installed on mini")
        );
        assert_eq!(
            deploy_ready(
                "vercel+firebase",
                &DeployEnv {
                    firebase_token: true,
                    firebase_cli: true,
                    ..env.clone()
                }
            ),
            None
        );
        assert_eq!(deploy_ready("vercel", &env), None);
    }

    #[test]
    fn repo_names_try_slug_then_2_to_9_always_lowercase_and_safe() {
        let cands = repo_candidates("coin-counter");
        assert_eq!(
            &cands[..3],
            &["coin-counter", "coin-counter-2", "coin-counter-3"]
        );
        assert_eq!(cands.len(), 9);
        assert_eq!(repo_candidates("Ünsafe name!")[0], "unsafe-name");
        assert_eq!(repo_candidates("---")[0], "sprout");
    }

    #[test]
    fn vercel_project_name_keeps_to_its_rules() {
        assert_eq!(vercel_project("coin-counter-2"), "coin-counter-2");
        assert_eq!(vercel_project("A----B"), "a--b");
        assert_eq!(vercel_project(&"x".repeat(120)).len(), 100);
    }

    #[test]
    fn only_an_https_vercel_app_address_counts() {
        assert!(is_vercel_app_url("https://coin-counter.vercel.app"));
        assert!(is_vercel_app_url(
            "https://coin-counter-abc123-eric.vercel.app/"
        ));
        assert!(!is_vercel_app_url("http://coin-counter.vercel.app"));
        assert!(!is_vercel_app_url("https://coins.example.com"));
        assert!(!is_vercel_app_url("https://evil.com/.vercel.app"));
    }

    #[test]
    fn deployment_url_from_last_vercel_app_line() {
        let out = "Vercel CLI 61.1.0\nhttps://coin-counter-abc123-eric.vercel.app\n";
        assert_eq!(
            deployment_url(out).as_deref(),
            Some("https://coin-counter-abc123-eric.vercel.app")
        );
        assert_eq!(deployment_url("Error: no\n"), None);
    }

    #[test]
    fn deployment_url_from_vercel_61_json() {
        let out = serde_json::to_string_pretty(&json!({
            "status": "ok",
            "deployment": {
                "id": "dpl_5kynSKkQoQ7oeHJ1bt5gd9CCuYmL",
                "url": "https://coin-counter-4d19ino5q-eric.vercel.app",
                "productionUrl": "https://coin-counter.vercel.app",
                "inspectorUrl": "https://vercel.com/eric/coin-counter/5kynSKkQoQ7oeHJ1bt5gd9CCuYmL",
                "readyState": "READY",
                "target": "production",
            },
        }))
        .unwrap();
        assert_eq!(
            deployment_url(&out).as_deref(),
            Some("https://coin-counter-4d19ino5q-eric.vercel.app")
        );
        // a url off vercel.app in the json is not taken
        assert_eq!(
            deployment_url(
                &json!({ "deployment": { "url": "https://coins.example.com" } }).to_string()
            ),
            None
        );
        assert_eq!(
            deployment_url(&json!({ "status": "error" }).to_string()),
            None
        );
    }

    #[test]
    fn production_url_is_shortest_vercel_app_alias_else_fallback() {
        assert_eq!(
            production_url(
                &sv(&[
                    "coin-counter-eric.vercel.app",
                    "coin-counter.vercel.app",
                    "coins.example.com",
                ]),
                "https://d.vercel.app"
            ),
            "https://coin-counter.vercel.app"
        );
        assert_eq!(
            production_url(&[], "https://d.vercel.app"),
            "https://d.vercel.app"
        );
    }

    #[test]
    fn smoke_get_goes_live_on_2xx_or_3xx_401_and_403_name_protection() {
        assert_eq!(smoke_refusal(200, "https://x.vercel.app"), None);
        assert_eq!(
            smoke_refusal(401, "https://x.vercel.app").as_deref(),
            Some(
                "https://x.vercel.app answers 401: Vercel's deployment protection may cover it; turn it off for production in the project's settings, then resume"
            )
        );
        assert_eq!(
            smoke_refusal(500, "https://x.vercel.app").as_deref(),
            Some("https://x.vercel.app answers 500")
        );
    }

    #[test]
    fn vercel_argv_never_carries_the_token() {
        assert_eq!(
            vercel_args(VercelCmd::Link, "coin-counter", None),
            sv(&["vercel", "link", "--yes", "--project", "coin-counter"])
        );
        assert_eq!(
            vercel_args(VercelCmd::Deploy, "coin-counter", Some("team-x")),
            sv(&["vercel", "deploy", "--prod", "--yes", "--scope", "team-x"])
        );
    }

    #[test]
    fn vercel_config_refusal_alias_and_unknown_keys_refused() {
        assert_eq!(vercel_config_refusal(&[], None), None);
        assert_eq!(
            vercel_config_refusal(
                &sv(&["vercel.json"]),
                Some(
                    &json!({ "$schema": "x", "buildCommand": "b", "cleanUrls": true, "headers": [] })
                        .to_string()
                )
            ),
            None
        );
        assert!(
            vercel_config_refusal(
                &sv(&["vercel.json"]),
                Some(&json!({ "alias": "a.example" }).to_string())
            )
            .unwrap()
            .contains("sets alias")
        );
        assert!(
            vercel_config_refusal(
                &sv(&["vercel.json"]),
                Some(&json!({ "github": { "enabled": false }, "scope": "t" }).to_string())
            )
            .unwrap()
            .contains("sets github, scope")
        );
        assert_eq!(
            vercel_config_refusal(&sv(&["vercel.json"]), Some("[]")).as_deref(),
            Some("vercel.json is not a JSON object")
        );
        for n in ["now.json", "vercel.toml", "vercel.ts", "vercel.mjs"] {
            assert!(
                vercel_config_refusal(&sv(&[n]), None)
                    .unwrap()
                    .contains(&format!("{n} is a Vercel config"))
            );
        }
    }

    #[test]
    fn vercel_config_refusal_case_only_differences_refused() {
        for n in ["VERCEL.TS", "Vercel.toml", "Now.JSON", "vercel.MJS"] {
            assert!(
                vercel_config_refusal(&sv(&[n]), None)
                    .unwrap()
                    .contains(&format!("{n} is a Vercel config"))
            );
        }
        assert!(
            vercel_config_refusal(&sv(&["Vercel.json"]), Some("{}"))
                .unwrap()
                .contains("only by case")
        );
        assert_eq!(
            vercel_config_refusal(&sv(&["vercel.json", "README.md"]), Some("{}")),
            None
        );
    }

    #[test]
    fn framework_of_next_over_vite_either_dep_list_none_when_unclear() {
        assert_eq!(
            framework_of(Some(
                &json!({ "devDependencies": { "vite": "7" } }).to_string()
            )),
            Some("vite")
        );
        assert_eq!(
            framework_of(Some(
                &json!({ "dependencies": { "next": "16" }, "devDependencies": { "vite": "7" } })
                    .to_string()
            )),
            Some("nextjs")
        );
        assert_eq!(
            framework_of(Some(
                &json!({ "dependencies": { "react": "19" } }).to_string()
            )),
            None
        );
        assert_eq!(framework_of(Some("{")), None);
        assert_eq!(framework_of(None), None);
    }

    #[test]
    fn with_canopy_ignored_one_line_last() {
        assert_eq!(with_canopy_ignored(None), ".canopy/\n");
        assert_eq!(
            with_canopy_ignored(Some(".canopy/\n!.canopy/a.md\n\n")),
            "!.canopy/a.md\n.canopy/\n"
        );
    }

    #[test]
    fn strange_aliases_and_serves_file() {
        assert_eq!(
            strange_aliases(&sv(&[
                "a.vercel.app",
                "https://b.vercel.app",
                "eric.example.com",
                "a.vercel.app.evil.com",
            ])),
            sv(&["eric.example.com", "a.vercel.app.evil.com"])
        );
        assert!(serves_file("# Coin\n\nbody", "# Coin\n\nbody\n"));
        assert!(!serves_file("<!doctype html>", "# Coin\n"));
        assert!(!serves_file("anything", "  "));
    }
}
