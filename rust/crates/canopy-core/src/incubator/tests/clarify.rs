//! `describe("clarify's outcome")`, `describe("the queue")` and `describe("a stage that does not start")`

use super::*;
use crate::pathx::js_len;
use crate::sprout::holds_slot;

/// `clarifying()`: a sprout taken in with a link, its clarify under way
async fn clarifying(w: &World, text: &str) -> Value {
    let made = Intake {
        urls: vec!["https://example.com/coins".into()],
        ..text_intake(text)
    };
    let s = w.inc.create(made).await.unwrap();
    w.inc.idle().await;
    w.now(&text_of(&s, "id"))
}

/// `finish()`: clarify's files written, its flow done, and the sprout once all has settled
async fn finish(w: &World, s: &Value, files: &[(&str, &str)]) -> Value {
    for (rel, text) in files {
        w.seeds.put(&text_of(s, "seedPath"), rel, text);
    }
    let flow_id = flow_at(s, -1);
    w.flows.mv(
        &flow_id,
        json!({ "status": "done", "spent": { "runs": 1, "workMs": 60_000 } }),
    );
    w.inc.idle().await;
    w.now(&text_of(s, "id"))
}

/// `s.flows[at]?.flowId ?? ""`, the last one for -1
fn flow_at(s: &Value, at: i64) -> String {
    let flows = list_at(s, "flows");
    let entry = if at < 0 {
        flows.last()
    } else {
        flows.get(at as usize)
    };
    entry.map(|e| text_of(e, "flowId")).unwrap_or_default()
}

/// `now(w, id).parks?.at(-1)`
fn last_park(w: &World, id: &str) -> Value {
    list_at(&w.now(id), "parks")
        .last()
        .cloned()
        .unwrap_or(Value::Null)
}

/// a flow's one step, gated with this reason
fn gated(reason: &str) -> Value {
    json!([{ "name": "Clarify", "status": "gated", "reason": reason }])
}

/// `failHint`: a word on a login that ran out, and on nothing else
fn login_hint(d: &mut IncubatorDeps) {
    d.fail_hint = Some(Arc::new(|error: &str| {
        error
            .contains("authenticate")
            .then(|| "log the stages in again".to_string())
    }));
}

#[tokio::test]
async fn questions_wait_in_the_record_hold_no_slot_and_the_title_and_summaries_come_back() {
    let w = world();
    let s = clarifying(&w, "coin counter").await;
    let index = w
        .seeds
        .file(&text_of(&s, "seedPath"), ".canopy/inputs.md")
        .unwrap_or_default();
    let questions =
        json!([{ "question": "Who counts?", "options": ["staff", "owner"] }]).to_string();
    let summarized = index.replacen(
        "002-link.url: not summarized yet",
        "002-link.url: a page about coin counters",
        1,
    );
    let after = finish(
        &w,
        &s,
        &[
            (".canopy/questions.json", questions.as_str()),
            (".canopy/brief.md", "# Coin counter\n\nCounts coins."),
            (".canopy/intent.md", "## What the user said\n\nCount coins."),
            (".canopy/inputs.md", summarized.as_str()),
        ],
    )
    .await;
    assert_eq!(after["status"], "clarifying");
    assert_eq!(after["clarified"], true);
    let asked: Vec<Value> = list_at(&after, "questions")
        .iter()
        .map(|q| q["question"].clone())
        .collect();
    assert_eq!(json!(asked), json!(["Who counts?"]));
    assert_eq!(after["questionsAt"], 1_000);
    assert_eq!(after["title"], "Coin counter");
    assert_eq!(after["inputs"][1]["summary"], "a page about coin counters");
    assert_eq!(after["flows"][0]["outcome"], "done");
    assert_eq!(after["spent"], json!({ "runs": 1, "workMs": 60_000 }));
    assert_eq!(w.seeds.messages().last().unwrap(), "clarify: Coin counter");
    // the slot is free: a second and a third sprout both start
    w.inc.create(text_intake("two")).await.unwrap();
    w.inc.create(text_intake("three")).await.unwrap();
    w.inc.idle().await;
    assert_eq!(w.flows.started.get().len(), 3);
}

#[tokio::test]
async fn no_questions_goes_on_to_research_which_parks_while_scout_is_not_installed() {
    let w = world();
    let s = clarifying(&w, "coin counter").await;
    let after = finish(&w, &s, &[(".canopy/questions.json", "[]")]).await;
    assert_eq!(after["status"], "parked");
    assert_eq!(after["parked"], "the scout workflow is not installed");
}

#[tokio::test]
async fn with_scout_installed_research_starts() {
    let w = world();
    w.workflows.with(|m| m.insert("scout".into(), scout_wf()));
    let s = clarifying(&w, "coin counter").await;
    let after = finish(&w, &s, &[(".canopy/questions.json", "[]")]).await;
    assert_eq!(after["status"], "researching");
    let started = w.flows.started.get();
    let names: Vec<Value> = started.iter().map(|r| r.workflow["name"].clone()).collect();
    assert_eq!(json!(names), json!(["clarify", "scout"]));
    // only clarify reads the raw inputs; scout reads the workspace manifest instead
    let tools = list_at(&started[1].workflow["steps"][0], "tools");
    assert!(tools.contains(&json!("Edit")));
    assert!(
        !tools
            .iter()
            .any(|x| x.as_str().is_some_and(|x| x.contains("inputs")))
    );
}

#[tokio::test]
async fn a_questions_json_canopy_cannot_read_parks_the_sprout() {
    let w = world();
    let s = clarifying(&w, "coin counter").await;
    let after = finish(&w, &s, &[(".canopy/questions.json", "{nope")]).await;
    assert_eq!(after["status"], "parked");
    assert_eq!(
        after["parked"],
        "clarify wrote a questions.json canopy cannot read: questions.json is not JSON"
    );
}

#[tokio::test]
async fn a_gate_parks_the_sprout_with_its_reason_and_running_again_unparks_it() {
    let w = world();
    let s = clarifying(&w, "coin counter").await;
    let sid = text_of(&s, "id");
    let id = flow_at(&s, 0);
    w.flows.mv(
        &id,
        json!({ "status": "gated", "steps": gated("budget spent: 2 runs") }),
    );
    w.inc.idle().await;
    assert_eq!(w.now(&sid)["status"], "parked");
    assert_eq!(
        w.now(&sid)["parked"],
        "clarify waits after Clarify: budget spent: 2 runs"
    );
    w.flows.mv(&id, json!({ "status": "working" }));
    w.inc.idle().await;
    assert_eq!(w.now(&sid)["status"], "clarifying");
    assert!(w.now(&sid).get("parked").is_none());
}

#[tokio::test]
async fn a_flow_parked_for_the_stage_runner_and_resumed_on_its_own_unparks_its_sprout() {
    let w = world();
    let s = clarifying(&w, "coin counter").await;
    let sid = text_of(&s, "id");
    let id = flow_at(&s, 0);
    let patch = json!({ "status": "gated", "parkedFor": "stage", "steps": gated("the stage runner is not answering") });
    w.flows.mv(&id, patch);
    w.inc.idle().await;
    assert_eq!(
        w.now(&sid)["parked"],
        "clarify waits after Clarify: the stage runner is not answering"
    );
    // what resumeStageParks does on the next good hello
    w.flows.mv(
        &id,
        json!({ "status": "working", "steps": [{ "name": "Clarify", "status": "running" }] }),
    );
    w.inc.idle().await;
    assert_eq!(w.now(&sid)["status"], "clarifying");
    assert!(w.now(&sid).get("parked").is_none());
}

#[tokio::test]
async fn a_flow_that_fails_parks_the_sprout_a_broadcast_that_changes_nothing_does_nothing() {
    let w = world();
    let s = clarifying(&w, "coin counter").await;
    let sid = text_of(&s, "id");
    let id = flow_at(&s, 0);
    let before = w.changes.get().len();
    w.flows.mv(&id, json!({ "status": "working" }));
    w.inc.idle().await;
    assert_eq!(w.changes.get().len(), before);
    w.flows.mv(
        &id,
        json!({ "status": "failed", "error": "the repo is not in the scan any more" }),
    );
    w.inc.idle().await;
    assert_eq!(
        w.now(&sid)["parked"],
        "clarify failed: the repo is not in the scan any more"
    );
}

#[tokio::test]
async fn a_failed_stage_s_park_carries_what_to_do_after_the_error_when_the_backend_has_a_word_on_it()
 {
    let w = world_with(|d, _| login_hint(d));
    let a = clarifying(&w, "coin counter").await;
    w.flows.mv(
        &flow_at(&a, 0),
        json!({ "status": "failed", "error": "Failed to authenticate: OAuth session expired" }),
    );
    w.inc.idle().await;
    assert_eq!(
        w.now(&text_of(&a, "id"))["parked"],
        "clarify failed: Failed to authenticate: OAuth session expired. log the stages in again"
    );
    let b = clarifying(&w, "coin counter").await;
    w.flows.mv(
        &flow_at(&b, 0),
        json!({ "status": "failed", "error": "boom" }),
    );
    w.inc.idle().await;
    assert_eq!(w.now(&text_of(&b, "id"))["parked"], "clarify failed: boom");
}

#[tokio::test]
async fn a_flow_parked_at_a_step_whose_run_failed_the_park_names_the_step_the_error_and_what_a_resume_does_incubator_review_p1()
 {
    let w = world_with(|d, _| login_hint(d));
    let a = clarifying(&w, "coin counter").await;
    let aid = text_of(&a, "id");
    let id = flow_at(&a, 0);
    let patch = json!({ "status": "gated", "parkedFor": "failed", "steps": gated("API Error: 529 overloaded.") });
    w.flows.mv(&id, patch);
    w.inc.idle().await;
    assert_eq!(w.now(&aid)["status"], "parked");
    assert_eq!(
        w.now(&aid)["parked"],
        "clarify's Clarify step failed: Anthropic's API was overloaded. A resume runs that step again, and the steps before it stand"
    );
    // the harness's own words stay on the park's record, behind the plain line
    assert_eq!(last_park(&w, &aid)["detail"], "API Error: 529 overloaded.");
    // the stage's flow is alive behind the park: nothing is recorded as its outcome, and the slot stays taken
    assert!(w.now(&aid)["flows"][0].get("outcome").is_none());
    let flow = w.flows.flow(&id);
    assert!(holds_slot(
        &w.now(&aid),
        flow.as_ref().and_then(|f| str_at(f, "status"))
    ));
    // a resume goes to that flow, which runs the step again; no second flow starts
    w.inc.resume(&aid, "retry").await.unwrap();
    w.inc.idle().await;
    assert_eq!(
        w.flows.resumed.get(),
        vec![(id.clone(), "retry".to_string())]
    );
    assert_eq!(w.flows.started.get().len(), 1);
    assert_eq!(w.now(&aid)["status"], "clarifying");
    assert!(w.now(&aid).get("parked").is_none());

    let b = clarifying(&w, "second idea").await;
    let bid = text_of(&b, "id");
    let patch = json!({
        "status": "gated",
        "parkedFor": "failed",
        "steps": gated("Failed to authenticate: OAuth session expired"),
    });
    w.flows.mv(&flow_at(&b, 0), patch);
    w.inc.idle().await;
    assert_eq!(
        w.now(&bid)["parked"],
        "clarify's Clarify step failed: Failed to authenticate: OAuth session expired. log the stages in again. A resume runs that step again, and the steps before it stand"
    );
    // words canopy has no plainer form of are the line; nothing waits behind them
    assert!(last_park(&w, &bid).get("detail").is_none());
}

#[tokio::test]
async fn a_failed_run_s_park_says_the_harness_s_error_plainly_its_raw_words_behind_it_incubator_review_p2()
 {
    let w = world();
    let a = clarifying(&w, "coin counter").await;
    let aid = text_of(&a, "id");
    let raw =
        "Claude Code exited (code 137) without a result: Killed\nstack line one\nstack line two";
    w.flows
        .mv(&flow_at(&a, 0), json!({ "status": "failed", "error": raw }));
    w.inc.idle().await;
    assert_eq!(
        w.now(&aid)["parked"],
        "clarify failed: Claude Code was killed before it finished"
    );
    let park = last_park(&w, &aid);
    assert_eq!(
        park["reason"],
        "clarify failed: Claude Code was killed before it finished"
    );
    assert_eq!(park["detail"], raw);
    // a long error canopy has no plainer form of keeps its first line on the park, the rest behind it
    let b = clarifying(&w, "second idea").await;
    let bid = text_of(&b, "id");
    let long = format!("{}\nmore of it", "something unexpected ".repeat(20));
    w.flows.mv(
        &flow_at(&b, 0),
        json!({ "status": "gated", "parkedFor": "failed", "steps": gated(&long) }),
    );
    w.inc.idle().await;
    let line = text_of(&w.now(&bid), "parked");
    assert!(line.starts_with("clarify's Clarify step failed: something unexpected"));
    assert!(!line.contains("more of it"));
    assert!(line.ends_with("A resume runs that step again, and the steps before it stand"));
    assert_eq!(last_park(&w, &bid)["detail"], long.trim());
}

#[tokio::test]
async fn a_check_out_of_retries_parks_with_the_end_of_its_output_on_the_park_s_record_secrets_taken_out_incubator_review_p2()
 {
    let w = world();
    let a = clarifying(&w, "coin counter").await;
    let aid = text_of(&a, "id");
    let output = format!(
        "{}push to https://eric:ghp_SECRET@github.com/eric/app\nFAIL src/a.test.ts",
        "ok line\n".repeat(400)
    );
    let patch = json!({
        "status": "gated",
        "steps": [{
            "name": "Clarify",
            "status": "gated",
            "reason": "check failed with exit 1",
            "check": { "command": "bun test", "exit": 1, "output": output },
        }],
    });
    w.flows.mv(&flow_at(&a, 0), patch);
    w.inc.idle().await;
    assert_eq!(
        w.now(&aid)["parked"],
        "clarify waits after Clarify: check failed with exit 1"
    );
    let detail = text_of(&last_park(&w, &aid), "detail");
    assert!(detail.ends_with("FAIL src/a.test.ts"));
    assert!(js_len(&detail) < js_len(&output));
    assert!(!detail.contains("ghp_SECRET"));
    // a gate with no failed check behind it has nothing to add
    let b = clarifying(&w, "second idea").await;
    w.flows.mv(
        &flow_at(&b, 0),
        json!({ "status": "gated", "steps": gated("budget spent: 2 runs") }),
    );
    w.inc.idle().await;
    assert!(last_park(&w, &text_of(&b, "id")).get("detail").is_none());
}

#[tokio::test]
async fn a_commit_the_seed_refuses_parks_the_sprout_and_asks_nothing() {
    let w = world();
    let s = clarifying(&w, "coin counter").await;
    w.seeds
        .fail_commit
        .set(Some(".canopy/brief.md is a symlink".into()));
    let questions = json!([{ "question": "Who counts?" }]).to_string();
    let after = finish(&w, &s, &[(".canopy/questions.json", questions.as_str())]).await;
    assert_eq!(after["status"], "parked");
    assert_eq!(
        after["parked"],
        "could not commit clarify's files: .canopy/brief.md is a symlink"
    );
    assert!(after.get("questions").is_none());
    assert_eq!(after["clarified"], false);
}

#[tokio::test]
async fn a_questions_json_the_seed_refuses_to_read_parks_the_sprout() {
    let w = world();
    let s = clarifying(&w, "coin counter").await;
    w.seeds
        .fail_read
        .with(|f| f.insert(".canopy/questions.json".into()));
    let after = finish(&w, &s, &[]).await;
    assert_eq!(after["status"], "parked");
    assert_eq!(
        after["parked"],
        "could not read what clarify wrote: .canopy/questions.json is a symlink"
    );
}

#[tokio::test]
async fn an_intent_md_the_seed_refuses_to_read_leaves_it_out_of_the_vault_note_which_is_still_written()
 {
    let w = world();
    let s = clarifying(&w, "coin counter").await;
    w.seeds
        .fail_read
        .with(|f| f.insert(".canopy/intent.md".into()));
    let before = w.notes.puts.get().len();
    let files = [
        (".canopy/questions.json", "[]"),
        (".canopy/intent.md", "the planted secret"),
    ];
    let after = finish(&w, &s, &files).await;
    assert_eq!(after["status"], "parked");
    let puts = w.notes.puts.get();
    assert!(puts.len() > before);
    assert!(!puts.iter().any(|p| p.text.contains("the planted secret")));
}

/* ---------- the queue ---------- */

#[tokio::test]
async fn two_run_at_once_the_third_waits_its_turn_and_starts_when_one_parks() {
    let w = world();
    let a = w.inc.create(text_intake("one")).await.unwrap();
    w.inc.create(text_intake("two")).await.unwrap();
    let c = w.inc.create(text_intake("three")).await.unwrap();
    let (aid, cid) = (text_of(&a, "id"), text_of(&c, "id"));
    w.inc.idle().await;
    assert_eq!(w.flows.started.get().len(), 2);
    assert_eq!(w.now(&cid)["status"], "queued");
    w.flows.mv(
        &flow_at(&w.now(&aid), 0),
        json!({ "status": "failed", "error": "x" }),
    );
    w.inc.idle().await;
    assert_eq!(w.flows.started.get().len(), 3);
    assert_eq!(w.now(&cid)["status"], "clarifying");
}

#[tokio::test]
async fn a_sprout_parked_at_a_gate_keeps_its_slot_so_resuming_it_never_makes_three() {
    let w = world();
    let a = w.inc.create(text_intake("one")).await.unwrap();
    let b = w.inc.create(text_intake("two")).await.unwrap();
    let c = w.inc.create(text_intake("three")).await.unwrap();
    let (aid, bid, cid) = (text_of(&a, "id"), text_of(&b, "id"), text_of(&c, "id"));
    w.inc.idle().await;
    let flow_a = flow_at(&w.now(&aid), 0);
    w.flows.mv(
        &flow_a,
        json!({ "status": "gated", "steps": gated("budget spent: 2 runs") }),
    );
    w.inc.idle().await;
    assert_eq!(w.now(&aid)["status"], "parked");
    assert_eq!(w.now(&cid)["status"], "queued");
    assert_eq!(w.flows.started.get().len(), 2);
    w.flows.resume(&flow_a, "continue").unwrap();
    w.inc.idle().await;
    let running: Vec<&String> = [&aid, &bid, &cid]
        .into_iter()
        .filter(|id| w.now(id)["status"] == "clarifying")
        .collect();
    assert_eq!(running, vec![&aid, &bid]);
    assert_eq!(w.now(&cid)["status"], "queued");
    // a gated flow that is stopped frees the slot
    w.flows.mv(
        &flow_a,
        json!({ "status": "gated", "steps": gated("again") }),
    );
    w.inc.idle().await;
    w.flows.stop(&flow_a).unwrap();
    w.inc.idle().await;
    assert_eq!(w.now(&aid)["parked"], "clarify stopped");
    assert_eq!(w.now(&cid)["status"], "clarifying");
}

/* ---------- a stage that does not start ---------- */

#[tokio::test]
async fn a_flow_already_failed_when_start_returns_parks_the_sprout_and_frees_its_slot() {
    let w = world();
    w.flows.start_as.set(Some(
        json!({ "status": "failed", "error": "claude is not installed on mini" }),
    ));
    let a = w.inc.create(text_intake("one")).await.unwrap();
    let aid = text_of(&a, "id");
    w.inc.idle().await;
    assert_eq!(w.now(&aid)["status"], "parked");
    assert_eq!(
        w.now(&aid)["parked"],
        "clarify failed: claude is not installed on mini"
    );
    assert_eq!(w.now(&aid)["flows"][0]["outcome"], "failed");
    w.flows.start_as.set(None);
    let b = w.inc.create(text_intake("two")).await.unwrap();
    let c = w.inc.create(text_intake("three")).await.unwrap();
    w.inc.idle().await;
    assert_eq!(w.now(&text_of(&b, "id"))["status"], "clarifying");
    assert_eq!(w.now(&text_of(&c, "id"))["status"], "clarifying");
}

#[tokio::test]
async fn a_workflow_lookup_that_throws_parks_the_sprout_and_frees_its_slot() {
    let broken = Arc::new(AtomicBool::new(true));
    let fails = broken.clone();
    let w = world_with(|d, _| {
        d.workflow = Arc::new(move |_| {
            after(if fails.load(Ordering::SeqCst) {
                Err("the workflows folder cannot be read".to_string())
            } else {
                Ok(Some(clarify_wf()))
            })
        });
    });
    let a = w.inc.create(text_intake("one")).await.unwrap();
    let aid = text_of(&a, "id");
    w.inc.idle().await;
    assert_eq!(w.now(&aid)["status"], "parked");
    assert_eq!(
        w.now(&aid)["parked"],
        "clarify did not start: the workflows folder cannot be read"
    );
    broken.store(false, Ordering::SeqCst);
    let b = w.inc.create(text_intake("two")).await.unwrap();
    let c = w.inc.create(text_intake("three")).await.unwrap();
    w.inc.idle().await;
    assert_eq!(w.now(&text_of(&b, "id"))["status"], "clarifying");
    assert_eq!(w.now(&text_of(&c, "id"))["status"], "clarifying");
}
