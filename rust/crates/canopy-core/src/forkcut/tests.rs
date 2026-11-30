use super::*;
use crate::runtypes::{RunStep, RunTool, StepKind, ToolStatus};
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

const CWD: &str = "/work/repo";
const SID: &str = "aaaaaaaa-0000-0000-0000-000000000001";
const NEW: &str = "bbbbbbbb-0000-0000-0000-000000000002";

fn line(kind: &str, uuid: &str, parent: Option<&str>, extra: Value) -> String {
    let mut value = json!({
        "type": kind,
        "uuid": uuid,
        "parentUuid": parent,
        "sessionId": SID,
        "cwd": CWD,
        "isSidechain": false,
    });
    if let (Some(dst), Some(src)) = (value.as_object_mut(), extra.as_object()) {
        dst.extend(src.clone());
    }
    value.to_string()
}

fn assistant(uuid: &str, parent: &str, content: Value, extra: Value) -> String {
    line(
        "assistant",
        uuid,
        Some(parent),
        json!({ "message": { "role": "assistant", "content": content }, "extra": extra }),
    )
}

fn user(uuid: &str, parent: Option<&str>, content: Value) -> String {
    line(
        "user",
        uuid,
        parent,
        json!({ "message": { "role": "user", "content": content } }),
    )
}

fn transcript() -> Vec<String> {
    vec![
        json!({ "type": "summary", "summary": "the whole thing", "leafUuid": "u8" }).to_string(),
        json!({ "type": "queue-operation", "operation": "enqueue", "sessionId": SID }).to_string(),
        user("u1", None, json!("look at the bar")),
        assistant(
            "u2",
            "u1",
            json!([{ "type": "thinking", "thinking": "hm" }]),
            json!({}),
        ),
        assistant(
            "u3",
            "u2",
            json!([{ "type": "text", "text": "Looking." }]),
            json!({}),
        ),
        assistant(
            "u4",
            "u3",
            json!([{ "type": "tool_use", "id": "toolu_1", "name": "Read", "input": { "file_path": "/work/repo/a.ts" } }]),
            json!({}),
        ),
        json!({ "type": "attachment", "uuid": "u4b", "parentUuid": "u4", "sessionId": SID })
            .to_string(),
        user(
            "u5",
            Some("u4"),
            json!([{ "type": "tool_result", "tool_use_id": "toolu_1", "content": "the file" }]),
        ),
        assistant(
            "u6",
            "u5",
            json!([{ "type": "tool_use", "id": "toolu_2", "name": "Read", "input": { "file_path": "/work/repo/a.ts" } }]),
            json!({}),
        ),
        user(
            "u7",
            Some("u6"),
            json!([{ "type": "tool_result", "tool_use_id": "toolu_2", "content": "the file again" }]),
        ),
        line(
            "assistant",
            "s1",
            Some("u6"),
            json!({
                "message": { "role": "assistant", "content": [{ "type": "tool_use", "id": "toolu_s", "name": "Grep", "input": { "pattern": "x" } }] },
                "isSidechain": true,
            }),
        ),
        assistant(
            "u8",
            "u7",
            json!([{ "type": "text", "text": "Done." }]),
            json!({}),
        ),
    ]
}

fn text_step(id: &str, text: &str) -> RunStep {
    RunStep {
        id: id.into(),
        at: 1,
        kind: StepKind::Text,
        text: Some(text.into()),
        tool: None,
        parent: None,
    }
}

fn read_step(id: &str, title: &str) -> RunStep {
    RunStep {
        id: id.into(),
        at: 1,
        kind: StepKind::Tool,
        text: None,
        tool: Some(RunTool {
            name: "Read".into(),
            title: title.into(),
            status: ToolStatus::Ok,
            output: None,
            paths: None,
            touches_unknown: false,
        }),
        parent: None,
    }
}

fn uuids(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|value| value.get("uuid").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

#[test]
fn a_text_step_cuts_through_its_line_rewrites_sessions_and_drops_later_summary() {
    let cut = cut_transcript(&transcript(), &text_step("1", "Looking."), CWD, NEW, &[]).unwrap();
    assert_eq!(uuids(&cut), ["u1", "u2", "u3"]);
    assert_eq!(
        cut.iter()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .map(|v| v["type"].clone())
            .collect::<Vec<_>>(),
        [
            json!("queue-operation"),
            json!("user"),
            json!("assistant"),
            json!("assistant")
        ]
    );
    for line in cut {
        let value: Value = serde_json::from_str(&line).unwrap();
        if value.as_object().unwrap().contains_key("sessionId") {
            assert_eq!(value["sessionId"], NEW);
        }
    }
}

#[test]
fn a_tool_step_keeps_the_attachment_and_the_result_that_answers_its_call() {
    let cut = cut_transcript(&transcript(), &read_step("1", "Read a.ts"), CWD, NEW, &[]).unwrap();
    assert_eq!(uuids(&cut), ["u1", "u2", "u3", "u4", "u4b", "u5"]);
}

#[test]
fn the_kth_duplicate_tool_is_selected_by_matching_steps_before_it() {
    let steps = [text_step("0", "Looking."), read_step("1", "Read a.ts")];
    let cut = cut_transcript(
        &transcript(),
        &read_step("2", "Read a.ts"),
        CWD,
        NEW,
        &steps,
    )
    .unwrap();
    assert_eq!(uuids(&cut).last().map(String::as_str), Some("u7"));

    let with_summary = std::iter::once(
        json!({ "type": "summary", "summary": "early", "leafUuid": "u3" }).to_string(),
    )
    .chain(transcript())
    .collect::<Vec<_>>();
    let cut = cut_transcript(
        &with_summary,
        &read_step("2", "Read a.ts"),
        CWD,
        NEW,
        &[read_step("1", "Read a.ts")],
    )
    .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&cut[0]).unwrap()["type"],
        "summary"
    );
}

#[test]
fn duplicate_text_steps_use_their_occurrence_before_count() {
    let mut lines = transcript();
    lines.insert(
        5,
        assistant(
            "u3b",
            "u3",
            json!([{ "type": "text", "text": "Looking." }]),
            json!({}),
        ),
    );
    let cut = cut_transcript(
        &lines,
        &text_step("2", "Looking."),
        CWD,
        NEW,
        &[text_step("1", "Looking.")],
    )
    .unwrap();
    assert_eq!(uuids(&cut).last().map(String::as_str), Some("u3b"));
}

#[test]
fn a_tool_title_mismatch_falls_back_to_name_and_missing_steps_are_null() {
    let cut = cut_transcript(
        &transcript(),
        &read_step("1", "Read elsewhere.ts"),
        CWD,
        NEW,
        &[],
    )
    .unwrap();
    assert_eq!(uuids(&cut).last().map(String::as_str), Some("u5"));
    assert!(cut_transcript(&transcript(), &text_step("1", "never said"), CWD, NEW, &[]).is_none());
    let mut edit = read_step("1", "Edit x");
    edit.tool.as_mut().unwrap().name = "Edit".into();
    assert!(cut_transcript(&transcript(), &edit, CWD, NEW, &[]).is_none());
}

#[test]
fn subagent_steps_only_match_sidechain_lines() {
    let grep = RunStep {
        id: "1".into(),
        at: 1,
        kind: StepKind::Tool,
        text: None,
        tool: Some(RunTool {
            name: "Grep".into(),
            title: "Grep x".into(),
            status: ToolStatus::Ok,
            output: None,
            paths: None,
            touches_unknown: false,
        }),
        parent: Some("p".into()),
    };
    let cut = cut_transcript(&transcript(), &grep, CWD, NEW, &[]).unwrap();
    assert_eq!(uuids(&cut).last().map(String::as_str), Some("s1"));
    let mut main = grep;
    main.parent = None;
    assert!(cut_transcript(&transcript(), &main, CWD, NEW, &[]).is_none());
}

#[test]
fn a_missing_sidechain_flag_is_main_thread() {
    let mut lines = transcript();
    let mut text: Value = serde_json::from_str(&lines[4]).unwrap();
    text.as_object_mut().unwrap().remove("isSidechain");
    lines[4] = text.to_string();
    let cut = cut_transcript(&lines, &text_step("1", "Looking."), CWD, NEW, &[]).unwrap();
    assert_eq!(uuids(&cut).last().map(String::as_str), Some("u3"));
}

#[test]
fn redacted_words_match_in_order_and_exact_words_do_not_match_extra_text() {
    assert!(same_words(
        "read <redacted:CANOPY_CONFIG_DIR>/a.ts",
        "read /x/config/a.ts"
    ));
    assert!(!same_words(
        "read <redacted:CANOPY_CONFIG_DIR>/a.ts",
        "read /x/config/b.ts"
    ));
    assert!(same_words("<redacted:X> then <redacted:Y>", "one then two"));
    assert!(same_words("plain", "plain"));
    assert!(!same_words("plain", "plain enough"));

    let mut redacted = read_step("1", "Read <redacted:CANOPY_REPO>.ts");
    let cut = cut_transcript(&transcript(), &redacted, CWD, NEW, &[]).unwrap();
    assert_eq!(uuids(&cut).last().map(String::as_str), Some("u5"));
    redacted = text_step("1", "<redacted:WORD>ing.");
    let cut = cut_transcript(&transcript(), &redacted, CWD, NEW, &[]).unwrap();
    assert_eq!(uuids(&cut), ["u1", "u2", "u3"]);
}

#[test]
fn invalid_json_lines_pass_through_unchanged() {
    let lines = std::iter::once("not json".to_string())
        .chain(transcript())
        .collect::<Vec<_>>();
    let cut = cut_transcript(&lines, &text_step("1", "Looking."), CWD, NEW, &[]).unwrap();
    assert_eq!(cut[0], "not json");
}

#[tokio::test]
async fn placement_reads_and_removes_a_private_cut() {
    let home = tempfile::tempdir().unwrap();
    let cwd = "/x/worktrees/repo/ab12";
    let file = place_cut(
        cwd,
        NEW,
        &["{\"a\":1}".into(), "{\"b\":2}".into()],
        home.path().to_str().unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        file,
        transcript_path(cwd, NEW, home.path().to_str().unwrap())
    );
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "{\"a\":1}\n{\"b\":2}\n"
    );
    assert_eq!(
        read_transcript(&file).await.unwrap(),
        ["{\"a\":1}".to_string(), "{\"b\":2}".to_string()]
    );
    remove_cut(&file).await.unwrap();
    assert!(read_transcript(&file).await.is_none());
    remove_cut(&file).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn discovery_and_placement_follow_the_real_path_and_keep_the_unresolved_tail() {
    let home = tempfile::tempdir().unwrap();
    let real = home.path().join("real/ab12");
    tokio::fs::create_dir_all(&real).await.unwrap();
    std::os::unix::fs::symlink(home.path().join("real"), home.path().join("link")).unwrap();
    let via_link = home.path().join("link/ab12");
    let via_link = via_link.to_string_lossy().into_owned();
    let real = real.to_string_lossy().into_owned();
    assert_eq!(
        real_dir(&via_link).await.unwrap(),
        std::fs::canonicalize(&real)
            .unwrap()
            .to_string_lossy()
            .into_owned()
    );
    let gone = home.path().join("link/gone").to_string_lossy().into_owned();
    let canonical_real = std::fs::canonicalize(&real)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let real_parent = std::path::Path::new(&canonical_real).to_path_buf();
    let expected = real_parent
        .parent()
        .unwrap()
        .join("gone")
        .to_string_lossy()
        .into_owned();
    assert_eq!(real_dir(&gone).await.unwrap(), expected);
    let file = place_cut(
        &via_link,
        NEW,
        &["{}".into()],
        home.path().to_str().unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        file,
        transcript_path(&canonical_real, NEW, home.path().to_str().unwrap())
    );
    let both = transcript_paths(&via_link, NEW, home.path().to_str().unwrap())
        .await
        .unwrap();
    assert_eq!(
        both,
        [
            transcript_path(&via_link, NEW, home.path().to_str().unwrap()),
            file.clone()
        ]
    );
    let expected_len = usize::from(real != canonical_real) + 1;
    assert_eq!(
        transcript_paths(&real, NEW, home.path().to_str().unwrap())
            .await
            .unwrap()
            .len(),
        expected_len
    );
}
