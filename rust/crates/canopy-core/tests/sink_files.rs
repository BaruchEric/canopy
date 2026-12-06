//! Byte comparisons with the existing TypeScript sink readers and writers on synthetic data.
use canopy_core::sinks::{apply_keys, read_keys};
use serde_json::{Map, Value, json};
use std::{path::Path, process::Command};

#[test]
fn native_sink_edits_match_the_original_bytes() {
    let code = r#"
        import {readKeys,applyKeys} from "./src/core/sinks";
        const rows=[];
        function add(format,text,keys,updates,notes=false) {
            rows.push({format,text,keys,updates,notes,read:readKeys(text??(format==="json"?"{}":""),format,keys,notes),
                       write:applyKeys(text,format,updates,notes)});
        }
        for(const text of [null,"","plain note\nA=1\n", "export A=first\nA=second", "A =  spaced\nB=  'quoted'\n", "A=hello\r\nB=ok\r\n",
                           "A=\u0022line one\nHIDDEN=no\nend\u0022\nB=ok\n", "A=\u0022open\nB=no\n",
                           "A: custom\nB=ok\n","A='one' extra\n","A=\u0022hi\\nthere\u0022 #words\n"]) {
            for(const notes of [true,false]) for(const updates of [{A:"quoted $ literal"},{B:"new\nline"},{B:"'unsafe$"}]) {
                add("dotenv",text,["A","B"],updates,notes);
            }
        }
        for(const text of [null,"{}",'{  "\\u0061": 1.2300, "b":"hi" }', '{ "a" : {"old":"x"}, "a":{"b":"old"} }',
                           '{"10":4,"1":17,"a":[1,2]}',"false","bad json",'{"p":{"q":null}}']) {
            for(const updates of [{"a.b":"x","z":"🎄"},{"nested.path":"one","a":"two"}]) {
                add("json",text,["a.b","absent","z"],updates);
            }
        }
        console.log(JSON.stringify(rows))
    "#;
    let r = Command::new("bun")
        .args(["-e", code])
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.."))
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let rows: Vec<Value> = serde_json::from_slice(&r.stdout).unwrap();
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
