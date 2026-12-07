//! The incubator keeper: the one `Incubator` (canopy-core `incubator.rs`)
//! this server holds, on the real things, as src/server/index.ts builds it.
//!
//! What it is given, each as index.ts gives it:
//! - the store is `SproutFiles` under `<config>/incubator`, stamped with the
//!   launch root, and the improvements list is `AdviceFiles` there, whose
//!   every change is an `advice` frame;
//! - seeds are `seed_ops` under the backend's name, and a seed canopy
//!   commits to has its mirror synced in the background (`SeedMirrors`), a
//!   failure logged and never thrown;
//! - a stage's flow starts on the flows hub after the checks a flow started
//!   from a repo's menu passes (a step's profile this backend has not got, a
//!   harness it lacks), and every step runs on the repo's flow route with
//!   yolo off and its extra flags dropped (`stage_agent`), fresh and after
//!   a restart (`FlowsHub::keep`);
//! - a stage's workflow comes from the bundled and the user's own files
//!   only; a rescan is the server's own, with its `scan` frame;
//! - the vault, the speech model and the deploy read their settings from
//!   the environment at start and call out through `outfetch.rs`. A memo's
//!   transcript writes its row in the cost ledger with the length heard;
//! - a sprout's change is an `incubator` frame, a sprout gone is
//!   `incubator-gone`, and the reason queued sprouts wait is the `stages`
//!   frame's `waiting`.
//!
//! The keeper also owns the two timers index.ts keeps for it: the retro
//! tick every ten minutes and the leftovers sweep every six hours, which
//! only the server keeping the incubator runs.
//!
//! Not here, since another part of the port owns each: tailchan's card and
//! the coordinator's project card (`onSprout`, `onSproutGone`), which hear
//! nothing from this server. A stage's judge gate is the flows hub's
//! (`jev.rs`), with the seed's stored answers as its evidence. The
//! Bun server also deletes the secrets it read from its own environment;
//! this one cannot without `unsafe`, and relies on `term.rs` leaving those
//! names out of every child's environment.

use crate::app::AppState;
use crate::flows::FlowsHub;
use canopy_core::costs::CostEntry;
use canopy_core::flow::{FlowChoice, StartOpts, StepAgent};
use canopy_core::improvements::AdviceFiles;
use canopy_core::incubator::real::{
    FilesStore, RealAdvice, RealNotes, RealSeeds, RealShip, RealSource,
};
use canopy_core::incubator::{
    AdviceSink, BoxFut, Incubator, IncubatorDeps, IncubatorFlows, IncubatorShip, IncubatorSource,
    NoteSink, RealShare, Transcriber, incubator_workflow, new_sprout_id,
};
use canopy_core::leftovers::{LEFTOVER_EVERY, LeftoverPlaces, SproutRef, sweep_leftovers};
use canopy_core::pathx::join;
use canopy_core::scan::is_seed_path;
use canopy_core::seedmirror::SeedMirrors;
use canopy_core::seedsource::{SeedSourceDeps, seed_source};
use canopy_core::shipper::{ShipDeps, Shipper, ship_config};
use canopy_core::sprout::SproutFiles;
use canopy_core::stagewire::{STAGES_LOGIN, login_refused_hint};
use canopy_core::types::{Repo, now_ms};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use tokio::sync::broadcast;

type Me = Arc<OnceLock<Weak<AppState>>>;

/// how often a park waiting a day for its retro is looked at again
const RETRO_TICK: Duration = Duration::from_secs(10 * 60);

/// What the keeper is made of.
pub struct KeeperSetup {
    pub root: String,
    pub config_dir: String,
    /// this backend's name, which canopy's commits in a seed carry
    pub backend: String,
    pub events: broadcast::Sender<String>,
    pub me: Me,
    pub stages: Arc<crate::stages::StageRuntime>,
    pub flows: Arc<FlowsHub>,
}

/// The keeper.
pub struct Keeper {
    pub inc: Incubator,
    /// the improvements list, which the advice routes read and decide on
    pub advice: Arc<AdviceFiles>,
    /// Serialize the side effect of accepting an offer with its decision.
    pub advice_decision: tokio::sync::Mutex<()>,
    /// the record files, which a server without the flows lock lists
    pub sprouts: Arc<SproutFiles>,
    places: LeftoverPlaces,
    /// a record JavaScript reads and serde cannot hold: nothing was taken
    /// back, and the incubator's routes answer 501
    unheld: AtomicBool,
    timers: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    /// the seeds' mirrors, the one keeper of them, so two syncs of a seed
    /// take their turn
    mirrors: SeedMirrors,
}

fn state(me: &Me) -> Option<Arc<AppState>> {
    me.get().and_then(Weak::upgrade)
}

/// The environment as the config readers take it. A name or value that is
/// not Unicode is left out, as none of the readers' names can be.
fn env_now() -> HashMap<String, String> {
    #[cfg_attr(not(test), allow(unused_mut))]
    // as canopy was started: the vault token, the transcribe key and the
    // ship tokens left the process's own env at start (`startenv.rs`)
    let mut env: HashMap<String, String> = canopy_core::startenv::vars().into_iter().collect();
    // a test's own settings, over the machine's (`keeper_testkit.rs`)
    #[cfg(test)]
    testkit::lay_over(&mut env);
    env
}

/// `stageAgent`: no incubator stage runs with permissions bypassed,
/// whatever the routes say. Yolo is off, and a route's extra flags are
/// dropped, since they could carry a bypass of their own.
pub fn stage_agent(agent: StepAgent) -> StepAgent {
    Arc::new(move |profile, workflow, role| agent(profile, workflow, role).map(restricted_agent))
}

pub(crate) fn restricted_agent(mut settings: Value) -> Value {
    if let Some(fields) = settings.as_object_mut() {
        fields.insert("yolo".into(), json!(false));
        fields.insert("extra".into(), json!(""));
    }
    settings
}

/// The `stages` event, from where the caller cannot wait for the keeping
/// state: read at once when it is free, else as soon as it is.
pub fn tell_stages(st: &Arc<AppState>) {
    match st.incubator.try_read() {
        Ok(keeping) => {
            let why = keeping.why();
            drop(keeping);
            st.stages.tell_stages(st, why);
        }
        Err(_) => {
            let st = st.clone();
            tokio::spawn(async move {
                let why = st.incubator.read().await.why();
                st.stages.tell_stages(&st, why);
            });
        }
    }
}

/// What the run answer route hands the incubator (`runAnswered`): the
/// questions as the run asked them under this prompt and the answers given,
/// when the answer is one to questions.
pub fn asked_now(
    runner: &canopy_core::runner::Runner,
    run_id: &str,
    prompt_id: &str,
    answer: &canopy_core::runtypes::RunAnswer,
) -> Option<(Vec<Value>, serde_json::Map<String, Value>)> {
    use canopy_core::runtypes::{PromptInput, RunAnswer};
    let RunAnswer::Answers { answers } = answer else {
        return None;
    };
    let prompt = runner.get(run_id)?.prompt?;
    let PromptInput::Question { questions } = prompt.ask else {
        return None;
    };
    if prompt.id != prompt_id {
        return None;
    }
    let questions = questions
        .iter()
        .filter_map(|q| serde_json::to_value(q).ok())
        .collect();
    Some((questions, answers.clone()))
}

/// The flows hub as the incubator drives it.
struct KeptFlows {
    hub: Arc<FlowsHub>,
    me: Me,
}

impl IncubatorFlows for KeptFlows {
    fn start(&self, repo: Repo, workflow: Value, note: String) -> BoxFut<Result<Value, String>> {
        let (hub, me) = (self.hub.clone(), self.me.clone());
        Box::pin(async move {
            let Some(st) = state(&me) else {
                return Err("the server is stopping".into());
            };
            let raw = (st.config)().map(|c| c.raw)?;
            if let Some(refused) = crate::flows::step_profile_refusal(&raw, &workflow) {
                return Err(refused);
            }
            let paths = [repo.path.clone()];
            if let Some(refused) = crate::flows::step_harness_refusal(&st, &raw, &workflow, &paths)
            {
                return Err(refused);
            }
            // the engine has heard every change of the runner's made so far
            hub.settled().await;
            let name = workflow["name"].as_str().unwrap_or("").to_string();
            let route = crate::flows::step_agent_for(&raw, &repo.path);
            let agent: StepAgent =
                Arc::new(move |profile, _workflow, _role| route(profile, &name, "flow"));
            let flow = hub.flows.start(
                repo,
                workflow,
                &note,
                stage_agent(agent),
                StartOpts::default(),
            )?;
            Ok(Value::Object(flow))
        })
    }

    fn get(&self, id: &str) -> Option<Value> {
        self.hub.flows.get(id).map(Value::Object)
    }

    fn resume(&self, id: &str, choice: &str) -> Result<Value, String> {
        let choice = if choice == "retry" {
            FlowChoice::Retry
        } else {
            FlowChoice::Continue
        };
        self.hub.flows.resume(id, choice).map(Value::Object)
    }

    fn stop(&self, id: &str) -> Result<Value, String> {
        self.hub.flows.stop(id).map(Value::Object)
    }
}

/// `syncMirror`: a seed's mirror brought up to the seed, in the background.
fn sync_mirror(mirrors: &SeedMirrors, root: &str, path: &str) {
    if !is_seed_path(root, path) {
        return;
    }
    let (sync, path) = (mirrors.sync(path), path.to_string());
    tokio::spawn(async move {
        if let Err(err) = sync.await {
            eprintln!("canopy: mirror of {path}: {err}");
        }
    });
}

/// The speech model for a voice memo (`memos` in index.ts): the transcript,
/// with a row in the cost ledger for the length heard.
fn memos(env: &HashMap<String, String>, config_dir: &str) -> Option<Transcriber> {
    let speech = canopy_core::transcribe::transcribe_config(env)?;
    // the cost ledger in this server's own config folder, where
    // `costs_dir()` puts it
    let ledger = join(config_dir, "costs");
    let (provider, model) = (
        canopy_core::costledger::host_of(&speech.url),
        speech.model.clone(),
    );
    let heard = canopy_core::transcribe::hearer(Some(speech), crate::outfetch::speech_fetch())?;
    Some(Arc::new(move |data, name, media_type| {
        let (heard, provider, model) = (heard.clone(), provider.clone(), model.clone());
        let ledger = ledger.clone();
        Box::pin(async move {
            let h = heard(data, name, media_type).await?;
            let seconds = h
                .seconds
                .and_then(|s| canopy_core::costs::sane_seconds(&json!(s)));
            let row = CostEntry {
                at: now_ms() as f64,
                service: "speech".into(),
                provider,
                model: Some(model),
                repo: None,
                repo_name: None,
                run: None,
                group: None,
                label: Some("voice memo".into()),
                session: None,
                agent_settings: None,
                action: None,
                flow_step: None,
                usd: None,
                tokens: None,
                seconds,
            };
            if let Err(err) = canopy_core::costledger::append_cost_at(&row, &ledger).await {
                eprintln!("costs: could not write the ledger: {err}");
            }
            Ok(h.text)
        })
    }))
}

impl Keeper {
    /// `syncMirror` for a seed whose status a run's or a flow's end just
    /// read (`freshStatus` in index.ts): its mirror follows, in the
    /// background. A path that is no seed is left alone.
    pub fn sync_mirror(&self, path: &str) {
        sync_mirror(&self.mirrors, &self.places.root, path);
    }

    /// Wait for the seed mirrors before the activity pass fetches ordinary clones.
    pub(crate) async fn sync_seed_mirrors(&self, paths: &[String]) {
        futures_util::future::join_all(
            paths
                .iter()
                .filter(|path| is_seed_path(&self.places.root, path))
                .map(|path| async move {
                    if let Err(err) = self.mirrors.sync(path).await {
                        eprintln!("canopy: mirror of {path}: {err}");
                    }
                }),
        )
        .await;
    }

    /// Made inside the tokio runtime, before the server is served. It keeps
    /// nothing until `AppState::keep_flows` takes the flows lock.
    pub fn new(s: KeeperSetup) -> Arc<Keeper> {
        let env = env_now();
        let store_dir = join(&s.config_dir, "incubator");
        let sprouts = Arc::new(SproutFiles::new(&s.root, &store_dir));
        let advice_events = s.events.clone();
        let advice = Arc::new(
            AdviceFiles::new(store_dir.clone()).with_on_change(move |offers| {
                let offers: Vec<Value> = offers.iter().map(|o| o.to_value()).collect();
                let frame = json!({ "type": "advice", "advice": offers });
                let _ = advice_events.send(canopy_core::jsjson::stringify_compact(&frame));
            }),
        );
        let mirrors = SeedMirrors::new(&s.root);
        let committed = |mirrors: &SeedMirrors, root: &str| {
            let (mirrors, root) = (mirrors.clone(), root.to_string());
            Arc::new(move |path: &str| sync_mirror(&mirrors, &root, path))
        };

        let vault = canopy_core::vault::vault_config(&env);
        let ship = ship_config(&env, s.backend.clone());
        let transcribe = memos(&env, &s.config_dir);
        if env.get("NODE_ENV").map(String::as_str) != Some("test") {
            if vault.is_none() {
                eprintln!("incubator: no CANOPY_VAULT_TOKEN, so no vault notes");
            }
            if transcribe.is_none() {
                eprintln!(
                    "incubator: no CANOPY_TRANSCRIBE_URL, so voice memos stay untranscribed and the fields' mics stay off"
                );
            }
            if ship.vercel_token.is_none() {
                eprintln!("incubator: no VERCEL_TOKEN, so a built project parks before its deploy");
            }
            if ship.firebase_token.is_none() {
                eprintln!(
                    "incubator: no FIREBASE_TOKEN, so a vercel+firebase project parks before its deploy"
                );
            }
        }
        let notes = canopy_core::vault::vault_notes(vault, crate::outfetch::fetch())
            .map(|n| Arc::new(RealNotes(Arc::new(n))) as Arc<dyn NoteSink>);
        let shipper = Shipper::new(ship, ShipDeps::with_fetch(crate::outfetch::fetch()));

        let (me_repos, me_owners) = (s.me.clone(), s.me.clone());
        let source = seed_source(SeedSourceDeps {
            exec: None,
            repos: Arc::new(move || {
                let Some(st) = state(&me_repos) else {
                    return vec![];
                };
                // a scan swaps the result in one assignment, so the wait is short
                loop {
                    if let Ok(result) = st.result.try_read() {
                        return result.repos.clone();
                    }
                    std::thread::yield_now();
                }
            }),
            self_name: s.backend.clone(),
            bundle: None,
            clone_url: None,
            quiet: None,
            committed: Some(committed(&mirrors, &s.root)),
            owners: Some(Arc::new(move || {
                let me = me_owners.clone();
                Box::pin(async move {
                    let Some(st) = state(&me) else {
                        return Ok(vec![]);
                    };
                    let raw = (st.config)().map(|c| c.raw)?;
                    Ok(raw["extendOwners"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|o| o.as_str().map(String::from))
                        .collect())
                })
            })),
            now: None,
        });

        let (me_rescan, me_repo, me_waiting, me_coord_change, me_coord_gone) = (
            s.me.clone(),
            s.me.clone(),
            s.me.clone(),
            s.me.clone(),
            s.me.clone(),
        );
        let (ev_change, ev_gone) = (s.events.clone(), s.events.clone());
        let config_dir = s.config_dir.clone();
        let stages_iso = s.stages.clone();
        let fenced = s.stages.has_runner();
        let deps = IncubatorDeps {
            root: s.root.clone(),
            store: Arc::new(FilesStore(sprouts.clone())),
            seeds: Arc::new(RealSeeds(Arc::new(canopy_core::seed::seed_ops(
                s.backend.clone(),
                Some(committed(&mirrors, &s.root)),
            )))),
            flows: Arc::new(KeptFlows {
                hub: s.flows.clone(),
                me: s.me.clone(),
            }),
            workflow: Arc::new(move |name| {
                let dir = config_dir.clone();
                Box::pin(async move {
                    tokio::task::spawn_blocking(move || {
                        incubator_workflow(&canopy_core::workflows::bundled_dir(), &dir, &name)
                    })
                    .await
                    .map_err(|e| e.to_string())
                })
            }),
            rescan: Arc::new(move || {
                let me = me_rescan.clone();
                Box::pin(async move {
                    match state(&me) {
                        Some(st) => st.rescan().await,
                        None => Ok(()),
                    }
                })
            }),
            repo: Arc::new(move |id| {
                let me = me_repo.clone();
                Box::pin(async move {
                    let st = state(&me)?;
                    let scan = st.result.read().await;
                    scan.repos.iter().find(|r| r.id == id).cloned()
                })
            }),
            transcribe,
            notes,
            ship: Some(Arc::new(RealShip(Arc::new(shipper))) as Arc<dyn IncubatorShip>),
            source: Some(Arc::new(RealSource(Arc::new(source))) as Arc<dyn IncubatorSource>),
            advice: Some(Arc::new(RealAdvice(advice.clone())) as Arc<dyn AdviceSink>),
            on_change: Arc::new(move |sprout| {
                let frame = json!({ "type": "incubator", "sprout": sprout });
                let _ = ev_change.send(canopy_core::jsjson::stringify_compact(&frame));
                if let Some(st) = state(&me_coord_change) {
                    st.coordinator.hub.on_sprout(sprout);
                }
            }),
            on_gone: Arc::new(move |id| {
                let frame = json!({ "type": "incubator-gone", "id": id });
                let _ = ev_gone.send(frame.to_string());
                if let Some(st) = state(&me_coord_gone) {
                    st.coordinator.hub.on_sprout_gone(id);
                }
            }),
            autostart: env.get("CANOPY_INCUBATOR_AUTOSTART").map(String::as_str) != Some("0"),
            isolation: Some(Arc::new(move || stages_iso.isolation())),
            // through the runner, a stage's claude signs in with the stages'
            // own login: its refusal names that fix
            fail_hint: fenced.then(|| {
                Arc::new(|error: &str| login_refused_hint(error, STAGES_LOGIN))
                    as Arc<dyn Fn(&str) -> Option<String> + Send + Sync>
            }),
            shell: fenced,
            share: Arc::new(RealShare),
            on_waiting: Some(Arc::new(move |_why| {
                if let Some(st) = state(&me_waiting) {
                    tell_stages(&st);
                }
            })),
            now: Arc::new(|| now_ms() as f64),
            new_id: Arc::new(new_sprout_id),
            log: Arc::new(|line| eprintln!("{line}")),
        };
        let keeper = Arc::new(Keeper {
            inc: Incubator::new(deps),
            advice,
            advice_decision: Default::default(),
            sprouts,
            places: LeftoverPlaces {
                root: s.root,
                store: store_dir,
            },
            unheld: AtomicBool::new(false),
            timers: Mutex::new(vec![]),
            mirrors,
        });
        keeper.start_timers(s.me);
        keeper
    }

    /// The retro tick and the leftovers sweep, each on its own period. They
    /// hold the keeper weakly and end with it.
    fn start_timers(self: &Arc<Self>, me: Me) {
        let tick = {
            let keeper = Arc::downgrade(self);
            tokio::spawn(async move {
                let mut every = tokio::time::interval(RETRO_TICK);
                every.tick().await;
                loop {
                    every.tick().await;
                    let Some(k) = keeper.upgrade() else { return };
                    k.inc.tick();
                }
            })
        };
        let sweep = {
            let keeper = Arc::downgrade(self);
            tokio::spawn(async move {
                let mut every = tokio::time::interval(Duration::from_millis(LEFTOVER_EVERY as u64));
                every.tick().await;
                loop {
                    every.tick().await;
                    let (Some(k), Some(st)) = (keeper.upgrade(), state(&me)) else {
                        return;
                    };
                    if st.incubator.read().await.why().is_none() {
                        k.sweep();
                    }
                }
            })
        };
        self.timers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend([tick, sweep]);
    }

    /// Whether the records could not be taken back as the Bun server would
    /// take them (the module header).
    pub fn unheld(&self) -> bool {
        self.unheld.load(Ordering::SeqCst)
    }

    /// The sprouts the last server left, once their flows are back. False
    /// when a record is one serde cannot hold: nothing is taken back then.
    pub async fn restore(&self) -> bool {
        let sprouts = self.sprouts.clone();
        let readable = tokio::task::spawn_blocking(move || sprouts.list().is_ok())
            .await
            .unwrap_or(false);
        if !readable {
            self.unheld.store(true, Ordering::SeqCst);
            eprintln!(
                "incubator: a sprout record holds JSON this port cannot keep, so no project is taken back"
            );
            return false;
        }
        self.inc.restore().await;
        true
    }

    /// The incubator's leftovers (canopy-core `leftovers.rs`), swept by the
    /// server that keeps it: at the start that takes its records back, and
    /// every six hours.
    pub fn sweep(&self) {
        let sprouts: Vec<SproutRef> = self
            .inc
            .list()
            .iter()
            .map(|s| SproutRef {
                id: s["id"].as_str().unwrap_or("").to_string(),
                slug: s["slug"].as_str().unwrap_or("").to_string(),
            })
            .collect();
        let places = self.places.clone();
        tokio::spawn(async move {
            let gone = sweep_leftovers(&places, &sprouts, now_ms()).await;
            if !gone.is_empty() && std::env::var("NODE_ENV").ok().as_deref() != Some("test") {
                println!(
                    "incubator: swept {} leftover {}: {}",
                    gone.len(),
                    if gone.len() == 1 { "folder" } else { "folders" },
                    gone.join(", ")
                );
            }
        });
    }

    /// Before the server stops every flow, so their ends park no sprout:
    /// nothing after this is saved or acted on, and the timers end.
    pub fn stop(&self) {
        self.inc.detach();
        for t in self
            .timers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
        {
            t.abort();
        }
    }
}

/// What the incubator's server tests share: a test's own environment laid
/// over the machine's, a server on a scratch folder, and its callers.
#[cfg(test)]
#[path = "keeper_testkit.rs"]
pub(crate) mod testkit;

#[cfg(test)]
#[path = "keeper_tests.rs"]
mod keeper_tests;
