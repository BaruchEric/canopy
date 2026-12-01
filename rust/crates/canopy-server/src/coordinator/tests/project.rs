//! `describe("a project card (FR-067 plan 3)")`.

use super::*;

const HOLD: &str = "waiting for capacity: the 5-hour window is spent (resets 15:00)";

/// The fake incubator: the describe's `sprouts`, `making`, `projects` and `k`.
#[derive(Default)]
struct Inc {
    /// the sprouts the fake incubator holds, by id
    sprouts: Mutex<HashMap<String, Value>>,
    /// how the next sprout a start makes reads when create answers
    making: Mutex<Value>,
    /// every card a start made a project of, `<coordinator>:<card>`
    projects: Mutex<Vec<String>>,
    k: AtomicUsize,
}

impl Inc {
    /// `beforeEach`: an incubator that holds nothing.
    fn new() -> Arc<Inc> {
        Arc::new(Inc::default())
    }

    /// `sprouts.get(id)`
    fn get(&self, id: &str) -> Option<Value> {
        lock(&self.sprouts).get(id).cloned()
    }

    /// `sprouts.set(s.id, s)`
    fn set(&self, sprout: Value) {
        lock(&self.sprouts).insert(id_of(&sprout).to_string(), sprout);
    }

    /// `sprouts.delete(id)`
    fn delete(&self, id: &str) {
        lock(&self.sprouts).remove(id);
    }

    /// `sp_${String(++k).padStart(12, "0")}`
    fn next_id(&self) -> String {
        format!("sp_{:012}", self.k.fetch_add(1, Ordering::SeqCst) + 1)
    }

    fn projects(&self) -> Vec<String> {
        lock(&self.projects).clone()
    }
}

/// `project()`: a plan's project task.
fn project(over: Value) -> Value {
    let mut p = json!({ "title": "Shop", "note": "a tiny shop", "action": "project" });
    merge(&mut p, &over);
    p
}

/// `projectHub()`: a hub whose start makes a sprout in a fake incubator,
/// `sp_000000000001` first, and whose `sprout` reads that incubator.
fn project_hub(fx: &Arc<Fx>, inc: &Arc<Inc>, mut over: Over) -> Arc<CoordinatorHub> {
    if over.start_project.is_none() {
        let inc = inc.clone();
        over.start_project = Some(Arc::new(move |_, coord_id, t| {
            let inc = inc.clone();
            Box::pin(async move {
                lock(&inc.projects).push(format!("{coord_id}:{}", id_of(&t)));
                let mut sprout = json!({ "id": inc.next_id(), "slug": "shop", "status": "queued" });
                merge(&mut sprout, &lock(&inc.making));
                inc.set(sprout.clone());
                Ok(sprout)
            })
        }));
    }
    if over.sprout.is_none() {
        let inc = inc.clone();
        over.sprout = Some(Arc::new(move |_, id| inc.get(id)));
    }
    hub(fx, over)
}

/// `move()`: the incubator moves a sprout and tells the hub, as its onChange does.
fn moves(h: &CoordinatorHub, inc: &Inc, id: &str, over: Value) {
    let mut next = inc.get(id).unwrap_or_else(|| panic!("no sprout {id}"));
    merge(&mut next, &over);
    inc.set(next.clone());
    h.on_sprout(&next);
}

/// `hearAll()`: every note said so far, after the coordinator went idle as
/// often as it takes.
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

/// `expect(card).toMatchObject(want)`: the card holds each of `want`'s fields.
#[track_caller]
fn holds(card: Option<Value>, want: Value) {
    let card = card.expect("the card");
    for (k, v) in want.as_object().expect("the fields to hold") {
        assert_eq!(card.get(k), Some(v), "{k} of {card}");
    }
}

/// each card's state and outcome, in the board's order
fn states(cards: Vec<Value>) -> Vec<(String, Option<String>)> {
    cards.into_iter().map(|t| so(Some(t))).collect()
}

#[tokio::test]
async fn start_the_card_goes_running_with_its_sprout_and_no_run_and_starts_while_three_plain_cards_work()
 {
    let fx = Fx::new();
    let inc = Inc::new();
    let h = project_hub(&fx, &inc, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two" })), task(json!({ "title": "three", "repo": "api" })), task(json!({ "title": "four" })), project(json!({}))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    let got: Vec<Value> = fx
        .cards()
        .iter()
        .map(|t| json!([t["id"], t["state"]]))
        .collect();
    assert_eq!(
        Value::Array(got),
        json!([
            ["t1", "running"],
            ["t2", "running"],
            ["t3", "running"],
            ["t4", "queued"],
            ["t5", "running"],
        ])
    );
    holds(
        fx.card("t5"),
        json!({ "action": "project", "repo": "~goal", "sprout": "sp_000000000001", "outcome": "in the incubator: queued" }),
    );
    assert!(fx.card("t5").unwrap().get("run").is_none());
    assert_eq!(inc.projects(), ["co1:t5"]);
    let tasks: Vec<String> = fx
        .started()
        .iter()
        .map(|x| s(x, "task").unwrap_or("").to_string())
        .collect();
    assert_eq!(tasks, ["t1", "t2", "t3"]);
    // the fourth plain card waits for a place in the goal, which has no words
    assert!(fx.card("t4").unwrap().get("outcome").is_none());
}

#[tokio::test]
async fn a_queued_project_cards_wait_words_come_only_from_held_and_after_a_full_goal_never_gives_it_a_slots_words()
 {
    let fx = Fx::new();
    let inc = Inc::new();
    lock(&fx.full).insert("~goal".into());
    // a project card's own outcome as its start is asked for
    let asked: Arc<Mutex<Vec<Option<Value>>>> = Arc::default();
    let (kept, made) = (asked.clone(), inc.clone());
    let h = project_hub(
        &fx,
        &inc,
        Over {
            start_project: Some(Arc::new(move |ctx, coord_id, t| {
                let (asked, inc) = (kept.clone(), made.clone());
                Box::pin(async move {
                    let outcome = ctx
                        .fx
                        .card_of(id_of(&t), &coord_id)
                        .and_then(|c| c.get("outcome").cloned());
                    lock(&asked).push(outcome);
                    let sprout = json!({ "id": inc.next_id(), "slug": "shop", "status": "queued" });
                    inc.set(sprout.clone());
                    Ok(sprout)
                })
            })),
            ..Over::default()
        },
    );
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), project(json!({ "after": ["t1"] })), project(json!({ "title": "Blog" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(*lock(&asked), [None]);
    assert_eq!(ids(&fx.cards()), ["t1", "t2", "t3"]);
    assert!(fx.card("t1").unwrap().get("outcome").is_none());
    assert_eq!(
        states(fx.cards()),
        [
            ("running".to_string(), None),
            ("queued".to_string(), Some("waits for t1".to_string())),
            (
                "running".to_string(),
                Some("in the incubator: queued".to_string())
            ),
        ]
    );
    fx.post(&h, "hold", json!({ "run": "co1", "held": true }))
        .await;
    h.idle().await;
    assert_eq!(
        so(fx.card("t2")),
        ("queued".into(), Some("the goal is held".into()))
    );
}

#[tokio::test]
async fn a_sprout_already_clarifying_with_questions_when_create_answers_leaves_the_card_running_with_the_needs_you_words_and_one_note()
 {
    let fx = Fx::new();
    let inc = Inc::new();
    *lock(&inc.making) = json!({ "status": "clarifying", "questions": [{ "question": "who buys?", "header": "buyer", "options": [], "multiSelect": false }] });
    let h = project_hub(&fx, &inc, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [project(json!({}))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    const WAITS: &str = "the project waits on your answers in the incubator";
    holds(
        fx.card("t1"),
        json!({ "state": "running", "sprout": "sp_000000000001", "outcome": WAITS }),
    );
    {
        let _turn = h.turn();
        // the same status again, as onChange sends on every change, says nothing more
        moves(&h, &inc, "sp_000000000001", json!({}));
        h.recheck();
    }
    let about = |heard: Vec<String>| -> Vec<String> {
        heard
            .into_iter()
            .filter(|x| x.starts_with("canopy: task t1 (new project"))
            .collect()
    };
    let heard = about(hear_all(&fx, &h).await);
    assert_eq!(
        heard,
        [
            "canopy: task t1 (new project \"Shop\") needs Eric: the project waits on Eric's answers in the incubator"
        ]
    );
    {
        let _turn = h.turn();
        // a wait that is not on Eric says nothing; the next one on him says it again
        moves(
            &h,
            &inc,
            "sp_000000000001",
            json!({ "status": "building", "questions": [] }),
        );
        assert_eq!(
            fx.card("t1").unwrap()["outcome"],
            json!("in the incubator: building")
        );
        moves(
            &h,
            &inc,
            "sp_000000000001",
            json!({ "status": "parked", "parked": "tests failed" }),
        );
    }
    let mut want = heard.clone();
    want.push(
        "canopy: task t1 (new project \"Shop\") needs Eric: the project is parked: tests failed"
            .to_string(),
    );
    assert_eq!(about(hear_all(&fx, &h).await), want);
}

#[tokio::test]
async fn review_focus_2_a_sprout_that_moved_after_create_answered_before_the_card_held_its_id_is_read_again_at_the_start()
 {
    let fx = Fx::new();
    let inc = Inc::new();
    let made = inc.clone();
    let h = project_hub(
        &fx,
        &inc,
        Over {
            start_project: Some(Arc::new(move |ctx, coord_id, t| {
                let inc = made.clone();
                Box::pin(async move {
                    lock(&inc.projects).push(format!("{coord_id}:{}", id_of(&t)));
                    let sprout =
                        json!({ "id": "sp_000000000001", "slug": "shop", "status": "queued" });
                    // the incubator moved on and told a hub that had no card holding it yet
                    let mut moved = sprout.clone();
                    merge(&mut moved, &json!({ "status": "approving" }));
                    inc.set(moved.clone());
                    ctx.hub.on_sprout(&moved);
                    Ok(sprout)
                })
            })),
            ..Over::default()
        },
    );
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [project(json!({}))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    holds(
        fx.card("t1"),
        json!({ "state": "running", "sprout": "sp_000000000001", "outcome": "the project waits on your yes in the incubator" }),
    );
    // dismissed before the card held its id: the card fails at once
    fx.coordinator(json!({ "id": "co2" }));
    let gone = project_hub(
        &fx,
        &inc,
        Over {
            start_project: Some(Arc::new(|_, _, _| {
                Box::pin(async {
                    Ok(json!({ "id": "sp_00000000000f", "slug": "blog", "status": "queued" }))
                })
            })),
            ..Over::default()
        },
    );
    fx.post(
        &gone,
        "plan",
        json!({ "run": "co2", "tasks": [project(json!({}))] }),
    )
    .await;
    fx.post(&gone, "start", json!({ "run": "co2" })).await;
    gone.idle().await;
    holds(
        fx.card_of("t1", "co2"),
        json!({ "state": "failed", "sprout": "sp_00000000000f", "outcome": "the project was dismissed" }),
    );
}

#[tokio::test]
async fn a_goal_that_ends_leaves_its_running_project_card_to_settle_on_its_sprout_with_nothing_said()
 {
    let fx = Fx::new();
    let inc = Inc::new();
    let h = project_hub(&fx, &inc, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [project(json!({})), project(json!({ "title": "Blog", "after": ["t1"] }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    {
        let _turn = h.turn();
        let co = fx.edit_run("co1", |co| co["status"] = json!("stopped"));
        h.on_run(&co);
    }
    h.idle().await;
    let got: Vec<String> = fx.cards().iter().map(|t| state_of(t).to_string()).collect();
    assert_eq!(got, ["running", "dropped"]);
    moves(&h, &inc, "sp_000000000001", json!({ "status": "live" }));
    h.idle().await;
    assert_eq!(
        states(fx.cards()),
        [
            ("done".to_string(), Some("live as shop".to_string())),
            ("dropped".to_string(), None),
        ]
    );
    assert!(fx.card("t2").unwrap().get("outcome").is_none());
    // were a note kept for the ended goal, it would be said once the goal is idle
    fx.go_idle(&h, "co1");
    h.idle().await;
    assert!(fx.said().is_empty());
    assert_eq!(inc.projects(), ["co1:t1"]);
}

#[tokio::test]
async fn onsprout_live_settles_the_card_done_with_a_note_and_the_card_after_it_starts() {
    let fx = Fx::new();
    let inc = Inc::new();
    let h = project_hub(&fx, &inc, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [project(json!({})), task(json!({ "after": ["t1"] }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(
        so(fx.card("t2")),
        ("queued".into(), Some("waits for t1".into()))
    );
    moves(
        &h,
        &inc,
        "sp_000000000001",
        json!({ "status": "live", "privateRepo": "BaruchEric/shop" }),
    );
    h.idle().await;
    assert_eq!(
        so(fx.card("t1")),
        ("done".into(), Some("live as shop, BaruchEric/shop".into()))
    );
    holds(fx.card("t2"), json!({ "state": "running", "run": "c1" }));
    assert!(
        hear_all(&fx, &h).await.contains(
            &[
                "canopy: a task you started has settled",
                "task t1: Shop (new project)",
                "outcome: done",
                "result: live as shop, BaruchEric/shop"
            ]
            .join("\n")
        )
    );
}

#[tokio::test]
async fn onsprout_rejected_fails_its_card_and_onsproutgone_fails_a_running_one_dismissed_neither_touches_another_card_or_another_goal()
 {
    let fx = Fx::new();
    let inc = Inc::new();
    fx.coordinator(json!({ "id": "co2" }));
    let h = project_hub(&fx, &inc, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [project(json!({})), project(json!({ "title": "Blog" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    fx.post(
        &h,
        "plan",
        json!({ "run": "co2", "tasks": [project(json!({ "title": "Wiki" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co2" })).await;
    h.idle().await;
    let sprouts: Vec<Value> = [fx.card("t1"), fx.card("t2"), fx.card_of("t1", "co2")]
        .into_iter()
        .map(|c| c.expect("the card")["sprout"].clone())
        .collect();
    assert_eq!(
        Value::Array(sprouts),
        json!(["sp_000000000001", "sp_000000000002", "sp_000000000003"])
    );
    let queued = || {
        (
            "running".to_string(),
            Some("in the incubator: queued".to_string()),
        )
    };
    let rejected = || {
        (
            "failed".to_string(),
            Some("the project was rejected".to_string()),
        )
    };
    {
        let _turn = h.turn();
        moves(&h, &inc, "sp_000000000001", json!({ "status": "rejected" }));
        assert_eq!(so(fx.card("t1")), rejected());
        assert_eq!(so(fx.card("t2")), queued());
        assert_eq!(so(fx.card_of("t1", "co2")), queued());
        inc.delete("sp_000000000002");
        h.on_sprout_gone("sp_000000000002");
        assert_eq!(
            so(fx.card("t2")),
            ("failed".into(), Some("the project was dismissed".into()))
        );
        assert_eq!(so(fx.card("t1")), rejected());
        assert_eq!(so(fx.card_of("t1", "co2")), queued());
        // a settled card holding a sprout that goes stays as it settled
        h.on_sprout_gone("sp_000000000001");
        assert_eq!(
            fx.card("t1").unwrap()["outcome"],
            json!("the project was rejected")
        );
    }
    let heard = hear_all(&fx, &h).await;
    assert!(
        heard.contains(
            &[
                "canopy: a task you started has settled",
                "task t1: Shop (new project)",
                "outcome: failed",
                "result: the project was rejected"
            ]
            .join("\n")
        )
    );
    assert!(
        heard.contains(
            &[
                "canopy: a task you started has settled",
                "task t2: Blog (new project)",
                "outcome: failed",
                "result: the project was dismissed"
            ]
            .join("\n")
        )
    );
}

#[tokio::test]
async fn recheck_settles_a_card_whose_sprout_went_live_or_handed_off_a_running_project_card_never_fails_for_a_run_no_longer_kept()
 {
    let fx = Fx::new();
    let inc = Inc::new();
    let h = project_hub(&fx, &inc, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [project(json!({})), project(json!({ "title": "Blog" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    h.recheck();
    let queued = || {
        (
            "running".to_string(),
            Some("in the incubator: queued".to_string()),
        )
    };
    assert_eq!(states(fx.cards()), [queued(), queued()]);
    // the incubator moved and the hub never heard: recheck reads it again
    for (id, status) in [
        ("sp_000000000001", "live"),
        ("sp_000000000002", "handed-off"),
    ] {
        let mut sprout = inc.get(id).unwrap_or_else(|| panic!("no {id}"));
        merge(
            &mut sprout,
            &json!({ "status": status, "privateRepo": "BaruchEric/shop" }),
        );
        inc.set(sprout);
    }
    h.recheck();
    assert_eq!(
        so(fx.card("t1")),
        ("done".into(), Some("live as shop, BaruchEric/shop".into()))
    );
    assert_eq!(
        so(fx.card("t2")),
        (
            "done".into(),
            Some("handed off as shop, BaruchEric/shop".into())
        )
    );
}

#[tokio::test]
async fn a_sprout_off_the_incubators_list_on_recheck_leaves_its_card_running_a_dismiss_under_way_may_still_put_it_back_and_only_onsproutgone_fails_the_card()
 {
    let fx = Fx::new();
    let inc = Inc::new();
    let h = project_hub(&fx, &inc, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [project(json!({}))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    let sprout = inc.get("sp_000000000001").expect("no sp_000000000001");
    let id = id_of(&sprout).to_string();
    // a dismiss takes the sprout off the list before its record moves
    inc.delete(&id);
    h.recheck();
    assert_eq!(
        so(fx.card("t1")),
        ("running".into(), Some("in the incubator: queued".into()))
    );
    // the move failed, so the sprout is back, and the next recheck reads it
    let mut back = sprout.clone();
    merge(&mut back, &json!({ "status": "building" }));
    inc.set(back);
    h.recheck();
    assert_eq!(
        so(fx.card("t1")),
        ("running".into(), Some("in the incubator: building".into()))
    );
    // a dismiss that went through tells the hub
    inc.delete(&id);
    h.recheck();
    assert_eq!(so(fx.card("t1")).0, "running");
    h.on_sprout_gone(&id);
    assert_eq!(
        so(fx.card("t1")),
        ("failed".into(), Some("the project was dismissed".into()))
    );
}

#[tokio::test]
async fn a_start_that_throws_fails_the_card_with_its_words_a_hub_with_no_startproject_fails_it_in_its_own_words()
 {
    let fx = Fx::new();
    let inc = Inc::new();
    let h = project_hub(
        &fx,
        &inc,
        Over {
            start_project: Some(Arc::new(|_, _, _| {
                Box::pin(async { Err("NO".to_string()) })
            })),
            ..Over::default()
        },
    );
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [project(json!({}))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(so(fx.card("t1")), ("failed".into(), Some("NO".into())));
    assert!(fx.card("t1").unwrap().get("sprout").is_none());
    assert!(
        hear_all(&fx, &h).await.contains(
            &[
                "canopy: a task you started could not start",
                "task t1: Shop (new project)",
                "outcome: failed",
                "result: NO"
            ]
            .join("\n")
        )
    );

    fx.coordinator(json!({ "id": "co2" }));
    let bare = hub(&fx, Over::default());
    fx.post(
        &bare,
        "plan",
        json!({ "run": "co2", "tasks": [project(json!({}))] }),
    )
    .await;
    fx.post(&bare, "start", json!({ "run": "co2" })).await;
    bare.idle().await;
    assert_eq!(
        so(fx.card_of("t1", "co2")),
        (
            "failed".into(),
            Some("this backend cannot make a project".into())
        )
    );
    assert!(fx.started().is_empty());
}

#[tokio::test]
async fn the_governor_holding_a_plain_card_leaves_a_project_card_free_to_start_and_the_capacity_chip_never_lists_it()
 {
    let fx = Fx::new();
    let inc = Inc::new();
    let h = project_hub(
        &fx,
        &inc,
        Over {
            start_child: Some(Arc::new(|_, _, _, _| {
                Box::pin(async { Ok(ChildStart::Busy(HOLD.into())) })
            })),
            ..Over::default()
        },
    );
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), project(json!({})), task(json!({ "title": "two" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(
        states(fx.cards()),
        [
            ("queued".to_string(), Some(HOLD.to_string())),
            (
                "running".to_string(),
                Some("in the incubator: queued".to_string())
            ),
            ("queued".to_string(), Some(HOLD.to_string())),
        ]
    );
    assert_eq!(ids(&h.held_starts()), ["card:co1:t1", "card:co1:t3"]);
    let refused = h.release("co1", "t2").await.expect_err("t2 is let go");
    assert!(
        refused
            .message
            .contains("card t2 is not waiting for capacity")
    );
}

#[tokio::test]
async fn a_held_goal_starts_no_project_card_and_its_queued_one_says_the_goal_is_held() {
    let fx = Fx::new();
    let inc = Inc::new();
    let h = project_hub(&fx, &inc, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [project(json!({}))] }),
    )
    .await;
    fx.post(&h, "hold", json!({ "run": "co1", "held": true }))
        .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(
        so(fx.card("t1")),
        ("queued".into(), Some("the goal is held".into()))
    );
    assert!(inc.projects().is_empty());
}

#[tokio::test]
async fn the_follow_up_route_refuses_a_project_card() {
    let fx = Fx::new();
    let inc = Inc::new();
    let h = project_hub(
        &fx,
        &inc,
        Over {
            follow_tree: Some(Arc::new(|_, _, _, _, _| {
                Box::pin(async { Ok(ChildResume::Busy("not reached".into())) })
            })),
            ..Over::default()
        },
    );
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [project(json!({}))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(
        fx.post(&h, "followup", json!({ "run": "co1", "id": "t1" }))
            .await,
        (
            409,
            json!({ "error": "t1 is a project; answer it in the incubator" })
        )
    );
    moves(&h, &inc, "sp_000000000001", json!({ "status": "live" }));
    assert_eq!(
        fx.post(
            &h,
            "followup",
            json!({ "run": "co1", "id": "t1", "note": "also y" })
        )
        .await,
        (
            409,
            json!({ "error": "t1 is a project; answer it in the incubator" })
        )
    );
}

#[tokio::test]
async fn the_plan_and_tasks_routes_refuse_a_project_card_in_the_backends_own_words() {
    const NO: &str = "the incubator's stages are off";
    let fx = Fx::new();
    let inc = Inc::new();
    let h = project_hub(
        &fx,
        &inc,
        Over {
            projects: Some(Arc::new(|_| Some(NO.to_string()))),
            ..Over::default()
        },
    );
    assert_eq!(
        fx.post(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({})), project(json!({}))] })
        )
        .await,
        (400, json!({ "error": format!("tasks[1]: {NO}") }))
    );
    fx.edit_run("co1", |co| {
        co["tasks"] = json!([{ "id": "t1", "title": "Shop", "repo": "~goal", "note": "a tiny shop", "action": "project", "state": "proposed" }]);
    });
    assert_eq!(
        fx.post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t1", "title": "Store" })
        )
        .await,
        (400, json!({ "error": format!("t1: {NO}") }))
    );
    assert_eq!(
        fx.post(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({}))] })
        )
        .await
        .0,
        200
    );
}
