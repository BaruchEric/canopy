//! The PR watch's pre-merge scenario pass (FR-032 plan 3,
//! `src/server/prscenarios.ts`). Runs the repo's holdout scenarios off the
//! PR hub's serial queue while the watch carries `checking`, then applies the
//! pass's end back on that queue through `ended`.

use canopy_core::js::{field, num, num_at, str_at};
use canopy_core::prscenarios::{PASS_FAILED, fail_pass, hold_pass, scenario_hold, settle_pass};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

use crate::scenarios::{
    EvidenceReader, ScenarioJudge, ScenarioPass, ScenarioRunner, read_scenario_set,
    read_scenario_settings, run_scenario_set, set_dir_of,
};

pub type Fut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What a pass's end does to the watch as it is then (`PassChange`).
pub type PassChange = Box<dyn FnOnce(&Value) -> Value + Send + 'static>;

/// Applies a pass's end to the watch on the hub's serial queue.
pub type EndedFn = Arc<dyn Fn(String, PassChange) -> Fut<'static, ()> + Send + Sync>;

/// Optional callback invoked when a pass hits a part the port cannot
/// reproduce identically to Bun (a non-JSON scenarios.json or an active
/// gateway judge).
pub type UnsureFn = Arc<dyn Fn(&str) + Send + Sync>;

/// Dependencies for one scenario pass (`PrScenarioDeps`).
pub struct PrScenarioDeps {
    pub root: String,
    pub run: Arc<dyn ScenarioRunner>,
    pub judge: Option<Arc<dyn ScenarioJudge>>,
    pub evidence: Option<Arc<dyn EvidenceReader>>,
}

struct GoingGuard {
    going: Arc<Mutex<HashMap<String, u64>>>,
    id: String,
    token: u64,
}

impl GoingGuard {
    fn release(&self) {
        let mut g = self.going.lock().unwrap_or_else(|e| e.into_inner());
        if g.get(&self.id) == Some(&self.token) {
            g.remove(&self.id);
        }
    }
}

impl Drop for GoingGuard {
    fn drop(&mut self) {
        self.release();
    }
}

struct TaskGuard {
    count: watch::Sender<usize>,
}

impl Drop for TaskGuard {
    fn drop(&mut self) {
        self.count.send_modify(|n| *n = n.saturating_sub(1));
    }
}

pub struct PrScenarios {
    deps: Arc<dyn Fn() -> PrScenarioDeps + Send + Sync>,
    now: Arc<dyn Fn() -> f64 + Send + Sync>,
    ended: EndedFn,
    on_unsure: Option<UnsureFn>,
    going: Arc<Mutex<HashMap<String, u64>>>,
    count: watch::Sender<usize>,
    next_token: AtomicU64,
}

impl PrScenarios {
    pub fn new(
        deps: Arc<dyn Fn() -> PrScenarioDeps + Send + Sync>,
        now: Arc<dyn Fn() -> f64 + Send + Sync>,
        ended: EndedFn,
        on_unsure: Option<UnsureFn>,
    ) -> Self {
        let (count, _) = watch::channel(0usize);
        Self {
            deps,
            now,
            ended,
            on_unsure,
            going: Arc::new(Mutex::new(HashMap::new())),
            count,
            next_token: AtomicU64::new(1),
        }
    }

    /// `gate()`: what the set says about the head auto-merge would merge next.
    pub async fn gate(&self, w: &Value, s: &Value) -> Value {
        let head = field(s, "head");
        let id = field(w, "id");
        let is_going = self
            .going
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&id);
        if is_going {
            let since = w
                .get("checking")
                .and_then(|c| num_at(c, "since"))
                .unwrap_or_else(|| (self.now)());
            return with_checking(w, &head, since);
        }
        let base = without_checking(w);
        let d = (self.deps)();
        let repo_path = field(&base, "repoPath");
        let set = match read_scenario_set(&d.root, &repo_path).await {
            Ok(set) => set,
            Err(err) => {
                eprintln!("prs: reading the scenarios for {repo_path}: {err}");
                return fail_pass(&base, &head, None);
            }
        };
        if set.scenarios.is_empty() && set.errors.is_empty() {
            return base;
        }
        let settings = match read_scenario_settings(&repo_path).await {
            Ok(settings) => settings,
            Err(fault) => {
                if fault.not_json
                    && let Some(cb) = &self.on_unsure
                {
                    cb(&format!("{repo_path}'s scenarios.json is not JSON"));
                }
                return fail_pass(
                    &base,
                    &head,
                    Some(&format!("{PASS_FAILED}: {}", fault.error)),
                );
            }
        };
        if base
            .get("scenarios")
            .and_then(|sc| str_at(sc, "head"))
            .is_some_and(|h| h == head)
        {
            let why = scenario_hold(&base["scenarios"], settings.minimum);
            return hold_pass(&base, &head, why.as_deref());
        }

        let minimum = settings.minimum;
        let token = self.next_token.fetch_add(1, Ordering::Relaxed);
        {
            let mut g = self.going.lock().unwrap_or_else(|e| e.into_inner());
            g.insert(id.clone(), token);
        }
        self.count.send_modify(|n| *n += 1);
        let task_guard = TaskGuard {
            count: self.count.clone(),
        };
        let guard = Arc::new(GoingGuard {
            going: self.going.clone(),
            id: id.clone(),
            token,
        });
        let dir = field(&base, "dir");
        let branch = field(&base, "branch");
        let set_dir = set_dir_of(&d.root, &repo_path);
        let started_at = (self.now)();
        let now_fn = self.now.clone();
        let ended = self.ended.clone();
        let on_unsure = self.on_unsure.clone();
        let head_owned = head.clone();

        tokio::spawn(async move {
            let _task_guard = task_guard;
            let _drop_guard = guard.clone();
            let clock = move || (now_fn)();
            let res = run_scenario_set(
                ScenarioPass {
                    dir: &dir,
                    set_dir: &set_dir,
                    set: &set,
                    settings: &settings,
                    run: d.run.as_ref(),
                    judge: d.judge.as_deref(),
                    evidence: d.evidence.as_deref(),
                    skip_judge: false,
                    head: &head_owned,
                    now: started_at,
                    clock: &clock,
                },
                &mut |_, _| {},
            )
            .await;

            let change: PassChange = match res {
                Ok(run) => {
                    let h = head_owned.clone();
                    Box::new(move |cur: &Value| settle_pass(cur, &h, &run, minimum))
                }
                Err(err) => {
                    if err == "the judge is not in the Rust port yet"
                        && let Some(cb) = &on_unsure
                    {
                        cb(&err);
                    }
                    eprintln!("prs: the scenarios for {branch} could not run: {err}");
                    let h = head_owned.clone();
                    Box::new(move |cur: &Value| fail_pass(cur, &h, None))
                }
            };

            let g2 = guard.clone();
            (ended)(
                id,
                Box::new(move |cur: &Value| {
                    // let go inside the hub's queue, so no read between the
                    // end and the result on the watch starts the same pass again
                    g2.release();
                    change(cur)
                }),
            )
            .await;
            guard.release();
        });

        with_checking(&base, &head, (self.now)())
    }

    /// Resolves once every pass going has ended and its end is applied.
    pub async fn idle(&self) {
        let mut rx = self.count.subscribe();
        let _ = rx.wait_for(|&n| n == 0).await;
    }
}

fn without_checking(w: &Value) -> Value {
    let mut m = w.as_object().cloned().unwrap_or_default();
    m.shift_remove("checking");
    Value::Object(m)
}

fn with_checking(w: &Value, head: &str, since: f64) -> Value {
    let mut m = w.as_object().cloned().unwrap_or_default();
    m.insert("checking".into(), json!({ "head": head, "since": num(since) }));
    Value::Object(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scenarios::CheckOutcome;
    use canopy_core::pathx::join;
    use tokio::sync::Notify;

    fn cmd(name: &str, run: &str) -> String {
        format!("---\nname: {name}\nkind: command\nrun: {run}\n---\n")
    }

    fn state(head: &str) -> Value {
        json!({
            "number": 7,
            "url": "",
            "status": "open",
            "draft": false,
            "head": head,
            "additions": 1,
            "deletions": 0,
            "files": 1,
            "checks": [{ "name": "test", "state": "pass" }],
            "review": "none",
            "mergeable": "MERGEABLE",
            "mergeState": "CLEAN",
        })
    }

    struct FakeRunner {
        calls: Mutex<Vec<(String, String)>>,
        answers: Mutex<HashMap<String, CheckOutcome>>,
        wait: Mutex<Option<Arc<Notify>>>,
        throws: Mutex<bool>,
        scen_dir: String,
    }

    impl ScenarioRunner for FakeRunner {
        fn run<'a>(
            &'a self,
            cwd: &'a str,
            line: &'a str,
            _set_dir: &'a str,
            _timeout_ms: u64,
        ) -> crate::scenarios::Fut<'a, Result<CheckOutcome, String>> {
            let cwd = cwd.to_string();
            let line = line.to_string();
            Box::pin(async move {
                self.calls
                    .lock()
                    .unwrap()
                    .push((cwd.clone(), line.clone()));
                let wait = self.wait.lock().unwrap().clone();
                if let Some(n) = wait {
                    n.notified().await;
                }
                if *self.throws.lock().unwrap() {
                    return Err(format!("spawn {}/secret-folder failed", self.scen_dir));
                }
                Ok(self
                    .answers
                    .lock()
                    .unwrap()
                    .get(&line)
                    .cloned()
                    .unwrap_or(CheckOutcome {
                        exit: Some(0),
                        output: String::new(),
                    }))
            })
        }
    }

    struct Rig {
        _tmp: tempfile::TempDir,
        gate: PrScenarios,
        runner: Arc<FakeRunner>,
        watch: Arc<Mutex<Value>>,
    }

    impl Rig {
        fn new(files: &[(&str, &str)], settings: Option<&str>) -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().to_str().unwrap().to_string();
            let repo_path = join(&root, "repo");
            std::fs::create_dir_all(join(&repo_path, ".canopy")).unwrap();
            if let Some(text) = settings {
                std::fs::write(join(&repo_path, ".canopy/scenarios.json"), text).unwrap();
            }
            let scen = join(&root, "scen");
            if !files.is_empty() {
                let sd = set_dir_of(&scen, &repo_path);
                std::fs::create_dir_all(&sd).unwrap();
                for (f, text) in files {
                    std::fs::write(join(&sd, f), text).unwrap();
                }
            }
            let runner = Arc::new(FakeRunner {
                calls: Mutex::new(vec![]),
                answers: Mutex::new(HashMap::new()),
                wait: Mutex::new(None),
                throws: Mutex::new(false),
                scen_dir: scen.clone(),
            });
            let watch = Arc::new(Mutex::new(json!({
                "id": "b1",
                "runId": "r1",
                "repoId": "repo",
                "repoPath": repo_path,
                "branch": "run/x",
                "target": "main",
                "dir": join(&root, "wt"),
                "note": "",
                "slug": "o/r",
                "remote": "origin",
                "number": 7,
                "url": "",
                "autoFix": false,
                "autoMerge": true,
                "pushed": "h1",
                "attempts": {},
                "seenComment": 0,
                "openedAt": 1,
                "updatedAt": 1,
            })));
            let r = runner.clone();
            let w = watch.clone();
            let gate = PrScenarios::new(
                Arc::new(move || PrScenarioDeps {
                    root: scen.clone(),
                    run: r.clone(),
                    judge: None,
                    evidence: None,
                }),
                Arc::new(|| 50.0),
                Arc::new(move |_id, change| {
                    let w = w.clone();
                    Box::pin(async move {
                        let mut guard = w.lock().unwrap();
                        *guard = change(&guard);
                    })
                }),
                None,
            );
            Self {
                _tmp: tmp,
                gate,
                runner,
                watch,
            }
        }

        fn w(&self) -> Value {
            self.watch.lock().unwrap().clone()
        }

        fn set_w(&self, v: Value) {
            *self.watch.lock().unwrap() = v;
        }

        async fn read(&self, head: &str) -> Value {
            let cur = self.w();
            let next = self.gate.gate(&cur, &state(head)).await;
            self.set_w(next.clone());
            next
        }
    }

    #[tokio::test]
    async fn a_repo_with_no_set_may_go_at_once_and_a_running_mark_no_pass_stands_behind_is_dropped() {
        let t = Rig::new(&[], None);
        let mut w = t.w();
        w["checking"] = json!({ "head": "h1", "since": 1 });
        t.set_w(w);
        assert!(t.read("h1").await.get("checking").is_none());
        assert!(t.runner.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_pass_runs_once_per_head_running_then_kept_then_the_next_head_runs_again() {
        let c = cmd("checkout", "e2e checkout");
        let t = Rig::new(&[("checkout.md", &c)], None);
        let gate_wait = Arc::new(Notify::new());
        *t.runner.wait.lock().unwrap() = Some(gate_wait.clone());
        assert_eq!(
            t.read("h1").await["checking"],
            json!({ "head": "h1", "since": 50 })
        );
        // a read while it goes waits on it and runs nothing more
        assert_eq!(
            t.read("h1").await["checking"],
            json!({ "head": "h1", "since": 50 })
        );
        // yield so the spawned task reaches notified().await
        tokio::task::yield_now().await;
        gate_wait.notify_one();
        t.gate.idle().await;
        assert_eq!(
            *t.runner.calls.lock().unwrap(),
            vec![(field(&t.w(), "dir"), "e2e checkout".into())]
        );
        assert!(t.w().get("checking").is_none());
        assert_eq!(t.w()["scenarios"]["head"], json!("h1"));
        assert_eq!(t.w()["scenarios"]["total"], json!(1));
        assert_eq!(t.w()["scenarios"]["passed"], json!(1));
        assert_eq!(t.w()["scenarios"]["score"], json!(1));
        assert!(t.w().get("approve").is_none());
        // kept by head: the next read may go and runs nothing
        *t.runner.wait.lock().unwrap() = None;
        let again = t.read("h1").await;
        assert!(again.get("checking").is_none());
        assert!(again.get("approve").is_none());
        assert_eq!(t.runner.calls.lock().unwrap().len(), 1);
        // a new head is a new pass
        assert_eq!(t.read("h2").await["checking"]["head"], json!("h2"));
        t.gate.idle().await;
        assert_eq!(t.w()["scenarios"]["head"], json!("h2"));
        assert_eq!(t.runner.calls.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_pass_going_on_a_head_the_pr_moved_past_holds_the_new_head_until_it_ends() {
        let c = cmd("checkout", "e2e checkout");
        let t = Rig::new(&[("checkout.md", &c)], None);
        let gate_wait = Arc::new(Notify::new());
        *t.runner.wait.lock().unwrap() = Some(gate_wait.clone());
        t.read("h1").await;
        assert_eq!(t.read("h2").await["checking"]["head"], json!("h2"));
        tokio::task::yield_now().await;
        gate_wait.notify_one();
        t.gate.idle().await;
        assert_eq!(t.runner.calls.lock().unwrap().len(), 1);
        assert_eq!(t.w()["scenarios"]["head"], json!("h1"));
        assert!(t.w().get("checking").is_none());
        *t.runner.wait.lock().unwrap() = None;
        assert_eq!(t.read("h2").await["checking"]["head"], json!("h2"));
        t.gate.idle().await;
        assert_eq!(t.w()["scenarios"]["head"], json!("h2"));
        assert_eq!(t.runner.calls.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_red_pass_holds_the_head_by_the_scenarios_name_read_again_it_holds_without_running() {
        let c = cmd("checkout", "e2e checkout");
        let t = Rig::new(&[("checkout.md", &c)], None);
        t.runner.answers.lock().unwrap().insert(
            "e2e checkout".into(),
            CheckOutcome {
                exit: Some(1),
                output: "no receipt".into(),
            },
        );
        t.read("h1").await;
        t.gate.idle().await;
        assert_eq!(
            t.w()["approve"],
            json!({ "head": "h1", "why": "scenario checkout failed", "by": "scenarios" })
        );
        assert_eq!(
            t.w()["scenarios"]["results"],
            json!([{ "name": "checkout", "kind": "command", "ok": false, "tail": "no receipt" }])
        );
        let mut lost = t.w();
        lost.as_object_mut().unwrap().shift_remove("approve");
        t.set_w(lost);
        assert_eq!(
            t.read("h1").await["approve"]["why"],
            json!("scenario checkout failed")
        );
        assert_eq!(t.runner.calls.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_broken_scenarios_json_holds_with_its_own_words_a_pass_that_throws_holds_with_fixed_ones()
    {
        let c = cmd("checkout", "e2e checkout");
        let bad = Rig::new(&[("checkout.md", &c)], Some(r#"{"timeout": 99999}"#));
        assert_eq!(
            bad.read("h1").await["approve"],
            json!({
                "head": "h1",
                "why": format!("{PASS_FAILED}: .canopy/scenarios.json: timeout must be at most 1800 seconds"),
                "by": "scenarios",
            })
        );
        assert!(bad.runner.calls.lock().unwrap().is_empty());

        let t = Rig::new(&[("checkout.md", &c)], None);
        *t.runner.throws.lock().unwrap() = true;
        t.read("h1").await;
        t.gate.idle().await;
        assert_eq!(
            t.w()["approve"],
            json!({ "head": "h1", "why": PASS_FAILED, "by": "scenarios" })
        );
        assert!(!t.w().to_string().contains("secret-folder"));
    }

    #[tokio::test]
    async fn a_judge_scenario_with_no_judge_holds_the_head_and_its_story_never_reaches_the_watch() {
        let t = Rig::new(
            &[(
                "refund.md",
                "---\nname: refund\nkind: judge\n---\nThe customer reads WHY-THE-REFUND-WENT in one line.\n",
            )],
            None,
        );
        t.read("h1").await;
        t.gate.idle().await;
        assert_eq!(
            t.w()["approve"],
            json!({ "head": "h1", "why": "scenario refund needs a judge: no gateway key", "by": "scenarios" })
        );
        assert!(!t.w().to_string().contains("WHY-THE-REFUND-WENT"));
    }
}
