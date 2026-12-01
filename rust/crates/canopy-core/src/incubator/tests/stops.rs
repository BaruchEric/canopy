//! `describe("stop, resume and dismiss")`, `describe("restart")`, `describe("detach")`, `describe("a stage that waits on a prompt (incubator review, P2)")`, `describe("a second clarify cut short")` and `describe("a stop is never undone")`

use super::*;
use crate::sprout::holds_slot;
use futures_util::FutureExt;
use std::time::Duration;

/// what a test puts in front of a fake's call: `w.seeds.commit = async (...) => { await first; return commit(...) }`
type Hook = Arc<dyn Fn() -> BoxFut<()> + Send + Sync>;

/// The seeds of a world, with a commit a test can get in front of. The
/// hook is read when the commit is called, as the method TypeScript
/// assigns is.
struct HookedSeeds {
    seeds: Arc<FakeSeeds>,
    before_commit: Arc<Held<Option<Hook>>>,
}

impl IncubatorSeeds for HookedSeeds {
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
        let Some(first) = self.before_commit.get() else {
            return self.seeds.commit(path, rels, message);
        };
        let (seeds, path, message) = (self.seeds.clone(), path.to_string(), message.to_string());
        Box::pin(async move {
            first().await;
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

/// the flows of a world, with a start a test can get in front of
struct HookedFlows {
    flows: Arc<FakeFlows>,
    before_start: Arc<Held<Option<Hook>>>,
}

impl IncubatorFlows for HookedFlows {
    fn start(&self, repo: Repo, workflow: Value, note: String) -> BoxFut<Result<Value, String>> {
        let Some(first) = self.before_start.get() else {
            return self.flows.start(repo, workflow, note);
        };
        let flows = self.flows.clone();
        Box::pin(async move {
            first().await;
            flows.start(repo, workflow, note).await
        })
    }
    fn get(&self, id: &str) -> Option<Value> {
        self.flows.flow(id)
    }
    fn resume(&self, id: &str, choice: &str) -> Result<Value, String> {
        IncubatorFlows::resume(&*self.flows, id, choice)
    }
    fn stop(&self, id: &str) -> Result<Value, String> {
        IncubatorFlows::stop(&*self.flows, id)
    }
}

/// a world whose seed commits a test can get in front of, and the hook it sets to do so
fn world_hooking_commit(
    extra: impl FnOnce(&mut IncubatorDeps, &Parts),
) -> (World, Arc<Held<Option<Hook>>>) {
    let hook: Arc<Held<Option<Hook>>> = Arc::default();
    let before_commit = hook.clone();
    let w = world_with(|d, p| {
        d.seeds = Arc::new(HookedSeeds {
            seeds: p.seeds.clone(),
            before_commit,
        });
        extra(d, p);
    });
    (w, hook)
}

/// the hook that stops a sprout: `await w.inc.stop(id)`
fn stops(w: &World, id: &str) -> Hook {
    let (inc, id) = (w.inc.clone(), id.to_string());
    Arc::new(move || {
        let (inc, id) = (inc.clone(), id.clone());
        Box::pin(async move {
            inc.stop(&id).await.unwrap();
        })
    })
}

/// `s.flows[at]?.flowId ?? ""`
fn flow_id(s: &Value, at: usize) -> String {
    text_of(&s["flows"][at], "flowId")
}

/// The live sprout changed in place, as a test does to the object `now()`
/// hands it in TypeScript.
fn change(w: &World, id: &str, f: impl FnOnce(&mut Value)) {
    let mut sect = w.inc.lock();
    let h = sect.handle(id).unwrap_or_else(|| panic!("no sprout {id}"));
    f(sect.sp(&h));
}

/// the flow gated at Clarify with this reason, and whatever else the patch says
fn gated(reason: &str, mut patch: Value) -> Value {
    set(&mut patch, "status", "gated");
    set(
        &mut patch,
        "steps",
        json!([{ "name": "Clarify", "status": "gated", "reason": reason }]),
    );
    patch
}

/// `JSON.stringify([{ question: "Q?" }])`
const ONE_QUESTION: &str = r#"[{"question":"Q?"}]"#;

/// each workflow a world started, by name
fn started_names(w: &World) -> Vec<String> {
    w.flows
        .started
        .with(|s| s.iter().map(|x| text_of(&x.workflow, "name")).collect())
}

/* ---------- stop, resume and dismiss ---------- */

#[tokio::test]
async fn resume_tries_a_memo_the_speech_model_failed_on_again() {
    let fail = Arc::new(AtomicBool::new(true));
    let failing = fail.clone();
    let w = world_with(|d, _| {
        d.transcribe = Some(Arc::new(move |_, _, _| {
            if failing.load(Ordering::SeqCst) {
                return after(Err("model down".to_string()));
            }
            after(Ok("count the quarters".to_string()))
        }));
    });
    let made = Intake {
        files: vec![audio("voice.webm")],
        ..intake()
    };
    let s = w.inc.create(made).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    assert_eq!(
        w.now(&id)["inputs"][0]["note"],
        "not transcribed: model down"
    );
    w.flows.mv(
        &flow_id(&w.now(&id), 0),
        json!({ "status": "failed", "error": "x" }),
    );
    w.inc.idle().await;
    fail.store(false, Ordering::SeqCst);
    w.inc.resume(&id, "retry").await.unwrap();
    w.inc.idle().await;
    let later = w.now(&id);
    let kinds: Vec<Value> = list_at(&later, "inputs")
        .iter()
        .map(|e| e["kind"].clone())
        .collect();
    assert_eq!(json!(kinds), json!(["audio", "transcript"]));
    assert!(later["inputs"][0].get("note").is_none());
    assert_eq!(later["inputs"][0]["processed"], true);
    assert!(
        w.store
            .index(&id)
            .unwrap()
            .contains("transcript 002-voice.txt")
    );
    assert_eq!(w.flows.started.get().len(), 2);
}

#[tokio::test]
async fn stop_ends_the_flow_frees_the_slot_and_later_flow_news_is_ignored() {
    let w = world();
    let a = w.inc.create(text_intake("one")).await.unwrap();
    w.inc.create(text_intake("two")).await.unwrap();
    let c = w.inc.create(text_intake("three")).await.unwrap();
    let (a, c) = (text_of(&a, "id"), text_of(&c, "id"));
    w.inc.idle().await;
    let stopped = w.inc.stop(&a).await.unwrap();
    assert_eq!(stopped["status"], "stopped");
    assert_eq!(
        w.flows.flow(&flow_id(&stopped, 0)).unwrap()["status"],
        "stopped"
    );
    w.inc.idle().await;
    assert_eq!(w.now(&a)["status"], "stopped");
    assert_eq!(w.now(&c)["status"], "clarifying");
}

#[tokio::test]
async fn a_stop_that_lands_while_the_stage_is_starting_stops_the_new_flow_too() {
    let hook: Arc<Held<Option<Hook>>> = Arc::default();
    let before_start = hook.clone();
    let w = world_with(|d, p| {
        d.flows = Arc::new(HookedFlows {
            flows: p.flows.clone(),
            before_start,
        });
    });
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    hook.set(Some(stops(&w, &id)));
    w.inc.idle().await;
    assert_eq!(w.now(&id)["status"], "stopped");
    assert_eq!(w.flows.flow("flow1").unwrap()["status"], "stopped");
}

#[tokio::test]
async fn a_flow_that_gates_again_on_the_same_step_after_a_resume_parks_the_sprout_again_with_the_new_reason()
 {
    let w = world();
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let sid = text_of(&s, "id");
    w.inc.idle().await;
    let id = flow_id(&w.now(&sid), 0);
    w.flows.mv(
        &id,
        gated(
            "the stage runner is not answering",
            json!({ "parkedFor": "stage" }),
        ),
    );
    w.inc.idle().await;
    assert_eq!(w.now(&sid)["status"], "parked");
    w.flows.quiet_resume.set(true);
    w.inc.resume(&sid, "retry").await.unwrap();
    assert_eq!(w.now(&sid)["status"], "clarifying");
    // the runner is still away: the flow parks on the step it was on, with nothing broadcast in between
    w.flows.mv(
        &id,
        gated(
            "the stage runner is still not answering",
            json!({ "parkedFor": "stage" }),
        ),
    );
    w.inc.idle().await;
    assert_eq!(w.now(&sid)["status"], "parked");
    assert_eq!(
        w.now(&sid)["parked"],
        "clarify waits after Clarify: the stage runner is still not answering"
    );
}

#[tokio::test]
async fn resume_continues_a_gated_flow_or_queues_a_sprout_canopy_parked_itself() {
    let w = world();
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let sid = text_of(&s, "id");
    w.inc.idle().await;
    let id = flow_id(&w.now(&sid), 0);
    w.flows.mv(&id, gated("budget spent: 2 runs", json!({})));
    w.inc.idle().await;
    let back = w.inc.resume(&sid, "continue").await.unwrap();
    assert_eq!(back["status"], "clarifying");
    assert_eq!(
        w.flows.resumed.get(),
        vec![(id.clone(), "continue".to_string())]
    );
    w.inc.idle().await;
    assert_eq!(w.now(&sid)["status"], "clarifying");
    // a park with no gated flow behind it runs the stage again
    w.flows.mv(&id, json!({ "status": "failed", "error": "x" }));
    w.inc.idle().await;
    assert_eq!(w.now(&sid)["status"], "parked");
    w.inc.resume(&sid, "retry").await.unwrap();
    w.inc.idle().await;
    assert_eq!(w.flows.started.get().len(), 2);
    let err = w.inc.resume(&sid, "continue").await.unwrap_err();
    assert_eq!(err.status, 409);
}

#[tokio::test]
async fn resume_follows_a_flow_that_is_still_running_rather_than_starting_a_second() {
    let w = world();
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    // parked by canopy while its flow went on working
    change(&w, &id, |live| {
        set(live, "status", "parked");
        set(live, "parked", "a park canopy made");
    });
    w.inc.resume(&id, "continue").await.unwrap();
    w.inc.idle().await;
    assert_eq!(w.now(&id)["status"], "clarifying");
    assert_eq!(w.flows.started.get().len(), 1);
    assert_eq!(w.flows.resumed.get(), vec![]);
}

#[tokio::test]
async fn dismiss_is_for_an_ended_sprout_it_keeps_the_inputs_and_tells_the_page() {
    let w = world();
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    let err = w.inc.dismiss(&id).await.unwrap_err();
    assert_eq!(err.status, 409);
    w.inc.stop(&id).await.unwrap();
    w.inc.dismiss(&id).await.unwrap();
    assert_eq!(w.inc.list(), Vec::<Value>::new());
    assert_eq!(w.store.dismissed.get(), vec![id.clone()]);
    assert_eq!(w.gone.get(), vec![id.clone()]);
    assert_eq!(w.forgot.get(), vec![id.clone()]);
}

#[tokio::test]
async fn a_dismiss_does_not_wait_behind_an_inputs_commit_the_busy_seeds_hold_either() {
    let (w, hook) = world_hooking_commit(|_, _| {});
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    let (release, quiet) = tokio::sync::oneshot::channel::<()>();
    let quiet = quiet.map(|_| ()).shared();
    hook.set(Some(Arc::new(move || Box::pin(quiet.clone()))));
    w.inc.add_inputs(&id, text_intake("more")).await.unwrap();
    w.inc.stop(&id).await.unwrap();
    let dismissed = async {
        w.inc.dismiss(&id).await.unwrap();
        "dismissed"
    };
    let hung = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        "still waiting"
    };
    let first = tokio::select! {
        said = dismissed => said,
        said = hung => said,
    };
    assert_eq!(first, "dismissed");
    release.send(()).unwrap();
    w.inc.idle().await;
    assert_eq!(
        w.seeds.messages().last().map(String::as_str),
        Some("inputs: x")
    );
    assert!(!w.store.records.with(|r| r.contains_key(&id)));
}

#[tokio::test]
async fn a_vault_write_still_under_way_never_puts_a_dismissed_record_back() {
    let w = world();
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    w.inc.stop(&id).await.unwrap();
    w.inc.dismiss(&id).await.unwrap();
    w.inc.idle().await;
    assert!(!w.store.records.with(|r| r.contains_key(&id)));
}

#[tokio::test]
async fn detail_reads_the_seed_s_own_words() {
    let w = world();
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    w.seeds
        .put(&text_of(&s, "seedPath"), ".canopy/intent.md", "want");
    let d = w.inc.detail(&id).await.unwrap();
    assert_eq!(d["intent"], "want");
    assert!(d["brief"].as_str().unwrap().contains("# x"));
    assert!(d["research"].is_null());
    assert!(
        d["inputsIndex"]
            .as_str()
            .unwrap()
            .contains("- [1] text 001-text.md: x")
    );
}

/* ---------- restart ---------- */

/// a second Incubator over the first one's records, seeds and flows
fn restarted(w: &World, extra: impl FnOnce(&mut IncubatorDeps, &Parts)) -> World {
    let next = world_with(extra);
    next.store.records.share(&w.store.records);
    next.store.inputs.share(&w.store.inputs);
    next.seeds.files.share(&w.seeds.files);
    next.flows.flows.share(&w.flows.flows);
    know_seeds(&next, w);
    next
}

/// `for (const p of w.seeds.files.keys()) next.repos.add(p.replace("/root/", ""))`
fn know_seeds(next: &World, w: &World) {
    let paths: Vec<String> = w.seeds.files.with(|m| m.keys().cloned().collect());
    next.repos
        .with(|r| r.extend(paths.iter().map(|p| p.replacen("/root/", "", 1))));
}

/// a flow that came back gated: `flows.set(id, { ...flows.get(id), status: "gated", steps: [...] })`, with nothing broadcast
fn came_back_gated(r: &World, id: &str) {
    r.flows.flows.with(|m| {
        let was = m.get(id).cloned().unwrap_or_else(|| panic!("no flow {id}"));
        m.insert(id.to_string(), gated("canopy restarted", was));
    });
}

#[tokio::test]
async fn open_questions_come_back_as_they_were() {
    let w = world();
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    let live = w.now(&id);
    w.seeds.put(
        &text_of(&live, "seedPath"),
        ".canopy/questions.json",
        ONE_QUESTION,
    );
    w.flows.mv(&flow_id(&live, 0), json!({ "status": "done" }));
    w.inc.idle().await;
    let r = restarted(&w, |_, _| {});
    r.inc.restore().await;
    r.inc.idle().await;
    let asked: Vec<Value> = list_at(&r.now(&id), "questions")
        .iter()
        .map(|q| q["question"].clone())
        .collect();
    assert_eq!(json!(asked), json!(["Q?"]));
    assert_eq!(r.flows.started.get().len(), 0);
}

#[tokio::test]
async fn a_stage_whose_flow_is_gone_runs_again_one_whose_flow_came_back_gated_parks() {
    let w = world();
    let a = w.inc.create(text_intake("one")).await.unwrap();
    let b = w.inc.create(text_intake("two")).await.unwrap();
    let (a, b) = (text_of(&a, "id"), text_of(&b, "id"));
    w.inc.idle().await;
    let r = restarted(&w, |_, _| {});
    let lost = flow_id(&w.now(&a), 0);
    r.flows.flows.with(|m| m.shift_remove(&lost));
    came_back_gated(&r, &flow_id(&w.now(&b), 0));
    let inc = r.inc.clone();
    r.flows
        .listener
        .set(Some(Arc::new(move |f| inc.on_flow(f))));
    r.inc.restore().await;
    r.inc.idle().await;
    assert_eq!(started_names(&r), vec!["clarify"]);
    assert_eq!(r.now(&a)["status"], "clarifying");
    assert_eq!(r.now(&b)["status"], "parked");
}

#[tokio::test]
async fn a_sprout_caught_before_its_seed_was_made_is_prepared_again() {
    let w = world_with(|d, _| {
        d.rescan = Arc::new(|| Box::pin(std::future::pending()));
    });
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    let r = world();
    r.store.records.share(&w.store.records);
    r.store.inputs.share(&w.store.inputs);
    r.inc.restore().await;
    r.inc.idle().await;
    assert_eq!(r.now(&id)["prepared"], true);
    assert_eq!(r.now(&id)["status"], "clarifying");
}

#[tokio::test]
async fn a_parked_sprout_whose_gated_flow_came_back_keeps_its_slot() {
    let w = world();
    let a = w.inc.create(text_intake("one")).await.unwrap();
    w.inc.create(text_intake("two")).await.unwrap();
    let c = w.inc.create(text_intake("three")).await.unwrap();
    let (a, c) = (text_of(&a, "id"), text_of(&c, "id"));
    w.inc.idle().await;
    w.flows.mv(
        &flow_id(&w.now(&a), 0),
        gated("budget spent: 2 runs", json!({})),
    );
    w.inc.idle().await;
    assert_eq!(w.now(&a)["status"], "parked");
    let r = restarted(&w, |_, _| {});
    r.inc.restore().await;
    r.inc.idle().await;
    assert_eq!(r.now(&a)["status"], "parked");
    assert_eq!(r.now(&c)["status"], "queued");
    assert_eq!(r.flows.started.get().len(), 0);
}

#[tokio::test]
async fn a_flow_that_moves_on_while_restore_is_busy_is_acted_on_once_from_its_newest_status() {
    let w = world();
    let a = w.inc.create(text_intake("one")).await.unwrap();
    let b = w.inc.create(text_intake("two")).await.unwrap();
    let (a_repo, a, b) = (text_of(&a, "repoId"), text_of(&a, "id"), text_of(&b, "id"));
    w.inc.idle().await;
    let gated_flow = flow_id(&w.now(&b), 0);
    // the user continues b's gate from the inbox while restore is still writing a's record
    let (moved, was_a) = (gated_flow.clone(), a.clone());
    let r = restarted(&w, |d, p| {
        let flows = p.flows.clone();
        d.on_change = Arc::new(move |x| {
            if x["id"] == was_a.as_str() && x["status"] == "queued" {
                flows.mv(&moved, json!({ "status": "working" }));
            }
        });
    });
    let lost = flow_id(&w.now(&a), 0);
    r.flows.flows.with(|m| m.shift_remove(&lost));
    came_back_gated(&r, &gated_flow);
    r.inc.restore().await;
    r.inc.idle().await;
    assert_eq!(r.now(&b)["status"], "clarifying");
    assert!(r.now(&b).get("parked").is_none());
    let repos: Vec<String> = r
        .flows
        .started
        .with(|s| s.iter().map(|x| x.repo_id.clone()).collect());
    assert_eq!(repos, vec![a_repo]);
}

/* ---------- detach ---------- */

#[tokio::test]
async fn after_detach_a_flow_stopping_under_a_server_shutdown_neither_parks_nor_saves() {
    let w = world();
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    let saved = w.store.record(&id);
    w.inc.detach();
    w.flows
        .mv(&flow_id(&w.now(&id), 0), json!({ "status": "stopped" }));
    w.inc.idle().await;
    assert_eq!(w.now(&id)["status"], "clarifying");
    assert_eq!(w.store.record(&id), saved);
}

/* ---------- a stage that waits on a prompt (incubator review, P2) ---------- */

const REASON: &str = "clarify's Clarify step has waited 30 minutes on a permission or a question no one answered. Answer it and the stage goes on, or stop the project";

#[tokio::test]
async fn parks_its_project_with_the_reason_past_the_cap_keeps_the_flow_and_the_slot_and_goes_on_once_the_prompt_is_answered()
 {
    let clock = Clock::at(1_000.0);
    let w = world_with(|d, _| d.now = clock.dep());
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let sid = text_of(&s, "id");
    w.inc.idle().await;
    let id = flow_id(&w.now(&sid), 0);
    w.flows.mv(&id, json!({ "status": "waiting" }));
    w.inc.idle().await;
    clock.set(clock.get() + STAGE_WAIT_MAX - 1.0);
    w.inc.tick();
    w.inc.idle().await;
    assert_eq!(w.now(&sid)["status"], "clarifying");
    clock.set(clock.get() + 1.0);
    w.inc.tick();
    w.inc.idle().await;
    let parked = w.now(&sid);
    assert_eq!(parked["status"], "parked");
    assert_eq!(parked["parked"], REASON);
    assert_eq!(w.flows.flow(&id).unwrap()["status"], "waiting");
    assert!(holds_slot(&parked, Some("waiting")));
    // parked once for one wait
    clock.set(clock.get() + STAGE_WAIT_MAX);
    w.inc.tick();
    w.inc.idle().await;
    assert_eq!(list_at(&w.now(&sid), "parks").len(), 1);
    w.flows.mv(&id, json!({ "status": "working" }));
    w.inc.idle().await;
    assert_eq!(w.now(&sid)["status"], "clarifying");
    assert!(w.now(&sid).get("parked").is_none());
}

#[tokio::test]
async fn a_wait_answered_before_the_cap_parks_nothing_and_the_next_wait_s_clock_starts_over() {
    let clock = Clock::at(1_000.0);
    let w = world_with(|d, _| d.now = clock.dep());
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let sid = text_of(&s, "id");
    w.inc.idle().await;
    let id = flow_id(&w.now(&sid), 0);
    w.flows.mv(&id, json!({ "status": "waiting" }));
    w.inc.idle().await;
    clock.set(clock.get() + STAGE_WAIT_MAX - 1.0);
    w.flows.mv(&id, json!({ "status": "working" }));
    w.inc.idle().await;
    w.flows.mv(&id, json!({ "status": "waiting" }));
    w.inc.idle().await;
    clock.set(clock.get() + STAGE_WAIT_MAX - 1.0);
    w.inc.tick();
    w.inc.idle().await;
    assert_eq!(w.now(&sid)["status"], "clarifying");
    assert_eq!(list_at(&w.now(&sid), "parks").len(), 0);
}

#[tokio::test]
async fn a_resume_that_leaves_the_prompt_unanswered_puts_the_stage_back_on_the_clock_so_it_parks_again_past_the_cap()
 {
    let clock = Clock::at(1_000.0);
    let w = world_with(|d, _| d.now = clock.dep());
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let sid = text_of(&s, "id");
    w.inc.idle().await;
    let id = flow_id(&w.now(&sid), 0);
    w.flows.mv(&id, json!({ "status": "waiting" }));
    w.inc.idle().await;
    clock.set(clock.get() + STAGE_WAIT_MAX);
    w.inc.tick();
    w.inc.idle().await;
    assert_eq!(w.now(&sid)["status"], "parked");
    // resume is all the sheet offers for this park: the flow is not gated, so nothing reaches it
    w.inc.resume(&sid, "continue").await.unwrap();
    w.inc.idle().await;
    assert_eq!(w.now(&sid)["status"], "clarifying");
    assert_eq!(w.flows.resumed.get(), vec![]);
    clock.set(clock.get() + STAGE_WAIT_MAX - 1.0);
    w.inc.tick();
    w.inc.idle().await;
    assert_eq!(w.now(&sid)["status"], "clarifying");
    clock.set(clock.get() + 1.0);
    w.inc.tick();
    w.inc.idle().await;
    let parked = w.now(&sid);
    assert_eq!(parked["status"], "parked");
    assert_eq!(parked["parked"], REASON);
    assert_eq!(list_at(&parked, "parks").len(), 2);
    assert_eq!(w.flows.flow(&id).unwrap()["status"], "waiting");
    assert!(holds_slot(&parked, Some("waiting")));
    // and once for that wait, as before
    clock.set(clock.get() + STAGE_WAIT_MAX);
    w.inc.tick();
    w.inc.idle().await;
    assert_eq!(list_at(&w.now(&sid), "parks").len(), 2);
}

/* ---------- a second clarify cut short ---------- */

/// a sprout whose second clarify is running: the first asked, more input came
async fn second_clarify(w: &World) -> Value {
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    let live = w.now(&id);
    w.seeds.put(
        &text_of(&live, "seedPath"),
        ".canopy/questions.json",
        ONE_QUESTION,
    );
    w.flows.mv(&flow_id(&live, 0), json!({ "status": "done" }));
    w.inc.idle().await;
    w.inc.add_inputs(&id, text_intake("more")).await.unwrap();
    w.inc.idle().await;
    assert_eq!(started_names(w), vec!["clarify", "clarify"]);
    w.now(&id)
}

#[tokio::test]
async fn each_clarify_starts_with_no_questions_json_so_the_last_pass_s_cannot_pass_for_this_one() {
    let w = world();
    let s = second_clarify(&w).await;
    let read = w
        .seeds
        .read(&text_of(&s, "seedPath"), ".canopy/questions.json")
        .await;
    assert_eq!(read, Ok(None));
}

#[tokio::test]
async fn a_restart_that_lost_its_flow_runs_clarify_again_not_scout() {
    let w = world();
    let s = second_clarify(&w).await;
    let r = world();
    r.workflows
        .with(|m| m.insert("scout".to_string(), scout_wf()));
    r.store.records.share(&w.store.records);
    r.store.inputs.share(&w.store.inputs);
    r.seeds.files.share(&w.seeds.files);
    know_seeds(&r, &w);
    // r.flows starts empty: the second clarify's flow did not come back
    r.inc.restore().await;
    r.inc.idle().await;
    assert_eq!(started_names(&r), vec!["clarify"]);
    assert_eq!(r.now(&text_of(&s, "id"))["status"], "clarifying");
}

#[tokio::test]
async fn a_resume_after_it_failed_runs_clarify_again_not_scout() {
    let w = world();
    w.workflows
        .with(|m| m.insert("scout".to_string(), scout_wf()));
    let s = second_clarify(&w).await;
    let id = text_of(&s, "id");
    w.flows
        .mv(&flow_id(&s, 1), json!({ "status": "failed", "error": "x" }));
    w.inc.idle().await;
    assert_eq!(w.now(&id)["status"], "parked");
    w.inc.resume(&id, "retry").await.unwrap();
    w.inc.idle().await;
    assert_eq!(started_names(&w), vec!["clarify", "clarify", "clarify"]);
}

/* ---------- a stop is never undone ---------- */

/// a world with scout installed, and the hook `stopOnCommit` sets: a seed whose commit lets a stop land while it runs
fn world_with_scout() -> (World, Arc<Held<Option<Hook>>>) {
    let (w, hook) = world_hooking_commit(|_, _| {});
    w.workflows
        .with(|m| m.insert("scout".to_string(), scout_wf()));
    (w, hook)
}

#[tokio::test]
async fn a_stop_while_the_answers_are_committed() {
    let (w, hook) = world_with_scout();
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    w.seeds.put(
        &text_of(&s, "seedPath"),
        ".canopy/questions.json",
        ONE_QUESTION,
    );
    w.flows
        .mv(&flow_id(&w.now(&id), 0), json!({ "status": "done" }));
    w.inc.idle().await;
    hook.set(Some(stops(&w, &id)));
    let answers = json!({ "Q?": "yes" }).as_object().cloned();
    let answered = w.inc.answer(&id, answers).await.unwrap();
    w.inc.idle().await;
    // what answer hands back is the sprout itself in TypeScript, read here once all has settled
    assert_eq!(w.now(&text_of(&answered, "id"))["status"], "stopped");
    assert_eq!(w.now(&id)["status"], "stopped");
    assert_eq!(w.flows.started.get().len(), 1);
}

#[tokio::test]
async fn a_stop_while_clarify_s_files_are_committed_with_or_without_questions() {
    for questions in ["[]", ONE_QUESTION] {
        let (w, hook) = world_with_scout();
        let s = w.inc.create(text_intake("x")).await.unwrap();
        let id = text_of(&s, "id");
        w.inc.idle().await;
        w.seeds.put(
            &text_of(&s, "seedPath"),
            ".canopy/questions.json",
            questions,
        );
        hook.set(Some(stops(&w, &id)));
        w.flows
            .mv(&flow_id(&w.now(&id), 0), json!({ "status": "done" }));
        w.inc.idle().await;
        assert_eq!(w.now(&id)["status"], "stopped");
        assert!(w.now(&id).get("questions").is_none());
        assert_eq!(w.flows.started.get().len(), 1);
    }
}
