//! `src/core/landing.test.ts`, case by case, plus the words the CLI reads.

use super::*;
use crate::touch::touched_of;
use serde_json::json;

fn run(id: &str, over: Value) -> Value {
    let mut m = json!({
        "id": id, "runId": id, "repoId": "canopy", "repoPath": "/r/canopy",
        "branch": format!("run/x-{id}"), "target": "main", "base": "b0",
        "dir": format!("/w/canopy/{id}"), "note": format!("note {id}"),
        "verb": "Plan, then build", "harness": "claude", "state": "ready", "startedAt": 1,
    });
    if let (Some(o), Some(x)) = (m.as_object_mut(), over.as_object()) {
        for (k, v) in x {
            o.insert(k.clone(), v.clone());
        }
    }
    m
}

fn r(id: &str) -> Value {
    run(id, json!({}))
}

fn queued_in(ids: &[&str], repo: &str) -> Vec<Value> {
    let mut out = vec![];
    for (i, id) in ids.iter().enumerate() {
        out = enqueue(
            &out,
            &run(id, json!({ "repoId": repo })),
            100.0 + i as f64,
            None,
            &[],
        )
        .unwrap();
    }
    out
}

fn queued(ids: &[&str]) -> Vec<Value> {
    queued_in(ids, "canopy")
}

fn ids(list: &[&Value]) -> Vec<String> {
    list.iter().map(|e| field(e, "id")).collect()
}

fn st(e: &Value) -> String {
    field(e, "state")
}

fn conflict(files: &[&str]) -> LandEvent {
    LandEvent::Conflict(files.iter().map(|s| s.to_string()).collect())
}

fn rebased(setup: bool, first: Option<&str>, no_gates: bool) -> LandEvent {
    LandEvent::Rebased {
        setup,
        first: first.map(str::to_string),
        no_gates,
    }
}

fn red(gate: &str, output: &str) -> LandEvent {
    LandEvent::Red {
        gate: gate.into(),
        output: output.into(),
    }
}

/* ---------- enqueue ---------- */

#[test]
fn an_entry_is_marked_when_a_working_runs_set_holds_its_files_by_that_runs_name_through_to_the_fix_prompt()
 {
    let working = vec![touched_of(
        &json!({ "id": "w", "verb": "Plan, then build", "steps": [{ "id": "1", "at": 1, "kind": "tool", "tool": { "name": "Edit", "title": "", "status": "ok", "paths": ["src/a.ts", "docs/"] } }], "branch": { "name": "run/x-w", "target": "main", "base": "b0", "dir": "/w/w", "state": "working", "origin": "w" } }),
        None,
    )];
    let review = json!({ "verdict": "land", "files": [{ "path": "src/a.ts", "cls": "logic" }, { "path": "docs/x.md", "cls": "docs" }, { "path": "z.ts", "cls": "logic" }], "base": "b", "head": "h", "at": 1 });
    let e = enqueue(
        &[],
        &run("a", json!({ "review": review })),
        1.0,
        None,
        &working,
    )
    .unwrap()[0]
        .clone();
    assert_eq!(
        e["overlap"],
        json!({ "with": "run/x-w", "paths": ["docs/x.md", "src/a.ts"] })
    );
    let other = json!({ "verdict": "land", "files": [{ "path": "q.ts", "cls": "logic" }], "base": "b", "head": "h", "at": 1 });
    assert!(
        enqueue(
            &[],
            &run("b", json!({ "review": other })),
            1.0,
            None,
            &working
        )
        .unwrap()[0]
            .get("overlap")
            .is_none()
    );
    assert!(
        enqueue(
            &[],
            &run("w", json!({ "review": review })),
            1.0,
            None,
            &working
        )
        .unwrap()[0]
            .get("overlap")
            .is_none()
    );
    assert!(
        enqueue(&[], &r("c"), 1.0, None, &working).unwrap()[0]
            .get("overlap")
            .is_none()
    );
    let back = advance(
        &advance(&e, &LandEvent::Begin, 2.0),
        &conflict(&["src/a.ts"]),
        3.0,
    );
    assert_eq!(back["overlap"], e["overlap"]);
    assert!(
        fix_prompt(&back).contains(
            "canopy saw run/x-w editing these files while you worked: docs/x.md, src/a.ts."
        )
    );
    assert!(fix_prompt(&back).ends_with("Do not push."));
    let none = enqueue(&[], &r("empty"), 1.0, None, &[]).unwrap()[0].clone();
    let none_back = advance(
        &advance(&none, &LandEvent::Begin, 2.0),
        &conflict(&["x"]),
        3.0,
    );
    assert!(!fix_prompt(&none_back).contains("canopy saw"));
}

#[test]
fn a_recorded_overlap_carries_into_enqueue_and_a_sent_back_entry_keeps_its_older_overlap() {
    let review = json!({ "verdict": "land", "files": [{ "path": "notes.md", "cls": "logic" }], "base": "b", "head": "h", "at": 1 });
    let remembered = json!({ "with": "run/x-c", "paths": ["notes.md"] });
    let prior = enqueue(
        &[],
        &run("d", json!({ "review": review, "overlap": remembered })),
        1.0,
        None,
        &[],
    )
    .unwrap()[0]
        .clone();
    assert_eq!(prior["overlap"], remembered);
    assert!(
        fix_prompt(&advance(
            &advance(&prior, &LandEvent::Begin, 2.0),
            &conflict(&["notes.md"]),
            3.0
        ))
        .contains("canopy saw run/x-c editing these files while you worked: notes.md.")
    );
    let working = vec![touched_of(
        &json!({ "id": "live", "verb": "Ask", "steps": [{ "id": "1", "at": 1, "kind": "tool", "tool": { "name": "Edit", "title": "", "status": "ok", "paths": ["notes.md"] } }], "branch": { "name": "run/x-live", "target": "main", "base": "b", "dir": "/w/live", "state": "working", "origin": "live" } }),
        None,
    )];
    assert_eq!(
        enqueue(
            &[],
            &run("d", json!({ "review": review, "overlap": remembered })),
            4.0,
            None,
            &working
        )
        .unwrap()[0]["overlap"],
        json!({ "with": "run/x-live", "paths": ["notes.md"] })
    );
    let first = enqueue(
        &[],
        &run("e", json!({ "review": review })),
        5.0,
        None,
        &working,
    )
    .unwrap()[0]
        .clone();
    let sent = advance(
        &advance(&first, &LandEvent::Begin, 6.0),
        &conflict(&["notes.md"]),
        7.0,
    );
    assert_eq!(
        enqueue(
            &[sent],
            &run("e", json!({ "review": review })),
            8.0,
            None,
            &[]
        )
        .unwrap()[0]["overlap"],
        json!({ "with": "run/x-live", "paths": ["notes.md"] })
    );
}

#[test]
fn a_ready_run_joins_at_the_end() {
    let es = queued(&["a", "b"]);
    let got: Vec<(String, String, Value)> = es
        .iter()
        .map(|e| (field(e, "id"), st(e), e["queuedAt"].clone()))
        .collect();
    assert_eq!(
        got,
        vec![
            ("a".into(), "queued".into(), json!(100)),
            ("b".into(), "queued".into(), json!(101))
        ]
    );
    assert_eq!(field(next_entry(&es, "canopy").unwrap(), "id"), "a");
    // the record's keys in entryFor's order
    let keys: Vec<&String> = es[0].as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        [
            "id",
            "repoId",
            "repoPath",
            "branch",
            "target",
            "dir",
            "note",
            "state",
            "tries",
            "queuedAt",
            "updatedAt"
        ]
    );
}

#[test]
fn only_a_ready_run_and_not_twice() {
    let e = enqueue(
        &[],
        &run("a", json!({ "state": "uncommitted" })),
        1.0,
        None,
        &[],
    )
    .unwrap_err();
    assert_eq!(
        (e.status, e.message.as_str()),
        (409, "only a ready run lands; this one is uncommitted")
    );
    let es = queued(&["a"]);
    assert!(
        enqueue(&es, &r("a"), 2.0, None, &[])
            .unwrap_err()
            .message
            .contains("in the queue already")
    );
    let landed: Vec<Value> = es
        .iter()
        .map(|e| advance(e, &LandEvent::Landed("h".into()), 3.0))
        .collect();
    assert!(
        enqueue(&landed, &r("a"), 4.0, None, &[])
            .unwrap_err()
            .message
            .contains("landed already")
    );
}

#[test]
fn a_sent_back_entry_rejoins_at_the_end_its_reason_gone() {
    let mut es = queued(&["a", "b"]);
    es = es
        .iter()
        .map(|e| {
            if field(e, "id") == "a" {
                advance(
                    &advance(e, &LandEvent::Begin, 200.0),
                    &conflict(&["x.ts"]),
                    201.0,
                )
            } else {
                e.clone()
            }
        })
        .collect();
    assert!(sent_back(&es[0]));
    es = enqueue(&es, &r("a"), 300.0, None, &[]).unwrap();
    assert_eq!(ids(&queue_of(&es, "canopy")), ["b", "a"]);
    let a = es.iter().find(|e| field(e, "id") == "a").unwrap();
    assert!(a.get("reason").is_none());
    assert_eq!(a["tries"], json!(0));
}

/* ---------- advance ---------- */

fn e0() -> Value {
    queued(&["a"])[0].clone()
}

#[test]
fn rebase_gates_in_order_land() {
    let mut e = advance(&e0(), &LandEvent::Begin, 1.0);
    assert_eq!(st(&e), "rebasing");
    e = advance(&e, &rebased(false, Some("typecheck"), false), 2.0);
    assert_eq!(
        (st(&e), field(&e, "gate")),
        ("gate".into(), "typecheck".into())
    );
    e = advance(&e, &LandEvent::GateOk(Some("test".into())), 3.0);
    assert_eq!((st(&e), field(&e, "gate")), ("gate".into(), "test".into()));
    e = advance(&e, &LandEvent::GateOk(None), 4.0);
    assert_eq!((st(&e), e.get("gate")), ("landing".into(), None));
    e = advance(&e, &LandEvent::Landed("abc".into()), 5.0);
    assert_eq!(
        (st(&e), field(&e, "head"), e["landedAt"].clone()),
        ("landed".into(), "abc".into(), json!(5))
    );
    assert!(!in_queue(&e));
}

#[test]
fn setup_first_when_the_lockfile_moved() {
    let mut e = advance(
        &advance(&e0(), &LandEvent::Begin, 1.0),
        &rebased(true, Some("test"), false),
        2.0,
    );
    assert_eq!(st(&e), "setup");
    e = advance(&e, &LandEvent::SetUp(Some("test".into())), 3.0);
    assert_eq!((st(&e), field(&e, "gate")), ("gate".into(), "test".into()));
}

#[test]
fn no_gates_lands_and_says_so() {
    let e = advance(
        &advance(&e0(), &LandEvent::Begin, 1.0),
        &rebased(false, None, true),
        2.0,
    );
    assert_eq!(
        (st(&e), e["noGates"].clone()),
        ("landing".into(), json!(true))
    );
}

#[test]
fn a_red_gate_keeps_the_tail_of_its_output() {
    let out = format!("{}END", "x".repeat(TAIL_CHARS + 50));
    let e = advance(
        &advance(&e0(), &LandEvent::Begin, 1.0),
        &red("test", &out),
        2.0,
    );
    assert_eq!(st(&e), "red");
    assert_eq!(field(&e, "gate"), "test");
    assert_eq!(field(&e, "reason").len(), TAIL_CHARS);
    assert!(field(&e, "reason").ends_with("END"));
    assert!(sent_back(&e));
}

#[test]
fn main_moving_goes_back_to_the_rebase_then_sends_it_back_on_the_third() {
    let mut e = advance(&e0(), &LandEvent::Begin, 1.0);
    for i in 1..3 {
        e = advance(&e, &LandEvent::Moved, 2.0);
        assert_eq!((st(&e), e["tries"].clone()), ("rebasing".into(), json!(i)));
    }
    e = advance(&e, &LandEvent::Moved, 3.0);
    assert_eq!((st(&e), e["tries"].clone()), ("moved".into(), json!(3)));
    assert!(field(&e, "reason").contains("kept moving"));
    assert_eq!(
        field(&e, "reason"),
        "main kept moving while the gates ran (3 times)"
    );
}

#[test]
fn a_busy_main_checkout_waits_with_the_files() {
    let e = advance(
        &advance(&e0(), &LandEvent::Begin, 1.0),
        &LandEvent::Busy(vec!["a.ts".into(), "b.ts".into()]),
        2.0,
    );
    assert_eq!(
        (st(&e), field(&e, "reason"), e["files"].clone()),
        (
            "waiting".into(),
            "main checkout busy: a.ts, b.ts".into(),
            json!(["a.ts", "b.ts"])
        )
    );
    assert!(in_queue(&e));
}

/* ---------- the queue ---------- */

#[test]
fn waiting_entries_keep_their_place_but_are_passed_over_then_retried() {
    let mut es = queued(&["a", "b"]);
    es = es
        .iter()
        .map(|e| {
            if field(e, "id") == "a" {
                advance(e, &LandEvent::Busy(vec!["f".into()]), 5.0)
            } else {
                e.clone()
            }
        })
        .collect();
    assert_eq!(field(next_entry(&es, "canopy").unwrap(), "id"), "b");
    assert_eq!(ids(&queue_of(&es, "canopy")), ["a", "b"]);
    es = retry_waiting(&es, "canopy", 9.0);
    assert_eq!(field(next_entry(&es, "canopy").unwrap(), "id"), "a");
    assert!(es[0].get("reason").is_none());
}

#[test]
fn a_checkout_not_on_the_target_holds_every_queued_entry() {
    let mut all = queued(&["a", "b"]);
    all.extend(queued_in(&["c"], "other"));
    let es = hold_all(&all, "canopy", "checkout not on main", 5.0);
    let got: Vec<(String, String, String)> = es
        .iter()
        .map(|e| {
            (
                field(e, "id"),
                st(e),
                str_at(e, "reason").unwrap_or("").to_string(),
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            ("a".into(), "waiting".into(), "checkout not on main".into()),
            ("b".into(), "waiting".into(), "checkout not on main".into()),
            ("c".into(), "queued".into(), "".into()),
        ]
    );
    assert!(next_entry(&es, "canopy").is_none());
}

#[test]
fn a_restart_puts_a_mid_turn_entry_back_to_queued_sent_back_and_waiting_stay() {
    let es: Vec<Value> = queued(&["a", "b", "c"])
        .iter()
        .map(|e| match field(e, "id").as_str() {
            "a" => advance(
                &advance(e, &LandEvent::Begin, 1.0),
                &rebased(false, Some("test"), false),
                2.0,
            ),
            "b" => advance(e, &red("lint", "boom"), 2.0),
            _ => advance(e, &LandEvent::Busy(vec!["x".into()]), 2.0),
        })
        .collect();
    let back = restart_working(&es, 10.0);
    let got: Vec<(String, String)> = back.iter().map(|e| (field(e, "id"), st(e))).collect();
    assert_eq!(
        got,
        vec![
            ("a".into(), "queued".into()),
            ("b".into(), "red".into()),
            ("c".into(), "waiting".into())
        ]
    );
    assert!(back[0].get("gate").is_none());
}

#[test]
fn landed_entries_past_the_newest_ten_per_repo_go() {
    let mut es = vec![];
    for i in 0..12 {
        es = enqueue(&es, &r(&format!("r{i}")), i as f64, None, &[]).unwrap();
    }
    let es: Vec<Value> = es
        .iter()
        .enumerate()
        .map(|(i, e)| advance(e, &LandEvent::Landed("h".into()), 100.0 + i as f64))
        .collect();
    let kept = prune_landed(&es);
    assert_eq!(kept.len(), 10);
    assert!(
        !kept
            .iter()
            .any(|e| field(e, "id") == "r0" || field(e, "id") == "r1")
    );
}

/* ---------- followupRefusal ---------- */

fn entry_in(state: &str) -> Value {
    let mut e = entry_for(&r("f"), 1.0);
    e["state"] = json!(state);
    e
}

fn refusal(
    rec: Option<&Value>,
    entry: Option<&Value>,
    busy: bool,
    holds: FollowupHolds,
) -> Option<(u16, String)> {
    followup_refusal(rec, entry, busy, "f", holds)
}

const NO: FollowupHolds = FollowupHolds {
    pr: false,
    flow_stopped: false,
};

#[test]
fn no_record_is_a_404_naming_the_id() {
    assert_eq!(
        refusal(None, None, false, NO),
        Some((
            404,
            "canopy holds no branch f; it was dropped or never ran".into()
        ))
    );
}

#[test]
fn a_run_or_a_flow_working_on_the_branch_refuses_it() {
    assert_eq!(
        refusal(Some(&r("f")), None, true, NO),
        Some((
            409,
            "a run is working on this branch; say to it instead".into()
        ))
    );
}

#[test]
fn an_entry_in_the_queue_refuses_it_naming_the_state() {
    for s in [
        "queued",
        "waiting",
        "judge",
        "rebasing",
        "setup",
        "gate",
        "scenarios",
        "landing",
    ] {
        assert_eq!(
            refusal(Some(&r("f")), Some(&entry_in(s)), false, NO),
            Some((
                409,
                format!(
                    "it is in the landing queue ({s}); wait for it, or drop it from the queue first"
                )
            ))
        );
    }
}

#[test]
fn a_sent_back_entry_refuses_it_pointing_at_the_queues_fix() {
    for s in ["conflict", "red", "moved"] {
        assert_eq!(
            refusal(Some(&r("f")), Some(&entry_in(s)), false, NO),
            Some((
                409,
                format!("it was sent back ({s}); fix it from the landing queue instead")
            ))
        );
    }
}

#[test]
fn a_landed_entry_refuses_it() {
    assert_eq!(
        refusal(Some(&r("f")), Some(&entry_in("landed")), false, NO),
        Some((409, "it has landed".into()))
    );
}

#[test]
fn a_branch_outside_the_queue_ready_or_stopped_takes_a_follow_up() {
    assert_eq!(
        refusal(
            Some(&run("f", json!({ "state": "ready" }))),
            None,
            false,
            NO
        ),
        None
    );
    assert_eq!(
        refusal(
            Some(&run("f", json!({ "state": "stopped" }))),
            None,
            false,
            NO
        ),
        None
    );
}

#[test]
fn a_kept_flow_stopped_on_the_branch_refuses_it_pointing_at_its_pickup() {
    let holds = FollowupHolds {
        pr: false,
        flow_stopped: true,
    };
    assert_eq!(
        refusal(
            Some(&run("f", json!({ "state": "stopped" }))),
            None,
            false,
            holds
        ),
        Some((409, "its flow is stopped; pick the flow up instead".into()))
    );
}

#[test]
fn a_pull_request_the_pr_watch_holds_refuses_it_pointing_at_the_pr() {
    let holds = FollowupHolds {
        pr: true,
        flow_stopped: false,
    };
    assert_eq!(
        refusal(Some(&run("f", json!({ "pr": 7 }))), None, false, holds),
        Some((
            409,
            "it has an open pull request; comment on the PR and the PR watch fixes it".into()
        ))
    );
}

#[test]
fn a_writer_on_the_branch_is_named_first_ahead_of_its_flow_its_pr_or_its_entry() {
    let holds = FollowupHolds {
        pr: true,
        flow_stopped: true,
    };
    assert_eq!(
        refusal(Some(&r("f")), Some(&entry_in("red")), true, holds).map(|x| x.1),
        Some(BRANCH_BUSY.to_string())
    );
    assert_eq!(
        BRANCH_BUSY,
        "a run is working on this branch; say to it instead"
    );
}

#[test]
fn a_landing_entry_is_named_ahead_of_a_stopped_flow_whose_pickup_it_refuses_too() {
    let holds = FollowupHolds {
        pr: false,
        flow_stopped: true,
    };
    assert_eq!(
        refusal(Some(&r("f")), Some(&entry_in("red")), false, holds),
        Some((
            409,
            "it was sent back (red); fix it from the landing queue instead".into()
        ))
    );
    assert_eq!(
        refusal(Some(&r("f")), Some(&entry_in("rebasing")), false, holds)
            .map(|x| x.1)
            .as_deref(),
        Some("it is in the landing queue (rebasing); wait for it, or drop it from the queue first")
    );
    assert_eq!(
        refusal(Some(&r("f")), Some(&entry_in("landed")), false, holds)
            .map(|x| x.1)
            .as_deref(),
        Some("it has landed")
    );
    assert_eq!(
        entry_refusal(Some(&entry_in("red"))).as_deref(),
        Some("it was sent back (red); fix it from the landing queue instead")
    );
    assert_eq!(entry_refusal(None), None);
}

/* ---------- pickupRefusal ---------- */

#[test]
fn a_stopped_flows_branch_with_nothing_on_it_may_be_picked_up() {
    assert_eq!(pickup_refusal(None, false, false), None);
}

#[test]
fn a_pull_request_the_pr_watch_holds_refuses_the_pickup_in_a_follow_ups_words() {
    assert_eq!(pickup_refusal(None, false, true).as_deref(), Some(PR_HELD));
    assert_eq!(
        PR_HELD,
        "it has an open pull request; comment on the PR and the PR watch fixes it"
    );
    let holds = FollowupHolds {
        pr: true,
        flow_stopped: false,
    };
    assert_eq!(
        refusal(Some(&run("f", json!({ "pr": 7 }))), None, false, holds)
            .map(|x| x.1)
            .as_deref(),
        Some(PR_HELD)
    );
}

#[test]
fn a_writer_on_the_branch_comes_first_then_the_landing_entry_then_the_pr() {
    assert_eq!(
        pickup_refusal(Some(&entry_in("red")), true, true).as_deref(),
        Some(BRANCH_BUSY)
    );
    assert_eq!(
        pickup_refusal(Some(&entry_in("red")), false, true).as_deref(),
        Some("it was sent back (red); fix it from the landing queue instead")
    );
    assert_eq!(
        pickup_refusal(Some(&entry_in("landed")), false, false).as_deref(),
        Some("it has landed")
    );
}

/* ---------- words ---------- */

#[test]
fn states_as_a_list_shows_them() {
    let es = queued(&["a", "b"]);
    assert_eq!(land_word(&es[1], &es), "queued 2nd");
    assert_eq!(
        land_word(
            &advance(&es[0], &rebased(false, Some("test"), false), 1.0),
            &es
        ),
        "gate: test"
    );
    assert_eq!(
        land_word(&advance(&es[0], &red("lint", ""), 1.0), &es),
        "red: lint"
    );
}

#[test]
fn counts_for_the_chip() {
    let es: Vec<Value> = queued(&["a", "b", "c"])
        .iter()
        .map(|e| {
            if field(e, "id") == "c" {
                advance(e, &conflict(&["f"]), 1.0)
            } else {
                e.clone()
            }
        })
        .collect();
    assert_eq!(land_counts(&es, "canopy"), (2, 1));
    assert_eq!(land_counts(&es, "other"), (0, 0));
}

#[test]
fn a_fix_prompt_names_the_reason() {
    let e = queued(&["a"])[0].clone();
    assert!(fix_prompt(&advance(&e, &conflict(&["a.ts"]), 1.0)).contains("conflicts in a.ts"));
    assert!(fix_prompt(&advance(&e, &red("test", "1 fail"), 1.0)).contains("1 fail"));
    assert!(fix_prompt(&advance(&e, &red("test", "1 fail"), 1.0)).contains("Do not push."));
}

/* ---------- review rules in the queue ---------- */

fn review(verdict: &str, over: Value) -> Value {
    let mut m = json!({ "verdict": verdict, "files": [], "base": "b0", "head": "h1", "at": 1 });
    if let (Some(o), Some(x)) = (m.as_object_mut(), over.as_object()) {
        for (k, v) in x {
            o.insert(k.clone(), v.clone());
        }
    }
    m
}

fn sensitive(n: usize) -> Value {
    Value::Array(
        (0..n)
            .map(|i| json!({ "path": format!("s{i}"), "cls": "logic", "sensitive": "x" }))
            .collect(),
    )
}

fn flags(auto: bool, approved: Option<&str>) -> QueueFlags {
    QueueFlags {
        auto,
        approved: approved.map(str::to_string),
    }
}

#[test]
fn the_flags_ride_on_the_entry_through_its_turn_and_a_restart() {
    let e = enqueue(&[], &r("a"), 1.0, Some(&flags(true, Some("p1"))), &[]).unwrap()[0].clone();
    assert_eq!(
        (e["auto"].clone(), e["approved"].clone()),
        (json!(true), json!("p1"))
    );
    let mid = advance(
        &advance(&e, &LandEvent::Begin, 2.0),
        &rebased(false, Some("test"), false),
        3.0,
    );
    assert_eq!(
        (st(&mid), mid["auto"].clone(), mid["approved"].clone()),
        ("gate".into(), json!(true), json!("p1"))
    );
    let back = &restart_working(std::slice::from_ref(&mid), 4.0)[0];
    assert_eq!(
        (st(back), back["auto"].clone(), back["approved"].clone()),
        ("queued".into(), json!(true), json!("p1"))
    );
    // a sent-back entry rejoining keeps them unless new ones are given
    let sent = advance(&mid, &red("test", "x"), 5.0);
    let again = &enqueue(std::slice::from_ref(&sent), &r("a"), 6.0, None, &[]).unwrap()[0];
    assert_eq!(
        (again["auto"].clone(), again["approved"].clone()),
        (json!(true), json!("p1"))
    );
    assert!(
        enqueue(&[sent], &r("a"), 6.0, Some(&QueueFlags::default()), &[]).unwrap()[0]
            .get("auto")
            .is_none()
    );
    assert!(
        enqueue(&[], &r("b"), 1.0, None, &[]).unwrap()[0]
            .get("auto")
            .is_none()
    );
}

#[test]
fn unqueue_takes_an_entry_out() {
    let left = unqueue(&queued(&["a", "b"]), "a");
    assert_eq!(
        left.iter().map(|e| field(e, "id")).collect::<Vec<_>>(),
        ["b"]
    );
}

#[test]
fn a_fix_rejoins_on_its_own_only_when_its_sort_allows_it() {
    assert_eq!(
        rejoins(&review("auto", json!({})), &json!({ "auto": true })),
        Ok(())
    );
    assert_eq!(rejoins(&review("land", json!({})), &json!({})), Ok(()));
    assert!(
        rejoins(&review("land", json!({})), &json!({ "auto": true }))
            .unwrap_err()
            .contains("needs your land")
    );
    assert_eq!(
        rejoins(
            &review("approve", json!({ "sensitiveId": "p1" })),
            &json!({ "approved": "p1" })
        ),
        Ok(())
    );
    assert!(
        rejoins(
            &review("approve", json!({ "sensitiveId": "p2" })),
            &json!({ "approved": "p1" })
        )
        .unwrap_err()
        .contains("changed the sensitive files")
    );
    assert!(
        rejoins(
            &review("approve", json!({ "sensitiveId": "p1" })),
            &json!({})
        )
        .unwrap_err()
        .contains("touches sensitive files")
    );
}

#[test]
fn land_with_a_good_stale_and_missing_approval() {
    assert!(can_land(&review("auto", json!({})), None).is_ok());
    assert!(can_land(&review("land", json!({})), None).is_ok());
    let rv = review(
        "approve",
        json!({ "sensitiveId": "p1", "files": sensitive(2) }),
    );
    assert!(can_land(&rv, Some("p1")).is_ok());
    assert!(
        can_land(&rv, Some("p0"))
            .unwrap_err()
            .message
            .contains("the branch changed since you looked")
    );
    let e = can_land(&rv, None).unwrap_err();
    assert_eq!(
        e.message,
        "it needs your approval: 2 sensitive files; look at the files and approve"
    );
    assert_eq!(e.status, 409);
}

#[test]
fn the_words() {
    assert_eq!(review_word(&review("auto", json!({}))), "lands on its own");
    assert_eq!(review_word(&review("land", json!({}))), "needs your land");
    assert_eq!(
        review_word(&review("land", json!({ "why": "no gates to run" }))),
        "needs your land: no gates to run"
    );
    assert_eq!(
        review_word(&review("approve", json!({ "files": sensitive(1) }))),
        "needs your approval: 1 sensitive file"
    );
    assert_eq!(
        review_word(&review("approve", json!({ "files": sensitive(2) }))),
        "needs your approval: 2 sensitive files"
    );
    assert_eq!(
        review_word(&review(
            "approve",
            json!({ "why": "review.json is not JSON" })
        )),
        "needs your approval: review.json is not JSON"
    );
}

#[test]
fn notices_keep_the_newest_fifty() {
    let mut list: Vec<Value> = vec![];
    for i in 0..MAX_NOTICES + 5 {
        list = add_notice(
            &list,
            json!({ "id": format!("n{i}"), "entry": "a", "repoId": "canopy", "branch": "run/x", "note": "", "kind": "landed", "at": i }),
        );
    }
    assert_eq!(list.len(), MAX_NOTICES);
    assert_eq!(field(&list[0], "id"), format!("n{}", MAX_NOTICES + 4));
    let mut again = list[3].clone();
    again["at"] = json!(99);
    let id = field(&list[3], "id");
    assert_eq!(
        add_notice(&list, again)
            .iter()
            .filter(|x| field(x, "id") == id)
            .count(),
        1
    );
}

#[test]
fn land_all_takes_ready_runs_that_need_no_approval() {
    let runs = vec![
        run("a", json!({ "review": review("auto", json!({})) })),
        run("b", json!({ "review": review("land", json!({})) })),
        run("c", json!({ "review": review("approve", json!({})) })),
        r("d"),
        run("e", json!({ "state": "working" })),
        run("f", json!({ "repoId": "other" })),
        run("g", json!({ "review": review("auto", json!({})), "pr": 4 })),
    ];
    let (take, skip) = land_all_pick(&runs, &queued(&["d"]), "canopy");
    let names = |l: &[Value]| l.iter().map(|x| field(x, "id")).collect::<Vec<_>>();
    assert_eq!(
        (names(&take), names(&skip)),
        (vec!["a".to_string(), "b".into()], vec!["c".to_string()])
    );
}

/* ---------- scenarios ---------- */

#[test]
fn after_the_last_gate_the_entry_moves_through_the_scenarios_then_lands() {
    let mut e = advance(
        &enqueue(&[], &r("s1"), 1.0, None, &[]).unwrap()[0],
        &LandEvent::Begin,
        2.0,
    );
    e = advance(&e, &rebased(false, Some("test"), false), 3.0);
    e = advance(&e, &LandEvent::GateOk(None), 4.0);
    assert_eq!(st(&e), "landing");
    e = advance(&e, &LandEvent::Scenarios("checkout-flow".into()), 5.0);
    assert_eq!(
        (
            st(&e),
            field(&e, "gate"),
            land_word(&e, std::slice::from_ref(&e)),
            in_queue(&e)
        ),
        (
            "scenarios".into(),
            "checkout-flow".into(),
            "scenario: checkout-flow".into(),
            true
        )
    );
    e = advance(&e, &LandEvent::ScenarioOk(Some("refund".into())), 6.0);
    assert_eq!(
        (st(&e), field(&e, "gate")),
        ("scenarios".into(), "refund".into())
    );
    e = advance(&e, &LandEvent::ScenarioOk(None), 7.0);
    assert_eq!((st(&e), e.get("gate")), ("landing".into(), None));
}

#[test]
fn a_red_scenario_reads_as_one_apart_from_a_gate_of_the_same_name() {
    let base = advance(
        &advance(
            &enqueue(&[], &r("s2"), 1.0, None, &[]).unwrap()[0],
            &LandEvent::Begin,
            2.0,
        ),
        &LandEvent::Scenarios("test".into()),
        3.0,
    );
    let e = advance(
        &base,
        &red(
            &format!("{SCENARIO_GATE}test"),
            &format!("{}\n2 fail", "x".repeat(5000)),
        ),
        4.0,
    );
    assert_eq!(
        (
            st(&e),
            field(&e, "gate"),
            land_word(&e, std::slice::from_ref(&e)),
            scenario_of(str_at(&e, "gate"))
        ),
        (
            "red".into(),
            "scenario: test".into(),
            "red: scenario: test".into(),
            Some("test")
        )
    );
    assert_eq!(field(&e, "reason").len(), TAIL_CHARS);
    assert_eq!(scenario_of(Some("test")), None);
    let p = fix_prompt(&e);
    assert!(p.contains("scenario test failed after a rebase onto main"));
    assert!(p.contains("is not shown"));
    assert!(p.ends_with("2 fail\n\nRebase onto main, fix what the output shows, run the repo's checks, and commit. Do not push."));
    assert!(!p.contains("the test gate failed"));
}

#[test]
fn a_restart_puts_a_mid_scenarios_entry_back_in_the_queue() {
    let e = advance(
        &advance(
            &enqueue(&[], &r("s3"), 1.0, None, &[]).unwrap()[0],
            &LandEvent::Begin,
            2.0,
        ),
        &LandEvent::Scenarios("a".into()),
        3.0,
    );
    let back = restart_working(&[e], 9.0)[0].clone();
    assert_eq!(st(&back), "queued");
    assert!(back.get("gate").is_none());
}

/* ---------- judge scenarios plan 2 ---------- */

fn held(id: &str) -> Value {
    advance(
        &entry_for(&r(id), 1.0),
        &LandEvent::Unjudged {
            name: "refund".into(),
            why: "no gateway key".into(),
        },
        2.0,
    )
}

#[test]
fn a_judge_hold_survives_retries_and_restart_without_becoming_runnable() {
    let e = held("j");
    assert_eq!(
        (st(&e), field(&e, "gate"), field(&e, "reason")),
        (
            "judge".into(),
            "refund".into(),
            "scenario refund needs a judge: no gateway key".into()
        )
    );
    let one = std::slice::from_ref(&e);
    assert_eq!(
        (in_queue(&e), sent_back(&e), land_word(&e, one)),
        (true, false, "needs a judge".into())
    );
    assert_eq!(retry_waiting(one, "canopy", 3.0), one);
    assert_eq!(restart_working(one, 3.0), one);
    assert_eq!(hold_all(one, "canopy", "checkout busy", 3.0), one);
    assert!(next_entry(one, "canopy").is_none());
    assert_eq!(queue_of(one, "canopy"), vec![&e]);
    assert_eq!(land_counts(one, "canopy"), (1, 0));
}

#[test]
fn land_anyway_preserves_order_and_refuses_every_non_hold() {
    let a = entry_for(&r("a"), 0.0);
    let e = held("b");
    let out = land_anyway(&[a.clone(), e], "b", 9.0).unwrap();
    let b = out.iter().find(|x| field(x, "id") == "b").unwrap();
    assert_eq!(
        (
            st(b),
            b["skipJudge"].clone(),
            b["queuedAt"].clone(),
            b["updatedAt"].clone()
        ),
        ("queued".into(), json!(true), json!(1), json!(9))
    );
    assert!(b.get("reason").is_none());
    assert!(b.get("gate").is_none());
    assert_eq!(field(next_entry(&out, "canopy").unwrap(), "id"), "a");
    for s in [
        "queued",
        "rebasing",
        "setup",
        "gate",
        "scenarios",
        "landing",
        "landed",
        "waiting",
        "conflict",
        "red",
        "moved",
    ] {
        let mut x = a.clone();
        x["state"] = json!(s);
        assert_eq!(
            land_anyway(&[x], "a", 10.0).unwrap_err().message,
            "it is not held for a judge"
        );
    }
    let missing = land_anyway(&[], "missing", 10.0).unwrap_err();
    assert_eq!(
        (missing.message.as_str(), missing.status),
        ("no entry by that id", 404)
    );
}

#[test]
fn a_below_minimum_score_explains_both_failing_and_confident_judge_results() {
    let why = "the judge says what was observed only partly satisfies the story";
    assert_eq!(
        score_output(&[
            json!({ "name": "command", "kind": "command", "ok": false, "tail": "ignore" }),
            json!({ "name": "refund", "kind": "judge", "ok": false, "p": 0.3, "why": why, "tail": "observed no refund" }),
        ]),
        format!("scenario refund: {why}\nobserved no refund")
    );
    assert_eq!(
        score_output(&[
            json!({ "name": "mail", "kind": "judge", "ok": true, "p": 0.9, "tail": "sent" })
        ]),
        "scenario mail: satisfaction 0.90\nsent"
    );
    assert_eq!(
        score_output(&[
            json!({ "name": "missing", "kind": "judge", "ok": false, "unjudged": "no gateway key" })
        ]),
        "scenario missing: no gateway key"
    );
    assert_eq!(score_gate(2.0 / 3.0, 0.8), "satisfaction 0.67 < 0.8");
    let e = advance(
        &entry_for(&r("j"), 1.0),
        &red(&score_gate(0.5, 1.0), "scenario refund: partly\nno refund"),
        2.0,
    );
    assert_eq!(scenario_of(str_at(&e, "gate")), None);
    assert!(fix_prompt(&e).contains("holdout scenarios scored satisfaction 0.50 < 1"));
    assert!(fix_prompt(&e).contains("are not shown"));
    assert!(fix_prompt(&e).contains("scenario refund: partly\nno refund"));
    assert!(fix_prompt(&e).contains("Do not push."));
    let mut o = e.clone();
    o["overlap"] = json!({ "with": "other-branch", "paths": ["refund.ts"] });
    assert!(
        fix_prompt(&o)
            .contains("canopy saw other-branch editing these files while you worked: refund.ts")
    );
}

/* ---------- the words the CLI reads ---------- */

#[test]
fn a_queue_runs_in_the_order_entries_joined() {
    let entries = vec![
        json!({"id": "b", "repoId": "r", "state": "queued", "queuedAt": 2}),
        json!({"id": "a", "repoId": "r", "state": "gate", "gate": "test", "queuedAt": 1}),
        json!({"id": "c", "repoId": "r", "state": "red", "queuedAt": 0}),
        json!({"id": "d", "repoId": "s", "state": "queued", "queuedAt": 0}),
    ];
    assert_eq!(ids(&queue_of(&entries, "r")), ["a", "b"]);
    assert_eq!(land_word(&entries[0], &entries), "queued 2nd");
    assert_eq!(land_word(&entries[1], &entries), "gate: test");
    assert_eq!(land_word(&entries[2], &entries), "red: gate");
    assert!(sent_back(&entries[2]));
    assert!(!in_queue(&entries[2]));
    assert!(stopped_whole(
        &json!({"state": "stopped", "whole": {"ok": true}})
    ));
    assert!(!stopped_whole(&json!({"state": "stopped"})));
}
