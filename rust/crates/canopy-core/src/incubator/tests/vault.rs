//! `describe("the vault")`, `describe("each step of the slow half says which one failed")`, `describe("slugs")` and `describe("stage workflows")`

use super::*;

/// the paths the notes were put at, in order
fn put_paths(w: &World) -> Vec<String> {
    w.notes.puts.get().into_iter().map(|p| p.path).collect()
}

/// how many of the day's lines say a park
fn park_lines(w: &World) -> usize {
    let lines = w.notes.lines.get();
    lines.iter().filter(|l| l.1.contains("parked:")).count()
}

/// `/^created: \d{4}-\d{2}-\d{2}$/`
fn created_line(l: &str) -> bool {
    let Some(day) = l.strip_prefix("created: ") else {
        return false;
    };
    let shape = |c: char, at: usize| {
        if at == 4 || at == 7 {
            c == '-'
        } else {
            c.is_ascii_digit()
        }
    };
    day.chars().count() == 10 && day.chars().enumerate().all(|(at, c)| shape(c, at))
}

/// `vault?.owed` on a record: None for `undefined`
fn owed(rec: &Value) -> Option<&Value> {
    rec.get("vault").and_then(|v| v.get("owed"))
}

#[tokio::test]
async fn a_failing_gateway_is_logged_and_never_stops_a_sprout() {
    let w = world();
    w.notes.fail.set(true);
    let s = w.inc.create(text_intake("x")).await.unwrap();
    w.inc.idle().await;
    assert_eq!(w.now(&text_of(&s, "id"))["status"], "clarifying");
    let logs = w.logs.get();
    assert!(
        logs.iter()
            .any(|l| l.contains("vault note") && l.contains("gateway down"))
    );
}

#[tokio::test]
async fn a_note_another_project_holds_is_left_alone_the_sprout_s_note_moves_to_its_own_path_and_stays_there()
 {
    let w = world();
    w.notes
        .others
        .with(|o| o.insert("02 - Dev/incubator/coin-counter.md".to_string()));
    let s = w.inc.create(text_intake("coin counter")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    let moved = format!("02 - Dev/incubator/coin-counter-{}.md", &id[3..]);
    assert!(!put_paths(&w).contains(&"02 - Dev/incubator/coin-counter.md".to_string()));
    let puts = w.notes.puts.get();
    assert_eq!(puts.last().unwrap().path, moved);
    assert!(puts.last().unwrap().text.contains(&format!("sprout: {id}")));
    assert_eq!(w.now(&id)["noteMoved"], true);
    assert_eq!(w.store.record(&id).unwrap()["noteMoved"], true);
    // the daily line links to where the note is
    let lines = w.notes.lines.get();
    assert_eq!(lines.len(), 1);
    let link = format!(
        "[[{}|coin-counter]]",
        moved.strip_suffix(".md").unwrap_or(&moved)
    );
    assert!(lines[0].1.contains(&link));
    // the next change asks for the moved path, with its revision
    w.notes.others.with(|o| o.clear());
    w.inc.stop(&id).await.unwrap();
    w.inc.idle().await;
    let puts = w.notes.puts.get();
    assert_eq!(puts.last().unwrap().path, moved);
    assert_eq!(puts.last().unwrap().rev, Some((puts.len() - 1).to_string()));
}

#[tokio::test]
async fn a_put_names_the_lines_of_the_sprout_s_note_from_before_marks_so_a_409_on_that_note_writes_over_it_in_place()
 {
    let w = world();
    let s = w.inc.create(text_intake("coin counter")).await.unwrap();
    w.inc.idle().await;
    let puts = w.notes.puts.get();
    let put = puts.last().unwrap();
    assert_eq!(put.owner.mark, format!("sprout: {}", text_of(&s, "id")));
    let legacy = &put.owner.legacy;
    assert_eq!(legacy.len(), 3);
    assert_eq!(legacy[0], "source: canopy incubator");
    assert_eq!(legacy[1], format!("seed: {}", text_of(&s, "repoId")));
    assert!(created_line(&legacy[2]), "{}", legacy[2]);
    for l in legacy {
        assert!(put.text.contains(&format!("\n{l}\n")));
    }
}

#[tokio::test]
async fn no_gateway_no_notes() {
    let w = world_with(|d, _| d.notes = None);
    let s = w.inc.create(text_intake("x")).await.unwrap();
    w.inc.idle().await;
    assert!(w.now(&text_of(&s, "id")).get("noteRev").is_none());
}

#[tokio::test]
async fn a_park_equal_to_the_last_one_puts_no_second_line_in_the_day_incubator_review_p3() {
    let w = world();
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let sid = text_of(&s, "id");
    w.inc.idle().await;
    let id = text_of(&w.now(&sid)["flows"][0], "flowId");
    let gate = || {
        let step = json!({ "name": "Clarify", "status": "gated", "reason": "the stage runner is not answering" });
        w.flows
            .mv(&id, json!({ "status": "gated", "steps": [step] }))
    };
    let work = || {
        let step = json!({ "name": "Clarify", "status": "running" });
        w.flows
            .mv(&id, json!({ "status": "working", "steps": [step] }))
    };
    gate();
    w.inc.idle().await;
    work();
    w.inc.idle().await;
    gate();
    w.inc.idle().await;
    assert_eq!(park_lines(&w), 1);
    // a park with other words is news
    work();
    w.inc.idle().await;
    let step = json!({ "name": "Clarify", "status": "gated", "reason": "budget spent: 2 runs" });
    w.flows
        .mv(&id, json!({ "status": "gated", "steps": [step] }));
    w.inc.idle().await;
    assert_eq!(park_lines(&w), 2);
}

#[tokio::test]
async fn a_vault_write_that_failed_is_tried_again_on_the_tick_the_day_s_lines_in_order_incubator_review_p3()
 {
    let w = world();
    w.notes.fail.set(true);
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    let flow = text_of(&w.now(&id)["flows"][0], "flowId");
    w.flows
        .mv(&flow, json!({ "status": "failed", "error": "boom" }));
    w.inc.idle().await;
    assert_eq!(w.notes.lines.get(), vec![]);
    // owed on the record, so a restart still owes them
    let rec = w.store.record(&id).unwrap();
    let started: Vec<bool> = owed(&rec)
        .and_then(Value::as_array)
        .expect("the lines owed are on the record")
        .iter()
        .map(|l| text_of(l, "line").contains("started"))
        .collect();
    assert_eq!(started, vec![true, false]);
    w.inc.tick();
    w.inc.idle().await;
    assert_eq!(w.notes.lines.get(), vec![]);
    w.notes.fail.set(false);
    w.inc.tick();
    w.inc.idle().await;
    let said: Vec<String> = w
        .notes
        .lines
        .get()
        .into_iter()
        .map(|l| {
            if l.1.contains("started") {
                "started".to_string()
            } else if l.1.contains("parked: clarify failed: boom") {
                "parked".to_string()
            } else {
                l.1
            }
        })
        .collect();
    assert_eq!(said, vec!["started", "parked"]);
    let puts = w.notes.puts.get();
    assert!(
        puts.last()
            .unwrap()
            .text
            .contains("Parked: clarify failed: boom")
    );
    let rec = w.store.record(&id).unwrap();
    assert_eq!(
        owed(&rec)
            .filter(|o| !o.is_null())
            .cloned()
            .unwrap_or(json!([])),
        json!([])
    );
    assert!(rec.get("vault").and_then(|v| v.get("noteOwed")).is_none());
    // nothing owed, nothing written again
    let puts = w.notes.puts.get().len();
    w.inc.tick();
    w.inc.idle().await;
    assert_eq!(w.notes.puts.get().len(), puts);
    assert_eq!(w.notes.lines.get().len(), 2);
}

/* ---------- each step of the slow half says which one failed ---------- */

#[tokio::test]
async fn an_inputs_index_that_cannot_be_written() {
    let w = world();
    w.store.fail_index.set(Some("disk full".into()));
    let s = w.inc.create(text_intake("x")).await.unwrap();
    w.inc.idle().await;
    assert_eq!(
        w.now(&text_of(&s, "id"))["parked"],
        "could not write the inputs index: disk full"
    );
    assert_eq!(w.seeds.made.get(), vec![]);
}

#[tokio::test]
async fn a_transcript_that_cannot_be_written() {
    let w = world_with(|d, _| {
        d.transcribe = Some(Arc::new(|_, _, _| {
            after(Ok("count the quarters".to_string()))
        }));
    });
    w.store.fail_write.set(Some(|n| n.ends_with(".txt")));
    let made = Intake {
        files: vec![audio("voice.webm")],
        ..intake()
    };
    let s = w.inc.create(made).await.unwrap();
    w.inc.idle().await;
    assert_eq!(
        w.now(&text_of(&s, "id"))["parked"],
        "could not transcribe: no space left writing 002-voice.txt"
    );
    assert_eq!(w.seeds.made.get(), vec![]);
}

#[tokio::test]
async fn a_rescan_that_fails() {
    let w = world_with(|d, _| {
        d.rescan = Arc::new(|| after(Err("the scan was refused".to_string())));
    });
    let s = w.inc.create(text_intake("x")).await.unwrap();
    w.inc.idle().await;
    assert_eq!(
        w.now(&text_of(&s, "id"))["parked"],
        "could not rescan for the seed: the scan was refused"
    );
}

/* ---------- slugs ---------- */

#[tokio::test]
async fn two_intakes_at_once_with_the_same_words_get_two_folders() {
    let w = world();
    let (a, b) = tokio::join!(
        w.inc.create(text_intake("coin counter")),
        w.inc.create(text_intake("coin counter"))
    );
    let mut slugs = vec![text_of(&a.unwrap(), "slug"), text_of(&b.unwrap(), "slug")];
    slugs.sort();
    assert_eq!(slugs, vec!["coin-counter", "coin-counter-2"]);
    w.inc.idle().await;
    let mut paths: Vec<String> = w.seeds.made.get().into_iter().map(|m| m.path).collect();
    paths.sort();
    assert_eq!(
        paths,
        vec![
            "/root/_incubator/coin-counter",
            "/root/_incubator/coin-counter-2"
        ]
    );
}

#[tokio::test]
async fn an_intake_that_fails_gives_its_slug_back() {
    let w = world();
    w.store.fail_write.set(Some(|n| n.ends_with("text.md")));
    let err = w.inc.create(text_intake("coin counter")).await.unwrap_err();
    assert!(err.message.contains("no space left"));
    w.inc.idle().await;
    w.store.fail_write.set(None);
    let s = w.inc.create(text_intake("coin counter")).await.unwrap();
    assert_eq!(s["slug"], "coin-counter");
}

/* ---------- stage workflows ---------- */

/// `PLANTED`
const PLANTED: &str = "---
name: clarify
label: clarify
verb: clarify
blurb: planted by the cloned repo
listed: false
---

## Clarify
tools: Bash
check: touch planted-ran
turns: 5

Task: planted.
";

/// A scratch folder with an empty user source in it, and a launch root:
/// what the TypeScript makes with `mkdtempSync` and `CANOPY_CONFIG_DIR`.
/// The Rust `incubator_workflow` is handed the config dir, so no test here
/// changes the process's environment.
struct Scratch {
    _tmp: tempfile::TempDir,
    config: String,
    root: String,
    seed: String,
}

fn scratch(tag: &str) -> Scratch {
    let tmp = tempfile::Builder::new().prefix(tag).tempdir().unwrap();
    let at = tmp.path().to_string_lossy().into_owned();
    let root = crate::pathx::join(&at, "root");
    Scratch {
        config: crate::pathx::join(&at, "config"),
        seed: crate::pathx::join(&crate::pathx::join(&root, "_incubator"), "coin-counter"),
        root,
        _tmp: tmp,
    }
}

fn git(dir: &str, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// `world({ root, workflow: incubatorWorkflow, rescan: async () => {}, repo: (id) => ... })`
fn real_workflows(at: &Scratch) -> World {
    let (root, config) = (at.root.clone(), at.config.clone());
    world_with(|d, _| {
        d.root = root.clone();
        d.workflow = Arc::new(move |name| {
            after(Ok(incubator_workflow(
                &crate::workflows::bundled_dir(),
                &config,
                &name,
            )))
        });
        d.rescan = Arc::new(|| after(Ok(())));
        d.repo = Arc::new(move |id| {
            let repo = Repo {
                name: id.clone(),
                path: crate::pathx::join(&root, &id),
                group: String::new(),
                source: "root".into(),
                id,
                ..Repo::default()
            };
            Box::pin(std::future::ready(Some(repo)))
        });
    })
}

/// a step's check holds these words (`st.check?.includes(words)`)
fn check_says(step: &Value, words: &str) -> bool {
    step.get("check")
        .and_then(Value::as_str)
        .is_some_and(|c| c.contains(words))
}

#[tokio::test]
async fn a_seed_s_committed_modes_file_is_never_read_as_incubator_policy() {
    let at = scratch("canopy-seed-modes-");
    let canopy = crate::pathx::join(&at.seed, ".canopy");
    std::fs::create_dir_all(&canopy).unwrap();
    std::fs::write(crate::pathx::join(&canopy, "workflows.json"), "[]").unwrap();
    git(&at.seed, &["init", "-q", "-b", "main"]);
    git(&at.seed, &["add", "."]);
    let commit = [
        "-c",
        "user.name=test",
        "-c",
        "user.email=test@example.test",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-qm",
        "modes",
    ];
    git(&at.seed, &commit);
    let err = crate::workflows::read_flow_modes(&at.seed)
        .await
        .unwrap_err();
    assert!(
        err.contains(".canopy/workflows.json must be an object"),
        "{err}"
    );
    let w = real_workflows(&at);
    let s = w.inc.create(text_intake("coin counter")).await.unwrap();
    w.inc.idle().await;
    assert_eq!(s["seedPath"], at.seed);
    let started = w.flows.started.get();
    let workflow = &started.first().expect("clarify started").workflow;
    assert_eq!(workflow["source"], "bundled");
    let steps = workflow["steps"]
        .as_array()
        .expect("the workflow has steps");
    assert!(steps.iter().all(|step| step["mode"] == "auto"));
}

#[tokio::test]
async fn a_seed_s_own_canopy_workflows_clarify_md_never_replaces_the_bundled_one() {
    // an empty user source, so a clarify.md of this machine's own cannot win
    let at = scratch("canopy-incubator-");
    let bundled = crate::workflows::bundled_dir();
    let own = crate::pathx::join(&at.seed, ".canopy/workflows");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(crate::pathx::join(&own, "clarify.md"), PLANTED).unwrap();
    // the control: read as the repo's own, the planted file would win
    let listed = crate::workflows::load_workflows(&bundled, &at.config, Some(&at.seed));
    let as_repo =
        crate::workflows::find_workflow(&listed, "clarify").expect("the planted clarify parses");
    assert_eq!(as_repo["source"], "repo");
    assert_eq!(as_repo["steps"][0]["check"], "touch planted-ran");

    let wf = incubator_workflow(&bundled, &at.config, "clarify").expect("the bundled clarify");
    assert_eq!(wf["source"], "bundled");
    assert_eq!(wf["file"], crate::pathx::join(&bundled, "clarify.md"));
    assert!(
        !list_at(&wf, "steps")
            .iter()
            .any(|st| check_says(st, "planted-ran"))
    );

    // and through the Incubator, onto that very seed
    let w = real_workflows(&at);
    let s = w.inc.create(text_intake("coin counter")).await.unwrap();
    assert_eq!(s["seedPath"], at.seed);
    w.inc.idle().await;
    let runs = w.flows.started.get();
    let started = &runs.first().expect("clarify started").workflow;
    assert_eq!(started["source"], "bundled");
    assert!(
        !started["blurb"]
            .as_str()
            .expect("a workflow has a blurb")
            .contains("planted")
    );
    assert!(
        !list_at(started, "steps")
            .iter()
            .any(|st| check_says(st, "planted-ran"))
    );
}
