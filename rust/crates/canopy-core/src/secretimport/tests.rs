use super::*;
use serde_json::json;
use std::fs;

fn found(source: &str, key: &str, value: Option<&str>) -> Found {
    Found {
        source: source.to_string(),
        key: key.to_string(),
        value: value.map(String::from),
        partial: false,
    }
}

#[test]
fn dotenv_reads_pairs_and_skips_empty_or_references() {
    assert_eq!(
        from_dotenv("/a/.env", "# c\nA=1\nB=\nexport C='x y'\n"),
        vec![
            found("/a/.env", "A", Some("1")),
            found("/a/.env", "C", Some("x y"))
        ]
    );
    assert!(from_dotenv("/a/.env", "not a pair\n").is_empty());
}

#[test]
fn dotenv_duplicate_keys_keep_the_first_position_and_last_value() {
    assert_eq!(
        from_dotenv("/a/.env", "A=1\nB=2\nA=3\n"),
        vec![
            found("/a/.env", "A", Some("3")),
            found("/a/.env", "B", Some("2"))
        ]
    );
}

#[test]
fn dotenv_notes_are_partial_and_report_skipped_lines() {
    let text = [
        "# keys",
        "OPENAI_API_KEY=k1",
        "Wi-Fi-pass=hunter2",
        "router : admin / letmein",
        "GROQ_API_KEY = k2",
        "eric@10.0.0.2 pw",
        "",
    ]
    .join("\n");
    let result = read_dotenv("/d/.env", &text);
    assert_eq!(
        result.found,
        vec![
            Found {
                source: "/d/.env".into(),
                key: "OPENAI_API_KEY".into(),
                value: Some("k1".into()),
                partial: true,
            },
            Found {
                source: "/d/.env".into(),
                key: "GROQ_API_KEY".into(),
                value: Some("k2".into()),
                partial: true,
            },
        ]
    );
    assert_eq!(result.skipped, vec![3, 4, 6]);
}

#[test]
fn dotenv_multiline_quotes_skip_their_inner_lines() {
    let text = ["CERT=\"-----BEGIN", "Qw==", "tail\"", "AFTER=1", ""].join("\n");
    let result = read_dotenv("/d/.env", &text);
    assert_eq!(
        result
            .found
            .iter()
            .map(|f| f.key.as_str())
            .collect::<Vec<_>>(),
        ["AFTER"]
    );
    assert_eq!(result.skipped, vec![1, 2, 3]);
}

#[test]
fn dotenv_bad_trailing_words_skip_only_that_line() {
    let result = read_dotenv("/d/.env", "A=\"x\" and more\nB=2\n");
    assert_eq!(
        result
            .found
            .iter()
            .map(|f| f.key.as_str())
            .collect::<Vec<_>>(),
        ["B"]
    );
    assert_eq!(result.skipped, vec![1]);
}

#[test]
fn dotenv_crlf_is_partial_but_pair_values_are_read() {
    let result = read_dotenv("/d/.env", "# c\r\nA=1\r\nexport B='x y'\r\nnote\r\n");
    assert_eq!(
        result.found,
        vec![
            Found {
                source: "/d/.env".into(),
                key: "A".into(),
                value: Some("1".into()),
                partial: true,
            },
            Found {
                source: "/d/.env".into(),
                key: "B".into(),
                value: Some("x y".into()),
                partial: true,
            },
        ]
    );
    assert_eq!(result.skipped, vec![4]);
}

#[test]
fn dotenv_pair_only_file_is_not_partial() {
    let result = read_dotenv("/d/.env", "A=1\n\n# c\nB=2\n");
    assert_eq!(
        result.found,
        vec![
            found("/d/.env", "A", Some("1")),
            found("/d/.env", "B", Some("2"))
        ]
    );
    assert!(result.skipped.is_empty());
}

#[test]
fn credentials_walks_string_leaves_only() {
    let text = serde_json::to_string(&json!({
        "cloudflare": { "api_token": "t1", "account": { "id": "a1" } },
        "kasa": { "password": "p1", "port": 9999 }
    }))
    .unwrap();
    assert_eq!(
        from_credentials("/c.json", &text)
            .into_iter()
            .map(|f| f.key)
            .collect::<Vec<_>>(),
        [
            "cloudflare.api_token",
            "cloudflare.account.id",
            "kasa.password"
        ]
    );
}

#[test]
fn claude_json_reads_top_level_and_project_mcp_values() {
    let reference = format!("{}{}", "$", "{OTHER}");
    let text = serde_json::to_string(&json!({
        "mcpServers": {
            "github": { "env": { "GITHUB_TOKEN": "g1", "REF": reference } },
            "linear": { "headers": { "Authorization": "Bearer l1" } }
        },
        "projects": {
            "/Users/e/dev/x": { "mcpServers": { "db": { "env": { "DB_URL": "d1" } } } }
        },
        "oauthAccount": { "emailAddress": "not read" }
    }))
    .unwrap();
    assert_eq!(
        from_claude_json("/h/.claude.json", &text)
            .into_iter()
            .map(|f| f.key)
            .collect::<Vec<_>>(),
        [
            "mcpServers.github.env.GITHUB_TOKEN",
            "mcpServers.linear.headers.Authorization",
            "projects./Users/e/dev/x.mcpServers.db.env.DB_URL"
        ]
    );
}

#[test]
fn codex_toml_reads_mcp_env_and_skips_references() {
    let reference = format!("{}{}", "$", "{HOME}");
    let text = format!(
        "[mcp_servers.search]\ncommand = \"x\"\n[mcp_servers.search.env]\nAPI_KEY = \"k1\"\nPLAIN = \"{reference}\"\n"
    );
    assert_eq!(
        from_codex_toml("/h/.codex/config.toml", &text),
        vec![found(
            "/h/.codex/config.toml",
            "mcp_servers.search.env.API_KEY",
            Some("k1")
        )]
    );
}

#[test]
fn sops_names_exclude_the_metadata_block() {
    let text = "DB_PASSWORD: ENC[AES256_GCM,data:x]\nsops:\n  version: 3\n";
    assert_eq!(
        sops_names("/s.yaml", text),
        vec![found("/s.yaml", "DB_PASSWORD", None)]
    );
}

#[test]
fn sops_names_coerce_top_level_keys_like_bun_and_keep_first_order() {
    let text = "1: first\n01: second\n\"01\": quoted\ntrue: bool\nnull: nil\n[a,b]: list\n{s: v}: object\nsops: metadata\n";
    assert_eq!(
        sops_names("/s.yaml", text)
            .into_iter()
            .map(|entry| entry.key)
            .collect::<Vec<_>>(),
        ["1", "01", "true", "null", "a,b", "[object Object]"]
    );
}

#[test]
fn sops_names_resolves_value_aliases_but_rejects_alias_keys_like_bun() {
    let values = "a: &key fixture\nb: *key\nsops: metadata\n";
    assert_eq!(
        sops_names("/s.yaml", values)
            .into_iter()
            .map(|entry| entry.key)
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert!(sops_names("/s.yaml", "a: &key fixture\n*key: other\n").is_empty());
}

#[test]
fn sops_names_keeps_cyclic_values_and_rejects_multi_documents() {
    assert_eq!(
        sops_names("/s.yaml", "a: &key [*key]\nsops: metadata\n")
            .into_iter()
            .map(|entry| entry.key)
            .collect::<Vec<_>>(),
        ["a"]
    );
    assert!(sops_names("/s.yaml", "a: one\n---\nb: two\n").is_empty());
}

#[test]
fn sops_names_coerces_an_implicit_null_key() {
    assert_eq!(
        sops_names("/s.yaml", ": value\nsops: metadata\n")
            .into_iter()
            .map(|entry| entry.key)
            .collect::<Vec<_>>(),
        ["null"]
    );
}

#[test]
fn suggest_name_uses_stack_server_and_key_without_duplicate_prefixes() {
    let cases = [
        (
            "/opt/stacks/immich/.env",
            "DB_PASSWORD",
            "immich_db_password",
        ),
        (
            "/Users/e/.claude/credentials/.credentials.json",
            "cloudflare.api_token",
            "cloudflare_api_token",
        ),
        ("/Users/e/dev/.env", "OPENAI_API_KEY", "openai_api_key"),
        (
            "/Users/e/.claude.json",
            "mcpServers.github.env.GITHUB_TOKEN",
            "github_token",
        ),
        (
            "/opt/stacks/executor/.env",
            "EXECUTOR_SECRET_KEY",
            "executor_secret_key",
        ),
        (
            "/opt/stacks/beric-gate/.env",
            "GATE_OWNER_EMAIL",
            "beric-gate_gate_owner_email",
        ),
        ("/Users/e/dev/.env", "9LIVES", "s_9lives"),
    ];
    for (source, key, expected) in cases {
        assert_eq!(suggest_name(source, key), expected, "{source} {key}");
    }
}

#[test]
fn suggest_name_sanitizes_and_limits_store_names() {
    assert_eq!(suggest_name("/opt/stacks/x/.env", "A b"), "x_a_b");
    assert_eq!(suggest_name("/opt/stacks/x/.env", "9"), "x_9");
    assert!(suggest_name("/opt/stacks/x/.env", &"A".repeat(200)).len() <= 100);
}

#[tokio::test]
async fn scan_files_reports_found_missing_and_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let dotenv = dir.path().join(".env");
    let credentials = dir.path().join("c.json");
    fs::write(&dotenv, "A=1\na note\n").unwrap();
    fs::write(&credentials, r#"{"k":"v"}"#).unwrap();
    let gone = dir.path().join("gone.json");
    let list = vec![
        ImportSource {
            path: dotenv.display().to_string(),
            kind: ImportKind::Dotenv,
        },
        ImportSource {
            path: credentials.display().to_string(),
            kind: ImportKind::Credentials,
        },
        ImportSource {
            path: gone.display().to_string(),
            kind: ImportKind::Credentials,
        },
    ];
    let result = scan_files(&list).await;
    assert_eq!(
        result.found,
        vec![
            Found {
                source: dotenv.display().to_string(),
                key: "A".into(),
                value: Some("1".into()),
                partial: true,
            },
            found(&credentials.display().to_string(), "k", Some("v")),
        ]
    );
    assert_eq!(result.missing, vec![gone.display().to_string()]);
    assert_eq!(
        result.skipped,
        vec![SkippedLines {
            path: dotenv.display().to_string(),
            lines: vec![2],
        }]
    );
}

#[tokio::test]
async fn mini_sources_lists_sorted_stacks_sops_and_extra_files() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("immich")).unwrap();
    fs::create_dir(dir.path().join("memory")).unwrap();
    let extra = vec!["/import/canopy.env".to_string()];
    let root = dir.path().display().to_string();
    let list = mini_sources(&root, &extra).await;
    assert_eq!(
        list,
        vec![
            ImportSource {
                path: format!("{root}/immich/.env"),
                kind: ImportKind::Dotenv,
            },
            ImportSource {
                path: format!("{root}/memory/.env"),
                kind: ImportKind::Dotenv,
            },
            ImportSource {
                path: format!("{root}/memory/env.sops.yaml"),
                kind: ImportKind::Sops,
            },
            ImportSource {
                path: format!("{root}/executor/env.sops.yaml"),
                kind: ImportKind::Sops,
            },
            ImportSource {
                path: "/import/canopy.env".into(),
                kind: ImportKind::Dotenv,
            },
        ]
    );
}

#[test]
fn mac_sources_keep_the_bun_order_and_paths() {
    assert_eq!(
        mac_sources("/Users/e", "/Users/e/dev")
            .into_iter()
            .map(|source| source.kind)
            .collect::<Vec<_>>(),
        [
            ImportKind::Credentials,
            ImportKind::Dotenv,
            ImportKind::Claude,
            ImportKind::Codex
        ]
    );
}
