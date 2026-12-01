//! `describe("retro")`

use super::*;
use crate::retro::{RETRO_PARK_WAIT, RETRO_UNATTENDED, RETRO_WAIT_MAX};

/// `RETRO`
fn retro_wf() -> Value {
    stage("retro", &["Retro"], "continue")
}

/// `ADVICE`
const ADVICE: &str = r#"[{"key":"clarify-asks-less","lesson":"Clarify asked what the brief said.","file":"clarify"}]"#;

/// what `finish()` writes unless a test says else
const RETRO_WROTE: &[(&str, &str)] = &[
    (".canopy/retro.md", "# Retro"),
    (".canopy/advice.json", ADVICE),
];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Fold {
    advice: Vec<Advice>,
    id: String,
    title: String,
}

/// `FakeAdvice`
#[derive(Default)]
struct FakeAdvice {
    folds: Held<Vec<Fold>>,
    fail_fold: Held<Option<String>>,
}

impl AdviceSink for FakeAdvice {
    fn known(&self) -> BoxFut<Result<Vec<KnownAdvice>, String>> {
        after(Ok(vec![KnownAdvice {
            key: "scout-reads-npm".into(),
            lesson: "Scout reads npm.".into(),
            count: 2,
        }]))
    }
    fn fold(&self, advice: Vec<Advice>, id: &str, title: &str) -> BoxFut<Result<(), String>> {
        if let Some(err) = self.fail_fold.get() {
            return after(Err(err));
        }
        let fold = Fold {
            advice,
            id: id.to_string(),
            title: title.to_string(),
        };
        self.folds.with(|f| f.push(fold));
        after(Ok(()))
    }
}

/// a world with its advice sink: `{ ...w, advice }`
struct RetroWorld {
    w: World,
    advice: Arc<FakeAdvice>,
}

impl Deref for RetroWorld {
    type Target = World;
    fn deref(&self) -> &World {
        &self.w
    }
}

type Now = Arc<dyn Fn() -> f64 + Send + Sync>;

/// `world({ advice: new FakeAdvice(), now, ...extra })` with the retro
/// workflow set: the world a test of a restart makes for the next server
fn next_world_with(now: Now, extra: impl FnOnce(&mut IncubatorDeps, &Parts)) -> RetroWorld {
    let advice = Arc::new(FakeAdvice::default());
    let sink = advice.clone();
    let w = world_with(|d, p| {
        d.advice = Some(sink);
        d.now = now;
        extra(d, p);
    });
    w.workflows
        .with(|m| m.insert("retro".to_string(), retro_wf()));
    RetroWorld { w, advice }
}

fn next_world(now: Now) -> RetroWorld {
    next_world_with(now, |_, _| {})
}

/// `retroWorld(extra)`: the clock back at 1,000, which every world of the test reads
fn retro_world_with(clock: &Clock, extra: impl FnOnce(&mut IncubatorDeps, &Parts)) -> RetroWorld {
    clock.set(1_000.0);
    next_world_with(clock.dep(), extra)
}

fn retro_world(clock: &Clock) -> RetroWorld {
    retro_world_with(clock, |_, _| {})
}

/// `clock += by`
fn later(clock: &Clock, by: f64) {
    clock.set(clock.get() + by);
}

/// a sprout whose clarify is running
async fn clarifying(w: &World) -> Value {
    let s = w.inc.create(text_intake("coin counter")).await.unwrap();
    w.inc.idle().await;
    w.now(&text_of(&s, "id"))
}

/// a sprout parked by its clarify failing, so no flow is alive behind the park
async fn parked(w: &World) -> Value {
    let s = clarifying(w).await;
    let flow = text_of(&s["flows"][0], "flowId");
    w.flows.mv(
        &flow,
        json!({ "status": "failed", "error": "the run failed" }),
    );
    w.inc.idle().await;
    w.now(&text_of(&s, "id"))
}

/// `retroFlow()`
fn retro_flow(w: &World, id: &str) -> Value {
    let s = w.now(id);
    let flow = s
        .get("retro")
        .map(|r| text_of(r, "flowId"))
        .unwrap_or_default();
    w.flows.flow(&flow).expect("no retro flow")
}

/// `retroFlow(w, id).id`
fn retro_flow_id(w: &World, id: &str) -> String {
    text_of(&retro_flow(w, id), "id")
}

/// `finish(w, id, files, patch)`
async fn finish_as(w: &World, id: &str, files: &[(&str, &str)], patch: Value) -> Value {
    let s = w.now(id);
    for (rel, text) in files {
        w.seeds.put(&text_of(&s, "seedPath"), rel, text);
    }
    w.flows.mv(&retro_flow_id(w, id), patch);
    w.inc.idle().await;
    w.now(id)
}

/// `finish(w, id)`
async fn finish(w: &World, id: &str) -> Value {
    finish_as(w, id, RETRO_WROTE, json!({ "status": "done" })).await
}

/// `w.flows.started.map((f) => f.workflow.name)`
fn started_names(w: &World) -> Vec<String> {
    w.flows
        .started
        .get()
        .iter()
        .map(|f| text_of(&f.workflow, "name"))
        .collect()
}

/// `w.flows.started.filter((f) => f.workflow.name === "retro").length`
fn retros_started(w: &World) -> usize {
    started_names(w).iter().filter(|n| *n == "retro").count()
}

/// `for (const p of from.seeds.files.keys()) to.repos.add(p.replace("/root/", ""))`
fn know_seeds(to: &World, from: &World) {
    let paths: Vec<String> = from.seeds.files.with(|m| m.keys().cloned().collect());
    to.repos
        .with(|r| r.extend(paths.iter().map(|p| p.replacen("/root/", "", 1))));
}

/// `toMatchObject`: every field of `want` is in `got`, a list item by item
fn matches(got: &Value, want: &Value) -> bool {
    match (got, want) {
        (Value::Object(g), Value::Object(w)) => w
            .iter()
            .all(|(k, v)| g.get(k).is_some_and(|x| matches(x, v))),
        (Value::Array(g), Value::Array(w)) => {
            g.len() == w.len() && g.iter().zip(w).all(|(a, b)| matches(a, b))
        }
        _ => got == want,
    }
}

#[track_caller]
fn assert_matches(got: &Value, want: Value) {
    assert!(matches(got, &want), "{got} does not match {want}");
}

/// The seeds with a word on each commit before it is made: what a test
/// does by putting its own `commit` over the fake's.
struct HookedSeeds {
    inner: Arc<FakeSeeds>,
    on_commit: Box<dyn Fn(&str) + Send + Sync>,
}

impl IncubatorSeeds for HookedSeeds {
    fn make(
        &self,
        path: &str,
        files: Vec<(String, String)>,
        clone: Option<String>,
        id: &str,
    ) -> BoxFut<Result<(), String>> {
        self.inner.make(path, files, clone, id)
    }
    fn read(&self, path: &str, rel: &str) -> BoxFut<Result<Option<String>, String>> {
        self.inner.read(path, rel)
    }
    fn write(&self, path: &str, rel: &str, text: &str) -> BoxFut<Result<(), String>> {
        self.inner.write(path, rel, text)
    }
    fn remove(&self, path: &str, rel: &str) -> BoxFut<Result<(), String>> {
        self.inner.remove(path, rel)
    }
    fn commit(
        &self,
        path: &str,
        rels: Vec<String>,
        message: &str,
    ) -> BoxFut<Result<Option<String>, String>> {
        (self.on_commit)(message);
        self.inner.commit(path, rels, message)
    }
    fn head_of(&self, path: &str) -> BoxFut<Result<String, String>> {
        self.inner.head_of(path)
    }
    fn exists(&self, path: &str) -> bool {
        self.inner.exists(path)
    }
}

/// a share whose record waits to be let go, and which keeps its own list of what it forgot
struct SlowShare {
    held: Arc<tokio::sync::Notify>,
    writing: Arc<AtomicBool>,
    forgot: Arc<Held<Vec<String>>>,
}

impl StageShare for SlowShare {
    fn inputs(&self, seeds: &str, sprout_id: &str, _from: &str) -> BoxFut<Result<String, String>> {
        after(Ok(format!("{seeds}/.shared/inputs/{sprout_id}")))
    }
    fn workspace(
        &self,
        seeds: &str,
        _root: &str,
        sprout_id: &str,
    ) -> BoxFut<Result<String, String>> {
        after(Ok(format!("{seeds}/.shared/workspace/{sprout_id}")))
    }
    fn record(&self, seeds: &str, sprout_id: &str, _json: &str) -> BoxFut<Result<String, String>> {
        self.writing.store(true, Ordering::SeqCst);
        let held = self.held.clone();
        let file = format!("{seeds}/.shared/record/{sprout_id}/record.json");
        Box::pin(async move {
            held.notified().await;
            Ok(file)
        })
    }
    fn forget(&self, _seeds: &str, sprout_id: &str) -> BoxFut<Result<(), String>> {
        self.forgot.with(|f| f.push(sprout_id.to_string()));
        after(Ok(()))
    }
}

#[tokio::test]
async fn manual_or_asking_retro_stages_fail_before_starting_a_flow() {
    let clock = Clock::at(1_000.0);
    let variants = [("mode", "manual"), ("gate", "ask")];
    for (field, value) in variants {
        let mut workflow = retro_wf();
        for step in workflow["steps"].as_array_mut().unwrap() {
            set(step, field, value);
        }
        let w = retro_world(&clock);
        w.workflows
            .with(|m| m.insert("retro".to_string(), workflow.clone()));
        let s = clarifying(&w).await;
        let id = text_of(&s, "id");
        w.inc.stop(&id).await.unwrap();
        w.inc.idle().await;
        let after = w.now(&id);
        assert_eq!(after["retro"]["state"], "failed");
        let want = if workflow["steps"][0]["mode"] == "manual" {
            "waits for a go"
        } else {
            "no one answers an incubator stage"
        };
        assert!(text_of(&after["retro"], "reason").contains(want));
        assert_eq!(started_names(&w), ["clarify"]);
    }
}

#[tokio::test]
async fn a_stop_brings_a_retro_on_the_seed_reading_only_its_shared_record_the_sprout_stays_stopped_and_holds_no_slot()
 {
    let clock = Clock::at(1_000.0);
    let w = retro_world(&clock);
    let s = clarifying(&w).await;
    let id = text_of(&s, "id");
    w.inc.stop(&id).await.unwrap();
    w.inc.idle().await;
    let after = w.now(&id);
    assert_eq!(after["status"], "stopped");
    assert_matches(
        &after["retro"],
        json!({ "for": "end", "state": "running", "flowsSeen": 1, "tries": 1 }),
    );
    let started = w.flows.started.get().last().cloned().unwrap();
    assert_eq!(started.workflow["name"], "retro");
    assert_eq!(started.repo_id, text_of(&s, "repoId"));
    let dir = format!("/root/_incubator/.shared/record/{id}");
    assert_eq!(
        started.workflow["steps"][0]["tools"],
        json!(["Edit", format!("Read(/{dir}/**)")])
    );
    assert!(started.note.contains(&format!("{dir}/record.json")));
    assert!(started.note.contains("was stopped by the user"));
    let written = w.records.with(|r| r.get(&id).cloned());
    let record: Value = serde_json::from_str(written.as_deref().unwrap_or("{}")).unwrap();
    assert_eq!(record["sprout"]["status"], "stopped");
    // one flow, of a workflow and a digest and no more, the digest holding at least its status
    let flows = list_at(&record, "flows");
    assert_eq!(flows.len(), 1);
    let mut keys: Vec<&str> = flows[0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["digest", "workflow"]);
    assert_eq!(flows[0]["workflow"], "clarify");
    assert!(flows[0]["digest"].is_object());
    assert_eq!(flows[0]["digest"]["status"], "stopped");
    assert_eq!(
        record["known"],
        json!([{ "key": "scout-reads-npm", "lesson": "Scout reads npm.", "count": 2 }])
    );
    assert!(!written.unwrap().contains("001-text.md"));
    // two more sprouts both start: the retro holds no slot
    let a = w.inc.create(text_intake("tip jar")).await.unwrap();
    let b = w.inc.create(text_intake("tally")).await.unwrap();
    w.inc.idle().await;
    assert_eq!(w.now(&text_of(&a, "id"))["status"], "clarifying");
    assert_eq!(w.now(&text_of(&b, "id"))["status"], "clarifying");
}

#[tokio::test]
async fn a_retro_that_ends_well_commits_its_files_folds_its_advice_and_keeps_its_lessons() {
    let clock = Clock::at(1_000.0);
    let w = retro_world(&clock);
    let s = clarifying(&w).await;
    let id = text_of(&s, "id");
    w.inc.stop(&id).await.unwrap();
    w.inc.idle().await;
    clock.set(2_000.0);
    let after = finish(&w, &id).await;
    assert_eq!(after["status"], "stopped");
    assert_matches(
        &after["retro"],
        json!({
            "state": "done",
            "endedAt": 2_000,
            "advice": [{ "key": "clarify-asks-less", "lesson": "Clarify asked what the brief said." }],
        }),
    );
    assert_eq!(
        w.seeds.commits.get().last().unwrap().1,
        "retro: coin counter"
    );
    assert_eq!(
        w.advice.folds.get(),
        vec![Fold {
            advice: vec![Advice {
                key: "clarify-asks-less".into(),
                lesson: "Clarify asked what the brief said.".into(),
                file: Some("clarify".into()),
                edit: None,
            }],
            id: id.clone(),
            title: "coin counter".into(),
        }]
    );
    // the vault note and the sheet carry it
    let puts = w.notes.puts.get();
    assert!(puts.last().unwrap().text.contains(
        "## Retro\n\nAdvice:\n\n- clarify-asks-less: Clarify asked what the brief said."
    ));
    assert_eq!(w.inc.detail(&id).await.unwrap()["retro"], "# Retro");
}

#[tokio::test]
async fn a_retro_that_fails_stops_parks_at_its_gate_writes_bad_advice_or_is_refused_its_commit_fails_and_the_sprout_stays_as_it_was()
 {
    let clock = Clock::at(1_000.0);
    let done = || json!({ "status": "done" });
    // each case: the files the retro wrote, how its flow ended, a commit refused, and the reason
    type Case<'a> = (&'a [(&'a str, &'a str)], Value, Option<&'a str>, &'a str);
    let cases: Vec<Case<'_>> = vec![
        (
            &[],
            json!({ "status": "failed", "error": "the run failed" }),
            None,
            "the retro failed: the run failed",
        ),
        (
            &[],
            json!({ "status": "stopped" }),
            None,
            "the retro stopped",
        ),
        (
            &[(".canopy/retro.md", "# R")],
            done(),
            None,
            "the retro wrote no .canopy/advice.json",
        ),
        (
            &[(".canopy/retro.md", "# R"), (".canopy/advice.json", "{")],
            done(),
            None,
            "the retro wrote advice canopy cannot read: advice.json is not JSON",
        ),
        (
            RETRO_WROTE,
            done(),
            Some(".canopy is a symlink"),
            "could not take the retro in: .canopy is a symlink",
        ),
    ];
    for (files, patch, refused, reason) in cases {
        let w = retro_world(&clock);
        let s = parked(&w).await;
        let id = text_of(&s, "id");
        later(&clock, RETRO_PARK_WAIT);
        w.inc.tick();
        w.inc.idle().await;
        assert_eq!(w.now(&id)["retro"]["state"], "running");
        if let Some(refused) = refused {
            w.seeds.fail_commit.set(Some(refused.to_string()));
        }
        let after = finish_as(&w, &id, files, patch).await;
        assert_eq!(after["retro"]["state"], "failed");
        assert_eq!(after["retro"]["reason"], reason);
        assert_eq!(after["status"], "parked");
        assert_eq!(after["parked"], "clarify failed: the run failed");
        assert_eq!(w.advice.folds.get(), vec![]);
    }
    let w = retro_world(&clock);
    let s = parked(&w).await;
    let sid = text_of(&s, "id");
    later(&clock, RETRO_PARK_WAIT);
    w.inc.tick();
    w.inc.idle().await;
    let id = retro_flow_id(&w, &sid);
    w.flows.mv(
        &id,
        json!({ "status": "gated", "steps": [{ "name": "Retro", "status": "gated", "reason": "out of retries: advice 1: key" }] }),
    );
    w.inc.idle().await;
    assert_eq!(w.flows.flow(&id).unwrap()["status"], "stopped");
    assert_eq!(
        w.now(&sid)["retro"]["reason"],
        "the retro stopped at Retro: out of retries: advice 1: key"
    );
    assert_eq!(w.now(&sid)["status"], "parked");
    // a seed's failed run leaves its flow waiting at the step; a retro's ends there too, as failed
    let w2 = retro_world(&clock);
    let s2 = parked(&w2).await;
    let sid2 = text_of(&s2, "id");
    later(&clock, RETRO_PARK_WAIT);
    w2.inc.tick();
    w2.inc.idle().await;
    let id2 = retro_flow_id(&w2, &sid2);
    w2.flows.mv(
        &id2,
        json!({ "status": "gated", "parkedFor": "failed", "steps": [{ "name": "Retro", "status": "gated", "reason": "API Error: 529 overloaded" }] }),
    );
    w2.inc.idle().await;
    assert_eq!(w2.flows.flow(&id2).unwrap()["status"], "stopped");
    assert_matches(
        &w2.now(&sid2)["retro"],
        json!({ "state": "failed", "reason": "the retro failed: API Error: 529 overloaded" }),
    );
}

#[tokio::test]
async fn a_park_comes_due_a_day_on_with_no_flow_alive_behind_it_once_one_at_a_live_gate_never_does()
{
    let clock = Clock::at(1_000.0);
    let w = retro_world(&clock);
    let s = parked(&w).await;
    let id = text_of(&s, "id");
    assert_eq!(w.now(&id)["parkedAt"], 1_000);
    clock.set(1_000.0 + RETRO_PARK_WAIT - 1.0);
    w.inc.tick();
    w.inc.idle().await;
    assert!(w.now(&id).get("retro").is_none());
    clock.set(1_000.0 + RETRO_PARK_WAIT);
    w.inc.tick();
    w.inc.idle().await;
    assert_matches(
        &w.now(&id)["retro"],
        json!({ "for": "park", "state": "running" }),
    );
    let started = w.flows.started.get();
    assert!(
        started
            .last()
            .unwrap()
            .note
            .contains("has waited a day, parked: clarify failed: the run failed")
    );
    finish(&w, &id).await;
    later(&clock, RETRO_PARK_WAIT * 3.0);
    w.inc.tick();
    w.inc.idle().await;
    assert_eq!(retros_started(&w), 1);

    let g = retro_world(&clock);
    let t = clarifying(&g).await;
    let tid = text_of(&t, "id");
    g.flows.mv(
        &text_of(&t["flows"][0], "flowId"),
        json!({ "status": "gated", "steps": [{ "name": "Clarify", "status": "gated", "reason": "a check failed" }] }),
    );
    g.inc.idle().await;
    assert_eq!(g.now(&tid)["status"], "parked");
    later(&clock, RETRO_PARK_WAIT * 2.0);
    g.inc.tick();
    g.inc.idle().await;
    assert!(g.now(&tid).get("retro").is_none());
}

#[tokio::test]
async fn a_stop_right_after_a_park_retro_with_no_flow_run_since_gets_no_second_retro() {
    let clock = Clock::at(1_000.0);
    let w = retro_world(&clock);
    let s = parked(&w).await;
    let id = text_of(&s, "id");
    later(&clock, RETRO_PARK_WAIT);
    w.inc.tick();
    w.inc.idle().await;
    finish(&w, &id).await;
    w.inc.stop(&id).await.unwrap();
    w.inc.idle().await;
    assert_eq!(w.now(&id)["retro"]["for"], "park");
    assert_eq!(retros_started(&w), 1);
}

#[tokio::test]
async fn a_retro_parked_because_the_stage_runner_is_away_waits_for_it_and_goes_on_when_flows_resumes_it()
 {
    let clock = Clock::at(1_000.0);
    let w = retro_world(&clock);
    let s = parked(&w).await;
    let sid = text_of(&s, "id");
    later(&clock, RETRO_PARK_WAIT);
    w.inc.tick();
    w.inc.idle().await;
    let id = retro_flow_id(&w, &sid);
    w.flows.mv(
        &id,
        json!({ "status": "gated", "parkedFor": "stage", "steps": [{ "name": "Retro", "status": "gated", "reason": "the stage runner is not answering" }] }),
    );
    w.inc.idle().await;
    assert_eq!(w.flows.flow(&id).unwrap()["status"], "gated");
    assert_eq!(w.now(&sid)["retro"]["state"], "running");
    // the runner says hello and Flows runs the step again
    w.flows.mv(
        &id,
        json!({ "status": "working", "steps": [{ "name": "Retro", "status": "running" }] }),
    );
    w.inc.idle().await;
    let after = finish(&w, &sid).await;
    assert_eq!(after["retro"]["state"], "done");
}

#[tokio::test]
async fn a_retro_held_for_capacity_waits_for_the_reset_and_goes_on_when_the_governor_lets_its_flow_go_incubator_review_p2()
 {
    let clock = Clock::at(1_000.0);
    let w = retro_world(&clock);
    let s = parked(&w).await;
    let sid = text_of(&s, "id");
    later(&clock, RETRO_PARK_WAIT);
    w.inc.tick();
    w.inc.idle().await;
    let id = retro_flow_id(&w, &sid);
    // a limited run, or a start the governor held, parks the flow for capacity
    w.flows.mv(
        &id,
        json!({ "status": "gated", "parkedFor": "capacity", "steps": [{ "name": "Retro", "status": "gated", "reason": "waiting for capacity (resets 3pm)" }] }),
    );
    w.inc.idle().await;
    assert_eq!(w.flows.flow(&id).unwrap()["status"], "gated");
    assert_eq!(w.now(&sid)["retro"]["state"], "running");
    // a wait for capacity is no wait on a prompt: the backstop leaves it alone
    later(&clock, RETRO_WAIT_MAX * 4.0);
    w.inc.tick();
    w.inc.idle().await;
    assert_eq!(w.now(&sid)["retro"]["state"], "running");
    // what resumeCapacityParks does once the window resets: `parkedFor: undefined` is the key gone
    w.flows
        .flows
        .with(|m| del(m.get_mut(&id).unwrap(), "parkedFor"));
    w.flows.mv(
        &id,
        json!({ "status": "working", "steps": [{ "name": "Retro", "status": "running" }] }),
    );
    w.inc.idle().await;
    let after = finish(&w, &sid).await;
    assert_eq!(after["retro"]["state"], "done");
}

#[tokio::test]
async fn a_park_retro_s_commit_moves_the_accepted_build_with_it_so_a_resume_ships_rather_than_reading_the_seed_as_moved_incubator_review_p2()
 {
    let clock = Clock::at(1_000.0);
    let ship = FakeShip::new();
    let w = retro_world_with(&clock, |d, p| {
        d.ship = ship.dep();
        // the retro's commit is a new HEAD on the seed
        let (seeds, shipped) = (p.seeds.clone(), ship.clone());
        d.seeds = Arc::new(HookedSeeds {
            inner: p.seeds.clone(),
            on_commit: Box::new(move |message| {
                if message.starts_with("retro:") {
                    seeds.head.set("h2".to_string());
                    shipped.head.set("h2".to_string());
                }
            }),
        });
    });
    w.workflows.with(|m| {
        m.insert("scout".to_string(), scout_stage());
        m.insert("build-new".to_string(), build_stage());
    });
    let s = clarifying(&w).await;
    let id = text_of(&s, "id");
    end_done(&w, &id, &[(".canopy/questions.json", "[]")]).await;
    end_done(&w, &id, &[(".canopy/pick.json", PICK)]).await;
    ship.fail_deploy
        .set(Some("vercel deploy: Build failed".to_string()));
    let parked_at_ship = end_done(&w, &id, &[(".canopy/smoke.md", "status: 200")]).await;
    assert_eq!(
        parked_at_ship["parked"],
        "deploy: vercel deploy: Build failed"
    );
    assert_eq!(parked_at_ship["builtHead"], "h1");
    later(&clock, RETRO_PARK_WAIT);
    w.inc.tick();
    w.inc.idle().await;
    let looked = finish(&w, &id).await;
    assert_eq!(looked["retro"]["state"], "done");
    assert_eq!(looked["builtHead"], "h2");
    ship.fail_deploy.set(None);
    w.inc.resume(&id, "retry").await.unwrap();
    w.inc.idle().await;
    assert!(w.now(&id).get("parked").is_none());
    assert_eq!(w.now(&id)["status"], "live");
}

#[tokio::test]
async fn a_park_retro_on_a_seed_that_had_moved_already_leaves_the_accepted_build_where_it_was() {
    let clock = Clock::at(1_000.0);
    let ship = FakeShip::new();
    let w = retro_world_with(&clock, |d, p| {
        d.ship = ship.dep();
        let seeds = p.seeds.clone();
        d.seeds = Arc::new(HookedSeeds {
            inner: p.seeds.clone(),
            on_commit: Box::new(move |message| {
                if message.starts_with("retro:") {
                    seeds.head.set("h3".to_string());
                }
            }),
        });
    });
    w.workflows.with(|m| {
        m.insert("scout".to_string(), scout_stage());
        m.insert("build-new".to_string(), build_stage());
    });
    let s = clarifying(&w).await;
    let id = text_of(&s, "id");
    end_done(&w, &id, &[(".canopy/questions.json", "[]")]).await;
    end_done(&w, &id, &[(".canopy/pick.json", PICK)]).await;
    ship.fail_deploy
        .set(Some("vercel deploy: Build failed".to_string()));
    end_done(&w, &id, &[(".canopy/smoke.md", "status: 200")]).await;
    // something else committed on the seed after the accept
    w.seeds.head.set("h2".to_string());
    later(&clock, RETRO_PARK_WAIT);
    w.inc.tick();
    w.inc.idle().await;
    assert_eq!(finish(&w, &id).await["builtHead"], "h1");
}

#[tokio::test]
async fn one_retro_runs_at_a_time_the_next_starts_when_it_ends() {
    let clock = Clock::at(1_000.0);
    let w = retro_world(&clock);
    let a = text_of(&clarifying(&w).await, "id");
    let b = text_of(&clarifying(&w).await, "id");
    w.inc.stop(&a).await.unwrap();
    w.inc.stop(&b).await.unwrap();
    w.inc.idle().await;
    assert_eq!(w.now(&a)["retro"]["state"], "running");
    assert_eq!(w.now(&b)["retro"]["state"], "due");
    finish(&w, &a).await;
    assert_eq!(w.now(&b)["retro"]["state"], "running");
}

#[tokio::test]
async fn no_retro_starts_while_stages_wait_under_autostart_off_or_after_detach() {
    let clock = Clock::at(1_000.0);
    let why: Arc<Held<Option<String>>> = Arc::new(Held::new(Some(
        "the stage runner is not answering".to_string(),
    )));
    let asked = why.clone();
    let w = retro_world_with(&clock, |d, _| {
        d.isolation = Some(Arc::new(move || asked.get()))
    });
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    w.inc.stop(&id).await.unwrap();
    w.inc.idle().await;
    assert_eq!(w.now(&id)["retro"]["state"], "due");
    why.set(None);
    w.inc.tick();
    w.inc.idle().await;
    assert_eq!(w.now(&id)["retro"]["state"], "running");

    let off = retro_world_with(&clock, |d, _| d.autostart = false);
    let t = off.inc.create(text_intake("x")).await.unwrap();
    let tid = text_of(&t, "id");
    off.inc.stop(&tid).await.unwrap();
    off.inc.idle().await;
    assert_eq!(off.now(&tid)["retro"]["state"], "due");
    assert_eq!(off.flows.started.get().len(), 0);

    let d = retro_world(&clock);
    let u = text_of(&clarifying(&d).await, "id");
    d.inc.detach();
    d.inc.stop(&u).await.unwrap();
    d.inc.idle().await;
    assert_eq!(retros_started(&d), 0);
}

#[tokio::test]
async fn a_sprout_resumed_while_its_park_retro_runs_stops_the_retro_and_goes_on_at_once() {
    let clock = Clock::at(1_000.0);
    let w = retro_world(&clock);
    let s = parked(&w).await;
    let sid = text_of(&s, "id");
    later(&clock, RETRO_PARK_WAIT);
    w.inc.tick();
    w.inc.idle().await;
    let id = retro_flow_id(&w, &sid);
    w.inc.resume(&sid, "retry").await.unwrap();
    w.inc.idle().await;
    assert_eq!(w.flows.flow(&id).unwrap()["status"], "stopped");
    assert!(w.now(&sid).get("retro").is_none());
    assert_eq!(w.now(&sid)["status"], "clarifying");
    assert_eq!(started_names(&w), ["clarify", "retro", "clarify"]);
}

#[tokio::test]
async fn a_retro_runs_unattended_its_workflow_denies_every_prompt_with_a_message_to_finish_within_its_tools()
 {
    let clock = Clock::at(1_000.0);
    let w = retro_world(&clock);
    let s = clarifying(&w).await;
    let id = text_of(&s, "id");
    w.inc.stop(&id).await.unwrap();
    w.inc.idle().await;
    let started = w.flows.started.get();
    assert_eq!(
        started.last().unwrap().workflow["unattended"],
        RETRO_UNATTENDED
    );
    assert!(RETRO_UNATTENDED.contains("Finish"));
    // the incubator's other stages are attended: clarify asks its questions
    assert!(started[0].workflow.get("unattended").is_none());
}

#[tokio::test]
async fn a_retro_left_waiting_on_a_prompt_past_the_cap_fails_and_the_next_one_starts() {
    let clock = Clock::at(1_000.0);
    let w = retro_world(&clock);
    let a = text_of(&clarifying(&w).await, "id");
    let b = text_of(&clarifying(&w).await, "id");
    w.inc.stop(&a).await.unwrap();
    w.inc.stop(&b).await.unwrap();
    w.inc.idle().await;
    let id = retro_flow_id(&w, &a);
    w.flows.mv(&id, json!({ "status": "waiting" }));
    w.inc.idle().await;
    later(&clock, RETRO_WAIT_MAX - 1.0);
    w.inc.tick();
    w.inc.idle().await;
    assert_eq!(w.now(&a)["retro"]["state"], "running");
    // back to work and waiting again: the clock starts over
    w.flows.mv(&id, json!({ "status": "working" }));
    w.inc.idle().await;
    w.flows.mv(&id, json!({ "status": "waiting" }));
    w.inc.idle().await;
    later(&clock, RETRO_WAIT_MAX - 1.0);
    w.inc.tick();
    w.inc.idle().await;
    assert_eq!(w.now(&a)["retro"]["state"], "running");
    later(&clock, 1.0);
    w.inc.tick();
    w.inc.idle().await;
    assert_matches(
        &w.now(&a)["retro"],
        json!({ "state": "failed", "reason": "the retro waited 15 minutes on a prompt no one answers" }),
    );
    assert_eq!(w.flows.flow(&id).unwrap()["status"], "stopped");
    assert_eq!(w.now(&a)["status"], "stopped");
    assert_eq!(w.now(&b)["retro"]["state"], "running");
}

#[tokio::test]
async fn a_park_retro_still_due_when_the_sprout_goes_on_is_dropped_one_due_when_it_is_stopped_looks_back_on_the_end()
 {
    let clock = Clock::at(1_000.0);
    let why: Arc<Held<Option<String>>> = Arc::default();
    let asked = why.clone();
    let w = retro_world_with(&clock, |d, _| {
        d.isolation = Some(Arc::new(move || asked.get()))
    });
    let s = parked(&w).await;
    let id = text_of(&s, "id");
    why.set(Some("away".to_string()));
    later(&clock, RETRO_PARK_WAIT);
    w.inc.tick();
    w.inc.idle().await;
    assert_eq!(w.now(&id)["retro"]["state"], "due");
    w.inc.stop(&id).await.unwrap();
    w.inc.idle().await;
    assert_matches(
        &w.now(&id)["retro"],
        json!({ "for": "end", "state": "due" }),
    );
}

#[tokio::test]
async fn a_restart_follows_a_running_retro_s_flow_runs_a_lost_one_again_and_fails_the_third_cut_short()
 {
    let clock = Clock::at(1_000.0);
    let w = retro_world(&clock);
    let s = clarifying(&w).await;
    let id = text_of(&s, "id");
    w.inc.stop(&id).await.unwrap();
    w.inc.idle().await;
    // its flow came back: followed, and its end taken in
    let next = next_world(clock.dep());
    next.store.records.share(&w.store.records);
    next.seeds.files.share(&w.seeds.files);
    next.flows.flows.share(&w.flows.flows);
    know_seeds(&next, &w);
    next.inc.restore().await;
    let after = finish(&next, &id).await;
    assert_eq!(after["retro"]["state"], "done");

    // its flow is gone: due again, and started
    let w2 = retro_world(&clock);
    let s2 = clarifying(&w2).await;
    let id2 = text_of(&s2, "id");
    w2.inc.stop(&id2).await.unwrap();
    w2.inc.idle().await;
    let lost = next_world(clock.dep());
    lost.store.records.share(&w2.store.records);
    lost.seeds.files.share(&w2.seeds.files);
    know_seeds(&lost, &w2);
    lost.inc.restore().await;
    lost.inc.idle().await;
    assert_matches(
        &lost.now(&id2)["retro"],
        json!({ "state": "running", "tries": 2 }),
    );

    // a third start cut short fails
    w2.store.records.with(|r| {
        let rec = r.get_mut(&id2).expect("no record");
        assert!(
            rec.get("retro").is_some_and(Value::is_object),
            "no retro on record"
        );
        set(&mut rec["retro"], "state", "running");
        set(&mut rec["retro"], "tries", 3);
    });
    let third = next_world(clock.dep());
    third.store.records.share(&w2.store.records);
    third.inc.restore().await;
    third.inc.idle().await;
    assert_matches(
        &third.now(&id2)["retro"],
        json!({ "state": "failed", "reason": "the retro was cut short 3 times" }),
    );
    assert_eq!(third.now(&id2)["status"], "stopped");
}

#[tokio::test]
async fn records_from_before_phase_5_bring_no_retro_at_the_first_start() {
    let clock = Clock::at(1_000.0);
    let w = retro_world(&clock);
    let s = parked(&w).await;
    let id = text_of(&s, "id");
    w.store
        .records
        .with(|r| del(r.get_mut(&id).expect("no record"), "parkedAt"));
    let base = clock.clone();
    let old = next_world(Arc::new(move || base.get() + RETRO_PARK_WAIT * 10.0));
    old.store.records.share(&w.store.records);
    old.seeds.files.share(&w.seeds.files);
    know_seeds(&old, &w);
    old.inc.restore().await;
    old.inc.tick();
    old.inc.idle().await;
    assert!(old.now(&id).get("retro").is_none());
}

#[tokio::test]
async fn a_dismiss_while_the_retro_s_record_is_being_written_removes_the_record_once_it_lands_and_starts_no_retro()
 {
    let clock = Clock::at(1_000.0);
    let held = Arc::new(tokio::sync::Notify::new());
    let writing = Arc::new(AtomicBool::new(false));
    let forgot: Arc<Held<Vec<String>>> = Arc::default();
    let share = SlowShare {
        held: held.clone(),
        writing: writing.clone(),
        forgot: forgot.clone(),
    };
    let w = retro_world_with(&clock, |d, _| d.share = Arc::new(share));
    let s = clarifying(&w).await;
    let id = text_of(&s, "id");
    w.inc.stop(&id).await.unwrap();
    for _ in 0..100 {
        if writing.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
    assert!(writing.load(Ordering::SeqCst));
    w.inc.dismiss(&id).await.unwrap();
    assert_eq!(forgot.get(), vec![id.clone()]);
    held.notify_one();
    w.inc.idle().await;
    // the record written after the dismiss's forget is forgotten again
    assert_eq!(forgot.get(), vec![id.clone(), id.clone()]);
    assert_eq!(retros_started(&w), 0);
}

#[tokio::test]
async fn dismiss_stops_a_running_retro() {
    let clock = Clock::at(1_000.0);
    let w = retro_world(&clock);
    let s = clarifying(&w).await;
    let sid = text_of(&s, "id");
    w.inc.stop(&sid).await.unwrap();
    w.inc.idle().await;
    let id = retro_flow_id(&w, &sid);
    w.inc.dismiss(&sid).await.unwrap();
    assert_eq!(w.flows.flow(&id).unwrap()["status"], "stopped");
}

#[tokio::test]
async fn each_flow_s_digest_is_kept_when_it_ends_and_the_parks_too_at_most_twenty() {
    let clock = Clock::at(1_000.0);
    let w = retro_world(&clock);
    let s = parked(&w).await;
    let id = text_of(&s, "id");
    assert_matches(
        &w.now(&id)["flows"][0]["digest"],
        json!({ "status": "failed", "error": "the run failed" }),
    );
    assert_eq!(
        w.now(&id)["parks"],
        json!([{ "at": 1_000, "reason": "clarify failed: the run failed" }])
    );
    for i in 0..25 {
        w.inc.resume(&id, "retry").await.unwrap();
        w.inc.idle().await;
        let s = w.now(&id);
        let flow = last_flow(&s)
            .map(|f| text_of(f.1, "flowId"))
            .unwrap_or_default();
        w.flows.mv(
            &flow,
            json!({ "status": "failed", "error": format!("try {i}") }),
        );
        w.inc.idle().await;
    }
    let parks = list_at(&w.now(&id), "parks").to_vec();
    assert_eq!(parks.len(), 20);
    assert_eq!(parks.last().unwrap()["reason"], "clarify failed: try 24");
}
