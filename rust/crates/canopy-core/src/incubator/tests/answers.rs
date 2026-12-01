//! `describe("answers")` and `describe("more input")`

use super::*;
use std::time::Duration;

/// A promise a test resolves: whoever waits on it goes on once it is
/// released, whether the wait began before the release or after it.
#[derive(Clone)]
struct Gate(Arc<tokio::sync::watch::Sender<bool>>);

impl Gate {
    fn new(open: bool) -> Self {
        Self(Arc::new(tokio::sync::watch::channel(open).0))
    }
    /// `new Promise((r) => { release = r })`
    fn held() -> Self {
        Self::new(false)
    }
    fn hold(&self) {
        self.0.send_replace(false);
    }
    fn release(&self) {
        self.0.send_replace(true);
    }
    fn is_open(&self) -> bool {
        *self.0.borrow()
    }
    /// `await gate`
    fn wait(&self) -> BoxFut<()> {
        let mut open = self.0.subscribe();
        Box::pin(async move {
            let _ = open.wait_for(|open| *open).await;
        })
    }
}

/// The world's seeds with a commit that waits while `quiet` is held, as
/// `w.seeds.commit = async (...) => { await quiet; return commit(...) }`
/// does once a test has put it there. While the gate is open the commit is
/// the fake's own.
struct QuietSeeds {
    seeds: Arc<FakeSeeds>,
    quiet: Gate,
}

impl IncubatorSeeds for QuietSeeds {
    fn make(
        &self,
        path: &str,
        files: Vec<(String, String)>,
        clone: Option<String>,
        id: &str,
    ) -> BoxFut<Result<(), String>> {
        self.seeds.make(path, files, clone, id)
    }
    fn read(&self, path: &str, rel: &str) -> BoxFut<Result<Option<String>, String>> {
        self.seeds.read(path, rel)
    }
    fn write(&self, path: &str, rel: &str, text: &str) -> BoxFut<Result<(), String>> {
        self.seeds.write(path, rel, text)
    }
    fn remove(&self, path: &str, rel: &str) -> BoxFut<Result<(), String>> {
        self.seeds.remove(path, rel)
    }
    fn commit(
        &self,
        path: &str,
        rels: Vec<String>,
        message: &str,
    ) -> BoxFut<Result<Option<String>, String>> {
        if self.quiet.is_open() {
            return self.seeds.commit(path, rels, message);
        }
        let (seeds, quiet) = (self.seeds.clone(), self.quiet.wait());
        let (path, message) = (path.to_string(), message.to_string());
        Box::pin(async move {
            quiet.await;
            seeds.commit(&path, rels, &message).await
        })
    }
    fn head_of(&self, path: &str) -> BoxFut<Result<String, String>> {
        self.seeds.head_of(path)
    }
    fn exists(&self, path: &str) -> bool {
        self.seeds.exists(path)
    }
}

/// The world's store with a dismiss a test can make fail, as
/// `w.store.dismiss = async () => { throw new Error("disk full") }` does.
struct OwnDismiss {
    store: Arc<FakeStore>,
    fail: Arc<Held<Option<String>>>,
}

impl IncubatorStore for OwnDismiss {
    fn list(&self) -> BoxFut<Result<Vec<Value>, String>> {
        self.store.list()
    }
    fn save(&self, s: &Value) -> BoxFut<Result<(), String>> {
        self.store.save(s)
    }
    fn write_input(&self, id: &str, name: &str, data: Vec<u8>) -> BoxFut<Result<(), String>> {
        self.store.write_input(id, name, data)
    }
    fn remove_input(&self, id: &str, name: &str) -> BoxFut<Result<(), String>> {
        self.store.remove_input(id, name)
    }
    fn read_input(&self, id: &str, name: &str) -> BoxFut<Result<Vec<u8>, String>> {
        self.store.read_input(id, name)
    }
    fn inputs_dir(&self, id: &str) -> String {
        self.store.inputs_dir(id)
    }
    fn write_index(&self, id: &str, text: &str) -> BoxFut<Result<(), String>> {
        self.store.write_index(id, text)
    }
    fn read_run_answers(&self, id: &str) -> BoxFut<Result<Vec<Value>, String>> {
        self.store.read_run_answers(id)
    }
    fn write_run_answers(&self, id: &str, records: Vec<Value>) -> BoxFut<Result<(), String>> {
        self.store.write_run_answers(id, records)
    }
    fn dismiss(&self, id: &str) -> BoxFut<Result<(), String>> {
        match self.fail.get() {
            Some(err) => after(Err(err)),
            None => self.store.dismiss(id),
        }
    }
}

/// A world with scout installed whose seed commits wait while the gate is
/// held (it starts open), and whose dismiss fails once the last part is set.
fn busy_world() -> (World, Gate, Arc<Held<Option<String>>>) {
    let quiet = Gate::new(true);
    let fail: Arc<Held<Option<String>>> = Arc::default();
    let (gate, failing) = (quiet.clone(), fail.clone());
    let w = world_with(|d, p| {
        d.seeds = Arc::new(QuietSeeds {
            seeds: p.seeds.clone(),
            quiet: gate,
        });
        d.store = Arc::new(OwnDismiss {
            store: p.store.clone(),
            fail: failing,
        });
    });
    w.workflows
        .with(|m| m.insert("scout".to_string(), scout_wf()));
    (w, quiet, fail)
}

/// `await new Promise((r) => setTimeout(r, 0))`: everything that can go on
/// without the test does, which here is every task polled many times over
async fn turn() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

/// `await w.seeds.write(path, rel, text)`
async fn write(w: &World, seed: &str, rel: &str, text: &str) {
    IncubatorSeeds::write(&*w.seeds, seed, rel, text)
        .await
        .unwrap();
}

/// `(await w.seeds.read(path, rel)) ?? ""`
async fn read(w: &World, seed: &str, rel: &str) -> String {
    IncubatorSeeds::read(&*w.seeds, seed, rel)
        .await
        .unwrap()
        .unwrap_or_default()
}

/// `now(w, id).flows[0]?.flowId ?? ""`
fn first_flow(w: &World, id: &str) -> String {
    text_of(&w.now(id)["flows"][0], "flowId")
}

fn started_names(w: &World) -> Vec<String> {
    let started = w.flows.started.get();
    started
        .iter()
        .map(|x| text_of(&x.workflow, "name"))
        .collect()
}

fn started_repos(w: &World) -> Vec<String> {
    w.flows
        .started
        .get()
        .into_iter()
        .map(|x| x.repo_id)
        .collect()
}

/// how many of a sprout's inputs are of this kind
fn inputs_of(s: &Value, kind: &str) -> usize {
    list_at(s, "inputs")
        .iter()
        .filter(|e| e["kind"] == kind)
        .count()
}

/// `{ "Who counts?": "staff" }`
fn staff() -> Option<Map<String, Value>> {
    json!({ "Who counts?": "staff" }).as_object().cloned()
}

fn last_commit(w: &World) -> Option<String> {
    w.seeds.messages().last().cloned()
}

/// a workflow with every step changed: `{ ...wf, steps: wf.steps.map((s) => ({ ...s, [k]: v })) }`
fn with_steps(mut wf: Value, k: &str, v: &str) -> Value {
    for step in wf["steps"].as_array_mut().into_iter().flatten() {
        set(step, k, v);
    }
    wf
}

/// `asking()`: a sprout whose clarify ended with one question open
async fn asking(w: &World) -> Value {
    let s = w.inc.create(text_intake("coin counter")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    let live = w.now(&id);
    let seed = text_of(&live, "seedPath");
    let questions = r#"[{"question":"Who counts?","options":["staff"]}]"#;
    write(w, &seed, ".canopy/questions.json", questions).await;
    write(
        w,
        &seed,
        ".canopy/intent.md",
        "## What the user said\n\nCount coins.\n",
    )
    .await;
    w.flows.mv(
        &text_of(&live["flows"][0], "flowId"),
        json!({ "status": "done" }),
    );
    w.inc.idle().await;
    w.now(&id)
}

#[tokio::test]
async fn a_stage_with_a_manual_step_parks_before_any_flow_starts() {
    let w = world();
    let scout = with_steps(scout_wf(), "mode", "manual");
    w.workflows.with(|m| m.insert("scout".to_string(), scout));
    let s = asking(&w).await;
    let id = text_of(&s, "id");
    w.inc.answer(&id, None).await.unwrap();
    w.inc.idle().await;
    assert_eq!(
        w.now(&id)["parked"],
        "scout's Clarify step waits for a go, made manual by its workflow file, and no one gives one in an incubator stage"
    );
    assert_eq!(started_names(&w), ["clarify"]);
}

#[tokio::test]
async fn a_stage_that_asks_parks_before_any_flow_starts() {
    let w = world();
    let scout = with_steps(scout_wf(), "gate", "ask");
    w.workflows.with(|m| m.insert("scout".to_string(), scout));
    let s = asking(&w).await;
    let id = text_of(&s, "id");
    w.inc.answer(&id, None).await.unwrap();
    w.inc.idle().await;
    assert_eq!(
        w.now(&id)["parked"],
        "scout's Clarify step asks before the next one starts, and no one answers an incubator stage"
    );
    assert_eq!(started_names(&w), ["clarify"]);
}

#[tokio::test]
async fn answers_become_an_input_and_the_end_of_intent_md_then_research() {
    let w = world();
    w.workflows
        .with(|m| m.insert("scout".to_string(), scout_wf()));
    let s = asking(&w).await;
    let (id, seed) = (text_of(&s, "id"), text_of(&s, "seedPath"));
    let after = w.inc.answer(&id, staff()).await.unwrap();
    assert!(after.get("questions").is_none());
    let last = list_at(&after, "inputs")
        .last()
        .cloned()
        .unwrap_or(Value::Null);
    assert_eq!(last["kind"], "answers");
    assert_eq!(last["via"], "answer");
    let words = w
        .store
        .input_text(&id, &text_of(&last, "name"))
        .unwrap_or_default();
    assert!(words.contains("- Who counts?\n  staff"));
    assert!(
        read(&w, &seed, ".canopy/intent.md")
            .await
            .contains("Count coins.\n\n## Answers, ")
    );
    w.inc.idle().await;
    assert_eq!(last_commit(&w).as_deref(), Some("answers: coin counter"));
    assert_eq!(w.now(&id)["status"], "researching");
}

#[tokio::test]
async fn the_answer_returns_while_the_seed_is_too_busy_to_commit_the_next_stage_waits_for_the_commit_incubator_review_p2()
 {
    let (w, quiet, _) = busy_world();
    let s = asking(&w).await;
    let (id, seed) = (text_of(&s, "id"), text_of(&s, "seedPath"));
    // a commit held, as inQuietSeed holds one while a stage runs (up to two hours)
    quiet.hold();
    let answered =
        tokio::time::timeout(Duration::from_millis(50), w.inc.answer(&id, staff())).await;
    answered.expect("still waiting").unwrap();
    // the answers are safe before the commit: in canopy's store, the record and the seed's intent
    let after = w.now(&id);
    assert_eq!(after["status"], "queued");
    assert!(after.get("questions").is_none());
    assert_eq!(inputs_of(&after, "answers"), 1);
    assert_eq!(
        inputs_of(&w.store.record(&id).unwrap_or(Value::Null), "answers"),
        1
    );
    assert!(
        read(&w, &seed, ".canopy/intent.md")
            .await
            .contains("## Answers, ")
    );
    // and scout waits for the commit
    tokio::time::sleep(Duration::from_millis(10)).await;
    turn().await;
    assert_eq!(started_names(&w), ["clarify"]);
    quiet.release();
    w.inc.idle().await;
    assert_eq!(last_commit(&w).as_deref(), Some("answers: coin counter"));
    assert_eq!(w.now(&id)["status"], "researching");
}

#[tokio::test]
async fn a_dismiss_does_not_wait_behind_an_answers_commit_the_busy_seeds_hold_and_the_commit_still_lands()
 {
    let (w, quiet, _) = busy_world();
    let s = asking(&w).await;
    let id = text_of(&s, "id");
    quiet.hold();
    w.inc.answer(&id, staff()).await.unwrap();
    w.inc.stop(&id).await.unwrap();
    let dismissed = tokio::time::timeout(Duration::from_millis(50), w.inc.dismiss(&id)).await;
    dismissed.expect("still waiting").unwrap();
    assert_eq!(w.store.dismissed.get(), vec![id.clone()]);
    // the seed stays, and the commit lands in it once the seeds are quiet, with no record put back
    quiet.release();
    w.inc.idle().await;
    assert_eq!(last_commit(&w).as_deref(), Some("answers: coin counter"));
    assert!(w.store.record(&id).is_none());
}

#[tokio::test]
async fn a_dismiss_that_fails_leaves_the_answers_commit_going_so_it_lands_for_the_project_that_stays()
 {
    let (w, quiet, fail_dismiss) = busy_world();
    let s = asking(&w).await;
    let id = text_of(&s, "id");
    quiet.hold();
    w.inc.answer(&id, staff()).await.unwrap();
    w.inc.stop(&id).await.unwrap();
    fail_dismiss.set(Some("disk full".into()));
    let failed = tokio::time::timeout(Duration::from_millis(50), w.inc.dismiss(&id)).await;
    let said = match failed.expect("still waiting") {
        Ok(()) => "dismissed".to_string(),
        Err(err) => err.to_string(),
    };
    assert!(said.contains("disk full"), "{said}");
    assert_eq!(
        w.inc.get(&id).expect("the project stays")["status"],
        "stopped"
    );
    quiet.release();
    w.inc.idle().await;
    assert_eq!(last_commit(&w).as_deref(), Some("answers: coin counter"));
}

#[tokio::test]
async fn going_on_assumptions_says_so_and_goes_on() {
    let w = world();
    let s = asking(&w).await;
    let (id, seed) = (text_of(&s, "id"), text_of(&s, "seedPath"));
    w.inc.answer(&id, None).await.unwrap();
    assert!(
        read(&w, &seed, ".canopy/intent.md")
            .await
            .contains("chose to go on assumptions")
    );
    w.inc.idle().await;
    assert_eq!(w.now(&id)["parked"], "the scout workflow is not installed");
}

#[tokio::test]
async fn an_answer_that_fails_part_way_leaves_no_answers_input_behind_so_the_retry_adds_one() {
    let w = world();
    let s = asking(&w).await;
    let (id, seed) = (text_of(&s, "id"), text_of(&s, "seedPath"));
    w.seeds
        .fail_write_once
        .with(|f| f.insert(".canopy/intent.md".to_string()));
    let err = w.inc.answer(&id, staff()).await.unwrap_err();
    assert!(err.message.contains("no space left"), "{err}");
    assert_eq!(list_at(&w.now(&id), "questions").len(), 1);
    assert_eq!(inputs_of(&w.now(&id), "answers"), 0);
    let after = w.inc.answer(&id, staff()).await.unwrap();
    assert_eq!(inputs_of(&after, "answers"), 1);
    let names = w.store.input_names(&id);
    assert_eq!(
        names.iter().filter(|n| n.ends_with("answers.md")).count(),
        1
    );
    let intent = read(&w, &seed, ".canopy/intent.md").await;
    assert_eq!(intent.split("## Answers, ").count(), 2);
}

#[tokio::test]
async fn no_open_questions_is_a_409_an_unknown_id_a_404() {
    let w = world();
    let s = w.inc.create(text_intake("x")).await.unwrap();
    w.inc.idle().await;
    let err = w
        .inc
        .answer(&text_of(&s, "id"), Some(Map::new()))
        .await
        .unwrap_err();
    assert_eq!(err.status, 409);
    let err = w
        .inc
        .answer("sp_ffffffffffff", Some(Map::new()))
        .await
        .unwrap_err();
    assert_eq!(err.status, 404);
}

#[tokio::test]
async fn a_commit_the_seed_refuses_parks_the_answered_sprout_which_then_holds_no_slot() {
    let w = world();
    let s = asking(&w).await;
    let id = text_of(&s, "id");
    w.seeds
        .fail_commit
        .set(Some(".canopy/intent.md is a symlink".into()));
    w.inc.answer(&id, staff()).await.unwrap();
    w.inc.idle().await;
    let after = w.now(&id);
    assert_eq!(after["status"], "parked");
    assert_eq!(
        after["parked"],
        "could not commit the answers: .canopy/intent.md is a symlink"
    );
    w.seeds.fail_commit.set(None);
    let b = w.inc.create(text_intake("two")).await.unwrap();
    let c = w.inc.create(text_intake("three")).await.unwrap();
    w.inc.idle().await;
    assert_eq!(w.now(&text_of(&b, "id"))["status"], "clarifying");
    assert_eq!(w.now(&text_of(&c, "id"))["status"], "clarifying");
}

/* ---------- more input ---------- */

#[tokio::test]
async fn on_a_sprout_canopy_parked_clarify_runs_again_on_what_came_in() {
    let w = world();
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    w.flows.mv(
        &first_flow(&w, &id),
        json!({ "status": "failed", "error": "boom" }),
    );
    w.inc.idle().await;
    assert_eq!(w.now(&id)["status"], "parked");
    let after = w
        .inc
        .add_inputs(&id, text_intake("for the Rio laundromat"))
        .await
        .unwrap();
    assert_eq!(after["status"], "queued");
    assert!(after.get("parked").is_none());
    w.inc.idle().await;
    assert_eq!(started_names(&w), ["clarify", "clarify"]);
    assert_eq!(w.now(&id)["status"], "clarifying");
}

#[tokio::test]
async fn on_a_sprout_parked_before_its_seed_was_made_the_seed_is_made_and_clarify_runs() {
    let w = world();
    w.seeds.fail_make.set(Some("disk full".into()));
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    assert!(text_of(&w.now(&id), "parked").contains("could not make the seed"));
    w.seeds.fail_make.set(None);
    w.inc.add_inputs(&id, text_intake("more")).await.unwrap();
    w.inc.idle().await;
    assert_eq!(w.now(&id)["prepared"], true);
    assert_eq!(w.now(&id)["status"], "clarifying");
}

#[tokio::test]
async fn on_a_sprout_parked_at_a_live_gate_it_stays_parked_the_flow_waits_on_the_human() {
    let w = world();
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    w.flows
        .mv(&first_flow(&w, &id), json!({ "status": "gated" }));
    w.inc.idle().await;
    assert_eq!(w.now(&id)["status"], "parked");
    w.inc.add_inputs(&id, text_intake("more")).await.unwrap();
    w.inc.idle().await;
    // the TypeScript reads the sprout it was handed back, which is the live one
    assert_eq!(w.now(&id)["status"], "parked");
    assert_eq!(w.flows.started.get().len(), 1);
}

#[tokio::test]
async fn on_a_first_clarify_parked_at_a_gate_the_flow_continues_and_clarify_runs_once_more_on_what_came_in()
 {
    let w = world();
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    let flow = first_flow(&w, &id);
    let step = json!({ "name": "Clarify", "status": "gated", "reason": "budget spent: 2 runs" });
    w.flows
        .mv(&flow, json!({ "status": "gated", "steps": [step] }));
    w.inc.idle().await;
    assert_eq!(w.now(&id)["status"], "parked");
    let after = w
        .inc
        .add_inputs(&id, text_intake("it is for the Rio laundromat"))
        .await
        .unwrap();
    assert_eq!(after["reclarify"], true);
    w.inc.idle().await;
    w.inc.resume(&id, "continue").await.unwrap();
    w.inc.idle().await;
    let live = w.now(&id);
    write(
        &w,
        &text_of(&live, "seedPath"),
        ".canopy/questions.json",
        r#"[{"question":"Q?"}]"#,
    )
    .await;
    w.flows.mv(&flow, json!({ "status": "done" }));
    w.inc.idle().await;
    assert!(w.now(&id).get("questions").is_none());
    assert_eq!(started_names(&w), ["clarify", "clarify"]);
    assert_eq!(w.now(&id)["status"], "clarifying");
}

#[tokio::test]
async fn while_questions_wait_they_are_dropped_and_clarify_runs_again() {
    let w = world();
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    let live = w.now(&id);
    write(
        &w,
        &text_of(&live, "seedPath"),
        ".canopy/questions.json",
        r#"[{"question":"Q?"}]"#,
    )
    .await;
    w.flows.mv(
        &text_of(&live["flows"][0], "flowId"),
        json!({ "status": "done" }),
    );
    w.inc.idle().await;
    let after = w
        .inc
        .add_inputs(&id, text_intake("it is for the Rio laundromat"))
        .await
        .unwrap();
    assert!(after.get("questions").is_none());
    assert_eq!(after["reclarify"], true);
    w.inc.idle().await;
    assert_eq!(started_names(&w), ["clarify", "clarify"]);
    assert_eq!(w.now(&id)["reclarify"], false);
    let index = w.store.index(&id).expect("the inputs index was written");
    assert!(index.contains("- [2] text 002-text.md: it is for the Rio laundromat"));
}

#[tokio::test]
async fn while_clarify_runs_its_questions_are_passed_over_and_it_runs_once_more() {
    let w = world();
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    w.inc.add_inputs(&id, text_intake("more")).await.unwrap();
    let live = w.now(&id);
    write(
        &w,
        &text_of(&live, "seedPath"),
        ".canopy/questions.json",
        r#"[{"question":"Q?"}]"#,
    )
    .await;
    w.flows.mv(
        &text_of(&live["flows"][0], "flowId"),
        json!({ "status": "done" }),
    );
    w.inc.idle().await;
    assert!(w.now(&id).get("questions").is_none());
    assert_eq!(started_names(&w), ["clarify", "clarify"]);
}

#[tokio::test]
async fn more_input_while_the_first_is_still_being_transcribed_unique_numbers_one_transcript_a_whole_index()
 {
    let gate = Gate::held();
    let calls = Arc::new(AtomicUsize::new(0));
    let (wait, heard) = (gate.clone(), calls.clone());
    let w = world_with(|d, _| {
        d.transcribe = Some(Arc::new(move |_, _, _| {
            heard.fetch_add(1, Ordering::SeqCst);
            let gate = wait.wait();
            Box::pin(async move {
                gate.await;
                tokio::task::yield_now().await;
                Ok("spoken".to_string())
            })
        }));
    });
    let made = Intake {
        files: vec![audio("voice.webm")],
        ..intake()
    };
    let s = w.inc.create(made).await.unwrap();
    let id = text_of(&s, "id");
    w.inc
        .add_inputs(&id, text_intake("typed while it listened"))
        .await
        .unwrap();
    gate.release();
    w.inc.idle().await;
    let after = w.now(&id);
    let inputs = list_at(&after, "inputs");
    let ns: Vec<String> = inputs.iter().map(|e| field(e, "n")).collect();
    assert_eq!(ns.iter().collect::<HashSet<_>>().len(), ns.len());
    assert_eq!(inputs_of(&after, "transcript"), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let index = w.store.index(&id).unwrap_or_default();
    for e in inputs {
        let line = format!(
            "- [{}] {} {}",
            field(e, "n"),
            field(e, "kind"),
            field(e, "name")
        );
        assert!(index.contains(&line), "{line}");
    }
    let seed = text_of(&after, "seedPath");
    let in_seed = IncubatorSeeds::read(&*w.seeds, &seed, ".canopy/inputs.md")
        .await
        .unwrap();
    assert_eq!(in_seed, Some(index));
}

#[tokio::test]
async fn a_queued_sprout_waits_for_its_new_inputs_to_be_read_before_clarify_runs_again() {
    let gate = Gate::held();
    let wait = gate.clone();
    let w = world_with(|d, _| {
        d.transcribe = Some(Arc::new(move |_, _, _| {
            let gate = wait.wait();
            Box::pin(async move {
                gate.await;
                tokio::task::yield_now().await;
                Ok("spoken later".to_string())
            })
        }));
    });
    let a = w.inc.create(text_intake("x")).await.unwrap();
    let (id, repo, seed) = (
        text_of(&a, "id"),
        text_of(&a, "repoId"),
        text_of(&a, "seedPath"),
    );
    w.inc.idle().await;
    let live = w.now(&id);
    write(
        &w,
        &text_of(&live, "seedPath"),
        ".canopy/questions.json",
        r#"[{"question":"Q?"}]"#,
    )
    .await;
    w.flows.mv(
        &text_of(&live["flows"][0], "flowId"),
        json!({ "status": "done" }),
    );
    w.inc.idle().await;
    let memo = Intake {
        files: vec![audio("voice.webm")],
        ..intake()
    };
    w.inc.add_inputs(&id, memo).await.unwrap();
    // another sprout's start goes through the queue while the memo is still with the speech model
    w.inc.create(text_intake("two")).await.unwrap();
    for _ in 0..20 {
        turn().await;
    }
    assert_eq!(started_repos(&w), [repo.as_str(), "_incubator/two"]);
    assert_eq!(w.now(&id)["status"], "queued");
    gate.release();
    w.inc.idle().await;
    assert_eq!(
        started_repos(&w),
        [repo.as_str(), "_incubator/two", repo.as_str()]
    );
    let index = read(&w, &seed, ".canopy/inputs.md").await;
    assert!(
        index.contains("transcript 003-voice.txt: not summarized yet"),
        "{index}"
    );
}

#[tokio::test]
async fn a_repo_is_refused_after_the_start_and_an_ended_sprout_takes_nothing() {
    let w = world();
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    let repo = Intake {
        repo: Some("https://github.com/a/b".into()),
        ..intake()
    };
    assert_eq!(w.inc.add_inputs(&id, repo).await.unwrap_err().status, 400);
    w.inc.stop(&id).await.unwrap();
    assert_eq!(
        w.inc
            .add_inputs(&id, text_intake("y"))
            .await
            .unwrap_err()
            .status,
        409
    );
}
