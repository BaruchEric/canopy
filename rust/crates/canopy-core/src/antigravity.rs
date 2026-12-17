//! Antigravity's ACP v1 driver (`src/core/antigravity.ts`).
//!
//! `agy acp` is a JSON-RPC 2.0 server on stdio. ACP keeps the conversation
//! in `session/*`, streams the story as `session/update`, and asks the
//! client for tool permission with `session/request_permission`. This
//! driver owns that process and bridge (`codexrpc.rs`'s client, with the
//! `jsonrpc` marker on); `acpfold.rs` owns the replayable fold.
//!
//! As in `codexrun.rs`, the driver's state sits behind one mutex taken
//! before the run's own; the spawn, `initialize` and a turn's
//! `session/prompt` go out in the call itself, what follows an answer runs
//! on a task, and a prompt answered by the runner's stop waits for `stop`
//! before it replies, so the stop's own `cancelled` reply goes first, as
//! the TypeScript's does. `AntigravityOptions::drained` hands the client
//! the wait on the server's hook task after each line, as in `codexrun.rs`.

use crate::acpfold::{
    AcpFold, acp_fold, acp_input_text, acp_permission_prompt, acp_result, acp_session, acp_turn,
    fold_acp, own_session,
};
use crate::claudedrive::CtxOut;
use crate::codexrpc::{RpcClient, RpcExit, RpcFail, RpcOptions, RpcRequest};
use crate::driver::{
    BoxFut, DrainFn, DriveExit, DriveSpec, DriverCaps, RunCtx, RunDriver, SpawnFn, WireTap,
    plain_spawn, prompt_facts, spawn_env,
};
use crate::runtools::McpLaunch;
use crate::runtypes::{Env, PromptInput, RunAnswer, RunResult};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::Notify;

/// from a cancel or a polite close to a kill
pub const GRACE_MS: u64 = 5_000;
const DETAIL_CAP: usize = 4_000;

fn str_at<'a>(o: &'a Map<String, Value>, k: &str) -> &'a str {
    o.get(k).and_then(Value::as_str).unwrap_or("")
}

fn rec(v: Option<&Value>) -> Map<String, Value> {
    v.and_then(Value::as_object).cloned().unwrap_or_default()
}

/// `rpcKey()`: the string a parked prompt is matched by. Prefixing the
/// type keeps JSON-RPC ids `1` and `"1"` apart; replies use the id itself.
fn rpc_key(id: &Value) -> String {
    match id {
        Value::Number(_) => format!("number:{}", crate::js::template(Some(id))),
        Value::String(s) => format!("string:{s}"),
        other => format!("object:{}", crate::js::template(Some(other))),
    }
}

/// One message as ACP takes it: the text, canopy's framing when the text is
/// a command that has to come first, then each picture sent with it, its
/// bytes inline. One that is gone from the disk is left to its path.
fn prompt_blocks(text: &str, framing: Option<&str>, pictures: &[(String, &str)]) -> Value {
    use base64::Engine as _;
    let mut blocks = vec![json!({ "type": "text", "text": text })];
    if let Some(f) = framing {
        // agy joins the blocks with nothing between them
        blocks.push(json!({ "type": "text", "text": format!("\n\n{f}") }));
    }
    for (path, mime) in pictures {
        if let Ok(bytes) = std::fs::read(path) {
            let data = base64::engine::general_purpose::STANDARD.encode(bytes);
            blocks.push(json!({ "type": "image", "mimeType": mime, "data": data }));
        }
    }
    Value::Array(blocks)
}

/// A line as the run's log keeps it: a picture's bytes go to agy inside the
/// line, and a few of them would fill the log. Its path is in the text.
fn without_pictures(line: &str) -> std::borrow::Cow<'_, str> {
    if line.len() < 4096 || !line.contains(r#""type":"image""#) {
        return line.into();
    }
    let Ok(mut m) = serde_json::from_str::<Value>(line) else {
        return line.into();
    };
    if let Some(blocks) = m
        .pointer_mut("/params/prompt")
        .and_then(Value::as_array_mut)
    {
        for b in blocks.iter_mut().filter(|b| b["type"] == "image") {
            b["data"] = Value::String(String::new());
        }
    }
    crate::js::stringify(&m).into()
}

/// `antigravityArgs()`: the flags `agy acp` itself takes. Models and
/// thinking levels are session options, not flags; in ask mode agy sends
/// every permission its rules do not cover as `session/request_permission`.
pub fn antigravity_args(spec: &DriveSpec, yolo: bool) -> Vec<String> {
    let mut out = vec!["acp".to_string()];
    if yolo {
        out.push("--dangerously-skip-permissions".into());
    }
    for dir in spec.add_dirs.iter().flatten() {
        out.push("--add-dir".into());
        out.push(dir.clone());
    }
    out
}

/// `AntigravityOptions`.
#[derive(Clone, Default)]
pub struct AntigravityOptions {
    /// argv before `acp`; tests use a stand-in ACP process
    pub command: Option<Vec<String>>,
    pub spawn: Option<SpawnFn>,
    pub client: Option<crate::codexrun::ClientInfo>,
    pub grace_ms: Option<u64>,
    /// the env the process starts from, in place of this process's own
    pub base_env: Option<Env>,
    /// awaited after each stdout line (`RpcOptions::drained`): settles once
    /// the server's hooks have heard every change that line made
    pub drained: Option<DrainFn>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Model,
    Effort,
}

impl Role {
    fn word(self) -> &'static str {
        match self {
            Role::Model => "model",
            Role::Effort => "effort",
        }
    }
}

static MODEL_WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?-u:\b)model(?-u:\b)").unwrap());
static EFFORT_WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"thinking|thought|reasoning|effort").unwrap());

fn option_role(option: &Map<String, Value>) -> Option<Role> {
    let category = str_at(option, "category").to_lowercase();
    let text = format!(
        "{} {} {category}",
        str_at(option, "id"),
        str_at(option, "name")
    )
    .to_lowercase();
    if category == "model" || MODEL_WORD.is_match(&text) {
        return Some(Role::Model);
    }
    if matches!(
        category.as_str(),
        "reasoning" | "thinking" | "thought_level" | "effort"
    ) || EFFORT_WORD.is_match(&text)
    {
        return Some(Role::Effort);
    }
    None
}

fn config_options(value: Option<&Value>) -> Vec<Map<String, Value>> {
    value
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_object).cloned().collect())
        .unwrap_or_default()
}

fn select_values(option: &Map<String, Value>) -> Vec<Map<String, Value>> {
    let Some(values) = option.get("options").and_then(Value::as_array) else {
        return vec![];
    };
    values
        .iter()
        .filter_map(Value::as_object)
        .flat_map(|v| match v.get("options") {
            Some(inner @ Value::Array(_)) => config_options(Some(inner)),
            _ => vec![v.clone()],
        })
        .collect()
}

fn normalized_effort(effort: &str) -> Vec<String> {
    let wanted = effort.to_lowercase();
    if wanted == "xhigh" {
        vec!["extra".into(), "xhigh".into()]
    } else {
        vec![wanted]
    }
}

fn option_value(option: &Map<String, Value>, role: Role, requested: &str) -> Option<String> {
    let wanted = match role {
        Role::Effort => normalized_effort(requested),
        Role::Model => vec![requested.to_lowercase()],
    };
    let found = select_values(option).into_iter().find(|v| {
        let id = str_at(v, "value").to_lowercase();
        let name = str_at(v, "name").to_lowercase();
        // model ids are opaque and case-sensitive on the wire
        (role == Role::Model && str_at(v, "value") == requested)
            || wanted.contains(&id)
            || wanted.contains(&name)
    })?;
    Some(str_at(&found, "value").to_string()).filter(|v| !v.is_empty())
}

fn current_string(option: &Map<String, Value>) -> String {
    str_at(option, "currentValue").to_string()
}

fn mcp_servers(mcp: Option<&McpLaunch>) -> Value {
    match mcp {
        None => json!([]),
        Some(m) => json!([{ "name": "canopy", "command": m.command, "args": m.args, "env": [] }]),
    }
}

/// Model ids the legacy ACP set_model extension lists.
fn model_ids(value: Option<&Value>) -> Vec<String> {
    let Some(list) = value.and_then(Value::as_array) else {
        return vec![];
    };
    list.iter()
        .filter_map(|entry| match entry {
            Value::String(s) => Some(s.clone()),
            Value::Object(o) => ["modelId", "model_id", "id"]
                .into_iter()
                .map(|k| str_at(o, k))
                .find(|s| !s.is_empty())
                .map(String::from),
            _ => None,
        })
        .collect()
}

fn advertised_models(value: &Map<String, Value>) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for key in ["availableModels", "models", "modelOptions"] {
        let mut add = |ids: Vec<String>| {
            for id in ids {
                if !out.contains(&id) {
                    out.push(id);
                }
            }
        };
        add(model_ids(value.get(key)));
        let nested = rec(value.get(key));
        for list in ["availableModels", "models", "options"] {
            add(model_ids(nested.get(list)));
        }
    }
    out
}

/// `unsupported()`: what this driver refuses rather than drop silently.
fn unsupported(ctx: &RunCtx) -> Option<&'static str> {
    let spec = &ctx.spec;
    if spec.fork {
        return Some("Antigravity ACP does not support session forks");
    }
    if spec.plugin_dirs.as_ref().is_some_and(|d| !d.is_empty()) {
        return Some("Antigravity ACP does not support plugin directories");
    }
    if spec.settings.as_ref().is_some_and(|s| !s.is_empty()) {
        return Some("Antigravity ACP does not support a settings file");
    }
    // the runner writes canopy's mcp.json and its ACP launch together; only
    // an mcp.json with no session server to send is refused
    if spec.mcp_config.as_ref().is_some_and(|m| !m.is_empty()) && spec.mcp_server.is_none() {
        return Some(
            "Antigravity ACP takes MCP servers through session setup, not an mcp.json file",
        );
    }
    if spec.servers.as_ref().is_some_and(|s| !s.is_empty()) {
        return Some("Antigravity ACP cannot attach loadout MCP servers here");
    }
    if spec.permission_mode.as_ref().is_some_and(|m| !m.is_empty()) {
        return Some("Antigravity ACP does not support canopy's plan permission mode");
    }
    if ctx
        .agent
        .get("provider")
        .and_then(Value::as_str)
        .is_some_and(|p| !p.is_empty())
    {
        return Some("Antigravity ACP does not support a configured provider");
    }
    let extra = ctx.agent.get("extra").and_then(Value::as_str).unwrap_or("");
    if !crate::pathx::js_trim(extra).is_empty() {
        return Some("Antigravity ACP does not support extra flags");
    }
    if spec.canopy && spec.mcp_server.is_none() {
        return Some("Antigravity ACP could not find canopy's MCP server");
    }
    None
}

fn permission_options(params: &Map<String, Value>) -> Vec<Map<String, Value>> {
    config_options(params.get("options"))
}

/// `choosePermission()`: every canopy approval is a one-time ACP decision,
/// "allow all" included: RunCtx owns that scope. An unknown option is never
/// approval: with no reject on offer, the answer is cancelled.
fn choose_permission(params: &Map<String, Value>, answer: &RunAnswer, cancelled: bool) -> Value {
    let cancel = json!({ "outcome": { "outcome": "cancelled" } });
    if cancelled {
        return cancel;
    }
    let allow = matches!(answer, RunAnswer::Allow { .. } | RunAnswer::AllowAll);
    let desired: &[&str] = if allow {
        &["allow_once"]
    } else {
        &["reject_once", "reject_always"]
    };
    permission_options(params)
        .iter()
        .find(|o| desired.contains(&str_at(o, "kind")) && !str_at(o, "optionId").is_empty())
        .map(|o| json!({ "outcome": { "outcome": "selected", "optionId": str_at(o, "optionId") } }))
        .unwrap_or(cancel)
}

fn permission_detail(params: &Map<String, Value>, command: Option<&str>) -> String {
    let call = rec(params.get("toolCall"));
    let input = acp_input_text(call.get("rawInput"), command);
    let content = call
        .get("content")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_object)
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    let joined = [input, content]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    crate::js::slice_units(&joined, 0, Some(DETAIL_CAP))
}

#[derive(Default)]
struct St {
    ctx: Option<Arc<RunCtx>>,
    rpc: Option<RpcClient>,
    fold: AcpFold,
    session: Option<String>,
    config: Vec<Map<String, Value>>,
    models: HashSet<String>,
    turning: bool,
    starting: bool,
    stopping: bool,
    cut: bool,
    closed: bool,
    failure: Option<String>,
    timer: Option<u64>,
    timer_seq: u64,
    grace_killed: bool,
    /// parked permission prompts by their key, in the order they came,
    /// with the JSON-RPC id the reply goes under
    pending: Vec<(String, Value)>,
    replied: HashSet<String>,
    completed_tools: HashSet<String>,
    tool_calls: i64,
    capped: Option<String>,
    /// this turn's denials that came with a reason: ACP's reply carries no
    /// words, so agy hears them as the next message once the turn ends
    reasons: Vec<(String, String)>,
    /// reason messages sent since the last message from outside
    follow_ups: u32,
    /// canopy's framing, when the first message is a command
    framing: Option<String>,
    stop_called: bool,
}

struct Shared {
    opts: AntigravityOptions,
    st: Mutex<St>,
    stop_seen: Notify,
}

/// Why setting the session up failed.
enum Fail {
    Rpc(Box<RpcFail>),
    Plain(String),
}

impl Fail {
    fn message(&self) -> String {
        match self {
            Fail::Rpc(e) => e.message(),
            Fail::Plain(m) => m.clone(),
        }
    }
}

impl From<RpcFail> for Fail {
    fn from(e: RpcFail) -> Fail {
        Fail::Rpc(Box::new(e))
    }
}

/// `AntigravityDriver`.
pub struct AntigravityDriver {
    me: Arc<Shared>,
}

impl AntigravityDriver {
    pub fn new(opts: AntigravityOptions) -> AntigravityDriver {
        AntigravityDriver {
            me: Arc::new(Shared {
                opts,
                st: Mutex::new(St::default()),
                stop_seen: Notify::new(),
            }),
        }
    }
}

impl Default for AntigravityDriver {
    fn default() -> Self {
        Self::new(AntigravityOptions::default())
    }
}

fn plain_result(text: String, turns: f64) -> RunResult {
    RunResult {
        text,
        duration_ms: 0.0,
        turns,
        ..Default::default()
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, St> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn open(self: &Arc<Self>, message: String) {
        let mut st = self.lock();
        let Some(ctx) = st.ctx.clone() else { return };
        let command: Vec<String> = if ctx.spawn.is_some() {
            vec!["agy".into()]
        } else {
            self.opts
                .command
                .clone()
                .filter(|c| !c.is_empty())
                .unwrap_or_else(|| vec!["agy".into()])
        };
        let yolo = ctx.agent.get("yolo").and_then(Value::as_bool) == Some(true);
        let mut argv = command;
        argv.extend(antigravity_args(&ctx.spec, yolo));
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
                drop(st);
                ctx.exited(DriveExit {
                    code: None,
                    stderr: String::new(),
                    error: Some(format!("could not start Antigravity: {e}")),
                });
                return;
            }
        };
        let proc = match &ctx.track {
            Some(t) => t(started),
            None => started,
        };
        let tap: WireTap = {
            let c = ctx.clone();
            Arc::new(move |d, l| c.wire(d, &without_pictures(l)))
        };
        let rpc = RpcClient::new(
            proc,
            RpcOptions {
                tap: Some(tap),
                jsonrpc: true,
                drained: self.opts.drained.clone(),
                ..Default::default()
            },
        );
        st.rpc = Some(rpc.clone());
        let me = self.clone();
        rpc.on_notification(Arc::new(move |method, params| {
            me.notified(method, rec(params.as_ref()));
            Ok(())
        }));
        let me = self.clone();
        rpc.on_request(Arc::new(move |req| {
            me.requested(req);
            Ok(())
        }));
        let me = self.clone();
        rpc.on_done(Box::new(move |exit| me.gone(exit)));
        rpc.start();
        if st.stopping {
            self.close(&mut st);
            return;
        }
        st.starting = true;
        let client = self
            .opts
            .client
            .clone()
            .unwrap_or_else(|| crate::codexrun::ClientInfo::canopy("0"));
        let init = rpc.request(
            "initialize",
            Some(json!({
                "protocolVersion": 1,
                "clientCapabilities": {
                    "auth": { "terminal": false },
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false,
                    "plan": {},
                },
                "clientInfo": client.to_json(),
            })),
        );
        drop(st);
        let me = self.clone();
        tokio::spawn(async move {
            let out = me.clone().opened(init, message).await;
            if let Err(err) = out {
                let mut st = me.lock();
                st.starting = false;
                match &err {
                    Fail::Rpc(e) if matches!(**e, RpcFail::Error { code, .. } if code == -32000.0) =>
                    {
                        st.failure = Some(
                            "Antigravity authentication required; run `agy acp --login` first"
                                .into(),
                        );
                    }
                    Fail::Rpc(e) if e.closed() => return,
                    other => {
                        st.failure = Some(format!(
                            "could not start the Antigravity session: {}",
                            other.message()
                        ));
                    }
                }
                if let Some(rpc) = &st.rpc {
                    rpc.kill();
                }
            }
        });
    }

    async fn opened(
        self: Arc<Self>,
        init: BoxFut<Result<Value, RpcFail>>,
        message: String,
    ) -> Result<(), Fail> {
        let init = init.await?;
        let Some(init) = init.as_object() else {
            return Err(Fail::Plain(
                "Antigravity returned an invalid initialize response".into(),
            ));
        };
        match init.get("protocolVersion") {
            Some(v) if v.as_f64() == Some(1.0) => {}
            other => {
                let shown = match other {
                    None | Some(Value::Null) => "missing".to_string(),
                    Some(v) => crate::js::template(Some(v)),
                };
                return Err(Fail::Plain(format!(
                    "Antigravity negotiated unsupported ACP protocol version {shown}"
                )));
            }
        }
        let raw = init.get("agentCapabilities");
        if raw.is_some_and(|r| !r.is_object()) {
            return Err(Fail::Plain(
                "Antigravity returned invalid agent capabilities".into(),
            ));
        }
        let capabilities = rec(raw);
        let load = capabilities.get("loadSession") == Some(&Value::Bool(true));
        let (rpc, ctx, asked, method, resume) = {
            let st = self.lock();
            let (Some(rpc), Some(ctx)) = (st.rpc.clone(), st.ctx.clone()) else {
                return Ok(());
            };
            let resume = ctx.spec.resume.clone().filter(|r| !r.is_empty());
            if resume.is_some() && !load {
                return Err(Fail::Plain(
                    "Antigravity ACP does not advertise session/load".into(),
                ));
            }
            let method = if resume.is_some() {
                "session/load"
            } else {
                "session/new"
            };
            let mut params = Map::new();
            params.insert("cwd".into(), Value::String(ctx.cwd.clone()));
            params.insert(
                "mcpServers".into(),
                mcp_servers(ctx.spec.mcp_server.as_ref()),
            );
            if let Some(r) = &resume {
                params.insert("sessionId".into(), Value::String(r.clone()));
            }
            let dirs = rec(capabilities.get("sessionCapabilities"))
                .get("additionalDirectories")
                .is_some_and(Value::is_object);
            if let Some(d) = ctx.spec.add_dirs.as_ref().filter(|d| dirs && !d.is_empty()) {
                params.insert("additionalDirectories".into(), json!(d));
            }
            let asked = rpc.request(method, Some(Value::Object(params)));
            (rpc, ctx, asked, method, resume)
        };
        let started = asked.await?;
        let Some(started) = started.as_object() else {
            return Err(Fail::Plain(format!(
                "Antigravity returned an invalid {method} response"
            )));
        };
        {
            let mut st = self.lock();
            Self::capture_models(&mut st, started);
            let id = acp_session(&mut st.fold, started, resume.as_deref().unwrap_or(""));
            if id.is_empty() {
                return Err(Fail::Plain(
                    "Antigravity started a session without an id".into(),
                ));
            }
            st.session = Some(id.clone());
            ctx.session(&id);
            st.config = config_options(started.get("configOptions"));
            Self::capture_current_model(&mut st);
        }
        let model = ctx
            .agent
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("default")
            .to_string();
        let effort = ctx
            .agent
            .get("effort")
            .and_then(Value::as_str)
            .unwrap_or("default")
            .to_string();
        if model != "default" {
            self.set_config(Role::Model, &model, true).await?;
        }
        if effort != "default" {
            self.set_config(Role::Effort, &effort, true).await?;
        }
        let mut st = self.lock();
        st.starting = false;
        if st.stopping {
            rpc.kill();
            return Ok(());
        }
        self.send(&mut st, message, true, false);
        Ok(())
    }

    fn capture_current_model(st: &mut St) {
        let Some(option) = st
            .config
            .iter()
            .find(|o| option_role(o) == Some(Role::Model))
            .cloned()
        else {
            return;
        };
        let current = current_string(&option);
        if !current.is_empty() {
            st.fold.model = current;
        }
        for v in select_values(&option) {
            let id = str_at(&v, "value");
            if !id.is_empty() {
                st.models.insert(id.to_string());
            }
        }
    }

    fn capture_models(st: &mut St, value: &Map<String, Value>) {
        for id in advertised_models(value) {
            st.models.insert(id);
        }
        for option in config_options(value.get("configOptions")) {
            if option_role(&option) != Some(Role::Model) {
                continue;
            }
            for m in select_values(&option) {
                let id = str_at(&m, "value");
                if !id.is_empty() {
                    st.models.insert(id.to_string());
                }
            }
        }
    }

    /// Sets the session's model or thinking level, through its config
    /// option, else (for a model) the legacy `session/set_model` when agy
    /// advertised that exact id.
    async fn set_config(&self, role: Role, requested: &str, required: bool) -> Result<(), Fail> {
        let quote = crate::js::stringify(&json!(requested));
        let (rpc, session, option, value) = {
            let st = self.lock();
            let (Some(rpc), Some(session)) = (st.rpc.clone(), st.session.clone()) else {
                return Err(Fail::Plain("its Antigravity session is not open".into()));
            };
            if rpc.closed() {
                return Err(Fail::Plain("its Antigravity session is not open".into()));
            }
            let option = st
                .config
                .iter()
                .find(|o| option_role(o) == Some(role))
                .cloned();
            // `agy models` prints ids with the thinking level in them, while
            // the model option lists bare names; agy takes such an id as the
            // option's value and sets both
            let value = option.as_ref().and_then(|o| {
                option_value(o, role, requested).or_else(|| {
                    (role == Role::Model && st.models.contains(requested))
                        .then(|| requested.to_string())
                })
            });
            (rpc, session, option, value)
        };
        if let Some(option) = &option {
            let Some(value) = value else {
                let advertised = select_values(option)
                    .iter()
                    .map(|c| match str_at(c, "value") {
                        "" => str_at(c, "name").to_string(),
                        v => v.to_string(),
                    })
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(Fail::Plain(format!(
                    "Antigravity does not offer {} {quote} (advertised: {})",
                    role.word(),
                    if advertised.is_empty() {
                        "none"
                    } else {
                        &advertised
                    }
                )));
            };
            if current_string(option) == value {
                if role == Role::Model {
                    self.lock().fold.model = value;
                }
                return Ok(());
            }
            let response = rpc
                .request(
                    "session/set_config_option",
                    Some(json!({ "sessionId": session, "configId": str_at(option, "id"), "value": value })),
                )
                .await?;
            let response = rec(Some(&response));
            let mut st = self.lock();
            let next = config_options(response.get("configOptions"));
            if !next.is_empty() {
                st.config = next;
                Self::capture_models(&mut st, &response);
                Self::capture_current_model(&mut st);
            }
            if role == Role::Model {
                st.fold.model = value;
            }
            return Ok(());
        }
        if role == Role::Model {
            // `session/set_model` is an unstable extension, safe only for an
            // id the server advertised
            if !self.lock().models.contains(requested) {
                return Err(Fail::Plain(format!(
                    "Antigravity did not advertise model {quote}; refusing session/set_model"
                )));
            }
            rpc.request(
                "session/set_model",
                Some(json!({ "sessionId": session, "modelId": requested })),
            )
            .await?;
            self.lock().fold.model = requested.to_string();
            return Ok(());
        }
        if required {
            return Err(Fail::Plain(format!(
                "Antigravity did not advertise a thinking-level option for {quote}"
            )));
        }
        Ok(())
    }

    /// One message as a `session/prompt`, sent at once; its answer is read
    /// on a task.
    fn send(self: &Arc<Self>, st: &mut St, text: String, first: bool, follow_up: bool) {
        let (Some(rpc), Some(ctx), Some(session)) =
            (st.rpc.clone(), st.ctx.clone(), st.session.clone())
        else {
            return;
        };
        if rpc.closed() || st.closed {
            return;
        }
        // a reason's turn carries on the message's: its time counts from there
        let at = st.fold.turn_at;
        acp_turn(&mut st.fold, crate::types::now_ms());
        if follow_up {
            st.fold.turn_at = at;
        }
        st.reasons.clear();
        st.completed_tools.clear();
        st.tool_calls = 0;
        st.capped = None;
        st.turning = true;
        let prompt = prompt_blocks(
            &text,
            st.framing.take().as_deref(),
            &crate::attach::attached_images(&text),
        );
        let asked = rpc.request(
            "session/prompt",
            Some(json!({ "sessionId": session, "prompt": prompt })),
        );
        let me = self.clone();
        tokio::spawn(async move {
            let r = asked.await;
            let mut st = me.lock();
            let chat = ctx.chat();
            let response = match r {
                Ok(Value::Object(m)) => Ok(m),
                Ok(_) => Err(Fail::Plain(
                    "Antigravity returned an invalid session/prompt response".into(),
                )),
                Err(e) => Err(Fail::from(e)),
            };
            match response {
                Ok(response) => {
                    st.turning = false;
                    st.timer = None;
                    if st.stopping {
                        me.close(&mut st);
                        return;
                    }
                    let problem = st
                        .capped
                        .clone()
                        .or_else(|| (st.cut && !chat).then(|| "interrupted".to_string()));
                    let (result, problem) =
                        acp_result(&mut st.fold, &response, problem, crate::types::now_ms());
                    st.cut = false;
                    let reasons = if problem.is_some() {
                        None
                    } else {
                        Self::follow_up(&mut st, &ctx)
                    };
                    if let Some((text, why)) = reasons {
                        // the turn's tokens are counted above; its result is not the run's
                        ctx.note(&format!("told Antigravity why: {why}"));
                        me.send(&mut st, text, false, true);
                        return;
                    }
                    ctx.result(result, problem);
                    if !chat {
                        me.close(&mut st);
                    }
                }
                // a process gone mid-turn is `gone`'s to settle
                Err(Fail::Rpc(e)) if e.closed() => {}
                Err(err) => {
                    st.turning = false;
                    st.timer = None;
                    if st.stopping {
                        me.close(&mut st);
                        return;
                    }
                    let turns = st.fold.turns;
                    if let Some(capped) = st.capped.clone() {
                        ctx.result(
                            plain_result(st.fold.final_text.clone(), turns),
                            Some(capped),
                        );
                        me.close(&mut st);
                        return;
                    }
                    if st.cut {
                        st.cut = false;
                        ctx.result(
                            plain_result(st.fold.final_text.clone(), turns),
                            (!chat).then(|| "interrupted".to_string()),
                        );
                        if !chat {
                            me.close(&mut st);
                        }
                        return;
                    }
                    let problem = format!("Antigravity refused the message: {}", err.message());
                    if first || !chat {
                        st.failure = Some(problem);
                        rpc.kill();
                    } else {
                        ctx.result(plain_result(String::new(), turns), Some(problem));
                    }
                }
            }
        });
    }

    /// The message that tells agy why this turn's denials were made, or
    /// None when none came with a reason or an unattended run said it once.
    fn follow_up(st: &mut St, ctx: &RunCtx) -> Option<(String, String)> {
        let reasons = std::mem::take(&mut st.reasons);
        if reasons.is_empty() || (ctx.spec.unattended.is_some() && st.follow_ups > 0) {
            return None;
        }
        st.follow_ups += 1;
        let text = reasons
            .iter()
            .map(|(what, why)| format!("{what} was declined: {why}"))
            .collect::<Vec<_>>()
            .join("\n");
        let why = reasons
            .iter()
            .map(|(_, why)| why.as_str())
            .collect::<Vec<_>>()
            .join("; ");
        Some((text, why))
    }

    /// `session/cancel` is a notification: an agent that ignores it is
    /// killed after the grace, so the run is never parked forever.
    fn cancel(self: &Arc<Self>, st: &mut St) {
        let (Some(rpc), Some(session)) = (st.rpc.clone(), st.session.clone()) else {
            return;
        };
        if rpc.closed() {
            return;
        }
        Self::cancel_permissions(st);
        rpc.notify("session/cancel", Some(json!({ "sessionId": session })));
        self.kill_later(st);
    }

    fn cancel_permissions(st: &mut St) {
        let Some(rpc) = st.rpc.clone() else { return };
        let ctx = st.ctx.clone();
        for (key, id) in st.pending.clone() {
            if st.replied.contains(&key) {
                continue;
            }
            rpc.reply(&id, json!({ "outcome": { "outcome": "cancelled" } }));
            st.replied.insert(key.clone());
            if let Some(ctx) = &ctx {
                ctx.withdraw(&key);
            }
        }
    }

    fn requested(self: &Arc<Self>, req: RpcRequest) {
        let mut st = self.lock();
        let (Some(rpc), Some(ctx)) = (st.rpc.clone(), st.ctx.clone()) else {
            return;
        };
        if st.closed {
            return;
        }
        let params = rec(req.params.as_ref());
        let key = rpc_key(&req.id);
        if req.method != "session/request_permission" {
            rpc.reply_error(
                &req.id,
                -32601,
                &format!("canopy does not handle {}", req.method),
            );
            return;
        }
        st.pending.push((key.clone(), req.id.clone()));
        let mut shown = acp_permission_prompt(&params, &ctx.cwd);
        let command = (shown.tool == "Bash")
            .then(|| shown.command.clone())
            .flatten();
        let detail = permission_detail(&params, command.as_deref());
        if !detail.is_empty() {
            shown.detail = detail;
        }
        let title = shown.title.clone();
        let shown = PromptInput::Permission(shown);
        // an unattended run is an explicit deny policy, yolo or not
        let yolo = ctx.agent.get("yolo").and_then(Value::as_bool) == Some(true);
        if yolo && ctx.spec.unattended.is_none() {
            Self::answered(
                &mut st,
                &rpc,
                &req.id,
                &key,
                &params,
                RunAnswer::allow(),
                &title,
            );
            return;
        }
        let facts = prompt_facts(&shown);
        let asked = ctx.ask(shown, &key, Some(facts));
        let me = self.clone();
        let id = req.id.clone();
        tokio::spawn(async move {
            let a = asked.await;
            me.after_stop(&ctx).await;
            let mut st = me.lock();
            Self::answered(&mut st, &rpc, &id, &key, &params, a, &title);
        });
    }

    /// The answer to a permission, unless a cancel replied first; a deny's
    /// reason waits for the turn's end.
    fn answered(
        st: &mut St,
        rpc: &RpcClient,
        id: &Value,
        key: &str,
        params: &Map<String, Value>,
        a: RunAnswer,
        title: &str,
    ) {
        if !st.replied.contains(key) && !rpc.closed() {
            let cancelled = st.stopping || st.cut;
            rpc.reply(id, choose_permission(params, &a, cancelled));
            st.replied.insert(key.to_string());
            if let RunAnswer::Deny { message: Some(m) } = &a {
                let why = crate::pathx::js_trim(m);
                if !why.is_empty() && !cancelled {
                    st.reasons.push((title.to_string(), why.to_string()));
                }
            }
        }
        st.pending.retain(|(k, _)| k != key);
        st.replied.remove(key);
    }

    /// A prompt the runner's stop answered waits for `stop` itself.
    async fn after_stop(&self, ctx: &RunCtx) {
        if !ctx.lock().stopping {
            return;
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        loop {
            let seen = self.stop_seen.notified();
            tokio::pin!(seen);
            seen.as_mut().enable();
            if self.lock().stop_called {
                return;
            }
            if tokio::time::timeout_at(deadline, seen).await.is_err() {
                return;
            }
        }
    }

    fn notified(self: &Arc<Self>, method: &str, params: Map<String, Value>) {
        let mut st = self.lock();
        let Some(ctx) = st.ctx.clone() else { return };
        if st.closed || !own_session(&st.fold, &params) || method != "session/update" {
            return;
        }
        let update = rec(params.get("update"));
        let kind = str_at(&update, "sessionUpdate");
        if kind == "config_option_update" {
            let next = config_options(update.get("configOptions"));
            if !next.is_empty() {
                let mut whole = Map::new();
                whole.insert(
                    "configOptions".into(),
                    Value::Array(next.iter().cloned().map(Value::Object).collect()),
                );
                st.config = next;
                Self::capture_models(&mut st, &whole);
                Self::capture_current_model(&mut st);
            }
        }
        if kind == "tool_call_update" {
            self.count_tool(&mut st, &ctx, &update);
        }
        if kind == "available_commands_update" {
            crate::mentions::note_agent_commands(
                "antigravity",
                &ctx.cwd,
                update.get("availableCommands"),
            );
        }
        fold_acp(
            &mut st.fold,
            method,
            &params,
            &mut CtxOut(&ctx),
            crate::types::now_ms(),
        );
    }

    fn count_tool(self: &Arc<Self>, st: &mut St, ctx: &RunCtx, update: &Map<String, Value>) {
        if !matches!(str_at(update, "status"), "completed" | "failed") {
            return;
        }
        let id = str_at(update, "toolCallId");
        if id.is_empty() || st.completed_tools.contains(id) {
            return;
        }
        st.completed_tools.insert(id.to_string());
        st.tool_calls += 1;
        let max = ctx.spec.max_turns;
        if max <= 0 || st.tool_calls <= max || st.capped.is_some() || st.stopping {
            return;
        }
        st.capped = Some(format!(
            "stopped after {} tool calls without finishing (the limit is {max})",
            st.tool_calls
        ));
        ctx.note(&format!(
            "reached the limit of {max} tool calls for one turn; interrupting Antigravity"
        ));
        self.cancel(st);
    }

    fn close(self: &Arc<Self>, st: &mut St) {
        if st.closed {
            return;
        }
        if let Some(rpc) = &st.rpc {
            rpc.end();
        }
        self.kill_later(st);
    }

    fn kill_later(self: &Arc<Self>, st: &mut St) {
        if st.timer.is_some() {
            return;
        }
        let Some(rpc) = st.rpc.clone() else { return };
        if rpc.closed() {
            return;
        }
        st.timer_seq += 1;
        let mine = st.timer_seq;
        st.timer = Some(mine);
        let ms = self.opts.grace_ms.unwrap_or(GRACE_MS);
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            let mut st = me.lock();
            if st.timer != Some(mine) {
                return;
            }
            st.timer = None;
            st.grace_killed = true;
            rpc.kill();
        });
    }

    fn gone(&self, exit: RpcExit) {
        let (ctx, code, failure) = {
            let mut st = self.lock();
            if st.closed {
                return;
            }
            st.closed = true;
            st.timer = None;
            let Some(ctx) = st.ctx.clone() else { return };
            // a process that ignores the cancel can be killed by the grace
            // timer before session/prompt answers: the cancel or the limit
            // is still the turn's outcome
            if st.turning && !st.stopping {
                st.turning = false;
                let turns = st.fold.turns;
                let text = st.fold.final_text.clone();
                if let Some(capped) = st.capped.clone() {
                    ctx.result(plain_result(text, turns), Some(capped));
                } else if st.cut {
                    let chat = ctx.chat();
                    ctx.result(
                        plain_result(text, turns),
                        (!chat).then(|| "interrupted".to_string()),
                    );
                }
            }
            let code = if st.grace_killed { Some(0) } else { exit.code };
            (ctx, code, st.failure.clone())
        };
        ctx.exited(DriveExit {
            code,
            stderr: exit.stderr,
            error: failure,
        });
    }
}

impl RunDriver for AntigravityDriver {
    fn harness(&self) -> &'static str {
        "antigravity"
    }

    fn label(&self) -> &'static str {
        "Antigravity"
    }

    /// ACP's steering is agent-specific: canopy sends no second prompt
    /// while one is going, since that could start a turn of its own.
    fn caps(&self) -> DriverCaps {
        DriverCaps {
            nudge: false,
            steer: false,
            interrupt: true,
            model: true,
        }
    }

    fn check(&self) -> Option<String> {
        if self.me.opts.command.as_ref().is_some_and(|c| !c.is_empty()) {
            return None;
        }
        crate::exec::which("agy")
            .is_none()
            .then(|| "the Antigravity CLI is not on PATH; install it and sign in first".into())
    }

    fn frame(&self, framing: String) -> bool {
        self.me.lock().framing = Some(framing);
        true
    }

    fn start(&self, ctx: Arc<RunCtx>, message: String) {
        {
            let mut st = self.me.lock();
            st.fold = acp_fold(&ctx.cwd);
            st.ctx = Some(ctx.clone());
        }
        if let Some(problem) = unsupported(&ctx) {
            ctx.exited(DriveExit {
                code: None,
                stderr: String::new(),
                error: Some(problem.into()),
            });
            return;
        }
        self.me.open(message);
    }

    fn say(&self, text: String) {
        let mut st = self.me.lock();
        if st.ctx.is_none() || st.closed || st.session.is_none() || st.turning {
            return;
        }
        st.follow_ups = 0;
        self.me.send(&mut st, text, false, false);
    }

    fn interrupt(&self) -> bool {
        let mut st = self.me.lock();
        let live = st.rpc.as_ref().is_some_and(|r| !r.closed());
        if st.ctx.is_none() || !live || !st.turning || st.session.is_none() || st.stopping {
            return false;
        }
        st.cut = true;
        self.me.cancel(&mut st);
        true
    }

    fn model(&self, model: String) -> BoxFut<Option<String>> {
        if model == "default" {
            return Box::pin(async {
                Some("Antigravity cannot switch back to an unnamed default model; choose an advertised model".to_string())
            });
        }
        let open = {
            let st = self.me.lock();
            st.rpc.as_ref().is_some_and(|r| !r.closed()) && st.session.is_some()
        };
        if !open {
            return Box::pin(async { Some("its Antigravity session is not open".to_string()) });
        }
        let me = self.me.clone();
        Box::pin(async move {
            me.set_config(Role::Model, &model, true)
                .await
                .err()
                .map(|e| e.message())
        })
    }

    fn stop(&self) {
        let mut st = self.me.lock();
        if st.closed {
            // nothing to stop
        } else if st.rpc.is_none() {
            st.stopping = true;
        } else if st.turning || st.starting {
            st.stopping = true;
            if st.turning {
                self.me.cancel(&mut st);
            } else {
                self.me.close(&mut st);
            }
        } else {
            self.me.close(&mut st);
        }
        st.stop_called = true;
        drop(st);
        self.me.stop_seen.notify_waiters();
    }
}

#[cfg(test)]
mod tests;
