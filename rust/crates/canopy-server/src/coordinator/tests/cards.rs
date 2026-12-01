//! `describe("the tasks route")`, `describe("start these")` and
//! `describe("settle notes")`.

use super::*;

fn states(cards: &[Value]) -> Vec<String> {
    cards.iter().map(|t| state_of(t).to_string()).collect()
}

/// the second line of each note said: the card it is about
fn about(said: &[Value]) -> Vec<String> {
    said.iter()
        .map(|n| {
            s(n, "text")
                .unwrap_or("")
                .split('\n')
                .nth(1)
                .unwrap_or("")
                .to_string()
        })
        .collect()
}

fn text(said: &[Value], at: usize) -> String {
    said.get(at)
        .and_then(|n| s(n, "text"))
        .unwrap_or("")
        .to_string()
}

/* ---------- the tasks route ---------- */

#[tokio::test]
async fn edits_a_proposed_card_under_the_plans_limits_and_removes_one() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two" }))] }),
    )
    .await;
    let edited = fx
        .post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t1", "title": "fix the signup", "action": "ask" }),
        )
        .await;
    assert_eq!(edited.0, 200);
    assert_eq!(
        edited.1["task"],
        json!({ "id": "t1", "title": "fix the signup", "repo": "web", "note": "the login form drops the email", "action": "ask", "state": "proposed" })
    );
    assert_eq!(
        fx.post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t1", "repo": "nowhere" })
        )
        .await,
        (
            400,
            json!({ "error": "t1.repo: no repo nowhere on this backend" })
        )
    );
    assert_eq!(
        fx.post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t1", "remove": true })
        )
        .await,
        (200, json!({ "ok": true, "removed": "t1" }))
    );
    assert_eq!(ids(&fx.cards()), ["t2"]);
    // a removed card's number is not given out again
    let more = fx
        .post(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({}))] }),
        )
        .await;
    assert_eq!(ids(more.1["added"].as_array().unwrap()), ["t3"]);
    assert_eq!(
        fx.post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t9", "title": "x" })
        )
        .await,
        (404, json!({ "error": "no card t9" }))
    );
}

#[tokio::test]
async fn refuses_to_edit_or_remove_a_card_that_has_started() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({}))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    assert_eq!(so(fx.card("t1")).0, "running");
    assert_eq!(
        fx.post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t1", "title": "other" })
        )
        .await,
        (
            409,
            json!({ "error": "t1 is running; only a proposed or queued card changes" })
        )
    );
    assert_eq!(
        fx.post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t1", "remove": true })
        )
        .await
        .0,
        409
    );
}

#[tokio::test]
async fn a_coordinators_token_neither_edits_nor_starts_cards() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({}))] }),
    )
    .await;
    let own = coord_caller(Some("co1"));
    assert_eq!(
        fx.post_as(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t1", "title": "x" }),
            Some(&own)
        )
        .await
        .0,
        403
    );
    assert_eq!(
        fx.post_as(&h, "start", json!({ "run": "co1" }), Some(&own))
            .await
            .0,
        403
    );
    assert_eq!(so(fx.card("t1")).0, "proposed");
}

/* ---------- start these ---------- */

#[tokio::test]
async fn starts_3_of_5_as_children_of_the_coordinator_and_queues_2() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.plan_five(&h).await;
    let res = fx.post(&h, "start", json!({ "run": "co1" })).await;
    assert_eq!(res.0, 200);
    assert_eq!(
        states(&fx.cards()),
        ["running", "running", "running", "queued", "queued"]
    );
    assert_eq!(
        Value::Array(fx.started()),
        json!([{ "coord": "co1", "task": "t1" }, { "coord": "co1", "task": "t2" }, { "coord": "co1", "task": "t3" }])
    );
    assert_eq!(fx.child("t1")["parent"], json!("co1"));
    assert_eq!(res.1["tasks"].as_array().unwrap().len(), 5);
    assert_eq!(
        fx.post(&h, "start", json!({ "run": "co1" })).await,
        (409, json!({ "error": "no proposed cards to start" }))
    );
}

#[tokio::test]
async fn a_child_settling_starts_the_next_card_and_queues_a_note() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.plan_five(&h).await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    fx.end(
        &h,
        "t2",
        How {
            status: Some("failed"),
            ..How::default()
        },
    );
    h.idle().await;
    assert_eq!(so(fx.card("t2")), ("failed".into(), Some("failed".into())));
    assert_eq!(so(fx.card("t4")).0, "running");
    assert_eq!(so(fx.card("t5")).0, "queued");
    assert!(fx.said().is_empty());
    fx.go_idle(&h, "co1");
    h.idle().await;
    let said = fx.said();
    assert_eq!(said.len(), 1);
    assert!(text(&said, 0).contains("canopy: a task you started has settled"));
    assert!(text(&said, 0).contains("task t2: fix the login (repo api)"));
    assert!(text(&said, 0).contains("outcome: failed"));
}

#[tokio::test]
async fn a_child_that_ended_waiting_on_the_landing_queue_frees_its_slot() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.plan_five(&h).await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    fx.set_branch("c1", facts(json!({ "verdict": "auto" })));
    fx.end(&h, "t1", How::default());
    h.idle().await;
    assert_eq!(so(fx.card("t1")).0, "running");
    assert_eq!(so(fx.card("t4")).0, "running");
}

#[tokio::test]
async fn a_card_whose_repo_is_full_waits_with_the_reason_and_starts_once_a_slot_frees() {
    let fx = Fx::new();
    lock(&fx.full).insert("web".into());
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "repo": "api" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    assert_eq!(
        so(fx.card("t1")),
        (
            "queued".into(),
            Some("waiting for a branch slot in web".into())
        )
    );
    assert_eq!(so(fx.card("t2")).0, "running");
    // a run of anyone's ending in web frees the slot
    lock(&fx.full).remove("web");
    let mut other = fx.coordinator(json!({ "id": "other", "action": "ask" }));
    other["status"] = json!("done");
    h.on_run(&other);
    h.idle().await;
    assert_eq!(so(fx.card("t1")), ("running".into(), None));
}

#[tokio::test]
async fn a_start_that_finds_the_repo_busy_leaves_the_card_queued() {
    let fx = Fx::new();
    lock(&fx.busy).insert("web".into());
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({}))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    assert_eq!(
        so(fx.card("t1")),
        (
            "queued".into(),
            Some("waiting for a branch slot in web".into())
        )
    );
}

#[tokio::test]
async fn a_failed_start_marks_the_card_failed_with_the_error_and_queues_a_note() {
    let fx = Fx::new();
    let why = "api has no main or master branch to cut a run's branch from";
    lock(&fx.refuse).insert("api".into(), why.into());
    fx.coordinator(json!({ "status": "idle" }));
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "repo": "api" })), task(json!({}))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(so(fx.card("t1")), ("failed".into(), Some(why.into())));
    assert_eq!(so(fx.card("t2")).0, "running");
    let said = fx.said();
    assert_eq!(said.len(), 1);
    assert!(text(&said, 0).contains("canopy: a task you started could not start"));
    assert!(text(&said, 0).contains("task t1: fix the login (repo api)"));
}

/* ---------- settle notes ---------- */

#[tokio::test]
async fn wait_for_the_coordinator_to_go_idle_and_go_one_per_idle_turn_in_order() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.plan_five(&h).await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    {
        let _turn = h.turn();
        fx.end(
            &h,
            "t1",
            How {
                status: Some("failed"),
                ..How::default()
            },
        );
        fx.end(
            &h,
            "t3",
            How {
                status: Some("stopped"),
                ..How::default()
            },
        );
    }
    h.idle().await;
    assert!(fx.said().is_empty());
    fx.go_idle(&h, "co1");
    h.idle().await;
    assert_eq!(about(&fx.said()), ["task t1: fix the login (repo web)"]);
    assert_eq!(fx.run("co1").unwrap()["status"], json!("working"));
    fx.go_idle(&h, "co1");
    h.idle().await;
    assert_eq!(
        about(&fx.said()),
        [
            "task t1: fix the login (repo web)",
            "task t3: three (repo web)"
        ]
    );
    fx.go_idle(&h, "co1");
    h.idle().await;
    assert_eq!(fx.said().len(), 2);
}

#[tokio::test]
async fn a_ready_child_waits_for_the_landing_queues_word_then_says_landed() {
    let fx = Fx::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({}))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    {
        let _turn = h.turn();
        fx.set_branch("c1", facts(json!({ "verdict": "auto" })));
        fx.end(
            &h,
            "t1",
            How {
                result: Some("Fixed it."),
                ..How::default()
            },
        );
    }
    h.idle().await;
    assert_eq!(so(fx.card("t1")).0, "running");
    let gate = fx.entry("t1", "gate");
    fx.set_branch(
        "c1",
        facts(json!({ "verdict": "auto", "entry": gate, "entries": [gate] })),
    );
    h.recheck();
    h.idle().await;
    assert_eq!(so(fx.card("t1")).0, "running");
    let landed = fx.entry("t1", "landed");
    fx.set_branch(
        "c1",
        facts(json!({ "verdict": "auto", "entry": landed, "entries": [landed] })),
    );
    h.recheck();
    h.idle().await;
    assert_eq!(so(fx.card("t1")), ("done".into(), Some("landed".into())));
    let said = fx.said();
    assert!(text(&said, 0).contains("outcome: landed"));
    assert!(text(&said, 0).contains("branch: run/x-c1, landed"));
}

#[tokio::test]
async fn a_card_carries_its_childs_item_and_notes_how_it_settled() {
    let fx = Fx::new();
    let notes: Arc<Mutex<Vec<String>>> = Arc::default();
    fx.coordinator(json!({ "status": "idle" }));
    let kept = notes.clone();
    let h = hub(
        &fx,
        Over {
            work_note: Some(Arc::new(move |_, id, t| {
                lock(&kept).push(format!("{id} {t}"))
            })),
            ..Over::default()
        },
    );
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({}))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    assert_eq!(fx.card("t1").unwrap()["work"], json!("w-test2345"));
    fx.set_branch("c1", facts(json!({ "verdict": "auto" })));
    fx.end(
        &h,
        "t1",
        How {
            result: Some("Fixed it."),
            ..How::default()
        },
    );
    h.idle().await;
    let landed = fx.entry("t1", "landed");
    fx.set_branch(
        "c1",
        facts(json!({ "verdict": "auto", "entry": landed, "entries": [landed] })),
    );
    h.recheck();
    h.idle().await;
    let card = fx.card("t1");
    assert_eq!(card.as_ref().unwrap()["work"], json!("w-test2345"));
    assert_eq!(so(card), ("done".into(), Some("landed".into())));
    assert_eq!(*lock(&notes), ["w-test2345 card t1 settled: landed"]);
}

#[tokio::test]
async fn a_sent_back_child_a_pr_and_a_branch_left_to_eric_each_settle_it() {
    let fx = Fx::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two" })), task(json!({ "title": "three" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    {
        let _turn = h.turn();
        let red = fx.entry("t1", "red");
        fx.set_branch(
            "c1",
            facts(json!({ "verdict": "auto", "entry": red, "entries": [red] })),
        );
        fx.set_branch(
            "c2",
            facts(json!({ "openPr": true, "prUrl": "https://github.com/x/web/pull/7" })),
        );
        fx.set_branch("c3", facts(json!({ "verdict": "approve" })));
        fx.end(&h, "t1", How::default());
        fx.end(&h, "t2", How::default());
        fx.end(&h, "t3", How::default());
    }
    h.idle().await;
    let got: Vec<(String, Option<String>)> = fx.cards().into_iter().map(|t| so(Some(t))).collect();
    assert_eq!(
        got,
        [
            ("failed".to_string(), Some("sent back".to_string())),
            ("done".to_string(), Some("PR opened".to_string())),
            ("done".to_string(), Some("ready".to_string())),
        ]
    );
}

#[tokio::test]
async fn a_ready_child_the_queue_never_took_settles_ready_once_overdue() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({}))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    fx.end(&h, "t1", How::default());
    h.idle().await;
    assert_eq!(so(fx.card("t1")).0, "running");
    fx.set_clock(fx.clock() + 1000.0);
    h.recheck();
    assert_eq!(so(fx.card("t1")), ("done".into(), Some("ready".into())));
}

#[tokio::test]
async fn a_child_still_in_the_queue_past_the_wait_sets_no_timer_and_waits_on_the_queues_own_word() {
    let fx = Fx::new();
    let looks = Arc::new(AtomicUsize::new(0));
    let counted = looks.clone();
    let h = hub(
        &fx,
        Over {
            landing: Some(Arc::new(move |ctx, run| {
                counted.fetch_add(1, Ordering::SeqCst);
                lock(&ctx.fx.branches)
                    .get(id_of(run))
                    .cloned()
                    .unwrap_or_default()
            })),
            // the wait has passed the moment the child ends
            ready_wait: Some(0.0),
            ..Over::default()
        },
    );
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({}))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    let queued = fx.entry("t1", "queued");
    fx.set_branch(
        "c1",
        facts(json!({ "verdict": "auto", "entry": queued, "entries": [queued] })),
    );
    fx.end(&h, "t1", How::default());
    h.idle().await;
    let after = looks.load(Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(looks.load(Ordering::SeqCst), after);
    assert_eq!(h.waiting(), 0);
    assert_eq!(so(fx.card("t1")).0, "running");
    let landed = fx.entry("t1", "landed");
    fx.set_branch(
        "c1",
        facts(json!({ "verdict": "auto", "entry": landed, "entries": [landed] })),
    );
    h.recheck();
    assert_eq!(so(fx.card("t1")), ("done".into(), Some("landed".into())));
}

#[tokio::test]
async fn a_coordinator_ending_clears_the_timers_its_childrens_cards_waited_on() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({}))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    fx.end(&h, "t1", How::default());
    h.idle().await;
    assert_eq!(h.waiting(), 1);
    let co = fx.edit_run("co1", |co| co["status"] = json!("stopped"));
    h.on_run(&co);
    assert_eq!(h.waiting(), 0);
}
