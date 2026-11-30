//! A workflow step's check, a landing gate and a scenario's line
//! (`src/core/check.ts`): the line runs in the repo under a plain `sh`
//! that waits for a login shell (`sh -lc`), so the user's PATH applies and
//! the line never leads a session of its own; over ssh for a remote repo.
//! A stage's check through the stage runner (`run_check_stage`) runs plain
//! `sh -c` in the stages container. Output is stdout then stderr, trimmed,
//! its last 4000 UTF-16 units kept.
//!
//! `@gates` becomes the repo's gates as a script (`gates_check`), read from
//! HEAD's `.canopy/gates.json`, else the working tree's `package.json`
//! scripts; `gate_tools` gives the Bash rules that let a step run them.
//!
//! A gates file that is not JSON fails with serde's words where the
//! TypeScript gives JavaScriptCore's.

use crate::exec::{AbortSignal, ExecOptions, ExecResult, exec, first_line, git, on_host};
use crate::flow::CheckResult;
use crate::gates::{GATES_FILE, gates_script, package_gates, parse_gates_file};
use crate::host::{parse_locator, shell_quote};
use crate::runner::StageExec;
use crate::stagewire::STAGE_AWAY;
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/// stdout and stderr of a check, tail-capped for the sheet
pub const CHECK_OUTPUT_CAP: usize = 4000;
/// a check's and a gate's limit when the step sets none
pub const CHECK_TIMEOUT: u64 = 10 * 60_000;

/// `ledLine()`: a line run under a plain `sh` that waits for it. The
/// timeout's spawn starts a session of its own, and `sh -lc` execs a lone
/// command, so without the outer shell the command would lead that session
/// and take the first pty it opens as its controlling terminal.
pub fn led_line(command: &str) -> Vec<String> {
    vec![
        "sh".into(),
        "-c".into(),
        "sh -lc \"$1\"; exit $?".into(),
        "sh".into(),
        command.into(),
    ]
}

/// `capped()`: stdout and stderr, trimmed, the last 4000 characters kept.
pub fn capped(r: &ExecResult) -> String {
    let joined = if r.stderr.is_empty() {
        r.stdout.clone()
    } else {
        format!("{}\n{}", r.stdout, r.stderr)
    };
    let out = crate::pathx::js_trim(&joined);
    let units: Vec<u16> = out.encode_utf16().collect();
    if units.len() > CHECK_OUTPUT_CAP {
        format!(
            "…{}",
            String::from_utf16_lossy(&units[units.len() - CHECK_OUTPUT_CAP..])
        )
    } else {
        out.to_string()
    }
}

/// What a stage check with no stage runner answers: the runner's absence,
/// marked away so the flow waits rather than counting a failed check.
pub fn stage_away(away: &str) -> CheckResult {
    CheckResult {
        exit: 127,
        output: away.to_string(),
        away: true,
    }
}

/// `runCheck()` with an optional stage runner (`StageExec`): a stage check
/// with `StageExec::Runner` runs `sh -c` in the stages container, with
/// `StageExec::Away` returns away immediately, and with `StageExec::Unisolated`
/// runs here under `stageEnv`.
#[allow(clippy::too_many_arguments)]
pub async fn run_check_stage(
    repo_path: &str,
    command: &str,
    stage: bool,
    client: StageExec,
    away: &str,
    env: Vec<(String, String)>,
    signal: Option<AbortSignal>,
    timeout_ms: Option<u64>,
) -> CheckResult {
    if stage {
        match client {
            StageExec::Away => return stage_away(away),
            StageExec::Runner(c) => {
                let loc = parse_locator(repo_path);
                let timeout = timeout_ms.unwrap_or(CHECK_TIMEOUT);
                let r = c
                    .exec(
                        &["sh".into(), "-c".into(), command.into()],
                        &loc.path,
                        &vec![],
                        timeout,
                        signal,
                    )
                    .await;
                if let Some(unfenced) = r.unfenced {
                    return CheckResult {
                        exit: i64::from(r.code),
                        output: unfenced,
                        away: true,
                    };
                }
                let exec_res = ExecResult {
                    code: r.code,
                    stdout: r.stdout,
                    stderr: r.stderr,
                };
                let output = capped(&exec_res);
                if r.code == 127
                    && exec_res.stderr.starts_with(STAGE_AWAY)
                    && c.hello(None).await.is_none()
                {
                    return CheckResult {
                        exit: i64::from(r.code),
                        output: STAGE_AWAY.into(),
                        away: true,
                    };
                }
                return CheckResult {
                    exit: i64::from(r.code),
                    output,
                    away: false,
                };
            }
            StageExec::Unisolated => {}
        }
    }
    run_check(repo_path, command, stage, env, signal, timeout_ms).await
}

/// `runCheck()` with no stage client: `stage` is an incubator seed's check,
/// which starts without canopy's GitHub login and the rest `stageEnv`
/// drops; `env` is laid over (the server's `checkEnv()`); `signal` kills
/// the check and what it started; `timeout_ms` is the step's own limit.
pub async fn run_check(
    repo_path: &str,
    command: &str,
    stage: bool,
    env: Vec<(String, String)>,
    signal: Option<AbortSignal>,
    timeout_ms: Option<u64>,
) -> CheckResult {
    let here: Vec<(String, String)> = std::env::vars().collect();
    run_check_in(repo_path, command, stage, env, &here, signal, timeout_ms).await
}

/// `run_check` over a given process environment, for tests.
pub async fn run_check_in(
    repo_path: &str,
    command: &str,
    stage: bool,
    env: Vec<(String, String)>,
    process_env: &[(String, String)],
    signal: Option<AbortSignal>,
    timeout_ms: Option<u64>,
) -> CheckResult {
    let timeout = timeout_ms.unwrap_or(CHECK_TIMEOUT);
    let loc = parse_locator(repo_path);
    let r = match &loc.host {
        None => {
            let base = if stage {
                crate::term::stage_env(process_env)
            } else {
                process_env.to_vec()
            };
            exec(
                &led_line(command),
                &ExecOptions {
                    cwd: Some(loc.path.clone()),
                    timeout_ms: Some(timeout),
                    env,
                    // a gate's env keeps canopy's NODE_ENV away from the
                    // repo's lines, and a check that runs the gates must too
                    base: Some(crate::term::work_env(&base)),
                    signal,
                    ..Default::default()
                },
            )
            .await
        }
        Some(host) => {
            let line = format!("cd {} && {command}", shell_quote(&loc.path));
            on_host(
                Some(host),
                &["sh", "-lc", &line],
                &ExecOptions {
                    timeout_ms: Some(timeout),
                    signal,
                    ..Default::default()
                },
            )
            .await
        }
    };
    CheckResult {
        exit: i64::from(r.code),
        output: capped(&r),
        away: false,
    }
}

/// The gates `@gates` runs: the list, where it came from ("file",
/// "package" or "none") and a note to say first.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckGates {
    pub gates: Vec<Value>,
    pub source: &'static str,
    pub note: String,
}

static MISSING_AT_HEAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)does not exist|exists on disk|invalid object name|bad revision|unknown revision",
    )
    .expect("a valid pattern")
});
static EXISTS_ON_DISK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)exists on disk").expect("a valid pattern"));
static NO_SUCH_FILE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)no such file").expect("a valid pattern"));

fn failed(output: String) -> CheckResult {
    CheckResult {
        exit: 1,
        output,
        away: false,
    }
}

/// `checkGates()`: the gates `@gates` runs, or why they cannot be read.
/// `.canopy/gates.json` is read as HEAD holds it, so the step before the
/// check cannot loosen the gates by editing the file; the package.json
/// scripts are read from the working tree. Read through git and `cat`, so
/// a remote repo's come from its host.
pub async fn check_gates(repo_path: &str) -> Result<CheckGates, CheckResult> {
    let loc = parse_locator(repo_path);
    let file = git(repo_path, &["show", &format!("HEAD:{GATES_FILE}")]).await;
    if file.code == 0 {
        return match parse_gates_file(&file.stdout) {
            Ok(parsed) => Ok(CheckGates {
                gates: parsed["gates"].as_array().cloned().unwrap_or_default(),
                source: "file",
                note: String::new(),
            }),
            Err(e) => Err(failed(e.message)),
        };
    }
    if !MISSING_AT_HEAD.is_match(&file.stderr) {
        let why = match first_line(&file.stderr) {
            l if l.is_empty() => format!("git exit {}", file.code),
            l => l,
        };
        return Err(failed(format!("could not read {GATES_FILE}: {why}")));
    }
    let note = if EXISTS_ON_DISK.is_match(&file.stderr) {
        format!("{GATES_FILE} is not committed, so it does not count yet")
    } else {
        String::new()
    };
    let pkg = on_host(
        loc.host.as_deref(),
        &["cat", &format!("{}/package.json", loc.path)],
        &ExecOptions::default(),
    )
    .await;
    if pkg.code != 0 && !NO_SUCH_FILE.is_match(&pkg.stderr) {
        let why = match first_line(&pkg.stderr) {
            l if l.is_empty() => format!("exit {}", pkg.code),
            l => l,
        };
        return Err(failed(format!("could not read package.json: {why}")));
    }
    let gates = if pkg.code == 0 {
        package_gates(&pkg.stdout)
    } else {
        vec![]
    };
    let source = if gates.is_empty() { "none" } else { "package" };
    Ok(CheckGates {
        gates,
        source,
        note,
    })
}

/// `gatesCheck()`: `@gates` as the shell script to run in its place, or
/// why it cannot run.
pub async fn gates_check(repo_path: &str) -> Result<String, CheckResult> {
    let read = check_gates(repo_path).await?;
    Ok(gates_script(&read.gates, read.source, &read.note))
}

/// `gateTools()`: the permission rules that let a step checked by `@gates`
/// run each gate's line without asking; none when the gates cannot be read.
pub async fn gate_tools(repo_path: &str) -> Vec<String> {
    match check_gates(repo_path).await {
        Ok(read) => read
            .gates
            .iter()
            .map(|g| {
                format!(
                    "Bash({})",
                    g.get("run").and_then(Value::as_str).unwrap_or("")
                )
            })
            .collect(),
        Err(_) => vec![],
    }
}

/// `runGate()`: a landing gate, or the setup a branch run starts with: the
/// repo's own line in a worktree, under `gateEnv` and none of the check
/// variables.
pub async fn run_gate(dir: &str, command: &str) -> CheckResult {
    run_gate_in(dir, command, crate::term::gate_env()).await
}

/// `run_gate` over a given base environment, for tests.
pub async fn run_gate_in(dir: &str, command: &str, base: Vec<(String, String)>) -> CheckResult {
    let r = exec(
        &led_line(command),
        &ExecOptions {
            cwd: Some(dir.into()),
            timeout_ms: Some(CHECK_TIMEOUT),
            base: Some(base),
            ..Default::default()
        },
    )
    .await;
    CheckResult {
        exit: i64::from(r.code),
        output: capped(&r),
        away: false,
    }
}

/// `runScenario()`: a scenario's line in a branch run's worktree: `runGate`'s
/// environment with `SCENARIO_DIR` laid over it, under the set's own limit.
pub async fn run_scenario(dir: &str, command: &str, set_dir: &str, timeout_ms: u64) -> CheckResult {
    let r = exec(
        &led_line(command),
        &ExecOptions {
            cwd: Some(dir.into()),
            timeout_ms: Some(timeout_ms),
            base: Some(crate::term::gate_env()),
            env: vec![(crate::scenario::SCENARIO_DIR_VAR.into(), set_dir.into())],
            ..Default::default()
        },
    )
    .await;
    CheckResult {
        exit: i64::from(r.code),
        output: capped(&r),
        away: false,
    }
}

#[cfg(test)]
mod tests;
