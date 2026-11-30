//! The cases in `src/core/costs.test.ts`.

use super::*;
use crate::runtypes::{Run, RunResult, RunTokens};
use serde_json::json;

fn tokens(input: f64, cached_input: f64, output: f64) -> RunTokens {
    RunTokens {
        input,
        cached_input,
        output,
        reasoning: 0.0,
        total: input + output,
    }
}

fn entry() -> CostEntry {
    CostEntry {
        at: 1.0,
        service: "codex".into(),
        provider: "openai".into(),
        model: Some("gpt-6".into()),
        repo: None,
        repo_name: None,
        run: None,
        group: None,
        label: None,
        session: None,
        agent_settings: None,
        action: None,
        flow_step: None,
        usd: None,
        tokens: None,
        seconds: None,
    }
}

fn run(harness: &str, result: Option<RunResult>) -> Run {
    let mut value = json!({
        "id": "r1", "repoId": "api", "action": "ask", "verb": "chat", "progress": "",
        "expectsChange": false, "chat": true, "harness": harness, "note": "",
        "status": "idle", "startedAt": 0, "steps": [], "prompt": null,
    });
    if let Some(result) = result {
        value["result"] = serde_json::to_value(result).unwrap();
    }
    serde_json::from_value(value).unwrap()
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

fn close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-9,
        "{actual} is not close to {expected}"
    );
}

#[test]
fn a_claude_chats_cost_so_far_becomes_each_replys_difference() {
    let first = run_delta(&run("claude", Some(result(Some(0.0036), None))), None).unwrap();
    close(first.usd.unwrap(), 0.0036);
    let second = run_delta(
        &run("claude", Some(result(Some(0.0044), None))),
        Some(&first.now),
    )
    .unwrap();
    close(second.usd.unwrap(), 0.0008);
    assert!(
        run_delta(
            &run("claude", Some(result(Some(0.0044), None))),
            Some(&second.now),
        )
        .is_none()
    );
}

#[test]
fn a_decreased_figure_starts_counting_again_and_counts_whole() {
    let seen = RunSeen {
        usd: 0.5,
        tokens: None,
    };
    close(
        run_delta(&run("claude", Some(result(Some(0.002), None))), Some(&seen))
            .unwrap()
            .usd
            .unwrap(),
        0.002,
    );
}

#[test]
fn claude_records_dollar_and_cumulative_model_usage_deltas() {
    let first = run_delta(
        &run(
            "claude",
            Some(result(Some(0.01), Some(tokens(1000.0, 200.0, 50.0)))),
        ),
        None,
    )
    .unwrap();
    close(first.usd.unwrap(), 0.01);
    assert_eq!(first.tokens, Some(tokens(1000.0, 200.0, 50.0)));
    let second = run_delta(
        &run(
            "claude",
            Some(result(Some(0.03), Some(tokens(1500.0, 900.0, 80.0)))),
        ),
        Some(&first.now),
    )
    .unwrap();
    close(second.usd.unwrap(), 0.02);
    assert_eq!(second.tokens, Some(tokens(500.0, 700.0, 30.0)));
    assert!(
        run_delta(
            &run(
                "claude",
                Some(result(Some(0.03), Some(tokens(1500.0, 900.0, 80.0)))),
            ),
            Some(&second.now),
        )
        .is_none()
    );
}

#[test]
fn tokens_without_a_reported_dollar_delta_can_still_be_estimated() {
    let delta = run_delta(
        &run(
            "claude",
            Some(result(None, Some(tokens(100.0, 20.0, 10.0)))),
        ),
        None,
    )
    .unwrap();
    assert_eq!(delta.usd, None);
    assert_eq!(delta.tokens, Some(tokens(100.0, 20.0, 10.0)));
}

#[test]
fn an_explicit_claude_zero_is_known_but_codexs_compatibility_zero_is_not() {
    let claude = run_delta(
        &run(
            "claude",
            Some(result(Some(0.0), Some(tokens(100.0, 20.0, 10.0)))),
        ),
        None,
    )
    .unwrap();
    assert_eq!(claude.usd, Some(0.0));
    assert_eq!(claude.tokens, Some(tokens(100.0, 20.0, 10.0)));
    let codex = run_delta(
        &run(
            "codex",
            Some(result(Some(0.0), Some(tokens(100.0, 20.0, 10.0)))),
        ),
        None,
    )
    .unwrap();
    assert_eq!(codex.usd, None);
    assert_eq!(codex.tokens, Some(tokens(100.0, 20.0, 10.0)));
}

#[test]
fn codexs_thread_total_becomes_each_replys_token_delta_without_dollars() {
    let first = run_delta(
        &run(
            "codex",
            Some(result(Some(0.0), Some(tokens(1000.0, 200.0, 50.0)))),
        ),
        None,
    )
    .unwrap();
    assert_eq!(first.usd, None);
    assert_eq!(first.tokens, Some(tokens(1000.0, 200.0, 50.0)));
    let second = run_delta(
        &run(
            "codex",
            Some(result(Some(0.0), Some(tokens(1500.0, 900.0, 80.0)))),
        ),
        Some(&first.now),
    )
    .unwrap();
    assert_eq!(second.tokens, Some(tokens(500.0, 700.0, 30.0)));
}

#[test]
fn no_result_or_spend_is_no_row() {
    assert!(run_delta(&run("claude", None), None).is_none());
    assert!(run_delta(&run("claude", Some(result(Some(0.0), None))), None).is_none());
    assert!(run_delta(&run("codex", Some(result(Some(0.0), None))), None).is_none());
}

#[test]
fn parse_prices_keeps_well_formed_entries_only_and_keeps_zero() {
    let list = parse_prices(&json!({
        "openai/*": {"perMinute": 0.1, "inputPerM": 0},
        "nokey": {"perMinute": 1},
        "x/y": {"perMinute": -1},
        "a/b": "no"
    }));
    assert_eq!(list.len(), 1);
    assert_eq!(list["openai/*"].per_minute, Some(0.1));
    assert_eq!(list["openai/*"].input_per_m, Some(0.0));
    assert!(parse_prices(&json!([])).is_empty());
}

#[test]
fn a_models_own_price_wins_over_the_provider_wildcard() {
    let list = parse_prices(&json!({
        "openai/gpt-live-1": {"perMinute": 0.2},
        "openai/*": {"perMinute": 0.1}
    }));
    assert_eq!(
        price_of(&list, "openai", Some("gpt-live-1")),
        Some(&list["openai/gpt-live-1"])
    );
    assert_eq!(
        price_of(&list, "openai", Some("other")),
        Some(&list["openai/*"])
    );
    assert_eq!(price_of(&list, "elevenlabs", None), None);
}

#[test]
fn estimate_prices_minutes_and_tokens_with_cached_input_at_its_own_rate() {
    let list = parse_prices(&json!({
        "openai/*": {"perMinute": 0.06, "inputPerM": 2, "cachedInputPerM": 0.5, "outputPerM": 10}
    }));
    let mut voice = entry();
    voice.service = "voice".into();
    voice.seconds = Some(90.0);
    close(estimate(&voice, &list).unwrap(), 0.09);
    let mut agent = entry();
    agent.tokens = Some(tokens(1000.0, 200.0, 100.0));
    close(
        estimate(&agent, &list).unwrap(),
        (800.0 * 2.0 + 200.0 * 0.5 + 100.0 * 10.0) / 1e6,
    );
}

#[test]
fn no_estimate_where_dollars_are_reported_or_the_list_has_nothing_that_fits() {
    let list = parse_prices(&json!({"openai/*": {"perMinute": 1}}));
    let mut reported = entry();
    reported.usd = Some(1.0);
    reported.seconds = Some(60.0);
    assert_eq!(estimate(&reported, &list), None);
    let mut unlisted = entry();
    unlisted.seconds = Some(60.0);
    assert_eq!(estimate(&unlisted, &PriceList::default()), None);
    let output_only = parse_prices(&json!({"openai/*": {"outputPerM": 1}}));
    assert_eq!(estimate(&unlisted, &output_only), None);
    let mut explicit_zero = entry();
    explicit_zero.usd = Some(0.0);
    explicit_zero.seconds = Some(60.0);
    assert_eq!(estimate(&explicit_zero, &list), None);
    let mut zero_usage = entry();
    zero_usage.seconds = Some(0.0);
    assert_eq!(estimate(&zero_usage, &list), Some(0.0));
}

#[test]
fn parse_cost_line_reads_rows_metadata_and_group_and_refuses_non_rows() {
    let mut e = entry();
    e.at = 5.0;
    e.run = Some("r1".into());
    e.tokens = Some(tokens(1.0, 0.0, 1.0));
    e.seconds = Some(3.0);
    assert_eq!(
        parse_cost_line(&serde_json::to_string(&e).unwrap()),
        Some(e.clone())
    );

    let mut routed = entry();
    routed.at = 6.0;
    routed.agent_settings = Some(crate::runtypes::RunAgentSettings {
        harness: "codex".into(),
        model: "gpt-x".into(),
        effort: "high".into(),
        provider: Some("team_1".into()),
    });
    routed.action = Some("flow".into());
    routed.flow_step = Some(crate::runtypes::FlowStepName {
        workflow: "release".into(),
        step: "review".into(),
        source: "user".into(),
    });
    routed.group = Some("g-a1b2c3d4".into());
    assert_eq!(
        parse_cost_line(&serde_json::to_string(&routed).unwrap()),
        Some(routed)
    );

    assert_eq!(parse_cost_line("not json"), None);
    let mut bad_service = e.clone();
    bad_service.service = "fax".into();
    assert_eq!(
        parse_cost_line(&serde_json::to_string(&bad_service).unwrap()),
        None
    );
    let mut bad_at = e;
    bad_at.at = f64::NAN;
    assert_eq!(
        parse_cost_line(&serde_json::to_string(&bad_at).unwrap()),
        None
    );
}

#[test]
fn absent_and_zero_row_values_stay_distinct() {
    let absent = parse_cost_line(r#"{"at":0,"service":"voice","provider":"speech"}"#).unwrap();
    assert_eq!(absent.usd, None);
    assert_eq!(absent.tokens, None);
    assert_eq!(absent.seconds, None);
    let zero = parse_cost_line(
        r#"{"at":0,"service":"voice","provider":"speech","usd":0,"tokens":{},"seconds":0}"#,
    )
    .unwrap();
    assert_eq!(zero.usd, Some(0.0));
    assert_eq!(zero.tokens, Some(RunTokens::default()));
    assert_eq!(zero.seconds, Some(0.0));
    assert_eq!(zero.group, None);
}

#[test]
fn sane_seconds_keeps_a_call_length_and_refuses_nonsense() {
    assert_eq!(sane_seconds(&json!(95.04)), Some(95.0));
    for value in [json!(0), json!(-1), json!("5"), json!(7.0 * 60.0 * 60.0)] {
        assert_eq!(sane_seconds(&value), None);
    }
    assert_eq!(MAX_COST_SECONDS, 6.0 * 60.0 * 60.0);
}

#[test]
fn service_names_cover_only_cost_services() {
    assert_eq!(service_name("claude"), Some("Claude Code"));
    assert_eq!(service_name("speech"), Some("Dictation"));
    assert_eq!(service_name("fax"), None);
}
