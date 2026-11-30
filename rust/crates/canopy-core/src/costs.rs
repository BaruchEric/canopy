//! The cost ledger's pure words ('src/core/costs.ts'): price parsing,
//! estimates, cumulative run deltas and ledger-row parsing. Server ingestion
//! and the costsheet remain in their own modules.

use crate::harness::is_harness;
use crate::runtypes::{FlowStepName, Run, RunAgentSettings, RunTokens};
use crate::sweepstore::AGENT_EFFORTS;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// The services a cost row may name, in the TypeScript order.
pub const COST_SERVICES: [&str; 5] = ["claude", "codex", "antigravity", "voice", "speech"];

/// 'SERVICE_NAME[service]': a ledger service as the costs view names it.
pub fn service_name(service: &str) -> Option<&'static str> {
    match service {
        "claude" => Some("Claude Code"),
        "codex" => Some("Codex"),
        "antigravity" => Some("Antigravity"),
        "voice" => Some("Voice"),
        "speech" => Some("Dictation"),
        _ => None,
    }
}

fn is_service(value: &str) -> bool {
    COST_SERVICES.contains(&value)
}

/// One price: per minute for voice and clips, per million tokens for agents.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Price {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "crate::runtypes::jsnum::ser_opt"
    )]
    pub per_minute: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "crate::runtypes::jsnum::ser_opt"
    )]
    pub input_per_m: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "crate::runtypes::jsnum::ser_opt"
    )]
    pub cached_input_per_m: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "crate::runtypes::jsnum::ser_opt"
    )]
    pub output_per_m: Option<f64>,
}

/// 'prices.json': '<provider>/<model>' or '<provider>/*' to a price.
pub type PriceList = BTreeMap<String, Price>;

const PRICE_KEYS: [(&str, usize); 4] = [
    ("perMinute", 0),
    ("inputPerM", 1),
    ("cachedInputPerM", 2),
    ("outputPerM", 3),
];

fn finite(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| n.is_finite())
}

/// The list's well-formed entries; anything else is dropped.
pub fn parse_prices(value: &Value) -> PriceList {
    let Some(object) = value.as_object() else {
        return PriceList::new();
    };
    let mut out = PriceList::new();
    for (key, raw) in object {
        let Some(raw) = raw.as_object() else {
            continue;
        };
        if !key.contains('/') {
            continue;
        }
        let mut price = Price {
            per_minute: None,
            input_per_m: None,
            cached_input_per_m: None,
            output_per_m: None,
        };
        for (name, slot) in PRICE_KEYS {
            let Some(n) = finite(raw.get(name)).filter(|n| *n >= 0.0) else {
                continue;
            };
            match slot {
                0 => price.per_minute = Some(n),
                1 => price.input_per_m = Some(n),
                2 => price.cached_input_per_m = Some(n),
                3 => price.output_per_m = Some(n),
                _ => unreachable!(),
            }
        }
        if price.per_minute.is_some()
            || price.input_per_m.is_some()
            || price.cached_input_per_m.is_some()
            || price.output_per_m.is_some()
        {
            out.insert(key.clone(), price);
        }
    }
    out
}

/// A model's price wins over its provider wildcard.
pub fn price_of<'a>(list: &'a PriceList, provider: &str, model: Option<&str>) -> Option<&'a Price> {
    if let Some(model) = model {
        let key = format!("{provider}/{model}");
        if let Some(price) = list.get(&key) {
            return Some(price);
        }
    }
    list.get(&format!("{provider}/*"))
}

/// What the price list makes of a row's usage; None where the provider
/// reported dollars itself, or where the list has nothing that fits.
pub fn estimate(entry: &CostEntry, list: &PriceList) -> Option<f64> {
    if entry.usd.is_some() {
        return None;
    }
    let price = price_of(list, &entry.provider, entry.model.as_deref())?;
    let mut usd = 0.0;
    let mut priced = false;
    if let (Some(seconds), Some(per_minute)) = (entry.seconds, price.per_minute) {
        usd += (seconds / 60.0) * per_minute;
        priced = true;
    }
    if let Some(tokens) = entry.tokens
        && (price.input_per_m.is_some() || price.output_per_m.is_some())
    {
        let cached = if tokens.cached_input.is_nan() || tokens.input.is_nan() {
            f64::NAN
        } else {
            tokens.cached_input.min(tokens.input)
        };
        usd += ((tokens.input - cached) * price.input_per_m.unwrap_or(0.0)
            + cached
                * price
                    .cached_input_per_m
                    .or(price.input_per_m)
                    .unwrap_or(0.0)
            + tokens.output * price.output_per_m.unwrap_or(0.0))
            / 1e6;
        priced = true;
    }
    priced.then_some(usd)
}

/// What a run had been charged at its last ledger row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RunSeen {
    pub usd: f64,
    pub tokens: Option<RunTokens>,
}

/// The part of a result not yet in the ledger, and the cumulative position it
/// now stands at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RunDelta {
    pub usd: Option<f64>,
    pub tokens: Option<RunTokens>,
    pub now: RunSeen,
}

const ZERO_TOKENS: RunTokens = RunTokens {
    input: 0.0,
    cached_input: 0.0,
    output: 0.0,
    reasoning: 0.0,
    total: 0.0,
};

fn minus(a: RunTokens, b: RunTokens) -> RunTokens {
    RunTokens {
        input: a.input - b.input,
        cached_input: a.cached_input - b.cached_input,
        output: a.output - b.output,
        reasoning: a.reasoning - b.reasoning,
        total: a.total - b.total,
    }
}

/// The new cumulative usage and reported dollars of a run's result, as a
/// row-sized delta. A reset in either cumulative figure counts the new whole
/// value. None means the result spent nothing new.
pub fn run_delta(run: &Run, seen: Option<&RunSeen>) -> Option<RunDelta> {
    let result = run.result.as_ref()?;
    let before_tokens = seen.and_then(|s| s.tokens).unwrap_or(ZERO_TOKENS);
    let token_delta = result.tokens.map(|tokens| {
        if tokens.total < before_tokens.total {
            tokens
        } else {
            minus(tokens, before_tokens)
        }
    });
    let tokens = token_delta.filter(|tokens| tokens.total > 0.0);
    let has_reported_usd = run.harness == "claude" && result.cost_usd.is_some();
    let usd_now = if has_reported_usd {
        result.cost_usd.unwrap_or(0.0)
    } else {
        seen.map_or(0.0, |s| s.usd)
    };
    let usd_before = seen.map_or(0.0, |s| s.usd);
    let usd_delta = if has_reported_usd && usd_now < usd_before {
        usd_now
    } else {
        usd_now - usd_before
    };
    if (usd_delta <= 0.0 || usd_delta.is_nan()) && tokens.is_none() {
        return None;
    }
    Some(RunDelta {
        usd: if usd_delta > 0.0 {
            Some(usd_delta)
        } else if has_reported_usd {
            Some(0.0)
        } else {
            None
        },
        tokens,
        now: RunSeen {
            usd: usd_now,
            tokens: result.tokens.or_else(|| seen.and_then(|s| s.tokens)),
        },
    })
}

/// One ledger line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostEntry {
    #[serde(serialize_with = "crate::runtypes::jsnum::ser")]
    pub at: f64,
    pub service: String,
    pub provider: String,
    pub model: Option<String>,
    pub repo: Option<String>,
    pub repo_name: Option<String>,
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub label: Option<String>,
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_settings: Option<RunAgentSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow_step: Option<FlowStepName>,
    #[serde(serialize_with = "crate::runtypes::jsnum::ser_opt")]
    pub usd: Option<f64>,
    pub tokens: Option<RunTokens>,
    #[serde(serialize_with = "crate::runtypes::jsnum::ser_opt")]
    pub seconds: Option<f64>,
}

/// A row served with the backend's repo id and any price-list estimate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostRow {
    #[serde(flatten)]
    pub entry: CostEntry,
    pub repo_id: Option<String>,
    #[serde(serialize_with = "crate::runtypes::jsnum::ser_opt")]
    pub est_usd: Option<f64>,
}

/// A costs response's window and rows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostReport {
    pub since: f64,
    pub rows: Vec<CostRow>,
    pub priced: bool,
}

fn string_or_null(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_owned)
}

fn number_or_null(value: Option<&Value>) -> Option<f64> {
    finite(value)
}

fn tokens_of(value: Option<&Value>) -> Option<RunTokens> {
    let object = value?.as_object()?;
    let number = |key: &str| finite(object.get(key)).unwrap_or(0.0);
    Some(RunTokens {
        input: number("input"),
        cached_input: number("cachedInput"),
        output: number("output"),
        reasoning: number("reasoning"),
        total: number("total"),
    })
}

fn settings_of(value: Option<&Value>) -> Option<RunAgentSettings> {
    let object = value?.as_object()?;
    let harness = object.get("harness").and_then(Value::as_str)?;
    if !is_harness(harness) {
        return None;
    }
    let model = object.get("model").and_then(Value::as_str)?;
    let effort = object.get("effort").and_then(Value::as_str)?;
    if !AGENT_EFFORTS.contains(&effort) {
        return None;
    }
    Some(RunAgentSettings {
        harness: harness.into(),
        model: model.into(),
        effort: effort.into(),
        provider: string_or_null(object.get("provider")),
    })
}

fn flow_step_of(value: Option<&Value>) -> Option<FlowStepName> {
    let object = value?.as_object()?;
    let workflow = object.get("workflow").and_then(Value::as_str)?;
    let step = object.get("step").and_then(Value::as_str)?;
    let source = object.get("source").and_then(Value::as_str)?;
    if !matches!(source, "bundled" | "user" | "repo") {
        return None;
    }
    Some(FlowStepName {
        workflow: workflow.into(),
        step: step.into(),
        source: source.into(),
    })
}

/// One ledger line as an entry; None for anything that is not one.
pub fn parse_cost_line(line: &str) -> Option<CostEntry> {
    let value: Value = serde_json::from_str(line).ok()?;
    let object = value.as_object()?;
    let at = finite(object.get("at"))?;
    let provider = object.get("provider").and_then(Value::as_str)?.to_owned();
    let service = object.get("service").and_then(Value::as_str)?;
    if !is_service(service) {
        return None;
    }
    Some(CostEntry {
        at,
        service: service.into(),
        provider,
        model: string_or_null(object.get("model")),
        repo: string_or_null(object.get("repo")),
        repo_name: string_or_null(object.get("repoName")),
        run: string_or_null(object.get("run")),
        group: string_or_null(object.get("group")),
        label: string_or_null(object.get("label")),
        session: string_or_null(object.get("session")),
        agent_settings: settings_of(object.get("agentSettings")),
        action: string_or_null(object.get("action")),
        flow_step: flow_step_of(object.get("flowStep")),
        usd: number_or_null(object.get("usd")),
        tokens: tokens_of(object.get("tokens")),
        seconds: number_or_null(object.get("seconds")),
    })
}

/// A call or clip longer than this is a clock gone wrong, not a cost.
pub const MAX_COST_SECONDS: f64 = 6.0 * 60.0 * 60.0;

/// A client's seconds, or None when they are not a sane length.
pub fn sane_seconds(value: &Value) -> Option<f64> {
    let value = finite(Some(value))?;
    if !(value > 0.0 && value <= MAX_COST_SECONDS) {
        return None;
    }
    Some(crate::js::round(value * 10.0) / 10.0)
}

#[cfg(test)]
mod tests;
