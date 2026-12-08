//! Compare import rows, including their order, against what the TypeScript
//! readers returned for the same synthetic input (`fixtures/secret-import.json`).
use canopy_core::secretimport::{
    ImportKind, ImportSource, from_claude_json, from_codex_toml, from_credentials, from_dotenv,
    scan_files, sops_names,
};
use serde_json::{Value, json};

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

/// What the TypeScript readers (`src/core/secretimport.ts`) returned for
/// each sample, inputs beside outputs, in `fixtures/secret-import.json`.
/// The fixture is what the TypeScript produced on 2026-12-06; the
/// TypeScript is gone and nothing regenerates it.
#[test]
fn five_import_formats_match_the_typescripts_rows() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/secret-import.json")).unwrap();
    assert_eq!(cases.len(), 17);
    let mut mismatches = Vec::new();
    for case in cases {
        let format = case["kind"].as_str().unwrap();
        let text = case["text"].as_str().unwrap();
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
        if actual != case["rows"] {
            mismatches.push(format!(
                "{format} {text:?}\nRust {actual}\nTS   {}",
                case["rows"]
            ));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}
