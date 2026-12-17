//! Runs on Claude Code (`src/core/claudedrive.ts`): one `claude` process
//! per run, driven over stdio.
//!
//! The run spawns the `claude` binary on PATH (the same one, and the same
//! login, as a terminal) in print mode with stream-json on both ends.
//! Permission requests and questions come back on stdout as control
//! requests; the run parks on them through `RunCtx::ask` until the browser
//! answers and the reply goes down stdin. Every other message is folded
//! into the run's steps and result by `fold_claude` (`claudefold.rs`). No
//! SDK and no API key: the wire is the one the CLI speaks to its own SDK.
//!
//! In Rust the driver is a read loop on a task of its own, a writer task
//! that owns stdin (every line goes down in the order it was sent, and the
//! close after them), and a task per prompt that waits on the browser's
//! answer. The driver's state sits behind one mutex, always taken before
//! the run's own, never the other way round.
//!
//! The TypeScript calls the server's hooks on each change as it happens,
//! so they have heard a line's changes before the next line is read. The
//! runner's hooks here go to a task of the server's, which the read loop
//! waits on after each line when `ClaudeOptions::drained` is set (a
//! collision's note, for one, lands before what the next line adds).

use crate::agent::normalize_agent;
use crate::claudefold::{
    ClaudeFold, FoldOpts, FoldOut, absolute_path, claude_fold, fold_claude, is_replay,
};
use crate::codexrpc::LineSplitter;
use crate::driver::{
    BoxFut, DrainFn, DriveExit, DriveSpec, DriverCaps, Proc, RunCtx, RunDriver, SpawnFn,
    plain_spawn, spawn_env,
};
use crate::runtools::{CANOPY_TOOL_RULE, mcp_rule};
use crate::runtypes::{
    Env, NewStep, PermissionAsk, PromptInput, RunAnswer, RunQuestion, RunQuestionOption, RunResult,
    RunStatus, RunTodo, ToolStatus, WireDir,
};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Notify, mpsc, oneshot};

/// stderr kept for the failure message
pub const STDERR_CAP: usize = 2_000;
/// how long an exit waits for the last of its stderr
const STDERR_WAIT: Duration = Duration::from_millis(1_000);
/// how long a held result waits once the subagents are done
pub const HELD_GRACE_MS: u64 = 60_000;
/// how long canopy's own control request waits for the CLI's reply
pub const REQUEST_MS: u64 = 10_000;
/// how long a result held for a person's steer waits for the steer's turn
pub const STEER_GRACE_MS: u64 = 5_000;

fn str_at<'a>(o: &'a Map<String, Value>, k: &str) -> &'a str {
    o.get(k).and_then(Value::as_str).unwrap_or("")
}

fn num_at(o: &Map<String, Value>, k: &str) -> f64 {
    o.get(k).and_then(Value::as_f64).unwrap_or(0.0)
}

fn home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

/// Whether a message is the CLI at work on a turn rather than its
/// bookkeeping about background tasks. A subagent's own message is never
/// the main thread's turn.
fn wakes(m: &Map<String, Value>) -> bool {
    if !str_at(m, "parent_tool_use_id").is_empty() {
        return false;
    }
    match str_at(m, "type") {
        "system" => str_at(m, "subtype") == "init",
        t => matches!(
            t,
            "assistant" | "user" | "control_request" | "control_cancel_request"
        ),
    }
}

/// `parseQuestions`: AskUserQuestion's input as the questions the browser
/// renders. Anything malformed is left out.
pub fn parse_questions(input: &Map<String, Value>) -> Vec<RunQuestion> {
    let Some(raw) = input.get("questions").and_then(Value::as_array) else {
        return vec![];
    };
    let mut out = vec![];
    for o in raw {
        let Some(o) = o.as_object() else { continue };
        let question = str_at(o, "question");
        let header = str_at(o, "header");
        let options: Vec<RunQuestionOption> = o
            .get("options")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_object)
                    .filter(|p| !str_at(p, "label").is_empty())
                    .map(|p| RunQuestionOption {
                        label: str_at(p, "label").to_string(),
                        description: str_at(p, "description").to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        if question.is_empty() || options.is_empty() {
            continue;
        }
        out.push(RunQuestion {
            question: question.to_string(),
            header: header.to_string(),
            options,
            multi_select: o.get("multiSelect").and_then(Value::as_bool) == Some(true),
        });
    }
    out
}

/// `permissionAsk`: a can_use_tool request as the permission the browser
/// shows.
pub fn permission_ask(tool: &str, input: &Map<String, Value>, cwd: &str) -> PermissionAsk {
    permission_ask_from(tool, input, cwd, &home())
}

/// `permissionAsk` with the home folder given.
pub fn permission_ask_from(
    tool: &str,
    input: &Map<String, Value>,
    cwd: &str,
    home: &str,
) -> PermissionAsk {
    let words = match str_at(input, "description") {
        "" => str_at(input, "reason"),
        d => d,
    };
    let description = crate::js::slice_units(crate::pathx::js_trim(words), 0, Some(500));
    let file = [
        str_at(input, "file_path"),
        str_at(input, "notebook_path"),
        str_at(input, "path"),
    ]
    .into_iter()
    .find(|f| !f.is_empty())
    .unwrap_or("");
    let command = str_at(input, "command");
    PermissionAsk {
        tool: tool.to_string(),
        title: crate::actions::describe_tool(tool, input, Some(cwd)),
        detail: crate::actions::tool_detail(tool, input, Some(cwd)),
        description: (!description.is_empty()).then_some(description),
        command: (tool == "Bash" && !command.is_empty()).then(|| command.to_string()),
        cwd: None,
        paths: (!file.is_empty()).then(|| vec![absolute_path(file, cwd, home)]),
        no_rule: None,
    }
}

/// `toolPaths` from this machine's home folder.
pub fn tool_paths(
    tool: &str,
    input: &Map<String, Value>,
    cwd: &str,
) -> (Option<Vec<String>>, bool) {
    crate::claudefold::tool_paths(tool, input, cwd, &home())
}

/// `claudeBinary`: where the `claude` binary is on PATH, or None.
pub fn claude_binary() -> Option<String> {
    crate::exec::which("claude")
}

/// `serversDown`: the wanted servers an init says did not start, as
/// "name (status)" in the order asked; one missing is "absent".
pub fn servers_down(init: &Map<String, Value>, want: &[String]) -> Vec<String> {
    let mut status: HashMap<String, String> = HashMap::new();
    if let Some(list) = init.get("mcp_servers").and_then(Value::as_array) {
        for e in list.iter().filter_map(Value::as_object) {
            if let Some(name) = e.get("name").and_then(Value::as_str) {
                let s = match str_at(e, "status") {
                    "" => "unknown",
                    s => s,
                };
                status.insert(name.to_string(), s.to_string());
            }
        }
    }
    want.iter()
        .filter_map(|name| {
            let s = status.get(name).map_or("absent", String::as_str);
            (s != "connected").then(|| format!("{name} ({s})"))
        })
        .collect()
}

/// `cliArgs`: the print-mode command line. The agent's settings ride along
/// as on an interactive `claude`, except that yolo becomes the bypass
/// permission mode.
pub fn cli_args(spec: &DriveSpec, agent: &Value, stage: bool) -> Vec<String> {
    let mut base = agent.clone();
    if let Some(m) = base.as_object_mut() {
        m.insert("yolo".into(), Value::Bool(false));
    }
    let providers = (!stage).then(crate::store::providers_dir);
    let file = if spec.settings.is_some() {
        None
    } else {
        crate::harness::with_provider_file(&base, providers.as_deref())
    };
    // `agentArgs` reads the launch's folders off the settings
    let dirs: Vec<String> = base
        .get("dirs")
        .and_then(Value::as_array)
        .map(|d| {
            d.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let flags = crate::harness::agent_args(&base, &dirs, file.as_deref(), &[]);
    let mut allowed: Vec<String> = spec.allowed_tools.clone();
    if spec.mcp_config.is_some() && spec.canopy {
        allowed.push(CANOPY_TOOL_RULE.into());
    }
    allowed.extend(spec.servers.iter().flatten().map(|s| mcp_rule(s)));
    let yolo = agent.get("yolo").and_then(Value::as_bool) == Some(true);
    let s = |v: &str| v.to_string();
    let mut out: Vec<String> = vec![
        s("-p"),
        s("--output-format"),
        s("stream-json"),
        s("--input-format"),
        s("stream-json"),
        s("--verbose"),
        s("--replay-user-messages"),
        s("--permission-prompt-tool"),
        s("stdio"),
        s("--permission-mode"),
        spec.permission_mode.clone().unwrap_or_else(|| {
            if yolo {
                s("bypassPermissions")
            } else {
                s("default")
            }
        }),
        s("--max-turns"),
        spec.max_turns.to_string(),
        s("--setting-sources"),
        s(if stage { "user" } else { "user,project,local" }),
        s("--strict-mcp-config"),
    ];
    if let Some(c) = &spec.mcp_config {
        out.extend([s("--mcp-config"), c.clone()]);
    }
    if !allowed.is_empty() {
        out.extend([s("--allowedTools"), allowed.join(",")]);
    }
    for d in spec.add_dirs.iter().flatten() {
        out.extend([s("--add-dir"), d.clone()]);
    }
    for d in spec.plugin_dirs.iter().flatten() {
        out.extend([s("--plugin-dir"), d.clone()]);
    }
    if let Some(r) = &spec.resume {
        out.extend([s("--resume"), r.clone()]);
        if spec.fork {
            out.push(s("--fork-session"));
        }
    }
    if spec.permission_mode.as_deref() == Some("plan") && yolo {
        out.push(s("--allow-dangerously-skip-permissions"));
    }
    out.extend(flags);
    if let Some(file) = &spec.settings {
        out.extend([s("--settings"), file.clone()]);
    }
    out
}

/// What a plan turned down with no words of the user's tells the CLI.
pub const PLAN_TURNED_DOWN: &str =
    "The user turned the plan down. Stop here and summarize what you found.";

/// Adds `text` to what the CLI appends to its system prompt: to the agent
/// settings' own flag when they have one, since the CLI keeps only the last.
fn append_system(argv: &mut Vec<String>, text: &str) {
    const FLAG: &str = "--append-system-prompt";
    match argv.iter().position(|a| a == FLAG) {
        Some(i) if i + 1 < argv.len() => argv[i + 1] = format!("{}\n\n{text}", argv[i + 1]),
        _ => argv.extend([FLAG.to_string(), text.to_string()]),
    }
}

/// A user message as the CLI reads it on stdin.
fn user_message(content: &str) -> Value {
    json!({
        "type": "user",
        "message": { "role": "user", "content": content },
        "parent_tool_use_id": null,
        "session_id": "",
    })
}

/// `ClaudeOptions`.
#[derive(Clone, Default)]
pub struct ClaudeOptions {
    /// argv that starts claude, before its flags; the default is the claude
    /// binary on PATH
    pub command: Option<Vec<String>>,
    /// starts the process; a stage run's own spawn wins over it
    pub spawn: Option<SpawnFn>,
    pub held_grace_ms: Option<u64>,
    pub steer_grace_ms: Option<u64>,
    pub request_ms: Option<u64>,
    /// the env the process starts from, in place of this process's own
    /// (`process.env`); tests hand in a clean one
    pub base_env: Option<Env>,
    /// awaited after each stdout line: settles once the server's hooks
    /// have heard every change that line made (the TypeScript calls them
    /// as each change happens, before the next line)
    pub drained: Option<DrainFn>,
}

/// How the CLI answered one of canopy's own control requests.
type RequestReply = Result<Map<String, Value>, String>;

/// A reply to one of canopy's own requests. The read loop waits to read
/// the CLI's next line until the reply is dropped: whatever the waiting
/// code does at once with it (a note on the timeline, the next request)
/// lands before what the CLI sent after it, as the TypeScript's promise
/// continuations do.
pub struct Reply {
    pub result: RequestReply,
    _ack: Option<oneshot::Sender<()>>,
}

impl Reply {
    fn ended(why: &str) -> Reply {
        Reply {
            result: Err(why.to_string()),
            _ack: None,
        }
    }
}

enum WriteOp {
    Line(String),
    End,
}

#[derive(Default)]
struct St {
    ctx: Option<Arc<RunCtx>>,
    /// canopy's framing, when the first message goes as it was typed
    framing: Option<String>,
    /// the stdin writer; set while the process is held
    tx: Option<mpsc::UnboundedSender<WriteOp>>,
    kill: Option<Arc<dyn Fn() + Send + Sync>>,
    bin: Option<String>,
    fold: ClaudeFold,
    session_seen: bool,
    init_checked: bool,
    /// live subagent task ids (local_agent only)
    agents: HashSet<String>,
    held: Option<Map<String, Value>>,
    /// bumped each time a result is held, so a grace knows its own
    held_seq: u64,
    held_for_steer: bool,
    /// the armed grace's number, or None
    grace: Option<u64>,
    grace_seq: u64,
    /// each user message the CLI has not echoed back yet: true for a steer
    unread: VecDeque<bool>,
    cut: bool,
    held_cut: bool,
    woke: bool,
    asked: HashMap<String, oneshot::Sender<(RequestReply, oneshot::Sender<()>)>>,
    /// a reply just handed to the code waiting on it, which the read loop
    /// lets act before it reads on
    ack: Option<oneshot::Receiver<()>>,
    asks: u64,
    follow_ups: usize,
    closed: bool,
    over: bool,
}

struct Shared {
    opts: ClaudeOptions,
    st: Mutex<St>,
    /// a request or a follow-up has finished: `end_input` looks again
    quiet: Notify,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, St> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The run's ctx as a fold's output, the codex and Antigravity drivers'
/// too.
pub(crate) struct CtxOut<'a>(pub(crate) &'a RunCtx);

impl FoldOut for CtxOut<'_> {
    fn step(&mut self, step: NewStep) -> String {
        self.0.step(step)
    }
    fn tool_set(&mut self, id: &str, tool: crate::runtypes::RunTool) -> bool {
        let mut st = self.0.lock();
        let Some(step) = st.run.steps.iter_mut().find(|s| s.id == id) else {
            return false;
        };
        step.tool = Some(tool);
        true
    }
    fn text_set(&mut self, id: &str, text: &str) -> bool {
        let mut st = self.0.lock();
        let Some(step) = st.run.steps.iter_mut().find(|s| s.id == id) else {
            return false;
        };
        step.text = Some(text.to_string());
        true
    }
    fn note(&mut self, text: &str) {
        self.0.note(text);
    }
    fn tool_done(&mut self, id: &str, status: ToolStatus, output: Option<String>) -> bool {
        let mut st = self.0.lock();
        let Some(tool) = st
            .run
            .steps
            .iter_mut()
            .find(|s| s.id == id)
            .and_then(|s| s.tool.as_mut())
        else {
            return false;
        };
        tool.status = status;
        if output.is_some() {
            tool.output = output;
        }
        true
    }
    fn changed(&mut self) {
        self.0.changed();
    }
    fn todos(&mut self, next: Vec<RunTodo>) {
        self.0.todos(next);
    }
    fn result(&mut self, result: RunResult, problem: Option<String>) {
        self.0.result(result, problem);
    }
    fn rate_limit(&mut self, info: &crate::capacity::RateLimitInfo) {
        self.0.rate_limit(info);
    }
    fn windows(&mut self, heard: &crate::capacity::Heard) {
        self.0.windows(heard);
    }
}

/// `ClaudeDriver`.
pub struct ClaudeDriver {
    me: Arc<Shared>,
}

impl ClaudeDriver {
    pub fn new(opts: ClaudeOptions) -> ClaudeDriver {
        ClaudeDriver {
            me: Arc::new(Shared {
                opts,
                st: Mutex::new(St {
                    fold: claude_fold("", &home(), crate::types::now_ms()),
                    ..Default::default()
                }),
                quiet: Notify::new(),
            }),
        }
    }
}

impl Default for ClaudeDriver {
    fn default() -> Self {
        Self::new(ClaudeOptions::default())
    }
}

/// Sends one message down stdin: the wire tap, then the writer. Nothing
/// goes once the process is gone.
fn send(st: &St, msg: &Value) {
    let Some(tx) = &st.tx else { return };
    let text = crate::js::stringify(msg);
    if let Some(ctx) = &st.ctx {
        ctx.wire(WireDir::In, &text);
    }
    let _ = tx.send(WriteOp::Line(text));
}

/// A user message, counted unread until the CLI echoes it back.
fn send_user(st: &mut St, text: &str, steer: bool) {
    st.unread.push_back(steer);
    send(st, &user_message(text));
}

fn clear_grace(st: &mut St) {
    st.grace = None;
}

/// Folds one message into the run; `failure`, for a result only, is the
/// problem that overrides what the result itself says.
fn apply(st: &mut St, m: &Map<String, Value>, failure: Option<String>, interrupted: bool) {
    let Some(ctx) = st.ctx.clone() else { return };
    let opts = FoldOpts {
        failure,
        interrupted,
        now: Some(crate::types::now_ms()),
    };
    fold_claude(&mut st.fold, m, &mut CtxOut(&ctx), opts);
}

/// A result into the run; one that ends a turn a person stopped is no
/// failure for a chat, and "interrupted" for a job.
fn apply_result(st: &mut St, m: &Map<String, Value>, chat: bool, cut: bool) {
    if cut {
        apply(st, m, (!chat).then(|| "interrupted".to_string()), true);
    } else {
        apply(st, m, None, false);
    }
}

fn status_of(st: &St) -> RunStatus {
    st.ctx.as_ref().map_or(RunStatus::Done, |c| c.status())
}

impl Shared {
    /// Closes stdin once canopy's own requests and the follow-ups that send
    /// them are done.
    fn end_input(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move {
            loop {
                let notified = me.quiet.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                {
                    let st = me.lock();
                    if st.follow_ups == 0 && st.asked.is_empty() {
                        if let Some(tx) = &st.tx {
                            let _ = tx.send(WriteOp::End);
                        }
                        return;
                    }
                }
                notified.await;
            }
        });
    }

    /// A control request from canopy to the CLI, settled by its
    /// control_response, an error, or the wait without one.
    fn request(self: &Arc<Self>, subtype: &str, body: Map<String, Value>) -> BoxFut<Reply> {
        let ms = self.opts.request_ms.unwrap_or(REQUEST_MS);
        let (tx, rx) = oneshot::channel();
        let id = {
            let mut st = self.lock();
            if st.closed || st.tx.is_none() {
                return Box::pin(async { Reply::ended("the run ended") });
            }
            st.asks += 1;
            let id = format!("canopy-{}", st.asks);
            st.asked.insert(id.clone(), tx);
            let mut request = Map::new();
            request.insert("subtype".into(), Value::String(subtype.into()));
            request.extend(body);
            send(
                &st,
                &json!({ "type": "control_request", "request_id": id, "request": request }),
            );
            id
        };
        let me = self.clone();
        Box::pin(async move {
            let reply = match tokio::time::timeout(Duration::from_millis(ms), rx).await {
                Ok(Ok((result, ack))) => Reply {
                    result,
                    _ack: Some(ack),
                },
                Ok(Err(_)) => Reply::ended("the run ended"),
                Err(_) => {
                    me.lock().asked.remove(&id);
                    Reply::ended("no answer")
                }
            };
            me.quiet.notify_waiters();
            reply
        })
    }

    /// After a plan's approval: bypass when the user chose "run on its own",
    /// else acceptEdits. A switch that fails still leaves the plan approved,
    /// and says so while the run is live.
    async fn switch_mode(self: &Arc<Self>, auto: bool) {
        let ctx = match self.lock().ctx.clone() {
            Some(c) => c,
            None => return,
        };
        let say = |me: &Arc<Shared>, text: String| {
            let closed = me.lock().closed;
            if !closed && ctx.status().active() {
                ctx.note(&text);
            }
        };
        let mode = |m: &str| {
            let mut b = Map::new();
            b.insert("mode".into(), Value::String(m.into()));
            b
        };
        let first = if auto {
            Some(
                self.request("set_permission_mode", mode("bypassPermissions"))
                    .await,
            )
        } else {
            None
        };
        if let Some(r) = &first {
            match &r.result {
                Ok(_) => return,
                Err(e) => say(
                    self,
                    format!("could not run on its own ({e}); asking before commands instead"),
                ),
            }
        }
        let edits = self.request("set_permission_mode", mode("acceptEdits"));
        drop(first);
        let r = edits.await;
        if let Err(e) = &r.result {
            say(
                self,
                format!("could not switch to acceptEdits ({e}); every edit will ask"),
            );
        }
    }

    /// Applies a held result once its wait is up with no turn begun.
    fn arm_grace(self: &Arc<Self>, st: &mut St, chat: bool) {
        if st.held.is_none() || st.grace.is_some() {
            return;
        }
        let steer = st.held_for_steer;
        let cut = st.held_cut;
        let held_seq = st.held_seq;
        st.grace_seq += 1;
        let mine = st.grace_seq;
        st.grace = Some(mine);
        let ms = if steer {
            self.opts.steer_grace_ms.unwrap_or(STEER_GRACE_MS)
        } else {
            self.opts.held_grace_ms.unwrap_or(HELD_GRACE_MS)
        };
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            let mut st = me.lock();
            if st.grace != Some(mine) {
                return;
            }
            st.grace = None;
            if st.held_seq != held_seq {
                return;
            }
            let Some(held) = st.held.take() else { return };
            st.held_cut = false;
            if steer {
                st.unread.retain(|s| !*s);
            }
            st.fold.held_turns.get_or_insert(0.0);
            apply_result(&mut st, &held, chat, cut);
            if !chat {
                drop(st);
                me.end_input();
                let mut st = me.lock();
                st.over = status_of(&st) != RunStatus::Working;
            }
        });
    }

    /// What one system message says about background work.
    fn note_background(st: &mut St, m: &Map<String, Value>) {
        match str_at(m, "subtype") {
            "background_tasks_changed" => {
                if let Some(tasks) = m.get("tasks").and_then(Value::as_array) {
                    st.agents = tasks
                        .iter()
                        .filter_map(Value::as_object)
                        .filter(|t| str_at(t, "task_type") == "local_agent")
                        .map(|t| str_at(t, "task_id").to_string())
                        .collect();
                }
            }
            "task_started" if str_at(m, "task_type") == "local_agent" => {
                st.agents.insert(str_at(m, "task_id").to_string());
            }
            "task_notification" => {
                st.agents.remove(str_at(m, "task_id"));
            }
            _ => {}
        }
    }

    /// A control request from the CLI. Only can_use_tool is understood;
    /// the rest get an error reply so the CLI never waits on canopy. The
    /// prompt is parked here, before the next wire line is read.
    fn control(self: &Arc<Self>, st: &mut St, m: &Map<String, Value>) {
        let request_id = str_at(m, "request_id").to_string();
        let empty = Map::new();
        let request = m
            .get("request")
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        if str_at(request, "subtype") != "can_use_tool" {
            send(
                st,
                &json!({ "type": "control_response", "response": { "subtype": "error", "request_id": request_id, "error": "not supported by canopy" } }),
            );
            return;
        }
        let tool = str_at(request, "tool_name").to_string();
        let input = request
            .get("input")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let Some(ctx) = st.ctx.clone() else {
            reply(st, &request_id, deny("The run is gone."));
            return;
        };
        enum Kind {
            Plan,
            Question,
            Permission,
        }
        let (asked, kind) = if tool == "ExitPlanMode" {
            let plan = crate::pathx::js_trim(str_at(&input, "plan")).to_string();
            if plan.is_empty() {
                reply(
                    st,
                    &request_id,
                    deny("The plan came through empty. Present it again with ExitPlanMode."),
                );
                return;
            }
            ctx.proposal(&plan);
            let auto = ctx.yolo();
            (
                ctx.ask(PromptInput::Proposal { plan, auto }, &request_id, None),
                Kind::Plan,
            )
        } else if tool == "AskUserQuestion" {
            let questions = parse_questions(&input);
            if questions.is_empty() {
                reply(st, &request_id, deny("The question could not be shown."));
                return;
            }
            (
                ctx.ask(PromptInput::Question { questions }, &request_id, None),
                Kind::Question,
            )
        } else {
            let p = permission_ask(&tool, &input, &ctx.cwd);
            (
                ctx.ask(PromptInput::Permission(p), &request_id, None),
                Kind::Permission,
            )
        };
        let me = self.clone();
        tokio::spawn(async move {
            let a = asked.await;
            let (result, after) = match kind {
                Kind::Plan => match a {
                    RunAnswer::Approve { .. } | RunAnswer::Allow { .. } => {
                        let auto = matches!(a, RunAnswer::Approve { auto: true }) && ctx.yolo();
                        (allow(&input), Some(auto))
                    }
                    RunAnswer::Deny { message: Some(m) } if !m.is_empty() => (deny(&m), None),
                    _ => (deny(PLAN_TURNED_DOWN), None),
                },
                Kind::Question => match a {
                    RunAnswer::Answers { answers } => {
                        let mut updated = input.clone();
                        updated.insert("answers".into(), Value::Object(answers));
                        (allow(&updated), None)
                    }
                    RunAnswer::Deny { message: Some(m) } if !m.is_empty() => (deny(&m), None),
                    _ => (
                        deny("The user closed the question without answering. Stop and summarize."),
                        None,
                    ),
                },
                Kind::Permission => match a {
                    RunAnswer::Allow { .. } | RunAnswer::AllowAll => (allow(&input), None),
                    RunAnswer::Deny { message: Some(m) } if !m.is_empty() => (deny(&m), None),
                    _ => (
                        deny(
                            "The user declined this in canopy. Do not retry it; continue without it, or stop and explain what is left.",
                        ),
                        None,
                    ),
                },
            };
            {
                let mut st = me.lock();
                reply(&st, &request_id, result);
                if after.is_some() {
                    st.follow_ups += 1;
                }
            }
            if let Some(auto) = after {
                me.switch_mode(auto).await;
                me.lock().follow_ups -= 1;
                me.quiet.notify_waiters();
            }
        });
    }

    /// One wire message. Err ends the run with that failure; Ok(false)
    /// stops reading.
    fn handle(self: &Arc<Self>, m: &Map<String, Value>) -> Result<bool, String> {
        let mut st = self.lock();
        let Some(ctx) = st.ctx.clone() else {
            return Ok(true);
        };
        let chat = ctx.chat();
        let kind = str_at(m, "type");
        if kind == "system" && str_at(m, "subtype") == "init" {
            if let Some(cmds) = m.get("slash_commands").and_then(Value::as_array) {
                let names: Vec<String> = cmds
                    .iter()
                    .filter_map(|c| c.as_str().map(String::from))
                    .collect();
                crate::mentions::note_cli_commands("claude", &names);
            }
            if !st.init_checked {
                st.init_checked = true;
                let down = servers_down(m, ctx.spec.servers.as_deref().unwrap_or(&[]));
                if !down.is_empty() {
                    if let Some(k) = &st.kill {
                        k();
                    }
                    return Err(format!(
                        "a loadout server did not start here: {}",
                        down.join(", ")
                    ));
                }
            }
        }
        let session = str_at(m, "session_id");
        if !session.is_empty() && !st.session_seen {
            st.session_seen = true;
            ctx.session(session);
        }
        if st.held.is_some() && st.agents.is_empty() && wakes(m) {
            st.woke = true;
            clear_grace(&mut st);
        }
        if kind == "control_response" {
            let empty = Map::new();
            let r = m
                .get("response")
                .and_then(Value::as_object)
                .unwrap_or(&empty);
            if let Some(tx) = st.asked.remove(str_at(r, "request_id")) {
                let reply = if str_at(r, "subtype") == "success" {
                    Ok(r.get("response")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default())
                } else {
                    Err(match str_at(r, "error") {
                        "" => "refused".to_string(),
                        e => e.to_string(),
                    })
                };
                let (ack, acked) = oneshot::channel();
                if tx.send((reply, ack)).is_ok() {
                    st.ack = Some(acked);
                }
                self.quiet.notify_waiters();
            }
            return Ok(true);
        }
        if st.over && kind != "system" {
            // a turn after a job's result is the CLI taking a nudge it did
            // not fit into the turn: not the run's
            if let Some(k) = &st.kill {
                k();
            }
            return Ok(false);
        }
        if is_replay(m) {
            st.unread.pop_front();
            return Ok(true);
        }
        if kind == "control_request" {
            self.control(&mut st, m);
        } else if kind == "control_cancel_request" {
            ctx.withdraw(str_at(m, "request_id"));
        } else {
            clear_grace(&mut st);
            if kind == "system" {
                Self::note_background(&mut st, m);
            }
            let steering = st.unread.iter().any(|s| *s);
            if kind == "result" && (!st.agents.is_empty() || steering) {
                if let Some(held) = &st.held {
                    let n = num_at(held, "num_turns");
                    st.fold.held_turns = Some(st.fold.held_turns.unwrap_or(0.0) + n);
                }
                st.held = Some(m.clone());
                st.held_seq += 1;
                st.held_for_steer = st.agents.is_empty();
                st.woke = false;
                st.held_cut = st.cut;
                st.cut = false;
                if st.held_for_steer {
                    self.arm_grace(&mut st, chat);
                }
                return Ok(true);
            }
            if kind == "result"
                && let Some(held) = st.held.take()
            {
                let n = num_at(&held, "num_turns");
                st.fold.held_turns = Some(st.fold.held_turns.unwrap_or(0.0) + n);
                st.held_cut = false;
            }
            if kind == "result" {
                let cut = st.cut;
                st.cut = false;
                apply_result(&mut st, m, chat, cut);
            } else {
                apply(&mut st, m, None, false);
            }
            if kind == "result" && !chat {
                self.end_input();
                st.over = ctx.status() != RunStatus::Working;
            }
            if st.held.is_some() && st.agents.is_empty() && !st.woke {
                self.arm_grace(&mut st, chat);
            }
        }
        Ok(true)
    }

    async fn drive(self: Arc<Self>, message: String) {
        let Some(ctx) = self.lock().ctx.clone() else {
            return;
        };
        let chat = ctx.chat();
        {
            let mut st = self.lock();
            st.agents.clear();
            st.held = None;
            st.held_cut = false;
            st.woke = false;
            st.unread.clear();
            st.cut = false;
            st.fold.held_turns = None;
            st.fold.turn_start = crate::types::now_ms();
            clear_grace(&mut st);
            st.closed = false;
        }
        let command: Vec<String> = if ctx.spawn.is_some() {
            vec!["claude".into()]
        } else if let Some(c) = self.opts.command.clone().filter(|c| !c.is_empty()) {
            c
        } else {
            let bin = self.lock().bin.clone();
            vec![
                bin.or_else(claude_binary)
                    .unwrap_or_else(|| "claude".into()),
            ]
        };
        let mut agent = ctx.agent.clone();
        if let Some(m) = agent.as_object_mut() {
            m.insert("harness".into(), Value::String("claude".into()));
        }
        let agent = normalize_agent(&agent);
        let mut argv = command;
        argv.extend(cli_args(&ctx.spec, &agent, ctx.stage));
        if let Some(f) = self.lock().framing.clone() {
            append_system(&mut argv, &f);
        }
        let base: Env = self
            .opts
            .base_env
            .clone()
            .unwrap_or_else(|| std::env::vars().collect());
        let env = spawn_env(
            &ctx.env,
            ctx.stage,
            ctx.spawn.is_some(),
            ctx.pass.as_ref(),
            &base,
        );
        let spawn: SpawnFn = ctx
            .spawn
            .clone()
            .or_else(|| self.opts.spawn.clone())
            .unwrap_or_else(|| Arc::new(plain_spawn));
        let started = match spawn(&argv, &ctx.cwd, &env) {
            Ok(p) => p,
            Err(e) => {
                ctx.exited(DriveExit {
                    code: None,
                    stderr: String::new(),
                    error: Some(e.to_string()),
                });
                return;
            }
        };
        let mut proc: Proc = match &ctx.track {
            Some(t) => t(started),
            None => started,
        };
        // the writer owns stdin: every line in order, then the close
        let (tx, mut rx) = mpsc::unbounded_channel::<WriteOp>();
        if let Some(mut stdin) = proc.stdin.take() {
            tokio::spawn(async move {
                while let Some(op) = rx.recv().await {
                    match op {
                        WriteOp::Line(text) => {
                            let line = format!("{text}\n");
                            if stdin.write_all(line.as_bytes()).await.is_err()
                                || stdin.flush().await.is_err()
                            {
                                // the process is gone; the read loop will say so
                                while rx.recv().await.is_some() {}
                                return;
                            }
                        }
                        WriteOp::End => {
                            let _ = stdin.shutdown().await;
                            return;
                        }
                    }
                }
            });
        }
        // stderr's last STDERR_CAP characters
        let stderr_buf = Arc::new(Mutex::new(String::new()));
        let stderr_done = {
            let buf = stderr_buf.clone();
            let err = proc.stderr.take();
            tokio::spawn(async move {
                let Some(mut err) = err else { return };
                let mut bytes = vec![];
                let _ = err.read_to_end(&mut bytes).await;
                let text = String::from_utf8_lossy(&bytes).into_owned();
                *buf.lock().unwrap_or_else(|e| e.into_inner()) = tail16(&text, STDERR_CAP);
            })
        };
        {
            let mut st = self.lock();
            st.tx = Some(tx);
            st.kill = Some(proc.kill.clone());
            send_user(&mut st, &message, false);
        }
        let mut failure: Option<String> = None;
        if let Some(mut out) = proc.stdout.take() {
            let mut split = LineSplitter::default();
            let mut chunk = vec![0u8; 64 * 1024];
            'read: loop {
                let n = match out.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                for raw in split.push(&chunk[..n]) {
                    let more = self.line(&ctx, &raw);
                    self.drain().await;
                    match more {
                        Ok(true) => self.acked().await,
                        Ok(false) => break 'read,
                        Err(e) => {
                            failure = Some(e);
                            break 'read;
                        }
                    }
                }
            }
            if failure.is_none() {
                for raw in split.flush() {
                    let more = self.line(&ctx, &raw);
                    self.drain().await;
                    match more {
                        Ok(true) => self.acked().await,
                        Ok(false) => break,
                        Err(e) => {
                            failure = Some(e);
                            break;
                        }
                    }
                }
            }
        }
        if let Some(error) = failure {
            let stderr = stderr_buf.lock().unwrap_or_else(|e| e.into_inner()).clone();
            ctx.exited(DriveExit {
                code: None,
                stderr,
                error: Some(error),
            });
            self.finally();
            return;
        }
        let (held, held_cut) = {
            let mut st = self.lock();
            clear_grace(&mut st);
            // no reply comes now; a follow-up waiting on one gives up at once
            st.closed = true;
            for (_, tx) in st.asked.drain() {
                let _ = tx.send((Err("the run ended".into()), oneshot::channel().0));
            }
            let held = st.held.take();
            let cut = std::mem::take(&mut st.held_cut);
            (held, cut)
        };
        self.quiet.notify_waiters();
        let code = proc.exited.await;
        let _ = tokio::time::timeout(STDERR_WAIT, stderr_done).await;
        let stderr = stderr_buf.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(held) = held {
            let mut st = self.lock();
            let tail = crate::pathx::js_trim(&stderr).to_string();
            st.fold.held_turns.get_or_insert(0.0);
            if code == Some(0) {
                apply_result(&mut st, &held, chat, held_cut);
            } else {
                let code = code.map_or_else(|| "null".to_string(), |c| c.to_string());
                let more = if tail.is_empty() {
                    String::new()
                } else {
                    format!(": {tail}")
                };
                apply(
                    &mut st,
                    &held,
                    Some(format!(
                        "Claude Code exited (code {code}) while a subagent ran{more}"
                    )),
                    held_cut,
                );
            }
        }
        ctx.exited(DriveExit {
            code,
            stderr,
            error: None,
        });
        self.finally();
    }

    /// Waits while the code a reply was just handed to acts on it.
    async fn drain(&self) {
        if let Some(d) = &self.opts.drained {
            d().await;
        }
    }

    async fn acked(&self) {
        let rx = self.lock().ack.take();
        if let Some(rx) = rx {
            let _ = tokio::time::timeout(Duration::from_secs(2), rx).await;
        }
    }

    /// One raw stdout line: trimmed, tapped, parsed and handled.
    fn line(self: &Arc<Self>, ctx: &RunCtx, raw: &str) -> Result<bool, String> {
        let line = crate::pathx::js_trim(raw);
        if line.is_empty() {
            return Ok(true);
        }
        ctx.wire(WireDir::Out, line);
        match serde_json::from_str::<Value>(line) {
            Ok(Value::Object(m)) => self.handle(&m),
            _ => Ok(true),
        }
    }

    /// What every end of `drive` leaves: no grace, nothing held, no process.
    fn finally(&self) {
        let mut st = self.lock();
        clear_grace(&mut st);
        st.held = None;
        st.held_cut = false;
        st.tx = None;
        st.kill = None;
    }
}

/// `s.slice(-n)` in UTF-16 units.
fn tail16(s: &str, n: usize) -> String {
    let total = crate::pathx::js_len(s);
    if total <= n {
        return s.to_string();
    }
    let mut skip = total - n;
    let mut out = String::new();
    for c in s.chars() {
        let w = c.len_utf16();
        if skip >= w {
            skip -= w;
            continue;
        }
        skip = 0;
        out.push(c);
    }
    out
}

fn allow(input: &Map<String, Value>) -> Value {
    json!({ "behavior": "allow", "updatedInput": input })
}

fn deny(message: &str) -> Value {
    json!({ "behavior": "deny", "message": message })
}

fn reply(st: &St, request_id: &str, result: Value) {
    send(
        st,
        &json!({ "type": "control_response", "response": { "subtype": "success", "request_id": request_id, "response": result } }),
    );
}

impl RunDriver for ClaudeDriver {
    fn harness(&self) -> &'static str {
        "claude"
    }

    fn label(&self) -> &'static str {
        "Claude Code"
    }

    fn caps(&self) -> DriverCaps {
        DriverCaps {
            nudge: true,
            steer: true,
            interrupt: true,
            model: true,
        }
    }

    fn check(&self) -> Option<String> {
        if self.me.opts.command.as_ref().is_some_and(|c| !c.is_empty()) {
            return None;
        }
        let bin = claude_binary();
        let missing = bin.is_none();
        self.me.lock().bin = bin;
        missing
            .then(|| "the claude CLI is not on PATH; install Claude Code and sign in first".into())
    }

    fn start(&self, ctx: Arc<RunCtx>, message: String) {
        {
            let mut st = self.me.lock();
            st.fold.cwd = ctx.cwd.clone();
            st.ctx = Some(ctx);
        }
        tokio::spawn(self.me.clone().drive(message));
    }

    fn frame(&self, framing: String) -> bool {
        self.me.lock().framing = Some(framing);
        true
    }

    fn say(&self, text: String) {
        let mut st = self.me.lock();
        st.fold.turn_start = crate::types::now_ms();
        st.fold.held_turns = None;
        send_user(&mut st, &text, false);
    }

    fn steer(&self, text: &str) -> bool {
        let mut st = self.me.lock();
        let live = st.ctx.as_ref().is_some_and(|c| c.status().active());
        if st.tx.is_none() || st.closed || st.over || !live {
            return false;
        }
        send_user(&mut st, text, true);
        true
    }

    fn interrupt(&self) -> bool {
        {
            let mut st = self.me.lock();
            let Some(ctx) = st.ctx.clone() else {
                return false;
            };
            if st.tx.is_none() || st.closed || st.over || (st.held.is_some() && !st.woke) {
                return false;
            }
            if !matches!(ctx.status(), RunStatus::Working | RunStatus::Waiting) {
                return false;
            }
            st.cut = true;
        }
        let asked = self.me.request("interrupt", Map::new());
        tokio::spawn(async move {
            let _ = asked.await;
        });
        true
    }

    fn nudge(&self, text: &str) -> bool {
        let mut st = self.me.lock();
        let Some(ctx) = st.ctx.clone() else {
            return false;
        };
        if st.tx.is_none() || st.closed || ctx.chat() || ctx.status() != RunStatus::Working {
            return false;
        }
        send_user(&mut st, text, false);
        true
    }

    fn holding(&self) -> bool {
        let st = self.me.lock();
        !st.agents.is_empty() || (st.held.is_some() && !st.woke)
    }

    fn model(&self, model: String) -> BoxFut<Option<String>> {
        let mut body = Map::new();
        body.insert("model".into(), Value::String(model));
        let asked = self.me.request("set_model", body);
        Box::pin(async move { asked.await.result.err() })
    }

    fn stop(&self) {
        let mut st = self.me.lock();
        let Some(ctx) = st.ctx.clone() else { return };
        if st.tx.is_none() {
            return;
        }
        if ctx.status() == RunStatus::Idle {
            if let Some(tx) = &st.tx {
                let _ = tx.send(WriteOp::End);
            }
        } else {
            // a result held for a subagent is not the run's once it is stopped
            st.held = None;
            st.held_cut = false;
            st.woke = false;
            clear_grace(&mut st);
            if let Some(k) = &st.kill {
                k();
            }
        }
    }
}

#[cfg(test)]
mod tests;
