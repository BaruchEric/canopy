//! The health hub (`src/server/health.ts`): every check this backend keeps,
//! canopy's own pieces (`selfcheck.rs`) and the checks repos declare
//! (`repohealth.rs`). A check is polled (`probe` and `every`) or fed
//! (`report`, for a piece that already says when it changes). The model in
//! canopy-core's `health.rs` decides; this owns the timers, runs the heals,
//! and sends the whole list as a `health` frame whenever it changed.
//!
//! - A poll never overlaps itself, and a probe is cut at its timeout, so one
//!   that hangs costs one failed probe, not the loop.
//! - An auto heal runs at the check's `nextHeal`, then the probe again; a
//!   check with no probe waits for its next report to say how the heal went.
//! - A give-up calls `on_gave_up` once (the Bun server DMs the human when
//!   tailchan is up; canopy-server has no tailchan, so nothing is told).
//! - With `records`, a check added for the first time takes the record it
//!   had before a restart, and every change is handed back to be kept
//!   (`healthstore.rs`, FR-088).
//!
//! A heal canopy-server cannot run yet (one that reruns flows, restarts a
//! task or the ranger, or prunes the warm pool) is `Heal::NotPorted`: the
//! check keeps its button, as the Bun server's does, and the button answers
//! 501 with the reason before it changes anything. An auto heal of one
//! counts as a failed heal.
//!
//! The routes, `GET /api/health` and `POST /api/health/heal`, are in
//! `selfcheck.rs`, which knows when the list is the Bun server's.

use canopy_core::health::{
    CheckShape, HEALTH_TIMINGS, HealAction, HealMode, HealthCheck, HealthScope, HealthState,
    HealthTimings, ProbeResult, heal_failed, manual_heal, new_check, observe,
};
use futures_util::future::BoxFuture;
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

use crate::healthstore::{Clock, HealthRecords};
use crate::tree::locale_cmp;

/// how long a probe may take unless its def says
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// how long a heal may take unless its def says
const HEAL_TIMEOUT: Duration = Duration::from_secs(60);

/// A probe: what it saw, or the words it failed with.
pub type ProbeFn = Arc<dyn Fn() -> BoxFuture<'static, Result<ProbeResult, String>> + Send + Sync>;
/// A heal: done, or the words it failed with.
pub type HealFn = Arc<dyn Fn() -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

/// What a check's heal does here.
#[derive(Clone)]
pub enum Heal {
    Run(HealFn),
    /// the Bun server's heal, which canopy-server does not run yet, and why
    NotPorted(String),
}

/// `CheckDef`.
#[derive(Clone)]
pub struct CheckDef {
    pub id: String,
    pub label: String,
    pub scope: HealthScope,
    pub heal: HealMode,
    /// between polls; with `probe` the check is polled
    pub every: Option<Duration>,
    pub probe: Option<ProbeFn>,
    /// how long a probe may take
    pub timeout: Option<Duration>,
    /// what a heal does; without one a check heals by no hand of canopy's
    pub do_heal: Option<Heal>,
    /// how long a heal may take
    pub heal_timeout: Option<Duration>,
}

impl CheckDef {
    /// A fed check: no probe and no heal.
    pub fn fed(id: &str, label: &str, scope: HealthScope, heal: HealMode) -> CheckDef {
        CheckDef {
            id: id.into(),
            label: label.into(),
            scope,
            heal,
            every: None,
            probe: None,
            timeout: None,
            do_heal: None,
            heal_timeout: None,
        }
    }
}

/// `HealthError`: a refusal with its status.
#[derive(Debug, Clone, PartialEq)]
pub struct HealthError {
    pub status: u16,
    pub message: String,
}

/// the button can heal it: there is a heal, and the mode lets a hand run it
fn has_button(def: &CheckDef) -> bool {
    def.do_heal.is_some() && def.heal != HealMode::None
}

/// an auto check with no heal to run heals by no hand of ours
fn mode_of(def: &CheckDef) -> HealMode {
    if def.heal == HealMode::Auto && def.do_heal.is_none() {
        HealMode::None
    } else {
        def.heal
    }
}

struct Entry {
    def: Arc<CheckDef>,
    check: HealthCheck,
    /// tells this entry from one added later under the same id
    stamp: u64,
    poll: Option<JoinHandle<()>>,
    probing: bool,
    heal_timer: Option<JoinHandle<()>>,
    /// a heal is running
    healing: bool,
    /// a heal ran on a fed check; its next report says how it went
    awaiting_report: bool,
}

impl Entry {
    fn clear_timers(&mut self) {
        if let Some(p) = self.poll.take() {
            p.abort();
        }
        if let Some(t) = self.heal_timer.take() {
            t.abort();
        }
    }
}

#[derive(Default)]
struct Inner {
    entries: HashMap<String, Entry>,
    sent: String,
    pending: Option<JoinHandle<()>>,
    stopped: bool,
}

/// Told of a check that gave up, once.
pub type GaveUpFn = Arc<dyn Fn(&HealthCheck) + Send + Sync>;

/// What the hub is started with (`HealthHubDeps`).
pub struct HubDeps {
    /// the frames every `/api/events` stream sends
    pub events: broadcast::Sender<String>,
    pub records: Option<Arc<HealthRecords>>,
    pub on_gave_up: Option<GaveUpFn>,
    pub now: Clock,
    pub timings: HealthTimings,
    /// between a change and its frame, so a burst sends one
    pub debounce: Duration,
}

impl HubDeps {
    /// The server's: the system clock, the default timings, 250 ms.
    pub fn new(events: broadcast::Sender<String>, records: Option<Arc<HealthRecords>>) -> HubDeps {
        HubDeps {
            events,
            records,
            on_gave_up: None,
            now: Arc::new(|| canopy_core::types::now_ms() as f64),
            timings: HEALTH_TIMINGS,
            debounce: Duration::from_millis(250),
        }
    }
}

static STAMP: AtomicU64 = AtomicU64::new(1);

fn ms_duration(ms: f64) -> Duration {
    Duration::from_secs_f64((ms.max(0.0)) / 1000.0)
}

/// `HealthHub`.
pub struct HealthHub {
    inner: Mutex<Inner>,
    deps: HubDeps,
    me: Weak<HealthHub>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// a future cut at `limit`, failing with "timed out"
async fn within<T>(f: BoxFuture<'static, Result<T, String>>, limit: Duration) -> Result<T, String> {
    match tokio::time::timeout(limit, f).await {
        Ok(r) => r,
        Err(_) => Err("timed out".into()),
    }
}

impl HealthHub {
    pub fn new(deps: HubDeps) -> Arc<HealthHub> {
        Arc::new_cyclic(|me| HealthHub {
            inner: Mutex::new(Inner::default()),
            deps,
            me: me.clone(),
        })
    }

    fn now(&self) -> f64 {
        (self.deps.now)()
    }

    fn spawn<F: std::future::Future<Output = ()> + Send + 'static>(f: F) -> Option<JoinHandle<()>> {
        tokio::runtime::Handle::try_current()
            .ok()
            .map(|rt| rt.spawn(f))
    }

    /// a check, or a new def for one already kept (its state and history stay)
    pub fn add(&self, def: CheckDef) {
        let id = def.id.clone();
        let (probe_now, schedule) = {
            let mut inner = lock(&self.inner);
            if inner.stopped {
                return;
            }
            let shape = CheckShape {
                id: def.id.clone(),
                label: def.label.clone(),
                scope: def.scope.clone(),
                heal: mode_of(&def),
                button: has_button(&def),
            };
            let old = inner.entries.remove(&id);
            let (check, awaiting) = match old {
                Some(mut o) => {
                    o.clear_timers();
                    let c = HealthCheck {
                        id: shape.id,
                        label: shape.label,
                        scope: shape.scope,
                        heal: shape.heal,
                        button: shape.button,
                        ..o.check
                    };
                    (c, o.awaiting_report)
                }
                None => {
                    let kept = self.deps.records.as_ref().and_then(|r| r.restore(&id));
                    (new_check(shape, self.now(), kept.as_ref()), false)
                }
            };
            let def = Arc::new(def);
            let stamp = STAMP.fetch_add(1, Ordering::SeqCst);
            let mut e = Entry {
                def: def.clone(),
                check,
                stamp,
                poll: None,
                probing: false,
                heal_timer: None,
                healing: false,
                awaiting_report: awaiting,
            };
            let polled = def.probe.is_some() && def.every.is_some();
            if let (true, Some(every)) = (polled, def.every) {
                let me = self.me.clone();
                let poll_id = id.clone();
                e.poll = Self::spawn(async move {
                    loop {
                        tokio::time::sleep(every).await;
                        let Some(hub) = me.upgrade() else {
                            return;
                        };
                        let probe_id = poll_id.clone();
                        tokio::spawn(async move { hub.probe_now(&probe_id).await });
                    }
                });
            }
            // a pending heal carries over to the new def
            let schedule = e.check.state == HealthState::Healing && e.check.next_heal.is_some();
            inner.entries.insert(id.clone(), e);
            (polled, schedule)
        };
        if probe_now && let Some(hub) = self.me.upgrade() {
            let probe_id = id.clone();
            Self::spawn(async move { hub.probe_now(&probe_id).await });
        }
        if schedule {
            self.schedule_heal(&id);
        }
        self.changed();
    }

    pub fn remove(&self, id: &str) {
        {
            let mut inner = lock(&self.inner);
            let Some(mut e) = inner.entries.remove(id) else {
                return;
            };
            e.clear_timers();
        }
        self.changed();
    }

    pub fn has(&self, id: &str) -> bool {
        lock(&self.inner).entries.contains_key(id)
    }

    /// the ids kept under a prefix, for a caller that keeps a family of checks
    pub fn ids(&self, prefix: &str) -> Vec<String> {
        let mut ids: Vec<String> = lock(&self.inner)
            .entries
            .keys()
            .filter(|id| id.starts_with(prefix))
            .cloned()
            .collect();
        ids.sort();
        ids
    }

    /// what a piece says of itself, for a check fed rather than polled
    pub fn report(&self, id: &str, r: ProbeResult) {
        let after_heal = {
            let mut inner = lock(&self.inner);
            if inner.stopped {
                return;
            }
            let Some(e) = inner.entries.get_mut(id) else {
                return;
            };
            let down = matches!(r, ProbeResult::Down { .. });
            if e.awaiting_report && down {
                e.awaiting_report = false;
                true
            } else {
                if !down {
                    e.awaiting_report = false;
                }
                false
            }
        };
        if after_heal {
            if let ProbeResult::Down { why, .. } = r {
                self.after_heal(id, None, &why);
            }
            return;
        }
        self.apply(id, None, &r);
    }

    /// one probe now, unless one is already running
    pub async fn probe_now(&self, id: &str) {
        let Some((probe, timeout, stamp)) = self.start_probe(id) else {
            return;
        };
        let r = Self::run_probe(probe, timeout).await;
        if !self.end_probe(id, stamp) {
            return;
        }
        self.apply(id, Some(stamp), &r);
    }

    /// marks the entry probing and hands back what to run, or None when it
    /// has no probe, already probes or heals, or the hub stopped
    fn start_probe(&self, id: &str) -> Option<(ProbeFn, Duration, u64)> {
        let mut inner = lock(&self.inner);
        if inner.stopped {
            return None;
        }
        let e = inner.entries.get_mut(id)?;
        let probe = e.def.probe.clone()?;
        if e.probing || e.healing {
            return None;
        }
        e.probing = true;
        Some((probe, e.def.timeout.unwrap_or(PROBE_TIMEOUT), e.stamp))
    }

    /// the probe is over; true when the entry it ran for is still the one held
    fn end_probe(&self, id: &str, stamp: u64) -> bool {
        let mut inner = lock(&self.inner);
        let stopped = inner.stopped;
        match inner.entries.get_mut(id) {
            Some(e) if e.stamp == stamp => {
                e.probing = false;
                !stopped
            }
            _ => false,
        }
    }

    async fn run_probe(probe: ProbeFn, timeout: Duration) -> ProbeResult {
        match within(probe(), timeout).await {
            Ok(r) => r,
            Err(why) => ProbeResult::Down { why, detail: None },
        }
    }

    /// The button: start counting again and heal now. 404 for an unknown
    /// check, 409 for one no hand here can heal, 501 for a heal this port
    /// does not run.
    pub async fn heal(&self, id: &str) -> Result<HealthCheck, HealthError> {
        let last = {
            let mut inner = lock(&self.inner);
            let now = self.now();
            let Some(e) = inner.entries.get_mut(id) else {
                return Err(HealthError {
                    status: 404,
                    message: format!("no check {id}"),
                });
            };
            if !has_button(&e.def) {
                return Err(HealthError {
                    status: 409,
                    message: format!("{} has no heal canopy can run", e.check.label),
                });
            }
            if let Some(Heal::NotPorted(why)) = &e.def.do_heal {
                return Err(HealthError {
                    status: 501,
                    message: why.clone(),
                });
            }
            if e.healing {
                return Ok(e.check.clone());
            }
            if let Some(t) = e.heal_timer.take() {
                t.abort();
            }
            e.check = manual_heal(&e.check, now);
            e.check.clone()
        };
        self.changed();
        self.run_heal(id).await;
        Ok(self.get(id).unwrap_or(last))
    }

    /// every check, canopy's first, then by id
    pub fn list(&self) -> Vec<HealthCheck> {
        let mut out: Vec<HealthCheck> = lock(&self.inner)
            .entries
            .values()
            .map(|e| e.check.clone())
            .collect();
        out.sort_by(|a, b| match (a.scope.is_canopy(), b.scope.is_canopy()) {
            (x, y) if x == y => locale_cmp(&a.id, &b.id),
            (true, _) => std::cmp::Ordering::Less,
            _ => std::cmp::Ordering::Greater,
        });
        out
    }

    pub fn get(&self, id: &str) -> Option<HealthCheck> {
        lock(&self.inner).entries.get(id).map(|e| e.check.clone())
    }

    // a hook the runs port calls; until then only the tests do
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn stop(&self) {
        let mut inner = lock(&self.inner);
        inner.stopped = true;
        for e in inner.entries.values_mut() {
            e.clear_timers();
        }
        if let Some(p) = inner.pending.take() {
            p.abort();
        }
    }

    /// `apply()`: the model's answer to `r`, for the entry `stamp` names (or
    /// whichever is held).
    fn apply(&self, id: &str, stamp: Option<u64>, r: &ProbeResult) {
        let (action, check) = {
            let mut inner = lock(&self.inner);
            let now = self.now();
            let t = self.deps.timings;
            let Some(e) = inner.entries.get_mut(id) else {
                return;
            };
            if stamp.is_some_and(|g| g != e.stamp) {
                return;
            }
            let (check, action) = observe(&e.check, r, now, &t);
            e.check = check.clone();
            (action, check)
        };
        self.act(id, action, &check);
        self.changed();
    }

    fn act(&self, id: &str, action: Option<HealAction>, check: &HealthCheck) {
        match action {
            Some(HealAction::Heal) => self.schedule_heal(id),
            Some(HealAction::Escalate) => {
                if let Some(told) = &self.deps.on_gave_up {
                    told(check);
                }
            }
            None => {}
        }
    }

    fn schedule_heal(&self, id: &str) {
        let mut inner = lock(&self.inner);
        let now = self.now();
        let Some(e) = inner.entries.get_mut(id) else {
            return;
        };
        let Some(next) = e.check.next_heal else {
            return;
        };
        if e.healing || e.heal_timer.is_some() {
            return;
        }
        let wait = ms_duration(next - now);
        let me = self.me.clone();
        let heal_id = id.to_string();
        let stamp = e.stamp;
        e.heal_timer = Self::spawn(async move {
            tokio::time::sleep(wait).await;
            let Some(hub) = me.upgrade() else {
                return;
            };
            {
                let mut inner = lock(&hub.inner);
                match inner.entries.get_mut(&heal_id) {
                    Some(e) if e.stamp == stamp => e.heal_timer = None,
                    _ => return,
                }
            }
            hub.run_heal(&heal_id).await;
        });
    }

    /// the heal, then the probe again; a fed check waits for its next report
    async fn run_heal(&self, id: &str) {
        let (heal, timeout, probe, probe_timeout, stamp) = {
            let mut inner = lock(&self.inner);
            if inner.stopped {
                return;
            }
            let Some(e) = inner.entries.get_mut(id) else {
                return;
            };
            if e.healing {
                return;
            }
            let Some(heal) = e.def.do_heal.clone() else {
                return;
            };
            e.healing = true;
            (
                heal,
                e.def.heal_timeout.unwrap_or(HEAL_TIMEOUT),
                e.def.probe.clone(),
                e.def.timeout.unwrap_or(PROBE_TIMEOUT),
                e.stamp,
            )
        };
        let failed = match heal {
            Heal::Run(f) => within(f(), timeout)
                .await
                .err()
                .map(|w| format!("the heal failed: {w}")),
            Heal::NotPorted(why) => Some(format!("the heal failed: {why}")),
        };
        if let (None, Some(probe)) = (&failed, probe) {
            let held = {
                let mut inner = lock(&self.inner);
                match inner.entries.get_mut(id) {
                    Some(e) if e.stamp == stamp => {
                        e.probing = true;
                        true
                    }
                    _ => false,
                }
            };
            let r = Self::run_probe(probe, probe_timeout).await;
            {
                let mut inner = lock(&self.inner);
                let stopped = inner.stopped;
                match inner.entries.get_mut(id) {
                    Some(e) if e.stamp == stamp && held => {
                        e.probing = false;
                        e.healing = false;
                        if stopped {
                            return;
                        }
                    }
                    _ => return,
                }
            }
            match r {
                ProbeResult::Down { why, .. } => self.after_heal(id, Some(stamp), &why),
                other => self.apply(id, Some(stamp), &other),
            }
            return;
        }
        {
            let mut inner = lock(&self.inner);
            let stopped = inner.stopped;
            match inner.entries.get_mut(id) {
                Some(e) if e.stamp == stamp => {
                    e.healing = false;
                    if stopped {
                        return;
                    }
                    if failed.is_none() {
                        e.awaiting_report = true;
                        return;
                    }
                }
                _ => return,
            }
        }
        if let Some(why) = failed {
            self.after_heal(id, Some(stamp), &why);
        }
    }

    fn after_heal(&self, id: &str, stamp: Option<u64>, why: &str) {
        let (action, check) = {
            let mut inner = lock(&self.inner);
            let now = self.now();
            let t = self.deps.timings;
            let Some(e) = inner.entries.get_mut(id) else {
                return;
            };
            if stamp.is_some_and(|g| g != e.stamp) {
                return;
            }
            let (check, action) = heal_failed(&e.check, why, now, &t);
            e.check = check.clone();
            (action, check)
        };
        self.act(id, action, &check);
        self.changed();
    }

    /// the frame, once a burst settles, and only when something differs
    fn changed(&self) {
        let mut inner = lock(&self.inner);
        if inner.pending.is_some() || inner.stopped {
            return;
        }
        let me = self.me.clone();
        let wait = self.deps.debounce;
        inner.pending = Self::spawn(async move {
            tokio::time::sleep(wait).await;
            let Some(hub) = me.upgrade() else {
                return;
            };
            let checks = {
                let mut inner = lock(&hub.inner);
                inner.pending = None;
                if inner.stopped {
                    return;
                }
                drop(inner);
                hub.list()
            };
            let text = serde_json::to_string(&checks).unwrap_or_default();
            {
                let mut inner = lock(&hub.inner);
                if text == inner.sent {
                    return;
                }
                inner.sent = text;
            }
            // the store writes only when a record differs, not for a new detail
            if let Some(records) = hub.deps.records.clone() {
                let kept = checks.clone();
                tokio::spawn(async move { records.save(&kept).await });
            }
            let frame = json!({ "type": "health", "checks": checks }).to_string();
            let _ = hub.deps.events.send(frame);
        });
    }
}

/// The ranger's state as a check (`rangerResult`): it restarts itself with
/// backoff and DMs when it gives up, so health only reports.
pub fn ranger_result(on: bool, state: &str, why: Option<&str>) -> ProbeResult {
    if !on || state == "off" {
        return ProbeResult::off();
    }
    let said = |fallback: &str| why.unwrap_or(fallback).to_string();
    match state {
        "running" => ProbeResult::Ok { detail: None },
        "starting" | "trust" | "backoff" => ProbeResult::Healing { why: said(state) },
        "gave-up" => ProbeResult::GaveUp {
            why: said("it exited too often"),
        },
        "no-tmux" => ProbeResult::Down {
            why: said("this backend has no tmux"),
            detail: None,
        },
        "no-claude" => ProbeResult::Down {
            why: said("Claude Code is not installed here"),
            detail: None,
        },
        "handle-taken" => ProbeResult::Down {
            why: said("another backend's agent has its handle"),
            detail: None,
        },
        _ => ProbeResult::Down {
            why: said("it cannot start"),
            detail: None,
        },
    }
}

/// A tailchan stream's state as a check (`streamResult`): it redials
/// itself, so down here means it is redialing.
// the tailchan port reports with it; until then only the tests do
#[cfg_attr(not(test), allow(dead_code))]
pub fn stream_result(up: bool) -> ProbeResult {
    if up {
        ProbeResult::Ok { detail: None }
    } else {
        ProbeResult::Down {
            why: "the stream to the broker dropped; redialing".into(),
            detail: None,
        }
    }
}

#[cfg(test)]
mod tests;
