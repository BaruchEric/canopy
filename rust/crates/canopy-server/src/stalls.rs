//! The stall watchdog's server half (FR-035, `src/server/stalls.ts`).
//! Every `STALL_EVERY` the hub runs the runner's pass (`Runner::watchdog`),
//! which tells a quiet job to wrap up and stops one quiet again. For each
//! run it stopped, the hub decides what follows, at once, before the run's
//! end is heard:
//!
//! - a branch run on its first stall, with a Claude session, is resumed
//!   once through `startBranchFix` with `stall_resume_message`, after its
//!   end is read, and whatever followed it (the trigger event, through
//!   `Triggers::carried`) follows the resumed run;
//! - a second stall on the same branch, a run with no Claude session, or a
//!   resume that would not start is left for Eric (`stalled_why`, through
//!   `Triggers::stalled`);
//! - a flow's step, a job in the checkout, the child of a coordinator still
//!   going and a best-of-N member are only stopped.
//!
//! The count is the branch's landing record's `stalls`. What the hub
//! reaches goes through `StallDeps`; canopy-server's (`ServerStalls`) is
//! the runner, the landing queue's records, the trigger engine, the fix
//! run branches.rs's `start_branch_fix` starts (a resume that needs a part
//! this port does not have, a provider's settings file that is not JSON
//! under a loadout, does not start
//! and is left for Eric with that why), and the work ledger, which gets a
//! "stalled" note on the branch's item for a run left.

use canopy_core::runtypes::Run;
use canopy_core::stall::{
    STALL_AFTER, STALL_EVERY, STALLS_RESUMED, StallLeft, stall_resume_message, stalled_why,
};
use futures_util::future::BoxFuture;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

/// What the hub reaches (`StallDeps`).
pub trait StallDeps: Send + Sync {
    /// the runner's pass; the runs it stopped
    fn watchdog(&self, now: i64, after: i64) -> Vec<Run>;
    /// settles once the run has ended and its end is read; None for a run
    /// the runner never had
    fn ended(&self, id: &str) -> Option<BoxFuture<'static, ()>>;
    /// the branch's landing record, by its id
    fn record(&self, origin: &str) -> Option<Value>;
    /// counts one stall on the branch's record; the count so far
    fn count_stall(&self, origin: &str) -> f64;
    /// starts the run that resumes the branch's session with this message
    fn resume(&self, rec: Value, message: String) -> BoxFuture<'static, Result<Run, String>>;
    /// the stalled run `from` is resumed as `to`
    fn carried(&self, from: &Run, to: &Run);
    /// the stalled run is left for Eric, with why
    fn left(&self, run: &Run, why: &str);
    /// whether this run is a coordinator still going
    fn coordinator_active(&self, id: &str) -> bool;
}

enum Plan {
    Resume(Value),
    Leave(String),
    None,
}

/// `StallHub`.
pub struct StallHub {
    deps: Arc<dyn StallDeps>,
    after: i64,
    /// a stalled run → the run that resumed it, or None while that starts
    carry: Mutex<HashMap<String, Option<String>>>,
    pending: AtomicUsize,
    me: Weak<StallHub>,
}

impl StallHub {
    pub fn new(deps: Arc<dyn StallDeps>, after: Option<i64>) -> Arc<StallHub> {
        Arc::new_cyclic(|me| StallHub {
            deps,
            after: after.unwrap_or(STALL_AFTER),
            carry: Mutex::new(HashMap::new()),
            pending: AtomicUsize::new(0),
            me: me.clone(),
        })
    }

    fn carry(&self) -> std::sync::MutexGuard<'_, HashMap<String, Option<String>>> {
        self.carry.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Resolves once every resume and leave started so far is done.
    #[cfg_attr(not(test), allow(dead_code))]
    pub async fn idle(&self) {
        while self.pending.load(Ordering::SeqCst) > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    /// One pass at `now`: the runner's, then what follows each run it
    /// stopped. The plan is made before any await, so a resume is known as
    /// starting before the stopped run's end reaches anyone.
    pub fn tick(&self, now: i64) {
        for run in self.deps.watchdog(now, self.after) {
            let plan = self.plan(&run);
            if matches!(plan, Plan::None) {
                continue;
            }
            if matches!(plan, Plan::Resume(_)) {
                self.carry().insert(run.id.clone(), None);
            }
            let Some(me) = self.me.upgrade() else {
                return;
            };
            self.pending.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                match plan {
                    Plan::Resume(rec) => me.resume(&run, rec).await,
                    Plan::Leave(why) => me.leave(&run, &why).await,
                    Plan::None => {}
                }
                me.pending.fetch_sub(1, Ordering::SeqCst);
            });
        }
    }

    /// Whether a run the watchdog stopped is being resumed and its resumed
    /// run has not started yet.
    pub fn starting(&self, id: &str) -> bool {
        matches!(self.carry().get(id), Some(None))
    }

    /// The run that carries `id` on, followed to the newest, else `id`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn latest(&self, id: &str) -> String {
        let carry = self.carry();
        let mut at = id.to_string();
        for _ in 0..16 {
            match carry.get(&at) {
                Some(Some(next)) => at = next.clone(),
                _ => return at,
            }
        }
        at
    }

    fn plan(&self, run: &Run) -> Plan {
        let owned = run
            .parent
            .as_deref()
            .is_some_and(|p| run.depth.is_none_or(|d| d == 0) && self.deps.coordinator_active(p));
        let Some(b) = run.branch.as_ref() else {
            return Plan::None;
        };
        if run.flow_step.is_some() || b.held || owned || run.group.is_some() {
            return Plan::None;
        }
        let Some(rec) = self.deps.record(&b.origin) else {
            return Plan::None;
        };
        let count = self.deps.count_stall(&b.origin);
        if count > f64::from(STALLS_RESUMED) {
            return Plan::Leave(stalled_why(StallLeft::Again, None));
        }
        if run.harness != "claude" || run.session.as_deref().is_none_or(str::is_empty) {
            return Plan::Leave(stalled_why(StallLeft::NoSession, None));
        }
        Plan::Resume(rec)
    }

    async fn resume(&self, run: &Run, rec: Value) {
        if let Some(end) = self.deps.ended(&run.id) {
            end.await;
        }
        let id = rec
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let now = self.deps.record(&id).unwrap_or(rec);
        match self
            .deps
            .resume(now, stall_resume_message(self.after))
            .await
        {
            Ok(to) => {
                self.carry().insert(run.id.clone(), Some(to.id.clone()));
                self.deps.carried(run, &to);
            }
            Err(e) => {
                self.carry().remove(&run.id);
                self.deps
                    .left(run, &stalled_why(StallLeft::NotResumed, Some(&e)));
            }
        }
    }

    async fn leave(&self, run: &Run, why: &str) {
        if let Some(end) = self.deps.ended(&run.id) {
            end.await;
        }
        self.deps.left(run, why);
    }
}

/// The hub's pass every `STALL_EVERY`, as the Bun server's `setInterval`.
pub async fn watch(hub: Arc<StallHub>) {
    let every = std::time::Duration::from_millis(STALL_EVERY as u64);
    let mut tick = tokio::time::interval(every);
    tick.tick().await;
    loop {
        tick.tick().await;
        hub.tick(canopy_core::types::now_ms());
    }
}

/// canopy-server's deps, over the state as it stands when each is asked.
pub struct ServerStalls {
    pub me: Arc<std::sync::OnceLock<Weak<crate::app::AppState>>>,
    pub runner: canopy_core::runner::Runner,
}

impl ServerStalls {
    fn state(&self) -> Option<Arc<crate::app::AppState>> {
        self.me.get().and_then(Weak::upgrade)
    }
}

fn json_of(run: &Run) -> Value {
    serde_json::to_value(run).unwrap_or(Value::Null)
}

impl StallDeps for ServerStalls {
    fn watchdog(&self, now: i64, after: i64) -> Vec<Run> {
        self.runner.watchdog(now, after)
    }
    fn ended(&self, id: &str) -> Option<BoxFuture<'static, ()>> {
        self.runner.when_ended(id)
    }
    fn record(&self, origin: &str) -> Option<Value> {
        self.state()?.landing.record(origin)
    }
    fn count_stall(&self, origin: &str) -> f64 {
        self.state().map_or(0.0, |s| s.landing.count_stall(origin))
    }
    fn resume(&self, rec: Value, message: String) -> BoxFuture<'static, Result<Run, String>> {
        let Some(s) = self.state() else {
            return Box::pin(async { Err("the server is not up".to_string()) });
        };
        Box::pin(async move {
            // a PR's fix keeps the PR's words; any other run gets the
            // landing queue's line, as a resume by hand does
            let queue_line = rec.get("pr").is_none_or(Value::is_null);
            crate::branches::start_branch_fix(
                &s,
                &rec,
                &message,
                "resume after a stall",
                queue_line,
                crate::branches::FixStart::default(),
            )
            .await
            .map_err(|e| e.message())
        })
    }
    fn carried(&self, from: &Run, to: &Run) {
        if let Some(s) = self.state() {
            s.triggers.carried(&json_of(from), &json_of(to));
        }
    }
    fn left(&self, run: &Run, why: &str) {
        if let Some(s) = self.state() {
            s.triggers.stalled(&json_of(run), why);
            if let Some(work) = run.branch.as_ref().and_then(|b| b.work.as_deref()) {
                s.branches
                    .work
                    .note(work, &format!("stalled: {why}"), "canopy");
            }
        }
    }
    fn coordinator_active(&self, id: &str) -> bool {
        self.runner
            .get(id)
            .is_some_and(|r| r.action == "coordinate" && r.active())
    }
}

#[cfg(test)]
mod tests;
