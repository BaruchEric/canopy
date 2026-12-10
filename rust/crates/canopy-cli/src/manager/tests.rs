//! `canopy manager` against a fake backend that answers `ask` by method
//! and path and keeps every call, with stdin and the clock handed in.

use super::*;
use crate::ask::tests::Fake;
use std::sync::Mutex;

fn manager(id: &str, name: &str, over: Value) -> Value {
    let mut m = json!({
        "id": id,
        "name": name,
        "repos": ["dev-tools/canopy"],
        "createdAt": 1,
        "updatedAt": 1,
        "memory": {"chars": 0, "lines": 0, "version": 0, "updatedAt": null},
        "proposed": [],
        "goals": []
    });
    if let (Some(o), Value::Object(more)) = (m.as_object_mut(), over) {
        o.extend(more);
    }
    m
}

fn canopy() -> Value {
    manager(
        "m-k3f9a2bq",
        "canopy",
        json!({
            "repos": ["dev-tools/canopy", "dev-tools/tailchan"],
            "memory": {"chars": 300, "lines": 12, "version": 4, "updatedAt": 5},
            "proposed": [
                {"id": "p3", "text": "Eric wants PRs under 400 lines", "at": 2, "run": "r-abc"},
                {"id": "p4", "text": "run the browser check", "at": 3, "run": "r-abc"}
            ],
            "goals": [
                {"run": "r-new", "goal": "ship it", "startedAt": 9},
                {"run": "r-two", "goal": "two", "startedAt": 5, "endedAt": 6},
                {"run": "r-one", "goal": "one", "startedAt": 1, "endedAt": 2, "cards": {"done": 4}}
            ]
        }),
    )
}

fn list() -> Value {
    json!({ "managers": [
        canopy(),
        manager("m-aaaaaaaa", "Shop", json!({
            "repos": ["web/shop"],
            "memory": {"chars": 9, "lines": 1, "version": 1, "updatedAt": 3},
            "goals": [{"run": "r-x", "goal": "x", "startedAt": 1, "endedAt": 2}]
        })),
    ]})
}

fn memory(text: &str, version: u64) -> Value {
    json!({
        "id": "m-k3f9a2bq",
        "text": text,
        "version": version,
        "versions": [],
        "path": "/c/managers/m-k3f9a2bq/memory.md"
    })
}

fn caller() -> Caller {
    Caller {
        config_dir: "/nonexistent/canopy-manager-test".into(),
        env_api: Some("http://home:7".into()),
        ..Default::default()
    }
}

fn words(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

type Call = (String, String, Value);

struct Ran {
    printed: Vec<String>,
    result: Result<(), String>,
    calls: Vec<Call>,
}

/// Runs the command against `answer`, which sees each call's method, path
/// and body. stdin reads `stdin`, and a time prints as `t<ms>`.
async fn run_with(
    argv: &[&str],
    stdin: &str,
    answer: impl Fn(&str, &str, Option<&Value>) -> Result<Value, AskError>,
) -> Ran {
    let calls: Mutex<Vec<Call>> = Mutex::default();
    let fake = Fake(
        |_: &Target, method: &str, path: &str, body: Option<&Value>| -> Result<Value, AskError> {
            calls.lock().unwrap().push((
                method.to_string(),
                path.to_string(),
                body.cloned().unwrap_or(Value::Null),
            ));
            answer(method, path, body)
        },
    );
    let piped = stdin.to_string();
    let read = move || Ok(piped.clone());
    let when = |ms: f64| format!("t{ms}");
    let env = ManagerEnv {
        stdin: &read,
        when: &when,
    };
    let mut out = Out::default();
    let result = manager_cmd(words(argv), &caller(), &fake, &mut out, &env).await;
    Ran {
        printed: out.printed().iter().map(|s| s.to_string()).collect(),
        result,
        calls: calls.into_inner().unwrap(),
    }
}

/// The list for `GET /api/managers`, `then` for every other call.
async fn run(
    argv: &[&str],
    then: impl Fn(&str, &str, Option<&Value>) -> Result<Value, AskError>,
) -> Ran {
    run_with(argv, "", |method, path, body| {
        if method == "GET" && path == "/api/managers" {
            return Ok(list());
        }
        then(method, path, body)
    })
    .await
}

fn refused(status: u16, message: &str) -> AskError {
    AskError::Refused {
        message: message.into(),
        status,
    }
}

fn nothing(_: &str, _: &str, _: Option<&Value>) -> Result<Value, AskError> {
    Ok(json!({}))
}

/// The calls after the list was read.
fn after_list(calls: &[Call]) -> Vec<Call> {
    calls
        .iter()
        .filter(|(m, p, _)| !(m == "GET" && p == "/api/managers"))
        .cloned()
        .collect()
}

#[test]
fn manager_lines_say_id_name_repos_goals_and_the_one_going_lines_and_what_is_proposed() {
    let empty = manager("m-bbbbbbbb", "notes", json!({"repos": ["notes"]}));
    assert_eq!(
        manager_lines(&[canopy(), list()["managers"][1].clone(), empty]),
        [
            "m-k3f9a2bq  canopy  dev-tools/canopy, dev-tools/tailchan  3 goals, goal going r-new  12 lines, 2 proposed",
            "m-aaaaaaaa  Shop  web/shop  1 goal  1 line",
            "m-bbbbbbbb  notes  notes  no goals  nothing remembered",
        ]
    );
}

#[test]
fn find_manager_takes_the_id_exactly_or_the_name_in_any_case() {
    let all = list_at(&list(), "managers").to_vec();
    let id_of = |w: &str| find_manager(&all, w).map(|m| text_at(m, "id").to_string());
    assert_eq!(id_of("m-aaaaaaaa").as_deref(), Some("m-aaaaaaaa"));
    assert_eq!(id_of("shop").as_deref(), Some("m-aaaaaaaa"));
    assert_eq!(id_of(" CANOPY ").as_deref(), Some("m-k3f9a2bq"));
    assert_eq!(id_of("M-AAAAAAAA"), None, "an id is matched exactly");
    assert_eq!(id_of("can"), None);
    assert_eq!(id_of(""), None);
}

#[test]
fn version_lines_pad_number_time_and_by_and_name_the_version_brought_back() {
    let versions = [
        json!({"n": 12, "at": 30, "by": "eric", "chars": 312, "first": "# canopy", "from": 5}),
        json!({"n": 9, "at": 20, "by": "manager", "chars": 8, "first": "- a line"}),
        json!({"n": 1, "at": 1000, "by": "file", "chars": 0, "first": ""}),
    ];
    let when = |ms: f64| format!("t{ms}");
    assert_eq!(
        version_lines(&versions, &when),
        [
            "12  t30    eric (from 5)  312 chars  # canopy",
            "9   t20    manager        8 chars    - a line",
            "1   t1000  file           0 chars",
        ]
    );
}

#[test]
fn memory_with_appends_one_dashed_line_whatever_the_text_ends_with() {
    assert_eq!(memory_with("", "a"), "- a");
    assert_eq!(memory_with("- a", "b"), "- a\n- b");
    assert_eq!(memory_with("- a\n", "- b"), "- a\n- b");
}

#[test]
fn saved_line_counts_the_lines_and_says_when_nothing_changed() {
    assert_eq!(
        saved_line(&memory("- a\n\n- b\n", 5), 4),
        "saved version 5, 2 lines"
    );
    assert_eq!(saved_line(&memory("- a", 5), 4), "saved version 5, 1 line");
    assert_eq!(
        saved_line(&memory("- a", 4), 4),
        "no change: still version 4, 1 line"
    );
}

#[tokio::test]
async fn the_list_prints_a_line_each_or_none_and_json_prints_the_managers() {
    let ran = run(&[], nothing).await;
    assert_eq!(ran.result, Ok(()));
    assert_eq!(ran.printed.len(), 2);
    assert!(ran.printed[0].starts_with("m-k3f9a2bq  canopy  "));
    let none = run_with(&[], "", |_, _, _| Ok(json!({"managers": []}))).await;
    assert_eq!(none.printed, ["no standing managers"]);
    let as_json = run(&["--json"], nothing).await;
    assert_eq!(
        serde_json::from_str::<Value>(&as_json.printed.join("\n")).unwrap(),
        list()["managers"]
    );
}

#[tokio::test]
async fn add_posts_the_name_and_repos_and_prints_the_new_id_and_name() {
    let ran = run(
        &[
            "add", "my", "shop", "--repo", "web/shop", "--repo", "web/api",
        ],
        |_, _, body| {
            let name = body.and_then(|b| b.get("name")).cloned();
            Ok(json!({"manager": {"id": "m-cccccccc", "name": name, "repos": []}}))
        },
    )
    .await;
    assert_eq!(ran.result, Ok(()));
    assert_eq!(ran.printed, ["m-cccccccc  my shop"]);
    assert_eq!(
        ran.calls,
        [(
            "POST".to_string(),
            "/api/managers".to_string(),
            json!({"name": "my shop", "repos": ["web/shop", "web/api"]})
        )]
    );
}

#[tokio::test]
async fn edit_patches_only_what_was_given_and_a_repo_names_the_whole_set() {
    let echo = |_: &str, _: &str, body: Option<&Value>| {
        let b = body.cloned().unwrap_or(Value::Null);
        Ok(json!({"manager": {
            "id": b["id"],
            "name": b.get("name").cloned().unwrap_or(json!("canopy")),
            "repos": b.get("repos").cloned().unwrap_or(json!(["dev-tools/canopy"]))
        }}))
    };
    let renamed = run(&["edit", "Canopy", "--name", "trunk"], echo).await;
    assert_eq!(renamed.result, Ok(()));
    assert_eq!(renamed.printed, ["m-k3f9a2bq  trunk  dev-tools/canopy"]);
    assert_eq!(
        after_list(&renamed.calls),
        [(
            "PATCH".to_string(),
            "/api/managers".to_string(),
            json!({"id": "m-k3f9a2bq", "name": "trunk"})
        )]
    );
    let moved = run(&["edit", "--repo", "a", "m-k3f9a2bq", "--repo", "b"], echo).await;
    assert_eq!(moved.printed, ["m-k3f9a2bq  canopy  a, b"]);
    assert_eq!(
        after_list(&moved.calls)[0].2,
        json!({"id": "m-k3f9a2bq", "repos": ["a", "b"]})
    );
}

#[tokio::test]
async fn rm_deletes_by_id_and_says_the_folder_is_kept() {
    let ran = run(&["rm", "shop"], nothing).await;
    assert_eq!(ran.result, Ok(()));
    assert_eq!(
        ran.printed,
        ["Shop removed; its folder is kept under managers/.removed"]
    );
    assert_eq!(
        after_list(&ran.calls),
        [(
            "DELETE".to_string(),
            "/api/managers?id=m-aaaaaaaa".to_string(),
            Value::Null
        )]
    );
    let live = run(&["rm", "canopy"], |_, _, _| {
        Err(refused(409, "canopy already has a goal going: r-new"))
    })
    .await;
    assert_eq!(
        live.result,
        Err("canopy already has a goal going: r-new".into())
    );
    assert!(live.printed.is_empty());
}

#[tokio::test]
async fn status_prints_the_digest_text_alone_and_json_the_whole_answer() {
    let digest = json!({"text": "canopy: 2 repos\n\ndev-tools/canopy  main\n", "at": 7, "manager": {"id": "m-k3f9a2bq", "name": "canopy"}});
    let answer = digest.clone();
    let ran = run(&["status", "canopy"], move |_, _, _| Ok(answer.clone())).await;
    assert_eq!(ran.result, Ok(()));
    assert_eq!(
        ran.printed,
        ["canopy: 2 repos", "", "dev-tools/canopy  main"]
    );
    assert_eq!(
        after_list(&ran.calls)[0].1,
        "/api/managers/status?id=m-k3f9a2bq"
    );
    let answer = digest.clone();
    let as_json = run(&["status", "canopy", "--json"], move |_, _, _| {
        Ok(answer.clone())
    })
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&as_json.printed.join("\n")).unwrap(),
        digest
    );
}

#[tokio::test]
async fn memory_prints_the_text_or_says_nothing_is_remembered() {
    let ran = run(&["memory", "canopy"], |_, _, _| Ok(memory("- a\n- b\n", 2))).await;
    assert_eq!(ran.result, Ok(()));
    assert_eq!(ran.printed, ["- a", "- b"]);
    assert_eq!(
        after_list(&ran.calls)[0].1,
        "/api/managers/memory?id=m-k3f9a2bq"
    );
    let empty = run(&["memory", "canopy"], |_, _, _| Ok(memory("", 0))).await;
    assert_eq!(empty.printed, ["nothing remembered yet"]);
    let as_json = run(&["memory", "canopy", "--json"], |_, _, _| {
        Ok(memory("- a", 1))
    })
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&as_json.printed.join("\n")).unwrap(),
        memory("- a", 1)
    );
}

/// A memory at version 4 holding "- a", and a PUT answered as version 5
/// with the text it was sent.
fn save_backend(method: &str, _: &str, body: Option<&Value>) -> Result<Value, AskError> {
    if method == "GET" {
        return Ok(memory("- a", 4));
    }
    let text = body.and_then(|b| b.get("text")).and_then(Value::as_str);
    Ok(memory(text.unwrap_or(""), 5))
}

#[tokio::test]
async fn memory_set_reads_a_file_or_stdin_and_saves_it_on_the_version_it_read() {
    let file = std::env::temp_dir().join(format!("canopy-memory-{}.md", std::process::id()));
    std::fs::write(&file, "- one\n- two\n").unwrap();
    let path = file.to_string_lossy().into_owned();
    let ran = run(&["memory", "canopy", "set", &path], save_backend).await;
    let _ = std::fs::remove_file(&file);
    assert_eq!(ran.result, Ok(()));
    assert_eq!(ran.printed, ["saved version 5, 2 lines"]);
    assert_eq!(
        after_list(&ran.calls),
        [
            (
                "GET".to_string(),
                "/api/managers/memory?id=m-k3f9a2bq".to_string(),
                Value::Null
            ),
            (
                "PUT".to_string(),
                "/api/managers/memory".to_string(),
                json!({"id": "m-k3f9a2bq", "text": "- one\n- two\n", "base": 4})
            ),
        ]
    );
    let piped = run_with(
        &["memory", "shop", "set", "-"],
        "- from stdin\n",
        |m, p, b| {
            if p == "/api/managers" {
                return Ok(list());
            }
            save_backend(m, p, b)
        },
    )
    .await;
    assert_eq!(piped.printed, ["saved version 5, 1 line"]);
    assert_eq!(
        piped.calls.last().unwrap().2,
        json!({"id": "m-aaaaaaaa", "text": "- from stdin\n", "base": 4})
    );
}

#[tokio::test]
async fn memory_add_appends_a_dashed_line_and_saves_on_the_version_it_read() {
    let ran = run(
        &["memory", "canopy", "add", "Eric", "wants", "small", "PRs"],
        save_backend,
    )
    .await;
    assert_eq!(ran.result, Ok(()));
    assert_eq!(ran.printed, ["saved version 5, 2 lines"]);
    assert_eq!(
        ran.calls.last().unwrap().2,
        json!({"id": "m-k3f9a2bq", "text": "- a\n- Eric wants small PRs", "base": 4})
    );
    let dashed = run(&["memory", "canopy", "add", "- one line"], save_backend).await;
    assert_eq!(
        dashed.calls.last().unwrap().2["text"],
        json!("- a\n- one line")
    );
}

#[tokio::test]
async fn a_save_the_memory_moved_under_says_so_and_to_read_again() {
    let moved = "the memory changed since this text was read: load the newer text first";
    let ran = run(&["memory", "canopy", "add", "x"], move |method, _, _| {
        if method == "GET" {
            return Ok(memory("- a", 4));
        }
        Err(refused(409, moved))
    })
    .await;
    assert_eq!(ran.result, Err(format!("{moved}\nread it again and retry")));
    let big = run(&["memory", "canopy", "set", "-"], move |method, _, _| {
        if method == "GET" {
            return Ok(memory("- a", 4));
        }
        Err(refused(400, "the memory holds 16000 characters at most"))
    })
    .await;
    assert_eq!(
        big.result,
        Err("the memory holds 16000 characters at most".into())
    );
}

#[tokio::test]
async fn undo_and_restore_post_the_id_and_say_which_text_came_back() {
    let undone = run(&["memory", "canopy", "undo"], |_, _, _| {
        let mut m = memory("- a", 6);
        m["versions"] =
            json!([{"n": 6, "at": 9, "by": "cli", "chars": 3, "first": "- a", "from": 3}]);
        Ok(m)
    })
    .await;
    assert_eq!(undone.result, Ok(()));
    assert_eq!(undone.printed, ["back to version 3's text, as version 6"]);
    assert_eq!(
        after_list(&undone.calls),
        [(
            "POST".to_string(),
            "/api/managers/memory/undo".to_string(),
            json!({"id": "m-k3f9a2bq"})
        )]
    );
    let none = run(&["memory", "canopy", "undo"], |_, _, _| {
        Err(refused(409, "there is no earlier version to go back to"))
    })
    .await;
    assert_eq!(
        none.result,
        Err("there is no earlier version to go back to".into())
    );
    let restored = run(&["memory", "canopy", "restore", "2"], |_, _, _| {
        Ok(memory("- old", 7))
    })
    .await;
    assert_eq!(restored.printed, ["back to version 2's text, as version 7"]);
    assert_eq!(
        after_list(&restored.calls),
        [(
            "POST".to_string(),
            "/api/managers/memory/restore".to_string(),
            json!({"id": "m-k3f9a2bq", "version": 2})
        )]
    );
}

#[tokio::test]
async fn versions_lists_newest_first_or_says_there_are_none() {
    let ran = run(&["memory", "canopy", "versions"], |_, _, _| {
        let mut m = memory("- a", 2);
        m["versions"] = json!([
            {"n": 2, "at": 20, "by": "eric", "chars": 3, "first": "- a", "from": 1},
            {"n": 1, "at": 10, "by": "manager", "chars": 12, "first": "- b"}
        ]);
        Ok(m)
    })
    .await;
    assert_eq!(ran.result, Ok(()));
    assert_eq!(
        ran.printed,
        [
            "2  t20  eric (from 1)  3 chars   - a",
            "1  t10  manager        12 chars  - b",
        ]
    );
    let none = run(&["memory", "canopy", "versions"], |_, _, _| {
        Ok(memory("", 0))
    })
    .await;
    assert_eq!(none.printed, ["no versions yet"]);
}

#[tokio::test]
async fn proposed_lists_the_lines_and_keep_and_drop_post_and_print_the_text() {
    let ran = run(&["proposed", "canopy"], nothing).await;
    assert_eq!(
        ran.printed,
        [
            "p3  Eric wants PRs under 400 lines",
            "p4  run the browser check"
        ]
    );
    assert!(after_list(&ran.calls).is_empty());
    assert_eq!(
        run(&["proposed", "shop"], nothing).await.printed,
        ["no proposed lines"]
    );
    let kept = run(&["keep", "canopy", "p3"], nothing).await;
    assert_eq!(kept.result, Ok(()));
    assert_eq!(kept.printed, ["kept p3: Eric wants PRs under 400 lines"]);
    assert_eq!(
        after_list(&kept.calls),
        [(
            "POST".to_string(),
            "/api/managers/proposed".to_string(),
            json!({"id": "m-k3f9a2bq", "proposal": "p3", "keep": true})
        )]
    );
    let dropped = run(&["drop", "canopy", "p4"], nothing).await;
    assert_eq!(dropped.printed, ["dropped p4: run the browser check"]);
    assert_eq!(after_list(&dropped.calls)[0].2["keep"], json!(false));
    let full = run(&["keep", "canopy", "p3"], |_, _, _| {
        Err(refused(409, "the memory is full: cut it down first"))
    })
    .await;
    assert_eq!(
        full.result,
        Err("the memory is full: cut it down first".into())
    );
}

#[tokio::test]
async fn a_manager_or_proposal_the_backend_does_not_hold_fails_before_anything_is_sent() {
    for argv in [
        &["status", "nope"][..],
        &["rm", "nope"][..],
        &["memory", "nope", "undo"][..],
        &["keep", "nope", "p3"][..],
        &["edit", "nope", "--name", "x"][..],
    ] {
        let ran = run(argv, nothing).await;
        assert_eq!(
            ran.result,
            Err("no standing manager nope".into()),
            "{argv:?}"
        );
        assert!(after_list(&ran.calls).is_empty(), "{argv:?}");
    }
    let ran = run(&["drop", "canopy", "p9"], nothing).await;
    assert_eq!(ran.result, Err("no proposed line p9".into()));
    assert!(after_list(&ran.calls).is_empty());
}

#[tokio::test]
async fn a_backend_that_does_not_answer_is_named() {
    let ran = run_with(&["status", "canopy"], "", |_, _, _| {
        Err(AskError::Unreachable(
            "http://home:7: Unable to connect".into(),
        ))
    })
    .await;
    assert_eq!(
        ran.result,
        Err("home did not answer: http://home:7: Unable to connect".into())
    );
}

#[tokio::test]
async fn the_flags_and_the_usage_are_refused_before_anything_is_sent() {
    for (argv, want) in [
        (&["--backend"][..], "--backend needs a value"),
        (&["--on"][..], "--on needs a value"),
        (
            &["--on", "x", "--backend", "http://a:1"][..],
            "use either --backend URL or --on NAME",
        ),
        (&["frob"][..], MANAGER_USAGE),
        (&["add", "shop"][..], MANAGER_USAGE),
        (&["add", "--repo", "web/shop"][..], MANAGER_USAGE),
        (&["add", "shop", "--repo"][..], "--repo needs a value"),
        (&["add", "shop", "--repo", ""][..], "--repo needs a value"),
        (
            &["add", "shop", "--repo", "a", "--wat"][..],
            "unknown flag --wat",
        ),
        (&["edit", "canopy"][..], MANAGER_USAGE),
        (&["edit", "--name", "x"][..], MANAGER_USAGE),
        (&["edit", "canopy", "--name"][..], "--name needs a value"),
        (&["rm"][..], MANAGER_USAGE),
        (&["rm", "canopy", "shop"][..], MANAGER_USAGE),
        (&["status"][..], MANAGER_USAGE),
        (&["proposed", "--wat", "canopy"][..], "unknown flag --wat"),
        (&["keep", "canopy"][..], MANAGER_USAGE),
        (&["drop", "canopy", "p3", "p4"][..], MANAGER_USAGE),
        (&["memory"][..], MANAGER_USAGE),
        (&["memory", "canopy", "frob"][..], MANAGER_USAGE),
        (&["memory", "canopy", "set"][..], MANAGER_USAGE),
        (&["memory", "canopy", "add"][..], MANAGER_USAGE),
        (&["memory", "canopy", "add", " "][..], MANAGER_USAGE),
        (&["memory", "canopy", "undo", "now"][..], MANAGER_USAGE),
        (&["memory", "canopy", "restore"][..], MANAGER_USAGE),
        (
            &["memory", "canopy", "restore", "two"][..],
            "not a version number: two",
        ),
        (
            &["memory", "canopy", "restore", "0"][..],
            "not a version number: 0",
        ),
        (
            &["memory", "canopy", "set", "/nonexistent/m.md"][..],
            "no such file: /nonexistent/m.md",
        ),
        (
            &["memory", "canopy", "set", "/tmp"][..],
            "no such file: /tmp",
        ),
    ] {
        let ran = run(argv, nothing).await;
        assert_eq!(ran.result, Err(want.to_string()), "{argv:?}");
        assert!(ran.calls.is_empty(), "{argv:?}: {:?}", ran.calls);
    }
}

#[test]
fn the_usage_says_what_the_help_says() {
    let help = crate::help::verb_help("manager").expect("the help lists canopy manager");
    for line in MANAGER_USAGE.lines() {
        let form = line
            .trim_start_matches("usage:")
            .trim()
            .trim_end_matches(" [--backend URL | --on NAME]");
        assert!(
            help.contains(&format!("  {form}  ")),
            "{form} is not in the help"
        );
    }
    assert!(help.contains("--backend URL | --on NAME"));
}
