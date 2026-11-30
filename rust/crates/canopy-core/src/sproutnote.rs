//! The vault's view of a sprout (`src/core/sproutnote.ts`, in part): `ymd`
//! formats a millisecond timestamp as its local `YYYY-MM-DD` day, shared with
//! `stagewire.rs` as in TypeScript.

use jiff::Timestamp;
use jiff::tz::TimeZone;

/// `ymd(new Date(at))`: the local day a millisecond timestamp falls on,
/// formatted `YYYY-MM-DD`.
pub fn ymd(at_ms: f64) -> String {
    ymd_in(at_ms, &TimeZone::system())
}

/// `ymd` in an explicit timezone, for deterministic tests.
pub fn ymd_in(at_ms: f64, tz: &TimeZone) -> String {
    if !at_ms.is_finite() || at_ms.abs() > 8.64e15 {
        return "NaN-NaN-NaN".into();
    }
    let Ok(ts) = Timestamp::from_millisecond(at_ms.trunc() as i64) else {
        return "NaN-NaN-NaN".into();
    };
    let z = ts.to_zoned_datetime(tz.clone());
    format!("{}-{:02}-{:02}", z.year(), z.month(), z.day())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ymd_formats_in_requested_timezone() {
        let la = TimeZone::get("America/Los_Angeles").unwrap();
        // 2026-11-14T03:00:00Z is still 2026-11-13 in Los Angeles
        let at = jiff::civil::date(2026, 11, 14)
            .at(3, 0, 0, 0)
            .to_zoned_datetime(TimeZone::UTC)
            .unwrap()
            .timestamp()
            .as_millisecond() as f64;
        assert_eq!(ymd_in(at, &TimeZone::UTC), "2026-11-14");
        assert_eq!(ymd_in(at, &la), "2026-11-13");
    }
}
