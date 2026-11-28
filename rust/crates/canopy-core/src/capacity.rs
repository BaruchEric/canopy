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
static USAGE_LIMIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\busage limit\b").unwrap());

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
}
