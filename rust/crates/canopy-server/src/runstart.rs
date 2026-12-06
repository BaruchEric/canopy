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
//! - A loadout (FR-065, FR-069; `planLoadout`, `inheritedLoadout`,
//!   `loadoutFiles`, `withLoadout`, `providerSettings`): a start that names
//!   one takes it, and one that names none takes the repo's, the machine's
//!   or kit.json's default unless its route is narrower. The plan is
//!   `canopy_core::loadout`'s over the kit `loadouts.rs` last scanned and
//!   the repo's skills (`canopy_core::mentions`). A Claude loadout's run
//!   gets one settings file of its own (the provider's, with the loadout's
//!   skill overrides and plugins off laid over) and an `mcp.json` when it
//!   has servers or holds canopy's tools; a codex loadout writes none. The
//!   files go with the run, and at once when a later check refuses the
//!   start. A fix on a branch (`branches.rs`) is given its run's loadout
//!   back whole, rebuilt from the equip.
//!
//! Still 501 here: a start that would read the loadouts while kit.json is
//! there and cannot be read as the Bun server reads it (`LoadoutsHub::
//! unread`), and a provider's settings file that is there and is not JSON
//! or cannot be opened, whose refusal carries JavaScriptCore's or Node's
//! words. A failed write of a run's file is refused in Rust's words for the
//! error, not Node's.

use canopy_auth::MintOpts;
use canopy_auth::rights::CallerKind;
use canopy_core::actions::{ActionSpec, action_spec};
use canopy_core::loadout::{self, Loadout, LoadoutDefault, LoadoutStartOptions, LoadoutStartPlan};
use canopy_core::route::{AgentScope, Routing, resolve_agent, resolve_claude};
use canopy_core::runner::{RunError, StartArgs, StartExtras};
use canopy_core::runtypes::{Run, WorkspaceScope};
use canopy_core::types::Repo;
use serde_json::{Map, Value, json};
use std::sync::Arc;

use crate::app::AppState;
use crate::branches::StartError;
use crate::runtools::{
    canopy_mcp_command, run_config_launch, tools_brief, write_mcp_config, write_run_settings,
};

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

/* ---------- a loadout (FR-065, FR-069) ---------- */

/// `repoRelFor`: a repo's key for `defaults.repos`. A kept worktree's card
/// reads as the checkout it was made from.
fn repo_rel_for(s: &AppState, repos: &[Repo], repo: &Repo) -> Option<String> {
    let r = match crate::tree::checkout_of(&s.config_dir, repos, &repo.path) {
        None => Some(repo),
        Some(checkout) => repos.iter().find(|x| x.path == checkout),
    };
    r.and_then(|r| loadout::defaults_key(&r.id, &r.source))
}

/// `inheritedLoadout`: the loadout a start in this repo takes when it names
/// none: the repo's default, the machine's, then kit.json's. One the start's
/// route is narrower than (`route`, the layer the start's agent came from),
/// one whose harness this backend lacks or the start cannot run
/// (`claude_only` says why), or one whose provider cannot serve here is
/// passed over. A repo on another host or the forge and an incubator seed
/// take none.
pub async fn inherited_loadout(
    s: &Arc<AppState>,
    raw: &Value,
    repo: &Repo,
    claude_only: Option<&str>,
    route: Option<&str>,
) -> LoadoutDefault {
    let none = LoadoutDefault::default();
    if repo.host.is_some()
        || repo.forge.is_some()
        || canopy_core::scan::is_seed_path(&s.root, &repo.path)
    {
        return none;
    }
    let hub = s.runs.loadouts.clone();
    let info = hub.info();
    if info.defaults.is_none() {
        return none;
    }
    let mut lacks: std::collections::HashMap<String, Option<String>> = Default::default();
    for l in &info.loadouts {
        if !lacks.contains_key(&l.harness) {
            let lack = crate::flows::harness_refusal(s, raw, &l.harness, &repo.path);
            lacks.insert(l.harness.clone(), lack);
        }
    }
    let machine = hub.machine_name();
    let repos = s.result.read().await.repos.clone();
    let rel = repo_rel_for(s, &repos, repo);
    loadout::default_loadout(&info, machine.as_deref(), rel.as_deref(), route, |l| {
        if let Some(why) = claude_only
            && l.harness != "claude"
        {
            return Some(format!("runs {}; {why}", l.harness));
        }
        if let Some(Some(lack)) = lacks.get(&l.harness) {
            return Some(lack.clone());
        }
        l.provider.as_deref().and_then(|p| hub.provider_refusal(p))
    })
}

/// `fromOf`: what a run's equip says about where its inherited loadout came
/// from.
fn from_of(d: Option<&LoadoutDefault>) -> Option<Value> {
    let d = d?;
    d.name.as_ref()?;
    let from = d.from.as_ref()?;
    let mut out = Map::new();
    out.insert("from".into(), json!(from));
    if let Some(key) = d.key.as_ref().filter(|k| !k.is_empty()) {
        out.insert("key".into(), json!(key));
    }
    Some(Value::Object(out))
}

/// `planLoadout`: a loadout's plan for a start here, or the 400 that says
/// why it cannot start. A seed's run goes to a stage, which has neither the
/// run's files nor this machine's skills. A loadout given whole (a run's own,
/// rebuilt from its equip) is planned in place of kit.json's of its name.
pub(crate) async fn plan_loadout(
    s: &AppState,
    repo: &Repo,
    name: &str,
    whole: Option<&Loadout>,
    agent: &Value,
) -> Result<LoadoutStartPlan, StartError> {
    if canopy_core::scan::is_seed_path(&s.root, &repo.path) {
        return Err(StartError::Http(
            400,
            "an incubator seed's run takes no loadout".into(),
        ));
    }
    let hub = &s.runs.loadouts;
    let mut info = hub.info();
    if let Some(l) = whole {
        info.loadouts.retain(|x| x.name != l.name);
        info.loadouts.push(l.clone());
    }
    // a codex loadout takes no skills, so only a claude one reads them
    let claude = info
        .loadouts
        .iter()
        .find(|l| l.name == name)
        .is_some_and(|l| l.harness == "claude");
    let skills: Vec<loadout::Mention> = if claude {
        let home = hub.skills_home();
        let found = match home {
            Some(home) => canopy_core::mentions::scan_mentions(&repo.path, &home).await,
            None => canopy_core::mentions::list_mentions(&repo.path).await,
        };
        found
            .map_err(|e| StartError::Http(e.status, e.message))?
            .into_iter()
            .map(|m| loadout::Mention {
                name: m.name,
                kind: m.kind,
                harness: m.harness,
                from: m.from,
                plugin: m.plugin,
            })
            .collect()
    } else {
        vec![]
    };
    let machine = hub.machine_name().unwrap_or_else(|| s.hostname.clone());
    let entry_of = |server: &str| hub.run_entry(server);
    let refusal = |id: &str| hub.provider_refusal(id);
    loadout::plan_loadout_start(&LoadoutStartOptions {
        name,
        info: &info,
        agent,
        skills: &skills,
        machine: &machine,
        entry_of: &entry_of,
        provider_refusal: Some(&refusal),
    })
    .map_err(|why| StartError::Http(400, why))
}

/// `providerSettings`: the settings file of the Claude provider the agent
/// names, or None when it names none. One that cannot be read refuses the
/// start, since a run must never go to another endpoint than the route said.
/// A file that is there and is not JSON answers 501: the reason is
/// JavaScriptCore's words.
fn provider_settings(s: &AppState, agent: &Value) -> Result<Option<Value>, StartError> {
    let provider = agent.get("provider").and_then(Value::as_str).unwrap_or("");
    if harness_of(agent) != "claude" || !canopy_core::harness::takes_provider("claude", provider) {
        return Ok(None);
    }
    let file = canopy_core::pathx::join(&s.runs.loadouts.dir, &format!("{provider}.json"));
    let cannot = |why: String| {
        StartError::Http(
            400,
            format!("provider {provider}'s settings file {file} cannot be read: {why}"),
        )
    };
    let text = match std::fs::read(&file) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(cannot(format!(
                "ENOENT: no such file or directory, open '{file}'"
            )));
        }
        Err(_) => {
            return Err(StartError::NotPorted(
                "a provider's settings file that cannot be opened".into(),
            ));
        }
    };
    let Ok(got) = serde_json::from_str::<Value>(&text) else {
        return Err(StartError::NotPorted(
            "a provider's settings file that is not JSON".into(),
        ));
    };
    if !got.is_object() {
        return Err(cannot("it is not a JSON object".into()));
    }
    Ok(Some(got))
}

/// `loadoutFiles`: a claude loadout run's files: its own settings file (the
/// provider's, with the loadout's skill overrides and plugins off laid over)
/// and, when it has servers or holds canopy's tools, its `mcp.json`. The
/// provider is read before anything is written, and a write that fails
/// takes back whatever was.
fn loadout_files(
    s: &AppState,
    repo: &Repo,
    plan: &LoadoutStartPlan,
    mut extras: StartExtras,
    with_tools: bool,
) -> Result<Equipped, StartError> {
    let provider = provider_settings(s, &plan.agent)?;
    let id = extras.id.clone().unwrap_or_else(new_run_id);
    let failed = |e: std::io::Error| {
        s.runs.tools.drop_run(&id);
        StartError::Http(500, format!("could not write the run's files: {e}"))
    };
    let merged =
        loadout::merge_provider_settings(provider.as_ref(), &plan.overrides, &plan.plugins);
    let file = write_run_settings(&id, &merged, &s.runs.tools.dir).map_err(failed)?;
    extras.id = Some(id.clone());
    extras.settings = Some(file);
    if with_tools {
        return run_tools(s, repo, extras, &plan.servers)
            .inspect_err(|_| s.runs.tools.drop_run(&id));
    }
    if !plan.servers.is_empty() {
        let file = write_mcp_config(&id, &plan.servers, &s.runs.tools.dir).map_err(failed)?;
        extras.mcp_config = Some(file);
        extras.servers = Some(plan.servers.keys().cloned().collect());
    }
    Ok(Equipped {
        extras,
        held: Some(id),
    })
}

/// `withLoadout`: the agent and extras a start takes for a loadout: the
/// plan's agent, the run's id and `equip`, and a claude loadout's files. A
/// codex loadout writes none, and holds canopy's tools only through
/// `run_tools`. `from` says where an inherited loadout came from, and is
/// absent for one the start named.
#[allow(clippy::too_many_arguments)]
pub async fn with_loadout(
    s: &AppState,
    repo: &Repo,
    name: &str,
    whole: Option<&Loadout>,
    routed: &Value,
    mut base: StartExtras,
    with_tools: bool,
    from: Option<Value>,
) -> Result<(Value, Equipped), StartError> {
    let mut plan = plan_loadout(s, repo, name, whole, routed).await?;
    if from.is_some() {
        plan.equip.from = from;
    }
    // a loadout run's files are named by its id, so the id comes first
    base.id = Some(base.id.take().unwrap_or_else(new_run_id));
    base.equip = Some(plan.equip.clone());
    let files = if harness_of(&plan.agent) == "claude" {
        loadout_files(s, repo, &plan, base, with_tools)?
    } else if with_tools {
        run_tools(s, repo, base, &Map::new())?
    } else {
        Equipped::plain(base)
    };
    Ok((plan.agent, files))
}

/// What `start_repo_run` is handed once the route's own checks have passed
/// (the repo is a folder here, the checkout or the branch slots have room).
pub struct RepoStart<'a> {
    pub repo: &'a Repo,
    pub workspace: Option<WorkspaceScope>,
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

/// A feature-owned action/spec that still goes through the ordinary repo
/// start checks. Existing callers stay on the built-in action path.
pub struct CustomStart {
    pub action: String,
    pub spec: ActionSpec,
    pub extras: StartExtras,
    pub claude_only: Option<String>,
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
    start_repo_run_inner(s, start, None, None).await
}

/// Start a feature-owned action/spec while retaining the ordinary start
/// checks, routing and durable runner path.
pub async fn start_repo_run_with_spec(
    s: &Arc<AppState>,
    start: RepoStart<'_>,
    custom: CustomStart,
) -> Result<Run, StartError> {
    start_repo_run_inner(s, start, Some(custom), None).await
}

/// Starts a feature-owned action while replacing a named loadout with the
/// saved equipment from an earlier run.  Swept-chat resume uses this narrow
/// variant so the normal routing, capacity, harness and runner checks still
/// run while `loadout_of_equip` supplies the exact old plan.
pub async fn start_repo_run_with_loadout(
    s: &Arc<AppState>,
    start: RepoStart<'_>,
    custom: CustomStart,
    whole: Option<Loadout>,
) -> Result<Run, StartError> {
    start_repo_run_inner(s, start, Some(custom), whole.as_ref()).await
}

async fn start_repo_run_inner(
    s: &Arc<AppState>,
    start: RepoStart<'_>,
    custom: Option<CustomStart>,
    whole: Option<&Loadout>,
) -> Result<Run, StartError> {
    let RepoStart {
        repo,
        workspace,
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
    let (custom_action, custom_spec, mut custom_extras, custom_claude_only) = match custom {
        Some(CustomStart {
            action,
            spec,
            extras,
            claude_only,
        }) => (Some(action), Some(spec), Some(extras), claude_only),
        None => (None, None, None, None),
    };
    let none = canopy_core::coordinator::NO_LOADOUT;
    let hub = s.runs.loadouts.clone();
    // a start that would read the loadouts needs a kit.json this port reads
    if (workspace.is_none() || how.loadout.is_some())
        && how.loadout.as_deref() != Some(none)
        && hub.unread()
    {
        return Err(StartError::NotPorted("a run's loadout".into()));
    }
    let routing = Routing::from_config(raw);
    let role = if action == "chat" { "chat" } else { "job" };
    let scope = AgentScope {
        kind: "task".into(),
        name: action.into(),
    };
    let claude_only = custom_claude_only.as_deref().or_else(|| {
        workspace
            .is_some()
            .then_some("workspace runs need Claude Code")
    });
    let route = if let Some(why) = claude_only {
        resolve_claude(&routing, &repo.path, role, why, Some(&scope))
    } else {
        resolve_agent(&routing, &repo.path, role, None, Some(&scope))
    };
    let from = route.from.clone();
    let routed = route.settings;
    let base = StartExtras {
        priority: (priority != "interactive").then(|| priority.to_string()),
        child: how.parent.is_some(),
        parent: how.parent.clone(),
        name: how.name.clone(),
        ..Default::default()
    };
    // a start that names no loadout takes the repo's, the machine's or
    // kit.json's default (FR-069) unless its route is narrower (FR-083);
    // `none` takes none
    let inherited = match how.loadout {
        Some(_) => None,
        None if workspace.is_some() => None,
        None => {
            let claude_only = claude_only
                .or_else(|| (action == "propose").then_some("plan, then build needs Claude Code"));
            Some(inherited_loadout(s, raw, repo, claude_only, Some(&from)).await)
        }
    };
    let pick: Option<String> = match how.loadout.as_deref() {
        Some(l) if l == none => None,
        Some(l) => Some(l.to_string()),
        None => inherited.as_ref().and_then(|d| d.name.clone()),
    };
    // the start's word beats the loadout's, and the loadout's the settings';
    // a start that asks outright hears below why it cannot have them, and
    // settings that cannot apply here are passed over
    let refused = tools_refusal(s, repo);
    let named_tools = pick.as_ref().map(|p| {
        hub.info()
            .loadouts
            .iter()
            .any(|l| &l.name == p && l.canopy_tools)
    });
    let with_tools = refused.is_none()
        && how.tools.unwrap_or(
            named_tools.unwrap_or(routed.get("canopyTools").and_then(Value::as_bool) == Some(true)),
        );
    // a loadout's harness, model and effort replace the route's, so every
    // check below hears the agent that will run (FR-065); its files are
    // written here, and go again when a check refuses the start
    let mut base = Some(base);
    let loaded = match &pick {
        None => None,
        Some(p) => Some(
            with_loadout(
                s,
                repo,
                p,
                whole.filter(|loadout| loadout.name == *p),
                &routed,
                base.take().unwrap_or_default(),
                with_tools,
                from_of(inherited.as_ref()),
            )
            .await?,
        ),
    };
    let (agent, loaded) = match loaded {
        Some((agent, files)) => (agent, Some(files.take())),
        None => (routed, None),
    };
    let harness = harness_of(&agent);
    // the device it was started from, unless it is started in another's name
    let by = how.by.clone().or(device);
    let who = how.by.is_none().then_some(who);
    let checks = || -> Result<(), StartError> {
        if action == "propose" && harness != "claude" {
            return Err(StartError::Http(
                400,
                "plan, then build needs Claude Code".into(),
            ));
        }
        if let Some(why) = custom_claude_only.as_deref()
            && harness != "claude"
        {
            return Err(StartError::Http(400, why.into()));
        }
        if let Some(why) = crate::flows::harness_refusal(s, raw, &harness, &repo.path) {
            return Err(StartError::Http(400, why));
        }
        crate::branches::need_capacity(s, &harness, priority)?;
        if how.tools == Some(true)
            && let Some(why) = refused
        {
            return Err(StartError::Http(400, why.into()));
        }
        if on_branch
            // The issue adapter runs after all refusals, as the Bun route does.
            // Keep the non-issue branch checks here and resolve the note below.
            && let Some(what) = crate::branches::branch_refusal(raw, repo, "")
        {
            return Err(StartError::NotPorted(what.into()));
        }
        Ok(())
    };
    if let Err(e) = checks() {
        if let Some((_, held)) = &loaded {
            held.release(s);
        }
        return Err(e);
    }
    let mut run_note = note.to_string();
    let mut work = crate::branches::WorkStart::of_note(note);
    if on_branch {
        match crate::github::GitHub::new()
            .resolve_issue_note(repo, note)
            .await
        {
            Ok(Some(issue)) => {
                run_note = issue.note;
                work = crate::branches::WorkStart {
                    title: issue.title,
                    from: json!({
                        "kind": "issue",
                        "service": "github",
                        "key": format!("{}#{}", issue.slug, issue.number),
                        "link": issue.url,
                    }),
                };
            }
            Ok(None) => {}
            Err(error) => {
                if let Some((_, held)) = &loaded {
                    held.release(s);
                }
                return Err(StartError::Http(400, error));
            }
        }
    }
    let (mut extras, held) = match loaded {
        Some(files) => files,
        None if with_tools => {
            run_tools(s, repo, base.take().unwrap_or_default(), &Map::new())?.take()
        }
        None => Equipped::plain(base.take().unwrap_or_default()).take(),
    };
    if let Some(custom) = custom_extras.as_mut() {
        overlay_extras(&mut extras, custom);
    }
    extras.who = who;
    extras.dev_task |= how.dev_task;
    let ordinary_spec = action_spec(action).expect("a run action");
    let run_spec = custom_spec.unwrap_or_else(|| ordinary_spec.clone());
    let run_action = custom_action.unwrap_or_else(|| action.to_string());
    let started = if on_branch {
        crate::branches::start_branch_run(
            s,
            repo,
            action,
            &run_note,
            agent,
            by,
            pr,
            ordinary_spec,
            extras,
            work,
            None,
        )
        .await
    } else {
        let mut args = StartArgs::new(repo.clone(), &run_action, run_spec, note, agent);
        args.by = by;
        args.scope = workspace;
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

/// Overlay the fields custom feature runs may add after normal loadout/tool
/// setup. `StartExtras` has no presence bit for booleans, so a default overlay
/// leaves those unchanged; optional fields retain the JavaScript spread
/// behavior used by `startRepoRun`.
fn overlay_extras(base: &mut StartExtras, overlay: &mut StartExtras) {
    macro_rules! option_field {
        ($field:ident) => {
            if overlay.$field.is_some() {
                base.$field = overlay.$field.take();
            }
        };
    }
    option_field!(who);
    option_field!(flow_owner);
    option_field!(group);
    option_field!(name);
    option_field!(priority);
    option_field!(parent);
    option_field!(depth);
    option_field!(mcp_config);
    option_field!(mcp_server);
    option_field!(brief);
    option_field!(settings);
    option_field!(servers);
    option_field!(equip);
    option_field!(id);
    option_field!(env);
    option_field!(cwd);
    option_field!(add_dirs);
    option_field!(plugin_dirs);
    option_field!(resume);
    option_field!(fork_of);
    option_field!(cleanup);
    option_field!(side_of);
    option_field!(opening);
    base.dev_task |= overlay.dev_task;
    base.canopy |= overlay.canopy;
    base.child |= overlay.child;
    base.fork |= overlay.fork;
}
