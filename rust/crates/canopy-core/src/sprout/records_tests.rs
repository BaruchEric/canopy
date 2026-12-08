//! The cases of `src/core/sproutstore.test.ts`, each under its TypeScript
//! title, then the cases of `src/core/sprout.test.ts` that read a record
//! back with `parseSproutRecord`. The store's cases share one folder in the
//! TypeScript and each has its own here, so a case that leans on what an
//! earlier one left writes that first.

use super::*;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, SystemTime};

const ROOT: &str = "/root";

fn sprout(id: &str) -> Value {
    json!({
        "id": id,
        "slug": "s",
        "title": "s",
        "status": "queued",
        "repoId": "_incubator/s",
        "seedPath": "/root/_incubator/s",
        "prepared": false,
        "inputs": [],
        "clarified": false,
        "reclarify": false,
        "flows": [],
        "spent": { "runs": 0, "workMs": 0 },
        "createdAt": 1,
        "updatedAt": 1
    })
}

fn scratch() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("canopy-sprouts-")
        .tempdir()
        .unwrap()
}

async fn save(files: &SproutFiles, record: &Value) {
    files.save(record).await.unwrap();
}

#[tokio::test]
async fn a_saved_sprout_lists_back_private_to_the_user() {
    let dir = scratch();
    let path = dir.path().to_string_lossy().into_owned();
    let files = SproutFiles::new(ROOT, &path);
    save(&files, &sprout("sp_000000000001")).await;
    assert_eq!(
        files
            .list()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["sp_000000000001"]
    );
    assert_eq!(
        std::fs::metadata(join(&join(&path, "sp_000000000001"), "sprout.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(join(&path, "sp_000000000001"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
}

#[tokio::test]
async fn the_launch_root_is_stamped_on_the_file_and_kept_off_the_listed_sprout() {
    let dir = scratch();
    let path = dir.path().to_string_lossy().into_owned();
    let files = SproutFiles::new(ROOT, &path);
    save(&files, &sprout("sp_000000000001")).await;
    let text =
        std::fs::read_to_string(join(&join(&path, "sp_000000000001"), "sprout.json")).unwrap();
    let on_disk: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(on_disk["id"], "sp_000000000001");
    assert_eq!(on_disk["root"], ROOT);
    let mut expected = sprout("sp_000000000001");
    expected["root"] = json!(ROOT);
    assert_eq!(text, format!("{}\n", jsjson::stringify_pretty(&expected)));
    assert!(files.list().unwrap()[0].get("root").is_none());
}

#[tokio::test]
async fn another_root_s_record_is_left_on_disk_untouched_and_so_is_one_with_no_root() {
    let dir = scratch();
    let path = dir.path().to_string_lossy().into_owned();
    let files = SproutFiles::new(ROOT, &path);
    // the TypeScript cases share one folder, which holds this record by now
    save(&files, &sprout("sp_000000000001")).await;
    let other = SproutFiles::new("/other", &path);
    save(&other, &sprout("sp_0000000000a1")).await;
    save(&files, &sprout("sp_0000000000a2")).await;
    let bare = join(&join(&path, "sp_0000000000a2"), "sprout.json");
    std::fs::write(&bare, sprout("sp_0000000000a2").to_string()).unwrap();
    let before = [
        std::fs::read_to_string(join(&join(&path, "sp_0000000000a1"), "sprout.json")).unwrap(),
        std::fs::read_to_string(&bare).unwrap(),
    ];
    assert_eq!(
        files
            .list()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["sp_000000000001"]
    );
    assert_eq!(
        other
            .list()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["sp_0000000000a1"]
    );
    assert_eq!(
        [
            std::fs::read_to_string(join(&join(&path, "sp_0000000000a1"), "sprout.json",)).unwrap(),
            std::fs::read_to_string(&bare).unwrap(),
        ],
        [before[0].clone(), before[1].clone()]
    );
}

#[tokio::test]
async fn a_half_written_record_is_skipped_not_fatal() {
    let dir = scratch();
    let path = dir.path().to_string_lossy().into_owned();
    let files = SproutFiles::new(ROOT, &path);
    save(&files, &sprout("sp_000000000001")).await;
    save(&files, &sprout("sp_000000000002")).await;
    std::fs::write(
        join(&join(&path, "sp_000000000002"), "sprout.json"),
        r#"{"id": "sp_0000"#,
    )
    .unwrap();
    assert_eq!(
        files
            .list()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["sp_000000000001"]
    );
}

#[test]
fn inputs_are_written_once_read_back_and_never_outside_the_folder() {
    let dir = scratch();
    let path = dir.path().to_string_lossy().into_owned();
    let files = SproutFiles::new(ROOT, &path);
    let id = "sp_000000000001";
    files.write_input(id, "001-text.md", b"hello").unwrap();
    assert_eq!(files.read_input(id, "001-text.md").unwrap(), b"hello");
    assert!(files.write_input(id, "001-text.md", b"again").is_err());
    assert_eq!(
        files.write_input(id, "../escape", b"x").unwrap_err(),
        "not an input name: ../escape"
    );
    assert_eq!(
        files.write_input(id, ".hidden", b"x").unwrap_err(),
        "not an input name: .hidden"
    );
    assert_eq!(
        files.write_input("../../etc", "a", b"x").unwrap_err(),
        "not a sprout id: ../../etc"
    );
    let input = join(&files.inputs_dir(id).unwrap(), "001-text.md");
    assert_eq!(
        std::fs::metadata(input).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn an_input_taken_back_is_gone_and_taking_back_one_that_is_not_there_is_fine() {
    let dir = scratch();
    let path = dir.path().to_string_lossy().into_owned();
    let files = SproutFiles::new(ROOT, &path);
    let id = "sp_000000000001";
    files.write_input(id, "009-answers.md", b"a").unwrap();
    files.remove_input(id, "009-answers.md").unwrap();
    files.remove_input(id, "009-answers.md").unwrap();
    files.write_input(id, "009-answers.md", b"b").unwrap();
    assert_eq!(files.read_input(id, "009-answers.md").unwrap(), b"b");
    files.remove_input(id, "009-answers.md").unwrap();
    assert_eq!(
        files.remove_input(id, "../escape").unwrap_err(),
        "not an input name: ../escape"
    );
}

#[tokio::test]
async fn two_saves_close_together_land_in_the_order_they_were_made() {
    let dir = scratch();
    let path = dir.path().to_string_lossy().into_owned();
    let files = SproutFiles::new(ROOT, &join(&path, "order"));
    let id = "sp_000000000007";
    let mut older = sprout(id);
    older["updatedAt"] = json!(1);
    older["inputs"] = Value::Array(
        (0..20_000)
            .map(|i| {
                json!({
                    "n": i + 1,
                    "kind": "text",
                    "name": format!("{i}.md"),
                    "label": "x".repeat(40),
                    "type": "text/markdown",
                    "at": 1,
                    "via": "sheet",
                    "bytes": 1,
                    "summary": "y".repeat(40),
                    "processed": true
                })
            })
            .collect(),
    );
    let mut newer = sprout(id);
    newer["updatedAt"] = json!(2);
    let first = files.save(&older);
    let second = files.save(&newer);
    first.await.unwrap();
    second.await.unwrap();
    files.idle().await;
    let on_disk: Value = serde_json::from_str(
        &std::fs::read_to_string(join(&join(&join(&path, "order"), id), "sprout.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(on_disk["updatedAt"], 2);
}

#[test]
fn the_index_is_written_beside_the_record() {
    let dir = scratch();
    let path = dir.path().to_string_lossy().into_owned();
    let files = SproutFiles::new(ROOT, &path);
    files.write_index("sp_000000000001", "# Inputs\n").unwrap();
    assert_eq!(
        std::fs::read_to_string(join(&join(&path, "sp_000000000001"), "inputs.md",)).unwrap(),
        "# Inputs\n"
    );
}

// "run answers are kept beside the record, private, never under inputs/, and a
// bad entry is dropped"
#[test]
fn run_answers_are_kept_beside_the_record_private_never_under_inputs_and_a_bad_entry_is_dropped() {
    let dir = scratch();
    let path = dir.path().to_string_lossy().into_owned();
    let files = SproutFiles::new(ROOT, &path);
    let id = "sp_000000000007";
    assert_eq!(files.read_run_answers(id).unwrap(), Vec::<Value>::new());
    let record = json!({
        "where": "scout, Research",
        "at": 5,
        "items": [{"question":"Q?","offered":["A"],"picked":[],"text":"my secret","answered":true}]
    });
    files
        .write_run_answers(id, std::slice::from_ref(&record))
        .unwrap();
    assert_eq!(files.read_run_answers(id).unwrap(), vec![record.clone()]);
    let answer_file = join(&join(&path, id), "run-answers.json");
    assert_eq!(
        std::fs::metadata(&answer_file)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::read_to_string(&answer_file).unwrap(),
        format!("{}\n", jsjson::stringify_pretty(&json!([record.clone()]))),
    );
    assert!(
        !std::path::Path::new(&join(&files.inputs_dir(id).unwrap(), "run-answers.json")).exists()
    );
    // { ...rec, items: [{ question: "x" }] }
    let mut bad_items = record.clone();
    bad_items["items"] = json!([{"question": "x"}]);
    std::fs::write(
        &answer_file,
        json!([record, {"where": 1}, bad_items]).to_string(),
    )
    .unwrap();
    assert_eq!(files.read_run_answers(id).unwrap(), vec![record]);
}

#[tokio::test]
async fn dismiss_keeps_the_inputs_under_dismissed_and_drops_the_sprout_from_the_list() {
    let dir = scratch();
    let path = dir.path().to_string_lossy().into_owned();
    let files = SproutFiles::new(ROOT, &path);
    let id = "sp_000000000001";
    // the TypeScript cases share one folder, which holds this record and its input by now
    save(&files, &sprout(id)).await;
    assert_eq!(files.list().unwrap().len(), 1);
    files.write_input(id, "001-text.md", b"hello").unwrap();
    // a record last changed long ago: its time in .dismissed counts from the dismissal
    let folder = join(&path, id);
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
    std::fs::File::open(&folder)
        .unwrap()
        .set_modified(old)
        .unwrap();
    let before = SystemTime::now();
    files.dismiss(id).unwrap();
    assert!(files.list().unwrap().is_empty());
    assert_eq!(
        std::fs::read(join(
            &join(&join(&path, DISMISSED_DIR), id),
            "inputs/001-text.md",
        ))
        .unwrap(),
        b"hello"
    );
    let modified = std::fs::metadata(join(&join(&path, DISMISSED_DIR), id))
        .unwrap()
        .modified()
        .unwrap();
    assert!(modified >= before - Duration::from_secs(1));
}

// sprout.test.ts, describe("parseSproutRecord")

fn merged(mut base: Value, extra: Value) -> Value {
    for (k, v) in extra.as_object().unwrap() {
        base[k] = v.clone();
    }
    base
}

/// sprout.test.ts's `sprout(extra)`
fn record(extra: Value) -> Value {
    merged(
        json!({
            "id": "sp_0123456789ab", "slug": "s", "title": "s", "status": "queued",
            "repoId": "_incubator/s", "seedPath": "/root/_incubator/s", "prepared": true,
            "inputs": [], "clarified": false, "reclarify": false, "flows": [],
            "spent": {"runs": 0, "workMs": 0}, "createdAt": 1, "updatedAt": 1
        }),
        extra,
    )
}

/// sprout.test.ts's `full`: a record with every part restore reads
fn full() -> Value {
    record(json!({
        "status": "clarifying",
        "repo": "https://github.com/a/b",
        "inputs": [
            {"n": 1, "kind": "audio", "name": "001-voice.webm", "label": "voice.webm", "type": "audio/webm", "at": 1, "via": "sheet", "bytes": 3, "summary": "", "processed": true, "note": "x"},
            {"n": 2, "kind": "transcript", "name": "002-voice.txt", "label": "voice.webm (transcript)", "type": "text/plain", "at": 1, "via": "sheet", "bytes": 6, "summary": "spoken", "processed": true, "from": 1}
        ],
        "clarified": true,
        "questions": [{"question": "Who counts?", "header": "", "options": [{"label": "staff", "description": ""}], "multiSelect": false}],
        "questionsAt": 5,
        "flows": [{"workflow": "clarify", "flowId": "abcd1234", "outcome": "done"}],
        "spent": {"runs": 1, "workMs": 60_000},
        "parked": "why",
        "noteRev": "7"
    }))
}

/// `parseSproutRecord(JSON.stringify(v))`, its null as None
fn read(v: &Value) -> Option<Value> {
    parse_sprout_record(&v.to_string()).unwrap()
}

#[test]
fn a_record_round_trips_a_broken_or_foreign_one_is_null() {
    let s = record(json!({}));
    let text = s.to_string();
    assert_eq!(parse_sprout_record(&text), Ok(Some(s.clone())));
    // JSON.stringify(s).slice(0, 40)
    assert_eq!(parse_sprout_record(&text[..40]), Ok(None));
    assert_eq!(read(&merged(s.clone(), json!({"id": "nope"}))), None);
    assert_eq!(read(&merged(s, json!({"status": "growing"}))), None);
}

#[test]
fn an_input_from_a_coordinator_s_card_reads_back_and_the_index_says_where_it_came_from() {
    // new Date(2026, 9, 1, 14, 3).getTime(): a wall clock in the zone the test
    // runs in, so its stamp reads the same in every zone
    let at = jiff::civil::date(2026, 10, 1)
        .at(14, 3, 0, 0)
        .to_zoned_datetime(TimeZone::system())
        .unwrap()
        .timestamp()
        .as_millisecond();
    let card = json!({
        "n": 1, "kind": "text", "name": "001-text.md", "label": "text", "type": "text/markdown",
        "at": at, "via": "coordinator", "bytes": 2048, "summary": "", "processed": false
    });
    let with_card = merged(full(), json!({"inputs": [card]}));
    assert_eq!(read(&with_card), Some(with_card.clone()));
    assert!(
        inputs_index(std::slice::from_ref(&card))
            .unwrap()
            .contains("  2 KB, from a coordinator's card, 2026-10-01 14:03")
    );
}

#[test]
fn a_whole_record_round_trips_and_the_root_it_was_written_for_passes_through() {
    let full = full();
    assert_eq!(read(&full), Some(full.clone()));
    let stamped = merged(full, json!({"root": "/root"}));
    assert_eq!(read(&stamped), Some(stamped.clone()));
}

#[test]
fn a_retro_the_parks_and_a_flow_s_digest_round_trip_a_broken_one_is_refused() {
    let digest = json!({
        "status": "done", "startedAt": 1, "endedAt": 2,
        "steps": [{"name": "Clarify", "status": "passed", "tries": 0}], "rewinds": []
    });
    let retro = json!({
        "for": "park", "state": "done", "at": 10, "endedAt": 11, "flowId": "r1", "flowsSeen": 1,
        "tries": 1, "advice": [{"key": "k", "lesson": "l"}]
    });
    let with_retro = merged(
        full(),
        json!({
            "flows": [{"workflow": "clarify", "flowId": "abcd1234", "outcome": "done", "digest": digest}],
            "parkedAt": 9,
            "parks": [{"at": 9, "reason": "why"}],
            "retro": retro
        }),
    );
    assert_eq!(read(&with_retro), Some(with_retro.clone()));
    let bad = |patch: Value| read(&merged(with_retro.clone(), patch));
    assert_eq!(
        bad(json!({"retro": merged(retro.clone(), json!({"state": "later"}))})),
        None
    );
    assert_eq!(
        bad(json!({"retro": merged(retro.clone(), json!({"for": "fun"}))})),
        None
    );
    assert_eq!(
        bad(json!({"retro": merged(retro.clone(), json!({"advice": [{"key": 1}]}))})),
        None
    );
    assert_eq!(bad(json!({"parks": [{"at": "x"}]})), None);
    assert_eq!(bad(json!({"parkedAt": "x"})), None);
    assert_eq!(
        bad(
            json!({"flows": [{"workflow": "clarify", "flowId": "a", "digest": {"status": "done"}}]})
        ),
        None
    );
}

#[test]
fn the_names_a_ship_asked_for_come_back_from_the_record_and_a_malformed_note_of_them_is_null() {
    let full = full();
    let asked = |ship: Value| read(&merged(full.clone(), json!({"shipAsked": ship})));
    assert_eq!(
        asked(json!({"repo": "eric/coins", "project": "coins"})).unwrap()["shipAsked"],
        json!({"repo": "eric/coins", "project": "coins"})
    );
    assert_eq!(
        asked(json!({"repo": "eric/coins"})).unwrap()["shipAsked"],
        json!({"repo": "eric/coins"})
    );
    assert_eq!(asked(json!("eric/coins")), None);
    assert_eq!(asked(json!({"repo": 1})), None);
}

#[test]
fn a_record_whose_parts_restore_reads_are_malformed_is_null() {
    let full = full();
    let input = full["inputs"][0].clone();
    let question = full["questions"][0].clone();
    let patches = [
        json!({"inputs": [null]}),
        json!({"inputs": [merged(input.clone(), json!({"n": "1"}))]}),
        json!({"inputs": [merged(input.clone(), json!({"kind": "video"}))]}),
        json!({"inputs": [merged(input.clone(), json!({"via": "mail"}))]}),
        json!({"inputs": [merged(input.clone(), json!({"processed": "yes"}))]}),
        json!({"inputs": [merged(input, json!({"from": "1"}))]}),
        json!({"flows": ["abcd1234"]}),
        json!({"flows": [{"workflow": "clarify"}]}),
        json!({"flows": [{"workflow": "clarify", "flowId": "abcd1234", "outcome": 3}]}),
        json!({"spent": null}),
        json!({"spent": {"runs": 1}}),
        json!({"prepared": "true"}),
        json!({"clarified": 1}),
        json!({"reclarify": null}),
        json!({"updatedAt": "now"}),
        json!({"questions": {}}),
        json!({"questions": [{"question": "Q?"}]}),
        json!({"questions": [merged(question, json!({"options": ["staff"]}))]}),
        json!({"questionsAt": "5"}),
        json!({"parked": 1}),
        json!({"noteRev": 7}),
        json!({"repo": false}),
    ];
    for patch in patches {
        assert_eq!(read(&merged(full.clone(), patch.clone())), None, "{patch}");
    }
}

// sprout.test.ts, describe("the pick")

#[test]
fn a_record_with_a_pick_a_repo_and_a_url_reads_back_a_bad_pick_refuses_the_record() {
    let rec = json!({
        "id": "sp_0123456789ab", "slug": "s", "title": "t", "status": "live",
        "repoId": "_incubator/s", "seedPath": "/r/_incubator/s", "prepared": true, "inputs": [],
        "clarified": true, "reclarify": false, "flows": [], "spent": {"runs": 0, "workMs": 0},
        "createdAt": 1, "updatedAt": 1, "pick": {"kind": "new", "host": "vercel", "why": "w"},
        "privateRepo": "eric/s", "url": "https://s.vercel.app"
    });
    assert_eq!(read(&rec).unwrap()["url"], "https://s.vercel.app");
    let bad_pick = json!({"pick": {"kind": "new", "host": "aws", "why": "w"}});
    assert_eq!(read(&merged(rec.clone(), bad_pick)), None);
    assert_eq!(read(&merged(rec, json!({"url": 7}))), None);
}

// sprout.test.ts, describe("the chain")

#[test]
fn a_record_with_a_rebuilt_seed_and_a_branch_reads_back_a_bad_one_is_refused() {
    let rec = json!({
        "id": "sp_0123456789ab", "slug": "s", "title": "t", "status": "handed-off",
        "repoId": "_incubator/s", "seedPath": "/r/_incubator/s", "prepared": true, "inputs": [],
        "clarified": true, "reclarify": false, "flows": [], "spent": {"runs": 0, "workMs": 0},
        "createdAt": 1, "updatedAt": 1, "branch": "https://github.com/eric/clms/tree/new/s"
    });
    let work = json!({
        "kind": "extend", "from": "https://github.com/eric/clms.git", "base": "abc",
        "target": "web-apps/clms", "remote": "https://github.com/eric/clms.git",
        "branch": "new/s", "at": 1
    });
    let with = |patch: Value| read(&merged(rec.clone(), patch));
    assert_eq!(with(json!({"work": work})).unwrap()["work"], work);
    let renovate =
        json!({"kind": "renovate", "from": "https://github.com/a/b", "base": "abc", "at": 1});
    assert_eq!(
        with(json!({"work": renovate})).unwrap()["work"]["kind"],
        "renovate"
    );
    // { ...work, branch: undefined }, which JSON.stringify leaves out
    let mut no_branch = work.clone();
    no_branch.as_object_mut().unwrap().shift_remove("branch");
    assert_eq!(with(json!({"work": no_branch})), None);
    assert_eq!(
        with(json!({"work": merged(work.clone(), json!({"kind": "fork"}))})),
        None
    );
    assert_eq!(with(json!({"branch": 3})), None);
    let firebase = json!({"project": "p-1", "database": true, "app": "1:2:web:3"});
    assert_eq!(
        with(json!({"firebase": firebase})).unwrap()["firebase"]["app"],
        "1:2:web:3"
    );
    assert_eq!(with(json!({"firebase": {"database": true}})), None);
}
