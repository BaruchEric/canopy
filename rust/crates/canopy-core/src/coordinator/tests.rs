//! Complete port of `src/core/coordinator.test.ts`, case by case.

use super::*;
use crate::flow::FLEET_CONCURRENCY;
use crate::loadout::{KitProvider, Loadout};
use serde_json::{Map, Value, json};

fn known_default(repo: &str) -> Option<RepoLocation> {
    match repo {
        "web" | "api" => Some(RepoLocation::Local),
        "mini:box" => Some(RepoLocation::Remote),
        _ => None,
    }
}

fn merge(mut base: Value, over: Value) -> Value {
    if let (Some(m), Value::Object(o)) = (base.as_object_mut(), over) {
        m.extend(o);
    }
    base
}

fn task(over: Value) -> Value {
    merge(
        json!({
            "title": "fix the login",
            "repo": "web",
            "note": "the login form drops the email",
            "action": "propose"
        }),
        over,
    )
}

fn filler(n: usize) -> Vec<Value> {
    (0..n)
        .map(|i| {
            json!({
                "id": format!("t{}", i + 1),
                "title": "x",
                "repo": "web",
                "note": "n",
                "action": "ask",
                "state": "done"
            })
        })
        .collect()
}

fn empty_loadouts() -> LoadoutsInfo {
    LoadoutsInfo::default()
}

fn lo(name: &str, harness: &str) -> Loadout {
    Loadout {
        name: name.into(),
        note: String::new(),
        harness: harness.into(),
        model: "default".into(),
        effort: "default".into(),
        skills: vec![],
        mcp: vec![],
        canopy_tools: false,
        provider: None,
    }
}

fn kit_loadouts() -> LoadoutsInfo {
    LoadoutsInfo {
        base: vec![],
        loadouts: vec![lo("quick", "claude"), lo("cx", "codex")],
        errors: vec![],
        servers: vec![],
        defaults: None,
        providers: None,
    }
}

fn no_workflows(_repo: &str) -> Vec<PlanWorkflow> {
    vec![]
}

fn no_tree_card(_repo: &str) -> bool {
    false
}

fn projects_ok() -> Option<String> {
    None
}

fn base_ctx<'a>(
    cards: &'a [Value],
    next: usize,
    loadouts: &'a LoadoutsInfo,
    files: &'a [String],
) -> PlanContext<'a> {
    PlanContext {
        known: &known_default,
        cards,
        next,
        loadouts,
        workflows: &no_workflows,
        by: PlanBy::Person,
        files,
        tree_card: &no_tree_card,
        projects: &projects_ok,
    }
}

fn plan(tasks: Value, have: usize) -> Result<Vec<Value>, String> {
    let cards = filler(have);
    let loadouts = empty_loadouts();
    let files: Vec<String> = vec![];
    let ctx = base_ctx(&cards, have + 1, &loadouts, &files);
    validate_plan(&tasks, &ctx)
}

fn card(id: &str, repo: &str, state: &str) -> Value {
    json!({
        "id": id,
        "title": id,
        "repo": repo,
        "note": "n",
        "action": "ask",
        "state": state
    })
}

fn held(id: &str, over: Value) -> Value {
    merge(card(id, "web", "queued"), over)
}

fn one(over: Value) -> Value {
    merge(
        json!({"title": "t", "repo": "web", "note": "n", "action": "ask"}),
        over,
    )
}

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn branch(over: Value) -> Value {
    merge(
        json!({
            "name": "run/fix-login-ab12cd34",
            "target": "main",
            "base": "abc",
            "dir": "/tmp/w",
            "state": "ready",
            "origin": "ab12cd34"
        }),
        over,
    )
}

fn child(over: Value) -> Value {
    merge(
        json!({
            "id": "c1",
            "repoId": "web",
            "action": "propose",
            "verb": "plan",
            "progress": "planning",
            "expectsChange": true,
            "chat": false,
            "harness": "claude",
            "note": "the login form drops the email",
            "status": "done",
            "startedAt": 1,
            "endedAt": 2,
            "steps": [],
            "prompt": null,
            "result": { "text": "Fixed the form and committed it.", "durationMs": 1, "turns": 1 },
            "branch": branch(json!({})),
            "parent": "co1"
        }),
        over,
    )
}

fn land_entry(over: Value) -> Value {
    merge(
        json!({
            "id": "ab12cd34",
            "repoId": "web",
            "repoPath": "/r/web",
            "branch": "run/fix-login-ab12cd34",
            "target": "main",
            "dir": "/tmp/w",
            "note": "n",
            "state": "queued",
            "tries": 0,
            "queuedAt": 1,
            "updatedAt": 1
        }),
        over,
    )
}

fn done(outcome: &str) -> Option<CardSettlement> {
    Some(CardSettlement {
        state: SettledState::Done,
        outcome: outcome.into(),
    })
}

fn failed(outcome: &str) -> Option<CardSettlement> {
    Some(CardSettlement {
        state: SettledState::Failed,
        outcome: outcome.into(),
    })
}

fn ids_of(tasks: &[Value]) -> Vec<String> {
    tasks
        .iter()
        .map(|t| str_at(t, "id").unwrap_or("").to_string())
        .collect()
}

fn wf(name: &str, from_repo: bool) -> PlanWorkflow {
    PlanWorkflow {
        name: name.into(),
        from_repo,
    }
}

fn strs(xs: &[&str]) -> Vec<String> {
    xs.iter().map(|s| (*s).to_string()).collect()
}

// ---------- validatePlan ----------

#[test]
fn validate_plan_takes_up_to_8_tasks_trimmed() {
    let got = plan(
        json!([
            task(json!({"title": "  fix the login  ", "note": "\n the form \n"})),
            task(json!({"repo": "api", "action": "ask"}))
        ]),
        0,
    );
    assert_eq!(
        got,
        Ok(vec![
            json!({"title": "fix the login", "repo": "web", "note": "the form", "action": "propose"}),
            json!({"title": "fix the login", "repo": "api", "note": "the login form drops the email", "action": "ask"}),
        ])
    );
    let eight: Vec<Value> = (0..MAX_PLAN).map(|_| task(json!({}))).collect();
    assert!(plan(Value::Array(eight), 0).is_ok());
}

#[test]
fn validate_plan_refuses_9_tasks_empty_list_and_non_list() {
    let nine: Vec<Value> = (0..9).map(|_| task(json!({}))).collect();
    assert_eq!(
        plan(Value::Array(nine), 0),
        Err("at most 8 tasks per plan; this one has 9".into())
    );
    assert_eq!(
        plan(json!([]), 0),
        Err("a plan needs at least one task".into())
    );
    assert_eq!(
        plan(json!({"title": "x"}), 0),
        Err("tasks must be a list".into())
    );
}

#[test]
fn validate_plan_refuses_a_plan_past_20_tasks() {
    assert!(plan(json!([task(json!({})), task(json!({}))]), MAX_TASKS - 2).is_ok());
    assert_eq!(
        plan(
            json!([task(json!({})), task(json!({})), task(json!({}))]),
            18
        ),
        Err("a coordinator holds at most 20 tasks; it has 18 and this plan adds 3".into())
    );
}

#[test]
fn validate_plan_names_the_task_and_the_field_it_refuses() {
    assert_eq!(
        plan(
            json!([task(json!({})), task(json!({"repo": "nowhere"}))]),
            0
        ),
        Err("tasks[1].repo: no repo nowhere on this backend".into())
    );
    assert_eq!(
        plan(json!([task(json!({"repo": "mini:box"}))]), 0),
        Err("tasks[0].repo: mini:box is on another host; a task runs in a local repo".into())
    );
    assert_eq!(
        plan(json!([task(json!({"action": "chat"}))]), 0),
        Err("tasks[0].action must be propose, ask or project".into())
    );
    let mut no_action = task(json!({}));
    no_action.as_object_mut().unwrap().shift_remove("action");
    assert_eq!(
        plan(json!([no_action]), 0),
        Err("tasks[0].action must be propose, ask or project".into())
    );
    assert_eq!(
        plan(json!([task(json!({"title": "   "}))]), 0),
        Err("tasks[0].title is empty".into())
    );
    assert_eq!(
        plan(json!([task(json!({"title": "x".repeat(121)}))]), 0),
        Err("tasks[0].title is over 120 characters".into())
    );
    assert_eq!(
        plan(json!([task(json!({"note": ""}))]), 0),
        Err("tasks[0].note is empty".into())
    );
    assert_eq!(
        plan(json!([task(json!({"note": 7}))]), 0),
        Err("tasks[0].note must be text".into())
    );
    assert_eq!(
        plan(json!([task(json!({"note": "x".repeat(4001)}))]), 0),
        Err("tasks[0].note is over 4000 characters".into())
    );
    assert_eq!(
        plan(json!([task(json!({"repo": 3}))]), 0),
        Err("tasks[0].repo must be a repo id".into())
    );
    assert_eq!(
        plan(json!(["fix it"]), 0),
        Err("tasks[0] must be an object".into())
    );
    assert!(
        plan(
            json!([task(
                json!({"title": "x".repeat(120), "note": "y".repeat(4000)})
            )]),
            0
        )
        .is_ok()
    );
}

// ---------- nextToStart ----------

#[test]
fn next_to_start_3_at_once_is_the_fleets_cap() {
    assert_eq!(COORD_AT_ONCE, FLEET_CONCURRENCY);
}

#[test]
fn next_to_start_starts_queued_cards_in_order_up_to_3_working() {
    let tasks = vec![
        card("t1", "web", "queued"),
        card("t2", "api", "queued"),
        card("t3", "web", "queued"),
        card("t4", "api", "queued"),
        card("t5", "web", "queued"),
    ];
    let mut never = |_: &str, _: usize| false;
    assert_eq!(
        ids_of(&next_to_start(
            &tasks,
            &mut NextToStartCtx {
                working: 0,
                repo_full: &mut never,
                cards: &tasks,
                held: false,
                first: &[]
            }
        )),
        ["t1", "t2", "t3"]
    );
    assert_eq!(
        ids_of(&next_to_start(
            &tasks,
            &mut NextToStartCtx {
                working: 2,
                repo_full: &mut never,
                cards: &tasks,
                held: false,
                first: &[]
            }
        )),
        ["t1"]
    );
    assert!(
        next_to_start(
            &tasks,
            &mut NextToStartCtx {
                working: 3,
                repo_full: &mut never,
                cards: &tasks,
                held: false,
                first: &[]
            }
        )
        .is_empty()
    );
}

#[test]
fn next_to_start_passes_over_cards_that_are_not_queued() {
    let tasks = vec![
        card("t1", "web", "proposed"),
        card("t2", "web", "running"),
        card("t3", "web", "done"),
        card("t4", "web", "queued"),
    ];
    let mut never = |_: &str, _: usize| false;
    assert_eq!(
        ids_of(&next_to_start(
            &tasks,
            &mut NextToStartCtx {
                working: 1,
                repo_full: &mut never,
                cards: &tasks,
                held: false,
                first: &[]
            }
        )),
        ["t4"]
    );
}

#[test]
fn next_to_start_full_repo_waits_and_later_card_in_another_repo_goes_ahead() {
    let tasks = vec![
        card("t1", "web", "queued"),
        card("t2", "api", "queued"),
        card("t3", "web", "queued"),
        card("t4", "api", "queued"),
    ];
    let mut web_full = |r: &str, _: usize| r == "web";
    assert_eq!(
        ids_of(&next_to_start(
            &tasks,
            &mut NextToStartCtx {
                working: 1,
                repo_full: &mut web_full,
                cards: &tasks,
                held: false,
                first: &[]
            }
        )),
        ["t2", "t4"]
    );
}

// ---------- childOutcome ----------

#[test]
fn child_outcome_nothing_while_going_or_branch_working() {
    let empty = ChildLanding::default();
    assert_eq!(
        child_outcome(&child(json!({"status": "working"})), &empty),
        None
    );
    assert_eq!(
        child_outcome(&child(json!({"status": "idle"})), &empty),
        None
    );
    assert_eq!(
        child_outcome(
            &child(json!({"branch": branch(json!({"state": "working"}))})),
            &empty
        ),
        None
    );
}

#[test]
fn child_outcome_ready_branch_and_queue_word_beats_it() {
    let c = child(json!({}));
    assert_eq!(child_outcome(&c, &ChildLanding::default()), done("ready"));
    let l = land_entry(json!({"state": "landed"}));
    let es = vec![l.clone()];
    assert_eq!(
        child_outcome(
            &c,
            &ChildLanding {
                entry: Some(&l),
                entries: Some(&es),
                ..Default::default()
            }
        ),
        done("landed")
    );
    let red = land_entry(json!({"state": "red", "gate": "test"}));
    let red_es = vec![red.clone()];
    assert_eq!(
        child_outcome(
            &c,
            &ChildLanding {
                entry: Some(&red),
                entries: Some(&red_es),
                ..Default::default()
            }
        ),
        failed("sent back")
    );
    let q = land_entry(json!({}));
    let q_es = vec![q.clone()];
    assert_eq!(
        child_outcome(
            &c,
            &ChildLanding {
                entry: Some(&q),
                entries: Some(&q_es),
                ..Default::default()
            }
        ),
        done("ready")
    );
}

#[test]
fn child_outcome_ready_branch_with_pr_open() {
    assert_eq!(
        child_outcome(
            &child(json!({})),
            &ChildLanding {
                pr_url: Some("https://github.com/x/web/pull/7"),
                ..Default::default()
            }
        ),
        done("PR opened")
    );
}

#[test]
fn child_outcome_failure_stop_uncommitted_and_empty() {
    let empty = ChildLanding::default();
    assert_eq!(
        child_outcome(
            &child(
                json!({"status": "failed", "error": "boom", "branch": branch(json!({"state": "nothing"}))})
            ),
            &empty
        ),
        failed("failed")
    );
    assert_eq!(
        child_outcome(
            &child(json!({"status": "stopped", "branch": branch(json!({"state": "uncommitted"}))})),
            &empty
        ),
        failed("stopped")
    );
    assert_eq!(
        child_outcome(
            &child(json!({"branch": branch(json!({"state": "uncommitted"}))})),
            &empty
        ),
        failed("uncommitted")
    );
    assert_eq!(
        child_outcome(
            &child(json!({"branch": branch(json!({"state": "nothing"}))})),
            &empty
        ),
        done("no change")
    );
    assert_eq!(
        child_outcome(
            &child(
                json!({"proposalState": "turned down", "branch": branch(json!({"state": "nothing"}))})
            ),
            &empty
        ),
        failed("plan turned down")
    );
    assert_eq!(
        child_outcome(
            &child(
                json!({"proposalState": "sent back", "branch": branch(json!({"state": "nothing"}))})
            ),
            &empty
        ),
        done("no change")
    );
}

#[test]
fn child_outcome_limited_child_waits_for_capacity() {
    let text = "You've hit your limit · resets 3pm";
    let limited_nothing = child(
        json!({"status": "limited", "error": text, "limited": {"at": 3, "text": text}, "branch": branch(json!({"state": "nothing"}))}),
    );
    let limited_ready = child(
        json!({"status": "limited", "error": text, "limited": {"at": 3, "text": text}, "branch": branch(json!({"state": "ready"}))}),
    );
    assert_eq!(
        child_outcome(&limited_nothing, &ChildLanding::default()),
        failed("waiting for capacity")
    );
    assert_eq!(
        child_outcome(
            &limited_ready,
            &ChildLanding {
                pr_url: Some("https://github.com/x/web/pull/7"),
                ..Default::default()
            }
        ),
        failed("waiting for capacity")
    );
}

// ---------- cardsLine ----------

#[test]
fn cards_line_every_cards_state_and_outcome_word() {
    let mk = |id: &str, state: &str, outcome: Option<&str>| {
        let mut c = card(id, "web", state);
        if let Some(o) = outcome {
            c.as_object_mut()
                .unwrap()
                .insert("outcome".into(), json!(o));
        }
        c
    };
    assert_eq!(
        cards_line(&[
            mk("t1", "proposed", None),
            mk("t2", "done", Some("ready")),
            mk("t3", "running", None),
            mk("t4", "failed", Some("sent back")),
            mk("t5", "queued", Some("the goal is held")),
            mk("t6", "dropped", None),
        ]),
        "cards now: t1 proposed, t2 ready, t3 running, t4 sent back, t5 queued, t6 dropped"
    );
    assert_eq!(
        cards_line(&[
            mk("t1", "failed", Some("its flow is no longer kept")),
            mk("t2", "failed", Some("waiting for capacity")),
        ]),
        "cards now: t1 failed, t2 waiting for capacity"
    );
    assert_eq!(cards_line(&[]), "");
    assert_eq!(
        with_cards("canopy: Eric held the goal", &[]),
        "canopy: Eric held the goal"
    );
    assert_eq!(
        with_cards("canopy: Eric held the goal", &[mk("t1", "proposed", None)]),
        "canopy: Eric held the goal\ncards now: t1 proposed"
    );
}

// ---------- settleNote ----------

#[test]
fn settle_note_landed_sent_back_failed_long_fits_limited_pr() {
    let t = json!({"id": "t2", "title": "fix the login", "repo": "web", "note": "n", "action": "propose", "state": "running", "run": "c1"});

    // landed child
    let l = land_entry(json!({"state": "landed"}));
    let es = vec![l.clone()];
    assert_eq!(
        settle_note(
            &t,
            &child(json!({})),
            &ChildLanding {
                entry: Some(&l),
                entries: Some(&es),
                ..Default::default()
            },
            None
        ),
        [
            "canopy: a task you started has settled",
            "task t2: fix the login (repo web)",
            "outcome: landed",
            "result: Fixed the form and committed it.",
            "branch: run/fix-login-ab12cd34, landed",
        ]
        .join("\n")
    );

    // sent-back child names queue's word
    let red = land_entry(json!({"state": "red", "gate": "test"}));
    let red_es = vec![red.clone()];
    let note = settle_note(
        &t,
        &child(json!({})),
        &ChildLanding {
            entry: Some(&red),
            entries: Some(&red_es),
            ..Default::default()
        },
        None,
    );
    assert!(note.contains("outcome: sent back"));
    assert!(note.contains("branch: run/fix-login-ab12cd34, red: test"));

    // failed child gives its error, head and tail within RESULT_CHARS
    let mut failed_child = child(json!({
        "status": "failed",
        "error": format!("setup failed: {} at the end", "x".repeat(1300)),
        "branch": branch(json!({"state": "nothing"}))
    }));
    failed_child.as_object_mut().unwrap().shift_remove("result");
    let note = settle_note(&t, &failed_child, &ChildLanding::default(), None);
    assert!(note.contains("outcome: failed"));
    let line = note
        .lines()
        .find(|l| l.starts_with("result: "))
        .unwrap_or("");
    assert!(js_len(line) <= "result: ".len() + RESULT_CHARS);
    assert!(line.starts_with("result: setup failed: xxx"));
    assert!(line.contains(" … "));
    assert!(line.ends_with("at the end"));
    assert!(note.contains("branch: run/fix-login-ab12cd34, no commits"));

    // long report keeps checks at end and cuts at words
    let middle = std::iter::repeat_n("middle", 300)
        .collect::<Vec<_>>()
        .join(" ");
    let text = format!("I added the file. {middle} I ran bun test and bun run build; both pass.");
    let note = settle_note(
        &t,
        &child(json!({"result": {"text": text, "durationMs": 1, "turns": 1}})),
        &ChildLanding::default(),
        None,
    );
    let line = note
        .lines()
        .find(|l| l.starts_with("result: "))
        .unwrap_or("");
    assert!(js_len(line) <= "result: ".len() + RESULT_CHARS);
    assert!(line.starts_with("result: I added the file. middle"));
    assert!(line.ends_with("I ran bun test and bun run build; both pass."));
    let (head, tail) = line["result: ".len()..].split_once(" … ").unwrap();
    assert!(
        head.split(' ')
            .all(|w| ["I", "added", "the", "file.", "middle"].contains(&w))
    );
    let tail_words: Vec<&str> = tail.split(' ').collect();
    assert!(
        tail_words[..tail_words.len() - 10]
            .iter()
            .all(|&w| w == "middle")
    );

    // result that fits is kept whole
    let exact = "x".repeat(RESULT_CHARS);
    let note = settle_note(
        &t,
        &child(json!({"result": {"text": exact, "durationMs": 1, "turns": 1}})),
        &ChildLanding::default(),
        None,
    );
    assert!(note.contains(&format!("result: {exact}\n")));

    // limited child note says waits for capacity and keeps limit text
    let limit_text = "You've hit your limit · resets 3pm";
    let lim = child(json!({
        "status": "limited",
        "error": limit_text,
        "limited": {"at": 3, "text": limit_text},
        "result": {"text": "Partial work before the limit.", "durationMs": 1, "turns": 1},
        "branch": branch(json!({"state": "ready"}))
    }));
    let note = settle_note(&t, &lim, &ChildLanding::default(), None);
    assert!(note.contains("outcome: waiting for capacity"));
    assert!(note.contains(&format!("result: {limit_text}")));
    assert!(!note.contains("result: Partial work before the limit."));
    let failed_lim = settle_note(&t, &lim, &ChildLanding::default(), Some("failed"));
    assert!(failed_lim.contains("outcome: failed"));
    assert!(failed_lim.contains(&format!("result: {limit_text}")));

    // PR is named by address, result keeps to one line
    let note = settle_note(
        &t,
        &child(
            json!({"result": {"text": "Opened it.\n\nAll green.", "durationMs": 1, "turns": 1}}),
        ),
        &ChildLanding {
            pr_url: Some("https://github.com/x/web/pull/7"),
            ..Default::default()
        },
        None,
    );
    assert!(note.contains("result: Opened it. All green."));
    assert!(note.contains("PR: https://github.com/x/web/pull/7"));
    assert!(!note.contains("branch: "));
}

// ---------- childSettled ----------

#[test]
fn child_settled_all_cases() {
    let q = land_entry(json!({}));
    let q_es = vec![q.clone()];
    let l = land_entry(json!({"state": "landed"}));
    let l_es = vec![l.clone()];
    let conflict = land_entry(json!({"state": "conflict"}));
    let c_es = vec![conflict.clone()];

    // end that needs no landing settles at once
    assert_eq!(
        child_settled(
            &child(json!({"status": "failed", "branch": branch(json!({"state": "nothing"}))})),
            &ChildBranch::default(),
            false
        ),
        failed("failed")
    );
    assert_eq!(
        child_settled(
            &child(json!({"branch": branch(json!({"state": "uncommitted"}))})),
            &ChildBranch::default(),
            false
        ),
        failed("uncommitted")
    );
    assert_eq!(
        child_settled(
            &child(json!({"branch": branch(json!({"state": "nothing"}))})),
            &ChildBranch::default(),
            false
        ),
        done("no change")
    );

    // going child or branch still reading waits
    assert_eq!(
        child_settled(
            &child(json!({"status": "working"})),
            &ChildBranch::default(),
            true
        ),
        None
    );
    assert_eq!(
        child_settled(
            &child(json!({"branch": branch(json!({"state": "working"}))})),
            &ChildBranch::default(),
            true
        ),
        None
    );

    // ready branch waits for sort and queue
    let c = child(json!({}));
    assert_eq!(child_settled(&c, &ChildBranch::default(), false), None);
    assert_eq!(
        child_settled(
            &c,
            &ChildBranch {
                verdict: Some("auto"),
                ..Default::default()
            },
            false
        ),
        None
    );
    assert_eq!(
        child_settled(
            &c,
            &ChildBranch {
                verdict: Some("auto"),
                entry: Some(&q),
                entries: Some(&q_es),
                ..Default::default()
            },
            false
        ),
        None
    );
    assert_eq!(
        child_settled(
            &c,
            &ChildBranch {
                verdict: Some("auto"),
                entry: Some(&q),
                entries: Some(&q_es),
                ..Default::default()
            },
            true
        ),
        None
    );
    assert_eq!(
        child_settled(
            &c,
            &ChildBranch {
                open_pr: true,
                ..Default::default()
            },
            false
        ),
        None
    );

    // queue's last word, PR, or left to Eric settles
    assert_eq!(
        child_settled(
            &c,
            &ChildBranch {
                entry: Some(&l),
                entries: Some(&l_es),
                ..Default::default()
            },
            false
        ),
        done("landed")
    );
    assert_eq!(
        child_settled(
            &c,
            &ChildBranch {
                entry: Some(&conflict),
                entries: Some(&c_es),
                ..Default::default()
            },
            false
        ),
        failed("sent back")
    );
    assert_eq!(
        child_settled(
            &c,
            &ChildBranch {
                pr_url: Some("https://github.com/x/web/pull/7"),
                open_pr: true,
                ..Default::default()
            },
            false
        ),
        done("PR opened")
    );
    assert_eq!(
        child_settled(
            &c,
            &ChildBranch {
                verdict: Some("approve"),
                ..Default::default()
            },
            false
        ),
        done("ready")
    );
    assert_eq!(
        child_settled(
            &c,
            &ChildBranch {
                verdict: Some("land"),
                ..Default::default()
            },
            false
        ),
        done("ready")
    );

    // overdue settles ready
    assert_eq!(
        child_settled(&c, &ChildBranch::default(), true),
        done("ready")
    );
    assert_eq!(
        child_settled(
            &c,
            &ChildBranch {
                verdict: Some("auto"),
                ..Default::default()
            },
            true
        ),
        done("ready")
    );
}

// ---------- startNote ----------

#[test]
fn start_note_says_why() {
    let t = json!({"id": "t3", "title": "tidy the docs", "repo": "api", "note": "n", "action": "ask", "state": "failed"});
    assert_eq!(
        start_note(
            &t,
            "api has no main or master branch to cut a run's branch from"
        ),
        [
            "canopy: a task you started could not start",
            "task t3: tidy the docs (repo api)",
            "outcome: failed",
            "result: api has no main or master branch to cut a run's branch from",
        ]
        .join("\n")
    );
}

// ---------- a card with times ----------

#[test]
fn a_card_with_times() {
    let empty_lo = empty_loadouts();
    let files: Vec<String> = vec![];
    let ctx = base_ctx(&[], 1, &empty_lo, &files);
    let got = validate_plan(
        &json!([
            one(json!({"times": 3})),
            one(json!({"times": 1})),
            one(json!({}))
        ]),
        &ctx,
    )
    .unwrap();
    assert_eq!(got[0].get("times"), Some(&json!(3)));
    assert_eq!(got[1].get("times"), None);
    assert_eq!(got[2].get("times"), None);
    assert!(!got[1].as_object().unwrap().contains_key("times"));

    for bad in [json!(0), json!(4), json!(1.5), json!("2"), json!(null)] {
        assert_eq!(
            validate_plan(&json!([one(json!({})), one(json!({"times": bad}))]), &ctx),
            Err("tasks[1].times must be 1 to 3".into())
        );
    }

    let queued = |id: &str, times: Option<u64>| {
        let mut c = card(id, "web", "queued");
        if let Some(n) = times {
            c.as_object_mut().unwrap().insert("times".into(), json!(n));
        }
        c
    };
    let mut never = |_: &str, _: usize| false;
    assert_eq!(
        ids_of(&next_to_start(
            &[queued("t1", Some(3)), queued("t2", None)],
            &mut NextToStartCtx {
                working: 0,
                repo_full: &mut never,
                cards: &[],
                held: false,
                first: &[]
            }
        )),
        ["t1"]
    );
    assert_eq!(
        ids_of(&next_to_start(
            &[
                queued("t1", Some(2)),
                queued("t2", Some(2)),
                queued("t3", None)
            ],
            &mut NextToStartCtx {
                working: 0,
                repo_full: &mut never,
                cards: &[],
                held: false,
                first: &[]
            }
        )),
        ["t1", "t3"]
    );
    assert_eq!(
        ids_of(&next_to_start(
            &[queued("t1", Some(3)), queued("t2", None)],
            &mut NextToStartCtx {
                working: 1,
                repo_full: &mut never,
                cards: &[],
                held: false,
                first: &[]
            }
        )),
        ["t2"]
    );

    let mut asked: Vec<usize> = Vec::new();
    let mut repo_full = |_: &str, need: usize| {
        asked.push(need);
        need > 1
    };
    assert_eq!(
        ids_of(&next_to_start(
            &[queued("t1", Some(2)), queued("t2", None)],
            &mut NextToStartCtx {
                working: 0,
                repo_full: &mut repo_full,
                cards: &[],
                held: false,
                first: &[]
            }
        )),
        ["t2"]
    );
    assert_eq!(asked, [2, 1]);
}

// ---------- a group card settling ----------

#[test]
fn group_card_settling_and_notes() {
    assert_eq!(group_settled(&json!({"state": "working"})), None);
    assert_eq!(group_settled(&json!({"state": "scoring"})), None);
    assert_eq!(group_settled(&json!({"state": "reviewing"})), None);
    assert_eq!(
        group_settled(&json!({"state": "picked"})),
        done("winner picked")
    );
    assert_eq!(group_settled(&json!({"state": "landed"})), done("landed"));
    assert_eq!(
        group_settled(&json!({"state": "needs-you"})),
        failed("needs you")
    );
    assert_eq!(
        group_settled(&json!({"state": "dropped"})),
        failed("dropped")
    );

    let t = json!({"id": "t2", "title": "retry the import", "repo": "web", "note": "n", "action": "ask", "state": "running", "times": 3, "group": "g-a1b2c3d4"});
    let group = json!({
        "id": "g-a1b2c3d4", "repoId": "web", "repoPath": "/w", "action": "ask", "note": "n", "expectedMembers": 3, "autoLand": false, "startedAt": 1, "state": "picked",
        "members": [{"run": "r1", "origin": "o1", "profile": null}],
        "winner": "o1",
        "scores": {"o1": {"branch": "run/a", "base": "b", "state": "ready", "gates": {"ok": true}}},
        "review": {"run": "c1", "ranking": ["run/a"], "why": {"run/a": "It is the smallest."}}
    });
    assert_eq!(
        group_note(&t, &group, "winner picked"),
        [
            "canopy: a task you started has settled",
            "task t2: retry the import (repo web)",
            "outcome: winner picked",
            "result: best of 3, It is the smallest.",
            "branch: run/a, the winner, waiting for Eric to land it",
        ]
        .join("\n")
    );
    let mut needs = group.clone();
    needs.as_object_mut().unwrap().shift_remove("winner");
    needs["state"] = json!("needs-you");
    needs["reason"] = json!("the reviewers disagree: run/a or run/b");
    let text = group_note(&t, &needs, "needs you");
    assert!(text.contains("result: best of 3, the reviewers disagree: run/a or run/b"));
    assert!(!text.contains("branch:"));
}

// ---------- a card's equip ----------

#[test]
fn a_cards_equip() {
    let mut kit = kit_loadouts();
    kit.loadouts.push(lo("agy", "antigravity"));
    kit.providers = Some(vec![
        KitProvider {
            id: "gw".into(),
            note: String::new(),
            harness: "claude".into(),
            machines: None,
            settings: None,
        },
        KitProvider {
            id: "cp".into(),
            note: String::new(),
            harness: "codex".into(),
            machines: None,
            settings: None,
        },
    ]);
    let files: Vec<String> = vec![];
    let mut coord_ctx = base_ctx(&[], 1, &kit, &files);
    coord_ctx.by = PlanBy::Coordinator;
    let person_ctx = base_ctx(&[], 1, &kit, &files);

    assert_eq!(
        validate_plan(
            &json!([one(json!({"equip": {"loadout": "quick", "model": "opus"}}))]),
            &coord_ctx
        ),
        Err("tasks[0].equip: a coordinator names a loadout; its fields are Eric's".into())
    );
    assert_eq!(
        validate_plan(
            &json!([one(json!({"equip": {"loadout": "quick"}}))]),
            &coord_ctx
        ),
        Ok(vec![
            json!({"title": "t", "repo": "web", "note": "n", "action": "ask", "equip": {"loadout": "quick"}})
        ])
    );
    assert_eq!(
        validate_plan(
            &json!([one(
                json!({"equip": {"loadout": "quick", "model": "opus", "effort": "high", "skills": ["a"], "mcp": ["m"]}})
            )]),
            &person_ctx
        ),
        Ok(vec![
            json!({"title": "t", "repo": "web", "note": "n", "action": "ask", "equip": {"loadout": "quick", "model": "opus", "effort": "high", "skills": ["a"], "mcp": ["m"]}})
        ])
    );
    assert_eq!(
        validate_plan(
            &json!([one(json!({"equip": {"loadout": "nope"}}))]),
            &person_ctx
        ),
        Err("tasks[0].equip.loadout: no loadout nope in kit.json".into())
    );
    assert_eq!(
        validate_plan(
            &json!([one(json!({"equip": {"model": "opus"}}))]),
            &person_ctx
        ),
        Err("tasks[0].equip: name a loadout before changing its fields".into())
    );
    assert_eq!(
        validate_plan(
            &json!([one(json!({"equip": {"loadout": "cx", "skills": ["a"]}}))]),
            &person_ctx
        ),
        Err("tasks[0].equip: a codex loadout takes no skills or servers".into())
    );
    assert_eq!(
        validate_plan(
            &json!([one(json!({"equip": {"loadout": "agy", "mcp": ["m"]}}))]),
            &person_ctx
        ),
        Err("tasks[0].equip: an Antigravity loadout takes no skills or servers".into())
    );
    assert_eq!(
        validate_plan(
            &json!([one(
                json!({"equip": {"loadout": "quick", "model": "gpt-6-sol"}})
            )]),
            &person_ctx
        ),
        Err("tasks[0].equip.model: claude does not take gpt-6-sol".into())
    );
    assert_eq!(
        validate_plan(
            &json!([one(
                json!({"equip": {"loadout": "quick", "effort": "huge"}})
            )]),
            &person_ctx
        ),
        Err("tasks[0].equip.effort: claude does not take huge".into())
    );
    assert_eq!(
        validate_plan(
            &json!([one(json!({"equip": {"loadout": "quick", "skills": "a"}}))]),
            &person_ctx
        ),
        Err("tasks[0].equip.skills must be a list of names".into())
    );
    assert_eq!(
        validate_plan(&json!([one(json!({"equip": "quick"}))]), &person_ctx),
        Err("tasks[0].equip must be an object".into())
    );
    // FR-069: none and provider rules
    assert_eq!(
        validate_plan(
            &json!([one(json!({"equip": {"loadout": "none"}}))]),
            &person_ctx
        ),
        Ok(vec![
            json!({"title": "t", "repo": "web", "note": "n", "action": "ask", "equip": {"loadout": "none"}})
        ])
    );
    assert_eq!(
        validate_plan(
            &json!([one(json!({"equip": {"loadout": "none", "model": "opus"}}))]),
            &person_ctx
        ),
        Err("tasks[0].equip: none takes no fields".into())
    );
    assert_eq!(
        validate_plan(
            &json!([one(
                json!({"equip": {"loadout": "quick", "provider": "default"}})
            )]),
            &person_ctx
        ),
        Ok(vec![
            json!({"title": "t", "repo": "web", "note": "n", "action": "ask", "equip": {"loadout": "quick", "provider": "default"}})
        ])
    );
    assert_eq!(
        validate_plan(
            &json!([one(
                json!({"equip": {"loadout": "quick", "provider": "gw"}})
            )]),
            &person_ctx
        ),
        Ok(vec![
            json!({"title": "t", "repo": "web", "note": "n", "action": "ask", "equip": {"loadout": "quick", "provider": "gw"}})
        ])
    );
    assert_eq!(
        validate_plan(
            &json!([one(
                json!({"equip": {"loadout": "quick", "provider": "cp"}})
            )]),
            &person_ctx
        ),
        Err("tasks[0].equip.provider: cp is a codex provider; quick runs claude".into())
    );
    assert_eq!(
        validate_plan(
            &json!([one(
                json!({"equip": {"loadout": "quick", "provider": "missing"}})
            )]),
            &person_ctx
        ),
        Err("tasks[0].equip.provider: no provider missing in kit.json".into())
    );
    assert_eq!(
        validate_plan(
            &json!([one(json!({"equip": {"loadout": "quick", "bogus": 1}}))]),
            &person_ctx
        ),
        Err("tasks[0].equip.bogus: not a card field".into())
    );
}

// ---------- a card's workflow ----------

#[test]
fn a_cards_workflow() {
    let empty_lo = empty_loadouts();
    let files: Vec<String> = vec![];
    let flows = |repo: &str| {
        if repo == "web" {
            vec![wf("review", false), wf("ship", true)]
        } else {
            vec![]
        }
    };
    let both = |_: &str| vec![wf("review", true), wf("review", false)];

    let mut ctx = base_ctx(&[], 1, &empty_lo, &files);
    ctx.workflows = &flows;
    assert_eq!(
        validate_plan(&json!([one(json!({"workflow": "review"}))]), &ctx),
        Ok(vec![
            json!({"title": "t", "repo": "web", "note": "n", "action": "ask", "workflow": "review"})
        ])
    );
    assert_eq!(
        validate_plan(&json!([one(json!({"workflow": "ship"}))]), &ctx),
        Ok(vec![
            json!({"title": "t", "repo": "web", "note": "n", "action": "ask", "workflow": "ship", "workflowRepo": true})
        ])
    );

    let mut coord_both = base_ctx(&[], 1, &empty_lo, &files);
    coord_both.by = PlanBy::Coordinator;
    coord_both.workflows = &both;
    assert_eq!(
        validate_plan(&json!([one(json!({"workflow": "review"}))]), &coord_both),
        Ok(vec![
            json!({"title": "t", "repo": "web", "note": "n", "action": "ask", "workflow": "review"})
        ])
    );

    let mut coord_flows = base_ctx(&[], 1, &empty_lo, &files);
    coord_flows.by = PlanBy::Coordinator;
    coord_flows.workflows = &flows;
    assert_eq!(
        validate_plan(&json!([one(json!({"workflow": "ship"}))]), &coord_flows),
        Err("tasks[0].workflow: no workflow ship for web".into())
    );

    let mut person_both = base_ctx(&[], 1, &empty_lo, &files);
    person_both.workflows = &both;
    assert_eq!(
        validate_plan(&json!([one(json!({"workflow": "review"}))]), &person_both),
        Ok(vec![
            json!({"title": "t", "repo": "web", "note": "n", "action": "ask", "workflow": "review"})
        ])
    );
    assert_eq!(
        validate_plan(
            &json!([one(json!({"workflow": "review", "workflowRepo": true}))]),
            &person_both
        ),
        Ok(vec![
            json!({"title": "t", "repo": "web", "note": "n", "action": "ask", "workflow": "review", "workflowRepo": true})
        ])
    );

    assert_eq!(
        validate_plan(&json!([one(json!({"workflow": "nope"}))]), &ctx),
        Err("tasks[0].workflow: no workflow nope for web".into())
    );
    assert_eq!(
        validate_plan(
            &json!([one(json!({"workflow": "review", "times": 2}))]),
            &ctx
        ),
        Err("tasks[0]: a card with a workflow starts one run".into())
    );
}

// ---------- a card's after ----------

#[test]
fn a_cards_after() {
    let two = vec![held("t1", json!({})), held("t2", json!({}))];
    let empty_lo = empty_loadouts();
    let files: Vec<String> = vec![];
    let ctx = base_ctx(&two, 3, &empty_lo, &files);

    assert_eq!(
        validate_plan(
            &json!([one(json!({})), one(json!({"after": ["t1", "t3"]}))]),
            &ctx
        ),
        Ok(vec![
            json!({"title": "t", "repo": "web", "note": "n", "action": "ask"}),
            json!({"title": "t", "repo": "web", "note": "n", "action": "ask", "after": ["t1", "t3"]}),
        ])
    );
    assert_eq!(
        validate_plan(
            &json!([one(json!({})), one(json!({"after": ["t9"]}))]),
            &ctx
        ),
        Err("tasks[1].after: no card t9".into())
    );
    assert_eq!(
        validate_plan(
            &json!([one(json!({})), one(json!({"after": ["t4"]}))]),
            &ctx
        ),
        Err("tasks[1].after: a card cannot wait for itself".into())
    );
    assert_eq!(
        validate_plan(&json!([one(json!({"after": ["t1", "t1"]}))]), &ctx),
        Err("tasks[0].after: t1 is named twice".into())
    );
    assert_eq!(
        validate_plan(&json!([one(json!({"after": "t1"}))]), &ctx),
        Err("tasks[0].after must be a list of card ids".into())
    );
    assert_eq!(
        validate_plan(
            &json!([one(json!({"after": ["t4"]})), one(json!({"after": ["t3"]}))]),
            &ctx
        ),
        Err("tasks[0].after: t3 and t4 wait for each other".into())
    );
    assert_eq!(
        validate_plan(
            &json!([
                one(json!({"after": ["t4"]})),
                one(json!({"after": ["t5"]})),
                one(json!({"after": ["t3"]}))
            ]),
            &ctx
        ),
        Err("tasks[0].after: t3, t4 and t5 wait for each other".into())
    );
    assert!(
        validate_plan(
            &json!([one(json!({"after": ["t1"]})), one(json!({"after": ["t3"]}))]),
            &ctx
        )
        .is_ok()
    );
}

// ---------- editCard ----------

#[test]
fn edit_card_all_cases() {
    let kit = kit_loadouts();
    let files: Vec<String> = vec![];
    let mk_cards = |t: &Value| vec![t.clone(), held("t2", json!({}))];

    // proposed card changes title and after
    let t = held("t1", json!({"state": "proposed", "times": 2}));
    let cards = mk_cards(&t);
    let ctx = base_ctx(&cards, 3, &kit, &files);
    assert_eq!(
        edit_card(&t, &obj(json!({"title": "new", "after": ["t2"]})), &ctx),
        Ok(
            json!({"id": "t1", "title": "new", "repo": "web", "note": "n", "action": "ask", "state": "proposed", "times": 2, "after": ["t2"]})
        )
    );

    // null clears after and equip
    let t = held(
        "t1",
        json!({"state": "proposed", "after": ["t2"], "equip": {"loadout": "quick"}}),
    );
    let cards = mk_cards(&t);
    let ctx = base_ctx(&cards, 3, &kit, &files);
    assert_eq!(
        edit_card(&t, &obj(json!({"after": null, "equip": null})), &ctx),
        Ok(
            json!({"id": "t1", "title": "t1", "repo": "web", "note": "n", "action": "ask", "state": "proposed"})
        )
    );

    // queued card changes equip and after
    let t = held("t1", json!({}));
    let cards = mk_cards(&t);
    let ctx = base_ctx(&cards, 3, &kit, &files);
    assert_eq!(
        edit_card(
            &t,
            &obj(json!({"equip": {"loadout": "quick", "model": "opus"}, "after": ["t2"]})),
            &ctx
        ),
        Ok(merge(
            t.clone(),
            json!({"equip": {"loadout": "quick", "model": "opus"}, "after": ["t2"]})
        ))
    );
    assert_eq!(
        edit_card(&t, &obj(json!({"note": "x"})), &ctx),
        Err("t1 is queued; only its loadout and after change".into())
    );

    // coordinator changes only after on card carrying Eric's fields
    let t = held(
        "t1",
        json!({"state": "proposed", "equip": {"loadout": "quick", "model": "opus", "skills": ["a"]}, "workflow": "ship", "workflowRepo": true}),
    );
    let cards = mk_cards(&t);
    let mut cctx = base_ctx(&cards, 3, &kit, &files);
    cctx.by = PlanBy::Coordinator;
    assert_eq!(
        edit_card(&t, &obj(json!({"after": ["t2"]})), &cctx),
        Ok(merge(t.clone(), json!({"after": ["t2"]})))
    );
    assert_eq!(
        edit_card(
            &t,
            &obj(json!({"equip": {"loadout": "quick", "model": "opus"}})),
            &cctx
        ),
        Err("t1.equip: a coordinator names a loadout; its fields are Eric's".into())
    );

    // queued card whose loadout or repo is gone still takes after change
    let t = held("t1", json!({"equip": {"loadout": "gone"}, "after": ["t2"]}));
    let cards = mk_cards(&t);
    let ctx = base_ctx(&cards, 3, &kit, &files);
    assert_eq!(
        edit_card(&t, &obj(json!({"after": []})), &ctx),
        Ok(
            json!({"id": "t1", "title": "t1", "repo": "web", "note": "n", "action": "ask", "state": "queued", "equip": {"loadout": "gone"}})
        )
    );
    let away = held("t1", json!({"repo": "vanished"}));
    let cards = mk_cards(&away);
    let ctx = base_ctx(&cards, 3, &kit, &files);
    assert_eq!(
        edit_card(&away, &obj(json!({"after": ["t2"]})), &ctx),
        Ok(merge(away.clone(), json!({"after": ["t2"]})))
    );

    // any other state changes nothing
    let t = held("t1", json!({"state": "running"}));
    let cards = mk_cards(&t);
    let ctx = base_ctx(&cards, 3, &kit, &files);
    assert_eq!(
        edit_card(&t, &obj(json!({"title": "x"})), &ctx),
        Err("t1 is running; only a proposed or queued card changes".into())
    );

    // codex loadout on propose or workflow refused at plan and edit time
    let rev_flows = |_: &str| vec![wf("review", false)];
    let ctx_plain = base_ctx(&[], 1, &kit, &files);
    let mut ctx_flows = base_ctx(&[], 1, &kit, &files);
    ctx_flows.workflows = &rev_flows;
    assert_eq!(
        validate_plan(
            &json!([one(
                json!({"action": "propose", "equip": {"loadout": "cx"}})
            )]),
            &ctx_plain
        ),
        Err("tasks[0].equip.loadout: cx runs codex; plan, then build needs Claude Code".into())
    );
    assert_eq!(
        validate_plan(
            &json!([one(
                json!({"workflow": "review", "equip": {"loadout": "cx"}})
            )]),
            &ctx_flows
        ),
        Err("tasks[0].equip.loadout: cx runs codex; a card's flow needs Claude Code".into())
    );
    assert!(
        validate_plan(
            &json!([one(json!({"equip": {"loadout": "cx"}}))]),
            &ctx_plain
        )
        .is_ok()
    );

    let t = held(
        "t1",
        json!({"state": "proposed", "equip": {"loadout": "cx"}}),
    );
    let cards = mk_cards(&t);
    let ctx = base_ctx(&cards, 3, &kit, &files);
    assert_eq!(
        edit_card(&t, &obj(json!({"action": "propose"})), &ctx),
        Err("t1.equip.loadout: cx runs codex; plan, then build needs Claude Code".into())
    );
    let mut ctx_f = base_ctx(&cards, 3, &kit, &files);
    ctx_f.workflows = &rev_flows;
    assert_eq!(
        edit_card(&t, &obj(json!({"workflow": "review"})), &ctx_f),
        Err("t1.equip.loadout: cx runs codex; a card's flow needs Claude Code".into())
    );
    let propose = held("t1", json!({"action": "propose"}));
    let cards = mk_cards(&propose);
    let ctx = base_ctx(&cards, 3, &kit, &files);
    assert_eq!(
        edit_card(&propose, &obj(json!({"equip": {"loadout": "cx"}})), &ctx),
        Err("t1.equip.loadout: cx runs codex; plan, then build needs Claude Code".into())
    );
    // loadout gone from kit.json is not read for its harness
    let gone = held(
        "t1",
        json!({"state": "proposed", "equip": {"loadout": "gone"}}),
    );
    let cards = mk_cards(&gone);
    let ctx = base_ctx(&cards, 3, &kit, &files);
    assert!(edit_card(&gone, &obj(json!({"action": "propose"})), &ctx).is_ok());

    // codex loadout on card that keeps its workflow refused, proposed or queued
    for state in ["proposed", "queued"] {
        let t = held("t1", json!({"state": state, "workflow": "review"}));
        let cards = mk_cards(&t);
        let mut ctx_f = base_ctx(&cards, 3, &kit, &files);
        ctx_f.workflows = &rev_flows;
        assert_eq!(
            edit_card(&t, &obj(json!({"equip": {"loadout": "cx"}})), &ctx_f),
            Err("t1.equip.loadout: cx runs codex; a card's flow needs Claude Code".into())
        );
    }

    // moving a card with a workflow to another repo checks the workflow there
    let repo_flows = |repo: &str| {
        if repo == "web" {
            vec![wf("review", false), wf("ship", true)]
        } else {
            vec![wf("review", false)]
        }
    };
    let own = held(
        "t1",
        json!({"state": "proposed", "workflow": "ship", "workflowRepo": true}),
    );
    let cards = mk_cards(&own);
    let mut ctx_rf = base_ctx(&cards, 3, &kit, &files);
    ctx_rf.workflows = &repo_flows;
    assert_eq!(
        edit_card(&own, &obj(json!({"repo": "api"})), &ctx_rf),
        Err("t1.workflow: no workflow ship for api".into())
    );
    let bundled = held("t1", json!({"state": "proposed", "workflow": "review"}));
    let cards = mk_cards(&bundled);
    let mut ctx_rf = base_ctx(&cards, 3, &kit, &files);
    ctx_rf.workflows = &repo_flows;
    assert_eq!(
        edit_card(&bundled, &obj(json!({"repo": "api"})), &ctx_rf),
        Ok(merge(bundled.clone(), json!({"repo": "api"})))
    );
    let cards = mk_cards(&own);
    let ctx_no_wf = base_ctx(&cards, 3, &kit, &files);
    assert_eq!(
        edit_card(&own, &obj(json!({"title": "new"})), &ctx_no_wf),
        Ok(merge(own.clone(), json!({"title": "new"})))
    );

    // errors name the card, and a loop through the card is refused
    let t = held("t1", json!({"state": "proposed"}));
    let cards = mk_cards(&t);
    let ctx = base_ctx(&cards, 3, &kit, &files);
    assert_eq!(
        edit_card(&t, &obj(json!({"after": ["t1"]})), &ctx),
        Err("t1.after: a card cannot wait for itself".into())
    );
    assert_eq!(
        edit_card(&t, &obj(json!({"after": ["t7"]})), &ctx),
        Err("t1.after: no card t7".into())
    );
    let loop_cards = vec![t.clone(), held("t2", json!({"after": ["t1"]}))];
    let ctx_loop = base_ctx(&loop_cards, 3, &kit, &files);
    assert_eq!(
        edit_card(&t, &obj(json!({"after": ["t2"]})), &ctx_loop),
        Err("t1.after: t1 and t2 wait for each other".into())
    );
}

// ---------- afterWait ----------

#[test]
fn after_wait_all_cases() {
    let landed_card = held("t1", json!({"state": "done", "outcome": "landed"}));
    assert_eq!(after_wait(&held("t2", json!({})), &[]), None);
    assert_eq!(
        after_wait(
            &held("t2", json!({"after": ["t1"]})),
            std::slice::from_ref(&landed_card)
        ),
        None
    );
    assert!(card_landed(&landed_card));

    assert_eq!(
        after_wait(
            &held("t2", json!({"after": ["t1"]})),
            &[held("t1", json!({}))]
        ),
        Some(AfterWait {
            words: "waits for t1".into(),
            blocked: false,
            reopens: None,
            reopens_tree: None
        })
    );
    assert_eq!(
        after_wait(
            &held("t4", json!({"after": ["t1", "t3"]})),
            &[
                held("t1", json!({})),
                held("t3", json!({"state": "running"}))
            ]
        ),
        Some(AfterWait {
            words: "waits for t1 and t3".into(),
            blocked: false,
            reopens: None,
            reopens_tree: None
        })
    );
    for outcome in ["ready", "PR opened", "winner picked"] {
        assert_eq!(
            after_wait(
                &held("t2", json!({"after": ["t1"]})),
                &[held("t1", json!({"state": "done", "outcome": outcome}))]
            ),
            Some(AfterWait {
                words: "waits for t1".into(),
                blocked: false,
                reopens: None,
                reopens_tree: None
            })
        );
    }

    let t = held("t2", json!({"after": ["t1"]}));
    assert_eq!(
        after_wait(&t, &[held("t1", json!({"state": "failed"}))]),
        Some(AfterWait {
            words: "waits for t1, which failed".into(),
            blocked: true,
            reopens: None,
            reopens_tree: None
        })
    );
    assert_eq!(
        after_wait(&t, &[held("t1", json!({"state": "dropped"}))]),
        Some(AfterWait {
            words: "waits for t1, which was dropped".into(),
            blocked: true,
            reopens: None,
            reopens_tree: None
        })
    );
    assert_eq!(
        after_wait(&t, &[]),
        Some(AfterWait {
            words: "waits for t1, which was removed".into(),
            blocked: true,
            reopens: None,
            reopens_tree: None
        })
    );
    assert_eq!(
        after_wait(
            &t,
            &[held("t1", json!({"state": "done", "outcome": "no change"}))]
        ),
        Some(AfterWait {
            words: "waits for t1, which ended with no change".into(),
            blocked: true,
            reopens: None,
            reopens_tree: None
        })
    );
    assert_eq!(
        after_wait(
            &held("t3", json!({"after": ["t1", "t2"]})),
            &[
                held("t1", json!({"state": "running"})),
                held("t2", json!({"state": "done", "outcome": "no change"}))
            ]
        ),
        Some(AfterWait {
            words: "waits for t2, which ended with no change".into(),
            blocked: true,
            reopens: None,
            reopens_tree: None
        })
    );

    // reopens
    assert_eq!(
        after_wait(
            &t,
            &[held(
                "t1",
                json!({"state": "failed", "outcome": "sent back", "branch": "br-1"})
            )]
        ),
        Some(AfterWait {
            words: "waits for t1, which failed".into(),
            blocked: true,
            reopens: Some("t1".into()),
            reopens_tree: None
        })
    );
    assert_eq!(
        after_wait(
            &t,
            &[held(
                "t1",
                json!({"state": "done", "outcome": "no change", "branch": "br-1"})
            )]
        ),
        Some(AfterWait {
            words: "waits for t1, which ended with no change".into(),
            blocked: true,
            reopens: Some("t1".into()),
            reopens_tree: None
        })
    );
    assert_eq!(
        after_wait(
            &t,
            &[held(
                "t1",
                json!({"state": "failed", "outcome": "dropped", "branch": "br-1"})
            )]
        ),
        Some(AfterWait {
            words: "waits for t1, which failed".into(),
            blocked: true,
            reopens: None,
            reopens_tree: None
        })
    );
    assert_eq!(
        after_wait(
            &t,
            &[held(
                "t1",
                json!({"state": "failed", "outcome": "dropped", "group": "g-1"})
            )]
        ),
        Some(AfterWait {
            words: "waits for t1, which failed".into(),
            blocked: true,
            reopens: None,
            reopens_tree: None
        })
    );

    // group needs Eric does not block
    let needs_eric = held(
        "t1",
        json!({"state": "failed", "outcome": "needs you", "group": "g-1"}),
    );
    assert_eq!(
        after_wait(&t, std::slice::from_ref(&needs_eric)),
        Some(AfterWait {
            words: "waits for t1, whose group needs Eric".into(),
            blocked: false,
            reopens: None,
            reopens_tree: None
        })
    );
    assert!(group_needs_eric(&needs_eric));
    let no_group = held("t1", json!({"state": "failed", "outcome": "needs you"}));
    assert!(!group_needs_eric(&no_group));
    assert_eq!(
        after_wait(&t, &[no_group]),
        Some(AfterWait {
            words: "waits for t1, which failed".into(),
            blocked: true,
            reopens: None,
            reopens_tree: None
        })
    );

    // later card that failed blocks even when earlier group needs Eric
    assert_eq!(
        after_wait(
            &held("t3", json!({"after": ["t1", "t2"]})),
            &[needs_eric, held("t2", json!({"state": "failed"}))]
        ),
        Some(AfterWait {
            words: "waits for t2, which failed".into(),
            blocked: true,
            reopens: None,
            reopens_tree: None
        })
    );

    assert_eq!(MAY_LAND_LATER, ["ready", "PR opened", "winner picked"]);
}

// ---------- laterOutcome & flowGoneSettled & notes ----------

#[test]
fn what_became_of_a_branch_left_to_eric() {
    let landed = land_entry(json!({"id": "b1", "branch": "run/b1", "state": "landed"}));
    let queued = land_entry(json!({"id": "b1", "branch": "run/b1", "state": "queued"}));
    let red = land_entry(
        json!({"id": "b1", "branch": "run/b1", "state": "red", "reason": "a gate went red"}),
    );

    assert_eq!(
        later_outcome(&ChildBranch {
            entry: Some(&landed),
            gone: true,
            ..Default::default()
        }),
        done("landed")
    );
    assert_eq!(
        later_outcome(&ChildBranch {
            pr_merged: true,
            pr_url: Some("u"),
            gone: true,
            ..Default::default()
        }),
        done("landed")
    );

    assert_eq!(
        later_outcome(&ChildBranch {
            gone: true,
            work_landed: true,
            ..Default::default()
        }),
        done("landed")
    );
    assert_eq!(
        flow_gone_settled(
            &ChildBranch {
                gone: true,
                work_landed: true,
                ..Default::default()
            },
            true
        ),
        FlowGone::Settled(done("landed").unwrap())
    );

    assert_eq!(
        later_outcome(&ChildBranch {
            gone: true,
            ..Default::default()
        }),
        failed("dropped")
    );
    assert_eq!(
        later_outcome(&ChildBranch {
            pr_url: Some("u"),
            pr_closed: true,
            ..Default::default()
        }),
        failed("PR closed")
    );
    assert_eq!(
        later_outcome(&ChildBranch {
            pr_url: Some("u"),
            pr_closed: true,
            entry: Some(&queued),
            ..Default::default()
        }),
        None
    );
    assert_eq!(
        later_outcome(&ChildBranch {
            gone: true,
            pr_url: Some("u"),
            ..Default::default()
        }),
        None
    );
    assert_eq!(
        later_outcome(&ChildBranch {
            gone: true,
            pr_url: Some("u"),
            pr_closed: true,
            ..Default::default()
        }),
        failed("PR closed")
    );

    assert_eq!(later_outcome(&ChildBranch::default()), None);
    assert_eq!(
        later_outcome(&ChildBranch {
            verdict: Some("approve"),
            ..Default::default()
        }),
        None
    );
    assert_eq!(
        later_outcome(&ChildBranch {
            pr_url: Some("u"),
            ..Default::default()
        }),
        None
    );
    assert_eq!(
        later_outcome(&ChildBranch {
            entry: Some(&red),
            ..Default::default()
        }),
        None
    );

    // flowGoneSettled
    assert_eq!(
        flow_gone_settled(
            &ChildBranch {
                entry: Some(&landed),
                ..Default::default()
            },
            true
        ),
        FlowGone::Settled(done("landed").unwrap())
    );
    assert_eq!(
        flow_gone_settled(
            &ChildBranch {
                pr_merged: true,
                ..Default::default()
            },
            true
        ),
        FlowGone::Settled(done("landed").unwrap())
    );
    assert_eq!(
        flow_gone_settled(
            &ChildBranch {
                entry: Some(&red),
                ..Default::default()
            },
            true
        ),
        FlowGone::Settled(failed("sent back").unwrap())
    );
    assert_eq!(
        flow_gone_settled(
            &ChildBranch {
                pr_url: Some("u"),
                ..Default::default()
            },
            true
        ),
        FlowGone::Settled(done("PR opened").unwrap())
    );
    assert_eq!(
        flow_gone_settled(
            &ChildBranch {
                entry: Some(&queued),
                ..Default::default()
            },
            true
        ),
        FlowGone::Waits
    );
    assert_eq!(
        flow_gone_settled(
            &ChildBranch {
                pr_url: Some("u"),
                pr_closed: true,
                ..Default::default()
            },
            true
        ),
        FlowGone::Unknown
    );
    assert_eq!(
        flow_gone_settled(
            &ChildBranch {
                verdict: Some("approve"),
                ..Default::default()
            },
            true
        ),
        FlowGone::Unknown
    );
    assert_eq!(
        flow_gone_settled(&ChildBranch::default(), true),
        FlowGone::Unknown
    );
    assert_eq!(
        flow_gone_settled(
            &ChildBranch {
                gone: true,
                ..Default::default()
            },
            true
        ),
        FlowGone::Unknown
    );

    // flowGoneSettled with branchState
    assert_eq!(
        flow_gone_settled(
            &ChildBranch {
                branch_state: Some("ready"),
                verdict: Some("approve"),
                ..Default::default()
            },
            false
        ),
        FlowGone::Settled(done("ready").unwrap())
    );
    assert_eq!(
        flow_gone_settled(
            &ChildBranch {
                branch_state: Some("ready"),
                verdict: Some("auto"),
                ..Default::default()
            },
            false
        ),
        FlowGone::Waits
    );
    assert_eq!(
        flow_gone_settled(
            &ChildBranch {
                branch_state: Some("ready"),
                ..Default::default()
            },
            false
        ),
        FlowGone::Waits
    );
    assert_eq!(
        flow_gone_settled(
            &ChildBranch {
                branch_state: Some("ready"),
                open_pr: true,
                ..Default::default()
            },
            false
        ),
        FlowGone::Waits
    );
    assert_eq!(
        flow_gone_settled(
            &ChildBranch {
                branch_state: Some("ready"),
                ..Default::default()
            },
            true
        ),
        FlowGone::Settled(done("ready").unwrap())
    );
    assert_eq!(
        flow_gone_settled(
            &ChildBranch {
                branch_state: Some("working"),
                ..Default::default()
            },
            true
        ),
        FlowGone::Waits
    );
    assert_eq!(
        flow_gone_settled(
            &ChildBranch {
                branch_state: Some("nothing"),
                ..Default::default()
            },
            true
        ),
        FlowGone::Settled(done("no change").unwrap())
    );
    assert_eq!(
        flow_gone_settled(
            &ChildBranch {
                branch_state: Some("uncommitted"),
                ..Default::default()
            },
            true
        ),
        FlowGone::Settled(failed("uncommitted").unwrap())
    );

    // notes
    let t = json!({"id": "t1", "title": "tidy the docs", "repo": "api", "note": "n", "action": "ask", "state": "done", "outcome": "ready", "workflow": "review"});
    assert_eq!(
        late_fail_note(&t, "dropped"),
        "canopy: task t1 (tidy the docs) settled ready, then failed: dropped"
    );
    assert_eq!(
        late_fail_note(
            &merge(t.clone(), json!({"outcome": "PR opened"})),
            "PR closed"
        ),
        "canopy: task t1 (tidy the docs) settled PR opened, then failed: PR closed"
    );
    let running = merge(t.clone(), json!({"state": "running"}));
    let es = vec![landed.clone()];
    assert_eq!(
        flow_gone_note(
            &running,
            "landed",
            &ChildLanding {
                entry: Some(&landed),
                entries: Some(&es),
                ..Default::default()
            }
        ),
        [
            "canopy: a task you started has settled",
            "task t1: tidy the docs (repo api)",
            "outcome: landed",
            "result: review ended; its flow is no longer kept",
            "branch: run/b1, landed",
        ]
        .join("\n")
    );
    assert!(
        flow_gone_note(
            &running,
            "PR opened",
            &ChildLanding {
                pr_url: Some("https://github.com/x/api/pull/3"),
                ..Default::default()
            }
        )
        .contains("\nPR: https://github.com/x/api/pull/3")
    );
}

// ---------- nextToStart with held, after and first ----------

#[test]
fn next_to_start_with_held_after_and_first() {
    let mut never = |_: &str, _: usize| false;
    let tasks = vec![held("t1", json!({}))];
    assert!(
        next_to_start(
            &tasks,
            &mut NextToStartCtx {
                working: 0,
                repo_full: &mut never,
                cards: &tasks,
                held: true,
                first: &[]
            }
        )
        .is_empty()
    );

    let tasks = vec![
        held("t1", json!({"after": ["t3"]})),
        held("t2", json!({})),
        held("t3", json!({"state": "running"})),
    ];
    assert_eq!(
        ids_of(&next_to_start(
            &tasks,
            &mut NextToStartCtx {
                working: 1,
                repo_full: &mut never,
                cards: &tasks,
                held: false,
                first: &[]
            }
        )),
        ["t2"]
    );
    let done_tasks = vec![
        held("t1", json!({"after": ["t3"]})),
        held("t3", json!({"state": "done", "outcome": "landed"})),
    ];
    assert_eq!(
        ids_of(&next_to_start(
            &done_tasks,
            &mut NextToStartCtx {
                working: 0,
                repo_full: &mut never,
                cards: &done_tasks,
                held: false,
                first: &[]
            }
        )),
        ["t1"]
    );

    let tasks = vec![
        held("t1", json!({})),
        held("t2", json!({})),
        held("t3", json!({})),
    ];
    assert_eq!(
        ids_of(&next_to_start(
            &tasks,
            &mut NextToStartCtx {
                working: 2,
                repo_full: &mut never,
                cards: &tasks,
                held: false,
                first: &strs(&["t3"])
            }
        )),
        ["t3"]
    );
    assert_eq!(
        ids_of(&next_to_start(
            &tasks,
            &mut NextToStartCtx {
                working: 0,
                repo_full: &mut never,
                cards: &tasks,
                held: false,
                first: &strs(&["t3", "t2"])
            }
        )),
        ["t3", "t2", "t1"]
    );
}

// ---------- a merged PR ----------

#[test]
fn a_merged_pr_lands_a_ready_branch() {
    assert_eq!(
        child_outcome(
            &child(json!({})),
            &ChildLanding {
                pr_merged: true,
                ..Default::default()
            }
        ),
        done("landed")
    );
    assert_eq!(
        child_outcome(
            &child(json!({})),
            &ChildLanding {
                pr_url: Some("https://github.com/x/web/pull/7"),
                pr_merged: true,
                ..Default::default()
            }
        ),
        done("landed")
    );
}

// ---------- a card's flow settling ----------

#[test]
fn a_cards_flow_settling_and_notes() {
    let flow = |over: Value| {
        merge(
            json!({
                "id": "f1", "repoId": "web", "workflow": "review", "verb": "review", "note": "n", "status": "done",
                "steps": [
                    {"name": "look", "status": "passed", "summary": "Found two nits."},
                    {"name": "fix", "status": "passed", "summary": "Fixed both."}
                ],
                "current": 1, "startedAt": 1, "branch": branch(json!({}))
            }),
            over,
        )
    };

    for status in ["working", "waiting", "gated"] {
        assert_eq!(
            flow_settled(
                &flow(json!({"status": status})),
                &ChildBranch::default(),
                true
            ),
            None
        );
    }
    assert_eq!(
        flow_settled(
            &flow(json!({"status": "failed"})),
            &ChildBranch::default(),
            false
        ),
        failed("failed")
    );
    assert_eq!(
        flow_settled(
            &flow(json!({"status": "stopped"})),
            &ChildBranch::default(),
            false
        ),
        failed("stopped")
    );

    assert_eq!(
        flow_settled(
            &flow(json!({"branch": branch(json!({"state": "nothing"}))})),
            &ChildBranch::default(),
            false
        ),
        done("no change")
    );
    let mut no_br = flow(json!({}));
    no_br.as_object_mut().unwrap().shift_remove("branch");
    assert_eq!(
        flow_settled(&no_br, &ChildBranch::default(), false),
        done("no change")
    );
    assert_eq!(
        flow_settled(
            &flow(json!({"branch": branch(json!({"state": "uncommitted"}))})),
            &ChildBranch::default(),
            false
        ),
        failed("uncommitted")
    );
    assert_eq!(
        flow_settled(
            &flow(json!({"branch": branch(json!({"state": "working"}))})),
            &ChildBranch::default(),
            true
        ),
        None
    );

    let q = land_entry(json!({}));
    let q_es = vec![q.clone()];
    let l = land_entry(json!({"state": "landed"}));
    let l_es = vec![l.clone()];
    let f = flow(json!({}));
    assert_eq!(
        flow_settled(
            &f,
            &ChildBranch {
                verdict: Some("auto"),
                entry: Some(&q),
                entries: Some(&q_es),
                ..Default::default()
            },
            true
        ),
        None
    );
    assert_eq!(flow_settled(&f, &ChildBranch::default(), false), None);
    assert_eq!(
        flow_settled(
            &f,
            &ChildBranch {
                entry: Some(&l),
                entries: Some(&l_es),
                ..Default::default()
            },
            false
        ),
        done("landed")
    );
    assert_eq!(
        flow_settled(
            &f,
            &ChildBranch {
                verdict: Some("approve"),
                ..Default::default()
            },
            false
        ),
        done("ready")
    );
    assert_eq!(
        flow_settled(&f, &ChildBranch::default(), true),
        done("ready")
    );

    let t = json!({"id": "t1", "title": "tidy", "repo": "web", "note": "n", "action": "ask", "state": "running"});
    assert_eq!(
        flow_note(
            &t,
            &f,
            &ChildLanding {
                entry: Some(&l),
                entries: Some(&l_es),
                ..Default::default()
            }
        ),
        [
            "canopy: a task you started has settled",
            "task t1: tidy (repo web)",
            "outcome: landed",
            "result: review done, fix: Fixed both.",
            "branch: run/fix-login-ab12cd34, landed",
        ]
        .join("\n")
    );
    let failed_f = flow(json!({
        "status": "failed",
        "steps": [{"name": "look", "status": "passed"}, {"name": "check", "status": "failed", "reason": "tests red"}]
    }));
    assert_eq!(
        flow_note(
            &t,
            &failed_f,
            &ChildLanding {
                pr_url: Some("https://github.com/x/web/pull/7"),
                ..Default::default()
            }
        ),
        [
            "canopy: a task you started has settled",
            "task t1: tidy (repo web)",
            "outcome: failed",
            "result: review failed, check: tests red",
            "PR: https://github.com/x/web/pull/7",
        ]
        .join("\n")
    );
    let mut stopped_f = flow(json!({"steps": [], "status": "stopped"}));
    stopped_f.as_object_mut().unwrap().shift_remove("branch");
    assert!(flow_note(&t, &stopped_f, &ChildLanding::default()).contains("result: review stopped"));
}

// ---------- notes: hold, resume, landed, blocked ----------

#[test]
fn the_notes_a_card_sends() {
    let t = json!({"id": "t2", "title": "tidy the docs", "repo": "api", "note": "n", "action": "ask", "state": "queued"});
    assert_eq!(
        hold_note(true),
        "canopy: Eric held the goal; no new card starts until he resumes it"
    );
    assert_eq!(
        hold_note(false),
        "canopy: Eric resumed the goal; queued cards start again"
    );

    let n = landed_note(&merge(t.clone(), json!({"id": "t1"})));
    assert!(n.starts_with("canopy: task t1 ("));
    assert!(n.ends_with(") landed; cards that wait for it can start"));
    assert_eq!(
        n,
        "canopy: task t1 (tidy the docs) landed; cards that wait for it can start"
    );
    assert_eq!(
        blocked_note(&t, "waits for t1, which failed", None, None),
        "canopy: task t2 (tidy the docs) waits for t1, which failed; it stays queued until Eric takes its after off or removes it"
    );
    assert_eq!(
        blocked_note(&t, "waits for t1, which failed", Some("t1"), None),
        "canopy: task t2 (tidy the docs) waits for t1, which failed; it stays queued until Eric takes its after off or removes it, or a new run on t1's branch reopens t1"
    );
}

// ---------- coordWorkflows ----------

#[test]
fn what_the_coordinator_reads_of_workflows() {
    let entry = |name: &str, source: &str, extra: Value| {
        let wf = merge(
            json!({
                "name": name,
                "label": format!("Label {name}"),
                "verb": name,
                "blurb": format!("does {name}"),
                "when": "always",
                "expectsChange": true,
                "notePlaceholder": "",
                "noteRequired": false,
                "steps": [
                    {"name": "build", "tools": [], "turns": 5, "check": "bun test", "gate": "continue", "body": "SECRET BODY", "retries": 0, "back": "build", "evidence": [], "after": [], "mode": "auto"},
                    {"name": "look", "tools": [], "turns": 5, "check": null, "gate": "ask", "body": "more", "retries": 0, "back": "look", "evidence": [], "after": ["build"], "mode": "manual"}
                ],
                "budget": null,
                "source": source,
                "file": format!("/abs/{name}.md")
            }),
            extra,
        );
        json!({"ok": true, "workflow": wf})
    };
    let out = coord_workflows(&[
        entry("ship", "bundled", json!({})),
        entry("mine", "user", json!({})),
        entry("theirs", "repo", json!({})),
        entry("scout", "bundled", json!({"listed": false})),
        json!({"ok": false, "name": "broken", "source": "user", "file": "/abs/broken.md", "error": "bad"}),
    ]);
    let names: Vec<&str> = out.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(names, ["ship", "mine"]);
    assert_eq!(
        out[0],
        CoordWorkflow {
            name: "ship".into(),
            label: "Label ship".into(),
            blurb: "does ship".into(),
            source: "bundled".into(),
            steps: vec![
                CoordWorkflowStep {
                    name: "build".into(),
                    gate: "continue".into(),
                    mode: "auto".into()
                },
                CoordWorkflowStep {
                    name: "look".into(),
                    gate: "ask".into(),
                    mode: "manual".into()
                },
            ]
        }
    );
    let dumped = serde_json::to_string(&out).unwrap();
    assert!(!dumped.contains("SECRET BODY"));
    assert!(!dumped.contains("/abs/"));
}

// ---------- standing rules & brief ----------

#[test]
fn standing_rules_and_brief() {
    assert_eq!(
        with_standing_rules("BRIEF", Some("  Prefer the quick loadout.\n")),
        "BRIEF\n\n## Eric's standing rules\n\nPrefer the quick loadout."
    );
    assert_eq!(with_standing_rules("BRIEF", None), "BRIEF");
    assert_eq!(with_standing_rules("BRIEF", Some(" \n\t ")), "BRIEF");
    assert_eq!(
        goal_repo_line("playground/canopy-trigger-test"),
        "Eric started this goal at the repo playground/canopy-trigger-test. Plan its cards there unless the goal names other repos; do not ask which repo."
    );
    let brief_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../lib/coordinator.md");
    let text = std::fs::read_to_string(&brief_path).expect("lib/coordinator.md readable");
    assert!(!text.contains(r#""run": "<your run id>""#));
    assert!(text.contains(r#"leave "run" out"#));
}

// ---------- a goal from the top ----------

#[test]
fn a_goal_from_the_top() {
    assert!(is_goal_anchor("~goal"));
    assert!(is_goal_anchor("mini|~goal"));
    assert!(!is_goal_anchor("canopy"));
    let a = goal_anchor("/home/eric/dev");
    assert_eq!(
        (a.id.as_str(), a.name.as_str(), a.path.as_str()),
        ("~goal", "goal", "/home/eric/dev")
    );

    let empty: [&str; 0] = [];
    assert_eq!(
        goal_top_line(&empty, None, &empty),
        "Eric started this goal from canopy's top, at no repo. When the goal leaves the repo open, ask which."
    );
    assert_eq!(
        goal_top_line(
            &["web/shop", "canopy"],
            Some("/c/goal-files/ab12cd34"),
            &["shot.png", "notes.md"]
        ),
        "Eric started this goal from canopy's top, at no repo. He named these repos: web/shop, canopy. Plan there first. His files are in /c/goal-files/ab12cd34: shot.png, notes.md. Read each before you plan, and list the ones a card's worker needs in its \"files\". When the goal leaves the repo open, ask which."
    );

    assert_eq!(
        goal_file_names(&["../x.png", "a/b.png", "", "..", "b.png", "b.png"]),
        [
            "x.png",
            "b.png",
            "file",
            "file (2)",
            "b (2).png",
            "b (3).png"
        ]
    );
    assert_eq!(
        goal_file_names(&[
            "sh\u{0000}ot.png",
            "no\ntes\r.md",
            "\u{0007}\u{001b}\u{007f}.png",
            "tab\there.txt"
        ]),
        ["shot.png", "notes.md", ".png", "tabhere.txt"]
    );
    assert_eq!(
        goal_file_names(&["\u{0000}", "\u{0000}/\u{0000}"]),
        ["file", "file (2)"]
    );
    assert_eq!(
        goal_file_names(&["notes.md. . ", "plan.  ", "...", ". .", "a/.. "]),
        ["notes.md", "plan", "file", "file (2)", "file (3)"]
    );

    let long_inputs = [
        format!("{}.png", "a".repeat(300)),
        "b".repeat(250),
        format!("c.{}", "d".repeat(300)),
    ];
    let long_out = goal_file_names(&long_inputs);
    assert_eq!(long_out[0], format!("{}.png", "a".repeat(196)));
    assert_eq!(long_out[1], "b".repeat(200));
    assert_eq!(long_out[2].len(), 200);
    assert!(long_out[2].starts_with("c.ddd"));

    assert_eq!(
        goal_file_names(&[format!("{}. {}", "e".repeat(198), "f".repeat(50))]),
        ["e".repeat(198)]
    );
    assert_eq!(
        goal_file_names(&["\u{1F600}".repeat(250)]),
        ["\u{1F600}".repeat(60)]
    );
    let kana = goal_file_names(&[format!("{}.pdf", "あ".repeat(100))]);
    assert_eq!(kana[0], format!("{}.pdf", "あ".repeat(78)));
    assert!(kana[0].len() <= 240);
    assert_eq!(
        goal_file_names(&[
            format!("{}.png", "a".repeat(300)),
            format!("{}.png", "a".repeat(301))
        ]),
        [
            format!("{}.png", "a".repeat(196)),
            format!("{} (2).png", "a".repeat(196))
        ]
    );

    assert_eq!(
        card_files_line("/c/goal-files/ab12cd34", &["shot.png"]),
        "Files from Eric for this task: /c/goal-files/ab12cd34/shot.png"
    );
}

// ---------- a card's files ----------

#[test]
fn a_cards_files() {
    let empty_lo = empty_loadouts();
    let one_file = strs(&["shot.png"]);
    let no_files: Vec<String> = vec![];
    let ctx = base_ctx(&[], 1, &empty_lo, &one_file);
    let ctx_empty = base_ctx(&[], 1, &empty_lo, &no_files);

    assert_eq!(
        validate_plan(&json!([task(json!({"files": ["shot.png"]}))]), &ctx),
        Ok(vec![
            json!({"title": "fix the login", "repo": "web", "note": "the login form drops the email", "action": "propose", "files": ["shot.png"]})
        ])
    );
    assert_eq!(
        validate_plan(&json!([task(json!({"files": ["nope.png"]}))]), &ctx),
        Err("tasks[0].files: the goal has no file nope.png".into())
    );
    assert_eq!(
        validate_plan(&json!([task(json!({"files": ["shot.png"]}))]), &ctx_empty),
        Err("tasks[0].files: the goal has no files".into())
    );
    assert_eq!(
        validate_plan(&json!([task(json!({"files": "shot.png"}))]), &ctx),
        Err("tasks[0].files must be a list of the goal's file names".into())
    );
    let many: Vec<String> = (0..11).map(|i| format!("f{i}.png")).collect();
    let ctx_many = base_ctx(&[], 1, &empty_lo, &many);
    assert_eq!(
        validate_plan(&json!([task(json!({"files": many}))]), &ctx_many),
        Err("tasks[0].files: at most 10 files".into())
    );

    assert_eq!(
        validate_plan(
            &json!([task(json!({"files": ["shot.png"], "times": 2}))]),
            &ctx
        ),
        Err("tasks[0].files: a card with files runs once, without a workflow".into())
    );
    let ship_wf = |_: &str| vec![wf("ship", false)];
    let mut ctx_wf = base_ctx(&[], 1, &empty_lo, &one_file);
    ctx_wf.workflows = &ship_wf;
    assert_eq!(
        validate_plan(
            &json!([task(json!({"files": ["shot.png"], "workflow": "ship"}))]),
            &ctx_wf
        ),
        Err("tasks[0].files: a card with files runs once, without a workflow".into())
    );

    let c = json!({"id": "t1", "title": "x", "repo": "web", "note": "n", "action": "propose", "state": "proposed"});
    let two_files = strs(&["shot.png", "b.png"]);
    let cards = vec![c.clone()];
    let ctx2 = base_ctx(&cards, 1, &empty_lo, &two_files);
    let set = edit_card(&c, &obj(json!({"files": ["b.png"]})), &ctx2).unwrap();
    assert_eq!(set, merge(c.clone(), json!({"files": ["b.png"]})));
    let cards_set = vec![set.clone()];
    let ctx_no = base_ctx(&cards_set, 1, &empty_lo, &no_files);
    assert_eq!(
        edit_card(&set, &obj(json!({"title": "y"})), &ctx_no),
        Ok(merge(set.clone(), json!({"title": "y"})))
    );
    assert_eq!(
        edit_card(&set, &obj(json!({"files": null})), &ctx2),
        Ok(c.clone())
    );
    assert_eq!(
        edit_card(&c, &obj(json!({"files": ["nope.png"]})), &ctx2),
        Err("t1.files: the goal has no file nope.png".into())
    );
}

// ---------- a card in a kept tree ----------

#[test]
fn a_card_in_a_kept_tree() {
    let empty_lo = empty_loadouts();
    let files: Vec<String> = vec![];
    let ctx = base_ctx(&[], 1, &empty_lo, &files);

    assert_eq!(
        validate_plan(
            &json!([task(json!({"action": "ask", "tree": "feat/login"}))]),
            &ctx
        ),
        Ok(vec![
            json!({"title": "fix the login", "repo": "web", "note": "the login form drops the email", "action": "ask", "tree": "feat/login"})
        ])
    );
    assert_eq!(
        validate_plan(&json!([task(json!({"action": "ask", "tree": 5}))]), &ctx),
        Err("tasks[0].tree must be a branch name".into())
    );
    assert_eq!(
        validate_plan(
            &json!([task(json!({"action": "ask", "tree": "has space"}))]),
            &ctx
        ),
        Err("tasks[0].tree: has space is not a branch name git accepts".into())
    );
    assert_eq!(
        validate_plan(
            &json!([task(json!({"action": "ask", "tree": "feat/x", "times": 2}))]),
            &ctx
        ),
        Err("tasks[0].tree: a card in a tree runs once, without a workflow".into())
    );
    let rev_wf = |_: &str| vec![wf("review", false)];
    let mut ctx_wf = base_ctx(&[], 1, &empty_lo, &files);
    ctx_wf.workflows = &rev_wf;
    assert_eq!(
        validate_plan(
            &json!([task(
                json!({"action": "ask", "tree": "feat/x", "workflow": "review"})
            )]),
            &ctx_wf
        ),
        Err("tasks[0].tree: a card in a tree runs once, without a workflow".into())
    );

    let known_tree = |r: &str| {
        if r == "trees:web/feat-x" {
            Some(RepoLocation::Local)
        } else {
            known_default(r)
        }
    };
    let is_tree_card = |r: &str| r.starts_with("trees:");
    let mut ctx_t = base_ctx(&[], 1, &empty_lo, &files);
    ctx_t.known = &known_tree;
    ctx_t.tree_card = &is_tree_card;
    let words = r#"tasks[0].repo: trees:web/feat-x is a kept worktree; name its repo and put the branch in "tree""#;
    assert_eq!(
        validate_plan(
            &json!([task(
                json!({"action": "ask", "repo": "trees:web/feat-x", "tree": "feat/y"})
            )]),
            &ctx_t
        ),
        Err(words.into())
    );
    assert_eq!(
        validate_plan(
            &json!([task(json!({"action": "ask", "repo": "trees:web/feat-x"}))]),
            &ctx_t
        ),
        Err(words.into())
    );

    let plain = json!({"id": "t1", "title": "x", "repo": "web", "note": "n", "action": "ask", "state": "proposed"});
    let edit_words = r#"t1.repo: trees:web/feat-x is a kept worktree; name its repo and put the branch in "tree""#;
    assert_eq!(
        edit_card(&plain, &obj(json!({"repo": "trees:web/feat-x"})), &ctx_t),
        Err(edit_words.into())
    );
    assert_eq!(
        edit_card(
            &merge(plain.clone(), json!({"tree": "feat/x"})),
            &obj(json!({"repo": "trees:web/feat-x"})),
            &ctx_t
        ),
        Err(edit_words.into())
    );
    let old = merge(
        plain.clone(),
        json!({"id": "t2", "repo": "trees:web/feat-x", "state": "queued"}),
    );
    let cards_old = vec![plain.clone(), old.clone()];
    let mut ctx_old = base_ctx(&cards_old, 1, &empty_lo, &files);
    ctx_old.known = &known_tree;
    ctx_old.tree_card = &is_tree_card;
    assert_eq!(
        edit_card(&old, &obj(json!({"after": ["t1"]})), &ctx_old),
        Ok(merge(old.clone(), json!({"after": ["t1"]})))
    );

    // edit never gives a card both a tree and a workflow or times, in either order
    let flow_c = json!({"id": "t1", "title": "x", "repo": "web", "note": "n", "action": "ask", "state": "proposed", "workflow": "review"});
    let in_tree = json!({"id": "t1", "title": "x", "repo": "web", "note": "n", "action": "ask", "state": "proposed", "tree": "feat/x"});
    let many_c = json!({"id": "t1", "title": "x", "repo": "web", "note": "n", "action": "ask", "state": "proposed", "times": 2});
    let err = Err("t1.tree: a card in a tree runs once, without a workflow".into());
    assert_eq!(
        edit_card(&flow_c, &obj(json!({"tree": "feat/x"})), &ctx_wf),
        err
    );
    assert_eq!(
        edit_card(&in_tree, &obj(json!({"workflow": "review"})), &ctx_wf),
        err
    );
    assert_eq!(
        edit_card(&many_c, &obj(json!({"tree": "feat/x"})), &ctx_wf),
        err
    );
    assert_eq!(edit_card(&in_tree, &obj(json!({"times": 2})), &ctx_wf), err);
    assert_eq!(
        edit_card(
            &flow_c,
            &obj(json!({"tree": "feat/x", "workflow": null})),
            &ctx_wf
        ),
        Ok(in_tree.clone())
    );

    // keeps, clears or refuses tree
    let kept = edit_card(&in_tree, &obj(json!({"note": "m"})), &ctx).unwrap();
    assert_eq!(kept["tree"], json!("feat/x"));
    assert_eq!(kept["note"], json!("m"));
    let cleared = edit_card(&in_tree, &obj(json!({"tree": null})), &ctx).unwrap();
    assert_eq!(cleared.get("tree"), None);
    assert_eq!(
        edit_card(
            &merge(in_tree.clone(), json!({"state": "queued"})),
            &obj(json!({"tree": "feat/y"})),
            &ctx
        ),
        Err("t1 is queued; only its loadout and after change".into())
    );
}

#[test]
fn the_facts_line_names_the_tree() {
    assert_eq!(
        card_carries(&held("t1", json!({"tree": "feat/x"})))
            .tree
            .as_deref(),
        Some("in tree feat/x")
    );
    assert_eq!(
        card_carries(&held("t1", json!({"equip": {"loadout": "none"}})))
            .loadout
            .map(|l| l.0)
            .as_deref(),
        Some("no loadout")
    );
    assert_eq!(
        card_carries(&held(
            "t1",
            json!({"equip": {"loadout": "quick", "provider": "gw"}})
        ))
        .loadout,
        Some(("quick, changed".into(), "loadout quick; provider gw".into()))
    );
}

// ---------- tree cards: start, wait, settle ----------

#[test]
fn tree_cards_start_wait_settle() {
    let tc = |over: Value| {
        merge(
            json!({"id": "t1", "title": "try it", "repo": "web", "note": "n", "action": "ask", "state": "queued", "tree": "feat/x"}),
            over,
        )
    };
    let in_place = |over: Value| {
        let mut r = child(over);
        r.as_object_mut().unwrap().shift_remove("branch");
        r
    };

    assert_eq!(tree_step("feat/x", None, false), TreeStep::Add);
    assert_eq!(
        tree_step("feat/x", Some(&json!({"state": "preparing"})), false),
        TreeStep::Wait("making tree feat/x".into())
    );
    assert_eq!(
        tree_step("feat/x", Some(&json!({"state": "merging"})), false),
        TreeStep::Wait("waiting for tree feat/x to be free".into())
    );
    assert_eq!(
        tree_step(
            "feat/x",
            Some(&json!({"state": "failed", "why": "setup exited 3\nbroken\n"})),
            false
        ),
        TreeStep::Fail("tree feat/x failed: setup exited 3; broken".into())
    );
    assert_eq!(
        tree_step("feat/x", Some(&json!({"state": "failed"})), false),
        TreeStep::Fail("tree feat/x failed: its setup failed".into())
    );
    assert_eq!(
        tree_step("feat/x", Some(&json!({"state": "ready"})), true),
        TreeStep::Wait("waiting for tree feat/x to be free".into())
    );
    assert_eq!(
        tree_step("feat/x", Some(&json!({"state": "ready"})), false),
        TreeStep::Start
    );

    assert_eq!(
        [
            is_tree_wait(Some("making tree feat/x")),
            is_tree_wait(Some("waiting for tree feat/x to be free")),
            is_tree_wait(Some("waiting for a branch slot in web")),
            is_tree_wait(None),
        ],
        [true, true, false, false]
    );

    let mut always_full = |_: &str, _: usize| true;
    let mut t2 = tc(json!({"id": "t2"}));
    t2.as_object_mut().unwrap().shift_remove("tree");
    assert_eq!(
        ids_of(&next_to_start(
            &[tc(json!({})), t2],
            &mut NextToStartCtx {
                working: 0,
                repo_full: &mut always_full,
                cards: &[],
                held: false,
                first: &[]
            }
        )),
        ["t1"]
    );

    let mut next = tc(json!({"id": "t2", "after": ["t1"]}));
    next.as_object_mut().unwrap().shift_remove("tree");
    let done_tc = tc(json!({"state": "done", "outcome": "done in tree feat/x"}));
    assert!(after_met(&done_tc));
    assert_eq!(after_wait(&next, &[done_tc.clone(), next.clone()]), None);
    assert!(!card_landed(&done_tc));

    let ran = after_wait(
        &next,
        &[
            tc(json!({"state": "failed", "outcome": "failed", "treeRepo": "trees:web/feat-x"})),
            next.clone(),
        ],
    );
    assert_eq!(
        ran,
        Some(AfterWait {
            words: "waits for t1, which failed".into(),
            blocked: true,
            reopens: Some("t1".into()),
            reopens_tree: Some("feat/x".into())
        })
    );
    let never = after_wait(
        &next,
        &[
            tc(json!({"state": "failed", "outcome": "tree feat/x failed: setup exited 3"})),
            next.clone(),
        ],
    );
    assert_eq!(
        never,
        Some(AfterWait {
            words: "waits for t1, which failed".into(),
            blocked: true,
            reopens: None,
            reopens_tree: None
        })
    );

    let tidy = merge(next.clone(), json!({"title": "tidy the docs"}));
    let r = ran.unwrap();
    assert_eq!(
        blocked_note(
            &tidy,
            &r.words,
            r.reopens.as_deref(),
            r.reopens_tree.as_deref()
        ),
        "canopy: task t2 (tidy the docs) waits for t1, which failed; it stays queued until Eric takes its after off or removes it, or a follow-up in t1's tree feat/x reopens t1"
    );
    let nv = never.unwrap();
    assert_eq!(
        blocked_note(
            &tidy,
            &nv.words,
            nv.reopens.as_deref(),
            nv.reopens_tree.as_deref()
        ),
        "canopy: task t2 (tidy the docs) waits for t1, which failed; it stays queued until Eric takes its after off or removes it"
    );

    assert_eq!(
        tree_settled(&in_place(json!({})), "feat/x"),
        done("done in tree feat/x")
    );
    assert_eq!(
        tree_settled(&in_place(json!({"status": "failed"})), "feat/x"),
        failed("failed")
    );
    assert_eq!(
        tree_settled(&in_place(json!({"status": "stopped"})), "feat/x"),
        failed("stopped")
    );
    assert_eq!(
        tree_settled(&in_place(json!({"proposalState": "turned down"})), "feat/x"),
        failed("plan turned down")
    );
    assert_eq!(
        tree_settled(&in_place(json!({"status": "working"})), "feat/x"),
        None
    );

    assert_eq!(
        tree_note(
            &tc(json!({"state": "running", "run": "c1"})),
            &in_place(json!({})),
            "done in tree feat/x"
        ),
        [
            "canopy: a task you started has settled",
            "task t1: try it (repo web)",
            "outcome: done in tree feat/x",
            "result: Fixed the form and committed it.",
            "tree: feat/x, a kept worktree; Eric merges it from there",
        ]
        .join("\n")
    );
}

// ---------- a project card (FR-067 plan 3) ----------

#[test]
fn a_project_card_plan_and_edit() {
    let idea = |over: Value| {
        merge(
            json!({"title": "a change counter", "note": "count the coins per machine", "action": "project"}),
            over,
        )
    };
    let stored = json!({"title": "a change counter", "repo": "~goal", "note": "count the coins per machine", "action": "project"});
    let proj = |over: Value| {
        merge(
            json!({"id": "t1", "title": "a change counter", "repo": "~goal", "note": "n", "action": "project", "state": "proposed"}),
            over,
        )
    };
    let no_stages = || Some("this backend has nowhere to run a stage".to_string());
    let empty_lo = empty_loadouts();
    let kit = kit_loadouts();
    let files = strs(&["notes.md", "logo.png", "data.json"]);
    let goal_ctx = base_ctx(&[], 1, &empty_lo, &files);

    assert_eq!(
        validate_plan(&json!([idea(json!({}))]), &goal_ctx),
        Ok(vec![stored.clone()])
    );
    assert_eq!(
        validate_plan(&json!([idea(json!({"repo": "~goal"}))]), &goal_ctx),
        Ok(vec![stored.clone()])
    );
    assert_eq!(
        validate_plan(&json!([idea(json!({"repo": "web"}))]), &goal_ctx),
        Err("tasks[0].repo: a project card names no repo".into())
    );
    assert_eq!(
        validate_plan(&json!([idea(json!({"repo": ""}))]), &goal_ctx),
        Err("tasks[0].repo: a project card names no repo".into())
    );

    let x_wf = |_: &str| vec![wf("x", false)];
    let mut rich_ctx = base_ctx(&[], 1, &kit, &files);
    rich_ctx.workflows = &x_wf;
    for over in [
        json!({"times": 2}),
        json!({"workflow": "x"}),
        json!({"tree": "feat/x"}),
        json!({"equip": {"loadout": "quick"}}),
    ] {
        assert_eq!(
            validate_plan(&json!([idea(over)]), &rich_ctx),
            Err("tasks[0]: a project card takes no times, workflow, tree or loadout".into())
        );
    }

    assert_eq!(
        validate_plan(
            &json!([idea(json!({"files": ["notes.md", "logo.png"]}))]),
            &goal_ctx
        ),
        Ok(vec![merge(
            stored.clone(),
            json!({"files": ["notes.md", "logo.png"]})
        )])
    );
    assert_eq!(
        validate_plan(&json!([idea(json!({"files": ["data.json"]}))]), &goal_ctx),
        Err("tasks[0].files: the incubator takes audio, images, pdf, text and markdown; data.json is none of them".into())
    );
    assert_eq!(
        validate_plan(&json!([idea(json!({"files": ["nope.md"]}))]), &goal_ctx),
        Err("tasks[0].files: the goal has no file nope.md".into())
    );

    assert_eq!(
        validate_plan(
            &json!([task(json!({})), idea(json!({"after": ["t1"]}))]),
            &goal_ctx
        ),
        Ok(vec![
            json!({"title": "fix the login", "repo": "web", "note": "the login form drops the email", "action": "propose"}),
            merge(stored.clone(), json!({"after": ["t1"]})),
        ])
    );
    assert_eq!(
        validate_plan(&json!([idea(json!({"after": ["t1"]}))]), &goal_ctx),
        Err("tasks[0].after: a card cannot wait for itself".into())
    );

    let mut no_proj_ctx = base_ctx(&[], 1, &empty_lo, &files);
    no_proj_ctx.projects = &no_stages;
    assert_eq!(
        validate_plan(&json!([task(json!({})), idea(json!({}))]), &no_proj_ctx),
        Err("tasks[1]: this backend has nowhere to run a stage".into())
    );
    assert!(validate_plan(&json!([task(json!({}))]), &no_proj_ctx).is_ok());
    assert_eq!(
        validate_plan(&json!([idea(json!({"times": 2}))]), &no_proj_ctx),
        Err("tasks[0]: a project card takes no times, workflow, tree or loadout".into())
    );

    // incubator seed refused
    let known_seeds = |r: &str| match r {
        "_incubator/shop" => Some(RepoLocation::Local),
        "mini|_incubator/shop" => Some(RepoLocation::Remote),
        other => known_default(other),
    };
    let mut seeds_ctx = base_ctx(&[], 1, &empty_lo, &files);
    seeds_ctx.known = &known_seeds;
    assert_eq!(
        validate_plan(
            &json!([task(json!({"repo": "_incubator/shop"}))]),
            &seeds_ctx
        ),
        Err("tasks[0].repo: _incubator/shop is an incubator seed; a card cannot work in it".into())
    );
    assert_eq!(
        validate_plan(
            &json!([task(json!({"repo": "mini|_incubator/shop"}))]),
            &seeds_ctx
        ),
        Err(
            "tasks[0].repo: mini|_incubator/shop is on another host; a task runs in a local repo"
                .into()
        )
    );
    let plain = held("t1", json!({"state": "proposed"}));
    let cards = vec![plain.clone()];
    let mut seeds_edit = base_ctx(&cards, 1, &empty_lo, &files);
    seeds_edit.known = &known_seeds;
    assert_eq!(
        edit_card(
            &plain,
            &obj(json!({"repo": "_incubator/shop"})),
            &seeds_edit
        ),
        Err("t1.repo: _incubator/shop is an incubator seed; a card cannot work in it".into())
    );
    let old = held("t2", json!({"repo": "_incubator/shop"}));
    let cards_old = vec![plain.clone(), old.clone()];
    let mut seeds_old = base_ctx(&cards_old, 1, &empty_lo, &files);
    seeds_old.known = &known_seeds;
    assert_eq!(
        edit_card(&old, &obj(json!({"after": ["t1"]})), &seeds_old),
        Ok(merge(old.clone(), json!({"after": ["t1"]})))
    );

    // edit never changes action to or from project
    let words = Err("t1: a card's action cannot change to or from project".into());
    assert_eq!(
        edit_card(
            &plain,
            &obj(json!({"action": "project"})),
            &base_ctx(&cards, 1, &empty_lo, &files)
        ),
        words
    );
    let p = proj(json!({}));
    let p_cards = vec![p.clone()];
    assert_eq!(
        edit_card(
            &p,
            &obj(json!({"action": "ask"})),
            &base_ctx(&p_cards, 1, &empty_lo, &files)
        ),
        words
    );
    assert_eq!(
        edit_card(
            &p,
            &obj(json!({"action": "propose"})),
            &base_ctx(&p_cards, 1, &empty_lo, &files)
        ),
        words
    );

    // editing a project card
    let p_ctx = base_ctx(&p_cards, 1, &kit, &files);
    assert_eq!(
        edit_card(
            &p,
            &obj(json!({"title": "coins", "note": "a tally per machine"})),
            &p_ctx
        ),
        Ok(merge(
            p.clone(),
            json!({"title": "coins", "note": "a tally per machine"})
        ))
    );
    assert_eq!(
        edit_card(&p, &obj(json!({"files": ["notes.md"]})), &p_ctx),
        Ok(merge(p.clone(), json!({"files": ["notes.md"]})))
    );
    assert_eq!(
        edit_card(&p, &obj(json!({"files": ["data.json"]})), &p_ctx),
        Err("t1.files: the incubator takes audio, images, pdf, text and markdown; data.json is none of them".into())
    );
    assert_eq!(
        edit_card(&p, &obj(json!({"equip": {"loadout": "quick"}})), &p_ctx),
        Err("t1: a project card takes no times, workflow, tree or loadout".into())
    );
    assert_eq!(
        edit_card(&p, &obj(json!({"times": 2})), &p_ctx),
        Err("t1: a project card takes no times, workflow, tree or loadout".into())
    );
    let q_proj = proj(json!({"state": "queued"}));
    let other = held("t2", json!({"state": "done"}));
    let q_cards = vec![q_proj.clone(), other];
    assert_eq!(
        edit_card(
            &q_proj,
            &obj(json!({"after": ["t2"]})),
            &base_ctx(&q_cards, 1, &empty_lo, &files)
        ),
        Ok(merge(q_proj.clone(), json!({"after": ["t2"]})))
    );
    let mut p_no_ctx = base_ctx(&p_cards, 1, &empty_lo, &files);
    p_no_ctx.projects = &no_stages;
    assert_eq!(
        edit_card(&p, &obj(json!({"title": "coins"})), &p_no_ctx),
        Err("t1: this backend has nowhere to run a stage".into())
    );

    // isProjectCard & cardCarries
    assert!(is_project_card(&p));
    assert!(!is_project_card(&held("t2", json!({}))));
    assert_eq!(card_carries(&p).project.as_deref(), Some("new project"));
    assert_eq!(card_carries(&held("t2", json!({}))).project, None);
}

#[test]
fn a_project_card_steps_waits_start_and_notes() {
    let proj = |id: &str, state: &str, over: Value| {
        merge(
            json!({"id": id, "title": "a tide chart app", "repo": "~goal", "note": "n", "action": "project", "state": state}),
            over,
        )
    };
    let sp = |over: Value| merge(json!({"status": "building", "slug": "tides"}), over);

    for status in ["clarifying", "approving", "parked"] {
        let step = project_step(&sp(
            json!({"status": status, "questions": [{"id": "q", "text": "which?"}], "parked": "no key"}),
        ));
        match step {
            ProjectStep::Wait { wait, .. } => assert!(is_project_wait(Some(&wait))),
            other => panic!("expected Wait, got {other:?}"),
        }
    }
    assert!(!is_project_wait(Some("in the incubator: building")));
    assert!(!is_project_wait(Some("in the incubator: clarifying")));
    assert!(!is_project_wait(Some("live as tides")));
    assert!(!is_project_wait(None));

    assert_eq!(
        project_step(&sp(
            json!({"status": "clarifying", "questions": [{"id": "q", "text": "which?"}]})
        )),
        ProjectStep::Wait {
            wait: "the project waits on your answers in the incubator".into(),
            needs_you: true
        }
    );
    assert_eq!(
        project_step(&sp(json!({"status": "clarifying"}))),
        ProjectStep::Wait {
            wait: "in the incubator: clarifying".into(),
            needs_you: false
        }
    );
    assert_eq!(
        project_step(&sp(json!({"status": "clarifying", "questions": []}))),
        ProjectStep::Wait {
            wait: "in the incubator: clarifying".into(),
            needs_you: false
        }
    );
    assert_eq!(
        project_step(&sp(json!({"status": "approving"}))),
        ProjectStep::Wait {
            wait: "the project waits on your yes in the incubator".into(),
            needs_you: true
        }
    );
    assert_eq!(
        project_step(&sp(json!({"status": "parked", "parked": "tests failed"}))),
        ProjectStep::Wait {
            wait: "the project is parked: tests failed".into(),
            needs_you: true
        }
    );
    assert_eq!(
        project_step(&sp(json!({"status": "parked"}))),
        ProjectStep::Wait {
            wait: "the project is parked: see the incubator".into(),
            needs_you: true
        }
    );
    assert_eq!(
        project_step(&sp(json!({"status": "live"}))),
        ProjectStep::Done("live as tides".into())
    );
    assert_eq!(
        project_step(&sp(json!({"status": "live", "privateRepo": "eric/tides"}))),
        ProjectStep::Done("live as tides, eric/tides".into())
    );
    assert_eq!(
        project_step(&sp(
            json!({"status": "handed-off", "privateRepo": "eric/tides"})
        )),
        ProjectStep::Done("handed off as tides, eric/tides".into())
    );
    assert_eq!(
        project_step(&sp(json!({"status": "handed-off"}))),
        ProjectStep::Done("handed off as tides".into())
    );
    assert_eq!(
        project_step(&sp(json!({"status": "rejected"}))),
        ProjectStep::Fail("the project was rejected".into())
    );
    assert_eq!(
        project_step(&sp(json!({"status": "stopped"}))),
        ProjectStep::Fail("the project was stopped".into())
    );
    assert_eq!(
        project_step(&sp(json!({"status": "building"}))),
        ProjectStep::Wait {
            wait: "in the incubator: building".into(),
            needs_you: false
        }
    );
    assert_eq!(PROJECT_GONE, "the project was dismissed");

    // nextToStart takes no place and never reads repoFull for a project card
    let tasks = vec![
        card("t1", "web", "running"),
        card("t2", "web", "running"),
        card("t3", "api", "running"),
        proj("t4", "queued", json!({})),
    ];
    let mut guard = |repo: &str, _: usize| {
        assert_ne!(repo, "~goal", "repoFull read for a project card");
        false
    };
    assert_eq!(
        ids_of(&next_to_start(
            &tasks,
            &mut NextToStartCtx {
                working: 3,
                repo_full: &mut guard,
                cards: &tasks,
                held: false,
                first: &[]
            }
        )),
        ["t4"]
    );

    let mut never = |_: &str, _: usize| false;
    let tasks = vec![
        card("t1", "web", "running"),
        card("t2", "web", "running"),
        card("t3", "api", "running"),
        card("t4", "web", "queued"),
        proj("t5", "queued", json!({})),
        card("t6", "api", "queued"),
    ];
    assert_eq!(
        ids_of(&next_to_start(
            &tasks,
            &mut NextToStartCtx {
                working: 3,
                repo_full: &mut never,
                cards: &tasks,
                held: false,
                first: &[]
            }
        )),
        ["t5"]
    );
    assert!(
        next_to_start(
            &tasks,
            &mut NextToStartCtx {
                working: 3,
                repo_full: &mut never,
                cards: &tasks,
                held: true,
                first: &[]
            }
        )
        .is_empty()
    );

    let queued = vec![
        card("t1", "web", "queued"),
        card("t2", "api", "queued"),
        proj("t3", "queued", json!({})),
    ];
    assert!(
        next_to_start(
            &queued,
            &mut NextToStartCtx {
                working: 0,
                repo_full: &mut never,
                cards: &queued,
                held: true,
                first: &[]
            }
        )
        .is_empty()
    );
    assert_eq!(
        ids_of(&next_to_start(
            &queued,
            &mut NextToStartCtx {
                working: 0,
                repo_full: &mut never,
                cards: &queued,
                held: false,
                first: &strs(&["t3"])
            }
        )),
        ["t3", "t1", "t2"]
    );
    assert_eq!(
        ids_of(&next_to_start(
            &queued,
            &mut NextToStartCtx {
                working: 2,
                repo_full: &mut never,
                cards: &queued,
                held: false,
                first: &strs(&["t3"])
            }
        )),
        ["t3", "t1"]
    );
    assert_eq!(
        ids_of(&next_to_start(
            &queued,
            &mut NextToStartCtx {
                working: 2,
                repo_full: &mut never,
                cards: &queued,
                held: false,
                first: &strs(&["t2"])
            }
        )),
        ["t2", "t3"]
    );

    let tasks4 = vec![card("t1", "web", "queued"), proj("t2", "queued", json!({}))];
    assert_eq!(
        ids_of(&next_to_start(
            &tasks4,
            &mut NextToStartCtx {
                working: 4,
                repo_full: &mut never,
                cards: &tasks4,
                held: false,
                first: &[]
            }
        )),
        ["t2"]
    );

    // afterMet and afterWait
    assert!(after_met(&proj("t1", "done", json!({}))));
    assert!(!after_met(&proj("t1", "running", json!({}))));
    let failed_p = proj(
        "t1",
        "failed",
        json!({"outcome": "the project was rejected", "sprout": "sp_aaaaaaaaaaaa"}),
    );
    let after_c = merge(card("t2", "web", "queued"), json!({"after": ["t1"]}));
    assert_eq!(
        after_wait(&after_c, &[failed_p, after_c.clone()]),
        Some(AfterWait {
            words: "waits for t1, which failed".into(),
            blocked: true,
            reopens: None,
            reopens_tree: None
        })
    );

    // isRunCard
    assert!(!is_run_card(&proj("t1", "queued", json!({}))));
    assert!(is_run_card(&card("t2", "web", "queued")));

    // projectNote wait & terminal
    assert_eq!(
        project_note(
            &proj("t3", "queued", json!({})),
            "the project waits on your answers in the incubator",
            ProjectNoteState::Waits
        ),
        r#"canopy: task t3 (new project "a tide chart app") needs Eric: the project waits on Eric's answers in the incubator"#
    );
    assert_eq!(
        project_note(
            &proj("t1", "queued", json!({})),
            "the project waits on your yes in the incubator",
            ProjectNoteState::Waits
        ),
        r#"canopy: task t1 (new project "a tide chart app") needs Eric: the project waits on Eric's yes in the incubator"#
    );
    assert_eq!(
        project_note(
            &proj("t1", "queued", json!({})),
            "the project is parked: add your Vercel token",
            ProjectNoteState::Waits
        ),
        r#"canopy: task t1 (new project "a tide chart app") needs Eric: the project is parked: add your Vercel token"#
    );

    assert_eq!(
        project_note(
            &proj("t1", "queued", json!({})),
            "live as tides",
            ProjectNoteState::Done
        ),
        [
            "canopy: a task you started has settled",
            "task t1: a tide chart app (new project)",
            "outcome: done",
            "result: live as tides",
        ]
        .join("\n")
    );
    assert!(
        project_note(
            &proj("t1", "queued", json!({})),
            "the project was rejected",
            ProjectNoteState::Failed
        )
        .contains("outcome: failed")
    );
    assert!(
        start_note(&proj("t1", "queued", json!({})), "no stages")
            .contains("task t1: a tide chart app (new project)")
    );
}

#[test]
fn the_counts_name_each_state_in_order_and_one_card_is_a_card() {
    let tasks = [
        held("t1", json!({"state": "running"})),
        held("t2", json!({"state": "proposed"})),
    ];
    assert_eq!(card_counts(&tasks), "2 cards · 1 proposed, 1 running");
    assert_eq!(card_counts(&tasks[..1]), "1 card · 1 running");
    assert_eq!(card_counts(&[]), "0 cards");
}
