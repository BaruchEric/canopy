//! The fork of a finished run (src/server/index.ts `startForkRun`, FR-043
//! plan 3): `POST /api/runs/fork` makes a new branch run on the same repo,
//! cut from the commit the original started at, that goes on from one of
//! the original's steps, or from its end, with the original's context.
//!
//! How it gets that context is decided here and kept on the run as
//! `forkOf.how`. A Claude run forked onto Claude resumes a copy of its
//! transcript cut after the step (`canopy_core::forkcut`), placed where the
//! CLI looks for the fork's worktree and removed when the run ends (`cut`);
//! from its end, or when the step is not in the transcript, the whole
//! session is resumed under a new id and the cut is said in words
//! (`whole`). A Codex run forked onto Codex has its thread forked (`whole`).
//! Anything else (the other harness, no session or transcript left) starts
//! fresh from a fenced brief of the steps to there (`brief`,
//! `canopy_core::handoff`). The steps are the replay bar's: folded out of
//! the kept wire (`canopy_core::wirereplay`) when one is kept, else the
//! record's.
//!
//! Under every other rule a fork is a new run: the branch slots, the
//! governor (interactive), the landing queue's review when it lands. A fork
//! of a loadout run starts with the loadout, rebuilt from the run's equip,
//! unless the fork names a profile, which is the start's own pick (FR-083).
//!
//! The body: `run`, the original's id; `step`, a step's id or its number
//! from 1, absent for the end; `profile`, an agent profile for the fork;
//! `note`, words for it; `client`. Nothing here answers 501 of its own; the
//! loadout's parts answer as `runstart.rs` says.

use std::sync::Arc;

use canopy_core::actions::{action_spec, branch_line};
use canopy_core::forkcut::{
    cut_transcript, place_cut, read_transcript, remove_cut, transcript_paths,
};
use canopy_core::handoff::{HandoffInfo, handoff_brief, step_words};
use canopy_core::route::{AgentScope, LaunchPick, Routing, resolve_agent};
use canopy_core::runlog::{is_run_id, read_kept_run, read_wire};
use canopy_core::runner::{StartArgs, StartExtras};
use canopy_core::runtypes::{Run, RunFork, RunStep, StepKind};
use canopy_core::wirereplay::{ReplayOptions, replay_wire};
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::branches::StartError;

fn refused(status: u16, why: impl Into<String>) -> StartError {
    StartError::Http(status, why.into())
}

fn is_work(step: &RunStep) -> bool {
    matches!(step.kind, StepKind::Text | StepKind::Tool)
}

/// `startForkRun`. `by` is the device the page said it is, `who` the person
/// the request speaks for.
pub async fn start_fork_run(
    s: &Arc<AppState>,
    b: &Map<String, Value>,
    by: Option<String>,
    who: String,
) -> Result<Run, StartError> {
    let id = b.get("run").and_then(Value::as_str).unwrap_or("");
    if !is_run_id(id) {
        return Err(refused(400, "run must be a run id"));
    }
    let live = s.runs.runner.get(id);
    if live.as_ref().is_some_and(Run::active) {
        return Err(refused(
            409,
            "the run is still going; fork it once it has ended",
        ));
    }
    let found = match live {
        Some(run) => Some(run),
        None => {
            // `readyRunlog`: a kept record is read only while the secrets
            // its transcript was redacted with can still be read
            if s.runs.logger.current_secrets(&[]).is_err() {
                return Err(refused(503, "current transcript secrets are unavailable"));
            }
            let (dir, id) = (s.runs.dir.clone(), id.to_string());
            tokio::task::spawn_blocking(move || read_kept_run(&dir, &id))
                .await
                .ok()
                .flatten()
        }
    };
    let Some(original) = found else {
        return Err(refused(404, "no run by that id"));
    };
    if original.action == "coordinate" {
        return Err(refused(
            400,
            "a coordinator is not forked; one of its cards' runs is",
        ));
    }
    let repo = {
        let result = s.result.read().await;
        result
            .repos
            .iter()
            .find(|r| r.id == original.repo_id)
            .cloned()
    };
    let Some(repo) = repo else {
        return Err(refused(
            404,
            format!("{} is not in the last scan", original.repo_id),
        ));
    };
    if let Some(host) = &repo.host {
        return Err(refused(
            400,
            format!(
                "agent runs only work on this machine; {} is on {host}",
                repo.name
            ),
        ));
    }
    if repo.forge.is_some() {
        return Err(refused(
            400,
            format!(
                "{} is on the forge; an agent runs in a folder on this machine",
                repo.name
            ),
        ));
    }
    if canopy_core::scan::is_seed_path(&s.root, &repo.path) {
        return Err(refused(
            400,
            "an incubator seed's runs work in the seed, not on a branch",
        ));
    }
    let user_note =
        canopy_core::pathx::js_trim(b.get("note").and_then(Value::as_str).unwrap_or(""))
            .to_string();
    // where the original worked: its worktree, spelled from its origin
    // rather than read off the record, whose paths a kept run has redacted
    let original_cwd = match &original.branch {
        Some(br) => canopy_core::worktree::run_tree_dir(
            &repo.path,
            &br.origin,
            &canopy_core::worktree::worktrees_root(&s.config_dir),
        ),
        None => repo.path.clone(),
    };
    // the steps as the replay bar numbers them: the record's with the asks
    // placed among them, or folded out of the wire for a record a restart
    // left empty; the record alone when no wire is kept
    let wire = {
        let (dir, id) = (s.runs.dir.clone(), id.to_string());
        tokio::task::spawn_blocking(move || read_wire(&dir, &id))
            .await
            .ok()
            .flatten()
    };
    let steps: Vec<RunStep> = match wire {
        Some(lines) => {
            replay_wire(
                &lines,
                &original,
                ReplayOptions {
                    cwd: original_cwd.clone(),
                    home: std::env::var("HOME").unwrap_or_default(),
                },
            )
            .steps
        }
        None => original.steps.clone(),
    };
    let index: Option<usize> = match b.get("step") {
        Some(Value::Number(n)) => {
            let at = n.as_f64().unwrap_or(f64::NAN);
            if at.fract() != 0.0 || at < 1.0 || at > steps.len() as f64 {
                return Err(refused(
                    400,
                    if steps.is_empty() {
                        "the run has no steps to fork at".to_string()
                    } else {
                        format!("step must be 1 to {}", steps.len())
                    },
                ));
            }
            Some(at as usize - 1)
        }
        Some(Value::String(name)) if !name.is_empty() => {
            match steps.iter().position(|x| &x.id == name) {
                Some(i) => Some(i),
                None => return Err(refused(400, format!("no step {name} in run {id}"))),
            }
        }
        None | Some(Value::Null) => None,
        Some(_) => return Err(refused(400, "step must be a step's id or its number")),
    };
    let step: Option<&RunStep> = index.and_then(|i| steps.get(i));
    let at = index.map_or(steps.len(), |i| i + 1);
    let raw = (s.config)()
        .map(|c| c.raw)
        .map_err(|e| StartError::Http(500, e))?;
    let profile = b.get("profile").filter(|p| !p.is_null());
    if let Some(p) = profile
        && !p
            .as_str()
            .is_some_and(|name| crate::flows::has_profile(&raw, name))
    {
        return Err(refused(
            400,
            format!(
                "unknown agent profile {}",
                canopy_core::js::template(Some(p))
            ),
        ));
    }
    let profile = profile.and_then(Value::as_str);
    let action = if original.action == "propose" {
        "propose"
    } else {
        "ask"
    };
    let routing = Routing::from_config(&raw);
    let scope = AgentScope {
        kind: "task".into(),
        name: action.into(),
    };
    let explicit = profile.map(|p| LaunchPick::Profile(p.to_string()));
    let routed =
        resolve_agent(&routing, &repo.path, "job", explicit.as_ref(), Some(&scope)).settings;
    // a fork of a loadout run starts with the loadout, rebuilt from the
    // run's equip (so a kit.json that changed since does not matter); the
    // plan is read now so its harness decides the context. A profile named
    // for the fork is this start's own pick and beats it (FR-083).
    let fork_loadout = match (&original.equip, profile) {
        (Some(equip), None) => Some(canopy_core::loadout::loadout_of_equip(
            equip,
            &original.harness,
        )),
        _ => None,
    };
    let agent = match &fork_loadout {
        Some(l) => {
            crate::runstart::plan_loadout(s, &repo, &l.name, Some(l), &routed)
                .await?
                .agent
        }
        None => routed.clone(),
    };
    let harness = agent
        .get("harness")
        .and_then(Value::as_str)
        .unwrap_or("claude")
        .to_string();
    if action == "propose" && harness != "claude" {
        return Err(refused(400, "plan, then build needs Claude Code"));
    }
    if let Some(why) = crate::flows::harness_refusal(s, &raw, &harness, &repo.path) {
        return Err(refused(400, why));
    }
    // how the fork gets its context
    let mut how = "brief";
    let mut resume: Option<String> = None;
    let mut cut: Option<(String, Vec<String>)> = None;
    if let Some(session) = original
        .session
        .as_deref()
        .filter(|x| canopy_core::sessions::is_session_id(x))
        && original.harness == harness
    {
        if harness == "codex" {
            how = "whole";
            resume = Some(session.to_string());
        } else if harness == "claude" {
            let home = s
                .runs
                .claude_home
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let mut lines: Option<Vec<String>> = None;
            for file in transcript_paths(&original_cwd, session, &home)
                .await
                .unwrap_or_default()
            {
                if lines.is_none() {
                    lines = read_transcript(&file).await;
                }
            }
            if let Some(lines) = lines {
                how = "whole";
                resume = Some(session.to_string());
                // the step's line, or the nearest work step before a note's
                let target = index.and_then(|i| {
                    steps[..=i]
                        .iter()
                        .enumerate()
                        .rev()
                        .find(|(_, x)| is_work(x))
                });
                if let Some((before, target)) = target {
                    let fork_id = canopy_core::js::random_uuid();
                    if let Some(kept) =
                        cut_transcript(&lines, target, &original_cwd, &fork_id, &steps[..before])
                    {
                        how = "cut";
                        resume = Some(fork_id.clone());
                        cut = Some((fork_id, kept));
                    }
                }
            }
        }
    }
    let slug = if user_note.is_empty() {
        original.note.clone()
    } else {
        user_note.clone()
    };
    crate::branches::with_branch_start(s, &repo.id, async {
        if let Some(full) = crate::branches::slots_refusal(s, &repo) {
            return Err(StartError::SlotsFull(full));
        }
        crate::branches::need_capacity(s, &harness, "interactive")?;
        let title = canopy_core::work::title_of(&original.note);
        let item = s
            .branches
            .work
            .mint(
                &format!(
                    "fork of {id}: {}",
                    if title.is_empty() {
                        &original.verb
                    } else {
                        &title
                    }
                ),
                json!({ "kind": "note" }),
                std::slice::from_ref(&repo.id),
            )
            .map_err(|e| StartError::Http(500, e))?;
        let item_id = item
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut made: Option<canopy_core::runtypes::RunBranch> = None;
        let mut copy: Option<String> = None;
        let mut held: Option<crate::runstart::Held> = None;
        let result: Result<Run, StartError> = async {
            let base = original.branch.as_ref().map(|br| br.base.as_str());
            let mut start =
                crate::branches::cut_branch(s, &repo, &slug, false, &item_id, base).await?;
            made = start.branch.clone();
            let branch = made.clone().expect("a cut branch");
            let place = match step {
                Some(x) => format!(
                    "step {at} of {} (\"{}\")",
                    steps.len(),
                    step_words(x, 80)
                ),
                None => "its end".to_string(),
            };
            let mut note = user_note.clone();
            if how == "brief" {
                // a fresh run: the brief rides in the note, which the usual
                // framing wraps
                let mut whole = original.clone();
                whole.steps = steps.clone();
                let brief = handoff_brief(
                    &whole,
                    step,
                    &HandoffInfo {
                        repo_name: Some(repo.name.clone()),
                    },
                );
                let words = if user_note.is_empty() {
                    "Go on from where that run was forked, in this worktree."
                } else {
                    &user_note
                };
                note = format!("{brief}\n\n{words}");
            } else {
                let head = if how == "cut" {
                    format!(
                        "This run is a fork of the session so far, taken at {place}: the record ends there, and nothing after it happened in this run."
                    )
                } else if step.is_some() {
                    format!(
                        "This run is a fork of the session so far, taken at {place}: go on from that point and disregard everything after it, which belongs to the original run."
                    )
                } else {
                    "This run is a fork of the session so far, taken at its end.".to_string()
                };
                let tree = "It works in a fresh worktree now, cut from the commit the original run started at: none of the files the original changed are changed here, so redo what still matters before building on it.";
                let last = if user_note.is_empty() {
                    "Go on from there.".to_string()
                } else {
                    format!("Note from the user:\n{user_note}")
                };
                let line = branch_line(
                    &branch.name,
                    &branch.dir,
                    &branch.target,
                    branch.work.as_deref(),
                );
                start.message = Some([head.as_str(), tree, &line, &last].join("\n\n"));
            }
            if let Some((cut_id, lines)) = &cut {
                let home = s
                    .runs
                    .claude_home
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let file = place_cut(&branch.dir, cut_id, lines, &home)
                    .await
                    .map_err(|e| StartError::Http(400, e.to_string()))?;
                copy = Some(file);
            }
            let mut extras = StartExtras {
                fork_of: Some(RunFork {
                    run: id.to_string(),
                    step: step.map(|x| x.id.clone()),
                    at: at as i64,
                    how: how.to_string(),
                }),
                ..Default::default()
            };
            if let Some(file) = copy.clone() {
                extras.cleanup = Some(Box::new(move || {
                    Box::pin(async move {
                        let _ = remove_cut(&file).await;
                    })
                }));
            }
            let mut agent = agent.clone();
            if let Some(l) = &fork_loadout {
                let (planned, files) = crate::runstart::with_loadout(
                    s, &repo, &l.name, Some(l), &routed, extras, false, None,
                )
                .await?;
                let (given, hold) = files.take();
                extras = given;
                held = Some(hold);
                agent = planned;
            }
            extras.who = Some(who.clone());
            if let Some(session) = resume.clone() {
                start.resume = Some(session);
                start.fork = true;
            }
            let spec = action_spec(action).expect("a run action");
            let mut args = StartArgs::new(repo.clone(), action, spec, &note, agent);
            args.by = by.clone();
            args.branch = Some(start);
            args.extras = extras;
            let run = s
                .runs
                .runner
                .start(args)
                .map_err(|e| crate::branches::from_run_error(e, true))?;
            // the hooks hear the start's change before the answer, as the
            // TypeScript calls them inside the start
            s.branches.queue().drained().await;
            Ok(run)
        }
        .await;
        match result {
            Ok(run) => Ok(run),
            Err(err) => {
                if let Some(hold) = &held {
                    hold.release(s);
                }
                let message = err.message();
                s.branches.work.close(
                    &item_id,
                    "dropped",
                    &format!("the fork did not start: {message}"),
                    "canopy",
                );
                if let Some(file) = &copy {
                    let _ = remove_cut(file).await;
                }
                if let Some(br) = &made {
                    let _ = canopy_core::worktree::remove_run_tree(
                        &repo.path,
                        &br.dir,
                        Some(&br.name),
                        None,
                    )
                    .await;
                }
                Err(match err {
                    // a refusal before the branch was cut keeps its own status
                    e @ StartError::Http(..) if made.is_none() => e,
                    e @ (StartError::SlotsFull(_)
                    | StartError::CapacityHeld { .. }
                    | StartError::NotPorted(_)) => e,
                    StartError::Http(503, m) => StartError::Http(503, m),
                    other => StartError::Http(400, other.message()),
                })
            }
        }
    })
    .await
}
