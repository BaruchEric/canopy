//! core/health.test.ts, case by case.

use super::*;

const T: HealthTimings = HealthTimings {
    base: 1000.0,
    cap: 60_000.0,
    reset_after: 300_000.0,
    heal_max: HEAL_MAX,
};

fn make(heal: HealMode, now: f64) -> HealthCheck {
    new_check(
        CheckShape {
            id: "canopy:x".into(),
            label: "x".into(),
            scope: HealthScope::Canopy,
            heal,
            button: matches!(heal, HealMode::Auto | HealMode::Button),
        },
        now,
        None,
    )
}

fn auto() -> HealthCheck {
    make(HealMode::Auto, 0.0)
}

fn ev(at: f64, state: HealthState, why: Option<&str>) -> HealthEvent {
    HealthEvent {
        at,
        state,
        why: why.map(String::from),
    }
}

fn kept(history: Vec<HealthEvent>, last_ok: Option<f64>) -> HealthCheck {
    new_check(
        CheckShape {
            id: "canopy:x".into(),
            label: "x".into(),
            scope: HealthScope::Canopy,
            heal: HealMode::None,
            button: false,
        },
        1000.0,
        Some(&HealthRecord { last_ok, history }),
    )
}

fn off() -> ProbeResult {
    ProbeResult::off()
}

#[test]
fn starts_unknown_with_nothing_on_record() {
    let c = make(HealMode::Auto, 5.0);
    assert_eq!(c.state, HealthState::Unknown);
    assert_eq!(c.since, 5.0);
    assert_eq!(c.last_ok, None);
    assert_eq!(c.fails, 0);
    assert!(c.history.is_empty());
}

#[test]
fn a_kept_record_comes_back_still_unknown_until_it_answers() {
    let c = kept(vec![ev(10.0, HealthState::Ok, None)], Some(10.0));
    assert_eq!(c.state, HealthState::Unknown);
    assert_eq!(c.since, 1000.0);
    assert_eq!(c.last_ok, Some(10.0));
    assert_eq!(c.history, vec![ev(10.0, HealthState::Ok, None)]);
}

#[test]
fn a_first_answer_that_matches_the_record_carries_its_stretch_on() {
    let (check, _) = observe(
        &kept(vec![ev(10.0, HealthState::Down, Some("old"))], None),
        &fail("refused", None),
        1200.0,
        &T,
    );
    assert_eq!(check.state, HealthState::Down);
    assert_eq!(check.since, 10.0);
    assert_eq!(check.why.as_deref(), Some("refused"));
    assert_eq!(check.history.len(), 1);
}

#[test]
fn a_first_answer_that_differs_starts_a_stretch_and_later_ones_change_as_ever() {
    let c = observe(
        &kept(vec![ev(10.0, HealthState::Down, Some("old"))], None),
        &pass(None),
        1200.0,
        &T,
    )
    .0;
    let tape: Vec<(f64, HealthState)> = c.history.iter().map(|e| (e.at, e.state)).collect();
    assert_eq!(
        tape,
        vec![(10.0, HealthState::Down), (1200.0, HealthState::Ok)]
    );
    assert_eq!(c.last_ok, Some(1200.0));
    let c = observe(&c, &fail("x", None), 1300.0, &T).0;
    assert_eq!(c.history.len(), 3);
}

#[test]
fn a_kept_record_longer_than_the_cap_is_cut_to_it() {
    let history = (0..HISTORY_MAX + 5)
        .map(|i| {
            let s = if i % 2 == 1 {
                HealthState::Ok
            } else {
                HealthState::Down
            };
            ev(i as f64, s, None)
        })
        .collect();
    assert_eq!(kept(history, None).history.len(), HISTORY_MAX);
}

#[test]
fn one_s_doubling_capped_at_a_minute() {
    let got: Vec<f64> = (0..8).map(|n| heal_delay(n, &T)).collect();
    assert_eq!(
        got,
        [
            1000.0, 2000.0, 4000.0, 8000.0, 16000.0, 32000.0, 60000.0, 60000.0
        ]
    );
}

#[test]
fn a_pass_is_ok_with_last_ok_and_a_history_entry() {
    let (check, action) = observe(&auto(), &pass(Some("200 in 4ms")), 10.0, &T);
    assert_eq!(check.state, HealthState::Ok);
    assert_eq!(check.last_ok, Some(10.0));
    assert_eq!(check.detail.as_deref(), Some("200 in 4ms"));
    assert_eq!(check.history, vec![ev(10.0, HealthState::Ok, None)]);
    assert_eq!(action, None);
}

#[test]
fn a_failure_on_a_check_nothing_here_heals_is_down() {
    let (check, action) = observe(&make(HealMode::None, 0.0), &fail("gone", None), 10.0, &T);
    assert_eq!(check.state, HealthState::Down);
    assert_eq!(check.why.as_deref(), Some("gone"));
    assert_eq!(check.next_heal, None);
    assert_eq!(action, None);
}

#[test]
fn a_failure_on_an_auto_check_schedules_a_heal() {
    let (check, action) = observe(&auto(), &fail("gone", None), 10.0, &T);
    assert_eq!(check.state, HealthState::Healing);
    assert_eq!(check.next_heal, Some(1010.0));
    assert_eq!(action, Some(HealAction::Heal));
}

#[test]
fn a_second_failure_while_a_heal_is_pending_asks_for_nothing_more() {
    let first = observe(&auto(), &fail("gone", None), 10.0, &T).0;
    let (check, action) = observe(&first, &fail("still", None), 20.0, &T);
    assert_eq!(check.state, HealthState::Healing);
    assert_eq!(check.next_heal, Some(1010.0));
    assert_eq!(check.why.as_deref(), Some("still"));
    assert_eq!(action, None);
}

#[test]
fn history_moves_only_on_a_change_of_state() {
    let mut c = make(HealMode::None, 0.0);
    c = observe(&c, &fail("a", None), 1.0, &T).0;
    c = observe(&c, &fail("b", None), 2.0, &T).0;
    c = observe(&c, &pass(None), 3.0, &T).0;
    let states: Vec<HealthState> = c.history.iter().map(|h| h.state).collect();
    assert_eq!(states, [HealthState::Down, HealthState::Ok]);
    assert_eq!(c.since, 3.0);
}

#[test]
fn history_keeps_the_newest_history_max() {
    let mut c = make(HealMode::None, 0.0);
    for i in 0..HISTORY_MAX + 5 {
        let r = if i % 2 == 0 {
            pass(None)
        } else {
            fail("x", None)
        };
        c = observe(&c, &r, i as f64, &T).0;
    }
    assert_eq!(c.history.len(), HISTORY_MAX);
    assert_eq!(
        c.history.last().map(|e| e.at),
        Some((HISTORY_MAX + 4) as f64)
    );
}

#[test]
fn off_is_never_counted_and_clears_the_fails() {
    let c = HealthCheck {
        fails: 3,
        state: HealthState::Healing,
        next_heal: Some(99.0),
        ..auto()
    };
    let (check, action) = observe(&c, &off(), 10.0, &T);
    assert_eq!(check.state, HealthState::Off);
    assert_eq!(check.fails, 0);
    assert_eq!(check.next_heal, None);
    assert_eq!(check.why, None);
    assert_eq!(action, None);
}

#[test]
fn a_piece_restarting_itself_reads_as_healing_on_any_mode() {
    let (check, action) = observe(
        &make(HealMode::SelfHeal, 0.0),
        &ProbeResult::Healing {
            why: "backoff".into(),
        },
        10.0,
        &T,
    );
    assert_eq!(check.state, HealthState::Healing);
    assert_eq!(action, None);
}

#[test]
fn a_piece_that_gave_up_on_its_own_is_gave_up_with_no_escalation_of_ours() {
    let (check, action) = observe(
        &make(HealMode::SelfHeal, 0.0),
        &ProbeResult::GaveUp {
            why: "exited 5 times".into(),
        },
        10.0,
        &T,
    );
    assert_eq!(check.state, HealthState::GaveUp);
    assert_eq!(action, None);
}

#[test]
fn a_failure_after_giving_up_stays_given_up_and_asks_nothing() {
    let c = HealthCheck {
        state: HealthState::GaveUp,
        fails: HEAL_MAX,
        ..auto()
    };
    let (check, action) = observe(&c, &fail("x", None), 10.0, &T);
    assert_eq!(check.state, HealthState::GaveUp);
    assert_eq!(action, None);
}

#[test]
fn a_pass_after_giving_up_clears_the_fails() {
    let c = HealthCheck {
        state: HealthState::GaveUp,
        fails: HEAL_MAX,
        ..auto()
    };
    assert_eq!(observe(&c, &pass(None), 10.0, &T).0.fails, 0);
}

#[test]
fn fails_survive_a_short_spell_of_ok_and_reset_after_reset_after() {
    let mut c = HealthCheck {
        state: HealthState::Healing,
        fails: 3,
        next_heal: Some(5.0),
        ..auto()
    };
    c = observe(&c, &pass(None), 100.0, &T).0;
    assert_eq!(c.fails, 3);
    let soon = observe(&c, &fail("x", None), 200.0, &T).0;
    assert_eq!(soon.next_heal, Some(200.0 + heal_delay(3, &T)));
    c = observe(&c, &pass(None), 100.0 + T.reset_after, &T).0;
    assert_eq!(c.fails, 0);
}

#[test]
fn counts_each_failed_heal_and_gives_up_once_at_heal_max() {
    let mut c = observe(&auto(), &fail("gone", None), 0.0, &T).0;
    let mut actions = vec![];
    for i in 0..HEAL_MAX {
        let (next, action) = heal_failed(&c, "still gone", f64::from(i) * 100.0, &T);
        c = next;
        actions.push(action);
    }
    assert_eq!(c.state, HealthState::GaveUp);
    assert_eq!(c.fails, HEAL_MAX);
    assert_eq!(c.next_heal, None);
    let escalations = actions
        .iter()
        .filter(|a| **a == Some(HealAction::Escalate))
        .count();
    assert_eq!(escalations, 1);
    assert_eq!(actions.last(), Some(&Some(HealAction::Escalate)));
    assert!(
        actions[..actions.len() - 1]
            .iter()
            .all(|a| *a == Some(HealAction::Heal))
    );
}

#[test]
fn schedules_the_next_heal_on_the_backoff_curve() {
    let c = observe(&auto(), &fail("gone", None), 0.0, &T).0;
    let (check, _) = heal_failed(&c, "x", 50.0, &T);
    assert_eq!(check.fails, 1);
    assert_eq!(check.next_heal, Some(50.0 + 2000.0));
}

#[test]
fn a_failed_heal_by_hand_on_a_button_check_is_down_and_schedules_nothing() {
    let c = HealthCheck {
        state: HealthState::Healing,
        next_heal: Some(0.0),
        ..make(HealMode::Button, 0.0)
    };
    let (check, action) = heal_failed(&c, "still held", 10.0, &T);
    assert_eq!(check.state, HealthState::Down);
    assert_eq!(check.next_heal, None);
    assert_eq!(action, None);
}

#[test]
fn clears_a_give_up() {
    let c = HealthCheck {
        state: HealthState::GaveUp,
        fails: HEAL_MAX,
        why: Some("x".into()),
        ..auto()
    };
    let m = manual_heal(&c, 10.0);
    assert_eq!(m.state, HealthState::Healing);
    assert_eq!(m.fails, 0);
    assert_eq!(
        m.history.last(),
        Some(&ev(10.0, HealthState::Healing, Some("x")))
    );
}

fn at(state: HealthState, label: &str, since: f64) -> HealthCheck {
    HealthCheck {
        id: label.into(),
        label: label.into(),
        state,
        since,
        ..make(HealMode::None, 0.0)
    }
}

#[test]
fn all_well_is_ok() {
    assert_eq!(
        summary(
            &[
                at(HealthState::Ok, "ok", 0.0),
                at(HealthState::Off, "off", 0.0)
            ],
            0.0
        ),
        Summary {
            level: "ok",
            word: "ok".into(),
            title: "every check is well".into(),
            count: 0
        }
    );
}

#[test]
fn any_down_or_gave_up_is_bad_counted() {
    let s = summary(
        &[
            at(HealthState::Ok, "ok", 0.0),
            at(HealthState::Down, "tmux", 0.0),
            at(HealthState::GaveUp, "watch", 0.0),
        ],
        0.0,
    );
    assert_eq!(s.level, "bad");
    assert_eq!(s.count, 2);
    assert_eq!(s.word, "2 down");
    assert!(s.title.contains("tmux"));
}

#[test]
fn healing_is_a_warning() {
    let s = summary(&[at(HealthState::Healing, "tailchan", 0.0)], 0.0);
    assert_eq!(
        (s.level, s.count, s.word.as_str()),
        ("warn", 1, "1 healing")
    );
}

#[test]
fn unknown_warns_only_after_a_minute() {
    assert_eq!(
        summary(&[at(HealthState::Unknown, "u", 0.0)], 30_000.0).level,
        "ok"
    );
    assert_eq!(
        summary(&[at(HealthState::Unknown, "u", 0.0)], 61_000.0).level,
        "warn"
    );
}

#[test]
fn is_bad_reads_down_and_gave_up() {
    assert!(is_bad(&at(HealthState::Down, "down", 0.0)));
    assert!(is_bad(&at(HealthState::GaveUp, "gave-up", 0.0)));
    assert!(!is_bad(&at(HealthState::Healing, "healing", 0.0)));
}

#[test]
fn a_check_serializes_in_the_typescripts_key_order() {
    let c = observe(&auto(), &pass(Some("fine")), 1764300000000.0, &T).0;
    assert_eq!(
        serde_json::to_string(&c).unwrap_or_default(),
        r#"{"id":"canopy:x","label":"x","scope":{"kind":"canopy"},"heal":"auto","button":true,"state":"ok","why":null,"since":1764300000000,"lastOk":1764300000000,"fails":0,"nextHeal":null,"history":[{"at":1764300000000,"state":"ok","why":null}],"detail":"fine"}"#
    );
    let repo = HealthScope::Repo {
        repo_id: "web/app".into(),
    };
    assert_eq!(
        serde_json::to_string(&repo).unwrap_or_default(),
        r#"{"kind":"repo","repoId":"web/app"}"#
    );
}
