//! The cases in `src/core/costledger.test.ts`.

use super::*;
use crate::costs::{CostEntry, PriceList};
use crate::runtypes::{FlowStepName, Run, RunAgentSettings, RunResult, RunTokens};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde_json::json;
use std::sync::{Arc, Mutex};
use tokio::io::AsyncWriteExt;

fn entry(at: f64) -> CostEntry {
    CostEntry {
        at,
        service: "voice".into(),
        provider: "elevenlabs".into(),
        model: None,
        repo: Some("/r/api".into()),
        repo_name: Some("api".into()),
        run: None,
        group: None,
        label: Some("voice call".into()),
        session: None,
        agent_settings: None,
        action: None,
        flow_step: None,
        usd: None,
        tokens: None,
        seconds: Some(60.0),
    }
}

fn tokens(input: f64, cached_input: f64, output: f64) -> RunTokens {
    RunTokens {
        input,
        cached_input,
        output,
        reasoning: 0.0,
        total: input + output,
    }
}

fn result(cost_usd: Option<f64>, token_counts: Option<RunTokens>) -> RunResult {
    RunResult {
        text: String::new(),
        cost_usd,
        duration_ms: 1.0,
        turns: 1.0,
        tokens: token_counts,
        ..RunResult::default()
    }
}

fn run(harness: &str, id: &str, session: Option<&str>, result: Option<RunResult>) -> Run {
    let mut value = json!({
        "id": id,
        "repoId": "api",
        "action": "ask",
        "verb": "chat",
        "progress": "working",
        "expectsChange": false,
        "chat": true,
        "harness": harness,
        "note": "",
        "status": "idle",
        "startedAt": 1,
        "steps": [],
        "prompt": null,
    });
    if let Some(session) = session {
        value["session"] = json!(session);
    }
    if let Some(result) = result {
        value["result"] = serde_json::to_value(result).unwrap();
    }
    serde_json::from_value(value).unwrap()
}

fn utc_ms(year: i16, month: i8, day: i8, hour: i8) -> f64 {
    Date::new(year, month, day)
        .unwrap()
        .at(hour, 0, 0, 0)
        .to_zoned_datetime(TimeZone::UTC)
        .unwrap()
        .timestamp()
        .as_millisecond() as f64
}

fn close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-9,
        "{actual} is not close to {expected}"
    );
}

#[tokio::test]
async fn rows_go_to_their_month_file_and_return_oldest_first_from_the_window() {
    let scratch = tempfile::tempdir().unwrap();
    let ledger = scratch.path().join("ledger").to_string_lossy().into_owned();
    let sep30 = utc_ms(2026, 9, 30, 12);
    let oct2 = utc_ms(2026, 10, 2, 12);

    append_cost_at(&entry(oct2), &ledger).await.unwrap();
    append_cost_at(&entry(sep30), &ledger).await.unwrap();
    assert_eq!(month_file_in(sep30, &TimeZone::UTC), "2026-09.jsonl");
    assert_eq!(
        read_costs_at(sep30, &ledger)
            .await
            .iter()
            .map(|e| e.at)
            .collect::<Vec<_>>(),
        vec![sep30, oct2]
    );
    assert_eq!(
        read_costs_at(utc_ms(2026, 10, 1, 0), &ledger)
            .await
            .iter()
            .map(|e| e.at)
            .collect::<Vec<_>>(),
        vec![oct2]
    );
    assert!(
        read_costs_at(0.0, &scratch.path().join("none").to_string_lossy())
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn missing_files_and_malformed_lines_are_skipped() {
    let scratch = tempfile::tempdir().unwrap();
    let ledger = scratch.path().join("torn").to_string_lossy().into_owned();
    let oct2 = utc_ms(2026, 10, 2, 12);

    append_cost_at(&entry(oct2), &ledger).await.unwrap();
    let path = std::path::Path::new(&ledger).join("2026-10.jsonl");
    let mut file = tokio::fs::OpenOptions::new()
        .append(true)
        .open(path)
        .await
        .unwrap();
    file.write_all(
        format!(
            "{}\n{{\"at\": 1, \"serv",
            serde_json::to_string(&entry(oct2)).unwrap()
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    // Only ASCII year-month names are journal files in the TS reader.
    tokio::fs::write(
        std::path::Path::new(&ledger).join("２０２６-１０.jsonl"),
        serde_json::to_string(&entry(oct2)).unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(read_costs_at(0.0, &ledger).await.len(), 2);
}

#[tokio::test]
async fn the_price_list_distinguishes_missing_from_broken_and_enriches_rows() {
    let scratch = tempfile::tempdir().unwrap();
    let missing = scratch.path().join("missing.json");
    assert_eq!(load_prices_at(missing.to_str().unwrap()).await, None);

    let broken = scratch.path().join("broken.json");
    tokio::fs::write(&broken, b"{ nope").await.unwrap();
    assert_eq!(
        load_prices_at(broken.to_str().unwrap()).await,
        Some(PriceList::new())
    );

    let prices = scratch.path().join("prices.json");
    tokio::fs::write(&prices, r#"{"elevenlabs/*":{"perMinute":0.1}}"#)
        .await
        .unwrap();
    let prices = load_prices_at(prices.to_str().unwrap()).await.unwrap();
    let rows = served_rows(&[entry(1.0)], Some(&prices), |path| {
        (path == "/r/api").then(|| "dev/api".into())
    });
    assert_eq!(rows[0].repo_id.as_deref(), Some("dev/api"));
    close(rows[0].est_usd.unwrap(), 0.1);
}

#[tokio::test]
async fn run_costs_write_one_row_per_reply_that_spent_something_with_repo_path() {
    let rows = Arc::new(Mutex::new(Vec::<CostEntry>::new()));
    let sink = rows.clone();
    let costs = RunCosts::new(
        move |e| sink.lock().unwrap().push(e),
        |id| {
            (id == "api").then(|| CostRepo {
                path: "/r/api".into(),
                name: "api".into(),
            })
        },
    );
    let first = run("claude", "r1", Some("s1"), None);

    costs.on_run(&first);
    costs.on_run(&Run {
        result: Some(result(Some(0.01), None)),
        ..first.clone()
    });
    costs.on_run(&Run {
        result: Some(result(Some(0.01), None)),
        ..first.clone()
    });
    costs.on_run(&Run {
        result: Some(result(Some(0.03), None)),
        ..first
    });
    costs.settled().await;

    let rows = rows.lock().unwrap().clone();
    assert_eq!(rows.len(), 2);
    close(rows[0].usd.unwrap(), 0.01);
    close(rows[1].usd.unwrap(), 0.02);
    assert_eq!(rows[0].repo.as_deref(), Some("/r/api"));
    assert_eq!(rows[0].session.as_deref(), Some("s1"));
    assert_eq!(rows[0].model, None);
    assert_eq!(rows[0].service, "claude");
    assert_eq!(rows[0].provider, "anthropic");
    assert_eq!(rows[0].run.as_deref(), Some("r1"));
    assert_eq!(rows[0].label.as_deref(), Some("chat"));
}

#[tokio::test]
async fn accounting_rows_keep_reported_route_and_model_then_use_selected_fallbacks() {
    let rows = Arc::new(Mutex::new(Vec::<CostEntry>::new()));
    let sink = rows.clone();
    let costs = RunCosts::new(
        move |e| sink.lock().unwrap().push(e),
        |_| {
            Some(CostRepo {
                path: "/r/api".into(),
                name: "api".into(),
            })
        },
    );
    let mut selected = run(
        "codex",
        "r-provider",
        None,
        Some(result(None, Some(tokens(100.0, 20.0, 10.0)))),
    );
    selected.action = "flow".into();
    selected.verb = "review".into();
    selected.flow_step = Some(FlowStepName {
        workflow: "release".into(),
        step: "review".into(),
        source: "user".into(),
    });
    selected.agent_settings = Some(RunAgentSettings {
        harness: "codex".into(),
        model: "gpt-selected".into(),
        effort: "high".into(),
        provider: Some("team_selected".into()),
    });
    selected.result.as_mut().unwrap().model = Some("gpt-reported".into());
    selected.result.as_mut().unwrap().provider = Some("team_actual".into());
    selected.result.as_mut().unwrap().tokens = Some(tokens(100.0, 20.0, 10.0));
    costs.on_run(&selected);

    let mut fallback = selected.clone();
    fallback.id = "r-fallback".into();
    fallback.agent_settings.as_mut().unwrap().effort = "medium".into();
    fallback.agent_settings.as_mut().unwrap().provider = Some("team_fallback".into());
    fallback.result.as_mut().unwrap().model = None;
    fallback.result.as_mut().unwrap().provider = None;
    fallback.result.as_mut().unwrap().tokens = Some(tokens(10.0, 0.0, 1.0));
    costs.on_run(&fallback);
    costs.settled().await;

    let rows = rows.lock().unwrap().clone();
    assert_eq!(rows[0].provider, "team_actual");
    assert_eq!(rows[0].model.as_deref(), Some("gpt-reported"));
    assert_eq!(rows[0].agent_settings, selected.agent_settings);
    assert_eq!(rows[0].action.as_deref(), Some("flow"));
    assert_eq!(rows[0].flow_step, selected.flow_step);
    assert_eq!(rows[0].tokens.unwrap().total, 110.0);
    assert_eq!(rows[1].provider, "team_fallback");
    assert_eq!(rows[1].model.as_deref(), Some("gpt-selected"));
    assert_eq!(rows[1].tokens.unwrap().total, 11.0);
}

#[tokio::test]
async fn antigravity_rows_default_to_google_and_claude_keeps_dollars_and_tokens() {
    let rows = Arc::new(Mutex::new(Vec::<CostEntry>::new()));
    let sink = rows.clone();
    let costs = RunCosts::new(move |e| sink.lock().unwrap().push(e), |_| None);
    let mut antigravity = run(
        "antigravity",
        "r-antigravity",
        None,
        Some(result(None, Some(tokens(10.0, 0.0, 2.0)))),
    );
    costs.on_run(&antigravity);
    antigravity.result = Some(result(Some(0.02), Some(tokens(200.0, 100.0, 50.0))));
    antigravity.harness = "claude".into();
    antigravity.id = "r-claude-usage".into();
    antigravity.session = Some("s-usage".into());
    antigravity.agent_settings = None;
    antigravity.result.as_mut().unwrap().model = Some("claude-sonnet-5".into());
    antigravity.result.as_mut().unwrap().provider = Some("anthropic".into());
    costs.on_run(&antigravity);
    costs.settled().await;

    let rows = rows.lock().unwrap().clone();
    assert_eq!(rows[0].provider, "google");
    assert_eq!(rows[0].tokens.unwrap().total, 12.0);
    assert_eq!(rows[1].provider, "anthropic");
    assert_eq!(rows[1].model.as_deref(), Some("claude-sonnet-5"));
    close(rows[1].usd.unwrap(), 0.02);
    assert_eq!(rows[1].tokens.unwrap().total, 250.0);
}

#[tokio::test]
async fn a_resumed_session_uses_memory_then_scratch_journal_totals_after_restart() {
    let rows = Arc::new(Mutex::new(Vec::<CostEntry>::new()));
    let sink = rows.clone();
    let write = move |e| sink.lock().unwrap().push(e);
    let first = run("claude", "r1", Some("s9"), Some(result(Some(0.2), None)));
    let costs = RunCosts::new(write, |_| None);
    costs.on_run(&first);
    let mut second = first.clone();
    second.id = "r2".into();
    second.result = Some(result(Some(0.5), None));
    costs.on_run(&second);
    costs.settled().await;
    let rows_now = rows.lock().unwrap().clone();
    assert_eq!(
        rows_now
            .iter()
            .map(|r| r.run.as_deref())
            .collect::<Vec<_>>(),
        vec![Some("r1"), Some("r2")]
    );
    close(rows_now[1].usd.unwrap(), 0.3);

    let scratch = tempfile::tempdir().unwrap();
    let ledger = scratch
        .path()
        .join("restart")
        .to_string_lossy()
        .into_owned();
    for row in &rows_now {
        append_cost_at(row, &ledger).await.unwrap();
    }
    let persisted = read_costs_at(0.0, &ledger).await;
    assert!(session_seen(&persisted, "s9").is_some());

    let fresh_rows = rows.clone();
    let fresh_ledger = ledger.clone();
    let fresh = RunCosts::with_prior(
        move |e| fresh_rows.lock().unwrap().push(e),
        |_| None,
        move |session| {
            let ledger = fresh_ledger.clone();
            async move {
                let rows = read_costs_at(0.0, &ledger).await;
                session_seen(&rows, &session)
            }
        },
    );
    let mut third = first;
    third.id = "r3".into();
    third.result = Some(result(Some(0.9), None));
    fresh.on_run(&third);
    fresh.settled().await;
    let rows = rows.lock().unwrap().clone();
    close(rows.last().unwrap().usd.unwrap(), 0.4);
    assert!(session_seen(&persisted, "nope").is_none());
}

#[test]
fn since_days_is_local_midnight_and_host_of_names_a_speech_server() {
    let now = utc_ms(2026, 10, 20, 15);
    assert_eq!(
        since_days_in(1, now, &TimeZone::UTC),
        utc_ms(2026, 10, 20, 0)
    );
    assert_eq!(
        since_days_in(7, now, &TimeZone::UTC),
        utc_ms(2026, 10, 14, 0)
    );
    let santiago = TimeZone::get("America/Santiago").unwrap();
    let skipped_midnight = utc_ms(2024, 9, 8, 16);
    assert_eq!(
        since_days_in(2, skipped_midnight, &santiago),
        utc_ms(2024, 9, 7, 5)
    );
    assert_eq!(
        since_days_in(0, skipped_midnight, &santiago),
        utc_ms(2024, 9, 9, 4)
    );
    assert_eq!(host_of("http://100.68.139.95:4000"), "100.68.139.95");
    assert_eq!(host_of("not a url"), "speech");
}

#[tokio::test]
async fn group_attribution_is_kept_on_ask_and_compare_rows() {
    let rows = Arc::new(Mutex::new(Vec::<CostEntry>::new()));
    let sink = rows.clone();
    let costs = RunCosts::new(move |e| sink.lock().unwrap().push(e), |_| None);
    for action in ["ask", "compare"] {
        let mut run = run("claude", action, None, Some(result(Some(0.01), None)));
        run.action = action.into();
        run.group = Some("g-a1b2c3d4".into());
        costs.on_run(&run);
    }
    costs.settled().await;
    let rows = rows.lock().unwrap().clone();
    assert_eq!(
        rows.iter().map(|r| r.action.as_deref()).collect::<Vec<_>>(),
        vec![Some("ask"), Some("compare")]
    );
    assert_eq!(
        rows.iter().map(|r| r.group.as_deref()).collect::<Vec<_>>(),
        vec![Some("g-a1b2c3d4"), Some("g-a1b2c3d4")]
    );
}
