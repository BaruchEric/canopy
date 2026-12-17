//! The seam between the runner and one harness's wire (`src/core/driver.ts`).
//!
//! A run is the same thing whichever agent does the work: a timeline of
//! steps, prompts that park it until the browser answers, a result, and a
//! status that ends in done, failed, limited or stopped. What differs is the
//! wire. A `RunDriver` owns one run's process and its wire and reports
//! everything through the `RunCtx` the runner hands it, the raw wire both
//! ways included, for the run's log.
//!
//! `RunCtx` is the runner's half of one run: the step cap, the prompt queue
//! with its "allow all" sweep, the notes a settled prompt leaves, and how an
//! exit becomes a status. It is shared (`Arc`) between the runner, the
//! driver's read loop and the tasks that wait on prompts; its state sits
//! behind one mutex held only for the length of a call. Its hooks (`emit`,
//! `ended`, `heard`, `exited`) are called with that mutex held, so a hook
//! must never call back into the same `RunCtx`: the runner's hooks
//! broadcast, or spawn a task that comes back later.
//!
//! A prompt is parked at once, in the call that asks it (`ask` returns a
//! future that is already registered), so a cancel that follows on the next
//! wire line finds it, as the TypeScript's synchronous `park` does.
//!
//! What the codex and Antigravity drivers (`codexrun.rs`, `antigravity.rs`)
//! take from it:
//! - Codex (`codexrun.ts`, JSON-RPC over `codex app-server`): `spawn` and
//!   `track` (a stage run's process through the stage runner, as `SpawnFn`
//!   and `TrackFn` over `Proc`), `ask` with its own `ApprovalFacts` (a
//!   command's folder, a file change's grant root), `withdraw` for
//!   `serverRequest/resolved`, `session` (its thread id), `result`, `note`,
//!   `todos`, `step` and `changed` from its fold, `windows` for
//!   `account/rateLimits/updated`, `status`, `chat`, `cwd`, `agent`, `spec`
//!   (its `mcp_server` launch line), `env`, `stage`, and `exited`. It takes
//!   `steer`, `interrupt` and `model` (`DriverCaps`), and no `nudge`.
//! - Antigravity (`antigravity.ts` with `acpfold.ts`, the Agent Client
//!   Protocol over `agy acp`): the same, without `windows`, with
//!   `interrupt` and `model` and neither `steer` nor `nudge`; its
//!   permission requests read their facts off the prompt (`prompt_facts`).
//!   Neither needs `rate_limit`, which is Claude Code's alone.

use crate::capacity::{Heard, RateLimitInfo, is_limit_text};
use crate::runtypes::{
    Env, NewStep, PermissionAsk, PromptInput, ProposalState, Run, RunAnswer, RunLimited, RunPrompt,
    RunResult, RunStatus, RunStep, RunTodo, StepKind, ToolStatus, WireDir, env_over,
};
use crate::shellwords::EDIT_TOOLS;
use crate::term::{stage_env, work_env};
use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::oneshot;

/// steps kept per run; the oldest fall off with a note
pub const STEP_CAP: usize = 400;

/// `STAGE_AWAY` (core/stagewire.ts): a stage run's process died with the
/// stage runner
pub const STAGE_AWAY: &str = "the stage runner is not answering";

/// why a stage run's prompts never take a remembered rule
const STAGE_NO_RULE: &str = "an incubator stage's run: no remembered rule answers it";

/// A boxed future, as the trait objects here hand them back.
pub type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// `DriveSpec`: the parts of an `ActionSpec` a driver reads.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DriveSpec {
    /// Claude permission rules (`Bash(git status:*)`, `Read`, ...)
    pub allowed_tools: Vec<String>,
    pub max_turns: i64,
    /// folders beside the cwd the agent may use (`--add-dir`)
    pub add_dirs: Option<Vec<String>>,
    /// Claude plugins for this run alone (`--plugin-dir`)
    pub plugin_dirs: Option<Vec<String>>,
    /// no one answers this run: every prompt is denied at once with this
    pub unattended: Option<String>,
    /// start Claude in this permission mode (`"plan"`)
    pub permission_mode: Option<String>,
    /// a Claude session to resume rather than start
    pub resume: Option<String>,
    /// with `resume`: fork the session under a new id
    pub fork: bool,
    /// the run's `mcp.json`, which carries its token
    pub mcp_config: Option<String>,
    /// that file holds canopy's own server
    pub canopy: bool,
    /// the same server for Codex
    pub mcp_server: Option<crate::runtools::McpLaunch>,
    /// the run's own settings file, the one `--settings`
    pub settings: Option<String>,
    /// servers the run's mcp.json holds besides canopy's
    pub servers: Option<Vec<String>>,
}

/// `ApprovalFacts` (core/codexrun.ts): what a remembered rule is matched on.
#[derive(Debug, Clone, PartialEq)]
pub enum ApprovalFacts {
    Command {
        command: Option<String>,
        cwd: Option<String>,
    },
    FileChange {
        paths: Option<Vec<String>>,
        grant_root: Option<String>,
    },
    Other,
}

/// `RememberHook`: what a run's remembered rules say about a permission.
pub trait RememberHook: Send + Sync {
    /// the remembered rule that answers this permission, or None
    fn matched(&self, prompt: &PermissionAsk, facts: &ApprovalFacts) -> Option<String>;
    /// the folder and files, checked on disk, before a match answers it
    fn inside(&self, prompt: &PermissionAsk, facts: &ApprovalFacts) -> BoxFut<bool>;
}

/// `DriveExit`: how a driver's process ended.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DriveExit {
    /// exit code; None when a signal ended it or it never started
    pub code: Option<i32>,
    /// the last of its stderr
    pub stderr: String,
    /// a failure the driver caught itself
    pub error: Option<String>,
}

/// A process a driver started (`RpcProc` in core/codexrpc.ts): its pipes,
/// its exit (the code, None for a signal) and a kill (SIGTERM).
pub struct Proc {
    pub stdin: Option<Pin<Box<dyn tokio::io::AsyncWrite + Send>>>,
    pub stdout: Option<Pin<Box<dyn tokio::io::AsyncRead + Send>>>,
    pub stderr: Option<Pin<Box<dyn tokio::io::AsyncRead + Send>>>,
    pub exited: BoxFut<Option<i32>>,
    pub kill: Arc<dyn Fn() + Send + Sync>,
    /// Populated by `StageClient` when the stage runner refused this spawn
    /// because its fence was not confirmed, apart from stderr text.
    pub fence_refusal: Option<Arc<Mutex<Option<String>>>>,
}

/// `RpcSpawn`: starts a process with every stdio stream piped.
pub type SpawnFn = Arc<dyn Fn(&[String], &str, &Env) -> std::io::Result<Proc> + Send + Sync>;

/// The runner's tap on every process a driver starts (`DriveCtx.track`).
pub type TrackFn = Arc<dyn Fn(Proc) -> Proc + Send + Sync>;

/// `bunSpawn`: the real thing, every stdio stream piped, in `cwd` with
/// exactly `env`.
pub fn plain_spawn(argv: &[String], cwd: &str, env: &Env) -> std::io::Result<Proc> {
    use std::process::Stdio;
    let (bin, args) = argv
        .split_first()
        .ok_or_else(|| std::io::Error::other("nothing to spawn"))?;
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let pid = child.id();
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let exited: BoxFut<Option<i32>> = Box::pin(async move {
        match child.wait().await {
            Ok(status) => status.code(),
            Err(_) => None,
        }
    });
    let kill = Arc::new(move || {
        if let Some(raw) = pid.and_then(|p| rustix::process::Pid::from_raw(p as i32)) {
            let _ = rustix::process::kill_process(raw, rustix::process::Signal::TERM);
        }
    });
    Ok(Proc {
        stdin: stdin.map(|s| Box::pin(s) as Pin<Box<dyn tokio::io::AsyncWrite + Send>>),
        stdout: stdout.map(|s| Box::pin(s) as Pin<Box<dyn tokio::io::AsyncRead + Send>>),
        stderr: stderr.map(|s| Box::pin(s) as Pin<Box<dyn tokio::io::AsyncRead + Send>>),
        exited,
        kill,
        fence_refusal: None,
    })
}

/// `spawnEnv`: canopy's live env with the run's own laid over it; for an
/// incubator stage without what `stageEnv` drops; through the stage runner
/// the run's own names alone. What the run was handed on purpose (`pass`)
/// goes over either filter. canopy's own `NODE_ENV` never reaches a run.
pub fn spawn_env(
    env: &Env,
    stage: bool,
    via_runner: bool,
    pass: Option<&Env>,
    base: &[(String, String)],
) -> Env {
    let pass: Env = pass.cloned().unwrap_or_default();
    if via_runner {
        return env_over(&stage_env(env), &pass);
    }
    let own = work_env(base);
    if stage {
        env_over(&env_over(&stage_env(&own), &stage_env(env)), &pass)
    } else {
        env_over(&env_over(&own, env), &pass)
    }
}

/// What a harness takes beyond `start`, `say` and `stop` (the TypeScript's
/// optional methods).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DriverCaps {
    pub nudge: bool,
    pub steer: bool,
    pub interrupt: bool,
    pub model: bool,
}

/// `RunDriver`: one run's process and wire. One instance per run.
pub trait RunDriver: Send + Sync {
    /// `"claude" | "codex" | "antigravity"`
    fn harness(&self) -> &'static str;
    /// the harness's name in messages: "Claude Code", "Codex"
    fn label(&self) -> &'static str;
    /// what it takes beyond the three every driver has
    fn caps(&self) -> DriverCaps;
    /// Why this harness cannot start here, asked before a run exists.
    fn check(&self) -> Option<String>;
    /// Spawns the process and sends the first message.
    fn start(&self, ctx: Arc<RunCtx>, message: String);
    /// Takes canopy's framing apart from the first message, for one that must
    /// go as it was typed: true when the next `start` will carry it.
    fn frame(&self, _framing: String) -> bool {
        false
    }
    /// A chat's next message; only while the run is idle.
    fn say(&self, text: String);
    /// The stall watchdog's message into a job's turn: true when it went.
    fn nudge(&self, _text: &str) -> bool {
        false
    }
    /// A person's message into a working or waiting run.
    fn steer(&self, _text: &str) -> bool {
        false
    }
    /// Stops the running turn and keeps the process.
    fn interrupt(&self) -> bool {
        false
    }
    /// Whether the run waits on work its steps do not show.
    fn holding(&self) -> bool {
        false
    }
    /// Another model for the turns that follow: None once taken, else why.
    fn model(&self, _model: String) -> BoxFut<Option<String>> {
        Box::pin(async { Some("this harness changes no model mid-conversation".to_string()) })
    }
    /// Ends the run's process.
    fn stop(&self);
}

/// `activeStatus`.
pub fn active_status(s: RunStatus) -> bool {
    s.active()
}

fn answers_text(answers: &serde_json::Map<String, Value>) -> String {
    let obj = Value::Object(answers.clone());
    crate::js::keys(Some(&obj))
        .into_iter()
        .map(|k| crate::js::template(answers.get(k.as_str())))
        .collect::<Vec<_>>()
        .join("; ")
}

/// `settleNote`: the note the timeline keeps when a prompt is settled.
pub fn settle_note(prompt: &PromptInput, a: &RunAnswer) -> String {
    match prompt {
        PromptInput::Question { .. } => match a {
            RunAnswer::Answers { answers } => format!("answered: {}", answers_text(answers)),
            _ => "question dismissed".into(),
        },
        PromptInput::Proposal { .. } => match a {
            RunAnswer::Approve { auto: true } => "approved the plan, running on its own".into(),
            RunAnswer::Approve { auto: false } | RunAnswer::Allow { .. } => {
                "approved the plan, asking before commands".into()
            }
            RunAnswer::Deny { message: Some(m) } if !m.is_empty() => {
                format!("sent the plan back: {m}")
            }
            _ => "turned the plan down".into(),
        },
        PromptInput::Permission(p) => match a {
            RunAnswer::AllowAll => format!("allowed everything from here: {}", p.title),
            RunAnswer::Allow {
                remember: Some(r), ..
            } => format!("allowed, and remembered {}: {}", r.rule, p.title),
            RunAnswer::Allow { .. } => format!("allowed: {}", p.title),
            _ => format!("denied: {}", p.title),
        },
    }
}

/// `proposalSettled`: where an answer leaves a proposal.
pub fn proposal_settled(a: &RunAnswer) -> ProposalState {
    match a {
        RunAnswer::Approve { auto: true } => ProposalState::ApprovedAuto,
        RunAnswer::Approve { auto: false } | RunAnswer::Allow { .. } => ProposalState::Approved,
        RunAnswer::Deny { message: Some(m) } if !m.is_empty() => ProposalState::SentBack,
        _ => ProposalState::TurnedDown,
    }
}

/// `answerMisfit`: why an answer cannot settle a prompt, or None.
pub fn answer_misfit(prompt: &PromptInput, a: &RunAnswer) -> Option<String> {
    if let PromptInput::Proposal { .. } = prompt {
        return match a {
            RunAnswer::Approve { .. } | RunAnswer::Deny { .. } => None,
            _ => Some("a plan is approved, sent back or turned down".into()),
        };
    }
    match a {
        RunAnswer::Approve { .. } => Some("only a plan is approved".into()),
        _ => None,
    }
}

/// `exitOutcome`: how a process ending becomes the run's status.
pub fn exit_outcome(
    stopping: bool,
    ending: bool,
    exit: &DriveExit,
    label: &str,
) -> (RunStatus, Option<String>) {
    if stopping {
        return (RunStatus::Stopped, None);
    }
    let tail = crate::pathx::js_trim(&exit.stderr).to_string();
    if let Some(e) = &exit.error {
        let error = if tail.is_empty() {
            e.clone()
        } else {
            format!("{e}\n{tail}")
        };
        return (RunStatus::Failed, Some(error));
    }
    if ending && exit.code == Some(0) {
        return (RunStatus::Done, None);
    }
    if is_limit_text(&tail) {
        return (RunStatus::Limited, Some(tail));
    }
    let code = exit
        .code
        .map_or_else(|| "null".to_string(), |c| c.to_string());
    let more = if tail.is_empty() {
        String::new()
    } else {
        format!(": {tail}")
    };
    (
        RunStatus::Failed,
        Some(format!(
            "{label} exited (code {code}) without a result{more}"
        )),
    )
}

/// `NotWaitingError`'s words: an answer for a prompt the run is not
/// waiting on.
pub const NOT_WAITING: &str = "that prompt is no longer waiting";

/// Why `RunCtx::answer` refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerError {
    /// `NotWaitingError`: answered already, withdrawn, never asked, or over
    NotWaiting,
    /// the answer does not fit the prompt (`answerMisfit`)
    Misfit(String),
}

impl std::fmt::Display for AnswerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AnswerError::NotWaiting => f.write_str(NOT_WAITING),
            AnswerError::Misfit(m) => f.write_str(m),
        }
    }
}

/// `promptFacts`: the facts a prompt's own fields give.
pub fn prompt_facts(p: &PromptInput) -> ApprovalFacts {
    let PromptInput::Permission(p) = p else {
        return ApprovalFacts::Other;
    };
    if p.tool == "Bash" {
        return ApprovalFacts::Command {
            command: p.command.clone(),
            cwd: p.cwd.clone(),
        };
    }
    if EDIT_TOOLS.contains(&p.tool.as_str()) || p.tool == "NotebookEdit" {
        return ApprovalFacts::FileChange {
            paths: p.paths.clone(),
            grant_root: None,
        };
    }
    ApprovalFacts::Other
}

/// A raw wire line's tap (the run log's `wire`).
pub type WireTap = Arc<dyn Fn(WireDir, &str) + Send + Sync>;
/// Settles once the server's hooks have heard every change so far. Each
/// driver awaits it after a line of its harness (`ClaudeOptions`,
/// `CodexOptions` and `AntigravityOptions`' `drained`), where the
/// TypeScript's hooks have run in place before the next line is read.
pub type DrainFn = Arc<dyn Fn() -> BoxFut<()> + Send + Sync>;
/// A hook handed the run as it is now.
pub type RunHook = Arc<dyn Fn(&Run) + Send + Sync>;
/// The windows a harness counted on a run's stream.
pub type HeardHook = Arc<dyn Fn(&Run, &Heard) + Send + Sync>;

/// `RunCtxInit`.
pub struct RunCtxInit {
    /// absent, wire lines go nowhere
    pub wire: Option<WireTap>,
    pub cwd: String,
    /// the normalized `AgentSettings` as JSON
    pub agent: Value,
    pub spec: DriveSpec,
    pub env: Env,
    /// names handed to this run on purpose
    pub pass: Option<Env>,
    /// an incubator stage's run
    pub stage: bool,
    /// the stage runner's spawn
    pub spawn: Option<SpawnFn>,
    /// the runner's tap on every process
    pub track: Option<TrackFn>,
    /// the harness's name in failure messages
    pub label: String,
    /// the remembered rules that answer this run's permissions
    pub remember: Option<Arc<dyn RememberHook>>,
}

/// `RunCtxHooks`.
#[derive(Default, Clone)]
pub struct RunCtxHooks {
    /// the run changed: the runner broadcasts it
    pub emit: Option<RunHook>,
    /// the run just ended: the runner reads its outcome
    pub ended: Option<RunHook>,
    /// the harness counted the plan's windows on this run's stream
    pub heard: Option<HeardHook>,
    /// the process is gone, after `exited` has set the status (the
    /// runner's wrapper around `ctx.exited`)
    pub exited: Option<RunHook>,
}

struct Pending {
    key: String,
    prompt: RunPrompt,
    facts: ApprovalFacts,
    tx: Option<oneshot::Sender<RunAnswer>>,
}

/// The mutable half of a run.
pub struct CtxState {
    pub run: Run,
    /// set by the runner's stop while a turn runs
    pub stopping: bool,
    /// set by the runner's stop on a chat between turns
    pub ending: bool,
    /// "allow all for this run" was chosen
    pub allow_all: bool,
    /// a stage run's process died with the stage runner itself
    pub away: bool,
    pub away_why: Option<String>,
    pending: Vec<Pending>,
    prompts: u64,
    seq: u64,
    limited_row: u32,
    refused: Option<(Option<f64>, Option<String>)>,
}

/// `RunCtx`: the runner's half of one run.
pub struct RunCtx {
    pub cwd: String,
    pub agent: Value,
    pub spec: DriveSpec,
    pub env: Env,
    pub pass: Option<Env>,
    pub stage: bool,
    pub spawn: Option<SpawnFn>,
    pub track: Option<TrackFn>,
    label: String,
    remember: Option<Arc<dyn RememberHook>>,
    wire_tap: Option<WireTap>,
    hooks: RunCtxHooks,
    state: Mutex<CtxState>,
}

impl RunCtx {
    pub fn new(run: Run, init: RunCtxInit, hooks: RunCtxHooks) -> Arc<RunCtx> {
        let env = if init.stage {
            stage_env(&init.env)
        } else {
            init.env
        };
        Arc::new(RunCtx {
            cwd: init.cwd,
            agent: init.agent,
            spec: init.spec,
            env,
            pass: init.pass,
            stage: init.stage,
            spawn: init.spawn,
            track: init.track,
            label: init.label,
            remember: init.remember,
            wire_tap: init.wire,
            hooks,
            state: Mutex::new(CtxState {
                run,
                stopping: false,
                ending: false,
                allow_all: false,
                away: false,
                away_why: None,
                pending: vec![],
                prompts: 0,
                seq: 0,
                limited_row: 0,
                refused: None,
            }),
        })
    }

    /// The state, locked. Never hold it across an await.
    pub fn lock(&self) -> MutexGuard<'_, CtxState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A copy of the run as it is now.
    pub fn run(&self) -> Run {
        self.lock().run.clone()
    }

    pub fn chat(&self) -> bool {
        self.lock().run.chat
    }

    /// the run's status now; idle tells a chat between turns
    pub fn status(&self) -> RunStatus {
        self.lock().run.status
    }

    /// whether the agent's settings skip every prompt
    pub fn yolo(&self) -> bool {
        self.agent.get("yolo").and_then(Value::as_bool) == Some(true)
    }

    fn emit(&self, st: &CtxState) {
        if let Some(h) = &self.hooks.emit {
            h(&st.run);
        }
    }

    /// Appends a step to a locked state and returns its id.
    pub fn step_in(st: &mut CtxState, step: NewStep) -> String {
        st.seq += 1;
        let id = st.seq.to_string();
        let full = RunStep {
            id: id.clone(),
            at: crate::types::now_ms(),
            kind: step.kind,
            text: step.text,
            tool: step.tool,
            parent: step.parent,
        };
        let steps = &mut st.run.steps;
        steps.push(full);
        if steps.len() > STEP_CAP {
            let over = steps.len() - STEP_CAP;
            steps.drain(0..over);
            if let Some(first) = steps.first()
                && first.kind != StepKind::Note
            {
                let at = first.at;
                steps.insert(
                    0,
                    RunStep {
                        id: "trim".into(),
                        at,
                        kind: StepKind::Note,
                        text: Some("earlier steps trimmed".into()),
                        tool: None,
                        parent: None,
                    },
                );
            }
        }
        id
    }

    /// `step`: appends a step and returns its id. A tool step's tool may be
    /// changed later through `tool_mut`; call `changed` after.
    pub fn step(&self, step: NewStep) -> String {
        Self::step_in(&mut self.lock(), step)
    }

    /// broadcasts the run as it is now
    pub fn changed(&self) {
        let st = self.lock();
        self.emit(&st);
    }

    /// a one-line remark from canopy, broadcast at once
    pub fn note(&self, text: &str) {
        let mut st = self.lock();
        Self::step_in(&mut st, NewStep::note(text));
        self.emit(&st);
    }

    /// raw stdin or stdout line, before protocol parsing
    pub fn wire(&self, dir: WireDir, line: &str) {
        if let Some(tap) = &self.wire_tap {
            tap(dir, line);
        }
    }

    /// the harness's session id for the run
    pub fn session(&self, id: &str) {
        self.lock().run.session = Some(id.to_string());
    }

    /// the plan the agent proposed, which replaces the one before it
    pub fn proposal(&self, plan: &str) {
        let mut st = self.lock();
        if !st.run.status.active() {
            return;
        }
        st.run.proposal = Some(plan.to_string());
        st.run.proposal_state = Some(ProposalState::Waiting);
        self.emit(&st);
    }

    /// the agent's checklist as it now stands
    pub fn todos(&self, next: Vec<RunTodo>) {
        let mut st = self.lock();
        if !st.run.status.active() {
            return;
        }
        st.run.todos = Some(next);
        self.emit(&st);
    }

    /// `ask`: parks the run on a prompt until the browser answers it, the
    /// driver withdraws it, or the run stops. The prompt is parked before
    /// this returns; the future gives the answer. After "allow all" a
    /// permission resolves "allow" at once, and so does one a remembered
    /// rule covers.
    pub fn ask(
        self: &Arc<Self>,
        prompt: PromptInput,
        key: &str,
        given: Option<ApprovalFacts>,
    ) -> BoxFut<RunAnswer> {
        let is_permission = matches!(prompt, PromptInput::Permission(_));
        if is_permission && self.lock().allow_all {
            return Box::pin(async { RunAnswer::allow() });
        }
        if let Some(unattended) = self.spec.unattended.clone() {
            let what = match &prompt {
                PromptInput::Permission(p) => p.title.clone(),
                _ => "the question".into(),
            };
            self.note(&format!("denied, as no one answers this run: {what}"));
            return Box::pin(async move { RunAnswer::deny_with(unattended) });
        }
        let facts = given.unwrap_or_else(|| prompt_facts(&prompt));
        let asked = match prompt {
            PromptInput::Permission(mut p) if self.stage && p.no_rule.is_none() => {
                p.no_rule = Some(STAGE_NO_RULE.into());
                PromptInput::Permission(p)
            }
            other => other,
        };
        let rule = match &asked {
            PromptInput::Permission(p) => self.remembered(p, &facts),
            _ => None,
        };
        if let (Some(rule), PromptInput::Permission(p), Some(hook)) =
            (rule, &asked, self.remember.clone())
        {
            let me = self.clone();
            let key = key.to_string();
            let p = p.clone();
            return Box::pin(async move {
                let ok = hook.inside(&p, &facts).await;
                if !ok {
                    return me.park(PromptInput::Permission(p), &key, facts).await;
                }
                me.note(&format!(
                    "allowed by a remembered rule ({rule}): {}",
                    p.title
                ));
                RunAnswer::allow()
            });
        }
        let rx = self.park_now(asked, key, facts);
        Box::pin(async move { rx.await.unwrap_or_else(|_| RunAnswer::deny()) })
    }

    fn park(&self, prompt: PromptInput, key: &str, facts: ApprovalFacts) -> BoxFut<RunAnswer> {
        let rx = self.park_now(prompt, key, facts);
        Box::pin(async move { rx.await.unwrap_or_else(|_| RunAnswer::deny()) })
    }

    /// the remembered rule answering a permission now, or None; never on a
    /// stage's run nor a prompt marked `no_rule`
    fn remembered(&self, prompt: &PermissionAsk, facts: &ApprovalFacts) -> Option<String> {
        if self.stage || prompt.no_rule.is_some() {
            return None;
        }
        self.remember.as_ref()?.matched(prompt, facts)
    }

    /// `recheck`: settles every waiting permission a remembered rule now
    /// covers, after a rule was added.
    pub fn recheck(self: &Arc<Self>) {
        let Some(hook) = self.remember.clone() else {
            return;
        };
        let waiting: Vec<(String, PermissionAsk, ApprovalFacts)> = {
            let st = self.lock();
            st.pending
                .iter()
                .filter_map(|p| match &p.prompt.ask {
                    PromptInput::Permission(a) => {
                        Some((p.prompt.id.clone(), a.clone(), p.facts.clone()))
                    }
                    _ => None,
                })
                .collect()
        };
        for (id, prompt, facts) in waiting {
            let Some(rule) = self.remembered(&prompt, &facts) else {
                continue;
            };
            let me = self.clone();
            let hook = hook.clone();
            tokio::spawn(async move {
                if hook.inside(&prompt, &facts).await {
                    let note = format!("allowed by a remembered rule ({rule}): {}", prompt.title);
                    let mut st = me.lock();
                    me.settle_in(&mut st, &id, RunAnswer::allow(), Some(note));
                }
            });
        }
    }

    /// The waiting permission under `prompt_id`, with the facts a rule is
    /// matched on.
    pub fn waiting_permission(&self, prompt_id: &str) -> Option<(PermissionAsk, ApprovalFacts)> {
        let st = self.lock();
        let p = st.pending.iter().find(|p| p.prompt.id == prompt_id)?;
        match &p.prompt.ask {
            PromptInput::Permission(a) => Some((a.clone(), p.facts.clone())),
            _ => None,
        }
    }

    /// Parks the run on a prompt and hands back the answer's receiver.
    fn park_now(
        &self,
        prompt: PromptInput,
        key: &str,
        facts: ApprovalFacts,
    ) -> oneshot::Receiver<RunAnswer> {
        let (tx, rx) = oneshot::channel();
        let mut st = self.lock();
        st.prompts += 1;
        let full = RunPrompt {
            ask: prompt,
            id: format!("p{}", st.prompts),
        };
        st.pending.push(Pending {
            key: key.to_string(),
            prompt: full.clone(),
            facts,
            tx: Some(tx),
        });
        if st.pending.len() == 1 {
            st.run.status = RunStatus::Waiting;
            st.run.prompt = Some(full);
            self.emit(&st);
        }
        rx
    }

    /// The settle of one pending prompt, by its id; `note` replaces the
    /// timeline's usual words.
    fn settle_in(&self, st: &mut CtxState, prompt_id: &str, a: RunAnswer, note: Option<String>) {
        let Some(i) = st.pending.iter().position(|p| p.prompt.id == prompt_id) else {
            return;
        };
        let mut entry = st.pending.remove(i);
        let next = st.pending.first().map(|p| p.prompt.clone());
        // a prompt settled after the run ended must not bring it back, and
        // one settled on a chat between turns must not wake it
        if matches!(st.run.status, RunStatus::Working | RunStatus::Waiting) {
            st.run.status = if next.is_some() {
                RunStatus::Waiting
            } else {
                RunStatus::Working
            };
            st.run.prompt = next;
        }
        let text = note.unwrap_or_else(|| settle_note(&entry.prompt.ask, &a));
        Self::step_in(st, NewStep::note(text));
        if let PromptInput::Proposal { plan, .. } = &entry.prompt.ask
            && st.run.proposal.as_deref() == Some(plan.as_str())
        {
            st.run.proposal_state = Some(proposal_settled(&a));
        }
        let cascade = matches!(a, RunAnswer::AllowAll)
            && matches!(entry.prompt.ask, PromptInput::Permission(_));
        if cascade {
            st.allow_all = true;
            let queued: Vec<String> = st
                .pending
                .iter()
                .filter(|p| matches!(p.prompt.ask, PromptInput::Permission(_)))
                .map(|p| p.prompt.id.clone())
                .collect();
            for id in queued {
                self.settle_in(st, &id, RunAnswer::allow(), None);
            }
        }
        self.emit(st);
        if let Some(tx) = entry.tx.take() {
            let _ = tx.send(a);
        }
    }

    /// `asked`: whether this run ever asked the prompt under `prompt_id`.
    pub fn asked(&self, prompt_id: &str) -> bool {
        let Some(n) = prompt_id.strip_prefix('p') else {
            return false;
        };
        if n.is_empty() || n.starts_with('0') || !n.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        n.parse::<u64>().is_ok_and(|n| n <= self.lock().prompts)
    }

    /// `waiting`: the prompt waiting under `prompt_id`.
    pub fn waiting(&self, prompt_id: &str) -> Option<RunPrompt> {
        let st = self.lock();
        st.pending
            .iter()
            .find(|p| p.prompt.id == prompt_id)
            .map(|p| p.prompt.clone())
    }

    /// `answer`: the browser's answer to the prompt under `prompt_id`.
    pub fn answer(&self, prompt_id: &str, a: RunAnswer) -> Result<(), AnswerError> {
        let mut st = self.lock();
        let Some(waiting) = st.pending.iter().find(|p| p.prompt.id == prompt_id) else {
            return Err(AnswerError::NotWaiting);
        };
        if let Some(m) = answer_misfit(&waiting.prompt.ask, &a) {
            return Err(AnswerError::Misfit(m));
        }
        // "run on its own" where it was never offered is approval that asks
        let a = match (&waiting.prompt.ask, a) {
            (PromptInput::Proposal { auto: false, .. }, RunAnswer::Approve { auto: true }) => {
                RunAnswer::Approve { auto: false }
            }
            (_, a) => a,
        };
        self.settle_in(&mut st, prompt_id, a, None);
        Ok(())
    }

    /// `withdraw`: the harness took a prompt back; it settles as a deny.
    pub fn withdraw(&self, key: &str) {
        let mut st = self.lock();
        let Some(id) = st
            .pending
            .iter()
            .find(|p| p.key == key)
            .map(|p| p.prompt.id.clone())
        else {
            return;
        };
        self.settle_in(&mut st, &id, RunAnswer::deny(), None);
    }

    /// `denyAll`: answers every waiting prompt "deny", for a stop.
    pub fn deny_all(&self) {
        let mut st = self.lock();
        self.deny_all_in(&mut st);
    }

    fn deny_all_in(&self, st: &mut CtxState) {
        let ids: Vec<String> = st.pending.iter().map(|p| p.prompt.id.clone()).collect();
        for id in ids {
            self.settle_in(st, &id, RunAnswer::deny(), None);
        }
    }

    /// `result`: a turn's result. A job ends with it: done, failed with
    /// `problem`, or limited. A chat goes idle, the problem said as a note.
    pub fn result(&self, result: RunResult, problem: Option<String>) {
        let mut st = self.lock();
        st.run.result = Some(result);
        if let Some(p) = &problem
            && is_limit_text(p)
        {
            let p = p.clone();
            self.limited_in(&mut st, &p);
            return;
        }
        st.limited_row = 0;
        if st.run.chat {
            if let Some(p) = problem.filter(|p| !p.is_empty()) {
                Self::step_in(&mut st, NewStep::note(p));
            }
            self.deny_all_in(&mut st);
            if st.run.status.active() {
                st.run.status = RunStatus::Idle;
                st.run.prompt = None;
            }
            self.emit(&st);
            return;
        }
        let failed = problem.as_ref().is_some_and(|p| !p.is_empty());
        if failed {
            st.run.error = problem;
        }
        self.finish_in(
            &mut st,
            if failed {
                RunStatus::Failed
            } else {
                RunStatus::Done
            },
            None,
        );
    }

    /// `rateLimit`: only a refusal names the reset the limit waits on.
    pub fn rate_limit(&self, info: &RateLimitInfo) {
        self.lock().refused = (info.status == "rejected")
            .then(|| (info.resets_at, info.window.map(|w| w.word().into())));
    }

    /// `windows`: the harness's own count of the plan's windows.
    pub fn windows(&self, heard: &Heard) {
        let st = self.lock();
        if let Some(h) = &self.hooks.heard {
            h(&st.run, heard);
        }
    }

    fn mark(st: &mut CtxState, text: &str) {
        let (resets_at, window) = st.refused.clone().unwrap_or((None, None));
        st.run.limited = Some(RunLimited {
            at: crate::types::now_ms(),
            text: text.to_string(),
            resets_at,
            window,
        });
    }

    fn limited_in(&self, st: &mut CtxState, text: &str) {
        Self::mark(st, text);
        st.limited_row += 1;
        if st.run.chat {
            if st.limited_row >= 2 {
                self.finish_in(st, RunStatus::Failed, Some(text.to_string()));
                return;
            }
            Self::step_in(st, NewStep::note(format!("the plan's usage limit: {text}")));
            self.deny_all_in(st);
            if st.run.status.active() {
                st.run.status = RunStatus::Idle;
                st.run.prompt = None;
            }
            self.emit(st);
            return;
        }
        self.finish_in(st, RunStatus::Limited, Some(text.to_string()));
    }

    /// `exited`: the process is gone. Called once, whatever ended it.
    pub fn exited(&self, exit: DriveExit) {
        let mut st = self.lock();
        let (status, error) = exit_outcome(st.stopping, st.ending, &exit, &self.label);
        if status == RunStatus::Limited {
            let text = error.unwrap_or_default();
            Self::mark(&mut st, &text);
            self.finish_in(&mut st, RunStatus::Limited, Some(text));
        } else {
            let away = st.away && status == RunStatus::Failed;
            if away {
                st.run.away = Some(true);
                if let Some(why) = st.away_why.clone() {
                    st.run.away_why = Some(why);
                }
            }
            let error = if away {
                Some(st.away_why.clone().unwrap_or_else(|| {
                    format!("{STAGE_AWAY}: {}", error.clone().unwrap_or_default())
                }))
            } else {
                error
            };
            self.finish_in(&mut st, status, error);
        }
        if let Some(h) = &self.hooks.exited {
            h(&st.run);
        }
    }

    /// `finish`: ends the run once; later calls do nothing.
    pub fn finish(&self, status: RunStatus, error: Option<String>) {
        let mut st = self.lock();
        self.finish_in(&mut st, status, error);
    }

    fn finish_in(&self, st: &mut CtxState, status: RunStatus, error: Option<String>) {
        if !st.run.status.active() {
            return;
        }
        st.run.status = status;
        st.run.ended_at = Some(crate::types::now_ms());
        st.run.prompt = None;
        if let Some(e) = error.filter(|e| !e.is_empty()) {
            st.run.error = Some(e);
        }
        // a stopped or failed run's process is gone, so no result comes for
        // a call still open: it ends as an error
        if status != RunStatus::Done {
            for s in st.run.steps.iter_mut() {
                if let Some(t) = s.tool.as_mut()
                    && t.status == ToolStatus::Running
                {
                    t.status = ToolStatus::Error;
                }
            }
        }
        self.emit(st);
        if let Some(h) = &self.hooks.ended {
            h(&st.run);
        }
    }
}

#[cfg(test)]
mod tests;
