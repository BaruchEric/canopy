//! `src/server/collisions.test.ts`, case by case.

use super::*;
use canopy_core::landing::enqueue;
use std::time::Duration;

type GroupOf = Box<dyn Fn(&Value) -> Option<String> + Send + Sync>;

#[derive(Default)]
struct World {
    runs: Mutex<Vec<Value>>,
    notes: Mutex<Vec<(String, String)>>,
    says: Mutex<Vec<(String, String)>>,
    notices: Mutex<Vec<Value>>,
    published: Mutex<usize>,
    off: Mutex<bool>,
    refuse: Mutex<usize>,
    landing: Mutex<Value>,
    repo: Mutex<Repo>,
    remembered: Mutex<Vec<(String, Value)>>,
    group_of: Option<GroupOf>,
    /// say-off waits on this when set
    say_gate: Option<Arc<tokio::sync::Semaphore>>,
}

fn l<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap()
}

impl CollisionDeps for World {
    fn runs(&self) -> Vec<Value> {
        l(&self.runs).clone()
    }
    fn repo<'a>(&'a self, id: &'a str) -> Fut<'a, Option<Repo>> {
        Box::pin(async move { (id == "canopy").then(|| l(&self.repo).clone()) })
    }
    fn landing(&self) -> Value {
        l(&self.landing).clone()
    }
    fn note(&self, id: &str, text: &str) {
        l(&self.notes).push((id.into(), text.into()));
    }
    fn say(&self, id: &str, text: &str) -> Result<(), String> {
        let mut r = l(&self.refuse);
        if *r > 0 {
            *r -= 1;
            return Err("still replying".into());
        }
        l(&self.says).push((id.into(), text.into()));
        Ok(())
    }
    fn notify(&self, n: Map<String, Value>) {
        l(&self.notices).push(Value::Object(n));
    }
    fn publish(&self) {
        *l(&self.published) += 1;
    }
    fn remember_overlap(&self, origin: &str, with: &str, paths: &[String]) {
        l(&self.remembered).push((origin.into(), json!({ "with": with, "paths": paths })));
    }
    fn say_off<'a>(&'a self, _repo_path: &'a str) -> Fut<'a, bool> {
        Box::pin(async move {
            if let Some(g) = &self.say_gate {
                let _ = g.acquire().await;
            }
            *l(&self.off)
        })
    }
    fn group_of(&self, run: &Value) -> Option<String> {
        self.group_of.as_ref().and_then(|f| f(run))
    }
    fn now(&self) -> f64 {
        61_000.0
    }
}

fn world_with(w: World) -> (Arc<World>, Arc<CollisionHub>) {
    let w = Arc::new(w);
    *l(&w.landing) = json!({ "runs": [], "entries": [], "orphans": [] });
    *l(&w.repo) = Repo {
        id: "canopy".into(),
        name: "canopy".into(),
        path: "/r/canopy".into(),
        source: "root".into(),
        ..Default::default()
    };
    let hub = CollisionHub::new(w.clone());
    (w, hub)
}

fn world() -> (Arc<World>, Arc<CollisionHub>) {
    world_with(World::default())
}

async fn see(w: &World, hub: &CollisionHub, r: Value) -> Value {
    {
        let mut runs = l(&w.runs);
        match runs.iter_mut().find(|x| x["id"] == r["id"]) {
            Some(slot) => *slot = r.clone(),
            None => runs.push(r.clone()),
        }
    }
    hub.on_run(&r).await;
    r
}

/// lets a say's task run
async fn settle() {
    tokio::time::sleep(Duration::from_millis(20)).await;
}

fn edit(id: &str, paths: &[&str]) -> Value {
    let mut tool = json!({ "name": "Edit", "title": format!("edit {}", paths.first().unwrap_or(&"")), "status": "ok" });
    if !paths.is_empty() {
        tool["paths"] = json!(paths);
    }
    json!({ "id": id, "at": 1, "kind": "tool", "tool": tool })
}

fn branch(id: &str) -> Value {
    json!({ "name": format!("run/x-{id}"), "target": "main", "base": "b0", "dir": format!("/w/{id}"), "state": "working", "origin": id })
}

fn run(id: &str, steps: Vec<Value>, over: Value) -> Value {
    let mut r = json!({ "id": id, "repoId": "canopy", "action": "propose", "verb": "Plan, then build", "progress": "", "expectsChange": true, "chat": false, "harness": "claude", "note": format!("work {id}"), "status": "working", "startedAt": 1_000, "steps": steps, "prompt": null, "branch": branch(id) });
    for (k, v) in over.as_object().cloned().unwrap_or_default() {
        if v.is_null() {
            r.as_object_mut().unwrap().shift_remove(&k);
        } else {
            r[&k] = v;
        }
    }
    r
}

fn chat(id: &str, steps: Vec<Value>, status: &str, over: Value) -> Value {
    let mut o = json!({ "chat": true, "verb": "chat", "branch": null, "status": status });
    for (k, v) in over.as_object().cloned().unwrap_or_default() {
        o[&k] = v;
    }
    run(id, steps, o)
}

fn notes(w: &World) -> Vec<(String, String)> {
    l(&w.notes).clone()
}

fn says(w: &World) -> Vec<(String, String)> {
    l(&w.says).clone()
}

fn pair(a: &str, b: &str) -> (String, String) {
    (a.into(), b.into())
}

fn ids(hub: &CollisionHub) -> Vec<String> {
    let mut v: Vec<String> = hub.list().iter().map(|c| field(c, "id")).collect();
    v.sort();
    v
}

fn files(paths: &[&str]) -> Vec<canopy_core::types::RepoFile> {
    paths
        .iter()
        .map(|p| {
            serde_json::from_value(json!({ "path": p, "index": ".", "worktree": "M", "untracked": false, "conflicted": false })).unwrap()
        })
        .collect()
}

fn status_with(paths: &[&str]) -> canopy_core::types::RepoStatus {
    serde_json::from_value(json!({ "branch": "main", "upstream": null, "ahead": 0, "behind": 0, "files": [], "lastCommit": null, "user": null }))
        .map(|mut s: canopy_core::types::RepoStatus| {
            s.files = files(paths);
            s
        })
        .unwrap()
}

fn rec(id: &str, run_id: &str, over: Value) -> Value {
    let mut r = json!({ "id": id, "runId": run_id, "repoId": "canopy", "repoPath": "/r/canopy", "branch": format!("run/x-{id}"), "target": "main", "base": "b0", "dir": format!("/w/{id}"), "note": "n", "verb": "Ask", "harness": "claude", "state": "ready", "startedAt": 1, "review": { "verdict": "land", "files": [{ "path": "x.ts", "cls": "logic" }], "base": "b", "head": "h", "at": 1 } });
    for (k, v) in over.as_object().cloned().unwrap_or_default() {
        r[&k] = v;
    }
    r
}

fn queued(rec: &Value) -> Value {
    json!({ "runs": [rec], "entries": enqueue(&[], rec, 1.0, None, &[]).unwrap(), "orphans": [] })
}

#[tokio::test]
async fn a_note_on_each_from_its_own_side_one_notice_the_list_and_a_second_note_only_after_five_more_paths()
 {
    let (w, hub) = world();
    see(&w, &hub, run("a", vec![edit("1", &["x.ts"])], json!({}))).await;
    see(
        &w,
        &hub,
        run("b", vec![edit("1", &["x.ts", "y.ts"])], json!({})),
    )
    .await;
    assert_eq!(
        notes(&w),
        vec![
            pair("b", "also being edited by Plan, then build run a: x.ts"),
            pair("a", "also being edited by Plan, then build run b: x.ts"),
        ]
    );
    assert_eq!(
        l(&w.notices).clone(),
        vec![
            json!({ "entry": "b", "repoId": "canopy", "branch": "run/x-b", "note": "work b", "kind": "collision", "why": "run/x-b and run/x-a both edit x.ts" })
        ]
    );
    assert_eq!(
        hub.list(),
        vec![
            json!({ "id": "a+b", "repoId": "canopy", "run": "b", "name": "run/x-b", "with": { "kind": "run", "run": "a", "verb": "Plan, then build", "name": "run/x-a" }, "paths": ["x.ts"], "at": 61_000 })
        ]
    );
    assert_eq!(*l(&w.published), 1);
    see(
        &w,
        &hub,
        run(
            "a",
            vec![edit("1", &["x.ts"]), edit("2", &["y.ts"])],
            json!({}),
        ),
    )
    .await;
    assert_eq!(notes(&w).len(), 2);
    assert_eq!(hub.list()[0]["paths"], json!(["x.ts", "y.ts"]));
    see(
        &w,
        &hub,
        run(
            "a",
            vec![
                edit("1", &["x.ts"]),
                edit("2", &["y.ts"]),
                edit("3", &["p1", "p2", "p3", "p4"]),
            ],
            json!({}),
        ),
    )
    .await;
    see(
        &w,
        &hub,
        run(
            "b",
            vec![
                edit("1", &["x.ts", "y.ts"]),
                edit("2", &["p1", "p2", "p3", "p4"]),
            ],
            json!({}),
        ),
    )
    .await;
    assert_eq!(
        notes(&w)[2..].to_vec(),
        vec![
            pair(
                "b",
                "also being edited by Plan, then build run a: p1, p2, p3, p4, x.ts and 1 more"
            ),
            pair(
                "a",
                "also being edited by Plan, then build run b: p1, p2, p3, p4, x.ts and 1 more"
            ),
        ]
    );
    assert_eq!(l(&w.notices).len(), 1);
    assert!(says(&w).is_empty());
    let mut working: Vec<String> = hub
        .working("canopy")
        .iter()
        .map(|t| t.run.clone())
        .collect();
    working.sort();
    assert_eq!(working, vec!["a", "b"]);
}

#[tokio::test]
async fn a_pair_goes_when_a_run_ends_a_run_first_seen_with_many_steps_starts_whole() {
    let (w, hub) = world();
    see(
        &w,
        &hub,
        run(
            "a",
            vec![
                edit("1", &["x.ts"]),
                edit("2", &["y.ts"]),
                edit("3", &["z.ts"]),
            ],
            json!({}),
        ),
    )
    .await;
    assert_eq!(hub.working("canopy")[0].paths, vec!["x.ts", "y.ts", "z.ts"]);
    see(&w, &hub, run("b", vec![edit("1", &["z.ts"])], json!({}))).await;
    assert_eq!(hub.list().len(), 1);
    see(
        &w,
        &hub,
        run("a", vec![], json!({ "status": "done", "endedAt": 2_000 })),
    )
    .await;
    assert!(hub.list().is_empty());
    let left: Vec<String> = hub
        .working("canopy")
        .iter()
        .map(|t| t.run.clone())
        .collect();
    assert_eq!(left, vec!["b"]);
    see(
        &w,
        &hub,
        run(
            "b",
            vec![],
            json!({ "status": "limited", "endedAt": 3_000 }),
        ),
    )
    .await;
    assert!(hub.working("canopy").is_empty());
}

#[tokio::test]
async fn the_group_hook_two_runs_of_one_group_never_collide() {
    let (w, hub) = world_with(World {
        group_of: Some(Box::new(|r| {
            let n = field(r, "note");
            (n == "work a" || n == "work b").then(|| "g-1".to_string())
        })),
        ..World::default()
    });
    for id in ["a", "b", "c"] {
        see(&w, &hub, run(id, vec![edit("1", &["x.ts"])], json!({}))).await;
    }
    assert_eq!(ids(&hub), vec!["a+c", "b+c"]);
}

#[tokio::test]
async fn two_runs_in_one_checkout_are_told_by_name_and_a_name_that_arrives_late_is_used() {
    let (w, hub) = world();
    see(
        &w,
        &hub,
        chat("c", vec![], "idle", json!({ "name": "peer sync" })),
    )
    .await;
    see(
        &w,
        &hub,
        run("j", vec![], json!({ "verb": "ask", "branch": null })),
    )
    .await;
    see(
        &w,
        &hub,
        run(
            "j",
            vec![edit("1", &["x.ts"])],
            json!({ "verb": "ask", "branch": null, "name": "slow build" }),
        ),
    )
    .await;
    assert!(hub.list().is_empty());
    see(
        &w,
        &hub,
        chat(
            "c",
            vec![edit("1", &["x.ts"])],
            "idle",
            json!({ "name": "peer sync" }),
        ),
    )
    .await;
    settle().await;
    assert_eq!(
        hub.list()[0]["with"],
        json!({ "kind": "run", "run": "j", "verb": "ask", "name": "ask \"slow build\"", "shared": true })
    );
    assert_eq!(
        notes(&w),
        vec![
            pair(
                "c",
                "also being edited in this checkout by ask \"slow build\": x.ts"
            ),
            pair(
                "j",
                "also being edited in this checkout by chat \"peer sync\": x.ts"
            ),
        ]
    );
    assert_eq!(
        says(&w),
        vec![pair(
            "c",
            "canopy: another run in this checkout (ask \"slow build\", started 1m) has edited these files: <<< x.ts >>>. Read a file again before you change it, and leave the other run's changes in place."
        )]
    );
    see(&w, &hub, run("b", vec![edit("1", &["x.ts"])], json!({}))).await;
    assert!(
        notes(&w)
            .last()
            .unwrap()
            .1
            .starts_with("also being edited by ")
    );
}

#[tokio::test]
async fn an_idle_chat_hears_it_once_a_working_one_at_its_next_idle_while_the_pair_stands_and_a_refused_say_stays_pending()
 {
    let (w, hub) = world();
    see(
        &w,
        &hub,
        chat("c", vec![edit("1", &["x.ts"])], "idle", json!({})),
    )
    .await;
    see(&w, &hub, run("a", vec![edit("1", &["x.ts"])], json!({}))).await;
    settle().await;
    assert_eq!(
        says(&w),
        vec![pair(
            "c",
            "canopy: another run (Plan, then build, started 1m) has edited these files since you started: <<< x.ts >>>. Carry on; the queue rebases when you land."
        )]
    );
    see(
        &w,
        &hub,
        run(
            "a",
            vec![edit("1", &["x.ts"]), edit("2", &["y.ts"])],
            json!({}),
        ),
    )
    .await;
    assert_eq!(says(&w).len(), 1);
    see(
        &w,
        &hub,
        chat("d", vec![edit("1", &["q.ts"])], "working", json!({})),
    )
    .await;
    see(&w, &hub, run("b", vec![edit("1", &["q.ts"])], json!({}))).await;
    assert_eq!(says(&w).len(), 1);
    *l(&w.refuse) = 1;
    see(
        &w,
        &hub,
        chat("d", vec![edit("1", &["q.ts"])], "idle", json!({})),
    )
    .await;
    settle().await;
    assert_eq!(says(&w).len(), 1);
    see(
        &w,
        &hub,
        chat("d", vec![edit("1", &["q.ts"])], "idle", json!({})),
    )
    .await;
    settle().await;
    assert_eq!(says(&w)[1].0, "d");
    see(
        &w,
        &hub,
        chat("e", vec![edit("1", &["r.ts"])], "working", json!({})),
    )
    .await;
    see(&w, &hub, run("f", vec![edit("1", &["r.ts"])], json!({}))).await;
    see(
        &w,
        &hub,
        run("f", vec![], json!({ "status": "done", "endedAt": 2_000 })),
    )
    .await;
    see(
        &w,
        &hub,
        chat("e", vec![edit("1", &["r.ts"])], "idle", json!({})),
    )
    .await;
    settle().await;
    assert_eq!(says(&w).len(), 2);
}

#[tokio::test]
async fn an_async_say_off_check_rechecks_the_idle_state_before_speaking_and_keeps_the_pending_pair()
{
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let (w, hub) = world_with(World {
        say_gate: Some(gate.clone()),
        ..World::default()
    });
    see(
        &w,
        &hub,
        chat("c", vec![edit("1", &["x.ts"])], "idle", json!({})),
    )
    .await;
    see(&w, &hub, run("a", vec![edit("1", &["x.ts"])], json!({}))).await;
    see(
        &w,
        &hub,
        chat("c", vec![edit("1", &["x.ts"])], "working", json!({})),
    )
    .await;
    settle().await;
    gate.add_permits(100);
    settle().await;
    assert!(says(&w).is_empty());
    see(
        &w,
        &hub,
        chat("c", vec![edit("1", &["x.ts"])], "idle", json!({})),
    )
    .await;
    settle().await;
    assert_eq!(says(&w).len(), 1);
}

#[tokio::test]
async fn collision_say_off_the_notes_and_the_notice_stay_the_say_goes() {
    let (w, hub) = world();
    *l(&w.off) = true;
    see(
        &w,
        &hub,
        chat("c", vec![edit("1", &["x.ts"])], "idle", json!({})),
    )
    .await;
    see(&w, &hub, run("a", vec![edit("1", &["x.ts"])], json!({}))).await;
    settle().await;
    assert_eq!(notes(&w).len(), 2);
    assert_eq!(l(&w.notices).len(), 1);
    assert!(says(&w).is_empty());
}

#[tokio::test]
async fn a_coordinator_hears_that_two_of_its_children_collide() {
    let (w, hub) = world();
    see(
        &w,
        &hub,
        chat(
            "p",
            vec![],
            "idle",
            json!({ "action": "coordinate", "verb": "coordinate" }),
        ),
    )
    .await;
    see(
        &w,
        &hub,
        run("a", vec![edit("1", &["x.ts"])], json!({ "parent": "p" })),
    )
    .await;
    see(
        &w,
        &hub,
        run("b", vec![edit("1", &["x.ts"])], json!({ "parent": "p" })),
    )
    .await;
    settle().await;
    assert_eq!(
        says(&w),
        vec![pair(
            "p",
            "canopy: two of your runs (run/x-b and run/x-a) edit the same files: <<< x.ts >>>. Carry on or re-plan; nothing is held."
        )]
    );
}

fn remembered(w: &World) -> Vec<(String, Value)> {
    l(&w.remembered).clone()
}

#[tokio::test]
async fn remembers_both_branch_sides_of_a_live_overlap_ignores_repeats_and_never_records_checkout_overlap()
 {
    let (w, hub) = world();
    see(&w, &hub, run("a", vec![edit("1", &["x.ts"])], json!({}))).await;
    see(&w, &hub, run("b", vec![edit("1", &["x.ts"])], json!({}))).await;
    assert_eq!(
        remembered(&w),
        vec![
            (
                "b".to_string(),
                json!({ "with": "run/x-a", "paths": ["x.ts"] })
            ),
            (
                "a".to_string(),
                json!({ "with": "run/x-b", "paths": ["x.ts"] })
            ),
        ]
    );
    let publishes = *l(&w.published);
    see(&w, &hub, run("b", vec![edit("1", &["x.ts"])], json!({}))).await;
    assert_eq!(remembered(&w).len(), 2);
    assert_eq!(*l(&w.published), publishes);
    see(
        &w,
        &hub,
        run(
            "a",
            vec![edit("1", &["x.ts"]), edit("2", &["y.ts"])],
            json!({}),
        ),
    )
    .await;
    see(
        &w,
        &hub,
        run(
            "b",
            vec![edit("1", &["x.ts"]), edit("2", &["y.ts"])],
            json!({}),
        ),
    )
    .await;
    let r = remembered(&w);
    assert_eq!(
        r[r.len() - 2..].to_vec(),
        vec![
            (
                "b".to_string(),
                json!({ "with": "run/x-a", "paths": ["x.ts", "y.ts"] })
            ),
            (
                "a".to_string(),
                json!({ "with": "run/x-b", "paths": ["x.ts", "y.ts"] })
            ),
        ]
    );
    let (gp, gr) = (*l(&w.published), r.len());
    see(
        &w,
        &hub,
        run(
            "b",
            vec![edit("1", &["x.ts"]), edit("2", &["y.ts"])],
            json!({}),
        ),
    )
    .await;
    assert_eq!(remembered(&w).len(), gr);
    assert_eq!(*l(&w.published), gp);
    l(&w.repo).status = Some(status_with(&["x.ts"]));
    let repo = l(&w.repo).clone();
    hub.on_repo(&repo);
    assert_eq!(remembered(&w).len(), gr);
}

#[tokio::test]
async fn remembers_a_live_run_against_a_ready_branch_on_both_landing_records() {
    let (w, hub) = world();
    *l(&w.landing) = queued(&rec("q", "r-q", json!({})));
    see(&w, &hub, run("a", vec![edit("1", &["x.ts"])], json!({}))).await;
    assert_eq!(
        remembered(&w),
        vec![
            (
                "a".to_string(),
                json!({ "with": "run/x-q", "paths": ["x.ts"] })
            ),
            (
                "q".to_string(),
                json!({ "with": "run/x-a", "paths": ["x.ts"] })
            ),
        ]
    );
}

#[tokio::test]
async fn a_live_overlap_follows_a_run_into_its_ready_landing_record() {
    let (w, hub) = world();
    see(&w, &hub, run("a", vec![edit("a1", &["x.ts"])], json!({}))).await;
    see(&w, &hub, run("b", vec![edit("b1", &["x.ts"])], json!({}))).await;
    assert_eq!(hub.list()[0]["with"]["kind"], json!("run"));
    let r = rec(
        "b",
        "b",
        json!({ "note": "work b", "verb": "Plan, then build", "branch": "run/x-b" }),
    );
    see(
        &w,
        &hub,
        run("b", vec![], json!({ "status": "done", "endedAt": 2_000 })),
    )
    .await;
    assert!(hub.list().is_empty());
    *l(&w.landing) = queued(&r);
    let info = l(&w.landing).clone();
    hub.on_landing(&info).await;
    assert_eq!(ids(&hub), vec!["a+branch:b"]);
    assert_eq!(
        l(&w.notices).last().unwrap()["why"],
        json!("run/x-a and run/x-b both edit x.ts")
    );
}

#[tokio::test]
async fn a_queued_branchs_sorted_files_never_a_fix_it_runs_own_branch_and_the_pair_goes_when_the_branch_lands()
 {
    let (w, hub) = world();
    *l(&w.landing) = queued(&rec("q", "r-q", json!({})));
    see(&w, &hub, run("a", vec![edit("1", &["x.ts"])], json!({}))).await;
    assert_eq!(
        hub.list(),
        vec![
            json!({ "id": "a+branch:q", "repoId": "canopy", "run": "a", "name": "run/x-a", "with": { "kind": "branch", "origin": "q", "branch": "run/x-q" }, "paths": ["x.ts"], "at": 61_000 })
        ]
    );
    assert_eq!(
        notes(&w),
        vec![pair("a", "also in queued branch run/x-q: x.ts")]
    );
    assert_eq!(
        l(&w.notices)[0]["why"],
        json!("run/x-a and run/x-q both edit x.ts")
    );
    let mut b = branch("q");
    b["name"] = json!("run/x-q");
    see(
        &w,
        &hub,
        run("fix1", vec![edit("1", &["x.ts"])], json!({ "branch": b })),
    )
    .await;
    assert_eq!(ids(&hub), vec!["a+branch:q", "a+fix1"]);
    see(
        &w,
        &hub,
        run(
            "fix1",
            vec![],
            json!({ "status": "done", "endedAt": 2_000, "branch": b }),
        ),
    )
    .await;
    assert_eq!(ids(&hub), vec!["a+branch:q"]);
    let mut info = l(&w.landing).clone();
    info["entries"][0]["state"] = json!("landed");
    *l(&w.landing) = info.clone();
    hub.on_landing(&info).await;
    assert!(hub.list().is_empty());
    assert_eq!(*l(&w.published), 4);
}

#[tokio::test]
async fn a_held_judge_entry_remains_a_queued_branch_for_collision_warnings() {
    let (w, hub) = world();
    let mut info = queued(&rec("q", "r-q", json!({})));
    info["entries"][0]["state"] = json!("judge");
    *l(&w.landing) = info;
    see(&w, &hub, run("a", vec![edit("1", &["x.ts"])], json!({}))).await;
    assert_eq!(ids(&hub), vec!["a+branch:q"]);
}

#[tokio::test]
async fn the_checkouts_uncommitted_files_overlap_branch_runs_never_the_checkouts_own_run() {
    let (w, hub) = world();
    l(&w.repo).status = Some(status_with(&["x.ts"]));
    see(&w, &hub, run("a", vec![edit("1", &["x.ts"])], json!({}))).await;
    assert_eq!(
        hub.list(),
        vec![
            json!({ "id": "a+checkout", "repoId": "canopy", "run": "a", "name": "run/x-a", "with": { "kind": "checkout" }, "paths": ["x.ts"], "at": 61_000 })
        ]
    );
    assert_eq!(
        notes(&w),
        vec![pair(
            "a",
            "also changed in the main checkout, uncommitted: x.ts"
        )]
    );
    assert_eq!(
        l(&w.notices)[0]["why"],
        json!("your uncommitted changes to x.ts overlap run/x-a; the landing will wait for them")
    );
    see(
        &w,
        &hub,
        run(
            "k",
            vec![edit("1", &["x.ts"])],
            json!({ "branch": null, "verb": "Ask" }),
        ),
    )
    .await;
    assert_eq!(ids(&hub), vec!["a+checkout", "a+k"]);
    l(&w.repo).status = Some(status_with(&[]));
    let repo = l(&w.repo).clone();
    hub.on_repo(&repo);
    assert_eq!(ids(&hub), vec!["a+k"]);
}

#[tokio::test]
async fn same_group_overlap_stays_suppressed_as_a_live_sibling_becomes_ready_and_queued_other_groups_still_warn()
 {
    let (w, hub) = world_with(World {
        group_of: Some(Box::new(|r| {
            r.get("group").and_then(Value::as_str).map(String::from)
        })),
        ..World::default()
    });
    let a = run("a", vec![edit("1", &["x.ts"])], json!({ "group": "g-one" }));
    let b = run("b", vec![edit("1", &["x.ts"])], json!({ "group": "g-one" }));
    see(&w, &hub, a.clone()).await;
    see(&w, &hub, b.clone()).await;
    assert!(hub.list().is_empty());
    let r = rec("b", "b", json!({ "group": "g-one" }));
    let mut done = b.clone();
    done["status"] = json!("done");
    see(&w, &hub, done).await;
    *l(&w.landing) = json!({ "runs": [r.clone()], "entries": [], "orphans": [] });
    let info = l(&w.landing).clone();
    hub.on_landing(&info).await;
    assert!(hub.list().is_empty());
    assert!(notes(&w).is_empty());
    assert!(l(&w.notices).is_empty());
    assert!(remembered(&w).is_empty());
    let entries = enqueue(&[], &r, 1.0, None, &hub.working("canopy")).unwrap();
    assert!(entries[0].get("overlap").is_none());
    let mut info = l(&w.landing).clone();
    info["entries"] = json!(entries);
    *l(&w.landing) = info.clone();
    hub.on_landing(&info).await;
    assert!(hub.list().is_empty());
    let mut other = a.clone();
    other["group"] = json!("g-other");
    see(&w, &hub, other).await;
    assert_eq!(hub.list().len(), 1);
    assert_eq!(
        notes(&w),
        vec![pair("a", "also in queued branch run/x-b: x.ts")]
    );
    assert_eq!(l(&w.notices).len(), 1);
    assert_eq!(
        enqueue(&[], &r, 2.0, None, &hub.working("canopy")).unwrap()[0]["overlap"],
        json!({ "with": "run/x-a", "paths": ["x.ts"] })
    );
}

#[tokio::test]
async fn enqueue_suppresses_a_ready_records_same_group_overlap_and_retains_an_unrelated_overlap() {
    let (w, hub) = world_with(World {
        group_of: Some(Box::new(|r| {
            r.get("group").and_then(Value::as_str).map(String::from)
        })),
        ..World::default()
    });
    see(
        &w,
        &hub,
        run("a", vec![edit("1", &["x.ts"])], json!({ "group": "g-one" })),
    )
    .await;
    let r = rec("b", "b", json!({ "group": "g-one" }));
    assert!(
        enqueue(&[], &r, 1.0, None, &hub.working("canopy")).unwrap()[0]
            .get("overlap")
            .is_none()
    );
    let mut two = r.clone();
    two["group"] = json!("g-two");
    assert_eq!(
        enqueue(&[], &two, 1.0, None, &hub.working("canopy")).unwrap()[0]["overlap"],
        json!({ "with": "run/x-a", "paths": ["x.ts"] })
    );
}
