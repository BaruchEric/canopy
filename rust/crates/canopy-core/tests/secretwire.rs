//! Reuse the writer's reference samples so new action kinds are covered in both runtimes.
use canopy_core::secretwire::{ACT_KINDS, MAX_LINE, encode_line, parse_request};
use serde_json::{Value, json};
use std::{path::Path, process::Command};

#[test]
fn every_writer_action_matches_the_bun_wire() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let oracle = r#"
        import {SAMPLES} from "./src/core/secretwire.samples";
        import {parseRequest} from "./src/core/secretwire";
        const rows = [];
        const add = req => {
            const line = JSON.stringify(req);
            rows.push([line, JSON.stringify(parseRequest(line))]);
        };
        for (const {good, bad} of Object.values(SAMPLES)) {
            for (const act of [good, bad, {...good, extra:true}]) add({t:"act",act});
            for (const field of Object.keys(good)) {
                const partial = {...good};
                delete partial[field];
                add({t:"act",act:partial});
            }
        }
        for (const kind of ["info","audit","begin","finish","logout","propose"]) {
            for (const token of [null,"sample",false]) add({t:kind,token,kind:"register",label:" label ",limit:1.7});
        }
        for (const restart of [undefined,"none","web-prod","Web Prod",null]) {
            add({t:"act",act:{...SAMPLES["sink-set"].good,restart}});
        }
        const mcp=SAMPLES["mcp-allow"].good;
        add({t:"act",act:{...mcp,def:{...mcp.def,env:["Z","A"]},env:{A:"sample"}}});
        for (const limit of [0,0.99,12.9,500,501,null,"10"]) add({t:"audit",limit});
        for (const label of ["  Tablet  ","🗝️".repeat(25),null]) {
            add({t:"act",act:{a:"passkey-label",id:"test",label}});
        }
        const item = {from:"mac",source:"/tmp/sample",key:"KEY",sealed:"",merges:null};
        for (const partial of [true,false,null,undefined,"no"]) add({t:"propose",items:[{...item,partial,extra:true}]});
        console.log(JSON.stringify({kinds:Object.keys(SAMPLES).sort(),rows}));
    "#;
    let run = Command::new("bun")
        .args(["-e", oracle])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let cases: Value = serde_json::from_slice(&run.stdout).unwrap();
    let mut kinds = ACT_KINDS.to_vec();
    kinds.sort_unstable();
    assert_eq!(json!(kinds), cases["kinds"]);
    for (i, row) in cases["rows"].as_array().unwrap().iter().enumerate() {
        let actual = parse_request(row[0].as_str().unwrap()).unwrap_or_else(|e| json!({"error":e}));
        assert_eq!(
            encode_line(&actual).trim_end(),
            row[1].as_str().unwrap(),
            "wire case {i}"
        );
    }
}

#[test]
fn line_limit_counts_utf16_units_before_parsing() {
    let prefix = r#"{"t":"info","unused":""#;
    let suffix = r#""}"#;
    let available = MAX_LINE - prefix.len() - suffix.len();
    let padding = "🎄".repeat(available / 2) + &"x".repeat(available % 2);
    let line = format!("{prefix}{padding}{suffix}");
    assert_eq!(
        parse_request(&line).unwrap(),
        json!({"t":"info","token":null})
    );
    assert_eq!(
        parse_request(&(line + " ")).unwrap_err(),
        "the request is too long"
    );
}
