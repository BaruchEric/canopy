//! What a run reads of the plan's usage limit (`src/core/capacity.ts`):
//! whether a harness's words are the limit, and Claude Code's
//! `rate_limit_event` as the refusal's reset and the windows it counted.
//! The capacity hub, its readers and the governor are not here.

use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::sync::LazyLock;

static HIT_LIMIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bhit your (?:[\w-]+ )?limit\b").unwrap());
static USAGE_LIMIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\busage limit\b").unwrap());

/// `isLimitText`: whether a harness's words are the plan's usage limit.
pub fn is_limit_text(text: &str) -> bool {
    HIT_LIMIT.is_match(text) || USAGE_LIMIT.is_match(text)
}

/// `HeardWindow`: one counted window, the share spent (it may pass 1) and
/// its reset in unix ms.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HeardWindow {
    pub used: f64,
    pub resets_at: f64,
}

/// `Heard`: the windows one event named.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Heard {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub five_hour: Option<HeardWindow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weekly: Option<HeardWindow>,
}

/// `RateLimitInfo`: Claude Code's word on the plan's window.
#[derive(Debug, Clone, PartialEq)]
pub struct RateLimitInfo {
    pub status: String,
    /// unix ms
    pub resets_at: Option<f64>,
    /// `"fiveHour" | "weekly"`
    pub window: Option<String>,
    pub windows: Option<Heard>,
}

/// the latest a JavaScript Date holds, in ms
const DATE_MAX: f64 = 8.64e15;

fn finite(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64).filter(|n| n.is_finite())
}

/// `heardWindow`: a share of 0 or more and a reset in unix seconds.
fn heard_window(used: Option<&Value>, seconds: Option<&Value>) -> Option<HeardWindow> {
    let used = finite(used).filter(|u| *u >= 0.0)?;
    let seconds = finite(seconds).filter(|s| *s > 0.0)?;
    let resets_at = seconds * 1000.0;
    (resets_at.abs() <= DATE_MAX).then_some(HeardWindow { used, resets_at })
}

/// `readRateLimit`: a `rate_limit_event` as its status, the refusal's
/// reset and window, and the windows it counted; None for any other
/// message.
pub fn read_rate_limit(message: &Value) -> Option<RateLimitInfo> {
    let m = message.as_object()?;
    if m.get("type").and_then(Value::as_str) != Some("rate_limit_event") {
        return None;
    }
    let info = m.get("rate_limit_info")?.as_object()?;
    let status = info.get("status")?.as_str()?.to_string();
    let seconds = info.get("resetsAt");
    let ms = finite(seconds).filter(|s| *s > 0.0).map(|s| s * 1000.0);
    let kind = info.get("rateLimitType").and_then(Value::as_str);
    let window = match kind {
        Some("five_hour") => Some("fiveHour".to_string()),
        Some(k) if k.starts_with("seven_day") => Some("weekly".to_string()),
        _ => None,
    };
    let unified = info.get("unifiedWindows");
    let counted = |name: &str| -> Option<HeardWindow> {
        if let Some(u) = unified.and_then(Value::as_object) {
            let each = u.get(name)?.as_object()?;
            return heard_window(each.get("utilization"), each.get("resetsAt"));
        }
        // the plan's own window only: a model's weekly window is not the week's
        (kind == Some(name))
            .then(|| heard_window(info.get("utilization"), seconds))
            .flatten()
    };
    let five_hour = counted("five_hour");
    let weekly = counted("seven_day");
    let windows = (five_hour.is_some() || weekly.is_some()).then_some(Heard { five_hour, weekly });
    Some(RateLimitInfo {
        status,
        resets_at: ms.filter(|ms| ms.abs() <= DATE_MAX),
        window,
        windows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_limit_is_told_by_its_words() {
        assert!(is_limit_text("You've hit your limit · resets 3pm"));
        assert!(is_limit_text("you hit your 5-hour limit"));
        assert!(is_limit_text("Claude usage limit reached"));
        assert!(!is_limit_text("a limit on turns"));
    }

    #[test]
    fn a_refusal_names_its_reset_and_window_and_the_windows_it_counted() {
        let r = read_rate_limit(&json!({
            "type": "rate_limit_event",
            "rate_limit_info": {"status": "rejected", "resetsAt": 1793026800, "rateLimitType": "five_hour", "utilization": 1.02}
        }))
        .unwrap();
        assert_eq!(r.status, "rejected");
        assert_eq!(r.resets_at, Some(1793026800000.0));
        assert_eq!(r.window.as_deref(), Some("fiveHour"));
        assert_eq!(
            r.windows.unwrap().five_hour,
            Some(HeardWindow {
                used: 1.02,
                resets_at: 1793026800000.0
            })
        );
        assert!(read_rate_limit(&json!({"type": "result"})).is_none());
    }

    /// 2026-10-26 15:00 and 2026-10-29 15:00 UTC, in ms
    const AT_3PM: f64 = 1_793_026_800_000.0;
    const THU_3PM: f64 = 1_793_286_000_000.0;

    fn info(status: &str, resets_at: Option<f64>, window: Option<&str>) -> RateLimitInfo {
        RateLimitInfo {
            status: status.into(),
            resets_at,
            window: window.map(String::from),
            windows: None,
        }
    }

    fn event(info: Value) -> Value {
        json!({"type": "rate_limit_event", "rate_limit_info": info})
    }

    fn five(used: f64, resets_at: f64) -> Option<Heard> {
        Some(Heard {
            five_hour: Some(HeardWindow { used, resets_at }),
            weekly: None,
        })
    }

    fn week(used: f64, resets_at: f64) -> Option<Heard> {
        Some(Heard {
            five_hour: None,
            weekly: Some(HeardWindow { used, resets_at }),
        })
    }

    /// The isLimitText half of "the texts the probes expect are limits; a
    /// rate limit and a summary are not" and of the observed CLI wording.
    #[test]
    fn the_texts_the_probes_expect_are_limits_a_rate_limit_and_a_summary_are_not() {
        for t in [
            "You've hit your limit · resets 3pm",
            "Claude AI usage limit reached|1793026800",
            "usage limit reached\ntry later",
            "You've hit your weekly limit · resets Thu 3pm",
            "You've hit your limit",
            "You've hit your 5-hour limit · resets 1:40pm (UTC) · progress saved",
        ] {
            assert!(is_limit_text(t), "{t}");
        }
        for t in [
            "",
            "rate limit exceeded, retrying",
            "I checked the rate limit handling",
            "stopped after 3 turns without finishing",
            "You've hit your monthly spend limit.",
        ] {
            assert!(!is_limit_text(t), "{t}");
        }
    }

    #[test]
    fn read_rate_limit_reads_the_clis_rate_limit_event_and_nothing_else() {
        assert_eq!(
            read_rate_limit(&event(
                json!({"status": "rejected", "resetsAt": AT_3PM / 1000.0, "rateLimitType": "five_hour"})
            )),
            Some(info("rejected", Some(AT_3PM), Some("fiveHour")))
        );
        assert_eq!(
            read_rate_limit(&event(
                json!({"status": "allowed", "rateLimitType": "seven_day_opus"})
            )),
            Some(info("allowed", None, Some("weekly")))
        );
        assert_eq!(read_rate_limit(&event(json!({"resetsAt": 5}))), None);
        assert_eq!(read_rate_limit(&json!({"type": "result"})), None);
        assert_eq!(read_rate_limit(&json!("nope")), None);
    }

    #[test]
    fn read_rate_limit_reads_each_window_the_event_names_one_it_cannot_read_is_left_out() {
        let ev = event(json!({
            "status": "allowed", "resetsAt": THU_3PM / 1000.0, "rateLimitType": "seven_day",
            "overageStatus": "rejected", "isUsingOverage": false,
            "unifiedWindows": {
                "seven_day": {"utilization": 0.56, "resetsAt": THU_3PM / 1000.0, "status": "allowed"},
                "seven_day_overage_included": {"utilization": 0.37, "resetsAt": THU_3PM / 1000.0, "status": "allowed"}
            }
        }));
        assert_eq!(
            read_rate_limit(&ev),
            Some(RateLimitInfo {
                windows: week(0.56, THU_3PM),
                ..info("allowed", Some(THU_3PM), Some("weekly"))
            })
        );
        let both = event(json!({"status": "allowed_warning", "unifiedWindows": {
            "five_hour": {"utilization": 0.82, "resetsAt": AT_3PM / 1000.0},
            "seven_day": {"utilization": "lots", "resetsAt": THU_3PM / 1000.0}
        }}));
        assert_eq!(read_rate_limit(&both).unwrap().windows, five(0.82, AT_3PM));
        let over = event(
            json!({"status": "rejected", "unifiedWindows": {"five_hour": {"utilization": 1.04, "resetsAt": AT_3PM / 1000.0}}}),
        );
        assert_eq!(read_rate_limit(&over).unwrap().windows, five(1.04, AT_3PM));
        assert_eq!(
            read_rate_limit(&event(
                json!({"status": "allowed", "unifiedWindows": {"five_hour": {"utilization": 0.1}}})
            )),
            Some(info("allowed", None, None))
        );
    }

    #[test]
    fn a_cli_that_names_only_the_limiting_window_gives_that_one_a_models_own_week_is_not_the_plans()
    {
        let w = |v: Value| read_rate_limit(&event(v)).unwrap().windows;
        assert_eq!(
            w(
                json!({"status": "allowed_warning", "resetsAt": AT_3PM / 1000.0, "rateLimitType": "five_hour", "utilization": 0.91})
            ),
            five(0.91, AT_3PM)
        );
        assert_eq!(
            w(
                json!({"status": "allowed", "resetsAt": THU_3PM / 1000.0, "rateLimitType": "seven_day", "utilization": 0.4})
            ),
            week(0.4, THU_3PM)
        );
        assert_eq!(
            w(
                json!({"status": "allowed", "resetsAt": THU_3PM / 1000.0, "rateLimitType": "seven_day_opus", "utilization": 0.4})
            ),
            None
        );
        assert_eq!(
            w(
                json!({"status": "allowed", "resetsAt": AT_3PM / 1000.0, "rateLimitType": "five_hour"})
            ),
            None
        );
    }
}
