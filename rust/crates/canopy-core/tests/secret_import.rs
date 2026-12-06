//! Compare import rows, including their order, against Bun on synthetic input.
use canopy_core::secretimport::{
    ImportKind, ImportSource, from_claude_json, from_codex_toml, from_credentials, from_dotenv,
    scan_files, sops_names,
};
use serde_json::{Value, json};
use std::{path::Path, process::Command};

#[tokio::test]
async fn a_readable_file_with_non_utf8_bytes_still_supplies_its_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.env");
    std::fs::write(&path, b"ONE=valid\nTWO=pre\xffpost\n").unwrap();
    let scanned = scan_files(&[ImportSource {
        path: path.to_str().unwrap().into(),
        kind: ImportKind::Dotenv,
    }])
    .await;
    assert!(scanned.missing.is_empty());
    let values: Vec<_> = scanned
        .found
        .iter()
        .map(|row| (row.key.as_str(), row.value.as_deref()))
        .collect();
    assert_eq!(
        values,
        [("ONE", Some("valid")), ("TWO", Some("pre\u{fffd}post"))]
    );
}

#[test]
fn five_import_formats_match_bun() {
    let samples = [
        ("dotenv", "A=one\nA=two\nexport B=  'test'\n"),
        ("dotenv", "a note\r\nA=synthetic\r\nNO=${HOME}\r\n"),
        (
            "credentials",
            r#"{"name":"test","10":"ten","2":"two","01":"literal","nested":{"b":"x","3":"y"}}"#,
        ),
        ("credentials", r#"["skip","this"]"#),
        (
            "claude",
            r#"{"mcpServers":{"s":{"env":{"A":"test","8":"index"},"headers":{"X":"fixture"}}},"projects":{"/tmp/example":{"mcpServers":{"q":{"env":{"B":"other"}}}}}}"#,
        ),
        (
            "codex",
            "[mcp_servers.example.env]\nZ='last'\n10='ten'\n2='two'\nREF='${HOME}'\n",
        ),
        ("codex", "[broken\nX='oops'"),
        (
            "sops",
            "z: fixture\n10: ten\n2: two\n01: leading\n1: plain\n\"01\": quoted\nsops: {}\n",
        ),
        (
            "sops",
            "sample: value\nsample: duplicate\nother: {nested: data}\n",
        ),
        ("sops", "---\nname: first\n---\nname: second\n"),
        ("sops", "a: &key fixture\n*key: other\n"),
        ("sops", "a: &key [x,y]\n[*key]: other\n"),
        ("sops", "a: &key [*key]\n"),
        ("sops", "1.00: a\n1.2e3: b\n1e3: c\n"),
        ("sops", "Null: a\nTRUE: b\nYes: c\nON: d\n"),
        ("sops", "0x10: a\n0o10: b\n0b11: c\n"),
        ("sops", "data: [broken"),
    ];
    let run = Command::new("bun")
        .args(["-e", r#"
            import {fromClaudeJson, fromCodexToml, fromCredentials, fromDotenv, sopsNames} from "./src/core/secretimport";
            const readers = {claude:fromClaudeJson, codex:fromCodexToml, credentials:fromCredentials, dotenv:fromDotenv, sops:sopsNames};
            console.log(JSON.stringify(JSON.parse(process.argv[1]).map(([kind,text]) => readers[kind]("fixture",text))));
        "#, &serde_json::to_string(&samples).unwrap()])
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.."))
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let expected: Vec<Value> = serde_json::from_slice(&run.stdout).unwrap();
    assert_eq!(samples.len(), expected.len());
    let mut mismatches = Vec::new();
    for ((format, text), expected) in samples.into_iter().zip(expected) {
        let read = match format {
            "dotenv" => from_dotenv,
            "credentials" => from_credentials,
            "claude" => from_claude_json,
            "codex" => from_codex_toml,
            "sops" => sops_names,
            _ => unreachable!(),
        };
        let rows: Vec<_> = read("fixture", text)
            .into_iter()
            .map(|row| {
                let mut value = json!({"source":row.source,"key":row.key,"value":row.value});
                if row.partial {
                    value["partial"] = true.into();
                }
                value
            })
            .collect();
        let actual = Value::Array(rows);
        if actual != expected {
            mismatches.push(format!("{format} {text:?}\nRust {actual}\nBun  {expected}"));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}
