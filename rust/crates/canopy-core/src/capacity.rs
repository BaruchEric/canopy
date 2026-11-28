//! Capacity readings for a backend's agent harnesses (`src/core/capacity.ts`,
//! all of it). Endpoint readings come from a harness's usage endpoint; run
//! readings are the harness's own count of its windows, heard on the stream
//! of a run canopy drives; cli readings come from the harness's own CLI or
//! Claude Code's statusline cache; observed readings estimate Claude's
//! five-hour spend from the cost ledger; unknown means there is no reading.
//! Pure; canopy-server's `capacity.rs` holds the hub.
//!
//! What a wall clock names is read in a zone: the TypeScript reads "the
//! backend's own clock" from the process, and the `_in` forms here take it
//! as an argument (`TimeZone::system()` in the plain ones), so tests can
//! pin it the way Bun pins UTC under test.
//!
//! A reading serializes as the TypeScript's objects do: a capacity's keys
//! as `emptyCapacity` orders them, a window's as `{ used, resetsAt, readAt }`,
//! and a hit read back from `capacity.json` exactly as the file held it.

use crate::harness::HARNESSES;
use crate::js::num;
use crate::jsjson::to_js;
use crate::pathx::js_trim;
use jiff::Timestamp;
use jiff::civil::{Date, Weekday};
use jiff::tz::TimeZone;
use regex::Regex;
use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

pub const READ_EVERY: f64 = 5.0 * 60_000.0;
pub const READ_IDLE: f64 = 30.0 * 60_000.0;
pub const HIT_HOLD: f64 = 60.0 * 60_000.0;
pub const HIT_GRACE: f64 = 2.0 * 60_000.0;
pub const FIVE_HOURS: f64 = 5.0 * 60.0 * 60_000.0;
pub const LOW_HOLD: f64 = 0.7;
pub const NORMAL_HOLD: f64 = 0.9;
pub const WEEKLY_LOW_HOLD: f64 = 0.85;

/// The name a held start's error goes by (`CapacityHeldError`), matched by
/// name across modules as the TypeScript matches it.
pub const CAPACITY_HELD_ERROR: &str = "CapacityHeldError";

/// The most milliseconds from the epoch a JavaScript Date holds.
const DATE_MAX: f64 = 8.64e15;

fn valid_date(ms: f64) -> bool {
    ms.is_finite() && ms.abs() <= DATE_MAX
}

/* ---------- the shapes ---------- */

/// A window's reading.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    /// the share spent, 0 to 1; the observed estimate may pass 1
    pub used: f64,
    /// when the window resets; None for the observed estimate, which rolls
    pub resets_at: Option<f64>,
    pub read_at: f64,
}

impl Serialize for Window {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut m = s.serialize_map(Some(3))?;
        m.serialize_entry("used", &num(self.used))?;
        m.serialize_entry("resetsAt", &self.resets_at.map(num))?;
        m.serialize_entry("readAt", &num(self.read_at))?;
        m.end()
    }
}

/// `CapacityWindow`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum CapacityWindow {
    #[serde(rename = "fiveHour")]
    FiveHour,
    #[serde(rename = "weekly")]
    Weekly,
}

impl CapacityWindow {
    pub fn word(self) -> &'static str {
        match self {
            CapacityWindow::FiveHour => "fiveHour",
            CapacityWindow::Weekly => "weekly",
        }
    }

    pub fn parse(word: &str) -> Option<CapacityWindow> {
        match word {
            "fiveHour" => Some(CapacityWindow::FiveHour),
            "weekly" => Some(CapacityWindow::Weekly),
            _ => None,
        }
    }
}

/// `CapacitySource`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CapacitySource {
    Endpoint,
    Run,
    Cli,
    Observed,
    Unknown,
}

/// A window as a harness counted it on a run's own stream.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HeardWindow {
    /// the share spent, 0 to 1; it may pass 1
    pub used: f64,
    pub resets_at: f64,
}

/// The windows one event named; a window the account lacks is None (and
/// left out of the object, as the TypeScript's `Heard` leaves it).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Heard {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub five_hour: Option<HeardWindow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weekly: Option<HeardWindow>,
}

impl Heard {
    fn get(&self, w: CapacityWindow) -> Option<HeardWindow> {
        match w {
            CapacityWindow::FiveHour => self.five_hour,
            CapacityWindow::Weekly => self.weekly,
        }
    }
}

/// A limit hit the harness reported (`CapacityHit`). One read back from
/// `capacity.json` keeps the object as the file held it (`raw`), which is
/// what the TypeScript hands on.
#[derive(Debug, Clone, PartialEq)]
pub struct CapacityHit {
    pub window: CapacityWindow,
    pub at: f64,
    /// the text's reset time in the backend's clock, else `at` + HIT_HOLD
    pub resets_at: f64,
    pub text: String,
    pub raw: Option<Value>,
}

impl Serialize for CapacityHit {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if let Some(raw) = &self.raw {
            return to_js(raw).serialize(s);
        }
        let mut m = s.serialize_map(Some(4))?;
        m.serialize_entry("window", &self.window)?;
        m.serialize_entry("at", &num(self.at))?;
        m.serialize_entry("resetsAt", &num(self.resets_at))?;
        m.serialize_entry("text", &self.text)?;
        m.end()
    }
}

/// One harness's reading (`Capacity`), keys as `emptyCapacity` has them.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Capacity {
    pub harness: &'static str,
    pub five_hour: Option<Window>,
    pub weekly: Option<Window>,
    pub source: CapacitySource,
    pub hit: Option<CapacityHit>,
}

impl Capacity {
    fn window(&self, w: CapacityWindow) -> &Option<Window> {
        match w {
            CapacityWindow::FiveHour => &self.five_hour,
            CapacityWindow::Weekly => &self.weekly,
        }
    }
}

/// The governor's thresholds and the observed dollar figure.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CapacitySettings {
    pub low_hold: f64,
    pub normal_hold: f64,
    pub weekly_low_hold: f64,
    /// what one 5-hour window is worth in Claude dollars, for the observed
    /// estimate; None leaves `used` unknown
    pub observed_five_hour_usd: Option<f64>,
}

impl Serialize for CapacitySettings {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut m = s.serialize_map(Some(4))?;
        m.serialize_entry("lowHold", &num(self.low_hold))?;
        m.serialize_entry("normalHold", &num(self.normal_hold))?;
        m.serialize_entry("weeklyLowHold", &num(self.weekly_low_hold))?;
        m.serialize_entry("observedFiveHourUsd", &self.observed_five_hour_usd.map(num))?;
        m.end()
    }
}

pub const DEFAULT_CAPACITY: CapacitySettings = CapacitySettings {
    low_hold: LOW_HOLD,
    normal_hold: NORMAL_HOLD,
    weekly_low_hold: WEEKLY_LOW_HOLD,
    observed_five_hour_usd: None,
};

fn finite(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64).filter(|n| n.is_finite())
}

fn hold_setting(v: Option<&Value>, fallback: f64) -> f64 {
    finite(v)
        .filter(|n| *n > 0.0 && *n <= 1.0)
        .unwrap_or(fallback)
}

/// `normalizeCapacity()`: each hold above 0 and at most 1, the dollar
/// figure finite and above 0; anything else takes the safe default.
pub fn normalize_capacity(value: Option<&Value>) -> CapacitySettings {
    let Some(o) = value.filter(|v| v.is_object()) else {
        return DEFAULT_CAPACITY;
    };
    CapacitySettings {
        low_hold: hold_setting(o.get("lowHold"), LOW_HOLD),
        normal_hold: hold_setting(o.get("normalHold"), NORMAL_HOLD),
        weekly_low_hold: hold_setting(o.get("weeklyLowHold"), WEEKLY_LOW_HOLD),
        observed_five_hour_usd: finite(o.get("observedFiveHourUsd")).filter(|n| *n > 0.0),
    }
}

/// `emptyCapacity()`
pub fn empty_capacity(harness: &str) -> Capacity {
    Capacity {
        harness: HARNESSES
            .iter()
            .find(|h| **h == harness)
            .copied()
            .unwrap_or("claude"),
        five_hour: None,
        weekly: None,
        source: CapacitySource::Unknown,
        hit: None,
    }
}

/* ---------- reading times ---------- */

/// Whether a zone name is one Intl reads as UTC.
fn utc_name(zone: &str) -> bool {
    matches!(
        zone.to_ascii_lowercase().as_str(),
        "utc" | "etc/utc" | "gmt" | "etc/gmt"
    )
}

/// The zone a name names, as Intl would know it, or None.
fn named_zone(zone: &str) -> Option<TimeZone> {
    if utc_name(zone) {
        return Some(TimeZone::UTC);
    }
    TimeZone::get(zone).ok()
}

fn timestamp(ms: f64) -> Option<Timestamp> {
    if !valid_date(ms) {
        return None;
    }
    Timestamp::from_millisecond(ms.floor() as i64).ok()
}

/// How far a zone's wall clock is ahead of UTC at an instant, in ms.
fn offset_ms(tz: &TimeZone, at: f64) -> Option<f64> {
    let t = Timestamp::from_second((at / 1000.0).floor() as i64).ok()?;
    Some(f64::from(tz.to_offset(t).seconds()) * 1000.0)
}

/// `zoneOffset()`: a named zone's offset, None when the runtime does not
/// know the zone.
fn zone_offset(zone: &str, at: f64) -> Option<f64> {
    offset_ms(&named_zone(zone)?, at)
}

/// The civil date `year`-`month0 + 1`-01 moved on by whole months and days,
/// as `Date` rolls days past a month's end.
fn rolled(year: i64, month0: i64, day: i64) -> Option<Date> {
    let y = year + month0.div_euclid(12);
    let m = month0.rem_euclid(12) + 1;
    let first = Date::new(i16::try_from(y).ok()?, m as i8, 1).ok()?;
    first.checked_add(jiff::Span::new().days(day - 1)).ok()
}

/// `Date.UTC(year, month0, day, hour, minute)`.
fn utc_ms(year: i64, month0: i64, day: i64, hour: i64, minute: i64) -> Option<f64> {
    let d = rolled(year, month0, day)?;
    let dt = d.at(0, 0, 0, 0);
    let ts = dt.to_zoned_datetime(TimeZone::UTC).ok()?.timestamp();
    Some(ts.as_millisecond() as f64 + (hour * 3_600_000 + minute * 60_000) as f64)
}

/// `new Date(year, month0, day, hour, minute).getTime()` in `local`.
fn local_ms(local: &TimeZone, year: i64, month0: i64, day: i64, hour: i64, minute: i64) -> f64 {
    let Some(d) = rolled(year, month0, day) else {
        return f64::NAN;
    };
    let extra = jiff::Span::new().hours(hour).minutes(minute);
    d.at(0, 0, 0, 0)
        .checked_add(extra)
        .ok()
        .and_then(|dt| dt.to_zoned_datetime(local.clone()).ok())
        .map_or(f64::NAN, |z| z.timestamp().as_millisecond() as f64)
}

/// `fromWall()`: the instant a wall-clock time names in a zone, or (None)
/// the backend's own clock.
fn from_wall(
    zone: Option<&str>,
    local: &TimeZone,
    year: i64,
    month0: i64,
    day: i64,
    hour: i64,
    minute: i64,
) -> f64 {
    let Some(zone) = zone else {
        return local_ms(local, year, month0, day, hour, minute);
    };
    let Some(guess) = utc_ms(year, month0, day, hour, minute) else {
        return f64::NAN;
    };
    let first = zone_offset(zone, guess).unwrap_or(0.0);
    guess - zone_offset(zone, guess - first).unwrap_or(first)
}

struct WallDay {
    year: i64,
    month0: i64,
    day: i64,
    weekday: i64,
}

fn weekday_number(w: Weekday) -> i64 {
    i64::from(w.to_sunday_zero_offset())
}

/// `wallDay()`: today's date in a zone or (None) the backend's own clock.
fn wall_day(zone: Option<&str>, local: &TimeZone, at: f64) -> WallDay {
    let (tz, ms) = match zone {
        None => (local.clone(), at),
        Some(z) => (TimeZone::UTC, at + zone_offset(z, at).unwrap_or(0.0)),
    };
    let Some(z) = timestamp(ms).map(|t| t.to_zoned_datetime(tz)) else {
        return WallDay {
            year: 1970,
            month0: 0,
            day: 1,
            weekday: 4,
        };
    };
    WallDay {
        year: i64::from(z.year()),
        month0: i64::from(z.month()) - 1,
        day: i64::from(z.day()),
        weekday: weekday_number(z.weekday()),
    }
}

static ISO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^([0-9]{4})-([0-9]{2})-([0-9]{2})(?:T([0-9]{2}):([0-9]{2})(?::([0-9]{2})(\.[0-9]+)?)?(Z|([+-])([0-9]{2}):?([0-9]{2}))?)?$")
        .expect("the ISO pattern")
});

/// `resetTimestamp()`: unix seconds, or an ISO date checked field by field
/// and read as `Date.parse` reads it (a date alone is UTC, a time with no
/// zone the backend's own clock).
fn reset_timestamp(value: Option<&Value>) -> Option<f64> {
    if let Some(n) = finite(value) {
        let ms = n * 1000.0;
        return valid_date(ms).then_some(ms);
    }
    let text = value?.as_str()?;
    let c = ISO.captures(text)?;
    let n = |i: usize| c.get(i).map(|m| m.as_str().parse::<i64>().unwrap_or(0));
    let (year, month, day) = (n(1)?, n(2)?, n(3)?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month {
        return None;
    }
    let hour = n(4);
    if let Some(h) = hour
        && (h > 23 || n(5).unwrap_or(0) > 59 || n(6).unwrap_or(0) > 59)
    {
        return None;
    }
    if let Some(oh) = n(10)
        && (oh > 23 || n(11).unwrap_or(0) > 59)
    {
        return None;
    }
    let Some(h) = hour else {
        return utc_ms(year, month - 1, day, 0, 0);
    };
    let minute = n(5).unwrap_or(0);
    let second = n(6).unwrap_or(0);
    let frac = c.get(7).map_or(0.0, |m| {
        let digits = &m.as_str()[1..];
        let ms: String = digits.chars().chain("000".chars()).take(3).collect();
        ms.parse::<f64>().unwrap_or(0.0)
    });
    let within = (second * 1000) as f64 + frac;
    match c.get(8) {
        None => {
            let base = local_ms(&TimeZone::system(), year, month - 1, day, h, minute);
            let ms = base + within;
            ms.is_finite().then_some(ms)
        }
        Some(z) if z.as_str().eq_ignore_ascii_case("z") => {
            utc_ms(year, month - 1, day, h, minute).map(|b| b + within)
        }
        Some(_) => {
            let sign = if c.get(9).map(|m| m.as_str()) == Some("-") {
                -1.0
            } else {
                1.0
            };
            let off = (n(10).unwrap_or(0) * 3_600_000 + n(11).unwrap_or(0) * 60_000) as f64;
            utc_ms(year, month - 1, day, h, minute).map(|b| b + within - sign * off)
        }
    }
}

fn read_window(value: Option<&Value>, now: f64) -> Option<Window> {
    let o = value?.as_object()?;
    let utilization = finite(o.get("utilization")).filter(|u| *u >= 0.0)?;
    let used = if utilization > 1.0 {
        utilization / 100.0
    } else {
        utilization
    };
    Some(Window {
        used,
        resets_at: reset_timestamp(o.get("resets_at")),
        read_at: now,
    })
}

/// Two windows, five-hour and weekly.
pub type Windows = (Option<Window>, Option<Window>);

/// `readUsage()`: the harness usage endpoint's two-window response.
pub fn read_usage(json: &Value, now: f64) -> Windows {
    if !json.is_object() {
        return (None, None);
    }
    (
        read_window(json.get("five_hour"), now),
        read_window(json.get("seven_day"), now),
    )
}

/* ---------- a limit's words ---------- */

static HIT_YOUR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?-u:\b)hit your (?:[A-Za-z0-9_-]+ )?limit(?-u:\b)")
        .expect("the limit pattern")
});
static USAGE_LIMIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?-u:\b)usage limit(?-u:\b)").expect("the usage pattern"));
static LEGACY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\|([0-9]+)$").expect("the legacy pattern"));
static WEEK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?-u:\b)week(?:ly)?(?-u:\b)").expect("the week pattern"));
static RESET_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)(?-u:\b)resets (?:(Mon|Tue|Wed|Thu|Fri|Sat|Sun)[A-Za-z0-9_]* ",
        r"|(Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)[A-Za-z0-9_]* ([0-9]{1,2}),? (?:([0-9]{4}),? )?)?",
        r"([0-9]{1,2})(?::([0-9]{2}))?\s*(am|pm)(?-u:\b)(?:\s*\(([A-Za-z0-9_+\-/]+)\))?"
    ))
    .expect("the reset pattern")
});

/// `isLimitText()`: whether a harness's words are the plan's usage limit.
/// One word, hyphens allowed, may name the window.
pub fn is_limit_text(text: &str) -> bool {
    HIT_YOUR.is_match(text) || USAGE_LIMIT.is_match(text)
}

const WEEKDAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// `resetFromWords()`: Claude Code prints the reset as "1:40pm (UTC)"
/// within a day and as "Oct 29, 3pm (UTC)" past one, adding the year when
/// it differs; older text used "Thu 3pm" and no zone. The zone in brackets
/// is honored when the runtime knows it.
fn reset_from_words(text: &str, now: f64, local: &TimeZone) -> Option<f64> {
    let c = RESET_WORDS.captures(text)?;
    let word = |i: usize| c.get(i).map(|m| m.as_str());
    let hour12: i64 = word(5)?.parse().ok()?;
    let minute: i64 = word(6).unwrap_or("0").parse().ok()?;
    let meridiem = word(7)?;
    if !(1..=12).contains(&hour12) || minute > 59 {
        return None;
    }
    let hour = hour12 % 12
        + if meridiem.eq_ignore_ascii_case("pm") {
            12
        } else {
            0
        };
    let zone = word(8).filter(|z| zone_offset(z, now).is_some());
    let today = wall_day(zone, local, now);
    if let Some(month_word) = word(2) {
        let lower = month_word[..3].to_ascii_lowercase();
        let month = MONTHS.iter().position(|m| *m == lower)? as i64;
        let date: i64 = word(3)?.parse().ok()?;
        if !(1..=31).contains(&date) {
            return None;
        }
        let year = match word(4) {
            Some(y) => y.parse().ok()?,
            None => today.year,
        };
        return Some(from_wall(zone, local, year, month, date, hour, minute));
    }
    let mut delta = 0;
    if let Some(weekday_word) = word(1) {
        let lower = weekday_word[..3].to_ascii_lowercase();
        let target = WEEKDAYS.iter().position(|d| *d == lower)? as i64;
        delta = (target - today.weekday + 7) % 7;
    }
    let at = from_wall(
        zone,
        local,
        today.year,
        today.month0,
        today.day + delta,
        hour,
        minute,
    );
    if at > now {
        return Some(at);
    }
    let step = if word(1).is_none() { 1 } else { 7 };
    Some(from_wall(
        zone,
        local,
        today.year,
        today.month0,
        today.day + delta + step,
        hour,
        minute,
    ))
}

/// `limitHit()` in a given backend clock.
pub fn limit_hit_in(text: &str, now: f64, local: &TimeZone) -> Option<CapacityHit> {
    if !is_limit_text(text) {
        return None;
    }
    let trimmed = js_trim(text);
    let legacy = LEGACY
        .captures(trimmed)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().parse::<f64>().unwrap_or(f64::INFINITY) * 1000.0)
        .filter(|ms| valid_date(*ms));
    let resets_at = legacy
        .or_else(|| reset_from_words(trimmed, now, local))
        .unwrap_or(now + HIT_HOLD);
    Some(CapacityHit {
        window: if WEEK.is_match(trimmed) {
            CapacityWindow::Weekly
        } else {
            CapacityWindow::FiveHour
        },
        at: now,
        resets_at,
        text: trimmed.to_string(),
        raw: None,
    })
}

/// `limitHit()`: a recognized limit message as the hit and its reset time.
pub fn limit_hit(text: &str, now: f64) -> Option<CapacityHit> {
    limit_hit_in(text, now, &TimeZone::system())
}

/// `hitStands()`: a hit holds until its reset and a short grace after it.
pub fn hit_stands(hit: Option<&CapacityHit>, now: f64) -> bool {
    hit.is_some_and(|h| stands_until(h.resets_at, now))
}

/// `hitStands()`'s test on a hit's `resetsAt` alone, for a hit read off a
/// backend's JSON answer as it came (`canopy capacity`); NaN never holds.
pub fn stands_until(resets_at: f64, now: f64) -> bool {
    now < resets_at + HIT_GRACE
}

/* ---------- windows over time ---------- */

/// `open()`: a window whose reset is known and has not come.
fn open(w: &Option<Window>, now: f64) -> Option<Window> {
    w.clone().filter(|w| w.resets_at.is_some_and(|r| r > now))
}

/// `openCli()`: an unused bucket has no reset yet and stays readable; one
/// with a reset expires at it.
fn open_cli(w: &Option<Window>, now: f64) -> Option<Window> {
    w.clone().filter(|w| !w.resets_at.is_some_and(|r| r <= now))
}

/// `fade()`: a run's or CLI's reading past its reset says nothing: that
/// window is dropped, and with none left the reading is unknown again, or
/// observed while a hit stands. Any other source is left as it is.
pub fn fade(capacity: &Capacity, now: f64) -> Capacity {
    let keep: fn(&Option<Window>, f64) -> Option<Window> = match capacity.source {
        CapacitySource::Run => open,
        CapacitySource::Cli => open_cli,
        _ => return capacity.clone(),
    };
    let five_hour = keep(&capacity.five_hour, now);
    let weekly = keep(&capacity.weekly, now);
    if five_hour.is_none() && weekly.is_none() {
        return Capacity {
            five_hour: None,
            weekly: None,
            source: if hit_stands(capacity.hit.as_ref(), now) {
                CapacitySource::Observed
            } else {
                CapacitySource::Unknown
            },
            ..capacity.clone()
        };
    }
    Capacity {
        five_hour,
        weekly,
        ..capacity.clone()
    }
}

/// `hear()`: a harness's own count becomes the reading: a window the event
/// names replaces the one held, a window it leaves out stays until its
/// reset, and a ledger estimate gives way. An endpoint reading stands.
pub fn hear(capacity: &Capacity, heard: &Heard, now: f64) -> Capacity {
    if capacity.source == CapacitySource::Endpoint {
        return capacity.clone();
    }
    let kept = capacity.source == CapacitySource::Run;
    let window = |name: CapacityWindow| match heard.get(name) {
        None if kept => capacity.window(name).clone(),
        None => None,
        Some(said) => Some(Window {
            used: said.used,
            resets_at: Some(said.resets_at),
            read_at: now,
        }),
    };
    let next = fade(
        &Capacity {
            five_hour: window(CapacityWindow::FiveHour),
            weekly: window(CapacityWindow::Weekly),
            source: CapacitySource::Run,
            ..capacity.clone()
        },
        now,
    );
    // nothing named and nothing held: the reading it had stands
    if next.source != CapacitySource::Run && !kept {
        return capacity.clone();
    }
    next
}

fn same_window(a: &Option<Window>, b: &Option<Window>) -> bool {
    a == b
}

/// `mergeCli()`: a CLI or statusline-cache reading folded into the current
/// capacity. An endpoint reading stands; a run or CLI window strictly newer
/// than this snapshot is kept, so an unchanged cache file never rolls back
/// a fresher run reading. The same value back when nothing changed.
pub fn merge_cli(current: &Capacity, windows: &Windows, now: f64) -> Capacity {
    if current.source == CapacitySource::Endpoint {
        return current.clone();
    }
    let inc_five = open_cli(&windows.0, now);
    let inc_week = open_cli(&windows.1, now);
    let incoming_at = match (&inc_five, &inc_week) {
        (Some(f), Some(w)) => Some(f.read_at.max(w.read_at)),
        (Some(f), None) => Some(f.read_at),
        (None, Some(w)) => Some(w.read_at),
        (None, None) => None,
    };
    let Some(incoming_at) = incoming_at else {
        return current.clone();
    };
    let keep_cur = |w: &Option<Window>| match current.source {
        CapacitySource::Cli => open_cli(w, now),
        CapacitySource::Run => open(w, now),
        _ => None,
    };
    let cur_five = keep_cur(&current.five_hour);
    let cur_week = keep_cur(&current.weekly);
    let take_five = cur_five.as_ref().is_none_or(|w| w.read_at <= incoming_at);
    let take_week = cur_week.as_ref().is_none_or(|w| w.read_at <= incoming_at);
    if !take_five && !take_week {
        return current.clone();
    }
    let five_hour = if take_five { inc_five } else { cur_five };
    let weekly = if take_week { inc_week } else { cur_week };
    if current.source == CapacitySource::Cli
        && same_window(&five_hour, &current.five_hour)
        && same_window(&weekly, &current.weekly)
    {
        return current.clone();
    }
    Capacity {
        five_hour,
        weekly,
        source: CapacitySource::Cli,
        ..current.clone()
    }
}

/// One row of the cost ledger, as much as the estimate reads.
#[derive(Debug, Clone, PartialEq)]
pub struct LedgerRow {
    pub at: f64,
    pub service: String,
    pub usd: Option<f64>,
}

/// `observe()`: Claude's five-hour spend estimated from ledger dollars when
/// neither an endpoint, a run nor a CLI gave a reading. A missing dollar
/// figure leaves the reading unknown.
pub fn observe(
    capacity: &Capacity,
    rows: &[LedgerRow],
    observed_five_hour_usd: Option<f64>,
    now: f64,
) -> Capacity {
    if capacity.harness != "claude"
        || matches!(
            capacity.source,
            CapacitySource::Endpoint | CapacitySource::Run | CapacitySource::Cli
        )
    {
        return capacity.clone();
    }
    let Some(figure) = observed_five_hour_usd.filter(|f| f.is_finite() && *f > 0.0) else {
        return Capacity {
            five_hour: None,
            source: if hit_stands(capacity.hit.as_ref(), now) {
                CapacitySource::Observed
            } else {
                CapacitySource::Unknown
            },
            ..capacity.clone()
        };
    };
    let spent: f64 = rows
        .iter()
        .filter(|r| r.service == "claude" && r.at > now - FIVE_HOURS && r.at <= now)
        .map(|r| r.usd.unwrap_or(0.0))
        .sum();
    Capacity {
        five_hour: Some(Window {
            used: spent / figure,
            resets_at: None,
            read_at: now,
        }),
        source: CapacitySource::Observed,
        ..capacity.clone()
    }
}

/// `stale()`: whether a window has passed the time it must be read again.
pub fn stale(w: Option<&Window>, now: f64) -> bool {
    w.is_none_or(|w| now - w.read_at > READ_EVERY)
}

/// `resetWord()`: a reset as its local time today ("15:00"), or its weekday
/// otherwise ("Thu"), in the zone given.
pub fn reset_word(ms: f64, now: f64, tz: &TimeZone) -> String {
    let at = |ms: f64| {
        if !ms.is_finite() {
            return None;
        }
        Timestamp::from_millisecond(ms.trunc() as i64)
            .ok()
            .map(|t| t.to_zoned_datetime(tz.clone()))
    };
    let Some(reset) = at(ms) else {
        return "Invalid Date".into();
    };
    let current = at(now);
    let same_day = current.as_ref().is_some_and(|c| {
        c.year() == reset.year() && c.month() == reset.month() && c.day() == reset.day()
    });
    if same_day {
        return format!("{:02}:{:02}", reset.hour(), reset.minute());
    }
    match reset.weekday() {
        Weekday::Monday => "Mon",
        Weekday::Tuesday => "Tue",
        Weekday::Wednesday => "Wed",
        Weekday::Thursday => "Thu",
        Weekday::Friday => "Fri",
        Weekday::Saturday => "Sat",
        Weekday::Sunday => "Sun",
    }
    .into()
}

/* ---------- the governor ---------- */

/// A start that must wait: on a window's share or on a hit.
#[derive(Debug, Clone, PartialEq)]
pub struct Hold {
    /// "window" or "hit"
    pub hold: &'static str,
    pub until: Option<f64>,
    pub why: String,
}

impl Serialize for Hold {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut m = s.serialize_map(Some(3))?;
        m.serialize_entry("hold", self.hold)?;
        m.serialize_entry("until", &self.until.map(num))?;
        m.serialize_entry("why", &self.why)?;
        m.end()
    }
}

/// `Decision`: "go", or a hold.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Go,
    Hold(Hold),
}

fn window_hold(name: &str, w: &Window, now: f64, tz: &TimeZone) -> Decision {
    let percent = crate::js::round(w.used * 100.0);
    let reset = match w.resets_at {
        None => String::new(),
        Some(r) => format!(" (resets {})", reset_word(r, now, tz)),
    };
    Decision::Hold(Hold {
        hold: "window",
        until: w.resets_at,
        why: format!(
            "the {name} window is at {}%{reset}",
            crate::js::number_string(percent)
        ),
    })
}

/// `decide()` in a given backend clock.
pub fn decide_in(
    capacity: &Capacity,
    priority: &str,
    settings: &CapacitySettings,
    now: f64,
    tz: &TimeZone,
) -> Decision {
    if priority == "interactive" || capacity.source == CapacitySource::Unknown {
        return Decision::Go;
    }
    if let Some(hit) = capacity.hit.as_ref().filter(|h| hit_stands(Some(h), now)) {
        let name = match hit.window {
            CapacityWindow::FiveHour => "5-hour",
            CapacityWindow::Weekly => "weekly",
        };
        return Decision::Hold(Hold {
            hold: "hit",
            until: Some(hit.resets_at + HIT_GRACE),
            why: format!(
                "the {name} window is spent (resets {})",
                reset_word(hit.resets_at, now, tz)
            ),
        });
    }
    // an endpoint's window must be fresh; a run's or CLI's stands until its
    // reset, since a share only grows inside its window
    let usable = |w: &Option<Window>| match capacity.source {
        CapacitySource::Endpoint => w.clone().filter(|w| !stale(Some(w), now)),
        CapacitySource::Run => open(w, now),
        CapacitySource::Cli => open_cli(w, now),
        _ => w.clone(),
    };
    let five_hour = usable(&capacity.five_hour);
    let weekly = usable(&capacity.weekly);
    if priority == "normal" {
        return match five_hour {
            Some(w) if w.used >= settings.normal_hold => window_hold("5-hour", &w, now, tz),
            _ => Decision::Go,
        };
    }
    if let Some(w) = five_hour.filter(|w| w.used >= settings.low_hold) {
        return window_hold("5-hour", &w, now, tz);
    }
    if let Some(w) = weekly.filter(|w| w.used >= settings.weekly_low_hold) {
        return window_hold("weekly", &w, now, tz);
    }
    Decision::Go
}

/// `decide()`: whether a start at this priority may go on this reading.
pub fn decide(
    capacity: &Capacity,
    priority: &str,
    settings: &CapacitySettings,
    now: f64,
) -> Decision {
    decide_in(capacity, priority, settings, now, &TimeZone::system())
}

/* ---------- plan 2: priorities, holds and the CLI's own reset ---------- */

/// `parsePriority()`: a priority from the wire, None for anything else (a
/// value that is not a string reads None at its caller).
pub fn parse_priority(value: &str) -> Option<&'static str> {
    match value {
        "interactive" => Some("interactive"),
        "normal" => Some("normal"),
        "low" => Some("low"),
        _ => None,
    }
}

/// `laterPriority()`: the priority a flow's later steps start at and a
/// limited run's retry waits on: interactive becomes normal.
pub fn later_priority(priority: &str) -> &'static str {
    match priority {
        "interactive" | "normal" => "normal",
        _ => "low",
    }
}

/// `holdWords()`: what a held start says where it waits.
pub fn hold_words(hold: &Hold) -> String {
    format!("waiting for capacity: {}", hold.why)
}

/// `isCapacityWords()`: whether a reason is a capacity hold's or a limited
/// end's words.
pub fn is_capacity_words(text: Option<&str>) -> bool {
    text.is_some_and(|t| t.starts_with("waiting for capacity"))
}

/// A run's limited mark: the text, when, and the reset and window the
/// CLI's `rate_limit_event` gave when the run heard one.
#[derive(Debug, Clone, PartialEq)]
pub struct Limited {
    pub at: f64,
    pub text: String,
    pub resets_at: Option<f64>,
    pub window: Option<CapacityWindow>,
}

impl Limited {
    /// A run's `limited` field as JSON, None for one that is not a mark.
    pub fn from_value(v: &Value) -> Option<Limited> {
        Some(Limited {
            at: v.get("at")?.as_f64()?,
            text: v.get("text")?.as_str()?.to_string(),
            resets_at: v.get("resetsAt").and_then(Value::as_f64),
            window: v
                .get("window")
                .and_then(Value::as_str)
                .and_then(CapacityWindow::parse),
        })
    }
}

/// `hitOfLimited()` in a given backend clock.
pub fn hit_of_limited_in(limited: &Limited, tz: &TimeZone) -> Option<CapacityHit> {
    let mut hit = limit_hit_in(&limited.text, limited.at, tz)?;
    if let Some(r) = limited.resets_at.filter(|r| *r > limited.at) {
        hit.resets_at = r;
    }
    if let Some(w) = limited.window {
        hit.window = w;
    }
    Some(hit)
}

/// `hitOfLimited()`: a run's limited mark as a hit, the text read as
/// `limit_hit` reads it with the CLI's exact reset and window when the run
/// heard them. None when the text is not a limit.
pub fn hit_of_limited(limited: &Limited) -> Option<CapacityHit> {
    hit_of_limited_in(limited, &TimeZone::system())
}

/// `limitedWords()` in a given backend clock.
pub fn limited_words_in(limited: Option<&Limited>, now: f64, tz: &TimeZone) -> String {
    match limited.and_then(|l| hit_of_limited_in(l, tz)) {
        Some(hit) => format!(
            "waiting for capacity (resets {})",
            reset_word(hit.resets_at, now, tz)
        ),
        None => "waiting for capacity".into(),
    }
}

/// `limitedWords()`: what a limited end leaves where its work waits,
/// "waiting for capacity (resets 15:00)".
pub fn limited_words(limited: Option<&Limited>, now: f64) -> String {
    limited_words_in(limited, now, &TimeZone::system())
}

/// `CapacityHeldError`: a start the governor held, which a route answers
/// 409 with `until`.
#[derive(Debug, Clone, PartialEq)]
pub struct CapacityHeld {
    pub hold: Hold,
}

impl CapacityHeld {
    pub fn name(&self) -> &'static str {
        CAPACITY_HELD_ERROR
    }

    pub fn until(&self) -> Option<f64> {
        self.hold.until
    }
}

impl std::fmt::Display for CapacityHeld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&hold_words(&self.hold))
    }
}

impl std::error::Error for CapacityHeld {}

/// The CLI's `rate_limit_event` read (`RateLimitInfo`).
#[derive(Debug, Clone, PartialEq)]
pub struct RateLimitInfo {
    pub status: String,
    pub resets_at: Option<f64>,
    pub window: Option<CapacityWindow>,
    /// the windows the event counted, when it counted any
    pub windows: Option<Heard>,
}

/// `heardWindow()`: one counted window, a share of 0 or more and a reset
/// in unix seconds.
fn heard_window(used: Option<&Value>, seconds: Option<&Value>) -> Option<HeardWindow> {
    let used = finite(used).filter(|u| *u >= 0.0)?;
    let seconds = finite(seconds).filter(|s| *s > 0.0)?;
    let resets_at = seconds * 1000.0;
    valid_date(resets_at).then_some(HeardWindow { used, resets_at })
}

fn heard_of(five_hour: Option<HeardWindow>, weekly: Option<HeardWindow>) -> Option<Heard> {
    (five_hour.is_some() || weekly.is_some()).then_some(Heard { five_hour, weekly })
}

/// `readRateLimit()`: the CLI's `rate_limit_event` in stream-json, None
/// for any other line or a shape it does not know.
pub fn read_rate_limit(message: &Value) -> Option<RateLimitInfo> {
    if message.get("type").and_then(Value::as_str) != Some("rate_limit_event") {
        return None;
    }
    let info = message.get("rate_limit_info")?.as_object()?;
    let status = info.get("status")?.as_str()?.to_string();
    let seconds = info.get("resetsAt");
    let ms = finite(seconds).filter(|s| *s > 0.0).map(|s| s * 1000.0);
    let kind = info.get("rateLimitType").and_then(Value::as_str);
    let window = match kind {
        Some("five_hour") => Some(CapacityWindow::FiveHour),
        Some(k) if k.starts_with("seven_day") => Some(CapacityWindow::Weekly),
        _ => None,
    };
    let unified = info.get("unifiedWindows");
    let counted = |name: &str| -> Option<HeardWindow> {
        if let Some(u) = unified.filter(|u| u.is_object()) {
            let each = u.get(name)?.as_object()?;
            return heard_window(each.get("utilization"), each.get("resetsAt"));
        }
        // the plan's own window only: a model's weekly window is not the week's
        if kind == Some(name) {
            heard_window(info.get("utilization"), seconds)
        } else {
            None
        }
    };
    Some(RateLimitInfo {
        status,
        resets_at: ms.filter(|m| valid_date(*m)),
        window,
        windows: heard_of(counted("five_hour"), counted("seven_day")),
    })
}

/// `readCodexLimits()`: Codex's `account/rateLimits/updated`, a window
/// known by its length (300 minutes, 10080 for the week). None when it
/// names neither.
pub fn read_codex_limits(params: &Value) -> Option<Heard> {
    let limits = params.get("rateLimits")?.as_object()?;
    let counted = |minutes: f64| -> Option<HeardWindow> {
        for slot in [limits.get("primary"), limits.get("secondary")] {
            let Some(slot) = slot.and_then(Value::as_object) else {
                continue;
            };
            if slot.get("windowDurationMins").and_then(Value::as_f64) != Some(minutes) {
                continue;
            }
            let share = finite(slot.get("usedPercent")).map(|p| json!(p / 100.0));
            return heard_window(share.as_ref(), slot.get("resetsAt"));
        }
        None
    };
    heard_of(counted(300.0), counted(10_080.0))
}

/// `readAntigravityUsage()`: `agy -p /usage --output-format json`, the
/// tightest bucket per window across its model groups, ties broken by an
/// active reset. None when the output is an error or names no bucket.
pub fn read_antigravity_usage(json: &Value, now: f64) -> Option<Windows> {
    let o = json.as_object()?;
    if let Some(status) = o.get("status").and_then(Value::as_str)
        && status != "SUCCESS"
    {
        return None;
    }
    let cmd = o.get("command")?.as_object()?;
    if cmd.get("name").and_then(Value::as_str) != Some("usage") {
        return None;
    }
    let groups = cmd.get("data")?.as_object()?.get("groups")?.as_array()?;
    let mut five_hour: Option<Window> = None;
    let mut weekly: Option<Window> = None;
    let pick = |current: Option<Window>, next: Window| -> Window {
        let Some(current) = current else {
            return next;
        };
        if next.used != current.used {
            return if next.used > current.used {
                next
            } else {
                current
            };
        }
        match (current.resets_at, next.resets_at) {
            (None, Some(_)) => next,
            (Some(c), Some(n)) if n < c => next,
            _ => current,
        }
    };
    for group in groups {
        let Some(buckets) = group.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        for bucket in buckets.iter().filter(|b| b.is_object()) {
            let kind = match bucket.get("window").and_then(Value::as_str) {
                Some("5h" | "five_hour") => CapacityWindow::FiveHour,
                Some("weekly" | "seven_day") => CapacityWindow::Weekly,
                _ => continue,
            };
            let Some(remaining) = finite(bucket.get("remaining_fraction")).filter(|r| *r <= 1.0)
            else {
                continue;
            };
            let used = (1.0 - remaining).max(0.0);
            // agy reports 1970-01-01T00:00:00Z (0) for an unused window
            let resets_at = reset_timestamp(bucket.get("reset_time")).filter(|r| *r > 0.0);
            let w = Window {
                used,
                resets_at,
                read_at: now,
            };
            match kind {
                CapacityWindow::FiveHour => five_hour = Some(pick(five_hour, w)),
                CapacityWindow::Weekly => weekly = Some(pick(weekly, w)),
            }
        }
    }
    (five_hour.is_some() || weekly.is_some()).then_some((five_hour, weekly))
}

/// `readClaudeStatusLimits()`: Claude Code's statusLine `rate_limits`
/// cache, flat or under `rate_limits`, each window's share in percent (or
/// `utilization`) and its reset; expired windows dropped, None when none
/// remain.
pub fn read_claude_status_limits(json: &Value, now: f64, fallback_at: f64) -> Option<Windows> {
    let o = json.as_object()?;
    let read_at = match finite(o.get("at")).filter(|a| *a > 0.0) {
        Some(a) if a < 1e12 => a * 1000.0,
        Some(a) => a,
        None => fallback_at,
    };
    let root = o
        .get("rate_limits")
        .filter(|r| r.is_object())
        .unwrap_or(json);
    let parse = |value: Option<&Value>| -> Option<Window> {
        let v = value?.as_object()?;
        let pct = finite(v.get("used_percentage")).filter(|p| *p >= 0.0);
        let util = finite(v.get("utilization")).filter(|u| *u >= 0.0);
        let used = match (pct, util) {
            (Some(p), _) => p / 100.0,
            (None, Some(u)) if u > 1.0 => u / 100.0,
            (None, Some(u)) => u,
            _ => return None,
        };
        let reset = match v.get("resets_at") {
            None | Some(Value::Null) => v.get("resetsAt"),
            r => r,
        };
        let resets_at = reset_timestamp(reset).filter(|r| *r > now)?;
        Some(Window {
            used,
            resets_at: Some(resets_at),
            read_at,
        })
    };
    let five_hour = parse(root.get("five_hour"));
    let weekly = parse(root.get("seven_day"));
    (five_hour.is_some() || weekly.is_some()).then_some((five_hour, weekly))
}

/// `patchCapacity()`: the settings a patch from the costs block leaves, or
/// what is wrong with it. A field the patch leaves out stays.
pub fn patch_capacity(
    current: &CapacitySettings,
    patch: &Value,
) -> Result<CapacitySettings, String> {
    let Some(p) = patch.as_object() else {
        return Err("the settings must be an object".into());
    };
    let mut next = *current;
    for key in ["lowHold", "normalHold", "weeklyLowHold"] {
        let Some(v) = p.get(key) else {
            continue;
        };
        let Some(n) = finite(Some(v)).filter(|n| *n > 0.0 && *n <= 1.0) else {
            return Err(format!("{key} must be above 0 and at most 1"));
        };
        match key {
            "lowHold" => next.low_hold = n,
            "normalHold" => next.normal_hold = n,
            _ => next.weekly_low_hold = n,
        }
    }
    if let Some(v) = p.get("observedFiveHourUsd") {
        if v.is_null() {
            next.observed_five_hour_usd = None;
        } else {
            let Some(n) = finite(Some(v)).filter(|n| *n > 0.0) else {
                return Err("observedFiveHourUsd must be a dollar figure above 0, or null".into());
            };
            next.observed_five_hour_usd = Some(n);
        }
    }
    Ok(next)
}

/// A hit as `capacity.json` keeps one, checked as `isCapacityHit` checks
/// it, with the object kept as it is.
pub fn kept_hit(value: &Value) -> Option<CapacityHit> {
    let o = value.as_object()?;
    let window = CapacityWindow::parse(o.get("window")?.as_str()?)?;
    let at = finite(o.get("at")).filter(|a| valid_date(*a))?;
    let resets_at = finite(o.get("resetsAt")).filter(|r| valid_date(*r))?;
    let text = o.get("text")?.as_str()?.to_string();
    Some(CapacityHit {
        window,
        at,
        resets_at,
        text,
        raw: Some(value.clone()),
    })
}

/// `keptWindow()`: a window as `capacity.json` keeps a run's or CLI's
/// count, None for anything else.
pub fn kept_window(value: Option<&Value>, allow_null_reset: bool) -> Option<Window> {
    let o = value?.as_object()?;
    let used = finite(o.get("used")).filter(|u| *u >= 0.0)?;
    let read_at = finite(o.get("readAt"))?;
    let reset = o.get("resetsAt");
    if reset.is_some_and(Value::is_null) {
        return allow_null_reset.then_some(Window {
            used,
            resets_at: None,
            read_at,
        });
    }
    Some(Window {
        used,
        resets_at: Some(finite(reset)?),
        read_at,
    })
}

/// `{ capacity, held, settings }`, the info the route and the event carry.
pub fn info_value(capacity: &[Capacity], held: &[Value], settings: &CapacitySettings) -> Value {
    let mut m = Map::new();
    m.insert(
        "capacity".into(),
        serde_json::to_value(capacity).unwrap_or(Value::Null),
    );
    m.insert("held".into(), Value::Array(held.to_vec()));
    m.insert(
        "settings".into(),
        serde_json::to_value(settings).unwrap_or(Value::Null),
    );
    Value::Object(m)
}

#[cfg(test)]
mod tests;
