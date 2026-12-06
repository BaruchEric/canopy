//! `new Date(ms).toLocaleString()` as Bun prints it. Bun formats in en-US
//! whatever LANG says ("11/27/2025, 7:20:00 PM", plain spaces), in the zone
//! TZ names, else the system's. `toISOString()` is `js.rs`'s
//! (`iso_string`). Kept here for the CLI's lists and the server's restored
//! banner alike.

use jiff::Timestamp;
use jiff::tz::TimeZone;

/// A date string as JavaScript's Date.parse reads the ISO forms used by the
/// history archive. Date-only values are UTC dates; date-times without a zone
/// use the backend's local zone.
pub fn parse_date_ms(text: &str) -> Option<f64> {
    crate::cron::parse_date_time(text, &TimeZone::system()).or_else(|| {
        let date = text.parse::<jiff::civil::Date>().ok()?;
        date.at(0, 0, 0, 0)
            .to_zoned_datetime(TimeZone::UTC)
            .ok()
            .map(|z| z.timestamp().as_millisecond() as f64)
    })
}

/// `new Date(ms).toLocaleString()` in the system's zone.
pub fn locale_string(ms: f64) -> String {
    locale_string_in(ms, &TimeZone::system())
}

/// The same in a given zone. A time JavaScript cannot hold reads "Invalid
/// Date", as Bun prints it.
pub fn locale_string_in(ms: f64, tz: &TimeZone) -> String {
    match zoned(ms, tz) {
        Some(z) => format!("{}/{}/{}, {}", z.month(), z.day(), z.year(), clock(&z)),
        None => "Invalid Date".into(),
    }
}

/// `new Date(ms).toLocaleTimeString()` in the system's zone: "1:54:16 AM".
pub fn locale_time_string(ms: f64) -> String {
    locale_time_string_in(ms, &TimeZone::system())
}

/// The same in a given zone.
pub fn locale_time_string_in(ms: f64, tz: &TimeZone) -> String {
    match zoned(ms, tz) {
        Some(z) => clock(&z),
        None => "Invalid Date".into(),
    }
}

/// The time `ms` names in `tz`, None for one JavaScript cannot hold.
fn zoned(ms: f64, tz: &TimeZone) -> Option<jiff::ZonedDateTime> {
    if !ms.is_finite() {
        return None;
    }
    // a Date keeps whole milliseconds, truncated toward zero
    let ts = Timestamp::from_millisecond(ms.trunc() as i64).ok()?;
    Some(ts.to_zoned_datetime(tz.clone()))
}

/// en-US's twelve-hour clock: "7:20:00 PM".
fn clock(z: &jiff::ZonedDateTime) -> String {
    let hour = z.hour();
    let (h12, half) = match hour {
        0 => (12, "AM"),
        1..=11 => (hour, "AM"),
        12 => (12, "PM"),
        _ => (hour - 12, "PM"),
    };
    format!("{}:{:02}:{:02} {}", h12, z.minute(), z.second(), half)
}

/// `new Date(ms).toISOString()`, kept in canopy-core with the other
/// JavaScript rules.
pub use crate::js::iso_string;

/// `new Date(v).toLocaleString()` for a JSON field: null as the epoch, a
/// boolean as 0 or 1, and anything not a number as "Invalid Date".
pub fn date_of(v: Option<&serde_json::Value>) -> String {
    use serde_json::Value;
    match v {
        Some(Value::Null) => locale_string(0.0),
        Some(Value::Number(n)) => locale_string(n.as_f64().unwrap_or(f64::NAN)),
        Some(Value::Bool(b)) => locale_string(if *b { 1.0 } else { 0.0 }),
        _ => "Invalid Date".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn en_us_in_the_zone_given() {
        // fixed offsets, so the test needs no zoneinfo on the machine: Los
        // Angeles in November and Tokyo
        let la = TimeZone::fixed(jiff::tz::offset(-8));
        let tokyo = TimeZone::fixed(jiff::tz::offset(9));
        // what Bun printed for 1764300000000 on the Mac and under TZ=Asia/Tokyo
        assert_eq!(
            locale_string_in(1_764_300_000_000.0, &la),
            "11/27/2025, 7:20:00 PM"
        );
        assert_eq!(
            locale_string_in(1_764_300_000_000.0, &tokyo),
            "11/28/2025, 12:20:00 PM"
        );
        assert_eq!(
            locale_string_in(0.0, &TimeZone::UTC),
            "1/1/1970, 12:00:00 AM"
        );
        assert_eq!(locale_string_in(f64::NAN, &TimeZone::UTC), "Invalid Date");
    }

    #[test]
    fn the_time_of_day_alone() {
        let la = TimeZone::fixed(jiff::tz::offset(-8));
        assert_eq!(
            locale_time_string_in(1_764_300_000_000.0, &la),
            "7:20:00 PM"
        );
        assert_eq!(locale_time_string_in(0.0, &TimeZone::UTC), "12:00:00 AM");
        assert_eq!(
            locale_time_string_in(f64::INFINITY, &TimeZone::UTC),
            "Invalid Date"
        );
    }
}
