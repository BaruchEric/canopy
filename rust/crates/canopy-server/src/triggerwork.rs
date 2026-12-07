//! The trigger engine's work and outside hooks as canopy-server gives them
//! (the `TriggerHub` deps of src/server/index.ts).
//!
//! `ServerWork` is `TriggerWork` on the runner and the flows hub:
//! - `start` is `startTriggerRun`: every check the Bun server makes before
//!   a branch is cut (a repo on another host, on the forge or a seed; the
//!   governor at the event's priority, which leaves a held event queued
//!   with its words; the workflow as a trigger runs it; the branch slots;
//!   each step's profile, Claude Code and installed), then the branch run
//!   or the flow on a branch through `BranchStarts` (flows.rs, answered by
//!   branches.rs). A start that needs a part this port does not have (the
//!   warm pool, a gates file that is not JSON: `BranchStarts::unported`)
//!   answers `StartOutcome::Waits` at that point, before anything is
//!   written, which leaves the event queued as recorded; `waits_on` names
//!   it, `/api/triggers` answers 501 while one waits, and the landing hub
//!   stops answering, since the Bun server's would hold the run. An event
//!   that opens a PR starts as there (`landing.rs` says when that PR's
//!   part stops it).
//! - `resume` picks a stopped flow on a branch up where it stopped, with
//!   the pickup's refusals, or carries the event's branch on with a fix
//!   run through `BranchStarts::start_branch_fix`, after the branch-gone,
//!   busy and PR-held refusals; the fix answers 501 for a part it needs
//!   that this port does not have (a provider's settings file that is not
//!   JSON, under a loadout).
//! - `follow_up` does the same with the session's message.
//! - `stop_run` and `stop_flow` are the runner's and the engine's own
//!   stops; `run_known` and `flow_known` read what they hold.
//!
//! `ServerOutside` connects the issue providers, Sentry and Linear, records
//! work notes and links, and maintains one health check
//! per rule, `canopy:triggers:<name>` labelled "issue polls: <name>", added
//! and removed as the rules change (`rulesChanged`) and reported ok until a
//! poll or a hook reports on it (`reportPoll`). Rules named before the
//! health hub exists are kept and handed over once it does
//! (`health_ready`). A report that a poll could not run in this port
//! (`unported_report`) makes `/api/health` answer 501 from then on.

use canopy_core::actions::{ActionSpec, action_spec};
use canopy_core::flow::{BoxFuture, StartOpts};
use canopy_core::health::{ProbeResult, fail, pass};
use canopy_core::runner::BRANCH_RUNS_PER_REPO;
use canopy_core::trigger::{Incoming, Plan, TriggerRule, opens_pr, trigger_plan};
use canopy_core::types::Repo;
use canopy_core::workflows::{bundled_dir, find_workflow, load_workflows};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use crate::app::AppState;
use crate::flows::{BranchRefusal, BranchRunArgs, claude_step_agent, harness_refusal, has_profile};
use crate::forgejo::Forgejo;
use crate::github::GitHub;
use crate::health::{CheckDef, HealthHub};
use crate::triggers::{
    AgentSay, IssueWrite, LinearInstall, OutsideError, Probe, Resumed, StartOutcome, TriggerError,
    TriggerOutside, TriggerWork, Valid,
};

/// `TRIGGER_UNATTENDED`: what a trigger's run is told of who answers it.
pub const TRIGGER_UNATTENDED: &str = "No one answers this run: it is canopy's trigger run, started by an outside event. Do not ask questions or use tools outside your allowed list. When you cannot finish, commit nothing you are unsure of and say what stopped you.";

/// `TRIGGERS_CHECK`: the prefix of each rule's poll check.
pub const TRIGGERS_CHECK: &str = "canopy:triggers:";

/// `triggerCheckId()`
pub fn trigger_check_id(rule: &str) -> String {
    format!("{TRIGGERS_CHECK}{rule}")
}

const LOST_LOCK: &str = "the trigger no longer holds the flows lock";

/// How a trigger runs its workflow (`triggerSpec`): one plain step is the
/// spec its branch run starts with; anything more is a flow on a branch.
pub enum TriggerSpec {
    Run {
        spec: Box<ActionSpec>,
        profile: Option<String>,
    },
    Flow(Value),
}

/// `triggerSpec()`, read from the bundled folder and the user's only, with
/// the repo's committed modes laid over. Err is why it cannot run.
pub async fn trigger_spec(
    bundled: &str,
    config_dir: &str,
    name: &str,
    repo: &Repo,
) -> Result<TriggerSpec, String> {
    let (bundled, c) = (bundled.to_string(), config_dir.to_string());
    let entries = tokio::task::spawn_blocking(move || load_workflows(&bundled, &c, None))
        .await
        .unwrap_or_default();
    let Some(base) = find_workflow(&entries, name).cloned() else {
        return Err(format!("unknown workflow: {name}"));
    };
    let wf = crate::flows::with_repo_modes(repo, &base).await?;
    match trigger_plan(&wf) {
        Plan::Refused(why) => Err(why),
        Plan::Flow => {
            let mut w = wf;
            if let Some(m) = w.as_object_mut() {
                m.insert("unattended".into(), json!(TRIGGER_UNATTENDED));
                m.insert("agentRole".into(), json!("job"));
            }
            Ok(TriggerSpec::Flow(w))
        }
        Plan::Run { task, tools, turns } => {
            let mut spec = action_spec("ask").expect("the ask action");
            let text = |k: &str| wf.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            spec.label = text("label");
            spec.verb = text("verb");
            spec.blurb = text("blurb");
            spec.allowed_tools = tools;
            spec.max_turns = turns as i64;
            spec.expects_change = canopy_core::js::truthy(wf.get("expectsChange"));
            spec.task = task;
            spec.unattended = Some(TRIGGER_UNATTENDED.into());
            let profile = wf["steps"][0]["agent"]
                .as_str()
                .filter(|a| !a.is_empty())
                .map(String::from);
            Ok(TriggerSpec::Run {
                spec: Box::new(spec),
                profile,
            })
        }
    }
}

/// The runner and the flows behind trigger events.
pub struct ServerWork {
    pub me: Arc<OnceLock<Weak<AppState>>>,
    /// the events whose last start waited on a part this port does not have
    waiting: Arc<Mutex<HashSet<String>>>,
}

fn plain(message: impl Into<String>) -> TriggerError {
    TriggerError::with(500, message)
}

fn from_branch(e: BranchRefusal) -> TriggerError {
    match e {
        BranchRefusal::Http(status, m) => TriggerError::with(status, m),
        other => plain(other.message()),
    }
}

impl ServerWork {
    pub fn new(me: Arc<OnceLock<Weak<AppState>>>) -> ServerWork {
        ServerWork {
            me,
            waiting: Arc::default(),
        }
    }

    fn state(&self) -> Option<Arc<AppState>> {
        self.me.get().and_then(Weak::upgrade)
    }
}

async fn start_trigger_run(
    s: Arc<AppState>,
    event: Value,
    repo: Repo,
    valid: Valid,
    priority: String,
) -> Result<StartOutcome, TriggerError> {
    let current = || {
        if valid() {
            Ok(())
        } else {
            Err(plain(LOST_LOCK))
        }
    };
    current()?;
    if let Some(host) = &repo.host {
        return Err(plain(format!(
            "{} is on {host}; a trigger runs only on this machine",
            repo.name
        )));
    }
    if canopy_core::js::truthy(repo.forge.as_ref()) {
        return Err(plain(format!(
            "{} is on the forge; a trigger runs in a folder on this machine",
            repo.name
        )));
    }
    if canopy_core::scan::is_seed_path(&s.root, &repo.path) {
        return Err(plain(format!("{} is an incubator seed", repo.name)));
    }
    // a trigger's run is low work (FR-036), and always Claude Code's: a
    // held start stays queued with the governor's words
    if priority != "interactive"
        && let Some(cap) = s.capacity.get()
        && let canopy_core::capacity::Decision::Hold(hold) = cap.may("claude", &priority)
    {
        return Ok(StartOutcome::Busy(canopy_core::capacity::hold_words(&hold)));
    }
    let workflow = event["workflow"].as_str().unwrap_or("").to_string();
    let got = trigger_spec(&bundled_dir(), &s.config_dir, &workflow, &repo).await;
    current()?;
    let got = got.map_err(plain)?;
    let hub = s.flows.clone();
    let going = hub
        .branch_slots_taken(&repo.id)
        .max(hub.runner.branch_slots_for(&repo.id));
    if going >= BRANCH_RUNS_PER_REPO {
        return Ok(StartOutcome::Busy(format!(
            "{} has {going} branch runs going",
            repo.name
        )));
    }
    let raw = (s.config)().map(|c| c.raw).map_err(plain)?;
    let profiles: Vec<Option<String>> = match &got {
        TriggerSpec::Run { profile, .. } => vec![profile.clone()],
        TriggerSpec::Flow(wf) => wf["steps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|st| canopy_core::js::truthy(st.get("body")))
            .map(|st| {
                st["agent"]
                    .as_str()
                    .filter(|a| !a.is_empty())
                    .map(String::from)
            })
            .collect(),
    };
    for p in profiles.iter().flatten() {
        if !has_profile(&raw, p) {
            return Err(plain(format!("unknown agent profile {p}")));
        }
    }
    let routing = canopy_core::route::Routing::from_config(&raw);
    let scope = canopy_core::route::AgentScope {
        kind: "workflow".into(),
        name: workflow.clone(),
    };
    let select = |profile: Option<&str>| {
        claude_step_agent(
            &routing,
            &repo.path,
            profile,
            Some(&scope),
            "a trigger run needs Claude Code",
        )
    };
    for p in &profiles {
        let agent = select(p.as_deref());
        let harness = agent["harness"].as_str().unwrap_or("claude");
        if harness != "claude" {
            return Err(plain(format!(
                "{}'s trigger names profile {}, which runs {harness}; a trigger run needs Claude Code",
                repo.name,
                p.as_deref().unwrap_or("")
            )));
        }
        if let Some(why) = harness_refusal(&s, &raw, harness, &repo.path) {
            return Err(TriggerError::with(400, why));
        }
        current()?;
    }
    // past here the Bun server cuts a branch; a part of that this port
    // does not have leaves the event queued as recorded
    if let Some(why) = hub.branches.unported(&repo) {
        s.landing.mark_unsure(&format!(
            "a trigger event in {} waits: {why}, where the Bun server would start its run",
            repo.name
        ));
        return Ok(StartOutcome::Waits);
    }
    let pr = opens_pr(&event);
    let note = event["note"].as_str().unwrap_or("").to_string();
    let work = json!({ "title": event.get("title").cloned().unwrap_or(Value::Null), "from": { "kind": "trigger", "event": event.get("id").cloned().unwrap_or(Value::Null) } });
    let extras_priority = (priority != "interactive").then(|| priority.clone());
    match got {
        TriggerSpec::Run { spec, profile } => {
            let args = BranchRunArgs {
                repo: repo.clone(),
                action: "ask".into(),
                note,
                agent: select(profile.as_deref()),
                by: Some(format!("trigger {}", event["rule"].as_str().unwrap_or(""))),
                pr,
                spec: *spec,
                priority: extras_priority,
                work,
                valid: Some(valid.clone()),
            };
            match hub.branches.start_branch_run(args).await {
                Ok(run) => Ok(StartOutcome::Run(run)),
                Err(BranchRefusal::SlotsFull(m) | BranchRefusal::CapacityHeld(m)) => {
                    Ok(StartOutcome::Busy(m))
                }
                Err(e) => Err(from_branch(e)),
            }
        }
        TriggerSpec::Flow(wf) => {
            let raw2 = raw.clone();
            let job_hub = hub.clone();
            let job_valid = valid.clone();
            let repo2 = repo.clone();
            let job: crate::flows::BranchJob = Box::new(move || {
                Box::pin(async move {
                    let hub = job_hub;
                    let repo = repo2;
                    if !job_valid() {
                        return Err(plain(LOST_LOCK));
                    }
                    let going = hub
                        .branch_slots_taken(&repo.id)
                        .max(hub.runner.branch_slots_for(&repo.id));
                    if going >= BRANCH_RUNS_PER_REPO {
                        return Ok(StartOutcome::Busy(format!(
                            "{} has {going} branch runs going",
                            repo.name
                        )));
                    }
                    let item = hub.branches.mint_work(work, &repo.id).map_err(plain)?;
                    let cut = hub
                        .branches
                        .cut_branch(repo.clone(), note.clone(), pr, item.clone(), None)
                        .await;
                    let undo = |hub: &Arc<crate::flows::FlowsHub>, message: &str| {
                        hub.branches.close_work(
                            &item,
                            "dropped",
                            &format!("the run did not start: {message}"),
                        );
                    };
                    let mut cut = match cut {
                        Ok(c) => c,
                        Err(e) => {
                            undo(&hub, &e.message());
                            return Err(from_branch(e));
                        }
                    };
                    let (dir, name) = (
                        cut.branch["dir"].as_str().unwrap_or("").to_string(),
                        cut.branch["name"].as_str().unwrap_or("").to_string(),
                    );
                    let remove = |path: String| async move {
                        let _ =
                            canopy_core::worktree::remove_run_tree(&path, &dir, Some(&name), None)
                                .await;
                    };
                    if !job_valid() {
                        undo(&hub, LOST_LOCK);
                        remove(repo.path.clone()).await;
                        return Err(plain(LOST_LOCK));
                    }
                    let prepare = cut.prepare.take();
                    let after = job_valid.clone();
                    let owned: canopy_core::flow::Prepare = Arc::new(move |say| {
                        let prepare = prepare.clone();
                        let after = after.clone();
                        Box::pin(async move {
                            if let Some(p) = prepare {
                                p(say).await?;
                            }
                            if after() {
                                Ok(())
                            } else {
                                Err(LOST_LOCK.to_string())
                            }
                        })
                    });
                    cut.prepare = Some(owned);
                    let agent = crate::flows::step_agent_for(&raw2, &repo.path);
                    let started = hub.flows.start(
                        repo.clone(),
                        wf,
                        &note,
                        agent,
                        StartOpts {
                            branch: Some(cut),
                            priority: Some(priority),
                            ..StartOpts::default()
                        },
                    );
                    match started {
                        Ok(flow) => Ok(StartOutcome::Flow(Value::Object(flow))),
                        Err(e) => {
                            undo(&hub, &e);
                            remove(repo.path.clone()).await;
                            Err(plain(e))
                        }
                    }
                })
            });
            hub.branches.with_branch_start(&repo.id, job).await
        }
    }
}

impl TriggerWork for ServerWork {
    fn start(
        &self,
        event: Value,
        repo: Repo,
        valid: Valid,
        priority: Option<String>,
    ) -> BoxFuture<Result<StartOutcome, TriggerError>> {
        let Some(s) = self.state() else {
            return Box::pin(async { Ok(StartOutcome::Waits) });
        };
        let priority = priority.unwrap_or_else(|| "low".into());
        let (id, waiting) = (
            event["id"].as_str().unwrap_or("").to_string(),
            self.waiting.clone(),
        );
        Box::pin(async move {
            let out = start_trigger_run(s, event, repo, valid, priority).await;
            let mut w = waiting.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(out, Ok(StartOutcome::Waits)) {
                w.insert(id);
            } else {
                w.remove(&id);
            }
            out
        })
    }

    fn resume(
        &self,
        event: Value,
        priority: Option<String>,
    ) -> BoxFuture<Result<Resumed, TriggerError>> {
        let Some(s) = self.state() else {
            return Box::pin(async { Err(plain("the server is not up")) });
        };
        Box::pin(async move {
            let hub = s.flows.clone();
            hub.settled().await;
            // a flow still kept is picked up at the step it stopped in; one
            // the server has let go of leaves its branch to a run
            if let Some(id) = event["flowId"].as_str()
                && let Some(flow) = hub.flows.get(id)
                && flow.get("branch").is_some()
                && flow.get("status").and_then(Value::as_str) == Some("stopped")
            {
                if let Some(refused) = hub.pickup_refusal(&s.landing, id) {
                    return Err(TriggerError::new(refused));
                }
                return hub
                    .flows
                    .pick_up(id)
                    .map(|f| Resumed::Flow(Value::Object(f)))
                    .map_err(plain);
            }
            let rec = event["branch"].as_str().and_then(|b| s.landing.record(b));
            let Some(rec) = rec else {
                return Err(TriggerError::with(
                    404,
                    "its branch is gone, so start it again instead",
                ));
            };
            let origin = rec["id"].as_str().unwrap_or("").to_string();
            if hub.branch_busy(&origin) {
                return Err(TriggerError::new(canopy_core::landing::BRANCH_BUSY));
            }
            if hub.branches.prs_holds(&origin) {
                return Err(TriggerError::new(canopy_core::landing::PR_HELD));
            }
            hub.branches
                .start_branch_fix(
                    rec,
                    "Carry on with the task from where you stopped.".into(),
                    "resume".into(),
                    true,
                    Some(priority.unwrap_or_else(|| "interactive".into())),
                )
                .await
                .map(Resumed::Run)
                .map_err(from_branch)
        })
    }

    fn stop_run(&self, id: &str) -> Result<(), String> {
        let s = self.state().ok_or_else(|| format!("unknown run: {id}"))?;
        s.runs
            .runner
            .stop(id, None)
            .map(|_| ())
            .map_err(|e| e.message())
    }

    fn run_known(&self, id: &str) -> bool {
        self.state()
            .is_some_and(|s| s.runs.runner.get(id).is_some())
    }

    fn stops_flows(&self) -> bool {
        true
    }

    fn stop_flow(&self, id: &str) -> Result<(), String> {
        let s = self.state().ok_or_else(|| format!("unknown flow: {id}"))?;
        s.flows.flows.stop(id).map(|_| ())
    }

    fn flow_known(&self, id: &str) -> bool {
        self.state().is_some_and(|s| s.flows.seen.known(id))
    }

    fn follow_up(
        &self,
        event: Value,
        text: String,
    ) -> Option<BoxFuture<Result<Value, TriggerError>>> {
        let s = self.state()?;
        Some(Box::pin(async move {
            let hub = s.flows.clone();
            let rec = event["branch"].as_str().and_then(|b| s.landing.record(b));
            let Some(rec) = rec else {
                return Err(TriggerError::with(
                    404,
                    "its branch is gone, so delegate the issue again for a new run",
                ));
            };
            let origin = rec["id"].as_str().unwrap_or("").to_string();
            if hub.branch_busy(&origin) {
                return Err(TriggerError::new(canopy_core::landing::BRANCH_BUSY));
            }
            if hub.branches.prs_holds(&origin) {
                return Err(TriggerError::new(canopy_core::landing::PR_HELD));
            }
            let said = canopy_core::pathx::js_trim(&text).to_string();
            let reason = if said.is_empty() {
                "Carry on with the task from where you stopped.".to_string()
            } else {
                canopy_core::pr::fence("The message from Linear", &said)
            };
            hub.branches
                .start_branch_fix(rec, reason, "follow-up".into(), true, None)
                .await
                .map_err(from_branch)
        }))
    }

    fn waits_on(&self, event: &str) -> bool {
        self.waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(event)
    }
}

/// The rules named and the poll reports made before the health hub exists.
type Early = (Option<Vec<String>>, Vec<(String, Probe)>);

/// Service integrations and the rules' poll health checks.
pub struct ServerOutside {
    pub me: Arc<OnceLock<Weak<AppState>>>,
    /// the rules last named, and the reports made, before health existed
    early: Mutex<Early>,
    forgejo: Forgejo,
    github: GitHub,
    linear: Arc<crate::linear::Linear>,
    trigger_secrets: Arc<std::collections::HashMap<String, String>>,
}

impl ServerOutside {
    pub fn new(me: Arc<OnceLock<Weak<AppState>>>) -> ServerOutside {
        ServerOutside {
            me,
            early: Mutex::new((None, vec![])),
            forgejo: Forgejo::new(),
            github: GitHub::new(),
            linear: crate::linear::Linear::new(),
            trigger_secrets: Arc::new(canopy_core::term::trigger_secrets(
                canopy_core::startenv::vars(),
            )),
        }
    }

    fn token_for(&self, rule: &TriggerRule) -> Option<String> {
        rule.token_env
            .as_ref()
            .and_then(|name| self.trigger_secrets.get(name).cloned())
    }

    fn health(&self) -> Option<Arc<HealthHub>> {
        self.me
            .get()
            .and_then(Weak::upgrade)
            .and_then(|s| s.health.get().map(|h| h.hub.clone()))
    }

    /// Hands the rules named and the reports made so far to the health hub
    /// that now exists.
    pub fn health_ready(&self, hub: &HealthHub) {
        let (names, reports) = {
            let mut early = self.early.lock().unwrap_or_else(|e| e.into_inner());
            (early.0.take(), std::mem::take(&mut early.1))
        };
        if let Some(names) = names {
            rules_changed_on(hub, &names);
        }
        for (rule, r) in reports {
            hub.report(&trigger_check_id(&rule), probe_result(&r));
        }
    }
}

fn probe_result(r: &Probe) -> ProbeResult {
    match r {
        Probe::Pass => pass(None),
        Probe::Fail(why) => fail(why, None),
    }
}

/// `rulesChanged`: one check per rule, added ok, the others removed.
fn rules_changed_on(hub: &HealthHub, names: &[String]) {
    let kept = hub.ids(TRIGGERS_CHECK);
    let wanted: Vec<String> = names.iter().map(|n| trigger_check_id(n)).collect();
    for id in &kept {
        if !wanted.contains(id) {
            hub.remove(id);
        }
    }
    for name in names {
        let id = trigger_check_id(name);
        if kept.contains(&id) {
            continue;
        }
        // reported after each of the rule's polls, and by a hook that could
        // not read one of its issues in full; ok until then
        hub.add(CheckDef::fed(
            &id,
            &format!("issue polls: {name}"),
            canopy_core::health::HealthScope::Canopy,
            canopy_core::health::HealMode::SelfHeal,
        ));
        hub.report(&id, pass(None));
    }
}

/// Whether a rule's poll check last said a poll could not run in this port,
/// which the Bun server's would have run.
pub fn unported_report(hub: &HealthHub) -> bool {
    hub.list().iter().any(|c| {
        c.id.starts_with(TRIGGERS_CHECK)
            && c.why
                .as_deref()
                .is_some_and(|w| w.contains("is not in the Rust port yet"))
    })
}

impl TriggerOutside for ServerOutside {
    fn lists(&self) -> bool {
        // Forgejo polls are wired.  Other issue services still return their
        // concrete unwired error from `list_issues` below.
        true
    }
    fn answers_sessions(&self) -> bool {
        true
    }
    fn list_issues(
        &self,
        rule: TriggerRule,
        repo: Repo,
    ) -> BoxFuture<Result<Vec<Incoming>, String>> {
        if rule.source == "github" {
            let github = self.github.clone();
            return Box::pin(async move { github.list_issues(&repo, &rule.labels).await });
        }
        if rule.source == "forgejo" {
            let forgejo = self.forgejo.clone();
            let me = self.me.clone();
            let own = self.token_for(&rule);
            return Box::pin(async move {
                let (api, slug, token) = forgejo.target(&me, &rule, &repo, own).await?;
                forgejo.list_issues(&api, &slug, &rule.labels, &token).await
            });
        }
        let source = rule.source;
        Box::pin(async move { Err(format!("unsupported issue source: {source}")) })
    }
    fn read_issue(
        &self,
        rule: TriggerRule,
        repo: Repo,
        inc: Incoming,
    ) -> BoxFuture<Result<Incoming, String>> {
        if rule.source == "github" {
            let github = self.github.clone();
            return Box::pin(async move { github.read_issue(&repo, &inc).await });
        }
        if rule.source == "forgejo" {
            let forgejo = self.forgejo.clone();
            let me = self.me.clone();
            let own = self.token_for(&rule);
            return Box::pin(async move {
                let (api, slug, token) = forgejo.target(&me, &rule, &repo, own).await?;
                let number = crate::forgejo::issue_number(&inc.key);
                forgejo.read_issue(&api, &slug, number, &token).await
            });
        }
        let source = rule.source;
        Box::pin(async move { Err(format!("unsupported issue source: {source}")) })
    }
    fn write_issue(
        &self,
        rule: TriggerRule,
        repo: Repo,
        event: Value,
        write: IssueWrite,
    ) -> BoxFuture<Result<(), String>> {
        if rule.source == "github" {
            if rule.write == Some(false) {
                return Box::pin(async { Ok(()) });
            }
            let github = self.github.clone();
            let token = self.token_for(&rule);
            return Box::pin(async move { github.write_issue(&repo, &event, write, token).await });
        }
        if rule.source == "forgejo" {
            if rule.write == Some(false) {
                return Box::pin(async { Ok(()) });
            }
            let forgejo = self.forgejo.clone();
            let me = self.me.clone();
            let own = self.token_for(&rule);
            return Box::pin(async move {
                let (api, slug, token) = forgejo.target(&me, &rule, &repo, own).await?;
                let number = crate::forgejo::issue_number(
                    event
                        .get("key")
                        .map(|key| canopy_core::js::template(Some(key)))
                        .as_deref()
                        .unwrap_or("undefined"),
                );
                match write {
                    IssueWrite::Comment(body) => {
                        forgejo.comment(&api, &slug, number, &token, &body).await
                    }
                    IssueWrite::Close(comment) => {
                        if comment.as_deref().is_some_and(|body| !body.is_empty()) {
                            forgejo
                                .comment(
                                    &api,
                                    &slug,
                                    number,
                                    &token,
                                    comment.as_deref().unwrap_or_default(),
                                )
                                .await?;
                        }
                        forgejo.close(&api, &slug, number, &token).await
                    }
                }
            });
        }
        let source = rule.source;
        Box::pin(async move { Err(format!("unsupported issue source: {source}")) })
    }
    fn missing_from(&self, repo: Repo, target: String, head: String) -> BoxFuture<Option<String>> {
        Box::pin(async move {
            canopy_core::worktree::landed_missing_from(&repo.path, &target, &head).await
        })
    }
    fn resolve(
        &self,
        rule: TriggerRule,
        event: Value,
        token: String,
    ) -> BoxFuture<Result<(), String>> {
        if rule.source == "linear" {
            let linear = self.linear.clone();
            return Box::pin(async move { linear.done(&rule, &event, &token).await });
        }
        Box::pin(async move {
            let key = canopy_core::js::template(event.get("key"));
            crate::sentry::resolve(&rule.api, rule.org.as_deref(), &key, &token).await
        })
    }
    fn link(
        &self,
        rule: TriggerRule,
        event: Value,
        token: String,
    ) -> BoxFuture<Result<(), String>> {
        let linear = self.linear.clone();
        Box::pin(async move { linear.link(&rule, &event, &token).await })
    }
    fn note(
        &self,
        rule: TriggerRule,
        event: Value,
        token: String,
        body: String,
    ) -> BoxFuture<Result<(), String>> {
        let linear = self.linear.clone();
        Box::pin(async move { linear.note(&rule, &event, &token, &body).await })
    }
    fn agent(
        &self,
        rule: TriggerRule,
        token: String,
        session: String,
        say: AgentSay,
    ) -> BoxFuture<Result<(), OutsideError>> {
        let linear = self.linear.clone();
        Box::pin(async move { linear.agent(&rule, &token, &session, say).await })
    }
    fn app_token(&self, rule: TriggerRule, secret: String) -> BoxFuture<Result<String, String>> {
        let linear = self.linear.clone();
        Box::pin(async move {
            linear
                .app_token(&rule, &secret, canopy_core::types::now_ms() as f64)
                .await
        })
    }
    fn forget_app_token(&self, rule: &TriggerRule) {
        self.linear.forget(rule);
    }
    fn install(
        &self,
        rule: TriggerRule,
        secret: String,
        code: String,
        redirect: String,
    ) -> BoxFuture<Result<LinearInstall, String>> {
        let linear = self.linear.clone();
        Box::pin(async move { linear.install(&rule, &secret, &code, &redirect).await })
    }
    fn tell_ranger(&self, text: String) -> Option<BoxFuture<Result<bool, String>>> {
        let state = self.me.get().and_then(Weak::upgrade)?;
        Some(Box::pin(async move {
            let tmux = state.shells.get().and_then(|s| s.tmux_base());
            let Some(handle) = state.ranger.running_handle(tmux.as_deref()).await else {
                return Ok(false);
            };
            state.broker.dm(&handle, &text).await?;
            Ok(true)
        }))
    }
    fn report_poll(&self, rule: &str, result: Probe) {
        match self.health() {
            Some(hub) => hub.report(&trigger_check_id(rule), probe_result(&result)),
            None => self
                .early
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .1
                .push((rule.to_string(), result)),
        }
    }
    fn rules_changed(&self, names: &[String]) {
        match self.health() {
            Some(hub) => rules_changed_on(&hub, names),
            None => {
                let mut early = self.early.lock().unwrap_or_else(|e| e.into_inner());
                early.0 = Some(names.to_vec());
                early.1.clear();
            }
        }
    }
    fn work_note(&self, id: &str, text: &str) {
        if let Some(s) = self.me.get().and_then(Weak::upgrade) {
            s.branches.work.note(id, text, "canopy");
        }
    }
    fn work_link(&self, id: &str, event: &str) {
        if let Some(s) = self.me.get().and_then(Weak::upgrade) {
            s.branches.work.link(id, None, Some(event));
        }
    }
}
