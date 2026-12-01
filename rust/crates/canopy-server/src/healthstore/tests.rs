//! server/healthstore.test.ts, case by case.

use super::*;
use crate::health::{CheckDef, HealthHub, HubDeps};
use canopy_core::health::{HealMode, HealthScope, ProbeResult};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

fn ev(at: f64, state: HealthState, why: Option<&str>) -> HealthEvent {
    HealthEvent {
        at,
        state,
        why: why.map(String::from),
    }
}

fn scratch() -> (tempfile::TempDir, String) {
    let d = tempfile::tempdir().expect("a scratch folder");
    let file = d
        .path()
        .join("config/health-history.json")
        .to_string_lossy()
        .into_owned();
    (d, file)
}

fn check(id: &str, history: Vec<HealthEvent>, last_ok: Option<f64>) -> HealthCheck {
    HealthCheck {
        id: id.into(),
        label: id.into(),
        scope: HealthScope::Canopy,
        heal: HealMode::None,
        button: false,
        state: history.last().map_or(HealthState::Unknown, |e| e.state),
        why: None,
        since: history.last().map_or(0.0, |e| e.at),
        last_ok,
        fails: 0,
        next_heal: None,
        history,
        detail: None,
    }
}

fn store(file: &str) -> HealthRecords {
    HealthRecords::new(file, Arc::new(|| canopy_core::types::now_ms() as f64))
}

fn get(records: &[(String, HealthRecord)], id: &str) -> Option<HealthRecord> {
    records
        .iter()
        .find(|(k, _)| k == id)
        .map(|(_, r)| r.clone())
}

#[test]
fn junk_reads_as_nothing_kept() {
    assert!(parse_records("not json").is_empty());
    assert!(parse_records("[]").is_empty());
    assert!(parse_records(r#"{"checks":{"a":{"history":"x"}}}"#).is_empty());
}

#[test]
fn a_bad_event_is_left_out_the_rest_sorted_and_cut_to_the_cap() {
    let raw = json!({ "checks": { "a": { "lastOk": 30, "history": [
        { "at": 30, "state": "ok", "why": null },
        { "at": "x", "state": "ok", "why": null },
        { "at": 10, "state": "down", "why": "w" },
        { "at": 20, "state": "lost", "why": null },
        { "at": 25, "state": "ok", "why": 4 }
    ] } } });
    assert_eq!(
        get(&parse_records(&raw.to_string()), "a"),
        Some(HealthRecord {
            last_ok: Some(30.0),
            history: vec![
                ev(10.0, HealthState::Down, Some("w")),
                ev(30.0, HealthState::Ok, None)
            ]
        })
    );
    let long: Vec<Value> = (0..HISTORY_MAX + 3)
        .map(|i| json!({ "at": i, "state": if i % 2 == 1 { "ok" } else { "down" }, "why": null }))
        .collect();
    let raw = json!({ "checks": { "a": { "lastOk": null, "history": long } } });
    assert_eq!(
        get(&parse_records(&raw.to_string()), "a").map(|r| r.history.len()),
        Some(HISTORY_MAX)
    );
}

#[tokio::test]
async fn a_save_comes_back_in_a_new_store_the_file_0600() {
    let (_d, file) = scratch();
    store(&file)
        .save(&[check(
            "a",
            vec![ev(10.0, HealthState::Ok, None)],
            Some(10.0),
        )])
        .await;
    let mode = std::fs::metadata(&file).map(|m| m.permissions().mode() & 0o777);
    assert_eq!(mode.ok(), Some(0o600));
    assert_eq!(
        store(&file).restore("a"),
        Some(HealthRecord {
            last_ok: Some(10.0),
            history: vec![ev(10.0, HealthState::Ok, None)]
        })
    );
    assert_eq!(
        std::fs::read_to_string(&file).unwrap_or_default(),
        "{\"checks\":{\"a\":{\"lastOk\":10,\"history\":[{\"at\":10,\"state\":\"ok\",\"why\":null}]}}}\n"
    );
}

#[tokio::test]
async fn nothing_is_written_while_every_record_stays_the_same() {
    let (_d, file) = scratch();
    let s = store(&file);
    s.save(&[check("a", vec![ev(10.0, HealthState::Ok, None)], None)])
        .await;
    let _ = std::fs::remove_file(&file);
    // a new detail or why changes the broadcast, not the record
    let mut detailed = check("a", vec![ev(10.0, HealthState::Ok, None)], None);
    detailed.detail = Some("in 42ms".into());
    s.save(&[detailed]).await;
    assert!(!Path::new(&file).exists());
    s.save(&[check(
        "a",
        vec![
            ev(10.0, HealthState::Ok, None),
            ev(20.0, HealthState::Down, Some("x")),
        ],
        None,
    )])
    .await;
    assert!(Path::new(&file).exists());
}

#[tokio::test]
async fn a_check_with_no_record_yet_writes_none() {
    let (_d, file) = scratch();
    store(&file).save(&[check("a", vec![], None)]).await;
    assert_eq!(
        std::fs::read_to_string(&file).unwrap_or_default(),
        "{\"checks\":{}}\n"
    );
}

#[tokio::test]
async fn a_check_not_added_yet_keeps_its_record_until_the_hub_settles_then_goes() {
    let (_d, file) = scratch();
    store(&file)
        .save(&[
            check("a", vec![ev(1.0, HealthState::Ok, None)], None),
            check("b", vec![ev(2.0, HealthState::Down, Some("w"))], None),
        ])
        .await;
    let now = Arc::new(std::sync::Mutex::new(1_000_000.0));
    let n = now.clone();
    let s = HealthRecords::new(
        &file,
        Arc::new(move || *n.lock().unwrap_or_else(|e| e.into_inner())),
    );
    s.save(&[check(
        "a",
        vec![
            ev(1.0, HealthState::Ok, None),
            ev(3.0, HealthState::Down, Some("x")),
        ],
        None,
    )])
    .await;
    assert_eq!(
        store(&file).restore("b").map(|r| r.history),
        Some(vec![ev(2.0, HealthState::Down, Some("w"))])
    );
    *now.lock().unwrap_or_else(|e| e.into_inner()) += SETTLE;
    s.save(&[check(
        "a",
        vec![
            ev(1.0, HealthState::Ok, None),
            ev(3.0, HealthState::Down, Some("x")),
            ev(4.0, HealthState::Ok, None),
        ],
        None,
    )])
    .await;
    assert_eq!(store(&file).restore("b"), None);
}

fn hub(records: Option<Arc<HealthRecords>>) -> Arc<HealthHub> {
    let (tx, _) = tokio::sync::broadcast::channel(16);
    HealthHub::new(HubDeps {
        debounce: Duration::from_millis(5),
        ..HubDeps::new(tx, records)
    })
}

fn def(id: &str) -> CheckDef {
    CheckDef::fed(id, id, HealthScope::Canopy, HealMode::None)
}

#[tokio::test]
async fn a_repos_check_added_after_the_first_write_still_gets_its_record_back() {
    let (_d, file) = scratch();
    store(&file)
        .save(&[
            check("canopy:a", vec![ev(1.0, HealthState::Ok, None)], None),
            check(
                "repo:b",
                vec![ev(2.0, HealthState::Down, Some("refused"))],
                Some(1.0),
            ),
        ])
        .await;
    let h = hub(Some(Arc::new(store(&file))));
    h.add(def("canopy:a"));
    h.report(
        "canopy:a",
        ProbeResult::Down {
            why: "gone".into(),
            detail: None,
        },
    );
    tokio::time::sleep(Duration::from_millis(30)).await;
    // the scan brings the repo's check only now
    h.add(def("repo:b"));
    let b = h.get("repo:b").expect("the check");
    assert_eq!(b.state, HealthState::Unknown);
    assert_eq!(b.last_ok, Some(1.0));
    assert_eq!(b.history, vec![ev(2.0, HealthState::Down, Some("refused"))]);
    h.report(
        "repo:b",
        ProbeResult::Down {
            why: "refused".into(),
            detail: None,
        },
    );
    assert_eq!(h.get("repo:b").map(|c| c.since), Some(2.0));
    assert_eq!(h.get("repo:b").map(|c| c.history.len()), Some(1));
    h.stop();
}

#[tokio::test]
async fn changes_before_a_stop_are_there_after_a_start() {
    let (_d, file) = scratch();
    let first = hub(Some(Arc::new(store(&file))));
    first.add(def("canopy:a"));
    first.report("canopy:a", ProbeResult::Ok { detail: None });
    first.report(
        "canopy:a",
        ProbeResult::Down {
            why: "refused".into(),
            detail: None,
        },
    );
    // The TypeScript test sleeps 30 ms for the write; on a busy machine it
    // has taken longer, so wait until the file holds the second event.
    for _ in 0..2000 {
        if std::fs::read_to_string(&file).is_ok_and(|t| t.contains("refused")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    first.stop();
    let second = hub(Some(Arc::new(store(&file))));
    second.add(def("canopy:a"));
    let states = |h: &HealthHub| -> Vec<HealthState> {
        h.get("canopy:a")
            .map(|c| c.history.iter().map(|e| e.state).collect())
            .unwrap_or_default()
    };
    assert_eq!(states(&second), [HealthState::Ok, HealthState::Down]);
    second.report("canopy:a", ProbeResult::Ok { detail: None });
    assert_eq!(
        states(&second),
        [HealthState::Ok, HealthState::Down, HealthState::Ok]
    );
    second.stop();
}

#[tokio::test]
async fn a_hub_with_no_store_keeps_nothing_and_writes_nothing() {
    let (_d, file) = scratch();
    let h = hub(None);
    h.add(def("canopy:a"));
    h.report("canopy:a", ProbeResult::Ok { detail: None });
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(!Path::new(&file).exists());
    h.stop();
}
