//! The stall watchdog's words (`src/core/stall.ts`, in part): how long a
//! run may go quiet and how a stop for it is said, which a trigger event
//! stopped by the watchdog reads as its reason. The watchdog itself is not
//! ported.

/// `STALL_AFTER`: how long a run may go quiet after it is told to wrap up
pub const STALL_AFTER: f64 = 20.0 * 60_000.0;

/// `quietWords()`: a span as the messages say it, "20 minutes", "1 minute".
pub fn quiet_words(ms: f64) -> String {
    let m = crate::js::round(ms / 60_000.0).max(1.0);
    if m == 1.0 {
        "1 minute".into()
    } else {
        format!("{} minutes", crate::js::number_string(m))
    }
}

/// `stallReason()`: why the watchdog stopped a run.
pub fn stall_reason(after: f64) -> String {
    format!(
        "it went quiet for {} after being told to wrap up, so canopy stopped it",
        quiet_words(after)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_span_in_whole_minutes_never_under_one() {
        assert_eq!(quiet_words(STALL_AFTER), "20 minutes");
        assert_eq!(quiet_words(10_000.0), "1 minute");
        assert_eq!(quiet_words(90_000.0), "2 minutes");
        assert_eq!(
            stall_reason(STALL_AFTER),
            "it went quiet for 20 minutes after being told to wrap up, so canopy stopped it"
        );
    }
}
