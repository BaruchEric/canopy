//! `describe("a branch flow ending")`, `describe("the coordinator ending")`,
//! `describe("the brief")`, `describe("card fields on the plan and tasks
//! routes")`, `describe("the cards line under each note")`,
//! `describe("holding the goal")` and `describe("start with ids")`.

use super::*;

/// each card's `keys` in a row, as `cards().map((t) => [t.id, t.state])`
/// reads them; a field a card does not have reads null
fn rows(cards: &[Value], keys: &[&str]) -> Value {
    Value::Array(
        cards
            .iter()
            .map(|t| {
                Value::Array(
                    keys.iter()
                        .map(|k| t.get(*k).cloned().unwrap_or(Value::Null))
                        .collect(),
                )
            })
            .collect(),
    )
}

fn states(cards: &[Value]) -> Vec<String> {
    cards.iter().map(|t| state_of(t).to_string()).collect()
}

/// `toMatchObject`: every field `want` names is in `got` with that value; an
/// object within is read the same way, and a list item by item
fn holds(got: &Value, want: &Value) -> bool {
    match (got, want) {
        (Value::Object(g), Value::Object(w)) => {
            w.iter().all(|(k, v)| g.get(k).is_some_and(|x| holds(x, v)))
        }
        (Value::Array(g), Value::Array(w)) => {
            g.len() == w.len() && g.iter().zip(w).all(|(x, v)| holds(x, v))
        }
        _ => got == want,
    }
}

fn assert_holds(got: &Value, want: Value) {
    assert!(holds(got, &want), "{got} does not hold {want}");
}

/// the text of each note said
fn texts(said: &[Value]) -> Vec<String> {
    said.iter()
        .map(|n| s(n, "text").unwrap_or("").to_string())
        .collect()
}

/// the card of each start, in the order they started
fn started_tasks(fx: &Fx) -> Vec<String> {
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
    texts(&fx.said())
}

/* ---------- a branch flow ending ---------- */

#[tokio::test]
async fn pumps_a_coordinator_whose_card_waits_for_a_slot_in_its_repo() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    lock(&fx.full).insert("web".into());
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
    let someone = |over: Value| {
        let mut flow = json!({ "id": "other", "repoId": "web", "workflow": "fix", "verb": "fix", "note": "", "status": "working", "steps": [], "current": 0, "startedAt": 1, "branch": branch("other", "working") });
        merge(&mut flow, &over);
        flow
    };
    h.on_flow(&someone(json!({})));
    h.idle().await;
    assert_eq!(so(fx.card("t1")).0, "queued");
    let mut in_checkout = someone(json!({ "status": "done" }));
    in_checkout
        .as_object_mut()
        .expect("a flow")
        .shift_remove("branch");
    h.on_flow(&in_checkout);
    h.idle().await;
    assert_eq!(so(fx.card("t1")).0, "queued");
    lock(&fx.full).remove("web");
    h.on_flow(&someone(json!({ "status": "done" })));
    h.idle().await;
    assert_eq!(so(fx.card("t1")).0, "running");
}

/* ---------- the coordinator ending ---------- */

#[tokio::test]
async fn drops_its_proposed_and_queued_cards_and_its_waiting_notes_and_leaves_its_children_alone() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.plan_five(&h).await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "title": "six" }))] }),
    )
    .await;
    fx.end(
        &h,
        "t1",
        How {
            status: Some("failed"),
            ..How::default()
        },
    );
    h.idle().await;
    {
        let _turn = h.turn();
        let co = fx.edit_run("co1", |co| co["status"] = json!("stopped"));
        h.on_run(&co);
    }
    h.idle().await;
    assert_eq!(
        rows(&fx.cards(), &["id", "state"]),
        json!([
            ["t1", "failed"],
            ["t2", "running"],
            ["t3", "running"],
            ["t4", "running"],
            ["t5", "dropped"],
            ["t6", "dropped"],
        ])
    );
    assert_eq!(fx.child("t2")["status"], json!("working"));
    // a child that ends later still moves its card, but nothing is said
    fx.end(
        &h,
        "t2",
        How {
            status: Some("failed"),
            ..How::default()
        },
    );
    h.idle().await;
    assert_eq!(so(fx.card("t2")).0, "failed");
    assert!(fx.said().is_empty());
    assert_eq!(fx.started().len(), 4);
}

/* ---------- the brief ---------- */

#[tokio::test]
async fn sends_the_token_names_the_plan_route_and_its_example_is_a_plan_canopy_takes() {
    let brief = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../lib/coordinator.md"
    ))
    .unwrap();
    // the server uses it as is: nothing in it is filled in
    assert!(!brief.contains("{{"));
    assert!(brief.contains(r#"-H "X-Canopy-Token: $CANOPY_TOKEN""#));
    assert!(brief.contains("$CANOPY_API/api/coordinator/plan"));
    assert!(brief.contains("$CANOPY_API/api/trees"));
    assert!(brief.contains(r#""tree""#));
    assert!(brief.contains(r#""project""#));
    // /<<'EOF'\n([\s\S]*?)\n\s*EOF\n/: the heredoc's lines, up to the first
    // line that is EOF alone
    let open = "<<'EOF'\n";
    let example = brief.find(open).map(|at| at + open.len()).and_then(|from| {
        brief[from..]
            .match_indices('\n')
            .find(|(at, _)| brief[from + at + 1..].trim_start().starts_with("EOF\n"))
            .map(|(at, _)| &brief[from..from + at])
    });
    let example = example.expect("no example in the brief");
    let body: Value = serde_json::from_str(example).unwrap();
    let loadouts = LoadoutsInfo::default();
    let taken = validate_plan(
        body.get("tasks").unwrap_or(&Value::Null),
        &PlanContext {
            known: &|_| Some(RepoLocation::Local),
            cards: &[],
            next: 1,
            loadouts: &loadouts,
            workflows: &|_| Vec::new(),
            by: PlanBy::Person,
            files: &[],
            tree_card: &|_| false,
            projects: &|| None,
        },
    );
    assert!(taken.is_ok(), "{taken:?}");
}

/* ---------- card fields on the plan and tasks routes ---------- */

#[tokio::test]
async fn a_plan_takes_equip_workflow_and_after_a_coordinator_names_a_bundled_or_user_workflow_only()
{
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    let own = coord_caller(Some("co1"));
    let ok = fx
        .post_as(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({ "equip": { "loadout": "quick" }, "workflow": "review" })), task(json!({ "title": "two", "after": ["t1"] }))] }),
            Some(&own),
        )
        .await;
    assert_eq!(ok.0, 200);
    assert_holds(
        &Value::Array(fx.cards()),
        json!([
            { "id": "t1", "equip": { "loadout": "quick" }, "workflow": "review" },
            { "id": "t2", "after": ["t1"] },
        ]),
    );
    assert_eq!(
        Value::Array(fx.asked()),
        json!([{ "repo": "web", "withRepo": false }])
    );
    assert_eq!(
        fx.post_as(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({ "workflow": "local" }))] }),
            Some(&own)
        )
        .await,
        (
            400,
            json!({ "error": "tasks[0].workflow: no workflow local for web" })
        )
    );
    assert_eq!(
        fx.post_as(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({ "equip": { "loadout": "quick", "model": "opus" } }))] }),
            Some(&own)
        )
        .await,
        (
            400,
            json!({ "error": "tasks[0].equip: a coordinator names a loadout; its fields are Eric's" })
        )
    );
    assert_eq!(
        fx.post(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({ "equip": { "loadout": "gone" } }))] })
        )
        .await,
        (
            400,
            json!({ "error": "tasks[0].equip.loadout: no loadout gone in kit.json" })
        )
    );
    assert_eq!(
        fx.post(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({ "after": ["t9"] }))] })
        )
        .await,
        (400, json!({ "error": "tasks[0].after: no card t9" }))
    );
    // Eric names the repo's own workflow from the page
    let own = fx
        .post(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({ "workflow": "local", "workflowRepo": true }))] }),
        )
        .await;
    assert_eq!(own.0, 200);
    assert_holds(
        &own.1["added"][0],
        json!({ "workflow": "local", "workflowRepo": true }),
    );
    assert_eq!(
        fx.asked().last(),
        Some(&json!({ "repo": "web", "withRepo": true }))
    );
}

#[tokio::test]
async fn minor_4_a_codex_loadout_on_plan_then_build_or_a_workflow_is_a_400_at_plan_and_edit_time() {
    let fx = Fx::new();
    let h = hub(
        &fx,
        Over {
            loadouts: Some(Arc::new(|_| {
                kit_of(
                    json!({ "base": [], "loadouts": [lo(json!({})), lo(json!({ "name": "cx", "harness": "codex" }))], "errors": [], "servers": [] }),
                )
            })),
            ..Over::default()
        },
    );
    let own = coord_caller(Some("co1"));
    assert_eq!(
        fx.post_as(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({ "equip": { "loadout": "cx" } }))] }),
            Some(&own)
        )
        .await,
        (
            400,
            json!({ "error": "tasks[0].equip.loadout: cx runs codex; plan, then build needs Claude Code" })
        )
    );
    assert_eq!(
        fx.post_as(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({ "action": "ask", "workflow": "review", "equip": { "loadout": "cx" } }))] }),
            Some(&own)
        )
        .await,
        (
            400,
            json!({ "error": "tasks[0].equip.loadout: cx runs codex; a card's flow needs Claude Code" })
        )
    );
    assert_eq!(
        fx.post_as(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({ "action": "ask", "equip": { "loadout": "cx" } }))] }),
            Some(&own)
        )
        .await
        .0,
        200
    );
    assert_eq!(
        fx.post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t1", "action": "propose" })
        )
        .await,
        (
            400,
            json!({ "error": "t1.equip.loadout: cx runs codex; plan, then build needs Claude Code" })
        )
    );
    assert_eq!(fx.card("t1").expect("the card")["action"], json!("ask"));
}

#[tokio::test]
async fn fr_069_none_takes_no_loadout_and_no_fields_eric_names_a_provider_of_the_loadouts_harness_or_default_for_the_login()
 {
    let fx = Fx::new();
    let prov = |id: &str, harness: &str| json!({ "id": id, "note": "", "harness": harness, "machines": null, "central": harness == "claude", "envNames": [], "keys": [], "state": "ok" });
    let info = kit_of(
        json!({ "base": [], "loadouts": [lo(json!({}))], "errors": [], "servers": [], "providers": [prov("gw", "claude"), prov("or", "codex")] }),
    );
    let h = hub(
        &fx,
        Over {
            loadouts: Some(Arc::new(move |_| info.clone())),
            ..Over::default()
        },
    );
    let own = coord_caller(Some("co1"));
    assert_eq!(
        fx.post_as(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({ "equip": { "loadout": "none" } }))] }),
            Some(&own)
        )
        .await
        .0,
        200
    );
    assert_eq!(
        fx.card("t1").expect("the card")["equip"],
        json!({ "loadout": "none" })
    );
    assert_eq!(
        fx.post(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({ "equip": { "loadout": "none", "model": "opus" } }))] })
        )
        .await,
        (
            400,
            json!({ "error": "tasks[0].equip: none takes no fields" })
        )
    );
    assert_eq!(
        fx.post_as(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({ "equip": { "loadout": "quick", "provider": "gw" } }))] }),
            Some(&own)
        )
        .await,
        (
            400,
            json!({ "error": "tasks[0].equip: a coordinator names a loadout; its fields are Eric's" })
        )
    );
    assert_eq!(
        fx.post(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({ "title": "gw", "equip": { "loadout": "quick", "provider": "gw" } }))] })
        )
        .await
        .0,
        200
    );
    assert_eq!(
        fx.card("t2").expect("the card")["equip"],
        json!({ "loadout": "quick", "provider": "gw" })
    );
    assert_eq!(
        fx.post(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({ "title": "login", "equip": { "loadout": "quick", "provider": "default" } }))] })
        )
        .await
        .0,
        200
    );
    assert_eq!(
        fx.card("t3").expect("the card")["equip"],
        json!({ "loadout": "quick", "provider": "default" })
    );
    assert_eq!(
        fx.post(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({ "equip": { "loadout": "quick", "provider": "or" } }))] })
        )
        .await,
        (
            400,
            json!({ "error": "tasks[0].equip.provider: or is a codex provider; quick runs claude" })
        )
    );
    assert_eq!(
        fx.post(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({ "equip": { "loadout": "quick", "provider": "nope" } }))] })
        )
        .await,
        (
            400,
            json!({ "error": "tasks[0].equip.provider: no provider nope in kit.json" })
        )
    );
}

#[tokio::test]
async fn a_proposed_cards_equip_workflow_and_after_change_through_tasks() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two" }))] }),
    )
    .await;
    assert_eq!(
        fx.post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t2", "equip": { "loadout": "quick", "effort": "high" }, "workflow": "local", "workflowRepo": true, "after": ["t1"] })
        )
        .await
        .0,
        200
    );
    assert_holds(
        &fx.card("t2").expect("the card"),
        json!({ "equip": { "loadout": "quick", "effort": "high" }, "workflow": "local", "workflowRepo": true, "after": ["t1"] }),
    );
    assert_eq!(
        fx.post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t1", "after": ["t2"] })
        )
        .await,
        (
            400,
            json!({ "error": "t1.after: t1 and t2 wait for each other" })
        )
    );
    assert_eq!(
        fx.post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t2", "equip": null, "workflow": null, "after": null })
        )
        .await
        .0,
        200
    );
    assert_eq!(
        fx.card("t2"),
        Some(
            json!({ "id": "t2", "title": "two", "repo": "web", "note": "the login form drops the email", "action": "propose", "state": "proposed" })
        )
    );
}

#[tokio::test]
async fn moving_a_card_with_a_workflow_to_another_repo_reads_that_repos_workflows_and_checks_the_workflow_there()
 {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "workflow": "review" })), task(json!({ "title": "two", "workflow": "local", "workflowRepo": true }))] }),
    )
    .await;
    assert_eq!(
        fx.post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t1", "repo": "api" })
        )
        .await
        .0,
        200
    );
    assert_holds(
        &fx.card("t1").expect("the card"),
        json!({ "repo": "api", "workflow": "review" }),
    );
    assert_eq!(
        fx.asked().last(),
        Some(&json!({ "repo": "api", "withRepo": true }))
    );
    assert_eq!(
        fx.post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t2", "repo": "api" })
        )
        .await,
        (
            400,
            json!({ "error": "t2.workflow: no workflow local for api" })
        )
    );
    assert_holds(
        &fx.card("t2").expect("the card"),
        json!({ "repo": "web", "workflow": "local", "workflowRepo": true }),
    );
}

#[tokio::test]
async fn a_queued_card_takes_a_new_loadout_and_after_and_nothing_else_and_may_be_removed() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two", "after": ["t1"] })), task(json!({ "title": "three", "after": ["t1"] }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    assert_eq!(
        rows(&fx.cards(), &["id", "state", "outcome"]),
        json!([
            ["t1", "running", null],
            ["t2", "queued", "waits for t1"],
            ["t3", "queued", "waits for t1"],
        ])
    );
    assert_eq!(
        fx.post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t2", "title": "other" })
        )
        .await,
        (
            409,
            json!({ "error": "t2 is queued; only its loadout and after change" })
        )
    );
    assert_eq!(
        fx.post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t2", "equip": { "loadout": "quick" } })
        )
        .await
        .0,
        200
    );
    assert_holds(
        &fx.card("t2").expect("the card"),
        json!({ "state": "queued", "equip": { "loadout": "quick" } }),
    );
    // taking its after off lets it start
    let off = fx
        .post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t2", "after": [] }),
        )
        .await;
    assert_eq!(off.0, 200);
    h.idle().await;
    assert_eq!(so(fx.card("t2")).0, "running");
    assert!(fx.card("t2").expect("the card").get("after").is_none());
    assert_eq!(
        fx.post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t3", "remove": true })
        )
        .await,
        (200, json!({ "ok": true, "removed": "t3" }))
    );
    assert_eq!(ids(&fx.cards()), ["t1", "t2"]);
}

/* ---------- the cards line under each note ---------- */

#[tokio::test]
async fn a_card_eric_started_alone_settles_while_the_other_stays_proposed_and_the_notes_last_line_says_so()
 {
    let fx = Fx::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two" }))] }),
    )
    .await;
    assert_eq!(
        fx.post(&h, "start", json!({ "run": "co1", "ids": ["t2"] }))
            .await
            .0,
        200
    );
    assert_eq!(
        rows(&fx.cards(), &["id", "state"]),
        json!([["t1", "proposed"], ["t2", "running"]])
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
    let said = fx.said();
    assert_eq!(said.len(), 1);
    assert_eq!(
        s(&said[0], "text").unwrap_or("").split('\n').nth(1),
        Some("task t2: two (repo web)")
    );
    assert_eq!(
        s(&said[0], "cards"),
        Some("cards now: t1 proposed, t2 failed")
    );
}

#[tokio::test]
async fn a_holds_note_carries_the_line_too_read_when_it_is_said() {
    let fx = Fx::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two" }))] }),
    )
    .await;
    fx.post(&h, "hold", json!({ "run": "co1", "held": true }))
        .await;
    h.idle().await;
    assert_eq!(
        rows(&fx.said(), &["text", "cards"]),
        json!([[hold_note(true), "cards now: t1 proposed, t2 proposed"]])
    );
}

/* ---------- holding the goal ---------- */

#[tokio::test]
async fn a_held_goal_queues_its_cards_and_starts_none_resuming_starts_them_the_chat_hears_both() {
    let fx = Fx::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two" }))] }),
    )
    .await;
    assert_eq!(
        fx.post(&h, "hold", json!({ "run": "co1", "held": true }))
            .await,
        (200, json!({ "ok": true, "held": true }))
    );
    assert_eq!(fx.run("co1").expect("co1").get("held"), Some(&json!(true)));
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(
        rows(&fx.cards(), &["state", "outcome"]),
        json!([
            ["queued", "the goal is held"],
            ["queued", "the goal is held"]
        ])
    );
    assert!(fx.started().is_empty());
    assert_eq!(texts(&fx.said()), [hold_note(true)]);
    // a start with ids starts nothing either
    assert_eq!(
        fx.post(&h, "start", json!({ "run": "co1", "ids": ["t1"] }))
            .await
            .0,
        200
    );
    assert!(fx.started().is_empty());
    fx.go_idle(&h, "co1");
    assert_eq!(
        fx.post(&h, "hold", json!({ "run": "co1", "held": false }))
            .await,
        (200, json!({ "ok": true, "held": false }))
    );
    h.idle().await;
    assert!(fx.run("co1").expect("co1").get("held").is_none());
    assert_eq!(
        rows(&fx.cards(), &["state", "outcome"]),
        json!([["running", null], ["running", null]])
    );
    assert_eq!(texts(&fx.said()), [hold_note(true), hold_note(false)]);
}

#[tokio::test]
async fn holding_twice_says_it_once_a_running_child_goes_on() {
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
    fx.post(&h, "hold", json!({ "run": "co1", "held": true }))
        .await;
    fx.post(&h, "hold", json!({ "run": "co1", "held": true }))
        .await;
    assert_eq!(fx.child("t1")["status"], json!("working"));
    assert_eq!(so(fx.card("t1")).0, "running");
    let heard = hear_all(&fx, &h).await;
    assert_eq!(
        heard
            .iter()
            .filter(|t| t.as_str() == hold_note(true))
            .count(),
        1
    );
}

#[tokio::test]
async fn a_coordinators_own_token_cannot_hold_and_held_must_be_true_or_false() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    assert_eq!(
        fx.post_as(
            &h,
            "hold",
            json!({ "run": "co1", "held": true }),
            Some(&coord_caller(Some("co1")))
        )
        .await,
        (
            403,
            json!({ "error": "a coordinator proposes; holding the goal is Eric's" })
        )
    );
    assert_eq!(
        fx.post(&h, "hold", json!({ "run": "co1", "held": "yes" }))
            .await,
        (400, json!({ "error": "held must be true or false" }))
    );
    assert!(fx.run("co1").expect("co1").get("held").is_none());
}

/* ---------- start with ids ---------- */

#[tokio::test]
async fn starts_the_named_cards_only_and_refuses_a_card_that_is_not_there_or_has_started() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two" })), task(json!({ "title": "three" }))] }),
    )
    .await;
    assert_eq!(
        fx.post(&h, "start", json!({ "run": "co1", "ids": ["t1"] }))
            .await
            .0,
        200
    );
    let two = fx
        .post(&h, "start", json!({ "run": "co1", "ids": ["t2"] }))
        .await;
    assert_eq!(two.0, 200);
    assert_eq!(states(&fx.cards()), ["running", "running", "proposed"]);
    assert_eq!(started_tasks(&fx), ["t1", "t2"]);
    assert_eq!(
        fx.post(&h, "start", json!({ "run": "co1", "ids": ["t9"] }))
            .await,
        (404, json!({ "error": "no card t9" }))
    );
    assert_eq!(
        fx.post(&h, "start", json!({ "run": "co1", "ids": ["t1"] }))
            .await,
        (
            409,
            json!({ "error": "t1 is running; only a proposed or queued card starts" })
        )
    );
    assert_eq!(
        fx.post(&h, "start", json!({ "run": "co1", "ids": "t3" }))
            .await,
        (400, json!({ "error": "ids must list card ids" }))
    );
    assert_eq!(so(fx.card("t3")).0, "proposed");
}

#[tokio::test]
async fn a_queued_card_named_goes_before_the_cards_queued_ahead_of_it() {
    let fx = Fx::new();
    lock(&fx.full).insert("web".into());
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two", "repo": "api" })), task(json!({ "title": "three" })), task(json!({ "title": "four", "repo": "api" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    assert_eq!(
        rows(&fx.cards(), &["id", "state"]),
        json!([
            ["t1", "queued"],
            ["t2", "running"],
            ["t3", "queued"],
            ["t4", "running"],
        ])
    );
    lock(&fx.full).remove("web");
    // room for one: t3 goes, t1 waits
    assert_eq!(
        fx.post(&h, "start", json!({ "run": "co1", "ids": ["t3"] }))
            .await
            .0,
        200
    );
    assert_eq!(
        rows(&fx.cards(), &["id", "state"]),
        json!([
            ["t1", "queued"],
            ["t2", "running"],
            ["t3", "running"],
            ["t4", "running"],
        ])
    );
}

#[tokio::test]
async fn a_card_whose_start_is_in_flight_is_neither_edited_nor_removed_and_ends_running_with_its_child()
 {
    let fx = Fx::new();
    // the start says it reached the gate, then waits there until the test opens it
    let at_gate = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    let (reached, held) = (at_gate.clone(), gate.clone());
    let h = hub(
        &fx,
        Over {
            start_child: Some(Arc::new(move |ctx, coord_id, t, _| {
                let (reached, held) = (reached.clone(), held.clone());
                Box::pin(async move {
                    reached.notify_one();
                    held.notified().await;
                    let fx = &ctx.fx;
                    lock(&fx.started).push(json!({ "coord": coord_id, "task": id_of(&t) }));
                    let n = fx.next_n();
                    let c = json!({ "id": format!("c{n}"), "repoId": t.get("repo"), "action": t.get("action"), "status": "working", "startedAt": fx.clock(), "steps": [], "note": t.get("note"), "by": "coordinator", "parent": coord_id, "branch": branch(&format!("c{n}"), "working") });
                    fx.set_run(c.clone());
                    ctx.hub.on_run(&c);
                    Ok(ChildStart::Run(c))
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
    let starting = {
        let (fx, h) = (fx.clone(), h.clone());
        tokio::spawn(async move { fx.post(&h, "start", json!({ "run": "co1" })).await })
    };
    at_gate.notified().await;
    assert_eq!(so(fx.card("t1")).0, "queued");
    assert_eq!(
        fx.post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t1", "remove": true })
        )
        .await,
        (409, json!({ "error": "t1 is starting" }))
    );
    assert_eq!(
        fx.post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t1", "equip": { "loadout": "quick" } })
        )
        .await,
        (409, json!({ "error": "t1 is starting" }))
    );
    gate.notify_one();
    assert_eq!(starting.await.expect("the start").0, 200);
    h.idle().await;
    assert_holds(
        &fx.card("t1").expect("the card"),
        json!({ "state": "running", "run": "c1" }),
    );
    assert!(fx.card("t1").expect("the card").get("equip").is_none());
    assert_eq!(started_tasks(&fx), ["t1"]);
}

#[tokio::test]
async fn a_started_card_records_its_branch() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({}))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    assert_holds(
        &fx.card("t1").expect("the card"),
        json!({ "run": "c1", "branch": "br-c1" }),
    );
}
