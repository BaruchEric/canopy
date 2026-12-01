//! `describe("capacity (FR-036 plan 2)")` and `describe("a card with times")`.

use super::*;
use std::sync::atomic::AtomicBool;

const HOLD: &str = "waiting for capacity: the 5-hour window is spent (resets 15:00)";
const LIMIT: &str = "You've hit your limit · resets 3pm";
/// `Date.UTC(2026, 9, 26, 12)`
const NOON: f64 = 1_793_016_000_000.0;
/// The words a card waits with once its child hit `LIMIT` at `NOON`. Bun
/// pins a test's dates to UTC; the hub reads the host's zone, so these words
/// hold where noon UTC falls before 15:00 that day (west of UTC+3).
const RESETS: &str = "waiting for capacity (resets 15:00)";

/// what a replaced start or resume was asked, in the order asked
type Seen = Arc<Mutex<Vec<String>>>;

fn states(cards: &[Value]) -> Vec<String> {
    cards.iter().map(|t| state_of(t).to_string()).collect()
}

/// each card's state and outcome
fn waits(cards: Vec<Value>) -> Vec<(String, Option<String>)> {
    cards.into_iter().map(|t| so(Some(t))).collect()
}

/// a state and an outcome, as `so` reads them off a card
fn at(state: &str, outcome: &str) -> (String, Option<String>) {
    (state.into(), Some(outcome.into()))
}

/// a card's state, outcome and `limited`, as the tests read the three together
fn waiting(fx: &Fx, task_id: &str) -> Value {
    let card = fx.card(task_id).expect("the card");
    json!([card.get("state"), card.get("outcome"), card.get("limited")])
}

/// the text of every note said so far
fn texts(fx: &Fx) -> Vec<String> {
    fx.said()
        .iter()
        .map(|n| s(n, "text").unwrap_or("").to_string())
        .collect()
}

/// the notes that hold the words
fn saying<'a>(notes: &'a [String], words: &str) -> Vec<&'a str> {
    notes
        .iter()
        .map(String::as_str)
        .filter(|x| x.contains(words))
        .collect()
}

/// how many of the notes are this one, word for word
fn said_as(notes: &[String], note: &str) -> usize {
    notes.iter().filter(|x| x.as_str() == note).count()
}

/// `rejects.toThrow(words)`: a refusal whose message holds the words
fn throws(got: Result<(), CoordError>, words: &str) {
    let refused = got.expect_err("a refusal");
    assert!(refused.message.contains(words), "{}", refused.message);
}

/// `hearAll()`: every note said so far, after the coordinator went idle as
/// often as it takes
async fn hear_all(fx: &Fx, h: &CoordinatorHub) -> Vec<String> {
    for _ in 0..10 {
        h.idle().await;
        fx.go_idle(h, "co1");
    }
    h.idle().await;
    texts(fx)
}

/// The run a replaced start or resume makes for a card, set among the runs
/// and told to the hub before it is handed back. A resume carries on on the
/// old run's branch; a start cuts a branch of its own.
fn make_child(ctx: &Ctx, coord_id: &str, t: &Value, old: Option<&Value>) -> Value {
    let fx = &ctx.fx;
    let n = fx.next_n();
    let on = match old {
        Some(old) => old["branch"].clone(),
        None => branch(&format!("c{n}"), "working"),
    };
    let c = json!({ "id": format!("c{n}"), "repoId": t.get("repo"), "action": t.get("action"), "status": "working", "startedAt": fx.clock(), "steps": [], "note": t.get("note"), "by": "coordinator", "parent": coord_id, "branch": on });
    fx.set_run(c.clone());
    ctx.hub.on_run(&c);
    c
}

/* ---------- capacity (FR-036 plan 2) ---------- */

#[tokio::test]
async fn a_held_start_leaves_every_queued_card_waiting_with_the_governors_words_a_wake_starts_them_a_release_goes_as_interactive()
 {
    let fx = Fx::new();
    let held = Arc::new(AtomicBool::new(true));
    let priorities = Seen::default();
    let (holds, seen) = (held.clone(), priorities.clone());
    let h = hub(
        &fx,
        Over {
            start_child: Some(Arc::new(move |ctx, coord_id, t, priority| {
                let (holds, seen) = (holds.clone(), seen.clone());
                Box::pin(async move {
                    lock(&seen).push(priority.clone());
                    if holds.load(Ordering::SeqCst) && priority != "interactive" {
                        return Ok(ChildStart::Busy(HOLD.into()));
                    }
                    lock(&ctx.fx.started).push(json!({ "coord": coord_id, "task": id_of(&t) }));
                    Ok(ChildStart::Run(make_child(&ctx, &coord_id, &t, None)))
                })
            })),
            ..Over::default()
        },
    );
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(waits(fx.cards()), [at("queued", HOLD), at("queued", HOLD)]);
    // one start is tried for the pair: they share the window
    assert_eq!(*lock(&priorities), ["normal"]);
    let held_now: Vec<Value> = h
        .held_starts()
        .iter()
        .map(|x| json!([x["id"], x["priority"], x["why"]]))
        .collect();
    assert_eq!(
        Value::Array(held_now),
        json!([
            ["card:co1:t1", "normal", HOLD],
            ["card:co1:t2", "normal", HOLD]
        ])
    );
    assert_eq!(h.release("co1", "t1").await, Ok(()));
    h.idle().await;
    assert_eq!(so(fx.card("t1")).0, "running");
    assert_eq!(
        lock(&priorities).iter().rev().nth(1).map(String::as_str),
        Some("interactive")
    );
    held.store(false, Ordering::SeqCst);
    h.wake(&|| true);
    h.idle().await;
    assert_eq!(states(&fx.cards()), ["running", "running"]);
    assert!(fx.card("t2").unwrap().get("outcome").is_none());
}

/// a hub whose governor holds every normal start while `held()`, and says
/// which card each start tried, at which priority
fn governed(
    fx: &Arc<Fx>,
    held: impl Fn() -> bool + Send + Sync + 'static,
    tried: &Seen,
) -> Arc<CoordinatorHub> {
    let held = Arc::new(held);
    let tried = tried.clone();
    hub(
        fx,
        Over {
            start_child: Some(Arc::new(move |ctx, coord_id, t, priority| {
                let (held, tried) = (held.clone(), tried.clone());
                Box::pin(async move {
                    lock(&tried).push(format!("{} {priority}", id_of(&t)));
                    if held() && priority != "interactive" {
                        return Ok(ChildStart::Busy(HOLD.into()));
                    }
                    let repo = s(&t, "repo").unwrap_or("");
                    if lock(&ctx.fx.busy).contains(repo) {
                        return Ok(ChildStart::Busy(format!("{repo} has 3 branch runs going")));
                    }
                    lock(&ctx.fx.started).push(json!({ "coord": coord_id, "task": id_of(&t) }));
                    Ok(ChildStart::Run(make_child(&ctx, &coord_id, &t, None)))
                })
            })),
            ..Over::default()
        },
    )
}

#[tokio::test]
async fn start_anyway_on_a_held_card_that_is_not_first_in_the_queue_tries_that_card_first_as_interactive()
 {
    let fx = Fx::new();
    let tried = Seen::default();
    let h = governed(&fx, || true, &tried);
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(waits(fx.cards()), [at("queued", HOLD), at("queued", HOLD)]);
    assert_eq!(h.release("co1", "t2").await, Ok(()));
    h.idle().await;
    assert_eq!(*lock(&tried), ["t1 normal", "t2 interactive", "t1 normal"]);
    assert_eq!(so(fx.card("t2")).0, "running");
    assert_eq!(so(fx.card("t1")), at("queued", HOLD));
}

#[tokio::test]
async fn start_anyway_on_a_card_the_pass_cannot_start_answers_409_with_the_words_it_waits_with_and_does_not_let_it_go_later()
 {
    let fx = Fx::new();
    let held = Arc::new(AtomicBool::new(true));
    let tried = Seen::default();
    let holds = held.clone();
    let h = governed(&fx, move || holds.load(Ordering::SeqCst), &tried);
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two", "repo": "api" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(waits(fx.cards()), [at("queued", HOLD), at("queued", HOLD)]);
    // api's slots fill up: t2 is never tried, and the governor's hold on t1 does not speak for it
    lock(&fx.full).insert("api".into());
    assert_eq!(
        h.release("co1", "t2").await,
        Err(CoordError::new("waiting for a branch slot in api", 409))
    );
    assert_eq!(*lock(&tried), ["t1 normal", "t1 normal"]);
    assert_eq!(
        so(fx.card("t2")),
        at("queued", "waiting for a branch slot in api")
    );
    // a slot frees and the governor lets go: t2 starts as normal work, not as the release
    lock(&fx.full).remove("api");
    held.store(false, Ordering::SeqCst);
    h.wake(&|| true);
    h.idle().await;
    assert_eq!(states(&fx.cards()), ["running", "running"]);
    let for_t2: Vec<String> = lock(&tried)
        .iter()
        .filter(|x| x.starts_with("t2"))
        .cloned()
        .collect();
    assert_eq!(for_t2, ["t2 normal"]);
}

#[tokio::test]
async fn start_anyway_on_a_card_whose_start_finds_no_slot_answers_409_with_the_slots_words() {
    let fx = Fx::new();
    let tried = Seen::default();
    let h = governed(&fx, || true, &tried);
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({}))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    // repoFull still says there is room: the start itself finds none
    lock(&fx.busy).insert("web".into());
    throws(
        h.release("co1", "t1").await,
        "waiting for a branch slot in web",
    );
    assert_eq!(*lock(&tried), ["t1 normal", "t1 interactive"]);
    assert_eq!(
        so(fx.card("t1")),
        at("queued", "waiting for a branch slot in web")
    );
}

/// The child of a card hits the limit, its mark made at `at`: the run as it
/// then is. The change and the hub's hearing of it are one stretch.
fn hits_the_limit(fx: &Fx, h: &CoordinatorHub, task_id: &str, at: f64) -> Value {
    let id = id_of(&fx.child(task_id)).to_string();
    let clock = fx.clock();
    let _turn = h.turn();
    let r = fx.edit_run(&id, |r| {
        r["status"] = json!("limited");
        r["endedAt"] = json!(clock);
        r["error"] = json!(LIMIT);
        r["limited"] = json!({ "at": at, "text": LIMIT });
    });
    h.on_run(&r);
    r
}

#[tokio::test]
async fn a_child_that_hits_the_limit_keeps_its_card_waiting_resumes_on_its_branch_on_a_wake_that_says_go_and_fails_the_card_on_a_second_limit()
 {
    let fx = Fx::new();
    fx.set_clock(NOON);
    let resumed = Seen::default();
    let seen = resumed.clone();
    let h = hub(
        &fx,
        Over {
            resume_child: Some(Arc::new(move |ctx, coord_id, t, old, priority| {
                let seen = seen.clone();
                Box::pin(async move {
                    lock(&seen).push(format!("{} {priority}", id_of(&old)));
                    Ok(ChildResume::Run(make_child(
                        &ctx,
                        &coord_id,
                        &t,
                        Some(&old),
                    )))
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
    let first = hits_the_limit(&fx, &h, "t1", fx.clock());
    h.idle().await;
    assert_eq!(waiting(&fx, "t1"), json!(["running", RESETS, 0]));
    assert_eq!(ids(&h.held_starts()), ["card:co1:t1"]);
    h.wake(&|| false);
    h.idle().await;
    assert!(lock(&resumed).is_empty());
    h.wake(&|| true);
    h.idle().await;
    assert_eq!(*lock(&resumed), [format!("{} normal", id_of(&first))]);
    let card = fx.card("t1").expect("the card");
    assert_eq!(card["run"], json!("c2"));
    assert!(card.get("outcome").is_none());
    assert_eq!(card["limited"], json!(1));
    hits_the_limit(&fx, &h, "t1", 1.0);
    h.idle().await;
    assert_eq!(
        so(fx.card("t1")),
        at("failed", "the plan's usage limit, twice in a row")
    );
    // the note says what the card says, as the cards line under it does
    let heard = hear_all(&fx, &h).await;
    let note = heard
        .iter()
        .find(|x| x.starts_with("canopy: a task you started has settled"))
        .expect("the settle note");
    assert!(note.contains("outcome: failed"));
    assert_eq!(
        fx.said().last().and_then(|n| s(n, "cards")),
        Some("cards now: t1 failed")
    );
}

#[tokio::test]
async fn a_card_waiting_for_capacity_keeps_the_card_after_it_waiting_not_blocked_resumed_and_landed_the_next_one_starts()
 {
    let fx = Fx::new();
    fx.set_clock(NOON);
    fx.coordinator(json!({ "status": "idle" }));
    let h = hub(
        &fx,
        Over {
            resume_child: Some(Arc::new(|ctx, coord_id, t, old, _| {
                Box::pin(async move {
                    Ok(ChildResume::Run(make_child(
                        &ctx,
                        &coord_id,
                        &t,
                        Some(&old),
                    )))
                })
            })),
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
    h.idle().await;
    let first = hits_the_limit(&fx, &h, "t1", fx.clock());
    h.idle().await;
    assert_eq!(waiting(&fx, "t1"), json!(["running", RESETS, 0]));
    assert_eq!(so(fx.card("t2")), at("queued", "waits for t1"));
    h.wake(&|| true);
    h.idle().await;
    {
        let _turn = h.turn();
        let resumed = fx.child("t1");
        assert_ne!(id_of(&resumed), id_of(&first));
        let landed = fx.entry("t1", "landed");
        fx.set_branch(
            id_of(&resumed),
            facts(json!({ "verdict": "auto", "entry": landed, "entries": [landed] })),
        );
        fx.end(&h, "t1", How::default());
    }
    h.idle().await;
    assert_eq!(so(fx.card("t1")), at("done", "landed"));
    assert_eq!(so(fx.card("t2")).0, "running");
    let heard = hear_all(&fx, &h).await;
    assert!(saying(&heard, "stays queued").is_empty());
}

/// one card started, and its child hit the limit
async fn limited_card(fx: &Fx, h: &CoordinatorHub) -> Value {
    fx.post(
        h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({}))] }),
    )
    .await;
    fx.post(h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    let first = hits_the_limit(fx, h, "t1", fx.clock());
    h.idle().await;
    assert_eq!(ids(&h.held_starts()), ["card:co1:t1"]);
    first
}

/// a child that hit the limit, then the runner forgot (a restart)
async fn limited_then_gone(fx: &Fx, h: &CoordinatorHub) -> String {
    let first = limited_card(fx, h).await;
    fx.drop_run(id_of(&first));
    id_of(&first).to_string()
}

#[tokio::test]
async fn a_limited_child_the_runner_no_longer_has_fails_its_card_on_a_wake_so_nothing_waits_on_it_for_good()
 {
    let fx = Fx::new();
    fx.set_clock(NOON);
    let resumed = Seen::default();
    let seen = resumed.clone();
    let h = hub(
        &fx,
        Over {
            resume_child: Some(Arc::new(move |_, _, _, old, _| {
                let seen = seen.clone();
                Box::pin(async move {
                    lock(&seen).push(id_of(&old).to_string());
                    Err("not reached".to_string())
                })
            })),
            ..Over::default()
        },
    );
    let id = limited_then_gone(&fx, &h).await;
    h.wake(&|| true);
    h.idle().await;
    assert_eq!(
        so(fx.card("t1")),
        at(
            "failed",
            &format!(
                "its run {id} is gone since it hit the limit (a restart), so nothing carries it on"
            )
        )
    );
    assert!(h.held_starts().is_empty());
    assert!(lock(&resumed).is_empty());
}

#[tokio::test]
async fn start_anyway_on_such_a_card_says_why_nothing_started() {
    let fx = Fx::new();
    fx.set_clock(NOON);
    let h = hub(
        &fx,
        Over {
            resume_child: Some(Arc::new(|_, _, _, _, _| {
                Box::pin(async { Err("not reached".to_string()) })
            })),
            ..Over::default()
        },
    );
    let id = limited_then_gone(&fx, &h).await;
    throws(
        h.release("co1", "t1").await,
        &format!("its run {id} is gone"),
    );
    assert_eq!(so(fx.card("t1")).0, "failed");
}

#[tokio::test]
async fn a_resume_that_throws_fails_the_card_and_start_anyway_answers_with_why_not_ok() {
    const GONE: &str = "its branch is gone, so the card cannot carry on";
    let fx = Fx::new();
    fx.set_clock(NOON);
    let h = hub(
        &fx,
        Over {
            resume_child: Some(Arc::new(|_, _, _, _, _| {
                Box::pin(async { Err(GONE.to_string()) })
            })),
            ..Over::default()
        },
    );
    limited_card(&fx, &h).await;
    assert_eq!(
        h.release("co1", "t1").await,
        Err(CoordError::new(
            format!("card t1 cannot resume: {GONE}"),
            409
        ))
    );
    assert_eq!(so(fx.card("t1")), at("failed", GONE));
}

#[tokio::test]
async fn a_resume_that_finds_another_writer_on_the_branch_keeps_the_limits_words_and_says_the_limit_once_start_anyway_answers_409_with_why()
 {
    const BUSY: &str = "a run is working on this branch; say to it instead";
    let fx = Fx::new();
    fx.set_clock(NOON);
    fx.coordinator(json!({ "status": "idle" }));
    let tried = Seen::default();
    let seen = tried.clone();
    let h = hub(
        &fx,
        Over {
            resume_child: Some(Arc::new(move |_, _, _, _, priority| {
                let seen = seen.clone();
                Box::pin(async move {
                    lock(&seen).push(priority);
                    Ok(ChildResume::Busy(BUSY.into()))
                })
            })),
            ..Over::default()
        },
    );
    limited_card(&fx, &h).await;
    h.wake(&|| true);
    h.idle().await;
    assert_eq!(waiting(&fx, "t1"), json!(["running", RESETS, 0]));
    h.recheck();
    h.idle().await;
    assert_eq!(so(fx.card("t1")).1.as_deref(), Some(RESETS));
    let heard = hear_all(&fx, &h).await;
    assert_eq!(saying(&heard, "stopped at the plan's usage limit").len(), 1);
    assert_eq!(ids(&h.held_starts()), ["card:co1:t1"]);
    assert_eq!(
        h.release("co1", "t1").await,
        Err(CoordError::new(BUSY, 409))
    );
    assert_eq!(*lock(&tried), ["normal", "interactive"]);
    assert_eq!(waiting(&fx, "t1"), json!(["running", RESETS, 0]));
}

/* ---------- a card with times ---------- */

/// the group the backend keeps now (`live`), None for none
type Live = Arc<Mutex<Option<Value>>>;

fn members(ids: &[&str]) -> Value {
    ids.iter()
        .map(|id| json!({ "run": id, "origin": format!("br-{id}"), "profile": null }))
        .collect()
}

/// `group()`: a run group as the backend keeps it
fn group(over: Value) -> Value {
    let mut g = json!({ "id": "g-a1b2c3d4", "repoId": "web", "repoPath": "/w", "action": "ask", "note": "n", "expectedMembers": 3, "members": members(&["m1", "m2", "m3"]), "state": "working", "autoLand": false, "startedAt": 1 });
    merge(&mut g, &over);
    g
}

/// `memberRun()`: a run of the coordinator's, set among the runs
fn member_run(fx: &Fx, id: &str) -> Value {
    let r = json!({ "id": id, "repoId": "web", "action": "ask", "status": "working", "startedAt": 1, "steps": [], "note": "n", "parent": "co1" });
    fx.set_run(r.clone());
    r
}

/// `groupHub()`: a hub whose card with times starts a group, kept in `live`,
/// and whose plain card starts a run of its own; `over` goes in their place.
fn group_hub(fx: &Arc<Fx>, live: &Live, over: Over) -> Arc<CoordinatorHub> {
    let (kept, made) = (live.clone(), live.clone());
    let own = Over {
        group: Some(Arc::new(move |_, id| {
            lock(&kept).clone().filter(|g| id_of(g) == id)
        })),
        start_child: Some(Arc::new(move |ctx, coord_id, task, _| {
            let made = made.clone();
            Box::pin(async move {
                let fx = &ctx.fx;
                lock(&fx.started).push(json!({ "coord": coord_id, "task": id_of(&task) }));
                let times = task.get("times").and_then(Value::as_f64).unwrap_or(0.0) as usize;
                if times == 0 {
                    return Ok(ChildStart::Run(member_run(
                        fx,
                        &format!("solo-{}", id_of(&task)),
                    )));
                }
                let names = &["m1", "m2", "m3"][..times.min(3)];
                for m in names {
                    member_run(fx, m);
                }
                let g =
                    group(json!({ "expectedMembers": task["times"], "members": members(names) }));
                *lock(&made) = Some(g.clone());
                Ok(ChildStart::Group(g))
            })
        })),
        ..Over::default()
    };
    hub(
        fx,
        Over {
            group: over.group.clone().or(own.group),
            start_child: over.start_child.clone().or(own.start_child),
            ..over
        },
    )
}

#[tokio::test]
async fn an_edit_sets_times_and_an_edit_to_1_takes_it_off() {
    let fx = Fx::new();
    let live = Live::default();
    let h = group_hub(&fx, &live, Over::default());
    fx.coordinator(json!({ "status": "idle" }));
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "action": "ask" }))] }),
    )
    .await;
    assert_eq!(
        fx.post(&h, "tasks", json!({ "run": "co1", "id": "t1", "times": 3 }))
            .await
            .0,
        200
    );
    assert_eq!(fx.card("t1").unwrap()["times"], json!(3));
    assert_eq!(
        fx.post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t1", "title": "kept" })
        )
        .await
        .0,
        200
    );
    assert_eq!(fx.card("t1").unwrap()["times"], json!(3));
    assert_eq!(
        fx.post(&h, "tasks", json!({ "run": "co1", "id": "t1", "times": 1 }))
            .await
            .0,
        200
    );
    assert!(fx.card("t1").unwrap().get("times").is_none());
    assert_eq!(
        fx.post(&h, "tasks", json!({ "run": "co1", "id": "t1", "times": 4 }))
            .await
            .0,
        400
    );
}

#[tokio::test]
async fn a_card_with_times_starts_one_group_and_holds_its_members_places() {
    let fx = Fx::new();
    let live = Live::default();
    let h = group_hub(&fx, &live, Over::default());
    fx.coordinator(json!({ "status": "idle" }));
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "action": "ask", "times": 3 })), task(json!({ "action": "ask" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(
        Value::Array(fx.started()),
        json!([{ "coord": "co1", "task": "t1" }])
    );
    let card = fx.card("t1").expect("the card");
    assert_eq!(state_of(&card), "running");
    assert_eq!(card["group"], json!("g-a1b2c3d4"));
    assert!(card.get("run").is_none());
    assert_eq!(so(fx.card("t2")).0, "queued");
}

#[tokio::test]
async fn the_next_card_goes_once_the_members_end() {
    let fx = Fx::new();
    let live = Live::default();
    let h = group_hub(&fx, &live, Over::default());
    fx.coordinator(json!({ "status": "idle" }));
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "action": "ask", "times": 3 })), task(json!({ "action": "ask" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    for id in ["m1", "m2", "m3"] {
        // `edit_run` panics for a member the runner does not have ("no member")
        let m = fx.edit_run(id, |m| m["status"] = json!("done"));
        h.on_run(&m);
    }
    h.idle().await;
    assert_eq!(so(fx.card("t2")).0, "running");
}

#[tokio::test]
async fn a_repo_short_of_slots_keeps_the_card_queued_and_asks_for_all_of_them() {
    let fx = Fx::new();
    let live = Live::default();
    let asked: Arc<Mutex<Vec<usize>>> = Arc::default();
    let seen = asked.clone();
    let h = group_hub(
        &fx,
        &live,
        Over {
            repo_full: Some(Arc::new(move |_, _repo, need| {
                lock(&seen).push(need);
                need > 1
            })),
            ..Over::default()
        },
    );
    fx.coordinator(json!({ "status": "idle" }));
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "action": "ask", "times": 2 }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert!(fx.started().is_empty());
    assert_eq!(
        so(fx.card("t1")),
        at("queued", "waiting for a branch slot in web")
    );
    assert!(lock(&asked).contains(&2));
}

#[tokio::test]
async fn a_busy_start_keeps_the_card_queued() {
    let fx = Fx::new();
    let live = Live::default();
    let h = group_hub(
        &fx,
        &live,
        Over {
            start_child: Some(Arc::new(|_, _, _, _| {
                Box::pin(async { Ok(ChildStart::Busy("web has 2 branch runs going".into())) })
            })),
            ..Over::default()
        },
    );
    fx.coordinator(json!({ "status": "idle" }));
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "action": "ask", "times": 2 }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(so(fx.card("t1")).0, "queued");
}

/// `a group that reads ${state} settles its card on recheck and says so
/// once`: the TypeScript's four tests, one for each word a group settles with
async fn a_group_that_settles(state: &str, card_state: &str, outcome: &str) {
    let fx = Fx::new();
    let live = Live::default();
    let h = group_hub(&fx, &live, Over::default());
    let co = fx.coordinator(json!({ "status": "idle" }));
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "action": "ask", "times": 2 }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    {
        let _turn = h.turn();
        h.recheck();
        assert_eq!(so(fx.card("t1")).0, "running");
        *lock(&live) = Some(group(json!({ "state": state, "expectedMembers": 2 })));
        h.recheck();
        h.recheck();
    }
    h.idle().await;
    assert_eq!(so(fx.card("t1")), at(card_state, outcome));
    assert_eq!(saying(&texts(&fx), &format!("outcome: {outcome}")).len(), 1);
    assert_eq!(id_of(&co), "co1");
}

#[tokio::test]
async fn a_group_that_reads_picked_settles_its_card_on_recheck_and_says_so_once() {
    a_group_that_settles("picked", "done", "winner picked").await;
}

#[tokio::test]
async fn a_group_that_reads_landed_settles_its_card_on_recheck_and_says_so_once() {
    a_group_that_settles("landed", "done", "landed").await;
}

#[tokio::test]
async fn a_group_that_reads_needs_you_settles_its_card_on_recheck_and_says_so_once() {
    a_group_that_settles("needs-you", "failed", "needs you").await;
}

#[tokio::test]
async fn a_group_that_reads_dropped_settles_its_card_on_recheck_and_says_so_once() {
    a_group_that_settles("dropped", "failed", "dropped").await;
}

#[tokio::test]
async fn a_group_that_settled_inside_its_start_settles_the_card_at_once() {
    let fx = Fx::new();
    let live = Live::default();
    let made = live.clone();
    let h = group_hub(
        &fx,
        &live,
        Over {
            start_child: Some(Arc::new(move |_, _, _, _| {
                let made = made.clone();
                Box::pin(async move {
                    let g =
                        group(json!({ "state": "needs-you", "reason": "nothing to pick from" }));
                    *lock(&made) = Some(g.clone());
                    Ok(ChildStart::Group(g))
                })
            })),
            ..Over::default()
        },
    );
    fx.coordinator(json!({ "status": "idle" }));
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "action": "ask", "times": 2 }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(so(fx.card("t1")), at("failed", "needs you"));
}

#[tokio::test]
async fn a_group_card_whose_winner_was_picked_lands_later_and_the_card_after_it_starts() {
    let fx = Fx::new();
    let live = Live::default();
    let h = group_hub(&fx, &live, Over::default());
    fx.coordinator(json!({ "status": "idle" }));
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "action": "ask", "times": 2 })), task(json!({ "title": "two", "after": ["t1"] }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    *lock(&live) = Some(group(json!({ "state": "picked", "expectedMembers": 2 })));
    h.recheck();
    h.idle().await;
    assert_eq!(so(fx.card("t1")), at("done", "winner picked"));
    assert_eq!(so(fx.card("t2")), at("queued", "waits for t1"));
    *lock(&live) = Some(group(json!({ "state": "landed", "expectedMembers": 2 })));
    h.recheck();
    h.idle().await;
    assert_eq!(so(fx.card("t1")), at("done", "landed"));
    assert_eq!(so(fx.card("t2")).0, "running");
}

#[tokio::test]
async fn a_group_card_whose_picked_winner_is_dropped_fails_and_the_card_after_it_hears_it_is_blocked()
 {
    let fx = Fx::new();
    let live = Live::default();
    let h = group_hub(&fx, &live, Over::default());
    fx.coordinator(json!({ "status": "idle" }));
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "action": "ask", "times": 2 })), task(json!({ "title": "two", "after": ["t1"] }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    {
        let _turn = h.turn();
        *lock(&live) = Some(group(json!({ "state": "picked", "expectedMembers": 2 })));
        h.recheck();
    }
    h.idle().await;
    let t1 = fx.card("t1").expect("no t1");
    {
        let _turn = h.turn();
        *lock(&live) = Some(group(json!({ "state": "dropped", "expectedMembers": 2 })));
        h.recheck();
    }
    h.idle().await;
    assert_eq!(so(fx.card("t1")), at("failed", "dropped"));
    assert_eq!(
        so(fx.card("t2")),
        at("queued", "waits for t1, which failed")
    );
    let t2 = fx.card("t2").expect("no t2");
    let heard = hear_all(&fx, &h).await;
    assert_eq!(said_as(&heard, &late_fail_note(&t1, "dropped")), 1);
    // a group card has no branch a run could reopen it on
    assert_eq!(
        said_as(
            &heard,
            &blocked_note(&t2, "waits for t1, which failed", None, None)
        ),
        1
    );
}

#[tokio::test]
async fn a_group_card_whose_group_needs_eric_is_read_again_he_picks_a_winner_and_lands_it_and_the_card_after_it_starts()
 {
    let fx = Fx::new();
    let live = Live::default();
    let h = group_hub(&fx, &live, Over::default());
    fx.coordinator(json!({ "status": "idle" }));
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "action": "ask", "times": 2 })), task(json!({ "title": "two", "after": ["t1"] }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    {
        let _turn = h.turn();
        *lock(&live) = Some(group(
            json!({ "state": "needs-you", "reason": "the reviewers split", "expectedMembers": 2 }),
        ));
        h.recheck();
    }
    h.idle().await;
    assert_eq!(so(fx.card("t1")), at("failed", "needs you"));
    assert_eq!(
        so(fx.card("t2")),
        at("queued", "waits for t1, whose group needs Eric")
    );
    {
        let _turn = h.turn();
        *lock(&live) = Some(group(json!({ "state": "picked", "expectedMembers": 2 })));
        h.recheck();
        h.recheck();
    }
    h.idle().await;
    assert_eq!(so(fx.card("t1")), at("done", "winner picked"));
    assert_eq!(so(fx.card("t2")), at("queued", "waits for t1"));
    {
        let _turn = h.turn();
        *lock(&live) = Some(group(json!({ "state": "landed", "expectedMembers": 2 })));
        h.recheck();
    }
    h.idle().await;
    assert_eq!(so(fx.card("t1")), at("done", "landed"));
    assert_eq!(so(fx.card("t2")).0, "running");
    let heard = hear_all(&fx, &h).await;
    assert_eq!(saying(&heard, "outcome: winner picked").len(), 1);
    assert!(saying(&heard, "stays queued").is_empty());
}

#[tokio::test]
async fn a_group_card_whose_group_needed_eric_and_was_dropped_fails_dropped_and_the_card_after_it_hears_it_is_blocked()
 {
    let fx = Fx::new();
    let live = Live::default();
    let h = group_hub(&fx, &live, Over::default());
    fx.coordinator(json!({ "status": "idle" }));
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "action": "ask", "times": 2 })), task(json!({ "title": "two", "after": ["t1"] }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    {
        let _turn = h.turn();
        *lock(&live) = Some(group(
            json!({ "state": "needs-you", "reason": "the reviewers split", "expectedMembers": 2 }),
        ));
        h.recheck();
    }
    h.idle().await;
    let t1 = fx.card("t1").expect("no t1");
    {
        let _turn = h.turn();
        *lock(&live) = Some(group(json!({ "state": "dropped", "expectedMembers": 2 })));
        h.recheck();
    }
    h.idle().await;
    assert_eq!(so(fx.card("t1")), at("failed", "dropped"));
    assert_eq!(
        so(fx.card("t2")),
        at("queued", "waits for t1, which failed")
    );
    let t2 = fx.card("t2").expect("no t2");
    let heard = hear_all(&fx, &h).await;
    assert_eq!(said_as(&heard, &late_fail_note(&t1, "dropped")), 1);
    assert_eq!(
        said_as(
            &heard,
            &blocked_note(&t2, "waits for t1, which failed", None, None)
        ),
        1
    );
    // dropped is the group's last word: read again, nothing more is said
    h.recheck();
    let heard = hear_all(&fx, &h).await;
    assert_eq!(said_as(&heard, &late_fail_note(&t1, "dropped")), 1);
}

#[tokio::test]
async fn a_group_the_backend_no_longer_keeps_fails_its_card() {
    let fx = Fx::new();
    let live = Live::default();
    let h = group_hub(&fx, &live, Over::default());
    fx.coordinator(json!({ "status": "idle" }));
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "action": "ask", "times": 2 }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    *lock(&live) = None;
    h.recheck();
    assert_eq!(
        so(fx.card("t1")),
        at("failed", "its group is no longer kept")
    );
}
