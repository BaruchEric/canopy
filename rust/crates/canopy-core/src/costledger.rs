//! The cost ledger on disk (`src/core/costledger.ts`): one JSON line per row
//! under `costs/`, a file per local month, plus the queued run tracker. The
//! pricing, parsing and cumulative delta rules stay in [`crate::costs`].

use crate::costs::{
    CostEntry, CostRow, PriceList, RunSeen, estimate, parse_cost_line, parse_prices, run_delta,
};
use crate::pathx::join;
use crate::runtypes::{Run, RunTokens};
use crate::store::config_dir;
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp};
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, LazyLock};
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, oneshot};
use url::Url;

static MONTH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9]{4}-[0-9]{2}\.jsonl$").unwrap());

/// The local cost journal directory.
pub fn costs_dir() -> String {
    join(&config_dir(), "costs")
}

/// The local price-list file.
pub fn prices_file() -> String {
    join(&config_dir(), "prices.json")
}

fn local_date(at_ms: f64, tz: &TimeZone) -> Option<jiff::ZonedDateTime> {
    if !at_ms.is_finite() || at_ms.abs() > 8.64e15 {
        return None;
    }
    let timestamp = Timestamp::from_millisecond(at_ms.trunc() as i64).ok()?;
    Some(timestamp.to_zoned_datetime(tz.clone()))
}

/// The local month a timestamp falls in, as its journal file name.
pub fn month_file(at_ms: f64) -> String {
    month_file_in(at_ms, &TimeZone::system())
}

/// `month_file` in an explicit timezone for deterministic tests.
pub fn month_file_in(at_ms: f64, tz: &TimeZone) -> String {
    local_date(at_ms, tz).map_or_else(
        || "NaN-NaN.jsonl".into(),
        |date| format!("{}-{:02}.jsonl", date.year(), date.month()),
    )
}

/// Append one journal row in the machine's cost directory.
pub async fn append_cost(entry: &CostEntry) -> io::Result<()> {
    append_cost_at(entry, &costs_dir()).await
}

/// Append one journal row in an explicit directory.
pub async fn append_cost_at(entry: &CostEntry, dir: &str) -> io::Result<()> {
    tokio::fs::create_dir_all(dir).await?;
    let path = join(dir, &month_file(entry.at));
    let line = format!(
        "{}\n",
        serde_json::to_string(entry).map_err(io::Error::other)?
    );
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .await?;
    file.write_all(line.as_bytes()).await
}

/// Every row since `since`, oldest first. Missing or unreadable files and
/// lines that are not cost rows are skipped, as the TypeScript does.
pub async fn read_costs(since: f64) -> Vec<CostEntry> {
    read_costs_at(since, &costs_dir()).await
}

/// `read_costs` in an explicit directory.
pub async fn read_costs_at(since: f64, dir: &str) -> Vec<CostEntry> {
    let mut read = match tokio::fs::read_dir(dir).await {
        Ok(read) => read,
        Err(_) => return vec![],
    };
    let mut names = Vec::new();
    while let Ok(Some(entry)) = read.next_entry().await {
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    let first = month_file(since);
    names.retain(|name| MONTH.is_match(name) && name >= &first);
    names.sort();

    let mut out = Vec::new();
    for name in names {
        let Ok(bytes) = tokio::fs::read(join(dir, &name)).await else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        for line in text.split('\n') {
            if let Some(entry) = (!line.is_empty())
                .then(|| parse_cost_line(line))
                .flatten()
                .filter(|entry| entry.at >= since)
            {
                out.push(entry);
            }
        }
    }
    out.sort_by(|a, b| a.at.total_cmp(&b.at));
    out
}

/// Load the machine's price list, or None when no file can be read.
pub async fn load_prices() -> Option<PriceList> {
    load_prices_at(&prices_file()).await
}

/// `load_prices` for an explicit file. A file that is present but invalid is
/// an empty price list, so a typo removes estimates without failing reports.
pub async fn load_prices_at(file: &str) -> Option<PriceList> {
    let bytes = tokio::fs::read(file).await.ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let value: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(_) => return Some(PriceList::new()),
    };
    Some(parse_prices(&value))
}

/// The rows as served: the repo path becomes the backend's id where it still
/// exists, and the price list supplies an estimate where applicable.
pub fn served_rows(
    rows: &[CostEntry],
    prices: Option<&PriceList>,
    id_of: impl Fn(&str) -> Option<String>,
) -> Vec<CostRow> {
    rows.iter()
        .map(|entry| CostRow {
            entry: entry.clone(),
            repo_id: entry.repo.as_deref().and_then(&id_of),
            est_usd: prices.and_then(|prices| estimate(entry, prices)),
        })
        .collect()
}

/// Local midnight `days - 1` days before `now`'s, a window of `days` local
/// days.
pub fn since_days(days: usize, now: f64) -> f64 {
    since_days_in(days, now, &TimeZone::system())
}

/// `since_days` in an explicit timezone for deterministic tests.
pub fn since_days_in(days: usize, now: f64, tz: &TimeZone) -> f64 {
    let Some(today) = local_date(now, tz) else {
        return f64::NAN;
    };
    // TS calls setHours(0) first. When midnight is skipped, setDate
    // carries that adjusted wall time (for example 01:00) to the target day.
    let Ok(midnight) = today.date().at(0, 0, 0, 0).to_zoned_datetime(tz.clone()) else {
        return f64::NAN;
    };
    let Ok(days) = i64::try_from(days) else {
        return f64::NAN;
    };
    Span::new()
        .try_days(1 - days)
        .and_then(|offset| midnight.datetime().checked_add(offset))
        .and_then(|local| local.to_zoned_datetime(tz.clone()))
        .map_or(f64::NAN, |date| date.timestamp().as_millisecond() as f64)
}

/// The hostname a speech service's URL names, or the TypeScript fallback.
pub fn host_of(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|url| {
            url.host_str()
                .filter(|host| !host.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "speech".into())
}

/// What the ledger already holds for a session: summed dollars and tokens.
pub fn session_seen(rows: &[CostEntry], session: &str) -> Option<RunSeen> {
    let mut usd = 0.0;
    let mut tokens: Option<RunTokens> = None;
    let mut any = false;
    for entry in rows
        .iter()
        .filter(|entry| entry.session.as_deref() == Some(session))
    {
        any = true;
        usd += entry.usd.unwrap_or(0.0);
        if let Some(next) = entry.tokens {
            let current = tokens.unwrap_or(RunTokens {
                input: 0.0,
                cached_input: 0.0,
                output: 0.0,
                reasoning: 0.0,
                total: 0.0,
            });
            tokens = Some(RunTokens {
                input: current.input + next.input,
                cached_input: current.cached_input + next.cached_input,
                output: current.output + next.output,
                reasoning: current.reasoning + next.reasoning,
                total: current.total + next.total,
            });
        }
    }
    any.then_some(RunSeen { usd, tokens })
}

/// The repo information a run row keeps after looking up its current repo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostRepo {
    pub path: String,
    pub name: String,
}

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;
type Writer = Arc<dyn Fn(CostEntry) + Send + Sync>;
type RepoOf = Arc<dyn Fn(&str) -> Option<CostRepo> + Send + Sync>;
type Prior = Arc<dyn Fn(String) -> BoxFuture<Option<RunSeen>> + Send + Sync>;

enum Message {
    Run(Box<Run>),
    Barrier(oneshot::Sender<()>),
}

/// Tracks cumulative harness usage and writes only each run's new spend.
/// Messages are weighed in the order `on_run` receives them, and a session's
/// first post-restart result can start from a persisted `session_seen` value.
pub struct RunCosts {
    tx: mpsc::UnboundedSender<Message>,
}

impl Clone for RunCosts {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
        }
    }
}

impl RunCosts {
    /// Construct a tracker with no persisted-session lookup.
    pub fn new<W, R>(write: W, repo_of: R) -> Self
    where
        W: Fn(CostEntry) + Send + Sync + 'static,
        R: Fn(&str) -> Option<CostRepo> + Send + Sync + 'static,
    {
        Self::with_prior(write, repo_of, |_| async { None })
    }

    /// Construct a tracker with a lookup for the rows already held for a
    /// session, normally backed by `read_costs` over the last 90 days.
    pub fn with_prior<W, R, P, F>(write: W, repo_of: R, prior: P) -> Self
    where
        W: Fn(CostEntry) + Send + Sync + 'static,
        R: Fn(&str) -> Option<CostRepo> + Send + Sync + 'static,
        P: Fn(String) -> F + Send + Sync + 'static,
        F: Future<Output = Option<RunSeen>> + Send + 'static,
    {
        let writer: Writer = Arc::new(write);
        let repo_of: RepoOf = Arc::new(repo_of);
        let prior: Prior = Arc::new(move |session| Box::pin(prior(session)));
        let (tx, mut rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut seen = HashMap::<String, RunSeen>::new();
            let mut order = VecDeque::<String>::new();
            while let Some(message) = rx.recv().await {
                match message {
                    Message::Run(run) => {
                        weigh(&run, &mut seen, &mut order, &writer, &repo_of, &prior).await;
                    }
                    Message::Barrier(done) => {
                        let _ = done.send(());
                    }
                }
            }
        });
        Self { tx }
    }

    /// Queue a run change; a result-less change has no ledger work.
    pub fn on_run(&self, run: &Run) {
        if run.result.is_some() {
            let _ = self.tx.send(Message::Run(Box::new(run.clone())));
        }
    }

    /// Resolve after every change handed in so far has been weighed.
    pub async fn settled(&self) {
        let (done, wait) = oneshot::channel();
        if self.tx.send(Message::Barrier(done)).is_ok() {
            let _ = wait.await;
        }
    }
}

const SEEN_CAP: usize = 500;

fn remember(
    key: String,
    value: RunSeen,
    seen: &mut HashMap<String, RunSeen>,
    order: &mut VecDeque<String>,
) {
    seen.remove(&key);
    order.retain(|old| old != &key);
    seen.insert(key.clone(), value);
    order.push_back(key);
    while order.len() > SEEN_CAP {
        if let Some(oldest) = order.pop_front() {
            seen.remove(&oldest);
        }
    }
}

async fn weigh(
    run: &Run,
    seen: &mut HashMap<String, RunSeen>,
    order: &mut VecDeque<String>,
    write: &Writer,
    repo_of: &RepoOf,
    prior: &Prior,
) {
    let key = run.session.clone().unwrap_or_else(|| run.id.clone());
    if !seen.contains_key(&key)
        && let Some(session) = run.session.as_deref()
        && let Some(before) = prior(session.to_string()).await
    {
        remember(key.clone(), before, seen, order);
    }
    let Some(delta) = run_delta(run, seen.get(&key)) else {
        return;
    };
    remember(key, delta.now, seen, order);

    let result = run.result.as_ref().expect("run_delta returned a delta");
    let repo = repo_of(&run.repo_id);
    let provider = result
        .provider
        .as_deref()
        .filter(|provider| !provider.is_empty())
        .or_else(|| {
            run.agent_settings
                .as_ref()
                .and_then(|settings| settings.provider.as_deref())
                .filter(|provider| !provider.is_empty())
        })
        .unwrap_or(match run.harness.as_str() {
            "claude" => "anthropic",
            "antigravity" => "google",
            _ => "openai",
        });
    let model = result
        .model
        .as_deref()
        .filter(|model| !model.is_empty())
        .or_else(|| {
            run.agent_settings
                .as_ref()
                .map(|settings| settings.model.as_str())
                .filter(|model| !model.is_empty() && *model != "default")
        })
        .map(str::to_owned);
    let entry = CostEntry {
        at: crate::types::now_ms() as f64,
        service: run.harness.clone(),
        provider: provider.into(),
        model,
        repo: repo.as_ref().map(|repo| repo.path.clone()),
        repo_name: repo.as_ref().map(|repo| repo.name.clone()),
        run: Some(run.id.clone()),
        group: run
            .group
            .as_deref()
            .filter(|group| !group.is_empty())
            .map(str::to_owned),
        label: Some(run.verb.clone()),
        session: run.session.clone(),
        agent_settings: run.agent_settings.clone(),
        action: (!run.action.is_empty()).then(|| run.action.clone()),
        flow_step: run.flow_step.clone(),
        usd: delta.usd,
        tokens: delta.tokens,
        seconds: None,
    };
    write(entry);
}

#[cfg(test)]
mod tests;
