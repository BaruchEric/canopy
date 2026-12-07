//! canopy's own pieces as health checks (`addCanopyChecks` and the checks
//! src/server/index.ts adds where each piece starts), the repos' checks
//! beside them (`repohealth.rs`), and the routes: `GET /api/health`, `POST
//! /api/health/heal` and `/api/repos/health`.
//!
//! Each check keeps the Bun server's id, label and heal mode and says what
//! canopy-server's own piece, or its stand-in, says:
//! - `canopy:worktrees` probes the listing `GET /api/worktrees` gives
//!   (`worktreesProbe`), every minute; its prune is a heal this port does
//!   not run.
//! - `canopy:tailchan`, `canopy:registry` and `canopy:asks` are off with no
//!   broker; `canopy:stages` is off with no stage runner.
//! - `canopy:ranger` follows the native supervisor. Its heal restarts the ranger.
//! - `canopy:gone` is ok at the start and, after each rescan, down while a
//!   card is left for a local checkout that is gone.
//! - `canopy:prs` is ok at start and updated after each PR poll tick.
//! - `canopy:push` is off while no browser has turned push on.
//! - `canopy:library-sync` is off while `librarySync` is.
//! - `canopy:callers` reads the gate's mode and refusals every 30 seconds.
//! - `canopy:tmux` runs `list-sessions` on canopy's tmux server every 30
//!   seconds, and counts the shells the server holds when it is gone.
//! - `canopy:watch:<source>`, one per local source: the Bun server watches
//!   each with `fs.watch`; canopy-server's stand-in is its 30-second rescan,
//!   so the check is ok while the source's last scan read it, and its auto
//!   heal is a rescan.
//! - `canopy:flows` reads the flows lock the way the Bun server's probe
//!   does: ok as its keeper, else down naming the pid that keeps it or is
//!   gone. main passes the lock as the server holds it
//!   (`SelfDeps::flows_lock`); without that, the lock this server took, else
//!   the lock file as it stood at the start, stands in. The button takes
//!   the lock once its keeper is gone and with it the flows records, whose
//!   mid-step flows run again (`AppState::keep_flows`), as there.
//! - `canopy:activity` (3 seconds in, then after each remote refresh),
//!   `canopy:remote` (every five minutes) and `canopy:keep` (every minute)
//!   appear with their first pass. The activity loop reports after fetching
//!   owned remotes, syncing peers and updating pull request counts.
//!
//! `GET /api/health` and the heal answer 501, naming why, where a check
//! would say something canopy-server cannot know (`unknown_why`): a broker
//! set, the Library's sync on, a browser subscribed to push or a push key that will
//! not read, a trigger rule's poll that could not run here (each rule is a
//! check of its own, `canopy:triggers:<name>`, from `triggerwork.rs`;
//! ok until its first poll, which needs gh or Forgejo), a source on
//! another host or forge, anything
//! held in the worktrees (`GET /api/worktrees`'s own condition), a PR watch
//! when this server does not keep it (`!prs.keeps()` or `prs.unsure()`), a local source that
//! does not scan.

use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::{Json, Router};
use canopy_auth::CallersMode;
use canopy_core::exec::{ExecOptions, exec};
use canopy_core::health::{HealMode, HealthCheck, HealthScope, ProbeResult};
use canopy_core::pathx::join;
use canopy_core::ranger::normalize_ranger;
use canopy_core::scan::is_seed_path;
use canopy_core::store::flag;
use canopy_core::tmux::no_server;
use canopy_core::types::{Repo, SourcePlace};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::Duration;

use crate::app::AppState;
use crate::health::{CheckDef, GaveUpFn, Heal, HealthHub, HubDeps, ProbeFn, ranger_result};
use crate::healthstore::HealthRecords;
use crate::repohealth::{ProbeDeps, RepoHealth, RepoHealthDeps, run_here};
use crate::routes::not_ported;

const GONE_CHECK: &str = "canopy:gone";
pub(crate) const PRS_CHECK: &str = "canopy:prs";
const PUSH_CHECK: &str = "canopy:push";
const LIBRARY_SYNC_CHECK: &str = "canopy:library-sync";
const CALLERS_CHECK: &str = "canopy:callers";
/// between keep passes (`KEEP_EVERY` in core/keep.ts)
const KEEP_EVERY: Duration = Duration::from_secs(60);

/// The flows lock as its holder keeps it (`flowsLock` in index.ts): this
/// server its keeper, or the pid of the canopy that holds it (0 for none).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlowsLockView {
    pub owner: bool,
    pub holder: u32,
}

pub type FlowsLockFn = Arc<dyn Fn() -> FlowsLockView + Send + Sync>;

/// What canopy's checks read beyond the app's state.
pub struct SelfDeps {
    /// the gate's mode and how many calls it refused
    pub callers: Arc<dyn Fn() -> (CallersMode, u64) + Send + Sync>,
    /// the flows lock as the triggers port holds it; None reads the lock
    /// file as it stood at the start
    pub flows_lock: Option<FlowsLockFn>,
}

/// The health hub with canopy's checks and the repos' on it.
pub struct HealthServer {
    pub hub: Arc<HealthHub>,
    pub repos: Arc<RepoHealth>,
}

/// whether a pid is a live process, as far as this user can tell
fn pid_alive(pid: u32) -> bool {
    let Some(p) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    else {
        return false;
    };
    match rustix::process::test_kill_process(p) {
        Ok(()) => true,
        Err(e) => e == rustix::io::Errno::PERM,
    }
}

/// The lock file as a Bun server starting here would find it: held by a
/// live canopy other than this one, or free for this one to take.
pub fn lock_at_start(config_dir: &str) -> FlowsLockView {
    let text = std::fs::read_to_string(join(config_dir, "flows/owner.lock")).unwrap_or_default();
    let pid = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| v.get("pid").and_then(Value::as_u64))
        .and_then(|p| u32::try_from(p).ok());
    match pid {
        Some(p) if p != std::process::id() && pid_alive(p) => FlowsLockView {
            owner: false,
            holder: p,
        },
        _ => FlowsLockView {
            owner: true,
            holder: 0,
        },
    }
}

/// the flows check's probe, in the Bun server's words
fn flows_result(lock: FlowsLockView) -> ProbeResult {
    if lock.owner {
        return ProbeResult::Ok { detail: None };
    }
    let why = match lock.holder {
        0 => "the flows lock could not be taken; flows started here are not kept across a restart"
            .to_string(),
        h if pid_alive(h) => {
            format!(
                "canopy pid {h} keeps the flows; flows started here are not kept across a restart"
            )
        }
        h => format!("the canopy that kept the flows (pid {h}) is gone; take them over here"),
    };
    ProbeResult::Down { why, detail: None }
}

/// a card for a local checkout that is no longer on disk (`goneRepo`)
fn gone_repo(r: &Repo) -> bool {
    r.error.is_some()
        && r.host.is_none()
        && r.forge.is_none()
        && !Path::new(&join(&r.path, ".git")).exists()
}

fn config_raw(s: &AppState) -> Option<Value> {
    (s.config)().ok().map(|c| c.raw)
}

/// Why canopy's list would not be the Bun server's here, or None.
pub async fn unknown_why(s: &AppState) -> Option<String> {
    let Some(_raw) = config_raw(s) else {
        return Some("the config could not be read".into());
    };
    let dir = s.config_dir.clone();
    let why = if s
        .health
        .get()
        .is_some_and(|h| crate::triggerwork::unported_report(&h.hub))
    {
        "the trigger rules' issue polls are not in the Rust port yet"
    } else if s.landing.unsure()
        || s.prs.unsure()
        || (!s.prs.keeps() && !crate::work_reads::pr_watch_idle(&dir, s.landing.keeping()))
    {
        "the PR watch is not in the Rust port yet"
    } else {
        return None;
    };
    Some(why.into())
}

fn probe(
    f: impl Fn() -> futures_util::future::BoxFuture<'static, Result<ProbeResult, String>>
    + Send
    + Sync
    + 'static,
) -> ProbeFn {
    Arc::new(f)
}

/// `chan.onHealthGaveUp`: a check that gave up healing DMs the human,
/// whatever the notify switch says, since someone has to look. Best effort:
/// tailchan may be the piece that is down, and the check shows Waiting
/// either way.
fn gave_up_dm(weak: Weak<AppState>) -> GaveUpFn {
    Arc::new(move |check: &HealthCheck| {
        let Some(s) = weak.upgrade() else {
            return;
        };
        let check = check.clone();
        tokio::spawn(async move {
            let name = match &check.scope {
                HealthScope::Repo { repo_id } => s
                    .result
                    .read()
                    .await
                    .repos
                    .iter()
                    .find(|r| &r.id == repo_id)
                    .map(|r| r.name.clone()),
                HealthScope::Canopy => None,
            };
            s.broker
                .notify_human(gave_up_text(&check, name.as_deref()), s.events.clone());
        });
    })
}

/// The DM's words: a repo's check is named after its repo (its id when the
/// scan no longer lists it), and the reason is the check's why, else its state.
pub(crate) fn gave_up_text(check: &HealthCheck, repo_name: Option<&str>) -> String {
    let what = match &check.scope {
        HealthScope::Repo { repo_id } => {
            format!("{}: {}", repo_name.unwrap_or(repo_id), check.label)
        }
        HealthScope::Canopy => check.label.clone(),
    };
    let why = check
        .why
        .clone()
        .unwrap_or_else(|| check.state.word().to_string());
    format!("{what} keeps failing ({why}); canopy stopped healing it")
}

/// The hub, canopy's checks and the repos' checks, started on the app's
/// state; the passes and the syncs run until the process ends.
pub fn start(state: &Arc<AppState>, deps: SelfDeps) -> Arc<HealthServer> {
    let records = Arc::new(HealthRecords::in_config(&state.config_dir));
    let weak = Arc::downgrade(state);
    let hub = HealthHub::new(HubDeps {
        on_gave_up: Some(gave_up_dm(weak.clone())),
        ..HubDeps::new(state.events.clone(), Some(records))
    });
    let repos_of = {
        let weak = weak.clone();
        Arc::new(move || {
            let weak = weak.clone();
            let f: futures_util::future::BoxFuture<'static, Vec<Repo>> = Box::pin(async move {
                match weak.upgrade() {
                    Some(s) => s.result.read().await.repos.clone(),
                    None => vec![],
                }
            });
            f
        })
    };
    let root = state.root.clone();
    let config = {
        let weak = weak.clone();
        Arc::new(move || match weak.upgrade() {
            Some(s) => (s.config)().map(|c| c.raw),
            None => Err("the server is gone".into()),
        })
    };
    let repos = RepoHealth::new(RepoHealthDeps {
        hub: hub.clone(),
        probes: ProbeDeps {
            task_status: Some(Arc::new({
                let weak = weak.clone();
                move |repo, name| {
                    let weak = weak.clone();
                    Box::pin(async move {
                        let s = weak.upgrade().ok_or("the server is gone")?;
                        let mut tasks = s.tasks.lock().await;
                        if s.gates.tmux {
                            tasks.start().await;
                        }
                        let result = tasks.tasks_of(&repo, false, &s.repo_owner()).await;
                        Ok(result
                            .tasks
                            .iter()
                            .find(|t| t["name"] == name)
                            .and_then(|t| {
                                Some((t["status"].as_str()?.to_owned(), t["exitCode"].as_f64()))
                            }))
                    })
                }
            })),
            restart_task: Some(Arc::new({
                let weak = weak.clone();
                move |repo, name| {
                    let weak = weak.clone();
                    Box::pin(async move {
                        let s = weak.upgrade().ok_or("the server is gone")?;
                        if !s.gates.tmux {
                            return Err("tasks need tmux on this backend".into());
                        }
                        let mut tasks = s.tasks.lock().await;
                        tasks.start().await;
                        let result = tasks
                            .restart_for_health(&repo, &name, &s.repo_owner())
                            .await
                            .map_err(|error| error.message)?;
                        tasks.tell(&s, &repo, &result);
                        Ok(())
                    })
                }
            })),
            run: run_here(),
        },
        repos: repos_of,
        own: state.repo_owner(),
        seed: Arc::new(move |r: &Repo| is_seed_path(&root, &r.path)),
        config,
        read_file: None,
        config_dir: Some(state.config_dir.clone()),
    });
    repos.every(Duration::from_secs(60));
    add_canopy_checks(state, &hub, deps);
    let server = Arc::new(HealthServer { hub, repos });
    follow_scans(state, &server);
    passes(state, &server.hub);
    let first = server.repos.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(1)).await;
        first.sync().await;
    });
    server
}

fn add_canopy_checks(state: &Arc<AppState>, hub: &Arc<HealthHub>, deps: SelfDeps) {
    let canopy = HealthScope::Canopy;
    let weak = Arc::downgrade(state);
    let raw = config_raw(state).unwrap_or(Value::Null);

    // the listing GET /api/worktrees gives, as the warm pool's probe reads it
    let w = weak.clone();
    let w_heal = weak.clone();
    hub.add(CheckDef {
        every: Some(Duration::from_secs(60)),
        probe: Some(probe(move || {
            let w = w.clone();
            Box::pin(async move {
                let s = w.upgrade().ok_or("the server is gone")?;
                s.warm.probe().await
            })
        })),
        do_heal: Some(Heal::Run(Arc::new(move || {
            let w = w_heal.clone();
            Box::pin(async move {
                let s = w.upgrade().ok_or("the server is gone")?;
                s.warm.prune(None).await.map(|_| ())
            })
        }))),
        ..CheckDef::fed(
            "canopy:worktrees",
            "worktrees",
            canopy.clone(),
            HealMode::Button,
        )
    });

    for (id, label) in [
        ("canopy:tailchan", "tailchan stream"),
        ("canopy:registry", "agent registry stream"),
        ("canopy:asks", "asks stream"),
    ] {
        hub.add(CheckDef::fed(id, label, canopy.clone(), HealMode::SelfHeal));
        if !state.gates.chan {
            hub.report(id, ProbeResult::off());
        }
    }

    let ranger = weak.clone();
    hub.add(CheckDef {
        do_heal: Some(Heal::Run(Arc::new(move || {
            let ranger = ranger.clone();
            Box::pin(async move {
                let s = ranger.upgrade().ok_or("the server is gone")?;
                let mut supervisor = s.ranger.supervisor.lock().await;
                if supervisor.settings["on"] != true {
                    return Err("the ranger is off; turn it on first".into());
                }
                supervisor
                    .launch(&s, crate::ranger::supervisor::Launch::Restart)
                    .await?;
                drop(supervisor);
                s.ranger.changed.notify_one();
                crate::settings_reads::tell_ranger(&s).await;
                Ok(())
            })
        }))),
        ..CheckDef::fed(
            "canopy:ranger",
            "the ranger",
            canopy.clone(),
            HealMode::SelfHeal,
        )
    });
    // the hub's info before its start, then what its start finds
    hub.report("canopy:ranger", ProbeResult::off());
    if !state.gates.tmux {
        let on = normalize_ranger(raw.get("ranger"))["on"] == Value::Bool(true);
        let hub = hub.clone();
        tokio::spawn(async move {
            hub.report(
                "canopy:ranger",
                ranger_result(on, if on { "no-tmux" } else { "off" }, None),
            );
        });
    }

    hub.add(CheckDef::fed(
        GONE_CHECK,
        "cards for checkouts that are gone",
        canopy.clone(),
        HealMode::SelfHeal,
    ));
    hub.report(GONE_CHECK, ProbeResult::Ok { detail: None });
    // reported by the PR loop after each read; ok until it reads one
    hub.add(CheckDef::fed(
        PRS_CHECK,
        "PR watch (gh)",
        canopy.clone(),
        HealMode::SelfHeal,
    ));
    hub.report(PRS_CHECK, ProbeResult::Ok { detail: None });
    hub.add(CheckDef::fed(
        PUSH_CHECK,
        "web push",
        canopy.clone(),
        HealMode::None,
    ));
    hub.report(PUSH_CHECK, state.push.probe());
    hub.add(CheckDef::fed(
        LIBRARY_SYNC_CHECK,
        "Library sync",
        canopy.clone(),
        HealMode::SelfHeal,
    ));
    hub.report(
        LIBRARY_SYNC_CHECK,
        ProbeResult::off_why("librarySync is off"),
    );

    // ok in both modes, the count in words
    let callers = deps.callers.clone();
    hub.add(CheckDef {
        every: Some(Duration::from_secs(30)),
        probe: Some(probe(move || {
            let (mode, count) = callers();
            Box::pin(async move {
                if mode == CallersMode::Off {
                    return Ok(ProbeResult::off_why(
                        "CANOPY_CALLERS=off: no caller is checked",
                    ));
                }
                let n = format!("{count} {}", if count == 1 { "call" } else { "calls" });
                let detail = if mode == CallersMode::Log {
                    format!("log mode: {n} would be refused under enforce; GET /api/auth lists the latest")
                } else {
                    format!("enforce mode: {n} refused")
                };
                Ok(ProbeResult::Ok {
                    detail: Some(detail),
                })
            })
        })),
        ..CheckDef::fed(CALLERS_CHECK, "caller check", canopy.clone(), HealMode::None)
    });

    let w = weak.clone();
    hub.add(CheckDef {
        every: Some(Duration::from_secs(30)),
        timeout: Some(Duration::from_secs(5)),
        probe: Some(probe(move || {
            let w = w.clone();
            Box::pin(async move {
                let s = w.upgrade().ok_or("the server is gone")?;
                let terms = s.shells.get().cloned();
                let Some(base) = terms.as_ref().and_then(|t| t.tmux_base()) else {
                    return Ok(ProbeResult::off());
                };
                let mut argv = base.clone();
                argv.push("list-sessions".into());
                let r = exec(
                    &argv,
                    &ExecOptions {
                        timeout_ms: Some(5_000),
                        ..ExecOptions::default()
                    },
                )
                .await;
                if r.code == 0 {
                    return Ok(ProbeResult::Ok { detail: None });
                }
                if !no_server(&r.stderr) {
                    let first = r.stderr.trim().split('\n').next().unwrap_or("").to_string();
                    let why = if first.is_empty() {
                        "tmux could not list its sessions".to_string()
                    } else {
                        first
                    };
                    return Ok(ProbeResult::Down { why, detail: None });
                }
                // no server is how a machine with no shells yet looks; with
                // shells on record it is the server gone
                let held = terms.map_or(0, |t| t.held());
                Ok(if held > 0 {
                    let was = if held == 1 {
                        "shell was"
                    } else {
                        "shells were"
                    };
                    ProbeResult::Down {
                        why: format!("the tmux server is gone; {held} {was} on it"),
                        detail: None,
                    }
                } else {
                    ProbeResult::Ok {
                        detail: Some("starts with the first shell".into()),
                    }
                })
            })
        })),
        ..CheckDef::fed(
            "canopy:tmux",
            "shells server (tmux)",
            canopy.clone(),
            HealMode::None,
        )
    });

    // the flows lock, as the server holds it now, else as it stood at the start
    let lock: FlowsLockFn = match deps.flows_lock {
        Some(f) => f,
        None => {
            let at_start = lock_at_start(&state.config_dir);
            let w = Arc::downgrade(state);
            Arc::new(move || {
                let held = w.upgrade().is_some_and(|s| {
                    s.flows_lock
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .is_some()
                });
                if held {
                    FlowsLockView {
                        owner: true,
                        holder: 0,
                    }
                } else {
                    at_start
                }
            })
        }
    };
    // the button takes the lock and the records the gone keeper left, and
    // reruns its flows that were mid-step, as index.ts's adoptFlows does
    let taker = Arc::downgrade(state);
    let take: crate::health::HealFn = Arc::new(move || {
        let w = taker.clone();
        Box::pin(async move {
            let Some(s) = w.upgrade() else {
                return Err("it could not be taken".to_string());
            };
            let held = s
                .flows_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_some();
            if held || s.keep_flows().await {
                return Ok(());
            }
            let now = lock_at_start(&s.config_dir);
            Err(if now.holder != 0 {
                format!("canopy pid {} still holds it", now.holder)
            } else {
                "it could not be taken".to_string()
            })
        })
    });
    hub.add(CheckDef {
        every: Some(Duration::from_secs(60)),
        probe: Some(probe(move || {
            let r = flows_result(lock());
            Box::pin(async move { Ok(r) })
        })),
        do_heal: Some(Heal::Run(take)),
        ..CheckDef::fed(
            "canopy:flows",
            "flows records",
            canopy.clone(),
            HealMode::Button,
        )
    });

    // the stage runner redials on its own watch; health only reports it
    state.stages.register_health(hub);
    // and so does the coordinator's runner, for `canopy:coord-login`
    state.coordinator.register_health(hub);
}

/// `watchCheck()`'s stand-in: a local source as a check, ok while its last
/// scan read it, healed by a rescan.
fn watch_def(state: &Weak<AppState>, id: &str, label: &str) -> CheckDef {
    let (w, h) = (state.clone(), state.clone());
    let source = id.to_string();
    CheckDef {
        every: Some(Duration::from_secs(30)),
        probe: Some(probe(move || {
            let (w, source) = (w.clone(), source.clone());
            Box::pin(async move {
                let s = w.upgrade().ok_or("the server is gone")?;
                let t = s.result.read().await;
                let error = t
                    .sources
                    .iter()
                    .find(|x| x.source.id == source)
                    .and_then(|x| x.error.clone());
                Ok(match error {
                    None => ProbeResult::Ok { detail: None },
                    Some(why) => ProbeResult::Down { why, detail: None },
                })
            })
        })),
        do_heal: Some(Heal::Run(Arc::new(move || {
            let h = h.clone();
            Box::pin(async move {
                let s = h.upgrade().ok_or("the server is gone")?;
                s.rescan().await
            })
        }))),
        ..CheckDef::fed(
            &format!("canopy:watch:{id}"),
            &format!("watching {label}"),
            HealthScope::Canopy,
            HealMode::Auto,
        )
    }
}

/// The local sources' watch checks in step with the scan.
async fn sync_watches(state: &Arc<AppState>, hub: &Arc<HealthHub>) {
    let weak = Arc::downgrade(state);
    let local: Vec<(String, String)> = state
        .result
        .read()
        .await
        .sources
        .iter()
        .filter(|x| matches!(x.source.place, SourcePlace::Local { .. }))
        .map(|x| (x.source.id.clone(), x.source.label.clone()))
        .collect();
    for (id, label) in &local {
        if !hub.has(&format!("canopy:watch:{id}")) {
            hub.add(watch_def(&weak, id, label));
        }
    }
    for id in hub.ids("canopy:watch:") {
        let source = &id["canopy:watch:".len()..];
        if !local.iter().any(|(x, _)| x == source) {
            hub.remove(&id);
        }
    }
}

/// after a rescan: ok once no card is left for a checkout that is gone
async fn report_gone(state: &Arc<AppState>, hub: &Arc<HealthHub>) {
    let left: Vec<String> = state
        .result
        .read()
        .await
        .repos
        .iter()
        .filter(|r| gone_repo(r))
        .map(|r| r.id.clone())
        .collect();
    hub.report(
        GONE_CHECK,
        if left.is_empty() {
            ProbeResult::Ok { detail: None }
        } else {
            ProbeResult::Down {
                why: format!("still on the tree after a rescan: {}", left.join(", ")),
                detail: None,
            }
        },
    );
}

/// Each scan frame: the watch checks, the gone check, and a repo sync a
/// second later, as `syncRepoHealthSoon` waits.
fn follow_scans(state: &Arc<AppState>, server: &Arc<HealthServer>) {
    let weak = Arc::downgrade(state);
    let (hub, repos) = (server.hub.clone(), server.repos.clone());
    let mut rx = state.events.subscribe();
    let first = state.clone();
    let first_hub = hub.clone();
    tokio::spawn(async move { sync_watches(&first, &first_hub).await });
    tokio::spawn(async move {
        loop {
            let frame = match rx.recv().await {
                Ok(f) => f,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => return,
            };
            if !frame.starts_with(r#"{"type":"scan""#) {
                continue;
            }
            let Some(s) = weak.upgrade() else {
                return;
            };
            sync_watches(&s, &hub).await;
            report_gone(&s, &hub).await;
            let repos = repos.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(1)).await;
                repos.sync().await;
            });
        }
    });
}

/// `passReport()`: a timed pass's check appears with its first pass.
pub(crate) fn pass_report(hub: &HealthHub, id: &str, label: &str, r: ProbeResult) {
    if !hub.has(id) {
        hub.add(CheckDef::fed(
            id,
            label,
            HealthScope::Canopy,
            HealMode::SelfHeal,
        ));
    }
    hub.report(id, r);
}

/// Remote source and shell-keeping timers. The activity loop in lib.rs reports
/// directly from the fetch, peer and pull-request pass.
fn passes(state: &Arc<AppState>, hub: &Arc<HealthHub>) {
    let weak = Arc::downgrade(state);
    let (w, h) = (weak, hub.clone());
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(KEEP_EVERY).await;
            let Some(s) = w.upgrade() else {
                return;
            };
            // the shells' own pass (`terms/keeping.rs`), which snapshots
            // what they hold and reports itself; a server with no shell
            // routes has nothing to snapshot
            if let Some(shells) = s.shells.get() {
                shells.keep_pass(&s).await;
                continue;
            }
            let raw = config_raw(&s).unwrap_or(Value::Null);
            let r = if flag(&raw, "keepShells", false) {
                ProbeResult::Ok { detail: None }
            } else {
                ProbeResult::off()
            };
            pass_report(&h, "canopy:keep", "kept shells", r);
        }
    });
}

fn query_map(q: Option<&str>) -> HashMap<String, String> {
    form_urlencoded::parse(q.unwrap_or("").as_bytes())
        .into_owned()
        .collect()
}

fn refuse(status: StatusCode, error: &str) -> Response {
    (status, Json(json!({ "error": error }))).into_response()
}

/// 501 naming why, or the server when its list is the Bun server's
async fn known(
    s: &AppState,
    method: &Method,
    uri: &Uri,
) -> Result<Arc<HealthServer>, Box<Response>> {
    let Some(server) = s.health.get().cloned() else {
        return Err(Box::new(not_ported(method.clone(), uri.clone()).await));
    };
    if let Some(why) = unknown_why(s).await {
        let words = format!("{method} {} is not in the Rust port yet: {why}", uri.path());
        return Err(Box::new(refuse(StatusCode::NOT_IMPLEMENTED, &words)));
    }
    Ok(server)
}

async fn health(State(s): State<Arc<AppState>>, method: Method, uri: Uri) -> Response {
    if method != Method::GET {
        return not_ported(method, uri).await;
    }
    match known(&s, &method, &uri).await {
        Ok(server) => Json(json!({ "checks": server.hub.list() })).into_response(),
        Err(r) => *r,
    }
}

async fn heal(
    State(s): State<Arc<AppState>>,
    method: Method,
    uri: Uri,
    RawQuery(q): RawQuery,
) -> Response {
    if method != Method::POST {
        return not_ported(method, uri).await;
    }
    let id = query_map(q.as_deref())
        .get("id")
        .cloned()
        .unwrap_or_default();
    // A registered check owns its heal, including any per-check refusal.
    // Completeness of the full list only matters for an absent check.
    let server = match s.health.get() {
        Some(server) if server.hub.has(&id) => server.clone(),
        _ => match known(&s, &method, &uri).await {
            Ok(server) => server,
            Err(response) => return *response,
        },
    };
    match server.hub.heal(&id).await {
        Ok(check) => Json(check).into_response(),
        Err(e) => refuse(
            StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            &e.message,
        ),
    }
}

async fn repo_health(
    State(s): State<Arc<AppState>>,
    method: Method,
    uri: Uri,
    RawQuery(q): RawQuery,
    body: Bytes,
) -> Response {
    let Some(server) = s.health.get().cloned() else {
        return not_ported(method, uri).await;
    };
    let query = query_map(q.as_deref());
    let id = query.get("id").cloned().unwrap_or_default();
    let repo = s
        .result
        .read()
        .await
        .repos
        .iter()
        .find(|r| r.id == id)
        .cloned();
    match server
        .repos
        .handle(method.as_str(), &query, &body, repo)
        .await
    {
        // JSON.stringify's numbers: an every of 1e20 seconds is written out
        Some((status, v)) => (
            status,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            canopy_core::jsjson::stringify_compact(&v),
        )
            .into_response(),
        None => not_ported(method, uri).await,
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/health", any(health))
        .route("/api/health/heal", any(heal))
        .route("/api/repos/health", any(repo_health))
}

#[cfg(test)]
mod tests;
