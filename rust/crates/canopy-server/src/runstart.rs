//! The rest of a run's start (src/server/index.ts: `startRepoRun` from its
//! route on, `toolsRefusal`, `runTools`): what a start settles after the
//! route's own checks and before the runner has the run.
//!
//! - Canopy's tools (FR-038): a start that asks for them, or whose route's
//!   settings do, gets a `run` caller token minted in its name and an
//!   `mcp.json` holding it (`runtools.rs`). Claude Code reads the file,
//!   codex takes the server as `-c` lines and agy through session setup,
//!   both off the same launch line. The token and the file go when the run
//!   ends or is let go (`runs.rs`'s hooks), and at once when the start
//!   fails. A seed's run holds none, and a server that is not listening yet
//!   says so.
//! - A start's `tools: true` that cannot be had is a 400 in the Bun
//!   server's words; settings that ask where they cannot apply are passed
//!   over.
//!
//! Still 501 here: a loadout, named or inherited while kit.json exists.

use canopy_auth::MintOpts;
use canopy_auth::rights::CallerKind;
use canopy_core::actions::action_spec;
use canopy_core::route::{AgentScope, Routing, resolve_agent};
use canopy_core::runner::{RunError, StartArgs, StartExtras};
use canopy_core::runtypes::Run;
use canopy_core::types::Repo;
use serde_json::{Map, Value, json};
use std::sync::Arc;

use crate::app::AppState;
use crate::branches::StartError;
use crate::runtools::{canopy_mcp_command, run_config_launch, tools_brief, write_mcp_config};

/// `RunStartHow`: what a start says beyond the plain arguments (FR-038).
#[derive(Debug, Clone, Default)]
pub struct How {
    /// canopy's tools on or off for this start, over the settings'
    pub tools: Option<bool>,
    /// the run this is a child of
    pub parent: Option<String>,
    /// who started it, in place of the device
    pub by: Option<String>,
    /// the pre-flight's toggle: the dev task starts in the branch's worktree
    pub dev_task: bool,
    /// a loadout from kit.json to start with (FR-065)
    pub loadout: Option<String>,
    /// the run's name, in place of one cut from its first message (FR-073)
    pub name: Option<String>,
}

/// `toolsRefusal`: why a run here cannot hold canopy's tools, or None. An
/// incubator seed runs in another container, which has no way to the file or
/// the server.
pub fn tools_refusal(s: &AppState, repo: &Repo) -> Option<&'static str> {
    if canopy_core::scan::is_seed_path(&s.root, &repo.path) {
        return Some("an incubator seed's run holds no canopy tools");
    }
    if s.runs.tools.served().is_none() {
        return Some("this server is not listening yet");
    }
    None
}

/// What a start takes with it: its extras, and the id whose token and files
/// go again when the start fails (`release`).
pub struct Equipped {
    pub extras: StartExtras,
    held: Option<String>,
}

impl Equipped {
    /// A start with nothing written for it.
    pub fn plain(extras: StartExtras) -> Equipped {
        Equipped { extras, held: None }
    }

    /// The extras for the runner, and what to hand `release` if it refuses.
    pub fn take(self) -> (StartExtras, Held) {
        (self.extras, Held(self.held))
    }
}

/// A start's token and files, by the id they were written under.
pub struct Held(Option<String>);

impl Held {
    /// `release`: undoes what was minted and written, for a start that fails.
    pub fn release(&self, s: &AppState) {
        if let Some(id) = &self.0 {
            s.runs.tools.drop_run(id);
        }
    }
}

/// `crypto.randomUUID().slice(0, 8)`: a run's id, chosen before the runner
/// has the run so its files can be named by it.
fn new_run_id() -> String {
    canopy_core::js::random_uuid().chars().take(8).collect()
}

/// `runTools`: mints a run's token and writes its `mcp.json`, for a run whose
/// id is chosen here. The token rides in the file and never in the agent's
/// env, and dies with the run. A loadout's `servers` go in the same file
/// beside canopy's.
pub fn run_tools(
    s: &AppState,
    repo: &Repo,
    mut extras: StartExtras,
    servers: &Map<String, Value>,
) -> Result<Equipped, StartError> {
    let Some((book, api)) = s.runs.tools.served() else {
        return Err(StartError::Http(
            500,
            "this server is not listening yet".into(),
        ));
    };
    let id = extras.id.clone().unwrap_or_else(new_run_id);
    let mut opts = MintOpts::label(format!("run {}", repo.id)).run(&id);
    if let Some(actor) = crate::actor::actor() {
        opts = opts.user(actor.person);
    }
    let minted = book.mint(CallerKind::Run, opts);
    // canopy's last, so a server of the same name never takes the token's place
    let launch = canopy_mcp_command();
    let mut all = servers.clone();
    all.insert(
        "canopy".into(),
        json!({
            "command": launch.command,
            "args": launch.args,
            "env": { "CANOPY_API": api, "CANOPY_TOKEN": minted.token, "CANOPY_RUN": id },
        }),
    );
    match write_mcp_config(&id, &all, &s.runs.tools.dir) {
        Ok(file) => {
            extras.id = Some(id.clone());
            extras.canopy = true;
            extras.mcp_server = Some(run_config_launch(&file));
            extras.mcp_config = Some(file);
            extras.brief = Some(tools_brief(&s.runs.tools.config_dir));
            if !servers.is_empty() {
                extras.servers = Some(servers.keys().cloned().collect());
            }
            Ok(Equipped {
                extras,
                held: Some(id),
            })
        }
        Err(e) => {
            s.runs.tools.drop_run(&id);
            Err(StartError::Http(
                500,
                format!("could not write the run's mcp.json: {e}"),
            ))
        }
    }
}

/// What `start_repo_run` is handed once the route's own checks have passed
/// (the repo is a folder here, the checkout or the branch slots have room).
pub struct RepoStart<'a> {
    pub repo: &'a Repo,
    pub action: &'a str,
    pub note: &'a str,
    /// config.json as read for this start
    pub raw: &'a Value,
    pub on_branch: bool,
    /// open a PR when it settles ready instead of landing here (FR-011)
    pub pr: bool,
    /// `"interactive" | "normal" | "low"` (FR-036)
    pub priority: &'a str,
    /// the device it was started from, when the browser said and is on the stream
    pub device: Option<String>,
    /// the person who asked (`byWhom`)
    pub who: String,
    pub how: How,
}

fn harness_of(agent: &Value) -> String {
    agent
        .get("harness")
        .and_then(Value::as_str)
        .unwrap_or("claude")
        .to_string()
}

/// `startRepoRun`, from its route on: the agent the run takes, canopy's
/// tools when it holds them, the checks every run route makes of the agent
/// that will run, then the runner or the branch start.
pub async fn start_repo_run(s: &Arc<AppState>, start: RepoStart<'_>) -> Result<Run, StartError> {
    let RepoStart {
        repo,
        action,
        note,
        raw,
        on_branch,
        pr,
        priority,
        device,
        who,
        how,
    } = start;
    let none = canopy_core::coordinator::NO_LOADOUT;
    let seed = canopy_core::scan::is_seed_path(&s.root, &repo.path);
    if how.loadout.as_deref().is_some_and(|l| l != none) {
        if seed {
            return Err(StartError::Http(
                400,
                "an incubator seed's run takes no loadout".into(),
            ));
        }
        return Err(StartError::NotPorted("a run's loadout".into()));
    }
    let kit = s.runs.kit.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if how.loadout.is_none() && std::path::Path::new(&kit).exists() {
        return Err(StartError::NotPorted("a run's loadout".into()));
    }
    let routing = Routing::from_config(raw);
    let role = if action == "chat" { "chat" } else { "job" };
    let scope = AgentScope {
        kind: "task".into(),
        name: action.into(),
    };
    let route = resolve_agent(&routing, &repo.path, role, None, Some(&scope));
    let routed = route.settings;
    let base = StartExtras {
        priority: (priority != "interactive").then(|| priority.to_string()),
        child: how.parent.is_some(),
        parent: how.parent.clone(),
        name: how.name.clone(),
        ..Default::default()
    };
    // the start's word beats the settings'; a start that asks outright hears
    // below why it cannot have them, and settings that cannot apply here are
    // passed over
    let refused = tools_refusal(s, repo);
    let with_tools = refused.is_none()
        && how
            .tools
            .unwrap_or(routed.get("canopyTools").and_then(Value::as_bool) == Some(true));
    let agent = routed;
    let harness = harness_of(&agent);
    if action == "propose" && harness != "claude" {
        return Err(StartError::Http(
            400,
            "plan, then build needs Claude Code".into(),
        ));
    }
    if let Some(why) = crate::flows::harness_refusal(s, raw, &harness, &repo.path) {
        return Err(StartError::Http(400, why));
    }
    // the device it was started from, unless it is started in another's name
    let by = how.by.clone().or(device);
    let who = how.by.is_none().then_some(who);
    crate::branches::need_capacity(s, &harness, priority)?;
    if how.tools == Some(true)
        && let Some(why) = refused
    {
        return Err(StartError::Http(400, why.into()));
    }
    if on_branch && let Some(what) = crate::branches::branch_refusal(raw, repo, note, how.dev_task)
    {
        return Err(StartError::NotPorted(what.into()));
    }
    let tools = if with_tools {
        run_tools(s, repo, base, &Map::new())?
    } else {
        Equipped::plain(base)
    };
    let (mut extras, held) = tools.take();
    extras.who = who;
    let spec = action_spec(action).expect("a run action");
    let started = if on_branch {
        let work = crate::branches::WorkStart::of_note(note);
        crate::branches::start_branch_run(
            s, repo, action, note, agent, by, pr, spec, extras, work, None,
        )
        .await
    } else {
        let mut args = StartArgs::new(repo.clone(), action, spec, note, agent);
        args.by = by;
        args.extras = extras;
        match s.runs.runner.start(args) {
            Ok(run) => {
                // the hooks hear the start's change before the answer, as
                // the TypeScript calls them inside the start
                s.branches.queue().drained().await;
                Ok(run)
            }
            Err(RunError::CapacityHeld { message, until }) => {
                Err(StartError::CapacityHeld { message, until })
            }
            Err(RunError::StageAway(m)) => Err(StartError::Http(503, m)),
            Err(other) => Err(StartError::Http(500, other.message())),
        }
    };
    if started.is_err() {
        held.release(s);
    }
    started
}
