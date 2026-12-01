//! A usage-limited child keeps its card while the branch is held.
use super::loadouts::{commit, driver, start_card};
use super::*;
use crate::keeper::testkit::until;
use std::path::Path;

struct Limited {
    coord: String,
    child: String,
    origin: String,
}

impl Limited {
    fn task(&self, s: &Up) -> Value {
        serde_json::to_value(s.state.runs.runner.get(&self.coord).unwrap()).unwrap()["tasks"][0]
            .clone()
    }

    async fn release(&self, s: &Up) -> (u16, String) {
        post(
            s.port,
            "/api/capacity/release",
            json!({"id":format!("card:{}:t1",self.coord)}),
            Some(&s.page),
        )
        .await
    }

    async fn refused(&self, s: &Up, why: &str) {
        let count = s.made.lock().unwrap().len();
        let (status, body) = self.release(s).await;
        assert_eq!((status, error_of(&body)), (409, why.to_owned()));
        let task = self.task(s);
        assert_eq!(task["state"], "running");
        assert_eq!(task["run"], self.child);
        assert_eq!(task["limited"], 0);
        assert!(
            task["outcome"]
                .as_str()
                .unwrap()
                .starts_with("waiting for capacity")
        );
        assert_eq!(s.made.lock().unwrap().len(), count);
    }
}

async fn limited(s: &Up) -> Limited {
    let mut deps = crate::capacity::CapacityDeps::new(
        s.state.events.clone(),
        &s.state.config_dir,
        Arc::new(|| Ok(canopy_core::capacity::normalize_capacity(None))),
    );
    deps.cli_readers.clear();
    deps.watch_files.clear();
    crate::branches::wire_capacity(&s.state, &mut deps);
    assert!(
        s.state
            .capacity
            .set(crate::capacity::CapacityHub::new(deps))
            .is_ok()
    );
    let (coord, task) = start_card(s, json!({})).await;
    let child = task["run"].as_str().unwrap().to_owned();
    let ctx = driver(s, &child).await.ctx();
    std::fs::write(Path::new(&ctx.cwd).join("work.txt"), "saved\n").unwrap();
    commit(&ctx.cwd, "card").await;
    ctx.result(
        canopy_core::runtypes::RunResult {
            text: String::new(),
            duration_ms: 1.,
            turns: 1.,
            ..Default::default()
        },
        Some("You've hit your usage limit".into()),
    );
    ctx.exited(DriveExit {
        code: Some(0),
        ..Default::default()
    });
    let id = coord["id"].as_str().unwrap();
    let card =
        || serde_json::to_value(s.state.runs.runner.get(id).unwrap()).unwrap()["tasks"][0].clone();
    until("coordinator to retain its limited child", async || {
        card()["limited"] == 0
            && s.state
                .runs
                .runner
                .get(&child)
                .unwrap()
                .branch
                .as_ref()
                .is_some_and(|b| b.state == canopy_core::runtypes::RunBranchState::Ready)
    })
    .await;
    Limited {
        coord: id.into(),
        child,
        origin: card()["branch"].as_str().unwrap().into(),
    }
}

#[tokio::test]
async fn resuming_a_limited_child_and_following_up_start_only_one_writer() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let child = limited(&s).await;
    let drivers = s.made.lock().unwrap().len();
    let (follow, _) = tokio::join!(
        post(
            s.port,
            "/api/landing/followup",
            json!({"id":child.origin,"note":"one way"}),
            Some(&s.page)
        ),
        child.release(&s)
    );
    if follow.0 != 201 {
        assert_eq!(
            (follow.0, error_of(&follow.1)),
            (409, canopy_core::landing::BRANCH_BUSY.into())
        );
    }
    until("card to adopt the writer", async || {
        child.task(&s)["run"] != child.child
    })
    .await;
    let run = child.task(&s)["run"].as_str().unwrap().to_owned();
    let _ = driver(&s, &run).await;
    assert_eq!(s.made.lock().unwrap().len(), drivers + 1);
    let working: Vec<_> = s
        .state
        .runs
        .runner
        .list()
        .into_iter()
        .filter(|r| {
            r.status == canopy_core::runtypes::RunStatus::Working
                && r.branch.as_ref().is_some_and(|b| b.origin == child.origin)
        })
        .map(|r| r.id)
        .collect();
    assert_eq!(working, [run]);
}

#[tokio::test]
async fn a_red_landing_entry_holds_a_limited_child() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let repo = Path::new(&s.state.root).join("app");
    std::fs::create_dir_all(repo.join(".canopy")).unwrap();
    std::fs::write(
        repo.join(".canopy/gates.json"),
        r#"{"gates":[{"name":"test","run":"false"}]}"#,
    )
    .unwrap();
    commit(repo.to_str().unwrap(), "red gate").await;
    let child = limited(&s).await;
    let (code, body) = post(
        s.port,
        "/api/landing/land",
        json!({"run":child.origin}),
        Some(&s.page),
    )
    .await;
    assert_eq!(code, 200, "{body}");
    until("branch sent back", async || {
        s.state.landing.info()["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["id"] == child.origin && e["state"] == "red")
    })
    .await;
    child
        .refused(
            &s,
            "it was sent back (red); fix it from the landing queue instead",
        )
        .await;
}

#[tokio::test]
async fn a_pr_watch_keeps_the_limited_child_waiting() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let child = limited(&s).await;
    let dir = Path::new(&s.state.config_dir).join("prs");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{}.json",child.origin)),json!({"id":child.origin,"runId":child.child,"number":7,"repoId":"app","slug":"o/r","state":{"status":"open"}}).to_string()).unwrap();
    s.state.prs.adopt_records().await;
    assert!(s.state.prs.holds(&child.origin));
    child.refused(&s, canopy_core::landing::PR_HELD).await;
}

#[tokio::test]
async fn a_full_set_of_branch_slots_keeps_the_limited_child_waiting() {
    let s = up(Some(FENCED), "enforce", ANY).await;
    let child = limited(&s).await;
    for note in ["one", "two", "three"] {
        let (status, body) = post(
            s.port,
            "/api/repos/run?id=app",
            json!({"action":"ask","note":note,"branch":true}),
            Some(&s.page),
        )
        .await;
        assert_eq!(status, 201, "{body}");
    }
    child
        .refused(&s, "app has 3 branch runs going; wait for one to end")
        .await;
}
