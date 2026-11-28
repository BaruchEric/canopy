//! The triggers' daily line (FR-035, `src/core/digest.ts`): once a day the
//! lock holder's trigger hub writes one line for the inbox's foot, "3
//! issues need you: #123 approval, #130 rebase, ENG-4 question; 2 merged
//! yesterday", and DMs it to the ranger when the ranger is on. Pure: events
//! are the JSON records the hub keeps.
//!
//! The local day is the zone `TZ` names, else the system's; the `_in`
//! forms take the zone, for the tests.

use crate::js::{num_at, str_at};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde_json::Value;

/// `DIGEST_CRON`: when the line is written, the sweep's default hour
pub const DIGEST_CRON: &str = "0 4 * * *";
/// `DIGEST_LIST`: the issues the line names before it says how many more
pub const DIGEST_LIST: usize = 6;
/// `DIGEST_SHOWN`: how long the inbox shows a line
pub const DIGEST_SHOWN: f64 = 24.0 * 3_600_000.0;

/// `needWord()`: what an event waits on Eric for, in a word or two, or None
/// when it waits on no one: the same events the triggers page puts under
/// Needs you.
pub fn need_word(e: &Value) -> Option<&'static str> {
    let status = str_at(e, "status").unwrap_or("");
    if status == "stalled" {
        return Some("stalled");
    }
    if let Some(n) = e.get("needsYou").filter(|v| !v.is_null()) {
        let n = n.as_str().unwrap_or("");
        if n.starts_with("it touches files that need your approval") {
            return Some("approval");
        }
        // before the rebase words, which this sentence also holds
        if n.starts_with("the branch has a commit canopy did not push") {
            return Some("pushed by hand");
        }
        if n.starts_with("a review comment") {
            return Some("comment");
        }
        if n.contains("rebase") || n.contains("branch moved") {
            return Some("rebase");
        }
        if n.starts_with("auto-fix gave up") {
            return Some("gave up");
        }
        return Some("needs you");
    }
    match status {
        "waiting" => Some("question"),
        "stopped" => Some("stopped"),
        "failed" => Some("failed"),
        "ready" if str_at(e, "land") == Some("queue") => Some("not landed"),
        "ready" => Some("no PR"),
        "closed" => Some("PR closed"),
        _ => None,
    }
}

/// `yesterday()`: the local calendar day before `now`'s, as [from, to) in
/// unix ms.
pub fn yesterday(now: f64) -> (f64, f64) {
    yesterday_in(now, &TimeZone::system())
}

pub fn yesterday_in(now: f64, tz: &TimeZone) -> (f64, f64) {
    let ms = |z: &jiff::ZonedDateTime| z.timestamp().as_millisecond() as f64;
    let Ok(t) = Timestamp::from_millisecond(now.floor() as i64) else {
        return (f64::NAN, f64::NAN);
    };
    let date = t.to_zoned_datetime(tz.clone()).date();
    let at = |d: jiff::civil::Date| {
        d.at(0, 0, 0, 0)
            .to_zoned_datetime(tz.clone())
            .map_or(f64::NAN, |z| ms(&z))
    };
    let before = date.yesterday().map_or(f64::NAN, at);
    (before, at(date))
}

/// the events that need Eric, with the word for each, newest first
fn needing(events: &[Value]) -> Vec<(&Value, &'static str)> {
    let mut out: Vec<(&Value, &'static str)> = events
        .iter()
        .filter_map(|e| need_word(e).map(|w| (e, w)))
        .collect();
    let last = |e: &Value| num_at(e, "lastAt").unwrap_or(f64::NAN);
    out.sort_by(|a, b| crate::js::sort_order(last(b.0) - last(a.0)));
    out
}

/// `digestIds()`: the ids of the events the day's line counts as needing
/// Eric, in its order.
pub fn digest_ids(events: &[Value]) -> Vec<String> {
    needing(events)
        .into_iter()
        .map(|(e, _)| str_at(e, "id").unwrap_or("").to_string())
        .collect()
}

/// `digestLine()` in the zone `TZ` names, else the system's.
pub fn digest_line(events: &[Value], now: f64) -> Option<String> {
    digest_line_in(events, now, &TimeZone::system())
}

/// `digestLine()`: the day's line over every event kept, or None when
/// nothing needs Eric and nothing merged yesterday.
pub fn digest_line_in(events: &[Value], now: f64, tz: &TimeZone) -> Option<String> {
    let needs = needing(events);
    let (from, to) = yesterday_in(now, tz);
    let merged = events
        .iter()
        .filter(|e| {
            str_at(e, "status") == Some("merged")
                && num_at(e, "endedAt").is_some_and(|t| t >= from && t < to)
        })
        .count();
    if needs.is_empty() && merged == 0 {
        return None;
    }
    let named: Vec<String> = needs
        .iter()
        .take(DIGEST_LIST)
        .map(|(e, word)| {
            let id = e
                .get("short")
                .filter(|v| !v.is_null())
                .or_else(|| e.get("key"));
            format!("{} {word}", crate::js::template(id))
        })
        .collect();
    let more = if needs.len() > DIGEST_LIST {
        format!(" and {} more", needs.len() - DIGEST_LIST)
    } else {
        String::new()
    };
    let head = if needs.is_empty() {
        "nothing needs you".to_string()
    } else {
        let issues = if needs.len() == 1 {
            "issue needs"
        } else {
            "issues need"
        };
        format!("{} {issues} you: {}{more}", needs.len(), named.join(", "))
    };
    let merged = if merged == 0 {
        "none".to_string()
    } else {
        merged.to_string()
    };
    Some(format!("{head}; {merged} merged yesterday"))
}

/// `rangerDigest()`: the DM the ranger gets with the day's line.
pub fn ranger_digest(text: &str) -> String {
    format!("[digest] canopy's daily line on trigger issues: {text}")
}

/// `digestShown()`: whether the inbox still shows a line, under a day old.
pub fn digest_shown(at: f64, now: f64) -> bool {
    now - at < DIGEST_SHOWN
}

/// `digestStands()`: whether a line still says something true: it counted
/// nothing waiting, or one of the events it counted still waits on Eric. A
/// line kept without ids stands.
pub fn digest_stands(ids: Option<&[String]>, events: &[Value]) -> bool {
    let Some(ids) = ids.filter(|ids| !ids.is_empty()) else {
        return true;
    };
    events.iter().any(|e| {
        str_at(e, "id").is_some_and(|id| ids.iter().any(|x| x == id)) && need_word(e).is_some()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// `Date.UTC(y, m, d, h, mi)`, months from 0
    fn utc(y: i16, m: i8, d: i8, h: i8, mi: i8) -> f64 {
        jiff::civil::date(y, m + 1, d)
            .at(h, mi, 0, 0)
            .to_zoned_datetime(TimeZone::UTC)
            .unwrap()
            .timestamp()
            .as_millisecond() as f64
    }

    fn nov2_0400() -> f64 {
        utc(2026, 10, 2, 4, 0)
    }

    struct Make(std::cell::Cell<u32>);

    impl Make {
        fn new() -> Make {
            Make(std::cell::Cell::new(0))
        }

        fn event(&self, over: Value) -> Value {
            let n = self.0.get() + 1;
            self.0.set(n);
            let mut e = json!({
                "id": format!("e{n}"), "rule": "shop", "source": "github", "key": n.to_string(),
                "short": format!("#{n}"), "title": "t", "note": "", "repoId": "web/shop",
                "workflow": "issue-fix", "status": "review", "count": 1, "firstAt": 1, "lastAt": n,
            });
            for (k, v) in over.as_object().unwrap() {
                if v.is_null() {
                    e.as_object_mut().unwrap().shift_remove(k);
                } else {
                    e[k] = v.clone();
                }
            }
            e
        }
    }

    fn line(events: &[Value]) -> Option<String> {
        digest_line_in(events, nov2_0400(), &TimeZone::UTC)
    }

    #[test]
    fn names_what_each_needs_you_sentence_and_state_waits_on() {
        let w = |v: Value| need_word(&v);
        assert_eq!(
            w(
                json!({ "status": "review", "needsYou": "it touches files that need your approval (infra/); merge it on GitHub yourself" })
            ),
            Some("approval")
        );
        assert_eq!(
            w(
                json!({ "status": "review", "needsYou": "auto-fix gave up: could not rebase onto main after 3 tries" })
            ),
            Some("rebase")
        );
        assert_eq!(
            w(
                json!({ "status": "review", "needsYou": "auto-fix gave up: the branch moved on GitHub since canopy pushed; rebase it yourself" })
            ),
            Some("rebase")
        );
        assert_eq!(
            w(
                json!({ "status": "review", "needsYou": "auto-fix gave up: test still failing after its fixes" })
            ),
            Some("gave up")
        );
        assert_eq!(
            w(
                json!({ "status": "review", "needsYou": "a review comment by ann, who has no write access, waits for you" })
            ),
            Some("comment")
        );
        assert_eq!(
            w(
                json!({ "status": "review", "needsYou": "the branch has a commit canopy did not push; from here you rebase, fix and merge it yourself" })
            ),
            Some("pushed by hand")
        );
        assert_eq!(
            w(json!({ "status": "stalled", "needsYou": "it went quiet twice" })),
            Some("stalled")
        );
        assert_eq!(w(json!({ "status": "waiting" })), Some("question"));
        assert_eq!(
            w(json!({ "status": "ready", "land": "queue" })),
            Some("not landed")
        );
        assert_eq!(w(json!({ "status": "ready" })), Some("no PR"));
        for status in [
            "queued", "working", "review", "merged", "no-fix", "ignored", "rebasing", "conflict",
        ] {
            assert_eq!(w(json!({ "status": status })), None, "{status}");
        }
    }

    #[test]
    fn the_newest_that_need_eric_first_and_what_merged_on_the_local_day_before() {
        let m = Make::new();
        let events = vec![
            m.event(json!({ "short": "#123", "needsYou": "it touches files that need your approval (infra/); merge it on GitHub yourself", "lastAt": 30 })),
            m.event(json!({ "short": "#130", "needsYou": "auto-fix gave up: could not rebase onto main after 3 tries", "lastAt": 20 })),
            m.event(json!({ "short": "ENG-4", "status": "waiting", "lastAt": 10 })),
            m.event(json!({ "status": "merged", "endedAt": utc(2026, 10, 1, 0, 0) })),
            m.event(json!({ "status": "merged", "endedAt": utc(2026, 10, 1, 23, 59) })),
            // today's and the day before yesterday's are not yesterday's
            m.event(json!({ "status": "merged", "endedAt": utc(2026, 10, 2, 1, 0) })),
            m.event(json!({ "status": "merged", "endedAt": utc(2026, 9, 31, 23, 59) })),
        ];
        assert_eq!(
            line(&events).as_deref(),
            Some(
                "3 issues need you: #123 approval, #130 rebase, ENG-4 question; 2 merged yesterday"
            )
        );
    }

    #[test]
    fn one_none_and_nothing_at_all() {
        let m = Make::new();
        assert_eq!(
            line(&[m.event(json!({ "short": "#9", "status": "stopped" }))]).as_deref(),
            Some("1 issue needs you: #9 stopped; none merged yesterday")
        );
        assert_eq!(
            line(&[m.event(json!({ "status": "merged", "endedAt": utc(2026, 10, 1, 12, 0) }))])
                .as_deref(),
            Some("nothing needs you; 1 merged yesterday")
        );
        assert_eq!(line(&[m.event(json!({ "status": "review" }))]), None);
        assert_eq!(line(&[]), None);
    }

    #[test]
    fn names_at_most_6_and_counts_the_rest() {
        let m = Make::new();
        let events: Vec<Value> = (0..DIGEST_LIST + 2)
            .map(|_| m.event(json!({ "status": "failed" })))
            .collect();
        let l = line(&events).unwrap_or_default();
        assert!(
            l.starts_with(&format!("{} issues need you: ", DIGEST_LIST + 2)),
            "{l}"
        );
        assert!(l.contains(" and 2 more; none merged yesterday"), "{l}");
        assert_eq!(l.split(", ").count(), DIGEST_LIST);
    }

    #[test]
    fn an_issue_with_no_short_id_goes_by_its_key() {
        let m = Make::new();
        assert_eq!(
            line(&[m.event(json!({ "short": null, "key": "4242", "status": "failed" }))])
                .as_deref(),
            Some("1 issue needs you: 4242 failed; none merged yesterday")
        );
    }

    #[test]
    fn the_hour_is_the_sweeps_the_day_is_local_the_dm_is_tagged_and_the_line_shows_a_day() {
        assert_eq!(DIGEST_CRON, "0 4 * * *");
        assert_eq!(
            yesterday_in(nov2_0400(), &TimeZone::UTC),
            (utc(2026, 10, 1, 0, 0), utc(2026, 10, 2, 0, 0))
        );
        assert_eq!(
            ranger_digest("x"),
            "[digest] canopy's daily line on trigger issues: x"
        );
        assert!(digest_shown(nov2_0400(), nov2_0400() + 23.0 * 3_600_000.0));
        assert!(!digest_shown(nov2_0400(), nov2_0400() + 24.0 * 3_600_000.0));
    }

    #[test]
    fn the_ids_are_the_events_the_line_counts_in_its_order() {
        let m = Make::new();
        let a = m.event(json!({ "id": "a", "status": "stopped", "lastAt": 1 }));
        let b = m.event(json!({ "id": "b", "status": "failed", "lastAt": 2 }));
        let c =
            m.event(json!({ "id": "c", "status": "merged", "endedAt": nov2_0400() - 3_600_000.0 }));
        assert_eq!(digest_ids(&[a, b, c.clone()]), vec!["b", "a"]);
        assert!(digest_ids(&[c]).is_empty());
    }

    #[test]
    fn a_line_stands_while_one_of_its_events_still_waits_and_always_when_it_counted_none() {
        let m = Make::new();
        let stopped = m.event(json!({ "id": "a", "status": "stopped" }));
        let ids = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(digest_stands(
            Some(&ids(&["a", "b"])),
            std::slice::from_ref(&stopped)
        ));
        // resumed, so working: it waits on no one
        let mut working = stopped.clone();
        working["status"] = json!("working");
        assert!(!digest_stands(Some(&ids(&["a"])), &[working]));
        // dismissed, so gone from the list
        assert!(!digest_stands(Some(&ids(&["a"])), &[]));
        // "nothing needs you; 2 merged yesterday" names nothing waiting
        assert!(digest_stands(Some(&[]), &[]));
        // a line kept before the ids were
        assert!(digest_stands(None, &[]));
    }
}
