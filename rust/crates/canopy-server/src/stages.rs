//! The stage runner's live wiring in `canopy-server` (the stage half of
//! `src/server/index.ts`): holds the `StageClient` when `CANOPY_STAGE_SOCKET`
//! is set, watches its `hello` ticks, tracks whether any stage workflow runs
//! `claude`, reports `canopy:stages` and `canopy:stage-login` to `HealthHub`,
//! broadcasts `{ type: "stages", stages }` on SSE when state changes, routes
//! seed git calls through `seed_git_through` and seed busy checks through
//! `set_seed_busy`, and runs stage step checks through `run_check_stage` +
//! `hold_quiet`. The watch pumps the incubator's queue (`keeper.rs`) as the
//! Bun server's does: when the runner comes back or goes away, when a hello
//! resumes a parked flow or the fence flips, and after the stage routing is
//! read again. The `stages` frame carries the reason queued sprouts wait.

use canopy_core::check::run_check_stage;
use canopy_core::exec::AbortSignal;
#[cfg(not(test))]
use canopy_core::exec::set_seed_git;
use canopy_core::flow::CheckResult;
use canopy_core::health::ProbeResult;
use canopy_core::pathx::join;
use canopy_core::runner::{QUIET_WAIT, StageExec};
use canopy_core::scan::{SEEDS_DIR, is_seed_path};
use canopy_core::seedgit::{SeedStages, seed_busy_for, seed_roots_now};
#[cfg(not(test))]
use canopy_core::seedgit::{set_seed_busy, set_seed_roots};
// One test process holds many servers at once, so a test's server adds its
// seeds dir and its hooks to the others' where a real server sets its own
// (`keeper_testkit.rs`).
#[cfg(test)]
use crate::keeper::testkit::{set_seed_busy, set_seed_git, set_seed_roots};
use canopy_core::sprout::STAGE_WORKFLOWS;
use canopy_core::stageclient::{
    FenceNow, QuietHold, StageClient, WatchStop, hold_quiet, seed_git_through,
};
use canopy_core::stagewire::{
    Fenced, LoginSite, STAGE_AWAY, STAGES_LOGIN, login_refusal, login_word, probe_refusal,
    probe_word,
};
use canopy_core::workflows::{bundled_dir, find_workflow, load_workflows};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::app::AppState;
use crate::health::HealthHub;

/// How long after start a stage runner that has never answered reads down.
pub const STAGE_GRACE_MS: u64 = 60_000;
/// Default poll interval for stage runner `hello` watch.
pub const STAGE_EVERY_MS: u64 = 15_000;

pub const STAGE_NEVER: &str = "the stage runner has not answered since canopy started: check that the stages container is up (docker compose ps, docker compose logs stages)";
pub const NO_HARNESS: &str = "the stage runner answers but can start neither claude nor codex: both must be installed on its PATH, outside the stage root, where the stage user cannot change them";
pub const STAGE_OFF_WHY: &str =
    "stages need the stage runner (CANOPY_STAGE_SOCKET), or CANOPY_INCUBATOR_UNISOLATED=1";
pub const STAGE_NO_FENCE: &str =
    "the stage runner says nothing of its fence: update the stages image";

pub struct StageRuntime {
    client: Option<Arc<StageClient>>,
    unisolated: bool,
    stopped: AtomicBool,
    /// True until read: claude is the default harness.
    claude_stages: AtomicBool,
    /// Seeds with a stage check running, by seed path.
    seed_checks: Mutex<HashMap<String, usize>>,
    /// Active quiet holds from stage checks, cancelled on stop.
    check_holds: Mutex<Vec<(u64, QuietHold)>>,
    next_hold: AtomicU64,
    /// Last serialized `/api/incubator/stages` payload broadcast on SSE.
    told_stages: Mutex<Option<String>>,
    /// Stop handle for `client.watch`.
    watch_stop: Mutex<Option<WatchStop>>,
    /// Grace timer task handle.
    grace_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Seeds whose status read was put off and is asked again, by repo id.
    held: Mutex<std::collections::HashSet<String>>,
    /// A test's wait for a check's seed to go quiet, in ms (`quietWait` in
    /// the Bun server's options); 0 leaves `QUIET_WAIT`.
    #[cfg(test)]
    quiet_wait: AtomicU64,
}

/// How often a status read put off by a held seed asks again (`SEED_RETRY`
/// in `src/server/index.ts`).
pub const SEED_RETRY_MS: u64 = 1_000;

/// `busySeed` in `src/server/index.ts`: a seed canopy runs no git in for
/// now (`seedgit.rs`).
pub fn busy_seed(repo: &canopy_core::types::Repo) -> bool {
    repo.host.as_deref().is_none_or(str::is_empty)
        && repo.forge.as_ref().is_none_or(Value::is_null)
        && canopy_core::seedgit::seed_busy(&repo.path)
}

impl StageRuntime {
    /// Reads `CANOPY_STAGE_SOCKET` and `CANOPY_INCUBATOR_UNISOLATED` from the
    /// process environment, matching `src/server/index.ts`.
    pub fn from_env() -> Arc<Self> {
        #[cfg(not(test))]
        let var = |name: &str| std::env::var(name);
        // a test's own settings stand over the machine's (`keeper_testkit.rs`)
        #[cfg(test)]
        let var = crate::keeper::testkit::env_var;
        let socket = var("CANOPY_STAGE_SOCKET").ok().filter(|v| !v.is_empty());
        let unisolated = var("CANOPY_INCUBATOR_UNISOLATED").as_deref() == Ok("1");
        Self::new(socket, unisolated)
    }

    pub fn new(socket: Option<String>, unisolated: bool) -> Arc<Self> {
        Arc::new(Self {
            client: socket.map(StageClient::new),
            unisolated,
            stopped: AtomicBool::new(false),
            claude_stages: AtomicBool::new(true),
            seed_checks: Mutex::new(HashMap::new()),
            check_holds: Mutex::new(Vec::new()),
            next_hold: AtomicU64::new(1),
            told_stages: Mutex::new(None),
            watch_stop: Mutex::new(None),
            grace_task: Mutex::new(None),
            held: Mutex::new(std::collections::HashSet::new()),
            #[cfg(test)]
            quiet_wait: AtomicU64::new(0),
        })
    }

    /// A test's wait for a check's seed to go quiet. The runner is asked
    /// once in that time, where the server's own wait asks every 100 ms:
    /// an ask late in the wait has only what is left of it to be answered
    /// in, which a loaded machine misses.
    #[cfg(test)]
    pub fn set_quiet_wait(&self, ms: u64) {
        self.quiet_wait.store(ms, Ordering::SeqCst);
    }

    /// How long a check's seed is asked after before it reads as busy, and
    /// how often: the server's own, or a test's.
    fn quiet_wait(&self) -> (u64, Option<u64>) {
        #[cfg(test)]
        if let ms @ 1.. = self.quiet_wait.load(Ordering::SeqCst) {
            return (ms, Some(ms));
        }
        (QUIET_WAIT, None)
    }

    pub fn has_runner(&self) -> bool {
        self.client.is_some()
    }

    /// `scheduleRefresh(state, id, SEED_RETRY)` for a seed held now: a busy
    /// seed, or one whose stage runner could not read it. Its card keeps
    /// its last status and is read again in a second, and each read that
    /// is held still asks again from inside. One wait a seed, as the Bun
    /// server keeps one timer a repo.
    pub fn read_later(self: &Arc<Self>, state: &AppState, id: &str) {
        if self.stopped.load(Ordering::SeqCst) {
            return;
        }
        let Some(server) = state.me.get().cloned() else {
            return;
        };
        let waits = self
            .held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string());
        if !waits {
            return;
        }
        let (me, id) = (self.clone(), id.to_string());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(SEED_RETRY_MS)).await;
            me.held
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            if let Some(s) = server.upgrade() {
                let _ = crate::runs::read_status(&s, &id, false).await;
            }
        });
    }

    /// `scanOne`'s fold of a scan in `src/server/index.ts`: a seed whose
    /// read the scan was refused keeps its card's last status and error,
    /// and is read again later. By the refusal, not by the seed being busy
    /// now: it may have gone quiet between the read and here.
    pub fn keep_held(
        self: &Arc<Self>,
        state: &AppState,
        last: &canopy_core::types::ScanResult,
        mut fresh: canopy_core::types::ScanResult,
    ) -> canopy_core::types::ScanResult {
        for r in fresh.repos.iter_mut() {
            if !canopy_core::seedgit::seed_held(r.error.as_deref()) {
                continue;
            }
            self.read_later(state, &r.id);
            if let Some(was) = last.repos.iter().find(|p| p.id == r.id) {
                r.status = was.status.clone();
                r.error = was.error.clone();
            }
        }
        fresh
    }

    #[cfg(test)]
    pub fn client(&self) -> Option<Arc<StageClient>> {
        self.client.clone()
    }

    /// Why an answering runner may not start a stage: its fence is not
    /// confirmed. None when the runner is not answering or its fence holds.
    pub fn unfenced_why(&self) -> Option<String> {
        let c = self.client.as_ref()?;
        c.harnesses_now()?;
        match c.fence_now() {
            Some(FenceNow {
                fenced: Fenced::True,
                ..
            }) => None,
            Some(FenceNow {
                reason: Some(reason),
                ..
            }) => Some(reason),
            _ => Some(STAGE_NO_FENCE.to_string()),
        }
    }

    /// Why an answering runner can start no stage at all: its hello lists no
    /// harness. None for one that lists any or is not answering.
    pub fn no_harness_why(&self) -> Option<String> {
        let c = self.client.as_ref()?;
        c.harnesses_now()
            .is_some_and(|h| h.is_empty())
            .then(|| NO_HARNESS.to_string())
    }

    /// Why a claude stage cannot run on the login the stages' runner speaks of.
    pub fn stage_login_why(&self) -> Option<String> {
        if !self.claude_stages.load(Ordering::SeqCst) {
            return None;
        }
        let c = self.client.as_ref()?;
        login_refusal(c.claude_now().as_ref(), STAGES_LOGIN)
            .or_else(|| probe_refusal(c.probe_now().as_ref(), STAGES_LOGIN))
    }

    /// `isolation()` in `src/server/index.ts`.
    pub fn isolation(&self) -> Option<String> {
        if let Some(c) = &self.client {
            if c.harnesses_now().is_some() {
                self.no_harness_why()
                    .or_else(|| self.unfenced_why())
                    .or_else(|| self.stage_login_why())
            } else {
                Some(STAGE_AWAY.to_string())
            }
        } else if self.unisolated {
            None
        } else {
            Some(STAGE_OFF_WHY.to_string())
        }
    }

    /// `stageFor()` in `src/server/index.ts`.
    pub fn stage_for(&self) -> StageExec {
        if let Some(c) = &self.client {
            if c.harnesses_now().is_some() && self.unfenced_why().is_none() {
                StageExec::Runner(c.clone())
            } else {
                StageExec::Away
            }
        } else if self.unisolated {
            StageExec::Unisolated
        } else {
            StageExec::Away
        }
    }

    /// `stageAway()` in `src/server/index.ts`.
    pub fn stage_away(&self) -> String {
        self.isolation().unwrap_or_else(|| STAGE_AWAY.to_string())
    }

    /// `stagesNow()` in `src/server/index.ts`: the JSON object for
    /// `GET /api/incubator/stages` and the `stages` SSE frame.
    pub fn stages_now(&self, not_keeping: Option<String>, waiting: Option<String>) -> Value {
        let isolated = self
            .client
            .as_ref()
            .is_some_and(|c| c.harnesses_now().is_some())
            && self.unfenced_why().is_none();
        let mode = if self.client.is_some() {
            "runner"
        } else if self.unisolated {
            "unisolated"
        } else {
            "off"
        };
        json!({
            "isolated": isolated,
            "mode": mode,
            "waiting": waiting,
            "unfenced": self.unfenced_why(),
            "login": self.stage_login_why(),
            "notKeeping": not_keeping,
        })
    }

    /// `reportLogin()` in `src/server/index.ts`: formats `ProbeResult` for
    /// `canopy:stage-login` (or `canopy:coord-login`).
    pub fn login_probe_result(client: &StageClient, site: LoginSite) -> ProbeResult {
        let login = client.claude_now();
        let probe = client.probe_now();
        let why =
            login_refusal(login.as_ref(), site).or_else(|| probe_refusal(probe.as_ref(), site));
        if let Some(why) = why {
            return ProbeResult::Down { why, detail: None };
        }
        let word = login_word(login.as_ref());
        let checked = probe_word(probe.as_ref());
        if let Some(word) = word {
            let detail = match checked {
                Some(c) => format!("{word}; {c}"),
                None => word,
            };
            ProbeResult::Ok {
                detail: Some(detail),
            }
        } else {
            ProbeResult::off_why("the runner does not say")
        }
    }

    /// Re-reads whether any stage workflow in `STAGE_WORKFLOWS` routes a step
    /// to `claude` (`readClaudeStages` in `src/server/index.ts`).
    pub fn refresh_claude_stages(&self, root: &str, config_dir: &str, raw_config: &Value) {
        let entries = load_workflows(&bundled_dir(), config_dir, None);
        let seed = join(&join(root, SEEDS_DIR), "a-seed");
        let agent = crate::flows::step_agent_for(raw_config, &seed);
        let any = STAGE_WORKFLOWS.iter().any(|name| {
            let Some(wf) = find_workflow(&entries, name) else {
                return false;
            };
            wf["steps"].as_array().is_some_and(|steps| {
                steps.iter().any(|step| {
                    step["body"].as_str().is_some_and(|body| !body.is_empty())
                        && agent(step["agent"].as_str(), name, "flow")
                            .is_ok_and(|settings| settings["harness"] == "claude")
                })
            })
        });
        self.claude_stages.store(any, Ordering::SeqCst);
    }

    /// Broadcasts `{ type: "stages", stages }` when what `stages_now` says changed.
    pub fn tell_stages(&self, state: &AppState, not_keeping: Option<String>) {
        let now = self.stages_now(not_keeping, state.inc_keeper.inc.waiting());
        let said = canopy_core::jsjson::stringify_compact(&now);
        let mut prev = self.told_stages.lock().unwrap_or_else(|e| e.into_inner());
        if prev.as_deref() == Some(said.as_str()) {
            return;
        }
        *prev = Some(said);
        drop(prev);
        let frame = json!({ "type": "stages", "stages": now }).to_string();
        let _ = state.events.send(frame);
    }

    /// After the initial scan, prime the runner before recovering flows.
    pub async fn first_hello(&self) {
        if let Some(client) = &self.client {
            client.hello(Some(10_000)).await;
        }
    }

    /// Installs the global seed-git hook (`set_seed_git`) and seed-roots
    /// (`set_seed_roots`) for an isolated backend, before the initial scan.
    pub fn install_git_hooks(self: &Arc<Self>, root: &str) {
        set_seed_roots(&[join(root, SEEDS_DIR)]);
        if self.client.is_none() {
            set_seed_git(None);
            return;
        }
        let me = self.clone();
        let me_why = self.clone();
        let root_owned = root.to_string();
        let hook = seed_git_through(
            Arc::new(move || {
                if me.stopped.load(Ordering::SeqCst) {
                    return None;
                }
                match me.stage_for() {
                    StageExec::Runner(c) => Some(c),
                    _ => None,
                }
            }),
            Arc::new(move || {
                if me_why.stopped.load(Ordering::SeqCst) {
                    "canopy is stopping".into()
                } else {
                    me_why.stage_away()
                }
            }),
            Arc::new(seed_roots_now),
            Some(Arc::new(move |path: &str| is_seed_path(&root_owned, path))),
        );
        set_seed_git(Some(hook));
    }

    /// Count active checks and stage processes before any recovered flow can start.
    pub fn install_busy_hook(self: &Arc<Self>, runner: canopy_core::runner::Runner) {
        let isolated = self.client.is_some();
        let rt_busy = self.clone();
        set_seed_busy(Some(Arc::new(move |path: &str| {
            let checks = rt_busy
                .seed_checks
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let alive_in = |seed: &str| runner.stage_alive_in(seed);
            let alive_any = || runner.live_any();
            seed_busy_for(
                path,
                &seed_roots_now(),
                &SeedStages {
                    isolated,
                    checks: &checks,
                    alive_in: &alive_in,
                    alive_any: &alive_any,
                },
            )
        })));
    }

    pub fn start_watch(self: &Arc<Self>, state: Arc<AppState>, every_ms: u64, grace_ms: u64) {
        let Some(client) = self.client.clone() else {
            return;
        };

        // The first scan ran before the first hello, so the runner read no
        // seed for it. Each card left with that refusal is read again, as
        // `scanOne` in `src/server/index.ts` asks for any scan's.
        let (rt_first, s_first) = (self.clone(), state.clone());
        tokio::spawn(async move {
            let held: Vec<String> = {
                let tree = s_first.result.read().await;
                let refused = tree
                    .repos
                    .iter()
                    .filter(|r| canopy_core::seedgit::seed_held(r.error.as_deref()));
                refused.map(|r| r.id.clone()).collect()
            };
            for id in held {
                rt_first.read_later(&s_first, &id);
            }
        });

        let weak_up = Arc::downgrade(&state);
        let rt_up = self.clone();
        let on_up: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let Some(s) = weak_up.upgrade() else {
                return;
            };
            let rt = rt_up.clone();
            // the queue first, so the frame says what it waits for now
            s.inc_keeper.inc.pump();
            tokio::spawn(async move {
                let why = s.incubator.read().await.why();
                rt.tell_stages(&s, why);
            });
        });

        let weak_down = Arc::downgrade(&state);
        let rt_down = self.clone();
        let on_down: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let Some(s) = weak_down.upgrade() else {
                return;
            };
            if let Some(h) = s.health.get() {
                h.hub.report(
                    "canopy:stages",
                    ProbeResult::Down {
                        why: STAGE_AWAY.to_string(),
                        detail: None,
                    },
                );
            }
            let rt = rt_down.clone();
            s.inc_keeper.inc.pump();
            tokio::spawn(async move {
                let why = s.incubator.read().await.why();
                rt.tell_stages(&s, why);
            });
        });

        let weak_ans = Arc::downgrade(&state);
        // whether the last good hello said fenced: a flip pumps the queue
        let was_fenced = AtomicBool::new(self.unfenced_why().is_none());
        let rt_ans = self.clone();
        let client_ans = client.clone();
        let on_answer: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let Some(s) = weak_ans.upgrade() else {
                return;
            };
            let unfenced = rt_ans.unfenced_why();
            let not_ready = rt_ans.no_harness_why().or_else(|| unfenced.clone());
            if let Some(h) = s.health.get() {
                h.hub.report(
                    "canopy:stages",
                    match not_ready {
                        None => ProbeResult::Ok { detail: None },
                        Some(why) => ProbeResult::Down { why, detail: None },
                    },
                );
                h.hub.report(
                    "canopy:stage-login",
                    Self::login_probe_result(&client_ans, STAGES_LOGIN),
                );
            }
            // Parks resume only on a hello that says fenced; the resumed
            // flows take their slots back before the queue is pumped, which
            // a flip of the fence does too.
            let fenced = unfenced.is_none();
            let resumed = if fenced {
                s.flows.flows.resume_stage_parks()
            } else {
                0
            };
            if resumed > 0 || fenced != was_fenced.swap(fenced, Ordering::SeqCst) {
                s.inc_keeper.inc.pump();
            }
            let rt = rt_ans.clone();
            tokio::spawn(async move {
                let state = s.clone();
                let runtime = rt.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    if let Ok(cfg) = (state.config)() {
                        runtime.refresh_claude_stages(&state.root, &state.config_dir, &cfg.raw);
                    }
                })
                .await;
                // routing and workflow files can change which stages may start
                s.inc_keeper.inc.pump();
                let why = s.incubator.read().await.why();
                rt.tell_stages(&s, why);
            });
        });

        let stop = client.watch(every_ms, Some(on_up), Some(on_down), Some(on_answer));
        *self.watch_stop.lock().unwrap_or_else(|e| e.into_inner()) = Some(stop);

        // Past grace with no answer: report STAGE_NEVER on canopy:stages
        let weak_grace = Arc::downgrade(&state);
        let client_grace = client;
        let handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(grace_ms)).await;
            if client_grace.harnesses_now().is_none()
                && let Some(s) = weak_grace.upgrade()
                && let Some(h) = s.health.get()
            {
                h.hub.report(
                    "canopy:stages",
                    ProbeResult::Down {
                        why: STAGE_NEVER.to_string(),
                        detail: None,
                    },
                );
            }
        });
        *self.grace_task.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
    }

    /// Runs a workflow step's shell check inside a seed repo, holding the seed
    /// busy in `seed_checks` until the check and `hold_quiet` have finished.
    pub async fn run_seed_check(
        self: &Arc<Self>,
        repo_path: &str,
        command: &str,
        signal: AbortSignal,
        timeout: Option<u64>,
    ) -> CheckResult {
        {
            let mut m = self.seed_checks.lock().unwrap_or_else(|e| e.into_inner());
            *m.entry(repo_path.to_string()).or_insert(0) += 1;
        }
        let me = self.clone();
        let path_drop = repo_path.to_string();
        let drop_check = Arc::new(move || {
            let mut m = me.seed_checks.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(n) = m.get_mut(&path_drop) {
                if *n > 1 {
                    *n -= 1;
                } else {
                    m.remove(&path_drop);
                }
            }
        });

        let stage_exec = self.stage_for();
        let away = self.stage_away();
        let client_for_hold = match &stage_exec {
            StageExec::Runner(c) => Some(c.clone()),
            _ => None,
        };
        let result = run_check_stage(
            repo_path,
            command,
            true,
            stage_exec,
            &away,
            crate::repohealth::check_env(),
            Some(signal),
            timeout,
        )
        .await;

        if let Some(c) = client_for_hold {
            let (wait, poll) = self.quiet_wait();
            let hold = hold_quiet(c, repo_path, wait, "check", poll, None);
            let id = self.next_hold.fetch_add(1, Ordering::SeqCst);
            self.check_holds
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((id, hold.clone()));
            let me_rel = self.clone();
            let hold_rel = hold.clone();
            let drop_rel = drop_check.clone();
            tokio::spawn(async move {
                hold_rel.released().await;
                me_rel
                    .check_holds
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|(hid, _)| *hid != id);
                drop_rel();
            });
            let _ = hold.settled().await;
        } else {
            drop_check();
        }
        result
    }

    /// Stops watch, cancels grace timer and quiet holds, and prevents seed git
    /// from falling back while the server stops.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(w) = self
            .watch_stop
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            w.stop();
        }
        if let Some(h) = self
            .grace_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            h.abort();
        }
        let holds: Vec<QuietHold> = self
            .check_holds
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .map(|(_, h)| h)
            .collect();
        for h in holds {
            h.cancel();
        }
    }

    /// Registers `canopy:stages` and (when a stage runner is configured)
    /// `canopy:stage-login` on `hub`, matching `src/server/index.ts`.
    pub fn register_health(&self, hub: &HealthHub) {
        use crate::health::CheckDef;
        use canopy_core::health::{HealMode, HealthScope};

        let canopy = HealthScope::Canopy;
        hub.add(CheckDef::fed(
            "canopy:stages",
            "stage runner",
            canopy.clone(),
            HealMode::SelfHeal,
        ));
        if !self.has_runner() {
            hub.report("canopy:stages", ProbeResult::off());
        } else {
            hub.add(CheckDef::fed(
                "canopy:stage-login",
                "stages' claude login",
                canopy,
                HealMode::SelfHeal,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use canopy_core::stagewire::{LoginProbe, ProbeSaid, StageFrame, StageLogin, encode_frame};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;

    async fn serve_hello(socket: &str, frame: StageFrame) -> tokio::task::JoinHandle<()> {
        let _ = std::fs::remove_file(socket);
        let listener = UnixListener::bind(socket).unwrap();
        let line = encode_frame(&frame);
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let mut b = [0u8; 256];
                let _ = s.read(&mut b).await;
                let _ = s.write_all(line.as_bytes()).await;
            }
        })
    }

    #[test]
    fn codex_only_workflows_do_not_need_a_claude_login() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().to_str().unwrap();
        let runtime = StageRuntime::new(None, false);
        for (harness, needs_login) in [("codex", false), ("claude", true)] {
            let config = json!({ "agentRoles": { "flow": { "harness": harness } } });
            runtime.refresh_claude_stages("/work", dir, &config);
            assert_eq!(runtime.claude_stages.load(Ordering::SeqCst), needs_login);
        }
    }

    #[tokio::test]
    async fn stages_now_and_login_probe_cover_off_unisolated_and_runner_states() {
        let off = StageRuntime::new(None, false);
        assert_eq!(
            off.stages_now(None, None).to_string(),
            r#"{"isolated":false,"mode":"off","waiting":null,"unfenced":null,"login":null,"notKeeping":null}"#
        );
        assert!(matches!(off.stage_for(), StageExec::Away));
        assert_eq!(off.stage_away(), STAGE_OFF_WHY);

        let uniso = StageRuntime::new(None, true);
        assert_eq!(uniso.stages_now(None, None)["mode"], "unisolated");
        assert!(matches!(uniso.stage_for(), StageExec::Unisolated));
        assert_eq!(uniso.isolation(), None);

        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("s.sock").to_string_lossy().into_owned();
        let rt = StageRuntime::new(Some(sock.clone()), false);
        assert_eq!(rt.stages_now(None, None)["mode"], "runner");
        assert_eq!(rt.stages_now(None, None)["isolated"], false);
        assert_eq!(rt.isolation().as_deref(), Some(STAGE_AWAY));

        // Serve a fenced runner with token login + ok probe
        let h = serve_hello(
            &sock,
            StageFrame::Hello {
                harnesses: vec!["claude".into()],
                fenced: Fenced::True,
                reason: None,
                claude: Some(StageLogin::Token),
                probe: Some(LoginProbe {
                    said: ProbeSaid::Ok,
                    at: 1_763_089_200_000.0,
                    words: None,
                }),
            },
        )
        .await;
        rt.client().unwrap().hello(None).await;
        let now = rt.stages_now(None, None);
        assert_eq!(now["isolated"], true);
        assert_eq!(now["mode"], "runner");
        assert_eq!(now["unfenced"], Value::Null);
        assert_eq!(now["login"], Value::Null);
        assert!(matches!(rt.stage_for(), StageExec::Runner(_)));
        let probe = StageRuntime::login_probe_result(&rt.client().unwrap(), STAGES_LOGIN);
        match probe {
            ProbeResult::Ok { detail: Some(d) } => {
                assert!(d.starts_with("signed in with a token; Anthropic took it on "));
            }
            other => panic!("unexpected probe: {other:?}"),
        }
        h.abort();

        // Unfenced runner reports unfenced and refuses stage_for
        let sock2 = tmp.path().join("s2.sock").to_string_lossy().into_owned();
        let rt2 = StageRuntime::new(Some(sock2.clone()), false);
        let h2 = serve_hello(
            &sock2,
            StageFrame::Hello {
                harnesses: vec!["claude".into()],
                fenced: Fenced::False,
                reason: Some("the fence is down".into()),
                claude: Some(StageLogin::None),
                probe: None,
            },
        )
        .await;
        rt2.client().unwrap().hello(None).await;
        let now2 = rt2.stages_now(None, None);
        assert_eq!(now2["isolated"], false);
        assert_eq!(now2["unfenced"], "the fence is down");
        assert!(now2["login"].as_str().unwrap().contains("no claude login"));
        assert!(matches!(rt2.stage_for(), StageExec::Away));
        h2.abort();
    }
}

#[cfg(test)]
#[path = "stages_server_tests.rs"]
mod server_tests;

#[cfg(test)]
#[path = "stages_seed_tests.rs"]
mod seed_tests;
