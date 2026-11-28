//! `stalls.test.ts`: the hub over stand-ins. The watchdog hands back the
//! runs a step stops, once; each run's end settles when `end(id)` is called.

use super::*;
use canopy_core::runtypes::{FlowStepName, RunStatus};
use serde_json::json;
use tokio::sync::watch;

fn rec() -> Value {
    json!({ "id": "b1", "runId": "r1", "repoId": "api", "repoPath": "/r/api", "branch": "run/x-b1", "target": "main", "base": "c0", "dir": "/w/b1", "note": "fix it", "verb": "ask", "harness": "claude", "state": "working", "startedAt": 1 })
}

fn run(id: &str) -> Run {
    serde_json::from_value(json!({
        "id": id, "repoId": "api", "action": "ask", "verb": "ask", "progress": "asking",
        "expectsChange": true, "chat": false, "harness": "claude", "session": format!("s-{id}"),
        "note": "", "status": "stopped", "startedAt": 1, "steps": [], "prompt": null,
        "stall": { "warned": 1, "stopped": 2 },
        "branch": { "name": "run/x-b1", "target": "main", "base": "c0", "dir": "/w/b1", "state": "working", "origin": "b1" },
    }))
    .unwrap()
}

#[derive(Default)]
struct World {
    records: Mutex<HashMap<String, Value>>,
    stopping: Mutex<Vec<Run>>,
    ends: Mutex<HashMap<String, watch::Sender<bool>>>,
    resumed: Mutex<Vec<(Value, String)>>,
    carried: Mutex<Vec<(String, String)>>,
    left: Mutex<Vec<(String, String)>>,
    n: AtomicUsize,
    refuse: Option<String>,
}

impl World {
    fn end_of(&self, id: &str) -> watch::Sender<bool> {
        self.ends
            .lock()
            .unwrap()
            .entry(id.to_string())
            .or_insert_with(|| watch::channel(false).0)
            .clone()
    }
}

impl StallDeps for World {
    fn watchdog(&self, _now: i64, _after: i64) -> Vec<Run> {
        std::mem::take(&mut *self.stopping.lock().unwrap())
    }
    fn ended(&self, id: &str) -> Option<BoxFuture<'static, ()>> {
        let mut rx = self.end_of(id).subscribe();
        Some(Box::pin(async move {
            let _ = rx.wait_for(|v| *v).await;
        }))
    }
    fn record(&self, origin: &str) -> Option<Value> {
        self.records.lock().unwrap().get(origin).cloned()
    }
    fn count_stall(&self, origin: &str) -> f64 {
        let mut records = self.records.lock().unwrap();
        let Some(r) = records.get_mut(origin) else {
            return 0.0;
        };
        let n = r.get("stalls").and_then(Value::as_f64).unwrap_or(0.0) + 1.0;
        r["stalls"] = json!(n);
        n
    }
    fn resume(&self, rec: Value, message: String) -> BoxFuture<'static, Result<Run, String>> {
        if let Some(e) = self.refuse.clone() {
            return Box::pin(async move { Err(e) });
        }
        self.resumed.lock().unwrap().push((rec, message));
        let n = self.n.fetch_add(1, Ordering::SeqCst) + 1;
        let mut to = run(&format!("resumed{n}"));
        to.status = RunStatus::Working;
        Box::pin(async move { Ok(to) })
    }
    fn carried(&self, from: &Run, to: &Run) {
        self.carried
            .lock()
            .unwrap()
            .push((from.id.clone(), to.id.clone()));
    }
    fn left(&self, run: &Run, why: &str) {
        self.left
            .lock()
            .unwrap()
            .push((run.id.clone(), why.to_string()));
    }
    // co1 is a coordinator still going; any other parent has ended
    fn coordinator_active(&self, id: &str) -> bool {
        id == "co1"
    }
}

fn world(refuse: Option<&str>) -> (Arc<World>, Arc<StallHub>) {
    let w = Arc::new(World {
        refuse: refuse.map(String::from),
        ..World::default()
    });
    w.records.lock().unwrap().insert("b1".into(), rec());
    let hub = StallHub::new(w.clone(), None);
    (w, hub)
}

fn stall(w: &World, hub: &StallHub, r: Run) {
    *w.stopping.lock().unwrap() = vec![r];
    hub.tick(0);
}

fn end(w: &World, id: &str) {
    w.end_of(id).send_replace(true);
}

fn stalls_of(w: &World) -> Option<f64> {
    w.records.lock().unwrap()["b1"]
        .get("stalls")
        .and_then(Value::as_f64)
}

#[tokio::test]
async fn a_first_stall_on_a_branch_starting_at_once_resumed_once_the_runs_end_is_read_and_followed()
{
    let (w, hub) = world(None);
    stall(&w, &hub, run("r1"));
    assert!(hub.starting("r1"));
    assert!(w.resumed.lock().unwrap().is_empty());
    end(&w, "r1");
    hub.idle().await;
    let resumed = w.resumed.lock().unwrap().clone();
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0].1, stall_resume_message(STALL_AFTER));
    assert_eq!(
        *w.carried.lock().unwrap(),
        [("r1".to_string(), "resumed1".to_string())]
    );
    assert!(!hub.starting("r1"));
    assert_eq!(hub.latest("r1"), "resumed1");
    assert_eq!(stalls_of(&w), Some(1.0));
}

#[tokio::test]
async fn the_second_stall_on_the_branch_is_left_for_eric_not_resumed() {
    let (w, hub) = world(None);
    stall(&w, &hub, run("r1"));
    end(&w, "r1");
    hub.idle().await;
    stall(&w, &hub, run("resumed1"));
    assert!(!hub.starting("resumed1"));
    end(&w, "resumed1");
    hub.idle().await;
    assert_eq!(w.resumed.lock().unwrap().len(), 1);
    assert_eq!(
        *w.left.lock().unwrap(),
        [("resumed1".to_string(), stalled_why(StallLeft::Again, None))]
    );
    assert_eq!(stalls_of(&w), Some(2.0));
    // the chain still leads to the last run
    assert_eq!(hub.latest("r1"), "resumed1");
}

#[tokio::test]
async fn no_claude_session_to_resume_left_for_eric() {
    let (w, hub) = world(None);
    let mut r = run("r1");
    r.harness = "codex".into();
    stall(&w, &hub, r);
    end(&w, "r1");
    hub.idle().await;
    assert!(w.resumed.lock().unwrap().is_empty());
    assert_eq!(
        *w.left.lock().unwrap(),
        [("r1".to_string(), stalled_why(StallLeft::NoSession, None))]
    );
}

#[tokio::test]
async fn a_resume_that_will_not_start_is_left_for_eric_with_why_and_is_no_longer_starting() {
    let (w, hub) = world(Some("api is not in the tree"));
    stall(&w, &hub, run("r1"));
    end(&w, "r1");
    hub.idle().await;
    assert_eq!(
        *w.left.lock().unwrap(),
        [(
            "r1".to_string(),
            stalled_why(StallLeft::NotResumed, Some("api is not in the tree"))
        )]
    );
    assert!(!hub.starting("r1"));
    assert_eq!(hub.latest("r1"), "r1");
}

#[tokio::test]
async fn a_flows_step_and_a_checkout_job_are_only_stopped() {
    let (w, hub) = world(None);
    let mut f = run("f1");
    f.flow_step = Some(FlowStepName {
        workflow: "fix".into(),
        step: "Fix".into(),
        source: "bundled".into(),
    });
    stall(&w, &hub, f);
    let mut j = run("j1");
    j.branch = None;
    stall(&w, &hub, j);
    hub.idle().await;
    assert!(w.resumed.lock().unwrap().is_empty());
    assert!(w.left.lock().unwrap().is_empty());
    assert_eq!(stalls_of(&w), None);
}

#[tokio::test]
async fn a_runs_child_has_no_such_owner_so_the_watchdog_treats_it_as_any_branch_run() {
    let (w, hub) = world(None);
    let mut k = run("k1");
    k.parent = Some("p1".into());
    k.depth = Some(1);
    stall(&w, &hub, k);
    assert!(hub.starting("k1"));
    end(&w, "k1");
    hub.idle().await;
    assert_eq!(w.resumed.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_coordinators_child_and_a_groups_member_are_only_stopped_their_owner_reads_the_stop() {
    let (w, hub) = world(None);
    let mut c = run("c1");
    c.parent = Some("co1".into());
    stall(&w, &hub, c);
    let mut g = run("g1");
    g.group = Some("g1".into());
    stall(&w, &hub, g);
    assert_eq!((hub.starting("c1"), hub.starting("g1")), (false, false));
    hub.idle().await;
    assert!(w.resumed.lock().unwrap().is_empty());
    assert!(w.left.lock().unwrap().is_empty());
    assert_eq!(stalls_of(&w), None);
}

#[tokio::test]
async fn a_child_whose_coordinator_has_ended_has_no_owner_left_so_it_is_resumed_like_any_branch_run()
 {
    let (w, hub) = world(None);
    let mut c = run("c2");
    c.parent = Some("co2".into());
    stall(&w, &hub, c);
    assert!(hub.starting("c2"));
    end(&w, "c2");
    hub.idle().await;
    assert_eq!(w.resumed.lock().unwrap().len(), 1);
    assert_eq!(
        *w.carried.lock().unwrap(),
        [("c2".to_string(), "resumed1".to_string())]
    );
    assert_eq!(stalls_of(&w), Some(1.0));
}
