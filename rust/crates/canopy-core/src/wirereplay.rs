//! A kept run's replay, folded from `wire.jsonl` (`src/core/wirereplay.ts`).
//!
//! The wire is the source of truth when the record is empty or has had work
//! trimmed. Otherwise the record keeps its exact times and canopy notes, and
//! this module inserts the harness's prompt/answer notes into it. The route
//! reads and redacts the wire; this module has no filesystem access.

use crate::acpfold::{
    acp_fold, acp_permission_prompt, acp_session, acp_turn, fold_acp, own_session,
};
use crate::actions::{FIRST_MESSAGE, describe_tool};
use crate::capacity::{Heard, RateLimitInfo};
use crate::claudedrive::PLAN_TURNED_DOWN;
use crate::claudefold::{FoldOpts, FoldOut, claude_fold, fold_claude};
use crate::codexfold::{codex_fold, codex_thread, codex_turn, fold_codex, own_thread};
use crate::codexrun::{DISMISSED, approval_prompt, question_prompt};
use crate::driver::settle_note;
use crate::harness::is_harness;
use crate::redact::{Secret, redact_line};
use crate::runtypes::{
    NewStep, PromptInput, Run, RunAnswer, RunQuestion, RunResult, RunStep, RunTodo, RunTool,
    StepKind, ToolStatus,
};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::HashMap;

/// Inputs that affect fold-derived titles and paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayOptions {
    pub cwd: String,
    pub home: String,
}

/// The JSON returned by `GET /api/runs/<id>/replay`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReplay {
    pub source: String,
    pub steps: Vec<RunStep>,
    pub asks: Vec<String>,
    pub cut: bool,
}

#[derive(Debug, Clone)]
struct Ask {
    step: RunStep,
    prompt: PromptInput,
    after: usize,
    ids: Option<Vec<String>>,
}

fn rec(v: Option<&Value>) -> Map<String, Value> {
    v.and_then(Value::as_object).cloned().unwrap_or_default()
}

fn str_at<'a>(o: &'a Map<String, Value>, key: &str) -> &'a str {
    o.get(key).and_then(Value::as_str).unwrap_or("")
}

fn parse(line: &str) -> Option<Map<String, Value>> {
    serde_json::from_str::<Value>(line)
        .ok()
        .and_then(|v| v.as_object().cloned())
}

fn number_at(o: &Map<String, Value>, key: &str) -> Option<f64> {
    o.get(key).and_then(Value::as_f64).filter(|n| n.is_finite())
}

fn at(o: &Map<String, Value>) -> i64 {
    number_at(o, "at").unwrap_or(0.0) as i64
}

fn canopy_line(v: &Map<String, Value>) -> bool {
    v.get("canopy").and_then(Value::as_str).is_some() && number_at(v, "at").is_some()
}

fn is_work(step: &RunStep) -> bool {
    matches!(step.kind, StepKind::Text | StepKind::Tool)
}

fn js_string(v: Option<&Value>) -> String {
    crate::js::template(v)
}

fn wire_key(v: Option<&Value>) -> String {
    let kind = match v {
        None => "undefined",
        Some(Value::Null) => "object",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_) | Value::Object(_)) => "object",
    };
    format!("{kind}:{}", js_string(v))
}

fn ask_words(prompt: &PromptInput) -> String {
    match prompt {
        PromptInput::Permission(p) => p.title.clone(),
        PromptInput::Proposal { .. } => "the plan".into(),
        PromptInput::Question { questions } => questions
            .first()
            .map(|q| q.question.clone())
            .unwrap_or_else(|| "a question".into()),
    }
}

fn questions_of(input: &Map<String, Value>) -> Vec<RunQuestion> {
    input
        .get("questions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .map(|q| RunQuestion {
            question: str_at(q, "question").to_string(),
            header: str_at(q, "header").to_string(),
            options: vec![],
            multi_select: q.get("multiSelect") == Some(&Value::Bool(true)),
        })
        .collect()
}

fn codex_answer(ask: &Ask, result: &Map<String, Value>) -> RunAnswer {
    if let PromptInput::Question { questions } = &ask.prompt {
        let given = rec(result.get("answers"));
        let mut answers = Map::new();
        for (i, question) in questions.iter().enumerate() {
            let Some(id) = ask.ids.as_ref().and_then(|ids| ids.get(i)) else {
                continue;
            };
            let raw = rec(given.get(id))
                .get("answers")
                .and_then(Value::as_array)
                .map(|values| {
                    values
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            if !raw.is_empty() && raw != DISMISSED {
                answers.insert(question.question.clone(), Value::String(raw));
            }
        }
        return if answers.is_empty() {
            RunAnswer::deny()
        } else {
            RunAnswer::Answers { answers }
        };
    }
    if result
        .get("decision")
        .is_some_and(|v| v == "acceptForSession" || v == "approved_for_session")
    {
        return RunAnswer::AllowAll;
    }
    if result
        .get("decision")
        .is_some_and(|v| v == "accept" || v == "approved")
    {
        return RunAnswer::allow();
    }
    if result.get("decision").is_some() {
        return RunAnswer::deny();
    }
    if result
        .get("permissions")
        .and_then(Value::as_object)
        .is_some_and(|permissions| !permissions.is_empty())
    {
        return if str_at(result, "scope") == "session" {
            RunAnswer::AllowAll
        } else {
            RunAnswer::allow()
        };
    }
    RunAnswer::deny()
}

struct ReplayOut {
    steps: Vec<RunStep>,
    now: i64,
    seq: usize,
}

impl ReplayOut {
    fn new(now: i64) -> ReplayOut {
        ReplayOut {
            steps: vec![],
            now,
            seq: 0,
        }
    }

    fn add(&mut self, step: NewStep) -> String {
        self.seq += 1;
        let id = format!("w{}", self.seq);
        let NewStep {
            kind,
            text,
            tool,
            parent,
        } = step;
        self.steps.push(RunStep {
            id: id.clone(),
            at: self.now,
            kind,
            text,
            tool,
            parent,
        });
        id
    }
}

impl FoldOut for ReplayOut {
    fn step(&mut self, step: NewStep) -> String {
        self.add(step)
    }

    fn tool_done(&mut self, id: &str, status: ToolStatus, output: Option<String>) -> bool {
        let Some(tool) = self
            .steps
            .iter_mut()
            .find(|step| step.id == id)
            .and_then(|step| step.tool.as_mut())
        else {
            return false;
        };
        tool.status = status;
        if output.is_some() {
            tool.output = output;
        }
        true
    }

    fn tool_set(&mut self, id: &str, tool: RunTool) -> bool {
        let Some(step) = self.steps.iter_mut().find(|step| step.id == id) else {
            return false;
        };
        step.tool = Some(tool);
        true
    }

    fn text_set(&mut self, id: &str, text: &str) -> bool {
        let Some(step) = self.steps.iter_mut().find(|step| step.id == id) else {
            return false;
        };
        step.text = Some(text.to_string());
        true
    }

    fn note(&mut self, text: &str) {
        self.add(NewStep::note(text));
    }

    fn changed(&mut self) {}

    fn todos(&mut self, _next: Vec<RunTodo>) {}

    fn result(&mut self, _result: RunResult, _problem: Option<String>) {}

    fn rate_limit(&mut self, _info: &RateLimitInfo) {}

    fn windows(&mut self, _heard: &Heard) {}
}

struct WireFold<'a> {
    run: &'a Run,
    opts: ReplayOptions,
    out: ReplayOut,
    asks: Vec<Ask>,
    pending: HashMap<String, Ask>,
    users: usize,
}

impl<'a> WireFold<'a> {
    fn new(run: &'a Run, opts: ReplayOptions) -> WireFold<'a> {
        WireFold {
            run,
            opts,
            out: ReplayOut::new(run.started_at),
            asks: vec![],
            pending: HashMap::new(),
            users: 0,
        }
    }

    fn walk<F>(&mut self, parsed: &[Map<String, Value>], mut handler: F)
    where
        F: FnMut(&mut WireFold<'a>, bool, &Map<String, Value>),
    {
        for value in parsed {
            if !canopy_line(value) {
                handler(self, false, value);
                continue;
            }
            self.out.now = self.out.now.max(at(value));
            if str_at(value, "canopy") == "in"
                && let Some(line) = value.get("line").and_then(Value::as_str)
                && let Some(message) = parse(line)
            {
                handler(self, true, &message);
            }
        }
    }

    fn ask(&mut self, key: String, prompt: PromptInput, ids: Option<Vec<String>>) {
        let ask = Ask {
            step: RunStep {
                id: format!("ask{}", self.asks.len() + 1),
                at: self.out.now,
                kind: StepKind::Note,
                text: Some(format!("asked: {}", ask_words(&prompt))),
                tool: None,
                parent: None,
            },
            prompt,
            after: self.out.steps.iter().filter(|step| is_work(step)).count(),
            ids,
        };
        self.asks.push(ask.clone());
        self.out.steps.push(ask.step.clone());
        self.pending.insert(key, ask);
    }

    fn settle<F>(&mut self, key: &str, answer: F)
    where
        F: FnOnce(&Ask) -> RunAnswer,
    {
        let Some(ask) = self.pending.remove(key) else {
            return;
        };
        let answer = answer(&ask);
        self.out
            .add(NewStep::note(settle_note(&ask.prompt, &answer)));
    }

    fn said(&mut self, text: &str) {
        self.users += 1;
        if self.users == 1 {
            let marker = format!("{FIRST_MESSAGE}\n");
            let first = text
                .rfind(&marker)
                .map(|at| &text[at + marker.len()..])
                .unwrap_or_else(|| match self.run.chat {
                    // a command goes first as it was typed, with no framing
                    true if crate::attach::is_command(text) => text,
                    true => &self.run.note,
                    false => "",
                });
            let first = crate::pathx::js_trim(first);
            if !first.is_empty() {
                self.out.add(NewStep::user(first));
            }
            return;
        }
        let text = crate::pathx::js_trim(text);
        if !text.is_empty() {
            self.out.add(NewStep::user(text));
        }
    }

    fn claude(mut self, parsed: &[Map<String, Value>]) -> (Vec<RunStep>, Vec<Ask>) {
        let mut state = claude_fold(&self.opts.cwd, &self.opts.home, self.run.started_at);
        self.walk(parsed, |this, inbound, message| {
            if inbound {
                let kind = str_at(message, "type");
                if kind == "user" {
                    let envelope = rec(message.get("message"));
                    if let Some(content) = envelope.get("content").and_then(Value::as_str) {
                        this.said(content);
                    }
                    return;
                }
                if kind != "control_response" {
                    return;
                }
                let response = rec(message.get("response"));
                let request_id = str_at(&response, "request_id").to_string();
                this.settle(&request_id, |ask| {
                    let reply = rec(response.get("response"));
                    let allow = str_at(&response, "subtype") == "success"
                        && str_at(&reply, "behavior") == "allow";
                    if matches!(ask.prompt, PromptInput::Question { .. }) {
                        let answers = rec(rec(reply.get("updatedInput")).get("answers"))
                            .into_iter()
                            .map(|(question, value)| {
                                (question, Value::String(crate::js::template(Some(&value))))
                            })
                            .collect();
                        return if allow {
                            RunAnswer::Answers { answers }
                        } else {
                            RunAnswer::deny()
                        };
                    }
                    if allow {
                        return RunAnswer::allow();
                    }
                    let message = str_at(&reply, "message");
                    if matches!(ask.prompt, PromptInput::Proposal { .. })
                        && !message.is_empty()
                        && message != PLAN_TURNED_DOWN
                    {
                        RunAnswer::deny_with(message)
                    } else {
                        RunAnswer::deny()
                    }
                });
                return;
            }
            let kind = str_at(message, "type");
            if kind == "control_request" {
                let request = rec(message.get("request"));
                if str_at(&request, "subtype") != "can_use_tool" {
                    return;
                }
                let tool = str_at(&request, "tool_name").to_string();
                let input = rec(request.get("input"));
                let prompt = if tool == "ExitPlanMode" {
                    PromptInput::Proposal {
                        plan: str_at(&input, "plan").to_string(),
                        auto: false,
                    }
                } else if tool == "AskUserQuestion" {
                    PromptInput::Question {
                        questions: questions_of(&input),
                    }
                } else {
                    PromptInput::Permission(crate::runtypes::PermissionAsk {
                        title: describe_tool(&tool, &input, Some(&state.cwd)),
                        tool,
                        detail: String::new(),
                        description: None,
                        command: None,
                        cwd: None,
                        paths: None,
                        no_rule: None,
                    })
                };
                this.ask(str_at(message, "request_id").to_string(), prompt, None);
                return;
            }
            if kind == "control_cancel_request" {
                this.settle(str_at(message, "request_id"), |_| RunAnswer::deny());
                return;
            }
            if kind == "control_response" {
                return;
            }
            if kind == "system"
                && str_at(message, "subtype") == "init"
                && !str_at(message, "cwd").is_empty()
            {
                state.cwd = str_at(message, "cwd").to_string();
            }
            let now = this.out.now;
            fold_claude(
                &mut state,
                message,
                &mut this.out,
                FoldOpts {
                    now: Some(now),
                    ..FoldOpts::default()
                },
            );
        });
        (self.out.steps, self.asks)
    }

    fn antigravity(mut self, parsed: &[Map<String, Value>]) -> (Vec<RunStep>, Vec<Ask>) {
        let mut state = acp_fold(&self.opts.cwd);
        let mut sent: HashMap<String, String> = HashMap::new();
        let mut options: HashMap<String, HashMap<String, String>> = HashMap::new();
        self.walk(parsed, |this, inbound, message| {
            if inbound {
                let method = str_at(message, "method");
                let id = message.get("id");
                if method.is_empty() {
                    let outcome = rec(rec(message.get("result")).get("outcome"));
                    let kind = options
                        .get(&wire_key(id))
                        .and_then(|by_id| by_id.get(str_at(&outcome, "optionId")))
                        .map(String::as_str);
                    let allow = str_at(&outcome, "outcome") == "selected"
                        && matches!(kind, Some("allow_once" | "allow_always"));
                    this.settle(&wire_key(id), |_| {
                        if allow {
                            RunAnswer::allow()
                        } else {
                            RunAnswer::deny()
                        }
                    });
                    options.remove(&wire_key(id));
                    return;
                }
                if id.is_some() {
                    sent.insert(wire_key(id), method.to_string());
                }
                let params = rec(message.get("params"));
                if method == "session/load" {
                    let session = str_at(&params, "sessionId");
                    state.session = (!session.is_empty()).then(|| session.to_string());
                }
                if method == "session/prompt" {
                    acp_turn(&mut state, this.out.now);
                    let texts = params
                        .get("prompt")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_object)
                        .filter(|block| str_at(block, "type") == "text")
                        .map(|block| str_at(block, "text"))
                        .collect::<Vec<_>>();
                    match texts.first() {
                        // canopy's framing goes after a command, in a block of its own
                        Some(first) if crate::attach::is_command(first) => this.said(first),
                        _ => this.said(&texts.join("\n")),
                    }
                }
                return;
            }
            let method = str_at(message, "method");
            let id = message.get("id");
            if method.is_empty() {
                let asked = sent.get(&wire_key(id)).map(String::as_str);
                if matches!(asked, Some("session/new" | "session/load")) {
                    let response = rec(message.get("result"));
                    acp_session(&mut state, &response, "");
                }
                sent.remove(&wire_key(id));
                return;
            }
            let params = rec(message.get("params"));
            if !own_session(&state, &params) {
                return;
            }
            if method == "session/request_permission" && id.is_some() {
                let by_id = params
                    .get("options")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_object)
                    .map(|option| {
                        (
                            str_at(option, "optionId").to_string(),
                            str_at(option, "kind").to_string(),
                        )
                    })
                    .collect();
                options.insert(wire_key(id), by_id);
                this.ask(
                    wire_key(id),
                    PromptInput::Permission(acp_permission_prompt(&params, &state.cwd)),
                    None,
                );
                return;
            }
            let now = this.out.now;
            fold_acp(&mut state, method, &params, &mut this.out, now);
        });
        (self.out.steps, self.asks)
    }

    fn codex(mut self, parsed: &[Map<String, Value>]) -> (Vec<RunStep>, Vec<Ask>) {
        let mut state = codex_fold(&self.opts.cwd);
        let mut sent: HashMap<String, String> = HashMap::new();
        self.walk(parsed, |this, inbound, message| {
            if inbound {
                let method = str_at(message, "method");
                let id = message.get("id");
                if method.is_empty() {
                    if id.is_some()
                        && let Some(result) = message.get("result").and_then(Value::as_object)
                    {
                        let key = js_string(id);
                        this.settle(&key, |ask| codex_answer(ask, result));
                    }
                    return;
                }
                if id.is_some() {
                    sent.insert(js_string(id), method.to_string());
                }
                let params = rec(message.get("params"));
                if (method == "thread/start" || method == "thread/fork")
                    && !str_at(&params, "cwd").is_empty()
                {
                    state.cwd = str_at(&params, "cwd").to_string();
                }
                if method == "turn/start" {
                    codex_turn(&mut state, this.out.now);
                    let text = params
                        .get("input")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_object)
                        .map(|part| str_at(part, "text"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    this.said(&text);
                }
                return;
            }
            let method = str_at(message, "method");
            let id = message.get("id");
            let params = rec(message.get("params"));
            if method.is_empty() {
                let asked = sent.get(&js_string(id));
                if matches!(
                    asked.map(String::as_str),
                    Some("thread/start" | "thread/fork")
                ) {
                    codex_thread(&mut state, &rec(message.get("result")));
                }
                return;
            }
            if let Some(id) = id {
                let key = js_string(Some(id));
                if method == "item/tool/requestUserInput" {
                    let (questions, ids) = question_prompt(&params);
                    if !questions.is_empty() {
                        this.ask(key, PromptInput::Question { questions }, Some(ids));
                    }
                } else if method.ends_with("/requestApproval")
                    || method == "execCommandApproval"
                    || method == "applyPatchApproval"
                {
                    let item = params
                        .get("itemId")
                        .and_then(Value::as_str)
                        .and_then(|item_id| state.items.get(item_id));
                    let prompt = approval_prompt(method, &params, item, &state.cwd);
                    this.ask(key, PromptInput::Permission(prompt), None);
                }
                return;
            }
            if method == "serverRequest/resolved" {
                this.settle(&js_string(params.get("requestId")), |_| RunAnswer::deny());
                return;
            }
            if !own_thread(&state, &params) || method == "turn/started" {
                return;
            }
            let now = this.out.now;
            fold_codex(&mut state, method, &params, &mut this.out, now);
        });
        (self.out.steps, self.asks)
    }
}

/// Fold a wire and choose its source according to the kept record's work.
pub fn replay_wire(lines: &[String], run: &Run, opts: ReplayOptions) -> RunReplay {
    let parsed: Vec<Map<String, Value>> = lines.iter().filter_map(|line| parse(line)).collect();
    let start = parsed
        .iter()
        .find(|value| canopy_line(value) && str_at(value, "canopy") == "start");
    let harness = start
        .and_then(|value| value.get("harness").and_then(Value::as_str))
        .filter(|harness| is_harness(harness))
        .unwrap_or(run.harness.as_str());
    let cut = parsed
        .iter()
        .any(|value| canopy_line(value) && str_at(value, "canopy") == "cut");
    let fold = WireFold::new(run, opts);
    let (steps, asks_with_steps) = match harness {
        "antigravity" => fold.antigravity(&parsed),
        "codex" => fold.codex(&parsed),
        _ => fold.claude(&parsed),
    };
    let asks = asks_with_steps
        .iter()
        .map(|ask| ask.step.id.clone())
        .collect::<Vec<_>>();
    let wire_work = steps.iter().filter(|step| is_work(step)).count();
    let record_work = run.steps.iter().filter(|step| is_work(step)).count();
    if wire_work > record_work {
        RunReplay {
            source: "wire".into(),
            steps,
            asks,
            cut,
        }
    } else {
        RunReplay {
            source: "record".into(),
            steps: place_asks(&run.steps, &asks_with_steps),
            asks,
            cut,
        }
    }
}

fn place_asks(record: &[RunStep], asks: &[Ask]) -> Vec<RunStep> {
    let mut out = vec![];
    let mut work = 0usize;
    let mut next = 0usize;
    let emit = |out: &mut Vec<RunStep>, ask: &Ask| {
        let at = out
            .last()
            .map(|step: &RunStep| step.at)
            .unwrap_or(ask.step.at)
            .max(ask.step.at);
        let mut step = ask.step.clone();
        step.at = at;
        out.push(step);
    };
    for record_step in record {
        while let Some(ask) = asks.get(next).filter(|ask| {
            ask.after <= work && (is_work(record_step) || record_step.at >= ask.step.at)
        }) {
            emit(&mut out, ask);
            next += 1;
        }
        out.push(record_step.clone());
        if is_work(record_step) {
            work += 1;
        }
    }
    for ask in asks.iter().skip(next) {
        emit(&mut out, ask);
    }
    out
}

/// Redact the replay again with the machine's current secrets.
pub fn redact_replay(mut replay: RunReplay, secrets: &[Secret]) -> RunReplay {
    let redact = |value: &str| redact_line(value, secrets).0;
    for step in &mut replay.steps {
        if let Some(text) = step.text.as_mut() {
            *text = redact(text);
        }
        if let Some(tool) = step.tool.as_mut() {
            tool.title = redact(&tool.title);
            if let Some(output) = tool.output.as_mut() {
                *output = redact(output);
            }
            if let Some(paths) = tool.paths.as_mut() {
                for path in paths {
                    *path = redact(path);
                }
            }
        }
    }
    replay
}

#[cfg(test)]
mod tests {
    use super::{ReplayOptions, RunReplay, replay_wire};
    use crate::redact::Secret;
    use crate::runtypes::{Run, RunStatus, RunStep, RunTool, StepKind, ToolStatus};
    use serde_json::{Value, json};

    fn test_run() -> Run {
        Run {
            id: "replay".into(),
            repo_id: "repo".into(),
            action: "ask".into(),
            verb: "Ask".into(),
            progress: "".into(),
            expects_change: false,
            chat: false,
            harness: "claude".into(),
            agent_settings: None,
            note: "".into(),
            status: RunStatus::Done,
            started_at: 1_000,
            steps: vec![],
            prompt: None,
            by: None,
            who: None,
            parent: None,
            depth: None,
            canopy_tools: false,
            add_dirs: None,
            equip: None,
            unattended: false,
            group: None,
            priority: None,
            fork_of: None,
            side_of: None,
            name: None,
            name_by: None,
            workspace: None,
            also_in: None,
            flow_step: None,
            branch: None,
            session: None,
            proposal: None,
            proposal_state: None,
            todos: None,
            result: None,
            error: None,
            ended_at: Some(9_000),
            limited: None,
            outcome: None,
            stall: None,
            away: None,
            away_why: None,
            kept: true,
            held: false,
            tasks: None,
            next_card: None,
        }
    }

    fn line(value: Value) -> String {
        value.to_string()
    }

    fn start(harness: &str) -> String {
        line(json!({"canopy":"start","at":1000,"harness":harness}))
    }

    fn say(text: &str) -> String {
        line(json!({"type":"assistant","message":{"content":[{"type":"text","text":text}]}}))
    }

    fn opts() -> ReplayOptions {
        ReplayOptions {
            cwd: "/repo".into(),
            home: "/home/me".into(),
        }
    }

    #[test]
    fn folds_saved_claude_ticks_at_the_wire_time() {
        let run = Run {
            id: "replay".into(),
            repo_id: "repo".into(),
            action: "chat".into(),
            verb: "chat".into(),
            progress: "working".into(),
            expects_change: false,
            chat: true,
            harness: "claude".into(),
            agent_settings: None,
            note: "".into(),
            status: RunStatus::Done,
            started_at: 1_000,
            steps: vec![],
            prompt: None,
            by: None,
            who: None,
            parent: None,
            depth: None,
            canopy_tools: false,
            add_dirs: None,
            equip: None,
            unattended: false,
            group: None,
            priority: None,
            fork_of: None,
            side_of: None,
            name: None,
            name_by: None,
            workspace: None,
            also_in: None,
            flow_step: None,
            branch: None,
            session: None,
            proposal: None,
            proposal_state: None,
            todos: None,
            result: None,
            error: None,
            ended_at: Some(5_000),
            limited: None,
            outcome: None,
            stall: None,
            away: None,
            away_why: None,
            kept: true,
            held: false,
            tasks: None,
            next_card: None,
        };
        let lines = vec![
            r#"{"canopy":"start","at":1000,"harness":"claude"}"#.into(),
            r#"{"canopy":"in","at":1001,"line":"{\"type\":\"user\",\"message\":{\"content\":\"First message from the user:\\nhello\"}}"}"#.into(),
            r#"{"canopy":"tick","at":1500}"#.into(),
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"one"}]}}"#.into(),
            r#"{"canopy":"tick","at":4200}"#.into(),
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"two"}]}}"#.into(),
        ];

        let replay = replay_wire(
            &lines,
            &run,
            ReplayOptions {
                cwd: "/tmp/repo".into(),
                home: "/tmp/home".into(),
            },
        );

        assert_eq!(replay.source, "wire");
        assert_eq!(
            replay.steps.iter().map(|s| s.at).collect::<Vec<_>>(),
            [1001, 1500, 4200]
        );
        assert_eq!(
            replay
                .steps
                .iter()
                .map(|s| s.text.clone())
                .collect::<Vec<_>>(),
            [Some("hello".into()), Some("one".into()), Some("two".into())]
        );
    }

    #[test]
    fn uses_the_in_time_when_a_wire_has_no_ticks_and_marks_a_cut() {
        let run = test_run();
        let lines = vec![
            start("claude"),
            line(
                json!({"canopy":"in","at":1001,"line":line(json!({"type":"user","message":{"content":"framed"}}))}),
            ),
            say("one"),
            say("two"),
            line(json!({"canopy":"cut","at":5000,"bytes":10})),
        ];
        let replay = replay_wire(&lines, &run, opts());
        assert_eq!(replay.source, "wire");
        assert!(replay.cut);
        assert_eq!(
            replay.steps.iter().map(|step| step.at).collect::<Vec<_>>(),
            [1001, 1001]
        );
    }

    #[test]
    fn places_an_ask_after_wire_work_but_before_later_record_notes() {
        let mut run = test_run();
        run.steps = vec![
            RunStep {
                id: "1".into(),
                at: 1100,
                kind: StepKind::Note,
                text: Some("on branch".into()),
                tool: None,
                parent: None,
            },
            RunStep {
                id: "2".into(),
                at: 1200,
                kind: StepKind::Tool,
                text: None,
                tool: Some(RunTool {
                    name: "Bash".into(),
                    title: "git push".into(),
                    status: ToolStatus::Ok,
                    output: None,
                    paths: None,
                    touches_unknown: false,
                }),
                parent: None,
            },
            RunStep {
                id: "3".into(),
                at: 1250,
                kind: StepKind::Note,
                text: Some("an earlier note".into()),
                tool: None,
                parent: None,
            },
            RunStep {
                id: "4".into(),
                at: 1400,
                kind: StepKind::Note,
                text: Some("allowed: git push".into()),
                tool: None,
                parent: None,
            },
            RunStep {
                id: "5".into(),
                at: 1500,
                kind: StepKind::Text,
                text: Some("pushed".into()),
                tool: None,
                parent: None,
            },
        ];
        let lines = vec![
            start("claude"),
            line(
                json!({"canopy":"in","at":1001,"line":line(json!({"type":"user","message":{"content":"framed"}}))}),
            ),
            line(json!({"canopy":"tick","at":1199})),
            line(
                json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"git push"}}]}}),
            ),
            line(json!({"canopy":"tick","at":1300})),
            line(
                json!({"type":"control_request","request_id":"q1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"git push"}}}),
            ),
            line(
                json!({"canopy":"in","at":1401,"line":line(json!({"type":"control_response","response":{"subtype":"success","request_id":"q1","response":{"behavior":"allow"}}}))}),
            ),
            line(
                json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}),
            ),
            say("pushed"),
        ];
        let replay = replay_wire(&lines, &run, opts());
        assert_eq!(replay.source, "record");
        assert_eq!(replay.asks, ["ask1"]);
        assert_eq!(
            replay
                .steps
                .iter()
                .map(|step| step.id.as_str())
                .collect::<Vec<_>>(),
            ["1", "2", "3", "ask1", "4", "5"]
        );
        assert_eq!(replay.steps[3].at, 1300);
    }

    #[test]
    fn a_trimmed_record_gives_way_to_the_wire_story() {
        let mut run = test_run();
        run.steps = vec![RunStep {
            id: "trim".into(),
            at: 2000,
            kind: StepKind::Text,
            text: Some("old".into()),
            tool: None,
            parent: None,
        }];
        let replay = replay_wire(&[start("claude"), say("one"), say("two")], &run, opts());
        assert_eq!(replay.source, "wire");
        assert_eq!(
            replay
                .steps
                .iter()
                .filter_map(|step| step.text.as_deref())
                .collect::<Vec<_>>(),
            ["one", "two"]
        );
    }

    #[test]
    fn the_start_line_selects_codex_even_when_the_record_says_claude() {
        let run = test_run();
        let lines = vec![
            start("codex"),
            line(
                json!({"canopy":"in","at":1001,"line":line(json!({"id":2,"method":"thread/start","params":{"cwd":"/w"}}))}),
            ),
            line(json!({"id":2,"result":{"thread":{"id":"thr"},"model":"m"}})),
            line(
                json!({"method":"item/completed","params":{"threadId":"thr","item":{"type":"agentMessage","id":"a","text":"hi","phase":"final_answer"}}}),
            ),
            line(
                json!({"method":"item/completed","params":{"threadId":"other","item":{"type":"agentMessage","id":"b","text":"not ours"}}}),
            ),
        ];
        let replay = replay_wire(&lines, &run, opts());
        assert_eq!(
            replay
                .steps
                .iter()
                .filter_map(|step| step.text.as_deref())
                .collect::<Vec<_>>(),
            ["hi"]
        );
    }

    #[test]
    fn redacts_text_tools_outputs_and_paths() {
        let replay = RunReplay {
            source: "wire".into(),
            asks: vec![],
            cut: false,
            steps: vec![
                RunStep {
                    id: "w1".into(),
                    at: 1,
                    kind: StepKind::Text,
                    text: Some("the key is s3cret".into()),
                    tool: None,
                    parent: None,
                },
                RunStep {
                    id: "w2".into(),
                    at: 2,
                    kind: StepKind::Tool,
                    text: None,
                    tool: Some(RunTool {
                        name: "Bash".into(),
                        title: "echo s3cret".into(),
                        status: ToolStatus::Ok,
                        output: Some("s3cret".into()),
                        paths: Some(vec!["s3cret.txt".into()]),
                        touches_unknown: false,
                    }),
                    parent: None,
                },
            ],
        };
        let replay = super::redact_replay(replay, &[Secret::new("API_KEY", "s3cret")]);
        let json = serde_json::to_string(&replay).unwrap();
        assert!(!json.contains("s3cret"));
        assert_eq!(
            replay.steps[1].tool.as_ref().unwrap().title,
            "echo <redacted:API_KEY>"
        );
        assert_eq!(
            replay.steps[1]
                .tool
                .as_ref()
                .unwrap()
                .paths
                .as_ref()
                .unwrap(),
            &["<redacted:API_KEY>.txt"]
        );
    }

    #[test]
    fn ignores_cli_echoes_and_interrupt_markers_but_keeps_the_person_once() {
        let echo = |text: &str| {
            line(json!({"type":"user","isReplay":true,"message":{"role":"user","content":text}}))
        };
        let lines = vec![
            start("claude"),
            line(
                json!({"canopy":"in","at":1001,"line":line(json!({"type":"user","message":{"role":"user","content":"framed"}}))}),
            ),
            echo("framed"),
            line(json!({"canopy":"tick","at":1500})),
            say("working"),
            line(
                json!({"canopy":"in","at":1600,"line":line(json!({"type":"user","message":{"role":"user","content":"use bun"}}))}),
            ),
            line(
                json!({"type":"user","message":{"role":"user","content":[{"type":"text","text":"[Request interrupted by user for tool use]"}]}}),
            ),
            line(
                json!({"type":"result","subtype":"error_during_execution","is_error":true,"num_turns":1}),
            ),
            line(json!({"type":"system","subtype":"init","session_id":"s"})),
            echo("use bun"),
            line(json!({"canopy":"tick","at":2000})),
            say("done with bun"),
        ];
        let replay = replay_wire(&lines, &test_run(), opts());
        assert_eq!(
            replay
                .steps
                .iter()
                .filter(|step| step.text.as_deref() == Some("use bun"))
                .map(|step| step.kind)
                .collect::<Vec<_>>(),
            [StepKind::User]
        );
        assert!(
            !replay
                .steps
                .iter()
                .filter_map(|step| step.text.as_deref())
                .any(|text| text.contains("Request interrupted"))
        );
        assert!(
            replay
                .steps
                .iter()
                .filter_map(|step| step.text.as_deref())
                .any(|text| text == "working")
        );
        assert!(
            replay
                .steps
                .iter()
                .filter_map(|step| step.text.as_deref())
                .any(|text| text == "done with bun")
        );
    }

    #[test]
    fn a_chat_opened_on_a_command_replays_it_as_typed() {
        let mut run = test_run();
        run.chat = true;
        let sent =
            line(json!({"type":"user","message":{"role":"user","content":"/commit the docs"}}));
        let lines = vec![
            start("claude"),
            line(json!({"canopy":"in","at":1100,"line":sent})),
            say("committed"),
        ];
        let replay = replay_wire(&lines, &run, opts());
        assert_eq!(
            replay.steps.first().and_then(|s| s.text.as_deref()),
            Some("/commit the docs")
        );
    }

    #[test]
    fn antigravitys_framing_after_a_command_is_no_part_of_the_message() {
        let mut run = test_run();
        run.chat = true;
        let sent = line(
            json!({"jsonrpc":"2.0","id":2,"method":"session/prompt","params":{"sessionId":"s","prompt":[
                {"type":"text","text":"/plan the docs"}, {"type":"text","text":"\n\nYou are in canopy."}
            ]}}),
        );
        let lines = vec![
            start("antigravity"),
            line(
                json!({"canopy":"in","at":1001,"line":line(json!({"jsonrpc":"2.0","id":1,"method":"session/new","params":{"cwd":"/repo"}}))}),
            ),
            line(json!({"jsonrpc":"2.0","id":1,"result":{"sessionId":"s"}})),
            line(json!({"canopy":"in","at":1100,"line":sent})),
            line(
                json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"planned"}}}}),
            ),
        ];
        let replay = replay_wire(&lines, &run, opts());
        assert_eq!(
            replay.steps.first().and_then(|s| s.text.as_deref()),
            Some("/plan the docs")
        );
    }

    #[test]
    fn antigravity_replays_its_session_and_permission_without_claude_events() {
        let incoming = |value: Value| line(json!({"canopy":"in","at":1001,"line":line(value)}));
        let lines = vec![
            start("antigravity"),
            incoming(
                json!({"jsonrpc":"2.0","id":1,"method":"session/new","params":{"cwd":"/repo"}}),
            ),
            line(json!({"jsonrpc":"2.0","id":1,"result":{"sessionId":"google-session"}})),
            incoming(
                json!({"jsonrpc":"2.0","id":2,"method":"session/prompt","params":{"sessionId":"google-session","prompt":[{"type":"text","text":"framed"}]}}),
            ),
            line(
                json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"google-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Checking files"}}}}),
            ),
            line(
                json!({"jsonrpc":"2.0","id":9,"method":"session/request_permission","params":{"sessionId":"google-session","toolCall":{"toolCallId":"t1","title":"git status","kind":"execute"},"options":[{"optionId":"yes","kind":"allow_once","name":"Allow"}]}}),
            ),
            incoming(
                json!({"jsonrpc":"2.0","id":9,"result":{"outcome":{"outcome":"selected","optionId":"yes"}}}),
            ),
            line(
                json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"another-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"wrong session"}}}}),
            ),
            say("not ACP"),
        ];
        let replay = replay_wire(&lines, &test_run(), opts());
        assert_eq!(replay.source, "wire");
        assert_eq!(
            replay
                .steps
                .iter()
                .filter_map(|step| step.text.as_deref())
                .collect::<Vec<_>>(),
            ["Checking files", "asked: git status", "allowed: git status"]
        );
        assert_eq!(replay.asks.len(), 1);
    }
}
