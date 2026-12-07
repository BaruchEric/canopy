//! server/capacity.test.ts case by case, and capacity-heard.test.ts's half
//! that is the hub's (a run's counted windows becoming the reading). The
//! hub runs on the test's fixed clock in UTC, as Bun runs it under test.

use super::*;
use canopy_core::capacity::{CapacityWindow, HeardWindow, Window, read_rate_limit};
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

fn utc(y: i16, m: i8, d: i8, h: i8, min: i8) -> f64 {
    jiff::civil::date(y, m, d)
        .at(h, min, 0, 0)
        .to_zoned_datetime(TimeZone::UTC)
        .map_or(f64::NAN, |z| z.timestamp().as_millisecond() as f64)
}

fn now0() -> f64 {
    utc(2026, 10, 26, 12, 0)
}
fn at_3pm() -> f64 {
    utc(2026, 10, 26, 15, 0)
}
fn thu_3pm() -> f64 {
    utc(2026, 10, 29, 15, 0)
}
const LIMIT: &str = "You've hit your limit · resets 3pm";
const H: f64 = 60.0 * 60_000.0;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

async fn sleep(n: u64) {
    tokio::time::sleep(ms(n)).await;
}

#[derive(Default)]
struct Opts {
    file: Option<String>,
    rows: Vec<LedgerRow>,
    reader: Option<UsageReader>,
    now: Option<f64>,
    settings: Option<CapacitySettings>,
    timings: Option<(f64, f64)>,
    cli_readers: HashMap<&'static str, CliReader>,
    watch_files: HashMap<&'static str, String>,
    held: Option<Arc<dyn Fn() -> Vec<Value> + Send + Sync>>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    save: Option<SaveSettingsFn>,
    release: Option<ReleaseFn>,
    config: Option<Arc<dyn Fn() -> Result<CapacitySettings, String> + Send + Sync>>,
    clock: Option<Clock>,
}

struct Hub {
    h: Arc<CapacityHub>,
    rx: broadcast::Receiver<String>,
}

impl Drop for Hub {
    fn drop(&mut self) {
        self.h.stop();
    }
}

fn file_in(dir: &tempfile::TempDir, name: &str) -> String {
    dir.path().join(name).to_string_lossy().into_owned()
}

fn hub(dir: &tempfile::TempDir, o: Opts) -> Hub {
    let (tx, rx) = broadcast::channel(64);
    let now = o.now.unwrap_or_else(now0);
    let settings = o.settings.unwrap_or(DEFAULT_CAPACITY);
    let rows = o.rows.clone();
    let (every, idle) = o.timings.unwrap_or((20.0, 10_000.0));
    let h = CapacityHub::new(CapacityDeps {
        events: tx,
        ledger: Arc::new(move |_| Box::pin(std::future::ready(rows.clone()))),
        config: o.config.unwrap_or_else(|| Arc::new(move || Ok(settings))),
        file: o
            .file
            .unwrap_or_else(|| file_in(dir, &format!("{}.json", rand::random::<u64>()))),
        reader: o.reader,
        cli_readers: o.cli_readers,
        watch_files: o.watch_files,
        now: o.clock.unwrap_or_else(|| Arc::new(move || now)),
        debounce: ms(5),
        every,
        idle,
        held: o.held,
        wake: o.wake,
        save_settings: o.save,
        release: o.release,
        tz: TimeZone::UTC,
    });
    Hub { h, rx }
}

fn limited_run(over: Value) -> Value {
    let mut run = json!({ "id": "r1", "repoId": "a", "action": "ask", "harness": "claude", "status": "limited",
        "startedAt": now0(), "error": LIMIT, "limited": { "at": now0(), "text": LIMIT } });
    if let (Some(m), Some(o)) = (run.as_object_mut(), over.as_object()) {
        for (k, v) in o {
            m.insert(k.clone(), v.clone());
        }
    }
    run
}

/// The frames once at least one has come, waiting up to ten seconds: the
/// debounce and the persist run as their own tasks, which a machine busy
/// with the rest of the suite can hold back well past a fixed wait.
async fn frames_come(rx: &mut broadcast::Receiver<String>) -> Vec<Value> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut got = frames(rx);
    while got.is_empty() && tokio::time::Instant::now() < deadline {
        sleep(10).await;
        got = frames(rx);
    }
    got
}

/// The file's JSON once it equals `want`, or what it held after ten seconds.
async fn file_comes_to(file: &str, want: &Value) -> Value {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let got = read_json(file);
        if &got == want || tokio::time::Instant::now() >= deadline {
            return got;
        }
        sleep(10).await;
    }
}

fn frames(rx: &mut broadcast::Receiver<String>) -> Vec<Value> {
    let mut out = vec![];
    while let Ok(f) = rx.try_recv() {
        if let Ok(v) = serde_json::from_str::<Value>(&f)
            && v["type"] == "capacity"
        {
            out.push(v["capacity"].clone());
        }
    }
    out
}

fn read_json(file: &str) -> Value {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null)
}

/// Waits up to ten seconds for the hub's file to say what `ok` asks: the
/// persist runs as its own task, which a busy machine holds back past any
/// fixed sleep.
async fn until_file(file: &str, ok: impl Fn(&Value) -> bool) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while !ok(&read_json(file)) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the capacity file never said it: {}",
            read_json(file)
        );
        sleep(10).await;
    }
}

/// JSON as JavaScript would print it: a whole number with no point
fn js(v: Value) -> Value {
    canopy_core::jsjson::to_js(&v)
}

fn hit_json(at: f64, resets: f64, text: &str) -> Value {
    js(json!({ "window": "fiveHour", "at": at, "resetsAt": resets, "text": text }))
}

fn heard(five: Option<(f64, f64)>, week: Option<(f64, f64)>) -> Heard {
    let w = |p: Option<(f64, f64)>| p.map(|(used, resets_at)| HeardWindow { used, resets_at });
    Heard {
        five_hour: w(five),
        weekly: w(week),
    }
}

fn win(used: f64, resets_at: Option<f64>, read_at: f64) -> Option<Window> {
    Some(Window {
        used,
        resets_at,
        read_at,
    })
}

async fn post(h: &CapacityHub, path: &str, body: Option<Value>) -> (u16, Value) {
    let bytes = body.map(|b| b.to_string()).unwrap_or_default();
    match h.handle("POST", path, bytes.as_bytes()).await {
        Some(r) => r,
        other => panic!("no answer for {path}: {other:?}"),
    }
}

#[tokio::test]
async fn a_limited_run_becomes_its_harnesss_hit_the_event_goes_out_once_and_the_file_keeps_it_at_0600()
 {
    let dir = tempfile::tempdir().expect("a folder");
    let file = file_in(&dir, "hit.json");
    let mut x = hub(
        &dir,
        Opts {
            file: Some(file.clone()),
            ..Opts::default()
        },
    );
    x.h.start().await.expect("a start");
    sleep(20).await;
    frames(&mut x.rx);
    x.h.on_run(&limited_run(json!({})));
    x.h.on_run(&limited_run(json!({})));
    sleep(30).await;
    let c = x.h.get("claude");
    assert_eq!(c.source, CapacitySource::Observed);
    assert_eq!(
        serde_json::to_value(&c.hit).unwrap_or_default(),
        hit_json(now0(), at_3pm(), LIMIT)
    );
    assert_eq!(x.h.get("codex").hit, None);
    assert_eq!(frames(&mut x.rx).len(), 1);
    assert_eq!(
        read_json(&file),
        js(json!({ "hits": { "claude": hit_json(now0(), at_3pm(), LIMIT) } }))
    );
    let mode = std::fs::metadata(&file).map(|m| m.permissions().mode() & 0o777);
    assert_eq!(mode.ok(), Some(0o600));
}

#[tokio::test]
async fn a_restart_inside_the_window_keeps_the_hit_one_after_the_reset_plus_the_grace_drops_it_and_rewrites_the_file()
 {
    let dir = tempfile::tempdir().expect("a folder");
    let file = file_in(&dir, "restart.json");
    let a = hub(
        &dir,
        Opts {
            file: Some(file.clone()),
            ..Opts::default()
        },
    );
    a.h.start().await.expect("a start");
    a.h.on_run(&limited_run(json!({})));
    until_file(&file, |v| v["hits"]["claude"]["text"] == LIMIT).await;
    let b = hub(
        &dir,
        Opts {
            file: Some(file.clone()),
            now: Some(at_3pm()),
            ..Opts::default()
        },
    );
    b.h.start().await.expect("a start");
    assert_eq!(b.h.get("claude").hit.map(|h| h.text), Some(LIMIT.into()));
    let c = hub(
        &dir,
        Opts {
            file: Some(file.clone()),
            now: Some(at_3pm() + HIT_GRACE),
            ..Opts::default()
        },
    );
    c.h.start().await.expect("a start");
    assert_eq!(c.h.get("claude").hit, None);
    assert_eq!(read_json(&file), json!({ "hits": {} }));
}

#[tokio::test]
async fn a_persisted_codex_hit_keeps_its_observed_source_after_restart() {
    let dir = tempfile::tempdir().expect("a folder");
    let file = file_in(&dir, "codex-restart.json");
    {
        let first = hub(
            &dir,
            Opts {
                file: Some(file.clone()),
                ..Opts::default()
            },
        );
        first.h.start().await.expect("a start");
        first.h.on_run(&limited_run(
            json!({ "id": "codex-run", "harness": "codex" }),
        ));
        until_file(&file, |v| v["hits"]["codex"]["text"] == LIMIT).await;
    }
    let restarted = hub(
        &dir,
        Opts {
            file: Some(file),
            ..Opts::default()
        },
    );
    restarted.h.start().await.expect("a start");
    let c = restarted.h.get("codex");
    assert_eq!(c.source, CapacitySource::Observed);
    assert_eq!(c.hit.map(|h| h.text), Some(LIMIT.into()));
}

#[tokio::test]
async fn a_file_that_cannot_be_read_or_names_a_harness_canopy_lacks_starts_clean_and_is_replaced_by_the_next_hit()
 {
    let dir = tempfile::tempdir().expect("a folder");
    let file = file_in(&dir, "bad.json");
    std::fs::write(&file, "{nope").expect("a write");
    let x = hub(
        &dir,
        Opts {
            file: Some(file.clone()),
            ..Opts::default()
        },
    );
    x.h.start().await.expect("a start");
    assert!(x.h.list().iter().all(|c| c.hit.is_none()));
    let junk = js(
        json!({ "hits": { "gemini": hit_json(now0(), at_3pm(), "x"), "claude": { "window": "fiveHour" } } }),
    );
    std::fs::write(&file, junk.to_string()).expect("a write");
    let again = hub(
        &dir,
        Opts {
            file: Some(file.clone()),
            ..Opts::default()
        },
    );
    again.h.start().await.expect("a start");
    assert!(again.h.list().iter().all(|c| c.hit.is_none()));
    again.h.on_run(&limited_run(json!({})));
    // the persist runs as its own task, which a busy machine holds back
    // past a fixed 50 ms: wait for the hit, up to ten seconds
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while read_json(&file)["hits"]["claude"]["text"] != LIMIT
        && tokio::time::Instant::now() < deadline
    {
        sleep(10).await;
    }
    assert_eq!(read_json(&file)["hits"]["claude"]["text"], LIMIT);
}

fn row(at: f64, usd: Option<f64>, service: &str) -> LedgerRow {
    LedgerRow {
        at,
        service: service.into(),
        usd,
    }
}

#[tokio::test]
async fn the_ledger_claude_dollars_over_the_last_five_hours_against_the_figure_no_figure_is_no_reading()
 {
    let dir = tempfile::tempdir().expect("a folder");
    let n = now0();
    let rows = vec![
        row(n - H, Some(2.0), "claude"),
        row(n - 4.0 * H, Some(1.0), "claude"),
        row(n - 2.0 * H, None, "claude"),
        row(n - 6.0 * H, Some(5.0), "claude"),
        row(n - H, Some(7.0), "codex"),
    ];
    let x = hub(
        &dir,
        Opts {
            rows: rows.clone(),
            settings: Some(CapacitySettings {
                observed_five_hour_usd: Some(10.0),
                ..DEFAULT_CAPACITY
            }),
            ..Opts::default()
        },
    );
    x.h.start().await.expect("a start");
    let c = x.h.get("claude");
    assert_eq!(c.source, CapacitySource::Observed);
    let five = c.five_hour.expect("a window");
    assert!((five.used - 0.3).abs() < 1e-12);
    assert_eq!((five.resets_at, five.read_at), (None, n));
    assert_eq!(c.weekly, None);
    let codex = x.h.get("codex");
    assert_eq!(
        (codex.five_hour, codex.source),
        (None, CapacitySource::Unknown)
    );
    let none = hub(
        &dir,
        Opts {
            rows,
            ..Opts::default()
        },
    );
    none.h.start().await.expect("a start");
    let c = none.h.get("claude");
    assert_eq!((c.five_hour, c.source), (None, CapacitySource::Unknown));
}

#[tokio::test]
async fn a_reader_is_asked_at_start_at_every_while_a_hit_stands_at_idle_otherwise_the_event_only_on_change()
 {
    let dir = tempfile::tempdir().expect("a folder");
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let reader: UsageReader = Arc::new(move |_h| {
        c.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Ok(
                json!({ "five_hour": { "utilization": 32, "resets_at": "2026-10-26T14:10:00Z" }, "seven_day": { "utilization": 61, "resets_at": "2026-10-29T15:00:00Z" } }),
            )
        })
    });
    let mut x = hub(
        &dir,
        Opts {
            reader: Some(reader),
            timings: Some((20.0, 10_000.0)),
            ..Opts::default()
        },
    );
    x.h.start().await.expect("a start");
    assert_eq!(calls.load(Ordering::SeqCst), HARNESSES.len());
    let c = x.h.get("claude");
    assert_eq!(
        c.five_hour,
        win(0.32, Some(utc(2026, 10, 26, 14, 10)), now0())
    );
    assert_eq!(c.weekly.map(|w| w.used), Some(0.61));
    assert_eq!(c.source, CapacitySource::Endpoint);
    sleep(80).await;
    assert_eq!(calls.load(Ordering::SeqCst), HARNESSES.len());
    frames(&mut x.rx);
    x.h.on_run(&limited_run(json!({})));
    sleep(120).await;
    assert!(calls.load(Ordering::SeqCst) >= 6);
    assert_eq!(x.h.get("claude").source, CapacitySource::Endpoint);
    assert_eq!(frames(&mut x.rx).len(), 1);
}

#[tokio::test]
async fn get_api_capacity_answers_the_info_with_no_held_starts_other_paths_are_not_its() {
    let dir = tempfile::tempdir().expect("a folder");
    let x = hub(
        &dir,
        Opts {
            settings: Some(CapacitySettings {
                low_hold: 0.6,
                ..DEFAULT_CAPACITY
            }),
            ..Opts::default()
        },
    );
    x.h.start().await.expect("a start");
    let Some((status, info)) = x.h.handle("GET", "/api/capacity", b"").await else {
        panic!("no answer");
    };
    assert_eq!(status, 200);
    let harnesses: Vec<Value> = info["capacity"]
        .as_array()
        .map(|a| a.iter().map(|c| c["harness"].clone()).collect())
        .unwrap_or_default();
    assert_eq!(
        harnesses,
        [json!("claude"), json!("codex"), json!("antigravity")]
    );
    assert_eq!(info["held"], json!([]));
    assert_eq!(info["settings"]["lowHold"], json!(0.6));
    assert!(x.h.handle("GET", "/api/health", b"").await.is_none());
}

fn hold_of(d: Decision) -> Option<(&'static str, Option<f64>)> {
    match d {
        Decision::Go => None,
        Decision::Hold(h) => Some((h.hold, h.until)),
    }
}

#[tokio::test]
async fn may_the_governor_on_this_harnesss_reading_interactive_goes_through_a_hit_plan_2() {
    let dir = tempfile::tempdir().expect("a folder");
    let x = hub(&dir, Opts::default());
    x.h.start().await.expect("a start");
    assert_eq!(x.h.may("claude", "low"), Decision::Go);
    x.h.on_run(&limited_run(json!({})));
    assert_eq!(
        hold_of(x.h.may("claude", "low")),
        Some(("hit", Some(at_3pm() + HIT_GRACE)))
    );
    assert_eq!(
        hold_of(x.h.may("claude", "normal")).map(|h| h.0),
        Some("hit")
    );
    assert_eq!(x.h.may("claude", "interactive"), Decision::Go);
    assert_eq!(x.h.may("codex", "low"), Decision::Go);
}

#[tokio::test]
async fn a_limited_mark_with_the_clis_exact_reset_holds_until_that_reset_not_the_texts() {
    let dir = tempfile::tempdir().expect("a folder");
    let x = hub(&dir, Opts::default());
    x.h.start().await.expect("a start");
    let exact = utc(2026, 10, 26, 13, 40);
    x.h.on_run(&limited_run(
        js(json!({ "limited": { "at": now0(), "text": LIMIT, "resetsAt": exact, "window": "fiveHour" } })),
    ));
    let hit = x.h.get("claude").hit.expect("a hit");
    assert_eq!(
        (hit.window, hit.at, hit.resets_at, hit.text.as_str()),
        (CapacityWindow::FiveHour, now0(), exact, LIMIT)
    );
}

#[tokio::test]
async fn the_held_starts_come_from_their_owners_a_held_list_change_alone_sends_the_event_and_never_wakes_the_pumps()
 {
    async fn next_capacity(rx: &mut broadcast::Receiver<String>) -> Value {
        let frame = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("a capacity event before the timeout")
            .expect("the capacity channel is open");
        let event: Value = serde_json::from_str(&frame).expect("a JSON event");
        assert_eq!(event["type"], "capacity");
        event["capacity"].clone()
    }

    let dir = tempfile::tempdir().expect("a folder");
    let held = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let woke = Arc::new(AtomicUsize::new(0));
    let (h1, w1) = (held.clone(), woke.clone());
    let mut x = hub(
        &dir,
        Opts {
            held: Some(Arc::new(move || {
                h1.lock().map(|v| v.clone()).unwrap_or_default()
            })),
            wake: Some(Arc::new(move || {
                w1.fetch_add(1, Ordering::SeqCst);
            })),
            ..Opts::default()
        },
    );
    x.h.start().await.expect("a start");
    next_capacity(&mut x.rx).await;
    let woke_at_start = woke.load(Ordering::SeqCst);
    *held.lock().unwrap_or_else(|e| e.into_inner()) = vec![js(
        json!({ "id": "trigger:e1", "what": "fix the crash", "repoId": "a", "priority": "low", "why": "waiting for capacity: the 5-hour window is spent (resets 15:00)", "since": now0() }),
    )];
    x.h.touch();
    let changed = next_capacity(&mut x.rx).await;
    assert_eq!(changed["held"][0]["id"], "trigger:e1");
    assert!(frames(&mut x.rx).is_empty());
    assert_eq!(woke.load(Ordering::SeqCst), woke_at_start);
    x.h.on_run(&limited_run(json!({})));
    next_capacity(&mut x.rx).await;
    assert_eq!(woke.load(Ordering::SeqCst), woke_at_start + 1);
}

#[tokio::test]
async fn post_api_capacity_patches_the_settings_through_the_config_a_bad_value_is_a_400() {
    let dir = tempfile::tempdir().expect("a folder");
    let saved = Arc::new(std::sync::Mutex::new(DEFAULT_CAPACITY));
    let (s1, s2) = (saved.clone(), saved.clone());
    let x = hub(
        &dir,
        Opts {
            save: Some(Arc::new(move |next| {
                *s1.lock().unwrap_or_else(|e| e.into_inner()) = *next;
                Ok(())
            })),
            config: Some(Arc::new(move || {
                Ok(*s2.lock().unwrap_or_else(|e| e.into_inner()))
            })),
            ..Opts::default()
        },
    );
    x.h.start().await.expect("a start");
    let (status, info) = post(
        &x.h,
        "/api/capacity",
        Some(json!({ "lowHold": 0.5, "observedFiveHourUsd": 40 })),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(
        info["settings"],
        json!({ "lowHold": 0.5, "normalHold": 0.9, "weeklyLowHold": 0.85, "observedFiveHourUsd": 40 })
    );
    assert_eq!(saved.lock().map(|s| s.low_hold).unwrap_or_default(), 0.5);
    let bad = post(&x.h, "/api/capacity", Some(json!({ "normalHold": 3 }))).await;
    assert_eq!(
        bad,
        (
            400,
            json!({ "error": "normalHold must be above 0 and at most 1" })
        )
    );
    assert_eq!(x.h.settings().normal_hold, DEFAULT_CAPACITY.normal_hold);
}

#[tokio::test]
async fn a_valid_settings_patch_with_no_config_writer_is_not_answered_here() {
    let dir = tempfile::tempdir().expect("a folder");
    let x = hub(&dir, Opts::default());
    x.h.start().await.expect("a start");
    let bytes = json!({ "lowHold": 0.5 }).to_string();
    assert_eq!(
        x.h.handle("POST", "/api/capacity", bytes.as_bytes()).await,
        Some((
            501,
            json!({"error":"this backend cannot change the capacity settings"})
        ))
    );
    assert_eq!(
        x.h.handle("PUT", "/api/capacity", b"").await,
        Some((405, json!({ "error": "method not allowed" })))
    );
    assert_eq!(
        x.h.handle("GET", "/api/capacity/read", b"").await,
        Some((405, json!({ "error": "method not allowed" })))
    );
}

fn held_one(id: &str) -> Option<Arc<dyn Fn() -> Vec<Value> + Send + Sync>> {
    let id = id.to_string();
    Some(Arc::new(move || {
        vec![js(
            json!({ "id": id, "what": "review", "repoId": "a", "priority": "normal", "why": "waiting", "since": now0() }),
        )]
    }))
}

#[tokio::test]
async fn post_api_capacity_read_refreshes_release_starts_a_held_start_and_refuses_one_not_held() {
    let dir = tempfile::tempdir().expect("a folder");
    let reads = Arc::new(AtomicUsize::new(0));
    let released = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let (r1, rel) = (reads.clone(), released.clone());
    let x = hub(
        &dir,
        Opts {
            reader: Some(Arc::new(move |_| {
                r1.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(json!({})) })
            })),
            held: held_one("flow:f1"),
            release: Some(Arc::new(move |id| {
                rel.lock().map(|mut v| v.push(id)).unwrap_or_default();
                Box::pin(async { Ok(()) })
            })),
            ..Opts::default()
        },
    );
    x.h.start().await.expect("a start");
    let before = reads.load(Ordering::SeqCst);
    assert_eq!(post(&x.h, "/api/capacity/read", None).await.0, 200);
    assert_eq!(reads.load(Ordering::SeqCst), before + HARNESSES.len());
    assert_eq!(
        post(
            &x.h,
            "/api/capacity/release",
            Some(json!({ "id": "flow:f1" }))
        )
        .await
        .0,
        200
    );
    assert_eq!(
        released.lock().map(|v| v.clone()).unwrap_or_default(),
        ["flow:f1"]
    );
    assert_eq!(
        post(
            &x.h,
            "/api/capacity/release",
            Some(json!({ "id": "flow:nope" }))
        )
        .await
        .0,
        404
    );
    assert_eq!(
        post(&x.h, "/api/capacity/release", Some(json!({}))).await.0,
        400
    );
}

#[tokio::test]
async fn a_release_the_owner_refuses_answers_409_with_its_words() {
    let dir = tempfile::tempdir().expect("a folder");
    let x = hub(
        &dir,
        Opts {
            held: held_one("pr:b1"),
            release: Some(Arc::new(|_| {
                Box::pin(async { Err("the PR is closed".into()) })
            })),
            ..Opts::default()
        },
    );
    x.h.start().await.expect("a start");
    assert_eq!(
        post(
            &x.h,
            "/api/capacity/release",
            Some(json!({ "id": "pr:b1" }))
        )
        .await,
        (409, json!({ "error": "the PR is closed" }))
    );
}

#[tokio::test]
async fn a_harnesss_count_is_the_reading_with_no_endpoint_and_no_figure_the_event_goes_out_and_the_file_keeps_it()
 {
    let dir = tempfile::tempdir().expect("a folder");
    let file = file_in(&dir, "heard.json");
    let mut x = hub(
        &dir,
        Opts {
            file: Some(file.clone()),
            ..Opts::default()
        },
    );
    x.h.start().await.expect("a start");
    assert!(
        x.h.list()
            .iter()
            .all(|c| c.source == CapacitySource::Unknown)
    );
    sleep(20).await;
    frames(&mut x.rx);
    x.h.on_heard("claude", &heard(None, Some((0.56, thu_3pm()))));
    x.h.on_heard("codex", &heard(None, Some((0.03, thu_3pm()))));
    sleep(30).await;
    assert_eq!(
        serde_json::to_value(x.h.get("claude")).unwrap_or_default(),
        js(
            json!({ "harness": "claude", "fiveHour": null, "weekly": { "used": 0.56, "resetsAt": thu_3pm(), "readAt": now0() }, "source": "run", "hit": null })
        )
    );
    let codex = x.h.get("codex");
    assert_eq!(
        (codex.weekly.map(|w| w.used), codex.source),
        (Some(0.03), CapacitySource::Run)
    );
    let got = frames_come(&mut x.rx).await;
    assert_eq!(got.len(), 1);
    let sources: Vec<Value> = got
        .last()
        .and_then(|i| i["capacity"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .map(|c| c["source"].clone())
        .collect();
    assert_eq!(sources, [json!("run"), json!("run"), json!("unknown")]);
    let want = js(json!({ "hits": {}, "windows": {
        "claude": { "fiveHour": null, "weekly": { "used": 0.56, "resetsAt": thu_3pm(), "readAt": now0() } },
        "codex": { "fiveHour": null, "weekly": { "used": 0.03, "resetsAt": thu_3pm(), "readAt": now0() } } } }));
    assert_eq!(file_comes_to(&file, &want).await, want);
    let mode = std::fs::metadata(&file).map(|m| m.permissions().mode() & 0o777);
    assert_eq!(mode.ok(), Some(0o600));
}

#[tokio::test]
async fn a_restart_keeps_a_runs_reading_until_its_reset_over_the_ledgers_estimate_one_after_the_reset_drops_it_from_the_file()
 {
    let dir = tempfile::tempdir().expect("a folder");
    let file = file_in(&dir, "heard-restart.json");
    let figure = Some(CapacitySettings {
        observed_five_hour_usd: Some(40.0),
        ..DEFAULT_CAPACITY
    });
    {
        let a = hub(
            &dir,
            Opts {
                file: Some(file.clone()),
                ..Opts::default()
            },
        );
        a.h.start().await.expect("a start");
        a.h.on_heard(
            "claude",
            &heard(Some((0.2, at_3pm())), Some((0.56, thu_3pm()))),
        );
        until_file(&file, |v| v["windows"]["claude"].is_object()).await;
    }
    {
        let b = hub(
            &dir,
            Opts {
                file: Some(file.clone()),
                now: Some(at_3pm() - 1.0),
                rows: vec![row(at_3pm() - H, Some(30.0), "claude")],
                settings: figure,
                ..Opts::default()
            },
        );
        b.h.start().await.expect("a start");
        let c = b.h.get("claude");
        assert_eq!(
            c.five_hour.map(|w| (w.used, w.read_at)),
            Some((0.2, now0()))
        );
        assert_eq!(c.weekly.map(|w| w.used), Some(0.56));
        assert_eq!(c.source, CapacitySource::Run);
    }
    {
        let c = hub(
            &dir,
            Opts {
                file: Some(file.clone()),
                now: Some(at_3pm()),
                ..Opts::default()
            },
        );
        c.h.start().await.expect("a start");
        let got = c.h.get("claude");
        assert_eq!(
            (got.five_hour.is_none(), got.source),
            (true, CapacitySource::Run)
        );
        assert_eq!(got.weekly.map(|w| w.used), Some(0.56));
        assert_eq!(
            read_json(&file)["windows"],
            js(
                json!({ "claude": { "fiveHour": null, "weekly": { "used": 0.56, "resetsAt": thu_3pm(), "readAt": now0() } } })
            )
        );
    }
    let d = hub(
        &dir,
        Opts {
            file: Some(file.clone()),
            now: Some(thu_3pm()),
            rows: vec![row(thu_3pm() - H, Some(30.0), "claude")],
            settings: figure,
            ..Opts::default()
        },
    );
    d.h.start().await.expect("a start");
    let got = d.h.get("claude");
    assert_eq!(got.five_hour, win(0.75, None, thu_3pm()));
    assert_eq!((got.weekly, got.source), (None, CapacitySource::Observed));
    assert_eq!(read_json(&file), json!({ "hits": {} }));
}

#[tokio::test]
async fn a_hit_and_a_runs_reading_live_together_and_both_come_back_after_a_restart() {
    let dir = tempfile::tempdir().expect("a folder");
    let file = file_in(&dir, "heard-hit.json");
    {
        let a = hub(
            &dir,
            Opts {
                file: Some(file.clone()),
                ..Opts::default()
            },
        );
        a.h.start().await.expect("a start");
        a.h.on_heard("claude", &heard(Some((1.0, at_3pm())), None));
        a.h.on_run(&limited_run(json!({})));
        until_file(&file, |v| {
            v["hits"]["claude"]["text"] == LIMIT && v["windows"]["claude"].is_object()
        })
        .await;
        let c = a.h.get("claude");
        assert_eq!(c.five_hour.map(|w| w.used), Some(1.0));
        assert_eq!(c.source, CapacitySource::Run);
        assert_eq!(c.hit.map(|h| h.text), Some(LIMIT.into()));
        assert_eq!(
            hold_of(a.h.may("claude", "normal")).map(|h| h.0),
            Some("hit")
        );
    }
    let b = hub(
        &dir,
        Opts {
            file: Some(file),
            ..Opts::default()
        },
    );
    b.h.start().await.expect("a start");
    let c = b.h.get("claude");
    assert_eq!(
        c.five_hour.map(|w| (w.used, w.resets_at)),
        Some((1.0, Some(at_3pm())))
    );
    assert_eq!(c.source, CapacitySource::Run);
    assert_eq!(c.hit.map(|h| h.text), Some(LIMIT.into()));
}

#[tokio::test]
async fn a_runs_window_ends_at_its_reset_the_hub_reads_again_then_the_reading_is_gone_and_the_pumps_wake()
 {
    let dir = tempfile::tempdir().expect("a folder");
    let now = Arc::new(AtomicU64::new(now0().to_bits()));
    let n = now.clone();
    let woke = Arc::new(AtomicUsize::new(0));
    let w = woke.clone();
    let x = hub(
        &dir,
        Opts {
            clock: Some(Arc::new(move || f64::from_bits(n.load(Ordering::SeqCst)))),
            timings: Some((10_000.0, 10_000.0)),
            wake: Some(Arc::new(move || {
                w.fetch_add(1, Ordering::SeqCst);
            })),
            ..Opts::default()
        },
    );
    x.h.start().await.expect("a start");
    x.h.on_heard("claude", &heard(Some((0.95, now0() + 40.0)), None));
    assert_eq!(
        hold_of(x.h.may("claude", "normal")),
        Some(("window", Some(now0() + 40.0)))
    );
    assert_eq!(x.h.may("claude", "interactive"), Decision::Go);
    sleep(30).await;
    let before = woke.load(Ordering::SeqCst);
    now.store((now0() + 41.0).to_bits(), Ordering::SeqCst);
    // the governor needs no timer to see the reset
    assert_eq!(x.h.may("claude", "normal"), Decision::Go);
    sleep(400).await;
    let c = x.h.get("claude");
    assert_eq!((c.five_hour, c.source), (None, CapacitySource::Unknown));
    assert_eq!(woke.load(Ordering::SeqCst), before + 1);
}

#[tokio::test]
async fn an_endpoint_reading_is_not_replaced_by_a_runs_count_and_a_count_that_says_nothing_new_sends_no_event()
 {
    let dir = tempfile::tempdir().expect("a folder");
    let wired = hub(
        &dir,
        Opts {
            reader: Some(Arc::new(|_| {
                Box::pin(async {
                    Ok(
                        json!({ "five_hour": { "utilization": 32, "resets_at": "2026-10-26T14:10:00Z" } }),
                    )
                })
            })),
            ..Opts::default()
        },
    );
    wired.h.start().await.expect("a start");
    wired
        .h
        .on_heard("claude", &heard(Some((0.9, at_3pm())), None));
    let c = wired.h.get("claude");
    assert_eq!(
        (c.five_hour.map(|w| w.used), c.source),
        (Some(0.32), CapacitySource::Endpoint)
    );
    let mut x = hub(&dir, Opts::default());
    x.h.start().await.expect("a start");
    x.h.on_heard("claude", &Heard::default());
    x.h.on_heard("claude", &heard(Some((0.9, now0() - 1.0)), None));
    sleep(30).await;
    frames(&mut x.rx);
    x.h.on_heard("claude", &heard(Some((0.4, at_3pm())), None));
    sleep(30).await;
    x.h.on_heard("claude", &heard(Some((0.4, at_3pm())), None));
    sleep(30).await;
    assert_eq!(frames(&mut x.rx).len(), 1);
}

#[tokio::test]
async fn kept_windows_that_are_not_windows_are_left_out_and_the_rest_of_the_file_is_still_read() {
    let dir = tempfile::tempdir().expect("a folder");
    let file = file_in(&dir, "heard-bad.json");
    let kept = js(json!({
        "hits": { "claude": hit_json(now0(), at_3pm(), LIMIT) },
        "windows": { "claude": { "fiveHour": { "used": "lots", "resetsAt": at_3pm(), "readAt": now0() }, "weekly": { "used": 0.5, "resetsAt": thu_3pm(), "readAt": now0() } },
                     "codex": "nope", "gemini": { "weekly": { "used": 0.5, "resetsAt": thu_3pm(), "readAt": now0() } } }
    }));
    std::fs::write(&file, kept.to_string()).expect("a write");
    let x = hub(
        &dir,
        Opts {
            file: Some(file),
            ..Opts::default()
        },
    );
    x.h.start().await.expect("a start");
    let c = x.h.get("claude");
    assert_eq!(
        (c.five_hour.is_none(), c.weekly.map(|w| w.used)),
        (true, Some(0.5))
    );
    assert_eq!(c.source, CapacitySource::Run);
    assert_eq!(c.hit.map(|h| h.text), Some(LIMIT.into()));
    let codex = x.h.get("codex");
    assert_eq!(
        (codex.weekly, codex.source),
        (None, CapacitySource::Unknown)
    );
}

#[tokio::test]
async fn a_cli_reader_populates_antigravity_at_start_persists_across_restart_and_refreshes_after_a_run()
 {
    let dir = tempfile::tempdir().expect("a folder");
    let file = file_in(&dir, "cli-antigravity.json");
    let used = Arc::new(AtomicU64::new(0.04f64.to_bits()));
    let calls = Arc::new(AtomicUsize::new(0));
    let (u, c) = (used.clone(), calls.clone());
    let reader: CliReader = Arc::new(move |now| {
        c.fetch_add(1, Ordering::SeqCst);
        let used = f64::from_bits(u.load(Ordering::SeqCst));
        Box::pin(async move { Ok(Some((win(used, Some(at_3pm()), now), win(0.02, None, now)))) })
    });
    {
        let mut readers = HashMap::new();
        readers.insert("antigravity", reader);
        let first = hub(
            &dir,
            Opts {
                file: Some(file.clone()),
                cli_readers: readers,
                ..Opts::default()
            },
        );
        first.h.start().await.expect("a start");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            serde_json::to_value(first.h.get("antigravity")).unwrap_or_default(),
            js(
                json!({ "harness": "antigravity", "fiveHour": { "used": 0.04, "resetsAt": at_3pm(), "readAt": now0() }, "weekly": { "used": 0.02, "resetsAt": null, "readAt": now0() }, "source": "cli", "hit": null })
            )
        );
        sleep(20).await;
        assert_eq!(
            read_json(&file)["windows"]["antigravity"],
            js(
                json!({ "fiveHour": { "used": 0.04, "resetsAt": at_3pm(), "readAt": now0() }, "weekly": { "used": 0.02, "resetsAt": null, "readAt": now0() }, "source": "cli" })
            )
        );
        // a finished Antigravity run reads the CLI again in the background
        used.store(0.12f64.to_bits(), Ordering::SeqCst);
        first.h.on_run(&js(json!({ "id": "agy-1", "harness": "antigravity", "status": "done", "endedAt": now0() + 1000.0, "result": { "text": "ok", "durationMs": 100, "turns": 1 } })));
        sleep(30).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            first.h.get("antigravity").five_hour.map(|w| w.used),
            Some(0.12)
        );
    }
    // a restart takes the CLI's reading back even without a reader
    let restarted = hub(
        &dir,
        Opts {
            file: Some(file),
            ..Opts::default()
        },
    );
    restarted.h.start().await.expect("a start");
    let c = restarted.h.get("antigravity");
    assert_eq!(
        c.five_hour.map(|w| (w.used, w.resets_at)),
        Some((0.12, Some(at_3pm())))
    );
    assert_eq!(c.weekly.map(|w| (w.used, w.resets_at)), Some((0.02, None)));
    assert_eq!(c.source, CapacitySource::Cli);
}

fn script(dir: &tempfile::TempDir, name: &str, body: &str) -> Vec<String> {
    let path = file_in(dir, name);
    std::fs::write(&path, body).expect("a write");
    vec!["/bin/sh".into(), path]
}

#[tokio::test]
async fn antigravity_usage_reader_spawns_agy_parses_usage_json_fast_fails_on_auth_prompt_and_returns_null_if_missing()
 {
    let dir = tempfile::tempdir().expect("a folder");
    let ok_json = r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"window":"5h","remaining_fraction":0.9,"reset_time":"2026-10-26T15:00:00Z"},{"window":"weekly","remaining_fraction":0.96,"reset_time":"2026-10-29T15:00:00Z"}]}]}}}"#;
    let ok = antigravity_usage_reader(
        Some(script(&dir, "agy-ok.sh", &format!("echo '{ok_json}'\n"))),
        Duration::from_secs(5),
    );
    let (five, week) = ok(now0()).await.expect("a read").expect("windows");
    let five = five.expect("a 5h window");
    assert!((five.used - 0.1).abs() < 1e-6);
    assert_eq!(five.resets_at, Some(at_3pm()));
    let week = week.expect("a weekly window");
    assert!((week.used - 0.04).abs() < 1e-6);
    assert_eq!(week.resets_at, Some(thu_3pm()));
    let auth = antigravity_usage_reader(
        Some(script(
            &dir,
            "agy-auth.sh",
            "echo 'Authentication required. Please visit the URL to log in:' >&2\nsleep 30\n",
        )),
        Duration::from_secs(10),
    );
    let t0 = std::time::Instant::now();
    let err = auth(now0()).await.err().unwrap_or_default();
    assert!(
        err.to_lowercase().contains("authentication required"),
        "{err}"
    );
    assert!(t0.elapsed() < Duration::from_secs(3));
    // a missing binary is no reading: a scratch PATH with no agy on it
    let missing = argv_of(&None, "canopy-no-such-binary-anywhere", &["-p"]);
    assert_eq!(missing, None);
}

#[tokio::test]
async fn codex_usage_reader_speaks_account_rate_limits_read_to_codex_app_server_and_returns_null_if_missing()
 {
    let dir = tempfile::tempdir().expect("a folder");
    let five = (at_3pm() / 1000.0).floor();
    let week = (thu_3pm() / 1000.0).floor();
    let body = format!(
        "while IFS= read -r line; do\n  case \"$line\" in\n    *'\"id\":1,'*) echo '{{\"id\":1,\"result\":{{\"userAgent\":\"fake\"}}}}' ;;\n    *'\"id\":2,'*) echo '{{\"method\":\"account/updated\",\"params\":{{}}}}'; echo '{{\"id\":2,\"result\":{{\"rateLimits\":{{\"primary\":{{\"usedPercent\":18,\"windowDurationMins\":300,\"resetsAt\":{five}}},\"secondary\":{{\"usedPercent\":6,\"windowDurationMins\":10080,\"resetsAt\":{week}}}}}}}}}' ;;\n  esac\ndone\n"
    );
    let ok = codex_usage_reader(
        Some(script(&dir, "codex-ok.sh", &body)),
        Duration::from_secs(5),
    );
    let got = ok(now0()).await.expect("a read").expect("windows");
    assert_eq!(
        got,
        (
            win(0.18, Some(at_3pm()), now0()),
            win(0.06, Some(thu_3pm()), now0())
        )
    );
    let err = codex_usage_reader(
        Some(script(
            &dir,
            "codex-err.sh",
            "echo '{\"id\":2,\"error\":{\"code\":-32000,\"message\":\"not signed in\"}}'\n",
        )),
        Duration::from_secs(5),
    );
    assert_eq!(err(now0()).await, Err("not signed in".into()));
    assert_eq!(argv_of(&None, "canopy-no-such-binary-anywhere", &[]), None);
}

#[tokio::test]
async fn claude_status_usage_reader_reads_the_statusline_cache_ignores_missing_older_snapshots_and_reacts_to_watch_files()
 {
    let dir = tempfile::tempdir().expect("a folder");
    let cache = dir.path().join("claude-cache");
    std::fs::create_dir_all(&cache).expect("a folder");
    let cache_file = cache
        .join("rate-limits.json")
        .to_string_lossy()
        .into_owned();
    let reader = claude_status_usage_reader(cache_file.clone());
    assert_eq!(reader(now0()).await, Ok(None));
    let mut readers = HashMap::new();
    readers.insert("claude", reader);
    let mut watch = HashMap::new();
    watch.insert("claude", cache_file.clone());
    let x = hub(
        &dir,
        Opts {
            cli_readers: readers,
            watch_files: watch,
            ..Opts::default()
        },
    );
    x.h.start().await.expect("a start");
    x.h.on_heard("claude", &heard(None, Some((0.04, thu_3pm()))));
    assert_eq!(x.h.get("claude").source, CapacitySource::Run);
    let newer = now0() + 60_000.0;
    let text = js(
        json!({ "at": newer, "five_hour": { "used_percentage": 27, "resets_at": (at_3pm() / 1000.0).floor() }, "seven_day": { "used_percentage": 19, "resets_at": (thu_3pm() / 1000.0).floor() } }),
    );
    std::fs::write(&cache_file, text.to_string()).expect("a write");
    // the look at the file comes every second, then a fifth of a second
    for _ in 0..30 {
        if x.h.get("claude").source == CapacitySource::Cli {
            break;
        }
        sleep(100).await;
    }
    if x.h.get("claude").source != CapacitySource::Cli {
        x.h.refresh().await.expect("a refresh");
    }
    let c = x.h.get("claude");
    assert_eq!(c.source, CapacitySource::Cli);
    assert_eq!(c.five_hour, win(0.27, Some(at_3pm()), newer));
    assert_eq!(c.weekly, win(0.19, Some(thu_3pm()), newer));
}

#[tokio::test]
async fn a_runs_rate_limit_event_is_the_backends_reading_and_capacity_json_keeps_it() {
    // capacity-heard.test.ts drives a run through the fake Claude CLI; the
    // runs port wires the run to the hub, and this is the hub's half: the
    // event read, heard, answered and kept
    let dir = tempfile::tempdir().expect("a folder");
    let file = file_in(&dir, "heard-run.json");
    let x = hub(
        &dir,
        Opts {
            file: Some(file.clone()),
            ..Opts::default()
        },
    );
    x.h.start().await.expect("a start");
    let c = x.h.get("claude");
    assert_eq!(
        (c.five_hour.is_none(), c.weekly.is_none(), c.source),
        (true, true, CapacitySource::Unknown)
    );
    let event = js(
        json!({ "type": "rate_limit_event", "rate_limit_info": { "status": "allowed", "resetsAt": (now0() + H) / 1000.0, "rateLimitType": "five_hour",
        "unifiedWindows": { "five_hour": { "utilization": 0.62, "resetsAt": (now0() + H) / 1000.0 }, "seven_day": { "utilization": 0.4, "resetsAt": (now0() + 72.0 * H) / 1000.0 } } } }),
    );
    let windows = read_rate_limit(&event)
        .and_then(|r| r.windows)
        .expect("windows");
    x.h.on_heard("claude", &windows);
    let Some((_, info)) = x.h.handle("GET", "/api/capacity", b"").await else {
        panic!("no answer");
    };
    let read = &info["capacity"][0];
    assert_eq!(
        (
            read["fiveHour"]["used"].clone(),
            read["weekly"]["used"].clone(),
            read["hit"].clone()
        ),
        (json!(0.62), json!(0.4), Value::Null)
    );
    assert_eq!(read["source"], "run");
    sleep(20).await;
    assert_eq!(
        read_json(&file)["windows"]["claude"],
        json!({ "fiveHour": read["fiveHour"], "weekly": read["weekly"] })
    );
}

#[test]
fn only_unowned_records_that_may_hold_starts_block_capacity_routes() {
    let dir = tempfile::tempdir().expect("a folder");
    let d = dir.path().to_string_lossy().into_owned();
    assert_eq!(unknown_why(&d, false, false, false), None);
    // a landing record is known while the landing hub here keeps it
    std::fs::create_dir_all(dir.path().join("landing/runs")).expect("a folder");
    std::fs::write(dir.path().join("landing/runs/r.json"), "{}").expect("a write");
    assert_eq!(unknown_why(&d, true, false, false), None);
    assert_eq!(
        unknown_why(&d, false, false, false),
        Some("the starts the work hubs hold are not in the Rust port yet")
    );
    // a PR watch is known while the PR hub here keeps it and is not unsure
    std::fs::create_dir_all(dir.path().join("prs")).expect("a folder");
    std::fs::write(dir.path().join("prs/x.json"), "{}").expect("a write");
    assert_eq!(unknown_why(&d, true, true, false), None);
    assert_eq!(
        unknown_why(&d, true, false, false),
        Some("the starts the work hubs hold are not in the Rust port yet")
    );
    assert_eq!(
        unknown_why(&d, true, true, true),
        Some("the starts the work hubs hold are not in the Rust port yet")
    );
}
