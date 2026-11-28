//! `src/server/work.test.ts`, case by case.

use super::*;
use canopy_core::work::{BranchFact, NOTE_CHARS, NOTES_MAX};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

const IDS: [&str; 3] = ["w-testaaaa", "w-testbbbb", "w-testcccc"];

struct Hub {
    h: Arc<WorkHub>,
    events: Arc<Mutex<Vec<Value>>>,
    facts: Arc<Mutex<HashMap<String, WorkFacts>>>,
    dir: String,
    _root: Option<tempfile::TempDir>,
}

fn hub_at(dir: Option<String>, read: Option<ReadFn>, write: Option<WriteFn>) -> Hub {
    let (root, dir) = match dir {
        Some(d) => (None, d),
        None => {
            let t = tempfile::tempdir().unwrap();
            let d = t.path().join("w").to_string_lossy().into_owned();
            (Some(t), d)
        }
    };
    let events: Arc<Mutex<Vec<Value>>> = Arc::default();
    let facts: Arc<Mutex<HashMap<String, WorkFacts>>> = Arc::default();
    let (e, f) = (events.clone(), facts.clone());
    let ids = Arc::new(AtomicUsize::new(0));
    let clock = Arc::new(AtomicUsize::new(1000));
    let h = WorkHub::new(WorkDeps {
        run_item: None,
        broadcast: Arc::new(move |v| e.lock().unwrap().push(v)),
        facts: Arc::new(move |item| {
            f.lock()
                .unwrap()
                .get(&field(item, "id"))
                .cloned()
                .unwrap_or_default()
        }),
        dir: dir.clone(),
        now: Arc::new(move || (clock.fetch_add(1, Ordering::SeqCst) + 1) as f64),
        mint_id: Some(Arc::new(move || {
            IDS[ids.fetch_add(1, Ordering::SeqCst)].to_string()
        })),
        read,
        write,
    });
    Hub {
        h,
        events,
        facts,
        dir,
        _root: root,
    }
}

fn hub() -> Hub {
    hub_at(None, None, None)
}

fn page() -> canopy_auth::Caller {
    canopy_auth::Caller {
        id: "p1".into(),
        kind: canopy_auth::rights::CallerKind::Page,
        label: "page mac".into(),
        created: 0,
        used: 0,
        term: None,
        run: None,
        user: None,
    }
}

fn mint(h: &WorkHub, title: &str, from: Value, repos: &[&str]) -> Value {
    let repos: Vec<String> = repos.iter().map(|s| s.to_string()).collect();
    h.mint(title, from, &repos).unwrap()
}

fn note_from() -> Value {
    json!({ "kind": "note" })
}

fn run(id: &str, work: &str, origin: &str, status: &str) -> Value {
    let mut r = json!({
        "id": id, "repoId": "r", "action": "ask", "verb": "Ask", "progress": "building",
        "expectsChange": true, "chat": false, "harness": "claude", "note": "work run",
        "status": status, "startedAt": 1, "steps": [], "prompt": null,
        "branch": { "name": format!("run/{work}-x"), "target": "main", "base": "b", "dir": "/w",
            "state": if status == "working" { "working" } else { "ready" }, "origin": origin, "work": work },
    });
    if status != "working" {
        r["endedAt"] = json!(2);
    }
    r
}

fn read_disk(dir: &str) -> Vec<Value> {
    read_work_items(dir).unwrap()
}

fn fact(state: &str, land: Option<&str>) -> BranchFact {
    BranchFact {
        state: state.into(),
        land: land.map(String::from),
        pr: None,
    }
}

#[tokio::test]
async fn mint_keeps_an_open_item_writes_it_and_the_work_event_carries_the_list() {
    let w = hub();
    w.h.adopt().await;
    let item = mint(&w.h, "Add a test", note_from(), &["r"]);
    assert_eq!(item["id"], json!("w-testaaaa"));
    assert_eq!(item["title"], json!("Add a test"));
    assert_eq!(item["state"], json!("open"));
    assert_eq!(item["createdAt"], item["updatedAt"]);
    w.h.idle().await;
    let text = std::fs::read_to_string(format!("{}/w-testaaaa.json", w.dir)).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), item);
    assert_eq!(
        w.events.lock().unwrap().last().cloned(),
        Some(json!({ "type": "work", "items": [item.clone()] }))
    );
    assert_eq!(
        w.h.info(None, None),
        json!({ "items": [item], "archived": 0 })
    );
}

#[tokio::test]
async fn the_sinks_lines_by_canopy_cut_folded_past_notes_max_an_unknown_id_is_dropped_never_minted()
{
    let w = hub();
    w.h.adopt().await;
    let id = field(&mint(&w.h, "t", note_from(), &["r"]), "id");
    w.h.note(&id, &format!("  {}  ", "x".repeat(700)), "canopy");
    let notes = w.h.get(&id).unwrap()["notes"].clone();
    assert_eq!(notes.as_array().unwrap().len(), 1);
    assert_eq!(notes[0]["by"], json!("canopy"));
    assert_eq!(notes[0]["text"], json!("x".repeat(NOTE_CHARS)));
    for i in 0..NOTES_MAX {
        w.h.note(&id, &format!("n{i}"), "canopy");
    }
    let notes = w.h.get(&id).unwrap()["notes"].clone();
    assert_eq!(notes.as_array().unwrap().len(), NOTES_MAX);
    assert!(field(&notes[0], "text").starts_with("earlier: "));
    w.h.note(&id, "   ", "canopy");
    assert_eq!(
        w.h.get(&id).unwrap()["notes"].as_array().unwrap().len(),
        NOTES_MAX
    );
    w.h.note("w-nope2345", "lost", "canopy");
    w.h.link("w-nope2345", None, Some("e1"));
    w.h.close("w-nope2345", "dropped", "gone", "canopy");
    let ids: Vec<Value> = w.h.info(None, None)["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].clone())
        .collect();
    assert_eq!(ids, vec![json!(id)]);
    w.h.idle().await;
}

#[tokio::test]
async fn a_run_on_the_items_branch_is_written_on_it_and_the_state_follows_the_facts() {
    let w = hub();
    w.h.adopt().await;
    let id = field(&mint(&w.h, "t", note_from(), &["r"]), "id");
    w.facts.lock().unwrap().insert(
        id.clone(),
        WorkFacts {
            active: true,
            branches: vec![fact("working", None)],
        },
    );
    w.h.on_run(&run("r1", &id, "b1", "working"));
    w.h.on_run(&run("r1", &id, "b1", "working"));
    w.h.on_run(&run("r9", "w-nope2345", "b9", "working"));
    let got = w.h.get(&id).unwrap();
    assert_eq!(got["runs"], json!(["r1"]));
    assert_eq!(got["branches"], json!(["b1"]));
    assert_eq!(got["state"], json!("working"));
    w.facts.lock().unwrap().insert(
        id.clone(),
        WorkFacts {
            active: false,
            branches: vec![fact("ready", Some("queued"))],
        },
    );
    w.h.recheck();
    assert_eq!(w.h.get(&id).unwrap()["state"], json!("review"));
    w.h.on_run(&run("fix1", &id, "b1", "done"));
    assert_eq!(w.h.get(&id).unwrap()["runs"], json!(["r1", "fix1"]));
    w.h.close(&id, "landed", "landed on main", "canopy");
    let got = w.h.get(&id).unwrap();
    assert_eq!(got["state"], json!("landed"));
    assert!(got["closedAt"].is_number());
    assert!(got.get("reason").is_none());
    assert_eq!(
        got["notes"].as_array().unwrap().last().unwrap()["text"],
        json!("landed on main")
    );
    w.facts
        .lock()
        .unwrap()
        .insert(id.clone(), WorkFacts::default());
    w.h.recheck();
    assert_eq!(w.h.get(&id).unwrap()["state"], json!("landed"));
    w.h.idle().await;
}

#[tokio::test]
async fn a_finished_runs_handoff_becomes_an_agent_note_once_per_run_and_nothing_while_it_runs() {
    let w = hub();
    w.h.adopt().await;
    let id = field(&mint(&w.h, "t", note_from(), &["r"]), "id");
    let text = "All green.\n\n## Handoff\n\nThe lockfile moved; run install before the gates.";
    let with = |mut r: Value, t: &str| {
        r["result"] = json!({ "text": t, "durationMs": 1, "turns": 1 });
        r
    };
    w.h.on_run(&with(run("r1", &id, "b1", "working"), text));
    assert_eq!(w.h.get(&id).unwrap()["notes"], json!([]));
    let done = with(run("r1", &id, "b1", "done"), text);
    w.h.on_run(&done);
    w.h.on_run(&done);
    let notes = w.h.get(&id).unwrap()["notes"].clone();
    assert_eq!(notes.as_array().unwrap().len(), 1);
    assert_eq!(notes[0]["by"], json!("agent"));
    assert_eq!(
        notes[0]["text"],
        json!("The lockfile moved; run install before the gates.")
    );
    w.h.on_run(&with(
        run("r2", &id, "b1", "failed"),
        "It broke; no heading here.",
    ));
    assert_eq!(w.h.get(&id).unwrap()["notes"].as_array().unwrap().len(), 1);
    w.h.on_run(&with(
        run("r3", &id, "b1", "done"),
        "## Handoff\nsecond run's line",
    ));
    let got = w.h.get(&id).unwrap();
    let last = got["notes"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["by"], json!("agent"));
    assert_eq!(last["text"], json!("second run's line"));
    assert_eq!(got["runs"], json!(["r1", "r2", "r3"]));
    w.h.idle().await;
}

#[tokio::test]
async fn link_keeps_each_pr_and_event_once() {
    let w = hub();
    w.h.adopt().await;
    let id = field(&mint(&w.h, "t", note_from(), &["r"]), "id");
    let pr = json!({ "number": 7, "url": "https://github.com/o/r/pull/7" });
    w.h.link(&id, Some(pr.clone()), None);
    w.h.link(&id, Some(pr.clone()), None);
    w.h.link(&id, None, Some("e1"));
    w.h.link(&id, None, Some("e1"));
    let got = w.h.get(&id).unwrap();
    assert_eq!(got["prs"], json!([pr]));
    assert_eq!(got["events"], json!(["e1"]));
    w.h.idle().await;
}

#[tokio::test]
async fn adopt_reads_the_items_the_last_server_left_and_writes_what_was_minted_before_the_lock() {
    let first = hub();
    let early = mint(&first.h, "before the lock", note_from(), &["r"]);
    first.h.adopt().await;
    first.h.idle().await;
    let again = hub_at(Some(first.dir.clone()), None, None);
    again.h.adopt().await;
    assert_eq!(
        again.h.get(&field(&early, "id")).unwrap()["title"],
        json!("before the lock")
    );
}

#[tokio::test]
async fn two_hubs_hand_off_and_back_without_replacing_a_newer_durable_line_with_a_stale_cache() {
    let first = hub();
    first.h.adopt().await;
    let item = mint(&first.h, "shared", note_from(), &["r"]);
    let id = field(&item, "id");
    first.h.idle().await;
    first.h.detach().await;
    let second = hub_at(Some(first.dir.clone()), None, None);
    second.h.adopt().await;
    second.h.note(&id, "written by the second holder", "canopy");
    second.h.idle().await;
    second.h.detach().await;
    first.h.adopt().await;
    let last = |v: &Value| v["notes"].as_array().unwrap().last().unwrap()["text"].clone();
    assert_eq!(
        last(&first.h.get(&id).unwrap()),
        json!("written by the second holder")
    );
    first.h.idle().await;
    assert_eq!(
        last(&read_disk(&first.dir)[0]),
        json!("written by the second holder")
    );
}

#[tokio::test]
async fn detach_cancels_a_queued_write_but_keeps_the_new_item_for_the_next_adoption() {
    // the write waits on a gate, so the item is still queued at the detach
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let g = gate.clone();
    let write: WriteFn = Arc::new(move |dir, item| {
        let g = g.clone();
        Box::pin(async move {
            let _ = g.acquire().await;
            write_work_item(&dir, &item)
        })
    });
    let w = hub_at(None, None, Some(write));
    w.h.adopt().await;
    let first = mint(&w.h, "first", note_from(), &["r"]);
    let item = mint(&w.h, "queued", note_from(), &["r"]);
    let detaching = {
        let h = w.h.clone();
        tokio::spawn(async move { h.detach().await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    gate.add_permits(10);
    detaching.await.unwrap();
    w.h.idle().await;
    // the first was on its way; the second was queued and dropped
    let on_disk: Vec<String> = read_disk(&w.dir).iter().map(|i| field(i, "id")).collect();
    assert_eq!(on_disk, vec![field(&first, "id")]);
    w.h.adopt().await;
    w.h.idle().await;
    let on_disk: Vec<String> = read_disk(&w.dir).iter().map(|i| field(i, "id")).collect();
    assert_eq!(on_disk, vec![field(&first, "id"), field(&item, "id")]);
}

#[tokio::test]
async fn detach_waits_for_a_write_that_already_started() {
    let started = Arc::new(tokio::sync::Notify::new());
    let go = Arc::new(tokio::sync::Semaphore::new(0));
    let (s, g) = (started.clone(), go.clone());
    let write: WriteFn = Arc::new(move |dir, item| {
        let (s, g) = (s.clone(), g.clone());
        Box::pin(async move {
            s.notify_one();
            let _ = g.acquire().await;
            write_work_item(&dir, &item)
        })
    });
    let w = hub_at(None, None, Some(write));
    w.h.adopt().await;
    let item = mint(&w.h, "started", note_from(), &["r"]);
    started.notified().await;
    let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let detaching = {
        let (h, f) = (w.h.clone(), finished.clone());
        tokio::spawn(async move {
            h.detach().await;
            f.store(true, Ordering::SeqCst);
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert!(!finished.load(Ordering::SeqCst));
    go.add_permits(1);
    detaching.await.unwrap();
    let on_disk: Vec<String> = read_disk(&w.dir).iter().map(|i| field(i, "id")).collect();
    assert_eq!(on_disk, vec![field(&item, "id")]);
}

#[tokio::test]
async fn detach_during_an_adoption_read_cannot_restore_write_ownership() {
    let reading = Arc::new(tokio::sync::Notify::new());
    let go = Arc::new(tokio::sync::Semaphore::new(0));
    let (r, g) = (reading.clone(), go.clone());
    let read: ReadFn = Arc::new(move |dir| {
        let (r, g) = (r.clone(), g.clone());
        Box::pin(async move {
            r.notify_one();
            let _ = g.acquire().await;
            read_work_items(&dir).map_err(|e| format!("{e:?}"))
        })
    });
    let w = hub_at(None, Some(read), None);
    let adoption = {
        let h = w.h.clone();
        tokio::spawn(async move { h.adopt().await })
    };
    reading.notified().await;
    w.h.detach().await;
    go.add_permits(1);
    adoption.await.unwrap();
    let item = mint(&w.h, "must stay local", note_from(), &["r"]);
    w.h.idle().await;
    assert!(w.h.get(&field(&item, "id")).is_some());
    assert!(read_disk(&w.dir).is_empty());
}

fn call(w: &Hub, method: &str, path: &str, body: Option<Value>, caller: bool) -> Option<Reply> {
    let (p, q) = path.split_once('?').unwrap_or((path, ""));
    let b = body.map(|b| b.to_string()).unwrap_or_default();
    let who = page();
    w.h.handle(method, p, q, b.as_bytes(), caller.then_some(&who))
}

fn status(r: Option<Reply>) -> u16 {
    match r {
        Some(Reply::Json(s, _)) => s,
        Some(Reply::Markdown(_)) => 200,
        None => 0,
    }
}

fn body(r: Option<Reply>) -> Value {
    match r {
        Some(Reply::Json(_, v)) => v,
        _ => Value::Null,
    }
}

fn ids_of(v: &Value) -> Vec<String> {
    v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| field(i, "id"))
        .collect()
}

#[tokio::test]
async fn list_and_one_with_their_filters_a_note_carries_the_callers_label_close_by_hand() {
    let w = hub();
    w.h.adopt().await;
    let a = field(&mint(&w.h, "A", note_from(), &["r1"]), "id");
    let b = field(
        &mint(
            &w.h,
            "B",
            json!({ "kind": "trigger", "event": "e1" }),
            &["r2"],
        ),
        "id",
    );
    let list = body(call(&w, "GET", "/api/work", None, true));
    assert_eq!(ids_of(&list), vec![b.clone(), a.clone()]);
    assert_eq!(list["archived"], json!(0));
    assert_eq!(
        ids_of(&body(call(&w, "GET", "/api/work?repo=r1", None, true))),
        vec![a.clone()]
    );
    assert_eq!(
        ids_of(&body(call(&w, "GET", "/api/work?state=open", None, true))),
        vec![b.clone(), a.clone()]
    );
    assert_eq!(
        status(call(&w, "GET", "/api/work?state=nope", None, true)),
        400
    );
    assert_eq!(
        body(call(
            &w,
            "GET",
            &format!("/api/work/one?id={a}"),
            None,
            true
        ))["title"],
        json!("A")
    );
    assert_eq!(
        status(call(&w, "GET", "/api/work/one?id=w-nope2345", None, true)),
        404
    );
    assert_eq!(status(call(&w, "GET", "/api/work/one", None, true)), 400);
    let noted = call(
        &w,
        "POST",
        "/api/work/note",
        Some(json!({ "id": a, "text": "try the other branch first" })),
        true,
    );
    assert_eq!(status(noted), 200);
    let notes = w.h.get(&a).unwrap()["notes"].clone();
    assert_eq!(notes[0]["by"], json!("page mac"));
    assert_eq!(notes[0]["text"], json!("try the other branch first"));
    call(
        &w,
        "POST",
        "/api/work/note",
        Some(json!({ "id": a, "text": "from nobody" })),
        false,
    );
    assert_eq!(
        w.h.get(&a).unwrap()["notes"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["by"],
        json!("eric")
    );
    assert_eq!(
        status(call(
            &w,
            "POST",
            "/api/work/note",
            Some(json!({ "id": a })),
            true
        )),
        400
    );
    w.facts.lock().unwrap().insert(
        a.clone(),
        WorkFacts {
            active: true,
            branches: vec![fact("working", None)],
        },
    );
    let close = json!({ "id": a, "state": "dropped", "reason": "not worth it" });
    assert_eq!(
        status(call(
            &w,
            "POST",
            "/api/work/close",
            Some(close.clone()),
            true
        )),
        409
    );
    w.facts
        .lock()
        .unwrap()
        .insert(a.clone(), WorkFacts::default());
    assert_eq!(
        status(call(
            &w,
            "POST",
            "/api/work/close",
            Some(json!({ "id": a, "state": "nope" })),
            true
        )),
        400
    );
    assert_eq!(
        status(call(&w, "POST", "/api/work/close", Some(close), true)),
        200
    );
    let got = w.h.get(&a).unwrap();
    assert_eq!(got["state"], json!("dropped"));
    assert_eq!(got["reason"], json!("not worth it"));
    let last = got["notes"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["by"], json!("page mac"));
    assert_eq!(
        last["text"],
        json!("closed by hand as dropped: not worth it")
    );
    assert!(call(&w, "GET", "/api/other", None, true).is_none());
    assert_eq!(status(call(&w, "GET", "/api/work/nope", None, true)), 404);
    w.h.idle().await;
}

#[tokio::test]
async fn export_answers_the_item_as_markdown() {
    let w = hub();
    w.h.adopt().await;
    let a = field(&mint(&w.h, "A", note_from(), &["r1"]), "id");
    w.h.note(&a, "branch ready", "canopy");
    let Some(Reply::Markdown(text)) =
        call(&w, "GET", &format!("/api/work/export?id={a}"), None, true)
    else {
        panic!("not markdown");
    };
    let kept = w.h.get(&a).unwrap();
    assert_eq!(kept["notes"].as_array().unwrap().len(), 1);
    assert_eq!(text, export_markdown(&kept));
    assert!(text.contains("# A\n"));
    assert!(text.contains("canopy: branch ready\n"));
    assert_eq!(status(call(&w, "GET", "/api/work/export", None, true)), 400);
    assert_eq!(
        status(call(
            &w,
            "GET",
            "/api/work/export?id=w-nope2345",
            None,
            true
        )),
        404
    );
    w.h.idle().await;
}
