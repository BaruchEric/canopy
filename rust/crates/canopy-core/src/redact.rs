//! What never reaches a run's transcript (`src/core/redact.ts`): canopy's
//! own secrets in the environment, the values a secrets sink applied, and
//! every canopy caller token, each replaced by `<redacted:NAME>`. A secret
//! split across separate lines is outside this line-based redactor's scope.

use crate::term::PRIVATE_ENV;
use regex::Regex;
use std::cmp::Ordering;
use std::sync::LazyLock;

/// `Secret`: a value to take out, under the name it is redacted as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Secret {
    pub name: String,
    pub value: String,
}

impl Secret {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Secret {
        Secret {
            name: name.into(),
            value: value.into(),
        }
    }
}

/// Empty values are ignored; even one-character secrets are removed.
pub const REDACT_MIN: usize = 1;

/// `TOKEN_PATTERN`: a canopy caller token.
pub static TOKEN_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"cnp_[a-z]+_[A-Za-z0-9_-]{43}").unwrap());

/// `redactedWord`.
pub fn redacted_word(name: &str) -> String {
    format!("<redacted:{name}>")
}

/// An order close to `localeCompare` in the root locale for environment
/// names: symbols before digits before letters, letters without case
/// first, then lower case before upper, then code units. canopy-server's
/// tree.rs holds the same order for repo ids.
pub fn locale_cmp(a: &str, b: &str) -> Ordering {
    fn key(c: char) -> (u8, char) {
        if c.is_ascii_digit() {
            (1, c)
        } else if c.is_alphabetic() {
            (2, c.to_lowercase().next().unwrap_or(c))
        } else {
            (0, c)
        }
    }
    let primary = a.chars().map(key).cmp(b.chars().map(key));
    let case = || {
        a.chars()
            .map(|c| c.is_uppercase())
            .cmp(b.chars().map(|c| c.is_uppercase()))
    };
    primary.then_with(case).then_with(|| a.cmp(b))
}

/// `longestFirst`: the longer value first (in UTF-16 units), then by name.
fn longest_first(a: &Secret, b: &Secret) -> Ordering {
    crate::pathx::js_len(&b.value)
        .cmp(&crate::pathx::js_len(&a.value))
        .then_with(|| locale_cmp(&a.name, &b.name))
}

/// `PLAIN_SETTINGS`: CANOPY_ names whose values are settings rather than
/// secrets: switches and the folders and sockets a backend runs from.
pub const PLAIN_SETTINGS: [&str; 18] = [
    // switches
    "CANOPY_LOOPBACK_AUTH",
    "CANOPY_TMUX",
    "CANOPY_CALLERS",
    "CANOPY_AGENT_SCAN",
    "CANOPY_NO_DESKTOP",
    "CANOPY_INCUBATOR_AUTOSTART",
    "CANOPY_INCUBATOR_UNISOLATED",
    "CANOPY_PREVIEW_PORTS",
    // folders and sockets
    "CANOPY_CONFIG_DIR",
    "CANOPY_HOST_HOME",
    "CANOPY_COORD_ROOT",
    "CANOPY_STAGE_ROOT",
    "CANOPY_FENCE_ROOT",
    "CANOPY_RESTART_DIR",
    "CANOPY_FIREBASE_PATH",
    "CANOPY_SECRETS_SOCKET",
    "CANOPY_STAGE_SOCKET",
    "CANOPY_COORD_SOCKET",
];

pub fn is_plain_setting(name: &str) -> bool {
    PLAIN_SETTINGS.contains(&name)
}

/// What a sink owner last wrote (`Applied` in core/applied.ts): per sink,
/// per key, the stamp of the value it wrote. Stamps only, never values.
pub type Applied = Vec<(String, Vec<(String, String)>)>;

/// `secretValues(env, applied)`: the private names, every CANOPY_ name that
/// is not a plain setting, and every name an applied file names, with
/// their nonempty values in `env`, longest first.
pub fn secret_values(env: &[(String, Option<String>)], applied: &Applied) -> Vec<Secret> {
    let mut names: Vec<String> = PRIVATE_ENV.iter().map(|s| s.to_string()).collect();
    let mut add = |name: &str| {
        if !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
    };
    for (name, _) in env {
        if name.starts_with("CANOPY_") && !is_plain_setting(name) {
            add(name);
        }
    }
    for (_, sink) in applied {
        for (name, _) in sink {
            add(name);
        }
    }
    let lookup = |name: &str| -> Option<&String> {
        // an object's later set of a name replaces the earlier
        env.iter()
            .rev()
            .find(|(k, _)| k == name)
            .and_then(|(_, v)| v.as_ref())
    };
    let mut out: Vec<Secret> = names
        .iter()
        .filter_map(|name| {
            let value = lookup(name)?;
            (crate::pathx::js_len(value) >= REDACT_MIN).then(|| Secret::new(name, value))
        })
        .collect();
    out.sort_by(longest_first);
    out
}

/// `secretValues` over an environment with every value set.
pub fn secret_values_of(env: &[(String, String)], applied: &Applied) -> Vec<Secret> {
    let env: Vec<(String, Option<String>)> = env
        .iter()
        .map(|(k, v)| (k.clone(), Some(v.clone())))
        .collect();
    secret_values(&env, applied)
}

/// `redactLine(line, secrets)`: whole token spans are protected on the
/// original input, literal overlaps included, and generated markers never
/// enter either matcher. The line, and how many values were taken out.
pub fn redact_line(line: &str, secrets: &[Secret]) -> (String, usize) {
    let mut candidates: Vec<&Secret> = secrets
        .iter()
        .filter(|s| crate::pathx::js_len(&s.value) >= REDACT_MIN)
        .collect();
    candidates.sort_by(|a, b| longest_first(a, b));
    let tokens: Vec<(usize, usize)> = TOKEN_PATTERN
        .find_iter(line)
        .map(|m| (m.start(), m.end()))
        .collect();
    let mut pieces = String::new();
    let mut token_index = 0usize;
    let mut count = 0usize;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < line.len() {
        let rest = &line[i..];
        let secret = candidates
            .iter()
            .find(|s| rest.starts_with(s.value.as_str()));
        let token = tokens.get(token_index);
        let mut end: usize;
        let name: &str;
        match (token, secret) {
            (Some(&(ts, te)), s)
                if ts == i && s.is_none_or(|s| crate::pathx::js_len(&s.value) < te - ts) =>
            {
                end = te;
                name = "token";
            }
            (_, Some(s)) => {
                end = i + s.value.len();
                name = s.name.as_str();
            }
            _ => {
                i += rest.chars().next().map_or(1, char::len_utf8);
                continue;
            }
        }
        pieces.push_str(&line[start..i]);
        pieces.push_str(&redacted_word(name));
        count += 1;
        // A literal beginning before a token may consume only its prefix.
        // Extend that removal to the token's end so its random suffix
        // cannot survive.
        while let Some(&(os, oe)) = tokens.get(token_index) {
            if os >= end {
                break;
            }
            if oe > end {
                end = oe;
                pieces.push_str(&redacted_word("token"));
                count += 1;
            }
            token_index += 1;
        }
        i = end;
        start = i;
    }
    pieces.push_str(&line[start..]);
    (pieces, count)
}

/// `redactArgv`: each argument redacted, and an MCP config's path, in
/// either form, replaced whole.
pub fn redact_argv(argv: &[String], secrets: &[Secret]) -> Vec<String> {
    let mut config = false;
    argv.iter()
        .map(|arg| {
            if config {
                config = false;
                return redacted_word("mcp-config");
            }
            if arg.starts_with("--mcp-config=") {
                return redact_line("--mcp-config=", secrets).0 + &redacted_word("mcp-config");
            }
            config = arg == "--mcp-config";
            redact_line(arg, secrets).0
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token() -> String {
        format!("cnp_coordinator_{}", "a".repeat(43))
    }

    fn env(pairs: &[(&str, &str)]) -> Vec<(String, Option<String>)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), Some(v.to_string())))
            .collect()
    }

    fn applied(pairs: &[(&str, &[&str])]) -> Applied {
        pairs
            .iter()
            .map(|(sink, names)| {
                (
                    sink.to_string(),
                    names
                        .iter()
                        .map(|n| (n.to_string(), "stamp".to_string()))
                        .collect(),
                )
            })
            .collect()
    }

    fn s(name: &str, value: &str) -> Secret {
        Secret::new(name, value)
    }

    fn line(text: &str, count: usize) -> (String, usize) {
        (text.to_string(), count)
    }

    #[test]
    fn a_switch_that_holds_no_secret_is_left_out_even_under_a_name_that_sounds_like_one() {
        assert_eq!(
            secret_values(
                &env(&[("CANOPY_LOOPBACK_AUTH", "1"), ("CANOPY_TOKEN", "t")]),
                &vec![]
            ),
            vec![s("CANOPY_TOKEN", "t")]
        );
        // named by an applied file, it is that file's secret after all
        assert_eq!(
            secret_values(
                &env(&[("CANOPY_LOOPBACK_AUTH", "1")]),
                &applied(&[("sink", &["CANOPY_LOOPBACK_AUTH"])])
            ),
            vec![s("CANOPY_LOOPBACK_AUTH", "1")]
        );
    }

    #[test]
    fn the_compose_services_and_the_dev_tasks_switches_are_left_out_so_no_digit_or_mode_word_is_redacted()
     {
        let e = env(&[
            ("CANOPY_TMUX", "1"),
            ("CANOPY_CALLERS", "enforce"),
            ("CANOPY_AGENT_SCAN", "0"),
            ("CANOPY_NO_DESKTOP", "1"),
            ("CANOPY_INCUBATOR_AUTOSTART", "0"),
            ("CANOPY_INCUBATOR_UNISOLATED", "1"),
            ("CANOPY_PREVIEW_PORTS", "0"),
            ("CANOPY_TOKEN", "t"),
        ]);
        assert_eq!(secret_values(&e, &vec![]), vec![s("CANOPY_TOKEN", "t")]);
        assert_eq!(
            redact_line("reply 1 of 10, enforce 0", &secret_values(&e, &vec![])),
            line("reply 1 of 10, enforce 0", 0)
        );
    }

    #[test]
    fn the_folders_and_sockets_a_backend_runs_from_are_left_out_so_a_path_that_contains_one_stays_whole()
     {
        let e = env(&[
            ("CANOPY_CONFIG_DIR", "/config"),
            ("CANOPY_HOST_HOME", "/home/eric"),
            ("CANOPY_STAGE_SOCKET", "/run/canopy-stage/runner.sock"),
            ("CANOPY_API", "http://127.0.0.1:7850/?t=x"),
        ]);
        assert_eq!(
            secret_values(&e, &vec![]),
            vec![s("CANOPY_API", "http://127.0.0.1:7850/?t=x")]
        );
        assert_eq!(
            redact_line(
                "edit src/config.ts in /home/eric/dev",
                &secret_values(&e, &vec![])
            ),
            line("edit src/config.ts in /home/eric/dev", 0)
        );
    }

    #[test]
    fn collects_nonempty_canopy_private_and_applied_environment_values_in_deterministic_longest_order()
     {
        let mut e = env(&[
            ("CANOPY_B", "same"),
            ("CANOPY_A", "same"),
            ("CANOPY_SHORT", "x"),
            ("CANOPY_EMPTY", ""),
        ]);
        e.push(("CANOPY_UNSET".into(), None));
        e.extend(env(&[
            ("VERCEL_TOKEN", "private-secret"),
            ("APPLIED", "applied-secret"),
            ("OTHER", "public"),
        ]));
        assert_eq!(
            secret_values(&e, &applied(&[("sink", &["APPLIED", "MISSING"])])),
            vec![
                s("APPLIED", "applied-secret"),
                s("VERCEL_TOKEN", "private-secret"),
                s("CANOPY_A", "same"),
                s("CANOPY_B", "same"),
                s("CANOPY_SHORT", "x"),
            ]
        );
        assert_eq!(secret_values(&[], &vec![]), vec![]);
    }

    #[test]
    fn replaces_every_occurrence_preferring_whole_longest_matches_even_for_unsorted_callers() {
        assert_eq!(
            redact_line("abc ab abc", &[s("SHORT", "ab"), s("LONG", "abc")]),
            line("<redacted:LONG> <redacted:SHORT> <redacted:LONG>", 3)
        );
    }

    #[test]
    fn known_tokens_take_their_secret_name_and_unknown_caller_kinds_take_token() {
        let other = format!("cnp_shell_{}", "b".repeat(43));
        assert_eq!(
            redact_line(
                &format!("{} {other}", token()),
                &[s("CANOPY_TOKEN", &token())]
            ),
            line("<redacted:CANOPY_TOKEN> <redacted:token>", 2)
        );
    }

    #[test]
    fn one_character_values_and_token_shaped_names_never_rescan_generated_markers() {
        assert_eq!(
            redact_line(
                "x abc",
                &[
                    s("CANOPY_A", "x"),
                    s("CANOPY_B", "abc"),
                    s("LETTER", "a"),
                    s("EMPTY", "")
                ]
            ),
            line("<redacted:CANOPY_A> <redacted:CANOPY_B>", 2)
        );
        assert_eq!(
            redact_line("secret", &[s(&token(), "secret")]),
            line(&format!("<redacted:{}>", token()), 1)
        );
    }

    #[test]
    fn matches_literal_metacharacters_and_leaves_unrelated_input_intact() {
        assert_eq!(
            redact_line("a.* a.*", &[s("LITERAL", "a.*")]),
            line("<redacted:LITERAL> <redacted:LITERAL>", 2)
        );
        assert_eq!(
            redact_line(r#"{"type":"result"}"#, &[]),
            line(r#"{"type":"result"}"#, 0)
        );
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn redact_argv_hides_both_mcp_config_forms_without_scanning_their_generated_marker() {
        let t = token();
        let argv = strings(&[
            "claude",
            "--mcp-config",
            "/private/file",
            "--mcp-config=/other/file",
            &t,
            "--mcp-config",
        ]);
        assert_eq!(
            redact_argv(&argv, &[s("LETTER", "r")]),
            strings(&[
                "claude",
                "--mcp-config",
                "<redacted:mcp-config>",
                "--mcp-config=<redacted:mcp-config>",
                "<redacted:token>",
                "--mcp-config"
            ])
        );
        assert_eq!(argv[2], "/private/file");
    }

    #[test]
    fn mcp_argv_prefixes_still_redact_original_secrets_while_generated_markers_stay_intact() {
        assert_eq!(
            redact_argv(
                &strings(&["--mcp-config=/path", "--mcp-config", "/path"]),
                &[s("FLAG", "mcp")]
            ),
            strings(&[
                "--<redacted:FLAG>-config=<redacted:mcp-config>",
                "--<redacted:FLAG>-config",
                "<redacted:mcp-config>"
            ])
        );
    }

    fn unknown() -> String {
        format!("cnp_shell_{}", "b".repeat(43))
    }

    #[test]
    fn prefix_and_inner_short_secrets_cannot_expose_the_random_suffix() {
        for value in ["c", "cnp_", "shell_", "b"] {
            assert_eq!(
                redact_line(
                    &unknown(),
                    &secret_values(&env(&[("CANOPY_SHORT", value)]), &vec![])
                ),
                line("<redacted:token>", 1)
            );
        }
    }

    #[test]
    fn a_preceding_literal_crossing_into_a_token_protects_the_entire_token_too() {
        assert_eq!(
            redact_line(&format!("prefix{}", unknown()), &[s("CROSS", "prefixcnp_")]),
            line("<redacted:CROSS><redacted:token>", 2)
        );
    }

    #[test]
    fn exact_known_tokens_and_longer_enclosing_values_keep_their_named_marker() {
        let u = unknown();
        let secrets = vec![s("SHORT", "c"), s("CANOPY_TOKEN", &u)];
        assert_eq!(
            redact_line(&u, &secrets),
            line("<redacted:CANOPY_TOKEN>", 1)
        );
        let mut more = secrets.clone();
        more.push(s("LONG", &format!("prefix{u}end")));
        assert_eq!(
            redact_line(&format!("prefix{u}end"), &more),
            line("<redacted:LONG>", 1)
        );
    }

    #[test]
    fn argv_protects_prefix_and_crossing_overlaps_without_corrupting_generated_markers() {
        let u = unknown();
        let secrets = secret_values(
            &env(&[("CANOPY_SHORT", "c"), ("CANOPY_CROSS", "prefixcnp_")]),
            &vec![],
        );
        assert_eq!(
            redact_argv(
                &[
                    u.clone(),
                    format!("prefix{u}"),
                    "--mcp-config".into(),
                    u.clone(),
                    format!("--mcp-config={u}")
                ],
                &secrets
            ),
            strings(&[
                "<redacted:token>",
                "<redacted:CANOPY_CROSS><redacted:token>",
                "--m<redacted:CANOPY_SHORT>p-<redacted:CANOPY_SHORT>onfig",
                "<redacted:mcp-config>",
                "--m<redacted:CANOPY_SHORT>p-<redacted:CANOPY_SHORT>onfig=<redacted:mcp-config>"
            ])
        );
    }
}
