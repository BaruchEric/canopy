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
use canopy_auth::{Caller, CallerBook, CallerKind};
use canopy_core::{
    fcm::{self, FcmAccess, FcmKey},
    health::ProbeResult,
    pathx::join,
    people::OWNER_ID,
    push::{
        PUSH_BYTES, PUSH_DEBOUNCE, PUSH_PRESENT_HOLD, PUSH_PRESENT_WINDOW, PUSH_QUIET, PUSH_SUBS,
        PUSH_TTL, PushEntryView, PushGuard, PushInput, PushNote, PushSnapshot, PushSubscription,
        PushTo, after_send, entry_view, is_stale, parse_subscribe, push_due, push_guard,
        push_payload, push_snapshot, test_note, with_subscription,
    },
    scope::ScopeView,
    types::now_ms,
    webpush::{
        Jwk, PushOutcome, VapidPair, b64url, build_push, generate_vapid, outcome_of, raw_public_key,
    },
};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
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

/// Whose device a caller speaks for: the owner's, for one that names nobody.
pub(crate) fn person_of(caller: Option<&Caller>) -> &str {
    caller.and_then(|c| c.user.as_deref()).unwrap_or(OWNER_ID)
}

/// The backend's lists a push can come from.
#[derive(Default, Clone)]
struct Waiting {
    asks: Vec<Value>,
    runs: Vec<Value>,
    flows: Vec<Value>,
    landing: Vec<Value>,
    notices: Vec<Value>,
    prs: Vec<Value>,
    triggers: Vec<Value>,
}

impl Waiting {
    /// What a page behind this folder wall can show: the runs and flows of its repos. The
    /// other kinds are closed to it, and a new one is until it is named here.
    fn behind(self, wall: Option<&impl ScopeView>) -> Waiting {
        let Some(view) = wall else {
            return self;
        };
        let inside = |v: &Value| {
            v.get("repoId")
                .and_then(Value::as_str)
                .is_some_and(|id| view.repo(id))
        };
        Waiting {
            runs: self.runs.into_iter().filter(inside).collect(),
            flows: self.flows.into_iter().filter(inside).collect(),
            ..Waiting::default()
        }
    }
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
    /// when a page of each person's last asked for something
    page_at: HashMap<String, i64>,
    stopped: bool,
    poke_task: Option<JoinHandle<()>>,
    event_task: Option<JoinHandle<()>>,
    /// what waits to go out, by the person it is for and the item's key
    due: HashMap<(String, String), JoinHandle<()>>,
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
    /// the sign-ins, which a subscription does not outlive
    book: Mutex<Option<Arc<CallerBook>>>,
    inner: Mutex<Inner>,
    chain: tokio::sync::Mutex<()>,
    /// What a test says is waiting, in place of the server's own lists.
    #[cfg(test)]
    set: Mutex<Option<Waiting>>,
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
            book: Mutex::new(None),
            inner: Mutex::new(Inner {
                vapid: None,
                key_error: None,
                subs: Vec::new(),
                guard: None,
                epoch: 0,
                last_error: None,
                fcm_access: None,
                page_at: HashMap::new(),
                stopped: false,
                poke_task: None,
                event_task: None,
                due: HashMap::new(),
            }),
            chain: tokio::sync::Mutex::new(()),
            #[cfg(test)]
            set: Mutex::new(None),
        })
    }

    pub fn set_app(&self, app: Weak<AppState>) {
        *self.app.lock().unwrap_or_else(|e| e.into_inner()) = app;
    }

    pub fn set_book(&self, book: Arc<CallerBook>) {
        *self.book.lock().unwrap_or_else(|e| e.into_inner()) = Some(book);
    }

    /// Whether the sign-in that made a subscription is still that person's.
    fn signed_in(&self, sub: &PushSubscription) -> bool {
        let Some(id) = &sub.session else {
            return true;
        };
        let book = self.book.lock().unwrap_or_else(|e| e.into_inner());
        // with no book to ask nobody is taken off; the server sets one before it answers
        book.as_ref().is_none_or(|b| {
            b.live(id)
                .is_some_and(|c| person_of(Some(&c)) == sub.person())
        })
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

    pub fn saw_page(&self, person: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match inner.page_at.get_mut(person) {
            Some(at) => *at = now_ms(),
            None => {
                inner.page_at.insert(person.to_string(), now_ms());
            }
        }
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

    /// Whether this person has a page of theirs in front of them. Another person's says
    /// nothing about them.
    fn present(&self, person: &str) -> bool {
        self.app_state().is_some_and(|s| s.presence.on(person)) || {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let at = inner.page_at.get(person).copied().unwrap_or(0);
            now_ms() - at < PUSH_PRESENT_WINDOW
        }
    }

    /// What waits, as this person's page can show it: everything, or for a person behind a
    /// folder wall the runs and flows of their teams' repos and nothing else.
    async fn snapshot_for(&self, person: &str) -> PushSnapshot {
        match self.app_state() {
            Some(state) => {
                let wall = crate::scope::view_of(&state, person).await;
                self.take_snapshot(wall).await
            }
            None => PushSnapshot::new(),
        }
    }

    async fn take_snapshot(&self, wall: Option<crate::scope::View>) -> PushSnapshot {
        let Some(state) = self.app_state() else {
            return PushSnapshot::new();
        };
        let waiting = self.waiting(&state).behind(wall.as_ref());
        let repos = state.result.read().await.repos.clone();
        let name_of = |id: &str| -> String {
            repos
                .iter()
                .find(|r| r.id == id)
                .map(|r| r.name.clone())
                .unwrap_or_default()
        };
        push_snapshot(&PushInput {
            asks: &waiting.asks,
            runs: &waiting.runs,
            flows: &waiting.flows,
            landing: &waiting.landing,
            notices: &waiting.notices,
            prs: &waiting.prs,
            triggers: &waiting.triggers,
            ranger: None,
            name_of: &name_of,
        })
    }

    fn waiting(&self, state: &AppState) -> Waiting {
        #[cfg(test)]
        if let Some(set) = &*self.set.lock().unwrap() {
            return set.clone();
        }
        let landing = state.landing.info();
        let list = |name: &str| {
            landing
                .get(name)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        };
        Waiting {
            asks: state.asks.list_json(),
            runs: state
                .runs
                .runner
                .list()
                .into_iter()
                .filter_map(|r| serde_json::to_value(r).ok())
                .collect(),
            flows: state
                .flows
                .flows
                .list()
                .into_iter()
                .map(Value::Object)
                .collect(),
            landing: list("entries"),
            notices: list("notices"),
            prs: state.prs.info(),
            triggers: state.triggers.list(),
        }
    }

    pub async fn pass(self: &Arc<Self>) {
        if self.inner.lock().unwrap_or_else(|e| e.into_inner()).stopped {
            return;
        }
        // One guard for the backend: a person who has just been given a team is not pushed
        // everything that already waited in it.
        let snap = self.take_snapshot(None).await;
        let (notes, people) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.stopped {
                return;
            }
            let (next_guard, notes) = push_guard(
                inner.guard.as_ref(),
                snap,
                inner.epoch,
                now_ms(),
                self.quiet_ms,
            );
            inner.guard = Some(next_guard);
            let people: BTreeSet<String> =
                inner.subs.iter().map(|s| s.person().to_string()).collect();
            (notes, people)
        };
        if notes.is_empty() {
            return;
        }
        for person in people {
            let theirs = self.snapshot_for(&person).await;
            let present = self.present(&person);
            let now = now_ms();
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.stopped {
                return;
            }
            for note in notes.iter().filter(|n| theirs.contains_key(&n.key)) {
                let slot = (person.clone(), note.key.clone());
                if inner.due.contains_key(&slot) {
                    continue;
                }
                let at = push_due(note.until, present, now, self.hold_ms);
                let wait = Duration::from_millis((at - now).max(0) as u64);
                let hub = Arc::clone(self);
                // Started and kept under one lock, so the task cannot look for itself before
                // it is there.
                let task = tokio::spawn({
                    let (person, key) = slot.clone();
                    async move {
                        tokio::time::sleep(wait).await;
                        hub.fire(&person, &key).await;
                    }
                });
                inner.due.insert(slot, task);
            }
        }
    }

    async fn fire(&self, person: &str, key: &str) {
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let slot = (person.to_string(), key.to_string());
            if inner.stopped || inner.due.remove(&slot).is_none() {
                return;
            }
        }
        // Read again: the item can be over by now, or the person's teams changed.
        let snap = self.snapshot_for(person).await;
        let Some(live) = snap.get(key).cloned() else {
            return;
        };
        let _ = self.send_to(person, live, snap.len()).await;
    }

    /// The test push, to the devices of the person who asks for it.
    pub async fn test_push(&self, person: &str) -> Value {
        let count = self.snapshot_for(person).await.len();
        self.send_to(person, test_note(), count).await
    }

    /// One push to each device of a person's, less those whose sign-in has ended: they go.
    async fn send_to(&self, person: &str, note: PushNote, count: usize) -> Value {
        let _lock = self.chain.lock().await;
        let (vapid, subs_snapshot) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.subs.retain(|s| self.signed_in(s));
            let theirs: Vec<PushSubscription> = inner
                .subs
                .iter()
                .filter(|s| s.person() == person)
                .cloned()
                .collect();
            (inner.vapid.clone(), theirs)
        };
        let mut sent = 0u64;
        let mut failed = 0u64;
        let mut gone = 0u64;
        if subs_snapshot.is_empty() {
            self.save_subs().await;
            self.report();
            return json!({ "sent": 0, "failed": 0, "gone": 0, "entries": [] });
        }
        for sub in &subs_snapshot {
            // signed out while an earlier device's push was on its way
            if !self.signed_in(sub) {
                continue;
            }
            let outcome = match (&sub.to, &vapid) {
                (PushTo::Phone { .. }, _) => self.send_phone(sub, &note, count).await,
                (PushTo::Web { .. }, Some(vf)) => self.send_one(vf, sub, &note, count, false).await,
                // A backend with no push key of its own has nothing to say about a browser.
                (PushTo::Web { .. }, None) => continue,
            };
            let now = now_ms();
            {
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.subs = after_send(&inner.subs, &sub.to, outcome, now);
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
            .filter(|s| s.person() == person)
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
        let roster = self.app_state().map(|s| s.people.file());
        let entries: Vec<Value> = inner
            .subs
            .iter()
            .map(|s| {
                let mut e = json!(entry_view(s));
                // the owner's go unnamed, so a backend of one person reads as it did
                if s.person() != OWNER_ID {
                    let who = roster.as_ref().and_then(|r| r.by_id(s.person()));
                    e["name"] = json!(who.map_or(s.person().to_string(), |p| p.name));
                }
                e
            })
            .collect();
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

    pub fn key_info(&self, client: Option<&str>, caller: Option<&Caller>) -> Value {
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
            // An entry an earlier sign-in or another person made is not this page's: it posts
            // its own, which takes that one's place.
            let session = self.session_of(caller);
            let mine = inner
                .subs
                .iter()
                .find(|s| s.client == c && s.person() == person_of(caller) && s.session == session)
                .map(entry_view);
            out["mine"] = json!(mine);
        }
        out
    }

    /// The sign-in a caller is, as a subscription keeps it. The loopback page's caller is
    /// made anew at each start, so it names none.
    fn session_of(&self, caller: Option<&Caller>) -> Option<String> {
        caller
            .filter(|c| c.id != canopy_auth::book::LOOPBACK_ID)
            .map(|c| c.id.clone())
    }

    /// Takes the devices of ended sign-ins off: a sign-out, a revoke, a person turned off.
    pub fn drop_sessions(self: &Arc<Self>, ids: &[String]) {
        let ended = |s: &PushSubscription| s.session.as_ref().is_some_and(|id| ids.contains(id));
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let before = inner.subs.len();
            inner.subs.retain(|s| !ended(s));
            if inner.subs.len() == before {
                return;
            }
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let hub = Arc::clone(self);
        rt.spawn(async move {
            let _lock = hub.chain.lock().await;
            hub.save_subs().await;
            hub.report();
        });
    }

    pub async fn subscribe(
        &self,
        body: &Value,
        caller: Option<&Caller>,
    ) -> Result<Value, (StatusCode, String)> {
        if caller.is_some_and(|c| c.kind != CallerKind::Page) {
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
        let person = person_of(caller);
        let entry = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let held = inner
                .subs
                .iter()
                .find(|s| s.client == parsed.client && s.person() == person);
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
                person: Some(person.to_string()),
                session: self.session_of(caller),
            };
            inner.subs = with_subscription(&inner.subs, entry.clone(), self.cap);
            entry
        };
        self.save_subs().await;
        self.report();
        Ok(json!({ "ok": true, "entry": entry_view(&entry) }))
    }

    /// Takes a browser or phone of the caller's off. Another person's stays: its id is in the
    /// devices list for anyone to read.
    pub async fn unsubscribe(
        &self,
        client: &str,
        caller: Option<&Caller>,
    ) -> Result<Value, (StatusCode, String)> {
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
            inner
                .subs
                .retain(|s| s.client != client || s.person() != person_of(caller));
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
        for (_, h) in inner.due.drain() {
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

type Asker = Option<Extension<GateCaller>>;

async fn get_key(State(s): State<Arc<AppState>>, caller: Asker, uri: Uri) -> Response {
    let client = param(&uri, "client");
    let info = s
        .push
        .key_info(client.as_deref(), crate::runs::caller_of(&caller).as_ref());
    push_json(StatusCode::OK, info)
}

async fn post_test(State(s): State<Arc<AppState>>, caller: Asker) -> Response {
    let caller = crate::runs::caller_of(&caller);
    let person = person_of(caller.as_ref());
    push_json(StatusCode::OK, s.push.test_push(person).await)
}

async fn post_subscribe(State(s): State<Arc<AppState>>, caller: Asker, body: Bytes) -> Response {
    let val: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    match s
        .push
        .subscribe(&val, crate::runs::caller_of(&caller).as_ref())
        .await
    {
        Ok(v) => push_json(StatusCode::OK, v),
        Err((status, error)) => push_json(status, json!({ "error": error })),
    }
}

async fn delete_subscribe(State(s): State<Arc<AppState>>, caller: Asker, uri: Uri) -> Response {
    let client = param(&uri, "client").unwrap_or_default();
    match s
        .push
        .unsubscribe(&client, crate::runs::caller_of(&caller).as_ref())
        .await
    {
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

    fn caller_as(kind: CallerKind) -> Caller {
        Caller {
            id: "s1".into(),
            kind,
            label: String::new(),
            created: 0,
            used: 0,
            term: None,
            run: None,
            user: None,
        }
    }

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
        assert_eq!(hub.key_info(None, None)["phone"]["ready"], false);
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
        assert_eq!(hub.key_info(None, None)["phone"]["ready"], true);

        // A push goes out even when the backend has no web push key.
        hub.inner.lock().unwrap().vapid = None;
        hub.subscribe(&phone, None).await.unwrap();
        assert_eq!(
            hub.probe(),
            ProbeResult::Ok {
                detail: Some("1 phone".into())
            }
        );
        assert_eq!(hub.test_push(OWNER_ID).await["sent"], 1);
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
        assert_eq!(hub.test_push(OWNER_ID).await["sent"], 1);
        {
            let sent = sent.lock().unwrap();
            assert_eq!(sent.len(), 5);
            assert_eq!(sent[2].1["authorization"], "Bearer access-1");
            assert_eq!(sent[4].1["authorization"], "Bearer access-4");
        }
        // A 404 that does not name the phone counts as a failure and keeps the entry.
        let t = hub.test_push(OWNER_ID).await;
        assert_eq!((&t["failed"], &t["gone"]), (&json!(1), &json!(0)));
        assert!(!hub.list().to_string().contains("SENTINEL"));
        let kept = hub.inner.lock().unwrap().last_error.clone().unwrap();
        assert_eq!(kept, "Fold: Firebase answered 404 NOT_FOUND");
        assert_eq!(hub.test_push(OWNER_ID).await["gone"], 1);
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
            hub.subscribe(&sub_body, Some(&caller_as(CallerKind::Shell)))
                .await
                .unwrap_err()
                .0,
            StatusCode::FORBIDDEN
        );

        let res = hub
            .subscribe(&sub_body, Some(&caller_as(CallerKind::Page)))
            .await
            .unwrap();
        assert_eq!(res["ok"], true);
        assert_eq!(hub.list()["entries"].as_array().unwrap().len(), 1);
        assert!(matches!(hub.probe(), ProbeResult::Ok { .. }));

        // Different endpoint without replace -> 409
        let mut alt = sub_body.clone();
        alt["subscription"]["endpoint"] = json!("https://push.example.net/send/2");
        assert_eq!(
            hub.subscribe(&alt, Some(&caller_as(CallerKind::Page)))
                .await
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );

        // First test push succeeds (201)
        let t1 = hub.test_push(OWNER_ID).await;
        assert_eq!(t1["sent"], 1);
        assert_eq!(t1["gone"], 0);

        // Second test push gets 410 Gone and removes subscription
        let t2 = hub.test_push(OWNER_ID).await;
        assert_eq!(t2["gone"], 1);
        assert_eq!(t2["entries"].as_array().unwrap().len(), 0);
        assert_eq!(
            hub.probe(),
            ProbeResult::off_why("no browser or phone has turned push on")
        );
    }

    const MEMBER: &str = "p-membermm";
    const REPO: &str = "repo-in";

    /// A hub on a real app with one member behind a wall, a book of sign-ins, and the
    /// item keys it sent, each with the phone it went to.
    struct House {
        hub: Arc<PushHub>,
        state: Arc<AppState>,
        book: Arc<CallerBook>,
        sent: Arc<Mutex<Vec<(String, String)>>>,
        root: tempfile::TempDir,
    }

    impl House {
        async fn new(hold_ms: i64) -> House {
            use crate::app::{Setup, about};
            let root = tempdir().unwrap();
            let config = root.path().join("config");
            std::fs::create_dir_all(config.join("push")).unwrap();
            let file = config.join("push/fcm.json");
            std::fs::write(&file, key_file()).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
            let shop = root.path().join("shop").to_string_lossy().into_owned();
            let roster = json!({
                "owner": { "name": "Owner" },
                "people": [{ "id": MEMBER, "name": "Member", "role": "member", "teams": ["t-aaaaaaaa"], "created": 1 }],
                "teams": [{ "id": "t-aaaaaaaa", "name": "Shop", "folders": [shop], "created": 1 }],
            });
            std::fs::write(config.join("people.json"), roster.to_string()).unwrap();
            let config = config.to_string_lossy().into_owned();
            let state = AppState::start(Setup {
                root: root.path().to_string_lossy().into_owned(),
                config_dir: config.clone(),
                about: about("/r"),
                config: Box::new(|| Ok(canopy_core::store::CanopyConfig::default())),
                harnesses: Box::new(|| vec!["claude"]),
                people: Arc::new(crate::people::People::new(&config)),
                gates: crate::gated::Gates {
                    tmux: false,
                    chan: false,
                    voice: false,
                    evaluator: false,
                },
            })
            .await
            .unwrap();
            let state = Arc::new(state);
            for (id, path) in [
                (REPO, format!("{shop}/till")),
                ("repo-out", "/elsewhere/x".into()),
            ] {
                state
                    .result
                    .write()
                    .await
                    .repos
                    .push(canopy_core::types::Repo {
                        id: id.into(),
                        name: id.into(),
                        path,
                        ..Default::default()
                    });
            }
            let sent: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
            let log = Arc::clone(&sent);
            let fetch: PushFetchFn = Arc::new(move |url, _, body| {
                if url != fcm::TOKEN_URL {
                    let v: Value = serde_json::from_slice(&body).unwrap();
                    let m = &v["message"];
                    let field = |v: &Value| v.as_str().unwrap().to_string();
                    log.lock().unwrap().push((
                        field(&m["token"]).split(':').next().unwrap().into(),
                        field(&m["data"]["key"]),
                    ));
                }
                Box::pin(async { Ok(answer(200, r#"{"access_token":"a","expires_in":3600}"#)) })
            });
            let hub = PushHub::with_options(
                format!("{config}/push"),
                "mailto:test@example.com".into(),
                "mac".into(),
                Arc::downgrade(&state),
                fetch,
                1,
                hold_ms,
                0,
                PUSH_SUBS,
            );
            hub.start().await;
            let book = Arc::new(CallerBook::open(root.path().join("callers.json")));
            hub.set_book(book.clone());
            let house = House {
                hub,
                state,
                book,
                sent,
                root,
            };
            house.waits(Waiting::default());
            house.hub.pass().await; // the first pass only learns what waits
            house
        }

        fn sign_in(&self, user: Option<&str>) -> Caller {
            let mut opts = canopy_auth::MintOpts::label("page");
            opts.user = user.map(str::to_string);
            self.book.mint(CallerKind::Page, opts).caller
        }

        async fn turn_on(&self, name: &str, client: char, caller: Option<&Caller>) {
            let body = json!({
                "client": client.to_string().repeat(16),
                "device": name,
                "replace": true,
                "subscription": { "fcm": {
                    "token": format!("{name}:0123456789012345678901"),
                    "page": "0".repeat(32),
                }},
            });
            self.hub.subscribe(&body, caller).await.unwrap();
        }

        fn waits(&self, w: Waiting) {
            *self.hub.set.lock().unwrap() = Some(w);
        }

        async fn sent_after(&self, ms: u64) -> Vec<(String, String)> {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            let mut got = std::mem::take(&mut *self.sent.lock().unwrap());
            got.sort();
            got
        }

        /// What was sent once `count` pushes are out, for a test that knows
        /// how many to expect. A fixed wait is too short on a loaded machine:
        /// this one polls for up to five seconds, then waits a moment more so
        /// a push too many still shows.
        async fn sent_when(&self, count: usize) -> Vec<(String, String)> {
            for _ in 0..250 {
                if self.sent.lock().unwrap().len() >= count {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            self.sent_after(50).await
        }

        fn devices(&self) -> Vec<String> {
            let mut all: Vec<String> = self.hub.list()["entries"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["device"].as_str().unwrap().to_string())
                .collect();
            all.sort();
            all
        }
    }

    fn failed(id: &str, repo: &str) -> Value {
        json!({ "id": id, "repoId": repo, "status": "failed", "action": "ask" })
    }

    fn went(to: &str, key: &str) -> (String, String) {
        (to.into(), key.into())
    }

    #[tokio::test]
    async fn a_push_goes_to_the_people_whose_page_can_show_its_item() {
        let h = House::new(0).await;
        let (owner, member) = (h.sign_in(None), h.sign_in(Some(MEMBER)));
        h.turn_on("ownerphone", 'a', Some(&owner)).await;
        h.turn_on("memberphone", 'b', Some(&member)).await;
        h.waits(Waiting {
            asks: vec![json!({ "id": "q", "state": "open", "title": "t" })],
            runs: vec![
                failed("in", REPO),
                failed("out", "repo-out"),
                json!({ "id": "none", "status": "failed" }),
            ],
            flows: vec![json!({ "id": "f", "repoId": REPO, "status": "gated", "workflow": "w" })],
            landing: vec![json!({ "id": "l", "repoId": REPO, "state": "red", "branch": "b" })],
            notices: vec![json!({ "kind": "held", "entry": "h", "repoId": REPO, "branch": "b" })],
            prs: vec![json!({
                "id": "p", "repoId": REPO, "number": 1,
                "state": { "status": "open", "checks": [{ "name": "ci", "state": "fail" }] },
            })],
            triggers: vec![json!({ "id": "t", "status": "failed", "repoId": REPO })],
        });
        h.hub.pass().await;
        // two for the member and nine for the owner
        let sent = h.sent_when(11).await;
        let theirs =
            |who: &str| -> Vec<_> { sent.iter().filter(|s| s.0 == who).cloned().collect() };
        assert_eq!(
            theirs("memberphone"),
            [
                went("memberphone", "failed:run:in"),
                went("memberphone", "inbox:flow:f"),
            ]
        );
        assert_eq!(theirs("ownerphone").len(), 9);
        // The number a push carries for the badge is that person's own too.
        assert_eq!(h.hub.snapshot_for(MEMBER).await.len(), 2);
        assert_eq!(h.hub.snapshot_for(OWNER_ID).await.len(), 9);
        assert_eq!(h.hub.snapshot_for("p-goneaway").await.len(), 0);

        // A test push is the asking person's own.
        assert_eq!(h.hub.test_push(MEMBER).await["sent"], 1);
        assert_eq!(h.sent_after(0).await, [went("memberphone", "test")]);
        // The list says whose a device is, and names nobody where it is the owner's.
        let list = h.hub.list();
        assert_eq!(list["entries"][0].get("name"), None);
        assert_eq!(list["entries"][1]["name"], "Member");
    }

    #[tokio::test]
    async fn a_page_holds_back_only_its_own_persons_push() {
        let h = House::new(600).await;
        let (owner, member) = (h.sign_in(None), h.sign_in(Some(MEMBER)));
        h.turn_on("ownerphone", 'a', Some(&owner)).await;
        h.turn_on("memberphone", 'b', Some(&member)).await;
        h.hub.saw_page(MEMBER);
        h.waits(Waiting {
            runs: vec![failed("one", REPO)],
            ..Waiting::default()
        });
        h.hub.pass().await;
        assert_eq!(
            h.sent_after(250).await,
            [went("ownerphone", "failed:run:one")]
        );
        assert_eq!(
            h.sent_after(700).await,
            [went("memberphone", "failed:run:one")]
        );

        // An open stream counts the same, and the wall is read again when the hold is over.
        let stream = |person: &str| crate::presence::Stream {
            person: Some(person.into()),
            ..crate::presence::parse_stream("client=0123456789abcdef", "a", 1.0).unwrap()
        };
        h.state.presence.open(stream(MEMBER));
        assert!(!h.hub.present(OWNER_ID));
        assert!(h.hub.present(MEMBER));
        h.waits(Waiting {
            runs: vec![failed("one", REPO), failed("two", REPO)],
            ..Waiting::default()
        });
        h.hub.pass().await;
        let file = h.root.path().join("config/people.json");
        let mut roster: Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        roster["teams"][0]["folders"] = json!(["/moved"]);
        std::fs::write(&file, roster.to_string()).unwrap();
        assert_eq!(
            h.sent_after(1000).await,
            [went("ownerphone", "failed:run:two")]
        );
    }

    #[tokio::test]
    async fn a_subscription_goes_with_the_sign_in_that_made_it() {
        let h = House::new(0).await;
        let (first, second) = (h.sign_in(Some(MEMBER)), h.sign_in(Some(MEMBER)));
        h.turn_on("one", 'a', Some(&first)).await;
        h.turn_on("two", 'b', Some(&second)).await;
        // the loopback page signs in with nothing, so its entry names no sign-in
        h.turn_on("loop", 'c', Some(&h.book.local_caller())).await;
        // a revoke the hub was told of
        h.book.revoke(&first.id).unwrap();
        h.hub.drop_sessions(std::slice::from_ref(&first.id));
        assert_eq!(h.devices(), ["loop", "two"]);
        // one it was not told of, found at the next send
        h.book.revoke(&second.id).unwrap();
        assert_eq!(h.hub.test_push(MEMBER).await["sent"], 0);
        assert_eq!(h.devices(), ["loop"]);
        assert!(h.sent_after(0).await.is_empty());

        // What the file holds after that is what a restart reads.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let again = PushHub::with_options(
            h.hub.dir.clone(),
            String::new(),
            "mac".into(),
            Weak::new(),
            default_fetch(),
            1,
            0,
            0,
            PUSH_SUBS,
        );
        again.start().await;
        again.set_book(Arc::new(CallerBook::open(h.root.path().join("none.json"))));
        let kept = again.inner.lock().unwrap().subs.clone();
        assert_eq!((kept.len(), kept[0].person()), (1, OWNER_ID));
        assert!(again.signed_in(&kept[0]));
    }

    #[tokio::test]
    async fn a_page_reads_takes_off_and_takes_over_only_what_is_its_own() {
        let h = House::new(0).await;
        let (owner, member) = (h.sign_in(None), h.sign_in(Some(MEMBER)));
        let client = "a".repeat(16);
        let mine = |c: &Caller| h.hub.key_info(Some(&client), Some(c))["mine"].clone();
        h.turn_on("phone", 'a', Some(&owner)).await;
        assert_eq!(mine(&owner)["device"], "phone");
        assert_eq!(mine(&member), Value::Null);
        // The owner's next sign-in has none yet either, so its page posts its own.
        assert_eq!(mine(&h.sign_in(None)), Value::Null);
        // The id is in the devices list, so knowing it takes nobody's push away.
        let gone = h.hub.unsubscribe(&client, Some(&member)).await.unwrap();
        assert_eq!(gone["removed"], false);
        h.turn_on("other", 'a', Some(&member)).await;
        assert_eq!(h.devices(), ["other", "phone"]);
        // The same phone under the member's sign-in is the member's.
        h.turn_on("phone", 'a', Some(&member)).await;
        assert_eq!(h.devices(), ["phone"]);
        assert_eq!(mine(&owner), Value::Null);
        assert_eq!(mine(&member)["person"], MEMBER);
        let gone = h.hub.unsubscribe(&client, Some(&member)).await.unwrap();
        assert_eq!(gone["removed"], true);
    }
}
