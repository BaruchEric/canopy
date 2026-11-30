//! The costs view's sums (`src/core/costsheet.ts`), in the part `canopy
//! costs` prints: the dollar and token words, a card's Claude dollars from
//! the claude-history archive (`claudeByCard`, `claudeLeads`), and the
//! sheet's total, its lines by service, repo and run, the archive session
//! lines and the local `windowStart`. Rows and overviews stay JSON, as the
//! backends serve them.

use crate::cards::RepoCard;
use crate::costs::service_name;
use crate::js::{num_at, slice_units, sort_order, str_at, template, to_fixed, truthy, truthy_at};
use crate::pathx::{js_len, js_squash_ws, js_trim};
use crate::store::js_number;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::ops::Deref;

/// `usdWord()`: dollars the way claude-history prints them, cents until
/// the number is big enough that they stop meaning anything.
pub fn usd_word(n: Option<f64>) -> String {
    match n {
        None => "n/a".into(),
        Some(n) if n >= 100.0 => format!("${}", to_fixed(n, 0)),
        Some(n) => format!("${}", to_fixed(n, 2)),
    }
}

/// `tokensWord()`: a token count in a compact form.
pub fn tokens_word(n: f64) -> String {
    if n >= 1_000_000_000.0 {
        format!("{}B", to_fixed(n / 1_000_000_000.0, 2))
    } else if n >= 1_000_000.0 {
        format!("{}M", to_fixed(n / 1_000_000.0, 1))
    } else if n >= 1_000.0 {
        format!("{}k", to_fixed(n / 1_000.0, 1))
    } else {
        js_number(n)
    }
}

use crate::js::round;

/// `usageWords()`: a line's usage in words, "12.3k tokens · 4.2 min".
pub fn usage_words(tokens: f64, seconds: f64, fmt_tokens: impl Fn(f64) -> String) -> String {
    let mut parts: Vec<String> = Vec::new();
    if tokens > 0.0 {
        parts.push(format!("{} tokens", fmt_tokens(tokens)));
    }
    if seconds > 0.0 {
        parts.push(if seconds < 60.0 {
            format!("{} s", js_number(round(seconds)))
        } else {
            format!("{} min", to_fixed(seconds / 60.0, 1))
        });
    }
    parts.join(" · ")
}

/// A run link on a by-run line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRef {
    pub backend: String,
    pub id: String,
}

/// A best-of-N group link on a folded by-run line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupRef {
    pub backend: String,
    pub id: String,
}

/// One line of the sheet (`CostLine`).
#[derive(Debug, Clone, PartialEq)]
pub struct CostLine {
    /// The line's contextual words, or empty when it has none.
    pub detail: String,
    /// The run behind a by-run line, on the backend that recorded it.
    pub run: Option<RunRef>,
    /// The group a by-run line folds, in place of `run`.
    pub group: Option<GroupRef>,
    pub key: String,
    pub label: String,
    /// dollars a provider reported: claude-history's and the ledger's
    pub usd: f64,
    /// dollars the price list estimates for usage nobody priced
    pub est: f64,
    pub tokens: f64,
    pub seconds: f64,
    /// rows with usage and no dollars, reported or estimated
    pub unpriced: f64,
    /// the newest row's time, 0 for none
    pub at: f64,
}

impl CostLine {
    /// `line(key, label)`: nothing counted yet.
    pub fn new(key: &str, label: &str) -> Self {
        CostLine {
            detail: String::new(),
            run: None,
            group: None,
            key: key.into(),
            label: label.into(),
            usd: 0.0,
            est: 0.0,
            tokens: 0.0,
            seconds: 0.0,
            unpriced: 0.0,
            at: 0.0,
        }
    }
}

/// The totals, service lines and repo lines used by the existing CLI.
#[derive(Debug, Clone, PartialEq)]
pub struct CostSheet {
    pub usd: f64,
    pub est: f64,
    pub unpriced: f64,
    /// false when claude-history did not answer: Claude is then canopy's
    /// own runs
    pub archive: bool,
    pub services: Vec<CostLine>,
    pub repos: Vec<CostLine>,
}

/// The full costs view, including its by-run lines.
#[derive(Debug, Clone, PartialEq)]
pub struct DetailedCostSheet {
    pub usd: f64,
    pub est: f64,
    pub unpriced: f64,
    pub archive: bool,
    pub services: Vec<CostLine>,
    pub repos: Vec<CostLine>,
    pub runs: Vec<CostLine>,
    totals: CostSheet,
}

impl Deref for DetailedCostSheet {
    type Target = CostSheet;

    fn deref(&self) -> &Self::Target {
        &self.totals
    }
}

impl AsRef<CostSheet> for DetailedCostSheet {
    fn as_ref(&self) -> &CostSheet {
        &self.totals
    }
}

/// A Claude archive session group as handed to `sessionLines()`.
#[derive(Debug, Clone, PartialEq)]
pub struct LeadSessions {
    pub lead: ClaudeLead,
    pub sessions: Vec<Value>,
}

/// `+= v` for a field a row may lack: missing is NaN, null is 0.
fn plus(v: Option<&Value>) -> f64 {
    match v {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(_) => f64::NAN,
    }
}

/// `v ?? 0` for a number.
fn or_zero(v: Option<&Value>) -> f64 {
    match v {
        None | Some(Value::Null) => 0.0,
        other => plus(other),
    }
}

/// `Math.max(a, b)`: NaN wins.
fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.max(b)
    }
}

/// `add()`: a row's dollars, or its estimate, or one more unpriced row,
/// and its tokens, seconds and time.
fn add(l: &mut CostLine, r: &Value) {
    match r.get("usd") {
        Some(Value::Null) => match r.get("estUsd") {
            Some(Value::Null) => l.unpriced += 1.0,
            est => l.est += plus(est),
        },
        usd => l.usd += plus(usd),
    }
    l.tokens += or_zero(r.get("tokens").and_then(|t| t.get("total")));
    l.seconds += or_zero(r.get("seconds"));
    l.at = js_max(l.at, plus(r.get("at")));
}

/// A comparator's number as an order; NaN reads as equal, as sort takes it.
fn order(d: f64) -> Ordering {
    if d < 0.0 {
        Ordering::Less
    } else if d > 0.0 {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

fn worth(l: &CostLine) -> f64 {
    l.usd + l.est
}

/// `byWorth`: the costliest first, then the busiest, then the newest.
fn by_worth(a: &CostLine, b: &CostLine) -> Ordering {
    let d = worth(b) - worth(a);
    if d != 0.0 && !d.is_nan() {
        return order(d);
    }
    let d = b.tokens + b.seconds - (a.tokens + a.seconds);
    if d != 0.0 && !d.is_nan() {
        return order(d);
    }
    order(b.at - a.at)
}

/// A card the archive has Claude dollars for in the window, with the
/// checkout whose archive holds them (`ClaudeLead`).
#[derive(Debug, Clone, PartialEq)]
pub struct ClaudeLead {
    pub key: String,
    pub name: String,
    /// the checkout's repo id, backend-qualified
    pub id: String,
    pub usd: f64,
}

/// The archive's dollars of a slice of a day array, summed left to right.
fn sum_from(days: Option<&Value>, from: usize) -> f64 {
    days.and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .skip(from)
        .fold(0.0, |a, b| a + or_zero(Some(b)))
}

/// Where a window of `days` begins in an overview's day arrays.
pub(crate) fn window_from(history: &Value, days: usize) -> usize {
    let len = history
        .get("days")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    len.saturating_sub(days)
}

/// `claudeLeads()`: every card with Claude dollars in the window, the
/// costliest first. A card takes its largest checkout's figure.
pub fn claude_leads(history: Option<&Value>, days: usize, cards: &[RepoCard]) -> Vec<ClaudeLead> {
    let Some(history) = history.filter(|h| truthy_at(h, "available")) else {
        return Vec::new();
    };
    let from = window_from(history, days);
    let repos = history.get("repos");
    let mut out: Vec<ClaudeLead> = Vec::new();
    for card in cards {
        let mut best: Option<ClaudeLead> = None;
        for r in &card.checkouts {
            let id = template(r.get("id"));
            let Some(h) = repos.and_then(|rs| rs.get(&id)).filter(|h| truthy(Some(h))) else {
                continue;
            };
            let usd = sum_from(h.get("days"), from);
            if usd > best.as_ref().map_or(0.0, |b| b.usd) {
                best = Some(ClaudeLead {
                    key: card.key.clone(),
                    name: card.name.clone(),
                    id,
                    usd,
                });
            }
        }
        out.extend(best);
    }
    out.sort_by(|a, b| order(b.usd - a.usd));
    out
}

/// `claudeByCard()`: the archive's Claude dollars per card over the last
/// `days` local days, the costliest first.
pub fn claude_by_card(
    history: Option<&Value>,
    days: usize,
    cards: &[RepoCard],
) -> Vec<(String, f64)> {
    claude_leads(history, days, cards)
        .into_iter()
        .map(|l| (l.key, l.usd))
        .collect()
}

const NO_REPO: &str = "\u{0}none";

/// Lines kept in the order they were first set, as a Map keeps them.
#[derive(Default)]
struct Lines {
    list: Vec<CostLine>,
    at: HashMap<String, usize>,
}

impl Lines {
    /// `map.get(key) ?? line(key, label)`, set in the map.
    fn entry(&mut self, key: &str, label: impl FnOnce() -> String) -> &mut CostLine {
        let i = match self.at.get(key) {
            Some(&i) => i,
            None => {
                self.list.push(CostLine::new(key, &label()));
                self.at.insert(key.to_string(), self.list.len() - 1);
                self.list.len() - 1
            }
        };
        &mut self.list[i]
    }
}

fn push_unique(map: &mut HashMap<String, Vec<String>>, key: &str, value: String) {
    let values = map.entry(key.to_string()).or_default();
    if !values.iter().any(|v| v == &value) {
        values.push(value);
    }
}

/// A date string as JavaScript's Date.parse reads the ISO forms used by the
/// history archive. Date-only values are UTC dates; date-times without a zone
/// use the backend's local zone.
fn parse_date_ms(text: &str) -> Option<f64> {
    crate::cron::parse_date_time(text, &TimeZone::system()).or_else(|| {
        let date = text.parse::<Date>().ok()?;
        date.at(0, 0, 0, 0)
            .to_zoned_datetime(TimeZone::UTC)
            .ok()
            .map(|z| z.timestamp().as_millisecond() as f64)
    })
}

/// The archive's Claude sessions that began in the window, costliest first.
pub fn session_lines(parts: &[LeadSessions], since: f64) -> Vec<CostLine> {
    let mut out = Vec::new();
    for part in parts {
        for session in &part.sessions {
            let Some(started) = str_at(session, "started_at")
                .filter(|text| !text.is_empty())
                .and_then(parse_date_ms)
            else {
                continue;
            };
            let cost = num_at(session, "cost").unwrap_or(f64::NAN);
            if started < since || cost.partial_cmp(&0.0) != Some(Ordering::Greater) {
                continue;
            }
            let words_source = session
                .get("title")
                .filter(|value| !value.is_null())
                .or_else(|| session.get("first_prompt").filter(|value| !value.is_null()))
                .map(|value| template(Some(value)))
                .unwrap_or_default();
            let squashed = js_squash_ws(&words_source);
            let words = js_trim(&squashed);
            let id = template(session.get("id"));
            let label = if js_len(words) > 80 {
                format!("{}…", slice_units(words, 0, Some(79)))
            } else if words.is_empty() {
                slice_units(&id, 0, Some(8))
            } else {
                words.to_string()
            };
            let turns = num_at(session, "turns").unwrap_or(f64::NAN);
            let mut line = CostLine::new(&format!("session:{id}"), &label);
            line.detail = format!(
                "{} · {} · {} {}",
                part.lead.name,
                template(session.get("host")),
                js_number(turns),
                if turns == 1.0 { "turn" } else { "turns" }
            );
            line.usd = cost;
            line.tokens = num_at(session, "tokens").unwrap_or(f64::NAN);
            let ended = session
                .get("ended_at")
                .filter(|value| !value.is_null())
                .and_then(Value::as_str)
                .and_then(parse_date_ms)
                .filter(|at| *at != 0.0)
                .unwrap_or(started);
            line.at = ended;
            out.push(line);
        }
    }
    out.sort_by(by_worth);
    out
}

/// Local midnight days - 1 days ago.
pub fn window_start(days: usize, now_ms: f64) -> f64 {
    window_start_in(days, now_ms, &TimeZone::system())
}

/// Deterministic form for tests and callers with a named local zone.
pub fn window_start_in(days: usize, now_ms: f64, tz: &TimeZone) -> f64 {
    if !now_ms.is_finite() {
        return f64::NAN;
    }
    let Ok(now) = Timestamp::from_millisecond(now_ms.trunc() as i64) else {
        return f64::NAN;
    };
    let Ok(days) = i64::try_from(days) else {
        return f64::NAN;
    };
    let local = now.to_zoned_datetime(tz.clone());
    // The multi-argument JS Date constructor maps years 0..99 to 1900..1999.
    let year = match local.year() {
        year @ 0..=99 => year + 1900,
        year => year,
    };
    Date::new(year, local.month(), 1)
        .and_then(|first| first.checked_add(Span::new().try_days(i64::from(local.day()) - days)?))
        .and_then(|date| date.at(0, 0, 0, 0).to_zoned_datetime(tz.clone()))
        .map_or(f64::NAN, |z| z.timestamp().as_millisecond() as f64)
}

/// costSheet with no held group sizes, preserving the four-argument API used
/// by the CLI.
pub fn cost_sheet(
    rows: &[Value],
    history: Option<&Value>,
    days: usize,
    cards: &[RepoCard],
) -> DetailedCostSheet {
    cost_sheet_with_sizes(rows, history, days, cards, &HashMap::new())
}

/// costSheet: every backend's ledger rows and the archive as lines by
/// service, repo and run. A row covered by the archive remains on its run,
/// but its Claude dollars are not added to the service or repo totals again.
pub fn cost_sheet_with_sizes(
    rows: &[Value],
    history: Option<&Value>,
    days: usize,
    cards: &[RepoCard],
    sizes: &HashMap<String, usize>,
) -> DetailedCostSheet {
    let archive = history.and_then(|h| h.get("available")) == Some(&Value::Bool(true));
    let mut card_of: HashMap<String, usize> = HashMap::new();
    for (i, c) in cards.iter().enumerate() {
        for r in &c.checkouts {
            card_of.insert(template(r.get("id")), i);
        }
    }
    let claude = claude_by_card(history, days, cards);
    let mut services = Lines::default();
    let mut repos = Lines::default();
    let mut runs = Lines::default();
    let mut run_services: HashMap<String, Vec<String>> = HashMap::new();
    let mut run_details: HashMap<String, Vec<String>> = HashMap::new();
    let mut group_verbs: HashMap<String, String> = HashMap::new();
    let mut models: HashMap<String, Vec<String>> = HashMap::new();
    let mut claude_line = CostLine::new("claude:anthropic", "Claude Code");
    claude_line.detail = if archive {
        "claude-history's sessions across configured providers, synced hourly".into()
    } else {
        "anthropic · canopy's runs only: claude-history did not answer".into()
    };
    let mut canopy_claude = 0usize;
    let mut canopy_claude_usd = 0.0;
    for (key, usd) in &claude {
        claude_line.usd += usd;
        let name = cards
            .iter()
            .find(|c| c.key == *key)
            .map_or_else(|| key.clone(), |c| c.name.clone());
        repos.entry(key, || name).usd = *usd;
    }
    for r in rows {
        let card = str_at(r, "qid")
            .filter(|q| !q.is_empty())
            .and_then(|q| card_of.get(q))
            .map(|&i| &cards[i]);
        let service = r.get("service");
        let provider = r.get("provider");
        let is = |v: Option<&Value>, s: &str| v.and_then(Value::as_str) == Some(s);
        let archived_claude =
            is(service, "claude") && card.is_some_and(|c| claude.iter().any(|(k, _)| *k == c.key));
        if is(service, "claude") && (is(provider, "anthropic") || archived_claude) {
            canopy_claude += 1;
            canopy_claude_usd += or_zero(r.get("usd"));
        }
        if !archived_claude {
            let sk = format!("{}:{}", template(service), template(provider));
            if is(service, "claude") && is(provider, "anthropic") {
                add(&mut claude_line, r);
            } else {
                let label = || {
                    let name = service
                        .and_then(Value::as_str)
                        .and_then(service_name)
                        .unwrap_or("undefined");
                    format!("{name} · {}", template(provider))
                };
                add(services.entry(&sk, label), r);
            }
            if let Some(model) = str_at(r, "model").filter(|model| !model.is_empty()) {
                push_unique(&mut models, &sk, model.to_string());
            }
            let repo_name = r.get("repoName");
            let rk = match card {
                Some(c) => c.key.clone(),
                None if truthy(repo_name) => format!("name:{}", template(repo_name)),
                None => NO_REPO.to_string(),
            };
            let label = || match card {
                Some(c) => c.name.clone(),
                None if repo_name.is_some_and(|value| !value.is_null()) => template(repo_name),
                None => "no repo".to_string(),
            };
            let repo_line = repos.entry(&rk, label);
            if rk == NO_REPO {
                repo_line.detail = "dictation and calls made outside a repo".into();
            }
            add(repo_line, r);
        } else {
            claude_line.tokens += or_zero(r.get("tokens").and_then(|t| t.get("total")));
            claude_line.at = js_max(claude_line.at, plus(r.get("at")));
        }

        let Some(run_value) = r.get("run").filter(|value| truthy(Some(value))) else {
            continue;
        };
        let backend = template(r.get("backend"));
        let run_id = template(Some(run_value));
        let group_id = r
            .get("group")
            .filter(|value| truthy(Some(value)))
            .map(|value| template(Some(value)));
        let key = group_id.as_ref().map_or_else(
            || format!("{backend}:{run_id}"),
            |group| format!("{backend}:group:{group}"),
        );
        let label = str_at(r, "label").unwrap_or("run").to_string();
        {
            let line = runs.entry(&key, || label.clone());
            if let Some(group) = &group_id {
                line.group = Some(GroupRef {
                    backend: backend.clone(),
                    id: group.clone(),
                });
                if str_at(r, "action") != Some("compare")
                    && let Some(label) = str_at(r, "label").filter(|label| !label.is_empty())
                {
                    group_verbs
                        .entry(key.clone())
                        .or_insert_with(|| label.to_string());
                }
            } else {
                line.run = Some(RunRef {
                    backend: backend.clone(),
                    id: run_id,
                });
            }
            add(line, r);
            let where_name = r
                .get("qid")
                .and_then(Value::as_str)
                .filter(|qid| !qid.is_empty())
                .and_then(|qid| card_of.get(qid).map(|&i| cards[i].name.clone()))
                .or_else(|| str_at(r, "repoName").map(str::to_owned));
            if line.detail.is_empty()
                && let Some(where_name) = where_name.filter(|name| !name.is_empty())
            {
                line.detail = where_name;
            }
        }
        let service_text = str_at(r, "service")
            .and_then(service_name)
            .unwrap_or("undefined");
        let custom_provider = (is(service, "claude") && !is(provider, "anthropic"))
            || (is(service, "codex") && !is(provider, "openai"));
        let run_service = if custom_provider {
            format!("{service_text} · {}", template(provider))
        } else {
            service_text.to_string()
        };
        push_unique(&mut run_services, &key, run_service);
        let model = match r.get("model") {
            Some(Value::Null) | None => r
                .get("agentSettings")
                .and_then(|settings| settings.get("model"))
                .and_then(Value::as_str)
                .filter(|model| *model != "default" && !model.is_empty()),
            Some(value) => value.as_str(),
        };
        if let Some(model) = model.filter(|model| !model.is_empty()) {
            push_unique(&mut run_details, &key, model.to_string());
        }
        if let Some(effort) = r
            .get("agentSettings")
            .and_then(|settings| settings.get("effort"))
            .and_then(Value::as_str)
            .filter(|effort| *effort != "default" && !effort.is_empty())
        {
            push_unique(&mut run_details, &key, format!("{effort} effort"));
        }
        if let Some(flow_step) = r.get("flowStep")
            && let (Some(workflow), Some(step)) =
                (str_at(flow_step, "workflow"), str_at(flow_step, "step"))
        {
            push_unique(&mut run_details, &key, format!("{workflow} / {step}"));
        }
    }
    for line in &mut services.list {
        let service_key = line.key.clone();
        line.detail = models.remove(&service_key).map_or_else(
            || line.label.split(" · ").nth(1).unwrap_or("").to_string(),
            |models| models.join(", "),
        );
    }
    if canopy_claude > 0 {
        claude_line.detail.push_str(&format!(
            " (canopy's {} {}: {}{})",
            canopy_claude,
            if canopy_claude == 1 {
                "reply"
            } else {
                "replies"
            },
            "$",
            to_fixed(canopy_claude_usd, 2)
        ));
    }
    for line in &mut runs.list {
        let key = line.key.clone();
        let mut detail = Vec::new();
        if !line.detail.is_empty() {
            detail.push(line.detail.clone());
        }
        if let Some(services) = run_services.get(&key) {
            detail.push(services.join(" + "));
        }
        if let Some(extra) = run_details.get(&key) {
            detail.push(extra.join(" · "));
        }
        line.detail = detail.join(" · ");
        if let Some(group) = &line.group {
            let size = sizes.get(&format!("{}:{}", group.backend, group.id));
            line.label = match (size.filter(|size| **size > 0), group_verbs.get(&key)) {
                (Some(size), Some(verb)) => format!("best of {size} · {verb}"),
                (Some(size), None) => format!("best of {size}"),
                (None, Some(verb)) => format!("best-of group · {verb}"),
                (None, None) => "best-of group".into(),
            };
        }
    }
    let mut service_lines: Vec<CostLine> = Vec::new();
    if claude_line.usd > 0.0 || claude_line.at > 0.0 {
        service_lines.push(claude_line);
    }
    let mut others = services.list;
    others.sort_by(by_worth);
    service_lines.extend(others);
    let mut repo_lines = repos.list;
    repo_lines.sort_by(by_worth);
    let mut run_lines = runs.list;
    run_lines.sort_by(|a, b| sort_order(b.at - a.at));
    let totals = CostSheet {
        usd: service_lines.iter().fold(0.0, |a, l| a + l.usd),
        est: service_lines.iter().fold(0.0, |a, l| a + l.est),
        unpriced: service_lines.iter().fold(0.0, |a, l| a + l.unpriced),
        archive,
        services: service_lines.clone(),
        repos: repo_lines.clone(),
    };
    DetailedCostSheet {
        usd: totals.usd,
        est: totals.est,
        unpriced: totals.unpriced,
        archive,
        services: service_lines,
        repos: repo_lines,
        runs: run_lines,
        totals,
    }
}

#[cfg(test)]
mod tests;
