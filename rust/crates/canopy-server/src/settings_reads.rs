//! First-load reads whose answer comes from settings, files and the machine
//! rather than live work (src/server/index.ts and the feature modules behind
//! it). Each answers only where canopy-server can say what the Bun server
//! would, and 501 otherwise, as do every other method on these paths:
//!
//! - `GET /api/history` (`loadHistory`): `{ available: false, reason }` when
//!   no claude-history CLI is found, the way `locateHistory` looks. With one
//!   found, this port runs the reports and builds the overview; session reads
//!   remain outside this slice.
//! - `GET /api/clips` (server/clips.ts): `clips.json` read back and pruned,
//!   `?ids=` as there. A file that will not read for a reason other than
//!   not being there answers 501, since the Bun server's 500 carries Node's
//!   own words for it.
//! - `GET /api/secrets` serves signed checkout metadata and public key state
//!   on a reader. Writer info and audit reads relay to its Unix socket.
//! - The ranger routes read and change the native supervisor and its persisted wake queue.
//! - `GET /api/kit` (server/kit.ts): the scan's answer when kit.json is not
//!   there, which names the file in Bun's words. Any kit.json that is there
//!   answers 501: a parse error carries JavaScriptCore's words, and a kit
//!   that parses is scanned across machines.
//! - `GET /api/worktrees` (server/warm.ts): the listing while the warm pool
//!   and the landing queue hold nothing: no landing run record, no folder
//!   under any repo's key in the worktrees root (a run's tree, an orphan or
//!   a warm slot), no warm record with entries, and no repo this machine
//!   keeps warm trees for (which the pool would start cutting). The root
//!   must be there unless no repo is local, since the Bun server holding the
//!   flows lock makes it at its start and answers its volume's free bytes.
//!   A malformed gates file reports its JSON.parse error.
//!
//! Not here: `/api/capacity`, the readings and their routes, is
//! `capacity.rs`'s, and `/api/triggers` is the trigger engine's own
//! (`triggers.rs`).

use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
#[cfg(test)]
use canopy_core::clips::{CLIP_FILES_BUDGET, is_clip_id, parse_clips, prune_clips};
#[cfg(test)]
use canopy_core::gates::read_gates;
use canopy_core::history::{RING_DAYS, history_bin, history_overview, locate_history};
use canopy_core::pathx::join;
#[cfg(test)]
use canopy_core::pathx::{normalize, resolve};
use canopy_core::ranger::{TELEGRAM_PLUGIN, ranger_handle, ranger_term_id};
use canopy_core::types::{Repo, now_ms};
#[cfg(test)]
use canopy_core::warm::{WARM_RECORD, free_bytes, holds_nothing, warm_for};
use serde_json::{Map, Value, json};
use std::sync::Arc;

use crate::app::AppState;
use crate::routes::{config, not_ported, read};
#[cfg(test)]
use crate::secret_reader::SecretReader;

/// What a read comes to.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Body(StatusCode, Value),
    #[cfg_attr(not(test), allow(dead_code))]
    NotPorted,
}

/// The answer of a feature module's read (the ranger's), plain
/// `application/json` as its `new Response` gives it.
async fn reply(a: Answer, method: Method, uri: Uri) -> Response {
    match a {
        Answer::Body(status, body) => (status, Json(body)).into_response(),
        Answer::NotPorted => not_ported(method, uri).await,
    }
}

/// The answer of a read index.ts gives through `json()` (history), with
/// the content type of Bun's `Response.json`.
async fn bun_reply(a: Answer, method: Method, uri: Uri) -> Response {
    match a {
        Answer::Body(status, body) => (status, crate::routes::BunJson(body)).into_response(),
        Answer::NotPorted => not_ported(method, uri).await,
    }
}

/// A blocking read off the async workers, as the port's file work goes.
async fn blocking<F: FnOnce() -> Answer + Send + 'static>(f: F) -> Answer {
    tokio::task::spawn_blocking(f).await.unwrap_or_else(|e| {
        Answer::Body(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": e.to_string() }),
        )
    })
}

fn env_raw(k: &str) -> Option<String> {
    std::env::var(k).ok()
}

fn home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

/// `readFile(file, "utf8")`: bytes that are not UTF-8 read as U+FFFD.
fn read_text(file: &str) -> std::io::Result<String> {
    std::fs::read(file).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// `readJson()` in server/ranger.ts: the file as JSON, or None for any
/// failure to read or parse it.
fn read_json(file: &str) -> Option<Value> {
    read_text(file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
}

/* ---------- history ---------- */

/// `GET /api/history`: locate claude-history, build the requested day strip,
/// and turn a report failure into the same available=false body as Bun.
pub async fn history_answer(
    raw: &Value,
    home: &str,
    which: fn(&str) -> Option<String>,
    repos: &[Repo],
    now: f64,
    days: u32,
) -> Answer {
    let configured = history_bin(raw).map(str::to_owned);
    let base = home.to_owned();
    let located =
        tokio::task::spawn_blocking(move || locate_history(configured.as_deref(), &which, &base))
            .await;
    let located = match located {
        Ok(result) => result,
        Err(error) => {
            return Answer::Body(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": error.to_string() }),
            );
        }
    };
    match located {
        Ok(bin) => {
            let value = match history_overview(&bin, repos, now, days).await {
                Ok(value) => value,
                Err(error) => json!({
                    "available": false,
                    "reason": error.message,
                    "fetchedAt": canopy_core::js::num(now),
                }),
            };
            Answer::Body(StatusCode::OK, value)
        }
        Err(reason) => Answer::Body(
            StatusCode::OK,
            json!({ "available": false, "reason": reason, "fetchedAt": canopy_core::js::num(now) }),
        ),
    }
}

/// The overview spans 30 or 90 days. Each window has its own five-minute
/// cache and shares one in-flight report, including concurrent refreshes.
#[derive(Default)]
pub struct HistoryCache {
    windows: [std::sync::Mutex<HistoryWindow>; 2],
}

#[derive(Default)]
struct HistoryWindow {
    entry: Option<(i64, std::time::Instant, Answer)>,
    loading: Option<Arc<tokio::sync::OnceCell<Answer>>>,
}

impl HistoryCache {
    async fn load(
        &self,
        days: u32,
        scanned_at: i64,
        refresh: bool,
        report: impl Future<Output = Answer>,
    ) -> Answer {
        let window = &self.windows[usize::from(days == 90)];
        let flight = {
            let mut window = window.lock().unwrap_or_else(|e| e.into_inner());
            if !refresh
                && let Some((scan, at, value)) = &window.entry
                && *scan == scanned_at
                && at.elapsed() < std::time::Duration::from_secs(300)
            {
                return value.clone();
            }
            window.loading.get_or_insert_with(Default::default).clone()
        };
        // The initializer owns publication, so a waiter that saw a newer
        // scan cannot re-label an earlier report as having used that scan.
        flight
            .get_or_init(|| async {
                let value = report.await;
                let mut state = window.lock().unwrap_or_else(|e| e.into_inner());
                if matches!(value, Answer::Body(StatusCode::OK, _)) {
                    state.entry = Some((scanned_at, std::time::Instant::now(), value.clone()));
                }
                state.loading = None;
                value
            })
            .await
            .clone()
    }
}

fn overview_days(query: Option<&str>) -> u32 {
    form_urlencoded::parse(query.unwrap_or("").as_bytes())
        .find(|(key, _)| key == "window")
        .map_or(
            RING_DAYS,
            |(_, value)| {
                if value == "90d" { 90 } else { RING_DAYS }
            },
        )
}

async fn history(State(s): State<Arc<AppState>>, method: Method, uri: Uri) -> Response {
    let days = overview_days(uri.query());
    let refresh = crate::routes::param(&uri, "refresh").as_deref() == Some("1");
    let scanned_at = s.result.read().await.scanned_at;
    let a = s
        .history
        .load(days, scanned_at, refresh, async {
            let raw = match config(&s).await {
                Ok(raw) => raw,
                Err((status, crate::routes::BunJson(body))) => return Answer::Body(status, body),
            };
            let repos = s.result.read().await.repos.clone();
            history_answer(
                &raw,
                &home(),
                crate::harnesses::which,
                &repos,
                now_ms() as f64,
                days,
            )
            .await
        })
        .await;
    bun_reply(a, method, uri).await
}

pub(crate) async fn history_context(
    s: &AppState,
    repo: &Repo,
) -> Result<(String, String), (StatusCode, String)> {
    let scanned_at = s.result.read().await.scanned_at;
    let raw = match config(s).await {
        Ok(raw) => raw,
        Err((status, crate::routes::BunJson(body))) => {
            return Err((
                status,
                body.get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("config error")
                    .to_string(),
            ));
        }
    };
    let repos = s.result.read().await.repos.clone();
    let configured = history_bin(&raw).map(str::to_owned);
    let base = home();
    let located = tokio::task::spawn_blocking(move || {
        locate_history(configured.as_deref(), &crate::harnesses::which, &base)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let report = s
        .history
        .load(RING_DAYS, scanned_at, false, async {
            history_answer(
                &raw,
                &home(),
                crate::harnesses::which,
                &repos,
                now_ms() as f64,
                RING_DAYS,
            )
            .await
        })
        .await;
    let body = match report {
        Answer::Body(StatusCode::OK, v) => v,
        Answer::Body(status, v) => {
            return Err((
                status,
                v.get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("history unavailable")
                    .to_string(),
            ));
        }
        Answer::NotPorted => {
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "claude-history is not available".into(),
            ));
        }
    };
    if body.get("available").and_then(Value::as_bool) != Some(true) {
        let reason = body
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("claude-history is not available")
            .to_string();
        return Err((StatusCode::SERVICE_UNAVAILABLE, reason));
    }
    let bin = located
        .map_err(|_| (StatusCode::SERVICE_UNAVAILABLE, "claude-history is not available".into()))?;
    let project = body
        .get("repos")
        .and_then(|r| r.get(&repo.id))
        .and_then(|h| h.get("project"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                "no Claude sessions recorded for this repo".to_string(),
            )
        })?
        .to_string();
    Ok((bin, project))
}

pub(crate) async fn ranger_harness_share(s: &AppState) -> Option<String> {
    use canopy_core::harnessshare::{
        HARNESS_SHARE_MAX, WEEKS, cards_of, harness_slot, harness_weeks,
    };
    let (repos, scanned) = {
        let board = s.result.read().await;
        (board.repos.clone(), board.scanned_at)
    };
    let report = s
        .history
        .load(RING_DAYS, scanned, false, async {
            let raw = (s.config)().map(|c| c.raw).unwrap_or_default();
            history_answer(
                &raw,
                &home(),
                crate::harnesses::which,
                &repos,
                now_ms() as f64,
                RING_DAYS,
            )
            .await
        })
        .await;
    let Answer::Body(StatusCode::OK, history) = report else {
        return None;
    };
    let rows: Vec<_> = repos
        .iter()
        .filter_map(|repo| serde_json::to_value(repo).ok())
        .collect();
    harness_slot(
        &harness_weeks(Some(&history), &cards_of(&rows), WEEKS),
        HARNESS_SHARE_MAX,
    )
}

/* ---------- clips ---------- */

/// `GET /api/clips[?ids=a,b]`: the clips past neither the age nor the cap,
/// newest first; with `ids`, only those.
#[cfg(test)]
pub fn clips_answer(config_dir: &str, query: &str, now: f64) -> Answer {
    let raw = match read_text(&join(config_dir, "clips.json")) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::from("[]"),
        Err(_) => return Answer::NotPorted,
    };
    let all = serde_json::from_str::<Value>(&raw)
        .map(|v| parse_clips(&v))
        .unwrap_or_default();
    let (kept, _) = prune_clips(&all, now, CLIP_FILES_BUDGET);
    let want: Option<Vec<String>> = form_urlencoded::parse(query.as_bytes())
        .find(|(k, _)| k == "ids")
        .map(|(_, v)| {
            v.split(',')
                .filter(|id| is_clip_id(id))
                .map(String::from)
                .collect()
        });
    let clips: Vec<Value> = match want {
        Some(ids) => kept
            .into_iter()
            .filter(|c| {
                c["id"]
                    .as_str()
                    .is_some_and(|id| ids.iter().any(|w| w == id))
            })
            .collect(),
        None => kept,
    };
    Answer::Body(StatusCode::OK, json!({ "clips": clips }))
}

/* ---------- secrets ---------- */

/// `PIN` in core/secretlocal.ts: a raw ed25519 key in base64, 32 bytes.
pub(super) fn is_pin(v: &str) -> bool {
    let b = v.as_bytes();
    b.len() == 44
        && b[43] == b'='
        && b[..43]
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'+' || *c == b'/')
}

/* ---------- ranger ---------- */

/// What the ranger's info reads beyond its own folder.
pub struct RangerHere<'a> {
    pub config_dir: &'a str,
    pub root: &'a str,
    pub backend: &'a str,
    /// `claudeHome()`: `CLAUDE_CONFIG_DIR`, else `~/.claude`
    pub claude_home: &'a str,
    /// whether a broker is configured (`chan.cfg !== null`)
    pub broker: bool,
}

#[cfg(test)]
fn ranger_wakes(config_dir: &str) -> Vec<Value> {
    read_json(&join(config_dir, "ranger/wakes.json"))
        .as_ref()
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(canopy_core::ranger::parse_wake)
                .collect()
        })
        .unwrap_or_default()
}

/// `RangerHub.info()` on a backend without tmux, as `start` leaves it:
/// off, or `no-tmux` when turned on; never running, so no transcript size,
/// start, retry or viewer.
#[cfg(test)]
fn ranger_answer(raw: &Value, here: &RangerHere) -> Answer {
    let settings = canopy_core::ranger::normalize_ranger(raw.get("ranger"));
    let rec = canopy_core::ranger::parse_record(
        read_json(&join(here.config_dir, "ranger/state.json")).as_ref(),
    );
    let mut view = crate::ranger::supervisor::Supervisor::new(settings.clone()).view;
    if settings["on"] == true {
        view.state = "no-tmux";
    }
    let contested = telegram_contested(here.claude_home);
    ranger_info(
        settings,
        &rec,
        view,
        here,
        ranger_wakes(here.config_dir),
        Vec::new(),
        contested,
    )
}

/// `telegramInUserSettings()`: whether user settings at `home` enable the
/// Telegram plugin for every session.
fn telegram_contested(home: &str) -> bool {
    read_json(&join(home, "settings.json")).is_some_and(|s| {
        s.get("enabledPlugins").and_then(|p| p.get(TELEGRAM_PLUGIN)) == Some(&Value::Bool(true))
    })
}

/// The same at `claudeHome()`, where the hub reads it.
pub(crate) fn telegram_in_user_settings() -> bool {
    telegram_contested(&claude_home())
}

fn ranger_info(
    settings: Value,
    rec: &Value,
    view: crate::ranger::supervisor::View,
    here: &RangerHere,
    wakes: Vec<Value>,
    viewers: Vec<String>,
    contested: bool,
) -> Answer {
    let dir = join(here.config_dir, "ranger");
    let on = settings["on"] == Value::Bool(true);
    let home = if settings["home"] == "root" {
        here.root.to_string()
    } else {
        join(&dir, "home")
    };
    let mut info = Map::new();
    info.insert("on".into(), json!(on));
    info.insert("state".into(), json!(view.state));
    if let Some(why) = view.why {
        info.insert("why".into(), json!(why));
    }
    info.insert("term".into(), json!(ranger_term_id(here.backend)));
    info.insert("handle".into(), json!(ranger_handle(&settings)));
    info.insert("backend".into(), json!(here.backend));
    info.insert("root".into(), json!(here.root));
    info.insert("home".into(), json!(home));
    info.insert("session".into(), rec["session"].clone());
    // the transcript and its size only once the hub has read a size, both
    // right after the session, in the hub's key order
    match (view.bytes, rec["session"].as_str()) {
        (Some(size), Some(session)) => {
            let folder =
                canopy_core::sessions::project_folder(rec["home"].as_str().unwrap_or(here.root));
            let path = std::path::Path::new(here.claude_home)
                .join("projects")
                .join(folder)
                .join(format!("{session}.jsonl"));
            info.insert("transcript".into(), json!(path));
            info.insert("transcriptBytes".into(), json!(size));
        }
        _ => {
            info.insert("transcript".into(), Value::Null);
        }
    }
    if let Some(at) = rec.get("sessionAt") {
        info.insert("sessionAt".into(), at.clone());
    }
    if view.live
        && let Some(at) = rec.get("startedAt")
    {
        info.insert("startedAt".into(), at.clone());
    }
    if let Some(at) = view.retry_at {
        info.insert("retryAt".into(), json!(at));
    }
    info.insert(
        "fails".into(),
        rec.get("fails").cloned().unwrap_or(json!(0)),
    );
    info.insert("restarts".into(), json!(view.restarts));
    if let Some(at) = rec.get("exitedAt") {
        let code = rec.get("exitCode").cloned().unwrap_or(Value::Null);
        info.insert("lastExit".into(), json!({ "at": at, "code": code }));
    }
    let telegram = match (settings["telegram"] == Value::Bool(true), contested) {
        (false, _) => "off",
        (true, true) => "contested",
        (true, false) => "owned",
    };
    info.insert("telegram".into(), json!(telegram));
    info.insert("settings".into(), settings);
    info.insert("wakes".into(), Value::Array(wakes));
    info.insert("viewers".into(), json!(viewers));
    info.insert("broker".into(), json!(here.broker));
    Answer::Body(StatusCode::OK, Value::Object(info))
}

/// `claudeHome()`: `CLAUDE_CONFIG_DIR` when it is not empty, else `~/.claude`.
pub(crate) fn claude_home() -> String {
    std::env::var("CLAUDE_CONFIG_DIR")
        .ok()
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| join(&home(), ".claude"))
}

const RANGER_UNAVAILABLE: &str =
    "the ranger's settings and wakes could not be read; see the server log";

/// The info for an answer: the supervisor's state now, or what it last told
/// while a launch holds it.
async fn current_ranger(s: &AppState, wakes: Vec<Value>) -> Answer {
    let snapshot = s.ranger.snapshot().await;
    ranger_answer_of(s, snapshot, wakes).await
}

async fn ranger_answer_of(
    s: &AppState,
    snapshot: crate::ranger::supervisor::Snapshot,
    wakes: Vec<Value>,
) -> Answer {
    let crate::ranger::supervisor::Snapshot {
        settings,
        record: rec,
        mut view,
    } = snapshot;
    if !s.gates.tmux && view.state == "starting" {
        view.state = "no-tmux";
    }
    let backend = s.ranger.backend.clone();
    let term = &s.ranger.term;
    let viewers = s
        .shells
        .get()
        .map(|t| t.ranger_viewers(term, s))
        .unwrap_or_default();
    let contested = s
        .ranger
        .contested
        .load(std::sync::atomic::Ordering::Acquire);
    let (dir, root, broker) = (s.config_dir.clone(), s.root.clone(), s.gates.chan);
    blocking(move || {
        ranger_info(
            settings,
            &rec,
            view,
            &RangerHere {
                config_dir: &dir,
                root: &root,
                backend: &backend,
                claude_home: &claude_home(),
                broker,
            },
            wakes,
            viewers,
            contested,
        )
    })
    .await
}

/// `tell()` from outside the supervisor: only a holder of the supervisor
/// tells (`Supervisor::tell`), so frames keep the order the states came in.
pub(crate) async fn tell_ranger(s: &AppState) {
    s.ranger.supervisor.lock().await.tell(s).await;
}

/// The `ranger` frame for what the supervisor holds, only when something in
/// it changed, and the health check it feeds.
pub(crate) async fn tell_snapshot(s: &AppState, snapshot: crate::ranger::supervisor::Snapshot) {
    let Ok(wakes) = s.ranger.wakes.list().await else {
        return;
    };
    if let Answer::Body(StatusCode::OK, ranger) = ranger_answer_of(s, snapshot, wakes).await {
        let mut told = s.ranger.told.lock().unwrap_or_else(|e| e.into_inner());
        if told.as_ref() != Some(&ranger) {
            let _ = s
                .events
                .send(json!({"type":"ranger","ranger":&ranger}).to_string());
            if let Some(health) = s.health.get() {
                health.hub.report(
                    "canopy:ranger",
                    crate::health::ranger_result(
                        ranger["on"] == true,
                        ranger["state"].as_str().unwrap_or("off"),
                        ranger["why"].as_str(),
                    ),
                );
            }
            *told = Some(ranger);
        }
    }
}

async fn ranger(
    State(s): State<Arc<AppState>>,
    method: Method,
    uri: Uri,
    caller: Option<axum::Extension<crate::gate::GateCaller>>,
    body: axum::body::Bytes,
) -> Response {
    let error = |status, message: &str| (status, Json(json!({"error":message}))).into_response();
    let Ok(wakes) = s.ranger.wakes.list().await else {
        return error(StatusCode::SERVICE_UNAVAILABLE, RANGER_UNAVAILABLE);
    };
    if uri.path() == "/api/ranger/wakes" {
        match method {
            Method::GET => return Json(wakes).into_response(),
            Method::POST => {
                let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let from = caller
                    .as_ref()
                    .and_then(|c| c.0.0.as_ref())
                    .filter(|c| c.kind == canopy_auth::rights::CallerKind::Run)
                    .map(|c| c.run.as_deref().unwrap_or(""));
                match s
                    .ranger
                    .wakes
                    .add(&body, from, &s.ranger.backend, |id| {
                        s.runs.runner.get(id).is_some()
                    })
                    .await
                {
                    Ok(w) => {
                        tell_ranger(&s).await;
                        if w["run"].is_string() {
                            let state = s.clone();
                            tokio::spawn(async move { crate::ranger::deliver(&state, None).await });
                        }
                        return (StatusCode::CREATED, Json(w)).into_response();
                    }
                    Err(e) => {
                        return error(
                            StatusCode::from_u16(e.status)
                                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                            &e.message,
                        );
                    }
                }
            }
            Method::DELETE => {
                let id = crate::routes::param(&uri, "id").unwrap_or_default();
                if let Err(e) = s.ranger.wakes.remove(&id).await {
                    return error(
                        StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                        &e.message,
                    );
                }
                tell_ranger(&s).await;
                let Ok(remaining) = s.ranger.wakes.list().await else {
                    return error(StatusCode::SERVICE_UNAVAILABLE, RANGER_UNAVAILABLE);
                };
                return reply(current_ranger(&s, remaining).await, method, uri).await;
            }
            _ => return error(StatusCode::NOT_FOUND, "not found"),
        }
    }
    use crate::ranger::supervisor::Launch;
    // the state a change left, read before the next request takes the supervisor
    let mut after = None;
    match (method.as_str(), uri.path()) {
        ("GET", "/api/ranger") => {}
        ("POST", "/api/ranger") => {
            let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
            match crate::ranger::supervisor::patch(&s, &body).await {
                Ok(left) => after = Some(left),
                Err((code, message)) => {
                    return error(
                        StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                        &message,
                    );
                }
            }
            s.ranger.changed.notify_one();
        }
        ("POST", "/api/ranger/restart" | "/api/ranger/fresh") => {
            let kind = if uri.path().ends_with("/fresh") {
                Launch::Fresh
            } else {
                Launch::Restart
            };
            let mut runtime = s.ranger.supervisor.lock().await;
            if runtime.settings["on"] != true {
                return error(StatusCode::CONFLICT, "the ranger is off; turn it on first");
            }
            if let Err(e) = runtime.launch(&s, kind).await {
                return error(StatusCode::INTERNAL_SERVER_ERROR, &e);
            }
            after = Some(runtime.publish(&s.ranger).await);
            drop(runtime);
            s.ranger.changed.notify_one();
        }
        _ => return error(StatusCode::NOT_FOUND, "not found"),
    }
    let wakes = s.ranger.wakes.list().await.unwrap_or(wakes);
    let answer = match after {
        Some(left) => ranger_answer_of(&s, left, wakes).await,
        None => current_ranger(&s, wakes).await,
    };
    reply(answer, method, uri).await
}

/* ---------- kit ---------- */

/// `kitPath()`: `CANOPY_KIT` (empty counts as set, as `??` has it), else
/// `~/.claude/kit.json`.
pub(crate) fn kit_path() -> String {
    env_raw("CANOPY_KIT").unwrap_or_else(|| join(&home(), ".claude/kit.json"))
}

/// `GET /api/kit` once the scan has read kit.json: the error the Bun server
/// keeps when the file is not there, and 501 for any other.
#[cfg(test)]
pub fn kit_answer(path: &str) -> Answer {
    // a path Bun would name otherwise than as given is not answered
    if !path.starts_with('/') || normalize(path) != path {
        return Answer::NotPorted;
    }
    match std::fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let error = format!("kit.json: ENOENT: no such file or directory, open '{path}'");
            Answer::Body(
                StatusCode::OK,
                json!({
                    "ok": false,
                    "error": error,
                    "machines": [],
                    "cells": [],
                    "loadouts": { "base": [], "loadouts": [], "errors": [error], "servers": [] },
                }),
            )
        }
        _ => Answer::NotPorted,
    }
}

#[cfg(test)]
#[allow(dead_code)]
async fn kit(method: Method, uri: Uri) -> Response {
    let a = blocking(move || kit_answer(&kit_path())).await;
    reply(a, method, uri).await
}

/* ---------- worktrees ---------- */

#[cfg(test)]
use crate::routes::has_json;

#[cfg(test)]
fn root_holds_work(root: &str) -> bool {
    let Ok(keys) = std::fs::read_dir(root) else {
        return false;
    };
    for key in keys.flatten() {
        let key = key.path();
        let Ok(entries) = std::fs::read_dir(&key) else {
            continue;
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            // stat, not lstat: a link to a folder counts, as `listRunTreeDirs` has it
            if std::fs::metadata(e.path()).is_ok_and(|m| m.is_dir()) {
                return true;
            }
            if name == WARM_RECORD
                && !read_text(&e.path().to_string_lossy()).is_ok_and(|t| holds_nothing(&t))
            {
                return true;
            }
        }
    }
    false
}

/// `GET /api/worktrees` (`WarmPool.info`) while nothing is held: each local
/// repo with its count from the config, its gates file's `warm`, and no
/// runs, warm trees, refill, fails or orphans; the root and its volume's
/// free bytes.
#[cfg(test)]
pub fn worktrees_answer(raw: &Value, config_dir: &str, repos: &[Repo]) -> Answer {
    let local: Vec<&Repo> = repos
        .iter()
        .filter(|r| r.host.is_none() && r.path.starts_with('/'))
        .collect();
    let root = resolve(&join(config_dir, "worktrees"));
    let root_there = std::fs::metadata(&root).is_ok_and(|m| m.is_dir());
    if has_json(&join(config_dir, "landing/runs"))
        || root_holds_work(&root)
        || (!root_there && !local.is_empty())
        || local.iter().any(|r| warm_for(raw, &r.path) > 0.0)
    {
        return Answer::NotPorted;
    }
    let mut out = vec![];
    for r in local {
        let gates = match read_gates(&r.path) {
            Ok(g) => g,
            Err(e) if e.unheld => return Answer::NotPorted,
            Err(e) => {
                return Answer::Body(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": e.message }),
                );
            }
        };
        let mut repo = Map::new();
        repo.insert("repoId".into(), json!(r.id));
        repo.insert("repoPath".into(), json!(r.path));
        repo.insert("want".into(), json!(0));
        if let Some(w) = gates.get("warm") {
            repo.insert("fileWarm".into(), w.clone());
        }
        repo.insert("runs".into(), json!([]));
        repo.insert("warm".into(), json!([]));
        repo.insert("refilling".into(), Value::Null);
        repo.insert("fails".into(), json!([]));
        repo.insert("orphans".into(), json!([]));
        out.push(Value::Object(repo));
    }
    let free = free_bytes(&root).unwrap_or(0.0);
    Answer::Body(
        StatusCode::OK,
        json!({ "root": root, "free": canopy_core::js::num(free), "repos": out }),
    )
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/history", read(history))
        .merge(crate::secret_writer::routes())
        .route("/api/ranger", axum::routing::any(ranger))
        .route("/api/ranger/", axum::routing::any(ranger))
        .route("/api/ranger/restart", axum::routing::any(ranger))
        .route("/api/ranger/fresh", axum::routing::any(ranger))
        .route("/api/ranger/wakes", axum::routing::any(ranger))
        .route("/api/ranger/{*rest}", axum::routing::any(ranger))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn archive_reports_share_in_flight_reads_and_respect_refresh_scans_and_windows() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let cache = HistoryCache::default();
        let reports = AtomicU32::new(0);
        let load = |days, scan, force| {
            cache.load(days, scan, force, async {
                let sequence = reports.fetch_add(1, Ordering::SeqCst) + 1;
                tokio::task::yield_now().await;
                Answer::Body(StatusCode::OK, json!(sequence))
            })
        };
        let first = load(30, 100, false).await;
        assert_eq!(first, load(30, 100, false).await);
        let (fresh, concurrent) = tokio::join!(load(30, 100, true), load(30, 100, true));
        assert_ne!(first, fresh);
        assert_eq!(fresh, concurrent);
        assert_eq!(fresh, load(30, 100, false).await);
        assert_ne!(fresh, load(30, 101, false).await);
        assert_ne!(fresh, load(90, 101, false).await);
        assert_eq!(reports.load(Ordering::SeqCst), 4);
    }

    use std::os::unix::fs::PermissionsExt;

    fn body(a: Answer) -> Value {
        match a {
            Answer::Body(StatusCode::OK, v) => v,
            other => panic!("not a 200: {other:?}"),
        }
    }

    fn dir() -> (tempfile::TempDir, String) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().to_str().unwrap().to_string();
        (d, p)
    }

    fn write(path: &str, text: &str) {
        let p = std::path::Path::new(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[tokio::test]
    async fn history_without_a_cli_says_why_and_an_available_cli_builds_the_overview() {
        let (_d, home) = dir();
        let none = |_: &str| -> Option<String> { None };
        let a = body(history_answer(&json!({}), &home, none, &[], 1_764_300_000_000.0, 30).await);
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            format!(
                r#"{{"available":false,"reason":"{}","fetchedAt":1764300000000}}"#,
                canopy_core::history::NOT_FOUND
            )
        );
        let missing = json!({ "historyBin": "/nope/claude-history" });
        assert_eq!(
            body(history_answer(&missing, &home, none, &[], 1.0, 30).await)["reason"],
            "historyBin in config points at /nope/claude-history, which does not exist"
        );
        let bin = join(&home, "claude-history");
        write(&bin, "#!/bin/sh\nprintf '%s\\n' '[]'\n");
        let mut mode = std::fs::metadata(&bin).unwrap().permissions();
        mode.set_mode(0o755);
        std::fs::set_permissions(&bin, mode).unwrap();
        let available =
            body(history_answer(&json!({ "historyBin": bin }), &home, none, &[], 1.0, 30).await);
        assert_eq!(available["available"], true);
        assert_eq!(available["days"].as_array().unwrap().len(), 30);
        assert_eq!(overview_days(Some("window=90d")), 90);
        assert_eq!(overview_days(Some("window=30d")), 30);
    }

    #[test]
    fn clips_are_read_back_pruned_and_picked_by_id() {
        let (_d, cfg) = dir();
        assert_eq!(body(clips_answer(&cfg, "", 1.0)), json!({ "clips": [] }));
        let now = 100.0 * 86_400_000.0;
        let old = now - 15.0 * 86_400_000.0;
        write(
            &join(&cfg, "clips.json"),
            &json!([
                { "id": "c-aaaaaaaa", "text": "old", "source": "cli", "at": old },
                { "id": "c-bbbbbbbb", "text": "pinned", "source": "page", "at": old, "pinned": true },
                { "id": "c-cccccccc", "text": "new", "source": "clipboard", "at": now - 1.0 },
                { "id": "bad", "text": "x", "source": "cli", "at": now },
            ])
            .to_string(),
        );
        let all = body(clips_answer(&cfg, "", now));
        let ids: Vec<&str> = all["clips"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["c-cccccccc", "c-bbbbbbbb"]);
        assert_eq!(all["clips"][0]["source"], "device");
        let some = body(clips_answer(&cfg, "ids=c-bbbbbbbb,c-aaaaaaaa,nope", now));
        assert_eq!(some["clips"].as_array().unwrap().len(), 1);
        assert_eq!(some["clips"][0]["id"], "c-bbbbbbbb");
        assert_eq!(
            body(clips_answer(&cfg, "ids=", now)),
            json!({ "clips": [] })
        );
        // a file that is not JSON is no clips
        write(&join(&cfg, "clips.json"), "{nope");
        assert_eq!(body(clips_answer(&cfg, "", now)), json!({ "clips": [] }));
        // one that will not read is the Bun server's 500, in Node's words
        std::fs::remove_file(join(&cfg, "clips.json")).unwrap();
        std::fs::create_dir(join(&cfg, "clips.json")).unwrap();
        assert_eq!(clips_answer(&cfg, "", now), Answer::NotPorted);
    }

    #[tokio::test]
    async fn unpinned_reader_reports_the_key_and_gate_url() {
        let (_dir, cfg) = dir();
        write(&join(&cfg, "secrets-key.age"), "wrapped");
        let reader = SecretReader::with_keeper(&cfg, None);
        reader.start().await;
        let info = reader.info("mini", "");
        assert_eq!(info["gate"], "/?view=secrets");
        assert_eq!(info["lock"], "locked");
        assert!(
            info["error"]
                .as_str()
                .unwrap()
                .contains("canopy secrets pin")
        );
        assert_eq!(info["head"], Value::Null);
    }

    fn here<'a>(cfg: &'a str, claude: &'a str) -> RangerHere<'a> {
        RangerHere {
            config_dir: cfg,
            root: "/home/eric/dev",
            backend: "mini",
            claude_home: claude,
            broker: false,
        }
    }

    #[test]
    fn the_ranger_without_tmux_is_off_until_turned_on_and_then_no_tmux() {
        let (_d, cfg) = dir();
        let (_c, claude) = dir();
        let off = body(ranger_answer(&json!({}), &here(&cfg, &claude)));
        assert_eq!(
            serde_json::to_string(&off).unwrap(),
            format!(
                r#"{{"on":false,"state":"off","term":"{}","handle":"ranger","backend":"mini","root":"/home/eric/dev","home":"{cfg}/ranger/home","session":null,"transcript":null,"fails":0,"restarts":0,"telegram":"off","settings":{{"on":false,"profile":null,"handle":null,"telegram":false,"fresh":{{"daily":"04:00","maxMb":25}},"home":"own"}},"wakes":[],"viewers":[],"broker":false}}"#,
                ranger_term_id("mini")
            )
        );
        let raw = json!({ "ranger": { "on": true, "telegram": true, "home": "root", "handle": "ranger-mini" } });
        write(
            &join(&cfg, "ranger/state.json"),
            r#"{"session":"0123abcd-0123-0123-0123-0123456789ab","sessionAt":5,"exitedAt":9,"exitCode":1,"fails":2}"#,
        );
        write(
            &join(&cfg, "ranger/wakes.json"),
            r#"[{"id":"0000000a","by":"eric","prompt":"morning","created":1,"cron":"0 8 * * *","next":2},{"id":"bad"}]"#,
        );
        write(
            &join(&claude, "settings.json"),
            &json!({ "enabledPlugins": { TELEGRAM_PLUGIN: true } }).to_string(),
        );
        let on = body(ranger_answer(&raw, &here(&cfg, &claude)));
        assert_eq!(on["state"], "no-tmux");
        assert_eq!(on["handle"], "ranger-mini");
        assert_eq!(on["home"], "/home/eric/dev");
        assert_eq!(on["session"], "0123abcd-0123-0123-0123-0123456789ab");
        assert_eq!(on["sessionAt"], 5);
        assert_eq!(on["fails"], 2);
        assert_eq!(on["lastExit"], json!({ "at": 9, "code": 1 }));
        assert_eq!(on["telegram"], "contested");
        assert_eq!(on["wakes"].as_array().unwrap().len(), 1);
        assert_eq!(on.get("startedAt"), None);
    }

    #[test]
    fn a_read_transcript_size_follows_the_transcript_as_the_hub_orders_it() {
        let (_d, cfg) = dir();
        let (_c, claude) = dir();
        let settings = canopy_core::ranger::normalize_ranger(Some(&json!({ "on": true })));
        let rec = json!({ "session": "0123abcd-0123-0123-0123-0123456789ab", "sessionAt": 5, "startedAt": 6, "home": "/home/eric/dev" });
        let mut view = crate::ranger::supervisor::Supervisor::new(settings.clone()).view;
        view.state = "running";
        view.live = true;
        view.bytes = Some(19);
        let info = body(ranger_info(
            settings.clone(),
            &rec,
            view.clone(),
            &here(&cfg, &claude),
            Vec::new(),
            Vec::new(),
            false,
        ));
        let keys: Vec<&str> = info
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        // Bun's info(): transcriptBytes right after transcript, never last
        let order = "on state term handle backend root home session transcript transcriptBytes \
                     sessionAt startedAt fails restarts telegram settings wakes viewers broker";
        assert_eq!(keys, order.split_whitespace().collect::<Vec<_>>());
        assert_eq!(
            info["transcript"],
            format!("{claude}/projects/-home-eric-dev/0123abcd-0123-0123-0123-0123456789ab.jsonl")
        );
        assert_eq!(info["transcriptBytes"], 19);
        // with no size read yet there is no size and no path
        view.bytes = None;
        let unread = body(ranger_info(
            settings,
            &rec,
            view,
            &here(&cfg, &claude),
            Vec::new(),
            Vec::new(),
            false,
        ));
        assert_eq!(unread["transcript"], Value::Null);
        assert_eq!(unread.get("transcriptBytes"), None);
    }

    #[test]
    fn telegram_reads_as_contested_from_what_the_hub_last_read_of_user_settings() {
        let (_d, cfg) = dir();
        let (_c, claude) = dir();
        assert!(!telegram_contested(&claude));
        write(
            &join(&claude, "settings.json"),
            &json!({ "enabledPlugins": { TELEGRAM_PLUGIN: true } }).to_string(),
        );
        assert!(telegram_contested(&claude));
        // the info says what it is handed, not what the file says now: the
        // hub reads the file at start, on a settings change and each fresh check
        let settings =
            canopy_core::ranger::normalize_ranger(Some(&json!({ "on": true, "telegram": true })));
        let view = crate::ranger::supervisor::Supervisor::new(settings.clone()).view;
        let rec = json!({ "session": null });
        for (contested, word) in [(false, "owned"), (true, "contested")] {
            let info = body(ranger_info(
                settings.clone(),
                &rec,
                view.clone(),
                &here(&cfg, &claude),
                Vec::new(),
                Vec::new(),
                contested,
            ));
            assert_eq!(info["telegram"], word);
        }
    }

    #[test]
    fn kit_json_not_there_is_the_scans_error_and_any_other_is_not_answered_here() {
        let (_d, home) = dir();
        let path = format!("{home}/.claude/kit.json");
        let a = body(kit_answer(&path));
        let error = format!("kit.json: ENOENT: no such file or directory, open '{path}'");
        assert_eq!(
            a,
            json!({ "ok": false, "error": error, "machines": [], "cells": [], "loadouts": { "base": [], "loadouts": [], "errors": [error], "servers": [] } })
        );
        write(&path, "{}");
        assert_eq!(kit_answer(&path), Answer::NotPorted);
        assert_eq!(kit_answer("kit.json"), Answer::NotPorted);
        assert_eq!(kit_answer(""), Answer::NotPorted);
        assert_eq!(
            kit_answer(&format!("{home}/x/../kit.json")),
            Answer::NotPorted
        );
    }

    fn repo(id: &str, path: &str) -> Repo {
        Repo {
            id: id.into(),
            name: id.into(),
            path: path.into(),
            ..Default::default()
        }
    }

    #[test]
    fn the_worktrees_listing_while_nothing_is_held() {
        let (_d, cfg) = dir();
        let (_r, repos) = dir();
        let app = join(&repos, "app");
        let web = join(&repos, "web");
        write(
            &join(&app, ".canopy/gates.json"),
            r#"{"gates":[],"warm":1}"#,
        );
        std::fs::create_dir_all(&web).unwrap();
        let list = vec![
            repo("app", &app),
            repo("web", &web),
            Repo {
                host: Some("mini".into()),
                ..repo("far", "/srv/far")
            },
        ];
        // no root, and local repos: the Bun server holding the lock makes it
        assert_eq!(worktrees_answer(&json!({}), &cfg, &list), Answer::NotPorted);
        std::fs::create_dir_all(join(&cfg, "worktrees")).unwrap();
        let a = body(worktrees_answer(&json!({}), &cfg, &list));
        assert_eq!(a["root"], join(&cfg, "worktrees"));
        assert!(a["free"].as_f64().is_some_and(|n| n > 0.0));
        assert_eq!(
            a["repos"],
            json!([
                { "repoId": "app", "repoPath": app, "want": 0, "fileWarm": 1, "runs": [], "warm": [], "refilling": null, "fails": [], "orphans": [] },
                { "repoId": "web", "repoPath": web, "want": 0, "runs": [], "warm": [], "refilling": null, "fails": [], "orphans": [] },
            ])
        );
        // an empty record, as a lock holder's adopt leaves one, holds nothing
        write(
            &join(&cfg, "worktrees/app-1234abcd/warm.json"),
            r#"{"trees":[],"fails":[]}"#,
        );
        assert!(matches!(
            worktrees_answer(&json!({}), &cfg, &list),
            Answer::Body(StatusCode::OK, _)
        ));
        // no repo at all needs no root
        assert!(matches!(
            worktrees_answer(&json!({}), "/no/such/config", &[]),
            Answer::Body(StatusCode::OK, _)
        ));
    }

    #[test]
    fn the_worktrees_listing_is_not_answered_while_anything_is_held() {
        let (_d, cfg) = dir();
        let (_r, repos) = dir();
        let app = join(&repos, "app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(join(&cfg, "worktrees")).unwrap();
        let list = vec![repo("app", &app)];
        let held = |f: &dyn Fn()| {
            f();
            assert_eq!(worktrees_answer(&json!({}), &cfg, &list), Answer::NotPorted);
        };
        // a repo this machine keeps warm trees for
        let mut warm = Map::new();
        warm.insert(app.clone(), json!(1));
        assert_eq!(
            worktrees_answer(&json!({ "warm": warm }), &cfg, &list),
            Answer::NotPorted
        );
        // a warm record with a fail in it
        held(&|| {
            write(
                &join(&cfg, "worktrees/app-1/warm.json"),
                r#"{"trees":[],"fails":[{"dir":"x"}]}"#,
            )
        });
        std::fs::remove_dir_all(join(&cfg, "worktrees/app-1")).unwrap();
        // a run's tree or a warm slot under a repo's key
        held(&|| std::fs::create_dir_all(join(&cfg, "worktrees/app-1/r-1")).unwrap());
        std::fs::remove_dir_all(join(&cfg, "worktrees/app-1")).unwrap();
        // a landing run on record
        held(&|| write(&join(&cfg, "landing/runs/r-1.json"), "{}"));
        std::fs::remove_dir_all(join(&cfg, "landing")).unwrap();
        write(&join(&app, ".canopy/gates.json"), "{");
        assert_eq!(
            worktrees_answer(&json!({}), &cfg, &list),
            Answer::Body(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": ".canopy/gates.json is not JSON: JSON Parse error: Expected '}'"})
            )
        );
        held(&|| write(&join(&app, ".canopy/gates.json"), "😀"));
        write(&join(&app, ".canopy/gates.json"), "[]");
        assert_eq!(
            worktrees_answer(&json!({}), &cfg, &list),
            Answer::Body(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": ".canopy/gates.json must be an object" })
            )
        );
    }
}
