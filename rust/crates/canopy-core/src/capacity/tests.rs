//! core/capacity.test.ts, case by case, in UTC as Bun runs it under test.

use super::*;

fn utc(y: i64, m0: i64, d: i64, h: i64, min: i64) -> f64 {
    utc_ms(y, m0, d, h, min).unwrap_or(f64::NAN)
}

fn now() -> f64 {
    utc(2026, 9, 26, 12, 0)
}
fn at_3pm() -> f64 {
    utc(2026, 9, 26, 15, 0)
}
fn thu_3pm() -> f64 {
    utc(2026, 9, 29, 15, 0)
}

const SPENT: &str = "You've hit your limit · resets 3pm";
const OLDER: &str = "Claude AI usage limit reached|1793026800";
const CODEX: &str = "usage limit reached\ntry later";
const WEEKLY: &str = "You've hit your weekly limit · resets Thu 3pm";
const UTC: TimeZone = TimeZone::UTC;

fn hit(text: &str, at: f64) -> Option<CapacityHit> {
    limit_hit_in(text, at, &UTC)
}

fn row(at: f64, usd: Option<f64>, service: &str) -> LedgerRow {
    LedgerRow {
        at,
        service: service.into(),
        usd,
    }
}

fn cap() -> Capacity {
    empty_capacity("claude")
}

fn win(used: f64, resets_at: Option<f64>, read_at: f64) -> Option<Window> {
    Some(Window {
        used,
        resets_at,
        read_at,
    })
}

fn w3(used: f64) -> Option<Window> {
    win(used, Some(at_3pm()), now())
}

fn decide_utc(c: &Capacity, priority: &str, s: &CapacitySettings, at: f64) -> Decision {
    decide_in(c, priority, s, at, &UTC)
}

fn held(hold: &'static str, until: Option<f64>, why: &str) -> Decision {
    Decision::Hold(Hold {
        hold,
        until,
        why: why.into(),
    })
}

fn heard(five: Option<(f64, f64)>, week: Option<(f64, f64)>) -> Heard {
    let w = |p: Option<(f64, f64)>| p.map(|(used, resets_at)| HeardWindow { used, resets_at });
    Heard {
        five_hour: w(five),
        weekly: w(week),
    }
}

#[test]
fn synthetic_p2_shape_a_percentage_or_a_fraction_an_iso_time_or_unix_seconds() {
    let got = read_usage(
        &json!({ "five_hour": { "utilization": 32, "resets_at": "2026-10-26T14:10:00Z" }, "seven_day": { "utilization": 0.61, "resets_at": 1793026800 } }),
        now(),
    );
    assert_eq!(got.0, win(0.32, Some(utc(2026, 9, 26, 14, 10)), now()));
    assert_eq!(got.1, win(0.61, Some(at_3pm()), now()));
}

#[test]
fn a_window_it_does_not_recognise_is_null_garbage_is_two_nulls() {
    let got = read_usage(
        &json!({ "five_hour": { "utilization": "lots" }, "seven_day": { "utilization": 5, "resets_at": null } }),
        now(),
    );
    assert_eq!(got, (None, win(0.05, None, now())));
    assert_eq!(read_usage(&json!("nope"), now()), (None, None));
    assert_eq!(read_usage(&Value::Null, now()), (None, None));
}

#[test]
fn an_impossible_iso_reset_leaves_the_window_readable_without_a_reset() {
    let got = read_usage(
        &json!({ "five_hour": { "utilization": 32, "resets_at": "2026-02-30T14:10:00Z" } }),
        now(),
    );
    assert_eq!(got, (win(0.32, None, now()), None));
    let late = read_usage(
        &json!({ "five_hour": { "utilization": 32, "resets_at": "2026-10-26T25:10:00Z" } }),
        now(),
    );
    assert_eq!(late.0.and_then(|w| w.resets_at), None);
}

#[test]
fn iso_offsets_convert_to_the_same_instant_unix_seconds_remain_supported() {
    let off = read_usage(
        &json!({ "five_hour": { "utilization": 32, "resets_at": "2026-10-26T16:10:00+02:00" } }),
        now(),
    );
    assert_eq!(
        off.0.and_then(|w| w.resets_at),
        Some(utc(2026, 9, 26, 14, 10))
    );
    let secs = read_usage(
        &json!({ "five_hour": { "utilization": 32, "resets_at": 1793026800 } }),
        now(),
    );
    assert_eq!(secs.0.and_then(|w| w.resets_at), Some(at_3pm()));
}

#[test]
fn the_texts_the_probes_expect_are_limits_a_rate_limit_and_a_summary_are_not() {
    for t in [SPENT, OLDER, CODEX, WEEKLY, "You've hit your limit"] {
        assert!(is_limit_text(t), "{t}");
    }
    for t in [
        "",
        "rate limit exceeded, retrying",
        "I checked the rate limit handling",
        "stopped after 3 turns without finishing",
    ] {
        assert!(!is_limit_text(t), "{t}");
    }
    assert_eq!(hit("stopped at the spending limit", now()), None);
}

#[test]
fn a_reset_time_is_read_in_the_backends_clock_as_the_next_such_time() {
    assert_eq!(
        hit(SPENT, now()),
        Some(CapacityHit {
            window: CapacityWindow::FiveHour,
            at: now(),
            resets_at: at_3pm(),
            text: SPENT.into(),
            raw: None
        })
    );
    assert_eq!(
        hit(SPENT, utc(2026, 9, 26, 16, 0)).map(|h| h.resets_at),
        Some(utc(2026, 9, 27, 15, 0))
    );
    assert_eq!(
        hit("You've hit your limit · resets 3:30pm", now()).map(|h| h.resets_at),
        Some(utc(2026, 9, 26, 15, 30))
    );
    assert_eq!(hit(OLDER, now()).map(|h| h.resets_at), Some(at_3pm()));
}

#[test]
fn the_weekly_window_by_its_word_with_a_weekday() {
    let h = hit(WEEKLY, now()).expect("a hit");
    assert_eq!(
        (h.window, h.at, h.resets_at, h.text.as_str()),
        (CapacityWindow::Weekly, now(), thu_3pm(), WEEKLY)
    );
}

#[test]
fn no_reset_named_an_hour_from_now() {
    let h = hit(CODEX, now()).expect("a hit");
    assert_eq!(
        (h.window, h.resets_at, h.text.as_str()),
        (CapacityWindow::FiveHour, now() + HIT_HOLD, CODEX)
    );
}

#[test]
fn observed_cli_wording_a_session_or_5_hour_limit_with_the_zone_the_cli_names() {
    let session = "You've hit your session limit · resets 1:40pm (UTC)";
    let h = hit(session, now()).expect("a hit");
    assert_eq!(
        (h.window, h.resets_at),
        (CapacityWindow::FiveHour, utc(2026, 9, 26, 13, 40))
    );
    let five = "You've hit your 5-hour limit · resets 1:40pm (UTC) · progress saved";
    assert!(is_limit_text(five));
    let h = hit(five, now()).expect("a hit");
    assert_eq!(h.window, CapacityWindow::FiveHour);
    assert_eq!(h.resets_at, utc(2026, 9, 26, 13, 40));
    assert!(!is_limit_text("You've hit your monthly spend limit."));
}

#[test]
fn a_named_zone_is_read_in_that_zone_not_the_backends_clock() {
    let at = |t: &str| hit(t, now()).map(|h| h.resets_at);
    assert_eq!(
        at("You've hit your 5-hour limit · resets 8am (America/Los_Angeles)"),
        Some(at_3pm())
    );
    assert_eq!(
        at("You've hit your 5-hour limit · resets 4am (America/Los_Angeles)"),
        Some(utc(2026, 9, 27, 11, 0))
    );
    assert_eq!(
        at("You've hit your 5-hour limit · resets 3pm (Mars/Base)"),
        Some(at_3pm())
    );
}

#[test]
fn past_a_day_out_the_cli_prints_a_date_with_the_year_only_when_it_differs() {
    let text = "You've hit your weekly limit · resets Oct 29, 3pm (UTC)";
    let h = hit(text, now()).expect("a hit");
    assert_eq!(
        (h.window, h.at, h.resets_at, h.text.as_str()),
        (CapacityWindow::Weekly, now(), thu_3pm(), text)
    );
    let at = |t: &str| hit(t, now()).map(|h| h.resets_at);
    assert_eq!(
        at("You've hit your weekly limit · resets Oct 29, 8:30am (America/Los_Angeles)"),
        Some(utc(2026, 9, 29, 15, 30))
    );
    assert_eq!(
        at("You've hit your weekly limit · resets Jan 2, 2027, 3pm (UTC)"),
        Some(utc(2027, 0, 2, 15, 0))
    );
    assert_eq!(
        at("You've hit your weekly limit · resets Oct 29, 3pm"),
        Some(thu_3pm())
    );
}

#[test]
fn a_hit_stands_until_its_reset_plus_the_grace() {
    let h = hit(SPENT, now());
    assert!(hit_stands(h.as_ref(), at_3pm() + HIT_GRACE - 1.0));
    assert!(!hit_stands(h.as_ref(), at_3pm() + HIT_GRACE));
    assert!(!hit_stands(None, now()));
}

const H: f64 = 60.0 * 60_000.0;

fn rows() -> Vec<LedgerRow> {
    let n = now();
    vec![
        row(n - H, Some(2.0), "claude"),
        row(n - 4.0 * H, Some(1.0), "claude"),
        row(n - 2.0 * H, None, "claude"),
        row(n - 5.0 * H, Some(100.0), "claude"),
        row(n - 6.0 * H, Some(5.0), "claude"),
        row(n - H, Some(7.0), "codex"),
        row(n - H, Some(3.0), "voice"),
    ]
}

#[test]
fn claude_dollars_over_the_last_five_hours_against_the_figure_the_edge_and_null_dollars_count_nothing()
 {
    let got = observe(&cap(), &rows(), Some(10.0), now());
    let want = Capacity {
        five_hour: win(0.3, None, now()),
        source: CapacitySource::Observed,
        ..cap()
    };
    assert_eq!(got.source, want.source);
    let used = got.five_hour.as_ref().map(|w| w.used).unwrap_or(f64::NAN);
    assert!((used - 0.3).abs() < 1e-12);
    assert_eq!(got.five_hour.and_then(|w| w.resets_at), None);
}

#[test]
fn no_figure_no_window_and_unknown_unless_a_hit_stands() {
    assert_eq!(observe(&cap(), &rows(), None, now()), cap());
    let h = hit(SPENT, now());
    let with_hit = Capacity {
        hit: h.clone(),
        ..cap()
    };
    assert_eq!(
        observe(&with_hit, &rows(), None, now()),
        Capacity {
            hit: h,
            source: CapacitySource::Observed,
            ..cap()
        }
    );
}

#[test]
fn a_codex_harness_and_an_endpoint_reading_are_left_as_they_are() {
    let codex = empty_capacity("codex");
    assert_eq!(observe(&codex, &rows(), Some(10.0), now()), codex);
    let read = Capacity {
        five_hour: w3(0.5),
        source: CapacitySource::Endpoint,
        ..cap()
    };
    assert_eq!(observe(&read, &rows(), Some(10.0), now()), read);
}

#[test]
fn stale_past_read_every_or_never_read() {
    let n = now();
    assert!(!stale(win(0.1, None, n - READ_EVERY).as_ref(), n));
    assert!(stale(win(0.1, None, n - READ_EVERY - 1.0).as_ref(), n));
    assert!(stale(None, n));
}

#[test]
fn reset_word_a_time_today_else_a_weekday() {
    assert_eq!(reset_word(at_3pm(), now(), &UTC), "15:00");
    assert_eq!(reset_word(thu_3pm(), now(), &UTC), "Thu");
}

#[test]
fn interactive_always_goes_unknown_holds_nothing() {
    let s = DEFAULT_CAPACITY;
    let h = hit(SPENT, now());
    let spent = Capacity {
        hit: h.clone(),
        five_hour: w3(1.0),
        ..cap()
    };
    assert_eq!(decide_utc(&spent, "interactive", &s, now()), Decision::Go);
    assert_eq!(decide_utc(&cap(), "low", &s, now()), Decision::Go);
    let only_hit = Capacity { hit: h, ..cap() };
    assert_eq!(decide_utc(&only_hit, "low", &s, now()), Decision::Go);
}

#[test]
fn the_thresholds_per_priority() {
    let s = DEFAULT_CAPACITY;
    let ep = |five: Option<Window>, week: Option<Window>| Capacity {
        five_hour: five,
        weekly: week,
        source: CapacitySource::Endpoint,
        ..cap()
    };
    assert_eq!(
        decide_utc(&ep(w3(0.69), None), "low", &s, now()),
        Decision::Go
    );
    assert_eq!(
        decide_utc(&ep(w3(0.7), None), "low", &s, now()),
        held(
            "window",
            Some(at_3pm()),
            "the 5-hour window is at 70% (resets 15:00)"
        )
    );
    assert_eq!(
        decide_utc(&ep(w3(0.89), None), "normal", &s, now()),
        Decision::Go
    );
    assert_eq!(
        decide_utc(&ep(w3(0.9), None), "normal", &s, now()),
        held(
            "window",
            Some(at_3pm()),
            "the 5-hour window is at 90% (resets 15:00)"
        )
    );
    let week = win(0.85, Some(thu_3pm()), now());
    assert_eq!(
        decide_utc(&ep(None, week.clone()), "low", &s, now()),
        held(
            "window",
            Some(thu_3pm()),
            "the weekly window is at 85% (resets Thu)"
        )
    );
    assert_eq!(
        decide_utc(&ep(None, week), "normal", &s, now()),
        Decision::Go
    );
    let observed = Capacity {
        five_hour: win(0.92, None, now()),
        source: CapacitySource::Observed,
        ..cap()
    };
    assert_eq!(
        decide_utc(&observed, "normal", &s, now()),
        held("window", None, "the 5-hour window is at 92%")
    );
}

#[test]
fn the_settings_move_the_thresholds() {
    let c = Capacity {
        five_hour: w3(0.5),
        source: CapacitySource::Endpoint,
        ..cap()
    };
    let s = CapacitySettings {
        low_hold: 0.5,
        ..DEFAULT_CAPACITY
    };
    assert!(matches!(
        decide_utc(&c, "low", &s, now()),
        Decision::Hold(Hold { hold: "window", .. })
    ));
}

#[test]
fn a_hit_holds_normal_and_low_until_its_reset_plus_the_grace_then_is_forgotten() {
    let s = DEFAULT_CAPACITY;
    let c = Capacity {
        hit: hit(SPENT, now()),
        source: CapacitySource::Observed,
        ..cap()
    };
    assert_eq!(
        decide_utc(&c, "normal", &s, now()),
        held(
            "hit",
            Some(at_3pm() + HIT_GRACE),
            "the 5-hour window is spent (resets 15:00)"
        )
    );
    assert!(matches!(
        decide_utc(&c, "low", &s, at_3pm() + HIT_GRACE - 1.0),
        Decision::Hold(Hold { hold: "hit", .. })
    ));
    assert_eq!(
        decide_utc(&c, "low", &s, at_3pm() + HIT_GRACE),
        Decision::Go
    );
}

#[test]
fn a_stale_endpoint_window_is_no_reading() {
    let c = Capacity {
        five_hour: win(0.95, Some(at_3pm()), now() - READ_EVERY - 1.0),
        source: CapacitySource::Endpoint,
        ..cap()
    };
    assert_eq!(
        decide_utc(&c, "low", &DEFAULT_CAPACITY, now()),
        Decision::Go
    );
}

#[test]
fn normalize_capacity_takes_the_safe_defaults() {
    assert_eq!(normalize_capacity(None), DEFAULT_CAPACITY);
    assert_eq!(
        normalize_capacity(Some(
            &json!({ "lowHold": 0.5, "normalHold": 2, "weeklyLowHold": 0, "observedFiveHourUsd": 40 })
        )),
        CapacitySettings {
            low_hold: 0.5,
            normal_hold: 0.9,
            weekly_low_hold: 0.85,
            observed_five_hour_usd: Some(40.0)
        }
    );
    assert_eq!(
        normalize_capacity(Some(&json!({ "observedFiveHourUsd": -1 }))).observed_five_hour_usd,
        None
    );
    assert_eq!(
        normalize_capacity(Some(&json!({ "observedFiveHourUsd": "40" }))).observed_five_hour_usd,
        None
    );
}

#[test]
fn parse_priority_and_later_priority() {
    let got: Vec<Option<&str>> = ["interactive", "normal", "low", "high", "3", ""]
        .iter()
        .map(|w| parse_priority(w))
        .collect();
    assert_eq!(
        got,
        [
            Some("interactive"),
            Some("normal"),
            Some("low"),
            None,
            None,
            None
        ]
    );
    let later: Vec<&str> = ["interactive", "normal", "low"]
        .iter()
        .map(|p| later_priority(p))
        .collect();
    assert_eq!(later, ["normal", "normal", "low"]);
}

#[test]
fn a_holds_words_and_the_error_a_held_start_throws() {
    let c = Capacity {
        hit: hit(SPENT, now()),
        source: CapacitySource::Observed,
        ..cap()
    };
    let Decision::Hold(hold) = decide_utc(&c, "low", &DEFAULT_CAPACITY, now()) else {
        panic!("expected a hold");
    };
    assert_eq!(
        hold_words(&hold),
        "waiting for capacity: the 5-hour window is spent (resets 15:00)"
    );
    let err = CapacityHeld { hold: hold.clone() };
    assert_eq!(
        (err.name(), err.to_string(), err.until()),
        (
            "CapacityHeldError",
            hold_words(&hold),
            Some(at_3pm() + HIT_GRACE)
        )
    );
    let msg = err.to_string();
    assert_eq!(
        [
            is_capacity_words(Some(&msg)),
            is_capacity_words(Some("waiting for capacity (resets 15:00)")),
            is_capacity_words(Some("busy")),
            is_capacity_words(None)
        ],
        [true, true, false, false]
    );
}

#[test]
fn read_rate_limit_reads_the_clis_rate_limit_event_and_nothing_else() {
    assert_eq!(
        read_rate_limit(
            &json!({ "type": "rate_limit_event", "rate_limit_info": { "status": "rejected", "resetsAt": at_3pm() / 1000.0, "rateLimitType": "five_hour" } })
        ),
        Some(RateLimitInfo {
            status: "rejected".into(),
            resets_at: Some(at_3pm()),
            window: Some(CapacityWindow::FiveHour),
            windows: None
        })
    );
    assert_eq!(
        read_rate_limit(
            &json!({ "type": "rate_limit_event", "rate_limit_info": { "status": "allowed", "rateLimitType": "seven_day_opus" } })
        ),
        Some(RateLimitInfo {
            status: "allowed".into(),
            resets_at: None,
            window: Some(CapacityWindow::Weekly),
            windows: None
        })
    );
    assert_eq!(
        read_rate_limit(
            &json!({ "type": "rate_limit_event", "rate_limit_info": { "resetsAt": 5 } })
        ),
        None
    );
    assert_eq!(read_rate_limit(&json!({ "type": "result" })), None);
    assert_eq!(read_rate_limit(&json!("nope")), None);
}

fn limited(text: &str, resets_at: Option<f64>, window: Option<CapacityWindow>) -> Limited {
    Limited {
        at: now(),
        text: text.into(),
        resets_at,
        window,
    }
}

#[test]
fn hit_of_limited_takes_the_events_exact_reset_and_window_over_the_texts() {
    let at = now();
    assert_eq!(
        hit_of_limited_in(&limited(SPENT, None, None), &UTC),
        hit(SPENT, at)
    );
    assert_eq!(
        hit_of_limited_in(
            &limited(SPENT, Some(thu_3pm()), Some(CapacityWindow::Weekly)),
            &UTC
        ),
        Some(CapacityHit {
            window: CapacityWindow::Weekly,
            at,
            resets_at: thu_3pm(),
            text: SPENT.into(),
            raw: None
        })
    );
    // a reset in the past is the event's stale word, not the reset
    assert_eq!(
        hit_of_limited_in(&limited(SPENT, Some(at - 1.0), None), &UTC).map(|h| h.resets_at),
        Some(at_3pm())
    );
    assert_eq!(
        hit_of_limited_in(&limited("the run failed", None, None), &UTC),
        None
    );
    assert_eq!(
        limited_words_in(Some(&limited(SPENT, None, None)), now(), &UTC),
        "waiting for capacity (resets 15:00)"
    );
    assert_eq!(
        limited_words_in(Some(&limited("no limit here", None, None)), now(), &UTC),
        "waiting for capacity"
    );
    assert_eq!(limited_words_in(None, now(), &UTC), "waiting for capacity");
}

#[test]
fn patch_capacity_keeps_what_the_patch_leaves_out_and_refuses_a_bad_value() {
    assert_eq!(
        patch_capacity(
            &DEFAULT_CAPACITY,
            &json!({ "lowHold": 0.6, "observedFiveHourUsd": 40 })
        ),
        Ok(CapacitySettings {
            low_hold: 0.6,
            observed_five_hour_usd: Some(40.0),
            ..DEFAULT_CAPACITY
        })
    );
    let with = CapacitySettings {
        observed_five_hour_usd: Some(40.0),
        ..DEFAULT_CAPACITY
    };
    assert_eq!(
        patch_capacity(&with, &json!({ "observedFiveHourUsd": null })),
        Ok(DEFAULT_CAPACITY)
    );
    assert_eq!(
        patch_capacity(&DEFAULT_CAPACITY, &json!({ "normalHold": 2 })),
        Err("normalHold must be above 0 and at most 1".into())
    );
    assert_eq!(
        patch_capacity(&DEFAULT_CAPACITY, &json!({ "observedFiveHourUsd": -3 })),
        Err("observedFiveHourUsd must be a dollar figure above 0, or null".into())
    );
    assert_eq!(
        patch_capacity(&DEFAULT_CAPACITY, &json!([])),
        Err("the settings must be an object".into())
    );
}

fn event(info: Value) -> Value {
    json!({ "type": "rate_limit_event", "rate_limit_info": info })
}

#[test]
fn read_rate_limit_reads_each_window_the_event_names_one_it_cannot_read_is_left_out() {
    let thu = thu_3pm() / 1000.0;
    let full = event(json!({
        "status": "allowed", "resetsAt": thu, "rateLimitType": "seven_day",
        "overageStatus": "rejected", "overageDisabledReason": "org_level_disabled", "isUsingOverage": false,
        "unifiedWindows": {
            "seven_day": { "utilization": 0.56, "resetsAt": thu, "status": "allowed" },
            "seven_day_overage_included": { "utilization": 0.37, "resetsAt": thu, "status": "allowed" }
        }
    }));
    assert_eq!(
        read_rate_limit(&full),
        Some(RateLimitInfo {
            status: "allowed".into(),
            resets_at: Some(thu_3pm()),
            window: Some(CapacityWindow::Weekly),
            windows: Some(heard(None, Some((0.56, thu_3pm()))))
        })
    );
    let both = event(
        json!({ "status": "allowed_warning", "unifiedWindows": { "five_hour": { "utilization": 0.82, "resetsAt": at_3pm() / 1000.0 }, "seven_day": { "utilization": "lots", "resetsAt": thu } } }),
    );
    assert_eq!(
        read_rate_limit(&both).and_then(|r| r.windows),
        Some(heard(Some((0.82, at_3pm())), None))
    );
    let over = event(
        json!({ "status": "rejected", "unifiedWindows": { "five_hour": { "utilization": 1.04, "resetsAt": at_3pm() / 1000.0 } } }),
    );
    assert_eq!(
        read_rate_limit(&over).and_then(|r| r.windows),
        Some(heard(Some((1.04, at_3pm())), None))
    );
    let no_reset = event(
        json!({ "status": "allowed", "unifiedWindows": { "five_hour": { "utilization": 0.1 } } }),
    );
    assert_eq!(
        read_rate_limit(&no_reset),
        Some(RateLimitInfo {
            status: "allowed".into(),
            resets_at: None,
            window: None,
            windows: None
        })
    );
}

#[test]
fn a_cli_that_names_only_the_limiting_window_gives_that_one_a_models_own_week_is_not_the_plans() {
    let at = at_3pm() / 1000.0;
    let thu = thu_3pm() / 1000.0;
    let windows = |info: Value| read_rate_limit(&event(info)).and_then(|r| r.windows);
    assert_eq!(
        windows(
            json!({ "status": "allowed_warning", "resetsAt": at, "rateLimitType": "five_hour", "utilization": 0.91 })
        ),
        Some(heard(Some((0.91, at_3pm())), None))
    );
    assert_eq!(
        windows(
            json!({ "status": "allowed", "resetsAt": thu, "rateLimitType": "seven_day", "utilization": 0.4 })
        ),
        Some(heard(None, Some((0.4, thu_3pm()))))
    );
    assert_eq!(
        windows(
            json!({ "status": "allowed", "resetsAt": thu, "rateLimitType": "seven_day_opus", "utilization": 0.4 })
        ),
        None
    );
    assert_eq!(
        windows(json!({ "status": "allowed", "resetsAt": at, "rateLimitType": "five_hour" })),
        None
    );
}

#[test]
fn read_codex_limits_a_window_by_its_length_the_share_out_of_100() {
    let at = at_3pm() / 1000.0;
    let thu = thu_3pm() / 1000.0;
    let params = json!({ "rateLimits": { "limitId": "codex", "limitName": null, "primary": { "usedPercent": 3, "windowDurationMins": 10080, "resetsAt": thu }, "secondary": null, "credits": { "hasCredits": false, "unlimited": false, "balance": "0" }, "planType": "prolite", "rateLimitReachedType": null } });
    assert_eq!(
        read_codex_limits(&params),
        Some(heard(None, Some((0.03, thu_3pm()))))
    );
    assert_eq!(
        read_codex_limits(
            &json!({ "rateLimits": { "primary": { "usedPercent": 40, "windowDurationMins": 300, "resetsAt": at }, "secondary": { "usedPercent": 12, "windowDurationMins": 10080, "resetsAt": thu } } })
        ),
        Some(heard(Some((0.4, at_3pm())), Some((0.12, thu_3pm()))))
    );
    assert_eq!(
        read_codex_limits(
            &json!({ "rateLimits": { "primary": { "usedPercent": 40, "windowDurationMins": 60, "resetsAt": at } } })
        ),
        None
    );
    assert_eq!(
        read_codex_limits(
            &json!({ "rateLimits": { "primary": { "usedPercent": 40, "windowDurationMins": 300 } } })
        ),
        None
    );
    assert_eq!(read_codex_limits(&json!({})), None);
    assert_eq!(read_codex_limits(&json!("nope")), None);
}

#[test]
fn hear_the_count_becomes_the_reading_a_window_it_leaves_out_stays_and_a_ledger_estimate_gives_way()
{
    let first = hear(&cap(), &heard(None, Some((0.56, thu_3pm()))), now());
    assert_eq!(
        first,
        Capacity {
            weekly: win(0.56, Some(thu_3pm()), now()),
            source: CapacitySource::Run,
            ..cap()
        }
    );
    let later = now() + 60_000.0;
    assert_eq!(
        hear(&first, &heard(Some((0.2, at_3pm())), None), later),
        Capacity {
            five_hour: win(0.2, Some(at_3pm()), later),
            weekly: win(0.56, Some(thu_3pm()), now()),
            source: CapacitySource::Run,
            ..cap()
        }
    );
    let observed = Capacity {
        five_hour: win(0.75, None, now()),
        source: CapacitySource::Observed,
        ..cap()
    };
    assert_eq!(
        hear(&observed, &heard(None, Some((0.56, thu_3pm()))), now()),
        Capacity {
            weekly: win(0.56, Some(thu_3pm()), now()),
            source: CapacitySource::Run,
            ..cap()
        }
    );
    let h = hit(SPENT, now());
    let with_hit = Capacity {
        hit: h.clone(),
        source: CapacitySource::Observed,
        ..cap()
    };
    let got = hear(&with_hit, &heard(Some((1.0, at_3pm())), None), now());
    assert_eq!((got.hit, got.source), (h, CapacitySource::Run));
}

#[test]
fn hear_an_endpoint_reading_is_left_alone_and_a_window_already_past_its_reset_is_no_reading() {
    let endpoint = Capacity {
        five_hour: w3(0.3),
        source: CapacitySource::Endpoint,
        ..cap()
    };
    assert_eq!(
        hear(&endpoint, &heard(Some((0.9, at_3pm())), None), now()),
        endpoint
    );
    assert_eq!(
        hear(&cap(), &heard(Some((0.9, now() - 1.0)), None), now()),
        cap()
    );
    assert_eq!(hear(&cap(), &Heard::default(), now()), cap());
}

#[test]
fn fade_a_window_past_its_reset_is_dropped_and_with_none_left_the_reading_is_unknown_again() {
    let both = Capacity {
        five_hour: win(0.9, Some(at_3pm()), now()),
        weekly: win(0.5, Some(thu_3pm()), now()),
        source: CapacitySource::Run,
        ..cap()
    };
    assert_eq!(fade(&both, at_3pm() - 1.0), both);
    assert_eq!(
        fade(&both, at_3pm()),
        Capacity {
            weekly: win(0.5, Some(thu_3pm()), now()),
            source: CapacitySource::Run,
            ..cap()
        }
    );
    assert_eq!(fade(&both, thu_3pm()), cap());
    let h = hit(SPENT, now());
    let spent = Capacity {
        five_hour: win(1.0, Some(now() + 1.0), now()),
        source: CapacitySource::Run,
        hit: h.clone(),
        ..cap()
    };
    assert_eq!(
        fade(&spent, now() + 1.0),
        Capacity {
            source: CapacitySource::Observed,
            hit: h,
            ..cap()
        }
    );
    let ledger = Capacity {
        five_hour: win(0.4, None, now()),
        source: CapacitySource::Observed,
        ..cap()
    };
    assert_eq!(fade(&ledger, thu_3pm()), ledger);
}

#[test]
fn decide_a_runs_reading_holds_until_its_reset_however_old_and_nothing_after_it() {
    let s = DEFAULT_CAPACITY;
    let old = now() - 2.0 * H;
    let five = Capacity {
        five_hour: win(0.95, Some(at_3pm()), old),
        source: CapacitySource::Run,
        ..cap()
    };
    assert_eq!(
        decide_utc(&five, "normal", &s, now()),
        held(
            "window",
            Some(at_3pm()),
            "the 5-hour window is at 95% (resets 15:00)"
        )
    );
    assert_eq!(decide_utc(&five, "interactive", &s, now()), Decision::Go);
    assert_eq!(decide_utc(&five, "normal", &s, at_3pm()), Decision::Go);
    let week = Capacity {
        weekly: win(0.86, Some(thu_3pm()), old),
        source: CapacitySource::Run,
        ..cap()
    };
    assert_eq!(
        decide_utc(&week, "low", &s, now()),
        held(
            "window",
            Some(thu_3pm()),
            "the weekly window is at 86% (resets Thu)"
        )
    );
    assert_eq!(decide_utc(&week, "normal", &s, now()), Decision::Go);
    assert_eq!(decide_utc(&week, "low", &s, thu_3pm()), Decision::Go);
}

#[test]
fn observe_leaves_a_runs_reading_as_it_is_figure_or_no_figure() {
    let heard_week = Capacity {
        weekly: win(0.56, Some(thu_3pm()), now()),
        source: CapacitySource::Run,
        ..cap()
    };
    assert_eq!(
        observe(
            &heard_week,
            &[row(now() - 1.0, Some(20.0), "claude")],
            Some(40.0),
            now()
        ),
        heard_week
    );
    assert_eq!(observe(&heard_week, &[], None, now()), heard_week);
}

fn agy_json(groups: Value, status: &str) -> Value {
    json!({ "conversation_id": "", "status": status, "response": "", "duration_seconds": 0, "num_turns": 0, "command": { "name": "usage", "data": { "groups": groups } } })
}

fn close(a: Option<f64>, b: f64) -> bool {
    a.is_some_and(|a| (a - b).abs() < 1e-6)
}

#[test]
fn reads_agy_usage_json_converts_remaining_fraction_drops_epoch_0_resets_picks_tightest_group() {
    let sample = agy_json(
        json!([
            { "name": "Gemini Models", "buckets": [
                { "id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.98, "reset_time": "2026-10-29T15:00:00Z" },
                { "id": "gemini-5h", "window": "5h", "remaining_fraction": 0.95, "reset_time": "2026-10-26T15:00:00Z" }
            ] },
            { "name": "Claude and GPT models", "buckets": [
                { "id": "3p-weekly", "window": "weekly", "remaining_fraction": 1, "reset_time": "1970-01-01T00:00:00Z" },
                { "id": "3p-5h", "window": "5h", "remaining_fraction": 1, "reset_time": "1970-01-01T00:00:00Z" }
            ] }
        ]),
        "SUCCESS",
    );
    let (five, week) = read_antigravity_usage(&sample, now()).expect("a reading");
    assert_eq!(five.as_ref().and_then(|w| w.resets_at), Some(at_3pm()));
    assert_eq!(five.as_ref().map(|w| w.read_at), Some(now()));
    assert!(close(five.as_ref().map(|w| w.used), 0.05));
    assert_eq!(week.as_ref().and_then(|w| w.resets_at), Some(thu_3pm()));
    assert!(close(week.as_ref().map(|w| w.used), 0.02));

    let tighter = agy_json(
        json!([
            { "name": "Gemini Models", "buckets": [{ "window": "5h", "remaining_fraction": 0.9, "reset_time": "2026-10-26T15:00:00Z" }] },
            { "name": "Claude and GPT models", "buckets": [{ "window": "5h", "remaining_fraction": 0.2, "reset_time": "2026-10-26T14:00:00Z" }] }
        ]),
        "SUCCESS",
    );
    let (five, week) = read_antigravity_usage(&tighter, now()).expect("a reading");
    assert!(close(five.as_ref().map(|w| w.used), 0.8));
    assert_eq!(
        five.and_then(|w| w.resets_at),
        Some(utc(2026, 9, 26, 14, 0))
    );
    assert_eq!(week, None);

    let unused = agy_json(
        json!([{ "name": "Gemini Models", "buckets": [
            { "window": "weekly", "remaining_fraction": 1, "reset_time": "1970-01-01T00:00:00Z" },
            { "window": "5h", "remaining_fraction": 1, "reset_time": "1970-01-01T00:00:00Z" }
        ] }]),
        "SUCCESS",
    );
    assert_eq!(
        read_antigravity_usage(&unused, now()),
        Some((win(0.0, None, now()), win(0.0, None, now())))
    );

    assert_eq!(
        read_antigravity_usage(&agy_json(json!([]), "ERROR"), now()),
        None
    );
    assert_eq!(
        read_antigravity_usage(
            &json!({ "status": "SUCCESS", "command": { "name": "models", "data": { "groups": [] } } }),
            now()
        ),
        None
    );
    assert_eq!(
        read_antigravity_usage(&agy_json(json!([]), "SUCCESS"), now()),
        None
    );
    assert_eq!(read_antigravity_usage(&json!("nope"), now()), None);
}

#[test]
fn cli_source_fade_drops_expired_resets_while_keeping_unused_windows_and_decide_holds_until_reset()
{
    let agy = |five: Option<Window>, week: Option<Window>| Capacity {
        five_hour: five,
        weekly: week,
        source: CapacitySource::Cli,
        ..empty_capacity("antigravity")
    };
    let both = agy(
        win(0.95, Some(at_3pm()), now()),
        win(0.2, Some(thu_3pm()), now()),
    );
    assert_eq!(fade(&both, at_3pm() - 1.0), both);
    assert_eq!(
        fade(&both, at_3pm()),
        agy(None, win(0.2, Some(thu_3pm()), now()))
    );
    assert_eq!(fade(&both, thu_3pm()), empty_capacity("antigravity"));
    let idle = agy(win(0.0, None, now()), win(0.0, None, now()));
    assert_eq!(fade(&idle, thu_3pm()), idle);
    let old = now() - 2.0 * H;
    let high = agy(win(0.95, Some(at_3pm()), old), None);
    assert_eq!(
        decide_utc(&high, "normal", &DEFAULT_CAPACITY, now()),
        held(
            "window",
            Some(at_3pm()),
            "the 5-hour window is at 95% (resets 15:00)"
        )
    );
    assert_eq!(
        decide_utc(&high, "normal", &DEFAULT_CAPACITY, at_3pm()),
        Decision::Go
    );
}

#[test]
fn read_claude_status_limits_parses_statusline_rate_limits_cache_and_drops_expired_windows() {
    let at_ms = now() - 120_000.0;
    let sample = json!({
        "at": at_ms,
        "five_hour": { "used_percentage": 23.5, "resets_at": (at_3pm() / 1000.0).floor() },
        "seven_day": { "used_percentage": 18, "resets_at": (thu_3pm() / 1000.0).floor() }
    });
    let (five, week) = read_claude_status_limits(&sample, now(), now()).expect("a reading");
    assert!(close(five.as_ref().map(|w| w.used), 0.235));
    assert_eq!(five.as_ref().and_then(|w| w.resets_at), Some(at_3pm()));
    assert_eq!(five.as_ref().map(|w| w.read_at), Some(at_ms));
    assert_eq!(week, win(0.18, Some(thu_3pm()), at_ms));
    let wrapped = json!({ "rate_limits": {
        "five_hour": { "used_percentage": 50, "resets_at": ((now() - 1000.0) / 1000.0).floor() },
        "seven_day": { "used_percentage": 12, "resets_at": (thu_3pm() / 1000.0).floor() }
    } });
    assert_eq!(
        read_claude_status_limits(&wrapped, now(), at_ms),
        Some((None, win(0.12, Some(thu_3pm()), at_ms)))
    );
    assert_eq!(
        read_claude_status_limits(
            &json!({ "five_hour": { "used_percentage": 10, "resets_at": 1 } }),
            now(),
            now()
        ),
        None
    );
    assert_eq!(
        read_claude_status_limits(&json!("nope"), now(), now()),
        None
    );
}

#[test]
fn merge_cli_preserves_strictly_newer_run_readings_updates_on_fresher_snapshots_and_returns_same_ref_when_unchanged()
 {
    let n = now();
    let older_run = Capacity {
        five_hour: win(0.1, Some(at_3pm()), n - 60_000.0),
        weekly: win(0.04, Some(thu_3pm()), n - 60_000.0),
        source: CapacitySource::Run,
        ..cap()
    };
    let cache = (win(0.25, Some(at_3pm()), n), win(0.12, Some(thu_3pm()), n));
    let updated = merge_cli(&older_run, &cache, n);
    assert_eq!(
        updated,
        Capacity {
            five_hour: cache.0.clone(),
            weekly: cache.1.clone(),
            source: CapacitySource::Cli,
            ..older_run.clone()
        }
    );
    assert_eq!(merge_cli(&updated, &cache, n), updated);
    let newer_run = Capacity {
        five_hour: win(0.3, Some(at_3pm()), n + 30_000.0),
        weekly: win(0.15, Some(thu_3pm()), n + 30_000.0),
        source: CapacitySource::Run,
        ..cap()
    };
    assert_eq!(merge_cli(&newer_run, &cache, n + 30_000.0), newer_run);
    let ep = Capacity {
        five_hour: win(0.1, Some(at_3pm()), n - 60_000.0),
        source: CapacitySource::Endpoint,
        ..cap()
    };
    assert_eq!(merge_cli(&ep, &cache, n), ep);
}

#[test]
fn a_capacity_and_a_kept_hit_serialize_as_the_typescript_writes_them() {
    let c = Capacity {
        weekly: win(0.56, Some(thu_3pm()), now()),
        source: CapacitySource::Run,
        hit: kept_hit(
            &json!({"window": "fiveHour", "at": 1.0, "resetsAt": 2, "text": "x", "extra": [1.0]}),
        ),
        ..cap()
    };
    assert_eq!(
        serde_json::to_string(&c).unwrap_or_default(),
        format!(
            r#"{{"harness":"claude","fiveHour":null,"weekly":{{"used":0.56,"resetsAt":{},"readAt":{}}},"source":"run","hit":{{"window":"fiveHour","at":1,"resetsAt":2,"text":"x","extra":[1]}}}}"#,
            thu_3pm() as i64,
            now() as i64
        )
    );
    assert_eq!(
        serde_json::to_string(&DEFAULT_CAPACITY).unwrap_or_default(),
        r#"{"lowHold":0.7,"normalHold":0.9,"weeklyLowHold":0.85,"observedFiveHourUsd":null}"#
    );
}
