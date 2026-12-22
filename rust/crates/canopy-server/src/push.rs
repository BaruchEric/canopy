//! The push hub and `/api/push*` routes: web push to a browser (FR-042) and FCM to the
//! Android app (FR-093).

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
    fcm::{self, FcmAccess, FcmKey},
    health::ProbeResult,
    pathx::join,
    push::{
        PUSH_BYTES, PUSH_DEBOUNCE, PUSH_PRESENT_HOLD, PUSH_PRESENT_WINDOW, PUSH_QUIET, PUSH_SUBS,
        PUSH_TTL, PushEntryView, PushGuard, PushInput, PushNote, PushSubscription, PushTo,
        after_send, entry_view, is_stale, parse_subscribe, push_due, push_guard, push_payload,
        push_snapshot, test_note, with_subscription,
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

/// What a push service, or Google's token endpoint, answered a POST. The body can hold an
/// access token, so it has no Debug.
pub struct PushAnswer {
    pub status: u16,
    pub retry_after: Option<String>,
    pub body: String,
}

/// What a backend without the Firebase key says to a phone, and in its health check.
const NO_FCM: &str = "this backend has no Firebase key (push/fcm.json in its config dir)";

/// The Firebase key, or why there is none to use. It is read for each use, so a key put
/// there later needs no restart.
fn read_fcm(path: &str) -> Result<FcmKey, String> {
    let mode = match std::fs::metadata(path) {
        Ok(meta) => meta.permissions().mode(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Err(NO_FCM.into()),
        Err(err) => return Err(format!("the Firebase key could not be read: {err}")),
    };
    if mode & 0o077 != 0 {
        return Err("the Firebase key is open to others: chmod 600 push/fcm.json".into());
    }
    let text = std::fs::read_to_string(path)
        .map_err(|err| format!("the Firebase key could not be read: {err}"))?;
    fcm::parse_key(&text).map_err(|why| format!("the Firebase key is no use: {why}"))
}

pub type PushFetchFn = Arc<
    dyn Fn(
            String,
            BTreeMap<String, String>,
            Vec<u8>,
        ) -> Pin<Box<dyn Future<Output = Result<PushAnswer, String>> + Send>>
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
    /// Google's access token, with the key it was given for.
    fcm_access: Option<(FcmKey, FcmAccess)>,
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
            let res = req.send().await.map_err(|e| e.without_url().to_string())?;
            let status = res.status().as_u16();
            let retry_after = res
                .headers()
                .get("retry-after")
                .and_then(|h| h.to_str().ok())
                .map(str::to_string);
            let body = res.text().await.unwrap_or_default();
            Ok(PushAnswer {
                status,
                retry_after,
                body,
            })
        })
    })
}

/// How long a service asked to wait before one more try, at most a minute.
fn wait_of(retry_after: Option<&str>) -> Duration {
    let secs = retry_after
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|n| n.is_finite() && *n >= 0.0)
        .unwrap_or(1.0);
    Duration::from_millis(((secs * 1000.0) as u64).min(RETRY_MAX_MS))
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
                fcm_access: None,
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

    fn fcm_key(&self) -> Result<FcmKey, String> {
        read_fcm(&join(&self.dir, "fcm.json"))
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
        if subs_snapshot.is_empty() {
            return json!({ "sent": 0, "failed": 0, "gone": 0, "entries": [] });
        }
        for sub in &subs_snapshot {
            let outcome = match (&sub.to, &vapid) {
                (PushTo::Phone { .. }, _) => self.send_phone(sub, &note, count).await,
                (PushTo::Web { .. }, Some(vf)) => self.send_one(vf, sub, &note, count, false).await,
                // A backend with no push key of its own has nothing to say about a browser.
                (PushTo::Web { .. }, None) => continue,
            };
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

    /// Keeps why a push to this entry failed, for the health check.
    fn note_error(&self, sub: &PushSubscription, why: &str) {
        let who = if sub.device.is_empty() {
            &sub.client
        } else {
            &sub.device
        };
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_error = Some(format!("{who}: {why}"));
    }

    /// Google's access token for this key: the one held while it lasts, else a new one.
    async fn fcm_access(&self, key: &FcmKey) -> Result<String, String> {
        {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((held, access)) = &inner.fcm_access
                && held == key
                && access.until > now_ms()
            {
                return Ok(access.token.clone());
            }
        }
        let form = fcm::token_request(key, now_ms())?;
        let headers = BTreeMap::from([(
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        )]);
        let answer = (self.fetch)(fcm::TOKEN_URL.into(), headers, form.into_bytes()).await?;
        let access = fcm::token_answer(answer.status, &answer.body, now_ms())?;
        let token = access.token.clone();
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .fcm_access = Some((key.clone(), access));
        Ok(token)
    }

    /// One push to the Android app. It tries once more when Google says to wait, or when it
    /// no longer takes an access token this hub held.
    async fn send_phone(
        &self,
        sub: &PushSubscription,
        note: &PushNote,
        count: usize,
    ) -> PushOutcome {
        match self.try_phone(sub, note, count).await {
            Ok(outcome) => outcome,
            Err(why) => {
                self.note_error(sub, &why);
                PushOutcome::Failed
            }
        }
    }

    async fn try_phone(
        &self,
        sub: &PushSubscription,
        note: &PushNote,
        count: usize,
    ) -> Result<PushOutcome, String> {
        let PushTo::Phone { fcm: to } = &sub.to else {
            return Err("not a phone".into());
        };
        let key = self.fcm_key()?;
        let body = fcm::message(&to.token, &to.page, note, count).to_string();
        let mut again = true;
        loop {
            let access = self.fcm_access(&key).await?;
            let headers = BTreeMap::from([
                ("authorization".to_string(), format!("Bearer {access}")),
                ("content-type".to_string(), "application/json".to_string()),
            ]);
            let answer =
                (self.fetch)(fcm::send_url(&key), headers, body.clone().into_bytes()).await?;
            let outcome = fcm::outcome_of(answer.status, &answer.body);
            if answer.status == 401 && again {
                self.inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .fcm_access = None;
            } else if outcome == PushOutcome::Retry && again {
                tokio::time::sleep(wait_of(answer.retry_after.as_deref())).await;
            } else if matches!(outcome, PushOutcome::Sent | PushOutcome::Gone) {
                return Ok(outcome);
            } else {
                let code = fcm::error_code(&answer.body).unwrap_or_default();
                return Err(format!("Firebase answered {} {code}", answer.status)
                    .trim_end()
                    .to_string());
            }
            again = false;
        }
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
            let PushTo::Web { endpoint, keys } = &sub.to else {
                return PushOutcome::Failed;
            };
            let req = match build_push(
                endpoint,
                &keys.p256dh,
                &keys.auth,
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
                    self.note_error(sub, &err);
                    return PushOutcome::Failed;
                }
            };
            match (self.fetch)(req.url, req.headers, req.body).await {
                Ok(PushAnswer {
                    status,
                    retry_after,
                    ..
                }) => {
                    let outcome = outcome_of(status);
                    if outcome == PushOutcome::TooBig && !note.body.is_empty() {
                        let mut small = note.clone();
                        small.body.clear();
                        return self.send_one(vf, sub, &small, count, retried).await;
                    }
                    if outcome == PushOutcome::Retry && !retried {
                        tokio::time::sleep(wait_of(retry_after.as_deref())).await;
                        return self.send_one(vf, sub, note, count, true).await;
                    }
                    if outcome != PushOutcome::Sent && outcome != PushOutcome::Gone {
                        self.note_error(sub, &format!("the push service answered {status}"));
                    }
                    if outcome == PushOutcome::Retry {
                        PushOutcome::Failed
                    } else {
                        outcome
                    }
                }
                Err(err) => {
                    self.note_error(sub, &err);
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
        let phones = inner
            .subs
            .iter()
            .filter(|s| matches!(s.to, PushTo::Phone { .. }))
            .count();
        if phones > 0
            && let Err(why) = self.fcm_key()
        {
            return ProbeResult::Down {
                why: format!("a phone has push on, and {why}"),
                detail: inner.last_error.clone(),
            };
        }
        if let Some(err) = &inner.key_error {
            return ProbeResult::Down {
                why: err.clone(),
                detail: inner.last_error.clone(),
            };
        }
        if inner.subs.is_empty() {
            return ProbeResult::off_why("no browser or phone has turned push on");
        }
        let stale = inner.subs.iter().filter(|s| is_stale(s)).count();
        if stale == inner.subs.len() {
            let word = if inner.subs.len() == 1 {
                "pushes to it"
            } else {
                "pushes"
            };
            return ProbeResult::Down {
                why: format!("every subscribed device is stale: the last {word} failed"),
                detail: inner.last_error.clone(),
            };
        }
        let counted = |n: usize, what: &str| match n {
            0 => None,
            1 => Some(format!("1 {what}")),
            n => Some(format!("{n} {what}s")),
        };
        let devices: Vec<String> = [
            counted(inner.subs.len() - phones, "browser"),
            counted(phones, "phone"),
        ]
        .into_iter()
        .flatten()
        .collect();
        let stale_tail = if stale > 0 {
            format!(", {stale} stale")
        } else {
            String::new()
        };
        ProbeResult::Ok {
            detail: Some(format!("{}{stale_tail}", devices.join(", "))),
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
        let phone = match self.fcm_key() {
            Ok(_) => json!({ "ready": true }),
            Err(why) => json!({ "ready": false, "why": why }),
        };
        let mut out = json!({
            "key": key,
            "subject": self.subject,
            "phone": phone,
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
        let parsed = parse_subscribe(body).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
        if matches!(parsed.to, PushTo::Phone { .. }) {
            self.fcm_key()
                .map_err(|why| (StatusCode::SERVICE_UNAVAILABLE, why))?;
        } else {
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
        let _lock = self.chain.lock().await;
        let entry = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let held = inner.subs.iter().find(|s| s.client == parsed.client);
            if let Some(h) = held
                && h.to != parsed.to
                && !parsed.replace
            {
                return Err((
                    StatusCode::CONFLICT,
                    "this browser already holds a different subscription; send replace: true to take its place".into(),
                ));
            }
            let now = now_ms();
            let created_at = held
                .filter(|h| h.to == parsed.to)
                .map(|h| h.created_at)
                .unwrap_or(now);
            let entry = PushSubscription {
                client: parsed.client,
                to: parsed.to,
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

    fn answer(status: u16, body: &str) -> PushAnswer {
        PushAnswer {
            status,
            retry_after: Some("0".into()),
            body: body.into(),
        }
    }

    /// A key file as Google writes one, around canopy-core's test key.
    fn key_file() -> String {
        json!({
            "type": "service_account",
            "project_id": "canopy-test",
            "client_email": "push@canopy-test.iam.gserviceaccount.com",
            "private_key": include_str!("../../canopy-core/src/testdata/fcm-test-key.b64"),
        })
        .to_string()
    }

    #[tokio::test]
    async fn a_phone_is_pushed_to_through_firebase_and_leaves_only_when_unregistered() {
        let dir = tempdir().unwrap();
        let push = dir.path().join("push");
        type Sent = Arc<Mutex<Vec<(String, BTreeMap<String, String>, String)>>>;
        let sent: Sent = Arc::default();
        // What the send endpoint answers, in turn. The token endpoint always gives a token.
        let answers = Arc::new(Mutex::new(vec![
            (200, "{}"),
            (401, "{}"),
            (200, "{}"),
            (404, r#"{"error":{"status":"NOT_FOUND"}}"#),
            (
                404,
                r#"{"error":{"details":[{"errorCode":"UNREGISTERED"}]}}"#,
            ),
        ]));
        let (log, next) = (Arc::clone(&sent), Arc::clone(&answers));
        let fetch: PushFetchFn = Arc::new(move |url, headers, body| {
            let body = String::from_utf8(body).unwrap();
            log.lock().unwrap().push((url.clone(), headers, body));
            let (log, next) = (Arc::clone(&log), Arc::clone(&next));
            Box::pin(async move {
                if url == fcm::TOKEN_URL {
                    let n = log.lock().unwrap().len();
                    return Ok(answer(
                        200,
                        &format!(r#"{{"access_token":"access-{n}","expires_in":3600}}"#),
                    ));
                }
                let (status, body) = next.lock().unwrap().remove(0);
                Ok(answer(status, body))
            })
        });
        let hub = PushHub::with_options(
            push.to_string_lossy().into_owned(),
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
        let phone = json!({
            "client": "0123456789abcdef",
            "device": "Fold",
            "subscription": { "fcm": {
                "token": "SENTINEL-token:APA91b0123456789",
                "page": "0123456789abcdef0123456789abcdef",
            }},
        });

        // Without a key a phone is refused, and the page is told why.
        let no = hub.subscribe(&phone, None).await.unwrap_err();
        assert_eq!(no, (StatusCode::SERVICE_UNAVAILABLE, NO_FCM.to_string()));
        assert_eq!(hub.key_info(None)["phone"]["ready"], false);
        // A key others can read is refused too.
        let file = push.join("fcm.json");
        std::fs::write(&file, key_file()).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(
            hub.subscribe(&phone, None)
                .await
                .unwrap_err()
                .1
                .contains("chmod 600")
        );
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(hub.key_info(None)["phone"]["ready"], true);

        // A push goes out even when the backend has no web push key.
        hub.inner.lock().unwrap().vapid = None;
        hub.subscribe(&phone, None).await.unwrap();
        assert_eq!(
            hub.probe(),
            ProbeResult::Ok {
                detail: Some("1 phone".into())
            }
        );
        assert_eq!(hub.test_push().await["sent"], 1);
        {
            let sent = sent.lock().unwrap();
            assert_eq!(sent.len(), 2);
            assert_eq!(
                sent[1].0,
                "https://fcm.googleapis.com/v1/projects/canopy-test/messages:send"
            );
            assert_eq!(sent[1].1["authorization"], "Bearer access-1");
            let message: Value = serde_json::from_str(&sent[1].2).unwrap();
            assert_eq!(message["message"]["data"]["key"], "test");
        }
        // The access token is kept, and asked for again once Google refuses it.
        assert_eq!(hub.test_push().await["sent"], 1);
        {
            let sent = sent.lock().unwrap();
            assert_eq!(sent.len(), 5);
            assert_eq!(sent[2].1["authorization"], "Bearer access-1");
            assert_eq!(sent[4].1["authorization"], "Bearer access-4");
        }
        // A 404 that does not name the phone counts as a failure and keeps the entry.
        let t = hub.test_push().await;
        assert_eq!((&t["failed"], &t["gone"]), (&json!(1), &json!(0)));
        assert!(!hub.list().to_string().contains("SENTINEL"));
        let kept = hub.inner.lock().unwrap().last_error.clone().unwrap();
        assert_eq!(kept, "Fold: Firebase answered 404 NOT_FOUND");
        assert_eq!(hub.test_push().await["gone"], 1);
        assert_eq!(hub.list()["entries"], json!([]));

        // A phone whose backend lost its key shows in the health check.
        hub.subscribe(&phone, None).await.unwrap();
        std::fs::remove_file(&file).unwrap();
        assert!(matches!(hub.probe(), ProbeResult::Down { why, .. } if why.contains("fcm.json")));
    }

    #[tokio::test]
    async fn push_hub_creates_vapid_subscribes_sends_handles_gone_and_persists() {
        let dir = tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let fetch: PushFetchFn = Arc::new(move |_url, _headers, _body| {
            let n = calls_c.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move { Ok(answer(if n == 0 { 201 } else { 410 }, "")) })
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
            ProbeResult::off_why("no browser or phone has turned push on")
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
            ProbeResult::off_why("no browser or phone has turned push on")
        );
    }
}
