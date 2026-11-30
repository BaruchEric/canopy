//! `gatescheck.test.ts` and the cases of `check.test.ts` that need no
//! stage runner. The TypeScript plants variables in its own env; these hand
//! the environment in instead (`run_check_in`, `run_gate_in`).

use super::*;
use crate::exec::{ExecOptions, exec};

fn scratch() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

async fn git_in(dir: &str, args: &[&str]) {
    let mut argv = vec![
        "git",
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "-c",
        "commit.gpgsign=false",
    ];
    argv.extend_from_slice(args);
    exec(
        &argv,
        &ExecOptions {
            cwd: Some(dir.into()),
            ..Default::default()
        },
    )
    .await;
}

fn put(dir: &std::path::Path, files: &[(&str, String)]) {
    for (rel, text) in files {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
}

/// a repo with `committed` in its first commit and `loose` written after it
async fn repo(committed: &[(&str, String)], loose: &[(&str, String)]) -> tempfile::TempDir {
    let dir = scratch();
    let d = dir.path().to_str().unwrap().to_string();
    git_in(&d, &["init", "-q"]).await;
    put(dir.path(), committed);
    if !committed.is_empty() {
        git_in(&d, &["add", "-A"]).await;
        git_in(&d, &["commit", "-q", "-m", "first"]).await;
    }
    put(dir.path(), loose);
    dir
}

/// what `@gates` does in a repo: the script it becomes, run as a check
async fn run(dir: &tempfile::TempDir) -> CheckResult {
    let d = dir.path().to_str().unwrap();
    match gates_check(d).await {
        Ok(script) => run_check(d, &script, false, vec![], None, None).await,
        Err(r) => r,
    }
}

fn gates_file(gates: &[(&str, &str)]) -> String {
    let list: Vec<Value> = gates
        .iter()
        .map(|(n, r)| serde_json::json!({ "name": n, "run": r }))
        .collect();
    serde_json::json!({ "gates": list, "setup": "echo setup-ran" }).to_string()
}

#[tokio::test]
async fn the_committed_gates_file_in_order_stopping_at_the_first_red_one_with_its_exit() {
    let dir = repo(
        &[(
            ".canopy/gates.json",
            gates_file(&[
                ("one", "echo first-ran # a comment cuts nothing off"),
                ("two", "echo second-ran; exit 3"),
                ("three", "echo third-ran"),
            ]),
        )],
        &[],
    )
    .await;
    let r = run(&dir).await;
    assert_eq!(r.exit, 3);
    assert!(
        r.output
            .contains("gates from .canopy/gates.json: one, two, three")
    );
    assert!(r.output.contains("first-ran"));
    assert!(r.output.contains("second-ran"));
    assert!(r.output.contains("gate two failed"));
    assert!(!r.output.contains("third-ran"));
    // setup belongs to a fresh worktree, not to the checkout a workflow runs in
    assert!(!r.output.contains("setup-ran"));
}

#[tokio::test]
async fn every_gate_green_passes() {
    let dir = repo(
        &[(".canopy/gates.json", gates_file(&[("ok", "true")]))],
        &[],
    )
    .await;
    let r = run(&dir).await;
    assert_eq!(
        (r.exit, r.output.as_str()),
        (
            0,
            "gates from .canopy/gates.json: ok\n== ok: true\nevery gate passed"
        )
    );
}

#[tokio::test]
async fn an_edit_to_the_gates_file_the_last_commit_does_not_hold_leaves_the_gates_as_they_were() {
    let dir = repo(
        &[(".canopy/gates.json", gates_file(&[("strict", "exit 1")]))],
        &[(".canopy/gates.json", gates_file(&[("loose", "true")]))],
    )
    .await;
    let r = run(&dir).await;
    assert_eq!(r.exit, 1);
    assert!(r.output.contains("gate strict failed"));
}

#[tokio::test]
async fn a_gates_file_not_yet_committed_does_not_count_and_says_so() {
    let dir = repo(
        &[(
            "package.json",
            r#"{"scripts":{"lint":"echo lint-ran"}}"#.to_string(),
        )],
        &[(".canopy/gates.json", gates_file(&[("skip", "true")]))],
    )
    .await;
    let r = run(&dir).await;
    assert_eq!(r.exit, 0);
    assert!(r.output.contains(".canopy/gates.json is not committed"));
    assert!(r.output.contains("gates from package.json: lint"));
    assert!(r.output.contains("lint-ran"));
}

#[tokio::test]
async fn package_jsons_scripts_from_the_working_tree_and_a_word_elsewhere_in_the_file_is_no_gate() {
    let dir = repo(
        &[],
        &[(
            "package.json",
            r#"{"scripts":{"build":"echo build-ran"},"dependencies":{"test":"1.0.0","typecheck":"1.0.0"}}"#
                .to_string(),
        )],
    )
    .await;
    let r = run(&dir).await;
    assert_eq!(r.exit, 0);
    assert!(r.output.contains("gates from package.json: build"));
    assert!(r.output.contains("build-ran"));
}

#[tokio::test]
async fn no_gates_file_and_no_gate_scripts_pass_and_say_so() {
    let dir = repo(&[("README.md", "hi".to_string())], &[]).await;
    let r = run(&dir).await;
    assert_eq!(r.exit, 0);
    assert!(r.output.contains("no gates"));
}

#[tokio::test]
async fn a_broken_committed_gates_file_fails_with_why_and_nothing_runs() {
    let dir = repo(
        &[
            (".canopy/gates.json", "{".to_string()),
            (
                "package.json",
                r#"{"scripts":{"test":"echo test-ran"}}"#.to_string(),
            ),
        ],
        &[],
    )
    .await;
    let r = gates_check(dir.path().to_str().unwrap()).await;
    let Err(r) = r else {
        panic!("a script came back")
    };
    assert_eq!(r.exit, 1);
    assert!(r.output.contains(".canopy/gates.json is not JSON"));
}

#[tokio::test]
async fn a_folder_that_is_no_repo_fails_rather_than_passing_with_no_gates() {
    let dir = scratch();
    let r = gates_check(dir.path().to_str().unwrap()).await;
    assert_eq!(r.map_err(|e| e.exit), Err(1));
}

#[tokio::test]
async fn the_committed_gates_files_lines_as_bash_rules() {
    let dir = repo(
        &[(
            ".canopy/gates.json",
            gates_file(&[("rs", "cargo test"), ("fmt", "cargo fmt --check")]),
        )],
        &[],
    )
    .await;
    assert_eq!(
        gate_tools(dir.path().to_str().unwrap()).await,
        vec!["Bash(cargo test)", "Bash(cargo fmt --check)"]
    );
}

#[tokio::test]
async fn a_broken_gates_file_gives_none_and_the_check_says_why() {
    let dir = repo(&[(".canopy/gates.json", "{".to_string())], &[]).await;
    assert!(gate_tools(dir.path().to_str().unwrap()).await.is_empty());
}

#[tokio::test]
async fn a_check_that_runs_past_the_limit_it_is_handed_is_stopped() {
    let dir = scratch();
    let began = std::time::Instant::now();
    let r = run_check(
        dir.path().to_str().unwrap(),
        "sleep 5",
        false,
        vec![],
        None,
        Some(300),
    )
    .await;
    assert_ne!(r.exit, 0);
    assert!(began.elapsed() < std::time::Duration::from_millis(4000));
}

const SENTINELS: &[(&str, &str)] = &[
    ("GH_TOKEN", "sentinel-gh"),
    ("GITHUB_TOKEN", "sentinel-github"),
    ("GH_ENTERPRISE_TOKEN", "sentinel-ghe"),
    ("GIT_CONFIG_COUNT", "1"),
    ("GIT_CONFIG_KEY_0", "credential.https://github.com.helper"),
    ("GIT_CONFIG_VALUE_0", "sentinel-helper"),
    ("CANOPY_API", "http://127.0.0.1:1/sentinel"),
    ("TAILCHAN_AS", "sentinel-handle"),
    ("TAILCHAN_URL", "http://sentinel-broker"),
];

fn planted(extra: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| {
            !SENTINELS.iter().any(|(s, _)| s == k) && !extra.iter().any(|(s, _)| s == k)
        })
        .collect();
    for (k, v) in SENTINELS.iter().chain(extra.iter()) {
        env.push((k.to_string(), v.to_string()));
    }
    env
}

fn check_vars() -> Vec<(String, String)> {
    vec![("CANOPY_CLI".into(), "/canopy/bin/canopy-check".into())]
}

#[tokio::test]
async fn a_stage_check_has_none_of_them_a_normal_check_keeps_them_all() {
    let dir = scratch();
    let d = dir.path().to_str().unwrap();
    let process = planted(&[]);
    let mut names: Vec<&str> = SENTINELS.iter().map(|(k, _)| *k).collect();
    names.extend(["CANOPY_CLI", "PATH"]);
    let line = format!("env | grep -E '^({})='", names.join("|"));
    let stage = run_check_in(d, &line, true, check_vars(), &process, None, None).await;
    let normal = run_check_in(d, &line, false, check_vars(), &process, None, None).await;
    for (k, v) in SENTINELS {
        assert!(!stage.output.contains(&format!("{k}={v}")), "{k}");
        assert!(normal.output.contains(&format!("{k}={v}")), "{k}");
    }
    // canopy's own check variables are there either way
    assert!(stage.output.contains("CANOPY_CLI="));
    assert!(stage.output.contains("PATH="));
}

#[tokio::test]
async fn a_landing_gate_has_none_of_them_nor_the_servers_own_settings() {
    let server = [
        ("CANOPY_CONFIG_DIR", "/sentinel-config"),
        ("CANOPY_TMUX", "1"),
        ("CANOPY_STAGE_SOCKET", "/sentinel/runner.sock"),
        ("NODE_ENV", "production"),
    ];
    let process = planted(&server);
    let base: Vec<(String, String)> = process
        .into_iter()
        .filter(|(k, _)| !crate::term::gate_drops(k))
        .collect();
    let dir = scratch();
    let mut names: Vec<&str> = SENTINELS.iter().map(|(k, _)| *k).collect();
    names.extend(server.iter().map(|(k, _)| *k));
    names.extend(["CANOPY_CLI", "CANOPY_BUN", "PATH"]);
    let gate = run_gate_in(
        dir.path().to_str().unwrap(),
        &format!("env | grep -E '^({})='", names.join("|")),
        base,
    )
    .await;
    for (k, v) in SENTINELS.iter().chain(server.iter()) {
        assert!(!gate.output.contains(&format!("{k}={v}")), "{k}");
    }
    assert!(!gate.output.contains("CANOPY_CLI="));
    assert!(!gate.output.contains("CANOPY_BUN="));
    assert!(gate.output.contains("PATH="));
}

#[tokio::test]
async fn a_flow_steps_check_a_stages_or_not_runs_without_the_servers_node_env() {
    let process = planted(&[("NODE_ENV", "production")]);
    let dir = scratch();
    let d = dir.path().to_str().unwrap();
    let line = r#"echo "node_env=${NODE_ENV-unset}""#;
    assert_eq!(
        run_check_in(d, line, false, vec![], &process, None, None)
            .await
            .output,
        "node_env=unset"
    );
    assert_eq!(
        run_check_in(d, line, true, vec![], &process, None, None)
            .await
            .output,
        "node_env=unset"
    );
}

#[tokio::test]
async fn run_scenario_sees_scenario_dir_and_none_of_canopys_settings() {
    let dir = scratch();
    let r = run_scenario(
        dir.path().to_str().unwrap(),
        r#"echo "set=$SCENARIO_DIR"; env | grep -c "^CANOPY_CONFIG_DIR=" || true"#,
        "/tmp/set copy",
        10_000,
    )
    .await;
    assert_eq!(r.exit, 0);
    assert_eq!(r.output, "set=/tmp/set copy\n0");
}

#[tokio::test]
async fn run_scenario_stops_at_the_sets_timeout() {
    let dir = scratch();
    let r = run_scenario(
        dir.path().to_str().unwrap(),
        "echo started; sleep 5; echo done",
        "/tmp/x",
        500,
    )
    .await;
    assert_ne!(r.exit, 0);
    assert!(r.output.contains("started"));
    assert!(!r.output.contains("done"));
}

#[tokio::test]
async fn a_gate_and_a_local_check_both_run_under_a_shell_that_waits() {
    if !std::path::Path::new("/proc/self/stat").exists() {
        return;
    }
    let line = r#"s=$(cut -d" " -f6 /proc/$$/stat); [ "$s" = "$$" ] && echo leads || echo led"#;
    let dir = scratch();
    let d = dir.path().to_str().unwrap();
    assert_eq!(run_gate(d, line).await.output, "led");
    assert_eq!(
        run_check(d, line, false, vec![], None, None).await.output,
        "led"
    );
}

#[tokio::test]
async fn the_lines_exit_and_output_come_through_the_outer_shell() {
    let dir = scratch();
    let r = run_gate(
        dir.path().to_str().unwrap(),
        r#"echo "it's \"quoted\" $0"; exit 3"#,
    )
    .await;
    assert_eq!((r.exit, r.output.as_str()), (3, r#"it's "quoted" sh"#));
}

#[test]
fn with_no_runner_set_up_a_stage_check_says_the_words_it_is_handed() {
    assert_eq!(
        stage_away("set CANOPY_STAGE_SOCKET"),
        CheckResult {
            exit: 127,
            output: "set CANOPY_STAGE_SOCKET".into(),
            away: true
        }
    );
}

#[tokio::test]
async fn stage_check_runs_through_runner_and_marks_unfenced_or_dead_as_away() {
    use crate::runner::StageExec;
    use crate::stageclient::StageClient;
    use crate::stageclient::tests::{fenced_state, start_fake_runner};
    use crate::stagewire::Fenced;

    let tmp = scratch();
    let dir = std::fs::canonicalize(tmp.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let root = format!("{dir}/_incubator");
    let seed = format!("{root}/coin");
    std::fs::create_dir_all(&seed).unwrap();
    let sock = format!("{dir}/stage-check.sock");
    let (st, stop) = start_fake_runner(&sock, fenced_state(&root)).await;
    let client = StageClient::new(&sock);

    // StageExec::Away refuses immediately with custom away words
    let r = run_check_stage(
        &seed,
        "echo hi",
        true,
        StageExec::Away,
        "stages are off",
        vec![],
        None,
        Some(5_000),
    )
    .await;
    assert_eq!(r.exit, 127);
    assert_eq!(r.output, "stages are off");
    assert!(r.away);

    // Running through a fenced stage runner returns stdout/exit and away=false
    let r = run_check_stage(
        &seed,
        "echo checked; exit 2",
        true,
        StageExec::Runner(client.clone()),
        STAGE_AWAY,
        vec![],
        None,
        Some(5_000),
    )
    .await;
    assert_eq!(r.exit, 2);
    assert_eq!(r.output, "checked");
    assert!(!r.away);

    // A command that itself exits 127 while the runner answers is NOT away
    let r = run_check_stage(
        &seed,
        "echo 'the stage runner is not answering' >&2; exit 127",
        true,
        StageExec::Runner(client.clone()),
        STAGE_AWAY,
        vec![],
        None,
        Some(5_000),
    )
    .await;
    assert_eq!(r.exit, 127);
    assert!(!r.away);

    // Unfenced runner refusal is marked away with the runner's reason
    {
        let mut s = st.lock().unwrap();
        s.fenced = Fenced::Unchecked;
        s.reason = Some("the fence is unchecked".into());
    }
    let r = run_check_stage(
        &seed,
        "echo hi",
        true,
        StageExec::Runner(client.clone()),
        STAGE_AWAY,
        vec![],
        None,
        Some(5_000),
    )
    .await;
    assert_eq!(r.exit, 126);
    assert_eq!(r.output, "the fence is unchecked");
    assert!(r.away);

    // Dead socket is marked away with STAGE_AWAY
    let _ = stop.send(true);
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    let r = run_check_stage(
        &seed,
        "echo hi",
        true,
        StageExec::Runner(client),
        STAGE_AWAY,
        vec![],
        None,
        Some(5_000),
    )
    .await;
    assert_eq!(r.exit, 127);
    assert_eq!(r.output, STAGE_AWAY);
    assert!(r.away);
}
