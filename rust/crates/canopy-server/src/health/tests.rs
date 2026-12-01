//! server/health.test.ts, case by case, on real timers with the test's
//! short timings.

use super::*;
use canopy_core::health::HEAL_MAX;
use std::sync::atomic::{AtomicUsize, Ordering};

const T: HealthTimings = HealthTimings {
    base: 5.0,
    cap: 20.0,
    reset_after: 300_000.0,
    heal_max: HEAL_MAX,
};

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

async fn sleep(n: u64) {
    tokio::time::sleep(ms(n)).await;
}

struct Hub {
    h: Arc<HealthHub>,
    rx: broadcast::Receiver<String>,
}

impl Drop for Hub {
    fn drop(&mut self) {
        self.h.stop();
    }
}

fn hub_with(on_gave_up: Option<GaveUpFn>) -> Hub {
    let (tx, rx) = broadcast::channel(64);
    let h = HealthHub::new(HubDeps {
        timings: T,
        debounce: ms(5),
        on_gave_up,
        ..HubDeps::new(tx, None)
    });
    Hub { h, rx }
}

fn hub() -> Hub {
    hub_with(None)
}

fn def(heal: HealMode) -> CheckDef {
    CheckDef::fed("canopy:x", "x", HealthScope::Canopy, heal)
}

fn probe_of(
    f: impl Fn() -> BoxFuture<'static, Result<ProbeResult, String>> + Send + Sync + 'static,
) -> Option<ProbeFn> {
    Some(Arc::new(f))
}

fn ok() -> ProbeResult {
    ProbeResult::Ok { detail: None }
}

fn down(why: &str) -> ProbeResult {
    ProbeResult::Down {
        why: why.into(),
        detail: None,
    }
}

fn frames(rx: &mut broadcast::Receiver<String>) -> usize {
    let mut n = 0;
    while let Ok(f) = rx.try_recv() {
        if f.starts_with(r#"{"type":"health""#) {
            n += 1;
        }
    }
    n
}

fn state(h: &HealthHub) -> HealthState {
    h.get("canopy:x").map_or(HealthState::Unknown, |c| c.state)
}

/// Waits until `done` holds, for two seconds at most. The TypeScript tests
/// sleep a fixed few milliseconds, which Bun's one thread always meets; on a
/// busy machine at four test threads a probe or a heal has taken longer.
/// A check that something does not happen keeps its fixed sleep.
async fn until(done: impl Fn() -> bool) {
    for _ in 0..400 {
        if done() {
            return;
        }
        sleep(5).await;
    }
}

#[tokio::test]
async fn a_report_shows_in_the_list() {
    let Hub { h, .. } = &hub();
    h.add(def(HealMode::None));
    h.report("canopy:x", ok());
    assert_eq!(h.list().len(), 1);
    assert_eq!(state(h), HealthState::Ok);
}

#[tokio::test]
async fn a_report_for_an_unknown_id_is_ignored() {
    let Hub { h, .. } = &hub();
    h.report("nope", ok());
    assert!(h.list().is_empty());
}

#[tokio::test]
async fn the_event_goes_out_once_for_two_identical_reports() {
    let mut x = hub();
    x.h.add(def(HealMode::None));
    x.h.report("canopy:x", ok());
    sleep(20).await;
    x.h.report("canopy:x", ok());
    sleep(20).await;
    assert_eq!(frames(&mut x.rx), 1);
}

#[tokio::test]
async fn a_heal_on_a_fed_check_waits_for_the_next_report() {
    let Hub { h, .. } = &hub();
    let heals = Arc::new(AtomicUsize::new(0));
    let n = heals.clone();
    h.add(CheckDef {
        do_heal: Some(Heal::Run(Arc::new(move || {
            n.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }))),
        ..def(HealMode::Auto)
    });
    h.report("canopy:x", down("gone"));
    until(|| heals.load(Ordering::SeqCst) >= 1).await;
    // no second heal comes on its own
    sleep(20).await;
    assert_eq!(heals.load(Ordering::SeqCst), 1);
    h.report("canopy:x", down("still"));
    assert_eq!(h.get("canopy:x").map(|c| c.fails), Some(1));
    until(|| heals.load(Ordering::SeqCst) >= 2).await;
    assert_eq!(heals.load(Ordering::SeqCst), 2);
    h.report("canopy:x", ok());
    assert_eq!(state(h), HealthState::Ok);
}

#[tokio::test]
async fn probes_at_once_and_then_every_interval_never_two_at_a_time() {
    let Hub { h, .. } = &hub();
    let calls = Arc::new(AtomicUsize::new(0));
    let running = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let (c, r, m) = (calls.clone(), running.clone(), most.clone());
    h.add(CheckDef {
        every: Some(ms(10)),
        probe: probe_of(move || {
            let (c, r, m) = (c.clone(), r.clone(), m.clone());
            Box::pin(async move {
                c.fetch_add(1, Ordering::SeqCst);
                let now = r.fetch_add(1, Ordering::SeqCst) + 1;
                m.fetch_max(now, Ordering::SeqCst);
                sleep(35).await;
                r.fetch_sub(1, Ordering::SeqCst);
                Ok(ok())
            })
        }),
        ..def(HealMode::None)
    });
    sleep(5).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    sleep(100).await;
    assert_eq!(most.load(Ordering::SeqCst), 1);
    let n = calls.load(Ordering::SeqCst);
    assert!((2..=3).contains(&n), "{n} probes");
}

#[tokio::test]
async fn a_hanging_probe_fails_at_its_timeout_and_the_next_tick_still_runs() {
    let Hub { h, .. } = &hub();
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    h.add(CheckDef {
        every: Some(ms(30)),
        timeout: Some(ms(10)),
        probe: probe_of(move || {
            c.fetch_add(1, Ordering::SeqCst);
            Box::pin(futures_util::future::pending())
        }),
        ..def(HealMode::None)
    });
    until(|| state(h) == HealthState::Down).await;
    let c = h.get("canopy:x").expect("the check");
    assert_eq!(
        (c.state, c.why.as_deref()),
        (HealthState::Down, Some("timed out"))
    );
    until(|| calls.load(Ordering::SeqCst) >= 2).await;
    assert!(calls.load(Ordering::SeqCst) >= 2);
}

#[tokio::test]
async fn a_probe_that_throws_fails_with_its_words() {
    let Hub { h, .. } = &hub();
    h.add(CheckDef {
        every: Some(ms(1000)),
        probe: probe_of(|| Box::pin(async { Err("boom".into()) })),
        ..def(HealMode::None)
    });
    until(|| state(h) == HealthState::Down).await;
    let c = h.get("canopy:x").expect("the check");
    assert_eq!(
        (c.state, c.why.as_deref()),
        (HealthState::Down, Some("boom"))
    );
}

#[tokio::test]
async fn an_auto_check_heals_and_comes_back() {
    let Hub { h, .. } = &hub();
    let up = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // the heal waits for the test to look, so the healing state is seen
    let gate = Arc::new(tokio::sync::Notify::new());
    let (u, g) = (up.clone(), gate.clone());
    let u2 = up.clone();
    h.add(CheckDef {
        every: Some(ms(1000)),
        probe: probe_of(move || {
            let up = u2.load(Ordering::SeqCst);
            Box::pin(async move { Ok(if up { ok() } else { down("gone") }) })
        }),
        do_heal: Some(Heal::Run(Arc::new(move || {
            let (u, g) = (u.clone(), g.clone());
            Box::pin(async move {
                g.notified().await;
                u.store(true, Ordering::SeqCst);
                Ok(())
            })
        }))),
        ..def(HealMode::Auto)
    });
    until(|| state(h) == HealthState::Healing).await;
    assert_eq!(state(h), HealthState::Healing);
    gate.notify_one();
    until(|| state(h) == HealthState::Ok).await;
    assert_eq!(state(h), HealthState::Ok);
}

#[tokio::test]
async fn gives_up_after_heal_max_failed_heals_and_tells_once() {
    let told = Arc::new(AtomicUsize::new(0));
    let t = told.clone();
    let Hub { h, .. } = &hub_with(Some(Arc::new(move |_c: &HealthCheck| {
        t.fetch_add(1, Ordering::SeqCst);
    })));
    let heals = Arc::new(AtomicUsize::new(0));
    let n = heals.clone();
    h.add(CheckDef {
        every: Some(ms(10_000)),
        probe: probe_of(|| Box::pin(async { Ok(down("gone")) })),
        do_heal: Some(Heal::Run(Arc::new(move || {
            n.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }))),
        ..def(HealMode::Auto)
    });
    until(|| state(h) == HealthState::GaveUp && told.load(Ordering::SeqCst) >= 1).await;
    assert_eq!(state(h), HealthState::GaveUp);
    assert_eq!(heals.load(Ordering::SeqCst), HEAL_MAX as usize);
    assert_eq!(told.load(Ordering::SeqCst), 1);
    sleep(60).await;
    assert_eq!(heals.load(Ordering::SeqCst), HEAL_MAX as usize);
}

#[tokio::test]
async fn a_heal_that_throws_counts_as_a_failed_heal() {
    let Hub { h, .. } = &hub();
    h.add(CheckDef {
        every: Some(ms(10_000)),
        probe: probe_of(|| Box::pin(async { Ok(down("gone")) })),
        do_heal: Some(Heal::Run(Arc::new(|| {
            Box::pin(async { Err("no luck".into()) })
        }))),
        ..def(HealMode::Auto)
    });
    until(|| h.get("canopy:x").is_some_and(|c| c.fails >= 1)).await;
    let c = h.get("canopy:x").expect("the check");
    assert!(c.fails >= 1);
    assert!(c.why.unwrap_or_default().contains("no luck"));
}

#[tokio::test]
async fn the_button_heals_a_check_that_gave_up() {
    let Hub { h, .. } = &hub();
    let up = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (u, u2) = (up.clone(), up.clone());
    h.add(CheckDef {
        every: Some(ms(10_000)),
        probe: probe_of(move || {
            let up = u2.load(Ordering::SeqCst);
            Box::pin(async move { Ok(if up { ok() } else { down("gone") }) })
        }),
        do_heal: Some(Heal::Run(Arc::new(move || {
            u.store(true, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }))),
        ..def(HealMode::Button)
    });
    until(|| state(h) == HealthState::Down).await;
    assert_eq!(state(h), HealthState::Down);
    let after = h.heal("canopy:x").await.expect("a heal");
    assert_eq!(after.state, HealthState::Ok);
}

#[tokio::test]
async fn the_button_refuses_an_unknown_check_and_one_with_no_heal() {
    let Hub { h, .. } = &hub();
    h.add(def(HealMode::SelfHeal));
    assert_eq!(h.heal("nope").await.err().map(|e| e.status), Some(404));
    assert_eq!(h.heal("canopy:x").await.err().map(|e| e.status), Some(409));
}

#[tokio::test]
async fn an_auto_check_with_no_heal_reads_as_none() {
    let Hub { h, .. } = &hub();
    h.add(def(HealMode::Auto));
    let c = h.get("canopy:x").expect("the check");
    assert_eq!((c.heal, c.button), (HealMode::None, false));
}

#[tokio::test]
async fn a_heal_this_port_does_not_run_keeps_its_button_and_answers_501() {
    let Hub { h, .. } = &hub();
    h.add(CheckDef {
        do_heal: Some(Heal::NotPorted("not here yet".into())),
        ..def(HealMode::Button)
    });
    let c = h.get("canopy:x").expect("the check");
    assert_eq!((c.heal, c.button), (HealMode::Button, true));
    let e = h.heal("canopy:x").await.expect_err("a refusal");
    assert_eq!((e.status, e.message.as_str()), (501, "not here yet"));
    assert_eq!(state(h), HealthState::Unknown);
}

#[tokio::test]
async fn get_api_health_and_post_api_health_heal() {
    // the routes are selfcheck.rs's; the hub gives them the list and the
    // heal's refusal
    let Hub { h, .. } = &hub();
    h.add(def(HealMode::SelfHeal));
    let ids: Vec<String> = h.list().into_iter().map(|c| c.id).collect();
    assert_eq!(ids, ["canopy:x"]);
    let e = h.heal("canopy:x").await.expect_err("a refusal");
    assert_eq!(
        (e.status, e.message.as_str()),
        (409, "x has no heal canopy can run")
    );
}

#[tokio::test]
async fn stop_leaves_nothing_running() {
    let Hub { h, .. } = &hub();
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    h.add(CheckDef {
        every: Some(ms(5)),
        probe: probe_of(move || {
            c.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(ok()) })
        }),
        ..def(HealMode::None)
    });
    sleep(2).await;
    h.stop();
    let at = calls.load(Ordering::SeqCst);
    sleep(30).await;
    assert_eq!(calls.load(Ordering::SeqCst), at);
}

#[test]
fn ranger_result_maps_each_state() {
    assert_eq!(ranger_result(true, "running", None), ok());
    assert_eq!(ranger_result(false, "running", None), ProbeResult::off());
    assert_eq!(ranger_result(true, "off", None), ProbeResult::off());
    assert_eq!(
        ranger_result(true, "backoff", Some("waiting 4s")),
        ProbeResult::Healing {
            why: "waiting 4s".into()
        }
    );
    assert!(matches!(
        ranger_result(true, "gave-up", None),
        ProbeResult::GaveUp { .. }
    ));
    assert_eq!(
        ranger_result(true, "no-tmux", None),
        down("this backend has no tmux")
    );
    assert_eq!(ranger_result(true, "error", Some("bad")), down("bad"));
}

#[test]
fn stream_result_is_ok_or_redialing() {
    assert_eq!(stream_result(true), ok());
    assert_eq!(
        stream_result(false),
        down("the stream to the broker dropped; redialing")
    );
}

#[tokio::test]
async fn the_list_puts_canopys_checks_first_then_orders_by_id_as_locale_compare_does() {
    let Hub { h, .. } = &hub();
    for (id, scope) in [
        (
            "repo:app:b",
            HealthScope::Repo {
                repo_id: "app".into(),
            },
        ),
        ("canopy:Watch", HealthScope::Canopy),
        (
            "repo:app:a",
            HealthScope::Repo {
                repo_id: "app".into(),
            },
        ),
        ("canopy:watch", HealthScope::Canopy),
        ("canopy:tmux", HealthScope::Canopy),
    ] {
        h.add(CheckDef::fed(id, id, scope, HealMode::None));
    }
    let ids: Vec<String> = h.list().into_iter().map(|c| c.id).collect();
    assert_eq!(
        ids,
        [
            "canopy:tmux",
            "canopy:watch",
            "canopy:Watch",
            "repo:app:a",
            "repo:app:b"
        ]
    );
}
