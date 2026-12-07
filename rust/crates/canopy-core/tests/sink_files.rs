//! Byte comparisons with what the TypeScript sink readers and writers
//! (`src/core/sinks.ts`) did with synthetic data.
use canopy_core::sinks::{apply_keys, read_keys};
use serde_json::{Map, Value, json};

/// Each case in `fixtures/sink-files.json` holds a format, a file's text,
/// the keys read and the updates written, beside what the TypeScript's
/// `readKeys` and `applyKeys` returned for them. The fixture is what the
/// TypeScript produced on 2026-12-06; the TypeScript is gone and nothing
/// regenerates it.
#[test]
fn native_sink_edits_match_the_original_bytes() {
    let rows: Vec<Value> = serde_json::from_str(include_str!("fixtures/sink-files.json")).unwrap();
    assert_eq!(rows.len(), 82);
    for (index, row) in rows.iter().enumerate() {
        let format = row["format"].as_str().unwrap();
        let text = row["text"].as_str();
        let keys: Vec<String> = serde_json::from_value(row["keys"].clone()).unwrap();
        let updates = row["updates"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
            .collect::<Vec<_>>();
        let notes = row["notes"].as_bool().unwrap();
        let read = match read_keys(
            text.unwrap_or(if format == "json" { "{}" } else { "" }),
            format,
            &keys,
            notes,
        ) {
            Ok(values) => {
                json!({"values":values.into_iter().filter_map(|(k,v)|v.map(|s|(k,Value::String(s)))).collect::<Map<_,_>>()})
            }
            Err(e) => json!({"error":e}),
        };
        let write = match apply_keys(text, format, &updates, notes) {
            Ok(text) => json!({"text":text}),
            Err(e) => json!({"error":e}),
        };
        assert_eq!(read, row["read"], "read case {index}");
        assert_eq!(write, row["write"], "write case {index}");
    }
}
