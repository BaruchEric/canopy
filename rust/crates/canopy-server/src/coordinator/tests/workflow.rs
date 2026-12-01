//! `describe("a card that names a workflow")`.

use super::*;

fn states(cards: &[Value]) -> Vec<String> {
    cards.iter().map(|t| state_of(t).to_string()).collect()
}

/// each card's state and outcome, as `[t.state, t.outcome]` reads them
fn outcomes(cards: Vec<Value>) -> Vec<(String, Option<String>)> {
    cards.into_iter().map(|t| so(Some(t))).collect()
}

/// the fields of a card that `toMatchObject` names, as the card holds them
fn part(card: Option<Value>, keys: &[&str]) -> Value {
    let card = card.expect("the card");
    Value::Object(
        keys.iter()
            .filter_map(|k| card.get(*k).map(|v| (k.to_string(), v.clone())))
            .collect(),
    )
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

/// `flowOf()`: a card's flow.
fn flow_of(fx: &Fx, task_id: &str) -> Value {
    fx.card(task_id)
        .and_then(|c| s(&c, "flow").map(String::from))
        .and_then(|f| fx.flow(&f))
        .unwrap_or_else(|| panic!("{task_id} has no flow"))
}

/// `move()`: the card's flow moves, as the flows' change fan-out tells the hub
fn move_flow(
    fx: &Fx,
    h: &CoordinatorHub,
    task_id: &str,
    status: &str,
    state: Option<&str>,
    over: Value,
) -> Value {
    let mut f = flow_of(fx, task_id);
    f["status"] = json!(status);
    if matches!(status, "done" | "failed" | "stopped") {
        f["endedAt"] = json!(fx.clock());
    } else if let Some(m) = f.as_object_mut() {
        m.shift_remove("endedAt");
    }
    if let Some(state) = state
        && f.get("branch").is_some_and(|b| !b.is_null())
    {
        f["branch"]["state"] = json!(state);
    }
    merge(&mut f, &over);
    fx.set_flow(f.clone());
    h.on_flow(&f);
    f
}

/// the landing queue's entry for a branch
fn entry_on(b: &Value, state: &str) -> Value {
    json!({ "id": s(b, "origin").unwrap_or(""), "repoId": "web", "repoPath": "/r/web", "branch": s(b, "name").unwrap_or(""), "target": "main", "dir": s(b, "dir").unwrap_or(""), "note": "n", "state": state, "tries": 0, "queuedAt": 1, "updatedAt": 1 })
}

/// `flowEntry()`: what the landing queue says of the card's flow's branch
fn flow_entry(fx: &Fx, task_id: &str, state: &str) -> Value {
    let b = flow_of(fx, task_id)
        .get("branch")
        .cloned()
        .unwrap_or(Value::Null);
    entry_on(&b, state)
}

/// `flowEntryOf()`: the same by the flow's id, once the flow is no longer kept
fn flow_entry_of(flow_id: &str, state: &str) -> Value {
    entry_on(&branch(flow_id, "working"), state)
}

/// `parentless()`: a run on the card's flow's branch that names no parent: a
/// landing or PR fix, whose record the flow's last step run left with none
fn parentless(fx: &Fx, over: Value) -> Value {
    let mut r = json!({ "id": format!("fx{}", fx.next_n()), "repoId": "web", "action": "ask", "status": "working", "startedAt": fx.clock(), "steps": [], "note": "fix it", "branch": branch("fl1", "working") });
    merge(&mut r, &over);
    fx.set_run(r.clone());
    r
}

#[tokio::test]
async fn a_start_answering_a_flow_sets_the_cards_flow_and_branch_and_the_flow_counts_as_one_working_child()
 {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "workflow": "review" })), task(json!({ "title": "two" })), task(json!({ "title": "three" })), task(json!({ "title": "four" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    assert_eq!(
        part(fx.card("t1"), &["state", "flow", "branch", "work"]),
        json!({ "state": "running", "flow": "fl1", "branch": "br-fl1", "work": "w-test2345" })
    );
    assert!(fx.card("t1").unwrap().get("run").is_none());
    assert_eq!(
        states(&fx.cards()),
        ["running", "running", "running", "queued"]
    );
    move_flow(&fx, &h, "t1", "gated", None, json!({}));
    h.idle().await;
    assert_eq!(so(fx.card("t4")).0, "queued");
    // a flow that ended and waits on the landing queue holds no place
    move_flow(&fx, &h, "t1", "done", Some("ready"), json!({}));
    h.idle().await;
    assert_eq!(so(fx.card("t4")).0, "running");
}

#[tokio::test]
async fn a_done_flow_whose_branch_is_ready_waits_for_the_landing_entry_then_settles_landed_with_the_flows_note()
 {
    let fx = Fx::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "workflow": "review" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    let t1 = fx.card("t1").expect("no t1");
    // done, its worktree not read yet
    move_flow(&fx, &h, "t1", "done", Some("working"), json!({}));
    h.idle().await;
    assert_eq!(so(fx.card("t1")).0, "running");
    {
        let _turn = h.turn();
        fx.set_branch("fl1", facts(json!({ "verdict": "auto" })));
        move_flow(
            &fx,
            &h,
            "t1",
            "done",
            Some("ready"),
            json!({ "steps": [{ "name": "Build", "status": "passed", "summary": "Built it." }] }),
        );
    }
    h.idle().await;
    assert_eq!(so(fx.card("t1")).0, "running");
    {
        let _turn = h.turn();
        let gate = flow_entry(&fx, "t1", "gate");
        fx.set_branch(
            "fl1",
            facts(json!({ "verdict": "auto", "entry": gate, "entries": [gate] })),
        );
        h.recheck();
    }
    h.idle().await;
    assert_eq!(so(fx.card("t1")).0, "running");
    let landed = {
        let e = flow_entry(&fx, "t1", "landed");
        json!({ "verdict": "auto", "entry": e, "entries": [e] })
    };
    {
        let _turn = h.turn();
        fx.set_branch("fl1", facts(landed.clone()));
        h.recheck();
    }
    h.idle().await;
    assert_eq!(
        part(fx.card("t1"), &["state", "outcome", "flow"]),
        json!({ "state": "done", "outcome": "landed", "flow": "fl1" })
    );
    let said = fx.said();
    let texts: Vec<&str> = said.iter().map(|x| s(x, "text").unwrap_or("")).collect();
    let want = flow_note(&t1, &flow_of(&fx, "t1"), &facts(landed).view().landing());
    assert_eq!(texts, [want]);
    assert!(texts[0].contains("result: review done, Build: Built it."));
}

#[tokio::test]
async fn a_ready_flow_the_queue_never_took_settles_ready_once_overdue_by_the_flows_end() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "workflow": "review" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    move_flow(&fx, &h, "t1", "done", Some("ready"), json!({}));
    h.idle().await;
    assert_eq!(so(fx.card("t1")).0, "running");
    assert_eq!(h.waiting(), 1);
    fx.set_clock(fx.clock() + 1000.0);
    h.recheck();
    assert_eq!(so(fx.card("t1")), ("done".into(), Some("ready".into())));
    assert_eq!(h.waiting(), 0);
}

#[tokio::test]
async fn a_failed_flow_settles_its_card_failed_a_stopped_one_failed_stopped() {
    let fx = Fx::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "workflow": "review" })), task(json!({ "title": "two", "workflow": "review" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    {
        let _turn = h.turn();
        move_flow(
            &fx,
            &h,
            "t1",
            "failed",
            Some("nothing"),
            json!({ "error": "the check failed" }),
        );
        move_flow(&fx, &h, "t2", "stopped", Some("uncommitted"), json!({}));
    }
    h.idle().await;
    assert_eq!(
        outcomes(fx.cards()),
        [
            ("failed".to_string(), Some("failed".to_string())),
            ("failed".to_string(), Some("stopped".to_string())),
        ]
    );
    let heard = hear_all(&fx, &h).await;
    let third: Vec<&str> = heard
        .iter()
        .map(|x| x.split('\n').nth(2).unwrap_or(""))
        .collect();
    assert_eq!(third, ["outcome: failed", "outcome: stopped"]);
}

#[tokio::test]
async fn a_stopped_card_flow_picked_up_puts_the_card_back_to_running_and_it_settles_again() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "workflow": "review" })), task(json!({ "title": "two", "workflow": "review" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    move_flow(&fx, &h, "t1", "stopped", Some("uncommitted"), json!({}));
    move_flow(&fx, &h, "t2", "failed", Some("nothing"), json!({}));
    h.idle().await;
    assert_eq!(so(fx.card("t1")), ("failed".into(), Some("stopped".into())));
    move_flow(&fx, &h, "t1", "working", Some("working"), json!({}));
    h.idle().await;
    assert_eq!(
        part(fx.card("t1"), &["state", "flow"]),
        json!({ "state": "running", "flow": "fl1" })
    );
    assert!(fx.card("t1").unwrap().get("outcome").is_none());
    // a failed flow is not picked up, and its card stays as it settled
    move_flow(&fx, &h, "t2", "working", Some("working"), json!({}));
    h.idle().await;
    assert_eq!(so(fx.card("t2")), ("failed".into(), Some("failed".into())));
    fx.set_branch("fl1", facts(json!({ "verdict": "approve" })));
    move_flow(&fx, &h, "t1", "done", Some("ready"), json!({}));
    h.idle().await;
    assert_eq!(so(fx.card("t1")), ("done".into(), Some("ready".into())));
}

#[tokio::test]
async fn a_flow_cards_step_runs_and_a_card_with_an_active_flow_are_never_adopted() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "workflow": "review" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    let on_its_branch = |over: Value| {
        let mut r = json!({ "id": format!("f{}", fx.next_n()), "repoId": "web", "action": "ask", "status": "working", "startedAt": fx.clock(), "steps": [], "note": "fix it", "parent": "co1", "branch": branch("fl1", "working") });
        merge(&mut r, &over);
        fx.set_run(r.clone());
        h.on_run(&r);
    };
    on_its_branch(json!({}));
    h.idle().await;
    assert_eq!(
        part(fx.card("t1"), &["state", "flow"]),
        json!({ "state": "running", "flow": "fl1" })
    );
    assert!(fx.card("t1").unwrap().get("run").is_none());
    move_flow(&fx, &h, "t1", "failed", Some("nothing"), json!({}));
    h.idle().await;
    assert_eq!(so(fx.card("t1")), ("failed".into(), Some("failed".into())));
    on_its_branch(
        json!({ "flowStep": { "workflow": "review", "step": "Build", "source": "bundled" } }),
    );
    h.idle().await;
    assert_eq!(so(fx.card("t1")), ("failed".into(), Some("failed".into())));
    assert!(fx.card("t1").unwrap().get("run").is_none());
}

#[tokio::test]
async fn a_flow_card_sent_back_reopens_on_a_parentless_run_on_its_branch_settles_again_from_that_run_and_the_card_after_it_starts_once_that_run_lands()
 {
    let fx = Fx::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "workflow": "review" })), task(json!({ "title": "two", "after": ["t1"] }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    {
        let _turn = h.turn();
        let red = flow_entry(&fx, "t1", "red");
        fx.set_branch(
            "fl1",
            facts(json!({ "verdict": "auto", "entry": red, "entries": [red] })),
        );
        move_flow(&fx, &h, "t1", "done", Some("ready"), json!({}));
    }
    h.idle().await;
    assert_eq!(
        part(fx.card("t1"), &["state", "outcome", "flow"]),
        json!({ "state": "failed", "outcome": "sent back", "flow": "fl1" })
    );
    assert_eq!(
        so(fx.card("t2")),
        ("queued".into(), Some("waits for t1, which failed".into()))
    );
    let (landed, fix_id) = {
        let _turn = h.turn();
        let landed = flow_entry(&fx, "t1", "landed");
        let fix = parentless(&fx, json!({}));
        h.on_run(&fix);
        (landed, id_of(&fix).to_string())
    };
    h.idle().await;
    assert_eq!(
        part(fx.card("t1"), &["state", "run", "branch", "work"]),
        json!({ "state": "running", "run": fix_id, "branch": "br-fl1", "work": "w-test2345" })
    );
    assert!(fx.card("t1").unwrap().get("flow").is_none());
    assert!(fx.card("t1").unwrap().get("outcome").is_none());
    assert_eq!(
        so(fx.card("t2")),
        ("queued".into(), Some("waits for t1".into()))
    );
    // the flow's later word no longer reaches the card
    let mut fl = fx.flow("fl1").expect("no fl1");
    merge(&mut fl, &json!({ "status": "done", "endedAt": fx.clock() }));
    h.on_flow(&fl);
    h.idle().await;
    assert_eq!(
        part(fx.card("t1"), &["state", "run"]),
        json!({ "state": "running", "run": fix_id })
    );
    {
        let _turn = h.turn();
        let clock = fx.clock();
        let fix = fx.edit_run(&fix_id, |r| {
            r["status"] = json!("done");
            r["endedAt"] = json!(clock);
            r["branch"] = branch("fl1", "ready");
            r["result"] = json!({ "text": "Fixed the gate.", "durationMs": 1, "turns": 1 });
        });
        fx.set_branch(
            &fix_id,
            facts(json!({ "verdict": "auto", "entry": landed, "entries": [landed] })),
        );
        h.on_run(&fix);
    }
    h.idle().await;
    assert_eq!(
        part(fx.card("t1"), &["state", "outcome", "run"]),
        json!({ "state": "done", "outcome": "landed", "run": fix_id })
    );
    assert_eq!(so(fx.card("t2")).0, "running");
    let heard = hear_all(&fx, &h).await;
    let notes: Vec<&String> = heard
        .iter()
        .filter(|x| x.starts_with("canopy: a task you started has settled"))
        .collect();
    assert_eq!(notes.len(), 2);
    assert!(notes[1].contains("result: Fixed the gate."));
}

#[tokio::test]
async fn a_parentless_run_is_not_adopted_when_it_is_a_flows_step_on_a_branch_no_card_holds_beside_an_active_flow_or_for_a_coordinator_that_ended()
 {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "workflow": "review" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    let before = Value::Array(fx.cards()).to_string();
    // the card's flow is still active
    h.on_run(&parentless(&fx, json!({})));
    h.idle().await;
    assert_eq!(Value::Array(fx.cards()).to_string(), before);
    move_flow(&fx, &h, "t1", "failed", Some("nothing"), json!({}));
    h.idle().await;
    let failed = Value::Array(fx.cards()).to_string();
    h.on_run(&parentless(
        &fx,
        json!({ "flowStep": { "workflow": "review", "step": "Build", "source": "bundled" } }),
    ));
    h.on_run(&parentless(
        &fx,
        json!({ "branch": branch("elsewhere", "working") }),
    ));
    h.idle().await;
    assert_eq!(Value::Array(fx.cards()).to_string(), failed);
    let co = fx.edit_run("co1", |co| co["status"] = json!("stopped"));
    h.on_run(&co);
    h.on_run(&parentless(&fx, json!({})));
    h.idle().await;
    assert_eq!(
        part(fx.card("t1"), &["state", "outcome", "flow"]),
        json!({ "state": "failed", "outcome": "failed", "flow": "fl1" })
    );
    assert!(fx.card("t1").unwrap().get("run").is_none());
}

#[tokio::test]
async fn a_card_flow_picked_up_after_its_coordinator_ended_leaves_the_card_as_it_settled() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "workflow": "review" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    move_flow(&fx, &h, "t1", "stopped", Some("uncommitted"), json!({}));
    h.idle().await;
    let co = fx.edit_run("co1", |co| co["status"] = json!("stopped"));
    h.on_run(&co);
    move_flow(&fx, &h, "t1", "working", Some("working"), json!({}));
    h.idle().await;
    assert_eq!(so(fx.card("t1")), ("failed".into(), Some("stopped".into())));
}

#[tokio::test]
async fn a_flow_the_backend_no_longer_keeps_fails_its_card_on_recheck() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "workflow": "review" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    lock(&fx.flows).clear();
    h.recheck();
    assert_eq!(
        so(fx.card("t1")),
        ("failed".into(), Some("its flow is no longer kept".into()))
    );
}

#[tokio::test]
async fn a_flow_card_whose_ready_branch_waits_for_eric_outside_the_queue_settles_ready_once_its_flow_is_no_longer_kept()
 {
    let fx = Fx::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "workflow": "review" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    // a branch's end is a whole number of milliseconds
    let ended = fx.clock() as i64;
    {
        let _turn = h.turn();
        // the sort has yet to read the branch, so the card waits out the ready wait
        fx.set_branch(
            "fl1",
            facts(json!({ "branchState": "ready", "branchEnded": ended })),
        );
        move_flow(&fx, &h, "t1", "done", Some("ready"), json!({}));
    }
    h.idle().await;
    assert_eq!(so(fx.card("t1")).0, "running");
    {
        let _turn = h.turn();
        // the flows keep only the newest finished records
        lock(&fx.flows).clear();
        h.recheck();
    }
    h.idle().await;
    assert_eq!(so(fx.card("t1")).0, "running");
    {
        let _turn = h.turn();
        // the sort leaves it to Eric, so nothing lands it by itself
        fx.set_branch(
            "fl1",
            facts(json!({ "branchState": "ready", "branchEnded": ended, "verdict": "approve" })),
        );
        h.recheck();
    }
    h.idle().await;
    assert_eq!(so(fx.card("t1")), ("done".into(), Some("ready".into())));
    let heard = hear_all(&fx, &h).await;
    assert_eq!(
        heard
            .iter()
            .filter(|x| x.contains("outcome: ready"))
            .count(),
        1
    );
}

#[tokio::test]
async fn a_flow_card_whose_flow_is_no_longer_kept_and_whose_sort_never_says_settles_ready_once_the_ready_wait_runs_out()
 {
    let fx = Fx::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "workflow": "review" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    fx.set_branch(
        "fl1",
        facts(json!({ "branchState": "ready", "branchEnded": fx.clock() as i64 })),
    );
    move_flow(&fx, &h, "t1", "done", Some("ready"), json!({}));
    lock(&fx.flows).clear();
    h.recheck();
    h.idle().await;
    assert_eq!(so(fx.card("t1")).0, "running");
    fx.set_clock(fx.clock() + 1000.0);
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    h.idle().await;
    assert_eq!(so(fx.card("t1")), ("done".into(), Some("ready".into())));
}

#[tokio::test]
async fn minor_3_a_flow_card_waiting_on_the_queue_whose_flow_is_no_longer_kept_settles_from_its_branch()
 {
    let fx = Fx::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "workflow": "review" })), task(json!({ "title": "two", "workflow": "review" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    {
        let _turn = h.turn();
        let queued = flow_entry(&fx, "t1", "queued");
        fx.set_branch(
            "fl1",
            facts(json!({ "verdict": "auto", "entry": queued, "entries": [queued] })),
        );
        let gate = flow_entry(&fx, "t2", "gate");
        fx.set_branch(
            "fl2",
            facts(json!({ "verdict": "auto", "entry": gate, "entries": [gate] })),
        );
        move_flow(&fx, &h, "t1", "done", Some("ready"), json!({}));
        move_flow(&fx, &h, "t2", "done", Some("ready"), json!({}));
    }
    h.idle().await;
    assert_eq!(states(&fx.cards()), ["running", "running"]);
    let t1 = fx.card("t1").expect("no cards");
    let t2 = fx.card("t2").expect("no cards");
    {
        let _turn = h.turn();
        // the flows keep only the newest finished records
        lock(&fx.flows).clear();
        h.recheck();
    }
    h.idle().await;
    assert_eq!(states(&fx.cards()), ["running", "running"]);
    let landed_entry = flow_entry_of("fl1", "landed");
    let mut red = flow_entry_of("fl2", "red");
    red["reason"] = json!("a gate went red");
    {
        let _turn = h.turn();
        fx.set_branch(
            "fl1",
            facts(json!({ "verdict": "auto", "entry": landed_entry, "entries": [landed_entry] })),
        );
        fx.set_branch(
            "fl2",
            facts(json!({ "verdict": "auto", "entry": red, "entries": [red] })),
        );
        h.recheck();
    }
    h.idle().await;
    assert_eq!(
        outcomes(fx.cards()),
        [
            ("done".to_string(), Some("landed".to_string())),
            ("failed".to_string(), Some("sent back".to_string())),
        ]
    );
    let heard = hear_all(&fx, &h).await;
    assert!(
        heard.contains(&flow_gone_note(
            &t1,
            "landed",
            &facts(json!({ "entry": landed_entry, "entries": [landed_entry] }))
                .view()
                .landing()
        ))
    );
    assert!(
        heard.contains(&flow_gone_note(
            &t2,
            "sent back",
            &facts(json!({ "entry": red, "entries": [red] }))
                .view()
                .landing()
        ))
    );
}

#[tokio::test]
async fn a_flow_card_that_settled_ready_lands_later_through_its_branch() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "workflow": "review" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    fx.set_branch("fl1", facts(json!({ "verdict": "approve" })));
    move_flow(&fx, &h, "t1", "done", Some("ready"), json!({}));
    h.idle().await;
    assert_eq!(so(fx.card("t1")), ("done".into(), Some("ready".into())));
    let landed = flow_entry(&fx, "t1", "landed");
    fx.set_branch(
        "fl1",
        facts(json!({ "verdict": "approve", "entry": landed, "entries": [landed] })),
    );
    h.recheck();
    assert_eq!(so(fx.card("t1")), ("done".into(), Some("landed".into())));
}
