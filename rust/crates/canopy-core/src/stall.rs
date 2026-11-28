//! The stall watchdog's pure half (FR-035, `src/core/stall.ts`). A job is
//! quiet when nothing has come from it for `STALL_AFTER` and no tool call
//! is open. The first quiet spell gets one message to wrap up; the next
//! stops the run. The runner applies these on its tick.

use crate::runtypes::{Run, RunStatus, ToolStatus};

/// how long a job may say nothing, with no tool call open, before it is quiet
pub const STALL_AFTER: i64 = 20 * 60_000;
/// how often the watchdog looks
pub const STALL_EVERY: i64 = 60_000;
/// the stalls a branch takes before it is left for Eric
pub const STALLS_RESUMED: u32 = 1;
/// the timeline's note when the wrap-up message went down
pub const WRAP_UP_NOTE: &str = "told to wrap up";

/// `quietWords`: "20 minutes", "1 minute".
pub fn quiet_words(ms: i64) -> String {
    let m = (crate::js::round(ms as f64 / 60_000.0) as i64).max(1);
    if m == 1 {
        "1 minute".into()
    } else {
        format!("{m} minutes")
    }
}

/// `lastHeard`: the newest step's time, else the start.
pub fn last_heard(run: &Run) -> i64 {
    run.steps
        .iter()
        .map(|s| s.at)
        .fold(run.started_at, |a, b| a.max(b))
}

/// `toolOpen`: a tool call with no result yet.
pub fn tool_open(run: &Run) -> bool {
    run.steps
        .iter()
        .any(|s| s.tool.as_ref().is_some_and(|t| t.status == ToolStatus::Running))
}

/// `quiet`: a working job silent for `after` with no tool call open.
pub fn quiet(run: &Run, now: i64, after: i64) -> bool {
    if run.status != RunStatus::Working || run.chat {
        return false;
    }
    now - last_heard(run) >= after && !tool_open(run)
}

/// What the watchdog does to a watched run now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StallStep {
    Warn,
    Stop,
}

/// `stallStep`: warn the first time it is quiet, stop it when quiet again.
pub fn stall_step(run: &Run, now: i64, after: i64) -> Option<StallStep> {
    if !quiet(run, now, after) || run.stall.is_some_and(|s| s.stopped.is_some()) {
        return None;
    }
    Some(if run.stall.is_some() {
        StallStep::Stop
    } else {
        StallStep::Warn
    })
}

/// `wrapUpMessage`: the one message a quiet run is sent.
pub fn wrap_up_message(after: i64) -> String {
    format!(
        "You have been quiet for {}. Finish what you are on, commit what is sound, and end the turn.",
        quiet_words(after)
    )
}

/// `noWrapUpNote`: the note when the harness takes no message mid-turn.
pub fn no_wrap_up_note(label: &str, after: i64) -> String {
    format!(
        "quiet for {}; {label} takes no message mid-turn, so canopy waits once more before it stops the run",
        quiet_words(after)
    )
}

/// `stallStopNote`.
pub fn stall_stop_note(after: i64) -> String {
    format!(
        "stopped: quiet for {} again after being told to wrap up",
        quiet_words(after)
    )
}

/// `stallReason`.
pub fn stall_reason(after: i64) -> String {
    format!(
        "it went quiet for {} after being told to wrap up, so canopy stopped it",
        quiet_words(after)
    )
}

/// `stallResumeMessage`.
pub fn stall_resume_message(after: i64) -> String {
    format!(
        "canopy stopped your last session: it was quiet for {}, and quiet again after being told to wrap up. Carry on from where the last session left off: read the worktree's state, finish the task, and commit what is sound.",
        quiet_words(after)
    )
}

/// `StallLeft`: why a stalled run is left for Eric.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StallLeft {
    Again,
    NoSession,
    NotResumed,
}

/// `stalledWhy`.
pub fn stalled_why(why: StallLeft, detail: Option<&str>) -> String {
    match why {
        StallLeft::Again => "it went quiet twice on its branch, so canopy stopped it; resume it or look at the branch yourself".into(),
        StallLeft::NoSession => "it went quiet and canopy stopped it; it has no Claude session to resume, so resume it or look at the branch yourself".into(),
        StallLeft::NotResumed => format!(
            "it went quiet and canopy stopped it, but could not resume it{}",
            detail.filter(|d| !d.is_empty()).map(|d| format!(": {d}")).unwrap_or_default()
        ),
    }
}
