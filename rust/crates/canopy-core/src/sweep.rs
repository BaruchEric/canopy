//! Closing what sits idle (FR-018, `src/core/sweep.ts`). The kinds, whether
//! the sweep may close an item, and its settings as the config stores them
//! (`DEFAULT_SWEEP`, `normalizeSweep`) are here; the planner and
//! `patchSweep` stay in the TypeScript.

use crate::cron::is_cron;
use crate::js::truthy_at;
use serde_json::{Map, Value, json};

/// `SWEEP_KINDS` in `core/types.ts`, in the order the sheet lists them.
pub const SWEEP_KINDS: &[&str] = &["shell", "chat", "run", "transcript", "pr", "outside"];

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;

/// `RUNS_KEEP`: how long a transcript is kept by default, in ms.
pub const RUNS_KEEP: i64 = 30 * DAY;

/// `SWEEP_COMMENT_PREFIX`: the lead of a sweep close comment on a PR.
pub const SWEEP_COMMENT_PREFIX: &str = "Closed by canopy's sweep after";

/// `mayClose()`: closable, and not one only a tick in the sheet closes.
pub fn may_close(item: &Value) -> bool {
    truthy_at(item, "closable") && !truthy_at(item, "handOnly")
}

/// `DEFAULT_SWEEP`, a fresh copy each call, keys in the TypeScript's order.
pub fn default_sweep() -> Value {
    json!({
        "on": false,
        "cron": "0 4 * * *",
        "spans": {
            "shell": 24 * HOUR, "chat": 12 * HOUR, "run": 3 * DAY,
            "transcript": RUNS_KEEP, "pr": 14 * DAY, "outside": 24 * HOUR
        },
        "auto": ["shell", "chat", "run", "transcript"],
        "prs": false
    })
}

/// `normalizeSweep()`: the stored settings field by field; anything that
/// does not read falls back to its default rather than failing the config.
/// A stored cron that does not read turns the schedule off.
pub fn normalize_sweep(raw: Option<&Value>) -> Value {
    let mut out = default_sweep();
    let Some(r) = raw.and_then(Value::as_object) else {
        return out;
    };
    out["on"] = json!(r.get("on") == Some(&Value::Bool(true)));
    if let Some(cron) = r.get("cron") {
        if is_cron(cron) {
            out["cron"] = cron.clone();
        } else {
            out["on"] = json!(false);
        }
    }
    let spans: Option<&Map<String, Value>> = r.get("spans").and_then(Value::as_object);
    if let Some(spans) = spans {
        for k in SWEEP_KINDS {
            if let Some(v) = spans
                .get(*k)
                .filter(|v| v.as_f64().is_some_and(|n| n.is_finite() && n > 0.0))
            {
                out["spans"][*k] = v.clone();
            }
        }
    }
    if let Some(auto) = r.get("auto").and_then(Value::as_array) {
        let mut kinds: Vec<Value> = SWEEP_KINDS
            .iter()
            .filter(|k| auto.iter().any(|a| a.as_str() == Some(**k)))
            .map(|k| json!(k))
            .collect();
        let transcript_given = spans.is_some_and(|s| s.contains_key("transcript"));
        if !transcript_given && !kinds.iter().any(|k| k == "transcript") {
            kinds.push(json!("transcript"));
        }
        out["auto"] = Value::Array(kinds);
    }
    out["prs"] = json!(r.get("prs") == Some(&Value::Bool(true)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hand_only_item_is_never_closed_unticked() {
        assert!(may_close(&json!({"closable": true})));
        assert!(!may_close(&json!({"closable": true, "handOnly": true})));
        assert!(!may_close(&json!({"closable": false})));
    }

    #[test]
    fn normalize_sweep_drops_a_negative_span_and_an_unknown_auto_kind_to_defaults() {
        let s = normalize_sweep(Some(
            &json!({ "spans": { "shell": -1 }, "auto": ["shell", "nope"] }),
        ));
        assert_eq!(s["spans"]["shell"], json!(24 * HOUR));
        assert_eq!(s["auto"], json!(["shell", "transcript"]));
    }

    #[test]
    fn normalize_sweep_keeps_a_short_span_a_config_was_given_by_hand() {
        let s = normalize_sweep(Some(&json!({ "spans": { "shell": 1_000 } })));
        assert_eq!(s["spans"]["shell"], json!(1_000));
    }

    #[test]
    fn normalize_sweep_turns_the_schedule_off_for_a_cron_that_does_not_read() {
        let s = normalize_sweep(Some(&json!({ "on": true, "cron": "nope" })));
        assert_eq!((&s["on"], &s["cron"]), (&json!(false), &json!("0 4 * * *")));
        let s = normalize_sweep(Some(&json!({ "on": true, "cron": "0 5 * * *" })));
        assert_eq!((&s["on"], &s["cron"]), (&json!(true), &json!("0 5 * * *")));
    }

    #[test]
    fn the_defaults_come_back_whole_and_in_order() {
        let d = default_sweep();
        let keys: Vec<&String> = d.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["on", "cron", "spans", "auto", "prs"]);
        assert_eq!(normalize_sweep(None), default_sweep());
        assert_eq!(normalize_sweep(Some(&default_sweep())), default_sweep());
        let given = json!({ "spans": { "transcript": 5 }, "auto": [] });
        assert_eq!(normalize_sweep(Some(&given))["auto"], json!([]));
    }
}
