//! The standing managers' files: layout, modes, the lock's reads and writes,
//! a hand edit, a record that will not read, and every route's change.

use super::*;
use crate::standing::{MEMORY_MOVED, NO_EARLIER};
use serde_json::{Value, json};
use std::os::unix::fs::MetadataExt as _;

fn config() -> (tempfile::TempDir, String) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("config").to_str().unwrap().to_string();
    (root, dir)
}

fn known() -> Vec<Repo> {
    ["web", "api"]
        .iter()
        .map(|id| Repo {
            id: id.to_string(),
            name: id.to_string(),
            path: format!("/root/{id}"),
            ..Repo::default()
        })
        .collect()
}

fn repos(l: &[&str]) -> Vec<String> {
    l.iter().map(|s| s.to_string()).collect()
}

fn make(c: &str, name: &str) -> StandingManager {
    create(c, name, &repos(&["web"]), &known(), "/root", 1).unwrap()
}

fn mode(path: &str) -> u32 {
    std::fs::metadata(path).unwrap().mode() & 0o777
}

fn names_in(dir: &str) -> Vec<String> {
    let mut n: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    n.sort();
    n
}

#[test]
fn create_writes_the_record_and_an_empty_memory_in_0700_folders_as_0600_files() {
    let (_root, c) = config();
    let m = create(
        &c,
        "  canopy ",
        &repos(&["web", "api", "web"]),
        &known(),
        "/root",
        7,
    )
    .unwrap();
    assert!(is_manager_id(&m.id));
    assert_eq!(m.name, "canopy");
    assert_eq!(m.repos, repos(&["web", "api"]));
    assert_eq!((m.created_at, m.updated_at), (7, 7));
    assert_eq!(m.memory.version, 0);
    assert_eq!(m.memory.updated_at, None);
    let dir = join(&managers_dir(&c), &m.id);
    assert_eq!(mode(&managers_dir(&c)), 0o700);
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(names_in(&dir), vec!["manager.json", "memory.md"]);
    assert_eq!(mode(&join(&dir, "manager.json")), 0o600);
    assert_eq!(mode(&join(&dir, "memory.md")), 0o600);
    assert_eq!(
        std::fs::read_to_string(join(&dir, "memory.md")).unwrap(),
        ""
    );
    let text = std::fs::read_to_string(join(&dir, "manager.json")).unwrap();
    let on_disk: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        on_disk,
        json!({
            "id": m.id, "name": "canopy", "repos": ["web", "api"], "createdAt": 7, "updatedAt": 7,
            "goals": [], "proposed": [], "nextProposal": 1
        })
    );
    assert!(text.starts_with("{\n  \"id\": "));
    assert!(text.ends_with("}\n"));
    assert_eq!(memory_path(&c, &m.id), join(&dir, "memory.md"));
}

#[test]
fn create_refuses_a_taken_name_bad_repos_and_a_manager_past_30() {
    let (_root, c) = config();
    make(&c, "Canopy");
    let refused = |name: &str, r: &[&str]| create(&c, name, &repos(r), &known(), "/root", 2);
    assert_eq!(
        refused("canopy", &["web"]),
        Err(StandingError::Refused(
            "another standing manager has that name".into()
        ))
    );
    assert_eq!(
        refused("", &["web"]),
        Err(StandingError::Refused("write a name first".into()))
    );
    assert_eq!(
        refused("shop", &["gone"]),
        Err(StandingError::Refused(
            "no repo gone on this backend".into()
        ))
    );
    assert_eq!(
        refused("shop", &[]),
        Err(StandingError::Refused("name at least one repo".into()))
    );
    for i in 1..30 {
        make(&c, &format!("m{i}"));
    }
    assert_eq!(list(&c, 3).unwrap().len(), 30);
    assert_eq!(
        refused("one more", &["web"]),
        Err(StandingError::Refused(
            "a backend keeps 30 standing managers at most".into()
        ))
    );
}

#[test]
fn the_list_is_by_name_and_leaves_out_a_manager_that_will_not_read() {
    let (_root, c) = config();
    let b = make(&c, "beta");
    let a = make(&c, "Alpha");
    let broken = make(&c, "broken");
    let base = managers_dir(&c);
    std::fs::write(join(&join(&base, &broken.id), "manager.json"), "{ not json").unwrap();
    // a record under another folder's name is not that manager
    let moved = make(&c, "moved");
    let mut other: Value = serde_json::from_str(
        &std::fs::read_to_string(join(&join(&base, &moved.id), "manager.json")).unwrap(),
    )
    .unwrap();
    other["id"] = json!("m-zzzzzzzz");
    std::fs::write(
        join(&join(&base, &moved.id), "manager.json"),
        other.to_string(),
    )
    .unwrap();
    // strays beside the managers are passed over
    std::fs::create_dir_all(join(&base, "not-an-id")).unwrap();
    std::fs::write(join(&base, "notes.txt"), "x").unwrap();
    make_dir(&removed_dir(&c)).unwrap();
    let got: Vec<String> = list(&c, 2).unwrap().into_iter().map(|m| m.id).collect();
    assert_eq!(got, vec![a.id.clone(), b.id.clone()]);
    assert_eq!(records(&c, 2).unwrap().len(), 2);
    // reading the broken one alone says why
    assert!(matches!(get(&c, &broken.id, 2), Err(StandingError::Io(_))));
    // the broken one still counts against the cap and its name is not checked
    assert_eq!(ids(&c).unwrap().len(), 4);
}

#[test]
fn no_managers_folder_is_no_managers() {
    let (_root, c) = config();
    assert_eq!(list(&c, 1).unwrap(), vec![]);
    assert_eq!(close_open_goals(&c, 1).unwrap(), 0);
    assert_eq!(end_goal(&c, "r-1", 1, &[]).unwrap(), None);
}

#[test]
fn an_id_that_is_not_a_manager_id_never_reaches_a_path() {
    let (_root, c) = config();
    for id in ["../config", "m-../../x", "", "m-aaaaaaaa/.."] {
        assert_eq!(
            get(&c, id, 1),
            Err(StandingError::NotFound(NO_MANAGER.into()))
        );
        assert_eq!(
            read_memory(&c, id, None, 1),
            Err(StandingError::NotFound(NO_MANAGER.into()))
        );
    }
    assert_eq!(
        remove(&c, "m-aaaaaaaa", 1),
        Err(StandingError::NotFound(NO_MANAGER.into()))
    );
}

#[test]
fn edit_renames_and_changes_repos_checked_as_create_checks_them() {
    let (_root, c) = config();
    let m = make(&c, "canopy");
    make(&c, "shop");
    let e = edit(&c, &m.id, Some("CANOPY"), None, &known(), "/root", 5).unwrap();
    assert_eq!((e.name.as_str(), e.updated_at), ("CANOPY", 5));
    let e = edit(
        &c,
        &m.id,
        None,
        Some(&repos(&["api"])),
        &known(),
        "/root",
        6,
    )
    .unwrap();
    assert_eq!(e.repos, repos(&["api"]));
    assert_eq!(e.name, "CANOPY");
    assert_eq!(
        edit(&c, &m.id, Some("Shop"), None, &known(), "/root", 7),
        Err(StandingError::Refused(
            "another standing manager has that name".into()
        ))
    );
    assert!(matches!(
        edit(
            &c,
            &m.id,
            None,
            Some(&repos(&["gone"])),
            &known(),
            "/root",
            7
        ),
        Err(StandingError::Refused(_))
    ));
    assert_eq!(get(&c, &m.id, 8).unwrap().updated_at, 6);
}

#[test]
fn remove_moves_the_folder_under_removed_and_waits_for_a_live_goal() {
    let (_root, c) = config();
    let m = make(&c, "canopy");
    add_goal(&c, &m.id, "r-1", "a goal", 2).unwrap();
    assert_eq!(
        remove(&c, &m.id, 3),
        Err(StandingError::Conflict(
            "canopy has a goal going: r-1; it can be removed once that ends".into()
        ))
    );
    end_goal(&c, "r-1", 4, &[]).unwrap();
    remove(&c, &m.id, 5).unwrap();
    assert_eq!(list(&c, 6).unwrap(), vec![]);
    let kept = join(&removed_dir(&c), &format!("{}-5", m.id));
    assert_eq!(names_in(&kept), vec!["manager.json", "memory.md"]);
    assert_eq!(mode(&removed_dir(&c)), 0o700);
    assert!(matches!(get(&c, &m.id, 7), Err(StandingError::NotFound(_))));
}

#[test]
fn save_undo_and_restore_write_the_memory_file_and_its_versions() {
    let (_root, c) = config();
    let m = make(&c, "canopy");
    let dir = join(&managers_dir(&c), &m.id);
    let saved = save_memory(&c, &m.id, "- one\n", 0, "eric", 10).unwrap();
    assert_eq!(saved.version, 1);
    assert_eq!(saved.path, join(&dir, "memory.md"));
    assert_eq!(std::fs::read_to_string(&saved.path).unwrap(), "- one\n");
    assert_eq!(mode(&join(&dir, "memory.versions.json")), 0o600);
    let saved = save_memory(&c, &m.id, "- one\n- two\n", 1, "cli", 11).unwrap();
    assert_eq!(saved.version, 2);
    // a stale base is a conflict and changes nothing
    assert_eq!(
        save_memory(&c, &m.id, "- three\n", 1, "eric", 12),
        Err(StandingError::Conflict(MEMORY_MOVED.into()))
    );
    // a text equal to the newest changes nothing and answers the memory
    assert_eq!(
        save_memory(&c, &m.id, "- one\n- two\n", 0, "eric", 12)
            .unwrap()
            .version,
        2
    );
    let undone = undo_memory(&c, &m.id, "eric", 13).unwrap();
    assert_eq!((undone.text.as_str(), undone.version), ("- one\n", 3));
    assert_eq!(undone.versions[0].from, Some(1));
    assert_eq!(std::fs::read_to_string(&undone.path).unwrap(), "- one\n");
    let again = undo_memory(&c, &m.id, "eric", 14).unwrap();
    assert_eq!(again.text, "- one\n- two\n");
    let restored = restore_memory(&c, &m.id, 1, "page", 15).unwrap();
    assert_eq!((restored.text.as_str(), restored.version), ("- one\n", 5));
    let on_disk: Vec<StoredVersion> =
        serde_json::from_str(&std::fs::read_to_string(join(&dir, "memory.versions.json")).unwrap())
            .unwrap();
    assert_eq!(
        on_disk
            .iter()
            .map(|v| (v.n, v.by.as_str(), v.from))
            .collect::<Vec<_>>(),
        vec![
            (1, "eric", None),
            (2, "cli", None),
            (3, "eric", Some(1)),
            (4, "eric", Some(2)),
            (5, "page", Some(1)),
        ]
    );
    let listed = get(&c, &m.id, 16).unwrap().memory;
    assert_eq!(
        (listed.version, listed.lines, listed.updated_at),
        (5, 1, Some(15))
    );
    // no temp file is left beside the targets
    assert_eq!(
        names_in(&dir),
        vec!["manager.json", "memory.md", "memory.versions.json"]
    );
}

#[test]
fn undo_with_nothing_earlier_is_a_conflict_and_restore_of_a_missing_version_is_not_found() {
    let (_root, c) = config();
    let m = make(&c, "canopy");
    assert_eq!(
        undo_memory(&c, &m.id, "eric", 2),
        Err(StandingError::Conflict(NO_EARLIER.into()))
    );
    save_memory(&c, &m.id, "a", 0, "eric", 3).unwrap();
    assert_eq!(
        undo_memory(&c, &m.id, "eric", 4),
        Err(StandingError::Conflict(NO_EARLIER.into()))
    );
    assert!(matches!(
        restore_memory(&c, &m.id, 9, "eric", 5),
        Err(StandingError::NotFound(_))
    ));
}

#[test]
fn a_hand_edit_of_the_memory_file_is_recorded_by_file_on_the_next_read() {
    let (_root, c) = config();
    let m = make(&c, "canopy");
    save_memory(&c, &m.id, "- one", 0, "eric", 10).unwrap();
    std::fs::write(memory_path(&c, &m.id), "- one\n- typed in vim\n").unwrap();
    let read = read_memory(&c, &m.id, None, 20).unwrap();
    assert_eq!(read.text, "- one\n- typed in vim\n");
    assert_eq!(read.version, 2);
    assert_eq!(
        (read.versions[0].by.as_str(), read.versions[0].at),
        ("file", 20)
    );
    // the page that opened version 1 is told the memory moved on
    assert_eq!(
        save_memory(&c, &m.id, "- mine", 1, "eric", 21),
        Err(StandingError::Conflict(MEMORY_MOVED.into()))
    );
    // a second read records nothing more
    assert_eq!(read_memory(&c, &m.id, None, 22).unwrap().version, 2);
    // and the hand edit can be undone
    assert_eq!(undo_memory(&c, &m.id, "eric", 23).unwrap().text, "- one");
    // a deleted file reads as an emptied memory, which undo brings back
    std::fs::remove_file(memory_path(&c, &m.id)).unwrap();
    assert_eq!(get(&c, &m.id, 24).unwrap().memory.chars, 0);
    assert_eq!(undo_memory(&c, &m.id, "eric", 25).unwrap().text, "- one");
    assert_eq!(
        std::fs::read_to_string(memory_path(&c, &m.id)).unwrap(),
        "- one"
    );
}

#[test]
fn an_earlier_version_reads_with_its_own_text_and_number() {
    let (_root, c) = config();
    let m = make(&c, "canopy");
    save_memory(&c, &m.id, "a", 0, "eric", 1).unwrap();
    save_memory(&c, &m.id, "b", 1, "eric", 2).unwrap();
    let old = read_memory(&c, &m.id, Some(1), 3).unwrap();
    assert_eq!((old.text.as_str(), old.version), ("a", 1));
    assert_eq!(old.versions.len(), 2);
    assert!(matches!(
        read_memory(&c, &m.id, Some(3), 3),
        Err(StandingError::NotFound(_))
    ));
}

#[test]
fn a_versions_file_that_will_not_read_is_an_error_and_is_never_overwritten() {
    let (_root, c) = config();
    let m = make(&c, "canopy");
    let ok = make(&c, "fine");
    let path = join(&join(&managers_dir(&c), &m.id), "memory.versions.json");
    std::fs::write(&path, "[{ broken").unwrap();
    assert!(matches!(
        save_memory(&c, &m.id, "x", 0, "eric", 2),
        Err(StandingError::Io(_))
    ));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "[{ broken");
    let listed: Vec<String> = list(&c, 3).unwrap().into_iter().map(|x| x.id).collect();
    assert_eq!(listed, vec![ok.id]);
}

#[test]
fn proposals_are_added_kept_into_the_memory_and_dropped() {
    let (_root, c) = config();
    let m = make(&c, "canopy");
    save_memory(&c, &m.id, "- Eric wants PRs under 400 lines", 0, "eric", 2).unwrap();
    add_goal(&c, &m.id, "r-1", "the goal", 3).unwrap();
    let Proposed::Added(p) = propose(&c, &m.id, "the scan runs every 30 s", "r-1", 4).unwrap()
    else {
        panic!("added")
    };
    assert_eq!(p.id, "p1");
    assert_eq!(
        propose(&c, &m.id, "eric wants prs under 400 lines", "r-1", 5),
        Ok(Proposed::Known)
    );
    assert_eq!(
        propose(&c, &m.id, "THE SCAN RUNS EVERY 30 S", "r-1", 5),
        Ok(Proposed::Known)
    );
    assert_eq!(get(&c, &m.id, 6).unwrap().proposed, vec![p.clone()]);
    let kept = settle_proposal(&c, &m.id, "p1", true, 7).unwrap();
    assert_eq!(kept.proposal, p);
    assert_eq!(kept.live_run.as_deref(), Some("r-1"));
    assert!(kept.manager.proposed.is_empty());
    assert_eq!(kept.manager.memory.lines, 2);
    let memory = read_memory(&c, &m.id, None, 8).unwrap();
    assert_eq!(
        memory.text,
        "- Eric wants PRs under 400 lines\n- the scan runs every 30 s"
    );
    assert_eq!(memory.versions[0].by, "manager");
    propose(&c, &m.id, "a line to drop", "r-1", 9).unwrap();
    end_goal(&c, "r-1", 10, &[]).unwrap();
    let dropped = settle_proposal(&c, &m.id, "p2", false, 11).unwrap();
    assert_eq!(dropped.proposal.text, "a line to drop");
    assert_eq!(dropped.live_run, None);
    assert_eq!(read_memory(&c, &m.id, None, 12).unwrap().version, 2);
    assert!(matches!(
        settle_proposal(&c, &m.id, "p2", true, 13),
        Err(StandingError::NotFound(_))
    ));
}

#[test]
fn keeping_a_line_into_a_full_memory_is_a_conflict_and_the_line_waits() {
    let (_root, c) = config();
    let m = make(&c, "canopy");
    save_memory(&c, &m.id, &"x".repeat(16000), 0, "eric", 2).unwrap();
    propose(&c, &m.id, "one more", "r-1", 3).unwrap();
    assert_eq!(
        settle_proposal(&c, &m.id, "p1", true, 4),
        Err(StandingError::Conflict(
            "the memory is full: cut it down first".into()
        ))
    );
    assert_eq!(get(&c, &m.id, 5).unwrap().proposed.len(), 1);
    assert_eq!(read_memory(&c, &m.id, None, 5).unwrap().version, 1);
}

#[test]
fn a_run_proposes_for_the_manager_it_runs_under_or_is_told_there_is_none() {
    let (_root, c) = config();
    let m = make(&c, "canopy");
    assert_eq!(
        propose_for_run(&c, "r-1", "a line", 2),
        Err(StandingError::Conflict(
            "this goal has no standing manager, so there is nothing to remember into".into()
        ))
    );
    add_goal(&c, &m.id, "r-1", "goal", 3).unwrap();
    assert!(matches!(
        propose_for_run(&c, "r-1", "a line", 4),
        Ok(Proposed::Added(_))
    ));
    assert_eq!(propose_for_run(&c, "r-1", "A LINE", 5), Ok(Proposed::Known));
    assert!(matches!(
        propose_for_run(&c, "r-1", "two\nlines", 6),
        Err(StandingError::Refused(_))
    ));
    assert_eq!(
        manager_of_run(&c, "r-1", 7).unwrap().map(|r| r.id),
        Some(m.id.clone())
    );
    assert_eq!(manager_of_run(&c, "r-2", 7).unwrap(), None);
}

#[test]
fn goals_start_end_with_their_cards_and_close_at_startup() {
    let (_root, c) = config();
    let m = make(&c, "canopy");
    let other = make(&c, "other");
    add_goal(&c, &m.id, "r-1", "fix the scan\nunder test", 10).unwrap();
    assert_eq!(
        add_goal(&c, &m.id, "r-2", "another", 11),
        Err(StandingError::Conflict(
            "canopy already has a goal going: r-1".into()
        ))
    );
    assert_eq!(
        add_goal(&c, "m-aaaaaaaa", "r-2", "x", 11),
        Err(StandingError::NotFound("no such standing manager".into()))
    );
    let tasks = [json!({ "state": "done" }), json!({ "state": "failed" })];
    let ended = end_goal(&c, "r-1", 20, &tasks).unwrap().unwrap();
    assert_eq!(ended.id, m.id);
    assert_eq!(ended.goals[0].ended_at, Some(20));
    assert_eq!(ended.goals[0].goal, "fix the scan");
    assert_eq!(
        serde_json::to_value(&ended.goals[0].cards).unwrap(),
        json!({ "done": 1, "failed": 1 })
    );
    assert_eq!(end_goal(&c, "r-1", 21, &[]).unwrap(), None);
    add_goal(&c, &m.id, "r-3", "next", 30).unwrap();
    add_goal(&c, &other.id, "r-4", "theirs", 31).unwrap();
    assert_eq!(close_open_goals(&c, 40).unwrap(), 2);
    assert_eq!(close_open_goals(&c, 41).unwrap(), 0);
    let after = get(&c, &m.id, 42).unwrap();
    assert_eq!(after.goals[0].run, "r-3");
    assert_eq!(after.goals[0].ended_at, Some(40));
    assert_eq!(after.goals[0].cards, None);
    let block = brief_block(&c, &m.id, 43).unwrap();
    assert!(block.contains("### Earlier goals\n\n- "));
    assert!(block.contains(": next (no cards)\n- "));
    assert!(block.ends_with(": fix the scan (1 done, 1 failed)"));
}

#[test]
fn the_brief_block_and_memory_text_read_the_newest_memory() {
    let (_root, c) = config();
    let m = make(&c, "canopy");
    assert!(
        brief_block(&c, &m.id, 1)
            .unwrap()
            .contains("### What you remember\n\nNothing yet.")
    );
    std::fs::write(memory_path(&c, &m.id), "- typed by hand").unwrap();
    assert_eq!(memory_text(&c, &m.id, 2).unwrap(), "- typed by hand");
    assert!(
        brief_block(&c, &m.id, 3)
            .unwrap()
            .contains("### What you remember\n\n- typed by hand\n\n### Earlier goals")
    );
}
