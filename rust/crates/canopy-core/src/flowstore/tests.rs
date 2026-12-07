//! flowstore.test.ts, all but lockFlows's cases (the triggers port's), and
//! the round trip of the records the TypeScript engine wrote: every file
//! under `testdata/flows/` is read and written back byte for byte. Those
//! records are what the TypeScript produced; its script went with it
//! (2026-12-06), so nothing regenerates them.

use super::*;
use crate::workflow::{WorkflowMeta, parse_workflow};
use serde_json::json;

const ROOT: &str = "/work";

fn workflow() -> Value {
    let e = parse_workflow(
        "---\nblurb: b\n---\n\n## One\n\nx\n",
        &WorkflowMeta {
            name: "t".into(),
            source: "bundled".into(),
            file: "/t.md".into(),
        },
    );
    e["workflow"].clone()
}

fn rec_in(id: &str, status: &str, root: &str) -> Value {
    json!({
        "v": 1,
        "before": "",
        "savedAt": 0,
        "workflow": workflow(),
        "repoPath": "/work/app",
        "root": root,
        "flow": { "id": id, "repoId": "app", "workflow": "t", "verb": "t", "note": "", "status": status, "steps": [{ "name": "One", "status": "gated" }], "current": 0, "startedAt": 0 },
    })
}

fn rec(id: &str) -> Value {
    rec_in(id, "gated", ROOT)
}

fn text(v: &Value) -> String {
    crate::js::stringify(v)
}

#[test]
fn takes_a_well_formed_record() {
    assert_eq!(
        parse_flow_record(&text(&rec("abcdef01"))).unwrap()["flow"]["id"],
        "abcdef01"
    );
}

#[test]
fn keeps_a_steps_session_and_harness_and_the_flows_request_which_a_restart_reads() {
    let mut r = rec("abcdef01");
    r["flow"]["request"] = json!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    r["flow"]["steps"] =
        json!([{ "name": "One", "status": "running", "session": "s1", "harness": "claude" }]);
    let back = parse_flow_record(&text(&r)).unwrap();
    assert_eq!(back["flow"]["request"], "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    assert_eq!(
        (
            back["flow"]["steps"][0]["session"].clone(),
            back["flow"]["steps"][0]["harness"].clone()
        ),
        (json!("s1"), json!("claude"))
    );
}

#[test]
fn keeps_a_card_flows_equip_and_refuses_a_record_whose_equip_is_malformed_since_its_steps_would_run_without_the_loadout()
 {
    let equip = json!({ "loadout": "quick", "model": "haiku", "effort": "low", "skills": ["a"], "mcp": ["probe"], "off": 2, "pluginsOff": ["p"] });
    let mut r = rec("abcdef01");
    r["flow"]["equip"] = equip.clone();
    assert_eq!(
        parse_flow_record(&text(&r)).unwrap()["flow"]["equip"],
        equip
    );
    let with = |field: &str, v: Value| {
        let mut e = equip.clone();
        e[field] = v;
        e
    };
    for bad in [
        with("mcp", json!("probe")),
        with("effort", json!("loud")),
        with("off", json!("2")),
        json!("quick"),
        Value::Null,
    ] {
        let mut r = rec("abcdef01");
        r["flow"]["equip"] = bad;
        assert_eq!(parse_flow_record(&text(&r)), None);
    }
}

#[test]
fn refuses() {
    let good = rec("abcdef01");
    let flow_with = |k: &str, v: Value| {
        let mut r = good.clone();
        r["flow"][k] = v;
        text(&r)
    };
    let without = |k: &str| {
        let mut r = good.clone();
        r.as_object_mut().unwrap().shift_remove(k);
        text(&r)
    };
    let step = |s: Value| flow_with("steps", json!([s]));
    let mut v2 = good.clone();
    v2["v"] = json!(2);
    let cases: Vec<(&str, String)> = vec![
        ("truncated JSON", text(&good)[..40].to_string()),
        ("another version", text(&v2)),
        ("an id that is no flow id", text(&rec("../../x"))),
        (
            "steps that do not match the workflow",
            flow_with("steps", json!([])),
        ),
        (
            "a current step out of range",
            flow_with("current", json!(3)),
        ),
        ("a step that is no object", flow_with("steps", json!(["x"]))),
        ("a step with no status", step(json!({ "name": "One" }))),
        ("a step with no name", step(json!({ "status": "gated" }))),
        (
            "a session that is no string",
            step(json!({ "name": "One", "status": "gated", "session": ["--x"] })),
        ),
        (
            "a session that reads as a flag",
            step(json!({ "name": "One", "status": "gated", "session": "--settings=x" })),
        ),
        (
            "a harness canopy does not know",
            step(json!({ "name": "One", "status": "gated", "harness": "x" })),
        ),
        (
            "a request of the wrong shape",
            flow_with("request", json!("../x")),
        ),
        ("no repo path", without("repoPath")),
        ("no launch root", without("root")),
    ];
    for (what, t) in cases {
        assert_eq!(parse_flow_record(&t), None, "refuses {what}");
    }
}

fn scratch(tag: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(&format!("canopy-flows-{tag}-"))
        .tempdir()
        .unwrap()
}

#[tokio::test]
async fn keeps_the_last_save_private_to_the_user_and_forgets_on_request() {
    use std::os::unix::fs::PermissionsExt;
    let d = scratch("save");
    let dir = d.path().to_string_lossy().into_owned();
    let files = FlowFiles::new(ROOT, &dir);
    let a = rec("abcdef01");
    files.save(&a);
    let mut second = a.clone();
    second["flow"]["note"] = json!("second");
    files.save(&second);
    files.idle().await;
    let path = join(&dir, "abcdef01.json");
    assert_eq!(
        parse_flow_record(&std::fs::read_to_string(&path).unwrap()).unwrap()["flow"]["note"],
        "second"
    );
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    files.save(&rec_in("abcdef01", "gated", "/some/other/root"));
    files.idle().await;
    assert_eq!(
        parse_flow_record(&std::fs::read_to_string(&path).unwrap()).unwrap()["root"],
        ROOT
    );
    files.forget("abcdef01");
    files.idle().await;
    assert!(!std::path::Path::new(&path).exists());
}

#[tokio::test]
async fn a_failed_write_does_not_lose_the_newer_save_queued_behind_it_and_idle_waits_for_it() {
    let d = scratch("fail");
    let dir = d.path().to_string_lossy().into_owned();
    // a folder where the temp file goes fails the first write; the failure's
    // log line clears it, so the newer save that queued meanwhile can land
    let blocker = join(&dir, "abcdef01.json.tmp");
    std::fs::create_dir_all(join(&blocker, "x")).unwrap();
    let logged: Arc<Mutex<Vec<String>>> = Arc::default();
    let (lg, bl) = (logged.clone(), blocker.clone());
    let files = FlowFiles::with_log(
        ROOT,
        &dir,
        Arc::new(move |line: &str| {
            lg.lock().unwrap().push(line.into());
            let _ = std::fs::remove_dir_all(&bl);
        }),
    );
    let a = rec("abcdef01");
    files.save(&a);
    let mut newer = a.clone();
    newer["flow"]["note"] = json!("newer");
    files.save(&newer);
    files.idle().await;
    assert_eq!(logged.lock().unwrap().len(), 1);
    let back = std::fs::read_to_string(join(&dir, "abcdef01.json"))
        .ok()
        .and_then(|t| parse_flow_record(&t));
    assert_eq!(
        back.map(|r| r["flow"]["note"].clone()),
        Some(json!("newer"))
    );
}

fn ids(records: &[Value]) -> Vec<String> {
    records
        .iter()
        .map(|r| r["flow"]["id"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn reads_every_good_record_and_skips_a_broken_one_or_one_under_the_wrong_name() {
    let d = scratch("load");
    let dir = d.path().to_string_lossy().into_owned();
    std::fs::write(join(&dir, "abcdef01.json"), text(&rec("abcdef01"))).unwrap();
    std::fs::write(
        join(&dir, "abcdef02.json"),
        text(&rec_in("abcdef02", "done", ROOT)),
    )
    .unwrap();
    std::fs::write(join(&dir, "abcdef03.json"), "{\"v\":1,\"flow\":").unwrap();
    std::fs::write(join(&dir, "abcdef04.json"), text(&rec("abcdef05"))).unwrap();
    std::fs::write(join(&dir, "notes.txt"), "not a record").unwrap();
    assert_eq!(
        ids(&load_flow_records(ROOT, &dir)),
        ["abcdef01", "abcdef02"]
    );
}

#[test]
fn a_record_written_for_another_launch_root_is_left_on_disk_as_it_is_and_not_loaded() {
    let d = scratch("root");
    let dir = d.path().to_string_lossy().into_owned();
    let theirs = text(&rec_in("abcdef02", "gated", "/another/root"));
    std::fs::write(join(&dir, "abcdef01.json"), text(&rec("abcdef01"))).unwrap();
    std::fs::write(join(&dir, "abcdef02.json"), &theirs).unwrap();
    assert_eq!(ids(&load_flow_records(ROOT, &dir)), ["abcdef01"]);
    assert_eq!(
        std::fs::read_to_string(join(&dir, "abcdef02.json")).unwrap(),
        theirs
    );
}

#[test]
fn a_missing_folder_is_no_records() {
    let d = scratch("none");
    assert!(load_flow_records(ROOT, &join(&d.path().to_string_lossy(), "nope")).is_empty());
}

#[test]
fn removes_a_stray_temp_file_a_crash_left_but_not_one_a_save_may_be_writing() {
    let d = scratch("tmp");
    let dir = d.path().to_string_lossy().into_owned();
    let old = join(&dir, "abcdef01.json.tmp");
    let fresh = join(&dir, "abcdef02.json.tmp");
    std::fs::write(&old, "half").unwrap();
    std::fs::write(&fresh, "half").unwrap();
    let past = std::time::SystemTime::now() - std::time::Duration::from_secs(120);
    std::fs::File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_modified(past)
        .unwrap();
    load_flow_records(ROOT, &dir);
    assert!(!std::path::Path::new(&old).exists());
    assert!(std::path::Path::new(&fresh).exists());
}

/// testdata/flows: the records the TypeScript engine wrote, by scenario.
pub(crate) fn testdata() -> String {
    join(env!("CARGO_MANIFEST_DIR"), "testdata/flows")
}

#[test]
fn every_record_the_typescript_wrote_reads_back_and_writes_back_byte_for_byte() {
    let dir = testdata();
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(join(&dir, "scenarios.json")).unwrap())
            .unwrap();
    let scenarios = manifest.as_object().unwrap();
    assert!(scenarios.len() >= 10, "{} scenarios", scenarios.len());
    for (id, name) in scenarios {
        let written = std::fs::read_to_string(join(&dir, &format!("{id}.json"))).unwrap();
        let rec =
            parse_flow_record(&written).unwrap_or_else(|| panic!("{name} does not read back"));
        assert_eq!(record_text(&rec, ROOT), written, "{name}");
    }
    // and the folder loads whole, in file order
    let loaded = load_flow_records(ROOT, &dir);
    let mut want: Vec<String> = scenarios.keys().cloned().collect();
    want.sort();
    assert_eq!(ids(&loaded), want);
}
