//! codexrun.test.ts, test by test: the pure helpers, then the driver
//! against the stand-in `codex app-server`
//! (`src/core/testdata/fake-codex-app-server.ts`, run by bun), with the
//! runner's half played by `RunCtx`. The process starts from a clean env:
//! a PATH of /usr/local/bin, /usr/bin and /bin, and a scratch HOME and
//! CODEX_HOME, never the host's `~/.codex` nor the shell's CANOPY_* names.
//!
//! Not ported here: "a real codex run leaves no trust behind" (it tests a
//! helper of the test file's own, for the opt-in real run), the opt-in run
//! against the installed codex (no test starts a real harness), and the
//! two replay cases (wirereplay.ts is not ported).

use super::*;
use crate::codexfold::{Phase, item_tool, tokens_of, turn_result};
use crate::driver::{DriveSpec, RunCtxHooks, RunCtxInit};
use crate::runtypes::{Run, RunStatus, RunTokens, RunTool, StepKind, ToolStatus, WireDir};
use crate::shellwords::shell_words;
use crate::testfake::{DrainProbe, bun_binary, testdata};
use std::sync::Mutex as StdMutex;
use std::time::Instant;

fn git_read() -> Vec<String> {
    crate::actions::tool_set("git-read")
        .unwrap()
        .iter()
        .map(|s| s.to_string())
        .collect()
}

fn agent() -> Value {
    json!({"harness": "codex", "model": "default", "effort": "default", "yolo": false, "extra": ""})
}

fn agent_with(pairs: &[(&str, Value)]) -> Value {
    let mut a = agent();
    for (k, v) in pairs {
        a[*k] = v.clone();
    }
    a
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn o(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

fn env(pairs: &[(&str, &str)]) -> Env {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/* ---------- the version check ---------- */

#[test]
fn reads_codex_version_and_the_app_servers_user_agent() {
    assert_eq!(
        codex_version("codex-cli 0.158.0").as_deref(),
        Some("0.158.0")
    );
    assert_eq!(
        codex_version("WARNING: failed to clean up stale arg0 temp dirs\ncodex-cli 0.160.3\n")
            .as_deref(),
        Some("0.160.3")
    );
    assert_eq!(
        codex_version("canopy/0.158.0 (Debian 13.0.0; x86_64) tmux-256color (canopy; 0)")
            .as_deref(),
        Some("0.158.0")
    );
    assert_eq!(codex_version("something else"), None);
}

#[test]
fn a_note_only_outside_the_tested_range() {
    assert_eq!(version_note(Some("0.158.0")), None);
    assert_eq!(version_note(Some("0.158.12")), None);
    // the shared backends' image and the Mac, both measured 2026-12-17
    assert_eq!(version_note(Some("0.166.0")), None);
    assert_eq!(version_note(Some("0.178.0")), None);
    assert!(
        version_note(Some("0.157.4"))
            .unwrap()
            .contains("older than canopy is tested with (0.158.0 up to 0.179.0)")
    );
    assert!(
        version_note(Some("0.179.0"))
            .unwrap()
            .contains("newer than canopy is tested with")
    );
    assert!(
        version_note(Some("1.0.0"))
            .unwrap()
            .contains("codex 1.0.0 is newer")
    );
    assert!(
        version_note(None)
            .unwrap()
            .contains("did not say its version")
    );
}

/* ---------- the process and the thread ---------- */

#[test]
fn the_app_server_gets_the_config_flags_from_the_extra_box_and_nothing_else() {
    assert_eq!(
        config_flags("-c a=1 --search --enable x -m o3 --config=b=2 --disable"),
        strings(&["-c", "a=1", "--enable", "x", "--config", "b=2"])
    );
    assert_eq!(
        app_server_args("-c 'k=\"v w\"'", None),
        strings(&["app-server", "--listen", "stdio://", "-c", "k=\"v w\""])
    );
}

#[test]
fn canopys_server_rides_as_c_lines_after_the_box_with_a_path_and_no_token_fr_038() {
    let mcp = McpLaunch {
        command: "/opt/bun".into(),
        args: strings(&[
            "/app/bin/canopy-mcp.ts",
            "mcp",
            "--run-config",
            "/c/run-tools/a\"b.mcp.json",
        ]),
    };
    assert_eq!(
        app_server_args("-c a=1", Some(&mcp)),
        strings(&[
            "app-server",
            "--listen",
            "stdio://",
            "-c",
            "a=1",
            "-c",
            "mcp_servers.canopy.command=\"/opt/bun\"",
            "-c",
            "mcp_servers.canopy.args=[\"/app/bin/canopy-mcp.ts\", \"mcp\", \"--run-config\", \"/c/run-tools/a\\\"b.mcp.json\"]",
            "-c",
            "mcp_servers.canopy.default_tools_approval_mode=\"approve\"",
        ])
    );
    assert_eq!(
        app_server_args("", None),
        strings(&["app-server", "--listen", "stdio://"])
    );
}

fn no_questions() -> ThreadOptions {
    ThreadOptions::default()
}

#[test]
fn ask_mode_asks_for_every_command_and_edit_canopys_rules_have_to_judge_yolo_is_the_bypass_pair() {
    assert_eq!(
        Value::Object(thread_params("/r", &agent(), &no_questions())),
        json!({"cwd": "/r", "approvalPolicy": "untrusted", "sandbox": "read-only"})
    );
    let mut rules = git_read();
    rules.push("Edit".into());
    assert_eq!(
        Value::Object(thread_params(
            "/r",
            &agent(),
            &ThreadOptions {
                rules,
                ..Default::default()
            }
        )),
        json!({"cwd": "/r", "approvalPolicy": "untrusted", "sandbox": "workspace-write"})
    );
    let yolo = thread_params(
        "/r",
        &agent_with(&[("yolo", json!(true)), ("model", json!("gpt-x"))]),
        &ThreadOptions {
            rules: strings(&["Edit"]),
            ..Default::default()
        },
    );
    assert_eq!(
        Value::Object(yolo),
        json!({"cwd": "/r", "model": "gpt-x", "approvalPolicy": "never", "sandbox": "danger-full-access"})
    );
}

#[test]
fn thread_start_selects_a_named_provider_and_ignores_default_or_malformed_ids() {
    let p = |provider: &str| {
        thread_params(
            "/r",
            &agent_with(&[("provider", json!(provider))]),
            &no_questions(),
        )
    };
    assert_eq!(p("team_1").get("modelProvider"), Some(&json!("team_1")));
    assert_eq!(p("default").get("modelProvider"), None);
    assert_eq!(p("bad provider").get("modelProvider"), None);
}

#[test]
fn only_a_bare_edit_write_or_multiedit_rule_opens_the_sandbox_for_writing() {
    assert!(!allows_edits(&git_read()));
    assert!(allows_edits(&strings(&["Write"])));
    assert!(allows_edits(&strings(&["MultiEdit"])));
    // a rule scoped to paths is one canopy cannot honour, so it opens nothing
    assert!(!allows_edits(&strings(&["Edit(src/**)"])));
    let ask = ThreadPolicy {
        approval_policy: "untrusted".into(),
        sandbox: "read-only".into(),
    };
    assert_eq!(thread_policy(false, &strings(&["Bash(bun test:*)"])), ask);
    assert_eq!(thread_policy(false, &[]), ask);
}

#[test]
fn questions_ride_in_the_threads_own_config_a_claude_model_alias_is_left_out() {
    let p = thread_params(
        "/r",
        &agent_with(&[("model", json!("opus"))]),
        &ThreadOptions {
            ask_questions: true,
            ..Default::default()
        },
    );
    assert_eq!(p.get("model"), None);
    assert_eq!(
        p.get("config"),
        Some(&json!({
            "features.default_mode_request_user_input": true,
            "suppress_unstable_features_warning": true,
        }))
    );
    assert!(
        p["developerInstructions"]
            .as_str()
            .unwrap()
            .contains("request_user_input")
    );
}

#[test]
fn a_policy_override_replaces_only_what_it_names() {
    let p = thread_params(
        "/r",
        &agent(),
        &ThreadOptions {
            policy: Some(PolicyOverride {
                sandbox: Some("danger-full-access".into()),
                approval_policy: None,
            }),
            ..Default::default()
        },
    );
    assert_eq!(p["approvalPolicy"], json!("untrusted"));
    assert_eq!(p["sandbox"], json!("danger-full-access"));
}

#[test]
fn canopys_own_variables_ride_in_the_threads_config_for_the_commands_codex_runs() {
    assert_eq!(
        canopy_env(&env(&[
            ("CANOPY_RUN", "r1"),
            ("CANOPY_BACKEND", "mini"),
            ("FAKE_X", "y"),
            ("CANOPY_BAD-NAME", "z"),
            ("CANOPY_NL", "a\nb"),
        ])),
        env(&[("CANOPY_RUN", "r1"), ("CANOPY_BACKEND", "mini")])
    );
    let p = thread_params(
        "/r",
        &agent(),
        &ThreadOptions {
            ask_questions: true,
            env: env(&[("CANOPY_RUN", "r1"), ("PATH", "/bin")]),
            ..Default::default()
        },
    );
    assert_eq!(
        p.get("config"),
        Some(&json!({
            "features.default_mode_request_user_input": true,
            "suppress_unstable_features_warning": true,
            "shell_environment_policy.set.CANOPY_RUN": "r1",
        }))
    );
    assert_eq!(
        Value::Object(thread_params(
            "/r",
            &agent(),
            &ThreadOptions {
                env: env(&[("CANOPY_REPO", "app")]),
                ..Default::default()
            }
        )),
        json!({
            "cwd": "/r",
            "approvalPolicy": "untrusted",
            "sandbox": "read-only",
            "config": { "shell_environment_policy.set.CANOPY_REPO": "app" },
        })
    );
}

#[test]
fn a_picture_sent_with_a_message_goes_as_an_input_of_its_own() {
    let dir = crate::paste::paste_dir();
    let text = format!("look\n\n@{dir}/r-1-a.png\n@{dir}/r-2-b.pdf\n@src/logo.png");
    assert_eq!(
        turn_params("t", &text, &agent())["input"],
        json!([
            { "type": "text", "text": text, "text_elements": [] },
            { "type": "localImage", "path": format!("{dir}/r-1-a.png") },
        ])
    );
}

#[test]
fn a_turn_carries_the_text_and_the_effort_unless_it_is_the_default() {
    assert_eq!(
        Value::Object(turn_params("t", "hi", &agent())),
        json!({"threadId": "t", "input": [{"type": "text", "text": "hi", "text_elements": []}]})
    );
    assert_eq!(
        turn_params("t", "hi", &agent_with(&[("effort", json!("high"))]))["effort"],
        json!("high")
    );
}

/* ---------- shell words ---------- */

#[test]
fn split_like_a_shell_quotes_honoured() {
    let w = |s: &str| shell_words(s);
    assert_eq!(
        w("git  status --short"),
        Some(strings(&["git", "status", "--short"]))
    );
    assert_eq!(
        w("git commit -m \"a; b | c\" -m 'it''s'"),
        Some(strings(&["git", "commit", "-m", "a; b | c", "-m", "its"]))
    );
    assert_eq!(
        w("git log --format='%h $x'"),
        Some(strings(&["git", "log", "--format=%h $x"]))
    );
    assert_eq!(
        w("echo \"a \\\"b\\\" \\$c\" d\\ e"),
        Some(strings(&["echo", "a \"b\" $c", "d e"]))
    );
    assert_eq!(
        w("git commit -m \"one\ntwo\""),
        Some(strings(&["git", "commit", "-m", "one\ntwo"]))
    );
    assert_eq!(w(""), Some(vec![]));
}

#[test]
fn anything_more_than_one_simple_command_is_refused() {
    for s in [
        "git status; rm -rf x",
        "git status && rm -rf x",
        "git status | sh",
        "git status & rm x",
        "git log $(rm -rf /)",
        "git log `rm -rf /`",
        "git log \"$(rm -rf /)\"",
        "echo \"$HOME\"",
        "git log > out",
        "git log < in",
        "(git status)",
        "{ git status; }",
        "git status\nrm x",
        "git status # c",
        "echo 'unclosed",
        "echo \"unclosed",
        "git status \\",
    ] {
        assert_eq!(shell_words(s), None, "{s}");
    }
}

#[test]
fn codexs_shell_wrapper_comes_off_including_a_script_with_quotes_of_its_own() {
    assert_eq!(
        command_words("/bin/sh -lc 'git status --short'"),
        Some(strings(&["git", "status", "--short"]))
    );
    assert_eq!(
        command_words("bash -c 'bun test'"),
        Some(strings(&["bun", "test"]))
    );
    assert_eq!(
        command_words("/usr/bin/zsh -lc 'git diff'"),
        Some(strings(&["git", "diff"]))
    );
    // shlex quotes a script holding a single quote in pieces
    assert_eq!(
        command_words("/bin/sh -lc 'git commit -m \"it'\"'\"'s\"'"),
        Some(strings(&["git", "commit", "-m", "it's"]))
    );
    assert_eq!(
        command_words("git status"),
        Some(strings(&["git", "status"]))
    );
    assert_eq!(command_words("/bin/sh -lc 'git status; rm -rf x'"), None);
    assert_eq!(command_words("/bin/sh -lc ''"), None);
    assert_eq!(unwrap_shell("/bin/sh -lc 'touch $HOME/x'"), "touch $HOME/x");
    assert_eq!(unwrap_shell("git status"), "git status");
}

/* ---------- allowed tools, enforced by canopy ---------- */

#[test]
fn rules_as_canopy_reads_them() {
    assert_eq!(
        parse_rule("Bash(git status:*)"),
        Some(ToolRule::Bash {
            words: strings(&["git", "status"]),
            prefix: true
        })
    );
    assert_eq!(
        parse_rule("Bash(bun install)"),
        Some(ToolRule::Bash {
            words: strings(&["bun", "install"]),
            prefix: false
        })
    );
    assert_eq!(
        parse_rule("Edit"),
        Some(ToolRule::Tool {
            name: "Edit".into()
        })
    );
    assert_eq!(parse_rule("Edit(src/**)"), None);
    assert_eq!(parse_rule("Bash($(x):*)"), None);
}

fn cmd(script: &str, cwd: Option<&str>) -> ApprovalFacts {
    ApprovalFacts::Command {
        command: Some(format!("/bin/sh -lc '{script}'")),
        cwd: cwd.map(String::from),
    }
}

#[test]
fn one_simple_command_matching_a_rules_words_is_accepted() {
    let g = git_read();
    assert!(auto_answer(&g, &cmd("git status --short", None), "/r"));
    assert!(auto_answer(&g, &cmd("git log -3 --oneline", None), "/r"));
    assert!(auto_answer(
        &g,
        &ApprovalFacts::Command {
            command: Some("git diff".into()),
            cwd: None
        },
        "/r"
    ));
    assert!(auto_answer(
        &strings(&["Bash(bun install)"]),
        &cmd("bun install", None),
        "/r"
    ));
    // in the repo or a folder under it
    assert!(auto_answer(&g, &cmd("git status", Some("/r")), "/r"));
    assert!(auto_answer(&g, &cmd("git status", Some("/r/sub/")), "/r/"));
    assert!(auto_answer(&g, &cmd("git status", Some("sub")), "/r"));
}

#[test]
fn a_bare_bash_covers_any_command_in_the_repo_compound_ones_too_and_none_outside_it() {
    let bash = strings(&["Bash"]);
    assert!(auto_answer(
        &bash,
        &cmd("bun --version && cat .canopy/eval.md | head -60", None),
        "/r"
    ));
    assert!(auto_answer(
        &bash,
        &ApprovalFacts::Command {
            command: None,
            cwd: None
        },
        "/r"
    ));
    assert!(!auto_answer(&bash, &cmd("ls", Some("/elsewhere")), "/r"));
    assert!(!auto_answer(&strings(&["Read"]), &cmd("ls", None), "/r"));
}

#[test]
fn a_covered_command_that_would_run_outside_the_repo_goes_to_the_human() {
    let g = git_read();
    assert!(!auto_answer(
        &g,
        &cmd("git status", Some("/elsewhere")),
        "/r"
    ));
    assert!(!auto_answer(
        &g,
        &cmd("git status", Some("/r/../etc")),
        "/r"
    ));
    assert!(!auto_answer(&g, &cmd("git status", Some("/rx")), "/r"));
    assert!(!auto_answer(&g, &cmd("git status", Some("..")), "/r"));
    assert!(within("/r/a", "/r"));
    assert!(within("/r", "/r/"));
    assert!(!within("/r2", "/r"));
    assert!(within("/anything", "/"));
}

#[test]
fn a_commands_folder_is_judged_on_disk_too_a_symlink_out_of_the_repo_is_outside() {
    let dir = tempfile::Builder::new()
        .prefix("canopy-codex-cwd-")
        .tempdir()
        .unwrap();
    let base = dir.path().canonicalize().unwrap();
    let repo = base.join("repo");
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    std::fs::create_dir(base.join("out")).unwrap();
    std::os::unix::fs::symlink(base.join("out"), repo.join("link")).unwrap();
    let r = repo.to_str().unwrap();
    let at = |cwd: Option<String>| ApprovalFacts::Command {
        command: Some("git status".into()),
        cwd,
    };
    let p = |x: &std::path::Path| Some(x.to_string_lossy().into_owned());
    assert!(runs_inside(&at(None), r));
    assert!(runs_inside(&at(p(&repo.join("sub"))), r));
    assert!(!runs_inside(&at(p(&repo.join("link"))), r));
    // a folder that is not there yet is judged by its words
    assert!(runs_inside(&at(p(&repo.join("new"))), r));
    assert!(!runs_inside(&at(p(&base.join("gone"))), r));
    assert!(runs_inside(&ApprovalFacts::Other, r));
}

#[test]
fn anything_chained_substituted_or_piped_or_off_the_rules_goes_to_the_human() {
    let g = git_read();
    assert!(!auto_answer(&g, &cmd("git status; rm -rf x", None), "/r"));
    assert!(!auto_answer(&g, &cmd("git status && rm -rf x", None), "/r"));
    assert!(!auto_answer(
        &g,
        &ApprovalFacts::Command {
            command: Some("/bin/sh -lc 'git log $(rm -rf /)'".into()),
            cwd: None
        },
        "/r"
    ));
    assert!(!auto_answer(&g, &cmd("git status | sh", None), "/r"));
    assert!(!auto_answer(&g, &cmd("git push", None), "/r"));
    assert!(!auto_answer(&g, &cmd("git statusx", None), "/r"));
    assert!(!auto_answer(&g, &cmd("FOO=1 git status", None), "/r"));
    assert!(!auto_answer(
        &strings(&["Bash(bun install)"]),
        &cmd("bun install left-pad", None),
        "/r"
    ));
    assert!(!auto_answer(
        &g,
        &ApprovalFacts::Command {
            command: None,
            cwd: None
        },
        "/r"
    ));
    assert!(!auto_answer(&g, &ApprovalFacts::Other, "/r"));
}

#[test]
fn a_file_change_is_accepted_when_the_rules_edit_and_every_path_is_in_the_repo() {
    let change = |paths: Option<&[&str]>, grant: Option<&str>| ApprovalFacts::FileChange {
        paths: paths.map(strings),
        grant_root: grant.map(String::from),
    };
    let edit = strings(&["Edit"]);
    assert!(auto_answer(
        &edit,
        &change(Some(&["/r/a.ts", "b/c.ts"]), None),
        "/r"
    ));
    assert!(auto_answer(
        &strings(&["Write"]),
        &change(Some(&["/r/a.ts"]), None),
        "/r/"
    ));
    assert!(!auto_answer(
        &edit,
        &change(Some(&["/r/../etc/passwd"]), None),
        "/r"
    ));
    assert!(!auto_answer(
        &edit,
        &change(Some(&["/rx/a.ts"]), None),
        "/r"
    ));
    assert!(!auto_answer(
        &edit,
        &change(Some(&["/r/a.ts"]), Some("/")),
        "/r"
    ));
    assert!(!auto_answer(&edit, &change(None, None), "/r"));
    assert!(!auto_answer(
        &strings(&["Edit(src/**)"]),
        &change(Some(&["/r/src/a.ts"]), None),
        "/r"
    ));
    assert!(!auto_answer(
        &git_read(),
        &change(Some(&["/r/a.ts"]), None),
        "/r"
    ));
}

#[test]
fn what_an_approval_is_judged_by() {
    let m = "item/commandExecution/requestApproval";
    assert_eq!(
        approval_facts(m, &o(json!({"command": "git status"})), None),
        ApprovalFacts::Command {
            command: Some("git status".into()),
            cwd: None
        }
    );
    assert_eq!(
        approval_facts(
            m,
            &o(json!({"command": "git status", "cwd": "/r/sub"})),
            None
        ),
        ApprovalFacts::Command {
            command: Some("git status".into()),
            cwd: Some("/r/sub".into())
        }
    );
    assert_eq!(
        approval_facts(
            m,
            &o(json!({"networkApprovalContext": {"host": "x"}})),
            None
        ),
        ApprovalFacts::Other
    );
    assert_eq!(
        approval_facts(m, &o(json!({"kind": "writeStdin", "command": "cat"})), None),
        ApprovalFacts::Other
    );
    let item = o(
        json!({"changes": [{"path": "/r/a", "kind": {"type": "update", "move_path": "/r/b"}, "diff": ""}]}),
    );
    assert_eq!(
        approval_facts("item/fileChange/requestApproval", &Map::new(), Some(&item)),
        ApprovalFacts::FileChange {
            paths: Some(strings(&["/r/a", "/r/b"])),
            grant_root: None
        }
    );
}

/* ---------- items as steps ---------- */

fn command(extra: Value) -> Map<String, Value> {
    let mut m = o(json!({
        "type": "commandExecution", "id": "c", "command": "/bin/sh -lc 'git status --short'",
        "status": "inProgress", "aggregatedOutput": null, "exitCode": null,
    }));
    for (k, v) in o(extra) {
        m.insert(k, v);
    }
    m
}

fn rt(name: &str, title: &str, status: ToolStatus) -> RunTool {
    RunTool {
        name: name.into(),
        title: title.into(),
        status,
        output: None,
        paths: None,
        touches_unknown: false,
    }
}

#[test]
fn a_command_is_bash_titled_by_its_script_its_exit_judging_it() {
    assert_eq!(
        item_tool(&command(json!({})), Phase::Started, "/r"),
        Some(rt("Bash", "git status --short", ToolStatus::Running))
    );
    assert_eq!(
        item_tool(
            &command(json!({"command": "/bin/sh -lc 'touch x.ts'"})),
            Phase::Started,
            "/r"
        )
        .unwrap()
        .paths,
        Some(strings(&["x.ts"]))
    );
    assert!(
        item_tool(
            &command(json!({"command": "/bin/sh -lc 'bash -c ls'"})),
            Phase::Started,
            "/r"
        )
        .unwrap()
        .touches_unknown
    );
    let mut ok = rt("Bash", "git status --short", ToolStatus::Ok);
    ok.output = Some("M a".into());
    assert_eq!(
        item_tool(
            &command(json!({"status": "completed", "exitCode": 0, "aggregatedOutput": " M a\n"})),
            Phase::Completed,
            "/r"
        ),
        Some(ok)
    );
    assert_eq!(
        item_tool(
            &command(json!({"status": "completed", "exitCode": 2})),
            Phase::Completed,
            "/r"
        )
        .unwrap()
        .status,
        ToolStatus::Error
    );
    let declined = item_tool(
        &command(json!({"status": "declined"})),
        Phase::Completed,
        "/r",
    )
    .unwrap();
    assert_eq!(
        (declined.status, declined.output.as_deref()),
        (ToolStatus::Error, Some("declined"))
    );
    let long = item_tool(
        &command(json!({"status": "failed", "aggregatedOutput": "x".repeat(2500)})),
        Phase::Completed,
        "/r",
    )
    .unwrap();
    assert!(
        long.output
            .unwrap()
            .starts_with(&format!("{}\n… (500 more characters)", "x".repeat(2000)))
    );
}

#[test]
fn a_command_item_uses_its_validated_absolute_cwd_when_collecting_touched_paths() {
    let script = "/bin/sh -lc 'touch x.ts'";
    let paths = |cwd: &str| {
        item_tool(
            &command(json!({"command": script, "cwd": cwd})),
            Phase::Started,
            "/r",
        )
        .unwrap()
        .paths
    };
    assert_eq!(paths("/r/src"), Some(strings(&["src/x.ts"])));
    assert_eq!(paths("/tmp"), Some(strings(&["/tmp/x.ts"])));
    assert_eq!(paths("relative"), Some(strings(&["x.ts"])));
}

#[test]
fn a_file_change_is_edit_named_by_its_paths_its_diff_as_the_output() {
    let fc = |changes: Value, status: &str| {
        o(json!({"type": "fileChange", "id": "f", "changes": changes, "status": status}))
    };
    let upd = |path: &str, mv: Option<&str>| json!({"path": path, "kind": {"type": "update", "move_path": mv}, "diff": "-a\n+b"});
    let mut want = rt("Edit", "edit src/a.ts", ToolStatus::Ok);
    want.paths = Some(strings(&["src/a.ts"]));
    want.output = Some("src/a.ts\n-a\n+b".into());
    assert_eq!(
        item_tool(
            &fc(json!([upd("/r/src/a.ts", None)]), "completed"),
            Phase::Completed,
            "/r"
        ),
        Some(want)
    );
    let title = |changes: Value| {
        item_tool(&fc(changes, "completed"), Phase::Completed, "/r")
            .unwrap()
            .title
    };
    assert_eq!(
        title(json!([{"path": "/r/n.ts", "kind": {"type": "add"}, "diff": "+x"}])),
        "write n.ts"
    );
    assert_eq!(
        title(json!([{"path": "/r/n.ts", "kind": {"type": "delete"}, "diff": ""}])),
        "delete n.ts"
    );
    assert_eq!(title(json!([upd("/r/a", Some("/r/b"))])), "move a to b");
    assert_eq!(
        title(json!([
            upd("/r/a", None),
            upd("/r/b", None),
            upd("/r/c", None),
            upd("/r/d", None)
        ])),
        "edit a, b and 2 more"
    );
    assert_eq!(
        item_tool(
            &fc(json!([upd("/r/a", Some("/r/b"))]), "completed"),
            Phase::Completed,
            "/r"
        )
        .unwrap()
        .paths,
        Some(strings(&["a", "b"]))
    );
    let mut running = rt("Edit", "edit a", ToolStatus::Running);
    running.paths = Some(strings(&["a"]));
    assert_eq!(
        item_tool(
            &fc(json!([upd("/r/a", None)]), "inProgress"),
            Phase::Started,
            "/r"
        ),
        Some(running)
    );
}

#[test]
fn mcp_calls_searches_and_the_rest() {
    let mut mcp = rt("mcp__gh__get_issue", "gh get_issue o/r", ToolStatus::Ok);
    mcp.output = Some("issue body".into());
    assert_eq!(
        item_tool(
            &o(json!({
                "type": "mcpToolCall", "id": "m", "server": "gh", "tool": "get_issue", "status": "completed",
                "arguments": {"repo": "o/r"}, "result": {"content": [{"type": "text", "text": "issue body"}]}, "error": null,
            })),
            Phase::Completed,
            "/r"
        ),
        Some(mcp)
    );
    assert_eq!(
        item_tool(
            &o(json!({"type": "webSearch", "id": "w", "query": "bun spawn"})),
            Phase::Started,
            "/r"
        ),
        Some(rt("WebSearch", "web search bun spawn", ToolStatus::Running))
    );
    assert_eq!(
        item_tool(
            &o(json!({"type": "webSearch", "id": "w", "query": "q"})),
            Phase::Completed,
            "/r"
        )
        .unwrap()
        .status,
        ToolStatus::Ok
    );
    assert_eq!(
        item_tool(
            &o(json!({"type": "reasoning", "id": "x", "summary": [], "content": []})),
            Phase::Completed,
            "/r"
        ),
        None
    );
    assert_eq!(
        item_tool(
            &o(json!({"type": "agentMessage", "id": "x", "text": "hi"})),
            Phase::Completed,
            "/r"
        ),
        None
    );
}

/* ---------- approvals and questions ---------- */

#[test]
fn a_commands_prompt_shows_the_script_where_it_runs_when_elsewhere_and_why() {
    let m = "item/commandExecution/requestApproval";
    let p = approval_prompt(
        m,
        &o(
            json!({"command": "/bin/sh -lc 'git push'", "cwd": "/other", "reason": "needs the network"}),
        ),
        None,
        "/r",
    );
    assert_eq!(
        p,
        PermissionAsk {
            tool: "Bash".into(),
            title: "git push".into(),
            detail: "git push\n\nin /other\n\nneeds the network".into(),
            description: Some("needs the network".into()),
            command: Some("git push".into()),
            cwd: Some("/other".into()),
            paths: None,
            no_rule: Some(NOT_PLAIN.into()),
        }
    );
    // the sandbox's retry line is not the agent's reason
    assert_eq!(
        approval_prompt(
            m,
            &o(json!({"command": "ls", "reason": "command failed; retry without sandbox?"})),
            None,
            "/r"
        )
        .description,
        None
    );
    let net = approval_prompt(
        m,
        &o(json!({"networkApprovalContext": {"host": "npmjs.org", "protocol": "https"}})),
        None,
        "/r",
    );
    assert_eq!(
        (net.tool.as_str(), net.title.as_str()),
        ("Network", "network access to npmjs.org")
    );
}

#[test]
fn a_file_changes_prompt_takes_its_paths_and_diff_from_the_item_seen_before_it() {
    let item = o(
        json!({"changes": [{"path": "/r/a.ts", "kind": {"type": "update", "move_path": null}, "diff": "-a\n+b"}]}),
    );
    assert_eq!(
        approval_prompt(
            "item/fileChange/requestApproval",
            &o(json!({"grantRoot": "/etc"})),
            Some(&item),
            "/r"
        ),
        PermissionAsk {
            tool: "Edit".into(),
            title: "edit a.ts, and write access under /etc".into(),
            detail:
                "a.ts\n-a\n+b\n\nalso asks to write anywhere under /etc for the rest of the run"
                    .into(),
            description: None,
            command: None,
            cwd: None,
            paths: Some(strings(&["/r/a.ts"])),
            no_rule: Some(NOT_PLAIN.into()),
        }
    );
    let perms = approval_prompt(
        "item/permissions/requestApproval",
        &o(
            json!({"permissions": {"network": {"enabled": true}, "fileSystem": {"write": ["/r/out"]}}}),
        ),
        None,
        "/r",
    );
    assert_eq!(
        (perms.tool.as_str(), perms.title.as_str()),
        ("Permissions", "more access: network, write out")
    );
}

#[test]
fn a_sandbox_escalation_and_an_older_approval_are_marked_no_remembered_rule_answers_them() {
    let m = "item/commandExecution/requestApproval";
    let esc = approval_prompt(
        m,
        &o(json!({"command": "ls", "reason": "command failed; retry without sandbox?"})),
        None,
        "/r",
    );
    assert_eq!(
        (esc.tool.as_str(), esc.command.as_deref()),
        ("Bash", Some("ls"))
    );
    assert!(esc.no_rule.unwrap().contains("sandbox"));
    let legacy = approval_prompt(
        "execCommandApproval",
        &o(json!({"command": ["ls"], "cwd": "/r"})),
        None,
        "/r",
    );
    assert!(legacy.no_rule.is_some());
    let patch = approval_prompt(
        "applyPatchApproval",
        &o(json!({"fileChanges": {"/r/a.ts": {"type": "update", "unified_diff": ""}}})),
        None,
        "/r",
    );
    assert!(patch.no_rule.is_some());
    let plain = approval_prompt(m, &o(json!({"command": "ls", "cwd": "/r"})), None, "/r");
    assert_eq!(plain.no_rule, None);
}

#[test]
fn a_remembered_rule_answers_only_what_codex_plainly_asks_inside_its_sandbox_anything_else_fails_closed()
 {
    let m = "item/commandExecution/requestApproval";
    let no_rule = |method: &str, params: Value, item: Option<Map<String, Value>>| {
        approval_prompt(method, &o(params), item.as_ref(), "/r").no_rule
    };
    let np = Some(NOT_PLAIN.to_string());
    assert_eq!(
        no_rule(m, json!({"command": "ls", "cwd": "/r"}), None),
        None
    );
    assert_eq!(
        no_rule(
            m,
            json!({"command": "ls", "kind": "command", "reason": null, "approvalId": null}),
            None
        ),
        None
    );
    assert_eq!(
        no_rule(
            m,
            json!({"command": "ls", "reason": "needs to write outside the workspace"}),
            None
        ),
        np
    );
    assert!(
        no_rule(
            m,
            json!({"command": "ls", "reason": "Command failed; RETRY WITHOUT SANDBOX?"}),
            None
        )
        .unwrap()
        .contains("sandbox")
    );
    assert_eq!(
        no_rule(m, json!({"command": "ls", "approvalId": "u-1"}), None),
        np
    );
    assert_eq!(
        no_rule(m, json!({"command": "ls", "kind": "writeStdin"}), None),
        np
    );
    assert_eq!(
        no_rule(m, json!({"command": "ls", "kind": "somethingNew"}), None),
        np
    );
    assert_eq!(
        no_rule(
            m,
            json!({"command": "ls", "proposedNetworkPolicyAmendments": [{"host": "a.com"}]}),
            None
        ),
        np
    );
    assert_eq!(
        no_rule(
            m,
            json!({"command": "ls", "additionalPermissions": {"network": null}}),
            None
        ),
        np
    );
    // a field this canopy does not know may be how a later codex says it
    assert_eq!(
        no_rule(m, json!({"command": "ls", "escalate": true}), None),
        np
    );
    assert_eq!(
        no_rule(
            m,
            json!({"threadId": "t", "turnId": "u", "itemId": "i", "startedAtMs": 1, "environmentId": null, "command": "ls", "cwd": "/r", "commandActions": [], "proposedExecpolicyAmendment": null, "kind": "command"}),
            None
        ),
        None
    );
    // the request as 0.166 and 0.178 send it: the answers on offer come
    // with it, and they are the ones canopy knows
    assert_eq!(
        no_rule(
            m,
            json!({"kind": "command", "threadId": "t", "turnId": "u", "itemId": "i", "startedAtMs": 1, "environmentId": "local",
                "command": "/bin/zsh -lc 'touch a.txt'", "cwd": "/r", "commandActions": [{"type": "unknown", "command": "touch a.txt"}],
                "proposedExecpolicyAmendment": ["touch", "a.txt"],
                "availableDecisions": ["accept", {"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["touch", "a.txt"]}}, "cancel"]}),
            None
        ),
        None
    );
    assert_eq!(
        no_rule(
            m,
            json!({"command": "ls", "availableDecisions": ["accept", "acceptForSession", "decline", "cancel"]}),
            None
        ),
        None
    );
    // an answer canopy has never seen, by name or by shape
    assert_eq!(
        no_rule(
            m,
            json!({"command": "ls", "availableDecisions": ["accept", {"applyNetworkPolicyAmendment": {"host": "a.com"}}]}),
            None
        ),
        np
    );
    assert_eq!(
        no_rule(
            m,
            json!({"command": "ls", "availableDecisions": ["accept", "acceptOutsideSandbox"]}),
            None
        ),
        np
    );
    assert_eq!(
        no_rule(
            m,
            json!({"command": "ls", "availableDecisions": {"accept": true}}),
            None
        ),
        np
    );
    let item = || {
        Some(o(
            json!({"changes": [{"path": "/r/a.ts", "kind": {"type": "update", "move_path": null}, "diff": ""}]}),
        ))
    };
    let f = "item/fileChange/requestApproval";
    assert_eq!(no_rule(f, json!({}), item()), None);
    assert_eq!(
        no_rule(f, json!({"reason": "extra write access"}), item()),
        np
    );
    assert_eq!(
        no_rule(
            f,
            json!({"threadId": "t", "turnId": "u", "itemId": "i", "startedAtMs": 1}),
            item()
        ),
        None
    );
    assert_eq!(no_rule(f, json!({"writeAnywhere": true}), item()), np);
}

#[test]
fn a_command_asking_to_leave_the_sandbox_gets_a_note_nothing_else_does() {
    let m = "item/commandExecution/requestApproval";
    assert!(
        escalation_note(
            m,
            &o(json!({"reason": "command failed; retry without sandbox?"}))
        )
        .unwrap()
        .contains("asks to run outside it")
    );
    assert_eq!(
        escalation_note(m, &o(json!({"reason": "needs the network"}))),
        None
    );
    assert_eq!(escalation_note(m, &Map::new()), None);
    assert_eq!(
        escalation_note(
            "item/fileChange/requestApproval",
            &o(json!({"reason": "command failed; retry without sandbox?"}))
        ),
        None
    );
}

#[test]
fn answers_as_decisions() {
    let m = "item/commandExecution/requestApproval";
    let none = Map::new();
    assert_eq!(
        approval_reply(m, &none, &RunAnswer::allow(), false),
        json!({"decision": "accept"})
    );
    assert_eq!(
        approval_reply(m, &none, &RunAnswer::AllowAll, false),
        json!({"decision": "acceptForSession"})
    );
    // measured: a sandbox escalation offers accept and cancel, not acceptForSession
    assert_eq!(
        approval_reply(
            m,
            &o(json!({"availableDecisions": ["accept", "cancel"]})),
            &RunAnswer::AllowAll,
            false
        ),
        json!({"decision": "accept"})
    );
    assert_eq!(
        approval_reply(m, &none, &RunAnswer::deny(), false),
        json!({"decision": "decline"})
    );
    assert_eq!(
        approval_reply(m, &none, &RunAnswer::deny(), true),
        json!({"decision": "cancel"})
    );
    assert_eq!(
        approval_reply(
            "item/fileChange/requestApproval",
            &none,
            &RunAnswer::allow(),
            false
        ),
        json!({"decision": "accept"})
    );
    assert_eq!(
        approval_reply(
            "item/permissions/requestApproval",
            &o(json!({"permissions": {"network": {"enabled": true}, "fileSystem": null}})),
            &RunAnswer::AllowAll,
            false
        ),
        json!({"permissions": {"network": {"enabled": true}}, "scope": "session"})
    );
    assert_eq!(
        approval_reply(
            "item/permissions/requestApproval",
            &none,
            &RunAnswer::deny(),
            false
        ),
        json!({"permissions": {}, "scope": "turn"})
    );
    assert_eq!(
        approval_reply("execCommandApproval", &none, &RunAnswer::AllowAll, false),
        json!({"decision": "approved_for_session"})
    );
    assert_eq!(
        approval_reply("applyPatchApproval", &none, &RunAnswer::deny(), false),
        json!({"decision": {"denied": {"rejection": "The user declined this in canopy."}}})
    );
}

#[test]
fn questions_keep_their_ids_answers_go_back_under_them() {
    let (questions, ids) = question_prompt(&o(json!({"questions": [
        {"id": "a", "header": "Pick", "question": "Which?", "isOther": false, "isSecret": false, "options": [{"label": "x", "description": ""}]},
        {"id": "b", "header": "Again", "question": "Which?", "isOther": true, "isSecret": false, "options": null},
        {"id": "c", "header": "Key", "question": "Token?", "isOther": true, "isSecret": true, "options": null},
    ]})));
    assert_eq!(ids, strings(&["a", "b", "c"]));
    let texts: Vec<&str> = questions.iter().map(|q| q.question.as_str()).collect();
    assert_eq!(
        texts,
        [
            "Which?",
            "Which? (2)",
            "Token? (the answer will show in canopy's timeline)"
        ]
    );
    assert!(questions[1].options.is_empty());
    let answers = o(json!({
        "Which?": "x", "Which? (2)": "y", "Token? (the answer will show in canopy's timeline)": "t",
    }));
    assert_eq!(
        question_reply(&questions, &ids, &RunAnswer::Answers { answers }),
        json!({"answers": {"a": {"answers": ["x"]}, "b": {"answers": ["y"]}, "c": {"answers": ["t"]}}})
    );
    let dismissed = question_reply(&questions, &ids, &RunAnswer::deny());
    assert!(
        dismissed["answers"]["a"]["answers"][0]
            .as_str()
            .unwrap()
            .contains("closed the question without answering")
    );
}

#[test]
fn a_deny_with_its_own_message_says_it_to_a_question_and_to_an_approval() {
    let (questions, ids) = question_prompt(&o(
        json!({"questions": [{"id": "a", "header": "Pick", "question": "Which?", "isOther": true, "isSecret": false, "options": null}]}),
    ));
    let deny = RunAnswer::deny_with("finish within your tools");
    assert_eq!(
        question_reply(&questions, &ids, &deny),
        json!({"answers": {"a": {"answers": ["finish within your tools"]}}})
    );
    assert_eq!(
        approval_reply("applyPatchApproval", &Map::new(), &deny, false),
        json!({"decision": {"denied": {"rejection": "finish within your tools"}}})
    );
}

/* ---------- the result ---------- */

#[test]
fn a_messages_questions_become_a_prompt_and_their_answer_one_text() {
    let raw = [
        json!({"title": " Which fruit? ", "options": ["Apple", "Pear", ""]}),
        json!({"title": "Why?", "options": null}),
        json!({"title": "Which fruit?"}),
        json!({"title": ""}),
        json!("not a question"),
    ];
    let questions = message_questions(&raw);
    assert_eq!(
        serde_json::to_value(&questions).unwrap(),
        json!([
            {"question": "Which fruit?", "header": "", "multiSelect": false,
                "options": [{"label": "Apple", "description": ""}, {"label": "Pear", "description": ""}]},
            {"question": "Why?", "header": "", "options": [], "multiSelect": false},
            {"question": "Which fruit? (2)", "header": "", "options": [], "multiSelect": false},
        ])
    );
    let answers = |v: Value| RunAnswer::Answers { answers: o(v) };
    // one question is answered with the answer alone
    assert_eq!(
        message_answer(&questions[..1], &answers(json!({"Which fruit?": " Pear "}))),
        "Pear"
    );
    // several say which answer is whose, and leave out the ones not given
    assert_eq!(
        message_answer(
            &questions,
            &answers(json!({"Which fruit?": "Pear", "Why?": "", "Which fruit? (2)": "Apple"}))
        ),
        "Which fruit?: Pear\nWhich fruit? (2): Apple"
    );
    // nothing answered is a closed question, and a deny's own words go as they are
    assert_eq!(message_answer(&questions, &answers(json!({}))), DISMISSED);
    assert_eq!(message_answer(&questions, &RunAnswer::deny()), DISMISSED);
    assert_eq!(
        message_answer(&questions, &RunAnswer::deny_with("no one is here")),
        "no one is here"
    );
}

#[test]
fn a_completed_turn_a_failed_one_and_an_interrupted_one() {
    let tokens = tokens_of(Some(&json!({
        "totalTokens": 9, "inputTokens": 7, "cachedInputTokens": 3, "cacheWriteInputTokens": 0,
        "outputTokens": 2, "reasoningOutputTokens": 1,
    })));
    let want = RunTokens {
        input: 7.0,
        cached_input: 3.0,
        output: 2.0,
        reasoning: 1.0,
        total: 9.0,
    };
    assert_eq!(tokens, Some(want));
    let (ok, problem) = turn_result(
        &o(json!({"status": "completed", "durationMs": 42})),
        "done",
        "x",
        1.0,
        tokens,
        5.0,
    );
    // a zero cost rides along for pages older than harnesses
    assert_eq!(
        serde_json::to_value(&ok).unwrap(),
        json!({"text": "done", "costUsd": 0, "durationMs": 42, "turns": 1, "tokens": {"input": 7, "cachedInput": 3, "output": 2, "reasoning": 1, "total": 9}})
    );
    assert_eq!(problem, None);
    let (failed, problem) = turn_result(
        &o(
            json!({"status": "failed", "durationMs": null, "error": {"message": "usage limit reached", "additionalDetails": "try later"}}),
        ),
        "",
        "",
        2.0,
        None,
        5.0,
    );
    assert_eq!(problem.as_deref(), Some("usage limit reached\ntry later"));
    assert_eq!(failed.duration_ms, 5.0);
    assert_eq!(
        turn_result(&o(json!({"status": "interrupted"})), "", "", 1.0, None, 0.0)
            .1
            .as_deref(),
        Some("the turn was interrupted")
    );
    // no message seen: the completed turn's own summary still has one
    let (from_items, _) = turn_result(
        &o(
            json!({"status": "completed", "items": [{"type": "agentMessage", "id": "m", "text": "ok"}]}),
        ),
        "",
        "",
        1.0,
        None,
        0.0,
    );
    assert_eq!(from_items.text, "ok");
}

/* ---------- the driver against the stand-in server ---------- */

#[derive(Default)]
struct Opts {
    chat: bool,
    agent: Vec<(&'static str, Value)>,
    allowed: Option<Vec<String>>,
    message: Option<&'static str>,
    grace_ms: Option<u64>,
    max_turns: Option<i64>,
    resume: Option<&'static str>,
    fork: bool,
    /// the driver's `drained`, and the wire's count of codex's lines
    probe: Option<DrainProbe>,
}

type Wire = Arc<StdMutex<Vec<(String, String)>>>;

struct Drive {
    ctx: Arc<RunCtx>,
    driver: CodexDriver,
    repo: String,
    log: String,
    _dir: tempfile::TempDir,
    wire: Wire,
    heard: Arc<StdMutex<Vec<crate::capacity::Heard>>>,
}

fn ended(r: &Run) -> bool {
    r.status.terminal()
}

impl Drive {
    async fn until(&self, pred: impl Fn(&Run) -> bool, what: &str) -> Run {
        let deadline = Instant::now() + Duration::from_millis(8_000);
        loop {
            let run = self.ctx.run();
            if pred(&run) {
                return run;
            }
            if Instant::now() > deadline {
                panic!(
                    "timed out waiting for {what}; run is {} {}",
                    run.status.word(),
                    run.error.unwrap_or_default()
                );
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn sent(&self) -> Vec<Map<String, Value>> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .split('\n')
            .filter(|l| !l.is_empty())
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter_map(|v| v.as_object().cloned())
            .collect()
    }

    async fn sent_eof(&self) -> Vec<Map<String, Value>> {
        let mut log = self.sent();
        for _ in 0..200 {
            if log.iter().any(|m| m.contains_key("eof")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            log = self.sent();
        }
        log
    }

    fn answer(&self, id: &str, a: RunAnswer) {
        self.ctx.answer(id, a).unwrap();
    }

    /// the runner's stop: a chat between turns ends, anything else stops
    fn stop(&self) {
        if self.ctx.status() == RunStatus::Idle {
            self.ctx.lock().ending = true;
        } else {
            self.ctx.lock().stopping = true;
            self.ctx.deny_all();
        }
        self.driver.stop();
    }

    /// what the runner's say() does before it hands the text on
    fn say(&self, text: &str) {
        {
            let mut st = self.ctx.lock();
            RunCtx::step_in(&mut st, crate::runtypes::NewStep::user(text));
            st.run.status = RunStatus::Working;
        }
        self.driver.say(text.into());
    }
}

fn drive(scenario: impl Fn(&str) -> Value, o: Opts) -> Drive {
    let dir = tempfile::Builder::new()
        .prefix("canopy-codex-")
        .tempdir()
        .unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let repo = repo.to_string_lossy().into_owned();
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let scenario_path = dir.path().join("scenario.json");
    std::fs::write(&scenario_path, scenario(&repo).to_string()).unwrap();
    let log = dir.path().join("log.jsonl").to_string_lossy().into_owned();
    let chat = o.chat;
    let run: Run = serde_json::from_value(json!({
        "id": "r1", "repoId": "repo", "action": if chat { "chat" } else { "ask" },
        "verb": if chat { "chat" } else { "ask" }, "progress": "working", "expectsChange": false,
        "chat": chat, "harness": "codex", "note": "", "status": "working",
        "startedAt": crate::types::now_ms(), "steps": [], "prompt": null
    }))
    .unwrap();
    let wire: Wire = Arc::default();
    let heard: Arc<StdMutex<Vec<crate::capacity::Heard>>> = Arc::default();
    let (w, h) = (wire.clone(), heard.clone());
    let probe = o.probe.clone();
    let ctx = RunCtx::new(
        run,
        RunCtxInit {
            wire: Some(Arc::new(move |d: WireDir, l: &str| {
                if let Some(p) = &probe {
                    p.tap(d);
                }
                let dir = if d == WireDir::In { "in" } else { "out" };
                w.lock().unwrap().push((dir.into(), l.into()));
            })),
            cwd: repo.clone(),
            agent: agent_with(&o.agent),
            spec: DriveSpec {
                allowed_tools: o.allowed.clone().unwrap_or_default(),
                max_turns: o.max_turns.unwrap_or(10),
                resume: o.resume.map(String::from),
                fork: o.fork,
                ..Default::default()
            },
            env: vec![
                (
                    "FAKE_CODEX_SCENARIO".into(),
                    scenario_path.to_string_lossy().into_owned(),
                ),
                ("FAKE_CODEX_LOG".into(), log.clone()),
            ],
            pass: None,
            stage: false,
            spawn: None,
            track: None,
            label: "Codex".into(),
            remember: None,
        },
        RunCtxHooks {
            heard: Some(Arc::new(move |_r: &Run, x: &crate::capacity::Heard| {
                h.lock().unwrap().push(*x)
            })),
            ..Default::default()
        },
    );
    let home = home.to_string_lossy().into_owned();
    let driver = CodexDriver::new(CodexOptions {
        command: Some(vec![bun_binary(), testdata("fake-codex-app-server.ts")]),
        grace_ms: Some(o.grace_ms.unwrap_or(3_000)),
        base_env: Some(vec![
            ("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into()),
            ("HOME".into(), home.clone()),
            ("CODEX_HOME".into(), format!("{home}/.codex")),
        ]),
        drained: o.probe.as_ref().map(DrainProbe::drained),
        ..Default::default()
    });
    driver.start(ctx.clone(), o.message.unwrap_or("do the thing").into());
    Drive {
        ctx,
        driver,
        repo,
        log,
        _dir: dir,
        wire,
        heard,
    }
}

fn reply_to(log: &[Map<String, Value>], id: i64) -> Option<Map<String, Value>> {
    log.iter()
        .find(|m| m.get("id") == Some(&json!(id)) && !m.contains_key("method"))
        .cloned()
}

fn result_of(log: &[Map<String, Value>], id: i64) -> Option<Value> {
    reply_to(log, id).and_then(|m| m.get("result").cloned())
}

fn requests(log: &[Map<String, Value>], method: &str) -> Vec<Map<String, Value>> {
    log.iter()
        .filter(|m| m.get("method").and_then(Value::as_str) == Some(method))
        .cloned()
        .collect()
}

fn agent_message(id: &str, text: &str, phase: &str) -> Value {
    json!({"notify": "item/completed", "params": {"threadId": "$THREAD", "turnId": "$TURN", "item": {"type": "agentMessage", "id": id, "text": text, "phase": phase}}})
}

fn final_message(id: &str, text: &str) -> Value {
    agent_message(id, text, "final_answer")
}

fn command_item(method: &str, id: &str, script: &str, extra: Value) -> Value {
    let started = method == "item/started";
    let mut item = o(json!({
        "type": "commandExecution", "id": id, "command": format!("/bin/sh -lc '{script}'"),
        "status": if started { "inProgress" } else { "completed" },
        "aggregatedOutput": null, "exitCode": if started { Value::Null } else { json!(0) },
    }));
    for (k, v) in o(extra) {
        item.insert(k, v);
    }
    json!({"notify": method, "params": {"threadId": "$THREAD", "turnId": "$TURN", "item": item}})
}

fn approval(id: &str, script: &str, extra: Value) -> Value {
    let mut params = o(json!({
        "kind": "command", "threadId": "$THREAD", "turnId": "$TURN", "itemId": id,
        "startedAtMs": 1, "environmentId": "local", "command": format!("/bin/sh -lc '{script}'"),
    }));
    for (k, v) in o(extra) {
        params.insert(k, v);
    }
    json!({"request": "item/commandExecution/requestApproval", "params": params})
}

fn no_wait(mut step: Value) -> Value {
    step["wait"] = json!(false);
    step
}

fn completed() -> Value {
    json!({"complete": "completed"})
}

fn notes(run: &Run) -> Vec<String> {
    run.steps
        .iter()
        .filter(|s| s.kind == StepKind::Note)
        .filter_map(|s| s.text.clone())
        .collect()
}

fn says(run: &Run, text: &str) -> bool {
    run.steps.iter().any(|s| s.text.as_deref() == Some(text))
}

fn texts(run: &Run) -> Vec<String> {
    run.steps
        .iter()
        .filter(|s| s.kind == StepKind::Text)
        .filter_map(|s| s.text.clone())
        .collect()
}

#[tokio::test]
async fn handshakes_runs_a_turn_into_steps_and_a_result_and_closes_the_server_after_a_job() {
    let d = drive(
        |repo| {
            let change = json!([{"path": format!("{repo}/a.ts"), "kind": {"type": "update", "move_path": null}, "diff": "@@\n-a\n+b"}]);
            json!({"turns": [[
                agent_message("m1", "Looking first.", "commentary"),
                command_item("item/started", "c1", "git status --short", json!({})),
                command_item("item/completed", "c1", "git status --short", json!({"aggregatedOutput": " M a.ts\n"})),
                {"notify": "item/started", "params": {"threadId": "$THREAD", "turnId": "$TURN", "item": {"type": "fileChange", "id": "f1", "status": "inProgress", "changes": change}}},
                {"notify": "item/completed", "params": {"threadId": "$THREAD", "turnId": "$TURN", "item": {"type": "fileChange", "id": "f1", "status": "completed", "changes": change}}},
                {"notify": "item/completed", "params": {"threadId": "$THREAD", "turnId": "$TURN", "item": {"type": "reasoning", "id": "r1", "summary": [], "content": []}}},
                // another thread's item (a sub-agent's) is not this run's
                final_message("m-other", "not mine"),
                {"notify": "item/completed", "params": {"threadId": "thr-other", "turnId": "x", "item": {"type": "agentMessage", "id": "mx", "text": "sub-agent", "phase": "final_answer"}}},
                final_message("m2", "Done: edited a.ts."),
                {"notify": "thread/tokenUsage/updated", "params": {"threadId": "$THREAD", "turnId": "$TURN", "tokenUsage": {
                    "total": {"totalTokens": 120, "inputTokens": 100, "cachedInputTokens": 40, "cacheWriteInputTokens": 0, "outputTokens": 20, "reasoningOutputTokens": 5},
                    "last": {"totalTokens": 120, "inputTokens": 100, "cachedInputTokens": 40, "cacheWriteInputTokens": 0, "outputTokens": 20, "reasoningOutputTokens": 5},
                    "modelContextWindow": 1000}}},
                // the account's own notification names no thread
                {"notify": "account/rateLimits/updated", "params": {"rateLimits": {"limitId": "codex", "primary": {"usedPercent": 3, "windowDurationMins": 10080, "resetsAt": 1793400000}, "secondary": null, "planType": "prolite"}}},
                {"complete": "completed", "durationMs": 1234},
            ]]})
        },
        Opts {
            agent: vec![
                ("model", json!("gpt-x")),
                ("provider", json!("team_1")),
                ("effort", json!("high")),
                ("extra", json!("-c foo=1 --search")),
            ],
            message: Some("edit a.ts"),
            ..Default::default()
        },
    );
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    // Codex's count of its windows is heard as the backend's capacity reading
    let heard = d.heard.lock().unwrap().clone();
    assert_eq!(heard.len(), 1);
    let weekly = heard[0].weekly.unwrap();
    assert_eq!(weekly.used, 0.03);
    assert_eq!(weekly.resets_at, 1793400000.0 * 1000.0);
    assert!(heard[0].five_hour.is_none());
    assert_eq!(run.session.as_deref(), Some("thr-1"));
    assert_eq!(
        serde_json::to_value(run.result.clone().unwrap()).unwrap(),
        json!({
            "text": "Done: edited a.ts.", "costUsd": 0, "durationMs": 1234, "turns": 1,
            "tokens": {"input": 100, "cachedInput": 40, "output": 20, "reasoning": 5, "total": 120},
            "model": "fake-model", "provider": "openai",
        })
    );
    let shape: Vec<String> = run
        .steps
        .iter()
        .map(|s| match &s.tool {
            Some(t) => format!(
                "{}:{}:{}",
                t.name,
                t.title,
                serde_json::to_value(t.status).unwrap().as_str().unwrap()
            ),
            None => format!(
                "{}:{}",
                serde_json::to_value(s.kind).unwrap().as_str().unwrap(),
                s.text.clone().unwrap_or_default()
            ),
        })
        .collect();
    assert_eq!(
        shape,
        [
            "text:Looking first.",
            "Bash:git status --short:ok",
            "Edit:edit a.ts:ok",
            "text:not mine",
            "text:Done: edited a.ts."
        ]
    );
    assert_eq!(
        run.steps[1].tool.as_ref().unwrap().output.as_deref(),
        Some("M a.ts")
    );
    assert_eq!(
        run.steps[2].tool.as_ref().unwrap().output.as_deref(),
        Some("a.ts\n@@\n-a\n+b")
    );
    // the server is closed once the job's turn is over
    let log = d.sent_eof().await;
    assert!(log.iter().any(|m| m.contains_key("eof")));
    assert_eq!(
        Value::Object(log[0].clone()),
        json!({"argv": ["app-server", "--listen", "stdio://", "-c", "foo=1"]})
    );
    let init = &requests(&log, "initialize")[0]["params"];
    assert_eq!(init["clientInfo"]["name"], json!("canopy"));
    assert!(
        init["capabilities"]["optOutNotificationMethods"]
            .as_array()
            .unwrap()
            .contains(&json!("item/agentMessage/delta"))
    );
    assert_eq!(requests(&log, "initialized").len(), 1);
    let thread = &requests(&log, "thread/start")[0]["params"];
    assert_eq!(thread["cwd"], json!(d.repo));
    assert_eq!(thread["model"], json!("gpt-x"));
    assert_eq!(thread["modelProvider"], json!("team_1"));
    assert_eq!(thread["approvalPolicy"], json!("untrusted"));
    assert_eq!(thread["sandbox"], json!("read-only"));
    assert_eq!(
        requests(&log, "turn/start")[0]["params"],
        json!({"threadId": "thr-1", "input": [{"type": "text", "text": "edit a.ts", "text_elements": []}], "effort": "high"})
    );
    // the tested version says nothing
    assert!(notes(&run).is_empty());
}

/// Not a TypeScript test: the TypeScript's hooks run in place as each line
/// is handled, so the driver waits on `drained` after each line of codex's
/// before it reads the next, the wait settling before the next is tapped.
#[tokio::test]
async fn the_driver_waits_on_drained_after_each_line_codex_sends() {
    let probe = DrainProbe::default();
    let d = drive(
        |_| {
            json!({"turns": [[
                agent_message("m1", "Looking first.", "commentary"),
                command_item("item/started", "c1", "git status --short", json!({})),
                command_item("item/completed", "c1", "git status --short", json!({"aggregatedOutput": ""})),
                final_message("m2", "Done."),
                {"complete": "completed", "durationMs": 10},
            ]]})
        },
        Opts {
            probe: Some(probe.clone()),
            ..Default::default()
        },
    );
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    probe.waited_after_each_line().await;
}

#[tokio::test]
async fn an_approval_parks_the_run_allow_goes_back_as_accept() {
    let d = drive(
        |_| {
            json!({"turns": [[
                command_item("item/started", "c1", "git push", json!({})),
                approval("c1", "git push", json!({"reason": "needs the network", "cwd": "/elsewhere"})),
                command_item("item/completed", "c1", "git push", json!({})),
                final_message("m", "pushed"),
                completed(),
            ]]})
        },
        Opts::default(),
    );
    let run = d
        .until(|r| r.status == RunStatus::Waiting, "the prompt")
        .await;
    let prompt = run.prompt.unwrap();
    assert_eq!(prompt.id, "p1");
    assert_eq!(
        prompt.ask,
        PromptInput::Permission(PermissionAsk {
            tool: "Bash".into(),
            title: "git push".into(),
            detail: "git push\n\nin /elsewhere\n\nneeds the network".into(),
            description: Some("needs the network".into()),
            command: Some("git push".into()),
            cwd: Some("/elsewhere".into()),
            paths: None,
            // it gives a reason: not a plain request inside the sandbox
            no_rule: Some(NOT_PLAIN.into()),
        })
    );
    d.answer("p1", RunAnswer::allow());
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(result_of(&d.sent(), 0), Some(json!({"decision": "accept"})));
    assert!(says(&run, "allowed: git push"));
}

#[tokio::test]
async fn deny_goes_back_as_decline_and_the_declined_command_shows_as_such() {
    let d = drive(
        |_| {
            json!({"turns": [[
                command_item("item/started", "c1", "touch $HOME/x", json!({})),
                approval("c1", "touch $HOME/x", json!({})),
                command_item("item/completed", "c1", "touch $HOME/x", json!({"status": "declined", "exitCode": null})),
                final_message("m", "could not"),
                completed(),
            ]]})
        },
        Opts::default(),
    );
    d.until(|r| r.status == RunStatus::Waiting, "the prompt")
        .await;
    d.answer("p1", RunAnswer::deny());
    let run = d.until(ended, "the end").await;
    assert_eq!(
        result_of(&d.sent(), 0),
        Some(json!({"decision": "decline"}))
    );
    let t = run.steps.iter().find_map(|s| s.tool.clone()).unwrap();
    assert_eq!(
        (t.status, t.output.as_deref()),
        (ToolStatus::Error, Some("declined"))
    );
}

#[tokio::test]
async fn allow_all_accepts_for_the_session_and_later_approvals_pass_without_a_prompt() {
    let d = drive(
        |_| {
            json!({"turns": [[
                approval("c1", "git push", json!({"availableDecisions": ["accept", "acceptForSession", "decline", "cancel"]})),
                approval("c2", "git push --tags", json!({})),
                final_message("m", "pushed both"),
                completed(),
            ]]})
        },
        Opts::default(),
    );
    d.until(|r| r.status == RunStatus::Waiting, "the prompt")
        .await;
    d.answer("p1", RunAnswer::AllowAll);
    let run = d.until(ended, "the end").await;
    let log = d.sent();
    assert_eq!(
        result_of(&log, 0),
        Some(json!({"decision": "acceptForSession"}))
    );
    assert_eq!(result_of(&log, 1), Some(json!({"decision": "accept"})));
    assert_eq!(notes(&run), ["allowed everything from here: git push"]);
}

#[tokio::test]
async fn the_jobs_rules_accept_a_plain_read_by_themselves_and_park_a_chained_one() {
    let d = drive(
        |_| {
            json!({"turns": [[
                approval("c1", "git status --short", json!({})),
                approval("c2", "git status; rm -rf x", json!({})),
                final_message("m", "ok"),
                completed(),
            ]]})
        },
        Opts {
            allowed: Some(git_read()),
            ..Default::default()
        },
    );
    let run = d
        .until(|r| r.status == RunStatus::Waiting, "the prompt")
        .await;
    // the first never showed: the one waiting is the chained command
    let prompt = run.prompt.unwrap();
    assert_eq!(prompt.id, "p1");
    let PromptInput::Permission(p) = prompt.ask else {
        panic!("a permission")
    };
    assert_eq!(p.title, "git status; rm -rf x");
    d.answer("p1", RunAnswer::deny());
    d.until(ended, "the end").await;
    let log = d.sent();
    assert_eq!(result_of(&log, 0), Some(json!({"decision": "accept"})));
    assert_eq!(result_of(&log, 1), Some(json!({"decision": "decline"})));
}

#[tokio::test]
async fn a_command_the_rules_cover_still_asks_when_it_would_run_outside_the_repo() {
    let d = drive(
        |repo| {
            json!({"turns": [[
                approval("c1", "git status", json!({"cwd": repo})),
                approval("c2", "git status", json!({"cwd": "/"})),
                final_message("m", "ok"),
                completed(),
            ]]})
        },
        Opts {
            allowed: Some(git_read()),
            ..Default::default()
        },
    );
    let run = d
        .until(|r| r.status == RunStatus::Waiting, "the prompt")
        .await;
    let prompt = run.prompt.unwrap();
    assert_eq!(prompt.id, "p1");
    let PromptInput::Permission(p) = prompt.ask else {
        panic!("a permission")
    };
    assert_eq!(
        (p.title.as_str(), p.detail.as_str()),
        ("git status", "git status\n\nin /")
    );
    d.answer("p1", RunAnswer::deny());
    d.until(ended, "the end").await;
    let log = d.sent();
    assert_eq!(result_of(&log, 0), Some(json!({"decision": "accept"})));
    assert_eq!(result_of(&log, 1), Some(json!({"decision": "decline"})));
}

#[tokio::test]
async fn a_sub_agents_prompt_cleared_on_its_own_thread_is_withdrawn() {
    let d = drive(
        |_| {
            json!({"turns": [[
                no_wait(approval("c1", "git push", json!({"threadId": "thr-sub"}))),
                {"sleep": 150},
                // the clearing names the sub-agent's thread, not the run's
                {"notify": "serverRequest/resolved", "params": {"threadId": "thr-sub", "requestId": "$REQ"}},
                {"sleep": 150},
                final_message("m", "moved on"),
                completed(),
            ]]})
        },
        Opts::default(),
    );
    d.until(|r| r.status == RunStatus::Waiting, "the prompt")
        .await;
    d.until(|r| r.status == RunStatus::Working, "the withdrawal")
        .await;
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert!(says(&run, "denied: git push"));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(reply_to(&d.sent(), 0), None);
}

#[tokio::test]
async fn a_chat_that_goes_idle_drops_a_prompt_its_turn_left_waiting_and_a_late_answer_cannot_wake_it()
 {
    let d = drive(
        |_| {
            json!({"turns": [[
                // a sub-agent's request the server never clears
                no_wait(approval("c1", "git push", json!({"threadId": "thr-sub"}))),
                {"sleep": 150},
                final_message("m", "done here"),
                completed(),
            ]]})
        },
        Opts {
            chat: true,
            message: Some("hi"),
            ..Default::default()
        },
    );
    d.until(|r| r.status == RunStatus::Waiting, "the prompt")
        .await;
    let run = d.until(|r| r.status == RunStatus::Idle, "the reply").await;
    assert!(run.prompt.is_none());
    assert!(says(&run, "denied: git push"));
    let late = d.ctx.answer("p1", RunAnswer::allow()).unwrap_err();
    assert!(late.to_string().contains("no longer waiting"));
    assert_eq!(d.ctx.status(), RunStatus::Idle);
    d.stop();
    assert_eq!(d.until(ended, "the end").await.status, RunStatus::Done);
}

#[tokio::test]
async fn a_turn_that_runs_past_the_jobs_maxturns_in_commands_and_edits_is_interrupted_and_fails_in_words()
 {
    let d = drive(
        |_| {
            json!({"turns": [[
                command_item("item/completed", "c1", "ls", json!({})),
                command_item("item/completed", "c2", "ls -a", json!({})),
                command_item("item/completed", "c3", "ls -la", json!({})),
                {"waitInterrupt": true},
                {"complete": "interrupted"},
            ]]})
        },
        Opts {
            max_turns: Some(2),
            ..Default::default()
        },
    );
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(
        run.error.as_deref(),
        Some("stopped after 3 commands and file changes without finishing (the limit is 2)")
    );
    assert!(
        notes(&run)
            .iter()
            .any(|n| n.contains("reached the limit of 2"))
    );
    assert_eq!(
        requests(&d.sent(), "turn/interrupt")[0]["params"],
        json!({"threadId": "thr-1", "turnId": "turn-1"})
    );
}

#[tokio::test]
async fn a_turn_within_maxturns_is_never_interrupted() {
    let d = drive(
        |_| {
            json!({"turns": [[
                command_item("item/completed", "c1", "ls", json!({})),
                command_item("item/completed", "c2", "ls -a", json!({})),
                final_message("m", "ok"),
                completed(),
            ]]})
        },
        Opts {
            max_turns: Some(2),
            ..Default::default()
        },
    );
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert!(requests(&d.sent(), "turn/interrupt").is_empty());
}

#[tokio::test]
async fn a_question_from_request_user_input_is_answered_under_its_ids() {
    let d = drive(
        |_| {
            json!({"turns": [[
                {"request": "item/tool/requestUserInput", "params": {
                    "threadId": "$THREAD", "turnId": "$TURN", "itemId": "call1", "isBlocking": false, "autoResolutionMs": null,
                    "questions": [{"id": "color", "header": "Color", "question": "Which color?", "isOther": true, "isSecret": false,
                        "options": [{"label": "red", "description": "warm"}, {"label": "blue", "description": "cool"}]}],
                }},
                final_message("m", "blue it is"),
                completed(),
            ]]})
        },
        Opts::default(),
    );
    let run = d
        .until(|r| r.status == RunStatus::Waiting, "the question")
        .await;
    assert_eq!(
        serde_json::to_value(run.prompt.unwrap()).unwrap(),
        json!({
            "id": "p1", "kind": "question",
            "questions": [{"question": "Which color?", "header": "Color",
                "options": [{"label": "red", "description": "warm"}, {"label": "blue", "description": "cool"}],
                "multiSelect": false}],
        })
    );
    d.answer(
        "p1",
        RunAnswer::Answers {
            answers: o(json!({"Which color?": "blue"})),
        },
    );
    let run = d.until(ended, "the end").await;
    assert_eq!(run.result.unwrap().text, "blue it is");
    assert_eq!(
        result_of(&d.sent(), 0),
        Some(json!({"answers": {"color": {"answers": ["blue"]}}}))
    );
}

/// A `request_user_input` call as 0.178 sends it: a message with the
/// questions, then the sleep Codex waits in.
fn asking_message(id: &str, title: &str, options: &[&str]) -> [Value; 2] {
    let text = format!(
        "{title}\n{}",
        options
            .iter()
            .map(|o| format!("- {o}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    [
        json!({"notify": "item/completed", "params": {"threadId": "$THREAD", "turnId": "$TURN", "contentTokenCount": null, "item": {
            "type": "agentMessage", "id": id, "text": text, "phase": "final_answer", "moderation": null, "memoryCitation": null,
            "delivery": "async", "questions": [{"title": title, "options": options}],
        }}}),
        json!({"notify": "item/started", "params": {"threadId": "$THREAD", "turnId": "$TURN", "item": {"type": "sleep", "id": "sleep-1", "durationMs": 60000}}}),
    ]
}

#[tokio::test]
async fn a_question_sent_as_a_message_parks_the_run_and_its_answer_is_steered_into_the_turn() {
    let d = drive(
        |_| {
            let [asks, sleeps] = asking_message("call1", "Which fruit?", &["Apple", "Pear"]);
            json!({"turns": [[
                asks, sleeps,
                {"waitSteer": true},
                final_message("m", "Pear"),
                completed(),
            ]]})
        },
        Opts::default(),
    );
    let run = d
        .until(|r| r.status == RunStatus::Waiting, "the question")
        .await;
    assert_eq!(
        serde_json::to_value(run.prompt.clone().unwrap()).unwrap(),
        json!({
            "id": "p1", "kind": "question",
            "questions": [{"question": "Which fruit?", "header": "", "multiSelect": false,
                "options": [{"label": "Apple", "description": ""}, {"label": "Pear", "description": ""}]}],
        })
    );
    // what was asked stays in the timeline
    assert_eq!(texts(&run), ["Which fruit?\n- Apple\n- Pear"]);
    d.answer(
        "p1",
        RunAnswer::Answers {
            answers: o(json!({"Which fruit?": "Pear"})),
        },
    );
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(notes(&run), ["answered: Pear"]);
    assert_eq!(run.result.unwrap().text, "Pear");
    let sent = d.sent();
    let steers = requests(&sent, "turn/steer");
    assert_eq!(steers.len(), 1);
    assert_eq!(
        steers[0]["params"],
        json!({"threadId": "thr-1", "input": [{"type": "text", "text": "Pear", "text_elements": []}], "expectedTurnId": "turn-1"})
    );
    assert_eq!(requests(&sent, "turn/start").len(), 1);
}

#[tokio::test]
async fn a_closed_message_question_tells_codex_so_and_a_typed_message_answers_it_instead() {
    let scenario = |_: &str| {
        let [asks, sleeps] = asking_message("call1", "Which fruit?", &["Apple", "Pear"]);
        json!({"turns": [[
            asks, sleeps,
            {"waitSteer": true},
            final_message("m", "noted"),
            completed(),
        ]]})
    };
    // closed without an answer
    let d = drive(scenario, Opts::default());
    d.until(|r| r.status == RunStatus::Waiting, "the question")
        .await;
    d.answer("p1", RunAnswer::deny());
    let run = d.until(ended, "the end").await;
    assert_eq!(notes(&run), ["question dismissed"]);
    let steers = requests(&d.sent(), "turn/steer");
    assert_eq!(steers.len(), 1);
    assert_eq!(steers[0]["params"]["input"][0]["text"], DISMISSED);

    // the person types their own message while the question waits: it is
    // the answer, the prompt goes, and nothing else is steered in
    let d = drive(scenario, Opts::default());
    d.until(|r| r.status == RunStatus::Waiting, "the question")
        .await;
    assert!(d.driver.steer("the green one"));
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert!(run.prompt.is_none());
    let steers = requests(&d.sent(), "turn/steer");
    assert_eq!(steers.len(), 1);
    assert_eq!(steers[0]["params"]["input"][0]["text"], "the green one");
}

#[tokio::test]
async fn a_turn_that_ends_with_its_message_question_unanswered_takes_the_prompt_back() {
    let d = drive(
        |_| {
            let [asks, sleeps] = asking_message("call1", "Which fruit?", &["Apple", "Pear"]);
            json!({"turns": [[
                asks, sleeps,
                {"sleep": 150},
                final_message("m", "I will pick one myself"),
                completed(),
            ]]})
        },
        Opts {
            chat: true,
            message: Some("hi"),
            ..Default::default()
        },
    );
    d.until(|r| r.status == RunStatus::Waiting, "the question")
        .await;
    let run = d.until(|r| r.status == RunStatus::Idle, "the reply").await;
    assert!(run.prompt.is_none());
    assert_eq!(
        texts(&run),
        ["Which fruit?\n- Apple\n- Pear", "I will pick one myself"]
    );
    let late = d
        .ctx
        .answer(
            "p1",
            RunAnswer::Answers {
                answers: o(json!({"Which fruit?": "Pear"})),
            },
        )
        .unwrap_err();
    assert!(late.to_string().contains("no longer waiting"));
    // nothing was steered, and nothing waits to go with the next message
    assert!(requests(&d.sent(), "turn/steer").is_empty());
    d.stop();
    assert_eq!(d.until(ended, "the end").await.status, RunStatus::Done);
    assert_eq!(requests(&d.sent_eof().await, "turn/start").len(), 1);
}

#[tokio::test]
async fn a_stop_while_a_message_question_waits_interrupts_and_steers_nothing() {
    let d = drive(
        |_| {
            let [asks, sleeps] = asking_message("call1", "Which fruit?", &["Apple", "Pear"]);
            json!({"turns": [[
                asks, sleeps,
                {"waitInterrupt": true},
                {"complete": "interrupted"},
            ]]})
        },
        Opts::default(),
    );
    d.until(|r| r.status == RunStatus::Waiting, "the question")
        .await;
    d.stop();
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Stopped);
    let sent = d.sent_eof().await;
    assert!(requests(&sent, "turn/steer").is_empty());
    assert_eq!(requests(&sent, "turn/interrupt").len(), 1);
}

#[tokio::test]
async fn a_chat_takes_its_next_message_as_another_turn_on_the_same_thread_and_ends_politely() {
    let d = drive(
        |_| {
            json!({"turns": [
                [final_message("m1", "hello"), completed()],
                [final_message("m2", "again"), completed()],
            ]})
        },
        Opts {
            chat: true,
            message: Some("hi"),
            ..Default::default()
        },
    );
    let run = d
        .until(|r| r.status == RunStatus::Idle, "the first reply")
        .await;
    assert_eq!(run.result.unwrap().text, "hello");
    d.say("more");
    let run = d
        .until(
            |r| r.status == RunStatus::Idle && r.result.as_ref().is_some_and(|x| x.text == "again"),
            "the second reply",
        )
        .await;
    assert_eq!(run.result.unwrap().turns, 2.0);
    let turns = requests(&d.sent(), "turn/start");
    let threads: Vec<&Value> = turns.iter().map(|t| &t["params"]["threadId"]).collect();
    assert_eq!(threads, [&json!("thr-1"), &json!("thr-1")]);
    assert_eq!(turns[1]["params"]["input"][0]["text"], json!("more"));
    d.stop();
    let end = d.until(ended, "the end").await;
    assert_eq!(end.status, RunStatus::Done);
    assert!(d.sent_eof().await.iter().any(|m| m.contains_key("eof")));
}

#[tokio::test]
async fn a_chat_between_turns_takes_another_model_the_next_turn_start_names_it_once_and_codex_keeps_it()
 {
    let d = drive(
        |_| {
            json!({"turns": [
                [final_message("m1", "hello"), completed()],
                [final_message("m2", "again"), completed()],
                [final_message("m3", "still"), completed()],
            ]})
        },
        Opts {
            chat: true,
            message: Some("hi"),
            ..Default::default()
        },
    );
    d.until(|r| r.status == RunStatus::Idle, "the first reply")
        .await;
    // its configured default has no name to go back to by
    assert_eq!(
        d.driver.model("default".into()).await.as_deref(),
        Some("Codex has no name for its configured default; pick a model by its name")
    );
    assert_eq!(d.driver.model("gpt-6-luna".into()).await, None);
    d.say("more");
    d.until(
        |r| r.status == RunStatus::Idle && r.result.as_ref().is_some_and(|x| x.text == "again"),
        "the second reply",
    )
    .await;
    d.say("and more");
    d.until(
        |r| r.status == RunStatus::Idle && r.result.as_ref().is_some_and(|x| x.text == "still"),
        "the third reply",
    )
    .await;
    let models: Vec<Option<Value>> = requests(&d.sent(), "turn/start")
        .iter()
        .map(|t| t["params"].get("model").cloned())
        .collect();
    assert_eq!(models, [None, Some(json!("gpt-6-luna")), None]);
    d.stop();
    d.until(ended, "the end").await;
}

#[tokio::test]
async fn a_chat_whose_server_lingers_after_stdin_closes_is_still_done_not_failed() {
    let d = drive(
        |_| json!({"ignoreEof": true, "turns": [[final_message("m1", "hello"), completed()]]}),
        Opts {
            chat: true,
            grace_ms: Some(200),
            ..Default::default()
        },
    );
    d.until(|r| r.status == RunStatus::Idle, "the reply").await;
    d.stop();
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
}

fn sleeping_turn() -> Value {
    json!({"turns": [[
        command_item("item/started", "c1", "sleep 100", json!({})),
        {"waitInterrupt": true},
        {"complete": "interrupted"},
    ]]})
}

fn running(r: &Run) -> bool {
    r.steps.iter().any(|s| {
        s.tool
            .as_ref()
            .is_some_and(|t| t.status == ToolStatus::Running)
    })
}

#[tokio::test]
async fn stop_interrupts_the_running_turn_then_the_server_goes_and_the_run_is_stopped() {
    let d = drive(|_| sleeping_turn(), Opts::default());
    d.until(running, "the command").await;
    d.stop();
    let run = d.until(ended, "the stop").await;
    assert_eq!(run.status, RunStatus::Stopped);
    assert_eq!(
        requests(&d.sent(), "turn/interrupt")[0]["params"],
        json!({"threadId": "thr-1", "turnId": "turn-1"})
    );
}

#[tokio::test]
async fn a_stopped_runs_command_the_server_never_completed_ends_as_an_error() {
    let d = drive(|_| sleeping_turn(), Opts::default());
    d.until(running, "the command").await;
    d.stop();
    let run = d.until(ended, "the stop").await;
    assert_eq!(run.status, RunStatus::Stopped);
    let statuses: Vec<ToolStatus> = run
        .steps
        .iter()
        .filter_map(|s| s.tool.as_ref().map(|t| t.status))
        .collect();
    assert_eq!(statuses, [ToolStatus::Error]);
}

#[tokio::test]
async fn a_stop_while_an_approval_waits_cancels_it_and_interrupts() {
    let d = drive(
        |_| {
            json!({"turns": [[
                approval("c1", "git push", json!({})),
                {"waitInterrupt": true},
                {"complete": "interrupted"},
            ]]})
        },
        Opts::default(),
    );
    d.until(|r| r.status == RunStatus::Waiting, "the prompt")
        .await;
    d.stop();
    let run = d.until(ended, "the stop").await;
    assert_eq!(run.status, RunStatus::Stopped);
    let log = d.sent_eof().await;
    assert_eq!(result_of(&log, 0), Some(json!({"decision": "cancel"})));
    assert_eq!(requests(&log, "turn/interrupt").len(), 1);
}

#[tokio::test]
async fn a_prompt_the_server_clears_itself_is_withdrawn_and_never_answered() {
    let d = drive(
        |_| {
            json!({"turns": [[
                no_wait(approval("c1", "git push", json!({}))),
                {"sleep": 150},
                {"notify": "serverRequest/resolved", "params": {"threadId": "$THREAD", "requestId": "$REQ"}},
                final_message("m", "moved on"),
                completed(),
            ]]})
        },
        Opts::default(),
    );
    d.until(|r| r.status == RunStatus::Waiting, "the prompt")
        .await;
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(reply_to(&d.sent(), 0), None);
}

#[tokio::test]
async fn requests_canopy_cannot_show_are_declined_or_refused_never_left_waiting() {
    let d = drive(
        |_| {
            json!({"turns": [[
                {"request": "mcpServer/elicitation/request", "params": {"threadId": "$THREAD", "turnId": "$TURN", "serverName": "gh", "mode": "url", "message": "sign in", "url": "https://x", "elicitationId": "e", "_meta": null}},
                {"request": "item/tool/call", "params": {"threadId": "$THREAD", "turnId": "$TURN", "callId": "c", "tool": "t", "arguments": {}}},
                final_message("m", "fine"),
                completed(),
            ]]})
        },
        Opts::default(),
    );
    let run = d.until(ended, "the end").await;
    let log = d.sent();
    assert_eq!(
        result_of(&log, 0),
        Some(json!({"action": "decline", "content": null, "_meta": null}))
    );
    assert_eq!(
        reply_to(&log, 1).unwrap()["error"],
        json!({"code": -32601, "message": "canopy does not handle item/tool/call"})
    );
    assert!(run.steps.iter().any(|s| {
        s.text
            .as_deref()
            .is_some_and(|t| t.contains("declined gh's request for input"))
    }));
}

#[tokio::test]
async fn a_server_that_dies_without_a_result_fails_the_run_with_its_stderr() {
    let d = drive(
        |_| {
            json!({"turns": [[
                agent_message("m", "working on it", "commentary"),
                {"sleep": 50},
                {"exit": 3, "stderr": "fatal: boom\n"},
            ]]})
        },
        Opts::default(),
    );
    let run = d.until(ended, "the failure").await;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(
        run.error.as_deref(),
        Some("Codex exited (code 3) without a result: fatal: boom")
    );
}

#[tokio::test]
async fn a_refused_thread_fails_the_run_with_codexs_reason() {
    let d = drive(
        |_| json!({"threadStartError": {"code": -32600, "message": "model gpt-9 is not available"}}),
        Opts::default(),
    );
    let run = d.until(ended, "the failure").await;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(
        run.error.as_deref(),
        Some("could not start the codex thread: model gpt-9 is not available")
    );
}

#[tokio::test]
async fn a_failed_turn_fails_a_job_with_codexs_error() {
    let d = drive(
        |_| json!({"turns": [[{"complete": "failed", "error": {"message": "turn failed", "codexErrorInfo": null, "additionalDetails": null}}]]}),
        Opts::default(),
    );
    let run = d.until(ended, "the failure").await;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.error.as_deref(), Some("turn failed"));
}

#[tokio::test]
async fn a_failed_turn_whose_error_is_the_plans_usage_limit_ends_the_job_limited_not_failed_fr_036()
{
    let d = drive(
        |_| json!({"turns": [[{"complete": "failed", "error": {"message": "usage limit reached", "codexErrorInfo": null, "additionalDetails": "try later"}}]]}),
        Opts::default(),
    );
    let run = d.until(ended, "the limit").await;
    assert_eq!(run.status, RunStatus::Limited);
    assert_eq!(run.error.as_deref(), Some("usage limit reached\ntry later"));
    assert_eq!(
        run.limited.map(|l| l.text).as_deref(),
        Some("usage limit reached\ntry later")
    );
}

#[tokio::test]
async fn a_codex_outside_the_tested_range_says_so_in_the_runs_first_note() {
    let d = drive(
        |_| json!({"userAgent": "canopy/0.180.2 (Fake; x86_64) fake (canopy; 0)"}),
        Opts::default(),
    );
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(run.steps[0].kind, StepKind::Note);
    assert!(
        run.steps[0]
            .text
            .as_deref()
            .unwrap()
            .contains("codex 0.180.2 is newer than canopy is tested with")
    );
}

#[test]
fn check_names_a_missing_binary_before_a_run_exists() {
    let given = CodexDriver::new(CodexOptions {
        command: Some(vec!["/x".into()]),
        ..Default::default()
    });
    assert_eq!(given.check(), None);
    let why = CodexDriver::default().check();
    assert!(why.is_none_or(|w| w.contains("codex CLI is not on PATH")));
}

#[tokio::test]
async fn wire_hands_the_codex_protocol_both_ways_to_the_ctx() {
    let h = drive(
        |_| json!({"turns": [[final_message("answer", "done"), completed()]]}),
        Opts::default(),
    );
    h.until(ended, "end").await;
    let log = h.sent_eof().await;
    let wire = h.wire.lock().unwrap().clone();
    let ins: Vec<Value> = wire
        .iter()
        .filter(|(d, _)| d == "in")
        .map(|(_, l)| serde_json::from_str(l).unwrap())
        .collect();
    let methods: Vec<&Value> = ins.iter().take(3).map(|m| &m["method"]).collect();
    assert_eq!(
        methods,
        [
            &json!("initialize"),
            &json!("initialized"),
            &json!("thread/start")
        ]
    );
    let logged: Vec<Value> = log
        .into_iter()
        .filter(|m| !m.contains_key("argv") && !m.contains_key("eof"))
        .map(Value::Object)
        .collect();
    assert_eq!(ins, logged);
    assert!(wire.iter().any(|(d, _)| d == "out"));
    assert_eq!(h.ctx.run().result.unwrap().text, "done");
}

#[tokio::test]
async fn a_fork_sends_thread_fork_with_the_thread_to_fork_in_thread_starts_place_and_the_new_thread_is_the_session_fr_043_plan_3()
 {
    let h = drive(
        |_| json!({"turns": [[final_message("answer", "forked"), completed()]]}),
        Opts {
            resume: Some("thr_original"),
            fork: true,
            ..Default::default()
        },
    );
    h.until(ended, "end").await;
    let sent = h.sent();
    assert!(requests(&sent, "thread/start").is_empty());
    let fork = requests(&sent, "thread/fork");
    assert_eq!(fork.len(), 1);
    assert_eq!(fork[0]["params"]["threadId"], json!("thr_original"));
    assert_eq!(fork[0]["params"]["cwd"], json!(h.repo));
    let run = h.ctx.run();
    assert_eq!(run.result.unwrap().text, "forked");
    assert!(run.session.as_deref().is_some_and(|s| s != "thr_original"));
}

/* ---------- a person steering a Codex run (FR-066) ---------- */

#[tokio::test]
async fn a_steer_goes_into_the_running_turn_as_turn_steer_and_the_job_ends_on_that_turn() {
    let d = drive(
        |_| {
            json!({"turns": [[
                agent_message("m0", "on it", "commentary"),
                {"waitSteer": true},
                final_message("m1", "done, with bun"),
                completed(),
            ]]})
        },
        Opts::default(),
    );
    d.until(|r| texts(r).contains(&"on it".to_string()), "the turn")
        .await;
    assert!(d.driver.steer("use bun"));
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(run.result.unwrap().text, "done, with bun");
    let sent = d.sent();
    assert_eq!(
        requests(&sent, "turn/steer")[0]["params"],
        json!({"threadId": "thr-1", "input": [{"type": "text", "text": "use bun", "text_elements": []}], "expectedTurnId": "turn-1"})
    );
    assert_eq!(requests(&sent, "turn/start").len(), 1);
}

#[tokio::test]
async fn a_steer_codex_refuses_becomes_the_next_turn_and_the_job_goes_on_through_it() {
    let d = drive(
        |_| {
            json!({"steer": "reject", "turns": [
                [agent_message("m0", "on it", "commentary"), {"sleep": 300}, final_message("m1", "first"), completed()],
                [final_message("m2", "second"), completed()],
            ]})
        },
        Opts::default(),
    );
    d.until(|r| texts(r).contains(&"on it".to_string()), "the turn")
        .await;
    d.driver.steer("then test it");
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    let result = run.result.unwrap();
    assert_eq!(result.text, "second");
    assert_eq!(result.turns, 2.0);
    let turns = requests(&d.sent(), "turn/start");
    assert_eq!(
        turns[1]["params"]["input"][0]["text"],
        json!("then test it")
    );
}

#[tokio::test]
async fn a_job_whose_next_turn_codex_refuses_fails_and_its_server_is_closed_so_the_runs_end_settles()
 {
    let d = drive(
        |_| {
            json!({"steer": "reject", "laterTurnError": {"code": -32600, "message": "turn already in progress"}, "turns": [
                [agent_message("m0", "on it", "commentary"), {"sleep": 300}, final_message("m1", "first"), completed()],
            ]})
        },
        Opts::default(),
    );
    d.until(|r| texts(r).contains(&"on it".to_string()), "the turn")
        .await;
    d.driver.steer("then test it");
    let run = d.until(ended, "the end").await;
    assert_eq!(
        (run.status, run.error.as_deref()),
        (
            RunStatus::Failed,
            Some("codex refused the message: turn already in progress")
        )
    );
    // stdin closes and the server exits, as after any job's turn
    assert!(d.sent_eof().await.iter().any(|m| m.contains_key("eof")));
}

#[tokio::test]
async fn interrupt_and_a_message_behind_it_the_turn_stops_and_the_message_runs_to_the_jobs_end() {
    let d = drive(
        |_| {
            json!({"turns": [
                [command_item("item/started", "c1", "sleep 100", json!({})), {"waitInterrupt": true}, {"complete": "interrupted"}],
                [final_message("m2", "did the other thing"), completed()],
            ]})
        },
        Opts::default(),
    );
    d.until(
        |r| r.steps.iter().any(|s| s.kind == StepKind::Tool),
        "the command",
    )
    .await;
    assert!(d.driver.interrupt());
    assert!(d.driver.steer("do the other thing"));
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(run.error, None);
    assert_eq!(run.result.unwrap().text, "did the other thing");
    let log = d.sent();
    assert_eq!(
        requests(&log, "turn/interrupt")[0]["params"],
        json!({"threadId": "thr-1", "turnId": "turn-1"})
    );
    // behind the person's own stop the words wait for the next turn, never a steer
    assert!(requests(&log, "turn/steer").is_empty());
}

#[tokio::test]
async fn an_interrupted_chat_waits_for_its_next_message_with_nothing_said_failed() {
    let d = drive(
        |_| sleeping_turn(),
        Opts {
            chat: true,
            message: Some("hi"),
            ..Default::default()
        },
    );
    d.until(
        |r| r.steps.iter().any(|s| s.kind == StepKind::Tool),
        "the command",
    )
    .await;
    d.driver.interrupt();
    let run = d.until(|r| r.status == RunStatus::Idle, "the stop").await;
    assert_eq!(run.error, None);
    d.stop();
    assert_eq!(d.until(ended, "the end").await.status, RunStatus::Done);
}

#[tokio::test]
async fn an_interrupted_job_with_nothing_to_go_on_with_fails_as_interrupted() {
    let d = drive(|_| sleeping_turn(), Opts::default());
    d.until(
        |r| r.steps.iter().any(|s| s.kind == StepKind::Tool),
        "the command",
    )
    .await;
    d.driver.interrupt();
    let run = d.until(ended, "the end").await;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.error.as_deref(), Some("interrupted"));
}
