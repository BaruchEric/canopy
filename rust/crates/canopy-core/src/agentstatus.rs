//! What a hooked agent is doing, as every view says it (`src/core/agentstatus.ts`):
//! its registry card's state read finer, with what canopy knows beside it.
//!
//! The broker's card says working, idle or waiting. Claude's own notice a
//! minute after a turn ends reaches the card as waiting "your turn"
//! (tailchan's `idle_prompt`), and Codex's Stop says the same, so a waiting
//! card is often a session at its prompt with nothing asked. That reads as
//! idle here. Only a wait on something else (a permission, a question) or
//! an open ask on the card is "waiting on you". The pulse its own backend
//! reads in the transcript adds two more: background, for an idle session
//! with a shell, monitor or agent it started still going, and stalled, for a
//! working one that has written nothing for minutes.

use serde::{Deserialize, Serialize};

/// what tailchan's hook says a session at its prompt waits on
pub const YOUR_TURN: &str = "your turn";

/// `AGENT_STATES` in `src/core/types.ts`
pub const AGENT_STATES: [AgentState; 5] = [
    AgentState::Working,
    AgentState::Idle,
    AgentState::Waiting,
    AgentState::Ended,
    AgentState::Lost,
];

/// the states an agent is still running in (`LIVE_AGENT_STATES`)
pub const LIVE_AGENT_STATES: [AgentState; 3] =
    [AgentState::Working, AgentState::Idle, AgentState::Waiting];

/// `AgentState` in `src/core/types.ts`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentState {
    Working,
    Idle,
    Waiting,
    Ended,
    Lost,
}

impl AgentState {
    pub fn as_str(self) -> &'static str {
        match self {
            AgentState::Working => "working",
            AgentState::Idle => "idle",
            AgentState::Waiting => "waiting",
            AgentState::Ended => "ended",
            AgentState::Lost => "lost",
        }
    }
}

/// `isLiveAgent` in `src/core/types.ts`
pub fn is_live_agent(state: AgentState) -> bool {
    LIVE_AGENT_STATES.contains(&state)
}

/// the statuses, the most pressing first (`AGENT_STATUSES`)
pub const AGENT_STATUSES: [AgentStatus; 7] = [
    AgentStatus::Waiting,
    AgentStatus::Stalled,
    AgentStatus::Working,
    AgentStatus::Background,
    AgentStatus::Idle,
    AgentStatus::Lost,
    AgentStatus::Ended,
];

/// `AgentStatus` in `src/core/agentstatus.ts`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentStatus {
    Waiting,
    Stalled,
    Working,
    Background,
    Idle,
    Lost,
    Ended,
}

impl AgentStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            AgentStatus::Waiting => "waiting",
            AgentStatus::Stalled => "stalled",
            AgentStatus::Working => "working",
            AgentStatus::Background => "background",
            AgentStatus::Idle => "idle",
            AgentStatus::Lost => "lost",
            AgentStatus::Ended => "ended",
        }
    }
}

/// the statuses of an agent still running
pub const LIVE_STATUSES: [AgentStatus; 5] = [
    AgentStatus::Waiting,
    AgentStatus::Stalled,
    AgentStatus::Working,
    AgentStatus::Background,
    AgentStatus::Idle,
];

/// how long a working agent may write nothing, in no tool call, before it reads as stalled
pub const STALL_MS: i64 = 10 * 60_000;

/// how long one tool call may run before it reads as stalled. A shell
/// command times out by ten minutes, so one open for this long never got its
/// result; a subagent or a wait (`LONG_TOOLS`) may take longer and is never stalled.
pub const TOOL_STALL_MS: i64 = 30 * 60_000;

/// how long a tool call runs before the pulse names it
pub const TOOL_SHOWN: i64 = 60_000;

/// how far before its card's start a background task may have started and
/// still be this run's: the card's start is the broker's clock or the hook's
const START_SLACK: i64 = 2 * 60_000;

/// the tools whose call may run for long by design: a subagent at work
/// (Claude Code's Agent and Task), or a wait (Codex's `clock.sleep`, up to
/// 12 hours, and its `collaboration.wait_agent`; a rollout names them
/// without the namespace)
const LONG_TOOLS: [&str; 4] = ["Agent", "Task", "sleep", "wait_agent"];

/// `BackgroundTask["kind"]`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackgroundKind {
    Shell,
    Monitor,
    Agent,
}

/// One piece of background work a session started (`BackgroundTask` in `types.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundTask {
    pub id: String,
    pub kind: BackgroundKind,
    pub at: Option<i64>,
    pub until: Option<i64>,
}

/// A named tool call in progress with a known start timestamp (`AgentPulse["tool"]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PulseTool {
    pub name: String,
    pub at: i64,
}

/// A tool call in progress as read from a transcript (`AgentActivity["tool"]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityTool {
    pub name: String,
    pub at: Option<i64>,
}

/// What a backend reads in the transcript of one of its own live agents
/// (`AgentPulse` in `types.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPulse {
    pub id: String,
    pub shells: usize,
    pub monitors: usize,
    pub agents: usize,
    pub tool: Option<PulseTool>,
    pub stalled_since: Option<i64>,
}

/// Minimal card state needed to classify status (`Pick<AgentCard, "state" | "waiting">`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardState {
    pub state: AgentState,
    pub waiting: Option<String>,
}

/// what besides the card goes into its status (`StatusFacts`)
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StatusFacts {
    /// what its own backend last read in its transcript
    pub pulse: Option<AgentPulse>,
    /// an ask of its is open
    pub asking: bool,
}

/// Minimal card fields needed by [`pulse_of`] (`Pick<AgentCard, "id" | "state" | "startedAt">`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PulseCard {
    pub id: String,
    pub state: AgentState,
    pub started_at: i64,
}

/// Minimal transcript activity needed by [`pulse_of`]
/// (`Pick<AgentActivity, "background" | "tool" | "writtenAt">`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PulseActivity {
    pub background: Vec<BackgroundTask>,
    pub tool: Option<ActivityTool>,
    pub written_at: i64,
}

/// Whether a card says its agent sits at its prompt: idle, or waiting
/// "your turn". A permission or a question waiting is not.
pub fn card_idle(c: &CardState) -> bool {
    c.state == AgentState::Idle
        || (c.state == AgentState::Waiting && c.waiting.as_deref() == Some(YOUR_TURN))
}

/// Whether a card waits on the person: any wait but its turn. A wait with
/// no word is one too, the safe side.
pub fn card_asks(c: &CardState) -> bool {
    c.state == AgentState::Waiting && c.waiting.as_deref() != Some(YOUR_TURN)
}

/// how much background work a pulse counts
pub fn background_count(p: &AgentPulse) -> usize {
    p.shells + p.monitors + p.agents
}

/// A card's status: ended and lost as the card says; waiting on you while
/// it asks (`card_asks`, or an ask open on it); stalled or working while it
/// works; background or idle at its prompt.
pub fn agent_status(c: &CardState, f: &StatusFacts) -> AgentStatus {
    match c.state {
        AgentState::Ended => return AgentStatus::Ended,
        AgentState::Lost => return AgentStatus::Lost,
        _ => {}
    }
    if f.asking || card_asks(c) {
        return AgentStatus::Waiting;
    }
    if c.state == AgentState::Working {
        return if f.pulse.as_ref().is_some_and(|p| p.stalled_since.is_some()) {
            AgentStatus::Stalled
        } else {
            AgentStatus::Working
        };
    }
    if f.pulse.as_ref().is_some_and(|p| background_count(p) > 0) {
        AgentStatus::Background
    } else {
        AgentStatus::Idle
    }
}

pub fn is_live_status(s: AgentStatus) -> bool {
    LIVE_STATUSES.contains(&s)
}

/// "1 shell, 2 monitors": the background work, the way Claude Code's own
/// footer counts it; "" for none
pub fn background_word(p: &AgentPulse) -> String {
    let mut parts = Vec::new();
    for (k, w) in [
        (p.shells, "shell"),
        (p.monitors, "monitor"),
        (p.agents, "agent"),
    ] {
        if k > 0 {
            let plural = if k == 1 { "" } else { "s" };
            parts.push(format!("{k} {w}{plural}"));
        }
    }
    parts.join(", ")
}

/// A status in a few words, with what it is about: "waiting on you:
/// permission", "working: Bash", "background: 1 shell", "stalled", "idle".
pub fn status_word(c: &CardState, f: &StatusFacts) -> String {
    let s = agent_status(c, f);
    match s {
        AgentStatus::Waiting => match c.waiting.as_deref().filter(|w| !w.is_empty()) {
            Some(w) if card_asks(c) => format!("waiting on you: {w}"),
            _ => "waiting on you".into(),
        },
        AgentStatus::Working => match f.pulse.as_ref().and_then(|p| p.tool.as_ref()) {
            Some(t) => format!("working: {}", t.name),
            None => "working".into(),
        },
        AgentStatus::Stalled => match f.pulse.as_ref().and_then(|p| p.tool.as_ref()) {
            Some(t) => format!("stalled in {}", t.name),
            None => "stalled".into(),
        },
        AgentStatus::Background => match f.pulse.as_ref() {
            Some(p) => format!("background: {}", background_word(p)),
            None => "background".into(),
        },
        _ => s.as_str().into(),
    }
}

/// What a backend says about one of its own live agents at `now`, from its
/// card and its transcript's reading. Background work counts from the card's
/// start, since a resumed session's earlier tasks ended with the process
/// before it, and a monitor past its own timeout is over. A tool call is
/// named once it has run `TOOL_SHOWN`. A working card stalls when its
/// transcript has been quiet for `STALL_MS` outside a tool call, or while a
/// call that is no subagent has run `TOOL_STALL_MS` and the transcript has
/// been quiet for `STALL_MS`.
pub fn pulse_of(card: &PulseCard, a: &PulseActivity, now: i64) -> AgentPulse {
    let open: Vec<&BackgroundTask> = a
        .background
        .iter()
        .filter(|b| {
            b.at.is_none_or(|at| at >= card.started_at.saturating_sub(START_SLACK))
                && b.until.is_none_or(|until| until > now)
        })
        .collect();
    let count = |kind: BackgroundKind| open.iter().filter(|b| b.kind == kind).count();
    let call = a.tool.as_ref().and_then(|t| {
        t.at.map(|at| PulseTool {
            name: t.name.clone(),
            at,
        })
    });
    let mut stalled_since: Option<i64> = None;
    if card.state == AgentState::Working && now.saturating_sub(a.written_at) >= STALL_MS {
        if a.tool.is_none() {
            stalled_since = Some(a.written_at);
        } else if let Some(ref c) = call
            && !LONG_TOOLS.contains(&c.name.as_str())
            && now.saturating_sub(c.at) >= TOOL_STALL_MS
        {
            stalled_since = Some(c.at);
        }
    }
    let shown_tool = call.filter(|c| now.saturating_sub(c.at) >= TOOL_SHOWN);
    AgentPulse {
        id: card.id.clone(),
        shells: count(BackgroundKind::Shell),
        monitors: count(BackgroundKind::Monitor),
        agents: count(BackgroundKind::Agent),
        tool: shown_tool,
        stalled_since,
    }
}

/// whether two pulses say the same
pub fn same_pulse(a: Option<&AgentPulse>, b: &AgentPulse) -> bool {
    let Some(a) = a else {
        return false;
    };
    a.shells == b.shells
        && a.monitors == b.monitors
        && a.agents == b.agents
        && a.stalled_since == b.stalled_since
        && a.tool.as_ref().map(|t| t.name.as_str()) == b.tool.as_ref().map(|t| t.name.as_str())
        && a.tool.as_ref().map(|t| t.at) == b.tool.as_ref().map(|t| t.at)
}

/// a status from a card state alone, for a trail mark the page kept
pub fn status_from_state(state: AgentState, waiting: Option<&str>) -> AgentStatus {
    agent_status(
        &CardState {
            state,
            waiting: waiting.map(String::from),
        },
        &StatusFacts::default(),
    )
}

/// whether a backend reads a card's pulse: a live one with a session to find
pub fn pulsed(state: AgentState, session: Option<&str>) -> bool {
    is_live_agent(state) && session.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pulse() -> AgentPulse {
        AgentPulse {
            id: "a".into(),
            ..AgentPulse::default()
        }
    }

    fn card_state(state: AgentState, waiting: Option<&str>) -> CardState {
        CardState {
            state,
            waiting: waiting.map(String::from),
        }
    }

    fn facts(p: Option<AgentPulse>, asking: bool) -> StatusFacts {
        StatusFacts { pulse: p, asking }
    }

    // a card's status
    #[test]
    fn a_session_at_its_prompt_is_idle_any_other_wait_is_on_you() {
        assert!(card_idle(&card_state(AgentState::Idle, None)));
        assert!(card_idle(&card_state(
            AgentState::Waiting,
            Some("your turn")
        )));
        assert!(!card_idle(&card_state(
            AgentState::Waiting,
            Some("permission")
        )));
        assert!(!card_asks(&card_state(
            AgentState::Waiting,
            Some("your turn")
        )));
        assert!(card_asks(&card_state(
            AgentState::Waiting,
            Some("permission: Bash")
        )));
        // a wait that names nothing is one on you, the safe side
        assert!(card_asks(&card_state(AgentState::Waiting, None)));
        assert!(!card_asks(&card_state(AgentState::Working, None)));
    }

    #[test]
    fn the_cards_state_read_finer_with_its_pulse_and_its_asks() {
        let turn = card_state(AgentState::Waiting, Some("your turn"));
        assert_eq!(
            agent_status(&turn, &StatusFacts::default()),
            AgentStatus::Idle
        );
        let p_shell = AgentPulse {
            shells: 1,
            ..pulse()
        };
        assert_eq!(
            agent_status(&turn, &facts(Some(p_shell), false)),
            AgentStatus::Background
        );
        assert_eq!(
            agent_status(&turn, &facts(None, true)),
            AgentStatus::Waiting
        );
        let p_shells = AgentPulse {
            shells: 2,
            ..pulse()
        };
        assert_eq!(
            agent_status(
                &card_state(AgentState::Waiting, Some("permission")),
                &facts(Some(p_shells), false)
            ),
            AgentStatus::Waiting
        );
        assert_eq!(
            agent_status(
                &card_state(AgentState::Working, None),
                &StatusFacts::default()
            ),
            AgentStatus::Working
        );
        let p_stalled = AgentPulse {
            stalled_since: Some(5),
            ..pulse()
        };
        assert_eq!(
            agent_status(
                &card_state(AgentState::Working, None),
                &facts(Some(p_stalled.clone()), false)
            ),
            AgentStatus::Stalled
        );
        // a stall needs the card to say it works
        assert_eq!(
            agent_status(
                &card_state(AgentState::Idle, None),
                &facts(Some(p_stalled), false)
            ),
            AgentStatus::Idle
        );
        assert_eq!(
            agent_status(&card_state(AgentState::Ended, None), &facts(None, true)),
            AgentStatus::Ended
        );
        assert_eq!(
            agent_status(
                &card_state(AgentState::Lost, Some("permission")),
                &StatusFacts::default()
            ),
            AgentStatus::Lost
        );
        assert_eq!(
            status_from_state(AgentState::Waiting, Some("your turn")),
            AgentStatus::Idle
        );
        assert_eq!(
            status_from_state(AgentState::Waiting, None),
            AgentStatus::Waiting
        );
        assert!(is_live_status(AgentStatus::Background));
        assert!(!is_live_status(AgentStatus::Ended));
    }

    #[test]
    fn in_a_few_words() {
        assert_eq!(
            status_word(
                &card_state(AgentState::Waiting, Some("permission")),
                &StatusFacts::default()
            ),
            "waiting on you: permission"
        );
        assert_eq!(
            status_word(&card_state(AgentState::Idle, None), &facts(None, true)),
            "waiting on you"
        );
        assert_eq!(
            status_word(
                &card_state(AgentState::Waiting, Some("your turn")),
                &StatusFacts::default()
            ),
            "idle"
        );
        assert_eq!(
            status_word(
                &card_state(AgentState::Idle, None),
                &facts(
                    Some(AgentPulse {
                        shells: 1,
                        monitors: 1,
                        ..pulse()
                    }),
                    false
                )
            ),
            "background: 1 shell, 1 monitor"
        );
        assert_eq!(
            status_word(
                &card_state(AgentState::Working, None),
                &facts(
                    Some(AgentPulse {
                        tool: Some(PulseTool {
                            name: "Bash".into(),
                            at: 1
                        }),
                        ..pulse()
                    }),
                    false
                )
            ),
            "working: Bash"
        );
        assert_eq!(
            status_word(
                &card_state(AgentState::Working, None),
                &facts(
                    Some(AgentPulse {
                        tool: Some(PulseTool {
                            name: "Bash".into(),
                            at: 1
                        }),
                        stalled_since: Some(1),
                        ..pulse()
                    }),
                    false
                )
            ),
            "stalled in Bash"
        );
        assert_eq!(
            status_word(
                &card_state(AgentState::Working, None),
                &facts(
                    Some(AgentPulse {
                        stalled_since: Some(1),
                        ..pulse()
                    }),
                    false
                )
            ),
            "stalled"
        );
        assert_eq!(
            background_word(&AgentPulse {
                shells: 2,
                monitors: 0,
                agents: 1,
                ..pulse()
            }),
            "2 shells, 1 agent"
        );
        assert_eq!(background_word(&pulse()), "");
    }

    #[test]
    fn a_backend_reads_a_pulse_for_a_live_card_with_a_session() {
        assert!(pulsed(AgentState::Idle, Some("s")));
        assert!(!pulsed(AgentState::Idle, None));
        assert!(!pulsed(AgentState::Ended, Some("s")));
    }

    // a pulse from a transcript's reading
    #[test]
    fn counts_this_runs_background_work_a_monitor_until_its_timeout() {
        let now = 10 * 3_600_000;
        let card = PulseCard {
            id: "a".into(),
            state: AgentState::Idle,
            started_at: now - 3_600_000,
        };
        let task =
            |id: &str, kind: BackgroundKind, at: Option<i64>, until: Option<i64>| BackgroundTask {
                id: id.into(),
                kind,
                at,
                until,
            };
        let a = PulseActivity {
            background: vec![
                task("s1", BackgroundKind::Shell, Some(now - 60_000), None),
                task("s2", BackgroundKind::Shell, None, None),
                // started by the process before a resume
                task(
                    "old",
                    BackgroundKind::Shell,
                    Some(card.started_at - 3 * 60_000),
                    None,
                ),
                task(
                    "m1",
                    BackgroundKind::Monitor,
                    Some(now - 60_000),
                    Some(now + 60_000),
                ),
                task(
                    "m2",
                    BackgroundKind::Monitor,
                    Some(now - 60_000),
                    Some(now - 1),
                ),
                task("g1", BackgroundKind::Agent, Some(now - 60_000), None),
            ],
            tool: None,
            written_at: now,
        };
        assert_eq!(
            pulse_of(&card, &a, now),
            AgentPulse {
                id: "a".into(),
                shells: 2,
                monitors: 1,
                agents: 1,
                tool: None,
                stalled_since: None,
            }
        );
    }

    #[test]
    fn names_a_call_once_it_has_run_a_minute() {
        let now = 10 * 3_600_000;
        let working = PulseCard {
            id: "a".into(),
            state: AgentState::Working,
            started_at: now - 3_600_000,
        };
        let with_tool = |at: Option<i64>| PulseActivity {
            background: vec![],
            tool: Some(ActivityTool {
                name: "Bash".into(),
                at,
            }),
            written_at: now,
        };
        assert_eq!(
            pulse_of(&working, &with_tool(Some(now - 30_000)), now).tool,
            None
        );
        assert_eq!(
            pulse_of(&working, &with_tool(Some(now - TOOL_SHOWN)), now).tool,
            Some(PulseTool {
                name: "Bash".into(),
                at: now - TOOL_SHOWN,
            })
        );
        assert_eq!(pulse_of(&working, &with_tool(None), now).tool, None);
    }

    #[test]
    fn a_working_card_stalls_on_a_quiet_transcript_outside_a_call_or_one_call_that_never_returns() {
        let now = 10 * 3_600_000;
        let idle = PulseCard {
            id: "a".into(),
            state: AgentState::Idle,
            started_at: now - 3_600_000,
        };
        let working = PulseCard {
            state: AgentState::Working,
            ..idle.clone()
        };
        let quiet = now - STALL_MS;
        let act = |written_at: i64, tool: Option<(&str, i64)>| PulseActivity {
            background: vec![],
            tool: tool.map(|(n, at)| ActivityTool {
                name: n.into(),
                at: Some(at),
            }),
            written_at,
        };
        assert_eq!(
            pulse_of(&working, &act(quiet + 1, None), now).stalled_since,
            None
        );
        assert_eq!(
            pulse_of(&working, &act(quiet, None), now).stalled_since,
            Some(quiet)
        );
        // a call in progress is no quiet, until it has run far past a shell's timeout
        assert_eq!(
            pulse_of(&working, &act(quiet, Some(("Bash", quiet))), now).stalled_since,
            None
        );
        let long = now - TOOL_STALL_MS;
        assert_eq!(
            pulse_of(&working, &act(long, Some(("Bash", long))), now).stalled_since,
            Some(long)
        );
        // an active transcript is never stalled, even if an old call's timestamp lingered
        assert_eq!(
            pulse_of(&working, &act(now - 5_000, Some(("Read", long))), now).stalled_since,
            None
        );
        // a subagent may take as long as it takes
        assert_eq!(
            pulse_of(&working, &act(long, Some(("Agent", long))), now).stalled_since,
            None
        );
        // so may Codex's waits: its clock's sleep and its wait on a subagent
        assert_eq!(
            pulse_of(&working, &act(long, Some(("sleep", long))), now).stalled_since,
            None
        );
        assert_eq!(
            pulse_of(&working, &act(long, Some(("wait_agent", long))), now).stalled_since,
            None
        );
        // an idle card never stalls
        assert_eq!(pulse_of(&idle, &act(long, None), now).stalled_since, None);
    }

    #[test]
    fn two_pulses_that_say_the_same() {
        assert!(!same_pulse(None, &pulse()));
        assert!(same_pulse(Some(&pulse()), &pulse()));
        let t1 = AgentPulse {
            tool: Some(PulseTool {
                name: "Bash".into(),
                at: 1,
            }),
            ..pulse()
        };
        let t2 = AgentPulse {
            tool: Some(PulseTool {
                name: "Bash".into(),
                at: 2,
            }),
            ..pulse()
        };
        assert!(same_pulse(Some(&t1), &t1));
        assert!(!same_pulse(Some(&t1), &t2));
        assert!(!same_pulse(
            Some(&AgentPulse {
                shells: 1,
                ..pulse()
            }),
            &pulse()
        ));
        assert!(!same_pulse(
            Some(&AgentPulse {
                stalled_since: Some(1),
                ..pulse()
            }),
            &pulse()
        ));
    }
}
