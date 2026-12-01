//! `describe("after waits for landed")` and `describe("a card follows its
//! branch")`.

use super::*;

/// `Date.UTC(2026, 9, 26, 12)`
const NOON: f64 = 1_793_016_000_000.0;
const LIMIT: &str = "You've hit your limit · resets 3pm";

fn states(cards: &[Value]) -> Vec<String> {
    cards.iter().map(|t| state_of(t).to_string()).collect()
}

/// a card's named fields, as `toMatchObject` reads them; one it lacks is left out
fn fields(card: Option<Value>, names: &[&str]) -> Value {
    let card = card.expect("the card");
    let mut got = Map::new();
    for name in names {
        if let Some(v) = card.get(*name) {
            got.insert((*name).to_string(), v.clone());
        }
    }
    Value::Object(got)
}

/// the cards started so far, in order
fn started_cards(fx: &Fx) -> Vec<String> {
    fx.started()
        .iter()
        .map(|x| s(x, "task").unwrap_or("").to_string())
        .collect()
}

/// `hearAll()`: every note said so far, after the coordinator went idle as
/// often as it takes
async fn hear_all(fx: &Fx, h: &CoordinatorHub) -> Vec<String> {
    for _ in 0..10 {
        h.idle().await;
        fx.go_idle(h, "co1");
    }
    h.idle().await;
    fx.said()
        .iter()
        .map(|n| s(n, "text").unwrap_or("").to_string())
        .collect()
}

/// how many of the notes heard are `note`, word for word
fn count(heard: &[String], note: &str) -> usize {
    heard.iter().filter(|t| t.as_str() == note).count()
}

/// `onBranch()`: a later run on a card's branch (a fix, a follow-up, a
/// resume) that names the coordinator, as the runner tells everyone of it
fn on_branch(fx: &Fx, h: &CoordinatorHub, task_id: &str, over: Value) -> Value {
    let was = fx.child(task_id);
    let mut branch = match was.get("branch") {
        Some(b) if b.is_object() => b.clone(),
        _ => json!({}),
    };
    branch["state"] = json!("working");
    let mut r = json!({ "id": format!("f{}", fx.next_n()), "repoId": was["repoId"], "action": "ask", "status": "working", "startedAt": fx.clock(), "steps": [], "note": "fix it", "parent": "co1", "branch": branch });
    merge(&mut r, &over);
    fx.set_run(r.clone());
    h.on_run(&r);
    r
}

/// `settleNotes()`
fn settle_notes(texts: &[String]) -> Vec<String> {
    texts
        .iter()
        .filter(|t| t.starts_with("canopy: a task you started has settled"))
        .cloned()
        .collect()
}

/// the run `id` ends at the plan's usage limit, as the runner tells everyone of it
fn limit(fx: &Fx, h: &CoordinatorHub, id: &str) {
    let clock = fx.clock();
    let r = fx.edit_run(id, |r| {
        r["status"] = json!("limited");
        r["endedAt"] = json!(clock);
        r["error"] = json!(LIMIT);
        r["limited"] = json!({ "at": clock, "text": LIMIT });
    });
    h.on_run(&r);
}

/* ---------- after waits for landed ---------- */

#[tokio::test]
async fn a_card_after_another_waits_and_starts_once_that_card_lands_through_the_queue() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two", "after": ["t1"] }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    assert_eq!(
        so(fx.card("t2")),
        ("queued".into(), Some("waits for t1".into()))
    );
    fx.set_branch("c1", facts(json!({ "verdict": "auto" })));
    fx.end(&h, "t1", How::default());
    h.idle().await;
    assert_eq!(so(fx.card("t1")).0, "running");
    assert_eq!(so(fx.card("t2")).0, "queued");
    let landed = fx.entry("t1", "landed");
    fx.set_branch(
        "c1",
        facts(json!({ "verdict": "auto", "entry": landed, "entries": [landed] })),
    );
    h.recheck();
    h.idle().await;
    assert_eq!(so(fx.card("t1")), ("done".into(), Some("landed".into())));
    assert_eq!(so(fx.card("t2")), ("running".into(), None));
}

#[tokio::test]
async fn review_focus_1_a_card_that_settled_ready_lands_later_by_erics_hand_and_the_card_after_it_starts()
 {
    let fx = Fx::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two", "after": ["t1"] }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    {
        let _turn = h.turn();
        fx.set_branch("c1", facts(json!({ "verdict": "approve" })));
        fx.end(&h, "t1", How::default());
    }
    h.idle().await;
    assert_eq!(so(fx.card("t1")), ("done".into(), Some("ready".into())));
    h.recheck();
    h.idle().await;
    assert_eq!(
        so(fx.card("t2")),
        ("queued".into(), Some("waits for t1".into()))
    );
    let landed = fx.entry("t1", "landed");
    let t1 = fx.card("t1").expect("no t1");
    {
        let _turn = h.turn();
        fx.set_branch(
            "c1",
            facts(json!({ "verdict": "approve", "entry": landed, "entries": [landed] })),
        );
        h.recheck();
        h.recheck();
    }
    h.idle().await;
    assert_eq!(so(fx.card("t1")), ("done".into(), Some("landed".into())));
    assert_eq!(so(fx.card("t2")).0, "running");
    assert_eq!(count(&hear_all(&fx, &h).await, &landed_note(&t1)), 1);
}

#[tokio::test]
async fn review_focus_1_a_cards_run_gone_its_branch_still_says_landed() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two", "after": ["t1"] }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    fx.set_branch("c1", facts(json!({ "verdict": "land" })));
    fx.end(&h, "t1", How::default());
    h.idle().await;
    assert_eq!(
        fields(fx.card("t1"), &["state", "outcome", "branch"]),
        json!({ "state": "done", "outcome": "ready", "branch": "br-c1" })
    );
    let landed = fx.entry("t1", "landed");
    fx.drop_run("c1");
    fx.set_branch("c1", facts(json!({ "entry": landed, "entries": [landed] })));
    h.recheck();
    h.idle().await;
    assert_eq!(so(fx.card("t1")).1, Some("landed".into()));
    assert_eq!(so(fx.card("t2")).0, "running");
}

#[tokio::test]
async fn review_focus_1_a_card_that_settled_pr_opened_lands_when_its_pr_merges() {
    let fx = Fx::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two", "after": ["t1"] }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    {
        let _turn = h.turn();
        fx.set_branch(
            "c1",
            facts(json!({ "openPr": true, "prUrl": "https://github.com/x/web/pull/7" })),
        );
        fx.end(&h, "t1", How::default());
    }
    h.idle().await;
    assert_eq!(so(fx.card("t1")), ("done".into(), Some("PR opened".into())));
    assert_eq!(so(fx.card("t2")).0, "queued");
    let t1 = fx.card("t1").expect("no t1");
    {
        let _turn = h.turn();
        fx.set_branch(
            "c1",
            facts(
                json!({ "openPr": true, "prUrl": "https://github.com/x/web/pull/7", "prMerged": true }),
            ),
        );
        h.recheck();
    }
    h.idle().await;
    assert_eq!(so(fx.card("t1")).1, Some("landed".into()));
    assert_eq!(so(fx.card("t2")).0, "running");
    assert!(hear_all(&fx, &h).await.contains(&landed_note(&t1)));
}

#[tokio::test]
async fn review_focus_5_a_card_after_one_that_failed_stays_queued_and_the_manager_hears_it_once() {
    let fx = Fx::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two", "after": ["t1"] }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    fx.end(
        &h,
        "t1",
        How {
            status: Some("failed"),
            ..How::default()
        },
    );
    h.idle().await;
    let _ = h.pump("co1").await;
    let _ = h.pump("co1").await;
    assert_eq!(so(fx.card("t1")).0, "failed");
    assert_eq!(
        so(fx.card("t2")),
        ("queued".into(), Some("waits for t1, which failed".into()))
    );
    let t2 = fx.card("t2").expect("no t2");
    // t1 keeps its branch, so the note says a new run there may reopen it
    assert_eq!(
        count(
            &hear_all(&fx, &h).await,
            &blocked_note(&t2, "waits for t1, which failed", Some("t1"), None)
        ),
        1
    );
    assert_eq!(started_cards(&fx), ["t1"]);
}

#[tokio::test]
async fn i1_a_card_after_one_that_ended_with_no_change_is_blocked_and_the_manager_hears_it_once() {
    let fx = Fx::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two", "after": ["t1"] }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    fx.end(
        &h,
        "t1",
        How {
            branch: Some("nothing"),
            ..How::default()
        },
    );
    h.idle().await;
    let _ = h.pump("co1").await;
    assert_eq!(so(fx.card("t1")), ("done".into(), Some("no change".into())));
    assert_eq!(
        so(fx.card("t2")),
        (
            "queued".into(),
            Some("waits for t1, which ended with no change".into())
        )
    );
    let t2 = fx.card("t2").expect("no t2");
    // t1 has its branch, so a new run there may still reopen it
    assert_eq!(
        count(
            &hear_all(&fx, &h).await,
            &blocked_note(
                &t2,
                "waits for t1, which ended with no change",
                Some("t1"),
                None
            )
        ),
        1
    );
    assert_eq!(started_cards(&fx), ["t1"]);
}

#[tokio::test]
async fn a_card_that_settled_ready_reads_landed_off_its_work_item_once_the_queue_has_let_its_landed_entry_go()
 {
    let fx = Fx::new();
    let work: Arc<Mutex<HashMap<String, String>>> = Arc::default();
    fx.coordinator(json!({ "status": "idle" }));
    let read = work.clone();
    let h = hub(
        &fx,
        Over {
            work_state: Some(Arc::new(move |_, id| lock(&read).get(id).cloned())),
            ..Over::default()
        },
    );
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two", "after": ["t1"] }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    fx.set_branch("c1", facts(json!({ "verdict": "approve" })));
    fx.end(&h, "t1", How::default());
    h.idle().await;
    assert_eq!(
        fields(fx.card("t1"), &["state", "outcome", "work"]),
        json!({ "state": "done", "outcome": "ready", "work": "w-test2345" })
    );
    // it landed, and newer landings in the repo pushed its entry out of the
    // queue's KEEP_LANDED before a recheck read it
    *lock(&work) = HashMap::from([("w-test2345".to_string(), "landed".to_string())]);
    fx.set_branch("c1", facts(json!({ "gone": true })));
    h.recheck();
    h.idle().await;
    assert_eq!(so(fx.card("t1")), ("done".into(), Some("landed".into())));
    assert_eq!(so(fx.card("t2")).0, "running");
}

#[tokio::test]
async fn i1_a_card_that_settled_ready_whose_branch_eric_dropped_fails_dropped_and_the_card_after_it_hears_it_is_blocked()
 {
    let fx = Fx::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two", "after": ["t1"] }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    {
        let _turn = h.turn();
        fx.set_branch("c1", facts(json!({ "verdict": "approve" })));
        fx.end(&h, "t1", How::default());
    }
    h.idle().await;
    assert_eq!(so(fx.card("t1")), ("done".into(), Some("ready".into())));
    let ready = fx.card("t1").expect("no t1");
    {
        let _turn = h.turn();
        // dropped with its worktree: the landing queue keeps no record of it
        fx.set_branch("c1", facts(json!({ "gone": true })));
        h.recheck();
    }
    h.idle().await;
    assert_eq!(so(fx.card("t1")), ("failed".into(), Some("dropped".into())));
    assert_eq!(
        so(fx.card("t2")),
        ("queued".into(), Some("waits for t1, which failed".into()))
    );
    let t2 = fx.card("t2").expect("no t2");
    let heard = hear_all(&fx, &h).await;
    assert_eq!(count(&heard, &late_fail_note(&ready, "dropped")), 1);
    assert_eq!(
        count(
            &heard,
            &blocked_note(&t2, "waits for t1, which failed", None, None)
        ),
        1
    );
    // read again, it says nothing more
    h.recheck();
    assert_eq!(
        count(&hear_all(&fx, &h).await, &late_fail_note(&ready, "dropped")),
        1
    );
}

#[tokio::test]
async fn i1_a_card_whose_pr_closed_unmerged_fails_pr_closed_and_still_lands_if_its_branch_lands_after_all()
 {
    let fx = Fx::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two", "after": ["t1"] }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    fx.set_branch(
        "c1",
        facts(json!({ "openPr": true, "prUrl": "https://github.com/x/web/pull/7" })),
    );
    fx.end(&h, "t1", How::default());
    h.idle().await;
    assert_eq!(so(fx.card("t1")), ("done".into(), Some("PR opened".into())));
    fx.set_branch(
        "c1",
        facts(json!({ "prUrl": "https://github.com/x/web/pull/7", "prClosed": true })),
    );
    h.recheck();
    h.idle().await;
    assert_eq!(
        so(fx.card("t1")),
        ("failed".into(), Some("PR closed".into()))
    );
    assert_eq!(
        so(fx.card("t2")),
        ("queued".into(), Some("waits for t1, which failed".into()))
    );
    // Eric lands the branch through the queue after all
    let landed = fx.entry("t1", "landed");
    fx.set_branch(
        "c1",
        facts(
            json!({ "prUrl": "https://github.com/x/web/pull/7", "prClosed": true, "entry": landed, "entries": [landed] }),
        ),
    );
    h.recheck();
    h.idle().await;
    assert_eq!(so(fx.card("t1")), ("done".into(), Some("landed".into())));
    assert_eq!(so(fx.card("t2")).0, "running");
}

#[tokio::test]
async fn review_focus_5_a_card_after_one_that_was_removed_says_so() {
    let fx = Fx::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two", "after": ["t1"] }))] }),
    )
    .await;
    assert_eq!(
        fx.post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t1", "remove": true })
        )
        .await
        .0,
        200
    );
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(
        so(fx.card("t2")),
        (
            "queued".into(),
            Some("waits for t1, which was removed".into())
        )
    );
    let t2 = fx.card("t2").expect("no t2");
    assert_eq!(
        count(
            &hear_all(&fx, &h).await,
            &blocked_note(&t2, "waits for t1, which was removed", None, None)
        ),
        1
    );
    assert!(fx.started().is_empty());
}

/* ---------- a card follows its branch ---------- */

#[tokio::test]
async fn a_later_run_on_its_branch_reopens_a_card_that_settled_ready_and_it_settles_again_with_a_second_note()
 {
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
    let first = {
        let _turn = h.turn();
        fx.set_branch("c1", facts(json!({ "verdict": "approve" })));
        fx.end(
            &h,
            "t1",
            How {
                result: Some("First go."),
                ..How::default()
            },
        )
    };
    h.idle().await;
    assert_eq!(
        fields(fx.card("t1"), &["state", "outcome", "run"]),
        json!({ "state": "done", "outcome": "ready", "run": "c1" })
    );
    let fix = on_branch(&fx, &h, "t1", json!({}));
    h.idle().await;
    assert_eq!(
        fields(
            fx.card("t1"),
            &["state", "outcome", "run", "branch", "work"]
        ),
        json!({ "state": "running", "run": fix["id"], "branch": "br-c1", "work": "w-test2345" })
    );
    // the first child's later word does not take the card back
    h.on_run(&first);
    h.idle().await;
    assert_eq!(fx.card("t1").unwrap()["run"], fix["id"]);
    {
        let _turn = h.turn();
        fx.set_branch(id_of(&fix), facts(json!({ "verdict": "approve" })));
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
    assert_eq!(
        fields(fx.card("t1"), &["state", "outcome", "run"]),
        json!({ "state": "done", "outcome": "ready", "run": fix["id"] })
    );
    h.on_run(&first);
    h.idle().await;
    assert_eq!(
        fields(fx.card("t1"), &["state", "outcome", "run"]),
        json!({ "state": "done", "outcome": "ready", "run": fix["id"] })
    );
    let notes = settle_notes(&hear_all(&fx, &h).await);
    assert_eq!(notes.len(), 2);
    assert!(notes[0].contains("result: First go."));
    assert!(notes[1].contains("result: Fixed it."));
}

/// The words of the wait name the reset by the backend's clock: noon UTC and
/// a reset at 3pm are one day in any zone from UTC-12 to UTC+2, where they
/// read 15:00 as they do under Bun, which pins a test's dates to UTC.
#[tokio::test]
async fn minor_2_a_card_that_used_its_limit_resume_and_then_takes_erics_fix_waits_at_the_fixs_first_limit_not_fails()
 {
    let fx = Fx::new();
    fx.set_clock(NOON);
    let h = hub(
        &fx,
        Over {
            resume_child: Some(Arc::new(|ctx, coord_id, t, old, _priority| {
                Box::pin(async move {
                    let fx = &ctx.fx;
                    let c = json!({ "id": format!("c{}", fx.next_n()), "repoId": t["repo"], "action": t["action"], "status": "working", "startedAt": fx.clock(), "steps": [], "note": t["note"], "by": "coordinator", "parent": coord_id, "branch": old["branch"] });
                    fx.set_run(c.clone());
                    ctx.hub.on_run(&c);
                    Ok(ChildResume::Run(c))
                })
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
    h.idle().await;
    limit(&fx, &h, id_of(&fx.child("t1")));
    h.idle().await;
    h.wake(&|| true);
    h.idle().await;
    assert_eq!(fx.card("t1").unwrap()["limited"], json!(1));
    fx.set_branch(
        id_of(&fx.child("t1")),
        facts(json!({ "verdict": "approve" })),
    );
    fx.end(&h, "t1", How::default());
    h.idle().await;
    assert_eq!(
        fields(fx.card("t1"), &["state", "outcome", "limited"]),
        json!({ "state": "done", "outcome": "ready", "limited": 1 })
    );
    let fix = on_branch(&fx, &h, "t1", json!({}));
    h.idle().await;
    assert_eq!(
        fields(fx.card("t1"), &["state", "run"]),
        json!({ "state": "running", "run": fix["id"] })
    );
    assert!(fx.card("t1").unwrap().get("limited").is_none());
    limit(&fx, &h, id_of(&fix));
    h.idle().await;
    assert_eq!(
        fields(fx.card("t1"), &["state", "outcome", "limited"]),
        json!({ "state": "running", "outcome": "waiting for capacity (resets 15:00)", "limited": 0 })
    );
}

#[tokio::test]
async fn a_card_that_landed_stays_closed() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({}))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    let landed = fx.entry("t1", "landed");
    fx.set_branch(
        "c1",
        facts(json!({ "verdict": "auto", "entry": landed, "entries": [landed] })),
    );
    fx.end(&h, "t1", How::default());
    h.idle().await;
    assert_eq!(
        fields(fx.card("t1"), &["state", "outcome", "run"]),
        json!({ "state": "done", "outcome": "landed", "run": "c1" })
    );
    on_branch(&fx, &h, "t1", json!({}));
    h.idle().await;
    assert_eq!(
        fields(fx.card("t1"), &["state", "outcome", "run"]),
        json!({ "state": "done", "outcome": "landed", "run": "c1" })
    );
}

#[tokio::test]
async fn a_card_that_failed_reopens_the_card_after_it_waits_for_it_again_and_starts_only_once_it_lands()
 {
    let fx = Fx::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two", "after": ["t1"] }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    let red = fx.entry("t1", "red");
    fx.set_branch(
        "c1",
        facts(json!({ "verdict": "auto", "entry": red, "entries": [red] })),
    );
    fx.end(&h, "t1", How::default());
    h.idle().await;
    assert_eq!(
        so(fx.card("t1")),
        ("failed".into(), Some("sent back".into()))
    );
    assert_eq!(
        so(fx.card("t2")),
        ("queued".into(), Some("waits for t1, which failed".into()))
    );
    let fix = on_branch(&fx, &h, "t1", json!({}));
    h.idle().await;
    assert_eq!(
        fields(fx.card("t1"), &["state", "run"]),
        json!({ "state": "running", "run": fix["id"] })
    );
    assert_eq!(
        so(fx.card("t2")),
        ("queued".into(), Some("waits for t1".into()))
    );
    assert_eq!(started_cards(&fx), ["t1"]);
    let landed = fx.entry("t1", "landed");
    fx.set_branch(
        id_of(&fix),
        facts(json!({ "verdict": "auto", "entry": landed, "entries": [landed] })),
    );
    fx.end(&h, "t1", How::default());
    h.idle().await;
    assert_eq!(
        fields(fx.card("t1"), &["state", "outcome", "run"]),
        json!({ "state": "done", "outcome": "landed", "run": fix["id"] })
    );
    assert_eq!(so(fx.card("t2")).0, "running");
    assert_eq!(started_cards(&fx), ["t1", "t2"]);
}

#[tokio::test]
async fn a_reopened_card_is_not_held_to_three_at_once_and_counts_as_working_after() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.plan_five(&h).await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    fx.set_branch("c1", facts(json!({ "verdict": "approve" })));
    fx.end(&h, "t1", How::default());
    h.idle().await;
    assert_eq!(
        states(&fx.cards()),
        ["done", "running", "running", "running", "queued"]
    );
    on_branch(&fx, &h, "t1", json!({}));
    h.idle().await;
    assert_eq!(
        states(&fx.cards()),
        ["running", "running", "running", "running", "queued"]
    );
    fx.end(
        &h,
        "t2",
        How {
            status: Some("failed"),
            ..How::default()
        },
    );
    h.idle().await;
    assert_eq!(so(fx.card("t5")).0, "queued");
    fx.end(
        &h,
        "t3",
        How {
            status: Some("failed"),
            ..How::default()
        },
    );
    h.idle().await;
    assert_eq!(so(fx.card("t5")).0, "running");
}

#[tokio::test]
async fn a_card_waiting_on_its_ready_child_takes_the_fix_and_drops_the_childs_timer_a_run_beside_a_working_one_is_not_taken()
 {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({}))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    fx.set_branch("c1", facts(json!({ "verdict": "auto" })));
    fx.end(&h, "t1", How::default());
    h.idle().await;
    assert_eq!(so(fx.card("t1")).0, "running");
    assert_eq!(h.waiting(), 1);
    let fix = on_branch(&fx, &h, "t1", json!({}));
    h.idle().await;
    assert_eq!(
        fields(fx.card("t1"), &["state", "run"]),
        json!({ "state": "running", "run": fix["id"] })
    );
    assert_eq!(h.waiting(), 0);
    on_branch(&fx, &h, "t1", json!({}));
    h.idle().await;
    assert_eq!(fx.card("t1").unwrap()["run"], fix["id"]);
}

#[tokio::test]
async fn a_run_on_its_branch_is_not_taken_by_a_coordinator_that_ended_or_under_any_other_parent() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({}))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    fx.set_branch("c1", facts(json!({ "verdict": "approve" })));
    fx.end(&h, "t1", How::default());
    h.idle().await;
    on_branch(&fx, &h, "t1", json!({ "parent": "someone" }));
    h.idle().await;
    assert_eq!(
        fields(fx.card("t1"), &["state", "outcome", "run"]),
        json!({ "state": "done", "outcome": "ready", "run": "c1" })
    );
    let co = fx.edit_run("co1", |co| co["status"] = json!("stopped"));
    h.on_run(&co);
    on_branch(&fx, &h, "t1", json!({}));
    h.idle().await;
    assert_eq!(
        fields(fx.card("t1"), &["state", "outcome", "run"]),
        json!({ "state": "done", "outcome": "ready", "run": "c1" })
    );
}

#[tokio::test]
async fn a_resume_in_flight_keeps_its_own_word_a_resumed_child_that_ends_inside_its_start_settles_the_card_on_it()
 {
    let fx = Fx::new();
    fx.set_clock(NOON);
    let h = hub(
        &fx,
        Over {
            resume_child: Some(Arc::new(|ctx, coord_id, t, old, _priority| {
                Box::pin(async move {
                    let fx = &ctx.fx;
                    let id = format!("c{}", fx.next_n());
                    let mut working = old["branch"].clone();
                    merge(&mut working, &json!({ "state": "working" }));
                    let c = json!({ "id": id, "repoId": t["repo"], "action": t["action"], "status": "working", "startedAt": fx.clock(), "steps": [], "note": t["note"], "by": "coordinator", "parent": coord_id, "branch": working });
                    fx.set_run(c.clone());
                    ctx.hub.on_run(&c);
                    let clock = fx.clock();
                    let mut nothing = old["branch"].clone();
                    merge(&mut nothing, &json!({ "state": "nothing" }));
                    let c = fx.edit_run(&id, |c| {
                        c["status"] = json!("failed");
                        c["endedAt"] = json!(clock);
                        c["error"] = json!("it fell over");
                        c["branch"] = nothing;
                    });
                    ctx.hub.on_run(&c);
                    Ok(ChildResume::Run(c))
                })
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
    limit(&fx, &h, id_of(&fx.child("t1")));
    h.idle().await;
    h.wake(&|| true);
    h.idle().await;
    assert_eq!(
        fields(fx.card("t1"), &["state", "outcome", "run", "limited"]),
        json!({ "state": "failed", "outcome": "failed", "run": "c2", "limited": 1 })
    );
}
