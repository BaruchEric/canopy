//! The persistence half of `src/core/sproutstore.test.ts`.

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
async fn a_saved_sprout_lists_back_and_is_private_to_the_user() {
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
async fn the_launch_root_is_stamped_on_disk_and_removed_from_the_listed_sprout() {
    let dir = scratch();
    let path = dir.path().to_string_lossy().into_owned();
    let files = SproutFiles::new(ROOT, &path);
    save(&files, &sprout("sp_000000000001")).await;
    let text =
        std::fs::read_to_string(join(&join(&path, "sp_000000000001"), "sprout.json")).unwrap();
    let on_disk: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(on_disk["root"], ROOT);
    let mut expected = sprout("sp_000000000001");
    expected["root"] = json!(ROOT);
    assert_eq!(text, format!("{}\n", jsjson::stringify_pretty(&expected)));
    assert!(files.list().unwrap()[0].get("root").is_none());
}

#[tokio::test]
async fn another_root_and_a_rootless_record_stay_on_disk_untouched() {
    let dir = scratch();
    let path = dir.path().to_string_lossy().into_owned();
    let files = SproutFiles::new(ROOT, &path);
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
        Vec::<&str>::new()
    );
    assert_eq!(other.list().unwrap()[0]["id"], "sp_0000000000a1");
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
        r#"{"id":"sp_0000"#,
    )
    .unwrap();
    assert_eq!(files.list().unwrap()[0]["id"], "sp_000000000001");
}

#[test]
fn inputs_are_exclusive_raw_bytes_and_stay_under_the_sprout_folder() {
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
fn removing_an_input_is_idempotent_and_allows_a_new_exclusive_write() {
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

#[test]
fn run_answers_are_private_beside_the_record_and_bad_entries_are_dropped() {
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
    std::fs::write(
        &answer_file,
        json!([
            record,
            {"where": 1},
            {"where": "bad", "at": 5, "items": [{"question": "x"}]}
        ])
        .to_string(),
    )
    .unwrap();
    assert_eq!(files.read_run_answers(id).unwrap().len(), 1);
}

#[test]
fn dismiss_moves_the_folder_and_refreshes_its_retention_time() {
    let dir = scratch();
    let path = dir.path().to_string_lossy().into_owned();
    let files = SproutFiles::new(ROOT, &path);
    let id = "sp_000000000001";
    files.write_input(id, "001-text.md", b"hello").unwrap();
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
