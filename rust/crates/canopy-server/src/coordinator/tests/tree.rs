//! `describe("a card in a kept tree (FR-067 plan 2)")`, with its
//! `describe("its own words")`, `describe("settling")`,
//! `describe("adoption (Review Focus 2)")`, `describe("the limit")` and
//! `describe("the follow-up route")`.

use super::*;
use std::sync::atomic::AtomicBool;

const LIMIT: &str = "You've hit your limit · resets 3pm";
const FEAT_X: &str = "trees:web/feat-x";
/// `Date.UTC(2026, 9, 26, 12)`
const NOON: f64 = 1_793_016_000_000.0;
/// how a settled card's note starts
const SETTLED: &str = "canopy: a task you started has settled";

/// What the describe's `beforeEach` makes fresh.
#[derive(Default)]
struct Trees {
    /// the words a tree's start answers with while it is made, by branch
    making: Mutex<HashMap<String, String>>,
    /// a tree's words are answered once: the tree is ready the moment its
    /// first start has answered
    once: AtomicBool,
    /// every start the hub tried, `<coordinator>:<card>`
    tried: Mutex<Vec<String>>,
}

impl Trees {
    fn new() -> Arc<Trees> {
        Arc::new(Trees::default())
    }

    /// `making.set(tree, words)`
    fn make(&self, tree: &str, words: &str) {
        lock(&self.making).insert(tree.into(), words.into());
    }

    /// `making.delete(tree)`
    fn ready(&self, tree: &str) {
        lock(&self.making).remove(tree);
    }

    /// `making.get(tree)`
    fn words(&self, tree: &str) -> Option<String> {
        if self.once.load(Ordering::SeqCst) {
            lock(&self.making).remove(tree)
        } else {
            lock(&self.making).get(tree).cloned()
        }
    }

    fn tried(&self) -> Vec<String> {
        lock(&self.tried).clone()
    }
}

/// `treeRepo()`
fn tree_repo(tree: &str) -> String {
    format!("trees:web/{}", tree.replace('/', "-"))
}

/// `inTree()`: an in-place run in a kept tree: no branch, `parent` the
/// coordinator unless `over` says otherwise, as the runner tells everyone of
/// it. A null in `over` leaves the field out, as the TypeScript's undefined
/// does.
fn in_tree(fx: &Fx, h: &CoordinatorHub, repo_id: &str, over: Value) -> Value {
    let mut r = json!({ "id": format!("c{}", fx.next_n()), "repoId": repo_id, "action": "ask", "status": "working", "startedAt": fx.clock(), "steps": [], "note": "n", "by": "coordinator", "parent": "co1" });
    merge(&mut r, &over);
    if let Some(m) = r.as_object_mut() {
        m.retain(|_, v| !v.is_null());
    }
    fx.set_run(r.clone());
    h.on_run(&r);
    r
}

/// `mine()`: Eric's own run in a tree: it names no coordinator
fn mine(fx: &Fx, h: &CoordinatorHub, repo_id: &str) -> Value {
    let r = json!({ "id": format!("m{}", fx.next_n()), "repoId": repo_id, "action": "ask", "status": "working", "startedAt": fx.clock(), "steps": [], "note": "mine", "by": "person" });
    fx.set_run(r.clone());
    h.on_run(&r);
    r
}

/// whether a run works in the tree `repo_id`, or a workflow runs in place there
fn occupied(fx: &Fx, repo_id: &str) -> bool {
    lock(&fx.runs)
        .iter()
        .any(|r| s(r, "repoId") == Some(repo_id) && s(r, "status") == Some("working"))
        || lock(&fx.flows)
            .iter()
            .any(|f| s(f, "repoId") == Some(repo_id) && !has(f, "branch") && flow_active(f))
}

/// `treeHub()`: a hub whose start runs a tree card in place in its tree, busy
/// while `making` names the branch or another run works there, and a plain
/// card as a branch run.
fn tree_hub(fx: &Arc<Fx>, tk: &Arc<Trees>, over: Over) -> Arc<CoordinatorHub> {
    let tk = tk.clone();
    let start: AsyncStart = Arc::new(move |ctx, coord_id, t, _priority| {
        let tk = tk.clone();
        Box::pin(async move {
            let fx = &ctx.fx;
            lock(&tk.tried).push(format!("{coord_id}:{}", id_of(&t)));
            let Some(tree) = word(&t, "tree") else {
                lock(&fx.started).push(json!({ "coord": coord_id, "task": id_of(&t) }));
                let n = fx.next_n();
                let c = json!({ "id": format!("c{n}"), "repoId": t.get("repo"), "action": t.get("action"), "status": "working", "startedAt": fx.clock(), "steps": [], "note": t.get("note"), "by": "coordinator", "parent": coord_id, "branch": branch(&format!("c{n}"), "working") });
                fx.set_run(c.clone());
                ctx.hub.on_run(&c);
                return Ok(ChildStart::Run(c));
            };
            let repo_id = tree_repo(tree);
            let in_use = occupied(fx, &repo_id);
            let held = tk
                .words(tree)
                .or_else(|| in_use.then(|| format!("waiting for tree {tree} to be free")));
            if let Some(held) = held {
                return Ok(ChildStart::Busy(held));
            }
            lock(&fx.started).push(json!({ "coord": coord_id, "task": id_of(&t) }));
            Ok(ChildStart::Run(in_tree(
                fx,
                &ctx.hub,
                &repo_id,
                json!({ "parent": coord_id, "action": t.get("action"), "note": t.get("note") }),
            )))
        })
    });
    let start_child = over.start_child.clone().or(Some(start));
    hub(
        fx,
        Over {
            start_child,
            ..over
        },
    )
}

/// a follow-up that starts a run in feat/x for its coordinator
fn follow_in_tree() -> AsyncFollow {
    Arc::new(|ctx, coord_id, _t, _note, _priority| {
        Box::pin(async move {
            Ok(ChildResume::Run(in_tree(
                &ctx.fx,
                &ctx.hub,
                FEAT_X,
                json!({ "parent": coord_id }),
            )))
        })
    })
}

/// `doneInTree()`: one tree card on feat/x, started and settled done in its tree
async fn done_in_tree(fx: &Fx, h: &CoordinatorHub) {
    fx.post(
        h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "tree": "feat/x" }))] }),
    )
    .await;
    fx.post(h, "start", json!({ "run": "co1" })).await;
    fx.end(h, "t1", How::default());
    h.idle().await;
    like(
        fx.card("t1"),
        json!({ "state": "done", "outcome": "done in tree feat/x", "run": "c1", "treeRepo": FEAT_X }),
    );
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

/// the notes heard that say a card settled
async fn hear_settled(fx: &Fx, h: &CoordinatorHub) -> Vec<String> {
    hear_all(fx, h)
        .await
        .into_iter()
        .filter(|x| x.starts_with(SETTLED))
        .collect()
}

/// `expect(card).toMatchObject(want)`: only the fields `want` names are compared
#[track_caller]
fn like(got: Option<Value>, want: Value) {
    let got = got.expect("the card");
    for (k, v) in want.as_object().expect("an object") {
        assert_eq!(got.get(k), Some(v), "{k} of {got}");
    }
}

type Row = (String, String, Option<String>);

/// `cards().map((t) => [t.id, t.state, t.outcome])`
fn rows(fx: &Fx) -> Vec<Row> {
    fx.cards()
        .iter()
        .map(|t| {
            (
                id_of(t).to_string(),
                state_of(t).to_string(),
                s(t, "outcome").map(String::from),
            )
        })
        .collect()
}

fn row(id: &str, state: &str, outcome: Option<&str>) -> Row {
    (id.into(), state.into(), outcome.map(String::from))
}

/// a live run ends as `status`, and the runner tells everyone
fn ends(fx: &Fx, h: &CoordinatorHub, id: &str, status: &str) {
    let clock = fx.clock();
    let r = fx.edit_run(id, |r| {
        r["status"] = json!(status);
        r["endedAt"] = json!(clock);
    });
    h.on_run(&r);
}

/// a live run ends at the plan's usage limit, and the runner tells everyone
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

/// `{ ...base, ...over }`
fn with(base: &Value, over: Value) -> Value {
    let mut v = base.clone();
    merge(&mut v, &over);
    v
}

/// `base` with `keys` left out
fn without(base: &Value, keys: &[&str]) -> Value {
    let mut m = obj(base);
    for k in keys {
        m.shift_remove(*k);
    }
    Value::Object(m)
}

/* ---------- its own words ---------- */

#[tokio::test]
async fn a_tree_card_keeps_the_words_its_start_answered_while_a_plain_card_in_a_full_repo_waits_for_a_slot_ontrees_tries_it_again()
 {
    let fx = Fx::new();
    let tk = Trees::new();
    lock(&fx.full).insert("web".into());
    tk.make("feat/x", "making tree feat/x");
    let h = tree_hub(&fx, &tk, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "tree": "feat/x" })), task(json!({ "title": "two" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(
        rows(&fx),
        [
            row("t1", "queued", Some("making tree feat/x")),
            row("t2", "queued", Some("waiting for a branch slot in web")),
        ]
    );
    assert_eq!(tk.tried(), ["co1:t1"]);
    h.on_trees();
    h.idle().await;
    assert_eq!(
        so(fx.card("t1")),
        ("queued".into(), Some("making tree feat/x".into()))
    );
    assert_eq!(tk.tried(), ["co1:t1", "co1:t1"]);
    // the tree is ready: the next word from the trees starts it, in place
    tk.ready("feat/x");
    h.on_trees();
    h.idle().await;
    like(
        fx.card("t1"),
        json!({ "state": "running", "run": "c1", "treeRepo": FEAT_X }),
    );
    assert_eq!(fx.card("t1").unwrap().get("outcome"), None);
    assert_eq!(fx.card("t1").unwrap().get("branch"), None);
    assert_eq!(
        so(fx.card("t2")),
        (
            "queued".into(),
            Some("waiting for a branch slot in web".into())
        )
    );
}

#[tokio::test]
async fn ontrees_pumps_a_coordinator_with_a_queued_tree_card_and_not_one_whose_queued_cards_are_all_plain()
 {
    let fx = Fx::new();
    let tk = Trees::new();
    lock(&fx.full).insert("api".into());
    tk.make("feat/x", "making tree feat/x");
    fx.coordinator(json!({ "id": "co2", "repoId": "api" }));
    let h = tree_hub(&fx, &tk, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "tree": "feat/x" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    fx.post(
        &h,
        "plan",
        json!({ "run": "co2", "tasks": [task(json!({ "repo": "api" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co2" })).await;
    h.idle().await;
    assert_eq!(
        so(fx.card_of("t1", "co2")),
        (
            "queued".into(),
            Some("waiting for a branch slot in api".into())
        )
    );
    // a slot frees in api with no run ending: only a pump of co2 would start its card
    lock(&fx.full).remove("api");
    h.on_trees();
    h.idle().await;
    assert_eq!(tk.tried(), ["co1:t1", "co1:t1"]);
    assert_eq!(so(fx.card_of("t1", "co2")).0, "queued");
}

#[tokio::test]
async fn cards_on_one_tree_go_in_plan_order_a_card_whose_start_makes_the_tree_holds_the_later_ones_on_it_this_pass_even_once_the_tree_is_ready()
 {
    let fx = Fx::new();
    let tk = Trees::new();
    // the tree is ready the moment its first start has answered
    tk.make("feat/x", "making tree feat/x");
    tk.once.store(true, Ordering::SeqCst);
    let h = tree_hub(&fx, &tk, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "tree": "feat/x" })), task(json!({ "title": "two", "tree": "feat/x" })), task(json!({ "title": "three", "tree": "feat/y" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(
        rows(&fx),
        [
            row("t1", "queued", Some("making tree feat/x")),
            row("t2", "queued", Some("making tree feat/x")),
            row("t3", "running", None),
        ]
    );
    assert_eq!(tk.tried(), ["co1:t1", "co1:t3"]);
    h.on_trees();
    h.idle().await;
    assert_eq!(
        rows(&fx),
        [
            row("t1", "running", None),
            row("t2", "queued", Some("waiting for tree feat/x to be free")),
            row("t3", "running", None),
        ]
    );
}

#[tokio::test]
async fn a_tree_card_the_pass_never_tries_since_the_goals_places_are_full_drops_its_trees_words_and_starts_once_a_place_frees()
 {
    let fx = Fx::new();
    let tk = Trees::new();
    tk.make("feat/x", "making tree feat/x");
    let h = tree_hub(&fx, &tk, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "tree": "feat/x" })), task(json!({ "title": "two" })), task(json!({ "title": "three" })), task(json!({ "title": "four" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(
        rows(&fx),
        [
            row("t1", "queued", Some("making tree feat/x")),
            row("t2", "running", None),
            row("t3", "running", None),
            row("t4", "running", None),
        ]
    );
    // the tree is ready, but the three places are taken: nothing tries t1
    tk.ready("feat/x");
    h.on_trees();
    h.idle().await;
    assert_eq!(tk.tried(), ["co1:t1", "co1:t2", "co1:t3", "co1:t4"]);
    assert_eq!(so(fx.card("t1")).0, "queued");
    assert_eq!(fx.card("t1").unwrap().get("outcome"), None);
    fx.end(&h, "t2", How::default());
    h.idle().await;
    like(
        fx.card("t1"),
        json!({ "state": "running", "treeRepo": FEAT_X }),
    );
}

#[tokio::test]
async fn a_tree_card_waiting_for_its_tree_to_be_free_keeps_those_words_and_starts_once_the_run_there_ends()
 {
    let fx = Fx::new();
    let tk = Trees::new();
    let h = tree_hub(&fx, &tk, Over::default());
    let his = mine(&fx, &h, FEAT_X);
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "tree": "feat/x" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(
        so(fx.card("t1")),
        (
            "queued".into(),
            Some("waiting for tree feat/x to be free".into())
        )
    );
    ends(&fx, &h, id_of(&his), "stopped");
    h.idle().await;
    like(
        fx.card("t1"),
        json!({ "state": "running", "treeRepo": FEAT_X }),
    );
    assert_ne!(fx.card("t1").unwrap()["run"], his["id"]);
}

/* ---------- a card in a kept tree ---------- */

#[tokio::test]
async fn a_queued_tree_card_starts_when_the_in_place_workflow_holding_its_tree_stops() {
    let fx = Fx::new();
    let tk = Trees::new();
    let h = tree_hub(&fx, &tk, Over::default());
    let mut flow = json!({ "id": "other", "repoId": FEAT_X, "workflow": "fix", "verb": "fix", "note": "", "status": "working", "steps": [], "current": 0, "startedAt": fx.clock() });
    fx.set_flow(flow.clone());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "tree": "feat/x" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(so(fx.card("t1")).0, "queued");
    h.on_flow(&flow);
    h.idle().await;
    assert_eq!(so(fx.card("t1")).0, "queued");
    flow["status"] = json!("stopped");
    flow["endedAt"] = json!(fx.clock());
    fx.set_flow(flow.clone());
    h.on_flow(&flow);
    h.idle().await;
    like(
        fx.card("t1"),
        json!({ "state": "running", "treeRepo": FEAT_X }),
    );
}

/* ---------- settling ---------- */

#[tokio::test]
async fn a_started_tree_card_settles_on_its_run_alone_done_in_its_tree_with_the_trees_note_and_no_timer()
 {
    let fx = Fx::new();
    let tk = Trees::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = tree_hub(&fx, &tk, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "tree": "feat/x" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    like(
        fx.card("t1"),
        json!({ "state": "running", "run": "c1", "treeRepo": FEAT_X }),
    );
    let was = fx.card("t1").expect("no t1");
    let run = fx.end(
        &h,
        "t1",
        How {
            result: Some("Made the login keep the email."),
            ..How::default()
        },
    );
    h.idle().await;
    like(
        fx.card("t1"),
        json!({ "state": "done", "outcome": "done in tree feat/x", "run": "c1" }),
    );
    assert_eq!(h.waiting(), 0);
    assert_eq!(
        Value::Array(fx.said()),
        json!([{ "id": "co1", "text": tree_note(&was, &run, "done in tree feat/x"), "cards": "cards now: t1 done" }])
    );
}

#[tokio::test]
async fn a_failed_run_settles_its_card_failed_and_a_stopped_one_stopped() {
    let fx = Fx::new();
    let tk = Trees::new();
    let h = tree_hub(&fx, &tk, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "tree": "feat/x" })), task(json!({ "title": "two", "tree": "feat/y" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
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
            "t2",
            How {
                status: Some("stopped"),
                ..How::default()
            },
        );
    }
    h.idle().await;
    assert_eq!(
        rows(&fx),
        [
            row("t1", "failed", Some("failed")),
            row("t2", "failed", Some("stopped")),
        ]
    );
    assert_eq!(h.waiting(), 0);
    let notes = hear_settled(&fx, &h).await;
    assert_eq!(notes.len(), 2);
    assert!(notes[0].contains("tree: feat/x, a kept worktree"));
    assert!(notes[1].contains("outcome: stopped"));
}

#[tokio::test]
async fn a_card_after_a_tree_card_that_failed_in_its_tree_hears_that_a_follow_up_there_may_reopen_it()
 {
    let fx = Fx::new();
    let tk = Trees::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = tree_hub(&fx, &tk, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "tree": "feat/x" })), task(json!({ "title": "two", "after": ["t1"] }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    fx.end(
        &h,
        "t1",
        How {
            status: Some("failed"),
            ..How::default()
        },
    );
    h.idle().await;
    let t2 = fx.card("t2").expect("no t2");
    like(
        fx.card("t1"),
        json!({ "state": "failed", "treeRepo": FEAT_X }),
    );
    let note = blocked_note(
        &t2,
        "waits for t1, which failed",
        Some("t1"),
        Some("feat/x"),
    );
    assert!(note.ends_with("or a follow-up in t1's tree feat/x reopens t1"));
    let heard = hear_all(&fx, &h).await;
    assert_eq!(heard.iter().filter(|t| **t == note).count(), 1);
}

#[tokio::test]
async fn a_card_after_a_tree_card_that_never_ran_in_its_tree_hears_no_word_of_reopening() {
    let fx = Fx::new();
    let tk = Trees::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = tree_hub(
        &fx,
        &tk,
        Over {
            start_child: Some(Arc::new(|_ctx, _coord_id, _t, _priority| {
                Box::pin(async { Err("tree feat/x failed: setup exited 3".to_string()) })
            })),
            ..Over::default()
        },
    );
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "tree": "feat/x" })), task(json!({ "title": "two", "after": ["t1"] }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(
        so(fx.card("t1")),
        (
            "failed".into(),
            Some("tree feat/x failed: setup exited 3".into())
        )
    );
    assert_eq!(fx.card("t1").unwrap().get("treeRepo"), None);
    let t2 = fx.card("t2").expect("no t2");
    let heard = hear_all(&fx, &h).await;
    let note = blocked_note(&t2, "waits for t1, which failed", None, None);
    assert_eq!(heard.iter().filter(|t| **t == note).count(), 1);
    assert!(!heard.iter().any(|t| t.contains("reopens t1")));
}

#[tokio::test]
async fn a_card_after_it_on_the_same_tree_starts_once_it_is_done_and_that_start_leaves_the_first_card_its_own_run()
 {
    let fx = Fx::new();
    let tk = Trees::new();
    let h = tree_hub(&fx, &tk, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "tree": "feat/x" })), task(json!({ "title": "two", "tree": "feat/x", "after": ["t1"] }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(
        so(fx.card("t2")),
        ("queued".into(), Some("waits for t1".into()))
    );
    fx.end(&h, "t1", How::default());
    h.idle().await;
    like(
        fx.card("t1"),
        json!({ "state": "done", "outcome": "done in tree feat/x", "run": "c1" }),
    );
    like(
        fx.card("t2"),
        json!({ "state": "running", "run": "c2", "treeRepo": FEAT_X }),
    );
    let tasks: Vec<Value> = fx.started().iter().map(|x| x["task"].clone()).collect();
    assert_eq!(Value::Array(tasks), json!(["t1", "t2"]));
}

/* ---------- adoption (Review Focus 2) ---------- */

#[tokio::test]
async fn a_later_run_in_its_tree_that_names_its_coordinator_reopens_a_done_card_erics_run_there_with_no_parent_changes_nothing()
 {
    let fx = Fx::new();
    let tk = Trees::new();
    fx.coordinator(json!({ "status": "idle" }));
    let h = tree_hub(&fx, &tk, Over::default());
    done_in_tree(&fx, &h).await;
    let his = mine(&fx, &h, FEAT_X);
    h.idle().await;
    like(
        fx.card("t1"),
        json!({ "state": "done", "outcome": "done in tree feat/x", "run": "c1" }),
    );
    ends(&fx, &h, id_of(&his), "done");
    h.idle().await;
    like(fx.card("t1"), json!({ "state": "done", "run": "c1" }));
    // a run there for another coordinator is not its either
    in_tree(
        &fx,
        &h,
        FEAT_X,
        json!({ "parent": "someone", "status": "done" }),
    );
    h.idle().await;
    like(fx.card("t1"), json!({ "state": "done", "run": "c1" }));
    let later = in_tree(&fx, &h, FEAT_X, json!({}));
    h.idle().await;
    like(
        fx.card("t1"),
        json!({ "state": "running", "run": later["id"], "treeRepo": FEAT_X }),
    );
    assert_eq!(fx.card("t1").unwrap().get("outcome"), None);
    fx.end(
        &h,
        "t1",
        How {
            result: Some("Also kept the name."),
            ..How::default()
        },
    );
    h.idle().await;
    like(
        fx.card("t1"),
        json!({ "state": "done", "outcome": "done in tree feat/x", "run": later["id"] }),
    );
    let notes = hear_settled(&fx, &h).await;
    assert_eq!(notes.len(), 2);
    assert!(notes[1].contains("result: Also kept the name."));
}

#[tokio::test]
async fn a_failed_tree_card_reopens_on_a_later_run_in_its_tree_a_run_in_another_tree_takes_nothing()
{
    let fx = Fx::new();
    let tk = Trees::new();
    let h = tree_hub(&fx, &tk, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "tree": "feat/x" }))] }),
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
    assert_eq!(so(fx.card("t1")), ("failed".into(), Some("failed".into())));
    in_tree(&fx, &h, &tree_repo("feat/y"), json!({}));
    h.idle().await;
    like(fx.card("t1"), json!({ "state": "failed", "run": "c1" }));
    let later = in_tree(&fx, &h, FEAT_X, json!({}));
    h.idle().await;
    like(
        fx.card("t1"),
        json!({ "state": "running", "run": later["id"] }),
    );
}

#[tokio::test]
async fn with_two_cards_on_one_tree_the_later_card_takes_a_later_run_there() {
    let fx = Fx::new();
    let tk = Trees::new();
    let h = tree_hub(&fx, &tk, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "tree": "feat/x" })), task(json!({ "title": "two", "tree": "feat/x" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(
        so(fx.card("t2")),
        (
            "queued".into(),
            Some("waiting for tree feat/x to be free".into())
        )
    );
    fx.end(&h, "t1", How::default());
    h.idle().await;
    like(fx.card("t2"), json!({ "state": "running", "run": "c2" }));
    like(fx.card("t1"), json!({ "state": "done", "run": "c1" }));
    fx.end(&h, "t2", How::default());
    h.idle().await;
    let later = in_tree(&fx, &h, FEAT_X, json!({}));
    h.idle().await;
    like(
        fx.card("t2"),
        json!({ "state": "running", "run": later["id"] }),
    );
    like(fx.card("t1"), json!({ "state": "done", "run": "c1" }));
}

#[tokio::test]
async fn a_follow_up_on_the_first_of_two_cards_on_one_tree_goes_to_that_card_not_to_the_later_one()
{
    let fx = Fx::new();
    let tk = Trees::new();
    let h = tree_hub(
        &fx,
        &tk,
        Over {
            follow_tree: Some(follow_in_tree()),
            ..Over::default()
        },
    );
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "tree": "feat/x" })), task(json!({ "title": "two", "tree": "feat/x" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    fx.end(&h, "t1", How::default());
    h.idle().await;
    fx.end(&h, "t2", How::default());
    h.idle().await;
    assert_eq!(
        fx.post(&h, "followup", json!({ "run": "co1", "id": "t1" }))
            .await
            .0,
        200
    );
    like(fx.card("t1"), json!({ "state": "running", "run": "c3" }));
    like(fx.card("t2"), json!({ "state": "done", "run": "c2" }));
}

/* ---------- the limit ---------- */

#[tokio::test]
async fn a_tree_cards_child_that_hits_the_limit_carries_on_in_its_tree_after_the_reset_the_note_says_so_and_a_wake_resumes_it_with_that_card()
 {
    let fx = Fx::new();
    let tk = Trees::new();
    fx.set_clock(NOON);
    fx.coordinator(json!({ "status": "idle" }));
    let resumed: Arc<Mutex<Vec<Value>>> = Arc::default();
    let kept = resumed.clone();
    let h = tree_hub(
        &fx,
        &tk,
        Over {
            resume_child: Some(Arc::new(move |ctx, coord_id, t, old, priority| {
                let kept = kept.clone();
                Box::pin(async move {
                    lock(&kept).push(json!([id_of(&t), t.get("tree"), id_of(&old), priority]));
                    Ok(ChildResume::Run(in_tree(
                        &ctx.fx,
                        &ctx.hub,
                        FEAT_X,
                        json!({ "parent": coord_id }),
                    )))
                })
            })),
            ..Over::default()
        },
    );
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "tree": "feat/x" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    let first = fx.child("t1");
    limit(&fx, &h, id_of(&first));
    h.idle().await;
    let t1 = fx.card("t1").unwrap();
    assert_eq!(
        json!([t1["state"], t1["outcome"], t1["limited"]]),
        json!(["running", "waiting for capacity (resets 15:00)", 0])
    );
    let texts: Vec<Value> = fx.said().iter().map(|n| n["text"].clone()).collect();
    assert_eq!(
        Value::Array(texts),
        json!([
            "canopy: task t1 (fix the login) stopped at the plan's usage limit; it carries on in tree feat/x after the reset"
        ])
    );
    h.wake(&|| true);
    h.idle().await;
    assert_eq!(
        Value::Array(lock(&resumed).clone()),
        json!([["t1", "feat/x", first["id"], "normal"]])
    );
    like(
        fx.card("t1"),
        json!({ "state": "running", "run": "c2", "limited": 1 }),
    );
    assert_eq!(fx.card("t1").unwrap().get("outcome"), None);
    // limited again after its resume: it fails, with the tree's note
    limit(&fx, &h, id_of(&fx.child("t1")));
    h.idle().await;
    assert_eq!(
        so(fx.card("t1")),
        (
            "failed".into(),
            Some("the plan's usage limit, twice in a row".into())
        )
    );
    let notes = hear_settled(&fx, &h).await;
    let note = notes.first().expect("a settle note");
    assert!(note.contains("tree: feat/x, a kept worktree"));
}

/// What `limitedTreeBusy()` takes.
#[derive(Default)]
struct BusyOver {
    merging: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    workflow: bool,
}

/// What `limitedTreeBusy()` hands back.
struct Busy {
    h: Arc<CoordinatorHub>,
    /// every resume the hub tried, `<card> <priority>`
    resumed: Arc<Mutex<Vec<String>>>,
    /// the id of Eric's run in the tree
    his: String,
    /// the workflow in place there, when one was asked for
    flow: Option<Value>,
}

impl Busy {
    fn resumed(&self) -> Vec<String> {
        lock(&self.resumed).clone()
    }
}

/// `limitedTreeBusy()`: a tree card whose child hit the limit and whose resume
/// finds its tree busy (Eric's run there, or `merging`), as Task 4's
/// resumeChild answers.
async fn limited_tree_busy(fx: &Arc<Fx>, tk: &Arc<Trees>, over: BusyOver) -> Busy {
    fx.set_clock(NOON);
    fx.coordinator(json!({ "status": "idle" }));
    let resumed: Arc<Mutex<Vec<String>>> = Arc::default();
    let kept = resumed.clone();
    let merging = over.merging.clone();
    let h = tree_hub(
        fx,
        tk,
        Over {
            resume_child: Some(Arc::new(move |ctx, coord_id, t, _old, priority| {
                let (kept, merging) = (kept.clone(), merging.clone());
                Box::pin(async move {
                    lock(&kept).push(format!("{} {priority}", id_of(&t)));
                    let busy = merging.is_some_and(|m| m()) || occupied(&ctx.fx, FEAT_X);
                    if busy {
                        return Ok(ChildResume::Busy(
                            "waiting for tree feat/x to be free".into(),
                        ));
                    }
                    Ok(ChildResume::Run(in_tree(
                        &ctx.fx,
                        &ctx.hub,
                        FEAT_X,
                        json!({ "parent": coord_id }),
                    )))
                })
            })),
            ..Over::default()
        },
    );
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "tree": "feat/x" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    let first = fx.child("t1");
    limit(fx, &h, id_of(&first));
    h.idle().await;
    let (his, flow) = {
        let _turn = h.turn();
        // Eric starts a run in the tree while the card waits for the reset
        let his = id_of(&mine(fx, &h, FEAT_X)).to_string();
        let flow = over.workflow.then(|| json!({ "id": "other", "repoId": FEAT_X, "workflow": "fix", "verb": "fix", "note": "", "status": "working", "steps": [], "current": 0, "startedAt": fx.clock() }));
        if let Some(flow) = &flow {
            fx.edit_run(&his, |r| r["status"] = json!("done"));
            fx.set_flow(flow.clone());
            h.on_flow(flow);
        }
        h.wake(&|| true);
        (his, flow)
    };
    h.idle().await;
    assert_eq!(*lock(&resumed), ["t1 normal"]);
    like(
        fx.card("t1"),
        json!({ "state": "running", "run": first["id"], "limited": 0, "outcome": "waiting for tree feat/x to be free" }),
    );
    Busy {
        h,
        resumed,
        his,
        flow,
    }
}

#[tokio::test]
async fn fix_1_a_resume_that_finds_its_tree_busy_keeps_the_trees_words_a_recheck_neither_rewrites_them_nor_says_the_limit_again()
 {
    let fx = Fx::new();
    let tk = Trees::new();
    let Busy { h, .. } = limited_tree_busy(&fx, &tk, BusyOver::default()).await;
    h.recheck();
    h.idle().await;
    like(
        fx.card("t1"),
        json!({ "state": "running", "limited": 0, "outcome": "waiting for tree feat/x to be free" }),
    );
    let limit_notes: Vec<String> = hear_all(&fx, &h)
        .await
        .into_iter()
        .filter(|x| x.contains("stopped at the plan's usage limit"))
        .collect();
    assert_eq!(
        limit_notes,
        [
            "canopy: task t1 (fix the login) stopped at the plan's usage limit; it carries on in tree feat/x after the reset"
        ]
    );
}

#[tokio::test]
async fn fix_1_such_a_card_stays_on_the_held_chip_and_start_anyway_tries_its_resume_as_interactive_answering_409_with_the_trees_words_while_it_is_still_busy()
 {
    let fx = Fx::new();
    let tk = Trees::new();
    let busy = limited_tree_busy(&fx, &tk, BusyOver::default()).await;
    let h = &busy.h;
    let held: Vec<Value> = h
        .held_starts()
        .iter()
        .map(|x| json!([x["id"], x["why"]]))
        .collect();
    assert_eq!(
        Value::Array(held),
        json!([["card:co1:t1", "waiting for tree feat/x to be free"]])
    );
    assert_eq!(
        h.release("co1", "t1").await,
        Err(CoordError::new("waiting for tree feat/x to be free", 409))
    );
    h.idle().await;
    assert_eq!(busy.resumed(), ["t1 normal", "t1 interactive"]);
    like(
        fx.card("t1"),
        json!({ "state": "running", "limited": 0, "outcome": "waiting for tree feat/x to be free" }),
    );
    // with the tree free, start anyway carries it on and answers OK
    let clock = fx.clock();
    fx.edit_run(&busy.his, |his| {
        his["status"] = json!("stopped");
        his["endedAt"] = json!(clock);
    });
    assert_eq!(h.release("co1", "t1").await, Ok(()));
    h.idle().await;
    like(fx.card("t1"), json!({ "state": "running", "limited": 1 }));
}

#[tokio::test]
async fn fix_1_the_run_that_held_its_tree_ending_tries_the_resume_again_and_the_card_carries_on() {
    let fx = Fx::new();
    let tk = Trees::new();
    let busy = limited_tree_busy(&fx, &tk, BusyOver::default()).await;
    let h = &busy.h;
    ends(&fx, h, &busy.his, "done");
    h.idle().await;
    assert_eq!(busy.resumed(), ["t1 normal", "t1 normal"]);
    like(
        fx.card("t1"),
        json!({ "state": "running", "run": "c3", "limited": 1 }),
    );
    assert_eq!(fx.card("t1").unwrap().get("outcome"), None);
    assert!(h.held_starts().is_empty());
}

#[tokio::test]
async fn a_limited_tree_card_resumes_when_the_in_place_workflow_holding_its_tree_stops() {
    let fx = Fx::new();
    let tk = Trees::new();
    let busy = limited_tree_busy(
        &fx,
        &tk,
        BusyOver {
            workflow: true,
            ..BusyOver::default()
        },
    )
    .await;
    let h = &busy.h;
    let mut flow = busy.flow.clone().expect("no occupying workflow");
    flow["status"] = json!("stopped");
    flow["endedAt"] = json!(fx.clock());
    fx.set_flow(flow.clone());
    h.on_flow(&flow);
    h.idle().await;
    like(
        fx.card("t1"),
        json!({ "state": "running", "run": "c3", "limited": 1 }),
    );
    assert_eq!(fx.card("t1").unwrap().get("outcome"), None);
    assert!(h.held_starts().is_empty());
}

#[tokio::test]
async fn fix_1_a_run_ending_in_another_tree_tries_nothing_the_trees_moving_a_merge_done_tries_it_again()
 {
    let fx = Fx::new();
    let tk = Trees::new();
    let merging = Arc::new(AtomicBool::new(true));
    let asked = merging.clone();
    let busy = limited_tree_busy(
        &fx,
        &tk,
        BusyOver {
            merging: Some(Arc::new(move || asked.load(Ordering::SeqCst))),
            ..BusyOver::default()
        },
    )
    .await;
    let h = &busy.h;
    ends(&fx, h, &busy.his, "done");
    h.idle().await;
    // the merge still holds the tree: the retry answers busy again
    assert_eq!(busy.resumed(), ["t1 normal", "t1 normal"]);
    {
        let _turn = h.turn();
        let other = in_tree(
            &fx,
            h,
            &tree_repo("feat/y"),
            json!({ "parent": null, "by": "person" }),
        );
        ends(&fx, h, id_of(&other), "done");
    }
    h.idle().await;
    assert_eq!(busy.resumed().len(), 2);
    merging.store(false, Ordering::SeqCst);
    h.on_trees();
    h.idle().await;
    assert_eq!(busy.resumed(), ["t1 normal", "t1 normal", "t1 normal"]);
    like(fx.card("t1"), json!({ "state": "running", "limited": 1 }));
}

/* ---------- the follow-up route ---------- */

#[tokio::test]
async fn the_pages_follow_up_on_a_done_tree_card_starts_a_run_in_its_tree_as_interactive_and_the_card_runs_with_it_and_settles_again()
 {
    let fx = Fx::new();
    let tk = Trees::new();
    let calls: Arc<Mutex<Vec<Value>>> = Arc::default();
    let kept = calls.clone();
    let h = tree_hub(
        &fx,
        &tk,
        Over {
            follow_tree: Some(Arc::new(move |ctx, coord_id, t, note, priority| {
                let kept = kept.clone();
                Box::pin(async move {
                    lock(&kept).push(json!([coord_id, t, note, priority]));
                    Ok(ChildResume::Run(in_tree(
                        &ctx.fx,
                        &ctx.hub,
                        FEAT_X,
                        json!({ "parent": coord_id }),
                    )))
                })
            })),
            ..Over::default()
        },
    );
    done_in_tree(&fx, &h).await;
    let before = fx.card("t1").expect("no t1");
    let got = fx
        .post(
            &h,
            "followup",
            json!({ "run": "co1", "id": "t1", "note": "also y" }),
        )
        .await;
    assert_eq!(got.0, 200);
    assert_eq!(got.1["ok"], json!(true));
    like(
        got.1.get("run").cloned(),
        json!({ "id": "c2", "parent": "co1", "repoId": FEAT_X }),
    );
    assert_eq!(
        Value::Array(lock(&calls).clone()),
        json!([["co1", before, "also y", "interactive"]])
    );
    like(
        fx.card("t1"),
        json!({ "state": "running", "run": "c2", "treeRepo": FEAT_X }),
    );
    assert_eq!(fx.card("t1").unwrap().get("outcome"), None);
    fx.end(&h, "t1", How::default());
    h.idle().await;
    like(
        fx.card("t1"),
        json!({ "state": "done", "outcome": "done in tree feat/x", "run": "c2" }),
    );
    // a follow-up with no note leaves the words to the server
    assert_eq!(
        fx.post(&h, "followup", json!({ "run": "co1", "id": "t1" }))
            .await
            .0,
        200
    );
    assert_eq!(lock(&calls).last().unwrap()[2], Value::Null);
}

#[tokio::test]
async fn a_failed_tree_card_takes_a_follow_up_too() {
    let fx = Fx::new();
    let tk = Trees::new();
    let h = tree_hub(
        &fx,
        &tk,
        Over {
            follow_tree: Some(follow_in_tree()),
            ..Over::default()
        },
    );
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "tree": "feat/x" }))] }),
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
    assert_eq!(
        fx.post(
            &h,
            "followup",
            json!({ "run": "co1", "id": "t1", "note": "try again" })
        )
        .await
        .0,
        200
    );
    like(fx.card("t1"), json!({ "state": "running", "run": "c2" }));
}

#[tokio::test]
async fn refuses_in_order_a_coordinators_token_a_branch_card_a_card_at_the_limit_one_at_work_one_not_settled_one_that_never_ran_in_its_tree_a_long_note()
 {
    /// the card as `t`, then a follow-up on it with `body` over the usual one
    async fn ask(
        fx: &Fx,
        h: &CoordinatorHub,
        t: Value,
        body: Value,
        caller: &Caller,
    ) -> (u16, Value) {
        fx.edit_run("co1", |co| co["tasks"] = json!([t]));
        fx.post_as(
            h,
            "followup",
            with(&json!({ "run": "co1", "id": "t1", "note": "also y" }), body),
            Some(caller),
        )
        .await
    }
    let fx = Fx::new();
    let calls: Arc<Mutex<Vec<String>>> = Arc::default();
    let kept = calls.clone();
    let h = hub(
        &fx,
        Over {
            follow_tree: Some(Arc::new(move |_ctx, _coord_id, t, _note, _priority| {
                let kept = kept.clone();
                Box::pin(async move {
                    lock(&kept).push(id_of(&t).to_string());
                    Err("not reached".to_string())
                })
            })),
            ..Over::default()
        },
    );
    let base = json!({ "id": "t1", "title": "fix the login", "repo": "web", "note": "n", "action": "ask", "state": "done", "outcome": "done in tree feat/x", "tree": "feat/x", "treeRepo": FEAT_X, "run": "c1" });
    let own = |status: &str, over: Value| {
        fx.set_run(with(
            &json!({ "id": "c1", "repoId": FEAT_X, "action": "ask", "status": status, "startedAt": 1, "steps": [], "note": "n", "parent": "co1" }),
            over,
        ));
    };
    let refusal = |status: u16, error: &str| (status, json!({ "error": error }));
    let long = "x".repeat(4001);
    let plain = without(&base, &["tree", "treeRepo"]);
    let on_a_branch = with(&plain, json!({ "outcome": "ready", "branch": "br-c1" }));
    own("done", json!({}));
    assert_eq!(
        ask(
            &fx,
            &h,
            on_a_branch.clone(),
            json!({}),
            &coord_caller(Some("co1"))
        )
        .await,
        refusal(403, "a coordinator proposes; a follow-up is Eric's")
    );
    assert_eq!(
        ask(&fx, &h, on_a_branch, json!({ "note": long }), &page()).await,
        refusal(
            400,
            "t1 is not in a tree; follow a branch card up on its branch"
        )
    );
    assert_eq!(
        ask(
            &fx,
            &h,
            with(&plain, json!({ "state": "proposed" })),
            json!({}),
            &page()
        )
        .await,
        refusal(
            400,
            "t1 is not in a tree; follow a branch card up on its branch"
        )
    );
    own(
        "limited",
        json!({ "endedAt": 5, "error": LIMIT, "limited": { "at": 5, "text": LIMIT } }),
    );
    assert_eq!(
        ask(
            &fx,
            &h,
            with(
                &base,
                json!({ "state": "running", "outcome": "waiting for capacity (resets 15:00)", "limited": 0 })
            ),
            json!({ "note": long }),
            &page()
        )
        .await,
        refusal(409, "t1 carries on after the reset")
    );
    own("working", json!({}));
    assert_eq!(
        ask(
            &fx,
            &h,
            with(&base, json!({ "state": "running" })),
            json!({ "note": long }),
            &page()
        )
        .await,
        refusal(409, "t1's run is at work; say it to the run")
    );
    let fresh = without(&base, &["treeRepo", "run", "outcome"]);
    assert_eq!(
        ask(
            &fx,
            &h,
            with(&fresh, json!({ "state": "proposed" })),
            json!({ "note": long }),
            &page()
        )
        .await,
        refusal(
            409,
            "t1 is proposed; only a settled card in a tree takes a follow-up"
        )
    );
    assert_eq!(
        ask(
            &fx,
            &h,
            with(&fresh, json!({ "state": "queued" })),
            json!({}),
            &page()
        )
        .await,
        refusal(
            409,
            "t1 is queued; only a settled card in a tree takes a follow-up"
        )
    );
    assert_eq!(
        ask(
            &fx,
            &h,
            with(&base, json!({ "state": "dropped" })),
            json!({}),
            &page()
        )
        .await,
        refusal(
            409,
            "t1 is dropped; only a settled card in a tree takes a follow-up"
        )
    );
    // the carried finding: a tree card that failed before its tree started
    assert_eq!(
        ask(
            &fx,
            &h,
            with(
                &fresh,
                json!({ "state": "failed", "outcome": "tree feat/x failed: setup exited 3" })
            ),
            json!({ "note": long }),
            &page()
        )
        .await,
        refusal(
            409,
            "t1 never ran in its tree; start it again from the plan"
        )
    );
    own("done", json!({}));
    assert_eq!(
        ask(&fx, &h, base.clone(), json!({ "note": long }), &page()).await,
        refusal(400, "note must be text of at most 4000 characters")
    );
    assert_eq!(
        ask(&fx, &h, base.clone(), json!({ "note": 7 }), &page()).await,
        refusal(400, "note must be text of at most 4000 characters")
    );
    assert_eq!(
        ask(&fx, &h, base.clone(), json!({ "id": "t9" }), &page()).await,
        refusal(404, "no card t9")
    );
    assert_eq!(
        ask(&fx, &h, base.clone(), json!({ "run": "nope" }), &page()).await,
        refusal(404, "no run nope")
    );
    assert!(lock(&calls).is_empty());
}

#[tokio::test]
async fn a_card_whose_follow_up_is_in_flight_answers_that_it_is_starting_and_the_first_follow_ups_run_wins()
 {
    let fx = Fx::new();
    let tk = Trees::new();
    // the follow-up's start says it is inside, then waits for the gate to open
    let gate = Arc::new(tokio::sync::Notify::new());
    let inside = Arc::new(tokio::sync::Notify::new());
    let (shut, reached) = (gate.clone(), inside.clone());
    let h = tree_hub(
        &fx,
        &tk,
        Over {
            follow_tree: Some(Arc::new(move |ctx, coord_id, _t, _note, _priority| {
                let (shut, reached) = (shut.clone(), reached.clone());
                Box::pin(async move {
                    reached.notify_one();
                    shut.notified().await;
                    Ok(ChildResume::Run(in_tree(
                        &ctx.fx,
                        &ctx.hub,
                        FEAT_X,
                        json!({ "parent": coord_id }),
                    )))
                })
            })),
            ..Over::default()
        },
    );
    done_in_tree(&fx, &h).await;
    let first = tokio::spawn({
        let (fx, h) = (fx.clone(), h.clone());
        async move {
            fx.post(&h, "followup", json!({ "run": "co1", "id": "t1" }))
                .await
        }
    });
    inside.notified().await;
    assert_eq!(
        fx.post(
            &h,
            "followup",
            json!({ "run": "co1", "id": "t1", "note": "x".repeat(4001) })
        )
        .await,
        (409, json!({ "error": "t1 is starting" }))
    );
    gate.notify_one();
    assert_eq!(first.await.unwrap().0, 200);
    like(fx.card("t1"), json!({ "state": "running", "run": "c2" }));
}

#[tokio::test]
async fn review_focus_4_a_follow_up_the_tree_cannot_take_answers_409_with_its_words_and_leaves_the_card_as_it_was()
 {
    let fx = Fx::new();
    let tk = Trees::new();
    let answer: Arc<Mutex<Result<ChildResume, String>>> = Arc::new(Mutex::new(Ok(
        ChildResume::Busy("waiting for tree feat/x to be free".into()),
    )));
    let asked = answer.clone();
    let h = tree_hub(
        &fx,
        &tk,
        Over {
            follow_tree: Some(Arc::new(move |_ctx, _coord_id, _t, _note, _priority| {
                let asked = asked.clone();
                Box::pin(async move { lock(&asked).clone() })
            })),
            ..Over::default()
        },
    );
    done_in_tree(&fx, &h).await;
    let before = fx.card("t1");
    assert_eq!(
        fx.post(
            &h,
            "followup",
            json!({ "run": "co1", "id": "t1", "note": "also y" })
        )
        .await,
        (
            409,
            json!({ "error": "waiting for tree feat/x to be free" })
        )
    );
    assert_eq!(fx.card("t1"), before);
    *lock(&answer) = Err("tree feat/x is no longer kept in web".into());
    assert_eq!(
        fx.post(
            &h,
            "followup",
            json!({ "run": "co1", "id": "t1", "note": "also y" })
        )
        .await,
        (
            409,
            json!({ "error": "tree feat/x is no longer kept in web" })
        )
    );
    assert_eq!(fx.card("t1"), before);
}

/* ---------- a card in a kept tree ---------- */

#[tokio::test]
async fn a_goal_that_ends_while_its_tree_is_made_drops_the_queued_tree_card_and_a_later_ontrees_starts_nothing()
 {
    let fx = Fx::new();
    let tk = Trees::new();
    tk.make("feat/x", "making tree feat/x");
    let h = tree_hub(&fx, &tk, Over::default());
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({ "tree": "feat/x" }))] }),
    )
    .await;
    fx.post(&h, "start", json!({ "run": "co1" })).await;
    h.idle().await;
    assert_eq!(
        so(fx.card("t1")),
        ("queued".into(), Some("making tree feat/x".into()))
    );
    let co = fx.edit_run("co1", |co| co["status"] = json!("stopped"));
    h.on_run(&co);
    h.idle().await;
    assert_eq!(so(fx.card("t1")).0, "dropped");
    tk.ready("feat/x");
    let before = tk.tried().len();
    h.on_trees();
    h.idle().await;
    assert_eq!(tk.tried().len(), before);
    assert_eq!(so(fx.card("t1")).0, "dropped");
}
