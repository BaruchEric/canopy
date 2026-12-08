//! Web Push hub and `/api/push*` routes (`src/server/push.ts`, FR-042).

use axum::{
    Extension, Router,
    body::Bytes,
    extract::State,
    http::{StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use canopy_auth::rights::CallerKind;
use canopy_core::{
    health::ProbeResult,
    pathx::join,
    push::{
        PUSH_BYTES, PUSH_DEBOUNCE, PUSH_PRESENT_HOLD, PUSH_PRESENT_WINDOW, PUSH_QUIET, PUSH_SUBS,
        PUSH_TTL, PushEntryView, PushGuard, PushInput, PushNote, PushSubscription, after_send,
        entry_view, is_stale, parse_subscribe, push_due, push_guard, push_payload, push_snapshot,
        test_note, with_subscription,
    },
    types::now_ms,
    webpush::{
        Jwk, PushOutcome, VapidPair, b64url, build_push, generate_vapid, outcome_of, raw_public_key,
    },
};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    future::Future,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::Path,
    pin::Pin,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::task::JoinHandle;

use crate::{app::AppState, gate::GateCaller, routes::param};

const RETRY_MAX_MS: u64 = 60_000;
pub(crate) const PUSH_CHECK: &str = "canopy:push";

pub type PushFetchFn = Arc<
    dyn Fn(
            String,
            BTreeMap<String, String>,
            Vec<u8>,
        ) -> Pin<Box<dyn Future<Output = Result<(u16, Option<String>), String>> + Send>>
        + Send
        + Sync,
>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VapidFile {
    public_key: Jwk,
    private_key: Jwk,
    subject: String,
    created_at: i64,
}

fn is_valid_vapid(v: &Value) -> bool {
    let Some(o) = v.as_object() else {
        return false;
    };
    let jwk = |k: Option<&Value>| {
        k.and_then(Value::as_object).is_some_and(|m| {
            m.get("kty").and_then(Value::as_str) == Some("EC")
                && m.get("x").and_then(Value::as_str).is_some()
        })
    };
    jwk(o.get("publicKey"))
        && jwk(o.get("privateKey"))
        && o.get("privateKey")
            .and_then(|p| p.get("d"))
            .and_then(Value::as_str)
            .is_some()
        && o.get("createdAt").and_then(Value::as_f64).is_some()
}

struct Inner {
    vapid: Option<VapidFile>,
    key_error: Option<String>,
    subs: Vec<PushSubscription>,
    guard: Option<PushGuard>,
    epoch: u64,
    last_error: Option<String>,
    page_at: i64,
    stopped: bool,
    poke_task: Option<JoinHandle<()>>,
    event_task: Option<JoinHandle<()>>,
    due: HashMap<String, (PushNote, JoinHandle<()>)>,
}

pub struct PushHub {
    dir: String,
    subject: String,
    backend: String,
    debounce_ms: u64,
    hold_ms: i64,
    quiet_ms: i64,
    cap: usize,
    fetch: PushFetchFn,
    app: Mutex<Weak<AppState>>,
    inner: Mutex<Inner>,
    chain: tokio::sync::Mutex<()>,
}

fn default_fetch() -> PushFetchFn {
    Arc::new(|url, headers, body| {
        Box::pin(async move {
            let _ = rustls::crypto::ring::default_provider().install_default();
            let client = reqwest::Client::builder()
                .build()
                .map_err(|e| e.to_string())?;
            let mut req = client.post(&url).body(body);
            for (k, v) in headers {
                req = req.header(&k, &v);
            }
            let res = req.send().await.map_err(|e| e.to_string())?;
            let status = res.status().as_u16();
            let retry_after = res
                .headers()
                .get("retry-after")
                .and_then(|h| h.to_str().ok())
                .map(str::to_string);
            let _ = res.bytes().await;
            Ok((status, retry_after))
        })
    })
}

fn write_private_json(path: &str, data: &impl Serialize) -> Result<(), String> {
    let mut rnd = [0u8; 4];
    rand::rng().fill(&mut rnd);
    let hex: String = rnd.iter().map(|b| format!("{b:02x}")).collect();
    let tmp = format!("{path}.{}.{hex}.tmp", std::process::id());
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(data).map_err(|e| e.to_string())?
    );
    let res = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(text.as_bytes())?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

impl PushHub {
    pub fn new(dir: String, subject: String, backend: String, app: Weak<AppState>) -> Arc<Self> {
        Self::with_options(
            dir,
            subject,
            backend,
            app,
            default_fetch(),
            PUSH_DEBOUNCE,
            PUSH_PRESENT_HOLD,
            PUSH_QUIET,
            PUSH_SUBS,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_options(
        dir: String,
        subject: String,
        backend: String,
        app: Weak<AppState>,
        fetch: PushFetchFn,
        debounce_ms: u64,
        hold_ms: i64,
        quiet_ms: i64,
        cap: usize,
    ) -> Arc<Self> {
        Arc::new(Self {
            dir,
            subject,
            backend,
            debounce_ms,
            hold_ms,
            quiet_ms,
            cap,
            fetch,
            app: Mutex::new(app),
            inner: Mutex::new(Inner {
                vapid: None,
                key_error: None,
                subs: Vec::new(),
                guard: None,
                epoch: 0,
                last_error: None,
                page_at: 0,
                stopped: false,
                poke_task: None,
                event_task: None,
                due: HashMap::new(),
            }),
            chain: tokio::sync::Mutex::new(()),
        })
    }

    pub fn set_app(&self, app: Weak<AppState>) {
        *self.app.lock().unwrap_or_else(|e| e.into_inner()) = app;
    }

    fn app_state(&self) -> Option<Arc<AppState>> {
        self.app.lock().unwrap_or_else(|e| e.into_inner()).upgrade()
    }

    fn vapid_file(&self) -> String {
        join(&self.dir, "vapid.json")
    }

    fn subs_file(&self) -> String {
        join(&self.dir, "subscriptions.json")
    }

    pub async fn start(&self) {
        let dir = self.dir.clone();
        let vapid_path = self.vapid_file();
        let subs_path = self.subs_file();
        let subject = self.subject.clone();

        let (vapid_res, subs) = tokio::task::spawn_blocking(move || {
            let vapid_res = (|| -> Result<VapidFile, String> {
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(&dir)
                    .map_err(|e| e.to_string())?;
                if Path::new(&vapid_path).exists() {
                    let raw = std::fs::read_to_string(&vapid_path).map_err(|e| e.to_string())?;
                    let val: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
                    if is_valid_vapid(&val) {
                        let mut vf: VapidFile =
                            serde_json::from_value(val).map_err(|e| e.to_string())?;
                        vf.subject = subject;
                        return Ok(vf);
                    }
                }
                let pair = generate_vapid()?;
                let vf = VapidFile {
                    public_key: pair.public_key,
                    private_key: pair.private_key,
                    subject,
                    created_at: now_ms(),
                };
                write_private_json(&vapid_path, &vf)?;
                Ok(vf)
            })();

            let subs: Vec<PushSubscription> = std::fs::read_to_string(&subs_path)
                .ok()
                .and_then(|t| serde_json::from_str::<Vec<Value>>(&t).ok())
                .map(|arr| {
                    arr.into_iter()
                        .filter_map(|v| serde_json::from_value::<PushSubscription>(v).ok())
                        .collect()
                })
                .unwrap_or_default();

            (vapid_res, subs)
        })
        .await
        .unwrap_or_else(|e| (Err(e.to_string()), Vec::new()));

        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            match vapid_res {
                Ok(vf) => {
                    inner.vapid = Some(vf);
                    inner.key_error = None;
                }
                Err(err) => {
                    inner.vapid = None;
                    inner.key_error = Some(format!("the push key could not be kept: {err}"));
                }
            }
            inner.subs = subs;
        }
        self.report();
    }

    #[allow(dead_code)]
    pub fn public_key(&self) -> Option<String> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let vf = inner.vapid.as_ref()?;
        raw_public_key(&vf.public_key).ok().map(|b| b64url(&b))
    }

    pub fn saw_page(&self) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).page_at = now_ms();
    }

    pub fn reseed(&self) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).epoch += 1;
    }

    /// Watch the server's broadcast stream and poke the push pass whenever
    /// any `PUSH_EVENTS` frame goes out, matching `broadcast` in `index.ts`.
    pub fn watch_events(self: &Arc<Self>, state: &Arc<AppState>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.stopped || inner.event_task.is_some() {
            return;
        }
        let mut rx = state.events.subscribe();
        let hub = Arc::clone(self);
        inner.event_task = Some(tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(frame) => {
                        let kind = serde_json::from_str::<Value>(&frame)
                            .ok()
                            .and_then(|v| v.get("type").and_then(Value::as_str).map(str::to_owned));
                        if matches!(
                            kind.as_deref(),
                            Some(
                                "run"
                                    | "run-gone"
                                    | "flow"
                                    | "flow-gone"
                                    | "asks"
                                    | "landing"
                                    | "prs"
                                    | "triggers"
                                    | "ranger"
                            )
                        ) {
                            hub.poke();
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        hub.poke();
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }));
    }

    pub fn poke(self: &Arc<Self>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.stopped || inner.poke_task.is_some() {
            return;
        }
        let hub = Arc::clone(self);
        let delay = Duration::from_millis(self.debounce_ms);
        inner.poke_task = Some(tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            {
                let mut g = hub.inner.lock().unwrap_or_else(|e| e.into_inner());
                g.poke_task = None;
            }
            hub.pass().await;
        }));
    }

    fn present(&self) -> bool {
        let streams = self
            .app_state()
            .map(|s| s.presence.devices().len())
            .unwrap_or(0);
        let page_at = self.inner.lock().unwrap_or_else(|e| e.into_inner()).page_at;
        streams > 0 || (now_ms() - page_at) < PUSH_PRESENT_WINDOW
    }

    async fn take_snapshot(&self) -> canopy_core::push::PushSnapshot {
        let Some(state) = self.app_state() else {
            return canopy_core::push::PushSnapshot::new();
        };
        let asks = state.asks.list_json();
        let runs: Vec<Value> = state
            .runs
            .runner
            .list()
            .into_iter()
            .filter_map(|r| serde_json::to_value(r).ok())
            .collect();
        let flows: Vec<Value> = state
            .flows
            .flows
            .list()
            .into_iter()
            .map(Value::Object)
            .collect();
        let landing_info = state.landing.info();
        let landing = landing_info
            .get("entries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let notices = landing_info
            .get("notices")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let prs = state.prs.info();
        let triggers = state.triggers.list();
        let repos = state.result.read().await.repos.clone();
        let name_of = |id: &str| -> String {
            repos
                .iter()
                .find(|r| r.id == id)
                .map(|r| r.name.clone())
                .unwrap_or_default()
        };
        push_snapshot(&PushInput {
            asks: &asks,
            runs: &runs,
            flows: &flows,
            landing: &landing,
            notices: &notices,
            prs: &prs,
            triggers: &triggers,
            ranger: None,
            name_of: &name_of,
        })
    }

    pub async fn pass(self: &Arc<Self>) {
        if self.inner.lock().unwrap_or_else(|e| e.into_inner()).stopped {
            return;
        }
        let snap = self.take_snapshot().await;
        let now = now_ms();
        let present = self.present();
        let to_schedule: Vec<(PushNote, u64)> = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.stopped {
                return;
            }
            let (next_guard, notes) =
                push_guard(inner.guard.as_ref(), snap, inner.epoch, now, self.quiet_ms);
            inner.guard = Some(next_guard);
            let mut out = Vec::new();
            for note in notes {
                if inner.due.contains_key(&note.key) {
                    continue;
                }
                let at = push_due(note.until, present, now, self.hold_ms);
                let wait = (at - now).max(0) as u64;
                out.push((note, wait));
            }
            out
        };
        for (note, wait) in to_schedule {
            let key = note.key.clone();
            let hub = Arc::clone(self);
            let key_for_task = key.clone();
            let handle = tokio::spawn(async move {
                if wait > 0 {
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                }
                hub.fire(&key_for_task).await;
            });
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .due
                .insert(key, (note, handle));
        }
    }

    async fn fire(&self, key: &str) {
        let held = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.stopped {
                return;
            }
            inner.due.remove(key)
        };
        if held.is_none() {
            return;
        }
        let snap = self.take_snapshot().await;
        let Some(live) = snap.get(key).cloned() else {
            return;
        };
        let _ = self.send_all(live, snap.len()).await;
    }

    pub async fn test_push(&self) -> Value {
        let count = self.take_snapshot().await.len();
        self.send_all(test_note(), count).await
    }

    async fn send_all(&self, note: PushNote, count: usize) -> Value {
        let _lock = self.chain.lock().await;
        let (vapid, subs_snapshot) = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            (inner.vapid.clone(), inner.subs.clone())
        };
        let mut sent = 0u64;
        let mut failed = 0u64;
        let mut gone = 0u64;
        let Some(vf) = vapid else {
            let entries: Vec<PushEntryView> = subs_snapshot.iter().map(entry_view).collect();
            return json!({ "sent": sent, "failed": failed, "gone": gone, "entries": entries });
        };
        if subs_snapshot.is_empty() {
            return json!({ "sent": 0, "failed": 0, "gone": 0, "entries": [] });
        }
        for sub in &subs_snapshot {
            let outcome = self.send_one(&vf, sub, &note, count, false).await;
            let now = now_ms();
            {
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.subs = after_send(&inner.subs, &sub.client, outcome, now);
            }
            match outcome {
                PushOutcome::Sent => sent += 1,
                PushOutcome::Gone => gone += 1,
                _ => failed += 1,
            }
        }
        self.save_subs().await;
        self.report();
        let entries: Vec<PushEntryView> = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .subs
            .iter()
            .map(entry_view)
            .collect();
        json!({ "sent": sent, "failed": failed, "gone": gone, "entries": entries })
    }

    fn send_one<'a>(
        &'a self,
        vf: &'a VapidFile,
        sub: &'a PushSubscription,
        note: &'a PushNote,
        count: usize,
        retried: bool,
    ) -> Pin<Box<dyn Future<Output = PushOutcome> + Send + 'a>> {
        Box::pin(async move {
            let pair = VapidPair {
                public_key: vf.public_key.clone(),
                private_key: vf.private_key.clone(),
            };
            let payload = push_payload(note, count, PUSH_BYTES);
            let req = match build_push(
                &sub.endpoint,
                &sub.keys.p256dh,
                &sub.keys.auth,
                &payload,
                &pair,
                &vf.subject,
                PUSH_TTL,
                note.urgency,
                now_ms(),
                None,
            ) {
                Ok(r) => r,
                Err(err) => {
                    let who = if sub.device.is_empty() {
                        &sub.client
                    } else {
                        &sub.device
                    };
                    self.inner
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .last_error = Some(format!("{who}: {err}"));
                    return PushOutcome::Failed;
                }
            };
            match (self.fetch)(req.url, req.headers, req.body).await {
                Ok((status, retry_after)) => {
                    let outcome = outcome_of(status);
                    if outcome == PushOutcome::TooBig && !note.body.is_empty() {
                        let mut small = note.clone();
                        small.body.clear();
                        return self.send_one(vf, sub, &small, count, retried).await;
                    }
                    if outcome == PushOutcome::Retry && !retried {
                        let secs = retry_after
                            .as_deref()
                            .and_then(|s| s.parse::<f64>().ok())
                            .filter(|n| n.is_finite() && *n >= 0.0)
                            .unwrap_or(1.0);
                        let ms = ((secs * 1000.0) as u64).min(RETRY_MAX_MS);
                        tokio::time::sleep(Duration::from_millis(ms)).await;
                        return self.send_one(vf, sub, note, count, true).await;
                    }
                    if outcome != PushOutcome::Sent && outcome != PushOutcome::Gone {
                        let who = if sub.device.is_empty() {
                            &sub.client
                        } else {
                            &sub.device
                        };
                        self.inner
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .last_error =
                            Some(format!("{who}: the push service answered {status}"));
                    }
                    if outcome == PushOutcome::Retry {
                        PushOutcome::Failed
                    } else {
                        outcome
                    }
                }
                Err(err) => {
                    let who = if sub.device.is_empty() {
                        &sub.client
                    } else {
                        &sub.device
                    };
                    self.inner
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .last_error = Some(format!("{who}: {err}"));
                    PushOutcome::Failed
                }
            }
        })
    }

    async fn save_subs(&self) {
        let subs = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .subs
            .clone();
        let path = self.subs_file();
        let dir = self.dir.clone();
        let res = tokio::task::spawn_blocking(move || {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)
                .map_err(|e| e.to_string())?;
            write_private_json(&path, &subs)
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
        if let Err(err) = res {
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .last_error = Some(format!("the subscriptions could not be written: {err}"));
        }
    }

    pub fn probe(&self) -> ProbeResult {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(err) = &inner.key_error {
            return ProbeResult::Down {
                why: err.clone(),
                detail: inner.last_error.clone(),
            };
        }
        if inner.subs.is_empty() {
            return ProbeResult::off_why("no browser has turned push on");
        }
        let stale = inner.subs.iter().filter(|s| is_stale(s)).count();
        if stale == inner.subs.len() {
            let word = if inner.subs.len() == 1 {
                "pushes to it"
            } else {
                "pushes"
            };
            return ProbeResult::Down {
                why: format!("every subscribed browser is stale: the last {word} failed"),
                detail: inner.last_error.clone(),
            };
        }
        let plural = if inner.subs.len() == 1 { "" } else { "s" };
        let stale_tail = if stale > 0 {
            format!(", {stale} stale")
        } else {
            String::new()
        };
        ProbeResult::Ok {
            detail: Some(format!("{} browser{plural}{stale_tail}", inner.subs.len())),
        }
    }

    fn report(&self) {
        if let Some(state) = self.app_state()
            && let Some(h) = state.health.get()
        {
            h.hub.report(PUSH_CHECK, self.probe());
        }
    }

    pub fn list(&self) -> Value {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let entries: Vec<PushEntryView> = inner.subs.iter().map(entry_view).collect();
        let mut out = json!({
            "vapid": inner.vapid.is_some(),
            "subject": self.subject,
            "entries": entries,
        });
        if let Some(err) = &inner.key_error {
            out["why"] = Value::String(err.clone());
        }
        out
    }

    pub fn key_info(&self, client: Option<&str>) -> Value {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let key = inner
            .vapid
            .as_ref()
            .and_then(|v| raw_public_key(&v.public_key).ok())
            .map(|b| b64url(&b));
        let mut out = json!({
            "key": key,
            "subject": self.subject,
        });
        if let Some(err) = &inner.key_error {
            out["why"] = Value::String(err.clone());
        }
        if let Some(c) = client.filter(|s| !s.is_empty()) {
            let mine = inner.subs.iter().find(|s| s.client == c).map(entry_view);
            out["mine"] = json!(mine);
        }
        out
    }

    pub async fn subscribe(
        &self,
        body: &Value,
        caller_kind: Option<CallerKind>,
    ) -> Result<Value, (StatusCode, String)> {
        if let Some(kind) = caller_kind
            && kind != CallerKind::Page
        {
            return Err((
                StatusCode::FORBIDDEN,
                "only canopy's page subscribes itself to push".into(),
            ));
        }
        {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.vapid.is_none() {
                return Err((
                    StatusCode::SERVICE_UNAVAILABLE,
                    inner
                        .key_error
                        .clone()
                        .unwrap_or_else(|| "this backend has no push key".into()),
                ));
            }
        }
        let parsed = parse_subscribe(body).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
        let _lock = self.chain.lock().await;
        let entry = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let held = inner.subs.iter().find(|s| s.client == parsed.client);
            if let Some(h) = held
                && h.endpoint != parsed.endpoint
                && !parsed.replace
            {
                return Err((
                    StatusCode::CONFLICT,
                    "this browser already holds a different subscription; send replace: true to take its place".into(),
                ));
            }
            let now = now_ms();
            let created_at = held
                .filter(|h| h.endpoint == parsed.endpoint)
                .map(|h| h.created_at)
                .unwrap_or(now);
            let entry = PushSubscription {
                client: parsed.client,
                endpoint: parsed.endpoint,
                keys: parsed.keys,
                device: parsed.device,
                backend: self.backend.clone(),
                created_at,
                used_at: now,
                failures: 0,
            };
            inner.subs = with_subscription(&inner.subs, entry.clone(), self.cap);
            entry
        };
        self.save_subs().await;
        self.report();
        Ok(json!({ "ok": true, "entry": entry_view(&entry) }))
    }

    pub async fn unsubscribe(&self, client: &str) -> Result<Value, (StatusCode, String)> {
        if client.len() != 16
            || !client
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err((
                StatusCode::BAD_REQUEST,
                "client must be a browser's 16-hex id".into(),
            ));
        }
        let _lock = self.chain.lock().await;
        let had = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let before = inner.subs.len();
            inner.subs.retain(|s| s.client != client);
            inner.subs.len() != before
        };
        if had {
            self.save_subs().await;
            self.report();
        }
        Ok(json!({ "ok": true, "removed": had }))
    }

    pub fn stop(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.stopped = true;
        if let Some(t) = inner.poke_task.take() {
            t.abort();
        }
        if let Some(t) = inner.event_task.take() {
            t.abort();
        }
        for (_, (_, h)) in inner.due.drain() {
            h.abort();
        }
    }
}

fn push_json(status: StatusCode, body: Value) -> Response {
    (
        status,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        canopy_core::jsjson::stringify_compact(&body),
    )
        .into_response()
}

pub(crate) fn routes() -> Router<Arc<AppState>> {
    use crate::routes::not_found;
    Router::new()
        .route("/api/push", get(get_list).fallback(not_found))
        .route("/api/push/key", get(get_key).fallback(not_found))
        .route("/api/push/test", post(post_test).fallback(not_found))
        .route(
            "/api/push/subscribe",
            post(post_subscribe)
                .delete(delete_subscribe)
                .fallback(not_found),
        )
}

async fn get_list(State(s): State<Arc<AppState>>) -> Response {
    push_json(StatusCode::OK, s.push.list())
}

async fn get_key(State(s): State<Arc<AppState>>, uri: Uri) -> Response {
    let client = param(&uri, "client");
    push_json(StatusCode::OK, s.push.key_info(client.as_deref()))
}

async fn post_test(State(s): State<Arc<AppState>>) -> Response {
    push_json(StatusCode::OK, s.push.test_push().await)
}

async fn post_subscribe(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    body: Bytes,
) -> Response {
    let val: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let kind = crate::runs::caller_of(&caller).map(|c| c.kind);
    match s.push.subscribe(&val, kind).await {
        Ok(v) => push_json(StatusCode::OK, v),
        Err((status, error)) => push_json(status, json!({ "error": error })),
    }
}

async fn delete_subscribe(State(s): State<Arc<AppState>>, uri: Uri) -> Response {
    let client = param(&uri, "client").unwrap_or_default();
    match s.push.unsubscribe(&client).await {
        Ok(v) => push_json(StatusCode::OK, v),
        Err((status, error)) => push_json(status, json!({ "error": error })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::tempdir;

    const TEST_P256DH: &str =
        "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
    const TEST_AUTH: &str = "BTBZMqHH6r4Tts7J_aSIgg";

    #[tokio::test]
    async fn push_hub_creates_vapid_subscribes_sends_handles_gone_and_persists() {
        let dir = tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let fetch: PushFetchFn = Arc::new(move |_url, _headers, _body| {
            let n = calls_c.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if n == 0 {
                    Ok((201, None))
                } else {
                    Ok((410, None))
                }
            })
        });
        let hub = PushHub::with_options(
            dir.path().join("push").to_string_lossy().into_owned(),
            "mailto:test@example.com".into(),
            "mac".into(),
            Weak::new(),
            fetch,
            10,
            50,
            50,
            PUSH_SUBS,
        );
        hub.start().await;
        assert!(hub.public_key().is_some());
        assert_eq!(
            hub.probe(),
            ProbeResult::off_why("no browser has turned push on")
        );

        // Non-page caller refused
        let sub_body = json!({
            "client": "0123456789abcdef",
            "device": "iPhone",
            "subscription": {
                "endpoint": "https://push.example.net/send/1",
                "keys": { "p256dh": TEST_P256DH, "auth": TEST_AUTH }
            }
        });
        assert_eq!(
            hub.subscribe(&sub_body, Some(CallerKind::Shell))
                .await
                .unwrap_err()
                .0,
            StatusCode::FORBIDDEN
        );

        let res = hub
            .subscribe(&sub_body, Some(CallerKind::Page))
            .await
            .unwrap();
        assert_eq!(res["ok"], true);
        assert_eq!(hub.list()["entries"].as_array().unwrap().len(), 1);
        assert!(matches!(hub.probe(), ProbeResult::Ok { .. }));

        // Different endpoint without replace -> 409
        let mut alt = sub_body.clone();
        alt["subscription"]["endpoint"] = json!("https://push.example.net/send/2");
        assert_eq!(
            hub.subscribe(&alt, Some(CallerKind::Page))
                .await
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );

        // First test push succeeds (201)
        let t1 = hub.test_push().await;
        assert_eq!(t1["sent"], 1);
        assert_eq!(t1["gone"], 0);

        // Second test push gets 410 Gone and removes subscription
        let t2 = hub.test_push().await;
        assert_eq!(t2["gone"], 1);
        assert_eq!(t2["entries"].as_array().unwrap().len(), 0);
        assert_eq!(
            hub.probe(),
            ProbeResult::off_why("no browser has turned push on")
        );
    }
}
