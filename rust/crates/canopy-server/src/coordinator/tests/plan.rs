//! `describe("the plan route")`.

use super::*;

#[tokio::test]
async fn adds_the_tasks_as_proposed_cards_numbered_per_coordinator_and_says_which() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    let first = fx
        .post(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "repo": "api", "action": "ask", "title": "  tidy  " }))] }),
        )
        .await;
    assert_eq!(first.0, 200);
    assert_eq!(first.1["ok"], json!(true));
    assert_eq!(ids(first.1["added"].as_array().unwrap()), ["t1", "t2"]);
    assert_eq!(
        Value::Array(fx.cards()).to_string(),
        json!([
            { "id": "t1", "title": "fix the login", "repo": "web", "note": "the login form drops the email", "action": "propose", "state": "proposed" },
            { "id": "t2", "title": "tidy", "repo": "api", "note": "the login form drops the email", "action": "ask", "state": "proposed" },
        ])
        .to_string()
    );
    let second = fx
        .post(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({}))] }),
        )
        .await;
    assert_eq!(ids(second.1["added"].as_array().unwrap()), ["t3"]);
    assert_eq!(fx.sent(), 2);
}

#[tokio::test]
async fn a_bad_plan_answers_400_with_the_reason_and_adds_nothing() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    assert_eq!(
        fx.post(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "repo": "mini:box" }))] })
        )
        .await,
        (
            400,
            json!({ "error": "tasks[1].repo: mini:box is on another host; a task runs in a local repo" })
        )
    );
    let nine: Vec<Value> = (0..9).map(|_| task(json!({}))).collect();
    assert_eq!(
        fx.post(&h, "plan", json!({ "run": "co1", "tasks": nine }))
            .await
            .1,
        json!({ "error": "at most 8 tasks per plan; this one has 9" })
    );
    assert!(fx.cards().is_empty());
}

#[tokio::test]
async fn a_coordinators_token_plans_for_its_own_run_only_and_may_leave_the_run_out() {
    let fx = Fx::new();
    fx.coordinator(json!({ "id": "co2", "repoId": "api" }));
    let h = hub(&fx, Over::default());
    let one = json!([task(json!({}))]);
    assert_eq!(
        fx.post_as(
            &h,
            "plan",
            json!({ "run": "co2", "tasks": one }),
            Some(&coord_caller(Some("co1")))
        )
        .await,
        (
            403,
            json!({ "error": "a coordinator's token plans for its own run only" })
        )
    );
    assert_eq!(
        fx.post_as(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": one }),
            Some(&coord_caller(None))
        )
        .await
        .0,
        403
    );
    assert!(fx.cards_of("co2").is_empty());
    assert_eq!(
        fx.post_as(
            &h,
            "plan",
            json!({ "tasks": one }),
            Some(&coord_caller(Some("co1")))
        )
        .await
        .0,
        200
    );
    assert_eq!(ids(&fx.cards_of("co1")), ["t1"]);
    // a page may post for any coordinator
    assert_eq!(
        fx.post(&h, "plan", json!({ "run": "co2", "tasks": one }))
            .await
            .0,
        200
    );
}

#[tokio::test]
async fn takes_a_plan_only_for_a_coordinator_still_going() {
    let fx = Fx::new();
    let mut r9 = fx.coordinator(json!({ "id": "r9" }));
    r9["action"] = json!("ask");
    fx.set_run(r9);
    fx.coordinator(json!({ "id": "co3", "status": "stopped" }));
    let h = hub(&fx, Over::default());
    let one = json!([task(json!({}))]);
    assert_eq!(
        fx.post(&h, "plan", json!({ "run": "nope", "tasks": one }))
            .await,
        (404, json!({ "error": "no run nope" }))
    );
    assert_eq!(
        fx.post(&h, "plan", json!({ "run": "r9", "tasks": one }))
            .await,
        (409, json!({ "error": "r9 is not a coordinator" }))
    );
    assert_eq!(
        fx.post(&h, "plan", json!({ "run": "co3", "tasks": one }))
            .await,
        (409, json!({ "error": "coordinator co3 has ended" }))
    );
    assert_eq!(
        fx.post(&h, "plan", json!({ "run": 7, "tasks": one })).await,
        (400, json!({ "error": "missing run" }))
    );
}

/// The method and the path's shape are the route's to refuse
/// (`coordroutes.rs`); the hub answers only the five words it knows.
#[tokio::test]
async fn answers_only_its_own_routes() {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    assert_eq!(h.answer("other", Some(b"{}"), Some(&page())).await, None);
    assert_eq!(h.answer("", Some(b"{}"), Some(&page())).await, None);
}

/// The read is `body::body_up_to`'s, which the route hands the hub's cap;
/// the hub answers what it read.
#[tokio::test]
async fn a_body_sent_in_chunks_which_names_no_length_is_read_no_further_than_the_cap() {
    struct Seen {
        sent: AtomicUsize,
        cancelled: std::sync::atomic::AtomicBool,
    }
    struct Chunks(Arc<Seen>);
    impl Drop for Chunks {
        fn drop(&mut self) {
            self.0.cancelled.store(true, Ordering::SeqCst);
        }
    }
    impl futures_util::Stream for Chunks {
        type Item = Result<Vec<u8>, std::io::Error>;
        fn poll_next(
            self: Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            if self.0.sent.load(Ordering::SeqCst) >= 1000 {
                return std::task::Poll::Ready(None);
            }
            self.0.sent.fetch_add(1, Ordering::SeqCst);
            std::task::Poll::Ready(Some(Ok(vec![32u8; 1024])))
        }
    }
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    let seen = Arc::new(Seen {
        sent: AtomicUsize::new(0),
        cancelled: std::sync::atomic::AtomicBool::new(false),
    });
    let body = axum::body::Body::from_stream(Chunks(seen.clone()));
    let read = crate::body::body_up_to(&axum::http::HeaderMap::new(), body, MAX_BODY).await;
    assert_eq!(read, None);
    assert_eq!(
        h.answer("plan", read.as_deref(), Some(&page())).await,
        Some((413, json!({ "error": "body too large" })))
    );
    // the cap is 256 chunks: the read stops just past it
    assert!(seen.cancelled.load(Ordering::SeqCst));
    assert!(seen.sent.load(Ordering::SeqCst) < MAX_BODY / 1024 + 10);
    assert!(fx.cards().is_empty());
}

#[tokio::test]
async fn a_removed_top_cards_number_is_never_given_again_the_runs_nextcard_names_the_next_one_and_a_plan_numbered_from_it_binds_after_as_the_brief_says()
 {
    let fx = Fx::new();
    let h = hub(&fx, Over::default());
    assert_eq!(fx.run("co1").unwrap().get("nextCard"), None);
    fx.post(
        &h,
        "plan",
        json!({ "run": "co1", "tasks": [task(json!({})), task(json!({ "title": "two" })), task(json!({ "title": "three" })), task(json!({ "title": "four" }))] }),
    )
    .await;
    assert_eq!(fx.run("co1").unwrap()["nextCard"], json!(5));
    assert_eq!(
        fx.post(
            &h,
            "tasks",
            json!({ "run": "co1", "id": "t4", "remove": true })
        )
        .await,
        (200, json!({ "ok": true, "removed": "t4" }))
    );
    // the board ends at t3, and the run still says t5
    assert_eq!(ids(&fx.cards()), ["t1", "t2", "t3"]);
    assert_eq!(fx.run("co1").unwrap()["nextCard"], json!(5));
    // C waits for B: from nextCard 5, A is t5, B t6 and C t7
    let got = fx
        .post(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({ "title": "A" })), task(json!({ "title": "B" })), task(json!({ "title": "C", "after": ["t6"] }))] }),
        )
        .await;
    assert_eq!(got.0, 200);
    let added: Vec<Value> = got.1["added"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            json!([
                t["id"],
                t["title"],
                t.get("after").cloned().unwrap_or(json!([]))
            ])
        })
        .collect();
    assert_eq!(
        Value::Array(added),
        json!([["t5", "A", []], ["t6", "B", []], ["t7", "C", ["t6"]]])
    );
    assert_eq!(fx.run("co1").unwrap()["nextCard"], json!(8));
    // the brief tells the coordinator to read it
    let brief = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../lib/coordinator.md"
    ))
    .unwrap();
    assert!(brief.contains("A plan's cards take numbers in order from `nextCard` on your run"));
}

#[tokio::test]
async fn a_hub_with_no_count_of_its_own_numbers_from_the_runs_nextcard_so_a_removed_number_stays_given()
 {
    let fx = Fx::new();
    fx.edit_run("co1", |co| {
        co["tasks"] = json!([{ "id": "t1", "title": "one", "repo": "web", "note": "n", "action": "ask", "state": "proposed" }]);
        co["nextCard"] = json!(4);
    });
    let h = hub(&fx, Over::default());
    let got = fx
        .post(
            &h,
            "plan",
            json!({ "run": "co1", "tasks": [task(json!({}))] }),
        )
        .await;
    assert_eq!(ids(got.1["added"].as_array().unwrap()), ["t4"]);
    assert_eq!(fx.run("co1").unwrap()["nextCard"], json!(5));
}
