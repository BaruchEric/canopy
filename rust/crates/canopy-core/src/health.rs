//! Health's model (`src/core/health.ts`, all of it): the states a check
//! moves through, the backoff between auto heals, when canopy gives up, and
//! the one word the top bar says for all of them. Pure; canopy-server's
//! `health.rs` owns the timers.
//!
//! A check serializes as the TypeScript's object does, keys in its order:
//! the def's (id, label, scope, heal, button), then state, why, since,
//! lastOk, fails, nextHeal, history, and a probe's `detail` last when it
//! gave one. Clocks are JavaScript numbers, written as `JSON.stringify`
//! writes them.

use crate::js::num;
use serde::{Serialize, Serializer};

/// heals in a row that may fail before canopy stops trying
pub const HEAL_MAX: u32 = 5;
/// a check ok this long forgets its failed heals, the ranger's rule
pub const RESET_AFTER: f64 = 5.0 * 60_000.0;
/// state changes kept per check
pub const HISTORY_MAX: usize = 20;
/// an `unknown` check this old is worth a warning
const UNKNOWN_WARN: f64 = 60_000.0;

/// The backoff between auto heals and when canopy gives up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HealthTimings {
    /// the first wait before an auto heal, doubled per failed heal
    pub base: f64,
    pub cap: f64,
    pub reset_after: f64,
    pub heal_max: u32,
}

pub const HEALTH_TIMINGS: HealthTimings = HealthTimings {
    base: 1000.0,
    cap: 60_000.0,
    reset_after: RESET_AFTER,
    heal_max: HEAL_MAX,
};

fn ms<S: Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
    num(*v).serialize(s)
}

fn ms_or_null<S: Serializer>(v: &Option<f64>, s: S) -> Result<S::Ok, S::Error> {
    v.map(num).serialize(s)
}

/// `HealthState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum HealthState {
    Ok,
    Down,
    Healing,
    GaveUp,
    Off,
    Unknown,
}

impl HealthState {
    /// the word on the wire
    pub fn word(self) -> &'static str {
        match self {
            HealthState::Ok => "ok",
            HealthState::Down => "down",
            HealthState::Healing => "healing",
            HealthState::GaveUp => "gave-up",
            HealthState::Off => "off",
            HealthState::Unknown => "unknown",
        }
    }

    /// a state from the wire, None for any other word
    pub fn parse(word: &str) -> Option<HealthState> {
        Some(match word {
            "ok" => HealthState::Ok,
            "down" => HealthState::Down,
            "healing" => HealthState::Healing,
            "gave-up" => HealthState::GaveUp,
            "off" => HealthState::Off,
            "unknown" => HealthState::Unknown,
            _ => return None,
        })
    }
}

/// `HealMode`: an auto heal, the button only, no heal, or a piece that
/// heals itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum HealMode {
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "button")]
    Button,
    #[serde(rename = "none")]
    None,
    #[serde(rename = "self")]
    SelfHeal,
}

impl HealMode {
    /// a repo check's heal word ("auto", "button" or "none")
    pub fn parse(word: &str) -> Option<HealMode> {
        Some(match word {
            "auto" => HealMode::Auto,
            "button" => HealMode::Button,
            "none" => HealMode::None,
            "self" => HealMode::SelfHeal,
            _ => return None,
        })
    }
}

/// `HealthScope`: canopy's own piece, or a repo's check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum HealthScope {
    Canopy,
    Repo {
        #[serde(rename = "repoId")]
        repo_id: String,
    },
}

impl HealthScope {
    pub fn is_canopy(&self) -> bool {
        matches!(self, HealthScope::Canopy)
    }
}

/// One state change on a check's tape.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HealthEvent {
    #[serde(serialize_with = "ms")]
    pub at: f64,
    pub state: HealthState,
    pub why: Option<String>,
}

/// `HealthCheck`, keys in the TypeScript's order.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthCheck {
    pub id: String,
    pub label: String,
    pub scope: HealthScope,
    pub heal: HealMode,
    pub button: bool,
    pub state: HealthState,
    pub why: Option<String>,
    #[serde(serialize_with = "ms")]
    pub since: f64,
    #[serde(serialize_with = "ms_or_null")]
    pub last_ok: Option<f64>,
    pub fails: u32,
    #[serde(serialize_with = "ms_or_null")]
    pub next_heal: Option<f64>,
    pub history: Vec<HealthEvent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// What a probe saw (`ProbeResult`). `Off`: not set up here, with why when
/// that is worth saying. `Healing`: the piece is restarting itself.
/// `GaveUp`: the piece stopped restarting itself and said so on its own,
/// so canopy escalates nothing.
#[derive(Debug, Clone, PartialEq)]
pub enum ProbeResult {
    Ok { detail: Option<String> },
    Down { why: String, detail: Option<String> },
    Off { why: Option<String> },
    Healing { why: String },
    GaveUp { why: String },
}

/// `pass(detail?)`
pub fn pass(detail: Option<&str>) -> ProbeResult {
    ProbeResult::Ok {
        detail: detail.map(String::from),
    }
}

/// `fail(why, detail?)`
pub fn fail(why: &str, detail: Option<&str>) -> ProbeResult {
    ProbeResult::Down {
        why: why.into(),
        detail: detail.map(String::from),
    }
}

impl ProbeResult {
    /// `{ state: "off" }`
    pub fn off() -> ProbeResult {
        ProbeResult::Off { why: None }
    }

    /// `{ state: "off", why }`
    pub fn off_why(why: &str) -> ProbeResult {
        ProbeResult::Off {
            why: Some(why.into()),
        }
    }

    fn detail(&self) -> Option<&String> {
        match self {
            ProbeResult::Ok { detail } | ProbeResult::Down { detail, .. } => detail.as_ref(),
            _ => None,
        }
    }
}

/// What the hub does after an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealAction {
    Heal,
    Escalate,
}

/// 1 s, doubling per failed heal, capped.
pub fn heal_delay(fails: u32, t: &HealthTimings) -> f64 {
    (t.base * 2f64.powi(fails.min(1024) as i32)).min(t.cap)
}

pub fn is_bad(c: &HealthCheck) -> bool {
    matches!(c.state, HealthState::Down | HealthState::GaveUp)
}

/// What a check carries over a restart (FR-088): its state changes and
/// when it was last well.
#[derive(Debug, Clone, PartialEq)]
pub struct HealthRecord {
    pub last_ok: Option<f64>,
    pub history: Vec<HealthEvent>,
}

/// The shape a def gives a check.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckShape {
    pub id: String,
    pub label: String,
    pub scope: HealthScope,
    pub heal: HealMode,
    pub button: bool,
}

/// the newest `HISTORY_MAX` of a tape
fn newest(history: &[HealthEvent]) -> Vec<HealthEvent> {
    history[history.len().saturating_sub(HISTORY_MAX)..].to_vec()
}

/// `newCheck()`: a check not yet answered. With `kept`, the record it had
/// before a restart: it stays `unknown` until its first answer all the same.
pub fn new_check(def: CheckShape, now: f64, kept: Option<&HealthRecord>) -> HealthCheck {
    HealthCheck {
        id: def.id,
        label: def.label,
        scope: def.scope,
        heal: def.heal,
        button: def.button,
        state: HealthState::Unknown,
        why: None,
        since: now,
        last_ok: kept.and_then(|k| k.last_ok),
        fails: 0,
        next_heal: None,
        history: kept.map(|k| newest(&k.history)).unwrap_or_default(),
        detail: None,
    }
}

/// `c` moved to `state`, with a history entry when that is a change.
fn move_to(c: &HealthCheck, state: HealthState, why: Option<String>, now: f64) -> HealthCheck {
    if c.state == state {
        return HealthCheck { why, ..c.clone() };
    }
    // a check kept over a restart starts unknown; a first answer that
    // matches its record carries that stretch on rather than starting one
    if let Some(last) = c.history.last()
        && c.state == HealthState::Unknown
        && last.state == state
    {
        let since = last.at;
        return HealthCheck {
            state,
            why,
            since,
            ..c.clone()
        };
    }
    let mut history = c.history.clone();
    history.push(HealthEvent {
        at: now,
        state,
        why: why.clone(),
    });
    // the moment it came well or stopped being well, not every pass, so a
    // check that stays ok changes nothing worth sending
    let last_ok = if state == HealthState::Ok || c.state == HealthState::Ok {
        Some(now)
    } else {
        c.last_ok
    };
    HealthCheck {
        state,
        why,
        since: now,
        history: newest(&history),
        last_ok,
        ..c.clone()
    }
}

/// `observe()`: a probe's answer. A pass clears the fails once the check
/// has stayed well for `reset_after` (or right away after a give-up); a
/// failure on an `auto` check schedules a heal unless one is already
/// pending, and anything else is down.
pub fn observe(
    c: &HealthCheck,
    r: &ProbeResult,
    now: f64,
    t: &HealthTimings,
) -> (HealthCheck, Option<HealAction>) {
    let base = HealthCheck {
        detail: r.detail().cloned(),
        ..c.clone()
    };
    match r {
        ProbeResult::Off { why } => {
            let moved = move_to(&base, HealthState::Off, why.clone(), now);
            (
                HealthCheck {
                    fails: 0,
                    next_heal: None,
                    ..moved
                },
                None,
            )
        }
        ProbeResult::Ok { .. } => {
            let fresh = matches!(
                c.state,
                HealthState::GaveUp | HealthState::Unknown | HealthState::Off
            );
            let well_since = if c.state == HealthState::Ok {
                c.since
            } else {
                now
            };
            let fails = if fresh || now - well_since >= t.reset_after {
                0
            } else {
                c.fails
            };
            let moved = move_to(&base, HealthState::Ok, None, now);
            (
                HealthCheck {
                    fails,
                    next_heal: None,
                    ..moved
                },
                None,
            )
        }
        ProbeResult::GaveUp { why } => {
            let moved = move_to(&base, HealthState::GaveUp, Some(why.clone()), now);
            (
                HealthCheck {
                    next_heal: None,
                    ..moved
                },
                None,
            )
        }
        ProbeResult::Healing { why } => {
            if c.state == HealthState::GaveUp {
                return (
                    HealthCheck {
                        why: Some(why.clone()),
                        ..base
                    },
                    None,
                );
            }
            (
                move_to(&base, HealthState::Healing, Some(why.clone()), now),
                None,
            )
        }
        ProbeResult::Down { why, .. } => {
            if c.state == HealthState::GaveUp {
                return (
                    HealthCheck {
                        why: Some(why.clone()),
                        ..base
                    },
                    None,
                );
            }
            if c.heal != HealMode::Auto {
                let moved = move_to(&base, HealthState::Down, Some(why.clone()), now);
                return (
                    HealthCheck {
                        next_heal: None,
                        ..moved
                    },
                    None,
                );
            }
            if c.state == HealthState::Healing && c.next_heal.is_some() {
                return (
                    HealthCheck {
                        why: Some(why.clone()),
                        ..base
                    },
                    None,
                );
            }
            let moved = move_to(&base, HealthState::Healing, Some(why.clone()), now);
            (
                HealthCheck {
                    next_heal: Some(now + heal_delay(c.fails, t)),
                    ..moved
                },
                Some(HealAction::Heal),
            )
        }
    }
}

/// `healFailed()`: a heal ran and the check still fails: one more on the
/// count, and at `heal_max` canopy gives up and escalates, once.
pub fn heal_failed(
    c: &HealthCheck,
    why: &str,
    now: f64,
    t: &HealthTimings,
) -> (HealthCheck, Option<HealAction>) {
    // a hand ran it: it is down again until the next hand, never a loop
    if c.heal != HealMode::Auto {
        let moved = move_to(c, HealthState::Down, Some(why.into()), now);
        return (
            HealthCheck {
                next_heal: None,
                ..moved
            },
            None,
        );
    }
    let fails = c.fails + 1;
    if fails >= t.heal_max {
        let moved = move_to(c, HealthState::GaveUp, Some(why.into()), now);
        return (
            HealthCheck {
                fails,
                next_heal: None,
                ..moved
            },
            Some(HealAction::Escalate),
        );
    }
    let moved = move_to(c, HealthState::Healing, Some(why.into()), now);
    (
        HealthCheck {
            fails,
            next_heal: Some(now + heal_delay(fails, t)),
            ..moved
        },
        Some(HealAction::Heal),
    )
}

/// `manualHeal()`: the button: whatever happened before, start counting
/// again and heal now.
pub fn manual_heal(c: &HealthCheck, now: f64) -> HealthCheck {
    let moved = move_to(c, HealthState::Healing, c.why.clone(), now);
    HealthCheck {
        fails: 0,
        next_heal: Some(now),
        ..moved
    }
}

/// The top bar's word for every check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub level: &'static str,
    pub word: String,
    pub title: String,
    pub count: usize,
}

/// `summary()`: bad when any is down or gave up, a warning while any heals
/// or has not answered for a minute.
pub fn summary(checks: &[HealthCheck], now: f64) -> Summary {
    let counted: Vec<&HealthCheck> = checks
        .iter()
        .filter(|c| c.state != HealthState::Off)
        .collect();
    let line = |c: &&HealthCheck| {
        format!(
            "{}: {}",
            c.label,
            c.why.clone().unwrap_or_else(|| c.state.word().into())
        )
    };
    let bad: Vec<&HealthCheck> = counted.iter().copied().filter(|c| is_bad(c)).collect();
    if !bad.is_empty() {
        return Summary {
            level: "bad",
            word: format!("{} down", bad.len()),
            title: bad.iter().map(line).collect::<Vec<_>>().join("\n"),
            count: bad.len(),
        };
    }
    let warn: Vec<&HealthCheck> = counted
        .iter()
        .copied()
        .filter(|c| {
            c.state == HealthState::Healing
                || (c.state == HealthState::Unknown && now - c.since > UNKNOWN_WARN)
        })
        .collect();
    if !warn.is_empty() {
        return Summary {
            level: "warn",
            word: format!("{} healing", warn.len()),
            title: warn.iter().map(line).collect::<Vec<_>>().join("\n"),
            count: warn.len(),
        };
    }
    Summary {
        level: "ok",
        word: "ok".into(),
        title: "every check is well".into(),
        count: 0,
    }
}

#[cfg(test)]
mod tests;
